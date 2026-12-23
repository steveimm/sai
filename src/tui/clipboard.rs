use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;

use crate::tools::read::image_mime;
use crate::tui::draft::Image;

/// Terminals ignore longer sequences.
const MAX_OSC52: usize = 100_000;

fn has(variable: &str) -> bool {
    std::env::var_os(variable).is_some_and(|value| !value.is_empty())
}

/// Copies text with the system's own tool. Returns the sequence to send to the terminal when that is needed as well.
pub fn copy(text: &str) -> Result<Option<String>, &'static str> {
    let remote = has("SSH_CONNECTION") || has("SSH_TTY");
    let commands: &[&[&str]] = if cfg!(target_os = "macos") {
        &[&["pbcopy"]]
    } else if has("WAYLAND_DISPLAY") {
        &[&["wl-copy", "-t", "text/plain"], &["xclip", "-selection", "clipboard"], &["xsel", "-bi"]]
    } else if has("DISPLAY") {
        &[&["xclip", "-selection", "clipboard"], &["xsel", "-bi"]]
    } else {
        &[]
    };
    for command in commands.iter().filter(|_| !remote) {
        if let Some(mut child) = pipe(command, text) {
            // The tools stay alive to serve the clipboard.
            std::thread::spawn(move || child.wait());
            return Ok(None);
        }
    }
    // By default, tmux ignores sequences for the clipboard. Versions before 3.2 do not know this option.
    let by_tmux = || pipe(&["tmux", "load-buffer", "-w", "-"], text)?.wait().ok();
    if has("TMUX") && by_tmux().is_some_and(|status| status.success()) {
        return Ok(None);
    }

    let encoded = BASE64_STANDARD.encode(text);
    if encoded.len() > MAX_OSC52 {
        return Err("The text is too long for the terminal's clipboard.");
    }
    let sequence = format!("\x1b]52;c;{encoded}\x07");
    // tmux passes the sequence on only when it is wrapped.
    Ok(Some(if has("TMUX") { format!("\x1bPtmux;{}\x1b\\", sequence.replace('\x1b', "\x1b\x1b")) } else { sequence }))
}

/// Starts a program with the text as its input. It gets a process group of its own, so that it can outlive sai.
fn pipe(command: &[&str], text: &str) -> Option<Child> {
    let child = Command::new(command[0])
        .args(&command[1..])
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    let mut child = child.ok()?;
    child.stdin.take()?.write_all(text.as_bytes()).ok()?;
    Some(child)
}

pub const IMAGE_TOOLS: &str = if cfg!(target_os = "macos") { "pngpaste" } else { "wl-paste or xclip" };

/// The image on the clipboard, if there is one.
pub fn image() -> Option<Image> {
    let commands: &[&[&str]] = if cfg!(target_os = "macos") {
        &[&["pngpaste", "-"]]
    } else {
        &[&["wl-paste", "-n", "-t", "image/png"], &["xclip", "-selection", "clipboard", "-t", "image/png", "-o"]]
    };
    commands.iter().find_map(|command| {
        let output = Command::new(command[0]).args(&command[1..]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        let mime = image_mime(&output.stdout)?;
        Some(Image { mime: mime.into(), data: BASE64_STANDARD.encode(&output.stdout) })
    })
}
