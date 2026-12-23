mod background;
mod bash;
mod edit;
pub mod read;
mod search;
pub mod web;
mod write;

use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::agent::Agent;
use crate::diff::DiffLine;
use crate::message::Part;
use crate::subagent;
use crate::text::{head_str, tokens};

pub const INTERRUPTED: &str = "The user interrupted this call.";
pub const MAX_LINES: usize = 2000;
pub const MAX_BYTES: usize = 50 * 1024;

#[derive(Debug, Default)]
pub struct Output {
    pub content: Vec<Part>,
    pub is_error: bool,
    pub diff: Vec<DiffLine>,
}

impl Output {
    pub fn parts(content: Vec<Part>) -> Self {
        Self { content, ..Self::default() }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::parts(vec![Part::text(text)])
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self { is_error: true, ..Self::text(text) }
    }

    pub fn json(value: &Value) -> Self {
        Self::text(serde_json::to_string_pretty(value).unwrap_or_default())
    }
}

/// What a running tool call can use.
pub struct Context {
    pub agent: Arc<Agent>,
    pub cwd: PathBuf,
    pub cancel: CancellationToken,
    pub on_progress: Box<dyn Fn(String) + Send + Sync>,
}

impl Context {
    fn progress(&self, output: String) {
        (self.on_progress)(output);
    }
}

/// The tools of an agent, always in the same order so that the prompt stays the same.
pub fn definitions(agent: &Agent) -> Vec<Value> {
    let mut tools = vec![
        read::definition(),
        search::grep_definition(),
        search::find_definition(),
        bash::definition(),
        edit::definition(),
        write::definition(),
        web::search_definition(),
        web::fetch_definition(),
    ];
    // Nesting is one level, and a background task could wake a subagent after it has answered.
    if agent.parent.is_none() {
        tools.push(subagent::definition());
        // Print mode ends with its answer and would stop what still runs.
        if agent.shared.interactive {
            tools.extend([background::process_definition(), background::watch_definition()]);
        }
    }
    tools.extend(agent.shared.mcp.definitions());
    tools
}

pub fn name_of(definition: &Value) -> &str {
    definition["function"]["name"].as_str().unwrap_or_default()
}

pub fn exists(agent: &Agent, name: &str) -> bool {
    definitions(agent).iter().any(|tool| name_of(tool) == name)
}

/// Whether a call can run together with its neighbours. All others run alone and in order.
pub fn is_read_only(name: &str) -> bool {
    matches!(name, "read" | "grep" | "find" | "web_search" | "web_fetch")
}

/// Whether manual and auto mode check a call. Each call of a subagent is checked on its own.
pub fn needs_approval(name: &str, arguments: &Map<String, Value>) -> bool {
    let action = arguments.get("action").and_then(Value::as_str).unwrap_or_default();
    match name {
        "read" | "grep" | "find" | "web_search" | "subagent" => false,
        "bg_process" => action == "start",
        "bg_watch" => action == "create" && arguments.contains_key("command"),
        _ => true,
    }
}

/// What a call of edit or write does to a file.
struct Change {
    /// The path as the model wrote it.
    name: String,
    path: PathBuf,
    content: String,
    is_new: bool,
    /// Empty for large files.
    diff: Vec<DiffLine>,
}

/// What a file change would do, for the question to the user. Empty for other tools and for calls that will fail.
pub fn preview(name: &str, args: Value, cwd: &Path) -> Vec<DiffLine> {
    match name {
        "edit" => edit::plan(args, cwd),
        "write" => write::plan(args, cwd),
        _ => return Vec::new(),
    }
    .map(|change| change.diff)
    .unwrap_or_default()
}

/// Rough size of all tool definitions in tokens.
pub fn estimate(agent: &Agent) -> u64 {
    definitions(agent).iter().map(|tool| tokens(tool.to_string().len())).sum()
}

pub use bash::shell;

pub async fn run(name: &str, args: Value, context: &Context) -> Result<Output> {
    match name {
        "read" => read::run(args, context),
        "grep" => search::grep(args, context).await,
        "find" => search::find(args, context).await,
        "bash" => bash::run(args, context).await,
        "edit" => edit::run(args, context),
        "write" => write::run(args, context),
        "web_search" => context.agent.shared.web.search(args, &context.cancel).await,
        "web_fetch" => context.agent.shared.web.fetch(args, &context.cancel).await,
        "subagent" => subagent::run(args, context),
        "bg_process" => background::process(args, context).await,
        "bg_watch" => background::watch(args, context),
        _ => context.agent.shared.mcp.call(name, args, &context.cancel).await,
    }
}

/// A function definition in the Chat Completions format.
pub fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": { "type": "object", "properties": properties, "required": required },
        },
    })
}

pub fn parse<T: DeserializeOwned>(name: &str, args: Value) -> Result<T> {
    let received = args.to_string();
    match serde_json::from_value(args) {
        Ok(parsed) => Ok(parsed),
        Err(error) => bail!("Invalid arguments for {name}: {error}. Received: {}", head_str(&received, 500)),
    }
}

/// Accepts numbers that a model wrote as text or with a fraction.
pub fn lenient<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    let number = match Option::<Value>::deserialize(deserializer)? {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if text.trim().is_empty() => return Ok(None),
        Some(Value::String(text)) => text.trim().parse().ok(),
        Some(_) => None,
    };
    match number {
        Some(number) if number >= 0.0 => Ok(Some(number as u64)),
        _ => Err(serde::de::Error::custom("expected a non-negative number")),
    }
}

/// A time limit in seconds, where models also write 0 for none.
pub fn time_limit(seconds: Option<u64>) -> Option<Duration> {
    seconds.filter(|seconds| *seconds > 0).map(Duration::from_secs)
}

/// Refuses folders, pipes and devices. Reading a pipe or device could wait or go on forever.
pub fn regular_file(path: &Path, name: &str) -> Result<Metadata> {
    let metadata = fs::metadata(path).with_context(|| format!("Cannot read {name}"))?;
    if !metadata.is_file() {
        bail!("{name} is not a regular file.");
    }
    Ok(metadata)
}

/// How many lines from the start fit both limits.
pub fn head_lines(lines: &[&str], max_lines: usize, max_bytes: usize) -> usize {
    fitting(lines.iter(), max_lines, max_bytes)
}

/// How many lines from the end fit both limits. At least one.
pub fn tail_lines(lines: &[&str], max_lines: usize, max_bytes: usize) -> usize {
    fitting(lines.iter().rev(), max_lines, max_bytes).max(lines.len().min(1))
}

fn fitting<'a>(lines: impl Iterator<Item = &'a &'a str>, max_lines: usize, max_bytes: usize) -> usize {
    let mut bytes = 0;
    let fits = |line: &&&str| {
        bytes += line.len() + 1;
        bytes <= max_bytes
    };
    lines.take(max_lines).take_while(fits).count()
}
