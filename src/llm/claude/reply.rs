use std::collections::HashMap;

use serde_json::Value;

use super::convert::{PREFIX, names};
use crate::llm::message::{Assistant, Reasoning, Stop, ToolCall, Usage};
use crate::llm::{Attempt, Delta, Failure, classify};

/// The answer as far as it has arrived.
#[derive(Default)]
pub struct Reply {
    pub message: Assistant,
    pub session: String,
    /// The ID of the last part.
    pub last_part: String,
    /// sai's names of the tools by those of Claude Code.
    names: HashMap<String, String>,
    /// The call that each block of the current message belongs to.
    calls: HashMap<u64, usize>,
    /// Lengths of the text, the reasoning and the calls when the last message was complete.
    complete: (usize, usize, usize),
    is_complete: bool,
    usage: Usage,
    stop: String,
}

impl Reply {
    pub fn new(message: Assistant, tools: &[Value]) -> Reply {
        Reply { message, names: names(tools), ..Reply::default() }
    }

    /// Takes an event of Anthropic's API. Returns whether the model waits for results now.
    pub fn take(&mut self, event: &Value, on: &mut impl FnMut(Delta)) -> bool {
        match event["type"].as_str() {
            Some("message_start") => {
                self.forget_incomplete();
                self.usage = Usage::default();
                self.count(&event["message"]["usage"]);
            }
            Some("content_block_start") => self.start_block(event, on),
            Some("content_block_delta") => self.add(event, on),
            Some("message_delta") => {
                self.stop = event["delta"]["stop_reason"].as_str().unwrap_or_default().into();
                self.count(&event["usage"]);
            }
            Some("message_stop") => {
                if self.stop != "tool_use" {
                    // A call that was cut off is not made.
                    self.message.tool_calls.truncate(self.complete.2);
                }
                self.is_complete = true;
                self.complete = self.lengths();
                self.message.usage = Some(self.usage);
                on(Delta::Usage(self.usage));
                if self.stop == "tool_use" {
                    self.message.stop = Stop::Tools;
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    /// Whether Claude Code does nothing by itself now. It refuses calls that it does not understand, and goes on without sai.
    pub fn waits_for_results(&self) -> bool {
        self.message.tool_calls.iter().all(|call| self.names.values().any(|name| *name == call.name) && call.parsed().is_ok())
    }

    fn lengths(&self) -> (usize, usize, usize) {
        let reasoning = self.message.reasoning.as_ref().map_or(0, |reasoning| reasoning.text.len());
        (self.message.text.len(), reasoning, self.message.tool_calls.len())
    }

    /// Claude Code asks again when a response breaks off, and goes on after one that was too long.
    fn forget_incomplete(&mut self) {
        let (text, reasoning, calls) = self.complete;
        self.message.text.truncate(text);
        self.message.tool_calls.truncate(calls);
        if let Some(stored) = &mut self.message.reasoning {
            stored.text.truncate(reasoning);
        }
        self.calls.clear();
        self.is_complete = false;
    }

    /// A message can have several texts and thoughts, which are paragraphs of their own.
    fn start_block(&mut self, event: &Value, on: &mut impl FnMut(Delta)) {
        let block = &event["content_block"];
        match block["type"].as_str() {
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
        if result["is_error"] != true && self.is_complete && self.stop != "refusal" {
            self.message.stop = if self.stop == "max_tokens" { Stop::Length } else { Stop::End };
            return Ok(());
        }
        let status = result["api_error_status"].as_u64().and_then(|status| status.try_into().ok());
        let text = result["result"].as_str().filter(|text| !text.is_empty()).unwrap_or("Claude Code gave no answer.");
        if status == Some(401) || text.starts_with("Not logged in") {
            let message = format!("Claude Code is not signed in. Run `claude auth login` in a terminal.\n{text}");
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

    #[test]
    fn an_answer_is_read_from_its_events() {
        let tools = [json!({ "function": { "name": "mcp__demo__echo" } })];
        let mut reply = Reply::new(Assistant::default(), &tools);
        let mut seen = String::new();
        let mut take = |reply: &mut Reply, events: &[Value]| {
            let mut on = |delta: Delta| match delta {
                Delta::Text(text) => seen.push_str(text),
                Delta::Reasoning(text) => seen.push_str(&text.to_uppercase()),
                Delta::Tool { name, arguments, .. } => seen.push_str(&format!("<{name} {arguments}>")),
                Delta::Usage(usage) => seen.push_str(&format!("[{} {} {}]", usage.input, usage.cached, usage.output)),
                _ => {}
            };
            events.iter().any(|event| reply.take(event, &mut on))
        };
        let start = |index: u64, block: Value| json!({ "type": "content_block_start", "index": index, "content_block": block });
        let delta = |index: u64, delta: Value| json!({ "type": "content_block_delta", "index": index, "delta": delta });
        let stop = |reason: &str| json!({ "type": "message_delta", "delta": { "stop_reason": reason }, "usage": { "output_tokens": 7 } });
        let usage = json!({ "input_tokens": 1, "cache_creation_input_tokens": 2, "cache_read_input_tokens": 4 });
        let (begin, end) = (json!({ "type": "message_start", "message": { "usage": usage } }), json!({ "type": "message_stop" }));
        let echo = json!({ "type": "tool_use", "id": "t", "name": "mcp__sai__demo__echo" });

        // The first attempt breaks off, and the second one is too long, with a call that is cut off.
        let text = |text: &str| [start(0, json!({ "type": "text" })), delta(0, json!({ "type": "text_delta", "text": text }))];
        assert!(!take(&mut reply, &[std::slice::from_ref(&begin), &text("lost")].concat()));
        assert!(!take(
            &mut reply,
            &[std::slice::from_ref(&begin), &text("one"), &[start(1, echo.clone()), stop("max_tokens"), end.clone()]].concat()
        ));
        assert_eq!((reply.message.text.as_str(), reply.message.tool_calls.len()), ("one", 0));

        let thought = [start(0, json!({ "type": "thinking" })), delta(0, json!({ "type": "thinking_delta", "thinking": "hm" }))];
        let part = |json: &str| delta(1, json!({ "type": "input_json_delta", "partial_json": json }));
        let call = [start(1, echo), part("{\"a\":"), part("1}"), stop("tool_use"), end];
        assert!(take(&mut reply, &[&[begin], &thought[..], &call[..]].concat()));
        assert_eq!(seen, "lostone<mcp__demo__echo >[7 4 7]HM<mcp__demo__echo ><mcp__demo__echo {\"a\":><mcp__demo__echo {\"a\":1}>[7 4 7]");
        let message = &reply.message;
        assert_eq!(
            (message.stop, message.tool_calls[0].arguments.as_str(), message.usage.unwrap().total()),
            (Stop::Tools, "{\"a\":1}", 14)
        );
        assert!(reply.waits_for_results());
        reply.message.tool_calls[0].name = "unknown".into();
        assert!(!reply.waits_for_results());
    }
}
