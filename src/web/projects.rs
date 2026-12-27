use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Result, ensure};
use futures_util::future::join_all;
use hyper::StatusCode;
use serde::{Deserialize, Serialize};
use tokio_util::task::TaskTracker;

use crate::session;
use crate::start;
use crate::text::{display_path, expand_home};
use crate::web::api::{Failure, Nothing};
use crate::web::git;
use crate::web::journal;
use crate::web::language::{self, Kind, LanguageServer};
use crate::web::project::Project;

/// The most folders that a list has.
const MAX_LISTED: usize = 100;

/// How long the end of an installation waits for the servers of all projects.
const RENEW_TIME: Duration = Duration::from_secs(5);

/// All projects that are open. A request names its own one by the ID in its address, and there is no other way to one.
pub struct Projects {
    /// The folder in which the server was started, for a page whose address names none.
    first: PathBuf,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    open: Vec<Arc<Project>>,
    /// The IDs of those that the user has closed, with what may still run in their terminals.
    closed: BTreeMap<String, TaskTracker>,
    /// The server ends, so nothing new may start.
    is_ending: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Open {
    folder: Option<String>,
    /// Whether the user has chosen this folder. Otherwise only the address of the page names it, to which any other page can lead.
    is_wanted: bool,
}

/// What the page has to know before it can show anything.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Welcome {
    id: String,
    folder: String,
    /// The folder with `~` for that of the user.
    name: String,
    /// A page of another version loads itself again.
    version: &'static str,
    /// Those that sai knows, also when they are not installed.
    language_servers: Vec<LanguageServer>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Typed {
    text: String,
}

/// A folder that the user can open.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Folder {
    folder: String,
    name: String,
    /// Null when it is not open.
    id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Close {
    id: String,
    /// Whether to close it also when programs run in its terminals.
    is_sure: bool,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ClosedFolder {
    /// The programs in its terminals for which it was not closed.
    running: Vec<String>,
}

impl Projects {
    pub fn new(folder: &Path) -> Result<Self> {
        let projects = Self { first: start::find_folder(folder)?, state: Mutex::default() };
        projects.add(projects.first.clone())?;
        Ok(projects)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("a panic ends sai")
    }

    /// The project that is open with an ID.
    pub fn find(&self, id: &str) -> Result<Arc<Project>, Failure> {
        let state = self.state();
        state.open.iter().find(|project| project.id() == id).cloned().ok_or_else(|| {
            if state.closed.contains_key(id) {
                Failure::new(StatusCode::GONE, "This folder was closed.")
            } else {
                // The page belongs to another server, which had this address before.
                Failure::new(StatusCode::MISDIRECTED_REQUEST, "This folder is not open here.")
            }
        })
    }

    /// Opens a folder, which has to be a real path. One that is open already stays as it is.
    fn add(&self, folder: PathBuf) -> Result<Arc<Project>> {
        // Before the lock, which every request needs, because the drive of the folder can hang.
        let project = Arc::new(Project::new(folder)?);
        let mut state = self.state();
        if let Some(open) = state.open.iter().find(|open| open.folder() == project.folder()) {
            return Ok(open.clone());
        }
        ensure!(!state.is_ending, "sai serve is ending");
        tokio::spawn(project.clone().run());
        journal::tell(project.folder(), format!("folder opened: {}", display_path(project.folder())));
        state.open.push(project.clone());
        Ok(project)
    }

    /// Ends the servers of a kind in all projects, because another program has taken the place of theirs.
    pub async fn renew(&self, kind: &'static Kind) {
        let open = self.state().open.clone();
        let renew = |project: Arc<Project>| tokio::spawn(async move { project.languages.renew(kind).await });
        // One whose drive hangs does it later.
        let _ = tokio::time::timeout(RENEW_TIME, join_all(open.into_iter().map(renew))).await;
    }

    /// Ends what runs in the terminals of all projects and what git does for them, and waits until nothing of it is left.
    pub async fn end(&self) {
        let running: Vec<TaskTracker> = {
            let mut state = self.state();
            state.is_ending = true;
            state.open.iter().for_each(|project| project.close_terminals());
            state.open.iter().map(|project| project.running.clone()).chain(state.closed.values().cloned()).collect()
        };
        let programs = join_all(running.iter().map(|running| {
            running.close();
            running.wait()
        }));
        tokio::join!(programs, git::end());
    }

    fn is_known(&self, folder: &Path) -> bool {
        let is_open = self.first == folder || self.state().open.iter().any(|project| project.folder() == folder);
        // sai has started there before, also with the servers and settings of this folder.
        is_open || !session::list(Some(folder)).is_empty()
    }

    fn folders(&self) -> Vec<Folder> {
        let open: Vec<_> =
            self.state().open.iter().map(|project| (project.folder().to_path_buf(), Some(project.id().to_string()))).collect();
        let mut seen = BTreeSet::new();
        let recent = session::list(None).into_iter().map(|session| (session.cwd, None));
        let all = open.into_iter().chain(recent).filter(|(folder, id)| seen.insert(folder.clone()) && (id.is_some() || folder.is_dir()));
        all.filter_map(|(folder, id)| Folder::new(&folder, id)).collect()
    }
}

impl Folder {
    fn new(folder: &Path, id: Option<String>) -> Option<Self> {
        Some(Self { folder: folder.to_str()?.into(), name: display_path(folder), id })
    }
}

pub fn open(projects: &Projects, Open { folder, is_wanted }: Open) -> Result<Welcome, Failure> {
    let failure = |status: StatusCode| move |error: anyhow::Error| Failure::new(status, format!("{error:#}."));
    let folder = folder.map_or_else(|| projects.first.clone(), PathBuf::from);
    let folder = start::find_folder(&folder).map_err(failure(StatusCode::NOT_FOUND))?;
    if !is_wanted && !projects.is_known(&folder) {
        // A status of its own, because the page asks the user then.
        return Err(Failure::new(StatusCode::PRECONDITION_REQUIRED, display_path(&folder)));
    }
    let project = projects.add(folder).map_err(failure(StatusCode::UNPROCESSABLE_ENTITY))?;
    Ok(welcome(&project))
}

pub fn welcome(project: &Project) -> Welcome {
    Welcome {
        id: project.id().into(),
        folder: project.folder().display().to_string(),
        name: display_path(project.folder()),
        version: env!("CARGO_PKG_VERSION"),
        language_servers: language::list(),
    }
}

/// Closes a project, as the window of a terminal is closed. Its tabs hear of it.
pub async fn close(projects: Arc<Projects>, Close { id, is_sure }: Close) -> Result<ClosedFolder, Failure> {
    let project = projects.find(&id)?;
    let running = if is_sure { Vec::new() } else { project.terminals.programs().await };
    if !running.is_empty() {
        return Ok(ClosedFolder { running });
    }
    let mut state = projects.state();
    state.open.retain(|open| open.id() != id);
    state.closed.insert(id, project.running.clone());
    project.close();
    journal::tell(project.folder(), "folder closed");
    Ok(ClosedFolder { running })
}

/// The folders that fit to what was typed: after a path the ones that go on like it, then the open ones and those with a session of sai.
pub fn list(projects: &Projects, Typed { text }: Typed) -> Result<Vec<Folder>, Failure> {
    let (text, folders) = (text.trim(), projects.folders());
    let is_path = text.starts_with('/') || text.starts_with('~');
    let below = if is_path { below(&expand_home(text)) } else { Vec::new() };
    // The path can lead through a link, and an open folder is known by its real one.
    let id_of = |folder: &Path| {
        let real = folder.canonicalize().ok()?;
        folders.iter().find(|open| Path::new(&open.folder) == real).and_then(|open| open.id.clone())
    };
    let mut found: Vec<Folder> = below.iter().filter_map(|folder| Folder::new(folder, id_of(folder))).collect();

    let wanted = text.to_lowercase();
    let fits = |folder: &Folder| folder.name.to_lowercase().contains(&wanted) || folder.folder.to_lowercase().contains(&wanted);
    let others: Vec<Folder> = folders.iter().filter(|folder| fits(folder) && !found.contains(folder)).cloned().collect();
    found.extend(others);
    found.truncate(MAX_LISTED);
    Ok(found)
}

/// The folder at a path, and those whose paths go on like it.
fn below(path: &Path) -> Vec<PathBuf> {
    let is_open = path.to_string_lossy().ends_with('/');
    let whole: PathBuf = path.components().collect();
    let (parent, start) = match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if !is_open => (parent, name.to_string_lossy().to_lowercase()),
        _ => (&*whole, String::new()),
    };
    let entries = fs::read_dir(parent).into_iter().flatten().flatten();
    let fits = |name: &str| name.to_lowercase().starts_with(&start) && (!name.starts_with('.') || start.starts_with('.'));
    let mut found: Vec<PathBuf> = entries.filter(|entry| entry.file_name().to_str().is_some_and(fits)).map(|entry| entry.path()).collect();
    found.retain(|folder| folder.is_dir() && *folder != whole);
    found.sort();
    if whole.is_dir() {
        found.insert(0, whole);
    }
    found
}

/// The project of a page that connects again.
pub fn again(project: &Project, _: Nothing) -> Result<Welcome, Failure> {
    Ok(welcome(project))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::TemporaryFolder;

    #[test]
    fn a_typed_path_lists_itself_and_the_folders_that_go_on_like_it() {
        let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        for folder in ["work", "Workshop/a", "other", ".hidden"] {
            fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        fs::write(root.path().join("works.txt"), "").unwrap();
        let found = |text: &str| {
            let found = below(Path::new(&format!("{}{text}", root.path().display())));
            found.iter().map(|path| path.strip_prefix(root.path()).unwrap().to_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        assert_eq!(found("/wor"), ["Workshop", "work"]);
        assert_eq!(found("/work"), ["work", "Workshop"]);
        assert_eq!(found("/"), ["", "Workshop", "other", "work"]);
        assert_eq!(found("/.h"), [".hidden"]);
        assert_eq!(found("/Workshop/"), ["Workshop", "Workshop/a"]);
        assert_eq!(found("/gone/"), [""; 0]);
    }
}
