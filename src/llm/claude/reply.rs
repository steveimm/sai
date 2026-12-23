use std::collections::HashMap;
use std::time::Duration;

use serde_json::Value;

use super::convert::{PREFIX, names, short_name};
use super::process::NOT_SIGNED_IN;
use crate::llm::message::{Assistant, Reasoning, Stop, ToolCall, Usage};
use crate::llm::{Attempt, Delta, Failure, classify};

const DROPPED: &str = "Claude did not accept its earlier reasoning in this conversation, so the model does not see it.";

/// The answer as far as it has arrived.
#[derive(Default)]
pub struct Reply {
    pub message: Assistant,
    pub session: String,
    /// The ID of the last part.
    pub last_part: String,
    /// How many earlier thoughts the server did not accept.
    pub dropped: usize,
    /// sai's names of the tools by those of Claude Code.
    names: HashMap<String, String>,
    /// The call that each block of the current message belongs to.
    calls: HashMap<u64, usize>,
    /// Lengths of the text, the reasoning and the calls that Claude Code has confirmed. It asks for everything else again.
    confirmed: (usize, usize, usize),
    /// How many calls there were before the current message.
    earlier_calls: usize,
    usage: Usage,
    /// Of all messages. Claude Code goes on by itself after one that was too long.
    total: Usage,
    stop: String,
    /// Whether the message goes on in the middle of the one before.
    goes_on: bool,
}

impl Reply {
    pub fn new(message: Assistant, tools: &[Value]) -> Reply {
        Reply { message, names: names(tools), ..Reply::default() }
    }

    /// Takes an event of Anthropic's API. Returns whether the model waits for results now.
    pub fn take(&mut self, event: &Value, on: &mut impl FnMut(Delta)) -> bool {
        match event["type"].as_str() {
            Some("message_start") => {
                self.forget_unconfirmed(on);
                self.earlier_calls = self.message.tool_calls.len();
                self.calls.clear();
                self.goes_on = self.stop == "max_tokens";
                self.stop.clear();
                self.usage = Usage::default();
                self.count(&event["message"]["usage"]);

                let changes = event["message"]["input_transformations"].as_array();
                let dropped = changes.into_iter().flatten().filter(|change| change["type"] == "thinking_dropped").count();
                if dropped > self.dropped {
                    on(Delta::Notice(DROPPED));
                }
                self.dropped = dropped;
            }
            Some("content_block_start") => self.start_block(event, on),
            Some("content_block_delta") => self.add(event, on),
            Some("message_delta") => {
                self.stop = event["delta"]["stop_reason"].as_str().unwrap_or_default().into();
                self.count(&event["usage"]);
            }
            // Without a reason, the connection broke.
            Some("message_stop") if !self.stop.is_empty() => {
                if self.stop != "tool_use" {
                    // A call that was cut off is not made.
                    self.message.tool_calls.truncate(self.earlier_calls);
                    self.confirmed.2 = self.earlier_calls;
                }
                self.message.usage = Some(self.usage);
                self.total.input += self.usage.input;
                self.total.cached += self.usage.cached;
                self.total.output += self.usage.output;
                on(Delta::Usage(self.total));
                if self.stop == "tool_use" {
                    self.message.stop = Stop::Tools;
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    /// Whether Claude Code, which has these tools, does nothing by itself now.
    /// It refuses calls that it does not understand, and goes on without sai.
    pub fn waits_for_results(&self, tools: &[Value]) -> bool {
        let is_known = |call: &ToolCall| tools.iter().any(|tool| tool["name"] == short_name(&call.name));
        self.message.tool_calls.iter().all(|call| is_known(call) && call.parsed().is_ok())
    }

    /// Takes the event for a finished part of the answer, which Claude Code keeps also when the rest breaks off.
    pub fn confirm(&mut self, event: &Value) {
        self.session = event["session_id"].as_str().unwrap_or_default().into();
        self.last_part = event["uuid"].as_str().unwrap_or_default().into();
        self.confirmed = self.lengths();
    }

    fn lengths(&self) -> (usize, usize, usize) {
        let reasoning = self.message.reasoning.as_ref().map_or(0, |reasoning| reasoning.text.len());
        (self.message.text.len(), reasoning, self.message.tool_calls.len())
    }

    /// Reports that Claude Code asks again, and repeats what stays of the answer.
    pub fn retry(&self, attempt: u32, delay: Duration, error: &str, on: &mut impl FnMut(Delta)) {
        on(Delta::Retry { attempt, delay, error: &format!("Claude Code: {error}") });
        let (text, reasoning, calls) = self.confirmed;
        if let Some(message) = self.message.reasoning.as_ref().filter(|_| reasoning > 0) {
            on(Delta::Reasoning(&message.text[..reasoning]));
        }
        if text > 0 {
            on(Delta::Text(&self.message.text[..text]));
        }
        for (index, call) in self.message.tool_calls[..calls].iter().enumerate() {
            on(Delta::Tool { index, name: &call.name, arguments: &call.arguments });
        }
    }

    fn forget_unconfirmed(&mut self, on: &mut impl FnMut(Delta)) {
        if self.lengths() == self.confirmed {
            return;
        }
        self.retry(1, Duration::ZERO, "the connection broke", on);
        let (text, reasoning, calls) = self.confirmed;
        self.message.text.truncate(text);
        self.message.tool_calls.truncate(calls);
        if let Some(stored) = &mut self.message.reasoning {
            stored.text.truncate(reasoning);
        }
    }

    /// A message can have several texts and thoughts, which are paragraphs of their own.
    fn start_block(&mut self, event: &Value, on: &mut impl FnMut(Delta)) {
        let block = &event["content_block"];
        match block["type"].as_str() {
            Some("text") if std::mem::take(&mut self.goes_on) => {}
            Some("text") if !self.message.text.is_empty() => {
                self.message.text.push_str("\n\n");
                on(Delta::Text("\n\n"));
            }
            Some("thinking") => match &mut self.message.reasoning {
                Some(reasoning) if !reasoning.text.is_empty() => {
                    reasoning.text.push_str("\n\n");
                    on(Delta::Reasoning("\n\n"));
                }
                Some(_) => {}
                None => self.message.reasoning = Some(Reasoning { field: "thinking".into(), text: String::new() }),
            },
            Some("tool_use") => {
                let name = block["name"].as_str().unwrap_or_default();
                let name = self.names.get(name).cloned().unwrap_or_else(|| name.strip_prefix(PREFIX).unwrap_or(name).into());
                let index = self.message.tool_calls.len();
                self.calls.insert(event["index"].as_u64().unwrap_or_default(), index);
                on(Delta::Tool { index, name: &name, arguments: "" });
                self.message.tool_calls.push(ToolCall {
                    id: block["id"].as_str().unwrap_or_default().into(),
                    name,
                    arguments: String::new(),
                });
            }
            _ => {}
        }
    }

    fn add(&mut self, event: &Value, on: &mut impl FnMut(Delta)) {
        let delta = &event["delta"];
        let text = |key: &str| delta[key].as_str().unwrap_or_default();
        match delta["type"].as_str() {
            Some("text_delta") => {
                self.message.text.push_str(text("text"));
                on(Delta::Text(text("text")));
            }
            Some("thinking_delta") => {
                if let Some(reasoning) = &mut self.message.reasoning {
                    reasoning.text.push_str(text("thinking"));
                    on(Delta::Reasoning(text("thinking")));
                }
            }
            Some("input_json_delta") => {
                let index = self.calls.get(&event["index"].as_u64().unwrap_or_default()).copied();
                if let Some((index, call)) = index.and_then(|index| Some((index, self.message.tool_calls.get_mut(index)?))) {
                    call.arguments.push_str(text("partial_json"));
                    on(Delta::Tool { index, name: &call.name, arguments: &call.arguments });
                }
            }
            _ => {}
        }
    }

    fn count(&mut self, usage: &Value) {
        let tokens = |key: &str| usage[key].as_u64();
        if let Some(new) = tokens("input_tokens") {
            self.usage.cached = tokens("cache_read_input_tokens").unwrap_or(0);
            self.usage.input = new + tokens("cache_creation_input_tokens").unwrap_or(0) + self.usage.cached;
        }
        self.usage.output = tokens("output_tokens").unwrap_or(self.usage.output);
    }

    /// Ends the answer with the outcome that Claude Code reports.
    pub fn end(&mut self, result: &Value) -> Result<(), Attempt> {
        // When every attempt to go on was too long as well, Claude Code reports an error.
        if self.stop == "max_tokens" && !self.message.text.is_empty() {
            self.message.stop = Stop::Length;
            return Ok(());
        }
        if result["is_error"] != true && !["", "refusal"].contains(&self.stop.as_str()) {
            self.message.stop = Stop::End;
            return Ok(());
        }
        let status = result["api_error_status"].as_u64().and_then(|status| status.try_into().ok());
        let text = result["result"].as_str().filter(|text| !text.is_empty()).unwrap_or("Claude Code gave no answer.");
        if status == Some(401) || text.starts_with("Not logged in") {
            let message = format!("{NOT_SIGNED_IN}\n{text}");
            return Err(Attempt::Final(Failure::Fatal { status, message }));
        }
        Err(match classify(status, text, None) {
            // Claude Code has tried often enough.
            Attempt::Again { error, .. } => Attempt::Final(Failure::Fatal { status, message: error }),
            attempt => attempt,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Reads events, and writes down what the interface gets.
    fn read(reply: &mut Reply, events: &[Value]) -> (bool, String) {
        let mut seen = String::new();
        let mut on = |delta: Delta| match delta {
            Delta::Text(text) => seen.push_str(text),
            Delta::Reasoning(text) => seen.push_str(&text.to_uppercase()),
            Delta::Tool { name, arguments, .. } => seen.push_str(&format!("<{name} {arguments}>")),
            Delta::Usage(usage) => seen.push_str(&format!("[{} {} {}]", usage.input, usage.cached, usage.output)),
            Delta::Notice(_) => seen.push('!'),
            Delta::Retry { .. } => seen.push('↻'),
        };
        let mut waits = false;
        for event in events {
            match event["type"].as_str() {
                Some("assistant") => reply.confirm(event),
                _ => waits = reply.take(event, &mut on),
            }
        }
        (waits, seen)
    }

    fn begin() -> Value {
        let usage = json!({ "input_tokens": 1, "cache_creation_input_tokens": 2, "cache_read_input_tokens": 4 });
        json!({ "type": "message_start", "message": { "usage": usage } })
    }

    fn end(reason: &str) -> [Value; 2] {
        let usage = json!({ "output_tokens": 7 });
        [json!({ "type": "message_delta", "delta": { "stop_reason": reason }, "usage": usage }), json!({ "type": "message_stop" })]
    }

    fn block(block: Value, deltas: &[Value]) -> Vec<Value> {
        let start = json!({ "type": "content_block_start", "index": 1, "content_block": block });
        let delta = |delta: &Value| json!({ "type": "content_block_delta", "index": 1, "delta": delta });
        std::iter::once(start).chain(deltas.iter().map(delta)).collect()
    }

    fn text(text: &str) -> Vec<Value> {
        block(json!({ "type": "text" }), &[json!({ "type": "text_delta", "text": text })])
    }

    fn echo(parts: &[&str]) -> Vec<Value> {
        let parts: Vec<Value> = parts.iter().map(|part| json!({ "type": "input_json_delta", "partial_json": part })).collect();
        block(json!({ "type": "tool_use", "id": "t", "name": "mcp__sai__demo__echo" }), &parts)
    }

    /// Claude Code has everything up to here.
    fn kept(id: &str) -> Vec<Value> {
        vec![json!({ "type": "assistant", "session_id": "s", "uuid": id })]
    }

    fn reply() -> Reply {
        Reply::new(Assistant::default(), &[json!({ "function": { "name": "mcp__demo__echo" } })])
    }

    #[test]
    fn an_answer_is_read_from_its_events() {
        let mut reply = reply();
        let mut begin = begin();
        begin["message"]["input_transformations"] = json!([{ "type": "thinking_dropped", "reason": "prefix_binding_mismatch" }]);
        let thought = block(json!({ "type": "thinking" }), &[json!({ "type": "thinking_delta", "thinking": "hm" })]);
        let call = echo(&["{\"a\":", "1}"]);
        let events = [vec![begin], thought, kept("a"), text("Look."), kept("b"), call, kept("c"), end("tool_use").to_vec()].concat();
        let seen = "!HMLook.<mcp__demo__echo ><mcp__demo__echo {\"a\":><mcp__demo__echo {\"a\":1}>[7 4 7]";
        assert_eq!(read(&mut reply, &events), (true, seen.into()));

        let message = &reply.message;
        let call = message.tool_calls[0].arguments.as_str();
        assert_eq!((message.stop, message.text.as_str(), call, reply.last_part.as_str()), (Stop::Tools, "Look.", "{\"a\":1}", "c"));
        assert!(reply.waits_for_results(&[json!({ "name": "demo__echo" })]));
        // As with a tool that is new to the session, before Claude Code hears of it.
        assert!(!reply.waits_for_results(&[json!({ "name": "read" })]));
    }

    #[test]
    fn what_breaks_off_is_asked_for_again() {
        let mut reply = reply();
        let broken = vec![json!({ "type": "message_stop" })];
        let first = [vec![begin()], text("One."), kept("a"), text("Tw"), broken].concat();
        let second = [vec![begin()], text("Two."), kept("b"), end("end_turn").to_vec()].concat();
        let (_, seen) = read(&mut reply, &[first, second].concat());
        assert_eq!((seen.as_str(), reply.message.text.as_str()), ("One.\n\nTw↻One.\n\nTwo.[7 4 7]", "One.\n\nTwo."));
        assert!(reply.end(&json!({})).is_ok() && reply.message.stop == Stop::End);
    }

    #[test]
    fn a_long_answer_goes_on_where_it_stopped() {
        let mut reply = reply();
        let cut = [vec![begin()], text("1, 2,"), kept("a"), echo(&["{"]), kept("b"), end("max_tokens").to_vec()].concat();
        let rest = [vec![begin()], text(" 3"), kept("c"), end("max_tokens").to_vec()].concat();
        read(&mut reply, &[cut, rest].concat());
        let message = &reply.message;
        assert_eq!((message.text.as_str(), message.tool_calls.len(), message.usage.unwrap().input), ("1, 2, 3", 0, 7));
        assert_eq!(reply.total.input, 14);

        // Claude Code gives up at some point.
        assert!(reply.end(&json!({ "is_error": true, "result": "Too long" })).is_ok());
        assert_eq!(reply.message.stop, Stop::Length);
    }
}
