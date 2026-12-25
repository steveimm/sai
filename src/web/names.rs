use nucleo_matcher::Config;
use serde::{Deserialize, Serialize};

use crate::find::rank;
use crate::text::resolve;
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
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Names {
    paths: Vec<String>,
    /// Whether the project has more files than those that were looked at.
    has_more: bool,
}

/// The files whose paths fit best to a part of a name.
pub fn list(project: &Project, Name { query }: Name) -> Result<Names, Failure> {
    let mut index = project.names.lock().expect("a panic ends sai");
    let files: Vec<&str> = index.files().collect();
    let ranked = rank(&query, Config::DEFAULT.match_paths(), files.iter().copied());
    let paths = ranked.into_iter().map(|(at, _)| files[at].to_string()).collect();
    Ok(Names { paths, has_more: index.is_full() })
}

/// The file in this project that each text names, if there is one.
pub fn follow(project: &Project, Links { texts }: Links) -> Result<Vec<Option<String>>, Failure> {
    let file = |text: &String| {
        let path = resolve(text, project.folder());
        let path = path.strip_prefix(project.folder()).ok()?;
        project.resolve(path).ok()?.is_file().then(|| path.to_str().map(String::from))?
    };
    Ok(texts.iter().map(file).collect())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::files::TemporaryFolder;

    #[test]
    fn a_link_leads_only_to_a_file_of_the_project() {
        let root = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let folder = root.path().join("work");
        fs::create_dir_all(folder.join("src")).unwrap();
        fs::write(folder.join("src/a.rs"), "").unwrap();
        fs::write(root.path().join("secret"), "").unwrap();
        let project = Project::new(folder.clone()).unwrap();
        let found = |text: &Path| follow(&project, Links { texts: vec![text.to_str().unwrap().into()] }).unwrap().remove(0);
        for text in ["src/a.rs", "./src/a.rs"].map(Path::new).into_iter().chain([&*folder.join("src/a.rs")]) {
            assert_eq!(found(text).as_deref(), Some("src/a.rs"), "{}", text.display());
        }
        for text in ["src", "", "gone", "../secret"].map(Path::new).into_iter().chain([&*root.path().join("secret")]) {
            assert_eq!(found(text), None, "{}", text.display());
        }
        assert_eq!(list(&project, Name { query: "a".into() }).unwrap().paths, ["src/a.rs"]);
    }
}
