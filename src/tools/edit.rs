use std::fs;
use std::ops::Range;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Change, regular_file, tool};
use crate::diff::{DiffLine, cut_unchanged, diff};
use crate::text::resolve;

/// The search needs up to 19 times the size of the file in memory.
const MAX_FILE_BYTES: u64 = 20_000_000;

#[derive(Deserialize)]
struct Args {
    path: String,
    edits: Vec<Edit>,
}

#[derive(Deserialize)]
struct Edit {
    #[serde(alias = "oldText", alias = "old_string", alias = "old_str")]
    old_text: String,
    #[serde(alias = "newText", alias = "new_string", alias = "new_str")]
    new_text: String,
}

pub fn definition() -> Value {
    tool(
        "edit",
        "Replace exact text in one file. Put several changes to the same file into one call. \
         Each old_text must occur exactly once in the original file, and changes must not overlap. \
         Keep old_text as short as possible while still unique.",
        json!({
            "path": { "type": "string", "description": "File path, relative or absolute." },
            "edits": {
                "type": "array",
                "description": "Replacements, all matched against the original file.",
                "items": {
                    "type": "object",
                    "properties": {
                        "old_text": { "type": "string", "description": "Text to replace, including its whitespace." },
                        "new_text": { "type": "string", "description": "Replacement text." },
                    },
                    "required": ["old_text", "new_text"],
                },
            },
        }),
        &["path", "edits"],
    )
}

/// Accepts the shapes models produce by mistake: one edit without a list, or at the top level.
fn repair(mut args: Value) -> Value {
    if args["edits"].is_object() {
        args["edits"] = json!([args["edits"]]);
    }
    if args["edits"].is_null() && args.is_object() {
        args["edits"] = json!([args.clone()]);
    }
    args
}

pub fn plan(args: Value, cwd: &Path) -> Result<Change> {
    let args: Args = super::parse("edit", repair(args))?;
    let path = resolve(&args.path, cwd);
    if regular_file(&path, &args.path)?.len() > MAX_FILE_BYTES {
        bail!("{} is larger than 20 MB. Change it with a command, such as sed.", args.path);
    }
    let original = fs::read_to_string(&path).with_context(|| format!("Cannot read {}", args.path))?;
    let (content, diff) = apply(&original, &args.edits, &args.path)?;
    Ok(Change::new(args.path, path, Some(original.into()), content, diff))
}

/// Replaces the matched ranges and leaves every other byte of the file as it is.
fn apply(original: &str, edits: &[Edit], path: &str) -> Result<(String, Vec<DiffLine>)> {
    if edits.is_empty() {
        bail!("Provide at least one edit.");
    }
    let exact = Matcher::new(original, false);
    let mut found = Vec::new();
    for (index, edit) in edits.iter().enumerate() {
        let name = if edits.len() == 1 { "old_text".to_string() } else { format!("edits[{index}].old_text") };
        if edit.old_text.is_empty() {
            bail!("{name} is empty. Use write to create a file.");
        }
        let mut new = edit.new_text.replace("\r\n", "\n");
        let mut matches = exact.find(&edit.old_text);
        if matches.is_empty() {
            matches = Matcher::new(original, true).find(&edit.old_text);
        }
        // The last line of the file can lack the line break that old_text has.
        if matches.is_empty()
            && let Some(old) = edit.old_text.strip_suffix('\n')
        {
            matches = Matcher::new(original, true).find(old);
            matches.retain(|range| range.end == original.len());
            new = new.strip_suffix('\n').unwrap_or(&new).into();
        }
        found.push((only_match(original, matches, &name, path)?, new, index));
    }

    found.sort_by_key(|(range, _, _)| range.start);
    for pair in found.windows(2) {
        if pair[0].0.end > pair[1].0.start {
            bail!("edits[{}] and edits[{}] overlap in {path}. Merge them into one edit.", pair[0].2, pair[1].2);
        }
    }

    let mut changed = String::with_capacity(original.len());
    let (mut shown_old, mut shown_new) = (String::new(), String::new());
    let mut end = 0;
    for (range, new, _) in found {
        let new = if uses_crlf(original, range.start) { new.replace('\n', "\r\n") } else { new };
        let unchanged = &original[end..range.start];
        let shown = cut_unchanged(unchanged);
        changed.extend([unchanged, &new]);
        shown_old.extend([shown.as_str(), &original[range.clone()]]);
        shown_new.extend([shown.as_str(), &new]);
        end = range.end;
    }
    changed += &original[end..];
    if changed == original {
        bail!("The edit does not change {path}. Apart from line endings, which edit keeps, it already has new_text.");
    }

    let shown = cut_unchanged(&original[end..]);
    Ok((changed, diff(&(shown_old + &shown), &(shown_new + &shown), 3)))
}

fn uses_crlf(text: &str, at: usize) -> bool {
    let newline = text[at..].find('\n').map(|index| at + index).or_else(|| text[..at].rfind('\n'));
    newline.is_some_and(|index| text[..index].ends_with('\r'))
}

fn only_match(original: &str, matches: Vec<Range<usize>>, name: &str, path: &str) -> Result<Range<usize>> {
    match matches.as_slice() {
        [only] => Ok(only.clone()),
        [] => bail!(
            "Could not find {name} in {path}. It must match the file exactly, including indentation. Read the file again, then retry."
        ),
        many => {
            let line = |range: &Range<usize>| (original[..range.start].matches('\n').count() + 1).to_string();
            let lines = many.iter().take(10).map(line).collect::<Vec<_>>().join(", ");
            bail!("Found {} matches for {name} in {path}, at lines {lines}. Add surrounding lines to make it unique.", many.len())
        }
    }
}

/// Searches a text with Unix line endings and maps matches back to the original.
/// The loose form also ignores typographic characters and trailing spaces.
struct Matcher {
    text: String,
    /// Position in the original for each byte of the text, and one for its end.
    offsets: Vec<usize>,
    loose: bool,
}

impl Matcher {
    fn new(original: &str, loose: bool) -> Self {
        let mut text = String::with_capacity(original.len());
        let mut offsets = Vec::with_capacity(original.len() + 1);
        let mut start = 0;
        for line in original.split_inclusive('\n') {
            let content = line.strip_suffix('\n').map_or(line, |line| line.strip_suffix('\r').unwrap_or(line));
            let kept = if loose { content.trim_end() } else { content };
            for (index, c) in kept.char_indices() {
                text.push(if loose { plain_character(c) } else { c });
                offsets.resize(text.len(), start + index);
            }
            if line.ends_with('\n') {
                text.push('\n');
                offsets.push(start + content.len());
            }
            start += line.len();
        }
        offsets.push(original.len());
        Self { text, offsets, loose }
    }

    /// Finds every place, also those that overlap.
    fn find(&self, old: &str) -> Vec<Range<usize>> {
        let text = Self::new(old, self.loose).text;
        if text.trim().is_empty() && self.loose {
            return Vec::new();
        }
        // The loose form loses these. They can be the indentation of the next line.
        let is_space = |c: char| self.loose && c.is_whitespace() && c != '\n';
        let spaces: String = old[old.trim_end_matches(is_space).len()..].chars().map(plain_character).collect();

        let mut found = Vec::new();
        let mut from = 0;
        while let Some(index) = self.text[from..].find(&text) {
            let start = from + index;
            let end = start + text.len();
            let rest = &self.text[end..];
            if rest.starts_with(&spaces) {
                found.push(self.offsets[start]..self.offsets[end + spaces.len()]);
            } else if rest.is_empty() || rest.starts_with('\n') {
                found.push(self.offsets[start]..self.offsets[end]);
            }
            from = self.text.ceil_char_boundary(start + 1);
        }
        found
    }
}

fn plain_character(c: char) -> char {
    match c {
        '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' => '\'',
        '\u{201c}'..='\u{201f}' => '"',
        '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        '\u{a0}' | '\u{2002}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' => ' ',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(old: &str, new: &str) -> Edit {
        Edit { old_text: old.into(), new_text: new.into() }
    }

    #[test]
    fn edits_are_matched_against_the_original() {
        let result = apply("a\nb\nc\n", &[edit("c", "a"), edit("a", "x")], "f").unwrap().0;
        assert_eq!(result, "x\nb\na\n");
    }

    #[test]
    fn tolerates_typographic_characters_and_trailing_spaces_but_not_indentation() {
        let body = "    say(\u{201c}hi\u{201d});  \n    done();\n";
        assert_eq!(apply(body, &[edit("say(\"hi\");\n    done();", "bye();")], "f").unwrap().0, "    bye();\n");
        assert!(apply("    a();\n    b();\n", &[edit("a();\n  b();", "c();")], "f").is_err());
    }

    #[test]
    fn spaces_at_the_end_of_old_text_are_in_the_file_or_its_line_ends() {
        let say = "    say(\u{201c}hi\u{201d});\n    done();\n";
        assert_eq!(apply(say, &[edit("say(\"hi\");\n    ", "bye();\n    ")], "f").unwrap().0, "    bye();\n    done();\n");
        let say = "\u{201c}hi\u{201d}\n\u{3000}\u{3000}done\n";
        assert_eq!(apply(say, &[edit("\"hi\"\n\u{3000}\u{3000}", "bye\n\u{3000}\u{3000}")], "f").unwrap().0, "bye\n\u{3000}\u{3000}done\n");
        assert_eq!(apply("a();\nb();", &[edit("a(); ", "c();")], "f").unwrap().0, "c();\nb();");
        assert!(apply("x = 10\n", &[edit("x = 1 ", "x = 2 ")], "f").is_err());
    }

    #[test]
    fn the_diff_has_all_of_the_change_and_little_of_a_long_line_around_it() {
        let words = "word ".repeat(10_000);
        let code = "    call();\n".repeat(500);
        let body = format!("a\n{words}pear {words}fig\nb\r{words}\nc\n");
        let edits = [edit("pear", "plum"), edit("fig", "date"), edit("c\n", &code)];
        let (changed, diff) = apply(&body, &edits, "f").unwrap();
        assert_eq!(changed, format!("a\n{words}plum {words}date\nb\r{words}\n{code}"));

        let at = |number: usize| diff.iter().filter(|line| line.number == number).map(|line| line.text.as_str()).collect::<Vec<_>>();
        let [old, new] = at(2)[..] else { panic!("{diff:?}") };
        assert!(old.contains("word pear word") && old.ends_with("word fig") && old.len() < 1200, "{old}");
        assert!(new.contains("word plum word") && new.ends_with("word date") && new.len() < 1200, "{new}");
        assert!(at(4)[0].contains("[49551 characters omitted]"), "{diff:?}");
        assert_eq!(at(5), ["c", "    call();"]);
        assert_eq!(crate::diff::counts(&diff), (501, 2));
    }

    #[test]
    fn keeps_the_line_endings_of_every_line() {
        let body = "\u{feff}one\r\ntwo\r\nthree\nfour\n";
        let changed = apply(body, &[edit("one\ntwo", "1\n2"), edit("three", "3\n3")], "f").unwrap().0;
        assert_eq!(changed, "\u{feff}1\r\n2\r\n3\n3\nfour\n");
    }

    #[test]
    fn the_last_line_can_lack_its_line_break() {
        assert_eq!(apply("a\nb\nc", &[edit("b\nc\n", "b\nd\n")], "f").unwrap().0, "a\nb\nd");
        assert!(apply("a\nbc", &[edit("b\n", "d\n")], "f").is_err());
    }

    #[test]
    fn errors_tell_the_model_what_to_do() {
        let error = |body: &str, edits: &[Edit]| apply(body, edits, "f.rs").unwrap_err().to_string();
        assert_eq!(
            error("x\ny\nx\n", &[edit("x", "z")]),
            "Found 2 matches for old_text in f.rs, at lines 1, 3. Add surrounding lines to make it unique."
        );
        assert!(error("a\n0\n0\n0\n", &[edit("0\n0\n", "1\n0\n")]).starts_with("Found 2 matches for old_text in f.rs, at lines 2, 3."));
        assert!(error("abc", &[edit("ab", "1"), edit("bc", "2")]).contains("overlap"));
        assert!(error("abc", &[edit("b", "b")]).contains("does not change"));
    }

    #[test]
    fn repairs_misplaced_arguments() {
        for args in
            [json!({"path": "f", "edits": {"oldText": "a", "newText": "b"}}), json!({"path": "f", "old_string": "a", "new_string": "b"})]
        {
            let args: Args = serde_json::from_value(repair(args)).unwrap();
            assert_eq!((args.edits[0].old_text.as_str(), args.edits[0].new_text.as_str()), ("a", "b"));
        }
    }
}
