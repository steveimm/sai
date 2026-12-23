use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::Notify;

use crate::agent::Event;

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

    /// The warnings that nobody has read, for the end of sai.
    pub fn take_warnings(&self) -> Vec<String> {
        let warning = |(_, event)| if let Event::Warning(text) = event { Some(text) } else { None };
        self.queue().drain(..).filter_map(warning).collect()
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
