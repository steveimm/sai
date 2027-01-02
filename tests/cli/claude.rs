use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};

use crate::mcp::MCP_SERVER;
use crate::sandbox::{Sandbox, calls, end_when, last, messages, text, wait_until};
use crate::terminal::Terminal;

/// Talks like Claude Code and writes down what it gets.
const CLAUDE: &str = r#"#!/bin/sh
log="$HOME/claude-$(ls "$HOME" | grep -c '^claude-').log"
printf '%s in=%s key=%s%s limit=%s ' "$*" "$(pwd)" "$ANTHROPIC_API_KEY" "$ANTHROPIC_BASE_URL" "$MCP_TOOL_TIMEOUT" > "$log"
printf 'outer=%s service=%s%s\n' "$CLAUDE_CODE_ENTRYPOINT" "$CLAUDE_CODE_USE_BEDROCK" "$ANTHROPIC_BEDROCK_BASE_URL" >> "$log"
case "$*" in *--resume*) [ -e "$HOME/gone" ] && { echo "No conversation found with session ID" >&2; exit 1; } ;; esac
# Each message costs a dollar. A copy of a session goes on with what that has cost.
spent="$HOME/spent-session-$$"
touch "$spent"
while [ $# -gt 0 ]; do
  case "$1" in --system-prompt-file) cat "$2" > "$HOME/system.md" ;; --resume) cat "$HOME/spent-$2" > "$spent" ;; esac
  shift
done
say() { printf '%s\n' "$1"; }
count=0
total() { echo $(($(wc -l < "$spent"))); }
message() {
  count=$((count + 1))
  echo >> "$spent"
  say '{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":'${tokens:-5}'}}}}'
  say '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":'"$1"'}}'
  say '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":'"$2"'}}'
  say '{"type":"assistant","session_id":"session-'$$'","uuid":"answer-'$$-$count'"}'
  [ -z "$4" ] || say "$4"
  say '{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"'$3'"},"usage":{"output_tokens":3'"$thought"'}}}'
  say '{"type":"stream_event","event":{"type":"message_stop"}}'
  [ $3 = tool_use ] || [ -n "$4" ] || say '{"type":"result","total_cost_usd":'$(total)'}'
}
hear() { read -r line && say "$line" >> "$log"; }
# Claude Code answers a call of a tool that it does not have itself, before the end of the message, and goes on.
refuse() {
  error='<tool_use_error>Error: No such tool available: mcp__sai__gone</tool_use_error>'
  result='{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"call-'$$'","content":"'"$error"'"}]}}'
  message '{"type":"tool_use","id":"call-'$$'","name":"mcp__sai__gone"}' '{"type":"input_json_delta","partial_json":"{}"}' $1 "$result"
  message '{"type":"text"}' '{"type":"text_delta","text":"Yes."}' end_turn
}
start_refusal() {
  count=$((count + 1))
  echo >> "$spent"
  say '{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":10}}}}'
  say '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}'
  say '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"'"$1"'"}}}'
  say '{"type":"assistant","session_id":"session-'$$'","uuid":"'"$2"'","message":{"content":[{"type":"text","text":"'"$1"'"}]}}'
}
end_refusal() {
  say '{"type":"stream_event","event":{"type":"content_block_stop","index":0}}'
  say '{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"refusal","stop_details":{"category":"cyber"}},"usage":{"output_tokens":2}}}'
  say '{"type":"stream_event","event":{"type":"message_stop"}}'
}
retry_notice() {
  say '{"type":"system","subtype":"informational","content":"The safeguards stopped the response above.","level":"notice"}'
  say '{"type":"user","message":{"role":"user","content":[{"type":"text","text":"Your response was stopped by a safety classifier."}]},"refusal_retry":true,"refused_message_id":"msg-1"}'
}
fallback_text() {
  start_refusal "Refusal 1." "refusal-1"
  end_refusal
  retry_notice
  start_refusal "Refusal 2." "refusal-2"
  retracted='["refusal-2"]'
  say '{"type":"system","subtype":"model_refusal_fallback","scope":"'"$1"'","original_model":"haiku","fallback_model":"claude-opus-4-8","api_refusal_category":"cyber","retracted_message_uuids":'"$retracted"',"content":"flagged"}'
  end_refusal
  count=$((count + 1))
  echo >> "$spent"
  say '{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":10}}}}'
  say '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}'
  say '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"'"$2"'"}}}'
  say '{"type":"assistant","session_id":"session-'$$'","uuid":"answer-'$$-$count'","supersedes":'"$retracted"',"message":{"content":[{"type":"text","text":"'"$2"'"}]}}'
  say '{"type":"stream_event","event":{"type":"content_block_stop","index":0}}'
  say '{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}}}'
  say '{"type":"stream_event","event":{"type":"message_stop"}}'
  say '{"type":"result","total_cost_usd":'$(total)'}'
}
fallback_tool() {
  start_refusal "Refusal 1." "refusal-1"
  end_refusal
  retry_notice
  start_refusal "Refusal 2." "refusal-2"
  say '{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"refused-call","name":"mcp__sai__read","input":{}}}}'
  say '{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"a.txt\"}"}}}'
  say '{"type":"assistant","session_id":"session-'$$'","uuid":"refusal-call","message":{"content":[{"type":"tool_use","id":"refused-call","name":"mcp__sai__read","input":{"path":"a.txt"}}]}}'
  retracted='["refusal-2","refusal-call"]'
  say '{"type":"system","subtype":"model_refusal_fallback","scope":"session","original_model":"haiku","fallback_model":"claude-opus-4-8","api_refusal_category":"cyber","retracted_message_uuids":'"$retracted"',"content":"flagged"}'
  say '{"type":"stream_event","event":{"type":"content_block_stop","index":0}}'
  say '{"type":"stream_event","event":{"type":"content_block_stop","index":1}}'
  say '{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"refusal","stop_details":{"category":"cyber"}},"usage":{"output_tokens":2}}}'
  say '{"type":"stream_event","event":{"type":"message_stop"}}'
  count=$((count + 1))
  echo >> "$spent"
  say '{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":10}}}}'
  say '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}'
  say '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Fallback."}}}'
  say '{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"call-'$$'","name":"mcp__sai__read","input":{}}}}'
  say '{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"a.txt\"}"}}}'
  say '{"type":"assistant","session_id":"session-'$$'","uuid":"answer-'$$-$count'","supersedes":'"$retracted"',"message":{"content":[{"type":"text","text":"Fallback."},{"type":"tool_use","id":"call-'$$'","name":"mcp__sai__read","input":{"path":"a.txt"}}]}}'
  say '{"type":"stream_event","event":{"type":"content_block_stop","index":0}}'
  say '{"type":"stream_event","event":{"type":"content_block_stop","index":1}}'
  say '{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":3}}}'
  say '{"type":"stream_event","event":{"type":"message_stop"}}'
  request call '"tools/call","params":{"name":"read","_meta":{"claudecode/toolUseId":"call-'$$'"}}'
}
no_fallback() {
  start_refusal "Refusal 1." "refusal-1"
  end_refusal
  retry_notice
  start_refusal "Refusal 2." "refusal-2"
  say '{"type":"stream_event","event":{"type":"content_block_stop","index":0}}'
  say '{"type":"system","subtype":"model_refusal_no_fallback","original_model":"haiku","api_refusal_category":"cyber","content":""}'
  say '{"type":"assistant","session_id":"session-'$$'","uuid":"error-'$$'","message":{"content":[{"type":"text","text":"API Error: flagged."}]}}'
  say '{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"refusal","stop_details":{"category":"cyber"}},"usage":{"output_tokens":2}}}'
  say '{"type":"stream_event","event":{"type":"message_stop"}}'
  say '{"type":"result","is_error":true,"result":"API Error: flagged."}'
}
retry_success() {
  start_refusal "Refusal 1." "refusal-1"
  end_refusal
  retry_notice
  count=$((count + 1))
  echo >> "$spent"
  say '{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":10}}}}'
  say '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}'
  say '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Retried."}}}'
  say '{"type":"assistant","session_id":"session-'$$'","uuid":"answer-'$$-$count'","message":{"content":[{"type":"text","text":"Retried."}]}}'
  say '{"type":"stream_event","event":{"type":"content_block_stop","index":0}}'
  say '{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}}}'
  say '{"type":"stream_event","event":{"type":"message_stop"}}'
  say '{"type":"result","total_cost_usd":'$(total)'}'
}
request() { say '{"type":"control_request","request_id":"'$1'","request":{"subtype":"mcp_message","message":{"id":7,"method":'"$2"'}}}'; }
call() {
  message '{"type":"tool_use","id":"call-'$$'","name":"mcp__sai__'$1'"}' '{"type":"input_json_delta","partial_json":"'"$2"'"}' tool_use
  request call '"tools/call","params":{"name":"'$1'","_meta":{"claudecode/toolUseId":"call-'$$'"}}'
}
while hear; do
  id=${line#*'"request_id":"'}
  case "$line" in
    *'"subtype":"initialize"'*)
      [ -e "$HOME/slow" ] && { trap 'touch "$HOME/ended"; exit' TERM; touch "$HOME/starting"; sleep 60 & wait; }
      request list '"tools/list"'
      say '{"type":"control_response","response":{"request_id":"'${id%%'"'*}'","response":{"models":[{"value":"default"},{"value":"haiku"}]}}}' ;;
    *'"request_id":"list"'*) ;;
    *'"subtype":"get_usage"'*)
      # The answer during a request can take a while, because it has the limits of the plan too.
      [ -e "$HOME/busy" ] && [ "${id%%'"'*}" = usage ] && continue
      say '{"type":"control_response","response":{"request_id":"'${id%%'"'*}'","response":{"session":{"total_cost_usd":'$(total)'}}}}' ;;
    *'"subtype":"set_model"'*)
      say '{"type":"control_response","response":{"request_id":"'${id%%'"'*}'","subtype":"success","response":{}}}' ;;
    *tools/list_changed*) request list '"tools/list"' ;;
    *'"shouldQuery":false'*) say '{"type":"result"}' ;;
    *'Summarize the conversation above'*) message '{"type":"text"}' '{"type":"text_delta","text":"Summary."}' end_turn ;;
    *'Use a new tool'*)
      message '{"type":"tool_use","id":"call-'$$'","name":"mcp__sai__tool_search"}' '{"type":"input_json_delta","partial_json":"{\"query\":\"echo\"}"}' tool_use
      # sai adds it when the message begins, so it can be called at its end.
      hear; request list '"tools/list"'; hear
      request call '"tools/call","params":{"name":"tool_search","_meta":{"claudecode/toolUseId":"call-'$$'"}}' ;;
    *'Think first'*)
      # Claude Code goes on by itself after a response that was cut.
      thought=',"output_tokens_details":{"thinking_tokens":137}'
      message '{"type":"thinking"}' '{"type":"thinking_delta","thinking":"A summary."}' max_tokens '{"type":"system"}'
      thought=
      message '{"type":"text"}' '{"type":"text_delta","text":"Done."}' end_turn ;;
    *'Use a wrong tool'*) refuse tool_use ;;
    *'Use a blocked tool'*) refuse refusal ;;
    *'Take your time'*) call bash '{\"command\":\"touch started; sleep 30\"}' ;;
    *'Wait for go'*) call bash '{\"command\":\"until [ -e go ]; do sleep 0.05; done\"}' ;;
    *'Fetch it'*) call web_fetch '{\"url\":\"http://127.0.0.1:1/\"}' ;;
    *'Ask a subagent'*) call subagent '{\"action\":\"start\",\"task\":\"Look\"}' ;;
    *'Fall back locally'*) fallback_text local "Local." ;;
    *'Fall back'*) fallback_text session "Fallback." ;;
    *'Refuse a tool'*) fallback_tool ;;
    *'Retry once'*) retry_success ;;
    *'No fallback'*) no_fallback ;;
    *'"mcp_response"'*) [ -e "$HOME/busy" ] || message '{"type":"text"}' '{"type":"text_delta","text":"It says walrus."}' end_turn ;;
    *'"type":"user"'*'Read a.txt'* | *'Read a.txt'*'"type":"user"'*)
      case "$line" in *'fill the window'*) tokens=990000 ;; esac
      call read '{\"path\":\"a.txt\"}'
      case "$line" in *'until it breaks'*) exit 3 ;; esac ;;
    *'"type":"user"'*) message '{"type":"text"}' '{"type":"text_delta","text":"Yes."}' end_turn ;;
  esac
done
"#;

const CONFIG: &str = "[providers.claude-code]\ntype = \"claude-code\"\n";

/// Has only the models of Claude Code.
fn sandbox(name: &str) -> Sandbox {
    let sandbox = Sandbox::new(name, |_, _| text("Not asked."));
    install(&sandbox);
    sandbox.write("home/config.toml", CONFIG);
    sandbox.write("work/a.txt", "walrus");
    sandbox
}

fn install(sandbox: &Sandbox) {
    sandbox.program("claude", CLAUDE);
}

/// What each start of Claude Code got, the first one first.
fn logs(sandbox: &Sandbox) -> Vec<String> {
    (0..).map_while(|number| std::fs::read_to_string(sandbox.path(&format!("home/claude-{number}.log"))).ok()).collect()
}

fn command(sandbox: &Sandbox, args: &[&str]) -> Command {
    let mut command = sandbox.command(args);
    command.env("PATH", format!("{}:{}", sandbox.path("bin").display(), std::env::var("PATH").unwrap()));
    command
}

#[test]
fn claude_code_keeps_the_conversation_and_sai_runs_the_tools() {
    let sandbox = sandbox("claude-code");

    // What sai prints, its errors, and each start of Claude Code with the messages that it got.
    let run = |args: &[&str]| {
        let mut command = command(&sandbox, args);
        command.env("ANTHROPIC_API_KEY", "other").env("ANTHROPIC_BASE_URL", "http://other").env("MCP_TOOL_TIMEOUT", "1");
        // As when Claude Code has started sai.
        command.env("CLAUDECODE", "1").env("CLAUDE_CODE_ENTRYPOINT", "cli");
        command.env("CLAUDE_CODE_USE_BEDROCK", "1").env("ANTHROPIC_BEDROCK_BASE_URL", "http://bedrock");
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
    assert!(arguments.contains(r#" --settings {"crossSessionInbound":"refuse","switchModelsOnFlag":true} "#), "{arguments}");
    assert!(!arguments.contains("--resume") && arguments.ends_with(" key= limit= outer= service=1http://bedrock"), "{arguments}");
    let system = std::fs::read_to_string(sandbox.path("home/system.md")).unwrap();
    assert!(system.starts_with("You are an assistant running inside sai") && !system.contains("Working directory: "), "{system}");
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
    assert!(told.starts_with("user?: <sai>\nYour instructions have changed.") && told.ends_with("\n</sai> | Use a new tool"), "{told}");
    let news = "\n</sai> | <sai>\nThese tools are new. You can call them from your next response on: mcp__sai__tool_search. ";
    assert!(told.contains(news), "{told}");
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
    // The same when a safety check has stopped the answer after the call.
    let (answer, error, _) = run(&["-c", "-p", "Use a blocked tool"]);
    assert_eq!((answer.as_str(), error.as_str()), ("Yes.\n", ""));
    assert!(sandbox.requests().is_empty());
}

#[test]
fn claude_code_reports_a_refusal_fallback_and_returns_to_the_chosen_model() {
    let sandbox = sandbox("claude-fallback");
    let output = command(&sandbox, &["-p", "Fall back"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "Fallback.\n");
    let warning = "Claude Code switched from haiku to claude-opus-4-8 after a safeguard flagged the request (cyber).";
    assert!(String::from_utf8_lossy(&output.stderr).contains(warning), "{}", String::from_utf8_lossy(&output.stderr));
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    let answers: Vec<Value> = session
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .filter(|entry: &Value| entry["type"] == "message" && entry["role"] == "assistant")
        .collect();
    assert_eq!(answers.last().unwrap()["model"], "claude-code/haiku", "{session}");
    assert!(!session.contains("Refusal") && !session.contains("claude-opus-4-8"), "{session}");
    assert_eq!(sandbox.usage(), [(30, 6)]);
}

#[test]
fn claude_code_counts_the_tokens_of_one_refusal_once() {
    let sandbox = sandbox("claude-one-refusal");
    let output = command(&sandbox, &["-p", "Retry once"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "Retried.\n", "{}", String::from_utf8_lossy(&output.stderr));
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    assert!(!session.contains("Refusal"), "{session}");
    assert_eq!(sandbox.usage(), [(20, 4)]);
}

#[test]
fn claude_code_drops_a_refused_tool_call_and_resets_before_the_tool_result() {
    let sandbox = sandbox("claude-fallback-tool");
    let output = command(&sandbox, &["-p", "Refuse a tool"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "It says walrus.\n", "{}", String::from_utf8_lossy(&output.stderr));
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    assert!(!session.contains("Refusal") && !session.contains("refused-call") && !session.contains("claude-opus-4-8"), "{session}");
    assert!(session.contains("Fallback.") && session.contains("It says walrus."), "{session}");
    let log = logs(&sandbox).into_iter().find(|log| log.contains("Refuse a tool")).unwrap();
    let reset = log.find(r#""subtype":"set_model","model":"haiku""#).unwrap_or_else(|| panic!("No set_model in {log}"));
    let result = log.rfind(r#""mcp_response""#).unwrap_or_else(|| panic!("No tool result in {log}"));
    assert!(reset < result, "{log}");
    assert_eq!(log.matches(r#""subtype":"set_model""#).count(), 1, "{log}");
    assert_eq!(sandbox.usage(), [(30, 7), (5, 3)]);
}

#[test]
fn a_thought_shows_the_tokens_that_claude_code_reports_also_in_a_loaded_session() {
    let sandbox = sandbox("claude-thought");
    let mut terminal = Terminal::start(command(&sandbox, &[]), "");
    terminal.write("Think first\r");
    terminal.wait_for("Done.");
    terminal.wait_for("Thought · 137 tokens");
    terminal.close();

    let mut terminal = Terminal::start(command(&sandbox, &["-c"]), "");
    terminal.wait_for("Thought · 137 tokens");
    terminal.close();
}

#[test]
fn a_fallback_resets_the_model_before_the_next_request() {
    let sandbox = sandbox("claude-fallback-next");
    let mut terminal = Terminal::start(command(&sandbox, &[]), "");
    terminal.write("Fall back\r");
    terminal.wait_for("Fallback.");
    assert!(!terminal.has("Refusal 1.") && !terminal.has("Refusal 2."));
    terminal.wait_until_gone("Working");
    terminal.write("Sure?\r");
    terminal.wait_for("Yes.");
    terminal.wait_until_gone("Working");
    let log = logs(&sandbox).join("\n");
    assert_eq!(log.matches(r#""subtype":"set_model""#).count(), 1, "{log}");
    let reset = log.find(r#""subtype":"set_model","model":"haiku""#).unwrap_or_else(|| panic!("No set_model in {log}"));
    let next_user = log.find("Sure?").unwrap_or_else(|| panic!("No next user message in {log}"));
    assert!(reset < next_user, "{log}");

    terminal.write("Fall back locally\r");
    terminal.wait_for("Local.");
    terminal.wait_until_gone("Working");
    terminal.write("Sure?\r");
    terminal.wait_for("Yes.");
    terminal.wait_until_gone("Working");
    let log = logs(&sandbox).join("\n");
    assert_eq!(log.matches(r#""subtype":"set_model""#).count(), 1, "{log}");
    terminal.close();
}

#[test]
fn claude_code_reports_when_no_fallback_runs() {
    let sandbox = sandbox("claude-no-fallback");
    let output = command(&sandbox, &["-p", "No fallback"]).output().unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("Claude Code did not switch from haiku after a safeguard flagged the request (cyber)."), "{error}");
    assert!(error.contains("API Error: flagged."), "{error}");
    assert!(!error.contains("Refusal 1.") && !error.contains("Refusal 2."), "{error}");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Refusal"), "{}", String::from_utf8_lossy(&output.stdout));
    assert_eq!(sandbox.usage(), [(20, 4)]);
}

#[test]
fn only_a_conversation_with_the_user_pays_for_a_long_cache() {
    let sandbox = sandbox("claude-cache");
    sandbox.write("home/config.toml", "[compaction]\nkeep_tokens = 1\n[providers.claude-code]\ntype = \"claude-code\"\n");
    for prompt in ["Ask a subagent", "Read a.txt and fill the window"] {
        assert!(command(&sandbox, &["-p", prompt]).output().unwrap().status.success());
    }
    let logs = logs(&sandbox);
    let has_short_cache = |message: &str| {
        let log = logs.iter().find(|log| log.contains(message)).unwrap();
        let arguments = log.lines().next().unwrap();
        arguments.contains(r#""promptCacheTtl":"5m""#) && arguments.contains(r#""switchModelsOnFlag":true"#)
    };
    // The main agent, its subagent, and a summary.
    assert_eq!(["Ask a subagent", r"<task>\nLook", "Summarize the conversation above"].map(has_short_cache), [false, true, true]);
}

#[test]
fn the_cost_of_a_call_is_counted_when_its_session_ends_with_compaction() {
    let sandbox = sandbox("claude-compaction");
    sandbox.write("home/config.toml", "[compaction]\nkeep_tokens = 1\n[providers.claude-code]\ntype = \"claude-code\"\n");
    let output = command(&sandbox, &["-p", "Read a.txt and fill the window"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "Yes.\n");
    // The call, the summary, and the answer in a new session.
    assert_eq!(sandbox.costs(), [0.0, 1.0, 2.0]);
}

#[test]
fn the_cost_of_a_call_is_counted_when_sai_ends_during_it() {
    let sandbox = sandbox("claude-quit");
    end_when(command(&sandbox, &["-p", "Take your time"]), || sandbox.path("work/started").exists());
    assert_eq!(sandbox.costs(), [0.0, 1.0]);

    // The next process of the session starts with this cost, which counts only once.
    assert!(command(&sandbox, &["-c", "-p", "Sure?"]).output().unwrap().status.success());
    assert_eq!(sandbox.costs(), [0.0, 1.0, 1.0]);
}

#[test]
fn the_cost_of_a_call_is_counted_when_the_request_after_it_is_stopped() {
    let sandbox = sandbox("claude-stop");
    sandbox.write("home/busy", "");
    // The process before it only names the models.
    let log = sandbox.path("home/claude-1.log");
    end_when(command(&sandbox, &["-p", "Read a.txt"]), || std::fs::read_to_string(&log).is_ok_and(|log| log.contains("walrus")));
    // The call, the stopped request, and what came after it.
    assert_eq!(sandbox.costs(), [0.0, 0.0, 1.0]);
}

#[test]
fn another_process_goes_on_when_one_has_ended_during_a_call() {
    let sandbox = sandbox("claude-crash");
    let output = command(&sandbox, &["-p", "Read a.txt until it breaks"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "Yes.\n");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "sai: Retry 1: Claude Code has ended (exit status: 3).\n");
}

#[test]
fn claude_code_is_not_killed_while_it_starts() {
    let sandbox = sandbox("claude-start");
    sandbox.write("home/slow", "");
    end_when(command(&sandbox, &["-p", "Hello"]), || sandbox.path("home/starting").exists());
    let has_ended = (0..1000).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        sandbox.path("home/ended").exists()
    });
    assert!(has_ended, "It was killed.");
}

#[test]
fn a_subagent_that_is_resumed_goes_on_in_its_session_of_claude_code() {
    let sandbox = Sandbox::new("claude-subagent", |_, request| match last(request) {
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Look", "model": "haiku", "cwd": "../tree" }))]),
        content if content.contains("\nYes.\n</subagent>") && messages(request).len() < 8 => {
            let id = content.split_once("id=\"").unwrap().1.split_once('"').unwrap().0;
            calls(&[("subagent", json!({ "action": "resume", "id": id }))])
        }
        _ => text("Done."),
    });
    install(&sandbox);
    std::fs::create_dir(sandbox.path("tree")).unwrap();
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    // With a model in the config, nothing waits for the list.
    sandbox.write("home/config.toml", &format!("model = \"mock/m\"\n{config}{CONFIG}models = [{{ id = \"haiku\" }}]\n"));
    let output = command(&sandbox, &["-p", "Go"]).output().unwrap();
    assert_eq!(output.stdout, b"Done.\n", "{}", String::from_utf8_lossy(&output.stderr));

    let starts: Vec<String> = logs(&sandbox).into_iter().filter(|log| log.contains("<task>")).collect();
    let [first, second] = &starts[..] else { panic!("{starts:?}") };
    assert!(!first.contains("--resume") && second.contains(" --resume session-") && !second.contains("--fork-session"), "{second}");
    assert!(second.contains("Continue where you stopped.") && !second.contains("Look"), "{second}");
    let place = format!(" in={} key=", sandbox.path("tree").canonicalize().unwrap().display());
    assert!(first.contains(&place) && second.contains(&place), "{second}");
}

#[test]
fn a_subagent_that_was_paused_when_sai_ended_goes_on_in_its_session_of_claude_code() {
    let sandbox = Sandbox::new("claude-restart", |_, request| match last(request) {
        "Go" => {
            let start = json!({ "action": "start", "title": "Look", "task": "Take your time", "model": "haiku" });
            calls(&[("subagent", start)])
        }
        content if content.ends_with("Resume it") => {
            let (_, id) = content.split_once("\n- ").unwrap();
            calls(&[("subagent", json!({ "action": "resume", "id": &id[..8] }))])
        }
        content if content.contains("\nYes.\n</subagent>") => text("Done."),
        _ => text("Waiting."),
    });
    install(&sandbox);
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    sandbox.write("home/config.toml", &format!("model = \"mock/m\"\n{config}{CONFIG}models = [{{ id = \"haiku\" }}]\n"));
    end_when(command(&sandbox, &["-p", "Go"]), || sandbox.path("work/started").exists());
    let output = command(&sandbox, &["-c", "-p", "Resume it"]).output().unwrap();
    assert_eq!(output.stdout, b"Done.\n", "{}", String::from_utf8_lossy(&output.stderr));

    let starts: Vec<String> = logs(&sandbox).into_iter().filter(|log| log.contains("<task>")).collect();
    let [first, second] = &starts[..] else { panic!("{starts:?}") };
    assert!(!first.contains("--resume"), "{first}");
    assert!(second.contains(" --resume session-") && second.contains(" --resume-session-at answer-"), "{second}");
    assert!(second.contains("\"tool_result\"") && second.contains("Continue where you stopped."), "{second}");
    assert!(!second.contains("Take your time"), "{second}");
}

#[test]
fn a_side_question_gets_its_results_in_the_same_session_of_claude_code_while_the_main_agent_goes_on() {
    let sandbox = sandbox("claude-side");
    let mut terminal = Terminal::start(command(&sandbox, &[]), "");
    terminal.write("Wait for go\r");
    terminal.wait_for("Elapsed");
    terminal.write("/permissions manual\r");
    terminal.wait_for("manual mode");
    terminal.write("/btw Fetch it\r");
    terminal.wait_for("Allow web_fetch for the side chat?");
    let started = logs(&sandbox).len();

    // The conversation of the main agent grows before the side chat has its result.
    sandbox.write("work/go", "");
    wait_until(&mut terminal.sai, || std::fs::read_to_string(sandbox.session_file()).unwrap().contains("It says walrus."));
    terminal.let_question_settle();
    terminal.write("\r");
    terminal.wait_for("It says walrus.");
    terminal.wait_until_gone("Working");
    assert_eq!(logs(&sandbox).len(), started);
    let side = logs(&sandbox).pop().unwrap();
    let results: Vec<&str> = side.lines().filter(|line| line.contains(r#""result":{"content""#)).collect();
    assert!(results.len() == 1 && results[0].contains("only reads public addresses"), "{results:?}");

    // The next question comes after what the main agent has done meanwhile, so another process gets the rest.
    terminal.write("Sure?\r");
    terminal.wait_for("Yes.");
    let next = logs(&sandbox).pop().unwrap();
    assert_eq!(logs(&sandbox).len(), started + 1);
    assert!(next.contains(r#""name":"mcp__sai__web_fetch""#) && next.contains("Sure?") && !next.contains("not here yet"), "{next}");
    terminal.close();
}
