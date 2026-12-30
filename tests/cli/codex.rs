use std::process::Command;

use serde_json::Value;

use crate::sandbox::{Sandbox, text};
use crate::terminal::Terminal;

const CODEX: &str = r#"#!/bin/sh
[ "$1" = app-server ] || exit 1
say() { printf '%s\n' "$1"; }
while IFS= read -r line; do
  say "$line" >> "$HOME/log"
  case "$line" in
    *'"method":"initialized"'*) continue ;;
  esac
  id=$((id+1))
  case "$line" in
    *'"method":"initialize"'*) result='{}' ;;
    *'"method":"account/read"'*) result='{"account":{"type":"apiKey"}}' ;;
    *'"method":"model/list"'*) result='{"data":[{"model":"test","supportedReasoningEfforts":[{"reasoningEffort":"high"}]}]}' ;;
    *'"method":"thread/start"'*)
      result='{"thread":{"id":"thread"},"isolatedDynamicTools":true}'
      [ ! -e "$HOME/old" ] || result='{"thread":{"id":"thread"}}' ;;
    *'"method":"thread/inject_items"'*) result='{}' ;;
    *'"method":"turn/start"'*)
      say '{"id":'$id',"result":{"turn":{"id":"turn"}}}'
      say '{"method":"item/tool/call","id":91,"params":{"tool":"read","callId":"first","arguments":{"path":"a.txt"}}}'
      IFS= read -r reply || exit 1
      say "$reply" >> "$HOME/log"
      say '{"method":"thread/tokenUsage/updated","params":{"tokenUsage":{"last":{"inputTokens":9,"outputTokens":3}}}}'
      say '{"method":"item/agentMessage/delta","params":{"delta":"Done."}}'
      say '{"method":"item/completed","params":{"item":{"type":"agentMessage","text":"Done."}}}'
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
    assert_eq!(sandbox.usage().iter().map(|(input, output)| input + output).sum::<u64>(), 27);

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
