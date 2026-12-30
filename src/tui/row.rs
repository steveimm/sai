use ratatui::buffer::CellWidth;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

/// Columns that stay empty at the left, as the one of the scroll bar does at the right.
pub const MARGIN: u16 = 1;

/// The part of an area that text is drawn in. Colors and lines go to the edge.
pub fn inset(area: Rect) -> Rect {
    let margin = MARGIN.min(area.width);
    Rect { x: area.x + margin, width: area.width - margin, ..area }
}

/// How a row connects to the one above it, so copied text has no line breaks added by wrapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Join {
    Newline,
    /// Wrapped at a space that is not drawn.
    Space,
    /// Wrapped inside a word.
    Nothing,
    /// Not part of the text, such as a hint. It is never copied.
    Decoration,
}

/// A hint supplied by sai itself, never by the text of a message or a command.
#[derive(Debug, Clone, Copy)]
pub enum Hint {
    Help,
    Expand,
    Background,
}

/// One screen row of the transcript.
#[derive(Debug, Clone)]
pub struct Row {
    pub line: Line<'static>,
    pub join: Join,
    /// Columns of decoration at the start, such as gutters, that are not part of the text.
    pub gutter: usize,
    /// Whether a click here shows or hides the details of the cell.
    pub toggles: bool,
    pub hint: Option<Hint>,
}

impl Row {
    pub fn new(line: impl Into<Line<'static>>) -> Self {
        Self { line: line.into(), join: Join::Newline, gutter: 0, toggles: false, hint: None }
    }

    /// A row that is never copied.
    pub fn decoration(line: impl Into<Line<'static>>) -> Self {
        Self { join: Join::Decoration, ..Self::new(line) }
    }

    pub fn blank() -> Self {
        Self::new(Line::default())
    }

    /// Puts decoration in front of the row.
    pub fn prefixed(mut self, prefix: Span<'static>) -> Self {
        self.gutter += prefix.width();
        self.line.spans.insert(0, prefix);
        self
    }

    /// The help line can wrap. Other hints are the last two spans of their row.
    pub fn hint_at(&self, column: usize, width: usize) -> Option<Hint> {
        let hint = self.hint?;
        let end = line_width(&self.line);
        let start = match hint {
            Hint::Help => self.gutter,
            Hint::Expand | Hint::Background => end - self.line.spans.iter().rev().take(2).map(Span::width).sum::<usize>(),
        };
        (end <= width && (start..end).contains(&column)).then_some(hint)
    }

    pub fn toggling(mut self) -> Self {
        self.toggles = true;
        self
    }
}

/// The columns that a text takes when it is drawn, which is one character after the other.
pub fn width(text: &str) -> usize {
    text.graphemes(true).map(glyph_width).sum()
}

/// Counts one character as ratatui does, which leaves out control characters.
fn glyph_width(text: &str) -> usize {
    if text.contains(char::is_control) { 0 } else { text.cell_width().into() }
}

pub fn line_width(line: &Line<'_>) -> usize {
    line.spans.iter().map(|span| width(&span.content)).sum()
}

pub(super) struct Glyph<'a> {
    pub text: &'a str,
    pub style: Style,
    pub width: usize,
}

fn glyphs<'a>(line: &'a Line<'_>) -> Vec<Glyph<'a>> {
    let mut out: Vec<Glyph> = Vec::new();
    for span in &line.spans {
        let style = line.style.patch(span.style);
        for text in span.content.graphemes(true) {
            let width = glyph_width(text);
            // An accent is drawn only in one span with its letter, but the colors of code can separate them.
            let style = out.last().filter(|_| width == 0).map_or(style, |letter| letter.style);
            out.push(Glyph { text, style, width });
        }
    }
    out
}

pub(super) fn collect(glyphs: &[Glyph]) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for glyph in glyphs {
        push_text(&mut spans, glyph.text, glyph.style);
    }
    spans
}

/// Adds text to the last span when the style is the same. A character that is split over two spans has the wrong width.
pub(super) fn push_text(spans: &mut Vec<Span<'static>>, text: &str, style: Style) {
    match spans.last_mut() {
        Some(last) if last.style == style => last.content.to_mut().push_str(text),
        _ => spans.push(Span::styled(text.to_string(), style)),
    }
}

/// Wraps styled text at spaces, and inside words that do not fit a row of their own.
/// `first` and `rest` are decoration in front of the first and the following rows.
pub fn wrap(line: &Line<'_>, width: usize, first: &[Span<'static>], rest: &[Span<'static>]) -> Vec<Row> {
    let glyphs = glyphs(line);
    let mut rows = Vec::new();
    let mut start = 0;
    let mut join = Join::Newline;
    loop {
        let prefix = if rows.is_empty() { first } else { rest };
        let gutter: usize = prefix.iter().map(Span::width).sum();
        let room = width.saturating_sub(gutter).max(1);
        let (end, next, next_join) = break_at(&glyphs, start, room);
        let mut spans = prefix.to_vec();
        spans.extend(collect(&glyphs[start..end]));
        rows.push(Row { join, gutter, ..Row::new(spans) });
        if next >= glyphs.len() {
            return rows;
        }
        start = next;
        join = next_join;
    }
}

/// Finds where the row starting at `start` ends, where the next one starts, and how they connect.
pub(super) fn break_at(glyphs: &[Glyph], start: usize, room: usize) -> (usize, usize, Join) {
    let mut used = 0;
    let mut last_break = None;
    let mut blank = true;
    for (index, glyph) in glyphs.iter().enumerate().skip(start) {
        let space = glyph.text == " ";
        if space && !blank {
            last_break = Some((index, index + 1, Join::Space));
        } else if glyph.width == 2 && index > start {
            // Wide characters, as in Chinese or Japanese text, can be separated anywhere.
            last_break = Some((index, index, Join::Nothing));
        }
        if used + glyph.width > room {
            let end = index.max(start + 1);
            return last_break.unwrap_or((end, end, Join::Nothing));
        }
        used += glyph.width;
        blank &= space;
    }
    (glyphs.len(), glyphs.len(), Join::Newline)
}

/// Cuts a line to `width` columns, ending in `…` when something was removed.
pub fn truncate(line: &Line<'_>, width: usize) -> Line<'static> {
    let glyphs = glyphs(line);
    let total: usize = glyphs.iter().map(|glyph| glyph.width).sum();
    if total <= width {
        return Line::from(collect(&glyphs));
    }
    let mut used = 0;
    let kept = glyphs.iter().take_while(|glyph| {
        used += glyph.width;
        used < width
    });
    let kept = kept.count();
    let mut spans = collect(&glyphs[..kept]);
    if width > 0 {
        let style = glyphs[kept.min(glyphs.len() - 1)].style;
        spans.push(Span::styled("…", style));
    }
    Line::from(spans)
}

/// The first column of the character that takes up a column.
pub fn glyph_start(line: &Line<'_>, column: usize) -> usize {
    let mut start = 0;
    for glyph in glyphs(line) {
        if start + glyph.width > column {
            return start;
        }
        start += glyph.width;
    }
    column
}

/// Whether a double click takes this character as a part of a word. Accents and vowel signs belong to the letter in front of them.
pub fn is_word(text: &str) -> bool {
    text.chars().next().is_some_and(|c| c.is_alphanumeric() || "_-./~:@+%#=?&".contains(c))
}

/// The part of a line between two columns, for copying.
pub fn slice(line: &Line<'_>, from: usize, to: usize) -> String {
    let mut column = 0;
    let mut out = String::new();
    for glyph in glyphs(line) {
        if column >= from && column < to {
            out.push_str(glyph.text);
        }
        column += glyph.width;
    }
    out
}

#[cfg(test)]
mod tests {
    use ratatui::buffer::Buffer;

    use super::*;

    fn wrapped(text: &str, width: usize) -> Vec<(String, Join)> {
        wrap(&Line::from(text.to_string()), width, &[], &[]).into_iter().map(|row| (row.line.to_string(), row.join)).collect()
    }

    #[test]
    fn wraps_at_spaces_and_inside_long_words() {
        assert_eq!(wrapped("one two three", 7), [("one two".into(), Join::Newline), ("three".into(), Join::Space)]);
        assert_eq!(wrapped("abcdefgh", 5), [("abcde".into(), Join::Newline), ("fgh".into(), Join::Nothing)]);
        assert_eq!(
            wrapped("    indented code", 8),
            [("    inde".into(), Join::Newline), ("nted".into(), Join::Nothing), ("code".into(), Join::Space)]
        );
        assert_eq!(wrapped("", 5), [(String::new(), Join::Newline)]);
        assert_eq!(wrapped("a     b", 4), [("a   ".into(), Join::Newline), (" b".into(), Join::Space)]);
        assert_eq!(
            wrapped("日本語テキスト", 6),
            [("日本語".into(), Join::Newline), ("テキス".into(), Join::Nothing), ("ト".into(), Join::Nothing)]
        );
    }

    #[test]
    fn text_is_as_wide_as_it_is_drawn() {
        for text in ["ﾊﾞｯｸﾟ", "x\u{ff9e}\u{ff9e}", "e\u{301}", "\u{627}\u{644}", "日本👨‍👩‍👧", "a\tb\u{7}"] {
            let (end, _) = Buffer::empty(Rect::new(0, 0, 20, 1)).set_stringn(0, 0, text, 20, Style::new());
            assert_eq!(width(text), usize::from(end), "{text:?}");
        }
    }

    #[test]
    fn truncates_with_an_ellipsis() {
        assert_eq!(truncate(&Line::from("hello world"), 8).to_string(), "hello w…");
        assert_eq!(truncate(&Line::from("hello"), 5).to_string(), "hello");
        assert_eq!(truncate(&Line::from("日本語"), 4).to_string(), "日…");
    }
}
