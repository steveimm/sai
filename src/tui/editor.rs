use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::files::{TemporaryFile, read_text};

/// Opens a text in the user's editor, as a private temporary file, and returns it as it was saved.
pub fn edit(text: &str) -> Result<String> {
    let editor = ["VISUAL", "EDITOR"].iter().find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()));
    edit_with(&editor.unwrap_or_else(|| "vi".into()), text)
}

fn edit_with(editor: &str, text: &str) -> Result<String> {
    let file = TemporaryFile::new(text).context("Cannot write a temporary file")?;

    // The variable can contain arguments, as in `code --wait`.
    let status = Command::new("sh").args(["-c", &format!("{editor} \"$1\""), "sh"]).arg(file.path()).status();
    let status = status.with_context(|| format!("Cannot start {editor}"))?;
    let edited = read_text(file.path()).context("Cannot read the edited text")?;
    // After any mistake, `vi` of macOS ends with an error although it saved the text.
    if !status.success() && edited == text {
        bail!("{editor} failed, so the input is unchanged.");
    }
    Ok(edited)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_text_is_never_lost() {
        assert_eq!(edit_with("printf 'caf\\351' >", "draft").unwrap(), "caf\u{fffd}");
        assert_eq!(edit_with("f() { echo long > \"$1\"; return 1; }; f", "draft").unwrap(), "long\n");
        assert!(edit_with("false", "draft").is_err());
    }
}
