use std::cmp::Reverse;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant};

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Clear;
use unicode_segmentation::UnicodeSegmentation;

use crate::text::{composed, resolve, single_line, without_period};
use crate::tools::search::walker;
use crate::tui::row;
use crate::tui::theme::{accent, dim, theme};

const MAX_FILES: usize = 50_000;
const MAX_ITEMS: usize = 100;
const MAX_AGE: Duration = Duration::from_secs(5);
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

/// Runs slow file system work on its own thread.
pub fn background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (sender, receiver) = channel();
    thread::spawn(move || drop(sender.send(work())));
    receiver
}

/// Positions and matched graphemes of the best candidates.
/// Names that start with the query come first.
fn rank<'a>(query: &str, config: Config, candidates: impl Iterator<Item = &'a str>) -> Vec<(usize, Vec<u32>)> {
    let query = &*composed(query);
    let mut matcher = Matcher::new(config);
    let pattern = Pattern::new(query, CaseMatching::Ignore, Normalization::Smart, AtomKind::Fuzzy);
    let mut buffer = Vec::new();
    let mut found = Vec::new();
    for (index, candidate) in candidates.map(composed).enumerate() {
        let Some(score) = pattern.score(Utf32Str::new(&candidate, &mut buffer), &mut matcher) else { continue };
        let name = candidate.trim_end_matches('/').rsplit('/').next().unwrap_or(&candidate);
        let prefix = name.get(..query.len()).is_some_and(|start| start.eq_ignore_ascii_case(query));
        let length = if query.is_empty() { 0 } else { candidate.len() };
        found.push((Reverse(prefix), Reverse(score), length, index, candidate));
    }
    found.sort_unstable();
    found.truncate(MAX_ITEMS);

    let mut matched = |candidate: &str| {
        let mut indices = Vec::new();
        pattern.indices(Utf32Str::new(candidate, &mut buffer), &mut matcher, &mut indices);
        indices
    };
    found.into_iter().map(|(.., index, candidate)| (index, matched(&candidate))).collect()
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

/// Files and folders of the working directory, listed on a background thread.
pub struct FileIndex {
    cwd: PathBuf,
    paths: Vec<String>,
    built: Option<Instant>,
    pending: Option<Receiver<Vec<String>>>,
}

impl FileIndex {
    pub fn new(cwd: PathBuf) -> Self {
        Self { cwd, paths: Vec::new(), built: None, pending: None }
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn scanning(&self) -> bool {
        self.pending.is_some()
    }

    /// Starts a scan when the list is missing or old.
    pub fn refresh(&mut self) {
        if self.pending.is_none() && self.built.is_none_or(|built| built.elapsed() > MAX_AGE) {
            let cwd = self.cwd.clone();
            self.pending = Some(background(move || list_files(&cwd)));
        }
    }

    /// Takes the result of a finished scan, true when there was one.
    pub fn poll(&mut self) -> bool {
        let Some(pending) = &self.pending else { return false };
        match pending.try_recv() {
            Ok(paths) => self.paths = paths,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {}
        }
        self.pending = None;
        self.built = Some(Instant::now());
        true
    }

    /// Finds paths by a part of them. The path of a folder finds what is in it.
    pub fn search(&self, query: &str) -> Vec<Item> {
        let typed = composed(query);
        let is_folder = typed.ends_with('/') && self.paths.iter().any(|path| composed(path) == typed);
        let (folder, query) = if is_folder { (&*typed, "") } else { ("", query) };
        let is_inside = |path: &&str| composed(path).strip_prefix(folder).is_some_and(|rest| !rest.is_empty());
        let paths: Vec<&str> = self.paths.iter().map(String::as_str).filter(is_inside).collect();

        let ranked = rank(query, Config::DEFAULT.match_paths(), paths.iter().copied());
        let item = |(index, matched): (usize, Vec<u32>)| {
            let path = paths[index];
            Item { label: path.into(), matched, description: String::new(), insert: quote(path) }
        };
        ranked.into_iter().map(item).collect()
    }
}

fn list_files(cwd: &Path) -> Vec<String> {
    let entries = walker(cwd).filter_entry(|entry| entry.file_name() != ".git").build().flatten();
    let path = |entry: ignore::DirEntry| {
        let path = entry.path().strip_prefix(cwd).ok()?.to_str()?;
        let folder = entry.file_type().is_some_and(|kind| kind.is_dir());
        let usable = !path.is_empty() && !path.contains(char::is_control);
        usable.then(|| if folder { format!("{path}/") } else { path.to_string() })
    };
    let mut paths: Vec<String> = entries.filter_map(path).take(MAX_FILES).collect();
    paths.sort_by_cached_key(|path| (path.trim_end_matches('/').matches('/').count(), path.to_lowercase()));
    paths
}

/// Puts a path with spaces in quotes.
pub fn quote(path: &str) -> String {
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
}

/// The list above the input box. It stays hidden while it has no items.
pub struct Popup {
    pub source: Source,
    /// The part of the draft that an accepted item replaces.
    pub range: Range<usize>,
    items: Vec<Item>,
    selected: usize,
    scroll: usize,
}

impl Popup {
    pub fn new(source: Source, range: Range<usize>, items: Vec<Item>) -> Self {
        Self { source, range, items, selected: 0, scroll: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Shows new results and keeps the selected item when it is still there.
    pub fn replace_items(&mut self, items: Vec<Item>) {
        let label = self.items.get(self.selected).map(|item| &item.label);
        self.selected = items.iter().position(|item| Some(&item.label) == label).unwrap_or(0);
        self.items = items;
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
