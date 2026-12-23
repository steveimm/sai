use std::io::{IsTerminal, Read};
use std::process::ExitCode;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::signal::unix::{SignalKind, signal};

use crate::Options;
use crate::agent::{Event, Outcome};
use crate::message::Part;
use crate::{prompt, start};

const INPUT_NOTICE: Duration = Duration::from_secs(2);

/// Answers one prompt on standard output. Warnings go to standard error.
pub async fn run(options: Options) -> Result<ExitCode> {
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
    let choice = start::choose(&shared, asked, &session).filter(|choice| asked.is_none_or(|name| choice.model.name() == name));
    let Some(choice) = choice else { return Err(start::no_model(&shared, asked, &failed)) };

    if asked.is_none()
        && let Some(lost) = start::lost_model(&session, &choice.model)
    {
        eprintln!("sai: {lost}");
    }

    for text in prompt::context_files(&session.cwd).1 {
        eprintln!("sai: {text}");
    }
    let (skills, _) = prompt::skills(&shared.config, &session.cwd);
    let prompt = prompt::expand_skill(&prompt, &skills)?.unwrap_or_else(|| prompt.trim().into());
    let agent = start::agent(&shared, session, Some(choice));
    agent.submit(vec![Part::text(prompt)]);
    let driver = tokio::spawn(agent.clone().drive());
    let mut outcome = None;
    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminate = signal(SignalKind::terminate())?;
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Some((_, Event::Warning(text))) => eprintln!("sai: {text}"),
                Some((_, Event::Retry { attempt, error, .. })) => eprintln!("sai: {error} Retry {attempt}."),
                Some((id, Event::RunEnded { outcome: ended })) if id == agent.id => {
                    // The answers of subagents start another run, unless this one failed.
                    let is_done = matches!(ended, Outcome::Done | Outcome::Cut);
                    outcome = Some(ended);
                    if !is_done {
                        break;
                    }
                }
                Some((_, Event::Idle)) if outcome.is_some() => break,
                Some(_) => {}
                None => break,
            },
            _ = async { tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = hangup.recv() => {}, _ = terminate.recv() => {} } } => {
                outcome = Some(Outcome::Interrupted);
                break;
            }
        }
    }
    let answer = agent.final_answer();
    agent.close();
    driver.await?;
    shared.mcp.close().await;

    match outcome.unwrap_or(Outcome::Interrupted) {
        Outcome::Done => {
            println!("{}", answer.context("The model gave no answer.")?);
            Ok(ExitCode::SUCCESS)
        }
        Outcome::Cut => {
            println!("{}", answer.unwrap_or_default());
            bail!("The answer was cut by the output limit.")
        }
        Outcome::Failed(error) => bail!(error),
        Outcome::Interrupted | Outcome::Rejected => bail!("Interrupted."),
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
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text)?;
    drop(reading);
    Ok(text)
}
