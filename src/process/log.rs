use std::fs::File;
use std::io::{Read, Result, Seek, SeekFrom};
use std::path::Path;

use crate::files::create_private_dir;
use crate::text::{clean, new_id, tail_str};

/// How much of the log of a program its error contains.
const MAX_SHOWN: usize = 500;
/// More than that, because colors and other sequences are left out.
const MAX_READ: u64 = 16 << 10;

/// A new file to write to and to read from. It replaces the old one, to which the program of another sai may still write.
pub fn create(path: &Path) -> Result<(File, File)> {
    path.parent().map_or(Ok(()), create_private_dir)?;
    let own = path.with_extension(new_id());
    let files = (File::create(&own)?, File::open(&own)?);
    std::fs::rename(own, path)?;
    Ok(files)
}

/// The end of what a program has printed, which mostly says why it ended.
pub fn end_of(mut printed: File) -> String {
    let length = printed.metadata().map_or(0, |file| file.len());
    let mut bytes = Vec::new();
    let _ = printed.seek(SeekFrom::Start(length.saturating_sub(MAX_READ))).and_then(|_| printed.read_to_end(&mut bytes));
    let printed = clean(&String::from_utf8_lossy(&bytes));
    let printed = printed.trim();
    let tail = tail_str(printed, MAX_SHOWN);
    tail.split_once('\n').filter(|_| tail.len() < printed.len()).map_or(tail, |(_, rest)| rest).to_string()
}
