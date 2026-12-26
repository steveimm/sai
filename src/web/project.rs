use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::Result;
use hyper::StatusCode;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::files::follow_links;
use crate::find::FileIndex;
use crate::start;
use crate::text::new_id;
use crate::web::api::Failure;
use crate::web::git::Repository;
use crate::web::language::{Languages, disk};
use crate::web::pane::Pane;
use crate::web::terminals::Terminals;

/// A folder that is open, with all that belongs to it. All paths of its pages are relative to it.
pub struct Project {
    /// Another one each time the folder is opened. So a request of a page that belongs to a closed project reaches no other one.
    id: String,
    folder: PathBuf,
    /// sai itself.
    pub pane: Arc<Pane>,
    pub terminals: Terminals,
    /// What runs in the pane and in the terminals. It can go on for a moment after the project was closed.
    pub running: TaskTracker,
    pub repository: Repository,
    closed: CancellationToken,
    pub names: Mutex<FileIndex>,
    pub languages: Languages,
}

impl Project {
    pub fn new(folder: PathBuf) -> Result<Self> {
        let folder = start::find_folder(&folder)?;
        let names = Mutex::new(FileIndex::new(folder.clone()));
        let running = TaskTracker::new();
        let pane = Arc::new(Pane::sai(&folder, running.clone())?);
        let (repository, languages, closed) = (Repository::default(), Languages::default(), CancellationToken::new());
        Ok(Self { id: new_id(), folder, pane, terminals: Terminals::new(running.clone()), running, repository, closed, names, languages })
    }

    /// Runs what goes on without a request, until the project is closed.
    pub async fn run(self: Arc<Self>) {
        tokio::select! {
            () = self.repository.watch(&self.folder) => {}
            () = disk::follow(&self) => {}
            () = self.closed() => {}
        }
        self.languages.end().await;
    }

    pub fn close(&self) {
        self.close_terminals();
        self.closed.cancel();
    }

    /// Ends sai and all other terminals for good. The pages do not hear that the folder was closed.
    pub fn close_terminals(&self) {
        self.pane.close();
        self.terminals.close_all();
    }

    /// Waits until the project is closed.
    pub async fn closed(&self) {
        self.closed.cancelled().await;
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Held by a request that changes files, so that no other one gets between its look at a file and its change.
    /// It is the same one for all projects, because the folder of one can be inside of that of another.
    pub fn lock_files(&self) -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().expect("a panic ends sai")
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Where a path of the page leads, also when nothing is there yet. Links must not lead out of the project.
    pub fn resolve(&self, path: impl AsRef<Path>) -> Result<PathBuf, Failure> {
        let path = path.as_ref();
        let outside = || Failure::new(StatusCode::FORBIDDEN, format!("{} is outside of this project.", path.display()));
        if !path.components().all(|part| matches!(part, Component::Normal(_))) {
            return Err(outside());
        }
        let place = self.folder.join(path);
        let real = follow_links(&place).unwrap_or(place);
        if real.starts_with(&self.folder) { Ok(real) } else { Err(outside()) }
    }

    /// The place of a path itself, also when it is a link, which `resolve` would follow. The project itself has none.
    pub fn place(&self, path: impl AsRef<Path>) -> Result<PathBuf, Failure> {
        let path = path.as_ref();
        match (path.parent(), path.file_name()) {
            (Some(folder), Some(name)) => Ok(self.resolve(folder)?.join(name)),
            _ => Err(Failure::new(StatusCode::BAD_REQUEST, "This is not the name of a file or a folder.")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::files::TemporaryFolder;

    #[test]
    fn no_path_leads_out_of_the_project() {
        let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        // The name of the second folder starts with that of the first one.
        for folder in ["work/src", "work-old"] {
            fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        symlink("../work-old", root.path().join("work/old")).unwrap();
        symlink("../work-old/new", root.path().join("work/new")).unwrap();
        symlink("src", root.path().join("work/code")).unwrap();
        let project = Project::new(root.path().join("work")).unwrap();

        let work = |path: &str| root.path().join("work").join(path);
        for (path, real) in [("", ""), ("src/main.rs", "src/main.rs"), ("code/main.rs", "src/main.rs")] {
            assert_eq!(project.resolve(path).unwrap(), work(real).components().collect::<PathBuf>());
        }
        for path in ["..", "../work-old", "src/../../work-old", "/etc/passwd", "old", "old/a", "new"] {
            assert_eq!(project.resolve(path).unwrap_err().status, StatusCode::FORBIDDEN, "{path}");
        }
    }
}
