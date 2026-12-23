use std::collections::{HashMap, HashSet, VecDeque};
use std::io::IsTerminal;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use crossterm::event::{
    Event as Input, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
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

use crate::agent::{Agent, Choice, Delivery, Event, Outcome, Shared};
use crate::message::Part;
use crate::session::Session;
use crate::text::{display_path, format_duration, format_tokens, plural, single_line};
use crate::tui::cell::{Cell, Icon};
use crate::tui::clipboard;
use crate::tui::commands::Dialog;
use crate::tui::composer::{Composer, Image, Input as Draft, Key};
use crate::tui::dialog::{Answer, Item, Question, Reply, item_line};
use crate::tui::highlight;
use crate::tui::row::truncate;
use crate::tui::terminal::Terminal;
use crate::tui::theme::{ALT, accent, bold, dim, hints, warning};
use crate::tui::transcript::{Transcript, prompt_text};
use crate::{Open, Options, prompt, start};

const FRAME: Duration = Duration::from_millis(16);
const ANIMATION: Duration = Duration::from_millis(100);
const NOTICE: Duration = Duration::from_secs(4);
const QUIT: Duration = Duration::from_secs(2);
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const WHEEL_ROWS: isize = 3;
const QUEUE_ROWS: usize = 3;
const AGENT_ROWS: usize = 6;
/// Narrower windows hide the pinned message.
pub const PIN_WIDTH: u16 = 90;
/// Ends the process with the code of a lost terminal.
const LOST: u8 = 129;

/// What a transcript belongs to and what its agent is doing.
pub struct View {
    pub transcript: Transcript,
    run: Option<Run>,
}

struct Run {
    started: Instant,
    /// Tokens the agent had generated before.
    generated: u64,
    compacting: bool,
    retry: Option<(u32, Instant, String)>,
}

impl View {
    pub fn new(transcript: Transcript) -> Self {
        Self { transcript, run: None }
    }
}

/// Where keys go while no dialog is open.
#[derive(Debug, Clone, PartialEq)]
pub enum Focus {
    Input,
    /// The list of agents below the input box, with the selected ID.
    Agents(String),
    /// The count of background tasks in the footer.
    Tasks,
}

/// Results of work that the app started.
pub enum Done {
    Models(Vec<String>),
    Servers,
    Image(Option<Image>),
}

/// Work that needs the terminal.
pub enum Request {
    Write(String),
    Edit,
    Suspend,
}

pub struct App {
    pub shared: Arc<Shared>,
    pub agent: Arc<Agent>,
    driver: JoinHandle<()>,
    /// Drivers of sessions that were left and are still ending their tasks.
    closing: Vec<JoinHandle<()>>,
    done: UnboundedSender<Done>,
    /// Runs start only after providers have reported their models.
    discovered: CancellationToken,
    asked: Option<String>,

    /// The transcripts of the session and its subagents by ID.
    pub views: HashMap<String, View>,
    pub viewing: String,
    /// Titles of subagents from an earlier run of this session.
    pub earlier: HashMap<String, String>,
    /// Finished subagents that left the list below the input box.
    hidden: HashSet<String>,
    pub pin: Option<(usize, Transcript)>,

    pub composer: Composer,
    pub skills: Vec<prompt::Skill>,
    pub dialog: Option<Dialog>,
    questions: VecDeque<Question>,
    pub focus: Focus,
    /// Commands the user runs with `!`.
    shells: Vec<(String, CancellationToken)>,
    shell_count: u32,

    notice: Option<(Line<'static>, Instant)>,
    quit_pressed: Option<Instant>,
    terminal_focused: bool,
    dragging: Option<(u16, u16)>,
    drag_on_pin: bool,
    pin_close: Rect,
    pub requests: Vec<Request>,
    pub exit: Option<u8>,
}

pub async fn run(options: Options) -> Result<ExitCode> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("The interface needs a terminal. Use --print to answer one prompt.");
    }
    let cwd = start::current_dir()?;
    let (shared, mut events, warning) = start::shared(true)?;
    let asked = options.model.as_deref();
    if shared.config.providers.is_empty() {
        return Err(start::no_model(&shared, asked, &[]));
    }
    let session = start::open_session(&options.open, &cwd)?;
    let (done, mut finished) = unbounded_channel();

    let mut terminal = Terminal::new(&title(&session))?;
    // Uses the colors that the terminal has just reported.
    highlight::warm();
    let mut app = App::new(shared, session, done, options.model.clone());
    if let Some(warning) = warning {
        app.warn(warning);
    }
    if options.open == Open::Choose {
        app.composer.set(Draft { text: options.prompt, images: Vec::new() });
        app.open_sessions(false);
    } else if !options.prompt.is_empty() {
        app.send(Draft { text: options.prompt, images: Vec::new() });
    }

    let mut input = EventStream::new();
    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut drawn: Option<Instant> = None;
    let mut ticked = Instant::now();
    let mut dirty = true;
    while app.exit.is_none() {
        for request in std::mem::take(&mut app.requests) {
            match request {
                Request::Write(sequence) => terminal.write(&sequence)?,
                // The reader thread would take the keys that the other program should get.
                Request::Edit => {
                    drop(input);
                    let edited = terminal.suspended(|| app.edit_draft())?;
                    edited.unwrap_or_else(|error| app.notify(format!("{error:#}")));
                    input = EventStream::new();
                }
                Request::Suspend => {
                    drop(input);
                    terminal.stop()?;
                    input = EventStream::new();
                }
            }
        }
        // Counted from the last tick, so that a stream of events cannot hold it back.
        if ticked.elapsed() >= app.idle_time() {
            app.tick();
            ticked = Instant::now();
            dirty = true;
        }
        if dirty && drawn.is_none_or(|drawn| drawn.elapsed() >= FRAME) {
            terminal.draw(|frame| app.draw(frame))?;
            drawn = Some(Instant::now());
            dirty = false;
        }

        let wait = match drawn {
            Some(drawn) if dirty => FRAME.saturating_sub(drawn.elapsed()),
            _ => app.idle_time().saturating_sub(ticked.elapsed()),
        };
        tokio::select! {
            event = input.next() => match event {
                Some(Ok(Input::Mouse(mouse))) if mouse.kind == MouseEventKind::Moved => continue,
                Some(Ok(event)) => app.input(event),
                _ => app.exit = Some(LOST),
            },
            Some((id, event)) = events.recv() => {
                app.agent_event(&id, event);
                // Streaming can deliver many small pieces between two frames.
                while let Ok((id, event)) = events.try_recv() {
                    app.agent_event(&id, event);
                }
            }
            Some(done) = finished.recv() => app.work_done(done),
            _ = hangup.recv() => app.exit = Some(LOST),
            _ = terminate.recv() => app.exit = Some(143),
            _ = tokio::time::sleep(wait) => continue,
        }
        dirty = true;
    }

    drop(input);
    drop(terminal);
    let code = app.exit.unwrap_or_default();
    if app.agent.session().is_saved() && code != LOST {
        println!("To resume this session:\nsai --resume {}", app.agent.id);
    }
    app.agent.close();
    app.closing.push(app.driver);
    let ended = async {
        futures_util::future::join_all(app.closing).await;
        app.shared.mcp.close().await;
    };
    let _ = tokio::time::timeout(Duration::from_secs(5), ended).await;
    Ok(ExitCode::from(code))
}

fn title(session: &Session) -> String {
    let folder = session.cwd.file_name().map_or_else(|| "/".into(), |name| name.to_string_lossy().into_owned());
    format!("sai · {folder}")
}

fn drive(agent: &Arc<Agent>, discovered: &CancellationToken) -> JoinHandle<()> {
    let (agent, discovered) = (agent.clone(), discovered.clone());
    tokio::spawn(async move {
        discovered.cancelled().await;
        agent.drive().await;
    })
}

impl App {
    fn new(shared: Arc<Shared>, session: Session, done: UnboundedSender<Done>, asked: Option<String>) -> Self {
        let discovered = CancellationToken::new();
        let choice = start::choose(&shared, asked.as_deref(), &session);
        let agent = start::agent(&shared, session, choice);
        let mut app = Self {
            driver: drive(&agent, &discovered),
            closing: Vec::new(),
            discovered,
            asked,
            views: HashMap::new(),
            viewing: agent.id.clone(),
            earlier: HashMap::new(),
            hidden: HashSet::new(),
            pin: None,
            composer: Composer::new(Vec::new()),
            skills: Vec::new(),
            dialog: None,
            questions: VecDeque::new(),
            focus: Focus::Input,
            shells: Vec::new(),
            shell_count: 0,
            notice: None,
            quit_pressed: None,
            terminal_focused: true,
            dragging: None,
            drag_on_pin: false,
            pin_close: Rect::default(),
            requests: Vec::new(),
            exit: None,
            shared,
            agent,
            done,
        };
        app.show_session();
        app.start_discovery();
        app
    }

    fn start_discovery(&self) {
        let (shared, done) = (self.shared.clone(), self.done.clone());
        tokio::spawn(async move {
            let failed = start::discover_models(&shared).await;
            let _ = done.send(Done::Models(failed));
            shared.mcp.ready(&CancellationToken::new()).await;
            let _ = done.send(Done::Servers);
        });
    }

    /// Leaves the current session and continues with another one.
    pub fn switch(&mut self, session: Session) {
        self.agent.close();
        self.shells.drain(..).for_each(|(_, cancel)| cancel.cancel());
        let choice = start::choose(&self.shared, None, &session);
        self.agent = start::agent(&self.shared, session, choice);
        let driver = drive(&self.agent, &self.discovered);
        self.closing.push(std::mem::replace(&mut self.driver, driver));
        self.closing.retain(|driver| !driver.is_finished());
        self.show_session();
    }

    /// Resets everything that belongs to one session.
    fn show_session(&mut self) {
        let (transcript, prompts, pinned) = {
            let session = self.agent.session();
            (Transcript::load(session.entries()), session.prompts(), session.pinned())
        };
        self.views = HashMap::from([(self.agent.id.clone(), View::new(transcript))]);
        self.viewing = self.agent.id.clone();
        self.earlier.clear();
        self.hidden.clear();
        self.questions.clear();
        self.focus = Focus::Input;
        self.set_pin(pinned);

        let draft = self.composer.take();
        let is_new = prompts.is_empty();
        self.composer = Composer::new(prompts);
        self.composer.set(draft);
        self.enter_folder();
        if is_new {
            let header = self.header();
            self.main().push(Cell::Lines(header));
        }
    }

    fn is_main(&self) -> bool {
        self.viewing == self.agent.id
    }

    pub fn main(&mut self) -> &mut Transcript {
        &mut self.views.get_mut(&self.agent.id).expect("the main view always exists").transcript
    }

    pub fn current(&mut self) -> &mut Transcript {
        let id = if self.views.contains_key(&self.viewing) { &self.viewing } else { &self.agent.id };
        &mut self.views.get_mut(id).expect("the main view always exists").transcript
    }

    /// Shows a short message in the footer.
    pub fn notify(&mut self, text: impl Into<Line<'static>>) {
        self.notice = Some((text.into(), Instant::now()));
    }

    fn warn(&mut self, text: String) {
        self.main().push(Cell::Problem { text, severe: false });
    }

    pub fn copy(&mut self, text: &str) {
        match clipboard::copy(text) {
            Ok(sequence) => {
                self.requests.extend(sequence.map(Request::Write));
                self.notify(format!("Copied {}.", plural(text.chars().count(), "character", "characters")));
            }
            Err(error) => self.notify(error),
        }
    }

    /// How long nothing on screen changes by itself.
    fn idle_time(&self) -> Duration {
        let running = self.views.values().any(|view| view.run.is_some()) || !self.shells.is_empty() || self.dragging.is_some();
        if running || self.composer.scanning() {
            ANIMATION
        } else if self.notice.is_some() || self.quit_pressed.is_some() || self.dialog.is_some() {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(3600)
        }
    }

    fn tick(&mut self) {
        self.composer.tick();
        self.notice.take_if(|(_, shown)| shown.elapsed() > NOTICE);
        self.quit_pressed.take_if(|pressed| pressed.elapsed() > QUIT);
        if let Some((x, y)) = self.dragging {
            self.pane(None).drag(x, y);
        }
    }

    fn work_done(&mut self, done: Done) {
        match done {
            Done::Models(failed) => {
                let choice = {
                    let session = self.agent.session();
                    start::choose(&self.shared, self.asked.as_deref(), &session)
                };
                let name = |choice: &Option<Choice>| choice.as_ref().map(|choice| choice.model.name());
                match choice {
                    Some(choice) if name(&self.agent.choice()).as_ref() != Some(&choice.model.name()) => self.agent.set_choice(choice),
                    Some(_) => failed.into_iter().for_each(|text| self.warn(text)),
                    None => {
                        let text = start::no_model(&self.shared, self.asked.as_deref(), &failed).to_string();
                        self.main().push(Cell::Problem { text, severe: true });
                    }
                }
                if let Some(asked) = self.asked.take().filter(|asked| self.shared.find_model(asked).is_none()) {
                    self.warn(format!("There is no model named {asked}."));
                }
                self.discovered.cancel();
            }
            Done::Servers => {
                for server in self.shared.mcp.servers() {
                    if let crate::mcp::Status::Failed(error) = server.status {
                        self.warn(format!("The MCP server {} is not available. {error}", server.name));
                    }
                }
            }
            Done::Image(Some(image)) => self.composer.attach(image),
            Done::Image(None) => self.notify("The clipboard has no image."),
        }
    }

    fn agent_event(&mut self, id: &str, event: Event) {
        let is_main = id == self.agent.id;
        if !self.views.contains_key(id) {
            // Sessions that were left still send events while they end.
            if !self.agent.subagents.list().iter().any(|child| child.id() == id) {
                return;
            }
            self.views.insert(id.into(), View::new(Transcript::default()));
        }
        let view = self.views.get_mut(id).expect("the view was just added");
        let compacting = view.run.as_ref().is_some_and(|run| run.compacting);
        if let Some(run) = view.run.as_mut().filter(|_| matches!(event, Event::Text(_) | Event::Reasoning(_) | Event::Draft { .. })) {
            run.retry = None;
        }

        match event {
            Event::RunStarted => {
                let agent = self.agent.subagents.list().into_iter().find(|child| child.id() == id).map(|child| child.agent.clone());
                let generated = agent.as_ref().unwrap_or(&self.agent).generated.load(std::sync::atomic::Ordering::Relaxed);
                view.run = Some(Run { started: Instant::now(), generated, compacting: false, retry: None });
            }
            Event::RunEnded { outcome } => {
                view.run = None;
                view.transcript.discard_live();
                if is_main {
                    self.run_ended(&outcome);
                }
            }
            Event::Entry(index, entry) => {
                view.transcript.add(index, &entry);
                if is_main {
                    self.shells.retain(|(id, _)| self.views[&self.agent.id].transcript.has_running(id));
                }
            }
            Event::Text(_) | Event::Reasoning(_) | Event::Draft { .. } if compacting => {}
            Event::Text(text) => view.transcript.text(&text),
            Event::Reasoning(text) => view.transcript.reasoning(&text),
            Event::Draft { index, name, arguments } => view.transcript.draft(index, &name, &arguments),
            Event::Retry { attempt, delay, error } => {
                view.transcript.discard_live();
                if let Some(run) = &mut view.run {
                    run.retry = Some((attempt, Instant::now() + delay, error));
                }
            }
            Event::ToolStarted { id } => view.transcript.start_tool(&id),
            Event::ToolProgress { id, output } => view.transcript.set_output(&id, output),
            Event::ToolNote { id, note } => view.transcript.set_note(&id, note),
            Event::Compacting(compacting) => {
                if let Some(run) = &mut view.run {
                    run.compacting = compacting;
                }
            }
            Event::Approval(approval) => {
                self.questions.push_back(Question::new(*approval));
                self.alert("Approval needed");
            }
            Event::Warning(text) => view.transcript.push(Cell::Problem { text, severe: false }),
            Event::Changed => {}
        }
    }

    fn run_ended(&mut self, outcome: &Outcome) {
        // What was not sent returns to the input box, because nothing starts by itself after an interruption.
        if self.agent.queue().hold {
            let content = self.agent.take_queue();
            if !content.is_empty() {
                self.composer.prepend(to_draft(content));
            }
        }
        match outcome {
            Outcome::Done | Outcome::Cut if self.agent.subagents.active().is_empty() => self.alert("Finished"),
            Outcome::Failed(_) => self.alert("Failed"),
            _ => {}
        }
    }

    /// Tells the user through the terminal when its window is not in front.
    fn alert(&mut self, text: &str) {
        if !self.terminal_focused {
            self.requests.push(Request::Write(format!("\x1b]9;sai: {text}\x07")));
        }
    }

    // Input.

    fn input(&mut self, event: Input) {
        match event {
            Input::Key(key) if key.kind != KeyEventKind::Release => self.key(key),
            Input::Paste(text) => match &mut self.dialog {
                Some(Dialog::List { list, .. }) => list.type_filter(&single_line(&text)),
                Some(_) => {}
                None => {
                    self.focus = Focus::Input;
                    self.composer.paste(&text);
                    if let Some(question) = self.question() {
                        question.typed();
                    }
                }
            },
            Input::Mouse(mouse) => self.mouse(mouse),
            Input::FocusGained => self.terminal_focused = true,
            Input::FocusLost => self.terminal_focused = false,
            _ => {}
        }
    }

    /// The question on screen. A dialog that the user has opened is finished first.
    fn question(&mut self) -> Option<&mut Question> {
        self.questions.retain(|question| !question.approval.reply.is_closed());
        if self.dialog.is_some() { None } else { self.questions.front_mut() }
    }

    fn answer(&mut self, answer: Answer) {
        if let Some(question) = self.questions.pop_front() {
            let _ = question.approval.reply.send(answer == Answer::Allow);
        }
    }

    fn key(&mut self, key: KeyEvent) {
        let ctrl = |c| key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char(c);
        if !ctrl('c') {
            self.quit_pressed = None;
        }
        if ctrl('z') {
            return self.requests.push(Request::Suspend);
        }
        if ctrl('c') {
            return self.cancel_key();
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
        if self.focus != Focus::Input && self.focus_key(key) {
            return;
        }
        self.focus = Focus::Input;
        if self.shortcut(key) || (!self.composer.completing() && self.scroll_key(key)) {
            return;
        }
        match self.composer.key(key) {
            Key::Submit => self.submit(),
            Key::Ignored if key.code == KeyCode::Down => self.focus_below(),
            _ => {}
        }
    }

    /// What the user types while a question is open goes to the draft.
    fn type_behind_question(&mut self, key: KeyEvent) {
        if !self.scroll_key(key)
            && self.composer.key(key) == Key::Handled
            && let Some(question) = self.question()
        {
            question.typed();
        }
    }

    /// Closes, clears or stops the nearest thing, and quits when pressed twice.
    fn cancel_key(&mut self) {
        if let Some(question) = self.question() {
            if question.is_ready() {
                self.answer(Answer::Reject);
            }
        } else if self.dialog.take().is_some() || self.composer.clear() || self.interrupt() {
            self.quit_pressed = None;
        } else if self.quit_pressed.is_some_and(|pressed| pressed.elapsed() < QUIT) {
            self.exit = Some(0);
        } else {
            self.quit_pressed = Some(Instant::now());
        }
    }

    fn interrupt(&mut self) -> bool {
        if self.agent.is_running() {
            self.agent.interrupt();
        } else if let Some((_, cancel)) = self.shells.last() {
            cancel.cancel();
        } else {
            return false;
        }
        true
    }

    fn escape(&mut self) {
        let is_main = self.is_main();
        if self.composer.close_popup() || self.current().clear_selection() || (is_main && self.interrupt()) {
            return;
        }
        if !self.current().is_following() {
            self.current().follow();
        } else if !is_main {
            self.view(&self.agent.id.clone());
        }
    }

    fn scroll_key(&mut self, key: KeyEvent) -> bool {
        let both = key.modifiers.contains(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let transcript = self.current();
        match key.code {
            KeyCode::PageUp => transcript.scroll(-transcript.page()),
            KeyCode::PageDown => transcript.scroll(transcript.page()),
            KeyCode::Up if both => transcript.jump(false),
            KeyCode::Down if both => transcript.jump(true),
            KeyCode::Home if ctrl => transcript.scroll_to_start(),
            KeyCode::End if ctrl => transcript.follow(),
            _ => return false,
        }
        true
    }

    fn shortcut(&mut self, key: KeyEvent) -> bool {
        let alt = key.modifiers == KeyModifiers::ALT;
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let plain = key.modifiers.is_empty();
        match key.code {
            KeyCode::Esc => self.escape(),
            KeyCode::BackTab => self.cycle_thinking(),
            KeyCode::Tab if plain && self.composer.is_empty() => return self.agent.toggle_delivery(),
            KeyCode::Up if alt => {
                let content = self.agent.take_queue();
                if !content.is_empty() {
                    self.composer.prepend(to_draft(content));
                }
            }
            KeyCode::Char('s') if alt => drop(self.agent.force_send()),
            KeyCode::Char('b') if alt => {
                let Some(id) = self.agent.background.move_latest() else { return false };
                self.notify(format!("Moved to the background as {id}."));
            }
            KeyCode::Char('d') if ctrl && self.composer.is_empty() => self.quit(),
            KeyCode::Char('l') if ctrl => self.open_models(),
            KeyCode::Char('o') if ctrl => self.current().toggle_details(),
            KeyCode::Char('g') if ctrl => self.requests.push(Request::Edit),
            KeyCode::Char('v') if ctrl => {
                let done = self.done.clone();
                tokio::task::spawn_blocking(move || done.send(Done::Image(clipboard::image())));
            }
            _ => return false,
        }
        true
    }

    // The list of agents and the task counter below the input box.

    /// IDs of the session and the subagents that are listed.
    fn listed(&self) -> Vec<Item> {
        let mut items = Vec::new();
        for child in self.agent.subagents.list() {
            if !self.hidden.contains(child.id()) || self.viewing == child.id() {
                items.push(self.agent_item(&child));
            }
        }
        if let Some(title) = self.earlier.get(&self.viewing) {
            items.push(Item::new(&self.viewing, title, ""));
        }
        if !items.is_empty() {
            items.insert(0, Item::new(&self.agent.id, "Main session", ""));
        }
        for item in &mut items {
            item.icon = Some(if item.id == self.viewing { Icon::Running } else { Icon::Waiting });
        }
        items
    }

    fn task_count(&self) -> String {
        let processes = self.agent.background.running_jobs().len();
        let watchers = self.agent.background.watchers().len();
        let counts = [(processes, "background process", "background processes"), (watchers, "watcher", "watchers")];
        counts.iter().filter(|(count, ..)| *count > 0).map(|&(count, one, many)| plural(count, one, many)).collect::<Vec<_>>().join(", ")
    }

    fn focus_below(&mut self) {
        if !self.listed().is_empty() {
            self.focus = Focus::Agents(self.viewing.clone());
        } else if !self.task_count().is_empty() {
            self.focus = Focus::Tasks;
        }
    }

    /// Returns whether the key was for the focused list. Other keys go to the input box.
    fn focus_key(&mut self, key: KeyEvent) -> bool {
        let items = self.listed();
        match (&self.focus, key.code) {
            (_, KeyCode::Esc) => self.focus = Focus::Input,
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
                        self.focus = Focus::Input;
                        self.view(&id);
                    }
                    KeyCode::Char('x') if key.modifiers.is_empty() && *id != self.agent.id => {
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

    pub fn view(&mut self, id: &str) {
        self.viewing = id.into();
        self.current().follow();
    }

    // Sending.

    fn submit(&mut self) {
        let draft = self.composer.take();
        let text = draft.text.trim();
        if let Some(command) = text.strip_prefix('!').map(str::trim).filter(|command| !command.is_empty()) {
            return self.run_shell(command.into());
        }
        if let Some(line) = text.strip_prefix('/') {
            let (name, argument) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            if self.command(name, argument.trim()) {
                return;
            }
            if let Some(skill) = self.skills.iter().find(|skill| skill.name == name) {
                match prompt::invoke_skill(skill, argument.trim()) {
                    Ok(text) => self.send(Draft { text, images: draft.images }),
                    Err(error) => self.notify(format!("{error:#}")),
                }
                return;
            }
            // Absolute paths also start with a slash.
            if !name.contains('/') {
                self.notify(format!("There is no command named /{name}."));
                return self.composer.set(draft);
            }
        }
        if !text.is_empty() || !draft.images.is_empty() {
            self.send(draft);
        }
    }

    pub fn send(&mut self, draft: Draft) {
        let model = self.agent.choice().map(|choice| choice.model);
        if let Some(model) = model.filter(|model| !draft.images.is_empty() && !model.config.images) {
            self.notify(format!("{} does not accept images. Set images = true in the config if it does.", model.name()));
            return self.composer.set(draft);
        }
        let finished = self.agent.subagents.list().into_iter().filter(|child| !child.progress().status.is_active());
        self.hidden.extend(finished.map(|child| child.id().to_string()));
        self.view(&self.agent.id.clone());

        let images = draft.images.into_iter().map(|Image { mime, data }| Part::Image { mime, data });
        self.agent.submit(std::iter::once(Part::text(draft.text.trim())).chain(images).collect());
    }

    fn run_shell(&mut self, command: String) {
        self.shell_count += 1;
        let id = format!("shell-{}", self.shell_count);
        let cancel = CancellationToken::new();
        self.view(&self.agent.id.clone());
        self.main().start_shell(&id, &command);
        self.shells.push((id.clone(), cancel.clone()));
        tokio::spawn(self.agent.clone().shell(command, id, cancel));
    }

    // Mouse.

    /// The transcript under the pointer, or the one that a drag started in.
    fn pane(&mut self, pointer: Option<(u16, u16)>) -> &mut Transcript {
        let on_pin = match (&self.pin, pointer) {
            (Some((_, pin)), Some((x, y))) => pin.contains(x, y),
            (Some(_), None) => self.drag_on_pin,
            (None, _) => false,
        };
        if on_pin { &mut self.pin.as_mut().expect("a message is pinned").1 } else { self.current() }
    }

    fn wheel(&mut self, at: (u16, u16), direction: isize) {
        let rows = direction * WHEEL_ROWS;
        match &mut self.dialog {
            Some(Dialog::List { list, .. }) => list.step(direction),
            Some(Dialog::Text { pager, .. }) => pager.scroll(rows),
            Some(Dialog::Confirm { .. }) => {}
            None => {
                if !self.question().is_some_and(|question| question.scroll(rows)) {
                    self.pane(Some(at)).scroll(rows);
                }
            }
        }
    }

    fn mouse(&mut self, mouse: MouseEvent) {
        let at = (mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::ScrollUp => self.wheel(at, -1),
            MouseEventKind::ScrollDown => self.wheel(at, 1),
            MouseEventKind::Down(MouseButton::Left) if self.pin_close.contains(at.into()) => self.unpin(),
            MouseEventKind::Down(MouseButton::Left) => {
                self.current().clear_selection();
                if let Some((_, pin)) = &mut self.pin {
                    pin.clear_selection();
                    self.drag_on_pin = pin.contains(at.0, at.1);
                }
                let pane = self.pane(Some(at));
                if pane.contains(at.0, at.1) {
                    pane.press(at.0, at.1);
                    self.dragging = Some(at);
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.dragging.is_some() => {
                self.dragging = Some(at);
                self.pane(None).drag(at.0, at.1);
            }
            MouseEventKind::Up(MouseButton::Left) if self.dragging.take().is_some() => {
                if let Some(text) = self.pane(None).release() {
                    self.copy(&text);
                }
            }
            _ => {}
        }
    }

    // Drawing.

    fn draw(&mut self, frame: &mut Frame) {
        let mut rest = frame.area();
        let mut take = |height: usize| {
            let height = u16::try_from(height).unwrap_or(u16::MAX).min(rest.height);
            rest.height -= height;
            Rect { y: rest.bottom(), height, ..rest }
        };
        let width = frame.area().width;
        let height = frame.area().height;

        let footer = take(1);
        self.draw_footer(frame, footer);
        self.refresh_dialog();
        let has_question = self.question().is_some();
        let has_dialog = has_question || self.dialog.is_some();
        let listed = if has_dialog { Vec::new() } else { self.listed() };
        let agents = take(listed.len().min(AGENT_ROWS));
        self.draw_agents(frame, agents, &listed);

        let most = height.saturating_sub(4);
        let input = match (self.question(), has_dialog) {
            (Some(question), _) => {
                let wanted = question.height(width, most);
                let area = take(wanted.into());
                question.draw(frame, area);
                area
            }
            (None, true) => {
                let area = take(self.dialog_height(width).min(most).into());
                self.draw_dialog(frame, area);
                area
            }
            (None, false) => {
                let area = take(self.composer.height(width, (height / 2).max(3)).into());
                let placeholder = if self.agent.is_running() { "Add to the queue" } else { "Ask anything" };
                self.composer.draw(frame, area, self.focus == Focus::Input, placeholder);
                area
            }
        };

        let queue = self.queue_lines();
        let queue_area = take(queue.len());
        for (y, line) in (queue_area.y..queue_area.bottom()).zip(queue) {
            frame.buffer_mut().set_line(0, y, &truncate(&line, width.into()), width);
        }
        let status = self.status_line(has_question);
        let status_area = take(if status.is_some() { 3 } else { 1 });
        if let Some(line) = status
            && status_area.height == 3
        {
            frame.buffer_mut().set_line(0, status_area.y + 1, &truncate(&line, width.into()), width);
        }

        self.draw_transcripts(frame, rest);
        if !has_dialog {
            self.composer.draw_popup(frame, Rect { y: 0, height: input.y, ..input });
        }
    }

    fn draw_transcripts(&mut self, frame: &mut Frame, area: Rect) {
        let movable = self.agent.background.latest_foreground().is_some();
        self.main().set_movable(movable);
        self.pin_close = Rect::default();
        let mut chat = area;
        if let Some((_, pin)) = self.pin.as_mut().filter(|_| area.width >= PIN_WIDTH && area.height > 2) {
            let side = area.width / 3;
            chat.width = area.width - side;
            let x = chat.right();
            let buffer = frame.buffer_mut();
            for y in area.y..area.bottom() {
                buffer.set_string(x, y, "│", dim());
            }
            let inner = Rect { x: x + 2, y: area.y, width: side - 2, height: area.height };
            buffer.set_line(inner.x, inner.y, &Line::styled("Pinned", accent().patch(bold())), inner.width);
            buffer.set_line(inner.right() - 1, inner.y, &Line::styled("x", bold()), 1);
            self.pin_close = Rect { x: inner.right() - 2, y: inner.y, width: 2, height: 1 };
            pin.draw(buffer, Rect { y: inner.y + 2, height: inner.height - 2, ..inner });
            chat.width -= 1;
        }
        self.current().draw(frame.buffer_mut(), chat);
    }

    fn status_line(&mut self, has_question: bool) -> Option<Line<'static>> {
        let scrolled = !self.current().is_following();
        let view = self.views.get(&self.viewing).or_else(|| self.views.get(&self.agent.id))?;
        let escape = match () {
            _ if scrolled && (view.run.is_none() || !self.is_main()) => Some("back to the end"),
            _ if !self.is_main() => Some("back to the main session"),
            _ => view.run.is_some().then_some("interrupt"),
        };
        let Some(run) = &view.run else { return escape.map(|action| hints([("esc", action)])) };
        let agent = self.agent.subagents.list().into_iter().find(|child| child.id() == self.viewing).map(|child| child.agent.clone());
        let generated = agent.as_ref().unwrap_or(&self.agent).generated.load(std::sync::atomic::Ordering::Relaxed);
        let elapsed = run.started.elapsed();
        let label = match &run.retry {
            Some((attempt, until, error)) => {
                let left = until.saturating_duration_since(Instant::now()).as_secs();
                format!("Retry {attempt} in {left}s · {}", single_line(error))
            }
            None if has_question => "Waiting for approval".into(),
            None if run.compacting => "Compacting".into(),
            None if view.transcript.is_thinking() => "Thinking".into(),
            None => "Working".into(),
        };
        let step = (elapsed.as_millis() / ANIMATION.as_millis()) as usize % SPINNER.len();
        let mut spans = vec![Span::styled(SPINNER[step], accent()), Span::raw(" "), Span::styled(label, bold())];
        spans.push(Span::styled(format!(" · {}", format_duration(elapsed)), dim()));
        let tokens = generated.saturating_sub(run.generated);
        if tokens > 0 {
            spans.push(Span::styled(format!(" · {} tokens", format_tokens(tokens)), dim()));
        }
        if let Some(action) = escape.filter(|_| !has_question && self.dialog.is_none()) {
            spans.push(Span::styled(" · ", dim()));
            spans.extend(hints([("esc", action)]).spans);
        }
        Some(Line::from(spans))
    }

    fn queue_lines(&self) -> Vec<Line<'static>> {
        let queue = self.agent.queue();
        if queue.messages.is_empty() || !self.agent.is_running() {
            return Vec::new();
        }
        let name = if queue.delivery == Delivery::Steer { "steering" } else { "follow-up" };
        let line = |content: &Vec<Part>| {
            Line::from(vec![Span::styled(format!("  {name} "), accent()), Span::styled(single_line(&prompt_text(content)), dim())])
        };
        let mut lines: Vec<Line> = queue.messages.iter().take(QUEUE_ROWS).map(line).collect();
        if queue.messages.len() > QUEUE_ROWS {
            lines.push(Line::styled(format!("  … {} more", queue.messages.len() - QUEUE_ROWS), dim()));
        }
        let force = format!("{ALT}+s");
        let edit = format!("{ALT}+↑");
        let other = if queue.delivery == Delivery::Steer { "switch to follow-up" } else { "switch to steering" };
        let mut keys = vec![(force.as_str(), "send now"), (edit.as_str(), "edit")];
        if self.composer.is_empty() {
            keys.insert(0, ("tab", other));
        }
        let mut hint = hints(keys);
        hint.spans.insert(0, Span::raw("  "));
        lines.push(hint);
        lines.push(Line::default());
        lines
    }

    fn draw_agents(&self, frame: &mut Frame, area: Rect, items: &[Item]) {
        let selected = match &self.focus {
            Focus::Agents(id) => items.iter().position(|item| item.id == *id),
            _ => None,
        };
        let rows = usize::from(area.height);
        let first = selected.map_or(0, |index| (index + 1).saturating_sub(rows));
        for (y, (index, item)) in (area.y..area.bottom()).zip(items.iter().enumerate().skip(first)) {
            let mut line = item_line(item, selected == Some(index));
            if selected == Some(index) {
                let mut keys = vec![("enter", "view")];
                if self.agent.subagents.active().iter().any(|child| child.id() == item.id) {
                    keys.push(("x", "stop"));
                }
                line.push_span(Span::raw("  "));
                line.spans.extend(hints(keys).spans);
            }
            frame.buffer_mut().set_line(area.x, y, &truncate(&line, area.width.into()), area.width);
        }
    }

    fn draw_footer(&self, frame: &mut Frame, area: Rect) {
        let mut right = Vec::new();
        let tasks = self.task_count();
        if !tasks.is_empty() {
            if self.focus == Focus::Tasks {
                right.extend([Span::styled(format!("› {tasks}"), accent()), Span::raw(" ")]);
                right.extend(hints([("enter", "open")]).spans);
            } else {
                right.push(Span::styled(tasks, dim()));
            }
            right.push(Span::styled(" · ", dim()));
        }
        let mode = self.shared.state.read().unwrap().permissions;
        right.push(Span::styled(format!("{} mode", mode.name()), dim()));
        let right = Line::from(right);

        let left = if self.quit_pressed.is_some() {
            hints([("ctrl+c", "again to quit")])
        } else if let Some((notice, _)) = &self.notice {
            notice.clone()
        } else {
            self.footer_facts()
        };
        let room = usize::from(area.width).saturating_sub(right.width() + 3);
        let buffer = frame.buffer_mut();
        if right.width() + 20 < area.width.into() {
            buffer.set_line(area.right() - 1 - right.width() as u16, area.y, &right, area.width);
            buffer.set_line(area.x, area.y, &truncate(&left, room), area.width);
        } else {
            buffer.set_line(area.x, area.y, &truncate(&left, area.width.into()), area.width);
        }
    }

    /// Model, thinking level, folder and how full the context is.
    fn footer_facts(&self) -> Line<'static> {
        let mut parts = Vec::new();
        match self.agent.choice() {
            Some(Choice { model, level }) if model.config.thinking.levels().len() > 1 => parts.push(format!("{} {level}", model.config.id)),
            Some(Choice { model, .. }) => parts.push(model.config.id.clone()),
            None if self.discovered.is_cancelled() => parts.push("no model".into()),
            None => parts.push("connecting".into()),
        }
        parts.push(display_path(&self.agent.cwd()));
        let (used, window) = self.agent.context();
        let mut style = Style::new().patch(dim());
        let mut line = Line::styled(parts.join(" · "), dim());
        if let Some(percent) = (used * 100).checked_div(window) {
            if percent >= 85 {
                style = warning();
            }
            line.push_span(Span::styled(" · ", dim()));
            line.push_span(Span::styled(format!("{percent}% of {}", format_tokens(window)), style));
        }
        line
    }
}

/// Puts messages back into the form that the input box edits.
fn to_draft(content: Vec<Part>) -> Draft {
    let mut draft = Draft { text: prompt_text(&content), images: Vec::new() };
    for part in content {
        if let Part::Image { mime, data } = part {
            draft.images.push(Image { mime, data });
        }
    }
    draft
}
