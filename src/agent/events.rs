use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use tokio::sync::{Notify, oneshot};

use crate::agent::Outcome;
use crate::diff::DiffLine;
use crate::llm::message::ToolResult;
use crate::session::Entry;

pub enum Event {
    /// What the main agent has written to a subagent that does not run. Its entry follows when the subagent runs and reads it.
    Task(String),
    /// The subagent has ended and will not read the tasks that waited.
    TasksDropped,
    /// Brings the values from the start of the run, because the whole answer can have arrived before this is read.
    RunStarted {
        started: Instant,
        /// `Agent::generated` at that time.
        generated: u64,
    },
    RunEnded {
        outcome: Outcome,
    },
    /// The recap has ended, which is no run and can happen during one.
    RecapEnded {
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
    /// Claude Code took back the response that was arriving.
    Retract,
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
    /// Something was not done. The error of a run comes with its last message.
    Error(String),
    /// It goes on, but not as the user would expect.
    Warning(String),
}

/// The attempt that comes next, when it starts and why the last one has failed.
pub type Retry = (u32, Instant, String);

/// Who wants to make a call.
#[derive(Default, PartialEq)]
pub enum Caller {
    #[default]
    Main,
    /// A subagent with this title.
    Subagent(String),
    Side,
}

/// A question for the user. Dropping `reply` counts as cancelled.
pub struct Approval {
    pub caller: Caller,
    /// The folder of a subagent, when that is not the one of the main agent.
    pub folder: Option<PathBuf>,
    pub tool: String,
    pub arguments: Map<String, Value>,
    /// The file that is changed or the folder of a new subagent, when the path in the arguments leads to it through a link.
    pub real_path: Option<PathBuf>,
    /// What a file change would do.
    pub preview: Vec<DiffLine>,
    pub reason: Option<String>,
    /// How long it waits on screen without any input of the user.
    pub limit: Option<Duration>,
    pub reply: oneshot::Sender<Answer>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Answer {
    Allow,
    Reject,
    /// The user has done nothing until `Approval::limit`.
    Missing,
}

/// Events that were not read yet, each with the ID of its agent. All clones share them.
#[derive(Clone, Default)]
pub struct Events(Arc<Inner>);

#[derive(Default)]
struct Inner {
    queue: Mutex<VecDeque<(String, Event)>>,
    added: Notify,
}

impl Events {
    fn queue(&self) -> MutexGuard<'_, VecDeque<(String, Event)>> {
        self.0.queue.lock().unwrap()
    }

    /// Adds an event. A live value takes the place of the previous one,
    /// so that the queue does not grow with each of them while nobody reads it, for example while an editor is open.
    pub fn send(&self, agent: &str, event: Event) {
        let mut queue = self.queue();
        if event.is_live()
            && let Some(previous) = queue.iter().rposition(|(id, other)| id == agent && event.replaces(other))
        {
            queue.remove(previous);
        }
        queue.push_back((agent.into(), event));
        drop(queue);
        self.0.added.notify_one();
    }

    pub fn try_recv(&self) -> Option<(String, Event)> {
        self.queue().pop_front()
    }

    pub async fn recv(&self) -> (String, Event) {
        loop {
            if let Some(event) = self.try_recv() {
                return event;
            }
            self.0.added.notified().await;
        }
    }
}

impl Event {
    /// Whether it holds everything so far instead of what is new.
    fn is_live(&self) -> bool {
        matches!(self, Self::Draft { .. } | Self::ToolProgress { .. })
    }

    fn replaces(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Draft { index, .. }, Self::Draft { index: other, .. }) => index == other,
            (Self::ToolProgress { id, .. }, Self::ToolProgress { id: other, .. }) => id == other,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_live_value_waits_to_be_read() {
        let events = Events::default();
        let draft = |index, arguments: &str| Event::Draft { index, name: "write".into(), arguments: arguments.into() };
        let progress = |id: &str, output: &str| Event::ToolProgress { id: id.into(), output: output.into() };
        for part in ["a", "ab", "abc"] {
            events.send("main", draft(0, part));
            events.send("main", Event::Text(part.into()));
            events.send("main", draft(1, part));
            events.send("child", draft(0, part));
            events.send("main", progress("x", part));
            events.send("main", progress("y", part));
        }

        let read = std::iter::from_fn(|| events.try_recv()).map(|(agent, event)| match event {
            Event::Draft { index, arguments, .. } => format!("{agent} {index} {arguments}"),
            Event::ToolProgress { id, output } => format!("{agent} {id} {output}"),
            Event::Text(text) => text,
            _ => unreachable!(),
        });
        assert_eq!(read.collect::<Vec<_>>(), ["a", "ab", "main 0 abc", "abc", "main 1 abc", "child 0 abc", "main x abc", "main y abc"]);
    }
}
