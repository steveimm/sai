use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::unix::pipe;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

const TERM_GRACE: Duration = Duration::from_millis(500);
/// How long to keep reading after the shell exits while a detached child still holds the pipe.
const DRAIN_GRACE: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Signals are reported as 128 + signal, like a shell does.
    Exited(i32),
    TimedOut,
    Cancelled,
}

/// Kills the whole process group if the future is dropped before the command ends.
struct Group(Option<i32>);

impl Group {
    fn signal(&self, signal: i32) {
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
pub async fn run(
    command: &str,
    cwd: &Path,
    timeout: Option<Duration>,
    cancel: &CancellationToken,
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
    let mut group = Group(child.id().map(|id| id as i32));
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
    let outcome = loop {
        tokio::select! {
            read = reader.read(&mut buffer), if open => match read {
                Ok(0) | Err(_) => open = false,
                Ok(count) => on_data(&buffer[..count]),
            },
            status = child.wait() => {
                use std::os::unix::process::ExitStatusExt;
                let status = status?;
                break Outcome::Exited(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)));
            }
            _ = &mut deadline => break Outcome::TimedOut,
            _ = cancel.cancelled() => break Outcome::Cancelled,
        }
    };

    if !matches!(outcome, Outcome::Exited(_)) {
        group.signal(libc::SIGTERM);
        let _ = tokio::time::timeout(TERM_GRACE, child.wait()).await;
        group.signal(libc::SIGKILL);
        let _ = child.wait().await;
    }
    group.0 = None;

    while open {
        match tokio::time::timeout(DRAIN_GRACE, reader.read(&mut buffer)).await {
            Ok(Ok(count)) if count > 0 => on_data(&buffer[..count]),
            _ => break,
        }
    }
    Ok(outcome)
}
