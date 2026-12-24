use std::process::Stdio;

use serde_json::{Value, json};

use crate::sandbox::{Reply, Sandbox, calls, last, messages, text, wait_until};

#[test]
fn a_session_continues_by_its_name_and_other_words_are_a_prompt() {
    let sandbox = Sandbox::new("name", |_, _| text("Hello."));
    sandbox.answer(&["-p", "first"]);

    // Writes the name where /rename writes it for the list of sessions.
    let file = sandbox.session_file().with_file_name("meta.json");
    let mut meta: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    meta["name"] = json!("Login page");
    std::fs::write(&file, meta.to_string()).unwrap();

    sandbox.answer(&["--resume", "login page", "-p", "second"]);
    assert_eq!(messages(&sandbox.requests()[1]).iter().filter(|message| message["role"] == "user").count(), 2);
    let output = sandbox.sai(&["--resume", "login", "-p", "third"]);
    assert!(String::from_utf8_lossy(&output.stderr).contains("No ID or name of a saved session follows --resume"));
}

#[test]
fn effort_that_was_never_chosen_does_not_stick_to_a_session() {
    let sandbox = Sandbox::new("effort", |_, _| text("Hello."));
    sandbox.answer(&["-p", "Hello"]);
    // The user describes the model afterwards, as the guide says.
    sandbox.configure("effort = [\"off\", \"low\", \"high\"]");
    sandbox.answer(&["-c", "-p", "Hello again"]);

    let efforts: Vec<Value> = sandbox.requests().iter().map(|request| request["reasoning_effort"].clone()).collect();
    assert_eq!(efforts, [Value::Null, json!("high")]);
}

#[test]
fn a_session_returns_to_its_model_after_another_one_took_its_place() {
    let sandbox = Sandbox::new("fallback", |_, _| text("Hello."));
    let config = format!("model = \"m\"\n{}", std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap());
    // The ID of the other model is the full name of the wanted one.
    let [other, both] =
        ["{ id = \"mock/m\" }", "{ id = \"mock/m\" }, { id = \"m\" }"].map(|models| config.replace("{ id = \"m\" }", models));

    // First a new session, which wants the model of the config, then one that has a model.
    for (args, wanted) in [(&["-p", "Hello"][..], "m"), (&["-c", "-p", "Hello"], "mock/m")] {
        sandbox.write("home/config.toml", &other);
        let warning = String::from_utf8(sandbox.sai(args).stderr).unwrap();
        assert_eq!(warning, format!("sai: The model {wanted} is not available. Using mock/mock/m.\n"));
        sandbox.write("home/config.toml", &both);
        sandbox.answer(&["-c", "-p", "Hello"]);
        // What is chosen in another session does not count for one that has a model.
        sandbox.write("home/state.json", "{ \"model\": \"mock/mock/m\" }");
    }

    // One that the user names stays.
    sandbox.answer(&["-c", "-m", "mock/mock/m", "-p", "Hello"]);
    sandbox.answer(&["-c", "-p", "Hello"]);
    let models: Vec<Value> = sandbox.requests().iter().map(|request| request["model"].clone()).collect();
    assert_eq!(models, ["mock/m", "m", "mock/m", "m", "mock/m", "mock/m"]);
}

#[test]
fn each_branch_repeats_its_own_requests_and_hears_once_what_has_changed() {
    let sandbox = Sandbox::new("branches", |_, request| match last(request) {
        "second" => calls(&[("bash", json!({ "command": "echo ran" }))]),
        _ => text("Yes."),
    });
    sandbox.answer(&["-p", "first"]);
    sandbox.answer(&["-c", "-p", "second"]);

    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    sandbox.go_to(session.lines().position(|line| line.contains("second")).unwrap() - 1);
    sandbox.answer(&["-c", "-p", "other"]);
    sandbox.answer(&["-c", "-p", "more"]);
    sandbox.go_to(session.lines().count() - 1);
    sandbox.answer(&["-c", "-p", "third"]);

    let requests = sandbox.requests();
    let [_, second, worked, other, more, third] = &requests[..] else { panic!("{}", requests.len()) };
    assert_eq!(messages(other)[..3], messages(second)[..3]);
    let is_told = |request, note: &str| last(request).starts_with(&format!("<sai>\n{note}"));
    assert!(is_told(other, "The user continued from an earlier point.") && last(other).ends_with("\n</sai>\n\nother"), "{}", last(other));
    assert!(messages(more).starts_with(messages(other)));
    // The other branch did no work, so no file has changed. A command has run here, so tasks may have ended.
    assert!(messages(third).starts_with(messages(worked)));
    assert_eq!(last(more), "more");
    assert!(is_told(third, "No background task runs any longer.") && last(third).ends_with("\n</sai>\n\nthird"), "{}", last(third));
}

#[test]
fn only_after_a_crash_the_model_hears_that_tasks_were_lost() {
    let sandbox = Sandbox::new("crash", |_, request| match last(request) {
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Look" }))]),
        "<task>\nLook\n</task>" => calls(&[("bash", json!({ "command": "touch looking; [ -e fast ] || exec sleep 5" }))]),
        content if content.starts_with("<sai>\nResults of subagents") => text("Reported."),
        _ => text("Yes."),
    });
    let is_told = |request: &Value| messages(request).iter().any(|message| message.to_string().contains("The session was opened again"));
    let mut child = sandbox.command(&["-p", "Go"]).stdout(Stdio::null()).spawn().unwrap();
    wait_until(&mut child, || sandbox.path("work/looking").exists());
    child.kill().unwrap();
    child.wait().unwrap();
    for _ in 0..2 {
        sandbox.answer(&["-c", "-p", "Hello?"]);
    }
    let requests = sandbox.requests();
    assert!(is_told(&requests[requests.len() - 2]));
    assert_eq!(last(requests.last().unwrap()), "Hello?");

    sandbox.write("work/fast", "");
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Reported.");
    sandbox.answer(&["-c", "-p", "Hello?"]);
    assert!(!is_told(sandbox.requests().last().unwrap()));
}

#[test]
fn after_going_back_a_crash_and_a_missing_folder_hide_nothing_that_has_changed() {
    let sandbox = Sandbox::new("back", |_, request| match last(request) {
        "second" => calls(&[("bash", json!({ "command": "echo ran" }))]),
        _ => text("Yes."),
    });
    sandbox.answer(&["-p", "first"]);
    let place = std::fs::read_to_string(sandbox.session_file()).unwrap().lines().count() - 1;
    sandbox.answer(&["-c", "-p", "second"]);

    // As if the user had gone to another folder, which is gone now, and the computer went down after /tree.
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    let session = session.replace("{\"type\":\"closed\"}\n", "{\"type\":\"cwd\",\"cwd\":\"/no/folder\"}\n");
    std::fs::write(sandbox.session_file(), session).unwrap();
    sandbox.go_to(place);
    sandbox.answer(&["-c", "-p", "other"]);

    let note = "The user continued from an earlier point. Files that were changed after it stay as they are, so read them again.";
    assert_eq!(last(sandbox.requests().last().unwrap()), format!("<sai>\n{note}\n</sai>\n\nother"));
}

#[test]
fn a_session_that_cannot_be_saved_is_reported_once_with_its_folder() {
    let sandbox = Sandbox::new("unsaved", |_, request| match last(request) {
        "Go" => calls(&[
            ("bash", json!({ "command": "echo ran" })),
            ("subagent", json!({ "action": "start", "title": "Look", "task": "Look" })),
        ]),
        _ => text("Done."),
    });
    sandbox.write("home/sessions", "");
    let output = sandbox.sai(&["-p", "Go"]);
    assert_eq!(output.stdout, b"Done.\n");
    let error = String::from_utf8(output.stderr).unwrap();
    let expected = format!("sai: The session is not being saved: Cannot create {}/", sandbox.path("home/sessions").display());
    assert!(error.starts_with(&expected) && error.lines().count() == 1, "{error}");
}

/// Refuses requests that do not fit the window, as a real server does.
fn within(window: usize, request: &Value, reply: Reply) -> Reply {
    let size = request["messages"].to_string().len() / 4 + request["max_tokens"].as_u64().unwrap_or(0) as usize;
    if size > window { Reply::Error(400, "The prompt is longer than the context length of this model") } else { reply }
}

fn starts_with_summary(request: &Value) -> bool {
    messages(request)[1]["content"].as_str().unwrap().contains("Summary of the work.")
}

/// Whether the first request for a summary starts like the request before it.
fn repeats_the_conversation(requests: &[Value]) -> bool {
    let at = requests.iter().position(|request| request["tool_choice"] == "none").unwrap();
    let (_, history) = messages(&requests[at]).split_last().unwrap();
    messages(&requests[at - 1]).starts_with(history)
}

#[test]
fn a_full_context_is_compacted_and_the_request_sent_again() {
    let sandbox = Sandbox::new("compact", |number, request| {
        let compacting = request["tool_choice"] == "none";
        match number {
            0 | 1 => text(&"A long answer. ".repeat(4000)),
            _ if compacting => text("Summary of the work."),
            _ if last(request) == "Third" && messages(request).len() > 5 => {
                Reply::Error(400, "This model's maximum context length is 60000 tokens. However, you requested 70000 tokens.")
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
    assert!(starts_with_summary(retried));
    assert!(messages(retried).len() < messages(&requests[2]).len());
    assert!(last(retried).ends_with("Third"));
    // The refused request and the summary count too.
    assert_eq!(sandbox.usage().len(), requests.len());
}

#[test]
fn compaction_leaves_room_for_the_summary() {
    let sandbox = Sandbox::new("room", |number, request| {
        let reply = match number {
            _ if request["tool_choice"] == "none" => match request["max_tokens"].as_u64() {
                Some(limit) if limit < 2000 => Reply::Stream(vec![json!({ "content": "Cut" })], "length"),
                _ => text("Summary of the work."),
            },
            // One step that is too large to stay, so the whole conversation is summarized.
            0 => calls(&vec![("bash", json!({ "command": "yes 'some words' | head -c 45000" })); 4]),
            _ => text("Done."),
        };
        within(32_000, request, reply)
    });
    sandbox.configure("context_window = 32000, max_tokens = 8192");
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Done.");
    assert!(starts_with_summary(sandbox.requests().last().unwrap()));
}

#[test]
fn a_history_that_fits_by_the_count_of_the_server_is_not_shortened() {
    let sandbox = Sandbox::new("counted", |number, request| {
        let message = match number {
            _ if request["tool_choice"] == "none" => json!({ "content": "Summary of the work." }),
            0..5 => {
                let arguments = json!({ "command": format!("yes 'some words' | head -c 45000 # {number}") }).to_string();
                let call = json!({ "id": "a", "function": { "name": "bash", "arguments": arguments } });
                json!({ "reasoning_content": "More.", "tool_calls": [call] })
            }
            _ => json!({ "content": "Done." }),
        };
        // Fewer tokens than sai estimates for the same text.
        let usage = json!({ "prompt_tokens": request.to_string().len() / 6, "completion_tokens": 10 });
        Reply::Raw("application/json", json!({ "choices": [{ "message": message, "finish_reason": "stop" }], "usage": usage }).to_string())
    });
    sandbox.configure("context_window = 32000");
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Done.");

    assert!(repeats_the_conversation(&sandbox.requests()));
}

#[test]
fn a_history_that_does_not_fit_is_shortened_for_the_summary() {
    let sandbox = Sandbox::new("shorten", |_, request| {
        let compacting = request["tool_choice"] == "none";
        within(20_000, request, text(if compacting { "Summary of the work." } else { "Here." }))
    });
    // The server has less room than the config says.
    sandbox.configure("context_window = 32000");
    assert_eq!(sandbox.answer(&["-p", &"error at line; ".repeat(8000)]), "Here.");
    assert_eq!(sandbox.answer(&["-c", "-p", "Hello?"]), "Here.");
    assert!(starts_with_summary(sandbox.requests().last().unwrap()));
}

#[test]
fn a_short_conversation_that_the_server_refuses_is_compacted_too() {
    // Neither the model list nor the error says how small the window is.
    let sandbox = Sandbox::new("refused", |_, request| {
        let compacting = request["tool_choice"] == "none";
        within(12_000, request, text(if compacting { "Summary of the work." } else { "Here." }))
    });
    let prompt = "error at line; ".repeat(800);
    sandbox.answer(&["-p", &prompt]);
    for _ in 0..4 {
        assert_eq!(sandbox.answer(&["-c", "-p", &prompt]), "Here.");
    }
    let requests = sandbox.requests();
    assert!(starts_with_summary(requests.last().unwrap()));
    assert!(repeats_the_conversation(&requests));
}

#[test]
fn a_step_that_goes_far_over_an_unknown_window_does_not_end_the_run() {
    const WINDOW: usize = 13_500;
    // A summary that has too little room, and a last file that does not fit even after compaction, by itself or with long instructions.
    for (instructions, files) in [(0, &[24, 20, 24][..]), (0, &[14, 14, 14, 46]), (28, &[12, 20])] {
        let sandbox = Sandbox::new(&format!("far-{}", files.len()), move |number, request| {
            let size = request["messages"].to_string().len() / 4;
            let reply = match files.get(number) {
                _ if request["tool_choice"] == "none" && size + 1000 > WINDOW => Reply::Stream(vec![json!({ "content": "Cut" })], "length"),
                _ if request["tool_choice"] == "none" => text(&format!("Summary of the work.{}", " More.".repeat(600))),
                Some(file) => calls(&[("read", json!({ "path": format!("{file}.txt") }))]),
                None => text("Done."),
            };
            within(WINDOW, request, reply)
        });
        let lines = |size: usize| "nine words that fill one line of the file\n".repeat(size * 1000 / 42);
        sandbox.write("work/AGENTS.md", &lines(instructions));
        for file in files {
            sandbox.write(&format!("work/{file}.txt"), &lines(*file));
        }
        assert_eq!(sandbox.answer(&["-p", "Go"]), "Done.");

        let requests = sandbox.requests();
        assert!(starts_with_summary(requests.last().unwrap()));
        let has_results = |request: &Value| messages(request).iter().any(|message| message["role"] == "tool");
        assert!(requests.iter().filter(|request| request["tool_choice"] == "none").all(has_results));
    }
}

#[test]
fn a_session_goes_on_when_it_is_many_times_longer_than_an_unknown_window() {
    let sandbox = Sandbox::new("many", |number, request| match number {
        0..60 => calls(&[("bash", json!({ "command": format!("yes 'some words' | head -c 1500 # {number}") }))]),
        60 => text("Done."),
        _ => within(4_500, request, text(if request["tool_choice"] == "none" { "Summary of the work." } else { "Here." })),
    });
    sandbox.answer(&["-p", "Go"]);
    assert_eq!(sandbox.answer(&["-c", "-p", "Hello?"]), "Here.");
    assert!(starts_with_summary(sandbox.requests().last().unwrap()));
}

#[test]
fn only_images_that_the_model_has_seen_become_part_of_a_summary() {
    let look = |number| calls(&[("read", json!({ "path": "a.png" })), ("bash", json!({ "command": format!("echo {number}") }))]);
    let sandbox = Sandbox::new("seen", move |number, request| match number {
        0 => look(number),
        1..40 => calls(&[("bash", json!({ "command": format!("yes 'some words' | head -c 1500 # {number}") }))]),
        40 => look(number),
        _ => within(4_500, request, text(if request["tool_choice"] == "none" { "Summary of the work." } else { "Here." })),
    });
    sandbox.configure("images = true");
    std::fs::write(sandbox.path("work/a.png"), b"\x89PNG\r\n").unwrap();
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Here.");
    let requests = sandbox.requests();
    let last = requests.last().unwrap();
    assert!(starts_with_summary(last));
    assert_eq!(last.to_string().matches("\"image_url\":{").count(), 1);
}

#[test]
fn a_prompt_is_sent_again_with_less_room_for_the_answer() {
    // The second one takes most of the window.
    for prompt in ["Rename foo.".to_string(), "Rename foo. ".repeat(3_400)] {
        let sandbox = Sandbox::new("answer-room", |_, request| {
            let size = request["messages"].to_string().len() as u64 / 4 + request["max_tokens"].as_u64().unwrap();
            let refused = Reply::Error(400, "This model's maximum context length is 14000 tokens. However, you requested more.");
            if size > 14_000 { refused } else { text("Done.") }
        });
        sandbox.configure("max_tokens = 14000");
        assert_eq!(sandbox.answer(&["-p", &prompt]), "Done.");
        let requests = sandbox.requests();
        assert!(requests.len() == 2 && requests[0]["messages"] == requests[1]["messages"]);
    }
}

#[test]
fn a_prompt_with_more_tokens_than_estimated_is_kept_when_it_fits() {
    // Without the window in the config, and with the right one.
    for settings in ["max_tokens = 14000", "max_tokens = 14000, context_window = 32000"] {
        let sandbox = Sandbox::new("dense", |_, request| {
            // Two bytes for each token, as in a list of hashes.
            let (prompt, answer) = (request["messages"].to_string().len() as u64 / 2, request["max_tokens"].as_u64().unwrap());
            if request["tool_choice"] == "none" || prompt + answer <= 32_000 {
                return text("Done.");
            }
            let window = "This model's maximum context length is 32000 tokens";
            let error = json!({ "message": format!("{window} and your request has {prompt} input tokens."), "code": 400 });
            Reply::Raw("application/json", json!({ "error": error }).to_string())
        });
        sandbox.configure(settings);
        let requests_for = |words: usize| {
            let before = sandbox.requests().len();
            sandbox.answer(&["-p", &"a3f9c1 ".repeat(words)]);
            sandbox.requests().split_off(before)
        };
        let requests = requests_for(5_000);
        assert!(requests.len() == 2 && requests[0]["messages"] == requests[1]["messages"], "{settings}");
        // One that is really too long is compacted at once when the window is known.
        if settings.contains("context_window") {
            assert_eq!(requests_for(10_000)[1]["tool_choice"], "none");
        }
    }
}

#[test]
fn a_step_that_is_too_long_is_replaced_by_a_summary_also_with_an_image() {
    for settings in ["images = false", "images = true", "images = true, context_window = 12000"] {
        let sandbox = Sandbox::new("large-step", |number, request| match number {
            0 => calls(&[
                ("read", json!({ "path": "a.png" })),
                ("bash", json!({ "command": "yes 'a line with some more words in it' | head -c 46000" })),
            ]),
            _ if request["tool_choice"] == "none" => text("Summary of the work."),
            _ => within(12_000, request, text("Here.")),
        });
        sandbox.configure(settings);
        std::fs::write(sandbox.path("work/a.png"), b"\x89PNG\r\n").unwrap();
        assert_eq!(sandbox.answer(&["-p", "Go"]), "Here.", "{settings}");
        assert!(starts_with_summary(sandbox.requests().last().unwrap()));
    }
}

#[test]
fn a_failed_summary_is_not_asked_for_again_in_the_same_run() {
    let sandbox = Sandbox::new("summary", |number, request| match number {
        _ if request["tool_choice"] == "none" => Reply::Stream(vec![json!({ "content": "Cut" })], "length"),
        0..6 => calls(&[("bash", json!({ "command": format!("yes 'some words' | head -c 30000 # {number}") }))]),
        _ => text("Done."),
    });
    sandbox.configure("context_window = 32000");
    let output = sandbox.sai(&["-p", "Go"]);
    assert_eq!(output.stdout, b"Done.\n");
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!(error, "sai: Compaction failed. The summary was cut by the output limit.\n");
}
