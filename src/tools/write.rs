use std::fs;

use anyhow::{Context as _, Result};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Context, Output, tool};
use crate::text::resolve;
use crate::tui::diff::diff;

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

pub fn run(args: Value, context: &Context) -> Result<Output> {
    let args: Args = super::parse("write", args)?;
    let path = resolve(&args.path, &context.cwd);
    let old = fs::read(&path).ok().map(|data| String::from_utf8_lossy(&data).into_owned());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("Cannot create the folder of {}", args.path))?;
    }
    fs::write(&path, &args.content).with_context(|| format!("Cannot write {}", args.path))?;

    let text = format!("{} {} ({} lines).", if old.is_some() { "Replaced" } else { "Created" }, args.path, args.content.lines().count());
    let old = old.unwrap_or_default();
    let small = old.len() + args.content.len() <= MAX_DIFF_BYTES;
    Ok(Output { diff: if small { diff(&old, &args.content, 3) } else { Vec::new() }, ..Output::text(text) })
}
