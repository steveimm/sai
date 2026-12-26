pub mod disk;
mod download;
pub mod environment;
mod process;
pub mod programs;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{self, Arc, MutexGuard};

use anyhow::{Result, anyhow, ensure};
use futures_util::{SinkExt, StreamExt};
use hyper::StatusCode;
use hyper::body::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use crate::find::walker;
use crate::web::api::Failure;
use crate::web::language::disk::{Stamps, Written};
use crate::web::language::download::{Download, Source};
use crate::web::language::process::{Order, Page, Start};
use crate::web::project::Project;
use crate::web::server::Server;
use crate::web::tab::{self, SIGN_OF_LIFE, Stream, ToPage};
use crate::web::work;

/// How many messages can wait for the other side. After that, the one that sends them has to wait too.
const MAX_WAITING: usize = 16;
/// How deep in the project its top can be.
const MAX_ROOT_DEPTH: usize = 4;

/// A program that knows the code of a project.
pub struct Kind {
    /// Also the name of its program.
    name: &'static str,
    /// Those that it knows, for the user.
    languages: &'static str,
    args: &'static [&'static str],
    /// The endings of its files, and what the protocol calls their language.
    files: &'static [(&'static str, &'static str)],
    /// Files at the top of a project.
    roots: &'static [&'static str],
    download: Download,
    /// What it gets at its start, and what it gets when it asks for its settings.
    options: fn() -> Value,
    settings: fn() -> Value,
    /// What the packages of a project change below its top. The server does not look at these itself.
    packages: &'static [&'static str],
    /// Whether each part of a project can have packages and a version of its own, as in Python.
    has_environments: bool,
}

/// Those of the releases of programs in Rust.
const RUST_SYSTEMS: &[(&str, &str, &str)] = &[
    ("linux", "x86_64", "x86_64-unknown-linux-gnu"),
    ("linux", "aarch64", "aarch64-unknown-linux-gnu"),
    ("macos", "x86_64", "x86_64-apple-darwin"),
    ("macos", "aarch64", "aarch64-apple-darwin"),
];

static KINDS: [Kind; 4] = [
    Kind {
        name: "rust-analyzer",
        languages: "Rust",
        args: &[],
        files: &[("rs", "rust")],
        roots: &["Cargo.toml", "rust-project.json"],
        download: Download {
            source: Source::GitHub("rust-lang/rust-analyzer"),
            file: "rust-analyzer-{system}.gz",
            systems: RUST_SYSTEMS,
            program: "rust-analyzer",
        },
        // In the same folder, its cargo and that of sai would wait for each other.
        options: || json!({ "cargo": { "targetDir": true } }),
        settings: || Value::Null,
        packages: &[],
        has_environments: false,
    },
    Kind {
        name: "ty",
        languages: "Python",
        args: &["server"],
        files: &[("py", "python"), ("pyi", "python")],
        roots: &["pyproject.toml", "ty.toml", "setup.py", "setup.cfg", "requirements.txt"],
        download: Download { source: Source::GitHub("astral-sh/ty"), file: "ty-{system}.tar.gz", systems: RUST_SYSTEMS, program: "ty" },
        options: || Value::Null,
        settings: || Value::Null,
        packages: &[".venv", "uv.lock", "poetry.lock"],
        has_environments: true,
    },
    Kind {
        name: "tsc",
        languages: "TypeScript, JavaScript",
        args: &["--lsp", "--stdio"],
        files: &[
            ("ts", "typescript"),
            ("mts", "typescript"),
            ("cts", "typescript"),
            ("tsx", "typescriptreact"),
            ("js", "javascript"),
            ("mjs", "javascript"),
            ("cjs", "javascript"),
            ("jsx", "javascriptreact"),
        ],
        roots: &["tsconfig.json", "jsconfig.json", "package.json"],
        download: Download {
            source: Source::Npm("@typescript/typescript-{system}"),
            file: "typescript-{system}-{version}.tgz",
            systems: &[
                ("linux", "x86_64", "linux-x64"),
                ("linux", "aarch64", "linux-arm64"),
                ("macos", "x86_64", "darwin-x64"),
                ("macos", "aarch64", "darwin-arm64"),
            ],
            program: "lib/tsc",
        },
        options: || Value::Null,
        // It would run npm to load types from the network, for the packages that a package.json names.
        settings: || json!({ "disableAutomaticTypeAcquisition": true, "tsserver": { "automaticTypeAcquisition": { "enabled": false } } }),
        packages: &["node_modules", "node_modules/.package-lock.json", "package-lock.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock"],
        has_environments: false,
    },
    Kind {
        name: "clangd",
        languages: "C, C++",
        args: &[],
        files: &[("c", "c"), ("h", "cpp"), ("cc", "cpp"), ("cpp", "cpp"), ("cxx", "cpp"), ("hh", "cpp"), ("hpp", "cpp"), ("hxx", "cpp")],
        roots: &["compile_commands.json", "compile_flags.txt", ".clangd", "CMakeLists.txt"],
        download: Download {
            source: Source::GitHub("clangd/clangd"),
            file: "clangd-{system}-{version}.zip",
            // That for Linux is only for x86-64.
            systems: &[("linux", "x86_64", "linux"), ("macos", "x86_64", "mac"), ("macos", "aarch64", "mac")],
            program: "bin/clangd",
        },
        options: || Value::Null,
        settings: || Value::Null,
        packages: &[],
        has_environments: false,
    },
];

/// What the page has to know about a language server.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LanguageServer {
    name: &'static str,
    /// Whether the page has to ask for the part of the project to which a file belongs.
    has_environments: bool,
    /// The language of its files by their ending.
    files: BTreeMap<&'static str, &'static str>,
}

pub fn list() -> Vec<LanguageServer> {
    let server = |kind: &Kind| LanguageServer {
        name: kind.name,
        has_environments: kind.has_environments,
        files: kind.files.iter().copied().collect(),
    };
    KINDS.iter().map(server).collect()
}

/// Why a connection to a language server ends. The page gets it as the notification `sai/ended`, before the connection is closed.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum Ended {
    /// It is not there, or it has ended at its start and `text` says why.
    Missing {
        can_install: bool,
        text: String,
    },
    Crashed {
        text: String,
    },
    /// Another tab has it now.
    Taken,
    /// The user has stopped it.
    Stopped,
    /// The next connection starts a new one.
    Outdated,
}

impl Ended {
    fn missing(kind: &Kind, text: String) -> Self {
        Self::Missing { can_install: kind.download.is_for_this_system(), text }
    }
}

/// Names a server that the user starts or stops.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WantedServer {
    server: String,
    /// The part of the project that it is for, relative to the project. Empty for all of it.
    #[serde(default)]
    folder: String,
}

/// What follows `/language?` in the address.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Joining {
    pub server: String,
    pub folder: String,
    /// Whether the user has only turned to the tab again. That starts no server that he has stopped.
    pub is_returning: bool,
}

impl Kind {
    /// The highest folder in the project with one of the files that mark a root. When several are equally high, it is the project itself.
    fn root(&self, project: &Path) -> PathBuf {
        let found = walker(project, |_| true).0.max_depth(Some(MAX_ROOT_DEPTH)).build().flatten();
        let marked = found.filter(|entry| self.roots.iter().any(|name| entry.file_name() == *name));
        let folders: BTreeSet<_> = marked.filter_map(|entry| Some((entry.depth(), entry.path().parent()?.to_path_buf()))).collect();
        let mut folders = folders.into_iter();
        match (folders.next(), folders.next()) {
            (Some((depth, _)), Some((next, _))) if depth == next => project.into(),
            (Some((_, folder)), _) => folder,
            _ => project.into(),
        }
    }
}

/// The name of a server and the part of the project that it is for.
type Key = (&'static str, String);

struct Running {
    kind: &'static Kind,
    /// The part of the project, and where the server works. Without parts, that can be a folder below.
    top: PathBuf,
    root: PathBuf,
    orders: mpsc::UnboundedSender<Order>,
    packages: Stamps,
    process: process::Id,
}

/// The language servers of a project, one for each kind and part of the project. Each one starts with its first connection.
#[derive(Default)]
pub struct Languages {
    running: Mutex<HashMap<Key, Running>>,
    /// Those that the user has stopped, until he starts them or a page is loaded.
    stopped: sync::Mutex<BTreeSet<Key>>,
    pub written: Written,
}

/// A language server that runs.
#[derive(Debug, PartialEq)]
pub struct RunningServer {
    pub name: &'static str,
    pub folder: String,
    /// The first process of its group, which can have others below it.
    pub process: u32,
}

impl Languages {
    /// Ends all of them, because each one stops when nobody can give it an order any more.
    pub async fn end(&self) {
        self.running.lock().await.clear();
    }

    /// Gives a server to a page. The one that had it before loses it.
    async fn join(&self, kind: &'static Kind, project: &Arc<Project>, joining: Joining, page: Page) -> Result<(), Failure> {
        let Joining { folder, is_returning, .. } = joining;
        if is_returning && self.stopped().contains(&(kind.name, folder.clone())) {
            let _ = page.end.send(Ended::Stopped);
            return Ok(());
        }
        self.send(kind, project, folder, Some(Order::Join(page))).await
    }

    fn stopped(&self) -> MutexGuard<'_, BTreeSet<Key>> {
        self.stopped.lock().expect("a panic ends sai")
    }

    /// Starts a server without a page, which then waits for one.
    pub async fn start(&self, kind: &'static Kind, project: &Arc<Project>, folder: String) -> Result<(), Failure> {
        self.send(kind, project, folder, None).await
    }

    /// Ends a server until the user starts it again.
    pub async fn stop(&self, kind: &'static Kind, folder: String) {
        let key = (kind.name, folder);
        if let Some(server) = self.running.lock().await.get(&key) {
            self.stopped().insert(key);
            // It has ended already when nobody hears this.
            let _ = server.orders.send(Order::Stop);
        }
    }

    /// Ends all servers of a kind, because another program has taken the place of theirs. Their pages start that one.
    pub async fn renew(&self, kind: &Kind) {
        self.end_where(|own, _| own.name == kind.name).await;
    }

    /// Ends the servers of a part of the project that depend on its environment. The page starts them again with the new one.
    async fn renew_part(&self, folder: &str) {
        self.end_where(|kind, part| part == folder && kind.has_environments).await;
    }

    async fn end_where(&self, is_outdated: impl Fn(&Kind, &str) -> bool) {
        for ((_, part), server) in self.running.lock().await.iter() {
            if is_outdated(server.kind, part) {
                let _ = server.orders.send(Order::End);
            }
        }
    }

    pub async fn list(&self) -> Vec<RunningServer> {
        let running = self.running.lock().await;
        let servers = running
            .iter()
            .filter_map(|((name, folder), server)| Some(RunningServer { name, folder: folder.clone(), process: server.process.get()? }));
        servers.collect()
    }

    /// Gives an order to a server, which is started for that when it does not run.
    async fn send(&self, kind: &'static Kind, project: &Arc<Project>, folder: String, mut order: Option<Order>) -> Result<(), Failure> {
        let mut running = self.running.lock().await;
        let key = (kind.name, folder);
        self.stopped().remove(&key);
        if let Some(server) = running.get(&key).filter(|server| !server.orders.is_closed()) {
            let Some(own) = order.take() else { return Ok(()) };
            match server.orders.send(own) {
                Ok(()) => return Ok(()),
                Err(unsent) => order = Some(unsent.0),
            }
        }

        let part = Path::new(project.folder().file_name().unwrap_or_default()).join(&key.1);
        let (owner, folder) = (project.clone(), key.1.clone());
        let look = move || {
            let (top, project) = (owner.resolve(&folder)?, owner.folder().to_path_buf());
            // A part was chosen because it is a top itself.
            let root = if top == project { kind.root(&project) } else { top.clone() };
            let packages = disk::packages(kind, &top, &root, &project);
            let environment = packages.environment.clone();
            Ok((Start { kind, program: kind.program(&project), part, root, environment }, packages, top))
        };
        let (start, packages, top) = tokio::select! {
            found = work::on_disk(look) => found?,
            // The drive can hang, and the end of the project needs the lock.
            () = project.closed() => return Err(Failure::new(StatusCode::GONE, "This folder was closed.")),
        };
        let root = start.root.clone();
        let (orders, waiting) = mpsc::unbounded_channel();
        if let Some(order) = order {
            let _ = orders.send(order);
        }
        let process = process::Id::default();
        tokio::spawn(process::run(start, waiting, process.clone()));
        running.insert(key, Running { kind, top, root, orders, packages: Stamps::new(packages), process });
        Ok(())
    }
}

pub async fn start(project: Arc<Project>, WantedServer { server, folder }: WantedServer) -> Result<(), Failure> {
    project.languages.start(kind_of(&server)?, &project, folder).await
}

pub async fn stop(project: Arc<Project>, WantedServer { server, folder }: WantedServer) -> Result<(), Failure> {
    project.languages.stop(kind_of(&server)?, folder).await;
    Ok(())
}

pub fn kind_of(name: &str) -> Result<&'static Kind, Failure> {
    let kind = KINDS.iter().find(|kind| kind.name == name);
    kind.ok_or_else(|| Failure::new(StatusCode::NOT_FOUND, "There is no such language server."))
}

/// Connects a tab to a language server until one of them is gone. After the answer to the login, each message is one of the protocol.
pub async fn talk(server: Arc<Server>, project: Arc<Project>, kind: &'static Kind, joining: Joining, stream: Stream) -> Result<()> {
    let (mut sink, mut source) = tab::login(&server, stream).await?.split();
    tab::send(&mut sink, ToPage::Alive.message()).await?;
    let (input, from_page) = mpsc::channel(MAX_WAITING);
    let (to_page, mut output) = mpsc::channel(MAX_WAITING);
    let (end, ended) = oneshot::channel();
    let page = Page { input: from_page, output: to_page, end };
    project.languages.join(kind, &project, joining, page).await.map_err(|failure| anyhow!(failure.error))?;

    let is_alive = AtomicBool::new(true);
    let read = async {
        while let Some(message) = source.next().await {
            match message? {
                Message::Text(text) if input.send(serde_json::from_str(&text)?).await.is_err() => break,
                Message::Pong(_) => is_alive.store(true, Ordering::Relaxed),
                Message::Close(_) => return Ok(()),
                _ => {}
            }
        }
        // The other half says why it has ended.
        std::future::pending().await
    };
    let write = async {
        let mut signs = tokio::time::interval(SIGN_OF_LIFE);
        loop {
            let message = tokio::select! {
                message = output.recv() => match message {
                    Some(message) => message,
                    None => break,
                },
                _ = signs.tick() => {
                    ensure!(is_alive.swap(false, Ordering::Relaxed), "The tab does not answer");
                    Message::Ping(Bytes::new())
                }
            };
            tab::send(&mut sink, message).await?;
        }
        let ended = json!({ "jsonrpc": "2.0", "method": "sai/ended", "params": ended.await? });
        tab::send(&mut sink, Message::text(ended.to_string())).await?;
        Ok(sink.close().await?)
    };
    tokio::select! {
        end = read => end,
        end = write => end,
        () = project.closed() => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::files::TemporaryFolder;

    #[test]
    fn the_root_is_the_highest_folder_with_a_marker() {
        let folder = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let rust = kind_of("rust-analyzer").unwrap();
        let add = |path: &str| {
            let path = folder.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        };
        let root = || rust.root(folder.path()).strip_prefix(folder.path()).unwrap().to_str().unwrap().to_string();
        assert_eq!(root(), "");
        add("code/crates/a/Cargo.toml");
        add("code/crates/b/Cargo.toml");
        assert_eq!(root(), "");
        add("code/Cargo.toml");
        assert_eq!(root(), "code");
        add("Cargo.toml");
        assert_eq!(root(), "");
    }

    #[tokio::test]
    async fn each_part_of_a_project_has_its_own_server() {
        let folder = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        fs::create_dir(folder.path().join("one")).unwrap();
        let project = Arc::new(Project::new(folder.path().into()).unwrap());
        // Any program that waits for its input can stand for a server.
        static CAT: Kind = Kind {
            name: "cat",
            languages: "",
            args: &[],
            files: &[],
            roots: &[],
            download: Download { source: Source::GitHub(""), file: "", systems: &[], program: "cat" },
            options: || Value::Null,
            settings: || Value::Null,
            packages: &[],
            has_environments: false,
        };
        let languages = &project.languages;
        let running = async |count: usize| {
            for _ in 0..500 {
                let mut list = languages.list().await;
                if list.len() == count {
                    list.sort_by(|one, other| one.folder.cmp(&other.folder));
                    return list.into_iter().map(|server| (server.folder, server.process)).collect::<Vec<_>>();
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            panic!("There are {:?} and not {count}", languages.list().await);
        };

        for part in ["", "one", "one"] {
            languages.start(&CAT, &project, part.into()).await.unwrap();
        }
        let both = running(2).await;
        assert_eq!((both[0].0.as_str(), both[1].0.as_str()), ("", "one"));
        languages.stop(&CAT, String::new()).await;
        assert_eq!(running(1).await, both[1..]);
        assert_eq!(languages.start(&CAT, &project, "../one".into()).await.unwrap_err().status, StatusCode::FORBIDDEN);
    }
}
