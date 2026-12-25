use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::config::{State, agent_paths, own_folders};
use crate::files::{create_private_dir, follow_links, lock, read_text, regular_file, replace_file_with_mode};
use crate::text::{display_path, single_line};

pub const FILE: &str = "mcp.json";

/// How the model gets the tools of a server. The names are those of pi.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Exposure {
    /// They are part of every request.
    Direct,
    /// The model loads those that it needs with tool_search.
    #[default]
    Deferred,
}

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
    /// Only these tools can be used. Empty means all of them.
    pub tools: Vec<String>,
    pub exposure: Exposure,
    /// What the server offers, for the model.
    pub description: Option<String>,
    pub disabled: bool,
}

impl Settings {
    /// Whether there is something to start.
    fn check(&self) -> Result<()> {
        if self.kind.as_deref() == Some("sse") {
            bail!("The transport sse is not supported. Use the address for Streamable HTTP if the server has one.");
        }
        if self.command.is_some() == self.url.is_some() {
            bail!("Its entry needs either command or url.");
        }
        Ok(())
    }
}

/// An entry of an `mcp.json` file, or a file that cannot be used.
#[derive(Debug, Clone, PartialEq)]
pub struct Definition {
    /// None for a whole file.
    pub name: Option<String>,
    pub file: PathBuf,
    /// The project that the file belongs to. None for the user's own files.
    pub project: Option<PathBuf>,
    /// The error says what is wrong with the entry or the file. `disabled` is what counts, so the choice of the user is in it.
    pub settings: Result<Settings, String>,
    /// Whether the user can turn it on or off. A file that cannot be used and an entry that only says `disabled` have nothing to start.
    pub can_switch: bool,
    /// Whether it is on or off because of the user, and its file says the opposite.
    pub is_chosen: bool,
}

impl Definition {
    /// Reads an entry. The choice of the user takes the place of its `disabled`.
    fn read(mut self, entry: Value, choice: Option<bool>) -> Self {
        let written: Result<Settings> = serde_json::from_value(entry).context("Its entry is wrong");
        let settings = written.and_then(|mut settings| {
            let (is_off, usable) = (settings.disabled, settings.check());
            self.can_switch = !is_off || usable.is_ok();
            settings.disabled = choice.filter(|_| self.can_switch).map_or(is_off, |is_on| !is_on);
            self.is_chosen = settings.disabled != is_off;
            // An entry that only says `disabled` turns off a server of a file further away.
            if settings.disabled { Ok(settings) } else { usable.map(|()| settings) }
        });
        self.settings = settings.map_err(|error| format!("{error:#}"));
        self
    }

    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| display_path(&self.file))
    }

    pub fn is_on_demand(&self) -> bool {
        self.settings.as_ref().is_ok_and(|settings| !settings.disabled && settings.exposure == Exposure::Deferred)
    }

    pub fn description(&self) -> &str {
        self.settings.as_ref().ok().and_then(|settings| settings.description.as_deref()).unwrap_or_default()
    }
}

/// One line for the model about each server with tools on demand. Says nothing about its state, which changes.
pub fn on_demand<'a>(definitions: impl IntoIterator<Item = &'a Definition>) -> Vec<String> {
    let line = |definition: &Definition| match definition.description() {
        "" => definition.label(),
        description => format!("{}: {description}", definition.label()),
    };
    definitions.into_iter().filter(|definition| definition.is_on_demand()).map(|definition| single_line(&line(definition))).collect()
}

/// The servers for a folder, sorted by name, then the files that cannot be used. The nearest file that has a name wins,
/// also when the server is off there.
pub fn read(state: &State, cwd: &Path) -> Vec<Definition> {
    collect(state, agent_paths(FILE, cwd))
}

fn collect(state: &State, files: Vec<PathBuf>) -> Vec<Definition> {
    let own: Vec<PathBuf> = own_folders().iter().filter_map(|folder| folder.canonicalize().ok()).collect();
    let mut servers: BTreeMap<String, Definition> = BTreeMap::new();
    let mut damaged = Vec::new();
    // Folders can be links to each other.
    let mut seen = HashSet::new();
    for file in files.into_iter().filter(|file| file.canonicalize().is_ok_and(|path| seen.insert(path))) {
        let folder = file.parent().unwrap_or(Path::new("/"));
        let is_own = folder.canonicalize().is_ok_and(|folder| own.contains(&folder));
        let project = folder.parent().filter(|_| !is_own).map(PathBuf::from);
        let define = |name, settings| Definition {
            name,
            file: file.clone(),
            project: project.clone(),
            settings,
            can_switch: false,
            is_chosen: false,
        };
        match entries(&file) {
            Ok(entries) => {
                for (name, entry) in entries {
                    let choice = state.server_choice(&file, &name);
                    let server = || define(Some(name.clone()), Ok(Settings::default())).read(entry, choice);
                    servers.entry(name.clone()).or_insert_with(server);
                }
            }
            Err(error) => damaged.push(define(None, Err(format!("{error:#}")))),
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

/// Changes the servers of a file, which is created when there is none. All its other content stays.
/// A private file is only for the user, because it can have keys.
pub fn change(file: &Path, is_private: bool, edit: impl FnOnce(&mut Map<String, Value>) -> Result<()>) -> Result<()> {
    let shown = display_path(file);
    // The file can be a link into a folder with all settings of the user.
    let file = follow_links(file).unwrap_or_else(|| file.into());
    let folder = file.parent().unwrap_or(Path::new("/"));
    let create = if is_private { create_private_dir(folder) } else { fs::create_dir_all(folder) };
    create.with_context(|| format!("Cannot create {}", display_path(folder)))?;
    // The agent can add several servers at once.
    let _lock = lock(folder);
    let mut content = match regular_file(&file).and_then(|_| fs::read(&file)) {
        // `read_text` would replace what is not UTF-8, which is lost then.
        Ok(bytes) => serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
            .with_context(|| format!("{shown} is not valid JSON, so it was not changed"))?,
        Err(error) if error.kind() == ErrorKind::NotFound => json!({}),
        Err(error) => return Err(error).with_context(|| format!("Cannot read {shown}")),
    };
    let servers = content.as_object_mut().map(|content| content.entry("mcpServers").or_insert_with(|| json!({})));
    let Some(Value::Object(servers)) = servers else { bail!("{shown} has no object named mcpServers, so it was not changed.") };
    edit(servers)?;

    let text = serde_json::to_string_pretty(&content)? + "\n";
    let mode = if is_private { Some(0o600) } else { fs::metadata(&file).ok().map(|metadata| metadata.mode() & 0o777) };
    replace_file_with_mode(&file, text, mode).with_context(|| format!("Cannot write {shown}"))
}

/// Whether sai can use an entry. One that is disabled can have nothing to start, see `Definition::read`.
pub fn check(entry: Value) -> Result<()> {
    let settings: Settings = serde_json::from_value(entry).context("Its entry is wrong")?;
    if settings.disabled { Ok(()) } else { settings.check() }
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
                r#"{ "mcpServers": {
                    "both": { "command": "near" }, "off": { "disabled": true }, "old": { "url": "http://a", "type": "sse" }
                } }"#,
            ),
            root.join("near/.agents/mcp.json"),
            write("damaged", r#"{ "mcpServers": { "lost": { "command": "x" }, } }"#),
            write(
                "far/.agents",
                r#"{ "inputs": [], "mcpServers": {
                    "both": { "command": "far" }, "off": { "command": "far" },
                    "wrong": { "command": "x", "args": "-y" }, "neither": {},
                    "typo": { "command": "x", "exposure": "always" },
                    "web": { "type": "http", "url": "http://b", "timeout": 5, "description": "Reads\npages." }
                } }"#,
            ),
        ];
        let twice = [files.clone(), files].concat();
        let found = collect(&State::default(), twice);
        fs::remove_dir_all(&root).unwrap();

        let labels: Vec<Option<&str>> = found.iter().map(|definition| definition.name.as_deref()).collect();
        assert_eq!(labels, [Some("both"), Some("neither"), Some("off"), Some("old"), Some("typo"), Some("web"), Some("wrong"), None]);
        assert_eq!(found[0].settings.as_ref().unwrap().command.as_deref(), Some("near"));
        assert_eq!(found[0].project, Some(root.join("near")));
        assert!(found[2].settings.as_ref().unwrap().disabled && found[5].settings.is_ok());
        assert_eq!(on_demand(&found), ["both", "web: Reads pages."]);
        for (index, reason) in [
            (1, "either command or url"),
            (3, "sse is not supported"),
            (4, "unknown variant `always`, expected `direct` or `deferred`"),
            (6, "expected a sequence"),
            (7, "not valid JSON"),
        ] {
            let error = found[index].settings.as_ref().unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }

    #[test]
    fn the_choice_of_the_user_counts_for_one_entry_and_replaces_only_its_disabled() {
        let root = std::env::temp_dir().join(format!("sai-mcp-choice-{}", std::process::id()));
        let entries = r#"{ "mcpServers": {
            "both": { "command": "x" }, "off": { "command": "x", "disabled": true }, "only": { "disabled": true },
            "broken": { "command": 5 }, "neither": {}
        } }"#;
        let files = ["near", "far"].map(|folder| {
            fs::create_dir_all(root.join(folder)).unwrap();
            fs::write(root.join(folder).join(FILE), entries).unwrap();
            root.join(folder).join(FILE)
        });
        let mut state = State::default();
        // Those of the other file change nothing, because the nearer one has the names too.
        for name in ["both", "off"] {
            state.switch_server(&files[1], name, Some(name == "off"));
        }
        let read = |state: &State| {
            let found = collect(state, files.to_vec());
            let is_on = |server: &Definition| server.settings.as_ref().map(|settings| !settings.disabled).ok();
            found.iter().map(|server| (server.label(), is_on(server), server.can_switch, server.is_chosen)).collect::<Vec<_>>()
        };
        let server = |name: &str, is_on, can_switch, is_chosen| (name.to_string(), is_on, can_switch, is_chosen);
        let as_written = [
            server("both", Some(true), true, false),
            server("broken", None, false, false),
            server("neither", None, true, false),
            server("off", Some(false), true, false),
            server("only", Some(false), false, false),
        ];
        assert_eq!(read(&state), as_written);

        for name in ["both", "broken", "neither", "off", "only"] {
            state.switch_server(&files[0], name, Some(["off", "only"].contains(&name)));
        }
        let switched = [
            server("both", Some(false), true, true),
            server("broken", None, false, false),
            server("neither", Some(false), true, true),
            server("off", Some(true), true, true),
            server("only", Some(false), false, false),
        ];
        assert_eq!(read(&state), switched);

        for name in ["both", "broken", "neither", "off", "only"] {
            state.switch_server(&files[0], name, None);
        }
        assert_eq!(read(&state), as_written);
        assert_eq!(state.servers.keys().collect::<Vec<_>>(), [&files[1]]);
        fs::remove_dir_all(&root).unwrap();
    }
}
