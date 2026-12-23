use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::llm::message::Usage;
use crate::text::{env_var, expand_env, home, resolve};

pub const LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The folders in which a project has files for agents.
const AGENT_FOLDERS: [&str; 2] = [".sai", ".agents"];
/// Files with instructions for agents, in order of preference within one folder.
pub const CONTEXT_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
/// Defines MCP servers, in a folder for agents.
pub const MCP_FILE: &str = "mcp.json";
const SKILL_DEPTH: usize = 4;

pub fn sai_dir() -> PathBuf {
    let given = std::env::var_os("SAI_HOME").filter(|path| !path.is_empty());
    given.map_or_else(|| home().join(".sai"), PathBuf::from)
}

/// What `find` lists in the folders for agents of projects and of the user. The nearest folder comes first and the user's own last.
pub fn agent_files(cwd: &Path, find: impl Fn(&Path) -> Vec<PathBuf>) -> Vec<PathBuf> {
    let foreign = foreign_files(cwd);
    let is_usable = |path: &PathBuf| !foreign.iter().any(|other| path.starts_with(other));
    // A folder of another user is not even searched, because it can hold any number of files.
    let project = project_folders(cwd).filter(is_usable).flat_map(|folder| find(&folder)).filter(is_usable);
    project.chain([sai_dir(), home().join(".agents")].iter().flat_map(|folder| find(folder))).collect()
}

/// The `SKILL.md` files below a folder.
fn skill_files(folder: &Path) -> Vec<PathBuf> {
    let files = WalkBuilder::new(folder).standard_filters(false).follow_links(true).max_depth(Some(SKILL_DEPTH)).build();
    let mut paths: Vec<PathBuf> = files.flatten().map(|entry| entry.into_path()).filter(|path| path.ends_with("SKILL.md")).collect();
    paths.sort();
    paths
}

/// Where a project can have files for agents. The user's own folders can be above it, but are not part of it.
fn project_folders(cwd: &Path) -> impl Iterator<Item = PathBuf> {
    // With SAI_HOME, ~/.sai must not be used at all.
    let (home_dir, own) = (home().canonicalize().ok(), sai_dir().canonicalize().ok());
    let folders = cwd.ancestors().filter(move |dir| Some(*dir) != home_dir.as_deref());
    folders.flat_map(|dir| AGENT_FOLDERS.map(|name| dir.join(name))).filter(move |folder| folder.canonicalize().ok() != own)
}

/// What another user has put into the folders above the working directory, as everybody can do in /tmp. sai leaves it out.
pub fn foreign_files(cwd: &Path) -> Vec<PathBuf> {
    let Some(above) = cwd.parent() else { return Vec::new() };
    let in_folder = |folder: PathBuf| match foreign_part(&folder, cwd) {
        Some(_) => vec![folder],
        None => [vec![folder.join(MCP_FILE)], skill_files(&folder.join("skills"))].concat(),
    };
    let instructions = above.ancestors().flat_map(|dir| CONTEXT_FILES.map(|name| dir.join(name)));
    let files = project_folders(above).flat_map(in_folder).chain(instructions);

    let mut foreign: Vec<PathBuf> = files.filter_map(|file| foreign_part(&file, cwd)).collect();
    // A folder can have several skills.
    foreign.dedup();
    foreign
}

/// The outermost part of a path that belongs to another user, from below the folder that it shares with the working directory.
/// Root and the owner of the working directory are trusted.
fn foreign_part(path: &Path, cwd: &Path) -> Option<PathBuf> {
    let trusted = [Some(0), Some(unsafe { libc::geteuid() }), fs::metadata(cwd).ok().map(|metadata| metadata.uid())];
    let parts: Vec<&Path> = path.ancestors().take_while(|part| !cwd.starts_with(part)).collect();
    for part in parts.into_iter().rev() {
        let metadata = fs::symlink_metadata(part).ok()?;
        if !trusted.contains(&Some(metadata.uid())) {
            return Some(part.into());
        }
        // A trusted user has chosen what is behind the link.
        if metadata.is_symlink() {
            return None;
        }
    }
    None
}

/// Creates a folder that other users cannot read.
pub fn create_private_dir(path: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Writes a file as a whole, so that a crash or a full disk leaves the old one.
pub fn replace_file(path: &Path, data: impl AsRef<[u8]>) -> std::io::Result<()> {
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    let replaced = fs::write(&temporary, data).and_then(|()| fs::rename(&temporary, path));
    if replaced.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    replaced
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Default model as `provider/model`.
    pub model: Option<String>,
    /// Default effort level.
    pub effort: Option<String>,
    pub compaction: Compaction,
    pub providers: BTreeMap<String, Provider>,
    /// Extra folders to search for skills.
    pub skills: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Compaction {
    pub auto: bool,
    /// Compact when fewer than this many tokens are left.
    pub reserve_tokens: u64,
    /// How much of the recent conversation stays as is.
    pub keep_tokens: u64,
    /// Replaces the built-in summary instructions.
    pub prompt: Option<String>,
}

impl Default for Compaction {
    fn default() -> Self {
        Self { auto: true, reserve_tokens: 16_384, keep_tokens: 20_000, prompt: None }
    }
}

/// How sai talks to a provider.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// A server with an OpenAI-compatible Chat Completions endpoint.
    #[default]
    OpenaiChatCompletions,
    /// The Claude Code of this computer, with the account that is signed in there.
    ClaudeCode,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    #[serde(default, rename = "type")]
    pub kind: Kind,
    #[serde(default)]
    pub base_url: String,
    pub api_key: Option<String>,
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Left empty, the models come from the server's `/models` list.
    #[serde(default)]
    pub models: Vec<ModelConfig>,
}

impl Provider {
    pub fn key(&self) -> Result<Option<String>> {
        match (&self.api_key, &self.api_key_env) {
            (Some(key), _) => expand_env(key).map(|key| Some(key).filter(|key| !key.is_empty())),
            (None, Some(name)) => env_var(name).map(Some),
            (None, None) => Ok(None),
        }
    }

    /// The key as `api_key` has it, also when the config only names its variable.
    pub fn written_key(&self) -> Option<String> {
        self.api_key.clone().or_else(|| self.api_key_env.as_ref().map(|name| format!("${{{name}}}")))
    }

    /// Whether it is for this server and key. An empty key stands for any.
    pub fn is_for(&self, address: &str, api_key: &str) -> bool {
        let has_key = api_key.is_empty() || self.written_key().as_deref() == Some(api_key);
        has_key && self.base_url.trim_end_matches('/') == address
    }
}

/// What a model costs, in dollars per million tokens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cached_input: f64,
    pub cache_write: f64,
}

impl Price {
    pub fn of(&self, usage: &Usage) -> f64 {
        let new = usage.input.saturating_sub(usage.cached + usage.written);
        let parts = [(new, self.input), (usage.output, self.output), (usage.cached, self.cached_input), (usage.written, self.cache_write)];
        parts.iter().map(|(tokens, price)| *tokens as f64 * price).sum::<f64>() / 1_000_000.0
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    pub id: String,
    /// Shown instead of the ID.
    pub name: Option<String>,
    pub context_window: Option<u64>,
    pub max_tokens: Option<u64>,
    #[serde(default)]
    pub images: bool,
    #[serde(default)]
    pub effort: Effort,
    /// Whether past reasoning is sent back to the server.
    #[serde(default)]
    pub reasoning: Replay,
    #[serde(default)]
    pub price: Price,
    /// Merged into the request body. `$thinking` becomes true or false, `$effort` the value of the current level.
    #[serde(default)]
    pub extra_body: serde_json::Map<String, Value>,
}

impl ModelConfig {
    /// A model known only by its name.
    pub fn named(id: &str) -> Self {
        Self {
            id: id.into(),
            name: None,
            context_window: None,
            max_tokens: None,
            images: false,
            effort: Effort::default(),
            reasoning: Replay::default(),
            price: Price::default(),
            extra_body: serde_json::Map::new(),
        }
    }

    /// The context window, or a usual size when neither the config nor the server gives one.
    pub fn window(&self) -> u64 {
        self.context_window.unwrap_or(128_000)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Replay {
    /// Send it back in the field it arrived in.
    #[default]
    Auto,
    /// Also send an empty `reasoning_content` where a message has none, as DeepSeek requires.
    Always,
    /// For servers that reject the field, such as Mistral and Cerebras.
    Never,
}

/// Supported effort levels, either as names or as a map from name to the value the server expects.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged, expecting = "expected a list of levels or a map from level to value")]
pub enum Effort {
    Names(Vec<String>),
    Values(BTreeMap<String, Value>),
}

impl Default for Effort {
    fn default() -> Self {
        Self::Names(Vec::new())
    }
}

impl Effort {
    pub fn levels(&self) -> Vec<&'static str> {
        LEVELS.into_iter().filter(|level| self.supports(level)).collect()
    }

    fn supports(&self, level: &str) -> bool {
        match self {
            Self::Names(names) => names.iter().any(|name| name == level),
            Self::Values(values) => values.contains_key(level),
        }
    }

    /// The value sent to the server. A listed `off` without a value sends nothing.
    pub fn value(&self, level: &str) -> Option<Value> {
        match self {
            Self::Names(_) => (level != "off" && self.supports(level)).then(|| level.into()),
            Self::Values(values) => values.get(level).cloned(),
        }
    }

    /// The supported level closest to the wanted one, preferring the higher of two equally close levels.
    pub fn nearest(&self, wanted: &str) -> Option<&'static str> {
        let rank = |level: &str| LEVELS.iter().position(|other| *other == level).unwrap_or(4) as i32;
        self.levels().into_iter().rev().min_by_key(|level| (rank(level) - rank(wanted)).abs())
    }
}

impl Compaction {
    pub fn reserve(&self, window: u64) -> u64 {
        self.reserve_tokens.min(window / 4)
    }

    pub fn keep(&self, window: u64) -> u64 {
        self.keep_tokens.min(window / 4)
    }
}

/// A model together with the provider it belongs to.
#[derive(Debug, Clone)]
pub struct Model {
    pub provider: String,
    /// The settings of the provider, without its list of models.
    pub server: Provider,
    pub config: ModelConfig,
}

impl Model {
    pub fn new(name: &str, provider: &Provider, config: ModelConfig) -> Self {
        Self { provider: name.into(), server: Provider { models: Vec::new(), ..provider.clone() }, config }
    }

    /// What identifies it, in the interface, the config and the sessions.
    pub fn name(&self) -> String {
        format!("{}/{}", self.provider, self.config.id)
    }

    /// How the user calls it.
    pub fn label(&self) -> &str {
        self.config.name.as_deref().unwrap_or(&self.config.id)
    }
}

impl Config {
    pub fn path() -> PathBuf {
        sai_dir().join("config.toml")
    }

    pub fn load() -> Result<Self> {
        Self::parse(&Self::read()?)
    }

    /// The text of the file, which is empty when there is none.
    pub fn read() -> Result<String> {
        let path = Self::path();
        match fs::read_to_string(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            result => result.with_context(|| format!("Cannot read {}", path.display())),
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        let invalid = || format!("Invalid config in {}", Self::path().display());
        let config: Self = toml::from_str(text).with_context(invalid)?;
        config.validate().with_context(invalid)?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        let known = |level: &str| LEVELS.contains(&level);
        for (name, provider) in &self.providers {
            if provider.kind == Kind::ClaudeCode {
                let has_access = provider.api_key.is_some() || provider.api_key_env.is_some() || !provider.headers.is_empty();
                if has_access || !provider.base_url.is_empty() {
                    bail!("{name} is Claude Code, which uses its own account. Remove base_url, api_key, api_key_env and headers.");
                }
            } else if !["http://", "https://"].iter().any(|scheme| provider.base_url.starts_with(scheme)) {
                bail!("The base_url of {name} must start with http:// or https://.");
            }
            for model in &provider.models {
                let bad = match &model.effort {
                    Effort::Names(names) => names.iter().find(|level| !known(level)),
                    Effort::Values(values) => values.keys().find(|level| !known(level)),
                };
                if let Some(level) = bad {
                    bail!("Unknown effort level `{level}` for {name}/{}. Use one of {}.", model.id, LEVELS.join(", "));
                }
                let Price { input, output, cached_input, cache_write } = model.price;
                if [input, output, cached_input, cache_write].iter().any(|price| !price.is_finite() || *price < 0.0) {
                    bail!("The prices of {name}/{} must be 0 or more.", model.id);
                }
            }
        }
        if let Some(level) = self.effort.as_deref().filter(|level| !known(level)) {
            bail!("Unknown effort level `{level}`. Use one of {}.", LEVELS.join(", "));
        }
        Ok(())
    }

    /// The provider for a server and a key. One that describes its models comes first, because it can take another one.
    pub fn provider_for(&self, address: &str, api_key: &str) -> Option<&Provider> {
        let fitting = self.providers.values().filter(|provider| provider.is_for(address, api_key));
        fitting.min_by_key(|provider| provider.models.is_empty())
    }

    pub fn models(&self) -> Vec<Model> {
        let listed = |(name, provider): (&String, &Provider)| -> Vec<Model> {
            provider.models.iter().map(|model| Model::new(name, provider, model.clone())).collect()
        };
        self.providers.iter().flat_map(listed).collect()
    }

    /// The files of all skills, in the order in which their folders are searched.
    pub fn skill_files(&self, cwd: &Path) -> Vec<PathBuf> {
        let mut files = agent_files(cwd, |folder| skill_files(&folder.join("skills")));
        files.extend(self.skills.iter().flat_map(|dir| skill_files(&resolve(dir, cwd))));
        files
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Yolo,
    Manual,
    Auto,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::Yolo, Self::Manual, Self::Auto];

    pub fn named(name: &str) -> Result<Self> {
        let mode = Self::ALL.into_iter().find(|mode| mode.name() == name);
        mode.with_context(|| format!("There is no permission mode {name}. The modes are yolo, manual and auto."))
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Yolo => "yolo",
            Self::Manual => "manual",
            Self::Auto => "auto",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Self::Yolo => "run every tool call without asking",
            Self::Manual => "ask before tool calls that can change things",
            Self::Auto => "a model approves safe calls and asks about the rest",
        }
    }
}

/// Choices made inside sai, kept apart from the hand-written config.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub model: Option<String>,
    /// Effort level per model.
    pub effort: BTreeMap<String, String>,
    pub permissions: Mode,
    /// Model that judges tool calls in auto mode. The session model when unset.
    pub classifier: Option<String>,
    /// The part of the window that the panel on the right takes.
    pub panel: Option<f32>,
    /// Whether the text of all thoughts is shown.
    pub thoughts: bool,
    /// A hash of each skill that sai has installed, see `docs::install_skills`.
    pub skills: BTreeMap<String, String>,
}

impl State {
    fn path() -> PathBuf {
        sai_dir().join("state.json")
    }

    pub fn load() -> Result<Self> {
        let path = Self::path();
        serde_json::from_slice(&Self::read(&path)?).with_context(|| format!("{} is damaged", path.display()))
    }

    fn read(path: &Path) -> Result<Vec<u8>> {
        match fs::read(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok("{}".into()),
            result => result.with_context(|| format!("Cannot read {}", path.display())),
        }
    }

    /// Used when the state cannot be read, because yolo must never be the result of a damaged file.
    pub fn cautious() -> Self {
        Self { permissions: Mode::Manual, ..Self::default() }
    }

    /// Saves one change on top of what other running sai processes saved. Their choices do not apply to this process.
    pub fn update(change: impl FnOnce(&mut Self)) -> Result<()> {
        create_private_dir(&sai_dir())?;
        Self::update_file(&Self::path(), change)
    }

    /// Replaces a damaged file by a valid one.
    fn update_file(path: &Path, change: impl FnOnce(&mut Self)) -> Result<()> {
        let mut state = serde_json::from_slice(&Self::read(path)?).unwrap_or_else(|_| Self::cautious());
        change(&mut state);
        Ok(replace_file(path, serde_json::to_string_pretty(&state)?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_config_is_valid() {
        let config: Config = toml::from_str(include_str!("../docs/config.example.toml")).unwrap();
        config.validate().unwrap();
        let name = config.model.clone().unwrap();
        assert!(config.models().iter().any(|model| model.name() == name));
    }

    #[test]
    fn a_server_address_needs_its_scheme() {
        let config: Config = toml::from_str("[providers.local]\nbase_url = \"localhost:8000/v1\"").unwrap();
        assert_eq!(config.validate().unwrap_err().to_string(), "The base_url of local must start with http:// or https://.");
    }

    #[test]
    fn a_price_counts_each_token_once() {
        let config = |price: &str| {
            Config::parse(&format!("[providers.a]\nbase_url = \"http://a\"\nmodels = [{{ id = \"m\", price = {{ {price} }} }}]"))
        };
        let price = |text: &str| config(text).unwrap().providers["a"].models[0].price;
        // 100 new tokens, 1000 from the cache, 10 written to it.
        let usage = Usage { input: 1110, output: 50, cached: 1000, written: 10, cost: 0.0 };
        let all = price("input = 3, output = 15, cached_input = 0.3, cache_write = 3.75");
        assert_eq!(format!("{:.7}", all.of(&usage)), "0.0013875");
        // What has no price costs nothing.
        assert_eq!(format!("{:.7}", price("input = 3").of(&usage)), "0.0003000");
        assert_eq!(config("output = -1").unwrap_err().root_cause().to_string(), "The prices of a/m must be 0 or more.");
    }

    #[test]
    fn claude_code_needs_no_address() {
        let config = |more: &str| Config::parse(&format!("[providers.claude-code]\ntype = \"claude-code\"\n{more}"));
        assert_eq!(config("").unwrap().providers["claude-code"].kind, Kind::ClaudeCode);
        assert!(config("api_key = \"a\"").unwrap_err().root_cause().to_string().contains("uses its own account"));
        assert!(Config::parse("[providers.a]").is_err());
    }

    #[test]
    fn levels_map_to_the_nearest_supported_one() {
        let two = Effort::Names(vec!["off".into(), "high".into()]);
        assert_eq!((two.nearest("medium"), two.nearest("minimal"), two.nearest("max")), (Some("high"), Some("off"), Some("high")));
        assert_eq!((two.value("off"), two.value("high")), (None, Some("high".into())));
    }

    #[test]
    fn a_damaged_state_is_replaced_by_a_cautious_one() {
        let path = std::env::temp_dir().join(format!("sai-state-{}.json", std::process::id()));
        fs::write(&path, b"{bad\xff").unwrap();
        State::update_file(&path, |state| state.model = Some("a/b".into())).unwrap();
        State::update_file(&path, |state| drop(state.effort.insert("a/b".into(), "low".into()))).unwrap();
        let state: State = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!((state.permissions, state.model.as_deref(), state.effort["a/b"].as_str()), (Mode::Manual, Some("a/b"), "low"));
    }
}
