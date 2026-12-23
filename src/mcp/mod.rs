mod files;

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use futures_util::StreamExt;
use futures_util::future::join_all;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::oneshot;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::config::{create_private_dir, sai_dir};
use crate::http::{EventLines, client, describe, error_text, event_bytes, header};
use crate::llm::message::{Part, text_of};
use crate::mcp::files::{Definition, Settings};
use crate::process::exec::Group;
use crate::text::{clean, display_path, expand_env, expand_home, head_str, resolve, tail_str};
use crate::tools::{INTERRUPTED, Output};

const PROTOCOL: &str = "2025-06-18";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
const CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// How long requests wait for a server that is still starting.
const FIRST_WAIT: Duration = Duration::from_secs(10);
/// How long an interrupted call waits to tell the server, which may be busy.
const CANCEL_TIMEOUT: Duration = Duration::from_millis(500);
const CLOSE_TIMEOUT: Duration = Duration::from_millis(1000);
/// How much of the log of a failed server its error contains.
const MAX_LOG: usize = 500;
const MAX_NAME: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Connecting,
    Connected,
    Failed(String),
    Disabled,
}

pub struct Tool {
    /// Name on the server.
    pub name: String,
    pub description: String,
    /// What the model gets. None for a tool that is left out.
    pub definition: Option<Value>,
    /// What the server says about it.
    is_read_only: bool,
}

impl Tool {
    /// The name that the model uses.
    fn exposed(&self) -> Option<&str> {
        self.definition.as_ref().map(crate::tools::name_of)
    }
}

struct Server {
    definition: Definition,
    /// The working directory at its start, for a server that belongs to no project.
    cwd: PathBuf,
    status: Mutex<Status>,
    /// Kept when the server dies, so the prompt does not change.
    tools: Mutex<Vec<Arc<Tool>>>,
    connection: tokio::sync::Mutex<Option<Arc<Connection>>>,
    settled: CancellationToken,
    /// Until when requests wait for it.
    deadline: Instant,
    /// Cancelled when the server is no longer needed.
    stopped: CancellationToken,
    /// The problems that the user knows of.
    reported: Mutex<Vec<String>>,
}

pub struct ServerInfo {
    /// The name, or the path of a file that cannot be used.
    pub name: String,
    pub file: PathBuf,
    pub status: Status,
    pub tools: Vec<Arc<Tool>>,
}

/// The MCP servers for the folder of the session.
#[derive(Default)]
pub struct Mcp {
    servers: Mutex<Vec<Arc<Server>>>,
}

impl Mcp {
    /// Reads the `mcp.json` files for a folder. Servers with the same entry keep running, others stop and new ones start.
    /// With `retry`, those that have failed start again too.
    pub fn load(&self, cwd: &Path, retry: bool) {
        self.replace(files::read(cwd), cwd, retry);
    }

    fn replace(&self, definitions: Vec<Definition>, cwd: &Path, retry: bool) {
        let mut servers = self.servers.lock().unwrap();
        let mut old = std::mem::take(&mut *servers);
        let mut new = Vec::new();
        for definition in definitions {
            if let Some(index) = old.iter().position(|server| server.definition == definition && !(retry && server.has_failed())) {
                servers.push(old.swap_remove(index));
            } else {
                let server = Arc::new(Server::new(definition, cwd));
                new.push(server.clone());
                servers.push(server);
            }
        }
        tokio::spawn(async move {
            // A changed server may need the port or the files that the old one still has.
            join_all(old.iter().map(|server| server.stop())).await;
            join_all(new.iter().map(|server| server.start())).await;
        });
    }

    fn list(&self) -> Vec<Arc<Server>> {
        self.servers.lock().unwrap().clone()
    }

    /// Gives servers a short time to start before a request, so that their tools are part of it.
    pub async fn ready(&self, cancel: &CancellationToken) {
        let servers = self.list();
        let settled = join_all(servers.iter().map(|server| tokio::time::timeout_at(server.deadline, server.settled.cancelled())));
        let _ = cancel.run_until_cancelled(settled).await;
    }

    /// Starts a failed server again. Returns when it is connected or has failed once more.
    pub async fn reconnect(&self, name: &str) {
        let Some(server) = self.list().into_iter().find(|server| server.definition.label() == name) else { return };
        {
            let mut status = server.status.lock().unwrap();
            if !matches!(*status, Status::Failed(_)) {
                return;
            }
            *status = Status::Connecting;
        }
        let _ = server.connected().await;
    }

    /// What the user should know about servers that are not as their files want them. Names each server once.
    pub fn problems(&self) -> Vec<String> {
        // One that is connected again is asked when the attempt has ended.
        let is_due = |server: &Arc<Server>| match server.settled.is_cancelled() {
            true => server.status() != Status::Connecting,
            false => server.deadline <= Instant::now(),
        };
        let new = |server: Arc<Server>| {
            let problems = server.problems();
            let last = std::mem::replace(&mut *server.reported.lock().unwrap(), problems.clone());
            if last == problems { Vec::new() } else { problems }
        };
        self.list().into_iter().filter(is_due).flat_map(new).collect()
    }

    /// Waits until every server has connected or failed.
    pub async fn settled(&self) {
        join_all(self.list().iter().map(|server| server.settled.cancelled())).await;
    }

    /// Ends all servers.
    pub async fn close(&self) {
        join_all(self.list().iter().map(|server| server.stop())).await;
    }

    pub fn definitions(&self) -> Vec<Value> {
        self.list().iter().flat_map(|server| server.tools()).filter_map(|tool| tool.definition.clone()).collect()
    }

    pub fn servers(&self) -> Vec<ServerInfo> {
        let info = |server: &Arc<Server>| ServerInfo {
            name: server.definition.label(),
            file: server.definition.file.clone(),
            status: server.status(),
            tools: server.tools(),
        };
        self.list().iter().map(info).collect()
    }

    fn find(&self, name: &str) -> Option<(Arc<Server>, Arc<Tool>)> {
        self.list().into_iter().find_map(|server| {
            let tool = server.tools().into_iter().find(|tool| tool.exposed() == Some(name))?;
            Some((server, tool))
        })
    }

    pub fn is_read_only(&self, name: &str) -> bool {
        self.find(name).is_some_and(|(_, tool)| tool.is_read_only)
    }

    pub async fn call(&self, name: &str, args: Value, cancel: &CancellationToken) -> Result<Output> {
        let (server, tool) = self.find(name).with_context(|| format!("There is no tool named {name}."))?;
        let connection = cancel.run_until_cancelled(server.connected()).await.context(INTERRUPTED)??;
        let params = json!({ "name": tool.name, "arguments": args });
        Ok(to_output(&connection.request("tools/call", params, CALL_TIMEOUT, cancel).await?))
    }
}

impl Server {
    fn new(definition: Definition, cwd: &Path) -> Self {
        let status = match &definition.settings {
            Err(error) => Status::Failed(error.clone()),
            Ok(settings) if settings.disabled => Status::Disabled,
            Ok(_) => Status::Connecting,
        };
        Self {
            definition,
            cwd: cwd.into(),
            status: Mutex::new(status),
            tools: Mutex::default(),
            connection: tokio::sync::Mutex::default(),
            settled: CancellationToken::new(),
            deadline: Instant::now() + FIRST_WAIT,
            stopped: CancellationToken::new(),
            reported: Mutex::default(),
        }
    }

    async fn start(&self) {
        if self.status() == Status::Connecting {
            let _ = self.connected().await;
        }
        self.settled.cancel();
    }

    /// Asks the server to end and kills it when it does not. It never starts again.
    async fn stop(&self) {
        self.stopped.cancel();
        let connection = self.connection.lock().await.take();
        if let Some(Transport::Stdio(pipes)) = connection.as_ref().map(|connection| &connection.transport) {
            pipes.group.signal(libc::SIGTERM);
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, pipes.closed.cancelled()).await;
            // A call that still waits for its answer keeps the connection, which would otherwise do this.
            pipes.group.signal(libc::SIGKILL);
        }
    }

    fn tools(&self) -> Vec<Arc<Tool>> {
        self.tools.lock().unwrap().clone()
    }

    fn has_failed(&self) -> bool {
        matches!(self.status(), Status::Failed(_))
    }

    fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    fn problems(&self) -> Vec<String> {
        let (name, file) = (self.definition.label(), display_path(&self.definition.file));
        match self.status() {
            Status::Disabled => return Vec::new(),
            Status::Connecting => return vec![format!("The MCP server {name} is still starting. Its tools are added when it is ready.")],
            Status::Failed(error) if self.definition.name.is_none() => {
                return vec![format!("The MCP servers in {file} are not available. {error}")];
            }
            Status::Failed(error) => return vec![format!("The MCP server {name} in {file} is not available. {error}")],
            Status::Connected => {}
        }
        let tools = self.tools();
        let problem = |wanted: &String| match tools.iter().find(|tool| tool.name == *wanted) {
            None => Some(format!("The MCP server {name} has no tool named {wanted}.")),
            Some(tool) if tool.definition.is_none() => Some(format!(
                "The tool {wanted} of the MCP server {name} is left out, because model servers do not accept the names of its parameters."
            )),
            Some(_) => None,
        };
        self.wanted_tools().iter().filter_map(problem).collect()
    }

    /// The tools that the entry asks for. Empty means all.
    fn wanted_tools(&self) -> &[String] {
        self.definition.settings.as_ref().map_or(&[], |settings| &settings.tools)
    }

    /// The live connection. Starts the server, also when it has ended since the last call.
    async fn connected(&self) -> Result<Arc<Connection>> {
        let mut slot = self.connection.lock().await;
        if let Some(connection) = slot.as_ref().filter(|connection| connection.is_open()) {
            return Ok(connection.clone());
        }
        let name = self.definition.label();
        let attempt = async {
            let settings = self.definition.settings.as_ref().map_err(|error| anyhow!(error.clone()))?;
            let folder = self.definition.project.as_ref().unwrap_or(&self.cwd);
            let connection = Arc::new(Connection::open(&name, settings, folder).await?);
            let tools = connection.list_tools().await?;
            anyhow::Ok((connection, tools))
        };
        let limited = self.stopped.run_until_cancelled(tokio::time::timeout(CONNECT_TIMEOUT, attempt)).await;
        let limited = limited.with_context(|| format!("The MCP server {name} was stopped."))?;
        let result = limited.unwrap_or_else(|_| Err(anyhow!("It did not answer in time.")));
        match result {
            Ok((connection, tools)) => {
                // No lock is held while the list is built or another lock is taken, because the interface reads both for every frame.
                if self.tools().is_empty() {
                    let described = self.describe(tools);
                    *self.tools.lock().unwrap() = described;
                }
                *self.status.lock().unwrap() = Status::Connected;
                *slot = Some(connection.clone());
                Ok(connection)
            }
            Err(error) => {
                *self.status.lock().unwrap() = Status::Failed(format!("{error:#}"));
                Err(error.context(format!("MCP server {name} is not available")))
            }
        }
    }

    fn describe(&self, tools: Vec<Value>) -> Vec<Arc<Tool>> {
        let server = self.definition.label();
        let wanted_tools = self.wanted_tools();
        let mut described: Vec<Arc<Tool>> = Vec::new();
        for tool in tools {
            let Some(name) = tool["name"].as_str() else { continue };
            let description = tool["description"].as_str().unwrap_or_default();
            let is_wanted = wanted_tools.is_empty() || wanted_tools.iter().any(|wanted| wanted == name);
            let mut schema = if tool["inputSchema"].is_object() { tool["inputSchema"].clone() } else { json!({}) };
            schema["type"] = json!("object");
            if !schema["properties"].is_object() {
                schema["properties"] = json!({});
            }
            // One property name that the model server does not accept would make it refuse every request.
            let is_accepted = schema["properties"].as_object().is_some_and(|properties| properties.keys().all(|name| is_plain_name(name)));
            let mut exposed = exposed_name(&server, name);
            if described.iter().any(|other| other.exposed() == Some(&exposed)) {
                exposed = with_hash(&exposed, name);
            }
            let definition = json!({
                "type": "function",
                "function": { "name": exposed, "description": description, "parameters": schema },
            });
            let definition = (is_wanted && is_accepted).then_some(definition);
            let is_read_only = tool["annotations"]["readOnlyHint"] == true;
            described.push(Arc::new(Tool { name: name.into(), description: description.into(), definition, is_read_only }));
        }
        described.sort_by(|a, b| a.name.cmp(&b.name));
        described
    }
}

/// `mcp__server__tool` with only the characters and length that model servers accept.
fn exposed_name(server: &str, tool: &str) -> String {
    let clean = |c: char| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' };
    let name: String = format!("mcp__{server}__{tool}").chars().map(clean).collect();
    if name.len() <= MAX_NAME { name } else { with_hash(&name, tool) }
}

fn is_plain_name(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// Keeps shortened names apart.
fn with_hash(name: &str, original: &str) -> String {
    let hash = original.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3));
    format!("{}_{:08x}", head_str(name, MAX_NAME - 9), hash as u32)
}

fn to_output(result: &Value) -> Output {
    let mut content = Vec::new();
    for block in result["content"].as_array().into_iter().flatten() {
        content.push(match (block["type"].as_str(), block["data"].as_str()) {
            (Some("text"), _) => Part::text(block["text"].as_str().unwrap_or_default()),
            (Some("image"), Some(data)) => {
                Part::Image { mime: block["mimeType"].as_str().unwrap_or("image/png").into(), data: data.into() }
            }
            (Some("resource"), _) => {
                let resource = &block["resource"];
                let uri = resource["uri"].as_str().unwrap_or_default();
                Part::text(resource["text"].as_str().map_or_else(|| format!("(binary resource {uri} left out)"), String::from))
            }
            (Some("resource_link"), _) => Part::text(block["uri"].as_str().unwrap_or_default()),
            (kind, _) => Part::text(format!("({} content left out)", kind.unwrap_or("unknown"))),
        });
    }
    if content.is_empty() && !result["structuredContent"].is_null() {
        content.push(Part::text(result["structuredContent"].to_string()));
    }
    // One text, because a result can have any number of blocks.
    let text = text_of(&content);
    content.retain(|part| matches!(part, Part::Image { .. }));
    if !text.is_empty() {
        content.insert(0, Part::Text { text });
    }
    Output { is_error: result["isError"] == true, ..Output::parts(content) }
}

/// A session with one server.
pub struct Connection {
    transport: Transport,
    next_id: AtomicU64,
}

enum Transport {
    Stdio(Pipes),
    Http(Http),
}

type Waiting = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

struct Pipes {
    stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
    waiting: Waiting,
    closed: CancellationToken,
    /// Ends the server together with this connection.
    group: Group,
}

struct Http {
    url: String,
    headers: HeaderMap,
    /// Session ID and protocol version from the handshake.
    session: Mutex<HeaderMap>,
}

impl Connection {
    async fn open(name: &str, settings: &Settings, folder: &Path) -> Result<Self> {
        match (&settings.command, &settings.url) {
            (Some(command), _) => {
                let log = sai_dir().join("logs").join(format!("mcp-{}.log", name.replace('/', "_")));
                let pipes = Pipes::spawn(command, settings, folder, &log)?;
                let closed = pipes.closed.clone();
                let connection = Self { transport: Transport::Stdio(pipes), next_id: AtomicU64::new(1) };
                match connection.initialize().await {
                    Err(_) if closed.is_cancelled() => bail!(ended_at_start(&log)),
                    result => result.map(|()| connection),
                }
            }
            (None, Some(url)) => Self::http(&expand_env(url)?, &expand_values(&settings.headers)?).await,
            (None, None) => bail!("It has neither a command nor a url."),
        }
    }

    pub async fn http(url: &str, headers: &BTreeMap<String, String>) -> Result<Self> {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(name.parse::<HeaderName>()?, value.parse::<HeaderValue>()?);
        }
        let transport = Transport::Http(Http { url: url.into(), headers: map, session: Mutex::default() });
        let connection = Self { transport, next_id: AtomicU64::new(1) };
        connection.initialize().await?;
        Ok(connection)
    }

    fn is_open(&self) -> bool {
        match &self.transport {
            Transport::Stdio(pipes) => !pipes.closed.is_cancelled(),
            Transport::Http(_) => true,
        }
    }

    async fn initialize(&self) -> Result<()> {
        let params = json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": { "name": "sai", "version": env!("CARGO_PKG_VERSION") },
        });
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let result = tokio::time::timeout(CONNECT_TIMEOUT, self.exchange(id, "initialize", &params)).await;
        let result = result.ok().context("It did not answer in time.")??;
        if let Transport::Http(http) = &self.transport {
            let version = result["protocolVersion"].as_str().unwrap_or(PROTOCOL);
            http.session.lock().unwrap().insert("mcp-protocol-version", version.parse()?);
        }
        self.notify("notifications/initialized", json!({})).await
    }

    async fn list_tools(&self) -> Result<Vec<Value>> {
        let mut tools = Vec::new();
        let mut params = json!({});
        loop {
            let page = self.request("tools/list", params.clone(), CONNECT_TIMEOUT, &CancellationToken::new()).await?;
            tools.extend(page["tools"].as_array().cloned().unwrap_or_default());
            match page["nextCursor"].as_str().filter(|cursor| !cursor.is_empty()) {
                Some(cursor) if params["cursor"] == cursor => bail!("The server repeats the same page of its tool list."),
                Some(cursor) => params = json!({ "cursor": cursor }),
                None => return Ok(tools),
            }
        }
    }

    pub async fn request(&self, method: &str, params: Value, limit: Duration, cancel: &CancellationToken) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let exchange = async {
            match self.exchange(id, method, &params).await {
                // The server has dropped the session, so start a new one.
                Err(error) if error.is::<SessionExpired>() => {
                    Box::pin(self.initialize()).await?;
                    self.exchange(id, method, &params).await
                }
                result => result,
            }
        };
        let reason = tokio::select! {
            result = exchange => return result,
            _ = tokio::time::sleep(limit) => "The MCP server did not answer in time.",
            _ = cancel.cancelled() => INTERRUPTED,
        };
        let _ = tokio::time::timeout(CANCEL_TIMEOUT, self.notify("notifications/cancelled", json!({ "requestId": id }))).await;
        bail!(reason)
    }

    async fn notify(&self, method: &str, params: Value) -> Result<()> {
        let message = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        match &self.transport {
            Transport::Stdio(pipes) => pipes.write(&message).await,
            Transport::Http(http) => http.post(&message).await.map(drop),
        }
    }

    async fn exchange(&self, id: u64, method: &str, params: &Value) -> Result<Value> {
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let reply = match &self.transport {
            Transport::Stdio(pipes) => pipes.exchange(id, &message).await?,
            Transport::Http(http) => http.exchange(id, &message).await?,
        };
        if let Some(error) = reply.get("error") {
            bail!("{}", error["message"].as_str().map_or_else(|| error.to_string(), String::from));
        }
        Ok(reply["result"].clone())
    }
}

fn expand_values(values: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
    values.iter().map(|(name, value)| Ok((name.clone(), expand_env(value)?))).collect()
}

/// The end of what a server has printed, which mostly says why it ended.
fn ended_at_start(log: &Path) -> String {
    let printed = std::fs::read(log).unwrap_or_default();
    let printed = clean(&String::from_utf8_lossy(&printed));
    let printed = printed.trim();
    let tail = tail_str(printed, MAX_LOG);
    let whole_lines = tail.split_once('\n').filter(|_| tail.len() < printed.len()).map_or(tail, |(_, rest)| rest);
    let place = format!("Log: {}", display_path(log));
    ["It ended at start.", whole_lines, &place].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n")
}

/// The answer to a request from the server. sai offers no features, so only pings succeed.
fn answer(request: &Value) -> Option<Value> {
    let id = request.get("id")?;
    Some(match request["method"].as_str()? {
        "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        _ => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } }),
    })
}

/// Some servers send the ID back as a string.
fn reply_id(message: &Value) -> Option<u64> {
    message["id"].as_u64().or_else(|| message["id"].as_str()?.parse().ok())
}

impl Pipes {
    fn spawn(command: &str, settings: &Settings, folder: &Path, log: &Path) -> Result<Self> {
        log.parent().map_or(Ok(()), create_private_dir)?;
        let command = expand_env(command)?;
        let args = settings.args.iter().map(|arg| expand_env(arg)).collect::<Result<Vec<String>>>()?;
        let mut process = Command::new(expand_home(&command));
        process.args(args).envs(expand_values(&settings.env)?).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(File::create(log)?);
        process.current_dir(resolve(&expand_env(settings.cwd.as_deref().unwrap_or_default())?, folder));
        let (mut child, group) = Group::spawn(&mut process).with_context(|| format!("Cannot run {command}"))?;
        let stdin = Arc::new(tokio::sync::Mutex::new(child.stdin.take().context("no stdin")?));
        let stdout = child.stdout.take().context("no stdout")?;
        let waiting = Waiting::default();
        let closed = CancellationToken::new();

        let (replies, writer, ended) = (waiting.clone(), stdin.clone(), closed.clone());
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            while reader.read_until(b'\n', &mut line).await.is_ok_and(|count| count > 0) {
                let parsed = serde_json::from_str::<Value>(&String::from_utf8_lossy(&line));
                line.clear();
                // Some servers print other text to stdout.
                let Ok(message) = parsed else { continue };
                if let Some(answer) = answer(&message) {
                    let _ = writer.lock().await.write_all(format!("{answer}\n").as_bytes()).await;
                } else if let Some(reply) = reply_id(&message).and_then(|id| replies.lock().unwrap().remove(&id)) {
                    let _ = reply.send(message);
                }
            }
            ended.cancel();
            replies.lock().unwrap().clear();
            let _ = child.wait().await;
        });
        Ok(Self { stdin, waiting, closed, group })
    }

    async fn write(&self, message: &Value) -> Result<()> {
        let mut stdin = self.stdin.lock().await;
        if self.closed.is_cancelled() {
            bail!("The server has ended.");
        }
        // Half a line would spoil the next message, so a write that is given up ends the connection.
        let unfinished = self.closed.clone().drop_guard();
        stdin.write_all(format!("{message}\n").as_bytes()).await?;
        stdin.flush().await?;
        unfinished.disarm();
        Ok(())
    }

    async fn exchange(&self, id: u64, message: &Value) -> Result<Value> {
        let (sender, reply) = oneshot::channel();
        self.waiting.lock().unwrap().insert(id, sender);
        self.write(message).await?;
        reply.await.map_err(|_| anyhow!("The server ended before it answered."))
    }
}

#[derive(Debug)]
struct SessionExpired;

impl std::fmt::Display for SessionExpired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The MCP session has expired.")
    }
}

impl std::error::Error for SessionExpired {}

impl Http {
    async fn post(&self, message: &Value) -> Result<reqwest::Response> {
        let session = self.session.lock().unwrap().clone();
        let has_session = session.contains_key("mcp-session-id");
        let request = client()
            .post(&self.url)
            .headers(self.headers.clone())
            .headers(session)
            .header("accept", "application/json, text/event-stream")
            .json(message);
        let response = request.send().await.map_err(|error| anyhow!(describe(&error)))?;
        let status = response.status().as_u16();
        if status == 404 && has_session {
            self.session.lock().unwrap().clear();
            bail!(SessionExpired);
        }
        if !response.status().is_success() {
            let body = response.text().await.unwrap_or_default();
            bail!(error_text(Some(status), &body, 300));
        }
        if let Some(id) = response.headers().get("mcp-session-id") {
            self.session.lock().unwrap().insert("mcp-session-id", id.clone());
        }
        Ok(response)
    }

    async fn exchange(&self, id: u64, message: &Value) -> Result<Value> {
        let response = self.post(message).await?;
        let kind = header(&response, "content-type").unwrap_or_default();
        if !kind.starts_with("text/event-stream") {
            return response.json().await.context("The server sent an unreadable reply");
        }

        let mut lines = EventLines::default();
        let mut bytes = event_bytes(response);
        while let Some(data) = bytes.next().await {
            for data in lines.push(data?.as_ref()) {
                let Ok(event) = serde_json::from_str::<Value>(&data) else { continue };
                if let Some(answer) = answer(&event) {
                    let _ = self.post(&answer).await;
                } else if reply_id(&event) == Some(id) {
                    return Ok(event);
                }
            }
        }
        bail!("The server closed the connection before it answered.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition(name: &str, url: &str) -> Definition {
        let settings = Settings { url: Some(url.into()), ..Settings::default() };
        Definition { name: Some(name.into()), file: PathBuf::new(), project: None, settings: Ok(settings) }
    }

    #[tokio::test]
    async fn only_servers_with_another_entry_are_replaced() {
        let mcp = Mcp::default();
        mcp.replace(vec![definition("kept", "http://127.0.0.1:1"), definition("changed", "http://127.0.0.1:1")], Path::new("/a"), false);
        let before = mcp.list();
        mcp.replace(vec![definition("changed", "http://127.0.0.1:2"), definition("kept", "http://127.0.0.1:1")], Path::new("/b"), false);
        let after = mcp.list();
        mcp.ready(&CancellationToken::new()).await;

        assert!(Arc::ptr_eq(&before[0], &after[1]) && !Arc::ptr_eq(&before[1], &after[0]));
        assert!(before[1].stopped.is_cancelled() && !before[0].stopped.is_cancelled());
        assert_eq!((mcp.problems().len(), mcp.problems().len()), (2, 0));

        // Another session gives a failed server another try.
        mcp.replace(vec![definition("kept", "http://127.0.0.1:1")], Path::new("/b"), true);
        assert!(!Arc::ptr_eq(&before[0], &mcp.list()[0]));
    }

    #[tokio::test]
    async fn every_request_waits_for_servers_that_are_starting() {
        // Accepts connections and never answers.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mcp = Mcp::default();
        mcp.replace(vec![definition("silent", &format!("http://{}", listener.local_addr().unwrap()))], Path::new("/"), false);

        let interrupted = CancellationToken::new();
        interrupted.cancel();
        mcp.ready(&interrupted).await;
        for _ in 0..2 {
            let waited = tokio::time::timeout(Duration::from_millis(50), mcp.ready(&CancellationToken::new())).await;
            assert!(waited.is_err());
        }
    }
}
