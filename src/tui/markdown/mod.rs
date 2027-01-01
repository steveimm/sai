use std::collections::VecDeque;
use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd, TextMergeWithOffset};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::highlight::Highlighter;
use super::row::{Join, Row, line_width, push_text, width, wrap};
use super::theme::dim;
use crate::text::plain;

mod links;
mod stream;
mod styles;
mod table;

pub use stream::Stream;
pub use styles::styles;

/// Decoration is left out when it would leave less room than this for the text.
const MIN_ROOM: usize = 4;
/// Deeper quotes and lists are drawn as part of the one they are in, because each level needs room on the stack.
const MAX_NESTING: usize = 50;

/// Renders GitHub flavored markdown.
pub fn render(source: &str, max_width: usize) -> Vec<Row> {
    Document::new(source).render(max_width)
}

/// Adds a block, with a blank row in front when `spaced`. Blocks without rows are skipped.
fn append(rows: &mut Vec<Row>, block: Vec<Row>, spaced: bool) {
    if spaced && !rows.is_empty() && !block.is_empty() {
        rows.push(Row::blank());
    }
    rows.extend(block);
}

/// Wraps lines of text. A block without any text, such as an empty heading, gets no rows.
fn flow(lines: &[Line<'static>], max_width: usize) -> Vec<Row> {
    if lines.iter().all(|line| line_width(line) == 0) {
        return Vec::new();
    }
    lines.iter().flat_map(|line| wrap(line, max_width, &[], &[])).collect()
}

fn room(max_width: usize, decoration: usize) -> Option<usize> {
    max_width.checked_sub(decoration).filter(|&room| room >= MIN_ROOM)
}

/// Colors the lines of a code block, whose fence has this text.
fn highlighter(info: &str) -> Highlighter {
    Highlighter::new(info.split([' ', ',', '{']).next().unwrap_or_default())
}

fn code_rows(colored: &Line<'static>, max_width: usize) -> Vec<Row> {
    let gutter: Vec<Span> = room(max_width, 2).map(|_| Span::raw("  ")).into_iter().collect();
    wrap(colored, max_width, &gutter, &gutter)
}

/// The colors of a code block. When it is rendered again with more lines, only these are colored.
struct Code {
    info: String,
    /// Each line, its colors, and the state after it.
    lines: Vec<(String, Line<'static>, Highlighter)>,
}

impl Code {
    fn update(&mut self, text: &str) {
        let known = self.lines.iter().zip(text.lines()).take_while(|((known, ..), line)| known == line).count();
        self.lines.truncate(known);
        let mut highlighter = self.lines.last().map_or_else(|| highlighter(&self.info), |(.., state)| state.clone());
        for line in text.lines().skip(known) {
            let colored = highlighter.line(&plain(line));
            self.lines.push((line.into(), colored, highlighter.clone()));
        }
    }
}

/// A parsed document. The methods read the events of one element and move past it.
struct Document<'a> {
    events: Vec<(Event<'a>, Range<usize>)>,
    next: usize,
    /// Whether it has `[label]: url` lines, which change links in other blocks.
    has_definitions: bool,
    /// The code blocks from here on, as they were in the last rendering of a message that is still arriving.
    known_code: VecDeque<Code>,
    /// The code blocks that were rendered.
    code: VecDeque<Code>,
}

impl<'a> Document<'a> {
    fn new(source: &'a str) -> Self {
        let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
        let parser = Parser::new_ext(source, options);
        let has_definitions = parser.reference_definitions().iter().next().is_some();

        let mut events: Vec<(Event, Range<usize>)> = Vec::new();
        let mut depth = 0;
        // The parser splits text at `_`, `[`, `&` and the like, and an address has to be one piece.
        for (event, range) in TextMergeWithOffset::new(parser.into_offset_iter()) {
            let is_kept = match event {
                Event::Start(Tag::BlockQuote(_) | Tag::List(_)) => {
                    depth += 1;
                    depth <= MAX_NESTING
                }
                Event::End(TagEnd::BlockQuote(_) | TagEnd::List(_)) => {
                    depth -= 1;
                    depth < MAX_NESTING
                }
                Event::Start(Tag::Item) | Event::End(TagEnd::Item) => depth <= MAX_NESTING,
                _ => true,
            };
            let follows_text = events.last().is_some_and(|(last, _)| is_inline(last) && *last != Event::SoftBreak);
            if is_kept {
                events.push((event, range));
            } else if follows_text && event == Event::Start(Tag::Item) {
                // The text of an item that is left out still gets a line of its own.
                events.push((Event::SoftBreak, range));
            }
        }
        Self { events, next: 0, has_definitions, known_code: VecDeque::new(), code: VecDeque::new() }
    }

    fn render(&mut self, max_width: usize) -> Vec<Row> {
        let mut rows = Vec::new();
        while self.peek().is_some() {
            append(&mut rows, self.block(max_width), true);
        }
        rows
    }

    fn peek(&self) -> Option<&Event<'a>> {
        self.events.get(self.next).map(|(event, _)| event)
    }

    fn block(&mut self, max_width: usize) -> Vec<Row> {
        let Some(event) = self.peek().cloned() else {
            return Vec::new();
        };
        if is_inline(&event) {
            return flow(&self.inline(Style::new()), max_width);
        }

        self.next += 1;
        match event {
            Event::Start(Tag::Paragraph) => {
                let lines = self.inline(Style::new());
                self.next += 1;
                flow(&lines, max_width)
            }
            Event::Start(Tag::Heading { level, .. }) => {
                let lines = self.inline(styles().heading[level as usize - 1]);
                self.next += 1;
                flow(&lines, max_width)
            }
            Event::Start(Tag::BlockQuote(_)) => {
                let quote = styles().quote;
                let room = room(max_width, 2);
                let mut rows = self.blocks(room.unwrap_or(max_width));
                // The quote colors the text, and the styles inside it stay on top of it.
                for row in &mut rows {
                    for span in &mut row.line.spans {
                        span.style = quote.patch(span.style);
                    }
                    if room.is_some() {
                        *row = std::mem::replace(row, Row::blank()).prefixed(Span::styled("│ ", quote));
                    }
                }
                rows
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                let info = if let CodeBlockKind::Fenced(info) = &kind { info } else { "" };
                let known = self.known_code.pop_front().filter(|code| code.info == *info);
                let mut code = known.unwrap_or_else(|| Code { info: info.to_string(), lines: Vec::new() });
                code.update(&self.verbatim());
                let rows = code.lines.iter().flat_map(|(_, colored, _)| code_rows(colored, max_width)).collect();
                self.code.push_back(code);
                rows
            }
            Event::Start(Tag::HtmlBlock) => {
                self.verbatim().trim_end().lines().flat_map(|line| wrap(&Line::from(plain(line)), max_width, &[], &[])).collect()
            }
            Event::Start(Tag::List(first)) => self.list(first, max_width),
            Event::Start(Tag::Table(alignments)) => {
                let head = self.cells(styles().table_head);
                let mut body = Vec::new();
                while matches!(self.peek(), Some(Event::Start(Tag::TableRow))) {
                    body.push(self.cells(Style::new()));
                }
                self.next += 1;
                table::Table { alignments, head, body }.render(max_width)
            }
            Event::Rule => vec![Row::new(Span::styled("─".repeat(max_width), dim()))],
            _ => Vec::new(),
        }
    }

    /// All blocks up to the end of the element they are in.
    fn blocks(&mut self, max_width: usize) -> Vec<Row> {
        let mut rows = Vec::new();
        while !matches!(self.peek(), None | Some(Event::End(_))) {
            append(&mut rows, self.block(max_width), true);
        }
        self.next += 1;
        rows
    }

    fn verbatim(&mut self) -> String {
        let mut text = String::new();
        while let Some((event, _)) = self.events.get(self.next) {
            self.next += 1;
            match event {
                Event::Text(part) | Event::Html(part) => text.push_str(part),
                _ => break,
            }
        }
        text
    }

    fn list(&mut self, first: Option<u64>, max_width: usize) -> Vec<Row> {
        let loose = self.is_loose();
        let mut number = first;
        let mut rows = Vec::new();
        while matches!(self.peek(), Some(Event::Start(Tag::Item))) {
            self.next += 1;
            append(&mut rows, self.item(number, loose, max_width), loose);
            number = number.map(|number| number + 1);
        }
        self.next += 1;
        rows
    }

    /// Whether the list that just started has blank lines between its items, which the parser marks by paragraphs.
    fn is_loose(&self) -> bool {
        let mut depth = 0;
        for (event, _) in &self.events[self.next..] {
            match event {
                Event::Start(Tag::Paragraph) if depth == 1 => return true,
                Event::Start(_) => depth += 1,
                Event::End(_) if depth == 0 => return false,
                Event::End(_) => depth -= 1,
                _ => {}
            }
        }
        false
    }

    fn item(&mut self, number: Option<u64>, loose: bool, max_width: usize) -> Vec<Row> {
        let first_text = self.next + usize::from(matches!(self.peek(), Some(Event::Start(Tag::Paragraph))));
        let task = match self.events.get(first_text) {
            Some((Event::TaskListMarker(true), _)) => Some("☑ "),
            Some((Event::TaskListMarker(false), _)) => Some("☐ "),
            _ => None,
        };
        let marker = match number {
            Some(number) => format!("{number}. {}", task.unwrap_or_default()),
            None => task.unwrap_or("• ").to_string(),
        };
        let style = if number.is_some() { styles().number } else { styles().bullet };
        let indent = " ".repeat(width(&marker));
        let room = room(max_width, indent.len());

        let mut rows = Vec::new();
        while !matches!(self.peek(), None | Some(Event::End(_))) {
            let nested = matches!(self.peek(), Some(Event::Start(Tag::List(_))));
            let mut block = self.block(room.unwrap_or(max_width));
            if room.is_some() {
                for (index, row) in block.iter_mut().enumerate() {
                    let first = rows.is_empty() && index == 0;
                    // Markers are text, and so is the indentation in front of the markers of a nested list.
                    let is_text = row.gutter == 0 && (first || nested && row.join == Join::Newline);
                    if first || !row.line.spans.is_empty() {
                        let prefix = if first { Span::styled(marker.clone(), style) } else { Span::raw(indent.clone()) };
                        *row = std::mem::replace(row, Row::blank()).prefixed(prefix);
                    }
                    if is_text {
                        row.gutter = 0;
                    }
                }
            }
            append(&mut rows, block, loose);
        }
        self.next += 1;
        if rows.is_empty() && room.is_some() {
            rows.push(Row::new(Span::styled(marker.trim_end().to_string(), style)));
        }
        rows
    }

    fn cells(&mut self, style: Style) -> Vec<Line<'static>> {
        self.next += 1;
        let mut cells = Vec::new();
        while matches!(self.peek(), Some(Event::Start(Tag::TableCell))) {
            self.next += 1;
            cells.extend(self.inline(style).into_iter().next());
            self.next += 1;
        }
        self.next += 1;
        cells
    }

    /// Styled text up to the end of the block, one line for each line of the source. Never empty.
    fn inline(&mut self, base: Style) -> Vec<Line<'static>> {
        let styles = styles();
        let mut lines = vec![Line::default()];
        // The style of each open inline element.
        let mut active = vec![base];
        // The target and the label so far of each open link.
        let mut links: Vec<(String, String)> = Vec::new();

        while let Some(event) = self.peek().filter(|event| is_inline(event)).cloned() {
            self.next += 1;
            let style = active.last().copied().unwrap_or(base);
            let (text, style, prose) = match event {
                Event::Start(tag) => {
                    active.push(match tag {
                        Tag::Emphasis => style.patch(styles.italic),
                        Tag::Strong => style.patch(styles.bold),
                        Tag::Strikethrough => style.add_modifier(Modifier::CROSSED_OUT),
                        _ => style.patch(styles.link),
                    });
                    if let Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } = tag {
                        links.push((dest_url.to_string(), String::new()));
                    }
                    continue;
                }
                Event::End(tag) => {
                    active.pop();
                    if !matches!(tag, TagEnd::Link | TagEnd::Image) {
                        continue;
                    }
                    let (url, label) = links.pop().unwrap_or_default();
                    if url.is_empty() || url.trim_start_matches("mailto:") == label {
                        continue;
                    }
                    let space = if label.is_empty() { "" } else { " " };
                    (format!("{space}({url})"), active.last().copied().unwrap_or(base).patch(dim()), false)
                }
                Event::Code(code) => (code.to_string(), style.patch(styles.code), false),
                Event::Text(text) => (text.to_string(), style, true),
                Event::InlineHtml(text) | Event::Html(text) => (text.to_string(), style, false),
                Event::SoftBreak | Event::HardBreak => {
                    lines.push(Line::default());
                    continue;
                }
                _ => continue,
            };
            for (_, label) in &mut links {
                label.push_str(&text);
            }
            if let Some(line) = lines.last_mut() {
                if prose {
                    links::push(&mut line.spans, &plain(&text), style, styles.link);
                } else {
                    push_text(&mut line.spans, &plain(&text), style);
                }
            }
        }
        lines
    }
}

fn is_inline(event: &Event) -> bool {
    match event {
        Event::Start(tag) => {
            matches!(tag, Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. } | Tag::Image { .. })
        }
        Event::End(tag) => {
            matches!(tag, TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link | TagEnd::Image)
        }
        Event::Rule => false,
        _ => true,
    }
}

#[cfg(test)]
mod tests;
