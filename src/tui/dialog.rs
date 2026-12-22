use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear};
use serde_json::Value;

use crate::agent::Approval;
use crate::text::single_line;
use crate::tui::cell::Icon;
use crate::tui::diff::{self, DiffLine};
use crate::tui::highlight::{highlight, language_of};
use crate::tui::row::{Row, truncate, wrap};
use crate::tui::theme::{accent, bold, dim, hints, theme, warning};

const LIST_ROWS: usize = 10;
/// Keys typed for something else must not answer a question that has just appeared.
const SETTLE: Duration = Duration::from_millis(500);

/// Draws a dialog at the bottom of `area` and returns the space above it. Sections are separated by dividers.
pub fn draw_frame(frame: &mut Frame, area: Rect, title: Line<'static>, sections: Vec<Vec<Line<'static>>>, hints: Line<'static>) {
    frame.render_widget(Clear, area);
    let mut block = Block::bordered().border_type(BorderType::Rounded).border_style(dim());
    if let Some(tint) = theme().input_bg {
        block = block.style(Style::new().bg(tint));
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let inner = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner };

    let mut lines = vec![title];
    for section in sections.into_iter().filter(|section| !section.is_empty()) {
        lines.push(divider(inner.width));
        lines.extend(section);
    }
    // The hint line stays visible in a window that is too small for the rest.
    lines.truncate(usize::from(inner.height).saturating_sub(2));
    lines.push(divider(inner.width));
    lines.push(hints);
    for (y, line) in (inner.y..inner.bottom()).zip(lines) {
        frame.buffer_mut().set_line(inner.x, y, &truncate(&line, inner.width.into()), inner.width);
    }
}

fn divider(width: u16) -> Line<'static> {
    Line::styled("─".repeat(width.into()), dim())
}

/// Rows of a dialog besides its sections: borders, title, hint line and one divider for each section and the hints.
pub const fn frame_rows(sections: u16) -> u16 {
    5 + sections
}

pub fn title(text: &str) -> Line<'static> {
    Line::styled(text.to_string(), accent().patch(bold()))
}

#[derive(Debug, Clone, Default)]
pub struct Item {
    pub id: String,
    pub icon: Option<Icon>,
    pub label: String,
    /// Dim text after the label.
    pub detail: String,
}

impl Item {
    pub fn new(id: impl Into<String>, label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self { id: id.into(), icon: None, label: label.into(), detail: detail.into() }
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Marks the current choice of a list.
    pub fn current(self, current: bool) -> Self {
        self.icon(if current { Icon::Running } else { Icon::Waiting })
    }
}

/// Items with a cursor. It stays on its item when the list changes.
#[derive(Default)]
pub struct List {
    items: Vec<Item>,
    /// What the user typed to narrow the list down.
    filter: Option<String>,
    selected: Option<String>,
    scroll: usize,
    /// Shown when there are no items.
    empty: &'static str,
}

impl List {
    pub fn new(items: Vec<Item>, empty: &'static str) -> Self {
        let selected = items.first().map(|item| item.id.clone());
        Self { items, selected, empty, ..Self::default() }
    }

    pub fn filterable(mut self) -> Self {
        self.filter = Some(String::new());
        self
    }

    pub fn select(mut self, id: &str) -> Self {
        if self.items.iter().any(|item| item.id == id) {
            self.selected = Some(id.into());
        }
        self
    }

    /// When the selected item is gone, nothing is selected until the next arrow key.
    pub fn set_items(&mut self, items: Vec<Item>) {
        let was_empty = self.items.is_empty();
        self.items = items;
        if was_empty {
            self.selected = self.items.first().map(|item| item.id.clone());
        }
    }

    fn shown(&self) -> Vec<&Item> {
        let filter = self.filter.as_deref().unwrap_or_default().to_lowercase();
        let matches = |item: &&Item| {
            let text = format!("{} {}", item.label, item.detail).to_lowercase();
            filter.split_whitespace().all(|word| text.contains(word))
        };
        self.items.iter().filter(matches).collect()
    }

    pub fn selected(&self) -> Option<&Item> {
        self.shown().into_iter().find(|item| Some(&item.id) == self.selected.as_ref())
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Handles the keys that move the cursor or change the filter.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        let shown = self.shown();
        let last = shown.len().saturating_sub(1);
        let current = shown.iter().position(|item| Some(&item.id) == self.selected.as_ref());
        let target = match key.code {
            KeyCode::Up => current.map_or(0, |index| if index == 0 { last } else { index - 1 }),
            KeyCode::Down => current.map_or(0, |index| if index == last { 0 } else { index + 1 }),
            KeyCode::PageUp => current.unwrap_or(0).saturating_sub(LIST_ROWS),
            KeyCode::PageDown => (current.unwrap_or(0) + LIST_ROWS).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            code => return self.type_filter(code, key.modifiers),
        };
        self.selected = shown.get(target).map(|item| item.id.clone());
        true
    }

    fn type_filter(&mut self, code: KeyCode, modifiers: KeyModifiers) -> bool {
        let Some(filter) = &mut self.filter else { return false };
        match code {
            KeyCode::Char(c) if (modifiers - KeyModifiers::SHIFT).is_empty() => filter.push(c),
            KeyCode::Backspace => drop(filter.pop()),
            _ => return false,
        }
        if self.selected().is_none() {
            self.selected = self.shown().first().map(|item| item.id.clone());
        }
        true
    }

    pub fn rows(&self) -> u16 {
        self.shown().len().clamp(1, LIST_ROWS) as u16 + u16::from(self.filter.is_some())
    }

    /// The visible part of the list, with the filter above it.
    pub fn lines(&mut self, height: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        if let Some(filter) = &self.filter {
            let typed = if filter.is_empty() { Span::styled("type to filter", dim()) } else { Span::raw(filter.clone()) };
            lines.push(Line::from(vec![Span::styled("/ ", dim()), typed]));
        }
        let height = height.saturating_sub(lines.len()).clamp(1, LIST_ROWS);
        let shown = self.shown();
        if shown.is_empty() {
            let text = if self.items.is_empty() { self.empty } else { "No match." };
            lines.push(Line::styled(text, dim()));
            return lines;
        }
        let selected = shown.iter().position(|item| Some(&item.id) == self.selected.as_ref());
        let lowest = shown.len().saturating_sub(height);
        let scroll = selected.map_or(self.scroll, |index| self.scroll.clamp((index + 1).saturating_sub(height), index)).min(lowest);
        lines.extend(shown.iter().enumerate().skip(scroll).take(height).map(|(index, item)| item_line(item, selected == Some(index))));
        self.scroll = scroll;
        lines
    }
}

/// `›` marks the cursor in every list.
pub fn item_line(item: &Item, selected: bool) -> Line<'static> {
    let mut spans = vec![Span::styled(if selected { "› " } else { "  " }, accent())];
    if let Some(icon) = item.icon {
        spans.extend([icon.span(), Span::raw(" ")]);
    }
    spans.push(Span::styled(single_line(&item.label), if selected { accent() } else { Style::new() }));
    if !item.detail.is_empty() {
        spans.push(Span::styled(format!(" · {}", single_line(&item.detail)), dim()));
    }
    Line::from(spans)
}

/// Scrollable text.
#[derive(Default)]
pub struct Pager {
    pub lines: Vec<Line<'static>>,
    scroll: usize,
    height: usize,
    total: usize,
}

impl Pager {
    pub fn new(lines: Vec<Line<'static>>) -> Self {
        Self { lines, ..Self::default() }
    }

    pub fn key(&mut self, code: KeyCode) -> bool {
        let page = self.height.saturating_sub(1).max(1);
        self.scroll = match code {
            KeyCode::Up => self.scroll.saturating_sub(1),
            KeyCode::Down => self.scroll + 1,
            KeyCode::PageUp => self.scroll.saturating_sub(page),
            KeyCode::PageDown => self.scroll + page,
            KeyCode::Home => 0,
            KeyCode::End => usize::MAX,
            _ => return false,
        };
        true
    }

    fn wrapped(&self, width: usize) -> Vec<Row> {
        self.lines.iter().flat_map(|line| wrap(line, width.max(1), &[], &[Span::raw("  ")])).collect()
    }

    pub fn rows(&self, width: usize) -> usize {
        self.wrapped(width).len()
    }

    pub fn is_scrollable(&self) -> bool {
        self.total > self.height
    }

    pub fn view(&mut self, width: usize, height: usize) -> Vec<Line<'static>> {
        let rows = self.wrapped(width);
        self.height = height;
        self.total = rows.len();
        self.scroll = self.scroll.min(rows.len().saturating_sub(height));
        rows.into_iter().skip(self.scroll).take(height).map(|row| row.line).collect()
    }
}

/// Makes characters visible that could hide what a call really does.
fn reveal(text: &str) -> String {
    let hidden = |c: char| {
        c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}' | '\u{ad}')
    };
    let show = |c: char| match c {
        '\n' => "\n".into(),
        '\t' => "    ".into(),
        c if hidden(c) => c.escape_unicode().to_string(),
        c => c.to_string(),
    };
    text.chars().map(show).collect()
}

/// A question whether a tool call may run.
pub struct Question {
    pub approval: Approval,
    pager: Pager,
    allow: bool,
    /// When it was first on screen.
    shown: Option<Instant>,
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    Allow,
    Reject,
}

impl Question {
    pub fn new(approval: Approval) -> Self {
        Self { approval, pager: Pager::default(), allow: true, shown: None }
    }

    pub fn key(&mut self, key: KeyEvent) -> Option<Answer> {
        if self.shown.is_none_or(|shown| shown.elapsed() < SETTLE) {
            return None;
        }
        match key.code {
            KeyCode::Up | KeyCode::Down => self.allow = !self.allow,
            KeyCode::Enter => return Some(if self.allow { Answer::Allow } else { Answer::Reject }),
            KeyCode::Esc => return Some(Answer::Reject),
            code => drop(self.pager.key(code)),
        }
        None
    }

    /// Everything the call contains, with the part that says where it acts first.
    fn describe(&self, width: usize) -> Vec<Line<'static>> {
        let Approval { arguments, preview, reason, .. } = &self.approval;
        let mut lines = Vec::new();
        if let Some(reason) = reason {
            lines.push(Line::styled(single_line(reason), warning()));
        }
        let mut fields: Vec<(&String, &Value)> = arguments.iter().collect();
        fields.sort_by_key(|(name, _)| !matches!(name.as_str(), "command" | "path" | "url" | "action" | "title"));
        let path = arguments.get("path").and_then(Value::as_str).unwrap_or_default();
        for (name, value) in fields {
            // The preview shows the same text with line numbers.
            if !preview.is_empty() && name != "path" {
                continue;
            }
            let text = value.as_str().map_or_else(|| serde_json::to_string_pretty(value).unwrap_or_default(), String::from);
            let text = reveal(&text);
            let label = Span::styled(format!("{name} "), dim());
            let language = match name.as_str() {
                "command" => "bash",
                "content" => language_of(path),
                _ => "",
            };
            let mut code = highlight(&text, language).unwrap_or_else(|| text.lines().map(|line| Line::raw(line.to_string())).collect());
            if code.len() == 1 {
                code[0].spans.insert(0, label);
                lines.extend(code);
            } else {
                lines.push(label.into());
                lines.extend(code);
            }
        }
        let preview: Vec<DiffLine> = preview.iter().map(|line| DiffLine { text: reveal(&line.text), ..line.clone() }).collect();
        lines.extend(diff::render(&preview, path, width).into_iter().map(|row| row.line));
        lines
    }

    pub fn height(&mut self, width: u16, max: u16) -> u16 {
        let inner = usize::from(width.saturating_sub(4));
        self.pager.lines = self.describe(inner);
        (self.pager.rows(inner) as u16).saturating_add(frame_rows(2) + 2).min(max)
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.shown.get_or_insert_with(Instant::now);
        let inner = usize::from(area.width.saturating_sub(4));
        let height = usize::from(area.height.saturating_sub(frame_rows(2) + 2));
        let body = self.pager.view(inner, height);

        let tool = &self.approval.tool;
        let heading = match &self.approval.subagent {
            Some(subagent) => format!("Allow {tool} for the subagent \"{}\"?", single_line(subagent)),
            None => format!("Allow {tool}?"),
        };
        let choice = |label: &str, selected: bool| item_line(&Item::new("", label, ""), selected);
        let choices = vec![choice("Allow", self.allow), choice("Reject", !self.allow)];
        let mut keys = vec![("↑/↓", "select"), ("enter", "confirm")];
        if self.pager.is_scrollable() {
            keys.push(("pgup/pgdn", "scroll"));
        }
        keys.push(("esc", "reject"));
        draw_frame(frame, area, title(&heading), vec![body, choices], hints(keys));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(list: &mut List, code: KeyCode) {
        list.key(KeyEvent::from(code));
    }

    #[test]
    fn the_cursor_never_moves_to_another_item_by_itself() {
        let items = |ids: &[&str]| ids.iter().map(|id| Item::new(*id, *id, "")).collect::<Vec<_>>();
        let mut list = List::new(items(&["a", "b", "c"]), "");
        press(&mut list, KeyCode::Down);
        list.set_items(items(&["b", "c"]));
        assert_eq!(list.selected().unwrap().id, "b");
        list.set_items(items(&["c"]));
        assert!(list.selected().is_none());
        press(&mut list, KeyCode::Down);
        assert_eq!(list.selected().unwrap().id, "c");
    }

    #[test]
    fn hidden_characters_are_shown() {
        assert_eq!(reveal("rm\u{202e} \u{1b}[8m-rf\n/"), "rm\\u{202e} \\u{1b}[8m-rf\n/");
    }
}
