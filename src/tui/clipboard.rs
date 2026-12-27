use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;

use crate::browser::is_in_browser;
use crate::llm::message::MAX_IMAGE_BYTES;
use crate::tui::draft::Image;

/// The tools of X, which reach the clipboard of the user over SSH too when the display is forwarded.
const X_COPY: &[&[&str]] = &[&["xclip", "-selection", "clipboard"], &["xsel", "-bi"]];
const X_IMAGE: &[&str] = &["xclip", "-selection", "clipboard", "-t", "image/png", "-o"];
const X_TEXT: &[&str] = &["xclip", "-selection", "clipboard", "-o"];

const NOTHING: &str = "No image or text found on the clipboard.";

/// Terminals ignore longer sequences.
const MAX_OSC52: usize = 100_000;
/// How long the interface waits for a tool that copies.
const TOOL_TIME: Duration = Duration::from_millis(500);

fn has(variable: &str) -> bool {
    std::env::var_os(variable).is_some_and(|value| !value.is_empty())
}

/// Over SSH, the tools use the clipboard of the wrong computer, except those of X with a forwarded display.
fn is_remote() -> bool {
    has("SSH_CONNECTION") || has("SSH_TTY")
}

/// The name of a forwarded display starts with a host, such as `localhost:10.0`, and that of one on this computer with a colon.
fn has_forwarded_display() -> bool {
    std::env::var("DISPLAY").is_ok_and(|display| !display.is_empty() && !display.starts_with(':'))
}

pub enum Copied {
    ByTool,
    /// The terminal may ignore it. The sequence still has to be sent to it, unless tmux did that.
    ByTerminal(Option<String>),
}

/// Copies text with the system's own tool, or else through the terminal.
pub fn copy(text: &str) -> Result<Copied, &'static str> {
    let commands: &[&[&str]] = if is_in_browser() {
        &[]
    } else if is_remote() {
        if has_forwarded_display() { X_COPY } else { &[] }
    } else if cfg!(target_os = "macos") {
        // Without a locale, pbcopy and pbpaste do not use UTF-8.
        &[&["env", "LC_ALL=en_US.UTF-8", "pbcopy"]]
    } else if has("WAYLAND_DISPLAY") {
        &[&["wl-copy", "-t", "text/plain"], X_COPY[0], X_COPY[1]]
    } else if has("DISPLAY") {
        X_COPY
    } else {
        &[]
    };
    if commands.iter().any(|command| pipe(command, text)) {
        return Ok(Copied::ByTool);
    }
    // By default, tmux ignores sequences for the clipboard. Versions before 3.2 do not know this option.
    if has("TMUX") && pipe(&["tmux", "load-buffer", "-w", "-"], text) {
        return Ok(Copied::ByTerminal(None));
    }

    let encoded = BASE64_STANDARD.encode(text);
    if encoded.len() > MAX_OSC52 {
        return Err("The text is too long for the terminal's clipboard.");
    }
    let sequence = format!("\x1b]52;c;{encoded}\x07");
    // tmux passes the sequence on only when it is wrapped.
    let sequence = if has("TMUX") { format!("\x1bPtmux;{}\x1b\\", sequence.replace('\x1b', "\x1b\x1b")) } else { sequence };
    Ok(Copied::ByTerminal(Some(sequence)))
}

/// Gives the text to a program and says whether that worked.
/// The program gets a process group of its own, so that it can outlive sai.
fn pipe(command: &[&str], text: &str) -> bool {
    let child = Command::new(command[0])
        .args(&command[1..])
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    let Ok(mut child) = child else { return false };

    let text = text.to_string();
    let (done, worked) = mpsc::channel();
    std::thread::spawn(move || {
        let written = child.stdin.take().is_some_and(|mut input| input.write_all(text.as_bytes()).is_ok());
        let succeeded = child.wait().is_ok_and(|status| status.success());
        done.send(written && succeeded)
    });
    // Most tools end at once and leave a process that serves the clipboard. One that is still running does this itself.
    worked.recv_timeout(TOOL_TIME).unwrap_or(true)
}

pub enum Pasted {
    Image(Image),
    Text(String),
}

/// None for data that is not an image.
fn image(data: &[u8]) -> Option<Result<Pasted, &'static str>> {
    let image = Image::new(data)?;
    let fits = data.len() as u64 <= MAX_IMAGE_BYTES;
    Some(if fits { Ok(Pasted::Image(image)) } else { Err("The image on the clipboard is larger than 10 MB.") })
}

/// The same for what the page has found on the clipboard of its computer, in Base64.
pub fn from_page(data: Option<&str>) -> Result<Pasted, &'static str> {
    let data = BASE64_STANDARD.decode(data.ok_or(NOTHING)?).unwrap_or_default();
    image(&data).unwrap_or(Err("Only images in PNG, JPEG, GIF and WebP can be pasted."))
}

/// The image or the text on the clipboard. The error says why there is none.
pub fn paste() -> Result<Pasted, &'static str> {
    let (images, texts): (&[&[&str]], &[&[&str]]) = if is_remote() {
        if !has_forwarded_display() {
            return Err("Paste text with the key of the terminal. Images need ssh -X or sai serve");
        }
        (&[X_IMAGE], &[X_TEXT])
    } else if cfg!(target_os = "macos") {
        (&[&["pngpaste", "-"]], &[&["env", "LC_ALL=en_US.UTF-8", "pbpaste"]])
    } else {
        (&[&["wl-paste", "-n", "-t", "image/png"], X_IMAGE], &[&["wl-paste", "-n"], X_TEXT])
    };
    let read = |command: &&[&str]| {
        let output = Command::new(command[0]).args(&command[1..]).stdin(Stdio::null()).stderr(Stdio::null()).output();
        output.ok().map(|output| output.stdout)
    };

    let mut has_image_tool = false;
    for data in images.iter().filter_map(read) {
        has_image_tool = true;
        if let Some(pasted) = image(&data) {
            return pasted;
        }
    }
    if let Some(text) = texts.iter().filter_map(read).filter_map(|data| String::from_utf8(data).ok()).find(|text| !text.is_empty()) {
        return Ok(Pasted::Text(text));
    }
    Err(match has_image_tool {
        true => NOTHING,
        false if is_remote() => "Install xclip on the computer with sai to paste with ctrl+v",
        false if cfg!(target_os = "macos") => "No text found on the clipboard. Pasting an image needs pngpaste",
        false => "Install wl-clipboard or xclip to paste with ctrl+v",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_page_sends_is_an_image_that_a_model_takes() {
        let error = |data: &[u8]| from_page(Some(&BASE64_STANDARD.encode(data))).err().unwrap();
        let mut large = b"\x89PNG".to_vec();
        large.resize(MAX_IMAGE_BYTES as usize, 0);
        assert!(matches!(from_page(Some(&BASE64_STANDARD.encode(&large))), Ok(Pasted::Image(image)) if image.mime == "image/png"));
        large.push(0);
        assert!(error(&large).contains("larger than 10 MB"));

        assert!(error(b"BM").contains("PNG, JPEG, GIF and WebP"));
        assert_eq!(from_page(None).err(), Some(NOTHING));
    }

    #[test]
    fn a_tool_that_fails_has_not_copied() {
        assert!(pipe(&["sh", "-c", "cat"], "text"));
        assert!(pipe(&["sleep", "1"], "text"));

        assert!(!pipe(&["sh", "-c", "cat; exit 1"], "text"));
        assert!(!pipe(&["sai-missing-tool"], "text"));
    }
}
