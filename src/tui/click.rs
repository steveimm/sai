use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

use crate::tui::row::width;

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

/// Only the key and action pairs that the interface drew can act as buttons.
#[derive(Debug, Clone, Default)]
pub struct Hints(Vec<(Rect, KeyEvent)>);

impl Hints {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The space between two hints and a cut hint do nothing.
    pub fn add<'a>(&mut self, area: Rect, pairs: impl IntoIterator<Item = (&'a str, &'a str)>) {
        if area.is_empty() {
            return;
        }

        let mut pairs = pairs.into_iter().peekable();
        let mut left = 0;
        while let Some((key, action)) = pairs.next() {
            let end = left + width(key) + 1 + width(action);
            let room = usize::from(area.width);
            if end > room || (end == room && pairs.peek().is_some()) {
                break;
            }

            let mut put = |from: usize, to: usize, key: KeyEvent| {
                self.0.push((Rect::new(area.x + from as u16, area.y, (to - from) as u16, 1), key));
            };
            if let Some((first, _)) = key.split_once('/')
                && let Some((up, down)) = directions(key)
            {
                let split = left + width(first);
                put(left, split, up);
                put(split + 1, end, down);
            } else if let Some(key) = key_event(key) {
                put(left, end, key);
            }
            left = end + width(" · ");
        }
    }

    pub fn at(&self, at: (u16, u16)) -> Option<KeyEvent> {
        self.0.iter().find(|(area, _)| area.contains(at.into())).map(|(_, key)| *key)
    }
}

/// Moving the selection or scrolling can take several quick clicks.
pub fn is_step(key: KeyEvent) -> bool {
    matches!(
        key.code,
        KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right | KeyCode::PageUp | KeyCode::PageDown | KeyCode::Char('+' | '-')
    )
}

fn directions(key: &str) -> Option<(KeyEvent, KeyEvent)> {
    let (first, second) = match key {
        "↑/↓" => (KeyCode::Up, KeyCode::Down),
        "←/→" => (KeyCode::Left, KeyCode::Right),
        "pgup/pgdn" => (KeyCode::PageUp, KeyCode::PageDown),
        "+/-" => (KeyCode::Char('+'), KeyCode::Char('-')),
        "shift+↑/↓" => {
            return Some((KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT), KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT)));
        }
        _ => return None,
    };
    Some((first.into(), second.into()))
}

fn key_event(key: &str) -> Option<KeyEvent> {
    let code = match key {
        "esc" | "esc again" => KeyCode::Esc,
        "enter" => KeyCode::Enter,
        "tab" => KeyCode::Tab,
        "space" => KeyCode::Char(' '),
        "a" | "x" | "r" => KeyCode::Char(key.chars().next()?),
        "alt+s" | "option+s" => return Some(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::ALT)),
        "alt+↑" | "option+↑" => return Some(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT)),
        "ctrl+c" | "ctrl+c again" | "ctrl+d" | "ctrl+x" => {
            return Some(KeyEvent::new(KeyCode::Char(key.strip_prefix("ctrl+")?.chars().next()?), KeyModifiers::CONTROL));
        }
        _ => return None,
    };
    Some(code.into())
}
