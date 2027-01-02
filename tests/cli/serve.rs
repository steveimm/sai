use std::io::{BufRead, BufReader, ErrorKind, Lines, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message, WebSocket, client};

use crate::sandbox::{Sandbox, calls, messages, text};

/// Longer than the longest pause between two looks at the disk, which a slow computer can get to.
pub const PATIENCE: Duration = Duration::from_secs(40);

/// `sai serve` in the folder of a sandbox.
pub struct Server {
    process: Child,
    /// The host and the port.
    address: String,
    token: String,
    /// The address of the project in the folder where it was started, such as `/project/1234`.
    pub project: String,
}

impl Server {
    fn start(sandbox: &Sandbox) -> Self {
        Self::run(sandbox.command(&["serve", "--port", "0"]))
    }

    pub fn run(command: Command) -> Self {
        Self::run_with_journal(command).0
    }

    /// The same with the lines that follow the address.
    fn run_with_journal(mut command: Command) -> (Self, Lines<BufReader<ChildStdout>>) {
        let mut process = command.stdout(Stdio::piped()).spawn().unwrap();
        let mut lines = BufReader::new(process.stdout.take().unwrap()).lines();
        let line = lines.next().unwrap().unwrap();
        let (address, token) = line.trim().strip_prefix("http://").and_then(|line| line.split_once("/#token=")).unwrap();
        let mut server = Self { process, address: address.into(), token: token.into(), project: String::new() };
        server.project = server.open(json!({ "folder": null, "isWanted": false }));
        (server, lines)
    }

    /// Opens a folder and returns the address of its project.
    pub fn open(&self, input: Value) -> String {
        let (status, project) = self.ask_all("POST", "/api/projects/open", input);
        assert_eq!(status, 200, "{project}");
        format!("/project/{}", project["id"].as_str().unwrap())
    }

    /// Sends a request with these headers. Returns the status and all that follows it.
    fn request(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(&self.address).unwrap();
        let headers: String = headers.iter().map(|(name, value)| format!("{name}: {value}\r\n")).collect();
        let head = format!("{method} {path} HTTP/1.1\r\nhost: {}\r\nconnection: close\r\n{headers}", self.address);
        // In pieces, the body can come after the answer. The server then resets the connection, and macOS drops the answer.
        stream.write_all(format!("{head}content-length: {}\r\n\r\n{body}", body.len()).as_bytes()).unwrap();
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).unwrap();
        let reply = String::from_utf8_lossy(&reply).into_owned();
        (reply[9..12].parse().unwrap(), reply)
    }

    /// Sends a request about the first project, as its page does. Returns the status and the answer.
    pub fn ask(&self, method: &str, path: &str, input: Value) -> (u16, Value) {
        self.ask_all(method, &format!("{}{path}", self.project), input)
    }

    /// The same with the whole address.
    pub fn ask_all(&self, method: &str, path: &str, input: Value) -> (u16, Value) {
        let (login, own) = (format!("Bearer {}", self.token), format!("http://{}", self.address));
        let headers = [("authorization", &*login), ("origin", &*own), ("content-type", "application/json")];
        let (status, reply) = self.request(method, path, &headers, &input.to_string());
        (status, serde_json::from_str(reply.split_once("\r\n\r\n").unwrap().1).unwrap())
    }

    /// Opens a WebSocket as a page from this origin does.
    fn socket(&self, path: &str, origin: &str) -> Option<WebSocket<TcpStream>> {
        let mut request = format!("ws://{}{path}", self.address).into_client_request().unwrap();
        request.headers_mut().insert("origin", origin.parse().unwrap());
        let stream = TcpStream::connect(&self.address).unwrap();
        let (socket, _) = client(request, stream).ok()?;
        // Set after the handshake, which would have to go on by hand.
        socket.get_ref().set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        Some(socket)
    }

    /// Opens the WebSocket at a path of a project and logs in.
    pub fn connect(&self, project: &str, path: &str) -> Tab {
        let mut socket = self.socket(&format!("{project}{path}"), &format!("http://{}", self.address)).unwrap();
        socket.send(Message::text(json!({ "type": "login", "token": self.token }).to_string())).unwrap();
        Tab { socket, output: String::new(), heard: Vec::new() }
    }

    pub fn tab(&self) -> Tab {
        self.tab_of(&self.project)
    }

    fn tab_of(&self, project: &str) -> Tab {
        self.page(project, "/socket")
    }

    fn attach(&self, project: &str, id: &str) -> Tab {
        self.page(project, &format!("/socket?sai={id}"))
    }

    fn page(&self, project: &str, path: &str) -> Tab {
        let mut tab = self.connect(project, path);
        tab.wait("the agent of the tab", |tab| tab.last("sai").is_object());
        assert_eq!(tab.heard[0]["type"], "terminal");
        tab
    }

    /// The process of sai in the terminal, if there is one.
    fn sai(&self) -> Option<String> {
        self.children("sai").pop()
    }

    pub fn children(&self, name: &str) -> Vec<String> {
        let output = Command::new("pgrep").args(["-x", "-P", &self.process.id().to_string(), name]).output().unwrap();
        String::from_utf8(output.stdout).unwrap().lines().map(String::from).collect()
    }

    pub fn stop(mut self) -> ExitStatus {
        assert!(Command::new("kill").arg(self.process.id().to_string()).status().unwrap().success());
        self.process.wait().unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// A connection of a tab of the browser.
pub struct Tab {
    socket: WebSocket<TcpStream>,
    /// What sai has written since the last wait for it.
    output: String,
    /// All other messages.
    pub heard: Vec<Value>,
}

impl Tab {
    pub fn say(&mut self, message: Value) {
        self.socket.send(Message::text(message.to_string())).unwrap();
    }

    fn keys(&mut self, keys: &str) {
        self.send(keys.as_bytes());
    }

    fn send(&mut self, bytes: &[u8]) {
        // The server can have ended the connection.
        let _ = self.socket.send(Message::binary(bytes.to_vec()));
    }

    /// Pastes a text, which sai draws in one piece.
    fn paste(&mut self, text: &str) {
        self.keys(&format!("\x1b[200~{text}\x1b[201~"));
    }

    /// Turns to the terminal of this tab, and starts sai when it does not run.
    fn turn_to(&mut self, columns: u16, rows: u16) {
        self.say(json!({ "type": "use", "size": { "columns": columns, "rows": rows } }));
        self.say(json!({ "type": "start" }));
    }

    pub fn wait(&mut self, what: &str, has_happened: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        while !has_happened(self) {
            assert!(started.elapsed() < PATIENCE, "No {what} in {:?} and {:?}", self.output, self.heard);
            match self.socket.read() {
                Ok(Message::Binary(bytes)) => self.output += &String::from_utf8_lossy(&bytes),
                Ok(Message::Text(text)) => self.heard.push(serde_json::from_str(&text).unwrap()),
                Ok(_) => {}
                Err(Error::Io(error)) if [ErrorKind::WouldBlock, ErrorKind::TimedOut].contains(&error.kind()) => {}
                Err(error) => panic!("No {what}, because the connection has ended: {error}"),
            }
        }
    }

    fn wait_for(&mut self, text: &str) {
        self.wait(text, |tab| tab.output.contains(text));
        self.output.clear();
    }

    fn wait_for_sai(&mut self) {
        self.wait_for("Ask anything");
    }

    fn last(&self, kind: &str) -> &Value {
        self.heard.iter().rfind(|message| message["type"] == kind).unwrap_or(&Value::Null)
    }

    fn terminal(&self) -> &Value {
        self.last("terminal")
    }

    fn agent(&self) -> &str {
        self.last("sai")["id"].as_str().unwrap()
    }

    fn agents(&self) -> &Value {
        &self.last("agents")["agents"]
    }

    fn wait_for_progress(&mut self, progress: &str) {
        self.wait(progress, |tab| tab.terminal()["progress"] == progress);
    }
}

fn wait_for_end(socket: &mut WebSocket<TcpStream>) {
    let started = Instant::now();
    while !matches!(socket.read(), Err(error) if !matches!(&error, Error::Io(error) if error.kind() == ErrorKind::WouldBlock)) {
        assert!(started.elapsed() < Duration::from_secs(4), "The connection is still open.");
    }
}

#[test]
fn only_the_page_itself_needs_no_login() {
    let sandbox = Sandbox::new("serve-login", |_, _| text("Hello."));
    let server = Server::start(&sandbox);
    let own = format!("http://{}", server.address);
    let login = format!("Bearer {}", server.token);
    let json = ("content-type", "application/json");
    let own_project = format!("{}/api/project", server.project);

    let (status, page) = server.request("GET", "/", &[], "");
    assert_eq!(status, 200);
    assert!(page.contains("script-src 'self';") && page.contains("nosniff") && !page.contains(&server.token), "{page}");
    assert_eq!(server.request("GET", &own_project, &[], "").0, 401);
    assert_eq!(server.request("GET", &own_project, &[("authorization", "Bearer 1234")], "").0, 401);
    assert_eq!(server.request("GET", "/nothing", &[], "").0, 401);
    let (status, project) = server.request("GET", &own_project, &[("authorization", &login)], "");
    assert!(status == 200 && project.contains(&*sandbox.path("work").canonicalize().unwrap().to_string_lossy()), "{project}");

    // A change needs the page itself, also with the token.
    let change = |headers: &[(&str, &str)]| {
        server.request("POST", &format!("{}/api/nothing", server.project), &[&[("authorization", login.as_str())], headers].concat(), "{}")
    };
    assert_eq!(change(&[json]).0, 403);
    assert_eq!(change(&[json, ("origin", "http://example.com")]).0, 403);
    assert_eq!(change(&[json, ("origin", "null")]).0, 403);
    assert_eq!(change(&[("content-type", "text/plain"), ("origin", &own)]).0, 415);
    let (status, reply) = change(&[json, ("origin", &own)]);
    assert!(status == 404 && reply.ends_with(r#"{"error":"There is nothing at this address."}"#), "{reply}");

    assert!(server.socket(&format!("{}/socket", server.project), "http://example.com").is_none());
    for first in [json!({ "type": "login", "token": "1234" }), json!({ "type": "start" }), json!("a".repeat(2000))] {
        let mut socket = server.socket(&format!("{}/socket", server.project), &own).unwrap();
        socket.send(Message::text(first.to_string())).unwrap();
        wait_for_end(&mut socket);
    }
    assert_eq!(server.sai(), None);
}

#[test]
fn tabs_attached_to_one_agent_share_it_until_the_server_ends() {
    let sandbox = Sandbox::new("serve-tabs", |_, _| text("Hello."));
    let server = Server::start(&sandbox);
    let mut first = server.tab();
    assert_eq!(first.terminal()["progress"], "waiting");
    first.turn_to(100, 30);
    first.wait_for_sai();
    let sai = server.sai().unwrap();
    let id = first.agent().to_string();

    // The second tab gets the modes that are on and then everything on the screen.
    first.paste("one");
    first.wait_for("one");
    let mut second = server.attach(&server.project, &id);
    second.wait("the modes", |tab| tab.output.contains("\x1b[?1049h") && tab.output.contains("\x1b[?2004h"));
    second.wait_for("one");

    // Only the tab that was used last can write, and all others hear its size.
    second.paste("ignored");
    second.turn_to(90, 20);
    second.paste("two");
    for tab in [&mut first, &mut second] {
        tab.wait_for("onetwo");
        assert_eq!(tab.terminal()["size"], json!({ "columns": 90, "rows": 20 }));
    }

    drop((first, second));
    let mut third = server.attach(&server.project, &id);
    third.wait_for("onetwo");
    assert_eq!(server.sai().as_ref(), Some(&sai));

    server.stop();
    let started = Instant::now();
    let is_running = || Command::new("kill").args(["-0", &sai]).stderr(Stdio::null()).status().unwrap().success();
    while is_running() {
        assert!(started.elapsed() < PATIENCE, "sai still runs.");
        std::thread::sleep(Duration::from_millis(20));
    }
    // It has ended as in a terminal that was closed.
    assert!(std::fs::read_to_string(sandbox.path("home/history.jsonl")).unwrap().contains("onetwo"));
}

#[test]
fn sai_has_the_colors_of_the_tab_in_use_and_never_asks_for_them() {
    let sandbox = Sandbox::new("serve-colors", |_, _| text("```rust\nfn main() {}\n```"));
    let server = Server::start(&sandbox);
    let mut first = server.tab();
    let colors = |is_dark: bool| json!({ "type": "colors", "isDark": is_dark });
    // `fn` in the colors for code.
    let (light, dark) = ("38;2;136;57;239;49mfn", "38;2;203;166;247;49mfn");

    first.say(colors(false));
    first.turn_to(100, 30);
    first.wait("the input", |tab| tab.output.contains("Ask anything"));
    first.paste("draft");
    first.wait("draft", |tab| tab.output.contains("draft"));
    first.keys("\x15hello\r");
    first.wait(light, |tab| tab.output.contains(light));

    // As keys, it could be drawn in two frames, and never as one word.
    first.paste("typed");
    first.say(colors(true));
    first.wait(dark, |tab| tab.output.contains(dark) && tab.output.contains("typed"));
    assert_eq!(first.terminal()["isDark"], true);
    // A slow page would answer so late that sai takes the answer for keys.
    assert!(!first.output.contains("\x1b]11;?"), "{:?}", first.output);

    // The colors of another tab count when it is used.
    let mut second = server.attach(&server.project, first.agent());
    second.say(colors(true));
    second.say(colors(false));
    first.output.clear();
    first.paste("!");
    first.wait_for("!");
    assert_eq!(first.terminal()["isDark"], true);
    second.output.clear();
    second.turn_to(100, 30);
    second.wait_for(light);
}

#[test]
fn the_page_hears_where_sai_takes_text() {
    let sandbox = Sandbox::new("serve-input", |_, _| calls(&[("write", json!({ "path": "out", "content": "saved" }))]));
    let server = Server::start(&sandbox);
    let mut tab = server.tab();
    assert_eq!(tab.terminal()["input"], json!([]));
    let wait_for = |tab: &mut Tab, areas: &[[u16; 4]]| {
        let area = |[column, row, columns, rows]: &[u16; 4]| json!({ "column": column, "row": row, "columns": columns, "rows": rows });
        let areas = Value::from_iter(areas.iter().map(area));
        tab.wait(&areas.to_string(), |tab| tab.terminal()["input"] == areas);
    };
    let input_box = [0, 26, 100, 3];
    tab.turn_to(100, 30);
    wait_for(&mut tab, &[input_box]);
    tab.paste("one\ntwo");
    wait_for(&mut tab, &[[0, 25, 100, 4]]);
    // It has not changed since this one has joined.
    let mut later = server.attach(&server.project, tab.agent());
    wait_for(&mut later, &[[0, 25, 100, 4]]);
    drop(later);
    tab.keys("\x03");
    wait_for(&mut tab, &[input_box]);

    // Only the filter of a list takes text, also when nothing matches it, and a list without one takes none.
    tab.keys("/permissions\r");
    wait_for(&mut tab, &[]);
    tab.keys("\x1b");
    wait_for(&mut tab, &[input_box]);
    tab.keys("/help\r");
    let has_filter = |tab: &Tab| {
        let areas = tab.terminal()["input"].as_array().unwrap();
        areas.len() == 1 && areas[0]["rows"] == 1 && areas[0]["column"] == 2
    };
    tab.wait("the filter", has_filter);
    let row = tab.terminal()["input"][0]["row"].clone();
    tab.keys("nothing");
    tab.wait("the filter of a shorter list", |tab| has_filter(tab) && tab.terminal()["input"][0]["row"] != row);
    tab.keys("\x1b");
    wait_for(&mut tab, &[input_box]);

    // Both input boxes take text, whichever has the keys.
    tab.keys("/btw\r");
    tab.wait("the side chat", |tab| tab.terminal()["input"].as_array().unwrap().len() == 2);
    let both = tab.terminal()["input"].clone();
    assert_eq!(both[0], json!({ "column": 0, "row": 26, "columns": 100, "rows": 3 }));
    // A click into the other one. After `esc`, the next key could become one with alt.
    tab.keys("\x1b[<0;5;28M\x1b[<0;5;28m");
    tab.keys("/permissions manual\r");
    tab.wait_for("manual mode");
    assert_eq!(tab.terminal()["input"], both);
    tab.keys("Save a file.\r");
    tab.wait_for("Allow write?");
    wait_for(&mut tab, &[]);

    server.stop();
    tab.wait_for_progress("ended");
    assert_eq!(tab.terminal()["input"], json!([]));
}

#[test]
fn sai_can_be_left_and_started_again() {
    let sandbox = Sandbox::new("serve-again", |_, _| text("Hello."));
    let server = Server::start(&sandbox);
    let mut tab = server.tab();
    tab.turn_to(100, 30);
    tab.wait_for_sai();
    let old = tab.agent().to_string();
    tab.keys("\x04");
    tab.wait_for_progress("ended");
    tab.wait("the end of the agent", |tab| tab.agent().is_empty() && tab.agents() == &json!([]));

    // A new tab gets a fresh agent. An old connection never starts a replacement.
    let mut fresh = server.tab();
    assert_ne!(fresh.agent(), old);
    fresh.turn_to(100, 30);
    fresh.wait_for_sai();
    tab.wait("the new agent", |tab| tab.agents()[0]["id"] == fresh.agent());
    for id in ["", &old] {
        let mut stale = server.attach(&server.project, id);
        assert_eq!((stale.agent(), &stale.terminal()["progress"]), ("", &json!("ended")));
        stale.turn_to(80, 24);
        stale.say(json!({ "type": "show", "paths": ["."], "isVisible": true }));
        stale.wait("the folder", |tab| tab.last("changed").is_object());
        assert_eq!(stale.terminal()["progress"], "ended");
        assert_eq!(stale.agents().as_array().unwrap().len(), 1);
    }
}

#[test]
fn an_image_that_is_pasted_in_the_page_goes_to_the_model() {
    let sandbox = Sandbox::new("serve-paste", |_, _| text("Understood."));
    sandbox.configure("images = true");
    let server = Server::start(&sandbox);
    let mut tab = server.tab();
    tab.turn_to(100, 30);
    tab.wait_for_sai();
    let announce = |tab: &mut Tab, bytes: usize| tab.say(json!({ "type": "image", "bytes": bytes }));

    announce(&mut tab, 0);
    tab.wait_for("found");
    announce(&mut tab, (10 << 20) + 1);
    tab.wait_for("larger");

    let image = [b"\x89PNG".as_slice(), &[7; 200_000]].concat();
    // An image from a tab without the focus must not go into the other tab's message.
    let mut idle = server.attach(&server.project, tab.agent());
    announce(&mut idle, 10);
    idle.send(&image[..10]);
    idle.wait("the receipt", |tab| tab.last("received").is_object());

    tab.keys("before");
    announce(&mut tab, image.len());
    image.chunks(64 << 10).for_each(|part| tab.send(part));
    tab.keys("after\r");
    tab.wait_for("Understood.");
    let requests = sandbox.requests();
    let content = messages(&requests[0]).last().unwrap()["content"].as_array().unwrap();
    let url = format!("data:image/png;base64,{}", BASE64_STANDARD.encode(&image));
    assert_eq!((content.len(), &content[0]["text"]), (2, &json!("before[Image 1]after")));
    assert!(content[1]["image_url"]["url"] == url);

    // More than announced, and an image within another one. The keys behind it do not count either.
    for parts in [&[11][..], &[9, 9]] {
        let mut tab = server.attach(&server.project, tab.agent());
        tab.turn_to(100, 30);
        for bytes in parts {
            announce(&mut tab, 10);
            tab.send(&image[..*bytes]);
        }
        tab.keys("lost\r");
        wait_for_end(&mut tab.socket);
    }
    assert_eq!(sandbox.requests().len(), 1);
}

/// A server whose terminals have a bash without the settings of anyone.
fn with_shell(name: &str) -> (Sandbox, Server) {
    let sandbox = Sandbox::new(name, |_, _| text("Hello."));
    let mut command = sandbox.command(&["serve", "--port", "0"]);
    command.env("SHELL", "bash").env("PS1", "$ ").env("TERM_PROGRAM", "of the server");
    let server = Server::run(command);
    (sandbox, server)
}

impl Server {
    /// Starts a terminal and returns the ID and a tab that shows it.
    fn terminal(&self) -> (String, Tab) {
        let (status, shell) = self.ask("POST", "/api/terminals/start", json!({}));
        assert_eq!((status, &shell["name"]), (200, &json!("bash")));
        let id = shell["id"].as_str().unwrap().to_string();
        let mut tab = self.terminal_of(&id);
        assert_eq!(tab.terminal()["progress"], "waiting");
        tab.turn_to(100, 30);
        (id, tab)
    }

    fn terminal_of(&self, id: &str) -> Tab {
        let mut tab = self.connect(&self.project, &format!("/terminal?id={id}"));
        tab.wait("the end of the output", |tab| tab.heard.last().is_some_and(|message| message["type"] == "again"));
        tab
    }
}

/// The names of all terminals, as the page heard them last.
fn terminals(tab: &Tab) -> Vec<&str> {
    let last = tab.heard.iter().rfind(|message| message["type"] == "terminals");
    last.map_or(Vec::new(), |last| last["terminals"].as_array().unwrap().iter().map(|shell| shell["name"].as_str().unwrap()).collect())
}

#[test]
fn a_terminal_goes_on_without_a_page() {
    let (sandbox, server) = with_shell("serve-terminal");
    let mut page = server.tab();
    let (id, mut first) = server.terminal();
    first.keys("echo $((6 * 7)) [$TERM_PROGRAM] $(stty size) $PWD\n");
    first.wait_for(&format!("42 [] 30 100 {}", sandbox.path("work").canonicalize().unwrap().display()));
    first.keys("read; echo later-$REPLY; sleep 1000\n");
    page.wait("the terminal", |page| terminals(page) == ["bash"]);
    drop(first);

    // A page that comes later gets what it has missed, and only the tab in use can write.
    let mut second = server.terminal_of(&id);
    second.wait_for("42 []");
    second.keys("ignored\n");
    second.say(json!({ "type": "use", "size": { "columns": 90, "rows": 20 } }));
    second.keys("text\n");
    second.wait_for("later-text");
    page.wait("the program in front", |page| terminals(page) == ["sleep"]);

    let close = |is_sure: bool| server.ask("POST", "/api/terminals/close", json!({ "id": id, "isSure": is_sure }));
    assert_eq!(close(false), (200, json!({ "running": "sleep" })));
    second.keys("\x03exit\n");
    page.wait("the end of the shell", |page| terminals(page).is_empty());
    assert_eq!(close(true).0, 404);

    // One that was stopped would end without a chance to store anything, also when its folder is closed.
    let (id, mut third) = server.terminal();
    third.keys("sleep 1000\n");
    page.wait("the program in front", |page| terminals(page) == ["sleep"]);
    third.keys("\x1a");
    page.wait("the shell in front", |page| terminals(page) == ["bash"]);
    let close = |is_sure: bool| server.ask("POST", "/api/terminals/close", json!({ "id": id, "isSure": is_sure }));
    assert_eq!(close(false), (200, json!({ "running": "sleep" })));
    let folder = json!({ "id": server.project.trim_start_matches("/project/"), "isSure": false });
    assert_eq!(server.ask_all("POST", "/api/projects/close", folder), (200, json!({ "running": ["sleep"] })));
    assert_eq!(close(true), (200, json!({ "running": null })));
    page.wait("the closed terminal", |page| terminals(page).is_empty());

    // Without a program, nobody has to be asked.
    let (id, mut third) = server.terminal();
    third.wait_for("$ ");
    let input = json!({ "id": id, "isSure": false });
    assert_eq!(server.ask("POST", "/api/terminals/close", input), (200, json!({ "running": null })));
    page.wait("the closed terminal", |page| terminals(page).is_empty());
}

#[test]
fn a_slow_page_gets_the_end_of_a_long_output() {
    let (sandbox, server) = with_shell("serve-output");
    let (_, mut tab) = server.terminal();
    tab.keys("seq 1 400000; touch done\n");
    let started = Instant::now();
    while !sandbox.path("work/done").exists() {
        assert!(started.elapsed() < PATIENCE, "The program waits for the page.");
        std::thread::sleep(Duration::from_millis(20));
    }

    // As long as the page does not say that it has read something, only a part comes.
    let mut length = 0;
    while length != tab.output.len() || length == 0 {
        length = tab.output.len();
        let quiet = Instant::now();
        tab.wait("a quiet moment", |tab| tab.output.len() != length || quiet.elapsed() > Duration::from_millis(300));
    }
    assert!(length < 1_200_000, "{length}");
    tab.say(json!({ "type": "read", "bytes": length }));
    tab.wait_for("399999\r\n400000\r\n");
}

#[test]
fn ctrl_c_works_in_a_terminal_when_a_script_has_started_the_server() {
    let sandbox = Sandbox::new("serve-signals", |_, _| text("Hello."));
    let mut command = sandbox.command(&["serve", "--port", "0"]);
    command.env("SHELL", "bash").env("PS1", "$ ");
    // As `nohup sai serve &` does in a script.
    let ignore = || {
        for kind in [libc::SIGINT, libc::SIGQUIT, libc::SIGHUP] {
            unsafe { libc::signal(kind, libc::SIG_IGN) };
        }
        Ok(())
    };
    unsafe { command.pre_exec(ignore) };
    let server = Server::run(command);
    let mut page = server.tab();
    let (_, mut tab) = server.terminal();
    tab.keys("sleep 1000\n");
    page.wait("the program in front", |page| terminals(page) == ["sleep"]);
    tab.keys("\x03");
    page.wait("the end of the program", |page| terminals(page) == ["bash"]);
    tab.keys("bash -c 'kill -HUP $$; echo still here'\n");
    tab.wait_for("Hangup");
    server.stop();
}

#[test]
fn a_terminal_that_starts_while_the_server_ends_does_not_hold_it_up() {
    let (_sandbox, mut server) = with_shell("serve-ending");
    let (_, mut tab) = server.terminal();
    // The end takes half a second because of this one.
    tab.keys("(trap '' HUP; echo ready; while :; do sleep 0.1; done) &\n");
    tab.wait_for("ready\r\n");

    // A page has its connections already.
    let mut stream = TcpStream::connect(&server.address).unwrap();
    let mut ask = |path: &str| {
        let head =
            format!("POST {path} HTTP/1.1\r\nhost: {0}\r\norigin: http://{0}\r\nauthorization: Bearer {1}", server.address, server.token);
        write!(stream, "{head}\r\ncontent-type: application/json\r\ncontent-length: 2\r\n\r\n{{}}").unwrap();
        let mut reply = [0; 4096];
        let count = stream.read(&mut reply).unwrap();
        String::from_utf8_lossy(&reply[..count]).into_owned()
    };
    let start = format!("{}/api/terminals/start", server.project);
    assert!(ask(&start).starts_with("HTTP/1.1 200"));
    assert!(Command::new("kill").arg(server.process.id().to_string()).status().unwrap().success());
    std::thread::sleep(Duration::from_millis(100));
    let reply = ask(&start);
    assert!(reply.starts_with("HTTP/1.1 410"), "{reply}");

    let started = Instant::now();
    while server.process.try_wait().unwrap().is_none() {
        assert!(started.elapsed() < PATIENCE, "The server still runs.");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn nothing_of_a_terminal_is_left() {
    let (sandbox, server) = with_shell("serve-left");
    let is_running = |file: &str| {
        let id = std::fs::read_to_string(sandbox.path(file)).unwrap();
        Command::new("kill").args(["-0", id.trim()]).stderr(Stdio::null()).status().unwrap().success()
    };
    let begin = |name: &str| {
        let (_, mut tab) = server.terminal();
        // One in the background that ignores the end of its terminal, and one in front that has to clean up.
        tab.keys(&format!("(trap '' HUP TERM; exec bash -c 'echo $$ > {name}; while :; do sleep 0.1; done') &\n"));
        tab.keys(&format!("bash -c 'trap \"touch {name}-cleaned; exit\" HUP; echo $$ > {name}-front; while :; do sleep 0.1; done'\n"));
        let started = Instant::now();
        while !sandbox.path(&format!("work/{name}-front")).exists() || !is_running(&format!("work/{name}")) {
            assert!(started.elapsed() < PATIENCE, "{}", tab.output);
            std::thread::sleep(Duration::from_millis(20));
        }
        tab
    };

    let mut first = begin("first");
    first.keys("\x1a");
    first.keys("exit\nexit\n");
    let started = Instant::now();
    while is_running("work/first") || is_running("work/first-front") {
        assert!(started.elapsed() < PATIENCE, "A program still runs after the end of its shell.");
        std::thread::sleep(Duration::from_millis(20));
    }

    let _second = begin("second");
    server.stop();
    assert!(!is_running("work/second") && !is_running("work/second-front"));
    assert!(sandbox.path("work/second-cleaned").exists());
}

#[test]
fn a_visible_page_hears_what_has_changed_on_disk() {
    let sandbox = Sandbox::new("serve-disk", |_, _| text("Hello."));
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(sandbox.path("work")).status().unwrap().success());
    git(&["init", "-q"]);
    sandbox.write("work/a", "a");
    let server = Server::start(&sandbox);
    let mut tab = server.tab();

    tab.say(json!({ "type": "show", "paths": ["a", "../home"], "isVisible": true }));
    tab.wait("the state of git", |tab| tab.last("git")["state"]["files"] == 1);
    // What the page shows from now on can have changed since it was read.
    tab.wait("both paths", |tab| tab.last("changed")["paths"].as_array().is_some_and(|paths| paths.len() == 2));

    sandbox.write("work/a", "a new text");
    sandbox.write("work/b", "b");
    tab.wait("the file", |tab| tab.last("changed")["paths"] == json!(["a"]));
    tab.wait("the new state of git", |tab| tab.last("git")["state"]["files"] == 2);
    std::fs::remove_dir_all(sandbox.path("work/.git")).unwrap();
    // Without a repository, the changes count from this moment on.
    tab.wait("the hidden repository", |tab| tab.last("git")["state"]["isHidden"] == true);
    let ask = |method: &str, path: &str, input: Value| server.ask(method, path, input);
    let changes = || ask("GET", "/api/changes", json!(null)).1;
    let started = Instant::now();
    while changes()["hidden"]["type"] != "ready" {
        assert!(started.elapsed() < PATIENCE, "{}", changes());
        std::thread::sleep(Duration::from_millis(50));
    }
    sandbox.write("work/a", "changed again");
    tab.wait("a change without a repository", |tab| tab.last("git")["state"]["files"] == 1);
    assert_eq!(ask("POST", "/api/changes/accept", json!({ "files": changes()["changed"] })).0, 200);
    tab.wait("no more changes", |tab| tab.last("git")["state"]["files"] == 0);
    assert_eq!(ask("POST", "/api/changes/init", json!({})).0, 200);
    tab.wait("the new repository", |tab| tab.last("git")["state"]["isHidden"] == false);
}

#[test]
fn a_page_can_stage_and_commit() {
    let sandbox = Sandbox::new("serve-changes", |_, _| text("Hello."));
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(sandbox.path("work")).status().unwrap().success());
    git(&["init", "-q"]);
    git(&["config", "user.name", "a"]);
    git(&["config", "user.email", "a@a"]);
    sandbox.write("work/one file", "text\n");
    let server = Server::start(&sandbox);
    let ask = |method: &str, path: &str, input: Value| server.ask(method, path, input);

    let mut tab = server.tab();
    tab.say(json!({ "type": "show", "paths": [], "isVisible": true }));
    let states = |tab: &Tab| tab.heard.iter().filter(|message| message["type"] == "git").count();
    tab.wait("the state of git", |tab| states(tab) == 1);
    let (_, sides) = ask("GET", "/api/changes/file?path=one+file&staged=false", json!(null));
    assert_eq!(sides, json!({ "before": "", "after": "text\n", "note": null, "canEdit": true }));

    // The tab hears of each action at once.
    let files = ask("GET", "/api/changes", json!(null)).1["changed"].take();
    assert_eq!(ask("POST", "/api/changes/stage", json!({ "files": files })).0, 200);
    tab.wait("the staged file", |tab| states(tab) == 2);
    assert_eq!(ask("GET", "/api/changes", json!(null)).1["staged"][0]["letter"], "A");
    let branch = ask("GET", "/api/changes", json!(null)).1["branch"].take();
    let (status, error) = ask("POST", "/api/changes/commit", json!({ "message": " ", "branch": branch }));
    assert!(status == 422 && error["error"].as_str().unwrap().contains("empty commit message"), "{error}");
    assert_eq!(ask("POST", "/api/changes/commit", json!({ "message": "Start", "branch": branch })).0, 200);
    tab.wait("the commit", |tab| states(tab) == 3);
    assert_eq!(ask("GET", "/api/changes", json!(null)).1["commits"][0]["subject"], "Start");
}

#[test]
fn the_terminal_shows_what_happens_and_no_file_can_control_it() {
    let sandbox = Sandbox::new("serve-journal", |_, _| text("Hello."));
    let git = |args: &[&str]| {
        let own = ["-c", "user.name=a", "-c", "user.email=a@a", "-c", "commit.gpgsign=false"];
        assert!(Command::new("git").args(own).args(args).current_dir(sandbox.path("work")).status().unwrap().success());
    };
    git(&["init", "-qb", "main"]);
    git(&["commit", "-qm", "One", "--allow-empty"]);
    sandbox.write("work/old", "changed before");
    let (server, mut lines) = Server::run_with_journal(sandbox.command(&["serve", "--port", "0"]));
    assert_eq!(lines.next().unwrap().unwrap(), server.token);
    // Each line has the time, the folder and what has happened.
    let mut next = || lines.next().unwrap().unwrap().splitn(3, "  ").skip(1).collect::<Vec<_>>().join(": ");

    server.request("GET", "/api/projects", &[("authorization", "Bearer wrong")], "");
    assert_eq!(next(), "sai serve: ✗ login with a wrong token from 127.0.0.1");
    let mut tab = server.tab();
    assert_eq!(next(), "work: page connected");
    tab.say(json!({ "type": "show", "paths": [], "isVisible": true }));
    tab.wait("the state of git", |tab| tab.heard.iter().any(|message| message["type"] == "git"));
    assert_eq!(server.ask("POST", "/api/files/create", json!({ "path": "a\u{1b}[2Jb", "isFolder": false })).0, 200);
    assert_eq!(next(), "work: changed ab");
    git(&["commit", "-qm", "Two", "--allow-empty"]);
    let commit = next();
    assert!(commit.starts_with("work: commit ") && commit.ends_with(" Two"), "{commit}");
    git(&["switch", "-qc", "other"]);
    assert_eq!(next(), "work: on branch other");
    assert_eq!(server.ask("POST", "/api/files/delete", json!({ "path": "gone" })).0, 404);
    assert_eq!(next(), "work: ✗ gone does not exist.");
    drop(tab);
    assert_eq!(next(), "work: page disconnected");
}

#[test]
fn a_file_is_saved_only_over_the_version_that_was_read() {
    let sandbox = Sandbox::new("serve-files", |_, _| text("Hello."));
    std::fs::create_dir(sandbox.path("work/src")).unwrap();
    sandbox.write("work/src/a b", "one\r\n");
    let server = Server::start(&sandbox);
    let send = |method: &str, path: &str, input: Value| server.ask(method, path, input);

    assert_eq!(send("GET", "/api/files?path=src", json!({})).1, json!([{ "name": "a b", "isFolder": false, "isIgnored": false }]));
    let (_, file) = send("GET", "/api/file?path=src%2Fa+b", json!({}));
    assert_eq!(file["text"], "one\r\n");
    let save = |text: &str| send("PUT", "/api/file", json!({ "path": "src/a b", "text": text, "hash": file["hash"] }));
    assert_eq!(save("two").0, 200);
    let error = json!({ "error": "src/a b has changed on disk." });
    assert_eq!(save("three"), (409, error));
    assert_eq!(send("POST", "/api/files/rename", json!({ "from": "src", "to": "code" })).0, 200);
    assert_eq!(std::fs::read_to_string(sandbox.path("work/code/a b")).unwrap(), "two");

    let long = json!({ "files": [{ "path": "src/a b", "text": "a".repeat(21 << 20), "hash": "" }] });
    assert_eq!(send("POST", "/api/files/save", long), (413, json!({ "error": "This is more than 20 MB at once." })));
}

#[test]
fn a_picture_needs_the_login_and_is_never_a_page() {
    let sandbox = Sandbox::new("serve-bytes", |_, _| text("Hello."));
    sandbox.write("work/a.svg", "<svg><script>alert(1)</script></svg>");
    let server = Server::start(&sandbox);
    let path = format!("{}/api/bytes?path=a.svg", server.project);
    assert_eq!(server.request("GET", &path, &[], "").0, 401);

    let (status, reply) = server.request("GET", &path, &[("authorization", &format!("Bearer {}", server.token))], "");
    let (head, body) = reply.split_once("\r\n\r\n").unwrap();
    assert_eq!((status, body), (200, "<svg><script>alert(1)</script></svg>"));
    for header in ["content-type: application/octet-stream", "x-content-type-options: nosniff"] {
        assert!(head.lines().any(|line| line == header), "{head}");
    }
}

#[test]
fn a_download_has_an_address_for_one_use_and_an_upload_needs_the_login() {
    let sandbox = Sandbox::new("serve-transfer", |_, _| text("Hello."));
    sandbox.write("work/a.html", "<script>alert(1)</script>");
    let server = Server::start(&sandbox);
    let (status, ready) = server.ask("POST", "/api/files/download", json!({ "paths": ["a.html"] }));
    assert_eq!(status, 200, "{ready}");
    let address = ready["address"].as_str().unwrap();
    assert!(!address.contains(&server.token));
    let (status, reply) = server.request("GET", address, &[], "");
    assert_eq!((status, reply.split_once("\r\n\r\n").unwrap().1), (200, "<script>alert(1)</script>"));
    for header in ["content-type: application/octet-stream", "content-disposition: attachment; filename*=UTF-8''a.html"] {
        assert!(reply.lines().any(|line| line == header), "{reply}");
    }
    assert_eq!(server.request("GET", address, &[], "").0, 404);

    let head = json!({ "folder": "", "replaced": [], "items": [{ "path": "new/b", "size": 4 }] }).to_string();
    let path = format!("{}/api/files/upload?size={}", server.project, head.len());
    let (login, own) = (("authorization", &*format!("Bearer {}", server.token)), ("origin", &*format!("http://{}", server.address)));
    let bytes = ("content-type", "application/octet-stream");
    let send = |headers: &[(&str, &str)]| server.request("POST", &path, headers, &format!("{head}text")).0;
    assert_eq!(send(&[own, bytes]), 401);
    assert_eq!(send(&[login, bytes]), 403);
    assert_eq!(send(&[login, ("origin", "http://elsewhere"), bytes]), 403);
    assert_eq!(send(&[login, own, ("content-type", "text/plain")]), 415);
    assert!(!sandbox.path("work/new").exists());
    assert_eq!(send(&[login, own, bytes]), 200);
    assert_eq!(std::fs::read_to_string(sandbox.path("work/new/b")).unwrap(), "text");
    assert_eq!(send(&[login, own, bytes]), 409);
}

#[test]
fn a_search_streams_its_matches_and_replaces_them() {
    let sandbox = Sandbox::new("serve-search", |_, _| text("Hello."));
    sandbox.write("work/a.txt", "one two\r\n");
    sandbox.write("work/b.txt", "one\n");
    sandbox.write("work/c.txt", "one\n");
    let server = Server::start(&sandbox);
    let (login, own) = (format!("Bearer {}", server.token), format!("http://{}", server.address));
    let headers = [("authorization", &*login), ("origin", &own), ("content-type", "application/json")];
    let send =
        |method: &str, path: &str, input: Value| server.request(method, &format!("{}{path}", server.project), &headers, &input.to_string());

    let query = |text: &str| json!({ "text": text, "isCaseSensitive": false, "isWholeWord": false, "isRegex": true });
    let search = |text: &str, include: &str| {
        let (status, reply) = send("POST", "/api/search", json!({ "query": query(text), "include": include, "exclude": "c*" }));
        (status, reply.lines().filter_map(|line| serde_json::from_str(line).ok()).filter(Value::is_object).collect::<Vec<_>>())
    };
    let (status, found) = search("(ONE)", "");
    assert_eq!((status, found.len()), (200, 3), "{found:?}");
    assert_eq!((&found[0]["path"], &found[1]["path"]), (&json!("a.txt"), &json!("b.txt")));
    assert_eq!(found[2], json!({ "type": "end", "hasMore": false, "notSearched": [] }));
    assert_eq!(search("(one", "").0, 400);
    assert_eq!(search("one", "./b*").1[0]["path"], "b.txt");
    let reason = "Invalid pattern {b: unclosed alternate group";
    assert_eq!(search("one", "{b").1, [json!({ "type": "invalid", "include": reason, "exclude": null })]);

    sandbox.write("work/b.txt", "one more\n");
    let files = found[..2].iter().map(|file| json!({ "path": file["path"], "hash": file["hash"], "starts": [0] }));
    let input = json!({ "query": query("(ONE)"), "replacement": "$1!", "files": files.collect::<Vec<_>>() });
    let (status, reply) = send("POST", "/api/replace", input);
    assert!(status == 200 && reply.contains(r#""problems":["b.txt has changed on disk."]"#), "{reply}");
    let read = |path: &str| std::fs::read_to_string(sandbox.path(path)).unwrap();
    assert_eq!((read("work/a.txt"), read("work/b.txt")), ("one! two\r\n".into(), "one more\n".into()));

    assert!(send("GET", "/api/names?query=btx", json!({})).1.ends_with(r#"{"paths":["b.txt"],"hasMore":false}"#));
    assert!(
        send("POST", "/api/links", json!({ "texts": ["a.txt", "gone"], "folder": sandbox.path("work") })).1.ends_with(r#"["a.txt",null]"#)
    );
}

#[test]
fn a_git_that_hangs_does_not_hold_up_the_files() {
    let sandbox = Sandbox::new("serve-hang", |_, _| text("Hello."));
    sandbox.program("git", "#!/bin/sh\nexec sleep 60\n");
    let mut command = sandbox.command(&["serve", "--port", "0"]);
    command.env("PATH", format!("{}:{}", sandbox.path("bin").display(), std::env::var("PATH").unwrap()));
    let server = Server::run(command);

    let mut tabs = [server.tab(), server.tab()];
    for tab in &mut tabs {
        tab.say(json!({ "type": "show", "paths": ["a"], "isVisible": true }));
        tab.wait("the first look", |tab| tab.heard.iter().any(|message| message["type"] == "changed"));
        tab.heard.retain(|message| message["type"] != "changed");
    }
    sandbox.write("work/a", "a");
    for tab in &mut tabs {
        tab.wait("the file", |tab| tab.heard.iter().any(|message| message["type"] == "changed"));
    }
    assert_eq!(server.children("sleep").len(), 1);
}

/// A server with two folders that have the same files, and the address of the second project.
fn two_folders(name: &str) -> (Sandbox, Server, String) {
    let sandbox = Sandbox::new(name, |_, _| text("Hello."));
    std::fs::create_dir(sandbox.path("other")).unwrap();
    sandbox.write("work/a", "of work");
    sandbox.write("other/a", "of other");
    let server = Server::start(&sandbox);
    let other = server.open(json!({ "folder": sandbox.path("other"), "isWanted": true }));
    assert_ne!(other, server.project);
    (sandbox, server, other)
}

#[test]
fn a_request_reaches_only_its_own_project() {
    let (sandbox, server, other) = two_folders("serve-own");
    let ask = |method: &str, path: String, input: Value| server.ask_all(method, &path, input);
    let read = |project: &str, path: &str| ask("GET", format!("{project}/api/file?path={path}"), json!({}));
    let (work, file) = (server.project.clone(), read(&other, "a").1);
    assert_eq!((&read(&work, "a").1["text"], &file["text"]), (&json!("of work"), &json!("of other")));

    // What a page knows of one project changes nothing in the other one.
    let save = |project: &str, path: &str| {
        ask("PUT", format!("{project}/api/file"), json!({ "path": path, "text": "new", "hash": file["hash"] })).0
    };
    assert_eq!(save(&work, "a"), 409);
    let inside = sandbox.path("other/a").canonicalize().unwrap();
    assert_eq!(save(&work, "../other/a"), 403);
    for path in ["../other/a", inside.to_str().unwrap()] {
        for (action, input) in [
            ("create", json!({ "path": path, "isFolder": false })),
            ("delete", json!({ "path": path })),
            ("rename", json!({ "from": path, "to": "b" })),
            ("rename", json!({ "from": "a", "to": path })),
        ] {
            assert_eq!(ask("POST", format!("{work}/api/files/{action}"), input).0, 403, "{action} {path}");
        }
    }
    let names = |project: &str| ask("GET", format!("{project}/api/names?query=a"), json!({})).1["paths"].clone();
    assert_eq!((names(&work), names(&other)), (json!(["a"]), json!(["a"])));
    assert_eq!(std::fs::read_to_string(sandbox.path("other/a")).unwrap(), "of other");
    assert_eq!(save(&other, "a"), 200);
    let text = |path: &str| std::fs::read_to_string(sandbox.path(path)).unwrap();
    assert_eq!((text("work/a"), text("other/a")), ("of work".into(), "new".into()));
    // By its whole path, a page of another folder can open and save it too, but never over a version that it has not seen.
    let whole = inside.to_str().unwrap();
    assert_eq!(save(&work, whole), 409);
    let hash = read(&work, whole).1["hash"].clone();
    let input = json!({ "path": whole, "text": "of work too", "hash": hash });
    assert_eq!(ask("PUT", format!("{work}/api/file"), input).0, 200);
    assert_eq!((text("work/a"), text("other/a")), ("of work".into(), "of work too".into()));

    // Without the ID of a project, or with a wrong one, there is none.
    assert_eq!(ask("GET", "/api/file?path=a".into(), json!({})).0, 404);
    for project in ["/project/", "/project/none"] {
        assert_eq!(read(project, "a").0, 421, "{project}");
        assert!(server.socket(&format!("{project}/socket"), &format!("http://{}", server.address)).is_none());
    }
}

#[test]
fn closing_a_folder_leaves_its_agent_running() {
    let (sandbox, server, other) = two_folders("serve-two");
    let (mut first, mut second) = (server.tab(), server.tab_of(&other));
    first.turn_to(100, 30);
    first.wait_for_sai();
    let kept = second.agent().to_string();
    second.turn_to(90, 20);
    second.wait_for_sai();
    assert_eq!(server.children("sai").len(), 2);

    // Both work at the same time, and each tab watches the files of its own project.
    first.paste("in work");
    second.paste("in other");
    first.wait_for("in work");
    second.wait_for("in other");
    for (tab, columns) in [(&mut first, 100), (&mut second, 90)] {
        tab.say(json!({ "type": "show", "paths": ["a"], "isVisible": true }));
        tab.wait("the first look", |tab| tab.heard.iter().any(|message| message["type"] == "changed"));
        assert_eq!(tab.terminal()["size"]["columns"], columns);
        assert!(!tab.output.contains("in "), "{}", tab.output);
        tab.heard.retain(|message| message["type"] == "terminal");
    }
    sandbox.write("other/a", "changed there");
    second.wait("the change", |tab| tab.heard.iter().any(|message| message["type"] == "changed"));
    std::thread::sleep(Duration::from_millis(1200));
    first.paste("!");
    first.wait_for("!");
    assert!(!first.heard.iter().any(|message| message["type"] == "changed"));

    let id = other.trim_start_matches("/project/");
    assert_eq!(server.ask_all("POST", "/api/projects/close", json!({ "id": id, "isSure": false })).0, 200);
    second.wait("that it was closed", |tab| tab.heard.last().is_some_and(|message| message["type"] == "closed"));
    let mut attached = server.attach(&server.project, &kept);
    attached.wait_for("in other");
    assert_eq!(server.children("sai").len(), 2);
    first.paste("later");
    first.wait_for("later");
    for path in ["/api/file?path=a", "/api/project"] {
        assert_eq!(server.ask_all("GET", &format!("{other}{path}"), json!({})).0, 410);
    }
    assert!(server.socket(&format!("{other}/socket"), &format!("http://{}", server.address)).is_none());
    assert_eq!(server.ask_all("POST", "/api/projects/close", json!({ "id": id, "isSure": false })).0, 410);

    // It is another project when it is opened again.
    let again = server.open(json!({ "folder": sandbox.path("other"), "isWanted": true }));
    assert_ne!(again, other);
    let mut third = server.tab_of(&again);
    assert_eq!(third.terminal()["progress"], "waiting");
    third.turn_to(90, 20);
    third.wait_for_sai();
    let all = server.children("sai");
    assert_eq!(all.len(), 3);
    drop((first, attached, third));
    server.stop();
    let started = Instant::now();
    let is_running = |id: &String| Command::new("kill").args(["-0", id]).stderr(Stdio::null()).status().unwrap().success();
    while all.iter().any(is_running) {
        assert!(started.elapsed() < PATIENCE, "sai still runs.");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_working_directory_and_name_follow_the_agent_across_folders_and_sessions() {
    let (sandbox, server, other) = two_folders("serve-keep");
    let mut first = server.tab();
    first.turn_to(100, 30);
    first.wait_for_sai();
    let id = first.agent().to_string();
    let sai = server.sai().unwrap();
    let folder = |path: &str| sandbox.path(path).canonicalize().unwrap();
    let listed = |name: &str, path: &str| json!([{ "id": id, "folder": folder(path), "name": name }]);
    let unnamed = |tab: &mut Tab| {
        tab.wait("the new session", |tab| tab.agents()[0]["name"].as_str().is_some_and(|name| name.starts_with("sai-")));
        let name = tab.agents()[0]["name"].as_str().unwrap().to_string();
        assert_eq!(tab.agents(), &listed(&name, "work"));
        name
    };

    // Even before there is a draft, the agent follows the tab to a different project.
    let mut tab = server.attach(&other, &id);
    assert_eq!(tab.agent(), id);
    assert_eq!(tab.last("sai")["folder"], json!(folder("work")));
    let before = unnamed(&mut tab);
    tab.turn_to(90, 20);
    tab.keys("First question\r");
    tab.wait_for("Hello.");
    let session = std::fs::read_to_string(sandbox.session_file()).unwrap();
    let header: Value = serde_json::from_str(session.lines().next().unwrap()).unwrap();
    assert_eq!(before, format!("sai-{}", header["id"].as_str().unwrap()));
    let mut reloaded = server.attach(&server.project, &id);
    reloaded.wait("the same name after a prompt", |tab| tab.agents() == &listed(&before, "work"));
    tab.keys("/rename Notes\r");
    first.wait("the chosen name", |tab| tab.agents() == &listed("Notes", "work"));

    tab.keys("/new\r");
    let after = unnamed(&mut first);
    assert_ne!(after, before);
    assert_eq!(server.sai(), Some(sai));
    tab.keys("/cd ../other\r");
    for page in [&mut first, &mut tab] {
        page.wait("the new working directory", |tab| {
            tab.last("sai")["folder"] == json!(folder("other")) && tab.agents() == &listed(&after, "other")
        });
        assert_eq!(page.agent(), id);
    }

    tab.keys("/quit\r");
    for page in [&mut first, &mut tab, &mut reloaded] {
        page.wait_for_progress("ended");
        page.wait("no attached agent", |tab| tab.agent().is_empty() && tab.agents() == &json!([]));
    }
}

#[test]
fn an_agent_can_be_stopped_without_disturbing_another_in_the_same_folder() {
    let sandbox = Sandbox::new("serve-agents", |_, _| text("Hello."));
    let server = Server::start(&sandbox);
    let (mut first, mut second) = (server.tab(), server.tab());
    assert_ne!(first.agent(), second.agent());
    for tab in [&mut first, &mut second] {
        tab.turn_to(100, 30);
        tab.wait_for_sai();
    }
    first.paste("first draft");
    first.wait_for("first draft");
    second.paste("second draft");
    second.wait_for("second draft");
    second.wait("both agents", |tab| tab.agents().as_array().is_some_and(|agents| agents.len() == 2));

    let id = first.agent().to_string();
    let mut shared = server.attach(&server.project, &id);
    shared.wait_for("first draft");
    let login = format!("Bearer {}", server.token);
    let input = json!({ "id": id }).to_string();
    assert_eq!(server.request("POST", "/api/agents/close", &[("authorization", &login)], &input).0, 403);
    let close = || server.ask_all("POST", "/api/agents/close", json!({ "id": id })).0;
    assert_eq!(close(), 200);
    let stale = server.attach(&server.project, &id);
    assert_eq!(stale.agent(), "");
    for page in [&mut first, &mut shared] {
        page.wait_for_progress("ended");
        page.wait("no attached agent", |tab| tab.agent().is_empty());
    }
    assert_eq!(close(), 404);
    second.wait("only the second agent", |tab| {
        tab.agents().as_array().is_some_and(|agents| agents.len() == 1 && agents[0]["id"] == tab.agent())
    });
    second.paste(" remains");
    second.wait_for("remains");
    let mut reloaded = server.attach(&server.project, second.agent());
    reloaded.wait_for("second draft remains");
    server.stop();
    assert!(std::fs::read_to_string(sandbox.path("home/history.jsonl")).unwrap().contains("first draft"));
}

#[test]
fn the_end_of_the_server_leaves_no_lock_behind() {
    let sandbox = Sandbox::new("serve-lock", |_, _| text("Hello."));
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(sandbox.path("work")).status().unwrap().success());
    git(&["init", "-q", "-b", "main"]);
    for (name, value) in [("user.name", "a"), ("user.email", "a@a"), ("commit.gpgsign", "false"), ("filter.slow.clean", "cat")] {
        git(&["config", name, value]);
    }
    sandbox.write("work/.gitattributes", "a filter=slow");
    sandbox.write("work/a", "one");
    git(&["add", "."]);
    git(&["commit", "-qm", "One"]);
    git(&["switch", "-qc", "other"]);
    sandbox.write("work/a", "two");
    git(&["commit", "-qam", "Two"]);
    git(&["switch", "-q", "main"]);
    git(&["config", "filter.slow.smudge", "sleep 60; cat"]);

    let server = Server::start(&sandbox);
    let lock = sandbox.path("work/.git/index.lock");
    let mut stream = TcpStream::connect(&server.address).unwrap();
    let body = r#"{"name":"other","remote":null}"#;
    let login = format!("authorization: Bearer {}\r\norigin: http://{}", server.token, server.address);
    let head = format!("POST {}/api/branches/switch HTTP/1.1\r\nhost: {}\r\n{login}", server.project, server.address);
    write!(stream, "{head}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap();
    let started = Instant::now();
    while !lock.exists() {
        assert!(started.elapsed() < PATIENCE);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(server.stop().code(), Some(143));
    assert!(!lock.exists());
}

#[test]
fn a_folder_is_one_project_by_every_way_to_it() {
    let (sandbox, server, other) = two_folders("serve-ways");
    let open = |folder: &str, is_wanted: bool| {
        server.ask_all("POST", "/api/projects/open", json!({ "folder": sandbox.path(folder), "isWanted": is_wanted }))
    };
    std::os::unix::fs::symlink("other", sandbox.path("link")).unwrap();
    for folder in ["other", "link", "work/../other", "other/"] {
        assert_eq!(format!("/project/{}", open(folder, false).1["id"].as_str().unwrap()), other, "{folder}");
    }

    // A folder inside of another one is a project of its own, with the same files.
    std::fs::create_dir_all(sandbox.path("work/inner")).unwrap();
    sandbox.write("work/inner/b", "one");
    let inner = server.open(json!({ "folder": sandbox.path("work/inner"), "isWanted": true }));
    let hash = server.ask_all("GET", &format!("{inner}/api/file?path=b"), json!({})).1["hash"].clone();
    let save = |project: &str, path: &str| {
        let input = json!({ "path": path, "text": format!("by {project}"), "hash": hash });
        server.ask_all("PUT", &format!("{project}/api/file"), input).0
    };
    assert_eq!((save(&server.project, "inner/b"), save(&inner, "b")), (200, 409));
    assert_eq!(server.ask_all("GET", &format!("{inner}/api/file?path=a"), json!({})).0, 404);

    // Any page can lead to an address with a folder, and sai would start the servers of that folder.
    std::fs::create_dir_all(sandbox.path("new")).unwrap();
    assert_eq!(open("new", false).0, 428);
    assert_eq!(open("gone", true).0, 404);
    assert_eq!(open("work/a", true).0, 404);
    sandbox.answer(&["--print", "hello"]);
    let known = sandbox.command(&["--print", "hello"]).current_dir(sandbox.path("new")).output().unwrap();
    assert!(known.status.success());
    assert_eq!(open("new", false).0, 200);

    let list = |text: &str| {
        let (_, found) = server.ask_all("GET", &format!("/api/projects?text={text}"), json!({}));
        let name = |folder: &Value| (folder["name"].as_str().unwrap().rsplit('/').next().unwrap().to_string(), !folder["id"].is_null());
        found.as_array().unwrap().iter().map(name).collect::<Vec<_>>()
    };
    let named = |names: &[(&str, bool)]| names.iter().map(|(name, is_open)| (name.to_string(), *is_open)).collect::<Vec<_>>();
    assert_eq!(list(""), named(&[("work", true), ("other", true), ("inner", true), ("new", true)]));
    assert_eq!(list("INNER"), named(&[("inner", true)]));
    let folder = sandbox.path("wo").canonicalize().unwrap_or(sandbox.path("wo"));
    assert_eq!(list(folder.to_str().unwrap())[0], ("work".to_string(), true));
    std::os::unix::fs::symlink(".", sandbox.path("way")).unwrap();
    assert_eq!(list(sandbox.path("way/wo").to_str().unwrap())[0], ("work".to_string(), true));
}

#[test]
fn serve_is_a_command_only_with_options() {
    let sandbox = Sandbox::new("serve-command", |_, _| text("Hello."));
    assert!(sandbox.answer(&["serve", "--help"]).contains("--port <port>"));
    assert_eq!(sandbox.answer(&["serve", "the", "page", "--print"]), "Hello.");
    assert_eq!(sandbox.answer(&["serve", "--print", "the", "page"]), "Hello.");
    assert!(sandbox.error(&["serve", "--print"]).contains("--print"));
    assert!(sandbox.error(&["serve", "the", "page"]).contains("The interface needs a terminal."));

    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    let error = sandbox.error(&["serve", "--port", &port]);
    assert_eq!(error, format!("sai: Port {port} is already in use. Choose another one with --port."));
    assert!(sandbox.error(&["serve", "--port", "web"]).contains("web"));
    assert!(sandbox.error(&["serve", "--host", "not an address"]).contains("Cannot listen on not an address"));
}
