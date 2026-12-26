use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use grep_matcher::LineTerminator;
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkContextKind, SinkMatch};
use ignore::overrides::OverrideBuilder;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::read::HEAD_BYTES;
use super::{MAX_BYTES, Output, given, tool};
use crate::find::{LeftOut, denied, walker};
use crate::text::{clip, composed, expand_home, first_names, resolve};

const MAX_MATCHES: usize = 100;
const MAX_FILES: usize = 1000;
const MAX_LINE: usize = 500;
const MAX_TIME: Duration = Duration::from_secs(30);
/// How much of a file is in memory at once, which is at least a whole line.
const MAX_BUFFER: usize = 64 * 1024 * 1024;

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
    /// Also cancelled when the time is over.
    cancel: CancellationToken,
    end: Instant,
}

impl Limit {
    pub fn new(cancel: CancellationToken) -> Self {
        Self { cancel: cancel.child_token(), end: Instant::now() + MAX_TIME }
    }

    /// Asked only when there is more to search, so `finish` knows whether something was left out.
    fn is_reached(&self) -> bool {
        if Instant::now() >= self.end {
            self.cancel.cancel();
        }
        self.cancel.is_cancelled()
    }

    /// The result, with a note when a part of the files was not searched.
    fn finish(&self, mut text: String) -> Output {
        if self.cancel.is_cancelled() {
            text.push_str(&format!("\n\n[Stopped after {} seconds. Search a more specific folder.]", MAX_TIME.as_secs()));
        }
        Output::text(text)
    }
}

/// A file that cannot be read any further once the limit is reached.
/// If it only ended early, the start of a line would be searched as a whole one.
struct Limited<'a> {
    file: File,
    limit: &'a Limit,
}

impl Read for Limited<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.file.read(buffer)?;
        if count > 0 && self.limit.is_reached() { Err(io::ErrorKind::TimedOut.into()) } else { Ok(count) }
    }
}

/// The path to search. One that cannot be read is an error and not a search without results.
fn search_root(path: Option<&str>, cwd: &Path) -> Result<PathBuf> {
    let root = resolve(path.unwrap_or("."), cwd);
    let context = || format!("Cannot search {}", root.display());
    let found = fs::metadata(&root).with_context(context)?;
    if found.is_dir() {
        fs::read_dir(&root).with_context(context)?;
    } else if found.is_file() {
        // Opening a pipe would wait, so only files are tried.
        File::open(&root).with_context(context)?;
    }
    Ok(root)
}

fn composed_path(path: &Path) -> PathBuf {
    path.to_str().map_or_else(|| path.into(), |path| composed(path).into_owned().into())
}

/// Files below a folder in sorted order, with an optional glob. A folder that the user may not read is an error with its path.
fn walk(root: &Path, glob: Option<&str>, limit: &Limit) -> Result<(impl Iterator<Item = Result<PathBuf, PathBuf>>, LeftOut)> {
    let composed_root = composed_path(root);
    let mut globs = OverrideBuilder::new(&composed_root);
    if let Some(glob) = glob.map(composed) {
        // A leading ./ never matches, and neither does an absolute path.
        let (not, rest) = glob.strip_prefix('!').map_or(("", &*glob), |rest| ("!", rest));
        let rest = rest.trim_start_matches("./");
        let path = composed_path(&expand_home(rest));
        let below = path.strip_prefix(&composed_root).map(|below| format!("/{}", below.display()));
        if below.is_err() && (path.is_absolute() || path.components().any(|part| part == Component::ParentDir)) {
            bail!("The glob {glob} must be relative to {}. Set path to search another folder.", root.display());
        }
        // Without the backslash, this would be a comment or an exclusion.
        let escape = if rest.starts_with(['#', '!']) { "\\" } else { "" };
        globs.add(&format!("{not}{escape}{}", below.as_deref().unwrap_or(rest))).with_context(|| format!("Invalid glob: {glob}"))?;
    }
    let globs = globs.build()?;
    // As overrides of the walker, the globs would also bring back ignored files.
    let limit = limit.clone();
    let (mut builder, left_out) = walker(root, move |entry| {
        let is_folder = entry.file_type().is_some_and(|kind| kind.is_dir());
        !limit.is_reached() && !globs.matched(composed_path(entry.path()), is_folder).is_ignore()
    });
    builder.sort_by_file_name(|a, b| a.cmp(b));
    let paths = builder.build().filter_map(|entry| match entry {
        Ok(entry) => entry.file_type().is_some_and(|kind| !kind.is_dir()).then(|| Ok(entry.into_path())),
        // Everything else, such as a file that is gone by now, has nothing to find.
        Err(error) => denied(error).map(Err),
    });
    Ok((paths, left_out))
}

fn is_denied(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied
}

/// Says what a search has left out, so that nobody takes it for searched.
fn add_missing(text: &mut String, denied: &[String], left_out: &LeftOut, cwd: &Path) {
    if !denied.is_empty() {
        text.push_str(&format!("\n\n[No permission to read: {}]", first_names(denied)));
    }
    let left_out: Vec<_> = left_out.lock().expect("a panic ends sai").iter().map(|path| relative(path, cwd)).collect();
    if !left_out.is_empty() {
        text.push_str(&format!("\n\n[Left out, because the rules for ignored files are too large: {}]", first_names(&left_out)));
    }
}

fn relative(path: &Path, root: &Path) -> String {
    let shown = path.strip_prefix(root).ok().filter(|rest| !rest.as_os_str().is_empty()).unwrap_or(path);
    shown.display().to_string()
}

/// The matches of all files as rows, in the format of ripgrep.
#[derive(Default)]
struct Matches {
    /// The file that is being searched.
    file: String,
    rows: String,
    /// The rows in front of the next match, which are only shown together with it.
    leading: String,
    count: usize,
    limit: usize,
    more: bool,
    /// Where the first NUL byte of the file is. The search of the file ends there.
    binary_from: Option<u64>,
}

impl Matches {
    fn row(&self, mark: char, number: Option<u64>, line: &[u8]) -> String {
        let line = String::from_utf8_lossy(line);
        let line = line.trim_end_matches(['\r', '\n']);
        format!("{}{mark}{}{mark}{}\n", self.file, number.unwrap_or_default(), clip(line, MAX_LINE))
    }

    /// Adds rows, or ends the search when they are too many.
    fn add(&mut self, rows: &str) -> bool {
        self.more |= self.rows.len() + rows.len() > MAX_BYTES;
        if !self.more {
            self.rows.push_str(rows);
        }
        !self.more
    }
}

impl Sink for Matches {
    type Error = io::Error;

    fn matched(&mut self, _: &Searcher, found: &SinkMatch) -> io::Result<bool> {
        self.more = self.count == self.limit;
        self.count += 1;
        let rows = std::mem::take(&mut self.leading) + &self.row(':', found.line_number(), found.bytes());
        Ok(self.add(&rows))
    }

    fn context(&mut self, _: &Searcher, context: &SinkContext) -> io::Result<bool> {
        let row = self.row('-', context.line_number(), context.bytes());
        if *context.kind() == SinkContextKind::After {
            return Ok(self.add(&row));
        }
        self.leading.push_str(&row);
        Ok(true)
    }

    fn context_break(&mut self, _: &Searcher) -> io::Result<bool> {
        self.leading.push_str("--\n");
        Ok(true)
    }

    fn binary_data(&mut self, _: &Searcher, offset: u64) -> io::Result<bool> {
        self.binary_from = Some(offset);
        Ok(true)
    }
}

pub fn grep(args: Value, cwd: &Path, limit: &Limit) -> Result<Output> {
    let args: GrepArgs = super::parse("grep", args)?;
    let mut pattern = RegexMatcherBuilder::new();
    let pattern = pattern.case_insensitive(args.ignore_case).multi_line(true).crlf(true);
    let pattern = pattern.build(&args.pattern).context("Invalid pattern")?;
    let root = search_root(args.path.as_deref(), cwd)?;

    let around = args.context.unwrap_or(0).min(20) as usize;
    let mut searcher = SearcherBuilder::new();
    let searcher = searcher.before_context(around).after_context(around).line_terminator(LineTerminator::crlf());
    let searcher = searcher.binary_detection(BinaryDetection::quit(0));
    let mut searcher = searcher.heap_limit(Some(MAX_BUFFER)).build();
    let max = given(args.limit).unwrap_or(MAX_MATCHES as u64).min(1000) as usize;
    let mut matches = Matches { limit: max, ..Default::default() };
    let (mut partial, mut denied) = (Vec::new(), Vec::new());

    let (paths, left_out) = walk(&root, args.glob.as_deref(), limit)?;
    for path in paths {
        if limit.is_reached() || matches.more {
            break;
        }
        let path = match path {
            Ok(path) => path,
            Err(folder) => {
                denied.push(relative(&folder, cwd));
                continue;
            }
        };
        // Reading a pipe would never end, so only files are opened.
        let file = match fs::metadata(&path).and_then(|found| found.is_file().then(|| File::open(&path)).transpose()) {
            Ok(Some(file)) => file,
            Ok(None) => continue,
            Err(error) => {
                denied.extend(is_denied(&error).then(|| relative(&path, cwd)));
                continue;
            }
        };
        matches.file = relative(&path, cwd);
        matches.leading = if around > 0 && matches.count > 0 { "--\n".into() } else { String::new() };
        let result = searcher.search_reader(&pattern, Limited { file, limit }, &mut matches);
        // Pictures and programs in a folder are left out silently, but not what `read` shows as text.
        let is_cut = matches.binary_from.take().is_some_and(|offset| offset >= HEAD_BYTES || path == root);
        if is_cut || (result.is_err() && !limit.is_reached()) {
            partial.push(matches.file.clone());
        }
    }

    let mut text = if matches.count == 0 { "No matches.".into() } else { matches.rows.trim_end_matches('\n').to_string() };
    if matches.more {
        text.push_str("\n\n[More matches were left out. Narrow the pattern, path, or glob.]");
    }
    if !partial.is_empty() {
        let names = first_names(&partial);
        text.push_str(&format!("\n\n[Not searched completely, because of binary data, a very long line, or a read error: {names}]"));
    }
    add_missing(&mut text, &denied, &left_out, cwd);
    Ok(limit.finish(text))
}

pub fn find(args: Value, cwd: &Path, limit: &Limit) -> Result<Output> {
    let args: FindArgs = super::parse("find", args)?;
    let root = search_root(args.path.as_deref(), cwd)?;
    if !root.is_dir() {
        bail!("{} is not a folder.", root.display());
    }

    let (mut paths, mut denied) = (Vec::new(), Vec::new());
    let (found, left_out) = walk(&root, Some(&args.pattern), limit)?;
    for path in found {
        match path {
            Err(folder) => denied.push(relative(&folder, cwd)),
            // The folder itself is listed when it is a link.
            Ok(path) if path == root => {}
            Ok(_) if paths.len() == MAX_FILES => {
                paths.push("\n[More files were left out. Narrow the pattern or path.]".into());
                break;
            }
            Ok(path) => paths.push(relative(&path, cwd)),
        }
    }
    let mut text = if paths.is_empty() { "No files found.".into() } else { paths.join("\n") };
    add_missing(&mut text, &denied, &left_out, cwd);
    Ok(limit.finish(text))
}

#[cfg(test)]
mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn what_may_not_be_read_is_named() {
        let root = std::env::temp_dir().join(format!("sai-denied-{}", std::process::id()));
        for folder in ["closed", "listed"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for file in ["listed/a.txt", "open.txt", "secret.txt"] {
            std::fs::write(root.join(file), "word").unwrap();
        }
        let set_modes = |modes: [u32; 3]| {
            for (name, mode) in ["closed", "listed", "secret.txt"].into_iter().zip(modes) {
                std::fs::set_permissions(root.join(name), Permissions::from_mode(mode)).unwrap();
            }
        };
        // The names in the second folder can be read, and nothing else.
        set_modes([0, 0o444, 0]);
        // Nothing stops root.
        let is_root = std::fs::read_dir(root.join("closed")).is_ok();
        let text = |output: Result<Output>| crate::llm::message::text_of(&output.unwrap().content);
        let limit = Limit::new(CancellationToken::new());
        let found = text(grep(json!({ "pattern": "word" }), &root, &limit));
        let listed = text(find(json!({ "pattern": "*.md" }), &root, &limit));
        set_modes([0o700; 3]);
        std::fs::remove_dir_all(&root).unwrap();
        if !is_root {
            assert_eq!(found, "open.txt:1:word\n\n[No permission to read: closed, listed/a.txt, secret.txt]");
            assert_eq!(listed, "No files found.\n\n[No permission to read: closed]");
        }
    }

    #[test]
    fn what_has_too_large_rules_is_named() {
        let folder = crate::files::TemporaryFolder::new(&std::env::temp_dir()).unwrap();
        std::fs::create_dir_all(folder.path().join("work/sub")).unwrap();
        // The user can have opened it through a link.
        let root = folder.path().join("link");
        std::os::unix::fs::symlink("work", &root).unwrap();
        for file in ["a.txt", "sub/b.txt"] {
            std::fs::write(root.join(file), "word").unwrap();
        }
        let limit = Limit::new(CancellationToken::new());
        let text = |output: Result<Output>| crate::llm::message::text_of(&output.unwrap().content);
        for (place, all) in [("sub", ["a.txt"].as_slice()), (".gitignore", &["a.txt", "sub/b.txt"])] {
            std::fs::write(root.join("sub/.gitignore"), "name\n".repeat(100_000)).unwrap();
            if place != "sub" {
                std::fs::rename(root.join("sub/.gitignore"), root.join(".gitignore")).unwrap();
            }
            let note = format!("\n\n[Left out, because the rules for ignored files are too large: {place}]");
            assert_eq!(text(find(json!({ "pattern": "*.txt" }), &root, &limit)), all.join("\n") + &note);
            let rows = all.iter().map(|file| format!("{file}:1:word")).collect::<Vec<_>>();
            assert_eq!(text(grep(json!({ "pattern": "word" }), &root, &limit)), rows.join("\n") + &note);
        }
    }

    #[test]
    fn a_text_with_a_nul_byte_is_named_and_a_binary_file_is_not() {
        let root = std::env::temp_dir().join(format!("sai-nul-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let lines = "fine\n".repeat(20_000);
        std::fs::write(root.join("app.log"), format!("ERROR early\n{lines}\0\n{lines}ERROR late\n")).unwrap();
        std::fs::write(root.join("picture.bin"), format!("ERROR\0\n{lines}")).unwrap();

        let limit = Limit::new(CancellationToken::new());
        let search = |path: &str| {
            let found = grep(json!({ "pattern": "ERROR", "path": path }), &root, &limit);
            crate::llm::message::text_of(&found.unwrap().content)
        };
        let note = "[Not searched completely, because of binary data, a very long line, or a read error:";
        assert_eq!(search("."), format!("app.log:1:ERROR early\n\n{note} app.log]"));
        assert_eq!(search("picture.bin"), format!("No matches.\n\n{note} picture.bin]"));
        std::fs::remove_dir_all(root).unwrap();
    }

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

        // Without the lines in front of a match that is left out, also in the file of the last one.
        std::fs::write(root.join("a.txt"), "two\n1\n2\n3\n4\ntwo\n").unwrap();
        let cut = |max: u64| search(json!({ "pattern": "two", "context": 1, "limit": max }), &limit);
        assert!(cut(1).starts_with("a.txt:1:two\na.txt-2-1\n\n[More matches"), "{}", cut(1));
        assert!(cut(2).starts_with("a.txt:1:two\na.txt-2-1\n--\na.txt-5-4\na.txt:6:two\n\n[More matches"), "{}", cut(2));

        // The size limit falls between the lines in front of a match and the match.
        for number in 10..30 {
            let lines = format!("{}\n", "x".repeat(300)).repeat(9);
            std::fs::write(root.join(format!("{number}.txt")), lines + "two\n").unwrap();
        }
        let text = search(json!({ "pattern": "two", "context": 9 }), &limit);
        assert!(text.contains("\n--\n11.txt-1-x") && text.contains(".txt:10:two\n\n[More matches"), "{text}");

        let over = Limit { end: Instant::now(), ..limit };
        let mut ended = Limited { file: File::open("/dev/null").unwrap(), limit: &over };
        assert_eq!(ended.read(&mut [0]).unwrap(), 0);
        assert!(!over.cancel.is_cancelled());
        assert!(search(json!({ "pattern": "two" }), &over).starts_with("No matches.\n\n[Stopped after"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn finds_files_by_any_name_and_skips_ignored_ones_without_git() {
        let root = std::env::temp_dir().join(format!("sai-find-{}", std::process::id()));
        for folder in ["repo/.git", "repo/app", "plain/modules"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        // The Korean name is stored in parts, as Finder does.
        let korean = "\u{1112}\u{1161}\u{11ab}.md";
        for name in [".gitignore", "#odd", "!odd", "main.js", korean, "modules/x.js"] {
            std::fs::write(root.join("plain").join(name), "modules").unwrap();
        }

        let limit = Limit::new(CancellationToken::new());
        let find = |pattern: &str, path: &str| {
            let output = find(json!({ "pattern": pattern, "path": path }), &root.join("repo/app"), &limit).unwrap();
            crate::llm::message::text_of(&output.content).replace("../../plain/", "")
        };
        let plain = root.join("plain").display().to_string();
        assert_eq!(find("*.js", "../../plain"), "main.js");
        assert_eq!(find("*.js", &plain), format!("{plain}/main.js"));
        for (pattern, name) in [("#*", "#odd"), ("./#odd", "#odd"), ("./!odd", "!odd"), ("\u{d55c}*", korean)] {
            assert_eq!(find(pattern, "../../plain"), name);
        }
        assert_eq!(find("!#odd", "../../plain"), format!("!odd\n.gitignore\nmain.js\n{korean}"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
