use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Seek};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::future::join_all;
use hyper::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::config::sai_dir;
use crate::files::{create_private_dir, follow_links, lock};
use crate::process::exec::{self, Outcome};
use crate::text::{clip, display_path, new_id};
use crate::web::api::Failure;
use crate::web::journal;
use crate::web::language::{KINDS, Kind, kind_of};
use crate::web::project::Project;
use crate::web::projects::Projects;
use crate::web::work;

/// The link to the installed version. Each version has a folder of its own, because one that runs still needs its files.
const CURRENT: &str = "current";
/// How long a program can take to say its version. A large one comes slowly from the disk when it starts for the first time.
const VERSION_TIME: Duration = Duration::from_secs(10);
/// How long the version of a program in `PATH` counts. Only its answer says when it has changed, such as for the proxy of rustup.
const VERSION_AGE: Duration = Duration::from_secs(60);
/// The time between two questions for new versions, and the same after one that has failed.
const CHECK_PAUSE: Duration = Duration::from_secs(3600);
const RETRY_PAUSE: Duration = Duration::from_secs(600);

/// A program that can be started. As long as this exists, its files stay.
pub struct Program {
    pub path: PathBuf,
    _version: Option<Version>,
}

/// An installed version, or one that is being installed. It is deleted when another one has taken its place and nobody uses it any more,
/// which can be another sai.
struct Version {
    folder: PathBuf,
    /// The system releases it when sai ends in any way.
    lock: Option<File>,
}

impl Version {
    fn new(folder: PathBuf) -> io::Result<Self> {
        let lock = File::open(&folder)?;
        // On a drive without locks, nothing is deleted.
        let _ = lock.lock_shared();
        Ok(Self { folder, lock: Some(lock) })
    }
}

impl Drop for Version {
    fn drop(&mut self) {
        self.lock = None;
        self.folder.parent().map(clean);
    }
}

/// Deletes the versions that are not installed and that nobody uses.
fn clean(place: &Path) {
    // Without it, a folder can be one that another sai has just created.
    let Some(_lock) = lock(place) else { return };
    let current = fs::read_link(place.join(CURRENT)).ok();
    for entry in fs::read_dir(place).into_iter().flatten().flatten() {
        let (name, path) = (PathBuf::from(entry.file_name()), entry.path());
        if name == Path::new(CURRENT) || Some(name) == current {
            continue;
        }
        if !path.is_dir() || path.is_symlink() {
            let _ = fs::remove_file(path);
        } else if let Ok(folder) = File::open(&path)
            && folder.try_lock().is_ok()
        {
            let _ = fs::remove_dir_all(path);
        }
    }
}

impl Kind {
    fn place(&self) -> PathBuf {
        sai_dir().join("servers").join(self.name)
    }

    /// The name of the folder with the installed version. It starts with the version.
    fn installed(&self) -> Option<PathBuf> {
        let name = fs::read_link(self.place().join(CURRENT)).ok()?;
        let mut parts = name.components();
        let is_name = matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None));
        Some(name).filter(|name| is_name && self.place().join(name).join(self.download.program).is_file())
    }

    fn installed_version(&self) -> Option<String> {
        Some(self.installed()?.to_str()?.split_once('_')?.0.into())
    }

    /// The installed one, or else that in `PATH`.
    pub fn program(&self, project: &Path) -> Option<Program> {
        // An update can delete the version before it is locked.
        while let Some(name) = self.installed() {
            let version = self.place().canonicalize().and_then(|place| Version::new(place.join(&name)));
            if self.installed().is_some_and(|now| now == name) {
                let version = version.ok()?;
                return Some(Program { path: version.folder.join(self.download.program), _version: Some(version) });
            }
        }
        self.in_path(project).map(|path| Program { path, _version: None })
    }

    /// Never one from the project, because a cloned repository can have any program.
    fn in_path(&self, project: &Path) -> Option<PathBuf> {
        let path = std::env::var_os("PATH")?;
        let is_outside = |folder: &PathBuf| folder.is_absolute() && !follow_links(folder).as_ref().unwrap_or(folder).starts_with(project);
        let can_run = |file: &PathBuf| file.metadata().is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0);
        std::env::split_paths(&path).filter(is_outside).map(|folder| folder.join(self.name)).find(can_run)
    }

    /// Puts the latest version in place of the installed one, and returns whether it is another one. Until its last step, nothing has changed.
    async fn install(&self) -> Result<bool> {
        let release = self.download.latest().await?;
        self.change(|state| (state.latest, state.warning) = (Some(release.version.clone()), None));
        if self.installed_version().as_ref() == Some(&release.version) {
            return Ok(false);
        }
        let new = self.create(&release.version).context("Cannot create its folder")?;

        // It has no name any more when it is unpacked, so no file in it can be in its place.
        let path = new.folder.join("download");
        let mut archive = File::options().read(true).write(true).create_new(true).open(&path).context("Cannot save the download")?;
        fs::remove_file(&path).context("Cannot save the download")?;
        let tell = |done, size| self.change(|state| state.loading = Some(Loading { done, size }));
        release.save(&mut archive, tell).await?;

        archive.rewind()?;
        tokio::task::block_in_place(|| self.download.unpack(archive, &new.folder)).context("Cannot unpack the download")?;
        if let Err(error) = version_of(&new.folder.join(self.download.program)).await {
            bail!("{} {} does not run on this system: {error:#}", self.name, release.version);
        }
        self.choose(&new.folder).context("Cannot replace the installed version")?;
        Ok(true)
    }

    fn create(&self, version: &str) -> io::Result<Version> {
        create_private_dir(&self.place())?;
        let place = self.place().canonicalize()?;
        let _lock = lock(&place);
        let folder = place.join(format!("{version}_{}", new_id()));
        fs::create_dir(&folder)?;
        Version::new(folder)
    }

    fn choose(&self, folder: &Path) -> io::Result<()> {
        // Otherwise, `clean` of another sai could delete the new link.
        let _lock = folder.parent().and_then(lock);
        let new = folder.with_file_name(format!("{CURRENT}-{}", new_id()));
        symlink(folder.file_name().expect("it was made from a name"), &new)?;
        fs::rename(new, folder.with_file_name(CURRENT))
    }

    fn change<Output>(&self, change: impl FnOnce(&mut State) -> Output) -> Output {
        change(STATES.lock().expect("a panic ends sai").entry(self.name).or_default())
    }

    /// Asks for a new version of an installed program, unless that was done a short while ago.
    fn check(&'static self) {
        let is_time = |state: &mut State| {
            let is_time = state.next_check.is_none_or(|time| time <= Instant::now());
            if is_time {
                state.next_check = Some(Instant::now() + CHECK_PAUSE);
            }
            is_time
        };
        if self.installed().is_none() || !self.change(is_time) {
            return;
        }
        tokio::spawn(async {
            let latest = self.download.latest().await;
            self.change(|state| match latest {
                Ok(release) => (state.latest, state.warning) = (Some(release.version), None),
                Err(error) => {
                    state.next_check = Some(Instant::now() + RETRY_PAUSE);
                    state.warning = Some(format!("Cannot look for a new version of {}. {error:#}", self.name));
                }
            });
        });
    }

    async fn describe(&'static self, project: Arc<Project>, parts: Vec<RunningPart>) -> Listed {
        // `PATH` can name folders on any drive.
        let look = move || {
            let installed = self.installed_version();
            let found = if installed.is_none() { self.in_path(project.folder()) } else { None };
            (installed, found)
        };
        let (installed, found) = work::on_disk(look).await;
        let (mut version, mut path) = (installed.clone(), None);
        if let Some(found) = found {
            version = known_version(&found).await;
            path = version.as_ref().map(|_| display_path(&found));
        }
        self.change(|state| Listed {
            name: self.name,
            languages: self.languages,
            update: state.latest.clone().filter(|latest| installed.as_ref().is_some_and(|installed| installed != latest)),
            version,
            path,
            can_install: self.download.is_for_this_system(),
            loading: state.loading,
            problem: state.problem.clone(),
            parts,
        })
    }
}

/// Asks a program for its version. It fails too when the program is only a proxy for one that is missing, as that of rustup can be.
async fn version_of(program: &Path) -> Result<String> {
    let mut command = Command::new(program);
    // In the project, a file could tell rustup to run or to download something.
    command.arg("--version").current_dir("/").env("RUSTUP_AUTO_INSTALL", "0").stdin(std::process::Stdio::null());
    let mut output = Vec::new();
    let end = exec::run_program(command, Some(VERSION_TIME), &CancellationToken::new(), || false, |data| output.extend(data)).await?;
    let output = String::from_utf8_lossy(&output);
    let version = output.split_whitespace().find(|word| word.starts_with(|c: char| c.is_ascii_digit()));
    match (end.outcome, version) {
        (Outcome::Exited { code: 0, .. }, Some(version)) => Ok(clip(version, 40)),
        (Outcome::TimedOut, _) => bail!("It does not answer."),
        _ => bail!("{}", clip(output.trim(), 300)),
    }
}

/// The version of a program in `PATH`. None when it does not run.
async fn known_version(program: &Path) -> Option<String> {
    type Answer = (Instant, Option<String>);
    static KNOWN: LazyLock<Mutex<HashMap<PathBuf, Answer>>> = LazyLock::new(Mutex::default);
    let known = KNOWN.lock().expect("a panic ends sai").get(program).cloned();
    if let Some((_, version)) = known.filter(|(time, _)| time.elapsed() < VERSION_AGE) {
        return version;
    }
    let version = version_of(program).await.ok();
    KNOWN.lock().expect("a panic ends sai").insert(program.into(), (Instant::now(), version.clone()));
    version
}

/// What happens to the programs. All pages see the same.
static STATES: LazyLock<Mutex<HashMap<&'static str, State>>> = LazyLock::new(Mutex::default);

#[derive(Default)]
struct State {
    /// While it is being installed.
    loading: Option<Loading>,
    /// Why the last installation has failed.
    problem: Option<String>,
    latest: Option<String>,
    /// Why nobody knows the latest version.
    warning: Option<String>,
    next_check: Option<Instant>,
}

/// How many bytes of a download have arrived, and of how many.
#[derive(Clone, Copy, Default, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Loading {
    done: u64,
    size: Option<u64>,
}

/// A server that runs for a part of the project.
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct RunningPart {
    folder: String,
    /// In bytes.
    memory: u64,
}

/// A language server in the view of the page.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Listed {
    name: &'static str,
    languages: &'static str,
    /// None when it is missing.
    version: Option<String>,
    /// Where it is, when sai has not installed it.
    path: Option<String>,
    /// The version that can take the place of the installed one.
    update: Option<String>,
    can_install: bool,
    loading: Option<Loading>,
    problem: Option<String>,
    parts: Vec<RunningPart>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Programs {
    servers: Vec<Listed>,
    warning: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    /// Whether to ask for new versions too.
    #[serde(default)]
    with_updates: bool,
}

pub async fn list(project: Arc<Project>, question: Question) -> Result<Programs, Failure> {
    let running = project.languages.list().await;
    let measure = move || running.into_iter().map(|server| (exec::memory_of(server.process as i32), server)).collect::<Vec<_>>();
    let mut running = work::on_disk(measure).await;
    running.sort_by(|(_, one), (_, other)| one.folder.cmp(&other.folder));

    let servers = join_all(KINDS.iter().map(|kind| {
        if question.with_updates {
            kind.check();
        }
        let own = running.iter().filter(|(_, server)| server.name == kind.name);
        kind.describe(project.clone(), own.map(|(memory, server)| RunningPart { folder: server.folder.clone(), memory: *memory }).collect())
    }));
    let servers = servers.await;
    let warning = KINDS.iter().filter(|kind| kind.installed().is_some()).find_map(|kind| kind.change(|state| state.warning.clone()));
    Ok(Programs { servers, warning })
}

#[derive(Deserialize)]
pub struct Named {
    server: String,
}

/// Starts the installation, which goes on without the page. A second one changes nothing until it is done.
pub async fn install(projects: Arc<Projects>, Named { server }: Named) -> Result<(), Failure> {
    let kind = kind_of(&server)?;
    let begin = |state: &mut State| {
        let is_first = state.loading.is_none();
        if is_first {
            (state.loading, state.problem) = (Some(Loading::default()), None);
        }
        is_first
    };
    if kind.change(begin) {
        tokio::spawn(async move {
            let result = kind.install().await;
            match &result {
                Ok(true) => {
                    journal::tell_all(format!("{server} installed"));
                    projects.renew(kind).await;
                }
                Ok(false) => {}
                Err(error) => journal::warn(None, format!("{server} was not installed: {error:#}")),
            }
            kind.change(|state| (state.loading, state.problem) = (None, result.err().map(|error| format!("{error:#}"))));
        });
    }
    Ok(())
}

pub async fn remove(projects: Arc<Projects>, Named { server }: Named) -> Result<(), Failure> {
    let kind = kind_of(&server)?;
    if kind.change(|state| state.loading.is_some()) {
        return Err(Failure::new(StatusCode::CONFLICT, format!("{server} is being installed.")));
    }
    let remove = || {
        let removed = fs::remove_file(kind.place().join(CURRENT));
        clean(&kind.place());
        removed.or_else(|error| if error.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(error) })
    };
    let removed = work::on_disk(remove).await;
    removed.map_err(|error| Failure::new(StatusCode::INTERNAL_SERVER_ERROR, format!("Cannot remove {server}: {error}")))?;
    journal::tell_all(format!("{server} removed"));
    kind.change(|state| state.problem = None);
    // What runs is deleted as soon as it has ended.
    projects.renew(kind).await;
    Ok(())
}
