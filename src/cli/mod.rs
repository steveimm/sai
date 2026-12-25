mod installed;
pub mod mcp;
pub mod skill;
mod source;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use unicode_width::UnicodeWidthStr;

use crate::config::{State, agent_paths, sai_dir};
use crate::start;
use crate::text::{single_line, without_period};

/// What can follow `sai mcp` and `sai skill`.
const COMMANDS: [&str; 6] = ["install", "update", "remove", "list", "-h", "--help"];
/// What makes a sai that runs use a change.
const RELOAD: &str = "Run /reload in an open sai.";

/// Whether this follows `sai mcp` or `sai skill`. With anything else, the word belongs to a prompt.
pub fn is_command(args: &[OsString]) -> bool {
    args.first().is_none_or(|first| COMMANDS.iter().any(|command| first == command))
}

/// What the user has turned off counts here as it does when sai starts.
fn state() -> State {
    State::load().unwrap_or_else(|_| State::cautious())
}

/// Whose files a command changes: those of the user, or those of the project in the working directory.
struct Scope {
    cwd: PathBuf,
    folder: PathBuf,
    is_project: bool,
}

impl Scope {
    fn new(is_project: bool) -> Result<Self> {
        let cwd = start::current_dir()?;
        let folder = if is_project { cwd.join(".sai") } else { sai_dir() };
        if !agent_paths("", &cwd).contains(&folder) {
            bail!("sai does not use a .sai in this folder, because it is your home folder or a shared one such as /tmp");
        }
        Ok(Self { is_project: is_project && folder != sai_dir(), cwd, folder })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    /// How to change what was found in the other of the two folders.
    fn hint(&self, path: &Path) -> &'static str {
        match self.is_project {
            false if path.starts_with(self.cwd.join(".sai")) => ". Add --project to change it there.",
            true if path.starts_with(sai_dir()) => ". Leave out --project to change it there.",
            _ => "",
        }
    }
}

/// Whether two paths lead to the same place, because folders can be links to each other.
fn is_same(one: &Path, other: &Path) -> bool {
    one.canonicalize().ok() == other.canonicalize().ok()
}

/// Lines with columns of the same width.
fn table(rows: &[Vec<String>]) -> String {
    let width = |column: usize| rows.iter().filter_map(|row| row.get(column)).map(|cell| cell.width()).max().unwrap_or(0);
    let widths: Vec<usize> = (0..rows.iter().map(Vec::len).max().unwrap_or(0)).map(width).collect();
    let line = |row: &Vec<String>| {
        let cells = row.iter().zip(&widths).map(|(cell, width)| format!("{cell}{}", " ".repeat(width - cell.width() + 2)));
        cells.collect::<String>().trim_end().to_string()
    };
    rows.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// The last column of a list, such as the state of a server. Empty ones are left out.
fn facts(facts: &[&str]) -> String {
    facts.iter().filter(|fact| !fact.is_empty()).copied().collect::<Vec<_>>().join(" · ")
}

/// Why something cannot be used, for a list.
fn reason(text: &str) -> String {
    without_period(&single_line(text)).into()
}

/// What sai uses, and below it what it cannot use with the reason.
fn overview(usable: &[Vec<String>], unusable: &[Vec<String>], problem: &str) -> String {
    let unusable = if unusable.is_empty() { String::new() } else { format!("{problem}:\n{}", table(unusable)) };
    [table(usable), unusable].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
}
