use std::collections::HashSet;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};

use crate::text::middle_cut;

/// Longer unchanged text of a line is cut, so that it does not hide the change next to it. One line can hold a whole file.
const MAX_CONTEXT: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Added,
    Removed,
    Context,
    /// Skipped lines between two hunks. It has no number and no text.
    Gap,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: Kind,
    /// Line in the old file for removed lines, in the new file for the others.
    pub number: usize,
    pub text: String,
}

/// Compares two texts by line and keeps `context` unchanged lines around each change.
pub fn diff(old: &str, new: &str, context: usize) -> Vec<DiffLine> {
    let changes = TextDiff::configure().timeout(Duration::from_millis(500)).diff_lines(old, new);
    let (old_lines, new_lines): (HashSet<&str>, HashSet<&str>) = (changes.iter_old_slices().collect(), changes.iter_new_slices().collect());
    let mut lines = Vec::new();
    for hunk in changes.grouped_ops(context) {
        if !lines.is_empty() {
            lines.push(DiffLine { kind: Kind::Gap, number: 0, text: String::new() });
        }
        for change in hunk.iter().flat_map(|op| changes.iter_changes(op)) {
            let line = change.value();
            let (kind, index, note) = match change.tag() {
                ChangeTag::Delete => (Kind::Removed, change.old_index(), note(line, &new_lines)),
                ChangeTag::Insert => (Kind::Added, change.new_index(), note(line, &old_lines)),
                ChangeTag::Equal => (Kind::Context, change.new_index(), ""),
            };
            let text = line.trim_end_matches(['\r', '\n']);
            let text = if kind == Kind::Context { middle_cut(text, MAX_CONTEXT) } else { text.to_string() + note };
            lines.push(DiffLine { kind, number: index.map_or(0, |index| index + 1), text });
        }
    }
    lines
}

/// Cuts what is long in a text that stays the same. All lines remain, so that their numbers are right.
pub fn cut_unchanged(text: &str) -> String {
    // The mark of the cut needs room, or `diff` cuts the line once more.
    let limit = MAX_CONTEXT - 50;
    text.split_inclusive(['\r', '\n']).map(|line| middle_cut(line, limit)).collect()
}

/// Says how a line ends when the other version has the same line with another end, because they would look the same.
fn note(line: &str, other: &HashSet<&str>) -> &'static str {
    let text = line.trim_end_matches(['\r', '\n']);
    let has = |end: &str| other.contains(format!("{text}{end}").as_str());
    match &line[text.len()..] {
        "\r\n" if has("\n") => " (Windows line ending)",
        "\r" if has("\n") || has("\r\n") => " (old Mac line ending)",
        "" if has("\n") || has("\r\n") || has("\r") => " (no line break at the end)",
        _ => "",
    }
}

/// The number of added and removed lines.
pub fn counts(lines: &[DiffLine]) -> (usize, usize) {
    let count = |kind| lines.iter().filter(|line| line.kind == kind).count();
    (count(Kind::Added), count(Kind::Removed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_lines_by_the_file_they_belong_to() {
        let old: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        let new = old.replace("line 3\n", "new a\nnew b\n").replace("line 25\n", "");
        let lines = diff(&old, &new, 1);
        let found: Vec<_> = lines.iter().map(|line| (line.kind, line.number, line.text.as_str())).collect();
        assert_eq!(
            found,
            [
                (Kind::Context, 2, "line 2"),
                (Kind::Removed, 3, "line 3"),
                (Kind::Added, 3, "new a"),
                (Kind::Added, 4, "new b"),
                (Kind::Context, 5, "line 4"),
                (Kind::Gap, 0, ""),
                (Kind::Context, 25, "line 24"),
                (Kind::Removed, 25, "line 25"),
                (Kind::Context, 26, "line 26"),
            ]
        );
        assert_eq!(counts(&lines), (2, 2));
    }

    #[test]
    fn lines_that_differ_only_in_their_end_say_so() {
        let shown = |old: &str, new: &str| diff(old, new, 0).into_iter().map(|line| line.text).collect::<Vec<_>>();
        assert_eq!(shown("a\r\nb\r\n", "a\nc\n"), ["a (Windows line ending)", "b", "a", "c"]);
        assert_eq!(shown("a\rb\r", "a\nb\r\n"), ["a (old Mac line ending)", "b (old Mac line ending)", "a", "b"]);
        assert_eq!(shown("a\r\nb\r\n", "a\r\nb"), ["b", "b (no line break at the end)"]);
        assert_eq!(shown("a\r", "a"), ["a", "a (no line break at the end)"]);
        assert_eq!(shown("a", "a\nb"), ["a (no line break at the end)", "a", "b"]);
        assert_eq!(shown("a\r\nb", "c\r\nd"), ["a", "b", "c", "d"]);
    }
}
