use std::sync::LazyLock;

use ratatui::style::{Color, Modifier, Style};
use syntect::highlighting::Color as Rgba;

use crate::tui::highlight::{scope_foreground, theme_color};
use crate::tui::theme::theme;

/// The foregrounds of the Markdown scopes in one of the syntax themes.
struct Scopes {
    heading: [Option<Rgba>; 6],
    bold: Option<Rgba>,
    italic: Option<Rgba>,
    code: Option<Rgba>,
    bullet: Option<Rgba>,
    numbered: Option<Rgba>,
    link: Option<Rgba>,
    quote: Option<Rgba>,
    table_head: Option<Rgba>,
}

static DARK_SCOPES: LazyLock<Scopes> = LazyLock::new(|| Scopes::of(true));
static LIGHT_SCOPES: LazyLock<Scopes> = LazyLock::new(|| Scopes::of(false));

impl Scopes {
    fn of(dark: bool) -> Self {
        let foreground = |scopes: &[&str]| scope_foreground(dark, scopes);
        let heading = |level: u8| {
            let numbered = format!("markup.heading.{level}.markdown");
            foreground(&[&numbered, "markup.heading.markdown"])
        };
        Self {
            heading: [heading(1), heading(2), heading(3), heading(4), heading(5), heading(6)],
            bold: foreground(&["markup.bold.markdown"]),
            italic: foreground(&["markup.italic.markdown"]),
            code: foreground(&["markup.inline.raw.string.markdown", "markup.raw.inline.markdown"]),
            bullet: foreground(&["markup.list.unnumbered.markdown", "markup.list.bullet.markdown"]),
            numbered: foreground(&["markup.list.numbered.markdown"]),
            link: foreground(&["markup.underline.link.markdown"]),
            quote: foreground(&["markup.quote.markdown"]),
            table_head: foreground(&["entity.name.type", "support.type", "variable"]),
        }
    }

    /// The styles for the terminal. Only the color of the conversion is taken, so that a gray with 16
    /// colors falls back to the color of the element, and no dim leaks into a quote.
    fn styles(&self, accent: Color, tints: bool) -> Styles {
        let color = |scopes: Option<Rgba>| scopes.and_then(|color| theme_color(color, tints).fg);
        let foreground = |scopes: Option<Rgba>| color(scopes).map_or_else(Style::new, |color| Style::new().fg(color));
        let heading = |scopes: Option<Rgba>, modifiers: Modifier| foreground(scopes).add_modifier(modifiers);
        Styles {
            heading: [
                heading(self.heading[0], Modifier::BOLD | Modifier::UNDERLINED),
                heading(self.heading[1], Modifier::BOLD),
                heading(self.heading[2], Modifier::BOLD | Modifier::ITALIC),
                heading(self.heading[3], Modifier::ITALIC),
                heading(self.heading[4], Modifier::ITALIC),
                heading(self.heading[5], Modifier::ITALIC),
            ],
            bold: foreground(self.bold).add_modifier(Modifier::BOLD),
            italic: foreground(self.italic).add_modifier(Modifier::ITALIC),
            code: Style::new().fg(color(self.code).unwrap_or(accent)),
            bullet: foreground(self.bullet),
            number: Style::new().fg(Color::LightBlue).patch(foreground(self.numbered)),
            link: Style::new().fg(accent).patch(foreground(self.link)).add_modifier(Modifier::UNDERLINED),
            quote: Style::new().fg(Color::Green).patch(foreground(self.quote)),
            table_head: color(self.table_head.or(self.bold))
                .map_or_else(|| Style::new().add_modifier(Modifier::BOLD), |color| Style::new().fg(color).add_modifier(Modifier::BOLD)),
        }
    }
}

/// The text styles of Markdown, from the scopes that Codex uses.
#[derive(Clone, Copy)]
pub struct Styles {
    /// H1 to H6.
    pub heading: [Style; 6],
    pub bold: Style,
    pub italic: Style,
    /// Inline code, with the accent color as its fallback.
    pub code: Style,
    /// The bullet of an unordered list, and the markers of its task items.
    pub bullet: Style,
    /// The number of an ordered list.
    pub number: Style,
    /// Links and bare addresses.
    pub link: Style,
    /// Block quotes, for their bar and their text.
    pub quote: Style,
    /// The header row of a table.
    pub table_head: Style,
}

/// The Markdown styles of the theme of the terminal. The scopes are looked up once per theme.
pub fn styles() -> Styles {
    let theme = theme();
    let scopes = if theme.dark { &*DARK_SCOPES } else { &*LIGHT_SCOPES };
    scopes.styles(theme.accent, theme.added_bg.is_some())
}
