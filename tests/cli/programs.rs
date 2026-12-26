use std::env::consts::{ARCH, OS};
use std::fs::{Permissions, create_dir, read_dir, set_permissions};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aws_lc_rs::digest::{SHA256, digest};
use flate2::{Compression, write::GzEncoder};
use serde_json::{Value, json};

use crate::language::{LANGUAGE_SERVER, ask, connect_in, heard, wait_for_answer, wait_for_end};
use crate::sandbox::{Sandbox, text};
use crate::serve::Server;

/// What is wrong with a download.
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    Checksum,
    NoChecksum,
    /// The connection ends before the file does.
    Cut,
    /// It is no archive.
    Content,
    /// The program does not run here.
    Program,
    /// It never ends.
    Slow,
}

/// Stands for GitHub.
struct Downloads {
    address: String,
    /// The latest version, and what is wrong with it.
    state: Arc<Mutex<(&'static str, Fault)>>,
    /// The paths of all requests.
    asked: Arc<Mutex<Vec<String>>>,
}

fn archive(version: &str, fault: Fault) -> Vec<u8> {
    if fault == Fault::Content {
        return b"not an archive".into();
    }
    let program = match fault {
        Fault::Program => "#!/bin/sh\necho 'a library is missing' >&2; exit 1\n".into(),
        _ => LANGUAGE_SERVER.replace("0.5.0", version).replace("echo start", &format!("echo start {version}")),
    };
    let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o755);
    header.set_size(program.len() as u64);
    archive.append_data(&mut header, "ty-system/ty", program.as_bytes()).unwrap();
    archive.into_inner().unwrap().finish().unwrap()
}

fn answer(mut stream: TcpStream, address: &str, (version, fault): (&str, Fault), asked: &Mutex<Vec<String>>) {
    let mut request = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    request.read_line(&mut line).unwrap();
    let path = line.split(' ').nth(1).unwrap().to_string();
    while line != "\r\n" {
        line.clear();
        request.read_line(&mut line).unwrap();
    }
    asked.lock().unwrap().push(path.clone());

    let system = format!("{ARCH}-{}", if OS == "macos" { "apple-darwin" } else { "unknown-linux-gnu" });
    let (file, content) = (format!("ty-{system}.tar.gz"), archive(version, fault));
    let body = match path.as_str() {
        "/repos/astral-sh/ty/releases/latest" => {
            let checked = if fault == Fault::Checksum { b"something else" } else { &content[..] };
            let checksum: String = digest(&SHA256, checked).as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
            let checksum = if fault == Fault::NoChecksum { Value::Null } else { json!(format!("sha256:{checksum}")) };
            // An address in the answer does not count.
            let asset = json!({ "name": file, "digest": checksum, "browser_download_url": format!("{address}/other") });
            json!({ "tag_name": version, "assets": [asset] }).to_string().into_bytes()
        }
        path if path == format!("/astral-sh/ty/releases/download/{version}/{file}") => content,
        _ => panic!("sai asked for {path}"),
    };
    let is_file = path.ends_with(".gz");
    let sent = if is_file && matches!(fault, Fault::Cut | Fault::Slow) { body.len() / 2 } else { body.len() };
    write!(stream, "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n", body.len()).unwrap();
    let _ = stream.write_all(&body[..sent]);
    if is_file && fault == Fault::Slow {
        std::thread::sleep(Duration::from_secs(60));
    }
}

impl Downloads {
    fn new(version: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (state, asked) = (Arc::new(Mutex::new((version, Fault::None))), Arc::new(Mutex::new(Vec::new())));
        let (own_state, own_asked, own_address) = (state.clone(), asked.clone(), address.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (state, asked, address) = (*own_state.lock().unwrap(), own_asked.clone(), own_address.clone());
                std::thread::spawn(move || answer(stream, &address, state, &asked));
            }
        });
        Self { address, state, asked }
    }

    fn offer(&self, version: &'static str, fault: Fault) {
        *self.state.lock().unwrap() = (version, fault);
    }
}

fn serve(sandbox: &Sandbox, downloads: &str) -> Server {
    let mut command = sandbox.command(&["serve", "--port", "0"]);
    command.env("PATH", format!("{}:/usr/bin:/bin", sandbox.path("bin").display())).env("SAI_TEST_DOWNLOADS", downloads);
    Server::run(command)
}

/// What the page shows of ty.
fn listed(server: &Server) -> Value {
    server.ask("GET", "/api/languages?withUpdates=true", json!({})).1["servers"][1].clone()
}

fn wait_until(server: &Server, is_done: impl Fn(&Value) -> bool) -> Value {
    let started = Instant::now();
    loop {
        let listed = listed(server);
        if is_done(&listed) {
            return listed;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{listed}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn install(server: &Server) -> Value {
    assert_eq!(server.ask_all("POST", "/api/programs/install", json!({ "server": "ty" })).0, 200);
    wait_until(server, |listed| listed["loading"].is_null())
}

/// The versions on disk, without the link to the installed one.
fn versions(sandbox: &Sandbox) -> Vec<String> {
    let names = read_dir(sandbox.path("home/servers/ty")).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut versions: Vec<_> = names.filter_map(|name| Some(name.split_once('_')?.0.to_string())).collect();
    versions.sort();
    versions
}

fn wait_for_versions(sandbox: &Sandbox, expected: &[&str]) {
    let started = Instant::now();
    while versions(sandbox) != expected {
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", versions(sandbox));
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_language_server_that_runs_survives_its_update_and_its_removal() {
    let (sandbox, downloads) = (Sandbox::new("programs", |_, _| text("Hello.")), Downloads::new("1.0.0"));
    create_dir(sandbox.path("bin")).unwrap();
    sandbox.write("bin/ty", LANGUAGE_SERVER);
    set_permissions(sandbox.path("bin/ty"), Permissions::from_mode(0o755)).unwrap();
    let (server, other) = (serve(&sandbox, &downloads.address), serve(&sandbox, &downloads.address));

    let found = listed(&server);
    assert_eq!((&found["version"], found["path"].is_string()), (&json!("0.5.0"), true));
    let installed = install(&server);
    assert_eq!((&installed["version"], &installed["path"], &installed["problem"]), (&json!("1.0.0"), &Value::Null, &Value::Null));

    let start_in = |server: &Server, project: &str| {
        let mut tab = connect_in(server, project, "ty");
        ask(&mut tab, 1, "initialize");
        wait_for_answer(&mut tab, 1);
        tab
    };
    let start = |server: &Server| start_in(server, &server.project);
    let (mut tab, mut other_tab) = (start(&server), start(&other));
    assert_eq!(heard(&sandbox).matches("start 1.0.0\n").count(), 2);

    // Another folder has the same program and a server of its own.
    create_dir(sandbox.path("second")).unwrap();
    let second = server.open(json!({ "folder": sandbox.path("second"), "isWanted": true }));
    let parts = |project: &str| server.ask_all("GET", &format!("{project}/api/languages"), json!({})).1["servers"][1]["parts"].clone();
    assert_eq!((parts(&server.project).as_array().unwrap().len(), parts(&second)), (1, json!([])));
    let mut second_tab = start_in(&server, &second);
    assert_eq!(heard(&sandbox).matches("start 1.0.0\n").count(), 3);

    // Only an installed one is looked at for updates, and only once an hour.
    downloads.offer("2.0.0", Fault::None);
    let is_question = |path: &&String| path.ends_with("/latest");
    let questions = || downloads.asked.lock().unwrap().iter().filter(is_question).count();
    let before = questions();
    wait_until(&other, |listed| listed["update"] == "2.0.0");
    listed(&other);
    assert_eq!(questions(), before + 1);

    install(&server);
    assert_eq!(wait_for_end(&mut tab), json!({ "type": "outdated" }));
    assert_eq!(wait_for_end(&mut second_tab), json!({ "type": "outdated" }));
    let (mut tab, mut second_tab) = (start(&server), start_in(&server, &second));
    assert_eq!(heard(&sandbox).matches("start 2.0.0\n").count(), 2);
    ask(&mut other_tab, 2, "textDocument/hover");
    assert_eq!(wait_for_answer(&mut other_tab, 2)["result"], "answer");
    wait_for_versions(&sandbox, &["1.0.0", "2.0.0"]);
    assert_eq!(other.ask("POST", "/api/languages/stop", json!({ "server": "ty" })).0, 200);
    wait_for_versions(&sandbox, &["2.0.0"]);

    assert_eq!(server.ask_all("POST", "/api/programs/remove", json!({ "server": "ty" })).0, 200);
    assert_eq!(wait_for_end(&mut tab), json!({ "type": "outdated" }));
    assert_eq!(wait_for_end(&mut second_tab), json!({ "type": "outdated" }));
    assert_eq!(listed(&server)["version"], "0.5.0");
    wait_for_versions(&sandbox, &[]);
}

#[test]
fn a_download_that_fails_changes_nothing() {
    let (sandbox, downloads) = (Sandbox::new("programs-broken", |_, _| text("Hello.")), Downloads::new("1.0.0"));
    let server = serve(&sandbox, &downloads.address);
    install(&server);

    for (fault, reason) in [
        (Fault::Checksum, "The checksum of the download is wrong"),
        (Fault::NoChecksum, "There is no checksum for ty-"),
        (Fault::Cut, "The download has ended too early."),
        (Fault::Content, "Cannot unpack the download"),
        (Fault::Program, "ty 2.0.0 does not run on this system: a library is missing"),
    ] {
        downloads.offer("2.0.0", fault);
        let listed = install(&server);
        assert!(listed["problem"].as_str().unwrap().starts_with(reason), "{listed}");
        assert_eq!((listed["version"].as_str(), versions(&sandbox)), (Some("1.0.0"), vec!["1.0.0".to_string()]));
    }

    // Nothing in the answer may lead out of the folder.
    downloads.offer("../2.0.0", Fault::None);
    assert!(install(&server)["problem"].as_str().unwrap().contains("the latest version"));
    drop(server);

    let server = serve(&sandbox, "http://127.0.0.1:9");
    assert!(install(&server)["problem"].as_str().unwrap().starts_with("Cannot connect to http://127.0.0.1:9"));
    downloads.offer("2.0.0", Fault::None);
    assert_eq!(listed(&server)["version"], "1.0.0");
}

#[test]
fn a_second_click_during_a_download_changes_nothing() {
    let (sandbox, downloads) = (Sandbox::new("programs-twice", |_, _| text("Hello.")), Downloads::new("1.0.0"));
    downloads.offer("1.0.0", Fault::Slow);
    let server = serve(&sandbox, &downloads.address);
    let install_ty = || server.ask_all("POST", "/api/programs/install", json!({ "server": "ty" })).0;
    assert_eq!(install_ty(), 200);
    let loading = wait_until(&server, |listed| listed["loading"]["done"].as_u64() > Some(0))["loading"].clone();
    assert!(loading["done"].as_u64() < loading["size"].as_u64());
    assert_eq!(install_ty(), 200);
    assert_eq!(server.ask_all("POST", "/api/programs/remove", json!({ "server": "ty" })).0, 409);
    assert_eq!(server.ask_all("POST", "/api/programs/install", json!({ "server": "../ty" })).0, 404);
    assert_eq!(listed(&server)["loading"], loading);
    assert_eq!(downloads.asked.lock().unwrap().len(), 2);

    // What a crash has left goes with the next installation.
    drop(server);
    assert_eq!(versions(&sandbox).len(), 1);
    downloads.offer("2.0.0", Fault::None);
    install(&serve(&sandbox, &downloads.address));
    wait_for_versions(&sandbox, &["2.0.0"]);
}
