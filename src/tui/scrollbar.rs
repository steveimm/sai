use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use crate::tui::theme::dim;

/// A shorter thumb is hard to hit.
const MIN_THUMB: usize = 2;

/// The scroll bar of rows that do not fit the screen, in a column of its own.
#[derive(Default)]
pub struct ScrollBar {
    /// Where it was in the last frame.
    column: Rect,
    /// The number of rows it stands for.
    total: usize,
    /// First row of the thumb.
    start: usize,
    /// The row of the thumb that the pointer holds.
    held: Option<usize>,
}

impl ScrollBar {
    fn height(&self) -> usize {
        self.column.height.into()
    }

    /// Rows that are not on screen.
    fn hidden(&self) -> usize {
        self.total.saturating_sub(self.height())
    }

    fn thumb(&self) -> usize {
        let height = self.height();
        (height * height / self.total.max(1)).clamp(MIN_THUMB.min(height), height)
    }

    /// Draws the thumb for a screen that has `above` of `total` rows above it. Nothing is drawn when all rows fit.
    pub fn draw(&mut self, buffer: &mut Buffer, column: Rect, above: usize, total: usize) {
        self.column = column;
        // A held thumb keeps its scale, so that it stays under the pointer when rows are added.
        if self.held.is_none() {
            self.total = total;
        }
        let hidden = self.hidden();
        if hidden == 0 {
            return;
        }
        // Only the very start and end put the thumb at an edge, so that it can always be moved there.
        let free = self.height() - self.thumb();
        self.start = if above == 0 { 0 } else { (above.min(hidden) * free / hidden).max(free.min(1)) };

        let style = if self.held.is_some() { Style::new().remove_modifier(Modifier::DIM) } else { dim() };
        for y in (column.y..column.bottom()).skip(self.start).take(self.thumb()) {
            buffer.set_string(column.x, y, "┃", style);
        }
    }

    /// Takes the bar when the pointer is on it. Beside the thumb, the pointer gets the middle of the thumb.
    pub fn press(&mut self, x: u16, y: u16) -> bool {
        if self.hidden() == 0 || !self.column.contains((x, y).into()) {
            return false;
        }
        let row = usize::from(y - self.column.y).checked_sub(self.start).filter(|row| *row < self.thumb());
        self.held = Some(row.unwrap_or(self.thumb() / 2));
        true
    }

    pub fn is_held(&self) -> bool {
        self.held.is_some()
    }

    /// How many rows should be above the screen now that the pointer is at `y`, or `usize::MAX` for the end.
    /// None when the thumb does not have to move.
    pub fn drag(&self, y: u16) -> Option<usize> {
        let free = self.height() - self.thumb();
        let start = usize::from(y.saturating_sub(self.column.y)).saturating_sub(self.held?).min(free);
        match start {
            _ if start == self.start => None,
            _ if start == free => Some(usize::MAX),
            _ => Some((start * self.hidden()).div_ceil(free)),
        }
    }

    /// Lets the bar go. Returns whether it was held.
    pub fn release(&mut self) -> bool {
        self.held.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows of the thumb in a bar of ten rows.
    fn thumb(bar: &mut ScrollBar, above: usize, total: usize) -> Vec<u16> {
        let column = Rect::new(3, 2, 1, 10);
        let mut buffer = Buffer::empty(Rect::new(0, 0, 4, 12));
        bar.draw(&mut buffer, column, above, total);
        (0..12).filter(|&y| buffer[(3, y)].symbol() != " ").collect()
    }

    #[test]
    fn the_thumb_is_at_an_edge_only_at_the_start_and_the_end() {
        let mut bar = ScrollBar::default();
        assert!(thumb(&mut bar, 0, 10).is_empty());
        assert!(!bar.press(3, 2));
        assert_eq!(thumb(&mut bar, 0, 20), [2, 3, 4, 5, 6]);
        assert_eq!(thumb(&mut bar, 1, 20), [3, 4, 5, 6, 7]);
        assert_eq!(thumb(&mut bar, 9, 20), [6, 7, 8, 9, 10]);
        assert_eq!(thumb(&mut bar, 10, 20), [7, 8, 9, 10, 11]);
        assert_eq!(thumb(&mut bar, 99_990, 100_000), [10, 11]);
    }

    #[test]
    fn a_held_thumb_follows_the_pointer() {
        let mut bar = ScrollBar::default();
        thumb(&mut bar, 0, 100);
        assert!(!bar.press(2, 2) && bar.press(3, 3));
        // Holding the thumb without moving it scrolls nothing.
        assert_eq!(bar.drag(3), None);
        for y in 4..11 {
            let above = bar.drag(y).unwrap();
            assert_eq!(thumb(&mut bar, above, 100 + usize::from(y)), [y - 1, y]);
        }
        assert_eq!(bar.drag(50), Some(usize::MAX));
        assert!(bar.release() && !bar.release());

        // A click on the track puts the thumb there.
        thumb(&mut bar, 0, 100);
        assert!(bar.press(3, 8));
        let above = bar.drag(8).unwrap();
        assert_eq!(thumb(&mut bar, above, 100), [7, 8]);
    }
}
