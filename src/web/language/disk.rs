use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::mem::take;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::web::git::{State, output_of};
use crate::web::language::Kind;
use crate::web::language::process::{Order, uri_of};
use crate::web::project::Project;
use crate::web::watch::{Stamp, stamp};

/// What has happened to a file, with the numbers of the protocol.
const CREATED: u8 = 1;
const CHANGED: u8 = 2;
const DELETED: u8 = 3;

/// Files that have changed on disk.
#[derive(Debug, Default)]
pub struct Changes {
    pub events: Vec<Value>,
    /// Those that are still there.
    pub written: Vec<PathBuf>,
}

/// The files that the page itself has changed, until the language servers hear of them. With each one is whether it is new.
#[derive(Default)]
pub struct Written {
    paths: Mutex<BTreeMap<PathBuf, bool>>,
    news: Notify,
}

impl Written {
    pub fn add(&self, path: &str, is_new: bool) {
        self.paths.lock().expect("a panic ends sai").insert(path.into(), is_new);
        self.news.notify_one();
    }
}

/// The packages of a project at two times.
pub struct Stamps {
    /// When the server has started.
    used: Vec<Stamp>,
    last: Vec<Stamp>,
}

impl Stamps {
    pub fn new(now: Vec<Stamp>) -> Self {
        Self { used: now.clone(), last: now }
    }

    /// Whether they have changed and then stayed the same for one look. An installation takes a while.
    fn have_changed(&mut self, now: Vec<Stamp>) -> bool {
        let is_done = now != self.used && now == self.last;
        self.last = now;
        is_done
    }
}

/// Those in the environment change its folder with each package that comes or goes.
pub fn packages(kind: &Kind, root: &Path, environment: Option<&Path>) -> Vec<Stamp> {
    let versions = environment.and_then(|folder| fs::read_dir(folder.join("lib")).ok()).into_iter().flatten().flatten();
    let own = kind.packages.iter().map(|path| root.join(path));
    own.chain(versions.map(|version| version.path().join("site-packages"))).map(|path| stamp(&path)).collect()
}

/// What is on disk at some time.
#[derive(Default)]
struct Known {
    commit: Option<String>,
    /// All files that differ from the commit.
    files: HashMap<PathBuf, Stamp>,
}

/// Tells the language servers what sai and other programs change on disk.
/// It has no look of its own at the repository, so without a visible page nothing runs, and the next look finds what has changed until then.
pub async fn follow(project: &Project) {
    let languages = &project.languages;
    // Unknown until the first look with a server, which has read everything else itself.
    let mut known: Option<Known> = None;
    loop {
        let is_look = tokio::select! {
            () = project.repository.looked.notified() => true,
            () = languages.written.news.notified() => false,
        };
        let mut paths = take(&mut *languages.written.paths.lock().expect("a panic ends sai"));
        let tops: Vec<_> = {
            let mut running = languages.running.lock().await;
            running.retain(|_, server| !server.orders.is_closed());
            running.iter().map(|(key, server)| (key.clone(), server.kind, server.root.clone(), server.environment.clone())).collect()
        };
        if tops.is_empty() {
            known = None;
            continue;
        }

        let folder = project.folder().to_path_buf();
        let state = if is_look { project.repository.last() } else { None };
        if let (Some(Some(old)), Some(Some(new))) = (known.as_ref().map(|known| &known.commit), state.as_ref().map(|state| &state.commit))
            && old != new
        {
            let args = ["diff", "--name-only", "--no-renames", "--relative", "-z", old, new];
            let output = output_of(folder.as_path(), args, u64::MAX).await.unwrap_or_default();
            let changed = output.split(|byte| *byte == 0).filter(|path| !path.is_empty());
            paths.extend(changed.map(|path| (OsStr::from_bytes(path).into(), false)));
        }
        let look = move || {
            let (changes, known) = compare(&folder, paths, state, known);
            let packages: Vec<_> =
                tops.into_iter().map(|(key, kind, root, environment)| (key, packages(kind, &root, environment.as_deref()))).collect();
            (changes, known, packages)
        };
        let (changes, packages);
        (changes, known, packages) = tokio::task::spawn_blocking(look).await.expect("a panic ends sai");

        let changes = Arc::new(changes);
        let mut running = languages.running.lock().await;
        for (key, packages) in packages {
            let Some(server) = running.get_mut(&key) else { continue };
            // It has ended when nobody hears this.
            if is_look && server.packages.have_changed(packages) {
                let _ = server.orders.send(Order::End);
            } else if !changes.events.is_empty() {
                let _ = server.orders.send(Order::Change(changes.clone()));
            }
        }
    }
}

/// Finds which of these files, and of those in two states of the repository, have changed on disk. Returns that and what is there now.
/// A commit changes nothing on disk, so what is as before is left out.
fn compare(folder: &Path, mut paths: BTreeMap<PathBuf, bool>, state: Option<State>, known: Option<Known>) -> (Changes, Option<Known>) {
    let (is_first, is_look) = (known.is_none(), state.is_some());
    let Known { mut commit, files: before } = known.unwrap_or_default();
    // Without a look, git still names the same files.
    let mut named: HashSet<PathBuf> = HashSet::new();
    if let Some(state) = state {
        commit = state.commit;
        for file in state.files {
            named.insert(file.path.clone());
            *paths.entry(file.path).or_default() |= file.changed == Some('U');
            paths.extend(file.old_path.map(|path| (path, false)));
        }
        for path in before.keys() {
            paths.entry(path.clone()).or_default();
        }
    }

    let mut files = if is_look { HashMap::new() } else { before.clone() };
    let mut changes = Changes::default();
    for (path, is_new) in paths {
        let place = folder.join(&path);
        let (old, found) = (before.get(&path).copied(), stamp(&place));
        if !is_look || named.contains(&path) {
            files.insert(path, found);
        }
        let Some(uri) = uri_of(&place).filter(|_| old != Some(found) && !(is_first && is_look)) else { continue };
        let kind = match found {
            None => DELETED,
            Some(_) if old == Some(None) || (is_new && old.is_none()) => CREATED,
            Some(_) => CHANGED,
        };
        changes.events.push(json!({ "uri": uri, "type": kind }));
        if kind != DELETED {
            changes.written.push(place);
        }
    }
    // Before the first look, the other files are not known.
    (changes, (!is_first || is_look).then_some(Known { commit, files }))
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
        let mut known = None;
        let mut look = |paths: &[(&str, bool)], state| {
            let paths = paths.iter().map(|(path, is_new)| (path.into(), *is_new)).collect();
            let (changes, now) = compare(folder.path(), paths, state, known.take());
            known = now;
            let name = |event: &Value| format!("{} {}", event["uri"].as_str().unwrap().rsplit('/').next().unwrap(), event["type"]);
            changes.events.iter().map(name).collect::<Vec<_>>()
        };

        write("a", "a");
        assert!(look(&[], state("# branch.oid 1|? a")).is_empty());
        assert!(look(&[], state("# branch.oid 1|? a")).is_empty());
        write("a", "a new text");
        write("b", "b");
        assert_eq!(look(&[], state("# branch.oid 1|? a|? b")), ["a 2", "b 1"]);

        // What the page has saved is told at once, and the next look has nothing new.
        write("a", "saved");
        assert_eq!(look(&[("a", false)], None), ["a 2"]);
        assert!(look(&[], state("# branch.oid 1|? a|? b")).is_empty());

        // After a commit, git names neither of them. Another branch can bring other files.
        write("c", "c");
        assert_eq!(look(&[("a", false), ("b", false), ("c", false)], state("# branch.oid 2")), ["c 2"]);
        fs::remove_file(folder.path().join("b")).unwrap();
        assert_eq!(look(&[], state("# branch.oid 2|1 .D N... 100644 100644 000000 1 1 b")), ["b 3"]);
    }
}
