use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::agent::prompt;
use crate::agent::{Agent, Event, Outcome, Role};
use crate::llm::message::{Message, Part, SubagentResult, ToolStatus};
use crate::session::{Entry, Session};
use crate::text::{head_str, millis};
use crate::tools::MAX_BYTES;

const MAX_RUNNING: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    Running,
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
            Self::Completed => "completed",
            Self::Incomplete => "incomplete",
            Self::Rejected => "rejected",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

pub struct Subagent {
    pub title: String,
    pub agent: Arc<Agent>,
    state: Mutex<Progress>,
    ended: CancellationToken,
}

#[derive(Clone, Copy)]
pub struct Progress {
    pub status: Status,
    pub started: Option<Instant>,
    pub duration: Option<Duration>,
    stopped: bool,
}

impl Subagent {
    pub fn id(&self) -> &str {
        &self.agent.id
    }

    pub fn progress(&self) -> Progress {
        *self.state.lock().unwrap()
    }
}

impl Progress {
    pub fn elapsed(&self) -> Duration {
        self.duration.or(self.started.map(|started| started.elapsed())).unwrap_or_default()
    }
}

/// The subagents of one agent and the answers it has not seen yet.
#[derive(Default)]
pub struct Subagents(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    agents: Vec<Arc<Subagent>>,
    results: Vec<SubagentResult>,
}

impl Subagents {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap()
    }

    pub fn list(&self) -> Vec<Arc<Subagent>> {
        self.inner().agents.clone()
    }

    pub fn active(&self) -> Vec<Arc<Subagent>> {
        self.list().into_iter().filter(|child| child.progress().status.is_active()).collect()
    }

    pub fn has_results(&self) -> bool {
        !self.inner().results.is_empty()
    }

    pub fn take_results(&self) -> Vec<SubagentResult> {
        std::mem::take(&mut self.inner().results)
    }

    /// Stops all subagents and waits for them.
    pub async fn close(&self) {
        let active = self.active();
        active.iter().for_each(|child| child.cancel());
        for child in active.iter().filter(|child| child.progress().started.is_some()) {
            child.ended.cancelled().await;
        }
    }

    pub fn find(&self, id: &str) -> Result<Arc<Subagent>> {
        self.list().into_iter().find(|child| child.id() == id).with_context(|| format!("Unknown subagent: {id}"))
    }
}

impl Subagent {
    fn cancel(&self) {
        self.state.lock().unwrap().stopped = true;
        self.agent.interrupt();
    }

    /// Ends a queued or running subagent. Its result is still delivered.
    pub fn stop(self: &Arc<Self>, parent: &Arc<Agent>) {
        self.cancel();
        if self.progress().status == Status::Queued {
            finish(parent, self, Outcome::Interrupted);
        }
    }
}

pub fn start(parent: &Arc<Agent>, title: String, task: String) -> Result<Arc<Subagent>> {
    let choice = parent.choice().context("Choose a model before starting a subagent.")?;
    let cwd = parent.cwd();
    let session = Session::child(&cwd, &parent.session().folder(), &title);
    let system = prompt::system(&parent.shared, &cwd, true);
    let agent = Agent::new(parent.shared.clone(), session, system, Some(choice), Role::Subagent(Arc::downgrade(parent)));
    agent.submit(vec![Part::text(task)]);

    let state = Mutex::new(Progress { status: Status::Queued, started: None, duration: None, stopped: false });
    let child = Arc::new(Subagent { title, agent, state, ended: CancellationToken::new() });
    parent.subagents.inner().agents.push(child.clone());
    start_queued(parent);
    parent.emit(Event::Changed);
    Ok(child)
}

/// Starts waiting subagents while fewer than the limit are running.
fn start_queued(parent: &Arc<Agent>) {
    // Held to the end, because several subagents can end at the same moment.
    let inner = parent.subagents.inner();
    let mut running = inner.agents.iter().filter(|child| child.progress().status == Status::Running).count();
    for child in &inner.agents {
        if running == MAX_RUNNING {
            return;
        }
        {
            let mut state = child.state.lock().unwrap();
            if state.status != Status::Queued || state.stopped {
                continue;
            }
            state.status = Status::Running;
            state.started = Some(Instant::now());
        }
        running += 1;
        let (parent, child) = (parent.clone(), child.clone());
        tokio::spawn(async move {
            let outcome = child.agent.run().await;
            child.agent.background.shutdown().await;
            child.agent.stop_claude().await;
            finish(&parent, &child, outcome);
            child.ended.cancel();
        });
    }
}

fn finish(parent: &Arc<Agent>, child: &Arc<Subagent>, outcome: Outcome) {
    let progress = child.progress();
    let status = match &outcome {
        _ if progress.stopped => Status::Stopped,
        Outcome::Done if child.agent.final_answer().is_some() => Status::Completed,
        Outcome::Done | Outcome::Cut => Status::Incomplete,
        Outcome::Rejected => Status::Rejected,
        Outcome::Interrupted => Status::Stopped,
        Outcome::Failed(_) => Status::Failed,
    };
    let duration = progress.elapsed();
    let result = SubagentResult {
        id: child.id().into(),
        title: child.title.clone(),
        status,
        duration_ms: millis(duration),
        answer: answer(&child.agent, status, &outcome),
    };
    child.agent.session().close();
    // The result comes first, so that a subagent that is no longer active always has one.
    parent.subagents.inner().results.push(result);
    *child.state.lock().unwrap() = Progress { status, duration: Some(duration), ..progress };
    start_queued(parent);
    parent.wake();
    parent.emit(Event::Changed);
}

/// What the main agent gets. Anything but a normal end also names the reason and keeps the work done so far.
fn answer(agent: &Agent, status: Status, outcome: &Outcome) -> String {
    if status == Status::Stopped && agent.session().context().is_empty() {
        return "It was stopped before it started.".into();
    }
    let transcript: PathBuf = agent.session().path.clone();
    let mut text = agent.last_answer().unwrap_or_else(|| "It gave no answer.".into());
    if text.len() > MAX_BYTES {
        text = format!("{}\n\n[Cut. The full answer is in {}.]", head_str(&text, MAX_BYTES), transcript.display());
    }
    let reason = match (status, outcome) {
        (Status::Completed, _) => return text,
        (Status::Incomplete, Outcome::Cut) => "Its last response was cut by the output limit.".to_string(),
        (Status::Incomplete, _) => "It ended without a final answer.".to_string(),
        (Status::Rejected, _) => format!("The user rejected {}.", rejected_call(agent)),
        (_, Outcome::Failed(error)) => error.clone(),
        _ => "It was stopped before it finished.".to_string(),
    };
    format!("{reason}\n\nIts last message:\n{text}\n\nTranscript: {}", transcript.display())
}

fn rejected_call(agent: &Agent) -> String {
    let session = agent.session();
    let name = session.entries().iter().rev().find_map(|entry| match entry {
        Entry::Message { message: Message::Tool(result) } if result.status == ToolStatus::Rejected => Some(result.name.clone()),
        _ => None,
    });
    name.map_or_else(|| "one of its calls".into(), |name| format!("its {name} call"))
}
