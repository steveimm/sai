use std::sync::LazyLock;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::highlighting::{Color as Rgba, FontStyle, HighlightIterator, HighlightState, Highlighter as Painter, Theme};
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};
use two_face::theme::EmbeddedThemeName;

use super::theme::{bold, dim, theme};

const MAX_BYTES: usize = 512 * 1024;
const MAX_LINES: usize = 3000;
const MAX_LINE_BYTES: usize = 4096;

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
static DARK: LazyLock<Theme> = LazyLock::new(|| two_face::theme::extra().get(EmbeddedThemeName::CatppuccinMocha).clone());
static LIGHT: LazyLock<Theme> = LazyLock::new(|| two_face::theme::extra().get(EmbeddedThemeName::CatppuccinLatte).clone());
static DARK_PAINTER: LazyLock<Painter<'static>> = LazyLock::new(|| Painter::new(&DARK));
static LIGHT_PAINTER: LazyLock<Painter<'static>> = LazyLock::new(|| Painter::new(&LIGHT));

static DARK_SCOPES: LazyLock<MarkdownScopes> = LazyLock::new(|| MarkdownScopes::of(&DARK, &DARK_PAINTER));
static LIGHT_SCOPES: LazyLock<MarkdownScopes> = LazyLock::new(|| MarkdownScopes::of(&LIGHT, &LIGHT_PAINTER));

fn painter() -> &'static Painter<'static> {
    if theme().dark { &DARK_PAINTER } else { &LIGHT_PAINTER }
}

/// The text styles of Markdown, from the scopes that Codex uses.
#[derive(Clone, Copy)]
pub struct Markdown {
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
pub fn markdown() -> Markdown {
    let theme = theme();
    let scopes = if theme.dark { &*DARK_SCOPES } else { &*LIGHT_SCOPES };
    scopes.styles(theme.added_bg.is_some(), theme.accent)
}

/// The foregrounds of the Markdown scopes in one of the syntax themes.
struct MarkdownScopes {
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

impl MarkdownScopes {
    fn of(colors: &Theme, painter: &Painter<'_>) -> Self {
        // A scope with the foreground of the theme itself counts as none, as in `convert`.
        let foreground = |scopes: &[&str]| {
            scopes
                .iter()
                .filter_map(|scope| {
                    let scope = Scope::new(scope).ok()?;
                    painter.style_mod_for_stack(&[scope]).foreground
                })
                .find(|color| colors.settings.foreground != Some(*color))
        };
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

    /// The styles for the terminal, converted as the colors of code are.
    fn styles(&self, tints: bool, accent: Color) -> Markdown {
        let converted = |color: Option<Rgba>| {
            // Without tints, the theme has only the colors of the terminal.
            color.map(|color| if tints { Style::new().fg(Color::Rgb(color.r, color.g, color.b)) } else { nearest_ansi(color) })
        };
        let foreground = |color: Option<Rgba>| converted(color).unwrap_or_default();
        let heading = |color: Option<Rgba>, modifiers: Modifier| foreground(color).add_modifier(modifiers);
        Markdown {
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
            code: converted(self.code).unwrap_or_else(|| Style::new().fg(accent)),
            bullet: foreground(self.bullet),
            number: Style::new().fg(Color::LightBlue).patch(foreground(self.numbered)),
            link: Style::new().fg(accent).patch(foreground(self.link)).add_modifier(Modifier::UNDERLINED),
            quote: Style::new().fg(Color::Green).patch(foreground(self.quote)),
            table_head: converted(self.table_head.or(self.bold)).unwrap_or_default().add_modifier(Modifier::BOLD),
        }
    }
}

/// Loads the syntax set and the theme, which would otherwise delay the first code block.
pub fn warm() {
    LazyLock::force(&SYNTAXES);
    painter();
}

/// Colors code, or returns None when the language is unknown or the code is too large.
pub fn highlight(code: &str, language: &str) -> Option<Vec<Line<'static>>> {
    if code.len() > MAX_BYTES || code.lines().count() > MAX_LINES {
        return None;
    }
    let mut highlighter = Highlighter::new(language);
    highlighter.state.as_ref()?;
    Some(code.lines().map(|line| highlighter.line(line)).collect())
}

/// The language token of a file name, its extension or the whole name for files such as `Makefile`.
pub fn language_of(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => extension,
        _ => name,
    }
}

/// Colors code line by line, so code that is still growing only pays for its new lines.
#[derive(Clone)]
pub struct Highlighter {
    /// None for unknown languages, which stay plain.
    state: Option<(ParseState, HighlightState)>,
    lines: usize,
}

impl Highlighter {
    pub fn new(language: &str) -> Self {
        let state = syntax(language).map(|syntax| (ParseState::new(syntax), HighlightState::new(painter(), ScopeStack::new())));
        Self { state, lines: 0 }
    }

    /// Colors the next line, given without its line break. Lines over the limits stay plain.
    pub fn line(&mut self, text: &str) -> Line<'static> {
        self.lines += 1;
        self.colored(text).unwrap_or_else(|| Line::from(text.to_string()))
    }

    fn colored(&mut self, text: &str) -> Option<Line<'static>> {
        if text.len() > MAX_LINE_BYTES || self.lines > MAX_LINES {
            return None;
        }
        let (parser, state) = self.state.as_mut()?;
        let source = format!("{text}\n");
        let operations = parser.parse_line(&source, &SYNTAXES).ok()?;
        let spans = HighlightIterator::new(state, &operations, &source, painter())
            .map(|(style, part)| (style, part.trim_end_matches('\n')))
            .filter(|(_, part)| !part.is_empty())
            .map(|(style, part)| Span::styled(part.to_string(), convert(style)));
        Some(Line::from(spans.collect::<Vec<_>>()))
    }
}

fn syntax(language: &str) -> Option<&'static SyntaxReference> {
    let language = language.to_ascii_lowercase();
    let token = match language.as_str() {
        "" | "text" | "txt" | "plain" | "plaintext" => return None,
        "shell" | "console" | "shell-session" | "shellscript" => "bash",
        "jsonc" | "json5" | "jsonl" => "json",
        "mjs" | "cjs" | "node" => "js",
        "mts" | "cts" => "ts",
        "golang" => "go",
        "csharp" => "cs",
        "docker" => "dockerfile",
        "make" => "makefile",
        "python3" => "py",
        other => other,
    };
    SYNTAXES.find_syntax_by_token(token)
}

fn convert(style: syntect::highlighting::Style) -> Style {
    let base = if style.font_style.contains(FontStyle::BOLD) { bold() } else { Style::new() };
    let color = style.foreground;
    let colors = if theme().dark { &DARK } else { &LIGHT };
    if colors.settings.foreground == Some(color) {
        return base;
    }
    // Without tints, the theme has only the colors of the terminal.
    if theme().added_bg.is_some() { base.fg(Color::Rgb(color.r, color.g, color.b)) } else { base.patch(nearest_ansi(color)) }
}

/// Maps a theme color by its hue to one of the 16 terminal colors. Grays, used for comments and punctuation, become dim.
fn nearest_ansi(color: Rgba) -> Style {
    let [r, g, b] = [color.r, color.g, color.b].map(f32::from);
    let max = r.max(g).max(b);
    let range = max - r.min(g).min(b);
    if range < 0.25 * max {
        return dim();
    }
    let hue = if max == r {
        (60.0 * (g - b) / range).rem_euclid(360.0)
    } else if max == g {
        60.0 * (b - r) / range + 120.0
    } else {
        60.0 * (r - g) / range + 240.0
    };
    Style::new().fg(match hue as u16 {
        15..75 => Color::Yellow,
        75..165 => Color::Green,
        165..205 => Color::Cyan,
        205..250 => Color::Blue,
        250..335 => Color::Magenta,
        _ => Color::Red,
    })
}
