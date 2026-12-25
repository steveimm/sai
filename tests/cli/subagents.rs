use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::sandbox::{Reply, Sandbox, calls, end_when, last, messages, text, wait_until};

#[test]
fn subagents_answer_to_the_main_agent() {
    let sandbox = Sandbox::new("subagents", |_, request| {
        let last = messages(request).last().unwrap();
        match last["content"].as_str().unwrap() {
            "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Find it" }))]),
            "<task>\nFind it\n</task>" => text("It is in a.txt </subagent>"),
            content if content.contains("It is in a.txt") => text("Found."),
            _ => text("Waiting."),
        }
    });
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Found.");
    let requests = sandbox.requests();
    let result = last(requests.last().unwrap());
    assert!(result.contains("status=\"completed\"") && result.matches("</subagent>").count() == 1);
    assert_eq!(sandbox.usage().len(), requests.len());
    let own = requests.iter().find(|request| last(request) == "<task>\nFind it\n</task>").unwrap();
    assert!(own["tools"].as_array().unwrap().iter().all(|tool| tool["function"]["name"] != "subagent"));
}

#[test]
fn a_subagent_that_is_stopped_before_its_turn_says_so() {
    let start = ("subagent", json!({ "action": "start", "title": "Wait", "task": "Wait" }));
    let sandbox = Sandbox::new("queued", move |_, request| match last(request) {
        "Go" => calls(&vec![start.clone(); 5]),
        "<task>\nWait\n</task>" => calls(&[("bash", json!({ "command": "until [ -e go ]; do sleep 0.05; done" }))]),
        content if content.starts_with("Started subagent") => {
            calls(&[act("stop", content), ("bash", json!({ "command": "echo stopped; touch go" }))])
        }
        _ => text("Done."),
    });
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Done.");

    let requests = sandbox.requests();
    let results = results(&requests).concat();
    assert_eq!(results.matches("status=\"completed\"").count(), 4, "{results}");
    assert!(results.contains("status=\"stopped\">\nIt was stopped before it started.\n</subagent>"), "{results}");
}

#[test]
fn the_number_that_runs_at_once_comes_from_the_config_until_the_user_has_chosen_one() {
    let start = ("subagent", json!({ "action": "start", "title": "Wait", "task": "Wait" }));
    let sandbox = Sandbox::new("limit", move |_, request| match last(request) {
        "Go" => calls(&[start.clone(), start.clone(), start.clone(), ("subagent", json!({ "action": "list" }))]),
        "<task>\nWait\n</task>" => calls(&[("bash", json!({ "command": "until [ -e go ]; do sleep 0.05; done" }))]),
        content if content.contains("max_running") => calls(&[("bash", json!({ "command": "touch go" }))]),
        _ => text("Done."),
    });
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    sandbox.write("home/config.toml", &format!("max_subagents = 2\n{config}"));

    let mut seen = 0;
    let mut running = || {
        let _ = std::fs::remove_file(sandbox.path("work/go"));
        assert_eq!(sandbox.answer(&["-p", "Go"]), "Done.");
        let requests = sandbox.requests().split_off(seen);
        seen += requests.len();
        let completed = results(&requests).concat().matches("status=\"completed\"").count();
        let list = requests.iter().map(last).find(|content| content.contains("max_running")).unwrap();
        let list: Value = serde_json::from_str(list).unwrap();
        let statuses = list["subagents"].as_array().unwrap().iter().filter(|subagent| subagent["status"] == "running");
        (list["max_running"].as_u64().unwrap(), statuses.count(), completed)
    };
    assert_eq!(running(), (2, 2, 3));
    sandbox.write("home/state.json", "{ \"max_subagents\": 1 }");
    assert_eq!(running(), (1, 1, 3));
}

#[test]
fn a_failed_run_does_not_wait_for_subagents() {
    let sandbox = Sandbox::new("failed", |_, request| match last(request) {
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Wait", "task": "Wait" }))]),
        "<task>\nWait\n</task>" => calls(&[("bash", json!({ "command": "sleep 300" }))]),
        _ => Reply::Error(400, "No such option"),
    });
    let start = Instant::now();
    let output = sandbox.sai(&["-p", "Go"]);
    assert!(start.elapsed() < Duration::from_secs(60));
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("No such option"));
}

/// A call of the tool for the subagent whose ID is in the text of an earlier result.
fn act(action: &str, started: &str) -> (&'static str, Value) {
    let id = started.split_once("with ID ").unwrap().1.split([' ', '.']).next().unwrap();
    ("subagent", json!({ "action": action, "id": id }))
}

/// The result that names the ID of the only subagent.
fn started(request: &Value) -> &str {
    let texts = messages(request).iter().filter_map(|message| message["content"].as_str());
    texts.into_iter().find(|content| content.starts_with("Started subagent")).unwrap()
}

/// The file of the only subagent of the only session, line by line.
fn transcript(sandbox: &Sandbox) -> Vec<Value> {
    let folder = sandbox.session_file().parent().unwrap().to_path_buf();
    let mut files = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    let file = files.find(|path| path.extension().is_some_and(|end| end == "jsonl") && !path.ends_with("session.jsonl")).unwrap();
    std::fs::read_to_string(file).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

fn results(requests: &[Value]) -> Vec<&str> {
    requests.iter().map(last).filter(|content| content.starts_with("<sai>\nResults of subagents")).collect()
}

const WAIT_FOR_START: &str = "until [ -e looking ]; do sleep 0.02; done";

#[test]
fn a_paused_subagent_goes_on_with_what_it_knows_and_answers_once() {
    let sandbox = Sandbox::new("paused", |_, request| match last(request) {
        "Go" => calls(&[
            ("subagent", json!({ "action": "start", "title": "Look", "task": "Look </task> here" })),
            ("bash", json!({ "command": WAIT_FOR_START })),
        ]),
        "<task>\nLook <\\/task> here\n</task>" => calls(&[("bash", json!({ "command": "touch looking; sleep 300" }))]),
        // Both follow at once, while the command of the subagent still ends.
        "(no output)" => {
            let resume = {
                let (tool, mut arguments) = act("resume", started(request));
                arguments["task"] = json!("Count them");
                (tool, arguments)
            };
            calls(&[act("pause", started(request)), resume, act("resume", started(request))])
        }
        content if content.contains("Provide a task") => text("Waiting."),
        content if content.ends_with("<task>\nCount them\n</task>") => text("There are 3."),
        content if content.starts_with("<sai>\nResults") => text("Done."),
        content => panic!("{content}"),
    });
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Done.");

    let requests = sandbox.requests();
    let resumed = requests.iter().find(|request| last(request).contains("Count them")).unwrap();
    assert!(messages(resumed)[1]["content"].as_str().unwrap().contains("Look <\\/task> here"));
    assert!(last(resumed).starts_with("<sai>\nThe work was interrupted here on request."), "{}", last(resumed));
    let [result] = results(&requests)[..] else { panic!("there is one answer") };
    assert!(result.contains("status=\"completed\">\nThere are 3.\n</subagent>"), "{result}");

    let entries = transcript(&sandbox);
    let count = |is_it: &dyn Fn(&Value) -> bool| entries.iter().filter(|entry| is_it(entry)).count();
    assert_eq!(count(&|entry| entry["type"] == "session"), 1);
    assert_eq!(count(&|entry| entry["role"] == "task"), 2);
    assert_eq!(count(&|entry| entry["type"] == "timing"), 2);
    assert_eq!(count(&|entry| entry["role"] == "assistant"), 2);
}

#[test]
fn the_main_agent_steers_a_subagent_that_runs() {
    let sandbox = Sandbox::new("steered", |_, request| match last(request) {
        "Go" => calls(&[
            ("subagent", json!({ "action": "start", "title": "Look", "task": "Look" })),
            ("bash", json!({ "command": WAIT_FOR_START })),
        ]),
        "<task>\nLook\n</task>" => {
            let command = "touch looking; for _ in $(seq 200); do [ -e go ] && echo looked && exit; sleep 0.05; done";
            calls(&[("bash", json!({ "command": command }))])
        }
        "(no output)" => {
            let (tool, mut arguments) = act("resume", started(request));
            arguments["task"] = json!("Only in src");
            calls(&[(tool, arguments), ("bash", json!({ "command": "touch go; echo steered" }))])
        }
        "<task>\nOnly in src\n</task>" => text("Nothing in src."),
        content if content.starts_with("<sai>\nResults") => text("Done."),
        _ => text("Waiting."),
    });
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Done.");

    let requests = sandbox.requests();
    let steered = requests.iter().find(|request| last(request).contains("Only in src")).unwrap();
    let before = &messages(steered)[messages(steered).len() - 2];
    assert_eq!(before["content"], "looked", "The command was not interrupted.");
    let [result] = results(&requests)[..] else { panic!("there is one answer") };
    assert!(result.contains("status=\"completed\">\nNothing in src."), "{result}");
    assert!(requests.iter().any(|request| {
        messages(request)
            .iter()
            .any(|message| message["content"].as_str().is_some_and(|content| content.contains("gets the task after its current calls")))
    }));
}

#[test]
fn a_subagent_that_has_ended_goes_on_and_an_earlier_answer_is_not_delivered_again() {
    let sandbox = Sandbox::new("again", |_, request| match last(request) {
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Look" }))]),
        "<task>\nLook\n</task>" => text("There are 3."),
        "<task>\nContinue where you stopped.\n</task>" if messages(request)[2]["content"] == "There are 3." => {
            Reply::Error(400, "No such option")
        }
        content if content.contains("There are 3.") => calls(&[act("resume", started(request))]),
        content if content.contains("status=\"failed\"") => text("It failed."),
        _ => text("Waiting."),
    });
    assert_eq!(sandbox.answer(&["-p", "Go"]), "It failed.");
    let requests = sandbox.requests();
    let [first, second] = results(&requests)[..] else { panic!("there are two answers") };
    assert!(first.contains("status=\"completed\""));
    assert!(second.contains("No such option") && second.contains("It gave no answer.") && !second.contains("There are 3."), "{second}");

    let entries = transcript(&sandbox);
    assert_eq!(entries.iter().filter(|entry| entry["role"] == "task").count(), 2);
    assert_eq!(entries.iter().filter(|entry| entry["type"] == "usage").count(), 2);
}

#[test]
fn print_mode_does_not_wait_for_a_paused_subagent() {
    let sandbox = Sandbox::new("left", |_, request| match last(request) {
        "Go" => calls(&[
            ("subagent", json!({ "action": "start", "title": "Look", "task": "Look" })),
            ("bash", json!({ "command": WAIT_FOR_START })),
        ]),
        "<task>\nLook\n</task>" => calls(&[("bash", json!({ "command": "touch looking; sleep 300" }))]),
        "(no output)" => calls(&[act("pause", started(request))]),
        content if content.starts_with("Paused subagent") => text("Paused."),
        content => panic!("{content}"),
    });
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Paused.");
    assert!(results(&sandbox.requests()).is_empty());
    // The main agent knows that it is paused, and nothing has ended.
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    assert!(!session.contains("The session was closed"), "{session}");
}

#[test]
fn a_paused_subagent_goes_on_after_a_restart_with_what_it_knows() {
    let sandbox = Sandbox::new("restarted", |_, request| match last(request) {
        "Go" => calls(&[
            ("subagent", json!({ "action": "start", "title": "Look", "task": "Look" })),
            ("bash", json!({ "command": WAIT_FOR_START })),
        ]),
        "<task>\nLook\n</task>" => calls(&[("bash", json!({ "command": "touch looking; sleep 300" }))]),
        "(no output)" => calls(&[act("pause", started(request))]),
        content if content.starts_with("Paused subagent") => text("Paused."),
        "Resume it" => {
            let (tool, mut arguments) = act("resume", started(request));
            arguments["task"] = json!("Count them");
            calls(&[("subagent", json!({ "action": "list" })), (tool, arguments)])
        }
        content if content.ends_with("<task>\nCount them\n</task>") => text("There are 3."),
        content if content.starts_with("<sai>\nResults") => text("Done."),
        "List" => calls(&[("subagent", json!({ "action": "list" }))]),
        _ => text("Waiting."),
    });
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Paused.");
    assert_eq!(sandbox.answer(&["-c", "-p", "Resume it"]), "Done.");
    sandbox.answer(&["-c", "-p", "List"]);

    let requests = sandbox.requests();
    let resumed = requests.iter().find(|request| last(request).contains("Count them")).unwrap();
    let [_, task, call, result, news] = messages(resumed) else { panic!("{resumed}") };
    assert_eq!((&task["content"], &call["tool_calls"][0]["id"]), (&json!("<task>\nLook\n</task>"), &result["tool_call_id"]));
    assert!(news["content"].as_str().unwrap().starts_with("<sai>\nThe work was interrupted here on request."), "{news}");
    let [result] = results(&requests)[..] else { panic!("there is one answer") };
    assert!(result.contains("status=\"completed\">\nThere are 3.\n</subagent>"), "{result}");

    let lists = requests.iter().flat_map(messages).filter_map(|message| message["content"].as_str());
    let lists = lists.filter(|content| content.contains("max_running")).map(|list| serde_json::from_str::<Value>(list).unwrap());
    let lists: Vec<String> =
        lists.map(|list| ["title", "model", "status"].map(|key| list["subagents"][0][key].to_string()).join(" ")).collect();
    assert_eq!(lists.first().unwrap(), "\"Look\" \"mock/m\" \"paused\"");
    assert_eq!(lists.last().unwrap(), "\"Look\" \"mock/m\" \"completed\"");
    assert_eq!(sandbox.usage().len(), requests.len());
}

/// Resumes all subagents that a note names as paused.
fn resume_paused(note: &str) -> Reply {
    let ids = note.lines().filter_map(|line| line.strip_prefix("- ")?.split_once(": "));
    calls(&ids.map(|(id, _)| ("subagent", json!({ "action": "resume", "id": id }))).collect::<Vec<_>>())
}

#[test]
fn a_crash_before_a_subagent_has_read_its_task_does_not_lose_it() {
    let compactions = AtomicUsize::new(0);
    let sandbox = Sandbox::new("unread", move |_, request| match last(request) {
        // The conversation is compacted before the task is read. The first time, that goes on until sai is killed.
        _ if request["tool_choice"] == "none" => {
            if compactions.fetch_add(1, Ordering::Relaxed) == 0 {
                std::thread::sleep(Duration::from_secs(60));
            }
            text("Summary of the work.")
        }
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Look" }))]),
        "<task>\nLook\n</task>" => {
            let choice = json!({ "message": { "content": "Found." }, "finish_reason": "stop" });
            let usage = json!({ "prompt_tokens": 30_000, "completion_tokens": 10 });
            Reply::Raw("application/json", json!({ "choices": [choice], "usage": usage }).to_string())
        }
        content if content.contains("\nFound.\n") => {
            let (tool, mut arguments) = act("resume", started(request));
            arguments["task"] = json!("Count them");
            calls(&[(tool, arguments)])
        }
        content if content.starts_with("<sai>\nThe session was opened again.") => resume_paused(content),
        content if content.ends_with("<task>\nContinue where you stopped.\n</task>") => text("There are 3."),
        content if content.starts_with("<sai>\nResults") => text("Done."),
        _ => text("Waiting."),
    });
    sandbox.configure("context_window = 32000");
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    sandbox.write("home/config.toml", &format!("{config}[compaction]\nkeep_tokens = 1\n"));
    let mut child = sandbox.command(&["-p", "Go"]).stdout(Stdio::null()).spawn().unwrap();
    wait_until(&mut child, || {
        let is_compacting = sandbox.requests().iter().any(|request| request["tool_choice"] == "none");
        is_compacting && std::fs::read_to_string(sandbox.session_file()).unwrap().contains(" goes on. Its answer will arrive")
    });
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(sandbox.answer(&["-c", "-p", "Hello?"]), "Done.");

    let requests = sandbox.requests();
    let resumed = requests.iter().find(|request| last(request).ends_with("Continue where you stopped.\n</task>")).unwrap();
    assert!(last(resumed).contains("<task>\nCount them\n</task>"), "{}", last(resumed));
    assert!(results(&requests).last().unwrap().contains("status=\"completed\">\nThere are 3."));
}

#[test]
fn after_a_crash_subagents_that_worked_or_waited_are_paused() {
    let start = |title: &str| ("subagent", json!({ "action": "start", "title": title, "task": title }));
    let sandbox = Sandbox::new("killed", move |_, request| match last(request) {
        "Go" => calls(&[start("Look"), start("Wait")]),
        "<task>\nLook\n</task>" => calls(&[("bash", json!({ "command": "touch looking; exec sleep 5" }))]),
        content if content.starts_with("<sai>\nThe session was opened again.") => resume_paused(content),
        content if content.ends_with("<task>\nContinue where you stopped.\n</task>") => text("Found."),
        content if content.starts_with("<sai>\nResults") => text("Done."),
        _ => text("Waiting."),
    });
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    sandbox.write("home/config.toml", &format!("max_subagents = 1\n{config}"));
    let mut child = sandbox.command(&["-p", "Go"]).stdout(Stdio::null()).spawn().unwrap();
    // The main agent has the IDs of both by then.
    wait_until(&mut child, || sandbox.path("work/looking").exists() && sandbox.requests().len() > 2);
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(sandbox.answer(&["-c", "-p", "Hello?"]), "Done.");

    let requests = sandbox.requests();
    let told = requests.iter().map(last).find(|content| content.starts_with("<sai>\nThe session was opened again.")).unwrap();
    assert!(told.contains(": Look\n- ") && told.contains(": Wait\nOne that was working may not have read"), "{told}");
    let resumed: Vec<&[Value]> = requests.iter().filter(|request| last(request).contains("Continue where")).map(messages).collect();
    let [looked, waited] = &resumed[..] else { panic!("{resumed:?}") };
    assert_eq!((looked.len(), &looked[1]["content"]), (5, &json!("<task>\nLook\n</task>")));
    assert_eq!(looked[3]["content"], "The call was interrupted and has no result.");
    // This one had not read its task.
    assert_eq!((waited.len(), &waited[1]["content"]), (2, &json!("<task>\nWait\n</task>\n\n<task>\nContinue where you stopped.\n</task>")));
    assert_eq!(results(&requests).concat().matches("status=\"completed\">\nFound.").count(), 2);
}

#[test]
fn each_branch_hears_of_a_subagent_that_was_paused_when_the_session_was_left() {
    let sandbox = Sandbox::new("left-running", |_, request| match last(request) {
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Look" }))]),
        "<task>\nLook\n</task>" => calls(&[("bash", json!({ "command": "touch looking; sleep 300" }))]),
        _ => text("Yes."),
    });
    let has_answered = || std::fs::read_to_string(sandbox.session_file()).unwrap().contains("Yes.");
    end_when(sandbox.command(&["-p", "Go"]), || sandbox.path("work/looking").exists() && has_answered());
    // What was told once is not told again when nothing has changed.
    sandbox.answer(&["-c", "-p", "Hello?"]);
    sandbox.answer(&["-c", "-p", "More?"]);
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    sandbox.go_to(session.lines().position(|line| line.contains("Started subagent")).unwrap());
    sandbox.answer(&["-c", "-p", "Other"]);

    let requests = sandbox.requests();
    let [.., hello, more, other] = &requests[..] else { panic!("{}", requests.len()) };
    let id = started(hello).split_once("with ID ").unwrap().1[..8].to_string();
    let paused = format!("These subagents are paused. Resume one with its ID, and it goes on with all it knows:\n- {id}: Look\n</sai>\n");
    assert_eq!(last(hello), format!("<sai>\nThe session was closed. {paused}\nHello?"));
    assert_eq!(last(more), "More?");
    let is_told = last(other).starts_with("<sai>\nNo background task runs any longer.");
    assert!(is_told && last(other).ends_with(&format!("\n{paused}\nOther")), "{}", last(other));
    assert!(results(&requests).is_empty());
}

#[test]
fn the_main_agent_can_look_at_what_a_subagent_does() {
    let sandbox = Sandbox::new("transcript", |_, request| match last(request) {
        "Go" => calls(&[
            ("subagent", json!({ "action": "start", "title": "Look", "task": "Look" })),
            ("bash", json!({ "command": WAIT_FOR_START })),
            ("subagent", json!({ "action": "list" })),
        ]),
        "<task>\nLook\n</task>" => {
            let command = "touch looking; for _ in $(seq 200); do [ -e go ] && exit; sleep 0.05; done";
            calls(&[("bash", json!({ "command": command }))])
        }
        content if content.contains("\"transcript\"") => {
            let list: Value = serde_json::from_str(content).unwrap();
            calls(&[("grep", json!({ "pattern": "touch looking", "path": list["subagents"][0]["transcript"] }))])
        }
        content if content.contains(".jsonl:") && content.contains("touch looking") => {
            calls(&[("bash", json!({ "command": "echo It looks.; touch go" }))])
        }
        "It looks." => text("Waiting."),
        _ => text("Done."),
    });
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Done.");
    assert!(sandbox.requests().iter().any(|request| last(request) == "It looks."));

    let line = |line: &str| line.find("touch looking").zip(line.find("\"reasoning\""));
    let folder = sandbox.session_file().parent().unwrap().to_path_buf();
    let files = std::fs::read_dir(folder).unwrap().map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap());
    let found: Vec<_> = files.flat_map(|text| text.lines().filter_map(line).collect::<Vec<_>>()).collect();
    assert!(found.iter().any(|(call, reasoning)| call < reasoning), "{found:?}");
}

#[test]
fn a_subagent_uses_the_model_and_the_effort_that_it_was_started_with() {
    let start = |more: Value| {
        let mut arguments = json!({ "action": "start", "title": "Look", "task": "Look" });
        arguments.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        ("subagent", arguments)
    };
    let sandbox = Sandbox::new("models", move |_, request| match last(request) {
        "Go" => calls(&[
            start(json!({})),
            start(json!({ "effort": "high" })),
            start(json!({ "model": "small", "effort": "" })),
            start(json!({ "model": "none" })),
            start(json!({ "effort": "max" })),
            start(json!({ "model": "plain", "effort": "low" })),
            ("subagent", json!({ "action": "list" })),
        ]),
        "<task>\nLook\n</task>" => text("Found."),
        _ => text("Done."),
    });
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    let many: String = (0..50).map(|number| format!(", {{ id = \"m{number}\" }}")).collect();
    let small = "{ id = \"small\", name = \"Small One\", effort = [\"low\", \"medium\"] }";
    let models = format!("{{ id = \"m\", effort = [\"low\", \"high\"] }}, {small}, {{ id = \"plain\" }}{many}");
    sandbox.write("home/config.toml", &format!("effort = \"low\"\n{}", config.replace("{ id = \"m\" }", &models)));
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Done.");

    let requests = sandbox.requests();
    let own = requests.iter().filter(|request| last(request).starts_with("<task>"));
    let mut used: Vec<_> =
        own.map(|request| [&request["model"], &request["reasoning_effort"]].map(|value| value.as_str().unwrap())).collect();
    used.sort();
    assert_eq!(used, [["m", "high"], ["m", "low"], ["small", "low"]]);

    let main = requests.iter().find(|request| last(request).starts_with("{")).unwrap();
    let results: Vec<&str> = messages(main)[3..].iter().map(|message| message["content"].as_str().unwrap()).collect();
    assert!(results[3].starts_with("There is no model named none. Available: mock/m, mock/small, "), "{}", results[3]);
    assert_eq!(results[4], "The model mock/m has no effort max. Available: low, high.");
    assert_eq!(results[5], "The model mock/plain has no effort levels.");
    let list: Value = serde_json::from_str(results[6]).unwrap();
    assert_eq!((&list["subagents"][1]["model"], &list["subagents"][1]["effort"]), (&json!("mock/m"), &json!("high")));
    assert_eq!(list["models"]["mock/small"], "Small One: effort low, medium");
    assert_eq!((list["models"].as_object().unwrap().len(), &list["models_left_out"]), (40, &json!(13)));
}

#[test]
fn a_subagent_works_in_the_folder_that_it_was_started_in() {
    let start = |cwd: &str| ("subagent", json!({ "action": "start", "title": "Look", "task": "Look", "cwd": cwd }));
    let sandbox = Sandbox::new("own-folder", move |_, request| match last(request) {
        content if content.ends_with("Decide about pending_call.") => text("{\"allow\": true, \"reason\": \"\"}"),
        "Go" => calls(&[start("gone"), start("a.txt"), start("../tree"), start("~/tree"), ("subagent", json!({ "action": "list" }))]),
        "<task>\nLook\n</task>" => calls(&[
            ("bash", json!({ "command": "pwd > b.txt" })),
            ("edit", json!({ "path": "a.txt", "edits": [{ "old_text": "old", "new_text": "new" }] })),
        ]),
        content if content.starts_with("<sai>\nResults") => text("Done."),
        _ => text("Waiting."),
    });
    let server = |name: &str| json!({ "mcpServers": { name: { "command": "false" } } }).to_string();
    for folder in ["work", "tree", "home/tree"] {
        std::fs::create_dir_all(sandbox.path(folder).join(".sai")).unwrap();
        sandbox.write(&format!("{folder}/AGENTS.md"), &format!("Rules of {folder}."));
        sandbox.write(&format!("{folder}/.sai/mcp.json"), &server(&format!("server-of-{}", folder.replace('/', "-"))));
        sandbox.write(&format!("{folder}/a.txt"), "old");
    }
    let output = sandbox.sai(&["-p", "Go", "--permissions", "auto"]);
    assert_eq!(output.stdout, b"Done.\n", "{}", String::from_utf8_lossy(&output.stderr));

    let read = |path: &str| std::fs::read_to_string(sandbox.path(path)).unwrap_or_default();
    assert_eq!((read("work/a.txt").as_str(), read("work/b.txt").as_str()), ("old", ""));
    let requests = sandbox.requests();
    for folder in ["tree", "home/tree"] {
        let path = sandbox.path(folder).canonicalize().unwrap().display().to_string();
        assert_eq!((read(&format!("{folder}/a.txt")), read(&format!("{folder}/b.txt"))), ("new".into(), format!("{path}\n")));
        // The classifier judges both calls with the folder of the subagent.
        let judged = requests.iter().map(last).filter(|content| content.ends_with("Decide about pending_call."));
        assert_eq!(judged.filter(|content| content.contains(&format!("\"cwd\": \"{path}\""))).count(), 2);

        // It has the instructions of its folder, and the servers of the main agent, which are the only ones that run.
        let system = format!("Working directory: {path}\n");
        let has_system = |request: &&Value| messages(request)[0]["content"].as_str().unwrap().contains(&system);
        let own = requests.iter().find(has_system).unwrap();
        let system = messages(own)[0]["content"].as_str().unwrap();
        assert!(system.contains(&format!("Rules of {folder}.")) && !system.contains("Rules of work."), "{system}");
        assert!(system.contains("- server-of-work\n") && !system.contains("- server-of-tree") && !system.contains("server-of-home"));
        assert_eq!(last(own), "<task>\nLook\n</task>", "It hears of no other servers.");
    }

    // It also judges the choice of each folder, but not the list.
    let is_choice = |content: &&str| content.rsplit("\"pending_call\"").next().unwrap().contains("\"tool\": \"subagent\"");
    assert_eq!(requests.iter().map(last).filter(|content| content.ends_with("Decide about pending_call.")).filter(is_choice).count(), 4);

    let main = requests.iter().find(|request| last(request).contains("max_running")).unwrap();
    let results: Vec<&str> = messages(main)[3..].iter().map(|message| message["content"].as_str().unwrap()).collect();
    assert!(results[0].starts_with("Cannot open ") && results[0].contains("/work/gone: No such file or directory"), "{}", results[0]);
    assert!(results[1].starts_with("Cannot open ") && results[1].contains("/work/a.txt: Not a directory"), "{}", results[1]);
    assert!(results[2].contains(&format!(" It works in {}. ", sandbox.path("tree").canonicalize().unwrap().display())), "{}", results[2]);
    let list: Value = serde_json::from_str(results[4]).unwrap();
    let folders: Vec<&Value> = list["subagents"].as_array().unwrap().iter().map(|subagent| &subagent["cwd"]).collect();
    assert_eq!(folders, [&json!(sandbox.path("tree").canonicalize().unwrap()), &json!(sandbox.path("home/tree").canonicalize().unwrap())]);
}

#[test]
fn only_a_subagent_with_a_folder_of_its_own_needs_approval() {
    let start = |cwd: Value| ("subagent", json!({ "action": "start", "title": "Look", "task": "Look", "cwd": cwd }));
    let sandbox = Sandbox::new("choice", move |_, request| match last(request) {
        "Go" => calls(&[start(json!("..")), start(json!(null)), start(json!(" "))]),
        "<task>\nLook\n</task>" => text("Found."),
        content if content.starts_with("<sai>\nResults") => text("Done."),
        _ => text("Waiting."),
    });
    assert_eq!(sandbox.answer(&["-p", "Go", "--permissions", "manual"]), "Done.");

    let requests = sandbox.requests();
    let main = requests.iter().find(|request| messages(request).len() > 4).unwrap();
    let results: Vec<&str> = messages(main)[3..6].iter().map(|message| message["content"].as_str().unwrap()).collect();
    assert_eq!(results[0], "Not run: this call needs approval and no one is available to give it.");
    assert!(results[1..].iter().all(|result| result.starts_with("Started subagent")), "{results:?}");
    assert_eq!(requests.iter().filter(|request| last(request) == "<task>\nLook\n</task>").count(), 2);
}

#[test]
fn a_subagent_stays_in_its_folder_until_that_is_gone() {
    // Whether the folder is missing when the session is opened again, and where the subagent goes on.
    for (prompt, is_missing, place) in [("Remove it", false, "work"), ("Resume it", true, "work"), ("Bring it back", true, "tree")] {
        let sandbox = Sandbox::new(&format!("lost-{}", prompt.replace(' ', "-")), |_, request| match last(request) {
            "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Look", "cwd": "../tree" }))]),
            "Resume it" => calls(&[act("resume", started(request))]),
            "Remove it" => calls(&[("bash", json!({ "command": "rm -r ../tree" })), act("resume", started(request))]),
            "Bring it back" => {
                let command = "mkdir ../tree && echo Rules of tree. > ../tree/AGENTS.md";
                calls(&[("bash", json!({ "command": command })), act("resume", started(request))])
            }
            content if content.contains("<sai>\nResults of subagents") => text("Done."),
            content if content.ends_with("</task>") => calls(&[("bash", json!({ "command": "pwd" }))]),
            _ => text("Waiting."),
        });
        std::fs::create_dir(sandbox.path("tree")).unwrap();
        for folder in ["work", "tree"] {
            sandbox.write(&format!("{folder}/AGENTS.md"), &format!("Rules of {folder}."));
        }
        let [work, tree] = ["work", "tree"].map(|folder| sandbox.path(folder).canonicalize().unwrap().display().to_string());
        assert_eq!(sandbox.answer(&["-p", "Go"]), "Done.");
        assert_eq!(sandbox.answer(&["-c", "-p", "Resume it"]), "Done.");
        if is_missing {
            std::fs::remove_dir_all(sandbox.path("tree")).unwrap();
        }
        assert_eq!(sandbox.answer(&["-c", "-p", prompt]), "Done.");

        let requests = sandbox.requests();
        let own: Vec<&Value> = requests.iter().filter(|request| last(request).ends_with("</task>")).collect();
        let folders: Vec<&str> = requests.iter().map(last).filter(|content| content.starts_with('/')).collect();
        assert_eq!(folders, [&tree, &tree, if place == "work" { &work } else { &tree }]);
        assert!(messages(own[2])[0]["content"].as_str().unwrap().contains(&format!("Rules of {place}.")), "{}", own[2]);
        let changed = format!("<sai>\nThe working directory changed from {tree} to {work}. ");
        let has_moved = place == "work";
        assert_eq!(own.iter().map(|request| last(request).starts_with(&changed)).collect::<Vec<_>>(), [false, false, has_moved]);

        // The main agent hears of it once, with the answer at the latest.
        let told = messages(requests.last().unwrap()).iter().filter_map(|message| message["content"].as_str()).collect::<String>();
        let news = format!(" works in {work} from now on, because its folder {tree} no longer exists.\n</sai>");
        assert_eq!(told.matches(&news).count(), usize::from(has_moved), "{told}");
    }
}
