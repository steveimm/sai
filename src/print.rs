use std::fmt::Display;
use std::io::{ErrorKind, IsTerminal, Read, Write};
use std::pin::pin;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::signal::unix::{SignalKind, signal};
use tokio_util::sync::CancellationToken;

use crate::Options;
use crate::agent::{Event, Outcome, Shared};
use crate::config::Config;
use crate::message::Part;
use crate::prompt;
use crate::start::{self, Events};

const INPUT_NOTICE: Duration = Duration::from_secs(2);

/// Answers one prompt on standard output. Warnings go to standard error.
pub async fn run(options: Options) -> Result<ExitCode> {
    // A mistake in the config shows before the input has ended.
    // MCP servers start after the input, because a signal while it is read would leave them behind.
    Config::load()?;
    let mut prompt = options.prompt.clone();
    if !std::io::stdin().is_terminal() {
        // A space in front stays, because it makes text of a line that starts with `/`.
        prompt = format!("{prompt}\n\n{}", read_input()?).trim_end().trim_start_matches('\n').to_string();
    }
    if prompt.trim().is_empty() {
        bail!("--print needs a prompt.");
    }

    let (shared, events, warning) = start::shared(&options)?;
    warning.into_iter().for_each(warn);
    let result = answer(&options, &prompt, &shared, events).await;
    shared.mcp.close().await;
    result
}

async fn answer(options: &Options, prompt: &str, shared: &Arc<Shared>, mut events: Events) -> Result<ExitCode> {
    let mut stopped = pin!(stopped());
    let failed = tokio::select! {
        failed = start::discover_models(shared) => failed,
        code = &mut stopped => return Ok(interrupted(code)),
    };
    let session = start::open_session(&options.open, &start::current_dir()?)?;
    let Some((choice, warning)) = start::choose(shared, &session) else { return Err(start::no_model(shared, &failed)) };
    if let Some(warning) = warning {
        // Nobody would notice that another model answers than the one asked for.
        if options.model.is_some() {
            bail!([vec![warning], failed].concat().join("\n"));
        }
        warn(warning);
    }
    failed.into_iter().for_each(warn);
    prompt::context_files(&session.cwd).1.into_iter().for_each(warn);
    let (skills, _) = prompt::skills(&shared.config, &session.cwd);
    let prompt = prompt::expand_skill(prompt, &skills)?.unwrap_or_else(|| prompt.trim().into());
    let agent = start::agent(shared, session, Some(choice));
    let driver = tokio::spawn(agent.clone().drive());
    let work = async {
        shared.mcp.ready(&CancellationToken::new()).await;
        shared.mcp.problems().into_iter().for_each(warn);
        agent.submit(vec![Part::text(prompt)]);
        let mut outcome = None;
        loop {
            match events.recv().await {
                Some((_, Event::Warning(text))) => warn(text),
                Some((_, Event::Retry { attempt, error, .. })) => warn(format!("{error} Retry {attempt}.")),
                Some((id, Event::RunEnded { outcome: ended })) if id == agent.id => match ended {
                    // The answers of subagents start another run.
                    Outcome::Done | Outcome::Cut => outcome = Some(ended),
                    _ => return ended,
                },
                Some((_, Event::Idle)) => {
                    if let Some(outcome) = outcome.take() {
                        return outcome;
                    }
                }
                Some(_) => {}
                None => return Outcome::Interrupted,
            }
        }
    };
    let (outcome, code) = tokio::select! {
        outcome = work => (outcome, 1),
        code = stopped => (Outcome::Interrupted, code),
    };
    let answer = agent.final_answer();
    agent.close();
    driver.await?;

    match outcome {
        Outcome::Done => {
            print_answer(&answer.context("The model gave no answer.")?)?;
            Ok(ExitCode::SUCCESS)
        }
        Outcome::Cut => {
            print_answer(&answer.unwrap_or_default())?;
            bail!("The answer was cut by the output limit.")
        }
        Outcome::Failed(error) => bail!(error),
        Outcome::Interrupted | Outcome::Rejected => Ok(interrupted(code)),
    }
}

/// Waits for a signal that asks sai to stop. Returns the exit code as a shell reports it: 128 and the number of the signal.
async fn stopped() -> u8 {
    let next = async |kind: SignalKind| match signal(kind) {
        Ok(mut signals) => signals.recv().await,
        Err(_) => std::future::pending().await,
    };
    tokio::select! {
        _ = next(SignalKind::interrupt()) => 130,
        _ = next(SignalKind::hangup()) => 129,
        _ = next(SignalKind::terminate()) => 143,
    }
}

fn interrupted(code: u8) -> ExitCode {
    warn("Interrupted.");
    ExitCode::from(code)
}

/// Writes to standard error. It can be closed, which is no reason to stop.
pub fn warn(text: impl Display) {
    let _ = writeln!(std::io::stderr(), "sai: {text}");
}

/// A reader that has closed the pipe wants no more, which is not an error.
fn print_answer(answer: &str) -> Result<()> {
    match writeln!(std::io::stdout().lock(), "{answer}") {
        Err(error) if error.kind() != ErrorKind::BrokenPipe => Err(error).context("Cannot write the answer"),
        _ => Ok(()),
    }
}

/// Reads standard input to its end. Says so when that takes long, because a script may have left it open by mistake.
fn read_input() -> std::io::Result<String> {
    let (reading, ended) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if ended.recv_timeout(INPUT_NOTICE) == Err(RecvTimeoutError::Timeout) {
            warn("Waiting for the end of standard input. Add < /dev/null if there is none.");
        }
    });
    let mut bytes = Vec::new();
    std::io::stdin().read_to_end(&mut bytes)?;
    drop(reading);
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
