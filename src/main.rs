mod agent;
mod browser;
mod cli;
mod colors;
mod config;
mod config_text;
mod diff;
mod docs;
mod files;
mod find;
mod http;
mod llm;
mod mcp;
mod print;
mod process;
mod session;
mod setup;
mod start;
mod text;
mod tools;
mod tui;
mod update;
mod variables;
mod web;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::config::{Config, Mode};
use crate::text::display_path;

const HELP: &str = "\
sai, a lean coding agent for the terminal and the browser

Usage: sai [options] [prompt]
       sai update             install the latest version
       sai mcp                install, update, remove and list MCP servers
       sai skill              install, update, remove and list skills
       sai serve              show sai in the browser, next to the files of this folder

  -c, --continue         continue the latest session of this folder
  -r, --resume [session] choose a session to continue, or give its ID or name
  -m, --model <name>     use this model, as provider/model or only its ID or name
  -p, --print            print the answer without opening the interface
  --permissions <mode>   use this mode for one run: yolo, manual or auto
  -h, --help             show this help
  -V, --version          show the version";

/// Which session to open.
#[derive(Debug, Default, PartialEq)]
pub enum Open {
    #[default]
    New,
    Latest,
    Choose,
    /// The start of an ID, or a name.
    Given(String),
}

#[derive(Debug, Default)]
pub struct Options {
    pub open: Open,
    pub model: Option<String>,
    /// Counts for this process only.
    pub permissions: Option<Mode>,
    pub print: bool,
    pub prompt: String,
    /// The variables that sai has set, see `Config::set_env`.
    pub set_env: BTreeSet<String>,
    /// From `sai serve`, for the sai in its page.
    pub page: Option<OwnedFd>,
}

enum Command {
    Run(Options),
    Help,
    Version,
    Update,
    Mcp(Vec<OsString>),
    Skill(Vec<OsString>),
    Serve(web::Command),
}

fn parse_args() -> Result<Command> {
    use lexopt::prelude::*;
    // With anything else beside it, the word belongs to a prompt.
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match args.split_first() {
        Some((word, [])) if word == "update" => return Ok(Command::Update),
        Some((word, rest)) if word == "mcp" && cli::is_command(rest) => return Ok(Command::Mcp(rest.into())),
        Some((word, rest)) if word == "skill" && cli::is_command(rest) => return Ok(Command::Skill(rest.into())),
        Some((word, rest)) if word == "serve" => {
            if let Some(command) = web::parse(rest)? {
                return Ok(Command::Serve(command));
            }
        }
        _ => {}
    }

    let mut parser = lexopt::Parser::from_env();
    let mut options = Options::default();
    let mut words: Vec<String> = Vec::new();
    while let Some(arg) = parser.next()? {
        match arg {
            Short('c') | Long("continue") => options.open = Open::Latest,
            Short('r') | Long("resume") => {
                let given = parser.optional_value().or_else(|| next_session(&mut parser));
                options.open = given.map_or(Ok(Open::Choose), |session| session.string().map(Open::Given))?;
            }
            Short('m') | Long("model") => options.model = Some(parser.value()?.string()?),
            Long("permissions") => options.permissions = Some(Mode::named(&parser.value()?.string()?)?),
            Short('p') | Long("print") => options.print = true,
            Short('h') | Long("help") => return Ok(Command::Help),
            Short('V') | Long("version") => return Ok(Command::Version),
            Value(word) => words.push(word.string()?),
            other => return Err(other.unexpected().into()),
        }
    }
    options.prompt = words.join(" ");
    Ok(Command::Run(options))
}

/// The value after `--resume`, when it looks like a session ID or is the name of a session. Everything else is a prompt.
fn next_session(parser: &mut lexopt::Parser) -> Option<OsString> {
    let mut rest = parser.try_raw_args()?;
    let is_id = |word: &str| word.len() >= 4 && word.chars().all(|c| c.is_ascii_hexdigit());
    let is_name = |word: &str| session::list(None).iter().any(|session| session.is_named(word));
    if rest.peek()?.to_str().is_some_and(|word| is_id(word) || is_name(word)) { rest.next() } else { None }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            print::warn(format!("{error:#}"));
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode> {
    let command = parse_args()?;
    // What needs a valid config reads it again and shows the error.
    // The sai in the browser sets its variables itself, because the config can have changed until it starts.
    let config = if matches!(command, Command::Serve(_)) { None } else { Config::load().ok() };
    // SAFETY: sai has started no thread yet.
    let set_env = config.map(|config| unsafe { config.set_env() }).unwrap_or_default();
    let options = match command {
        // SAFETY: As above.
        Command::Run(options) => Options { set_env, page: unsafe { browser::take_socket() }, ..options },
        Command::Help => {
            let help = format!("{HELP}\n\nConfig: {}", display_path(&Config::path()));
            return print::show(&help).map(|()| ExitCode::SUCCESS);
        }
        Command::Version => return print::show(concat!("sai ", env!("CARGO_PKG_VERSION"))).map(|()| ExitCode::SUCCESS),
        Command::Update => return update::run(),
        Command::Mcp(args) => return cli::mcp::run(&args),
        Command::Skill(args) => return block_on(cli::skill::run(&args)),
        Command::Serve(command) => return block_on(web::run(command)),
    };
    if options.print && options.open == Open::Choose {
        bail!("No ID or name of a saved session follows --resume, and --print needs one.");
    }
    start::watch_panics();
    block_on(async { if options.print { print::run(options).await } else { tui::app::run(options).await } })
}

fn block_on(work: impl Future<Output = Result<ExitCode>>) -> Result<ExitCode> {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().context("Cannot start the async runtime")?;
    let result = runtime.block_on(work);
    // Work on a blocking thread, such as a search, cannot be cancelled and must not delay the exit.
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}
