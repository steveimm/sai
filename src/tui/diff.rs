use std::time::Duration;

use ratatui::style::Style;
use ratatui::text::Span;
use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};

use super::highlight::{Highlighter, language_of};
use super::row::{Row, width, wrap};
use super::theme::{dim, error, success, theme};
use crate::text::plain;

const MIN_CODE_WIDTH: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Added,
    Removed,
    Context,
    /// Skipped lines between two hunks. It has no number and no text.
    Gap,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: Kind,
    /// Line in the old file for removed lines, in the new file for the others.
    pub number: usize,
    pub text: String,
}

/// Compares two texts by line and keeps `context` unchanged lines around each change.
pub fn diff(old: &str, new: &str, context: usize) -> Vec<DiffLine> {
    let changes = TextDiff::configure().timeout(Duration::from_millis(500)).diff_lines(old, new);
    let mut lines = Vec::new();
    for hunk in changes.grouped_ops(context) {
        if !lines.is_empty() {
            lines.push(DiffLine { kind: Kind::Gap, number: 0, text: String::new() });
        }
        for change in hunk.iter().flat_map(|op| changes.iter_changes(op)) {
            let (kind, index) = match change.tag() {
                ChangeTag::Delete => (Kind::Removed, change.old_index()),
                ChangeTag::Insert => (Kind::Added, change.new_index()),
                ChangeTag::Equal => (Kind::Context, change.new_index()),
            };
            let text = change.value().trim_end_matches(['\r', '\n']).to_string();
            lines.push(DiffLine { kind, number: index.map_or(0, |index| index + 1), text });
        }
    }
    lines
}

/// The number of added and removed lines.
pub fn counts(lines: &[DiffLine]) -> (usize, usize) {
    let count = |kind| lines.iter().filter(|line| line.kind == kind).count();
    (count(Kind::Added), count(Kind::Removed))
}

/// The tint is the style of the whole line, so drawing the row as a widget fills it up to the full width.
pub fn render(lines: &[DiffLine], path: &str, max_width: usize) -> Vec<Row> {
    let digits = lines.iter().map(|line| line.number).max().unwrap_or(0).to_string().len();
    let numbered = max_width >= digits + 3 + MIN_CODE_WIDTH;
    let signed = max_width >= 2 + MIN_CODE_WIDTH;

    let start = Highlighter::new(language_of(path));
    let (mut old, mut new) = (start.clone(), start.clone());
    let mut rows = Vec::new();
    for line in lines {
        let (sign, style, background) = match line.kind {
            Kind::Added => ("+ ", success(), theme().added_bg),
            Kind::Removed => ("- ", error(), theme().removed_bg),
            Kind::Context => ("  ", Style::new(), None),
            Kind::Gap => {
                (old, new) = (start.clone(), start.clone());
                let indent = if numbered { digits - 1 } else { 0 };
                let gap = format!("{}⋮", " ".repeat(indent));
                rows.push(Row { gutter: width(&gap), ..Row::new(Span::styled(gap, dim())) });
                continue;
            }
        };

        let text = plain(&line.text);
        // Both versions of the file keep their own state, so a removed quote cannot color the lines after it.
        let code = match line.kind {
            Kind::Removed => old.line(&text),
            Kind::Added => new.line(&text),
            _ => {
                old.line(&text);
                new.line(&text)
            }
        };

        let mut gutter = Vec::new();
        if numbered {
            gutter.push(Span::styled(format!("{:>digits$} ", line.number), dim()));
        }
        if signed {
            gutter.push(Span::styled(sign, style));
        }
        let rest = [Span::raw(" ".repeat(gutter.iter().map(Span::width).sum()))];
        for mut row in wrap(&code, max_width, &gutter, &rest) {
            row.line.style.bg = background;
            rows.push(row);
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_lines_by_the_file_they_belong_to() {
        let old: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        let new = old.replace("line 3\n", "new a\nnew b\n").replace("line 25\n", "");
        let lines = diff(&old, &new, 1);
        let found: Vec<_> = lines.iter().map(|line| (line.kind, line.number, line.text.as_str())).collect();
        assert_eq!(
            found,
            [
                (Kind::Context, 2, "line 2"),
                (Kind::Removed, 3, "line 3"),
                (Kind::Added, 3, "new a"),
                (Kind::Added, 4, "new b"),
                (Kind::Context, 5, "line 4"),
                (Kind::Gap, 0, ""),
                (Kind::Context, 25, "line 24"),
                (Kind::Removed, 25, "line 25"),
                (Kind::Context, 26, "line 26"),
            ]
        );
        assert_eq!(counts(&lines), (2, 2));
    }

    #[test]
    fn rows_fit_and_keep_numbers_and_signs_in_the_gutter() {
        let lines = diff("fn a() {}\n", "fn a() { some_long_call(one, two, three); }\n", 3);
        for width in 1..60 {
            assert!(render(&lines, "a.rs", width).iter().all(|row| row.line.width() <= width), "width {width}");
        }
        let rows = render(&lines, "a.rs", 24);
        assert_eq!(rows[0].line.to_string(), "1 - fn a() {}");
        assert_eq!(rows[1].line.to_string(), "1 + fn a() {");
        assert!(rows.iter().all(|row| row.gutter == 4));
    }
}
