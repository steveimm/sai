use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::mem::take;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::web::files::watch::{Stamp, stamp};
use crate::web::git::{State, paths_in, read_bytes};
use crate::web::journal;
use crate::web::language::process::{Order, uri_of};
use crate::web::language::{Kind, environment};
use crate::web::project::Project;
use crate::web::work;

/// What a server hears of a file, with the numbers of the protocol. Each one that is there counts as created, also when it only has another
/// text: all servers read it again then, and `ty` never finds a new module that was told as changed.
const CREATED: u8 = 1;
const DELETED: u8 = 3;

/// The files that have changed on disk, in the words of the protocol.
pub type Changes = Vec<Value>;

/// The files that the page itself has changed, until the language servers hear of them.
#[derive(Default)]
pub struct Written {
    paths: Mutex<BTreeSet<PathBuf>>,
    news: Notify,
}

impl Written {
    pub fn add(&self, path: &str) {
        self.paths.lock().unwrap().insert(path.into());
        self.news.notify_one();
    }
}

/// What a server reads only at its start.
#[derive(Clone, PartialEq)]
pub struct Packages {
    pub environment: Option<PathBuf>,
    stamps: Vec<Stamp>,
}

/// The packages for a server at two times.
pub struct Stamps {
    /// When the server has started.
    used: Packages,
    last: Packages,
}

impl Stamps {
    pub fn new(now: Packages) -> Self {
        Self { used: now.clone(), last: now }
    }

    /// Whether they have changed and then stayed the same for one look. An installation takes a while.
    fn have_changed(&mut self, now: Packages) -> bool {
        let is_done = now != self.used && now == self.last;
        self.last = now;
        is_done
    }
}

/// Those in the environment change its folder with each package that comes or goes.
pub fn packages(kind: &Kind, top: &Path, root: &Path, project: &Path) -> Packages {
    let environment = if kind.has_environments { environment::current(top, project) } else { None };
    let environment = environment.map(|environment| PathBuf::from(environment.path));
    let versions = environment.as_ref().and_then(|folder| fs::read_dir(folder.join("lib")).ok()).into_iter().flatten().flatten();
    let own = kind.packages.iter().map(|path| root.join(path));
    let stamps = own.chain(versions.map(|version| version.path().join("site-packages"))).map(|path| stamp(&path)).collect();
    Packages { environment, stamps }
}

/// What is on disk at some time.
#[derive(Default)]
struct Known {
    commit: Option<String>,
    /// All files that differ from the commit.
    files: HashMap<PathBuf, Stamp>,
    /// When the folders were created that the servers have heard of.
    folders: HashMap<PathBuf, SystemTime>,
}

/// Tells the language servers what sai and other programs change on disk.
/// It has no look of its own at the repository. So without a visible page nothing runs, and the next look finds what has changed.
pub async fn follow(project: &Project) {
    let languages = &project.languages;
    // It is kept up to date without a server too, so that the first one hears of all that changes right after its start.
    let mut known = Known::default();
    let (mut seen, mut has_looked) = (journal::Seen::default(), false);
    loop {
        let is_look = tokio::select! {
            () = project.repository.looked.notified() => true,
            () = languages.written.news.notified() => false,
        };
        let mut paths = take(&mut *languages.written.paths.lock().unwrap());
        // It comes first, because a server that starts after this has read the disk later.
        let state = if is_look { project.repository.last() } else { None };
        let tops: Vec<_> = {
            let mut running = languages.running.lock().await;
            running.retain(|_, server| !server.orders.is_closed());
            running.iter().map(|(key, server)| (key.clone(), server.kind, server.top.clone(), server.root.clone())).collect()
        };

        let folder = project.folder().to_path_buf();
        if let (Some(old), Some(new)) = (&known.commit, state.as_ref().and_then(|state| state.commit.as_ref()))
            && old != new
            && !tops.is_empty()
        {
            let args = ["diff", "--name-only", "--no-renames", "--relative", "-z", old, new];
            let output = read_bytes(folder.as_path(), args).await.unwrap_or_default();
            paths.extend(paths_in(&output).map(PathBuf::from));
        }
        if let Some(state) = &state {
            seen.look(project, state).await;
        }
        let look = move || {
            let (changes, files) = known.update(&folder, paths, state);
            let packages: HashMap<_, _> =
                tops.into_iter().map(|(key, kind, top, root)| (key, packages(kind, &top, &root, &folder))).collect();
            (changes, files, known, packages)
        };
        let (changes, files, mut packages);
        (changes, files, known, packages) = work::on_disk(look).await;
        // What was changed before the first look is no news.
        if has_looked || !is_look {
            journal::files(project.folder(), &files);
        }
        has_looked |= is_look;

        let changes = Arc::new(changes);
        // One that has started in the meantime can have read the disk before this look, so it hears of the changes too.
        for (key, server) in languages.running.lock().await.iter_mut() {
            let is_outdated = packages.remove(key).is_some_and(|now| is_look && server.packages.have_changed(now));
            let order = match is_outdated {
                true => Order::End,
                false if changes.is_empty() => continue,
                false => Order::Change(changes.clone()),
            };
            // It has ended when nobody hears this.
            let _ = server.orders.send(order);
        }
    }
}

impl Known {
    /// Finds which of these files, and of those that git names now or has named before, are not as they were. What is unknown counts too.
    /// A commit changes nothing on disk, so what is as before is left out. Returns the files alone too, with whether each one is there.
    fn update(&mut self, folder: &Path, mut paths: BTreeSet<PathBuf>, state: Option<State>) -> (Changes, Vec<(PathBuf, bool)>) {
        let is_look = state.is_some();
        // Without a look, git still names the same files.
        let mut named: HashSet<PathBuf> = HashSet::new();
        if let Some(state) = state {
            self.commit = state.commit;
            for file in state.files {
                named.insert(file.path.clone());
                paths.extend(file.old_path.into_iter().chain([file.path]));
            }
            paths.extend(self.files.keys().cloned());
        }

        let before = if is_look { take(&mut self.files) } else { self.files.clone() };
        let (mut changes, mut files, mut seen) = (Changes::new(), Vec::new(), HashSet::new());
        let mut tell = |path: &Path, kind: u8| changes.extend(uri_of(&folder.join(path)).map(|uri| json!({ "uri": uri, "type": kind })));
        for path in paths {
            let (old, found) = (before.get(&path).copied(), stamp(&folder.join(&path)));
            if old != Some(found) {
                // `ty` finds modules only in folders that it knows. Where the system has no time of creation, each one counts as new.
                // Those around a file outside of the project are not told, or a server could read the whole disk.
                let above = path.ancestors().skip(1).filter(|above| path.is_relative() && *above != Path::new(""));
                for above in above.take_while(|above| seen.insert(above.to_path_buf())) {
                    match folder.join(above).metadata().map(|found| found.created().ok()) {
                        Ok(created) if created.is_none_or(|time| self.folders.insert(above.into(), time) != Some(time)) => {
                            tell(above, CREATED);
                        }
                        Ok(_) => {}
                        Err(_) => drop(self.folders.remove(above)),
                    }
                }
                tell(&path, if found.is_some() { CREATED } else { DELETED });
                files.push((path.clone(), found.is_some()));
            }
            if !is_look || named.contains(&path) {
                self.files.insert(path, found);
            }
        }
        (changes, files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::TemporaryFolder;

    #[test]
    fn only_what_has_changed_on_disk_is_told() {
        let folder = TemporaryFolder::new(&std::env::temp_dir()).unwrap();
        let write = |name: &str, text: &str| fs::write(folder.path().join(name), text).unwrap();
        let state = |status: &str| Some(State::new(status.replace('|', "\0").as_bytes(), b""));
        let mut known = Known::default();
        let mut look = |paths: &[&str], state| {
            let (changes, _) = known.update(folder.path(), paths.iter().map(PathBuf::from).collect(), state);
            let name = |event: &Value| format!("{} {}", event["uri"].as_str().unwrap().rsplit('/').next().unwrap(), event["type"]);
            changes.iter().map(name).collect::<Vec<_>>()
        };

        // The first server can have started before the first look.
        write("a", "a");
        assert_eq!(look(&[], state("# branch.oid 1|? a")), ["a 1"]);
        assert!(look(&[], state("# branch.oid 1|? a")).is_empty());
        write("a", "a new text");
        write("b", "b");
        assert_eq!(look(&[], state("# branch.oid 1|? a|? b")), ["a 1", "b 1"]);

        // What the page has saved is told at once, and the next look has nothing new.
        write("a", "saved");
        assert_eq!(look(&["a"], None), ["a 1"]);
        assert!(look(&[], state("# branch.oid 1|? a|? b")).is_empty());

        // After a commit, git names neither of them. Another branch can bring other files.
        write("c", "c");
        assert_eq!(look(&["a", "b", "c"], state("# branch.oid 2")), ["c 1"]);
        fs::remove_file(folder.path().join("b")).unwrap();
        assert_eq!(look(&[], state("# branch.oid 2|1 .D N... 100644 100644 000000 1 1 b")), ["b 3"]);

        let outside = TemporaryFolder::new(&std::env::temp_dir()).unwrap();
        fs::write(outside.path().join("lib"), "").unwrap();
        assert_eq!(look(&[outside.path().join("lib").to_str().unwrap()], None), ["lib 1"]);

        // A new folder is told with its first file, and again when it is another one or was gone.
        let make = |path: &str| fs::create_dir_all(folder.path().join(path)).unwrap();
        make("new/deep");
        write("new/deep/d", "d");
        write("new/e", "e");
        assert_eq!(look(&[], state("# branch.oid 2|? new/deep/d|? new/e")), ["deep 1", "new 1", "d 1", "e 1"]);
        write("new/deep/d", "changed");
        assert_eq!(look(&[], state("# branch.oid 2|? new/deep/d|? new/e")), ["d 1"]);
        fs::remove_dir_all(folder.path().join("new/deep")).unwrap();
        make("new/deep");
        write("new/deep/d", "again again");
        assert_eq!(look(&[], state("# branch.oid 2|? new/deep/d|? new/e")), ["deep 1", "d 1"]);
        fs::rename(folder.path().join("new"), folder.path().join("old")).unwrap();
        assert_eq!(look(&[], state("# branch.oid 2")), ["d 3", "e 3"]);
        fs::rename(folder.path().join("old"), folder.path().join("new")).unwrap();
        assert_eq!(look(&[], state("# branch.oid 2|? new/e")), ["new 1", "e 1"]);
    }
}
