use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::sandbox::{Reply, Sandbox, calls, last, messages, text, wait_until};

#[test]
fn text_that_a_server_turned_into_json_does_not_spoil_a_file() {
    let sandbox = Sandbox::new("values", |number, _| match number {
        0 => calls(&[
            ("write", json!({ "path": "package.json", "content": { "name": "x", "files": [1] } })),
            ("edit", json!("{\"path\":\"version\",\"edits\":[{\"old_text\":3.10,\"new_text\":3.12}]}")),
            ("bash", json!({ "command": ["touch", "made"] })),
        ]),
        _ => text("Done."),
    });
    sandbox.write("work/version", "python = 3.10\n");
    sandbox.answer(&["-p", "Go"]);

    let read = |name: &str| std::fs::read_to_string(sandbox.path("work").join(name)).unwrap();
    assert_eq!(read("package.json"), "{\n  \"name\": \"x\",\n  \"files\": [\n    1\n  ]\n}");
    assert_eq!(read("version"), "python = 3.10\n");
    let requests = sandbox.requests();
    for result in &messages(&requests[1])[4..] {
        assert!(result["content"].as_str().unwrap().contains("expected a string. Received: "), "{result}");
    }
}

/// A limit for the size of files stands for a full disk.
#[test]
fn a_file_keeps_its_content_when_a_change_cannot_be_written() {
    use std::os::unix::process::CommandExt;

    let sandbox = Sandbox::new("full", |number, _| match number {
        0 => calls(&[("edit", json!({ "path": "notes", "edits": [{ "old_text": "start", "new_text": "begin" }] }))]),
        _ => text("Done."),
    });
    let old = "start".to_string() + &" word".repeat(20_000);
    sandbox.write("work/notes", &old);
    let mut command = sandbox.command(&["-p", "Go"]);
    let limit = || {
        let size = libc::rlimit { rlim_cur: 48 * 1024, rlim_max: 48 * 1024 };
        unsafe { libc::signal(libc::SIGXFSZ, libc::SIG_IGN) };
        if unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &size) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    };
    assert!(unsafe { command.pre_exec(limit) }.output().unwrap().status.success());

    let requests = sandbox.requests();
    assert!(last(&requests[1]).starts_with("Cannot write notes: "), "{}", last(&requests[1]));
    assert!(std::fs::read_to_string(sandbox.path("work/notes")).unwrap() == old);
}

#[test]
fn results_do_not_claim_what_did_not_happen() {
    let redraw = "for i in $(seq 20000); do printf 'progress %s\\r' $i; done; echo; echo done";
    let sandbox = Sandbox::new("claims", move |number, _| match number {
        0 => calls(&[("write", json!({ "path": "new/", "content": "x" })), ("bash", json!({ "command": redraw }))]),
        _ => text("Done."),
    });
    sandbox.answer(&["-p", "Go"]);

    let requests = sandbox.requests();
    let results: Vec<&str> = messages(&requests[1])[3..].iter().map(|message| message["content"].as_str().unwrap()).collect();
    assert!(results[0].starts_with("new/ is a folder.") && !sandbox.path("work/new").exists(), "{}", results[0]);
    assert!(results[1].starts_with("progress 20000\ndone\n\n[Only the end of the output is shown. Full output: "), "{}", results[1]);
}

#[test]
fn searches_skip_ignored_files_and_pipes() {
    let sandbox = Sandbox::new("search", |number, _| match number {
        0 => calls(&[
            ("find", json!({ "pattern": "**/*" })),
            ("grep", json!({ "pattern": "word", "glob": "*", "ignore_case": null })),
            ("find", json!({ "pattern": "*.js", "path": "modules" })),
            ("find", json!({ "pattern": "*.js", "path": "link" })),
        ]),
        _ => text("Done."),
    });
    std::fs::create_dir_all(sandbox.path("work/.git")).unwrap();
    std::fs::create_dir_all(sandbox.path("work/modules")).unwrap();
    for (path, text) in
        [(".git/HEAD", "word"), (".gitignore", "modules\n*.log\n"), ("a.js", "word"), ("a.log", "word"), ("modules/b.js", "word")]
    {
        sandbox.write(&format!("work/{path}"), text);
    }
    std::os::unix::fs::symlink("modules", sandbox.path("work/link")).unwrap();
    // Reading a pipe that nobody writes to would never end.
    assert!(Command::new("mkfifo").arg(sandbox.path("work/pipe")).status().unwrap().success());
    sandbox.answer(&["-p", "Look"]);

    let requests = sandbox.requests();
    let results: Vec<&str> = messages(&requests[1])[3..].iter().map(|message| message["content"].as_str().unwrap()).collect();
    assert_eq!(results, [".gitignore\na.js\nlink\npipe", "a.js:1:word", "modules/b.js", "link/b.js"]);
}

#[test]
fn a_path_that_cannot_be_read_is_an_error() {
    let sandbox = Sandbox::new("unreadable", |number, _| match number {
        0 => calls(&[
            ("read", json!({ "path": "closed" })),
            ("grep", json!({ "pattern": "word", "path": "closed" })),
            ("grep", json!({ "pattern": "word", "path": "closed/in" })),
            ("grep", json!({ "pattern": "word", "path": "auth.log" })),
            ("find", json!({ "pattern": "*", "path": "closed" })),
        ]),
        _ => text("Done."),
    });
    std::fs::create_dir(sandbox.path("work/closed")).unwrap();
    sandbox.write("work/auth.log", "word");
    let set_mode = |path: &str, mode: u32| std::fs::set_permissions(sandbox.path(path), PermissionsExt::from_mode(mode)).unwrap();
    set_mode("work/closed", 0);
    set_mode("work/auth.log", 0);
    // Nothing is closed for root.
    let is_root = std::fs::read_dir(sandbox.path("work/closed")).is_ok();
    sandbox.answer(&["-p", "Look"]);
    set_mode("work/closed", 0o700);

    let requests = sandbox.requests();
    for (result, name) in messages(&requests[1])[3..].iter().zip(["closed", "closed", "closed/in", "auth.log", "closed"]) {
        let result = result["content"].as_str().unwrap();
        assert!(is_root || result.contains(&format!("{name}: Permission denied")), "{result}");
    }
}

#[test]
fn commands_of_one_response_run_together() {
    // Each command waits for the other, so they only end when both run.
    let wait = |own: &str, other: &str| {
        let command = format!("touch {own}; while [ ! -e {other} ]; do sleep 0.02; done; echo {own}");
        json!({ "description": "Wait.", "command": command, "timeout": 5 })
    };
    let sandbox = Sandbox::new("parallel", move |number, _| match number {
        0 => calls(&[("bash", wait("a", "b")), ("bash", wait("b", "a"))]),
        _ => text("Done."),
    });
    sandbox.answer(&["-p", "Wait"]);
    let requests = sandbox.requests();
    let results: Vec<&str> = messages(&requests[1])[3..].iter().map(|message| message["content"].as_str().unwrap()).collect();
    assert_eq!(results, ["a", "b"]);
}

#[test]
fn background_children_end_with_their_command() {
    // With `set -m`, a child has a process group of its own, as `timeout` gives it to its command.
    let sleep = |options: &str, pid: &str| format!("{options} sleep 300 > /dev/null 2>&1 & echo $! > {pid}; echo started");
    let (same, own) = (json!({ "command": sleep("", "same") }), json!({ "command": sleep("set -m;", "own") }));
    let late = json!({ "command": sleep("set -m;", "late") + "; wait", "timeout": 1 });
    let sandbox = Sandbox::new("children", move |number, _| match number {
        0 => calls(&[("bash", same.clone()), ("bash", own.clone()), ("bash", late.clone())]),
        _ => text("Done."),
    });
    assert_eq!(sandbox.answer(&["-p", "Start it"]), "Done.");

    for name in ["same", "own", "late"] {
        let pid = std::fs::read_to_string(sandbox.path("work").join(name)).unwrap();
        // In a container, an ended process can stay as a zombie.
        let state = Command::new("ps").args(["-o", "stat=", "-p", pid.trim()]).output().unwrap().stdout;
        assert!(state.is_empty() || state.starts_with(b"Z"), "{name}: {}", String::from_utf8_lossy(&state));
    }
    let requests = sandbox.requests();
    let results: Vec<&str> = messages(&requests[1])[3..].iter().map(|message| message["content"].as_str().unwrap()).collect();
    let stopped = "started\n\n[Processes that this command left in the background were stopped when it ended.]";
    assert_eq!(results, [stopped, stopped, "started\n\nTimed out after 1 second."]);
}

#[test]
fn an_interrupted_call_is_stored_as_stopped() {
    let sandbox = Sandbox::new("interrupted", |_, _| calls(&[("bash", json!({ "command": "touch started; sleep 60" }))]));
    let mut child = sandbox.command(&["-p", "Wait"]).stderr(Stdio::null()).spawn().unwrap();
    wait_until(&mut child, || sandbox.path("work/started").exists());
    assert!(Command::new("kill").arg(child.id().to_string()).status().unwrap().success());
    child.wait().unwrap();
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    assert!(session.contains("\"status\":\"stopped\""), "{session}");
}

/// In a container, sai or a program that never collects can be the parent of ended processes.
#[test]
#[cfg(target_os = "linux")]
fn an_ended_process_that_nobody_collects_does_not_count_as_running() {
    use std::os::unix::process::CommandExt;

    let sandbox = Sandbox::new("zombies", |number, _| match number {
        0 => calls(&[("bash", json!({ "command": "(sleep 0.05 &); echo started; sleep 0.3" }))]),
        _ => text("Done."),
    });
    let mut command = sandbox.command(&["-p", "Start it"]);
    let adopt = || if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) };
    assert!(unsafe { command.pre_exec(adopt) }.output().unwrap().status.success());
    assert_eq!(last(&sandbox.requests()[1]), "started");
}

#[test]
fn the_nearest_skill_with_a_name_is_used() {
    let sandbox = Sandbox::new("skills", |_, _| text("Hello."));
    for (folder, name) in [
        ("home/skills", "both"),
        ("home/skills", "global"),
        ("work/.agents/skills", "both"),
        ("work/.agents/skills", "parent"),
        ("work/src/.sai/skills", "parent"),
    ] {
        let path = format!("{folder}/{name}");
        std::fs::create_dir_all(sandbox.path(&path)).unwrap();
        sandbox.write(&format!("{path}/SKILL.md"), &format!("---\ndescription: From {folder}\n---\nText"));
    }
    sandbox.write("input", "And Bob.");
    let input = std::fs::File::open(sandbox.path("input")).unwrap();
    sandbox.command(&["-p", "/skill:both Greet Ann."]).current_dir(sandbox.path("work/src")).stdin(input).output().unwrap();

    let requests = sandbox.requests();
    let system = messages(&requests[0])[0]["content"].as_str().unwrap();
    let found: Vec<&str> = system.lines().filter_map(|line| line.split_once("): From ")).map(|(_, folder)| folder).collect();
    assert_eq!(found, ["work/.agents/skills", "home/skills", "work/src/.sai/skills"]);
    assert!(system.contains("\n- coding (") && !system.contains("# Algorithm Design"), "{system}");
    // Print mode has no background tasks.
    assert!(!system.contains("bg_process"), "{system}");
    let prompt = last(&requests[0]);
    assert!(prompt.starts_with("Follow this skill.") && prompt.contains("work/.agents/skills/both"), "{prompt}");
    assert!(prompt.ends_with("Text\n</skill>\n\nGreet Ann.\n\nAnd Bob."), "{prompt}");

    sandbox.answer(&["-p", " /skill:both stays text"]);
    assert_eq!(last(&sandbox.requests()[1]), "/skill:both stays text");

    // It comes with sai, until the user has one with this name.
    sandbox.answer(&["-p", "/skill:coding Sort it."]);
    assert!(last(&sandbox.requests()[2]).contains("# Algorithm Design"));
    std::fs::create_dir_all(sandbox.path("home/skills/coding")).unwrap();
    sandbox.write("home/skills/coding/SKILL.md", "---\ndescription: Mine\n---\nTabs only.");
    sandbox.answer(&["-p", "/skill:coding Sort it."]);
    assert!(last(&sandbox.requests()[3]).contains("Tabs only."));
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
    assert_eq!(sandbox.usage().len(), requests.len());
    let own = requests.iter().find(|request| last(request) == "Find it").unwrap();
    assert!(own["tools"].as_array().unwrap().iter().all(|tool| tool["function"]["name"] != "subagent"));
}

#[test]
fn a_subagent_that_is_stopped_before_its_turn_says_so() {
    let start = ("subagent", json!({ "action": "start", "title": "Wait", "task": "Wait" }));
    let sandbox = Sandbox::new("queued", move |_, request| match last(request) {
        "Go" => calls(&vec![start.clone(); 5]),
        "Wait" => calls(&[("bash", json!({ "command": "until [ -e go ]; do sleep 0.05; done" }))]),
        content if content.starts_with("Started subagent") => {
            let id = content.split_once(" with ID ").unwrap().1.split_once('.').unwrap().0;
            calls(&[("subagent", json!({ "action": "stop", "id": id })), ("bash", json!({ "command": "echo stopped; touch go" }))])
        }
        _ => text("Done."),
    });
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Done.");

    let requests = sandbox.requests();
    let results: String = requests.iter().map(last).filter(|content| content.starts_with("Results of subagents")).collect();
    assert_eq!(results.matches("status=\"completed\"").count(), 4, "{results}");
    assert!(results.contains("status=\"stopped\">\nIt was stopped before it started.\n</subagent>"), "{results}");
}

#[test]
fn a_failed_run_does_not_wait_for_subagents() {
    let sandbox = Sandbox::new("failed", |_, request| match last(request) {
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Wait", "task": "Wait" }))]),
        "Wait" => calls(&[("bash", json!({ "command": "sleep 300" }))]),
        _ => Reply::Error(400, "No such option"),
    });
    let start = Instant::now();
    let output = sandbox.sai(&["-p", "Go"]);
    assert!(start.elapsed() < Duration::from_secs(60));
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("No such option"));
}
