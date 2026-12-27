use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use reqwest::Url;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

use crate::config::sai_dir;
use crate::process::exec::Group;
use crate::process::log;
use crate::text::tail_str;
use crate::web::journal;
use crate::web::language::disk::Changes;
use crate::web::language::programs::Program;
use crate::web::language::{Ended, Kind, environment};
use crate::web::work;

/// How long a server stays without a page. A page that is loaded again needs it at once, and some take long to start.
const MAX_IDLE: Duration = Duration::from_secs(600);
/// How much can wait for a slow server before its page has to wait.
const MAX_UNWRITTEN: usize = 1 << 20;
/// How long the last words of a server that has ended can take.
const EXIT_GRACE: Duration = Duration::from_millis(500);
/// More than any message of a server has.
const MAX_MESSAGE: usize = 1 << 30;
/// How much of the name of a part is in the name of its log. The system allows 255 bytes for all of it.
const MAX_NAME: usize = 150;
/// The ID of the only `initialize` that a server gets.
const INITIALIZE: &str = "initialize";

/// The connection of a tab.
pub struct Page {
    pub input: mpsc::Receiver<Value>,
    pub output: mpsc::Sender<Message>,
    pub end: oneshot::Sender<Ended>,
}

pub enum Order {
    Join(Page),
    /// Files have changed on disk.
    Change(Arc<Changes>),
    /// It has to start again, such as for other packages, another environment or another version of its program.
    End,
    /// The user does not want it any more.
    Stop,
}

/// The process of a server for as long as it runs.
#[derive(Clone, Default)]
pub struct Id(Arc<AtomicU32>);

impl Id {
    pub fn get(&self) -> Option<u32> {
        Some(self.0.load(Ordering::Relaxed)).filter(|id| *id > 0)
    }
}

/// What a server starts with.
pub struct Start {
    pub kind: &'static Kind,
    /// None when it is not installed.
    pub program: Option<Program>,
    /// The name of the project and the part that it is for, because several projects can have the same server.
    pub part: PathBuf,
    pub root: PathBuf,
    pub environment: Option<PathBuf>,
}

impl Start {
    fn options(&self) -> Value {
        let mut options = (self.kind.options)();
        if let Some(python) = &self.environment {
            // It counts more than a ty.toml, and than an environment of the terminal.
            options["configuration"] = json!({ "environment": { "python": python } });
        }
        options
    }
}

/// Runs a language server until it ends, has nothing to do or is outdated.
pub async fn run(start: Start, mut orders: mpsc::UnboundedReceiver<Order>, id: Id) {
    let kind = start.kind;
    let project = start.part.iter().next().map(PathBuf::from).unwrap_or_default();
    // The drive of its folder can hang.
    let ended = match work::on_disk(move || Process::start(start)).await {
        Ok(None) => Ended::missing(kind, String::new()),
        Err(error) => Ended::missing(kind, format!("{error:#}")),
        Ok(Some(mut process)) => {
            journal::tell(&project, format!("{} started", kind.name));
            id.0.store(process.child.id().unwrap_or_default(), Ordering::Relaxed);
            let ended = process.serve(&mut orders).await;
            id.0.store(0, Ordering::Relaxed);
            if let Some(page) = process.page.take() {
                let _ = page.end.send(ended.clone());
            }
            ended
        }
    };

    match &ended {
        Ended::Missing { text, .. } if text.is_empty() => {}
        Ended::Missing { text, .. } => journal::warn(Some(&project), format!("{} does not start: {text}", kind.name)),
        Ended::Crashed { text } => journal::warn(Some(&project), format!("{} has crashed: {text}", kind.name)),
        _ => journal::tell(&project, format!("{} ended", kind.name)),
    }

    // A page can have come in the last moment.
    orders.close();
    while let Some(order) = orders.recv().await {
        if let Order::Join(page) = order {
            let _ = page.end.send(ended.clone());
        }
    }
}

/// A server that runs. It knows only one client, which is the page that has it now.
struct Process {
    kind: &'static Kind,
    root: PathBuf,
    options: Value,
    child: Child,
    stdin: ChildStdin,
    unwritten: VecDeque<u8>,
    /// What the server says.
    output: mpsc::Receiver<Value>,
    printed: File,
    /// The answer to `initialize`, which each page gets.
    answer: Option<Value>,
    is_asked: bool,

    page: Option<Page>,
    /// How many pages there have been. This number is a part of the ID of each request.
    pages: usize,
    /// The ID with which the page has sent `initialize`, until it gets the answer.
    asks: Option<Value>,
    /// Whether the page has the answer. Before that, it takes no other message.
    is_ready: bool,
    /// The documents that the page has open.
    documents: BTreeSet<String>,
    /// The last errors of each file, the beginning of all work that goes on, and what is wrong with the project.
    /// The server does not repeat them for the next page.
    told: HashMap<String, Value>,
    /// Since when no page has it.
    left: Instant,
    /// What has changed on disk before the server was ready.
    changes: Vec<Arc<Changes>>,
    _group: Group,
    /// Stands last, because its files have to stay until the group has ended.
    _program: Program,
}

impl Process {
    /// None when its program is not installed.
    fn start(start: Start) -> Result<Option<Self>> {
        let options = start.options();
        let Start { kind, program: Some(program), part, root, .. } = start else { return Ok(None) };
        if kind.has_environments {
            environment::check(&root)?;
        }
        let part = part.to_string_lossy().trim_end_matches('/').replace([' ', '/'], "-");
        let path = sai_dir().join("logs").join(format!("language-{}-{}.log", kind.name, tail_str(&part, MAX_NAME)));
        let (errors, printed) = log::create(&path).context("Cannot write its log")?;
        let mut command = Command::new(&program.path);
        command.args(kind.args).current_dir(&root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(errors.try_clone()?);
        let (mut child, group) = Group::spawn(&mut command).with_context(|| format!("Cannot start {}", program.path.display()))?;
        let (stdin, stdout) = (child.stdin.take().expect("it is piped"), child.stdout.take().expect("it is piped"));
        let (sender, output) = mpsc::channel(1);
        tokio::spawn(read(stdout, errors, sender));
        Ok(Some(Self {
            kind,
            root,
            options,
            child,
            stdin,
            unwritten: VecDeque::new(),
            output,
            printed,
            answer: None,
            is_asked: false,
            page: None,
            pages: 0,
            asks: None,
            is_ready: false,
            documents: BTreeSet::new(),
            told: HashMap::new(),
            left: Instant::now(),
            changes: Vec::new(),
            _group: group,
            _program: program,
        }))
    }

    /// Stands between the server and its page.
    async fn serve(&mut self, orders: &mut mpsc::UnboundedReceiver<Order>) -> Ended {
        loop {
            tokio::select! {
                order = orders.recv() => match order {
                    Some(Order::Join(page)) => self.give_to(page),
                    Some(Order::Change(changes)) if self.answer.is_none() => self.changes.push(changes),
                    Some(Order::Change(changes)) => self.tell_changes(&changes),
                    Some(Order::Stop) => return Ended::Stopped,
                    Some(Order::End) | None => return Ended::Outdated,
                },
                message = async { self.page.as_mut().expect("it is there").input.recv().await },
                    if self.page.is_some() && self.unwritten.len() < MAX_UNWRITTEN => match message {
                        Some(message) => self.hear_page(message).await,
                        None => self.leave(),
                    },
                message = self.output.recv() => match message {
                    Some(message) => self.hear_server(message).await,
                    None => return self.crashed().await,
                },
                written = self.stdin.write(self.unwritten.as_slices().0), if !self.unwritten.is_empty() => match written {
                    Ok(count) => drop(self.unwritten.drain(..count)),
                    Err(_) => return self.crashed().await,
                },
                () = tokio::time::sleep_until(self.left + MAX_IDLE), if self.page.is_none() => return Ended::Outdated,
                _ = self.child.wait() => return self.crashed().await,
            }
        }
    }

    async fn crashed(&mut self) -> Ended {
        // Until then, what it has printed is in the log.
        let rest = async { while self.output.recv().await.is_some() {} };
        let _ = tokio::time::timeout(EXIT_GRACE, rest).await;
        let text = self.printed.try_clone().map(log::end_of).unwrap_or_default();
        let text = if text.is_empty() { "It has ended without a message.".into() } else { text };
        match self.answer {
            Some(_) => Ended::Crashed { text },
            None => Ended::missing(self.kind, text),
        }
    }

    fn give_to(&mut self, page: Page) {
        if let Some(old) = self.page.take() {
            let _ = old.end.send(Ended::Taken);
        }
        self.leave();
        self.page = Some(page);
        self.pages += 1;
    }

    fn leave(&mut self) {
        for uri in std::mem::take(&mut self.documents) {
            self.say("textDocument/didClose", json!({ "textDocument": { "uri": uri } }));
        }
        (self.page, self.asks, self.is_ready, self.left) = (None, None, false, Instant::now());
    }

    fn write(&mut self, message: &Value) {
        let text = message.to_string();
        self.unwritten.extend(format!("Content-Length: {}\r\n\r\n", text.len()).as_bytes());
        self.unwritten.extend(text.as_bytes());
    }

    fn say(&mut self, method: &str, params: Value) {
        self.write(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn tell_changes(&mut self, changes: &Changes) {
        self.say("workspace/didChangeWatchedFiles", json!({ "changes": changes }));
        // rust-analyzer runs cargo only after a file was saved, and clangd reads headers again only then, also for one that is gone.
        let is_own = |uri: &&str| uri.rsplit_once('.').is_some_and(|(_, ending)| self.kind.files.iter().any(|(own, _)| ending == *own));
        if let Some(uri) = changes.iter().filter_map(|change| change["uri"].as_str()).rfind(is_own) {
            self.say("textDocument/didSave", json!({ "textDocument": { "uri": uri } }));
        }
    }

    /// The server hears an ID that names the page, so no answer can reach another one.
    fn own_id(&self, id: &Value) -> Value {
        json!(format!("{} {id}", self.pages))
    }

    async fn hear_page(&mut self, mut message: Value) {
        // All requests of the server were answered here.
        let Some(method) = message["method"].as_str() else { return };
        let uri = || message["params"]["textDocument"]["uri"].as_str().unwrap_or_default().to_string();
        match method {
            "initialize" => {
                self.asks = Some(message["id"].take());
                if !self.is_asked {
                    self.is_asked = true;
                    self.initialize(message["params"].take());
                }
                return self.answer_page().await;
            }
            // The server gets it once, right after its answer.
            "initialized" => return,
            "textDocument/didOpen" => drop(self.documents.insert(uri())),
            "textDocument/didClose" => drop(self.documents.remove(&uri())),
            "$/cancelRequest" => message["params"]["id"] = self.own_id(&message["params"]["id"]),
            _ => {}
        }
        if let Some(id) = message.get("id") {
            message["id"] = self.own_id(id);
        }
        self.write(&message);
    }

    /// The page says what it can do, and only sai knows where the project is.
    fn initialize(&mut self, mut params: Value) {
        let root = uri_of(&self.root);
        params["processId"] = json!(std::process::id());
        params["rootUri"] = json!(root);
        params["workspaceFolders"] = json!([{ "uri": root, "name": self.root.file_name().unwrap_or_default().to_string_lossy() }]);
        params["initializationOptions"] = self.options.take();
        // Then the server asks for its settings, which `answer` has.
        params["capabilities"]["workspace"]["configuration"] = json!(!(self.kind.settings)().is_null());
        self.write(&json!({ "jsonrpc": "2.0", "id": INITIALIZE, "method": "initialize", "params": params }));
    }

    /// Gives the page the answer to `initialize` as soon as both are there, and then what the server has told before.
    async fn answer_page(&mut self) {
        let Some(mut answer) = self.answer.clone().filter(|_| self.asks.is_some()) else { return };
        answer["id"] = self.asks.take().expect("it was looked at above");
        self.is_ready = true;
        self.send(&answer).await;
        for message in self.told.values().cloned().collect::<Vec<_>>() {
            self.send(&message).await;
        }
    }

    async fn send(&self, message: &Value) {
        if let Some(page) = &self.page {
            // Without it, the page is gone, which its input says too.
            let _ = page.output.send(Message::text(message.to_string())).await;
        }
    }

    async fn hear_server(&mut self, mut message: Value) {
        let (id, method) = (message.get("id").cloned(), message["method"].as_str());
        match (id, method) {
            (Some(id), Some(method)) => {
                let is_news = method.ends_with("/refresh");
                let answer = answer(id, method, &message["params"], &(self.kind.settings)());
                self.write(&answer);
                if is_news && self.is_ready {
                    self.send(&json!({ "jsonrpc": "2.0", "method": message["method"], "params": null })).await;
                }
            }
            (None, Some(_)) => {
                self.remember(&message);
                if self.is_ready {
                    self.send(&message).await;
                }
            }
            (Some(Value::String(id)), None) if id == INITIALIZE => {
                self.say("initialized", json!({}));
                self.answer = Some(message);
                for changes in std::mem::take(&mut self.changes) {
                    self.tell_changes(&changes);
                }
                self.answer_page().await;
            }
            (Some(Value::String(id)), None) => {
                let own = id.split_once(' ').filter(|(page, _)| *page == self.pages.to_string());
                if let Some(id) = own.and_then(|(_, id)| serde_json::from_str(id).ok()) {
                    message["id"] = id;
                    self.send(&message).await;
                }
            }
            _ => {}
        }
    }

    fn remember(&mut self, message: &Value) {
        let params = &message["params"];
        let (key, is_over) = match message["method"].as_str() {
            Some("textDocument/publishDiagnostics") => (&params["uri"], params["diagnostics"].as_array().is_none_or(Vec::is_empty)),
            Some("experimental/serverStatus") => (&message["method"], params["health"] == "ok"),
            Some("$/progress") if params["value"]["kind"] != "report" => (&params["token"], params["value"]["kind"] == "end"),
            _ => return,
        };
        let key = key.to_string();
        if is_over {
            self.told.remove(&key);
            return;
        }
        let mut message = message.clone();
        // The next page counts the versions of a document from the start.
        message["params"].as_object_mut().map(|params| params.remove("version"));
        self.told.insert(key, message);
    }
}

/// The answer to a request of the server. The page can do nothing of what they ask for.
fn answer(id: Value, method: &str, params: &Value, settings: &Value) -> Value {
    let result = match method {
        "client/registerCapability" | "client/unregisterCapability" | "window/workDoneProgress/create" => Value::Null,
        // The page hears of these without an ID.
        "workspace/diagnostic/refresh" | "workspace/semanticTokens/refresh" => Value::Null,
        "workspace/configuration" => vec![settings.clone(); params["items"].as_array().map_or(0, Vec::len)].into(),
        _ => return json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } }),
    };
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn uri_of(path: &Path) -> Option<String> {
    Url::from_file_path(path).ok().map(String::from)
}

/// Reads the messages of a server. What is none of them goes to its log.
async fn read(stdout: ChildStdout, mut log: File, messages: mpsc::Sender<Value>) -> Result<()> {
    let mut stdout = BufReader::with_capacity(1 << 16, stdout);
    loop {
        let (mut length, mut line) = (None, String::new());
        loop {
            line.clear();
            if stdout.read_line(&mut line).await? == 0 {
                bail!("The server has ended");
            }
            let header = line.trim_end();
            match header.split_once(": ") {
                _ if header.is_empty() && length.is_some() => break,
                Some((name, value)) if name.eq_ignore_ascii_case("content-length") => length = value.parse().ok(),
                Some((name, _)) if name.eq_ignore_ascii_case("content-type") => {}
                _ => log.write_all(line.as_bytes())?,
            }
        }
        let length = length.unwrap_or_default();
        ensure!(length <= MAX_MESSAGE, "A message is too large");
        let mut body = vec![0; length];
        stdout.read_exact(&mut body).await?;
        messages.send(serde_json::from_slice(&body)?).await?;
    }
}
