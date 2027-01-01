use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

use crate::agent::Delivery;
use crate::agent::prompt::SKILL_COMMAND;
use crate::find::{FileIndex, background};
use crate::text::composed;
use crate::tui::click::Click;
use crate::tui::commands::{is_alias, is_builtin};
use crate::tui::complete::{self, Command, Folders, Popup, Source};
use crate::tui::draft::{Draft, Editing, Image, Prompt, TAB, TextRow, clean_paste, pasted_image, shared_edit};
use crate::tui::row;
use crate::tui::theme::{accent, bold, dim, reversed, theme};

pub const HISTORY_LIMIT: usize = 100;
const UNDO_LIMIT: usize = 100;
/// Columns in front of the text, with the marker of the input.
const GUTTER: u16 = row::MARGIN + 2;
/// Columns on the right for the cursor after a full row and for the scroll marks.
const MARGIN: u16 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Ignored,
    Handled,
    Submit(Delivery),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    Typing,
    Kill,
    /// Tab has completed something.
    Completion,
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
    /// Whether the mouse has scrolled, so that the cursor can be out of view until the next key for it.
    is_away: bool,
    /// Where the text was drawn, without the marker.
    text_area: Rect,
    /// The bytes that the mouse has selected. It ends with any change of the draft or the cursor.
    selection: Option<Range<usize>>,
    /// The last press of the mouse button, on a character or the end of a row.
    click: Option<Click<Range<usize>>>,

    commands: Vec<Command>,
    /// What can follow `/provider`.
    providers: Vec<String>,
    files: FileIndex,
    /// Where a command with `!` runs, which can be another folder than that of `files`.
    shell_cwd: PathBuf,
    folders: Option<Receiver<(String, Folders)>>,
    popup: Option<Popup>,
    /// Start of the token whose popup was closed by the user.
    dismissed: Option<usize>,
}

const PROVIDER_COMMAND: &str = "/provider ";

/// Whether a path or a quoted text can begin right after this character.
fn can_precede(c: char) -> bool {
    c.is_whitespace() || "([{\"'`".contains(c)
}

impl Composer {
    pub fn new() -> Self {
        let room = 80;
        Self {
            draft: Draft::default(),
            cursor: 0,
            column: None,
            last: Change::Other,
            undo: Vec::new(),
            killed: Draft::default(),
            history: Vec::new(),
            recalled: None,
            room,
            rows: Draft::default().rows(0, room),
            scroll: 0,
            is_away: false,
            text_area: Rect::default(),
            selection: None,
            click: None,
            commands: Vec::new(),
            providers: Vec::new(),
            files: FileIndex::new(PathBuf::from(".")),
            shell_cwd: PathBuf::from("."),
            folders: None,
            popup: None,
            dismissed: None,
        }
    }

    /// Replaces the prompts that ↑ goes through, oldest first.
    pub fn set_history(&mut self, history: Vec<String>) {
        self.history.clear();
        self.recalled = None;
        for entry in history {
            self.remember(Draft::plain(clean_paste(&entry)));
        }
    }

    pub fn set_commands(&mut self, commands: Vec<Command>) {
        self.commands = commands;
        self.wrap();
        if self.popup.as_ref().is_some_and(|popup| matches!(popup.source, Source::Commands)) {
            self.refresh_popup();
        }
    }

    pub fn set_providers(&mut self, names: Vec<String>) {
        self.providers = names;
    }

    pub fn cwd(&self) -> &Path {
        self.files.cwd()
    }

    pub fn set_cwd(&mut self, cwd: PathBuf) {
        self.shell_cwd.clone_from(&cwd);
        self.files = FileIndex::new(cwd);
        self.folders = None;
        // An open list stays until the new files are there. Without it, enter would send what the user has not finished.
        if self.popup.as_ref().is_some_and(|popup| matches!(popup.source, Source::Files)) {
            self.files.refresh();
        }
    }

    /// Names another folder for commands with `!`, until the next `set_cwd`.
    pub fn set_shell_cwd(&mut self, cwd: PathBuf) {
        self.shell_cwd = cwd;
    }

    pub fn is_empty(&self) -> bool {
        self.draft.text.is_empty()
    }

    fn is_blank(&self) -> bool {
        self.draft.text[self.start()..].trim().is_empty()
    }

    /// Whether enter runs the draft in the shell. Only the main input has a list of commands, and only there `!` runs one.
    pub fn is_shell(&self) -> bool {
        self.draft.text.starts_with('!') && !self.commands.is_empty()
    }

    /// Where the text that the user sees starts. The `!` of a shell command is drawn as the marker instead.
    fn start(&self) -> usize {
        usize::from(self.is_shell())
    }

    /// Makes text of a shell command. Returns false when the draft is not one.
    pub fn leave_shell(&mut self) -> bool {
        if !self.is_shell() {
            return false;
        }
        // Another `!` would start a command again, so it gets a space in front.
        let space = if self.draft.text.starts_with("!!") { " " } else { "" };
        let cursor = self.cursor - 1 + space.len();
        self.replace(0..1, Draft::plain(space), Change::Other);
        self.go(cursor);
        // A list that was closed stays closed, although its text has moved.
        self.dismissed = self.dismissed.map(|start| start.saturating_sub(1) + space.len());
        true
    }

    #[cfg(test)]
    fn text(&self) -> String {
        self.draft.expand().text
    }

    pub fn key(&mut self, key: KeyEvent) -> Key {
        if is_system_key(key) {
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
            KeyCode::Tab if plain => self.tab(),
            KeyCode::Up if plain => self.up(),
            KeyCode::Down if plain => self.down(),
            code => self.edit_key(code, ctrl, alt),
        }
    }

    fn edit_key(&mut self, code: KeyCode, ctrl: bool, alt: bool) -> Key {
        let at = self.cursor;
        if let Some(editing) = shared_edit(&self.draft, at, code, ctrl, alt) {
            return match editing {
                Editing::Type(c) => self.type_text(c.encode_utf8(&mut [0; 4])),
                Editing::Cut { range, kills: true } => self.kill(if range.end == at { range.start } else { range.end }),
                Editing::Cut { range, .. } => self.delete(range),
                Editing::Move(to) => self.go(to),
            };
        }
        let draft = &self.draft;
        match code {
            KeyCode::Home => self.go(draft.line_start(at)),
            KeyCode::End => self.go(draft.line_end(at)),
            KeyCode::Char(c) if !alt => match c {
                'j' => self.type_text("\n"),
                'a' => self.go(draft.line_start(at)),
                'e' => self.go(draft.line_end(at)),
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

    /// Pasting the same text again replaces its label by the text itself. Returns what the user should know.
    /// The path of an image becomes the image, when the model can get one.
    pub fn paste(&mut self, text: &str, takes_images: bool) -> Option<&'static str> {
        let text = clean_paste(text);
        let label = self.draft.label_before(self.cursor, &text);
        // Pasted text is a message. Only a typed `!` or `/` runs a command.
        let start = label.as_ref().map_or(self.cursor, |label| label.start);
        let space = if start == 0 && text.starts_with(['/', '!']) { " " } else { "" };

        if let Some(label) = label {
            self.replace(label, Draft::plain(format!("{space}{text}")), Change::Other);
            self.refresh_popup();
            return None;
        }
        // A command needs the path itself.
        let image = if self.is_shell() { None } else { pasted_image(&text, self.files.cwd()) };
        let notice = match image {
            Some(Ok(_)) if !takes_images => Some("Without images = true in the config, the path of an image stays text."),
            Some(Ok(image)) => {
                self.attach(image);
                return None;
            }
            Some(Err(notice)) => Some(notice),
            None => None,
        };
        let mut pasted = self.draft.pasted(text);
        pasted.insert(0, Draft::plain(space));
        self.insert(pasted, Change::Other);
        self.refresh_popup();
        notice
    }

    pub fn attach(&mut self, image: Image) {
        self.insert(Draft::image(image), Change::Other);
        self.refresh_popup();
    }

    pub fn set(&mut self, input: Prompt) {
        self.replace_all(Draft::from_prompt(input));
    }

    /// Replaces the draft by what an editor has made of it. `images` are those that the draft had.
    pub fn set_edited(&mut self, text: &str, images: &[Image]) {
        self.replace_all(Draft::from_edited(text, images));
    }

    fn replace_all(&mut self, draft: Draft) {
        self.replace(0..self.draft.text.len(), draft, Change::Other);
        self.popup = None;
    }

    pub fn prepend(&mut self, input: Prompt) {
        let mut restored = Draft::from_prompt(input);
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
    pub fn input(&self) -> Prompt {
        let mut input = self.draft.expand();
        // A paste behind its label is a message, so its first `!` or `/` may not run a command.
        if input.text.starts_with(['/', '!']) && !self.draft.text.starts_with(['/', '!']) {
            input.text.insert(0, ' ');
        }
        input
    }

    /// Empties the input box and keeps the draft in the history.
    pub fn take(&mut self) -> Prompt {
        let input = self.input();
        let draft = std::mem::take(&mut self.draft);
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

    /// Adds a draft as the newest entry. An equal older entry is removed.
    fn remember(&mut self, draft: Draft) {
        if draft.text.trim().is_empty() {
            return;
        }
        self.history.retain(|entry| *entry != draft);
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
        self.clear_selection();
        self.click = None;
        self.wrap();
    }

    /// Wraps the draft and keeps the cursor behind the marker.
    fn wrap(&mut self) {
        self.cursor = self.cursor.max(self.start());
        self.rows = self.draft.rows(self.start(), self.room);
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
        // New text can join the character after it into one cluster, which the cursor may not split. A label is a unit of its own.
        let is_at_label = |at| draft.elements.iter().any(|element| element.range.start == at);
        while !is_at_label(cursor) && !GraphemeCursor::new(cursor, draft.text.len(), true).is_boundary(&draft.text, 0).unwrap_or(true) {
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

    /// Inserts text as if the user had typed it, which keeps a command a command.
    pub fn type_text(&mut self, text: &str) -> Key {
        self.insert(Draft::plain(text), Change::Typing);
        self.refresh_popup();
        Key::Handled
    }

    fn delete(&mut self, range: Range<usize>) -> Key {
        if range.is_empty() {
            return Key::Ignored;
        }
        if range.start < self.start() {
            self.leave_shell();
            return Key::Handled;
        }
        self.replace(range, Draft::default(), Change::Other);
        self.refresh_popup();
        Key::Handled
    }

    /// Deletes up to `to` and keeps the text for ctrl+y. Consecutive kills are joined.
    fn kill(&mut self, to: usize) -> Key {
        let at = self.cursor;
        // Right behind the `!` of a shell command, this leaves shell mode. From further on, the `!` stays.
        if to < at && at == self.start() {
            return self.delete(to..at);
        }
        let to = to.max(self.start());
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
        self.clear_selection();
        self.click = None;
        let to = to.max(self.start());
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
        if self.is_blank() { Key::Ignored } else { Key::Submit(Delivery::Steer) }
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
        let at_end = self.cursor == self.start() || self.cursor == self.draft.text.len();
        self.recalled.filter(|&index| at_end && self.history[index] == self.draft)
    }

    /// Shows a history entry. Past the newest one is the empty draft that recalling started from.
    fn recall(&mut self, index: usize) -> Key {
        let entry = self.history.get(index).cloned();
        self.recalled = entry.is_some().then_some(index);
        self.replace_all(entry.unwrap_or_default());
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

    // Mouse. It selects text to copy as in the conversation, and leaves the cursor where it is.

    /// The character or label at a place on screen. It is empty at the edges of a row.
    fn character_at(&self, (x, y): (u16, u16)) -> Range<usize> {
        let area = self.text_area;
        let mut index = self.scroll + usize::from(y.saturating_sub(area.y));
        // Below the box, only rows that the user has seen are selected.
        if self.scroll < self.lowest_scroll() {
            index = index.min((self.scroll + usize::from(area.height)).saturating_sub(1));
        }
        let Some(row) = self.rows.get(index) else {
            let end = self.draft.text.len();
            return end..end;
        };
        if x < area.x || y < area.y {
            return row.start..row.start;
        }
        let (mut at, mut left) = (row.start, usize::from(x - area.x));
        for glyph in self.draft.glyphs(row.start..row.end) {
            let end = at + glyph.text.len();
            if left < glyph.width {
                return at..end;
            }
            left -= glyph.width;
            at = end;
        }
        at..at
    }

    pub fn press(&mut self, place: (u16, u16)) {
        let click = Click::after(self.click.take(), place, self.character_at(place));
        let start = click.point.start;
        let selection = match click.count {
            2 => self.draft.word_around(click.point.clone()),
            3 => Some(self.draft.line_start(start).max(self.start())..self.draft.line_end(start)),
            _ => None,
        };
        self.selection = selection.filter(|selection| !selection.is_empty());
        self.click = Some(click);
        // The text below the pointer stays there.
        self.is_away = !self.is_in_view(self.row());
    }

    pub fn drag(&mut self, place: (u16, u16)) {
        let Some(click) = &self.click else { return };
        if !click.selects_to(place, self.selection.is_some()) {
            return;
        }
        if place.1 < self.text_area.y {
            self.scroll = self.scroll.saturating_sub(1);
            self.is_away = true;
        } else if place.1 >= self.text_area.bottom() {
            self.scroll = (self.scroll + 1).min(self.lowest_scroll());
            self.is_away = true;
        }
        // The character under the pointer is part of the selection in both directions.
        let (from, to) = (&click.point, self.character_at(place));
        self.selection = Some(from.start.min(to.start)..from.end.max(to.end)).filter(|selection| !selection.is_empty());
    }

    /// Ends a click or drag and returns the selected text, with the pastes in place of their labels.
    pub fn release(&mut self) -> Option<String> {
        let selected = self.draft.clone().cut(self.selection.clone()?).expand().text;
        Some(selected.trim_end().to_string()).filter(|text| !text.is_empty())
    }

    pub fn clear_selection(&mut self) -> bool {
        self.is_away = false;
        self.selection.take().is_some()
    }

    fn is_in_view(&self, row: usize) -> bool {
        (self.scroll..self.scroll + usize::from(self.text_area.height)).contains(&row)
    }

    fn lowest_scroll(&self) -> usize {
        self.rows.len().saturating_sub(self.text_area.height.into())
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

    pub fn tick(&mut self) {
        if self.files.poll() {
            self.update_files();
        }
        self.poll_folders();
    }

    fn update_files(&mut self) {
        let Some(popup) = self.popup.as_mut().filter(|popup| matches!(popup.source, Source::Files)) else { return };
        let typed = &self.draft.text[popup.range.start + 1..self.cursor];
        let query = typed.strip_prefix('"').unwrap_or(typed);
        popup.replace_items(complete::match_files(&self.files, query));
    }

    fn poll_folders(&mut self) {
        let Some(pending) = &self.folders else { return };
        let found = pending.try_recv();
        if matches!(found, Err(TryRecvError::Empty)) {
            return;
        }
        self.folders = None;
        let (Ok((requested, folders)), Some(range)) = (found, self.folder_argument()) else { return };
        let argument = &self.draft.text[range.start..self.cursor];
        let unchanged = argument == requested;
        let Some(items) = folders.search(argument) else { return };
        let single = items.len() == 1;
        self.popup = Some(Popup::new(Source::Folders(folders), range, items));
        if unchanged && single {
            self.accept(false);
        }
    }

    /// The path after `/cd ` when the cursor is in it.
    fn folder_argument(&self) -> Option<Range<usize>> {
        let rest = self.draft.text[..self.cursor].strip_prefix("/cd")?;
        let argument = rest.trim_start_matches([' ', '\t']);
        let valid = argument.len() < rest.len() && !rest.contains('\n') && self.draft.elements.is_empty();
        valid.then(|| self.cursor - argument.len()..self.draft.line_end(self.cursor))
    }

    /// The next label behind the cursor, or the end of the draft.
    fn next_label(&self) -> usize {
        let mut labels = self.draft.elements.iter().map(|element| element.range.start);
        labels.find(|&start| start >= self.cursor).unwrap_or(self.draft.text.len())
    }

    /// The `/command` around the cursor, or the `@path` in front of it.
    fn token(&self) -> Option<(Source, Range<usize>)> {
        let (before, after) = self.draft.text.split_at(self.cursor);
        let space = after.find(char::is_whitespace).map_or(self.draft.text.len(), |at| self.cursor + at);
        if before.starts_with('/') && !before.contains(char::is_whitespace) {
            return Some((Source::Commands, 0..space.min(self.next_label())));
        }
        let argument = before.strip_prefix(PROVIDER_COMMAND).filter(|argument| !argument.is_empty());
        if argument.is_some_and(|argument| !argument.contains(char::is_whitespace)) {
            return Some((Source::Providers, PROVIDER_COMMAND.len()..space.min(self.next_label())));
        }
        // More skills can follow the first one. Another word with a slash there is a path.
        if before.starts_with('/') && !before.contains("\n\n") {
            let word = before.split(char::is_whitespace).next_back().unwrap_or_default();
            let start = self.cursor - word.len();
            let skill = format!("/{SKILL_COMMAND}");
            let is_started = !word.is_empty() && (skill.starts_with(word) || word.starts_with(&skill));
            if is_started && before[..start].split_whitespace().all(|word| word.starts_with(&skill)) {
                return Some((Source::Commands, start..space.min(self.next_label())));
            }
        }

        let line_start = self.draft.line_start(self.cursor);
        before[line_start..].rmatch_indices('@').find_map(|(at, _)| {
            let start = line_start + at;
            let first = start == self.start() || before[..start].ends_with(can_precede);
            let is_open = match before[start + 1..].strip_prefix('"') {
                Some(path) => !path.contains('"'),
                None => !before[start..].contains(char::is_whitespace),
            };
            (first && is_open).then_some((Source::Files, start..self.cursor))
        })
    }

    /// Where the `@path` that begins at `start` ends, once `accepted` was chosen for it.
    /// Without a closing quote, only words that continue the accepted path belong to it.
    fn path_end(&self, start: usize, accepted: &str) -> usize {
        let typed = &self.draft.text[start + 1..self.cursor];
        let mut after = &self.draft.text[self.cursor..self.draft.line_end(self.cursor).min(self.next_label())];
        let quoted = typed.strip_prefix('"');
        if quoted.is_none() {
            after = after.split(char::is_whitespace).next().unwrap_or_default();
        } else if let Some(at) = after.find('"').filter(|&at| !after[..at].ends_with(can_precede)) {
            return self.cursor + at + 1;
        }

        let typed = quoted.unwrap_or(typed);
        let accepted = composed(accepted).to_lowercase();
        let continues = |end: &usize| accepted.contains(&composed(&format!("{typed}{}", &after[..*end])).to_lowercase());
        let ends = after.split_word_bound_indices().map(|(at, word)| at + word.len());
        self.cursor + ends.take_while(continues).last().unwrap_or(0)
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
        let (commands, is_file) = (matches!(source, Source::Commands), matches!(source, Source::Files));
        // An alias is not in the list, which would offer other commands that enter then runs instead.
        let query = self.draft.text[range.start..self.cursor].strip_prefix('/').filter(|query| commands && !is_alias(query));
        let offered = self.commands.iter().filter(|command| range.start == 0 || command.name.starts_with(SKILL_COMMAND));
        let items = match source {
            Source::Providers => complete::match_names(&self.providers, &self.draft.text[range.start..self.cursor]),
            _ => query.map(|query| complete::match_commands(offered, query)).unwrap_or_default(),
        };
        self.popup = Some(Popup::new(source, range, items));
        if is_file {
            if open.is_none() {
                self.files.refresh();
            }
            self.update_files();
        }
    }

    /// Tab without a popup. It completes what is at the cursor, or sends a message as a follow-up.
    fn tab(&mut self) -> Key {
        if let Some(range) = self.folder_argument() {
            let argument = self.draft.text[range.start..self.cursor].to_string();
            let cwd = self.files.cwd().to_path_buf();
            self.folders = Some(background(move || {
                let folders = Folders::list(&argument, &cwd);
                (argument, folders)
            }));
            return Key::Handled;
        }
        self.dismissed = None;
        self.refresh_popup();
        if self.completing() {
            return Key::Handled;
        }
        // Whoever presses tab once more than a completion needs has not finished the message.
        let is_completing = self.token().is_some() || self.last == Change::Completion;
        if is_completing || self.is_blank() || self.is_shell() || is_builtin(&self.input().text) {
            return Key::Ignored;
        }
        Key::Submit(Delivery::FollowUp)
    }

    pub fn completion_at(&self, at: (u16, u16)) -> Option<(usize, String)> {
        self.popup.as_ref()?.hit(at)
    }

    /// A click only completes, as tab does. Enter could submit the command.
    pub fn choose_completion(&mut self, index: usize, insert: &str) {
        if self.popup.as_mut().is_some_and(|popup| popup.choose(index, insert)) {
            self.accept(false);
        }
    }

    fn accept(&mut self, enter: bool) -> Key {
        let Some(popup) = self.popup.take() else { return Key::Ignored };
        let Some(item) = popup.selected() else { return Key::Ignored };
        let mut range = popup.range.clone();
        let mut insert = item.insert.clone();
        let change = if enter { Change::Other } else { Change::Completion };
        if matches!(popup.source, Source::Folders(_)) {
            let quoted = !insert.ends_with('/');
            self.replace(range, Draft::plain(insert), change);
            self.cursor -= usize::from(quoted);
            return Key::Handled;
        }

        if matches!(popup.source, Source::Providers) {
            self.replace(range, Draft::plain(insert), change);
            return if enter { Key::Submit(Delivery::Steer) } else { Key::Handled };
        }

        if matches!(popup.source, Source::Files) {
            range.end = self.path_end(range.start, &item.label);
            if !enter && item.label.ends_with('/') {
                let is_quoted = insert.ends_with('"');
                // The rest of the path stays inside the quotes.
                let goes_on = self.draft.text[range.end..].starts_with(char::is_alphanumeric);
                if is_quoted && goes_on {
                    insert.pop();
                }
                self.replace(range, Draft::plain(format!("@{insert}")), change);
                self.cursor -= usize::from(is_quoted && !goes_on);
                self.refresh_popup();
                return Key::Handled;
            }
            if self.is_shell() {
                let path = match &item.label {
                    label if self.shell_cwd != self.files.cwd() => self.files.cwd().join(label).display().to_string(),
                    // A command would take the path for an option.
                    label if label.starts_with('-') => format!("./{label}"),
                    label => label.clone(),
                };
                insert = complete::shell_quote(&path);

                // Quotes that were typed around the path are replaced too.
                let before = &self.draft.text[self.start()..range.start];
                if let Some(quote) = complete::unescape(before).1.filter(|&quote| before.ends_with(quote)) {
                    range.start -= 1;
                    range.end += usize::from(self.draft.text[range.end..].starts_with(quote));
                }
            }
        }
        // A command can be typed in front of a text, whose first word stays.
        if matches!(popup.source, Source::Commands) && self.draft.text[range.clone()] != insert {
            range.end = self.cursor;
        }

        let after = &self.draft.text[range.end..];
        if enter && matches!(popup.source, Source::Commands) && after.trim().is_empty() {
            // A command typed in full is also submitted without its argument.
            let typed = self.draft.text[range.clone()] == insert;
            if typed || self.commands.iter().any(|command| command.name == insert[1..] && !command.needs_argument) {
                self.replace(range, Draft::plain(insert), change);
                return Key::Submit(Delivery::Steer);
            }
        }
        let spaced = after.starts_with(' ');
        if !spaced {
            insert.push(' ');
        }
        self.replace(range, Draft::plain(insert), change);
        self.cursor += usize::from(spaced);
        Key::Handled
    }

    fn resize(&mut self, width: u16) {
        let room = usize::from(width.saturating_sub(GUTTER + MARGIN).max(1));
        if room != self.room {
            self.room = room;
            self.wrap();
        }
    }

    /// What can follow a command that was typed without anything after it.
    fn argument_hint(&self) -> Option<&'static str> {
        let typed = self.draft.text.strip_prefix('/')?;
        let name = typed.strip_suffix(' ').unwrap_or(typed);
        self.commands.iter().find(|command| command.name == name).map(|command| command.argument)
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
        let left = area.x + GUTTER.min(area.width - 1);
        let room = (area.right() - left).min(self.room as u16);
        self.text_area = Rect { x: left, width: room, ..body };
        let view = usize::from(body.height);
        let current = self.row();
        let lowest = self.lowest_scroll();
        self.scroll = self.scroll.min(lowest);
        if !self.is_away {
            self.scroll = self.scroll.clamp((current + 1).saturating_sub(view), current);
        }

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

        let (marker, style) = if self.is_shell() { ("! ", accent().patch(bold())) } else { ("› ", bold()) };
        let start = row::inset(body);
        buffer.set_stringn(start.x, body.y, marker, start.width.into(), if focused { style } else { dim() });
        if self.is_empty() {
            let line = row::truncate(&Line::styled(placeholder, dim()), room.into());
            buffer.set_line(left, body.y, &line, room);
        }
        for (y, row) in (body.y..body.bottom()).zip(&self.rows[self.scroll..]) {
            let mut glyphs = self.draft.glyphs(row.start..row.end);
            if let Some(selection) = &self.selection {
                let mut at = row.start;
                for glyph in &mut glyphs {
                    if selection.contains(&at) {
                        glyph.style = glyph.style.patch(reversed());
                    }
                    at += glyph.text.len();
                }
            }
            let mut spans = row::collect(&glyphs);
            for span in &mut spans {
                span.content = span.content.replace('\t', TAB).into();
            }
            buffer.set_line(left, y, &Line::from(spans), room);
        }
        if let Some(hint) = self.argument_hint().filter(|_| self.rows.len() == 1) {
            let typed = row::width(self.draft.text.trim_end()) as u16 + 1;
            let left_room = room.saturating_sub(typed);
            buffer.set_line(left + typed, body.y, &row::truncate(&Line::styled(hint, dim()), left_room.into()), left_room);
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
        if !focused {
            buffer.set_style(body, dim());
        }
        if focused && self.is_in_view(current) {
            let x = (left + self.cursor_column() as u16).min(area.right() - 1);
            frame.set_cursor_position((x, body.y + (current - self.scroll) as u16));
        }
    }

    /// Draws the list above the input box and returns where it is.
    pub fn draw_popup(&mut self, frame: &mut Frame, above: Rect) -> Rect {
        self.popup.as_mut().map(|popup| popup.draw(frame, above)).unwrap_or_default()
    }
}

/// Whether it is a shortcut of the system or the terminal, which some terminals also report.
pub fn is_system_key(key: KeyEvent) -> bool {
    key.modifiers.intersects(KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META)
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
        let mut composer = Composer::new();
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
        assert!(area.is_empty() || composer.is_away || area.contains(cursor), "cursor outside at size {width}x{height}");
        let row = |y| (1..=width).map(|x| buffer[(x, y)].symbol()).collect::<String>().trim_end().to_string();
        ((1..=height).map(row).collect(), (cursor.x.saturating_sub(1), cursor.y.saturating_sub(1)))
    }

    /// Selects from one place in the box to another one, and returns what is copied.
    fn select(composer: &mut Composer, from: (u16, u16), to: (u16, u16)) -> Option<String> {
        // The box of `screen` starts one column and row further, and its text behind the marker and below a line.
        let place = |(x, y): (u16, u16)| (x + 1 + GUTTER, y + 2);
        composer.clear_selection();
        composer.press(place(from));
        composer.drag(place(to));
        composer.release()
    }

    #[test]
    fn selected_text_is_copied_as_it_was_typed() {
        let mut composer = typed("one two three 한국어\n\tend");
        // Wraps behind "three".
        screen(&mut composer, 20, 8);
        assert_eq!(select(&mut composer, (4, 0), (1, 1)).unwrap(), "two three 한");
        assert_eq!(select(&mut composer, (1, 1), (8, 0)).unwrap(), "three 한");
        assert_eq!(select(&mut composer, (4, 0), (0, 9)).unwrap(), "two three 한국어\n\tend");
        assert_eq!(select(&mut composer, (15, 0), (15, 0)), None);

        let mut composer = typed("!cat a.txt");
        composer.set_commands(vec![Command { name: "/new".into(), description: String::new(), argument: "", needs_argument: false }]);
        screen(&mut composer, 30, 3);
        assert_eq!(select(&mut composer, (6, 0), (0, 0)).unwrap(), "cat a.t");
    }

    #[test]
    fn a_label_is_selected_as_a_whole_and_copied_as_what_it_stands_for() {
        let mut composer = typed("see ");
        let pasted = "line\n".repeat(20);
        composer.paste(&pasted, true);
        composer.attach(image("a"));
        composer.type_text(" src/main.rs:10, done");
        screen(&mut composer, 78, 3);
        assert_eq!(select(&mut composer, (0, 0), (6, 0)).unwrap(), format!("see {}", pasted.trim_end()));

        let mut click = |x, count| {
            composer.click = None;
            for _ in 0..count {
                composer.press((x + 1 + GUTTER, 2));
            }
            composer.release()
        };
        let width = "see [Pasted 20 lines][Image 1] ".len() as u16;
        assert_eq!(click(width - 3, 2).unwrap(), "[Image 1]");
        assert_eq!(click(width + 5, 2).unwrap(), "src/main.rs:10");
        assert_eq!(click(width + 14, 2), None);
        assert_eq!(click(width, 3).unwrap(), format!("see {pasted}[Image 1] src/main.rs:10, done"));
        assert_eq!(click(width, 1), None);
    }

    #[test]
    fn a_selection_can_leave_the_cursor_and_ends_with_the_next_change() {
        let mut composer = typed(&(0..20).map(|n| format!("{n}\n")).collect::<String>());
        screen(&mut composer, 20, 7);
        composer.press((2 + GUTTER, 2));
        for _ in 0..30 {
            composer.drag((1 + GUTTER, 0));
        }
        assert_eq!(composer.release().unwrap(), (0..=16).map(|n| n.to_string()).collect::<Vec<_>>().join("\n"));
        assert!(screen(&mut composer, 20, 7).0[1].contains("› 0"));
        // The text stays below the pointer when the next selection starts.
        assert_eq!(select(&mut composer, (0, 1), (0, 2)).unwrap(), "1\n2");
        // Below the box, each step takes one more row, however far away the pointer is.
        assert_eq!(select(&mut composer, (0, 4), (5, 40)).unwrap(), "4\n5");

        // A key ends it also while the button is held.
        composer.press((2 + GUTTER, 2));
        press(&mut composer, "left");
        composer.drag((2 + GUTTER, 4));
        assert_eq!(composer.release(), None);

        press(&mut composer, "x");
        assert_eq!(composer.release(), None);
        assert!(screen(&mut composer, 20, 7).0[5].contains("x"));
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
        assert_eq!(composer.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::SUPER)), Key::Ignored);
    }

    #[test]
    fn up_and_down_follow_wrapped_rows() {
        let mut composer = typed("one two 日本語日本語 end");
        // Ten columns of text: "one two 日" / "本語日本語" / "end".
        assert_eq!(composer.height(15, 20), 5);
        press(&mut composer, "up");
        assert_eq!(screen(&mut composer, 15, 5).1, (5, 2));
        press(&mut composer, "up");
        assert_eq!(screen(&mut composer, 15, 5).1, (6, 1));
        assert_eq!(press(&mut composer, "up"), Key::Ignored);
        press(&mut composer, "down down");
        assert_eq!(screen(&mut composer, 15, 5).1, (6, 3));
        assert_eq!(press(&mut composer, "down"), Key::Ignored);
    }

    #[test]
    fn spaces_after_a_full_row_continue_on_the_next() {
        let mut composer = typed("0123456789 ");
        assert_eq!(screen(&mut composer, 15, 4).1, (13, 1));
        write(&mut composer, "  a");
        let (rows, cursor) = screen(&mut composer, 15, 4);
        assert_eq!((rows[1].as_str(), rows[2].as_str(), cursor), (" › 0123456789", "     a", (6, 2)));
    }

    #[test]
    fn scrolls_inside_a_small_box() {
        let mut composer = Composer::new();
        composer.set(Prompt { text: "a\nb\nc\nd".into(), images: Vec::new() });
        let (rows, cursor) = screen(&mut composer, 11, 4);
        assert_eq!((rows[1].as_str(), rows[2].as_str(), cursor), (" › c      ↑", "   d", (4, 2)));
        press(&mut composer, "up up");
        let (rows, cursor) = screen(&mut composer, 11, 4);
        assert_eq!((rows[1].as_str(), rows[2].as_str(), cursor), (" › b      ↑", "   c      ↓", (4, 1)));
    }

    #[test]
    fn large_pastes_are_one_element_and_expand() {
        let long = "line\r\n".repeat(12);
        let expanded = "line\n".repeat(12);
        let mut composer = typed("see ");
        composer.paste(&"item\r\n".repeat(12), true);
        composer.paste(&long, true);
        assert_eq!(composer.draft.text, "see [Pasted 12 lines][Pasted 12 lines #2]");
        press(&mut composer, "left backspace");
        assert_eq!(composer.draft.text, "see [Pasted 12 lines #2]");
        press(&mut composer, "end ctrl+w ctrl+y");
        assert_eq!(composer.take().text, format!("see {expanded}"));

        composer.paste("\u{1b}[31mred\u{1b}[0m\ta\rb\u{7}", true);
        assert_eq!(composer.text(), "red\ta\nb");
        composer.take();
        composer.paste(&format!("!{long}"), true);
        composer.paste("!", true);
        assert_eq!(composer.text(), format!(" !{expanded}!"));
    }

    #[test]
    fn pasting_the_same_text_again_shows_it() {
        let long = format!("!{}", "line\n".repeat(12));
        let mut composer = Composer::new();
        composer.paste(&long, true);
        composer.paste(&long.replace('\n', "\r"), true);
        assert_eq!(composer.draft, Draft::plain(format!(" {long}")));
        press(&mut composer, "ctrl+_");
        assert_eq!(composer.draft.text, " [Pasted 12 lines]");

        // Only the label right before the cursor counts.
        write(&mut composer, " ");
        composer.paste(&long, true);
        assert_eq!(composer.draft.text, " [Pasted 12 lines] [Pasted 12 lines #2]");
        assert_eq!(composer.text(), format!(" {long} {long}"));
    }

    #[test]
    fn images_stay_numbered_in_text_order() {
        let mut composer = Composer::new();
        composer.attach(image("a"));
        composer.attach(image("b"));
        press(&mut composer, "home");
        composer.attach(image("c"));
        press(&mut composer, "right backspace");
        assert_eq!(composer.text(), "[Image 1][Image 2]");

        let queued = Prompt { text: "look at [Image 1]".into(), images: vec![image("q")] };
        composer.prepend(queued);
        write(&mut composer, "!");
        let input = composer.take();
        assert_eq!(input.text, "look at [Image 1]\n\n[Image 2]![Image 3]");
        assert_eq!(input.images, [image("q"), image("c"), image("b")]);

        let joined = Prompt { text: "one [Image 1] two [Image 1]".into(), images: vec![image("a"), image("b")] };
        composer.prepend(joined);
        let input = composer.take();
        assert_eq!(input.text, "one [Image 1] two [Image 2]");
        assert_eq!(input.images, [image("a"), image("b")]);
    }

    #[test]
    fn labels_keep_their_images_in_an_editor() {
        let edited = |text: &str| {
            let mut composer = Composer::new();
            composer.attach(image("a"));
            composer.attach(image("b"));
            composer.set_edited(text, &composer.input().images);
            let input = composer.take();
            (input.text, input.images.into_iter().map(|image| image.data).collect::<String>())
        };
        assert_eq!(edited("[Image 2] or [Image 1]"), ("[Image 1] or [Image 2]".into(), "ba".into()));
        assert_eq!(edited("only [Image 2]"), ("only [Image 1]".into(), "b".into()));
        assert_eq!(edited("[Image 9] and [Image 0], [Image 2]"), ("[Image 9] and [Image 0], [Image 1]".into(), "b".into()));
        assert_eq!(edited("none"), ("none".into(), String::new()));
    }

    #[test]
    fn a_text_without_its_images_has_no_labels() {
        let text_only = |text: &str, count| Prompt { text: text.into(), images: vec![image("a"); count] }.text_only();
        assert_eq!(text_only("[Image 1] and [Image 1] like [Image 3]", 2), "and like [Image 3]");
        assert_eq!(text_only("typed [Image 1]", 0), "typed [Image 1]");
        // A message does not become a command.
        assert_eq!([text_only("[Image 1] /new", 1), text_only("[Image 1]!ls", 1)], [" /new", " !ls"]);
        assert_eq!(text_only("/skill:draw like [Image 1]", 1), "/skill:draw like ");
    }

    #[test]
    fn the_cursor_stays_out_of_a_label_behind_a_joining_character() {
        let mut composer = Composer::new();
        composer.paste(&"line\n".repeat(12), true);
        press(&mut composer, "home \u{6dd} x");
        assert_eq!(composer.text(), format!("\u{6dd}x{}", "line\n".repeat(12)));
    }

    #[test]
    fn a_draft_that_was_not_sent_returns_unchanged() {
        let mut composer = typed("see ");
        composer.paste(&"line\n".repeat(12), true);
        composer.take();
        composer.put_back();
        assert_eq!(composer.draft.text, "see [Pasted 12 lines]");
        composer.take();
        press(&mut composer, "up");
        assert_eq!(composer.draft.text, "see [Pasted 12 lines]");
    }

    #[test]
    fn pasted_image_path_attaches_the_image() {
        let root = folder("image");
        // The type comes from the content, because images from the web often have the wrong extension.
        fs::write(root.join("my shot.PNG"), b"\xff\xd8\xff").unwrap();
        fs::write(root.join("notes.png"), "text").unwrap();
        fs::File::create(root.join("large.png")).unwrap().set_len(crate::llm::message::MAX_IMAGE_BYTES + 1).unwrap();
        let mut composer = with_commands("!ls ");
        composer.set_cwd(root.clone());
        composer.paste("'my shot.PNG'", true);
        assert_eq!(composer.take().text, "!ls 'my shot.PNG'");

        // Terminals escape a dropped path in different ways.
        for name in ["it's [1] & $x.png", "back\\slash.png"] {
            fs::write(root.join(name), b"\xff\xd8\xff").unwrap();
        }
        for path in [r"it\'s\ \[1\]\ \&\ \$x.png", r"'it'\''s [1] & $x.png'", "it's [1] & $x.png", r"back\slash.png", r"back\\slash.png"] {
            composer.paste(path, true);
            assert_eq!(composer.take().text, "[Image 1]", "{path}");
        }

        for (path, takes_images) in [("large.png", true), (r"my\ shot.PNG", false)] {
            assert!(composer.paste(path, takes_images).is_some());
            assert_eq!(composer.take().text, path);
        }
        composer.paste(&format!("'{}'", root.join("my shot.PNG").display()), true);
        composer.paste("my\\ shot.PNG ", true);
        composer.paste("missing.png", true);
        composer.paste("notes.png", true);
        let input = composer.take();
        assert_eq!(input.text, "[Image 1][Image 2]missing.pngnotes.png");
        assert_eq!(input.images[1], Image { mime: "image/jpeg".into(), data: "/9j/".into() });
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn history_is_recalled_only_from_an_empty_or_unchanged_draft() {
        let mut composer = Composer::new();
        composer.set_history(["two\nlines", "one", "two\nlines"].map(String::from).to_vec());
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
        composer.take();
        press(&mut composer, "up");
        assert_eq!(composer.text(), "draft");
    }

    #[test]
    fn enter_submits_or_breaks_the_line() {
        let mut composer = typed("a\\");
        assert_eq!(press(&mut composer, "enter"), Key::Handled);
        press(&mut composer, "shift+enter alt+enter ctrl+j b");
        assert_eq!(composer.text(), "a\n\n\n\nb");
        assert_eq!(press(&mut composer, "enter"), Key::Submit(Delivery::Steer));
        assert_eq!(press(&mut typed("  "), "enter"), Key::Ignored);
    }

    fn with_commands(text: &str) -> Composer {
        let command = |name: &str, needs_argument| {
            let argument = if needs_argument { "<name>" } else { "" };
            Command { name: name.into(), description: format!("About {name}"), argument, needs_argument }
        };
        let mut composer = Composer::new();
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

        assert_eq!(press(&mut with_commands("/res"), "enter"), Key::Submit(Delivery::Steer));
        let mut composer = with_commands("/comp");
        assert_eq!(press(&mut composer, "enter"), Key::Handled);
        assert_eq!(composer.text(), "/compact ");
        assert_eq!(press(&mut with_commands("/compact"), "enter"), Key::Submit(Delivery::Steer));

        let mut composer = with_commands("/m");
        assert!(composer.close_popup());
        write(&mut composer, "o");
        assert!(!composer.completing());
        assert_eq!(press(&mut with_commands("text /m"), "tab"), Key::Submit(Delivery::FollowUp));

        // The word behind the cursor is only replaced when it is the rest of the command.
        let complete = |text: &str, typed: &str, key: &str| {
            let mut composer = with_commands(text);
            press(&mut composer, "home");
            write(&mut composer, typed);
            (press(&mut composer, key), composer.text())
        };
        assert_eq!(complete("fix the bug", "/mcp", "tab"), (Key::Handled, "/mcp fix the bug".into()));
        assert_eq!(complete("fix", "/mcp", "enter"), (Key::Handled, "/mcp fix".into()));
        assert_eq!(complete("del", "/mo", "tab"), (Key::Handled, "/model ".into()));

        // An alias is not in the list, and enter runs it as it is.
        let mut composer = Composer::new();
        let skill = Command { name: "skill:clean-code".into(), description: String::new(), argument: "", needs_argument: false };
        composer.set_commands(vec![skill]);
        write(&mut composer, "/clea");
        assert!(composer.completing());
        write(&mut composer, "r");
        assert_eq!((press(&mut composer, "enter"), composer.text()), (Key::Submit(Delivery::Steer), "/clear".into()));
    }

    #[test]
    fn completes_what_can_follow_provider() {
        let typed = |text: &str| {
            let mut composer = with_commands("");
            composer.set_providers(["codex", "local/qwen3", "local/gemma"].map(String::from).to_vec());
            write(&mut composer, text);
            composer
        };
        let mut composer = typed("/provider qw");
        assert_eq!((press(&mut composer, "tab"), composer.text()), (Key::Handled, "/provider local/qwen3".into()));
        assert!(!composer.completing());
        assert_eq!(press(&mut composer, "enter"), Key::Submit(Delivery::Steer));

        let mut composer = typed("/provider gem");
        assert_eq!((press(&mut composer, "enter"), composer.text()), (Key::Submit(Delivery::Steer), "/provider local/gemma".into()));
        // Enter opens the list then, or says that there is no such name.
        for text in ["/provider ", "/provider nothing", "/provider local/qwen3"] {
            assert!(!typed(text).completing(), "{text}");
        }
    }

    #[test]
    fn tab_sends_only_a_message() {
        let send = |text: &str, keys: &str| {
            let mut composer = with_commands(text);
            let key = press(&mut composer, keys);
            // Nothing is lost when it is not sent.
            assert_eq!(composer.text(), text);
            key == Key::Submit(Delivery::FollowUp)
        };
        let messages =
            ["fix it", "me@example.com", "two\nlines", "/skill:review", "/skill:review the diff", "/tmp is full", " !ls", " /mcp"];
        for text in messages {
            assert!(send(text, "home tab"), "{text}");
        }
        assert!(send("/skill:review the diff", "tab") && send("/skill:review ", "tab"));
        for text in ["", "  ", "!ls", "! ", "!", "/mcp now", "/compact ", "/clear", "/x", "/skill:review", "@x", "see @x", "see (@\"a b"] {
            assert!(!send(text, "tab tab"), "{text}");
        }
        assert!(!send("/mcp", "home tab"));

        // The label of a paste stands for its text. The space in front has made it a message, so tab sends it.
        let mut composer = with_commands("");
        composer.paste(&format!("/compact {}", "line\n".repeat(12)), true);
        assert_eq!(press(&mut composer, "tab"), Key::Submit(Delivery::FollowUp));
        assert_eq!(composer.input().text, format!(" /compact {}", "line\n".repeat(12)));
    }

    #[test]
    fn tab_right_after_a_completion_sends_nothing() {
        let root = folder("twice");
        fs::write(root.join("notes.md"), "").unwrap();
        let mut composer = with_commands("read @no");
        composer.set_cwd(root.clone());
        // The files are still being read.
        assert_eq!(press(&mut composer, "tab"), Key::Ignored);
        wait(&mut composer);
        assert_eq!(press(&mut composer, "tab"), Key::Handled);
        assert_eq!(composer.text(), "read notes.md ");
        assert_eq!([(); 3].map(|()| press(&mut composer, "tab")), [Key::Ignored; 3]);
        write(&mut composer, "first");
        assert_eq!(press(&mut composer, "tab"), Key::Submit(Delivery::FollowUp));

        // A list that esc has closed opens again, and another key is enough for a message that ends in a path.
        write(&mut composer, " and @no");
        assert!(composer.close_popup());
        assert_eq!([(); 3].map(|()| press(&mut composer, "tab")), [Key::Handled, Key::Handled, Key::Ignored]);
        assert_eq!(press(&mut composer, "right tab"), Key::Submit(Delivery::FollowUp));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_command_shows_what_can_follow_it() {
        let shown = |text: &str, width: u16| {
            let mut composer = with_commands(text);
            let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
            terminal.draw(|frame| composer.draw(frame, Rect::new(0, 0, width, 1), true, "")).unwrap();
            terminal.backend().to_string().trim_matches(['"', '\n']).trim_end().to_string()
        };
        assert_eq!([shown("/model", 24), shown("/model ", 24)], [" › /model <name>"; 2]);
        assert_eq!([shown("/model a", 24), shown("/mode", 24), shown("/mcp ", 24)], [" › /model a", " › /mode", " › /mcp"]);
        assert_eq!(shown("/model", 15), " › /model <n…");
        assert!(!shown("/model", 9).contains('<'));
    }

    #[test]
    fn the_mark_of_a_shell_command_is_shown_once() {
        let shown = |composer: &mut Composer| {
            let (rows, cursor) = screen(composer, 15, 4);
            (rows[1..3].join("|").trim_end_matches('|').to_string(), cursor.0)
        };
        let mut composer = with_commands("!");
        assert_eq!((shown(&mut composer), press(&mut composer, "enter")), ((" !".into(), 3), Key::Ignored));
        write(&mut composer, "0123456789 a");
        assert_eq!(shown(&mut composer), (" ! 0123456789|   a".into(), 4));

        // Nothing goes in front of the mark, and it is only deleted from right behind it.
        press(&mut composer, "home left alt+b");
        assert_eq!(shown(&mut composer).1, 3);
        press(&mut composer, "ctrl+k . / ctrl+w");
        assert_eq!(composer.text(), "!");
        press(&mut composer, "l s home backspace");
        assert_eq!(shown(&mut composer), (" › ls".into(), 3));
        write(&mut composer, "!");
        assert_eq!(shown(&mut composer), (" ! ls".into(), 3));

        press(&mut composer, "right");
        assert!(composer.leave_shell());
        assert_eq!(shown(&mut composer), (" › ls".into(), 4));
        assert!(!composer.leave_shell());
        press(&mut composer, "ctrl+_");
        assert_eq!(composer.take().text, "!ls");
        press(&mut composer, "up home down");
        assert!(composer.is_empty());

        // A space in front makes a message of it, until it is deleted.
        composer.paste("!!", true);
        press(&mut composer, "home delete");
        assert_eq!(shown(&mut composer), (" ! !".into(), 3));
        assert!(composer.leave_shell());
        assert_eq!(shown(&mut composer), (" ›  !".into(), 4));
        assert_eq!(shown(&mut typed("!ls")).0, " › !ls");

        // Each key that deletes backwards leaves the mode, also when the command has a `!` of its own.
        for key in ["backspace", "alt+backspace", "ctrl+w", "ctrl+u"] {
            let mut composer = with_commands("!! a b");
            press(&mut composer, "ctrl+w home");
            press(&mut composer, key);
            assert_eq!(shown(&mut composer), (" ›  ! a".into(), 4), "{key}");
            press(&mut composer, "end ctrl+y");
            assert_eq!(composer.text(), " ! a b", "{key}");
        }

        // Without a `!` in front, the label of a paste is a message, also when the paste starts with one.
        let long = format!("!{}", "line\n".repeat(12));
        for (text, keys) in [("!", "home backspace"), ("", "home delete"), ("a", "home delete")] {
            let mut composer = with_commands(text);
            composer.paste(&long, true);
            assert_eq!(press(&mut composer, keys), Key::Handled);
            assert_eq!(composer.draft.text, "[Pasted 12 lines]");
            assert_eq!(composer.input().text, format!(" {long}"));
            press(&mut composer, "end");
            composer.paste(&long, true);
            assert_eq!(composer.take().text, format!(" {long}"));
        }
    }

    #[test]
    fn a_paste_that_starts_with_a_command_is_a_message() {
        for text in ["/new", "!ls"] {
            let mut composer = with_commands("");
            composer.paste(text, true);
            assert_eq!(composer.take().text, format!(" {text}"), "{text}");
        }

        // The label of a large paste lands at the start when the text in front of it is gone.
        let long = format!("/new\n{}", "line\n".repeat(11));
        let mut composer = with_commands("say ");
        composer.paste(&long, true);
        press(&mut composer, "home delete delete delete delete");
        assert_eq!(composer.draft.text, "[Pasted 12 lines]");
        assert_eq!(composer.input().text, format!(" {long}"));
    }

    #[test]
    fn popup_sits_above_the_box_in_aligned_columns() {
        let mut composer = with_commands("/");
        let mut terminal = Terminal::new(TestBackend::new(25, 4)).unwrap();
        let mut area = Rect::default();
        terminal.draw(|frame| area = composer.draw_popup(frame, Rect::new(0, 0, 25, 3))).unwrap();
        assert_eq!(area, Rect::new(0, 0, 25, 3));
        terminal.backend().assert_buffer_lines([
            Line::from(vec![
                Span::raw(" "),
                Span::styled("› /model", accent()),
                Span::raw("    "),
                Span::styled("About model", dim()),
                Span::raw(" "),
            ]),
            Line::from(vec![Span::raw("   /compact  "), Span::styled("About compa…", dim())]),
            Line::from(vec![Span::raw("   /resume   "), Span::styled("About resume", dim())]),
            Line::from(" ".repeat(25)),
        ]);
    }

    #[test]
    fn a_click_on_a_suggestion_completes_only_the_item_that_was_shown() {
        let mut composer = with_commands("/");
        let mut terminal = Terminal::new(TestBackend::new(25, 4)).unwrap();
        let area = Rect::new(0, 0, 25, 3);
        terminal
            .draw(|frame| {
                composer.draw_popup(frame, area);
            })
            .unwrap();
        let (index, insert) = composer.completion_at((5, 2)).unwrap();
        assert_eq!(insert, "/resume");
        assert!(composer.completion_at((0, 2)).is_none());
        write(&mut composer, "m");
        assert!(composer.completion_at((5, 2)).is_none());
        composer.choose_completion(index, &insert);
        assert_eq!(composer.text(), "/m");

        terminal
            .draw(|frame| {
                composer.draw_popup(frame, area);
            })
            .unwrap();
        let (index, insert) = composer.completion_at((5, 1)).unwrap();
        composer.choose_completion(index, &insert);
        assert_eq!(composer.text(), "/model ");
        assert_eq!(press(&mut composer, "tab"), Key::Ignored);
    }

    #[test]
    fn completes_every_skill_at_the_start_of_a_message() {
        let mut composer = Composer::new();
        let skill = |name: &str| Command { name: format!("skill:{name}"), description: String::new(), argument: "", needs_argument: false };
        composer.set_commands(vec![skill("review"), skill("security"), Command { name: "reload".into(), ..skill("") }]);
        write(&mut composer, "/skill:rev");
        press(&mut composer, "tab");
        write(&mut composer, "/skill:re");
        press(&mut composer, "tab");
        assert_eq!(composer.text(), "/skill:review /skill:review ");
        write(&mut composer, "/s");
        press(&mut composer, "down tab");
        assert_eq!(composer.text(), "/skill:review /skill:review /skill:security ");

        // Spaces can be wider than a byte, such as those of a Japanese keyboard or of option+space.
        let mut wide = with_commands("a\u{3000}b\u{a0}");
        assert!(!wide.completing());
        wide.set_commands(composer.commands.clone());
        wide.set(Prompt { text: String::new(), images: Vec::new() });
        write(&mut wide, "/skill:review\u{3000}/skill:sec");
        press(&mut wide, "tab");
        assert_eq!(wide.text(), "/skill:review\u{3000}/skill:security ");

        // Paths and what comes later are part of the request.
        for text in ["/re", "/src/main.rs ", "/skill:re"] {
            write(&mut composer, text);
            assert!(!composer.completing(), "{text}");
        }
        assert_eq!(press(&mut composer, "enter"), Key::Submit(Delivery::Steer));
    }

    #[test]
    fn completes_files() {
        let root = folder("files");
        for name in [".git", "src/tui", "my docs", "target", "@types"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        for name in
            [".git/config", ".gitignore", "src/tui/composer.rs", "my docs/a.md", "target/composer.rs", "-o", "@types/x.ts", "(it's).txt"]
        {
            fs::write(root.join(name), "target\n").unwrap();
        }
        let mut composer = with_commands("");
        composer.set_cwd(root.clone());

        write(&mut composer, "\u{65e5} @compo");
        wait(&mut composer);
        press(&mut composer, "enter");
        assert_eq!(composer.text(), "\u{65e5} src/tui/composer.rs ");
        write(&mut composer, "me@src @conf");
        assert!(!composer.completing());

        let mut complete = |text: &str, keys: &str| {
            composer.take();
            write(&mut composer, text);
            press(&mut composer, keys);
            (composer.text(), composer.completing())
        };
        assert_eq!(complete("@src", "enter"), ("src/ ".into(), false));
        assert_eq!(complete("@src", "tab"), ("@src/".into(), true));
        assert_eq!(complete("@src", "tab tab tab"), ("src/tui/composer.rs ".into(), false));
        assert_eq!(complete("@mydoc", "tab"), ("@\"my docs/\"".into(), true));
        assert_eq!(complete("@mydoc", "tab a tab"), ("\"my docs/a.md\" ".into(), false));
        assert_eq!(complete("!cat @-o", "tab"), ("!cat ./-o ".into(), false));
        assert_eq!(complete("!@-o", "tab"), ("!./-o ".into(), false));
        assert_eq!(complete(" !cat @-o", "tab"), (" !cat -o ".into(), false));
        assert_eq!(complete("!cat @it's", "tab"), (r"!cat '(it'\''s).txt' ".into(), false));
        assert_eq!(complete("!cat \"@it's", "tab"), (r"!cat '(it'\''s).txt' ".into(), false));
        assert_eq!(complete("!cat \"@a.md\" 'x'", "left left left left left tab tab"), ("!cat 'my docs/a.md' 'x'".into(), false));
        assert_eq!(complete("!cat \"@mydoc", "tab tab"), ("!cat 'my docs/a.md' ".into(), false));
        assert_eq!(complete("!cat \"x\"@a.md", "tab"), ("!cat \"x\"'my docs/a.md' ".into(), false));
        assert_eq!(complete("!cat @a.md", "tab"), ("!cat 'my docs/a.md' ".into(), false));
        assert_eq!(complete("@it's", "tab"), ("(it's).txt ".into(), false));
        assert_eq!(complete("@@types", "tab tab"), ("@types/x.ts ".into(), false));
        assert_eq!(complete("@\"my docs/a.md\" b", "left left left left tab tab"), ("\"my docs/a.md\" b".into(), false));
        assert_eq!(complete("@\"my docs/ \"b\"", "left left left left tab tab"), ("\"my docs/a.md\" \"b\"".into(), false));
        // The cursor goes back behind the m of "my", where the first tab opens the list.
        let left = |count: usize, keys: &str| format!("{}{keys}", "left ".repeat(count));
        assert_eq!(complete("@\"my docs/a.md\"", &left(11, "tab tab tab")), ("\"my docs/a.md\" ".into(), false));
        assert_eq!(complete("@\"my docs/a.md", &left(10, "tab tab tab")), ("\"my docs/a.md\" ".into(), false));
        assert_eq!(complete("@\"my docs/ and \"b c\"", &left(16, "tab enter")), ("\"my docs/\" and \"b c\"".into(), false));

        // What does not continue the path stays.
        assert_eq!(complete("@srcmain.rs b", &left(9, "tab tab")), ("@src/main.rs b".into(), true));
        assert_eq!(complete("@srcfix b", &left(5, "tab enter")), ("src/ fix b".into(), false));
        assert_eq!(complete("(@src/tui/composer.rs)", &left(6, "tab enter")), ("(src/tui/composer.rs )".into(), false));

        // The command runs somewhere else, where a file can have the same name.
        composer.set_shell_cwd("/".into());
        let mut complete = |text: &str| {
            composer.take();
            write(&mut composer, text);
            press(&mut composer, "enter");
            composer.text()
        };
        assert_eq!(complete("!cat @a.md"), format!("!cat '{}/my docs/a.md' ", root.display()));
        assert_eq!(complete("@compo"), "src/tui/composer.rs ");

        // A list that esc has closed stays closed when the next esc leaves shell mode.
        composer.take();
        write(&mut composer, "!cat @compo");
        assert!(composer.close_popup() && composer.leave_shell());
        write(&mut composer, "s");
        assert!(!composer.completing());

        // Ignored files are left out without a repository too. The Korean name is stored in parts, as Finder does.
        let korean = "\u{1112}\u{1161}\u{11ab}";
        fs::remove_dir_all(root.join(".git")).unwrap();
        fs::create_dir(root.join(korean)).unwrap();
        fs::write(root.join(korean).join("a.md"), "").unwrap();
        // An open list goes on with the new folder.
        composer.take();
        write(&mut composer, "@compo");
        composer.set_cwd(root.join("src"));
        assert!(composer.completing());
        wait(&mut composer);
        press(&mut composer, "enter");
        assert_eq!(composer.text(), "tui/composer.rs ");
        composer.set_cwd(root.clone());
        let mut complete = |text: &str| {
            composer.take();
            write(&mut composer, text);
            wait(&mut composer);
            press(&mut composer, "tab");
            composer.text()
        };
        assert_eq!(complete("@target"), "@target");
        assert_eq!(complete("@\u{d55c}"), format!("@{korean}/"));
        assert_eq!(complete("@\u{d55c}/"), format!("{korean}/a.md "));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn completes_folders_after_cd() {
        let root = folder("cd");
        // A Korean name in parts, as Finder stores it.
        for name in ["src/inner", "src-old", "space dir/nested", "\u{1112}\u{1161}\u{11ab}"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        fs::write(root.join("srcfile"), "").unwrap();
        std::os::unix::fs::symlink(root.join("src"), root.join("link")).unwrap();
        let complete = |text: &str, keys: &[&str]| {
            let mut composer = Composer::new();
            composer.set_cwd(root.clone());
            write(&mut composer, text);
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
        assert_eq!(complete("/cd \u{d55c}", &["tab"]).0, "/cd \u{1112}\u{1161}\u{11ab}/");
        assert_eq!(complete("/cd nothing", &["tab"]), ("/cd nothing".into(), false));
        let absolute = format!("/cd {}/src-", root.display());
        assert_eq!(complete(&absolute, &["tab"]).0, format!("{absolute}old/"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn draws_inside_its_area_at_any_size() {
        let mut composer = typed("wide 日本語 👨‍👩‍👧 text that wraps");
        composer.paste(&"x\n".repeat(20), true);
        write(&mut composer, "\tend   ");
        for width in 0..20 {
            for height in 0..8 {
                screen(&mut composer, width, height);
                screen(&mut Composer::new(), width, height);
                screen(&mut with_commands("!ls"), width, height);
            }
        }
        let mut composer = with_commands("/");
        for (width, height) in [(1, 1), (3, 2), (5, 9), (40, 1)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            let above = Rect::new(0, 0, width + 5, height + 5);
            terminal.draw(|frame| _ = composer.draw_popup(frame, above)).unwrap();
        }
    }
}
