use std::fs;
use std::ops::Range;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Change, Context, Output, regular_file, tool};
use crate::diff::diff;
use crate::text::resolve;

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

/// Accepts the shapes models produce by mistake: edits as a JSON string, as one object, or at the top level.
fn repair(mut args: Value) -> Value {
    if let Some(parsed) = args["edits"].as_str().and_then(|text| serde_json::from_str::<Value>(text).ok()) {
        args["edits"] = parsed;
    }
    if args["edits"].is_object() {
        args["edits"] = json!([args["edits"]]);
    }
    if args["edits"].is_null() && args.is_object() {
        args["edits"] = json!([args.clone()]);
    }
    args
}

pub(super) fn plan(args: Value, cwd: &Path) -> Result<Change> {
    let args: Args = super::parse("edit", repair(args))?;
    let path = resolve(&args.path, cwd);
    regular_file(&path, &args.path)?;
    let original = fs::read_to_string(&path).with_context(|| format!("Cannot read {}", args.path))?;
    let content = apply(&original, &args.edits, &args.path)?;
    Ok(Change { diff: diff(&original, &content, 3), name: args.path, path, content, is_new: false })
}

pub fn run(args: Value, context: &Context) -> Result<Output> {
    let _lock = context.agent.shared.files.lock().unwrap();
    let change = plan(args, &context.cwd)?;
    fs::write(&change.path, &change.content).with_context(|| format!("Cannot write {}", change.name))?;
    Ok(Output { diff: change.diff, ..Output::text(format!("Edited {}.", change.name)) })
}

/// Replaces the matched ranges and leaves every other byte of the file as it is.
fn apply(original: &str, edits: &[Edit], path: &str) -> Result<String> {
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
        let mut matches = exact.find(&edit.old_text);
        if matches.is_empty() {
            matches = Matcher::new(original, true).find(&edit.old_text);
        }
        found.push((only_match(original, matches, &name, path)?, edit, index));
    }

    found.sort_by_key(|(range, _, _)| range.start);
    for pair in found.windows(2) {
        if pair[0].0.end > pair[1].0.start {
            bail!("edits[{}] and edits[{}] overlap in {path}. Merge them into one edit.", pair[0].2, pair[1].2);
        }
    }

    let mut changed = original.to_string();
    for (range, edit, _) in found.into_iter().rev() {
        let new = edit.new_text.replace("\r\n", "\n");
        let new = if uses_crlf(original, range.start) { new.replace('\n', "\r\n") } else { new };
        changed.replace_range(range, &new);
    }
    if changed == original {
        bail!("The edit does not change {path}. old_text and new_text are the same.");
    }
    Ok(changed)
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

    fn find(&self, old: &str) -> Vec<Range<usize>> {
        let old = Self::new(old, self.loose).text;
        if old.trim().is_empty() && self.loose {
            return Vec::new();
        }
        let original = |(start, _): (usize, &str)| self.offsets[start]..self.offsets[start + old.len()];
        self.text.match_indices(&old).map(original).collect()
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
        let result = apply("a\nb\nc\n", &[edit("c", "a"), edit("a", "x")], "f").unwrap();
        assert_eq!(result, "x\nb\na\n");
    }

    #[test]
    fn tolerates_typographic_characters_and_trailing_spaces_but_not_indentation() {
        let body = "    say(\u{201c}hi\u{201d});  \n    done();\n";
        assert_eq!(apply(body, &[edit("say(\"hi\");\n    done();", "bye();")], "f").unwrap(), "    bye();\n");
        assert!(apply("    a();\n    b();\n", &[edit("a();\n  b();", "c();")], "f").is_err());
    }

    #[test]
    fn keeps_the_line_endings_of_every_line() {
        let body = "\u{feff}one\r\ntwo\r\nthree\nfour\n";
        let changed = apply(body, &[edit("one\ntwo", "1\n2"), edit("three", "3\n3")], "f").unwrap();
        assert_eq!(changed, "\u{feff}1\r\n2\r\n3\n3\nfour\n");
    }

    #[test]
    fn errors_tell_the_model_what_to_do() {
        let error = |body: &str, edits: &[Edit]| apply(body, edits, "f.rs").unwrap_err().to_string();
        assert_eq!(
            error("x\ny\nx\n", &[edit("x", "z")]),
            "Found 2 matches for old_text in f.rs, at lines 1, 3. Add surrounding lines to make it unique."
        );
        assert!(error("abc", &[edit("ab", "1"), edit("bc", "2")]).contains("overlap"));
        assert!(error("abc", &[edit("b", "b")]).contains("does not change"));
    }

    #[test]
    fn repairs_misplaced_arguments() {
        for args in [
            json!({"path": "f", "edits": "[{\"old_text\": \"a\", \"new_text\": \"b\"}]"}),
            json!({"path": "f", "edits": {"oldText": "a", "newText": "b"}}),
            json!({"path": "f", "old_string": "a", "new_string": "b"}),
        ] {
            let args: Args = serde_json::from_value(repair(args)).unwrap();
            assert_eq!((args.edits[0].old_text.as_str(), args.edits[0].new_text.as_str()), ("a", "b"));
        }
    }
}
