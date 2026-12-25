use std::fs::File;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use hyper::StatusCode;
use hyper::body::Bytes;
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{Mutex, Notify, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::files::TemporaryFile;
use crate::process::exec::{self, Group, Outcome};
use crate::text::clean;
use crate::web::api::Failure;
use crate::web::watch::pause_after;

/// A git that takes longer is stopped, such as one that waits for a drive that is gone.
const MAX_TIME: Duration = Duration::from_secs(30);
/// A push or a hook can take long, but one that waits for something must end.
const MAX_ACTION_MINUTES: u64 = 10;
/// The most that an error shows of what git and its hooks have printed. The reason is usually at the end.
const MAX_OUTPUT: usize = 32 << 10;

/// What `git status` has said. None without a repository, or without git.
type Status = Option<Bytes>;

/// Looks at the repository of the project, once for all tabs.
#[derive(Default)]
pub struct Repository {
    /// None until git has answered for the first time. Each visible tab is a receiver.
    status: watch::Sender<Option<Status>>,
    wanted: Notify,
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
            if let Ok(status) = tokio::time::timeout(MAX_TIME, status(folder)).await {
                let status = status.ok();
                self.status.send_if_modified(|last| {
                    let is_new = last.as_ref() != Some(&status);
                    *last = Some(status);
                    is_new
                });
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

    /// The state that the tabs have heard of last.
    pub async fn state(&self, folder: &Path) -> Result<State, Failure> {
        let last = self.status.borrow().clone().flatten();
        let status = match last {
            Some(status) => status,
            // The error says why there is none.
            None => in_time(status(folder)).await?,
        };
        let prefix = read(folder, &["rev-parse", "--show-prefix"]).await?;
        Ok(State::new(&status, prefix.trim_end_matches('\n')))
    }

    /// Runs a git that changes something, with the hooks and the credentials of the user. What it needs from a user makes it fail.
    pub async fn change(&self, folder: &Path, args: &[&str], input: &str) -> Result<(), Failure> {
        let cannot_start = |error: std::io::Error| failure(format!("Cannot start git: {error}"));
        let input = TemporaryFile::new(input).map_err(cannot_start)?;
        let mut command = Command::new("git");
        command.args(args).current_dir(folder).stdin(File::open(input.path()).map_err(cannot_start)?);
        // Without a terminal, both would open a window on the screen of this computer.
        command.envs([("GIT_ASKPASS", ""), ("SSH_ASKPASS_REQUIRE", "never")]);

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
}

/// What git says about the branch, its commit and the changed files in this folder. It can start a filter that the config names.
async fn status(folder: &Path) -> Result<Bytes, Failure> {
    let args = ["status", "--porcelain=v2", "-z", "--branch", "--ahead-behind", "--untracked-files=all", "--", "."];
    output_of(folder, &args, u64::MAX).await.map(Bytes::from)
}

async fn in_time<Output>(answer: impl Future<Output = Result<Output, Failure>>) -> Result<Output, Failure> {
    let result = tokio::time::timeout(MAX_TIME, answer).await;
    result.unwrap_or_else(|_| Err(failure(format!("git has not answered in {} seconds.", MAX_TIME.as_secs()))))
}

/// What a git prints that changes nothing.
pub async fn read(folder: &Path, args: &[&str]) -> Result<String, Failure> {
    let output = in_time(output_of(folder, args, u64::MAX)).await?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

/// The same for the content of a file. One byte more than `max` says that it is larger.
pub async fn read_file(folder: &Path, version: &str, max: u64) -> Result<Vec<u8>, Failure> {
    in_time(output_of(folder, &["cat-file", "--filters", version], max + 1)).await
}

/// It takes no locks, because it runs all the time.
async fn output_of(folder: &Path, args: &[&str], max: u64) -> Result<Vec<u8>, Failure> {
    let mut command = Command::new("git");
    command.args(["--no-optional-locks", "-c", "core.fsmonitor=false"]).args(args).current_dir(folder);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    // The group ends what git has started, also when the time is over.
    let (mut child, _group) = Group::spawn(&mut command).map_err(|error| failure(format!("Cannot start git: {error}")))?;

    let (stdout, mut stderr) = (child.stdout.take().expect("it is piped"), child.stderr.take().expect("it is piped"));
    let (mut stdout, mut output, mut errors) = (stdout.take(max), Vec::new(), Vec::new());
    let _ = tokio::join!(stdout.read_to_end(&mut output), stderr.read_to_end(&mut errors));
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
    pub has_commits: bool,
    pub upstream: Option<String>,
    /// How many commits only the branch and only its upstream has. None when the upstream is missing or not there yet.
    pub ahead_behind: Option<(usize, usize)>,
    pub files: Vec<ChangedFile>,
}

/// A file can be staged and then changed again. The letters are those of git, but `U` is untracked and `!` a conflict, as in VS Code.
#[derive(Debug, Default, PartialEq)]
pub struct ChangedFile {
    pub path: String,
    /// The name before it was renamed or copied.
    pub old_path: Option<String>,
    pub staged: Option<char>,
    pub changed: Option<char>,
    pub is_submodule: bool,
}

impl ChangedFile {
    /// How its staged or its later change is marked. None when there is none.
    pub fn letter(&self, staged: bool) -> Option<char> {
        if staged { self.staged } else { self.changed }
    }

    /// The old name, when this change is the one that has renamed or copied it.
    pub fn old_path(&self, staged: bool) -> Option<&str> {
        self.old_path.as_deref().filter(|_| matches!(self.letter(staged), Some('R' | 'C')))
    }
}

impl State {
    /// Reads the output of `status`. Its paths start at the top of the repository, and `prefix` leads from there to the project.
    pub fn new(status: &[u8], prefix: &str) -> Self {
        let mut state = Self::default();
        let mut entries = status.split(|byte| *byte == 0).map(String::from_utf8_lossy);
        let path_of = |path: &str| path.strip_prefix(prefix).unwrap_or(path).trim_end_matches('/').to_string();
        while let Some(entry) = entries.next() {
            let (kind, rest) = entry.split_once(' ').unwrap_or_default();
            // The path is last and can have spaces.
            let fields = match kind {
                "#" => {
                    state.read_header(rest);
                    continue;
                }
                "1" => 8,
                "2" => 9,
                "u" => 10,
                "?" => 1,
                _ => continue,
            };
            let fields: Vec<&str> = rest.splitn(fields, ' ').collect();
            let mut letters = fields[0].chars().map(|letter| (letter != '.').then_some(letter));
            let (staged, changed) = match kind {
                "?" => (None, Some('U')),
                "u" => (None, Some('!')),
                _ => (letters.next().flatten(), letters.next().flatten()),
            };
            state.files.push(ChangedFile {
                path: path_of(fields[fields.len() - 1]),
                old_path: if kind == "2" { entries.next().map(|old| path_of(&old)) } else { None },
                staged,
                changed,
                is_submodule: kind != "?" && fields[1].starts_with('S'),
            });
        }
        // git puts all untracked files at the end.
        state.files.sort_by(|one, other| one.path.cmp(&other.path));
        state
    }

    fn read_header(&mut self, header: &str) {
        let (name, value) = header.split_once(' ').unwrap_or_default();
        match name {
            "branch.oid" => self.has_commits = value != "(initial)",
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
    /// Reads the output of `status`.
    pub fn new(status: &[u8]) -> Self {
        Self { files: State::new(status, "").files.len() }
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
        assert_eq!(Git::new(status), Git { files: 3 });
        assert_eq!(Git::new(b"# branch.oid (initial)\0# branch.head main\0"), Git { files: 0 });
    }
}
