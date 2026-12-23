use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::mcp::MCP_SERVER;
use crate::sandbox::{Sandbox, text};

/// Talks like Claude Code and writes down what it gets.
const CLAUDE: &str = r#"#!/bin/sh
log="$HOME/claude-$(ls "$HOME" | grep -c '^claude-').log"
printf '%s key=%s%s limit=%s\n' "$*" "$ANTHROPIC_API_KEY" "$ANTHROPIC_BASE_URL" "$MCP_TOOL_TIMEOUT" > "$log"
case "$*" in *--resume*) [ -e "$HOME/gone" ] && { echo "No conversation found with session ID" >&2; exit 1; } ;; esac
while [ $# -gt 0 ]; do [ "$1" = --system-prompt-file ] && cat "$2" > "$HOME/system.md"; shift; done
say() { printf '%s\n' "$1"; }
count=0
# Each message costs a dollar.
total() { echo $(($(wc -l < "$HOME/spent" 2>/dev/null || echo 0))); }
message() {
  count=$((count + 1))
  echo >> "$HOME/spent"
  say '{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":5}}}}'
  say '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":'"$1"'}}'
  say '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":'"$2"'}}'
  say '{"type":"assistant","session_id":"session-'$$'","uuid":"answer-'$$-$count'"}'
  say '{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"'$3'"},"usage":{"output_tokens":3}}}'
  say '{"type":"stream_event","event":{"type":"message_stop"}}'
  [ $3 = tool_use ] || say '{"type":"result","total_cost_usd":'$(total)'}'
}
hear() { read -r line && say "$line" >> "$log"; }
# Claude Code answers a call of a tool that it does not have itself, and goes on.
refuse() {
  message '{"type":"tool_use","id":"call-'$$'","name":"mcp__sai__'$1'"}' '{"type":"input_json_delta","partial_json":"{}"}' tool_use
  error='<tool_use_error>Error: No such tool available: mcp__sai__'$1'</tool_use_error>'
  say '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"call-'$$'","content":"'"$error"'"}]}}'
  message '{"type":"text"}' '{"type":"text_delta","text":"Yes."}' end_turn
}
request() { say '{"type":"control_request","request_id":"'$1'","request":{"subtype":"mcp_message","message":{"id":7,"method":'"$2"'}}}'; }
while hear; do
  case "$line" in
    *'"subtype":"initialize"'*)
      id=${line#*'"request_id":"'}
      request list '"tools/list"'
      say '{"type":"control_response","response":{"request_id":"'${id%%'"'*}'","response":{"models":[{"value":"default"},{"value":"haiku"}]}}}' ;;
    *'"request_id":"list"'*) ;;
    *'"subtype":"get_usage"'*)
      say '{"type":"control_response","response":{"request_id":"usage","response":{"session":{"total_cost_usd":'$(total)'}}}}' ;;
    *tools/list_changed*) request list '"tools/list"' ;;
    *'"shouldQuery":false'*) say '{"type":"result"}' ;;
    *'Use a new tool'*)
      message '{"type":"tool_use","id":"call-'$$'","name":"mcp__sai__tool_search"}' '{"type":"input_json_delta","partial_json":"{\"query\":\"echo\"}"}' tool_use
      # sai adds it when the message begins, so it can be called at its end.
      hear; request list '"tools/list"'; hear
      request call '"tools/call","params":{"name":"tool_search","_meta":{"claudecode/toolUseId":"call-'$$'"}}' ;;
    *'Use a wrong tool'*) refuse gone ;;
    *'"mcp_response"'*) message '{"type":"text"}' '{"type":"text_delta","text":"It says walrus."}' end_turn ;;
    *'"type":"user"'*'Read a.txt'* | *'Read a.txt'*'"type":"user"'*)
      message '{"type":"tool_use","id":"call-'$$'","name":"mcp__sai__read"}' '{"type":"input_json_delta","partial_json":"{\"path\":\"a.txt\"}"}' tool_use
      request call '"tools/call","params":{"name":"read","arguments":{"path":"a.txt"},"_meta":{"claudecode/toolUseId":"call-'$$'"}}' ;;
    *'"type":"user"'*) message '{"type":"text"}' '{"type":"text_delta","text":"Yes."}' end_turn ;;
  esac
done
"#;

#[test]
fn claude_code_keeps_the_conversation_and_sai_runs_the_tools() {
    let sandbox = Sandbox::new("claude-code", |_, _| text("Not asked."));
    std::fs::create_dir_all(sandbox.path("bin")).unwrap();
    sandbox.write("bin/claude", CLAUDE);
    std::fs::set_permissions(sandbox.path("bin/claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
    sandbox.write("home/config.toml", "[providers.claude-code]\ntype = \"claude-code\"\n");
    sandbox.write("work/a.txt", "walrus");

    // What sai prints, its errors, and each start of Claude Code with the messages that it got.
    let run = |args: &[&str]| {
        let path = format!("{}:{}", sandbox.path("bin").display(), std::env::var("PATH").unwrap());
        let mut command = sandbox.command(args);
        command.env("PATH", path).env("ANTHROPIC_API_KEY", "other").env("ANTHROPIC_BASE_URL", "http://other").env("MCP_TOOL_TIMEOUT", "1");
        let output = command.output().unwrap();
        let logs = (0..).map(|number| sandbox.path(&format!("home/claude-{number}.log"))).take_while(|path| path.exists());
        let start = |path: PathBuf| {
            let text = std::fs::read_to_string(&path).unwrap();
            let (arguments, lines) = text.split_once('\n').unwrap();
            (arguments.to_string(), lines.lines().map(|line| serde_json::from_str(line).unwrap()).collect::<Vec<Value>>())
        };
        let starts: Vec<(String, Vec<Value>)> = logs.map(start).collect();
        (0..starts.len()).for_each(|number| std::fs::remove_file(sandbox.path(&format!("home/claude-{number}.log"))).unwrap());
        (String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap(), starts)
    };
    // The role of each message and what it holds, with a mark when it asks for an answer.
    let conversation = |lines: &[Value]| -> Vec<String> {
        let block = |block: &Value| match block["type"].as_str().unwrap() {
            "text" => block["text"].as_str().unwrap().to_string(),
            "tool_use" => format!("{} {}", block["name"].as_str().unwrap(), block["input"]),
            _ => format!("result {}", block["content"][0]["text"].as_str().unwrap()),
        };
        let messages = lines.iter().filter(|line| line["message"].is_object());
        let shown = |line: &Value| {
            let blocks: Vec<String> = line["message"]["content"].as_array().unwrap().iter().map(block).collect();
            let mark = if line["type"] == "user" && line["shouldQuery"].is_null() { "?" } else { "" };
            format!("{}{mark}: {}", line["type"].as_str().unwrap(), blocks.join(" | "))
        };
        messages.map(shown).collect()
    };

    let (answer, _, starts) = run(&["-p", "Read a.txt"]);
    assert_eq!(answer, "It says walrus.\n");
    let (arguments, lines) = starts.last().unwrap();
    assert!(arguments.contains(" --model haiku ") && arguments.contains(" --tools  --setting-sources  "), "{arguments}");
    assert!(arguments.contains(r#" --settings {"crossSessionInbound":"refuse"} "#), "{arguments}");
    assert!(!arguments.contains("--resume") && arguments.ends_with(" key= limit="), "{arguments}");
    let system = std::fs::read_to_string(sandbox.path("home/system.md")).unwrap();
    assert!(system.starts_with("You are sai") && !system.contains("Working directory: "), "{system}");
    assert_eq!(conversation(lines), ["user?: Read a.txt"]);
    let answers = |lines: &[Value], id: &str| -> Vec<Value> {
        let responses = lines.iter().map(|line| &line["response"]).filter(|response| response["request_id"] == id);
        responses.map(|response| response["response"]["mcp_response"]["result"].clone()).collect()
    };
    assert_eq!(answers(lines, "call"), [json!({ "content": [{ "type": "text", "text": "walrus" }] })]);
    let first_tools = answers(lines, "list").remove(0);
    assert_eq!(first_tools["tools"][0]["name"], "read");

    // Claude Code has everything up to the last answer, so it gets only what is new.
    let (answer, error, starts) = run(&["-c", "-p", "Sure?"]);
    assert_eq!((answer.as_str(), error.as_str()), ("Yes.\n", ""));
    let (arguments, lines) = starts.last().unwrap();
    let resumed = arguments.split_once(" --resume session-").unwrap().1;
    let process = resumed.split(' ').next().unwrap();
    assert!(resumed.starts_with(&format!("{process} --resume-session-at answer-{process}-2 ")), "{arguments}");
    assert!(arguments.contains("--fork-session"), "{arguments}");
    assert_eq!(conversation(lines), ["user?: Sure?"]);

    // The session starts with its own tools, or its reasoning would be lost. New ones come after the first answer.
    let server = json!({ "command": "sh", "args": [sandbox.path("home/server.sh")] });
    sandbox.write("home/mcp.json", &json!({ "mcpServers": { "demo": server } }).to_string());
    sandbox.write("home/server.sh", MCP_SERVER);
    let (answer, error, starts) = run(&["-c", "-p", "Use a new tool"]);
    assert_eq!((answer.as_str(), error.as_str()), ("It says walrus.\n", ""));
    let (_, lines) = starts.last().unwrap();
    let told = conversation(lines).concat();
    assert!(told.starts_with("user?: Your instructions have changed.") && told.ends_with(" | Use a new tool"), "{told}");
    assert!(told.contains(" | These tools are new. You can call them from your next response on: mcp__sai__tool_search. "), "{told}");
    let tools = answers(lines, "list");
    assert!(tools.len() == 3 && tools[0] == first_tools, "The session has other tools at its start.");
    let (known, new) = tools[1]["tools"].as_array().unwrap().split_at(first_tools["tools"].as_array().unwrap().len());
    assert!(json!(known) == first_tools["tools"], "The tools of the session have changed.");
    assert_eq!((&new[0]["name"], new.len()), (&json!("tool_search"), 1));
    // Only those at the start of a session are always loaded.
    assert_eq!(known[0]["_meta"], json!({ "anthropic/maxResultSizeChars": 500000, "anthropic/alwaysLoad": true }));
    assert_eq!(new[0]["_meta"], json!({ "anthropic/maxResultSizeChars": 500000 }));

    // From now on, the session has it from the start.
    let (answer, error, starts) = run(&["-c", "-p", "Read a.txt again"]);
    assert_eq!((answer.as_str(), error.as_str()), ("It says walrus.\n", ""));
    let (_, lines) = starts.last().unwrap();
    assert_eq!(conversation(lines), ["user?: Read a.txt again"]);
    assert!(answers(lines, "list") == [tools[2].clone()], "The session has other tools than before.");
    assert_eq!(tools[2]["tools"].as_array().unwrap().last().unwrap()["name"], "demo__echo");

    // Claude Code counts the cost over all processes of a session, and says it at the end of an answer.
    assert_eq!(sandbox.costs(), [0.0, 2.0, 1.0, 0.0, 2.0, 0.0, 2.0]);

    // It no longer has it.
    sandbox.write("home/gone", "");
    let (answer, error, starts) = run(&["-c", "-p", "Really?"]);
    assert_eq!(answer, "Yes.\n");
    assert!(error.contains("the model does not see its earlier reasoning"), "{error}");
    let (arguments, lines) = starts.last().unwrap();
    assert!(!arguments.contains("--resume"), "{arguments}");
    assert_eq!(
        conversation(lines),
        [
            "user: Read a.txt",
            "assistant: mcp__sai__read {\"path\":\"a.txt\"}",
            "user: result walrus",
            "assistant: It says walrus.",
            "user: Sure?",
            "assistant: Yes.",
            "user: Use a new tool",
            "assistant: mcp__sai__tool_search {\"query\":\"echo\"}",
            "user: result Loaded. You can call these tools from your next response on:\n- mcp__demo__echo: Echo.",
            "assistant: It says walrus.",
            "user: Read a.txt again",
            "assistant: mcp__sai__read {\"path\":\"a.txt\"}",
            "user: result walrus",
            "assistant: It says walrus.",
            "user?: Really?"
        ]
    );

    // What it refuses is not run, and the model has heard why.
    std::fs::remove_file(sandbox.path("home/gone")).unwrap();
    let (answer, error, starts) = run(&["-c", "-p", "Use a wrong tool"]);
    assert_eq!((answer.as_str(), error.as_str()), ("Yes.\n", ""));
    assert_eq!(conversation(&starts.last().unwrap().1), ["user?: Use a wrong tool"]);
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    assert!(session.contains(r#"[{"type":"text","text":"There is no tool named gone."}]"#), "{session}");
    assert!(sandbox.requests().is_empty());
}
