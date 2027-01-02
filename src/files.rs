use std::fs::{self, DirEntry, File, Metadata, Permissions, TryLockError};
use std::io::{Read, Write};
use std::os::fd::IntoRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::text::{NO_HASH, composed, hash, head_str, new_id};

/// More than any instructions, skill or mcp.json has.
const MAX_TEXT_BYTES: u64 = 10_000_000;
/// Bytes of the name of a project in that of its folder. Most drives allow 255 for the whole.
const MAX_NAME: usize = 60;
/// Links that `follow_links` follows, as many as Linux.
const MAX_LINKS: usize = 40;

/// Creates a folder that other users cannot read.
pub fn create_private_dir(path: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

pub fn folder_name(project: &Path) -> String {
    let name = project.file_name().unwrap_or_default().to_string_lossy();
    let name = composed(&name).replace(|c: char| c.is_whitespace() || c.is_control(), "-");
    format!("{}-{:08x}", head_str(&name, MAX_NAME), hash(NO_HASH, project.as_os_str().as_bytes()) as u32)
}

/// Makes other sai processes wait before they change files in this folder, until the result is dropped.
/// None after two seconds, because the interface waits too, and on a drive without locks. sai goes on without the lock then.
pub fn lock(folder: &Path) -> Option<File> {
    let folder = File::open(folder).ok()?;
    for _ in 0..200 {
        match folder.try_lock() {
            Ok(()) => return Some(folder),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
            Err(TryLockError::Error(_)) => return None,
        }
    }
    None
}

/// Writes a file as a whole, so that a crash or a full disk leaves the old one.
pub fn replace_file(path: &Path, data: impl AsRef<[u8]>) -> std::io::Result<()> {
    replace_file_with_mode(path, data, None)
}

/// The same, and `mode` says who can use the new file.
pub fn replace_file_with_mode(path: &Path, data: impl AsRef<[u8]>, mode: Option<u32>) -> std::io::Result<()> {
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    let write = || {
        let mut file = File::options().write(true).create(true).truncate(true).mode(mode.unwrap_or(0o666)).open(&temporary)?;
        if let Some(mode) = mode {
            file.set_permissions(Permissions::from_mode(mode))?;
        }
        file.write_all(data.as_ref())
    };
    let replaced = write().and_then(|()| fs::rename(&temporary, path));
    if replaced.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    replaced
}

/// Writes a file in place, because a new one with the same name would break hard links and files that are mounted into a container.
/// `old` is its content until then, which comes back after an error. None creates the file, and its folder too.
pub fn overwrite(path: &Path, name: &str, old: Option<&[u8]>, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent().filter(|_| old.is_none()) {
        fs::create_dir_all(parent).with_context(|| format!("Cannot create the folder of {name}"))?;
    }

    if let Err(error) = write_in_place(path, data) {
        let _ = match old {
            Some(old) => write_in_place(path, old),
            // The path can be a link, which stays.
            None => fs::canonicalize(path).and_then(fs::remove_file),
        };
        let state = if fs::read(path).ok().as_deref() == old { "" } else { ", which is incomplete now" };
        return Err(error).with_context(|| format!("Cannot write {name}{state}"));
    }
    Ok(())
}

/// Does not empty the file first, so that on a full disk the old content still has its place.
fn write_in_place(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut file = File::options().write(true).create(true).truncate(false).open(path)?;
    file.write_all(data)?;
    file.set_len(data.len() as u64)?;
    close(file)
}

/// Network drives can report a full disk only here, and dropping a file hides that.
pub fn close(file: File) -> std::io::Result<()> {
    if unsafe { libc::close(file.into_raw_fd()) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// A new file that only the user can read. It is deleted when this is dropped.
pub struct TemporaryFile(PathBuf);

impl TemporaryFile {
    pub fn new(text: impl AsRef<[u8]>) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("sai-{}.md", new_id()));
        let mut file = File::options().write(true).create_new(true).mode(0o600).open(&path)?;
        let created = Self(path);
        file.write_all(text.as_ref())?;
        Ok(created)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// A new folder that only the user can open. It is deleted with its content when this is dropped.
pub struct TemporaryFolder(PathBuf);

impl TemporaryFolder {
    pub fn new(parent: &Path) -> std::io::Result<Self> {
        Self::with_prefix(parent, "sai-")
    }

    pub fn with_prefix(parent: &Path, prefix: &str) -> std::io::Result<Self> {
        let path = parent.join(format!("{prefix}{}", new_id()));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TemporaryFolder {
    fn drop(&mut self) {
        // A program that was just killed can still add a file in the meantime.
        for _ in 0..5 {
            if fs::remove_dir_all(&self.0).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Refuses folders, pipes and devices. Reading a pipe or device could wait or go on forever, and a repository can have a link to one.
pub fn regular_file(path: &Path) -> std::io::Result<Metadata> {
    let metadata = std::fs::metadata(path)?;
    if metadata.is_file() { Ok(metadata) } else { Err(std::io::Error::other("it is not a regular file")) }
}

/// Whether an entry is a folder or a link to one. A folder itself is not touched, because it can be a drive that hangs.
pub fn is_folder(entry: &DirEntry) -> bool {
    entry.file_type().is_ok_and(|kind| kind.is_dir() || (kind.is_symlink() && entry.path().is_dir()))
}

/// Where the links in a path lead, also when nothing is there yet.
/// None for a path without links, and for one with more links than Linux follows, which the system does not open either.
pub fn follow_links(path: &Path) -> Option<PathBuf> {
    let parts = |path: &Path| path.components().rev().map(|part| part.as_os_str().to_owned()).collect::<Vec<_>>();
    let mut rest = parts(path);
    let mut real = PathBuf::new();
    let mut links = 0;
    while let Some(part) = rest.pop() {
        if part == ".." {
            real.pop();
            continue;
        }
        real.push(part);
        if let Ok(target) = std::fs::read_link(&real) {
            if links == MAX_LINKS {
                return None;
            }
            real.pop();
            rest.extend(parts(&target));
            links += 1;
        }
    }
    (links > 0).then(|| real.components().collect())
}

/// Reads a file from any editor, without a byte order mark and Windows line ends. Invalid UTF-8 is replaced.
pub fn read_text(path: &Path) -> std::io::Result<String> {
    regular_file(path)?;
    // Files of /proc count as regular and empty, but can be larger than the memory.
    let mut bytes = Vec::new();
    if File::open(path)?.take(MAX_TEXT_BYTES + 1).read_to_end(&mut bytes)? as u64 > MAX_TEXT_BYTES {
        return Err(std::io::Error::other("it is larger than 10 MB"));
    }
    Ok(String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').replace("\r\n", "\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipes_devices_and_very_large_files_are_not_read() {
        assert_eq!(read_text(Path::new("/dev/null")).unwrap_err().to_string(), "it is not a regular file");
        assert_eq!(read_text(Path::new("/nowhere")).unwrap_err().kind(), std::io::ErrorKind::NotFound);

        let large = std::env::temp_dir().join(format!("sai-large-{}", std::process::id()));
        File::create(&large).unwrap().set_len(MAX_TEXT_BYTES + 1).unwrap();
        let error = read_text(&large).map(drop).unwrap_err();
        std::fs::remove_file(&large).unwrap();
        assert_eq!(error.to_string(), "it is larger than 10 MB");
    }

    #[test]
    fn links_are_followed_to_what_is_not_there_yet() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!("sai-links-{}", std::process::id()));
        std::fs::create_dir_all(root.join("work/src")).unwrap();
        std::fs::create_dir_all(root.join("other")).unwrap();
        for (link, target) in [("file", "../other/new"), ("folder", "./../other"), ("chain", "folder/file"), ("circle", "circle")] {
            std::os::unix::fs::symlink(target, root.join("work").join(link)).unwrap();
        }
        let followed =
            ["file", "folder/a/b", "chain", "src/../file", "src/../src/main.rs"].map(|path| follow_links(&root.join("work").join(path)));
        let circle = follow_links(&root.join("work/circle"));
        std::fs::remove_dir_all(&root).unwrap();

        let expected = [Some("other/new"), Some("other/a/b"), Some("other/file"), Some("other/new"), None];
        assert_eq!(followed, expected.map(|path| path.map(|path| root.join(path))));
        assert_eq!(circle, None);
    }

    #[test]
    fn a_chain_of_more_links_than_linux_follows_is_not_resolved() {
        let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let work = root.path().join("work");
        fs::create_dir_all(&work).unwrap();
        for number in 1..=40 {
            std::os::unix::fs::symlink(format!("l{}", number + 1), work.join(format!("l{number}"))).unwrap();
        }
        std::os::unix::fs::symlink("../secret", work.join("l41")).unwrap();
        assert_eq!(follow_links(&work.join("l1")), None);
    }
}
