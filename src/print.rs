use std::io::{ErrorKind, IsTerminal, Read, Write};
use std::process::ExitCode;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::signal::unix::{SignalKind, signal};
use tokio_util::sync::CancellationToken;

use crate::Options;
use crate::agent::{Event, Outcome};
use crate::config::Config;
use crate::message::Part;
use crate::{prompt, start};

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

    let (shared, mut events, warning) = start::shared(false, options.permissions)?;
    if let Some(warning) = warning {
        eprintln!("sai: {warning}");
    }
    let failed = start::discover_models(&shared).await;
    let session = start::open_session(&options.open, &start::current_dir()?)?;
    let asked = options.model.as_deref();
    let choice = start::choose(&shared, asked, &session).filter(|(_, warning)| asked.is_none() || warning.is_none());
    let Some((choice, warning)) = choice else { return Err(start::no_model(&shared, asked, &failed)) };
    if let Some(warning) = warning {
        eprintln!("sai: {warning}");
    }

    for text in prompt::context_files(&session.cwd).1 {
        eprintln!("sai: {text}");
    }
    let (skills, _) = prompt::skills(&shared.config, &session.cwd);
    let prompt = prompt::expand_skill(&prompt, &skills)?.unwrap_or_else(|| prompt.trim().into());
    let agent = start::agent(&shared, session, Some(choice));
    let driver = tokio::spawn(agent.clone().drive());
    let work = async {
        shared.mcp.ready(&CancellationToken::new()).await;
        for problem in shared.mcp.problems() {
            eprintln!("sai: {problem}");
        }
        agent.submit(vec![Part::text(prompt)]);
        let mut outcome = None;
        loop {
            match events.recv().await {
                Some((_, Event::Warning(text))) => eprintln!("sai: {text}"),
                Some((_, Event::Retry { attempt, error, .. })) => eprintln!("sai: {error} Retry {attempt}."),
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
    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminate = signal(SignalKind::terminate())?;
    // As a shell reports it: 128 and the number of the signal.
    let (outcome, code) = tokio::select! {
        outcome = work => (outcome, 1),
        _ = tokio::signal::ctrl_c() => (Outcome::Interrupted, 130),
        _ = hangup.recv() => (Outcome::Interrupted, 129),
        _ = terminate.recv() => (Outcome::Interrupted, 143),
    };
    let answer = agent.final_answer();
    agent.close();
    driver.await?;
    shared.mcp.close().await;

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
        Outcome::Interrupted | Outcome::Rejected => {
            eprintln!("sai: Interrupted.");
            Ok(ExitCode::from(code))
        }
    }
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
            eprintln!("sai: Waiting for the end of standard input. Add < /dev/null if there is none.");
        }
    });
    let mut bytes = Vec::new();
    std::io::stdin().read_to_end(&mut bytes)?;
    drop(reading);
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
