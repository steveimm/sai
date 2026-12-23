use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Change, Context, Output, regular_file, tool};
use crate::diff::diff;
use crate::text::{plural, resolve};

/// Larger files are written without showing what changed.
const MAX_DIFF_BYTES: usize = 512 * 1024;

#[derive(Deserialize)]
struct Args {
    path: String,
    content: String,
}

pub fn definition() -> Value {
    tool(
        "write",
        "Create a file or replace its whole content. Missing folders are created. Use edit to change part of a file.",
        json!({
            "path": { "type": "string", "description": "File path, relative or absolute." },
            "content": { "type": "string", "description": "The complete file content." },
        }),
        &["path", "content"],
    )
}

pub(super) fn plan(args: Value, cwd: &Path) -> Result<Change> {
    let Args { path: name, content } = super::parse("write", args)?;
    let path = resolve(&name, cwd);
    if path.exists() {
        regular_file(&path, &name)?;
    }
    let old = fs::read(&path).ok().map(|data| String::from_utf8_lossy(&data).into_owned());
    let is_new = old.is_none();
    let old = old.unwrap_or_default();
    let is_small = old.len() + content.len() <= MAX_DIFF_BYTES;
    let diff = if is_small { diff(&old, &content, 3) } else { Vec::new() };
    Ok(Change { name, path, content, is_new, diff })
}

pub fn run(args: Value, context: &Context) -> Result<Output> {
    let _lock = context.agent.shared.files.lock().unwrap();
    let Change { name, path, content, is_new, diff } = plan(args, &context.cwd)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("Cannot create the folder of {name}"))?;
    }
    fs::write(&path, &content).with_context(|| format!("Cannot write {name}"))?;
    let verb = if is_new { "Created" } else { "Replaced" };
    Ok(Output { diff, ..Output::text(format!("{verb} {name} ({}).", plural(content.lines().count(), "line", "lines"))) })
}
