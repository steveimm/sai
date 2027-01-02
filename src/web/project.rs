use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use anyhow::Result;
use hyper::StatusCode;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::files::follow_links;
use crate::find::FileIndex;
use crate::start;
use crate::text::new_id;
use crate::web::api::Failure;
use crate::web::files::download::Downloads;
use crate::web::git::Repository;
use crate::web::language::{Languages, disk};
use crate::web::terminal::Terminals;

/// The folders in which a request changes files, and the files outside of a project that one changes.
static HELD: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static FREED: Condvar = Condvar::new();

pub struct FilesLock(PathBuf);

impl FilesLock {
    fn new(place: PathBuf) -> Self {
        let is_held = |held: &mut Vec<PathBuf>| held.iter().any(|one| one.starts_with(&place) || place.starts_with(one));
        FREED.wait_while(HELD.lock().unwrap(), is_held).unwrap().push(place.clone());
        Self(place)
    }
}

impl Drop for FilesLock {
    fn drop(&mut self) {
        HELD.lock().unwrap().retain(|place| *place != self.0);
        FREED.notify_all();
    }
}

/// A folder that is open, with all that belongs to it. All paths of its pages are relative to it, apart from those of files outside.
pub struct Project {
    /// Another one each time the folder is opened. So a request of a page that belongs to a closed project reaches no other one.
    id: String,
    folder: PathBuf,
    pub terminals: Terminals,
    /// What runs in the terminals. It can go on for a moment after the project was closed.
    pub running: TaskTracker,
    pub repository: Repository,
    closed: CancellationToken,
    pub names: Mutex<FileIndex>,
    pub languages: Languages,
    pub downloads: Downloads,
}

impl Project {
    pub fn new(folder: PathBuf) -> Result<Self> {
        let folder = start::find_folder(&folder)?;
        let names = Mutex::new(FileIndex::new(folder.clone()));
        let running = TaskTracker::new();
        let (repository, languages, closed) = (Repository::default(), Languages::default(), CancellationToken::new());
        let downloads = Downloads::default();
        Ok(Self {
            id: new_id(),
            folder,
            terminals: Terminals::new(running.clone()),
            running,
            repository,
            closed,
            names,
            languages,
            downloads,
        })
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
        self.terminals.close_all();
        self.closed.cancel();
    }

    /// Waits until the project is closed.
    pub async fn closed(&self) {
        self.closed.cancelled().await;
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Held by a request that changes files, so that no other one gets between its look at a file and its change.
    /// It counts for projects inside of this one too, and not for others, because the drive can hang.
    pub fn lock_files(&self) -> FilesLock {
        FilesLock::new(self.folder.clone())
    }

    /// The same for a change of the file at a place from `reach`. Outside of the project, it counts for this file alone.
    pub fn lock_file(&self, place: &Path) -> FilesLock {
        if place.starts_with(&self.folder) { self.lock_files() } else { FilesLock::new(place.into()) }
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

    /// The same for a path that can also be a whole one, for a file that the user has opened from anywhere on the disk.
    pub fn reach(&self, path: &str) -> Result<PathBuf, Failure> {
        let place = Path::new(path);
        if place.is_absolute() { Ok(follow_links(place).unwrap_or_else(|| place.into())) } else { self.resolve(path) }
    }

    /// How the page names the file at a place, which can be gone: relative to the project, also when a link from outside leads into it,
    /// or else by its real path. So one outside has only one name. A link in the project keeps its own, which `resolve` refuses if it leads out.
    pub fn path_of(&self, place: &Path) -> Option<String> {
        let folder = place.parent().and_then(|folder| folder.canonicalize().ok());
        let in_folder = folder.zip(place.file_name()).map_or_else(|| place.to_path_buf(), |(folder, name)| folder.join(name));
        let real = place.canonicalize().unwrap_or_else(|_| in_folder.clone());
        let has_dots = place.components().any(|part| part == Component::ParentDir);
        let own = if has_dots { &in_folder } else { place }.strip_prefix(&self.folder);
        own.or_else(|_| real.strip_prefix(&self.folder)).unwrap_or(&real).to_str().map(String::from)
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
    use crate::web::files::{self, Opening};

    #[test]
    fn a_change_of_files_holds_up_only_folders_with_the_same_files() {
        let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        fs::create_dir_all(root.path().join("work/inner")).unwrap();
        fs::create_dir_all(root.path().join("work-old")).unwrap();
        let [work, inner, other] = ["work", "work/inner", "work-old"].map(|folder| Project::new(root.path().join(folder)).unwrap());

        let held = work.lock_files();
        drop(other.lock_files());
        let (sender, got) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let _lock = inner.lock_files();
                sender.send(()).unwrap();
            });
            assert!(got.recv_timeout(std::time::Duration::from_millis(50)).is_err());
            drop(held);
            got.recv().unwrap();
        });
    }

    #[test]
    fn each_file_has_one_name_in_the_page() {
        let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let at = |path: &str| root.path().join(path);
        fs::create_dir_all(at("work/src")).unwrap();
        for path in ["work/src/a", "secret"] {
            fs::write(at(path), "").unwrap();
        }
        for (target, link) in [("src", "work/code"), ("../secret", "work/out"), ("work", "way"), ("secret", "other"), (".", "around")] {
            symlink(target, at(link)).unwrap();
        }
        let project = Project::new(at("work")).unwrap();
        let name = |path: &str| project.path_of(&at(path));
        let own = [("work/src/a", "src/a"), ("work/code/a", "code/a"), ("way/src/a", "src/a"), ("work/../way/src/a", "src/a")];
        for (path, expected) in own.into_iter().chain([("way/src/gone", "src/gone")]) {
            assert_eq!(name(path).as_deref(), Some(expected), "{path}");
        }
        for path in ["secret", "other", "work/../secret", "work/../other", "around/secret", "around/other"] {
            assert_eq!(name(path).as_deref(), at("secret").to_str(), "{path}");
        }
        assert_eq!(name("around/gone").as_deref(), at("gone").to_str());
        // Under its own name, it is refused.
        for path in ["work/out", "work/../work/out"] {
            assert_eq!(name(path).as_deref(), Some("out"), "{path}");
        }
        assert!(project.reach("out").is_err());
    }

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

    #[test]
    fn a_long_chain_of_links_does_not_lead_out_of_the_project() {
        let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let work = root.path().join("work");
        fs::create_dir_all(&work).unwrap();
        fs::write(root.path().join("secret"), "secret").unwrap();
        for number in 1..=40 {
            symlink(format!("l{}", number + 1), work.join(format!("l{number}"))).unwrap();
        }
        symlink("../secret", work.join("l41")).unwrap();
        let project = Project::new(work).unwrap();
        let opened = files::open(&project, Opening { path: "l1".into(), known: String::new(), is_wanted: false });
        assert!(opened.is_err());
    }
}
