//! What `sai serve` tells the sai in its page besides the keys: lines of JSON in a pipe.
//! Through the terminal, a slow answer of the page would be read as keys.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::unix::pipe::{Receiver, Sender};
use tokio::process::Command;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::colors::Rgb;

/// The name of the terminal in the page, as `TERM_PROGRAM` has it.
const NAME: &str = "sai";
/// The variable with the descriptor of the pipe.
const PIPE: &str = "SAI_PAGE";

/// The backgrounds of the page, as in web/src/style.css.
const LIGHT: Rgb = (255, 255, 255);
const DARK: Rgb = (28, 28, 28);

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum News {
    /// The page has these colors now. Comes first.
    Colors { is_dark: bool },
    /// The user has pasted an image of this size, or 0 when there was neither an image nor a text.
    /// The data is in Base64, and empty for one that is too large. ctrl+v comes through the terminal, between the keys.
    Paste { bytes: usize, data: String, at: SystemTime },
}

/// Whether sai runs in the page, which can be on another computer.
pub fn is_in_browser() -> bool {
    std::env::var("TERM_PROGRAM").is_ok_and(|name| name == NAME)
}

pub fn background(is_dark: bool) -> Rgb {
    if is_dark { DARK } else { LIGHT }
}

/// Makes the program that this command starts the one in the page. What is sent to the result arrives there.
pub fn connect(command: &mut Command) -> io::Result<UnboundedSender<News>> {
    let (its, ours) = io::pipe()?;
    let mut ours = Sender::from_owned_fd(ours.into())?;
    let (sender, mut news) = unbounded_channel();
    tokio::spawn(async move {
        while let Some(news) = news.recv().await {
            let line = serde_json::to_string(&news).expect("these types have only text as keys") + "\n";
            // The program has ended.
            if ours.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });

    command.env("TERM_PROGRAM", NAME).env(PIPE, its.as_raw_fd().to_string());
    let keep =
        move || if unsafe { libc::fcntl(its.as_raw_fd(), libc::F_SETFD, 0) } == -1 { Err(io::Error::last_os_error()) } else { Ok(()) };
    unsafe { command.pre_exec(keep) };
    Ok(sender)
}

/// The pipe from `sai serve`, if there is one. No program that sai starts gets it.
///
/// # Safety
/// There can be no other thread yet, and it can be called only once.
pub unsafe fn take_pipe() -> Option<OwnedFd> {
    // The first three are those of the terminal.
    let number = std::env::var(PIPE).ok()?.parse().ok().filter(|number| *number > 2)?;
    unsafe {
        std::env::remove_var(PIPE);
        // Fails when the descriptor is not open.
        (libc::fcntl(number, libc::F_SETFD, libc::FD_CLOEXEC) != -1).then(|| OwnedFd::from_raw_fd(number))
    }
}

/// What sai hears from the page. Without a pipe, that is nothing.
pub struct Page(Option<Lines<BufReader<Receiver>>>);

impl Page {
    pub fn new(pipe: Option<OwnedFd>) -> Self {
        let receiver = pipe.and_then(|pipe| Receiver::from_owned_fd(pipe).ok());
        Self(receiver.map(|receiver| BufReader::new(receiver).lines()))
    }

    /// Can be cancelled without losing anything.
    pub async fn next(&mut self) -> Option<News> {
        let line = self.0.as_mut()?.next_line().await.ok()??;
        serde_json::from_str(&line).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backgrounds_are_those_of_the_page() {
        let hex = |(r, g, b): Rgb| format!("#{r:02x}{g:02x}{b:02x}");
        let line = format!("--background: light-dark({}, {});", hex(LIGHT), hex(DARK));
        assert!(include_str!("../web/src/style.css").contains(&line), "{line}");
    }
}
