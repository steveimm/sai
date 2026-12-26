//! A folder without a repository gets one below `~/.sai`, whose index is the state that the user has accepted.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::Serialize;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::config::sai_dir;
use crate::files::{TemporaryFolder, create_private_dir, folder_name};
use crate::web::api::{Failure, Nothing};
use crate::web::changes::{Files, chosen, forget, has_other_parent, result};
use crate::web::git::{Look, Place, failure, is_missing, output_of, run};
use crate::web::project::Project;

/// The largest file whose changes are shown, and how it is named. The next one counts when all files together are too large.
const LIMITS: [(u64, &str); 3] = [(5_000_000, "5 MB"), (1_000_000, "1 MB"), (100_000, "100 KB")];
const MAX_TOTAL: u64 = 1_000_000_000;
const MAX_FILES: usize = 100_000;
/// The most that the names of the files may take, and how long git may look for them, such as in the home folder.
const MAX_NAMES: u64 = 32 << 20;
const MAX_SEARCH: Duration = Duration::from_secs(60);
/// How many files git adds at once. After an error, it adds none of them.
const BATCH: usize = 5000;
const MAX_UNREADABLE: usize = 50;
/// From this many files on, git writes them into one file and not each into its own.
const MANY: usize = 100;
/// How long the first state waits after an error, such as a full disk.
const PAUSE: Duration = Duration::from_secs(60);
/// A folder can be on a drive that is not there at the moment.
const MAX_AGE: Duration = Duration::from_secs(60 * 86_400);
/// What programs make again by themselves. A `.gitignore` adds to it.
const LEFT_OUT: &str = "\
.venv/
venv/
node_modules/
target/
__pycache__/
*.pyc
.ipynb_checkpoints/
.mypy_cache/
.pytest_cache/
.ruff_cache/
.tox/
.nox/
.gradle/
.next/
.terraform/
.cache/
.DS_Store
";
/// `fsmonitor` and hooks would start programs, and the rest would change the bytes of a file.
const CONFIG: &str = "
[core]
\thooksPath = /dev/null
\tfsmonitor = false
\tautocrlf = false
\tattributesFile = /dev/null
\texcludesFile = /dev/null
\tlogAllRefUpdates = false
\tcompression = 1
[gc]
\tautoDetach = false
[user]
\tname = sai
\temail = sai
";
/// They count more than those in a `.gitattributes` of the folder.
const ATTRIBUTES: &str = "* -text -filter -ident -working-tree-encoding\n";

/// How far the hidden repository is.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum Hidden {
    /// The first state is being taken.
    Preparing,
    Ready {
        /// The largest file whose changes are shown, when it is less than usual.
        limit: Option<String>,
    },
    /// There is none, for this reason.
    Failed { problem: String },
}

fn all() -> PathBuf {
    sai_dir().join("changes")
}

pub fn repository_of(folder: &Path) -> PathBuf {
    all().join(folder_name(folder))
}

/// What has changed since the state that the user has accepted.
pub async fn look(folder: &Path) -> Result<Look, Failure> {
    let repository = repository_of(folder);
    let Ok(known) = tokio::fs::read(repository.join("folder")).await else {
        return Ok(Look::of_hidden(Vec::new(), Hidden::Preparing));
    };
    if known != folder.as_os_str().as_bytes() {
        return Err(failure(format!("{} belongs to another folder.", repository.display())));
    }
    let limit = tokio::fs::read_to_string(repository.join("limit")).await.ok().and_then(|limit| limit.parse().ok()).unwrap_or(0);
    let (size, name) = LIMITS[usize::min(limit, LIMITS.len() - 1)];

    let args = ["status", "--porcelain=v2", "-z", "--no-renames", "--untracked-files=all"];
    let status = output_of(Place::hidden(folder, repository), args, u64::MAX).await?;
    let folder = folder.to_path_buf();
    let status = tokio::task::spawn_blocking(move || without_left_out(&status, &folder, size)).await.expect("a panic ends sai");
    Ok(Look::of_hidden(status, Hidden::Ready { limit: (limit > 0).then(|| name.into()) }))
}

/// Leaves out new files that are too large, and everything that belongs to a repository below the folder.
fn without_left_out(status: &[u8], folder: &Path, max: u64) -> Vec<u8> {
    let mut nested: HashMap<PathBuf, bool> = HashMap::new();
    let mut is_nested = |path: &Path| {
        let mut folders = path.ancestors().skip(1).filter(|above| !above.as_os_str().is_empty());
        folders.any(|above| *nested.entry(above.into()).or_insert_with(|| folder.join(above).join(".git").symlink_metadata().is_ok()))
    };
    let mut is_wanted = |entry: &&[u8]| {
        let (path, is_new) = match entry {
            [b'?', b' ', path @ ..] => (path, true),
            // Without a letter for the disk, only the last accept has not come to its end.
            [b'1', b' ', _, letter, ..] if *letter != b'.' => (entry.splitn(9, |byte| *byte == b' ').last().unwrap_or_default(), false),
            _ => return false,
        };
        // git names a repository as a folder.
        let path = Path::new(OsStr::from_bytes(path));
        let is_folder = path.as_os_str().as_bytes().ends_with(b"/");
        !is_folder && !is_nested(path) && (!is_new || folder.join(path).symlink_metadata().is_ok_and(|metadata| metadata.len() <= max))
    };
    let mut wanted = status.split(|byte| *byte == 0).filter(&mut is_wanted).collect::<Vec<_>>().join(&0);
    wanted.push(0);
    wanted
}

/// Takes the first state of a folder, once and in the background.
#[derive(Default)]
pub struct FirstState {
    running: Option<JoinHandle<Result<bool, Failure>>>,
    /// When the `.gitignore` had changed at the start.
    ignored: Option<SystemTime>,
    failed: Option<Failed>,
}

struct Failed {
    problem: String,
    /// Another one can make it work.
    ignored: Option<SystemTime>,
    /// When it is tried again. Never when there are too many files, because finding that out takes long.
    next: Option<Instant>,
}

impl FirstState {
    /// Starts when there is nothing yet, or says why there is nothing.
    pub async fn take(&mut self, folder: &Path, hidden: &mut Hidden) {
        if *hidden != Hidden::Preparing {
            return;
        }
        let ignored = tokio::fs::metadata(folder.join(".gitignore")).await.and_then(|metadata| metadata.modified()).ok();
        self.failed.take_if(|failed| failed.ignored != ignored);
        if let Some(failed) = &self.failed {
            *hidden = Hidden::Failed { problem: failed.problem.clone() };
        }
        let is_wanted = self.failed.as_ref().is_none_or(|failed| failed.next.is_some_and(|next| next <= Instant::now()));
        if is_wanted && self.running.is_none() {
            self.ignored = ignored;
            self.running = Some(tokio::spawn(create(folder.to_path_buf())));
        }
    }

    /// Waits for its end. Without one that runs, this never ends.
    pub async fn taken(&mut self) {
        let Some(running) = &mut self.running else { return std::future::pending().await };
        let result = running.await.expect("a panic ends sai");
        self.running = None;
        let (problem, next) = match result {
            Ok(true) => {
                self.failed = None;
                return;
            }
            Ok(false) => ("This folder has too many files to show its changes. Name some of them in a .gitignore.".into(), None),
            Err(failure) => (failure.error, Some(Instant::now() + PAUSE)),
        };
        self.failed = Some(Failed { problem, ignored: self.ignored, next });
    }
}

/// Makes the hidden repository beside its place and moves it there when it is complete. Returns false when there are too many files.
async fn create(folder: PathBuf) -> Result<bool, Failure> {
    let cannot = |error: std::io::Error| failure(format!("Cannot keep the state of this folder: {error}"));
    create_private_dir(&all()).map_err(cannot)?;
    let temporary = TemporaryFolder::new(&all()).map_err(cannot)?;
    let repository = temporary.path().join("repository");
    let place = Place::hidden(&folder, repository.clone());

    let mut init = place.command();
    init.args(["init", "--quiet", "--template=", "--initial-branch=accepted"]);
    run(init, "").await?;
    let mut left_out = LEFT_OUT.to_string();
    // sai writes there all the time. In `~/.sai` itself, only the copies are left out.
    for own in [sai_dir(), all()].iter().filter_map(|own| own.canonicalize().ok()) {
        if let Some(own) = own.strip_prefix(&folder).ok().filter(|own| !own.as_os_str().is_empty()) {
            left_out += &format!("/{}/\n", own.display());
        }
    }
    let write = || {
        fs::create_dir_all(repository.join("info"))?;
        fs::write(repository.join("info/exclude"), left_out)?;
        fs::write(repository.join("info/attributes"), ATTRIBUTES)?;
        let config = repository.join("config");
        fs::write(&config, fs::read_to_string(&config)? + CONFIG)
    };
    write().map_err(cannot)?;

    let list = output_of(&place, ["ls-files", "--others", "--exclude-standard", "-z"], MAX_NAMES);
    let Ok(names) = tokio::time::timeout(MAX_SEARCH, list).await else { return Ok(false) };
    let names = names?;
    if names.len() as u64 == MAX_NAMES {
        return Ok(false);
    }
    let choice = tokio::task::spawn_blocking(move || choose(&names, &folder)).await.expect("a panic ends sai");
    let Some((paths, limit)) = choice else { return Ok(false) };
    add(&place, &paths).await?;
    save(&place, true).await?;

    let write = || {
        fs::write(repository.join("limit"), limit.to_string())?;
        fs::write(repository.join("folder"), place.folder().as_os_str().as_bytes())?;
        fs::rename(&repository, repository_of(place.folder())).map(|()| true)
    };
    // Another `sai serve` can have been faster.
    write().or_else(|error| if repository_of(place.folder()).join("folder").exists() { Ok(true) } else { Err(cannot(error)) })
}

/// The files of the first state, and which limit they have. None when there are too many.
fn choose(names: &[u8], folder: &Path) -> Option<(Vec<PathBuf>, usize)> {
    let names = names.split(|byte| *byte == 0).filter(|name| !name.is_empty() && !name.ends_with(b"/"));
    let mut files = Vec::new();
    for path in names.map(|name| PathBuf::from(OsStr::from_bytes(name))) {
        let Ok(metadata) = folder.join(&path).symlink_metadata() else { continue };
        // Something that nobody can read has no changes that can be shown.
        if metadata.is_symlink() || (metadata.is_file() && File::open(folder.join(&path)).is_ok()) {
            files.push((path, metadata.size()));
        }
    }
    if files.len() > MAX_FILES {
        return None;
    }
    let total = |max: u64| files.iter().map(|(_, size)| *size).filter(|size| *size <= max).sum::<u64>();
    let limit = LIMITS.iter().position(|(max, _)| total(*max) <= MAX_TOTAL)?;
    Some((files.into_iter().filter(|(_, size)| *size <= LIMITS[limit].0).map(|(path, _)| path).collect(), limit))
}

/// Takes the present version of these files. Returns the first one that git could not read, and why.
async fn add(place: &Place, paths: &[PathBuf]) -> Result<Option<Failure>, Failure> {
    let mut first = None;
    let mut unreadable = 0;
    let mut parts: Vec<&[PathBuf]> = paths.chunks(BATCH).rev().collect();
    while let Some(part) = parts.pop() {
        let mut command = place.command();
        if paths.len() >= MANY {
            command.args(["-c", "core.bigFileThreshold=1"]);
        }
        // It is not in the way of anything that the user does.
        unsafe { command.pre_exec(drop_priority) };
        command.args(["update-index", "--add", "--remove", "--replace", "-z", "--stdin"]);
        let names: Vec<&[u8]> = part.iter().map(|path| path.as_os_str().as_bytes()).collect();
        let Err(failure) = run(command, names.join(&0)).await else { continue };

        // Only the one that is in the way is left out, such as one that has become a folder.
        if part.len() > 1 {
            let (one, other) = part.split_at(part.len() / 2);
            parts.extend([other, one]);
            continue;
        }
        unreadable += 1;
        if unreadable > MAX_UNREADABLE {
            return Err(failure);
        }
        first.get_or_insert(failure);
    }
    Ok(first)
}

fn drop_priority() -> std::io::Result<()> {
    unsafe { libc::nice(10) };
    Ok(())
}

/// Makes a commit of the index, without which git would name each file of it all the time. A later one takes the place of the first.
async fn save(place: &Place, is_first: bool) -> Result<(), Failure> {
    let mut command = place.command();
    // git would clean up before it answers.
    command.args(["-c", "maintenance.auto=false", "commit", "--quiet", "--allow-empty", "--message=accepted"]);
    command.args((!is_first).then_some("--amend"));
    run(command, "").await.map(drop)
}

/// Makes the present state of these files the one from which changes count.
pub async fn accept(project: Arc<Project>, files: Files) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    let chosen = chosen(&project, files, false).await?;
    if !chosen.place.is_hidden() {
        return Err(failure("This folder has a git repository now.".into()));
    }
    let Some(Hidden::Ready { limit }) = &chosen.hidden else { return result(chosen.problem) };
    let max = LIMITS.iter().find(|(_, name)| Some(*name) == limit.as_deref()).unwrap_or(&LIMITS[0]).0;
    let folder = project.folder().to_path_buf();
    let present = move || {
        // A file that has become too large is left out from now on, like one that is gone.
        let is_small = |path: &Path| folder.join(path).symlink_metadata().is_ok_and(|metadata| metadata.len() <= max);
        let is_kept = |path: &PathBuf| !has_other_parent(&folder, path) && is_small(path);
        chosen.files.into_iter().map(|file| file.path).partition::<Vec<_>, _>(is_kept)
    };
    let (present, gone) = tokio::task::spawn_blocking(present).await.expect("a panic ends sai");

    forget(&project, &chosen.place, gone.iter().map(PathBuf::as_path)).await?;
    let unreadable = add(&chosen.place, &present).await?;
    save(&chosen.place, false).await?;
    project.repository.look();
    // What was accepted before is of no use any more.
    let mut clean_up = chosen.place.command();
    clean_up.args(["gc", "--auto", "--quiet"]);
    tokio::spawn(run(clean_up, ""));
    unreadable.map_or(result(chosen.problem), Err)
}

/// Makes a real repository, as `git init` in the terminal does.
pub async fn create_repository(project: Arc<Project>, _: Nothing) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    if !is_missing(project.folder()).await? {
        return Err(failure("This folder has a git repository now.".into()));
    }
    project.repository.change(project.folder(), ["init", "--quiet"], "").await.map(drop)
}

/// Removes the hidden repositories of folders that have one of their own now, or are gone for long.
pub fn remove_unused() {
    let age = |path: &Path| path.metadata().and_then(|metadata| metadata.modified()).ok().and_then(|time| time.elapsed().ok());
    for entry in fs::read_dir(all()).into_iter().flatten().flatten() {
        let path = entry.path();
        let known = path.join("folder");
        let is_used = match fs::read(&known) {
            Ok(folder) if Path::new(OsStr::from_bytes(&folder)).exists() => {
                // The age of this file says since when the folder is gone.
                let _ = File::options().write(true).open(&known).and_then(|file| file.set_modified(SystemTime::now()));
                !Path::new(OsStr::from_bytes(&folder)).join(".git").exists()
            }
            Ok(_) => age(&known).is_none_or(|age| age < MAX_AGE),
            // One that is being made by another `sai serve`, or was left by one that was killed.
            Err(_) => age(&path).is_none_or(|age| age < Duration::from_secs(86_400)),
        };
        if !is_used {
            let _ = fs::remove_dir_all(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;
    use crate::web::changes::tests::{Trial, git_in};
    use crate::web::changes::{discard, stage};
    use crate::web::git::state_now;

    /// A folder without a repository, with its first state.
    async fn plain(files: &[(&str, &str)]) -> Trial {
        let trial = Trial::without_git();
        files.iter().for_each(|(path, text)| trial.write(path, text));
        create(trial.project.folder().to_path_buf()).await.unwrap();
        trial
    }

    async fn take(trial: &Trial, paths: &[&str]) -> Result<(), String> {
        accept(trial.project.clone(), trial.files(paths, false).await).await.map_err(|failure| failure.error)
    }

    #[tokio::test]
    async fn changes_count_from_what_was_accepted() {
        let trial = plain(&[("a", "one\n"), ("gone", "gone\n"), ("sub/b", "b\n")]).await;
        assert_eq!(trial.shown().await, " | ");
        trial.write("a", "two\n");
        trial.write("sub/new ü \"x\"\n", "new\n");
        fs::remove_file(trial.project.folder().join("gone")).unwrap();
        assert_eq!(trial.shown().await, " | M a, D gone, U sub/new ü \"x\"\n");
        assert_eq!(trial.sides("a", false).await, ("one\n".into(), "two\n".into()));
        assert_eq!(trial.sides("gone", false).await, ("gone\n".into(), String::new()));
        // Nothing in the folder shows that sai follows it.
        assert!(!trial.project.folder().join(".git").exists());

        take(&trial, &["a", "gone"]).await.unwrap();
        assert_eq!(trial.shown().await, " | U sub/new ü \"x\"\n");
        trial.write("a", "three\n");
        assert_eq!(trial.sides("a", false).await, ("two\n".into(), "three\n".into()));
        trial.discard(&["a", "sub/new ü \"x\"\n"]).await.unwrap();
        assert_eq!(trial.shown().await, " | ");
        assert_eq!(fs::read_to_string(trial.project.folder().join("a")).unwrap(), "two\n");
        assert_eq!(
            git_in(
                trial.project.folder(),
                &["--git-dir", &repository_of(trial.project.folder()).display().to_string(), "rev-list", "--all", "--count"]
            ),
            "1"
        );
    }

    #[tokio::test]
    async fn a_link_can_take_the_place_of_a_folder() {
        let trial = plain(&[("a/x", "one\n"), ("b/x", "one\n")]).await;
        fs::remove_dir_all(trial.project.folder().join("a")).unwrap();
        symlink("b", trial.project.folder().join("a")).unwrap();
        assert_eq!(trial.shown().await, " | U a, D a/x");
        take(&trial, &["a", "a/x"]).await.unwrap();
        assert_eq!(trial.shown().await, " | ");
    }

    #[tokio::test]
    async fn what_was_ignored_is_not_deleted() {
        let trial = plain(&[(".gitignore", ".env\n"), (".env", "secret\n"), ("a", "one\n")]).await;
        trial.write(".gitignore", "# by sai\n");
        trial.write("a", "two\n");
        trial.discard(&[".env", ".gitignore", "a"]).await.unwrap();
        assert_eq!(fs::read_to_string(trial.project.folder().join(".env")).unwrap(), "secret\n");
        assert_eq!(trial.shown().await, " | ");
    }

    #[tokio::test]
    async fn a_file_comes_back_with_its_bytes() {
        let odd = "one\r\ntwo\n$Id$\r\n";
        let trial = plain(&[("a", odd), (".gitattributes", "* text eol=lf ident filter=lfs working-tree-encoding=UTF-16\n")]).await;
        let place = |path: &str| trial.project.folder().join(path);
        fs::write(place("run"), b"\0\xff\r\n").unwrap();
        fs::set_permissions(place("run"), fs::Permissions::from_mode(0o755)).unwrap();
        symlink("a", place("link")).unwrap();
        take(&trial, &["run", "link"]).await.unwrap();

        trial.write("a", "mine\n");
        ["run", "link"].iter().for_each(|path| fs::remove_file(place(path)).unwrap());
        assert_eq!(trial.sides("a", false).await.0, odd);
        trial.discard(&["a", "run", "link"]).await.unwrap();
        assert_eq!((fs::read(place("a")).unwrap(), fs::read(place("run")).unwrap()), (odd.into(), b"\0\xff\r\n".into()));
        assert_eq!(place("run").metadata().unwrap().permissions().mode() & 0o111, 0o111);
        assert_eq!(fs::read_link(place("link")).unwrap(), Path::new("a"));
    }

    #[tokio::test]
    async fn what_does_not_belong_to_it_is_left_out() {
        let large = "x".repeat(5_000_001);
        let files = [
            (".gitignore", "*.log\n"),
            ("a.log", ""),
            ("node_modules/a", ""),
            ("deep/__pycache__/a", ""),
            ("large", &large),
            ("secret", ""),
            ("a", "a\n"),
        ];
        let trial = Trial::without_git();
        files.iter().for_each(|(path, text)| trial.write(path, text));
        let place = |path: &str| trial.project.folder().join(path);
        // One of the repositories has no commit yet, which git itself refuses to add.
        for folder in ["one", "deep/two"] {
            trial.write(&format!("{folder}/inside"), "x\n");
            git_in(&place(folder), &["init", "-q"]);
        }
        fs::set_permissions(place("secret"), fs::Permissions::from_mode(0o000)).unwrap();
        create(trial.project.folder().to_path_buf()).await.unwrap();
        // Root can read it.
        let secret = if File::open(place("secret")).is_ok() { "" } else { "U secret" };
        assert_eq!(trial.shown().await, format!(" | {secret}"));

        for path in ["b.log", "node_modules/b", "one/inside", "deep/two/new"] {
            trial.write(path, "changed\n");
        }
        trial.write("later", &large);
        assert_eq!(trial.shown().await, format!(" | {secret}"));

        // What gets a repository of its own later is seen there.
        trial.write("sub/a", "a\n");
        take(&trial, &["sub/a"]).await.unwrap();
        trial.write("sub/a", "changed\n");
        git_in(&place("sub"), &["init", "-q"]);
        // A file that grows too large is still shown until it is accepted.
        trial.write("a", &large);
        assert_eq!(trial.shown().await, format!(" | M a{}", if secret.is_empty() { "" } else { ", U secret" }));
        take(&trial, &["a"]).await.unwrap();
        trial.write("a", "small again\n");
        assert_eq!(trial.shown().await, format!(" | U a{}", if secret.is_empty() { "" } else { ", U secret" }));
    }

    #[tokio::test]
    async fn a_real_repository_always_counts() {
        let trial = plain(&[("a", "one\n")]).await;
        trial.write("a", "two\n");
        trial.write("new", "new\n");
        let shown = trial.files(&["a", "new"], false).await;
        // Staging would accept, so only a real repository has it.
        let error = stage(trial.project.clone(), trial.files(&["a"], false).await).await.unwrap_err();
        assert_eq!(error.error, "This folder has no git repository.");
        assert_eq!(trial.shown().await, " | M a, U new");

        // In the middle of `git init`, git finds nothing yet.
        fs::create_dir(trial.project.folder().join(".git")).unwrap();
        let error = state_now(trial.project.folder()).await.err().unwrap().error;
        assert_eq!(error, format!("git cannot read the repository in {}.", trial.project.folder().display()));
        assert!(create_repository(trial.project.clone(), Nothing {}).await.is_err());
        fs::remove_dir(trial.project.folder().join(".git")).unwrap();

        create_repository(trial.project.clone(), Nothing {}).await.unwrap();
        assert_eq!(trial.shown().await, " | U a, U new");
        assert!(state_now(trial.project.folder()).await.unwrap().hidden.is_none());
        assert_eq!(accept(trial.project.clone(), shown).await.unwrap_err().error, "This folder has a git repository now.");
        assert!(create_repository(trial.project.clone(), Nothing {}).await.is_err());
        // The page had shown `a` as modified, and here it is a new file.
        let old = Trial::without_git();
        assert!(discard(old.project.clone(), trial.files(&["a"], false).await).await.is_err());
        assert_eq!(fs::read_to_string(trial.project.folder().join("a")).unwrap(), "two\n");

        // A folder below a repository belongs to it.
        let sub = trial.project.folder().join("sub");
        fs::create_dir(&sub).unwrap();
        assert!(!is_missing(&sub).await.unwrap());
        // Also when it is damaged.
        fs::write(trial.project.folder().join(".git/HEAD"), "").unwrap();
        assert!(is_missing(&sub).await.is_err());
    }

    #[tokio::test]
    async fn one_file_that_cannot_be_read_stops_no_other() {
        let trial = Trial::without_git();
        (0..20).for_each(|number| trial.write(&format!("{number:02}"), "x\n"));
        create(trial.project.folder().to_path_buf()).await.unwrap();
        let place = Place::hidden(trial.project.folder(), repository_of(trial.project.folder()));
        (0..20).for_each(|number| trial.write(&format!("{number:02}"), "changed\n"));
        let secret = trial.project.folder().join("07");
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
        if File::open(&secret).is_ok() {
            return; // Root can read everything.
        }
        // One that has become a folder is no error.
        fs::remove_file(trial.project.folder().join("11")).unwrap();
        trial.write("11/a", "x\n");
        let paths: Vec<PathBuf> = (0..20).map(|number| format!("{number:02}").into()).collect();
        assert!(add(&place, &paths).await.unwrap().unwrap().error.contains("07"));
        assert_eq!(trial.shown().await, " | M 07, U 11/a");
    }

    #[tokio::test]
    async fn only_unused_repositories_are_removed() {
        let (used, away, gone, own) = (plain(&[]).await, plain(&[]).await, plain(&[]).await, plain(&[]).await);
        let place = |trial: &Trial| repository_of(trial.project.folder());
        let long_ago = SystemTime::now() - MAX_AGE - Duration::from_secs(60);
        for trial in [&used, &gone] {
            File::options().write(true).open(place(trial).join("folder")).unwrap().set_modified(long_ago).unwrap();
        }
        fs::create_dir(own.project.folder().join(".git")).unwrap();
        // Other folders are still beside them, as with a drive that is not connected.
        for trial in [&away, &gone] {
            fs::rename(trial.project.folder(), trial.project.folder().with_file_name("moved")).unwrap();
        }
        remove_unused();
        assert_eq!([&used, &away, &gone, &own].map(|trial| place(trial).exists()), [true, true, false, false]);
        fs::remove_dir_all(used.project.folder()).unwrap();
        remove_unused();
        assert!(place(&used).exists());
    }

    #[tokio::test]
    async fn a_first_state_that_has_failed_is_tried_again() {
        let trial = Trial::without_git();
        let (folder, moved) = (trial.project.folder(), trial.root.path().join("moved"));
        let mut first = FirstState::default();
        let take = async |first: &mut FirstState| {
            let mut hidden = Hidden::Preparing;
            first.take(folder, &mut hidden).await;
            hidden
        };
        fs::rename(folder, &moved).unwrap();
        assert_eq!(take(&mut first).await, Hidden::Preparing);
        first.taken().await;
        fs::rename(&moved, folder).unwrap();
        assert!(matches!(take(&mut first).await, Hidden::Failed { .. }) && first.running.is_none());

        first.failed.as_mut().unwrap().next = Some(Instant::now());
        // The reason stays in view until it has worked.
        assert!(matches!(take(&mut first).await, Hidden::Failed { .. }));
        first.taken().await;
        assert!(first.failed.is_none() && repository_of(folder).exists());
    }

    #[test]
    fn a_large_folder_gets_a_smaller_limit() {
        let trial = Trial::without_git();
        // Files with holes take no room.
        let write = |name: String, size: u64| File::create(trial.project.folder().join(name)).unwrap().set_len(size).unwrap();
        (0..250).for_each(|number| write(format!("large{number}"), 4_500_000));
        (0..10).for_each(|number| write(format!("small{number}"), 1000));
        let names = |count: usize| {
            let names = (0..count).map(|number| format!("large{number}")).chain((0..10).map(|number| format!("small{number}")));
            names.collect::<Vec<_>>().join("\0").into_bytes()
        };
        assert_eq!(choose(&names(100), trial.project.folder()).map(|(paths, limit)| (paths.len(), limit)), Some((110, 0)));
        assert_eq!(choose(&names(250), trial.project.folder()).map(|(paths, limit)| (paths.len(), limit)), Some((10, 1)));
    }
}
