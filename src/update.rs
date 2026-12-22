use std::process::{Command, ExitCode};

use anyhow::{Context, Result};

/// The same script installs and updates, so there is one way to check and replace the program.
const SCRIPT: &str = include_str!("../install.sh");

pub fn run() -> Result<ExitCode> {
    let program = std::env::current_exe().and_then(|path| path.canonicalize()).context("Cannot find the installed program")?;
    let folder = program.parent().context("Cannot find the folder of the installed program")?;
    let status = Command::new("sh")
        .args(["-c", SCRIPT])
        .env("SAI_CURRENT", env!("CARGO_PKG_VERSION"))
        .env("SAI_INSTALL_DIR", folder)
        .status()
        .context("Cannot run the update")?;
    Ok(if status.success() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}
