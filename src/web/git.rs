use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use hyper::body::Bytes;
use serde::Serialize;
use tokio::process::Command;
use tokio::sync::{Notify, watch};
use tokio::time::Instant;

use crate::process::exec::Group;
use crate::web::watch::pause_after;

/// A git that takes longer is stopped, such as one that waits for a drive that is gone.
const MAX_TIME: Duration = Duration::from_secs(30);

/// What `git status` has said. None without a repository, or without git.
type Status = Option<Bytes>;

/// Looks at the repository of the project, once for all tabs.
#[derive(Default)]
pub struct Repository {
    /// None until git has answered for the first time. Each visible tab is a receiver.
    status: watch::Sender<Option<Status>>,
    wanted: Notify,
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
}

/// The state of the repository, as the page shows it.
#[derive(Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Git {
    /// How many files have changed.
    files: usize,
}

/// What git says about the branch, its commit and the changed files.
/// It takes no locks, because it runs all the time. It can start a filter that the config of the repository names.
async fn status(folder: &Path) -> Status {
    let mut command = Command::new("git");
    command
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .args(["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"])
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // The group ends what git has started, also when the time is over.
    let (child, _group) = Group::spawn(&mut command).ok()?;
    let output = child.wait_with_output().await.ok()?;
    output.status.success().then(|| output.stdout.into())
}

impl Git {
    /// Reads the output of `status`.
    pub fn new(status: &[u8]) -> Self {
        let mut entries = status.split(|byte| *byte == 0);
        let mut files = 0;
        while let Some(entry) = entries.next() {
            match entry.first() {
                None | Some(b'#') => continue,
                // The old name of a renamed file is an entry of its own.
                Some(b'2') => drop(entries.next()),
                _ => {}
            }
            files += 1;
        }
        Self { files }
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
