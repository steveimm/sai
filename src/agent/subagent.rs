use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::agent::prompt;
use crate::agent::{Agent, Choice, Delivery, Event, Outcome, Role};
use crate::llm::message::{Message, Part, SubagentResult, ToolStatus};
use crate::session::{self, Entry, Session};
use crate::start;
use crate::text::{head_str, millis};
use crate::tools::MAX_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    Running,
    /// Goes on when it gets a message.
    Paused,
    Completed,
    /// The last response was cut by the output limit or has no text.
    Incomplete,
    /// The user rejected one of its calls.
    Rejected,
    Failed,
    Stopped,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Incomplete => "incomplete",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    /// Whether an answer will arrive by itself.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    /// Whether it has not delivered an answer. A paused one can still be stopped.
    pub fn is_open(self) -> bool {
        self.is_active() || self == Self::Paused
    }
}

pub struct Subagent {
    pub title: String,
    pub agent: Arc<Agent>,
    /// The number of entries that its session had when it was opened again. An event has told of every later one.
    pub opened: usize,
    state: Mutex<Progress>,
}

/// A subagent can run several times.
#[derive(Clone, Copy)]
pub struct Progress {
    pub status: Status,
    /// What it was before the message for which it waits.
    before: Status,
    /// How long its earlier runs took.
    earlier: Duration,
    /// Since when it runs. A run needs a moment to end, also when the subagent is already paused.
    since: Option<Instant>,
    /// Whether the run is about to end because the subagent was stopped.
    pub is_stopping: bool,
    /// The number of its session entries when its last answer was delivered.
    delivered: usize,
    /// Whether its folder was missing when it was opened again, so its system prompt has nothing from there.
    was_lost: bool,
}

impl Subagent {
    pub fn id(&self) -> &str {
        &self.agent.id
    }

    fn state(&self) -> MutexGuard<'_, Progress> {
        self.state.lock().unwrap()
    }

    pub fn progress(&self) -> Progress {
        *self.state()
    }

    fn begin(&self, state: &mut Progress) {
        (state.status, state.since) = (Status::Running, Some(Instant::now()));
        self.agent.queue().has_read = false;
    }
}

impl Progress {
    fn new() -> Self {
        let status = Status::Queued;
        Self { status, before: status, earlier: Duration::ZERO, since: None, is_stopping: false, delivered: 0, was_lost: false }
    }

    /// What it was when its session was left. `last` is the last of its answers that the main agent has got.
    /// When it went on after that, or never answered, its work is still to be delivered, so it is paused.
    fn of_saved(session: &Session, last: Option<&SubagentResult>) -> Self {
        let entries = session.entries();
        let delivered = last.map_or(0, |result| result.entries.min(entries.len()));
        let later = &entries[delivered..];
        let went_on = later.iter().any(Entry::is_progress) || session.waiting().is_some_and(|(index, _)| index >= delivered);
        let status = last.filter(|_| !went_on).map_or(Status::Paused, |result| result.status);

        let duration = |entry: &Entry| if let Entry::Timing { duration_ms, .. } = entry { *duration_ms } else { 0 };
        let worked = last.map_or(0, |result| result.duration_ms) + later.iter().map(duration).sum::<u64>();
        Self { status, before: status, earlier: Duration::from_millis(worked), delivered, was_lost: !session.cwd.is_dir(), ..Self::new() }
    }

    /// Whether it works or waits for its turn, and nobody has paused or stopped it.
    pub fn is_busy(&self) -> bool {
        self.status.is_active() && !self.is_stopping
    }

    /// How long it has worked in all its runs.
    pub fn elapsed(&self) -> Duration {
        self.earlier + self.since.map(|since| since.elapsed()).unwrap_or_default()
    }
}

/// The subagents of one agent and the answers it has not seen yet.
/// The lock comes before that of a subagent, when both are needed.
#[derive(Default)]
pub struct Subagents(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    agents: Vec<Arc<Subagent>>,
    results: Vec<SubagentResult>,
    runs: JoinSet<()>,
    /// Nothing starts any more.
    is_closed: bool,
}

impl Subagents {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap()
    }

    pub fn list(&self) -> Vec<Arc<Subagent>> {
        self.inner().agents.clone()
    }

    pub fn has_active(&self) -> bool {
        self.list().iter().any(|child| child.progress().status.is_active())
    }

    pub fn has_results(&self) -> bool {
        !self.inner().results.is_empty()
    }

    pub fn take_results(&self) -> Vec<SubagentResult> {
        std::mem::take(&mut self.inner().results)
    }

    /// Pauses all subagents, so that they can go on when the session is opened again, and waits until their runs have ended.
    pub async fn close(&self) {
        let mut runs = {
            let mut inner = self.inner();
            inner.is_closed = true;
            for child in &inner.agents {
                let mut state = child.state();
                if state.is_busy() {
                    state.status = Status::Paused;
                }
                child.interrupt(&mut state);
            }
            std::mem::take(&mut inner.runs)
        };
        while runs.join_next().await.is_some() {}
    }

    pub fn find(&self, id: &str) -> Result<Arc<Subagent>> {
        self.list().into_iter().find(|child| child.id() == id).with_context(|| format!("Unknown subagent: {id}"))
    }
}

impl Subagent {
    /// Ends its run. A paused subagent stays paused.
    fn interrupt(&self, state: &mut Progress) {
        self.agent.interrupt();
        state.is_stopping = state.status == Status::Running;
    }

    /// Ends a subagent that has not ended yet. What it has so far is delivered.
    pub fn stop(&self, parent: &Arc<Agent>) {
        {
            let mut inner = parent.subagents.inner();
            let mut state = self.state();
            if !state.status.is_open() {
                return;
            }
            if state.since.is_some() {
                state.status = Status::Running;
                return self.interrupt(&mut state);
            }
            self.agent.interrupt();
            self.end(&mut inner, &mut state, Status::Stopped, &Outcome::Interrupted);
        }
        parent.wake();
        parent.emit(Event::Changed);
    }

    /// Interrupts a subagent that runs or waits. It keeps its conversation, and nothing is delivered.
    /// Returns false when there is nothing to pause.
    pub fn pause(&self, parent: &Arc<Agent>) -> bool {
        {
            let mut state = self.state();
            if !state.is_busy() {
                return false;
            }
            state.status = Status::Paused;
            self.agent.interrupt();
        }
        // It may have been the last one that the main agent waits for.
        parent.wake();
        parent.emit(Event::Changed);
        true
    }

    /// Sends a message of the main agent.
    pub fn send(&self, parent: &Arc<Agent>, message: Message) {
        self.go_on(parent, |is_running| {
            // While it runs, it reads the task soon, and what is arriving stays in one piece on screen.
            if let Message::Task { text } = &message
                && !is_running
            {
                self.agent.emit(Event::Task(text.clone()));
            }
            self.agent.note(message);
        });
    }

    /// Sends a message of the user.
    pub fn submit(&self, parent: &Arc<Agent>, content: Vec<Part>, delivery: Delivery) {
        // No call of the main agent says so, and after a crash it has to hear of it.
        if !parent.session().may_have_tasks() {
            parent.push(Entry::Resumed);
        }
        self.go_on(parent, |_| self.agent.submit(content, delivery));
    }

    /// Adds a message for a subagent, which goes on with it in any state: at once, or when its last run has ended.
    /// `add_message` gets whether it runs.
    fn go_on(&self, parent: &Arc<Agent>, add_message: impl FnOnce(bool)) {
        {
            // `finish` holds this lock while it looks for messages, so none stays unread.
            let mut state = self.state();
            add_message(state.since.is_some());
            self.agent.queue().hold = false;
            state.is_stopping = false;
            if !state.status.is_active() {
                state.before = state.status;
            }
            state.status = if state.since.is_some() { Status::Running } else { Status::Queued };
            // Before it runs, because a run can look for its model and compact the conversation before it reads anything.
            if state.since.is_none() {
                self.save_unread();
            }
        }
        start_queued(parent);
        parent.emit(Event::Changed);
    }

    /// Stores what it has not read, while it does not run. Otherwise a crash would lose it.
    fn save_unread(&self) {
        let messages = self.agent.queue().unread();
        let is_saved = self.agent.session().waiting().map_or(&[][..], |(_, messages)| messages) == messages;
        if !is_saved {
            self.agent.push(Entry::Waiting { messages });
        }
    }

    /// Tells the main agent that the user has paused it, so no answer comes by itself.
    pub fn tell_paused(&self, parent: &Agent) {
        parent.note(Message::Note { text: format!("The user paused the subagent {}: {}", self.id(), self.title) });
    }

    /// Takes back what the user has written and it has not read. It does not go on when it has nothing else to do.
    pub fn take_queue(&self, parent: &Agent) -> VecDeque<Vec<Part>> {
        let mut state = self.state();
        let messages = self.agent.take_queue();
        if !messages.is_empty() && state.since.is_none() {
            self.save_unread();
        }
        if messages.is_empty() || !state.is_busy() || self.agent.queue().has_messages() {
            return messages;
        }
        if state.status == Status::Queued || !self.agent.queue().has_read {
            state.status = state.before;
            // Its run can already compact the conversation for this message.
            self.agent.interrupt();
        } else if self.agent.is_stopping() {
            // Its run was interrupted for this message.
            state.status = Status::Paused;
            drop(state);
            self.tell_paused(parent);
        }
        messages
    }

    /// Checks its folder before a run. When it no longer exists, such as a git worktree that was removed,
    /// the subagent goes on in that of the main agent, and both hear of it.
    fn ensure_folder(&self, parent: &Agent) {
        let was_lost = std::mem::take(&mut self.state().was_lost);
        let old = self.agent.cwd();
        let new = if old.is_dir() { old.clone() } else { parent.cwd() };
        if new == old && !was_lost {
            return;
        }

        self.agent.enter(&new);
        self.agent.session().cwd.clone_from(&new);
        // Also when it is back, because the interface has to read its files again.
        self.agent.push(Entry::Cwd { cwd: new.clone() });
        if new != old {
            self.agent.push(Entry::Message { message: Message::folder_changed(&old, &new) });
            let (title, id, old, new) = (&self.title, self.id(), old.display(), new.display());
            let text = format!("Subagent \"{title}\" with ID {id} works in {new} from now on, because its folder {old} no longer exists.");
            parent.note(Message::Note { text });
        }
    }

    /// Delivers what the subagent has done since its last answer.
    fn end(&self, inner: &mut Inner, state: &mut Progress, status: Status, outcome: &Outcome) {
        state.status = status;
        let mut answer = answer(&self.agent, state.delivered, status, outcome);
        // One that has never run keeps its task, so that it can still be resumed.
        if !state.elapsed().is_zero() && self.agent.queue().drop_tasks() {
            answer.push_str("\n\nIt has not read what you wrote to it last.");
            self.agent.emit(Event::TasksDropped);
        }
        self.save_unread();
        state.delivered = self.agent.session().entries().len();
        inner.results.push(SubagentResult {
            id: self.id().into(),
            title: self.title.clone(),
            status,
            duration_ms: millis(state.elapsed()),
            answer,
            entries: state.delivered,
        });
    }
}

/// Starts a subagent that works in `cwd`.
pub fn start(parent: &Arc<Agent>, cwd: &Path, title: String, task: String, choice: Choice) -> Arc<Subagent> {
    let session = Session::child(cwd, &parent.session().folder(), &title);
    let system = prompt::system(&parent.shared, cwd, Some(&parent.cwd()));
    let agent = Agent::new(parent.shared.clone(), session, system, Some(choice), Role::Subagent(Arc::downgrade(parent)));

    let child = Arc::new(Subagent { title, agent, opened: 0, state: Mutex::new(Progress::new()) });
    parent.subagents.inner().agents.push(child.clone());
    child.send(parent, Message::Task { text: task });
    child
}

/// Adds the subagents of a saved session to its main agent, as they were when it was left. Nothing starts by itself.
pub fn reopen(parent: &Arc<Agent>) {
    let (cwd, folder) = (parent.cwd(), parent.session().folder());
    let mut systems: HashMap<PathBuf, prompt::System> = HashMap::new();
    for session in session::subagents(&folder) {
        let state = Progress::of_saved(&session, parent.session().last_result(&session.id));
        let unread = session.waiting().map_or_else(Vec::new, |(_, messages)| messages.to_vec());
        let (title, opened) = (session.title().unwrap_or("(no title)").to_string(), session.entries().len());
        // Most have the same folder, whose files are read once.
        let system = systems.entry(session.cwd.clone()).or_insert_with_key(|own| prompt::system(&parent.shared, own, Some(&cwd))).clone();
        let choice = start::last_choice(&parent.shared, &session);

        let agent = Agent::new(parent.shared.clone(), session, system, choice, Role::Subagent(Arc::downgrade(parent)));
        *parent.cost.lock().unwrap() += agent.cost();
        agent.queue().put_back(&unread);
        agent.queue().tasks().for_each(|text| agent.emit(Event::Task(text.into())));
        parent.subagents.inner().agents.push(Arc::new(Subagent { title, agent, opened, state: Mutex::new(state) }));
    }
}

/// Starts waiting subagents while fewer than the limit are running. When it was lowered, more can still run.
pub fn start_queued(parent: &Arc<Agent>) {
    // Held to the end, because several subagents can end at the same moment.
    let mut inner = parent.subagents.inner();
    if inner.is_closed {
        return;
    }
    while inner.runs.try_join_next().is_some() {}

    let most = parent.shared.max_subagents();
    let agents = inner.agents.clone();
    let mut running = agents.iter().filter(|child| child.progress().since.is_some()).count();
    for child in agents {
        if running >= most {
            return;
        }
        {
            let mut state = child.state();
            if state.status != Status::Queued {
                continue;
            }
            child.begin(&mut state);
        }
        running += 1;
        inner.runs.spawn(run(parent.clone(), child));
    }
}

async fn run(parent: Arc<Agent>, child: Arc<Subagent>) {
    loop {
        child.ensure_folder(&parent);
        child.agent.refresh_model();
        let outcome = child.agent.run().await;
        child.agent.background.shutdown().await;
        child.agent.stop_claude().await;
        if finish(&parent, &child, &outcome) {
            break;
        }
    }
    start_queued(&parent);
    parent.wake();
    parent.emit(Event::Changed);
}

/// Returns false when the subagent goes on, because a message has arrived that the run has not read.
fn finish(parent: &Agent, child: &Subagent, outcome: &Outcome) -> bool {
    let mut inner = parent.subagents.inner();
    let mut state = child.state();
    let has_messages = match outcome {
        // The user wants to say something then, and the main agent has to hear of it.
        Outcome::Rejected => !child.agent.queue().messages.is_empty(),
        _ => child.agent.queue().has_messages(),
    };
    let has_answer = *outcome == Outcome::Done && child.agent.final_answer(state.delivered).is_some();
    // A pause can come too late for the last response. The answer is then complete, unless a message still waits.
    // Without anything read, the subagent is what it was before.
    let is_left = !state.status.is_active() && (has_messages || !has_answer || !child.agent.queue().has_read);
    if has_messages && !is_left && !state.is_stopping && !inner.is_closed {
        child.agent.queue().hold = false;
        return false;
    }

    (state.earlier, state.since) = (state.elapsed(), None);
    if !is_left {
        let status = match outcome {
            _ if state.is_stopping => Status::Stopped,
            Outcome::Done if has_answer => Status::Completed,
            Outcome::Done | Outcome::Cut => Status::Incomplete,
            Outcome::Rejected => Status::Rejected,
            Outcome::Interrupted => Status::Stopped,
            Outcome::Failed(_) => Status::Failed,
        };
        child.end(&mut inner, &mut state, status, outcome);
    } else {
        // The run showed them above the input box.
        child.agent.queue().tasks().for_each(|text| child.agent.emit(Event::Task(text.into())));
        child.save_unread();
    }
    state.is_stopping = false;
    child.agent.session().close();
    true
}

/// What the main agent gets. Anything but a normal end also names the reason and keeps the work done so far.
/// Entries before `from` belong to an earlier answer.
fn answer(agent: &Agent, from: usize, status: Status, outcome: &Outcome) -> String {
    let is_message = |entry: &Entry| matches!(entry, Entry::Message { .. });
    if status == Status::Stopped && !agent.session().entries()[from..].iter().any(is_message) {
        return "It was stopped before it started.".into();
    }
    let transcript: PathBuf = agent.session().path.clone();
    let cut = |text: String| match text.len() {
        0..=MAX_BYTES => text,
        _ => format!("{}\n\n[Cut. The full answer is in {}.]", head_str(&text, MAX_BYTES), transcript.display()),
    };
    let mut answers = agent.answers(from);
    let last = agent.last_answer(from).unwrap_or_else(|| "It gave no answer.".into());
    answers.pop_if(|answer| *answer == last);
    // The last one comes first, because it can correct the others.
    let earlier = match answers.join("\n\n") {
        text if text.is_empty() => text,
        text => format!("\n\nWhat it had answered before:\n{}", cut(text)),
    };
    let reason = match (status, outcome) {
        (Status::Completed, _) => return cut(last) + &earlier,
        (Status::Incomplete, Outcome::Cut) => "Its last response was cut by the output limit.".to_string(),
        (Status::Incomplete, _) => "It ended without a final answer.".to_string(),
        (Status::Rejected, _) => format!("The user rejected {}.", rejected_call(agent)),
        (_, Outcome::Failed(error)) => error.clone(),
        _ => "It was stopped before it finished.".to_string(),
    };
    format!("{reason}\n\nIts last message:\n{}{earlier}\n\nTranscript: {}", cut(last), transcript.display())
}

fn rejected_call(agent: &Agent) -> String {
    let session = agent.session();
    let name = session.entries().iter().rev().find_map(|entry| match entry {
        Entry::Message { message: Message::Tool(result) } if result.status == ToolStatus::Rejected => Some(result.name.clone()),
        _ => None,
    });
    name.map_or_else(|| "one of its calls".into(), |name| format!("its {name} call"))
}

#[cfg(test)]
mod tests {
    use chrono::Local;
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::agent::prompt::System;
    use crate::agent::{Moment, Shared};
    use crate::llm::message::{Assistant, Usage, text_of};
    use crate::tools;

    /// A main agent and a subagent without a model whose run is going on.
    fn running(name: &str) -> (Arc<Agent>, Arc<Subagent>, PathBuf) {
        let (parent, folder) = Agent::in_folder(name, System::default());
        let session = Session::child(&std::env::temp_dir(), &folder, "Look");
        let agent = Agent::new(parent.shared.clone(), session, System::default(), None, Role::Subagent(Arc::downgrade(&parent)));
        let child = Arc::new(Subagent { title: "Look".into(), agent, opened: 0, state: Mutex::new(Progress::new()) });
        parent.subagents.inner().agents.push(child.clone());
        begin(&child);
        (parent, child, folder)
    }

    fn begin(child: &Subagent) {
        child.begin(&mut child.state());
    }

    fn read(child: &Subagent) -> usize {
        child.agent.take_inputs(Moment::Start, &CancellationToken::new()).len()
    }

    /// The user writes to the subagent.
    fn write(parent: &Arc<Agent>, child: &Subagent) {
        child.submit(parent, vec![Part::text("Also look here.")], Delivery::Steer);
    }

    fn task() -> Message {
        Message::Task { text: "Go on.".into() }
    }

    #[tokio::test]
    async fn a_message_that_arrives_while_a_run_ends_is_read_and_the_answer_waits_for_it() {
        let (parent, child, folder) = running("ending");
        let statuses = || parent.subagents.take_results().iter().map(|result| result.status).collect::<Vec<_>>();
        // Too late for the run, however it has ended.
        let follow_up = || child.submit(&parent, vec![Part::text("Then look there.")], Delivery::FollowUp);
        let send_task = || child.send(&parent, task());
        let late: [(&dyn Fn(), Outcome); 3] =
            [(&|| write(&parent, &child), Outcome::Done), (&follow_up, Outcome::Done), (&send_task, Outcome::Failed("No answer.".into()))];
        for (send, outcome) in late {
            send();
            assert!(!finish(&parent, &child, &outcome));
            assert_eq!((read(&child), statuses().len()), (1, 0));
        }

        // The run needs a moment to end after both.
        child.pause(&parent);
        child.send(&parent, task());
        assert!(!finish(&parent, &child, &Outcome::Interrupted));
        child.stop(&parent);
        child.send(&parent, task());
        assert!(!finish(&parent, &child, &Outcome::Interrupted));
        assert_eq!((read(&child), child.progress().status), (2, Status::Running));

        // Nothing goes on by itself after them.
        write(&parent, &child);
        child.pause(&parent);
        assert!(finish(&parent, &child, &Outcome::Interrupted));
        assert_eq!((child.progress().status, statuses()), (Status::Paused, vec![]));
        child.stop(&parent);
        assert_eq!((child.progress().status, statuses()), (Status::Stopped, vec![Status::Stopped]));
        child.stop(&parent);
        assert!(!child.pause(&parent) && statuses().is_empty());

        // The session is left, so what arrives now starts nothing.
        begin(&child);
        parent.subagents.close().await;
        child.send(&parent, task());
        assert!(finish(&parent, &child, &Outcome::Done));
        child.send(&parent, task());
        assert_eq!((child.progress().status, parent.subagents.inner().runs.len()), (Status::Queued, 0));

        // The user has rejected a call, so only their own message makes it go on.
        child.take_queue(&parent);
        parent.subagents.take_results();
        begin(&child);
        parent.subagents.inner().is_closed = false;
        child.send(&parent, task());
        assert!(finish(&parent, &child, &Outcome::Rejected));
        let result = parent.subagents.take_results().pop().unwrap();
        assert!(result.status == Status::Rejected && result.answer.ends_with("It has not read what you wrote to it last."));
        begin(&child);
        child.submit(&parent, vec![Part::text("Stop it.")], Delivery::Steer);
        assert!(!finish(&parent, &child, &Outcome::Rejected));
        parent.subagents.inner().is_closed = true;

        // The interface hears of a task that waits, also when no run starts. The run that goes on reads the others soon.
        let events = std::iter::from_fn(|| parent.shared.events.try_recv());
        assert_eq!(events.filter(|(id, event)| id == child.id() && matches!(event, Event::Task(_))).count(), 1);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_subagent_does_not_go_on_for_a_message_that_was_taken_back() {
        let (parent, child, folder) = running("unsent");
        // Nothing starts, as while all places are taken.
        parent.subagents.inner().is_closed = true;
        let status = || child.progress().status;
        assert!(finish(&parent, &child, &Outcome::Rejected));
        write(&parent, &child);
        assert_eq!((status(), child.take_queue(&parent).len(), status()), (Status::Queued, 1, Status::Rejected));

        // The task of the main agent still waits.
        write(&parent, &child);
        child.send(&parent, task());
        assert_eq!((child.take_queue(&parent).len(), status()), (1, Status::Queued));

        // The run was interrupted only for this message.
        begin(&child);
        read(&child);
        child.agent.begin();
        write(&parent, &child);
        child.agent.force_send();
        assert!(parent.queue().notes.is_empty());
        child.take_queue(&parent);
        parent.subagents.take_results();
        assert!(finish(&parent, &child, &Outcome::Interrupted));
        assert_eq!((status(), parent.subagents.has_results()), (Status::Paused, false));
        // The main agent would wait for its answer.
        assert!(matches!(&parent.queue().notes[..], [Message::Note { text }] if text.contains("paused")));

        // The run compacts the conversation before it reads the message, and can end before it is interrupted.
        let answer = Assistant { text: "Half.".into(), ..Assistant::default() };
        child.agent.push(Entry::Message { message: Message::Assistant(answer) });
        for before in [Status::Paused, Status::Stopped] {
            if before == Status::Stopped {
                child.stop(&parent);
                parent.subagents.take_results();
            }
            for outcome in [Outcome::Done, Outcome::Interrupted] {
                write(&parent, &child);
                begin(&child);
                child.agent.begin();
                assert_eq!((child.take_queue(&parent).len(), status(), child.agent.is_stopping()), (1, before, true));
                assert!(finish(&parent, &child, &outcome));
                assert_eq!((status(), parent.subagents.has_results(), parent.queue().notes.len()), (before, false, 1));
            }
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn a_summary_ends_with_the_current_list_also_after_an_older_one() {
        let (parent, _child, _) = running("summary");
        let list = parent.appendix("").split("\n\nThe full").next().unwrap().to_string();
        assert!(list.starts_with("\n\nStill running in the background:\n- subagent ") && list.ends_with(": Look"), "{list}");
        // The model has copied a list with one that has ended since.
        assert!(parent.appendix(&format!("Summary.{list}\n- subagent b2: Tests")).starts_with(&list));
    }

    /// The main agent of the saved session in a folder, as when sai starts with it. The models are not known yet.
    fn open(folder: &Path) -> Arc<Agent> {
        start::agent(&Shared::in_memory(), Session::open(&folder.join("session.jsonl")).unwrap(), None)
    }

    #[tokio::test]
    async fn after_a_restart_each_subagent_is_what_it_was_or_paused() {
        let folder = std::env::temp_dir().join(format!("sai-test-{}-restart", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let header = Entry::Session { version: 1, id: "a".into(), cwd: "/".into(), created: Local::now(), title: None };
        std::fs::write(folder.join("session.jsonl"), serde_json::to_string(&header).unwrap() + "\n").unwrap();
        let models = "[{ id = \"m\", effort = [\"low\", \"high\"] }, { id = \"n\", effort = [\"low\", \"high\"] }]";
        let config = || toml::from_str(&format!("[providers.p]\nbase_url = \"http://a\"\nmodels = {models}")).unwrap();

        let parent = open(&folder);
        parent.shared.set_config(config());
        // Nothing starts by itself, as while all places are taken.
        parent.subagents.inner().is_closed = true;
        let choice = |name: &str, level: &str| {
            let model = parent.shared.model_named(name).unwrap();
            Choice { model, level: level.into(), is_fallback: false }
        };
        let work = |child: &Subagent, text: &str| {
            begin(child);
            child.agent.push_all(child.agent.take_inputs(Moment::Start, &CancellationToken::new()));
            let answer = Assistant { text: text.into(), ..Assistant::default() };
            child.agent.push(Entry::Message { message: Message::Assistant(answer) });
        };
        let end = |child: &Subagent, outcome: Outcome| {
            child.agent.push(Entry::Timing { duration_ms: 60_000, finished: Local::now(), interrupted: false });
            assert!(finish(&parent, child, &outcome));
        };
        let titles = ["completed", "went on", "taken back", "never ran", "queued", "crashed"];
        let children = titles.map(|title| start(&parent, &parent.cwd(), title.into(), format!("Task of {title}"), choice("p/m", "low")));
        let [completed, went_on, taken_back, never_ran, queued, crashed] = &children;
        for child in [completed, went_on, taken_back] {
            work(child, "Found.");
            end(child, Outcome::Done);
        }
        went_on.send(&parent, task());
        work(went_on, "Half.");
        went_on.pause(&parent);
        end(went_on, Outcome::Interrupted);
        went_on.agent.set_choice(choice("p/n", "high"));
        went_on.agent.count("p/n".into(), Usage { cost: 1.0, ..Usage::default() }, false);
        write(&parent, taken_back);
        taken_back.take_queue(&parent);
        never_ran.stop(&parent);
        write(&parent, queued);
        work(crashed, "Half.");
        parent.push_waiting();
        let before: Vec<Progress> = children.iter().map(|child| child.progress()).collect();
        // What a crash leaves. The session itself is still open here, so its file is locked.
        let copy = folder.with_extension("copy");
        std::fs::create_dir_all(&copy).unwrap();
        for file in std::fs::read_dir(&folder).unwrap().flatten() {
            std::fs::copy(file.path(), copy.join(file.file_name())).unwrap();
        }

        let parent = open(&copy);
        let reopened = parent.subagents.list();
        assert_eq!(reopened.iter().map(|child| child.title.as_str()).collect::<Vec<_>>(), titles);
        let statuses = reopened.iter().map(|child| child.progress().status).collect::<Vec<_>>();
        assert_eq!(statuses[..3], [Status::Completed, Status::Paused, Status::Completed]);
        assert_eq!(statuses[3..], [Status::Stopped, Status::Paused, Status::Paused]);
        assert_eq!(reopened[1].progress().delivered, before[1].delivered);
        // An answer has the time of the runs until then, which took no second here.
        assert_eq!([0, 1].map(|index: usize| reopened[index].progress().elapsed().as_secs()), [0, 60]);
        assert_eq!((parent.cost(), reopened[1].agent.cost()), (1.0, 1.0));
        let unread = reopened.iter().map(|child| child.agent.queue().unread().iter().filter_map(Message::user_text).collect::<Vec<_>>());
        let none = Vec::<String>::new;
        let task = |title: &str| format!("<task>\nTask of {title}\n</task>");
        let expected = [none(), none(), none(), vec![task("never ran")], vec![task("queued"), "Also look here.".into()], none()];
        assert_eq!(unread.collect::<Vec<_>>(), expected);

        // The servers have listed their models by now.
        assert!(reopened[1].agent.choice().is_none());
        parent.shared.set_config(config());
        let context = parent.tool_context("a", CancellationToken::new());
        let list = tools::run("subagent", json!({ "action": "list" }), &context).await.unwrap();
        let list: Value = serde_json::from_str(&text_of(&list.content)).unwrap();
        assert_eq!([&list["subagents"][1]["model"], &list["subagents"][1]["effort"]], ["p/n", "high"]);

        // Only what the main agent has not got yet is delivered.
        reopened[1].stop(&parent);
        let answer = parent.subagents.take_results().remove(0).answer;
        assert!(answer.contains("Its last message:\nHalf.") && !answer.contains("Found."), "{answer}");
        [folder, copy].iter().for_each(|folder| std::fs::remove_dir_all(folder).unwrap());
    }

    #[tokio::test]
    async fn the_main_agent_counts_the_cost_of_a_subagent_that_counts_only_its_own() {
        let (parent, child, folder) = running("cost");
        let usage = |cost| Usage { cost, ..Usage::default() };
        parent.count("m".into(), usage(2.0), false);
        child.agent.count("m".into(), usage(1.0), false);
        assert_eq!((parent.cost(), child.agent.cost()), (3.0, 1.0));

        child.agent.push(Entry::Message { message: task() });
        let role = Role::Subagent(Arc::downgrade(&parent));
        let session = Session::read(&child.agent.session().path).unwrap();
        assert_eq!(Agent::new(parent.shared.clone(), session, System::default(), None, role).cost(), 1.0);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn an_answer_has_only_what_came_after_the_one_before() {
        let (parent, child, folder) = running("answers");
        let say = |text: &str| {
            child.agent.push(Entry::Message { message: Message::Assistant(Assistant { text: text.into(), ..Assistant::default() }) })
        };
        let answer = || parent.subagents.take_results().remove(0).answer;
        say("First.");
        assert!(finish(&parent, &child, &Outcome::Done));
        assert_eq!(answer(), "First.");
        let elapsed = child.progress().elapsed();
        assert_eq!(child.progress().elapsed(), elapsed);

        begin(&child);
        assert!(finish(&parent, &child, &Outcome::Done));
        assert!(answer().starts_with("It ended without a final answer.\n\nIts last message:\nIt gave no answer."));

        // A message has arrived while it wrote its answer.
        begin(&child);
        say("All findings.");
        child.send(&parent, task());
        assert!(!finish(&parent, &child, &Outcome::Done));
        read(&child);
        say("And more.");
        assert!(finish(&parent, &child, &Outcome::Done));
        assert_eq!(answer(), "And more.\n\nWhat it had answered before:\nAll findings.");

        // What it said before a pause was not delivered yet.
        begin(&child);
        say("Half.");
        child.pause(&parent);
        assert!(finish(&parent, &child, &Outcome::Interrupted));
        child.stop(&parent);
        assert!(answer().starts_with("It was stopped before it finished.\n\nIts last message:\nHalf."));
        assert!(child.progress().elapsed() > elapsed);

        // The pause was too late for the last response, unless a message still needs an answer.
        begin(&child);
        say("All.");
        write(&parent, &child);
        child.pause(&parent);
        assert!(finish(&parent, &child, &Outcome::Done));
        assert_eq!((child.progress().status, parent.subagents.has_results()), (Status::Paused, false));
        begin(&child);
        read(&child);
        child.pause(&parent);
        assert!(finish(&parent, &child, &Outcome::Done));
        assert_eq!((child.progress().status, answer()), (Status::Completed, "All.".into()));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
