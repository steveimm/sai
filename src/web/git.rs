use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use hyper::StatusCode;
use hyper::body::Bytes;
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{Mutex, Notify, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::files::TemporaryFile;
use crate::process::exec::{self, Group, NO_QUESTIONS, Outcome};
use crate::text::{NO_HASH, clean, hash};
use crate::web::api::Failure;
use crate::web::watch::pause_after;

/// A git that takes longer is stopped, such as one that waits for a drive that is gone.
const MAX_TIME: Duration = Duration::from_secs(30);
/// A push or a hook can take long, but one that waits for something must end.
const MAX_ACTION_MINUTES: u64 = 10;
/// The most that an error shows of what git and its hooks have printed. The reason is usually at the end.
const MAX_OUTPUT: usize = 32 << 10;

/// What a look at the repository has found. Anything new in it is news for the page.
#[derive(Clone, PartialEq)]
pub struct Look {
    status: Bytes,
    /// The way from the top of the repository to the project, some paths in `.git`, and the commits of all remote branches.
    places: Bytes,
    unfinished: Option<&'static str>,
    /// When the config has changed, which names the remote repositories.
    config: Option<SystemTime>,
}

/// None without a repository, or without git.
type Status = Option<Look>;

/// Looks at the repository of the project, once for all tabs.
#[derive(Default)]
pub struct Repository {
    /// None until git has answered for the first time. Each visible tab is a receiver.
    status: watch::Sender<Option<Status>>,
    wanted: Notify,
    /// Told after each look, also when it has found nothing new.
    pub looked: Notify,
    /// Held by an action that needs the index, because git refuses a second one.
    pub index: Mutex<()>,
}

impl Repository {
    /// Looks again and again while there is a visible tab.
    pub async fn watch(&self, folder: &Path) {
        loop {
            while self.status.receiver_count() == 0 {
                self.wanted.notified().await;
            }
            let started = Instant::now();
            // After a time limit, the last answer stays.
            if let Ok(status) = tokio::time::timeout(MAX_TIME, look_at(folder)).await {
                let status = status.ok();
                self.status.send_if_modified(|last| {
                    let is_new = last.as_ref() != Some(&status);
                    *last = Some(status);
                    is_new
                });
                self.looked.notify_one();
            }
            tokio::select! {
                () = tokio::time::sleep(pause_after(started.elapsed())) => {}
                () = self.wanted.notified() => {}
            }
        }
    }

    /// Looks at once, such as after an action that has changed something.
    pub fn look(&self) {
        self.wanted.notify_one();
    }

    /// For a tab that is visible now. It ends that by dropping the result.
    pub fn follow(&self) -> watch::Receiver<Option<Status>> {
        let status = self.status.subscribe();
        self.look();
        status
    }

    /// What the last look has found. None without a repository.
    pub fn last(&self) -> Option<State> {
        self.status.borrow().as_ref()?.as_ref().map(Look::state)
    }

    /// The state that the tabs have heard of last.
    pub async fn state(&self, folder: &Path) -> Result<State, Failure> {
        if let Some(state) = self.last() { Ok(state) } else { state_now(folder).await }
    }

    /// Runs a git that changes something, with the hooks and the credentials of the user. What it needs from a user makes it fail.
    pub async fn change(&self, folder: &Path, args: impl IntoIterator<Item: AsRef<OsStr>>, input: impl AsRef<[u8]>) -> Result<(), Failure> {
        let cannot_start = |error: std::io::Error| failure(format!("Cannot start git: {error}"));
        let input = TemporaryFile::new(input).map_err(cannot_start)?;
        let mut command = Command::new("git");
        command.args(args).current_dir(folder).envs(NO_QUESTIONS).stdin(File::open(input.path()).map_err(cannot_start)?);

        let mut output = Vec::new();
        let on_data = |data: &[u8]| {
            output.extend_from_slice(data);
            output.drain(..output.len().saturating_sub(MAX_OUTPUT));
        };
        let limit = Duration::from_secs(MAX_ACTION_MINUTES * 60);
        let end = exec::run_program(command, Some(limit), &CancellationToken::new(), || false, on_data).await;
        self.look();

        let output = clean(&String::from_utf8_lossy(&output));
        Err(failure(match end.map_err(cannot_start)?.outcome {
            Outcome::Exited { code: 0, .. } => return Ok(()),
            Outcome::Exited { code, .. } if output.trim().is_empty() => format!("git has ended with exit code {code}."),
            Outcome::Exited { .. } => output,
            Outcome::TimedOut | Outcome::Cancelled => format!("{output}\ngit was stopped after {MAX_ACTION_MINUTES} minutes."),
        }))
    }
}

pub fn failure(error: String) -> Failure {
    Failure::new(StatusCode::UNPROCESSABLE_ENTITY, error.trim())
}

/// The state of the repository, as the page shows it.
#[derive(Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Git {
    /// How many files have changed.
    files: usize,
    /// Null when no branch is checked out.
    branch: Option<String>,
    /// The start of the ID of the current commit. Null before the first one.
    commit: Option<String>,
    /// What git has not finished, such as "merging".
    unfinished: Option<&'static str>,
}

impl Look {
    fn state(&self) -> State {
        let prefix = self.places.split(|byte| *byte == b'\n').next().unwrap_or_default();
        State { unfinished: self.unfinished, ..State::new(&self.status, prefix) }
    }
}

/// The state at this moment. What the tabs show can be some seconds old.
pub async fn state_now(folder: &Path) -> Result<State, Failure> {
    match in_time(look_at(folder)).await {
        Err(_) if is_missing(folder).await => Err(failure("This folder has no git repository.".into())),
        look => look.map(|look| look.state()),
    }
}

/// Asks git about the branch, its commit and the changed files in this folder. It can start a filter that the config names.
async fn look_at(folder: &Path) -> Result<Look, Failure> {
    let status = ["status", "--porcelain=v2", "-z", "--branch", "--ahead-behind", "--untracked-files=all", "--", "."];
    let paths = ["config"].into_iter().chain(UNFINISHED.map(|(name, _)| name)).flat_map(|name| ["--git-path", name]);
    let places = ["rev-parse", "--show-prefix"].into_iter().chain(paths).chain(["--remotes"]);
    let places = output_of(folder, places, u64::MAX).await?;
    let status = output_of(folder, status, u64::MAX).await?;

    let mut paths = places.split(|byte| *byte == b'\n').skip(1).map(|path| folder.join(OsStr::from_bytes(path)));
    let config = tokio::fs::metadata(paths.next().unwrap_or_default()).await.and_then(|metadata| metadata.modified()).ok();
    let mut unfinished = None;
    for (path, (_, doing)) in paths.zip(UNFINISHED) {
        if unfinished.is_none() && tokio::fs::symlink_metadata(path).await.is_ok() {
            unfinished = Some(doing);
        }
    }
    Ok(Look { status: status.into(), places: places.into(), unfinished, config })
}

/// Whether git has found no repository. All other reasons, such as one of another user, are in the error of git.
async fn is_missing(folder: &Path) -> bool {
    let answer = Command::new("git").arg("rev-parse").current_dir(folder).env("LC_ALL", "C").stdin(Stdio::null()).output().await;
    answer.is_ok_and(|answer| String::from_utf8_lossy(&answer.stderr).contains("not a git repository"))
}

/// What git leaves in its folder until a merge, a rebase, or a series of picked or reverted commits is finished.
const UNFINISHED: [(&str, &str); 6] = [
    ("MERGE_HEAD", "merging"),
    ("rebase-merge", "rebasing"),
    ("rebase-apply", "rebasing"),
    ("CHERRY_PICK_HEAD", "cherry-picking"),
    ("REVERT_HEAD", "reverting"),
    ("sequencer", "cherry-picking"),
];

async fn in_time<Output>(answer: impl Future<Output = Result<Output, Failure>>) -> Result<Output, Failure> {
    let result = tokio::time::timeout(MAX_TIME, answer).await;
    result.unwrap_or_else(|_| Err(failure(format!("git has not answered in {} seconds.", MAX_TIME.as_secs()))))
}

/// What a git prints that changes nothing.
pub async fn read(folder: &Path, args: impl IntoIterator<Item: AsRef<OsStr>>) -> Result<String, Failure> {
    let output = in_time(output_of(folder, args, u64::MAX)).await?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

/// The same for the content of a file. One byte more than `max` says that it is larger.
pub async fn read_file(folder: &Path, version: &OsStr, max: u64) -> Result<Vec<u8>, Failure> {
    in_time(output_of(folder, [OsStr::new("cat-file"), OsStr::new("--filters"), version], max + 1)).await
}

/// It takes no locks, because it runs all the time.
pub async fn output_of(folder: &Path, args: impl IntoIterator<Item: AsRef<OsStr>>, max: u64) -> Result<Vec<u8>, Failure> {
    let mut command = Command::new("git");
    command.args(["--no-optional-locks", "-c", "core.fsmonitor=false"]).args(args).current_dir(folder);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // The group ends what git has started, also when the time is over.
    let (mut child, _group) = Group::spawn(&mut command).map_err(|error| failure(format!("Cannot start git: {error}")))?;

    let (stdout, mut stderr) = (child.stdout.take().expect("it is piped"), child.stderr.take().expect("it is piped"));
    // At the limit, the pipe is closed, or git would wait for room in it.
    let read_output = async move {
        let mut output = Vec::new();
        let _ = stdout.take(max).read_to_end(&mut output).await;
        output
    };
    let mut errors = Vec::new();
    let (output, _) = tokio::join!(read_output, stderr.read_to_end(&mut errors));
    if output.len() as u64 == max {
        return Ok(output);
    }
    match child.wait().await {
        Ok(status) if status.success() => Ok(output),
        _ => Err(failure(clean(&String::from_utf8_lossy(&errors)))),
    }
}

/// What `git status` says.
#[derive(Debug, Default, PartialEq)]
pub struct State {
    /// None when no branch is checked out.
    pub branch: Option<String>,
    /// None before the first one.
    pub commit: Option<String>,
    pub upstream: Option<String>,
    /// How many commits only the branch and only its upstream has. None when the upstream is missing or not there yet.
    pub ahead_behind: Option<(usize, usize)>,
    /// What git has not finished, such as "merging".
    pub unfinished: Option<&'static str>,
    pub files: Vec<ChangedFile>,
}

/// A file can be staged and then changed again. The letters are those of git, but `U` is untracked and `!` a conflict, as in VS Code.
#[derive(Debug, Default, PartialEq)]
pub struct ChangedFile {
    pub path: PathBuf,
    /// The name before it was renamed, or that of the file from which it was copied.
    pub old_path: Option<PathBuf>,
    pub staged: Option<char>,
    pub changed: Option<char>,
    pub is_submodule: bool,
    /// Whether another commit is checked out in a submodule. git cannot stage any other change in it.
    pub has_new_commit: bool,
    /// In the last commit, staged and on disk. Empty when git does not name them.
    pub modes: Vec<String>,
    /// One for the staged change and one for the later one, see `ChangedFile::id`.
    pub ids: [u64; 2],
}

impl ChangedFile {
    /// The path for the page. Bytes that are not UTF-8 are written as numbers, so that two names stay different.
    pub fn name(&self) -> String {
        shown(&self.path)
    }

    /// How its staged or its later change is marked. None when there is none.
    pub fn letter(&self, staged: bool) -> Option<char> {
        if staged { self.staged } else { self.changed }
    }

    /// Stands for all that git says about this change: its letter, the modes, the hashes and the bytes of the path.
    /// So another change of the same file has another one. Only a new text on disk is not in it, because git does not say its hash.
    pub fn id(&self, staged: bool) -> String {
        format!("{:016x}", self.ids[usize::from(!staged)])
    }

    /// The old path, when this change is the one that has renamed or copied it.
    pub fn old_path(&self, staged: bool) -> Option<&Path> {
        self.old_path.as_deref().filter(|_| matches!(self.letter(staged), Some('R' | 'C')))
    }

    /// The path that is gone by this change. The source of a copy is still there, with changes of its own.
    pub fn gone_path(&self, staged: bool) -> Option<&Path> {
        match self.letter(staged) {
            Some('D') => Some(&self.path),
            Some('R') => self.old_path.as_deref(),
            _ => None,
        }
    }

    /// The mode before and after a change of a file that stays, such as with `chmod`.
    pub fn new_mode(&self, staged: bool) -> Option<(&str, &str)> {
        let modes = if staged { self.modes.get(0..2)? } else { self.modes.get(1..3)? };
        let is_kept = matches!(self.letter(staged), Some('M' | 'R' | 'C'));
        (is_kept && modes[0] != modes[1]).then(|| (&*modes[0], &*modes[1]))
    }
}

pub fn shown(path: &Path) -> String {
    let part = |chunk: std::str::Utf8Chunk| {
        let bytes: String = chunk.invalid().iter().map(|byte| format!("\\x{byte:02x}")).collect();
        chunk.valid().to_string() + &bytes
    };
    path.as_os_str().as_bytes().utf8_chunks().map(part).collect()
}

impl State {
    /// Reads the output of `git status`. Its paths start at the top of the repository, and `prefix` leads from there to the project.
    pub fn new(status: &[u8], prefix: &[u8]) -> Self {
        let mut state = Self::default();
        let mut entries = status.split(|byte| *byte == 0);
        let path_of = |path: &[u8]| {
            let path = path.strip_prefix(prefix).unwrap_or(path);
            PathBuf::from(OsString::from_vec(path.strip_suffix(b"/").unwrap_or(path).to_vec()))
        };
        while let Some(entry) = entries.next() {
            // The path is last and can have spaces.
            let fields = match entry.first() {
                Some(b'#') => {
                    state.read_header(&String::from_utf8_lossy(&entry[2..]));
                    continue;
                }
                Some(b'1') => 9,
                Some(b'2') => 10,
                Some(b'u') => 11,
                Some(b'?') => 2,
                _ => continue,
            };
            let id = |parts: &[&[u8]]| parts.iter().fold(NO_HASH, |id, part| hash(hash(id, part), b" "));
            let mut fields: Vec<&[u8]> = entry.splitn(fields, |byte| *byte == b' ').collect();
            let path = path_of(fields.pop().unwrap_or_default());
            let fields: Vec<_> = fields.into_iter().map(String::from_utf8_lossy).collect();

            let mut file = ChangedFile { path, ids: [id(&[entry]); 2], ..ChangedFile::default() };
            match &*fields[0] {
                "?" => file.changed = Some('U'),
                "u" => file.changed = Some('!'),
                kind => {
                    let mut letters = fields[1].chars().map(|letter| (letter != '.').then_some(letter));
                    (file.staged, file.changed) = (letters.next().flatten(), letters.next().flatten());
                    file.modes = fields[3..6].iter().map(|mode| mode.to_string()).collect();
                    let old_path = if kind == "2" { entries.next() } else { None };
                    file.old_path = old_path.map(path_of);

                    // The modes and the hashes are those of the last commit and the staged ones. On disk, there is only a mode.
                    let [letters, submodule, old_mode, mode, new_mode, old_hash, hash] =
                        [1, 2, 3, 4, 5, 6, 7].map(|at| fields[at].as_bytes());
                    let names = [file.path.as_os_str().as_bytes(), old_path.unwrap_or_default()];
                    file.ids = [
                        id(&[&letters[..1], old_mode, mode, old_hash, hash, names[0], names[1]]),
                        id(&[&letters[1..], submodule, mode, new_mode, hash, names[0], names[1]]),
                    ];
                }
            }
            if let Some(submodule) = fields.get(2) {
                (file.is_submodule, file.has_new_commit) = (submodule.starts_with('S'), submodule.starts_with("SC"));
            }
            state.files.push(file);
        }
        // git puts all untracked files at the end.
        state.files.sort_by(|one, other| one.path.cmp(&other.path));
        state
    }

    fn read_header(&mut self, header: &str) {
        let (name, value) = header.split_once(' ').unwrap_or_default();
        match name {
            "branch.oid" => self.commit = (value != "(initial)").then(|| value.into()),
            "branch.head" => self.branch = (value != "(detached)").then(|| value.into()),
            "branch.upstream" => self.upstream = Some(value.into()),
            "branch.ab" => {
                let mut numbers = value.split(' ').map(|number| number[1..].parse());
                if let (Some(Ok(ahead)), Some(Ok(behind))) = (numbers.next(), numbers.next()) {
                    self.ahead_behind = Some((ahead, behind));
                }
            }
            _ => {}
        }
    }
}

impl Git {
    pub fn new(look: &Look) -> Self {
        let State { files, branch, commit, unfinished, .. } = look.state();
        Self { files: files.len(), branch, commit: commit.map(|id| id.chars().take(7).collect()), unfinished }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_renamed_file_counts_once() {
        let status = b"# branch.oid 1234\0# branch.head main\0\
            1 .M N... 100644 100644 100644 1234 1234 src/main.rs\0\
            2 R. N... 100644 100644 100644 1234 1234 R100 new name\0? old name\0\
            ? notes\0";
        assert_eq!(State::new(status, b"").files.len(), 3);
        assert!(State::new(b"# branch.oid (initial)\0# branch.head main\0", b"").files.is_empty());
    }
}
