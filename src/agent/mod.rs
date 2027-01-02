mod calls;
mod compact;
pub mod events;
pub mod memory;
mod permissions;
pub mod prompt;
mod recap;
mod side;
pub mod subagent;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, Weak};
use std::time::Instant;

use chrono::Local;
use serde_json::Value;
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::agent::calls::Repeats;
use crate::agent::events::Events;
pub use crate::agent::events::{Answer, Approval, Caller, Event, Retry};
use crate::agent::memory::Memory;
use crate::agent::prompt::System;
use crate::agent::recap::Recap;
use crate::agent::subagent::Subagents;
use crate::config::{Config, Kind, Mode, Model, State};
use crate::llm::claude::Worker;
use crate::llm::limits::Limits;
use crate::llm::message::{Assistant, Message, Part, Reasoning, Stop, Usage, first_unseen, leave_out_new_images, shell_result, to_wire};
use crate::llm::{self, Delta, Failure, Request, Status};
use crate::mcp::Mcp;
use crate::process::background::Background;
use crate::session::{self, Entry, Session};
use crate::start;
use crate::text::{first_names, format_duration, millis, new_id, tokens};
use crate::tools::web::Web;
use crate::tools::{self, ShellEnd};

/// Said of a response that was cut before its own limit.
const WINDOW_FULL: &str = "The context window was full before this response was complete.";
/// What a branch hears about its background tasks when none runs. A crash leaves processes that sai does not know.
const NONE_RUNS: &str = "No background task runs any longer. If sai has crashed, processes of earlier ones may still run.";

/// How many subagents run at once when the user has not chosen a number.
const MAX_SUBAGENTS: usize = 4;

/// What all agents of a running sai share.
#[derive(Default)]
pub struct Shared {
    pub config: RwLock<Arc<Config>>,
    pub state: RwLock<State>,
    pub models: RwLock<Vec<Arc<Model>>>,
    /// The model named on the command line, until one was chosen.
    pub asked: Mutex<Option<String>>,
    /// Models whose server does not support `response_format`.
    pub without_schema: Mutex<HashSet<String>>,
    pub mcp: Mcp,
    /// The skills that count now in each folder with a system prompt, so that no request has to read them, see `prompt::usable_skills`.
    pub skills: Mutex<HashMap<PathBuf, Vec<String>>>,
    pub web: Web,
    /// Held while a file is changed, because subagents work at the same time.
    pub files: tokio::sync::Mutex<()>,
    pub claude_limits: Limits,
    pub codex_limits: Limits,
    pub events: Events,
    /// False in print mode, where nobody can answer an approval.
    pub interactive: bool,
}

impl Shared {
    pub fn limits(&self, kind: Kind) -> Option<&Limits> {
        match kind {
            Kind::ClaudeCode => Some(&self.claude_limits),
            Kind::Codex => Some(&self.codex_limits),
            Kind::OpenaiChatCompletions => None,
        }
    }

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

    /// Reads the skills of a folder for a system prompt. They stay the ones that count until `update_skills`.
    pub fn read_skills(&self, cwd: &Path) -> Vec<String> {
        let mut folders = self.skills.lock().unwrap();
        let skills = prompt::usable_skills(&self.config(), &self.state.read().unwrap(), cwd);
        folders.insert(cwd.into(), skills.clone());
        skills
    }

    /// Reads the skills of all folders again. Each agent tells its model what has changed, see `Agent::changed_skills`.
    /// A folder that is missing can come back before the next run, so its skills are not gone.
    pub fn update_skills(&self) {
        let mut folders = self.skills.lock().unwrap();
        let (config, state) = (self.config(), self.state.read().unwrap());
        let found = folders.iter_mut().filter(|(cwd, _)| cwd.is_dir());
        found.for_each(|(cwd, skills)| *skills = prompt::usable_skills(&config, &state, cwd));
    }

    /// How many subagents run at once: the number chosen in the interface, or that of the config.
    pub fn max_subagents(&self) -> usize {
        let chosen = self.state.read().unwrap().max_subagents;
        // With none, those that wait would never start.
        chosen.or(self.config().max_subagents).unwrap_or(MAX_SUBAGENTS).max(1)
    }

    /// Finds a model by its full name, which is what sai stores. An ID of another provider can look the same.
    pub fn model_named(&self, name: &str) -> Option<Arc<Model>> {
        self.models.read().unwrap().iter().find(|model| model.name() == name).cloned()
    }

    /// Finds a model that the user names: by its full name, or by its ID or label alone when only one model has it.
    pub fn find_model(&self, name: &str) -> Option<Arc<Model>> {
        self.model_named(name).or_else(|| {
            let models = self.models.read().unwrap();
            let mut similar = models.iter().filter(|model| model.is_named(name));
            similar.next().filter(|_| similar.next().is_none()).cloned()
        })
    }

    /// Whether the model that checks calls is known. Only auto mode needs one, and the user does not have to choose it.
    pub fn knows_classifier(&self) -> bool {
        let state = self.state.read().unwrap().clone();
        let name = state.classifier.filter(|_| state.permissions == Mode::Auto);
        name.is_none_or(|name| self.model_named(&name).is_some())
    }

    /// Says why `find_model` finds nothing, and which models there are.
    pub fn unknown_model(&self, name: &str) -> String {
        let models = self.models.read().unwrap();
        if models.is_empty() {
            return format!("The model {name} is not available.");
        }
        let similar: Vec<String> = models.iter().filter(|model| model.is_named(name)).map(|model| model.name()).collect();
        if !similar.is_empty() {
            return format!("Several models are named {name}: {}", first_names(&similar));
        }
        let names: Vec<String> = models.iter().map(|model| model.name()).collect();
        format!("There is no model named {name}. Available: {}", first_names(&names))
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// After the tool calls of the current response.
    Steer,
    /// When the agent would stop.
    FollowUp,
}

impl Delivery {
    pub fn name(self) -> &'static str {
        match self {
            Self::Steer => "steering",
            Self::FollowUp => "follow-up",
        }
    }
}

/// A message of the user that the agent has not received yet.
pub struct Waiting {
    pub content: Vec<Part>,
    pub delivery: Delivery,
}

/// User messages that the agent has not received yet, and what may start the next run.
#[derive(Default)]
pub struct Queue {
    /// In the order in which they are sent, so steering messages come before follow-ups.
    pub messages: VecDeque<Waiting>,
    /// Send everything as soon as the interrupted run ends.
    force: bool,
    /// After an interruption or going back, everything waits for the user's next message.
    pub hold: bool,
    /// The user wants the conversation to be compacted, which happens between two runs. Says what matters most.
    compaction: Option<String>,
    /// Messages for the model that do not start a run, and what the main agent writes to a subagent.
    notes: Vec<Message>,
    /// Whether the agent has received something since it was started as a subagent.
    has_read: bool,
}

impl Queue {
    /// Whether the user or the main agent has written something that the agent has not received yet.
    fn has_messages(&self) -> bool {
        !self.messages.is_empty() || self.tasks().next().is_some()
    }

    /// What the main agent has written to a subagent that has not received it yet.
    pub fn tasks(&self) -> impl Iterator<Item = &str> {
        self.notes.iter().filter_map(|note| if let Message::Task { text } = note { Some(text.as_str()) } else { None })
    }

    /// All that a subagent has not received yet: what the main agent has written, and then what the user has.
    fn unread(&self) -> Vec<Message> {
        let of_user = self.messages.iter().map(|message| Message::User { content: message.content.clone() });
        self.notes.iter().cloned().chain(of_user).collect()
    }

    /// Puts back what `unread` has returned.
    fn put_back(&mut self, unread: &[Message]) {
        for message in unread {
            match message.clone() {
                Message::User { content } => self.messages.push_back(Waiting { content, delivery: Delivery::Steer }),
                note => self.notes.push(note),
            }
        }
    }

    /// Forgets the tasks. Returns whether there were any.
    fn drop_tasks(&mut self) -> bool {
        let before = self.notes.len();
        self.notes.retain(|note| !matches!(note, Message::Task { .. }));
        self.notes.len() < before
    }

    /// How many steering messages wait.
    fn steering(&self) -> usize {
        self.messages.iter().take_while(|message| message.delivery == Delivery::Steer).count()
    }

    fn set_delivery(&mut self, delivery: Delivery) {
        self.messages.iter_mut().for_each(|message| message.delivery = delivery);
    }

    /// What `Agent::toggle_delivery` makes of all messages.
    pub fn other_delivery(&self) -> Delivery {
        if self.steering() > 0 { Delivery::FollowUp } else { Delivery::Steer }
    }
}

#[derive(Clone)]
pub struct Choice {
    pub model: Arc<Model>,
    pub level: String,
    /// Whether the model takes the place of the wanted one, which is not available.
    pub is_fallback: bool,
}

impl Choice {
    /// The model and its effort, unless there is only one.
    pub fn label(&self) -> String {
        let name = self.model.label();
        if self.model.config.effort.levels().len() > 1 { format!("{name} {}", self.level) } else { name.into() }
    }

    /// What the session has to record. A fallback is not recorded, so that the next start looks for the wanted model again.
    pub fn entry(&self, session: &Session) -> Option<Entry> {
        if self.is_fallback {
            return None;
        }
        let (model, level) = (self.model.name(), self.model.config.effort.chosen(&self.level));
        (session.last_model() != Some((&model, level))).then(|| Entry::Model { model, level: level.into() })
    }
}

pub struct Agent {
    pub id: String,
    pub shared: Arc<Shared>,
    pub background: Arc<Background>,
    pub subagents: Subagents,
    /// Commands of the user and recaps that run or have ended.
    by_user: Mutex<JoinSet<()>>,
    /// The recap that is being made.
    recap: Mutex<Option<Recap>>,
    pub role: Role,
    place: RwLock<Place>,
    /// Whether the user has deleted a note since the model last got the list. The model may have written it itself, so no list has it.
    has_deleted_note: AtomicBool,
    session: Mutex<Session>,
    choice: Mutex<Option<Choice>>,
    queue: Mutex<Queue>,
    wake: Notify,
    run: Mutex<Option<CancellationToken>>,
    /// The window reported by the server in an overflow error, when it is smaller than configured.
    window: AtomicU64,
    /// Whether the server has refused the conversation because of its length, until it is compacted.
    refused: AtomicBool,
    context_tokens: AtomicU64,
    /// What its requests have cost so far in dollars. That of the main agent has those of its subagents and side chats too.
    cost: Mutex<f64>,
    /// Tokens the model has generated since the session was opened, including an estimate for the current response.
    pub generated: AtomicU64,
    closed: AtomicBool,
    pub repeats: Mutex<Repeats>,
    pub claude: Arc<Worker>,
    codex: llm::codex::Worker,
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
    /// The notes as they were last read. They stay when memory is turned off, until the model hears of that, see `Agent::changed_memory`.
    memory: Option<Memory>,
    /// How many entries the session had when the system prompt was built.
    start: usize,
}

impl Place {
    fn new(cwd: &Path, system: System, session: &Session) -> Self {
        Self { cwd: cwd.into(), memory: system.memory.clone(), system, start: session.entries().len() }
    }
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
    pub fn new(shared: Arc<Shared>, mut session: Session, system: System, choice: Option<Choice>, role: Role) -> Arc<Self> {
        if let Some(entry) = choice.as_ref().and_then(|choice| choice.entry(&session)) {
            // Kept for resuming. Nothing is written before the first message, so this cannot fail for a new session.
            let _ = session.push(entry);
        }
        let background = Background::new(session.folder());
        // Those of its subagents are added when they are opened again, see `subagent::reopen`.
        let usages = if matches!(role, Role::Main) { session::usages_without_subagents(&session) } else { session.usages() };
        let is_subagent = matches!(role, Role::Subagent(_));
        let agent = Self {
            id: session.id.clone(),
            shared,
            background,
            subagents: Subagents::default(),
            by_user: Mutex::default(),
            recap: Mutex::default(),
            role,
            place: RwLock::new(Place::new(&session.cwd, system, &session)),
            has_deleted_note: AtomicBool::new(false),
            session: Mutex::new(session),
            choice: Mutex::new(choice),
            queue: Mutex::default(),
            wake: Notify::new(),
            run: Mutex::default(),
            window: AtomicU64::new(u64::MAX),
            refused: AtomicBool::new(false),
            context_tokens: AtomicU64::new(0),
            cost: Mutex::new(usages.iter().map(|(_, usage, _)| usage.cost).sum()),
            generated: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            repeats: Mutex::default(),
            claude: Arc::new(Worker::new(is_subagent)),
            codex: llm::codex::Worker::default(),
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

    /// The folder of the main agent, for a subagent.
    fn main_folder(&self) -> Option<PathBuf> {
        if let Role::Subagent(main) = &self.role { main.upgrade().map(|main| main.cwd()) } else { None }
    }

    /// The main agent, for a side chat about its conversation.
    pub fn asked_about(&self) -> Option<Arc<Agent>> {
        if let Role::Side(main) = &self.role { main.upgrade() } else { None }
    }

    /// The folder of a subagent that does not work in that of the main agent.
    pub fn other_folder(&self) -> Option<PathBuf> {
        let cwd = self.cwd();
        self.main_folder().filter(|main| *main != cwd).map(|_| cwd)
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
        self.record_dir(&old, cwd);
    }

    /// Stores that the working directory is another one now, and tells the model with the next message.
    fn record_dir(&self, old: &Path, cwd: &Path) {
        let mut session = self.session();
        // After going back, the next message comes with the folder.
        let needs_note = session.is_saved() && session.moved().is_none();
        let result = session.set_cwd(cwd);
        self.check_saved(&session, result);
        drop(session);
        if needs_note {
            self.note(Message::folder_changed(old, cwd));
        }
    }

    /// Builds the system prompt for a directory from what the files say now.
    pub fn enter(&self, cwd: &Path) {
        let system = prompt::system(&self.shared, cwd, self.main_folder().as_deref());
        let place = Place::new(cwd, system, &self.session());
        *self.place.write().unwrap() = place;
        self.update_context();
        self.emit(Event::Changed);
    }

    /// The skills that the system prompt names.
    pub fn named_skills(&self) -> Vec<String> {
        self.place.read().unwrap().system.skills.clone()
    }

    fn has_memory(&self) -> bool {
        matches!(self.role, Role::Main) && memory::is_on(&self.shared)
    }

    /// The notes that count now. None for a subagent and while memory is off.
    fn memory(&self) -> Option<Memory> {
        self.place.read().unwrap().memory.clone().filter(|_| self.has_memory())
    }

    /// Reads the notes again. The model knows what it has written itself, so this does not happen after each change of a file.
    fn update_memory(&self) {
        let memory = self.has_memory().then(|| Memory::read(&self.cwd()));
        self.place.write().unwrap().memory = memory;
    }

    /// Deletes a note for the user. Of a link, only the link itself.
    pub fn delete_note(&self, path: &Path) -> std::io::Result<()> {
        std::fs::remove_file(path).or_else(|error| if error.kind() == ErrorKind::NotFound { Ok(()) } else { Err(error) })?;
        self.has_deleted_note.store(true, Ordering::Relaxed);
        self.update_memory();
        Ok(())
    }

    pub fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap()
    }

    pub fn choice(&self) -> Option<Choice> {
        self.choice.lock().unwrap().clone()
    }

    pub fn provider_kind(&self) -> Option<Kind> {
        self.choice().map(|choice| choice.model.server.kind)
    }

    /// Whether some request of the session went to this kind of provider, also when another model is chosen now.
    pub fn has_used(&self, kind: Kind) -> bool {
        let config = self.shared.config();
        let matches_kind = |model: &str| {
            let provider = model.split_once('/').and_then(|(name, _)| config.providers.get(name));
            provider.is_some_and(|provider| provider.kind == kind)
        };
        self.session().entries().iter().any(|entry| matches!(entry, Entry::Usage { model, .. } if matches_kind(model)))
    }

    pub fn set_choice(&self, choice: Choice) {
        let entry = choice.entry(&self.session());
        let new = choice.model.clone();
        let old = self.choice.lock().unwrap().replace(choice);
        if !matches!(self.role, Role::Subagent(_)) {
            self.shared.asked.lock().unwrap().take();
        }
        // Another level leaves the limit of the server as it is.
        if old.is_none_or(|old| !Arc::ptr_eq(&old.model, &new)) {
            self.window.store(u64::MAX, Ordering::Relaxed);
            self.refused.store(false, Ordering::Relaxed);
        }
        if let Some(entry) = entry {
            self.push(entry);
        }
        self.emit(Event::Changed);
    }

    /// Continues with the model as the config describes it now. It may have been loaded again since the last run.
    /// A subagent of an earlier run of sai gets its model here when the servers had not listed it before.
    pub fn refresh_model(&self) {
        // The choice is not locked while this waits for the models, because others ask for a choice while they hold the models.
        let Some(old) = self.choice() else {
            let own = start::last_choice(&self.shared, &self.session());
            let mut choice = self.choice.lock().unwrap();
            *choice = choice.take().or(own);
            return;
        };
        if let Some(model) = self.shared.model_named(&old.model.name())
            && let Some(choice) = &mut *self.choice.lock().unwrap()
            && choice.model.name() == model.name()
        {
            choice.level = model.config.effort.nearest(&choice.level).unwrap_or("off").into();
            choice.model = model;
        }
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

    /// Whether the run was interrupted and has not ended yet.
    pub fn is_stopping(&self) -> bool {
        self.run.lock().unwrap().as_ref().is_some_and(CancellationToken::is_cancelled)
    }

    /// Tokens in use and the size of the context window.
    pub fn context(&self) -> (u64, u64) {
        (self.context_tokens.load(Ordering::Relaxed), self.window())
    }

    pub fn cost(&self) -> f64 {
        *self.cost.lock().unwrap()
    }

    fn window(&self) -> u64 {
        let configured = self.choice().map_or(0, |choice| choice.model.config.window());
        configured.min(self.window.load(Ordering::Relaxed))
    }

    /// Remembers the window that a server has named. From then on, it counts like one in the config.
    /// A side chat asks with the conversation of the main agent, so it counts for both.
    fn learn_window(&self, model: &str, window: u64) {
        for agent in [Some(self), self.asked_about().as_deref()].into_iter().flatten() {
            // Another model can check the calls.
            if agent.choice().is_some_and(|choice| choice.model.name() == model) {
                agent.window.store(window, Ordering::Relaxed);
            }
        }
    }

    /// The next compaction then makes the conversation smaller than it was, also when the server has not named its window.
    fn remember_refusal(&self) {
        self.refused.store(true, Ordering::Relaxed);
    }

    fn was_refused(&self) -> bool {
        self.refused.load(Ordering::Relaxed)
    }

    /// Continues after another entry, which can be in any branch. Results of background work wait for the user's next message.
    pub fn go_to(&self, after: usize) {
        self.queue().hold = true;
        self.push(Entry::Branch { after });
        // The other branch can have saved and deleted notes.
        self.update_memory();
        self.update_context();
    }

    /// What is no longer as it was at the point from which the user continued. Empty once something was said there.
    fn changes(&self) -> Vec<Message> {
        let (folder, has_work, may_have_ended, results) = {
            let session = self.session();
            let Some(after) = session.moved() else { return Vec::new() };
            let folder = session.entries()[..=after].iter().rev().find_map(|entry| match entry {
                Entry::Session { cwd, .. } | Entry::Cwd { cwd } => Some(cwd.clone()),
                _ => None,
            });
            // A side chat changes no files and starts no tasks.
            let later = if matches!(self.role, Role::Side(_)) { &[] } else { &session.entries()[after + 1..] };
            let has_work = later.iter().any(Entry::is_work);
            let may_have_ended = later.iter().any(|entry| entry.is_said() || matches!(entry, Entry::Closed))
                && session.visible().iter().any(|(_, entry)| entry.is_work());
            // Before the first message, nothing was said about the old folder.
            let folder = folder.filter(|folder| after > 0 && *folder != session.cwd);
            (folder, has_work, may_have_ended, session.missed_results(later))
        };

        let mut notes = Vec::new();
        if has_work {
            let text = "The user continued from an earlier point. Files that were changed after it stay as they are, so read them again.";
            notes.push(text.to_string());
        }
        let tasks = self.task_labels();
        if !tasks.is_empty() && (has_work || may_have_ended) {
            notes.push(format!("These background tasks still run:\n- {}", tasks.join("\n- ")));
        } else if may_have_ended {
            notes.push(NONE_RUNS.into());
        }
        if has_work || may_have_ended {
            notes.extend(self.paused_note());
        }
        let folder = folder.map(|folder| Message::folder_changed(&folder, &self.cwd()));
        let note = (!notes.is_empty()).then(|| Message::Note { text: notes.join("\n") });
        folder.into_iter().chain(note).chain(results).collect()
    }

    /// The servers with tools on demand, when the conversation and the system prompt name others.
    fn changed_servers(&self) -> Option<Message> {
        let servers = self.shared.mcp.on_demand();
        let told = self.last_told(|message| if let Message::Servers { servers } = message { Some(servers) } else { None });
        let known = told.unwrap_or_else(|| self.place.read().unwrap().system.servers.clone());
        (known != servers).then_some(Message::Servers { servers })
    }

    /// The skills that the model can use, when the conversation and the system prompt name others.
    fn changed_skills(&self) -> Option<Message> {
        let skills = self.shared.skills.lock().unwrap().get(&self.cwd())?.clone();
        let told = self.last_told(|message| if let Message::Skills { skills } = message { Some(skills) } else { None });
        let known = told.unwrap_or_else(|| self.named_skills());
        (known != skills).then_some(Message::Skills { skills })
    }

    /// The notes and whether memory is on, when the conversation and the system prompt say something else.
    fn changed_memory(&self) -> Option<Message> {
        if !matches!(self.role, Role::Main) {
            return None;
        }
        // Turned off and on again before the model hears of it, the notes are not read again and nothing is news.
        if self.memory().is_none() {
            self.update_memory();
        }
        let memory = self.memory();
        let has_deleted_note = self.has_deleted_note.swap(false, Ordering::Relaxed) && memory.is_some();
        let (named, start) = {
            let place = self.place.read().unwrap();
            (place.system.memory.clone(), place.start)
        };

        let session = self.session();
        let context = session.context();
        let told = || {
            context.iter().rev().filter_map(|(_, message)| match message.as_ref() {
                Message::Memory { memory, with_section } => Some((memory, *with_section)),
                _ => None,
            })
        };
        let is_here = |other: &Memory| memory.as_ref().is_some_and(|memory| memory.folder == other.folder);
        // "Off" has replaced each section before it.
        let mut since_off = told().map_while(|(memory, with_section)| Some((memory.as_ref()?, with_section)));
        let has_section = named.as_ref().is_some_and(is_here) || since_off.any(|(other, with_section)| with_section && is_here(other));
        let with_section = memory.is_some() && !has_section;

        // A summary can repeat an earlier message, and the model imitates calls that it made when the system prompt had the section.
        let is_reminder = |(index, entry): &(usize, &Entry)| match entry {
            Entry::Message { message: Message::Memory { .. } } => true,
            Entry::Message { message: Message::Assistant(answer) } => {
                memory.is_none() && *index < start && answer.tool_calls.iter().any(memory::names_folder)
            }
            _ => false,
        };
        let is_known = match told().next() {
            Some((told, _)) => *told == memory && !with_section,
            None => named.map(Memory::without_notes) == memory && !session.visible().iter().any(is_reminder),
        };
        (has_deleted_note || !is_known).then_some(Message::Memory { memory, with_section })
    }

    /// The last list of a kind that the model has got as a message. After compaction and on another branch, it may have none.
    fn last_told(&self, list: impl Fn(&Message) -> Option<&Vec<String>>) -> Option<Vec<String>> {
        self.session().context().iter().rev().find_map(|(_, message)| list(message).cloned())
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
        let mut session = self.session();
        let result = session.push(entry.clone());
        self.check_saved(&session, result);
        let index = session.entries().len() - 1;
        // The session is still locked, because the interface skips an entry that comes after a later one.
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

    pub fn submit(&self, content: Vec<Part>, delivery: Delivery) {
        {
            let mut queue = self.queue();
            // A follow-up has nothing to wait for then, and a later steering message must not overtake it.
            let starts_run = queue.messages.is_empty() && (!self.is_running() || self.is_stopping());
            let delivery = if starts_run { Delivery::Steer } else { delivery };
            let place = if delivery == Delivery::Steer { queue.steering() } else { queue.messages.len() };
            queue.messages.insert(place, Waiting { content, delivery });
            queue.hold = false;
        }
        self.wake.notify_one();
        self.emit(Event::Changed);
    }

    /// Makes follow-ups of all unsent messages when one of them steers, and steering messages otherwise.
    pub fn toggle_delivery(&self) -> bool {
        let mut queue = self.queue();
        if queue.messages.is_empty() {
            return false;
        }
        let delivery = queue.other_delivery();
        queue.set_delivery(delivery);
        true
    }

    /// Interrupts the run and sends all unsent messages.
    pub fn force_send(&self) -> bool {
        let mut queue = self.queue();
        queue.set_delivery(Delivery::Steer);
        if queue.messages.is_empty() || queue.force {
            return false;
        }
        queue.force = true;
        queue.hold = false;
        self.cancel();
        self.wake.notify_one();
        true
    }

    /// Takes the unsent messages back, for editing.
    pub fn take_queue(&self) -> VecDeque<Vec<Part>> {
        let mut queue = self.queue();
        queue.force = false;
        std::mem::take(&mut queue.messages).into_iter().map(|message| message.content).collect()
    }

    /// Stops the current run. Nothing starts again until the user sends something.
    /// Returns whether this also cancelled a compaction that was waiting.
    pub fn interrupt(&self) -> bool {
        let mut queue = self.queue();
        queue.hold = true;
        self.cancel();
        queue.compaction.take().is_some()
    }

    /// While the queue is locked, the agent takes no messages. So each one is either sent or still in the queue.
    fn cancel(&self) {
        if let Some(run) = &*self.run.lock().unwrap() {
            run.cancel();
        }
    }

    /// Compacts the conversation once nothing runs, and only once, however often the user asks until then.
    pub fn request_compaction(&self, focus: String) {
        self.queue().compaction = Some(focus);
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
        self.by_user.lock().unwrap().spawn(async move { agent.run_shell(command, id, cancel).await });
    }

    async fn run_shell(self: Arc<Self>, command: String, id: String, cancel: CancellationToken) {
        let started = Instant::now();
        let cwd = self.cwd();
        let context = self.tool_context(&id, cancel);
        let outcome = tools::shell(&command, &context).await;
        let failed = |error| ShellEnd { output: format!("{error:#}"), exit_code: Some(1), moved_to: None };
        let ShellEnd { output, exit_code, moved_to } = outcome.unwrap_or_else(failed);
        let duration_ms = millis(started.elapsed());
        self.emit(Event::ToolFinished(shell_result(&id, &output, exit_code, moved_to.as_deref(), duration_ms)));
        self.note(Message::Shell { id, command, cwd, output, exit_code, moved_to, duration_ms });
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
        self.stop_recap();
        self.wake.notify_one();
    }

    /// Runs the agent until it is closed. This is the only place where runs of the main agent start.
    pub async fn drive(self: Arc<Self>) {
        let mut background = self.background.subscribe();
        while !self.closed.load(Ordering::Relaxed) {
            self.push_notes();
            if let Some(focus) = self.take_compaction() {
                let cancel = self.begin();
                let result = match self.compact(Some(&focus), false, &cancel).await {
                    Ok(false) => Err("There is nothing to compact yet. The recent messages stay as they are.".into()),
                    result => result.map(drop),
                };
                let outcome = self.summary_outcome(result, &cancel);
                self.end();
                self.emit(Event::RunEnded { outcome });
            } else if self.has_work() {
                self.run().await;
            } else {
                // The order matters: a subagent leaves its result before it stops being active.
                if !self.subagents.has_active() && !self.has_work() {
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

    /// Ends all background tasks, pauses the subagents and records both, so that a resumed session does not wait for them.
    async fn stop_tasks(&self) {
        let lost = self.background_labels();
        let jobs = self.background.running_jobs();
        let had_active = self.subagents.has_active();
        self.subagents.close().await;
        self.background.shutdown().await;
        // Commands add their output after they have ended, and recaps what they have cost.
        let mut by_user = std::mem::take(&mut *self.by_user.lock().unwrap());
        while by_user.join_next().await.is_some() {}
        self.push_waiting();
        let mut notes = Vec::new();
        if !lost.is_empty() {
            notes.push(format!("These background tasks ended with it:\n- {}", lost.join("\n- ")));
            notes.extend(jobs.iter().filter_map(|job| Some(format!("{}: {}", job.id, job.view().error?))));
        }
        // The model knows of those that were paused before. It hears of them again only together with something else.
        if !lost.is_empty() || had_active {
            notes.extend(self.paused_note());
        }
        if !notes.is_empty() {
            let text = format!("The session was closed. {}", notes.join("\n"));
            self.push(Entry::Message { message: Message::Note { text } });
        }
        if self.session().may_have_tasks() {
            self.push(Entry::Closed);
        }
        self.stop_claude().await;
    }

    /// Ends Claude Code and stores what no request has counted, because the last answer had calls.
    async fn stop_claude(&self) {
        let cost = self.claude.stop().await;
        let model = self.session().entries().iter().rev().find_map(|entry| match entry {
            Entry::Message { message: Message::Assistant(answer) } if answer.place.is_some() => Some(answer.model.clone()),
            _ => None,
        });
        if let Some(model) = model.filter(|_| cost > 0.0) {
            self.count(model, Usage { cost, ..Usage::default() }, true);
        }
    }

    fn count(&self, model: String, usage: Usage, late: bool) {
        let main = match &self.role {
            Role::Main => None,
            Role::Subagent(main) | Role::Side(main) => main.upgrade(),
        };
        for agent in [Some(self), main.as_deref()].into_iter().flatten() {
            *agent.cost.lock().unwrap() += usage.cost;
        }
        self.push(Entry::Usage { model, usage, late });
    }

    /// One line for each background task and each subagent that is still running or waits for its turn.
    pub fn task_labels(&self) -> Vec<String> {
        let mut labels = self.background_labels();
        let subagents = self.subagents.list();
        let active = subagents.iter().filter(|child| child.progress().status.is_active());
        labels.extend(active.map(|child| format!("subagent {}: {}", child.id(), child.title)));
        labels
    }

    /// Names the paused subagents for the model, also those that were paused because the session was left. None without any.
    pub fn paused_note(&self) -> Option<String> {
        let subagents = self.subagents.list();
        let paused = subagents.iter().filter(|child| child.progress().status == subagent::Status::Paused);
        let labels: Vec<String> = paused.map(|child| format!("{}: {}", child.id(), child.title)).collect();
        let intro = "These subagents are paused:";
        (!labels.is_empty()).then(|| format!("{intro}\n- {}", labels.join("\n- ")))
    }

    fn background_labels(&self) -> Vec<String> {
        let mut labels: Vec<String> = Vec::new();
        for job in self.background.running_jobs() {
            let view = job.view();
            labels.push(format!("{} ({}): {}", job.id, format_duration(view.elapsed), job.label()));
        }
        for watcher in self.background.watchers() {
            labels.push(format!("{} ({}): {}", watcher.id, watcher.mode.name(), watcher.label()));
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

    /// The focus of a compaction that the user wants. A message that is to be sent now goes first.
    fn take_compaction(&self) -> Option<String> {
        let mut queue = self.queue();
        if queue.force { None } else { queue.compaction.take() }
    }

    /// What became of a compaction or a recap that the user has asked for. Shows an error.
    fn summary_outcome(&self, result: Result<(), String>, cancel: &CancellationToken) -> Outcome {
        match result {
            Ok(()) => Outcome::Done,
            Err(_) if cancel.is_cancelled() => Outcome::Interrupted,
            Err(error) => {
                self.emit(Event::Error(error.clone()));
                Outcome::Failed(error)
            }
        }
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
        self.emit(Event::RunStarted { started: Instant::now(), generated: self.generated.load(Ordering::Relaxed) });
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
        self.codex.stop();
        self.claude.stop_alone().await;
        let interrupted = matches!(outcome, Outcome::Interrupted | Outcome::Rejected);
        {
            let mut queue = self.queue();
            queue.hold |= match outcome {
                Outcome::Done | Outcome::Cut => false,
                // A message that was sent after the interruption starts the next run.
                Outcome::Interrupted => queue.messages.is_empty(),
                Outcome::Rejected | Outcome::Failed(_) => !queue.force,
            };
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
                && let Err(error) = self.compact(None, false, cancel).await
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
                self.push_all(self.changed_skills());
                self.push_all(self.changed_memory());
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

            let message = match self.request(&choice, recovered, cancel).await {
                // The window is full, so the response was cut before its own limit. It is shown but not sent again.
                Ok(message) if !recovered && message.stop == Stop::Length && self.fills_window(&message) => {
                    recovered = true;
                    moment = Moment::AfterTools;
                    let cut = Assistant { stop: Stop::Error, error: Some(WINDOW_FULL.into()), tool_calls: Vec::new(), ..message };
                    self.push(Entry::Message { message: Message::Assistant(cut) });
                    match self.make_room(None, cancel).await {
                        Ok(()) => continue,
                        Err(outcome) => return outcome,
                    }
                }
                Ok(message) => message,
                Err(Failure::Aborted(partial)) => return self.interrupted(*partial),
                Err(Failure::Overflow { mut message, .. }) => {
                    if recovered {
                        message.push_str("\nThe conversation does not fit even after compaction.");
                    }
                    recovered = true;
                    moment = Moment::AfterTools;
                    // The window can be much smaller than what was refused, so this goes on until only a summary is left.
                    match self.make_room(Some(message), cancel).await {
                        Ok(()) => continue,
                        Err(outcome) => return outcome,
                    }
                }
                Err(failure) => return self.fail(failure.message()),
            };
            recovered = false;
            self.push(Entry::Message { message: Message::Assistant(message.clone()) });
            // The interface shows it, and the calls can take long.
            self.update_context();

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
        // After a refusal, the new images go too when nothing else is left, or the session would be stuck.
        match (self.compact(None, refused.is_some(), cancel).await, refused) {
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
        let failed = cancel.run_until_cancelled(start::discover_models(&self.shared, || ())).await.ok_or("Interrupted.")?;
        // The user may have chosen one in the meantime.
        if let Some(choice) = self.choice() {
            return Ok(choice);
        }
        let found = match self.role {
            Role::Subagent(_) => start::choose_for_subagent(&self.shared, &self.session()),
            _ => start::choose(&self.shared, &self.session()),
        };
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

    /// Keeps what had arrived of an answer.
    fn interrupted(&self, partial: Assistant) -> Outcome {
        if !partial.text.is_empty() || partial.reasoning.is_some() {
            self.push(Entry::Message { message: Message::Assistant(partial) });
        }
        Outcome::Interrupted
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

        queue.force = false;
        let count = match queue.steering() {
            0 if moment != Moment::AfterTools => queue.messages.len().min(1),
            count => count,
        };
        inputs.extend(queue.messages.drain(..count).map(|message| Message::User { content: message.content }));
        queue.has_read |= !inputs.is_empty();
        drop(queue);

        // A watcher can lead to the same call in every run.
        if moment == Moment::Start || inputs.iter().any(|message| matches!(message, Message::User { .. } | Message::Task { .. })) {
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

    /// The same without the images since the last answer. None when there are none.
    fn conversation_without_images(&self, model: &Model) -> Option<Vec<Value>> {
        let system = self.system();
        let session = self.session();
        let mut context = session.context();
        let has_images = leave_out_new_images(&mut context) && model.config.images;
        has_images.then(|| to_wire(&system, context.iter().map(|(_, message)| message.as_ref()), model))
    }

    /// Asks the model for its next answer. When the server refuses the request, it is sent once more without the new images,
    /// because one that the server cannot read would make every later request fail too.
    async fn request(&self, choice: &Choice, compacted: bool, cancel: &CancellationToken) -> Result<Assistant, Failure> {
        tools::ready(self, cancel).await;
        let window = self.window();
        let mut reply = self.send(choice, self.conversation(&choice.model), cancel).await;
        if matches!(reply, Err(Failure::Overflow { .. })) {
            self.remember_refusal();
            // Nothing older than the prompt can make room, so the answer gets what the named window leaves.
            let has_only_prompt = || first_unseen(&self.session().context()) == 0;
            if choice.model.config.max_tokens.is_some() && self.window() < window && has_only_prompt() {
                let second = self.send(choice, self.conversation(&choice.model), cancel).await;
                // Another error or an answer that ended in the middle of its thoughts does not help.
                if matches!(second, Err(Failure::Aborted(_))) || second.as_ref().is_ok_and(|message| !message.is_empty()) {
                    reply = second;
                }
            }
        }
        let refused = match reply {
            Ok(message) => {
                self.refused.store(false, Ordering::Relaxed);
                return Ok(message);
            }
            Err(failure) => failure,
        };
        let is_too_long = matches!(refused, Failure::Overflow { .. });
        let may_be_images = match &refused {
            // Some servers answer 500 for an image that they cannot read. A busy one or a missing connection says nothing about it.
            Failure::Fatal { status, .. } => matches!(status, Some(Status::Unnamed | Status::Code(400 | 404 | 413 | 415 | 422 | 500))),
            Failure::Overflow { .. } => compacted || !self.can_compact(),
            Failure::Aborted(_) => false,
        };
        let without_images = || self.conversation_without_images(&choice.model);
        let Some(messages) = may_be_images.then(without_images).flatten() else { return Err(refused) };

        let mut reply = self.send(choice, messages, cancel).await;
        match &mut reply {
            Ok(message) => message.without_images = true,
            Err(Failure::Aborted(partial)) => partial.without_images = true,
            // A server that is only busy now says nothing about the length without the images.
            Err(Failure::Fatal { .. }) if is_too_long => return reply,
            // The images were not the reason.
            Err(_) => return Err(refused),
        }
        self.refused.store(false, Ordering::Relaxed);
        let warning = format!("The server refused the request with the new images, so the model did not get them.\n{}", refused.message());
        self.emit(Event::Warning(warning));
        reply
    }

    async fn send(&self, choice: &Choice, messages: Vec<Value>, cancel: &CancellationToken) -> Result<Assistant, Failure> {
        self.ask(choice, messages, &tools::definitions(self), self.update_context(), cancel).await
    }

    /// Asks for the next answer of a conversation, whose size in tokens is an estimate.
    async fn ask(
        &self,
        choice: &Choice,
        messages: Vec<Value>,
        tools: &[Value],
        prompt_tokens: u64,
        cancel: &CancellationToken,
    ) -> Result<Assistant, Failure> {
        let config = self.shared.config();
        let request = Request {
            model: &choice.model,
            level: &choice.level,
            messages,
            tools,
            response_format: None,
            allow_tools: true,
            prompt_tokens,
            window: self.window(),
            compaction: &config.compaction,
            cwd: self.cwd(),
            worker: Some(&self.claude),
            codex: Some(&self.codex),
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
        let plan = self.shared.limits(request.model.server.kind);
        let store = |delta: Delta| {
            match &delta {
                Delta::Usage(usage) => self.count(model.clone(), *usage, false),
                Delta::Limits(limits) => {
                    if let Some(plan) = plan {
                        plan.update(limits.clone());
                    }
                }
                Delta::Window(window) => self.learn_window(&model, *window),
                _ => {}
            }
            on(delta);
        };
        let reply = llm::complete(request, cancel, store).await;
        if let Err(Failure::Overflow { limit: Some(window), .. }) = &reply {
            self.learn_window(&model, *window);
        }
        reply
    }

    /// Sends a request and shows the response while it arrives. When it fails or is stopped,
    /// the text of the last attempt that brought some is kept.
    pub async fn stream(&self, request: Request<'_>, cancel: &CancellationToken) -> Result<Assistant, Failure> {
        let before = self.generated.load(Ordering::Relaxed);
        let mut bytes = 0;
        let mut counted = 0;
        let mut drafts: Vec<usize> = Vec::new();
        let model = request.model.name();
        let mut attempts = vec![Assistant::default()];
        let mut result = self
            .complete(request, cancel, |delta| {
                let arrived = attempts.last_mut().expect("there is always one");
                match delta {
                    Delta::Text(text) => {
                        bytes += text.len();
                        arrived.text.push_str(text);
                        self.emit(Event::Text(text.into()));
                    }
                    Delta::Reasoning(text) => {
                        bytes += text.len();
                        // It is never sent again, so the name of its field does not matter.
                        let empty = || Reasoning { field: String::new(), text: String::new() };
                        arrived.reasoning.get_or_insert_with(empty).text.push_str(text);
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
                        attempts.push(Assistant::default());
                        self.emit(Event::Retry { attempt, delay, error: error.into() });
                    }
                    Delta::Retract => {
                        bytes = 0;
                        drafts.clear();
                        attempts.clear();
                        attempts.push(Assistant::default());
                        self.emit(Event::Retract);
                    }
                    Delta::Warning(text) => self.emit(Event::Warning(text.into())),
                    // Of all responses of the answer, while the usage of the message is that of the last one.
                    Delta::Usage(usage) => counted = usage.output,
                    Delta::Window(_) | Delta::Limits(_) => {}
                }
                self.generated.store(before + tokens(bytes), Ordering::Relaxed);
            })
            .await;
        if result.is_ok() && counted > 0 {
            self.generated.store(before + counted, Ordering::Relaxed);
        }

        // The last one of those with the most.
        let arrived = attempts.into_iter().max_by_key(|attempt| (!attempt.is_empty(), attempt.reasoning.is_some())).unwrap_or_default();
        match &mut result {
            Err(Failure::Aborted(partial)) if partial.is_empty() => (partial.text, partial.reasoning) = (arrived.text, arrived.reasoning),
            Err(failure @ (Failure::Fatal { .. } | Failure::Overflow { .. })) if !arrived.is_empty() || arrived.reasoning.is_some() => {
                let error = matches!(failure, Failure::Overflow { .. }).then(|| WINDOW_FULL.into());
                self.push(Entry::Message { message: Message::Assistant(Assistant { model, stop: Stop::Error, error, ..arrived }) });
            }
            _ => {}
        }
        result
    }

    /// Gives a call a new ID when an earlier one has the same, because some servers count from zero in every response.
    /// In a side chat, each one gets it, because the main agent can use the same ID later. Claude Code needs its own IDs back.
    fn make_ids_unique(&self, message: &mut Assistant) {
        let is_side = matches!(self.role, Role::Side(_)) && self.provider_kind() != Some(Kind::ClaudeCode);
        let session = self.session();
        let mut used: HashSet<&str> = HashSet::new();
        for entry in session.entries() {
            if let Entry::Message { message: Message::Assistant(message) } = entry {
                used.extend(message.tool_calls.iter().map(|call| call.id.as_str()));
            }
        }
        let mut fresh: HashSet<String> = HashSet::new();
        for call in &mut message.tool_calls {
            if is_side || used.contains(call.id.as_str()) || !fresh.insert(call.id.clone()) {
                // Mistral accepts only nine letters and digits.
                call.id = format!("c{}", new_id());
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
            (measured, estimate(&context[from..]))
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
        let queued: u64 = self.queue().messages.iter().map(|message| Message::User { content: message.content.clone() }.estimate()).sum();
        self.update_context() + queued > window - settings.reserve(window)
    }

    /// Whether the model has given a whole answer. Before that, the tokens in use are only an estimate.
    pub fn has_answered(&self) -> bool {
        let is_answer = |entry: &Entry| match entry {
            Entry::Message { message: Message::Assistant(message) } => !matches!(message.stop, Stop::Aborted | Stop::Error),
            _ => false,
        };
        self.session().entries().iter().any(is_answer)
    }

    /// Without this check, a window that is too small for the prompt would be compacted before every request.
    fn answered_since_compaction(&self) -> bool {
        let session = self.session();
        let is_either = |entry: &Entry| matches!(entry, Entry::Compaction { .. } | Entry::Message { message: Message::Assistant(_) });
        let newest = session.visible().into_iter().rfind(|(_, entry)| is_either(entry));
        !matches!(newest, Some((_, Entry::Compaction { .. })))
    }

    /// The last text of the model since an entry, for subagents that did not finish.
    pub fn last_answer(&self, from: usize) -> Option<String> {
        self.responses(from).into_iter().find(|text| !text.is_empty())
    }

    /// The text of the last response since an entry. None when that response has only reasoning or calls.
    pub fn final_answer(&self, from: usize) -> Option<String> {
        self.responses(from).into_iter().next().filter(|text| !text.is_empty())
    }

    /// The texts that the agent has ended its work with since an entry. There are several when it got another message meanwhile.
    pub fn answers(&self, from: usize) -> Vec<String> {
        let session = self.session();
        let text = |(index, entry): (usize, &Entry)| match entry {
            Entry::Message { message: Message::Assistant(message) } if index >= from && message.tool_calls.is_empty() => {
                let is_whole = matches!(message.stop, Stop::End | Stop::Length);
                Some(message.text.trim().to_string()).filter(|text| is_whole && !text.is_empty())
            }
            _ => None,
        };
        session.visible().into_iter().filter_map(text).collect()
    }

    /// The texts of the responses since an entry, the latest first.
    fn responses(&self, from: usize) -> Vec<String> {
        let session = self.session();
        let text = |(_, entry): (usize, &Entry)| match entry {
            Entry::Message { message: Message::Assistant(message) } => Some(message.text.trim().to_string()),
            _ => None,
        };
        session.visible().into_iter().rev().take_while(|(index, _)| *index >= from).filter_map(text).collect()
    }
}

/// The tokens of messages with their entries, see `Session::context`.
fn estimate(messages: &[(usize, Cow<Message>)]) -> u64 {
    messages.iter().map(|(_, message)| message.estimate()).sum()
}

#[cfg(test)]
impl Shared {
    /// Without a config and servers, and without the notes of whoever runs the tests.
    pub fn in_memory() -> Arc<Self> {
        let state = RwLock::new(State { memory_off: true, ..State::default() });
        Arc::new(Self { interactive: true, state, ..Self::default() })
    }
}

#[cfg(test)]
impl Agent {
    /// One without a model, and the folder of its session.
    fn in_folder(name: &str, system: System) -> (Arc<Self>, PathBuf) {
        let folder = std::env::temp_dir().join(format!("sai-test-{}-{name}", std::process::id()));
        // The session of a subagent, because it can be in any folder.
        let session = Session::child(&std::env::temp_dir(), &folder, "Test");
        (Self::new(Shared::in_memory(), session, system, None, Role::Main), folder)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::config::{ModelConfig, Provider};
    use crate::llm::message::ToolCall;
    use crate::process::background::{CommandSpec, WatchMode};

    fn agent(name: &str, system: System) -> (Arc<Agent>, Events, PathBuf) {
        let (agent, folder) = Agent::in_folder(name, system);
        let events = agent.shared.events.clone();
        (agent, events, folder)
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

    #[tokio::test]
    async fn the_model_knows_what_became_of_a_command_of_the_user() {
        let (agent, events, folder) = agent("shell", System::default());
        let told = async || {
            let mut commands = std::mem::take(&mut *agent.by_user.lock().unwrap());
            commands.join_next().await.unwrap().unwrap();
            agent.queue().notes.pop().unwrap().user_text().unwrap()
        };
        agent.shell("echo part; sleep 300".into(), "a".into(), CancellationToken::new());
        while !matches!(events.recv().await, (_, Event::ToolProgress { .. })) {}
        agent.background.move_latest(None);
        let moved = r#"{"command":"echo part; sleep 300","moved_to_background_as":"process-1","output_so_far":"part"}"#;
        assert!(told().await.ends_with(moved));
        agent.shell("sleep 300 &".into(), "b".into(), CancellationToken::new());
        assert!(told().await.contains("were stopped when it ended."));

        agent.background.shutdown().await;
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
        agent.push(Entry::Compaction { summary: "Hello.".into(), first_kept, tokens_freed: 9 });
        assert_eq!([tell(), tell()], [true, false]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn changed_skills_are_told_once_and_only_when_they_differ_from_what_the_model_knows() {
        let [review, deploy] = ["review", "deploy"].map(String::from);
        let both = vec![deploy.clone(), review.clone()];
        let (agent, _, folder) = agent("skills", System { skills: both.clone(), ..System::default() });
        let tell = |skills: &[String]| {
            agent.shared.skills.lock().unwrap().insert(agent.cwd(), skills.to_vec());
            let news = agent.changed_skills();
            let is_new = news.is_some();
            agent.push_all(news);
            is_new
        };
        // No folder was read again.
        assert!(agent.changed_skills().is_none());
        agent.push_all([Message::User { content: vec![Part::text("Hello.")] }]);
        let one = [review];
        assert_eq!([tell(&both), tell(&one), tell(&one), tell(&[]), tell(&both), tell(&both)], [false, true, false, true, true, false]);
        // The branch without the messages has only the system prompt, and so has the conversation after compaction.
        agent.go_to(1);
        assert_eq!([tell(&both), tell(&one), tell(&one)], [false, true, false]);
        let first_kept = agent.session().entries().len();
        agent.push(Entry::Compaction { summary: "Hello.".into(), first_kept, tokens_freed: 9 });
        assert_eq!([tell(&one), tell(&one)], [true, false]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn only_the_main_agent_hears_that_memory_is_off() {
        let path = crate::config::sai_dir().join("memory/a/b.md");
        let arguments = serde_json::json!({ "path": path }).to_string();
        let call = ToolCall { id: "a".into(), name: "read".into(), arguments, extra_content: None, refusal: None };
        let answer = Message::Assistant(Assistant { tool_calls: vec![call], ..Assistant::default() });
        let shared = Shared::in_memory();
        let agent = |role| {
            let session = Session::of([Entry::Message { message: answer.clone() }]);
            Agent::new(shared.clone(), session, System::default(), None, role)
        };
        let main = agent(Role::Main);
        let subagent = agent(Role::Subagent(Arc::downgrade(&main)));
        assert_eq!([&main, &subagent].map(|agent| agent.changed_memory().is_some()), [true, false]);
    }

    #[test]
    fn a_folder_that_is_missing_for_a_moment_keeps_its_skills() {
        let root = std::env::temp_dir().join(format!("sai-test-{}-missing", std::process::id()));
        let (folder, away) = (root.join("tree"), root.join("away"));
        let skill = folder.join(".sai/skills/near");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "---\ndescription: Looks near.\n---\n").unwrap();
        let shared = Shared::in_memory();
        shared.read_skills(&folder);
        let has_skill = || {
            shared.update_skills();
            shared.skills.lock().unwrap()[&folder].iter().any(|skill| skill.starts_with("near ("))
        };
        std::fs::rename(&folder, &away).unwrap();
        let while_missing = has_skill();
        std::fs::rename(&away, &folder).unwrap();
        std::fs::remove_dir_all(&skill).unwrap();
        let after_removal = has_skill();
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!((while_missing, after_removal), (true, false));
    }

    /// A command that the user ran.
    fn shell(output: &str) -> Message {
        let (id, command) = ("a".into(), "b".into());
        Message::Shell { id, command, cwd: "/".into(), output: output.into(), exit_code: Some(0), moved_to: None, duration_ms: 1 }
    }

    #[tokio::test]
    async fn a_branch_with_background_work_hears_whether_its_tasks_still_run() {
        let said = |message| Entry::Message { message };
        let moved = said(shell("Moved to the background as process-1."));
        let stopped = said(Message::Note { text: "The user stopped the background task process-1: b".into() });
        let back = Entry::Branch { after: 1 };
        let agent = |entries: &[&Entry]| {
            let session = Session::of(entries.iter().map(|entry| (*entry).clone()));
            Agent::new(Shared::in_memory(), session, System::default(), None, Role::Main)
        };
        let told = |entries: &[&Entry]| agent(entries).changes().iter().filter_map(Message::untagged_text).collect::<String>();

        assert_eq!(told(&[&moved, &stopped, &back]), NONE_RUNS);
        // The session was left before or after going back.
        assert_eq!(told(&[&moved, &Entry::Closed, &back]), NONE_RUNS);
        assert_eq!(told(&[&moved, &back, &Entry::Closed]), NONE_RUNS);
        // This branch has done no work.
        assert_eq!(told(&[&stopped, &stopped, &Entry::Closed, &back]), "");

        let agent = agent(&[&moved, &stopped, &back]);
        let spec = CommandSpec { command: "true".into(), cwd: "/".into(), label: None, instruction: None, timeout: None, by_user: true };
        agent.background.watch(WatchMode::Interval, Duration::from_secs(600), spec);
        let told = agent.changes().iter().filter_map(Message::untagged_text).collect::<String>();
        assert!(told.starts_with("These background tasks still run:\n- watch-1"), "{told}");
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
            agent.set_choice(Choice { model: agent.shared.find_model(name).unwrap(), level: level.into(), is_fallback: false });
            agent.context().1
        };
        assert_eq!(window_with("p/m", "low"), 9);
        agent.window.store(5, Ordering::Relaxed);
        assert_eq!((window_with("p/m", "high"), window_with("p/n", "high")), (5, 9));
    }

    #[test]
    fn a_choice_can_be_read_while_a_run_waits_for_the_models() {
        let (agent, ..) = agent("models", System::default());
        let config = |window: u64| {
            let models = format!("[{{ id = \"m\", context_window = {window} }}]");
            toml::from_str(&format!("[providers.p]\nbase_url = \"http://a\"\nmodels = {models}")).unwrap()
        };
        agent.shared.set_config(config(5));
        let model = agent.shared.find_model("p/m").unwrap();
        agent.set_choice(Choice { model, level: String::new(), is_fallback: false });
        agent.shared.set_config(config(9));

        std::thread::scope(|scope| {
            let models = agent.shared.models.write().unwrap();
            scope.spawn(|| agent.refresh_model());
            std::thread::sleep(Duration::from_millis(50));
            let is_free = agent.choice.try_lock().is_ok();
            drop(models);
            assert!(is_free);
        });
        assert_eq!(agent.context().1, 9);
    }

    #[tokio::test]
    async fn only_what_the_user_sends_after_an_interruption_starts_the_next_run() {
        let (agent, events, folder) = agent("interrupted", System::default());
        // It never answers, so the run goes on until it is interrupted.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let provider = Provider { base_url: format!("http://{}/v1", server.local_addr().unwrap()), ..Provider::default() };
        let model = Arc::new(Model::new("p", &provider, ModelConfig::named("m")));
        agent.set_choice(Choice { model, level: String::new(), is_fallback: false });

        let send = |text: &str| agent.submit(vec![Part::text(text)], Delivery::Steer);
        let sent = async || while !matches!(events.recv().await, (_, Event::Entry(_, Entry::Message { .. }))) {};
        send("Build it.");
        let correct = async {
            sent().await;
            agent.interrupt();
            send("Test it instead.");
        };
        assert_eq!(tokio::join!(agent.run(), correct).0, Outcome::Interrupted);
        assert!(agent.has_work());

        let take_back = async {
            sent().await;
            send("Then ship it.");
            agent.force_send();
            agent.take_queue();
        };
        assert_eq!(tokio::join!(agent.run(), take_back).0, Outcome::Interrupted);
        assert!(agent.queue().hold);
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// An agent that works while these messages wait, all of them follow-ups except for those that start with "Now".
    fn waiting(name: &str, texts: &[&str]) -> Arc<Agent> {
        let (agent, ..) = agent(name, System::default());
        agent.begin();
        write(&agent, texts);
        agent
    }

    fn write(agent: &Agent, texts: &[&str]) {
        for text in texts {
            let delivery = if text.starts_with("Now") { Delivery::Steer } else { Delivery::FollowUp };
            agent.submit(vec![Part::text(*text)], delivery);
        }
    }

    /// What the agent gets at a moment.
    fn taken(agent: &Agent, moment: Moment) -> Vec<String> {
        let inputs = agent.take_inputs(moment, &CancellationToken::new());
        inputs.iter().filter_map(Message::user_text).map(|text| text.to_string()).collect()
    }

    #[test]
    fn steering_messages_go_together_and_before_each_follow_up() {
        let agent = waiting("mixed", &["One.", "Now a.", "Two.", "Now b."]);
        assert_eq!(taken(&agent, Moment::AfterTools), ["Now a.", "Now b."]);
        assert!(taken(&agent, Moment::AfterTools).is_empty());
        write(&agent, &["Now c."]);
        assert_eq!([(); 3].map(|()| taken(&agent, Moment::AtStop)), [["Now c."], ["One."], ["Two."]]);
    }

    #[test]
    fn a_follow_up_that_starts_a_run_is_not_overtaken() {
        let agent = waiting("first", &[]);
        // First, the interrupted run has not ended yet.
        agent.interrupt();
        for _ in 0..2 {
            write(&agent, &["One.", "Two.", "Now a."]);
            assert!(agent.has_work());
            assert_eq!(taken(&agent, Moment::Start), ["One.", "Now a."]);
            assert_eq!(taken(&agent, Moment::AtStop), ["Two."]);
            agent.end();
        }
    }

    #[test]
    fn all_waiting_messages_become_follow_ups_when_one_of_them_steers() {
        let agent = waiting("switched", &["One.", "Now a."]);
        agent.toggle_delivery();
        assert!(taken(&agent, Moment::AfterTools).is_empty());
        agent.toggle_delivery();
        // The next one has a delivery of its own.
        write(&agent, &["Two."]);
        assert_eq!(taken(&agent, Moment::AfterTools), ["Now a.", "One."]);
        assert_eq!(taken(&agent, Moment::AtStop), ["Two."]);
        assert!(!agent.toggle_delivery());
    }

    #[test]
    fn messages_that_are_sent_now_go_together_and_stay_apart() {
        let agent = waiting("forced", &["One.", "Now a.", "Two."]);
        assert!(agent.force_send());
        write(&agent, &["Three.", "Four."]);
        assert_eq!(taken(&agent, Moment::Start), ["Now a.", "One.", "Two."]);

        // The run has not ended yet, and the user wants to send another one with them.
        agent.force_send();
        write(&agent, &["Five."]);
        agent.force_send();
        assert_eq!(taken(&agent, Moment::Start), ["Three.", "Four.", "Five."]);
    }

    #[tokio::test]
    async fn after_going_back_a_result_waits_for_the_user() {
        let (agent, _, folder) = agent("back", System::default());
        agent.push_all([Message::User { content: vec![Part::text("Hello.")] }]);
        let mut changes = agent.background.subscribe();
        let cwd = std::env::temp_dir();
        let nap = CommandSpec { command: "true".into(), cwd, label: None, instruction: None, timeout: None, by_user: false };
        agent.background.start(nap, None).unwrap();
        agent.go_to(0);
        while !agent.background.has_updates() {
            changes.changed().await.unwrap();
        }
        assert!(!agent.has_work());
        agent.submit(vec![Part::text("Hi.")], Delivery::Steer);
        assert!(agent.has_work());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn another_folder_is_news_only_after_something_was_said() {
        let (agent, _, folder) = agent("folder", System::default());
        agent.push_all([Message::User { content: vec![Part::text("Hello.")] }]);
        agent.change_dir(Path::new("/"));
        let told = |after| {
            agent.go_to(after);
            agent.changes().iter().filter_map(Message::untagged_text).collect::<String>()
        };
        assert_eq!(told(0), "");
        assert!(told(1).starts_with("The working directory changed from "));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_message_that_is_sent_now_goes_before_a_compaction() {
        let agent = waiting("before-compaction", &["Now a."]);
        agent.request_compaction(String::new());
        agent.force_send();
        assert_eq!(agent.take_compaction(), None);
        assert_eq!(taken(&agent, Moment::Start), ["Now a."]);
        assert_eq!(agent.take_compaction(), Some(String::new()));
    }

    #[tokio::test]
    async fn a_compaction_that_fails_does_not_end_as_done() {
        let (agent, events, _) = agent("no-summary", System::default());
        let driver = tokio::spawn(agent.clone().drive());
        agent.request_compaction(String::new());
        let outcome = loop {
            if let (_, Event::RunEnded { outcome }) = events.recv().await {
                break outcome;
            }
        };
        agent.close();
        driver.await.unwrap();
        assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
    }

    #[tokio::test]
    async fn a_run_that_was_stopped_before_it_sent_anything_leaves_no_message() {
        let (agent, ..) = agent("stopped", System { servers: vec!["notes".into()], ..System::default() });
        agent.queue().hold = true;
        assert_eq!(agent.run().await, Outcome::Interrupted);
        assert!(agent.session().context().is_empty());
    }
}
