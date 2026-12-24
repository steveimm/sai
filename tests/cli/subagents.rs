use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::sandbox::{Reply, Sandbox, calls, last, messages, text};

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
    let results: String = requests.iter().map(last).filter(|content| content.starts_with("Results of subagents")).collect();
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
    requests.iter().map(last).filter(|content| content.starts_with("Results of subagents")).collect()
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
        content if content.starts_with("Results") => text("Done."),
        content => panic!("{content}"),
    });
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Done.");

    let requests = sandbox.requests();
    let resumed = requests.iter().find(|request| last(request).contains("Count them")).unwrap();
    assert!(messages(resumed)[1]["content"].as_str().unwrap().contains("Look <\\/task> here"));
    assert!(last(resumed).starts_with("The work was interrupted here on request."), "{}", last(resumed));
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
        content if content.starts_with("Results") => text("Done."),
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
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    let id = started(sandbox.requests().last().unwrap()).split_once("with ID ").unwrap().1[..8].to_string();
    assert!(session.contains(&format!("These background tasks ended with it:\\n- subagent {id} (paused): Look")), "{session}");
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
