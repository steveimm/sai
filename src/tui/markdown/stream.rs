use std::borrow::Cow;
use std::collections::VecDeque;

use pulldown_cmark::{CodeBlockKind, Event, Tag};

use super::{Code, Document, append, code_rows, highlighter};
use crate::text::plain;
use crate::tui::highlight::Highlighter;
use crate::tui::row::{Row, width};

/// Longest label of an unfinished link. After that a `[` is taken as text.
const MAX_OPEN_LABEL: usize = 80;
/// Most columns of text in a header whose table has not begun, and in each of its cells.
/// After that the line is taken as text, such as a paragraph that starts with `|x|`.
const MAX_HEADER: usize = 80;
const MAX_HEADER_CELL: usize = 40;

/// A message that is still arriving. Finished blocks are kept and only the last one is rendered again.
/// Unfinished markers at the end are closed or hidden, so use `render` for the message once it is complete.
#[derive(Default)]
pub struct Stream {
    source: String,
    width: usize,
    rows: Vec<Row>,
    changed: bool,
    /// Rows before this index are final.
    stable: usize,
    /// Rows before this index are the same as in the call of `render` before.
    kept: usize,
    /// Where the source of the rows after `stable` starts.
    start: usize,
    /// The top-level code block that `start` is in. Indented ones are rendered as any other block.
    open_code: Option<OpenCode>,
    /// The code blocks in the source after `start`, which is rendered again and again.
    code: VecDeque<Code>,
}

struct OpenCode {
    fence: Fence,
    highlighter: Highlighter,
    is_empty: bool,
}

impl Stream {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, delta: &str) {
        self.source.push_str(delta);
        self.changed = true;
    }

    /// Renders the rows for the width, when something arrived since the last call.
    pub fn render(&mut self, width: usize) {
        if width != self.width {
            self.width = width;
            self.restart();
        }
        if self.changed {
            self.changed = false;
            self.rows.truncate(self.stable);
            self.kept = self.rows.len();
            loop {
                let more = if self.open_code.is_some() { self.finish_code() } else { self.finish_blocks() };
                if !more {
                    break;
                }
            }
        }
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Whether text was pushed or the width changed since the last call of `render`.
    pub fn is_stale(&self, width: usize) -> bool {
        self.changed || self.width != width
    }

    /// How many rows the last call of `render` returned unchanged.
    pub fn kept(&self) -> usize {
        self.kept
    }

    /// Renders everything again, for other colors.
    pub fn recolor(&mut self) {
        self.code.clear();
        self.restart();
    }

    fn restart(&mut self) {
        self.rows.clear();
        self.changed = true;
        self.stable = 0;
        self.kept = 0;
        self.start = 0;
        self.open_code = None;
    }

    /// Renders everything after `start`, which can end in the middle of a block.
    fn render_end(&mut self) -> Vec<Row> {
        let source = live_end(&self.source[self.start..]);
        let mut document = Document::new(&source);
        document.known_code = std::mem::take(&mut self.code);
        let rows = document.render(self.width);
        self.code = document.code;
        rows
    }

    /// Keeps the finished blocks and renders the last one. Returns whether the rest is a code block to continue with.
    fn finish_blocks(&mut self) -> bool {
        let mut document = Document::new(&self.source[self.start..]);
        if document.has_definitions {
            self.restart();
            self.changed = false;
            self.rows = self.render_end();
            return false;
        }

        let tail = &self.source[self.start..];
        let starts = document.block_starts();
        // The kind of a block, and so the end of the one before it, is only certain once the lines that decide it are complete.
        let is_certain = |start: usize, lines: usize| tail[start..].matches('\n').nth(lines - 1).is_some();
        let certain = starts.iter().take_while(|&&(start, lines)| is_certain(start, lines)).count();
        document.known_code = std::mem::take(&mut self.code);
        for _ in 1..certain {
            append(&mut self.rows, document.block(self.width), true);
        }
        self.code = std::mem::take(&mut document.known_code);
        self.stable = self.rows.len();

        let last = certain.checked_sub(1).map_or(0, |index| starts[index].0);
        let line_start = tail[..last].rfind(['\n', '\r']).map_or(0, |end| end + 1);
        let info = match document.peek() {
            Some(Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info)))) if certain > 0 && line_start == last => Some(info.to_string()),
            _ => None,
        };
        if let Some(info) = info {
            self.open_code = Some(OpenCode { fence: Fence::new(&tail[last..]), highlighter: highlighter(&info), is_empty: true });
            self.start += line_start + tail[line_start..].find('\n').map_or(0, |end| end + 1);
            return true;
        }

        self.start += line_start;
        let end = self.render_end();
        append(&mut self.rows, end, true);
        false
    }

    /// Adds the new lines of the open code block. Returns whether the block was closed.
    fn finish_code(&mut self) -> bool {
        let Some(mut open) = self.open_code.take() else {
            return false;
        };
        while let Some(length) = self.source[self.start..].find('\n') {
            let line = self.source[self.start..self.start + length].trim_end_matches('\r');
            let closed = open.fence.is_closed_by(line);
            if !closed {
                append(&mut self.rows, code_rows(&open.highlighter.line(&plain(line)), self.width), open.is_empty);
                open.is_empty = false;
            }
            self.stable = self.rows.len();
            self.start += length + 1;
            if closed {
                return true;
            }
        }

        let partial = &self.source[self.start..];
        if !partial.trim().chars().all(|c| c == open.fence.marker) {
            append(&mut self.rows, code_rows(&open.highlighter.clone().line(&plain(partial)), self.width), open.is_empty);
        }
        self.open_code = Some(open);
        false
    }
}

/// The marker at the start of a code block that is not indented.
struct Fence {
    marker: char,
    length: usize,
}

impl Fence {
    fn new(line: &str) -> Self {
        let marker = line.chars().next().unwrap_or('`');
        Self { marker, length: line.chars().take_while(|&c| c == marker).count() }
    }

    fn is_closed_by(&self, line: &str) -> bool {
        let text = line.trim_start_matches(' ');
        let rest = text.trim_start_matches(self.marker);
        line.len() - text.len() < 4 && text.len() - rest.len() >= self.length && rest.trim().is_empty()
    }
}

impl Document<'_> {
    /// Where each top-level block starts, and how many of its lines decide what it is.
    fn block_starts(&self) -> Vec<(usize, usize)> {
        let mut depth = 0;
        let mut starts = Vec::new();
        for (event, range) in &self.events {
            if depth == 0 {
                starts.push((range.start, if matches!(event, Event::Start(Tag::Table(_))) { 2 } else { 1 }));
            }
            match event {
                Event::Start(_) => depth += 1,
                Event::End(_) => depth -= 1,
                _ => {}
            }
        }
        starts
    }

    /// Where the text that is still being written starts, or None when the source ends in code or HTML.
    fn open_text(&self, source: &str) -> Option<usize> {
        let verbatim = |event: &Event| matches!(event, Event::Rule | Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock));
        let is_leaf = |event: &Event| {
            verbatim(event) || matches!(event, Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::Item | Tag::Table(_)))
        };
        let (event, range) = self.events.iter().rfind(|(event, _)| is_leaf(event))?;
        if range.end < source.trim_end().len() {
            return Some(range.end);
        }
        if verbatim(event) { None } else { Some(range.start) }
    }

    /// Whether the line after the source can be a row of a table.
    fn ends_in_table(&self, source: &str) -> bool {
        self.events.iter().any(|(event, range)| matches!(event, Event::Start(Tag::Table(_))) && range.end == source.len())
    }
}

/// Closes or hides what is unfinished at the end of a message, so it does not switch between raw and styled text.
fn live_end(source: &str) -> Cow<'_, str> {
    let source = hide_partial_marker(source);
    let Some(start) = Document::new(source).open_text(source) else {
        return Cow::Borrowed(source);
    };
    if let Some(shown) = hide_partial_table(source) {
        return Cow::Borrowed(shown);
    }
    let (end, closing) = close_inline(&source[start..]);
    if closing.is_empty() { Cow::Borrowed(&source[..start + end]) } else { Cow::Owned(format!("{}{closing}", &source[..start + end])) }
}

/// Hides a last line that is only the start of a list item, a heading, a rule or a fence.
/// After a line of text it would be read as part of that text or as a heading underline.
fn hide_partial_marker(source: &str) -> &str {
    let start = source.rfind('\n').map_or(0, |end| end + 1);
    let line = unquoted(&source[start..]).trim_end();
    let is_symbol = line.len() < 3 && line.chars().all(|c| "-=*+_#".contains(c)) || line.chars().all(|c| c == '`' || c == '~');
    let digits = line.trim_end_matches(['.', ')']);
    let is_number = !digits.is_empty() && digits.len() < 4 && digits.bytes().all(|byte| byte.is_ascii_digit());
    let after_text = source[..start].lines().next_back().is_some_and(|line| !unquoted(line).is_empty());
    if is_symbol || is_number && after_text { &source[..start] } else { source }
}

/// A line without its indentation and the markers of the quotes it is in.
fn unquoted(line: &str) -> &str {
    line.trim_start_matches(|c: char| c == '>' || c.is_whitespace())
}

/// Hides an unfinished last row, and a header until the line below it is there. None when the source does not end in a table.
fn hide_partial_table(source: &str) -> Option<&str> {
    let bars = |line: &str| line.matches('|').count() - line.matches("\\|").count();
    let rows: Vec<&str> = source.split_inclusive('\n').rev().take_while(|line| unquoted(line).starts_with('|')).collect();
    let (last, header) = (rows.first()?, rows.last()?);

    let above = &source[..source.len() - last.len()];
    let is_complete = last.ends_with('\n') || rows.len() > 1 && last.trim_end().ends_with('|') && bars(last) >= bars(header);
    if Document::new(above).ends_in_table(above) {
        return Some(if is_complete { source } else { above });
    }

    let widths: Vec<usize> = header.split('|').map(|cell| width(cell.trim())).collect();
    let is_long = widths.iter().sum::<usize>() > MAX_HEADER || widths.iter().any(|&width| width > MAX_HEADER_CELL);
    let is_delimiter = unquoted(last).chars().all(|c| "|-:".contains(c) || c.is_whitespace());
    match rows.len() {
        1 if !is_long => Some(above),
        2 if is_delimiter && is_complete => Some(source),
        2 if is_delimiter && is_long => Some(above),
        2 if is_delimiter => Some(&above[..above.len() - header.len()]),
        _ => None,
    }
}

#[derive(Default)]
struct Marker {
    symbol: char,
    count: usize,
    at: usize,
    /// Can open and close, such as the `*` in `5*3`.
    is_inside: bool,
    /// More likely part of a product or a name than emphasis, so it is not closed at the end.
    is_text: bool,
}

/// Returns where to cut the text and what to append, so that all inline markers in it are closed.
fn close_inline(text: &str) -> (usize, String) {
    let text = text.trim_end();
    let mut open: Vec<Marker> = Vec::new();
    let mut closing = String::new();
    let mut end = text.len();
    let mut at = 0;
    while let Some(symbol) = text[at..].chars().next() {
        let count = text[at..].chars().take_while(|&c| c == symbol).count();
        let before = text[..at].chars().next_back();
        let next = at + count * symbol.len_utf8();
        match symbol {
            '\\' => {
                let Some(escaped) = text[at + 1..].chars().next() else {
                    end = at;
                    break;
                };
                at += 1 + escaped.len_utf8();
            }
            '`' => match closing_backticks(&text[next..], count) {
                Some(length) => at = next + length,
                None => {
                    end = next + text[next..].trim_end_matches('`').len();
                    if text[next..end].trim().is_empty() {
                        end = at;
                    } else {
                        closing = "`".repeat(count);
                    }
                    break;
                }
            },
            '*' | '_' | '~' => {
                toggle(&mut open, Marker { symbol, count, at, ..Marker::default() }, before, text[next..].chars().next());
                at = next;
            }
            '[' => {
                // A bracket after a word, as in `items[0]`, does not start a link.
                if !before.is_some_and(char::is_alphanumeric) {
                    open.push(Marker { symbol, count: 1, at, ..Marker::default() });
                }
                at += 1;
            }
            ']' => {
                if let Some(index) = open.iter().rposition(|marker| marker.symbol == '[') {
                    open.truncate(index + 1);
                    match text[at + 1..].chars().next() {
                        Some('(') => match closing_parenthesis(&text[at + 1..]) {
                            Some(length) => at += length,
                            None => {
                                end = at;
                                break;
                            }
                        },
                        Some(_) => {}
                        None => {
                            end = at;
                            break;
                        }
                    }
                    open.pop();
                }
                at += 1;
            }
            _ => at = next,
        }
    }

    end = text[..end].trim_end().len();
    for Marker { symbol, count, at, .. } in open.into_iter().rev().filter(|marker| !marker.is_text) {
        let content = text[(at + count).min(end)..end].trim();
        if closing.is_empty() && (content.is_empty() || symbol == '[' && content.eq_ignore_ascii_case("x")) {
            end = text[..at].trim_end().len();
        } else if symbol != '[' {
            closing.extend(std::iter::repeat_n(symbol, count));
        } else if content.len() <= MAX_OPEN_LABEL {
            closing.push_str("]()");
        }
    }
    (end, closing)
}

/// Closes open markers with a run of `*`, `_` or `~`, or opens a new one, by the rules of CommonMark.
fn toggle(open: &mut Vec<Marker>, mut run: Marker, before: Option<char>, after: Option<char>) {
    if run.symbol == '~' && run.count != 2 && (run.count > 2 || after.is_some()) {
        return;
    }
    let is_space = |c: Option<char>| c.is_none_or(char::is_whitespace);
    let is_punctuation = |c: Option<char>| c.is_some_and(|c| c.is_ascii_punctuation());
    let is_word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);

    let mut can_close = !is_space(before) && (!is_punctuation(before) || is_space(after) || is_punctuation(after));
    let mut can_open = after.is_none() || !is_space(after) && (!is_punctuation(after) || is_space(before) || is_punctuation(before));
    match run.symbol {
        '_' => {
            can_close &= !is_word(after);
            can_open &= !is_word(before);
            // Such as `x}_i`, `/_app` or `"_id"`.
            run.is_text = before.is_some_and(|c| !c.is_whitespace() && !"([*~".contains(c));
        }
        '*' => {
            // Such as `5*3`, `(a+b)*c`, `x₁*w`, `$x^*$` or `COUNT(*)`.
            // From Hebrew on in Unicode, most scripts have emphasis inside words, as in `ภาษา**Python**`.
            let ends_factor = |c: char| ")]}|`^%!$€".contains(c) || c.is_alphanumeric() && matches!(c, ..'\u{590}' | '⁰'..='₉');
            let is_product = before.is_some_and(ends_factor) && after.is_some_and(|c| c.is_ascii());
            run.is_text = is_product || after.is_some_and(|c| ")]}".contains(c));
        }
        _ => {}
    }
    run.is_inside = can_close && can_open && after.is_some();

    while can_close && run.count > 0 {
        // The `*` in `**5*3**` neither closes the first `**` nor is closed by the last one.
        let closes =
            |marker: &Marker| marker.symbol == run.symbol && !((marker.is_inside || run.is_inside) && marker.count + run.count == 3);
        let Some(index) = open.iter().rposition(closes) else {
            break;
        };
        open.truncate(index + 1);
        let closed = run.count.min(open[index].count);
        run.count -= closed;
        run.at += closed;
        open[index].count -= closed;
        if open[index].count == 0 {
            open.pop();
        }
    }
    if can_open && run.count > 0 {
        open.push(run);
    }
}

/// The length up to and including the backticks that close a code span.
fn closing_backticks(text: &str, count: usize) -> Option<usize> {
    let mut at = 0;
    while let Some(start) = text[at..].find('`') {
        let run = text[at + start..].bytes().take_while(|&byte| byte == b'`').count();
        at += start + run;
        if run == count {
            return Some(at);
        }
    }
    None
}

/// The length up to and including the parenthesis that closes the first one.
fn closing_parenthesis(text: &str) -> Option<usize> {
    let mut depth = 0;
    for (index, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(index + 1);
        }
    }
    None
}
