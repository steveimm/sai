use ratatui::style::Style;
use ratatui::text::Span;

use super::highlight::{Highlighter, language_of};
use super::row::{Row, width, wrap};
use super::theme::{dim, error, success, theme};
use crate::diff::{DiffLine, Kind};
use crate::text::plain;

const MIN_CODE_WIDTH: usize = 8;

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
    use crate::diff::diff;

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
