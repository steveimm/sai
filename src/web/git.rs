use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use hyper::StatusCode;
use hyper::body::Bytes;
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{Mutex, Notify, RwLock, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::files::{TemporaryFile, TemporaryFolder};
use crate::process::exec::{self, Group, NO_QUESTIONS, Outcome};
use crate::text::{NO_HASH, clean, hash};
use crate::web::api::Failure;
use crate::web::hidden::{self, FirstState, Hidden};
use crate::web::watch::pause_after;

/// A git that takes longer is stopped, such as one that waits for a drive that is gone.
const MAX_TIME: Duration = Duration::from_secs(30);
/// A push or a hook can take long, but one that waits for something must end.
const MAX_ACTION_MINUTES: u64 = 10;
/// The most that an error shows of what git and its hooks have printed. The reason is usually at the end.
const MAX_OUTPUT: usize = 32 << 10;

/// Those that lead git to another repository than that of the folder. They come from a terminal or a hook in which `sai serve` was started.
const ELSEWHERE: [&str; 9] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_IMPLICIT_WORK_TREE",
];

/// Where a git works: in a folder with the repository that it finds there, or with the hidden one that sai has for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    folder: PathBuf,
    hidden: Option<PathBuf>,
}

impl Place {
    pub fn hidden(folder: &Path, repository: PathBuf) -> Self {
        Self { folder: folder.into(), hidden: Some(repository) }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn is_hidden(&self) -> bool {
        self.hidden.is_some()
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new("git");
        // git goes there itself, because a program does not start before it is in its folder, and the drive can hang.
        command.arg("-C").arg(&self.folder);
        let Some(repository) = &self.hidden else {
            for name in ELSEWHERE {
                command.env_remove(name);
            }
            return command;
        };
        // Nothing that the user has set for git counts here, or a filter or a hook could run and a file come back with other bytes.
        for (name, _) in std::env::vars_os().filter(|(name, _)| name.as_bytes().starts_with(b"GIT_")) {
            command.env_remove(name);
        }
        command.envs([("GIT_CONFIG_NOSYSTEM", "1"), ("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_ATTR_NOSYSTEM", "1")]);
        command.arg("--git-dir").arg(repository).arg("--work-tree").arg(&self.folder);
        command
    }
}

impl From<&Path> for Place {
    fn from(folder: &Path) -> Self {
        Self { folder: folder.into(), hidden: None }
    }
}

impl From<&Place> for Place {
    fn from(place: &Place) -> Self {
        place.clone()
    }
}

/// What a look at the repository has found. Anything new in it is news for the page.
#[derive(Clone, PartialEq)]
pub struct Look {
    status: Bytes,
    /// The way from the top of the repository to the project, some paths in `.git`, and the commits of all remote branches.
    places: Bytes,
    unfinished: Option<&'static str>,
    /// When the config has changed, which names the remote repositories.
    config: Option<SystemTime>,
    /// Only in a folder without a repository.
    pub hidden: Option<Hidden>,
}

/// Without git, and when it cannot read the repository, the reason.
type Status = Result<Look, String>;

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
        let mut first = FirstState::default();
        loop {
            while self.status.receiver_count() == 0 {
                self.wanted.notified().await;
            }
            let started = Instant::now();
            let mut status = in_time(look_at(folder)).await.map_err(|failure| failure.error);
            // After a time limit, the last answer stays.
            if status.is_ok() || started.elapsed() < MAX_TIME || self.status.borrow().is_none() {
                if let Ok(Look { hidden: Some(hidden), .. }) = &mut status {
                    first.take(folder, hidden).await;
                }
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
                () = first.taken() => {}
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

    /// What the last look has found. None when git has failed.
    pub fn last(&self) -> Option<State> {
        self.status.borrow().as_ref()?.as_ref().ok().map(Look::state)
    }

    /// The state that the tabs have heard of last.
    pub async fn state(&self, folder: &Path) -> Result<State, Failure> {
        let last = self.status.borrow().as_ref().map(|status| status.as_ref().map(Look::state).map_err(|error| failure(error.clone())));
        if let Some(last) = last { last } else { state_now(folder).await }
    }

    /// Runs a git that changes something, with the hooks and the credentials of the user. What it needs from a user makes it fail.
    pub async fn change(
        &self,
        place: impl Into<Place>,
        args: impl IntoIterator<Item: AsRef<OsStr>>,
        input: impl AsRef<[u8]>,
    ) -> Result<String, Failure> {
        let mut command = place.into().command();
        command.args(args);
        let result = run(command, input).await;
        self.look();
        result
    }
}

/// Cancelled when the server ends. A git that is killed would leave its lock behind, and every later one would fail because of it.
static ENDING: LazyLock<CancellationToken> = LazyLock::new(CancellationToken::new);
/// Every action of git holds it for reading.
static RUNNING: RwLock<()> = RwLock::const_new(());

/// Asks all actions to end, and waits until they have.
pub async fn end() {
    ENDING.cancel();
    drop(RUNNING.write().await);
}

/// Runs a git to its end, without a terminal and not longer than the limit. Returns what it has printed.
pub async fn run(mut command: Command, input: impl AsRef<[u8]>) -> Result<String, Failure> {
    let _running = RUNNING.read().await;
    if ENDING.is_cancelled() {
        return Err(failure("sai serve has ended.".into()));
    }
    command.envs(NO_QUESTIONS).stdin(input_of(input)?);

    let mut output = Vec::new();
    let on_data = |data: &[u8]| {
        output.extend_from_slice(data);
        output.drain(..output.len().saturating_sub(MAX_OUTPUT));
    };
    let limit = Duration::from_secs(MAX_ACTION_MINUTES * 60);
    let end = exec::run_program(command, Some(limit), &ENDING, || false, on_data).await;

    let cannot_start = |error: std::io::Error| failure(format!("Cannot start git: {error}"));
    let output = clean(&String::from_utf8_lossy(&output));
    Err(failure(match end.map_err(cannot_start)?.outcome {
        Outcome::Exited { code: 0, .. } => return Ok(output),
        Outcome::Exited { code, .. } if output.trim().is_empty() => format!("git has ended with exit code {code}."),
        Outcome::Exited { .. } => output,
        Outcome::Cancelled => format!("{output}\ngit was stopped, because sai serve has ended."),
        Outcome::TimedOut => format!("{output}\ngit was stopped after {MAX_ACTION_MINUTES} minutes."),
    }))
}

fn input_of(input: impl AsRef<[u8]>) -> Result<Stdio, Failure> {
    // The file is there for as long as it is open.
    let file = TemporaryFile::new(input).and_then(|input| File::open(input.path()));
    file.map(Stdio::from).map_err(|error| failure(format!("Cannot write the input for git: {error}")))
}

/// Which of these files git ignores when all `.gitignore` files are as in the index, or as in the last commit.
/// Those on disk can have changed since then, and with them what counts as untracked.
pub async fn ignored_before(place: &Place, has_commit: bool, paths: &[&Path]) -> Result<HashSet<PathBuf>, Failure> {
    let mut ignored = HashSet::new();
    if paths.is_empty() {
        return Ok(ignored);
    }
    let known = in_time(output_of(place, ["rev-parse", "--show-prefix", "--absolute-git-dir"], u64::MAX)).await?;
    let mut known = known.strip_suffix(b"\n").unwrap_or(&known).splitn(2, |byte| *byte == b'\n').map(OsStr::from_bytes);
    let (prefix, repository) = (Path::new(known.next().unwrap_or_default()), known.next().unwrap_or_default());
    // Without the dot, git would read a colon at the start of a name as a command.
    let names: Vec<_> = paths.iter().map(|path| Path::new(".").join(prefix).join(path).into_os_string().into_vec()).collect();

    let staged = ["ls-files", "--stage", "-z"];
    let committed = ["ls-tree", "-r", "-z", "HEAD"];
    for list in [Some(&staged[..]), has_commit.then_some(&committed[..])].into_iter().flatten() {
        // Only the `.gitignore` files of this version are in the folder, and git looks at nothing else in it.
        let cannot = |error: std::io::Error| failure(format!("Cannot compare the .gitignore files: {error}"));
        let folder = TemporaryFolder::new(&std::env::temp_dir()).map_err(cannot)?;
        let index = TemporaryFolder::new(&std::env::temp_dir()).map_err(cannot)?;
        let ask = async |args: &[&str], input: &[u8], is_real: bool| {
            let mut command = place.command();
            command.arg("-C").arg(folder.path()).arg("--git-dir").arg(repository).arg("--work-tree").arg(folder.path());
            if !is_real {
                command.env("GIT_INDEX_FILE", index.path().join("index"));
            }
            command.args(args).stdin(input_of(input)?);
            in_time(output(command, u64::MAX)).await
        };
        let all = ask(list, b"", true).await?;
        let files = all.split(|byte| *byte == 0).filter(|file| {
            let mut parts = file.splitn(2, |byte| *byte == b'\t');
            let (about, name) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
            // In a conflict, there is no single version. The last commit still has one.
            let is_single = list != staged || about.ends_with(b" 0");
            is_single && Path::new(OsStr::from_bytes(name)).file_name() == Some(OsStr::new(".gitignore"))
        });
        let files: Vec<&[u8]> = files.flat_map(|file| [file, b"\0"]).collect();
        ask(&["update-index", "-z", "--index-info"], &files.concat(), false).await?;
        ask(&["checkout-index", "--all"], b"", false).await?;
        let found = match ask(&["check-ignore", "--no-index", "-z", "--stdin"], &names.join(&0), false).await {
            // It fails without a word when it ignores none of them.
            Err(failure) if failure.error.is_empty() => Vec::new(),
            found => found?,
        };
        let found: HashSet<&[u8]> = found.split(|byte| *byte == 0).collect();
        ignored.extend(paths.iter().zip(&names).filter(|(_, name)| found.contains(&***name)).map(|(path, _)| path.to_path_buf()));
    }
    Ok(ignored)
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
    /// Whether the folder has no repository of its own.
    #[serde(rename = "isHidden")]
    is_hidden: bool,
}

impl Look {
    /// That of a hidden repository. It has no branch and no commit that the user knows.
    pub fn of_hidden(status: Vec<u8>, hidden: Hidden) -> Self {
        Self { status: status.into(), places: Bytes::new(), unfinished: None, config: None, hidden: Some(hidden) }
    }

    fn state(&self) -> State {
        let prefix = self.places.split(|byte| *byte == b'\n').next().unwrap_or_default();
        State { unfinished: self.unfinished, hidden: self.hidden.clone(), ..State::new(&self.status, prefix) }
    }
}

/// The state at this moment. What the tabs show can be some seconds old.
pub async fn state_now(folder: &Path) -> Result<State, Failure> {
    in_time(look_at(folder)).await.map(|look| look.state())
}

/// Asks git about the branch, its commit and the changed files in this folder. It can start a filter that the config names.
async fn look_at(folder: &Path) -> Result<Look, Failure> {
    let status = ["status", "--porcelain=v2", "-z", "--branch", "--ahead-behind", "--untracked-files=all", "--", "."];
    let paths = ["config"].into_iter().chain(UNFINISHED.map(|(name, _)| name)).flat_map(|name| ["--git-path", name]);
    let places = ["rev-parse", "--show-prefix"].into_iter().chain(paths).chain(["--remotes"]);
    let places = match output_of(folder, places, u64::MAX).await {
        Ok(places) => places,
        Err(_) if is_missing(folder).await? => return hidden::look(folder).await,
        Err(failure) => return Err(failure),
    };
    let status = output_of(folder, status, u64::MAX).await?;

    let mut paths = places.split(|byte| *byte == b'\n').skip(1).map(|path| folder.join(OsStr::from_bytes(path)));
    let config = tokio::fs::metadata(paths.next().unwrap_or_default()).await.and_then(|metadata| metadata.modified()).ok();
    let mut unfinished = None;
    for (path, (_, doing)) in paths.zip(UNFINISHED) {
        if unfinished.is_none() && tokio::fs::symlink_metadata(path).await.is_ok() {
            unfinished = Some(doing);
        }
    }
    Ok(Look { status: status.into(), places: places.into(), unfinished, config, hidden: None })
}

/// Whether the folder certainly has no repository. Otherwise git says why it cannot use the one that is there, such as that of another user.
pub async fn is_missing(folder: &Path) -> Result<bool, Failure> {
    let mut command = Place::from(folder).command();
    command.arg("rev-parse").env("LC_ALL", "C").stdin(Stdio::null());
    match in_time(output(command, u64::MAX)).await {
        Ok(_) => return Ok(false),
        Err(failure) if failure.error.contains("not a git repository (or any") => {}
        Err(failure) => return Err(failure),
    }

    // git says the same when one is damaged, cannot be read or is only being made. It does not look on another drive.
    let drive = async |folder: &Path| tokio::fs::metadata(folder).await.map(|metadata| metadata.dev()).ok();
    let own = drive(folder).await;
    for above in folder.ancestors() {
        if drive(above).await != own {
            break;
        }
        if tokio::fs::symlink_metadata(above.join(".git")).await.is_ok() {
            return Err(failure(format!("git cannot read the repository in {}.", above.display())));
        }
    }
    Ok(true)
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

pub async fn in_time<Output>(answer: impl Future<Output = Result<Output, Failure>>) -> Result<Output, Failure> {
    let result = tokio::time::timeout(MAX_TIME, answer).await;
    result.unwrap_or_else(|_| Err(failure(format!("git has not answered in {} seconds.", MAX_TIME.as_secs()))))
}

/// What a git prints that changes nothing.
pub async fn read(place: impl Into<Place>, args: impl IntoIterator<Item: AsRef<OsStr>>) -> Result<String, Failure> {
    let output = in_time(output_of(place, args, u64::MAX)).await?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

/// The same for the content of a file. One byte more than `max` says that it is larger.
pub async fn read_file(place: impl Into<Place>, version: &OsStr, max: u64) -> Result<Vec<u8>, Failure> {
    in_time(output_of(place, [OsStr::new("cat-file"), OsStr::new("--filters"), version], max + 1)).await
}

/// It takes no locks, because it runs all the time.
pub async fn output_of(place: impl Into<Place>, args: impl IntoIterator<Item: AsRef<OsStr>>, max: u64) -> Result<Vec<u8>, Failure> {
    let mut command = place.into().command();
    command.args(["--no-optional-locks", "-c", "core.fsmonitor=false"]).args(args).stdin(Stdio::null());
    output(command, max).await
}

async fn output(mut command: Command, max: u64) -> Result<Vec<u8>, Failure> {
    // A filter can want credentials too.
    command.envs(NO_QUESTIONS).stdout(Stdio::piped()).stderr(Stdio::piped());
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
    pub hidden: Option<Hidden>,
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
    /// Where the git works that has said this.
    pub fn place(&self, folder: &Path) -> Place {
        if self.hidden.is_some() { Place::hidden(folder, hidden::repository_of(folder)) } else { folder.into() }
    }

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
        let State { files, branch, commit, unfinished, hidden, .. } = look.state();
        Self { files: files.len(), branch, commit: commit.map(|id| id.chars().take(7).collect()), unfinished, is_hidden: hidden.is_some() }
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
