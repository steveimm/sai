//! Moves files to the trash of the system, so that the user can bring back what a discard takes away.

use std::path::{Path, PathBuf};

pub use system::send;

/// The specification of freedesktop.org, which all desktops on Linux follow. It needs none of them to run.
/// The tests use it on macOS too, or they would fill the trash of the user.
#[cfg(any(test, not(target_os = "macos")))]
mod system {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::fs::{self, File};
    use std::io::{self, ErrorKind, Write};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    use chrono::Local;

    use super::*;
    use crate::files::create_private_dir;
    use crate::text::{home, new_id};

    /// The most bytes that a name can have together with the ending of its information. Most drives allow 255.
    const MAX_NAME: usize = 245;

    struct Trash {
        folder: PathBuf,
        /// The top of the drive when the trash is there. Then its paths start here, because the drive can be elsewhere later.
        top: Option<PathBuf>,
    }

    /// Moves files, but no folders. Returns those that stay, and why.
    /// It never copies one to another drive, because that can take long and stop halfway.
    pub fn send(project: &Path, files: Vec<PathBuf>) -> Vec<(PathBuf, String)> {
        let mut places = HashMap::new();
        let mut left = Vec::new();
        for file in files {
            let parent = file.parent().unwrap_or(&file);
            let result = drive(parent).map_err(|error| error.to_string()).and_then(|drive| {
                let trash = places.entry(drive).or_insert_with(|| find(&own(project), project, parent));
                let trash = trash.as_ref().map_err(String::clone)?;
                put(trash, &file).map_err(|error| error.to_string())
            });
            if let Err(reason) = result {
                left.push((file, reason));
            }
        }
        left
    }

    /// The trash of the user. In tests, it is beside the project.
    fn own(project: &Path) -> PathBuf {
        if cfg!(test) {
            return project.with_file_name("trash");
        }
        let given = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
        given.unwrap_or_else(|| home().join(".local/share")).join("Trash")
    }

    fn drive(path: &Path) -> io::Result<u64> {
        path.metadata().map(|metadata| metadata.dev())
    }

    /// The trash for the files in a folder: that of the user, or one at the top of another drive.
    fn find(own: &Path, project: &Path, folder: &Path) -> Result<Trash, String> {
        let failed = |path: &Path, error: io::Error| format!("Cannot use {}: {error}", path.display());
        let own_drive = make(own).and_then(|()| drive(own)).map_err(|error| failed(own, error))?;
        let drive_of = |path: &Path| drive(path).ok();
        let trash = if drive_of(folder) == Some(own_drive) {
            Trash { folder: own.into(), top: None }
        } else {
            let top = folder.ancestors().take_while(|above| drive_of(above) == drive_of(folder)).last().unwrap_or(folder);
            Trash { folder: at_top(top).map_err(|error| failed(top, error))?, top: Some(top.into()) }
        };
        // It can be in a repository, whose changes would show the files again, as new ones in the trash.
        if trash.top.is_some() || trash.folder.canonicalize().is_ok_and(|trash| trash.starts_with(project)) {
            let _ = File::create_new(trash.folder.join(".gitignore")).and_then(|mut file| file.write_all(b"*\n"));
        }
        Ok(trash)
    }

    /// The trash of this user at the top of a drive. The administrator can have made a folder for all users.
    fn at_top(top: &Path) -> io::Result<PathBuf> {
        let user = unsafe { libc::getuid() };
        let shared = top.join(".Trash");
        let is_shared = shared.symlink_metadata().is_ok_and(|metadata| metadata.is_dir() && metadata.mode() & 0o1000 != 0);
        let make = |folder: PathBuf| {
            make(&folder)?;
            // Another user can have been faster, and could read the files then.
            let metadata = folder.symlink_metadata()?;
            let is_own = metadata.is_dir() && metadata.uid() == user;
            if is_own { Ok(folder) } else { Err(io::Error::new(ErrorKind::PermissionDenied, "its trash belongs to another user")) }
        };
        let in_shared = is_shared.then(|| make(shared.join(user.to_string())).ok()).flatten();
        in_shared.map_or_else(|| make(top.join(format!(".Trash-{user}"))), Ok)
    }

    fn make(trash: &Path) -> io::Result<()> {
        create_private_dir(&trash.join("info"))?;
        create_private_dir(&trash.join("files"))
    }

    fn put(trash: &Trash, file: &Path) -> io::Result<()> {
        // One that is gone in the meantime needs no information.
        file.symlink_metadata()?;
        let name = file.file_name().unwrap_or_default();
        let mut wanted = Some(name.to_os_string()).filter(|name| name.len() <= MAX_NAME);
        let (info, place) = loop {
            // Counting would take ever longer for many files with the same name.
            let name = wanted.take().unwrap_or_else(|| {
                let mut other = OsString::from(new_id() + "-");
                other.push(if name.len() + other.len() < MAX_NAME { name } else { "".as_ref() });
                other
            });
            let mut info = name.clone();
            info.push(".trashinfo");
            let (info, place) = (trash.folder.join("info").join(info), trash.folder.join("files").join(name));
            match File::create_new(&info) {
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
                // A file without information is left from another program, and moving would replace it.
                Ok(_) if place.symlink_metadata().is_ok() => fs::remove_file(info)?,
                Ok(file) => break ((info, file), place),
            }
        };
        let (path, mut writer) = info;
        let origin = trash.top.as_ref().and_then(|top| file.strip_prefix(top).ok()).unwrap_or(file);
        let date = Local::now().format("%Y-%m-%dT%H:%M:%S");
        let text = format!("[Trash Info]\nPath={}\nDeletionDate={date}\n", escape(origin));
        let moved = writer.write_all(text.as_bytes()).and_then(|()| fs::rename(file, place));
        if moved.is_err() {
            let _ = fs::remove_file(path);
        }
        moved
    }

    /// As in an address.
    fn escape(path: &Path) -> String {
        let byte = |byte: &u8| match byte {
            b'/' | b'-' | b'_' | b'.' | b'~' => char::from(*byte).to_string(),
            byte if byte.is_ascii_alphanumeric() => char::from(*byte).to_string(),
            byte => format!("%{byte:02X}"),
        };
        path.as_os_str().as_bytes().iter().map(byte).collect()
    }

    #[cfg(test)]
    mod tests {
        use std::os::unix::fs::{PermissionsExt, symlink};

        use super::*;
        use crate::files::TemporaryFolder;

        fn names(folder: PathBuf) -> Vec<String> {
            let mut names: Vec<_> =
                fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        }

        #[test]
        fn every_file_can_be_brought_back() {
            let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
            let project = root.path().join("work");
            let long = "ü".repeat(127);
            let paths = ["a/x", "b/x", "c/x", "ü %\n\"", "-rf", "link", &long].map(|path| project.join(path));
            for path in &paths {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, path.as_os_str().as_bytes()).unwrap();
            }
            fs::remove_file(&paths[5]).unwrap();
            symlink("a", &paths[5]).unwrap();
            fs::create_dir_all(root.path().join("trash/files")).unwrap();
            fs::write(root.path().join("trash/files/-rf"), "of another program").unwrap();

            assert_eq!(send(&project, paths.to_vec()), []);
            let trash = root.path().join("trash");
            assert_eq!(names(trash.join("info")).len(), paths.len());
            for info in names(trash.join("info")) {
                let text = fs::read_to_string(trash.join("info").join(&info)).unwrap();
                let place = trash.join("files").join(info.strip_suffix(".trashinfo").unwrap());
                let path =
                    paths.iter().find(|path| text.starts_with(&format!("[Trash Info]\nPath={}\nDeletionDate=2", escape(path)))).unwrap();
                assert!(path.symlink_metadata().is_err());
                if path == &paths[5] {
                    assert_eq!(fs::read_link(place).unwrap(), Path::new("a"));
                } else {
                    assert_eq!(fs::read(place).unwrap(), path.as_os_str().as_bytes());
                }
            }
            assert_eq!(escape(Path::new("/a b/ü%")), "/a%20b/%C3%BC%25");
            assert_eq!(fs::read_to_string(trash.join("files/-rf")).unwrap(), "of another program");
        }

        #[test]
        fn a_file_that_cannot_be_moved_stays() {
            let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
            let project = root.path().join("work");
            fs::create_dir(&project).unwrap();
            fs::write(project.join("a"), "mine").unwrap();
            fs::write(root.path().join("trash"), "").unwrap();
            let left = send(&project, vec![project.join("a"), project.join("gone")]);
            assert_eq!(left.iter().map(|(path, _)| path.file_name().unwrap()).collect::<Vec<_>>(), ["a", "gone"]);
            assert_eq!(fs::read_to_string(project.join("a")).unwrap(), "mine");
        }

        #[test]
        fn another_drive_has_a_trash_at_its_top() {
            let top = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
            let user = unsafe { libc::getuid() };
            let own = top.path().join(format!(".Trash-{user}"));
            // That of all users counts only when nobody can delete the files of others in it.
            fs::create_dir(top.path().join(".Trash")).unwrap();
            assert_eq!(at_top(top.path()).unwrap(), own);
            fs::set_permissions(top.path().join(".Trash"), fs::Permissions::from_mode(0o1777)).unwrap();
            assert_eq!(at_top(top.path()).unwrap(), top.path().join(".Trash").join(user.to_string()));

            fs::write(top.path().join("a"), "").unwrap();
            let trash = Trash { folder: own.clone(), top: Some(top.path().into()) };
            put(&trash, &top.path().join("a")).unwrap();
            assert!(fs::read_to_string(own.join("info/a.trashinfo")).unwrap().contains("\nPath=a\n"));

            // A link could lead anywhere.
            fs::remove_dir_all(top.path().join(".Trash")).unwrap();
            fs::rename(&own, top.path().join("elsewhere")).unwrap();
            symlink("elsewhere", &own).unwrap();
            assert!(at_top(top.path()).is_err());
        }
    }
}

/// The program of macOS, which has it since version 15.
#[cfg(all(not(test), target_os = "macos"))]
mod system {
    use std::process::{Command, Stdio};

    use super::*;

    /// All paths together have to fit into the arguments of a program.
    const MAX_FILES: usize = 500;

    /// Moves files. Returns those that stay, and why.
    pub fn send(_project: &Path, files: Vec<PathBuf>) -> Vec<(PathBuf, String)> {
        let mut left = Vec::new();
        for files in files.chunks(MAX_FILES) {
            let reason = match Command::new("/usr/bin/trash").args(files).stdin(Stdio::null()).output() {
                Ok(output) => String::from_utf8_lossy(&output.stderr).trim().to_string(),
                Err(error) => format!("Cannot start /usr/bin/trash, which needs macOS 15 or later: {error}"),
            };
            let there = files.iter().filter(|file| file.symlink_metadata().is_ok());
            left.extend(there.map(|file| (file.clone(), reason.clone())));
        }
        left
    }
}
