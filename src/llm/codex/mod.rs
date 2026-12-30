mod convert;
mod process;

use std::sync::Mutex;

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::{Value, json};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::message::{Assistant, Reasoning, Stop, ToolCall, Usage};
use super::{Attempt, Delta, FIRST_TIMEOUT, Failure, IDLE_TIMEOUT, Request, Status, classify};
use crate::config::{Effort, Model, ModelConfig, Provider};
use crate::text::{NO_HASH, hash};
use process::Process;

pub async fn list_models(name: &str, provider: &Provider) -> Result<Vec<Model>> {
    let mut process = Process::start().await?;
    let login = process.call("account/read", json!({ "refreshToken": false })).await?;
    if login["requiresOpenaiAuth"] == true && login["account"].is_null() {
        bail!("Sign in with codex login first.");
    }

    let mut models = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let mut page = process.call("model/list", json!({ "cursor": cursor })).await?;
        for model in page["data"].as_array().context("Codex did not name its models.")? {
            let Some(id) = model["model"].as_str().or_else(|| model["id"].as_str()) else { continue };
            let levels = model["supportedReasoningEfforts"].as_array().into_iter().flatten();
            let levels = levels.filter_map(|level| level["reasoningEffort"].as_str());
            let config = ModelConfig {
                name: model["displayName"].as_str().map(String::from),
                images: model["inputModalities"].as_array().is_some_and(|kinds| kinds.iter().any(|kind| kind == "image")),
                effort: Effort::Names(levels.map(|level| if level == "none" { "off" } else { level }.to_string()).collect()),
                ..ModelConfig::named(id)
            };
            models.push(Model::new(name, provider, config));
        }
        cursor = page["nextCursor"].take();
        if cursor.is_null() {
            ensure!(!models.is_empty(), "Codex listed no models.");
            return Ok(models);
        }
    }
}

#[derive(Default)]
pub struct Worker(Mutex<Option<Waiting>>);

struct Waiting {
    process: Process,
    id: Value,
    history: u64,
    call: ToolCall,
}

impl Worker {
    pub fn stop(&self) {
        self.0.lock().unwrap().take();
    }
}

/// Only the result of the last call can go back to a waiting Codex.
/// A change of tools, compaction or a message during the call needs a new thread.
fn history(request: &Request<'_>, messages: &[Value]) -> u64 {
    let mut value = hash(NO_HASH, request.model.name().as_bytes());
    value = hash(value, request.level.as_bytes());
    for part in request.tools.iter().chain(messages) {
        value = hash(value, part.to_string().as_bytes());
    }
    value
}

async fn start(request: &Request<'_>) -> Result<Process> {
    let waiting = request.codex.and_then(|worker| worker.0.lock().unwrap().take());
    if let Some(mut waiting) = waiting
        && let [earlier @ .., answer, result] = request.messages.as_slice()
        && result["role"] == "tool"
        && result["tool_call_id"] == answer["tool_calls"][0]["id"]
        && answer["tool_calls"][0]["function"]["name"] == waiting.call.name
        && answer["tool_calls"][0]["function"]["arguments"] == waiting.call.arguments
        && history(request, earlier) == waiting.history
    {
        let reply = json!({ "id": waiting.id, "result": convert::result(result) });
        waiting.process.send(reply).await?;
        return Ok(waiting.process);
    }

    let mut process = Process::start().await?;
    let (system, messages) = request.messages.split_first().context("The request to Codex has no instructions.")?;
    let params = json!({
        "model": request.model.config.id, "ephemeral": true, "environments": [],
        "baseInstructions": system["content"], "developerInstructions": "Follow the instructions of sai.",
        "isolatedDynamicTools": true, "dynamicTools": convert::tools(request)
    });
    let started = process.call("thread/start", params).await?;
    ensure!(started["isolatedDynamicTools"] == true, "Update Codex to a version that can use only the tools of sai.");
    let id = started["thread"]["id"].as_str().context("Codex returned no thread ID.")?;
    process.call("thread/inject_items", json!({ "threadId": id, "items": convert::history(messages) })).await?;

    let effort = &request.model.config.effort;
    let level = match request.level {
        "off" if effort.levels().contains(&"off") => Some(json!("none")),
        level => effort.value(level),
    };
    let schema = request.response_format.as_ref().map(|format| &format["json_schema"]["schema"]);
    let params = json!({ "threadId": id, "input": [], "effort": level, "outputSchema": schema });
    process.request("turn/start", params).await?;
    Ok(process)
}

pub(super) async fn stream(request: &Request<'_>, cancel: &CancellationToken, on: &mut impl FnMut(Delta)) -> Result<Assistant, Attempt> {
    let mut message = request.empty_message();
    let answered = cancel.run_until_cancelled(receive(request, &mut message, on)).await;
    match answered {
        None => Err(Attempt::Final(Failure::Aborted(Box::new(message)))),
        Some(result) => result.map(|()| message),
    }
}

fn failure(error: &Value) -> Attempt {
    let text = error["message"].as_str().unwrap_or("Codex ended without an answer.");
    match error["codexErrorInfo"].as_str() {
        Some("contextWindowExceeded") => Attempt::Final(Failure::Overflow { message: text.into(), limit: None }),
        Some("badRequest") => classify(Some(Status::Code(400)), text, None),
        _ => Attempt::Final(Failure::Fatal { status: Some(Status::Unnamed), message: text.into() }),
    }
}

async fn receive(request: &Request<'_>, message: &mut Assistant, on: &mut impl FnMut(Delta)) -> Result<(), Attempt> {
    let mut process = timeout(IDLE_TIMEOUT, start(request)).await.context("Codex did not start in time.")??;
    let mut limit = FIRST_TIMEOUT;
    let mut streamed = false;
    let mut total = Usage::default();
    loop {
        let event = timeout(limit, process.next()).await.context("Codex stopped answering.")??;
        let params = &event["params"];
        let delta = params["delta"].as_str().unwrap_or_default();
        match event["method"].as_str().unwrap_or_default() {
            "item/agentMessage/delta" => {
                streamed = true;
                message.text.push_str(delta);
                on(Delta::Text(delta));
            }
            "item/completed" if params["item"]["type"] == "agentMessage" => {
                if !streamed && let Some(text) = params["item"]["text"].as_str() {
                    message.text.push_str(text);
                    on(Delta::Text(text));
                }
                streamed = false;
            }
            "item/reasoning/summaryTextDelta" => {
                let reasoning = message.reasoning.get_or_insert_with(|| Reasoning { field: "reasoning".into(), text: String::new() });
                reasoning.text.push_str(delta);
                on(Delta::Reasoning(delta));
            }
            "item/tool/call" => {
                let worker = request.codex.context("Codex asked for a tool when none was offered.")?;
                let name = params["tool"].as_str().context("Codex did not name the tool.")?;
                if !request.tools.iter().any(|tool| tool["function"]["name"] == name) {
                    return Err(anyhow!("Codex asked for an unknown tool: {name}").into());
                }
                let call = ToolCall {
                    id: params["callId"].as_str().context("Codex sent no call ID.")?.into(),
                    name: name.into(),
                    arguments: params["arguments"].to_string(),
                    refusal: None,
                    extra_content: None,
                };
                on(Delta::Tool { index: 0, name, arguments: &call.arguments });
                message.tool_calls.push(call.clone());
                message.stop = Stop::Tools;
                let history = history(request, &request.messages);
                *worker.0.lock().unwrap() = Some(Waiting { process, id: event["id"].clone(), history, call });
                return Ok(());
            }
            "thread/tokenUsage/updated" => {
                let tokens = &params["tokenUsage"];
                if let Some(window) = tokens["modelContextWindow"].as_u64().filter(|window| *window > 0 && *window < request.window) {
                    on(Delta::Window(window));
                }
                let count = |key: &str| tokens["last"][key].as_u64().unwrap_or_default();
                let usage = Usage {
                    input: count("inputTokens"),
                    output: count("outputTokens"),
                    cached: count("cachedInputTokens"),
                    written: count("cacheWriteInputTokens"),
                    cost: 0.0,
                };
                // Codex reports the usage of a call only after its result, sometimes together with the next answer.
                message.usage = Some(usage);
                total += usage;
                on(Delta::Usage(total));
            }
            "error" if params["willRetry"] != true => return Err(failure(&params["error"])),
            "turn/completed" => {
                if params["turn"]["status"] != "completed" {
                    return Err(failure(&params["turn"]["error"]));
                }
                message.stop = Stop::End;
                return Ok(());
            }
            _ if event["error"].is_object() => return Err(failure(&event["error"])),
            _ if !event["id"].is_null() && event["method"].is_string() => {
                return Err(anyhow!("Codex asked for an unexpected action.").into());
            }
            _ => continue,
        }
        limit = IDLE_TIMEOUT;
    }
}
