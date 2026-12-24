use std::process::Command;

use serde_json::{Value, json};

use crate::sandbox::{Sandbox, calls, last, messages, text};

/// Answers with string IDs and prints other text, as some servers do.
pub const MCP_SERVER: &str = r#"echo "Server started"
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *initialize\"*) result='{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"demo","version":"1"}}' ;;
    *tools/list*) result='{"tools":[{"name":"echo","description":"Echo.","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}},{"name":"shout","description":"Say it loudly.\nAnnoys people."},{"name":"odd","inputSchema":{"properties":{"bad name!":{}}}}],"nextCursor":""}' ;;
    *broken*) printf '{"id":%s,"error":{"message":"'$(printf '%030000d' 0)'"}}\n' "$id"; continue ;;
    *long*) result='{"content":[{"type":"text","text":"start'$(printf '%030000d' 0)'end"}]}' ;;
    *tools/call*) result='{"content":[{"type":"text","text":"heard: over here"}]}' ;;
  esac
  [ -n "$id" ] && printf '{"jsonrpc":"2.0","id":"%s","result":%s}\n' "$id" "$result"
done
"#;

#[test]
fn mcp_tools_are_offered_and_called() {
    let sandbox = Sandbox::new("mcp", |number, _| match number {
        0 => calls(&[
            ("mcp__demo__echo", json!({ "text": "over here" })),
            ("mcp__demo__echo", json!({ "text": "long" })),
            ("mcp__demo__echo", json!({ "text": "broken" })),
        ]),
        _ => text("Echoed."),
    });
    // The server of the project is used and not the one of the user with the same name.
    std::fs::create_dir_all(sandbox.path("work/.sai")).unwrap();
    std::fs::create_dir_all(sandbox.path("work/src")).unwrap();
    let server = json!({ "command": "sh", "args": ["server.sh"], "tools": ["echo", "nope", "odd"], "exposure": "direct" });
    sandbox.write("work/.sai/mcp.json", &json!({ "mcpServers": { "demo": server } }).to_string());
    let moved = json!({ "command": "sh", "cwd": sandbox.path("gone"), "exposure": "direct" });
    let others = json!({ "demo": { "command": "false" }, "web": {}, "moved": moved });
    sandbox.write("home/mcp.json", &json!({ "mcpServers": others }).to_string());
    sandbox.write("work/server.sh", MCP_SERVER);
    // The server starts in the folder of its project.
    let output = sandbox.command(&["-p", "Echo"]).current_dir(sandbox.path("work/src")).output().unwrap();
    assert_eq!(output.stdout, b"Echoed.\n");
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("The MCP server web in ~/mcp.json is not available. Its entry needs either command or url.\n"), "{error}");
    assert!(error.contains(&format!("Cannot run sh: The folder {} does not exist.\n", sandbox.path("gone").display())), "{error}");
    assert!(error.contains("The MCP server demo has no tool named nope.\n"), "{error}");
    assert!(error.contains("The tool odd of the MCP server demo is left out, because "), "{error}");
    let requests = sandbox.requests();
    assert_eq!(messages(&requests[1])[3]["content"], "heard: over here");

    // A long result is cut, and the rest can be read from a file.
    let (cut, path) = messages(&requests[1])[4]["content"].as_str().unwrap().split_once("[Full result: ").unwrap();
    assert!(cut.len() < 21_000 && cut.starts_with("start0") && cut.trim_end().ends_with("0end"));
    assert_eq!(std::fs::read_to_string(path.trim_end_matches(']')).unwrap().len(), 30_008);
    // An error too.
    assert!(last(&requests[1]).len() < 21_000 && last(&requests[1]).contains("[Full result: "));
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
            "Loaded. You can call these tools from your next response on:\n\
             - mcp__demo__shout: Say it loudly.\n\nThese MCP servers are not available: gone.",
            "Loaded. You can call these tools from your next response on:\n\
             - mcp__demo__echo: Echo.\n\nAlready loaded: mcp__demo__shout.\n\nThese MCP servers are not available: gone.",
            "heard: over here",
            "heard: over here",
        ]
    );
}

#[test]
fn compaction_waits_for_the_servers_of_its_tools() {
    let sandbox = Sandbox::new("mcp-compact", |_, _| text("Hello."));
    let server =
        json!({ "command": "sh", "args": ["-c", "sleep 0.5; exec sh server.sh"], "exposure": "direct", "cwd": sandbox.path("work") });
    sandbox.write("home/mcp.json", &json!({ "mcpServers": { "demo": server } }).to_string());
    sandbox.write("work/server.sh", MCP_SERVER);
    sandbox.configure("context_window = 32000");
    sandbox.answer(&["-p", &"some words ".repeat(5000)]);
    // The conversation is compacted before the message is sent.
    sandbox.answer(&["-c", "-p", &"some words ".repeat(3000)]);

    let requests = sandbox.requests();
    assert_eq!((requests.len(), &requests[1]["tool_choice"]), (3, &json!("none")));
    assert!(requests[1]["tools"] == requests[0]["tools"]);
}

#[test]
fn a_failed_mcp_server_is_named_with_its_last_words() {
    let sandbox = Sandbox::new("mcp-failed", |_, _| text("Hello."));
    sandbox.write(
        "home/mcp.json",
        r#"{ "mcpServers": {
            "demo": { "command": "sh", "args": ["-c", "sleep 0.3; echo No token. >&2; exit 3"] },
            "late": { "command": "sh", "args": ["-c", "read x; echo '{\"id\":1,\"result\":{}}'; echo No license. >&2; sleep 60 & exit 3"] },
            "web": { "url": "localhost:1/mcp?key=secret" }
        } }"#,
    );
    // The server of another sai still writes to the log.
    std::fs::create_dir_all(sandbox.path("home/logs")).unwrap();
    let log = std::fs::File::create(sandbox.path("home/logs/mcp-demo.log")).unwrap();
    let mut other =
        Command::new("sh").args(["-c", "for i in $(seq 100); do echo Other. >&2; sleep 0.02; done"]).stderr(log).spawn().unwrap();
    // It fails after the answer has come.
    let output = sandbox.sai(&["-p", "Hello"]);
    other.kill().unwrap();
    other.wait().unwrap();
    assert_eq!((output.status.code(), output.stdout.as_slice()), (Some(0), b"Hello.\n".as_slice()));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.starts_with("sai: The MCP server demo in ~/mcp.json is not available. It ended at start.\nNo token.\nLog: "), "{error}");
    // One that ends after the handshake, and leaves a child that has its output.
    assert!(error.contains("The MCP server late in ~/mcp.json is not available. It ended at start.\nNo license.\nLog: "), "{error}");
    assert!(error.contains("The MCP server web in ~/mcp.json is not available. Its url must start with http:// or https://.\n"), "{error}");
}
