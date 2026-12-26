use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use futures_util::stream::poll_fn;
use grep_matcher::{Captures, LineTerminator, Matcher};
use grep_regex::{RegexCaptures, RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{Searcher, SearcherBuilder, Sink, SinkMatch};
use http_body_util::{BodyExt, StreamBody};
use hyper::body::{Bytes, Frame};
use hyper::{Response, StatusCode};
use ignore::DirEntry;
use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::find::{denied, walker};
use crate::text::{clip, tail_str};
use crate::web::api::{Failure, Reply};
use crate::web::files::{self, Location, MAX_BYTES, Save, TextFile};
use crate::web::patterns::{Invalid, Scope};
use crate::web::project::Project;

/// The most matches that the page gets.
const MAX_MATCHES: usize = 10_000;
/// How much the page shows of a line before a match, and of the match and what follows it, in bytes.
const MAX_BEFORE: usize = 12;
const MAX_TEXT: usize = 200;
/// How long a match waits for others that go to the page with it.
const SEND_AFTER: Duration = Duration::from_millis(50);

/// It stands in front of the first line and is not a part of it, as in the editor.
const BYTE_ORDER_MARK: &[u8] = b"\xef\xbb\xbf";

/// The groups that a replacement can name: `$1`, `$&` for the whole match, and `$$` for a dollar sign, as in the editor.
static GROUP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$(\$|&|\d+)").unwrap());

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Query {
    text: String,
    is_case_sensitive: bool,
    is_whole_word: bool,
    is_regex: bool,
}

/// What to search for, and in which files. Both fields can have several patterns with commas between them.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Search {
    query: Query,
    include: String,
    exclude: String,
}

/// A file with matches.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct FoundFile {
    path: String,
    hash: String,
    matches: Vec<Match>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Match {
    /// The byte of the file where it starts.
    start: usize,
    line: u64,
    /// Counts from 1 as an editor does, and in the characters of JavaScript, as does the length.
    column: usize,
    length: usize,
    /// The match and what is around it in its line. Long parts are cut.
    before: String,
    text: String,
    after: String,
}

/// What a search sends, each in a line of its own.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum Found {
    File(FoundFile),
    /// Comes alone.
    Invalid(Invalid),
    /// Comes last.
    End {
        /// Whether there are more matches than the page gets.
        has_more: bool,
        /// Files that are too large or cannot be read.
        not_searched: Vec<String>,
    },
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Replace {
    query: Query,
    replacement: String,
    files: Vec<Chosen>,
}

/// The matches to replace in a file, as the page shows them.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Chosen {
    path: String,
    hash: String,
    starts: HashSet<usize>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Replaced {
    /// How many matches were replaced.
    count: usize,
    /// All chosen files as they are now, also those without a match.
    files: Vec<FoundFile>,
    /// Why files were left out.
    problems: Vec<String>,
}

impl Query {
    fn matcher(&self) -> Result<RegexMatcher, Failure> {
        let mut builder = RegexMatcherBuilder::new();
        let builder = builder.case_insensitive(!self.is_case_sensitive).word(self.is_whole_word).fixed_strings(!self.is_regex);
        builder.multi_line(true).crlf(true).build(&self.text).map_err(|error| {
            let error = error.to_string();
            let reason = error.rsplit("error: ").next().unwrap_or(&error);
            Failure::new(StatusCode::BAD_REQUEST, format!("Invalid regular expression: {reason}"))
        })
    }
}

/// Calls `each` for every match with the captures in its line. The line has no end, and comes with its place in the text and its number.
/// The search ends when `each` returns false.
struct Matches<'a, Each> {
    matcher: &'a RegexMatcher,
    /// Where the searched text starts in the file.
    offset: usize,
    captures: RegexCaptures,
    each: Each,
}

impl<Each: FnMut(&RegexCaptures, &[u8], usize, u64) -> bool> Sink for Matches<'_, Each> {
    type Error = io::Error;

    fn matched(&mut self, _: &Searcher, found: &SinkMatch) -> io::Result<bool> {
        let line = found.bytes();
        // An empty match could be between both characters of a line end.
        let line = line.strip_suffix(b"\n").map_or(line, |line| line.strip_suffix(b"\r").unwrap_or(line));
        let (start, number) = (self.offset + found.absolute_byte_offset() as usize, found.line_number().unwrap_or_default());
        let mut goes_on = true;
        self.matcher.captures_iter(line, &mut self.captures, |captures| {
            let found = captures.get(0).expect("group 0 is the match");
            // An empty match can also be inside a character of several bytes.
            if found.is_empty() && line.get(found.start()).is_some_and(|byte| is_inside(*byte)) {
                return true;
            }
            goes_on = (self.each)(captures, line, start, number);
            goes_on
        })?;
        Ok(goes_on)
    }
}

fn for_each_match(matcher: &RegexMatcher, text: &[u8], each: impl FnMut(&RegexCaptures, &[u8], usize, u64) -> bool) {
    let captures = matcher.new_captures().expect("this matcher has no errors");
    let offset = if text.starts_with(BYTE_ORDER_MARK) { BYTE_ORDER_MARK.len() } else { 0 };
    // The searcher would not say by how much it has moved all places.
    let mut searcher = SearcherBuilder::new().line_terminator(LineTerminator::crlf()).bom_sniffing(false).build();
    let searched = searcher.search_slice(matcher, &text[offset..], Matches { matcher, offset, captures, each });
    searched.expect("a text in memory can always be searched");
}

/// Up to `max` matches of a text, and whether there are more. It ends early when `is_wanted` returns false.
fn matches_in(matcher: &RegexMatcher, text: &[u8], max: usize, is_wanted: impl Fn() -> bool) -> (Vec<Match>, bool) {
    let mut matches: Vec<Match> = Vec::new();
    let mut has_more = false;
    // Where the last match was in its line. A line of a large file can have thousands of them.
    let (mut last_line, mut counted, mut column) = (0, 0, 0);
    for_each_match(matcher, text, |captures, line, line_start, number| {
        has_more = matches.len() == max;
        if has_more || !is_wanted() {
            return false;
        }
        let found = captures.get(0).expect("group 0 is the match");
        if number != last_line {
            (last_line, counted, column) = (number, 0, 1);
        }
        column += utf16_length(&line[counted..found.start()]);
        counted = found.start();

        let from = found.start().saturating_sub(4 * MAX_BEFORE);
        let before = text_of(&line[from..found.start()]);
        let before = if from == 0 { before.trim_start() } else { &before };
        let shown = tail_str(before, MAX_BEFORE);
        let mark = if from > 0 || shown.len() < before.len() { "…" } else { "" };
        let clipped = |from: usize, to: usize| clip(&text_of(&line[from..to.min(from + 2 * MAX_TEXT)]), MAX_TEXT);
        matches.push(Match {
            start: line_start + found.start(),
            line: number,
            column,
            length: utf16_length(&line[found]),
            before: format!("{mark}{shown}"),
            text: clipped(found.start(), found.end()),
            after: clipped(found.end(), line.len()),
        });
        true
    });
    (matches, has_more)
}

/// Whether a byte of UTF-8 is not the first one of its character.
fn is_inside(byte: u8) -> bool {
    byte & 0xc0 == 0x80
}

/// A part of a line can begin inside a character.
fn text_of(part: &[u8]) -> String {
    let start = part.iter().take(3).position(|byte| !is_inside(*byte)).unwrap_or(0);
    String::from_utf8_lossy(&part[start..]).into_owned()
}

fn utf16_length(text: &[u8]) -> usize {
    String::from_utf8_lossy(text).encode_utf16().count()
}

/// What goes to the page while the search runs.
struct Output {
    page: mpsc::Sender<Bytes>,
    waiting: Vec<u8>,
    sent: Instant,
}

impl Output {
    fn add(&mut self, found: &Found) {
        serde_json::to_writer(&mut self.waiting, found).expect("these types have only text as keys");
        self.waiting.push(b'\n');
    }

    /// Returns false when nobody listens any more.
    fn send(&mut self) -> bool {
        self.sent = Instant::now();
        if self.waiting.is_empty() {
            !self.page.is_closed()
        } else {
            self.page.blocking_send(std::mem::take(&mut self.waiting).into()).is_ok()
        }
    }
}

/// Answers with a line of JSON for each file while the search runs, which ends when the page closes the connection.
pub fn search(project: Arc<Project>, Search { query, include, exclude }: Search) -> Result<Reply, Failure> {
    let matcher = query.matcher()?;
    let (page, mut found) = mpsc::channel(1);
    let mut output = Output { page, waiting: Vec::new(), sent: Instant::now() };
    tokio::task::spawn_blocking(move || match Scope::new(project.folder(), &include, &exclude) {
        Ok(scope) => search_folder(project.folder(), scope, &matcher, output),
        Err(invalid) => {
            output.add(&Found::Invalid(invalid));
            output.send();
        }
    });
    let frames = poll_fn(move |context| found.poll_recv(context).map(|bytes| bytes.map(|bytes| Ok(Frame::data(bytes)))));
    Ok(Response::new(StreamBody::new(frames).boxed_unsync()))
}

fn search_folder(folder: &Path, scope: Scope, matcher: &RegexMatcher, mut output: Output) {
    let (mut room, mut has_more, mut not_searched) = (MAX_MATCHES, false, Vec::new());
    let name = |path: &Path| path.strip_prefix(folder).unwrap_or(path).to_string_lossy().into_owned();
    let is_wanted = move |entry: &DirEntry| scope.has(entry.path(), entry.file_type().is_some_and(|kind| kind.is_dir()));
    let (mut walker, left_out) = walker(folder, is_wanted);
    for entry in walker.sort_by_file_name(|one, other| one.cmp(other)).build() {
        if has_more || (output.sent.elapsed() > SEND_AFTER && !output.send()) {
            break;
        }
        let entry = match entry {
            // A link leads to a file that has a place of its own, or out of the project.
            Ok(entry) if entry.file_type().is_some_and(|kind| kind.is_file()) => entry,
            Ok(_) => continue,
            Err(error) => {
                not_searched.extend(denied(error).map(|folder| name(&folder)));
                continue;
            }
        };
        let path = name(entry.path());
        let bytes = match files::read(entry.path()) {
            Ok(bytes) if files::is_binary(&bytes) => continue,
            // The page cannot name a file whose path is not UTF-8.
            Ok(bytes) if bytes.len() as u64 <= MAX_BYTES && entry.path().to_str().is_some() => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            _ => {
                not_searched.push(path);
                continue;
            }
        };
        let matches;
        (matches, has_more) = matches_in(matcher, &bytes, room, || !output.page.is_closed());
        if !matches.is_empty() {
            room -= matches.len();
            output.add(&Found::File(FoundFile { path, hash: files::hash(&bytes), matches }));
        }
    }
    not_searched.extend(left_out.lock().expect("a panic ends sai").iter().map(|path| name(path)));
    output.add(&Found::End { has_more, not_searched });
    output.send();
}

/// Replaces only what the page has shown. A file that has changed since is left out.
pub fn replace(project: &Project, Replace { query, replacement, files }: Replace) -> Result<Replaced, Failure> {
    let matcher = query.matcher()?;
    let (mut now, mut count, mut problems) = (Vec::new(), 0, Vec::new());
    for chosen in files {
        match replace_in(project, &matcher, &replacement, query.is_regex, &chosen) {
            Ok(()) => count += chosen.starts.len(),
            Err(failure) => problems.push(failure.error),
        }
        let bytes = project.resolve(&chosen.path).ok().and_then(|file| files::read(&file).ok()).unwrap_or_default();
        let (matches, _) = matches_in(&matcher, &bytes, MAX_MATCHES, || true);
        now.push(FoundFile { path: chosen.path, hash: files::hash(&bytes), matches });
    }
    Ok(Replaced { count, files: now, problems })
}

/// Holds up no save of another file while it looks for the matches, which can take long.
fn replace_in(project: &Project, matcher: &RegexMatcher, replacement: &str, is_regex: bool, chosen: &Chosen) -> Result<(), Failure> {
    let Chosen { path, hash, starts } = chosen;
    let TextFile { text: old, hash: found_hash } = files::open(project, Location { path: path.clone() })?;
    // `write` reads the file again and compares only that, so the new text could come from another version.
    if found_hash != *hash {
        return Err(files::has_changed(path));
    }
    let (old, mut left) = (old.as_bytes(), starts.len());
    let (mut new, mut copied) = (Vec::with_capacity(old.len()), 0);
    for_each_match(matcher, old, |captures, line, line_start, _| {
        let found = captures.get(0).expect("group 0 is the match").offset(line_start);
        if starts.contains(&found.start()) {
            new.extend_from_slice(&old[copied..found.start()]);
            copied = found.end();
            if is_regex {
                expand(replacement, line, captures, &mut new)
            } else {
                new.extend_from_slice(replacement.as_bytes())
            }
            left -= 1;
        }
        left > 0
    });
    new.extend_from_slice(&old[copied..]);

    let save = Save { path: path.clone(), text: files::text(path, new)?, hash: hash.clone() };
    files::write(project, &save, false).map(drop)
}

/// Adds a replacement with the groups that it names. A number without a group stays, and of `$12` only `$1` counts when there is no group 12.
fn expand(replacement: &str, line: &[u8], captures: &RegexCaptures, text: &mut Vec<u8>) {
    let mut copied = 0;
    for name in GROUP.captures_iter(replacement) {
        let (whole, name) = (name.get(0).expect("group 0 is the match"), &name[1]);
        let group = |digits: usize| name[..digits].parse().ok().filter(|group| (1..captures.len()).contains(group));
        let (group, digits) = match name {
            "&" => (0, 1),
            "$" => {
                text.extend_from_slice(&replacement.as_bytes()[copied..whole.start() + 1]);
                copied = whole.end();
                continue;
            }
            _ => match (1..=name.len()).rev().find_map(|digits| Some((group(digits)?, digits))) {
                Some(found) => found,
                None => continue,
            },
        };
        text.extend_from_slice(&replacement.as_bytes()[copied..whole.start()]);
        text.extend_from_slice(captures.get(group).map_or(&[], |found| &line[found]));
        copied = whole.start() + 1 + digits;
    }
    text.extend_from_slice(&replacement.as_bytes()[copied..]);
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::{Value, json};

    use super::*;
    use crate::files::TemporaryFolder;

    fn project(files: &[(&str, &[u8])]) -> (TemporaryFolder, Project) {
        let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        for (path, content) in files {
            let path = root.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let project = Project::new(root.path().into()).unwrap();
        (root, project)
    }

    /// `options` has `c` for the case, `w` for whole words and `r` for a regular expression.
    fn query(text: &str, options: &str) -> Query {
        let has = |option| options.contains(option);
        Query { text: text.into(), is_case_sensitive: has('c'), is_whole_word: has('w'), is_regex: has('r') }
    }

    /// The files with matches and the end.
    fn found(project: &Project, query: &Query) -> (Vec<Value>, Value) {
        let (page, mut found) = mpsc::channel(1000);
        let scope = Scope::new(project.folder(), "", "").unwrap();
        search_folder(project.folder(), scope, &query.matcher().unwrap(), Output { page, waiting: Vec::new(), sent: Instant::now() });
        let mut text = Vec::new();
        while let Ok(bytes) = found.try_recv() {
            text.extend_from_slice(&bytes);
        }
        let mut files: Vec<Value> = text.split_inclusive(|byte| *byte == b'\n').map(|line| serde_json::from_slice(line).unwrap()).collect();
        let end = files.pop().unwrap();
        (files, end)
    }

    /// Each match as `path:line:column before[match]after`.
    fn shown(project: &Project, text: &str, options: &str) -> Vec<String> {
        let row = |path: &Value, found: &Value| {
            let part = |name: &str| found[name].as_str().unwrap().to_string();
            let place = format!("{}:{}:{}", path.as_str().unwrap(), found["line"], found["column"]);
            format!("{place} {}[{}]{}", part("before"), part("text"), part("after"))
        };
        let (files, _) = found(project, &query(text, options));
        files.iter().flat_map(|file| file["matches"].as_array().unwrap().iter().map(|found| row(&file["path"], found))).collect()
    }

    /// Replaces the matches with these positions in the list of each file, or all. Returns the problems.
    fn replace_found(project: &Project, files: &[Value], query: Query, replacement: &str, positions: Option<&[usize]>) -> Vec<String> {
        let chosen = files.iter().map(|file| {
            let starts = file["matches"].as_array().unwrap().iter().map(|found| found["start"].clone());
            let starts = starts.enumerate().filter(|(at, _)| positions.is_none_or(|positions| positions.contains(at)));
            let starts: Vec<Value> = starts.map(|(_, start)| start).collect();
            serde_json::from_value(json!({ "path": file["path"], "hash": file["hash"], "starts": starts })).unwrap()
        });
        let input = Replace { query, replacement: replacement.into(), files: chosen.collect() };
        replace(project, input).unwrap().problems
    }

    /// What becomes of a file after all matches were replaced.
    fn replaced(content: &str, text: &str, options: &str, replacement: &str) -> String {
        let (root, project) = project(&[("a", content.as_bytes())]);
        let (files, _) = found(&project, &query(text, options));
        assert_eq!(replace_found(&project, &files, query(text, options), replacement, None), [""; 0]);
        fs::read_to_string(root.path().join("a")).unwrap()
    }

    #[test]
    fn a_search_shows_each_match_in_its_line() {
        let (_root, project) = project(&[
            ("b/one.rs", b"fn one() {}\r\n    let one = \"\xf0\x9f\x98\x80 One\"; // none"),
            ("a.txt", "x".repeat(300).as_bytes()),
            ("latin", b"caf\xe9 one"),
        ]);
        let expected = [
            "b/one.rs:1:4 fn [one]() {}",
            "b/one.rs:2:9 let [one] = \"😀 One\"; // none",
            // The symbol counts as two, as in the editor.
            "b/one.rs:2:19 …one = \"😀 [One]\"; // none",
            "b/one.rs:2:29 … One\"; // n[one]",
            "latin:1:6 caf\u{fffd} [one]",
        ];
        assert_eq!(shown(&project, "one", ""), expected);
        assert_eq!(shown(&project, "one", "cw"), [expected[0], expected[1], expected[4]]);
        assert_eq!(shown(&project, r"^\s+(\w+) one\b", "r"), ["b/one.rs:2:1 [    let one] = \"😀 One\"; // none"]);
        assert_eq!(shown(&project, "(", ""), ["b/one.rs:1:7 fn one[(]) {}"]);
        let long = shown(&project, "x{250}$", "r");
        assert_eq!(long, [format!("a.txt:1:51 …{}[{}…]", "x".repeat(12), "x".repeat(200))]);

        let error = query("a(", "r").matcher().unwrap_err().error;
        assert_eq!(error, "Invalid regular expression: unclosed group");
    }

    #[test]
    fn what_is_ignored_binary_or_too_large_is_left_out() {
        let large = [b"one ".as_slice(), &vec![b'a'; MAX_BYTES as usize]].concat();
        let (root, project) = project(&[
            (".git/config", b"one"),
            (".gitignore", b"*.log\n"),
            ("a.log", b"one"),
            ("binary", b"one\0"),
            ("large", &large),
            ("src/a", b"one"),
            (".hidden", b"one"),
            ("rules/.gitignore", &b"name\n".repeat(100_000)),
            ("rules/a", b"one"),
        ]);
        std::os::unix::fs::symlink("src/a", root.path().join("link")).unwrap();
        assert_eq!(shown(&project, "one", ""), [".hidden:1:1 [one]", "src/a:1:1 [one]"]);
        assert_eq!(found(&project, &query("one", "")).1, json!({ "type": "end", "hasMore": false, "notSearched": ["large", "rules"] }));
    }

    #[test]
    fn a_search_with_very_many_matches_ends() {
        let line = "a".repeat(MAX_MATCHES - 1);
        let (_root, project) = project(&[("1", line.as_bytes()), ("2", b"a"), ("3", b"b")]);
        assert_eq!(found(&project, &query("a", "")).1["hasMore"], false);
        fs::write(project.folder().join("3"), "aa").unwrap();
        let (files, end) = found(&project, &query("a", ""));
        assert_eq!((files.len(), &end["hasMore"]), (2, &json!(true)));

        // Nobody listens any more.
        let (page, found) = mpsc::channel(1);
        drop(found);
        let sent = Instant::now().checked_sub(SEND_AFTER * 2).unwrap();
        let mut output = Output { page, waiting: Vec::new(), sent };
        assert!(!output.send());
    }

    #[test]
    fn a_replacement_keeps_everything_else() {
        assert_eq!(replaced("\u{feff}one\r\ntwo one\none\r\n", "one", "", "1"), "\u{feff}1\r\ntwo 1\n1\r\n");
        assert_eq!(replaced("a \r\nb\t\n\r\nc  ", r"\s+$", "r", ""), "a\r\nb\n\r\nc");
        assert_eq!(replaced("a\r\n\r\nb", "^", "r", "> "), "> a\r\n> \r\n> b");
        assert_eq!(replaced("Käse käse", "KÄSE", "", "é"), "é é");
        assert_eq!(replaced("Kä", "x*", "r", "-"), "-K-ä-");
        // A dollar sign means something only with a regular expression.
        assert_eq!(replaced("a.b axb", "a.b", "", "$1$$"), "$1$$ axb");
    }

    #[test]
    fn a_byte_order_mark_is_not_a_part_of_the_first_line() {
        let text = "\u{feff}using A;\r\nusing B;\r\n";
        let (_root, project) = project(&[("a.cs", text.as_bytes()), ("mark", "\u{feff}".as_bytes())]);
        assert_eq!(shown(&project, "^using", "r"), ["a.cs:1:1 [using] A;", "a.cs:2:1 [using] B;"]);
        assert_eq!(shown(&project, "A", "c"), ["a.cs:1:7 using [A];"]);
        assert_eq!(replaced(text, "^", "r", "// "), "\u{feff}// using A;\r\n// using B;\r\n");
        assert_eq!(replaced(text, r"^using (\w)", "r", "$1"), "\u{feff}A;\r\nB;\r\n");
    }

    #[test]
    fn a_replacement_never_mixes_two_versions_of_a_file() {
        let version = |name: &str| format!("one {name}\n") + &name.repeat(2_000_000);
        let versions = ["A", "B"].map(version);
        let (root, project) = project(&[("a", versions[0].as_bytes())]);
        let (files, _) = found(&project, &query("one", ""));
        let (file, next) = (root.path().join("a"), root.path().join("next"));
        // The listed version comes back at another moment of each replacement.
        for delay in 0..40 {
            fs::write(&file, &versions[1]).unwrap();
            fs::write(&next, &versions[0]).unwrap();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(Duration::from_micros(500 * delay));
                    fs::rename(&next, &file).unwrap();
                });
                replace_found(&project, &files, query("one", ""), "new", None);
            });
            assert!(!fs::read_to_string(&file).unwrap().starts_with("new B"), "after {delay}");
        }
    }

    #[test]
    fn a_replacement_can_name_groups() {
        let swap = |replacement: &str| replaced("key: value", r"(\w+): (\w+)(!)?", "r", replacement);
        assert_eq!(swap("$2: $1"), "value: key");
        assert_eq!(swap("$1_$2s ${1}"), "key_values ${1}");
        assert_eq!(swap("[$&] $$1 $3$9$0 $12"), "[key: value] $1 $9$0 key2");
        assert_eq!(replaced("cat concat cat", "(c)at", "rw", "$1ow"), "cow concat cow");
    }

    #[test]
    fn only_what_was_shown_and_has_not_changed_is_replaced() {
        let (root, project) = project(&[("a", b"one one one"), ("b", b"one"), ("c", b"one"), ("latin", b"one \xe9")]);
        let read = |path: &str| fs::read(root.path().join(path)).unwrap();
        let (files, _) = found(&project, &query("one", ""));
        fs::write(root.path().join("b"), "one more").unwrap();
        fs::remove_file(root.path().join("c")).unwrap();

        let problems = replace_found(&project, &files, query("one", ""), "One", Some(&[0, 2]));
        assert_eq!(problems, ["b has changed on disk.", "c does not exist.", "latin is not UTF-8."]);
        assert_eq!((read("a"), read("b"), read("latin")), (b"One one One".into(), b"one more".into(), b"one \xe9".into()));
        assert!(!root.path().join("c").exists());

        // The same list counts only once.
        assert_eq!(replace_found(&project, &files[..1], query("one", ""), "1", None), ["a has changed on disk."]);
        let input = json!({ "path": "../a", "hash": "", "starts": [0] });
        let outside =
            replace_found(&project, &[json!({ "path": "../a", "hash": "", "matches": [input] })], query("one", ""), "1", Some(&[]));
        assert_eq!(outside, ["../a is outside of this project."]);
    }
}
