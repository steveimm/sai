use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result};
use icu_normalizer::ComposingNormalizerBorrowed;
use regex::{Captures, Regex};
use serde_json::Value;

/// The hash of nothing.
pub const NO_HASH: u64 = 0xcbf2_9ce4_8422_2325;
/// The most names that `first_names` shows.
const MAX_NAMES: usize = 10;

/// The longest prefix of at most `limit` bytes that ends on a character boundary.
pub fn head_str(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit)]
}

/// The longest suffix of at most `limit` bytes that starts on a character boundary.
pub fn tail_str(text: &str, limit: usize) -> &str {
    &text[text.ceil_char_boundary(text.len().saturating_sub(limit))..]
}

/// The start of a long text, with `…` for what is missing.
pub fn clip(text: &str, limit: usize) -> String {
    let head = head_str(text, limit);
    if head.len() < text.len() { format!("{head}…") } else { text.into() }
}

/// Keeps the start and the end of a long text and says how much is missing between them.
pub fn middle_cut(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.into();
    }
    let (head, tail) = (head_str(text, limit / 2), tail_str(text, limit / 2));
    let omitted = text[head.len()..text.len() - tail.len()].chars().count();
    format!("{head}[{omitted} characters omitted]{tail}")
}

pub fn format_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3600, seconds / 60 % 60),
    }
}

/// A length of time without its seconds or minutes when they are zero.
pub fn format_interval(duration: Duration) -> String {
    let text = format_duration(duration);
    text.strip_suffix(" 0s").or(text.strip_suffix(" 0m")).unwrap_or(&text).into()
}

/// Durations of tool calls, where tenths of a second matter.
pub fn format_seconds(duration: Duration) -> String {
    if duration.as_secs() < 60 { format!("{:.1}s", duration.as_secs_f64()) } else { format_duration(duration) }
}

/// The form in which sessions store durations.
pub fn millis(duration: Duration) -> u64 {
    duration.as_millis() as u64
}

/// Estimates the tokens in a text, at 3.5 bytes per token.
pub fn tokens(bytes: usize) -> u64 {
    bytes as u64 * 2 / 7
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

pub fn format_cost(dollars: f64) -> String {
    if dollars < 0.005 { "<$0.01".into() } else { format!("${dollars:.2}") }
}

/// A number of tokens with its unit.
pub fn count_tokens(count: u64) -> String {
    format!("{} {}", format_tokens(count), if count == 1 { "token" } else { "tokens" })
}

/// A sentence as an explanation in a list, where it has no period at its end.
pub fn without_period(text: &str) -> &str {
    text.strip_suffix('.').filter(|rest| !rest.ends_with('.')).unwrap_or(text)
}

/// What a compaction has freed, if there is something to say.
pub fn count_freed(count: u64) -> String {
    if count == 0 { String::new() } else { format!("{} freed", count_tokens(count)) }
}

pub fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// Names for a sentence. Of many, only the first ones.
pub fn first_names(names: &[String]) -> String {
    let listed = names[..names.len().min(MAX_NAMES)].join(", ");
    match names.len().saturating_sub(MAX_NAMES) {
        0 => listed,
        more => format!("{listed} and {more} more"),
    }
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

/// An environment variable that the config names.
pub fn env_var(name: &str) -> Result<String> {
    let value = std::env::var(name).ok().filter(|value| !value.is_empty());
    value.with_context(|| format!("The environment variable {name} is not set."))
}

/// Replaces `${NAME}` by the environment variable, so that keys can stay out of the config file.
pub fn expand_env(text: &str) -> Result<String> {
    static VARIABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}").unwrap());
    let mut out = String::new();
    let mut end = 0;
    for found in VARIABLE.captures_iter(text) {
        let (whole, [name]) = found.extract();
        let start = found.get_match().start();
        out.push_str(&text[end..start]);
        out.push_str(&env_var(name)?);
        end = start + whole.len();
    }
    Ok(out + &text[end..])
}

/// Reads what another program wrote as JSON. JavaScript also writes half of a surrogate pair as an escape, which `serde_json` refuses.
pub fn parse_json(text: &str) -> serde_json::Result<Value> {
    // An escaped backslash, a whole pair, or a half.
    static ESCAPE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\\\\|\\u[dD][89abAB][[:xdigit:]]{2}\\u[dD][c-fC-F][[:xdigit:]]{2}|(?<half>\\u[dD][89a-fA-F][[:xdigit:]]{2})").unwrap()
    });
    let repaired = |escape: &Captures| if escape.name("half").is_some() { r"\ufffd".into() } else { escape[0].to_string() };
    serde_json::from_str(text).or_else(|_| serde_json::from_str(&ESCAPE.replace_all(text, repaired)))
}

/// Resolves a path the model or the user wrote against the working directory.
pub fn resolve(path: &str, cwd: &Path) -> PathBuf {
    cwd.join(expand_home(path)).components().collect()
}

/// The form to compare file names in. On macOS, é and Korean letters can be stored in parts, while keyboards and models write them as one.
pub fn composed(name: &str) -> Cow<'_, str> {
    ComposingNormalizerBorrowed::new_nfc().normalize(name)
}

/// Turns every kind of line end into a line feed. Command output keeps its carriage returns, which redraw a line, see `clean`.
pub fn unix_lines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Shortens the home directory to `~` for display.
pub fn display_path(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Text for the screen: `clean`, with tabs as spaces.
pub fn plain(text: &str) -> String {
    clean(text).replace('\t', "    ")
}

/// Removes escape sequences and control characters so tool output cannot move the cursor or change colors. Tabs stay.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    // Text after a carriage return or a backspace replaces what is there, as in progress bars and the bold text of man.
    let (mut line, mut cursor) = (0, 0);
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                let (before, after) = skip_escape(&mut chars);
                if after {
                    out.truncate(cursor);
                }
                if before {
                    out.drain(line..cursor);
                    cursor = line;
                }
            }
            '\r' => cursor = line,
            '\u{8}' => cursor -= out[line..cursor].chars().next_back().map_or(0, char::len_utf8),
            '\n' => {
                out.push(c);
                line = out.len();
                cursor = line;
            }
            c if c == '\t' || !c.is_control() => {
                out.truncate(cursor);
                out.push(c);
                cursor = out.len();
            }
            _ => {}
        }
    }
    out
}

/// Skips the rest of an escape sequence. Another escape character starts the next one, and one that was cut ends with its line.
/// Returns whether the sequence erases what is before the cursor in its line, and what follows it.
pub fn skip_escape(chars: &mut std::iter::Peekable<std::str::Chars>) -> (bool, bool) {
    match chars.next_if(|c| !['\u{1b}', '\n', '\r'].contains(c)) {
        Some('[') => {
            let mode = chars.peek().copied();
            while chars.next_if(|c| ('\u{20}'..='\u{3f}').contains(c)).is_some() {}
            return match chars.next_if(|c| ('\u{40}'..='\u{7e}').contains(c)) {
                Some('K') => (matches!(mode, Some('1' | '2')), mode != Some('1')),
                Some('J') => (false, true),
                _ => (false, false),
            };
        }
        Some(']' | 'P' | '_' | '^') => {
            while chars.next_if(|c| !['\u{7}', '\u{1b}', '\n', '\r'].contains(c)).is_some() {}
            match chars.peek() {
                Some('\u{7}') => drop(chars.next()),
                Some('\u{1b}') => {
                    let mut rest = (*chars).clone();
                    rest.next();
                    if rest.next_if_eq(&'\\').is_some() {
                        chars.next();
                        chars.next();
                    }
                }
                _ => {}
            }
        }
        Some('(' | ')') => drop(chars.next_if(|c| !c.is_control())),
        _ => {}
    }
    (false, false)
}

/// One line with runs of whitespace collapsed.
pub fn single_line(text: &str) -> String {
    plain(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// FNV-1a over some bytes, after others whose hash is `before`. The hashes of the standard library can change with its version.
pub fn hash(before: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(before, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3))
}

/// A random text that nobody can guess.
pub fn secret() -> std::io::Result<String> {
    use std::io::Read;
    let mut random = [0; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// A path or a name as in an address.
pub fn escape(path: &[u8]) -> String {
    let byte = |byte: &u8| match byte {
        b'/' | b'-' | b'_' | b'.' | b'~' => char::from(*byte).to_string(),
        byte if byte.is_ascii_alphanumeric() => char::from(*byte).to_string(),
        byte => format!("%{byte:02X}"),
    };
    path.iter().map(byte).collect()
}

/// Eight random hex digits.
pub fn new_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let random = std::hash::RandomState::new().build_hasher().finish();
    format!("{:08x}", random as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_output_keeps_tabs_and_loses_what_moves_the_cursor() {
        let output = "all:\r\n\t\u{1b}[1mcc\u{1b}[0m\n10%\r20%\r100%\n\u{1b}]0;title\u{7}done";
        assert_eq!(clean(output), "all:\n\tcc\n100%\ndone");
        assert_eq!(plain("\ta"), "    a");
        // A carriage return and a backspace only move the cursor. Bold and underlined text of man has backspaces.
        assert_eq!(clean("1%\r2%\r"), "2%");
        assert_eq!(clean("a\r\r\nb\r\r\n"), "a\nb\n");
        assert_eq!(clean("a\n50%\r\u{1b}[K"), "a\n");
        assert_eq!(clean("a\n50%\u{1b}[2K\r"), "a\n");
        assert_eq!(clean("a\n50%\u{1b}[1K\rb"), "a\nb");
        assert_eq!(clean("50%\r\u{1b}[?25h\n"), "50%\n");
        assert_eq!(clean("Read  5%\u{8}\u{8}\u{8}10%\u{8}\u{8}\u{8}\n"), "Read 10%\n");
        assert_eq!(clean("N\u{8}NO\u{8}O _\u{8}x\n\u{8}"), "NO x\n");
    }

    #[test]
    fn a_color_code_that_was_cut_takes_nothing_of_the_next_line() {
        // As with `git log --color | cut -c1-14`, at different places in the code.
        for code in ["\u{1b}", "\u{1b}[", "\u{1b}[3", "\u{1b}[1;3"] {
            for line_end in ["\n", "\r\n"] {
                let output = format!("\u{1b}[33mfix{code}{line_end}10 failed{code}{line_end}\u{1b}[33mdone\u{1b}[0m");
                assert_eq!(clean(&output), "fix\n10 failed\ndone", "{code:?}");
            }
        }
        assert_eq!(clean("\u{1b}[3é \u{1b}[?25lb"), "é b");
    }

    #[test]
    fn a_cut_osc_or_charset_escape_takes_nothing_of_the_next_line() {
        for code in ["\u{1b}]", "\u{1b}]8;;https://example.com", "\u{1b}P", "\u{1b}_", "\u{1b}^", "\u{1b}("] {
            let output = format!("fix{code}\nnext line");
            assert_eq!(clean(&output), "fix\nnext line", "{code:?}");
        }
        assert_eq!(clean("a\u{1b}]0;title\u{1b}[31mred\u{1b}[0m"), "ared");
        assert_eq!(clean("a\u{1b}(Bafter"), "aafter");
        assert_eq!(clean("a\u{1b}]0;title\u{1b}\\after"), "aafter");
    }

    #[test]
    fn a_file_keeps_its_lines_with_every_kind_of_line_end() {
        assert_eq!(clean(&unix_lines("a\r\nb\rc\r\r\nd\r")), "a\nb\nc\n\nd\n");
    }

    #[test]
    fn json_with_half_of_an_emoji_is_read() {
        let line = r#"["\ud83d hi", "\ud83d\ude00", "\\ud83d", "\ude00\ud83d\ude00", "\n"]"#;
        let expected = serde_json::json!(["\u{fffd} hi", "😀", "\\ud83d", "\u{fffd}😀", "\n"]);
        assert_eq!(parse_json(line).unwrap(), expected);
        assert!(parse_json("Not for programs").is_err());
    }

    #[test]
    fn only_complete_names_of_environment_variables_are_replaced() {
        let path = std::env::var("PATH").unwrap();
        assert_eq!(expand_env("a ${PATH}:${PATH} é").unwrap(), format!("a {path}:{path} é"));
        for text in ["$PATH", "${}", "${1A}", "${PATH", "${PATH:-x}"] {
            assert_eq!(expand_env(text).unwrap(), text);
        }
        assert_eq!(expand_env("Bearer ${SAI_UNSET}").unwrap_err().to_string(), "The environment variable SAI_UNSET is not set.");
    }
}
