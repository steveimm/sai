use serde_json::{Value, json};

use crate::llm::Request;
use crate::tools::name_of;

/// Codex reserves mcp__ for its own servers. The same length keeps even the longest names valid.
fn alias(name: &str) -> String {
    match name.strip_prefix("mcp__") {
        Some(tool) => format!("sai__{tool}"),
        None => name.into(),
    }
}

pub fn original<'a>(name: &str, tools: &'a [Value]) -> Option<&'a str> {
    tools.iter().map(name_of).find(|tool| alias(tool) == name)
}

pub fn tools(request: &Request<'_>) -> Value {
    let tool = |definition: &Value| {
        let function = &definition["function"];
        json!({
            "type": "function", "name": alias(name_of(definition)), "description": function["description"],
            "inputSchema": function["parameters"]
        })
    };
    // A summary sends the tools too, so that the prompt stays the same. It has no worker for their results.
    request.tools.iter().map(tool).collect()
}

pub fn result(message: &Value) -> Value {
    let content = parts(&message["content"], true);
    json!({ "contentItems": content, "success": message["success"].as_bool().unwrap_or(true) })
}

fn parts(content: &Value, is_result: bool) -> Value {
    let (text, image, url) = if is_result { ("inputText", "inputImage", "imageUrl") } else { ("input_text", "input_image", "image_url") };
    let Some(parts) = content.as_array() else { return json!([{ "type": text, "text": content }]) };
    parts
        .iter()
        .map(|part| match part["type"].as_str() {
            Some("image_url") => json!({ "type": image, (url): part["image_url"]["url"] }),
            _ => json!({ "type": text, "text": part["text"] }),
        })
        .collect()
}

pub fn history(messages: &[Value]) -> Vec<Value> {
    let mut items = Vec::new();
    for message in messages {
        let content = &message["content"];
        match message["role"].as_str() {
            Some("tool") => {
                let output = if content.is_array() { parts(content, false) } else { content.clone() };
                items.push(json!({ "type": "function_call_output", "call_id": message["tool_call_id"], "output": output }));
            }
            Some("assistant") => {
                let calls = message["tool_calls"].as_array().into_iter().flatten();
                if let Some(text) = content.as_str().filter(|text| !text.is_empty()) {
                    items.push(json!({ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": text }] }));
                }
                for call in calls {
                    let function = &call["function"];
                    items.push(json!({
                        "type": "function_call", "call_id": call["id"],
                        "name": alias(name_of(call)), "arguments": function["arguments"]
                    }));
                }
            }
            _ => items.push(json!({ "type": "message", "role": "user", "content": parts(content, false) })),
        }
    }
    items
}
