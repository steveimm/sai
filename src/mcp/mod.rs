pub mod files;

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use futures_util::StreamExt;
use futures_util::future::join_all;
use futures_util::stream::FuturesUnordered;
use reqwest::Method;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::oneshot;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::config::{State, sai_dir};
use crate::files::create_private_dir;
use crate::http::{EventLines, TooManyRequests, client, describe, error_text, event_bytes, has_scheme, header, moved, retry_after};
use crate::llm::message::{MAX_IMAGE_BYTES, Part, ToolStatus, image_mime, text_of};
use crate::mcp::files::{Definition, Settings};
use crate::process::exec::Group;
use crate::text::{
    NO_HASH, clean, display_path, expand_env, expand_home, hash, head_str, new_id, parse_json, resolve, single_line, tail_str,
};
use crate::tools::{INTERRUPTED, Output};

const PROTOCOL: &str = "2025-06-18";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
const CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// How long requests wait for a server that is still starting.
const FIRST_WAIT: Duration = Duration::from_secs(10);
/// How long an interrupted call waits to tell the server, which may be busy.
const CANCEL_TIMEOUT: Duration = Duration::from_millis(500);
const CLOSE_TIMEOUT: Duration = Duration::from_millis(1000);
/// How long the last answers of a server that has ended can still be read. Its children may keep the output open.
const EXIT_GRACE: Duration = Duration::from_millis(500);
/// How much of the log of a failed server its error contains.
const MAX_LOG: usize = 500;
const MAX_NAME: usize = 64;
/// How much of a name stays in front of a hash.
const MAX_HEAD: usize = MAX_NAME - 9;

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
    pub is_read_only: bool,
}

impl Tool {
    /// The name that the model uses.
    pub fn exposed(&self) -> Option<&str> {
        self.definition.as_ref().map(crate::tools::name_of)
    }

    /// The first line of the description.
    pub fn summary(&self) -> String {
        single_line(self.description.trim().lines().next().unwrap_or_default())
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
    /// Whether the user can turn it on or off, and whether that is why it is on or off, see `Definition`.
    pub can_switch: bool,
    pub is_chosen: bool,
    /// Whether the model has to load its tools with tool_search.
    pub is_on_demand: bool,
    pub description: String,
    pub tools: Vec<Arc<Tool>>,
}

/// The MCP servers for the folder of the session.
#[derive(Default)]
pub struct Mcp {
    servers: Mutex<Vec<Arc<Server>>>,
    /// Held while servers stop, because the user can turn one off and on again, or quit, in a moment.
    stopping: Arc<tokio::sync::Mutex<()>>,
}

/// The servers with tools on demand in the files for a folder. `Mcp::on_demand` has those that run.
pub fn on_demand(state: &State, cwd: &Path) -> Vec<String> {
    files::on_demand(&files::read(state, cwd))
}

impl Mcp {
    /// Reads the `mcp.json` files for a folder. Servers with the same entry keep running, others stop and new ones start.
    /// With `retry`, those that have failed or ended start again too.
    pub fn load(&self, state: &State, cwd: &Path, retry: bool) {
        self.replace(files::read(state, cwd), cwd, retry);
    }

    fn replace(&self, definitions: Vec<Definition>, cwd: &Path, retry: bool) {
        let mut servers = self.servers.lock().unwrap();
        let mut old = std::mem::take(&mut *servers);
        let mut new = Vec::new();
        for definition in definitions {
            if let Some(index) = old.iter().position(|server| server.definition == definition && !(retry && server.is_down())) {
                servers.push(old.swap_remove(index));
            } else {
                let server = Arc::new(Server::new(definition, cwd));
                new.push(server.clone());
                servers.push(server);
            }
        }
        // At once, because one of them can be about to start.
        old.iter().for_each(|server| server.stopped.cancel());
        let stopping = self.stopping.clone();
        tokio::spawn(async move {
            // A changed server may need the port or the files that the old one still has.
            let stopped = stopping.lock().await;
            join_all(old.iter().map(|server| server.stop())).await;
            drop(stopped);
            join_all(new.iter().map(|server| server.start())).await;
        });
    }

    fn list(&self) -> Vec<Arc<Server>> {
        self.servers.lock().unwrap().clone()
    }

    /// Gives servers a short time to start before a request, so that their tools are part of it.
    /// Of those with tools on demand, only the ones of loaded tools matter.
    pub async fn ready(&self, loaded: &[String], cancel: &CancellationToken) {
        let is_needed = |server: &Arc<Server>| !server.definition.is_on_demand() || loaded.iter().any(|name| server.may_have(name));
        let needed = self.list().into_iter().filter(is_needed).collect();
        let _ = cancel.run_until_cancelled(started(needed)).await;
    }

    /// Gives every server the same short time as `ready`. Then `problems` also knows of those that are slow.
    pub async fn started(&self) {
        started(self.list()).await;
    }

    /// Starts a server again, which also reads its tools again. Returns when it is connected or has failed.
    pub async fn reconnect(&self, name: &str) {
        let (old, new) = {
            let mut servers = self.servers.lock().unwrap();
            let Some(server) = servers.iter_mut().find(|server| server.definition.label() == name) else { return };
            if matches!(server.status(), Status::Connecting | Status::Disabled) {
                return;
            }
            let new = Arc::new(Server::new(server.definition.clone(), &server.cwd));
            (std::mem::replace(server, new.clone()), new)
        };
        let stopped = self.stopping.lock().await;
        old.stop().await;
        drop(stopped);
        new.start().await;
    }

    /// What the user should know about servers that are not as their files want them. Names each server once.
    pub fn problems(&self) -> Vec<String> {
        let is_due = |server: &Arc<Server>| server.settled.is_cancelled() || server.deadline <= Instant::now();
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

    /// Has an item each time another server with tools on demand has connected or failed.
    pub fn settling(&self) -> FuturesUnordered<impl Future<Output = ()> + use<>> {
        let is_open = |server: &Arc<Server>| server.definition.is_on_demand() && !server.settled.is_cancelled();
        self.list().into_iter().filter(is_open).map(|server| server.settled.clone().cancelled_owned()).collect()
    }

    /// Ends all servers, also those that are still stopping.
    pub async fn close(&self) {
        let servers = self.list();
        let _ = tokio::join!(self.stopping.lock(), join_all(servers.iter().map(|server| server.stop())));
    }

    /// The definitions that are part of every request.
    pub fn direct(&self) -> Vec<Value> {
        let direct = self.list().into_iter().filter(|server| !server.definition.is_on_demand());
        direct.flat_map(|server| server.tools()).filter_map(|tool| tool.definition.clone()).collect()
    }

    /// The definitions of loaded tools in the given order. Those whose server is gone are left out.
    pub fn loaded(&self, names: &[String]) -> Vec<Value> {
        let definition = |name: &String| {
            let (server, tool) = self.find(name)?;
            tool.definition.clone().filter(|_| server.definition.is_on_demand())
        };
        names.iter().filter_map(definition).collect()
    }

    /// One line for the model about each server with tools on demand.
    pub fn on_demand(&self) -> Vec<String> {
        files::on_demand(self.list().iter().map(|server| &server.definition))
    }

    /// Whether a tool with this name has to be loaded, also before its server has told which tools it has.
    pub fn is_on_demand(&self, name: &str) -> bool {
        self.list().iter().any(|server| server.definition.is_on_demand() && server.may_have(name))
    }

    /// The servers whose tools tool_search can load.
    pub fn searchable(&self) -> Vec<ServerInfo> {
        self.list().iter().filter(|server| server.definition.is_on_demand()).map(|server| server.info()).collect()
    }

    pub fn servers(&self) -> Vec<ServerInfo> {
        self.list().iter().map(|server| server.info()).collect()
    }

    /// The state of the server with this name.
    pub fn status(&self, name: &str) -> Option<Status> {
        self.list().iter().find(|server| server.definition.label() == name).map(|server| server.status())
    }

    pub fn is_connecting(&self) -> bool {
        self.list().iter().any(|server| server.status() == Status::Connecting)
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
        let params = json!({ "name": tool.name, "arguments": args });
        Ok(to_output(&call_tool(|| server.connected(), params, CALL_TIMEOUT, cancel).await?))
    }
}

/// Calls a tool on the connection that `connected` gives. Calls it again on a new one when the server has dropped the session.
pub async fn call_tool<F: Future<Output = Result<Arc<Connection>>>>(
    connected: impl Fn() -> F,
    params: Value,
    limit: Duration,
    cancel: &CancellationToken,
) -> Result<Value> {
    let attempt = || async {
        let connection = cancel.run_until_cancelled(connected()).await.context(INTERRUPTED)??;
        connection.request("tools/call", params.clone(), limit, cancel).await
    };
    match attempt().await {
        Err(error) if error.is::<SessionExpired>() => attempt().await,
        result => result,
    }
}

/// Waits until each server has connected, has failed or has used up the time that requests give it.
async fn started(servers: Vec<Arc<Server>>) {
    join_all(servers.iter().map(|server| tokio::time::timeout_at(server.deadline, server.settled.cancelled()))).await;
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
            pipes.signal(libc::SIGTERM);
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, pipes.closed.cancelled()).await;
            // A call that still waits for its answer keeps the connection, which would otherwise do this.
            pipes.signal(libc::SIGKILL);
        }
    }

    fn tools(&self) -> Vec<Arc<Tool>> {
        self.tools.lock().unwrap().clone()
    }

    fn info(&self) -> ServerInfo {
        ServerInfo {
            name: self.definition.label(),
            file: self.definition.file.clone(),
            status: self.status(),
            can_switch: self.definition.can_switch,
            is_chosen: self.definition.is_chosen,
            is_on_demand: self.definition.is_on_demand(),
            description: self.definition.description().into(),
            tools: self.tools(),
        }
    }

    /// Whether the name looks like that of one of its tools.
    fn may_have(&self, name: &str) -> bool {
        name.starts_with(head_str(&full_name(&self.definition.label(), ""), MAX_HEAD))
    }

    /// Whether it has failed, or has ended since the last call.
    fn is_down(&self) -> bool {
        let has_ended = || self.connection.try_lock().is_ok_and(|slot| slot.as_ref().is_some_and(|connection| !connection.is_open()));
        matches!(self.status(), Status::Failed(_)) || has_ended()
    }

    fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    fn problems(&self) -> Vec<String> {
        let (name, file) = (self.definition.label(), display_path(&self.definition.file));
        match self.status() {
            Status::Disabled => return Vec::new(),
            Status::Connecting => return vec![format!("The MCP server {name} is still starting. Its tools can be used when it is ready.")],
            Status::Failed(error) if self.definition.name.is_none() => {
                return vec![format!("The MCP servers in {file} are not available. {error}")];
            }
            Status::Failed(error) => return vec![format!("The MCP server {name} in {file} is not available. {error}")],
            Status::Connected => {}
        }
        let tools = self.tools();
        let problem = |wanted: &String| match tools.iter().find(|tool| tool.name == *wanted) {
            None => Some(format!("The MCP server {name} has no tool named {wanted}")),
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
            Connection::open(&name, settings, folder).await
        };
        let limited = self.stopped.run_until_cancelled(tokio::time::timeout(CONNECT_TIMEOUT, attempt)).await;
        let limited = limited.with_context(|| format!("The MCP server {name} was stopped."))?;
        let result = limited.unwrap_or_else(|_| Err(anyhow!("It did not answer in time.")));
        match result {
            Ok((connection, tools)) => {
                let connection = Arc::new(connection);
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
            let schema = plain_schema(&tool["inputSchema"]);
            // One property name that the model server does not accept would make it refuse every request.
            let is_accepted = schema["properties"].as_object().is_some_and(|properties| properties.keys().all(|name| is_plain_name(name)));
            let mut exposed = exposed_name(&server, name);
            if described.iter().any(|other| other.exposed() == Some(&exposed)) {
                exposed = with_hash(&exposed, name);
            }
            // The model would not know whose tool it is when the name does not show it.
            let origin = if exposed.contains(&server) { String::new() } else { format!("\n\nMCP server: {server}") };
            let definition = json!({
                "type": "function",
                "function": { "name": exposed, "description": format!("{description}{origin}"), "parameters": schema },
            });
            let definition = (is_wanted && is_accepted).then_some(definition);
            let is_read_only = tool["annotations"]["readOnlyHint"] == true;
            described.push(Arc::new(Tool { name: name.into(), description: description.into(), definition, is_read_only }));
        }
        described.sort_by(|a, b| a.name.cmp(&b.name));
        described
    }
}

/// `mcp__server__tool` with only the characters that model servers accept. No two servers give the same names.
fn full_name(server: &str, tool: &str) -> String {
    let clean = |name: &str| name.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_");
    let mut name = clean(server);
    // The first `__` has to be the end of this part.
    if name != server || name.contains("__") || name.ends_with('_') {
        name = with_hash(&name, server);
    }
    format!("mcp__{name}__{}", clean(tool))
}

/// The full name, shortened to the length that model servers accept.
fn exposed_name(server: &str, tool: &str) -> String {
    let name = full_name(server, tool);
    if name.len() <= MAX_NAME { name } else { with_hash(&name, &format!("{server} {tool}")) }
}

/// The schema of an object with properties. Many model servers refuse every request in which a tool has alternatives at the top level,
/// so their properties are joined. The MCP server still checks which of them belong together.
fn plain_schema(input: &Value) -> Value {
    // What describes the object, and whether it always applies. Each part is listed once, because definitions can refer to themselves.
    let mut parts = vec![(input, true)];
    let mut next = 0;
    while let Some(&(part, always)) = parts.get(next) {
        next += 1;
        let list = |keyword: &str| part[keyword].as_array().into_iter().flatten();
        let target = part["$ref"].as_str().and_then(|path| input.pointer(path.strip_prefix('#')?));
        let applied = target.into_iter().chain(list("allOf")).map(|found| (found, always));
        for found in applied.chain(list("anyOf").chain(list("oneOf")).map(|found| (found, false))) {
            if !parts.contains(&found) {
                parts.push(found);
            }
        }
    }

    let mut joined: Map<String, Value> = Map::new();
    let mut required: Vec<Value> = Vec::new();
    for (index, (part, always)) in parts.into_iter().enumerate() {
        for name in part["required"].as_array().into_iter().flatten().filter(|_| always) {
            if !required.contains(name) {
                required.push(name.clone());
            }
        }
        // The properties of the schema itself stay as they are.
        for (name, property) in part["properties"].as_object().into_iter().flatten().filter(|_| index > 0) {
            let choices = joined.entry(name).or_insert_with(|| json!([]));
            if let Some(choices) = choices.as_array_mut().filter(|choices| !choices.contains(property)) {
                choices.push(property.clone());
            }
        }
    }

    let mut schema = input.as_object().cloned().unwrap_or_default();
    for keyword in ["allOf", "anyOf", "oneOf", "enum", "not"] {
        schema.remove(keyword);
    }
    if !required.is_empty() {
        schema.insert("required".into(), Value::Array(required));
    }

    let mut properties = schema.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
    for (name, choices) in joined {
        let property =
            if choices.as_array().is_some_and(|choices| choices.len() == 1) { choices[0].clone() } else { json!({ "anyOf": choices }) };
        properties.entry(name).or_insert(property);
    }
    schema.insert("type".into(), json!("object"));
    schema.insert("properties".into(), Value::Object(properties));
    Value::Object(schema)
}

fn is_plain_name(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// Keeps shortened and changed names apart.
fn with_hash(name: &str, original: &str) -> String {
    let hash = hash(NO_HASH, original.as_bytes());
    format!("{}_{:08x}", head_str(name, MAX_HEAD), hash as u32)
}

fn to_output(result: &Value) -> Output {
    let mut content = Vec::new();
    for block in result["content"].as_array().into_iter().flatten() {
        content.push(match (block["type"].as_str(), block["data"].as_str()) {
            (Some("text"), _) => Part::text(block["text"].as_str().unwrap_or_default()),
            (Some("image"), Some(data)) => {
                let mime = block["mimeType"].as_str().unwrap_or("unknown");
                image(data).unwrap_or_else(|| Part::text(format!("({mime} image left out)")))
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
    let mut text = text_of(&content);
    let is_error = result["isError"] == true;
    if is_error && text.is_empty() {
        text = "The call failed without a message.".into();
    }
    content.retain(|part| matches!(part, Part::Image { .. }));
    if !text.is_empty() {
        content.insert(0, Part::Text { text });
    }
    let status = if is_error { ToolStatus::Failed } else { ToolStatus::Completed };
    Output { status, ..Output::parts(content) }
}

/// None for an image that model servers do not accept. It would make them refuse every later request.
fn image(data: &str) -> Option<Part> {
    let data: String = data.split_whitespace().collect();
    let bytes = BASE64_STANDARD.decode(&data).ok().filter(|bytes| bytes.len() as u64 <= MAX_IMAGE_BYTES)?;
    Some(Part::Image { mime: image_mime(&bytes)?.into(), data })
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
    group: Arc<Mutex<Group>>,
}

struct Http {
    url: String,
    headers: HeaderMap,
    /// Session ID and protocol version from the handshake.
    session: Mutex<HeaderMap>,
    /// Cancelled when the server has dropped the session.
    closed: CancellationToken,
}

impl Connection {
    /// Connects to a server and reads its tools.
    async fn open(name: &str, settings: &Settings, folder: &Path) -> Result<(Self, Vec<Value>)> {
        match (&settings.command, &settings.url) {
            (Some(command), _) => {
                let log = sai_dir().join("logs").join(format!("mcp-{}.log", name.replace('/', "_")));
                let (errors, printed) = new_log(&log).with_context(|| format!("Cannot write the log {}", display_path(&log)))?;
                let pipes = Pipes::spawn(command, settings, folder, errors)?;
                let closed = pipes.closed.clone();
                let connection = Self { transport: Transport::Stdio(pipes), next_id: AtomicU64::new(1) };
                let start = async {
                    connection.initialize().await?;
                    connection.list_tools().await
                };
                match start.await {
                    Err(_) if closed.is_cancelled() => bail!(ended_at_start(printed, &log)),
                    result => result.map(|tools| (connection, tools)),
                }
            }
            (None, Some(url)) => {
                let url = expand_env(url)?;
                if !has_scheme(&url) {
                    bail!("Its url must start with http:// or https://");
                }
                let connection = Self::http(&url, &expand_values(&settings.headers)?).await?;
                let tools = connection.list_tools().await?;
                Ok((connection, tools))
            }
            (None, None) => bail!("It has neither a command nor a url."),
        }
    }

    pub async fn http(url: &str, headers: &BTreeMap<String, String>) -> Result<Self> {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            let context = || format!("The header {name} is not valid");
            map.insert(name.parse::<HeaderName>().with_context(context)?, value.parse::<HeaderValue>().with_context(context)?);
        }
        let transport =
            Transport::Http(Http { url: url.into(), headers: map, session: Mutex::default(), closed: CancellationToken::new() });
        let connection = Self { transport, next_id: AtomicU64::new(1) };
        connection.initialize().await?;
        Ok(connection)
    }

    pub fn is_open(&self) -> bool {
        let closed = match &self.transport {
            Transport::Stdio(pipes) => &pipes.closed,
            Transport::Http(http) => &http.closed,
        };
        !closed.is_cancelled()
    }

    async fn initialize(&self) -> Result<()> {
        let params = json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": { "name": "sai", "version": env!("CARGO_PKG_VERSION") },
        });
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let result = self.exchange(id, "initialize", &params).await?;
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

    async fn request(&self, method: &str, params: Value, limit: Duration, cancel: &CancellationToken) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let reason = tokio::select! {
            result = self.exchange(id, method, &params) => return result,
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
        let field = |name: &str| reply.get(name).filter(|value| !value.is_null());
        if let Some(error) = field("error") {
            bail!("{}", error["message"].as_str().map_or_else(|| error.to_string(), String::from));
        }
        field("result").cloned().context("The server sent a reply without a result.")
    }
}

fn expand_values(values: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
    values.iter().map(|(name, value)| Ok((name.clone(), expand_env(value)?))).collect()
}

/// A new file to write to and to read from. It replaces the old one, to which the server of another sai may still write.
fn new_log(path: &Path) -> Result<(File, File)> {
    path.parent().map_or(Ok(()), create_private_dir)?;
    let own = path.with_extension(new_id());
    let files = (File::create(&own)?, File::open(&own)?);
    std::fs::rename(own, path)?;
    Ok(files)
}

/// The end of what a server has printed, which mostly says why it ended.
fn ended_at_start(mut printed: File, log: &Path) -> String {
    let mut bytes = Vec::new();
    let _ = printed.read_to_end(&mut bytes);
    let printed = clean(&String::from_utf8_lossy(&bytes));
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
    fn spawn(command: &str, settings: &Settings, folder: &Path, errors: File) -> Result<Self> {
        let command = expand_env(command)?;
        let args = settings.args.iter().map(|arg| expand_env(arg)).collect::<Result<Vec<String>>>()?;
        let mut process = Command::new(expand_home(&command));
        process.args(args).envs(expand_values(&settings.env)?).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(errors);
        process.current_dir(resolve(&expand_env(settings.cwd.as_deref().unwrap_or_default())?, folder));
        let (mut child, group) = Group::spawn(&mut process).with_context(|| format!("Cannot run {command}"))?;
        let stdin = Arc::new(tokio::sync::Mutex::new(child.stdin.take().context("no stdin")?));
        let stdout = child.stdout.take().context("no stdout")?;
        let waiting = Waiting::default();
        let closed = CancellationToken::new();
        let group = Arc::new(Mutex::new(group));

        let (replies, writer, ended, members) = (waiting.clone(), stdin.clone(), closed.clone(), Arc::downgrade(&group));
        tokio::spawn(async move {
            let read = async {
                let mut reader = BufReader::new(stdout);
                let mut line = Vec::new();
                while reader.read_until(b'\n', &mut line).await.is_ok_and(|count| count > 0) {
                    let parsed = parse_json(&String::from_utf8_lossy(&line));
                    line.clear();
                    // Some servers print other text to stdout.
                    let Ok(message) = parsed else { continue };
                    if let Some(answer) = answer(&message) {
                        let _ = writer.lock().await.write_all(format!("{answer}\n").as_bytes()).await;
                    } else if let Some(reply) = reply_id(&message).and_then(|id| replies.lock().unwrap().remove(&id)) {
                        let _ = reply.send(message);
                    }
                }
            };
            let exit = async {
                let _ = child.wait().await;
                tokio::time::sleep(EXIT_GRACE).await;
            };
            tokio::select! {
                _ = read => {}
                _ = exit => {}
            }
            ended.cancel();
            replies.lock().unwrap().clear();

            let _ = child.wait().await;
            if let Some(group) = members.upgrade() {
                group.lock().unwrap().end();
            }
        });
        Ok(Self { stdin, waiting, closed, group })
    }

    fn signal(&self, signal: i32) {
        self.group.lock().unwrap().signal(signal);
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
        f.write_str("The MCP session has expired")
    }
}

impl Http {
    async fn post(&self, message: &Value) -> Result<reqwest::Response> {
        let session = self.session.lock().unwrap().clone();
        let has_session = session.contains_key("mcp-session-id");
        let request = client(&Method::POST, &self.url)
            .post(&self.url)
            .headers(self.headers.clone())
            .headers(session)
            .header("accept", "application/json, text/event-stream")
            .json(message);
        let response = request.send().await.map_err(|error| anyhow!(describe(&error)))?;
        if let Some(url) = moved(&self.url, &response) {
            // Not the whole address, because it can have a key.
            bail!("The server redirects to another address at {}. Change its url.", url.origin().ascii_serialization());
        }
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let after = retry_after(&response).unwrap_or_default();
            let body = response.text().await.unwrap_or_default();
            let error = anyhow!(error_text(Some(status), &body, 300));
            if status == 429 {
                return Err(error.context(TooManyRequests(after)));
            }
            // The specification asks for 404, but many servers answer with 400.
            let body = body.to_lowercase();
            let is_expired = status == 404 || status == 400 && ["session", "not initialized"].iter().any(|text| body.contains(text));
            if !(has_session && is_expired) {
                return Err(error);
            }
            self.closed.cancel();
            return Err(error.context(SessionExpired));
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
            let address = response.url().origin().ascii_serialization();
            let body = response.text().await.map_err(|error| anyhow!(describe(&error)))?;
            return parse_json(&body).with_context(|| format!("The server at {address} sent an unreadable reply"));
        }

        let mut lines = EventLines::default();
        let mut bytes = event_bytes(response);
        while let Some(data) = bytes.next().await {
            for data in lines.push(data?.as_ref()) {
                let Ok(event) = parse_json(&data) else { continue };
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
    use std::sync::atomic::{AtomicBool, AtomicU32};

    use tokio::io::AsyncReadExt;

    use super::*;

    fn definition(name: &str, url: &str) -> Definition {
        let settings = Settings { url: Some(url.into()), ..Settings::default() };
        let name = Some(name.into());
        Definition { name, file: PathBuf::new(), project: None, settings: Ok(settings), can_switch: true, is_chosen: false }
    }

    #[tokio::test]
    async fn only_servers_with_another_entry_are_replaced() {
        let mcp = Mcp::default();
        mcp.replace(vec![definition("kept", "http://127.0.0.1:1"), definition("changed", "http://127.0.0.1:1")], Path::new("/a"), false);
        let before = mcp.list();
        mcp.replace(vec![definition("changed", "http://127.0.0.1:2"), definition("kept", "http://127.0.0.1:1")], Path::new("/b"), false);
        let after = mcp.list();
        mcp.started().await;

        assert!(Arc::ptr_eq(&before[0], &after[1]) && !Arc::ptr_eq(&before[1], &after[0]));
        assert!(before[1].stopped.is_cancelled() && !before[0].stopped.is_cancelled());
        assert_eq!((mcp.problems().len(), mcp.problems().len()), (2, 0));

        // Another session gives a failed server another try.
        mcp.replace(vec![definition("kept", "http://127.0.0.1:1")], Path::new("/b"), true);
        assert!(!Arc::ptr_eq(&before[0], &mcp.list()[0]));
    }

    #[tokio::test]
    async fn loaded_tools_keep_their_order_and_are_declared_once() {
        let mut servers = vec![definition("notes", "http://127.0.0.1:1")];
        let mcp = Mcp::default();
        let names = |definitions: Vec<Value>| definitions.iter().map(|tool| crate::tools::name_of(tool).to_string()).collect::<Vec<_>>();
        let load = |mcp: &Mcp| {
            let server = &mcp.list()[0];
            *server.tools.lock().unwrap() =
                server.describe(vec![json!({ "name": "add" }), json!({ "name": "find" }), json!({ "name": "list" })]);
            let loaded = ["mcp__notes__find", "mcp__gone__add", "mcp__notes__add"].map(String::from);
            (names(mcp.direct()), names(mcp.loaded(&loaded)))
        };
        mcp.replace(servers.clone(), Path::new("/"), false);
        assert_eq!(load(&mcp), (vec![], vec!["mcp__notes__find".into(), "mcp__notes__add".into()]));

        servers[0].settings.as_mut().unwrap().exposure = files::Exposure::Direct;
        mcp.replace(servers, Path::new("/"), false);
        assert_eq!(load(&mcp), (["add", "find", "list"].map(|name| format!("mcp__notes__{name}")).into(), vec![]));
    }

    #[test]
    fn two_servers_never_give_a_tool_the_same_name() {
        assert_eq!(exposed_name("my_notes", "add"), "mcp__my_notes__add");
        let [first, second] = ["1", "2"].map(|end| format!("a-server-with-a-name-that-leaves-no-room-for-that-of-a-tool-{end}"));
        for (one, other) in [
            (("메모", "add"), ("일정", "add")),
            (("my.notes", "add"), ("my_notes", "add")),
            (("docs", "wiki__search"), ("docs__wiki", "search")),
            (("docs", "_search"), ("docs_", "search")),
            ((first.as_str(), "add"), (second.as_str(), "add")),
        ] {
            assert_ne!(exposed_name(one.0, one.1), exposed_name(other.0, other.1));
        }

        // The model still knows whose tool it is.
        let told = |name: &str| {
            let tools = Server::new(definition(name, ""), Path::new("/")).describe(vec![json!({ "name": "add", "description": "Adds." })]);
            tools[0].definition.as_ref().unwrap()["function"]["description"].as_str().unwrap().to_string()
        };
        assert_eq!((told("메모"), told("notes")), ("Adds.\n\nMCP server: 메모".into(), "Adds.".into()));
    }

    #[tokio::test]
    async fn a_request_waits_only_for_servers_of_declared_tools() {
        // Accepts connections and never answers.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let long = "a-server-with-a-name-that-leaves-no-room-for-that-of-a-tool";
        let mut servers = vec![definition("my.notes", &url), definition(long, &url)];
        let mcp = Mcp::default();
        mcp.replace(servers.clone(), Path::new("/"), false);

        let waits = async |mcp: &Mcp, loaded: &str| {
            let (loaded, cancel) = ([loaded.to_string()], CancellationToken::new());
            tokio::time::timeout(Duration::from_millis(50), mcp.ready(&loaded, &cancel)).await.is_err()
        };
        assert!(!waits(&mcp, "mcp__other__add").await);
        assert!(waits(&mcp, &exposed_name("my.notes", "add")).await);
        assert!(waits(&mcp, &exposed_name(long, "add")).await);

        servers[0].settings.as_mut().unwrap().exposure = files::Exposure::Direct;
        mcp.replace(servers, Path::new("/"), false);
        assert!(waits(&mcp, "mcp__other__add").await);
        let interrupted = CancellationToken::new();
        interrupted.cancel();
        mcp.ready(&[], &interrupted).await;
    }

    /// Serves MCP over HTTP. `reply` turns the method, the message and its session ID into a whole response.
    async fn serve(reply: impl Fn(&str, &Value, u32) -> String + Send + Sync + 'static) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let mut stream = BufReader::new(stream);
                let (mut line, mut length, mut session) = (String::new(), 0, 0);
                while stream.read_line(&mut line).await.unwrap() > 2 {
                    match line.trim().split_once(": ") {
                        Some(("content-length", value)) => length = value.parse().unwrap(),
                        Some(("mcp-session-id", value)) => session = value.parse().unwrap(),
                        _ => {}
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                stream.read_exact(&mut body).await.unwrap();
                let message: Value = serde_json::from_slice(&body).unwrap();
                stream.write_all(reply(message["method"].as_str().unwrap(), &message, session).as_bytes()).await.unwrap();
            }
        });
        url
    }

    fn response(status: u16, session: u32, body: &str) -> String {
        let length = body.len();
        format!("HTTP/1.1 {status} x\r\nmcp-session-id: {session}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}")
    }

    #[tokio::test]
    async fn a_server_can_say_how_long_it_takes_no_more_requests() {
        for (header, seconds) in [("retry-after: 90\r\n", 90), ("", 0)] {
            let url = serve(move |_, _, _| format!("HTTP/1.1 429 x\r\n{header}content-length: 4\r\nconnection: close\r\n\r\nfull")).await;
            let error = Connection::http(&url, &BTreeMap::new()).await.map(drop).unwrap_err();
            assert_eq!(error.downcast_ref::<TooManyRequests>().unwrap().0, Duration::from_secs(seconds));
            assert!(format!("{error:#}").ends_with("HTTP 429: full"), "{error:#}");
        }
    }

    #[tokio::test]
    async fn a_dropped_session_is_replaced_once_and_also_after_a_failed_try() {
        #[derive(Default)]
        struct Sessions {
            started: AtomicU32,
            /// Sessions up to this one are gone.
            dropped: AtomicU32,
            is_down: AtomicBool,
        }
        let sessions = Arc::new(Sessions::default());
        let state = sessions.clone();
        let url = serve(move |method, message, session| {
            let result = match method {
                "initialize" if state.is_down.load(Ordering::Relaxed) => return response(503, 0, "starting"),
                "initialize" => {
                    let session = state.started.fetch_add(1, Ordering::Relaxed) + 1;
                    return response(200, session, &json!({ "id": message["id"], "result": {} }).to_string());
                }
                _ if session == 0 => return response(400, 0, "a session is needed"),
                _ if session <= state.dropped.load(Ordering::Relaxed) => {
                    return match session {
                        1 => response(404, 0, "Not Found"),
                        2 => response(400, 0, "Bad Request: No valid session ID provided"),
                        _ => response(400, 0, "Bad Request: Server not initialized"),
                    };
                }
                "tools/list" => json!({ "tools": [{ "name": "add" }] }),
                _ => json!({ "content": [{ "type": "text", "text": "added" }] }),
            };
            response(200, session, &json!({ "id": message["id"], "result": result }).to_string())
        })
        .await;

        let mcp = Mcp::default();
        mcp.replace(vec![definition("notes", &url)], Path::new("/"), false);
        mcp.settled().await;
        let cancel = CancellationToken::new();
        let call = async || mcp.call("mcp__notes__add", json!({}), &cancel).await.map(|output| output.content);
        let added = vec![Part::text("added")];

        sessions.dropped.store(1, Ordering::Relaxed);
        let (first, second) = tokio::join!(call(), call());
        assert_eq!((first.unwrap(), second.unwrap()), (added.clone(), added.clone()));
        assert_eq!(sessions.started.load(Ordering::Relaxed), 2);

        sessions.dropped.store(2, Ordering::Relaxed);
        sessions.is_down.store(true, Ordering::Relaxed);
        assert!(format!("{:#}", call().await.unwrap_err()).contains("HTTP 503: starting"));
        assert!(mcp.list()[0].is_down());
        sessions.is_down.store(false, Ordering::Relaxed);
        assert_eq!(call().await.unwrap(), added);

        sessions.dropped.store(3, Ordering::Relaxed);
        assert_eq!(call().await.unwrap(), added);

        // The user can also start one again that works.
        mcp.reconnect("notes").await;
        assert_eq!(sessions.started.load(Ordering::Relaxed), 5);
        assert_eq!(call().await.unwrap(), added);
    }

    #[tokio::test]
    async fn a_server_that_has_ended_gets_its_new_tools_with_the_next_retry() {
        let folder = std::env::temp_dir().join(format!("sai-mcp-ended-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder.join("server.sh");
        // It ends once it has told which tools it has.
        let write = |tool: &str| {
            let reply = |id: u32, result: Value| format!("read -r line; echo '{}'\n", json!({ "id": id, "result": result }));
            let lines = [reply(1, json!({})), "read -r line\n".into(), reply(2, json!({ "tools": [{ "name": tool }] }))];
            std::fs::write(&program, lines.concat()).unwrap();
        };
        let mut server = definition("dev", "");
        let settings = Settings { command: Some("sh".into()), args: vec![program.display().to_string()], ..Settings::default() };
        server.settings = Ok(settings);

        let mcp = Mcp::default();
        let mut tools = Vec::new();
        for (tool, retry) in [("add", false), ("find", false), ("find", true)] {
            write(tool);
            mcp.replace(vec![server.clone()], &folder, retry);
            mcp.settled().await;
            let running = mcp.list()[0].clone();
            tools.push(running.tools()[0].name.clone());
            let connection = running.connection.lock().await.clone().unwrap();
            let Transport::Stdio(pipes) = &connection.transport else { panic!("not started with a command") };
            pipes.closed.cancelled().await;
        }
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(tools, ["add", "add", "find"]);
    }

    #[tokio::test]
    async fn a_server_that_changes_quickly_starts_after_the_old_one_has_ended_and_none_is_killed() {
        let folder = std::env::temp_dir().join(format!("sai-mcp-twice-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        // The folder stands for a port, which only one process can have.
        let script = "mkdir port || exit 1
            trap 'sleep 0.3; rmdir port; exit' TERM
            read -r line; echo '{\"id\":1,\"result\":{}}'; read -r line
            read -r line; echo '{\"id\":2,\"result\":{\"tools\":[]}}'
            while :; do sleep 0.05; done";
        let mut server = definition("dev", "");
        server.settings = Ok(Settings { command: Some("sh".into()), args: vec!["-c".into(), script.into()], ..Settings::default() });
        let mut off = server.clone();
        off.settings.as_mut().unwrap().disabled = true;

        let mcp = Mcp::default();
        mcp.replace(vec![server.clone()], &folder, false);
        mcp.settled().await;
        let switch = async || {
            mcp.replace(vec![off.clone()], &folder, false);
            mcp.replace(vec![server.clone()], &folder, false);
        };
        switch().await;
        mcp.settled().await;
        let switched = mcp.status("dev");
        tokio::join!(mcp.reconnect("dev"), switch());
        mcp.settled().await;
        let reconnected = mcp.status("dev");

        // It is turned off, and sai ends while it is stopping.
        mcp.replace(vec![off.clone()], &folder, false);
        tokio::task::yield_now().await;
        mcp.close().await;
        let was_killed = folder.join("port").exists();
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!((switched, reconnected, was_killed), (Some(Status::Connected), Some(Status::Connected), false));
    }

    #[tokio::test]
    async fn only_a_reply_with_a_result_is_a_success() {
        for (reply, expected) in [
            (json!({ "result": {}, "error": null }), None),
            (json!({ "status": "ok" }), Some("The server sent a reply without a result.")),
            (json!([]), Some("The server sent a reply without a result.")),
            (json!({ "error": { "message": "Too busy." } }), Some("Too busy.")),
        ] {
            let url = serve(move |_, _, _| response(200, 1, &reply.to_string())).await;
            let error = Connection::http(&url, &BTreeMap::new()).await.err().map(|error| format!("{error:#}"));
            assert_eq!(error.as_deref(), expected);
        }
    }

    /// A server in JavaScript that shortens a text can cut an emoji in two.
    #[tokio::test]
    async fn a_result_with_half_of_an_emoji_arrives_over_every_connection() {
        let result = |method: &str| match method {
            "initialize" => "{}",
            "tools/list" => r#"{"tools":[{"name":"read"}]}"#,
            _ => r#"{"content":[{"type":"text","text":"Nice \ud83d"}]}"#,
        };
        let body = move |id: &Value, method: &str| format!(r#"{{"id":{id},"result":{}}}"#, result(method));
        let json = serve(move |method, message, _| response(200, 1, &body(&message["id"], method))).await;
        let events = serve(move |method, message, _| {
            let head = "HTTP/1.1 200 x\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
            format!("{head}data: {}\n\n", body(&message["id"], method))
        })
        .await;
        let reply = |id: u32, method: &str| format!("read -r line; printf '%s\\n' '{}'\n", body(&json!(id), method));
        let script = [reply(1, "initialize"), "read -r line\n".into(), reply(2, "tools/list"), reply(3, "tools/call")].concat();
        let mut pipes = definition("pipes", "");
        pipes.settings = Ok(Settings { command: Some("sh".into()), args: vec!["-c".into(), script], ..Settings::default() });

        let mcp = Mcp::default();
        mcp.replace(vec![definition("json", &json), definition("events", &events), pipes], Path::new("/"), false);
        mcp.settled().await;
        for name in ["json", "events", "pipes"] {
            let (tool, cancel) = (exposed_name(name, "read"), CancellationToken::new());
            let output = tokio::time::timeout(Duration::from_secs(10), mcp.call(&tool, json!({}), &cancel)).await;
            let output = output.expect(name).unwrap();
            assert_eq!(output.content, [Part::text("Nice \u{fffd}")], "{name}");
        }
    }

    #[test]
    fn alternatives_at_the_top_of_a_schema_are_joined() {
        let schema = json!({
            "type": "object",
            "properties": { "note": { "type": "string" } },
            "required": ["note"],
            "anyOf": [
                { "properties": { "kind": { "const": "id" }, "id": { "type": "integer" } }, "required": ["kind", "id"] },
                { "$ref": "#/$defs/address" },
                { "required": ["note"] },
            ],
            "not": { "required": ["other"] },
            "$defs": { "address": { "properties": { "kind": { "const": "url" }, "note": {} } } },
        });
        let expected = json!({
            "type": "object",
            "properties": {
                "note": { "type": "string" },
                "kind": { "anyOf": [{ "const": "id" }, { "const": "url" }] },
                "id": { "type": "integer" },
            },
            "required": ["note"],
            "$defs": { "address": { "properties": { "kind": { "const": "url" }, "note": {} } } },
        });
        assert_eq!(plain_schema(&schema), expected);

        // All parts of allOf apply, and alternatives can be in each other or refer to themselves.
        let schema = json!({
            "allOf": [
                { "properties": { "repo": {} }, "required": ["repo"] },
                { "anyOf": [{ "properties": { "id": {} }, "required": ["id"] }, { "$ref": "#/$defs/page" }] },
                { "$ref": "#/$defs/titled" },
            ],
            "required": ["repo"],
            "$defs": {
                "page": { "oneOf": [{ "properties": { "url": {} } }, { "$ref": "#/$defs/page" }] },
                "titled": { "allOf": [{ "properties": { "title": {} }, "required": ["title"] }] },
            },
        });
        let plain = plain_schema(&schema);
        assert_eq!(plain["properties"], json!({ "repo": {}, "id": {}, "url": {}, "title": {} }));
        assert_eq!(plain["required"], json!(["repo", "title"]));
        assert_eq!(plain_schema(&Value::Null), json!({ "type": "object", "properties": {} }));
    }

    #[test]
    fn a_failed_call_without_text_says_so() {
        let failed = |content: Value| to_output(&json!({ "content": content, "isError": true })).content;
        assert_eq!(failed(json!([])), [Part::text("The call failed without a message.")]);
        assert_eq!(failed(json!([{ "type": "text", "text": "Quota used up." }])), [Part::text("Quota used up.")]);
    }

    #[tokio::test]
    async fn errors_do_not_show_the_key_in_an_address() {
        for reply in [String::new(), response(200, 1, "no JSON")] {
            let url = serve(move |_, _, _| reply.clone()).await;
            let error = Connection::http(&format!("{url}/mcp?key=secret"), &BTreeMap::new()).await.err().unwrap();
            let error = format!("{error:#}");
            assert!(error.contains(&url) && !error.contains("secret"), "{error}");
        }
    }

    #[test]
    fn only_images_that_model_servers_accept_are_kept() {
        let png = b"\x89PNG and more";
        let encoded = BASE64_STANDARD.encode(png);
        let image = |mime: &str, data: &str| json!({ "type": "image", "mimeType": mime, "data": data });
        let blocks = [
            image("image/jpg", &format!("{}\n{}", &encoded[..8], &encoded[8..])),
            image("image/svg+xml", "PHN2Zz4="),
            image("image/png", "?"),
        ];
        assert_eq!(
            to_output(&json!({ "content": blocks })).content,
            [
                Part::text("(image/svg+xml image left out)\n(image/png image left out)"),
                Part::Image { mime: "image/png".into(), data: encoded },
            ]
        );
    }
}
