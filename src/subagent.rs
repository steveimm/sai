use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::agent::{Agent, Event, Outcome};
use crate::message::{Message, Part, SubagentResult, ToolStatus, millis};
use crate::prompt;
use crate::session::{Entry, Session};
use crate::text::head_str;
use crate::tools::{self, MAX_BYTES, Output, tool};

const MAX_RUNNING: usize = 4;
const MAX_TITLE: usize = 80;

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

    fn info(&self) -> Value {
        let Progress { status, started, duration, .. } = self.progress();
        let elapsed = duration.or(started.map(|started| started.elapsed())).unwrap_or_default();
        json!({ "id": self.id(), "title": self.title, "status": status, "elapsed_seconds": elapsed.as_secs() })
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

    fn find(&self, id: &str) -> Result<Arc<Subagent>> {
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

fn start(parent: &Arc<Agent>, title: String, task: String) -> Result<Arc<Subagent>> {
    let choice = parent.choice().context("Choose a model before starting a subagent.")?;
    let cwd = parent.cwd();
    let session = Session::child(&cwd, &parent.session().folder(), &title);
    let system = prompt::system(&parent.shared.config, &cwd, true);
    let agent = Agent::new(parent.shared.clone(), session, system, Some(choice), Some(Arc::downgrade(parent)));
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
    let agents = parent.subagents.list();
    let mut running = agents.iter().filter(|child| child.progress().status == Status::Running).count();
    for child in agents {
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
        let parent = parent.clone();
        tokio::spawn(async move {
            let outcome = child.agent.run().await;
            child.agent.background.shutdown().await;
            finish(&parent, &child, outcome);
            child.ended.cancel();
        });
    }
}

fn finish(parent: &Arc<Agent>, child: &Arc<Subagent>, outcome: Outcome) {
    let status = {
        let mut state = child.state.lock().unwrap();
        state.status = match &outcome {
            _ if state.stopped => Status::Stopped,
            Outcome::Done if child.agent.final_answer().is_some() => Status::Completed,
            Outcome::Done | Outcome::Cut => Status::Incomplete,
            Outcome::Rejected => Status::Rejected,
            Outcome::Interrupted => Status::Stopped,
            Outcome::Failed(_) => Status::Failed,
        };
        state.duration = Some(state.started.map_or(Duration::ZERO, |started| started.elapsed()));
        state.status
    };
    let result = SubagentResult {
        id: child.id().into(),
        title: child.title.clone(),
        status,
        duration_ms: millis(child.progress().elapsed()),
        answer: answer(&child.agent, status, &outcome),
    };
    parent.subagents.inner().results.push(result);
    start_queued(parent);
    parent.wake();
    parent.emit(Event::Changed);
}

/// What the main agent gets. Anything but a normal end also names the reason and keeps the work done so far.
fn answer(agent: &Agent, status: Status, outcome: &Outcome) -> String {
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

pub fn definition() -> Value {
    tool(
        "subagent",
        "Run a task in a subagent with its own context, the same model, and the same tools except subagents and background tasks.\n\
         Actions:\n\
         - start: needs title and task. Returns an ID at once. The answer arrives by itself in a later message.\n\
         - list: shows your subagents and their status.\n\
         - stop: needs id.\n\
         The subagent does not know this conversation, so the task must contain the goal, the relevant files, and all constraints. \
         You can finish your reply while it runs. Do not poll or wait for it. Up to 4 run at once and others wait their turn.",
        json!({
            "action": { "type": "string", "enum": ["start", "list", "stop"] },
            "title": { "type": "string", "description": "For start: 3 to 5 words, shown to the user." },
            "task": { "type": "string", "description": "For start: the complete task." },
            "id": { "type": "string", "description": "For stop: the ID returned by start." },
        }),
        &["action"],
    )
}

#[derive(Deserialize)]
struct Args {
    action: String,
    title: Option<String>,
    task: Option<String>,
    id: Option<String>,
}

pub fn run(args: Value, context: &tools::Context) -> Result<Output> {
    let args: Args = tools::parse("subagent", args)?;
    let parent = &context.agent;
    match args.action.as_str() {
        "start" => {
            let filled = |text: Option<String>| text.map(|text| text.trim().to_string()).filter(|text| !text.is_empty());
            let task = filled(args.task).context("Provide a task.")?;
            let title = filled(args.title).unwrap_or_else(|| task.lines().next().unwrap_or_default().into());
            let child = start(parent, head_str(&title, MAX_TITLE).into(), task)?;
            Ok(Output::text(format!(
                "Started subagent \"{}\" with ID {}. Its answer will arrive in a later message.",
                child.title,
                child.id()
            )))
        }
        "list" => Ok(Output::json(&parent.subagents.list().iter().map(|child| child.info()).collect())),
        "stop" => {
            let child = parent.subagents.find(&args.id.context("Provide the subagent ID.")?)?;
            let status = child.progress().status;
            if status.is_active() {
                child.stop(parent);
                return Ok(Output::text(format!(
                    "Stopping subagent \"{}\". What it has so far will arrive in a later message.",
                    child.title
                )));
            }
            Ok(Output::text(format!("Subagent \"{}\" had already ended: {}.", child.title, status.name())))
        }
        other => bail!("Unknown action: {other}. Use start, list, or stop."),
    }
}
