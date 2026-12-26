use std::cmp::Reverse;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant};

use ignore::{DirEntry, WalkBuilder};
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::text::composed;

/// Files and folders that a `FileIndex` knows.
pub const MAX_FILES: usize = 50_000;
const MAX_ITEMS: usize = 100;
const MAX_AGE: Duration = Duration::from_secs(5);
/// More than any `.gitignore` has.
const MAX_RULES: u64 = 10_000_000;

/// Walks through a folder without `.git` and what `.gitignore` names, also when it is in no repository.
pub fn walker(root: &Path) -> WalkBuilder {
    // The path can leave a repository with .. or through a link.
    let real = root.canonicalize().unwrap_or_else(|_| root.into());
    let in_repository = real.ancestors().any(|folder| folder.join(".git").exists());
    let can_read = !real.ancestors().any(has_endless_rules);
    let mut builder = WalkBuilder::new(root);
    builder.hidden(false).require_git(in_repository).ignore(can_read).git_ignore(can_read).filter_entry(is_walked);
    builder
}

/// What the walker looks at, for a filter that takes the place of its own.
pub fn is_walked(entry: &DirEntry) -> bool {
    entry.file_name() != ".git" && !(entry.file_type().is_some_and(|kind| kind.is_dir()) && has_endless_rules(entry.path()))
}

/// Whether a file with rules in this folder is none, such as a link to /dev/zero, which a cloned repository can have.
/// The walker would read it into memory without an end.
fn has_endless_rules(folder: &Path) -> bool {
    [".gitignore", ".ignore"].iter().any(|name| {
        let path = folder.join(name);
        path.metadata().is_ok_and(|file| match file.len() {
            // Files of /proc count as regular and empty.
            0 if file.is_file() => path.is_symlink(),
            size => !file.is_dir() && (!file.is_file() || size > MAX_RULES),
        })
    })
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
            self.paths = pending.recv().expect("a panic ends sai");
            self.built = Some(Instant::now());
        }
        self.paths.iter().map(String::as_str).filter(|path| !path.ends_with('/'))
    }

    /// Finds paths by a part of them. The path of a folder finds what is in it.
    pub fn search(&self, query: &str) -> Vec<(&str, Vec<u32>)> {
        let typed = composed(query);
        let is_folder = typed.ends_with('/') && self.paths.iter().any(|path| composed(path) == typed);
        let (folder, query) = if is_folder { (&*typed, "") } else { ("", query) };
        let is_inside = |path: &&str| composed(path).strip_prefix(folder).is_some_and(|rest| !rest.is_empty());
        let paths: Vec<&str> = self.paths.iter().map(String::as_str).filter(is_inside).collect();

        let ranked = rank(query, Config::DEFAULT.match_paths(), paths.iter().copied());
        ranked.into_iter().map(|(index, matched)| (paths[index], matched)).collect()
    }
}

fn list_files(cwd: &Path) -> Vec<String> {
    let entries = walker(cwd).build().flatten();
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

    #[test]
    fn rules_without_an_end_are_not_read() {
        let root = TemporaryFolder::new(&std::env::temp_dir()).unwrap();
        let place = |path: &str| root.path().join(path);
        for path in ["a", "a.log", "good/b", "good/b.log", "endless/c", "endless/inner/d"] {
            fs::create_dir_all(place(path).parent().unwrap()).unwrap();
            fs::write(place(path), "").unwrap();
        }
        fs::write(place("rules"), "*.log\n").unwrap();
        symlink("../rules", place("good/.gitignore")).unwrap();
        fs::write(place(".ignore"), "").unwrap();
        symlink("/dev/zero", place("endless/.gitignore")).unwrap();
        assert_eq!(list_files(root.path()), [".ignore", "a", "a.log", "good/", "rules", "good/.gitignore", "good/b"]);
        assert_eq!(list_files(&place("endless/inner")), ["d"]);

        // Files of /proc are regular. Without them, as on macOS, the link leads nowhere.
        symlink("/proc/self/pagemap", place(".gitignore")).unwrap();
        assert!(list_files(root.path()).contains(&"a".to_string()));
    }
}
