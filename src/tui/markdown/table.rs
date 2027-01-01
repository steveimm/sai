use pulldown_cmark::Alignment;
use ratatui::text::{Line, Span};

use super::{append, flow};
use crate::tui::row::{Row, line_width, width, wrap};
use crate::tui::theme::dim;

const GAP: usize = 2;
/// The space on both sides of each cell.
const PADDING: usize = 1;
/// Below this width per column a table is shown as one `header: value` list per row.
const MIN_COLUMN: usize = 6;
/// Below the header, and between two rows of the body.
const HEADER: char = '━';
const BODY: char = '─';

pub struct Table {
    pub alignments: Vec<Alignment>,
    pub head: Vec<Line<'static>>,
    pub body: Vec<Vec<Line<'static>>>,
}

impl Table {
    pub fn render(&self, max_width: usize) -> Vec<Row> {
        let Some(widths) = self.widths(max_width) else {
            return self.records(max_width);
        };
        let mut rows = self.cells(&self.head, &widths);
        rows.push(Self::separator(&widths, HEADER));
        for (index, cells) in self.body.iter().enumerate() {
            rows.extend(self.cells(cells, &widths));
            if index + 1 < self.body.len() {
                rows.push(Self::separator(&widths, BODY));
            }
        }
        rows
    }

    /// One segment per column, as wide as the column and its padding.
    fn separator(widths: &[usize], character: char) -> Row {
        let gap = " ".repeat(GAP);
        let text = widths.iter().map(|&width| character.to_string().repeat(width + 2 * PADDING)).collect::<Vec<_>>().join(&gap);
        Row::new(Span::styled(text, dim()))
    }

    /// Column widths that fit, or None when the columns would become too narrow to read.
    fn widths(&self, max_width: usize) -> Option<Vec<usize>> {
        let columns = self.head.len();
        let rows = || std::iter::once(&self.head).chain(&self.body);
        let widest = |measure: fn(&Line) -> usize| -> Vec<usize> {
            (0..columns).map(|column| rows().filter_map(|cells| cells.get(column)).map(measure).max().unwrap_or(0).max(1)).collect()
        };
        let natural = widest(line_width);
        let overhead = GAP * columns.checked_sub(1)? + 2 * PADDING * columns;
        let mut room = max_width.checked_sub(overhead)?;
        if natural.iter().map(|&column| column.min(MIN_COLUMN)).sum::<usize>() > room {
            return None;
        }

        // Columns within an equal share keep their width, the others split what is left.
        let mut widths = natural.clone();
        let mut wide: Vec<usize> = (0..columns).collect();
        while !wide.is_empty() {
            let share = room / wide.len();
            let (fitting, rest): (Vec<usize>, Vec<usize>) = wide.iter().partition(|&&column| natural[column] <= share);
            room -= fitting.iter().map(|&column| natural[column]).sum::<usize>();
            wide = rest;
            if fitting.is_empty() {
                break;
            }
        }
        if wide.is_empty() {
            return Some(widths);
        }

        let share = room / wide.len();
        let longest_word = widest(|cell| cell.to_string().split(' ').map(width).max().unwrap_or(0));
        for &column in &wide {
            widths[column] = longest_word[column].min(share);
        }
        let spare = room - wide.iter().map(|&column| widths[column]).sum::<usize>();
        let missing: usize = wide.iter().map(|&column| natural[column] - widths[column]).sum();
        for &column in &wide {
            widths[column] += spare * (natural[column] - widths[column]) / missing;
        }

        // Rounding leaves fewer columns than there are wide ones. They first keep as many words whole as possible.
        let mut left = room - wide.iter().map(|&column| widths[column]).sum::<usize>();
        wide.sort_by_key(|&column| longest_word[column].saturating_sub(widths[column]));
        for &column in &wide {
            let more = longest_word[column].saturating_sub(widths[column]).min(left);
            widths[column] += more;
            left -= more;
        }
        wide.retain(|&column| widths[column] < natural[column]);
        for &column in wide.iter().take(left) {
            widths[column] += 1;
        }
        Some(widths)
    }

    fn cells(&self, cells: &[Line<'static>], widths: &[usize]) -> Vec<Row> {
        let wrapped: Vec<Vec<Row>> = cells.iter().zip(widths).map(|(cell, &width)| wrap(cell, width, &[], &[])).collect();
        let height = wrapped.iter().map(Vec::len).max().unwrap_or(0);
        let row = |index: usize| {
            let mut spans = Vec::new();
            // Spaces are only added in front of text, so rows have none at the end.
            let mut pending = 0;
            for (column, &width) in widths.iter().enumerate() {
                let line = wrapped.get(column).and_then(|rows| rows.get(index)).map(|row| &row.line);
                let used = line.map_or(0, line_width);
                let free = width.saturating_sub(used);
                let left = match self.alignments.get(column) {
                    Some(Alignment::Right) => free,
                    Some(Alignment::Center) => free / 2,
                    _ => 0,
                };
                pending += PADDING + left;
                if let Some(line) = line.filter(|_| used > 0) {
                    spans.push(Span::raw(" ".repeat(pending)));
                    spans.extend(line.spans.iter().cloned());
                    pending = 0;
                }
                pending += free - left + PADDING + GAP;
            }
            spans.retain(|span| !span.content.is_empty());
            Row::new(spans)
        };
        (0..height).map(row).collect()
    }

    fn records(&self, max_width: usize) -> Vec<Row> {
        let mut rows = Vec::new();
        for cells in &self.body {
            let mut record = Vec::new();
            for (name, value) in self.head.iter().zip(cells) {
                let mut line = name.clone();
                if line_width(name) > 0 {
                    line.spans.push(Span::styled(": ", dim()));
                }
                line.spans.extend(value.spans.iter().cloned());
                record.extend(flow(&[line], max_width));
            }
            append(&mut rows, record, true);
        }
        if rows.is_empty() { self.head.iter().flat_map(|name| wrap(name, max_width, &[], &[])).collect() } else { rows }
    }
}
