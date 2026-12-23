use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Context, Output, parse, tool};
use crate::agent::subagent::{self, Subagent};
use crate::text::{clip, single_line};

const MAX_TITLE: usize = 80;

pub fn definition() -> Value {
    tool(
        "subagent",
        "Hand a self-contained task to a subagent, such as a broad search or a review, so that only its answer enters your context. \
         It has the same model and the same tools except subagents and background tasks.\n\
         Actions:\n\
         - start: needs title and task. Returns an ID at once. The answer arrives by itself in a later message.\n\
         - list: shows your subagents and their status.\n\
         - stop: needs id.\n\
         The subagent does not know this conversation, so the task must contain the goal, the relevant files, and all constraints. \
         You can finish your reply while it runs. Do not poll or wait for it. Up to 4 run at once and others wait their turn. \
         They share the working directory, so never let two of them change the same files.",
        json!({
            "action": { "type": "string", "enum": ["start", "list", "stop"] },
            "title": { "type": "string", "description": "For start: 3 to 5 words, shown to the user." },
            "task": { "type": "string", "description": "For start: the complete task." },
            "id": { "type": "string", "description": "For stop: the ID returned by start." },
        }),
        &["action"],
    )
}

#[derive(Deserialize)]
struct Args {
    action: String,
    title: Option<String>,
    task: Option<String>,
    id: Option<String>,
}

pub fn run(args: Value, context: &Context) -> Result<Output> {
    let args: Args = parse("subagent", args)?;
    let parent = &context.agent;
    match args.action.as_str() {
        "start" => {
            let filled = |text: Option<String>| text.map(|text| text.trim().to_string()).filter(|text| !text.is_empty());
            let task = filled(args.task).context("Provide a task.")?;
            let title = filled(args.title).unwrap_or_else(|| task.lines().next().unwrap_or_default().into());
            let child = subagent::start(parent, clip(&single_line(&title), MAX_TITLE), task)?;
            Ok(Output::text(format!(
                "Started subagent \"{}\" with ID {}. Its answer will arrive in a later message.",
                child.title,
                child.id()
            )))
        }
        "list" => Ok(Output::json(&parent.subagents.list().iter().map(|child| info(child)).collect())),
        "stop" => {
            let child = parent.subagents.find(&args.id.context("Provide the subagent ID.")?)?;
            let status = child.progress().status;
            if status.is_active() {
                child.stop(parent);
                return Ok(Output::text(format!(
                    "Stopping subagent \"{}\". What it has so far will arrive in a later message.",
                    child.title
                )));
            }
            Ok(Output::text(format!("Subagent \"{}\" had already ended: {}.", child.title, status.name())))
        }
        other => bail!("Unknown action: {other}. Use start, list, or stop."),
    }
}

fn info(child: &Subagent) -> Value {
    let progress = child.progress();
    json!({ "id": child.id(), "title": child.title, "status": progress.status, "elapsed_seconds": progress.elapsed().as_secs() })
}
