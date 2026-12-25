use std::ffi::OsStr;
use std::fs::{self, FileType};
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};

use crate::cli::source::Found;
use crate::files::{TemporaryFolder, read_text};
use crate::text::{self, NO_HASH, display_path};

/// Next to the `SKILL.md` of an installed skill. The model has no reason to read it.
const RECORD: &str = ".sai-source.json";
/// What other programs add to a folder. It is no part of a skill, so it is neither copied nor counts as a change.
const FOREIGN: [&str; 2] = ["__pycache__", ".DS_Store"];

/// What an update needs to know about an installed skill.
#[derive(Debug, Serialize, Deserialize)]
pub struct Record {
    pub source: String,
    /// The folder of the skill in its source.
    pub place: String,
    /// Of the files as they were installed.
    hash: String,
}

impl Record {
    /// None for a skill that was not installed by sai.
    pub fn read(folder: &Path) -> Result<Option<Self>> {
        let path = folder.join(RECORD);
        match read_text(&path) {
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
            Err(error) => Err(error).with_context(|| format!("Cannot read {}", display_path(&path))),
            Ok(text) => serde_json::from_str(&text).map(Some).with_context(|| format!("{} is damaged", display_path(&path))),
        }
    }

    /// Whether the files in the folder are still those that were installed.
    pub async fn is_unchanged(&self, folder: &Path) -> Result<bool> {
        Ok(hash(folder).await? == self.hash)
    }
}

/// A complete copy of a skill that is not in use yet. It is deleted when it is dropped.
pub struct Copy {
    /// On the same disk as the skills, so that a folder can move there at once, and outside of them, so that sai does not load it.
    staging: TemporaryFolder,
    hash: String,
    /// The links, which can lead to any file of the user, and what is no file.
    pub left_out: Vec<String>,
}

impl Copy {
    /// `skills` is the folder where all skills are.
    pub async fn new(skill: &Found, source: &str, skills: &Path) -> Result<Self> {
        let real = skills.canonicalize().with_context(|| format!("Cannot open {}", display_path(skills)))?;
        if real.starts_with(&skill.folder) {
            bail!("It contains the folder {}, where it would go.", display_path(skills));
        }

        let staging = TemporaryFolder::new(real.parent().unwrap_or(&real)).context("Cannot create a temporary folder")?;
        let mut copy = Self { hash: String::new(), left_out: Vec::new(), staging };
        let folder = copy.new_folder();
        // The repository of the source is no part of it, but one in an installed skill is from the user, so it counts as a change.
        for (path, kind) in files(&skill.folder)?.into_iter().filter(|(path, _)| !path.iter().any(|part| part == ".git")) {
            tokio::task::yield_now().await;
            if !kind.is_file() {
                copy.left_out.push(path.display().to_string());
                continue;
            }
            copy_file(&skill.folder.join(&path), &folder.join(&path)).with_context(|| format!("Cannot copy {}", path.display()))?;
        }

        copy.hash = hash(&folder).await?;
        let record = Record { source: source.into(), place: skill.place.clone(), hash: copy.hash.clone() };
        fs::write(folder.join(RECORD), serde_json::to_string_pretty(&record)? + "\n").context("Cannot write the source of the skill")?;
        Ok(copy)
    }

    fn new_folder(&self) -> PathBuf {
        self.staging.path().join("new")
    }

    pub fn is_same(&self, record: &Record) -> bool {
        self.hash == record.hash
    }

    /// Moves it to its place, where nothing is yet.
    pub fn install(&self, folder: &Path) -> Result<()> {
        fs::rename(self.new_folder(), folder).with_context(|| format!("Cannot write {}", display_path(folder)))
    }

    /// Takes the place of an older version. When that fails, the older one stays. Without a pause, so that no signal stops it halfway.
    pub fn replace(self, folder: &Path) -> Result<()> {
        let old = self.staging.path().join("old");
        fs::rename(folder, &old).with_context(|| format!("Cannot replace {}", display_path(folder)))?;
        self.install(folder).map_err(|error| match fs::rename(&old, folder) {
            Ok(()) => error,
            Err(_) => {
                std::mem::forget(self.staging);
                error.context(format!("The old version is in {} now", display_path(&old)))
            }
        })
    }
}

/// Copies the content and the permission to run. Everything else is as for a new file of the user.
fn copy_file(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to.parent().unwrap_or(to))?;
    fs::write(to, fs::read(from)?)?;
    if fs::metadata(from)?.permissions().mode() & 0o111 != 0 {
        let mode = fs::metadata(to)?.permissions().mode();
        fs::set_permissions(to, PermissionsExt::from_mode(mode | (mode & 0o444) >> 2))?;
    }
    Ok(())
}

/// Everything in the folder of a skill except folders, sorted by path.
fn files(folder: &Path) -> Result<Vec<(PathBuf, FileType)>> {
    let is_foreign = |name: &OsStr| FOREIGN.iter().any(|foreign| name == *foreign);
    let entries = WalkBuilder::new(folder).standard_filters(false).filter_entry(move |entry| !is_foreign(entry.file_name())).build();
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("Cannot read {}", display_path(folder)))?;
        let path = entry.path().strip_prefix(folder).unwrap_or(entry.path());
        if let Some(kind) = entry.file_type().filter(|kind| !kind.is_dir())
            && path != Path::new(RECORD)
        {
            files.push((path.into(), kind));
        }
    }
    files.sort_by(|(a, _): &(PathBuf, _), (b, _)| a.cmp(b));
    Ok(files)
}

/// Pauses between files, so that a signal can stop it.
async fn hash(folder: &Path) -> Result<String> {
    let mut hash = NO_HASH;
    for (path, kind) in files(folder)? {
        tokio::task::yield_now().await;
        let full = folder.join(&path);
        let read = || -> std::io::Result<(&str, Vec<u8>)> {
            Ok(match () {
                _ if kind.is_symlink() => ("link", fs::read_link(&full)?.as_os_str().as_bytes().into()),
                _ if !kind.is_file() => ("other", Vec::new()),
                _ if fs::metadata(&full)?.permissions().mode() & 0o100 != 0 => ("program", fs::read(&full)?),
                _ => ("file", fs::read(&full)?),
            })
        };
        let (kind, content) = read().with_context(|| format!("Cannot read {}", display_path(&full)))?;
        // The lengths keep the end of one part from counting as the start of the next one.
        for part in [path.as_os_str().as_bytes(), kind.as_bytes(), &content] {
            hash = text::hash(text::hash(hash, &(part.len() as u64).to_le_bytes()), part);
        }
    }
    Ok(format!("{hash:x}"))
}
