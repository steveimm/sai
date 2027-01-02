use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hyper::StatusCode;
use serde::{Deserialize, Serialize};

use crate::web::api::{Failure, Nothing, Reply};
use crate::web::files::{self, MAX_BYTES, MAX_OPEN};
use crate::web::git::commits::{self, Commit};
use crate::web::git::hidden::Hidden;
use crate::web::git::trash;
use crate::web::git::{ChangedFile, Place, failure, paths_in, read, read_bytes, read_file, shown, state_now};
use crate::web::project::Project;
use crate::web::work;

/// Without it, git reads `*` in a path as a pattern. Hooks get it too, so commit and push do not have it.
pub const LITERAL: &str = "--literal-pathspecs";
/// Paths come from the standard input, because there can be more than fit into the arguments of a program.
const PATHS: [&str; 2] = ["--pathspec-from-file=-", "--pathspec-file-nul"];
const RESET: [&[&str]; 2] = [&[LITERAL, "reset", "--quiet"], &PATHS];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Changes {
    /// Null when no branch is checked out.
    pub branch: Option<String>,
    pub upstream: Option<String>,
    /// How many commits are not pushed. Null when the branch is not in its upstream yet, so it has to be published.
    pub ahead: Option<usize>,
    pub behind: usize,
    /// Whether there is a remote repository to push to.
    pub has_remote: bool,
    /// A merge can be committed when nothing is staged, because all conflicts can end with what was there before.
    pub is_merging: bool,
    pub staged: Vec<Change>,
    pub changed: Vec<Change>,
    /// The latest one comes first.
    pub commits: Vec<Commit>,
    /// Only in a folder without a repository. Then the changes are those since the state that the user has accepted.
    pub hidden: Option<Hidden>,
    /// Whether this folder is one that its repository ignores. Then git does not name new files.
    pub is_ignored: bool,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Change {
    path: String,
    /// The name before it was renamed or copied.
    old_path: Option<String>,
    letter: char,
    /// An action needs it, so that it only applies to the change that the page has shown.
    id: String,
}

#[derive(Deserialize)]
pub struct Files {
    pub files: Vec<Shown>,
}

/// A change as the page has shown it.
#[derive(Deserialize)]
pub struct Shown {
    path: String,
    id: String,
}

#[derive(Deserialize)]
pub struct Side {
    path: String,
    staged: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct OfChange {
    path: String,
    staged: bool,
    is_before: bool,
    /// As in `Opening`.
    #[serde(default)]
    known: String,
    #[serde(default)]
    is_wanted: bool,
}

/// A file before and after its change.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Sides {
    pub before: String,
    pub after: String,
    /// What has changed besides the text.
    pub note: Option<String>,
    /// Whether `after` is the text of a file on disk that the page can open with this path. That of a link is only where it leads.
    pub can_edit: bool,
}

pub async fn list(project: Arc<Project>, _: Nothing) -> Result<Changes, Failure> {
    let folder = project.folder();
    let state = project.repository.state(folder).await?;
    let is_hidden = state.hidden.is_some();
    let commits = if state.commit.is_some() { commits::latest(folder, &state).await? } else { Vec::new() };

    let side = |staged: bool| {
        let change = |file: &ChangedFile| {
            let old_path = file.old_path(staged).map(shown);
            Some(Change { path: file.name(), old_path, letter: file.letter(staged)?, id: file.id(staged) })
        };
        state.files.iter().filter_map(change).collect()
    };
    Ok(Changes {
        staged: if is_hidden { Vec::new() } else { side(true) },
        changed: side(false),
        branch: state.branch,
        upstream: state.upstream,
        ahead: state.ahead_behind.map(|(ahead, _)| ahead),
        behind: state.ahead_behind.map_or(0, |(_, behind)| behind),
        has_remote: state.has_remote,
        is_merging: state.unfinished == Some("merging"),
        commits,
        hidden: state.hidden,
        is_ignored: !is_hidden && read(folder, ["check-ignore", "--quiet", "."]).await.is_ok(),
    })
}

/// The change of a file, or the file without one, and where its versions are.
async fn find(project: &Arc<Project>, path: String, staged: bool) -> Result<(Place, ChangedFile), Failure> {
    let state = project.repository.state(project.folder()).await?;
    let place = state.place(project.folder());
    // After `git rm --cached`, a file is in the state twice, with one letter each.
    let file = state.files.into_iter().filter(|file| file.name() == path).max_by_key(|file| file.letter(staged).is_some());
    if let Some(file) = file {
        return Ok((place, file));
    }
    let (project, wanted) = (project.clone(), path.clone());
    work::on_disk(move || project.resolve(wanted)).await?;
    Ok((place, ChangedFile { path: path.into(), ..ChangedFile::default() }))
}

/// What git calls the version of a file, such as `HEAD:./src/main.rs`.
pub fn version_of(name: &str, path: &Path) -> OsString {
    let mut version = OsString::from(name);
    version.push(":./");
    version.push(path);
    version
}

/// One side of a change as it is, for a picture, a video, a sound or a PDF.
pub async fn bytes(project: Arc<Project>, wanted: OfChange) -> Result<Reply, Failure> {
    let OfChange { path, staged, is_before, known, is_wanted } = wanted;
    let (place, file) = find(&project, path, staged).await?;
    if !staged && !is_before {
        return files::bytes_at(project, &file.path, file.name(), known, is_wanted).await;
    }
    let letter = file.letter(staged);
    let version = match (is_before, letter) {
        (true, Some('A' | 'U')) | (false, Some('D')) => return Err(no_version()),
        (true, Some('!')) => version_of(":2", &file.path),
        (true, Some(_)) => version_of(if staged { "HEAD" } else { "" }, file.old_path(staged).unwrap_or(&file.path)),
        _ => version_of("", &file.path),
    };
    // The own branch can have deleted a file with a conflict, and the change can be gone in the meantime.
    let can_be_missing = matches!(letter, Some('!') | None);
    let bytes = read_file(&place, &version, MAX_OPEN).await.map_err(|error| if can_be_missing { no_version() } else { error })?;
    files::bytes_of_version(&file.name(), bytes, &known, is_wanted)
}

pub fn no_version() -> Failure {
    Failure::new(StatusCode::NOT_FOUND, "There is no such version.")
}

/// What the page shows of a file. After its last change is gone, both sides are the same.
pub async fn file(project: Arc<Project>, Side { path, staged }: Side) -> Result<Sides, Failure> {
    let (place, file) = find(&project, path, staged).await?;
    let version = async |name: &str, path: &Path| {
        let version = version_of(name, path);
        if file.is_submodule {
            return read(&place, [OsStr::new("rev-parse"), &version]).await.map(|commit| submodule(&commit));
        }
        files::text(&shown(path), read_file(&place, &version, MAX_BYTES).await?, MAX_BYTES)
    };
    let latest = async || {
        if staged { Ok((version("", &file.path).await?, false)) } else { on_disk(&project, &file.path).await }
    };
    let Some(letter) = file.letter(staged) else {
        let (after, can_edit) = if staged { latest().await.unwrap_or_default() } else { latest().await? };
        // What the user has just saved is not in the state yet, but the staged version tells what is new in it.
        let before = version("", &file.path).await.unwrap_or_else(|_| after.clone());
        return Ok(Sides { before, after, note: None, can_edit });
    };

    let before = async {
        match letter {
            'A' | 'U' => Ok(String::new()),
            // Of a conflict, this is the version of the own branch. There is none when it was deleted there.
            '!' => Ok(version(":2", &file.path).await.unwrap_or_default()),
            _ => version(if staged { "HEAD" } else { "" }, file.old_path(staged).unwrap_or(&file.path)).await,
        }
    };
    let after = async { if letter == 'D' { Ok((String::new(), false)) } else { latest().await } };
    let (before, (after, can_edit)) = tokio::try_join!(before, after)?;

    let (old_ends, new_ends) = (line_ends(&before), line_ends(&after));
    let mut are_ends_seen = true;
    if have_other_ends(&before, &after) && !staged && old_ends[0] != new_ends[0] {
        // With settings such as `core.autocrlf`, git does not see it, and then CRLF makes no difference in the number of lines.
        let count = async |ends: Option<&str>| {
            let args = [LITERAL, "diff", "--no-ext-diff", "--no-textconv", "--numstat"].into_iter().chain(ends).chain(["--"]);
            read(&place, args.map(OsStr::new).chain([file.path.as_os_str()])).await
        };
        let all = count(None).await?;
        // Without any other change, only the note says why the file is in the list.
        are_ends_seen = all.is_empty() || all != count(Some("--ignore-cr-at-eol")).await?;
    }
    let note = note(file.new_mode(staged), &before, &after, are_ends_seen);
    Ok(Sides { before, after, note, can_edit })
}

/// What has changed besides the text.
pub fn note(modes: Option<(&str, &str)>, before: &str, after: &str, are_ends_seen: bool) -> Option<String> {
    let mut notes: Vec<_> = modes.map(|(old, new)| format!("The mode has changed from {old} to {new}.")).into_iter().collect();
    if are_ends_seen && have_other_ends(before, after) {
        notes.push("The line ends have changed.".into());
    }
    // The page leaves it out, because it is no character of the text.
    if before.starts_with('\u{feff}') != after.starts_with('\u{feff}') && !before.is_empty() && !after.is_empty() {
        notes.push("The byte order mark has changed.".into());
    }
    (!notes.is_empty()).then(|| notes.join(" "))
}

fn have_other_ends(before: &str, after: &str) -> bool {
    let (old, new) = (line_ends(before), line_ends(after));
    old != new && old.contains(&true) && new.contains(&true)
}

/// Which kinds of line ends a text has: CRLF, LF and CR. The page shows all of them the same.
fn line_ends(text: &str) -> [bool; 3] {
    let pairs = text.matches("\r\n").count();
    [pairs > 0, text.matches('\n').count() > pairs, text.matches('\r').count() > pairs]
}

/// As `git diff` shows it.
pub fn submodule(commit: &str) -> String {
    format!("Subproject commit {commit}")
}

/// The file as git sees it, and whether the page can edit it. The text of a link is where it leads, and a folder is a repository.
async fn on_disk(project: &Arc<Project>, path: &Path) -> Result<(String, bool), Failure> {
    let (project, wanted) = (project.clone(), path.to_path_buf());
    let find = move || {
        let place = project.place(wanted)?;
        let is_folder = place.symlink_metadata().is_ok_and(|metadata| metadata.is_dir());
        Ok((place, is_folder))
    };
    let (place, is_folder) = work::on_disk(find).await?;
    if is_folder {
        return read(place.as_path(), ["rev-parse", "HEAD"]).await.map(|commit| (submodule(&commit), false));
    }

    // Another file can have the name that the page has for one that is not UTF-8.
    let is_plain = path.to_str().is_some();
    let look = move || -> io::Result<(Vec<u8>, bool)> {
        let metadata = place.symlink_metadata()?;
        if metadata.is_symlink() {
            return Ok((place.read_link()?.into_os_string().into_encoded_bytes(), false));
        }
        Ok((files::read(&place, MAX_BYTES)?, is_plain))
    };
    match work::on_disk(look).await {
        Ok((bytes, can_edit)) => Ok((files::text(&shown(path), bytes, MAX_BYTES)?, can_edit)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok((String::new(), false)),
        Err(error) => Err(failure(format!("Cannot read {}: {error}", shown(path)))),
    }
}

pub struct Chosen {
    /// The repository to which the action belongs.
    pub place: Place,
    pub hidden: Option<Hidden>,
    has_commit: bool,
    /// Those whose change is still the one that the page has shown.
    pub files: Vec<ChangedFile>,
    /// All others in the state.
    others: Vec<ChangedFile>,
    /// What to say about the first one that has another change by now.
    pub problem: Option<String>,
}

pub async fn chosen(project: &Project, Files { files }: Files, staged: bool) -> Result<Chosen, Failure> {
    let mut wanted: HashMap<String, String> = files.into_iter().map(|file| (file.id, file.path)).collect();
    let is_wanted = |file: &ChangedFile| file.letter(staged).is_some() && wanted.remove(&file.id(staged)).is_some();
    let state = state_now(project.folder()).await?;
    let (place, hidden, has_commit) = (state.place(project.folder()), state.hidden, state.commit.is_some());
    let (files, others) = state.files.into_iter().partition(is_wanted);
    let problem = wanted.into_values().min().map(|path| {
        // The page has shown something old.
        project.repository.look();
        format!("{path} has changed in the meantime, so nothing was done to it.")
    });
    Ok(Chosen { place, hidden, has_commit, files, others, problem })
}

/// Runs a git that changes these paths.
async fn change<'a>(project: &Project, place: &Place, args: &[&str], paths: impl IntoIterator<Item = &'a Path>) -> Result<(), Failure> {
    let paths: Vec<&[u8]> = paths.into_iter().map(|path| path.as_os_str().as_bytes()).collect();
    if paths.is_empty() {
        return Ok(());
    }
    project.repository.change(place, args, paths.join(&0)).await.map(drop)
}

/// Takes exactly these paths out of the index. For `git add` and `git reset`, a path is also a folder with all that is in it.
pub async fn forget<'a>(project: &Project, place: &Place, paths: impl IntoIterator<Item = &'a Path>) -> Result<(), Failure> {
    change(project, place, &["update-index", "--force-remove", "-z", "--stdin"], paths).await
}

pub fn result(problem: Option<String>) -> Result<(), Failure> {
    problem.map_or(Ok(()), |problem| Err(failure(problem)))
}

/// The index of a hidden repository is what the user has accepted, so staging there would do something else.
fn refuse_hidden(place: &Place) -> Result<(), Failure> {
    result(place.is_hidden().then(|| "This folder has no git repository.".into()))
}

pub async fn stage(project: Arc<Project>, files: Files) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    let chosen = chosen(&project, files, false).await?;
    refuse_hidden(&chosen.place)?;
    add(&project, chosen).await
}

/// Stages all changes that the page has shown, and nothing when one of them is another one by now or cannot be staged.
/// The caller holds the lock of the index.
pub async fn stage_all(project: &Project, files: Files) -> Result<(), Failure> {
    let chosen = chosen(project, files, false).await?;
    refuse_hidden(&chosen.place)?;
    result(chosen.problem.clone())?;
    let mut all = chosen.files.iter().chain(&chosen.others);
    // The page has shown that nothing is staged.
    if let Some(file) = all.clone().find(|file| file.staged.is_some()) {
        return Err(failure(format!("{} is staged by now, so nothing was committed.", file.name())));
    }
    if let Some(file) = all.find(|file| file.changed == Some('!')) {
        return Err(failure(format!("{} has a conflict. Solve and stage it first.", file.name())));
    }
    result(chosen.files.iter().find_map(only_inside))?;
    // A commit takes what is staged in the whole repository, and the list has only this folder.
    let staged = read_bytes(&chosen.place, ["diff", "--cached", "--no-ext-diff", "--no-relative", "--name-only", "-z"]).await?;
    if let Some(path) = paths_in(&staged).next() {
        return Err(staged_outside(path));
    }

    let place = chosen.place.clone();
    let removed: Vec<_> = chosen.files.iter().filter_map(removed_first).map(Path::to_path_buf).collect();
    let added = add(project, chosen).await;
    if added.is_err() {
        // Else the next commit would have only these.
        change(project, &place, &RESET.concat(), removed.iter().map(PathBuf::as_path)).await?;
    }
    added
}

/// Refuses when a path outside of the project folder is staged, which a commit would take too.
pub async fn refuse_staged_outside(folder: &Path) -> Result<(), Failure> {
    let prefix = read(folder, ["rev-parse", "--show-prefix"]).await?;
    let staged = read_bytes(folder, ["diff", "--cached", "--no-ext-diff", "--no-relative", "--name-only", "-z"]).await?;
    let prefix = prefix.trim_end_matches('\n');
    if let Some(path) = paths_in(&staged).find(|path| !path.as_os_str().as_bytes().starts_with(prefix.as_bytes())) {
        return Err(staged_outside(path));
    }
    Ok(())
}

fn staged_outside(path: &Path) -> Failure {
    failure(format!("{} outside of this folder is staged, so nothing was committed. Stage the changes to commit it too.", shown(path)))
}

/// What to say about a submodule with changes that git cannot stage here.
fn only_inside(file: &ChangedFile) -> Option<String> {
    let is_inside = file.changed == Some('M') && file.is_submodule && !file.has_new_commit;
    is_inside.then(|| format!("{} is a repository of its own, so its changes have to be committed there.", file.name()))
}

/// What leaves the index before anything is added. A link or a file can be in place of its folder, or a repository in place of a file.
fn removed_first(file: &ChangedFile) -> Option<&Path> {
    if file.changed == Some('T') { Some(&file.path) } else { file.gone_path(false) }
}

async fn add(project: &Project, Chosen { place, files, problem, .. }: Chosen) -> Result<(), Failure> {
    forget(project, &place, files.iter().filter_map(removed_first)).await?;
    // `git add` would compare each path with each file, which takes long for thousands of them.
    let there = files.iter().filter(|file| file.changed != Some('D')).map(|file| &*file.path);
    change(project, &place, &["update-index", "--add", "--remove", "--replace", "-z", "--stdin"], there).await?;

    result(files.iter().find_map(only_inside).or(problem))
}

/// `git restore --staged` would do the same as `git reset`, but not before the first commit.
pub async fn unstage(project: Arc<Project>, files: Files) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    let Chosen { place, mut files, others, mut problem, .. } = chosen(&project, files, true).await?;
    refuse_hidden(&place)?;
    let is_new = |file: &ChangedFile| matches!(file.staged, Some('A' | 'R' | 'C'));

    // A file cannot be in the index together with a folder of the same name, so git would drop what is staged there.
    files.retain(|file| {
        let Some(gone) = file.gone_path(true) else { return true };
        let mut staged = others.iter().filter(|other| is_new(other));
        let taken = staged.find(|other| other.path.starts_with(gone) || gone.starts_with(&other.path));
        if let Some(other) = taken {
            problem = Some(format!("{} is staged at the place of {}, so unstage it first.", other.name(), shown(gone)));
        }
        taken.is_none()
    });

    forget(&project, &place, files.iter().filter(|file| is_new(file)).map(|file| &*file.path)).await?;
    let back = files.iter().filter_map(|file| if is_new(file) { file.gone_path(true) } else { Some(&file.path) });
    change(&project, &place, &RESET.concat(), back).await?;
    result(problem)
}

/// Goes on without the files that cannot be discarded, and names one of them at the end.
/// What git does not have goes to the trash, because nothing else could bring it back.
pub async fn discard(project: Arc<Project>, files: Files) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    let Chosen { place, has_commit, files, mut problem, .. } = chosen(&project, files, false).await?;
    let (mut new, mut back) = (Vec::new(), Vec::new());
    for file in files {
        match file.changed {
            Some('!') => problem = Some(format!("{} has a conflict, so there is no single version to go back to.", file.name())),
            _ if file.is_submodule => problem = Some(format!("{} is a repository of its own, so git does not change it.", file.name())),
            // There is no earlier state to go back to, and after `git init`, these are all files of the folder.
            Some('A' | 'R' | 'C' | 'U') if !has_commit && !place.is_hidden() => {
                problem = Some(format!("{} was not deleted, because there is no commit yet.", file.name()));
            }
            // After `git add --intent-to-add`, git knows only the name, and restoring would empty the file.
            Some('A' | 'R' | 'C' | 'U') => {
                back.extend(file.gone_path(false).map(Path::to_path_buf));
                new.push(file);
            }
            _ => back.push(file.path),
        }
    }

    // Files that a `.gitignore` ignores again after it is back, such as `.env`, are no change any more, so they stay.
    let (rules, back): (Vec<_>, Vec<_>) = back.into_iter().partition(|path| path.file_name() == Some(OsStr::new(".gitignore")));
    if !rules.is_empty() {
        problem = problem.or(restore(&project, &place, rules).await?);
        let state = state_now(project.folder()).await?;
        let still: HashSet<_> = state.files.into_iter().filter(|file| file.changed.is_some()).map(|file| file.path).collect();
        new.retain(|file| still.contains(&file.path));
    }

    let folder = project.folder().to_path_buf();
    let take_away = move || {
        // A link to a folder is a file for git.
        let is_folder = |file: &&ChangedFile| kind_of(&folder.join(&file.path)).is_some_and(|kind| kind.is_dir());
        let (repositories, files): (Vec<_>, Vec<_>) = new.iter().partition(is_folder);
        let kept = repositories.first().map(|file| format!("{} is a repository of its own, so git does not delete it.", file.name()));
        let paths = files.iter().filter(|file| !has_other_parent(&folder, &file.path)).map(|file| folder.join(&file.path)).collect();
        let left = trash::send(&folder, paths);
        let left = left.into_iter().filter(|(path, _)| path.symlink_metadata().is_ok()).map(|(path, reason)| {
            let name = shown(path.strip_prefix(&folder).unwrap_or(&path));
            format!("{name} was not deleted, because it cannot go to the trash: {reason}")
        });
        let left = left.min();
        new.retain(|file| folder.join(&file.path).symlink_metadata().is_err());
        (new, kept.or(left))
    };
    let (gone, kept) = work::on_disk(take_away).await;
    forget(&project, &place, gone.iter().filter(|file| file.changed != Some('U')).map(|file| &*file.path)).await?;
    let taken = restore(&project, &place, back).await?;
    result(problem.or(kept).or(taken))
}

/// Brings files back from the index. Names one for which git would have to delete something else.
async fn restore(project: &Arc<Project>, place: &Place, paths: Vec<PathBuf>) -> Result<Option<String>, Failure> {
    let folder = project.folder().to_path_buf();
    let look = move || paths.into_iter().partition::<Vec<_>, _>(|path| is_taken(&folder, path));
    let (taken, back) = work::on_disk(look).await;
    change(project, place, &[&[LITERAL, "restore"], &PATHS[..]].concat(), back.iter().map(PathBuf::as_path)).await?;
    Ok(taken.first().map(|path| format!("Something else is at the place of {} now, and git would delete it.", shown(path))))
}

pub fn kind_of(path: &Path) -> Option<fs::FileType> {
    path.symlink_metadata().ok().map(|metadata| metadata.file_type())
}

/// Whether something else is in place of one of its folders, so the path would lead elsewhere.
pub fn has_other_parent(top: &Path, path: &Path) -> bool {
    path.ancestors().skip(1).any(|folder| kind_of(&top.join(folder)).is_some_and(|kind| !kind.is_dir()))
}

/// Whether git would have to delete something else to bring this file back: files in a folder with its name, or one in place of its folder.
fn is_taken(top: &Path, path: &Path) -> bool {
    fn has_files(folder: &Path) -> bool {
        // What cannot be read counts as a file.
        let is_folder = |entry: &fs::DirEntry| entry.file_type().is_ok_and(|kind| kind.is_dir());
        let has_file = |entry: io::Result<fs::DirEntry>| entry.map_or(true, |entry| !is_folder(&entry) || has_files(&entry.path()));
        fs::read_dir(folder).map_or(true, |mut entries| entries.any(has_file))
    }
    let place = top.join(path);
    has_other_parent(top, path) || (kind_of(&place).is_some_and(|kind| kind.is_dir()) && has_files(&place))
}

#[cfg(test)]
pub mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::Command;

    use http_body_util::BodyExt;

    use super::*;
    use crate::files::TemporaryFolder;
    use crate::web::git::ShownBranch;
    use crate::web::git::commits::{CommitId, Message, commit, undo};
    use crate::web::git::remote::push;

    pub fn git_in(folder: &Path, args: &[&str]) -> String {
        let output = Command::new("git").args(args).current_dir(folder).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim_end().into()
    }

    pub fn init(folder: &Path) {
        fs::create_dir_all(folder).unwrap();
        git_in(folder, &["init", "-q", "-b", "main"]);
        for (name, value) in [
            ("user.name", "Ann"),
            ("user.email", "a@a"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", ".git/hooks"),
            ("core.autocrlf", "false"),
        ] {
            git_in(folder, &["config", name, value]);
        }
    }

    /// A repository in the folder `work`, with a project in it.
    pub struct Trial {
        pub root: TemporaryFolder,
        pub project: Arc<Project>,
    }

    impl Trial {
        pub fn new(project: &str) -> Self {
            let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
            init(&root.path().join("work"));
            fs::create_dir_all(root.path().join(project)).unwrap();
            let project = Arc::new(Project::new(root.path().join(project)).unwrap());
            Self { root, project }
        }

        /// A folder without a repository.
        pub fn without_git() -> Self {
            let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
            fs::create_dir(root.path().join("work")).unwrap();
            let project = Arc::new(Project::new(root.path().join("work")).unwrap());
            Self { root, project }
        }

        pub fn git(&self, args: &[&str]) -> String {
            git_in(self.project.folder(), args)
        }

        pub fn write(&self, path: &str, text: impl AsRef<[u8]>) {
            let path = self.project.folder().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        pub fn commit_all(&self, message: &str) {
            self.git(&["add", "--all"]);
            self.git(&["commit", "-qm", message]);
        }

        /// For a git that has to stop, such as at a conflict.
        pub fn fails(&self, args: &[&str]) -> bool {
            !Command::new("git").args(args).current_dir(self.project.folder()).output().unwrap().status.success()
        }

        pub fn hook(&self, name: &str, script: &str) {
            let path = self.root.path().join("work/.git/hooks").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }

        pub async fn list(&self) -> Changes {
            list(self.project.clone(), Nothing {}).await.unwrap()
        }

        /// The staged files and the changed ones, such as `M a, R b < c | U d`.
        pub async fn shown(&self) -> String {
            let changes = self.list().await;
            let name = |change: &Change| {
                let old = change.old_path.iter().map(|old| format!(" < {old}")).collect::<String>();
                format!("{} {}{old}", change.letter, change.path)
            };
            [changes.staged, changes.changed].map(|files| files.iter().map(name).collect::<Vec<_>>().join(", ")).join(" | ")
        }

        /// These files as the page shows them now. One that is in no list has no ID.
        pub async fn files(&self, paths: &[&str], staged: bool) -> Files {
            let changes = self.list().await;
            let list = if staged { changes.staged } else { changes.changed };
            let id = |path: &str| list.iter().find(|change| change.path == path).map(|change| change.id.clone()).unwrap_or_default();
            Files { files: paths.iter().map(|path| Shown { path: path.to_string(), id: id(path) }).collect() }
        }

        pub async fn stage(&self, paths: &[&str]) {
            stage(self.project.clone(), self.files(paths, false).await).await.unwrap();
        }

        async fn unstage(&self, paths: &[&str]) {
            unstage(self.project.clone(), self.files(paths, true).await).await.unwrap();
        }

        pub async fn discard(&self, paths: &[&str]) -> Result<(), String> {
            self.discard_shown(self.files(paths, false).await).await
        }

        async fn discard_shown(&self, files: Files) -> Result<(), String> {
            discard(self.project.clone(), files).await.map_err(|failure| failure.error)
        }

        /// The branch as the page shows it now.
        pub fn here(&self) -> ShownBranch {
            let branch = self.git(&["branch", "--show-current"]);
            ShownBranch { branch: (!branch.is_empty()).then_some(branch) }
        }

        pub async fn commit(&self, message: &str) -> Result<(), String> {
            commit(self.project.clone(), Message { message: message.into(), shown: self.here(), files: None })
                .await
                .map_err(|failure| failure.error)
        }

        pub async fn undo(&self) -> Result<String, String> {
            let latest = CommitId { id: self.git(&["rev-parse", "HEAD"]) };
            undo(self.project.clone(), latest).await.map(|undone| undone.message).map_err(|failure| failure.error)
        }

        pub async fn push(&self) -> Result<(), String> {
            push(self.project.clone(), self.here()).await.map_err(|failure| failure.error)
        }

        /// The text before and after a change, or why there is none.
        pub async fn sides(&self, path: &str, staged: bool) -> (String, String) {
            match file(self.project.clone(), Side { path: path.into(), staged }).await {
                Ok(sides) => (sides.before, sides.after),
                Err(failure) => ("error".into(), failure.error),
            }
        }
    }

    /// Long enough for git to see where it was copied or moved to.
    const LONG: &str = "a long text\nthat stays\nas it is\n";

    pub const UNFINISHED: &str = "git is in the middle of something, such as a merge or a rebase. Finish it first.";

    async fn can_edit(trial: &Trial, path: &str, staged: bool) -> bool {
        file(trial.project.clone(), Side { path: path.into(), staged }).await.unwrap().can_edit
    }

    fn meanwhile(path: &str) -> String {
        format!("{path} has changed in the meantime, so nothing was done to it.")
    }

    /// What a request for the bytes of a version has brought, or why it has failed.
    pub async fn sent(reply: Result<Reply, Failure>) -> String {
        match reply {
            Ok(reply) => String::from_utf8_lossy(&reply.into_body().collect().await.unwrap().to_bytes()).into_owned(),
            Err(failure) => failure.error,
        }
    }

    fn sides(before: &str, after: &str) -> (String, String) {
        (before.into(), after.into())
    }

    #[tokio::test]
    async fn a_new_repository_goes_to_its_first_commit_and_back() {
        let trial = Trial::new("work");
        let names = ["*", "-A", ":(glob)**", "a \"b\" 'c'\n", "über/é.txt"];
        names.iter().for_each(|name| trial.write(name, "one\n"));
        let all = names.map(|name| format!("U {name}")).join(", ");
        assert_eq!(trial.shown().await, format!(" | {all}"));

        // No name is a pattern or an option.
        trial.stage(&["*"]).await;
        trial.stage(&["-A"]).await;
        assert_eq!(trial.shown().await, format!("A *, A -A | {}", all.replace("U *, U -A, ", "")));
        trial.stage(&names[2..]).await;
        trial.unstage(&["*", ":(glob)**"]).await;
        assert_eq!(trial.shown().await, format!("A -A, A {}, A {} | U *, U :(glob)**", names[3], names[4]));
        assert_eq!(trial.sides(names[3], true).await, sides("", "one\n"));

        trial.commit("Start\n\n# No comment\n").await.unwrap();
        let changes = trial.list().await;
        let commit = &changes.commits[0];
        assert_eq!((&*commit.subject, &*commit.author, commit.is_pushed, changes.has_remote), ("Start", "Ann", true, false));
        assert_eq!(trial.undo().await.unwrap(), "Start\n\n# No comment");
        let changes = trial.list().await;
        assert_eq!((changes.branch.as_deref(), changes.commits.len(), changes.staged.len()), (Some("main"), 0, 3));
    }

    #[tokio::test]
    async fn a_change_to_a_staged_file_shows_up_again() {
        let trial = Trial::new("work");
        trial.write("a", "one\n");
        trial.write("gone", "gone\n");
        trial.write("old", "a long text that stays as it is\n");
        trial.commit_all("Start");

        trial.write("a", "two\n");
        trial.stage(&["a"]).await;
        assert_eq!(trial.shown().await, "M a | ");
        // The tab with the change can still be open.
        assert_eq!(trial.sides("a", false).await, sides("two\n", "two\n"));
        trial.write("a", "three\n");
        fs::remove_file(trial.project.folder().join("gone")).unwrap();
        trial.git(&["mv", "old", "new"]);
        assert_eq!(trial.shown().await, "M a, R new < old | M a, D gone");
        assert_eq!(trial.sides("a", true).await, sides("one\n", "two\n"));
        assert_eq!(trial.sides("a", false).await, sides("two\n", "three\n"));
        assert_eq!(trial.sides("gone", false).await, sides("gone\n", ""));
        let text = "a long text that stays as it is\n";
        assert_eq!(trial.sides("new", true).await, sides(text, text));

        // It goes back to what is staged, and what is not in the list stays.
        trial.discard(&["a", "gone"]).await.unwrap();
        assert_eq!(trial.shown().await, "M a, R new < old | ");
        // git names a file twice that is only gone from the index.
        trial.git(&["rm", "-q", "--cached", "a"]);
        assert_eq!(trial.shown().await, "D a, R new < old | U a");
        assert_eq!(trial.sides("a", true).await, sides("one\n", ""));
        assert_eq!(trial.sides("a", false).await, sides("", "two\n"));
        trial.git(&["add", "a"]);
        trial.unstage(&["new"]).await;
        assert_eq!(trial.shown().await, "M a | U new, D old");
    }

    #[tokio::test]
    async fn discard_deletes_what_is_untracked_but_no_repository() {
        let trial = Trial::new("work");
        trial.write(".gitignore", "*.log\n");
        trial.write("other", "kept\n");
        trial.commit_all("Start");
        trial.write("new/a", "");
        trial.write("new/b", "");
        trial.write("new/c.log", "");
        symlink("../other", trial.project.folder().join("new/link")).unwrap();
        init(&trial.project.folder().join("nested"));
        git_in(&trial.project.folder().join("nested"), &["commit", "-q", "--allow-empty", "-m", "Work"]);
        assert_eq!(trial.shown().await, " | U nested, U new/a, U new/b, U new/link");
        assert_eq!(trial.sides("new/link", false).await, sides("", "../other"));

        let error = trial.discard(&["nested", "new/a", "new/link"]).await.unwrap_err();
        assert_eq!(error, "nested is a repository of its own, so git does not delete it.");
        assert_eq!(trial.shown().await, " | U nested, U new/b");
        assert!(trial.project.folder().join("new/c.log").exists() && trial.project.folder().join("other").exists());
    }

    #[tokio::test]
    async fn before_the_first_commit_nothing_is_deleted() {
        let trial = Trial::new("work");
        ["a", "named", "staged"].iter().for_each(|path| trial.write(path, "one\n"));
        trial.git(&["add", "staged"]);
        trial.git(&["add", "--intent-to-add", "named"]);
        trial.write("staged", "two\n");
        assert_eq!(trial.shown().await, "A staged | U a, A named, M staged");
        for path in ["a", "named"] {
            assert_eq!(trial.discard(&[path]).await.unwrap_err(), format!("{path} was not deleted, because there is no commit yet."));
        }
        // What is staged is a state to go back to.
        trial.discard(&["a", "staged"]).await.unwrap_err();
        assert_eq!(trial.shown().await, "A staged | U a, A named");
        trial.git(&["commit", "-qm", "Start", "staged"]);
        trial.discard(&["a", "named"]).await.unwrap();
        assert_eq!(trial.shown().await, " | ");
    }

    /// The texts of all files in the trash of a trial.
    fn trashed(trial: &Trial) -> Vec<String> {
        let files = fs::read_dir(trial.project.folder().with_file_name("trash/files")).into_iter().flatten();
        let mut texts: Vec<_> = files.map(|file| fs::read_to_string(file.unwrap().path()).unwrap()).collect();
        texts.sort();
        texts
    }

    #[tokio::test]
    async fn what_git_ignores_again_stays_and_the_rest_is_in_the_trash() {
        let trial = Trial::new("work/part");
        let place = |path: &str| trial.project.folder().join(path);
        trial.write(".gitignore", ".env\n");
        trial.write("sub/.gitignore", "data/\n");
        trial.write("a", "one\n");
        trial.commit_all("Start");
        for is_deleted in [false, true] {
            for path in [".gitignore", "sub/.gitignore"] {
                if is_deleted { fs::remove_file(place(path)).unwrap() } else { trial.write(path, "# by sai\n") }
            }
            trial.write(".env", "mine\n");
            trial.write("sub/data/big", "mine\n");
            trial.write("new", format!("new {is_deleted}\n"));
            trial.write("a", "two\n");
            trial.discard(&[".env", ".gitignore", "a", "new", "sub/.gitignore", "sub/data/big"]).await.unwrap();
            assert_eq!(trial.shown().await, " | ");
            assert!(place(".env").exists() && place("sub/data/big").exists());
        }
        assert_eq!(trashed(&trial), ["new false\n", "new true\n"]);

        // Alone, or without a rule that comes back, it is a new file like any other.
        trial.git(&["rm", "-q", ".gitignore"]);
        trial.git(&["commit", "-qm", "No rule"]);
        trial.discard(&[".env"]).await.unwrap();
        assert!(!place(".env").exists());
        assert_eq!(trashed(&trial), ["mine\n", "new false\n", "new true\n"]);

        symlink("sub", place("link")).unwrap();
        trial.discard(&["link"]).await.unwrap();
        assert!(place("link").symlink_metadata().is_err() && place("sub/data/big").exists());
    }

    #[tokio::test]
    async fn without_a_trash_nothing_is_taken_away() {
        let trial = Trial::new("work");
        trial.write("a", "one\n");
        trial.commit_all("Start");
        fs::write(trial.root.path().join("trash"), "").unwrap();
        ["a", "named", "new"].iter().for_each(|path| trial.write(path, "mine\n"));
        trial.git(&["add", "--intent-to-add", "named"]);
        let error = trial.discard(&["a", "named", "new"]).await.unwrap_err();
        assert!(error.starts_with("named was not deleted, because it cannot go to the trash: Cannot use "), "{error}");
        assert_eq!(trial.shown().await, " | A named, U new");
    }

    #[tokio::test]
    async fn the_source_of_a_copy_keeps_its_changes() {
        let trial = Trial::new("work");
        trial.git(&["config", "diff.renames", "copies"]);
        trial.write("a", LONG);
        trial.commit_all("Start");
        trial.write("b", LONG);
        trial.write("a", format!("{LONG}staged\n"));
        trial.git(&["add", "--all"]);
        trial.write("a", format!("{LONG}later\n"));
        assert_eq!(trial.shown().await, "M a, C b < a | M a");
        assert_eq!(trial.sides("b", true).await, sides(LONG, LONG));
        trial.unstage(&["b"]).await;
        assert!(trial.git(&["show", ":a"]).ends_with("staged"));

        trial.unstage(&["a"]).await;
        trial.git(&["add", "--intent-to-add", "b"]);
        assert_eq!(trial.shown().await, " | M a, C b < a");
        trial.stage(&["b"]).await;
        assert_eq!(trial.shown().await, "A b | M a");
        trial.unstage(&["b"]).await;
        trial.git(&["add", "--intent-to-add", "b"]);
        trial.discard(&["b"]).await.unwrap();
        assert_eq!(trial.shown().await, " | M a");
        assert!(fs::read_to_string(trial.project.folder().join("a")).unwrap().ends_with("later\n"));
    }

    #[tokio::test]
    async fn discard_takes_back_an_intent_to_add() {
        let trial = Trial::new("work");
        trial.write("a", LONG);
        trial.commit_all("Start");
        trial.write("new", "text\n");
        fs::rename(trial.project.folder().join("a"), trial.project.folder().join("moved")).unwrap();
        trial.git(&["add", "--intent-to-add", "new", "moved"]);
        assert_eq!(trial.shown().await, " | R moved < a, A new");
        trial.discard(&["new"]).await.unwrap();
        assert_eq!(trial.shown().await, " | R moved < a");
        trial.discard(&["moved"]).await.unwrap();
        assert_eq!(trial.shown().await, " | ");
        assert_eq!(fs::read_to_string(trial.project.folder().join("a")).unwrap(), LONG);
    }

    #[tokio::test]
    async fn discard_deletes_nothing_that_has_taken_the_place_of_a_file() {
        let trial = Trial::new("work");
        trial.write(".gitignore", "*.log\n");
        ["x", "y/a", "z", "kept"].iter().for_each(|path| trial.write(path, "old\n"));
        trial.commit_all("Start");
        let place = |path: &str| trial.project.folder().join(path);
        ["x", "z"].iter().for_each(|path| fs::remove_file(place(path)).unwrap());
        fs::remove_dir_all(place("y")).unwrap();
        trial.write("x/ignored.log", "mine\n");
        trial.write("y", "mine\n");
        trial.write("z/deep/new", "mine\n");
        trial.write("kept", "new\n");

        let taken = |path: &str| format!("Something else is at the place of {path} now, and git would delete it.");
        assert_eq!(trial.discard(&["x"]).await.unwrap_err(), taken("x"));
        assert_eq!(trial.discard(&["y/a"]).await.unwrap_err(), taken("y/a"));
        assert_eq!(trial.discard(&["z"]).await.unwrap_err(), taken("z"));
        assert!(place("x/ignored.log").exists() && place("y").is_file() && place("z/deep/new").exists());

        // What was chosen too is no obstacle, and the files without a problem go back.
        assert_eq!(trial.discard(&["x", "y", "y/a", "z", "z/deep/new", "kept"]).await.unwrap_err(), taken("x"));
        assert_eq!(trial.shown().await, " | D x");
        assert!(place("x/ignored.log").exists());
    }

    #[tokio::test]
    async fn an_action_applies_only_to_the_change_that_was_shown() {
        let trial = Trial::new("work");
        ["deleted", "changed", "partly"].iter().for_each(|path| trial.write(path, "old\n"));
        trial.commit_all("Start");
        let place = |path: &str| trial.project.folder().join(path);
        fs::remove_file(place("deleted")).unwrap();
        ["new", "named", "partly", "changed"].iter().for_each(|path| trial.write(path, "shown\n"));
        trial.git(&["add", "--intent-to-add", "named"]);
        let all = ["changed", "deleted", "named", "new", "partly"];
        let shown = trial.files(&all, false).await;

        // sai goes on before the page hears of it.
        trial.write("deleted", "written again\n");
        fs::remove_file(place("new")).unwrap();
        trial.write("new/one", "in a folder\n");
        trial.git(&["add", "named", "partly"]);
        trial.write("partly", "later\n");
        assert_eq!(trial.discard_shown(shown).await.unwrap_err(), meanwhile("deleted"));
        let texts = ["deleted", "new/one", "named", "partly", "changed"].map(|path| fs::read_to_string(place(path)).unwrap());
        assert_eq!(texts, ["written again\n", "in a folder\n", "shown\n", "later\n", "old\n"]);
        assert_eq!(trial.shown().await, "A named, M partly | M deleted, U new/one, M partly");

        // The staged side is not touched by a later change of the same file.
        let shown = trial.files(&["partly"], true).await;
        trial.write("partly", "even later\n");
        unstage(trial.project.clone(), shown).await.unwrap();
        assert_eq!(trial.shown().await, "A named | M deleted, U new/one, M partly");
    }

    #[tokio::test]
    async fn a_path_is_not_the_folder_that_has_taken_its_place() {
        let trial = Trial::new("work");
        ["x", "d/a", "d/b", "other"].iter().for_each(|path| trial.write(path, "old\n"));
        trial.commit_all("Start");
        fs::remove_file(trial.project.folder().join("x")).unwrap();
        trial.write("x/one", "1\n");
        fs::remove_dir_all(trial.project.folder().join("d")).unwrap();
        symlink("x", trial.project.folder().join("d")).unwrap();
        trial.write("other", "new\n");
        let before = " | U d, D d/a, D d/b, M other, D x, U x/one";
        assert_eq!(trial.shown().await, before);

        trial.stage(&["x", "d/a"]).await;
        assert_eq!(trial.shown().await, "D d/a, D x | U d, D d/b, M other, U x/one");
        trial.stage(&["d", "d/b", "other", "x/one"]).await;
        assert_eq!(trial.shown().await, "A d, D d/a, D d/b, M other, D x, A x/one | ");

        // Only one of both can be staged, and the version that is only there must not get lost.
        trial.write("x/one", "2\n");
        let error = unstage(trial.project.clone(), trial.files(&["x", "other"], true).await).await.unwrap_err().error;
        assert_eq!(error, "x/one is staged at the place of x, so unstage it first.");
        assert_eq!(trial.git(&["show", ":x/one"]), "1");
        trial.unstage(&["d"]).await;
        assert_eq!(trial.shown().await, "D d/a, D d/b, D x, A x/one | U d, M other, M x/one");
        trial.unstage(&["d/a", "d/b", "x", "x/one"]).await;
        assert_eq!(trial.shown().await, before);
    }

    #[tokio::test]
    async fn a_name_that_is_not_utf_8_is_a_name_like_any_other() {
        use std::os::unix::ffi::OsStrExt;
        let trial = Trial::new("work");
        trial.git(&["commit", "-q", "--allow-empty", "-m", "Start"]);
        let names: [&[u8]; 2] = [b"caf\xe9", b"caf\xe8"];
        let place = |name: &[u8]| trial.project.folder().join(OsStr::from_bytes(name));
        // Some file systems refuse such a name.
        if fs::write(place(names[0]), "one\n").is_err() {
            return;
        }
        fs::write(place(names[1]), "two\n").unwrap();
        assert_eq!(trial.shown().await, r" | U caf\xe8, U caf\xe9");
        assert_eq!(trial.sides(r"caf\xe9", false).await, sides("", "one\n"));
        assert!(!can_edit(&trial, r"caf\xe9", false).await);
        trial.stage(&[r"caf\xe9"]).await;
        assert_eq!(trial.shown().await, r"A caf\xe9 | U caf\xe8");
        assert_eq!(trial.sides(r"caf\xe9", true).await, sides("", "one\n"));
        trial.discard(&[r"caf\xe8"]).await.unwrap();
        assert!(!place(names[1]).exists() && place(names[0]).exists());

        // Another file can really have this name, but its change has another ID.
        trial.unstage(&[r"caf\xe9"]).await;
        trial.write(r"caf\xe9", "plain\n");
        let changes = trial.list().await.changed;
        assert_eq!(changes.len(), 2);
        let plain = ChangedFile { path: r"caf\xe9".into(), ..ChangedFile::default() }.name();
        assert!(changes.iter().all(|change| change.path == plain));
        for Change { path, id, .. } in changes.into_iter().take(1) {
            trial.discard_shown(Files { files: vec![Shown { path, id }] }).await.unwrap();
        }
        assert_eq!(trial.list().await.changed.len(), 1);
    }

    #[tokio::test]
    async fn a_project_can_be_a_part_of_a_repository() {
        let trial = Trial::new("work/a b/part");
        trial.write("in/old", "a long text that stays as it is\n");
        trial.write("../out", "one\n");
        trial.commit_all("Start");
        trial.git(&["mv", "in/old", "in/new"]);
        trial.write("../out", "two\n");
        trial.write("more", "");
        assert_eq!(trial.shown().await, "R in/new < in/old | U more");
        assert_eq!(trial.sides("in/new", true).await.0, "a long text that stays as it is\n");

        trial.unstage(&["in/new"]).await;
        assert_eq!(trial.shown().await, " | U in/new, D in/old, U more");
        trial.stage(&["in/new", "in/old"]).await;
        assert_eq!(trial.discard(&["more", "../out"]).await.unwrap_err(), meanwhile("../out"));
        assert!(trial.sides("../out", true).await.1.contains("outside of this project"));
        assert_eq!(trial.shown().await, "R in/new < in/old | ");
        assert!(trial.git(&["status", "--porcelain", "../out"]).contains("M "));
        assert!(trial.sides("../out", false).await.1.contains("outside of this project"));
    }

    #[tokio::test]
    async fn a_conflict_is_solved_by_staging() {
        let trial = Trial::new("work");
        trial.write("a", "base\n");
        trial.write("b", "base\n");
        trial.commit_all("Start");
        trial.git(&["switch", "-qc", "other"]);
        trial.write("a", "theirs\n");
        trial.write("b", "theirs\n");
        trial.commit_all("Theirs");
        trial.git(&["switch", "-q", "main"]);
        trial.write("a", "ours\n");
        fs::remove_file(trial.project.folder().join("b")).unwrap();
        trial.commit_all("Ours");
        assert!(trial.fails(&["merge", "-q", "other"]));

        assert_eq!(trial.shown().await, " | ! a, ! b");
        let (before, after) = trial.sides("a", false).await;
        assert!(before == "ours\n" && after.contains("<<<<<<<"), "{after}");
        assert_eq!(trial.sides("b", false).await, sides("", "theirs\n"));

        // With the own version of both files, nothing is staged, and the merge can still be committed.
        trial.write("a", "ours\n");
        fs::remove_file(trial.project.folder().join("b")).unwrap();
        trial.stage(&["a", "b"]).await;
        assert_eq!((trial.shown().await.as_str(), trial.list().await.is_merging), (" | ", true));
        trial.commit("Merge").await.unwrap();
        assert!(!trial.list().await.is_merging);
        // Committed again, it would have one parent, and the other branch would not count as merged.
        assert_eq!(trial.undo().await.unwrap_err(), "The latest commit is a merge.");

        trial.git(&["switch", "-qc", "third", "HEAD~1"]);
        trial.git(&["merge", "-q", "--no-commit", "-s", "ours", "other"]);
        assert_eq!(trial.undo().await.unwrap_err(), UNFINISHED);
    }

    #[tokio::test]
    async fn only_text_has_two_sides() {
        let trial = Trial::new("work");
        init(&trial.project.folder().join("module"));
        let module = trial.project.folder().join("module");
        git_in(&module, &["commit", "-q", "--allow-empty", "-m", "One"]);
        let first = git_in(&module, &["rev-parse", "HEAD"]);
        trial.write("binary", b"a\0b");
        trial.write("latin", b"caf\xe9\n");
        trial.write("large", "");
        trial.write("windows", "one\r\n");
        trial.git(&["-c", "advice.addEmbeddedRepo=false", "add", "."]);
        trial.git(&["commit", "-qm", "Start"]);

        git_in(&module, &["commit", "-q", "--allow-empty", "-m", "Two"]);
        let second = git_in(&module, &["rev-parse", "HEAD"]);
        trial.write("binary", b"a\0c");
        trial.write("latin", "café\n");
        let large = "a".repeat(MAX_BYTES as usize + 1);
        trial.write("large", &large);
        trial.write("windows", "one\n");
        assert_eq!(trial.shown().await, " | M binary, M large, M latin, M module, M windows");
        for (path, reason) in [("binary", "a binary file"), ("large", "larger than 5 MB"), ("latin", "not UTF-8")] {
            assert_eq!(trial.sides(path, false).await, sides("error", &format!("{path} is {reason}.")));
        }
        // The version in git can be large too, also when the one on disk is small.
        trial.stage(&["large"]).await;
        trial.write("large", "small\n");
        let started = std::time::Instant::now();
        assert_eq!(trial.sides("large", false).await, sides("error", "large is larger than 5 MB."));
        assert!(started.elapsed().as_secs() < 5);
        assert_eq!(trial.sides("windows", false).await, sides("one\r\n", "one\n"));
        let commit = |id: &str| format!("Subproject commit {id}\n");
        assert_eq!(trial.sides("module", false).await, (commit(&first), commit(&second)));
        trial.stage(&["module"]).await;
        assert_eq!(trial.sides("module", true).await, (commit(&first), commit(&second)));
        fs::write(module.join("new"), "").unwrap();
        assert!(trial.discard(&["module"]).await.unwrap_err().contains("repository of its own"));
        let files = trial.files(&["module"], false).await;
        assert!(stage(trial.project.clone(), files).await.unwrap_err().error.contains("committed there"));
        fs::set_permissions(trial.project.folder().join("windows"), fs::Permissions::from_mode(0o755)).unwrap();
        let note = async || file(trial.project.clone(), Side { path: "windows".into(), staged: false }).await.unwrap().note;
        assert_eq!(note().await.unwrap(), "The mode has changed from 100644 to 100755. The line ends have changed.");
        trial.write("windows", "\u{feff}one\r\n");
        assert_eq!(note().await.unwrap(), "The mode has changed from 100644 to 100755. The byte order mark has changed.");
        trial.write("windows", "one\n");

        // The filters of git give the text as it is on disk.
        trial.write(".gitattributes", "windows text eol=crlf\n");
        trial.git(&["add", "windows"]);
        trial.write("windows", "two\r\n");
        assert_eq!(trial.sides("windows", false).await, sides("one\r\n", "two\r\n"));
        trial.write("windows", "two\n");
        assert_eq!(note().await, None);
    }

    #[tokio::test]
    async fn a_note_names_only_line_ends_that_git_sees() {
        let trial = Trial::new("work");
        trial.write("lf", "one\ntwo\n");
        trial.write("crlf", "one\r\ntwo\r\n");
        trial.commit_all("Start");
        let has_note = async |path: &str, text: &str| {
            trial.write(path, text);
            file(trial.project.clone(), Side { path: path.into(), staged: false }).await.unwrap().note.is_some()
        };
        for (setting, is_seen) in [("false", true), ("input", false), ("true", false)] {
            trial.git(&["config", "core.autocrlf", setting]);
            assert_eq!(has_note("lf", "one\r\nnew\r\n").await, is_seen, "{setting}");
            // git keeps the line ends of a file that it has with CRLF.
            assert!(has_note("crlf", "one\nnew\n").await, "{setting}");
            assert!(!has_note("crlf", "one\r\nnew\r\n").await, "{setting}");
        }
        trial.git(&["config", "core.autocrlf", "input"]);
        assert!(has_note("lf", "one\r\ntwo\r\n").await);
    }

    #[tokio::test]
    async fn a_folder_that_its_repository_ignores_is_named() {
        let trial = Trial::new("work/data");
        trial.write("a", "one\n");
        assert!(!trial.list().await.is_ignored);
        trial.write("../.gitignore", "/data/\n");
        assert!(trial.list().await.is_ignored);
    }

    #[tokio::test]
    async fn only_a_file_on_disk_can_be_edited() {
        let trial = Trial::new("work");
        let place = |path: &str| trial.project.folder().join(path);
        ["a", "gone", "file"].iter().for_each(|path| trial.write(path, "one\n"));
        symlink("a", place("link")).unwrap();
        init(&place("module"));
        git_in(&place("module"), &["commit", "-q", "--allow-empty", "-m", "One"]);
        trial.git(&["-c", "advice.addEmbeddedRepo=false", "add", "."]);
        trial.git(&["commit", "-qm", "Start"]);

        ["a", "new"].iter().for_each(|path| trial.write(path, "two\n"));
        ["gone", "file", "link"].iter().for_each(|path| fs::remove_file(place(path)).unwrap());
        symlink("gone", place("link")).unwrap();
        symlink("a", place("file")).unwrap();
        git_in(&place("module"), &["commit", "-q", "--allow-empty", "-m", "Two"]);
        assert_eq!(trial.shown().await, " | M a, T file, D gone, M link, M module, U new");
        for (path, is_editable) in [("a", true), ("new", true), ("gone", false), ("file", false), ("link", false), ("module", false)] {
            assert_eq!(can_edit(&trial, path, false).await, is_editable, "{path}");
        }
        trial.stage(&["a"]).await;
        assert!(!can_edit(&trial, "a", true).await && can_edit(&trial, "a", false).await);
        // Here, the state still has no change of the file.
        assert_eq!(trial.sides("a", false).await, sides("two\n", "two\n"));
    }

    #[tokio::test]
    async fn a_picture_that_is_not_utf_8_comes_from_its_own_file() {
        use std::os::unix::ffi::OsStrExt;
        let trial = Trial::new("work");
        trial.write(r"caf\xe9", "other\0");
        trial.commit_all("Start");
        let invalid = trial.project.folder().join(OsStr::from_bytes(b"caf\xe9"));
        if fs::write(&invalid, "one\0").is_err() {
            return;
        }
        let wanted = OfChange { path: r"caf\xe9".into(), staged: false, is_before: false, known: String::new(), is_wanted: false };
        assert_eq!(sent(bytes(trial.project.clone(), wanted).await).await, "one\0");
    }

    #[tokio::test]
    async fn both_versions_of_a_picture_come_from_where_its_change_is() {
        let trial = Trial::new("work");
        let filter = |name: &str, command: &str| trial.git(&["config", name, command]);
        filter("filter.upper.smudge", "tr a-z A-Z");
        filter("filter.upper.clean", "tr A-Z a-z");
        for name in ["both", "gone", "moved", "filtered"] {
            trial.write(name, format!("{name} \0 1\n{LONG}"));
        }
        trial.write(".gitattributes", "filtered filter=upper\n");
        trial.commit_all("Start");
        trial.write("both", "2\0");
        trial.write("new", "3\0");
        trial.git(&["mv", "moved", "other"]);
        trial.stage(&["both"]).await;
        trial.write("both", "3\0");
        trial.write("filtered", "NEW\0");
        fs::remove_file(trial.project.folder().join("gone")).unwrap();

        let side = async |path: &str, staged: bool, is_before: bool| {
            let wanted = OfChange { path: path.into(), staged, is_before, known: String::new(), is_wanted: false };
            sent(bytes(trial.project.clone(), wanted).await).await
        };
        let old = |name: &str| format!("{name} \0 1\n{LONG}");
        let missing = "There is no such version.";
        assert_eq!((side("both", true, true).await, side("both", true, false).await), (old("both"), "2\0".into()));
        assert_eq!((side("both", false, true).await, side("both", false, false).await), ("2\0".into(), "3\0".into()));
        assert_eq!((side("new", false, true).await, side("new", false, false).await), (missing.into(), "3\0".into()));
        assert_eq!((side("gone", false, true).await, side("gone", false, false).await), (old("gone"), "gone does not exist.".into()));
        assert_eq!((side("other", true, true).await, side("other", true, false).await), (old("moved"), old("moved")));
        assert_eq!(side("filtered", false, true).await, old("filtered").to_uppercase());

        // A version that is there and cannot be read is not a missing one.
        filter("filter.upper.smudge", "false");
        filter("filter.upper.required", "true");
        let error = side("filtered", false, true).await;
        assert!(error != missing && error.contains("filter"), "{error}");
    }
}
