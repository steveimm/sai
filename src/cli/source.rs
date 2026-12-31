use std::ffi::OsStr;
use std::fmt;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;

use anyhow::{Context, Result, bail};
use ignore::WalkBuilder;
use regex::Regex;
use reqwest::Url;
use tokio::process::Command;

use crate::agent::prompt::{SKILL_FILE, read_skill};
use crate::files::TemporaryFolder;
use crate::process::exec::{ELSEWHERE, Group, NO_QUESTIONS};
use crate::text::{composed, display_path, resolve, tail_str, without_period};

/// How much of the output of git an error has.
const MAX_ERROR: usize = 1000;

/// Where skills come from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Folder(PathBuf),
    /// An address for git.
    Git(String),
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Folder(path) => write!(f, "{}", path.display()),
            Self::Git(address) => f.write_str(address),
        }
    }
}

impl Source {
    pub fn parse(text: &str, cwd: &Path) -> Result<Self> {
        static SSH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^\s:/@]+@[^\s:/@]+:\S+$").unwrap());
        static GITHUB: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]+/[A-Za-z0-9._-]+$").unwrap());

        if text.starts_with(['/', '.', '~']) {
            return Ok(Self::Folder(resolve(text, cwd)));
        }
        if text.contains("://") {
            // The address is stored next to the skill, and `sai skill list` shows it.
            let has_secret = |url: Url| {
                url.password().is_some()
                    || (url.scheme().starts_with("http") && !url.username().is_empty())
                    || url.query().is_some()
                    || url.fragment().is_some()
            };
            if Url::parse(text).is_ok_and(has_secret) {
                bail!("The address has a user name or a key, which sai would store. Leave it out and set up git to sign in.");
            }
            return Ok(Self::Git(text.into()));
        }
        if SSH.is_match(text) {
            return Ok(Self::Git(text.into()));
        }
        if GITHUB.is_match(text) {
            return Ok(Self::Git(format!("https://github.com/{text}")));
        }
        bail!(
            "sai cannot get skills from \"{text}\". Give a folder such as ./skills or ~/skills, \
             an address for git such as https://example.com/skills.git, or owner/repo on GitHub."
        )
    }

    /// Finds the skills. What git gets is deleted with the result.
    pub async fn fetch(&self) -> Result<Fetched> {
        let (root, folder) = match self {
            Self::Folder(path) => {
                if !path.is_dir() {
                    bail!("There is no folder {}", display_path(path));
                }
                (path.canonicalize().with_context(|| format!("Cannot open {}", display_path(path)))?, None)
            }
            Self::Git(address) => {
                let folder = TemporaryFolder::new(&std::env::temp_dir()).context("Cannot create a temporary folder")?;
                // A skill without a name is called like its folder.
                let name = address.trim_end_matches('/').rsplit(['/', ':']).next().unwrap_or_default().trim_end_matches(".git");
                let root = folder.path().join(folder_name(name).unwrap_or(OsStr::new("repository")));
                clone(address, &root).await?;
                (root, Some(folder))
            }
        };
        let source = self.to_string();
        // A large folder takes a while, and the user can stop sai in the meantime.
        let (skills, unusable) = tokio::task::spawn_blocking(move || find(&root)).await?;
        if skills.is_empty() {
            bail!("There is no skill in {source} that sai can load.{}", reasons(&unusable));
        }
        Ok(Fetched { source, skills, unusable, _folder: folder })
    }
}

/// A skill in a source.
pub struct Found {
    pub name: String,
    pub folder: PathBuf,
    /// The folder as seen from the source.
    pub place: String,
}

/// The skills of a source, sorted by place.
pub struct Fetched {
    pub source: String,
    skills: Vec<Found>,
    /// The other places with the reason.
    unusable: Vec<(String, String)>,
    _folder: Option<TemporaryFolder>,
}

impl Fetched {
    /// The skill with a name. When several have it, the one at `place` comes first.
    pub fn find(&self, name: &str, place: &str) -> Result<&Found> {
        let named = || self.skills.iter().filter(|skill| skill.name == name);
        named().find(|skill| skill.place == place).or_else(|| named().next()).with_context(|| {
            let mut names: Vec<&str> = self.skills.iter().map(|skill| skill.name.as_str()).collect();
            names.sort();
            names.dedup();
            format!("There is no skill {name} in {}. It has: {}{}", self.source, names.join(", "), reasons(&self.unusable))
        })
    }

    /// The skills that the user wants. Without names, that is the only one or all of them.
    pub fn choose(&self, names: &[String], all: bool) -> Result<Vec<&Found>> {
        if !names.is_empty() {
            return names.iter().map(|name| self.find(&composed(name), "")).collect();
        }

        // One inside the folder of another one comes with it.
        let is_inner =
            |skill: &Found| self.skills.iter().any(|other| skill.folder != other.folder && skill.folder.starts_with(&other.folder));
        let mut chosen: Vec<&Found> = Vec::new();
        for skill in self.skills.iter().filter(|skill| !is_inner(skill)) {
            if !chosen.iter().any(|other| other.name == skill.name) {
                chosen.push(skill);
            }
        }
        if chosen.len() > 1 && !all {
            let names: Vec<&str> = chosen.iter().map(|skill| skill.name.as_str()).collect();
            bail!("{} has several skills. Name those that you want, or use --all: {}", self.source, names.join(", "));
        }
        Ok(chosen)
    }
}

fn reasons(unusable: &[(String, String)]) -> String {
    unusable.iter().map(|(place, reason)| format!("\n{place}: {}", without_period(reason))).collect()
}

/// The name of a folder when the text is nothing else, so that it cannot lead to another place.
pub fn folder_name(text: &str) -> Option<&OsStr> {
    let mut parts = Path::new(text).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(name)), None) => Some(name),
        _ => None,
    }
}

/// All skills below a folder that sai could load, and those that it could not with the reason.
fn find(root: &Path) -> (Vec<Found>, Vec<(String, String)>) {
    let (mut skills, mut unusable) = (Vec::new(), Vec::new());
    let files = WalkBuilder::new(root).standard_filters(false).filter_entry(|entry| entry.file_name() != ".git").build();
    let mut files: Vec<_> = files.flatten().filter(|entry| entry.file_name() == SKILL_FILE).collect();
    files.sort_by(|a, b| a.path().cmp(b.path()));
    for file in files {
        let folder = file.path().parent().unwrap_or(root);
        let place = match folder.strip_prefix(root) {
            Ok(place) if !place.as_os_str().is_empty() => place.to_string_lossy().into_owned(),
            _ => ".".into(),
        };
        if file.file_type().is_none_or(|kind| !kind.is_file()) {
            unusable.push((place, format!("Its {SKILL_FILE} is a link or no file.")));
            continue;
        }
        match read_skill(file.path()) {
            Ok(skill) if folder_name(&skill.name).is_none() => {
                unusable.push((place, format!("Its name \"{}\" cannot be the name of a folder.", skill.name)));
            }
            Ok(skill) => skills.push(Found { name: skill.name, folder: folder.into(), place }),
            Err(error) => unusable.push((place, error.to_string())),
        }
    }
    (skills, unusable)
}

/// Gets the latest files of a repository. In a session of its own, git and ssh have no terminal to ask in.
async fn clone(address: &str, folder: &Path) -> Result<()> {
    let mut git = Command::new("git");
    git.args(["clone", "--quiet", "--depth", "1", "--"]).arg(address).arg(folder);
    git.envs(NO_QUESTIONS).env("LC_ALL", "C");
    for name in ELSEWHERE {
        git.env_remove(name);
    }
    git.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());

    let (child, mut group) = Group::spawn(&mut git).map_err(|error| match error.kind() {
        ErrorKind::NotFound => anyhow::anyhow!("git is not installed or not in PATH, and sai needs it to get skills from {address}"),
        _ => anyhow::Error::from(error).context("Cannot run git"),
    })?;
    let output = child.wait_with_output().await.context("Cannot run git")?;
    group.end();
    if output.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    // GitHub does not tell a repository that does not exist from a private one.
    let hint = if error.contains("could not read Username") { "\nThe repository does not exist, or git has to sign in first." } else { "" };
    bail!("Cannot get {address}\n{}{hint}", tail_str(error.trim(), MAX_ERROR))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_is_a_folder_an_address_or_a_repository_on_github() {
        let cwd = Path::new("/work");
        let folder = |path: &str| Some(Source::Folder(path.into()));
        let git = |address: &str| Some(Source::Git(address.into()));
        for (text, source) in [
            ("./skills", folder("/work/skills")),
            ("..", folder("/work/..")),
            ("/a/b", folder("/a/b")),
            ("owner/repo.js", git("https://github.com/owner/repo.js")),
            ("https://gitlab.com/a/b/c.git", git("https://gitlab.com/a/b/c.git")),
            ("ssh://git@host:22/repo", git("ssh://git@host:22/repo")),
            ("git@github.com:owner/repo.git", git("git@github.com:owner/repo.git")),
            ("skills", None),
            ("owner/repo/skills", None),
            ("", None),
            ("https://token@github.com/owner/repo", None),
            ("https://user:key@example.com/repo", None),
            ("https://github.com/owner/repo.git?token=secret", None),
            ("https://github.com/owner/repo.git#secret", None),
        ] {
            assert_eq!(Source::parse(text, cwd).ok(), source, "{text}");
        }
    }
}
