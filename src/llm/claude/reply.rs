use std::collections::HashMap;
use std::time::Duration;

use serde_json::Value;

use super::convert::{PREFIX, names, short_name};
use super::process::NOT_SIGNED_IN;
use crate::llm::message::{Assistant, Reasoning, Stop, ToolCall, Usage};
use crate::llm::{Attempt, Delta, Failure, Status, classify};

/// How its errors about the login end. sai has no such command.
const LOGIN: &str = " · Please run /login";
const DROPPED: &str = "Claude did not accept its earlier reasoning in this conversation, so the model does not see it.";

/// The answer as far as it has arrived.
#[derive(Default)]
pub struct Reply {
    pub message: Assistant,
    pub session: String,
    /// The ID of the last part that Claude Code keeps.
    pub last_part: String,
    /// How many earlier thoughts the server did not accept.
    pub dropped: usize,
    /// Of all messages. Claude Code goes on by itself after one that was too long.
    pub total: Usage,
    /// sai's names of the tools by those of Claude Code.
    names: HashMap<String, String>,
    /// The call that each block of the current message belongs to.
    calls: HashMap<u64, usize>,
    /// The name of each call as the model wrote it.
    written: Vec<String>,
    /// The IDs of calls whose arguments Claude Code cannot read.
    unread: Vec<String>,
    /// Lengths of the text, the reasoning and the calls that Claude Code keeps. It asks for everything else again.
    kept: (usize, usize, usize),
    /// Lengths of the answer before the current response began.
    start: (usize, usize, usize),
    /// The last part that Claude Code kept before the current response began.
    start_part: String,
    usage: Usage,
    /// What the answer had used before the current response began.
    earlier: Option<Usage>,
    stop: String,
    /// Whether the next text goes on in the middle of the last one.
    goes_on: bool,
    /// Whether the last part that has begun is a text.
    ends_in_text: bool,
    /// Whether Claude Code has asked again itself.
    has_retried: bool,
}

impl Reply {
    pub fn new(message: Assistant, tools: &[Value]) -> Reply {
        Reply { message, names: names(tools), ..Reply::default() }
    }

    /// Takes an event of Anthropic's API. Returns whether the answer is complete, because its calls come next.
    pub fn take(&mut self, event: &Value, on: &mut impl FnMut(Delta)) -> bool {
        match event["type"].as_str() {
            Some("message_start") => {
                if self.lengths() != self.kept {
                    self.retry(1, Duration::ZERO, "the connection broke", on);
                }
                self.start = self.lengths();
                self.start_part = self.last_part.clone();
                self.calls.clear();
                self.goes_on = self.stop == "max_tokens" && (self.goes_on || self.ends_in_text);
                self.stop.clear();
                self.earlier = self.message.usage.or(self.earlier);
                self.usage = Usage::default();
                self.count(&event["message"]["usage"]);

                let changes = event["message"]["input_transformations"].as_array();
                let dropped = changes.into_iter().flatten().filter(|change| change["type"] == "thinking_dropped").count();
                if dropped > self.dropped {
                    on(Delta::Warning(DROPPED));
                }
                self.dropped = dropped;
            }
            Some("content_block_start") => self.start_block(event, on),
            Some("content_block_delta") => self.add(event, on),
            Some("message_delta") => {
                self.stop = event["delta"]["stop_reason"].as_str().unwrap_or_default().into();
                self.count(&event["usage"]);
            }
            Some("message_stop") => {
                // Without a reason, the connection broke.
                if !self.stop.is_empty() {
                    self.message.usage = Some(self.usage.after(self.earlier));
                    self.total += self.usage;
                    on(Delta::Usage(self.total));
                }
                if self.stop == "refusal" {
                    self.retract(on);
                    return false;
                }
                // Claude Code makes the calls that are complete, also when something has ended the message after them.
                if self.kept.2 > 0 {
                    self.cut();
                    let is_cut = self.stop == "max_tokens" && !self.unread.is_empty();
                    self.message.stop = if is_cut { Stop::Length } else { Stop::Tools };
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    /// Takes the event for a part that is complete. Claude Code keeps it, also when the rest breaks off.
    pub fn keep(&mut self, event: &Value) {
        for call in event["message"]["content"].as_array().into_iter().flatten().filter(|block| block["type"] == "tool_use") {
            if call["input"]["__unparsedToolInput"].is_object() {
                self.unread.push(call["id"].as_str().unwrap_or_default().into());
            }
        }
        self.session = event["session_id"].as_str().unwrap_or_default().into();
        self.last_part = event["uuid"].as_str().unwrap_or_default().into();
        self.kept = self.lengths();
    }

    /// Marks the calls that Claude Code, which has these tools, does not accept. It answers them itself, so nobody makes them.
    /// It knows a tool only by its full name.
    pub fn refuse(&mut self, tools: &[Value]) {
        let has = |name: &str| name.strip_prefix(PREFIX).is_some_and(|name| tools.iter().any(|tool| tool["name"] == name));
        for (call, written) in self.message.tool_calls.iter_mut().zip(&self.written) {
            let right = format!("{PREFIX}{}", short_name(&call.name));
            if !has(written) && has(&right) {
                call.refusal = Some(format!("Not run: Claude Code has no tool named {written}, only {right}."));
            } else if !has(written) {
                call.refusal = Some(format!("There is no tool named {}.", call.name));
            } else if self.unread.contains(&call.id) {
                let is_cut = self.message.stop == Stop::Length;
                let reason = if is_cut { "The response hit the output limit, so they are incomplete." } else { "They are not valid JSON." };
                call.refusal = Some(format!("The arguments cannot be read. {reason}"));
            }
        }
    }

    /// Whether a safety check has stopped the answer. When it has calls, only Claude Code knows if it makes them.
    pub fn is_blocked(&self) -> bool {
        self.stop == "refusal"
    }

    /// The IDs of the calls that Claude Code did not refuse.
    pub fn accepted(&self) -> Vec<String> {
        self.message.tool_calls.iter().filter(|call| call.refusal.is_none()).map(|call| call.id.clone()).collect()
    }

    /// Takes the result that Claude Code gives itself in place of all calls that it did not refuse before.
    pub fn refuse_all(&mut self, result: &Value) {
        let text = result["content"].as_str().or(result["content"][0]["text"].as_str());
        let text = text.unwrap_or("Claude Code did not make this call.");
        for call in &mut self.message.tool_calls {
            call.refusal.get_or_insert_with(|| text.into());
        }
    }

    pub fn add_cost(&mut self, dollars: f64, on: &mut impl FnMut(Delta)) {
        self.total.cost += dollars;
        on(Delta::Usage(self.total));
    }

    fn lengths(&self) -> (usize, usize, usize) {
        let reasoning = self.message.reasoning.as_ref().map_or(0, |reasoning| reasoning.text.len());
        (self.message.text.len(), reasoning, self.message.tool_calls.len())
    }

    /// Drops the response that Claude Code retracted, back to the answer before it began.
    pub fn retract(&mut self, on: &mut impl FnMut(Delta)) {
        self.has_retried = true;
        let start = self.start;
        let had_content = self.lengths() != start;
        self.message.text.truncate(start.0);
        if let Some(reasoning) = &mut self.message.reasoning {
            reasoning.text.truncate(start.1);
        }
        if self.message.reasoning.as_ref().is_some_and(|reasoning| reasoning.text.is_empty()) {
            self.message.reasoning = None;
        }
        self.message.tool_calls.truncate(start.2);
        self.written.truncate(start.2);
        let calls = &self.message.tool_calls;
        self.unread.retain(|id| calls.iter().any(|call| &call.id == id));
        self.calls.clear();
        self.kept = start;
        self.last_part = self.start_part.clone();
        self.stop.clear();
        self.goes_on = false;
        self.ends_in_text = false;
        self.message.stop = Stop::Aborted;
        self.message.usage = None;
        if had_content {
            on(Delta::Retract);
            if let Some(reasoning) = &self.message.reasoning
                && !reasoning.text.is_empty()
            {
                on(Delta::Reasoning(&reasoning.text));
            }
            if !self.message.text.is_empty() {
                on(Delta::Text(&self.message.text));
            }
        }
    }

    /// Reports that Claude Code asks again, and repeats what stays of the answer.
    pub fn retry(&mut self, attempt: u32, delay: Duration, error: &str, on: &mut impl FnMut(Delta)) {
        self.has_retried = true;
        self.cut();
        on(Delta::Retry { attempt, delay, error: &format!("Claude Code: {error}") });
        if let Some(reasoning) = &self.message.reasoning {
            on(Delta::Reasoning(&reasoning.text));
        }
        if !self.message.text.is_empty() {
            on(Delta::Text(&self.message.text));
        }
    }

    /// Leaves only what Claude Code keeps.
    fn cut(&mut self) {
        let (text, reasoning, calls) = self.kept;
        self.message.text.truncate(text);
        self.message.tool_calls.truncate(calls);
        self.written.truncate(calls);
        if let Some(stored) = &mut self.message.reasoning {
            stored.text.truncate(reasoning);
        }
    }

    /// A message can have several texts and thoughts, which are paragraphs of their own.
    fn start_block(&mut self, event: &Value, on: &mut impl FnMut(Delta)) {
        let block = &event["content_block"];
        self.ends_in_text = block["type"] == "text";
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
                self.written.push(name.into());
                let name = self.names.get(name).cloned().unwrap_or_else(|| name.strip_prefix(PREFIX).unwrap_or(name).into());
                let index = self.message.tool_calls.len();
                self.calls.insert(event["index"].as_u64().unwrap_or_default(), index);
                on(Delta::Tool { index, name: &name, arguments: "" });
                self.message.tool_calls.push(ToolCall {
                    id: block["id"].as_str().unwrap_or_default().into(),
                    name,
                    arguments: String::new(),
                    extra_content: None,
                    refusal: None,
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
            self.usage.written = tokens("cache_creation_input_tokens").unwrap_or(0);
            self.usage.input = new + self.usage.written + self.usage.cached;
        }
        self.usage.output = tokens("output_tokens").unwrap_or(self.usage.output);
        self.usage.reasoning = usage["output_tokens_details"]["thinking_tokens"].as_u64().or(self.usage.reasoning);
    }

    /// Ends the answer with the outcome that Claude Code reports.
    pub fn end(&mut self, result: &Value) -> Result<(), Attempt> {
        // When every attempt to go on was too long as well, Claude Code reports an error.
        if self.stop == "max_tokens" {
            self.message.stop = Stop::Length;
            return Ok(());
        }
        if result["is_error"] != true && !["", "refusal"].contains(&self.stop.as_str()) {
            self.message.stop = Stop::End;
            return Ok(());
        }
        let status = result["api_error_status"].as_u64().and_then(|status| status.try_into().ok()).map(Status::Code);
        let errors: Vec<&str> = result["errors"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let text = [result["result"].as_str().unwrap_or_default(), &errors.join("\n"), "Claude Code gave no answer."];
        let text = text.into_iter().find(|text| !text.is_empty()).unwrap_or_default();
        let reason = text.trim_end_matches(LOGIN);
        let is_known = reason.starts_with("Not logged in");
        if matches!(status, Some(Status::Code(401))) || is_known || reason != text {
            let message = if is_known { NOT_SIGNED_IN.into() } else { format!("{NOT_SIGNED_IN}\n{reason}") };
            return Err(Attempt::Final(Failure::Fatal { status, message }));
        }
        Err(match classify(status, text, None) {
            // Claude Code has tried often enough, or knows that it does not help. After a safety check, it has gone on once itself.
            Attempt::Again { error, .. } if self.has_retried || status.is_some() || self.is_blocked() => {
                Attempt::Final(Failure::Fatal { status, message: error })
            }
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
            Delta::Warning(_) => seen.push('!'),
            Delta::Retry { .. } => seen.push('↻'),
            Delta::Retract => seen.push('↺'),
            Delta::Window(_) | Delta::Limits(_) => {}
        };
        let mut waits = false;
        for event in events {
            match event["type"].as_str() {
                Some("assistant") => reply.keep(event),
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
        call("mcp__sai__demo__echo", parts)
    }

    fn call(name: &str, parts: &[&str]) -> Vec<Value> {
        let parts: Vec<Value> = parts.iter().map(|part| json!({ "type": "input_json_delta", "partial_json": part })).collect();
        block(json!({ "type": "tool_use", "id": "t", "name": name }), &parts)
    }

    /// Claude Code has everything up to here.
    fn kept(id: &str) -> Vec<Value> {
        vec![json!({ "type": "assistant", "session_id": "s", "uuid": id })]
    }

    /// The same for a call. Claude Code marks one that it cannot read.
    fn kept_call(id: &str, is_readable: bool) -> Vec<Value> {
        let input = if is_readable { json!({ "a": 1 }) } else { json!({ "__unparsedToolInput": { "raw": "{" } }) };
        let content = json!([{ "type": "tool_use", "id": "t", "input": input }]);
        vec![json!({ "type": "assistant", "session_id": "s", "uuid": id, "message": { "content": content } })]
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
        let events =
            [vec![begin], thought, kept("a"), text("Look."), kept("b"), call, kept_call("c", true), end("tool_use").to_vec()].concat();
        let seen = "!HMLook.<mcp__demo__echo ><mcp__demo__echo {\"a\":><mcp__demo__echo {\"a\":1}>[7 4 7]";
        assert_eq!(read(&mut reply, &events), (true, seen.into()));

        let message = &reply.message;
        let call = message.tool_calls[0].arguments.as_str();
        assert_eq!((message.stop, message.text.as_str(), call, reply.last_part.as_str()), (Stop::Tools, "Look.", "{\"a\":1}", "c"));

        reply.refuse(&[json!({ "name": "demo__echo" })]);
        assert_eq!(reply.message.tool_calls[0].refusal, None);
        // A tool that Claude Code does not have, such as one that is new to the session.
        reply.refuse(&[json!({ "name": "read" })]);
        assert_eq!(reply.message.tool_calls[0].refusal.as_deref(), Some("There is no tool named mcp__demo__echo."));
    }

    #[test]
    fn a_call_is_made_only_when_the_model_wrote_the_full_name_of_the_tool() {
        let mut reply = reply();
        // This one breaks off, so it is asked for again.
        let broken = [vec![begin()], call("demo__echo", &["{"]), vec![json!({ "type": "message_stop" })]].concat();
        let names = ["mcp__sai__demo__echo", "demo__echo", "mcp__demo__echo", "mcp__sai__mcp__demo__echo"];
        let calls = names.map(|name| [call(name, &["{}"]), kept_call(name, true)].concat()).concat();
        read(&mut reply, &[broken, vec![begin()], calls, end("tool_use").to_vec()].concat());

        reply.refuse(&[json!({ "name": "demo__echo" })]);
        let refusals: Vec<_> = reply.message.tool_calls.iter().map(|call| call.refusal.clone()).collect();
        let refused = |name| Some(format!("Not run: Claude Code has no tool named {name}, only mcp__sai__demo__echo."));
        assert_eq!(refusals, [None, refused(names[1]), refused(names[2]), refused(names[3])]);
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
        let cut = [vec![begin()], text("1, 2,"), kept("a"), end("max_tokens").to_vec()].concat();
        let rest = [vec![begin()], text(" 3"), kept("c"), end("max_tokens").to_vec()].concat();
        read(&mut reply, &[cut, rest].concat());
        let message = &reply.message;
        assert_eq!((message.text.as_str(), message.usage.unwrap().input), ("1, 2, 3", 7));
        assert_eq!(reply.total.input, 14);

        // Claude Code gives up at some point.
        assert!(reply.end(&json!({ "is_error": true, "result": "Too long" })).is_ok());
        assert_eq!(reply.message.stop, Stop::Length);
    }

    #[test]
    fn the_reasoning_is_counted_for_all_responses_of_an_answer_that_stay() {
        let response = |reason: &str, thinking: Option<u64>| {
            let mut end = end(reason);
            if let Some(count) = thinking {
                end[0]["usage"]["output_tokens_details"] = json!({ "thinking_tokens": count });
            }
            let thought = block(json!({ "type": "thinking" }), &[json!({ "type": "thinking_delta", "thinking": "hm" })]);
            [vec![begin()], thought, text("Yes."), kept("a"), end.to_vec()].concat()
        };
        let count = |responses: &[Vec<Value>]| {
            let mut reply = reply();
            read(&mut reply, &responses.concat());
            reply.message.usage.unwrap().reasoning
        };
        assert_eq!(count(&[response("end_turn", None)]), None);
        assert_eq!(count(&[response("end_turn", Some(5))]), Some(5));

        // The thought of a refused response is gone, and that of a cut one goes on.
        let (cut, refused) = (response("max_tokens", Some(5)), response("refusal", Some(40)));
        assert_eq!(count(&[cut.clone(), refused, response("end_turn", Some(2))]), Some(7));
        assert_eq!(count(&[cut, response("end_turn", None)]), Some(5));
    }

    #[test]
    fn a_text_after_a_cut_thought_goes_on_only_when_a_text_was_cut_before() {
        let cut = |parts: &[Vec<Value>]| [vec![begin()], parts.concat(), kept("a"), end("max_tokens").to_vec()].concat();
        let thought = || block(json!({ "type": "thinking" }), &[json!({ "type": "thinking_delta", "thinking": "hm" })]);

        let mut reply = reply();
        read(&mut reply, &[cut(&[text("One."), thought()]), cut(&[thought()]), cut(&[text("Two.")])].concat());
        assert_eq!(reply.message.text, "One.\n\nTwo.");
        let mut reply = self::reply();
        read(&mut reply, &[cut(&[text("1, 2,")]), cut(&[thought()]), cut(&[text(" 3")])].concat());
        assert_eq!(reply.message.text, "1, 2, 3");
    }

    #[test]
    fn complete_calls_are_made_whatever_ends_the_answer() {
        let tools = [json!({ "name": "demo__echo" })];
        let mut reply = reply();
        let broken = vec![json!({ "type": "message_stop" })];
        let events = [vec![begin()], text("Look."), kept("a"), echo(&["{}"]), kept_call("b", true), echo(&["{"]), broken].concat();
        assert!(read(&mut reply, &events).0);
        reply.refuse(&tools);
        let calls = &reply.message.tool_calls;
        assert_eq!((reply.message.stop, calls.len(), &calls[0].refusal, reply.last_part.as_str()), (Stop::Tools, 1, &None, "b"));

        // Claude Code has this one too, and refuses it.
        let mut reply = self::reply();
        let events = [vec![begin()], echo(&["{"]), kept_call("a", false), end("max_tokens").to_vec()].concat();
        assert!(read(&mut reply, &events).0);
        reply.refuse(&tools);
        let refusal = reply.message.tool_calls[0].refusal.as_deref().unwrap();
        assert!(reply.message.stop == Stop::Length && refusal.contains("output limit"), "{refusal}");
    }

    #[test]
    fn a_refused_response_is_retracted_from_the_message_and_the_live_output() {
        let mut reply = self::reply();
        let thought = block(json!({ "type": "thinking" }), &[json!({ "type": "thinking_delta", "thinking": "hm" })]);
        let refused = [vec![begin()], thought, text("Refusal 1."), kept("a"), end("refusal").to_vec()].concat();
        let (_, seen) = read(&mut reply, &refused);
        assert!(seen.starts_with("HMRefusal 1.") && seen.ends_with('↺'));
        assert_eq!((reply.message.text.as_str(), reply.last_part.as_str()), ("", ""));
        assert!(reply.message.reasoning.is_none());

        let mut reply = self::reply();
        let refused = [vec![begin()], text("No."), echo(&["{}"]), kept_call("b", true), end("refusal").to_vec()].concat();
        let (waits, seen) = read(&mut reply, &refused);
        assert!(!waits && seen.contains('↺') && reply.message.text.is_empty() && reply.message.tool_calls.is_empty());

        let fallback = [vec![begin()], text("Yes."), kept("c"), end("end_turn").to_vec()].concat();
        let (waits, _) = read(&mut reply, &fallback);
        assert!(!waits && reply.end(&json!({})).is_ok());
        assert_eq!(
            (reply.message.text.as_str(), reply.message.tool_calls.len(), reply.last_part.as_str(), reply.message.stop),
            ("Yes.", 0, "c", Stop::End)
        );
    }

    #[test]
    fn a_failure_is_tried_again_only_when_claude_code_has_not_done_that() {
        let is_final = |reply: &mut Reply, result: Value| match reply.end(&result) {
            Err(Attempt::Final(failure)) => Some(failure.message()),
            _ => None,
        };
        let broken = json!({ "is_error": true, "result": "API Error: Stream ended without receiving any events" });
        assert_eq!(is_final(&mut reply(), broken.clone()), None);
        let mut tried = reply();
        tried.retry(1, Duration::ZERO, "server error", &mut |_| {});
        assert!(is_final(&mut tried, broken).is_some());
        let limit = json!({ "is_error": true, "api_error_status": 429, "result": "You've hit your session limit" });
        assert!(is_final(&mut reply(), limit).unwrap().contains("session limit"));
        let login = |status: Value, text: &str| json!({ "is_error": true, "api_error_status": status, "result": text });
        assert_eq!(is_final(&mut reply(), login(json!(401), "Not logged in · Please run /login")).unwrap(), NOT_SIGNED_IN);
        let expired = is_final(&mut reply(), login(Value::Null, "Login expired · Please run /login")).unwrap();
        assert_eq!(expired, format!("{NOT_SIGNED_IN}\nLogin expired"));
        let turns = json!({ "is_error": true, "api_error_status": 400, "errors": ["Too many turns"] });
        assert!(is_final(&mut reply(), turns).unwrap().contains("Too many turns"));

        let mut blocked = reply();
        read(&mut blocked, &[vec![begin()], text("No"), kept("a"), end("refusal").to_vec()].concat());
        let refusal = json!({ "is_error": true, "result": "API Error: Sonnet 5 can't help with this." });
        assert!(is_final(&mut blocked, refusal).unwrap().contains("can't help"));
    }
}
