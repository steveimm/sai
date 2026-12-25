mod background;
mod bash;
mod edit;
pub mod read;
pub mod search;
mod subagent;
mod tool_search;
pub mod web;
mod write;

use std::fs::{self, File, Metadata};
use std::io::{self, Write};
use std::os::fd::IntoRawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use serde::de::DeserializeOwned;
use serde_json::{Map, Number, Value, json};
use tokio_util::sync::CancellationToken;

use self::search::Limit;
use crate::agent::{Agent, Event, Role};
use crate::diff::DiffLine;
use crate::files::{self, create_private_dir, follow_links};
use crate::llm::message::{Part, ToolStatus};
use crate::text::{clip, middle_cut, new_id, plural, resolve, tokens};

pub const INTERRUPTED: &str = "This call was interrupted.";
pub const MAX_LINES: usize = 2000;
pub const MAX_BYTES: usize = 50 * 1024;
/// Results of MCP tools, which can have any size.
const MAX_RESULT: usize = 20_000;
/// Longer diffs are left out.
const MAX_DIFF: usize = 512 * 1024;

#[derive(Debug, Default)]
pub struct Output {
    pub content: Vec<Part>,
    pub status: ToolStatus,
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
        Self { status: ToolStatus::Failed, ..Self::text(text) }
    }

    pub fn json(value: &Value) -> Self {
        Self::text(serde_json::to_string_pretty(value).unwrap_or_default())
    }
}

/// What a running tool call can use.
pub struct Context {
    /// The ID of the call.
    pub id: String,
    pub agent: Arc<Agent>,
    pub cwd: PathBuf,
    pub cancel: CancellationToken,
}

impl Context {
    fn progress(&self, output: String) {
        self.agent.emit(Event::ToolProgress { id: self.id.clone(), output });
    }
}

/// The tools of an agent, always in the same order so that the prompt stays the same.
/// A side chat has those of the main agent, so that the server can reuse its cache. `is_allowed` says which of them it can use.
pub fn definitions(agent: &Agent) -> Vec<Value> {
    if let Some(main) = agent.asked_about() {
        return definitions(&main);
    }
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
    // Also before a server has started, so that the list does not change when it does.
    if !agent.shared.mcp.on_demand().is_empty() {
        tools.push(tool_search::definition());
    }
    // Nesting is one level, and a background task could wake a subagent after it has answered.
    if matches!(agent.role, Role::Main) {
        tools.push(subagent::definition());
        // Print mode ends with its answer and would stop what still runs.
        if agent.shared.interactive {
            tools.extend([background::process_definition(), background::watch_definition()]);
        }
    }
    tools.extend(agent.shared.mcp.direct());
    // At the end, so that the server can reuse what it has processed up to them.
    let loaded = agent.session().loaded_tools(0);
    tools.extend(agent.shared.mcp.loaded(&loaded));
    tools
}

/// Gives the servers of the declared tools a short time to start.
pub async fn ready(agent: &Agent, cancel: &CancellationToken) {
    let loaded = agent.session().loaded_tools(0);
    agent.shared.mcp.ready(&loaded, cancel).await;
}

pub fn name_of(definition: &Value) -> &str {
    definition["function"]["name"].as_str().unwrap_or_default()
}

pub fn exists(agent: &Agent, name: &str) -> bool {
    definitions(agent).iter().any(|tool| name_of(tool) == name)
}

fn only_reads(agent: &Agent, name: &str) -> bool {
    matches!(name, "read" | "grep" | "find" | "web_search" | "web_fetch") || agent.shared.mcp.is_read_only(name)
}

/// Whether the agent can use a tool of its definitions. A side chat only reads.
pub fn is_allowed(agent: &Agent, name: &str) -> bool {
    !matches!(agent.role, Role::Side(_)) || only_reads(agent, name)
}

/// Whether a call can run at the same time as its neighbours. All others run alone and in order.
pub fn can_overlap(agent: &Agent, name: &str) -> bool {
    name == "bash" || only_reads(agent, name)
}

/// Whether manual and auto mode check a call. Each call of a subagent is checked on its own.
pub fn needs_approval(name: &str, arguments: &Map<String, Value>) -> bool {
    let text = |name: &str| arguments.get(name).and_then(Value::as_str).unwrap_or_default();
    match name {
        "read" | "grep" | "find" | "tool_search" => false,
        // Later changes in this folder count as allowed, and the subagent follows the instructions in it.
        "subagent" => text("action") == "start" && !text("cwd").trim().is_empty(),
        "bg_process" => text("action") == "start",
        // A reminder never runs its command.
        "bg_watch" => text("action") == "create" && text("mode") != "interval" && !text("command").trim().is_empty(),
        _ => true,
    }
}

/// What a call of edit or write does to a file.
struct Change {
    /// The path as the model wrote it.
    name: String,
    path: PathBuf,
    /// Nothing for a new file.
    old: Option<Vec<u8>>,
    content: String,
    /// Empty when it is longer than `MAX_DIFF`.
    diff: Vec<DiffLine>,
}

impl Change {
    fn new(name: String, path: PathBuf, old: Option<Vec<u8>>, content: String, mut diff: Vec<DiffLine>) -> Self {
        if diff.iter().map(|line| line.text.len()).sum::<usize>() > MAX_DIFF {
            diff.clear();
        }
        Self { name, path, old, content, diff }
    }

    fn apply(self) -> Result<Output> {
        let Self { name, path, old, content, diff } = self;
        let is_new = old.is_none();
        if let Some(parent) = path.parent().filter(|_| is_new) {
            fs::create_dir_all(parent).with_context(|| format!("Cannot create the folder of {name}"))?;
        }

        if let Err(error) = overwrite(&path, content.as_bytes()) {
            let _ = match &old {
                Some(old) => overwrite(&path, old),
                // The path can be a link, which stays.
                None => fs::canonicalize(&path).and_then(fs::remove_file),
            };
            let state = if fs::read(&path).ok() == old { "" } else { ", which is incomplete now" };
            return Err(error).with_context(|| format!("Cannot write {name}{state}"));
        }

        let lines = plural(content.lines().count(), "line", "lines");
        let text = if is_new { format!("Created {name} ({lines}).") } else { format!("Changed {name}. It has {lines} now.") };
        Ok(Output { diff, ..Output::text(text) })
    }
}

/// Replaces the content without emptying the file first, so that on a full disk the old content still has its place.
/// A new file with the same name would break hard links and files that are mounted into a container.
fn overwrite(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut file = File::options().write(true).create(true).truncate(false).open(path)?;
    file.write_all(data)?;
    file.set_len(data.len() as u64)?;

    // Network drives can report a full disk only here.
    if unsafe { libc::close(file.into_raw_fd()) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// What a file change would do, for the question to the user. Empty for other tools and for calls that will fail.
pub async fn preview(name: &str, args: Value, cwd: PathBuf, cancel: &CancellationToken) -> Vec<DiffLine> {
    let plan = match name {
        "edit" => edit::plan,
        "write" => write::plan,
        _ => return Vec::new(),
    };
    blocking(cancel, move |_| plan(args, &cwd)).await.map(|change| change.diff).unwrap_or_default()
}

/// The file that a call of edit or write changes, or the folder of a new subagent, when links in its path lead somewhere else.
pub async fn real_path(name: &str, arguments: &Map<String, Value>, cwd: &Path, cancel: &CancellationToken) -> Option<PathBuf> {
    let text = |name: &str| arguments.get(name).and_then(Value::as_str);
    let path = match name {
        "edit" | "write" => text("path"),
        "subagent" => text("cwd").map(str::trim),
        _ => None,
    };
    let path = resolve(path?, cwd);
    blocking(cancel, move |_| Ok(follow_links(&path))).await.ok()?
}

/// Rough size of tool definitions in tokens.
pub fn estimate<'a>(definitions: impl IntoIterator<Item = &'a Value>) -> u64 {
    definitions.into_iter().map(|tool| tokens(tool.to_string().len())).sum()
}

pub use bash::{ShellEnd, shell};

pub async fn run(name: &str, args: Value, context: &Context) -> Result<Output> {
    let (cwd, shared) = (context.cwd.clone(), context.agent.shared.clone());
    match name {
        "read" => blocking(&context.cancel, move |_| read::run(args, &cwd)).await,
        "grep" => blocking(&context.cancel, move |cancel| search::grep(args, &cwd, &Limit::new(cancel))).await,
        "find" => blocking(&context.cancel, move |cancel| search::find(args, &cwd, &Limit::new(cancel))).await,
        "bash" => bash::run(args, context).await,
        "edit" | "write" => {
            let plan = if name == "edit" { edit::plan } else { write::plan };
            let change = move |cancel: CancellationToken| {
                let _lock = shared.files.blocking_lock();
                let change = plan(args, &cwd)?;
                // The call has already ended as interrupted, so the file must stay as it is.
                if cancel.is_cancelled() {
                    bail!(INTERRUPTED);
                }
                change.apply()
            };
            blocking(&context.cancel, change).await
        }
        "web_search" => context.agent.shared.web.search(args, &context.cancel).await,
        "web_fetch" => context.agent.shared.web.fetch(args, &context.cancel).await,
        "tool_search" => tool_search::run(args, context).await,
        "subagent" => subagent::run(args, context),
        "bg_process" => background::process(args, context).await,
        "bg_watch" => background::watch(args, context),
        _ => {
            let result = shared.mcp.call(name, args, &context.cancel).await;
            let mut output = result.unwrap_or_else(|error| Output::error(format!("{error:#}")));
            let folder = context.agent.session().folder();
            for part in &mut output.content {
                if let Part::Text { text } = part {
                    *text = shorten(text, &folder);
                }
            }
            Ok(output)
        }
    }
}

/// Runs work with files outside the async runtime, because a slow disk would stop everything else.
/// When it is interrupted, nobody waits for it any longer.
async fn blocking<T: Send + 'static>(
    cancel: &CancellationToken,
    work: impl FnOnce(CancellationToken) -> Result<T> + Send + 'static,
) -> Result<T> {
    let token = cancel.clone();
    let work = tokio::task::spawn_blocking(move || work(token));
    cancel.run_until_cancelled(work).await.context(INTERRUPTED)??
}

/// Cuts a long text in the middle and keeps all of it in a file, so that the model can read the rest.
fn shorten(text: &str, folder: &Path) -> String {
    if text.len() <= MAX_RESULT {
        return text.into();
    }
    let path = folder.join(format!("result-{}.txt", new_id()));
    let saved = create_private_dir(folder).and_then(|()| fs::write(&path, text));
    let place = if saved.is_ok() { format!("\n\n[Full result: {}]", path.display()) } else { String::new() };
    middle_cut(text, MAX_RESULT) + &place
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
        Err(error) => bail!("Invalid arguments for {name}: {error}. Received: {}", clip(&received, 500)),
    }
}

/// Corrects values that do not have the type of the definition, as far as it is certain what the model wrote.
/// Models write numbers and lists as text, and some servers turn text such as 404 into a number.
fn fit(value: &mut Value, schema: &Value) {
    let fitted = match (schema["type"].as_str().unwrap_or_default(), &*value) {
        // The text of a fraction is lost: 3.10 has become 3.1.
        ("string", Value::Number(number)) if !number.is_f64() => Some(number.to_string().into()),
        ("string", Value::Bool(_)) => Some(value.to_string().into()),
        // An empty text for a choice means that the model leaves it out, as for a number.
        ("string", Value::String(text))
            if text.is_empty() && schema["enum"].as_array().is_some_and(|choices| !choices.contains(&*value)) =>
        {
            Some(Value::Null)
        }
        ("integer", Value::Number(number)) => whole(number),
        ("integer" | "number" | "boolean", Value::String(text)) if text.trim().is_empty() => Some(Value::Null),
        ("integer", Value::String(text)) => serde_json::from_str(text.trim()).ok().and_then(|number| whole(&number)),
        ("array", Value::String(text)) => serde_json::from_str(text).ok().filter(Value::is_array),
        ("object", Value::String(text)) => serde_json::from_str(text).ok().filter(Value::is_object),
        ("number", Value::String(text)) => serde_json::from_str(text.trim()).ok().filter(Value::is_number),
        ("boolean", Value::String(text)) => text.trim().to_lowercase().parse::<bool>().ok().map(Value::Bool),
        _ => None,
    };
    if let Some(fitted) = fitted {
        *value = fitted;
    }
    match value {
        Value::Object(fields) => fit_fields(fields, schema),
        Value::Array(items) => items.iter_mut().for_each(|item| fit(item, &schema["items"])),
        _ => {}
    }
}

/// Fits each field. Removes null where the definition does not allow it, because many models send it for what they leave out.
pub fn fit_fields(fields: &mut Map<String, Value>, schema: &Value) {
    fields.retain(|name, value| {
        let schema = &schema["properties"][name.as_str()];
        fit(value, schema);
        let refuses_null = schema["type"].as_str().is_some_and(|kind| kind != "null") && schema["nullable"] != true;
        !(value.is_null() && refuses_null)
    });
}

/// A number without a fraction as an integer.
fn whole(number: &Number) -> Option<Value> {
    let Some(float) = number.as_f64().filter(|_| number.is_f64()) else { return Some(json!(number)) };
    let integer = float as i64;
    (integer as f64 == float).then(|| json!(integer))
}

/// An optional number, where models also write 0 for none.
pub fn given(number: Option<u64>) -> Option<u64> {
    number.filter(|number| *number > 0)
}

/// An optional text, where models also write an empty one for none.
fn filled(text: Option<String>) -> Option<String> {
    text.map(|text| text.trim().to_string()).filter(|text| !text.is_empty())
}

/// A time limit in seconds.
pub fn time_limit(seconds: Option<u64>) -> Option<Duration> {
    given(seconds).map(Duration::from_secs)
}

/// Refuses what is not a regular file, with the name that the model gave.
pub fn regular_file(path: &Path, name: &str) -> Result<Metadata> {
    files::regular_file(path).with_context(|| format!("Cannot read {name}"))
}

/// How many lines from the end fit both limits. At least one.
pub fn tail_lines(lines: &[&str], max_lines: usize, max_bytes: usize) -> usize {
    let mut bytes = 0;
    let fits = |line: &&&str| {
        bytes += line.len() + 1;
        bytes <= max_bytes
    };
    lines.iter().rev().take(max_lines).take_while(fits).count().max(lines.len().min(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reminder_needs_no_approval() {
        let asks = |mode: &str, command: Value| {
            let arguments = json!({ "action": "create", "mode": mode, "command": command });
            needs_approval("bg_watch", arguments.as_object().unwrap())
        };
        assert!(asks("until_success", json!("curl localhost")));
        assert_eq!([json!(null), json!(""), json!("ls")].map(|command| asks("interval", command)), [false; 3]);
    }

    #[test]
    fn values_get_the_type_of_the_definition() {
        let fitted = |definition: Value, mut value: Value| {
            fit(&mut value, &definition["function"]["parameters"]);
            value
        };

        let search = json!({ "pattern": 404, "limit": "20", "context": 2.0, "ignore_case": "True" });
        let expected = json!({ "pattern": "404", "limit": 20, "context": 2, "ignore_case": true });
        assert_eq!(fitted(search::grep_definition(), search), expected);

        let edits = json!({ "path": "f", "edits": "[{\"old_text\": \"1\", \"new_text\": 2}]" });
        assert_eq!(fitted(edit::definition(), edits)["edits"], json!([{ "old_text": "1", "new_text": "2" }]));

        // Large numbers keep every digit.
        assert_eq!(fitted(read::definition(), json!({ "limit": "9007199254740993" }))["limit"], 9_007_199_254_740_993_i64);
        let watcher = json!({ "action": "list", "mode": "", "command": "", "interval_seconds": "" });
        let expected = json!({ "action": "list", "command": "" });
        assert_eq!(fitted(background::watch_definition(), watcher), expected);

        // Null can have a meaning for an MCP server that allows it.
        let count = json!({ "type": "number" });
        let properties = json!({
            "count": count, "text": { "type": "string" }, "inner": { "type": "object", "properties": { "count": count } },
            "either": { "type": ["string", "null"] }, "any": {}, "old": { "type": "string", "nullable": true },
        });
        let args = json!({ "count": "", "text": null, "inner": { "count": "" }, "either": null, "any": null, "old": null });
        let expected = json!({ "inner": {}, "either": null, "any": null, "old": null });
        assert_eq!(fitted(tool("", "", properties, &[]), args), expected);

        // What cannot be corrected stays, so that the error shows it.
        for (definition, args) in [
            (read::definition(), json!({ "path": "f", "limit": "all" })),
            (read::definition(), json!({ "path": "f", "limit": "2.7" })),
            (edit::definition(), json!({ "path": "f", "edits": [{ "old_text": 3.1, "new_text": 3.12 }] })),
            (bash::definition(), json!({ "command": ["bash", "-c", "ls"] })),
        ] {
            assert_eq!(fitted(definition, args.clone()), args);
        }
    }
}
