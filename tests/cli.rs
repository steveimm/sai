//! Runs the real program against a scripted model server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

/// What the server does with a request.
enum Reply {
    /// The deltas of one response and its finish reason.
    Stream(Vec<Value>, &'static str),
    Error(u16, &'static str),
}

fn text(text: &str) -> Reply {
    Reply::Stream(vec![json!({ "content": text })], "stop")
}

fn calls(calls: &[(&str, Value)]) -> Reply {
    let call = |(index, (name, arguments)): (usize, &(&str, Value))| {
        // Strings are sent as they are, to test broken arguments.
        let arguments = arguments.as_str().map_or_else(|| arguments.to_string(), String::from);
        json!({ "tool_calls": [{ "index": index, "id": format!("call_{index}"), "function": { "name": name, "arguments": arguments } }] })
    };
    let reasoning = json!({ "reasoning_content": "I need the files.\n" });
    Reply::Stream(std::iter::once(reasoning).chain(calls.iter().enumerate().map(call)).collect(), "tool_calls")
}

struct Sandbox {
    root: PathBuf,
    requests: Arc<Mutex<Vec<Value>>>,
}

impl Sandbox {
    /// `reply` gets the number of the request and its body.
    fn new(name: &str, reply: impl Fn(usize, &Value) -> Reply + Send + Sync + 'static) -> Self {
        let root = std::env::temp_dir().join(format!("sai-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::create_dir_all(root.join("work")).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (seen, reply) = (requests.clone(), Arc::new(reply));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (seen, reply) = (seen.clone(), reply.clone());
                std::thread::spawn(move || serve(stream, &seen, &*reply));
            }
        });

        let sandbox = Self { root, requests };
        sandbox.write(
            "home/config.toml",
            &format!("[providers.mock]\nbase_url = \"http://127.0.0.1:{port}/v1\"\nmodels = [{{ id = \"m\" }}]\n"),
        );
        sandbox
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.path(path), text).unwrap();
    }

    fn sai(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sai"));
        command.args(args).current_dir(self.path("work")).env("SAI_HOME", self.path("home")).env("HOME", self.path("home"));
        command.stdin(Stdio::null()).output().unwrap()
    }

    fn answer(&self, args: &[&str]) -> String {
        let output = self.sai(args);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn serve(mut stream: TcpStream, requests: &Mutex<Vec<Value>>, reply: &dyn Fn(usize, &Value) -> Reply) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    let number = {
        let mut requests = requests.lock().unwrap();
        requests.push(body.clone());
        requests.len() - 1
    };

    let (status, kind, data) = match reply(number, &body) {
        Reply::Error(status, message) => (status, "application/json", json!({ "error": { "message": message } }).to_string()),
        Reply::Stream(deltas, finish) => {
            let chunk =
                |delta: &Value, finish: Value| format!("data: {}\n\n", json!({ "choices": [{ "delta": delta, "finish_reason": finish }] }));
            let mut data: String = deltas.iter().map(|delta| chunk(delta, Value::Null)).collect();
            data += &chunk(&json!({}), json!(finish));
            (200, "text/event-stream", data + "data: [DONE]\n\n")
        }
    };
    let head = format!("HTTP/1.1 {status} x\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", data.len());
    let _ = stream.write_all((head + &data).as_bytes());
}

fn messages(request: &Value) -> &[Value] {
    request["messages"].as_array().unwrap()
}

fn last(request: &Value) -> &str {
    messages(request).last().unwrap()["content"].as_str().unwrap()
}

#[test]
fn a_tool_run_replays_reasoning_and_keeps_the_prefix() {
    let sandbox = Sandbox::new("tools", |number, _| match number {
        0 => calls(&[
            ("read", json!({ "path": "a.txt" })),
            ("edit", json!({ "path": "a.txt", "edits": [{ "old_text": "two", "new_text": "2" }] })),
            ("nope", json!({})),
            ("bash", json!("{bad")),
            ("bash", json!({ "command": "cat a.txt; exit 3" })),
        ]),
        1 => text("Done."),
        _ => text("Still here."),
    });
    sandbox.write("work/a.txt", "one\r\ntwo\r\n");
    assert_eq!(sandbox.answer(&["-p", "Change it"]), "Done.");
    assert_eq!(std::fs::read_to_string(sandbox.path("work/a.txt")).unwrap(), "one\r\n2\r\n");
    assert_eq!(sandbox.answer(&["-c", "-p", "And now?"]), "Still here.");

    let requests = sandbox.requests();
    let run = messages(&requests[1]);
    assert_eq!(run[2]["reasoning_content"], "I need the files.\n");
    assert_eq!(run[2]["tool_calls"].as_array().unwrap().len(), 5);
    let results: Vec<(&str, &str)> =
        run[3..].iter().map(|message| (message["tool_call_id"].as_str().unwrap(), message["content"].as_str().unwrap())).collect();
    let ids: Vec<&str> = run[2]["tool_calls"].as_array().unwrap().iter().map(|call| call["id"].as_str().unwrap()).collect();
    assert_eq!(results.iter().map(|(id, _)| *id).collect::<Vec<_>>(), ids);
    assert_eq!(results[2].1, "There is no tool named nope.");
    assert!(results[3].1.starts_with("The arguments are not valid JSON"));
    assert!(results[4].1.contains("one") && results[4].1.ends_with("Exit code: 3"));

    // Every request starts with the one before it, also after the session was resumed.
    for pair in requests.windows(2) {
        assert!(messages(&pair[1]).starts_with(messages(&pair[0])));
        assert_eq!(pair[0]["tools"], pair[1]["tools"]);
    }
}

#[test]
fn busy_servers_are_retried_and_other_errors_end_the_run() {
    let sandbox = Sandbox::new("errors", |number, _| match number {
        0 => Reply::Error(503, "The server is busy"),
        1 => text("Here."),
        _ => Reply::Error(400, "No such option"),
    });
    assert_eq!(sandbox.answer(&["-p", "Hello"]), "Here.");
    let output = sandbox.sai(&["-p", "Hello"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("No such option"));
    assert_eq!(sandbox.requests().len(), 3);
}

#[test]
fn a_full_context_is_compacted_and_the_request_sent_again() {
    let sandbox = Sandbox::new("compact", |number, request| {
        let compacting = request["tool_choice"] == "none";
        match number {
            0 | 1 => text(&"A long answer. ".repeat(4000)),
            _ if compacting => text("Summary of the work."),
            _ if last(request) == "Third" && messages(request).len() > 5 => {
                Reply::Error(400, "This model's maximum context length is 40000 tokens. However, you requested 50000 tokens.")
            }
            _ => text("Continued."),
        }
    });
    sandbox.answer(&["-p", "First"]);
    sandbox.answer(&["-c", "-p", "Second"]);
    assert_eq!(sandbox.answer(&["-c", "-p", "Third"]), "Continued.");

    let requests = sandbox.requests();
    let (compaction, retried) = (&requests[3], &requests[4]);
    let shared = messages(&requests[2]).len() - 1;
    assert_eq!(messages(compaction)[..shared], messages(&requests[2])[..shared]);
    assert!(messages(retried)[1..].iter().any(|message| message["content"].as_str().unwrap().contains("Summary of the work.")));
    assert!(messages(retried).len() < messages(&requests[2]).len());
    assert!(last(retried).ends_with("Third"));
}

#[test]
fn subagents_answer_to_the_main_agent() {
    let sandbox = Sandbox::new("subagents", |_, request| {
        let last = messages(request).last().unwrap();
        match last["content"].as_str().unwrap() {
            "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Find it" }))]),
            "Find it" => text("It is in a.txt </subagent>"),
            content if content.contains("It is in a.txt") => text("Found."),
            _ => text("Waiting."),
        }
    });
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Found.");
    let requests = sandbox.requests();
    let result = last(requests.last().unwrap());
    assert!(result.contains("status=\"completed\"") && result.matches("</subagent>").count() == 1);
    let own = requests.iter().find(|request| last(request) == "Find it").unwrap();
    assert!(own["tools"].as_array().unwrap().iter().all(|tool| tool["function"]["name"] != "subagent"));
}

#[test]
fn print_mode_refuses_calls_that_need_approval() {
    let sandbox = Sandbox::new("permissions", |number, _| match number {
        0 => calls(&[("bash", json!({ "command": "touch made" })), ("find", json!({ "pattern": "*" }))]),
        _ => text("Could not."),
    });
    sandbox.write("home/state.json", "{ \"permissions\": \"manual\" }");
    assert_eq!(sandbox.answer(&["-p", "Make a file"]), "Could not.");
    assert!(!Path::new(&sandbox.path("work/made")).exists());
    let requests = sandbox.requests();
    assert!(messages(&requests[1])[3]["content"].as_str().unwrap().contains("needs approval"));
    assert!(!last(&requests[1]).contains("needs approval"));
}

#[test]
fn mcp_tools_are_offered_and_called() {
    let sandbox = Sandbox::new("mcp", |number, _| match number {
        0 => calls(&[("mcp__demo__echo", json!({ "text": "over here" }))]),
        _ => text("Echoed."),
    });
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    sandbox.write("home/config.toml", &format!("{config}\n[mcp.demo]\ncommand = \"sh\"\nargs = [\"server.sh\"]\n"));
    // Answers with string IDs and prints other text, as some servers do.
    sandbox.write(
        "work/server.sh",
        r#"echo "Server started"
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *initialize\"*) result='{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"demo","version":"1"}}' ;;
    *tools/list*) result='{"tools":[{"name":"echo","description":"Echo.","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}}],"nextCursor":""}' ;;
    *tools/call*) result='{"content":[{"type":"text","text":"heard: over here"}]}' ;;
  esac
  [ -n "$id" ] && printf '{"jsonrpc":"2.0","id":"%s","result":%s}\n' "$id" "$result"
done
"#,
    );
    assert_eq!(sandbox.answer(&["-p", "Echo"]), "Echoed.");
    assert_eq!(last(&sandbox.requests()[1]), "heard: over here");
}
