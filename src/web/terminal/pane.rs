use std::collections::VecDeque;
use std::env::var_os;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use hyper::body::Bytes;
use serde::Serialize;
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::browser::{self, Area, Info, News, Report};
use crate::process::exec::{Group, hang_up_or_kill, name_of_group};
use crate::start;
use crate::web::journal;
use crate::web::tab::ToPage;
use crate::web::terminal::modes::Past;
use crate::web::terminal::pty::{self, Side, Size, set_size};
use crate::web::work;

/// How many pieces of output can wait for a tab before it has missed some.
const MAX_WAITING: usize = 256;
/// The same for a shell, whose programs often write only a line at a time.
const MAX_LINES_WAITING: usize = 4096;
/// How long the program can take to notice that its terminal is one row smaller.
const REDRAW_TIME: Duration = Duration::from_secs(1);
/// How long after some output the program in front is looked at. A shell writes a line before it starts one.
const LOOK_TIME: Duration = Duration::from_millis(200);
/// How long the answer to `Order::Name` can take.
const NAME_TIME: Duration = Duration::from_secs(1);
/// How much of the output of a shell stays, in bytes. sai draws everything again for a tab that joins.
const MAX_PAST: usize = 256 << 10;
/// How often the output is read after the end of the program. The system keeps less than that.
const MAX_LAST_READS: usize = 64;
/// How long sai can take to end its commands and to store its session. One that hangs is killed after that.
const END_TIME: Duration = Duration::from_secs(5);
/// Clears a terminal and turns off its modes.
const RESET: &[u8] = b"\x1bc";
const CTRL_V: &[u8] = b"\x16";

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum Progress {
    Waiting,
    Running,
    Ended,
}

/// The terminal as all tabs show it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Terminal {
    size: Size,
    /// The colors of the tab that was used last.
    is_dark: bool,
    progress: Progress,
    /// Where a click lets the user type a text in sai. A shell never says so.
    input: Vec<Area>,
}

/// What runs in a pane.
pub enum Program {
    /// The file is found at the start, because an update replaces it, and Linux then names one that is gone.
    Sai(PathBuf, Arc<dyn Fn(Option<Info>) + Send + Sync>),
    /// The shell of the user. This hears the name of the program in front when it changes, and None when nothing is left.
    Shell(Box<dyn Fn(Option<String>) + Send + Sync>),
}

/// A program in a pseudo-terminal, which all tabs share.
pub struct Pane {
    program: Program,
    folder: PathBuf,
    /// The end of the server waits for what is in here.
    running: TaskTracker,
    output: broadcast::Sender<Message>,
    /// Never held while something waits for a drive.
    state: Mutex<State>,
    /// The program ends, as if the window of its terminal were closed, and no other one starts.
    closed: CancellationToken,
}

struct State {
    terminal: Terminal,
    past: Past,
    orders: Option<mpsc::UnboundedSender<Order>>,
    /// The tab that was used last. Only its input counts, or each tab would answer the questions of the program.
    user: usize,
    tabs: usize,
}

enum Order {
    Write(Bytes),
    Resize(Size),
    Redraw,
    Tell(News),
    /// Asks which program runs besides the shell.
    Name(oneshot::Sender<String>),
}

impl Pane {
    pub fn new(folder: &Path, program: Program, running: TaskTracker) -> Self {
        let terminal = Terminal { size: Size { columns: 80, rows: 24 }, is_dark: true, progress: Progress::Waiting, input: Vec::new() };
        let (max_waiting, max_past) = match program {
            Program::Sai(..) => (MAX_WAITING, 0),
            Program::Shell(_) => (MAX_LINES_WAITING, MAX_PAST),
        };
        let past = Past::new(max_past);
        let state = Mutex::new(State { terminal, past, orders: None, user: 0, tabs: 0 });
        Self { program, folder: folder.into(), running, output: broadcast::channel(max_waiting).0, state, closed: CancellationToken::new() }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Adds a tab. Returns its number, what it has to hear first and everything that comes after that.
    pub fn join(&self) -> (usize, [Message; 2], broadcast::Receiver<Message>) {
        let mut state = self.state();
        state.tabs += 1;
        let (first, output) = self.picture(&state);
        (state.tabs, first, output)
    }

    /// The same for a tab that has missed something.
    pub fn catch_up(&self) -> ([Message; 2], broadcast::Receiver<Message>) {
        self.picture(&self.state())
    }

    fn picture(&self, state: &State) -> ([Message; 2], broadcast::Receiver<Message>) {
        // A shell does not draw its lines again, but a program that fills the screen does.
        if matches!(self.program, Program::Sai(..)) || state.past.fills_screen() {
            state.order(Order::Redraw);
        }
        ([ToPage::Terminal(state.terminal.clone()).message(), Message::binary(state.past.output())], self.output.subscribe())
    }

    /// Makes this tab the one whose input, size and colors count.
    pub fn give_to(&self, tab: usize, size: Size, is_dark: bool) {
        let mut state = self.state();
        state.user = tab;
        if state.terminal.size != size {
            state.terminal.size = size;
            state.order(Order::Resize(size));
            self.announce(&state);
        }
        self.set_colors(&mut state, is_dark);
    }

    /// Follows the colors of a tab, if it is the one that was used last.
    pub fn recolor(&self, tab: usize, is_dark: bool) {
        let mut state = self.state();
        if state.user == tab {
            self.set_colors(&mut state, is_dark);
        }
    }

    fn set_input(&self, input: Vec<Area>) {
        let mut state = self.state();
        // sai can have ended in the meantime.
        if state.terminal.progress == Progress::Running {
            state.terminal.input = input;
            self.announce(&state);
        }
    }

    fn set_colors(&self, state: &mut State, is_dark: bool) {
        if state.terminal.is_dark != is_dark {
            state.terminal.is_dark = is_dark;
            self.announce(state);
            state.order(Order::Tell(News::Colors { is_dark }));
        }
    }

    pub fn write(&self, tab: usize, keys: Bytes) {
        let state = self.state();
        if state.user == tab {
            state.order(Order::Write(keys));
        }
    }

    /// Gives sai what was pasted besides text, and the key for it. An image that is too large has only its size.
    pub fn paste(&self, tab: usize, bytes: usize, data: &[u8]) {
        let news = News::Paste { bytes, data: BASE64_STANDARD.encode(data), at: SystemTime::now() };
        let state = self.state();
        if state.user == tab {
            state.order(Order::Tell(news));
            state.order(Order::Write(Bytes::from_static(CTRL_V)));
        }
    }

    /// Ends the program for good. Returns whether one was running.
    pub fn close(&self) -> bool {
        let mut state = self.state();
        self.closed.cancel();
        if state.terminal.progress == Progress::Waiting {
            self.end(&mut state);
        }
        state.orders.is_some()
    }

    /// The name of a program that runs besides the shell, if there is one.
    pub async fn name(&self) -> Option<String> {
        let (name, answer) = oneshot::channel();
        self.state().order(Order::Name(name));
        // Until the program has started, which can wait for a drive, nobody answers.
        tokio::time::timeout(NAME_TIME, answer).await.ok()?.ok()
    }

    /// Starts the program, unless it runs already. This tab then answers what it asks at its start.
    pub fn start(self: &Arc<Self>, tab: usize, is_dark: bool) {
        let mut state = self.state();
        if self.closed.is_cancelled() || state.terminal.progress == Progress::Running {
            return;
        }
        state.user = tab;
        (state.terminal.is_dark, state.terminal.progress) = (is_dark, Progress::Running);
        self.announce(&state);
        self.show(&mut state, RESET);

        let (orders, waiting) = mpsc::unbounded_channel();
        state.orders = Some(orders);
        state.order(Order::Tell(News::Colors { is_dark }));
        self.running.spawn(self.clone().run(waiting, state.terminal.size));
    }

    /// Runs the program to its end. The drive of its folder can hang, so its start has a thread of its own.
    async fn run(self: Arc<Self>, orders: mpsc::UnboundedReceiver<Order>, size: Size) {
        let pane = self.clone();
        tokio::select! {
            started = work::on_disk(move || pane.spawn(size)) => match started {
                Ok((child, side, page)) => {
                    let name = if matches!(self.program, Program::Sai(..)) { "sai" } else { "terminal" };
                    journal::tell(&self.folder, format!("{name} started"));
                    self.clone().attend(child, side, page, orders, size).await;
                    return journal::tell(&self.folder, format!("{name} ended"));
                }
                Err(error) => {
                    journal::warn(Some(&self.folder), format!("{error:#}"));
                    self.show(&mut self.state(), format!("sai: {error:#}\r\n").as_bytes());
                }
            },
            // When it starts later, it finds its terminal closed.
            () = self.closed.cancelled() => {}
        }
        self.unlist();
        self.end(&mut self.state());
        if let Program::Shell(report) = &self.program
            && self.closed.is_cancelled()
        {
            report(None);
        }
    }

    /// What sai has to hear goes into the last value, which a shell does not have.
    fn spawn(self: &Arc<Self>, size: Size) -> Result<(Child, Side, Option<mpsc::UnboundedSender<News>>)> {
        // Without it, the error would look as if the program did not exist.
        start::find_folder(&self.folder)?;
        let (mut command, page) = match &self.program {
            Program::Sai(program, report) => {
                let mut command = Command::new(program);
                let (pane, report) = (self.clone(), report.clone());
                let hear = move |heard| match heard {
                    Report::Session(info) => report(Some(info)),
                    Report::Input { areas } => pane.set_input(areas),
                };
                let page = browser::connect(&mut command, hear).context("Cannot connect to sai")?;
                (command, Some(page))
            }
            Program::Shell(_) => {
                let mut command = Command::new(shell());
                // These name the terminal of the server.
                command.env_remove("TERM_PROGRAM").env_remove("TERM_PROGRAM_VERSION");
                (command, None)
            }
        };
        command.current_dir(&self.folder);
        let (child, side) = pty::spawn(command, size)?;
        Ok((child, side, page))
    }

    /// Stands between the program and the tabs until the program ends.
    async fn attend(
        self: Arc<Self>,
        mut child: Child,
        side: Side,
        page: Option<mpsc::UnboundedSender<News>>,
        mut orders: mpsc::UnboundedReceiver<Order>,
        mut size: Size,
    ) {
        // sai ends what it has started itself, unless it hangs.
        let shell = match &self.program {
            Program::Shell(report) => Some((Group::of(&child), report)),
            Program::Sai(..) => None,
        };
        let own_id = child.id().map(|id| id as i32);
        let mut front = own_id;
        let mut look_at: Option<Instant> = None;
        let mut buffer = vec![0; 16 * 1024];
        let mut unwritten: VecDeque<u8> = VecDeque::new();
        let mut is_open = true;
        // sai draws everything again only when the size changes, so the terminal is one row smaller for a moment.
        let mut smaller_until: Option<Instant> = None;
        loop {
            tokio::select! {
                Ok(mut ready) = side.readable(), if is_open => match ready.try_io(|side| pty::read(side, &mut buffer)) {
                    Ok(Ok(count @ 1..)) => {
                        let is_cleared = self.show(&mut self.state(), &buffer[..count]);
                        if is_cleared && smaller_until.take().is_some() {
                            set_size(&side, size);
                        }
                        if shell.is_some() {
                            look_at.get_or_insert_with(|| Instant::now() + LOOK_TIME);
                        }
                    }
                    // Nobody has the other side any more.
                    Ok(_) => is_open = false,
                    Err(_) => {}
                },
                Ok(mut ready) = side.writable(), if is_open && !unwritten.is_empty() => {
                    if let Ok(Ok(count)) = ready.try_io(|side| pty::write(side, unwritten.as_slices().0)) {
                        unwritten.drain(..count);
                    }
                }
                () = self.closed.cancelled() => break,
                Some(order) = orders.recv() => match order {
                    Order::Write(keys) => unwritten.extend(&keys),
                    Order::Resize(new) => {
                        size = new;
                        if smaller_until.is_none() {
                            set_size(&side, size);
                        }
                    }
                    Order::Redraw => {
                        set_size(&side, Size { rows: size.rows.saturating_sub(1), ..size });
                        smaller_until = Some(Instant::now() + REDRAW_TIME);
                    }
                    Order::Tell(news) => drop(page.as_ref().map(|page| page.send(news))),
                    Order::Name(answer) => {
                        // One that was stopped with ctrl+z, or started with `&`, has the shell in front of it.
                        let front = pty::front(&side).filter(|group| Some(*group) != own_id);
                        if let Some(program) = front.or_else(|| shell.as_ref()?.0.other()) {
                            let _ = answer.send(name_of_group(program).unwrap_or_else(|| "A program".into()));
                        }
                    }
                },
                () = tokio::time::sleep_until(smaller_until.unwrap_or_else(Instant::now)), if smaller_until.is_some() => {
                    smaller_until = None;
                    set_size(&side, size);
                }
                () = tokio::time::sleep_until(look_at.unwrap_or_else(Instant::now)), if look_at.is_some() => {
                    look_at = None;
                    let now = pty::front(&side);
                    if now != front && let Some((_, report)) = &shell && let Some(name) = now.and_then(name_of_group) {
                        front = now;
                        report(Some(name));
                    }
                }
                _ = child.wait() => break,
            }
        }

        self.unlist();
        {
            let mut state = self.state();
            // What a shell has left in the background can write forever.
            for _ in 0..MAX_LAST_READS {
                let Ok(count @ 1..) = pty::read(&side, &mut buffer) else { break };
                self.show(&mut state, &buffer[..count]);
            }
            self.end(&mut state);
        }
        drop(side);
        match shell {
            Some((group, report)) => {
                group.hang_up(&mut child).await;
                report(None);
            }
            None => hang_up_or_kill(&mut child, END_TIME).await,
        }
    }

    /// Sends output to all tabs. Returns whether it clears the screen.
    fn show(&self, state: &mut State, output: &[u8]) -> bool {
        let _ = self.output.send(Message::binary(Bytes::copy_from_slice(output)));
        state.past.follow(output)
    }

    /// Before announcing the end, so a joining tab sees no agent that has already ended.
    fn unlist(&self) {
        if let Program::Sai(_, report) = &self.program {
            report(None);
        }
    }

    fn end(&self, state: &mut State) {
        state.orders = None;
        state.terminal.progress = Progress::Ended;
        state.terminal.input.clear();
        self.announce(state);
    }

    fn announce(&self, state: &State) {
        let _ = self.output.send(ToPage::Terminal(state.terminal.clone()).message());
    }
}

impl State {
    fn order(&self, order: Order) {
        if let Some(orders) = &self.orders {
            let _ = orders.send(order);
        }
    }
}

/// The shell of the user.
pub fn shell() -> PathBuf {
    var_os("SHELL").filter(|shell| !shell.is_empty()).map_or_else(|| "bash".into(), PathBuf::from)
}
