use std::path::Path;
use std::process::Stdio;

use serde::Serialize;
use tokio::process::Command;

/// The state of the repository, as the page shows it.
#[derive(Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Git {
    /// How many files have changed.
    files: usize,
}

/// What git says about the branch, its commit and the changed files. None without a repository, or without git.
/// It writes nothing and starts no program that the repository names, because it runs all the time.
pub async fn status(folder: &Path) -> Option<Vec<u8>> {
    let output = Command::new("git")
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .args(["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"])
        .current_dir(folder)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    output.status.success().then_some(output.stdout)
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
