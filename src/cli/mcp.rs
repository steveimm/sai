use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;
use std::sync::LazyLock;

use anyhow::{Context, Result, anyhow, bail};
use lexopt::prelude::*;
use regex::{Captures, Regex};
use reqwest::header::HeaderName;
use serde_json::{Map, Value, json};

use crate::cli::{RELOAD, Scope, facts, overview, state};
use crate::config::{State, sai_dir};
use crate::http::has_scheme;
use crate::mcp::files::{self, Definition, FILE, Settings};
use crate::print::show;
use crate::start;
use crate::text::{display_path, single_line};

const HELP: &str = "\
Install, update, remove and list MCP servers

Usage: sai mcp install [options] <name> <url>
       sai mcp install [options] <name> <command> [args]...
       sai mcp update [options] <name> [<url> | <command> [args]...]
       sai mcp remove [--project] <name>
       sai mcp list

  --project                 change .sai/mcp.json in this folder, for everyone who works here
  --env <NAME=VALUE>        an environment variable for a command, can be repeated
  --header <\"Name: value\">  an HTTP header for an address, can be repeated
  --description <text>      what the server offers, for the model
  -h, --help                show this help

An update changes only what you give. Options stand in front of the command, because what follows it belongs to it.";

#[derive(Default)]
struct Options {
    is_project: bool,
    name: String,
    /// An address, or a command with its arguments.
    target: Vec<String>,
    env: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    description: Option<String>,
}

pub fn run(args: &[OsString]) -> Result<ExitCode> {
    let (action, args) = args.split_first().map_or(("", args), |(action, rest)| (action.to_str().unwrap_or_default(), rest));
    let text = match action {
        "install" | "update" => parse(args, true)?.map(|options| save(&options, action == "update")).transpose()?,
        "remove" => parse(args, false)?.map(|options| remove(&options)).transpose()?,
        "list" => match lexopt::Parser::from_args(args).next()? {
            None => Some(list()?),
            Some(Short('h') | Long("help")) => None,
            Some(other) => return Err(other.unexpected().into()),
        },
        _ => None,
    };
    let help = || format!("{HELP}\n\nFile: {}", display_path(&sai_dir().join(FILE)));
    show(&text.unwrap_or_else(help)).map(|()| ExitCode::SUCCESS)
}

/// None when the user asks for help. Only what changes an entry takes more than its name.
fn parse(args: &[OsString], changes: bool) -> Result<Option<Options>> {
    let mut options = Options::default();
    let mut parser = lexopt::Parser::from_args(args);
    while let Some(arg) = parser.next()? {
        match arg {
            Short('h') | Long("help") => return Ok(None),
            Long("project") => options.is_project = true,
            Long("env") if changes => {
                let pair = parser.value()?.string()?;
                let (name, value) = pair.split_once('=').filter(|(name, _)| !name.is_empty()).context("--env needs NAME=VALUE.")?;
                options.env.push((name.into(), value.into()));
            }
            Long("header") if changes => {
                let pair = parser.value()?.string()?;
                let (name, value) = pair
                    .split_once(':')
                    .filter(|(name, _)| name.trim().parse::<HeaderName>().is_ok())
                    .context("--header needs \"Name: value\".")?;
                options.headers.push((name.trim().into(), value.trim().into()));
            }
            Long("description") if changes => options.description = Some(parser.value()?.string()?),
            Value(name) if options.name.is_empty() => {
                options.name = name.string()?;
                // Otherwise the next word would count as the name.
                if options.name.trim().is_empty() {
                    bail!("The name of the server is empty.");
                }
            }
            Value(target) if changes && options.target.is_empty() => {
                options.target.push(target.string()?);
                if options.target[0].trim().is_empty() {
                    bail!("The address or the command is empty.");
                }
                if !has_scheme(&options.target[0]) {
                    let args: Result<Vec<String>, _> = parser.raw_args()?.map(|arg| arg.string()).collect();
                    options.target.extend(args?);
                }
            }
            other => return Err(other.unexpected().into()),
        }
    }
    if options.name.is_empty() {
        bail!("The name of the server is missing.");
    }
    if has_scheme(&options.name) {
        bail!("The name of the server is missing in front of its address.");
    }
    Ok(Some(options))
}

fn save(options: &Options, is_update: bool) -> Result<String> {
    let name = &options.name;
    let has_change = !options.env.is_empty() || !options.headers.is_empty() || options.description.is_some();
    if options.target.is_empty() && !(is_update && has_change) {
        if is_update {
            bail!("There is nothing to change in {name}. Give an address, a command or an option such as --env.");
        }
        bail!("The address or the command of {name} is missing.");
    }

    let scope = Scope::new(options.is_project)?;
    let file = scope.path(FILE);
    let shown = display_path(&file);
    if is_update && !file.exists() {
        return Err(missing(name, &file, &scope));
    }
    files::change(&file, !scope.is_project, |servers| {
        match servers.get(name) {
            Some(_) if !is_update => bail!("{name} is already in {shown}. Change it with sai mcp update."),
            None if is_update => return Err(missing(name, &file, &scope)),
            _ => {}
        }
        let entry = servers.entry(name).or_insert_with(|| json!({}));
        edit(entry.as_object_mut().with_context(|| format!("The entry of {name} in {shown} is not an object."))?, options)?;
        files::check(entry.clone()).with_context(|| format!("{name} was not saved"))
    })?;

    let done = if is_update { format!("Changed {name} in {shown}.") } else { format!("Added {name} to {shown}.") };
    if !is_update {
        forget(&file, name, &done)?;
    }
    let note = used(name, &scope.cwd).and_then(|used| match &used.settings {
        _ if !is_same(&used.file, &file) => {
            Some(format!("In this folder, the server with this name in {} takes its place.", display_path(&used.file)))
        }
        Ok(settings) if settings.disabled && used.is_chosen => Some("You have turned it off in /mcp, so sai does not start it.".into()),
        Ok(settings) if settings.disabled => Some("It is disabled, so sai does not start it.".into()),
        _ => None,
    });
    Ok([Some(done), note, Some(RELOAD.into())].into_iter().flatten().collect::<Vec<_>>().join("\n"))
}

/// Puts what the user has given into an entry and drops what a server of the other kind does not have.
fn edit(entry: &mut Map<String, Value>, options: &Options) -> Result<()> {
    if let Some((target, args)) = options.target.split_first() {
        let is_url = has_scheme(target);
        let unfit = if is_url { &["command", "args", "env", "cwd"][..] } else { &["url", "headers"] };
        for field in unfit {
            entry.shift_remove(*field);
        }
        let is_unfit = |kind: &str| if is_url { ["stdio", "sse"].contains(&kind) } else { kind != "stdio" };
        if entry.get("type").and_then(Value::as_str).is_some_and(is_unfit) {
            entry.shift_remove("type");
        }

        entry.insert(if is_url { "url" } else { "command" }.into(), json!(target));
        if args.is_empty() {
            entry.shift_remove("args");
        } else {
            entry.insert("args".into(), json!(args));
        }
    }

    if !options.env.is_empty() {
        if !entry.contains_key("command") {
            bail!("--env is only for a server with a command. Use --header for one with an address.");
        }
        let env = object(entry, "env")?;
        env.extend(options.env.iter().map(|(name, value)| (name.clone(), json!(value))));
    }
    if !options.headers.is_empty() {
        if !entry.contains_key("url") {
            bail!("--header is only for a server with an address. Use --env for one with a command.");
        }
        let headers = object(entry, "headers")?;
        for (name, value) in &options.headers {
            let known = headers.keys().find(|known| known.eq_ignore_ascii_case(name)).cloned();
            headers.insert(known.unwrap_or_else(|| name.clone()), json!(value));
        }
    }
    if let Some(description) = &options.description {
        entry.insert("description".into(), json!(description));
    }
    Ok(())
}

fn object<'a>(entry: &'a mut Map<String, Value>, field: &str) -> Result<&'a mut Map<String, Value>> {
    let value = entry.entry(field).or_insert_with(|| json!({}));
    value.as_object_mut().with_context(|| format!("The {field} of this entry is not an object."))
}

fn remove(options: &Options) -> Result<String> {
    let name = &options.name;
    let scope = Scope::new(options.is_project)?;
    let file = scope.path(FILE);
    if !file.exists() {
        return Err(missing(name, &file, &scope));
    }
    files::change(&file, !scope.is_project, |servers| servers.shift_remove(name).map(drop).ok_or_else(|| missing(name, &file, &scope)))?;
    let done = format!("Removed {name} from {}.", display_path(&file));
    forget(&file, name, &done)?;

    let mut lines = vec![done];
    lines.extend(used(name, &scope.cwd).map(|other| format!("Another server with this name is in {}.", display_path(&other.file))));
    lines.push(RELOAD.into());
    Ok(lines.join("\n"))
}

/// Forgets whether the user has turned a server off or on, or the next one with its name would start with that.
/// It comes after the change, which can fail. `done` says what has happened when only this fails.
fn forget(file: &Path, name: &str, done: &str) -> Result<()> {
    // Without a choice, state.json stays as it is, because a damaged one would be replaced.
    if State::load().is_ok_and(|state| state.server_choice(file, name).is_some()) {
        State::update(|state| state.switch_server(file, name, None))
            .with_context(|| format!("{done} But your choice for it in /mcp was not forgotten"))?;
    }
    Ok(())
}

/// The server with this name that counts in a folder, also when it is off.
fn used(name: &str, cwd: &Path) -> Option<Definition> {
    files::read(&state(), cwd).into_iter().find(|definition| definition.name.as_deref() == Some(name))
}

/// Folders can be links to each other.
fn is_same(one: &Path, other: &Path) -> bool {
    one.canonicalize().ok() == other.canonicalize().ok()
}

fn missing(name: &str, file: &Path, scope: &Scope) -> anyhow::Error {
    let place = |other: Definition| format!(" It is in {}.{}", display_path(&other.file), scope.hint(&other.file));
    anyhow!("There is no server {name} in {}.{}", display_path(file), used(name, &scope.cwd).map(place).unwrap_or_default())
}

fn list() -> Result<String> {
    let servers = files::read(&state(), &start::current_dir()?);
    if servers.is_empty() {
        return Ok("There are no MCP servers for this folder.".into());
    }
    let (mut usable, mut unusable) = (Vec::new(), Vec::new());
    for server in servers {
        let (label, file) = (single_line(&server.label()), display_path(&server.file));
        match &server.settings {
            Ok(settings) => {
                let state = match settings.disabled {
                    true if server.is_chosen => "off",
                    true => "disabled",
                    false => "",
                };
                usable.push(vec![label, target(settings), file, facts(&[state])]);
            }
            Err(error) if server.name.is_none() => unusable.push(vec![label, single_line(error)]),
            Err(error) => unusable.push(vec![label, file, single_line(error)]),
        }
    }
    Ok(overview(&usable, &unusable, "Not usable"))
}

/// The command, or the address without a user, a password and the query, which can have keys.
fn target(settings: &Settings) -> String {
    if let Some(url) = &settings.url {
        static SECRET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)^(https?://)[^/?#]*@|\?.*").unwrap());
        let hide = |found: &Captures| found.get(1).map_or_else(|| "?…".into(), |scheme| format!("{}…@", scheme.as_str()));
        return single_line(&SECRET.replace_all(url, hide));
    }
    let quote = |word: &String| if word.is_empty() || word.contains(char::is_whitespace) { json!(word).to_string() } else { word.clone() };
    single_line(&settings.command.iter().chain(&settings.args).map(quote).collect::<Vec<_>>().join(" "))
}
