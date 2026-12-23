use std::fs::{self, File};
use std::io::{BufRead, BufReader, Cursor, Read};
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Context, MAX_BYTES, MAX_LINES, Output, lenient, regular_file, tool};
use crate::message::Part;
use crate::text::resolve;

const MAX_ENTRIES: usize = 500;
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// Enough to recognize images and binary files.
const HEAD_BYTES: u64 = 8000;

#[derive(Deserialize)]
struct Args {
    path: String,
    #[serde(default, deserialize_with = "lenient")]
    offset: Option<u64>,
    #[serde(default, deserialize_with = "lenient")]
    limit: Option<u64>,
}

pub fn definition() -> Value {
    tool(
        "read",
        "Read a text file, an image (png, jpg, gif, webp), or the entries of a folder. Use this instead of cat, sed, or ls. \
         Text is cut at 2000 lines or 50 KB. Continue a long file with offset.",
        json!({
            "path": { "type": "string", "description": "File path, relative or absolute." },
            "offset": { "type": "integer", "description": "Line to start from. Defaults to 1." },
            "limit": { "type": "integer", "description": "Maximum number of lines." },
        }),
        &["path"],
    )
}

/// The image type from the file's first bytes.
pub fn image_mime(data: &[u8]) -> Option<&'static str> {
    match data {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

pub fn run(args: Value, context: &Context) -> Result<Output> {
    let args: Args = super::parse("read", args)?;
    let path = resolve(&args.path, &context.cwd);
    if path.is_dir() {
        return list(&path);
    }
    regular_file(&path, &args.path)?;
    let mut file = File::open(&path).with_context(|| format!("Cannot read {}", args.path))?;
    let mut head = Vec::new();
    file.by_ref().take(HEAD_BYTES).read_to_end(&mut head)?;
    if let Some(mime) = image_mime(&head) {
        return image(&args.path, mime, head, file);
    }
    if head.contains(&0) {
        bail!("{} is a binary file.", args.path);
    }

    let start = args.offset.unwrap_or(1).max(1) as usize - 1;
    let wanted = args.limit.map_or(MAX_LINES, |limit| (limit.max(1) as usize).min(MAX_LINES));
    let mut reader = BufReader::new(Cursor::new(head).chain(file));
    let (mut kept, mut bytes, mut total, mut line): (Vec<String>, usize, usize, Vec<u8>) = Default::default();
    let mut full = false;
    // A line that is too long to show is skipped without loading all of it.
    while reader.by_ref().take(MAX_BYTES as u64 + 1).read_until(b'\n', &mut line)? > 0 {
        if !line.ends_with(b"\n") {
            reader.skip_until(b'\n')?;
        }
        if total >= start && !full {
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end_matches(['\n', '\r']);
            bytes += text.len() + 1;
            full = bytes > MAX_BYTES || kept.len() == wanted;
            if !full {
                kept.push(text.to_string());
            }
        }
        total += 1;
        line.clear();
    }

    if total == 0 {
        return Ok(Output::text("(empty file)"));
    }
    if start >= total {
        bail!("Offset {} is beyond the end of {} ({total} lines).", start + 1, args.path);
    }
    if kept.is_empty() {
        let line = start + 1;
        bail!("Line {line} of {} is longer than 50 KB. Use bash: sed -n '{line}p' {} | head -c 50000", args.path, args.path);
    }
    let end = start + kept.len();
    let mut out = kept.join("\n");
    if end < total {
        out.push_str(&format!("\n\n[Lines {}-{end} of {total}. Continue with offset={}.]", start + 1, end + 1));
    }
    Ok(Output::text(out))
}

fn image(path: &str, mime: &str, mut data: Vec<u8>, file: File) -> Result<Output> {
    file.take(MAX_IMAGE_BYTES).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_IMAGE_BYTES {
        bail!("{path} is larger than 10 MB. Make a smaller copy first.");
    }
    let data = base64::engine::general_purpose::STANDARD.encode(&data);
    Ok(Output::parts(vec![Part::text(format!("Read image {path}")), Part::Image { mime: mime.into(), data }]))
}

fn list(path: &Path) -> Result<Output> {
    let mut names = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let folder = if entry.path().is_dir() { "/" } else { "" };
        names.push(format!("{}{folder}", entry.file_name().to_string_lossy()));
    }
    names.sort_by_key(|name| name.to_lowercase());

    let total = names.len();
    names.truncate(MAX_ENTRIES);
    let mut out = if names.is_empty() { "(empty folder)".into() } else { names.join("\n") };
    if total > MAX_ENTRIES {
        out.push_str(&format!("\n\n[The first {MAX_ENTRIES} of {total} entries. Use find with a pattern to narrow it down.]"));
    }
    Ok(Output::text(out))
}
