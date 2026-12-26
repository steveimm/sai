use std::fs::{Permissions, read_to_string, set_permissions};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::sandbox::{Sandbox, text};
use crate::serve::{PATIENCE, Server, Tab};

/// Talks like a language server and writes down what it gets.
pub const LANGUAGE_SERVER: &str = r#"#!/bin/sh
[ "$1" = --version ] && { echo "server 0.5.0 (test)"; exit; }
echo start >> "$HOME/heard"
[ -e "$HOME/broken" ] && { cat "$HOME/broken" >&2; exit 1; }
say() { printf 'Content-Length: %s\r\n\r\n%s' ${#1} "$1"; }
while read -r header; do
  length=${header#*: }
  read -r empty
  body=$(dd bs=1 count="${length%?}" 2> /dev/null)
  printf '%s\n' "$body" >> "$HOME/heard"
  id=${body#*'"id":'}; id=${id%%,*}
  case "$body" in
    *'"method":"huge"'*) printf 'Content-Length: 18000000000000000000\r\n\r\n' ;;
    *'"method":"initialize"'*)
      say '{"jsonrpc":"2.0","id":7,"method":"workspace/configuration","params":{"items":[{},{}]}}'
      say '{"jsonrpc":"2.0","id":'"$id"',"result":{"capabilities":{"hoverProvider":true}}}' ;;
    *didOpen*)
      uri=${body#*'"uri":"'}
      say '{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"'"${uri%%'"'*}"'","version":3,"diagnostics":[{}]}}' ;;
    *'"method":"late"'*) late=$id ;;
    *'"method":"crash"'*) echo "out of memory" >&2; exit 3 ;;
    *'"id":'*'"method"'*)
      [ -z "$late" ] || say '{"jsonrpc":"2.0","id":'"$late"',"result":"late"}'
      say '{"jsonrpc":"2.0","id":'"$id"',"result":"answer"}' ;;
  esac
done
"#;

fn sandbox(name: &str) -> Sandbox {
    let sandbox = Sandbox::new(name, |_, _| text("Hello."));
    std::fs::create_dir(sandbox.path("bin")).unwrap();
    sandbox.write("bin/clangd", LANGUAGE_SERVER);
    set_permissions(sandbox.path("bin/clangd"), Permissions::from_mode(0o755)).unwrap();
    sandbox
}

fn serve(sandbox: &Sandbox) -> Server {
    let mut command = sandbox.command(&["serve", "--port", "0"]);
    command.env("PATH", format!("{}:/usr/bin:/bin", sandbox.path("bin").display()));
    Server::run(command)
}

/// What the language server got, one message in each line.
pub fn heard(sandbox: &Sandbox) -> String {
    read_to_string(sandbox.path("home/heard")).unwrap_or_default()
}

/// Connects a page, which has an answer to its login then.
pub fn connect(server: &Server, name: &str) -> Tab {
    connect_in(server, &server.project, name)
}

pub fn connect_in(server: &Server, project: &str, name: &str) -> Tab {
    let mut tab = server.connect(project, &format!("/language?server={name}"));
    tab.wait("the login", |tab| !tab.heard.is_empty());
    assert_eq!(tab.heard.remove(0), json!({ "type": "alive" }));
    tab
}

pub fn ask(tab: &mut Tab, id: usize, method: &str) {
    tab.say(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": { "capabilities": {} } }));
}

pub fn wait_for_answer(tab: &mut Tab, id: usize) -> Value {
    tab.wait("answer", |tab| tab.heard.iter().any(|message| message["id"] == id));
    tab.heard.iter().find(|message| message["id"] == id).unwrap().clone()
}

pub fn wait_for_end(tab: &mut Tab) -> Value {
    tab.wait("end", |tab| tab.heard.iter().any(|message| message["method"] == "sai/ended"));
    tab.heard.last().unwrap()["params"].clone()
}

#[test]
fn a_language_server_stays_when_the_page_is_loaded_again() {
    let sandbox = sandbox("language-again");
    let server = serve(&sandbox);
    let open = |tab: &mut Tab, uri: &str| {
        tab.say(json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument": { "uri": uri } } }));
    };

    let mut first = connect(&server, "clangd");
    ask(&mut first, 1, "initialize");
    assert_eq!(wait_for_answer(&mut first, 1)["result"]["capabilities"]["hoverProvider"], true);
    first.say(json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }));
    open(&mut first, "file:///a");
    first.wait("the errors", |tab| tab.heard.iter().any(|message| message["params"]["diagnostics"].is_array()));
    ask(&mut first, 2, "late");

    // The second page has the same number for its request, and only gets its own answer and what the first one was told.
    let mut second = connect(&server, "clangd");
    assert_eq!(wait_for_end(&mut first), json!({ "type": "taken" }));
    ask(&mut second, 1, "initialize");
    assert_eq!(wait_for_answer(&mut second, 1)["result"]["capabilities"]["hoverProvider"], true);
    ask(&mut second, 2, "textDocument/hover");
    assert_eq!(wait_for_answer(&mut second, 2)["result"], "answer");
    let errors = json!({ "uri": "file:///a", "diagnostics": [{}] });
    assert_eq!(second.heard[1]["params"], errors);
    assert_eq!(second.heard.len(), 3, "{:?}", second.heard);

    // A save in the page is told at once.
    sandbox.write("work/a.cpp", "");
    let hash = server.ask("GET", "/api/file?path=a.cpp", json!({})).1["hash"].take();
    assert_eq!(server.ask("PUT", "/api/file", json!({ "path": "a.cpp", "text": "int a;", "hash": hash })).0, 200);
    second.wait("the saved file", |_| heard(&sandbox).contains("didSave"));

    let heard = heard(&sandbox);
    let count = |text: &str| heard.matches(text).count();
    assert_eq!((count("start\n"), count(r#""method":"initialize""#), count(r#""method":"initialized""#)), (1, 1, 1), "{heard}");
    assert!(heard.contains(r#""id":7,"result":[null,null]"#), "{heard}");
    let closed = heard.find("didClose").unwrap();
    assert!(heard.find("didOpen").unwrap() < closed && closed < heard.find("textDocument/hover").unwrap(), "{heard}");
    let folder = sandbox.path("work").canonicalize().unwrap();
    assert!(heard.contains(&format!("\"rootUri\":\"file://{}\"", folder.display())), "{heard}");
    assert!(heard.contains("a.cpp\",\"type\":1"), "{heard}");

    let is_running = || !server.children("clangd").is_empty() || !server.children("sh").is_empty();
    assert!(is_running());
    let process = server.children("clangd").into_iter().chain(server.children("sh")).next().unwrap();
    server.stop();
    let ended = std::process::Command::new("kill").args(["-0", &process]).output().unwrap();
    assert!(!ended.status.success());
}

#[test]
fn a_page_hears_why_there_is_no_language_server() {
    let sandbox = sandbox("language-missing");
    let server = serve(&sandbox);
    let ended = |kind: &str| wait_for_end(&mut connect(&server, kind));
    assert_eq!(ended("ty"), json!({ "type": "missing", "canInstall": true, "text": "" }));

    // One from the project does not count.
    sandbox.write("home/broken", "a part is missing");
    assert_eq!(ended("clangd")["text"], "a part is missing");
    // Without a text, it would count as one that is not installed.
    sandbox.write("home/broken", "");
    assert_eq!(ended("clangd")["text"], "It has ended without a message.");
    std::fs::remove_file(sandbox.path("home/broken")).unwrap();

    let mut tab = connect(&server, "clangd");
    ask(&mut tab, 1, "initialize");
    wait_for_answer(&mut tab, 1);
    ask(&mut tab, 2, "crash");
    assert_eq!(wait_for_end(&mut tab), json!({ "type": "crashed", "text": "out of memory" }));

    // Nothing starts it again but a new connection.
    let starts = || heard(&sandbox).matches("start\n").count();
    assert_eq!(starts(), 3);
    let mut tab = connect(&server, "clangd");
    ask(&mut tab, 1, "initialize");
    wait_for_answer(&mut tab, 1);
    assert_eq!(starts(), 4);
    ask(&mut tab, 2, "huge");
    assert_eq!(wait_for_end(&mut tab)["type"], "crashed");
    let mut tab = connect(&server, "clangd");
    ask(&mut tab, 1, "initialize");
    wait_for_answer(&mut tab, 1);

    let parts = || server.ask("GET", "/api/languages", json!({})).1["servers"][3]["parts"].clone();
    assert_eq!(parts()[0]["folder"], "");
    assert!(parts()[0]["memory"].as_u64().unwrap() > 100_000);
    assert_eq!(server.ask("POST", "/api/languages/stop", json!({ "server": "clangd" })).0, 200);
    assert_eq!(wait_for_end(&mut tab), json!({ "type": "stopped" }));
    assert_eq!(parts(), json!([]));

    // Another tab that gets the focus does not start it again. The user does, and so does a page that is loaded.
    let returning = || connect(&server, "clangd&isReturning=true");
    assert_eq!(wait_for_end(&mut returning()), json!({ "type": "stopped" }));
    assert_eq!(starts(), 5);
    assert_eq!(server.ask("POST", "/api/languages/start", json!({ "server": "clangd" })).0, 200);
    let mut tab = returning();
    ask(&mut tab, 1, "initialize");
    wait_for_answer(&mut tab, 1);
    assert_eq!(starts(), 6);
}

/// Shows the page of a project, without which nobody looks at the disk.
fn show(server: &Server) -> Tab {
    let mut tab = server.tab();
    tab.say(json!({ "type": "show", "paths": [], "isVisible": true }));
    tab.wait("the first look", |tab| tab.heard.iter().any(|message| message["type"] == "git"));
    tab
}

#[test]
fn a_language_server_hears_of_all_that_changes_after_its_start() {
    let sandbox = sandbox("language-disk");
    // macOS can have two, and the old one does not read all that the new one writes.
    let path = std::env::var_os("PATH").unwrap();
    let own_git = std::env::split_paths(&path).map(|folder| folder.join("git")).find(|git| git.exists()).unwrap();
    std::os::unix::fs::symlink(own_git, sandbox.path("bin/git")).unwrap();
    let git = |args: &[&str]| {
        let own = ["-c", "user.name=a", "-c", "user.email=a@a"];
        assert!(Command::new("git").args(own).args(args).current_dir(sandbox.path("work")).status().unwrap().success());
    };
    git(&["init", "-qb", "without"]);
    git(&["commit", "-qm", "a", "--allow-empty"]);
    git(&["switch", "-qc", "with"]);
    sandbox.write("work/new.h", "int a;");
    git(&["add", "."]);
    git(&["commit", "-qm", "b"]);
    git(&["switch", "-q", "without"]);
    let server = serve(&sandbox);
    let page = show(&server);

    // Before the next look, which is the first one with a server.
    let mut tab = connect(&server, "clangd");
    ask(&mut tab, 1, "initialize");
    wait_for_answer(&mut tab, 1);
    git(&["switch", "-q", "with"]);
    let hear = |kind: u8| {
        let count = |text: &str| heard(&sandbox).matches(text).count();
        let started = Instant::now();
        while count(&format!("new.h\",\"type\":{kind}")) != 1 || count("didSave") != if kind == 1 { 1 } else { 2 } {
            assert!(started.elapsed() < PATIENCE, "{:?}\n{}", page.heard, heard(&sandbox));
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    hear(1);
    git(&["switch", "-q", "without"]);
    hear(3);
}

#[test]
fn typescript_loads_no_types_by_itself() {
    let sandbox = sandbox("language-types");
    std::fs::rename(sandbox.path("bin/clangd"), sandbox.path("bin/tsc")).unwrap();
    let server = serve(&sandbox);
    let mut tab = connect(&server, "tsc");
    ask(&mut tab, 1, "initialize");
    wait_for_answer(&mut tab, 1);
    tab.wait("the settings", |_| heard(&sandbox).contains(r#""id":7,"result":[{"disableAutomaticTypeAcquisition":true"#));
    // Without this, it does not ask.
    assert!(heard(&sandbox).contains(r#""workspace":{"configuration":true}"#), "{}", heard(&sandbox));
}

#[test]
fn no_language_server_comes_from_the_project() {
    let sandbox = sandbox("language-project");
    // macOS has a `clangd` of its own.
    std::fs::rename(sandbox.path("bin/clangd"), sandbox.path("bin/ty")).unwrap();
    std::fs::rename(sandbox.path("bin"), sandbox.path("work/bin")).unwrap();
    std::os::unix::fs::symlink("work/bin", sandbox.path("bin")).unwrap();
    let ended = wait_for_end(&mut connect(&serve(&sandbox), "ty"));
    assert_eq!((&ended["type"], heard(&sandbox)), (&json!("missing"), String::new()));
}

#[test]
fn each_part_of_a_project_uses_the_python_that_was_chosen_for_it() {
    let sandbox = sandbox("language-python");
    std::fs::rename(sandbox.path("bin/clangd"), sandbox.path("bin/ty")).unwrap();
    for folder in ["work/.venv", "work/one/.venv", "home/other/conda-meta"] {
        std::fs::create_dir_all(sandbox.path(folder)).unwrap();
    }
    sandbox.write("work/.venv/pyvenv.cfg", "version = 3.13.1");
    sandbox.write("work/one/.venv/pyvenv.cfg", "version = 3.12.1");
    let mut command = sandbox.command(&["serve", "--port", "0"]);
    command.env("PATH", format!("{}:/usr/bin:/bin", sandbox.path("bin").display())).env_remove("CONDA_PREFIX").env_remove("CONDA_EXE");
    let server = Server::run(command);
    let part = |path: &str| server.ask("GET", &format!("/api/languages/part?path={path}"), json!({})).1;
    let begin = |folder: &str| {
        let mut tab = connect(&server, &format!("ty&folder={folder}"));
        ask(&mut tab, 1, "initialize");
        wait_for_answer(&mut tab, 1);
        tab
    };
    let used = |path: &str| {
        let python = json!(sandbox.path(path).canonicalize().unwrap());
        heard(&sandbox).contains(&format!("\"environment\":{{\"python\":{python}}}"))
    };

    assert_eq!((&part("one/a.py")["folder"], &part("two/a.py")["folder"]), (&json!("one"), &json!("")));
    let mut main = begin("");
    let mut one = begin("one");
    assert!(used("work/.venv") && used("work/one/.venv") && !used("home/other"), "{}", heard(&sandbox));

    // The server of the other part goes on.
    let choice = json!({ "folder": "one", "environment": sandbox.path("home/other").canonicalize().unwrap() });
    assert_eq!(server.ask("POST", "/api/languages/environment", choice).0, 200);
    assert_eq!(wait_for_end(&mut one), json!({ "type": "outdated" }));
    assert_eq!((&part("one/a.py")["isChosen"], &part("a.py")["isChosen"]), (&json!(true), &json!(false)));
    let mut one = begin("one");
    assert!(used("home/other"));
    assert_eq!(heard(&sandbox).matches("start\n").count(), 3);

    let wrong = json!({ "folder": "one", "environment": sandbox.path("work") });
    assert_eq!(server.ask("POST", "/api/languages/environment", wrong).0, 404);

    // conda names an environment of the project too.
    std::fs::create_dir_all(sandbox.path("home/.conda")).unwrap();
    std::fs::create_dir_all(sandbox.path("work/env/conda-meta")).unwrap();
    sandbox.write("home/.conda/environments.txt", sandbox.path("work/env").canonicalize().unwrap().to_str().unwrap());
    let found = server.ask("GET", "/api/languages/environments?folder=", json!({})).1["found"].clone();
    assert_eq!(found.as_array().unwrap().iter().filter(|one| one["name"] == "env").count(), 1, "{found}");

    // Another project can have the same part and choose for it, and packages come and go.
    let _page = show(&server);
    std::fs::remove_file(sandbox.path("home/state.json")).unwrap();
    assert_eq!(wait_for_end(&mut one), json!({ "type": "outdated" }));
    std::fs::create_dir_all(sandbox.path("work/.venv/lib/python3.13/site-packages/new")).unwrap();
    assert_eq!(wait_for_end(&mut main), json!({ "type": "outdated" }));
}
