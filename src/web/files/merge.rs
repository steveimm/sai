//! Brings files and folders to another place, for an upload and a move. A folder that is there already gets what is in the new one,
//! and a file that is there already goes to the trash, once the user has allowed it.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::Duration;

use hyper::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use crate::text::{head_str, new_id};
use crate::web::api::Failure;
use crate::web::files::{Rename, already_there, at, failed};
use crate::web::git::trash;
use crate::web::project::Project;
use crate::web::work;

/// How many reasons the user gets. The others are like them.
const MAX_PROBLEMS: usize = 5;
/// How the name starts that a new file has for the moment in which the old one goes to the trash.
const ARRIVING: &str = ".sai-move-";
/// How many bytes of its own name follow. Most drives allow 255 for the whole.
const MAX_NAME: usize = 230;
/// How long the end of the server waits for the file that is being replaced. Its drive can hang.
const END_TIME: Duration = Duration::from_secs(1);

/// Whether the server has ended. Each file that is being replaced holds it.
static HAS_ENDED: RwLock<bool> = RwLock::new(false);

/// Lets the files that are being replaced get to their place, and no others begin.
pub async fn end() {
    let _ = timeout(END_TIME, work::on_disk(|| *HAS_ENDED.write().unwrap() = true)).await;
}

/// Files and folders that the page moves into a folder.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Move {
    pub from: Vec<String>,
    /// The folder.
    pub to: String,
    /// The files that the user wants to replace.
    pub replaced: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Moved {
    /// What the user has not allowed to be replaced. When there is any, nothing was moved.
    pub asks: Vec<String>,
    /// A folder that was merged has each of its files and folders here.
    pub moved: Vec<Rename>,
    /// Why some of them were not moved.
    pub problem: Option<String>,
}

/// One file or folder that goes to its new place as a whole.
struct Step {
    new: PathBuf,
    place: PathBuf,
    names: Rename,
    is_replacing: bool,
}

impl Step {
    /// The new file is in the folder of the old one before that goes to the trash. So nothing is left that can fail then,
    /// and after a crash, at most this one file is between its two places.
    fn replace(&self, project: &Project) -> Result<(), String> {
        let Rename { from, to } = &self.names;
        let has_ended = HAS_ENDED.read().unwrap();
        if *has_ended {
            return Err(format!("{to} was not replaced, because sai serve has ended."));
        }
        let beside = beside(&self.place);
        fs::rename(&self.new, &beside).map_err(|error| format!("{to} was not replaced, because {from} cannot be moved: {error}"))?;
        let back = |problem: String| match fs::rename(&beside, &self.new) {
            Ok(()) => problem,
            Err(_) => format!("{problem} The new one is now {}.", beside.display()),
        };

        let left = trash::send(project.folder(), vec![self.place.clone()]).pop();
        // One that is gone by itself is in nobody's way.
        if let Some((_, reason)) = left.filter(|_| self.place.symlink_metadata().is_ok()) {
            return Err(back(format!("{to} was not replaced, because it cannot go to the trash: {reason}.")));
        }
        fs::rename(&beside, &self.place)
            .map_err(|error| back(format!("{to} is in the trash, and the new one cannot take its place: {error}.")))
    }
}

/// Another name in the same folder, which still says what the file is when a crash leaves it there.
fn beside(place: &Path) -> PathBuf {
    let name = place.file_name().unwrap_or_default().to_string_lossy();
    place.with_file_name(format!("{ARRIVING}{}-{}", new_id(), head_str(&name, MAX_NAME)))
}

/// What a merge will do. It is made first, so that nothing has changed when the user has to be asked.
#[derive(Default)]
pub struct Plan {
    steps: Vec<Step>,
    /// Folders that were merged into others, each one before those in it.
    merged: Vec<PathBuf>,
    /// The places that cannot be merged, and why.
    pub problems: Vec<String>,
}

impl Plan {
    /// Adds a file or a folder and the place where it goes. The names are those of the page. A link counts as a file and is never followed.
    pub fn add(&mut self, new: &Path, place: &Path, from: &str, to: &str) {
        let Ok(there) = new.symlink_metadata() else {
            // The agent can delete it at any time, and nothing may go to the trash for a file that is gone.
            return self.problems.push(format!("{to} was not written, because the new one was moved or deleted in the meantime."));
        };
        let old = place.symlink_metadata().ok();
        if let Some(old) = old.as_ref().filter(|old| old.is_dir()) {
            if !there.is_dir() {
                return self.problems.push(format!("{to} is a folder, and a file cannot replace it."));
            }
            if (old.dev(), old.ino()) == (there.dev(), there.ino()) {
                return self.problems.push(same(from, to));
            }
            self.merged.push(new.into());
            match fs::read_dir(new).and_then(Iterator::collect::<std::io::Result<Vec<_>>>) {
                Ok(entries) => entries.iter().for_each(|entry| {
                    let name = entry.file_name();
                    let shown = name.to_string_lossy();
                    self.add(&entry.path(), &place.join(&name), &at(from, &shown), &at(to, &shown));
                }),
                Err(error) => self.problems.push(format!("Cannot read {from}: {error}")),
            }
            return;
        }
        if let Some(old) = &old {
            // Another name of the same file would take it away.
            if (old.dev(), old.ino()) == (there.dev(), there.ino()) {
                return self.problems.push(same(from, to));
            }
        }
        // The old file would be in the trash before the move has failed.
        if place.parent().and_then(|folder| folder.metadata().ok()).is_some_and(|folder| folder.dev() != there.dev()) {
            return self.problems.push(format!("{to} is on another drive, and files cannot be moved there."));
        }
        let names = Rename { from: from.into(), to: to.into() };
        self.steps.push(Step { new: new.into(), place: place.into(), names, is_replacing: old.is_some() });
    }

    /// Gives each file the permissions of the one that it replaces. An upload needs that, because the browser does not know them.
    pub fn keep_modes(&self) {
        for Step { new, place, .. } in self.steps.iter().filter(|step| step.is_replacing) {
            let Ok(old) = place.symlink_metadata() else { continue };
            if old.is_file() && new.is_file() {
                let _ = fs::set_permissions(new, fs::Permissions::from_mode(old.mode() & 0o777));
            }
        }
    }

    /// The files that are there already and would go to the trash.
    pub fn replaced(&self) -> impl Iterator<Item = &str> {
        self.steps.iter().filter(|step| step.is_replacing).map(|step| &*step.names.to)
    }

    /// Does all that it can, and returns what it has moved and why the rest stays. Only what is in `allowed` is replaced.
    pub fn run(mut self, project: &Project, allowed: &HashSet<String>) -> (Vec<Rename>, Option<String>) {
        let mut problems = std::mem::take(&mut self.problems);
        let mut moved = Vec::new();
        for step in self.steps {
            let to = &step.names.to;
            let result = match step.is_replacing {
                true if !allowed.contains(to) => Err(already_there(to).error),
                true => step.replace(project),
                false => fs::rename(&step.new, &step.place).map_err(|error| failed("write", to, &error).error),
            };
            match result {
                Ok(()) => {
                    project.languages.written.add(to);
                    moved.push(step.names);
                }
                Err(problem) => problems.push(problem),
            }
        }
        // One with something left in it stays.
        for folder in self.merged.iter().rev() {
            let _ = fs::remove_dir(folder);
        }
        (moved, told(problems))
    }
}

fn same(from: &str, to: &str) -> String {
    format!("{from} and {to} are the same.")
}

/// The first problems as one text.
fn told(mut problems: Vec<String>) -> Option<String> {
    let more = problems.len().saturating_sub(MAX_PROBLEMS);
    problems.truncate(MAX_PROBLEMS);
    if more > 0 {
        problems.push(format!("{more} more stay as they are for such a reason."));
    }
    (!problems.is_empty()).then(|| problems.join("\n"))
}

/// Moves files and folders into a folder. It does nothing before the user has allowed all that it replaces.
pub fn move_all(project: &Project, Move { from, to, replaced }: Move) -> Result<Moved, Failure> {
    let refuse = |error: String| Err(Failure::new(StatusCode::BAD_REQUEST, error));
    let _lock = project.lock_files();
    let folder = project.resolve(&to)?;
    if !folder.is_dir() {
        return refuse(format!("{to} is not a folder."));
    }
    let (mut plan, mut names) = (Plan::default(), HashSet::new());
    for path in &from {
        let old = project.place(path)?;
        old.symlink_metadata().map_err(|error| failed("move", path, &error))?;
        let name = old.file_name().unwrap_or_default().to_string_lossy();
        // The second one would replace the first one.
        if !names.insert(name.to_string()) {
            return refuse(format!("Two of these have the name {name}."));
        }
        let (new, to) = (folder.join(&*name), at(&to, &name));
        if new.starts_with(&old) {
            return refuse(if new == old { same(path, &to) } else { format!("{path} cannot go into itself.") });
        }
        if old.starts_with(&new) {
            return refuse(format!("{path} cannot go there, because it is in the folder {to}."));
        }
        plan.add(&old, &new, path, &to);
    }
    if !plan.problems.is_empty() {
        return refuse(told(plan.problems).unwrap_or_default());
    }

    let allowed: HashSet<String> = replaced.into_iter().collect();
    let asks: Vec<String> = plan.replaced().filter(|path| !allowed.contains(*path)).map(String::from).collect();
    if !asks.is_empty() {
        return Ok(Moved { asks, ..Moved::default() });
    }
    let (moved, problem) = plan.run(project, &allowed);
    moved.iter().for_each(|names| project.languages.written.add(&names.from));
    Ok(Moved { asks: Vec::new(), moved, problem })
}

#[cfg(test)]
pub mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::web::files::tests::project;

    /// All files and links below a folder with their text, or where they lead. An empty folder has a slash.
    pub fn tree(folder: &Path) -> Vec<String> {
        let mut found = Vec::new();
        for entry in fs::read_dir(folder).unwrap().flatten() {
            let (name, kind) = (entry.file_name().into_string().unwrap(), entry.file_type().unwrap());
            if kind.is_symlink() {
                found.push(format!("{name} -> {}", fs::read_link(entry.path()).unwrap().display()));
            } else if kind.is_dir() {
                let inner = tree(&entry.path());
                found.extend(if inner.is_empty() { vec![format!("{name}/")] } else { vec![] });
                found.extend(inner.iter().map(|path| format!("{name}/{path}")));
            } else {
                found.push(format!("{name}: {}", fs::read_to_string(entry.path()).unwrap()));
            }
        }
        found.sort();
        found
    }

    fn send(project: &Project, from: &[&str], to: &str, replaced: &[&str]) -> Result<Moved, String> {
        let list = |paths: &[&str]| paths.iter().map(|path| path.to_string()).collect();
        move_all(project, Move { from: list(from), to: to.into(), replaced: list(replaced) }).map_err(|failure| failure.error)
    }

    #[test]
    fn files_and_folders_go_into_a_folder() {
        let (_root, project) = project(&[("a", "a"), ("src/b", "b"), ("src/deep/c", "c"), ("lib/d", "d")]);
        symlink("../src/b", project.folder().join("lib/link")).unwrap();
        let moved = send(&project, &["a", "src", "lib/link"], "lib", &[]).unwrap_err();
        assert_eq!(moved, "lib/link and lib/link are the same.");
        let moved = send(&project, &["a", "src"], "lib", &[]).unwrap();
        let names: Vec<_> = moved.moved.iter().map(|names| (&*names.from, &*names.to)).collect();
        assert_eq!((names, moved.asks.len(), moved.problem), (vec![("a", "lib/a"), ("src", "lib/src")], 0, None));
        send(&project, &["lib/src/deep", "lib/link"], "", &[]).unwrap();
        assert_eq!(tree(project.folder()), ["deep/c: c", "lib/a: a", "lib/d: d", "lib/src/b: b", "link -> ../src/b"]);
    }

    #[test]
    fn folders_merge_and_only_files_in_both_are_replaced() {
        let files = [("new/app/a", "new"), ("new/app/only/b", "new"), ("new/app/sub/c", "new"), ("new/app/sub/d", "new")];
        let old = [("app/a", "old"), ("app/mine", "old"), ("app/sub/c", "old"), ("app/sub/mine", "old")];
        let (root, project) = project(&[&files[..], &old[..]].concat());
        fs::create_dir(project.folder().join("new/app/empty")).unwrap();
        let before = tree(project.folder());

        let mut asks = send(&project, &["new/app"], "", &[]).unwrap().asks;
        asks.sort();
        assert_eq!(asks, ["app/a", "app/sub/c"]);
        // The user was asked about one of them only, because the other one is new.
        assert_eq!(send(&project, &["new/app"], "", &["app/a"]).unwrap().asks, ["app/sub/c"]);
        assert_eq!(tree(project.folder()), before);

        let moved = send(&project, &["new/app"], "", &["app/a", "app/sub/c"]).unwrap();
        let mut names: Vec<_> = moved.moved.into_iter().map(|names| names.to).collect();
        names.sort();
        assert_eq!(names, ["app/a", "app/empty", "app/only", "app/sub/c", "app/sub/d"]);
        let merged =
            ["app/a: new", "app/empty/", "app/mine: old", "app/only/b: new", "app/sub/c: new", "app/sub/d: new", "app/sub/mine: old"];
        assert_eq!(tree(&project.folder().join("app")), merged.map(|path| path.strip_prefix("app/").unwrap()));
        // Nothing is left of the folder that was merged.
        assert_eq!(tree(project.folder()).last().unwrap(), "new/");
        assert_eq!(tree(&root.path().join("trash/files")), ["a: old", "c: old"]);
    }

    #[test]
    fn a_link_to_a_folder_is_replaced_and_not_followed() {
        let (root, project) = project(&[("new/app/a", "new")]);
        fs::write(root.path().join("other/a"), "outside").unwrap();
        symlink("../other", project.folder().join("app")).unwrap();
        assert_eq!(send(&project, &["new/app"], "", &[]).unwrap().asks, ["app"]);
        send(&project, &["new/app"], "", &["app"]).unwrap();
        assert_eq!(tree(project.folder()), ["app/a: new", "new/"]);
        assert_eq!(fs::read_to_string(root.path().join("other/a")).unwrap(), "outside");
        assert_eq!(tree(&root.path().join("trash/files")), ["app -> ../other"]);
    }

    #[test]
    fn a_move_that_cannot_work_changes_nothing() {
        let (root, project) =
            project(&[("a", "a"), ("src/a", "other"), ("src/x/a", "deep"), ("x", "file"), ("src/src/b", "b"), ("lib/a", "third")]);
        let work = project.folder();
        symlink("src", work.join("code")).unwrap();
        symlink("../other", work.join("out")).unwrap();
        fs::create_dir(work.join("twin")).unwrap();
        fs::hard_link(work.join("a"), work.join("twin/a")).unwrap();
        let before = tree(work);
        let all = ["a", "src/a", "twin/a", "src", "x", "lib/a", "src/x"];
        for (from, to, error) in [
            (&["src"][..], "src/x", "src cannot go into itself."),
            (&["src"], "src", "src cannot go into itself."),
            (&["src"], "code/x", "src cannot go into itself."),
            (&["src/src"], "", "src/src cannot go there, because it is in the folder src."),
            (&["src/a"], "code", "src/a and code/a are the same."),
            (&["a"], "twin", "a and twin/a are the same."),
            (&["x"], "src", "src/x is a folder, and a file cannot replace it."),
            (&["src/a", "lib/a"], "twin", "Two of these have the name a."),
            (&["a"], "x", "x is not a folder."),
            (&["a"], "gone", "gone is not a folder."),
            (&["gone"], "src", "gone does not exist."),
            (&["a"], "out", "out is outside of this project."),
            (&["../other"], "src", ".. is outside of this project."),
            (&[""], "src", "This is not the name of a file or a folder."),
        ] {
            assert_eq!(send(&project, from, to, &all).unwrap_err(), error);
            assert_eq!(tree(work), before, "{from:?} {to}");
        }
        assert!(!root.path().join("trash").exists());
    }

    #[test]
    fn an_old_file_stays_until_the_new_one_can_take_its_place() {
        let files = [("lib/a", "old"), ("lib/b", "old"), ("lib/c", "old"), ("new/a", "new"), ("new/b", "new"), ("new/c", "new")];
        let (root, project) = project(&files);
        let at = |path: &str| project.folder().join(path);
        let mut plan = Plan::default();
        plan.add(&at("new"), &at("lib"), "new", "lib");
        let allowed = plan.replaced().map(String::from).collect();
        // Something that no plan can foresee.
        fs::remove_file(at("new/b")).unwrap();
        let (moved, problem) = plan.run(&project, &allowed);
        assert!(problem.unwrap().starts_with("lib/b was not replaced, because new/b cannot be moved: "));
        assert_eq!(moved.len(), 2);
        assert_eq!(tree(project.folder()), ["lib/a: new", "lib/b: old", "lib/c: new"]);
        assert_eq!(tree(&root.path().join("trash/files")), ["a: old", "c: old"]);
    }

    #[test]
    fn a_file_says_its_name_while_it_is_replaced() {
        let name = beside(Path::new("lib/run.sh")).to_str().unwrap().to_string();
        assert!(name.starts_with("lib/.sai-move-") && name.ends_with("-run.sh"), "{name}");
        // As long as a name can be.
        let long = "ü".repeat(127);
        let (_root, project) = project(&[(&format!("new/{long}"), "new"), (&long, "old")]);
        assert_eq!(send(&project, &[&format!("new/{long}")], "", &[&long]).unwrap().problem, None);
        assert_eq!(fs::read_to_string(project.folder().join(&long)).unwrap(), "new");
    }

    #[test]
    fn what_is_in_a_read_only_folder_replaces_nothing() {
        let (root, project) = project(&[("ro/a", "new"), ("lib/a", "old"), ("x/app/a", "new"), ("app", "old")]);
        let set = |mode: u32| {
            for path in ["ro", "x/app"] {
                fs::set_permissions(project.folder().join(path), fs::Permissions::from_mode(mode)).unwrap();
            }
        };
        let before = tree(project.folder());
        set(0o555);
        // The superuser may write everywhere.
        if fs::write(project.folder().join("ro/probe"), "").is_ok() {
            return;
        }
        let problems = [(&["ro/a"][..], "lib", "lib/a"), (&["x/app"], "", "app")].map(|(from, to, replaced)| {
            let moved = send(&project, from, to, &[replaced]).unwrap();
            assert!(moved.moved.is_empty());
            moved.problem.unwrap()
        });
        set(0o755);
        assert!(problems[0].starts_with("lib/a was not replaced, because ro/a cannot be moved: "), "{problems:?}");
        assert!(problems[1].starts_with("app was not replaced, because x/app cannot be moved: "), "{problems:?}");
        assert_eq!(tree(project.folder()), before);
        assert!(!root.path().join("trash").exists());
    }

    #[test]
    fn what_cannot_go_to_the_trash_stays_with_the_new_one() {
        let (root, project) = project(&[("new/app/a", "new"), ("new/app/b", "new"), ("app/a", "old")]);
        fs::write(root.path().join("trash"), "").unwrap();
        let moved = send(&project, &["new/app"], "", &["app/a"]).unwrap();
        assert!(moved.problem.unwrap().starts_with("app/a was not replaced, because it cannot go to the trash: "));
        assert_eq!(moved.moved.into_iter().map(|names| names.to).collect::<Vec<_>>(), ["app/b"]);
        assert_eq!(tree(project.folder()), ["app/a: old", "app/b: new", "new/app/a: new"]);

        // A folder that takes nothing.
        let app = project.folder().join("app");
        fs::set_permissions(&app, fs::Permissions::from_mode(0o555)).unwrap();
        fs::write(project.folder().join("c"), "c").unwrap();
        let moved = send(&project, &["c"], "app", &[]).unwrap();
        fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();
        // The superuser may write everywhere.
        assert!(moved.problem.is_none_or(|problem| problem.starts_with("Cannot write app/c: ")));
    }
}
