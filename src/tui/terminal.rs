use std::io::{self, BufWriter, Read, Stdout, Write};
use std::mem::ManuallyDrop;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange, EnableMouseCapture, KeyCode,
    KeyEvent, KeyModifiers, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::style::{Colored, Print};
use crossterm::terminal::{
    BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{cursor, execute, queue};
use ratatui::Frame;
use ratatui::backend::CrosstermBackend;
use ratatui::buffer::{Buffer, CellDiffOption, CellWidth};
use ratatui::style::Color;

use crate::text::skip_escape;
use crate::tui::theme::Theme;

/// A later answer would be read as keys. Over a slow connection, it can take a second.
const QUERY_TIMEOUT: Duration = Duration::from_secs(2);
/// How long input must be quiet before the shell gets the terminal back.
const DRAIN_QUIET: i32 = 30;

const SAVE_TITLE: &str = "\x1b[22;0t";
const RESTORE_TITLE: &str = "\x1b[23;0t";

static ACTIVE: AtomicBool = AtomicBool::new(false);

type Inner = ratatui::Terminal<CrosstermBackend<BufWriter<Stdout>>>;

/// Starts with an empty screen, which is what the terminal shows after `enter`.
fn blank() -> io::Result<Inner> {
    ratatui::Terminal::new(CrosstermBackend::new(BufWriter::with_capacity(64 * 1024, io::stdout())))
}

/// The full-screen terminal. The shell's screen comes back when it is dropped, also after a panic.
pub struct Terminal {
    /// Not dropped at the end, because ratatui then shows the cursor and panics when the terminal is gone.
    inner: ManuallyDrop<Inner>,
    title: String,
}

fn enter() -> io::Result<()> {
    enable_raw_mode()?;
    ACTIVE.store(true, Ordering::SeqCst);
    execute!(
        io::stdout(),
        Print(SAVE_TITLE),
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableFocusChange,
        EnableMouseCapture,
        // Without this, esc followed quickly by a letter arrives as alt and that letter.
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    )
}

pub fn restore() {
    if !ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }
    let _ = execute!(
        io::stdout(),
        PopKeyboardEnhancementFlags,
        DisableMouseCapture,
        DisableFocusChange,
        DisableBracketedPaste,
        EndSynchronizedUpdate,
        cursor::SetCursorStyle::DefaultUserShape,
        cursor::Show,
        LeaveAlternateScreen,
        Print(RESTORE_TITLE)
    );
    // Reports that are still on their way must not end up in the shell's prompt.
    let mut buffer = [0; 1024];
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(500) && wait_for_input(DRAIN_QUIET) {
        if !matches!(io::stdin().read(&mut buffer), Ok(1..)) {
            break;
        }
    }
    let _ = disable_raw_mode();
}

fn wait_for_input(millis: i32) -> bool {
    let mut poll = libc::pollfd { fd: io::stdin().as_raw_fd(), events: libc::POLLIN, revents: 0 };
    unsafe { libc::poll(&mut poll, 1, millis) > 0 && poll.revents & libc::POLLIN != 0 }
}

impl Terminal {
    /// Also returns the keys that the user has pressed so far.
    pub fn new() -> Result<(Self, Vec<KeyEvent>)> {
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            hook(info);
        }));

        enable_raw_mode()?;
        let truecolor = std::env::var("COLORTERM").is_ok_and(|value| value == "truecolor" || value == "24bit")
            && !std::env::var("TERM").is_ok_and(|term| term.starts_with("screen"))
            && !Colored::ansi_color_disabled_memoized();
        let input = ask_for_color();
        Theme::new(parse_color(&input), truecolor).install();
        enter()?;
        Ok((Self { inner: ManuallyDrop::new(blank()?), title: String::new() }, typed_keys(&input)))
    }

    /// Draws one frame. The terminal shows it at once, so no half-drawn state is visible.
    pub fn draw(&mut self, render: impl FnOnce(&mut Frame)) -> io::Result<()> {
        // After a panic in a task, the shell has its screen back.
        if !ACTIVE.load(Ordering::SeqCst) {
            return Ok(());
        }
        queue!(self.inner.backend_mut(), BeginSynchronizedUpdate)?;
        self.inner.draw(|frame| {
            render(frame);
            mark_covered_cells(frame.buffer_mut());
            if Colored::ansi_color_disabled_memoized() {
                remove_colors(frame.buffer_mut());
            }
        })?;
        queue!(self.inner.backend_mut(), EndSynchronizedUpdate)?;
        io::Write::flush(self.inner.backend_mut())
    }

    /// Gives the terminal to another program and takes it back afterwards.
    pub fn suspended<T>(&mut self, work: impl FnOnce() -> T) -> Result<T> {
        restore();
        let result = work();
        enter()?;
        *self.inner = blank()?;
        self.show_title()?;
        Ok(result)
    }

    /// Stops sai like ctrl+z does in the shell, until it is continued.
    pub fn stop(&mut self) -> Result<()> {
        self.suspended(|| unsafe { libc::kill(0, libc::SIGTSTP) }).map(drop)
    }

    pub fn set_title(&mut self, title: String) -> io::Result<()> {
        self.title = title;
        self.show_title()
    }

    fn show_title(&mut self) -> io::Result<()> {
        self.write(&format!("\x1b]0;{}\x07", self.title))
    }

    pub fn write(&mut self, sequence: &str) -> io::Result<()> {
        let backend = self.inner.backend_mut();
        backend.write_all(sequence.as_bytes())?;
        io::Write::flush(backend)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        restore();
    }
}

/// Marks the cells that a wide symbol covers, so that ratatui clears them once the symbol is gone.
/// Otherwise vowel signs stay on the screen in terminals that keep them in a cell of their own, such as tmux.
fn mark_covered_cells(buffer: &mut Buffer) {
    for row in buffer.content.chunks_mut(usize::from(buffer.area.width).max(1)) {
        for x in 0..row.len() {
            let width = usize::from(row[x].cell_width());
            // Some terminals draw a symbol with U+FE0F in one cell, so ratatui prints the next one too.
            if width > 1 && !row[x].symbol().contains('\u{fe0f}') {
                for cell in row.iter_mut().skip(x + 1).take(width - 1) {
                    cell.set_diff_option(CellDiffOption::Skip);
                }
            }
        }
    }
}

/// With NO_COLOR, crossterm writes a change of color as a reset, which would also end bold, dim and reversed text.
fn remove_colors(buffer: &mut Buffer) {
    for cell in &mut buffer.content {
        (cell.fg, cell.bg) = (Color::Reset, Color::Reset);
    }
}

/// Asks the terminal for its background color. Every terminal answers the second question, which ends the wait.
/// Returns all input until then, because the user may already be typing.
fn ask_for_color() -> String {
    let mut stdout = io::stdout();
    let _ = stdout.write_all(b"\x1b]11;?\x1b\\\x1b[c").and_then(|()| stdout.flush());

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

/// The keys that the user has pressed, without the answers and keys that send a sequence. Enter becomes a line break, so it sends nothing.
fn typed_keys(input: &str) -> Vec<KeyEvent> {
    let mut text = String::new();
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => skip_escape(&mut chars),
            '\r' => text.push('\n'),
            c => text.push(c),
        }
    }

    let key = |c| match c {
        '\t' => Some(KeyCode::Tab.into()),
        '\x7f' => Some(KeyCode::Backspace.into()),
        '\x01'..='\x1a' => Some(KeyEvent::new(KeyCode::Char((c as u8 + b'`').into()), KeyModifiers::CONTROL)),
        c => (!c.is_control()).then(|| KeyCode::Char(c).into()),
    };
    text.trim_matches('\n').chars().filter_map(key).collect()
}

/// Reads `rgb:RRRR/GGGG/BBBB` with 1 to 4 digits per channel.
fn parse_color(reply: &str) -> Option<(u8, u8, u8)> {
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
        assert_eq!(parse_color("\x1b]11;rgb:1e1e/2020/ffff\x1b\\\x1b[?62;c"), Some((30, 32, 255)));
        assert_eq!(parse_color("\x1b]11;rgb:f/0/8\x07"), Some((255, 0, 136)));
        assert_eq!(parse_color("\x1b[?62;c"), None);
    }

    #[test]
    fn keys_pressed_around_the_answers_are_kept() {
        let keys = |input| {
            let name = |key: &KeyEvent| match key.code {
                KeyCode::Char(c) if key.modifiers.is_empty() => c.to_string(),
                code => format!("<{}{code}>", key.modifiers),
            };
            typed_keys(input).iter().map(name).collect::<String>()
        };
        assert_eq!(keys("fix\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\ thé\x1b[?62;22c b\x1b[Dug\r"), "fix thé bug");
        assert_eq!(keys("\x1b]11;rgb:f/0/8\x07\x1b[?62;c\r\r"), "");
        assert_eq!(keys("esc\x1b\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\\x1b\x1b[?62;22c"), "esc");
        assert_eq!(keys("fixx\x7f\x15a\rb"), "fixx<Backspace><Controlu>a<Controlj>b");
    }

    #[test]
    fn a_wide_symbol_is_cleared_with_all_its_cells() {
        let frame = |text| {
            let mut buffer = Buffer::with_lines([text]);
            mark_covered_cells(&mut buffer);
            buffer
        };
        let printed = |before: &Buffer, after: &Buffer| {
            before.diff(after).iter().map(|(x, _, cell)| (*x, cell.symbol().to_string())).collect::<Vec<_>>()
        };
        let letter = frame("हि a");
        assert_eq!(printed(&letter, &letter), []);
        assert_eq!(printed(&letter, &frame("   a")), [(0, " ".into()), (1, " ".into())]);
        assert_eq!(printed(&frame("   a"), &letter), [(0, "हि".into())]);
        assert_eq!(printed(&frame("a a"), &frame("⌨️ ")), [(0, "⌨️".into()), (2, " ".into())]);
    }
}
