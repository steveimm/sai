use std::collections::BTreeSet;
use std::env::var_os;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result as Checked, bail};
use hyper::StatusCode;
use serde::{Deserialize, Serialize};

use crate::config::State;
use crate::files::read_text;
use crate::text::{home, resolve};
use crate::web::api::Failure;
use crate::web::files::Location;
use crate::web::project::Project;
use crate::web::work;

/// How deep in the project an environment can be.
const MAX_DEPTH: usize = 5;
/// Folders with many others that have none.
const SKIPPED: [&str; 4] = [".git", "node_modules", "target", "__pycache__"];
/// Where conda and its relatives are when nothing names them.
const CONDA_FOLDERS: [&str; 7] = ["miniconda3", "anaconda3", "miniforge3", "mambaforge", "micromamba", ".conda", "/opt/conda"];

/// A folder with a Python and its packages.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Environment {
    pub path: String,
    /// Relative to the project, or the name that conda gives it.
    pub name: String,
    pub version: Option<String>,
    is_conda: bool,
}

/// The part of a project to which a file belongs, and what its Python is.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Part {
    /// Relative to the project, and empty for all of it.
    folder: String,
    environment: Option<Environment>,
    /// Whether the user has chosen it.
    is_chosen: bool,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Environments {
    /// What counts without a choice.
    automatic: Option<Environment>,
    found: Vec<Environment>,
}

#[derive(Deserialize)]
pub struct Folder {
    folder: String,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Choice {
    folder: String,
    /// None goes back to the automatic one.
    environment: Option<String>,
}

/// What the file of an environment says. A cloned repository can have a link to /proc in its place, which has no end and does not count.
fn config_of(folder: &Path) -> Option<String> {
    read_text(&folder.join("pyvenv.cfg")).ok()
}

fn is_environment(folder: &Path) -> bool {
    folder.join("conda-meta").is_dir() || config_of(folder).is_some()
}

/// Refuses a folder in which the server would read such a file itself.
pub fn check(root: &Path) -> Checked<()> {
    let path = root.join(".venv/pyvenv.cfg");
    match read_text(&path) {
        Err(error) if error.kind() != ErrorKind::PermissionDenied && path.exists() => bail!("Cannot read {}: {error}.", path.display()),
        _ => Ok(()),
    }
}

/// The first two numbers of a version.
fn short(version: &str) -> String {
    version.split('.').take(2).collect::<Vec<_>>().join(".")
}

impl Environment {
    /// None when there is no environment in this folder.
    fn at(folder: &Path, project: &Path) -> Option<Self> {
        let is_conda = folder.join("conda-meta").is_dir();
        let version = if is_conda {
            let packages = fs::read_dir(folder.join("conda-meta")).into_iter().flatten().flatten();
            let name = packages.filter_map(|package| package.file_name().into_string().ok());
            name.filter_map(|name| name.strip_prefix("python-")?.split_once('-').map(|(version, _)| version.to_string()))
                .find(|version| is_version(version))
        } else {
            let value = |line: &str| {
                let (name, value) = line.split_once('=')?;
                ["version", "version_info"].contains(&name.trim()).then(|| value.trim().to_string())
            };
            config_of(folder)?.lines().find_map(value)
        };
        let name = match folder.strip_prefix(project) {
            Ok(path) => path,
            // The base has no name of its own.
            _ if folder.join("envs").is_dir() => Path::new("base"),
            _ => Path::new(folder.file_name()?),
        };
        Some(Self { path: folder.to_str()?.into(), name: name.to_str()?.into(), version: version.as_deref().map(short), is_conda })
    }
}

/// A package such as `python-dateutil` starts with the same letters.
fn is_version(text: &str) -> bool {
    text.starts_with(|first: char| first.is_ascii_digit())
}

/// The nearest folder above a file that has an environment of its own.
fn part_of(file: &Path, project: &Path) -> PathBuf {
    let above = file.ancestors().skip(1).take_while(|folder| folder.starts_with(project));
    above.into_iter().find(|folder| config_of(&folder.join(".venv")).is_some()).unwrap_or(project).into()
}

/// The environment of a part without a choice: its own one, or else the one of the terminal.
fn automatic(part: &Path, project: &Path) -> Option<Environment> {
    let named = ["VIRTUAL_ENV", "CONDA_PREFIX"].into_iter().filter_map(var_os).map(PathBuf::from);
    [part.join(".venv")].into_iter().chain(named).find_map(|folder| Environment::at(&folder, project))
}

fn chosen(part: &Path, project: &Path) -> Option<Environment> {
    let state = State::load().ok()?;
    Environment::at(state.environments.get(part)?, project)
}

/// The environment that counts for a part of the project.
pub fn current(part: &Path, project: &Path) -> Option<Environment> {
    chosen(part, project).or_else(|| automatic(part, project))
}

/// All environments in a folder. What git ignores counts too, because they nearly always are.
fn inside(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    // A link could lead back.
    let folders = entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
    for entry in folders.filter(|entry| !SKIPPED.iter().any(|name| entry.file_name() == *name)) {
        let path = entry.path();
        if is_environment(&path) {
            found.push(path);
        } else if depth > 1 {
            inside(&path, depth - 1, found);
        }
    }
}

/// Those of conda. Its own list has only a part of them.
fn conda() -> BTreeSet<PathBuf> {
    let list = fs::read_to_string(home().join(".conda/environments.txt")).unwrap_or_default();
    let listed = list.lines().map(|line| PathBuf::from(line.trim()));
    let program = var_os("CONDA_EXE").and_then(|program| Some(Path::new(&program).parent()?.parent()?.to_path_buf()));
    let usual = CONDA_FOLDERS.iter().map(|folder| home().join(folder));
    let known: BTreeSet<_> = listed.chain(program).chain(var_os("CONDA_PREFIX").map(PathBuf::from)).chain(usual).collect();

    let base_of = |folder: &PathBuf| folder.parent().filter(|above| above.ends_with("envs"))?.parent().map(PathBuf::from);
    let bases: BTreeSet<_> = known.iter().map(|folder| base_of(folder).unwrap_or_else(|| folder.clone())).collect();
    let named = bases.iter().flat_map(|base| fs::read_dir(base.join("envs")).into_iter().flatten().flatten()).map(|entry| entry.path());
    let all: BTreeSet<_> = named.chain(known).chain(bases.iter().cloned()).collect();
    all.into_iter().filter(|folder| folder.join("conda-meta").is_dir()).collect()
}

/// The part of the project to which a file belongs.
pub fn part(project: &Project, Location { path }: Location) -> Result<Part, Failure> {
    let (file, project) = (project.resolve(&path)?, project.folder());
    let folder = part_of(&file, project);
    let chosen = chosen(&folder, project);
    let is_chosen = chosen.is_some();
    let environment = chosen.or_else(|| automatic(&folder, project));
    let folder = folder.strip_prefix(project).ok().and_then(Path::to_str).unwrap_or_default().into();
    Ok(Part { folder, environment, is_chosen })
}

pub fn list(project: &Project, Folder { folder }: Folder) -> Result<Environments, Failure> {
    let (part, project) = (project.resolve(&folder)?, project.folder());
    let mut folders = Vec::new();
    inside(project, MAX_DEPTH, &mut folders);
    folders.sort();
    let others: Vec<_> = conda().into_iter().filter(|folder| !folders.contains(folder)).collect();
    folders.extend(others);
    let found = folders.iter().filter_map(|folder| Environment::at(folder, project)).collect();
    Ok(Environments { automatic: automatic(&part, project), found })
}

/// Stores the environment for a part of the project. Its servers end, and start again with it.
pub async fn choose(project: Arc<Project>, Choice { folder, environment }: Choice) -> Result<(), Failure> {
    let (owner, own) = (project.clone(), folder.clone());
    let store = move || {
        // Without a slash at the end.
        let part: PathBuf = owner.resolve(&own)?.components().collect();
        let environment = environment.map(|path| resolve(&path, owner.folder()));
        if let Some(path) = environment.as_ref().filter(|path| !is_environment(path)) {
            let error = format!("There is no Python environment in {}.", path.display());
            return Err(Failure::new(StatusCode::NOT_FOUND, error));
        }
        let stored = State::update(|state| match environment {
            Some(environment) => drop(state.environments.insert(part, environment)),
            None => drop(state.environments.remove(&part)),
        });
        stored.map_err(|error| Failure::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{error:#}")))
    };
    work::on_disk(store).await?;
    project.languages.renew_part(&folder).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::TemporaryFolder;

    #[test]
    fn each_part_of_a_project_has_the_environment_next_to_it() {
        let folder = TemporaryFolder::new(&std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let add = |path: &str, text: &str| {
            let path = folder.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        add(".venv/pyvenv.cfg", "home = /usr/bin\nversion_info = 3.13.7\n");
        add("apps/one/.venv/pyvenv.cfg", "version = 3.12.1\n");
        add("apps/one/src/main.py", "");
        add("apps/two/main.py", "");
        add("tools/conda/conda-meta/python-dateutil-2.9.0-py311.json", "");
        add("tools/conda/conda-meta/python-3.11.5-h955ad1f_0.json", "");
        add("node_modules/a/.venv/pyvenv.cfg", "");
        let project = Project::new(folder.path().into()).unwrap();

        let at = |path: &str| {
            let part = part(&project, Location { path: path.into() }).unwrap();
            let environment = part.environment.unwrap();
            (part.folder, environment.name, environment.version.unwrap(), part.is_chosen)
        };
        assert_eq!(at("apps/one/src/main.py"), ("apps/one".into(), "apps/one/.venv".into(), "3.12".into(), false));
        assert_eq!(at("apps/two/main.py"), (String::new(), ".venv".into(), "3.13".into(), false));

        // Files of /proc are regular and have no end either.
        for part in ["apps/three", "tools"] {
            add(&format!("{part}/.venv/pyvenv.cfg"), "version = 3.14\n");
            assert!(check(&folder.path().join(part)).is_ok());
            fs::File::options().write(true).open(folder.path().join(part).join(".venv/pyvenv.cfg")).unwrap().set_len(1 << 30).unwrap();
            assert!(check(&folder.path().join(part)).is_err());
        }
        assert_eq!(at("apps/three/main.py").0, "");

        let mut found = Vec::new();
        inside(folder.path(), MAX_DEPTH, &mut found);
        let mut names: Vec<_> = found.iter().filter_map(|path| Environment::at(path, folder.path())).collect();
        names.sort_by(|one, other| one.name.cmp(&other.name));
        let names: Vec<_> = names.into_iter().map(|one| (one.name, one.version.unwrap(), one.is_conda)).collect();
        let wanted = [(".venv", "3.13", false), ("apps/one/.venv", "3.12", false), ("tools/conda", "3.11", true)];
        assert_eq!(names, wanted.map(|(name, version, is_conda)| (name.into(), version.into(), is_conda)));
    }
}
