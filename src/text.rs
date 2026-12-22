use std::path::{Path, PathBuf};
use std::time::Duration;

/// The longest prefix of at most `limit` bytes that ends on a character boundary.
pub fn head_str(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit)]
}

/// The longest suffix of at most `limit` bytes that starts on a character boundary.
pub fn tail_str(text: &str, limit: usize) -> &str {
    &text[text.ceil_char_boundary(text.len().saturating_sub(limit))..]
}

pub fn format_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3600, seconds / 60 % 60),
    }
}

/// Durations of tool calls, where tenths of a second matter.
pub fn format_seconds(duration: Duration) -> String {
    if duration.as_secs() < 60 { format!("{:.1}s", duration.as_secs_f64()) } else { format_duration(duration) }
}

pub fn format_tokens(count: u64) -> String {
    let scaled = |unit: f64, suffix: &str| {
        let value = (count as f64 / unit * 10.0).round() / 10.0;
        if value < 10.0 { format!("{value:.1}{suffix}") } else { format!("{value:.0}{suffix}") }
    };
    match count {
        0..1000 => count.to_string(),
        1000..999_500 => scaled(1e3, "k"),
        _ => scaled(1e6, "M"),
    }
}

pub fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

pub fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some("") => home(),
        Some(rest) if rest.starts_with('/') => home().join(&rest[1..]),
        _ => PathBuf::from(path),
    }
}

/// Resolves a path the model or the user wrote against the working directory.
pub fn resolve(path: &str, cwd: &Path) -> PathBuf {
    cwd.join(expand_home(path))
}

/// Shortens the home directory to `~` for display.
pub fn display_path(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Removes escape sequences and control characters so tool output cannot move the cursor or change colors.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => skip_escape(&mut chars),
            '\r' if chars.peek() == Some(&'\n') => {}
            // A lone carriage return redraws the line, as progress bars do.
            '\r' => out.truncate(out.rfind('\n').map_or(0, |index| index + 1)),
            '\t' => out.push_str("    "),
            '\n' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn skip_escape(chars: &mut std::iter::Peekable<std::str::Chars>) {
    match chars.next() {
        Some('[') => while chars.next().is_some_and(|c| !('\u{40}'..='\u{7e}').contains(&c)) {},
        Some(']' | 'P' | '_' | '^') => {
            while let Some(c) = chars.next() {
                if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                    break;
                }
            }
        }
        Some('(' | ')') => drop(chars.next()),
        _ => {}
    }
}

/// One line with runs of whitespace collapsed.
pub fn single_line(text: &str) -> String {
    plain(text).split_whitespace().collect::<Vec<_>>().join(" ")
}
