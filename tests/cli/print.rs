use std::io::Write;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::sandbox::{Reply, Sandbox, calls, last, messages, text};

#[test]
fn print_mode_waits_only_for_lists_of_models_that_it_needs() {
    let sandbox = Sandbox::new("lists", |_, _| text("Done."));
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    sandbox.write("home/config.toml", &format!("{config}[providers.other]\nbase_url = \"http://{}/v1\"\n", other.local_addr().unwrap()));

    // The other server says nothing before the model was asked.
    let requests = sandbox.requests.clone();
    let has_waited = std::thread::spawn(move || {
        let (mut stream, _) = other.accept().unwrap();
        let start = Instant::now();
        while requests.lock().unwrap().is_empty() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        stream.write_all(b"HTTP/1.1 500 x\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").unwrap();
        requests.lock().unwrap().is_empty()
    });
    let output = sandbox.sai(&["-p", "-m", "mock/m", "Hello"]);
    assert!(!has_waited.join().unwrap());
    assert_eq!(output.stdout, b"Done.\n");
    // Its problem is named all the same.
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("Cannot list the models of other."), "{error}");
}

#[test]
fn print_mode_refuses_calls_that_need_approval() {
    let sandbox = Sandbox::new("permissions", |number, _| match number {
        0 | 2 => calls(&[("bash", json!({ "command": "touch made" })), ("find", json!({ "pattern": "*" }))]),
        _ => text("Finished."),
    });
    sandbox.write("home/state.json", "{ \"permissions\": \"manual\" }");
    assert_eq!(sandbox.answer(&["-p", "Make a file"]), "Finished.");
    assert!(!Path::new(&sandbox.path("work/made")).exists());
    let requests = sandbox.requests();
    assert!(messages(&requests[1])[3]["content"].as_str().unwrap().contains("needs approval"));
    assert!(!last(&requests[1]).contains("needs approval"));

    sandbox.answer(&["-p", "Make a file", "--permissions", "yolo"]);
    assert!(Path::new(&sandbox.path("work/made")).exists());
    let output = sandbox.sai(&["-p", "Make a file", "--permissions", "none"]);
    assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains("yolo, manual and auto"));
}

#[test]
fn a_call_that_nobody_has_judged_does_not_count_as_rejected() {
    let sandbox = Sandbox::new("judged", |_, request| {
        if messages(request)[0]["content"].as_str().unwrap().starts_with("You are the safety check") {
            let is_safe = !last(request).rsplit("pending_call\"").next().unwrap().contains("risky");
            return text(&json!({ "allow": is_safe, "reason": "" }).to_string());
        }
        match messages(request).iter().filter(|message| message["role"] == "tool").count() {
            0 => calls(&[("write", json!({ "path": "codes", "content": "x".repeat(20_000) }))]),
            1 => calls(&[("bash", json!({ "command": "touch risky" }))]),
            2 => calls(&[("write", json!({ "path": "codes", "content": "x" }))]),
            _ => text("Finished."),
        }
    });
    assert_eq!(sandbox.answer(&["-p", "Write the codes", "--permissions", "auto"]), "Finished.");
    let requests = sandbox.requests();
    let check = requests.iter().rev().find(|request| request["response_format"].is_object()).unwrap();
    let outcomes: Vec<_> = last(check).lines().filter_map(|line| line.trim().strip_prefix("\"outcome\": ")).collect();
    assert_eq!(outcomes, ["\"not_run\"", "\"rejected\""]);
    assert!(sandbox.path("work/codes").exists() && !sandbox.path("work/risky").exists());
}

#[test]
fn a_closed_pipe_and_a_signal_end_print_mode_quietly() {
    let sandbox = Sandbox::new("pipes", |_, request| {
        std::thread::sleep(std::time::Duration::from_secs(if last(request) == "Wait" { 60 } else { 0 }));
        text("Hello.")
    });
    let mut closed = sandbox.command(&["-p", "Hello"]);
    let mut child = closed.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    assert_eq!((output.status.code(), String::from_utf8(output.stderr).unwrap()), (Some(0), String::new()));

    let mut child = sandbox.command(&["-p", "Wait"]).stderr(Stdio::null()).spawn().unwrap();
    while sandbox.requests().len() < 2 {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(Command::new("kill").arg(child.id().to_string()).status().unwrap().success());
    assert_eq!(child.wait().unwrap().code(), Some(143));
}

#[test]
fn an_empty_answer_is_not_replaced_by_an_earlier_one() {
    let sandbox = Sandbox::new("empty", |_, request| {
        let empty = Reply::Stream(vec![json!({ "reasoning_content": "Hm." })], "length");
        match last(request) {
            "First" => text("An answer."),
            "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Look" }))]),
            "Look" => Reply::Stream(
                vec![
                    json!({ "content": "I will look." }),
                    json!({ "tool_calls": [{ "index": 0, "id": "a", "function": { "name": "find", "arguments": "{\"pattern\":\"*\"}" } }] }),
                ],
                "tool_calls",
            ),
            content if content.starts_with("Started") => text("Waiting."),
            content if content.starts_with("Results") => text("Reported."),
            _ => empty,
        }
    });
    sandbox.answer(&["-p", "First"]);
    let output = sandbox.sai(&["-c", "-p", "Second"]);
    assert!(!output.status.success() && output.stdout.trim_ascii().is_empty());

    assert_eq!(sandbox.answer(&["-p", "Go"]), "Reported.");
    assert!(last(sandbox.requests().last().unwrap()).contains("status=\"incomplete\""));
}
