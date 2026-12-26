use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use hyper::StatusCode;
use serde::{Deserialize, Serialize};

use crate::files::{overwrite, regular_file};
use crate::find::walker;
use crate::text::{NO_HASH, clip};
use crate::tools::read::HEAD_BYTES;
use crate::web::api::Failure;
use crate::web::project::Project;

/// The browser keeps unsaved text in a storage that has room for five million characters.
pub const MAX_BYTES: u64 = 5_000_000;
/// How much of a line a list needs, in bytes.
const MAX_LINE: usize = 10_000;

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Location {
    pub path: String,
}

/// What is in a folder.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Entry {
    /// With the folders in it, as long as each one has only the next one, such as `src/main`.
    name: String,
    /// Also for a link to one.
    is_folder: bool,
    /// What is in an ignored folder is not marked itself.
    is_ignored: bool,
}

/// Places whose lines the page shows in a list.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Wanted {
    files: Vec<WantedLines>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct WantedLines {
    path: String,
    lines: Vec<usize>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TextFile {
    pub text: String,
    pub hash: String,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Save {
    pub path: String,
    pub text: String,
    /// That of the file from which the text comes.
    pub hash: String,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Together {
    files: Vec<Save>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Saved {
    hash: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct NewEntry {
    path: String,
    is_folder: bool,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Rename {
    from: String,
    to: String,
}

pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", crate::text::hash(NO_HASH, bytes))
}

fn failed(action: &str, path: &str, error: &io::Error) -> Failure {
    match error.kind() {
        ErrorKind::NotFound => Failure::new(StatusCode::NOT_FOUND, format!("{path} does not exist.")),
        _ => Failure::new(StatusCode::INTERNAL_SERVER_ERROR, format!("Cannot {action} {path}: {error}")),
    }
}

/// The entries of a folder without `.git`, folders first. A name that is not UTF-8 cannot be a path of the page and is left out.
pub fn list(project: &Project, Location { path }: Location) -> Result<Vec<Entry>, Failure> {
    let folder = project.resolve(&path)?;
    let names: Vec<_> = fs::read_dir(&folder)
        .and_then(|entries| entries.map(|entry| Ok(entry?.file_name())).collect::<io::Result<_>>())
        .map_err(|error| failed("read", &path, &error))?;
    let not_ignored = not_ignored(&folder);

    let names = names.into_iter().filter(|name| name != ".git");
    let mut entries: Vec<Entry> = names
        .filter_map(|name| {
            let (is_folder, is_ignored) = (folder.join(&name).is_dir(), !not_ignored.contains(&name));
            Some(Entry { name: name.into_string().ok()?, is_folder, is_ignored })
        })
        .collect();
    entries.sort_by_cached_key(|entry| (!entry.is_folder, entry.name.to_lowercase(), entry.name.clone()));
    entries.iter_mut().for_each(|entry| add_inner(entry, folder.join(&entry.name)));
    Ok(entries)
}

/// The names in a folder that git does not ignore.
fn not_ignored(folder: &Path) -> HashSet<OsString> {
    let (mut walker, left_out) = walker(folder, |_| true);
    let found = walker.max_depth(Some(1)).build().flatten().filter(|entry| entry.depth() == 1);
    let mut names: HashSet<_> = found.map(|entry| entry.file_name().to_owned()).collect();
    names.extend(left_out.lock().expect("a panic ends sai").iter().filter_map(|path| Some(path.file_name()?.to_owned())));
    names
}

/// Adds the folders in this one to its name, as long as each one has nothing else. A link can lead anywhere, so it ends them.
fn add_inner(entry: &mut Entry, mut place: PathBuf) {
    if place.is_symlink() {
        return;
    }
    while let Some(name) = only_folder_in(&place) {
        entry.is_ignored = entry.is_ignored || !not_ignored(&place).contains(OsStr::new(&name));
        entry.name = format!("{}/{name}", entry.name);
        place.push(name);
    }
}

fn only_folder_in(place: &Path) -> Option<String> {
    let mut entries = fs::read_dir(place).ok()?.filter(|entry| entry.as_ref().map_or(true, |entry| entry.file_name() != ".git"));
    let first = entries.next()?.ok()?;
    let is_only = entries.next().is_none() && first.file_type().ok()?.is_dir();
    is_only.then(|| first.file_name().into_string().ok())?
}

/// One byte more than the page can edit is enough for `text` to refuse it.
pub fn read(file: &Path) -> io::Result<Vec<u8>> {
    let size = regular_file(file)?.len().min(MAX_BYTES);
    let mut bytes = Vec::with_capacity(size as usize + 1);
    File::open(file)?.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(HEAD_BYTES as usize).any(|byte| *byte == 0)
}

/// The text of a file with this name. What the page would damage by saving it again is refused.
pub fn text(name: &str, bytes: Vec<u8>) -> Result<String, Failure> {
    let refuse = |what: &str| Failure::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, format!("{name} is {what}."));
    if bytes.len() as u64 > MAX_BYTES {
        return Err(too_large(name));
    }
    if is_binary(&bytes) {
        return Err(refuse("a binary file"));
    }
    String::from_utf8(bytes).map_err(|_| refuse("not UTF-8"))
}

fn too_large(name: &str) -> Failure {
    Failure::new(StatusCode::PAYLOAD_TOO_LARGE, format!("{name} is larger than 5 MB."))
}

/// A definition can be outside of the project, such as in the standard library. The page names such a file by its whole path.
/// It can only be read, because everything else goes through `Project::resolve`.
pub fn open(project: &Project, Location { path }: Location) -> Result<TextFile, Failure> {
    let file = if Path::new(&path).is_absolute() { path.clone().into() } else { project.resolve(&path)? };
    let bytes = read(&file).map_err(|error| failed("read", &path, &error))?;
    Ok(TextFile { hash: hash(&bytes), text: text(&path, bytes)? })
}

/// The lines of these files, which count from 0. One that is not there is empty.
pub fn lines(project: &Project, Wanted { files }: Wanted) -> Result<Vec<Vec<String>>, Failure> {
    let read = |WantedLines { path, lines }: WantedLines| {
        let text = open(project, Location { path }).map(|file| file.text).unwrap_or_default();
        let all: Vec<&str> = text.lines().collect();
        lines.iter().map(|line| clip(all.get(*line).unwrap_or(&""), MAX_LINE)).collect()
    };
    Ok(files.into_iter().map(read).collect())
}

pub fn has_changed(path: &str) -> Failure {
    Failure::new(StatusCode::CONFLICT, format!("{path} has changed on disk."))
}

/// Creates a file that has been deleted since again, because nothing is lost by that.
pub fn save(project: &Project, input: Save) -> Result<Saved, Failure> {
    write(project, &input, true)
}

/// Writes a text over the version with this hash. Only with `creates`, the file can also be gone.
pub fn write(project: &Project, Save { path, text, hash: known }: &Save, creates: bool) -> Result<Saved, Failure> {
    if text.len() as u64 > MAX_BYTES {
        return Err(too_large(path));
    }
    let _lock = project.lock_files();
    let file = project.resolve(path)?;
    let old = match read(&file) {
        Ok(old) => Some(old),
        Err(error) if creates && error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(failed("read", path, &error)),
    };
    if old.as_ref().is_some_and(|old| hash(old) != *known) {
        return Err(has_changed(path));
    }

    let written = overwrite(&file, path, old.as_deref(), text.as_bytes());
    written.map_err(|error| Failure::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{error:#}")))?;
    project.languages.written.add(path);
    Ok(Saved { hash: hash(text.as_bytes()) })
}

/// Writes several files that belong together, such as after a rename. When one of them cannot be written, all stay as they were.
pub fn save_all(project: &Project, Together { files }: Together) -> Result<(), Failure> {
    let _lock = project.lock_files();
    let mut places = Vec::new();
    for Save { path, text, hash: known } in &files {
        if text.len() as u64 > MAX_BYTES {
            return Err(too_large(path));
        }
        let place = project.resolve(path)?;
        let old = read(&place).map_err(|error| failed("read", path, &error))?;
        if hash(&old) != *known {
            return Err(has_changed(path));
        }
        places.push((place, old));
    }

    for (index, (file, (place, old))) in files.iter().zip(&places).enumerate() {
        let Err(error) = overwrite(place, &file.path, Some(old), file.text.as_bytes()) else { continue };
        // They could be written a moment ago, so this nearly always works.
        let back = |(file, (place, old)): (&Save, &(PathBuf, Vec<u8>))| {
            overwrite(place, &file.path, Some(file.text.as_bytes()), old).err().map(|_| format!(" {} stays changed.", file.path))
        };
        let changed: String = files.iter().zip(&places).take(index).filter_map(back).collect();
        return Err(Failure::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{error:#}.{changed}")));
    }
    for file in &files {
        project.languages.written.add(&file.path);
    }
    Ok(())
}

fn already_there(path: &str) -> Failure {
    Failure::new(StatusCode::CONFLICT, format!("{path} already exists."))
}

/// Creates the folders above it too.
pub fn create(project: &Project, NewEntry { path, is_folder }: NewEntry) -> Result<(), Failure> {
    let _lock = project.lock_files();
    let place = project.place(&path)?;
    let create = || {
        fs::create_dir_all(place.parent().unwrap_or(&place))?;
        if is_folder { fs::create_dir(&place) } else { File::create_new(&place).map(drop) }
    };
    create().map_err(|error| if place.symlink_metadata().is_ok() { already_there(&path) } else { failed("create", &path, &error) })?;
    project.languages.written.add(&path);
    Ok(())
}

pub fn rename(project: &Project, Rename { from, to }: Rename) -> Result<(), Failure> {
    let _lock = project.lock_files();
    let (old, new) = (project.place(&from)?, project.place(&to)?);
    let there = old.symlink_metadata().map_err(|error| failed("rename", &from, &error))?;
    // On macOS, a name that differs only in case is already there, as the same file. Another hard link to it is not renamed.
    let is_same = |other: &Metadata| from.to_lowercase() == to.to_lowercase() && (other.dev(), other.ino()) == (there.dev(), there.ino());
    if new.symlink_metadata().is_ok_and(|other| !is_same(&other)) {
        return Err(already_there(&to));
    }
    let renamed = fs::rename(&old, &new);
    renamed.map_err(|error| Failure::new(StatusCode::INTERNAL_SERVER_ERROR, format!("Cannot rename {from} to {to}: {error}")))?;
    project.languages.written.add(&from);
    project.languages.written.add(&to);
    Ok(())
}

/// Deletes a folder with its content, and of a link only the link.
pub fn delete(project: &Project, Location { path }: Location) -> Result<(), Failure> {
    let _lock = project.lock_files();
    let place = project.place(&path)?;
    let delete = || if place.symlink_metadata()?.is_dir() { fs::remove_dir_all(&place) } else { fs::remove_file(&place) };
    delete().map_err(|error| failed("delete", &path, &error))?;
    project.languages.written.add(&path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::Barrier;

    use super::*;
    use crate::files::TemporaryFolder;

    /// A project in the folder `work`, and the folder `other` next to it.
    fn project(files: &[(&str, &str)]) -> (TemporaryFolder, Project) {
        let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        fs::create_dir_all(root.path().join("other")).unwrap();
        for (path, text) in files {
            let path = root.path().join("work").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let project = Project::new(root.path().join("work")).unwrap();
        (root, project)
    }

    fn at(path: &str) -> Location {
        Location { path: path.into() }
    }

    fn change(project: &Project, path: &str, text: &str, hash: &str) -> Result<String, StatusCode> {
        let input = Save { path: path.into(), text: text.into(), hash: hash.into() };
        save(project, input).map(|saved| saved.hash).map_err(|failure| failure.status)
    }

    fn move_to(project: &Project, from: &str, to: &str) -> Result<(), StatusCode> {
        rename(project, Rename { from: from.into(), to: to.into() }).map_err(|failure| failure.status)
    }

    fn make(project: &Project, path: &str, is_folder: bool) -> Result<(), StatusCode> {
        create(project, NewEntry { path: path.into(), is_folder }).map_err(|failure| failure.status)
    }

    #[test]
    fn files_that_belong_together_change_together_or_not_at_all() {
        let (_root, project) = project(&[("a", "one"), ("b", "one"), ("locked/c", "one")]);
        let texts = || ["a", "b", "locked/c"].map(|path| fs::read_to_string(project.folder().join(path)).unwrap());
        let old = hash(b"one");
        let save = |paths: &[(&str, &str)]| {
            let file = |(path, hash): &(&str, &str)| Save { path: path.to_string(), text: "two".into(), hash: hash.to_string() };
            save_all(&project, Together { files: paths.iter().map(file).collect() }).map_err(|failure| failure.error)
        };
        assert_eq!(save(&[("a", &old), ("b", "other")]).unwrap_err(), "b has changed on disk.");
        assert_eq!(save(&[("a", &old), ("../b", &old)]).unwrap_err(), "../b is outside of this project.");
        assert_eq!(save(&[("a", &old), ("gone", &old)]).unwrap_err(), "gone does not exist.");
        assert_eq!(texts(), ["one"; 3]);

        // The last one can be read and not replaced.
        let locked = project.folder().join("locked");
        fs::set_permissions(locked.join("c"), fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let result = save(&[("a", &old), ("b", &old), ("locked/c", &old)]);
        let after = texts();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        // The superuser may write everything.
        assert!(result.is_ok() || (after == ["one"; 3] && result.unwrap_err().contains("locked/c")), "{after:?}");

        fs::set_permissions(locked.join("c"), fs::Permissions::from_mode(0o644)).unwrap();
        save(&[("b", &hash(texts()[1].as_bytes())), ("locked/c", &hash(texts()[2].as_bytes()))]).unwrap();
        assert_eq!(texts()[1..], ["two"; 2]);
    }

    #[test]
    fn a_file_outside_of_the_project_can_only_be_read() {
        let (root, project) = project(&[("a", "one\r\ntwo")]);
        let outside = root.path().join("other/b").to_str().unwrap().to_string();
        fs::write(&outside, "three").unwrap();
        let file = open(&project, at(&outside)).unwrap();
        assert_eq!(file.text, "three");
        assert_eq!(change(&project, &outside, "four", &file.hash), Err(StatusCode::FORBIDDEN));
        assert_eq!(move_to(&project, &outside, "b"), Err(StatusCode::FORBIDDEN));
        assert_eq!(delete(&project, at(&outside)).unwrap_err().status, StatusCode::FORBIDDEN);

        let files = [("a", vec![1, 0, 7]), (&*outside, vec![0]), ("gone", vec![0])];
        let files = files.map(|(path, lines)| WantedLines { path: path.into(), lines }).into();
        assert_eq!(lines(&project, Wanted { files }).unwrap(), [vec!["two", "one", ""], vec!["three"], vec![""]]);
    }

    #[test]
    fn a_folder_has_its_entries_in_order_and_marks_the_ignored_ones() {
        let files = [
            (".git/config", ""),
            (".gitignore", "*.log\n/out/\n"),
            ("b.rs", ""),
            ("A.rs", ""),
            ("a.log", ""),
            ("src/a.log", ""),
            ("out/a", ""),
            // A search leaves this folder out, but git does not ignore it.
            ("rules/.gitignore", &"name\n".repeat(100_000)),
        ];
        let (_root, project) = project(&files);
        symlink("src", project.folder().join("code")).unwrap();
        let shown = |path: &str| -> Vec<String> {
            let mark = |entry: Entry| {
                let folder = if entry.is_folder { "/" } else { "" };
                format!("{}{folder}{}", entry.name, if entry.is_ignored { " ignored" } else { "" })
            };
            list(&project, at(path)).unwrap().into_iter().map(mark).collect()
        };
        assert_eq!(shown(""), ["code/", "out/ ignored", "rules/", "src/", ".gitignore", "a.log ignored", "A.rs", "b.rs"]);
        // The rules of the folders above count too.
        assert_eq!(shown("src"), ["a.log ignored"]);
        assert_eq!(list(&project, at("gone")).unwrap_err().status, StatusCode::NOT_FOUND);
    }

    #[test]
    fn a_folder_that_has_only_another_one_is_named_with_it() {
        let files = [
            (".gitignore", "/web/dist/\n"),
            ("src/main/java/a", ""),
            ("src/main/java/b/c", ""),
            ("src-b/a", ""),
            ("module/.git/config", ""),
            ("module/lib/a", ""),
            ("web/dist/js/a", ""),
        ];
        let (_root, project) = project(&files);
        let folder = project.folder();
        fs::create_dir(folder.join(".git")).unwrap();
        fs::create_dir_all(folder.join("empty/inner")).unwrap();
        fs::create_dir(folder.join("linked")).unwrap();
        symlink("../src", folder.join("linked/src")).unwrap();
        symlink("src", folder.join("code")).unwrap();

        let entries = list(&project, at("")).unwrap().into_iter().filter(|entry| entry.is_folder);
        let names: Vec<_> = entries.map(|entry| (entry.name, entry.is_ignored)).collect();
        let shown = ["code", "empty/inner", "linked", "module/lib", "src/main/java", "src-b", "web/dist/js"];
        assert_eq!(names, shown.map(|name| (name.to_string(), name.starts_with("web"))));
        assert_eq!(list(&project, at("src/main/java")).unwrap()[0].name, "b");
    }

    #[test]
    fn saving_changes_only_the_text() {
        let windows = "\u{feff}one\r\ntwo\nthree\r\n\r";
        let (root, project) = project(&[("run.sh", windows), ("empty", "")]);
        let file = project.folder().join("run.sh");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o750)).unwrap();
        fs::hard_link(&file, root.path().join("other/twin")).unwrap();
        symlink("run.sh", project.folder().join("link")).unwrap();

        let TextFile { text, hash } = open(&project, at("link")).unwrap();
        assert_eq!(text, windows);
        let hash = change(&project, "link", "short", &hash).unwrap();
        assert_eq!(hash, open(&project, at("run.sh")).unwrap().hash);
        assert!(project.folder().join("link").is_symlink());
        assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o750);
        assert_eq!(fs::read_to_string(root.path().join("other/twin")).unwrap(), "short");

        let empty = open(&project, at("empty")).unwrap();
        change(&project, "empty", "text", &empty.hash).unwrap();
        assert_eq!(open(&project, at("empty")).unwrap().text, "text");
    }

    #[test]
    fn a_file_that_has_changed_is_not_overwritten() {
        let (_root, project) = project(&[("src/a", "one")]);
        let known = open(&project, at("src/a")).unwrap().hash;
        let file = project.folder().join("src/a");
        fs::write(&file, "of sai").unwrap();
        assert_eq!(change(&project, "src/a", "mine", &known), Err(StatusCode::CONFLICT));
        assert_eq!(fs::read_to_string(&file).unwrap(), "of sai");

        // Nothing is overwritten when it is gone, also with its folder.
        fs::remove_dir_all(project.folder().join("src")).unwrap();
        change(&project, "src/a", "mine", &known).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "mine");
    }

    #[test]
    fn of_several_tabs_that_save_at_once_only_one_succeeds() {
        let (_root, project) = project(&[("a", "one")]);
        let known = open(&project, at("a")).unwrap().hash;
        let (project, known, barrier) = (&project, &known, &Barrier::new(8));
        let saved: Vec<&str> = std::thread::scope(|scope| {
            let tabs = ["1", "2", "3", "4", "5", "6", "7", "8"].map(|text| {
                scope.spawn(move || {
                    barrier.wait();
                    change(project, "a", text, known).ok().map(|_| text)
                })
            });
            tabs.into_iter().filter_map(|tab| tab.join().unwrap()).collect()
        });
        assert_eq!(saved, [fs::read_to_string(project.folder().join("a")).unwrap()]);
    }

    #[test]
    fn what_is_no_text_is_refused() {
        let (_root, project) = project(&[("a/b", "")]);
        let write = |name: &str, bytes: &[u8]| fs::write(project.folder().join(name), bytes).unwrap();
        write("binary", b"a\0b");
        write("latin", b"caf\xe9");
        write("large", &vec![b'a'; MAX_BYTES as usize + 1]);
        let error = |path: &str| serde_json::to_value(open(&project, at(path)).unwrap_err()).unwrap()["error"].to_string();
        assert_eq!(error("binary"), r#""binary is a binary file.""#);
        assert_eq!(error("latin"), r#""latin is not UTF-8.""#);
        assert_eq!(error("large"), r#""large is larger than 5 MB.""#);
        assert_eq!(error("a"), r#""Cannot read a: it is not a regular file""#);
        assert_eq!(error("gone"), r#""gone does not exist.""#);

        // It could not be opened again.
        let known = open(&project, at("a/b")).unwrap().hash;
        assert_eq!(change(&project, "a/b", &"a".repeat(MAX_BYTES as usize + 1), &known), Err(StatusCode::PAYLOAD_TOO_LARGE));
    }

    #[test]
    fn nothing_is_replaced_by_a_new_name() {
        let (_root, project) = project(&[("a", "a"), ("b", "b"), ("src/c", "c")]);
        for (path, is_folder) in [("a", false), ("src", false), ("src", true), ("a", true)] {
            assert_eq!(make(&project, path, is_folder), Err(StatusCode::CONFLICT), "{path}");
        }
        make(&project, "new/folder/file", false).unwrap();
        make(&project, "new/empty", true).unwrap();
        assert_eq!(open(&project, at("new/folder/file")).unwrap().text, "");

        for to in ["b", "src", "new/empty"] {
            assert_eq!(move_to(&project, "a", to), Err(StatusCode::CONFLICT), "{to}");
        }
        fs::hard_link(project.folder().join("a"), project.folder().join("twin")).unwrap();
        assert_eq!(move_to(&project, "a", "twin"), Err(StatusCode::CONFLICT));
        assert_eq!(move_to(&project, "gone", "d"), Err(StatusCode::NOT_FOUND));
        move_to(&project, "src", "code").unwrap();
        move_to(&project, "a", "code/a").unwrap();
        assert_eq!(open(&project, at("code/a")).unwrap().text, "a");
        assert_eq!(open(&project, at("b")).unwrap().text, "b");
    }

    #[test]
    fn renaming_and_deleting_a_link_keep_what_it_leads_to() {
        let (root, project) = project(&[("src/a", "a")]);
        let other = root.path().join("other");
        fs::write(other.join("file"), "kept").unwrap();
        for (target, link) in [("../other", "outside"), ("src", "code"), ("nowhere", "broken"), ("../../other", "src/deep")] {
            symlink(target, project.folder().join(link)).unwrap();
        }

        assert_eq!(move_to(&project, "src", "broken"), Err(StatusCode::CONFLICT));
        for link in ["outside", "code", "broken"] {
            move_to(&project, link, "moved").unwrap();
            assert!(project.folder().join("moved").is_symlink());
            delete(&project, at("moved")).unwrap();
        }
        assert!(project.folder().join("src/a").exists());
        delete(&project, at("src")).unwrap();
        assert!(!project.folder().join("src").exists());
        assert_eq!(fs::read_to_string(other.join("file")).unwrap(), "kept");
    }

    #[test]
    fn no_request_leads_out_of_the_project_or_to_the_project_itself() {
        let (root, project) = project(&[("a", "a")]);
        let other = root.path().join("other");
        fs::write(other.join("file"), "kept").unwrap();
        symlink("../other", project.folder().join("link")).unwrap();
        for path in ["link/file", "../other/file", "a/../../other/file"] {
            let refused = [
                open(&project, at(path)).unwrap_err().status,
                change(&project, path, "new", "").unwrap_err(),
                move_to(&project, path, "b").unwrap_err(),
                move_to(&project, "a", path).unwrap_err(),
                make(&project, path, false).unwrap_err(),
                delete(&project, at(path)).unwrap_err().status,
            ];
            assert_eq!(refused, [StatusCode::FORBIDDEN; 6], "{path}");
        }
        for path in ["", "..", "a/.."] {
            assert_eq!(delete(&project, at(path)).unwrap_err().status, StatusCode::BAD_REQUEST, "{path}");
            assert_eq!(move_to(&project, path, "b"), Err(StatusCode::BAD_REQUEST), "{path}");
        }
        assert_eq!(fs::read_to_string(other.join("file")).unwrap(), "kept");
        assert_eq!(open(&project, at("a")).unwrap().text, "a");
    }
}
