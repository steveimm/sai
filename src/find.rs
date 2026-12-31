use std::cmp::Reverse;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ignore::{DirEntry, WalkBuilder};
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::text::composed;

/// Files and folders that a `FileIndex` knows.
pub const MAX_FILES: usize = 50_000;
pub const MAX_ITEMS: usize = 100;
const MAX_AGE: Duration = Duration::from_secs(5);
/// How much the rules for a folder and all folders above it can cost, see `cost_of`. The library needs up to 3 KB of memory for each unit.
/// All templates of gitignore.io together cost 17,000.
const MAX_RULES: usize = 40_000;
/// More than any file with rules has with its comments.
const MAX_RULE_FILE: u64 = 10_000_000;

/// What a walk has left out, because its rules are too large or have no end, as a cloned repository can have them: folders,
/// or the largest file with rules when those above the first folder are too large. Then no rules count.
pub type LeftOut = Arc<Mutex<Vec<PathBuf>>>;

/// Walks through a folder without `.git` and what `.gitignore` names, also when it is in no repository, and without what is not wanted.
pub fn walker(root: &Path, is_wanted: impl Fn(&DirEntry) -> bool + Send + Sync + 'static) -> (WalkBuilder, LeftOut) {
    // The path can leave a repository with .. or through a link.
    let real = root.canonicalize().unwrap_or_else(|_| root.into());
    let in_repository = real.ancestors().any(|folder| folder.join(".git").exists());
    let above: Vec<_> = real.ancestors().flat_map(rules_in).collect();
    let cost = above.iter().fold(0, |sum: usize, (cost, _)| sum.saturating_add(*cost));
    let has_rules = cost <= MAX_RULES;
    let largest = above.into_iter().max_by_key(|(cost, _)| *cost).filter(|_| !has_rules);
    // The caller knows the folder by its own path, which can lead through a link.
    let largest = largest.map(|(_, path)| path.strip_prefix(&real).map(|own| root.join(own)).unwrap_or(path));
    let left_out = LeftOut::new(Mutex::new(largest.into_iter().collect()));

    // What the rules cost for each folder on the way to the present one.
    let (costs, own) = (Mutex::new(vec![cost]), left_out.clone());
    let filter = move |entry: &DirEntry| {
        if entry.file_name() == ".git" || !is_wanted(entry) {
            return false;
        }
        if !has_rules || !entry.file_type().is_some_and(|kind| kind.is_dir()) {
            return true;
        }
        let mut costs = costs.lock().unwrap();
        costs.truncate(entry.depth());
        let cost = rules_in(entry.path()).fold(costs[entry.depth() - 1], |sum, (cost, _)| sum.saturating_add(cost));
        costs.push(cost);
        if cost > MAX_RULES {
            own.lock().unwrap().push(entry.path().into());
        }
        cost <= MAX_RULES
    };
    let mut builder = WalkBuilder::new(root);
    builder.hidden(false).require_git(in_repository).ignore(has_rules).git_ignore(has_rules).filter_entry(filter);
    (builder, left_out)
}

/// The files with rules in a folder, and what these cost.
fn rules_in(folder: &Path) -> impl Iterator<Item = (usize, PathBuf)> {
    [".gitignore", ".ignore"].into_iter().map(|name| folder.join(name)).map(|path| (cost_of_rules(&path), path))
}

/// What the rules in a file cost. What cannot be opened has none, and what has no end more than any limit.
fn cost_of_rules(path: &Path) -> usize {
    let Ok(found) = path.metadata() else { return 0 };
    let is_null = || Path::new("/dev/null").metadata().is_ok_and(|null| null.rdev() == found.rdev());
    if found.is_dir() || (found.file_type().is_char_device() && is_null()) {
        return 0;
    }
    // Opening a pipe would wait.
    if !found.is_file() {
        return usize::MAX;
    }
    let Ok(file) = File::open(path) else { return 0 };
    let mut text = Vec::new();
    match file.take(MAX_RULE_FILE + 1).read_to_end(&mut text) {
        Ok(size) if size as u64 <= MAX_RULE_FILE => text.split(|byte| *byte == b'\n').map(cost_of).sum(),
        _ => usize::MAX,
    }
}

/// Wildcards need the most memory, and names the least.
fn cost_of(rule: &[u8]) -> usize {
    if rule.is_empty() || rule.starts_with(b"#") {
        return 0;
    }
    1 + rule.len() / 8 + rule.iter().filter(|byte| b"*?[]{},\\".contains(byte)).count()
}

/// The form in which a path fits to a pattern, see `composed`.
pub fn composed_path(path: &Path) -> PathBuf {
    path.to_str().map_or_else(|| path.into(), |path| composed(path).into_owned().into())
}

/// The path that the user may not read, when this is the reason for an error of the walker.
pub fn denied(error: ignore::Error) -> Option<PathBuf> {
    let is_denied = error.io_error().is_some_and(|error| error.kind() == ErrorKind::PermissionDenied);
    if is_denied { path_of(error) } else { None }
}

fn path_of(error: ignore::Error) -> Option<PathBuf> {
    match error {
        ignore::Error::WithDepth { err, .. } => path_of(*err),
        ignore::Error::WithPath { path, .. } => Some(path),
        _ => None,
    }
}

/// Runs slow file system work on its own thread.
pub fn background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (sender, receiver) = channel();
    thread::spawn(move || drop(sender.send(work())));
    receiver
}

/// Positions and matched graphemes of the best candidates.
/// Names that start with the query come first.
pub fn rank<'a>(query: &str, config: Config, candidates: impl Iterator<Item = &'a str>) -> Vec<(usize, Vec<u32>)> {
    let query = &*composed(query);
    let mut matcher = Matcher::new(config);
    let pattern = Pattern::new(query, CaseMatching::Ignore, Normalization::Smart, AtomKind::Fuzzy);
    let mut buffer = Vec::new();
    let mut found = Vec::new();
    for (index, candidate) in candidates.map(composed).enumerate() {
        let Some(score) = pattern.score(Utf32Str::new(&candidate, &mut buffer), &mut matcher) else { continue };
        let name = candidate.trim_end_matches('/').rsplit('/').next().unwrap_or(&candidate);
        let prefix = name.get(..query.len()).is_some_and(|start| start.eq_ignore_ascii_case(query));
        let length = if query.is_empty() { 0 } else { candidate.len() };
        found.push((Reverse(prefix), Reverse(score), length, index, candidate));
    }
    found.sort_unstable();
    found.truncate(MAX_ITEMS);

    let mut matched = |candidate: &str| {
        let mut indices = Vec::new();
        pattern.indices(Utf32Str::new(candidate, &mut buffer), &mut matcher, &mut indices);
        indices
    };
    found.into_iter().map(|(.., index, candidate)| (index, matched(&candidate))).collect()
}

/// Files and folders of the working directory, listed on a background thread.
pub struct FileIndex {
    cwd: PathBuf,
    paths: Vec<String>,
    built: Option<Instant>,
    pending: Option<Receiver<Vec<String>>>,
}

impl FileIndex {
    pub fn new(cwd: PathBuf) -> Self {
        Self { cwd, paths: Vec::new(), built: None, pending: None }
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn scanning(&self) -> bool {
        self.pending.is_some()
    }

    /// Starts a scan when the list is missing or old.
    pub fn refresh(&mut self) {
        if self.pending.is_none() && self.built.is_none_or(|built| built.elapsed() > MAX_AGE) {
            let cwd = self.cwd.clone();
            self.pending = Some(background(move || list_files(&cwd)));
        }
    }

    /// Takes the result of a finished scan, true when there was one.
    pub fn poll(&mut self) -> bool {
        let Some(pending) = &self.pending else { return false };
        match pending.try_recv() {
            Ok(paths) => self.paths = paths,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {}
        }
        self.pending = None;
        self.built = Some(Instant::now());
        true
    }

    /// Whether there can be more files than it knows.
    pub fn is_full(&self) -> bool {
        self.paths.len() == MAX_FILES
    }

    /// All files. When the list is missing or old, this waits for a new one.
    pub fn files(&mut self) -> impl Iterator<Item = &str> {
        self.refresh();
        if let Some(pending) = self.pending.take() {
            self.paths = pending.recv().unwrap();
            self.built = Some(Instant::now());
        }
        self.paths.iter().map(String::as_str).filter(|path| !path.ends_with('/'))
    }

    /// Finds paths by a part of them. The path of a folder finds what is in it.
    pub fn search(&self, query: &str) -> Vec<(&str, Vec<u32>)> {
        let typed = composed(query);
        let is_folder = typed.ends_with('/') && self.paths.iter().any(|path| composed(path) == typed);
        let (folder, query) = if is_folder { (&*typed, "") } else { ("", query) };
        // An empty folder has every path inside, so they need no normalizing.
        let is_inside = |path: &&str| folder.is_empty() || composed(path).strip_prefix(folder).is_some_and(|rest| !rest.is_empty());
        let paths: Vec<&str> = self.paths.iter().map(String::as_str).filter(is_inside).collect();

        let ranked = rank(query, Config::DEFAULT.match_paths(), paths.iter().copied());
        ranked.into_iter().map(|(index, matched)| (paths[index], matched)).collect()
    }
}

fn list_files(cwd: &Path) -> Vec<String> {
    let entries = walker(cwd, |_| true).0.build().flatten();
    let path = |entry: ignore::DirEntry| {
        let path = entry.path().strip_prefix(cwd).ok()?.to_str()?;
        let folder = entry.file_type().is_some_and(|kind| kind.is_dir());
        let usable = !path.is_empty() && !path.contains(char::is_control);
        usable.then(|| if folder { format!("{path}/") } else { path.to_string() })
    };
    let mut paths: Vec<String> = entries.filter_map(path).take(MAX_FILES).collect();
    paths.sort_by_cached_key(|path| (path.trim_end_matches('/').matches('/').count(), path.to_lowercase()));
    paths
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::files::TemporaryFolder;

    /// Files with rules that hold these bytes, and `a.txt`, `a.log`, `sub/b.txt`, `sub/b.log` and `sub/deep/c.txt` next to them.
    fn walked(rules: &[(&str, &str)], links: &[(&str, &str)]) -> (String, Vec<String>) {
        let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        fs::create_dir_all(root.path().join("sub/deep")).unwrap();
        for file in ["a.txt", "a.log", "sub/b.txt", "sub/b.log", "sub/deep/c.txt"] {
            fs::write(root.path().join(file), "").unwrap();
        }
        rules.iter().for_each(|(path, text)| fs::write(root.path().join(path), text).unwrap());
        links.iter().for_each(|(path, target)| symlink(target, root.path().join(path)).unwrap());

        let (walker, left_out) = walker(root.path(), |_| true);
        let name = |path: &Path| path.strip_prefix(root.path()).unwrap().to_str().unwrap().to_string();
        let files = walker.build().flatten().filter(|entry| entry.file_type().unwrap().is_file());
        let mut names: Vec<_> = files.map(|entry| name(entry.path())).filter(|name| !name.ends_with("ignore")).collect();
        names.sort();
        let left_out = left_out.lock().unwrap().iter().map(|path| name(path)).collect();
        (names.join(" "), left_out)
    }

    const ALL: &str = "a.log a.txt sub/b.log sub/b.txt sub/deep/c.txt";
    const WITHOUT_LOGS: &str = "a.txt sub/b.txt sub/deep/c.txt";

    #[test]
    fn rules_that_are_empty_or_linked_leave_nothing_out() {
        let logs = [(".gitignore", "*.log\n"), ("empty", ""), ("rules", "*.log\n")];
        // Each link is at the top next to the rules, and then below.
        for target in ["empty", "/dev/null", "gone", ".ignore"] {
            assert_eq!(walked(&logs[1..2], &[(".ignore", target)]).1, [""; 0], "{target}");
            let (names, left_out) = walked(&logs, &[(".ignore", target)]);
            assert_eq!((names.replace(" empty", "").replace(" rules", ""), left_out), (WITHOUT_LOGS.into(), vec![]), "{target}");
            let below = target.replace("empty", "../empty");
            let (names, left_out) = walked(&logs, &[("sub/.gitignore", &below)]);
            assert_eq!((names.replace(" empty", "").replace(" rules", ""), left_out), (WITHOUT_LOGS.into(), vec![]), "{target}");
        }
        assert_eq!(walked(&[("sub/.gitignore", "*.log")], &[(".ignore", "sub/.gitignore")]), (WITHOUT_LOGS.into(), vec![]));
        assert_eq!(walked(&[(".gitignore", "# *.log")], &[]), (ALL.into(), vec![]));
        let comments = "# a comment\n".repeat(200_000) + "*.log\n";
        assert_eq!(walked(&[(".gitignore", &comments)], &[]), (WITHOUT_LOGS.into(), vec![]));
    }

    #[test]
    fn rules_that_need_too_much_memory_are_left_out_with_their_folder() {
        let rules = |cost: usize| "*.log\n".to_string() + &("name".repeat(1000) + "\n").repeat(cost / 501 + 1);
        let (large, whole) = (rules(MAX_RULES * 2 / 3), rules(MAX_RULES));
        assert_eq!(walked(&[(".gitignore", &large)], &[]), (WITHOUT_LOGS.into(), vec![]));
        assert_eq!(walked(&[("sub/.gitignore", &whole)], &[]), ("a.log a.txt".into(), vec!["sub".into()]));
        // A short text with many wildcards costs as much. Those of all folders on the way count together.
        assert_eq!(walked(&[("sub/.gitignore", &"a*?b".repeat(MAX_RULES / 2))], &[]).1, ["sub"]);
        let both = [(".gitignore", &*large), ("sub/.ignore", "*.log\n"), ("sub/deep/.gitignore", &large)];
        assert_eq!(walked(&both, &[]), ("a.txt sub/b.txt".into(), vec!["sub/deep".into()]));
        assert_eq!(walked(&[(".gitignore", &large), (".ignore", &whole)], &[]), (ALL.into(), vec![".ignore".into()]));

        for target in ["/dev/zero", "/proc/self/pagemap"] {
            if Path::new(target).exists() {
                assert_eq!(walked(&[], &[("sub/.gitignore", target)]), ("a.log a.txt".into(), vec!["sub".into()]));
                assert_eq!(walked(&[], &[(".gitignore", target)]), (ALL.into(), vec![".gitignore".into()]));
            }
        }
    }

    #[test]
    fn a_pipe_in_place_of_rules_is_not_opened() {
        let root = TemporaryFolder::new(&std::env::temp_dir()).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(root.path().join(".gitignore")).status().unwrap().success());
        assert_eq!(list_files(root.path()), [".gitignore"]);
    }
}
