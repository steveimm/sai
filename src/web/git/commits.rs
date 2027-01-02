use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hyper::StatusCode;
use serde::{Deserialize, Serialize};

use crate::web::api::{Failure, Reply};
use crate::web::files::{self, MAX_BYTES, MAX_OPEN};
use crate::web::git::changes::{self, Files, Sides, note, submodule, version_of};
use crate::web::git::{ShownBranch, State, read, read_bytes, read_file, shown, state_now};
use crate::web::project::Project;

/// How many of the latest commits the page gets with the changes, and how many with each request for more.
const MAX_COMMITS: usize = 20;
const MAX_MORE: usize = 100;
/// The mode of a file that is not there, and that of a submodule.
const NONE: &str = "000000";
const SUBMODULE: &str = "160000";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Commit {
    pub id: String,
    pub subject: String,
    pub author: String,
    /// In seconds since 1970.
    pub time: i64,
    /// Always true without a remote repository.
    pub is_pushed: bool,
}

#[derive(Deserialize)]
pub struct Message {
    pub message: String,
    #[serde(flatten)]
    pub shown: ShownBranch,
    /// Changes that are staged first, when the page shows no staged ones.
    pub files: Option<Vec<changes::Shown>>,
}

/// Which commits the page wants to have in addition.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct More {
    /// The first one in its list.
    from: String,
    skip: usize,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CommitFile {
    path: String,
    /// The name before it was renamed.
    old_path: Option<String>,
    letter: char,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct OfCommit {
    id: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SideOfCommit {
    id: String,
    path: String,
    is_before: bool,
    /// As in `Opening`.
    #[serde(default)]
    known: String,
    #[serde(default)]
    is_wanted: bool,
}

#[derive(Deserialize)]
pub struct CommitId {
    pub id: String,
}

/// The message of the commit that was undone.
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Undone {
    pub message: String,
}

pub async fn latest(folder: &Path, state: &State) -> Result<Vec<Commit>, Failure> {
    log(folder, state, "HEAD", 0, MAX_COMMITS).await
}

/// Those that follow in a list that the page has. A new commit does not move them, because they count from the one at its start.
pub async fn more(project: Arc<Project>, More { from, skip }: More) -> Result<Vec<Commit>, Failure> {
    let folder = project.folder();
    check(folder, &from).await?;
    let state = project.repository.state(folder).await?;
    log(folder, &state, &from, skip, MAX_MORE).await
}

async fn log(folder: &Path, state: &State, from: &str, skip: usize, count: usize) -> Result<Vec<Commit>, Failure> {
    let (skipped, counted, all) = (format!("--skip={skip}"), format!("--max-count={count}"), format!("--max-count={}", skip + count));
    let log = ["log", "-z", "--no-show-signature", "--encoding=UTF-8", "--format=%H%n%at%n%an%n%s", &skipped, &counted, from, "--"];
    // Without an upstream, a commit counts as pushed when any remote branch has it.
    let published = if state.ahead_behind.is_some() { "@{upstream}" } else { "--remotes" };
    let unpushed =
        async { if state.has_remote { read(folder, ["rev-list", &all, from, "--not", published]).await } else { Ok(String::new()) } };
    let (log, unpushed) = tokio::join!(read(folder, log), unpushed);
    let unpushed: HashSet<String> = unpushed?.lines().map(String::from).collect();
    let commit = |entry: &str| {
        let mut lines = entry.splitn(4, '\n').map(String::from);
        let (id, time, author, subject) = (lines.next()?, lines.next()?, lines.next()?, lines.next()?);
        Some(Commit { is_pushed: !unpushed.contains(&id), id, subject, author, time: time.parse().ok()? })
    };
    Ok(log?.split('\0').filter_map(commit).collect())
}

/// The page names a commit only by its whole ID, so it cannot mean anything else, such as an option or a file.
async fn check(folder: &Path, id: &str) -> Result<(), Failure> {
    let is_whole = matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    let kind = if is_whole { read(folder, ["cat-file", "-t", id]).await.unwrap_or_default() } else { String::new() };
    if kind.trim_end() == "commit" { Ok(()) } else { Err(Failure::new(StatusCode::NOT_FOUND, "There is no such commit.")) }
}

/// A file that a commit has changed, with the modes and the hashes before and after it.
struct Changed {
    letter: char,
    path: PathBuf,
    old_path: Option<PathBuf>,
    modes: [String; 2],
    hashes: [String; 2],
}

/// The first parent of a commit, and what differs from it. The first commit is compared with nothing.
async fn changed(folder: &Path, id: &str) -> Result<(Option<String>, Vec<Changed>), Failure> {
    check(folder, id).await?;
    let parents = read(folder, ["rev-list", "--parents", "--max-count=1", id]).await?;
    let parent = parents.split_whitespace().nth(1).map(String::from);
    // Files outside of the project are left out, as in the changes.
    let mut args = vec!["diff-tree", "-r", "-z", "--raw", "--no-abbrev", "--find-renames", "--relative"];
    args.extend(if let Some(parent) = &parent { [parent, id] } else { ["--root", id] });
    let output = read_bytes(folder, args).await?;

    // Such as ":100644 100644 <hash> <hash> R090", and behind it one path or two. The first commit has its ID in front.
    let mut parts = output.split(|byte| *byte == 0);
    let path = |part: Option<&[u8]>| part.map(|path| PathBuf::from(OsStr::from_bytes(path)));
    let mut files = Vec::new();
    while let Some(part) = parts.next() {
        let Some(about) = part.strip_prefix(b":") else { continue };
        let about = String::from_utf8_lossy(about);
        let [old_mode, new_mode, old_hash, new_hash, kind] = about.split(' ').collect::<Vec<_>>()[..] else { continue };
        let letter = kind.chars().next().unwrap_or('M');
        let old_path = if letter == 'R' { path(parts.next()) } else { None };
        let Some(path) = path(parts.next()) else { break };
        files.push(Changed {
            letter,
            path,
            old_path,
            modes: [old_mode, new_mode].map(String::from),
            hashes: [old_hash, new_hash].map(String::from),
        });
    }
    Ok((parent, files))
}

pub async fn files(project: Arc<Project>, CommitId { id }: CommitId) -> Result<Vec<CommitFile>, Failure> {
    let (_, files) = changed(project.folder(), &id).await?;
    let file = |file: Changed| CommitFile { path: shown(&file.path), old_path: file.old_path.as_deref().map(shown), letter: file.letter };
    Ok(files.into_iter().map(file).collect())
}

/// Only a file that the commit has changed can be read, so no path leads out of the project.
async fn find(folder: &Path, id: &str, path: &str) -> Result<(Option<String>, Changed), Failure> {
    let (parent, files) = changed(folder, id).await?;
    let file = files.into_iter().find(|file| shown(&file.path) == path);
    Ok((parent, file.ok_or_else(|| Failure::new(StatusCode::NOT_FOUND, format!("This commit has not changed {path}.")))?))
}

/// One side of a file as it is, for a picture, a video, a sound or a PDF.
pub async fn bytes(project: Arc<Project>, SideOfCommit { id, path, is_before, known, is_wanted }: SideOfCommit) -> Result<Reply, Failure> {
    let folder = project.folder();
    let (parent, file) = find(folder, &id, &path).await?;
    let (commit, place) = if is_before { (parent.as_deref(), file.old_path.as_ref()) } else { (Some(&*id), None) };
    let (Some(commit), false) = (commit, [NONE, SUBMODULE].contains(&&*file.modes[usize::from(!is_before)])) else {
        return Err(changes::no_version());
    };
    let bytes = read_file(folder, &version_of(commit, place.unwrap_or(&file.path)), MAX_OPEN).await?;
    files::bytes_of_version(&path, bytes, &known, is_wanted)
}

/// A file before and after a commit.
pub async fn file(project: Arc<Project>, OfCommit { id, path }: OfCommit) -> Result<Sides, Failure> {
    let folder = project.folder();
    let (parent, file) = find(folder, &id, &path).await?;
    let side = async |commit: Option<&str>, path: &Path, at: usize| match (commit, &*file.modes[at]) {
        (None, _) | (_, NONE) => Ok(String::new()),
        (_, SUBMODULE) => Ok(submodule(&file.hashes[at])),
        (Some(commit), _) => files::text(&shown(path), read_file(folder, &version_of(commit, path), MAX_BYTES).await?, MAX_BYTES),
    };
    let (before, after) =
        tokio::try_join!(side(parent.as_deref(), file.old_path.as_deref().unwrap_or(&file.path), 0), side(Some(&id), &file.path, 1))?;
    let [old, new] = &file.modes;
    let has_mode = old != new && ![&**old, &**new].contains(&NONE) && file.letter != 'T';
    let note = note(has_mode.then_some((old, new)), &before, &after, true);
    Ok(Sides { before, after, note, can_edit: false })
}

/// Commits what is staged, or else all changes that the page has shown.
pub async fn commit(project: Arc<Project>, Message { message, shown, files }: Message) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    project.repository.check_branch(project.folder(), &shown).await?;
    if let Some(files) = files {
        changes::stage_all(&project, Files { files }).await?;
    }
    changes::refuse_staged_outside(project.folder()).await?;
    project.repository.change(project.folder(), ["commit", "--quiet", "--file=-"], &message).await.map(drop)
}

/// Removes the latest commit and keeps its changes staged.
pub async fn undo(project: Arc<Project>, CommitId { id }: CommitId) -> Result<Undone, Failure> {
    let _index = project.repository.index.lock().await;
    let (folder, repository) = (project.folder(), &project.repository);
    let newer = async || read(folder, ["rev-parse", "HEAD"]).await.map(|latest| latest.trim_end() != id);
    let refuse = |reason: &str| Failure::new(StatusCode::CONFLICT, reason);
    if newer().await? {
        return Err(refuse("There is a newer commit."));
    }
    // The latest commit can belong to another branch in a rebase, and git itself refuses this only while there is a conflict.
    let state = state_now(folder).await?;
    if state.unfinished.is_some() || state.files.iter().any(|file| file.changed == Some('!')) {
        return Err(refuse("git is in the middle of something, such as a merge or a rebase. Finish it first."));
    }

    // A shallow clone has no more than its latest commits, but each one names those before it.
    let commit = read(folder, ["cat-file", "commit", &id]).await?;
    let (header, message) = commit.split_once("\n\n").unwrap_or((&commit, ""));
    let parents: Vec<&str> = header.lines().filter_map(|line| line.strip_prefix("parent ")).collect();
    // git compares the ID at the moment of the change. `git reset` would remove a commit that sai has made since then.
    let undone = match parents[..] {
        [] => {
            let branch = read(folder, ["symbolic-ref", "HEAD"]).await?;
            repository.change(folder, ["update-ref", "-d", branch.trim_end(), &id], "").await
        }
        [parent] => repository.change(folder, ["update-ref", "-m", "reset: moving to HEAD~1", "HEAD", parent, &id], "").await,
        // Its commit would come back with one parent, and the other branch would no longer count as merged.
        _ => return Err(refuse("The latest commit is a merge.")),
    };
    match undone {
        Err(_) if newer().await? => Err(refuse("There is a newer commit.")),
        undone => undone.map(|_| Undone { message: message.trim_end().into() }),
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use crate::web::git::changes::tests::*;

    #[tokio::test]
    async fn undo_waits_for_the_end_of_a_rebase() {
        let trial = Trial::new("work");
        trial.write("a", "base\n");
        trial.commit_all("Start");
        trial.git(&["switch", "-qc", "topic"]);
        trial.write("a", "topic\n");
        trial.commit_all("Topic");
        trial.git(&["switch", "-q", "main"]);
        trial.write("a", "main\n");
        trial.commit_all("Main");

        for command in ["rebase", "cherry-pick"] {
            trial.git(&["switch", "-q", if command == "rebase" { "topic" } else { "main" }]);
            assert!(trial.fails(&[command, if command == "rebase" { "main" } else { "topic" }]));
            assert_eq!(trial.shown().await, " | ! a");
            assert_eq!(trial.undo().await.unwrap_err(), UNFINISHED);
            trial.write("a", "both\n");
            trial.stage(&["a"]).await;
            assert_eq!(trial.undo().await.unwrap_err(), UNFINISHED);
            assert_eq!(trial.git(&["log", "-1", "--format=%s"]), "Main");
            trial.git(&[command, "--abort"]);
        }

        // Nothing but the conflict tells of a stash.
        trial.write("a", "stashed\n");
        trial.git(&["stash", "-q"]);
        trial.write("a", "other\n");
        trial.commit_all("Other");
        assert!(trial.fails(&["stash", "pop"]));
        assert_eq!(trial.undo().await.unwrap_err(), UNFINISHED);
        trial.git(&["reset", "-q", "--hard"]);
        assert_eq!(trial.undo().await.unwrap(), "Other");
    }

    #[tokio::test]
    async fn an_error_shows_what_git_and_its_hooks_say() {
        let trial = Trial::new("work");
        trial.write("a", "one\n");
        trial.git(&["add", "a"]);
        trial.hook("pre-commit", "echo first; printf '\\033[31mThe tests fail.\\033[0m\\n' >&2; exit 1");
        assert_eq!(trial.commit("Start").await.unwrap_err(), "first\nThe tests fail.");
        trial.hook("pre-commit", "exit 1");
        assert_eq!(trial.commit("Start").await.unwrap_err(), "git has ended with exit code 1.");

        // A hook can use patterns.
        trial.hook("pre-commit", "git diff --cached --name-only -- '*' | grep -x a || exit 1");
        trial.commit("Start").await.unwrap();
        trial.undo().await.unwrap();

        // What a hook leaves running does not hold up the commit.
        trial.hook("pre-commit", "sleep 60 &");
        let started = std::time::Instant::now();
        assert!(trial.commit(" \n").await.unwrap_err().contains("empty commit message"));
        trial.commit("Start").await.unwrap();
        assert!(started.elapsed().as_secs() < 30);
        assert!(trial.push().await.unwrap_err().contains("No configured push destination"));
    }

    #[tokio::test]
    async fn undo_never_loses_a_commit() {
        let trial = Trial::new("work");
        for text in ["one", "two", "three"] {
            trial.write("a", text);
            trial.commit_all(text);
        }
        let old = CommitId { id: trial.git(&["rev-parse", "HEAD~1"]) };
        assert_eq!(undo(trial.project.clone(), old).await.err().unwrap().error, "There is a newer commit.");
        assert_eq!(trial.undo().await.unwrap(), "three");
        assert_eq!((trial.shown().await.as_str(), trial.list().await.commits.len()), ("M a | ", 2));

        // The commit before the latest one is missing, but the latest one is not the first.
        let shallow = trial.root.path().join("shallow");
        git_in(trial.root.path(), &["clone", "-q", "--depth", "1", &format!("file://{}/work", trial.root.path().display()), "shallow"]);
        let project = Arc::new(Project::new(shallow.clone()).unwrap());
        let latest = CommitId { id: git_in(&shallow, &["rev-parse", "HEAD"]) };
        assert!(undo(project, latest).await.err().unwrap().error.contains("nonexistent object"));
        assert_eq!(git_in(&shallow, &["log", "--format=%s"]), "two");

        // A commit can come between the look at the latest one and its undo, so git has to compare it itself.
        let (seen, before) = (trial.git(&["rev-parse", "HEAD"]), trial.git(&["rev-parse", "HEAD~1"]));
        trial.git(&["commit", "-qm", "Of sai"]);
        let args = ["update-ref", "HEAD", &before, &seen];
        assert!(trial.project.repository.change(trial.project.folder(), args, "").await.unwrap_err().error.contains("but expected"));
        assert_eq!(trial.git(&["log", "-1", "--format=%s"]), "Of sai");

        // Without a branch, the first commit has no other place to go back to.
        trial.git(&["checkout", "-q", "--force", "--detach", "HEAD~2"]);
        assert!(trial.undo().await.unwrap_err().contains("HEAD"));
        assert_eq!(trial.git(&["log", "--format=%s"]), "one");
    }

    /// The files of a commit, such as `M a, R new < old`.
    async fn files_of(trial: &Trial, id: &str) -> String {
        let name = |file: &CommitFile| {
            let old = file.old_path.iter().map(|old| format!(" < {old}")).collect::<String>();
            format!("{} {}{old}", file.letter, file.path)
        };
        let files = files(trial.project.clone(), CommitId { id: id.into() }).await;
        files.map_or_else(|failure| failure.error, |files| files.iter().map(name).collect::<Vec<_>>().join(", "))
    }

    async fn sides_of(trial: &Trial, id: &str, path: &str) -> (String, String, String) {
        match file(trial.project.clone(), OfCommit { id: id.into(), path: path.into() }).await {
            Ok(sides) => (sides.before, sides.after, sides.note.unwrap_or_default()),
            Err(failure) => ("error".into(), failure.error, String::new()),
        }
    }

    fn texts(before: &str, after: &str, note: &str) -> (String, String, String) {
        (before.into(), after.into(), note.into())
    }

    #[tokio::test]
    async fn a_commit_has_its_files_before_and_after_it() {
        let trial = Trial::new("work");
        let head = || trial.git(&["rev-parse", "HEAD"]);
        let place = |path: &str| trial.project.folder().join(path);
        let long = "a long text\nthat stays\nas it is\n";
        for (path, text) in [("*", "one\n"), ("gone", "gone\n"), ("sub/old ü", long), ("mode", "x\n"), ("kind", "x\n")] {
            trial.write(path, text);
        }
        trial.write("binary", b"a\0b");
        trial.commit_all("One");
        let first = head();
        assert_eq!(files_of(&trial, &first).await, "A *, A binary, A gone, A kind, A mode, A sub/old ü");
        assert_eq!(sides_of(&trial, &first, "*").await, texts("", "one\n", ""));

        trial.write("*", "one\r\ntwo\r\n");
        trial.write("binary", b"a\0c");
        fs::remove_file(place("gone")).unwrap();
        fs::rename(place("sub/old ü"), place("sub/new")).unwrap();
        fs::set_permissions(place("mode"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_file(place("kind")).unwrap();
        symlink("mode", place("kind")).unwrap();
        init(&place("module"));
        git_in(&place("module"), &["commit", "-q", "--allow-empty", "-m", "Inside"]);
        let inside = git_in(&place("module"), &["rev-parse", "HEAD"]);
        trial.git(&["config", "advice.addEmbeddedRepo", "false"]);
        trial.commit_all("Two");
        let second = head();
        assert_eq!(files_of(&trial, &second).await, "M *, M binary, D gone, T kind, M mode, A module, R sub/new < sub/old ü");
        assert_eq!(sides_of(&trial, &second, "*").await, texts("one\n", "one\r\ntwo\r\n", "The line ends have changed."));
        assert_eq!(sides_of(&trial, &second, "binary").await, texts("error", "binary is a binary file.", ""));
        assert_eq!(sides_of(&trial, &second, "gone").await, texts("gone\n", "", ""));
        assert_eq!(sides_of(&trial, &second, "kind").await, texts("x\n", "mode", ""));
        assert_eq!(sides_of(&trial, &second, "mode").await, texts("x\n", "x\n", "The mode has changed from 100644 to 100755."));
        assert_eq!(sides_of(&trial, &second, "module").await, texts("", &format!("Subproject commit {inside}"), ""));
        assert_eq!(sides_of(&trial, &second, "sub/new").await, texts(long, long, ""));
        assert_eq!(sides_of(&trial, &first, "mode").await, texts("", "x\n", ""));

        // A merge shows what it has brought to the own branch.
        trial.git(&["switch", "-qc", "other", &first]);
        trial.write("theirs", "x\n");
        trial.commit_all("Theirs");
        trial.git(&["switch", "-q", "main"]);
        trial.git(&["merge", "-q", "--no-edit", "other"]);
        assert_eq!(files_of(&trial, &head()).await, "A theirs");
        trial.git(&["commit", "-q", "--allow-empty", "-m", "Empty"]);
        assert_eq!(files_of(&trial, &head()).await, "");
    }

    #[tokio::test]
    async fn only_a_commit_and_its_files_can_be_read() {
        let trial = Trial::new("work/part");
        trial.write("a", "one\n");
        trial.write("../secret", "secret\n");
        trial.git(&["add", "--all", ".."]);
        trial.git(&["commit", "-qm", "One"]);
        trial.git(&["tag", "-am", "A tag", "v1"]);
        let id = trial.git(&["rev-parse", "HEAD"]);
        assert_eq!(files_of(&trial, &id).await, "A a");
        for name in [
            "HEAD",
            "main",
            "--all",
            "",
            &id[..12],
            &trial.git(&["rev-parse", "v1"]),
            &trial.git(&["rev-parse", "HEAD:./a"]),
            &"0".repeat(40),
        ] {
            assert_eq!(files_of(&trial, name).await, "There is no such commit.", "{name}");
        }
        for path in ["../secret", "/etc/passwd", "secret", ""] {
            assert_eq!(sides_of(&trial, &id, path).await, texts("error", &format!("This commit has not changed {path}."), ""));
        }
    }

    #[tokio::test]
    async fn more_commits_follow_the_ones_that_are_shown() {
        let trial = Trial::new("work");
        let commit = |number: usize| trial.git(&["commit", "-q", "--allow-empty", "-m", &number.to_string()]);
        (0..150).for_each(|number| drop(commit(number)));
        git_in(trial.root.path(), &["init", "-q", "--bare", "-b", "main", "remote"]);
        trial.git(&["remote", "add", "origin", &trial.root.path().join("remote").display().to_string()]);
        trial.git(&["push", "-q", "-u", "origin", "HEAD~125:refs/heads/main"]);
        trial.git(&["branch", "-q", "--set-upstream-to=origin/main"]);
        let latest = trial.list().await.commits;
        assert_eq!((latest.len(), &*latest[0].subject, latest[19].is_pushed), (20, "149", false));

        // sai goes on, and the list of the page stays what it is.
        commit(150);
        let more = async |skip: usize| more(trial.project.clone(), More { from: latest[0].id.clone(), skip }).await.unwrap();
        let next = more(20).await;
        assert_eq!((next.len(), &*next[0].subject, &*next[99].subject), (100, "129", "30"));
        assert!(!next[104 - 20 + 15].is_pushed);
        let last = more(120).await;
        let marks: String = last.iter().map(|commit| if commit.is_pushed { '✓' } else { '○' }).collect();
        assert_eq!(marks, "○○○○○".to_string() + &"✓".repeat(25));
        assert!(more(150).await.is_empty());
    }

    #[tokio::test]
    async fn a_commit_of_all_takes_nothing_else_and_leaves_nothing_half_staged() {
        let trial = Trial::new("work/part");
        let all = async |paths: &[&str]| {
            let files = Some(trial.files(paths, false).await.files);
            let message = Message { message: "All".into(), shown: trial.here(), files };
            commit(trial.project.clone(), message).await.map_err(|failure| failure.error)
        };
        for path in ["a", "gone", "../other"] {
            trial.write(path, "one\n");
        }
        trial.git(&["add", "--all", ".."]);
        trial.git(&["commit", "-qm", "One"]);

        trial.write("a", "two\n");
        trial.write("../other", "two\n");
        trial.git(&["add", "../other"]);
        let error = all(&["a"]).await.unwrap_err();
        assert!(error.starts_with("other outside of this folder is staged, so nothing was committed."), "{error}");
        assert_eq!(trial.shown().await, " | M a");
        trial.git(&["reset", "-q"]);

        // git cannot stage one of them.
        fs::remove_file(trial.project.folder().join("gone")).unwrap();
        trial.write("locked", "new\n");
        let locked = trial.project.folder().join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(all(&["a", "gone", "locked"]).await.unwrap_err().contains("Permission denied"));
        assert_eq!(trial.shown().await, " | M a, D gone, U locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o644)).unwrap();
        all(&["a", "gone", "locked"]).await.unwrap();
        assert_eq!(trial.git(&["log", "-1", "--name-only", "--format="]), "part/a\npart/gone\npart/locked");

        // A repository in place of a file.
        fs::remove_file(trial.project.folder().join("a")).unwrap();
        init(&trial.project.folder().join("a"));
        git_in(&trial.project.folder().join("a"), &["commit", "-q", "--allow-empty", "-m", "Own"]);
        assert_eq!(trial.shown().await, " | T a");
        all(&["a"]).await.unwrap();
        assert!(trial.git(&["ls-files", "--stage", "a"]).starts_with("160000 "));
        assert_eq!(trial.shown().await, " | ");
    }

    #[tokio::test]
    async fn a_commit_of_all_takes_exactly_what_was_shown() {
        let trial = Trial::new("work");
        ["a", "gone", "other"].iter().for_each(|path| trial.write(path, "one\n"));
        trial.commit_all("One");
        let all = async |files: Files| {
            let message = Message { message: "All".into(), shown: trial.here(), files: Some(files.files) };
            commit(trial.project.clone(), message).await.map_err(|failure| failure.error)
        };
        trial.write("a", "two\n");
        trial.write("new", "new\n");
        fs::remove_file(trial.project.folder().join("gone")).unwrap();
        let shown = trial.files(&["a", "new", "gone"], false).await;

        // sai has staged something, or has gone on with one of the files. Then nothing is staged either.
        trial.write("other", "by sai\n");
        trial.git(&["add", "other"]);
        let again = trial.files(&["a", "new", "gone"], false).await;
        assert_eq!(all(shown).await.unwrap_err(), "other is staged by now, so nothing was committed.");
        trial.git(&["reset", "-q"]);
        trial.write("gone", "back\n");
        assert_eq!(all(again).await.unwrap_err(), "gone has changed in the meantime, so nothing was done to it.");
        assert_eq!(trial.shown().await, " | M a, M gone, U new, M other");

        // What the list has not shown stays.
        let shown = trial.files(&["a", "gone", "new"], false).await;
        all(shown).await.unwrap();
        assert_eq!(files_of(&trial, &trial.git(&["rev-parse", "HEAD"])).await, "M a, M gone, A new");
        assert_eq!(trial.shown().await, " | M other");

        // A conflict without a merge would be solved by staging.
        trial.git(&["stash", "-q"]);
        trial.write("other", "mine\n");
        trial.commit_all("Mine");
        assert!(trial.fails(&["stash", "pop"]));
        trial.git(&["reset", "-q", "new"]);
        assert_eq!(all(trial.files(&["other"], false).await).await.unwrap_err(), "other has a conflict. Solve and stage it first.");
    }

    #[tokio::test]
    async fn a_commit_takes_no_staged_file_from_outside_the_project() {
        let trial = Trial::new("work/part");
        for path in ["a", "../other"] {
            trial.write(path, "one\n");
        }
        trial.commit_all("One");
        trial.write("a", "two\n");
        trial.write("../other", "two\n");
        trial.git(&["add", "a", "../other"]);
        assert_eq!(trial.shown().await, "M a | ");
        let error = trial.commit("Two").await.unwrap_err();
        assert!(error.starts_with("other outside of this folder is staged, so nothing was committed."), "{error}");
        assert_eq!(trial.git(&["log", "-1", "--format=%s"]), "One");
    }

    #[tokio::test]
    async fn a_commit_has_both_versions_of_a_picture() {
        let trial = Trial::new("work");
        trial.write("a", "one\0");
        trial.write("gone", "gone\0");
        trial.commit_all("First");
        trial.write("a", "two\0");
        trial.write("new", "new\0");
        fs::remove_file(trial.project.folder().join("gone")).unwrap();
        trial.commit_all("Second");
        trial.write("a", "three\0");

        let side = async |commit: &str, path: &str, is_before: bool| {
            let id = trial.git(&["rev-parse", commit]);
            let wanted = SideOfCommit { id, path: path.into(), is_before, known: String::new(), is_wanted: false };
            sent(bytes(trial.project.clone(), wanted).await).await
        };
        let missing = "There is no such version.";
        assert_eq!((side("HEAD", "a", true).await, side("HEAD", "a", false).await), ("one\0".into(), "two\0".into()));
        assert_eq!((side("HEAD", "new", true).await, side("HEAD", "new", false).await), (missing.into(), "new\0".into()));
        assert_eq!((side("HEAD", "gone", true).await, side("HEAD", "gone", false).await), ("gone\0".into(), missing.into()));
        assert_eq!((side("HEAD~1", "a", true).await, side("HEAD~1", "a", false).await), (missing.into(), "one\0".into()));
    }
}
