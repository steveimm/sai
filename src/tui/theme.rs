use std::sync::OnceLock;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

type Rgb = (u8, u8, u8);

/// Colors derived once from the terminal's own background, so sai fits light and dark terminals.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub accent: Color,
    pub code: Color,
    /// The folder and the cost in the status line.
    pub folder: Color,
    pub cost: Color,
    pub skill: Color,
    /// Background of the input box and of dialogs.
    pub input_bg: Option<Color>,
    /// Background of submitted prompts.
    pub prompt_bg: Option<Color>,
    pub added_bg: Option<Color>,
    pub removed_bg: Option<Color>,
    /// The start, the middle and the end of the color of the logo.
    logo: Option<[Rgb; 3]>,
}

static THEME: OnceLock<Theme> = OnceLock::new();

fn blend(top: Rgb, bottom: Rgb, alpha: f32) -> Color {
    let mix = |a: u8, b: u8| (f32::from(a) * alpha + f32::from(b) * (1.0 - alpha)).round() as u8;
    Color::Rgb(mix(top.0, bottom.0), mix(top.1, bottom.1), mix(top.2, bottom.2))
}

impl Theme {
    pub fn new(background: Option<Rgb>, truecolor: bool) -> Self {
        let luma = |(r, g, b): Rgb| 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
        let dark = background.is_none_or(|color| luma(color) <= 128.0);
        // With an unknown background, only the colors of the terminal are certain to be readable.
        let Some(background) = background.filter(|_| truecolor) else {
            return Self {
                dark,
                accent: Color::Cyan,
                code: Color::Cyan,
                folder: Color::Cyan,
                cost: Color::Magenta,
                skill: Color::Magenta,
                input_bg: None,
                prompt_bg: None,
                added_bg: None,
                removed_bg: None,
                logo: None,
            };
        };

        let tint = |on_dark: f32, on_light: f32| {
            Some(if dark { blend((255, 255, 255), background, on_dark) } else { blend((0, 0, 0), background, on_light) })
        };
        let rgb = |on_dark: Rgb, on_light: Rgb| {
            let (r, g, b) = if dark { on_dark } else { on_light };
            Color::Rgb(r, g, b)
        };
        let violet = rgb((190, 160, 250), (124, 58, 237));
        Self {
            dark,
            accent: rgb((99, 168, 248), (28, 100, 200)),
            code: rgb((137, 190, 250), (28, 100, 200)),
            folder: rgb((94, 200, 190), (15, 118, 110)),
            cost: violet,
            skill: violet,
            input_bg: tint(0.10, 0.05),
            prompt_bg: tint(0.14, 0.07),
            added_bg: Some(rgb((33, 58, 43), (218, 251, 225))),
            removed_bg: Some(rgb((74, 34, 29), (255, 235, 233))),
            logo: Some(if dark {
                [(219, 234, 254), (99, 168, 248), (59, 130, 246)]
            } else {
                [(96, 165, 250), (37, 99, 235), (30, 64, 175)]
            }),
        }
    }

    /// The color of the logo at a place from 0 to 1.
    pub fn logo(&self, at: f32) -> Color {
        let Some([start, middle, end]) = self.logo else { return self.accent };
        if at < 0.5 { blend(middle, start, at * 2.0) } else { blend(end, middle, at * 2.0 - 1.0) }
    }

    pub fn install(self) {
        let _ = THEME.set(self);
    }
}

pub fn theme() -> &'static Theme {
    THEME.get_or_init(|| Theme::new(None, false))
}

pub fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

/// Secondary text, hint actions, dividers and waiting items.
pub fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

/// Dialog titles, list cursors and running items.
pub fn accent() -> Style {
    Style::new().fg(theme().accent)
}

pub fn success() -> Style {
    Style::new().fg(Color::Green)
}

pub fn error() -> Style {
    Style::new().fg(Color::Red)
}

pub fn warning() -> Style {
    Style::new().fg(Color::Yellow)
}

/// How urgent it is that something runs out, from the percentage that is used up.
pub fn urgency(percent: u64) -> Style {
    match percent {
        0..50 => success(),
        50..80 => warning(),
        _ => error(),
    }
}

/// A key and what it does. The only way hints are drawn: bold key, dim action.
pub fn hint(key: &str, action: &str) -> [Span<'static>; 2] {
    [Span::styled(key.to_string(), bold()), Span::styled(format!(" {action}"), dim())]
}

pub fn hints<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Line<'static> {
    let mut spans = Vec::new();
    for (key, action) in pairs {
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", dim()));
        }
        spans.extend(hint(key, action));
    }
    Line::from(spans)
}

/// `alt` is named `option` on macOS keyboards.
pub const ALT: &str = if cfg!(target_os = "macos") { "option" } else { "alt" };

/// The keys that take back the queued messages. VS Code uses alt+↑ itself, and Konsole uses shift+←.
pub const EDIT_KEYS: &str = if cfg!(target_os = "macos") { "shift+←/option+↑" } else { "shift+←/alt+↑" };

/// The keys that go between answers. On macOS, ctrl+↑ belongs to the system.
pub const ANSWER_KEYS: &str = if cfg!(target_os = "macos") { "ctrl+option+↑/↓" } else { "ctrl+↑/↓" };

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_background_gets_tints() {
        let tints = |theme: Theme| [theme.input_bg, theme.prompt_bg, theme.added_bg, theme.removed_bg].map(|tint| tint.is_some());
        assert_eq!(tints(Theme::new(Some((255, 255, 255)), true)), [true; 4]);
        assert_eq!(tints(Theme::new(None, true)), [false; 4]);
    }
}
