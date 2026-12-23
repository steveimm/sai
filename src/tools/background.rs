use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Context, Output, lenient, time_limit, tool};
use crate::background::{CommandSpec, WatchMode};
use crate::text::resolve;

const CHECK_INTERVAL: u64 = 30;
/// Reminders start a model turn each time, so they must not come too often.
const MIN_REMINDER: u64 = 60;

#[derive(Deserialize)]
struct Args {
    action: String,
    id: Option<String>,
    mode: Option<String>,
    command: Option<String>,
    cwd: Option<String>,
    label: Option<String>,
    instruction: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    timeout_seconds: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    interval_seconds: Option<u64>,
}

impl Args {
    fn spec(&self, context: &Context) -> Result<CommandSpec> {
        let cwd = resolve(self.cwd.as_deref().unwrap_or("."), &context.cwd);
        if !cwd.is_dir() {
            bail!("{} is not a folder.", cwd.display());
        }
        Ok(CommandSpec {
            command: self.command.clone().filter(|command| !command.trim().is_empty()).context("Provide a command.")?,
            cwd,
            label: self.label.clone(),
            instruction: self.instruction.clone(),
            timeout: time_limit(self.timeout_seconds),
        })
    }

    fn id(&self) -> Result<&str> {
        self.id.as_deref().context("Provide an id.")
    }
}

fn command_fields() -> Value {
    json!({
        "command": { "type": "string", "description": "Shell command without terminal input. Do not add &." },
        "cwd": { "type": "string", "description": "Folder to run in. Defaults to the working directory." },
        "label": { "type": "string", "description": "Short description of the work." },
        "instruction": { "type": "string", "description": "What to do when you are notified. Keep it brief." },
        "timeout_seconds": { "type": "integer", "description": "Stops the command after this many seconds. No limit by default." },
    })
}

pub fn process_definition() -> Value {
    let mut fields = command_fields();
    fields["action"] = json!({ "type": "string", "enum": ["start", "list", "read", "stop"] });
    fields["id"] = json!({ "type": "string", "description": "Process ID returned by start." });
    tool(
        "bg_process",
        "Run long or slow commands in the background when you do not need the result right away.\n\
         Actions:\n\
         - start: needs command. Returns an ID at once.\n\
         - list: shows running and recently finished processes.\n\
         - read: needs id. Returns the status and recent output.\n\
         - stop: needs id. Stops the process and its children.\n\
         You are notified when a process ends, so do not poll, sleep, or add a watcher for that. You can finish your reply while it runs. \
         Use bash when you need the result before you continue, and bg_watch for health checks and retry loops.",
        fields,
        &["action"],
    )
}

pub fn watch_definition() -> Value {
    let mut fields = command_fields();
    fields["action"] = json!({ "type": "string", "enum": ["create", "list", "delete"] });
    fields["id"] = json!({ "type": "string", "description": "Watcher ID returned by create." });
    fields["mode"] = json!({ "type": "string", "enum": ["until_success", "on_change", "interval"] });
    fields["interval_seconds"] =
        json!({ "type": "integer", "description": "Seconds between checks (default 30) or reminders (at least 60)." });
    fields["timeout_seconds"] = json!({ "type": "integer", "description": "Limit for each check. Defaults to 10." });
    tool(
        "bg_watch",
        "Get notified about a condition instead of polling or sleeping.\n\
         Actions:\n\
         - create: needs mode. Returns an ID.\n\
         - list: shows active watchers and their last results.\n\
         - delete: needs id.\n\
         Modes:\n\
         - until_success: repeats command until it exits with 0, notifies once, and ends. It gives up after 30 minutes. \
         Example: start a server with bg_process, then watch `curl -fsS http://localhost:3000/health`.\n\
         - on_change: notifies when the output or exit code of command changes.\n\
         - interval: a repeating reminder. Needs interval_seconds and instruction, and takes no command.\n\
         Delete a watcher when its goal is reached.",
        fields,
        &["action"],
    )
}

pub async fn process(args: Value, context: &Context) -> Result<Output> {
    let args: Args = super::parse("bg_process", args)?;
    let background = &context.agent.background;
    let value = match args.action.as_str() {
        "start" => {
            let job = background.start(args.spec(context)?, true)?;
            let message = "Running in the background. You will be notified when it ends.";
            json!({ "id": job.id, "log_path": job.view().log_path, "message": message })
        }
        "list" => background.list_processes(),
        "read" => background.read_process(args.id()?)?,
        "stop" => background.stop_process(args.id()?).await?,
        other => bail!("Unknown action: {other}. Use start, list, read, or stop."),
    };
    Ok(Output::json(&value))
}

pub fn watch(args: Value, context: &Context) -> Result<Output> {
    let args: Args = super::parse("bg_watch", args)?;
    let background = &context.agent.background;
    let value = match args.action.as_str() {
        "create" => create(&args, context)?,
        "list" => background.watchers().iter().map(|watcher| watcher.info()).collect(),
        "delete" => {
            background.delete_watcher(args.id()?)?;
            json!({ "id": args.id()?, "deleted": true })
        }
        other => bail!("Unknown action: {other}. Use create, list, or delete."),
    };
    Ok(Output::json(&value))
}

fn create(args: &Args, context: &Context) -> Result<Value> {
    let (mode, spec, interval) = match args.mode.as_deref() {
        Some("interval") => {
            let interval = args.interval_seconds.context("Provide interval_seconds.")?;
            if interval < MIN_REMINDER {
                bail!("Reminders need at least {MIN_REMINDER} seconds between them.");
            }
            args.instruction.as_ref().context("Provide an instruction.")?;
            let spec = CommandSpec {
                command: String::new(),
                cwd: context.cwd.clone(),
                label: args.label.clone(),
                instruction: args.instruction.clone(),
                timeout: None,
            };
            (WatchMode::Interval, spec, interval)
        }
        Some("until_success") => (WatchMode::UntilSuccess, args.spec(context)?, args.interval_seconds.unwrap_or(CHECK_INTERVAL)),
        Some("on_change") => (WatchMode::OnChange, args.spec(context)?, args.interval_seconds.unwrap_or(CHECK_INTERVAL)),
        _ => bail!("Provide a mode: until_success, on_change, or interval."),
    };
    context.agent.background.watch(mode, Duration::from_secs(interval.max(1)), spec)
}
