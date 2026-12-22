use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::unix::pipe;
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

const TERM_GRACE: Duration = Duration::from_millis(500);
const CHILDREN_POLL: Duration = Duration::from_millis(250);
/// How long the output must stay quiet after the shell has ended while a child still holds the pipe.
const DRAIN_GRACE: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Signals are reported as 128 + signal, like a shell does.
    Exited(i32),
    TimedOut,
    Cancelled,
}

/// Kills the whole process group when dropped.
pub struct Group(Option<i32>);

impl Group {
    /// The group of a child that was started with `process_group(0)`.
    pub fn of(child: &Child) -> Self {
        Self(child.id().map(|id| id as i32))
    }

    fn is_alive(&self) -> bool {
        self.0.is_some_and(|pgid| unsafe { libc::killpg(pgid, 0) } == 0)
    }

    pub fn signal(&self, signal: i32) {
        if let Some(pgid) = self.0 {
            unsafe { libc::killpg(pgid, signal) };
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.signal(libc::SIGKILL);
    }
}

/// Runs a shell command in its own process group with stdout and stderr merged in order.
/// While `wait_for_children` says so, the command counts as running until its background children end too.
pub async fn run(
    command: &str,
    cwd: &Path,
    timeout: Option<Duration>,
    cancel: &CancellationToken,
    wait_for_children: impl Fn() -> bool,
    mut on_data: impl FnMut(&[u8]),
) -> io::Result<Outcome> {
    let (reader, writer) = io::pipe()?;
    let mut child = Command::new("bash")
        .arg("-c")
        .arg(command)
        .current_dir(cwd)
        .envs([("PAGER", "cat"), ("GIT_PAGER", "cat"), ("TERM", "dumb"), ("GIT_TERMINAL_PROMPT", "0")])
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .process_group(0)
        .spawn()?;
    let mut group = Group::of(&child);
    let mut reader = pipe::Receiver::from_owned_fd(OwnedFd::from(reader))?;

    let deadline = async {
        match timeout {
            Some(limit) => tokio::time::sleep(limit).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(deadline);

    let mut buffer = vec![0; 16 * 1024];
    let mut open = true;
    let mut exited = None;
    let outcome = loop {
        // After the shell has ended, its children may still write. The wait starts again with every piece of output.
        let children = exited.is_some() && wait_for_children();
        let quiet = tokio::time::sleep(if children { CHILDREN_POLL } else { DRAIN_GRACE });
        tokio::select! {
            read = reader.read(&mut buffer), if open => match read {
                Ok(0) | Err(_) => open = false,
                Ok(count) => on_data(&buffer[..count]),
            },
            status = child.wait(), if exited.is_none() => {
                let status = status?;
                exited = Some(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)));
            }
            _ = quiet, if exited.is_some() => {
                if !(children && group.is_alive()) {
                    break Outcome::Exited(exited.unwrap_or_default());
                }
            }
            _ = &mut deadline => break Outcome::TimedOut,
            _ = cancel.cancelled() => break Outcome::Cancelled,
        }
        if let Some(code) = exited.filter(|_| !open && !(wait_for_children() && group.is_alive())) {
            break Outcome::Exited(code);
        }
    };

    if !matches!(outcome, Outcome::Exited(_)) {
        group.signal(libc::SIGTERM);
        let ended = async {
            let _ = child.wait().await;
            while group.is_alive() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let _ = tokio::time::timeout(TERM_GRACE, ended).await;
        group.signal(libc::SIGKILL);
        let _ = child.wait().await;
    }
    group.0 = None;
    Ok(outcome)
}
