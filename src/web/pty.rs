use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::Stdio;
use std::ptr::null_mut;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::unix::AsyncFd;
use tokio::process::{Child, Command};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
}

/// Our side of a pseudo-terminal. When it is dropped, the program hears that its terminal was closed.
pub type Side = AsyncFd<OwnedFd>;

/// The signals that a terminal, its end or a user sends. A script that starts the server with `&` or `nohup` has turned some of them off,
/// which each program would inherit.
const SIGNALS: [i32; 7] = [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGTSTP, libc::SIGTTIN, libc::SIGTTOU];

/// Starts a program in a pseudo-terminal and a session of its own.
pub fn spawn(mut command: Command, size: Size) -> Result<(Child, Side)> {
    let (side, its) = open(size).context("Cannot open a terminal")?;
    // SAFETY: The descriptor belongs to `side` and stays open as long as it.
    let side = unsafe { AsyncFd::register(side) }?;
    command.stdin(its.try_clone()?).stdout(its.try_clone()?).stderr(Stdio::from(its));
    command.envs([("TERM", "xterm-256color"), ("COLORTERM", "truecolor")]);
    // The terminal of the server can be in tmux, but this one is not.
    command.env_remove("TMUX").env_remove("TMUX_PANE");
    let own_terminal = || unsafe {
        let has_failed = libc::setsid() == -1
            || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1
            || SIGNALS.iter().any(|kind| libc::signal(*kind, libc::SIG_DFL) == libc::SIG_ERR);
        if has_failed { Err(io::Error::last_os_error()) } else { Ok(()) }
    };
    let child = unsafe { command.pre_exec(own_terminal) }.spawn();
    let name = command.as_std().get_program().to_string_lossy();
    Ok((child.with_context(|| format!("Cannot start {name}"))?, side))
}

/// Returns our side and that of the program.
fn open(size: Size) -> io::Result<(OwnedFd, File)> {
    let (mut ours, mut its) = (0, 0);
    if unsafe { libc::openpty(&mut ours, &mut its, null_mut(), null_mut(), null_mut()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let (ours, its) = unsafe { (OwnedFd::from_raw_fd(ours), File::from_raw_fd(its)) };
    unsafe {
        // A program that inherits our side would keep the terminal open.
        libc::fcntl(ours.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(its.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(ours.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK);
    }
    set_size(&ours, size);
    Ok((ours, its))
}

pub fn set_size(side: &impl AsRawFd, size: Size) {
    let size = libc::winsize { ws_row: size.rows.max(1), ws_col: size.columns.max(1), ws_xpixel: 0, ws_ypixel: 0 };
    unsafe { libc::ioctl(side.as_raw_fd(), libc::TIOCSWINSZ as _, &size) };
}

/// The process that gets the keys, or the first one of its group. For a shell without a running program, it is the shell itself.
pub fn front(side: &Side) -> Option<i32> {
    Some(unsafe { libc::tcgetpgrp(side.as_raw_fd()) }).filter(|process| *process > 0)
}

pub fn read(side: &Side, buffer: &mut [u8]) -> io::Result<usize> {
    count(unsafe { libc::read(side.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) })
}

pub fn write(side: &Side, bytes: &[u8]) -> io::Result<usize> {
    count(unsafe { libc::write(side.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) })
}

fn count(result: isize) -> io::Result<usize> {
    usize::try_from(result).map_err(|_| io::Error::last_os_error())
}
