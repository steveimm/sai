pub mod disk;
mod process;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, ensure};
use futures_util::{SinkExt, StreamExt};
use hyper::body::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use crate::files::follow_links;
use crate::find::walker;
use crate::web::language::disk::{Stamps, Written};
use crate::web::language::process::{Order, Page};
use crate::web::project::Project;
use crate::web::server::Server;
use crate::web::tab::{self, SEND_TIME, SIGN_OF_LIFE, Stream, ToPage};

/// How many messages can wait for the other side. After that, the one that sends them has to wait too.
const MAX_WAITING: usize = 16;
/// How deep in the project its top can be.
const MAX_ROOT_DEPTH: usize = 4;

/// A program that knows the code of a project.
pub struct Kind {
    /// Also the name of its program.
    name: &'static str,
    args: &'static [&'static str],
    /// The endings of its files, and what the protocol calls their language.
    files: &'static [(&'static str, &'static str)],
    /// Files at the top of a project.
    roots: &'static [&'static str],
    /// The command that installs it.
    install: &'static str,
    options: fn() -> Value,
    /// What the packages of a project change below its top. The server does not look at these itself.
    packages: &'static [&'static str],
}

const KINDS: [Kind; 4] = [
    Kind {
        name: "rust-analyzer",
        args: &[],
        files: &[("rs", "rust")],
        roots: &["Cargo.toml", "rust-project.json"],
        install: "rustup component add rust-analyzer",
        // In the same folder, its cargo and that of sai would wait for each other.
        options: || json!({ "cargo": { "targetDir": true } }),
        packages: &[],
    },
    Kind {
        name: "ty",
        args: &["server"],
        files: &[("py", "python"), ("pyi", "python")],
        roots: &["pyproject.toml", "ty.toml", "setup.py", "setup.cfg", "requirements.txt"],
        install: "uv tool install ty",
        // With names from all packages, something fits to each new name, and enter would take it.
        options: || json!({ "completions": { "autoImport": false } }),
        packages: &[".venv", ".venv/lib/*/site-packages", "uv.lock", "poetry.lock"],
    },
    Kind {
        name: "tsc",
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
        install: "npm install -g typescript@latest",
        // It says only later which import a name from another file needs, so the name would come without it.
        options: || json!({ "userPreferences": { "suggest": { "autoImports": false } } }),
        packages: &["node_modules", "node_modules/.package-lock.json", "package-lock.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock"],
    },
    Kind {
        name: "clangd",
        args: &[],
        files: &[("c", "c"), ("h", "cpp"), ("cc", "cpp"), ("cpp", "cpp"), ("cxx", "cpp"), ("hh", "cpp"), ("hpp", "cpp"), ("hxx", "cpp")],
        roots: &["compile_commands.json", "compile_flags.txt", ".clangd", "CMakeLists.txt"],
        install: "uv tool install clangd",
        options: || Value::Null,
        packages: &[],
    },
];

/// What the page has to know about a language server.
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LanguageServer {
    name: &'static str,
    /// The language of its files by their ending.
    files: BTreeMap<&'static str, &'static str>,
}

pub fn list() -> Vec<LanguageServer> {
    KINDS.iter().map(|kind| LanguageServer { name: kind.name, files: kind.files.iter().copied().collect() }).collect()
}

/// Why a connection to a language server ends. The page gets it as the notification `sai/ended`, before the connection is closed.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum Ended {
    /// It is not there, or it has ended at its start.
    Missing {
        install: &'static str,
        text: String,
    },
    Crashed {
        text: String,
    },
    /// Another tab has it now.
    Taken,
    /// The next connection starts a new one.
    Outdated,
}

/// What follows `/language?` in the address.
#[derive(Deserialize)]
pub struct Wanted {
    server: String,
}

impl Kind {
    pub fn wanted(query: &str) -> Option<&'static Self> {
        let Wanted { server } = serde_urlencoded::from_str(query).ok()?;
        KINDS.iter().find(|kind| kind.name == server)
    }

    /// Never one from the project, because a cloned repository can have any program.
    fn program(&self, project: &Path) -> Option<PathBuf> {
        let path = std::env::var_os("PATH")?;
        let is_outside = |folder: &PathBuf| folder.is_absolute() && !follow_links(folder).as_ref().unwrap_or(folder).starts_with(project);
        let can_run = |file: &PathBuf| file.metadata().is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0);
        std::env::split_paths(&path).filter(is_outside).map(|folder| folder.join(self.name)).find(can_run)
    }

    /// The highest folder in the project with one of the files that mark a root. When several are equally high, it is the project itself.
    fn root(&self, project: &Path) -> PathBuf {
        let found = walker(project).max_depth(Some(MAX_ROOT_DEPTH)).build().flatten();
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

struct Running {
    kind: &'static Kind,
    root: PathBuf,
    orders: mpsc::UnboundedSender<Order>,
    packages: Stamps,
}

/// The language servers of a project. Each one starts with its first connection.
#[derive(Default)]
pub struct Languages {
    running: Mutex<HashMap<&'static str, Running>>,
    pub written: Written,
}

impl Languages {
    /// Ends all of them, because each one stops when nobody can give it an order any more.
    pub async fn end(&self) {
        self.running.lock().await.clear();
    }

    /// Gives a server to a page. The one that had it before loses it.
    async fn join(&self, kind: &'static Kind, project: &Path, page: Page) {
        let mut running = self.running.lock().await;
        let mut order = Order::Join(page);
        if let Some(server) = running.get(kind.name) {
            match server.orders.send(order) {
                Ok(()) => return,
                Err(unsent) => order = unsent.0,
            }
        }

        let folder = project.to_path_buf();
        let look = move || {
            let root = kind.root(&folder);
            (kind.program(&folder), disk::packages(kind, &root), root)
        };
        let (program, packages, root) = tokio::task::spawn_blocking(look).await.expect("a panic ends sai");
        let (orders, waiting) = mpsc::unbounded_channel();
        let _ = orders.send(order);
        tokio::spawn(process::run(kind, program, root.clone(), waiting));
        running.insert(kind.name, Running { kind, root, orders, packages: Stamps::new(packages) });
    }
}

/// Connects a tab to a language server until one of them is gone. After the answer to the login, each message is one of the protocol.
pub async fn talk(server: Arc<Server>, project: Arc<Project>, kind: &'static Kind, stream: Stream) -> Result<()> {
    let (mut sink, mut source) = tab::login(&server, stream).await?.split();
    sink.send(ToPage::Alive.message()).await?;
    let (input, from_page) = mpsc::channel(MAX_WAITING);
    let (to_page, mut output) = mpsc::channel(MAX_WAITING);
    let (end, ended) = oneshot::channel();
    project.languages.join(kind, project.folder(), Page { input: from_page, output: to_page, end }).await;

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
            tokio::time::timeout(SEND_TIME, sink.send(message)).await??;
        }
        let ended = json!({ "jsonrpc": "2.0", "method": "sai/ended", "params": ended.await? });
        tokio::time::timeout(SEND_TIME, sink.send(Message::text(ended.to_string()))).await??;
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
        let rust = Kind::wanted("server=rust-analyzer").unwrap();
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
}
