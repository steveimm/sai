use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// How a row connects to the one above it, so copied text has no line breaks added by wrapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Join {
    Newline,
    /// Wrapped at a space that is not drawn.
    Space,
    /// Wrapped inside a word.
    Nothing,
}

/// One screen row of the transcript.
#[derive(Debug, Clone)]
pub struct Row {
    pub line: Line<'static>,
    pub join: Join,
    /// Columns of decoration at the start, such as gutters, that are not part of the text.
    pub gutter: usize,
}

impl Row {
    pub fn new(line: impl Into<Line<'static>>) -> Self {
        Self { line: line.into(), join: Join::Newline, gutter: 0 }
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
}

pub fn width(text: &str) -> usize {
    text.width()
}

struct Glyph<'a> {
    text: &'a str,
    style: Style,
    width: usize,
}

fn glyphs<'a>(line: &'a Line<'_>) -> Vec<Glyph<'a>> {
    let mut out = Vec::new();
    for span in &line.spans {
        let style = line.style.patch(span.style);
        out.extend(span.content.graphemes(true).map(|text| Glyph { text, style, width: text.width() }));
    }
    out
}

fn collect(glyphs: &[Glyph]) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for glyph in glyphs {
        match spans.last_mut() {
            Some(last) if last.style == glyph.style => last.content.to_mut().push_str(glyph.text),
            _ => spans.push(Span::styled(glyph.text.to_string(), glyph.style)),
        }
    }
    spans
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
        rows.push(Row { line: Line::from(spans), join, gutter });
        if next >= glyphs.len() {
            return rows;
        }
        start = next;
        join = next_join;
    }
}

/// Finds where the row starting at `start` ends, where the next one starts, and how they connect.
fn break_at(glyphs: &[Glyph], start: usize, room: usize) -> (usize, usize, Join) {
    let mut used = 0;
    let mut last_break = None;
    let mut index = start;
    while index < glyphs.len() {
        let glyph = &glyphs[index];
        let space = glyph.text == " ";
        // Wide characters, as in Chinese or Japanese text, can be separated anywhere.
        if glyph.width == 2 && index > start {
            last_break = Some((index, index, Join::Nothing));
        }
        if used + glyph.width > room && !space {
            return match last_break {
                Some(found) => found,
                None if index == start => (index + 1, index + 1, Join::Nothing),
                None => (index, index, Join::Nothing),
            };
        }
        if space && index > start && glyphs[start..index].iter().any(|glyph| glyph.text != " ") {
            let next = (index..glyphs.len()).find(|&i| glyphs[i].text != " ").unwrap_or(glyphs.len());
            last_break = Some((index, next, Join::Space));
            used += glyphs[index..next].iter().map(|glyph| glyph.width).sum::<usize>();
            index = next;
            continue;
        }
        used += glyph.width;
        index += 1;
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

/// The part of a line between two columns, for copying and for highlighting a selection.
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
        assert_eq!(
            wrapped("日本語テキスト", 6),
            [("日本語".into(), Join::Newline), ("テキス".into(), Join::Nothing), ("ト".into(), Join::Nothing)]
        );
    }

    #[test]
    fn truncates_with_an_ellipsis() {
        assert_eq!(truncate(&Line::from("hello world"), 8).to_string(), "hello w…");
        assert_eq!(truncate(&Line::from("hello"), 5).to_string(), "hello");
        assert_eq!(truncate(&Line::from("日本語"), 4).to_string(), "日…");
    }
}
