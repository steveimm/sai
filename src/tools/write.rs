use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Change, regular_file, tool};
use crate::diff::diff;
use crate::text::resolve;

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

pub fn plan(mut args: Value, cwd: &Path) -> Result<Change> {
    // Some servers turn text that is valid JSON, such as a package.json, into JSON.
    if let Some(content) = args.get_mut("content").filter(|content| content.is_object() || content.is_array()) {
        *content = serde_json::to_string_pretty(content)?.into();
    }
    let Args { path: name, content } = super::parse("write", args)?;
    // `resolve` would drop the slash.
    if name.ends_with('/') {
        bail!("{name} is a folder. Give the path of a file. Missing folders are created with it.");
    }
    let path = resolve(&name, cwd);
    let mut old = None;
    if path.exists() {
        regular_file(&path, &name)?;
        old = Some(fs::read(&path).with_context(|| format!("Cannot read {name}"))?);
    }
    let diff = diff(&String::from_utf8_lossy(old.as_deref().unwrap_or_default()), &content, 3);
    Ok(Change::new(name, path, old, content, diff))
}
