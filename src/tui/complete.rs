use std::ops::Range;
use std::path::{Path, PathBuf};

use nucleo_matcher::Config;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Clear;
use unicode_segmentation::UnicodeSegmentation;

use crate::find::{FileIndex, rank};
use crate::text::{composed, resolve, single_line, without_period};
use crate::tui::row;
use crate::tui::theme::{accent, dim, theme};

const POPUP_ROWS: u16 = 8;

#[derive(Debug, Clone)]
pub struct Command {
    /// Without the slash.
    pub name: String,
    pub description: String,
    /// What can follow the name, such as `<folder>`. Empty when nothing can.
    pub argument: &'static str,
    pub needs_argument: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    /// Grapheme positions in the label that matched what was typed.
    matched: Vec<u32>,
    description: String,
    /// Replaces the completed text.
    pub insert: String,
}

pub fn match_commands<'a>(commands: impl Iterator<Item = &'a Command>, query: &str) -> Vec<Item> {
    let commands: Vec<&Command> = commands.collect();
    let ranked = rank(query, Config::DEFAULT, commands.iter().map(|command| command.name.as_str()));
    let item = |(index, matched): (usize, Vec<u32>)| {
        let command = commands[index];
        let name = format!("/{}", command.name);
        Item {
            label: name.clone(),
            matched: matched.into_iter().map(|at| at + 1).collect(),
            description: without_period(&single_line(&command.description)).into(),
            insert: name,
        }
    };
    ranked.into_iter().map(item).collect()
}

/// Names of which one is typed. Nothing is left to complete when it is there in full.
pub fn match_names(names: &[String], query: &str) -> Vec<Item> {
    if names.iter().any(|name| name == query) {
        return Vec::new();
    }
    let ranked = rank(query, Config::DEFAULT, names.iter().map(String::as_str));
    let item = |(index, matched): (usize, Vec<u32>)| {
        let name = &names[index];
        Item { label: name.clone(), matched, description: String::new(), insert: name.clone() }
    };
    ranked.into_iter().map(item).collect()
}

pub fn match_files(files: &FileIndex, query: &str) -> Vec<Item> {
    let item = |(path, matched): (&str, Vec<u32>)| Item { label: path.into(), matched, description: String::new(), insert: quote(path) };
    files.search(query).into_iter().map(item).collect()
}

/// Puts a path with spaces in quotes.
fn quote(path: &str) -> String {
    if path.contains(char::is_whitespace) { format!("\"{path}\"") } else { path.into() }
}

/// Splits a typed path into its opening quote and the text inside the quotes.
pub fn unquote(input: &str) -> (Option<char>, &str) {
    match input.chars().next() {
        Some(quote @ ('"' | '\'')) => (Some(quote), input[1..].strip_suffix(quote).unwrap_or(&input[1..])),
        _ => (None, input),
    }
}

/// Puts a path in quotes when the shell would read it differently.
pub fn shell_quote(path: &str) -> String {
    let is_plain = path.chars().all(|c| c.is_alphanumeric() || "_-./+@:,".contains(c));
    if is_plain { path.into() } else { format!("'{}'", path.replace('\'', r"'\''")) }
}

/// Removes quotes and backslashes as a shell does. Also returns the quote that is still open at the end.
pub fn unescape(input: &str) -> (String, Option<char>) {
    let mut path = String::new();
    let mut quote = None;
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if quote != Some('\'') => path.extend(chars.next()),
            '"' | '\'' if quote.is_none() => quote = Some(c),
            c if quote == Some(c) => quote = None,
            c => path.push(c),
        }
    }
    (path, quote)
}

/// Resolves a path that was typed or dropped into the terminal, which often escapes it for a shell.
pub fn typed_path(input: &str, cwd: &Path) -> PathBuf {
    let typed = resolve(unquote(input).1, cwd);
    if typed.exists() {
        return typed;
    }
    let unescaped = resolve(&unescape(input).0, cwd);
    if unescaped.exists() { unescaped } else { typed }
}

/// Splits a typed path after its last slash into the folder to list and the start of the wanted name.
fn split_folder(path: &str) -> (&str, &str) {
    path.split_at(path.rfind('/').map_or(0, |at| at + 1))
}

/// The folders that can follow a path typed after `/cd`.
pub struct Folders {
    /// The part of the typed path that stays in front of every name.
    base: String,
    names: Vec<String>,
}

impl Folders {
    pub fn list(argument: &str, cwd: &Path) -> Self {
        let (base, name) = split_folder(unquote(argument).1);
        let base = base.to_string();
        // These are not part of a listing.
        if name == ".." || (name == "~" && base.is_empty()) {
            return Self { base, names: vec![name.to_string()] };
        }

        let entries = resolve(&base, cwd).read_dir().into_iter().flatten().flatten();
        let folders = entries.filter(|entry| match entry.file_type() {
            Ok(kind) if kind.is_symlink() => entry.path().is_dir(),
            Ok(kind) => kind.is_dir(),
            Err(_) => false,
        });
        let mut names: Vec<String> = folders.filter_map(|entry| entry.file_name().into_string().ok()).collect();
        names.retain(|name| !name.contains(char::is_control));
        names.sort_by_cached_key(|name| name.to_lowercase());
        Self { base, names }
    }

    /// Folders matching the typed path, None when it points outside of the listed folder.
    pub fn search(&self, argument: &str) -> Option<Vec<Item>> {
        let (quote, path) = unquote(argument);
        let (base, name) = split_folder(path);
        if base != self.base {
            return None;
        }

        let start = composed(name).to_lowercase();
        let item = |name: &String| {
            let path = format!("{}{name}/", self.base);
            let quote = quote.or_else(|| (path.contains(char::is_whitespace) || path.starts_with(['"', '\''])).then_some('"'));
            let insert = quote.map_or(path.clone(), |quote| format!("{quote}{path}{quote}"));
            let matched = (0..start.graphemes(true).count() as u32).collect();
            Item { label: format!("{name}/"), matched, description: String::new(), insert }
        };
        Some(self.names.iter().filter(|name| composed(name).to_lowercase().starts_with(&start)).map(item).collect())
    }
}

pub enum Source {
    Commands,
    Files,
    Folders(Folders),
    /// What can follow `/provider`.
    Providers,
}

/// The list above the input box. It stays hidden while it has no items.
pub struct Popup {
    pub source: Source,
    /// The part of the draft that an accepted item replaces.
    pub range: Range<usize>,
    items: Vec<Item>,
    selected: usize,
    scroll: usize,
    drawn: Rect,
}

impl Popup {
    pub fn new(source: Source, range: Range<usize>, items: Vec<Item>) -> Self {
        Self { source, range, items, selected: 0, scroll: 0, drawn: Rect::default() }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Shows new results and keeps the selected item when it is still there.
    pub fn replace_items(&mut self, items: Vec<Item>) {
        let label = self.items.get(self.selected).map(|item| &item.label);
        self.selected = items.iter().position(|item| Some(&item.label) == label).unwrap_or(0);
        self.items = items;
        self.drawn = Rect::default();
    }

    pub fn selected(&self) -> Option<&Item> {
        self.items.get(self.selected)
    }

    pub fn select_previous(&mut self) {
        self.selected = self.selected.checked_sub(1).unwrap_or(self.items.len().saturating_sub(1));
    }

    pub fn select_next(&mut self) {
        self.selected = if self.selected + 1 < self.items.len() { self.selected + 1 } else { 0 };
    }

    pub fn hit(&self, at: (u16, u16)) -> Option<(usize, String)> {
        if !self.drawn.contains(at.into()) {
            return None;
        }
        let index = self.scroll + usize::from(at.1 - self.drawn.y);
        Some((index, self.items.get(index)?.insert.clone()))
    }

    pub fn choose(&mut self, index: usize, insert: &str) -> bool {
        if self.drawn.is_empty() || self.items.get(index).is_none_or(|item| item.insert != insert) {
            return false;
        }
        self.selected = index;
        true
    }

    pub fn draw(&mut self, frame: &mut Frame, above: Rect) -> Rect {
        let above = above.intersection(frame.area());
        let height = POPUP_ROWS.min(above.height).min(self.items.len() as u16);
        let area = Rect { y: above.bottom() - height, height, ..above };
        if area.is_empty() {
            return area;
        }

        let rows = usize::from(height);
        self.scroll = self.scroll.min(self.items.len() - rows).clamp((self.selected + 1).saturating_sub(rows), self.selected);
        let text = row::inset(area);
        self.drawn = text;
        let width = usize::from(text.width);
        let described = self.items.iter().any(|item| !item.description.is_empty());
        let longest = self.items.iter().map(|item| row::width(&item.label)).max().unwrap_or(0);
        let column = if described { longest.min(width / 2) } else { width };

        frame.render_widget(Clear, area);
        let buffer = frame.buffer_mut();
        if let Some(tint) = theme().input_bg {
            buffer.set_style(area, Style::new().bg(tint));
        }
        for (y, (index, item)) in (area.y..).zip(self.items.iter().enumerate().skip(self.scroll).take(rows)) {
            let line = item.line(index == self.selected, column);
            buffer.set_line(text.x, y, &row::truncate(&line, width), text.width);
        }
        area
    }
}

impl Item {
    fn line(&self, selected: bool, column: usize) -> Line<'static> {
        let style = if selected { accent() } else { Style::new() };
        let letters = self.label.graphemes(true).zip(0u32..).map(|(letter, at)| {
            let style = if self.matched.contains(&at) { style.add_modifier(Modifier::BOLD) } else { style };
            Span::styled(letter.to_string(), style)
        });
        let label = row::truncate(&Line::from_iter(letters), column);

        let mut spans = vec![Span::styled(if selected { "› " } else { "  " }, style)];
        let padding = column.saturating_sub(row::line_width(&label));
        spans.extend(label.spans);
        if !self.description.is_empty() {
            spans.push(Span::raw(" ".repeat(padding + 2)));
            spans.push(Span::styled(self.description.clone(), dim()));
        }
        Line::from(spans)
    }
}
