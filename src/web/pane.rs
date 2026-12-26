use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result};
use hyper::body::Bytes;
use serde::{Deserialize, Serialize};
use tokio::io::unix::AsyncFd;
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

use crate::start::{self, BROWSER};
use crate::web::modes::Modes;
use crate::web::tab::ToPage;

/// How many messages can wait for a tab before it loses its connection.
const MAX_WAITING: usize = 256;
/// How long the program can take to notice that its terminal is one row smaller.
const REDRAW_TIME: Duration = Duration::from_secs(1);
/// Clears a terminal and turns off its modes.
const RESET: &[u8] = b"\x1bc";

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Size {
    columns: u16,
    rows: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum Progress {
    Waiting,
    Running,
    Ended,
}

/// The terminal as all tabs show it.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Terminal {
    size: Size,
    /// The colors of the tab that was used last.
    is_dark: bool,
    progress: Progress,
}

/// sai in a pseudo-terminal, which all tabs share.
pub struct Pane {
    /// Found at the start, because an update replaces the file, and Linux then names one that is gone.
    program: PathBuf,
    folder: PathBuf,
    output: broadcast::Sender<Message>,
    state: Mutex<State>,
}

struct State {
    terminal: Terminal,
    modes: Modes,
    orders: Option<mpsc::UnboundedSender<Order>>,
    /// The tab that was used last. Only its input counts, or each tab would answer the questions of the program.
    user: usize,
    tabs: usize,
    is_closed: bool,
}

enum Order {
    /// Closes the terminal, as if its window were closed.
    Close,
    Write(Bytes),
    Resize(Size),
    Redraw,
    /// Makes sai ask for the background again.
    /// Terminals have a report for this, `CSI ? 997 n`, but crossterm 0.29 takes all later keys for a part of it.
    Recolor,
}

impl Pane {
    pub fn new(folder: &Path) -> Result<Self> {
        let terminal = Terminal { size: Size { columns: 80, rows: 24 }, is_dark: true, progress: Progress::Waiting };
        Ok(Self {
            program: std::env::current_exe().context("Cannot find the program of sai")?,
            folder: folder.into(),
            output: broadcast::channel(MAX_WAITING).0,
            state: Mutex::new(State { terminal, modes: Modes::default(), orders: None, user: 0, tabs: 0, is_closed: false }),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Adds a tab. Returns its number, what it has to hear first and everything that comes after that.
    pub fn join(&self) -> (usize, [Message; 2], broadcast::Receiver<Message>) {
        let mut state = self.state();
        state.tabs += 1;
        state.order(Order::Redraw);
        let first = [ToPage::Terminal(state.terminal).message(), Message::binary(state.modes.sequences())];
        (state.tabs, first, self.output.subscribe())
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

    fn set_colors(&self, state: &mut State, is_dark: bool) {
        if state.terminal.is_dark != is_dark {
            state.terminal.is_dark = is_dark;
            // The tab has to know them before sai asks.
            self.announce(state);
            state.order(Order::Recolor);
        }
    }

    pub fn write(&self, tab: usize, keys: Bytes) {
        let state = self.state();
        if state.user == tab {
            state.order(Order::Write(keys));
        }
    }

    /// Ends sai for good.
    pub fn close(&self) {
        let mut state = self.state();
        state.is_closed = true;
        state.order(Order::Close);
    }

    /// Starts sai, unless it runs already. This tab then answers what sai asks at its start.
    pub fn start(self: &Arc<Self>, tab: usize, is_dark: bool) {
        let mut state = self.state();
        if state.is_closed || state.terminal.progress == Progress::Running {
            return;
        }
        state.user = tab;
        state.terminal = Terminal { is_dark, progress: Progress::Running, ..state.terminal };
        self.announce(&state);
        self.show(&mut state, RESET);

        let size = state.terminal.size;
        match self.spawn(size) {
            Ok((child, side)) => {
                let (orders, waiting) = mpsc::unbounded_channel();
                state.orders = Some(orders);
                tokio::spawn(self.clone().attend(child, side, waiting, size));
            }
            Err(error) => {
                self.show(&mut state, format!("sai: {error:#}\r\n").as_bytes());
                self.end(&mut state);
            }
        }
    }

    fn spawn(&self, size: Size) -> Result<(Child, AsyncFd<OwnedFd>)> {
        // Without it, the error would look as if the program did not exist.
        start::find_folder(&self.folder)?;
        let (side, its) = open_terminal(size).context("Cannot open a terminal")?;
        // SAFETY: The descriptor belongs to `side` and stays open as long as it.
        let side = unsafe { AsyncFd::register(side) }?;
        let mut command = Command::new(&self.program);
        command.current_dir(&self.folder).stdin(its.try_clone()?).stdout(its.try_clone()?).stderr(Stdio::from(its));
        command.envs([("TERM", "xterm-256color"), ("COLORTERM", "truecolor"), ("TERM_PROGRAM", BROWSER)]);
        // The terminal of the server can be in tmux, but this one is not.
        command.env_remove("TMUX").env_remove("TMUX_PANE");
        let own_terminal = || unsafe {
            // Until sai listens to the last one, `Order::Recolor` must not end it.
            let has_failed = libc::setsid() == -1
                || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1
                || libc::signal(libc::SIGUSR1, libc::SIG_IGN) == libc::SIG_ERR;
            if has_failed { Err(io::Error::last_os_error()) } else { Ok(()) }
        };
        let child = unsafe { command.pre_exec(own_terminal) }.spawn();
        Ok((child.with_context(|| format!("Cannot start {}", self.program.display()))?, side))
    }

    /// Stands between sai and the tabs until sai ends. When this is dropped, sai hears that its terminal was closed.
    async fn attend(self: Arc<Self>, mut child: Child, side: AsyncFd<OwnedFd>, mut orders: mpsc::UnboundedReceiver<Order>, mut size: Size) {
        let mut buffer = vec![0; 16 * 1024];
        let mut unwritten: Vec<u8> = Vec::new();
        let mut is_open = true;
        // sai draws everything again only when the size changes, so the terminal is one row smaller for a moment.
        let mut smaller_until: Option<Instant> = None;
        loop {
            tokio::select! {
                Ok(mut ready) = side.readable(), if is_open => match ready.try_io(|side| read(side, &mut buffer)) {
                    Ok(Ok(count @ 1..)) => {
                        let is_cleared = self.show(&mut self.state(), &buffer[..count]);
                        if is_cleared && smaller_until.take().is_some() {
                            set_size(&side, size);
                        }
                    }
                    // Nobody has the other side any more.
                    Ok(_) => is_open = false,
                    Err(_) => {}
                },
                Ok(mut ready) = side.writable(), if is_open && !unwritten.is_empty() => {
                    if let Ok(Ok(count)) = ready.try_io(|side| write(side, &unwritten)) {
                        unwritten.drain(..count);
                    }
                }
                Some(order) = orders.recv() => match order {
                    Order::Close => break,
                    Order::Write(keys) => unwritten.extend_from_slice(&keys),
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
                    Order::Recolor => {
                        if let Some(id) = child.id() {
                            unsafe { libc::kill(id as i32, libc::SIGUSR1) };
                        }
                    }
                },
                () = tokio::time::sleep_until(smaller_until.unwrap_or_else(Instant::now)), if smaller_until.is_some() => {
                    smaller_until = None;
                    set_size(&side, size);
                }
                _ = child.wait() => break,
            }
        }

        let mut state = self.state();
        while let Ok(count @ 1..) = read(&side, &mut buffer) {
            self.show(&mut state, &buffer[..count]);
        }
        self.end(&mut state);
    }

    /// Sends output to all tabs. Returns whether it clears the screen.
    fn show(&self, state: &mut State, output: &[u8]) -> bool {
        let _ = self.output.send(Message::binary(Bytes::copy_from_slice(output)));
        state.modes.follow(output)
    }

    fn end(&self, state: &mut State) {
        state.orders = None;
        state.terminal.progress = Progress::Ended;
        self.announce(state);
    }

    fn announce(&self, state: &State) {
        let _ = self.output.send(ToPage::Terminal(state.terminal).message());
    }
}

impl State {
    fn order(&self, order: Order) {
        if let Some(orders) = &self.orders {
            let _ = orders.send(order);
        }
    }
}

/// Opens a pseudo-terminal. Returns our side and that of the program.
fn open_terminal(size: Size) -> io::Result<(OwnedFd, File)> {
    let (mut ours, mut its) = (0, 0);
    if unsafe { libc::openpty(&mut ours, &mut its, null_mut(), null_mut(), null_mut()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let (ours, its) = unsafe { (OwnedFd::from_raw_fd(ours), File::from_raw_fd(its)) };
    unsafe {
        // A program that inherits our side would keep the terminal open.
        libc::fcntl(ours.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(its.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(ours.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK);
    }
    set_size(&ours, size);
    Ok((ours, its))
}

fn set_size(side: &impl AsRawFd, size: Size) {
    let size = libc::winsize { ws_row: size.rows.max(1), ws_col: size.columns.max(1), ws_xpixel: 0, ws_ypixel: 0 };
    unsafe { libc::ioctl(side.as_raw_fd(), libc::TIOCSWINSZ as _, &size) };
}

fn read(side: &AsyncFd<OwnedFd>, buffer: &mut [u8]) -> io::Result<usize> {
    count(unsafe { libc::read(side.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) })
}

fn write(side: &AsyncFd<OwnedFd>, bytes: &[u8]) -> io::Result<usize> {
    count(unsafe { libc::write(side.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) })
}

fn count(result: isize) -> io::Result<usize> {
    usize::try_from(result).map_err(|_| io::Error::last_os_error())
}
