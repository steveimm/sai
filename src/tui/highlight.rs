use std::sync::LazyLock;

use ratatui::style::{Color, Style};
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

fn painter() -> &'static Painter<'static> {
    if theme().dark { &DARK_PAINTER } else { &LIGHT_PAINTER }
}

/// The foreground of the first of these scopes that has one, in one of the two syntax themes.
pub(super) fn scope_foreground(dark: bool, scopes: &[&str]) -> Option<Rgba> {
    let painter = if dark { &*DARK_PAINTER } else { &*LIGHT_PAINTER };
    scopes
        .iter()
        .filter_map(|scope| {
            let scope = Scope::new(scope).ok()?;
            painter.style_mod_for_stack(&[scope]).foreground
        })
        .next()
}

/// The color of the theme for the terminal: RGB when it has tints, otherwise the nearest of the 16 colors.
pub(super) fn theme_color(color: Rgba, tints: bool) -> Style {
    // Without tints, the theme has only the colors of the terminal.
    if tints { Style::new().fg(Color::Rgb(color.r, color.g, color.b)) } else { nearest_ansi(color) }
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
    let theme = theme();
    let colors = if theme.dark { &DARK } else { &LIGHT };
    if colors.settings.foreground == Some(style.foreground) {
        return base;
    }
    base.patch(theme_color(style.foreground, theme.added_bg.is_some()))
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
