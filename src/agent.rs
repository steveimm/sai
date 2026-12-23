use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, Weak};
use std::time::{Duration, Instant};

use chrono::Local;
use futures_util::future::join_all;
use serde_json::{Map, Value};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

use crate::background::Background;
use crate::config::{Config, Model, State};
use crate::llm::{self, Delta, Failure, Request};
use crate::mcp::Mcp;
use crate::message::{Assistant, Message, Part, Stop, ToolCall, ToolResult, ToolStatus, millis, to_wire};
use crate::permissions::{self, Decision};
use crate::prompt;
use crate::session::{Entry, Session};
use crate::subagent::Subagents;
use crate::text::{format_duration, head_str, new_id, tokens};
use crate::tools;
use crate::tui::diff::DiffLine;
use crate::web::Web;

/// What all agents of a running sai share.
pub struct Shared {
    pub config: Config,
    pub state: RwLock<State>,
    pub models: RwLock<Vec<Arc<Model>>>,
    /// Models whose server does not support `response_format`.
    pub without_schema: Mutex<HashSet<String>>,
    pub mcp: Arc<Mcp>,
    pub web: Web,
    pub events: UnboundedSender<(String, Event)>,
    /// False in print mode, where nobody can answer an approval.
    pub interactive: bool,
}

impl Shared {
    pub fn find_model(&self, name: &str) -> Option<Arc<Model>> {
        self.models.read().unwrap().iter().find(|model| model.name() == name).cloned()
    }
}

pub enum Event {
    RunStarted,
    RunEnded {
        outcome: Outcome,
    },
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
    Compacting(bool),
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

/// User messages that the agent has not received yet, and what may start the next run.
#[derive(Default)]
pub struct Queue {
    pub messages: VecDeque<Vec<Part>>,
    pub delivery: Delivery,
    /// Send everything as one message as soon as the interrupted run ends.
    force: bool,
    /// After an interruption, everything waits for the user's next message.
    pub hold: bool,
    compact: Option<String>,
    /// Messages for the model that do not start a run.
    notes: Vec<Message>,
}

#[derive(Clone)]
pub struct Choice {
    pub model: Arc<Model>,
    pub level: String,
}

pub struct Agent {
    pub id: String,
    pub shared: Arc<Shared>,
    pub background: Arc<Background>,
    pub subagents: Subagents,
    /// Set for subagents.
    pub parent: Option<Weak<Agent>>,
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
    repeats: Mutex<Repeats>,
}

/// The working directory and the system prompt that was built for it.
struct Place {
    cwd: PathBuf,
    system: String,
}

/// When a batch of queued messages is taken.
#[derive(Clone, Copy, PartialEq)]
enum Moment {
    Start,
    /// The model also continues without a new message.
    AfterTools,
    AtStop,
}

impl Agent {
    pub fn new(shared: Arc<Shared>, session: Session, system: String, choice: Option<Choice>, parent: Option<Weak<Agent>>) -> Arc<Self> {
        let background = Background::new(session.folder());
        let agent = Self {
            id: session.id.clone(),
            shared,
            background,
            subagents: Subagents::default(),
            parent,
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
        let system = self.place.read().unwrap().system.clone();
        let model = self.choice().map_or_else(String::new, |choice| format!("\nModel: {}", choice.model.config.id));
        system + &model
    }

    /// Continues the session in another directory. Subagents and background tasks stay where they are.
    pub fn change_dir(&self, cwd: &Path) {
        let old = std::mem::replace(
            &mut *self.place.write().unwrap(),
            Place { cwd: cwd.into(), system: prompt::system(&self.shared.config, cwd, false) },
        );
        let (saved, result) = {
            let mut session = self.session();
            (session.is_saved(), session.set_cwd(cwd))
        };
        if let Err(error) = result {
            self.emit(Event::Warning(format!("The session is not being saved: {error:#}")));
        }
        if saved {
            let text = format!(
                "The working directory changed from {} to {}. Earlier relative paths refer to the old one.",
                old.cwd.display(),
                cwd.display()
            );
            self.note(Message::Note { text });
        }
        self.emit(Event::Changed);
    }

    pub fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap()
    }

    pub fn choice(&self) -> Option<Choice> {
        self.choice.lock().unwrap().clone()
    }

    pub fn set_choice(&self, choice: Choice) {
        let entry = Entry::Model { model: choice.model.name(), level: choice.level.clone() };
        *self.choice.lock().unwrap() = Some(choice);
        self.window.store(u64::MAX, Ordering::Relaxed);
        self.push(entry);
        self.emit(Event::Changed);
    }

    pub fn emit(&self, event: Event) {
        let _ = self.shared.events.send((self.id.clone(), event));
    }

    pub fn is_running(&self) -> bool {
        self.run.lock().unwrap().is_some()
    }

    /// Tokens in use and the size of the context window.
    pub fn context(&self) -> (u64, u64) {
        (self.context_tokens.load(Ordering::Relaxed), self.window())
    }

    fn window(&self) -> u64 {
        let configured = self.choice().map_or(0, |choice| choice.model.config.context_window);
        configured.min(self.window.load(Ordering::Relaxed))
    }

    /// Stores an entry and shows it.
    pub fn push(&self, entry: Entry) -> usize {
        let index = {
            let mut session = self.session();
            match session.push(entry.clone()) {
                Ok(index) => index,
                Err(error) => {
                    self.emit(Event::Warning(format!("The session is not being saved: {error:#}")));
                    session.entries().len() - 1
                }
            }
        };
        self.emit(Event::Entry(index, entry));
        index
    }

    // Called by the UI.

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
        queue.compact = None;
        self.cancel();
    }

    fn cancel(&self) {
        if let Some(run) = &*self.run.lock().unwrap() {
            run.cancel();
        }
    }

    pub fn request_compaction(&self, focus: String) {
        self.queue().compact = Some(focus);
        self.wake.notify_one();
    }

    /// Adds a message to the conversation without starting a run.
    pub fn note(&self, message: Message) {
        self.queue().notes.push(message);
        self.wake.notify_one();
    }

    /// Runs a command for the user and adds its output to the conversation.
    pub async fn shell(self: Arc<Self>, command: String, id: String, cancel: CancellationToken) {
        let started = Instant::now();
        let cwd = self.cwd();
        let context = self.tool_context(&id, cancel);
        let outcome = tools::shell(&command, &context).await;
        let (output, exit_code) = outcome.unwrap_or_else(|error| (format!("{error:#}"), Some(1)));
        self.note(Message::Shell { command, cwd, output, exit_code, duration_ms: millis(started.elapsed()) });
    }

    fn tool_context(self: &Arc<Self>, id: &str, cancel: CancellationToken) -> tools::Context {
        let (agent, id) = (self.clone(), id.to_string());
        let on_progress = Box::new(move |output| agent.emit(Event::ToolProgress { id: id.clone(), output }));
        tools::Context { agent: self.clone(), cwd: self.cwd(), cancel, on_progress }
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
            self.push_all(std::mem::take(&mut self.queue().notes));
            if let Some(focus) = self.take_compaction() {
                let cancel = self.begin();
                match self.compact(Some(&focus), &cancel).await {
                    Ok(true) => {}
                    Ok(false) => self.emit(Event::Warning("There is nothing to compact yet.".into())),
                    Err(_) if cancel.is_cancelled() => {}
                    Err(error) => self.emit(Event::Warning(error)),
                }
                self.end();
                self.emit(Event::RunEnded { outcome: Outcome::Done });
            } else if self.has_work() {
                self.run().await;
            } else {
                tokio::select! {
                    _ = self.wake.notified() => {}
                    _ = background.changed() => {}
                }
            }
        }
        self.stop_tasks().await;
    }

    /// Ends all background work and records it, so that a resumed session does not wait for it.
    async fn stop_tasks(&self) {
        let lost = self.task_labels();
        self.subagents.close().await;
        self.background.shutdown().await;
        // Notices come in batches.
        while self.background.has_updates() || self.subagents.has_results() {
            self.push_all(self.take_notices());
        }
        if !lost.is_empty() {
            let text = format!("sai was closed. These background tasks ended with it:\n- {}", lost.join("\n- "));
            self.push(Entry::Message { message: Message::Note { text } });
        }
    }

    /// One line for each background task and subagent that is still running.
    pub fn task_labels(&self) -> Vec<String> {
        let mut labels: Vec<String> = Vec::new();
        for job in self.background.running_jobs().iter().filter(|job| job.view().background) {
            let view = job.view();
            labels.push(format!("process {} ({}): {}", job.id, format_duration(view.elapsed), job.label()));
        }
        for watcher in self.background.watchers() {
            labels.push(format!("watcher {} ({}): {}", watcher.id, watcher.mode.name(), watcher.label()));
        }
        for child in self.subagents.active() {
            labels.push(format!("subagent {}: {}", child.id(), child.title));
        }
        labels
    }

    fn push_all(&self, messages: Vec<Message>) {
        for message in messages {
            self.push(Entry::Message { message });
        }
    }

    fn take_compaction(&self) -> Option<String> {
        self.queue().compact.take()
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
        let interrupted = matches!(outcome, Outcome::Interrupted | Outcome::Rejected);
        if !matches!(outcome, Outcome::Done | Outcome::Cut) {
            let mut queue = self.queue();
            queue.hold |= !queue.force;
        }
        let was_sent = self.session().entries()[start..].iter().any(|entry| matches!(entry, Entry::Message { .. }));
        self.push(Entry::Timing { duration_ms: millis(started.elapsed()), finished: Local::now(), interrupted });
        if outcome == Outcome::Interrupted && was_sent {
            self.push(Entry::Message { message: Message::Note { text: INTERRUPTION.into() } });
        }
        self.end();
        self.emit(Event::RunEnded { outcome: outcome.clone() });
        outcome
    }

    async fn steps(self: &Arc<Self>, cancel: &CancellationToken) -> Outcome {
        let Some(mut choice) = self.choice() else {
            self.push_all(self.take_inputs(Moment::Start, cancel));
            return self.fail("No model is selected. Choose one with /model.".into());
        };
        let mut moment = Moment::Start;
        let mut recovered = false;
        let mut ended = Outcome::Done;
        let mut cut_calls = 0;
        loop {
            // Queued messages stay in the queue while compaction runs, so the user can still take them back.
            if self.needs_compaction()
                && let Err(error) = self.compact(None, cancel).await
                && !cancel.is_cancelled()
            {
                self.emit(Event::Warning(error));
            }
            let inputs = self.take_inputs(moment, cancel);
            let is_new = inputs.iter().any(|input| !matches!(input, Message::Note { .. } | Message::Shell { .. }));
            self.push_all(inputs);
            if cancel.is_cancelled() {
                return Outcome::Interrupted;
            }
            // The user took the message back while the conversation was compacted.
            if moment != Moment::AfterTools && !is_new {
                return ended;
            }
            choice = self.choice().unwrap_or(choice);

            let message = match self.request(&choice, cancel).await {
                // The window is full, so the response was cut before its own limit. It is shown but not sent again.
                Ok(message) if !recovered && message.stop == Stop::Length && self.fills_window(&message) => {
                    recovered = true;
                    moment = Moment::AfterTools;
                    let error = Some("The context window was full before this response was complete.".into());
                    let cut = Assistant { stop: Stop::Error, error, tool_calls: Vec::new(), ..message };
                    self.push(Entry::Message { message: Message::Assistant(cut) });
                    match self.compact(None, cancel).await {
                        Ok(_) => continue,
                        Err(_) if cancel.is_cancelled() => return Outcome::Interrupted,
                        Err(error) => return self.fail(error),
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
                    match self.compact(None, cancel).await {
                        Ok(true) => continue,
                        Ok(false) => return self.fail(message),
                        Err(_) if cancel.is_cancelled() => return Outcome::Interrupted,
                        Err(error) => return self.fail(format!("{message}\n{error}")),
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
            let rejected = self.execute(&message, cancel).await;
            if rejected {
                return Outcome::Rejected;
            }
            cut_calls = if message.stop == Stop::Length { cut_calls + 1 } else { 0 };
            if cut_calls == MAX_CUT_CALLS {
                return Outcome::Cut;
            }
            moment = Moment::AfterTools;
        }
    }

    fn fills_window(&self, message: &Assistant) -> bool {
        message.usage.is_some_and(|usage| usage.total() + 64 >= self.window())
    }

    fn fail(&self, error: String) -> Outcome {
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
    fn take_inputs(&self, moment: Moment, cancel: &CancellationToken) -> Vec<Message> {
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

        if inputs.iter().any(|message| matches!(message, Message::User { .. })) {
            *self.repeats.lock().unwrap() = Repeats::default();
        }
        self.emit(Event::Changed);
        inputs
    }

    async fn request(&self, choice: &Choice, cancel: &CancellationToken) -> Result<Assistant, Failure> {
        self.shared.mcp.ready(cancel).await;
        let messages: Vec<Message> = self.session().context().into_iter().map(|(_, message)| message).collect();
        let tools = tools::definitions(self);
        let request = Request {
            model: &choice.model,
            level: &choice.level,
            messages: to_wire(&self.system(), &messages, &choice.model),
            tools: &tools,
            response_format: None,
            allow_tools: true,
            prompt_tokens: self.update_context(),
            window: self.window(),
        };
        let mut message = self.stream(&request, cancel).await?;
        self.make_ids_unique(&mut message);
        Ok(message)
    }

    /// Sends a request and shows the response while it arrives.
    pub async fn stream(&self, request: &Request<'_>, cancel: &CancellationToken) -> Result<Assistant, Failure> {
        let before = self.generated.load(Ordering::Relaxed);
        let mut bytes = 0;
        let mut drafts: Vec<usize> = Vec::new();
        let result = llm::complete(request, cancel, |delta| {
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

    /// Decides about all calls of a response, then runs them. Read-only neighbours run together, all others alone.
    /// Returns whether the user rejected a call, in which case none of them runs.
    async fn execute(self: &Arc<Self>, message: &Assistant, cancel: &CancellationToken) -> bool {
        let calls = &message.tool_calls;
        let mut plans: Vec<Plan> = calls.iter().map(|call| self.plan(call, message.stop)).collect();
        let rejected = self.review(calls, &mut plans, cancel).await;

        let together = |a: &ToolCall, b: &ToolCall| tools::is_read_only(&a.name) && tools::is_read_only(&b.name);
        let mut plans = plans.into_iter();
        for group in calls.chunk_by(together) {
            let running = group.iter().zip(plans.by_ref()).map(|(call, plan)| self.call(call, plan, cancel));
            for result in join_all(running).await {
                self.push(Entry::Message { message: Message::Tool(result) });
            }
        }
        rejected
    }

    fn plan(&self, call: &ToolCall, stop: Stop) -> Plan {
        let refuse = |text: String| Plan::Refuse(ToolStatus::Failed, text, None);
        if stop == Stop::Length {
            return refuse(
                "Not run: the response hit the output limit, so the arguments may be incomplete. Send the call again in smaller parts."
                    .into(),
            );
        }
        if !tools::exists(self, &call.name) {
            return refuse(format!("There is no tool named {}.", call.name));
        }
        match call.parsed() {
            Ok(arguments) => Plan::Run(arguments, None),
            Err(error) => refuse(format!("The arguments are not valid JSON: {error}. Received: {}", head_str(&call.arguments, 500))),
        }
    }

    /// Gets a decision for every call. Classifier requests run together, questions to the user come one at a time.
    async fn review(self: &Arc<Self>, calls: &[ToolCall], plans: &mut [Plan], cancel: &CancellationToken) -> bool {
        let checks = calls.iter().zip(plans.iter()).map(|(call, plan)| async move {
            match plan {
                Plan::Run(arguments, _) => Some(permissions::check(self, call, arguments, cancel).await),
                Plan::Refuse(..) => None,
            }
        });
        let checks = join_all(checks).await;

        let mut rejected = false;
        for ((call, plan), check) in calls.iter().zip(plans.iter_mut()).zip(checks) {
            let (Plan::Run(arguments, _), Some(check)) = (&*plan, check) else { continue };
            if rejected {
                continue;
            }
            let decision = permissions::decide(self, call, arguments, check, cancel).await;
            if let Decision::Approved(Some(note)) | Decision::Rejected { note, .. } | Decision::Blocked { note, .. } = &decision {
                self.emit(Event::ToolNote { id: call.id.clone(), note: note.clone() });
            }
            *plan = match decision {
                Decision::Approved(note) => Plan::Run(arguments.clone(), note),
                Decision::Rejected { note, message } => {
                    rejected = true;
                    Plan::Refuse(ToolStatus::Rejected, message, Some(note))
                }
                Decision::Blocked { note, message } => Plan::Refuse(ToolStatus::Rejected, message, Some(note)),
                Decision::Cancelled => Plan::Refuse(ToolStatus::NotRun, INTERRUPTED.into(), None),
            };
        }
        if rejected {
            for plan in plans.iter_mut().filter(|plan| matches!(plan, Plan::Run(..))) {
                *plan = Plan::Refuse(ToolStatus::NotRun, "Not run: the user rejected another call of this response.".into(), None);
            }
        }
        rejected
    }

    async fn call(self: &Arc<Self>, call: &ToolCall, plan: Plan, cancel: &CancellationToken) -> ToolResult {
        let result = |status, content, note| ToolResult {
            call_id: call.id.clone(),
            name: call.name.clone(),
            content,
            status,
            diff: Vec::new(),
            duration_ms: 0,
            note,
        };
        let (arguments, note) = match plan {
            Plan::Refuse(status, text, note) => return result(status, vec![Part::text(text)], note),
            Plan::Run(..) if cancel.is_cancelled() => return result(ToolStatus::NotRun, vec![Part::text(INTERRUPTED)], None),
            Plan::Run(arguments, note) => (arguments, note),
        };

        self.emit(Event::ToolStarted { id: call.id.clone() });
        let started = Instant::now();
        let context = self.tool_context(&call.id, cancel.clone());
        let mut output = match tools::run(&call.name, Value::Object(arguments), &context).await {
            Ok(output) => output,
            Err(error) => tools::Output::error(format!("{error:#}")),
        };
        if let Some(reminder) = self.repeats.lock().unwrap().count(call) {
            output.content.push(Part::text(reminder));
        }
        let status = if output.is_error { ToolStatus::Failed } else { ToolStatus::Completed };
        ToolResult { diff: output.diff, duration_ms: millis(started.elapsed()), ..result(status, output.content, note) }
    }

    /// Recounts how much of the window is in use.
    pub fn update_context(&self) -> u64 {
        let session = self.session();
        let compacted = session.entries().iter().rposition(|entry| matches!(entry, Entry::Compaction { .. })).unwrap_or(0);
        let context = session.context();
        drop(session);

        // The last response's usage covers everything up to it. It is void when compaction came later.
        let measured = context.iter().enumerate().rev().find_map(|(position, (entry, message))| match message {
            Message::Assistant(Assistant { usage: Some(usage), stop, .. })
                if *entry > compacted && !matches!(stop, Stop::Aborted | Stop::Error) && usage.total() > 0 =>
            {
                Some((position + 1, usage.total()))
            }
            _ => None,
        });
        let (from, known) = measured.unwrap_or_else(|| (0, tokens(self.system().len()) + tools::estimate(self)));
        let tokens = known + context[from..].iter().map(|(_, message)| message.estimate()).sum::<u64>();
        self.context_tokens.store(tokens, Ordering::Relaxed);
        tokens
    }

    fn needs_compaction(&self) -> bool {
        let settings = &self.shared.config.compaction;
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
        let newest = session
            .entries()
            .iter()
            .rev()
            .find(|entry| matches!(entry, Entry::Compaction { .. } | Entry::Message { message: Message::Assistant(_) }));
        !matches!(newest, Some(Entry::Compaction { .. }))
    }

    /// The last text of the model, for /copy and for subagents that did not finish.
    pub fn last_answer(&self) -> Option<String> {
        self.session().entries().iter().rev().filter_map(response_text).find(|text| !text.is_empty()).map(String::from)
    }

    /// The text of the last response. None when that response has only reasoning or calls.
    pub fn final_answer(&self) -> Option<String> {
        self.session().entries().iter().rev().find_map(response_text).filter(|text| !text.is_empty()).map(String::from)
    }
}

fn response_text(entry: &Entry) -> Option<&str> {
    match entry {
        Entry::Message { message: Message::Assistant(message) } => Some(message.text.trim()),
        _ => None,
    }
}

/// A model that runs into the output limit in every call would never end.
const MAX_CUT_CALLS: u32 = 3;
const INTERRUPTED: &str = "Not run: the user interrupted.";
/// Without it, the model continues the work that the user has stopped.
const INTERRUPTION: &str = "The user interrupted the work here. Commands that were running were stopped and may have been partly done.";

/// What happens to one tool call.
enum Plan {
    /// Run it with these arguments. The text says how it was approved.
    Run(Map<String, Value>, Option<String>),
    /// Give the model this text instead.
    Refuse(ToolStatus, String, Option<String>),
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

/// Counts identical calls in a row. Open-weight models sometimes repeat a call without end.
#[derive(Default)]
struct Repeats {
    last: Option<(String, String)>,
    count: u32,
}

impl Repeats {
    fn count(&mut self, call: &ToolCall) -> Option<String> {
        let key = (call.name.clone(), call.arguments.clone());
        if self.last.as_ref() == Some(&key) {
            self.count += 1;
        } else {
            self.last = Some(key);
            self.count = 1;
        }
        matches!(self.count, 3 | 5 | 8).then(|| {
            format!(
                "[This is call {} in a row with the same arguments. Repeating it will not help. Read the last result, then try something else or finish.]",
                self.count
            )
        })
    }
}
