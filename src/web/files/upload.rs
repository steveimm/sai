//! Takes files and folders from the computer with the browser. All of an upload is one request, so nothing is left of one that breaks off.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::BodyExt;
use hyper::body::{Bytes, Incoming};
use hyper::{Request, StatusCode};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::files::{TemporaryFolder, close};
use crate::web::api::{self, Failure, MAX_BODY, Reply};
use crate::web::files::{already_there, failed, to_trash};
use crate::web::project::Project;
use crate::web::work;

/// How the folder starts in which an upload waits until it is complete. The tree shows it, because one can be left behind, such as by a crash.
const UNFINISHED: &str = ".sai-upload-";
/// After this time without a byte, the other computer is gone, such as in another network.
const SILENCE: Duration = Duration::from_secs(60);

/// What is in front of the files.
#[derive(Deserialize)]
struct Announced {
    /// Of the `Upload` as JSON, in bytes.
    size: usize,
}

/// Names that the page is about to upload into a folder.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Arriving {
    folder: String,
    names: Vec<String>,
}

/// It comes in front of the bytes of all its files, which have the same order.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Upload {
    folder: String,
    /// The names in the folder that the user wants to replace.
    replaced: Vec<String>,
    items: Vec<Item>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Item {
    /// In the folder of the upload.
    path: String,
    /// None for a folder.
    size: Option<u64>,
}

/// The path comes from another computer. With only names in it, it stays in its folder.
fn check(path: &str) -> Result<(), Failure> {
    if path.split('/').all(|name| !["", ".", ".."].contains(&name) && !name.contains('\0')) {
        return Ok(());
    }
    Err(Failure::new(StatusCode::BAD_REQUEST, format!("{path:?} cannot be the name of an uploaded file.")))
}

fn at(folder: &str, path: &str) -> String {
    if folder.is_empty() { path.into() } else { format!("{folder}/{path}") }
}

fn make_waiting(place: &Path, folder: &str) -> Result<TemporaryFolder, Failure> {
    let name = if folder.is_empty() { "this folder" } else { folder };
    TemporaryFolder::with_prefix(place, UNFINISHED).map_err(|error| failed("write to", name, &error))
}

/// Which of these names exist already, so that the page can ask the user.
/// A folder that takes no files is refused here, because the next answer comes only after all of them were sent.
pub fn existing(project: &Project, Arriving { folder, names }: Arriving) -> Result<Vec<String>, Failure> {
    let place = project.resolve(&folder)?;
    names.iter().try_for_each(|name| check(name))?;
    make_waiting(&place, &folder)?;
    Ok(names.into_iter().filter(|name| place.join(name).symlink_metadata().is_ok()).collect())
}

/// The bytes of a request, for a thread that may block.
struct Body {
    parts: mpsc::Receiver<Bytes>,
    rest: Bytes,
}

impl Read for Body {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.rest.is_empty() {
            let Some(part) = self.parts.blocking_recv() else { return Ok(0) };
            self.rest = part;
        }
        let part = self.rest.split_to(self.rest.len().min(buffer.len()));
        buffer[..part.len()].copy_from_slice(&part);
        Ok(part.len())
    }
}

pub async fn upload(project: Arc<Project>, request: Request<Incoming>) -> Result<Reply, Failure> {
    let Announced { size } = api::query(&request)?;
    let (sender, parts) = mpsc::channel(2);
    let receiving = tokio::task::spawn_blocking(move || receive(&project, size, &mut Body { parts, rest: Bytes::new() }));
    let mut body = request.into_body();
    while let Ok(Some(Ok(frame))) = timeout(SILENCE, body.frame()).await {
        // After an error, the rest is still read, or the connection would end before the page has the answer.
        if let Ok(part) = frame.into_data() {
            let _ = sender.send(part).await;
        }
    }
    drop(sender);
    work::result_of(receiving).await?;
    Ok(api::json(StatusCode::OK, &()))
}

/// Writes all files to a folder of their own first, so the project never has one that is incomplete.
fn receive(project: &Project, size: usize, body: &mut impl Read) -> Result<(), Failure> {
    let cannot = |action: &str, error: io::Error| failed("upload", action, &error);
    if size > MAX_BODY {
        return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE, "These are too many files at once."));
    }
    let mut text = vec![0; size];
    body.read_exact(&mut text).map_err(|error| cannot("the files", error))?;
    let Upload { folder, replaced, items } = serde_json::from_slice(&text).map_err(api::invalid)?;
    items.iter().try_for_each(|item| check(&item.path))?;

    let place = project.resolve(&folder)?;
    let waiting = make_waiting(&place, &folder)?;
    let files = waiting.path().join("files");
    // Next to the files and not with them, because one of them can have this name.
    let prepared = fs::write(waiting.path().join(".gitignore"), "*\n").and_then(|()| fs::create_dir(&files));
    prepared.map_err(|error| cannot("the files", error))?;
    for Item { path, size } in &items {
        receive_item(&files.join(path), *size, body).map_err(|error| cannot(&at(&folder, path), error))?;
    }

    let names: BTreeSet<&str> = items.iter().filter_map(|item| item.path.split('/').next()).collect();
    let _lock = project.lock_files();
    // A link that leads elsewhere can have taken the place of the folder in the meantime.
    let place = project.resolve(&folder).ok().filter(|now| *now == place).ok_or_else(|| gone(&folder))?;
    let mut problems = Vec::new();
    for name in names {
        let path = at(&folder, name);
        match put(project, &files.join(name), &place.join(name), &path, replaced.iter().any(|replaced| replaced == name)) {
            Ok(()) => project.languages.written.add(&path),
            Err(problem) => problems.push(problem.error),
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(Failure::new(StatusCode::CONFLICT, problems.join("\n"))) }
}

fn receive_item(place: &Path, size: Option<u64>, body: &mut impl Read) -> io::Result<()> {
    let Some(size) = size else { return fs::create_dir_all(place) };
    fs::create_dir_all(place.parent().unwrap_or(place))?;
    let mut file = File::create_new(place)?;
    if io::copy(&mut body.take(size), &mut file)? < size {
        return Err(io::Error::other("the connection has ended"));
    }
    close(file)
}

fn gone(path: &str) -> Failure {
    let name = if path.is_empty() { "Nothing" } else { path };
    let error = format!("{name} was not uploaded, because the folder of the upload was moved or deleted in the meantime.");
    Failure::new(StatusCode::CONFLICT, error)
}

/// Moves a complete file or folder to its place. What it replaces goes to the trash, because the user has not seen what is in it.
fn put(project: &Project, new: &Path, place: &Path, path: &str, can_replace: bool) -> Result<(), Failure> {
    // The agent can delete ignored files at any time, and nothing may go to the trash for a file that is gone.
    new.symlink_metadata().map_err(|_| gone(path))?;
    if let Ok(old) = place.symlink_metadata() {
        if !can_replace {
            return Err(already_there(path));
        }
        // The browser does not know whether a file is a program.
        if old.is_file() && new.is_file() {
            let _ = fs::set_permissions(new, fs::Permissions::from_mode(old.permissions().mode() & 0o777));
        }
        to_trash(project, place, path)?;
    }
    fs::rename(new, place).map_err(|error| failed("upload", path, &error))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use serde_json::json;

    use super::*;
    use crate::web::files::tests::project;

    /// Uploads files with their text, and folders without one.
    fn send(project: &Project, folder: &str, replaced: &[&str], items: &[(&str, Option<&str>)]) -> Result<(), (u16, String)> {
        let list: Vec<_> = items.iter().map(|(path, text)| json!({ "path": path, "size": text.map(str::len) })).collect();
        let head = json!({ "folder": folder, "replaced": replaced, "items": list }).to_string();
        let texts: String = items.iter().filter_map(|(_, text)| *text).collect();
        receive(project, head.len(), &mut (head + &texts).as_bytes()).map_err(|failure| (failure.status.as_u16(), failure.error))
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn files_and_folders_arrive_in_their_folder() {
        let (root, project) = project(&[("src/a", "a")]);
        symlink("src", project.folder().join("code")).unwrap();
        let items = [
            ("b", Some("one")),
            (".gitignore", Some("")),
            ("new/deep/ü", Some("two")),
            ("new/empty", None),
            ("new", None),
            ("c", Some("3")),
        ];
        send(&project, "code", &[], &items).unwrap();
        let read = |path: &str| fs::read_to_string(project.folder().join("src").join(path)).unwrap();
        assert_eq!(["a", "b", ".gitignore", "new/deep/ü", "c"].map(read), ["a", "one", "", "two", "3"]);
        assert_eq!(names(&project.folder().join("src/new")), ["deep", "empty"]);
        // Nothing else is left.
        assert_eq!(names(&project.folder().join("src")), [".gitignore", "a", "b", "c", "new"]);
        send(&project, "", &[], &[("top", Some("top"))]).unwrap();
        assert_eq!(names(project.folder()), ["code", "src", "top"]);
        assert_eq!(names(root.path()), ["other", "work"]);
    }

    #[test]
    fn a_name_of_the_browser_never_leads_out_of_the_folder() {
        let (root, project) = project(&[("src/a", "a")]);
        for (target, link) in [("../other", "out"), ("nowhere", "broken")] {
            symlink(target, project.folder().join(link)).unwrap();
        }
        let absolute = root.path().join("other/b");
        for path in ["../b", "..", ".", "", "a/../../b", "/b", "b/", "a//b", "./b", "b\0", absolute.to_str().unwrap()] {
            assert_eq!(send(&project, "src", &[path], &[(path, Some("b"))]).unwrap_err().0, 400, "{path:?}");
            let arriving = Arriving { folder: "src".into(), names: vec![path.into()] };
            assert_eq!(existing(&project, arriving).unwrap_err().status, StatusCode::BAD_REQUEST, "{path:?}");
        }
        for folder in ["..", "../other", "out", "/", "src/../../other"] {
            assert_eq!(send(&project, folder, &[], &[("b", Some("b"))]).unwrap_err().0, 403, "{folder}");
        }
        // The name of a link is taken, and nothing is written to where it leads.
        for path in ["out", "broken", "out/b"] {
            assert_eq!(send(&project, "", &[], &[(path, Some("b"))]).unwrap_err().0, 409, "{path}");
        }
        assert_eq!(send(&project, "src/a", &[], &[("b", Some("b"))]).unwrap_err().0, 500);
        assert_eq!(send(&project, "gone", &[], &[("b", Some("b"))]).unwrap_err(), (404, "gone does not exist.".into()));
        assert_eq!(names(&root.path().join("other")), [""; 0]);
        assert_eq!(names(&project.folder().join("src")), ["a"]);
        assert_eq!(names(project.folder()), ["broken", "out", "src"]);
    }

    #[test]
    fn only_what_the_user_has_chosen_is_replaced_and_goes_to_the_trash() {
        let (root, project) = project(&[("run.sh", "old"), ("b", "old"), ("src/a", "old"), ("src/mine", "mine")]);
        fs::write(root.path().join("other/kept"), "kept").unwrap();
        symlink("../other/kept", project.folder().join("link")).unwrap();
        fs::set_permissions(project.folder().join("run.sh"), fs::Permissions::from_mode(0o750)).unwrap();
        let arriving = Arriving { folder: String::new(), names: ["run.sh", "new", "src", "link"].map(String::from).into() };
        assert_eq!(existing(&project, arriving).unwrap(), ["run.sh", "src", "link"]);

        let items = [("b", Some("new")), ("link", Some("new")), ("new", Some("new")), ("run.sh", Some("new")), ("src/a", Some("new"))];
        // The name of b has appeared after the question.
        let error = send(&project, "", &["run.sh", "src", "link"], &items).unwrap_err();
        assert_eq!(error, (409, "b already exists.".into()));
        let read = |path: &str| fs::read_to_string(project.folder().join(path)).unwrap();
        assert_eq!(["b", "link", "new", "run.sh", "src/a"].map(read), ["old", "new", "new", "new", "new"]);
        assert_eq!(names(&project.folder().join("src")), ["a"]);
        assert_eq!(project.folder().join("run.sh").metadata().unwrap().permissions().mode() & 0o777, 0o750);

        let trash = root.path().join("trash/files");
        assert_eq!(names(&trash), ["link", "run.sh", "src"]);
        assert_eq!(fs::read_to_string(trash.join("src/mine")).unwrap(), "mine");
        assert_eq!(fs::read_to_string(root.path().join("other/kept")).unwrap(), "kept");
    }

    /// Does something as soon as the files are sent, which is before they are moved to their place.
    struct Before<'a, Work: FnMut()>(&'a [u8], Work);

    impl<Work: FnMut()> Read for Before<'_, Work> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let count = self.0.read(buffer)?;
            if self.0.is_empty() {
                (self.1)();
            }
            Ok(count)
        }
    }

    #[test]
    fn an_old_file_stays_when_the_new_one_is_gone() {
        let run = |change: &dyn Fn(&Path)| {
            let (root, project) = project(&[("src/a", "old")]);
            fs::write(root.path().join("other/a"), "outside").unwrap();
            let head = json!({ "folder": "src", "replaced": ["a"], "items": [{ "path": "a", "size": 3 }] }).to_string();
            let body = format!("{head}new");
            let result = receive(&project, head.len(), &mut Before(body.as_bytes(), || change(root.path())));
            assert!(result.unwrap_err().error.ends_with("because the folder of the upload was moved or deleted in the meantime."));
            assert!(!root.path().join("trash").exists());
            assert_eq!(fs::read_to_string(root.path().join("other/a")).unwrap(), "outside");
            root
        };
        let src = |root: &Path| root.join("work/src");
        let root = run(&|root| {
            let waiting = fs::read_dir(src(root)).unwrap().flatten().find(|entry| entry.file_name() != "a").unwrap();
            let _ = fs::remove_dir_all(waiting.path());
        });
        assert_eq!(fs::read_to_string(src(root.path()).join("a")).unwrap(), "old");

        let root = run(&|root| {
            if fs::rename(src(root), root.join("work/moved")).is_ok() {
                fs::create_dir(src(root)).unwrap();
                fs::write(src(root).join("a"), "another").unwrap();
            }
        });
        assert_eq!(fs::read_to_string(src(root.path()).join("a")).unwrap(), "another");
        // The link can also lead to the folder itself, which is outside now.
        for target in ["../other", "../moved"] {
            run(&|root| {
                if !src(root).is_symlink() {
                    fs::rename(src(root), root.join("moved")).unwrap();
                    symlink(target, src(root)).unwrap();
                }
            });
        }
    }

    #[test]
    fn a_folder_that_takes_no_files_is_refused_before_they_are_sent() {
        let (_root, project) = project(&[("src/a", "a")]);
        let src = project.folder().join("src");
        fs::set_permissions(&src, fs::Permissions::from_mode(0o555)).unwrap();
        // The superuser may write everywhere.
        let is_closed = File::create(src.join("probe")).is_err();
        let result = existing(&project, Arriving { folder: "src".into(), names: vec!["b".into()] });
        fs::set_permissions(&src, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!is_closed || result.unwrap_err().error.starts_with("Cannot write to src: "));
    }

    #[test]
    fn without_a_trash_nothing_is_replaced() {
        let (root, project) = project(&[("a", "old")]);
        fs::write(root.path().join("trash"), "").unwrap();
        let (_, error) = send(&project, "", &["a"], &[("a", Some("new")), ("b", Some("new"))]).unwrap_err();
        assert!(error.starts_with("a was not replaced, because it cannot go to the trash: "), "{error}");
        assert_eq!(fs::read_to_string(project.folder().join("a")).unwrap(), "old");
        assert_eq!(names(project.folder()), ["a", "b"]);
    }

    #[test]
    fn an_upload_that_breaks_off_changes_nothing() {
        let (_root, project) = project(&[("a", "old")]);
        let item = |path: &str, size: u64| json!({ "path": path, "size": size });
        let head = json!({ "folder": "", "replaced": ["a"], "items": [item("b", 1), item("a", 10)] }).to_string();
        for body in [format!("{head}bhalf"), head.clone(), head[..10].into(), String::new()] {
            assert!(receive(&project, head.len(), &mut body.as_bytes()).is_err());
            assert_eq!(names(project.folder()), ["a"]);
        }
        assert_eq!(fs::read_to_string(project.folder().join("a")).unwrap(), "old");
        assert_eq!(receive(&project, MAX_BODY + 1, &mut &b""[..]).unwrap_err().status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(send(&project, "", &[], &[("c", Some("1")), ("c", Some("2"))]).unwrap_err().0, 500);
        assert_eq!(names(project.folder()), ["a"]);
    }
}
