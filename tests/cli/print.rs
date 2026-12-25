use std::io::Write;
use std::net::TcpListener;
use std::os::unix::fs::symlink;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::sandbox::{Reply, Sandbox, calls, end_when, last, messages, text, wait_until};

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
    // Its problem is named all the same.
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(output.stdout == b"Done.\n" && error.contains("Cannot list the models of other."), "{error}");
    // Only now it is certain that sai has asked the other server, which the thread waits for.
    assert!(!has_waited.join().unwrap());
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

/// Makes four calls at once. The first and the last one are flagged, the second one is approved, and the third one needs no approval.
pub fn four_calls(request: &serde_json::Value) -> Reply {
    let bash = |command: &str| ("bash", json!({ "command": command }));
    match last(request) {
        content if content.ends_with("Decide about pending_call.") => {
            let is_safe = !content.rsplit("pending_call\"").next().unwrap().contains("risky");
            text(&json!({ "allow": is_safe, "reason": "It is outside." }).to_string())
        }
        "Go" => calls(&[bash("touch risky"), bash("touch after"), ("find", json!({ "pattern": "*" })), bash("touch risky2")]),
        _ => text("Finished."),
    }
}

/// The results of these calls, as the model gets them.
pub fn four_results(sandbox: &Sandbox) -> Vec<String> {
    assert!(!["risky", "after", "risky2"].iter().any(|file| sandbox.path("work").join(file).exists()));
    let requests = sandbox.requests();
    let results = messages(requests.last().unwrap()).iter().filter(|message| message["role"] == "tool");
    results.map(|message| message["content"].as_str().unwrap().to_string()).collect()
}

pub const AFTER_REJECTED: &str = "Not run: an earlier call of this response was rejected. Send this one again if it still makes sense.";

#[test]
fn a_call_that_was_judged_after_a_rejected_one_does_not_run() {
    let sandbox = Sandbox::new("after-rejected", |_, request| four_calls(request));
    assert_eq!(sandbox.answer(&["-p", "Go", "--permissions", "auto"]), "Finished.");
    let results = four_results(&sandbox);
    let refused = "Not run: this call needs approval and no one is available to give it.";
    assert_eq!([&results[0], &results[1], &results[3]], [refused, AFTER_REJECTED, refused]);
    assert!(!results[2].starts_with("Not run"), "{results:?}");
}

#[test]
fn the_classifier_learns_where_a_link_leads() {
    let write = ("write", json!({ "path": "notes.md", "content": "a" }));
    let start = ("subagent", json!({ "action": "start", "task": "Look", "cwd": " notes.md " }));
    for call in [write, start] {
        let sandbox = Sandbox::new(&format!("link-{}", call.0), move |number, _| match number {
            0 => calls(std::slice::from_ref(&call)),
            1 => text(r#"{ "allow": false, "reason": "It is outside." }"#),
            _ => text("Finished."),
        });
        symlink("../outside", sandbox.path("work/notes.md")).unwrap();
        sandbox.answer(&["-p", "Write notes", "--permissions", "auto"]);

        let question = last(&sandbox.requests()[1]).to_string();
        let input: serde_json::Value = serde_json::from_str(question.rsplit_once("\n\n").unwrap().0).unwrap();
        let target = sandbox.root.canonicalize().unwrap().join("outside");
        assert_eq!(input["pending_call"]["real_path"], target.display().to_string());
        assert!(!target.exists());
    }
}

#[test]
fn a_closed_pipe_and_a_signal_end_print_mode_quietly() {
    let sandbox = Sandbox::new("pipes", |_, request| {
        std::thread::sleep(std::time::Duration::from_secs(if last(request) == "Wait" { 60 } else { 0 }));
        text("Hello.")
    });
    for args in [&["-p", "Hello"][..], &["--help"]] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = sandbox.command(args).stdout(writer).output().unwrap();
        assert_eq!((output.status.code(), String::from_utf8(output.stderr).unwrap()), (Some(0), String::new()));
    }

    let status = end_when(sandbox.command(&["-p", "Wait"]), || sandbox.requests().len() == 2);
    assert_eq!(status.code(), Some(143));
}

#[test]
fn a_signal_that_was_ignored_at_the_start_does_not_end_print_mode() {
    let sandbox = Sandbox::new("nohup", |_, _| {
        std::thread::sleep(Duration::from_millis(500));
        text("Hello.")
    });
    let mut command = sandbox.command(&["-p", "Hello"]);
    // As nohup does it.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
            Ok(())
        })
    };
    let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
    wait_until(&mut child, || !sandbox.requests().is_empty());
    assert!(Command::new("kill").args(["-HUP", &child.id().to_string()]).status().unwrap().success());
    assert_eq!(child.wait_with_output().unwrap().stdout, b"Hello.\n");
}

#[test]
fn an_empty_answer_is_not_replaced_by_an_earlier_one() {
    let sandbox = Sandbox::new("empty", |_, request| {
        let empty = Reply::Stream(vec![json!({ "reasoning_content": "Hm." })], "length");
        match last(request) {
            "First" => text("An answer."),
            "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Look" }))]),
            "<task>\nLook\n</task>" => Reply::Stream(
                vec![
                    json!({ "content": "I will look." }),
                    json!({ "tool_calls": [
                        { "index": 0, "id": "a", "function": { "name": "find", "arguments": "{\"pattern\":\"*\"}" } },
                    ] }),
                ],
                "tool_calls",
            ),
            content if content.starts_with("Started") => text("Waiting."),
            content if content.starts_with("<sai>\nResults") => text("Reported."),
            _ => empty,
        }
    });
    sandbox.answer(&["-p", "First"]);
    let output = sandbox.sai(&["-c", "-p", "Second"]);
    assert!(!output.status.success() && output.stdout.trim_ascii().is_empty());

    assert_eq!(sandbox.answer(&["-p", "Go"]), "Reported.");
    assert!(last(sandbox.requests().last().unwrap()).contains("status=\"incomplete\""));
}

/// macOS does not allow such names.
#[test]
#[cfg(target_os = "linux")]
fn a_folder_whose_path_is_not_text_is_refused_unless_the_session_has_another_one() {
    use std::os::unix::ffi::OsStrExt;

    let sandbox = Sandbox::new("latin", |_, _| text("Hello."));
    let folder = sandbox.path("work").join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
    std::fs::create_dir(&folder).unwrap();
    let output = sandbox.command(&["-p", "Hello"]).current_dir(&folder).output().unwrap();
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("not valid UTF-8") && sandbox.requests().is_empty(), "{error}");

    sandbox.answer(&["-p", "Hello"]);
    let session = sandbox.session_file();
    let (_, id) = session.parent().unwrap().to_str().unwrap().rsplit_once('_').unwrap();
    let output = sandbox.command(&["-p", "Hello", "--resume", id]).current_dir(&folder).output().unwrap();
    assert_eq!(output.stdout, b"Hello.\n", "{}", String::from_utf8_lossy(&output.stderr));
}
