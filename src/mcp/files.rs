use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::config::{agent_paths, sai_dir};
use crate::text::{display_path, home, read_text};

const FILE: &str = "mcp.json";

/// How to reach a server. Unknown fields are ignored, because other programs read these files too.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, expecting = "an object")]
pub struct Settings {
    /// The transport, which follows from `command` or `url`. Some servers document one that sai does not have.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    /// Only these tools are given to the model. Empty means all of them.
    pub tools: Vec<String>,
    pub disabled: bool,
}

/// An entry of an `mcp.json` file, or a file that cannot be used.
#[derive(Debug, Clone, PartialEq)]
pub struct Definition {
    /// None for a whole file.
    pub name: Option<String>,
    pub file: PathBuf,
    /// The project that the file belongs to. None for the user's own files.
    pub project: Option<PathBuf>,
    /// The error says what is wrong with the entry or the file.
    pub settings: Result<Settings, String>,
}

impl Definition {
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| display_path(&self.file))
    }
}

/// The servers for a folder, sorted by name, then the files that cannot be used. The nearest file that has a name wins.
pub fn read(cwd: &Path) -> Vec<Definition> {
    collect(agent_paths(FILE, cwd))
}

fn collect(files: Vec<PathBuf>) -> Vec<Definition> {
    let own: Vec<PathBuf> = [sai_dir(), home().join(".agents")].iter().filter_map(|folder| folder.canonicalize().ok()).collect();
    let mut servers: BTreeMap<String, Definition> = BTreeMap::new();
    let mut damaged = Vec::new();
    // Folders can be links to each other, and the home folder can be a parent of the project.
    let mut seen = HashSet::new();
    for file in files.into_iter().filter(|file| file.canonicalize().is_ok_and(|path| seen.insert(path))) {
        let folder = file.parent().unwrap_or(Path::new("/"));
        let is_own = folder.canonicalize().is_ok_and(|folder| own.contains(&folder));
        let project = folder.parent().filter(|_| !is_own).map(PathBuf::from);
        let define = |name, settings: Result<Settings>| {
            let settings = settings.map_err(|error| format!("{error:#}"));
            Definition { name, file: file.clone(), project: project.clone(), settings }
        };
        match entries(&file) {
            Ok(entries) => {
                for (name, entry) in entries {
                    servers.entry(name.clone()).or_insert_with(|| define(Some(name), settings(entry)));
                }
            }
            Err(error) => damaged.push(define(None, Err(error))),
        }
    }
    servers.into_values().chain(damaged).collect()
}

fn entries(file: &Path) -> Result<Map<String, Value>> {
    let text = read_text(file).context("The file cannot be read")?;
    let mut content: Value = serde_json::from_str(&text).context("The file is not valid JSON")?;
    match content.get_mut("mcpServers").map(Value::take) {
        Some(Value::Object(entries)) => Ok(entries),
        _ => bail!("The file has no object named mcpServers."),
    }
}

fn settings(entry: Value) -> Result<Settings> {
    let settings: Settings = serde_json::from_value(entry).context("Its entry is wrong")?;
    // An entry that only says `disabled` turns off a server of a file further away.
    if settings.disabled {
        return Ok(settings);
    }
    if settings.kind.as_deref() == Some("sse") {
        bail!("The transport sse is not supported. Use the address for Streamable HTTP if the server has one.");
    }
    if settings.command.is_some() == settings.url.is_some() {
        bail!("Its entry needs either command or url.");
    }
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn the_nearest_entry_wins_and_damaged_ones_do_not_hide_the_others() {
        let root = std::env::temp_dir().join(format!("sai-mcp-{}", std::process::id()));
        let write = |folder: &str, text: &str| {
            fs::create_dir_all(root.join(folder)).unwrap();
            fs::write(root.join(folder).join(FILE), text).unwrap();
            root.join(folder).join(FILE)
        };
        let files = vec![
            write(
                "near/.sai",
                r#"{ "mcpServers": { "both": { "command": "near" }, "off": { "disabled": true }, "old": { "url": "http://a", "type": "sse" } } }"#,
            ),
            root.join("near/.agents/mcp.json"),
            write("damaged", r#"{ "mcpServers": { "lost": { "command": "x" }, } }"#),
            write(
                "far/.agents",
                r#"{ "inputs": [], "mcpServers": {
                    "both": { "command": "far" }, "off": { "command": "far" },
                    "wrong": { "command": "x", "args": "-y" }, "neither": {},
                    "web": { "type": "http", "url": "http://b", "timeout": 5 }
                } }"#,
            ),
        ];
        let twice = [files.clone(), files].concat();
        let found = collect(twice);
        fs::remove_dir_all(&root).unwrap();

        let labels: Vec<Option<&str>> = found.iter().map(|definition| definition.name.as_deref()).collect();
        assert_eq!(labels, [Some("both"), Some("neither"), Some("off"), Some("old"), Some("web"), Some("wrong"), None]);
        assert_eq!(found[0].settings.as_ref().unwrap().command.as_deref(), Some("near"));
        assert_eq!(found[0].project, Some(root.join("near")));
        assert!(found[2].settings.as_ref().unwrap().disabled && found[4].settings.is_ok());
        for (index, reason) in
            [(1, "either command or url"), (3, "sse is not supported"), (5, "expected a sequence"), (6, "not valid JSON")]
        {
            let error = found[index].settings.as_ref().unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }
}
