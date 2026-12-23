use pulldown_cmark::Alignment;
use ratatui::text::{Line, Span};

use crate::tui::row::{Join, Row, width, wrap};
use crate::tui::theme::dim;

const GAP: usize = 2;
/// Below this width per column a table is shown as one `header: value` list per row.
const MIN_COLUMN: usize = 6;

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
        let total = widths.iter().sum::<usize>() + GAP * (widths.len() - 1);
        let mut rows = self.cells(&self.head, &widths);
        rows.push(Row::new(Span::styled("─".repeat(total), dim())));
        rows.extend(self.body.iter().flat_map(|cells| self.cells(cells, &widths)));
        rows
    }

    /// Column widths that fit, or None when the columns would become too narrow to read.
    fn widths(&self, max_width: usize) -> Option<Vec<usize>> {
        let columns = self.head.len();
        let rows = || std::iter::once(&self.head).chain(&self.body);
        let widest = |measure: fn(&Line) -> usize| -> Vec<usize> {
            (0..columns).map(|column| rows().filter_map(|cells| cells.get(column)).map(measure).max().unwrap_or(0).max(1)).collect()
        };
        let natural = widest(|cell| cell.width());
        let mut room = max_width.checked_sub(GAP * columns.checked_sub(1)?)?;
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
        Some(widths)
    }

    fn cells(&self, cells: &[Line<'static>], widths: &[usize]) -> Vec<Row> {
        let wrapped: Vec<Vec<Row>> = cells.iter().zip(widths).map(|(cell, &width)| wrap(cell, width, &[], &[])).collect();
        let height = wrapped.iter().map(Vec::len).max().unwrap_or(0);
        let row = |index: usize| {
            let mut spans = Vec::new();
            let mut texts = Vec::new();
            let mut start = 0;
            // Spaces are only added in front of text, so rows have none at the end.
            let mut pending = 0;
            for (column, &width) in widths.iter().enumerate() {
                let part = wrapped.get(column).and_then(|rows| rows.get(index));
                let used = part.map_or(0, |part| part.line.width());
                let free = width - used;
                let left = match self.alignments.get(column) {
                    Some(Alignment::Right) => free,
                    Some(Alignment::Center) => free / 2,
                    _ => 0,
                };
                texts.push((start + left..start + left + used, part.map_or(Join::Newline, |part| part.join)));
                start += width + GAP;
                pending += left;
                if let Some(part) = part.filter(|_| used > 0) {
                    spans.push(Span::raw(" ".repeat(pending)));
                    spans.extend(part.line.spans.iter().cloned());
                    pending = 0;
                }
                pending += free - left + GAP;
            }
            spans.retain(|span| !span.content.is_empty());
            Row { cells: texts, ..Row::new(spans) }
        };
        (0..height).map(row).collect()
    }

    fn records(&self, max_width: usize) -> Vec<Row> {
        let mut rows = Vec::new();
        for cells in &self.body {
            if !rows.is_empty() {
                rows.push(Row::blank());
            }
            for (name, value) in self.head.iter().zip(cells) {
                let mut line = name.clone();
                line.spans.push(Span::styled(": ", dim()));
                line.spans.extend(value.spans.iter().cloned());
                rows.extend(wrap(&line, max_width, &[], &[]));
            }
        }
        if rows.is_empty() { self.head.iter().flat_map(|name| wrap(name, max_width, &[], &[])).collect() } else { rows }
    }
}
