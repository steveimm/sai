use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::config::sai_dir;
use crate::files::create_private_dir;
use crate::tui::composer::HISTORY_LIMIT;

/// How much of the end of the file is read.
const READ_BYTES: u64 = 1024 * 1024;
const MAX_TEXT: usize = 64 * 1024;

#[derive(Serialize, Deserialize)]
struct Entry {
    cwd: PathBuf,
    text: String,
}

fn file() -> PathBuf {
    sai_dir().join("history.jsonl")
}

/// What the user typed in a folder, oldest first.
pub fn load(cwd: &Path) -> Vec<String> {
    read(&file(), cwd).unwrap_or_default()
}

/// Keeps a text for later sessions. Losing one is no reason to disturb the user.
pub fn add(cwd: &Path, text: &str) {
    // A space in front stays, because it makes a message of a text that starts with `/` or `!`.
    let text = text.trim_end();
    if !text.is_empty() && text.len() <= MAX_TEXT {
        let _ = append(&file(), &Entry { cwd: cwd.into(), text: text.into() });
    }
}

fn read(path: &Path, cwd: &Path) -> Result<Vec<String>> {
    let mut file = File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(READ_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;

    // The first line can be cut. Like every damaged line, it is skipped.
    let entries = data.rsplit(|&byte| byte == b'\n').filter_map(|line| serde_json::from_slice::<Entry>(line).ok());
    let mut texts: Vec<String> = Vec::new();
    for entry in entries.filter(|entry| entry.cwd == cwd) {
        if texts.len() == HISTORY_LIMIT {
            break;
        }
        if !texts.contains(&entry.text) {
            texts.push(entry.text);
        }
    }
    texts.reverse();
    Ok(texts)
}

fn append(path: &Path, entry: &Entry) -> Result<()> {
    // The line break comes first, because a full disk can have left half a line.
    let mut line = vec![b'\n'];
    serde_json::to_writer(&mut line, entry)?;
    path.parent().map_or(Ok(()), create_private_dir)?;
    // One write for each line, so that several windows can use the file.
    Ok(File::options().append(true).create(true).mode(0o600).open(path)?.write_all(&line)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_file_is_read_from_its_end_for_one_folder() {
        let path = std::env::temp_dir().join(format!("sai-history-{}.jsonl", std::process::id()));
        let line = |cwd: &str, text: &str| serde_json::to_string(&Entry { cwd: cwd.into(), text: text.into() }).unwrap() + "\n";
        let long = "x".repeat(READ_BYTES as usize);
        let lines =
            [line("/a", "too old"), line("/a", &long), line("/a", "one\ntwo"), line("/b", "other"), "{\n".into(), line("/a", "last")];
        std::fs::write(&path, lines.concat()).unwrap();

        assert_eq!(read(&path, Path::new("/a")).unwrap(), ["one\ntwo", "last"]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn half_a_line_does_not_damage_the_next_one() {
        let path = std::env::temp_dir().join(format!("sai-half-history-{}.jsonl", std::process::id()));
        std::fs::write(&path, "\n{\"cwd\":\"/a").unwrap();
        for text in ["one", "two"] {
            append(&path, &Entry { cwd: "/a".into(), text: text.into() }).unwrap();
        }

        assert_eq!(read(&path, Path::new("/a")).unwrap(), ["one", "two"]);
        std::fs::remove_file(path).unwrap();
    }
}
