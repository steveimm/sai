use std::fs::{self, File};
use std::io::{BufRead, BufReader, Cursor, Read};
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{MAX_BYTES, MAX_LINES, Output, given, regular_file, tool};
use crate::llm::message::{MAX_IMAGE_BYTES, Part, image_mime};
use crate::text::{plural, resolve};

/// What the model reads when there is nothing.
pub const EMPTY_FILE: &str = "(empty file)";
pub const EMPTY_FOLDER: &str = "(empty folder)";
const MAX_ENTRIES: usize = 500;
/// Enough to recognize images and binary files.
pub const HEAD_BYTES: u64 = 8000;

#[derive(Deserialize)]
struct Args {
    path: String,
    offset: Option<u64>,
    limit: Option<u64>,
}

pub fn definition() -> Value {
    tool(
        "read",
        "Read a text file, an image (png, jpg, gif, webp), or the entries of a folder. Use this instead of cat, sed, or ls. \
         Text is cut at 2000 lines or 50 KB, and a folder at 500 entries. Continue with offset.",
        json!({
            "path": { "type": "string", "description": "File path, relative or absolute." },
            "offset": { "type": "integer", "description": "Line or entry to start from. Defaults to 1." },
            "limit": { "type": "integer", "description": "Maximum number of lines or entries." },
        }),
        &["path"],
    )
}

pub fn run(args: Value, cwd: &Path) -> Result<Output> {
    let args: Args = super::parse("read", args)?;
    let path = resolve(&args.path, cwd);
    let start = given(args.offset).unwrap_or(1) as usize - 1;
    let wanted = given(args.limit).map_or(MAX_LINES, |limit| (limit as usize).min(MAX_LINES));
    if path.is_dir() {
        return list(&path, &args.path, start, wanted);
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
        return Ok(Output::text(EMPTY_FILE));
    }
    if kept.is_empty() && start < total {
        let line = start + 1;
        let quoted = path.display().to_string().replace('\'', r"'\''");
        bail!("Line {line} of {} is longer than 50 KB. Use bash: sed -n '{line}p' '{quoted}' | head -c 50000", args.path);
    }
    part(&args.path, ["line", "lines"], &kept, start, total)
}

/// The shown part of a file or folder, with a note when more follows.
fn part(name: &str, [one, many]: [&str; 2], shown: &[String], start: usize, total: usize) -> Result<Output> {
    let (end, count) = (start + shown.len(), plural(total, one, many));
    if start >= total {
        bail!("Offset {} is beyond the end of {name} ({count}).", start + 1);
    }

    // The note is a part of its own, because the interface counts the lines of the text.
    let note = (end < total).then(|| Part::text(format!("\n[{}-{end} of {count}. Continue with offset={}.]", start + 1, end + 1)));
    Ok(Output::parts([Part::text(shown.join("\n"))].into_iter().chain(note).collect()))
}

fn image(path: &str, mime: &str, mut data: Vec<u8>, file: File) -> Result<Output> {
    file.take(MAX_IMAGE_BYTES).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_IMAGE_BYTES {
        bail!("{path} is larger than 10 MB. Make a smaller copy first.");
    }
    let data = base64::engine::general_purpose::STANDARD.encode(&data);
    Ok(Output::parts(vec![Part::text(format!("Read image {path}")), Part::Image { mime: mime.into(), data }]))
}

fn list(path: &Path, name: &str, start: usize, wanted: usize) -> Result<Output> {
    let context = || format!("Cannot read {name}");
    let mut names = Vec::new();
    for entry in fs::read_dir(path).with_context(context)? {
        let entry = entry.with_context(context)?;
        let folder = if entry.path().is_dir() { "/" } else { "" };
        names.push(format!("{}{folder}", entry.file_name().to_string_lossy()));
    }
    names.sort_by_key(|name| name.to_lowercase());

    let total = names.len();
    if total == 0 {
        return Ok(Output::text(EMPTY_FOLDER));
    }
    names.drain(..start.min(total));
    names.truncate(wanted.min(MAX_ENTRIES));
    part(name, ["entry", "entries"], &names, start, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_folder_is_read_in_parts() {
        let root = std::env::temp_dir().join(format!("sai-read-{}", std::process::id()));
        for number in 0..502 {
            fs::create_dir_all(root.join(format!("d{number:03}"))).unwrap();
        }
        fs::write(root.join("d000/file"), "one").unwrap();

        let read = |args: Value| run(args, &root).map(|output| crate::llm::message::text_of(&output.content));
        let first = read(json!({ "path": "." })).unwrap();
        assert!(first.starts_with("d000/\nd001/"), "{first}");
        assert!(first.ends_with("d499/\n\n[1-500 of 502 entries. Continue with offset=501.]"), "{first}");
        assert_eq!(read(json!({ "path": ".", "offset": 501 })).unwrap(), "d500/\nd501/");
        let part = read(json!({ "path": ".", "offset": 2, "limit": 1 })).unwrap();
        assert_eq!(part, "d001/\n\n[2-2 of 502 entries. Continue with offset=3.]");

        let error = |path: &str| read(json!({ "path": path, "offset": 600 })).unwrap_err().to_string();
        assert_eq!(error("."), "Offset 600 is beyond the end of . (502 entries).");
        assert_eq!(error("d000/file"), "Offset 600 is beyond the end of d000/file (1 line).");
        fs::remove_dir_all(root).unwrap();
    }
}
