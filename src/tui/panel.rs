use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::Modifier;
use ratatui::text::Line;

use crate::tui::app::App;
use crate::tui::theme::{accent, bold, dim};
use crate::tui::transcript::Transcript;

/// Narrower windows have no room for two columns.
pub const SPLIT_WIDTH: u16 = 90;
/// What the panel and the conversation keep at least.
const MIN_WIDTHS: (u16, u16) = (30, 40);
/// The part of the window that the panel takes until the user drags its line.
const SHARE: f32 = 0.4;

/// The column on the right with the pinned message.
#[derive(Default)]
pub struct Panel {
    /// The pinned message and its entry.
    pub pin: Option<(usize, Transcript)>,

    /// Where the parts were in the last frame. Empty when they were not drawn.
    area: Rect,
    line: Rect,
    close: Rect,
    pointer: Position,
    /// Set while the line is dragged: how far right of it the drag began.
    resizing: Option<u16>,
}

impl Panel {
    pub fn contains(&self, at: (u16, u16)) -> bool {
        self.area.contains(at.into())
    }

    /// Moves the pointer. Returns whether something looks different because of that.
    pub fn point(&mut self, at: (u16, u16)) -> bool {
        let is_over = |panel: &Self| (panel.close.contains(panel.pointer), panel.line.contains(panel.pointer));
        let before = is_over(self);
        self.pointer = at.into();
        before != is_over(self)
    }
}

/// The width of the panel at a share of the window, with room for both sides.
fn width_at(share: f32, window: u16) -> u16 {
    let (panel, conversation) = MIN_WIDTHS;
    let most = window.saturating_sub(conversation).max(panel);
    ((share * f32::from(window)).round() as u16).clamp(panel, most)
}

impl App {
    /// What the panel shows, also while the window is too narrow for it.
    pub fn panel_transcript(&mut self) -> Option<&mut Transcript> {
        self.panel.pin.as_mut().map(|(_, pin)| pin)
    }

    /// Draws the panel and returns the room that is left for the conversation.
    pub fn draw_panel(&mut self, frame: &mut Frame, area: Rect) -> Rect {
        (self.panel.area, self.panel.line, self.panel.close) = Default::default();
        if self.panel.pin.is_none() || area.width < SPLIT_WIDTH || area.height <= 2 {
            return area;
        }
        let width = width_at(self.shared.state.read().unwrap().panel.unwrap_or(SHARE), area.width);
        let panel = &mut self.panel;
        panel.area = Rect { x: area.right() - width, width, ..area };
        // The empty column next to the line belongs to it, because one column is hard to hit.
        panel.line = Rect { width: 2, ..panel.area };
        let inner = Rect { x: panel.area.x + 2, width: width - 2, ..area };
        panel.close = Rect { x: inner.right() - 3, width: 3, height: 1, ..inner };

        let buffer = frame.buffer_mut();
        let is_held = panel.resizing.is_some() || panel.line.contains(panel.pointer);
        for y in area.y..area.bottom() {
            buffer.set_string(panel.area.x, y, "│", if is_held { accent() } else { dim() });
        }
        buffer.set_line(inner.x, inner.y, &Line::styled("Pinned", accent().patch(bold())), inner.width);
        let close = if panel.close.contains(panel.pointer) { accent().add_modifier(Modifier::REVERSED) } else { bold() };
        buffer.set_string(panel.close.x, panel.close.y, " x ", close);

        let body = Rect { y: inner.y + 2, height: inner.height - 2, ..inner };
        if let Some((_, pin)) = &mut panel.pin {
            pin.draw(buffer, body);
        }
        // One column stays empty in front of the line.
        Rect { width: area.width - width - 1, ..area }
    }

    /// Handles a click on the frame of the panel. Returns whether it was one.
    pub fn press_panel(&mut self, at: (u16, u16)) -> bool {
        if self.panel.close.contains(at.into()) {
            self.unpin();
        } else if self.panel.line.contains(at.into()) {
            self.panel.resizing = Some(at.0 - self.panel.line.x);
        } else {
            return false;
        }
        true
    }

    /// Moves the line to the pointer. Returns false when the drag began somewhere else.
    pub fn drag_panel(&mut self, x: u16) -> bool {
        let Some(offset) = self.panel.resizing else { return false };
        let window = self.panel.area.right();
        if window > 0 {
            let width = width_at(f32::from((window + offset).saturating_sub(x)) / f32::from(window), window);
            self.shared.state.write().unwrap().panel = Some(f32::from(width) / f32::from(window));
        }
        true
    }

    /// Ends the drag of the line and keeps the width for later sessions.
    pub fn release_panel(&mut self) -> bool {
        let was_resizing = self.panel.resizing.take().is_some();
        let share = self.shared.state.read().unwrap().panel;
        if was_resizing {
            self.save(|state| state.panel = share);
        }
        was_resizing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_stay_usable_at_every_width() {
        for window in SPLIT_WIDTH..=250 {
            for share in [0.0, 0.2, SHARE, 0.9, 1.0, f32::NAN, -1.0, f32::INFINITY] {
                let width = width_at(share, window);
                assert!(width >= MIN_WIDTHS.0 && window - width >= MIN_WIDTHS.1, "{width} of {window}");
                // A width that was dragged is the same after a restart.
                assert_eq!(width_at(f32::from(width) / f32::from(window), window), width);
            }
        }
    }
}
