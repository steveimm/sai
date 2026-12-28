use std::collections::{BTreeSet, HashMap};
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
/// A killed process can take a moment to free its memory. One of another user does not end at all.
const KILL_GRACE: Duration = Duration::from_secs(3);
const END_POLL: Duration = Duration::from_millis(20);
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

/// Lets programs fail that would wait for a terminal or an editor, and keeps their output plain.
const NO_TERMINAL: [(&str, &str); 5] =
    [("PAGER", "cat"), ("GIT_PAGER", "cat"), ("TERM", "dumb"), ("GIT_TERMINAL_PROMPT", "0"), ("GIT_EDITOR", "true")];

/// Lets git and ssh fail when they need a password. Without a terminal, they would open a window on the screen of this computer.
pub const NO_QUESTIONS: [(&str, &str); 3] = [("GIT_TERMINAL_PROMPT", "0"), ("GIT_ASKPASS", ""), ("SSH_ASKPASS_REQUIRE", "never")];

/// Those that lead git to another repository than that of the folder. They come from a hook in which sai was started.
pub const ELSEWHERE: [&str; 9] = [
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

/// How a command ended.
pub struct End {
    pub outcome: Outcome,
    /// Whether some processes could not be stopped and go on.
    pub has_survivors: bool,
}

/// All processes in the session of a command. They are killed when this is dropped.
pub struct Group {
    /// The session has the ID of the process that started it.
    id: Option<i32>,
}

impl Group {
    /// Starts a command in a session of its own.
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
        let group = Self::of(&child);
        Ok((child, group))
    }

    /// The group of a program that has started with a session of its own.
    pub fn of(child: &Child) -> Self {
        Self { id: child.id().map(|id| id as i32) }
    }

    /// The process groups with a process that has not ended yet. A program such as `timeout` has one of its own.
    fn running_groups(&self) -> BTreeSet<i32> {
        let Some(session) = self.id else { return BTreeSet::new() };
        let processes = all_processes();
        // Without /proc, as in some containers, only the group of the command itself is known.
        if processes.is_empty() {
            return (unsafe { libc::killpg(session, 0) } == 0).then_some(session).into_iter().collect();
        }

        let is_member = |process: &i32| unsafe { libc::getsid(*process) } == session && !has_ended(*process);
        let groups = processes.into_iter().filter(is_member).map(|process| unsafe { libc::getpgid(process) });
        groups.filter(|group| *group > 0).collect()
    }

    fn is_alive(&self) -> bool {
        !self.running_groups().is_empty()
    }

    pub fn signal(&self, signal: i32) {
        for group in self.running_groups() {
            unsafe { libc::killpg(group, signal) };
        }
    }

    /// Waits until all processes have ended.
    async fn wait(&self, child: &mut Child) {
        let _ = child.wait().await;
        while self.is_alive() {
            tokio::time::sleep(END_POLL).await;
        }
    }

    /// Ends all processes as a terminal does that is closed, and kills those that are still there after a moment.
    pub async fn hang_up(mut self, child: &mut Child) {
        self.signal(libc::SIGHUP);
        // One that was stopped hears it only when it goes on.
        self.signal(libc::SIGCONT);
        let _ = tokio::time::timeout(TERM_GRACE, self.wait(child)).await;
        self.end();
    }

    /// The first group besides that of the session itself.
    pub fn other(&self) -> Option<i32> {
        self.running_groups().into_iter().find(|group| Some(*group) != self.id)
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

#[cfg(target_os = "macos")]
fn all_processes() -> Vec<i32> {
    // Without a buffer, it returns a number with room for new ones.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let mut processes = vec![0; count.max(0) as usize];
    let count = unsafe { libc::proc_listallpids(processes.as_mut_ptr().cast(), size_of_val(&processes[..]) as i32) };
    processes.truncate(count.max(0) as usize);
    processes
}

#[cfg(not(target_os = "macos"))]
fn all_processes() -> Vec<i32> {
    let processes = fs::read_dir("/proc").into_iter().flatten().flatten();
    processes.filter_map(|process| process.file_name().to_str()?.parse().ok()).collect()
}

/// Ends a program as a terminal does that is closed. When it is still there after some time, it is killed with all that it has started.
pub async fn hang_up_or_kill(child: &mut Child, patience: Duration) {
    let Some(id) = child.id().map(|id| id as i32) else { return };
    unsafe { libc::kill(id, libc::SIGHUP) };
    if tokio::time::timeout(patience, child.wait()).await.is_ok() {
        return;
    }

    let parents: HashMap<i32, i32> = all_processes().into_iter().filter_map(|process| Some((process, parent_of(process)?))).collect();
    // On macOS, the first process can be its own parent. A way without a circle is not longer than the list.
    let above = |process: i32| std::iter::successors(Some(process), |process| parents.get(process).copied()).take(parents.len());
    let is_below = |process: &i32| above(*process).any(|above| above == id);
    let sessions: BTreeSet<i32> =
        parents.keys().filter(|process| is_below(process)).map(|process| unsafe { libc::getsid(*process) }).collect();
    for session in sessions.into_iter().filter(|session| *session > 0) {
        drop(Group { id: Some(session) });
    }
    // One that waits for a drive that is gone stays until the drive is back.
    let _ = tokio::time::timeout(KILL_GRACE, child.wait()).await;
}

/// How much memory the processes in a session have, in bytes.
pub fn memory_of(session: i32) -> u64 {
    all_processes().into_iter().filter(|process| unsafe { libc::getsid(*process) } == session).filter_map(memory).sum()
}

#[cfg(target_os = "macos")]
fn memory(process: i32) -> Option<u64> {
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = size_of_val(&info) as i32;
    let read = unsafe { libc::proc_pidinfo(process, libc::PROC_PIDTASKINFO, 0, (&raw mut info).cast(), size) };
    (read == size).then_some(info.pti_resident_size)
}

#[cfg(not(target_os = "macos"))]
fn memory(process: i32) -> Option<u64> {
    let numbers = fs::read_to_string(format!("/proc/{process}/statm")).ok()?;
    let pages: u64 = numbers.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages * unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64)
}

/// The name of the first program of a process group, or of another one when that has ended, as in `seq 9 | less`.
pub fn name_of_group(group: i32) -> Option<String> {
    let members = || all_processes().into_iter().filter(|process| unsafe { libc::getpgid(*process) } == group && !has_ended(*process));
    name_of(group).filter(|_| !has_ended(group)).or_else(|| members().find_map(name_of))
}

#[cfg(target_os = "macos")]
fn name_of(process: i32) -> Option<String> {
    let mut name = [0u8; 64];
    let length = unsafe { libc::proc_name(process, name.as_mut_ptr().cast(), name.len() as u32) };
    (length > 0).then(|| String::from_utf8_lossy(&name[..length as usize]).into_owned())
}

#[cfg(not(target_os = "macos"))]
fn name_of(process: i32) -> Option<String> {
    Some(fs::read_to_string(format!("/proc/{process}/comm")).ok()?.trim_end().into())
}

#[cfg(target_os = "macos")]
fn parent_of(process: i32) -> Option<i32> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = size_of_val(&info) as i32;
    let read = unsafe { libc::proc_pidinfo(process, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    (read == size).then_some(info.pbi_ppid as i32)
}

#[cfg(not(target_os = "macos"))]
fn parent_of(process: i32) -> Option<i32> {
    state_of(process)?.get(1)?.parse().ok()
}

/// The state of a process and the numbers that follow it. None on macOS, which has no /proc.
fn state_of(process: i32) -> Option<Vec<String>> {
    let stat = fs::read(format!("/proc/{process}/stat")).ok()?;
    let stat = String::from_utf8_lossy(&stat);
    // The name of the program is in parentheses and can contain anything.
    Some(stat.rsplit(')').next()?.split_whitespace().map(String::from).collect())
}

/// In some containers nothing collects ended processes, so they stay in their session.
fn has_ended(process: i32) -> bool {
    // On macOS, an ended process has no session.
    let Some(fields) = state_of(process) else { return cfg!(not(target_os = "macos")) };
    // A program whose first thread has ended has the same state, but it still has other threads.
    fields.first().is_some_and(|state| state == "Z") && fields.get(17).is_some_and(|threads| threads == "1")
}

/// Runs a shell command without input, see `run_program`.
pub async fn run(
    command: &str,
    cwd: &Path,
    timeout: Option<Duration>,
    cancel: &CancellationToken,
    wait_for_children: impl Fn() -> bool,
    on_data: impl FnMut(&[u8]),
) -> io::Result<End> {
    let mut shell = Command::new("bash");
    shell.arg("-c").arg(command).current_dir(cwd).stdin(Stdio::null());
    run_program(shell, timeout, cancel, wait_for_children, on_data).await.map_err(|error| match error.kind() {
        io::ErrorKind::NotFound if cwd.is_dir() => io::Error::new(error.kind(), "bash is not installed or not in PATH."),
        _ => error,
    })
}

/// Runs a program in its own session with stdout and stderr merged in order. The caller sets its input.
/// Children in the background are stopped when it ends. While `wait_for_children` says so, it lasts as long as they do.
pub async fn run_program(
    mut program: Command,
    timeout: Option<Duration>,
    cancel: &CancellationToken,
    wait_for_children: impl Fn() -> bool,
    mut on_data: impl FnMut(&[u8]),
) -> io::Result<End> {
    let (reader, writer) = io::pipe()?;
    program.envs(NO_TERMINAL).stdout(writer.try_clone()?).stderr(writer);
    let (mut child, mut group) = Group::spawn(&mut program)?;
    // The pipe must close when the program ends, so sai keeps no writing end.
    drop(program);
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
    let mut outcome = loop {
        // After the shell has ended, its children may still write. The wait starts again with every piece of output.
        let children = exited.is_some() && wait_for_children();
        let mut is_quiet = false;
        tokio::select! {
            read = reader.read(&mut buffer), if open => match read {
                Ok(0) | Err(_) => open = false,
                Ok(count) => on_data(&buffer[..count]),
            },
            status = child.wait(), if exited.is_none() => {
                let status = status?;
                exited = Some((status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)), Instant::now()));
            }
            _ = tokio::time::sleep(if children { CHILDREN_POLL } else { DRAIN_GRACE }), if exited.is_some() => is_quiet = true,
            _ = &mut deadline => break Outcome::TimedOut,
            _ = cancel.cancelled() => break Outcome::Cancelled,
        }
        let Some((code, at)) = exited else { continue };
        // Output that never pauses leaves no quiet moment, so the limit counts at any time.
        let is_over = !children && (is_quiet || at.elapsed() >= DRAIN_LIMIT);
        if is_over || ((is_quiet || !open) && !group.is_alive()) {
            break Outcome::Exited { code, stopped_children: false };
        }
    };

    let mut has_survivors = false;
    if group.is_alive() {
        group.signal(libc::SIGTERM);
        let ended = group.wait(&mut child);
        // What the processes print while they end still counts.
        let read = async {
            while let Ok(count @ 1..) = reader.read(&mut buffer).await {
                on_data(&buffer[..count]);
            }
        };
        let _ = tokio::time::timeout(TERM_GRACE, async { tokio::join!(ended, read) }).await;

        // A process can start another one before the signal reaches it.
        let killed = async {
            while group.is_alive() {
                group.signal(libc::SIGKILL);
                tokio::time::sleep(END_POLL).await;
            }
            child.wait().await
        };
        has_survivors = tokio::time::timeout(KILL_GRACE, killed).await.is_err();
        if let Outcome::Exited { stopped_children, .. } = &mut outcome {
            *stopped_children = !has_survivors;
        }
    }
    group.id = None;
    Ok(End { outcome, has_survivors })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_program_that_does_not_end_is_killed_with_all_that_it_has_started() {
        let folder = crate::files::TemporaryFolder::new(&std::env::temp_dir()).unwrap();
        let ids = folder.path().join("ids");
        // The second one is in a session of its own, as each command of sai. macOS has no command `setsid`.
        let own_session = "perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' bash -c 'echo $$ >> ids; sleep 300 & echo $! >> ids; wait'";
        let command = format!("trap '' HUP TERM; echo $$ >> ids; {own_session} & sleep 300");
        let mut bash = Command::new("bash");
        bash.args(["-c", &command]).current_dir(folder.path());
        let (mut child, mut group) = Group::spawn(&mut bash).unwrap();
        group.id = None;
        let read = || fs::read_to_string(&ids).unwrap_or_default().lines().map(|id| id.parse().unwrap()).collect::<Vec<i32>>();
        let all_started = async {
            while read().len() < 3 {
                tokio::time::sleep(END_POLL).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), all_started).await.expect("a program did not start");

        let started = Instant::now();
        hang_up_or_kill(&mut child, Duration::from_millis(200)).await;
        assert!(started.elapsed() >= Duration::from_millis(200));
        tokio::time::timeout(KILL_GRACE, async {
            while read().into_iter().any(|id| unsafe { libc::kill(id, 0) } == 0 && !has_ended(id)) {
                tokio::time::sleep(END_POLL).await;
            }
        })
        .await
        .expect("a program still runs");
    }

    #[tokio::test]
    async fn what_a_stopped_command_prints_at_its_end_counts() {
        let cancel = CancellationToken::new();
        let mut output = Vec::new();
        let on_data = |data: &[u8]| {
            output.extend_from_slice(data);
            cancel.cancel();
        };
        // A slow computer needs a while to start another program, and the shell has only `TERM_GRACE` for its last words.
        let command = "trap 'echo saved; exit' TERM; sleep 300 & echo ready; wait";
        let end = run(command, Path::new("/"), None, &cancel, || false, on_data).await.unwrap();
        assert_eq!((end.outcome, String::from_utf8(output).unwrap().as_str()), (Outcome::Cancelled, "ready\nsaved\n"));
    }
}
