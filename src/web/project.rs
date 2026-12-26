use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use anyhow::Result;
use hyper::StatusCode;
use serde::Serialize;

use crate::files::follow_links;
use crate::find::FileIndex;
use crate::start;
use crate::text::display_path;
use crate::web::api::{Failure, Nothing};
use crate::web::git::Repository;
use crate::web::language::{self, LanguageServer, Languages};

/// The folder that the page shows. All paths of the page are relative to it.
pub struct Project {
    folder: PathBuf,
    pub repository: Repository,
    /// Held by a request that changes files, so that no other one gets between its look at a file and its change.
    pub changes: Mutex<()>,
    pub names: Mutex<FileIndex>,
    pub languages: Languages,
}

/// What the page has to know before it can show anything.
/// A page that was open before and gets another answer loads itself again.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Welcome {
    folder: String,
    /// The folder with `~` for that of the user.
    name: String,
    version: &'static str,
    /// Those that sai knows, also when they are not installed.
    language_servers: Vec<LanguageServer>,
}

impl Project {
    pub fn new(folder: PathBuf) -> Result<Self> {
        let folder = start::find_folder(&folder)?;
        let names = Mutex::new(FileIndex::new(folder.clone()));
        Ok(Self { folder, repository: Repository::default(), changes: Mutex::default(), names, languages: Languages::default() })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Where a path of the page leads, also when nothing is there yet. Links must not lead out of the project.
    pub fn resolve(&self, path: impl AsRef<Path>) -> Result<PathBuf, Failure> {
        let path = path.as_ref();
        let outside = || Failure::new(StatusCode::FORBIDDEN, format!("{} is outside of this project.", path.display()));
        if !path.components().all(|part| matches!(part, Component::Normal(_))) {
            return Err(outside());
        }
        let place = self.folder.join(path);
        let real = follow_links(&place).unwrap_or(place);
        if real.starts_with(&self.folder) { Ok(real) } else { Err(outside()) }
    }

    /// The place of a path itself, also when it is a link, which `resolve` would follow. The project itself has none.
    pub fn place(&self, path: impl AsRef<Path>) -> Result<PathBuf, Failure> {
        let path = path.as_ref();
        match (path.parent(), path.file_name()) {
            (Some(folder), Some(name)) => Ok(self.resolve(folder)?.join(name)),
            _ => Err(Failure::new(StatusCode::BAD_REQUEST, "This is not the name of a file or a folder.")),
        }
    }
}

pub fn welcome(project: &Project, _: Nothing) -> Result<Welcome, Failure> {
    let folder = project.folder.display().to_string();
    Ok(Welcome { folder, name: display_path(&project.folder), version: env!("CARGO_PKG_VERSION"), language_servers: language::list() })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::files::TemporaryFolder;

    #[test]
    fn no_path_leads_out_of_the_project() {
        let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        // The name of the second folder starts with that of the first one.
        for folder in ["work/src", "work-old"] {
            fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        symlink("../work-old", root.path().join("work/old")).unwrap();
        symlink("../work-old/new", root.path().join("work/new")).unwrap();
        symlink("src", root.path().join("work/code")).unwrap();
        let project = Project::new(root.path().join("work")).unwrap();

        let work = |path: &str| root.path().join("work").join(path);
        for (path, real) in [("", ""), ("src/main.rs", "src/main.rs"), ("code/main.rs", "src/main.rs")] {
            assert_eq!(project.resolve(path).unwrap(), work(real).components().collect::<PathBuf>());
        }
        for path in ["..", "../work-old", "src/../../work-old", "/etc/passwd", "old", "old/a", "new"] {
            assert_eq!(project.resolve(path).unwrap_err().status, StatusCode::FORBIDDEN, "{path}");
        }
    }
}
