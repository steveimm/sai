use std::fs;
use std::io::Result;
use std::path::{Path, PathBuf};

use crate::config::{Config, create_private_dir, sai_dir};

/// The documentation of this version. In each guide, the line below the title says what it is about.
const GUIDES: [(&str, &str); 9] = [
    ("configuration.md", include_str!("../docs/configuration.md")),
    ("models.md", include_str!("../docs/models.md")),
    ("mcp.md", include_str!("../docs/mcp.md")),
    ("skills.md", include_str!("../docs/skills.md")),
    ("permissions.md", include_str!("../docs/permissions.md")),
    ("interface.md", include_str!("../docs/interface.md")),
    ("sessions.md", include_str!("../docs/sessions.md")),
    ("tools.md", include_str!("../docs/tools.md")),
    ("scripts.md", include_str!("../docs/scripts.md")),
];
const OTHERS: [(&str, &str); 3] = [
    ("config.example.toml", include_str!("../docs/config.example.toml")),
    ("CHANGELOG.md", include_str!("../CHANGELOG.md")),
    ("skills/coding/SKILL.md", include_str!("../docs/skills/coding/SKILL.md")),
];

fn folder() -> PathBuf {
    sai_dir().join("docs")
}

/// The skills that ship with sai.
pub fn skills() -> PathBuf {
    folder().join("skills")
}

/// Puts the documentation and the skills where the agent can read them. Files of this version are left alone.
pub fn install() -> Result<()> {
    write(&folder())
}

fn write(folder: &Path) -> Result<()> {
    for (name, text) in GUIDES.into_iter().chain(OTHERS) {
        let path = folder.join(name);
        create_private_dir(path.parent().unwrap_or(folder))?;
        if fs::read(&path).ok().as_deref() != Some(text.as_bytes()) {
            fs::write(path, text)?;
        }
    }
    Ok(())
}

/// Tells the model where to look when the user asks about sai.
pub fn section() -> String {
    let guide = |(name, text): (&str, &str)| format!("- {name}: {}", text.lines().nth(2).unwrap_or_default());
    format!(
        "# Questions about sai\n\
         You are sai {}. Its documentation is in {}, and the user's config is {}. \
         MCP servers are in {} for the user and in .sai/mcp.json for a project. \
         When the user asks about sai or wants to change its setup, read the files that fit before you answer or change anything.\n{}\n\
         - config.example.toml: Every option of config.toml. CHANGELOG.md: What each version changed.",
        env!("CARGO_PKG_VERSION"),
        folder().display(),
        Config::path().display(),
        sai_dir().join("mcp.json").display(),
        GUIDES.map(guide).join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_of_another_version_are_replaced() {
        let folder = std::env::temp_dir().join(format!("sai-docs-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("mcp.md"), "old").unwrap();
        write(&folder).unwrap();
        for (name, text) in GUIDES.into_iter().chain(OTHERS) {
            assert_eq!(fs::read_to_string(folder.join(name)).unwrap(), text);
        }
        fs::remove_dir_all(folder).unwrap();

        for (name, text) in GUIDES {
            assert!(text.starts_with("# ") && text.lines().nth(2).is_some_and(|line| line.ends_with('.')), "{name}");
        }
    }

    #[test]
    fn links_between_the_guides_work() {
        let link = regex::Regex::new(r"\]\(([^):]+)\)").unwrap();
        for (name, text) in GUIDES {
            for target in link.captures_iter(text).map(|found| found[1].to_string()) {
                assert!(GUIDES.iter().any(|(guide, _)| *guide == target), "{name} links to {target}");
            }
        }
    }
}
