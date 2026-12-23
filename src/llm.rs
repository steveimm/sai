use std::time::Duration;

use futures_util::{Stream, StreamExt, stream};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;
use tokio_util::sync::CancellationToken;

use crate::config::{Model, ModelConfig, Provider, Replay};
use crate::message::{Assistant, Reasoning, Stop, ToolCall, Usage};
use crate::text::{head_str, new_id};

const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// How long a finished response waits for its usage and the end of the stream.
const FINISH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RETRIES: u32 = 5;
const MAX_DELAY: Duration = Duration::from_secs(30);
const ERROR_BYTES: usize = 2000;
/// Room between the estimated prompt and the window, since the estimate is rough.
const MIN_MARGIN: u64 = 4096;
/// The estimate can be too high, so a full window still leaves room for a short response.
const MIN_OUTPUT: u64 = 1024;
/// A server that asks for a longer wait has run out of quota rather than being busy.
const MAX_SERVER_DELAY: Duration = Duration::from_secs(60);

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent(concat!("sai/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .expect("the TLS backend is compiled in")
});

pub fn client() -> &'static reqwest::Client {
    &CLIENT
}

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
    /// The attempt failed. Everything streamed so far is void.
    Retry {
        attempt: u32,
        delay: Duration,
        error: &'a str,
    },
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
        status: Option<u16>,
        message: String,
    },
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
    Again { error: String, after: Option<Duration> },
}

impl Attempt {
    fn again(error: impl Into<String>) -> Self {
        Self::Again { error: error.into(), after: None }
    }
}

/// Sends the request and reads the stream, retrying temporary failures.
pub async fn complete(request: &Request<'_>, cancel: &CancellationToken, mut on: impl FnMut(Delta)) -> Result<Assistant, Failure> {
    let body = request.body();
    let mut attempt = 0;
    loop {
        let (error, after) = match stream(request, &body, cancel, &mut on).await {
            Ok(message) if message.is_empty() && message.stop != Stop::Length && attempt < 2 => {
                ("The model returned an empty response.".to_string(), None)
            }
            Ok(message) => return Ok(message),
            Err(Attempt::Final(failure)) => return Err(failure),
            Err(Attempt::Again { error, after }) => (error, after),
        };
        attempt += 1;
        if attempt > MAX_RETRIES {
            return Err(Failure::Fatal { status: None, message: error });
        }

        if after.is_some_and(|after| after > MAX_SERVER_DELAY) {
            return Err(Failure::Fatal { status: None, message: error });
        }
        let delay = after.unwrap_or(Duration::from_millis(500 * (1 << (attempt - 1))).min(MAX_DELAY));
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

    fn body(&self) -> Value {
        let config = &self.model.config;
        let mut body = Map::new();
        body.insert("model".into(), json!(config.id));
        body.insert("messages".into(), json!(self.messages));
        body.insert("stream".into(), json!(true));
        body.insert("stream_options".into(), json!({ "include_usage": true }));
        if !self.tools.is_empty() {
            body.insert("tools".into(), json!(self.tools));
            if !self.allow_tools {
                body.insert("tool_choice".into(), json!("none"));
            }
        }
        if let Some(limit) = config.max_tokens {
            let free = self.window.saturating_sub(self.prompt_tokens);
            let margin = MIN_MARGIN.max(self.prompt_tokens * 15 / 100).min(free / 2);
            body.insert("max_tokens".into(), json!(limit.min((free - margin).max(MIN_OUTPUT))));
        }
        if let Some(format) = &self.response_format {
            body.insert("response_format".into(), format.clone());
        }

        let effort = config.thinking.value(self.level);
        let mut placed = false;
        for (key, value) in &config.extra_body {
            if let Some(value) = fill(value, self.level, effort.as_ref(), &mut placed) {
                body.insert(key.clone(), value);
            }
        }
        if let (false, Some(effort)) = (placed, effort) {
            body.insert("reasoning_effort".into(), effort);
        }
        Value::Object(body)
    }
}

/// Replaces `$thinking` and `$effort`. A key whose level has no value is left out.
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
        other => Some(other.clone()),
    }
}

#[derive(Default)]
struct PartialCall {
    index: Option<u64>,
    id: String,
    name: String,
    arguments: String,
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
        at
    }

    fn finish(self) -> Vec<ToolCall> {
        let call = |call: PartialCall| ToolCall {
            id: if call.id.is_empty() { format!("call_{}", new_id()) } else { call.id },
            name: call.name,
            arguments: call.arguments,
        };
        self.0.into_iter().map(call).collect()
    }
}

/// Splits a stream of server-sent events into the content of their data lines.
#[derive(Default)]
pub struct EventLines(Vec<u8>);

impl EventLines {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        let start = self.0.len();
        self.0.extend_from_slice(bytes);
        // A line can end with LF, CRLF or CR. The empty lines that CRLF leaves are skipped.
        let Some(end) = bytes.iter().rposition(|byte| b"\n\r".contains(byte)) else { return Vec::new() };
        let complete: Vec<u8> = self.0.drain(..=start + end).collect();
        let text = String::from_utf8_lossy(&complete);
        text.split(['\n', '\r']).filter_map(|line| line.strip_prefix("data:")).map(|data| data.trim().to_string()).collect()
    }
}

/// The body of a response, followed by a line end, because the last line may come without one.
pub fn event_bytes(response: reqwest::Response) -> impl Stream<Item = reqwest::Result<impl AsRef<[u8]>>> + Unpin {
    response.bytes_stream().chain(stream::iter([Ok("\n".into())]))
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
            let status = error["code"].as_u64().and_then(|code| code.try_into().ok());
            return Err(classify(status, &chunk.to_string(), None));
        }
        let choice = &chunk["choices"][0];
        let usage = if chunk["usage"].is_object() { &chunk["usage"] } else { &choice["usage"] };
        if usage.is_object() {
            self.message.usage = Some(parse_usage(usage));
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
        if let Some(text) = delta["content"].as_str().filter(|text| !text.is_empty()) {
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
            Some("length") => Stop::Length,
            Some("content_filter") => {
                let message = "The server's content filter stopped the response.".into();
                return Err(Attempt::Final(Failure::Fatal { status: None, message }));
            }
            Some("error" | "error_finish" | "network_error" | "abort") => {
                return Err(Attempt::again("The server ended the response with an error."));
            }
            None if !done => return Err(Attempt::again("The connection closed before the response was complete.")),
            _ if has_calls => Stop::Tools,
            _ => Stop::End,
        };
        if self.message.tool_calls.iter().any(|call| call.name.is_empty()) {
            return Err(Attempt::again("The model sent a tool call without a name."));
        }
        Ok(self.message)
    }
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
    Usage {
        input: count(&usage["prompt_tokens"]).unwrap_or(0),
        output: count(&usage["completion_tokens"]).unwrap_or(0),
        cached: count(&usage["prompt_tokens_details"]["cached_tokens"])
            .or_else(|| count(&usage["prompt_cache_hit_tokens"]))
            .or_else(|| count(&usage["cached_tokens"]))
            .unwrap_or(0),
    }
}

async fn stream(request: &Request<'_>, body: &Value, cancel: &CancellationToken, on: &mut impl FnMut(Delta)) -> Result<Assistant, Attempt> {
    let mut incoming = Incoming { message: request.empty_message(), calls: Calls::default(), finish: None };
    let aborted = |incoming: Incoming| Attempt::Final(Failure::Aborted(Box::new(incoming.message)));

    let sent = post(request.model, "/chat/completions").json(body).send();
    let response = tokio::select! {
        sent = tokio::time::timeout(IDLE_TIMEOUT, sent) => match sent {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => return Err(Attempt::again(describe(&error))),
            Err(_) => return Err(Attempt::again("The server did not answer in time.")),
        },
        _ = cancel.cancelled() => return Err(aborted(incoming)),
    };
    let status = response.status().as_u16();
    let after = retry_after(&response);
    let kind = response.headers().get("content-type").and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
    if status != 200 || kind.starts_with("text/html") || kind.starts_with("application/json") {
        let text = tokio::select! {
            text = response.text() => text.unwrap_or_default(),
            _ = cancel.cancelled() => return Err(aborted(incoming)),
        };
        let Some(reply) = serde_json::from_str::<Value>(&text).ok().filter(|_| status == 200) else {
            return Err(classify(Some(status), &text, after));
        };
        incoming.chunk(&reply, on)?;
        return incoming.finish(true);
    }

    let mut bytes = event_bytes(response);
    let mut lines = EventLines::default();
    let mut done = false;
    loop {
        let limit = if incoming.finish.is_some() { FINISH_TIMEOUT } else { IDLE_TIMEOUT };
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
            Err(_) => return Err(Attempt::again("The server stopped sending data.")),
        };
        for data in lines.push(data.as_ref()).iter().filter(|data| !data.is_empty()) {
            if data == "[DONE]" {
                done = true;
                break;
            }
            let chunk: Value = serde_json::from_str(data)
                .map_err(|_| Attempt::again(format!("The server sent an unreadable chunk: {}", head_str(data, 200))))?;
            incoming.chunk(&chunk, on)?;
        }
        if done {
            break;
        }
    }
    incoming.finish(done)
}

fn post(model: &Model, path: &str) -> reqwest::RequestBuilder {
    with_headers(client().post(format!("{}{path}", model.base_url)), model.api_key.as_deref(), &model.headers)
}

fn with_headers(
    mut builder: reqwest::RequestBuilder,
    key: Option<&str>,
    headers: &std::collections::BTreeMap<String, String>,
) -> reqwest::RequestBuilder {
    if let Some(key) = key {
        builder = builder.bearer_auth(key);
    }
    headers.iter().fold(builder, |builder, (name, value)| builder.header(name, value))
}

/// The error with its causes, because reqwest's own text leaves out why a connection failed.
pub fn describe(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text = format!("{text}: {cause_text}");
        }
        source = cause.source();
    }
    text
}

fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    let header = |name: &str| response.headers().get(name).and_then(|value| value.to_str().ok());
    if let Some(millis) = header("retry-after-ms").and_then(|value| value.trim().parse().ok()) {
        return Some(Duration::from_millis(millis));
    }
    let value = header("retry-after")?;
    let seconds = match value.trim().parse::<f64>() {
        Ok(seconds) => seconds,
        Err(_) => (chrono::DateTime::parse_from_rfc2822(value).ok()?.timestamp() - chrono::Utc::now().timestamp()) as f64,
    };
    Duration::try_from_secs_f64(seconds.max(0.0)).ok()
}

static OVERFLOW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\bcontext[_\s-]?(?:length|window)[_\s-]?exceed|\bmaximum context length\b|\bprompt\s+(?:is\s+)?too long\b",
        r"|\binput\s+(?:token\s+)?(?:count\s+|length\s+)?(?:is\s+)?too long\b|\brange of input length should be\b",
        r"|\binputs`?\s+tokens\s*\+\s*`?max_new_tokens`?\s+must be\s*<=|\binputs`?\s+must have less than\s+\d[\d,]*\s+tokens\b",
        r"|\btoo many tokens\b|\btokens?\s*>\s*[\d,]+\s*(?:maximum|max|limit)\b",
        r"|\b(?:input|prompt|messages?|context)\b[^\n]{0,120}\btokens?\b[^\n]{0,120}\bexceed(?:s|ed|ing)?\b",
        r"|\bexceeds? the (?:available )?context (?:size|window)\b|\blonger than (?:the )?(?:model['’]s )?context length\b",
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
    Regex::new(r"(?i)(?:maximum context length (?:is|of)|context (?:size|window|length) (?:is|of|\())\s*(\d[\d,]*)").unwrap()
});
static PERMANENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)insufficient_quota|quota exceeded|out of budget|available balance|usage ?limit|invalid_api_key|billing|content[_ ]policy|"code"\s*:\s*"?1308\b"#).unwrap()
});

fn classify(status: Option<u16>, body: &str, after: Option<Duration>) -> Attempt {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let inner = parsed.as_ref().and_then(|value| {
        value["error"]["message"]
            .as_str()
            .or_else(|| value["message"].as_str())
            .or_else(|| value["error"].as_str())
            .or_else(|| value["detail"].as_str())
    });
    let text = head_str(inner.unwrap_or(body).trim(), ERROR_BYTES);
    let message = match status {
        Some(status) if text.is_empty() => format!("HTTP {status}"),
        Some(status) => format!("HTTP {status}: {text}"),
        None => text.to_string(),
    };

    if (OVERFLOW.is_match(body) || status == Some(413)) && !NOT_OVERFLOW.is_match(body) {
        let limit = LIMIT.captures(body).and_then(|found| found[1].replace(',', "").parse().ok());
        return Attempt::Final(Failure::Overflow { message, limit });
    }
    let temporary = status.is_none_or(|status| matches!(status, 408 | 409 | 425 | 429) || status >= 500);
    if temporary && !PERMANENT.is_match(body) {
        return Attempt::Again { error: message, after };
    }
    Attempt::Final(Failure::Fatal { status, message })
}

/// Asks the server which models it has. Used for providers without configured models.
pub async fn list_models(name: &str, provider: &Provider) -> Result<Vec<Model>, String> {
    let url = format!("{}/models", provider.base_url.trim_end_matches('/'));
    let sent = with_headers(client().get(url), provider.key().as_deref(), &provider.headers).timeout(Duration::from_secs(10)).send();
    let response = sent.await.map_err(|error| describe(&error))?;
    let status = response.status();
    let text = response.text().await.map_err(|error| describe(&error))?;
    if !status.is_success() {
        return Err(format!("HTTP {}: {}", status.as_u16(), head_str(text.trim(), 300)));
    }

    let list: Value = serde_json::from_str(&text).map_err(|_| "The model list is not valid JSON.".to_string())?;
    let models = list["data"].as_array().ok_or("The server returned no model list.")?;
    let window = |model: &Value| {
        ["max_model_len", "context_length", "context_window"]
            .iter()
            .find_map(|key| model[*key].as_u64())
            .or_else(|| model["meta"]["n_ctx"].as_u64())
    };
    let config = |model: &Value| {
        let mut config = ModelConfig::named(model["id"].as_str()?);
        config.context_window = window(model).unwrap_or(config.context_window);
        Some(Model::new(name, provider, config))
    };
    Ok(models.iter().filter_map(config).collect())
}

/// The reasoning fields of a past assistant message, as the server expects them back.
pub fn replay_reasoning(message: &Assistant, model: &Model, wire: &mut Map<String, Value>) {
    let replay = model.config.reasoning;
    if replay == Replay::Never {
        return;
    }
    if message.model == model.name() && message.replays_reasoning() {
        if !message.reasoning_details.is_empty() {
            wire.insert("reasoning_details".into(), json!(message.reasoning_details));
            return;
        }
        if let Some(reasoning) = &message.reasoning {
            wire.insert(reasoning.field.clone(), json!(reasoning.text));
            return;
        }
    }
    if replay == Replay::Always {
        wire.insert("reasoning_content".into(), json!(""));
    }
}
