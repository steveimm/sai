use std::collections::HashSet;
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::Path;
use std::sync::Arc;

use hyper::StatusCode;
use serde::{Deserialize, Serialize};

use crate::files::regular_file;
use crate::web::api::{Failure, Nothing};
use crate::web::git::{ChangedFile, failure, read, read_file};
use crate::web::project::Project;

/// How many of the latest commits the page shows.
const MAX_COMMITS: &str = "20";
/// The same as for the editor, see `files.rs`.
const MAX_BYTES: u64 = 5_000_000;
/// git takes a file with a zero in its first bytes for a binary one.
const HEAD_BYTES: usize = 8000;
/// Without it, git reads `*` in a path as a pattern. Hooks get it too, so commit and push do not have it.
const LITERAL: &str = "--literal-pathspecs";
/// Paths come from the standard input, because there can be more than fit into the arguments of a program.
const PATHS: [&str; 2] = ["--pathspec-from-file=-", "--pathspec-file-nul"];
/// `git clean` takes paths only as arguments.
const MAX_CLEAN: usize = 1000;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Changes {
    /// Null when no branch is checked out.
    branch: Option<String>,
    upstream: Option<String>,
    /// How many commits are not pushed. Null when the branch is not in its upstream yet, so its next push publishes it.
    ahead: Option<usize>,
    behind: usize,
    /// Whether there is a remote repository to push to.
    has_remote: bool,
    /// A merge can be committed when nothing is staged, because all conflicts can end with what was there before.
    is_merging: bool,
    staged: Vec<Change>,
    changed: Vec<Change>,
    /// The latest one comes first.
    commits: Vec<Commit>,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Change {
    path: String,
    /// The name before it was renamed or copied.
    old_path: Option<String>,
    letter: char,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Commit {
    id: String,
    subject: String,
    author: String,
    /// In seconds since 1970.
    time: i64,
    /// Always true without a remote repository.
    is_pushed: bool,
}

#[derive(Deserialize)]
pub struct Paths {
    paths: Vec<String>,
}

#[derive(Deserialize)]
pub struct Message {
    message: String,
}

#[derive(Deserialize)]
pub struct Latest {
    /// The commit that the page shows as the latest one.
    id: String,
}

/// The message of the commit that was undone.
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Undone {
    message: String,
}

#[derive(Deserialize)]
pub struct Side {
    path: String,
    staged: bool,
}

/// A file before and after its change.
#[derive(Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Sides {
    before: String,
    after: String,
}

pub async fn list(project: Arc<Project>, _: Nothing) -> Result<Changes, Failure> {
    let folder = project.folder();
    let state = project.repository.state(folder).await?;
    let (remotes, merge) = tokio::join!(read(folder, &["remote"]), read(folder, &["rev-parse", "--git-path", "MERGE_HEAD"]));
    let has_remote = !remotes?.is_empty();
    // Without an upstream, a commit counts as pushed when any remote branch has it.
    let published = if state.ahead_behind.is_some() { "@{upstream}" } else { "--remotes" };
    let commits = if state.has_commits { commits(folder, has_remote.then_some(published)).await? } else { Vec::new() };

    let side = |staged: bool| {
        let change = |file: &ChangedFile| {
            Some(Change { path: file.path.clone(), old_path: file.old_path(staged).map(String::from), letter: file.letter(staged)? })
        };
        state.files.iter().filter_map(change).collect()
    };
    Ok(Changes {
        staged: side(true),
        changed: side(false),
        branch: state.branch,
        upstream: state.upstream,
        ahead: state.ahead_behind.map(|(ahead, _)| ahead),
        behind: state.ahead_behind.map_or(0, |(_, behind)| behind),
        has_remote,
        is_merging: folder.join(merge?.trim_end_matches('\n')).exists(),
        commits,
    })
}

async fn commits(folder: &Path, published: Option<&str>) -> Result<Vec<Commit>, Failure> {
    let log = ["log", "-z", "--no-show-signature", "--encoding=UTF-8", "--format=%H%n%at%n%an%n%s", "-n", MAX_COMMITS];
    let unpushed = async {
        match published {
            Some(published) => read(folder, &["rev-list", "-n", MAX_COMMITS, "HEAD", "--not", published]).await,
            None => Ok(String::new()),
        }
    };
    let (log, unpushed) = tokio::join!(read(folder, &log), unpushed);
    let unpushed: HashSet<String> = unpushed?.lines().map(String::from).collect();
    let commit = |entry: &str| {
        let mut lines = entry.splitn(4, '\n').map(String::from);
        let (id, time, author, subject) = (lines.next()?, lines.next()?, lines.next()?, lines.next()?);
        Some(Commit { is_pushed: !unpushed.contains(&id), id, subject, author, time: time.parse().ok()? })
    };
    Ok(log?.split('\0').filter_map(commit).collect())
}

/// What the page shows of a file. After its last change is gone, both sides are the same.
pub async fn file(project: Arc<Project>, Side { path, staged }: Side) -> Result<Sides, Failure> {
    let folder = project.folder();
    let files = project.repository.state(folder).await?.files;
    let file = files.into_iter().find(|file| file.path == path).unwrap_or_default();
    let version = async |version: String| {
        if file.is_submodule {
            return read(folder, &["rev-parse", &version]).await.map(|commit| submodule(&commit));
        }
        text(&path, read_file(folder, &version, MAX_BYTES).await?)
    };
    let latest = async || if staged { version(format!(":./{path}")).await } else { on_disk(&project, &path).await };
    let Some(letter) = file.letter(staged) else {
        let text = if staged { latest().await.unwrap_or_default() } else { latest().await? };
        return Ok(Sides { before: text.clone(), after: text });
    };

    let before = async {
        match letter {
            'A' | 'U' => Ok(String::new()),
            // Of a conflict, this is the version of the own branch. There is none when it was deleted there.
            '!' => Ok(version(format!(":2:./{path}")).await.unwrap_or_default()),
            _ => version(format!("{}:./{}", if staged { "HEAD" } else { "" }, file.old_path(staged).unwrap_or(&path))).await,
        }
    };
    let after = async { if letter == 'D' { Ok(String::new()) } else { latest().await } };
    let (before, after) = tokio::try_join!(before, after)?;
    Ok(Sides { before, after })
}

/// As `git diff` shows it.
fn submodule(commit: &str) -> String {
    format!("Subproject commit {commit}")
}

fn text(path: &str, bytes: Vec<u8>) -> Result<String, Failure> {
    let refuse = |status, what: &str| Failure::new(status, format!("{path} is {what}."));
    if bytes.len() as u64 > MAX_BYTES {
        return Err(refuse(StatusCode::PAYLOAD_TOO_LARGE, "larger than 5 MB"));
    }
    if bytes.iter().take(HEAD_BYTES).any(|byte| *byte == 0) {
        return Err(refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, "a binary file"));
    }
    String::from_utf8(bytes).map_err(|_| refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, "not UTF-8"))
}

/// The file as git sees it: of a link the text is where it leads, and a folder is a repository of its own.
async fn on_disk(project: &Arc<Project>, path: &str) -> Result<String, Failure> {
    let parts = Path::new(path);
    let (Some(folder), Some(name)) = (parts.parent().and_then(Path::to_str), parts.file_name()) else {
        return Err(failure(format!("{path} is no file.")));
    };
    let place = project.resolve(folder)?.join(name);
    if place.symlink_metadata().is_ok_and(|metadata| metadata.is_dir()) {
        return read(&place, &["rev-parse", "HEAD"]).await.map(|commit| submodule(&commit));
    }

    let look = move || -> io::Result<Vec<u8>> {
        let metadata = place.symlink_metadata()?;
        if metadata.is_symlink() {
            return Ok(place.read_link()?.into_os_string().into_encoded_bytes());
        }
        regular_file(&place)?;
        let mut bytes = Vec::new();
        File::open(&place)?.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    match tokio::task::spawn_blocking(look).await.expect("a panic ends sai") {
        Ok(bytes) => text(path, bytes),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(failure(format!("Cannot read {path}: {error}"))),
    }
}

/// The files of a list on the page that are still in this list.
async fn chosen(project: &Project, Paths { paths }: Paths, staged: bool) -> Result<Vec<ChangedFile>, Failure> {
    let paths: HashSet<String> = paths.into_iter().collect();
    let files = project.repository.state(project.folder()).await?.files;
    Ok(files.into_iter().filter(|file| file.letter(staged).is_some() && paths.contains(&file.path)).collect())
}

/// Runs a git that changes these files. A renamed one has two paths.
async fn change(project: &Project, args: &[&str], files: &[ChangedFile], staged: bool) -> Result<(), Failure> {
    if files.is_empty() {
        return Ok(());
    }
    let paths: Vec<&str> = files.iter().flat_map(|file| [Some(&*file.path), file.old_path(staged)]).flatten().collect();
    project.repository.change(project.folder(), &[&[LITERAL], args, &PATHS].concat(), &paths.join("\0")).await
}

pub async fn stage(project: Arc<Project>, paths: Paths) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    let files = chosen(&project, paths, false).await?;
    change(&project, &["add", "--all"], &files, false).await
}

/// `git restore --staged` does the same, but not before the first commit.
pub async fn unstage(project: Arc<Project>, paths: Paths) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    let files = chosen(&project, paths, true).await?;
    change(&project, &["reset", "--quiet"], &files, true).await
}

pub async fn discard(project: Arc<Project>, paths: Paths) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    let files = chosen(&project, paths, false).await?;
    let (untracked, tracked): (Vec<_>, Vec<_>) = files.into_iter().partition(|file| file.changed == Some('U'));
    change(&project, &["restore"], &tracked, false).await?;

    let paths: Vec<&str> = untracked.iter().map(|file| &*file.path).collect();
    for paths in paths.chunks(MAX_CLEAN) {
        project.repository.change(project.folder(), &[&[LITERAL, "clean", "--force", "--quiet", "--"], paths].concat(), "").await?;
    }
    match paths.iter().find(|path| project.folder().join(path).is_dir()) {
        Some(path) => Err(failure(format!("{path} is a repository of its own, so git does not delete it."))),
        None => Ok(()),
    }
}

pub async fn commit(project: Arc<Project>, Message { message }: Message) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    project.repository.change(project.folder(), &["commit", "--quiet", "--file=-"], &message).await
}

/// Removes the latest commit and keeps its changes staged.
pub async fn undo(project: Arc<Project>, Latest { id }: Latest) -> Result<Undone, Failure> {
    let _index = project.repository.index.lock().await;
    let (folder, repository) = (project.folder(), &project.repository);
    if read(folder, &["rev-parse", "HEAD"]).await?.trim_end() != id {
        return Err(Failure::new(StatusCode::CONFLICT, "There is a newer commit."));
    }

    let commit = read(folder, &["cat-file", "commit", "HEAD"]).await?;
    let (header, message) = commit.split_once("\n\n").unwrap_or((&commit, ""));
    // Only the commit itself says for certain that it is the first one, because a shallow clone has no more than its latest ones.
    if header.lines().any(|line| line.starts_with("parent ")) {
        repository.change(folder, &["reset", "--quiet", "--soft", "HEAD~1"], "").await?;
    } else {
        let branch = read(folder, &["symbolic-ref", "HEAD"]).await?;
        repository.change(folder, &["update-ref", "-d", branch.trim_end()], "").await?;
    }
    Ok(Undone { message: message.trim_end().into() })
}

/// The first push of a branch sets its upstream.
pub async fn push(project: Arc<Project>, _: Nothing) -> Result<(), Failure> {
    project.repository.change(project.folder(), &["-c", "push.autoSetupRemote=true", "push"], "").await
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::Command;

    use super::*;
    use crate::files::TemporaryFolder;

    fn git_in(folder: &Path, args: &[&str]) -> String {
        let output = Command::new("git").args(args).current_dir(folder).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim_end().into()
    }

    fn init(folder: &Path) {
        fs::create_dir_all(folder).unwrap();
        git_in(folder, &["init", "-q", "-b", "main"]);
        for (name, value) in [("user.name", "Ann"), ("user.email", "a@a"), ("commit.gpgsign", "false"), ("core.hooksPath", ".git/hooks")] {
            git_in(folder, &["config", name, value]);
        }
    }

    /// A repository in the folder `work`, with a project in it.
    struct Trial {
        root: TemporaryFolder,
        project: Arc<Project>,
    }

    impl Trial {
        fn new(project: &str) -> Self {
            let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
            init(&root.path().join("work"));
            fs::create_dir_all(root.path().join(project)).unwrap();
            let project = Arc::new(Project::new(root.path().join(project)).unwrap());
            Self { root, project }
        }

        fn git(&self, args: &[&str]) -> String {
            git_in(self.project.folder(), args)
        }

        fn write(&self, path: &str, text: impl AsRef<[u8]>) {
            let path = self.project.folder().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn commit_all(&self, message: &str) {
            self.git(&["add", "--all"]);
            self.git(&["commit", "-qm", message]);
        }

        fn hook(&self, name: &str, script: &str) {
            let path = self.root.path().join("work/.git/hooks").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }

        async fn list(&self) -> Changes {
            list(self.project.clone(), Nothing {}).await.unwrap()
        }

        /// The staged files and the changed ones, such as `M a, R b < c | U d`.
        async fn shown(&self) -> String {
            let changes = self.list().await;
            let name = |change: &Change| {
                let old = change.old_path.iter().map(|old| format!(" < {old}")).collect::<String>();
                format!("{} {}{old}", change.letter, change.path)
            };
            [changes.staged, changes.changed].map(|files| files.iter().map(name).collect::<Vec<_>>().join(", ")).join(" | ")
        }

        fn paths(&self, paths: &[&str]) -> (Arc<Project>, Paths) {
            (self.project.clone(), Paths { paths: paths.iter().map(|path| path.to_string()).collect() })
        }

        async fn stage(&self, paths: &[&str]) {
            let (project, paths) = self.paths(paths);
            stage(project, paths).await.unwrap();
        }

        async fn unstage(&self, paths: &[&str]) {
            let (project, paths) = self.paths(paths);
            unstage(project, paths).await.unwrap();
        }

        async fn discard(&self, paths: &[&str]) -> Result<(), String> {
            let (project, paths) = self.paths(paths);
            discard(project, paths).await.map_err(|failure| failure.error)
        }

        async fn commit(&self, message: &str) -> Result<(), String> {
            commit(self.project.clone(), Message { message: message.into() }).await.map_err(|failure| failure.error)
        }

        async fn undo(&self) -> Result<String, String> {
            let latest = Latest { id: self.git(&["rev-parse", "HEAD"]) };
            undo(self.project.clone(), latest).await.map(|undone| undone.message).map_err(|failure| failure.error)
        }

        async fn push(&self) -> Result<(), String> {
            push(self.project.clone(), Nothing {}).await.map_err(|failure| failure.error)
        }

        /// The text before and after a change, or why there is none.
        async fn sides(&self, path: &str, staged: bool) -> (String, String) {
            match file(self.project.clone(), Side { path: path.into(), staged }).await {
                Ok(sides) => (sides.before, sides.after),
                Err(failure) => ("error".into(), failure.error),
            }
        }
    }

    fn sides(before: &str, after: &str) -> (String, String) {
        (before.into(), after.into())
    }

    #[tokio::test]
    async fn a_new_repository_goes_to_its_first_commit_and_back() {
        let trial = Trial::new("work");
        let names = ["*", "-A", ":(glob)**", "a \"b\" 'c'\n", "über/é.txt"];
        names.iter().for_each(|name| trial.write(name, "one\n"));
        let all = names.map(|name| format!("U {name}")).join(", ");
        assert_eq!(trial.shown().await, format!(" | {all}"));

        // No name is a pattern or an option.
        trial.stage(&["*"]).await;
        trial.stage(&["-A"]).await;
        assert_eq!(trial.shown().await, format!("A *, A -A | {}", all.replace("U *, U -A, ", "")));
        trial.stage(&names).await;
        trial.unstage(&["*", ":(glob)**"]).await;
        assert_eq!(trial.shown().await, format!("A -A, A {}, A {} | U *, U :(glob)**", names[3], names[4]));
        assert_eq!(trial.sides(names[3], true).await, sides("", "one\n"));

        trial.commit("Start\n\n# No comment\n").await.unwrap();
        let changes = trial.list().await;
        let commit = &changes.commits[0];
        assert_eq!((&*commit.subject, &*commit.author, commit.is_pushed, changes.has_remote), ("Start", "Ann", true, false));
        assert_eq!(trial.undo().await.unwrap(), "Start\n\n# No comment");
        let changes = trial.list().await;
        assert_eq!((changes.branch.as_deref(), changes.commits.len(), changes.staged.len()), (Some("main"), 0, 3));
    }

    #[tokio::test]
    async fn a_change_to_a_staged_file_shows_up_again() {
        let trial = Trial::new("work");
        trial.write("a", "one\n");
        trial.write("gone", "gone\n");
        trial.write("old", "a long text that stays as it is\n");
        trial.commit_all("Start");

        trial.write("a", "two\n");
        trial.stage(&["a"]).await;
        assert_eq!(trial.shown().await, "M a | ");
        // The tab with the change can still be open.
        assert_eq!(trial.sides("a", false).await, sides("two\n", "two\n"));
        trial.write("a", "three\n");
        fs::remove_file(trial.project.folder().join("gone")).unwrap();
        trial.git(&["mv", "old", "new"]);
        assert_eq!(trial.shown().await, "M a, R new < old | M a, D gone");
        assert_eq!(trial.sides("a", true).await, sides("one\n", "two\n"));
        assert_eq!(trial.sides("a", false).await, sides("two\n", "three\n"));
        assert_eq!(trial.sides("gone", false).await, sides("gone\n", ""));
        let text = "a long text that stays as it is\n";
        assert_eq!(trial.sides("new", true).await, sides(text, text));

        // It goes back to what is staged, and what is not in the list stays.
        trial.discard(&["a", "gone", "new"]).await.unwrap();
        assert_eq!(trial.shown().await, "M a, R new < old | ");
        trial.unstage(&["new"]).await;
        assert_eq!(trial.shown().await, "M a | U new, D old");
    }

    #[tokio::test]
    async fn discard_deletes_what_is_untracked_but_no_repository() {
        let trial = Trial::new("work");
        trial.write(".gitignore", "*.log\n");
        trial.write("other", "kept\n");
        trial.commit_all("Start");
        trial.write("new/a", "");
        trial.write("new/b", "");
        trial.write("new/c.log", "");
        symlink("../other", trial.project.folder().join("new/link")).unwrap();
        init(&trial.project.folder().join("nested"));
        git_in(&trial.project.folder().join("nested"), &["commit", "-q", "--allow-empty", "-m", "Work"]);
        assert_eq!(trial.shown().await, " | U nested, U new/a, U new/b, U new/link");
        assert_eq!(trial.sides("new/link", false).await, sides("", "../other"));

        let error = trial.discard(&["nested", "new/a", "new/link"]).await.unwrap_err();
        assert_eq!(error, "nested is a repository of its own, so git does not delete it.");
        assert_eq!(trial.shown().await, " | U nested, U new/b");
        assert!(trial.project.folder().join("new/c.log").exists() && trial.project.folder().join("other").exists());
    }

    #[tokio::test]
    async fn a_project_can_be_a_part_of_a_repository() {
        let trial = Trial::new("work/a b/part");
        trial.write("in/old", "a long text that stays as it is\n");
        trial.write("../out", "one\n");
        trial.commit_all("Start");
        trial.git(&["mv", "in/old", "in/new"]);
        trial.write("../out", "two\n");
        trial.write("more", "");
        assert_eq!(trial.shown().await, "R in/new < in/old | U more");
        assert_eq!(trial.sides("in/new", true).await.0, "a long text that stays as it is\n");

        trial.unstage(&["in/new"]).await;
        assert_eq!(trial.shown().await, " | U in/new, D in/old, U more");
        trial.stage(&["in/new", "in/old"]).await;
        trial.discard(&["more", "../out"]).await.unwrap();
        assert_eq!(trial.shown().await, "R in/new < in/old | ");
        assert!(trial.git(&["status", "--porcelain", "../out"]).contains("M "));
        assert!(trial.sides("../out", false).await.1.contains("outside of this project"));
    }

    #[tokio::test]
    async fn a_conflict_is_solved_by_staging() {
        let trial = Trial::new("work");
        trial.write("a", "base\n");
        trial.write("b", "base\n");
        trial.commit_all("Start");
        trial.git(&["switch", "-qc", "other"]);
        trial.write("a", "theirs\n");
        trial.write("b", "theirs\n");
        trial.commit_all("Theirs");
        trial.git(&["switch", "-q", "main"]);
        trial.write("a", "ours\n");
        fs::remove_file(trial.project.folder().join("b")).unwrap();
        trial.commit_all("Ours");
        assert!(!Command::new("git").args(["merge", "-q", "other"]).current_dir(trial.project.folder()).output().unwrap().status.success());

        assert_eq!(trial.shown().await, " | ! a, ! b");
        let (before, after) = trial.sides("a", false).await;
        assert!(before == "ours\n" && after.contains("<<<<<<<"), "{after}");
        assert_eq!(trial.sides("b", false).await, sides("", "theirs\n"));

        // With the own version of both files, nothing is staged, and the merge can still be committed.
        trial.write("a", "ours\n");
        fs::remove_file(trial.project.folder().join("b")).unwrap();
        trial.stage(&["a", "b"]).await;
        assert_eq!((trial.shown().await.as_str(), trial.list().await.is_merging), (" | ", true));
        trial.commit("Merge").await.unwrap();
        assert!(!trial.list().await.is_merging);
        assert_eq!(trial.undo().await.unwrap(), "Merge");
        assert_eq!(trial.list().await.commits[0].subject, "Ours");
    }

    #[tokio::test]
    async fn only_text_has_two_sides() {
        let trial = Trial::new("work");
        init(&trial.project.folder().join("module"));
        let module = trial.project.folder().join("module");
        git_in(&module, &["commit", "-q", "--allow-empty", "-m", "One"]);
        let first = git_in(&module, &["rev-parse", "HEAD"]);
        trial.write("binary", b"a\0b");
        trial.write("latin", b"caf\xe9\n");
        trial.write("large", "");
        trial.write("windows", "one\r\n");
        trial.git(&["-c", "advice.addEmbeddedRepo=false", "add", "."]);
        trial.git(&["commit", "-qm", "Start"]);

        git_in(&module, &["commit", "-q", "--allow-empty", "-m", "Two"]);
        let second = git_in(&module, &["rev-parse", "HEAD"]);
        trial.write("binary", b"a\0c");
        trial.write("latin", "café\n");
        trial.write("large", "a".repeat(MAX_BYTES as usize + 1));
        trial.write("windows", "one\n");
        assert_eq!(trial.shown().await, " | M binary, M large, M latin, M module, M windows");
        for (path, reason) in [("binary", "a binary file"), ("large", "larger than 5 MB"), ("latin", "not UTF-8")] {
            assert_eq!(trial.sides(path, false).await, sides("error", &format!("{path} is {reason}.")));
        }
        assert_eq!(trial.sides("windows", false).await, sides("one\r\n", "one\n"));
        let commit = |id: &str| format!("Subproject commit {id}\n");
        assert_eq!(trial.sides("module", false).await, (commit(&first), commit(&second)));
        trial.stage(&["module"]).await;
        assert_eq!(trial.sides("module", true).await, (commit(&first), commit(&second)));

        // The filters of git give the text as it is on disk.
        trial.write(".gitattributes", "windows text eol=crlf\n");
        trial.git(&["add", "windows"]);
        trial.write("windows", "two\r\n");
        assert_eq!(trial.sides("windows", false).await, sides("one\r\n", "two\r\n"));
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

        fs::remove_dir_all(trial.project.folder().join(".git")).unwrap();
        let failure = list(trial.project.clone(), Nothing {}).await.err().unwrap();
        assert!(failure.error.contains("not a git repository"), "{failure:?}");
    }

    #[tokio::test]
    async fn the_first_push_sets_the_upstream() {
        let trial = Trial::new("work");
        let remote = trial.root.path().join("remote");
        git_in(trial.root.path(), &["init", "-q", "--bare", "-b", "main", "remote"]);
        trial.git(&["remote", "add", "elsewhere", &remote.display().to_string()]);
        trial.write("a", "one\n");
        trial.commit_all("One");
        let pushed = async || {
            let changes = trial.list().await;
            let marks = changes.commits.iter().map(|commit| if commit.is_pushed { '✓' } else { '○' }).collect::<String>();
            (changes.upstream.unwrap_or_default(), changes.ahead, changes.behind, marks)
        };
        assert_eq!(pushed().await, (String::new(), None, 0, "○".into()));
        trial.push().await.unwrap();
        let main = String::from("elsewhere/main");
        assert_eq!(pushed().await, (main.clone(), Some(0), 0, "✓".into()));

        trial.write("a", "two\n");
        trial.commit_all("Two");
        assert_eq!(pushed().await, (main.clone(), Some(1), 0, "○✓".into()));
        // A new branch has the commits of others too.
        trial.git(&["switch", "-qc", "feature"]);
        assert_eq!(pushed().await, (String::new(), None, 0, "○✓".into()));
        trial.git(&["switch", "-q", "main"]);

        // Somebody else was faster.
        git_in(trial.root.path(), &["clone", "-q", "remote", "other"]);
        let other = trial.root.path().join("other");
        git_in(&other, &["-c", "user.name=b", "-c", "user.email=b@b", "commit", "-q", "--allow-empty", "-m", "Other"]);
        git_in(&other, &["push", "-q"]);
        let error = trial.push().await.unwrap_err();
        assert!(error.contains("[rejected]") && error.contains("git pull"), "{error}");
        trial.git(&["fetch", "-q"]);
        assert_eq!(pushed().await, (main, Some(1), 1, "○✓".into()));

        trial.git(&["checkout", "-q", "--detach"]);
        assert_eq!(trial.list().await.branch, None);
        assert!(trial.push().await.unwrap_err().contains("not currently on a branch"));
    }

    #[tokio::test]
    async fn undo_never_loses_a_commit() {
        let trial = Trial::new("work");
        for text in ["one", "two", "three"] {
            trial.write("a", text);
            trial.commit_all(text);
        }
        let old = Latest { id: trial.git(&["rev-parse", "HEAD~1"]) };
        assert_eq!(undo(trial.project.clone(), old).await.err().unwrap().error, "There is a newer commit.");
        assert_eq!(trial.undo().await.unwrap(), "three");
        assert_eq!((trial.shown().await.as_str(), trial.list().await.commits.len()), ("M a | ", 2));

        // The commit before the latest one is missing, but the latest one is not the first.
        let shallow = trial.root.path().join("shallow");
        git_in(trial.root.path(), &["clone", "-q", "--depth", "1", &format!("file://{}/work", trial.root.path().display()), "shallow"]);
        let project = Arc::new(Project::new(shallow.clone()).unwrap());
        let latest = Latest { id: git_in(&shallow, &["rev-parse", "HEAD"]) };
        assert!(undo(project, latest).await.err().unwrap().error.contains("HEAD~1"));
        assert_eq!(git_in(&shallow, &["log", "--format=%s"]), "two");

        // Without a branch, the first commit has no other place to go back to.
        trial.git(&["checkout", "-q", "--force", "--detach", "HEAD~1"]);
        assert!(trial.undo().await.unwrap_err().contains("HEAD"));
        assert_eq!(trial.git(&["log", "--format=%s"]), "one");
    }
}
