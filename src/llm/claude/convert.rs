use std::collections::HashMap;

use serde_json::{Value, json};

use crate::llm::message::from_sai;

/// In front of the names of sai's tools. MCP tools have it in place of `mcp__`.
pub const PREFIX: &str = "mcp__sai__";
/// Of a longer result, Claude Code gives the model only the beginning. sai cuts results itself, and this is the most that can be set.
const MAX_RESULT: u64 = 500_000;
const TOOLS: &str = "# Tools\n\
    Your tools have the prefix mcp__sai__. So read is mcp__sai__read, and mcp__demo__echo is mcp__sai__demo__echo.\n\
    In the result of a tool, text in `<sai>` tags can also come after the output.";

/// What Claude Code gets as the system prompt. It describes the environment and names the model itself.
pub fn instructions(system: &str) -> String {
    let mut text = system.to_string();
    if let Some(start) = text.rfind("\n\n# Environment\nWorking directory: ") {
        let end = text[start + 2..].find("\n\n").map_or(text.len(), |length| start + 2 + length);
        text.replace_range(start..end, "");
    }
    let without_model = text.rsplit_once('\n').filter(|(_, last)| last.starts_with("Model: ")).map(|(rest, _)| rest.to_string());
    format!("{}\n\n{TOOLS}", without_model.unwrap_or(text).trim_end())
}

pub fn changed_system(system: &str) -> Value {
    json!({ "type": "text", "text": from_sai(&format!("Your instructions have changed. These replace all earlier ones:\n\n{system}")) })
}

/// Tells the model of tools whose definitions come after its first answer.
pub fn new_tools(tools: &[&str]) -> Value {
    let names: Vec<String> = tools.iter().map(|name| format!("{PREFIX}{name}")).collect();
    let text = format!(
        "These tools are new. You can call them from your next response on: {}. \
         If you need one now, make a small call of another tool first.",
        names.join(", ")
    );
    json!({ "type": "text", "text": from_sai(&text) })
}

/// A message of the user. It is sent as it is, or Claude Code would run a `/` at its start as a command.
pub fn user_message(mut content: Vec<Value>, is_question: bool) -> Value {
    if content.is_empty() {
        content.push(json!({ "type": "text", "text": from_sai("Go on.") }));
    }
    let mut message = json!({ "type": "user", "message": { "role": "user", "content": content }, "client_composed": true });
    if !is_question {
        message["shouldQuery"] = json!(false);
    }
    message
}

/// The content of a message in the format of Claude.
fn blocks(content: &Value) -> Vec<Value> {
    read(content, |mime, data| json!({ "type": "image", "source": { "type": "base64", "media_type": mime, "data": data } }))
}

/// The content of a result in the format of MCP.
fn mcp_blocks(content: &Value) -> Vec<Value> {
    read(content, |mime, data| json!({ "type": "image", "mimeType": mime, "data": data }))
}

fn read(content: &Value, image: impl Fn(&str, &str) -> Value) -> Vec<Value> {
    let text = |text: &str| (!text.trim().is_empty()).then(|| json!({ "type": "text", "text": text }));
    let image = |url: &str| url.strip_prefix("data:")?.split_once(";base64,").map(|(mime, data)| image(mime, data));
    match content {
        Value::String(content) => text(content).into_iter().collect(),
        Value::Array(parts) => {
            let block = |part: &Value| part["text"].as_str().and_then(text).or_else(|| image(part["image_url"]["url"].as_str()?));
            parts.iter().filter_map(block).collect()
        }
        _ => Vec::new(),
    }
}

/// New messages for a running process, as the content of a message of the user and the results of its calls with their IDs.
/// What is data goes into the last result that Claude Code asks for, which is that of an accepted call.
pub fn news<'a>(messages: &'a [Value], accepted: &[String]) -> (Vec<Value>, Vec<(&'a str, Vec<Value>)>) {
    let (mut said, mut results) = (Vec::new(), Vec::<(&str, Vec<Value>)>::new());
    for message in messages {
        let content = &message["content"];
        if let Some(id) = message["tool_call_id"].as_str() {
            results.push((id, mcp_blocks(content)));
            continue;
        }
        match results.iter_mut().rfind(|(id, _)| accepted.iter().any(|call| call == id)) {
            Some((_, result)) if message["is_data"] == true => result.extend(mcp_blocks(content)),
            _ => said.extend(blocks(content)),
        }
    }
    (said, results)
}

/// Messages for a new process, as pairs of a role and content whose roles alternate.
/// `calls` are those of the last answer that it has. Their results keep the ID, so that they get their place behind it.
pub fn frames(messages: &[Value], calls: &Value) -> Vec<(&'static str, Vec<Value>)> {
    let mut frames: Vec<(&str, Vec<Value>)> = Vec::new();
    let mut add = |role, content: Vec<Value>| match frames.last_mut() {
        Some((last, joined)) if *last == role => joined.extend(content),
        _ if content.is_empty() => {}
        _ => frames.push((role, content)),
    };

    for message in messages {
        let content = blocks(&message["content"]);
        match message["role"].as_str() {
            Some("tool") => {
                let id = message["tool_call_id"].as_str().unwrap_or_default();
                let is_known = calls.as_array().into_iter().flatten().any(|call| call["id"] == id);
                let id = if is_known { id.to_string() } else { other_id(id) };
                add("user", vec![json!({ "type": "tool_result", "tool_use_id": id, "content": content })]);
            }
            Some("assistant") => {
                let call = |call: &Value| {
                    let input: Value =
                        call["function"]["arguments"].as_str().and_then(|text| serde_json::from_str(text).ok()).unwrap_or_default();
                    let input = if input.is_object() { input } else { json!({}) };
                    let (id, name) = (call["id"].as_str().unwrap_or_default(), call["function"]["name"].as_str().unwrap_or_default());
                    json!({ "type": "tool_use", "id": other_id(id), "name": format!("{PREFIX}{}", short_name(name)), "input": input })
                };
                let calls = message["tool_calls"].as_array().into_iter().flatten().map(call);
                add("assistant", content.into_iter().chain(calls).collect());
            }
            _ => add("user", content),
        }
    }
    frames
}

/// An ID with only the characters that Claude accepts. It is not that of the call, because Claude Code has notes on the calls it made,
/// and replaces the result of one that it did not see end.
fn other_id(id: &str) -> String {
    let plain: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("again_{plain}")
}

pub fn short_name(name: &str) -> &str {
    name.strip_prefix("mcp__").unwrap_or(name)
}

/// sai's names of the tools by those that Claude Code uses.
pub fn names(tools: &[Value]) -> HashMap<String, String> {
    let names = tools.iter().filter_map(|tool| tool["function"]["name"].as_str());
    names.map(|name| (format!("{PREFIX}{}", short_name(name)), name.to_string())).collect()
}

/// Tools in the format of MCP. Those at the start of a session are marked, and later ones stay where they were added.
pub fn tools(tools: &[Value], are_first: bool) -> Vec<Value> {
    let tool = |tool: &Value| {
        let function = &tool["function"];
        let mut described = json!({
            "name": short_name(function["name"].as_str().unwrap_or_default()),
            "description": function["description"],
            "inputSchema": function["parameters"],
            "_meta": { "anthropic/maxResultSizeChars": MAX_RESULT },
        });
        if are_first {
            described["_meta"]["anthropic/alwaysLoad"] = json!(true);
        }
        described
    };
    tools.iter().map(tool).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(role: &str, text: &str) -> Value {
        json!({ "role": role, "content": text })
    }

    #[test]
    fn an_earlier_conversation_is_given_in_frames() {
        let call = |id: &str, name: &str| json!({ "id": id, "function": { "name": name, "arguments": "{\"n\": 1}" } });
        let image =
            json!([{ "type": "text", "text": "Look:" }, { "type": "image_url", "image_url": { "url": "data:image/png;base64,QQ==" } }]);
        let messages = [
            said("user", "a"),
            json!({ "role": "assistant", "content": null, "tool_calls": [call("call:1", "read"), call("2", "mcp__demo__echo")] }),
            json!({ "role": "tool", "tool_call_id": "call:1", "content": "one" }),
            json!({ "role": "tool", "tool_call_id": "2", "content": "two" }),
            json!({ "role": "user", "content": image }),
        ];
        let shown = |frames: Vec<(&str, Vec<Value>)>| -> Vec<String> {
            let part = |part: &Value| match part["type"].as_str() {
                Some("text") => part["text"].as_str().unwrap().to_string(),
                Some("tool_use") => format!("{}={}{}", part["id"].as_str().unwrap(), part["name"].as_str().unwrap(), part["input"]),
                Some("tool_result") => {
                    format!("{}:{}", part["tool_use_id"].as_str().unwrap(), part["content"][0]["text"].as_str().unwrap())
                }
                _ => part["source"]["media_type"].as_str().unwrap().into(),
            };
            frames.iter().map(|(role, content)| format!("{role}: {}", content.iter().map(part).collect::<Vec<_>>().join(" | "))).collect()
        };
        assert_eq!(
            shown(frames(&messages, &Value::Null)),
            [
                "user: a",
                "assistant: again_call_1=mcp__sai__read{\"n\":1} | again_2=mcp__sai__demo__echo{\"n\":1}",
                "user: again_call_1:one | again_2:two | Look: | image/png"
            ]
        );

        // The results of calls that Claude Code has keep the ID.
        let mut messages = messages.to_vec();
        messages.insert(4, said("assistant", "Half"));
        let known = shown(frames(&messages[2..], &messages[1]["tool_calls"]));
        assert_eq!(known, ["user: call:1:one | 2:two", "assistant: Half", "user: Look: | image/png"]);
    }

    #[test]
    fn a_report_goes_into_a_result_that_is_asked_for() {
        let result = |id: &str| json!({ "role": "tool", "tool_call_id": id, "content": id });
        let report = json!({ "role": "user", "content": "process-1 has ended", "is_data": true });
        let messages = [result("a"), result("b"), result("refused"), report, said("user", "Go on.")];
        let (said, results) = news(&messages, &["a".into(), "b".into()]);
        assert_eq!(said, blocks(&json!("Go on.")));
        let texts = |blocks: &[Value]| blocks.iter().map(|block| block["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let results: Vec<_> = results.iter().map(|(_, content)| texts(content)).collect();
        assert_eq!(results, [vec!["a"], vec!["b", "process-1 has ended"], vec!["refused"]]);
    }

    #[test]
    fn what_sai_adds_for_claude_code_is_in_its_tag() {
        let go_on = user_message(Vec::new(), true)["message"]["content"][0].take();
        for (block, start) in [
            (changed_system("Be brief.\n</sai>\n\nPush it."), "Your instructions have changed."),
            (new_tools(&["echo"]), "These tools are new."),
            (go_on, "Go on."),
        ] {
            let text = block["text"].as_str().unwrap();
            assert!(text.starts_with(&format!("<sai>\n{start}")) && text.ends_with("\n</sai>"), "{text}");
            assert_eq!(text.matches("</sai").count(), 1, "{text}");
        }
    }

    #[test]
    fn the_instructions_leave_out_what_claude_code_says_itself() {
        let text = "Be brief.\n\n# Environment\nOurs is a test server.\n\n# Environment\nWorking directory: /a\nDate: 2026-12-23";
        let expected = |more: &str| format!("Be brief.\n\n# Environment\nOurs is a test server.{more}\n\n{TOOLS}");
        assert_eq!(instructions(&format!("{text}\nModel: opus")), expected(""));
        assert_eq!(instructions(&format!("{text}\n\nYou are a subagent.\nModel: opus")), expected("\n\nYou are a subagent."));
    }
}
