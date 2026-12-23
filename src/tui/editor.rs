use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::text::new_id;

/// Opens a text in the user's editor, as a private temporary file, and returns it as it was saved.
pub fn edit(text: &str) -> Result<String> {
    let editor = ["VISUAL", "EDITOR"].iter().find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()));
    let editor = editor.unwrap_or_else(|| "vi".into());

    let path = std::env::temp_dir().join(format!("sai-{}.md", new_id()));
    let mut file = File::options().write(true).create_new(true).mode(0o600).open(&path).context("Cannot create a temporary file")?;
    file.write_all(text.as_bytes())?;
    drop(file);

    // The variable can contain arguments, as in `code --wait`.
    let status = Command::new("sh").args(["-c", &format!("{editor} \"$1\""), "sh"]).arg(&path).status();
    let edited = fs::read_to_string(&path);
    let _ = fs::remove_file(&path);
    if !status.with_context(|| format!("Cannot start {editor}"))?.success() {
        bail!("{editor} failed, so the input is unchanged.");
    }
    edited.context("Cannot read the edited text")
}
