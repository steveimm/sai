use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::net::unix::pipe;
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

const TERM_GRACE: Duration = Duration::from_millis(500);
const CHILDREN_POLL: Duration = Duration::from_millis(250);
/// How long the output must stay quiet after the shell has ended while a child is still there.
const DRAIN_GRACE: Duration = Duration::from_millis(100);
/// Children that never stop writing get this long after the shell has ended.
const DRAIN_LIMIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Signals are reported as 128 + signal, like a shell does.
    Exited {
        code: i32,
        /// Whether children were still running in the background and were stopped.
        stopped_children: bool,
    },
    TimedOut,
    Cancelled,
}

/// Kills the whole process group when dropped.
pub struct Group(Option<i32>);

impl Group {
    /// Starts a command in a session of its own, whose ID is also that of the process group.
    /// Without sai's terminal, a program such as sudo cannot write over the screen or wait for keys.
    pub fn spawn(command: &mut Command) -> io::Result<(Child, Self)> {
        let new_session = || if unsafe { libc::setsid() } == -1 { Err(io::Error::last_os_error()) } else { Ok(()) };
        let child = unsafe { command.pre_exec(new_session) }.spawn()?;
        let group = Self(child.id().map(|id| id as i32));
        Ok((child, group))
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

/// Runs a shell command in its own session with stdout and stderr merged in order.
/// Children in the background are stopped when the shell ends. While `wait_for_children` says so, the command lasts as long as they do.
pub async fn run(
    command: &str,
    cwd: &Path,
    timeout: Option<Duration>,
    cancel: &CancellationToken,
    wait_for_children: impl Fn() -> bool,
    mut on_data: impl FnMut(&[u8]),
) -> io::Result<Outcome> {
    let (reader, writer) = io::pipe()?;
    let mut shell = Command::new("bash");
    shell
        .arg("-c")
        .arg(command)
        .current_dir(cwd)
        .envs([("PAGER", "cat"), ("GIT_PAGER", "cat"), ("TERM", "dumb"), ("GIT_TERMINAL_PROMPT", "0"), ("GIT_EDITOR", "true")])
        .stdin(Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer);
    let (mut child, mut group) = Group::spawn(&mut shell)?;
    // The pipe must close when the command ends, so sai keeps no writing end.
    drop(shell);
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
    let mut exited: Option<(i32, Instant)> = None;
    let outcome = loop {
        // After the shell has ended, its children may still write. The wait starts again with every piece of output.
        let children = exited.is_some() && wait_for_children();
        let quiet = match exited {
            Some((_, at)) if !children => DRAIN_LIMIT.saturating_sub(at.elapsed()).min(DRAIN_GRACE),
            _ => CHILDREN_POLL,
        };
        tokio::select! {
            read = reader.read(&mut buffer), if open => match read {
                Ok(0) | Err(_) => open = false,
                Ok(count) => on_data(&buffer[..count]),
            },
            status = child.wait(), if exited.is_none() => {
                let status = status?;
                exited = Some((status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)), Instant::now()));
            }
            _ = tokio::time::sleep(quiet), if exited.is_some() => {
                if let Some((code, _)) = exited.filter(|_| !(children && group.is_alive())) {
                    break Outcome::Exited { code, stopped_children: group.is_alive() };
                }
            }
            _ = &mut deadline => break Outcome::TimedOut,
            _ = cancel.cancelled() => break Outcome::Cancelled,
        }
        if let Some((code, _)) = exited.filter(|_| !open && !group.is_alive()) {
            break Outcome::Exited { code, stopped_children: false };
        }
    };

    if group.is_alive() {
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
