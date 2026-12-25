use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use crate::sandbox::{Reply, Sandbox, calls, last, messages, text, wait_until};
use crate::terminal::Terminal;

/// Has a tool that only reads and waits for a file, and one that does not say what it does.
const SERVER: &str = r#"while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *initialize\"*) result='{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"demo","version":"1"}}' ;;
    *tools/list*) result='{"tools":[{"name":"peek","annotations":{"readOnlyHint":true}},{"name":"poke"}]}' ;;
    *tools/call*) touch called; until [ -e go ]; do sleep 0.05; done; result='{"content":[{"type":"text","text":"a walrus"}]}' ;;
  esac
  [ -n "$id" ] && printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
"#;

fn is_side(request: &Value) -> bool {
    messages(request).iter().any(|message| message["content"].as_str().is_some_and(|text| text.contains("side questions about it")))
}

fn side_requests(sandbox: &Sandbox) -> Vec<Value> {
    sandbox.requests().into_iter().filter(is_side).collect()
}

/// The results of a request. Fails when a call has none or several, or when two calls have the same ID.
fn results(request: &Value) -> Vec<&str> {
    let mut open: Vec<&str> = Vec::new();
    let mut seen = HashSet::new();
    let mut results = Vec::new();
    for message in messages(request) {
        if let Some(id) = message["tool_call_id"].as_str() {
            assert!(open.contains(&id), "{id} has no call: {request:#}");
            open.retain(|other| *other != id);
            results.push(message["content"].as_str().unwrap());
            continue;
        }
        assert!(open.is_empty(), "{open:?} have no result: {request:#}");
        open = message["tool_calls"].as_array().into_iter().flatten().map(|call| call["id"].as_str().unwrap()).collect();
        assert!(open.iter().all(|id| seen.insert(id.to_string())), "{open:?} are not new: {request:#}");
    }
    assert!(open.is_empty(), "{open:?} have no result: {request:#}");
    results
}

fn side_files(sandbox: &Sandbox) -> Vec<PathBuf> {
    let files = std::fs::read_dir(sandbox.session_file().parent().unwrap()).unwrap().map(|entry| entry.unwrap().path());
    files.filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("side-")).collect()
}

#[test]
fn a_side_question_reads_files_and_starts_the_same_until_it_is_answered() {
    let can_answer = Arc::new(AtomicBool::new(false));
    let answers = can_answer.clone();
    let sandbox = Sandbox::new("side-read", move |_, request| match last(request) {
        "Go" => calls(&[("bash", json!({ "command": "until [ -e go ]; do sleep 0.05; done; echo built" }))]),
        content if content.ends_with("Where?") => {
            while !answers.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            calls(&[
                ("read", json!({ "path": "a.txt" })),
                ("bash", json!({ "command": "touch wrong" })),
                ("tool_search", json!({ "query": "echo" })),
            ])
        }
        content if content.ends_with("Sure?") => text("Yes."),
        _ if is_side(request) => text("In a.txt."),
        _ => text("Finished."),
    });
    sandbox.write("work/a.txt", "walrus");
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("Go\r");
    terminal.wait_for("Elapsed");
    terminal.write("/btw Where?\r");
    wait_until(&mut terminal.sai, || side_requests(&sandbox).len() == 1);

    // The main agent goes on before the side chat has made its calls.
    sandbox.write("work/go", "");
    wait_until(&mut terminal.sai, || std::fs::read_to_string(sandbox.session_file()).unwrap().contains("Finished."));
    can_answer.store(true, Ordering::Relaxed);
    terminal.wait_for("In a.txt.");
    terminal.wait_until_gone("Working");
    // Finished calls are folded, and ctrl+o shows them.
    assert!(!terminal.has("walrus") && !terminal.has("touch wrong"));
    terminal.write("\x0f");
    terminal.wait_for("✗ tool_search echo");
    terminal.write("\x1b[5~");
    terminal.wait_for("│ walrus");
    terminal.write("Sure?\r");
    terminal.wait_for("Yes.");

    let main = sandbox.requests().into_iter().find(|request| !is_side(request)).unwrap();
    let side = side_requests(&sandbox);
    let [first, second, third] = &side[..] else { panic!("{side:#?}") };
    assert_eq!(messages(first)[..2], messages(&main)[..2]);
    assert_eq!(messages(second)[..messages(first).len()], messages(first)[..]);
    assert!([first, second, third].iter().all(|request| request["tools"] == main["tools"] && request["tool_choice"].is_null()));
    let found = results(second);
    assert!(found[0].contains("not here yet") && found[1] == "walrus", "{found:?}");
    assert!(
        found[2..].len() == 2 && found[2..].iter().all(|text| text.starts_with("Not run: the side chat can only use read,")),
        "{found:?}"
    );
    assert!(!sandbox.path("work/wrong").exists());
    // The next question is about the conversation as it is then, and follows the first one with its calls.
    let found = results(third);
    assert!(found[0].contains("built") && found[1] == "walrus" && found.len() == 4, "{found:?}");

    // The main agent hears nothing of it.
    terminal.write("\x1b");
    terminal.wait_for("Finished.");
    terminal.write("More\r");
    wait_until(&mut terminal.sai, || sandbox.requests().len() == 6);
    let next = sandbox.requests().pop().unwrap();
    assert!(!is_side(&next) && results(&next).len() == 1 && next["tools"] == main["tools"], "{next:#}");
    terminal.close();
    assert_eq!(sandbox.usage().len(), 6);
}

#[test]
fn a_side_question_that_is_interrupted_during_a_call_can_be_followed_by_another_one() {
    let sandbox = Sandbox::new("side-interrupt", |_, request| match last(request) {
        content if content.ends_with("Peek") => {
            calls(&[("mcp__demo__peek", json!({})), ("mcp__demo__poke", json!({})), ("mcp__later__peek", json!({}))])
        }
        content if content.ends_with("Broken") => calls(&[("read", json!("{\"path\": "))]),
        content if content.contains("not valid JSON") => {
            let call = json!({ "tool_calls": [{ "index": 0, "id": "call_0", "function": { "name": "read", "arguments": "{\"pa" } }] });
            Reply::Stream(vec![call], "length")
        }
        _ => text("Nothing."),
    });
    let server =
        |exposure: &str| json!({ "command": "sh", "args": [sandbox.path("server.sh")], "cwd": sandbox.path("work"), "exposure": exposure });
    sandbox.write("home/mcp.json", &json!({ "mcpServers": { "demo": server("direct"), "later": server("deferred") } }).to_string());
    sandbox.write("server.sh", SERVER);
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    // This one is there, but not loaded.
    terminal.write("/mcp\r");
    terminal.wait_for("● later · 2 tools on demand");
    terminal.write("\x1b");
    terminal.wait_until_gone("● later");
    terminal.write("/btw Peek\r");
    wait_until(&mut terminal.sai, || sandbox.path("work/called").exists());
    terminal.wait_for("esc interrupt");
    terminal.write("\x1b");
    terminal.wait_for("Interrupted after");
    terminal.write("Broken\r");
    terminal.wait_for("Nothing.");
    terminal.close();

    let requests = side_requests(&sandbox);
    let found = results(requests.last().unwrap());
    let expected = [
        "This call was interrupted.",
        "Not run: the side chat",
        "Not run: the side chat",
        "The arguments are not valid",
        "Not run: the response hit",
    ];
    assert!(found.len() == 5 && found.iter().zip(expected).all(|(found, start)| found.starts_with(start)), "{found:?}");
    assert!(last(&requests[1]).contains("The user interrupted your answer here."), "{}", last(&requests[1]));
}

#[test]
fn a_question_about_a_call_names_the_side_chat_and_keeps_it_in_view() {
    let sandbox = Sandbox::new("side-approval", |_, request| {
        let content = last(request);
        let is_check = messages(request)[0]["content"].as_str().unwrap().contains("safety check");
        match () {
            _ if is_check => text(r#"{ "allow": true, "reason": "" }"#),
            _ if content.ends_with("Look") => {
                calls(&[("read", json!({ "path": "a.txt" })), ("web_fetch", json!({ "url": "http://127.0.0.1:1/" }))])
            }
            _ if is_side(request) => text("Seen."),
            _ => text("Hello."),
        }
    });
    sandbox.write("work/a.txt", "walrus");
    sandbox.choose(&json!({ "permissions": "manual" }));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("Use no web page\r");
    terminal.wait_for("Hello.");
    let ask = |terminal: &mut Terminal, answer: &str| {
        terminal.write("Look\r");
        terminal.wait_for("Allow web_fetch for the side chat?");
        // The window has no room for two columns, and the call is about this one.
        assert!(terminal.has("Side chat"), "{:#?}", terminal.rows());
        // The main agent does nothing.
        assert_eq!(terminal.rows().iter().filter(|row| row.contains("Waiting for approval")).count(), 1, "{:#?}", terminal.rows());
        std::thread::sleep(Duration::from_millis(600));
        terminal.write(answer);
        terminal.wait_until_gone("Allow web_fetch");
    };
    terminal.write("/btw\r");
    terminal.wait_for("Ask a side question");
    ask(&mut terminal, "\x1b");
    terminal.wait_for("Interrupted after");
    assert_eq!(side_requests(&sandbox).len(), 1);
    ask(&mut terminal, "\r");
    terminal.wait_for("Seen.");
    let request = side_requests(&sandbox).pop().unwrap();
    let found = results(&request);
    assert_eq!(
        (found[..3].to_vec(), found.len()),
        (vec!["Not run: the user rejected another call of this response.", "Not run: the user rejected this call.", "walrus"], 4)
    );

    // Without another choice, the classifier is the model of the main agent, and it gets what the user has said there.
    terminal.write("/permissions auto\r");
    terminal.wait_for("auto mode");
    terminal.write("Look\r");
    wait_until(&mut terminal.sai, || side_requests(&sandbox).len() == 5);
    let checks = sandbox.requests().into_iter().filter(|request| last(request).ends_with("Decide about pending_call."));
    let checks: Vec<String> = checks.map(|request| last(&request).into()).collect();
    assert!(checks.len() == 1 && checks[0].contains("Use no web page") && checks[0].contains("\"text\": \"Look\""), "{checks:?}");
    terminal.close();
}

#[test]
fn a_side_chat_whose_question_waits_behind_another_one_says_so() {
    let can_answer = Arc::new(AtomicBool::new(false));
    let answers = can_answer.clone();
    let sandbox = Sandbox::new("side-behind", move |_, request| {
        if !is_side(request) {
            return calls(&[("bash", json!({ "command": "ls" }))]);
        }
        while !answers.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
        }
        calls(&[("web_fetch", json!({ "url": "http://127.0.0.1:1/" }))])
    });
    sandbox.choose(&json!({ "permissions": "manual" }));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.resize(120, 24);
    terminal.write("/btw Look\r");
    terminal.wait_for("Working");
    terminal.wait_for("esc interrupt");
    // A click on the main input, because esc would stop the answer.
    terminal.click(10, 22);
    terminal.write("Go\r");
    terminal.wait_for("Allow bash?");
    assert!(terminal.has("Working"));
    can_answer.store(true, Ordering::Relaxed);
    terminal.wait_until_gone("Working");
    assert!(terminal.has("Allow bash?"));
    terminal.close();
}

#[test]
fn ctrl_x_starts_an_empty_side_chat_and_leaves_the_rest_alone() {
    let sandbox = Sandbox::new("side-clear", |_, request| match last(request) {
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Find it" }))]),
        "<task>\nFind it\n</task>" => calls(&[("bash", json!({ "command": "until [ -e go ]; do sleep 0.05; done" }))]),
        content if content.starts_with("Started subagent") => text("Started."),
        content if content.contains("status=\"completed\"") => text("Bye."),
        content if content.ends_with("Slow") => {
            std::thread::sleep(Duration::from_secs(3));
            text("Too late.")
        }
        content if is_side(request) => text(&format!("Answer to {}.", content.lines().last().unwrap())),
        _ => text("Done."),
    });
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("Go\r");
    terminal.wait_for("Started.");
    terminal.write("/btw\r");
    terminal.wait_for("Ask a side question");
    // There is nothing to clear, and the key is not for the subagent.
    assert!(!terminal.has("ctrl+x"));
    terminal.write("\x18One\r");
    terminal.wait_for("Answer to One.");
    terminal.wait_for("enter ask · esc back · ctrl+d close · ctrl+x clear chat");
    // In a narrow panel, the keys that matter less give way.
    terminal.resize(120, 24);
    terminal.wait_for("│ esc back · ctrl+d close · ctrl+x clear chat");
    terminal.resize(90, 24);
    terminal.wait_for("│ ctrl+d close · ctrl+x clear chat");
    terminal.resize(80, 24);
    terminal.write("draft");
    terminal.wait_for("› draft");
    terminal.wait_for("ctrl+c clear · ctrl+x clear chat");
    terminal.write("\x18");
    terminal.wait_until_gone("Answer to One.");
    terminal.wait_for("› draft");
    assert!(terminal.has("Side chat"));

    // During an answer, a question that waits returns to the input too.
    terminal.write("\x03Slow\r");
    terminal.wait_for("Working");
    terminal.write("Two\r");
    terminal.wait_for("next Two");
    terminal.write("half");
    terminal.wait_for("› half");
    terminal.write("\x18");
    terminal.wait_until_gone("Slow");
    terminal.wait_for("› Two");
    terminal.wait_for("  half");
    assert!(!terminal.has("Working"));
    terminal.write("\x03Three\r");
    terminal.wait_for("Answer to Three.");
    let request = side_requests(&sandbox).pop().unwrap();
    assert!(messages(&request).len() == 6 && last(&request).ends_with("questions and answers.\n</sai>\n\nThree"), "{}", last(&request));
    // The first key made no file, and the old chats stay.
    assert_eq!(side_files(&sandbox).len(), 3);

    terminal.write("\x1b");
    terminal.wait_for("Started.");
    sandbox.write("work/go", "");
    terminal.wait_for("Bye.");
    terminal.close();
    let requests = sandbox.requests();
    assert_eq!(messages(requests.iter().rfind(|request| last(request).contains("status=\"completed\"")).unwrap())[1]["content"], "Go");
    // Those of the old chats count too, also the one that was stopped.
    assert_eq!(sandbox.usage().len(), requests.len());
}

#[test]
fn a_side_question_that_does_not_fit_says_what_is_too_long() {
    let sandbox = Sandbox::new("side-long", |_, request| match last(request) {
        content if ["One", "Four"].iter().any(|text| content.ends_with(text)) => {
            calls(&["a.txt", "b.txt"].map(|path| ("read", json!({ "path": path }))))
        }
        content if ["Hello", "Five"].iter().any(|text| content.ends_with(text)) => {
            text(&format!("Answer to {}.", content.lines().last().unwrap()))
        }
        content if content.ends_with("Six") => {
            let chunk = json!({
                "choices": [{ "delta": { "content": "Half of" }, "finish_reason": "length" }],
                "usage": { "prompt_tokens": 100_000_000, "completion_tokens": 2 },
            });
            Reply::Raw("text/event-stream", format!("data: {chunk}\n\ndata: [DONE]\n\n"))
        }
        content if content.contains("walrus") && !request.to_string().contains("Four") => text("Answer to One."),
        _ => Reply::Error(400, "The prompt is too long."),
    });
    for name in ["a.txt", "b.txt"] {
        sandbox.write(&format!("work/{name}"), &"walrus walrus walrus walrus\n".repeat(1700));
    }
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/btw One\r");
    terminal.wait_for("Answer to One.");
    terminal.write("Two\r");
    terminal.wait_for("The side chat is too long. Clear it with ctrl+x.");
    terminal.wait_for("The prompt is too long.");
    terminal.write("\x18");
    terminal.wait_until_gone("The side chat is too long.");
    terminal.write("Three\r");
    // There is nothing to compact yet.
    terminal.wait_for("The system prompt and the tools leave no room for this question.");
    terminal.write("\x1b");
    terminal.wait_until_gone("Side chat");
    terminal.write("Hello\r");
    terminal.wait_for("Answer to Hello.");
    terminal.write("/btw Three\r");
    terminal.wait_for("The conversation is too long for a side question. Use /compact first.");
    terminal.write("\x18Four\r");
    terminal.wait_for("The question and what was read for it are too large. Ask a smaller one.");

    // Later questions do without the one that did not fit, and hear nothing of work that was never done.
    terminal.write("Five\r");
    terminal.wait_for("Answer to Five.");
    let request = side_requests(&sandbox).pop().unwrap();
    let asked = last(&request);
    assert!(asked.ends_with("questions and answers.\n</sai>\n\nFive") && messages(&request).len() == 4, "{asked}");

    // Some servers end the answer in place of an error.
    terminal.write("Six\r");
    terminal.wait_for("The conversation is too long for a side question. Use /compact first.");
    assert!(terminal.has("Half of"));
    terminal.close();
}

#[test]
fn a_side_chat_follows_the_main_agent_into_another_folder() {
    let sandbox = Sandbox::new("side-folder", |_, request| match last(request) {
        content if content == "Go" || content.ends_with("What?") => calls(&[("read", json!({ "path": "a.txt" }))]),
        content => text(&format!("It says {content}.")),
    });
    std::fs::create_dir(sandbox.path("other")).unwrap();
    sandbox.write("work/a.txt", "walrus");
    sandbox.write("other/a.txt", "beaver");
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/btw What?\r");
    terminal.wait_for("It says walrus.");
    terminal.write("/cd ../other\r");
    terminal.wait_for("/other · ");
    terminal.write("What?\r");
    terminal.wait_for("It says beaver.");
    let request = side_requests(&sandbox).pop().unwrap();
    assert_eq!(request.to_string().matches("The working directory changed from").count(), 1);
    assert_eq!(results(&request), ["walrus", "beaver"]);

    // The server gives the first call of the main agent the same ID as that of the side chat.
    terminal.write("\x1b");
    terminal.wait_until_gone("Side chat");
    terminal.write("Go\r");
    wait_until(&mut terminal.sai, || sandbox.requests().len() == 6);
    terminal.wait_until_gone("Working");
    terminal.write("/btw Sure?\r");
    wait_until(&mut terminal.sai, || sandbox.requests().len() == 7);
    assert_eq!(results(&side_requests(&sandbox).pop().unwrap()), ["beaver", "walrus", "beaver"]);
    terminal.close();
}

#[test]
fn a_window_that_the_server_names_counts_for_the_rest_of_the_answer() {
    let sandbox = Sandbox::new("side-window", |_, request| match last(request) {
        _ if request["max_tokens"].as_u64().unwrap() > 25_000 => {
            Reply::Error(400, "This model's maximum context length is 32000 tokens. However, you requested 104000 tokens.")
        }
        content if content.ends_with("Look") => calls(&[("read", json!({ "path": "a.txt" }))]),
        _ => {
            let choice = json!({ "message": { "content": "Half of" }, "finish_reason": "length" });
            let usage = json!({ "prompt_tokens": 31_990, "completion_tokens": 10 });
            Reply::Raw("application/json", json!({ "choices": [choice], "usage": usage }).to_string())
        }
    });
    sandbox.configure("max_tokens = 100000");
    sandbox.write("work/a.txt", "walrus");
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/btw Look\r");
    terminal.wait_for("The system prompt and the tools leave no room for this question.");
    // Only the first one was refused.
    assert_eq!(side_requests(&sandbox).len(), 3);
    terminal.close();
}
