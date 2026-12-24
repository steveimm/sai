use serde_json::{Value, json};

use crate::sandbox::{Reply, Sandbox, calls, last, messages, text};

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
    assert_eq!(
        results[2].1,
        "There is no tool named nope. The tools are: read, grep, find, bash, edit, write, web_search, web_fetch, subagent."
    );
    assert!(results[3].1.starts_with("The arguments are not valid JSON"));
    assert!(results[4].1.contains("one") && results[4].1.ends_with("Exit code: 3"));

    // Every request starts with the one before it, also after the session was resumed.
    for pair in requests.windows(2) {
        assert!(messages(&pair[1]).starts_with(messages(&pair[0])));
        assert_eq!(pair[0]["tools"], pair[1]["tools"]);
    }
}

#[test]
fn reasoning_stays_when_the_effort_changes() {
    let reply = |_: usize, _: &Value| Reply::Stream(vec![json!({ "reasoning_content": "Hm." }), json!({ "content": "Done." })], "stop");
    let sandbox = Sandbox::new("effort-reasoning", reply);
    sandbox.configure("effort = [\"low\", \"high\"]");
    sandbox.answer(&["-p", "One"]);
    // As /effort writes it.
    sandbox.append(&json!({ "type": "model", "model": "mock/m", "level": "low" }));
    sandbox.answer(&["-c", "-p", "Two"]);

    let requests = sandbox.requests();
    assert_eq!([&requests[0]["reasoning_effort"], &requests[1]["reasoning_effort"]], ["high", "low"]);
    assert_eq!(messages(&requests[1])[2]["reasoning_content"], "Hm.");
}

#[test]
fn placeholders_become_the_level_wherever_they_are() {
    let sandbox = Sandbox::new("placeholders", |_, _| text("Done."));
    sandbox
        .configure(r#"effort = ["off", "high"], extra_body = { kwargs = { on = "$thinking", list = ["$effort", { on = "$thinking" }] } }"#);
    sandbox.answer(&["-p", "One"]);
    let request = &sandbox.requests()[0];
    assert_eq!(request["kwargs"], json!({ "on": true, "list": ["high", { "on": true }] }));
    assert!(request.get("reasoning_effort").is_none());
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
fn a_response_that_breaks_off_is_requested_again() {
    let sandbox = Sandbox::new("broken", |number, _| match number {
        0 => {
            let half = json!({
                "choices": [{ "delta": { "content": "Half of" }, "finish_reason": "" }],
                "usage": { "prompt_tokens": 9, "completion_tokens": 2 },
            });
            Reply::Raw("text/event-stream", format!("data: {half}\n\n"))
        }
        1 => Reply::Cut("application/json", "{\"choices\": [".into()),
        // Without an announced length, the end looks like that of a complete body.
        2 => Reply::Raw("application/json", "{\"choices\": [{\"message\": {\"content\": \"Al".into()),
        // The last line comes without a line end.
        _ => Reply::Raw("text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"All\"},\"finish_reason\":\"stop\"}]}".into()),
    });
    assert_eq!(sandbox.answer(&["-p", "Hello"]), "All");
    assert_eq!(sandbox.requests().len(), 4);
    assert_eq!(sandbox.usage(), [(9, 2), (0, 0), (0, 0), (0, 0)]);
}

#[test]
fn an_answer_that_the_server_stopped_does_not_count_as_complete() {
    let sandbox = Sandbox::new("stopped", |number, _| {
        let half = |reason| Reply::Stream(vec![json!({ "content": "Half of" })], reason);
        match number {
            0 => half("insufficient_system_resource"),
            1 => half("aborted"),
            2 => text("All"),
            _ => half("sensitive"),
        }
    });
    assert_eq!(sandbox.answer(&["-p", "Hello"]), "All");
    let output = sandbox.sai(&["-p", "Hello"]);
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "sai: The server's content filter stopped the response.\n");
    assert_eq!(sandbox.requests().len(), 4);
}

#[test]
fn answers_and_errors_can_come_without_a_stream() {
    let sandbox = Sandbox::new("json", |number, _| {
        let parts = json!([{ "type": "thinking", "thinking": [] }, { "type": "text", "text": "Hel" }, { "type": "text", "text": "lo." }]);
        let reply = match number {
            0 => json!({ "choices": [{ "message": { "content": parts }, "finish_reason": "stop" }] }),
            1 => json!({ "choices": [{ "message": { "content": null, "refusal": "I cannot." }, "finish_reason": "stop" }] }),
            2 => json!({ "error": { "message": "No such model", "code": 404 } }),
            _ => json!({ "message": "No such path" }),
        };
        Reply::Raw("application/json", reply.to_string())
    });
    assert_eq!(sandbox.answer(&["-p", "Hello"]), "Hello.");
    assert_eq!(sandbox.answer(&["-p", "Hello"]), "I cannot.");
    let error = || String::from_utf8(sandbox.sai(&["-p", "Hello"]).stderr).unwrap();
    assert!(error().contains("No such model"));
    assert_eq!(error(), "sai: HTTP 200: No such path\n");
    assert_eq!(sandbox.requests().len(), 4);
}

#[test]
fn a_server_can_refuse_to_report_the_usage() {
    let sandbox = Sandbox::new("no-usage", |number, request| match request.get("stream_options") {
        Some(_) => Reply::Error(400, "Unrecognized request argument supplied: stream_options"),
        None if number == 1 => calls(&[("bash", json!({ "command": "true" }))]),
        None => text("Done."),
    });
    let output = sandbox.sai(&["-p", "Hello"]);
    assert_eq!((output.stdout.as_slice(), output.stderr.as_slice()), (b"Done.\n".as_slice(), b"".as_slice()));
    // Only the first request has the field.
    assert_eq!(sandbox.requests().len(), 3);

    sandbox.configure("extra_body = { stream_options = {} }");
    assert!(!sandbox.sai(&["-p", "Hello"]).status.success());
    assert_eq!(sandbox.requests().len(), 4);
}

#[test]
fn an_answer_that_ends_too_early_is_no_success_and_keeps_its_text() {
    let sandbox = Sandbox::new("early", |number, _| {
        Reply::Stream(vec![json!({ "content": "Half of" })], if number == 0 { "content_filter" } else { "model_length" })
    });
    let end = |args: &[&str]| {
        let output = sandbox.sai(args);
        (output.status.code(), String::from_utf8(output.stderr).unwrap())
    };
    assert_eq!(end(&["-p", "Hello"]), (Some(1), "sai: The server's content filter stopped the response.\n".into()));
    assert!(std::fs::read_to_string(sandbox.session_file()).unwrap().contains("Half of"));
    assert_eq!(end(&["-c", "-p", "Hello"]), (Some(1), "sai: The answer was cut by the output limit.\n".into()));
    assert_eq!(messages(&sandbox.requests()[1]).len(), 2);
}

#[test]
fn a_failed_request_keeps_the_text_of_an_earlier_attempt() {
    let sandbox = Sandbox::new("half", |number, _| match number {
        0 | 2 => Reply::Cut("text/event-stream", format!("data: {}\n\n", json!({ "choices": [{ "delta": { "content": "Half of" } }] }))),
        1 => Reply::Error(400, "The model has crashed"),
        3 => Reply::Error(400, "Context size has been exceeded."),
        _ => text("Done."),
    });
    let answers = || {
        let file = std::fs::read_to_string(sandbox.session_file()).unwrap();
        let entries: Vec<Value> = file.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let answers = entries.iter().filter(|entry| entry["role"] == "assistant");
        answers.map(|answer| answer["text"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert!(!sandbox.sai(&["-p", "Hello"]).status.success());
    assert_eq!(answers(), ["Half of", ""]);
    // The conversation is compacted when it does not fit, and then the answer comes.
    assert_eq!(sandbox.answer(&["-c", "-p", "Hello"]), "Done.");
    assert_eq!(answers(), ["Half of", "", "Half of", "Done."]);

    // The model does not get it again.
    let requests = sandbox.requests();
    assert!(requests.len() == 6 && requests.iter().all(|request| !request.to_string().contains("Half of")));
}

#[test]
fn an_image_can_be_refused_with_other_errors() {
    let sandbox = Sandbox::new("refused-image-status", |number, request| match number {
        0 | 3 => calls(&[("read", json!({ "path": "cut.png" }))]),
        _ if !request.to_string().contains("image_url") => text("Done."),
        1 => Reply::Error(413, "Request Entity Too Large"),
        _ => Reply::Error(404, "No endpoints found that support image input"),
    });
    sandbox.configure("images = true");
    std::fs::write(sandbox.path("work/cut.png"), b"\x89PNG\r\n").unwrap();
    assert_eq!(sandbox.answer(&["-p", "Look"]), "Done.");
    assert_eq!(sandbox.answer(&["-c", "-p", "Look"]), "Done.");
    assert_eq!(sandbox.requests().len(), 6);
}

#[test]
fn an_image_can_be_refused_inside_a_stream() {
    // A status as text, no code, and a number that is no status.
    let errors = [
        json!({ "message": "cannot identify image file", "code": "400" }),
        json!({ "message": "The image violates the content policy" }),
        json!({ "message": "The image violates the content policy", "code": 1301 }),
    ];
    let sandbox = Sandbox::new("refused-image-stream", move |number, request| match number % 3 {
        0 => calls(&[("read", json!({ "path": "cut.png" }))]),
        _ if !request.to_string().contains("image_url") => text("Done."),
        _ => Reply::Raw("text/event-stream", format!("data: {}\n\ndata: [DONE]\n\n", json!({ "error": errors[number / 3] }))),
    });
    sandbox.configure("images = true");
    std::fs::write(sandbox.path("work/cut.png"), b"\x89PNG\r\n").unwrap();
    for _ in 0..3 {
        assert_eq!(sandbox.answer(&["-p", "Look"]), "Done.");
    }
    assert_eq!(sandbox.requests().len(), 9);
}

#[test]
fn images_that_the_server_refuses_do_not_block_the_session() {
    let sandbox = Sandbox::new("refused-image", |number, request| match number {
        0 | 3 => calls(&[("read", json!({ "path": "cut.png" }))]),
        _ if request.to_string().contains("image_url") => Reply::Error(400, "cannot identify image file"),
        5 => Reply::Error(400, "No such option"),
        _ => text("Done."),
    });
    sandbox.configure("images = true");
    std::fs::write(sandbox.path("work/cut.png"), b"\x89PNG\r\n").unwrap();
    let output = sandbox.sai(&["-p", "Look"]);
    assert_eq!(output.stdout, b"Done.\n");
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.ends_with("the model did not get them.\nHTTP 400: cannot identify image file\n"), "{error}");

    // When the request fails without the images too, they were not the reason, and they stay.
    assert!(!sandbox.sai(&["-c", "-p", "Again"]).status.success());
    sandbox.answer(&["-c", "-p", "Go on"]);
    let requests = sandbox.requests();
    let has_image = |request: &Value| request.to_string().contains("image_url");
    assert_eq!(requests.iter().map(has_image).collect::<Vec<_>>(), [false, true, false, false, true, false, true, false]);
    let note = "Read image cut.png\n(image left out: the model server refused it)";
    assert_eq!([&messages(&requests[2])[3]["content"], &messages(&requests[7])[3]["content"]], [note, note]);
}

#[test]
fn a_server_on_this_computer_needs_no_proxy_and_no_certificates() {
    let sandbox = Sandbox::new("direct", |_, _| text("Hello."));
    let run = || {
        let mut command = sandbox.command(&["-p", "Hello"]);
        command.env("http_proxy", "http://127.0.0.1:1").env("SSL_CERT_FILE", "/nonexistent").env("SSL_CERT_DIR", "/nonexistent");
        command.output().unwrap()
    };
    assert_eq!(run().stdout, b"Hello.\n");
}

#[test]
fn a_redirect_that_loses_the_prompt_is_named() {
    let sandbox = Sandbox::new("moved", |_, _| Reply::Moved("https://example.com/v2/chat/completions?from=old"));
    let error = String::from_utf8(sandbox.sai(&["-p", "Hello"]).stderr).unwrap();
    assert!(error.ends_with("/v1 redirects to https://example.com/v2. Change base_url in config.toml.\n"), "{error}");
    assert_eq!(sandbox.requests().len(), 1);
}

#[test]
fn a_setting_that_cannot_be_sent_is_named() {
    let sandbox = Sandbox::new("unsendable", |_, _| text("Hello."));
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    let error = |setting: &str| {
        sandbox.write("home/config.toml", &config.replace("models =", &format!("{setting}\nmodels =")));
        let output = sandbox.sai(&["-p", "Hello"]);
        assert_eq!(output.status.code(), Some(1));
        String::from_utf8(output.stderr).unwrap()
    };
    let problem = "has a line break or another character that cannot be sent.";
    assert_eq!(error("api_key = \"secret\\r\""), format!("sai: Cannot send a request to mock. The API key {problem}\n"));
    for (name, value) in [("X Title", "sai"), ("X-Title", "한국")] {
        let message = format!("sai: Cannot send a request to mock. The header `{name}` {problem}\n");
        assert_eq!(error(&format!("headers = {{ \"{name}\" = \"{value}\" }}")), message);
    }
    assert!(sandbox.requests().is_empty());
}

#[test]
fn what_comes_with_a_call_goes_back_to_the_same_model() {
    let extra = json!({ "google": { "thought_signature": "SIG==" } });
    let sent = extra.clone();
    let sandbox = Sandbox::new("extra", move |number, _| {
        let call = json!({ "index": 0, "id": "a", "function": { "name": "bash", "arguments": "{\"command\": " } });
        let rest = json!({ "index": 0, "function": { "arguments": "\"true\"}" }, "extra_content": sent });
        match number {
            0 => Reply::Stream(vec![json!({ "tool_calls": [call] }), json!({ "tool_calls": [rest] })], "tool_calls"),
            _ => text("Done."),
        }
    });
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    sandbox.write("home/config.toml", &config.replace("{ id = \"m\" }", "{ id = \"m\" }, { id = \"n\" }"));
    sandbox.answer(&["-p", "Go"]);
    sandbox.answer(&["-c", "-p", "Go on"]);
    sandbox.answer(&["-m", "n", "-c", "-p", "Go on"]);

    let requests = sandbox.requests();
    let returned = |number: usize| &messages(&requests[number])[2]["tool_calls"][0]["extra_content"];
    assert_eq!([returned(1), returned(2), returned(3)], [&extra, &extra, &Value::Null]);
}

#[test]
fn the_extra_body_replaces_what_sai_sends() {
    let sandbox = Sandbox::new("extra-body", |_, _| text("Hello."));
    sandbox.configure("effort = [\"low\", \"high\"], extra_body = { reasoning_effort = \"medium\", stream_options = {} }");
    sandbox.answer(&["-p", "Hello"]);
    let request = &sandbox.requests()[0];
    assert_eq!([&request["reasoning_effort"], &request["stream_options"]], [&json!("medium"), &json!({})]);
}

#[test]
fn a_model_is_found_by_its_id_when_only_one_provider_has_it() {
    let sandbox = Sandbox::new("models", |_, _| text("Hello."));
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    let other = config.replace("mock", "other").replace("{ id = \"m\" }", "{ id = \"m\" }, { id = \"n\" }");
    sandbox.write("home/config.toml", &format!("model = \"mock/typo\"\n{config}{other}"));

    sandbox.answer(&["-m", "n", "-p", "Hello"]);
    assert_eq!(sandbox.requests()[0]["model"], "n");
    let error = |args: &[&str]| String::from_utf8(sandbox.sai(args).stderr).unwrap();
    assert_eq!(error(&["-m", "m", "-p", "Hello"]), "sai: Several models are named m: mock/m, other/m.\n");
    assert_eq!(error(&["-m", "o", "-p", "Hello"]), "sai: There is no model named o. Available: mock/m, other/m, other/n.\n");
    assert_eq!(error(&["-p", "Hello"]), "sai: The model mock/typo is not available. Using mock/m.\n");

    // A server that is down is named, also when another one answers. Nothing listens on port 1.
    sandbox.write("home/config.toml", &format!("{config}[providers.down]\nbase_url = \"http://127.0.0.1:1/v1\"\n"));
    let error = error(&["-p", "Hello"]);
    assert!(error.starts_with("sai: Cannot list the models of down. Cannot connect to http://127.0.0.1:1: "), "{error}");
    assert!(error.ends_with(". Is the server running?\n"), "{error}");
}

#[test]
fn a_model_that_makes_no_progress_is_reminded_and_then_stopped() {
    let sandbox = Sandbox::new("stuck", |number, request| match messages(request)[1]["content"].as_str().unwrap() {
        "Repeat" => calls(&[("bash", json!("{bad"))]),
        // Calls that differ are work, however many there are.
        "Count" if number < 13 => calls(&[("read", json!({ "path": "a.txt", "offset": number }))]),
        "Count" => text("Done."),
        _ => {
            let call =
                json!({ "tool_calls": [{ "index": 0, "function": { "name": "write", "arguments": format!("{{\"path\": \"{number}") } }] });
            Reply::Stream(vec![call], "length")
        }
    });
    assert_eq!(sandbox.answer(&["-p", "Count"]), "Done.");

    let failed = |prompt: &str| {
        let before = sandbox.requests().len();
        let output = sandbox.sai(&["-p", prompt]);
        assert_eq!(output.status.code(), Some(1));
        (String::from_utf8(output.stderr).unwrap(), sandbox.requests().len() - before)
    };
    let (error, count) = failed("Repeat");
    assert_eq!((error.as_str(), count), ("sai: The run was ended, because the model made the same call 12 times in a row.\n", 12));
    assert!(last(sandbox.requests().last().unwrap()).starts_with("The arguments are not valid JSON"));
    let reminders = messages(sandbox.requests().last().unwrap()).iter().filter(|message| message.to_string().contains("in a row")).count();
    assert_eq!(reminders, 3);

    let (error, count) = failed("Cut");
    assert_eq!((error.contains("output limit cut the tool calls of 3 responses in a row"), count), (true, 3), "{error}");
}

#[test]
fn what_a_request_costs_is_stored() {
    let sandbox = Sandbox::new("cost", |_, _| {
        let details = json!({ "cached_tokens": 5, "cache_write_tokens": 2 });
        let usage = json!({ "prompt_tokens": 10, "completion_tokens": 2, "prompt_tokens_details": details });
        let reply = json!({ "choices": [{ "delta": { "content": "Done." }, "finish_reason": "stop" }], "usage": usage });
        Reply::Raw("text/event-stream", format!("data: {reply}\n\n"))
    });
    sandbox.answer(&["-p", "Hello"]);
    sandbox.configure("price = { input = 1e6, output = 1e7, cached_input = 1e8, cache_write = 1e9 }");
    sandbox.answer(&["-c", "-p", "Hello"]);
    assert_eq!(sandbox.costs(), [0.0, 2523.0]);
}
