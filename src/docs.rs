use std::collections::BTreeMap;
use std::fs;
use std::io::Result;
use std::path::{Path, PathBuf};

use crate::config::{Config, State, sai_dir};
use crate::files::{create_private_dir, replace_file};
use crate::text;

/// The documentation of this version. In each guide, the line below the title says what it is about.
const GUIDES: [(&str, &str); 11] = [
    ("configuration.md", include_str!("../docs/configuration.md")),
    ("models.md", include_str!("../docs/models.md")),
    ("mcp.md", include_str!("../docs/mcp.md")),
    ("skills.md", include_str!("../docs/skills.md")),
    ("memory.md", include_str!("../docs/memory.md")),
    ("permissions.md", include_str!("../docs/permissions.md")),
    ("interface.md", include_str!("../docs/interface.md")),
    ("web.md", include_str!("../docs/web.md")),
    ("sessions.md", include_str!("../docs/sessions.md")),
    ("tools.md", include_str!("../docs/tools.md")),
    ("scripts.md", include_str!("../docs/scripts.md")),
];
const OTHERS: [(&str, &str); 2] =
    [("config.example.toml", include_str!("../docs/config.example.toml")), ("CHANGELOG.md", include_str!("../CHANGELOG.md"))];
/// The skills that come with sai.
const SKILLS: [(&str, &str); 2] = [
    ("coding", include_str!("../skills/coding/SKILL.md")),
    ("subagent-orchestrate", include_str!("../skills/subagent-orchestrate/SKILL.md")),
];

fn folder() -> PathBuf {
    sai_dir().join("docs")
}

/// Puts the documentation where the agent can read it. Files of this version are left alone.
pub fn install() -> Result<()> {
    write(&folder())
}

/// Puts the skills of this version into the folder with the user's own.
pub fn install_skills(state: &mut State) -> anyhow::Result<()> {
    if write_skills(&sai_dir().join("skills"), &mut state.skills)? {
        State::update(|saved| saved.skills = state.skills.clone())?;
    }
    Ok(())
}

/// `installed` has a hash of what was written last, so that a skill that the user has changed or deleted stays like that.
/// Returns whether it has changed.
fn write_skills(folder: &Path, installed: &mut BTreeMap<String, String>) -> Result<bool> {
    let mut is_changed = false;
    for (name, text) in SKILLS {
        let last = installed.insert(name.into(), hash(text.as_bytes()));
        if last.as_ref() == installed.get(name) {
            continue;
        }
        is_changed = true;

        let path = folder.join(name).join("SKILL.md");
        if fs::read(&path).ok().map(|text| hash(&text)) == last {
            create_private_dir(path.parent().unwrap_or(folder))?;
            // Half a file would count as one that the user has changed.
            replace_file(&path, text)?;
        }
    }
    Ok(is_changed)
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", text::hash(text::NO_HASH, bytes))
}

/// Whether this is the text of a skill that comes with sai.
pub fn is_shipped(skill: &str) -> bool {
    SKILLS.iter().any(|(_, text)| *text == skill)
}

/// Whether a skill with this name comes with sai, also when the user has changed it.
pub fn has_skill(name: &str) -> bool {
    SKILLS.iter().any(|(shipped, _)| *shipped == name)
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
/// It does not name the version, or a saved session would get all instructions again after each update.
pub fn section() -> String {
    let guide = |(name, text): (&str, &str)| format!("- {name}: {}", text.lines().nth(2).unwrap_or_default());
    format!(
        "# Questions about sai\n\
         The documentation of sai is in {}, and the user's config is {}. \
         MCP servers are in {} for the user and in .sai/mcp.json for a project. \
         When the user asks about sai or wants to change its setup, read the files that fit before you answer or change anything.\n{}\n\
         - config.example.toml: Every option of config.toml. CHANGELOG.md: What each version changed.",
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
    fn a_skill_that_the_user_has_changed_or_deleted_stays_like_that() {
        let folder = std::env::temp_dir().join(format!("sai-skills-{}", std::process::id()));
        let path = folder.join("coding/SKILL.md");
        let (mut installed, text) = (BTreeMap::new(), SKILLS[0].1);
        let read = || fs::read_to_string(&path).ok();
        assert!(write_skills(&folder, &mut installed).unwrap() && read().as_deref() == Some(text));
        assert!(!write_skills(&folder, &mut installed).unwrap());

        // Another version of sai has written it.
        let old = BTreeMap::from([("coding".to_string(), hash(b"old"))]);
        fs::write(&path, "old").unwrap();
        write_skills(&folder, &mut old.clone()).unwrap();
        assert_eq!(read().as_deref(), Some(text));

        fs::write(&path, "mine").unwrap();
        write_skills(&folder, &mut old.clone()).unwrap();
        write_skills(&folder, &mut BTreeMap::new()).unwrap();
        assert_eq!(read().as_deref(), Some("mine"));

        fs::remove_file(&path).unwrap();
        write_skills(&folder, &mut old.clone()).unwrap();
        assert_eq!(read(), None);
        fs::remove_dir_all(folder).unwrap();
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
