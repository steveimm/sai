use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use hyper::body::Bytes;
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::llm::message::MAX_IMAGE_BYTES;
use crate::web::agents::{self, Agent};
use crate::web::files::watch::{self as disk, Shown};
use crate::web::git::Git;
use crate::web::journal::Visit;
use crate::web::project::Project;
use crate::web::server::Server;
use crate::web::terminal::Shell;
use crate::web::terminal::pane::Terminal;
use crate::web::terminal::pty::Size;

/// Before the login, anyone can send something.
const LOGIN_TIME: Duration = Duration::from_secs(5);
const MAX_LOGIN: usize = 1 << 10;
/// Enough for a large text that is pasted into sai.
const MAX_MESSAGE: usize = 16 << 20;
/// How often both sides show that they are still there. The page waits twice as long, see `SILENCE` in web/src/server.ts.
pub const SIGN_OF_LIFE: Duration = Duration::from_secs(10);
/// How long a message to a tab can take.
const SEND_TIME: Duration = Duration::from_secs(20);

/// What a tab says, also to a terminal, which has a WebSocket of its own. The keys come as binary messages.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum FromPage {
    /// Comes first, and nothing follows it before the answer.
    Login { token: String },
    /// Which files and folders the page shows, and whether anyone can see it.
    Show { paths: Vec<String>, is_visible: bool },
    /// The user has turned to the terminal of this tab, or its size has changed.
    Use { size: Size },
    /// The colors of the page. Comes before the first `Use`, and when they change.
    Colors { is_dark: bool },
    /// The user has pasted an image of this size, which follows as binary messages, unless it is too large.
    /// 0 stands for neither an image nor a text.
    Image { bytes: usize },
    /// The user has sent this from the text field below sai. Empty stands for the draft in the input box of sai.
    Message { text: String },
    /// Starts a new agent or the shell of a new terminal.
    Start,
    /// The page has shown so much more of the output of a terminal.
    Read { bytes: usize },
}

/// What a tab hears, also from a terminal. The output comes as binary messages.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum ToPage {
    Terminal(Terminal),
    /// The running agents of this server, also those with no tab.
    Agents {
        agents: Vec<Agent>,
    },
    /// Which agent the tab shows and its working directory. Both are empty after it ends.
    Sai {
        id: String,
        folder: String,
    },
    /// The terminal starts anew with the next output, which is an old one. Nobody waits for answers to the questions in it.
    Again,
    /// All terminals of the project besides that of sai. Comes at the start and when they change.
    Terminals {
        terminals: Vec<Shell>,
    },
    /// These files and folders have changed since the page has heard of them.
    Changed {
        paths: Vec<String>,
    },
    Git {
        state: Option<Git>,
    },
    /// Whether the folder itself is still there.
    Folder {
        exists: bool,
    },
    /// The user has closed the folder. This is the last message.
    Closed,
    /// An announced image or a message is there. The page cannot see when what it sends has left its computer.
    Received,
    /// Comes regularly, because a page cannot see a ping.
    Alive,
}

impl ToPage {
    pub fn message(&self) -> Message {
        Message::text(serde_json::to_string(self).expect("these types have only text as keys"))
    }
}

pub type Stream = TokioIo<Upgraded>;

async fn open(stream: Stream, max_size: usize) -> WebSocketStream<Stream> {
    let config = WebSocketConfig::default().max_message_size(Some(max_size)).max_frame_size(Some(max_size));
    WebSocketStream::from_raw_socket(stream, Role::Server, Some(config)).await
}

/// Sends a message to a page, which can be gone or read nothing.
pub async fn send(sink: &mut SplitSink<WebSocketStream<Stream>, Message>, message: Message) -> Result<()> {
    Ok(tokio::time::timeout(SEND_TIME, sink.send(message)).await??)
}

/// Waits for the token, which comes as the first message. What the tab sends behind it is lost, so it has to wait for an answer.
pub async fn login(server: &Server, stream: Stream) -> Result<WebSocketStream<Stream>> {
    let mut socket = open(stream, MAX_LOGIN).await;
    let first = tokio::time::timeout(LOGIN_TIME, socket.next()).await?.context("The tab is gone")??;
    match serde_json::from_str(first.to_text()?)? {
        FromPage::Login { token } if server.is_token(&token) => Ok(open(socket.into_inner(), MAX_MESSAGE).await),
        _ => bail!("The login has failed"),
    }
}

/// An image that is on its way from a page.
struct Image {
    bytes: usize,
    data: Vec<u8>,
}

impl Image {
    fn add(&mut self, data: &[u8]) -> Result<()> {
        ensure!(data.len() <= self.bytes - self.data.len(), "The image is larger than announced");
        self.data.extend_from_slice(data);
        Ok(())
    }

    /// The page does not send one that is too large.
    fn is_complete(&self) -> bool {
        self.data.len() == self.bytes || self.bytes as u64 > MAX_IMAGE_BYTES
    }
}

#[derive(Deserialize)]
pub struct Kept {
    /// Without an ID, the tab gets a new agent in the folder of this project.
    sai: Option<String>,
}

/// Talks to one tab until it is gone.
pub async fn talk(server: Arc<Server>, project: Arc<Project>, Kept { sai }: Kept, stream: Stream) -> Result<()> {
    let (mut sink, mut source) = login(&server, stream).await?.split();
    let _visit = Visit::new(project.folder());
    let attached = server.agents.attach(project.folder(), sai);
    let pane = &attached.pane;
    let (tab, first, mut output) = pane.join();
    let mut agents = server.agents.watch();
    let snapshot = |open: &[Agent]| (attached.owner(open).message(), agents::list(open).message());
    let (mut owner, list) = snapshot(&agents.borrow_and_update());
    for message in first.into_iter().chain([owner.clone(), list]) {
        send(&mut sink, message).await?;
    }
    let (shown, on_shown) = watch::channel(Shown::default());
    let (sender, mut news) = mpsc::channel(8);
    tokio::spawn(disk::run(project.clone(), on_shown, sender));

    let mut terminals = project.terminals.watch();
    terminals.mark_changed();
    let mut signs = tokio::time::interval(SIGN_OF_LIFE);
    let (mut is_alive, mut has_dark) = (true, true);
    let mut image: Option<Image> = None;
    loop {
        let message = tokio::select! {
            // A tab that is too slow has missed something. It connects again and then gets a full picture.
            message = output.recv() => message?,
            () = project.closed() => {
                send(&mut sink, ToPage::Closed.message()).await?;
                return Ok(sink.close().await?);
            }
            Some(news) = news.recv() => news.message(),
            Ok(()) = agents.changed() => {
                let (next, list) = snapshot(&agents.borrow_and_update());
                if owner != next {
                    owner = next;
                    send(&mut sink, owner.clone()).await?;
                }
                list
            }
            Ok(()) = terminals.changed() => ToPage::Terminals { terminals: terminals.borrow_and_update().shells.clone() }.message(),
            message = source.next() => {
                let message = message.context("The tab is gone")??;
                // A pong waits behind an image that is on its way.
                is_alive = true;
                match message {
                    Message::Binary(data) => match &mut image {
                        Some(image) => image.add(&data)?,
                        None => pane.write(tab, data),
                    },
                    Message::Text(text) => match serde_json::from_str(&text)? {
                        FromPage::Show { paths, is_visible } => drop(shown.send_replace(Shown { paths, is_visible })),
                        FromPage::Use { size } => pane.give_to(tab, size, has_dark),
                        FromPage::Colors { is_dark } => {
                            has_dark = is_dark;
                            pane.recolor(tab, is_dark);
                        }
                        FromPage::Image { bytes } => {
                            ensure!(image.is_none(), "The image before this one is not complete");
                            image = Some(Image { bytes, data: Vec::new() });
                        }
                        // Without an answer, the page keeps the text.
                        FromPage::Message { text } => {
                            if pane.send(text) {
                                send(&mut sink, ToPage::Received.message()).await?;
                            }
                        }
                        FromPage::Start => attached.start(tab, has_dark),
                        FromPage::Login { .. } | FromPage::Read { .. } => bail!("This is not for sai"),
                    },
                    Message::Close(_) => return Ok(()),
                    _ => {}
                }
                let Some(image) = image.take_if(|image| image.is_complete()) else { continue };
                pane.paste(tab, image.bytes, &image.data);
                ToPage::Received.message()
            }
            _ = signs.tick() => {
                ensure!(std::mem::take(&mut is_alive), "The tab does not answer");
                send(&mut sink, Message::Ping(Bytes::new())).await?;
                ToPage::Alive.message()
            }
        };
        send(&mut sink, message).await?;
    }
}
