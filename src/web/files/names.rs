use std::fs;
use std::path::{Path, PathBuf};

use nucleo_matcher::Config;
use serde::{Deserialize, Serialize};

use crate::files::is_folder;
use crate::find::{MAX_ITEMS, rank};
use crate::text::{expand_home, resolve};
use crate::web::api::Failure;
use crate::web::project::Project;

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Name {
    query: String,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Links {
    texts: Vec<String>,
    /// Where a relative one starts, such as at the folder of the program that has written it.
    folder: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Names {
    /// After a path, they start like it, and folders are there too, with a `/` at their end.
    paths: Vec<String>,
    /// Whether the project has more files than those that were looked at.
    has_more: bool,
}

/// The files whose paths fit best to a part of a name. After a path that leads out of the project, those at this place on the disk.
pub fn list(project: &Project, Name { query }: Name) -> Result<Names, Failure> {
    if query == "~" || ["/", "~/", "../"].iter().any(|start| query.starts_with(start)) {
        return Ok(Names { paths: list_disk(project, &query), has_more: false });
    }
    let mut index = project.names.lock().unwrap();
    let files: Vec<&str> = index.files().collect();
    let ranked = rank(&query, Config::DEFAULT.match_paths(), files.iter().copied());
    let paths = ranked.into_iter().map(|(at, _)| files[at].to_string()).collect();
    Ok(Names { paths, has_more: index.is_full() })
}

/// What goes on like a path: first the one that is named in full, then folders, then files that the page can open.
fn list_disk(project: &Project, typed: &str) -> Vec<String> {
    let typed = if typed == "~" { "~/" } else { typed };
    let (folder, start) = typed.split_at(typed.rfind('/').map_or(0, |at| at + 1));
    let found = below(&project.folder().join(expand_home(typed))).into_iter();
    let mut found: Vec<_> =
        found.filter_map(|(place, is_folder)| Some((place.file_name()?.to_str()?.to_string(), place, is_folder))).collect();
    found.sort_by_cached_key(|(name, _, is_folder)| (name != start, !is_folder, name.to_lowercase(), name.clone()));

    let shown = found.into_iter().filter(|(_, place, is_folder)| *is_folder || file_at(project, place).is_some()).take(MAX_ITEMS);
    shown.map(|(name, _, is_folder)| format!("{folder}{name}{}", if is_folder { "/" } else { "" })).collect()
}

/// The files and folders whose paths go on like this one, with whether each one is a folder. Hidden ones are there only after a dot.
pub fn below(path: &Path) -> Vec<(PathBuf, bool)> {
    // A path of the standard library would lose the dot at its end.
    let path = path.to_string_lossy();
    let (folder, start) = path.split_at(path.rfind('/').map_or(0, |at| at + 1));
    let start = start.to_lowercase();
    let fits = |name: &str| name.to_lowercase().starts_with(&start) && (!name.starts_with('.') || start.starts_with('.'));
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries.filter(|entry| entry.file_name().to_str().is_some_and(fits)).map(|entry| (entry.path(), is_folder(&entry))).collect()
}

/// The path for the page of a file that it can open.
fn file_at(project: &Project, place: &Path) -> Option<String> {
    let path = project.path_of(place).filter(|_| place.is_file())?;
    project.reach(&path).ok().map(|_| path)
}

/// The file that each text names, if there is one, as a path of the page.
pub fn follow(project: &Project, Links { texts, folder }: Links) -> Result<Vec<Option<String>>, Failure> {
    Ok(texts.iter().map(|text| file_at(project, &resolve(text, Path::new(&folder)))).collect())
}

/// The path of the page for each file that is about to be opened. It can be gone by now, which the page says then.
pub fn locate(project: &Project, Links { texts, folder }: Links) -> Result<Vec<String>, Failure> {
    let path = |text: String| project.path_of(&resolve(&text, Path::new(&folder))).unwrap_or(text);
    Ok(texts.into_iter().map(path).collect())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::files::TemporaryFolder;

    /// The folder `work` with a project, next to other files.
    fn project() -> (TemporaryFolder, Project) {
        let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        for folder in ["work/src", "work/config.d", "other/src"] {
            fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        for file in ["work/src/a.rs", "work/config", "other/src/a.rs", "other/only.rs", "Notes 1", ".hidden"] {
            fs::write(root.path().join(file), "").unwrap();
        }
        symlink("../other/only.rs", root.path().join("work/link.rs")).unwrap();
        symlink("/dev/zero", root.path().join("nozero")).unwrap();
        let project = Project::new(root.path().join("work")).unwrap();
        (root, project)
    }

    #[test]
    fn a_link_leads_to_a_file_from_the_folder_of_its_program() {
        let (root, project) = project();
        let at = |path: &str| root.path().join(path).to_str().unwrap().to_string();
        let found = |text: &str, folder: &str| follow(&project, Links { texts: vec![text.into()], folder: at(folder) }).unwrap().remove(0);
        for text in ["src/a.rs", "./src/a.rs", &at("work/src/a.rs")] {
            assert_eq!(found(text, "work").as_deref(), Some("src/a.rs"), "{text}");
        }
        for (text, folder) in [("../other/src/a.rs", "work"), ("src/a.rs", "other"), (&at("other/src/a.rs"), "work")] {
            assert_eq!(found(text, folder), Some(at("other/src/a.rs")), "{text}");
        }
        assert_eq!(found("../work/src/a.rs", "other").as_deref(), Some("src/a.rs"));
        for (text, folder) in [("src", "work"), ("", "work"), ("only.rs", "work"), ("link.rs", "work"), ("config", "other"), ("nozero", "")]
        {
            assert_eq!(found(text, folder), None, "{text}");
        }
    }

    #[test]
    fn a_file_is_opened_by_its_one_name_also_when_it_is_gone() {
        let (root, project) = project();
        let at = |path: &str| root.path().join(path).to_str().unwrap().to_string();
        symlink("other", root.path().join("way")).unwrap();
        let texts = ["src/a.rs", &at("work/src/a.rs"), "../way/only.rs", "../way/gone", "link.rs", "~/no-such-folder/a"].map(String::from);
        let found = locate(&project, Links { texts: texts.into(), folder: at("work") }).unwrap();
        let home = crate::text::home().join("no-such-folder/a").to_str().unwrap().to_string();
        assert_eq!(found, ["src/a.rs".into(), "src/a.rs".into(), at("other/only.rs"), at("other/gone"), "link.rs".into(), home]);
    }

    #[test]
    fn a_typed_path_lists_what_is_on_the_disk() {
        let (root, project) = project();
        let found = |query: &str| list(&project, Name { query: query.into() }).unwrap().paths;
        assert_eq!(found("a"), ["src/a.rs"]);
        assert_eq!(found("../"), ["../other/", "../work/", "../Notes 1"]);
        assert_eq!(found("../."), ["../.hidden"]);
        assert_eq!(found("../no"), ["../Notes 1"]);
        // The one that is named in full comes first, and a link that leads out of the project cannot be opened.
        assert_eq!(found("../work/config"), ["../work/config", "../work/config.d/"]);
        assert_eq!(found("../work/l"), [""; 0]);
        let whole = format!("{}/other/o", root.path().display());
        assert_eq!(found(&whole), [format!("{whole}nly.rs")]);
        assert_eq!(found("/gone/"), [""; 0]);
    }
}
