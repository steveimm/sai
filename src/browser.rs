//! What `sai serve` and the sai in its page tell each other besides the keys.
//! Through the terminal, a slow answer of the page would be read as keys.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::process::Command;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::colors::Rgb;
use crate::session::Session;

/// The name of the terminal in the page, as `TERM_PROGRAM` has it.
const NAME: &str = "sai";
/// The variable with the descriptor of the socket.
const SOCKET: &str = "SAI_PAGE";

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

/// What a running sai tells the server, also while no tab shows it.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Report {
    Session(Info),
    /// Where typed text goes now, or None while a question or a dialog takes the keys.
    Input {
        area: Option<Area>,
    },
}

/// A part of the terminal. The first column and the first row are 0.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Area {
    pub column: u16,
    pub row: u16,
    pub columns: u16,
    pub rows: u16,
}

/// The session that a running sai shows. Its name and folder can both change.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Info {
    pub folder: String,
    pub name: String,
}

/// Whether sai runs in the page, which can be on another computer.
pub fn is_in_browser() -> bool {
    std::env::var("TERM_PROGRAM").is_ok_and(|name| name == NAME)
}

pub fn background(is_dark: bool) -> Rgb {
    if is_dark { DARK } else { LIGHT }
}

fn split(stream: UnixStream) -> io::Result<(Lines<BufReader<OwnedReadHalf>>, OwnedWriteHalf)> {
    stream.set_nonblocking(true)?;
    let (input, output) = tokio::net::UnixStream::from_std(stream)?.into_split();
    Ok((BufReader::new(input).lines(), output))
}

fn writer<T: Serialize + Send + 'static>(mut output: OwnedWriteHalf) -> UnboundedSender<T> {
    let (sender, mut messages) = unbounded_channel::<T>();
    tokio::spawn(async move {
        while let Some(message) = messages.recv().await {
            let line = serde_json::to_string(&message).expect("these types have only text as keys") + "\n";
            if output.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    sender
}

/// The program gets the colors and pasted images, and `hear` what it reports.
pub fn connect(command: &mut Command, hear: impl Fn(Report) + Send + 'static) -> io::Result<UnboundedSender<News>> {
    let (its, ours) = UnixStream::pair()?;
    let (mut input, output) = split(ours)?;
    tokio::spawn(async move {
        while let Ok(Some(line)) = input.next_line().await {
            if let Ok(report) = serde_json::from_str(&line) {
                hear(report);
            }
        }
    });

    command.env("TERM_PROGRAM", NAME).env(SOCKET, its.as_raw_fd().to_string());
    let keep =
        move || if unsafe { libc::fcntl(its.as_raw_fd(), libc::F_SETFD, 0) } == -1 { Err(io::Error::last_os_error()) } else { Ok(()) };
    unsafe { command.pre_exec(keep) };
    Ok(writer(output))
}

/// The socket from `sai serve`, if there is one. No program that sai starts gets it.
///
/// # Safety
/// There can be no other thread yet, and it can be called only once.
pub unsafe fn take_socket() -> Option<OwnedFd> {
    // The first three are those of the terminal.
    let number = std::env::var(SOCKET).ok()?.parse().ok().filter(|number| *number > 2)?;
    unsafe {
        std::env::remove_var(SOCKET);
        // Fails when the descriptor is not open.
        (libc::fcntl(number, libc::F_SETFD, libc::FD_CLOEXEC) != -1).then(|| OwnedFd::from_raw_fd(number))
    }
}

/// The connection to the server, absent in a normal terminal.
#[derive(Default)]
pub struct Page {
    input: Option<Lines<BufReader<OwnedReadHalf>>>,
    output: Option<UnboundedSender<Report>>,
    /// What was reported last.
    input_area: Option<Area>,
}

impl Page {
    pub fn new(socket: Option<OwnedFd>) -> io::Result<Self> {
        let Some(socket) = socket else { return Ok(Self::default()) };
        let (input, output) = split(socket.into())?;
        Ok(Self { input: Some(input), output: Some(writer(output)), input_area: None })
    }

    pub fn report(&self, session: &Session) {
        if let Some(output) = &self.output {
            let name = session.name().map_or_else(|| format!("sai-{}", session.id), String::from);
            let _ = output.send(Report::Session(Info { folder: session.cwd.display().to_string(), name }));
        }
    }

    pub fn report_input(&mut self, area: Option<Area>) {
        if let Some(output) = &self.output
            && self.input_area != area
        {
            self.input_area = area;
            let _ = output.send(Report::Input { area });
        }
    }

    /// Can be cancelled without losing anything.
    pub async fn next(&mut self) -> Option<News> {
        let line = self.input.as_mut()?.next_line().await.ok()??;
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
