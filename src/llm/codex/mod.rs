mod convert;
mod limits;
mod process;

use std::collections::HashMap;
use std::sync::Mutex;

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::{Value, json};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::message::{Assistant, Reasoning, Stop, ToolCall, Usage};
use super::{Attempt, Delta, FINISH_TIMEOUT, FIRST_TIMEOUT, Failure, IDLE_TIMEOUT, Request, Status, classify};
use crate::config::{Effort, Model, ModelConfig, Provider};
use crate::text::{NO_HASH, hash};
pub use limits::limits;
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
    turn: String,
    history: u64,
    calls: Vec<(Value, ToolCall)>,
}

impl Worker {
    pub fn stop(&self) {
        self.0.lock().unwrap().take();
    }
}

impl Waiting {
    fn results<'a>(&self, request: &'a Request<'_>) -> Option<&'a [Value]> {
        let end = request.messages.len().checked_sub(self.calls.len())?;
        let (before, results) = request.messages.split_at(end);
        let (answer, earlier) = before.split_last()?;
        let calls = answer["tool_calls"].as_array()?;
        if calls.len() != self.calls.len() || history(request, earlier) != self.history {
            return None;
        }

        // A side chat gives each call a new ID.
        for (((_, sent), call), result) in self.calls.iter().zip(calls).zip(results) {
            let function = &call["function"];
            if result["role"] != "tool"
                || result["tool_call_id"] != call["id"]
                || function["name"] != sent.name
                || function["arguments"] != sent.arguments
            {
                return None;
            }
        }
        Some(results)
    }
}

/// Only the results of the last response can go back to a waiting Codex.
/// A change of tools, compaction, folder or a message during the call needs a new thread.
fn history(request: &Request<'_>, messages: &[Value]) -> u64 {
    let mut value = hash(NO_HASH, request.model.name().as_bytes());
    value = hash(value, request.level.as_bytes());
    value = hash(value, request.cwd.to_string_lossy().as_bytes());
    for part in request.tools.iter().chain(messages) {
        value = hash(value, part.to_string().as_bytes());
    }
    value
}

fn thread_params(request: &Request<'_>, instructions: &Value) -> Value {
    json!({
        "model": request.model.config.id, "ephemeral": true, "environments": [],
        "cwd": request.cwd.display().to_string(),
        "baseInstructions": instructions,
        "developerInstructions": "For MCP tools, use the prefix sai__ in place of mcp__.",
        "experimentalRawEvents": true,
        "isolatedDynamicTools": true, "dynamicTools": convert::tools(request)
    })
}

async fn start(request: &Request<'_>) -> Result<(Process, String)> {
    let waiting = request.codex.and_then(|worker| worker.0.lock().unwrap().take());
    if let Some(mut waiting) = waiting
        && let Some(results) = waiting.results(request)
    {
        for ((id, _), result) in waiting.calls.iter().zip(results) {
            waiting.process.send(json!({ "id": id, "result": convert::result(result) })).await?;
        }
        return Ok((waiting.process, waiting.turn));
    }

    let mut process = Process::start().await?;
    let (system, messages) = request.messages.split_first().context("The request to Codex has no instructions.")?;
    let started = process.call("thread/start", thread_params(request, &system["content"])).await?;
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
    let started = process.call("turn/start", params).await?;
    let turn = started["turn"]["id"].as_str().context("Codex returned no turn ID.")?;
    Ok((process, turn.into()))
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

fn read_usage(usage: &Value) -> Usage {
    let count = |key: &str| usage[key].as_u64();
    Usage {
        input: count("inputTokens").unwrap_or(0),
        output: count("outputTokens").unwrap_or(0),
        reasoning: count("reasoningOutputTokens"),
        cached: count("cachedInputTokens").unwrap_or(0),
        written: count("cacheWriteInputTokens").unwrap_or(0),
        cost: 0.0,
    }
}

async fn receive(request: &Request<'_>, message: &mut Assistant, on: &mut impl FnMut(Delta)) -> Result<(), Attempt> {
    let (mut process, turn) = timeout(IDLE_TIMEOUT, start(request)).await.context("Codex did not start in time.")??;
    let mut limit = FIRST_TIMEOUT;
    let mut streamed = false;
    let mut order = Vec::new();
    let mut calls = HashMap::new();
    let mut complete = false;
    let mut total = Usage::default();
    loop {
        let event = timeout(limit, process.next()).await.with_context(|| {
            if !calls.is_empty() || !order.is_empty() { "Codex did not finish its tool calls." } else { "Codex stopped answering." }
        })??;
        let params = &event["params"];
        let delta = params["delta"].as_str().unwrap_or_default();
        match event["method"].as_str().unwrap_or_default() {
            "account/rateLimits/updated" => on(Delta::Limits(limits::read(params))),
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
            // The tool requests can arrive in any order, before or after the end of the response.
            "rawResponseItem/completed" if params["turnId"] == turn && params["item"]["type"] == "function_call" => {
                let id = params["item"]["call_id"].as_str().context("Codex sent no call ID.")?;
                order.push(id.to_string());
            }
            "item/tool/call" if params["turnId"] == turn => {
                let name = params["tool"].as_str().context("Codex did not name the tool.")?;
                let name = convert::original(name, request.tools).with_context(|| format!("Codex asked for an unknown tool: {name}"))?;
                let call = ToolCall {
                    id: params["callId"].as_str().context("Codex sent no call ID.")?.into(),
                    name: name.into(),
                    arguments: params["arguments"].to_string(),
                    refusal: None,
                    extra_content: None,
                };
                let id = event.get("id").context("Codex sent no request ID.")?;
                if calls.insert(call.id.clone(), (id.clone(), call)).is_some() {
                    return Err(anyhow!("Codex repeated a tool call ID.").into());
                }
            }
            "rawResponse/completed" if params["turnId"] == turn => {
                // After one without calls, another response can follow, which has to report its count too.
                complete = !order.is_empty();
                if params["usage"].is_object() {
                    let usage = read_usage(&params["usage"]);
                    message.usage = Some(usage.after(message.usage));
                    total += usage;
                    on(Delta::Usage(total));
                }
            }
            // The count here can belong to the response before this one.
            "thread/tokenUsage/updated" => {
                let window = params["tokenUsage"]["modelContextWindow"].as_u64();
                if let Some(window) = window.filter(|window| *window > 0 && *window < request.window) {
                    on(Delta::Window(window));
                }
            }
            "error" if params["willRetry"] != true => return Err(failure(&params["error"])),
            "turn/completed" => {
                if params["turn"]["status"] != "completed" {
                    return Err(failure(&params["turn"]["error"]));
                }
                if !order.is_empty() || !calls.is_empty() {
                    return Err(anyhow!("Codex ended with incomplete tool calls.").into());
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
        if complete && !order.is_empty() && order.len() == calls.len() {
            let ordered = order.iter().map(|id| calls.remove(id)).collect::<Option<Vec<_>>>().context("Codex sent mismatched tool IDs.")?;
            for (index, (_, call)) in ordered.iter().enumerate() {
                on(Delta::Tool { index, name: &call.name, arguments: &call.arguments });
                message.tool_calls.push(call.clone());
            }
            message.stop = Stop::Tools;
            // A summary has no worker for the results, so its thread ends with the process, as in Claude Code.
            if let Some(worker) = request.codex {
                let history = history(request, &request.messages);
                *worker.0.lock().unwrap() = Some(Waiting { process, turn, history, calls: ordered });
            }
            return Ok(());
        }
        limit = if complete { FINISH_TIMEOUT } else { IDLE_TIMEOUT };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Compaction;
    use std::path::PathBuf;

    fn request<'a>(model: &'a Model, compaction: &'a Compaction, cwd: &str) -> Request<'a> {
        Request {
            model,
            level: "high",
            messages: vec![json!({ "role": "system", "content": "The instructions." })],
            tools: &[],
            response_format: None,
            allow_tools: true,
            prompt_tokens: 0,
            window: 128_000,
            compaction,
            cwd: PathBuf::from(cwd),
            worker: None,
            codex: None,
        }
    }

    #[test]
    fn the_reasoning_is_counted_only_when_codex_reports_it() {
        let first = read_usage(&json!({ "outputTokens": 70, "reasoningOutputTokens": 63 }));
        let second = read_usage(&json!({ "outputTokens": 7 }));
        assert_eq!([first.reasoning, second.reasoning], [Some(63), None]);
        // One turn can have several responses, whose thoughts are joined.
        assert_eq!((second.after(Some(first)).reasoning, first.after(Some(first)).reasoning), (Some(63), Some(126)));
    }

    #[test]
    fn a_thread_starts_in_the_folder_of_the_agent() {
        let model = Model::new("server", &Provider::default(), ModelConfig::named("gpt-5.2"));
        let compaction = Compaction::default();
        let one = request(&model, &compaction, "/work/one");
        assert_eq!(thread_params(&one, &one.messages[0])["cwd"], "/work/one");
        assert_ne!(history(&one, &[]), history(&request(&model, &compaction, "/work/two"), &[]));
    }
}
