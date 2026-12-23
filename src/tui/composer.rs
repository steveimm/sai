use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, LazyLock};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use regex::Regex;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

use crate::text::{plain, resolve};
use crate::tui::complete::{self, Command, FileIndex, Folders, Popup, Source};
use crate::tui::row::{self, Glyph};
use crate::tui::theme::{accent, bold, dim, theme};

const HISTORY_LIMIT: usize = 100;
const UNDO_LIMIT: usize = 100;
/// Larger pastes are shown as a label.
const PASTE_LINES: usize = 10;
const PASTE_CHARS: usize = 1000;
const TAB: &str = "    ";
const GUTTER: u16 = 2;
/// Columns on the right for the cursor after a full row and for the scroll marks.
const MARGIN: u16 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub mime: String,
    /// Base64.
    pub data: String,
}

/// A prompt with its pastes expanded. The text has an `[Image N]` label for every image, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Input {
    pub text: String,
    pub images: Vec<Image>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Ignored,
    Handled,
    Submit,
}

#[derive(Debug, PartialEq, Eq)]
enum Content {
    Paste(String),
    Image(Image),
}

/// A label that the cursor skips and that is deleted as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Element {
    range: Range<usize>,
    content: Arc<Content>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Draft {
    text: String,
    /// In text order.
    elements: Vec<Element>,
}

/// One screen row as byte offsets. `next` is where the following row starts, after a skipped space or line break.
#[derive(Debug, Clone, Copy)]
struct TextRow {
    start: usize,
    end: usize,
    next: usize,
}

fn image_label(number: usize) -> String {
    format!("[Image {number}]")
}

/// Pasted text without escape sequences and control characters. Tabs stay.
fn clean(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    text.split('\t').map(plain).collect::<Vec<_>>().join("\t")
}

/// Reads the image when the pasted text is the path of one, as terminals send it for dropped files.
fn pasted_image(text: &str, cwd: &Path) -> Option<Image> {
    let (quote, path) = complete::unquote(text.trim());
    if path.contains('\n') {
        return None;
    }
    let extension = path.rsplit_once('.')?.1.to_lowercase();
    let mime = match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    };

    let unescaped = path.replace("\\ ", " ").replace("\\(", "(").replace("\\)", ")");
    let path = resolve(if quote.is_some() { path } else { &unescaped }, cwd);
    let data = path.is_file().then(|| std::fs::read(path).ok())??;
    Some(Image { mime: mime.into(), data: BASE64_STANDARD.encode(data) })
}

impl Draft {
    fn plain(text: impl Into<String>) -> Self {
        Self { text: text.into(), elements: Vec::new() }
    }

    fn element(label: String, content: Content) -> Self {
        let range = 0..label.len();
        Self { text: label, elements: vec![Element { range, content: Arc::new(content) }] }
    }

    /// Images belong to the labels in their order, because joined messages repeat numbers.
    /// Images without a label in the text get one at the end.
    fn from_input(input: Input) -> Self {
        static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[Image \d+\]").unwrap());
        let mut draft = Self::plain(clean(&input.text));
        let mut at = 0;
        for (number, image) in (1..).zip(input.images) {
            let label = LABEL.find_at(&draft.text, at).map(|label| label.range());
            let range = label.unwrap_or_else(|| {
                if !draft.text.is_empty() {
                    draft.text.push(' ');
                }
                let start = draft.text.len();
                draft.text.push_str(&image_label(number));
                start..draft.text.len()
            });
            at = range.end;
            draft.elements.push(Element { range, content: Arc::new(Content::Image(image)) });
        }
        draft
    }

    fn expand(&self) -> Input {
        let mut input = Input::default();
        let mut at = 0;
        for element in &self.elements {
            input.text.push_str(&self.text[at..element.range.start]);
            match &*element.content {
                Content::Paste(text) => input.text.push_str(text),
                Content::Image(image) => {
                    input.text.push_str(&self.text[element.range.clone()]);
                    input.images.push(image.clone());
                }
            }
            at = element.range.end;
        }
        input.text.push_str(&self.text[at..]);
        input
    }

    fn insert(&mut self, at: usize, other: Self) {
        let index = self.elements.partition_point(|element| element.range.end <= at);
        for element in &mut self.elements[index..] {
            element.range = element.range.start + other.text.len()..element.range.end + other.text.len();
        }
        let moved = other
            .elements
            .into_iter()
            .map(|element| Element { range: element.range.start + at..element.range.end + at, content: element.content });
        self.elements.splice(index..index, moved);
        self.text.insert_str(at, &other.text);
    }

    fn cut(&mut self, range: Range<usize>) -> Self {
        let first = self.elements.partition_point(|element| element.range.end <= range.start);
        let last = self.elements.partition_point(|element| element.range.start < range.end);
        let text = self.text.drain(range.clone()).collect();
        let mut elements: Vec<_> = self.elements.drain(first..last).collect();
        for element in &mut elements {
            element.range = element.range.start - range.start..element.range.end - range.start;
        }
        for element in &mut self.elements[first..] {
            element.range = element.range.start - range.len()..element.range.end - range.len();
        }
        Self { text, elements }
    }

    /// Numbers the images in text order and returns where the cursor is afterwards.
    fn number_images(&mut self, mut cursor: usize) -> usize {
        let mut number = 0;
        for index in 0..self.elements.len() {
            if !matches!(*self.elements[index].content, Content::Image(_)) {
                continue;
            }
            number += 1;
            let range = self.elements[index].range.clone();
            let label = image_label(number);
            if self.text[range.clone()] == label {
                continue;
            }
            let mut image = self.cut(range.clone());
            if cursor >= range.end {
                cursor = cursor - range.len() + label.len();
            }
            image.elements[0].range = 0..label.len();
            image.text = label;
            self.insert(range.start, image);
        }
        cursor
    }

    /// The label of a large paste, numbered when the draft already has the same one.
    fn paste_label(&self, text: &str) -> String {
        let lines = text.lines().count();
        let size = if lines > PASTE_LINES { format!("{lines} lines") } else { format!("{} characters", text.chars().count()) };
        let taken = |label: &String| self.elements.iter().any(|element| self.text[element.range.clone()] == *label);
        let mut label = format!("[Pasted {size}]");
        let mut number = 2;
        while taken(&label) {
            label = format!("[Pasted {size} #{number}]");
            number += 1;
        }
        label
    }

    fn previous(&self, at: usize) -> usize {
        let before = self.elements.iter().rev().find(|element| element.range.end <= at).map(|element| element.range.clone());
        let from = match before {
            Some(range) if range.end == at => return range.start,
            Some(range) => range.end,
            None => 0,
        };
        at - self.text[from..at].graphemes(true).next_back().map_or(0, str::len)
    }

    fn next(&self, at: usize) -> usize {
        let after = self.elements.iter().find(|element| element.range.start >= at).map(|element| element.range.clone());
        let to = match after {
            Some(range) if range.start == at => return range.end,
            Some(range) => range.start,
            None => self.text.len(),
        };
        at + self.text[at..to].graphemes(true).next().map_or(0, str::len)
    }

    /// Whitespace, word or punctuation. An element is a word of its own.
    fn class(&self, range: Range<usize>) -> u8 {
        if self.elements.iter().any(|element| element.range == range) {
            return 3;
        }
        match self.text[range].chars().next() {
            Some(c) if c.is_whitespace() => 0,
            Some(c) if c.is_alphanumeric() || c == '_' => 1,
            _ => 2,
        }
    }

    /// Follows `step` over whitespace and then over one word.
    fn word(&self, from: usize, step: impl Fn(&Self, usize) -> usize) -> usize {
        let mut at = from;
        let mut found = 0;
        loop {
            let to = step(self, at);
            if to == at {
                return at;
            }
            let class = self.class(at.min(to)..at.max(to));
            if found != 0 && (class != found || class == 3) {
                return at;
            }
            found = class;
            at = to;
        }
    }

    fn line_start(&self, at: usize) -> usize {
        self.text[..at].rfind('\n').map_or(0, |index| index + 1)
    }

    fn line_end(&self, at: usize) -> usize {
        self.text[at..].find('\n').map_or(self.text.len(), |index| at + index)
    }

    /// The parts of one line that are never split: graphemes and labels.
    fn glyphs(&self, range: Range<usize>) -> Vec<Glyph<'_>> {
        let mut glyphs = Vec::new();
        let mut at = range.start;
        while at < range.end {
            let end = self.next(at);
            let label = self.elements.iter().any(|element| element.range.start == at);
            let text = &self.text[at..end];
            let width = if text == "\t" { TAB.len() } else { row::width(text) };
            glyphs.push(Glyph { text, style: if label { accent() } else { Style::new() }, width });
            at = end;
        }
        glyphs
    }

    fn rows(&self, width: usize) -> Vec<TextRow> {
        let mut rows = Vec::new();
        let mut start = 0;
        loop {
            let line_end = self.line_end(start);
            let glyphs = self.glyphs(start..line_end);
            let mut index = 0;
            loop {
                let (end, next, _) = row::break_at(&glyphs, index, width);
                let bytes = |glyphs: &[Glyph]| glyphs.iter().map(|glyph| glyph.text.len()).sum::<usize>();
                let end_at = start + bytes(&glyphs[index..end]);
                if next >= glyphs.len() {
                    rows.push(TextRow { start, end: line_end, next: line_end + 1 });
                    break;
                }
                let next_at = end_at + bytes(&glyphs[end..next]);
                rows.push(TextRow { start, end: end_at, next: next_at });
                start = next_at;
                index = next;
            }
            if line_end == self.text.len() {
                return rows;
            }
            start = line_end + 1;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Typing,
    Kill,
    Other,
}

pub struct Composer {
    draft: Draft,
    cursor: usize,
    /// Column that up and down try to keep.
    column: Option<usize>,
    last: Change,
    undo: Vec<(Draft, usize)>,
    killed: Draft,
    history: Vec<Draft>,
    recalled: Option<usize>,

    /// Columns available for text, and the draft wrapped to them.
    room: usize,
    rows: Vec<TextRow>,
    scroll: usize,

    commands: Vec<Command>,
    files: FileIndex,
    folders: Option<Receiver<(String, Folders)>>,
    popup: Option<Popup>,
    /// Start of the token whose popup was closed by the user.
    dismissed: Option<usize>,
}

impl Composer {
    pub fn new(history: Vec<String>) -> Self {
        let room = 80;
        let mut composer = Self {
            draft: Draft::default(),
            cursor: 0,
            column: None,
            last: Change::Other,
            undo: Vec::new(),
            killed: Draft::default(),
            history: Vec::new(),
            recalled: None,
            room,
            rows: Draft::default().rows(room),
            scroll: 0,
            commands: Vec::new(),
            files: FileIndex::new(PathBuf::from(".")),
            folders: None,
            popup: None,
            dismissed: None,
        };
        for entry in history {
            composer.remember(Draft::plain(clean(&entry)));
        }
        composer
    }

    pub fn set_commands(&mut self, commands: Vec<Command>) {
        self.commands = commands;
    }

    pub fn set_cwd(&mut self, cwd: PathBuf) {
        self.files = FileIndex::new(cwd);
        self.folders = None;
        self.popup = None;
    }

    pub fn is_empty(&self) -> bool {
        self.draft.text.is_empty()
    }

    #[cfg(test)]
    fn text(&self) -> String {
        self.draft.expand().text
    }

    pub fn key(&mut self, key: KeyEvent) -> Key {
        if key.kind == KeyEventKind::Release {
            return Key::Ignored;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let plain = !ctrl && !alt && !shift;

        if plain && let Some(popup) = self.popup.as_mut().filter(|popup| !popup.is_empty()) {
            match key.code {
                KeyCode::Up => popup.select_previous(),
                KeyCode::Down => popup.select_next(),
                KeyCode::Tab => return self.accept(false),
                KeyCode::Enter => return self.accept(true),
                code => return self.edit_key(code, ctrl, alt),
            }
            return Key::Handled;
        }
        match key.code {
            KeyCode::Enter if shift || alt => self.type_text("\n"),
            KeyCode::Enter => self.enter(),
            KeyCode::Tab if plain => self.complete(),
            KeyCode::Up if plain => self.up(),
            KeyCode::Down if plain => self.down(),
            code => self.edit_key(code, ctrl, alt),
        }
    }

    fn edit_key(&mut self, code: KeyCode, ctrl: bool, alt: bool) -> Key {
        let word = ctrl || alt;
        let at = self.cursor;
        let draft = &self.draft;
        match code {
            KeyCode::Char(c) if !word => self.type_text(c.encode_utf8(&mut [0; 4])),
            KeyCode::Left if word => self.go(draft.word(at, Draft::previous)),
            KeyCode::Right if word => self.go(draft.word(at, Draft::next)),
            KeyCode::Backspace if word => self.kill(draft.word(at, Draft::previous)),
            KeyCode::Delete if word => self.kill(draft.word(at, Draft::next)),
            KeyCode::Left => self.go(draft.previous(at)),
            KeyCode::Right => self.go(draft.next(at)),
            KeyCode::Home => self.go(draft.line_start(at)),
            KeyCode::End => self.go(draft.line_end(at)),
            KeyCode::Backspace => self.delete(draft.previous(at)..at),
            KeyCode::Delete => self.delete(at..draft.next(at)),

            KeyCode::Char(c) if !ctrl => match c {
                'b' => self.go(draft.word(at, Draft::previous)),
                'f' => self.go(draft.word(at, Draft::next)),
                'd' => self.kill(draft.word(at, Draft::next)),
                _ => Key::Ignored,
            },
            KeyCode::Char(c) if !alt => match c {
                'j' => self.type_text("\n"),
                'b' => self.go(draft.previous(at)),
                'f' => self.go(draft.next(at)),
                'a' => self.go(draft.line_start(at)),
                'e' => self.go(draft.line_end(at)),
                'd' => self.delete(at..draft.next(at)),
                'w' => self.kill(draft.word(at, Draft::previous)),
                // At the edge of a line the line break itself is removed.
                'u' if draft.line_start(at) == at => self.kill(draft.previous(at)),
                'u' => self.kill(draft.line_start(at)),
                'k' if draft.line_end(at) == at => self.kill(draft.next(at)),
                'k' => self.kill(draft.line_end(at)),
                'y' => self.yank(),
                // Terminals without the keyboard protocol report ctrl+- as ctrl+7.
                '-' | '_' | '7' => self.undo(),
                _ => Key::Ignored,
            },
            _ => Key::Ignored,
        }
    }

    pub fn paste(&mut self, text: &str) {
        let text = clean(text);
        if let Some(image) = pasted_image(&text, self.files.cwd()) {
            return self.attach(image);
        }
        let large = text.lines().count() > PASTE_LINES || text.chars().count() > PASTE_CHARS;
        let pasted = if large { Draft::element(self.draft.paste_label(&text), Content::Paste(text)) } else { Draft::plain(text) };
        self.insert(pasted, Change::Other);
        self.refresh_popup();
    }

    pub fn attach(&mut self, image: Image) {
        self.insert(Draft::element(image_label(1), Content::Image(image)), Change::Other);
        self.refresh_popup();
    }

    pub fn set(&mut self, input: Input) {
        self.replace(0..self.draft.text.len(), Draft::from_input(input), Change::Other);
        self.popup = None;
    }

    pub fn prepend(&mut self, input: Input) {
        let mut restored = Draft::from_input(input);
        if !self.is_empty() {
            restored.text.push_str("\n\n");
        }
        // Replacing everything before the cursor keeps the cursor at its place in the draft.
        let before = self.draft.clone().cut(0..self.cursor);
        restored.insert(restored.text.len(), before);
        self.replace(0..self.cursor, restored, Change::Other);
        self.popup = None;
    }

    /// The draft as it would be sent.
    pub fn input(&self) -> Input {
        self.draft.expand()
    }

    /// Empties the input box and keeps the draft in the history.
    pub fn take(&mut self) -> Input {
        let draft = std::mem::take(&mut self.draft);
        let input = draft.expand();
        self.remember(draft);
        self.undo.clear();
        self.recalled = None;
        self.popup = None;
        self.dismissed = None;
        self.show(Draft::default(), 0);
        input
    }

    /// Undoes `take` for a draft that could not be sent.
    pub fn put_back(&mut self) {
        if let Some(draft) = self.history.pop() {
            let end = draft.text.len();
            self.show(draft, end);
        }
    }

    pub fn clear(&mut self) -> bool {
        let filled = !self.is_empty();
        self.take();
        filled
    }

    fn remember(&mut self, draft: Draft) {
        if draft.text.trim().is_empty() || self.history.last() == Some(&draft) {
            return;
        }
        self.history.push(draft);
        if self.history.len() > HISTORY_LIMIT {
            self.history.remove(0);
        }
    }

    /// Changes the draft without an undo step.
    fn show(&mut self, draft: Draft, cursor: usize) {
        self.draft = draft;
        self.cursor = cursor;
        self.column = None;
        self.last = Change::Other;
        self.rows = self.draft.rows(self.room);
    }

    /// Every edit goes through here. Returns the removed part and leaves the cursor after the new one.
    fn replace(&mut self, range: Range<usize>, new: Draft, change: Change) -> Draft {
        let new_word = new.text.starts_with(char::is_whitespace);
        if change != Change::Typing || self.last != Change::Typing || new_word {
            self.undo.push((self.draft.clone(), self.cursor));
            if self.undo.len() > UNDO_LIMIT {
                self.undo.remove(0);
            }
        }

        let mut draft = std::mem::take(&mut self.draft);
        let end = range.start + new.text.len();
        let start = range.start;
        let removed = draft.cut(range);
        draft.insert(start, new);
        let mut cursor = draft.number_images(end);
        // New text can join the character after it into one cluster, which the cursor may not split.
        while !GraphemeCursor::new(cursor, draft.text.len(), true).is_boundary(&draft.text, 0).unwrap_or(true) {
            cursor = draft.text.ceil_char_boundary(cursor + 1);
        }
        self.show(draft, cursor);
        self.last = change;
        removed
    }

    fn insert(&mut self, new: Draft, change: Change) {
        if !new.text.is_empty() {
            self.replace(self.cursor..self.cursor, new, change);
        }
    }

    fn type_text(&mut self, text: &str) -> Key {
        self.insert(Draft::plain(text), Change::Typing);
        self.refresh_popup();
        Key::Handled
    }

    fn delete(&mut self, range: Range<usize>) -> Key {
        if range.is_empty() {
            return Key::Ignored;
        }
        self.replace(range, Draft::default(), Change::Other);
        self.refresh_popup();
        Key::Handled
    }

    /// Deletes up to `to` and keeps the text for ctrl+y. Consecutive kills are joined.
    fn kill(&mut self, to: usize) -> Key {
        let at = self.cursor;
        if to == at {
            return Key::Ignored;
        }
        let joined = self.last == Change::Kill;
        let removed = self.replace(at.min(to)..at.max(to), Draft::default(), Change::Kill);
        if joined {
            let edge = if to < at { 0 } else { self.killed.text.len() };
            self.killed.insert(edge, removed);
        } else {
            self.killed = removed;
        }
        self.refresh_popup();
        Key::Handled
    }

    fn yank(&mut self) -> Key {
        if self.killed.text.is_empty() {
            return Key::Ignored;
        }
        self.insert(self.killed.clone(), Change::Other);
        self.refresh_popup();
        Key::Handled
    }

    fn undo(&mut self) -> Key {
        let Some((draft, cursor)) = self.undo.pop() else { return Key::Ignored };
        self.show(draft, cursor);
        self.refresh_popup();
        Key::Handled
    }

    fn go(&mut self, to: usize) -> Key {
        self.last = Change::Other;
        self.column = None;
        if to == self.cursor {
            return Key::Ignored;
        }
        self.cursor = to;
        if self.popup.is_some() {
            self.refresh_popup();
        }
        Key::Handled
    }

    fn enter(&mut self) -> Key {
        if self.draft.text[..self.cursor].ends_with('\\') {
            self.replace(self.cursor - 1..self.cursor, Draft::plain("\n"), Change::Other);
            self.refresh_popup();
            return Key::Handled;
        }
        if self.draft.text.trim().is_empty() { Key::Ignored } else { Key::Submit }
    }

    fn up(&mut self) -> Key {
        let older = match self.recalled_entry() {
            Some(index) => index.checked_sub(1),
            None if self.is_empty() => self.history.len().checked_sub(1),
            None => None,
        };
        match (older, self.row()) {
            (Some(index), _) => self.recall(index),
            (None, 0) => Key::Ignored,
            (None, row) => self.go_to_row(row - 1),
        }
    }

    fn down(&mut self) -> Key {
        match (self.recalled_entry(), self.row() + 1) {
            (Some(index), _) => self.recall(index + 1),
            (None, row) if row < self.rows.len() => self.go_to_row(row),
            _ => Key::Ignored,
        }
    }

    /// The history entry on display, when it is unchanged and the cursor is at one of its ends.
    fn recalled_entry(&self) -> Option<usize> {
        let at_end = self.cursor == 0 || self.cursor == self.draft.text.len();
        self.recalled.filter(|&index| at_end && self.history[index] == self.draft)
    }

    /// Shows a history entry. Past the newest one is the empty draft that recalling started from.
    fn recall(&mut self, index: usize) -> Key {
        let entry = self.history.get(index).cloned();
        self.recalled = entry.is_some().then_some(index);
        self.replace(0..self.draft.text.len(), entry.unwrap_or_default(), Change::Other);
        self.popup = None;
        Key::Handled
    }

    fn row(&self) -> usize {
        self.rows.partition_point(|row| row.next <= self.cursor).min(self.rows.len() - 1)
    }

    /// Column of the cursor in its row. Spaces past the edge do not move it further.
    fn cursor_column(&self) -> usize {
        let start = self.rows[self.row()].start;
        let width: usize = self.draft.glyphs(start..self.cursor).iter().map(|glyph| glyph.width).sum();
        width.min(self.room)
    }

    fn go_to_row(&mut self, index: usize) -> Key {
        let column = self.column.unwrap_or_else(|| self.cursor_column());
        let row = self.rows[index];
        let (mut at, mut used) = (row.start, 0);
        for glyph in self.draft.glyphs(row.start..row.end) {
            // The end of a row that was split inside a word belongs to the next row.
            if used + glyph.width > column || at + glyph.text.len() == row.next {
                break;
            }
            used += glyph.width;
            at += glyph.text.len();
        }
        self.go(at);
        self.column = Some(column);
        Key::Handled
    }

    pub fn completing(&self) -> bool {
        self.popup.as_ref().is_some_and(|popup| !popup.is_empty())
    }

    /// True while a background scan runs, so `tick` has to be called again.
    pub fn scanning(&self) -> bool {
        self.files.scanning() || self.folders.is_some()
    }

    pub fn close_popup(&mut self) -> bool {
        let open = self.completing();
        if let Some(popup) = self.popup.take().filter(|_| open) {
            self.dismissed = Some(popup.range.start);
        }
        open
    }

    pub fn tick(&mut self) -> bool {
        let files = self.files.poll() && self.update_files();
        self.poll_folders() || files
    }

    fn update_files(&mut self) -> bool {
        let Some(popup) = self.popup.as_mut().filter(|popup| matches!(popup.source, Source::Files)) else { return false };
        let query = self.draft.text[popup.range.start..self.cursor].trim_start_matches(['@', '"']);
        popup.replace_items(self.files.search(query));
        true
    }

    fn poll_folders(&mut self) -> bool {
        let Some(pending) = &self.folders else { return false };
        let found = pending.try_recv();
        if matches!(found, Err(TryRecvError::Empty)) {
            return false;
        }
        self.folders = None;
        let (Ok((requested, folders)), Some(range)) = (found, self.folder_argument()) else { return false };
        let argument = &self.draft.text[range.start..self.cursor];
        let unchanged = argument == requested;
        let Some(items) = folders.search(argument) else { return false };
        let single = items.len() == 1;
        self.popup = Some(Popup::new(Source::Folders(folders), range, items));
        if unchanged && single {
            self.accept(false);
        }
        true
    }

    /// The path after `/cd ` when the cursor is in it.
    fn folder_argument(&self) -> Option<Range<usize>> {
        let rest = self.draft.text[..self.cursor].strip_prefix("/cd")?;
        let argument = rest.trim_start_matches([' ', '\t']);
        let valid = argument.len() < rest.len() && !rest.contains('\n') && self.draft.elements.is_empty();
        valid.then(|| self.cursor - argument.len()..self.draft.line_end(self.cursor))
    }

    /// The `/command` or `@path` around the cursor.
    fn token(&self) -> Option<(Source, Range<usize>)> {
        let (before, after) = self.draft.text.split_at(self.cursor);
        let space = after.find(char::is_whitespace).map_or(self.draft.text.len(), |at| self.cursor + at);
        let label = self.draft.elements.iter().map(|element| element.range.start).find(|&start| start >= self.cursor);
        let end = label.map_or(space, |start| start.min(space));
        if before.starts_with('/') && !before.contains(char::is_whitespace) {
            return Some((Source::Commands, 0..end));
        }

        let line_start = self.draft.line_start(self.cursor);
        before[line_start..].rmatch_indices('@').find_map(|(at, _)| {
            let start = line_start + at;
            let first = before[..start].chars().next_back().is_none_or(|c| c.is_whitespace() || "([{\"'`".contains(c));
            let end = match before[start + 1..].strip_prefix('"') {
                Some(path) if !path.contains('"') => self.cursor + usize::from(after.starts_with('"')),
                None if !before[start..].contains(char::is_whitespace) => end,
                _ => return None,
            };
            first.then_some((Source::Files, start..end))
        })
    }

    /// Opens, updates or closes the popup after the draft or the cursor changed.
    fn refresh_popup(&mut self) {
        let open = self.popup.take();
        if let Some(Popup { source: Source::Folders(folders), .. }) = open {
            let Some(range) = self.folder_argument() else { return };
            if let Some(items) = folders.search(&self.draft.text[range.start..self.cursor]) {
                self.popup = Some(Popup::new(Source::Folders(folders), range, items));
            }
            return;
        }

        let Some((source, range)) = self.token() else {
            self.dismissed = None;
            return;
        };
        if self.dismissed == Some(range.start) {
            return;
        }
        self.dismissed = None;
        let commands = matches!(source, Source::Commands);
        let items = if commands { complete::match_commands(&self.commands, &self.draft.text[1..self.cursor]) } else { Vec::new() };
        self.popup = Some(Popup::new(source, range, items));
        if !commands {
            if open.is_none() {
                self.files.refresh();
            }
            self.update_files();
        }
    }

    /// Tab without a popup.
    fn complete(&mut self) -> Key {
        if let Some(range) = self.folder_argument() {
            let argument = self.draft.text[range.start..self.cursor].to_string();
            let cwd = self.files.cwd().to_path_buf();
            self.folders = Some(complete::background(move || {
                let folders = Folders::list(&argument, &cwd);
                (argument, folders)
            }));
            return Key::Handled;
        }
        self.dismissed = None;
        self.refresh_popup();
        if self.completing() { Key::Handled } else { Key::Ignored }
    }

    fn accept(&mut self, enter: bool) -> Key {
        let Some(popup) = self.popup.take() else { return Key::Ignored };
        let Some(item) = popup.selected() else { return Key::Ignored };
        let range = popup.range.clone();
        let mut insert = item.insert.clone();
        if matches!(popup.source, Source::Folders(_)) {
            let quoted = !insert.ends_with('/');
            self.replace(range, Draft::plain(insert), Change::Other);
            self.cursor -= usize::from(quoted);
            return Key::Handled;
        }

        let after = &self.draft.text[range.end..];
        if enter && matches!(popup.source, Source::Commands) && after.trim().is_empty() {
            // A command typed in full is also submitted without its argument.
            let typed = self.draft.text[range.clone()] == insert;
            if typed || self.commands.iter().any(|command| command.name == insert[1..] && !command.takes_argument) {
                self.replace(range, Draft::plain(insert), Change::Other);
                return Key::Submit;
            }
        }
        let spaced = after.starts_with(' ');
        if !spaced {
            insert.push(' ');
        }
        self.replace(range, Draft::plain(insert), Change::Other);
        self.cursor += usize::from(spaced);
        Key::Handled
    }

    fn resize(&mut self, width: u16) {
        let room = usize::from(width.saturating_sub(GUTTER + MARGIN).max(1));
        if room != self.room {
            self.room = room;
            self.rows = self.draft.rows(room);
        }
    }

    pub fn height(&mut self, width: u16, max: u16) -> u16 {
        self.resize(width);
        u16::try_from(self.rows.len() + 2).unwrap_or(u16::MAX).min(max)
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect, focused: bool, placeholder: &str) {
        let area = area.intersection(frame.area());
        if area.is_empty() {
            return;
        }
        self.resize(area.width);
        let padding = u16::from(area.height > 2);
        let body = Rect { y: area.y + padding, height: area.height - 2 * padding, ..area };
        let view = usize::from(body.height);
        let current = self.row();
        let lowest = self.rows.len().saturating_sub(view);
        self.scroll = self.scroll.min(lowest).clamp((current + 1).saturating_sub(view), current);

        let buffer = frame.buffer_mut();
        match theme().input_bg {
            Some(tint) => buffer.set_style(area, Style::new().bg(tint)),
            None if padding > 0 => {
                let line = "─".repeat(area.width.into());
                buffer.set_string(area.x, area.y, &line, dim());
                buffer.set_string(area.x, area.bottom() - 1, &line, dim());
            }
            None => {}
        }

        buffer.set_stringn(area.x, body.y, "› ", area.width.into(), if focused { bold() } else { dim() });
        let left = area.x + GUTTER.min(area.width - 1);
        let room = (area.right() - left).min(self.room as u16);
        if self.is_empty() {
            let line = row::truncate(&Line::styled(placeholder, dim()), room.into());
            buffer.set_line(left, body.y, &line, room);
        }
        for (y, row) in (body.y..body.bottom()).zip(&self.rows[self.scroll..]) {
            let mut spans = row::collect(&self.draft.glyphs(row.start..row.end));
            for span in &mut spans {
                span.content = span.content.replace('\t', TAB).into();
            }
            buffer.set_line(left, y, &Line::from(spans), room);
        }

        if area.width > GUTTER + MARGIN {
            let mark = area.right() - 1;
            if self.scroll > 0 {
                buffer.set_span(mark, body.y, &Span::styled("↑", dim()), 1);
            }
            if self.scroll < lowest {
                buffer.set_span(mark, body.bottom() - 1, &Span::styled("↓", dim()), 1);
            }
        }
        if focused {
            let x = (left + self.cursor_column() as u16).min(area.right() - 1);
            frame.set_cursor_position((x, body.y + (current - self.scroll) as u16));
        }
    }

    pub fn draw_popup(&mut self, frame: &mut Frame, above: Rect) {
        if let Some(popup) = &mut self.popup {
            popup.draw(frame, above);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    fn press(composer: &mut Composer, keys: &str) -> Key {
        let mut result = Key::Ignored;
        for key in keys.split(' ') {
            let mut parts: Vec<&str> = key.split('+').collect();
            let code = match parts.pop().unwrap() {
                "up" => KeyCode::Up,
                "down" => KeyCode::Down,
                "left" => KeyCode::Left,
                "right" => KeyCode::Right,
                "home" => KeyCode::Home,
                "end" => KeyCode::End,
                "tab" => KeyCode::Tab,
                "enter" => KeyCode::Enter,
                "backspace" => KeyCode::Backspace,
                "delete" => KeyCode::Delete,
                letter => KeyCode::Char(letter.chars().next().unwrap()),
            };
            let modifiers = parts.into_iter().map(|part| match part {
                "ctrl" => KeyModifiers::CONTROL,
                "alt" => KeyModifiers::ALT,
                _ => KeyModifiers::SHIFT,
            });
            result = composer.key(KeyEvent::new(code, modifiers.collect()));
        }
        result
    }

    fn typed(text: &str) -> Composer {
        let mut composer = Composer::new(Vec::new());
        write(&mut composer, text);
        composer
    }

    fn write(composer: &mut Composer, text: &str) {
        for c in text.chars() {
            composer.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
    }

    fn image(data: &str) -> Image {
        Image { mime: "image/png".into(), data: data.into() }
    }

    /// Draws in a box of its own inside a larger screen and returns the box and the cursor.
    fn screen(composer: &mut Composer, width: u16, height: u16) -> (Vec<String>, (u16, u16)) {
        let mut terminal = Terminal::new(TestBackend::new(width + 2, height + 2)).unwrap();
        let area = Rect::new(1, 1, width, height);
        terminal
            .draw(|frame| {
                let whole = frame.area();
                for y in 0..whole.height {
                    frame.buffer_mut().set_string(0, y, "#".repeat(whole.width.into()), Style::new());
                }
                frame.render_widget(ratatui::widgets::Clear, area);
                composer.draw(frame, area, true, "Ask anything");
                composer.draw_popup(frame, Rect::new(1, 1, width, 0));
            })
            .unwrap();

        let cursor = terminal.get_cursor_position().unwrap();
        let buffer = terminal.backend().buffer();
        for y in 0..height + 2 {
            for x in (0..width + 2).filter(|&x| !area.contains((x, y).into())) {
                assert_eq!(buffer[(x, y)].symbol(), "#", "wrote outside at {x},{y} with size {width}x{height}");
            }
        }
        assert!(area.is_empty() || area.contains(cursor), "cursor outside at size {width}x{height}");
        let row = |y| (1..=width).map(|x| buffer[(x, y)].symbol()).collect::<String>().trim_end().to_string();
        ((1..=height).map(row).collect(), (cursor.x.saturating_sub(1), cursor.y.saturating_sub(1)))
    }

    /// Ticks until the background scan is done.
    fn wait(composer: &mut Composer) {
        let start = Instant::now();
        while composer.scanning() {
            assert!(start.elapsed() < Duration::from_secs(5), "scan did not finish");
            composer.tick();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn folder(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("sai-composer-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn moves_and_deletes_by_cluster_and_word() {
        let family = "👨‍👩‍👧";
        let mut composer = typed(&format!("日本 {family}e\u{301}🇰🇷"));
        press(&mut composer, "left left left");
        write(&mut composer, "x");
        assert_eq!(composer.text(), format!("日本 x{family}e\u{301}🇰🇷"));
        press(&mut composer, "delete delete backspace backspace backspace");
        assert_eq!(composer.text(), "日🇰🇷");

        let mut composer = typed("cargo test --all");
        press(&mut composer, "ctrl+w ctrl+w alt+backspace");
        assert_eq!(composer.text(), "cargo ");
        press(&mut composer, "home ctrl+y");
        assert_eq!(composer.text(), "test --allcargo ");
        press(&mut composer, "ctrl+7 ctrl+- ctrl+_");
        assert_eq!(composer.text(), "cargo test --");
    }

    #[test]
    fn up_and_down_follow_wrapped_rows() {
        let mut composer = typed("one two 日本語日本語 end");
        // Ten columns of text: "one two 日" / "本語日本語" / "end".
        assert_eq!(composer.height(14, 20), 5);
        press(&mut composer, "up");
        assert_eq!(screen(&mut composer, 14, 5).1, (4, 2));
        press(&mut composer, "up");
        assert_eq!(screen(&mut composer, 14, 5).1, (5, 1));
        assert_eq!(press(&mut composer, "up"), Key::Ignored);
        press(&mut composer, "down down");
        assert_eq!(screen(&mut composer, 14, 5).1, (5, 3));
        assert_eq!(press(&mut composer, "down"), Key::Ignored);
    }

    #[test]
    fn spaces_after_a_full_row_continue_on_the_next() {
        let mut composer = typed("0123456789 ");
        assert_eq!(screen(&mut composer, 14, 4).1, (12, 1));
        write(&mut composer, "  a");
        let (rows, cursor) = screen(&mut composer, 14, 4);
        assert_eq!((rows[1].as_str(), rows[2].as_str(), cursor), ("› 0123456789", "    a", (5, 2)));
    }

    #[test]
    fn scrolls_inside_a_small_box() {
        let mut composer = Composer::new(Vec::new());
        composer.set(Input { text: "a\nb\nc\nd".into(), images: Vec::new() });
        let (rows, cursor) = screen(&mut composer, 10, 4);
        assert_eq!((rows[1].as_str(), rows[2].as_str(), cursor), ("› c      ↑", "  d", (3, 2)));
        press(&mut composer, "up up");
        let (rows, cursor) = screen(&mut composer, 10, 4);
        assert_eq!((rows[1].as_str(), rows[2].as_str(), cursor), ("› b      ↑", "  c      ↓", (3, 1)));
    }

    #[test]
    fn large_pastes_are_one_element_and_expand() {
        let long = "line\r\n".repeat(12);
        let expanded = "line\n".repeat(12);
        let mut composer = typed("see ");
        composer.paste(&long);
        composer.paste(&long);
        assert_eq!(composer.draft.text, "see [Pasted 12 lines][Pasted 12 lines #2]");
        press(&mut composer, "left backspace");
        assert_eq!(composer.draft.text, "see [Pasted 12 lines #2]");
        press(&mut composer, "end ctrl+w ctrl+y");
        assert_eq!(composer.take().text, format!("see {expanded}"));

        composer.paste("\u{1b}[31mred\u{1b}[0m\ta\rb\u{7}");
        assert_eq!(composer.text(), "red\ta\nb");
    }

    #[test]
    fn images_stay_numbered_in_text_order() {
        let mut composer = Composer::new(Vec::new());
        composer.attach(image("a"));
        composer.attach(image("b"));
        press(&mut composer, "home");
        composer.attach(image("c"));
        press(&mut composer, "right backspace");
        assert_eq!(composer.text(), "[Image 1][Image 2]");

        let queued = Input { text: "look at [Image 1]".into(), images: vec![image("q")] };
        composer.prepend(queued);
        write(&mut composer, "!");
        let input = composer.take();
        assert_eq!(input.text, "look at [Image 1]\n\n[Image 2]![Image 3]");
        assert_eq!(input.images, [image("q"), image("c"), image("b")]);

        let joined = Input { text: "one [Image 1] two [Image 1]".into(), images: vec![image("a"), image("b")] };
        composer.prepend(joined);
        let input = composer.take();
        assert_eq!(input.text, "one [Image 1] two [Image 2]");
        assert_eq!(input.images, [image("a"), image("b")]);
    }

    #[test]
    fn a_draft_that_was_not_sent_returns_unchanged() {
        let mut composer = typed("see ");
        composer.paste(&"line\n".repeat(12));
        composer.take();
        composer.put_back();
        assert_eq!(composer.draft.text, "see [Pasted 12 lines]");
        composer.clear();
        press(&mut composer, "up up");
        assert_eq!(composer.draft.text, "see [Pasted 12 lines]");
    }

    #[test]
    fn pasted_image_path_attaches_the_image() {
        let root = folder("image");
        fs::write(root.join("my shot.PNG"), "data").unwrap();
        let mut composer = Composer::new(Vec::new());
        composer.set_cwd(root.clone());
        composer.paste(&format!("'{}'", root.join("my shot.PNG").display()));
        composer.paste("my\\ shot.PNG ");
        composer.paste("missing.png");
        let input = composer.take();
        assert_eq!(input.text, "[Image 1][Image 2]missing.png");
        assert_eq!(input.images[1], image("ZGF0YQ=="));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn history_is_recalled_only_from_an_empty_or_unchanged_draft() {
        let mut composer = Composer::new(["one", "two\nlines", "two\nlines"].map(String::from).to_vec());
        press(&mut composer, "up");
        assert_eq!(composer.text(), "two\nlines");
        press(&mut composer, "left");
        press(&mut composer, "up");
        assert_eq!(composer.text(), "two\nlines");
        press(&mut composer, "home up");
        assert_eq!(composer.text(), "one");
        assert_eq!(press(&mut composer, "up"), Key::Ignored);
        press(&mut composer, "down down");
        assert!(composer.is_empty());
        assert_eq!(press(&mut composer, "down"), Key::Ignored);

        write(&mut composer, "draft");
        assert_eq!(press(&mut composer, "up"), Key::Ignored);
        assert!(composer.clear());
        press(&mut composer, "up");
        assert_eq!(composer.text(), "draft");
    }

    #[test]
    fn enter_submits_or_breaks_the_line() {
        let mut composer = typed("a\\");
        assert_eq!(press(&mut composer, "enter"), Key::Handled);
        press(&mut composer, "shift+enter alt+enter ctrl+j b");
        assert_eq!(composer.text(), "a\n\n\n\nb");
        assert_eq!(press(&mut composer, "enter"), Key::Submit);
        assert_eq!(press(&mut typed("  "), "enter"), Key::Ignored);
    }

    fn with_commands(text: &str) -> Composer {
        let command = |name: &str, takes_argument| Command { name: name.into(), description: format!("About {name}"), takes_argument };
        let mut composer = Composer::new(Vec::new());
        composer.set_commands(vec![command("model", true), command("compact", true), command("resume", false), command("mcp", false)]);
        write(&mut composer, text);
        composer
    }

    #[test]
    fn completes_commands() {
        let mut composer = with_commands("/m");
        press(&mut composer, "down");
        assert_eq!(press(&mut composer, "tab"), Key::Handled);
        assert_eq!(composer.text(), "/model ");
        assert!(!composer.completing());

        assert_eq!(press(&mut with_commands("/res"), "enter"), Key::Submit);
        let mut composer = with_commands("/comp");
        assert_eq!(press(&mut composer, "enter"), Key::Handled);
        assert_eq!(composer.text(), "/compact ");
        assert_eq!(press(&mut with_commands("/compact"), "enter"), Key::Submit);

        let mut composer = with_commands("/m");
        assert!(composer.close_popup());
        write(&mut composer, "o");
        assert!(!composer.completing());
        assert_eq!(press(&mut with_commands("text /m"), "tab"), Key::Ignored);
    }

    #[test]
    fn popup_sits_above_the_box_in_aligned_columns() {
        let mut composer = with_commands("/");
        let mut terminal = Terminal::new(TestBackend::new(24, 4)).unwrap();
        terminal.draw(|frame| composer.draw_popup(frame, Rect::new(0, 0, 24, 3))).unwrap();
        terminal.backend().assert_buffer_lines([
            Line::from(vec![Span::styled("› /model", accent()), Span::raw("    "), Span::styled("About model", dim()), Span::raw(" ")]),
            Line::from(vec![Span::raw("  /compact  "), Span::styled("About compa…", dim())]),
            Line::from(vec![Span::raw("  /resume   "), Span::styled("About resume", dim())]),
            Line::from(" ".repeat(24)),
        ]);
    }

    #[test]
    fn completes_files() {
        let root = folder("files");
        for name in [".git", "src/tui", "my docs", "target"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        for name in [".git/config", ".gitignore", "src/tui/composer.rs", "my docs/a.md", "target/composer.rs"] {
            fs::write(root.join(name), "target\n").unwrap();
        }
        let mut composer = Composer::new(Vec::new());
        composer.set_cwd(root.clone());

        write(&mut composer, "read @compo");
        wait(&mut composer);
        press(&mut composer, "enter");
        assert_eq!(composer.text(), "read @src/tui/composer.rs ");
        write(&mut composer, "and @mydoc");
        press(&mut composer, "tab");
        assert_eq!(composer.text(), "read @src/tui/composer.rs and @\"my docs/\" ");
        write(&mut composer, "me@src @conf");
        assert!(!composer.completing());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn completes_folders_after_cd() {
        let root = folder("cd");
        for name in ["src/inner", "src-old", "space dir/nested"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        fs::write(root.join("srcfile"), "").unwrap();
        std::os::unix::fs::symlink(root.join("src"), root.join("link")).unwrap();
        let complete = |text: &str, keys: &[&str]| {
            let mut composer = Composer::new(Vec::new());
            composer.set_cwd(root.clone());
            composer.paste(text);
            for key in keys {
                press(&mut composer, key);
                wait(&mut composer);
            }
            (composer.text(), composer.completing())
        };

        assert_eq!(complete("/cd src", &["tab"]), ("/cd src".into(), true));
        assert_eq!(complete("/cd src", &["tab", "down", "tab"]), ("/cd src-old/".into(), false));
        assert_eq!(complete("/cd src", &["tab", "tab", "tab"]), ("/cd src/inner/".into(), false));
        assert_eq!(complete("/cd src/..", &["tab", "tab", "l", "enter"]), ("/cd src/../link/".into(), false));
        assert_eq!(complete("/cd li", &["tab", "tab"]), ("/cd link/inner/".into(), false));
        assert_eq!(complete("/cd sp", &["tab", "tab"]), ("/cd \"space dir/nested/\"".into(), false));
        assert_eq!(complete("/cd 'sp", &["tab"]), ("/cd 'space dir/'".into(), false));
        assert_eq!(complete("/cd nothing", &["tab"]), ("/cd nothing".into(), false));
        let absolute = format!("/cd {}/src-", root.display());
        assert_eq!(complete(&absolute, &["tab"]).0, format!("{absolute}old/"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn draws_inside_its_area_at_any_size() {
        let mut composer = typed("wide 日本語 👨‍👩‍👧 text that wraps");
        composer.paste(&"x\n".repeat(20));
        write(&mut composer, "\tend   ");
        for width in 0..20 {
            for height in 0..8 {
                screen(&mut composer, width, height);
                screen(&mut Composer::new(Vec::new()), width, height);
            }
        }
        let mut composer = with_commands("/");
        for (width, height) in [(1, 1), (3, 2), (5, 9), (40, 1)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| composer.draw_popup(frame, Rect::new(0, 0, width + 5, height + 5))).unwrap();
        }
    }
}
