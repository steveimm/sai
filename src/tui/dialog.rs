use std::sync::LazyLock;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Margin, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear};
use regex::{Captures, Regex};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

use crate::agent::{Answer, Approval, Caller};
use crate::diff::DiffLine;
use crate::text::{display_path, single_line, without_period};
use crate::tui::cell::Icon;
use crate::tui::click::Hints;
use crate::tui::diff;
use crate::tui::highlight::{highlight, language_of};
use crate::tui::row::{self, truncate, width, wrap};
use crate::tui::scrollbar::ScrollBar;
use crate::tui::theme::{accent, bold, dim, error, hints, theme, warning};

const LIST_ROWS: usize = 10;
/// Columns of one part of `Item::branches`.
const BRANCH_WIDTH: usize = 3;
/// Columns that `Item::more` needs at least. With fewer it would only look like a cut detail.
const MIN_MORE: usize = 10;
/// Keys typed for something else must not answer a question.
pub const SETTLE: Duration = Duration::from_millis(500);
/// The time left of a question stands out from here on.
const HURRY: u64 = 10;
/// Rows of a dialog above its first section: the border, the title and a divider.
pub const TOP_ROWS: u16 = 3;
/// Columns of a dialog on each side of its text: the border and a space.
pub const SIDE_COLUMNS: u16 = 2;
/// Rows of a question besides the call: the frame, a divider and the two choices.
const QUESTION_ROWS: u16 = frame_rows(2) + 2;
/// Rows that a dialog gets even in a low window: the frame, the filter and one item.
pub const LEAST_ROWS: u16 = frame_rows(1) + 2;
/// Rows of a long call that are always visible, with one for the text that says how much follows.
const CALL_ROWS: usize = 4;
/// Columns of the widest character that a question shows as it is. The longest ones in real words, as in Sanskrit, have 5.
const MAX_COLUMNS: usize = 8;

/// Draws a dialog that fills `area`. Sections are separated by dividers. Returns where the first one is.
pub fn draw_frame(frame: &mut Frame, area: Rect, title: Line<'static>, sections: Vec<Vec<Line<'static>>>, hints: Line<'static>) -> Rect {
    frame.render_widget(Clear, area);
    let mut block = Block::bordered().border_type(BorderType::Rounded).border_style(dim());
    if let Some(tint) = theme().input_bg {
        block = block.style(Style::new().bg(tint));
    }
    frame.render_widget(block, area);
    let inner = area.inner(Margin::new(SIDE_COLUMNS, 1));

    // The hint line stays visible in a window that is too small for the rest.
    let room = usize::from(inner.height).saturating_sub(2);
    let mut lines = vec![title];
    let mut first = None;
    for section in sections.into_iter().filter(|section| !section.is_empty()) {
        // The last row is for the section and not for its divider.
        if lines.len() + 1 < room {
            lines.push(divider(inner.width));
        }
        let start = lines.len();
        lines.extend(section);
        first.get_or_insert(start..lines.len().min(room));
    }
    lines.resize_with(room, Line::default);
    lines.push(divider(inner.width));
    lines.push(hints);
    for (y, line) in (inner.y..inner.bottom()).zip(lines) {
        // The tint of a changed line goes to the edge.
        frame.buffer_mut().set_style(Rect { y, height: 1, ..inner }, line.style);
        frame.buffer_mut().set_line(inner.x, y, &truncate(&line, inner.width.into()), inner.width);
    }
    let first = first.unwrap_or_default();
    Rect { y: inner.y + first.start as u16, height: first.len() as u16, ..inner }
}

/// Where the keys were drawn. A window with just one inner row shows only the divider.
pub fn hint_area(area: Rect) -> Rect {
    let inner = area.inner(Margin::new(SIDE_COLUMNS, 1));
    if inner.height < 2 { Rect::default() } else { Rect { y: inner.bottom() - 1, height: 1, ..inner } }
}

fn divider(width: u16) -> Line<'static> {
    Line::styled("─".repeat(width.into()), dim())
}

/// Rows of a dialog besides its sections: borders, title, hint line and one divider for each section and the hints.
pub const fn frame_rows(sections: u16) -> u16 {
    5 + sections
}

/// Columns of the text in a dialog.
pub fn inner_width(width: u16) -> usize {
    width.saturating_sub(2 * SIDE_COLUMNS).into()
}

pub fn title(text: &str) -> Line<'static> {
    Line::styled(single_line(text), accent().patch(bold()))
}

#[derive(Debug, Clone, Default)]
pub struct Item {
    pub id: String,
    /// Shown above the first visible item of each section.
    pub section: &'static str,
    /// Dim lines in front of the icon that join the items to a tree, one part for each level.
    pub branches: Vec<&'static str>,
    pub icon: Option<Icon>,
    pub label: String,
    /// Dim text after the label.
    pub detail: String,
    /// What is wrong, after the detail. It is an error when the icon says that the item has failed, and otherwise a warning.
    pub problem: String,
    /// Dim text at the end, which gets only the room that is left.
    pub more: String,
    /// Makes the label bold, as for the agent on screen.
    pub is_shown: bool,
    /// Whether it is on, for an item that space turns on or off.
    pub is_on: Option<bool>,
}

impl Item {
    pub fn new(id: impl Into<String>, label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into(), detail: detail.into(), ..Self::default() }
    }

    pub fn more(mut self, more: impl Into<String>) -> Self {
        self.more = more.into();
        self
    }

    pub fn problem(mut self, problem: impl Into<String>) -> Self {
        self.problem = problem.into();
        self
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn on(mut self, is_on: Option<bool>) -> Self {
        self.is_on = is_on;
        self
    }

    /// Marks the current choice of a list.
    pub fn current(self, current: bool) -> Self {
        self.icon(if current { Icon::Running } else { Icon::Waiting })
    }

    /// Whether the icon of a task or subagent says that it runs or waits.
    pub fn is_active(&self) -> bool {
        matches!(self.icon, Some(Icon::Running | Icon::Waiting))
    }
}

/// The lowercase text that each item is matched against.
fn search_of(items: &[Item]) -> Vec<String> {
    items.iter().map(|item| format!("{} {} {} {}", item.label, item.detail, item.problem, item.more).to_lowercase()).collect()
}

/// Items with a cursor. It stays on its item when the list changes.
#[derive(Default)]
pub struct List {
    items: Vec<Item>,
    /// The text that the filter matches, parallel to the items.
    search: Vec<String>,
    /// Where the items that match the filter are, kept until the items or the filter change.
    matching: Vec<usize>,
    /// What the user typed to narrow the list down.
    filter: Option<String>,
    selected: Option<String>,
    /// Whether the cursor starts at the last item, as in a list in the order of the conversation.
    from_end: bool,
    /// Whether the user has moved the cursor to another item.
    is_moved: bool,
    /// Whether the first item is a switch for all others, which the title does not count.
    has_switch: bool,
    scroll: usize,
    /// The most rows of items on screen.
    height: usize,
    /// The rows of items that were on screen last.
    visible: usize,
    /// The items that were on screen last, with no ID for a heading.
    drawn: Vec<Option<String>>,
    area: Rect,
    /// Where the filter was drawn. Empty without one.
    pub filter_area: Rect,
    /// Shown when there are no items.
    pub empty: &'static str,
}

impl List {
    pub fn new(items: Vec<Item>, empty: &'static str) -> Self {
        let selected = items.first().map(|item| item.id.clone());
        let mut list = Self { search: search_of(&items), items, selected, empty, height: LIST_ROWS, visible: LIST_ROWS, ..Self::default() };
        list.reshown();
        list
    }

    pub fn filterable(mut self) -> Self {
        self.filter = Some(String::new());
        self
    }

    pub fn with_switch(mut self) -> Self {
        self.has_switch = true;
        self
    }

    pub fn at_end(mut self) -> Self {
        self.from_end = true;
        self.restart();
        self
    }

    pub fn rows_at_most(mut self, rows: usize) -> Self {
        self.height = rows;
        self
    }

    /// Puts the cursor where the list starts.
    fn restart(&mut self) {
        let shown = self.shown();
        let item = if self.from_end { shown.last() } else { shown.first() };
        self.selected = item.map(|item| item.id.clone());
    }

    pub fn select(mut self, id: &str) -> Self {
        self.follow(id);
        self
    }

    /// Puts the cursor on an item that may arrive while the list is open, unless the user has moved it.
    pub fn follow(&mut self, id: &str) {
        if !self.is_moved && self.shown().iter().any(|item| item.id == id) {
            self.selected = Some(id.into());
        }
    }

    /// When the selected item is gone, nothing is selected until the next arrow key.
    pub fn set_items(&mut self, items: Vec<Item>) {
        let had_none = self.matching.is_empty();
        self.search = search_of(&items);
        self.items = items;
        self.reshown();
        if had_none {
            self.restart();
        }
    }

    /// Replaces the items after the selected one was deleted. The one after it is selected then, or the last one.
    pub fn set_items_after_deletion(&mut self, items: Vec<Item>) {
        let place = self.position(&self.shown());
        self.set_items(items);
        let shown = self.shown();
        self.selected = place.and_then(|place| shown.get(place).or(shown.last())).map(|item| item.id.clone());
    }

    fn shown(&self) -> Vec<&Item> {
        self.matching.iter().map(|at| &self.items[*at]).collect()
    }

    /// Finds the items that match the filter again, in the order of the list.
    fn reshown(&mut self) {
        let words: Vec<String> = self.filter().to_lowercase().split_whitespace().map(String::from).collect();
        let search = &self.search;
        self.matching =
            self.items.iter().enumerate().filter(|(at, _)| words.iter().all(|word| search[*at].contains(word))).map(|(at, _)| at).collect();
    }

    pub fn selected(&self) -> Option<&Item> {
        let shown = self.shown();
        self.position(&shown).map(|index| shown[index])
    }

    /// Where the selected item is among those that are shown.
    fn position(&self, shown: &[&Item]) -> Option<usize> {
        shown.iter().position(|item| Some(&item.id) == self.selected.as_ref())
    }

    /// How many items match the filter.
    pub fn count(&self) -> usize {
        self.matching.len()
    }

    /// Handles the keys that move the cursor or change the filter.
    pub fn key(&mut self, key: KeyEvent) {
        let shown = self.shown();
        let last = shown.len().saturating_sub(1);
        let current = self.position(&shown);
        let target = match key.code {
            KeyCode::Up => current.map_or(0, |index| if index == 0 { last } else { index - 1 }),
            KeyCode::Down => current.map_or(0, |index| if index == last { 0 } else { index + 1 }),
            KeyCode::PageUp => return self.step(-(self.visible as isize)),
            KeyCode::PageDown => return self.step(self.visible as isize),
            KeyCode::Home => 0,
            KeyCode::End => last,
            KeyCode::Char(c) if (key.modifiers - KeyModifiers::SHIFT).is_empty() => return self.type_filter(c.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace => {
                return self.edit_filter(|filter| {
                    filter.pop();
                });
            }
            _ => return,
        };
        self.move_to(shown.get(target).map(|item| item.id.clone()));
    }

    /// A switch acts on its icon. The rest of the row opens the item as before.
    pub fn item_at(&self, at: (u16, u16)) -> Option<(&Item, bool)> {
        if !self.area.contains(at.into()) {
            return None;
        }
        let id = self.drawn.get(usize::from(at.1 - self.area.y))?.as_ref()?;
        let item = self.shown().into_iter().find(|item| item.id == *id)?;
        let switch = item.is_on.is_some() && at.0 == self.area.x + 2 && self.area.width > 3;
        Some((item, switch))
    }

    /// Puts the cursor on the item under the pointer. Returns whether there is one.
    pub fn press(&mut self, at: (u16, u16)) -> bool {
        let Some((item, _)) = self.item_at(at) else { return false };
        self.move_to(Some(item.id.clone()));
        true
    }

    /// Moves the cursor without going around the ends.
    pub fn step(&mut self, rows: isize) {
        let shown = self.shown();
        let current = self.position(&shown).unwrap_or(0);
        let target = current.saturating_add_signed(rows).min(shown.len().saturating_sub(1));
        self.move_to(shown.get(target).map(|item| item.id.clone()));
    }

    fn move_to(&mut self, id: Option<String>) {
        self.is_moved |= id != self.selected;
        self.selected = id;
    }

    pub fn filter(&self) -> &str {
        self.filter.as_deref().unwrap_or_default()
    }

    /// Adds to the filter, when the list has one.
    pub fn type_filter(&mut self, text: &str) {
        self.edit_filter(|filter| filter.push_str(text));
    }

    fn edit_filter(&mut self, edit: impl FnOnce(&mut String)) {
        let Some(filter) = &mut self.filter else { return };
        edit(filter);
        self.reshown();
        if self.selected().is_none() {
            self.restart();
        }
    }

    pub fn has_active(&self) -> bool {
        self.items.iter().any(Item::is_active)
    }

    /// The title of the dialog, with the number of items when they do not all fit.
    fn title(&self, text: &str) -> Line<'static> {
        let mut line = title(text);
        let count = self.count();
        if count > self.visible {
            line.push_span(Span::styled(format!(" · {}", count - usize::from(self.has_switch)), dim()));
        }
        line
    }

    pub fn rows(&self) -> u16 {
        let shown = self.shown();
        (shown.len() + Self::headings(&shown)).clamp(1, self.height) as u16 + u16::from(self.filter.is_some())
    }

    fn headings(shown: &[&Item]) -> usize {
        shown.chunk_by(|a, b| a.section == b.section).filter(|group| !group[0].section.is_empty()).count()
    }

    /// Draws the dialog of the list.
    pub fn draw(&mut self, frame: &mut Frame, area: Rect, name: &str, hints: Line<'static>) {
        let height = area.height.saturating_sub(frame_rows(1)).into();
        let lines = self.lines(inner_width(area.width), height);
        let above = (lines.len() - self.drawn.len()) as u16;
        let body = draw_frame(frame, area, self.title(name), vec![lines], hints);
        self.area = Rect { y: body.y + above, height: body.height.saturating_sub(above), ..body };
        self.filter_area = if self.shows_filter(height) { Rect { height: 1, ..body } } else { Rect::default() };
    }

    /// A single row is for the item.
    fn shows_filter(&self, height: usize) -> bool {
        self.filter.is_some() && height > 1
    }

    /// The visible part of the list, with the filter above it.
    fn lines(&mut self, width: usize, height: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        if self.shows_filter(height) {
            let filter = self.filter();
            let typed = if filter.is_empty() { Span::styled("type to filter", dim()) } else { Span::raw(filter.to_string()) };
            lines.push(Line::from(vec![Span::styled("/ ", dim()), typed]));
        }
        let height = height.saturating_sub(lines.len()).clamp(1, self.height);
        self.visible = height;
        self.drawn.clear();
        let shown = self.shown();
        if shown.is_empty() {
            let text = if self.items.is_empty() { self.empty } else { "No match" };
            lines.push(Line::styled(text, dim()));
            return lines;
        }
        let selected = self.position(&shown);
        let has_icons = shown.iter().any(|item| item.icon.is_some());
        let mut start = selected.unwrap_or(self.scroll).min(shown.len() - 1);
        let mut end = start + 1;
        let mut used = 1 + usize::from(!shown[start].section.is_empty());
        // Fill around the selected item. When a heading would not fit above, another item can still fit below.
        let cost = |next: usize, adjacent: usize| {
            let section = shown[next].section;
            1 + usize::from(!section.is_empty() && section != shown[adjacent].section)
        };
        while used < height {
            let fits = |rows: &usize| used + rows <= height;
            let above = (start > 0).then(|| cost(start - 1, start)).filter(fits);
            let below = (end < shown.len()).then(|| cost(end, end - 1)).filter(fits);
            match (above, below) {
                (Some(rows), _) if start > self.scroll || below.is_none() => {
                    used += rows;
                    start -= 1;
                }
                (_, Some(rows)) => {
                    used += rows;
                    end += 1;
                }
                _ => break,
            }
        }
        // The lines of a tree take a third of the width at most in front of the selected item, whose text has to stay readable.
        // A filter leaves out rows that the lines would join.
        let depth = selected.map_or(0, |index| shown[index].branches.len());
        let hidden = if self.filter().is_empty() { depth.saturating_sub(width / 3 / BRANCH_WIDTH) } else { usize::MAX };
        let mut drawn = Vec::new();
        for (index, item) in shown.iter().enumerate().take(end).skip(start) {
            if height > 1 && !item.section.is_empty() && (index == start || item.section != shown[index - 1].section) {
                lines.push(Line::styled(item.section, bold().patch(dim())));
                drawn.push(None);
            }
            let item = Item { branches: item.branches.iter().skip(hidden).copied().collect(), ..Item::clone(item) };
            lines.push(item_line(&item, selected == Some(index), has_icons, width));
            drawn.push(Some(item.id));
        }
        // A page can cross a section boundary even when the current one does not. Leave room for its heading.
        self.visible = height.saturating_sub(Self::headings(&shown)).max(1);
        self.drawn = drawn;
        self.scroll = start;
        lines
    }
}

/// `›` marks the cursor in every list. A long label is cut first, because the detail tells similar items apart.
/// With `has_icons`, an item without an icon keeps the room for it, so that all labels line up.
pub fn item_line(item: &Item, selected: bool, has_icons: bool, width: usize) -> Line<'static> {
    let mut spans = vec![Span::styled(if selected { "› " } else { "  " }, accent()), Span::styled(item.branches.concat(), dim())];
    if has_icons {
        spans.extend([item.icon.map_or(Span::raw(" "), Icon::span), Span::raw(" ")]);
    }
    let part = |text: &str| if text.is_empty() { String::new() } else { format!(" · {}", single_line(text)) };
    let mut after = vec![Span::styled(part(&item.detail), dim())];
    if !item.problem.is_empty() {
        let problem = without_period(&single_line(&item.problem)).to_string();
        after.push(Span::styled(" · ", dim()));
        // The icon of an error is in front of the item.
        match item.icon {
            Some(Icon::Failed) => after.push(Span::styled(problem, error())),
            _ => after.extend(Icon::Stopped.with(&problem)),
        }
    }
    let after = Line::from(after);
    let taken = spans.iter().map(Span::width).sum::<usize>() + row::line_width(&after);
    let style = if item.is_shown { bold() } else { Style::new() };
    let label = Line::styled(single_line(&item.label), if selected { style.patch(accent()) } else { style });

    spans.extend(truncate(&label, width.saturating_sub(taken).max(width / 3)));
    spans.extend(after.spans);
    let mut line = truncate(&Line::from(spans), width);

    let room = width.saturating_sub(row::line_width(&line));
    if room >= MIN_MORE {
        line.spans.extend(truncate(&Line::styled(part(&item.more), dim()), room));
    }
    line
}

/// Scrollable text.
#[derive(Default)]
pub struct Pager {
    lines: Vec<Line<'static>>,
    /// The lines wrapped to a width, which is 0 before that.
    rows: Vec<Line<'static>>,
    width: usize,
    scroll: usize,
    height: usize,
    bar: ScrollBar,
}

impl Pager {
    pub fn new(lines: Vec<Line<'static>>) -> Self {
        Self { lines, ..Self::default() }
    }

    pub fn set_lines(&mut self, lines: Vec<Line<'static>>) {
        self.lines = lines;
        self.width = 0;
    }

    pub fn key(&mut self, code: KeyCode) -> bool {
        let page = self.height.saturating_sub(1).max(1) as isize;
        match code {
            KeyCode::Up => self.scroll(-1),
            KeyCode::Down => self.scroll(1),
            KeyCode::PageUp => self.scroll(-page),
            KeyCode::PageDown => self.scroll(page),
            KeyCode::Home => self.scroll = 0,
            KeyCode::End => self.scroll = usize::MAX,
            _ => return false,
        }
        true
    }

    pub fn scroll(&mut self, rows: isize) {
        self.scroll = self.scroll.saturating_add_signed(rows);
    }

    /// The number of rows at a width.
    pub fn rows(&mut self, width: usize) -> usize {
        let width = width.max(1);
        if width != self.width {
            let rows = |line: &Line<'static>| {
                let style = line.style;
                wrap(line, width, &[], &[Span::raw("  ")]).into_iter().map(move |row| row.line.style(style))
            };
            self.rows = self.lines.iter().flat_map(rows).collect();
            self.width = width;
        }
        self.rows.len()
    }

    pub fn is_scrollable(&self) -> bool {
        self.rows.len() > self.height
    }

    /// The visible part. Its last row says how much follows.
    pub fn view(&mut self, width: usize, height: usize) -> Vec<Line<'static>> {
        let total = self.rows(width);
        self.height = height;
        self.scroll = self.scroll.min(total.saturating_sub(height));
        let mut shown: Vec<_> = self.rows.iter().skip(self.scroll).take(height).cloned().collect();
        let hidden = total - self.scroll - shown.len();
        if hidden > 0 && height > 1 {
            shown[height - 1] = Line::styled(format!("… {} more rows", hidden + 1), dim());
        }
        shown
    }

    /// Draws the scroll bar over the right edge of the dialog that shows the text as its first section.
    pub fn draw_bar(&mut self, frame: &mut Frame, dialog: Rect) {
        let height = u16::try_from(self.height).unwrap_or(u16::MAX);
        let column = Rect { x: dialog.right().saturating_sub(1), y: dialog.y + TOP_ROWS, width: 1, height };
        self.bar.draw(frame.buffer_mut(), column.intersection(dialog), self.scroll, self.rows.len());
    }

    // Each of these returns whether the pointer holds the scroll bar.

    pub fn press(&mut self, x: u16, y: u16) -> bool {
        self.bar.press(x, y) && self.drag(y)
    }

    pub fn drag(&mut self, y: u16) -> bool {
        self.scroll = self.bar.drag(y).unwrap_or(self.scroll);
        self.bar.is_held()
    }

    pub fn release(&mut self) -> bool {
        self.bar.release()
    }
}

/// Makes characters visible that could hide what a call really does.
fn reveal(text: &str) -> String {
    static HIDDEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\p{Cc}\p{Default_Ignorable_Code_Point}\p{Zl}\p{Zp}\x{fff9}-\x{fffb}&&[^\n]]").unwrap());
    let show = |found: &Captures| match &found[0] {
        "\t" => "    ".into(),
        hidden => hidden.escape_unicode().to_string(),
    };
    // The screen leaves out what takes no column, such as a Korean vowel without a consonant, and what is wider than a row.
    let is_drawn = |part: &str| part == "\n" || (1..=MAX_COLUMNS).contains(&width(part));
    // A quote stays as it is, because a backslash in front of it would change what the command seems to do.
    let escape = |c: char| if c.is_ascii() { c.to_string() } else { c.escape_unicode().to_string() };
    let revealed = HIDDEN.replace_all(text, show);
    revealed.graphemes(true).map(|part| if is_drawn(part) { part.into() } else { part.chars().map(escape).collect::<String>() }).collect()
}

/// A name or path in one line. In quotes when it has white space, so that none of it goes unseen.
fn reveal_name(text: &str) -> String {
    if text.contains(char::is_whitespace) { reveal(&format!("{text:?}")) } else { reveal(text) }
}

/// A question whether a tool call may run.
pub struct Question {
    pub approval: Approval,
    choices: [Rect; 2],
    hints: Hints,
    pub pager: Pager,
    /// The width that the pager was filled for.
    width: Option<usize>,
    /// What enter confirms. Typing clears it, so that enter cannot answer by accident.
    allow: Option<bool>,
    has_typed: bool,
    /// Whether enough of the call is on screen to allow it.
    fits: bool,
    /// When it was first on screen, or when the user last typed.
    pub quiet_since: Option<Instant>,
    /// Since when it is on screen without any input. Each input clears it, and the next frame starts it again.
    pub waiting_since: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum QuestionHit {
    Choice(bool),
    Hint(KeyEvent),
}

/// What a key did to a question.
#[derive(Debug, PartialEq)]
pub enum Reply {
    Answer(Answer),
    Handled,
    Ignored,
}

impl Question {
    pub fn new(approval: Approval) -> Self {
        let (pager, allow) = (Pager::default(), Some(true));
        Self {
            approval,
            choices: [Rect::default(); 2],
            hints: Hints::default(),
            pager,
            width: None,
            allow,
            has_typed: false,
            fits: false,
            quiet_since: None,
            waiting_since: None,
        }
    }

    /// Describes the call again, for other colors.
    pub fn recolor(&mut self) {
        self.width = None;
    }

    /// Makes the user choose before enter answers.
    pub fn deselect(&mut self) {
        self.allow = None;
    }

    /// How long it still waits for the user, when it has a limit.
    pub fn time_left(&self) -> Option<Duration> {
        let waited = self.waiting_since.map_or(Duration::ZERO, |since| since.elapsed());
        self.approval.limit.map(|limit| limit.saturating_sub(waited))
    }

    /// When the call is rejected by itself. It always takes the same room, so nothing after it moves.
    fn countdown(&self) -> Option<[Span<'static>; 2]> {
        let seconds = self.time_left()?.as_millis().div_ceil(1000) as u64;
        let style = if seconds <= HURRY { warning() } else { dim() };
        Some([Span::styled(" · ", dim()), Span::styled(format!("{:<6}", format!("in {seconds}s")), style)])
    }

    /// Whether it is about a call of the side chat.
    pub fn is_of_side(&self) -> bool {
        self.approval.caller == Caller::Side
    }

    /// Whether the user has seen the question and is not typing.
    pub fn is_ready(&self) -> bool {
        self.quiet_since.is_some_and(|since| since.elapsed() >= SETTLE)
    }

    pub fn typed(&mut self) {
        self.settle();
        self.deselect();
        self.has_typed = true;
    }

    /// Keys that come right now were pressed for something else.
    pub fn settle(&mut self) {
        self.quiet_since = Some(Instant::now());
    }

    /// Keys that are not for the question belong to the draft.
    pub fn key(&mut self, key: KeyEvent) -> Reply {
        if !key.modifiers.is_empty() {
            return Reply::Ignored;
        }
        match key.code {
            KeyCode::Up | KeyCode::Down | KeyCode::Enter | KeyCode::Esc if !self.is_ready() => {}
            KeyCode::Esc => return Reply::Answer(Answer::Reject),
            // Without a choice, the first one is to reject, because the key can be meant for another question.
            KeyCode::Up | KeyCode::Down => self.allow = Some(self.allow == Some(false)),
            KeyCode::Enter => match self.allow.filter(|_| self.fits) {
                Some(true) => return Reply::Answer(Answer::Allow),
                Some(false) => return Reply::Answer(Answer::Reject),
                None => {}
            },
            code if self.pager.is_scrollable() && self.pager.key(code) => {}
            _ => return Reply::Ignored,
        }
        Reply::Handled
    }

    /// Returns whether there was something to scroll.
    pub fn scroll(&mut self, rows: isize) -> bool {
        self.pager.scroll(rows);
        self.pager.is_scrollable()
    }

    /// Everything the call contains, with the part that says where it acts first.
    fn describe(&self, width: usize) -> Vec<Line<'static>> {
        let Approval { folder, arguments, real_path, preview, reason, .. } = &self.approval;
        let place = |label: &'static str, path| Line::from(vec![Span::styled(label, dim()), Span::raw(reveal_name(&display_path(path)))]);
        let mut lines = Vec::from_iter(folder.as_ref().map(|folder| place("in ", folder)));
        let mut reason = reason.as_ref().map(|reason| Line::from_iter(Icon::Stopped.with(&single_line(&reveal(reason)))));
        let mut fields: Vec<(&String, &Value)> = arguments.iter().collect();
        fields.sort_by_key(|(name, _)| match name.as_str() {
            // It and where a link leads have to be visible in a low window too, so a long reason comes after them.
            "cwd" => 0,
            "command" | "path" | "url" | "action" | "title" => 1,
            _ => 2,
        });
        let path = arguments.get("path").and_then(Value::as_str).unwrap_or_default();
        for (name, value) in fields {
            if name != "cwd" {
                lines.extend(reason.take());
            }
            // The preview shows the same text with line numbers.
            if !preview.is_empty() && name != "path" {
                continue;
            }
            let text = value.as_str().map_or_else(|| serde_json::to_string_pretty(value).unwrap_or_default(), String::from);
            let text = reveal(&text);
            let label = Span::styled(reveal_name(name) + " ", dim());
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
            if matches!(name.as_str(), "path" | "cwd")
                && let Some(real) = real_path
            {
                lines.push(place("leads to ", real));
            }
        }
        lines.extend(reason);
        let preview: Vec<DiffLine> = preview.iter().map(|line| DiffLine { text: reveal(&line.text), ..line.clone() }).collect();
        lines.extend(diff::render(&preview, path, width).into_iter().map(|row| row.line));
        if arguments.is_empty() {
            lines.push(Line::styled("No arguments", dim()));
        }
        lines
    }

    pub fn height(&mut self, width: u16, max: u16) -> u16 {
        let inner = inner_width(width);
        if self.width != Some(inner) {
            self.width = Some(inner);
            self.pager.set_lines(self.describe(inner));
        }
        let rows = self.pager.rows(inner);
        let least = QUESTION_ROWS + rows.min(CALL_ROWS) as u16;
        u16::try_from(rows).unwrap_or(u16::MAX).saturating_add(QUESTION_ROWS).min(max).max(least)
    }

    pub fn hit(&self, at: (u16, u16)) -> Option<QuestionHit> {
        if !self.is_ready() || self.approval.reply.is_closed() {
            return None;
        }
        if let Some(index) = self.choices.iter().position(|area| area.contains(at.into())) {
            return Some(QuestionHit::Choice(index == 0));
        }
        self.hints.at(at).map(QuestionHit::Hint)
    }

    /// A click on a choice selects and confirms it, even if typing cleared the selection.
    pub fn click(&mut self, hit: QuestionHit) -> Reply {
        let key = match hit {
            QuestionHit::Choice(allow) if self.is_ready() && self.fits => {
                self.allow = Some(allow);
                KeyCode::Enter.into()
            }
            QuestionHit::Choice(_) => return Reply::Handled,
            QuestionHit::Hint(key) => key,
        };
        self.key(key)
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        self.hints.clear();
        self.choices = [Rect::default(); 2];
        let buttons = hint_area(area);
        self.quiet_since.get_or_insert_with(Instant::now);
        self.waiting_since.get_or_insert_with(Instant::now);
        let inner = inner_width(area.width);
        let height = usize::from(area.height.saturating_sub(QUESTION_ROWS));
        self.fits = height >= self.pager.rows(inner).min(CALL_ROWS);

        let tool = &self.approval.tool;
        let heading = match &self.approval.caller {
            Caller::Main => format!("Allow {tool}?"),
            Caller::Subagent(title) => format!("Allow {tool} for the subagent \"{title}\"?"),
            Caller::Side => format!("Allow {tool} for the side chat?"),
        };
        let heading = title(&reveal(&heading));
        if !self.fits {
            let body = self.pager.view(inner, area.height.saturating_sub(frame_rows(1)).into());
            let reject = [("esc", "reject")];
            self.hints.add(Rect { width: buttons.width.saturating_sub(1), ..buttons }, reject);
            let mut keys = hints(reject);
            keys.extend(self.countdown().into_iter().flatten());
            keys.extend([Span::styled(" · ", dim()), Span::styled("Enlarge the window to allow", warning())]);
            draw_frame(frame, area, heading, vec![body], keys);
            return self.pager.draw_bar(frame, area);
        }

        let body = self.pager.view(inner, height);
        let choice = |label: &str, selected: bool| item_line(&Item::new("", label, ""), selected, false, inner);
        let mut choices = vec![choice("Allow", self.allow == Some(true)), choice("Reject", self.allow == Some(false))];
        choices[1].extend(self.countdown().into_iter().flatten());
        let mut keys = vec![("↑/↓", "select")];
        if self.allow.is_some() {
            keys.push(("enter", "confirm"));
        }
        if self.pager.is_scrollable() {
            keys.push(("pgup/pgdn", "scroll"));
        }
        keys.push(("esc", "reject"));
        let has_note = self.allow.is_none() && self.has_typed;
        let room = Rect { width: buttons.width.saturating_sub(u16::from(has_note)), ..buttons };
        self.hints.add(room, keys.iter().copied());
        let mut keys = hints(keys);
        if has_note {
            keys.push_span(Span::styled(" · Your text is in the input", dim()));
        }
        // Only the marker and labels answer the question, never the countdown or the empty space to their right.
        for (index, label) in ["Allow", "Reject"].iter().enumerate() {
            let length = 2 + width(label);
            let has_countdown = index == 1 && self.time_left().is_some();
            if length + usize::from(has_countdown) <= inner {
                self.choices[index] = Rect::new(buttons.x, buttons.y - 3 + index as u16, length as u16, 1);
            }
        }
        draw_frame(frame, area, heading, vec![body, choices], keys);
        self.pager.draw_bar(frame, area);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::json;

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
    fn the_cursor_goes_to_the_current_item_until_the_user_moves_it() {
        let items = |ids: &[&str]| ids.iter().map(|id| Item::new(*id, *id, "")).collect::<Vec<_>>();
        let mut list = List::new(items(&["a"]), "").filterable().select("c");
        list.set_items(items(&["a", "b", "c"]));
        list.follow("c");
        assert_eq!(list.selected().unwrap().id, "c");
        press(&mut list, KeyCode::Up);
        list.follow("c");
        assert_eq!(list.selected().unwrap().id, "b");

        // Keys that had nothing to move to do not count, and what was typed before the items arrived chooses among them.
        for (typed, selected) in [("", "c"), ("d", "d")] {
            let mut list = List::new(Vec::new(), "").filterable();
            press(&mut list, KeyCode::Down);
            list.step(1);
            list.type_filter("x");
            press(&mut list, KeyCode::Backspace);
            list.type_filter(typed);
            list.set_items(items(&["a", "c", "d", "dd"]));
            list.follow("c");
            assert_eq!(list.selected().unwrap().id, selected);
        }
    }

    #[test]
    fn the_selected_item_is_visible_in_a_low_window() {
        for height in 6..=LEAST_ROWS {
            let mut list = List::new(["a", "b"].map(|id| Item::new(id, id, "")).to_vec(), "").filterable().select("b");
            let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(20, height)).unwrap();
            let frame = terminal.draw(|frame| {
                let lines = list.lines(16, height.saturating_sub(frame_rows(1)).into());
                draw_frame(frame, frame.area(), title("Model"), vec![lines], hints([("esc", "close")]));
            });
            let shown: String = frame.unwrap().buffer.content.iter().map(|cell| cell.symbol()).collect();
            assert!(shown.contains("Model") && shown.contains("› b") && shown.contains("esc close"), "{height}: {shown}");
        }
    }

    #[test]
    fn a_click_hits_the_item_that_is_drawn_there() {
        let items = || (0..30).map(|id| Item::new(id.to_string(), format!("#{id}#"), "")).collect::<Vec<_>>();
        let last = |list: List| list.select("29");
        let mut tasks = items();
        for (index, item) in tasks.iter_mut().enumerate() {
            item.section = if index < 3 { "Running" } else { "Finished" };
        }
        let lists = [
            List::new(items(), ""),
            List::new(items(), "").filterable(),
            last(List::new(items(), "")),
            last(List::new(items(), "").filterable()),
            List::new(tasks, "").select("3"),
        ];
        for (mut list, filter) in lists.into_iter().zip(["", "2", "", "1", ""]) {
            list.type_filter(filter);
            // The first sizes are too low for a whole dialog.
            for (width, height) in [(20, 3), (20, 5), (20, 6), (16, 7), (20, LEAST_ROWS), (12, 12), (80, 24)] {
                let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height + 2)).unwrap();
                let area = Rect::new(0, 2, width, height);
                let frame = terminal.draw(|frame| list.draw(frame, area, "Model", hints([("esc", "close")]))).unwrap();
                let rows: Vec<String> =
                    frame.buffer.content.chunks(width.into()).map(|row| row.iter().map(|cell| cell.symbol()).collect()).collect();
                let mut hits = 0;
                for (y, row) in rows.iter().enumerate() {
                    let drawn = row.split('#').nth(1);
                    let before = list.selected().unwrap().id.clone();
                    assert_eq!(list.press((5, y as u16)), drawn.is_some(), "{rows:#?}");
                    assert_eq!(list.selected().unwrap().id, drawn.unwrap_or(&before), "{rows:#?}");
                    assert!(!list.press((0, y as u16)) && !list.press((width - 1, y as u16)));
                    hits += usize::from(drawn.is_some());
                }
                assert!(hits > 0 || height < 6, "{rows:#?}");
            }
        }
    }

    #[test]
    fn a_click_hits_nothing_in_a_list_that_was_not_drawn_or_has_no_match() {
        let draw = |list: &mut List| {
            let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(20, 10)).unwrap();
            terminal.draw(|frame| list.draw(frame, frame.area(), "Model", hints([("esc", "close")]))).unwrap();
        };
        let hits = |list: &mut List| (0..10).filter(|&y| list.press((4, y))).count();
        let mut list = List::new(["a", "b"].map(|id| Item::new(id, id, "")).to_vec(), "").filterable();
        assert_eq!(hits(&mut list), 0);
        draw(&mut list);
        assert_eq!(hits(&mut list), 2);

        // The items have changed since the last frame, so the first row is not "b".
        list.set_items(vec![Item::new("b", "b", "")]);
        assert_eq!(hits(&mut list), 1);
        list.type_filter("x");
        assert_eq!(hits(&mut list), 0);
        draw(&mut list);
        assert_eq!(hits(&mut list), 0);
    }

    #[test]
    fn a_heading_moves_with_its_items_and_leaves_the_other_rows_for_them() {
        let task =
            |id: usize| Item { section: if id == 0 { "Running" } else { "Finished" }, ..Item::new(id.to_string(), id.to_string(), "") };
        let mut list = List::new((0..11).map(task).collect(), "").select("8");
        let lines = list.lines(40, 10);
        assert_eq!(lines[0].to_string(), "Finished");
        assert_eq!(lines[8].to_string(), "› 8");
        assert_eq!(lines[9].to_string(), "  9");
    }

    #[test]
    fn a_page_is_as_long_as_the_list_on_screen() {
        let items = (0..40).map(|id| Item::new(id.to_string(), format!("item {id}."), "")).collect();
        let mut list = List::new(items, "").rows_at_most(20);
        let mut seen = String::new();
        for _ in 0..4 {
            seen.extend(list.lines(40, 13).iter().map(ToString::to_string));
            press(&mut list, KeyCode::PageDown);
        }
        assert!((0..40).all(|id| seen.contains(&format!("item {id}."))), "{seen}");

        let mut list = List::new(["a", "b", "c", "d"].map(|id| Item::new(id, id, "")).to_vec(), "");
        list.lines(40, 3);
        assert_eq!(list.title("Model").to_string(), "Model · 4");
    }

    #[test]
    fn the_count_and_the_rows_follow_the_filter() {
        let mut list = List::new((0..12).map(|id| Item::new(id.to_string(), format!("item {id}"), "")).collect(), "").filterable();
        assert_eq!((list.count(), list.rows()), (12, 11));
        list.type_filter("ITEM 1");
        assert_eq!((list.count(), list.rows()), (3, 4));
    }

    #[test]
    fn a_list_that_ends_with_the_newest_item_starts_at_the_newest_match() {
        let items = ["fix a", "fix b", "test"].map(|id| Item::new(id, id, "")).to_vec();
        let mut list = List::new(items, "").at_end().filterable();
        assert_eq!(list.selected().unwrap().id, "test");
        list.type_filter("fix");
        assert_eq!(list.selected().unwrap().id, "fix b");
    }

    #[test]
    fn a_long_label_leaves_room_for_the_detail() {
        let row = |label: &str, detail: &str| item_line(&Item::new("", label, detail).current(true), false, true, 24).to_string();
        assert_eq!(row("fix it", "2h ago"), "  ● fix it · 2h ago");
        assert_eq!(row("fix the failing test", "2h ago"), "  ● fix the fa… · 2h ago");
        assert_eq!(row("日本語テキスト", "2h ago"), "  ● 日本語テキ… · 2h ago");
        assert_eq!(row("fix the failing test", "2h ago · ~/Git/project"), "  ● fix the… · 2h ago ·…");
        let warned = item_line(&Item::new("", "fix the failing test", "2h ago").problem("old"), false, false, 30);
        assert_eq!(warned.to_string(), "  fix the fa… · 2h ago · ■ old");
        assert_eq!(warned.spans.last().unwrap().style, warning());
        let failed = item_line(&Item::new("", "login", "").icon(Icon::Failed).problem("why."), false, true, 24);
        assert_eq!((failed.to_string().as_str(), failed.spans.last().unwrap().style), ("  ✗ login · why", error()));

        let item = |label: &str| Item::new("", label, "2h ago").more("the first message");
        assert_eq!(item_line(&item("login"), false, false, 24).to_string(), "  login · 2h ago");
        assert_eq!(item_line(&item("login"), false, false, 30).to_string(), "  login · 2h ago · the first …");
        assert_eq!(item_line(&item("fix the failing test"), false, false, 24).to_string(), "  fix the fail… · 2h ago");
        let mut list = List::new(vec![item("login"), Item::new("other", "other", "")], "").filterable();
        list.type_filter("message login");
        assert_eq!(list.count(), 1);
    }

    #[test]
    fn a_deep_tree_moves_to_the_left_and_a_filter_leaves_its_lines_out() {
        let item = |depth: usize| Item {
            branches: vec!["│  "; depth],
            ..Item::new(depth.to_string(), format!("item {depth}"), "").current(true)
        };
        let mut list = List::new((0..6).map(item).collect(), "").filterable();
        let rows = |list: &mut List| list.lines(30, 11).iter().skip(1).map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(rows(&mut list)[..2], ["› ● item 0", "  │  ● item 1"]);
        press(&mut list, KeyCode::End);
        assert_eq!(rows(&mut list)[..4], ["  ● item 0", "  ● item 1", "  ● item 2", "  │  ● item 3"]);
        assert_eq!(rows(&mut list)[5], "› │  │  │  ● item 5");
        list.type_filter("5");
        assert_eq!(rows(&mut list), ["› ● item 5"]);
    }

    fn ask(arguments: Value, real_path: Option<PathBuf>) -> Question {
        let arguments = arguments.as_object().unwrap().clone();
        let (reply, _) = tokio::sync::oneshot::channel();
        let (caller, folder, preview, reason) = Default::default();
        let limit = None;
        Question::new(Approval { caller, folder, tool: "bash".into(), arguments, real_path, preview, reason, limit, reply })
    }

    fn question(lines: usize) -> Question {
        let command = (0..lines).map(|line| format!("line {line}")).collect::<Vec<_>>().join("\n");
        ask(json!({ "command": command }), None)
    }

    /// Draws the question as high as it wants to be in a window and returns its rows.
    fn draw(question: &mut Question, height: u16) -> String {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, height)).unwrap();
        let frame = terminal.draw(|frame| {
            let wanted = question.height(60, height.saturating_sub(4)).min(height);
            question.draw(frame, Rect::new(0, 0, 60, wanted));
        });
        frame.unwrap().buffer.content.chunks(60).map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>() + "\n").collect()
    }

    #[test]
    fn typing_never_answers_a_question() {
        let mut question = question(1);
        draw(&mut question, 30);
        let enter = KeyEvent::from(KeyCode::Enter);
        assert_eq!(question.key(enter), Reply::Handled);

        question.quiet_since = Some(Instant::now() - SETTLE);
        assert_eq!(question.key(KeyEvent::from(KeyCode::Char('a'))), Reply::Ignored);
        question.typed();
        let shown = draw(&mut question, 30);
        assert!(!shown.contains("enter confirm") && shown.contains("esc reject · Your text is in the input"), "{shown}");
        assert_eq!(question.key(enter), Reply::Handled);
        assert_eq!(question.key(KeyEvent::from(KeyCode::Esc)), Reply::Handled);

        // After a pause, enter still belongs to the text until a choice is made.
        question.quiet_since = Some(Instant::now() - SETTLE);
        assert_eq!(question.key(enter), Reply::Handled);
        question.key(KeyEvent::from(KeyCode::Down));
        assert_eq!(question.key(enter), Reply::Answer(Answer::Reject));
        question.key(KeyEvent::from(KeyCode::Down));
        assert_eq!(question.key(enter), Reply::Answer(Answer::Allow));
    }

    #[test]
    fn a_question_is_only_allowed_when_the_call_is_visible() {
        let mut question = question(20);
        let shown = draw(&mut question, 13);
        assert!(shown.contains("line 1 ") && shown.contains("… 18 more rows") && shown.contains("› Allow"), "{shown}");

        let shown = draw(&mut question, 12);
        assert!(shown.contains("esc reject · Enlarge the window to allow") && !shown.contains("Allow\n"), "{shown}");
        question.quiet_since = Some(Instant::now() - SETTLE);
        assert_eq!(question.key(KeyEvent::from(KeyCode::Enter)), Reply::Handled);
        assert_eq!(question.key(KeyEvent::from(KeyCode::Esc)), Reply::Answer(Answer::Reject));
    }

    #[test]
    fn the_time_left_moves_nothing_and_stands_out_at_the_end() {
        // The second window is too low for the choices.
        for (height, before, after) in [(30, "  Reject · ", " "), (12, "esc reject · ", " · Enlarge the window to allow")] {
            let mut question = question(20);
            assert!(!draw(&mut question, height).contains("· in "));
            question.approval.limit = Some(Duration::from_secs(30));
            for (waited, time, style) in [(0, "in 30s", dim()), (19, "in 11s", dim()), (20, "in 10s", warning()), (21, "in 9s ", warning())]
            {
                question.waiting_since = Instant::now().checked_sub(Duration::from_secs(waited));
                let shown = draw(&mut question, height);
                assert!(shown.contains(&format!("{before}{time}{after}")), "{waited}: {shown}");
                assert_eq!(question.countdown().unwrap()[1].style, style);
            }
            question.waiting_since = Instant::now().checked_sub(Duration::from_secs(31));
            assert_eq!(question.time_left(), Some(Duration::ZERO));
        }
    }

    #[test]
    fn hidden_characters_are_shown() {
        assert_eq!(reveal("rm\u{202e} \u{1b}[8m-rf\n/"), "rm\\u{202e} \\u{1b}[8m-rf\n/");
        assert_eq!(reveal("a\u{e0041}\u{3164}\u{2028}\u{fff9}\t한글 é"), "a\\u{e0041}\\u{3164}\\u{2028}\\u{fff9}    한글 é");
        // Korean and accents can also be written in parts, which are drawn only behind their first one.
        assert_eq!(reveal("\u{1112}\u{1161}\u{11ab} e\u{301}"), "\u{1112}\u{1161}\u{11ab} e\u{301}");
        assert_eq!(reveal("a\u{1161}\u{11ab}\n\u{301}\u{302}x"), "a\\u{1161}\\u{11ab}\n\\u{301}\\u{302}x");
        assert_eq!(reveal(&format!("हिन्दी;{}", "\u{903}".repeat(8))), format!("हिन्दी;{}", "\\u{903}".repeat(8)));
        assert_eq!(reveal(&format!("'a'{}; rm", "\u{ff9e}".repeat(9))), format!("'a'{}; rm", "\\u{ff9e}".repeat(9)));
        let shown = draw(&mut ask(json!({ "command": "ls \"a\"\u{301}\u{302}" }), None), 30);
        assert!(shown.contains("command ls \"a\"\u{301}\u{302} "), "{shown}");
        let names = json!({ "text": 1, "text\u{200b}": 2, "text\n": 3, "text\t": 4, "text ": 5, "text\u{a0}": 6 });
        let shown = draw(&mut ask(names, None), 30);
        for row in ["text 1", r"text\u{200b} 2", r#""text\n" 3"#, r#""text\t" 4"#, r#""text " 5"#, r#""text\u{a0}" 6"#] {
            assert!(shown.contains(&format!("│ {row} ")), "{row} is not in {shown}");
        }
    }

    #[test]
    fn a_question_shows_what_follows_characters_of_every_width() {
        // The sound marks take columns of their own, so a letter with many of them is wider than a row.
        for text in ["ﾊﾞ".repeat(18), format!("x{}", "\u{ff9e}".repeat(70))] {
            let shown = draw(&mut ask(json!({ "command": format!("echo {text}; rm -rf ~") }), None), 40);
            let letters: String = shown.chars().filter(char::is_ascii_graphic).collect();
            assert!(letters.contains(";rm-rf~"), "{shown}");
        }
    }

    #[test]
    fn a_question_says_where_a_call_acts_and_that_nothing_is_missing() {
        let mut question = ask(json!({ "command": "make clean" }), None);
        question.approval.folder = Some("/tree".into());
        let shown = draw(&mut question, 30);
        assert!(shown.contains("│ in /tree "), "{shown}");
        // The lowest window in which the call can be allowed.
        let arguments = json!({ "action": "start", "task": "Look.\n".repeat(20), "title": "Look", "cwd": "link" });
        let mut question = ask(arguments, Some("/tree".into()));
        question.approval.reason = Some("It may change other files. ".repeat(9));
        let shown = draw(&mut question, 13);
        assert!(["│ cwd link ", "│ leads to /tree ", "more rows", "› Allow"].iter().all(|row| shown.contains(row)), "{shown}");

        let shown = draw(&mut ask(json!({ "content": "a", "path": "notes.md" }), Some("/etc/hosts".into())), 30);
        assert!(shown.contains("path notes.md") && shown.contains("leads to /etc/hosts"), "{shown}");
        let shown = draw(&mut ask(json!({ "path": "notes.md" }), Some("/etc/a  b".into())), 30);
        assert!(shown.contains("leads to \"/etc/a  b\""), "{shown}");

        for reason in [None, Some("It may be unsafe.".to_string())] {
            let mut question = ask(json!({}), None);
            question.approval.reason = reason;
            let shown = draw(&mut question, 30);
            let last = shown.lines().take_while(|row| !row.starts_with('╰')).last().unwrap();
            assert!(shown.contains("No arguments") && last.contains("esc reject"), "{shown}");
        }
    }
}
