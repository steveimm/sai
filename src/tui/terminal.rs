use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::mem::ManuallyDrop;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange, EnableMouseCapture, KeyCode,
    KeyEvent, KeyModifiers, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::style::Print;
use crossterm::terminal::{
    BeginSynchronizedUpdate, Clear, ClearType, DisableLineWrap, EnableLineWrap, EndSynchronizedUpdate, EnterAlternateScreen,
    LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{cursor, execute, queue};
use ratatui::Frame;
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::buffer::{Buffer, Cell, CellDiffOption};
use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::colors::{self, wait_for_input};
use crate::text::skip_escape;
use crate::tui::theme::Theme;

/// How long input must be quiet before the shell gets the terminal back.
const DRAIN_QUIET: i32 = 30;

const SAVE_TITLE: &str = "\x1b[22;0t";
const RESTORE_TITLE: &str = "\x1b[23;0t";

static ACTIVE: AtomicBool = AtomicBool::new(false);

type Inner = ratatui::Terminal<CrosstermBackend<Output>>;

/// Collects a frame, because ratatui flushes in the middle of one.
/// The cursor is then visible behind the last cell that has changed.
#[derive(Clone, Default)]
struct Output(Rc<RefCell<Vec<u8>>>);

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Starts with an empty screen, which is what the terminal shows after `enter`.
fn blank(output: &Output) -> io::Result<Inner> {
    ratatui::Terminal::new(CrosstermBackend::new(output.clone()))
}

/// The full-screen terminal. The shell's screen comes back when it is dropped, also after a panic.
pub struct Terminal {
    /// Not dropped at the end, because ratatui then shows the cursor and panics when the terminal is gone.
    inner: ManuallyDrop<Inner>,
    output: Output,
    /// The last frame.
    shown: Buffer,
    title: String,
}

fn enter() -> io::Result<()> {
    enable_raw_mode()?;
    ACTIVE.store(true, Ordering::SeqCst);
    execute!(
        io::stdout(),
        Print(SAVE_TITLE),
        EnterAlternateScreen,
        // A row that the terminal draws wider than expected must not go on in the next one.
        DisableLineWrap,
        EnableBracketedPaste,
        EnableFocusChange,
        EnableMouseCapture,
        // Without this, esc followed quickly by a letter arrives as alt and that letter.
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    )
}

pub fn restore() {
    let _output = io::stdout().lock();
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
        EnableLineWrap,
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

impl Terminal {
    /// Also returns the keys that the user has pressed so far.
    pub fn new() -> Result<(Self, Vec<KeyEvent>)> {
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            hook(info);
        }));

        enable_raw_mode()?;
        let input = colors::ask();
        Theme::new(colors::parse(&input), colors::has_truecolor()).install();
        enter()?;
        let output = Output::default();
        let inner = ManuallyDrop::new(blank(&output)?);
        Ok((Self { inner, output, shown: Buffer::default(), title: String::new() }, typed_keys(&input)))
    }

    /// Takes over the colors that the terminal has now, and returns the keys that the user has pressed meanwhile.
    /// Without an answer, the colors stay.
    pub fn recolor(&mut self) -> Vec<KeyEvent> {
        let input = colors::ask();
        if let Some(background) = colors::parse(&input) {
            Theme::new(Some(background), colors::has_truecolor()).install();
        }
        typed_keys(&input)
    }

    /// Draws one frame in a single write, because some terminals ignore synchronized updates, such as GNOME Terminal.
    pub fn draw(&mut self, render: impl FnOnce(&mut Frame)) -> io::Result<()> {
        // After a panic in a task, the shell has its screen back.
        // `restore` waits for this lock, so it never comes in the middle of a frame.
        let _output = io::stdout().lock();
        if !ACTIVE.load(Ordering::SeqCst) {
            return Ok(());
        }
        queue!(self.inner.backend_mut(), BeginSynchronizedUpdate)?;
        let mut rows = Vec::new();
        self.inner.draw(|frame| {
            render(frame);
            if colors::are_off() {
                remove_colors(frame.buffer_mut());
            }
            rows = take_uncertain_rows(&mut self.shown, frame.buffer_mut());
        })?;

        let backend = self.inner.backend_mut();
        for row in &rows {
            let mut blank = row.clone();
            blank.content.iter_mut().for_each(|cell| _ = cell.set_symbol(" "));
            queue!(backend, cursor::SavePosition, cursor::MoveTo(0, row.area.y), Clear(ClearType::CurrentLine))?;
            // The background comes first, or a blank would cover the end of a word that is wider than expected.
            backend.draw(Buffer::empty(row.area).diff_iter(&blank))?;
            backend.draw(blank.diff_iter(row))?;
            queue!(backend, cursor::RestorePosition)?;
        }
        queue!(backend, EndSynchronizedUpdate)?;
        write(&self.output.0.take())
    }

    /// Gives the terminal to another program and takes it back afterwards.
    pub fn suspended<T>(&mut self, work: impl FnOnce() -> T) -> Result<T> {
        restore();
        let result = work();
        enter()?;
        *self.inner = blank(&self.output)?;
        self.shown = Buffer::default();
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
        write(sequence.as_bytes())
    }
}

fn write(bytes: &[u8]) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(bytes)?;
    stdout.flush()
}

impl Drop for Terminal {
    fn drop(&mut self) {
        restore();
    }
}

/// Takes the changed rows with symbols of several characters, such as emoji and letters with vowel signs, out of the frame.
/// Terminals disagree about their width, so ratatui cannot know what is left of them. Such a row is cleared and printed as a whole.
fn take_uncertain_rows(before: &mut Buffer, now: &mut Buffer) -> Vec<Buffer> {
    let area = now.area;
    // ratatui has cleared the screen.
    if before.area != area {
        *before = Buffer::empty(area);
    }
    let before = std::mem::replace(before, now.clone());
    let is_uncertain = |cell: &Cell| cell.symbol().chars().nth(1).is_some();

    let width = usize::from(area.width).max(1);
    let mut rows = Vec::new();
    for (y, (before, now)) in (area.y..).zip(before.content.chunks(width).zip(now.content.chunks_mut(width))) {
        if !before.iter().chain(&*now).any(is_uncertain) {
            continue;
        }
        if before != now {
            rows.push(Buffer { area: Rect { y, height: 1, ..area }, content: now.to_vec() });
        }
        for cell in now {
            cell.set_diff_option(CellDiffOption::Skip);
        }
    }
    rows
}

/// With NO_COLOR, crossterm writes a change of color as a reset, which would also end bold, dim and reversed text.
fn remove_colors(buffer: &mut Buffer) {
    for cell in &mut buffer.content {
        (cell.fg, cell.bg) = (Color::Reset, Color::Reset);
    }
}

/// The keys that the user has pressed, without the answers and keys that send a sequence. Enter becomes a line break, so it sends nothing.
fn typed_keys(input: &str) -> Vec<KeyEvent> {
    let mut text = String::new();
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => drop(skip_escape(&mut chars)),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_pressed_around_the_answers_are_kept() {
        let keys = |input| {
            let name = |key: &KeyEvent| match key.code {
                KeyCode::Char(c) if key.modifiers.is_empty() => c.to_string(),
                KeyCode::Char(c) => format!("<ctrl+{c}>"),
                // Its own name is another one on macOS.
                KeyCode::Backspace => "<backspace>".into(),
                code => format!("<{code}>"),
            };
            typed_keys(input).iter().map(name).collect::<String>()
        };
        assert_eq!(keys("fix\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\ thé\x1b[?62;22c b\x1b[Dug\r"), "fix thé bug");
        assert_eq!(keys("\x1b]11;rgb:f/0/8\x07\x1b[?62;c\r\r"), "");
        assert_eq!(keys("esc\x1b\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\\x1b\x1b[?62;22c"), "esc");
        assert_eq!(keys("fixx\x7f\x15a\rb"), "fixx<backspace><ctrl+u>a<ctrl+j>b");
    }

    #[test]
    fn a_row_is_printed_as_a_whole_when_the_width_of_a_symbol_is_uncertain() {
        let mut shown = Buffer::default();
        let mut draw = |lines: [&str; 2]| {
            let mut now = Buffer::empty(Rect::new(0, 0, 9, 2));
            lines.iter().zip(0..).for_each(|(line, y)| now.set_string(0, y, line, Color::Reset));
            let rows = take_uncertain_rows(&mut shown, &mut now);
            // ratatui must print these rows neither now nor in part.
            assert!(rows.iter().all(|row| Buffer::empty(now.area).diff_iter(&now).all(|(_, y, _)| y != row.area.y)));
            let text = |row: &Buffer| row.content.iter().map(Cell::symbol).collect::<String>().trim_end().to_string();
            rows.iter().map(|row| (row.area.y, text(row))).collect::<Vec<_>>()
        };
        assert_eq!(draw(["நான் ab", "한한한"]), [(0, "நான் ab".into())]);
        assert_eq!(draw(["நான் ab", "한 한"]), []);
        assert_eq!(draw(["நான் ac", "⚠️ 한"]), [(0, "நான் ac".into()), (1, "⚠️  한".into())]);
        assert_eq!(draw(["     ac", "⚠️ 한"]), [(0, "     ac".into())]);
        assert_eq!(draw(["     ad", "⚠️ 한"]), []);
    }
}
