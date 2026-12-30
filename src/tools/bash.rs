use std::time::Duration;

use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Context, MAX_BYTES, MAX_LINES, Output, exists, tail_lines, time_limit, tool};
use crate::llm::message::ToolStatus;
use crate::process::background::{CommandSpec, Job, JobView, Status};
use crate::text::tail_str;

const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
/// How much of its output a command that moves to the background returns at once.
const MOVED_BYTES: usize = 2000;
const STOPPED_CHILDREN: &str = "Processes that this command left in the background were stopped when it ended.";

#[derive(Deserialize)]
struct Args {
    command: String,
    description: Option<String>,
    timeout: Option<u64>,
}

pub fn definition() -> Value {
    tool(
        "bash",
        "Run a bash command in the working directory and wait for it to end. \
         Every call starts a new shell, so cd and variables do not carry over. \
         Returns stdout and stderr together, cut to the last 2000 lines or 50 KB. It has no terminal input. \
         Processes left running with & are stopped when it ends. Set a timeout for a command that may not end. \
         Do not use it to read, search, or change files, because read, grep, find, edit, and write do that. \
         Never run find / or search the home folder before more specific folders have failed. \
         The user can move a running command to the background, in which case its result arrives later by itself.",
        json!({
            "description": {
                "type": "string",
                "description": "One short sentence for the user that says what the command is for, such as: Run the unit tests.",
            },
            "command": { "type": "string", "description": "Command to run." },
            "timeout": { "type": "integer", "description": "Timeout in seconds. No limit by default." },
        }),
        &["description", "command"],
    )
}

pub async fn run(args: Value, context: &Context) -> Result<Output> {
    let args: Args = super::parse("bash", args)?;
    if !context.cwd.is_dir() {
        bail!("The working directory {} no longer exists.", context.cwd.display());
    }
    let spec = CommandSpec {
        command: args.command,
        cwd: context.cwd.clone(),
        label: args.description,
        instruction: Some("The user moved this command to the background. Check its result and continue the original task.".into()),
        timeout: time_limit(args.timeout),
        by_user: false,
    };
    let job = context.agent.background.start(spec, Some(&context.id))?;
    if watch(&job, context).await == Ending::Moved {
        let view = job.view();
        let log = view.log_path.map(|path| format!("Log: {}\n", path.display())).unwrap_or_default();
        let text = format!(
            "The user moved this command to the background as {}. You will be notified when it ends. Do not wait for it or poll it.\n\
             {log}Output so far:\n{}",
            job.id,
            tail_str(&view.output, MOVED_BYTES)
        );
        return Ok(Output { status: ToolStatus::InBackground, ..Output::text(text) });
    }

    let view = job.view();
    let (output, truncated) = last_output(&view);
    context.agent.background.forget(&job, truncated);

    let ending = match (view.status, view.exit_code) {
        (Status::Stopped, _) => Some("This command was stopped.".to_string()),
        (Status::Failed, Some(code)) => Some(format!("Exit code: {code}")),
        _ => None,
    };
    let mut text = paragraphs([Some(output), ending, view.error]);
    if text.is_empty() {
        text = "(no output)".into();
    }
    if view.stopped_children {
        let hint = if exists(&context.agent, "bg_process") { " Use bg_process to keep a command running." } else { "" };
        text.push_str(&format!("\n\n[{STOPPED_CHILDREN}{hint}]"));
    }
    let status = if view.status == Status::Completed { ToolStatus::Completed } else { ToolStatus::Failed };
    Ok(Output { status, ..Output::text(text) })
}

fn paragraphs(texts: [Option<String>; 3]) -> String {
    texts.into_iter().flatten().filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n\n")
}

#[derive(PartialEq)]
enum Ending {
    Done,
    Moved,
}

/// Shows the output while a foreground command runs.
async fn watch(job: &Job, context: &Context) -> Ending {
    let mut shown = 0;
    let mut progress = tokio::time::interval(PROGRESS_INTERVAL);
    loop {
        tokio::select! {
            biased;
            _ = job.moved.cancelled() => return Ending::Moved,
            _ = job.done.cancelled() => return Ending::Done,
            _ = context.cancel.cancelled() => {
                job.stop();
                job.done.cancelled().await;
                return Ending::Done;
            }
            _ = progress.tick() => {
                let received = job.received();
                if received != shown {
                    shown = received;
                    context.progress(job.view().output);
                }
            }
        }
    }
}

/// The end of the output within the limits, and whether anything is missing.
fn last_output(view: &JobView) -> (String, bool) {
    let all: Vec<&str> = view.output.trim_end().lines().collect();
    let kept = tail_lines(&all, MAX_LINES, MAX_BYTES);
    let mut text = all[all.len() - kept..].join("\n");
    let end = tail_str(&text, MAX_BYTES);
    let is_line_cut = end.len() < text.len();
    let truncated = kept < all.len() || is_line_cut || view.output_cut;
    text = end.to_string();
    if truncated {
        let log = match &view.log_path {
            None => "The rest was not saved.".into(),
            Some(path) if view.log_cut => format!("Start of the output: {}", path.display()),
            Some(path) => format!("Full output: {}", path.display()),
        };
        let shown = match kept {
            _ if is_line_cut => "last 50 KB are".into(),
            // A progress bar that was drawn again and again is one line, and only its last state is kept.
            0 => "end of the output is".into(),
            kept if kept >= view.lines => "end of the output is".into(),
            kept => format!("last {kept} of {} lines are", view.lines),
        };
        text.push_str(&format!("\n\n[Only the {shown} shown. {log}]"));
    }
    (text, truncated)
}

/// How a command that the user typed after `!` ended.
pub struct ShellEnd {
    pub output: String,
    /// It has none when it was stopped or moved.
    pub exit_code: Option<i32>,
    /// The background process that it has become.
    pub moved_to: Option<String>,
}

/// Runs a command that the user typed after `!`.
pub async fn shell(command: &str, context: &Context) -> Result<ShellEnd> {
    let spec =
        CommandSpec { command: command.into(), cwd: context.cwd.clone(), label: None, instruction: None, timeout: None, by_user: true };
    let job = context.agent.background.start(spec, Some(&context.id))?;
    if watch(&job, context).await == Ending::Moved {
        let output = tail_str(job.view().output.trim_end(), MOVED_BYTES).into();
        return Ok(ShellEnd { output, exit_code: None, moved_to: Some(job.id.clone()) });
    }

    let view = job.view();
    let (output, truncated) = last_output(&view);
    context.agent.background.forget(&job, truncated);

    let hint = "To keep a command running, start it without & and move it to the background.";
    let children = view.stopped_children.then(|| format!("[{STOPPED_CHILDREN} {hint}]"));
    // A command that could not run has no exit code either.
    let exit_code = view.exit_code.or((view.status == Status::Failed).then_some(1));
    Ok(ShellEnd { output: paragraphs([Some(output), view.error, children]), exit_code, moved_to: None })
}
