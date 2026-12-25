use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt::Display;
use std::io::{ErrorKind, IsTerminal, Read, Write};
use std::pin::pin;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::Notify;

use crate::Options;
use crate::agent::events::Events;
use crate::agent::prompt;
use crate::agent::{Delivery, Event, Outcome, Shared};
use crate::llm::message::Part;
use crate::start;
use crate::text::clean;

const INPUT_NOTICE: Duration = Duration::from_secs(2);

/// Answers one prompt on standard output. Warnings go to standard error.
pub async fn run(options: Options) -> Result<ExitCode> {
    // A mistake in the config shows before the input has ended.
    let (shared, events, warning) = start::shared(&options)?;
    warning.into_iter().for_each(warn);
    let mut prompt = options.prompt.clone();
    if !std::io::stdin().is_terminal() {
        // A space in front stays, because it makes text of a line that starts with `/`.
        prompt = format!("{prompt}\n\n{}", read_input()?).trim_end().trim_start_matches('\n').to_string();
    }
    if prompt.trim().is_empty() {
        bail!("--print needs a prompt.");
    }

    let result = tokio::select! {
        result = answer(&options, &prompt, &shared, events) => result,
        () = start::panicked() => Err(anyhow!("A part of sai crashed, so the run ended.")),
    };
    shared.mcp.close().await;
    result
}

async fn answer(options: &Options, prompt: &str, shared: &Arc<Shared>, events: Events) -> Result<ExitCode> {
    let mut stopped = pin!(stopped());
    let session = start::open_session(&options.open, &start::current_dir()?)?;
    shared.mcp.load(&shared.state.read().unwrap(), &session.cwd, false);

    // Only a model or a classifier that is not known yet has to wait for the lists of the servers.
    let (lists, arrived) = (shared.clone(), Arc::new(Notify::new()));
    let on_list = arrived.clone();
    let mut listed = tokio::spawn(async move { start::discover_models(&lists, || on_list.notify_one()).await });
    let mut failed = Vec::new();
    let mut is_ready = start::is_settled(shared, &session);
    while !is_ready {
        tokio::select! {
            all = &mut listed => {
                failed = all?;
                break;
            }
            () = arrived.notified() => is_ready = start::is_settled(shared, &session),
            code = &mut stopped => return Ok(interrupted(code)),
        }
    }
    let Some((choice, warning)) = start::choose(shared, &session) else { return Err(start::no_model(shared, &failed)) };
    if let Some(warning) = warning {
        // Nobody would notice that another model answers than the one asked for.
        if let Some(name) = &options.model {
            bail!([vec![shared.unknown_model(name)], failed].concat().join("\n"));
        }
        warn(warning);
    }
    failed.into_iter().for_each(warn);
    prompt::context_files(&session.cwd).1.into_iter().for_each(warn);
    let (skills, _) = prompt::skills(&shared.config(), &shared.state.read().unwrap(), &session.cwd);
    let prompt = prompt::expand_skill(prompt, &skills)?.unwrap_or_else(|| prompt.trim().into());
    let agent = start::agent(shared, session, Some(choice));
    let mut driver = tokio::spawn(agent.clone().drive());
    let servers = shared.clone();
    let reported = tokio::spawn(async move {
        servers.mcp.started().await;
        servers.mcp.problems().into_iter().for_each(warn);
    });
    let work = async {
        agent.submit(vec![Part::text(prompt)], Delivery::Steer);
        let mut outcome = None;
        let mut warned = HashSet::new();
        loop {
            match events.recv().await {
                // Subagents use the same servers and often the same folder, so they can report the same problem.
                (_, Event::Warning(text)) => {
                    if warned.insert(text.clone()) {
                        warn(text);
                    }
                }
                (_, Event::Retry { attempt, error, .. }) => warn(format!("Retry {attempt}: {error}")),
                (id, Event::RunEnded { outcome: ended }) if id == agent.id => match ended {
                    // The answers of subagents start another run.
                    Outcome::Done | Outcome::Cut => outcome = Some(ended),
                    _ => return ended,
                },
                (_, Event::Idle) => {
                    if let Some(outcome) = outcome.take() {
                        return outcome;
                    }
                }
                _ => {}
            }
        }
    };
    let (outcome, code) = tokio::select! {
        outcome = work => (outcome, 1),
        // It goes on until the agent is closed, so this is a crash.
        ended = &mut driver => return ended.map(|()| ExitCode::FAILURE).context("sai stopped because of an error in itself"),
        code = &mut stopped => (Outcome::Interrupted, code),
    };
    let answer = agent.final_answer(0);
    agent.close();
    driver.await?;

    let result = match outcome {
        Outcome::Done => answer.context("The model gave no answer.").and_then(|answer| show(&answer)),
        Outcome::Cut => show(&answer.unwrap_or_default()).and(Err(anyhow!("The answer was cut by the output limit."))),
        Outcome::Failed(error) => Err(anyhow!(error)),
        Outcome::Interrupted | Outcome::Rejected => return Ok(interrupted(code)),
    };
    // Users check a changed config with this mode, so it also names a server that fails after the answer.
    let reported = async {
        if is_ready {
            listed.await.unwrap_or_default().into_iter().for_each(warn);
        }
        let _ = reported.await;
    };
    tokio::select! {
        _ = reported => {}
        _ = stopped => {}
    }
    result.map(|()| ExitCode::SUCCESS)
}

/// Waits for a signal that asks sai to stop. Returns the exit code as a shell reports it: 128 and the number of the signal.
pub async fn stopped() -> u8 {
    let next = async |kind: SignalKind| match (!is_ignored(kind)).then(|| signal(kind)) {
        Some(Ok(mut signals)) => signals.recv().await,
        _ => std::future::pending().await,
    };
    tokio::select! {
        _ = next(SignalKind::interrupt()) => 130,
        _ = next(SignalKind::hangup()) => 129,
        _ = next(SignalKind::terminate()) => 143,
    }
}

/// Whether sai was started with this signal turned off, as `nohup` does. It has to stay so.
fn is_ignored(kind: SignalKind) -> bool {
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    unsafe { libc::sigaction(kind.as_raw_value(), std::ptr::null(), &mut action) == 0 && action.sa_sigaction == libc::SIG_IGN }
}

pub fn interrupted(code: u8) -> ExitCode {
    warn("Interrupted.");
    ExitCode::from(code)
}

/// Writes to standard error. It can be closed, which is no reason to stop.
pub fn warn(text: impl Display) {
    let mut errors = std::io::stderr();
    let _ = writeln!(errors, "sai: {}", harmless(&text.to_string(), &errors));
}

/// Writes to standard output. A reader that has closed the pipe wants no more, which is not an error.
pub fn show(text: &str) -> Result<()> {
    let mut output = std::io::stdout().lock();
    match writeln!(output, "{}", harmless(text, &output)) {
        Err(error) if error.kind() != ErrorKind::BrokenPipe => Err(error).context("Cannot write to standard output"),
        _ => Ok(()),
    }
}

/// Text of a model or a server cannot control a terminal. Files and other programs get it as it is.
fn harmless<'a>(text: &'a str, stream: &impl IsTerminal) -> Cow<'a, str> {
    if stream.is_terminal() { clean(text).into() } else { text.into() }
}

/// Reads standard input to its end. Says so when that takes long, because a script may have left it open by mistake.
fn read_input() -> Result<String> {
    let (reading, ended) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if ended.recv_timeout(INPUT_NOTICE) == Err(RecvTimeoutError::Timeout) {
            warn("Waiting for the end of standard input. Add < /dev/null if there is none.");
        }
    });
    let mut bytes = Vec::new();
    std::io::stdin().read_to_end(&mut bytes).context("Cannot read standard input")?;
    drop(reading);
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
