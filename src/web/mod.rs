mod api;
mod branches;
mod changes;
mod commits;
mod files;
mod git;
mod hidden;
mod journal;
mod language;
mod modes;
mod names;
mod page;
mod pane;
mod patterns;
mod project;
mod projects;
mod pty;
mod remote;
mod search;
mod server;
mod tab;
mod terminals;
mod trash;
#[cfg(test)]
mod types;
mod watch;
mod work;

use std::ffi::OsString;
use std::io::ErrorKind;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use tokio::net::TcpListener;

use crate::print::{show, stopped, warn};
use crate::start;
use crate::web::server::Server;

const HELP: &str = "\
Show sai in the browser, next to the files of this folder

Usage: sai serve [options]

  --port <port>      listen on this port instead of 7240
  --host <address>   listen on this address instead of 127.0.0.1, for other computers
  -h, --help         show this help";

/// After an error such as too many open files, which can pass.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

pub enum Command {
    Serve { host: String, port: u16 },
    Help,
}

/// What follows `sai serve`. None when it is more than options, because the word belongs to a prompt then.
pub fn parse(args: &[OsString]) -> Result<Option<Command>> {
    use lexopt::prelude::*;
    let (mut host, mut port) = ("127.0.0.1".to_string(), 7240);
    let (mut needs_help, mut unknown) = (false, None);
    let mut parser = lexopt::Parser::from_args(args);
    while let Some(arg) = parser.next()? {
        match arg {
            Long("port") => port = parser.value()?.parse()?,
            Long("host") => host = parser.value()?.string()?,
            Short('h') | Long("help") => needs_help = true,
            Value(_) => return Ok(None),
            // It can be an option for a prompt, which follows then.
            other => unknown = unknown.or(Some(other.unexpected())),
        }
    }
    match unknown {
        Some(error) => Err(error.into()),
        None => Ok(Some(if needs_help { Command::Help } else { Command::Serve { host, port } })),
    }
}

pub async fn run(command: Command) -> Result<ExitCode> {
    let Command::Serve { host, port } = command else { return show(HELP).map(|()| ExitCode::SUCCESS) };
    start::watch_panics();
    let folder = start::current_dir()?;
    let server = Arc::new(Server::new(&folder)?);
    let listener = TcpListener::bind((host.as_str(), port)).await.map_err(|error| match error.kind() {
        ErrorKind::AddrInUse => anyhow!("Port {port} is already in use. Choose another one with --port."),
        _ => anyhow!(error).context(format!("Cannot listen on {host}")),
    })?;

    let address = listener.local_addr().context("Cannot read the own address")?;
    let name = if host.contains(':') { format!("[{host}]") } else { host };
    journal::start(&folder, &format!("http://{name}:{}", address.port()), server.token());
    if !address.ip().is_loopback() {
        warn("The connection is not encrypted. Whoever can read it can run commands on this computer.");
    }

    tokio::task::spawn_blocking(hidden::remove_unused);
    let end = tokio::select! {
        () = accept(&listener, &server) => Ok(ExitCode::SUCCESS),
        code = stopped() => Ok(ExitCode::from(code)),
        () = start::panicked() => return Err(anyhow!("A part of sai crashed, so the server has ended.")),
    };
    server.end().await;
    end
}

async fn accept(listener: &TcpListener, server: &Arc<Server>) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => drop(tokio::spawn(server.clone().connect(stream))),
            Err(_) => tokio::time::sleep(ACCEPT_PAUSE).await,
        }
    }
}
