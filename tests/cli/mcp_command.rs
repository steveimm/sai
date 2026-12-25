use std::os::unix::fs::{PermissionsExt, symlink};

use serde_json::{Value, json};

use crate::mcp::MCP_SERVER;
use crate::sandbox::{Sandbox, last, messages, text};

fn read(sandbox: &Sandbox, path: &str) -> String {
    std::fs::read_to_string(sandbox.path(path)).unwrap()
}

#[test]
fn only_the_four_words_after_mcp_and_skill_are_commands() {
    let sandbox = Sandbox::new("words", |_, _| text("Hello."));
    for prompt in
        [&["mcp", "servers", "are", "broken,", "why?"][..], &["skill", "issue"], &["mcp list"], &["-m", "mock/m", "skill", "list"]]
    {
        let error = sandbox.error(prompt);
        assert!(error.contains("The interface needs a terminal."), "{prompt:?}: {error}");
    }
    sandbox.answer(&["-p", "mcp", "list"]);
    assert_eq!(last(&sandbox.requests()[0]), "mcp list");

    for (command, usage) in [("mcp", "Usage: sai mcp install"), ("skill", "Usage: sai skill install")] {
        for args in [&[command][..], &[command, "--help"], &[command, "install", "-h"], &[command, "list", "--help"]] {
            assert!(sandbox.answer(args).contains(usage), "{args:?}");
        }
    }
}

#[test]
fn a_server_is_installed_changed_used_and_removed() {
    let sandbox = Sandbox::new("mcp-command", |_, _| text("Hello."));
    // sai needs no valid config for this.
    let config = read(&sandbox, "home/config.toml");
    sandbox.write("home/config.toml", "wrong");
    sandbox.write("work/server.sh", MCP_SERVER);
    let script = sandbox.path("work/server.sh").display().to_string();

    let added = sandbox.answer(&["mcp", "install", "--description", "Says things.", "--env", "A=${B}=c", "demo", "sh", &script, "--env"]);
    assert_eq!(added, "Added demo to ~/mcp.json.\nRun /reload in an open sai.");
    let entry = |name: &str| serde_json::from_str::<Value>(&read(&sandbox, "home/mcp.json")).unwrap()["mcpServers"][name].clone();
    let expected = json!({ "command": "sh", "args": [script, "--env"], "env": { "A": "${B}=c" }, "description": "Says things." });
    assert_eq!(entry("demo"), expected);
    assert_eq!(std::fs::metadata(sandbox.path("home/mcp.json")).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(sandbox.error(&["mcp", "install", "demo", "x"]), "sai: demo is already in ~/mcp.json. Change it with sai mcp update.");

    sandbox.answer(&["mcp", "update", "demo", "sh", &script]);
    sandbox.answer(&["mcp", "update", "--env", "A=1", "--env", "C=2", "demo"]);
    assert_eq!(entry("demo"), json!({ "command": "sh", "args": [script], "env": { "A": "1", "C": "2" }, "description": "Says things." }));

    // The project has another server with the same name. Keys are not shown.
    let url = "https://example.com/mcp?key=secret";
    sandbox.answer(&["mcp", "install", "--project", "demo", url, "--header", "X-Key: secret"]);
    let project = sandbox.path("work/.sai/mcp.json").canonicalize().unwrap().display().to_string();
    let list = sandbox.answer(&["mcp", "list"]);
    assert_eq!(list, format!("demo  https://example.com/mcp?…  {project}"));
    let note = format!("In this folder, the server with this name in {project} takes its place.");
    assert!(sandbox.answer(&["mcp", "update", "--description", "Talks.", "demo"]).contains(&note));
    assert!(sandbox.answer(&["mcp", "remove", "--project", "demo"]).contains("Another server with this name is in ~/mcp.json."));
    let error = sandbox.error(&["mcp", "remove", "--project", "demo"]);
    assert_eq!(error, format!("sai: There is no server demo in {project}. It is in ~/mcp.json. Leave out --project to change it there."));

    sandbox.write("home/config.toml", &config);
    let output = sandbox.sai(&["-p", "Hello"]);
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    assert!(messages(&sandbox.requests()[0])[0]["content"].as_str().unwrap().contains("\n- demo: Talks.\n"));

    sandbox.answer(&["mcp", "remove", "demo"]);
    assert_eq!(sandbox.answer(&["mcp", "list"]), "There are no MCP servers for this folder.");
}

#[test]
fn a_server_that_is_off_stays_off_until_it_is_removed_or_installed_again() {
    let sandbox = Sandbox::new("mcp-off", |_, _| text("Hello."));
    let servers =
        json!({ "demo": { "command": "a" }, "file": { "command": "a", "disabled": true }, "on": { "command": "a", "disabled": true } });
    sandbox.write("home/mcp.json", &json!({ "mcpServers": servers }).to_string());
    let file = sandbox.path("home/mcp.json").display().to_string();
    let choices = |servers: Value| json!({ "permissions": "manual", "servers": { &file: servers, "/other/mcp.json": { "demo": false } } });
    let first = choices(json!({ "demo": false, "gone": false, "on": true }));
    sandbox.choose(&first);
    assert_eq!(sandbox.answer(&["mcp", "list"]), "demo  a  ~/mcp.json  off\nfile  a  ~/mcp.json  disabled\non    a  ~/mcp.json");

    let changed = sandbox.answer(&["mcp", "update", "demo", "b"]);
    assert!(changed.contains("\nYou have turned it off in /mcp, so sai does not start it.\n"), "{changed}");
    assert!(sandbox.answer(&["mcp", "update", "file", "b"]).contains("\nIt is disabled, so sai does not start it.\n"));
    // A command that fails and one for a server without a choice write nothing.
    sandbox.error(&["mcp", "install", "demo", "b"]);
    sandbox.answer(&["mcp", "remove", "file"]);
    assert_eq!(std::fs::read_to_string(sandbox.path("home/state.json")).unwrap(), first.to_string());

    sandbox.answer(&["mcp", "remove", "demo"]);
    // The user has deleted this entry by hand.
    sandbox.answer(&["mcp", "install", "gone", "b"]);
    let state = sandbox.state();
    assert_eq!((&state["servers"], &state["permissions"]), (&choices(json!({ "on": true }))["servers"], &json!("manual")));
    sandbox.answer(&["mcp", "install", "demo", "b"]);
    assert_eq!(sandbox.answer(&["mcp", "list"]), "demo  b  ~/mcp.json\ngone  b  ~/mcp.json\non    a  ~/mcp.json");

    sandbox.write("home/state.json", "{damaged");
    sandbox.answer(&["mcp", "remove", "demo"]);
    assert!(sandbox.answer(&["mcp", "list"]).contains("on    a  ~/mcp.json  disabled"));
    assert_eq!(read(&sandbox, "home/state.json"), "{damaged");
}

#[test]
fn everything_else_in_the_file_stays() {
    let sandbox = Sandbox::new("mcp-other-content", |_, _| text("Hello."));
    let content = json!({
        "inputs": [{ "id": "z" }],
        "mcpServers": {
            "z": { "timeout": 5, "command": "a", "args": ["b"], "env": { "K": "v" }, "type": "stdio", "tools": ["t"], "disabled": true },
            "wrong": { "command": "x", "args": "-y" },
            "b": { "url": "http://b", "type": "http", "headers": { "authorization": "old", "X": "y" }, "exposure": "direct" },
            "a": { "command": "a" },
        },
        "a": 1.5,
    });
    // The file belongs to a folder with all settings of the user, and has a byte order mark.
    std::fs::create_dir(sandbox.path("dotfiles")).unwrap();
    sandbox.write("dotfiles/mcp.json", &format!("\u{feff}{content}"));
    symlink("../dotfiles/mcp.json", sandbox.path("home/mcp.json")).unwrap();

    sandbox.answer(&["mcp", "update", "--header", "Authorization: new", "b"]);
    assert!(sandbox.answer(&["mcp", "update", "z", "http://z"]).contains("It is disabled, so sai does not start it."));
    sandbox.answer(&["mcp", "remove", "a"]);
    sandbox.answer(&["mcp", "install", "new", "n"]);
    let expected = json!({
        "inputs": [{ "id": "z" }],
        "mcpServers": {
            "z": { "timeout": 5, "tools": ["t"], "disabled": true, "url": "http://z" },
            "wrong": { "command": "x", "args": "-y" },
            "b": { "url": "http://b", "type": "http", "headers": { "authorization": "new", "X": "y" }, "exposure": "direct" },
            "new": { "command": "n" },
        },
        "a": 1.5,
    });
    // As text, because the order counts.
    assert_eq!(read(&sandbox, "dotfiles/mcp.json"), serde_json::to_string_pretty(&expected).unwrap() + "\n");
    assert!(sandbox.path("home/mcp.json").is_symlink());

    let list = sandbox.answer(&["mcp", "list"]);
    assert!(
        list.starts_with(
            "b    http://b  ~/mcp.json\nnew  n         ~/mcp.json\nz    http://z  ~/mcp.json  disabled\n\nNot usable:\nwrong  "
        )
    );
}

#[test]
fn a_file_or_an_entry_that_would_not_work_is_never_written() {
    let sandbox = Sandbox::new("mcp-damaged", |_, _| text("Hello."));
    for damaged in ["{ \"mcpServers\": { \"a\": {}, } }", "", "[]", "{ \"mcpServers\": [] }"] {
        sandbox.write("home/mcp.json", damaged);
        for args in [&["mcp", "install", "b", "x"][..], &["mcp", "remove", "a"], &["mcp", "update", "a", "x"]] {
            assert!(sandbox.error(args).contains("so it was not changed"));
            assert_eq!(read(&sandbox, "home/mcp.json"), damaged);
        }
    }
    let binary = b"{ \"mcpServers\": {}, \"a\": \"\xe9\" }";
    std::fs::write(sandbox.path("home/mcp.json"), binary).unwrap();
    sandbox.error(&["mcp", "install", "b", "x"]);
    assert_eq!(std::fs::read(sandbox.path("home/mcp.json")).unwrap(), binary);

    std::fs::remove_file(sandbox.path("home/mcp.json")).unwrap();
    for (args, reason) in [
        (&["install", "a"][..], "The address or the command of a is missing."),
        (&["install", "https://a"], "The name of the server is missing"),
        (&["install", "--env", "A=b", "a", "https://a"], "--env is only for a server with a command."),
        (&["install", "--header", "A: b", "a", "x"], "--header is only for a server with an address."),
        (&["install", "--env", "secret", "a", "x"], "--env needs NAME=VALUE."),
        (&["update", "a"], "There is nothing to change in a."),
        (&["update", "a", "x"], "There is no server a in ~/mcp.json."),
        (&["remove", "a"], "There is no server a in ~/mcp.json."),
        (&["remove", "a", "b"], "unexpected argument"),
    ] {
        let error = sandbox.error(&[&["mcp"], args].concat());
        assert!(error.contains(reason) && !error.contains("secret"), "{error}");
    }
    assert!(!sandbox.path("home/mcp.json").exists());
}
