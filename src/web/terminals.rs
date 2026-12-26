use std::sync::Arc;

use anyhow::{Result, anyhow, ensure};
use futures_util::{SinkExt, StreamExt};
use hyper::StatusCode;
use hyper::body::Bytes;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

use crate::text::new_id;
use crate::web::api::{Failure, Nothing};
use crate::web::pane::{Pane, Program, shell};
use crate::web::project::Project;
use crate::web::server::Server;
use crate::web::tab::{self, FromPage, SEND_TIME, SIGN_OF_LIFE, Stream, ToPage};

/// How much output can be on its way to a page, in bytes. Then the page is too slow and misses some.
const MAX_UNREAD: usize = 512 << 10;
/// With less than this, the page has caught up. It confirms what it has read in smaller steps, see `CONFIRM_AFTER` in web/src/shell.tsx.
const CAUGHT_UP: usize = 64 << 10;

/// A terminal with the shell of the user.
#[derive(Clone, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Shell {
    id: String,
    /// The program in front, which is the shell itself when no other one runs.
    name: String,
    #[serde(skip)]
    pane: Arc<Pane>,
}

/// The terminals of a project. They go on without a page, and each one is here until nothing of it runs any more.
pub struct Terminals {
    open: Arc<watch::Sender<Vec<Shell>>>,
}

impl Default for Terminals {
    fn default() -> Self {
        Self { open: Arc::new(watch::Sender::default()) }
    }
}

impl Terminals {
    pub fn watch(&self) -> watch::Receiver<Vec<Shell>> {
        self.open.subscribe()
    }

    fn find(&self, id: &str) -> Result<Arc<Pane>, Failure> {
        let shell = self.open.borrow().iter().find(|shell| shell.id == id).map(|shell| shell.pane.clone());
        shell.ok_or_else(|| Failure::new(StatusCode::NOT_FOUND, "This terminal has ended."))
    }

    /// Closes a terminal, which leaves the list when its programs have ended.
    fn close(&self, id: &str, pane: &Pane) {
        if !pane.close() {
            self.open.send_modify(|open| open.retain(|shell| shell.id != id));
        }
    }

    pub fn close_all(&self) {
        let open = self.open.borrow().clone();
        for shell in open {
            self.close(&shell.id, &shell.pane);
        }
    }

    /// Closes all of them and waits until nothing is left.
    pub async fn end(&self) {
        self.close_all();
        let _ = self.watch().wait_for(Vec::is_empty).await;
    }
}

/// Adds a terminal. Its shell starts with the first tab that shows it, because only then its size is known.
pub async fn start(project: Arc<Project>, _: Nothing) -> Result<Shell, Failure> {
    let id = new_id();
    let (open, own_id) = (project.terminals.open.clone(), id.clone());
    let report = move |name: Option<String>| {
        open.send_modify(|open| match name {
            Some(name) => open.iter_mut().filter(|shell| shell.id == own_id).for_each(|shell| shell.name.clone_from(&name)),
            None => open.retain(|shell| shell.id != own_id),
        });
    };
    let name = shell().file_name().unwrap_or_default().to_string_lossy().into_owned();
    let shell = Shell { id, name, pane: Arc::new(Pane::new(project.folder(), Program::Shell(Box::new(report)))) };
    project.terminals.open.send_modify(|open| open.push(shell.clone()));
    Ok(shell)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CloseTerminal {
    id: String,
    /// Whether to close it also when a program runs in it.
    is_sure: bool,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Closed {
    /// The program that runs in it, for which it was not closed.
    running: Option<String>,
}

pub async fn close(project: Arc<Project>, CloseTerminal { id, is_sure }: CloseTerminal) -> Result<Closed, Failure> {
    let pane = project.terminals.find(&id)?;
    let running = if is_sure { None } else { pane.name().await };
    if running.is_none() {
        project.terminals.close(&id, &pane);
    }
    Ok(Closed { running })
}

#[derive(Deserialize)]
pub struct Named {
    pub id: String,
}

/// Connects a tab to a terminal until the tab is gone. The keys and the output are binary messages.
pub async fn talk(server: Arc<Server>, project: Arc<Project>, id: String, stream: Stream) -> Result<()> {
    let (mut sink, mut source) = tab::login(&server, stream).await?.split();
    let pane = project.terminals.find(&id).map_err(|failure| anyhow!(failure.error))?;
    let (tab, mut picture, mut output) = pane.join();
    let (mut unread, mut is_behind, mut is_alive) = (0, false, true);
    let mut signs = tokio::time::interval(SIGN_OF_LIFE);
    loop {
        // What the page has missed comes from the end of the output, so no program waits for a slow page.
        let [size, past] = picture;
        unread += past.len();
        for message in [size, ToPage::Again.message(), past] {
            tokio::time::timeout(SEND_TIME, sink.send(message)).await??;
        }

        while !is_behind || unread > CAUGHT_UP {
            let message = tokio::select! {
                message = output.recv(), if !is_behind => match message {
                    Ok(message) if unread <= MAX_UNREAD || !message.is_binary() => message,
                    _ => {
                        is_behind = true;
                        continue;
                    }
                },
                () = project.closed() => return Ok(sink.close().await?),
                message = source.next() => {
                    match message.ok_or_else(|| anyhow!("The tab is gone"))?? {
                        Message::Binary(keys) => pane.write(tab, keys),
                        Message::Text(text) => match serde_json::from_str(&text)? {
                            FromPage::Use { size } => pane.give_to(tab, size, true),
                            FromPage::Start => pane.start(tab, true),
                            FromPage::Read { bytes } => unread = unread.saturating_sub(bytes),
                            _ => return Err(anyhow!("This is not for a terminal")),
                        },
                        Message::Pong(_) => is_alive = true,
                        Message::Close(_) => return Ok(()),
                        _ => {}
                    }
                    continue;
                }
                _ = signs.tick() => {
                    ensure!(std::mem::take(&mut is_alive), "The tab does not answer");
                    Message::Ping(Bytes::new())
                }
            };
            if message.is_binary() {
                unread += message.len();
            }
            tokio::time::timeout(SEND_TIME, sink.send(message)).await??;
        }
        (picture, output) = pane.catch_up();
        is_behind = false;
    }
}
