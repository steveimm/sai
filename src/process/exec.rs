use std::fs;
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
pub struct Group {
    id: Option<i32>,
    /// The process that was seen running last. Looking there first saves a search through all processes.
    seen: i32,
}

impl Group {
    /// Starts a command in a session of its own, whose ID is also that of the process group.
    /// Without sai's terminal, a program such as sudo cannot write over the screen or wait for keys.
    pub fn spawn(command: &mut Command) -> io::Result<(Child, Self)> {
        let new_session = || if unsafe { libc::setsid() } == -1 { Err(io::Error::last_os_error()) } else { Ok(()) };
        let child = unsafe { command.pre_exec(new_session) }.spawn().map_err(|error| match command.as_std().get_current_dir() {
            // The error would look as if the program did not exist.
            Some(folder) if error.kind() == io::ErrorKind::NotFound && !folder.is_dir() => {
                io::Error::new(error.kind(), format!("The folder {} does not exist.", folder.display()))
            }
            _ => error,
        })?;
        let group = Self { id: child.id().map(|id| id as i32), seen: 0 };
        Ok((child, group))
    }

    /// Whether a process of the group has not ended yet. In some containers nothing collects ended processes, so they stay in it.
    fn is_alive(&mut self) -> bool {
        let Some(group) = self.id.filter(|id| unsafe { libc::killpg(*id, 0) } == 0) else { return false };
        // Without /proc, as on macOS, every member counts.
        let Ok(processes) = fs::read_dir("/proc") else { return true };
        let ids = processes.flatten().filter_map(|process| process.file_name().to_str()?.parse().ok());
        let found = std::iter::once(self.seen).chain(ids).find(|id| is_running(*id, group));
        self.seen = found.unwrap_or(0);
        found.is_some()
    }

    pub fn signal(&self, signal: i32) {
        if let Some(group) = self.id {
            unsafe { libc::killpg(group, signal) };
        }
    }

    /// Kills what is left after the first process was collected. Then the system can give its ID to another program.
    pub fn end(&mut self) {
        self.signal(libc::SIGKILL);
        self.id = None;
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.signal(libc::SIGKILL);
    }
}

fn is_running(process: i32, group: i32) -> bool {
    let stat = fs::read(format!("/proc/{process}/stat")).unwrap_or_default();
    let stat = String::from_utf8_lossy(&stat);
    // The name of the program is in parentheses and can contain anything. The state and the numbers follow it.
    let fields: Vec<&str> = stat.rsplit(')').next().unwrap_or_default().split_whitespace().collect();
    let [state, _parent, member_of, ..] = fields[..] else { return false };
    // A program whose first thread has ended has the same state, but it still has other threads.
    let has_ended = state == "Z" && fields.get(17) == Some(&"1");
    member_of == group.to_string() && !has_ended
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
    group.id = None;
    Ok(outcome)
}
