use std::time::{Duration, Instant};

pub const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// The last press of the mouse button on a text.
#[derive(Debug, Clone, Copy)]
pub struct Click<P> {
    pub time: Instant,
    /// Where the pointer was on screen.
    pub place: (u16, u16),
    /// Where this is in the text.
    pub point: P,
    /// 2 for a double click and 3 for a triple click.
    pub count: u8,
}

impl<P> Click<P> {
    /// A press that counts together with the last one.
    pub fn after(last: Option<Self>, place: (u16, u16), point: P) -> Self {
        let last = last.filter(|last| last.is_followed_by(place));
        Self { time: Instant::now(), place, point, count: last.map_or(1, |last| last.count % 3 + 1) }
    }

    pub fn is_recent(&self) -> bool {
        self.time.elapsed() < DOUBLE_CLICK
    }

    pub fn is_followed_by(&self, place: (u16, u16)) -> bool {
        self.place == place && self.is_recent()
    }

    /// Whether a drag to this place selects. While the pointer stays, a selected word or line does too, also when new text moves the rows.
    pub fn selects_to(&self, place: (u16, u16), has_selection: bool) -> bool {
        self.place != place || (self.count == 1 && has_selection)
    }
}
