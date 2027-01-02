//! Sends files and folders to the computer with the browser. A folder becomes one zip file, because Firefox cannot write into a folder.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File, Metadata};
use std::io::{self, BufWriter, ErrorKind, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, Local, Timelike};
use hyper::StatusCode;
use hyper::body::Bytes;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::files::regular_file;
use crate::text::{first_names, secret};
use crate::web::api::{self, Failure, Reply};
use crate::web::files::{CHUNK, failed, send_parts};
use crate::web::project::Project;
use crate::web::work;

/// How long the page can take to follow an address.
const MAX_AGE: Duration = Duration::from_secs(60);
/// A larger file needs the sizes of zip64. With less than 4 GB, there is room for one that gets larger by its compression.
const MAX_ZIP32: u64 = 4_000_000_000;

/// The downloads that the page has asked for and not started yet.
#[derive(Default)]
pub struct Downloads(Mutex<HashMap<String, Ticket>>);

struct Ticket {
    paths: Vec<String>,
    /// What the page knows to be missing.
    left_out: HashSet<String>,
    made: Instant,
}

impl Downloads {
    fn add(&self, paths: Vec<String>, left_out: HashSet<String>) -> io::Result<String> {
        let name = secret()?;
        let mut tickets = self.0.lock().unwrap();
        tickets.retain(|_, ticket| ticket.made.elapsed() < MAX_AGE);
        tickets.insert(name.clone(), Ticket { paths, left_out, made: Instant::now() });
        Ok(name)
    }

    fn take(&self, name: &str) -> Option<Ticket> {
        let ticket = self.0.lock().unwrap().remove(name)?;
        (ticket.made.elapsed() < MAX_AGE).then_some(ticket)
    }
}

/// What the page wants to download. Several files and folders arrive in one zip file.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Download {
    paths: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Ready {
    /// It works once and without the token, because a link of the page cannot send one.
    address: String,
    /// Names what is missing in the zip file, because it cannot be read, or because its name is not UTF-8.
    left_out: Option<String>,
}

fn name_of(project: &Project, path: &str) -> String {
    let name = if path.is_empty() { project.folder().file_name() } else { Path::new(path).file_name() };
    name.and_then(OsStr::to_str).unwrap_or("files").into()
}

/// What a download sends.
enum Content {
    File(File, Metadata),
    /// The places of files and folders with their names in the zip file.
    Zip(Vec<(String, PathBuf)>),
}

/// Finds what belongs to these paths, and the name of the download. Several are in a folder with the name of the one around all of them.
fn find(project: &Project, paths: &[String]) -> Result<(String, Content), Failure> {
    if let [path] = paths {
        let (place, name) = (project.resolve(path)?, name_of(project, path));
        if place.is_dir() {
            return Ok((name.clone(), Content::Zip(vec![(name, place)])));
        }
        let (file, metadata) = open(&place).map_err(|error| failed("read", &name, &error))?;
        return Ok((name, Content::File(file, metadata)));
    }
    let mut around = paths.first().map(Path::new).and_then(Path::parent).unwrap_or(Path::new(""));
    while !paths.iter().all(|path| Path::new(path).parent().is_some_and(|folder| folder.starts_with(around))) {
        // The paths come from the page, and one that is no name has no parent.
        let Some(above) = around.parent() else { break };
        around = above;
    }
    let name = name_of(project, &around.to_string_lossy());
    let place = |path: &String| {
        let own = Path::new(path).strip_prefix(around).unwrap_or(Path::new(path));
        Ok((format!("{name}/{}", own.display()), project.place(path)?))
    };
    let places = paths.iter().map(place).collect::<Result<_, Failure>>()?;
    Ok((name, Content::Zip(places)))
}

/// Looks for all errors before the download, because the browser does not show why one has failed.
pub fn prepare(project: &Project, Download { paths }: Download) -> Result<Ready, Failure> {
    let left_out = match find(project, &paths)?.1 {
        Content::File(..) => Vec::new(),
        Content::Zip(places) => walk(&places, |_, _, _| Ok(())).map_err(|(name, error)| failed("read", &name, &error))?,
    };
    let names = (!left_out.is_empty()).then(|| first_names(&left_out));
    let ticket = project.downloads.add(paths, left_out.into_iter().collect()).map_err(|error| {
        let error = format!("Cannot make an address for the download: {error}");
        Failure::new(StatusCode::INTERNAL_SERVER_ERROR, error)
    })?;
    Ok(Ready { address: format!("/project/{}/download/{ticket}", project.id()), left_out: names })
}

/// Answers the browser itself, which has only the address.
pub async fn send(project: Arc<Project>, ticket: &str) -> Result<Reply, Failure> {
    let Some(Ticket { paths, left_out, .. }) = project.downloads.take(ticket) else {
        return Err(Failure::new(StatusCode::NOT_FOUND, "This download is out of date. Start it again in the page."));
    };
    let (name, content) = work::on_disk(move || find(&project, &paths)).await?;

    let (page, parts) = mpsc::channel(2);
    let body = api::stream(parts);
    let (reply, send): (_, Box<dyn FnOnce() + Send>) = match content {
        Content::File(file, metadata) => {
            let size = metadata.len();
            (api::attachment(body, &name, Some(size)), Box::new(move || send_parts(file.take(size), &page)))
        }
        Content::Zip(places) => (api::attachment(body, &format!("{name}.zip"), None), Box::new(move || pack(&places, &left_out, page))),
    };
    tokio::task::spawn_blocking(send);
    Ok(reply)
}

/// Something else can take the place of a file at any time, and opening a pipe would wait.
fn open(place: &Path) -> io::Result<(File, Metadata)> {
    regular_file(place)?;
    let file = File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(place)?;
    let metadata = file.metadata()?;
    Ok((file, metadata))
}

enum Found {
    Folder,
    /// Where it leads.
    Link(String),
    File(File),
}

/// None for a pipe, a socket or a device.
fn look(place: &Path) -> io::Result<Option<(Found, Metadata)>> {
    let metadata = place.symlink_metadata()?;
    if metadata.is_dir() {
        return Ok(Some((Found::Folder, metadata)));
    }
    if metadata.is_symlink() {
        let target = fs::read_link(place)?.into_os_string().into_string();
        return Ok(Some((Found::Link(target.map_err(|_| io::Error::other("it is not UTF-8"))?), metadata)));
    }
    if !metadata.is_file() {
        return Ok(None);
    }
    open(place).map(|(file, metadata)| Some((Found::File(file), metadata)))
}

/// Goes through files and folders and all that is in them. A link is never followed, so this ends and stays inside.
/// Returns what cannot be read, and what has a name that no zip file can have. What is gone in the meantime is no loss.
/// Only what the user has chosen himself has to be there, and an error comes with its name.
fn walk(
    places: &[(String, PathBuf)],
    mut take: impl FnMut(&str, Found, &Metadata) -> io::Result<()>,
) -> Result<Vec<String>, (String, io::Error)> {
    let mut left_out = Vec::new();
    for chosen in places {
        let mut waiting = vec![chosen.clone()];
        while let Some((name, place)) = waiting.pop() {
            let read = || {
                let Some((found, metadata)) = look(&place)? else { return Ok(None) };
                let entries = match found {
                    Found::Folder => fs::read_dir(&place)?.collect::<io::Result<Vec<_>>>()?,
                    _ => Vec::new(),
                };
                Ok(Some((found, metadata, entries)))
            };
            let (found, metadata, entries) = match read() {
                Ok(Some(found)) => found,
                Ok(None) => continue,
                Err(error) if name == chosen.0 => return Err((name, error)),
                Err(error) => {
                    left_out.extend((error.kind() != ErrorKind::NotFound).then_some(name));
                    continue;
                }
            };
            for entry in entries {
                match entry.file_name().to_str() {
                    Some(own) => waiting.push((format!("{name}/{own}"), entry.path())),
                    None => left_out.push(format!("{name}/{}", entry.file_name().to_string_lossy())),
                }
            }
            take(&name, found, &metadata).map_err(|error| (name, error))?;
        }
    }
    Ok(left_out)
}

/// What the zip file writes to. Once nobody needs it any more, it takes all that comes, because the end of the archive is still written then.
struct Output {
    page: mpsc::Sender<io::Result<Bytes>>,
    is_over: Rc<Cell<bool>>,
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !self.is_over.get() && self.page.blocking_send(Ok(Bytes::copy_from_slice(bytes))).is_err() {
            self.is_over.set(true);
            return Err(ErrorKind::BrokenPipe.into());
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Sends files and folders as a zip file. After an error, the connection breaks off, so the browser knows that it is incomplete.
/// That also happens when something is missing that is not in `known`, because the page can no longer say so.
fn pack(places: &[(String, PathBuf)], known: &HashSet<String>, page: mpsc::Sender<io::Result<Bytes>>) {
    let is_over = Rc::new(Cell::new(false));
    let output = Output { page: page.clone(), is_over: is_over.clone() };
    let mut archive = ZipWriter::new_stream(BufWriter::with_capacity(CHUNK, output));
    let add = |path: &str, found: Found, metadata: &Metadata| {
        let options = options(metadata);
        match found {
            Found::Folder => archive.add_directory(path, options)?,
            Found::Link(target) => archive.add_symlink(path, target, options)?,
            Found::File(file) => {
                archive.start_file(path, options)?;
                io::copy(&mut file.take(metadata.len()), &mut archive)?;
            }
        }
        Ok(())
    };
    let packed = match walk(places, add) {
        Err((_, error)) => Err(error),
        Ok(left_out) => match left_out.iter().find(|path| !known.contains(*path)) {
            Some(path) => Err(io::Error::other(format!("{path} cannot be read any more"))),
            None => Ok(()),
        },
    };
    // An archive that is dropped writes its end, which would make it look complete.
    is_over.set(is_over.get() || packed.is_err());
    let ended = packed.and_then(|()| Ok(archive.finish()?.into_inner().into_inner()?));
    if let Err(error) = ended {
        let _ = page.blocking_send(Err(error));
    }
}

fn options(metadata: &Metadata) -> SimpleFileOptions {
    let time = metadata.modified().ok().map(DateTime::<Local>::from).and_then(|time| {
        let [month, day, hour, minute, second] =
            [time.month(), time.day(), time.hour(), time.minute(), time.second()].map(|part| part as u8);
        zip::DateTime::from_date_and_time(time.year().try_into().ok()?, month, day, hour, minute, second).ok()
    });
    SimpleFileOptions::default()
        // More would take longer than it saves, apart from a very slow connection.
        .compression_level(Some(1))
        .unix_permissions(metadata.mode() & 0o777)
        .last_modified_time(time.unwrap_or_default())
        .large_file(metadata.len() > MAX_ZIP32)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io::Cursor;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use http_body_util::BodyExt;
    use zip::ZipArchive;

    use super::*;
    use crate::web::files::tests::project;

    fn prepared(project: &Project, path: &str) -> Result<Ready, (u16, String)> {
        prepared_all(project, &[path])
    }

    fn prepared_all(project: &Project, paths: &[&str]) -> Result<Ready, (u16, String)> {
        prepare(project, Download { paths: paths.iter().map(|path| path.to_string()).collect() })
            .map_err(|failure| (failure.status.as_u16(), failure.error))
    }

    fn ticket(ready: &Ready) -> &str {
        ready.address.rsplit('/').next().unwrap()
    }

    async fn download(project: &Arc<Project>, path: &str) -> (Reply, Option<String>) {
        let ready = prepared(project, path).unwrap();
        (send(project.clone(), ticket(&ready)).await.unwrap(), ready.left_out)
    }

    /// What is in a zip file: the kind and the content of each entry. That of a link is where it leads.
    fn unpacked(bytes: Vec<u8>) -> BTreeMap<String, (char, Vec<u8>)> {
        let mut archive = ZipArchive::new(Cursor::new(bytes)).unwrap();
        let count = archive.len();
        let entry = |index: usize| {
            let mut file = archive.by_index(index).unwrap();
            let kind = if file.is_dir() { 'd' } else { if file.is_symlink() { 'l' } else { 'f' } };
            let mut content = Vec::new();
            file.read_to_end(&mut content).unwrap();
            (file.name().unwrap().into_owned(), (kind, content))
        };
        (0..count).map(entry).collect()
    }

    async fn all(reply: Reply) -> Vec<u8> {
        reply.into_body().collect().await.unwrap().to_bytes().to_vec()
    }

    #[tokio::test]
    async fn a_file_arrives_as_it_is() {
        let large: Vec<u8> = (0..CHUNK * 3 + 7).map(|index| (index % 251) as u8).collect();
        let (_root, project) = project(&[("src/ü \"a\".bin", large.as_slice()), ("empty", b"")]);
        symlink("src", project.folder().join("code")).unwrap();
        let project = Arc::new(project);
        for path in ["src/ü \"a\".bin", "code/ü \"a\".bin"] {
            let (reply, _) = download(&project, path).await;
            let header = |name: &str| reply.headers()[name].to_str().unwrap().to_string();
            assert_eq!(header("content-disposition"), "attachment; filename*=UTF-8''%C3%BC%20%22a%22.bin");
            assert_eq!(header("content-type"), "application/octet-stream");
            assert_eq!(header("content-length"), large.len().to_string());
            assert!(all(reply).await == large);
        }
        assert!(all(download(&project, "empty").await.0).await.is_empty());
    }

    #[tokio::test]
    async fn an_address_works_once_and_only_for_its_project() {
        let (_root, one) = project(&[("a", "a")]);
        let (_other_root, other) = project(&[("a", "other")]);
        let (one, other) = (Arc::new(one), Arc::new(other));
        let ready = prepared(&one, "a").unwrap();
        assert!(ready.address.starts_with(&format!("/project/{}/download/", one.id())));
        assert_eq!(ticket(&ready).len(), 64);
        assert_eq!(send(other, ticket(&ready)).await.unwrap_err().status, StatusCode::NOT_FOUND);
        assert_eq!(all(send(one.clone(), ticket(&ready)).await.unwrap()).await, b"a");
        assert_eq!(send(one.clone(), ticket(&ready)).await.unwrap_err().status, StatusCode::NOT_FOUND);

        let ready = prepared(&one, "a").unwrap();
        for ticket in one.downloads.0.lock().unwrap().values_mut() {
            ticket.made = Instant::now().checked_sub(MAX_AGE).unwrap();
        }
        assert_eq!(send(one, ticket(&ready)).await.unwrap_err().status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_folder_arrives_with_all_that_is_in_it_and_nothing_from_outside() {
        let large = vec![b'a'; CHUNK * 4];
        let files: [(&str, &[u8]); 5] = [
            (".gitignore", b"*.log\n"),
            ("src/a.log", b"ignored"),
            ("src/.git/config", b"[core]"),
            ("src/deep/er/ü", b"text"),
            ("src/large", &large),
        ];
        let (root, project) = project(&files);
        fs::write(root.path().join("other/secret"), "secret").unwrap();
        let src = project.folder().join("src");
        fs::create_dir(src.join("empty")).unwrap();
        for (target, link) in [("../../other", "out"), ("/dev/zero", "zero"), (".", "around"), ("nowhere", "broken")] {
            symlink(target, src.join(link)).unwrap();
        }
        let pipe = std::ffi::CString::new(src.join("pipe").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        let project = Arc::new(project);

        let (reply, left_out) = download(&project, "src").await;
        assert_eq!(left_out, None);
        assert_eq!(reply.headers()["content-disposition"], "attachment; filename*=UTF-8''src.zip");
        let bytes = all(reply).await;
        assert!(bytes.len() < large.len());
        let entries = unpacked(bytes);
        let expected: [(&str, char, &[u8]); 13] = [
            ("src/", 'd', b""),
            ("src/.git/", 'd', b""),
            ("src/.git/config", 'f', b"[core]"),
            ("src/a.log", 'f', b"ignored"),
            ("src/around", 'l', b"."),
            ("src/broken", 'l', b"nowhere"),
            ("src/deep/", 'd', b""),
            ("src/deep/er/", 'd', b""),
            ("src/deep/er/ü", 'f', b"text"),
            ("src/empty/", 'd', b""),
            ("src/large", 'f', &large),
            ("src/out", 'l', b"../../other"),
            ("src/zero", 'l', b"/dev/zero"),
        ];
        let expected: BTreeMap<_, _> = expected.iter().map(|(name, kind, content)| (name.to_string(), (*kind, content.to_vec()))).collect();
        assert!(entries == expected, "{:?}", entries.keys());

        assert!(unpacked(all(download(&project, "").await.0).await).contains_key("work/src/a.log"));
    }

    #[tokio::test]
    async fn several_files_arrive_in_the_folder_around_them() {
        let (root, project) =
            project(&[("src/a", "a"), ("src/deep/a", "deep"), ("src/deep/other", ""), ("src/b/c", "c"), ("lib/a", "lib")]);
        symlink("a", project.folder().join("src/link")).unwrap();
        symlink("../other", project.folder().join("out")).unwrap();
        fs::write(root.path().join("other/secret"), "secret").unwrap();
        let project = Arc::new(project);
        let names = async |paths: &[&str]| {
            let reply = send(project.clone(), ticket(&prepared_all(&project, paths).unwrap())).await.unwrap();
            let name = reply.headers()["content-disposition"].to_str().unwrap().rsplit("''").next().unwrap().to_string();
            (name, unpacked(all(reply).await).into_keys().collect::<Vec<_>>().join(" "))
        };
        let (name, files) = names(&["src/a", "src/deep/a", "src/b", "src/link"]).await;
        assert_eq!((&*name, &*files), ("src.zip", "src/a src/b/ src/b/c src/deep/a src/link"));
        let (name, files) = names(&["src/a", "lib/a", "out"]).await;
        assert_eq!((&*name, &*files), ("work.zip", "work/lib/a work/out work/src/a"));
        assert_eq!(prepared_all(&project, &["src/a", "gone"]).unwrap_err(), (404, "work/gone does not exist.".into()));
        assert_eq!(prepared_all(&project, &["src/a", "out/secret"]).unwrap_err().0, 403);
        for paths in [&[][..], &["..", "a"], &["", "src"], &["/etc/passwd", "src/a"]] {
            assert!(prepared_all(&project, paths).is_err() || paths.is_empty(), "{paths:?}");
        }
    }

    #[tokio::test]
    async fn what_cannot_be_read_is_named() {
        let (_root, project) = project(&[("data/open", "a"), ("data/closed", "b"), ("data/folder/c", "c")]);
        let data = project.folder().join("data");
        let set = |path: &str, mode: u32| fs::set_permissions(data.join(path), fs::Permissions::from_mode(mode)).unwrap();
        set("closed", 0);
        set("folder", 0);
        // Some drives, such as those of macOS, refuse a name that is not UTF-8.
        let has_other_name = fs::write(data.join(OsStr::from_bytes(b"caf\xe9")), "").is_ok();
        // The superuser may read everything.
        if File::open(data.join("closed")).is_ok() {
            return;
        }
        let project = Arc::new(project);
        let (reply, left_out) = download(&project, "data").await;
        let entries = unpacked(all(reply).await);
        let alone = prepared(&project, "data/closed").unwrap_err();
        set("folder", 0o755);
        let mut names: Vec<_> = left_out.as_deref().unwrap().split(", ").collect();
        names.sort();
        let expected = ["data/caf\u{fffd}", "data/closed", "data/folder"];
        assert_eq!(names, if has_other_name { &expected[..] } else { &expected[1..] });
        assert_eq!(entries.into_keys().collect::<Vec<_>>(), ["data/", "data/open"]);
        assert!(alone.1.starts_with("Cannot read closed: "), "{}", alone.1);

        // The page cannot say that another one is missing by now, so the download has to fail.
        let ready = prepared(&project, "data").unwrap();
        set("open", 0);
        let reply = send(project.clone(), ticket(&ready)).await.unwrap();
        assert!(reply.into_body().collect().await.is_err());
    }

    #[tokio::test]
    async fn no_download_leads_out_of_the_project() {
        let (root, project) = project(&[("a", "a")]);
        fs::write(root.path().join("other/secret"), "secret").unwrap();
        for (target, link) in [("../other", "out"), ("../other/secret", "file"), ("/dev/zero", "zero")] {
            symlink(target, project.folder().join(link)).unwrap();
        }
        let secret = root.path().join("other/secret");
        for path in ["../other", "out", "out/secret", "file", "zero", secret.to_str().unwrap()] {
            assert_eq!(prepared(&project, path).unwrap_err().0, 403, "{path}");
        }
        assert_eq!(prepared(&project, "gone").unwrap_err(), (404, "gone does not exist.".into()));

        // Something else can be there by the time the browser asks.
        let ready = prepared(&project, "a").unwrap();
        fs::remove_file(project.folder().join("a")).unwrap();
        symlink("../other/secret", project.folder().join("a")).unwrap();
        assert_eq!(send(Arc::new(project), ticket(&ready)).await.unwrap_err().status, StatusCode::FORBIDDEN);
    }

    #[test]
    fn an_archive_that_breaks_off_does_not_look_complete() {
        let (_root, project) = project(&[("src/a", "a")]);
        let (page, mut parts) = mpsc::channel(10);
        let places = |name: &str| vec![(name.to_string(), project.folder().join(name))];
        pack(&places("gone"), &HashSet::new(), page);
        assert!(parts.blocking_recv().unwrap().is_err());
        assert!(parts.blocking_recv().is_none());

        // The user has cancelled it.
        let (page, parts) = mpsc::channel(10);
        drop(parts);
        pack(&places("src"), &HashSet::new(), page);
    }
}
