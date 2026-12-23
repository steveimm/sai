use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use grep_matcher::LineTerminator;
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkMatch};
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{MAX_BYTES, Output, given, head_lines, regular_file, tool};
use crate::text::{expand_home, head_str, resolve};

const MAX_MATCHES: usize = 100;
const MAX_FILES: usize = 1000;
const MAX_LINE: usize = 500;
const MAX_TIME: Duration = Duration::from_secs(30);

pub fn grep_definition() -> Value {
    tool(
        "grep",
        "Search file contents with ripgrep. Returns file:line:text, sorted by path. \
         Skips binary files, .git, and files ignored by .gitignore. Stops after 30 seconds, so search the most specific folder you know.",
        json!({
            "pattern": { "type": "string", "description": "Regular expression in ripgrep syntax, without lookaround." },
            "path": { "type": "string", "description": "File or folder to search. Defaults to the working directory." },
            "glob": { "type": "string", "description": "Only files that match, such as *.rs or src/**/*.ts, relative to path." },
            "ignore_case": { "type": "boolean" },
            "context": { "type": "integer", "description": "Lines to show before and after each match." },
            "limit": { "type": "integer", "description": "Maximum number of matches. Defaults to 100." },
        }),
        &["pattern"],
    )
}

pub fn find_definition() -> Value {
    tool(
        "find",
        "Find files by glob pattern. Returns paths relative to the working directory, sorted. \
         Skips .git and files ignored by .gitignore. Shows at most 1000 files. \
         Stops after 30 seconds, so search the most specific folder you know.",
        json!({
            "pattern": { "type": "string", "description": "Glob such as *.rs, **/test_*.py, or src/**/*.ts, relative to path." },
            "path": { "type": "string", "description": "Folder to search. Defaults to the working directory." },
        }),
        &["pattern"],
    )
}

#[derive(Deserialize)]
struct GrepArgs {
    pattern: String,
    path: Option<String>,
    glob: Option<String>,
    #[serde(default)]
    ignore_case: bool,
    context: Option<u64>,
    limit: Option<u64>,
}

#[derive(Deserialize)]
struct FindArgs {
    pattern: String,
    path: Option<String>,
}

/// Ends a search that was interrupted or takes too long.
#[derive(Clone)]
pub struct Limit {
    cancel: CancellationToken,
    end: Instant,
}

impl Limit {
    pub fn new(cancel: CancellationToken) -> Self {
        Self { cancel, end: Instant::now() + MAX_TIME }
    }

    fn is_reached(&self) -> bool {
        self.cancel.is_cancelled() || Instant::now() >= self.end
    }

    /// The result, with a note when a part of the files was not searched.
    fn finish(&self, mut text: String) -> Output {
        if self.is_reached() {
            text.push_str(&format!("\n\n[Stopped after {} seconds. Search a more specific folder.]", MAX_TIME.as_secs()));
        }
        Output::text(text)
    }
}

/// Files below a folder in sorted order, with an optional glob.
fn walk(root: &Path, glob: Option<&str>, limit: &Limit) -> Result<impl Iterator<Item = PathBuf>> {
    let mut globs = OverrideBuilder::new(root);
    if let Some(glob) = glob {
        // A leading ./ never matches, and neither does an absolute path.
        let (not, rest) = glob.strip_prefix('!').map_or(("", glob), |rest| ("!", rest));
        let rest = rest.trim_start_matches("./");
        let path = expand_home(rest);
        let below = path.strip_prefix(root).map(|below| format!("/{}", below.display()));
        if below.is_err() && (path.is_absolute() || path.components().any(|part| part == Component::ParentDir)) {
            bail!("The glob {glob} must be relative to {}. Set path to search another folder.", root.display());
        }
        globs.add(&format!("{not}{}", below.as_deref().unwrap_or(rest))).with_context(|| format!("Invalid glob: {glob}"))?;
    }
    let globs = globs.build()?;
    let in_repository = root.ancestors().any(|folder| folder.join(".git").exists());
    let mut builder = WalkBuilder::new(root);
    builder.hidden(false).require_git(in_repository).sort_by_file_name(|a, b| a.cmp(b));
    // As overrides of the walker, the globs would also bring back ignored files.
    let limit = limit.clone();
    builder.filter_entry(move |entry| {
        let is_folder = entry.file_type().is_some_and(|kind| kind.is_dir());
        !limit.is_reached() && entry.file_name() != ".git" && !globs.matched(entry.path(), is_folder).is_ignore()
    });
    let files = builder.build().flatten().filter(|entry| entry.file_type().is_some_and(|kind| !kind.is_dir()));
    Ok(files.map(|entry| entry.into_path()))
}

fn relative(path: &Path, root: &Path) -> String {
    let shown = path.strip_prefix(root).ok().filter(|rest| !rest.as_os_str().is_empty()).unwrap_or(path);
    shown.display().to_string()
}

/// The matches of all files as rows, in the format of ripgrep.
struct Matches {
    /// The file that is being searched.
    file: String,
    rows: Vec<String>,
    count: usize,
    limit: usize,
    more: bool,
}

impl Matches {
    fn push(&mut self, mark: char, number: Option<u64>, line: &[u8]) {
        let line = String::from_utf8_lossy(line);
        let line = line.trim_end_matches(['\r', '\n']);
        let cut = head_str(line, MAX_LINE);
        let dots = if cut.len() < line.len() { "…" } else { "" };
        self.rows.push(format!("{}{mark}{}{mark}{cut}{dots}", self.file, number.unwrap_or_default()));
    }
}

impl Sink for Matches {
    type Error = io::Error;

    fn matched(&mut self, _: &Searcher, found: &SinkMatch) -> io::Result<bool> {
        self.more = self.count == self.limit;
        if !self.more {
            self.count += 1;
            self.push(':', found.line_number(), found.bytes());
        }
        Ok(!self.more)
    }

    fn context(&mut self, _: &Searcher, context: &SinkContext) -> io::Result<bool> {
        self.push('-', context.line_number(), context.bytes());
        Ok(true)
    }

    fn context_break(&mut self, _: &Searcher) -> io::Result<bool> {
        self.rows.push("--".into());
        Ok(true)
    }
}

pub fn grep(args: Value, cwd: &Path, limit: &Limit) -> Result<Output> {
    let args: GrepArgs = super::parse("grep", args)?;
    let mut pattern = RegexMatcherBuilder::new();
    let pattern = pattern.case_insensitive(args.ignore_case).multi_line(true).crlf(true);
    let pattern = pattern.build(&args.pattern).context("Invalid pattern")?;
    let root = resolve(args.path.as_deref().unwrap_or("."), cwd);
    if !root.exists() {
        bail!("{} does not exist.", root.display());
    }

    let around = args.context.unwrap_or(0).min(20) as usize;
    let mut searcher = SearcherBuilder::new();
    let searcher = searcher.before_context(around).after_context(around).line_terminator(LineTerminator::crlf());
    let searcher = searcher.binary_detection(BinaryDetection::quit(0));
    let mut searcher = searcher.build();
    let max = given(args.limit).unwrap_or(MAX_MATCHES as u64).min(1000) as usize;
    let mut matches = Matches { file: String::new(), rows: Vec::new(), count: 0, limit: max, more: false };

    for path in walk(&root, args.glob.as_deref(), limit)? {
        if limit.is_reached() || matches.more {
            break;
        }
        // Reading a pipe would never end.
        if regular_file(&path, "").is_err() {
            continue;
        }
        let before = matches.rows.len();
        matches.file = relative(&path, cwd);
        // A file that cannot be read has no matches.
        let _ = searcher.search_path(&pattern, &path, &mut matches);
        if around > 0 && (1..matches.rows.len()).contains(&before) {
            matches.rows.insert(before, "--".into());
        }
    }
    if matches.rows.is_empty() {
        return Ok(limit.finish("No matches.".into()));
    }

    let lines: Vec<&str> = matches.rows.iter().map(String::as_str).collect();
    let kept = head_lines(&lines, usize::MAX, MAX_BYTES);
    let mut text = lines[..kept].join("\n");
    if matches.more || kept < lines.len() {
        text.push_str("\n\n[More matches were left out. Narrow the pattern, path, or glob.]");
    }
    Ok(limit.finish(text))
}

pub fn find(args: Value, cwd: &Path, limit: &Limit) -> Result<Output> {
    let args: FindArgs = super::parse("find", args)?;
    let root = resolve(args.path.as_deref().unwrap_or("."), cwd);
    if !root.is_dir() {
        bail!("{} is not a folder.", root.display());
    }

    // The folder itself is listed when it is a link.
    let files = walk(&root, Some(&args.pattern), limit)?.filter(|path| *path != root);
    let mut files = files.map(|path| relative(&path, cwd));
    let mut paths: Vec<String> = files.by_ref().take(MAX_FILES).collect();
    if files.next().is_some() {
        paths.push("\n[More files were left out. Narrow the pattern or path.]".into());
    }
    Ok(limit.finish(if paths.is_empty() { "No files found.".into() } else { paths.join("\n") }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_end_in_time_and_show_context() {
        let root = std::env::temp_dir().join(format!("sai-search-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "one\r\nTWO\r\nthree\nfour\nfive\ntwo").unwrap();
        std::fs::write(root.join("b.txt"), "two\nsix\n").unwrap();
        std::fs::write(root.join("c.bin"), b"two\0").unwrap();

        let limit = Limit::new(CancellationToken::new());
        let search = |args: Value, limit: &Limit| crate::llm::message::text_of(&grep(args, &root, limit).unwrap().content);
        let args = json!({ "pattern": "^two$", "ignore_case": true, "context": 1 });
        let expected = "a.txt-1-one\na.txt:2:TWO\na.txt-3-three\n--\na.txt-5-five\na.txt:6:two\n--\nb.txt:1:two\nb.txt-2-six";
        assert_eq!(search(args, &limit), expected);
        assert!(search(json!({ "pattern": "two", "limit": 1 }), &limit).starts_with("a.txt:6:two\n\n[More matches"));

        let globbed = |glob: &str| search(json!({ "pattern": "six", "glob": glob }), &limit);
        assert_eq!(globbed(&format!("{}/*.txt", root.display())), "b.txt:2:six");
        assert_eq!(globbed(&format!("!{}/b.*", root.display())), "No matches.");
        for glob in ["/etc/*", "../*.txt"] {
            let error = grep(json!({ "pattern": "six", "glob": glob }), &root, &limit).unwrap_err().to_string();
            assert!(error.contains("must be relative to"), "{error}");
        }

        let over = Limit { end: Instant::now(), ..limit };
        assert!(search(json!({ "pattern": "two" }), &over).starts_with("No matches.\n\n[Stopped after"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
