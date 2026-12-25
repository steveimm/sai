use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, anyhow, bail};
use lexopt::prelude::*;

use crate::agent::prompt::{self, SKILL_FILE, Skill, read_skill, skill_files};
use crate::cli::installed::{Copy, Record};
use crate::cli::source::{Fetched, Found, Source, folder_name};
use crate::cli::{RELOAD, Scope, facts, overview, state};
use crate::config::{Config, State, sai_dir};
use crate::files::create_private_dir;
use crate::print::{interrupted, show, stopped, warn};
use crate::text::{composed, display_path, single_line};
use crate::{docs, start};

const HELP: &str = "\
Install, update, remove and list skills

Usage: sai skill install [--project] [--all] <source> [name]...
       sai skill update [--project] [name]...
       sai skill remove [--project] <name>...
       sai skill list

The source is a folder such as ./skills, an address for git, or owner/repo on GitHub.

  --project   change .sai/skills in this folder, for everyone who works here
  --all       install all skills of the source
  -h, --help  show this help

Without a name, an update is for all installed skills. A skill that you have changed stays as it is.";

#[derive(Default)]
struct Options {
    is_project: bool,
    all: bool,
    words: Vec<String>,
}

/// Stops at the next pause of the work after a signal, so that its temporary files are deleted.
/// Only for work that has some, because a signal does nothing while it does not pause.
async fn until_stopped(work: impl Future<Output = Result<ExitCode>>) -> Result<ExitCode> {
    tokio::select! {
        biased;
        code = stopped() => Ok(interrupted(code)),
        result = work => result,
    }
}

pub async fn run(args: &[OsString]) -> Result<ExitCode> {
    let action = args.first().and_then(|action| action.to_str()).unwrap_or_default();
    let options = if args.is_empty() { None } else { parse(&args[1..], action)? };
    match (action, options) {
        ("install", Some(options)) => until_stopped(install(&options)).await,
        ("update", Some(options)) => until_stopped(update(&options)).await,
        ("remove", Some(options)) => remove(&options),
        ("list", Some(_)) => show(&list()?).map(|()| ExitCode::SUCCESS),
        _ => {
            let help = format!("{HELP}\n\nFolder: {}", display_path(&sai_dir().join("skills")));
            show(&help).map(|()| ExitCode::SUCCESS)
        }
    }
}

/// None when the user asks for help.
fn parse(args: &[OsString], action: &str) -> Result<Option<Options>> {
    let mut options = Options::default();
    let mut parser = lexopt::Parser::from_args(args);
    while let Some(arg) = parser.next()? {
        match arg {
            Short('h') | Long("help") => return Ok(None),
            Long("project") if action != "list" => options.is_project = true,
            Long("all") if action == "install" => options.all = true,
            Value(word) if action == "install" => options.words.push(word.string()?),
            // A shell that completes the name of a folder adds a slash.
            Value(name) if action != "list" => options.words.push(composed(name.string()?.trim_end_matches('/')).into()),
            other => return Err(other.unexpected().into()),
        }
    }
    Ok(Some(options))
}

/// What became of several skills. One that fails does not stop the others.
#[derive(Default)]
struct Report {
    has_changed: bool,
    has_failed: bool,
}

impl Report {
    /// `result` has whether something has changed, and what to say.
    fn add(&mut self, name: &str, result: Result<(bool, String)>) -> Result<()> {
        match result {
            Ok((has_changed, text)) => {
                self.has_changed |= has_changed;
                show(&text)
            }
            Err(error) => {
                self.has_failed = true;
                warn(format!("{name}: {error:#}"));
                Ok(())
            }
        }
    }

    fn end(self) -> Result<ExitCode> {
        if self.has_changed {
            show(RELOAD)?;
        }
        Ok(if self.has_failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
    }
}

/// The skills that count in a folder, also those that are off. A wrong config only leaves out the folders that it names.
fn usable(cwd: &Path) -> Vec<Skill> {
    prompt::skills(&Config::load().unwrap_or_default(), &state(), cwd).0
}

/// Forgets which skills in a folder are off, or the next one there would be off from the start.
/// It comes after the change, which can fail. `done` says what has happened when only this fails.
fn forget(folder: &Path, done: &str) -> Result<()> {
    // Without a choice, state.json stays as it is, because a damaged one would be replaced.
    if State::load().is_ok_and(|state| state.skills_off.iter().any(|file| file.starts_with(folder))) {
        State::update(|state| state.skills_off.retain(|file| !file.starts_with(folder)))
            .with_context(|| format!("{done} But your choice for it in /skills was not forgotten"))?;
    }
    Ok(())
}

fn folder_of(skill: &Skill) -> &Path {
    skill.path.parent().unwrap_or(&skill.path)
}

async fn install(options: &Options) -> Result<ExitCode> {
    let Some((source, names)) = options.words.split_first() else { bail!("The source of the skill is missing.") };
    if options.all && !names.is_empty() {
        bail!("Name the skills that you want or use --all, but not both.");
    }
    let scope = Scope::new(options.is_project)?;
    let fetched = Source::parse(source, &scope.cwd)?.fetch().await?;
    let chosen = fetched.choose(names, options.all)?;

    let skills = scope.path("skills");
    let created = if scope.is_project { fs::create_dir_all(&skills) } else { create_private_dir(&skills) };
    created.with_context(|| format!("Cannot create {}", display_path(&skills)))?;
    let mut report = Report::default();
    for skill in chosen {
        report.add(&skill.name, install_one(skill, &fetched.source, &scope).await.map(|text| (true, text)))?;
    }
    report.end()
}

async fn install_one(skill: &Found, source: &str, scope: &Scope) -> Result<String> {
    let skills = scope.path("skills");
    let folder = skills.join(&skill.name);
    if folder.symlink_metadata().is_ok() {
        bail!("{} is already there, so nothing was installed.", display_path(&folder));
    }
    let copy = Copy::new(skill, source, &skills).await?;
    copy.install(&folder)?;
    let done = format!("Installed {} in {}.", skill.name, display_path(&folder));
    forget(&folder, &done)?;

    let mut lines = vec![done];
    lines.extend(left_out(&copy));
    let used = usable(&scope.cwd).into_iter().find(|other| other.name == skill.name);
    if let Some(other) = used.filter(|other| folder_of(other).canonicalize().ok() != folder.canonicalize().ok()) {
        lines.push(format!("In this folder, the skill with this name in {} takes its place.", display_path(folder_of(&other))));
    }
    Ok(lines.join("\n"))
}

fn left_out(copy: &Copy) -> Option<String> {
    (!copy.left_out.is_empty()).then(|| format!("Left out, because sai copies only regular files: {}.", copy.left_out.join(", ")))
}

async fn update(options: &Options) -> Result<ExitCode> {
    let scope = Scope::new(options.is_project)?;
    let folders: Vec<(String, Result<PathBuf>)> = if options.words.is_empty() {
        // A damaged record is an error of this skill, and a link is up to the user.
        let is_installed = |folder: &Path| !folder.is_symlink() && !matches!(Record::read(folder), Ok(None));
        let folders = skills_in(&scope.path("skills")).into_iter().filter(|(_, folder)| is_installed(folder));
        folders.map(|(name, folder)| (name, Ok(folder))).collect()
    } else {
        options.words.iter().map(|name| (name.clone(), resolve(name, &scope))).collect()
    };
    if folders.is_empty() {
        let text = format!("No skill in {} was installed with sai skill install.", display_path(&scope.path("skills")));
        return show(&text).map(|()| ExitCode::SUCCESS);
    }

    let mut sources = BTreeMap::new();
    let mut report = Report::default();
    for (name, folder) in folders {
        let result = match folder {
            Ok(folder) => update_one(&name, &folder, &scope, &mut sources).await,
            Err(error) => Err(error),
        };
        report.add(&name, result)?;
    }
    report.end()
}

/// The name and the folder of each skill in the folder of the scope, as sai finds them. One that cannot be loaded has that of its folder.
/// Without those behind a link to a folder with several skills, because they are somewhere else.
fn skills_in(skills: &Path) -> Vec<(String, PathBuf)> {
    let is_inside = |folder: &Path| {
        let parent = folder.parent().and_then(|parent| parent.canonicalize().ok());
        parent.zip(skills.canonicalize().ok()).is_some_and(|(parent, skills)| parent.starts_with(skills))
    };
    let named = |file: PathBuf| {
        let folder = file.parent().filter(|folder| is_inside(folder))?;
        let of_folder = || composed(&folder.file_name().unwrap_or_default().to_string_lossy()).into_owned();
        Some((read_skill(&file).map_or_else(|_| of_folder(), |skill| skill.name), folder.into()))
    };
    skill_files(skills).into_iter().filter_map(named).collect()
}

/// Gets each source only once. Returns whether something has changed, and what to say.
async fn update_one(
    name: &str,
    folder: &Path,
    scope: &Scope,
    sources: &mut BTreeMap<Source, Result<Fetched, String>>,
) -> Result<(bool, String)> {
    let Some(record) = Record::read(folder)? else {
        if docs::has_skill(name) && !scope.is_project {
            bail!("It comes with sai, so sai update updates it as long as you have not changed it.");
        }
        bail!("sai does not know where it comes from, because it was not installed with sai skill install.");
    };
    if folder.is_symlink() {
        bail!("{} is a link, so update the skill where it is.", display_path(folder));
    }
    let changed =
        || format!("{name} stays as it is, because its files were changed. To get the latest version, remove it and install it again.");
    if !record.is_unchanged(folder).await? {
        return Ok((false, changed()));
    }

    let source = Source::parse(&record.source, &scope.cwd)?;
    if !sources.contains_key(&source) {
        let fetched = source.fetch().await.map_err(|error| format!("{error:#}"));
        sources.insert(source.clone(), fetched);
    }
    let fetched = sources[&source].as_ref().map_err(|error| anyhow!(error.clone()))?;
    let copy = Copy::new(fetched.find(name, &record.place)?, &fetched.source, &scope.path("skills")).await?;
    if copy.is_same(&record) {
        return Ok((false, format!("{name} is up to date.")));
    }
    let left_out = left_out(&copy);
    // Getting the source can take long enough for a change.
    if !record.is_unchanged(folder).await? {
        return Ok((false, changed()));
    }
    copy.replace(folder)?;
    Ok((true, [Some(format!("Updated {name}.")), left_out].into_iter().flatten().collect::<Vec<_>>().join("\n")))
}

/// The folder of a skill in the scope. Fails for one that is anywhere else.
fn resolve(name: &str, scope: &Scope) -> Result<PathBuf> {
    let skills = scope.path("skills");
    if let Some((_, folder)) = skills_in(&skills).into_iter().find(|(other, _)| other == name) {
        return Ok(folder);
    }
    // A link to a folder with several skills or to nothing, or an installed skill that has lost its main file.
    let is_rest = |folder: &Path| !folder.join(SKILL_FILE).exists() && (folder.is_symlink() || !matches!(Record::read(folder), Ok(None)));
    if let Some(folder) = folder_name(name).map(|name| skills.join(name)).filter(|folder| is_rest(folder)) {
        return Ok(folder);
    }

    let shown = display_path(&skills);
    let Some(skill) = usable(&scope.cwd).into_iter().find(|skill| skill.name == name) else {
        bail!("There is no skill named {name} in {shown}.");
    };
    let folder = folder_of(&skill);
    bail!("This skill is in {} and not in a folder below {shown}.{}", display_path(folder), scope.hint(folder))
}

fn remove(options: &Options) -> Result<ExitCode> {
    if options.words.is_empty() {
        bail!("The name of the skill is missing.");
    }
    let scope = Scope::new(options.is_project)?;
    let mut report = Report::default();
    for name in &options.words {
        report.add(name, remove_one(name, &scope).map(|text| (true, text)))?;
    }
    report.end()
}

fn remove_one(name: &str, scope: &Scope) -> Result<String> {
    let folder = resolve(name, scope)?;
    let shown = display_path(&folder);
    let done = if folder.is_symlink() {
        let target = fs::read_link(&folder).unwrap_or_default();
        fs::remove_file(&folder).with_context(|| format!("Cannot remove {shown}"))?;
        format!("Removed the link {shown}, which led to {}.", display_path(&target))
    } else {
        fs::remove_dir_all(&folder).with_context(|| format!("Cannot remove {shown}"))?;
        format!("Removed {shown}.")
    };
    forget(&folder, &done)?;

    let mut lines = vec![done];
    if let Some(other) = usable(&scope.cwd).into_iter().find(|skill| skill.name == name) {
        lines.push(format!("Another skill with this name is in {}.", display_path(folder_of(&other))));
    }
    Ok(lines.join("\n"))
}

fn list() -> Result<String> {
    let (skills, skipped) = prompt::skills(&Config::load()?, &state(), &start::current_dir()?);
    if skills.is_empty() && skipped.is_empty() {
        return Ok("There are no skills for this folder.".into());
    }
    let row = |skill: &Skill| {
        let origin = match Record::read(folder_of(skill)) {
            Ok(Some(record)) if record.place == "." => record.source,
            Ok(Some(record)) => format!("{} ({})", record.source, record.place),
            _ if skill.is_shipped => "comes with sai".into(),
            _ => String::new(),
        };
        let state = if skill.is_off { "off" } else { "" };
        let hidden = if skill.hidden { "hidden from the model" } else { "" };
        vec![skill.name.clone(), display_path(folder_of(skill)), facts(&[state, &single_line(&origin), hidden])]
    };
    let usable: Vec<_> = skills.iter().map(row).collect();
    let skipped: Vec<_> =
        skipped.iter().map(|(path, reason)| vec![display_path(path.parent().unwrap_or(path)), single_line(reason)]).collect();
    Ok(overview(&usable, &skipped, "Not loaded"))
}
