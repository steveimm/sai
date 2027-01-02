pub mod claude;
pub mod codex;
pub mod limits;
pub mod message;

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use futures_util::StreamExt;
use regex::Regex;
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use reqwest::{Method, RequestBuilder, Response};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::config::{Compaction, Kind, Model, ModelConfig, Provider};
use crate::http::{EventLines, client, describe, error_text, event_bytes, header, moved, retry_after};
use crate::llm::message::{Assistant, Reasoning, Stop, ToolCall, Usage};
use crate::text::{clip, expand_env, format_interval, new_id};

/// How long a server may work until its first word. One on the same computer can read a long prompt for many minutes.
const FIRST_TIMEOUT: Duration = Duration::from_secs(1800);
/// How long it may be silent after that.
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// How long a finished response waits for its usage and the end of the stream.
const FINISH_TIMEOUT: Duration = Duration::from_secs(5);
const LIST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RETRIES: u32 = 5;
const ERROR_BYTES: usize = 2000;
const STALLED: &str = "The server stopped sending data.";
const BROKEN_OFF: &str = "The connection closed before the response was complete.";
/// Room between the estimated prompt and the window, since the estimate is rough.
const MIN_MARGIN: u64 = 4096;
/// The estimate can be too high, so a full window still leaves room for a short response.
const MIN_OUTPUT: u64 = 1024;
/// A server that asks for a longer wait has run out of quota rather than being busy.
const MAX_SERVER_DELAY: Duration = Duration::from_secs(60);

pub struct Request<'a> {
    pub model: &'a Model,
    pub level: &'a str,
    pub messages: Vec<Value>,
    pub tools: &'a [Value],
    pub response_format: Option<Value>,
    /// False for summaries. The tools are still sent, so that the prompt stays the same.
    pub allow_tools: bool,
    /// Estimated tokens in the prompt, used to keep `max_tokens` inside the window.
    pub prompt_tokens: u64,
    /// The context window, which can be smaller than the configured one.
    pub window: u64,
    /// Knows how much of a window an answer should have.
    pub compaction: &'a Compaction,
    /// The folder of the agent.
    pub cwd: PathBuf,
    /// The Claude Code of the agent. A request that is no part of its conversation, such as a summary, has none.
    pub worker: Option<&'a Arc<claude::Worker>>,
    pub codex: Option<&'a codex::Worker>,
}

pub enum Delta<'a> {
    Text(&'a str),
    Reasoning(&'a str),
    /// The arguments received so far for one tool call.
    Tool {
        index: usize,
        name: &'a str,
        arguments: &'a str,
    },
    /// The attempt failed, and the next one starts from the beginning.
    Retry {
        attempt: u32,
        delay: Duration,
        error: &'a str,
    },
    /// Claude Code retracted what it had shown, so the answer starts over.
    Retract,
    /// The server has named its window, and the request is sent again with less room for the answer.
    Window(u64),
    /// Comes once for each request that was sent, with zeros when the server reported nothing.
    Usage(Usage),
    /// Something that the user has to know, but that does not end the request.
    Warning(&'a str),
    /// How much of the plan is used up.
    Limits(Vec<limits::Limit>),
}

#[derive(Debug)]
pub enum Failure {
    /// The user stopped the request. Holds what had arrived.
    Aborted(Box<Assistant>),
    /// The prompt does not fit. Holds the server's real limit when it names one.
    Overflow {
        message: String,
        limit: Option<u64>,
    },
    Fatal {
        status: Option<Status>,
        message: String,
    },
}

/// The status of an error that the server has reported. Other failures, such as a lost connection, have none.
#[derive(Debug, Clone, Copy)]
pub enum Status {
    Code(u16),
    /// The error came inside an answer and has no status.
    Unnamed,
}

impl Failure {
    pub fn message(&self) -> String {
        match self {
            Self::Aborted(_) => "Interrupted.".into(),
            Self::Overflow { message, .. } | Self::Fatal { message, .. } => message.clone(),
        }
    }
}

enum Attempt {
    Final(Failure),
    Again { status: Option<Status>, error: String, after: Option<Duration> },
}

impl From<anyhow::Error> for Attempt {
    fn from(error: anyhow::Error) -> Self {
        Self::Final(Failure::Fatal { status: None, message: format!("{error:#}") })
    }
}

impl Attempt {
    fn again(error: impl Into<String>) -> Self {
        Self::Again { status: None, error: error.into(), after: None }
    }

    /// Not tried again, because that would take as long once more.
    fn no_answer() -> Self {
        let message = format!("The server did not answer within {} minutes.", FIRST_TIMEOUT.as_secs() / 60);
        Self::Final(Failure::Fatal { status: None, message })
    }
}

/// Sends the request and reads the stream, retrying temporary failures.
pub async fn complete(mut request: Request<'_>, cancel: &CancellationToken, mut on: impl FnMut(Delta)) -> Result<Assistant, Failure> {
    let mut post = match request.model.server.kind {
        Kind::ClaudeCode | Kind::Codex => None,
        // Only the bytes stay in memory while the answer arrives.
        Kind::OpenaiChatCompletions => Some(request.post().map_err(|error| {
            let message = format!("Cannot send a request to {}. {error}", request.model.provider);
            Failure::Fatal { status: None, message }
        })?),
    };
    let mut attempt = 0;
    let mut refused = None;
    loop {
        let mut usage = Usage::default();
        let mut has_begun = false;
        let mut forward = |delta: Delta| match delta {
            // Some servers repeat it with every chunk.
            Delta::Usage(so_far) => usage = so_far,
            delta => {
                has_begun = true;
                on(delta);
            }
        };
        let reply = match &post {
            Some(post) => stream(&request, post, cancel, &mut forward).await,
            None if request.model.server.kind == Kind::Codex => codex::stream(&request, cancel, &mut forward).await,
            None => claude::stream(&request, cancel, &mut forward).await,
        };
        // Claude Code says itself what it cost.
        if request.model.server.kind != Kind::ClaudeCode {
            usage.cost = request.model.config.price.of(&usage);
        }
        on(Delta::Usage(usage));
        let (status, error, after) = match reply {
            Ok(message) if message.is_empty() && message.stop != Stop::Length && attempt < 2 => {
                (None, "The model returned an empty response.".to_string(), None)
            }
            Ok(message) => return Ok(message),
            Err(Attempt::Final(Failure::Fatal { status: Some(Status::Code(400 | 422)), message }))
                if message.contains("stream_options") && post.as_mut().is_some_and(|post| request.leave_out_usage(post)) =>
            {
                continue;
            }
            // Many servers count the room for the answer too.
            Err(Attempt::Final(Failure::Overflow { message, limit: Some(window) }))
                if !has_begun
                    && window <= request.window
                    && post.as_mut().is_some_and(|post| request.leave_less_room(post, window, named_prompt(&message))) =>
            {
                request.window = window;
                on(Delta::Window(window));
                refused = Some(Failure::Overflow { message, limit: Some(window) });
                continue;
            }
            // With less room, it can break another limit of the server, such as one for thoughts.
            Err(Attempt::Final(failure @ Failure::Fatal { .. })) => return Err(refused.unwrap_or(failure)),
            Err(Attempt::Final(failure)) => return Err(failure),
            Err(Attempt::Again { status, error, after }) => (status, error, after),
        };
        attempt += 1;
        if attempt > MAX_RETRIES {
            return Err(Failure::Fatal { status, message: error });
        }

        let own_delay = Duration::from_millis(500 * (1 << (attempt - 1)));
        let delay = after.unwrap_or_default().max(own_delay);
        on(Delta::Retry { attempt, delay, error: &error });
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = cancel.cancelled() => return Err(Failure::Aborted(Box::new(request.empty_message()))),
        }
    }
}

impl Request<'_> {
    fn empty_message(&self) -> Assistant {
        Assistant { model: self.model.name(), stop: Stop::Aborted, ..Assistant::default() }
    }

    fn post(&mut self) -> Result<reqwest::Request> {
        let builder = open(&self.model.server, Method::POST, "/chat/completions")?.header(CONTENT_TYPE, "application/json");
        builder.body(self.body().to_string()).build().map_err(|error| anyhow!(describe(&error)))
    }

    /// Takes `stream_options` out of a request that the server has refused, and out of all later ones for the model.
    /// The usage is then an estimate. False when there is nothing to take out, or when the user has set the field.
    fn leave_out_usage(&self, post: &mut reqwest::Request) -> bool {
        let is_set = self.model.config.extra_body.contains_key("stream_options");
        let is_changed = !is_set && change_body(post, |body| body.remove("stream_options").is_some());
        if is_changed {
            self.model.without_usage.store(true, Ordering::Relaxed);
        }
        is_changed
    }

    /// Lowers `max_tokens` to what a window leaves free. False when the prompt takes so much of it that it has to get shorter instead,
    /// or when the user has set the field in `extra_body`. `named` is the size of the prompt that the server has named.
    fn leave_less_room(&self, post: &mut reqwest::Request, window: u64, named: Option<u64>) -> bool {
        let config = &self.model.config;
        let prompt = self.prompt_tokens.max(named.unwrap_or(0));
        if config.max_tokens.is_none() || config.extra_body.contains_key("max_tokens") || prompt > window - self.compaction.reserve(window)
        {
            return false;
        }
        let room = room_for_answer(window, prompt);
        change_body(post, |body| {
            let is_less = body.get("max_tokens").and_then(Value::as_u64).is_some_and(|before| room < before);
            is_less && body.insert("max_tokens".into(), json!(room)).is_some()
        })
    }

    /// Takes the messages out of the request, because a copy of a long conversation needs much memory.
    fn body(&mut self) -> Value {
        let config = &self.model.config;
        let mut body = Map::new();
        body.insert("model".into(), json!(config.id));
        body.insert("messages".into(), Value::Array(std::mem::take(&mut self.messages)));
        body.insert("stream".into(), json!(true));
        if !self.model.without_usage.load(Ordering::Relaxed) {
            body.insert("stream_options".into(), json!({ "include_usage": true }));
        }
        if !self.tools.is_empty() {
            body.insert("tools".into(), json!(self.tools));
            if !self.allow_tools {
                body.insert("tool_choice".into(), json!("none"));
            }
        }
        if let Some(limit) = config.max_tokens {
            body.insert("max_tokens".into(), json!(limit.min(room_for_answer(self.window, self.prompt_tokens))));
        }
        if let Some(format) = &self.response_format {
            body.insert("response_format".into(), format.clone());
        }

        let effort = config.effort.value(self.level);
        let mut placed = false;
        for (key, value) in &config.extra_body {
            if let Some(value) = fill(value, self.level, effort.as_ref(), &mut placed) {
                body.insert(key.clone(), value);
            }
        }
        if let (false, Some(effort)) = (placed, effort) {
            body.entry("reasoning_effort").or_insert(effort);
        }
        Value::Object(body)
    }
}

/// The most that `max_tokens` can be. The margin is there because the size of the prompt is an estimate.
fn room_for_answer(window: u64, prompt: u64) -> u64 {
    let free = window.saturating_sub(prompt);
    let margin = MIN_MARGIN.max(prompt * 15 / 100).min(free / 2);
    (free - margin).max(MIN_OUTPUT)
}

/// Changes the body of a request that is sent again. `change` returns whether it has changed something.
fn change_body(post: &mut reqwest::Request, change: impl FnOnce(&mut Map<String, Value>) -> bool) -> bool {
    let mut body = post.body().and_then(|body| serde_json::from_slice(body.as_bytes()?).ok()).unwrap_or_default();
    let is_changed = change(&mut body);
    if is_changed {
        *post.body_mut() = Some(Value::Object(body).to_string().into());
    }
    is_changed
}

/// Replaces `$thinking` and `$effort`. A key or an item whose level has no value is left out.
fn fill(value: &Value, level: &str, effort: Option<&Value>, placed: &mut bool) -> Option<Value> {
    match value {
        Value::String(text) if text == "$effort" => {
            *placed = true;
            effort.cloned()
        }
        Value::String(text) if text == "$thinking" => {
            *placed = true;
            Some(json!(level != "off"))
        }
        Value::Object(map) => {
            let filled = map.iter().filter_map(|(key, value)| Some((key.clone(), fill(value, level, effort, placed)?)));
            Some(Value::Object(filled.collect()))
        }
        Value::Array(items) => Some(items.iter().filter_map(|item| fill(item, level, effort, placed)).collect()),
        other => Some(other.clone()),
    }
}

#[derive(Default)]
struct PartialCall {
    index: Option<u64>,
    id: String,
    name: String,
    arguments: String,
    extra_content: Option<Value>,
}

/// Collects tool call deltas, matched by index and then by id.
#[derive(Default)]
struct Calls(Vec<PartialCall>);

impl Calls {
    fn add(&mut self, delta: &Value) -> usize {
        let index = delta["index"].as_u64();
        let id = delta["id"].as_str().unwrap_or_default();
        let name = delta["function"]["name"].as_str().unwrap_or_default();
        let arguments = match &delta["function"]["arguments"] {
            Value::String(text) => text.clone(),
            Value::Null => String::new(),
            // Some servers send the arguments as an object.
            other => other.to_string(),
        };

        let found = match index {
            Some(_) => self.0.iter().rposition(|call| call.index == index),
            None if id.is_empty() => self.0.len().checked_sub(1).filter(|_| name.is_empty()),
            None => self.0.iter().rposition(|call| call.id == id),
        };
        // A new id under a used index is a new call when the old one is already complete.
        let found = found.filter(|&at| {
            let call = &self.0[at];
            id.is_empty() || call.id.is_empty() || call.id == id || serde_json::from_str::<Value>(&call.arguments).is_err()
        });
        let at = found.unwrap_or_else(|| {
            self.0.push(PartialCall { index, ..PartialCall::default() });
            self.0.len() - 1
        });

        let call = &mut self.0[at];
        if call.id.is_empty() {
            call.id = id.into();
        }
        if call.name.is_empty() {
            call.name = name.into();
        }
        call.arguments.push_str(&arguments);
        if !delta["extra_content"].is_null() {
            call.extra_content = Some(delta["extra_content"].clone());
        }
        at
    }

    fn finish(self) -> Vec<ToolCall> {
        let call = |call: PartialCall| ToolCall {
            id: if call.id.is_empty() { format!("call_{}", new_id()) } else { call.id },
            name: call.name,
            arguments: call.arguments,
            extra_content: call.extra_content,
            refusal: None,
        };
        self.0.into_iter().map(call).collect()
    }
}

/// The message being received.
struct Incoming {
    message: Assistant,
    calls: Calls,
    finish: Option<String>,
}

impl Incoming {
    fn chunk(&mut self, chunk: &Value, on: &mut impl FnMut(Delta)) -> Result<(), Attempt> {
        if let Some(error) = chunk.get("error").filter(|error| !error.is_null()) {
            let code = &error["code"];
            let code = code.as_u64().or_else(|| code.as_str()?.parse().ok()).and_then(|code| code.try_into().ok());
            // Some servers have numbers of their own, which are no status.
            let status = code.filter(|code| (400..600).contains(code)).map_or(Status::Unnamed, Status::Code);
            return Err(classify(Some(status), &chunk.to_string(), None));
        }
        let choice = &chunk["choices"][0];
        let usage = if chunk["usage"].is_object() { &chunk["usage"] } else { &choice["usage"] };
        if usage.is_object() {
            let usage = parse_usage(usage);
            self.message.usage = Some(usage);
            on(Delta::Usage(usage));
        }

        // A server that does not stream sends the whole message at once.
        let delta = if choice["delta"].is_object() { &choice["delta"] } else { &choice["message"] };
        let fields = ["reasoning_content", "reasoning", "reasoning_text"];
        let reasoning = fields.iter().find_map(|field| Some((*field, delta[*field].as_str().filter(|text| !text.is_empty())?)));
        if let Some((field, text)) = reasoning {
            let stored = self.message.reasoning.get_or_insert_with(|| Reasoning { field: field.into(), text: String::new() });
            stored.text.push_str(text);
            on(Delta::Reasoning(text));
        }
        if let Some(details) = delta["reasoning_details"].as_array() {
            merge_details(&mut self.message.reasoning_details, details);
        }
        let texts = ["content", "refusal"].map(|field| content_text(&delta[field]));
        if let Some(text) = texts.iter().find(|text| !text.is_empty()) {
            self.message.text.push_str(text);
            on(Delta::Text(text));
        }
        for call in delta["tool_calls"].as_array().into_iter().flatten() {
            let index = self.calls.add(call);
            let call = &self.calls.0[index];
            on(Delta::Tool { index, name: &call.name, arguments: &call.arguments });
        }
        if let Some(reason) = choice["finish_reason"].as_str().filter(|reason| !reason.is_empty()) {
            self.finish = Some(reason.into());
        }
        Ok(())
    }

    fn finish(mut self, done: bool) -> Result<Assistant, Attempt> {
        self.message.tool_calls = self.calls.finish();
        let has_calls = !self.message.tool_calls.is_empty();
        self.message.stop = match self.finish.as_deref() {
            // Mistral and Z.ai have names of their own for a full window.
            Some("length" | "model_length" | "model_context_window_exceeded") => Stop::Length,
            Some("content_filter" | "sensitive") => {
                let message = "The server's content filter stopped the response.".into();
                return Err(Attempt::Final(Failure::Fatal { status: None, message }));
            }
            Some("error" | "error_finish" | "network_error" | "abort" | "aborted" | "insufficient_system_resource") => {
                return Err(Attempt::again("The server ended the response with an error."));
            }
            None if !done => return Err(Attempt::again(BROKEN_OFF)),
            _ if has_calls => Stop::Tools,
            _ => Stop::End,
        };
        if self.message.tool_calls.iter().any(|call| call.name.is_empty()) {
            return Err(Attempt::again("The model sent a tool call without a name."));
        }
        Ok(self.message)
    }
}

/// The text of a content, which some servers send as a list of parts. Thoughts in the list are left out.
fn content_text(content: &Value) -> Cow<'_, str> {
    let Some(parts) = content.as_array() else { return content.as_str().unwrap_or_default().into() };
    parts.iter().filter(|part| part["type"] == "text").filter_map(|part| part["text"].as_str()).collect::<String>().into()
}

/// OpenRouter splits one detail over many deltas. Text parts are joined, everything else stays as sent.
fn merge_details(stored: &mut Vec<Value>, details: &[Value]) {
    for detail in details {
        let same = stored.last_mut().filter(|last| last["type"] == detail["type"] && last["index"] == detail["index"]);
        let field = match detail["type"].as_str() {
            Some("reasoning.text") => "text",
            Some("reasoning.summary") => "summary",
            _ => "",
        };
        // The signature of a text can come alone, after the text itself.
        let text = detail[field].as_str().or((field == "text").then_some(""));
        match (same, text) {
            (Some(last), Some(text)) => {
                let joined = format!("{}{text}", last[field].as_str().unwrap_or_default());
                for (key, value) in detail.as_object().into_iter().flatten().filter(|(_, value)| !value.is_null()) {
                    last[key] = value.clone();
                }
                last[field] = json!(joined);
            }
            _ => stored.push(detail.clone()),
        }
    }
}

fn parse_usage(usage: &Value) -> Usage {
    let count = |value: &Value| value.as_u64();
    let details = &usage["prompt_tokens_details"];
    Usage {
        input: count(&usage["prompt_tokens"]).unwrap_or(0),
        output: count(&usage["completion_tokens"]).unwrap_or(0),
        reasoning: count(&usage["completion_tokens_details"]["reasoning_tokens"]),
        cached: count(&details["cached_tokens"])
            .or_else(|| count(&usage["prompt_cache_hit_tokens"]))
            .or_else(|| count(&usage["cached_tokens"]))
            .unwrap_or(0),
        written: count(&details["cache_write_tokens"]).or_else(|| count(&usage["cache_creation_input_tokens"])).unwrap_or(0),
        cost: 0.0,
    }
}

async fn stream(
    request: &Request<'_>,
    post: &reqwest::Request,
    cancel: &CancellationToken,
    on: &mut impl FnMut(Delta),
) -> Result<Assistant, Attempt> {
    let mut incoming = Incoming { message: request.empty_message(), calls: Calls::default(), finish: None };
    let aborted = |incoming: Incoming| Attempt::Final(Failure::Aborted(Box::new(incoming.message)));

    let sent = client(post.method(), post.url().as_str()).execute(post.try_clone().expect("the body is in memory"));
    let response = tokio::select! {
        sent = tokio::time::timeout(FIRST_TIMEOUT, sent) => match sent {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => return Err(Attempt::again(describe(&error))),
            Err(_) => return Err(Attempt::no_answer()),
        },
        _ = cancel.cancelled() => return Err(aborted(incoming)),
    };
    let status = response.status().as_u16();
    if let Some(mut url) = moved(post.url().as_str(), &response) {
        url.set_query(None);
        let address = url.as_str().trim_end_matches('/').trim_end_matches("/chat/completions");
        let message = format!("{} redirects to {address}. Change base_url in config.toml", request.model.server.base_url);
        return Err(Attempt::Final(Failure::Fatal { status: Some(Status::Code(status)), message }));
    }
    let after = retry_after(&response);
    let kind = header(&response, "content-type").unwrap_or_default().to_string();
    if status != 200 || kind.starts_with("text/html") || kind.starts_with("application/json") {
        let text = match cancel.run_until_cancelled(read(response, if status == 200 { FIRST_TIMEOUT } else { IDLE_TIMEOUT })).await {
            Some(Ok(text)) => text,
            // The status of an error says enough without its text.
            Some(Err(_)) if status != 200 => String::new(),
            Some(Err(error)) if error == STALLED => return Err(Attempt::no_answer()),
            Some(Err(error)) => return Err(Attempt::again(error)),
            None => return Err(aborted(incoming)),
        };
        let reply = match serde_json::from_str::<Value>(&text) {
            // Some servers report an error with status 200.
            Ok(reply) if status == 200 && (reply["choices"].is_array() || !reply["error"].is_null()) => reply,
            // Without an announced length, only the text shows that the connection broke.
            Err(error) if status == 200 && error.is_eof() => return Err(Attempt::again(BROKEN_OFF)),
            _ => return Err(classify(Some(Status::Code(status)), &text, after)),
        };
        incoming.chunk(&reply, on)?;
        return incoming.finish(true);
    }

    let mut bytes = event_bytes(response);
    let mut lines = EventLines::default();
    let mut done = false;
    loop {
        let has_begun = !incoming.message.text.is_empty() || incoming.message.reasoning.is_some() || !incoming.calls.0.is_empty();
        let limit = match incoming.finish {
            Some(_) => FINISH_TIMEOUT,
            None if has_begun => IDLE_TIMEOUT,
            None => FIRST_TIMEOUT,
        };
        let next = tokio::select! {
            next = tokio::time::timeout(limit, bytes.next()) => next,
            _ = cancel.cancelled() => return Err(aborted(incoming)),
        };
        let data = match next {
            Ok(Some(Ok(data))) => data,
            // A finished response is complete even if the connection breaks or stays open afterwards.
            Ok(Some(Err(_))) | Err(_) if incoming.finish.is_some() => break,
            Ok(None) => break,
            Ok(Some(Err(error))) => return Err(Attempt::again(describe(&error))),
            Err(_) if !has_begun => return Err(Attempt::no_answer()),
            Err(_) => return Err(Attempt::again(STALLED)),
        };
        for data in lines.push(data.as_ref()).iter().filter(|data| !data.is_empty()) {
            if data == "[DONE]" {
                done = true;
                break;
            }
            let chunk: Value = serde_json::from_str(data)
                .map_err(|_| Attempt::again(format!("The server sent data that is not valid JSON: {}", clip(data, 200))))?;
            incoming.chunk(&chunk, on)?;
        }
        if done {
            break;
        }
    }
    incoming.finish(done)
}

/// Reads a body that is no stream. Some servers send spaces while the model works, so only a silence has a time limit.
async fn read(mut response: reqwest::Response, silence: Duration) -> Result<String, String> {
    let mut body = Vec::new();
    loop {
        match tokio::time::timeout(silence, response.chunk()).await {
            Ok(Ok(Some(data))) => body.extend_from_slice(&data),
            Ok(Ok(None)) => return Ok(String::from_utf8_lossy(&body).into()),
            Ok(Err(error)) => return Err(describe(&error)),
            Err(_) => return Err(STALLED.into()),
        }
    }
}

/// A request to a provider, with its key and headers. Names the one that cannot be sent, because reqwest does not.
fn open(provider: &Provider, method: Method, path: &str) -> Result<RequestBuilder> {
    const PROBLEM: &str = "has a line break or another character that cannot be sent.";
    let url = format!("{}{path}", provider.base_url.trim_end_matches('/'));
    let mut builder = client(&method, &url).request(method, url);
    if let Some(key) = provider.key()? {
        ensure!(key.parse::<HeaderValue>().is_ok(), "The API key {PROBLEM}");
        builder = builder.bearer_auth(key);
    }
    for (name, value) in &provider.headers {
        let value = expand_env(value)?;
        ensure!(name.parse::<HeaderName>().is_ok() && value.parse::<HeaderValue>().is_ok(), "The header `{name}` {PROBLEM}");
        builder = builder.header(name, value);
    }
    Ok(builder)
}

static OVERFLOW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\bcontext[_\s-]?(?:length|window|size)[_\s-]?(?:has been )?exceed|\bmaximum context length\b|\bprompt\s+(?:is\s+)?too long\b",
        r"|\binput\s+(?:token\s+)?(?:count\s+|length\s+)?(?:is\s+)?too long\b|\brange of input length should be\b",
        r"|\binputs`?\s+tokens\s*\+\s*`?max_new_tokens`?\s+must be\s*<=|\binputs`?\s+must have less than\s+\d[\d,]*\s+tokens\b",
        r"|\btoo many tokens\b|\btokens?\s*>\s*[\d,]+\s*(?:maximum|max|limit)\b",
        r"|\b(?:input|prompt|messages?|context)\b[^\n]{0,120}\btokens?\b[^\n]{0,120}\bexceed(?:s|ed|ing)?\b",
        r"|\bexceeds? the (?:available )?context (?:size|window)\b|\blonger than (?:the )?(?:model['’]s )?context length\b",
        r"|\blonger than the maximum model length\b|\bcontext length (?:is|of) only \d|\breached context length of \d",
        r"|\bcannot truncate prompt with n_keep\b",
        r"|\breduce the length of the messages\b|\bgreater than the context length\b|\bexceeded model token limit\b",
        r"|\bprompt exceeds max length\b|\btoken limit exceeded\b|\bmaximum prompt length is \d|\brequest_too_large\b",
        r"|\bexceeds (?:the )?maximum allowed input length\b|\bprompt has [\d,]+ tokens?, but the configured context size\b",
        r"|\bdecoded body exceeds \d+ bytes\b",
    ))
    .unwrap()
});
static NOT_OVERFLOW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)rate.?limit|too many requests|throttl|tokens per (?:minute|day)|deadline exceeded").unwrap());
static LIMIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?:maximum model length of|context (?:size|window|length) (?:(?:is|of)(?: only)?|\()",
        r#"|\bn_ctx"?\s*[:=(]|max_new_tokens\W+must be <=)\s*(\d[\d,]*)"#,
    ))
    .unwrap()
});
static PERMANENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)insufficient_quota|quota exceeded|out of budget|available balance|usage ?limit|invalid_api_key",
        r#"|(?:^|[^/])billing|content[_ ]policy|"code"\s*:\s*"?1308\b"#,
    ))
    .unwrap()
});

/// The wait that an error names in its text, as Gemini and Groq do. One with minutes is not read.
fn named_wait(body: &str) -> Option<Duration> {
    static WAIT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:retry|try again) in (\d+(?:\.\d+)?)\s*(ms|s|seconds?)\b").unwrap());
    let found = WAIT.captures(body)?;
    let unit = if found[2].eq_ignore_ascii_case("ms") { 1000.0 } else { 1.0 };
    Duration::try_from_secs_f64(found[1].parse::<f64>().ok()? / unit).ok()
}

/// The size of the prompt that an error names, as vLLM, SGLang and OpenAI do when they count the room for the answer too.
fn named_prompt(message: &str) -> Option<u64> {
    static PROMPT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(\d[\d,]*) (?:input tokens|in the messages|tokens from the input)\b").unwrap());
    PROMPT.captures(message)?[1].replace(',', "").parse().ok()
}

fn classify(status: Option<Status>, body: &str, after: Option<Duration>) -> Attempt {
    let code = if let Some(Status::Code(code)) = status { Some(code) } else { None };
    let message = error_text(code, body, ERROR_BYTES);
    if (OVERFLOW.is_match(body) || code == Some(413)) && !NOT_OVERFLOW.is_match(body) {
        let limit = LIMIT.captures(body).and_then(|found| found[1].replace(',', "").parse().ok());
        return Attempt::Final(Failure::Overflow { message, limit });
    }
    let temporary = code.is_none_or(|code| matches!(code, 408 | 409 | 425 | 429) || code >= 500);
    let after = after.or_else(|| named_wait(body));
    let long_wait = after.filter(|after| *after > MAX_SERVER_DELAY);
    // Gemini speaks of the quota and of billing also when it only wants a short pause.
    if temporary && long_wait.is_none() && (after.is_some() || !PERMANENT.is_match(body)) {
        return Attempt::Again { status, error: message, after };
    }
    let wait = long_wait.map(|after| format!("\nThe server asks to wait {}.", format_interval(after)));
    Attempt::Final(Failure::Fatal { status, message: message + &wait.unwrap_or_default() })
}

/// Asks the server which models it has. Used for providers without configured models.
pub async fn list_models(name: &str, provider: &Provider) -> Result<Vec<Model>> {
    if provider.kind == Kind::Codex {
        return tokio::time::timeout(LIST_TIMEOUT, codex::list_models(name, provider))
            .await
            .context("Codex did not list its models in time.")?;
    }
    if provider.kind == Kind::ClaudeCode {
        return claude::within(LIST_TIMEOUT, claude::list_models(name, provider)).await;
    }
    read_models(name, provider, ask_models(provider).await?).await
}

/// The answer of a server to the question which models it has. It can come from another address after a redirect.
pub async fn ask_models(provider: &Provider) -> Result<Response> {
    let sent = open(provider, Method::GET, "/models")?.timeout(LIST_TIMEOUT).send();
    sent.await.map_err(|error| anyhow!(describe(&error)))
}

/// The models in the answer of `ask_models`.
pub async fn read_models(name: &str, provider: &Provider, response: Response) -> Result<Vec<Model>> {
    let (status, url) = (response.status(), response.url().clone());
    let text = response.text().await.map_err(|error| anyhow!(describe(&error)))?;
    if !status.is_success() {
        bail!("{url}: {}", error_text(Some(status.as_u16()), &text, 300));
    }

    let list: Value = serde_json::from_str(&text).ok().with_context(|| format!("{url}: The model list is not valid JSON."))?;
    let models =
        list.as_array().or_else(|| list["data"].as_array()).with_context(|| format!("{url}: The server returned no model list."))?;
    let window = |model: &Value| {
        ["max_model_len", "context_length", "context_window"]
            .iter()
            .find_map(|key| model[*key].as_u64())
            .or_else(|| model["meta"]["n_ctx"].as_u64())
    };
    let config = |model: &Value| {
        let mut config = ModelConfig::named(model["id"].as_str()?);
        config.context_window = window(model);
        Some(Model::new(name, provider, config))
    };
    // Some servers list a model twice.
    let mut listed = HashSet::new();
    Ok(models.iter().filter_map(config).filter(|model| listed.insert(model.config.id.clone())).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reasoning_is_counted_only_when_the_server_reports_it() {
        let count = |details: Value| parse_usage(&json!({ "completion_tokens": 11, "completion_tokens_details": details })).reasoning;
        assert_eq!(count(json!({ "reasoning_tokens": 7 })), Some(7));
        assert_eq!([count(Value::Null), count(json!({ "reasoning_tokens": null }))], [None, None]);
    }

    #[test]
    fn a_full_window_is_recognized_with_its_real_size() {
        let limit = |code, body: &str| match classify(Some(Status::Code(code)), body, None) {
            Attempt::Final(Failure::Overflow { limit, .. }) => limit,
            _ => panic!("{body}"),
        };
        for body in [
            // llama.cpp, two versions of vLLM and its text for images, three versions of LM Studio and its text for a long answer.
            "request (30000 tokens) exceeds the available context size (20000 tokens), try increasing it",
            "This model's maximum context length is 20,000 tokens. However, you requested 30000 tokens.",
            "You passed 30000 input tokens and requested 0 output tokens. However, the model's context length is only 20000 tokens",
            "The decoder prompt (length 30000) is longer than the maximum model length of 20000. Make sure that `max_model_len` is larger.",
            "Trying to keep the first 30000 tokens when context the overflows. \
             However, the model is loaded with context length of only 20000 tokens",
            "The number of tokens to keep from the initial prompt is greater than the context length (n_keep: 30000>= n_ctx: 20000).",
            "Cannot truncate prompt with n_keep (30000) >= n_ctx (20000)",
            "`inputs` tokens + `max_new_tokens` must be <= 20000. Given: 30000 `inputs` tokens and 16000 `max_new_tokens`",
            "Reached context length of 20000 tokens with model (arch: qwen3vlmoe) that does not currently support mid-generation",
        ] {
            assert_eq!(limit(400, body), Some(20000), "{body}");
        }
        assert_eq!(limit(500, "Context size has been exceeded."), None);
    }

    #[test]
    fn a_long_wait_is_named_instead_of_tried_again() {
        let classify = |body: &str, seconds| classify(Some(Status::Code(429)), body, Some(Duration::from_secs(seconds)));
        assert!(matches!(classify("Rate limit reached.", 30), Attempt::Again { .. }));
        for body in ["Rate limit reached.", "Daily quota exceeded."] {
            let Attempt::Final(failure) = classify(body, 7200) else { panic!("{body}") };
            assert_eq!(failure.message(), format!("HTTP 429: {body}\nThe server asks to wait 2h."));
        }
    }

    #[test]
    fn a_link_to_the_billing_page_does_not_mean_an_unpaid_account() {
        let classify = |body: &str, after| classify(Some(Status::Code(429)), body, after);
        let is_temporary = |body: &str| matches!(classify(body, None), Attempt::Again { .. });
        assert!(is_temporary(
            "Rate limit reached. Please try again in 1.5s. Need more tokens? Upgrade today at https://console.groq.com/settings/billing"
        ));
        let quota = "You exceeded your current quota, please check your plan and billing details.";
        assert!(!is_temporary(quota));
        // Gemini says this for its limit per minute.
        let Attempt::Again { after, .. } = classify(&format!("{quota} Please retry in 3.5s."), None) else { panic!() };
        assert_eq!(after, Some(Duration::from_millis(3500)));
        assert!(matches!(classify(quota, after), Attempt::Again { .. }));
        assert_eq!([named_wait("try again in 637ms"), named_wait("try again in 6m0s")], [Some(Duration::from_millis(637)), None]);
        assert!(!is_temporary(r#"{"error":{"message":"Your account is not active","code":"billing_not_active"}}"#));
    }
}
