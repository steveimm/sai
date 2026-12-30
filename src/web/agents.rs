use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use hyper::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio_util::task::TaskTracker;

use crate::browser::Info;
use crate::text::new_id;
use crate::web::api::{Failure, Nothing};
use crate::web::tab::ToPage;
use crate::web::terminal::pane::{Pane, Program};

/// A running sai. Its ID stays the same through /new, /resume and /cd.
#[derive(Clone, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Agent {
    id: String,
    folder: String,
    name: String,
    #[serde(skip)]
    pane: Arc<Pane>,
    /// Before the first start, count the tabs that can still start this agent.
    #[serde(skip)]
    waiting: usize,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CloseAgent {
    id: String,
}

/// All agents of this server, independent of the folders still open in the editor.
pub struct Agents {
    program: PathBuf,
    /// A fresh prefix after a restart, and no reuse of IDs while the server runs.
    prefix: String,
    next: AtomicU64,
    open: watch::Sender<Vec<Agent>>,
    running: TaskTracker,
}

/// The agent of a tab. A tab with an expired ID has an ended pane and can still choose an agent.
pub struct Attached {
    agents: Arc<Agents>,
    id: String,
    pub pane: Arc<Pane>,
}

impl Agents {
    pub fn new() -> Result<Self> {
        let program = std::env::current_exe().context("Cannot find the program of sai")?;
        Ok(Self { program, prefix: new_id(), next: AtomicU64::new(1), open: watch::Sender::default(), running: TaskTracker::new() })
    }

    pub fn watch(&self) -> watch::Receiver<Vec<Agent>> {
        self.open.subscribe()
    }

    pub fn attach(self: &Arc<Self>, folder: &Path, wanted: Option<String>) -> Attached {
        let mut found = None;
        self.open.send_if_modified(|open| {
            if self.running.is_closed() {
                return false;
            }
            if let Some(id) = wanted {
                if let Some(agent) = open.iter_mut().find(|agent| agent.id == id) {
                    if agent.waiting > 0 {
                        agent.waiting += 1;
                    }
                    found = Some((id, agent.pane.clone()));
                }
            } else {
                let id = format!("{}-{}", self.prefix, self.next.fetch_add(1, Ordering::Relaxed));
                let pane = self.pane(folder, id.clone());
                open.push(Agent {
                    id: id.clone(),
                    folder: folder.display().to_string(),
                    name: String::new(),
                    pane: pane.clone(),
                    waiting: 1,
                });
                found = Some((id, pane));
            }
            false
        });
        let (id, pane) = found.unwrap_or_else(|| {
            let pane = self.pane(folder, String::new());
            pane.close();
            (String::new(), pane)
        });
        Attached { agents: self.clone(), id, pane }
    }

    fn pane(self: &Arc<Self>, folder: &Path, id: String) -> Arc<Pane> {
        let agents = Arc::downgrade(self);
        let report = move |info: Option<Info>| {
            let Some(agents) = agents.upgrade() else { return };
            agents.open.send_if_modified(|open| {
                let Some(index) = open.iter().position(|agent| agent.id == id) else { return false };
                if let Some(info) = info {
                    let agent = &mut open[index];
                    if agent.name == info.name && agent.folder == info.folder {
                        return false;
                    }
                    (agent.name, agent.folder) = (info.name, info.folder);
                } else {
                    open.remove(index);
                }
                true
            });
        };
        let program = Program::Sai(self.program.clone(), Arc::new(report));
        Arc::new(Pane::new(folder, program, self.running.clone()))
    }

    /// Once closed, no pending start can race the wait for the last process.
    pub async fn end(&self) {
        self.open.send_modify(|open| {
            self.running.close();
            for agent in open.drain(..) {
                agent.pane.close();
            }
        });
        self.running.wait().await;
    }
}

impl Attached {
    pub fn start(&self, tab: usize, is_dark: bool) {
        self.agents.open.send_if_modified(|open| {
            let Some(agent) = open.iter_mut().find(|agent| agent.id == self.id && agent.waiting > 0) else { return false };
            agent.waiting = 0;
            self.pane.start(tab, is_dark);
            true
        });
    }

    /// The tab gets its own ID even before the first start, so that a reload can go on with it.
    pub fn owner(&self, open: &[Agent]) -> ToPage {
        let found = open.iter().find(|agent| agent.id == self.id);
        let (id, folder) = found.map(|agent| (agent.id.clone(), agent.folder.clone())).unwrap_or_default();
        ToPage::Sai { id, folder }
    }
}

impl Drop for Attached {
    fn drop(&mut self) {
        // A started agent goes on without tabs. One that never started was never shown in the list.
        self.agents.open.send_if_modified(|open| {
            if let Some(index) = open.iter().position(|agent| agent.id == self.id && agent.waiting > 0) {
                open[index].waiting -= 1;
                if open[index].waiting == 0 {
                    open.remove(index);
                }
            }
            false
        });
    }
}

pub fn list(open: &[Agent]) -> ToPage {
    ToPage::Agents { agents: open.iter().filter(|agent| agent.waiting == 0).cloned().collect() }
}

pub fn close(agents: &Agents, CloseAgent { id }: CloseAgent) -> Result<Nothing, Failure> {
    let stopped = agents.open.send_if_modified(|open| {
        let Some(index) = open.iter().position(|agent| agent.id == id && agent.waiting == 0) else { return false };
        open.remove(index).pane.close();
        true
    });
    if stopped { Ok(Nothing {}) } else { Err(Failure::new(StatusCode::NOT_FOUND, "This agent has ended.")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_waiting_agent_lives_only_while_a_tab_can_still_start_it() {
        let agents = Arc::new(Agents::new().unwrap());
        let first = agents.attach(Path::new("/a"), None);
        let id = first.id.clone();
        let second = agents.attach(Path::new("/b"), Some(id.clone()));
        assert!(Arc::ptr_eq(&first.pane, &second.pane));
        drop(first);
        let open = agents.watch();
        assert!(matches!(list(&open.borrow()), ToPage::Agents { agents } if agents.is_empty()));
        assert!(matches!(second.owner(&open.borrow()), ToPage::Sai { folder, .. } if folder == "/a"));

        drop(second);
        assert!(open.borrow().is_empty());
        let stale = agents.attach(Path::new("/b"), Some(id.clone()));
        assert!(stale.id.is_empty());
        let next = agents.attach(Path::new("/a"), None);
        assert_ne!(next.id, id);

        agents.end().await;
        assert!(open.borrow().is_empty());
        assert!(agents.attach(Path::new("/a"), None).id.is_empty());
    }
}
