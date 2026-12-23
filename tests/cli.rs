//! Runs the real program against a scripted model server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// What the server does with a request.
enum Reply {
    /// The deltas of one response and its finish reason.
    Stream(Vec<Value>, &'static str),
    /// A content type and a body, sent as they are.
    Raw(&'static str, String),
    Error(u16, &'static str),
}

fn text(text: &str) -> Reply {
    Reply::Stream(vec![json!({ "content": text })], "stop")
}

/// Refuses requests that do not fit the window, as a real server does.
fn within(window: usize, request: &Value, reply: Reply) -> Reply {
    let size = request["messages"].to_string().len() / 4 + request["max_tokens"].as_u64().unwrap_or(0) as usize;
    if size > window { Reply::Error(400, "The prompt is longer than the context length of this model") } else { reply }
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

    /// Adds settings to the model in the config.
    fn configure(&self, settings: &str) {
        let config = std::fs::read_to_string(self.path("home/config.toml")).unwrap();
        self.write("home/config.toml", &config.replace("{ id = \"m\" }", &format!("{{ id = \"m\", {settings} }}")));
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sai"));
        command.args(args).current_dir(self.path("work")).env("SAI_HOME", self.path("home")).env("HOME", self.path("home"));
        command.stdin(Stdio::null());
        command
    }

    fn sai(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn answer(&self, args: &[&str]) -> String {
        let output = self.sai(args);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }

    /// The file of the only session.
    fn session_file(&self) -> PathBuf {
        std::fs::read_dir(self.path("home/sessions")).unwrap().next().unwrap().unwrap().path().join("session.jsonl")
    }

    /// Writes the entry that /tree writes, to continue after an entry.
    fn go_to(&self, after: usize) {
        let mut file = std::fs::File::options().append(true).open(self.session_file()).unwrap();
        writeln!(file, "{}", json!({ "type": "branch", "after": after })).unwrap();
    }

    /// Input and output tokens of each request, as the session and its subagents have stored them.
    fn usage(&self) -> Vec<(u64, u64)> {
        self.usage_entries().iter().map(|entry| (entry["input"].as_u64().unwrap(), entry["output"].as_u64().unwrap())).collect()
    }

    /// What each request has cost.
    fn costs(&self) -> Vec<f64> {
        self.usage_entries().iter().map(|entry| entry["cost"].as_f64().unwrap_or(0.0)).collect()
    }

    fn usage_entries(&self) -> Vec<Value> {
        let list = |folder: PathBuf| std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
        let files = list(self.path("home/sessions")).flat_map(list).filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"));
        let text: String = files.map(|path| std::fs::read_to_string(path).unwrap()).collect();
        let entries = text.lines().map(|line| serde_json::from_str::<Value>(line).unwrap());
        entries.filter(|entry| entry["type"] == "usage").collect()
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
        Reply::Raw(kind, data) => (200, kind, data),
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
fn a_model_is_found_by_its_id_when_only_one_provider_has_it() {
    let sandbox = Sandbox::new("models", |_, _| text("Hello."));
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    let other = config.replace("mock", "other").replace("{ id = \"m\" }", "{ id = \"m\" }, { id = \"n\" }");
    sandbox.write("home/config.toml", &format!("model = \"mock/typo\"\n{config}{other}"));

    sandbox.answer(&["-m", "n", "-p", "Hello"]);
    assert_eq!(sandbox.requests()[0]["model"], "n");
    let error = |args: &[&str]| String::from_utf8(sandbox.sai(args).stderr).unwrap();
    assert_eq!(error(&["-m", "m", "-p", "Hello"]), "sai: There is no model named m. Available: mock/m, other/m, other/n.\n");
    assert_eq!(error(&["-p", "Hello"]), "sai: The model mock/typo is not available. Using mock/m.\n");

    // A server that is down is named, also when another one answers. Nothing listens on port 1.
    sandbox.write("home/config.toml", &format!("{config}[providers.down]\nbase_url = \"http://127.0.0.1:1/v1\"\n"));
    let error = error(&["-p", "Hello"]);
    assert!(error.starts_with("sai: Cannot list the models of down. Cannot connect to http://127.0.0.1:1: "), "{error}");
    assert!(error.ends_with(". Is the server running?\n"), "{error}");
}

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
fn a_session_continues_by_its_name_and_other_words_are_a_prompt() {
    let sandbox = Sandbox::new("name", |_, _| text("Hello."));
    sandbox.answer(&["-p", "first"]);

    // Writes the name where /rename writes it for the list of sessions.
    let file = std::fs::read_dir(sandbox.path("home/sessions")).unwrap().next().unwrap().unwrap().path().join("meta.json");
    let mut meta: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    meta["name"] = json!("Login page");
    std::fs::write(&file, meta.to_string()).unwrap();

    sandbox.answer(&["--resume", "login page", "-p", "second"]);
    assert_eq!(messages(&sandbox.requests()[1]).iter().filter(|message| message["role"] == "user").count(), 2);
    let output = sandbox.sai(&["--resume", "login", "-p", "third"]);
    assert!(String::from_utf8_lossy(&output.stderr).contains("needs the ID or the name of a session"));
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
fn reasoning_stays_when_the_effort_changes() {
    let reply = |_: usize, _: &Value| Reply::Stream(vec![json!({ "reasoning_content": "Hm." }), json!({ "content": "Done." })], "stop");
    let sandbox = Sandbox::new("effort-reasoning", reply);
    sandbox.configure("effort = [\"low\", \"high\"]");
    sandbox.answer(&["-p", "One"]);
    // As /effort writes it.
    let mut file = std::fs::File::options().append(true).open(sandbox.session_file()).unwrap();
    writeln!(file, "{}", json!({ "type": "model", "model": "mock/m", "level": "low" })).unwrap();
    sandbox.answer(&["-c", "-p", "Two"]);

    let requests = sandbox.requests();
    assert_eq!([&requests[0]["reasoning_effort"], &requests[1]["reasoning_effort"]], ["high", "low"]);
    assert_eq!(messages(&requests[1])[2]["reasoning_content"], "Hm.");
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
    assert!(messages(retried)[1..].iter().any(|message| message["content"].as_str().unwrap().contains("Summary of the work.")));
    assert!(messages(retried).len() < messages(&requests[2]).len());
    assert!(last(retried).ends_with("Third"));
    // The refused request and the summary count too.
    assert_eq!(sandbox.usage().len(), requests.len());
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

/// Answers with string IDs and prints other text, as some servers do.
const MCP_SERVER: &str = r#"echo "Server started"
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *initialize\"*) result='{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"demo","version":"1"}}' ;;
    *tools/list*) result='{"tools":[{"name":"echo","description":"Echo.","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}},{"name":"shout","description":"Say it loudly.\nAnnoys people."},{"name":"odd","inputSchema":{"properties":{"bad name!":{}}}}],"nextCursor":""}' ;;
    *long*) result='{"content":[{"type":"text","text":"start'$(printf '%030000d' 0)'end"}]}' ;;
    *tools/call*) result='{"content":[{"type":"text","text":"heard: over here"}]}' ;;
  esac
  [ -n "$id" ] && printf '{"jsonrpc":"2.0","id":"%s","result":%s}\n' "$id" "$result"
done
"#;

#[test]
fn mcp_tools_are_offered_and_called() {
    let sandbox = Sandbox::new("mcp", |number, _| match number {
        0 => calls(&[("mcp__demo__echo", json!({ "text": "over here" })), ("mcp__demo__echo", json!({ "text": "long" }))]),
        _ => text("Echoed."),
    });
    // The server of the project is used and not the one of the user with the same name.
    std::fs::create_dir_all(sandbox.path("work/.sai")).unwrap();
    std::fs::create_dir_all(sandbox.path("work/src")).unwrap();
    let server = json!({ "command": "sh", "args": ["server.sh"], "tools": ["echo", "nope", "odd"], "exposure": "direct" });
    sandbox.write("work/.sai/mcp.json", &json!({ "mcpServers": { "demo": server } }).to_string());
    sandbox.write("home/mcp.json", r#"{ "mcpServers": { "demo": { "command": "false" }, "web": {} } }"#);
    sandbox.write("work/server.sh", MCP_SERVER);
    // The server starts in the folder of its project.
    let output = sandbox.command(&["-p", "Echo"]).current_dir(sandbox.path("work/src")).output().unwrap();
    assert_eq!(output.stdout, b"Echoed.\n");
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("The MCP server web in ~/mcp.json is not available. Its entry needs either command or url.\n"), "{error}");
    assert!(error.contains("The MCP server demo has no tool named nope.\n"), "{error}");
    assert!(error.contains("The tool odd of the MCP server demo is left out, because "), "{error}");
    let requests = sandbox.requests();
    assert_eq!(messages(&requests[1])[3]["content"], "heard: over here");

    // A long result is cut, and the rest can be read from a file.
    let (cut, path) = last(&requests[1]).split_once("[Full result: ").unwrap();
    assert!(cut.len() < 21_000 && cut.starts_with("start0") && cut.trim_end().ends_with("0end"));
    assert_eq!(std::fs::read_to_string(path.trim_end_matches(']')).unwrap().len(), 30_008);
}

#[test]
fn mcp_tools_on_demand_are_declared_once_they_were_searched() {
    let sandbox = Sandbox::new("tool-search", |number, _| match number {
        0 => calls(&[("mcp__demo__echo", json!({ "text": "too early" })), ("tool_search", json!({ "query": "weather forecast" }))]),
        1 => calls(&[("tool_search", json!({ "query": "loudly" }))]),
        2 => calls(&[("tool_search", json!({ "query": "demo tools" })), ("mcp__demo__shout", json!({}))]),
        3 => calls(&[("mcp__demo__echo", json!({ "text": "over here" }))]),
        _ => text("Done."),
    });
    let server = |settings: Value| {
        let mut server = json!({ "command": "sh", "args": [sandbox.path("work/server.sh")] });
        server.as_object_mut().unwrap().extend(settings.as_object().unwrap().clone());
        server
    };
    let servers = json!({
        "demo": server(json!({ "description": "Says things." })),
        "gone": { "command": "false" },
        "off": server(json!({ "disabled": true })),
        "plain": server(json!({ "exposure": "direct", "tools": ["shout"] })),
    });
    sandbox.write("home/mcp.json", &json!({ "mcpServers": servers }).to_string());
    sandbox.write("work/server.sh", MCP_SERVER);

    let output = sandbox.sai(&["-p", "Shout"]);
    assert_eq!(output.stdout, b"Done.\n");
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.starts_with("sai: The MCP server gone in ~/mcp.json is not available."), "{error}");
    sandbox.answer(&["-c", "-p", "Again"]);
    sandbox.go_to(0);
    sandbox.answer(&["-c", "-p", "Other"]);

    let requests = sandbox.requests();
    let tools = |request: &Value| -> Vec<String> {
        request["tools"].as_array().unwrap().iter().map(|tool| tool["function"]["name"].as_str().unwrap().into()).collect()
    };
    let first = tools(&requests[0]);
    assert_eq!(first[8..], ["tool_search", "subagent", "mcp__plain__shout"]);
    let added: Vec<String> = requests.iter().map(|request| tools(request)[first.len()..].join(" ")).collect();
    let both = "mcp__demo__shout mcp__demo__echo";
    assert_eq!(added, ["", "", "mcp__demo__shout", both, both, both, ""]);
    for request in &requests {
        assert!(request["tools"].as_array().unwrap().starts_with(requests[0]["tools"].as_array().unwrap()));
        assert_eq!(messages(request)[0], messages(&requests[0])[0]);
    }
    let system = messages(&requests[0])[0]["content"].as_str().unwrap();
    assert!(system.contains("load them with tool_search:\n- demo: Says things.\n- gone\n\n"), "{system}");

    let results: Vec<&str> = messages(&requests[4])
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().unwrap())
        .collect();
    assert_eq!(
        results,
        [
            "Not run: mcp__demo__echo is not loaded. Load it with tool_search first, then call it.",
            "No tool matches. Try other words, or the name of a server.\n\nThese MCP servers are not available: gone.",
            "Loaded. You can call these tools from your next response on:\n- mcp__demo__shout: Say it loudly.\n\nThese MCP servers are not available: gone.",
            "Loaded. You can call these tools from your next response on:\n- mcp__demo__echo: Echo.\n\nAlready loaded: mcp__demo__shout.\n\nThese MCP servers are not available: gone.",
            "heard: over here",
            "heard: over here",
        ]
    );
}

#[test]
fn a_failed_mcp_server_is_named_with_its_last_words() {
    let sandbox = Sandbox::new("mcp-failed", |_, _| text("Hello."));
    sandbox.write(
        "home/mcp.json",
        r#"{ "mcpServers": { "demo": { "command": "sh", "args": ["-c", "sleep 0.3; echo No token. >&2; exit 3"] } } }"#,
    );
    // It fails after the answer has come.
    let output = sandbox.sai(&["-p", "Hello"]);
    assert_eq!((output.status.code(), output.stdout.as_slice()), (Some(0), b"Hello.\n".as_slice()));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.starts_with("sai: The MCP server demo in ~/mcp.json is not available. It ended at start.\nNo token.\nLog: "), "{error}");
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
fn compaction_leaves_room_for_the_summary() {
    let sandbox = Sandbox::new("room", |number, request| {
        let reply = match number {
            _ if request["tool_choice"] == "none" => match request["max_tokens"].as_u64() {
                Some(limit) if limit < 1000 => Reply::Stream(vec![json!({ "content": "Cut" })], "length"),
                _ => text("Summary of the work."),
            },
            0..3 => calls(&[("bash", json!({ "command": format!("yes 'some words' | head -c 45000 # {number}") }))]),
            _ => text("Done."),
        };
        within(32_000, request, reply)
    });
    sandbox.configure("context_window = 32000, max_tokens = 8192");
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Done.");
}

#[test]
fn a_history_that_does_not_fit_is_shortened_for_the_summary() {
    let sandbox = Sandbox::new("shorten", |_, request| {
        let compacting = request["tool_choice"] == "none";
        within(20_000, request, text(if compacting { "Summary of the log." } else { "Here." }))
    });
    // The server has less room than the config says.
    sandbox.configure("context_window = 32000");
    assert_eq!(sandbox.answer(&["-p", &"error at line; ".repeat(8000)]), "Here.");
    assert_eq!(sandbox.answer(&["-c", "-p", "Hello?"]), "Here.");
    assert!(messages(sandbox.requests().last().unwrap())[1]["content"].as_str().unwrap().contains("Summary of the log."));
}

#[test]
fn background_children_end_with_their_command() {
    let sandbox = Sandbox::new("children", |number, _| match number {
        0 => calls(&[("bash", json!({ "command": "sleep 300 > /dev/null 2>&1 & echo $! > pid; echo started" }))]),
        _ => text("Done."),
    });
    assert_eq!(sandbox.answer(&["-p", "Start it"]), "Done.");
    let pid = std::fs::read_to_string(sandbox.path("work/pid")).unwrap();
    assert!(!Command::new("kill").args(["-0", pid.trim()]).stderr(Stdio::null()).status().unwrap().success());
    let requests = sandbox.requests();
    let result = last(&requests[1]);
    assert!(result.starts_with("started") && result.ends_with("were stopped when it ended.]"), "{result}");
}

#[test]
fn a_failed_run_does_not_wait_for_subagents() {
    let sandbox = Sandbox::new("failed", |_, request| match last(request) {
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Wait", "task": "Wait" }))]),
        "Wait" => calls(&[("bash", json!({ "command": "sleep 300" }))]),
        _ => Reply::Error(400, "No such option"),
    });
    let output = sandbox.sai(&["-p", "Go"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("No such option"));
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

#[test]
fn a_response_that_breaks_off_is_requested_again() {
    let sandbox = Sandbox::new("broken", |number, _| match number {
        0 => {
            let half = json!({ "choices": [{ "delta": { "content": "Half of" }, "finish_reason": "" }], "usage": { "prompt_tokens": 9, "completion_tokens": 2 } });
            Reply::Raw("text/event-stream", format!("data: {half}\n\n"))
        }
        // The last line comes without a line end.
        _ => Reply::Raw("text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"All\"},\"finish_reason\":\"stop\"}]}".into()),
    });
    assert_eq!(sandbox.answer(&["-p", "Hello"]), "All");
    assert_eq!(sandbox.requests().len(), 2);
    assert_eq!(sandbox.usage(), [(9, 2), (0, 0)]);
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

#[test]
fn answers_and_errors_can_come_without_a_stream() {
    let sandbox = Sandbox::new("json", |number, _| {
        let reply = match number {
            0 => json!({ "choices": [{ "message": { "content": "Hello." }, "finish_reason": "stop" }] }),
            1 => json!({ "choices": [{ "message": { "content": null, "refusal": "I cannot." }, "finish_reason": "stop" }] }),
            _ => json!({ "error": { "message": "No such model", "code": 404 } }),
        };
        Reply::Raw("application/json", reply.to_string())
    });
    assert_eq!(sandbox.answer(&["-p", "Hello"]), "Hello.");
    assert_eq!(sandbox.answer(&["-p", "Hello"]), "I cannot.");
    let output = sandbox.sai(&["-p", "Hello"]);
    assert!(String::from_utf8_lossy(&output.stderr).contains("No such model"));
    assert_eq!(sandbox.requests().len(), 3);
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
    assert!(last(other).starts_with("The user continued from an earlier point.") && last(other).ends_with("\n\nother"), "{}", last(other));
    assert!(messages(more).starts_with(messages(other)));
    // The other branch did no work, so nothing is new here.
    assert!(messages(third).starts_with(messages(worked)));
    assert_eq!((last(more), last(third)), ("more", "third"));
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

#[test]
fn only_after_a_crash_the_model_hears_that_tasks_were_lost() {
    let sandbox = Sandbox::new("crash", |_, request| match last(request) {
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Look" }))]),
        "Look" => calls(&[("bash", json!({ "command": "touch looking; [ -e fast ] || exec sleep 5" }))]),
        content if content.starts_with("Results of subagents") => text("Reported."),
        _ => text("Yes."),
    });
    let is_told = |request: &Value| messages(request).iter().any(|message| message.to_string().contains("The session was opened again"));
    let mut child = sandbox.command(&["-p", "Go"]).stdout(Stdio::null()).spawn().unwrap();
    while !sandbox.path("work/looking").exists() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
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

/// Talks like Claude Code and writes down what it gets.
const CLAUDE: &str = r#"#!/bin/sh
log="$HOME/claude-$(ls "$HOME" | grep -c '^claude-').log"
printf '%s key=%s%s limit=%s\n' "$*" "$ANTHROPIC_API_KEY" "$ANTHROPIC_BASE_URL" "$MCP_TOOL_TIMEOUT" > "$log"
case "$*" in *--resume*) [ -e "$HOME/gone" ] && { echo "No conversation found with session ID" >&2; exit 1; } ;; esac
while [ $# -gt 0 ]; do [ "$1" = --system-prompt-file ] && cat "$2" > "$HOME/system.md"; shift; done
say() { printf '%s\n' "$1"; }
count=0
# Each message costs a dollar.
total() { echo $(($(wc -l < "$HOME/spent" 2>/dev/null || echo 0))); }
message() {
  count=$((count + 1))
  echo >> "$HOME/spent"
  say '{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":5}}}}'
  say '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":'"$1"'}}'
  say '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":'"$2"'}}'
  say '{"type":"assistant","session_id":"session-'$$'","uuid":"answer-'$$-$count'"}'
  say '{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"'$3'"},"usage":{"output_tokens":3}}}'
  say '{"type":"stream_event","event":{"type":"message_stop"}}'
  [ $3 = tool_use ] || say '{"type":"result","total_cost_usd":'$(total)'}'
}
hear() { read -r line && say "$line" >> "$log"; }
# Claude Code answers a call of a tool that it does not have itself, and goes on.
refuse() {
  message '{"type":"tool_use","id":"call-'$$'","name":"mcp__sai__'$1'"}' '{"type":"input_json_delta","partial_json":"{}"}' tool_use
  error='<tool_use_error>Error: No such tool available: mcp__sai__'$1'</tool_use_error>'
  say '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"call-'$$'","content":"'"$error"'"}]}}'
  message '{"type":"text"}' '{"type":"text_delta","text":"Yes."}' end_turn
}
request() { say '{"type":"control_request","request_id":"'$1'","request":{"subtype":"mcp_message","message":{"id":7,"method":'"$2"'}}}'; }
while hear; do
  case "$line" in
    *'"subtype":"initialize"'*)
      id=${line#*'"request_id":"'}
      request list '"tools/list"'
      say '{"type":"control_response","response":{"request_id":"'${id%%'"'*}'","response":{"models":[{"value":"default"},{"value":"haiku"}]}}}' ;;
    *'"request_id":"list"'*) ;;
    *'"subtype":"get_usage"'*)
      say '{"type":"control_response","response":{"request_id":"usage","response":{"session":{"total_cost_usd":'$(total)'}}}}' ;;
    *tools/list_changed*) request list '"tools/list"' ;;
    *'"shouldQuery":false'*) say '{"type":"result"}' ;;
    *'Use a new tool'*)
      message '{"type":"tool_use","id":"call-'$$'","name":"mcp__sai__tool_search"}' '{"type":"input_json_delta","partial_json":"{\"query\":\"echo\"}"}' tool_use
      # sai adds it when the message begins, so it can be called at its end.
      hear; request list '"tools/list"'; hear
      request call '"tools/call","params":{"name":"tool_search","_meta":{"claudecode/toolUseId":"call-'$$'"}}' ;;
    *'Use a wrong tool'*) refuse gone ;;
    *'"mcp_response"'*) message '{"type":"text"}' '{"type":"text_delta","text":"It says walrus."}' end_turn ;;
    *'"type":"user"'*'Read a.txt'* | *'Read a.txt'*'"type":"user"'*)
      message '{"type":"tool_use","id":"call-'$$'","name":"mcp__sai__read"}' '{"type":"input_json_delta","partial_json":"{\"path\":\"a.txt\"}"}' tool_use
      request call '"tools/call","params":{"name":"read","arguments":{"path":"a.txt"},"_meta":{"claudecode/toolUseId":"call-'$$'"}}' ;;
    *'"type":"user"'*) message '{"type":"text"}' '{"type":"text_delta","text":"Yes."}' end_turn ;;
  esac
done
"#;

#[test]
fn claude_code_keeps_the_conversation_and_sai_runs_the_tools() {
    let sandbox = Sandbox::new("claude-code", |_, _| text("Not asked."));
    std::fs::create_dir_all(sandbox.path("bin")).unwrap();
    sandbox.write("bin/claude", CLAUDE);
    std::fs::set_permissions(sandbox.path("bin/claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
    sandbox.write("home/config.toml", "[providers.claude-code]\ntype = \"claude-code\"\n");
    sandbox.write("work/a.txt", "walrus");

    // What sai prints, its errors, and each start of Claude Code with the messages that it got.
    let run = |args: &[&str]| {
        let path = format!("{}:{}", sandbox.path("bin").display(), std::env::var("PATH").unwrap());
        let mut command = sandbox.command(args);
        command.env("PATH", path).env("ANTHROPIC_API_KEY", "other").env("ANTHROPIC_BASE_URL", "http://other").env("MCP_TOOL_TIMEOUT", "1");
        let output = command.output().unwrap();
        let logs = (0..).map(|number| sandbox.path(&format!("home/claude-{number}.log"))).take_while(|path| path.exists());
        let start = |path: PathBuf| {
            let text = std::fs::read_to_string(&path).unwrap();
            let (arguments, lines) = text.split_once('\n').unwrap();
            (arguments.to_string(), lines.lines().map(|line| serde_json::from_str(line).unwrap()).collect::<Vec<Value>>())
        };
        let starts: Vec<(String, Vec<Value>)> = logs.map(start).collect();
        (0..starts.len()).for_each(|number| std::fs::remove_file(sandbox.path(&format!("home/claude-{number}.log"))).unwrap());
        (String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap(), starts)
    };
    // The role of each message and what it holds, with a mark when it asks for an answer.
    let conversation = |lines: &[Value]| -> Vec<String> {
        let block = |block: &Value| match block["type"].as_str().unwrap() {
            "text" => block["text"].as_str().unwrap().to_string(),
            "tool_use" => format!("{} {}", block["name"].as_str().unwrap(), block["input"]),
            _ => format!("result {}", block["content"][0]["text"].as_str().unwrap()),
        };
        let messages = lines.iter().filter(|line| line["message"].is_object());
        let shown = |line: &Value| {
            let blocks: Vec<String> = line["message"]["content"].as_array().unwrap().iter().map(block).collect();
            let mark = if line["type"] == "user" && line["shouldQuery"].is_null() { "?" } else { "" };
            format!("{}{mark}: {}", line["type"].as_str().unwrap(), blocks.join(" | "))
        };
        messages.map(shown).collect()
    };

    let (answer, _, starts) = run(&["-p", "Read a.txt"]);
    assert_eq!(answer, "It says walrus.\n");
    let (arguments, lines) = starts.last().unwrap();
    assert!(arguments.contains(" --model haiku ") && arguments.contains(" --tools  --setting-sources  "), "{arguments}");
    assert!(arguments.contains(r#" --settings {"crossSessionInbound":"refuse"} "#), "{arguments}");
    assert!(!arguments.contains("--resume") && arguments.ends_with(" key= limit="), "{arguments}");
    let system = std::fs::read_to_string(sandbox.path("home/system.md")).unwrap();
    assert!(system.starts_with("You are sai") && !system.contains("Working directory: "), "{system}");
    assert_eq!(conversation(lines), ["user?: Read a.txt"]);
    let answers = |lines: &[Value], id: &str| -> Vec<Value> {
        let responses = lines.iter().map(|line| &line["response"]).filter(|response| response["request_id"] == id);
        responses.map(|response| response["response"]["mcp_response"]["result"].clone()).collect()
    };
    assert_eq!(answers(lines, "call"), [json!({ "content": [{ "type": "text", "text": "walrus" }] })]);
    let first_tools = answers(lines, "list").remove(0);
    assert_eq!(first_tools["tools"][0]["name"], "read");

    // Claude Code has everything up to the last answer, so it gets only what is new.
    let (answer, error, starts) = run(&["-c", "-p", "Sure?"]);
    assert_eq!((answer.as_str(), error.as_str()), ("Yes.\n", ""));
    let (arguments, lines) = starts.last().unwrap();
    let resumed = arguments.split_once(" --resume session-").unwrap().1;
    let process = resumed.split(' ').next().unwrap();
    assert!(resumed.starts_with(&format!("{process} --resume-session-at answer-{process}-2 ")), "{arguments}");
    assert!(arguments.contains("--fork-session"), "{arguments}");
    assert_eq!(conversation(lines), ["user?: Sure?"]);

    // The session starts with its own tools, or its reasoning would be lost. New ones come after the first answer.
    let server = json!({ "command": "sh", "args": [sandbox.path("home/server.sh")] });
    sandbox.write("home/mcp.json", &json!({ "mcpServers": { "demo": server } }).to_string());
    sandbox.write("home/server.sh", MCP_SERVER);
    let (answer, error, starts) = run(&["-c", "-p", "Use a new tool"]);
    assert_eq!((answer.as_str(), error.as_str()), ("It says walrus.\n", ""));
    let (_, lines) = starts.last().unwrap();
    let told = conversation(lines).concat();
    assert!(told.starts_with("user?: Your instructions have changed.") && told.ends_with(" | Use a new tool"), "{told}");
    assert!(told.contains(" | These tools are new. You can call them from your next response on: mcp__sai__tool_search. "), "{told}");
    let tools = answers(lines, "list");
    assert!(tools.len() == 3 && tools[0] == first_tools, "The session has other tools at its start.");
    let (known, new) = tools[1]["tools"].as_array().unwrap().split_at(first_tools["tools"].as_array().unwrap().len());
    assert!(json!(known) == first_tools["tools"], "The tools of the session have changed.");
    assert_eq!((&new[0]["name"], new.len()), (&json!("tool_search"), 1));
    // Only those at the start of a session are always loaded.
    assert_eq!(known[0]["_meta"], json!({ "anthropic/maxResultSizeChars": 500000, "anthropic/alwaysLoad": true }));
    assert_eq!(new[0]["_meta"], json!({ "anthropic/maxResultSizeChars": 500000 }));

    // From now on, the session has it from the start.
    let (answer, error, starts) = run(&["-c", "-p", "Read a.txt again"]);
    assert_eq!((answer.as_str(), error.as_str()), ("It says walrus.\n", ""));
    let (_, lines) = starts.last().unwrap();
    assert_eq!(conversation(lines), ["user?: Read a.txt again"]);
    assert!(answers(lines, "list") == [tools[2].clone()], "The session has other tools than before.");
    assert_eq!(tools[2]["tools"].as_array().unwrap().last().unwrap()["name"], "demo__echo");

    // Claude Code counts the cost over all processes of a session, and says it at the end of an answer.
    assert_eq!(sandbox.costs(), [0.0, 2.0, 1.0, 0.0, 2.0, 0.0, 2.0]);

    // It no longer has it.
    sandbox.write("home/gone", "");
    let (answer, error, starts) = run(&["-c", "-p", "Really?"]);
    assert_eq!(answer, "Yes.\n");
    assert!(error.contains("the model does not see its earlier reasoning"), "{error}");
    let (arguments, lines) = starts.last().unwrap();
    assert!(!arguments.contains("--resume"), "{arguments}");
    assert_eq!(
        conversation(lines),
        [
            "user: Read a.txt",
            "assistant: mcp__sai__read {\"path\":\"a.txt\"}",
            "user: result walrus",
            "assistant: It says walrus.",
            "user: Sure?",
            "assistant: Yes.",
            "user: Use a new tool",
            "assistant: mcp__sai__tool_search {\"query\":\"echo\"}",
            "user: result Loaded. You can call these tools from your next response on:\n- mcp__demo__echo: Echo.",
            "assistant: It says walrus.",
            "user: Read a.txt again",
            "assistant: mcp__sai__read {\"path\":\"a.txt\"}",
            "user: result walrus",
            "assistant: It says walrus.",
            "user?: Really?"
        ]
    );

    // What it refuses is not run, and the model has heard why.
    std::fs::remove_file(sandbox.path("home/gone")).unwrap();
    let (answer, error, starts) = run(&["-c", "-p", "Use a wrong tool"]);
    assert_eq!((answer.as_str(), error.as_str()), ("Yes.\n", ""));
    assert_eq!(conversation(&starts.last().unwrap().1), ["user?: Use a wrong tool"]);
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    assert!(session.contains(r#"[{"type":"text","text":"There is no tool named gone."}]"#), "{session}");
    assert!(sandbox.requests().is_empty());
}
