use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow, bail};
use crossterm::event::{
    Event as Input, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind, poll, read,
};
use futures_util::StreamExt;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::agent::prompt;
use crate::agent::subagent::{self, Status, Subagent};
use crate::agent::{Agent, Answer, Delivery, Event, Outcome, Retry, Shared, Waiting};
use crate::browser::{self, News, Page};
use crate::colors;
use crate::config::{Config, Kind as ProviderKind, Mode};
use crate::llm::limits::Limit;
use crate::llm::message::Part;
use crate::llm::{claude, codex};
use crate::session::{Entry, Session};
use crate::text::{count_tokens, display_path, format_cost, format_duration, new_id, plural, single_line};
use crate::tui::cell::{Cell, FROM_MAIN, Icon};
use crate::tui::click::{self, DOUBLE_CLICK};
use crate::tui::clipboard::{self, Copied, PASTE_TIME, Pasted};
use crate::tui::commands::{Dialog, DialogHit, DialogHits, Next, USAGE, is_builtin, split_command};
use crate::tui::composer::{Composer, Key};
use crate::tui::dialog::{Item, LEAST_ROWS, Pager, Question, QuestionHit, Reply, SETTLE, item_line};
use crate::tui::draft::{Prompt, clean_paste, paste_line};
use crate::tui::editor;
use crate::tui::highlight;
use crate::tui::history;
use crate::tui::panel::{ConversationHit, MIN_PANEL_ROWS, Panel};
use crate::tui::provider::{Found, Setup};
use crate::tui::row::{self, MARGIN, inset, truncate};
use crate::tui::terminal::Terminal;
use crate::tui::theme::{ALT, EDIT_KEY, Theme, accent, bold, dim, hint, hints, success, theme, warning};
use crate::tui::transcript::{Skills, Transcript, prompt_text};
use crate::tui::usage;
use crate::{Open, Options, start};

const FRAME: Duration = Duration::from_millis(16);
const ANIMATION: Duration = Duration::from_millis(100);
/// For how many steps of the animation the icon of what runs is shown, and then left out.
const BLINK: usize = 5;
const NOTICE: Duration = Duration::from_secs(4);
pub const NO_PROVIDER: &str = "Add a provider first, with /provider";
/// With more time between two ticks of a run, sai was stopped or the computer has slept.
const PAUSE: Duration = Duration::from_secs(2);
/// The wait for the rest of a key. crossterm gives out nothing without a wait, not even what it has already read.
const REST_OF_KEY: Duration = Duration::from_millis(1);
/// How long the second press of a key counts.
const TWICE: Duration = Duration::from_secs(2);
/// A second tab this soon after one that has sent a message is an accident.
const DOUBLE_TAB: Duration = Duration::from_millis(500);
/// Without input for this long, the user may be elsewhere.
const AWAY: Duration = Duration::from_secs(20);
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const WHEEL_ROWS: isize = 3;
const QUEUE_ROWS: usize = 3;
const AGENT_ROWS: usize = 6;
/// Columns of the name of the session in the status line.
const MAX_NAME: usize = 30;
/// Ends the process with the code of a lost terminal.
const LOST: u8 = 129;
/// Ends it with the code of a panic.
const CRASHED: u8 = 101;

/// The transcript of an agent and what the agent is doing.
pub struct View {
    pub agent: Arc<Agent>,
    pub transcript: Transcript,
    run: Option<Run>,
}

struct Run {
    started: Instant,
    /// Tokens the agent had generated before.
    generated: u64,
    /// What it does while it does not work on a message.
    activity: Option<&'static str>,
    retry: Option<Retry>,
}

impl View {
    pub fn new(agent: Arc<Agent>, transcript: Transcript) -> Self {
        Self { agent, transcript, run: None }
    }

    /// What the agent is doing, or nothing.
    pub fn activity(&self) -> Option<Line<'static>> {
        let run = self.run.as_ref()?;
        let of_message = if self.transcript.is_thinking() { "Thinking" } else { "Working" };
        Some(retry_label(&run.retry).unwrap_or_else(|| run.activity.unwrap_or(of_message).into()))
    }

    /// How long the run takes so far, and how many tokens the agent has written in it.
    pub fn progress(&self) -> Option<(Duration, u64)> {
        let run = self.run.as_ref()?;
        Some((run.started.elapsed(), self.agent.generated.load(Ordering::Relaxed).saturating_sub(run.generated)))
    }
}

/// Says why sai waits before it sends a request again. None once it has sent it.
fn retry_label(retry: &Option<Retry>) -> Option<Line<'static>> {
    let (attempt, until, error) = retry.as_ref().filter(|(_, until, _)| *until > Instant::now())?;
    let left = until.saturating_duration_since(Instant::now()).as_secs();
    Some(Line::from(Span::styled(format!("Retry {attempt} in {left}s · {}", single_line(error)), warning())))
}

/// Where keys go while no dialog is open.
#[derive(Debug, Clone, PartialEq)]
pub enum Focus {
    Input,
    /// The side chat in the panel.
    Side,
    /// The list of agents below the input box, with the selected ID.
    Agents(String),
    /// The count of background tasks in the footer.
    Tasks,
}

/// A running command that the user started with `!`.
pub struct Shell {
    id: String,
    pub command: String,
    cancel: CancellationToken,
}

/// Results of work that the app started.
pub enum Done {
    /// A server has listed its models.
    List,
    /// The config whose servers were asked for their models, and what failed.
    Models(Arc<Config>, Vec<String>),
    Servers,
    /// What was on the clipboard, with the time when the user pasted it.
    Pasted(Instant, Result<Pasted, &'static str>),
    /// The answer to a question of the form of /provider, with its ID.
    Setup(String, Found),
    /// Whether Claude Code can be used.
    Program(crate::config::Kind, Result<()>),
    /// The limits of its plan are known.
    Limits,
}

/// Work that needs the terminal.
pub enum Request {
    Write(String),
    Title(String),
    Report,
    Edit,
    Suspend,
}

#[derive(PartialEq)]
enum Twice {
    Quit,
    Back,
    /// Tab has sent a message.
    Sent,
}

/// The control that was under the pointer when the button went down.
#[derive(PartialEq)]
enum Action {
    Question(QuestionHit),
    Dialog(DialogHit),
    Conversation(ConversationHit),
    Status(StatusHit),
    Below(Focus),
    More,
}

impl Action {
    fn is_step(&self) -> bool {
        match self {
            Self::Dialog(hit) => hit.is_step(),
            Self::Question(QuestionHit::Hint(key)) | Self::Conversation(ConversationHit::Pin { key, .. }) => click::is_step(*key),
            _ => false,
        }
    }
}

struct Press {
    at: (u16, u16),
    viewing: String,
    action: Action,
}

pub struct App {
    pub shared: Arc<Shared>,
    pub agent: Arc<Agent>,
    /// The model named on the command line, for a session from the list that sai has started with.
    asked: Option<String>,
    driver: JoinHandle<()>,
    /// Sessions that were left and are still ending their tasks, each with its file and driver.
    pub closing: Vec<(PathBuf, JoinHandle<()>)>,
    pub done: UnboundedSender<Done>,
    /// Cancelled once it is certain which model the session uses. Runs start only after that.
    pub settled: CancellationToken,
    /// Whether all servers have listed their models or failed. False while they are asked again.
    pub is_listed: bool,
    /// The variables of `[env]` that sai has set at its start, because the shell had not.
    pub set_env: BTreeSet<String>,
    /// The last problem with the lists of models, which is shown once.
    list_problem: String,

    /// The transcripts of the session and its subagents by ID.
    pub views: HashMap<String, View>,
    pub viewing: String,
    pub panel: Panel,

    pub composer: Composer,
    pub skills: Vec<prompt::Skill>,
    pub skill_files: Skills,
    /// Skills that cannot be used, with the reason.
    pub skipped: Vec<(PathBuf, String)>,
    pub dialog: Option<Dialog>,
    pub dialog_hits: DialogHits,
    status_hits: StatusHits,
    /// The forms of /provider that were closed before they were saved, one for each model and one for a new one.
    pub setups: Vec<Setup>,
    pub questions: VecDeque<Question>,
    /// When the time to answer the last question has ended, or a later key that was still meant for it. None when the user has answered.
    expired: Option<Instant>,
    pub focus: Focus,
    pub shells: Vec<Shell>,

    /// The step of the animation. Only `tick` changes it, so a frame between two ticks shows no step too early.
    step: usize,
    /// The time of the last tick on the wall clock, because an `Instant` does not count the sleep of the computer.
    ticked: SystemTime,
    notice: Option<(Line<'static>, Instant)>,
    /// A key that does something when it is pressed again.
    pressed: Option<(Twice, Instant)>,
    /// Not known until the focus changes. Some terminals never report it.
    terminal_focused: Option<bool>,
    last_input: Instant,
    /// Since when input waits for the clipboard.
    pasting: Option<Instant>,
    /// What was pasted in the page and when, until its ctrl+v is there too.
    from_page: VecDeque<(SystemTime, Result<Pasted, &'static str>)>,
    dragging: Option<(u16, u16)>,
    drag_on_panel: bool,
    /// Whether it began in the input box there.
    drag_in_input: bool,
    /// Where the input box was in the last frame.
    input_area: Rect,
    /// Where the list above an input was in the last frame. Empty when there was none.
    pub popup_area: Rect,
    /// Where the rows and the count below the input box were in the last frame, with the focus that a click gives them.
    below: Vec<(Rect, Focus)>,
    /// Where the list of agents said how many more there are.
    more_area: Rect,
    held: Option<Press>,
    /// A resize or a key can make the controls of the last frame obsolete.
    drawn: bool,
    /// The last click on a control.
    clicked: Option<((u16, u16), Instant)>,
    pub requests: Vec<Request>,
    pub exit: Option<u8>,
}

pub async fn run(options: Options) -> Result<ExitCode> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("The interface needs a terminal. Use --print to answer one prompt.");
    }
    let cwd = start::current_dir()?;
    let (shared, events, warning) = start::shared(&options)?;
    let session = start::open_session(&options.open, &cwd)?;
    let (done, mut finished) = unbounded_channel();

    let mut page = Page::new(options.page)?;
    let background = match page.next().await {
        Some(News::Colors { is_dark }) => Some(browser::background(is_dark)),
        _ => None,
    };
    let (mut terminal, typed) = Terminal::new(background)?;
    // Uses the colors that are known since then.
    highlight::warm();
    let mut app = App::new(shared, session, done);
    app.set_env = options.set_env;
    if let Some(warning) = warning {
        app.warn(warning);
    }
    app.composer.set(Prompt { text: options.prompt, images: Vec::new() });
    if options.open == Open::Choose {
        app.asked = options.model;
        app.open_sessions(false);
    } else {
        app.submit(Delivery::Steer);
    }
    app.typed(typed);

    let mut input = EventStream::new();
    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminate = signal(SignalKind::terminate())?;
    // While an editor has the terminal and after it was given back, ctrl+c is a signal. It must not end sai before its processes.
    let _interrupt = signal(SignalKind::interrupt())?;
    let mut drawn: Option<Instant> = None;
    let mut ticked = Instant::now();
    let mut dirty = true;
    while app.exit.is_none() {
        for request in std::mem::take(&mut app.requests) {
            input = app.serve(request, &mut terminal, &page, input);
        }
        if app.exit.is_some() {
            break;
        }
        // Counted from the last tick, so that a stream of events cannot hold it back.
        if ticked.elapsed() >= app.idle_time() {
            app.tick();
            ticked = Instant::now();
            dirty = true;
        }
        if dirty && drawn.is_none_or(|drawn| drawn.elapsed() >= FRAME) {
            // The signal for a closed terminal can come after the first failed frame.
            if terminal.draw(|frame| app.draw(frame)).is_err() {
                app.exit = Some(LOST);
                break;
            }
            drawn = Some(Instant::now());
            dirty = false;
        }

        let wait = match drawn {
            Some(drawn) if dirty => FRAME.saturating_sub(drawn.elapsed()),
            _ => app.idle_time().saturating_sub(ticked.elapsed()),
        };
        tokio::select! {
            // What is typed after ctrl+v comes after what it pastes.
            event = input.next(), if app.pasting.is_none() => match event {
                Some(Ok(Input::Mouse(mouse))) if mouse.kind == MouseEventKind::Moved => {
                    app.held = None;
                    if !app.expire_question() {
                        app.restart_question();
                    }
                    // No button is down. tmux does not report that it was released in another pane.
                    let was_held = app.release();
                    // Most of the screen looks the same under the pointer, so nothing is drawn.
                    if !app.panel.point((mouse.column, mouse.row)) && !was_held {
                        continue;
                    }
                }
                Some(Ok(event)) => with_rest(event).into_iter().for_each(|event| app.input(event)),
                _ => app.exit = Some(LOST),
            },
            (id, event) = events.recv() => {
                app.agent_event(&id, event);
                // Streaming can deliver many small pieces between two frames.
                while let Some((id, event)) = events.try_recv() {
                    app.agent_event(&id, event);
                }
            }
            Some(done) = finished.recv() => app.work_done(done),
            _ = hangup.recv() => app.exit = Some(LOST),
            _ = terminate.recv() => app.exit = Some(143),
            Some(news) = page.next() => app.hear(news),
            () = start::panicked() => app.exit = Some(CRASHED),
            _ = tokio::time::sleep(wait) => continue,
        }
        dirty = true;
    }

    drop(input);
    drop(terminal);
    Ok(app.end().await)
}

struct Started {
    agent: Arc<Agent>,
    settled: CancellationToken,
    driver: JoinHandle<()>,
    /// Says that the wanted model is not available.
    warning: Option<String>,
}

/// Starts the agent of a session.
/// It has no model and waits while a server that is still to answer may have the wanted one or the classifier.
fn start_agent(shared: &Arc<Shared>, session: Session, is_listed: bool) -> Started {
    let settled = CancellationToken::new();
    let mut found = None;
    if is_listed || start::is_settled(shared, &session) {
        settled.cancel();
        found = start::choose(shared, &session);
    }
    let (choice, warning) = found.map_or((None, None), |(choice, warning)| (Some(choice), warning));

    let agent = start::agent(shared, session, choice);
    let driver = drive(agent.clone(), settled.clone());
    Started { agent, settled, driver, warning }
}

/// Runs the agent once it is certain which models it uses.
pub fn drive(agent: Arc<Agent>, settled: CancellationToken) -> JoinHandle<()> {
    tokio::spawn(async move {
        settled.cancelled().await;
        agent.drive().await;
    })
}

impl App {
    fn new(shared: Arc<Shared>, session: Session, done: UnboundedSender<Done>) -> Self {
        let Started { agent, settled, driver, .. } = start_agent(&shared, session, false);
        let mut app = Self {
            asked: None,
            driver,
            closing: Vec::new(),
            settled,
            is_listed: false,
            set_env: BTreeSet::new(),
            list_problem: String::new(),
            views: HashMap::new(),
            viewing: agent.id.clone(),
            panel: Panel::default(),
            composer: Composer::new(),
            skills: Vec::new(),
            skill_files: Skills::default(),
            skipped: Vec::new(),
            dialog: None,
            dialog_hits: DialogHits::default(),
            status_hits: StatusHits::default(),
            setups: Vec::new(),
            questions: VecDeque::new(),
            expired: None,
            focus: Focus::Input,
            shells: Vec::new(),
            step: 0,
            ticked: SystemTime::now(),
            notice: None,
            pressed: None,
            terminal_focused: None,
            last_input: Instant::now(),
            pasting: None,
            from_page: VecDeque::new(),
            dragging: None,
            drag_on_panel: false,
            drag_in_input: false,
            input_area: Rect::default(),
            popup_area: Rect::default(),
            below: Vec::new(),
            more_area: Rect::default(),
            clicked: None,
            held: None,
            drawn: false,
            requests: Vec::new(),
            exit: None,
            shared,
            agent,
            done,
        };
        app.show_session();
        app.list_models();
        app
    }

    /// Does what needs the terminal. The reader thread of `input` would take the keys that another program should get.
    fn serve(&mut self, request: Request, terminal: &mut Terminal, page: &Page, mut input: EventStream) -> EventStream {
        let served = match request {
            Request::Write(sequence) => terminal.write(&sequence).map_err(Into::into),
            Request::Report => {
                page.report(&self.agent.session());
                Ok(())
            }
            Request::Title(title) => terminal.set_title(title).map_err(Into::into),
            Request::Edit => {
                drop(input);
                let edited = terminal.suspended(|| self.edit_draft());
                input = EventStream::new();
                edited.map(|edited| edited.unwrap_or_else(|error| self.tell(Icon::Failed, format!("{error:#}"))))
            }
            Request::Suspend => {
                drop(input);
                let stopped = terminal.stop();
                input = EventStream::new();
                stopped
            }
        };
        if served.is_err() {
            self.exit = Some(LOST);
        }
        input
    }

    fn hear(&mut self, news: News) {
        match news {
            News::Colors { is_dark } => self.recolor(is_dark),
            News::Paste { bytes, data, at } => {
                self.from_page.push_back((at, clipboard::from_page(bytes, &data)));
                self.paste_from_page();
            }
            News::Message { text } => self.message_from_page(&text),
        }
    }

    /// Sends the text when the input box is in front and empty, or the draft when there is no text.
    /// Otherwise the text only waits in the input box, so a question or a dialog never gets it.
    fn message_from_page(&mut self, text: &str) {
        self.held = None;
        self.drawn = false;
        self.pressed = None;
        self.last_input = Instant::now();
        self.restart_question();

        let text = clean_paste(text);
        let has_text = !text.trim().is_empty();
        let is_covered = self.question().is_some() || self.dialog.is_some();
        let is_in_front = !is_covered && matches!(self.focus, Focus::Input | Focus::Side);
        let sends = is_in_front && self.typing().is_empty() == has_text;
        if has_text {
            self.leave_list();
            self.typing().append(&text);
            if let Some(question) = self.question() {
                question.typed();
            } else if is_covered {
                self.notify("Your text is in the input.");
            }
        }

        if sends && !self.typing().is_blank() {
            match self.focus {
                Focus::Side => self.submit_side(),
                _ => self.submit(Delivery::Steer),
            }
        }
    }

    fn recolor(&mut self, is_dark: bool) {
        Theme::new(Some(browser::background(is_dark)), colors::has_truecolor("")).install();
        // These keep their colors between two frames.
        self.views.values_mut().for_each(|view| view.transcript.recolor());
        self.panel.pin.iter_mut().for_each(|(_, transcript)| transcript.recolor());
        self.questions.iter_mut().for_each(Question::recolor);
    }

    /// Takes keys that sai has read while it asked for the colors.
    fn typed(&mut self, keys: Vec<KeyEvent>) {
        for key in keys {
            // A tab can be part of a pasted text. It completes, but sends nothing, like enter.
            if key.code == KeyCode::Tab && self.dialog.is_none() {
                self.composer.key(key);
            } else {
                self.key(key);
            }
        }
    }

    fn edit_draft(&mut self) -> Result<()> {
        self.leave_list();
        let prompt = self.typing().input();
        let text = editor::edit(&prompt.text)?.trim_end().to_string();
        // Without a change, labels of long pastes stay labels. Editors add a line break at the end.
        if text != prompt.text.trim_end() {
            self.typing().set_edited(&text, &prompt.images);
        }
        Ok(())
    }

    /// Stops all work once the terminal is free, and returns the exit code.
    async fn end(mut self) -> ExitCode {
        self.remember(&self.composer.input());
        let code = self.exit.unwrap_or_default();
        self.end_side();
        self.agent.close();
        self.settled.cancel();
        self.shells.iter().for_each(|shell| shell.cancel.cancel());
        let drivers = self.closing.into_iter().map(|(_, driver)| driver).chain([self.driver]);
        let ended = async {
            futures_util::future::join_all(drivers).await;
            self.shared.mcp.close().await;
        };
        let _ = tokio::time::timeout(Duration::from_secs(5), ended).await;
        // The last command of the user can be the first entry that is saved.
        if self.agent.session().is_saved() && code != LOST {
            println!("To resume this session:\nsai --resume {}", self.agent.id);
        }
        ExitCode::from(code)
    }

    /// Asks the servers for their models.
    pub fn list_models(&mut self) {
        self.is_listed = false;
        let (shared, config, done) = (self.shared.clone(), self.shared.config(), self.done.clone());
        tokio::spawn(async move {
            let failed = start::discover_models(&shared, || drop(done.send(Done::List))).await;
            done.send(Done::Models(config, failed))
        });
    }

    /// Chooses a model when there is none, once it is certain which one is wanted and the classifier is known.
    /// Subagents keep theirs, as it is described now.
    pub fn settle(&mut self) {
        self.agent.subagents.list().iter().for_each(|child| child.agent.refresh_model());
        if !self.is_listed && !start::is_settled(&self.shared, &self.agent.session()) {
            return;
        }
        if self.agent.choice().is_none() {
            let found = start::choose(&self.shared, &self.agent.session());
            if let Some((choice, warning)) = found {
                self.agent.set_choice(choice);
                self.show_limits();
                warning.into_iter().for_each(|text| self.warn(text));
            }
        }
        self.settled.cancel();
    }

    /// Fills in the limits in the line below the input.
    pub fn show_limits(&self) {
        if let Some(kind) = self.shown().provider_kind() {
            self.ask_limits(kind);
        }
    }

    pub fn ask_limits(&self, kind: ProviderKind) {
        if self.shared.limits(kind).is_none() {
            return;
        }
        let (shared, done) = (self.shared.clone(), self.done.clone());
        tokio::spawn(async move {
            let answer = match kind {
                ProviderKind::ClaudeCode => claude::limits().await,
                ProviderKind::Codex => codex::limits().await,
                ProviderKind::OpenaiChatCompletions => return,
            };
            if let (Some(plan), Ok(limits)) = (shared.limits(kind), answer) {
                plan.update(limits);
                let _ = done.send(Done::Limits);
            }
        });
    }

    /// Continues with another config. The model stays the same one, as the new config describes it.
    pub fn use_config(&mut self, config: Config) {
        self.shared.set_config(config);
        self.agent.forget_choice();
        self.list_problem.clear();
        self.list_models();
        self.settle();
        // The new config can have room for more.
        subagent::start_queued(&self.agent);
    }

    /// Starts and stops MCP servers as the files for the working directory say. Problems are shown once they are known.
    pub fn load_servers(&mut self, retry: bool) {
        self.shared.mcp.load(&self.shared.state.read().unwrap(), &self.agent.cwd(), retry);
        let (shared, done) = (self.shared.clone(), self.done.clone());
        tokio::spawn(async move {
            shared.mcp.started().await;
            let _ = done.send(Done::Servers);
            // A slow server can still fail.
            shared.mcp.settled().await;
            done.send(Done::Servers)
        });
    }

    /// Starts a server again.
    pub fn reconnect_server(&self, name: String) {
        // Without the agent itself, which would keep its session open.
        let (shared, done) = (self.shared.clone(), self.done.clone());
        tokio::spawn(async move {
            shared.mcp.reconnect(&name).await;
            done.send(Done::Servers)
        });
    }

    /// Leaves the current session and continues with another one.
    pub fn switch(&mut self, mut session: Session) {
        // A new session continues with the current model, also while the servers are asked whether they still have it.
        // With a fallback, it starts like any other new session.
        if !session.is_saved()
            && self.agent.choice().is_none_or(|choice| !choice.is_fallback)
            && let Some((model, level)) = self.agent.session().last_model()
        {
            let _ = session.push(Entry::Model { model: model.into(), level: level.into() });
        }
        self.end_side();
        self.restore_unread(|_| true);
        self.agent.close();
        self.settled.cancel();
        self.shells.drain(..).for_each(|shell| shell.cancel.cancel());
        if self.asked.is_some() {
            // The session behind the list has already used it up.
            *self.shared.asked.lock().unwrap() = self.asked.take();
        }
        let Started { agent, settled, driver, warning } = start_agent(&self.shared, session, self.is_listed);
        let left = std::mem::replace(&mut self.agent, agent).session().path.clone();
        self.settled = settled;
        self.closing.push((left, std::mem::replace(&mut self.driver, driver)));
        self.closing.retain(|(_, driver)| !driver.is_finished());
        self.show_session();
        warning.into_iter().for_each(|text| self.warn(text));
    }

    /// Resets everything that belongs to one session.
    fn show_session(&mut self) {
        self.views.clear();
        self.load_transcript();
        self.viewing = self.agent.id.clone();
        self.questions.clear();
        self.held = None;
        self.drawn = false;
        self.expired = None;
        self.focus = Focus::Input;
        self.list_problem.clear();

        let draft = self.composer.input();
        self.composer = Composer::new();
        self.composer.set(draft);
        self.enter_folder(true);
        if !self.has_provider() {
            self.list_problem = start::no_model(&self.shared, &[]).to_string();
            self.warn(self.list_problem.clone());
        }
        self.show_limits();
    }

    /// Shows the session as it is now. The views of subagents stay.
    pub fn load_transcript(&mut self) {
        let (transcript, pinned) = {
            let session = self.agent.session();
            (Transcript::load(&session), session.pinned())
        };
        self.views.insert(self.agent.id.clone(), View::new(self.agent.clone(), transcript));
        self.set_pin(pinned);
    }

    pub fn is_main(&self) -> bool {
        self.viewing == self.agent.id
    }

    /// The agent on screen, which gets what the user types and chooses.
    pub fn shown(&self) -> Arc<Agent> {
        self.views[&self.viewing].agent.clone()
    }

    /// The subagent on screen.
    fn shown_child(&self) -> Option<Arc<Subagent>> {
        self.child(&self.viewing)
    }

    pub fn main(&mut self) -> &mut Transcript {
        &mut self.views.get_mut(&self.agent.id).expect("the main view always exists").transcript
    }

    pub fn current(&mut self) -> &mut Transcript {
        &mut self.views.get_mut(&self.viewing).expect("the view on screen always exists").transcript
    }

    /// The transcript that keys scroll. While a question is open, it is the one with the call, see `reads_side`.
    pub fn reading(&mut self) -> &mut Transcript {
        let is_side = self.reads_side();
        self.pane(Some(is_side))
    }

    /// The input box that gets what the user types.
    pub fn typing(&mut self) -> &mut Composer {
        match &mut self.panel.side {
            Some(side) if self.focus == Focus::Side => &mut side.composer,
            _ => &mut self.composer,
        }
    }

    /// Keys go back to the input box from the lists below it.
    fn leave_list(&mut self) {
        if self.focus != Focus::Side {
            self.focus = Focus::Input;
        }
    }

    /// Shows a short message above the input box, for what the screen does not show otherwise.
    pub fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((Line::styled(text.into(), dim()), Instant::now()));
    }

    /// The same for an error or a warning.
    pub fn tell(&mut self, icon: Icon, text: impl AsRef<str>) {
        self.notice = Some((Line::from_iter(icon.with(text.as_ref())), Instant::now()));
    }

    pub fn warn(&mut self, text: String) {
        self.main().push(Cell::Problem { text, severe: false });
    }

    /// Shows an error in the transcript that the user reads, where a long one is not cut.
    pub fn report(&mut self, error: &anyhow::Error) {
        let transcript = self.reading();
        transcript.follow();
        transcript.push(Cell::Problem { text: format!("{error:#}"), severe: true });
    }

    fn copy(&mut self, text: &str) {
        match clipboard::copy(text) {
            Ok(copied) => {
                let count = plural(text.chars().count(), "character", "characters");
                match copied {
                    Copied::ByTool => self.notify(format!("Copied {count}.")),
                    Copied::ByTerminal(sequence) => {
                        self.notify(format!("Asked the terminal to copy {count}. Some terminals ignore this."));
                        self.requests.extend(sequence.map(Request::Write));
                    }
                }
            }
            Err(error) => self.tell(Icon::Failed, error),
        }
    }

    /// How long nothing on screen changes by itself.
    fn idle_time(&self) -> Duration {
        let is_connecting = self.is_connecting() || self.is_side_connecting();
        let has_run = self.views.values().any(|view| view.run.is_some());
        let running = has_run || !self.shells.is_empty() || is_connecting || self.agent.current_recap().is_some();
        if running || self.dragging.is_some() || self.composer.scanning() || self.panel.is_scanning() || self.pasting.is_some() {
            ANIMATION
        } else if self.notice.is_some() || self.pressed.is_some() || self.is_dialog_live() {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(3600)
        }
    }

    fn tick(&mut self) {
        self.step += 1;
        self.composer.tick();
        self.panel.tick();
        self.notice.take_if(|(_, shown)| shown.elapsed() > NOTICE);
        self.pressed.take_if(|(_, pressed)| pressed.elapsed() > TWICE);
        if self.pasting.is_some_and(|since| since.elapsed() > clipboard::paste_time()) {
            self.pasted(Err("Nothing was pasted, because the clipboard did not answer in time."));
        }
        if let Some(at) = self.dragging {
            self.drag(at);
        }
        let ticked = std::mem::replace(&mut self.ticked, SystemTime::now());
        if ticked.elapsed().is_ok_and(|elapsed| elapsed > PAUSE) {
            self.restart_question();
        }
        self.expire_question();
    }

    fn work_done(&mut self, done: Done) {
        match done {
            // The user has gone on without this one.
            Done::Pasted(since, _) if self.pasting != Some(since) => {}
            Done::Pasted(_, pasted) => self.pasted(pasted),
            Done::List => self.settle(),
            // The config was loaded again in the meantime. The answer for the new one follows.
            Done::Models(config, _) if !Arc::ptr_eq(&config, &self.shared.config()) => {}
            Done::Models(_, failed) => {
                self.is_listed = true;
                self.settle();

                let has_model = self.agent.choice().is_some();
                // Before there is a provider, nothing has failed.
                let severe = !has_model && self.has_provider();
                let text = if has_model { failed.join("\n") } else { start::no_model(&self.shared, &failed).to_string() };
                if !text.is_empty() && text != self.list_problem {
                    self.main().push(Cell::Problem { text: text.clone(), severe });
                }
                self.list_problem = text;
            }
            Done::Servers => {
                // Now it is known how many of them work.
                self.show_header();
                for problem in self.shared.mcp.problems() {
                    self.warn(problem);
                }
            }
            Done::Setup(id, found) => self.setup_answered(&id, found),
            Done::Program(kind, tried) => self.program_answered(kind, tried),
            Done::Limits => {
                if let Some(Dialog::Text { title, pager, .. }) = &mut self.dialog
                    && title == USAGE
                {
                    pager.set_lines(usage::lines(&self.agent));
                }
            }
        }
    }

    fn agent_event(&mut self, id: &str, event: Event) {
        let is_main = id == self.agent.id;
        self.prepare_view(id);
        // Sessions that were left still send events while they end.
        let Some(view) = self.views.get_mut(id) else { return };

        match event {
            Event::Task(text) => view.transcript.push_live(Cell::Task(text)),
            Event::TasksDropped => view.transcript.discard_live(),
            Event::RunStarted => {
                let generated = view.agent.generated.load(Ordering::Relaxed);
                view.run = Some(Run { started: Instant::now(), generated, activity: None, retry: None });
                view.transcript.discard_live();
            }
            Event::RunEnded { outcome } => {
                view.run = None;
                view.transcript.discard_live();
                if is_main {
                    // The agent can have written notes.
                    self.show_memory();
                    self.run_ended(&outcome);
                } else {
                    self.side_ended(id);
                }
            }
            Event::Entry(index, entry) => {
                // The user can have gone to another branch while a recap was made.
                let is_elsewhere = matches!(entry, Entry::Recap { .. }) && !view.agent.session().is_visible(index);
                if !is_elsewhere {
                    view.transcript.add(index, &entry);
                }
                self.refresh_pins();
                // Only a subagent whose folder is gone changes it by itself.
                if let Entry::Cwd { cwd } = &entry {
                    self.show_new_folder(id, cwd);
                }
            }
            Event::Text(text) => view.transcript.text(&text),
            Event::Reasoning(text) => view.transcript.reasoning(&text),
            Event::Draft { index, name, arguments } => view.transcript.draft(index, &name, &arguments),
            Event::Retry { attempt, delay, error } => {
                view.transcript.discard_live();
                if let Some(run) = &mut view.run {
                    run.retry = Some((attempt, Instant::now() + delay, error));
                }
            }
            Event::Retract => view.transcript.discard_live(),
            Event::ToolStarted { id } => view.transcript.start_tool(&id),
            Event::ToolFinished(result) => {
                self.shells.retain(|shell| shell.id != result.call_id);
                view.transcript.finish_tool(result);
            }
            Event::ToolProgress { id, output } => view.transcript.set_output(&id, output),
            Event::ToolNote { id, note } => view.transcript.set_note(&id, note),
            Event::Activity(activity) => {
                if let Some(run) = &mut view.run {
                    run.activity = activity;
                }
            }
            Event::Approval(approval) => {
                let mut question = Question::new(*approval);
                if self.expired.is_some() {
                    question.deselect();
                }
                self.questions.push_back(question);
                self.alert("Approval needed");
            }
            Event::Warning(text) => view.transcript.push(Cell::Problem { text, severe: false }),
            Event::Error(text) => view.transcript.push(Cell::Problem { text, severe: true }),
            // While the agent works, its end is what the user waits for.
            Event::RecapEnded { outcome } if !self.agent.is_running() => self.alert_end(&outcome),
            Event::RecapEnded { .. } => {}
            // Comes after a subagent has ended too.
            Event::Changed if is_main => self.restore_unread(|child| !child.progress().status.is_open()),
            Event::Changed | Event::Idle => {}
        }
    }

    fn run_ended(&mut self, outcome: &Outcome) {
        // What was not sent returns to the input box, because nothing starts by itself after an interruption.
        if self.agent.queue().hold {
            self.restore_queue();
        }
        self.alert_end(outcome);
    }

    fn alert_end(&mut self, outcome: &Outcome) {
        match outcome {
            Outcome::Done | Outcome::Cut if !self.agent.subagents.has_active() => self.alert("Finished"),
            Outcome::Failed(_) => self.alert("Failed"),
            _ => {}
        }
    }

    /// Moves the queued messages of the main agent to the input box.
    fn restore_queue(&mut self) {
        take_back(self.agent.take_queue(), &mut self.composer);
    }

    /// Moves the messages that these subagents have not read to the input box.
    fn restore_unread(&mut self, is_meant: impl Fn(&Subagent) -> bool) {
        for child in self.agent.subagents.list().iter().filter(|child| is_meant(child)) {
            take_back(child.take_queue(&self.agent), &mut self.composer);
        }
    }

    /// Continues in the input box with the queued messages of the agent on screen.
    fn edit_queue(&mut self) {
        let messages = self.shown_child().map_or_else(|| self.shown().take_queue(), |child| child.take_queue(&self.agent));
        if take_back(messages, &mut self.composer) {
            self.focus = Focus::Input;
        }
    }

    /// Tells the user through the terminal when its window is not in front. Terminals without notifications ring the bell.
    fn alert(&mut self, text: &str) {
        let is_present = self.terminal_focused.unwrap_or_else(|| self.last_input.elapsed() < AWAY);
        if !is_present {
            self.requests.push(Request::Write(format!("\x1b]9;sai: {text}\x07\x07")));
        }
    }

    // Input.

    fn input(&mut self, event: Input) {
        if !matches!(event, Input::Mouse(_)) {
            self.held = None;
            self.drawn = false;
        }
        if matches!(event, Input::Mouse(_)) && self.expire_question() {
            return;
        }
        if matches!(event, Input::Key(_) | Input::Paste(_) | Input::Mouse(_)) {
            self.last_input = Instant::now();
            self.restart_question();
        }
        match event {
            Input::Key(key) if key.kind != KeyEventKind::Release => self.key(key),
            Input::Paste(text) => self.paste(&text),
            Input::Mouse(mouse) => self.mouse(mouse),
            Input::FocusGained => self.terminal_focused = Some(true),
            Input::FocusLost => self.terminal_focused = Some(false),
            _ => {}
        }
    }

    fn paste(&mut self, text: &str) {
        match &mut self.dialog {
            Some(Dialog::List { list, .. }) => list.type_filter(&paste_line(text)),
            Some(Dialog::Setup(setup)) => setup.paste(text),
            Some(Dialog::Variable(variable)) => variable.paste(text),
            Some(_) => {}
            None => {
                self.leave_list();
                // The side chat uses the model of the main agent.
                let agent = if self.focus == Focus::Side { self.agent.clone() } else { self.shown() };
                let takes_images = agent.choice().is_none_or(|choice| choice.model.config.images);
                if let Some(notice) = self.typing().paste(text, takes_images) {
                    self.tell(Icon::Stopped, notice);
                }
                if let Some(question) = self.question() {
                    question.typed();
                }
            }
        }
    }

    pub fn paste_clipboard(&mut self) {
        let since = Instant::now();
        self.pasting = Some(since);
        if browser::is_in_browser() {
            return self.paste_from_page();
        }
        let done = self.done.clone();
        tokio::task::spawn_blocking(move || done.send(Done::Pasted(since, clipboard::paste())));
    }

    /// Pastes what the page has sent once its ctrl+v is there too. The two come in any order.
    fn paste_from_page(&mut self) {
        // An old one has lost its ctrl+v to another program, such as an editor.
        self.from_page.retain(|(at, _)| at.elapsed().unwrap_or_default() < PASTE_TIME);
        if self.pasting.is_some()
            && let Some((_, pasted)) = self.from_page.pop_front()
        {
            self.pasted(pasted);
        }
    }

    fn pasted(&mut self, pasted: Result<Pasted, &'static str>) {
        self.pasting = None;
        // What was typed meanwhile comes now, and a question that has opened since is not what it was for.
        if let Some(question) = self.question() {
            question.settle();
        }
        match pasted {
            Ok(Pasted::Image(_)) if matches!(self.dialog, Some(Dialog::Setup(_) | Dialog::Variable(_))) => {
                self.tell(Icon::Failed, "Only text can be pasted here.");
            }
            Ok(Pasted::Image(image)) => {
                self.typing().attach(image);
                if let Some(question) = self.question() {
                    question.typed();
                }
            }
            Ok(Pasted::Text(text)) => self.paste(&text),
            Err(error) => self.tell(Icon::Failed, error),
        }
    }

    /// The question on screen. A dialog that the user has opened is finished first.
    fn question(&mut self) -> Option<&mut Question> {
        if self.questions.front().is_some_and(|question| question.approval.reply.is_closed()) {
            self.held = None;
        }
        self.questions.retain(|question| !question.approval.reply.is_closed());
        if self.dialog.is_some() { None } else { self.questions.front_mut() }
    }

    /// The deadline can pass between the last tick and a mouse event.
    fn expire_question(&mut self) -> bool {
        let expired = self.question().is_some_and(|question| question.time_left() == Some(Duration::ZERO));
        if expired {
            self.answer(Answer::Missing);
        }
        expired
    }

    /// Gives the user the whole time again to answer the question on screen.
    fn restart_question(&mut self) {
        if let Some(question) = self.questions.front_mut() {
            question.waiting_since = None;
        }
    }

    /// Whether keys go to a dialog or a question.
    pub fn is_covered(&self) -> bool {
        self.dialog.is_some() || !self.questions.is_empty()
    }

    fn answer(&mut self, answer: Answer) {
        self.held = None;
        if let Some(question) = self.questions.pop_front() {
            let _ = question.approval.reply.send(answer);
        }
        self.expired = None;
        // The next question takes the same place by itself, so a late enter must not allow it.
        if answer == Answer::Missing {
            self.expired = Some(Instant::now());
            self.questions.iter_mut().for_each(Question::deselect);
        }
    }

    pub(super) fn key(&mut self, pressed: KeyEvent) {
        let key = plain_key(pressed);
        let ctrl = |c| key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char(c);
        // Keys that were meant for the question that has just gone. More of them can follow.
        let is_answer = key.modifiers.is_empty() && matches!(key.code, KeyCode::Up | KeyCode::Down | KeyCode::Enter | KeyCode::Esc);
        if (is_answer || ctrl('c')) && self.expired.is_some_and(|expired| expired.elapsed() < SETTLE) {
            self.expired = Some(Instant::now());
            return;
        }
        let last = self.pressed.take();
        if key.code == KeyCode::Tab && last.as_ref().is_some_and(|(twice, sent)| *twice == Twice::Sent && sent.elapsed() < DOUBLE_TAB) {
            return;
        }
        let again = last.map(|(twice, _)| twice);
        if ctrl('z') {
            return self.requests.push(Request::Suspend);
        }
        if ctrl('c') {
            return self.cancel_key(again == Some(Twice::Quit));
        }
        // Works behind a question too, to read what led to it.
        if ctrl('o') && self.dialog.is_none() {
            return self.reading().toggle_details();
        }
        if ctrl('t') && self.dialog.is_none() {
            return self.toggle_thoughts();
        }
        if let Some(question) = self.question() {
            return match question.key(key) {
                Reply::Answer(answer) => self.answer(answer),
                Reply::Handled => {}
                Reply::Ignored => self.type_behind_question(key),
            };
        }
        if self.dialog.is_some() {
            return self.dialog_key(key);
        }
        if self.focus == Focus::Side {
            return self.side_key(key);
        }
        if self.focus != Focus::Input && self.focus_key(key) {
            return;
        }
        self.focus = Focus::Input;
        if key.code == KeyCode::Esc {
            let is_used = self.escape() || !self.composer.is_empty() || !self.agent.session().entries().iter().any(Entry::is_said);
            match again {
                _ if is_used => {}
                Some(Twice::Back) => self.open_tree().unwrap_or_else(|error| self.report(&error)),
                _ => self.pressed = Some((Twice::Back, Instant::now())),
            }
            return;
        }
        if self.shortcut(key) || (!self.composer.completing() && self.scroll_key(key)) {
            return;
        }
        // The agent or another program may have written a skill since the session started.
        if key.code == KeyCode::Char('/') && self.composer.is_empty() {
            self.load_skills();
        }
        match self.input_key(key) {
            Key::Submit(delivery) => self.submit(delivery),
            Key::Ignored if pressed.code == KeyCode::Down => self.focus_below(),
            _ => {}
        }
    }

    /// Gives a key to the input box and remembers when tab sends its text.
    pub fn input_key(&mut self, key: KeyEvent) -> Key {
        let result = self.typing().key(key);
        if result == Key::Submit(Delivery::FollowUp) {
            self.pressed = Some((Twice::Sent, Instant::now()));
        }
        result
    }

    /// What the user types while a question is open goes to the draft.
    fn type_behind_question(&mut self, key: KeyEvent) {
        if key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('v') {
            return self.paste_clipboard();
        }
        if !self.scroll_key(key)
            && self.typing().key(key) == Key::Handled
            && let Some(question) = self.question()
        {
            question.typed();
        }
    }

    /// Closes, clears or stops the nearest thing, and quits when pressed twice.
    fn cancel_key(&mut self, again: bool) {
        if let Some(question) = self.question() {
            if question.is_ready() {
                self.answer(Answer::Reject);
            }
            return;
        }
        if let Some(dialog) = self.dialog.take() {
            if let Dialog::Setup(setup) = dialog {
                self.close_setup(setup);
            }
            return;
        }
        if self.focus == Focus::Side {
            return self.cancel_side();
        }
        self.leave_list();
        if self.clear_input() || self.interrupt() {
            return;
        }
        if again {
            self.leave(Next::Quit).unwrap_or_else(|error| self.report(&error));
        } else {
            self.pressed = Some((Twice::Quit, Instant::now()));
        }
    }

    fn clear_input(&mut self) -> bool {
        let draft = self.composer.take();
        self.remember(&draft);
        !draft.text.is_empty()
    }

    /// Keeps what was typed for later sessions. Built-in commands would only be in the way there.
    pub fn remember(&self, prompt: &Prompt) {
        if !is_builtin(&prompt.text) {
            history::add(&self.agent.cwd(), &prompt.text_only());
        }
    }

    /// Stops the agent on screen. Returns false when there is nothing to stop.
    fn interrupt(&mut self) -> bool {
        if let Some(child) = self.shown_child() {
            return self.pause(&child);
        }
        if !self.is_main() {
            return false;
        }
        if self.agent.is_running() {
            // It can promise a compaction, which does not come any more. After the first press, it can say that one was cancelled.
            if !self.agent.is_stopping() {
                self.notice = None;
            }
            if self.agent.interrupt() {
                self.notify("The waiting compaction was cancelled.");
            }
            // At once, because the user can send the next message before the run has ended.
            self.restore_queue();
        } else if self.is_connecting() {
            self.restore_queue();
        } else if let Some(shell) = self.shells.last() {
            shell.cancel.cancel();
        } else {
            return self.agent.stop_recap();
        }
        true
    }

    /// Pauses a subagent for the user and tells the main agent. Returns false when it does not work.
    fn pause(&mut self, child: &Subagent) -> bool {
        let was_busy = child.progress().is_busy();
        // Without them, one that only waits to read them has nothing to do.
        let had_messages = take_back(child.take_queue(&self.agent), &mut self.composer);
        if child.pause(&self.agent) {
            child.tell_paused(&self.agent);
        }
        was_busy || had_messages || child.agent.is_running()
    }

    /// Whether messages wait because the model is not certain yet.
    fn is_connecting(&self) -> bool {
        !self.settled.is_cancelled() && !self.agent.queue().messages.is_empty()
    }

    /// Closes or stops the nearest thing. Returns false when there was nothing.
    fn escape(&mut self) -> bool {
        let is_main = self.is_main();
        if self.composer.close_popup() || self.composer.leave_shell() {
            return true;
        }
        let deselected = self.clear_selections();
        if (is_main && self.interrupt()) || deselected {
            return true;
        }
        if !self.current().is_following() {
            self.current().follow();
        } else if !is_main {
            self.view(&self.agent.id.clone());
        } else {
            return false;
        }
        true
    }

    pub fn scroll_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let transcript = self.reading();
        match key.code {
            KeyCode::PageUp => transcript.scroll(-transcript.page()),
            KeyCode::PageDown => transcript.scroll(transcript.page()),
            KeyCode::Up if ctrl => transcript.jump(false),
            KeyCode::Down if ctrl => transcript.jump(true),
            KeyCode::Home if ctrl => transcript.scroll_to_start(),
            KeyCode::End if ctrl => transcript.follow(),
            _ => return false,
        }
        true
    }

    pub fn move_command(&mut self, expected: Option<&str>) -> bool {
        let Some(id) = self.agent.background.move_latest(expected) else { return false };
        self.notify(format!("Moved to the background as {id}"));
        true
    }

    pub fn shortcut(&mut self, key: KeyEvent) -> bool {
        let alt = key.modifiers == KeyModifiers::ALT;
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let plain = key.modifiers.is_empty();
        match key.code {
            KeyCode::BackTab => self.cycle_effort().unwrap_or_else(|error| self.report(&error)),
            KeyCode::Tab if plain && self.typing().is_empty() => return self.shown().toggle_delivery(),
            KeyCode::Up if alt => self.edit_queue(),
            KeyCode::Up | KeyCode::Down => return self.pin_key(key),
            KeyCode::Char('s') if alt => drop(self.shown().force_send()),
            // On macOS, option+← arrives as alt+b too, and goes back a word in a draft.
            KeyCode::Char('b') if alt && self.typing().is_empty() => return self.move_command(None),
            KeyCode::Char('d') if ctrl && self.typing().is_empty() => {
                if !self.close_panel() {
                    self.leave(Next::Quit).unwrap_or_else(|error| self.report(&error));
                }
            }
            KeyCode::Char('l') if ctrl => self.open_models(),
            KeyCode::Char('g') if ctrl => self.requests.push(Request::Edit),
            KeyCode::Char('v') if ctrl => self.paste_clipboard(),
            _ => return false,
        }
        true
    }

    // The list of agents and the task counter below the input box.

    /// The session, its subagents that have not ended and the one that is shown, which has the filled icon.
    fn listed(&self) -> Vec<Item> {
        let mut children = self.agent.subagents.list();
        children.retain(|child| child.progress().status.is_open() || self.viewing == child.id());
        let mut items: Vec<Item> = children.iter().map(|child| self.agent_item(child)).collect();
        if !items.is_empty() {
            items.insert(0, Item::new(&self.agent.id, "Main", ""));
        }
        let mark = |item: Item| {
            let is_shown = item.id == self.viewing;
            Item { is_shown, ..item.current(is_shown) }
        };
        items.into_iter().map(mark).collect()
    }

    fn task_count(&self) -> String {
        let processes = self.agent.background.running_jobs().len();
        let watchers = self.agent.background.watchers().len();
        let counts = [(processes, "background process", "background processes"), (watchers, "watcher", "watchers")];
        counts.iter().filter(|(count, ..)| *count > 0).map(|&(count, one, many)| plural(count, one, many)).collect::<Vec<_>>().join(", ")
    }

    fn focus_below(&mut self) {
        let items = self.listed();
        // The session itself is above them and already in view.
        let shown = if self.is_main() { items.get(1) } else { items.iter().find(|item| item.id == self.viewing) };
        if let Some(item) = shown {
            self.focus = Focus::Agents(item.id.clone());
        } else if !self.task_count().is_empty() {
            self.focus = Focus::Tasks;
        }
    }

    /// Returns whether the key was for the focused list. Other keys go to the input box.
    fn focus_key(&mut self, key: KeyEvent) -> bool {
        if self.scroll_key(key) || self.pin_key(key) {
            return true;
        }
        let items = self.listed();
        match (&self.focus, key.code) {
            (_, KeyCode::Esc) => self.focus = Focus::Input,
            // While a row is selected, the draft is not what the user looks at, so it is not sent.
            (_, KeyCode::Tab) if !self.composer.is_empty() => self.focus = Focus::Input,
            // Takes back the queue, see `shortcut`.
            (_, KeyCode::Up) if key.modifiers == KeyModifiers::ALT => return false,
            (Focus::Tasks, KeyCode::Up) => {
                self.focus = items.last().map_or(Focus::Input, |item| Focus::Agents(item.id.clone()));
            }
            (Focus::Tasks, KeyCode::Down) => {}
            (Focus::Tasks, KeyCode::Enter) => {
                self.focus = Focus::Input;
                self.open_tasks();
            }
            (Focus::Agents(id), code) => {
                let index = items.iter().position(|item| item.id == *id).unwrap_or(0);
                match code {
                    KeyCode::Up if index == 0 => self.focus = Focus::Input,
                    KeyCode::Up => self.focus = Focus::Agents(items[index - 1].id.clone()),
                    KeyCode::Down if index + 1 < items.len() => self.focus = Focus::Agents(items[index + 1].id.clone()),
                    KeyCode::Down if !self.task_count().is_empty() => self.focus = Focus::Tasks,
                    KeyCode::Down => {}
                    KeyCode::Enter => {
                        let id = id.clone();
                        self.view(&id);
                    }
                    // Without ctrl, it could be the start of a message.
                    KeyCode::Char('x') if key.modifiers == KeyModifiers::CONTROL => {
                        let id = id.clone();
                        self.stop_agent(&id);
                    }
                    _ => return false,
                }
            }
            _ => return false,
        }
        true
    }

    fn child(&self, id: &str) -> Option<Arc<Subagent>> {
        self.agent.subagents.find(id).ok()
    }

    /// Adds the view of a subagent.
    fn prepare_view(&mut self, id: &str) {
        if self.views.contains_key(id) {
            return;
        }
        let Some(child) = self.child(id) else { return };
        let cwd = child.agent.cwd();
        let mut transcript = Transcript::load_first(&child.agent.session(), child.opened);
        transcript.set_cwd(&cwd);
        transcript.set_header(self.header(&cwd, false));
        self.views.insert(id.into(), View::new(child.agent.clone(), transcript));
    }

    /// Shows the folder in which a subagent goes on.
    fn show_new_folder(&mut self, id: &str, cwd: &Path) {
        let header = self.header(cwd, id == self.agent.id);
        if let Some(view) = self.views.get_mut(id) {
            view.transcript.set_header(header);
        }
        if id == self.viewing {
            self.enter_shown_folder();
        }
    }

    /// Gives the input box the files and skills of the agent on screen. A command with `!` runs in the folder of the main agent.
    pub fn enter_shown_folder(&mut self) {
        self.composer.set_cwd(self.shown().cwd());
        self.composer.set_shell_cwd(self.agent.cwd());
        self.load_skills();
    }

    pub fn view(&mut self, id: &str) {
        self.prepare_view(id);
        if self.viewing != id && self.views.contains_key(id) {
            self.viewing = id.into();
            if self.shown().cwd() != self.composer.cwd() {
                self.enter_shown_folder();
            }
            if self.shown().provider_kind().and_then(|kind| self.shared.limits(kind)).is_some_and(|plan| plan.current().is_empty()) {
                self.show_limits();
            }
        }
        self.current().follow();
    }

    // Sending.

    fn submit(&mut self, delivery: Delivery) {
        // A session that is opened after the first list was closed keeps its own model.
        self.asked = None;
        let draft = self.composer.take();
        self.remember(&draft);
        // A space in front of `/` or `!` makes a message of it.
        let text = draft.text.trim_end();
        if let Some(command) = text.strip_prefix('!').map(str::trim).filter(|command| !command.is_empty()) {
            if !draft.images.is_empty() {
                return self.give_back(&anyhow!("A shell command cannot use an image."));
            }
            return self.run_shell(command.into());
        }
        if let Some((name, argument)) = split_command(text) {
            self.load_skills();
            if let Some(result) = self.command(name, argument, &draft.images) {
                return result.unwrap_or_else(|error| self.give_back(&error));
            }
            match prompt::expand_skill(text, &self.skills) {
                Ok(Some(text)) => return self.send(Prompt { text, images: draft.images }, delivery),
                Ok(None) => {}
                Err(error) => return self.give_back(&error),
            }
            // Absolute paths also start with a slash.
            if !name.contains('/') {
                return self.give_back(&anyhow!("There is no command named /{name}. Put a space before the / to send it as text."));
            }
        }
        if !text.is_empty() || !draft.images.is_empty() {
            self.send(draft, delivery);
        }
    }

    /// Returns what could not be sent to the input box.
    fn give_back(&mut self, error: &anyhow::Error) {
        self.composer.put_back();
        self.report(error);
    }

    pub fn has_provider(&self) -> bool {
        !self.shared.config().providers.is_empty()
    }

    /// Sends a message to the agent on screen.
    fn send(&mut self, prompt: Prompt, delivery: Delivery) {
        if !self.has_provider() {
            self.composer.put_back();
            return self.tell(Icon::Failed, NO_PROVIDER);
        }
        if let Err(error) = check_images(&self.shown(), &prompt) {
            return self.give_back(&error);
        }
        let content = prompt.into_content();
        match self.shown_child() {
            Some(child) => child.submit(&self.agent, content, delivery),
            None => self.agent.submit(content, delivery),
        }
        self.current().follow();
    }

    /// Runs a command for the main agent. A subagent stores nothing between its runs and stops all commands at the end of one.
    fn run_shell(&mut self, command: String) {
        let id = new_id();
        let cancel = CancellationToken::new();
        self.view(&self.agent.id.clone());
        self.main().start_shell(&id, &command);
        self.shells.push(Shell { id: id.clone(), command: command.clone(), cancel: cancel.clone() });
        self.agent.shell(command, id, cancel);
    }

    // Mouse.

    /// The transcript of the panel or the conversation. Without a choice it is the one that a drag started in.
    fn pane(&mut self, on_panel: Option<bool>) -> &mut Transcript {
        let on_panel = on_panel.unwrap_or(self.drag_on_panel) && self.panel_transcript().is_some();
        if on_panel { self.panel_transcript().expect("the panel shows one") } else { self.current() }
    }

    /// The input box that a drag began in.
    fn held_input(&mut self) -> Option<&mut Composer> {
        match &mut self.panel.side {
            _ if !self.drag_in_input => None,
            Some(side) if self.drag_on_panel => Some(&mut side.composer),
            _ => Some(&mut self.composer),
        }
    }

    fn drag(&mut self, at: (u16, u16)) {
        self.dragging = Some(at);
        match self.held_input() {
            Some(input) => input.drag(at),
            None => self.pane(None).drag(at.0, at.1),
        }
    }

    fn wheel(&mut self, at: (u16, u16), direction: isize) {
        let rows = direction * WHEEL_ROWS;
        if let Some(list) = self.dialog.as_mut().and_then(Dialog::list) {
            return list.step(direction);
        }
        match &mut self.dialog {
            Some(Dialog::Text { pager, .. }) => pager.scroll(rows),
            Some(_) => {}
            None => {
                if !self.question().is_some_and(|question| question.scroll(rows)) {
                    let on_panel = self.panel.is_under(at);
                    self.pane(Some(on_panel)).scroll(rows);
                }
            }
        }
    }

    /// The long text on screen, in a dialog or a question.
    fn pager(&mut self) -> Option<&mut Pager> {
        if self.dialog.is_none() {
            return self.question().map(|question| &mut question.pager);
        }
        match &mut self.dialog {
            Some(Dialog::Text { pager, .. }) => Some(pager),
            _ => None,
        }
    }

    /// Moves the scroll bar of a dialog or a question. Returns whether the pointer holds it.
    fn move_pager_bar(&mut self, mouse: MouseEvent) -> bool {
        self.pager().is_some_and(|pager| match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => pager.press(mouse.column, mouse.row),
            MouseEventKind::Drag(MouseButton::Left) => pager.drag(mouse.row),
            _ => false,
        })
    }

    /// Removes the selection in the conversation, the panel or an input box. Returns whether there was one.
    pub fn clear_selections(&mut self) -> bool {
        let on_panel = self.panel_transcript().is_some_and(Transcript::clear_selection);
        let in_side = self.panel.side.as_mut().is_some_and(|side| side.composer.clear_selection());
        self.current().clear_selection() | self.composer.clear_selection() | on_panel | in_side
    }

    /// Ends what the mouse button holds. Returns whether there was something.
    fn release(&mut self) -> bool {
        if self.pager().is_some_and(Pager::release) || self.release_panel() {
            return true;
        }
        if self.dragging.take().is_none() {
            return false;
        }
        let selected = match self.held_input() {
            Some(input) => input.release(),
            None => self.pane(None).release(),
        };
        if let Some(text) = selected {
            self.copy(&text);
        }
        true
    }

    fn action_at(&self, at: (u16, u16)) -> Option<Action> {
        if !self.drawn {
            return None;
        }
        if self.dialog.is_some() {
            return self.dialog_hit(at).map(Action::Dialog);
        }
        if let Some(question) = self.questions.front() {
            if self.expired.is_some_and(|time| time.elapsed() < SETTLE) {
                return None;
            }
            return question.hit(at).map(Action::Question);
        }
        if self.popup_area.contains(at.into()) {
            return self.conversation_hit(at).map(Action::Conversation);
        }
        if let Some(action) = self.status_hit(at) {
            return Some(Action::Status(action));
        }
        if self.more_area.contains(at.into()) {
            return Some(Action::More);
        }
        if let Some((_, focus)) = self.below.iter().find(|(area, _)| area.contains(at.into())) {
            return Some(Action::Below(focus.clone()));
        }
        self.conversation_hit(at).map(Action::Conversation)
    }

    fn press_item(&mut self, at: (u16, u16)) -> bool {
        let action = self.action_at(at);
        // A second click must not act on a control that has just taken the first one's place.
        if self.clicked.take().is_some_and(|(place, time)| place == at && time.elapsed() < DOUBLE_CLICK)
            && !action.as_ref().is_some_and(Action::is_step)
        {
            self.clicked = Some((at, Instant::now()));
            return true;
        }
        let Some(action) = action else { return false };
        self.held = Some(Press { at, viewing: self.viewing.clone(), action });
        true
    }

    /// The list, call or conversation can have changed while the mouse was down.
    fn release_item(&mut self, at: (u16, u16)) {
        let Some(held) = self.held.take() else { return };
        if held.at != at || held.viewing != self.viewing || self.action_at(at).as_ref() != Some(&held.action) {
            return;
        }
        self.clicked = Some((at, Instant::now()));
        self.drawn = false;
        match held.action {
            Action::Question(hit) => {
                if let Some(question) = self.questions.front_mut()
                    && let Reply::Answer(answer) = question.click(hit)
                {
                    self.answer(answer);
                }
            }
            Action::Dialog(hit) => self.activate_dialog(hit),
            Action::Conversation(hit) => self.activate_conversation(hit),
            Action::Status(hit) => self.activate_status(hit),
            Action::More => self.open_agents(),
            Action::Below(focus) => {
                self.focus = focus;
                self.focus_key(KeyCode::Enter.into());
            }
        }
    }

    fn mouse(&mut self, mouse: MouseEvent) {
        let at = (mouse.column, mouse.row);
        self.panel.point(at);
        if !matches!(mouse.kind, MouseEventKind::Up(MouseButton::Left)) {
            self.held = None;
        }
        match mouse.kind {
            MouseEventKind::Up(MouseButton::Left) if self.held.is_some() => self.release_item(at),
            _ if self.move_pager_bar(mouse) => {}
            MouseEventKind::ScrollUp => self.wheel(at, -1),
            MouseEventKind::ScrollDown => self.wheel(at, 1),
            MouseEventKind::Down(MouseButton::Left) if self.press_item(at) || self.popup_area.contains(at.into()) => {}
            MouseEventKind::Down(MouseButton::Left) if self.press_panel(at) => {}
            MouseEventKind::Drag(MouseButton::Left) if self.drag_panel(at.0) => {}
            MouseEventKind::Down(MouseButton::Left) => {
                self.clear_selections();
                self.drag_on_panel = self.panel.contains(at);
                if self.input_area.contains(at.into()) {
                    self.focus = Focus::Input;
                } else if self.drag_on_panel && self.panel.shows_side() {
                    self.focus = Focus::Side;
                }
                self.drag_in_input = self.input_area.contains(at.into()) || self.panel.input.contains(at.into());
                if let Some(input) = self.held_input() {
                    input.press(at);
                    self.dragging = Some(at);
                } else if self.pane(None).contains(at.0, at.1) {
                    self.pane(None).press(at.0, at.1);
                    self.dragging = Some(at);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.dragging.is_some() => self.drag(at),
            MouseEventKind::Up(MouseButton::Left) => drop(self.release()),
            _ => {}
        }
    }

    // Drawing.

    fn draw(&mut self, frame: &mut Frame) {
        self.status_hits = StatusHits::default();
        self.drawn = !frame.area().is_empty();
        if !self.drawn {
            return;
        }
        let mut rest = frame.area();
        let mut take = |height: usize| take_rows(&mut rest, height);
        let width = frame.area().width;
        let height = frame.area().height;

        self.below.clear();
        self.more_area = Rect::default();
        let footer = take(1);
        self.refresh_dialog();
        let has_question = self.question().is_some();
        let has_dialog = has_question || self.dialog.is_some();
        let listed = if has_dialog { Vec::new() } else { self.listed() };
        // Keys go back to the input box when the focused row is gone, or when a dialog or a question opens.
        let is_gone = match &self.focus {
            Focus::Input | Focus::Side => false,
            Focus::Agents(id) => !listed.iter().any(|item| item.id == *id),
            Focus::Tasks => has_dialog || self.task_count().is_empty(),
        };
        if is_gone {
            self.focus = Focus::Input;
        }
        self.prepare_transcripts();
        self.draw_footer(frame, inset(footer));
        let agents = take(listed.len().min(AGENT_ROWS));
        self.draw_agents(frame, inset(agents), &listed);

        // What is said about the conversation is only below it, so that it does not move the text in the panel.
        let split = self.split(width);
        let force = format!("{ALT}+s");
        let (queue, keys) = self.queue_lines(&force);
        let (status, escape) = self.status_lines(split.map_or(width, |(conversation, _)| conversation).saturating_sub(MARGIN).into());
        let status_rows = if status.is_empty() { 1 } else { status.len() + 2 };

        let most = height.saturating_sub(4);
        (self.input_area, self.popup_area) = Default::default();
        let input = match (self.question(), has_dialog) {
            (Some(question), _) => {
                let wanted = question.height(width, most);
                let area = take(wanted.into());
                question.draw(frame, area);
                area
            }
            (None, true) => {
                let area = take(self.dialog_height(width).min(most.max(LEAST_ROWS)).into());
                self.draw_dialog(frame, area);
                area
            }
            (None, false) => {
                let area = take(self.composer.height(width, (height / 2).max(3)).into());
                // Otherwise the user would type into a side chat that is not on screen.
                let other_rows = if split.is_some() { 1 } else { queue.len() + status_rows };
                if self.focus == Focus::Side && usize::from(area.y) < MIN_PANEL_ROWS + other_rows {
                    self.focus = Focus::Input;
                    self.tell(Icon::Stopped, "The window is too low for the side chat.");
                }
                let placeholder = if self.shown().is_running() { "Steer or follow up" } else { "Ask anything" };
                self.composer.draw(frame, area, self.focus == Focus::Input, placeholder);
                self.input_area = area;
                area
            }
        };

        if split.is_some() {
            // The last row is for notices.
            let conversation = self.draw_panel(frame, Rect { height: rest.height.saturating_sub(1), ..rest });
            rest = Rect { height: rest.height, ..conversation };
        }
        let text = inset(rest);
        let queue_area = take_rows(&mut rest, queue.len());
        // The keys are just above the last blank row. A short window can cut them off.
        if !keys.is_empty() && usize::from(queue_area.height) >= queue.len() - 1 && text.width > 2 {
            let y = queue_area.y + (queue.len() - 2) as u16;
            self.status_hits.queue.add(Rect::new(text.x + 2, y, text.width - 2, 1), keys);
        }
        for (y, line) in (queue_area.y..queue_area.bottom()).zip(queue) {
            frame.buffer_mut().set_line(text.x, y, &truncate(&line, text.width.into()), text.width);
        }
        // A blank row stays above and below them.
        let status_area = take_rows(&mut rest, status_rows);
        for (y, line) in (status_area.y + 1..status_area.bottom().saturating_sub(1)).zip(status) {
            if y == status_area.y + 1
                && let Some(action) = &escape
            {
                let width = row::line_width(&line);
                let key = hints([("esc", action.label())]).width();
                if width <= usize::from(text.width) && key <= width {
                    let area = Rect::new(text.x + (width - key) as u16, y, key as u16, 1);
                    self.status_hits.buttons.push((area, StatusHit::Escape(action.clone())));
                }
            }
            frame.buffer_mut().set_line(text.x, y, &truncate(&line, text.width.into()), text.width);
        }

        if split.is_none() {
            rest = self.draw_panel(frame, rest);
        }
        if rest.is_empty() {
            self.current().hide();
        } else {
            self.current().draw(frame.buffer_mut(), rest);
        }
        self.draw_notice(frame, input);
        if !has_dialog && self.focus == Focus::Input {
            self.popup_area = self.composer.draw_popup(frame, Rect { y: 0, height: input.y, ..input });
        }
    }

    /// Tells all transcripts what this frame shows.
    fn prepare_transcripts(&mut self) {
        let movable = if !self.is_covered() && self.typing().is_empty() { self.agent.background.latest_foreground() } else { None };
        self.main().set_movable(movable.as_ref().and_then(|job| Some((job.call.as_deref()?, job.id.as_str()))));
        let titles = self.agent.subagents.list().iter().map(|child| (child.id().into(), child.title.clone())).collect();
        self.main().set_titles(titles);
        let is_icon_off = self.step / BLINK % 2 == 1;
        let shows_thoughts = self.shared.state.read().unwrap().thoughts;
        for view in self.views.values_mut() {
            view.transcript.set_blink(is_icon_off);
            view.transcript.set_thoughts(shows_thoughts);
            view.transcript.set_skills(&self.skill_files);
        }
    }

    fn escape_action(&self) -> Option<Escape> {
        if self.is_covered() || self.focus != Focus::Input || self.composer.completing() {
            return None;
        }
        let view = &self.views[&self.viewing];
        let action = if self.is_connecting() && self.is_main() {
            Escape::Cancel
        } else if self.is_main()
            && let Some(run) = &view.run
        {
            Escape::Run(run.started)
        } else if self.is_main()
            && let Some(shell) = self.shells.last()
        {
            Escape::Shell(shell.id.clone())
        } else if self.is_main()
            && let Some(recap) = self.agent.current_recap()
        {
            Escape::Recap(recap.started)
        } else if !view.transcript.is_following() {
            Escape::Follow
        } else if !self.is_main() {
            Escape::Main
        } else {
            return None;
        };
        Some(if self.composer.is_shell() { Escape::LeaveShell } else { action })
    }

    /// What the agent on screen is doing, and below it the recap that is being made. The key is where it acts.
    fn status_lines(&self, width: usize) -> (Vec<Line<'static>>, Option<Escape>) {
        let is_main = self.is_main();
        let recap = self.agent.current_recap().filter(|_| is_main);
        let view = &self.views[&self.viewing];
        let is_asked = self.questions.iter().any(|question| !question.is_of_side());
        let is_connecting = is_main && self.is_connecting();
        let action = self.escape_action();
        let mut escape = action.as_ref().map(|action| hint("esc", action.label()).to_vec());

        let label = match view.activity() {
            _ if is_asked => Some("Waiting for approval".into()),
            Some(activity) => Some(activity),
            None if is_connecting => Some("Connecting".into()),
            None if self.shown_child().is_some_and(|child| child.progress().status == Status::Queued) => Some("Queuing".into()),
            None => None,
        };
        let mut lines = Vec::new();
        match label {
            Some(label) => lines.push(self.progress_line(label, view.progress(), escape.take(), width)),
            None if recap.is_some() && self.shells.is_empty() => {}
            None => lines.extend(escape.take().map(Line::from)),
        }
        if let Some(recap) = recap {
            let mut label = Line::from("Making a recap");
            if let Some(retry) = retry_label(&recap.retry) {
                label.push_span(" · ");
                label.spans.extend(retry.spans);
            }
            let progress = (recap.started.elapsed(), 0);
            lines.push(self.progress_line(label, Some(progress), escape, width));
        }
        (lines, action)
    }

    /// What is being done, for how long, how many tokens the model has written for it and the key that acts on it.
    pub fn progress_line(
        &self,
        label: Line<'static>,
        progress: Option<(Duration, u64)>,
        key: Option<Vec<Span<'static>>>,
        width: usize,
    ) -> Line<'static> {
        let label = label.patch_style(bold());
        let taken = |facts: &[Vec<Span>]| 2 + facts.iter().flatten().map(Span::width).sum::<usize>() + 3 * facts.len();
        let mut facts: Vec<Vec<Span>> = Vec::new();
        facts.extend(progress.map(|(elapsed, _)| vec![Span::styled(format_duration(elapsed), dim())]));
        facts.extend(key);

        // The number of tokens is shown when there is room, and a long label is cut, so that the key stays in view.
        if let Some((_, tokens)) = progress {
            let count = vec![Span::styled(count_tokens(tokens), dim())];
            if tokens > 0 && row::line_width(&label) + taken(&facts) + 3 + count[0].width() <= width {
                facts.insert(1, count);
            }
        }
        let label = truncate(&label, width.saturating_sub(taken(&facts)));
        let mut first = vec![Span::styled(SPINNER[self.step % SPINNER.len()], accent()), Span::raw(" ")];
        first.extend(label.spans);
        facts.insert(0, first);
        Line::from(facts.join(&Span::styled(" · ", dim())))
    }

    fn queue_lines<'a>(&mut self, force: &'a str) -> (Vec<Line<'static>>, Vec<(&'a str, &'static str)>) {
        let is_empty = self.typing().is_empty();
        let is_starting = match self.shown_child() {
            Some(child) => child.progress().status == Status::Running,
            None => self.settled.is_cancelled(),
        };
        let agent = self.shown();
        let queue = agent.queue();
        let is_running = agent.is_running();
        // When a subagent does not run, its tasks are already in the conversation.
        let task = |text| Waiting { content: vec![Part::text(text)], delivery: Delivery::Steer };
        let tasks = queue.tasks().filter(|_| is_running).map(task).collect();
        let mut lines = waiting_lines(&tasks, |_| FROM_MAIN);
        // Between sending and the start of the run, the queue would only flash up.
        if queue.messages.is_empty() || (!is_running && is_starting) {
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            return (lines, Vec::new());
        }
        lines.extend(waiting_lines(&queue.messages, Delivery::name));
        let mut keys = Vec::new();
        if !self.is_covered() {
            let delivery = queue.other_delivery();
            let other = if delivery == Delivery::FollowUp { "follow up" } else { "steer" };
            let run = self.views[&self.viewing].run.as_ref().map(|run| run.started);
            self.status_hits.waiting = Some((queue.messages.len(), delivery, run));
            if is_running && is_empty {
                keys.push(("tab", other));
            }
            if is_running {
                keys.push((force, "send now"));
            }
            keys.push((EDIT_KEY, "edit"));
            let mut hint = hints(keys.iter().copied());
            hint.spans.insert(0, Span::raw("  "));
            lines.push(hint);
        }
        lines.push(Line::default());
        (lines, keys)
    }

    fn draw_agents(&mut self, frame: &mut Frame, area: Rect, items: &[Item]) {
        let selected = match &self.focus {
            Focus::Agents(id) => items.iter().position(|item| item.id == *id),
            _ => None,
        };
        let kept = selected.or_else(|| items.iter().position(|item| item.is_shown)).unwrap_or(0);
        let (first, rows) = visible_rows(items.len(), area.height.into(), kept);
        for (y, (index, item)) in (area.y..area.bottom()).zip(items.iter().enumerate().skip(first).take(rows)) {
            let chosen = selected == Some(index);
            let width = usize::from(area.width);
            let mut keys = Line::default();
            let mut stop_width = 0;
            if chosen {
                let view = ("enter", "view");
                let stop = ("ctrl+x", "stop");
                let active = self.child(&item.id).is_some_and(|child| child.progress().status.is_open());
                keys = hints([view].into_iter().chain(active.then_some(stop)));
                if keys.width() + 2 > width {
                    keys = hints([view]);
                } else if active {
                    stop_width = hints([stop]).width();
                }
                keys.spans.insert(0, Span::raw("  "));
            }
            let mut line = item_line(item, chosen, true, width.saturating_sub(keys.width()));
            if stop_width > 0 {
                let x = row::line_width(&line) + keys.width() - stop_width;
                let stop = Rect::new(area.x + x as u16, y, stop_width as u16, 1);
                self.status_hits.buttons.push((stop, StatusHit::Stop(item.id.clone())));
            }
            line.spans.extend(keys.spans);
            frame.buffer_mut().set_line(area.x, y, &line, area.width);
            self.below.push((Rect { y, height: 1, ..area }, Focus::Agents(item.id.clone())));
        }
        if rows < area.height.into() && first + rows < items.len() {
            let more = Line::styled(format!("  … {} more", items.len() - first - rows), dim());
            self.more_area = Rect { y: area.bottom() - 1, height: 1, ..area };
            frame.buffer_mut().set_line(area.x, self.more_area.y, &more, area.width);
        }
    }

    fn draw_footer(&mut self, frame: &mut Frame, area: Rect) {
        let width = usize::from(area.width);
        let mut right = Vec::new();
        // What has the focus is always shown.
        let mut kept = 0;
        let tasks = self.task_count();
        if !tasks.is_empty() {
            if self.focus == Focus::Tasks {
                right.extend([Span::styled(format!("› {tasks}"), accent()), Span::raw(" ")]);
                right.extend(hints([("enter", "open")]).spans);
                kept = right.len();
            } else {
                right.push(Span::styled(tasks, accent()));
            }
        }
        let tasks_width: usize = right.iter().map(Span::width).sum();
        if !right.is_empty() {
            right.push(Span::styled(" · ", dim()));
        }
        let mode = self.shared.state.read().unwrap().permissions;
        // The more a mode does without a question, the more it stands out.
        let style = match mode {
            Mode::Manual => success(),
            Mode::Auto => accent(),
            Mode::Yolo => warning(),
        };
        let permission = format!("{} mode", mode.name());
        let mode_width = row::width(&permission);
        right.push(Span::styled(permission, style));
        let has_mode = right.iter().map(Span::width).sum::<usize>() + 20 < width;
        if !has_mode {
            right.truncate(kept);
        }

        let right = truncate(&Line::from(right), width.saturating_sub(1));
        let room = if right.spans.is_empty() { width } else { width.saturating_sub(right.width() + 3) };
        let start = area.right().saturating_sub(1 + right.width() as u16);
        self.below.push((Rect { x: start, width: tasks_width.min(right.width()) as u16, ..area }, Focus::Tasks));
        if has_mode {
            let x = area.right() - 1 - mode_width as u16;
            self.status_hits.buttons.push((Rect::new(x, area.y, mode_width as u16, 1), StatusHit::Command("permissions")));
        }
        let facts = self.footer_facts(Rect { width: room as u16, ..area });
        let buffer = frame.buffer_mut();
        buffer.set_line(start, area.y, &right, area.width);
        buffer.set_line(area.x, area.y, &truncate(&facts, room), area.width);
    }

    /// The row above the input box is always empty, so nothing moves when a message appears there.
    fn draw_notice(&mut self, frame: &mut Frame, input: Rect) {
        let notice = match (&self.pressed, &self.notice) {
            (Some((Twice::Quit, _)), _) => hints([("ctrl+c again", "quit")]),
            (Some((Twice::Back, _)), _) => hints([("esc again", "go back")]),
            (_, Some((notice, _))) => notice.clone(),
            (_, None) => return,
        };
        let Some(y) = input.y.checked_sub(1) else { return };
        let input = inset(input);
        let room = input.width.saturating_sub(1);
        let cut = row::line_width(&notice) > usize::from(room);
        let notice = truncate(&notice, room.into());
        let width = row::line_width(&notice) as u16;
        let x = input.x + room - width;
        self.status_hits.notice = Rect::new(x, y, width, 1);
        if let Some((twice, time)) = &self.pressed
            && !cut
        {
            let key = match twice {
                Twice::Back => Some(KeyEvent::from(KeyCode::Esc)),
                Twice::Quit => Some(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
                Twice::Sent => None,
            };
            if let Some(key) = key {
                self.status_hits.buttons.push((self.status_hits.notice, StatusHit::Again(*time, key)));
            }
        }
        frame.buffer_mut().set_line(x, y, &notice, room);
    }

    /// The name of the session, the model, the folder, and what the session uses.
    /// Without enough room, the folder is cut at its start or left out, and then the end of the line is cut.
    fn footer_facts(&mut self, area: Rect) -> Line<'static> {
        let room = usize::from(area.width);
        let agent = self.shown();
        let (model, name_width) = match agent.choice() {
            Some(choice) => (single_line(&choice.label()), row::width(&single_line(choice.model.label()))),
            None if self.is_listed => ("no model".into(), room),
            None => ("connecting".into(), room),
        };
        let mut parts = vec![("model", vec![Span::styled(model, accent().patch(bold()))])];
        parts.extend(usage::context(&agent).map(|usage| ("usage", Vec::from(usage))));
        let cost = agent.cost();
        if cost > 0.0 {
            parts.push(("usage", vec![Span::styled(format_cost(cost), Style::new().fg(theme().cost))]));
        }
        let mut taken: usize = parts.iter().map(|(_, part)| row::line_width(&Line::from(part.clone())) + 3).sum();
        let limits = agent.provider_kind().and_then(|kind| self.shared.limits(kind)).map(|plan| plan.current()).unwrap_or_default();
        if !limits.is_empty() {
            let limit = |limit: &Limit| vec![Span::styled(format!("{} ", limit.short), dim()), usage::percent(limit)];
            let shown = limits.iter().map(limit).collect::<Vec<_>>().join(&Span::raw(" "));
            let width = row::line_width(&Line::from(shown.clone()));
            if taken + width > room && width + 3 < room {
                parts.truncate(1);
                parts[0].1 = truncate(&Line::from(std::mem::take(&mut parts[0].1)), room - width - 3).spans;
                taken = room + 3;
            } else {
                taken += width + 3;
            }
            parts.push(("usage", shown));
        }

        let name = self.agent.session().name().map(|name| Line::styled(single_line(name), bold()));
        let available = if limits.is_empty() { room / 3 } else { (room / 3).min(room.saturating_sub(taken)) };
        let name = name.filter(|_| available > 0).map(|name| truncate(&name, MAX_NAME.min(available)));
        let taken = taken + name.as_ref().map_or(0, |name| row::line_width(name) + 3);
        let path = display_path(&agent.cwd());
        let shorter = path.match_indices('/').map(|(start, _)| format!("…{}", &path[start..]));
        let folder = std::iter::once(path.clone()).chain(shorter).find(|folder| row::width(folder) + taken <= room);
        if let Some(folder) = folder {
            parts.insert(1, ("cd", vec![Span::styled(folder, Style::new().fg(theme().folder))]));
        }
        parts.splice(..0, name.map(|name| ("rename", name.spans)));

        let mut line = Line::default();
        let mut column = 0;
        for (command, spans) in parts {
            if column > 0 {
                line.push_span(Span::styled(" · ", dim()));
                column += 3;
            }
            let width = spans.iter().map(|span| row::width(&span.content)).sum::<usize>();
            let mut target = |offset, count: usize, command| {
                let width = count.min(room.saturating_sub(column + offset));
                if width > 0 {
                    let area = Rect::new(area.x + (column + offset) as u16, area.y, width as u16, 1);
                    self.status_hits.buttons.push((area, StatusHit::Command(command)));
                }
            };
            if command == "model" && width > name_width {
                target(0, name_width, "model");
                target(name_width + 1, width - name_width - 1, "effort");
            } else {
                target(0, width, command);
            }
            column += width;
            line.spans.extend(spans);
        }
        line
    }

    fn status_hit(&self, at: (u16, u16)) -> Option<StatusHit> {
        let hits = &self.status_hits;
        if !hits.notice.contains(at.into())
            && let Some(key) = hits.queue.at(at)
            && let Some((count, delivery, run)) = hits.waiting
        {
            return Some(StatusHit::Queue { key, count, delivery, run });
        }
        hits.buttons.iter().find(|(area, _)| area.contains(at.into())).map(|(_, hit)| hit.clone())
    }

    fn activate_status(&mut self, hit: StatusHit) {
        match hit {
            StatusHit::Escape(action) => {
                if self.escape_action().as_ref() == Some(&action)
                    && (!self.is_main() || self.agent.is_running() == self.views[&self.viewing].run.is_some())
                {
                    if matches!(action, Escape::Follow | Escape::Main) {
                        self.clear_selections();
                    }
                    self.key(KeyCode::Esc.into());
                }
            }
            StatusHit::Queue { key, count, delivery, run } => {
                let agent = self.shown();
                let queue = agent.queue();
                let current = self.views[&self.viewing].run.as_ref().map(|run| run.started);
                if current != run
                    || agent.is_running() != run.is_some()
                    || queue.messages.len() != count
                    || queue.other_delivery() != delivery
                {
                    return;
                }
                drop(queue);
                self.shortcut(key);
            }
            StatusHit::Stop(id) => {
                if self.focus == Focus::Agents(id) {
                    self.focus_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
                }
            }
            StatusHit::Again(time, key) => {
                if self.pressed.as_ref().is_some_and(|(_, pressed)| *pressed == time) && time.elapsed() < TWICE {
                    self.key(key);
                }
            }
            StatusHit::Command(command @ ("cd" | "rename")) => {
                if self.composer.is_empty() {
                    self.focus = Focus::Input;
                    self.composer.type_text(&format!("/{command} "));
                } else {
                    self.notify(format!("Finish your draft before /{command}"));
                }
            }
            StatusHit::Command(command) => {
                if let Some(Err(error)) = self.command(command, "", &[]) {
                    self.report(&error);
                }
            }
        }
    }
}

#[derive(Default)]
struct StatusHits {
    buttons: Vec<(Rect, StatusHit)>,
    queue: crate::tui::click::Hints,
    notice: Rect,
    waiting: Option<(usize, Delivery, Option<Instant>)>,
}

#[derive(Debug, Clone, PartialEq)]
enum StatusHit {
    Command(&'static str),
    Stop(String),
    Escape(Escape),
    Again(Instant, KeyEvent),
    Queue { key: KeyEvent, count: usize, delivery: Delivery, run: Option<Instant> },
}

#[derive(Debug, Clone, PartialEq)]
enum Escape {
    Cancel,
    Run(Instant),
    Shell(String),
    Recap(Instant),
    Follow,
    Main,
    LeaveShell,
}

impl Escape {
    fn label(&self) -> &'static str {
        match self {
            Self::Cancel => "cancel",
            Self::Run(_) | Self::Shell(_) | Self::Recap(_) => "interrupt",
            Self::Follow => "back to the end",
            Self::Main => "back to Main",
            Self::LeaveShell => "leave shell mode",
        }
    }
}

/// The keys of the shell for ↑, ↓ and backspace mean the same everywhere.
fn plain_key(key: KeyEvent) -> KeyEvent {
    let code = match key.code {
        KeyCode::Char('p') => KeyCode::Up,
        KeyCode::Char('n') => KeyCode::Down,
        KeyCode::Char('h') => KeyCode::Backspace,
        _ => return key,
    };
    if key.modifiers == KeyModifiers::CONTROL { KeyEvent { code, modifiers: KeyModifiers::NONE, ..key } } else { key }
}

/// An esc with what has arrived together with it, because it can be the start of another key.
fn with_rest(event: Input) -> Vec<Input> {
    let is_esc = event.as_key_event().is_some_and(|key| key.code == KeyCode::Esc);
    let mut events = vec![event];
    while is_esc
        && events.len() < 3
        && poll(REST_OF_KEY).unwrap_or(false)
        && let Ok(event) = read()
    {
        events.push(event);
    }
    join_alt_arrow(events)
}

/// Some terminals put an esc in front of an arrow key for alt. crossterm reads that as esc, `[` or `O`, and a letter.
fn join_alt_arrow(events: Vec<Input>) -> Vec<Input> {
    let codes: Vec<KeyCode> = events.iter().filter_map(Input::as_key_event).map(|key| key.code).collect();
    let arrow = match codes[..] {
        [KeyCode::Esc, KeyCode::Char('[' | 'O'), KeyCode::Char('A')] => KeyCode::Up,
        [KeyCode::Esc, KeyCode::Char('[' | 'O'), KeyCode::Char('B')] => KeyCode::Down,
        [KeyCode::Esc, KeyCode::Char('[' | 'O'), KeyCode::Char('C')] => KeyCode::Right,
        [KeyCode::Esc, KeyCode::Char('[' | 'O'), KeyCode::Char('D')] => KeyCode::Left,
        _ => return events,
    };
    vec![Input::Key(KeyEvent::new(arrow, KeyModifiers::ALT))]
}

/// Cuts rows off the end of an area, as far as it has them.
pub fn take_rows(area: &mut Rect, height: usize) -> Rect {
    let height = u16::try_from(height).unwrap_or(u16::MAX).min(area.height);
    area.height -= height;
    Rect { y: area.bottom(), height, ..*area }
}

/// The first item that a list shows and how many it shows, with `kept` among them.
/// When more follow, the last row is left to say how many, unless it is the only one.
fn visible_rows(count: usize, height: usize, kept: usize) -> (usize, usize) {
    let rows = if height > 1 { height - 1 } else { height };
    let first = (kept + 1).saturating_sub(rows);
    if first + height >= count { (count.saturating_sub(height), height) } else { (first, rows) }
}

/// The first messages that wait to be sent, one in each row.
pub fn waiting_lines(messages: &VecDeque<Waiting>, name: impl Fn(Delivery) -> &'static str) -> Vec<Line<'static>> {
    let line = |message: &Waiting| {
        let name = Span::styled(format!("  {} ", name(message.delivery)), accent());
        Line::from(vec![name, Span::styled(single_line(&prompt_text(&message.content)), dim())])
    };
    let mut lines: Vec<Line> = messages.iter().take(QUEUE_ROWS).map(line).collect();
    if messages.len() > QUEUE_ROWS {
        lines.push(Line::styled(format!("  … {} more", messages.len() - QUEUE_ROWS), dim()));
    }
    lines
}

/// Fails when the model of an agent does not take the images of a prompt.
pub fn check_images(agent: &Agent, prompt: &Prompt) -> Result<()> {
    let model = agent.choice().map(|choice| choice.model);
    if let Some(model) = model.filter(|model| !prompt.images.is_empty() && !model.config.images) {
        bail!("{} does not accept images. Set images = true in the config if it does.", model.name());
    }
    Ok(())
}

/// Moves messages that an agent has not received to an input box. Returns whether there were any.
pub fn take_back(messages: VecDeque<Vec<Part>>, composer: &mut Composer) -> bool {
    let had_messages = !messages.is_empty();
    for content in messages.into_iter().rev() {
        composer.prepend(Prompt::from_content(content));
    }
    had_messages
}

#[cfg(test)]
mod tests {
    use tokio::sync::oneshot::{Receiver, channel, error::TryRecvError};

    use super::*;
    use crate::agent::prompt::System;
    use crate::agent::{Approval, Role};

    const LIMIT: Duration = Duration::from_secs(30);

    fn app(name: &str) -> App {
        let session = Session::child(&std::env::temp_dir(), &std::env::temp_dir().join(format!("sai-test-{name}")), "Test");
        App::new(Shared::in_memory(), session, unbounded_channel().0)
    }

    /// Asks about a call and returns where the answer arrives.
    fn ask(app: &mut App, limit: Option<Duration>) -> Receiver<Answer> {
        let (reply, answer) = channel();
        let (caller, folder, arguments, real_path, preview, reason) = Default::default();
        let approval = Approval { caller, folder, tool: "bash".into(), arguments, real_path, preview, reason, limit, reply };
        app.agent_event(&app.agent.id.clone(), Event::Approval(Box::new(approval)));
        answer
    }

    fn draw(app: &mut App) -> String {
        draw_at(app, 80)
    }

    fn draw_at(app: &mut App, width: u16) -> String {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 24)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap().buffer.content.iter().map(|cell| cell.symbol()).collect()
    }

    /// Lets the question on screen wait this long, and then the interface look at the time.
    fn wait(app: &mut App, time: Duration) {
        app.questions[0].waiting_since = Instant::now().checked_sub(time);
        app.tick();
    }

    #[test]
    fn an_esc_in_front_of_an_arrow_key_is_alt() {
        let typed = |keys: &str| -> Vec<Input> {
            let code = |c| if c == '\x1b' { KeyCode::Esc } else { KeyCode::Char(c) };
            keys.chars().map(|c| Input::Key(code(c).into())).collect()
        };
        let alt = |code| vec![Input::Key(KeyEvent::new(code, KeyModifiers::ALT))];
        assert_eq!(join_alt_arrow(typed("\x1b[A")), alt(KeyCode::Up));
        assert_eq!(join_alt_arrow(typed("\x1bOD")), alt(KeyCode::Left));
        // Everything else stays as it was typed.
        for keys in ["\x1b", "\x1b[", "\x1b[Z", "\x1bab"] {
            assert_eq!(join_alt_arrow(typed(keys)), typed(keys));
        }
    }

    #[tokio::test]
    async fn a_frame_between_two_ticks_shows_the_same_step() {
        let mut app = app("step");
        let line = |app: &App| app.progress_line("Working".into(), None, None, 40).to_string();
        let before = line(&app);
        std::thread::sleep(ANIMATION);
        assert_eq!(line(&app), before);
        app.tick();
        assert_ne!(line(&app), before);
    }

    #[tokio::test]
    async fn a_pinned_message_stays_where_it_is() {
        let mut app = app("pin");
        let lines = |name: &str| Cell::answer((0..60).map(|n| format!("{name} {n}\n\n")).collect::<String>());
        app.main().push(lines("answer"));
        app.panel.pin = Some((0, Transcript::of_cell(lines("pinned"))));
        let pinned = |app: &mut App| {
            let screen = draw_at(app, 120);
            screen.split("pinned ").skip(1).map(|text| text.split_whitespace().next().unwrap().parse().unwrap()).collect::<Vec<u8>>()
        };
        for rows in [0, 4, 200] {
            app.panel_transcript().unwrap().scroll(rows);
            let before = pinned(&mut app);
            app.main().scroll(-10);
            assert_eq!(pinned(&mut app), before);
            app.main().start_shell("a", "sleep 9");
            app.main().follow();
        }

        // A draft of several rows takes some from the panel, and the end is still in view.
        app.composer.set(Prompt { text: "\n".repeat(5), images: Vec::new() });
        assert_eq!(pinned(&mut app).last(), Some(&59));

        // A long text in the narrower column leaves room for the key.
        let retry = Some((1, Instant::now() + Duration::from_secs(9), "The server does not answer. ".repeat(9)));
        let id = app.agent.id.clone();
        app.views.get_mut(&id).unwrap().run = Some(Run { started: Instant::now(), generated: 0, activity: None, retry });
        for width in [90, 120] {
            assert!(draw_at(&mut app, width).contains("esc interrupt"));
        }
    }

    #[tokio::test]
    async fn each_input_gives_the_whole_time_again_to_answer() {
        let mut app = app("input");
        let mut answer = ask(&mut app, Some(LIMIT));
        let mouse = |kind| Input::Mouse(MouseEvent { kind, column: 5, row: 5, modifiers: KeyModifiers::NONE });
        let inputs = [
            Input::Key(KeyCode::Down.into()),
            Input::Key(KeyCode::Char('a').into()),
            Input::Paste("text".into()),
            mouse(MouseEventKind::Down(MouseButton::Left)),
            mouse(MouseEventKind::ScrollUp),
        ];
        for input in inputs {
            draw(&mut app);
            wait(&mut app, LIMIT - Duration::from_secs(5));
            assert!(app.questions[0].time_left().unwrap() <= Duration::from_secs(5));
            app.input(input);
            draw(&mut app);
            assert!(app.questions[0].time_left().unwrap() > LIMIT - Duration::from_secs(5));
            assert_eq!(answer.try_recv(), Err(TryRecvError::Empty));
        }

        wait(&mut app, LIMIT);
        assert_eq!((answer.try_recv(), app.questions.len()), (Ok(Answer::Missing), 0));

        let mut answer = ask(&mut app, None);
        draw(&mut app);
        wait(&mut app, LIMIT * 9);
        assert_eq!((answer.try_recv(), app.questions.len()), (Err(TryRecvError::Empty), 1));
    }

    fn point(app: &mut App, label: &str) -> (u16, u16) {
        let frame = draw(app);
        let offset = frame.rfind(label).unwrap_or_else(|| panic!("No {label} in {frame}"));
        let cells = frame[..offset].chars().count() as u16;
        (cells % 80, cells / 80)
    }

    fn mouse(app: &mut App, kind: MouseEventKind, (column, row): (u16, u16)) {
        app.input(Input::Mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE }));
    }

    fn click(app: &mut App, at: (u16, u16)) {
        mouse(app, MouseEventKind::Down(MouseButton::Left), at);
        mouse(app, MouseEventKind::Up(MouseButton::Left), at);
    }

    #[tokio::test]
    async fn approval_clicks_need_a_settled_question_and_a_matching_release() {
        let mut app = app("approval-click");
        let mut answer = ask(&mut app, None);
        let allow = point(&mut app, "Allow");
        let reject = point(&mut app, "Reject");
        click(&mut app, allow);
        assert_eq!(answer.try_recv(), Err(TryRecvError::Empty));

        app.questions[0].quiet_since = Instant::now().checked_sub(SETTLE);
        let down = MouseEventKind::Down(MouseButton::Left);
        let up = MouseEventKind::Up(MouseButton::Left);
        click(&mut app, (allow.0 + 5, allow.1));
        mouse(&mut app, down, allow);
        mouse(&mut app, up, reject);
        mouse(&mut app, down, allow);
        mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), reject);
        mouse(&mut app, up, allow);
        mouse(&mut app, down, allow);
        app.input(Input::Resize(90, 24));
        mouse(&mut app, up, allow);
        assert_eq!(answer.try_recv(), Err(TryRecvError::Empty));

        app.input(Input::Paste("unrelated draft".into()));
        let allow = point(&mut app, "Allow");
        app.questions[0].quiet_since = Instant::now().checked_sub(SETTLE);
        mouse(&mut app, down, allow);
        assert_eq!(answer.try_recv(), Err(TryRecvError::Empty));
        draw(&mut app);
        mouse(&mut app, up, allow);
        assert_eq!(answer.try_recv(), Ok(Answer::Allow));
        assert_eq!(app.composer.input().text, "unrelated draft");
    }

    #[tokio::test]
    async fn a_press_cannot_answer_a_replacement_question() {
        let mut app = app("replacement-question");
        let first = ask(&mut app, None);
        let mut next = ask(&mut app, None);
        let at = point(&mut app, "Allow");
        app.questions[0].quiet_since = Instant::now().checked_sub(SETTLE);
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), at);
        drop(first);
        draw(&mut app);
        app.questions[0].quiet_since = Instant::now().checked_sub(SETTLE);
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), at);
        assert_eq!(next.try_recv(), Err(TryRecvError::Empty));

        let arrow = point(&mut app, "↓ select");
        click(&mut app, arrow);
        assert!(draw(&mut app).contains("› Reject"));
        let confirm = point(&mut app, "confirm");
        click(&mut app, confirm);
        assert_eq!(next.try_recv(), Ok(Answer::Reject));
    }

    #[tokio::test]
    async fn a_click_cannot_revive_an_expired_question() {
        let mut app = app("expired-click");
        let mut answer = ask(&mut app, Some(LIMIT));
        let mut next = ask(&mut app, None);
        let at = point(&mut app, "Allow");
        app.questions[0].quiet_since = Instant::now().checked_sub(SETTLE);
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), at);
        app.questions[0].waiting_since = Instant::now().checked_sub(LIMIT);
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), at);
        assert_eq!(answer.try_recv(), Ok(Answer::Missing));
        draw(&mut app);
        click(&mut app, at);
        assert_eq!(next.try_recv(), Err(TryRecvError::Empty));
    }

    /// Presses a key when the last one was long enough ago.
    fn press_later(app: &mut App, code: KeyCode) {
        let earlier = Instant::now().checked_sub(SETTLE);
        app.expired = app.expired.and(earlier);
        app.questions.iter_mut().for_each(|question| question.quiet_since = earlier);
        app.input(Input::Key(code.into()));
    }

    #[tokio::test]
    async fn keys_for_an_expired_question_do_not_allow_the_next_one() {
        let mut app = app("next");
        let mut first = ask(&mut app, Some(LIMIT));
        let mut waiting = ask(&mut app, Some(LIMIT));
        draw(&mut app);
        wait(&mut app, LIMIT);
        assert_eq!(first.try_recv(), Ok(Answer::Missing));
        let shown = draw(&mut app);
        assert!(shown.contains("↑/↓ select · esc reject  ") && !shown.contains("› Allow"), "{shown}");
        press_later(&mut app, KeyCode::Enter);
        assert_eq!(waiting.try_recv(), Err(TryRecvError::Empty));
        wait(&mut app, LIMIT);
        assert_eq!(waiting.try_recv(), Ok(Answer::Missing));

        // The same for one that comes later, until the user has answered.
        let mut later = ask(&mut app, None);
        draw(&mut app);
        press_later(&mut app, KeyCode::Enter);
        assert_eq!(later.try_recv(), Err(TryRecvError::Empty));
        press_later(&mut app, KeyCode::Down);
        press_later(&mut app, KeyCode::Enter);
        assert_eq!(later.try_recv(), Ok(Answer::Reject));
        let mut last = ask(&mut app, None);
        draw(&mut app);
        press_later(&mut app, KeyCode::Enter);
        assert_eq!(last.try_recv(), Ok(Answer::Allow));
    }

    #[tokio::test]
    async fn keys_that_come_too_late_for_a_question_do_nothing() {
        let mut app = app("late");
        app.composer.set(Prompt { text: "draft".into(), images: Vec::new() });
        let _answer = ask(&mut app, Some(LIMIT));
        draw(&mut app);
        wait(&mut app, LIMIT);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        for key in [KeyCode::Up.into(), KeyCode::Down.into(), KeyCode::Enter.into(), KeyCode::Esc.into(), ctrl_c] {
            // Each one comes shortly before the end of the time that the one before has started.
            app.expired = Instant::now().checked_sub(SETTLE - Duration::from_millis(200));
            app.input(Input::Key(key));
            assert!(app.expired.unwrap().elapsed() < Duration::from_millis(200));
            assert!(app.pressed.is_none() && app.composer.input().text == "draft", "{key:?}");
        }
        app.input(Input::Key(KeyCode::Char('s').into()));
        assert_eq!(app.composer.input().text, "drafts");
        app.expired = Instant::now().checked_sub(SETTLE);
        app.input(Input::Key(ctrl_c));
        assert!(app.composer.is_empty());
    }

    #[tokio::test]
    async fn the_time_to_answer_starts_again_after_sai_was_stopped() {
        let mut app = app("stopped");
        let mut answer = ask(&mut app, Some(LIMIT));
        // While the computer sleeps, only the wall clock goes on. While sai is stopped, both do.
        for waited in [LIMIT / 2, LIMIT * 2] {
            draw(&mut app);
            app.ticked = SystemTime::now() - LIMIT * 2;
            wait(&mut app, waited);
            assert!(app.questions[0].time_left() == Some(LIMIT) && answer.try_recv() == Err(TryRecvError::Empty));
        }
        // A clock that was set back changes nothing.
        draw(&mut app);
        app.ticked = SystemTime::now() + LIMIT;
        wait(&mut app, LIMIT);
        assert_eq!(answer.try_recv(), Ok(Answer::Missing));
    }

    #[tokio::test]
    async fn the_time_to_answer_counts_only_on_screen() {
        let mut app = app("covered");
        let mut first = ask(&mut app, Some(LIMIT));
        let mut second = ask(&mut app, Some(LIMIT));
        app.open_models();
        draw(&mut app);
        assert!(app.questions[0].waiting_since.is_none());
        wait(&mut app, LIMIT);
        assert_eq!(first.try_recv(), Err(TryRecvError::Empty));

        // The key that closes the dialog starts the time of the first one.
        app.input(Input::Key(KeyCode::Esc.into()));
        assert!(app.dialog.is_none());
        draw(&mut app);
        assert!(app.questions[0].time_left().unwrap() > LIMIT / 2 && app.questions[1].waiting_since.is_none());
        wait(&mut app, LIMIT);
        assert_eq!((first.try_recv(), second.try_recv()), (Ok(Answer::Missing), Err(TryRecvError::Empty)));
        draw(&mut app);
        app.tick();
        assert!(app.questions[0].time_left().unwrap() > LIMIT / 2);
        wait(&mut app, LIMIT);
        assert_eq!(second.try_recv(), Ok(Answer::Missing));

        // One that was interrupted is gone without an answer.
        drop(ask(&mut app, Some(LIMIT)));
        app.tick();
        assert!(app.questions.is_empty());
    }

    #[test]
    fn a_list_says_only_how_many_follow() {
        // The first item, how many are shown, and how many follow.
        let shown = |count: usize, height: usize, kept: usize| {
            let (first, rows) = visible_rows(count, height, kept);
            assert!(count <= rows || (first..first + rows).contains(&kept));
            (first, rows, count.saturating_sub(first + rows))
        };
        assert_eq!([0, 4, 5, 6].map(|kept| shown(9, 6, kept)), [(0, 5, 4), (0, 5, 4), (1, 5, 3), (2, 5, 2)]);
        assert_eq!([7, 8].map(|kept| shown(9, 6, kept)), [(3, 6, 0), (3, 6, 0)]);
        assert_eq!([shown(6, 6, 0), shown(2, 6, 1)], [(0, 6, 0), (0, 6, 0)]);
        assert_eq!([0, 1, 2].map(|kept| shown(3, 1, kept).0), [0, 1, 2]);
    }

    #[test]
    fn queued_messages_return_as_they_were_typed() {
        let session = Session::child(&std::env::temp_dir(), &std::env::temp_dir().join("sai-test-queued"), "Test");
        let agent = Agent::new(Shared::in_memory(), session, System::default(), None, Role::Main);
        let skill = |name: &str, request: &str| {
            Part::text(format!("Follow this skill. Its paths are relative to /a.\n\n<skill name=\"{name}\">\nBody\n</skill>\n\n{request}"))
        };
        let image = |data: &str| Part::Image { mime: "image/png".into(), data: data.into() };
        agent.submit(vec![skill("review", "[Image 1]"), image("a")], Delivery::Steer);
        agent.submit(vec![Part::text("Look at [Image 1]."), image("b")], Delivery::FollowUp);
        agent.submit(vec![skill("coding", "Fix it.")], Delivery::FollowUp);

        let mut composer = Composer::new();
        composer.prepend(Prompt { text: "My draft".into(), images: Vec::new() });
        assert!(take_back(agent.take_queue(), &mut composer) && !take_back(agent.take_queue(), &mut composer));
        let input = composer.input();
        assert_eq!(input.text, "/skill:review [Image 1]\n\nLook at [Image 2].\n\n/skill:coding Fix it.\n\nMy draft");
        assert_eq!(input.images.iter().map(|image| image.data.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    }

    #[tokio::test]
    async fn the_side_chat_leaves_the_queue_of_the_main_agent_alone() {
        let keys = [
            ("tab", Input::Key(KeyCode::Tab.into())),
            ("alt-up", Input::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT))),
            ("alt-s", Input::Key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::ALT))),
        ];
        for (name, key) in keys {
            let mut app = app(name);
            app.shared.set_config(toml::from_str("[providers.p]\nbase_url = \"http://a\"\nmodels = [{ id = \"m\" }]").unwrap());
            app.ask_aside(Prompt { text: String::new(), images: Vec::new() }).unwrap();
            assert_eq!(app.focus, Focus::Side);

            app.agent.submit(vec![Part::text("Queued.")], Delivery::FollowUp);
            app.agent.submit(vec![Part::text("Also queued.")], Delivery::FollowUp);
            app.composer.set(Prompt { text: "Draft.".into(), images: Vec::new() });
            // The first message of an empty queue starts the run, so it is steering. The second keeps what was asked for.
            let waiting = |app: &App| app.agent.queue().messages.iter().map(|message| message.delivery).collect::<Vec<_>>();

            app.input(key);
            assert_eq!(waiting(&app), [Delivery::Steer, Delivery::FollowUp]);
            assert_eq!(app.composer.input().text, "Draft.");
            assert_eq!(app.focus, Focus::Side);
            assert!(app.typing().is_empty());
        }
    }
}
