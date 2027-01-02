use std::process::Command;

use serde_json::{Value, json};

use crate::mcp::MCP_SERVER;

use crate::sandbox::{Sandbox, text};
use crate::terminal::Terminal;

const CODEX: &str = r#"#!/bin/sh
[ "$1" = app-server ] && [ "$3" = tool_output_token_limit=100000 ] || exit 1
say() { printf '%s\n' "$1"; }
item() {
  say '{"method":"rawResponseItem/completed","params":{"turnId":"turn","item":{"type":"function_call","call_id":"'$1'"}}}'
}
completed() {
  say '{"method":"rawResponse/completed","params":{"turnId":"turn","usage":{"inputTokens":'$1',"outputTokens":'$2${3:+,\"reasoningOutputTokens\":$3}'}}}'
}
hear() { IFS= read -r reply && say "$reply" >> "$HOME/log"; }
while IFS= read -r line; do
  say "$line" >> "$HOME/log"
  case "$line" in
    *'"method":"initialized"'*) continue ;;
  esac
  id=$((id+1))
  case "$line" in
    *'"method":"initialize"'*) result='{}' ;;
    *'"method":"account/rateLimits/read"'*)
      session='{"usedPercent":37,"windowDurationMins":300,"resetsAt":4102444800}'
      week='{"usedPercent":81,"windowDurationMins":10080,"resetsAt":4102444800}'
      result='{"rateLimits":{"limitId":"codex","primary":'"$session"',"secondary":'"$week"'}}' ;;
    *'"method":"account/read"'*) result='{"account":{"type":"apiKey"}}' ;;
    *'"method":"model/list"'*) result='{"data":[{"model":"test","supportedReasoningEfforts":[{"reasoningEffort":"high"}]}]}' ;;
    *'"method":"thread/start"'*)
      result='{"thread":{"id":"thread"},"isolatedDynamicTools":true}'
      [ ! -e "$HOME/old" ] || result='{"thread":{"id":"thread"}}' ;;
    *'"method":"thread/inject_items"'*)
      printf '%s\n' "$line" > "$HOME/items"
      result='{}' ;;
    *'"method":"turn/start"'*)
      say '{"id":'$id',"result":{"turn":{"id":"turn"}}}'
      if [ -e "$HOME/full" ]; then
        rm "$HOME/full"
        say '{"method":"error","params":{"error":{"message":"The request does not fit the context window.","codexErrorInfo":"contextWindowExceeded"}}}'
        exit
      fi
      if grep -q "do not call any tool" "$HOME/items" 2>/dev/null; then
        if [ -e "$HOME/calls" ]; then
          item first
          completed 9 3
          say '{"method":"item/tool/call","id":91,"params":{"turnId":"turn","tool":"read","callId":"first","arguments":{"path":"a.txt"}}}'
          hear || exit 1
          exit
        fi
        say '{"method":"item/agentMessage/delta","params":{"delta":"Summary."}}'
        say '{"method":"item/completed","params":{"item":{"type":"agentMessage","text":"Summary."}}}'
        completed 14 1
        say '{"method":"turn/completed","params":{"turn":{"status":"completed"}}}'
        exit
      fi
      if [ -e "$HOME/goes-on" ]; then
        # Codex asks again by itself after a response without calls that does not end the turn.
        completed 9 40 30
        item first
        say '{"method":"item/tool/call","id":91,"params":{"turnId":"turn","tool":"bash","callId":"first","arguments":{"command":"until [ -e go ]; do sleep 0.05; done"}}}'
        completed 50 8 5
        hear || exit 1
        say '{"method":"item/agentMessage/delta","params":{"delta":"Done."}}'
        completed 60 2 1
        say '{"method":"turn/completed","params":{"turn":{"status":"completed"}}}'
        exit
      fi
      item first
      if [ -e "$HOME/writes" ]; then
        item second
        completed 9 3
        first='{"path":"a","content":"one"}'
        second='{"path":"b","content":"two"}'
        say '{"method":"item/tool/call","id":91,"params":{"turnId":"turn","tool":"write","callId":"first","arguments":'"$first"'}}'
        say '{"method":"item/tool/call","id":92,"params":{"turnId":"turn","tool":"write","callId":"second","arguments":'"$second"'}}'
        hear
        exit
      fi
      if [ -e "$HOME/mcp.json" ]; then
        item second
        say '{"method":"item/tool/call","id":92,"params":{"turnId":"turn","tool":"sai__demo__echo","callId":"second","arguments":{}}}'
      fi
      completed 9 3
      say '{"method":"item/tool/call","id":91,"params":{"turnId":"turn","tool":"read","callId":"first","arguments":{"path":"a.txt"}}}'
      hear || exit 1
      if [ -e "$HOME/mcp.json" ]; then hear || exit 1; fi
      say '{"method":"thread/tokenUsage/updated","params":{"tokenUsage":{"last":{"inputTokens":9,"outputTokens":3}}}}'
      if [ -e "$HOME/again" ]; then
        item third
        completed 200 20
        say '{"method":"item/tool/call","id":93,"params":{"turnId":"turn","tool":"read","callId":"third","arguments":{"path":"a.txt"}}}'
        hear || exit 1
      fi
      say '{"method":"item/agentMessage/delta","params":{"delta":"Done."}}'
      say '{"method":"item/completed","params":{"item":{"type":"agentMessage","text":"Done."}}}'
      completed 14 1
      say '{"method":"thread/tokenUsage/updated","params":{"tokenUsage":{"last":{"inputTokens":14,"outputTokens":1}}}}'
      say '{"method":"turn/completed","params":{"turn":{"status":"completed"}}}'
      exit ;;
    *) exit 1 ;;
  esac
  say '{"id":'$id',"result":'"$result"'}'
done
"#;

fn command(sandbox: &Sandbox, args: &[&str]) -> Command {
    sandbox.program("codex", CODEX);
    let mut command = sandbox.command(args);
    command.env("PATH", format!("{}:{}", sandbox.path("bin").display(), std::env::var("PATH").unwrap()));
    command
}

const CONFIG: &str = "[providers.codex]\ntype = \"codex\"\n";

#[test]
fn sai_runs_the_call_and_returns_the_result_to_the_same_codex() {
    let sandbox = Sandbox::new("codex", |_, _| text("Not asked."));
    sandbox.write("home/config.toml", CONFIG);
    sandbox.write("work/a.txt", "walrus");
    let output = command(&sandbox, &["-p", "Read a.txt"]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(output.stdout, b"Done.\n");
    assert_eq!(sandbox.usage(), [(9, 3), (14, 1)]);

    let log = std::fs::read_to_string(sandbox.path("home/log")).unwrap();
    let requests: Vec<Value> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let params = |method: &str| &requests.iter().rev().find(|request| request["method"] == method).unwrap()["params"];
    let start = params("thread/start");
    assert_eq!(start["isolatedDynamicTools"], true);
    assert_eq!(start["dynamicTools"][0]["name"], "read");
    assert_eq!(params("turn/start")["effort"], "high");
    let items = &params("thread/inject_items")["items"];
    assert_eq!(items[0]["content"][0]["text"], "Read a.txt");
    let reply = requests.last().unwrap();
    assert_eq!(reply["id"], 91);
    assert_eq!(reply["result"]["success"], true);
    assert_eq!(reply["result"]["contentItems"][0]["text"], "walrus");

    let continued = command(&sandbox, &["-c", "-p", "Read it again."]).output().unwrap();
    assert!(continued.status.success(), "{}", String::from_utf8_lossy(&continued.stderr));
    let log = std::fs::read_to_string(sandbox.path("home/log")).unwrap();
    let latest = log.lines().rev().find(|line| line.contains("thread/inject_items")).unwrap();
    let request: Value = serde_json::from_str(latest).unwrap();
    let items = &request["params"]["items"];
    assert_eq!(items[1]["type"], "function_call");
    assert_eq!(items[1]["call_id"], "first");
    assert_eq!(items[2]["call_id"], "first");
    assert_eq!(items[2]["output"], "walrus");
    assert_eq!(items[3]["content"][0]["text"], "Done.");
    assert_eq!(items[4]["content"][0]["text"], "Read it again.");
}

#[test]
fn codex_must_confirm_that_only_the_tools_of_sai_are_available() {
    let sandbox = Sandbox::new("codex-old", |_, _| text("Not asked."));
    sandbox.write("home/config.toml", CONFIG);
    sandbox.write("home/old", "");
    let output = command(&sandbox, &["-p", "Private question"]).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Update Codex"));
    let log = std::fs::read_to_string(sandbox.path("home/log")).unwrap();
    assert!(!log.contains("Private question"));
}

#[test]
fn provider_adds_codex_and_lists_its_models() {
    let sandbox = Sandbox::new("codex-add", |_, _| text("Not asked."));
    sandbox.write("home/config.toml", "");
    let mut terminal = Terminal::start(command(&sandbox, &[]), "");
    terminal.wait_for("/provider");
    terminal.write("/provider codex\r");
    terminal.wait_for("Added Codex");
    terminal.wait_for("test");
    assert_eq!(std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap(), CONFIG);
    terminal.close();
}

#[test]
fn codex_calls_of_one_response_are_reviewed_together_in_model_order() {
    let sandbox = Sandbox::new("codex-mcp", |_, _| text("Not asked."));
    sandbox.write("home/config.toml", CONFIG);
    sandbox.write("work/a.txt", "walrus");
    sandbox.write("work/server.sh", MCP_SERVER);
    let server = json!({ "command": "sh", "args": ["server.sh"], "tools": ["echo"], "exposure": "direct" });
    sandbox.write("home/mcp.json", &json!({ "mcpServers": { "demo": server } }).to_string());

    let output = command(&sandbox, &["-p", "Read and echo."]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    let entries: Vec<Value> = session.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let calls = &entries.iter().find(|entry| entry["stop"] == "tools").unwrap()["tool_calls"];
    assert_eq!(calls[0]["name"], "read");
    assert_eq!(calls[1]["name"], "mcp__demo__echo");
    let log = std::fs::read_to_string(sandbox.path("home/log")).unwrap();
    let requests: Vec<Value> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let start = requests.iter().find(|request| request["method"] == "thread/start").unwrap();
    let tools = start["params"]["dynamicTools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "sai__demo__echo"));
    let replies: Vec<_> = requests.iter().filter(|request| request["result"].is_object()).collect();
    assert_eq!(replies[0]["id"], 91);
    assert_eq!(replies[0]["result"]["contentItems"][0]["text"], "walrus");
    assert_eq!(replies[1]["id"], 92);
    assert_eq!(replies[1]["result"]["contentItems"][0]["text"], "heard: over here");

    let continued = command(&sandbox, &["-c", "-p", "Again."]).output().unwrap();
    assert!(continued.status.success(), "{}", String::from_utf8_lossy(&continued.stderr));
    let log = std::fs::read_to_string(sandbox.path("home/log")).unwrap();
    let history = log.lines().rev().find(|line| line.contains("thread/inject_items")).unwrap();
    let request: Value = serde_json::from_str(history).unwrap();
    assert_eq!(request["params"]["items"][2]["name"], "sai__demo__echo");
}

#[test]
fn a_late_count_does_not_replace_the_usage_of_the_next_call() {
    let sandbox = Sandbox::new("codex-usage", |_, _| text("Not asked."));
    sandbox.write("home/config.toml", CONFIG);
    sandbox.write("home/again", "");
    let text = format!("{}MIDDLE{}", "x".repeat(25_000), "y".repeat(25_000));
    sandbox.write("work/a.txt", &text);
    let output = command(&sandbox, &["-p", "Read twice."]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(sandbox.usage(), [(9, 3), (200, 20), (14, 1)]);
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    let entries = session.lines().map(|line| serde_json::from_str::<Value>(line).unwrap());
    let counts: Vec<_> = entries.filter(|entry| entry["role"] == "assistant").map(|entry| entry["usage"]["input"].clone()).collect();
    assert_eq!(counts, [9, 200, 14]);
    let log = std::fs::read_to_string(sandbox.path("home/log")).unwrap();
    assert_eq!(log.matches(&text).count(), 2);
}

#[test]
fn all_responses_of_an_answer_count_for_it_and_not_for_the_next_one() {
    let sandbox = Sandbox::new("codex-goes-on", |_, _| text("Not asked."));
    sandbox.write("home/config.toml", CONFIG);
    sandbox.write("home/goes-on", "");
    let mut terminal = Terminal::start(command(&sandbox, &[]), "");
    terminal.write("Wait for go\r");
    terminal.wait_for("48 tokens");
    sandbox.write("work/go", "");
    terminal.wait_for("Done.");
    terminal.close();
    assert_eq!(sandbox.usage(), [(59, 48), (60, 2)]);

    // The input and output of an answer are those of its last response, because they measure the context.
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    let entries = session.lines().map(|line| serde_json::from_str::<Value>(line).unwrap());
    let answers = entries.filter(|entry| entry["role"] == "assistant").map(|entry| entry["usage"].clone());
    let counts: Vec<_> = answers.map(|usage| ["input", "output", "reasoning"].map(|key| usage[key].as_u64().unwrap())).collect();
    assert_eq!(counts, [[50, 8, 35], [60, 2, 1]]);
}

#[test]
fn codex_limits_appear_below_the_input_and_in_usage() {
    let sandbox = Sandbox::new("codex-limits", |_, _| text("Not asked."));
    sandbox.write("home/config.toml", CONFIG);
    let mut terminal = Terminal::start(command(&sandbox, &[]), "");
    terminal.wait_for("5h 37%");
    terminal.wait_for("7d 81%");
    terminal.write("/usage\r");
    terminal.wait_for("Limits of the Codex plan");
    terminal.wait_for("37% · resets");
    terminal.wait_for("81% · resets");
    terminal.close();
}

#[test]
fn rejecting_the_second_codex_write_also_stops_the_first() {
    let sandbox = Sandbox::new("codex-reject", |_, _| text("Not asked."));
    sandbox.write("home/config.toml", CONFIG);
    sandbox.write("home/writes", "");
    let mut terminal = Terminal::start(command(&sandbox, &[]), "");
    terminal.write("/permissions manual\r");
    terminal.wait_for("manual mode");
    terminal.write("Write both files.\r");
    terminal.wait_for("one");
    terminal.let_question_settle();
    terminal.write("\r");
    terminal.wait_for("two");
    terminal.let_question_settle();
    terminal.write("\x1b");
    terminal.wait_for("rejected by user");
    terminal.close();
    assert!(!sandbox.path("work/a").exists());
    assert!(!sandbox.path("work/b").exists());
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    assert!(session.contains("the user rejected another call of this response"));
}

#[test]
fn a_summary_sends_the_same_tools_as_the_conversation() {
    let sandbox = Sandbox::new("codex-summary", |_, _| text("Not asked."));
    sandbox.write("home/config.toml", CONFIG);
    sandbox.write("work/a.txt", "walrus");
    sandbox.write("home/full", "");
    let output = command(&sandbox, &["-p", "Read a.txt"]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(output.stdout, b"Done.\n");

    let log = std::fs::read_to_string(sandbox.path("home/log")).unwrap();
    let requests: Vec<Value> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let starts: Vec<&Value> = requests.iter().filter(|request| request["method"] == "thread/start").collect();
    assert_eq!(starts.len(), 3, "conversation, summary and the conversation again");
    assert_eq!(starts[1]["params"]["dynamicTools"], starts[0]["params"]["dynamicTools"]);
    assert!(starts[1]["params"]["dynamicTools"].as_array().unwrap().iter().any(|tool| tool["name"] == "read"));
}

#[test]
fn a_tool_call_during_a_summary_gives_the_error_of_the_summary() {
    let sandbox = Sandbox::new("codex-summary-call", |_, _| text("Not asked."));
    sandbox.write("home/config.toml", CONFIG);
    sandbox.write("work/a.txt", "walrus");
    sandbox.write("home/full", "");
    sandbox.write("home/calls", "");
    let output = command(&sandbox, &["-p", "Read a.txt"]).output().unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("The model called a tool instead of answering."), "{error}");
}
