use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// What the server does with a request.
pub enum Reply {
    /// The deltas of one response and its finish reason.
    Stream(Vec<Value>, &'static str),
    /// A content type and a body, sent as they are.
    Raw(&'static str, String),
    /// The same, but the connection closes before the announced end.
    Cut(&'static str, String),
    Error(u16, &'static str),
    /// Sends the client to another address, where a POST becomes a GET.
    Moved(&'static str),
}

pub fn text(text: &str) -> Reply {
    Reply::Stream(vec![json!({ "content": text })], "stop")
}

pub fn calls(calls: &[(&str, Value)]) -> Reply {
    let call = |(index, (name, arguments)): (usize, &(&str, Value))| {
        // Strings are sent as they are, to test broken arguments.
        let arguments = arguments.as_str().map_or_else(|| arguments.to_string(), String::from);
        json!({ "tool_calls": [{ "index": index, "id": format!("call_{index}"), "function": { "name": name, "arguments": arguments } }] })
    };
    let reasoning = json!({ "reasoning_content": "I need the files.\n" });
    Reply::Stream(std::iter::once(reasoning).chain(calls.iter().enumerate().map(call)).collect(), "tool_calls")
}

pub struct Sandbox {
    pub root: PathBuf,
    pub requests: Arc<Mutex<Vec<Value>>>,
}

impl Sandbox {
    /// `reply` gets the number of the request and its body.
    pub fn new(name: &str, reply: impl Fn(usize, &Value) -> Reply + Send + Sync + 'static) -> Self {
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

    pub fn path(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    pub fn write(&self, path: &str, text: &str) {
        std::fs::write(self.path(path), text).unwrap();
    }

    /// Puts a program into the folder `bin`.
    pub fn program(&self, name: &str, text: &str) {
        let path = self.path("bin").join(name);
        std::fs::create_dir_all(self.path("bin")).unwrap();
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(path, PermissionsExt::from_mode(0o755)).unwrap();
    }

    /// Adds settings to the model in the config.
    pub fn configure(&self, settings: &str) {
        let config = std::fs::read_to_string(self.path("home/config.toml")).unwrap();
        self.write("home/config.toml", &config.replace("{ id = \"m\" }", &format!("{{ id = \"m\", {settings} }}")));
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sai"));
        command
            .args(args)
            .current_dir(self.path("work"))
            .env("SAI_HOME", self.path("home"))
            .env("HOME", self.path("home"))
            .env_remove("XDG_DATA_HOME");
        // Without a display, no test can replace the clipboard of the user.
        command.env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY").stdin(Stdio::null());
        command
    }

    pub fn sai(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    pub fn answer(&self, args: &[&str]) -> String {
        let output = self.sai(args);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    /// Runs sai with little time and memory, because it can take all of them when something is broken.
    pub fn limited(&self, args: &[&str]) -> Output {
        let sai = self.command(args);
        let mut command = Command::new("sh");
        // macOS has no limit for the memory, but it has one for the time of the processor.
        command
            .args(["-c", "ulimit -t 10; ulimit -v 8000000 2> /dev/null; exec \"$0\" \"$@\""])
            .arg(sai.get_program())
            .args(sai.get_args());
        command.current_dir(self.path("work")).envs(sai.get_envs().filter_map(|(name, value)| Some((name, value?))));
        let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() > Duration::from_secs(10) {
                child.kill().unwrap();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        child.wait_with_output().unwrap()
    }

    /// Writes what the user has chosen in the interface.
    pub fn choose(&self, state: &Value) {
        self.write("home/state.json", &state.to_string());
    }

    /// The choices that are saved.
    pub fn state(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.path("home/state.json")).unwrap()).unwrap()
    }

    /// What a command that fails writes to standard error.
    pub fn error(&self, args: &[&str]) -> String {
        let output = self.sai(args);
        assert_eq!(output.status.code(), Some(1), "{}", String::from_utf8_lossy(&output.stdout));
        String::from_utf8(output.stderr).unwrap().trim().into()
    }

    pub fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }

    /// The file of the only session.
    pub fn session_file(&self) -> PathBuf {
        std::fs::read_dir(self.path("home/sessions")).unwrap().next().unwrap().unwrap().path().join("session.jsonl")
    }

    /// Writes the entry that /tree writes, to continue after an entry.
    pub fn go_to(&self, after: usize) {
        self.append(&json!({ "type": "branch", "after": after }));
    }

    /// Adds an entry to the only session.
    pub fn append(&self, entry: &Value) {
        let mut file = std::fs::File::options().append(true).open(self.session_file()).unwrap();
        writeln!(file, "{entry}").unwrap();
    }

    /// Input and output tokens of each request, as the session and its subagents have stored them.
    pub fn usage(&self) -> Vec<(u64, u64)> {
        self.usage_entries().iter().map(|entry| (entry["input"].as_u64().unwrap(), entry["output"].as_u64().unwrap())).collect()
    }

    /// What each request has cost.
    pub fn costs(&self) -> Vec<f64> {
        self.usage_entries().iter().map(|entry| entry["cost"].as_f64().unwrap_or(0.0)).collect()
    }

    pub fn usage_entries(&self) -> Vec<Value> {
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

/// Waits until something has happened. Fails when the program has ended before.
pub fn wait_until(child: &mut Child, has_happened: impl Fn() -> bool) {
    while !has_happened() {
        assert!(child.try_wait().unwrap().is_none(), "sai has ended too early.");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Starts a program and ends it with a signal as soon as something has happened.
pub fn end_when(mut command: Command, has_happened: impl Fn() -> bool) -> ExitStatus {
    let mut child = command.stderr(Stdio::null()).spawn().unwrap();
    wait_until(&mut child, has_happened);
    assert!(Command::new("kill").arg(child.id().to_string()).status().unwrap().success());
    child.wait().unwrap()
}

pub fn serve(mut stream: TcpStream, requests: &Mutex<Vec<Value>>, reply: &dyn Fn(usize, &Value) -> Reply) {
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
    // A question for the list of models gets no answer.
    let Ok(body) = serde_json::from_slice::<Value>(&body) else { return };
    let number = {
        let mut requests = requests.lock().unwrap();
        requests.push(body.clone());
        requests.len() - 1
    };

    let reply = reply(number, &body);
    let missing = matches!(reply, Reply::Cut(..)) as usize;
    let place = if let Reply::Moved(address) = reply { format!("location: {address}\r\n") } else { String::new() };
    let (status, kind, data) = match reply {
        Reply::Moved(_) => (301, "text/html", String::new()),
        Reply::Error(status, message) => (status, "application/json", json!({ "error": { "message": message } }).to_string()),
        Reply::Raw(kind, data) | Reply::Cut(kind, data) => (200, kind, data),
        Reply::Stream(deltas, finish) => {
            let chunk =
                |delta: &Value, finish: Value| format!("data: {}\n\n", json!({ "choices": [{ "delta": delta, "finish_reason": finish }] }));
            let mut data: String = deltas.iter().map(|delta| chunk(delta, Value::Null)).collect();
            data += &chunk(&json!({}), json!(finish));
            (200, "text/event-stream", data + "data: [DONE]\n\n")
        }
    };
    let length = data.len() + missing;
    let head = format!("HTTP/1.1 {status} x\r\ncontent-type: {kind}\r\ncontent-length: {length}\r\n{place}connection: close\r\n\r\n");
    let _ = stream.write_all((head + &data).as_bytes());
}

pub fn messages(request: &Value) -> &[Value] {
    request["messages"].as_array().unwrap()
}

pub fn last(request: &Value) -> &str {
    messages(request).last().unwrap()["content"].as_str().unwrap()
}
