use std::time::Duration;

use serde::{Deserialize, Serialize};
use similar::{ChangeTag, TextDiff};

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
    let mut lines = Vec::new();
    for hunk in changes.grouped_ops(context) {
        if !lines.is_empty() {
            lines.push(DiffLine { kind: Kind::Gap, number: 0, text: String::new() });
        }
        for change in hunk.iter().flat_map(|op| changes.iter_changes(op)) {
            let (kind, index) = match change.tag() {
                ChangeTag::Delete => (Kind::Removed, change.old_index()),
                ChangeTag::Insert => (Kind::Added, change.new_index()),
                ChangeTag::Equal => (Kind::Context, change.new_index()),
            };
            let text = change.value().trim_end_matches(['\r', '\n']).to_string();
            lines.push(DiffLine { kind, number: index.map_or(0, |index| index + 1), text });
        }
    }
    lines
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
}
