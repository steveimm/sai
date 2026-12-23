mod calls;
mod compact;
pub mod events;
mod permissions;
pub mod prompt;
mod recap;
mod side;
pub mod subagent;

use std::collections::{HashSet, VecDeque};
use std::mem::discriminant;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, Weak};
use std::time::{Duration, Instant};

use chrono::Local;
use serde_json::{Map, Value};
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::agent::calls::Repeats;
use crate::agent::events::Events;
use crate::agent::prompt::System;
use crate::agent::subagent::Subagents;
use crate::config::{Config, Kind, Model, State};
use crate::diff::DiffLine;
use crate::llm::claude::{Limit, Worker};
use crate::llm::message::{Assistant, Message, Part, Stop, ToolResult, shell_result, to_wire};
use crate::llm::{self, Delta, Failure, Request};
use crate::mcp::Mcp;
use crate::process::background::Background;
use crate::session::{Entry, Session};
use crate::start;
use crate::text::{first_names, format_duration, millis, new_id, tokens};
use crate::tools;
use crate::tools::web::Web;

/// The start of the note that the user has stopped a background task.
pub const STOPPED: &str = "The user stopped the background task";
/// In front of the list of background tasks that a branch hears about.
pub const STILL_RUN: &str = "These background tasks still run:";
/// What a branch hears about its background tasks when none runs. After a crash, sai does not know about older ones.
const ALL_ENDED: &str = "All background tasks that were started since the session was last opened have ended.";

/// What all agents of a running sai share.
pub struct Shared {
    pub config: RwLock<Arc<Config>>,
    pub state: RwLock<State>,
    pub models: RwLock<Vec<Arc<Model>>>,
    /// The model named on the command line, until one was chosen.
    pub asked: Mutex<Option<String>>,
    /// Models whose server does not support `response_format`.
    pub without_schema: Mutex<HashSet<String>>,
    pub mcp: Mcp,
    pub web: Web,
    /// Held while a file is changed, because subagents work at the same time.
    pub files: tokio::sync::Mutex<()>,
    /// What the session has cost so far in dollars, with its subagents and side chats.
    pub cost: Mutex<f64>,
    /// Those of the plan of Claude Code, as last reported.
    pub limits: Mutex<Vec<Limit>>,
    pub events: Events,
    /// False in print mode, where nobody can answer an approval.
    pub interactive: bool,
}

impl Shared {
    pub fn config(&self) -> Arc<Config> {
        self.config.read().unwrap().clone()
    }

    /// Replaces the config and forgets what the servers of the old one have told.
    pub fn set_config(&self, config: Config) {
        let mut models = self.models.write().unwrap();
        *models = config.models().into_iter().map(Arc::new).collect();
        *self.config.write().unwrap() = Arc::new(config);
        self.without_schema.lock().unwrap().clear();
    }

    /// Takes what Claude Code says about its plan. After an answer it leaves out the limits of single models, so those stay.
    pub fn set_limits(&self, mut limits: Vec<Limit>) {
        let mut known = self.limits.lock().unwrap();
        known.retain(|old| limits.iter().all(|new| new.name != old.name));
        limits.append(&mut known);
        *known = limits;
    }

    /// How much of the plan of Claude Code is used up. A limit that has started again since is left out.
    pub fn limits(&self) -> Vec<Limit> {
        self.limits.lock().unwrap().iter().filter(|limit| limit.is_current()).cloned().collect()
    }

    /// Finds a model by its full name, or by its ID alone when only one provider has it.
    pub fn find_model(&self, name: &str) -> Option<Arc<Model>> {
        let models = self.models.read().unwrap();
        let mut similar = models.iter().filter(|model| model.config.id == name || model.label() == name);
        let only = similar.next().filter(|_| similar.next().is_none());
        models.iter().find(|model| model.name() == name).or(only).cloned()
    }

    /// Whether the model that checks calls in auto mode is known, if the user has chosen one.
    pub fn knows_classifier(&self) -> bool {
        let name = self.state.read().unwrap().classifier.clone();
        name.is_none_or(|name| self.find_model(&name).is_some())
    }

    /// Says that there is no such model and which ones there are.
    pub fn unknown_model(&self, name: &str) -> String {
        let names: Vec<String> = self.models.read().unwrap().iter().map(|model| model.name()).collect();
        if names.is_empty() {
            return format!("The model {name} is not available.");
        }
        format!("There is no model named {name}. Available: {}.", first_names(&names))
    }
}

pub enum Event {
    RunStarted,
    RunEnded {
        outcome: Outcome,
    },
    /// Nothing is left to do, and no subagent is running that could change this.
    Idle,
    /// A new transcript entry with its index.
    Entry(usize, Entry),
    Text(String),
    Reasoning(String),
    /// A tool call that is still being received.
    Draft {
        index: usize,
        name: String,
        arguments: String,
    },
    Retry {
        attempt: u32,
        delay: Duration,
        error: String,
    },
    ToolStarted {
        id: String,
    },
    /// The output of a running tool so far.
    ToolProgress {
        id: String,
        output: String,
    },
    ToolNote {
        id: String,
        note: String,
    },
    /// A call or a command of the user has ended. Its entry follows when the conversation can take it.
    ToolFinished(ToolResult),
    /// What the run does while it does not work on a message, for the status line.
    Activity(Option<&'static str>),
    Approval(Box<Approval>),
    /// Queue, context size, subagent list or another live value changed.
    Changed,
    Warning(String),
}

/// A question for the user. Dropping `reply` counts as cancelled.
pub struct Approval {
    /// Title of the subagent that wants to make the call.
    pub subagent: Option<String>,
    pub tool: String,
    pub arguments: Map<String, Value>,
    /// What a file change would do.
    pub preview: Vec<DiffLine>,
    pub reason: Option<String>,
    pub reply: oneshot::Sender<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Done,
    /// The last response was cut by the output limit.
    Cut,
    Interrupted,
    Rejected,
    Failed(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Delivery {
    /// After the tool calls of the current response.
    #[default]
    Steer,
    /// When the agent would stop.
    FollowUp,
}

/// A summary that the user asked for. It is made between two runs.
pub enum Summary {
    /// Takes the place of older messages. The focus says what matters most.
    Compaction { focus: String },
    /// Only the user sees it.
    Recap,
}

/// User messages that the agent has not received yet, and what may start the next run.
#[derive(Default)]
pub struct Queue {
    pub messages: VecDeque<Vec<Part>>,
    pub delivery: Delivery,
    /// Send everything as one message as soon as the interrupted run ends.
    force: bool,
    /// After an interruption, everything waits for the user's next message.
    pub hold: bool,
    summaries: VecDeque<Summary>,
    /// Messages for the model that do not start a run.
    notes: Vec<Message>,
}

#[derive(Clone)]
pub struct Choice {
    pub model: Arc<Model>,
    pub level: String,
}

impl Choice {
    /// The level for the session file. Without levels to choose from, it is empty, so that it never counts as a choice.
    pub fn saved_level(&self) -> &str {
        if self.model.config.effort.levels().is_empty() { "" } else { &self.level }
    }
}

pub struct Agent {
    pub id: String,
    pub shared: Arc<Shared>,
    pub background: Arc<Background>,
    pub subagents: Subagents,
    /// Commands of the user that run or have ended.
    shells: Mutex<JoinSet<()>>,
    pub role: Role,
    place: RwLock<Place>,
    session: Mutex<Session>,
    choice: Mutex<Option<Choice>>,
    queue: Mutex<Queue>,
    wake: Notify,
    run: Mutex<Option<CancellationToken>>,
    /// The window reported by the server in an overflow error, when it is smaller than configured.
    window: AtomicU64,
    context_tokens: AtomicU64,
    /// Tokens the model has generated in this session, including an estimate for the current response.
    pub generated: AtomicU64,
    closed: AtomicBool,
    pub repeats: Mutex<Repeats>,
    pub claude: Arc<Worker>,
    /// Why the session cannot be saved, as the user was last told.
    save_error: Mutex<String>,
}

/// What an agent does. All others name the main agent.
pub enum Role {
    Main,
    Subagent(Weak<Agent>),
    /// Answers side questions of the user, see `side.rs`.
    Side(Weak<Agent>),
}

/// The working directory and the system prompt that was built for it.
struct Place {
    cwd: PathBuf,
    system: System,
}

/// When a batch of queued messages is taken.
#[derive(Clone, Copy, PartialEq)]
pub enum Moment {
    Start,
    /// The model also continues without a new message.
    AfterTools,
    AtStop,
}

impl Agent {
    pub fn new(shared: Arc<Shared>, session: Session, system: System, choice: Option<Choice>, role: Role) -> Arc<Self> {
        let background = Background::new(session.folder());
        let agent = Self {
            id: session.id.clone(),
            shared,
            background,
            subagents: Subagents::default(),
            shells: Mutex::default(),
            role,
            place: RwLock::new(Place { cwd: session.cwd.clone(), system }),
            session: Mutex::new(session),
            choice: Mutex::new(choice),
            queue: Mutex::default(),
            wake: Notify::new(),
            run: Mutex::default(),
            window: AtomicU64::new(u64::MAX),
            context_tokens: AtomicU64::new(0),
            generated: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            repeats: Mutex::default(),
            claude: Arc::default(),
            save_error: Mutex::default(),
        };
        let agent = Arc::new(agent);
        agent.update_context();
        agent
    }

    pub fn session(&self) -> MutexGuard<'_, Session> {
        self.session.lock().unwrap()
    }

    pub fn cwd(&self) -> PathBuf {
        self.place.read().unwrap().cwd.clone()
    }

    /// Names the model, because some models skip their reasoning when the prompt does not say what they are.
    pub fn system(&self) -> String {
        let system = self.place.read().unwrap().system.text.clone();
        let model = self.choice().map_or_else(String::new, |choice| format!("\nModel: {}", choice.model.config.id));
        system + &model
    }

    /// Continues the session in another directory. Background tasks stay where they are.
    pub fn change_dir(&self, cwd: &Path) {
        let old = self.cwd();
        self.enter(cwd);
        let mut session = self.session();
        // After going back, the next message comes with the folder.
        let needs_note = session.is_saved() && session.moved().is_none();
        let result = session.set_cwd(cwd);
        self.check_saved(&session, result);
        drop(session);
        if needs_note {
            self.note(Message::folder_changed(&old, cwd));
        }
    }

    /// Builds the system prompt for a directory from what the files say now.
    pub fn enter(&self, cwd: &Path) {
        let system = prompt::system(&self.shared, cwd, false);
        *self.place.write().unwrap() = Place { cwd: cwd.into(), system };
        self.update_context();
        self.emit(Event::Changed);
    }

    pub fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap()
    }

    pub fn choice(&self) -> Option<Choice> {
        self.choice.lock().unwrap().clone()
    }

    pub fn uses_claude_code(&self) -> bool {
        self.choice().is_some_and(|choice| choice.model.server.kind == Kind::ClaudeCode)
    }

    /// Whether some request of the session went to Claude Code, also when another model is chosen now.
    pub fn has_used_claude_code(&self) -> bool {
        let config = self.shared.config();
        let is_claude_code = |model: &str| {
            let provider = model.split_once('/').and_then(|(name, _)| config.providers.get(name));
            provider.is_some_and(|provider| provider.kind == Kind::ClaudeCode)
        };
        self.session().entries().iter().any(|entry| matches!(entry, Entry::Usage { model, .. } if is_claude_code(model)))
    }

    pub fn set_choice(&self, choice: Choice) {
        let (model, level) = (choice.model.name(), choice.saved_level().to_string());
        let new = choice.model.clone();
        let old = self.choice.lock().unwrap().replace(choice);
        self.shared.asked.lock().unwrap().take();
        // Another level leaves the limit of the server as it is.
        if old.is_none_or(|old| !Arc::ptr_eq(&old.model, &new)) {
            self.window.store(u64::MAX, Ordering::Relaxed);
        }
        let is_new = self.session().last_model() != Some((&model, &level));
        if is_new {
            self.push(Entry::Model { model, level });
        }
        self.emit(Event::Changed);
    }

    /// Leaves the agent without a model, until `set_choice` or the next run finds one.
    pub fn forget_choice(&self) {
        *self.choice.lock().unwrap() = None;
    }

    pub fn emit(&self, event: Event) {
        self.shared.events.send(&self.id, event);
    }

    pub fn is_running(&self) -> bool {
        self.run.lock().unwrap().is_some()
    }

    /// Tokens in use and the size of the context window.
    pub fn context(&self) -> (u64, u64) {
        (self.context_tokens.load(Ordering::Relaxed), self.window())
    }

    fn window(&self) -> u64 {
        let configured = self.choice().map_or(0, |choice| choice.model.config.window());
        configured.min(self.window.load(Ordering::Relaxed))
    }

    /// Continues after another entry, which can be in any branch.
    pub fn go_to(&self, after: usize) {
        self.push(Entry::Branch { after });
        self.update_context();
    }

    /// What is no longer as it was at the point from which the user continued. Empty once something was said there.
    fn changes(&self) -> Vec<Message> {
        let (folder, has_work, may_have_ended, was_closed, mut results) = {
            let session = self.session();
            let Some((after, moved)) = session.moved() else { return Vec::new() };
            let folder = session.entries()[..=after].iter().rev().find_map(|entry| match entry {
                Entry::Session { cwd, .. } | Entry::Cwd { cwd } => Some(cwd.clone()),
                _ => None,
            });
            let later = &session.entries()[after + 1..moved];
            let has_work = later.iter().any(Entry::is_work);
            let is_closed = |entry: &Entry| matches!(entry, Entry::Closed);
            let has_note =
                |entry: &Entry, part: &str| matches!(entry, Entry::Message { message: Message::Note { text } } if text.contains(part));
            let starts_task = |entry: &Entry| matches!(entry, Entry::Message { message } if tools::starts_task(message));
            // This branch knows what became of the tasks from before `Closed` or this note. `Closed` comes right after the note about it,
            // so it can be the next entry.
            let visible = session.visible().into_iter().rev().skip_while(|(index, _)| *index > after + 1).map(|(_, entry)| entry);
            let mut current = visible.take_while(|entry| !is_closed(entry) && !has_note(entry, ALL_ENDED));
            let has_tasks = current.any(|entry| starts_task(entry) || has_note(entry, STILL_RUN));
            // The session can also have been closed after going back.
            let was_closed = has_tasks && session.entries()[after + 1..].iter().any(is_closed);
            // A task that ends in any other way has a result, which is repeated.
            let may_stop_task = |entry: &Entry| matches!(entry, Entry::Message { message } if tools::may_stop_task(message));
            let may_have_ended = has_tasks && later.iter().any(|entry| may_stop_task(entry) || has_note(entry, STOPPED));

            let folder = folder.filter(|folder| *folder != session.cwd);
            (folder, has_work, may_have_ended, was_closed, session.missed_results(later))
        };

        let mut notes = Vec::new();
        if has_work {
            let text = "The user continued from an earlier point. Files that were changed after it stay as they are, so read them again.";
            notes.push(text.to_string());
        }
        if was_closed {
            notes.push(start::REOPENED.into());
        }
        let tasks = self.task_labels();
        if !tasks.is_empty() && (has_work || may_have_ended) {
            notes.push(format!("{STILL_RUN}\n- {}", tasks.join("\n- ")));
        } else if may_have_ended && !was_closed {
            notes.push(ALL_ENDED.into());
        }
        for message in &mut results {
            if let Message::Updates { updates } = message {
                self.background.set_active(updates);
            }
        }
        let folder = folder.map(|folder| Message::folder_changed(&folder, &self.cwd()));
        let note = (!notes.is_empty()).then(|| Message::Note { text: notes.join("\n") });
        folder.into_iter().chain(note).chain(results).collect()
    }

    /// The servers with tools on demand, when the conversation and the system prompt name others.
    fn changed_servers(&self) -> Option<Message> {
        let servers = self.shared.mcp.on_demand();
        let session = self.session();
        let context = session.context();
        let told = context.iter().rev().find_map(|(_, message)| match message.as_ref() {
            Message::Servers { servers } => Some(servers),
            _ => None,
        });
        let is_known = match told {
            Some(told) => *told == servers,
            None => self.place.read().unwrap().system.servers == servers,
        };
        (!is_known).then_some(Message::Servers { servers })
    }

    /// Stores an entry and shows it. The first thing that is said in another place comes after what has changed.
    pub fn push(&self, entry: Entry) -> usize {
        let changes = if entry.is_said() { self.changes() } else { Vec::new() };
        for message in changes {
            self.store(Entry::Message { message });
        }
        self.store(entry)
    }

    fn store(&self, entry: Entry) -> usize {
        let index = {
            let mut session = self.session();
            let result = session.push(entry.clone());
            self.check_saved(&session, result);
            session.entries().len() - 1
        };
        self.emit(Event::Entry(index, entry));
        index
    }

    /// Warns when an entry could not be saved, once for each reason.
    fn check_saved(&self, session: &Session, result: anyhow::Result<()>) {
        let mut reported = self.save_error.lock().unwrap();
        match result {
            Err(error) => {
                let error = format!("{error:#}");
                if *reported != error {
                    self.emit(Event::Warning(format!("The session is not being saved: {error}")));
                    *reported = error;
                }
            }
            // Without a file, nothing was written.
            Ok(()) if session.is_saved() => reported.clear(),
            Ok(()) => {}
        }
    }

    pub fn submit(&self, content: Vec<Part>) {
        {
            let mut queue = self.queue();
            if queue.messages.is_empty() && !self.is_running() {
                queue.delivery = Delivery::Steer;
            }
            queue.messages.push_back(content);
            queue.hold = false;
        }
        self.wake.notify_one();
        self.emit(Event::Changed);
    }

    /// Switches all unsent messages between steering and follow-up.
    pub fn toggle_delivery(&self) -> bool {
        let mut queue = self.queue();
        if queue.messages.is_empty() {
            return false;
        }
        queue.delivery = if queue.delivery == Delivery::Steer { Delivery::FollowUp } else { Delivery::Steer };
        true
    }

    /// Interrupts the run and sends all unsent messages as one.
    pub fn force_send(&self) -> bool {
        {
            let mut queue = self.queue();
            if queue.messages.is_empty() || queue.force {
                return false;
            }
            queue.force = true;
            queue.hold = false;
        }
        self.cancel();
        self.wake.notify_one();
        true
    }

    /// Takes the unsent messages back, for editing.
    pub fn take_queue(&self) -> Vec<Part> {
        let mut queue = self.queue();
        queue.force = false;
        queue.delivery = Delivery::Steer;
        join_messages(queue.messages.drain(..))
    }

    /// Stops the current run. Nothing starts again until the user sends something.
    pub fn interrupt(&self) {
        // The agent takes messages under the same lock, so a message is either sent or still in the queue.
        let mut queue = self.queue();
        queue.hold = true;
        queue.summaries.clear();
        self.cancel();
    }

    fn cancel(&self) {
        if let Some(run) = &*self.run.lock().unwrap() {
            run.cancel();
        }
    }

    /// Makes a summary once nothing runs. The same kind is made once, however often the user asks until then.
    pub fn request_summary(&self, summary: Summary) {
        let mut queue = self.queue();
        queue.summaries.retain(|other| discriminant(other) != discriminant(&summary));
        queue.summaries.push_back(summary);
        drop(queue);
        self.wake.notify_one();
    }

    /// Adds a message to the conversation without starting a run.
    pub fn note(&self, message: Message) {
        self.queue().notes.push(message);
        self.wake.notify_one();
    }

    /// Runs a command for the user and adds its output to the conversation.
    pub fn shell(self: &Arc<Self>, command: String, id: String, cancel: CancellationToken) {
        let agent = self.clone();
        self.shells.lock().unwrap().spawn(async move { agent.run_shell(command, id, cancel).await });
    }

    async fn run_shell(self: Arc<Self>, command: String, id: String, cancel: CancellationToken) {
        let started = Instant::now();
        let cwd = self.cwd();
        let context = self.tool_context(&id, cancel);
        let outcome = tools::shell(&command, &context).await;
        let (output, exit_code) = outcome.unwrap_or_else(|error| (format!("{error:#}"), Some(1)));
        let duration_ms = millis(started.elapsed());
        self.emit(Event::ToolFinished(shell_result(&id, &output, exit_code, duration_ms)));
        self.note(Message::Shell { id, command, cwd, output, exit_code, duration_ms });
    }

    pub fn tool_context(self: &Arc<Self>, id: &str, cancel: CancellationToken) -> tools::Context {
        tools::Context { id: id.into(), agent: self.clone(), cwd: self.cwd(), cancel }
    }

    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Makes `drive` stop all work and return.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.cancel();
        self.wake.notify_one();
    }

    /// Runs the agent until it is closed. This is the only place where runs of the main agent start.
    pub async fn drive(self: Arc<Self>) {
        let mut background = self.background.subscribe();
        while !self.closed.load(Ordering::Relaxed) {
            self.push_notes();
            if let Some(summary) = self.take_summary() {
                let cancel = self.begin();
                let result = match summary {
                    Summary::Compaction { focus } => match self.compact(Some(&focus), &cancel).await {
                        Ok(false) => Err("There is nothing to compact yet.".into()),
                        result => result.map(drop),
                    },
                    Summary::Recap => self.recap(&cancel).await,
                };
                if let Err(error) = result
                    && !cancel.is_cancelled()
                {
                    self.emit(Event::Warning(error));
                }
                self.end();
                self.emit(Event::RunEnded { outcome: Outcome::Done });
            } else if self.has_work() {
                self.run().await;
            } else {
                // The order matters: a subagent leaves its result before it stops being active.
                if self.subagents.active().is_empty() && !self.has_work() {
                    self.emit(Event::Idle);
                }
                tokio::select! {
                    _ = self.wake.notified() => {}
                    _ = background.changed() => {}
                }
            }
        }
        self.stop_tasks().await;
        if matches!(self.role, Role::Main) {
            self.session().clean_up();
        }
    }

    /// Ends all background work and records it, so that a resumed session does not wait for it.
    async fn stop_tasks(&self) {
        let lost = self.task_labels();
        self.subagents.close().await;
        self.background.shutdown().await;
        self.claude.stop().await;
        // They add their output after the command has ended.
        let mut shells = std::mem::take(&mut *self.shells.lock().unwrap());
        while shells.join_next().await.is_some() {}
        self.push_waiting();
        if !lost.is_empty() {
            let text = format!("The session was closed. These background tasks ended with it:\n- {}", lost.join("\n- "));
            self.push(Entry::Message { message: Message::Note { text } });
        }
        if self.session().may_have_tasks() {
            self.push(Entry::Closed);
        }
    }

    /// One line for each background task and subagent that is still running.
    pub fn task_labels(&self) -> Vec<String> {
        let mut labels: Vec<String> = Vec::new();
        for job in self.background.running_jobs().iter().filter(|job| job.view().background) {
            let view = job.view();
            labels.push(format!("{} ({}): {}", job.id, format_duration(view.elapsed), job.label()));
        }
        for watcher in self.background.watchers() {
            labels.push(format!("{} ({}): {}", watcher.id, watcher.mode.name(), watcher.label()));
        }
        for child in self.subagents.active() {
            labels.push(format!("subagent {}: {}", child.id(), child.title));
        }
        labels
    }

    /// Adds everything that waits for the next message, before the session is left.
    fn push_waiting(&self) {
        self.push_notes();
        // Notices come in batches.
        while self.background.has_updates() || self.subagents.has_results() {
            self.push_all(self.take_notices());
        }
    }

    /// Adds what the model gets with the next message of the user.
    fn push_notes(&self) {
        let mut messages = std::mem::take(&mut self.queue().notes);
        let updates = self.background.take_user_updates();
        if !updates.is_empty() {
            messages.push(Message::Updates { updates });
        }
        if messages.is_empty() {
            return;
        }
        self.push_all(messages);
        self.update_context();
        self.emit(Event::Changed);
    }

    pub fn push_all(&self, messages: impl IntoIterator<Item = Message>) {
        for message in messages {
            self.push(Entry::Message { message });
        }
    }

    /// The next summary to make. A message that is to be sent now goes first.
    fn take_summary(&self) -> Option<Summary> {
        let mut queue = self.queue();
        if queue.force { None } else { queue.summaries.pop_front() }
    }

    fn has_work(&self) -> bool {
        let queue = self.queue();
        !queue.hold && (!queue.messages.is_empty() || self.background.has_updates() || self.subagents.has_results())
    }

    fn begin(&self) -> CancellationToken {
        let cancel = CancellationToken::new();
        *self.run.lock().unwrap() = Some(cancel.clone());
        if self.closed.load(Ordering::Relaxed) {
            cancel.cancel();
        }
        self.emit(Event::RunStarted);
        cancel
    }

    fn end(&self) {
        *self.run.lock().unwrap() = None;
        self.update_context();
        self.emit(Event::Changed);
    }

    pub async fn run(self: &Arc<Self>) -> Outcome {
        let started = Instant::now();
        let start = self.session().entries().len();
        let cancel = self.begin();
        // An interruption just before had no run to cancel yet.
        if self.queue().hold {
            cancel.cancel();
        }
        let outcome = self.steps(&cancel).await;
        self.claude.stop_alone().await;
        let interrupted = matches!(outcome, Outcome::Interrupted | Outcome::Rejected);
        if !matches!(outcome, Outcome::Done | Outcome::Cut) {
            let mut queue = self.queue();
            queue.hold |= !queue.force;
        }
        let was_sent = self.session().entries()[start..].iter().any(|entry| matches!(entry, Entry::Message { .. }));
        self.push(Entry::Timing { duration_ms: millis(started.elapsed()), finished: Local::now(), interrupted });
        if outcome == Outcome::Interrupted && was_sent {
            self.push(Entry::Message { message: Message::Interrupted });
        }
        self.end();
        self.emit(Event::RunEnded { outcome: outcome.clone() });
        outcome
    }

    async fn steps(self: &Arc<Self>, cancel: &CancellationToken) -> Outcome {
        if let Role::Side(main) = &self.role {
            let Some(main) = main.upgrade() else { return Outcome::Interrupted };
            return self.answer_aside(&main, cancel).await;
        }
        if let Err(error) = self.find_choice(cancel).await {
            self.push_all(self.take_inputs(Moment::Start, cancel));
            return if cancel.is_cancelled() { Outcome::Interrupted } else { self.fail(error) };
        }
        let mut moment = Moment::Start;
        let mut recovered = false;
        let mut ended = Outcome::Done;
        let mut can_compact = true;
        loop {
            // Queued messages stay in the queue while compaction runs, so the user can still take them back.
            // After a failure, the next step would only ask for the same summary again.
            if can_compact
                && self.needs_compaction()
                && let Err(error) = self.compact(None, cancel).await
                && !cancel.is_cancelled()
            {
                can_compact = false;
                self.emit(Event::Warning(error));
            }
            let inputs = self.take_inputs(moment, cancel);
            let is_new = |input: &Message| !matches!(input, Message::Note { .. } | Message::Shell { .. });
            let goes_on = moment == Moment::AfterTools || inputs.iter().any(is_new);
            if goes_on {
                self.push_all(self.changed_servers());
            }
            self.push_all(inputs);
            if cancel.is_cancelled() {
                return Outcome::Interrupted;
            }
            // The user took the message back while the conversation was compacted.
            if !goes_on {
                return ended;
            }
            let Some(choice) = self.choice() else { return Outcome::Interrupted };

            let message = match self.request(&choice, cancel).await {
                // The window is full, so the response was cut before its own limit. It is shown but not sent again.
                Ok(message) if !recovered && message.stop == Stop::Length && self.fills_window(&message) => {
                    recovered = true;
                    moment = Moment::AfterTools;
                    let error = Some("The context window was full before this response was complete.".into());
                    let cut = Assistant { stop: Stop::Error, error, tool_calls: Vec::new(), ..message };
                    self.push(Entry::Message { message: Message::Assistant(cut) });
                    match self.make_room(None, cancel).await {
                        Ok(()) => continue,
                        Err(outcome) => return outcome,
                    }
                }
                Ok(message) => message,
                Err(Failure::Aborted(partial)) => {
                    if !partial.text.is_empty() || partial.reasoning.is_some() {
                        self.push(Entry::Message { message: Message::Assistant(*partial) });
                    }
                    return Outcome::Interrupted;
                }
                Err(Failure::Overflow { message, limit }) => {
                    if let Some(limit) = limit {
                        self.window.store(limit, Ordering::Relaxed);
                    }
                    if recovered {
                        return self.fail(format!("{message}\nThe conversation does not fit even after compaction."));
                    }
                    recovered = true;
                    moment = Moment::AfterTools;
                    match self.make_room(Some(message), cancel).await {
                        Ok(()) => continue,
                        Err(outcome) => return outcome,
                    }
                }
                Err(failure) => return self.fail(failure.message()),
            };
            recovered = false;
            self.push(Entry::Message { message: Message::Assistant(message.clone()) });

            if message.tool_calls.is_empty() {
                ended = if message.stop == Stop::Length { Outcome::Cut } else { Outcome::Done };
                if self.queue().messages.is_empty() {
                    return ended;
                }
                moment = Moment::AtStop;
                continue;
            }
            if let Some(outcome) = self.execute(&message, cancel).await {
                return outcome;
            }
            moment = Moment::AfterTools;
        }
    }

    /// Compacts after the window was full. With the error of a refused request, something has to be compacted.
    async fn make_room(&self, refused: Option<String>, cancel: &CancellationToken) -> Result<(), Outcome> {
        match (self.compact(None, cancel).await, refused) {
            (Ok(false), Some(message)) => Err(self.fail(message)),
            (Ok(_), _) => Ok(()),
            (Err(_), _) if cancel.is_cancelled() => Err(Outcome::Interrupted),
            (Err(error), Some(message)) => Err(self.fail(format!("{message}\n{error}"))),
            (Err(error), None) => Err(self.fail(error)),
        }
    }

    /// The chosen model. Without one, asks the servers for their models again, because one may have started since sai did.
    pub async fn find_choice(&self, cancel: &CancellationToken) -> Result<Choice, String> {
        if let Some(choice) = self.choice() {
            return Ok(choice);
        }
        let failed = cancel.run_until_cancelled(start::discover_models(&self.shared)).await.ok_or("Interrupted.")?;
        // The user may have chosen one in the meantime.
        if let Some(choice) = self.choice() {
            return Ok(choice);
        }
        let found = start::choose(&self.shared, &self.session());
        let (choice, warning) = found.ok_or_else(|| start::no_model(&self.shared, &failed).to_string())?;
        self.set_choice(choice.clone());
        warning.into_iter().for_each(|text| self.emit(Event::Warning(text)));
        Ok(choice)
    }

    fn fills_window(&self, message: &Assistant) -> bool {
        message.usage.is_some_and(|usage| usage.total() + 64 >= self.window())
    }

    pub fn fail(&self, error: String) -> Outcome {
        let message = Assistant { stop: Stop::Error, error: Some(error.clone()), ..Assistant::default() };
        self.push(Entry::Message { message: Message::Assistant(message) });
        Outcome::Failed(error)
    }

    /// Finished background work that the model has not seen yet.
    fn take_notices(&self) -> Vec<Message> {
        let updates = self.background.take_updates();
        let results = self.subagents.take_results();
        let updates = (!updates.is_empty()).then_some(Message::Updates { updates });
        updates.into_iter().chain((!results.is_empty()).then_some(Message::Subagents { results })).collect()
    }

    /// Takes what the model should see next. Results of background work join the message that starts a run.
    pub fn take_inputs(&self, moment: Moment, cancel: &CancellationToken) -> Vec<Message> {
        let mut queue = self.queue();
        if cancel.is_cancelled() {
            return Vec::new();
        }
        let mut inputs = std::mem::take(&mut queue.notes);
        if moment == Moment::Start {
            inputs.extend(self.take_notices());
        }

        if std::mem::take(&mut queue.force) {
            inputs.push(Message::User { content: join_messages(queue.messages.drain(..)) });
        } else {
            let count = match queue.delivery {
                Delivery::Steer => queue.messages.len(),
                Delivery::FollowUp if moment == Moment::AfterTools => 0,
                Delivery::FollowUp => queue.messages.len().min(1),
            };
            inputs.extend(queue.messages.drain(..count).map(|content| Message::User { content }));
        }
        if queue.messages.is_empty() {
            queue.delivery = Delivery::Steer;
        }
        drop(queue);

        // A watcher can lead to the same call in every run.
        if moment == Moment::Start || inputs.iter().any(|message| matches!(message, Message::User { .. })) {
            *self.repeats.lock().unwrap() = Repeats::default();
        }
        self.emit(Event::Changed);
        inputs
    }

    /// The messages of the next request.
    fn conversation(&self, model: &Model) -> Vec<Value> {
        let system = self.system();
        let session = self.session();
        to_wire(&system, session.context().iter().map(|(_, message)| message.as_ref()), model)
    }

    async fn request(&self, choice: &Choice, cancel: &CancellationToken) -> Result<Assistant, Failure> {
        tools::ready(self, cancel).await;
        let tools = tools::definitions(self);
        let request = Request {
            model: &choice.model,
            level: &choice.level,
            messages: self.conversation(&choice.model),
            tools: &tools,
            response_format: None,
            allow_tools: true,
            prompt_tokens: self.update_context(),
            window: self.window(),
            cwd: self.cwd(),
            worker: Some(&self.claude),
        };
        let mut message = self.stream(request, cancel).await?;
        self.make_ids_unique(&mut message);
        Ok(message)
    }

    /// Sends a request and stores what it used. Every request of an agent goes through here.
    pub async fn complete(
        &self,
        request: Request<'_>,
        cancel: &CancellationToken,
        mut on: impl FnMut(Delta),
    ) -> Result<Assistant, Failure> {
        let model = request.model.name();
        let store = |delta: Delta| {
            match &delta {
                Delta::Usage(usage) => {
                    *self.shared.cost.lock().unwrap() += usage.cost;
                    self.push(Entry::Usage { model: model.clone(), usage: *usage });
                }
                Delta::Limits(limits) => self.shared.set_limits(limits.clone()),
                _ => {}
            }
            on(delta);
        };
        llm::complete(request, cancel, store).await
    }

    /// Sends a request and shows the response while it arrives.
    pub async fn stream(&self, request: Request<'_>, cancel: &CancellationToken) -> Result<Assistant, Failure> {
        let before = self.generated.load(Ordering::Relaxed);
        let mut bytes = 0;
        let mut drafts: Vec<usize> = Vec::new();
        let result = self
            .complete(request, cancel, |delta| {
                match delta {
                    Delta::Text(text) => {
                        bytes += text.len();
                        self.emit(Event::Text(text.into()));
                    }
                    Delta::Reasoning(text) => {
                        bytes += text.len();
                        self.emit(Event::Reasoning(text.into()));
                    }
                    Delta::Tool { index, name, arguments } => {
                        if drafts.len() <= index {
                            drafts.resize(index + 1, 0);
                        }
                        bytes += arguments.len().saturating_sub(drafts[index]);
                        drafts[index] = arguments.len();
                        self.emit(Event::Draft { index, name: name.into(), arguments: arguments.into() });
                    }
                    Delta::Retry { attempt, delay, error } => {
                        bytes = 0;
                        drafts.clear();
                        self.emit(Event::Retry { attempt, delay, error: error.into() });
                    }
                    Delta::Notice(text) => self.emit(Event::Warning(text.into())),
                    Delta::Usage(_) | Delta::Limits(_) => {}
                }
                self.generated.store(before + tokens(bytes), Ordering::Relaxed);
            })
            .await;
        if let Ok(Assistant { usage: Some(usage), .. }) = &result {
            self.generated.store(before + usage.output, Ordering::Relaxed);
        }
        result
    }

    /// Some servers count calls from zero in every response, which would mix up calls and results.
    fn make_ids_unique(&self, message: &mut Assistant) {
        let session = self.session();
        let mut used: HashSet<&str> = HashSet::new();
        for entry in session.entries() {
            if let Entry::Message { message: Message::Assistant(message) } = entry {
                used.extend(message.tool_calls.iter().map(|call| call.id.as_str()));
            }
        }
        let mut fresh: HashSet<String> = HashSet::new();
        for call in &mut message.tool_calls {
            if used.contains(call.id.as_str()) || !fresh.insert(call.id.clone()) {
                call.id = format!("call_{}", new_id());
                fresh.insert(call.id.clone());
            }
        }
    }

    /// Recounts how much of the window is in use.
    pub fn update_context(&self) -> u64 {
        let (counted, estimated) = self.count_context();
        self.context_tokens.store(counted + estimated, Ordering::Relaxed);
        counted + estimated
    }

    /// The tokens in use that the server has counted, and an estimate for the rest.
    pub fn count_context(&self) -> (u64, u64) {
        // The definitions of the tools need the session too, so its lock ends before they are counted.
        let (measured, messages) = {
            let session = self.session();
            let compacted =
                session.visible().iter().rfind(|(_, entry)| matches!(entry, Entry::Compaction { .. })).map_or(0, |(index, _)| *index);
            let context = session.context();

            // The last response's usage covers everything up to it. It is void when compaction came later.
            let measured = context.iter().enumerate().rev().find_map(|(position, (entry, message))| match message.as_ref() {
                Message::Assistant(Assistant { usage: Some(usage), stop, .. })
                    if *entry > compacted && !matches!(stop, Stop::Aborted | Stop::Error) && usage.total() > 0 =>
                {
                    Some((position + 1, usage.total(), session.loaded_tools(*entry)))
                }
                _ => None,
            });
            let from = measured.as_ref().map_or(0, |(from, ..)| *from);
            (measured, context[from..].iter().map(|(_, message)| message.estimate()).sum::<u64>())
        };
        match measured {
            Some((_, counted, new_tools)) => (counted, messages + tools::estimate(&self.shared.mcp.loaded(&new_tools))),
            None => (0, messages + tokens(self.system().len()) + tools::estimate(&tools::definitions(self))),
        }
    }

    fn needs_compaction(&self) -> bool {
        let config = self.shared.config();
        let settings = &config.compaction;
        let window = self.window();
        if !settings.auto || window == 0 || !self.answered_since_compaction() {
            return false;
        }
        let queued: u64 = self.queue().messages.iter().map(|content| Message::User { content: content.clone() }.estimate()).sum();
        self.update_context() + queued > window - settings.reserve(window)
    }

    /// Without this check, a window that is too small for the prompt would be compacted before every request.
    fn answered_since_compaction(&self) -> bool {
        let session = self.session();
        let is_either = |entry: &Entry| matches!(entry, Entry::Compaction { .. } | Entry::Message { message: Message::Assistant(_) });
        let newest = session.visible().into_iter().rfind(|(_, entry)| is_either(entry));
        !matches!(newest, Some((_, Entry::Compaction { .. })))
    }

    /// The last text of the model, for subagents that did not finish.
    pub fn last_answer(&self) -> Option<String> {
        self.session().visible().into_iter().rev().filter_map(response_text).find(|text| !text.is_empty()).map(String::from)
    }

    /// The text of the last response. None when that response has only reasoning or calls.
    pub fn final_answer(&self) -> Option<String> {
        self.session().visible().into_iter().rev().find_map(response_text).filter(|text| !text.is_empty()).map(String::from)
    }
}

fn response_text((_, entry): (usize, &Entry)) -> Option<&str> {
    match entry {
        Entry::Message { message: Message::Assistant(message) } => Some(message.text.trim()),
        _ => None,
    }
}

/// One message from several, with the parts in their original order.
fn join_messages(messages: impl Iterator<Item = Vec<Part>>) -> Vec<Part> {
    let mut joined: Vec<Part> = Vec::new();
    for part in messages.flat_map(|message| message.into_iter().enumerate()) {
        match (joined.last_mut(), part) {
            (Some(Part::Text { text }), (0, Part::Text { text: more })) => text.push_str(&format!("\n\n{more}")),
            (_, (_, part)) => joined.push(part),
        }
    }
    joined
}

#[cfg(test)]
impl Shared {
    /// Without a config and servers.
    pub fn in_memory() -> Arc<Self> {
        Arc::new(Self {
            config: RwLock::default(),
            state: RwLock::default(),
            models: RwLock::default(),
            asked: Mutex::default(),
            without_schema: Mutex::default(),
            mcp: Mcp::default(),
            web: Web::default(),
            files: Default::default(),
            cost: Mutex::default(),
            limits: Mutex::default(),
            events: Events::default(),
            interactive: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::process::background::{CommandSpec, WatchMode};

    #[test]
    fn limits_stay_until_there_are_new_ones() {
        let limit = |name: &str, percent| Limit { short: name.into(), name: name.into(), percent, reset: None };
        let shared = Shared::in_memory();
        shared.set_limits(vec![limit("Session", 9), limit("Fable", 100)]);
        shared.set_limits(vec![limit("Session", 10)]);
        shared.set_limits(Vec::new());
        assert_eq!(shared.limits(), [limit("Session", 10), limit("Fable", 100)]);
        // It starts from 0 again, and how far it is then is not known.
        shared.set_limits(vec![Limit { reset: Some(chrono::Local::now()), ..limit("Session", 11) }]);
        assert_eq!(shared.limits(), [limit("Fable", 100)]);
    }

    /// An agent whose session is in a folder of its own.
    fn agent(name: &str, system: System) -> (Arc<Agent>, Events, PathBuf) {
        let folder = std::env::temp_dir().join(format!("sai-test-{}-{name}", std::process::id()));
        let shared = Shared::in_memory();
        let events = shared.events.clone();
        // The session of a subagent, because it can be in any folder.
        let session = Session::child(&std::env::temp_dir(), &folder, "Test");
        (Agent::new(shared, session, system, None, Role::Main), events, folder)
    }

    #[tokio::test]
    async fn a_command_that_leaving_stops_is_in_the_session() {
        let (agent, events, folder) = agent("leaving", System::default());
        let driver = tokio::spawn(agent.clone().drive());
        agent.shell("echo part; sleep 20".into(), "a".into(), CancellationToken::new());
        while !matches!(events.recv().await, (_, Event::ToolProgress { .. })) {}
        agent.close();
        driver.await.unwrap();

        let session = Session::read(&agent.session().path).unwrap();
        let shell =
            |entry: &Entry| matches!(entry, Entry::Message { message: Message::Shell { output, exit_code: None, .. } } if output == "part");
        assert!(session.entries().iter().any(shell), "{:?}", session.entries());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn changed_servers_are_told_once_wherever_the_model_does_not_know_them() {
        let (agent, _, folder) = agent("servers", System { servers: vec!["notes".into()], ..System::default() });
        let tell = || {
            let news = agent.changed_servers();
            let is_new = news.is_some();
            agent.push_all(news);
            is_new
        };
        agent.push_all([Message::User { content: vec![Part::text("Hello.")] }]);
        assert_eq!([tell(), tell()], [true, false]);
        // It is not on this branch, and later no longer in the context.
        agent.go_to(1);
        assert_eq!([tell(), tell()], [true, false]);
        let first_kept = agent.session().entries().len();
        agent.push(Entry::Compaction { summary: "Hello.".into(), first_kept, tokens_before: 9 });
        assert_eq!([tell(), tell()], [true, false]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// A command that the user ran.
    fn shell(output: &str) -> Message {
        let (id, command) = ("a".into(), "b".into());
        Message::Shell { id, command, cwd: "/".into(), output: output.into(), exit_code: Some(0), duration_ms: 1 }
    }

    #[test]
    fn a_branch_with_background_tasks_hears_what_became_of_them() {
        let said = |message| Entry::Message { message };
        let told = |entries: &[Entry]| {
            let session = Session::of(entries.iter().cloned());
            let agent = Agent::new(Shared::in_memory(), session, System::default(), None, Role::Main);
            agent.changes().iter().filter_map(Message::user_text).collect::<String>()
        };
        let moved = said(shell("Moved to the background as process-1."));
        let stopped = said(Message::Note { text: format!("{STOPPED} process-1: b") });
        let back = Entry::Branch { after: 1 };

        assert_eq!(told(&[moved.clone(), stopped.clone(), back.clone()]), ALL_ENDED);
        assert_eq!(told(&[moved.clone(), stopped.clone(), Entry::Closed, back.clone()]), start::REOPENED);
        assert_eq!(told(&[moved.clone(), stopped.clone(), back.clone(), Entry::Closed]), start::REOPENED);
        // The branch can know the task only from what it was told.
        let running = said(Message::Note { text: format!("{STILL_RUN}\n- process-1 (4s): b") });
        assert_eq!(told(&[running.clone(), stopped.clone(), back.clone()]), ALL_ENDED);
        assert_eq!(told(&[running, stopped.clone(), Entry::Closed, back.clone()]), start::REOPENED);
        // The model can stop a task too. Other calls say nothing about it.
        let call = |name: &str| said(Message::Tool(ToolResult { name: name.into(), ..shell_result("a", "Done.", Some(0), 1) }));
        assert!(told(&[moved.clone(), call("bg_process"), back.clone()]).ends_with(ALL_ENDED));
        assert!(told(&[moved.clone(), call("read"), back.clone()]).ends_with("so read them again."));
        // Nothing has changed, this branch has no tasks, or it knows that they have ended.
        let answer = said(Message::Assistant(Assistant::default()));
        assert_eq!(told(&[moved.clone(), answer.clone(), back.clone()]), "");
        assert_eq!(told(&[said(shell("Hello.")), stopped.clone(), Entry::Closed, back]), "");
        assert_eq!(told(&[moved.clone(), Entry::Closed, answer.clone(), stopped, Entry::Closed, Entry::Branch { after: 3 }]), "");
        // The note about the end of the session comes right before `Closed`.
        let lost = said(Message::Note { text: start::REOPENED.into() });
        let later = [Entry::Closed, answer.clone(), Entry::Branch { after: 1 }, answer, Entry::Closed, Entry::Branch { after: 2 }];
        assert_eq!(told(&[vec![moved, lost], later.to_vec()].concat()), "");
    }

    #[tokio::test]
    async fn going_back_and_forth_repeats_nothing_about_a_background_task() {
        let (agent, _, folder) = agent("forth", System::default());
        let spec = CommandSpec { command: "true".into(), cwd: "/".into(), label: None, instruction: None, timeout: None, by_user: true };
        agent.background.watch(WatchMode::Interval, Duration::from_secs(600), spec);
        agent.push_all([shell("Moved to the background as process-1.")]);

        // Says something after an entry. Returns what the model gets in front of it, and the entry.
        let say = |after| {
            agent.go_to(after);
            let start = agent.session().entries().len();
            let end = agent.push(Entry::Message { message: Message::User { content: vec![Part::text("Hello.")] } });
            let session = agent.session();
            let notes = session.entries()[start..end].iter().filter_map(|entry| match entry {
                Entry::Message { message } => message.user_text(),
                _ => None,
            });
            (notes.collect::<String>(), end)
        };
        let (_, first) = say(1);
        agent.push_all([shell("Ran.")]);
        let (told, second) = say(1);
        assert!(told.contains("These background tasks still run:\n- watch-1"), "{told}");
        let (told, first) = say(first + 1);
        assert_eq!(told, "");
        let (told, second) = say(second);
        assert_eq!(told, "");

        // The second branch knows the watcher only from the note.
        let (told, first) = say(first);
        assert_eq!(told, "");
        let update = json!({
            "id": "watch-1", "kind": "watcher", "event": "changed", "active": true,
            "cwd": "/", "output": "up", "output_truncated": false, "log_path": "/log",
        });
        agent.push_all([Message::Updates { updates: vec![serde_json::from_value(update).unwrap()] }]);
        agent.background.delete_watcher("watch-1").unwrap();
        agent.push_all([Message::Note { text: format!("{STOPPED} watch-1: true") }]);
        let (told, second) = say(second);
        assert!(told.starts_with(ALL_ENDED) && told.contains("\"active\":false"), "{told}");
        let (told, first) = say(first + 2);
        assert_eq!(told, "");
        assert_eq!(say(second).0, "");
        assert_eq!(say(first).0, "");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_output_of_a_command_of_the_user_counts_at_once() {
        let (agent, _, folder) = agent("counted", System::default());
        let before = agent.context().0;
        agent.note(shell(&"word ".repeat(1000)));
        agent.push_notes();
        assert!(agent.context().0 > before + 1000);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_limit_that_a_server_has_named_stays_until_another_model_is_chosen() {
        let (agent, ..) = agent("limit", System::default());
        let models = "{ id = \"m\", context_window = 9, effort = [\"low\", \"high\"] }, { id = \"n\", context_window = 9 }";
        agent.shared.set_config(toml::from_str(&format!("[providers.p]\nbase_url = \"http://a\"\nmodels = [{models}]")).unwrap());
        let window_with = |name: &str, level: &str| {
            agent.set_choice(Choice { model: agent.shared.find_model(name).unwrap(), level: level.into() });
            agent.context().1
        };
        assert_eq!(window_with("p/m", "low"), 9);
        agent.window.store(5, Ordering::Relaxed);
        assert_eq!((window_with("p/m", "high"), window_with("p/n", "high")), (5, 9));
    }

    #[tokio::test]
    async fn a_run_that_was_stopped_before_it_sent_anything_leaves_no_message() {
        let (agent, ..) = agent("stopped", System { servers: vec!["notes".into()], ..System::default() });
        agent.queue().hold = true;
        assert_eq!(agent.run().await, Outcome::Interrupted);
        assert!(agent.session().context().is_empty());
    }
}
