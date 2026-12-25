use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Context, Output, filled, parse, tool};
use crate::agent::subagent::{self, Status, Subagent};
use crate::agent::{Agent, Choice};
use crate::config::Model;
use crate::llm::message::Message;
use crate::start;
use crate::text::{clip, resolve, single_line};

const MAX_TITLE: usize = 80;
/// Some providers have hundreds of models.
const MAX_MODELS: usize = 40;
const CONTINUE: &str = "Continue where you stopped.";

pub fn definition() -> Value {
    tool(
        "subagent",
        "Hand a self-contained task to a subagent, such as a broad search or a review, so that only its answer enters your context. \
         It has the same tools except subagents and background tasks.\n\
         Actions:\n\
         - start: needs title and task. Returns an ID at once. The answer arrives by itself in a later message.\n\
         - list: shows your subagents, how many run at once, and the models that they can use. \
         `transcript` is the file with the whole conversation of one, also while it runs. \
         Each line is a message as JSON and can be very long, so search in it with grep, \
         or look at the last ones with bash, such as tail -n 5 FILE | cut -c -2000.\n\
         - pause: needs id. Interrupts it without an answer. It keeps its conversation.\n\
         - resume: needs id. Continues a paused subagent, or one that has ended, with all it knows. \
         One that runs gets the task after its current calls, so you can correct it without a pause. The answer arrives as after start.\n\
         - stop: needs id. What it has so far arrives in a later message.\n\
         The subagent does not know this conversation, so the task must contain the goal, the relevant files, and all constraints. \
         You can finish your reply while it runs. Do not poll or wait for it. Some run at once and others wait their turn. \
         Without cwd, they share your working directory. Never let two that share a folder change the same files.",
        json!({
            "action": { "type": "string", "enum": ["start", "list", "pause", "resume", "stop"] },
            "title": { "type": "string", "description": "For start: 3 to 5 words, shown to the user." },
            "task": {
                "type": "string",
                "description": "For start: the complete task. For resume: what to do next, or nothing to continue.",
            },
            "cwd": {
                "type": "string",
                "description": "For start: the folder to work in, such as a git worktree. Leave it out to use your own. \
                                MCP servers always run in yours.",
            },
            "model": { "type": "string", "description": "For start: a model from list. Leave it out to use your own." },
            "effort": { "type": "string", "description": "For start: a level from list. Leave it out to use the usual one." },
            "id": { "type": "string", "description": "For pause, resume and stop: the ID returned by start." },
        }),
        &["action"],
    )
}

#[derive(Deserialize)]
struct Args {
    action: String,
    title: Option<String>,
    task: Option<String>,
    cwd: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    id: Option<String>,
}

pub fn run(args: Value, context: &Context) -> Result<Output> {
    let Args { action, title, task, cwd, model, effort, id } = parse("subagent", args)?;
    let parent = &context.agent;
    let find = || parent.subagents.find(&filled(id).context("Provide the subagent ID.")?);
    let text = match action.as_str() {
        "start" => {
            let task = filled(task).context("Provide a task.")?;
            let title = filled(title).unwrap_or_else(|| task.lines().next().unwrap_or_default().into());
            let choice = choose(parent, filled(model), filled(effort))?;
            let label = choice.label();
            let cwd = match filled(cwd) {
                Some(path) => start::find_folder(&resolve(&path, &context.cwd))?,
                None => context.cwd.clone(),
            };
            let child = subagent::start(parent, &cwd, clip(&single_line(&title), MAX_TITLE), task, choice);
            // A link can lead somewhere else than when the call was approved.
            let place = child.agent.other_folder().map(|folder| format!(" It works in {}.", folder.display())).unwrap_or_default();
            format!(
                "Started subagent \"{}\" with ID {} and the model {label}.{place} Its answer will arrive in a later message.",
                child.title,
                child.id()
            )
        }
        "list" => return Ok(Output::json(&list(parent))),
        "pause" => {
            let child = find()?;
            if child.pause(parent) { format!("Paused subagent \"{}\". It goes on after resume.", child.title) } else { state(&child) }
        }
        "resume" => {
            let child = find()?;
            let (task, progress) = (filled(task), child.progress());
            if progress.is_busy() && task.is_none() {
                bail!("{} Provide a task to tell it something.", state(&child));
            }
            child.send(parent, Message::Task { text: task.unwrap_or_else(|| CONTINUE.into()) });
            let what = match progress.status {
                Status::Queued => "gets the task when its turn comes",
                Status::Running if progress.is_busy() => "gets the task after its current calls",
                _ => "goes on",
            };
            format!("Subagent \"{}\" with ID {} {what}. Its answer will arrive in a later message.", child.title, child.id())
        }
        "stop" => {
            let child = find()?;
            if child.progress().status.is_open() {
                child.stop(parent);
                format!("Stopping subagent \"{}\". What it has so far will arrive in a later message.", child.title)
            } else {
                state(&child)
            }
        }
        other => bail!("Unknown action: {other}. Use start, list, pause, resume, or stop."),
    };
    Ok(Output::text(text))
}

/// The model and effort of a new subagent, which are those of the main agent unless it names others.
fn choose(parent: &Agent, model: Option<String>, effort: Option<String>) -> Result<Choice> {
    let mut choice = parent.choice().context("Choose a model before starting a subagent.")?;
    let shared = &parent.shared;
    if let Some(name) = model {
        let model = shared.find_model(&name).with_context(|| shared.unknown_model(&name))?;
        let level = start::level(shared, &parent.session(), &model);
        choice = Choice { model, level, is_fallback: false };
    }
    if let Some(level) = effort {
        let (name, levels) = (choice.model.name(), choice.model.config.effort.levels());
        if levels.is_empty() {
            bail!("The model {name} has no effort levels.");
        }
        if !levels.contains(&level.as_str()) {
            bail!("The model {name} has no effort {level}. Available: {}.", levels.join(", "));
        }
        choice.level = level;
    }
    Ok(choice)
}

fn state(child: &Subagent) -> String {
    let progress = child.progress();
    format!("Subagent \"{}\" is {}.", child.title, if progress.is_stopping { "stopping" } else { progress.status.name() })
}

fn list(parent: &Agent) -> Value {
    let subagent = |child: &Arc<Subagent>| {
        let progress = child.progress();
        // One of an earlier run of sai has none until its server has listed the models.
        child.agent.refresh_model();
        let choice = child.agent.choice();
        // Without room on the disk, there is no file.
        let transcript = Some(child.agent.session().path.clone()).filter(|path| path.exists()).map(|path| path.display().to_string());
        let level = choice.as_ref().map(|choice| choice.model.config.effort.chosen(&choice.level)).filter(|level| !level.is_empty());
        let mut subagent = json!({
            "id": child.id(), "title": child.title, "model": choice.as_ref().map(|choice| choice.model.name()), "effort": level,
            "status": progress.status, "elapsed_seconds": progress.elapsed().as_secs(), "transcript": transcript,
        });
        if let Some(folder) = child.agent.other_folder() {
            subagent["cwd"] = json!(folder.display().to_string());
        }
        subagent
    };
    // One line for each model, because JSON would need one for each level.
    let model = |model: &Arc<Model>| {
        let levels = model.config.effort.levels();
        let effort = if levels.is_empty() { "no effort levels".into() } else { format!("effort {}", levels.join(", ")) };
        (model.name(), Value::String(format!("{}: {effort}", model.label())))
    };
    // Before the models are locked, because a subagent looks for its model while it holds its session.
    let subagents: Vec<Value> = parent.subagents.list().iter().map(subagent).collect();
    let models = parent.shared.models.read().unwrap();
    let mut list = json!({
        "subagents": subagents,
        "max_running": parent.shared.max_subagents(),
        "models": models.iter().take(MAX_MODELS).map(model).collect::<Map<_, _>>(),
    });
    if models.len() > MAX_MODELS {
        list["models_left_out"] = json!(models.len() - MAX_MODELS);
    }
    list
}
