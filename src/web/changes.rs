use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hyper::StatusCode;
use serde::{Deserialize, Serialize};

use crate::files::regular_file;
use crate::web::api::{Failure, Nothing};
use crate::web::git::{ChangedFile, failure, read, read_file, shown};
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
    /// What has changed besides the text.
    note: Option<String>,
}

pub async fn list(project: Arc<Project>, _: Nothing) -> Result<Changes, Failure> {
    let folder = project.folder();
    let state = project.repository.state(folder).await?;
    let has_remote = !read(folder, ["remote"]).await?.is_empty();
    // Without an upstream, a commit counts as pushed when any remote branch has it.
    let published = if state.ahead_behind.is_some() { "@{upstream}" } else { "--remotes" };
    let commits = if state.has_commits { commits(folder, has_remote.then_some(published)).await? } else { Vec::new() };

    let side = |staged: bool| {
        let change = |file: &ChangedFile| {
            Some(Change { path: file.name(), old_path: file.old_path(staged).map(shown), letter: file.letter(staged)? })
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
        is_merging: state.is_merging,
        commits,
    })
}

async fn commits(folder: &Path, published: Option<&str>) -> Result<Vec<Commit>, Failure> {
    let log = ["log", "-z", "--no-show-signature", "--encoding=UTF-8", "--format=%H%n%at%n%an%n%s", "-n", MAX_COMMITS];
    let unpushed = async {
        match published {
            Some(published) => read(folder, ["rev-list", "-n", MAX_COMMITS, "HEAD", "--not", published]).await,
            None => Ok(String::new()),
        }
    };
    let (log, unpushed) = tokio::join!(read(folder, log), unpushed);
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
    let file = match files.into_iter().find(|file| file.name() == path) {
        Some(file) => file,
        None => {
            project.resolve(&path)?;
            ChangedFile { path: path.into(), ..ChangedFile::default() }
        }
    };
    let version_of = |name: &str, path: &Path| {
        let mut version = OsString::from(name);
        version.push(":./");
        version.push(path);
        version
    };
    let version = async |name: &str, path: &Path| {
        let version = version_of(name, path);
        if file.is_submodule {
            return read(folder, [OsStr::new("rev-parse"), &version]).await.map(|commit| submodule(&commit));
        }
        text(path, read_file(folder, &version, MAX_BYTES).await?)
    };
    let latest = async || if staged { version("", &file.path).await } else { on_disk(&project, &file.path).await };
    let Some(letter) = file.letter(staged) else {
        let text = if staged { latest().await.unwrap_or_default() } else { latest().await? };
        return Ok(Sides { before: text.clone(), after: text, note: None });
    };

    let before = async {
        match letter {
            'A' | 'U' => Ok(String::new()),
            // Of a conflict, this is the version of the own branch. There is none when it was deleted there.
            '!' => Ok(version(":2", &file.path).await.unwrap_or_default()),
            _ => version(if staged { "HEAD" } else { "" }, file.old_path(staged).unwrap_or(&file.path)).await,
        }
    };
    let after = async { if letter == 'D' { Ok(String::new()) } else { latest().await } };
    let (before, after) = tokio::try_join!(before, after)?;

    let mut notes: Vec<_> =
        file.new_mode(staged).map(|(old, new)| format!("The mode has changed from {old} to {new}.")).into_iter().collect();
    let (old_ends, new_ends) = (line_ends(&before), line_ends(&after));
    if old_ends != new_ends && old_ends.contains(&true) && new_ends.contains(&true) {
        // When git writes other line ends than it stores, it ignores those of the file.
        let version = version_of("", &file.path);
        let is_converted = !staged && read(folder, [OsStr::new("cat-file"), OsStr::new("blob"), &version]).await? != before;
        notes.extend((!is_converted).then(|| "The line ends have changed.".into()));
    }
    Ok(Sides { before, after, note: (!notes.is_empty()).then(|| notes.join(" ")) })
}

/// Which kinds of line ends a text has: CRLF, LF and CR. The page shows all of them the same.
fn line_ends(text: &str) -> [bool; 3] {
    let pairs = text.matches("\r\n").count();
    [pairs > 0, text.matches('\n').count() > pairs, text.matches('\r').count() > pairs]
}

/// As `git diff` shows it.
fn submodule(commit: &str) -> String {
    format!("Subproject commit {commit}")
}

fn text(path: &Path, bytes: Vec<u8>) -> Result<String, Failure> {
    let refuse = |status, what: &str| Failure::new(status, format!("{} is {what}.", shown(path)));
    if bytes.len() as u64 > MAX_BYTES {
        return Err(refuse(StatusCode::PAYLOAD_TOO_LARGE, "larger than 5 MB"));
    }
    if bytes.iter().take(HEAD_BYTES).any(|byte| *byte == 0) {
        return Err(refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, "a binary file"));
    }
    String::from_utf8(bytes).map_err(|_| refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, "not UTF-8"))
}

/// The file as git sees it: of a link the text is where it leads, and a folder is a repository of its own.
async fn on_disk(project: &Arc<Project>, path: &Path) -> Result<String, Failure> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(failure(format!("{} is no file.", shown(path))));
    };
    let place = project.resolve(folder)?.join(name);
    if place.symlink_metadata().is_ok_and(|metadata| metadata.is_dir()) {
        return read(&place, ["rev-parse", "HEAD"]).await.map(|commit| submodule(&commit));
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
        Err(error) => Err(failure(format!("Cannot read {}: {error}", shown(path)))),
    }
}

/// The files of a list on the page that are still in this list.
async fn chosen(project: &Project, Paths { paths }: Paths, staged: bool) -> Result<Vec<ChangedFile>, Failure> {
    let paths: HashSet<String> = paths.into_iter().collect();
    let files = project.repository.state(project.folder()).await?.files;
    Ok(files.into_iter().filter(|file| file.letter(staged).is_some() && paths.contains(&file.name())).collect())
}

/// Runs a git that changes these paths.
async fn change<'a>(project: &Project, args: &[&str], paths: impl IntoIterator<Item = &'a Path>) -> Result<(), Failure> {
    let paths: Vec<&[u8]> = paths.into_iter().map(|path| path.as_os_str().as_bytes()).collect();
    if paths.is_empty() {
        return Ok(());
    }
    project.repository.change(project.folder(), [&[LITERAL], args, &PATHS].concat(), paths.join(&0)).await
}

pub async fn stage(project: Arc<Project>, paths: Paths) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    let files = chosen(&project, paths, false).await?;
    change(&project, &["add", "--all"], files.iter().flat_map(|file| file.paths(false))).await?;
    match files.iter().find(|file| file.changed == Some('M') && file.is_submodule && !file.has_new_commit) {
        Some(file) => Err(failure(format!("{} is a repository of its own, so its changes have to be committed there.", file.name()))),
        None => Ok(()),
    }
}

/// `git restore --staged` does the same, but not before the first commit.
pub async fn unstage(project: Arc<Project>, paths: Paths) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    let files = chosen(&project, paths, true).await?;
    change(&project, &["reset", "--quiet"], files.iter().flat_map(|file| file.paths(true))).await
}

/// Goes on without the files that cannot be discarded, and names one of them at the end.
pub async fn discard(project: Arc<Project>, paths: Paths) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    let (mut new, mut back, mut problem) = (Vec::new(), Vec::new(), None);
    for file in chosen(&project, paths, false).await? {
        match file.changed {
            Some('!') => problem = Some(format!("{} has a conflict, so there is no single version to go back to.", file.name())),
            _ if file.is_submodule => problem = Some(format!("{} is a repository of its own, so git does not change it.", file.name())),
            // After `git add --intent-to-add`, git knows only the name, and restoring would empty the file.
            Some('A' | 'R' | 'C' | 'U') => {
                back.extend(file.paths(false).skip(1).map(Path::to_path_buf));
                new.push(file);
            }
            _ => back.push(file.path),
        }
    }

    let known = new.iter().filter(|file| file.changed != Some('U'));
    change(&project, &["reset", "--quiet"], known.map(|file| &*file.path)).await?;
    for files in new.chunks(MAX_CLEAN) {
        let args = [LITERAL, "clean", "--force", "--quiet", "--"].map(OsStr::new);
        let args = args.into_iter().chain(files.iter().map(|file| file.path.as_os_str()));
        project.repository.change(project.folder(), args, "").await?;
    }

    let folder = project.folder().to_path_buf();
    let look = move || {
        let kept = new.iter().find(|file| folder.join(&file.path).is_dir());
        let kept = kept.map(|file| format!("{} is a repository of its own, so git does not delete it.", file.name()));
        let (taken, back): (Vec<_>, Vec<_>) = back.into_iter().partition(|path| is_taken(&folder, path));
        let taken = taken.first().map(|path| format!("Something else is at the place of {} now, and git would delete it.", shown(path)));
        (back, kept.or(taken))
    };
    let (back, other_problem) = tokio::task::spawn_blocking(look).await.expect("a panic ends sai");
    change(&project, &["restore"], back.iter().map(PathBuf::as_path)).await?;
    problem.or(other_problem).map_or(Ok(()), |problem| Err(failure(problem)))
}

/// Whether git would have to delete something else to bring this file back: files in a folder with its name, or a file in place of its folder.
fn is_taken(project: &Path, path: &Path) -> bool {
    fn has_files(folder: &Path) -> bool {
        // What cannot be read counts as a file.
        let is_folder = |entry: &fs::DirEntry| entry.file_type().is_ok_and(|kind| kind.is_dir());
        let has_file = |entry: io::Result<fs::DirEntry>| entry.map_or(true, |entry| !is_folder(&entry) || has_files(&entry.path()));
        fs::read_dir(folder).map_or(true, |mut entries| entries.any(has_file))
    }
    let kind = |path: &Path| project.join(path).symlink_metadata().ok().map(|metadata| metadata.file_type());
    let mut folders = path.ancestors().skip(1);
    let place = project.join(path);
    folders.any(|folder| kind(folder).is_some_and(|kind| !kind.is_dir()))
        || (kind(path).is_some_and(|kind| kind.is_dir()) && has_files(&place))
}

pub async fn commit(project: Arc<Project>, Message { message }: Message) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    project.repository.change(project.folder(), ["commit", "--quiet", "--file=-"], &message).await
}

/// Removes the latest commit and keeps its changes staged.
pub async fn undo(project: Arc<Project>, Latest { id }: Latest) -> Result<Undone, Failure> {
    let _index = project.repository.index.lock().await;
    let (folder, repository) = (project.folder(), &project.repository);
    let newer = async || read(folder, ["rev-parse", "HEAD"]).await.map(|latest| latest.trim_end() != id);
    let refuse = |reason: &str| Failure::new(StatusCode::CONFLICT, reason);
    if newer().await? {
        return Err(refuse("There is a newer commit."));
    }
    if read(folder, ["rev-parse", "--verify", "MERGE_HEAD"]).await.is_ok() {
        return Err(refuse("A merge is not finished yet."));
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
        undone => undone.map(|()| Undone { message: message.trim_end().into() }),
    }
}

/// The first push of a branch sets its upstream.
pub async fn push(project: Arc<Project>, _: Nothing) -> Result<(), Failure> {
    project.repository.change(project.folder(), ["-c", "push.autoSetupRemote=true", "push"], "").await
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

    /// Long enough for git to see where it was copied or moved to.
    const LONG: &str = "a long text\nthat stays\nas it is\n";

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
    async fn the_source_of_a_copy_keeps_its_changes() {
        let trial = Trial::new("work");
        trial.git(&["config", "diff.renames", "copies"]);
        trial.write("a", LONG);
        trial.commit_all("Start");
        trial.write("b", LONG);
        trial.write("a", format!("{LONG}staged\n"));
        trial.git(&["add", "--all"]);
        trial.write("a", format!("{LONG}later\n"));
        assert_eq!(trial.shown().await, "M a, C b < a | M a");
        assert_eq!(trial.sides("b", true).await, sides(LONG, LONG));
        trial.unstage(&["b"]).await;
        assert!(trial.git(&["show", ":a"]).ends_with("staged"));

        trial.unstage(&["a"]).await;
        trial.git(&["add", "--intent-to-add", "b"]);
        assert_eq!(trial.shown().await, " | M a, C b < a");
        trial.stage(&["b"]).await;
        assert_eq!(trial.shown().await, "A b | M a");
        trial.unstage(&["b"]).await;
        trial.git(&["add", "--intent-to-add", "b"]);
        trial.discard(&["b"]).await.unwrap();
        assert_eq!(trial.shown().await, " | M a");
        assert!(fs::read_to_string(trial.project.folder().join("a")).unwrap().ends_with("later\n"));
    }

    #[tokio::test]
    async fn discard_takes_back_an_intent_to_add() {
        let trial = Trial::new("work");
        trial.write("a", LONG);
        trial.commit_all("Start");
        trial.write("new", "text\n");
        fs::rename(trial.project.folder().join("a"), trial.project.folder().join("moved")).unwrap();
        trial.git(&["add", "--intent-to-add", "new", "moved"]);
        assert_eq!(trial.shown().await, " | R moved < a, A new");
        trial.discard(&["new"]).await.unwrap();
        assert_eq!(trial.shown().await, " | R moved < a");
        trial.discard(&["moved"]).await.unwrap();
        assert_eq!(trial.shown().await, " | ");
        assert_eq!(fs::read_to_string(trial.project.folder().join("a")).unwrap(), LONG);
    }

    #[tokio::test]
    async fn discard_deletes_nothing_that_has_taken_the_place_of_a_file() {
        let trial = Trial::new("work");
        trial.write(".gitignore", "*.log\n");
        ["x", "y/a", "z", "kept"].iter().for_each(|path| trial.write(path, "old\n"));
        trial.commit_all("Start");
        let place = |path: &str| trial.project.folder().join(path);
        ["x", "z"].iter().for_each(|path| fs::remove_file(place(path)).unwrap());
        fs::remove_dir_all(place("y")).unwrap();
        trial.write("x/ignored.log", "mine\n");
        trial.write("y", "mine\n");
        trial.write("z/deep/new", "mine\n");
        trial.write("kept", "new\n");

        let taken = |path: &str| format!("Something else is at the place of {path} now, and git would delete it.");
        assert_eq!(trial.discard(&["x"]).await.unwrap_err(), taken("x"));
        assert_eq!(trial.discard(&["y/a"]).await.unwrap_err(), taken("y/a"));
        assert_eq!(trial.discard(&["z"]).await.unwrap_err(), taken("z"));
        assert!(place("x/ignored.log").exists() && place("y").is_file() && place("z/deep/new").exists());

        // What was chosen too is no obstacle, and the files without a problem go back.
        assert_eq!(trial.discard(&["x", "y", "y/a", "z", "z/deep/new", "kept"]).await.unwrap_err(), taken("x"));
        assert_eq!(trial.shown().await, " | D x");
        assert!(place("x/ignored.log").exists());
    }

    #[tokio::test]
    async fn a_name_that_is_not_utf_8_is_a_name_like_any_other() {
        use std::os::unix::ffi::OsStrExt;
        let trial = Trial::new("work");
        let names: [&[u8]; 2] = [b"caf\xe9", b"caf\xe8"];
        let place = |name: &[u8]| trial.project.folder().join(OsStr::from_bytes(name));
        // Some file systems refuse such a name.
        if fs::write(place(names[0]), "one\n").is_err() {
            return;
        }
        fs::write(place(names[1]), "two\n").unwrap();
        assert_eq!(trial.shown().await, r" | U caf\xe8, U caf\xe9");
        assert_eq!(trial.sides(r"caf\xe9", false).await, sides("", "one\n"));
        trial.stage(&[r"caf\xe9"]).await;
        assert_eq!(trial.shown().await, r"A caf\xe9 | U caf\xe8");
        assert_eq!(trial.sides(r"caf\xe9", true).await, sides("", "one\n"));
        trial.discard(&[r"caf\xe8"]).await.unwrap();
        assert!(!place(names[1]).exists() && place(names[0]).exists());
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
        assert!(trial.sides("../out", true).await.1.contains("outside of this project"));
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
        // Committed again, it would have one parent, and the other branch would not count as merged.
        assert_eq!(trial.undo().await.unwrap_err(), "The latest commit is a merge.");

        trial.git(&["switch", "-qc", "third", "HEAD~1"]);
        trial.git(&["merge", "-q", "--no-commit", "-s", "ours", "other"]);
        assert_eq!(trial.undo().await.unwrap_err(), "A merge is not finished yet.");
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
        let large = "a".repeat(MAX_BYTES as usize + 1);
        trial.write("large", &large);
        trial.write("windows", "one\n");
        assert_eq!(trial.shown().await, " | M binary, M large, M latin, M module, M windows");
        for (path, reason) in [("binary", "a binary file"), ("large", "larger than 5 MB"), ("latin", "not UTF-8")] {
            assert_eq!(trial.sides(path, false).await, sides("error", &format!("{path} is {reason}.")));
        }
        // The version in git can be large too, also when the one on disk is small.
        trial.stage(&["large"]).await;
        trial.write("large", "small\n");
        let started = std::time::Instant::now();
        assert_eq!(trial.sides("large", false).await, sides("error", "large is larger than 5 MB."));
        assert!(started.elapsed().as_secs() < 5);
        assert_eq!(trial.sides("windows", false).await, sides("one\r\n", "one\n"));
        let commit = |id: &str| format!("Subproject commit {id}\n");
        assert_eq!(trial.sides("module", false).await, (commit(&first), commit(&second)));
        trial.stage(&["module"]).await;
        assert_eq!(trial.sides("module", true).await, (commit(&first), commit(&second)));
        fs::write(module.join("new"), "").unwrap();
        assert!(trial.discard(&["module"]).await.unwrap_err().contains("repository of its own"));
        let (project, paths) = trial.paths(&["module"]);
        assert!(stage(project, paths).await.unwrap_err().error.contains("committed there"));
        fs::set_permissions(trial.project.folder().join("windows"), fs::Permissions::from_mode(0o755)).unwrap();
        let note = async || file(trial.project.clone(), Side { path: "windows".into(), staged: false }).await.unwrap().note;
        assert_eq!(note().await.unwrap(), "The mode has changed from 100644 to 100755. The line ends have changed.");

        // The filters of git give the text as it is on disk.
        trial.write(".gitattributes", "windows text eol=crlf\n");
        trial.git(&["add", "windows"]);
        trial.write("windows", "two\r\n");
        assert_eq!(trial.sides("windows", false).await, sides("one\r\n", "two\r\n"));
        trial.write("windows", "two\n");
        assert_eq!(note().await, None);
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
        assert_eq!(failure.error, "This folder has no git repository.");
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
}
