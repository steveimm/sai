//! The background color of the terminal, and the logo in colors that fit it.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use crossterm::style::Colored;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};

pub type Rgb = (u8, u8, u8);

pub const LOGO: [&str; 6] = [
    "███████╗  █████╗  ██╗",
    "██╔════╝ ██╔══██╗ ██║",
    "███████╗ ███████║ ██║",
    "╚════██║ ██╔══██║ ██║",
    "███████║ ██║  ██║ ██║",
    "╚══════╝ ╚═╝  ╚═╝ ╚═╝",
];
/// The logo with its margins.
pub const LOGO_WIDTH: usize = 26;

/// A later answer would be read as keys. Over a slow connection, it can take a second.
const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
/// Sets a color and asks for it. A terminal without this color names another one, and what it prints of the question is erased.
const ASK_COLOR: &str = "\x1b[48;2;1;2;3m\x1bP$qm\x1b\\\x1b[0m\r\x1b[K";

/// The characters of the logo with its margins, each with its place in the gradient, from 0 at the top left to 1 at the bottom right.
pub fn logo_rows() -> impl Iterator<Item = Vec<(char, f32)>> {
    LOGO.iter().enumerate().map(|(row, text)| {
        let place = |column: usize| (row + column) as f32 / (LOGO.len() + LOGO_WIDTH) as f32;
        format!("  {text}   ").chars().enumerate().map(|(column, c)| (c, place(column))).collect()
    })
}

/// The color of the logo at a place in its gradient.
pub fn logo(at: f32, is_dark: bool) -> Rgb {
    let [start, middle, end] =
        if is_dark { [(219, 234, 254), (99, 168, 248), (59, 130, 246)] } else { [(96, 165, 250), (37, 99, 235), (30, 64, 175)] };
    if at < 0.5 { mix(middle, start, at * 2.0) } else { mix(end, middle, at * 2.0 - 1.0) }
}

pub fn mix(top: Rgb, bottom: Rgb, alpha: f32) -> Rgb {
    let mix = |a: u8, b: u8| (f32::from(a) * alpha + f32::from(b) * (1.0 - alpha)).round() as u8;
    (mix(top.0, bottom.0), mix(top.1, bottom.1), mix(top.2, bottom.2))
}

pub fn is_dark((r, g, b): Rgb) -> bool {
    0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b) <= 128.0
}

/// Whether the user wants no colors.
pub fn are_off() -> bool {
    Colored::ansi_color_disabled_memoized()
}

/// Whether the terminal shows any color, as far as the variables say it. SSH does not pass on `COLORTERM`.
fn named_truecolor() -> Option<bool> {
    if std::env::var("TERM").is_ok_and(|term| term.starts_with("screen")) {
        return Some(false);
    }
    std::env::var("COLORTERM").is_ok_and(|value| value == "truecolor" || value == "24bit").then_some(true)
}

/// Whether the terminal shows any color, and not only those of its palette. `reply` is what `ask` has returned.
pub fn has_truecolor(reply: &str) -> bool {
    named_truecolor().unwrap_or_else(|| reply.contains("48:2:") || reply.contains("48;2;")) && !are_off()
}

/// The background for a program without an interface. None when the terminal does not name it, or shows only the colors of its palette.
pub fn background() -> Option<Rgb> {
    // After `&` in a shell, asking the terminal would stop the program.
    let is_in_front = unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) == libc::getpgrp() };
    if !is_in_front || enable_raw_mode().is_err() {
        return None;
    }
    let input = ask();
    let _ = disable_raw_mode();
    // Until now, ctrl+c was a key like any other.
    if input.contains('\x03') {
        unsafe { libc::raise(libc::SIGINT) };
    }
    parse(&input).filter(|_| has_truecolor(&input))
}

/// Asks the terminal for its background color, and for its colors when that is not known.
/// Asks nothing when it shows only those of its palette. Otherwise, it answers the last question, which ends the wait.
/// Returns all input until then, because the user may already be typing. The terminal has to be in raw mode.
pub fn ask() -> String {
    let ask_color = match named_truecolor() {
        // The background then changes only a few characters in code, and GNU Screen gives the last answer before the others.
        Some(false) => return String::new(),
        Some(true) => "",
        None => ASK_COLOR,
    };
    let mut stdout = io::stdout();
    let _ = write!(stdout, "\x1b]11;?\x1b\\{ask_color}\x1b[c").and_then(|()| stdout.flush());

    let mut reply = Vec::new();
    // As large as the buffer of `stdin`, which would keep the rest of a longer input.
    let mut buffer = [0; 8 * 1024];
    let started = Instant::now();
    let answered = |reply: &[u8]| reply.windows(3).position(|bytes| bytes == b"\x1b[?").is_some_and(|at| reply[at..].contains(&b'c'));
    while !answered(&reply) {
        let left = QUERY_TIMEOUT.saturating_sub(started.elapsed()).as_millis() as i32;
        if left == 0 || !wait_for_input(left) {
            break;
        }
        let Ok(count @ 1..) = io::stdin().read(&mut buffer) else { break };
        reply.extend_from_slice(&buffer[..count]);
    }
    String::from_utf8_lossy(&reply).into_owned()
}

pub fn wait_for_input(millis: i32) -> bool {
    let mut poll = libc::pollfd { fd: io::stdin().as_raw_fd(), events: libc::POLLIN, revents: 0 };
    unsafe { libc::poll(&mut poll, 1, millis) > 0 && poll.revents & libc::POLLIN != 0 }
}

/// Reads `rgb:RRRR/GGGG/BBBB` with 1 to 4 digits per channel from an answer.
pub fn parse(reply: &str) -> Option<Rgb> {
    let digits = |text: &str| text.chars().take_while(char::is_ascii_hexdigit).collect::<String>();
    let mut channels = reply.split_once("rgb:")?.1.splitn(3, '/').map(|channel| {
        let hex = digits(channel);
        let largest = 16_u32.checked_pow(hex.len() as u32)?.checked_sub(1).filter(|&largest| largest > 0)?;
        Some((u32::from_str_radix(&hex, 16).ok()? * 255 / largest) as u8)
    });
    Some((channels.next()??, channels.next()??, channels.next()??))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_background_colors_of_any_precision() {
        assert_eq!(parse("\x1b]11;rgb:1e1e/2020/ffff\x1b\\\x1b[?62;c"), Some((30, 32, 255)));
        assert_eq!(parse("\x1b]11;rgb:f/0/8\x07"), Some((255, 0, 136)));
        assert_eq!(parse("\x1b[?62;c"), None);
    }
}
