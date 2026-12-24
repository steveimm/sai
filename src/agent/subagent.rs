use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::agent::prompt;
use crate::agent::{Agent, Choice, Delivery, Event, Outcome, Role};
use crate::llm::message::{Message, Part, SubagentResult, ToolStatus};
use crate::session::{Entry, Session};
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
        Self { status, before: status, earlier: Duration::ZERO, since: None, is_stopping: false, delivered: 0 }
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

    /// Stops all subagents and waits for them.
    pub async fn close(&self) {
        let mut runs = {
            let mut inner = self.inner();
            inner.is_closed = true;
            inner.agents.iter().for_each(|child| child.interrupt(&mut child.state()));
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
        }
        start_queued(parent);
        parent.emit(Event::Changed);
    }

    /// Tells the main agent that the user has paused it, so no answer comes by itself.
    pub fn tell_paused(&self, parent: &Agent) {
        parent.note(Message::Note { text: format!("The user paused the subagent {}: {}", self.id(), self.title) });
    }

    /// Takes back what the user has written and it has not read. It does not go on when it has nothing else to do.
    pub fn take_queue(&self, parent: &Agent) -> VecDeque<Vec<Part>> {
        let mut state = self.state();
        let messages = self.agent.take_queue();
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

    /// Delivers what the subagent has done since its last answer.
    fn end(&self, inner: &mut Inner, state: &mut Progress, status: Status, outcome: &Outcome) {
        state.status = status;
        let mut answer = answer(&self.agent, state.delivered, status, outcome);
        // One that has never run keeps its task, so that it can still be resumed.
        if !state.elapsed().is_zero() && self.agent.queue().drop_tasks() {
            answer.push_str("\n\nIt has not read what you wrote to it last.");
            self.agent.emit(Event::TasksDropped);
        }
        state.delivered = self.agent.session().entries().len();
        inner.results.push(SubagentResult {
            id: self.id().into(),
            title: self.title.clone(),
            status,
            duration_ms: millis(state.elapsed()),
            answer,
        });
    }
}

pub fn start(parent: &Arc<Agent>, title: String, task: String, choice: Choice) -> Arc<Subagent> {
    let cwd = parent.cwd();
    let session = Session::child(&cwd, &parent.session().folder(), &title);
    let system = prompt::system(&parent.shared, &cwd, true);
    let agent = Agent::new(parent.shared.clone(), session, system, Some(choice), Role::Subagent(Arc::downgrade(parent)));

    let child = Arc::new(Subagent { title, agent, state: Mutex::new(Progress::new()) });
    parent.subagents.inner().agents.push(child.clone());
    child.send(parent, Message::Task { text: task });
    child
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
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::agent::Moment;
    use crate::agent::prompt::System;
    use crate::llm::message::{Assistant, Usage};

    /// A main agent and a subagent without a model whose run is going on.
    fn running(name: &str) -> (Arc<Agent>, Arc<Subagent>, PathBuf) {
        let (parent, folder) = Agent::in_folder(name, System::default());
        let session = Session::child(&std::env::temp_dir(), &folder, "Look");
        let agent = Agent::new(parent.shared.clone(), session, System::default(), None, Role::Subagent(Arc::downgrade(&parent)));
        let child = Arc::new(Subagent { title: "Look".into(), agent, state: Mutex::new(Progress::new()) });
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
        let (parent, child, _) = running("ending");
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
    }

    #[test]
    fn a_subagent_does_not_go_on_for_a_message_that_was_taken_back() {
        let (parent, child, _) = running("unsent");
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
