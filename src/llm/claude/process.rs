use std::collections::{HashMap, VecDeque};
use std::fs;
use std::future::Future;
use std::io::Write;
use std::mem::ManuallyDrop;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use regex::{Captures, Regex};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::task::JoinHandle;

use crate::process::exec::Group;
use crate::text::{new_id, tail_str};

const PROGRAM: &str = "claude";
/// sai is a server of tools for Claude Code, which puts `mcp__sai__` in front of their names.
const SERVER: &str = "sai";
const START_TIMEOUT: Duration = Duration::from_secs(30);
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(2);
/// How much of its standard error is kept for the message when it ends.
const MAX_ERROR: usize = 1000;
/// Without this, other sessions of Claude Code can put messages into the conversation.
const SETTINGS: &str = r#"{"crossSessionInbound":"refuse"}"#;
/// The services that some users have in place of an account. All of their variables have such a name in them.
const SERVICES: [&str; 6] = ["BEDROCK", "MANTLE", "VERTEX", "FOUNDRY", "AWS", "GOOGLE"];
/// The most that a result can have, see also `convert::tools`.
const MAX_RESULT_TOKENS: &str = "200000";
/// The ID of the requests for the usage, whose answers come as events.
pub const USAGE: &str = "usage";
/// The level at which the model does not think. Claude Code has a flag of its own for it.
pub const OFF: &str = "off";

/// How to start Claude Code.
pub struct Launch<'a> {
    pub model: &'a str,
    pub level: &'a str,
    pub system: &'a str,
    pub cwd: &'a Path,
    /// In the format of MCP.
    pub tools: Vec<Value>,
    pub resume: Option<Resume<'a>>,
    /// Whether another process can continue the conversation later.
    pub is_saved: bool,
}

/// The message after which an earlier session goes on.
pub struct Resume<'a> {
    pub session: &'a str,
    pub message: &'a str,
    /// Leaves the session itself as it is, because messages after this one are still needed.
    pub is_copied: bool,
}

/// A running Claude Code that only talks to the model. All tools are those of sai, which runs them itself.
/// It ends when this is dropped, also while it still starts.
pub struct Process {
    program: ManuallyDrop<Program>,
    /// Events that came while something else was awaited.
    early: VecDeque<Value>,
    errors: Arc<Mutex<String>>,
    /// Ends when all of its standard error has been read.
    read_errors: JoinHandle<()>,
    pub tools: Vec<Value>,
    /// Calls that wait for a result, by the ID of the call. Claude Code makes the calls of one response one after the other.
    calls: HashMap<String, Call>,
    /// Results of calls that it has not made yet.
    results: HashMap<String, Value>,
}

/// What stays until Claude Code has ended.
struct Program {
    child: Child,
    /// When sai ends first and drops this, it is not killed.
    group: ManuallyDrop<Group>,
    input: ChildStdin,
    events: UnboundedReceiver<Value>,
}

impl Program {
    async fn wait(mut self) {
        let _ = tokio::time::timeout(EXIT_TIMEOUT, self.child.wait()).await;
        drop(ManuallyDrop::into_inner(self.group));
    }
}

impl Drop for Process {
    /// Lets it write everything to its session and end by itself, which takes about a second. When it is killed, it leaves files behind.
    fn drop(&mut self) {
        // SAFETY: Nothing uses it after this.
        let program = unsafe { ManuallyDrop::take(&mut self.program) };
        program.group.signal(libc::SIGTERM);
        if let Ok(runtime) = Handle::try_current() {
            runtime.spawn(program.wait());
        }
    }
}

/// The two IDs that the answer to a call needs.
struct Call {
    request: Value,
    id: Value,
}

impl Process {
    /// Also returns what it says about itself, such as its models. That needs no request to a model.
    pub async fn start(launch: Launch<'_>) -> Result<(Self, Value)> {
        // Other users can see arguments, and a long one is refused.
        let system = SystemFile::new(launch.system)?;
        let mut command = Command::new(PROGRAM);
        command.args(arguments(&launch, &system.0)).current_dir(launch.cwd);
        set_environment(&mut command);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let (mut child, group) = Group::spawn(&mut command).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound if launch.cwd.is_dir() => anyhow!(NOT_INSTALLED),
            _ => anyhow!("Cannot start Claude Code in {}: {error}", launch.cwd.display()),
        })?;

        let input = child.stdin.take().context("Claude Code has no standard input")?;
        let (sender, events) = unbounded_channel();
        let mut lines = BufReader::new(child.stdout.take().context("Claude Code has no standard output")?).lines();
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                // Everything else is not for programs.
                let Some(event) = parse(&line) else { continue };
                if sender.send(event).is_err() {
                    break;
                }
            }
        });
        let errors = Arc::new(Mutex::new(String::new()));
        let (kept, mut stderr) = (errors.clone(), child.stderr.take().context("Claude Code has no standard error")?);
        let read_errors = tokio::spawn(async move {
            let mut bytes = [0; 4096];
            while let Ok(length @ 1..) = stderr.read(&mut bytes).await {
                let mut kept = kept.lock().unwrap();
                kept.push_str(&String::from_utf8_lossy(&bytes[..length]));
                *kept = tail_str(&kept, MAX_ERROR).into();
            }
        });

        let (early, calls, results) = Default::default();
        let program = ManuallyDrop::new(Program { child, group: ManuallyDrop::new(group), input, events });
        let mut process = Self { program, early, errors, read_errors, tools: launch.tools, calls, results };
        let answer = process.control(json!({ "subtype": "initialize", "hooks": null }), START_TIMEOUT).await?;
        Ok((process, answer))
    }

    pub async fn write(&mut self, message: &Value) -> Result<()> {
        let written = self.program.input.write_all(format!("{message}\n").as_bytes()).await;
        if written.is_err() || self.program.input.flush().await.is_err() {
            bail!(self.ended().await);
        }
        Ok(())
    }

    /// The next event that is not about tools. Fails when the process has ended.
    pub async fn next(&mut self) -> Result<Value> {
        loop {
            let event = match self.early.pop_front() {
                Some(event) => event,
                None => self.receive().await?,
            };
            if event["type"] != "control_request" {
                return Ok(event);
            }
        }
    }

    /// Whether another answer has begun since the last one. Nobody asked for that, so its session has more than sai knows.
    pub async fn has_gone_on(&mut self) -> Result<bool> {
        while let Ok(event) = self.program.events.try_recv() {
            if event["type"] == "control_request" {
                self.serve(&event).await?;
            }
            self.early.push_back(event);
        }
        Ok(self.early.iter().any(|event| event["event"]["type"] == "message_start"))
    }

    /// The next event of any kind. Requests of Claude Code are answered at once.
    async fn receive(&mut self) -> Result<Value> {
        let Some(event) = self.program.events.recv().await else { bail!(self.ended().await) };
        if event["type"] == "control_request" {
            self.serve(&event).await?;
        }
        Ok(event)
    }

    /// Asks Claude Code itself for something, and not the model.
    pub async fn control(&mut self, request: Value, limit: Duration) -> Result<Value> {
        let id = new_id();
        self.write(&json!({ "type": "control_request", "request_id": id, "request": request })).await?;
        let is_answer = |event: &Value| event["type"] == "control_response" && event["response"]["request_id"] == id.as_str();
        let event = within(limit, self.wait_for(is_answer)).await?;
        let answer = &event["response"];
        match answer["error"].as_str() {
            Some(error) => bail!("Claude Code: {error}"),
            None => Ok(answer["response"].clone()),
        }
    }

    /// Asks for what the session has cost. No model is asked for that, and the answer comes between the other events.
    pub async fn ask_usage(&mut self) -> Result<()> {
        self.write(&json!({ "type": "control_request", "request_id": USAGE, "request": usage_request() })).await
    }

    /// The same, but waits for the answer.
    pub async fn usage(&mut self) -> Result<Value> {
        self.control(usage_request(), REPLY_TIMEOUT).await
    }

    /// Adds the tools that it does not have yet to the end of the conversation, so everything before them stays valid.
    pub async fn add_tools(&mut self, mut tools: Vec<Value>) -> Result<()> {
        tools.retain(|tool| self.tools.iter().all(|known| known["name"] != tool["name"]));
        if tools.is_empty() {
            return Ok(());
        }
        self.tools.extend(tools);
        let changed = json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" });
        let request = json!({ "subtype": "mcp_message", "server_name": SERVER, "message": changed });
        self.write(&json!({ "type": "control_request", "request_id": new_id(), "request": request })).await?;
        let has_read = |event: &Value| event["request"]["message"]["method"] == "tools/list";
        within(REPLY_TIMEOUT, self.wait_for(has_read)).await?;
        Ok(())
    }

    /// The first event of a certain kind that came while something else was awaited.
    pub fn take_early(&mut self, is_wanted: impl Fn(&Value) -> bool) -> Option<Value> {
        let index = self.early.iter().position(is_wanted)?;
        self.early.remove(index)
    }

    /// The first new event of a certain kind. The others stay for `next`.
    pub async fn wait_for(&mut self, is_wanted: impl Fn(&Value) -> bool) -> Result<Value> {
        loop {
            let event = self.receive().await?;
            if is_wanted(&event) {
                return Ok(event);
            }
            self.early.push_back(event);
        }
    }

    /// Gives the result of a call in the format of MCP, now or when Claude Code makes the call.
    pub async fn give(&mut self, id: &str, result: Value) -> Result<()> {
        match self.calls.remove(id) {
            Some(call) => self.answer(&call, result).await,
            None => {
                self.results.insert(id.into(), result);
                Ok(())
            }
        }
    }

    async fn answer(&mut self, call: &Call, result: Value) -> Result<()> {
        let message = json!({ "jsonrpc": "2.0", "id": call.id, "result": result });
        self.reply(&call.request, json!({ "subtype": "success", "response": { "mcp_response": message } })).await
    }

    async fn reply(&mut self, request: &Value, mut response: Value) -> Result<()> {
        response["request_id"] = request.clone();
        self.write(&json!({ "type": "control_response", "response": response })).await
    }

    async fn serve(&mut self, event: &Value) -> Result<()> {
        let (request, message) = (&event["request"], &event["request"]["message"]);
        if request["subtype"] != "mcp_message" {
            let error = format!("sai does not support {}.", request["subtype"]);
            return self.reply(&event["request_id"], json!({ "subtype": "error", "error": error })).await;
        }

        let call = Call { request: event["request_id"].clone(), id: message["id"].clone() };
        let result = match message["method"].as_str() {
            Some("initialize") => json!({
                "protocolVersion": message["params"]["protocolVersion"],
                "capabilities": { "tools": { "listChanged": true } },
                "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") },
            }),
            Some("tools/list") => json!({ "tools": self.tools }),
            Some("tools/call") => {
                let id = message["params"]["_meta"]["claudecode/toolUseId"].as_str().unwrap_or_default();
                match self.results.remove(id) {
                    Some(result) => result,
                    None => {
                        self.calls.insert(id.into(), call);
                        return Ok(());
                    }
                }
            }
            _ => json!({}),
        };
        self.answer(&call, result).await
    }

    /// Why the process has ended.
    async fn ended(&mut self) -> String {
        let ended = async {
            let _ = (&mut self.read_errors).await;
            self.program.child.wait().await
        };
        let status = tokio::time::timeout(EXIT_TIMEOUT, ended).await;
        let status = status.ok().and_then(Result::ok).map_or_else(String::new, |status| format!(" ({status})"));
        match self.errors.lock().unwrap().trim() {
            "" => format!("Claude Code has ended{status}."),
            errors => format!("Claude Code has ended{status}: {errors}"),
        }
    }
}

/// Reads a line of its output. JavaScript also writes half of a surrogate pair as an escape, which `serde_json` refuses.
fn parse(line: &str) -> Option<Value> {
    // An escaped backslash, a whole pair, or a half.
    static ESCAPE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\\\|\\u[dD][89abAB][[:xdigit:]]{2}\\u[dD][c-fC-F][[:xdigit:]]{2}|(?<half>\\u[dD][89a-fA-F][[:xdigit:]]{2})").unwrap()
    });
    let repaired = |escape: &Captures| if escape.name("half").is_some() { r"\ufffd".into() } else { escape[0].to_string() };
    serde_json::from_str(line).or_else(|_| serde_json::from_str(&ESCAPE.replace_all(line, repaired))).ok()
}

fn usage_request() -> Value {
    json!({ "subtype": "get_usage", "skip_behaviors": true })
}

/// Waits for something that Claude Code does itself, without a model.
pub async fn within<T>(limit: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(limit, work).await.unwrap_or_else(|_| bail!("Claude Code does not respond."))
}

pub const NOT_SIGNED_IN: &str = "Claude Code is not signed in. Run `claude auth login` in a terminal.";
const NOT_INSTALLED: &str = "Claude Code is not installed, or its program `claude` is not in PATH. See https://code.claude.com/docs.";

/// Fails when Claude Code is not installed or nobody is signed in.
pub async fn check_login() -> Result<()> {
    let mut command = Command::new(PROGRAM);
    command.args(["auth", "status", "--json"]).stdin(Stdio::null()).kill_on_drop(true);
    set_environment(&mut command);
    let output = match tokio::time::timeout(START_TIMEOUT, command.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => bail!(NOT_INSTALLED),
        Ok(Err(error)) => return Err(error).context("Cannot start Claude Code"),
        Err(_) => bail!("Claude Code does not respond."),
    };
    let status: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    if status["loggedIn"] == false {
        bail!(NOT_SIGNED_IN);
    }
    Ok(())
}

fn arguments(launch: &Launch, system: &Path) -> Vec<String> {
    let servers = json!({ "mcpServers": { SERVER: { "type": "sdk", "name": SERVER } } }).to_string();
    let mut arguments: Vec<String> = ["-p", "--verbose", "--include-partial-messages"].map(String::from).into();
    let mut set = |flag: &str, value: &str| arguments.extend([flag.to_string(), value.to_string()]);
    set("--input-format", "stream-json");
    set("--output-format", "stream-json");
    set("--model", launch.model);
    match launch.level {
        "" => {}
        OFF => set("--thinking", "disabled"),
        level => set("--effort", level),
    }
    set("--thinking-display", "summarized");
    set("--system-prompt-file", &system.display().to_string());

    // Nothing but the tools of sai, and none of the settings, hooks and commands of the user.
    set("--tools", "");
    set("--setting-sources", "");
    set("--settings", SETTINGS);
    set("--mcp-config", &servers);
    set("--allowedTools", &format!("mcp__{SERVER}"));
    set("--permission-mode", "dontAsk");
    if let Some(Resume { session, message, .. }) = &launch.resume {
        set("--resume", session);
        set("--resume-session-at", message);
    }
    let is_copied = launch.resume.as_ref().is_some_and(|resume| resume.is_copied || !launch.is_saved);
    let flags = [
        ("--strict-mcp-config", true),
        ("--disable-slash-commands", true),
        ("--fork-session", is_copied),
        ("--no-session-persistence", !launch.is_saved),
    ];
    arguments.extend(flags.iter().filter(|(_, is_set)| *is_set).map(|(flag, _)| flag.to_string()));
    arguments
}

fn set_environment(command: &mut Command) {
    // When Claude Code has started sai, its variables describe that session.
    let is_inside = std::env::var_os("CLAUDECODE").is_some();
    let is_unwanted = |name: &str| match name {
        "CLAUDE_CONFIG_DIR" => false,
        // sai sets the effort itself.
        "CLAUDE_CODE_EFFORT_LEVEL" | "MAX_THINKING_TOKENS" => true,
        // Claude Code would go on without the results of long calls, or end in the middle of the work.
        "MCP_TOOL_TIMEOUT" | "CLAUDE_AUTO_BACKGROUND_TASKS" | "CLAUDE_CODE_MAX_TURNS" => true,
        _ if SERVICES.iter().any(|service| name.contains(service)) => false,
        // They are for other programs. With the address of another service, that would get the login of the account.
        _ => name.starts_with("ANTHROPIC_") || is_inside && name.starts_with("CLAUDE"),
    };
    for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_str().is_some_and(is_unwanted)) {
        command.env_remove(name);
    }
    command.envs([
        ("CLAUDE_AGENT_SDK_CLIENT_APP", concat!("sai/", env!("CARGO_PKG_VERSION"))),
        // Tools that are loaded later are added to the end. Without this they change the start, and all reasoning is lost.
        ("ENABLE_TOOL_SEARCH", "true"),
        ("MAX_MCP_OUTPUT_TOKENS", MAX_RESULT_TOKENS),
        // Such an answer comes in other events. sai asks again instead.
        ("CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK", "1"),
        // sai does these itself.
        ("DISABLE_COMPACT", "1"),
        ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
        ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
        ("CLAUDE_CODE_DISABLE_ADVISOR_TOOL", "1"),
        ("CLAUDE_CODE_TOTAL_TOKENS_REMINDER", "off"),
        ("DISABLE_AUTOUPDATER", "1"),
    ]);
}

/// A file that only the user can read, until Claude Code has read it.
struct SystemFile(PathBuf);

impl SystemFile {
    fn new(text: &str) -> Result<Self> {
        let path = std::env::temp_dir().join(format!("sai-{}-{}.md", std::process::id(), new_id()));
        let mut file =
            fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).context("Cannot write a temporary file")?;
        file.write_all(text.as_bytes()).context("Cannot write a temporary file")?;
        Ok(Self(path))
    }
}

impl Drop for SystemFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_with_half_of_an_emoji_is_read() {
        let line = r#"["\ud83d hi", "\ud83d\ude00", "\\ud83d", "\ude00\ud83d\ude00", "\n"]"#;
        assert_eq!(parse(line), Some(json!(["\u{fffd} hi", "😀", "\\ud83d", "\u{fffd}😀", "\n"])));
        assert_eq!(parse("Not for programs"), None);
    }
}
