use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::text::{env_var, expand_env, home, resolve};

pub const LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

pub fn sai_dir() -> PathBuf {
    std::env::var_os("SAI_HOME").map_or_else(|| home().join(".sai"), PathBuf::from)
}

/// Creates a folder that other users cannot read.
pub fn create_private_dir(path: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Default model as `provider/model`.
    pub model: Option<String>,
    /// Default thinking level.
    pub thinking: Option<String>,
    pub compaction: Compaction,
    pub providers: BTreeMap<String, Provider>,
    pub mcp: BTreeMap<String, McpServer>,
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

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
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
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    pub id: String,
    pub context_window: Option<u64>,
    pub max_tokens: Option<u64>,
    #[serde(default)]
    pub images: bool,
    #[serde(default)]
    pub thinking: Thinking,
    /// Whether past reasoning is sent back to the server.
    #[serde(default)]
    pub reasoning: Replay,
    /// Merged into the request body. `$thinking` becomes true or false, `$effort` the value of the current level.
    #[serde(default)]
    pub extra_body: serde_json::Map<String, Value>,
}

impl ModelConfig {
    /// A model known only by its name.
    pub fn named(id: &str) -> Self {
        Self {
            id: id.into(),
            context_window: None,
            max_tokens: None,
            images: false,
            thinking: Thinking::default(),
            reasoning: Replay::default(),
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

/// Supported thinking levels, either as names or as a map from name to the value the server expects.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Thinking {
    Names(Vec<String>),
    Values(BTreeMap<String, Value>),
}

impl Default for Thinking {
    fn default() -> Self {
        Self::Names(Vec::new())
    }
}

impl Thinking {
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

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServer {
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Only these tools are given to the model. Empty means all of them.
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub disabled: bool,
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

    pub fn name(&self) -> String {
        format!("{}/{}", self.provider, self.config.id)
    }
}

impl Config {
    pub fn path() -> PathBuf {
        sai_dir().join("config.toml")
    }

    pub fn load() -> Result<Self> {
        let path = Self::path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error).with_context(|| format!("Cannot read {}", path.display())),
        };
        let config: Self = toml::from_str(&text).with_context(|| format!("Invalid config in {}", path.display()))?;
        config.validate().with_context(|| format!("Invalid config in {}", path.display()))?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        for (name, server) in &self.mcp {
            if server.command.is_some() == server.url.is_some() {
                bail!("mcp.{name} needs either `command` or `url`.");
            }
        }
        let known = |level: &str| LEVELS.contains(&level);
        for (name, provider) in &self.providers {
            if !["http://", "https://"].iter().any(|scheme| provider.base_url.starts_with(scheme)) {
                bail!("The base_url of {name} must start with http:// or https://.");
            }
            for model in &provider.models {
                let bad = match &model.thinking {
                    Thinking::Names(names) => names.iter().find(|level| !known(level)),
                    Thinking::Values(values) => values.keys().find(|level| !known(level)),
                };
                if let Some(level) = bad {
                    bail!("Unknown thinking level `{level}` for {name}/{}. Use one of {}.", model.id, LEVELS.join(", "));
                }
            }
        }
        if let Some(level) = self.thinking.as_deref().filter(|level| !known(level)) {
            bail!("Unknown thinking level `{level}`. Use one of {}.", LEVELS.join(", "));
        }
        Ok(())
    }

    pub fn models(&self) -> Vec<Model> {
        let listed = |(name, provider): (&String, &Provider)| -> Vec<Model> {
            provider.models.iter().map(|model| Model::new(name, provider, model.clone())).collect()
        };
        self.providers.iter().flat_map(listed).collect()
    }

    /// Folders with skills, those of the project first and the nearest before its parents.
    pub fn skill_dirs(&self, cwd: &Path) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = cwd.ancestors().flat_map(|dir| [dir.join(".sai/skills"), dir.join(".agents/skills")]).collect();
        dirs.extend([sai_dir().join("skills"), home().join(".agents/skills")]);
        dirs.extend(self.skills.iter().map(|dir| resolve(dir, cwd)));
        dirs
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
    /// Thinking level per model.
    pub thinking: BTreeMap<String, String>,
    pub permissions: Mode,
    /// Model that judges tool calls in auto mode. The session model when unset.
    pub classifier: Option<String>,
    /// The part of the window that the panel on the right takes.
    pub panel: Option<f32>,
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
        let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
        fs::write(&temporary, serde_json::to_string_pretty(&state)?)?;
        Ok(fs::rename(&temporary, path)?)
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
    fn levels_map_to_the_nearest_supported_one() {
        let two = Thinking::Names(vec!["off".into(), "high".into()]);
        assert_eq!((two.nearest("medium"), two.nearest("minimal"), two.nearest("max")), (Some("high"), Some("off"), Some("high")));
        assert_eq!((two.value("off"), two.value("high")), (None, Some("high".into())));
    }

    #[test]
    fn a_damaged_state_is_replaced_by_a_cautious_one() {
        let path = std::env::temp_dir().join(format!("sai-state-{}.json", std::process::id()));
        fs::write(&path, b"{bad\xff").unwrap();
        State::update_file(&path, |state| state.model = Some("a/b".into())).unwrap();
        State::update_file(&path, |state| drop(state.thinking.insert("a/b".into(), "low".into()))).unwrap();
        let state: State = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!((state.permissions, state.model.as_deref(), state.thinking["a/b"].as_str()), (Mode::Manual, Some("a/b"), "low"));
    }
}
