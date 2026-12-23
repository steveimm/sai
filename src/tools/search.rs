use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use regex::RegexBuilder;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{Context, MAX_BYTES, Output, head_lines, lenient, regular_file, tool};
use crate::text::{head_str, resolve};

const MAX_MATCHES: usize = 100;
const MAX_FILES: usize = 1000;
const MAX_LINE: usize = 500;
/// Larger files are data rather than source code.
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;

pub fn grep_definition() -> Value {
    tool(
        "grep",
        "Search file contents with a regular expression. Returns file:line:text, sorted by path. \
         Skips binary files, .git, and files ignored by .gitignore. Shows at most 100 matches.",
        json!({
            "pattern": { "type": "string", "description": "Regular expression (Rust syntax, without lookaround)." },
            "path": { "type": "string", "description": "File or folder to search. Defaults to the working directory." },
            "glob": { "type": "string", "description": "Only files that match, such as *.rs or src/**/*.ts." },
            "ignore_case": { "type": "boolean" },
            "context": { "type": "integer", "description": "Lines to show before and after each match." },
            "limit": { "type": "integer", "description": "Maximum number of matches. Defaults to 100." },
        }),
        &["pattern"],
    )
}

pub fn find_definition() -> Value {
    tool(
        "find",
        "Find files by glob pattern. Returns paths relative to the searched folder, sorted. \
         Skips .git and files ignored by .gitignore. Shows at most 1000 files.",
        json!({
            "pattern": { "type": "string", "description": "Glob such as *.rs, **/test_*.py, or src/**/*.ts." },
            "path": { "type": "string", "description": "Folder to search. Defaults to the working directory." },
        }),
        &["pattern"],
    )
}

#[derive(Deserialize)]
struct GrepArgs {
    pattern: String,
    path: Option<String>,
    glob: Option<String>,
    #[serde(default)]
    ignore_case: bool,
    #[serde(default, deserialize_with = "lenient")]
    context: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    limit: Option<u64>,
}

#[derive(Deserialize)]
struct FindArgs {
    pattern: String,
    path: Option<String>,
}

/// Files below a folder in sorted order, with an optional glob.
fn walk(root: &Path, glob: Option<&str>) -> Result<impl Iterator<Item = PathBuf>> {
    let mut globs = OverrideBuilder::new(root);
    if let Some(glob) = glob {
        // A leading ./ never matches.
        let (not, rest) = glob.strip_prefix('!').map_or(("", glob), |rest| ("!", rest));
        globs.add(&format!("{not}{}", rest.trim_start_matches("./"))).with_context(|| format!("Invalid glob: {glob}"))?;
    }
    let globs = globs.build()?;
    let in_repository = root.ancestors().any(|folder| folder.join(".git").exists());
    let mut builder = WalkBuilder::new(root);
    builder.hidden(false).require_git(in_repository).sort_by_file_name(|a, b| a.cmp(b));
    // As overrides of the walker, the globs would also bring back ignored files.
    builder.filter_entry(move |entry| {
        let is_folder = entry.file_type().is_some_and(|kind| kind.is_dir());
        entry.file_name() != ".git" && !globs.matched(entry.path(), is_folder).is_ignore()
    });
    let files = builder.build().flatten().filter(|entry| entry.file_type().is_some_and(|kind| !kind.is_dir()));
    Ok(files.map(|entry| entry.into_path()))
}

fn relative(path: &Path, root: &Path) -> String {
    let shown = path.strip_prefix(root).ok().filter(|rest| !rest.as_os_str().is_empty()).unwrap_or(path);
    shown.display().to_string()
}

/// Runs a search outside the async runtime, which also keeps it cancellable.
async fn blocking(cancel: &CancellationToken, search: impl FnOnce(CancellationToken) -> Result<Output> + Send + 'static) -> Result<Output> {
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || search(cancel)).await?
}

pub async fn grep(args: Value, context: &Context) -> Result<Output> {
    let args: GrepArgs = super::parse("grep", args)?;
    let cwd = context.cwd.clone();
    blocking(&context.cancel, move |cancel| {
        let pattern = RegexBuilder::new(&args.pattern).case_insensitive(args.ignore_case).build().context("Invalid pattern")?;
        let root = resolve(args.path.as_deref().unwrap_or("."), &cwd);
        if !root.exists() {
            bail!("{} does not exist.", root.display());
        }
        let limit = args.limit.unwrap_or(MAX_MATCHES as u64).clamp(1, 1000) as usize;
        let around = args.context.unwrap_or(0).min(20) as usize;

        let mut rows: Vec<String> = Vec::new();
        let mut matches = 0;
        let mut more = false;
        'files: for path in walk(&root, args.glob.as_deref())? {
            if cancel.is_cancelled() {
                bail!("The search was interrupted.");
            }
            if !regular_file(&path, "").is_ok_and(|metadata| metadata.len() <= MAX_FILE_BYTES) {
                continue;
            }
            let Ok(data) = std::fs::read(&path) else { continue };
            if data.iter().take(8000).any(|&byte| byte == 0) {
                continue;
            }

            let text = String::from_utf8_lossy(&data);
            let lines: Vec<&str> = text.lines().collect();
            let name = relative(&path, &cwd);
            let mut shown = 0;
            for (index, _) in lines.iter().enumerate().filter(|(_, line)| pattern.is_match(line)) {
                if matches == limit {
                    more = true;
                    break 'files;
                }
                matches += 1;
                let start = index.saturating_sub(around).max(shown);
                let end = (index + around + 1).min(lines.len());
                if around > 0 && start > shown && !rows.is_empty() {
                    rows.push("--".into());
                }
                for (number, line) in lines.iter().enumerate().take(end).skip(start) {
                    let mark = if pattern.is_match(line) { ':' } else { '-' };
                    let cut = head_str(line, MAX_LINE);
                    let dots = if cut.len() < line.len() { "…" } else { "" };
                    rows.push(format!("{name}{mark}{}{mark}{cut}{dots}", number + 1));
                }
                shown = end;
            }
        }
        if rows.is_empty() {
            return Ok(Output::text("No matches."));
        }

        let lines: Vec<&str> = rows.iter().map(String::as_str).collect();
        let kept = head_lines(&lines, usize::MAX, MAX_BYTES);
        let mut out = rows[..kept].join("\n");
        if more || kept < rows.len() {
            out.push_str("\n\n[More matches were left out. Narrow the pattern, path, or glob.]");
        }
        Ok(Output::text(out))
    })
    .await
}

pub async fn find(args: Value, context: &Context) -> Result<Output> {
    let args: FindArgs = super::parse("find", args)?;
    let cwd = context.cwd.clone();
    blocking(&context.cancel, move |cancel| {
        let root = resolve(args.path.as_deref().unwrap_or("."), &cwd);
        if !root.is_dir() {
            bail!("{} is not a folder.", root.display());
        }
        let mut paths = Vec::new();
        for path in walk(&root, Some(&args.pattern))? {
            if cancel.is_cancelled() {
                bail!("The search was interrupted.");
            }
            if paths.len() == MAX_FILES {
                paths.push("\n[More files were left out. Narrow the pattern or path.]".into());
                break;
            }
            paths.push(relative(&path, &root));
        }
        Ok(Output::text(if paths.is_empty() { "No files found.".into() } else { paths.join("\n") }))
    })
    .await
}
