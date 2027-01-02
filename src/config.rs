use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, anyhow, bail};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::files::{create_private_dir, lock, replace_file};
use crate::http::has_scheme;
use crate::llm::message::Usage;
use crate::text::{display_path, env_var, expand_env, home, resolve};

pub const LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

pub fn sai_dir() -> PathBuf {
    // Unit tests must not touch the files of the user, so they have a folder next to their program.
    if cfg!(test) {
        return std::env::current_exe().expect("the test program has a path").with_file_name(".sai");
    }
    let given = std::env::var_os("SAI_HOME").filter(|path| !path.is_empty());
    given.map_or_else(|| home().join(".sai"), PathBuf::from)
}

/// Creates the folder of sai and makes other sai processes wait before they change the files in it, see `lock`.
pub fn lock_sai_dir() -> Result<Option<File>> {
    create_private_dir(&sai_dir()).with_context(|| format!("Cannot create {}", display_path(&sai_dir())))?;
    Ok(lock(&sai_dir()))
}

/// Where the user keeps files for agents. All other folders belong to a project.
pub fn own_folders() -> [PathBuf; 2] {
    [sai_dir(), home().join(".agents")]
}

/// The working directory and the folders above it. A shared folder with the sticky bit, such as `/tmp`, is no part of a project.
/// Folders that are only writable for all count, because some drives show every folder like that, such as those of Windows in WSL.
pub fn project_folders(cwd: &Path) -> impl Iterator<Item = &Path> {
    let is_shared = |folder: &Path| fs::metadata(folder).is_ok_and(|metadata| metadata.mode() & 0o1002 == 0o1002);
    cwd.ancestors().filter(move |folder| !is_shared(folder))
}

/// Where projects and the user keep `name` for agents, such as `skills`. The nearest folder comes first and the user's own last.
pub fn agent_paths(name: &str, cwd: &Path) -> Vec<PathBuf> {
    // The home folder can be above a project, but `~/.sai` is not used when SAI_HOME names another one.
    let home = home().canonicalize().ok();
    let folders = project_folders(cwd).filter(|folder| Some(*folder) != home.as_deref());
    let project = folders.flat_map(|folder| [folder.join(".sai"), folder.join(".agents")]);
    project.chain(own_folders()).map(|folder| folder.join(name)).collect()
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Default model as `provider/model`.
    pub model: Option<String>,
    /// Default effort level.
    pub effort: Option<String>,
    /// How many subagents run at once by default.
    pub max_subagents: Option<usize>,
    pub compaction: Compaction,
    pub providers: BTreeMap<String, Provider>,
    /// Extra folders to search for skills.
    pub skills: Vec<String>,
    /// Environment variables for sai and everything that it starts. One that is already set stays.
    pub env: BTreeMap<String, String>,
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
    Codex,
}

impl Kind {
    pub const fn id(self) -> &'static str {
        match self {
            Self::OpenaiChatCompletions => "openai-chat-completions",
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::OpenaiChatCompletions => "Chat Completions",
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
        }
    }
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

#[derive(Debug, Clone, Default, Deserialize)]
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
        Self { id: id.into(), ..Self::default() }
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

    /// The level as a choice of the user. Without levels to choose from, it is empty.
    pub fn chosen<'a>(&self, level: &'a str) -> &'a str {
        if self.levels().is_empty() { "" } else { level }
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

/// Whether sai can set this variable of `[env]`.
pub fn check_variable(name: &str, value: &str) -> Result<()> {
    if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
        bail!("{name:?} in [env] cannot be an environment variable.");
    }
    if ["HOME", "SAI_HOME"].contains(&name) {
        bail!("{name} cannot be in [env], because it says where this file is.");
    }
    Ok(())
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
    /// Whether the server has refused `stream_options`, with which sai asks for the usage.
    pub without_usage: Arc<AtomicBool>,
}

impl Model {
    pub fn new(name: &str, provider: &Provider, config: ModelConfig) -> Self {
        let server = Provider {
            kind: provider.kind,
            base_url: provider.base_url.clone(),
            api_key: provider.api_key.clone(),
            api_key_env: provider.api_key_env.clone(),
            headers: provider.headers.clone(),
            models: Vec::new(),
        };
        Self { provider: name.into(), server, config, without_usage: Arc::default() }
    }

    /// What identifies it, in the interface, the config and the sessions.
    pub fn name(&self) -> String {
        format!("{}/{}", self.provider, self.config.id)
    }

    /// How the user calls it.
    pub fn label(&self) -> &str {
        self.config.name.as_deref().unwrap_or(&self.config.id)
    }

    /// Whether this is its ID or label, which other models can have too.
    pub fn is_named(&self, name: &str) -> bool {
        self.config.id == name || self.label() == name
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
            result => result.with_context(|| format!("Cannot read {}", display_path(&path))),
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        let invalid = format!("Invalid config in {}", display_path(&Self::path()));
        // The error itself also quotes the line, which can have a key.
        let config: Self = toml::from_str(text).map_err(|error| {
            let count = |end| text.bytes().take(end).filter(|byte| *byte == b'\n').count() + 1;
            let line = error.span().map_or(String::new(), |span| format!(", line {}", count(span.start)));
            anyhow!("{}", error.message()).context(format!("{invalid}{line}"))
        })?;
        config.validate().context(invalid)?;
        Ok(config)
    }

    /// Sets the variables of `env` and returns the names of those that the shell had not set.
    /// Not safe once there are other threads, which could read one at the same time.
    pub unsafe fn set_env(&self) -> BTreeSet<String> {
        let missing = self.env.iter().filter(|(name, _)| std::env::var_os(name).is_none());
        let set = missing.map(|(name, value)| {
            unsafe { std::env::set_var(name, value) };
            name.clone()
        });
        set.collect()
    }

    fn validate(&self) -> Result<()> {
        for (name, value) in &self.env {
            check_variable(name, value)?;
        }
        let known = |level: &str| LEVELS.contains(&level);
        for (name, provider) in &self.providers {
            // Claude Code ignores a level that it does not have.
            let levels: Vec<&str> = LEVELS.into_iter().filter(|level| provider.kind != Kind::ClaudeCode || *level != "minimal").collect();
            if provider.kind != Kind::OpenaiChatCompletions {
                let has_access = provider.api_key.is_some() || provider.api_key_env.is_some() || !provider.headers.is_empty();
                if has_access || !provider.base_url.is_empty() {
                    bail!(
                        "{name} is {}, which uses its own account. Remove base_url, api_key, api_key_env and headers",
                        provider.kind.name()
                    );
                }
            } else if !has_scheme(&provider.base_url) {
                bail!("The base_url of {name} must start with http:// or https://");
            } else if let Err(error) = Url::parse(&provider.base_url) {
                bail!("The base_url of {name} is not an address: {error}");
            }
            let mut described = HashSet::new();
            for model in &provider.models {
                if !described.insert(&model.id) {
                    bail!("The model {name}/{} is described twice. Remove one, or put it under another provider.", model.id);
                }
                let bad = match &model.effort {
                    Effort::Names(names) => names.iter().find(|level| !levels.contains(&level.as_str())),
                    Effort::Values(values) => values.keys().find(|level| !levels.contains(&level.as_str())),
                };
                if let Some(level) = bad {
                    bail!("Unknown effort level `{level}` for {name}/{}. Use one of {}", model.id, levels.join(", "));
                }
                let Price { input, output, cached_input, cache_write } = model.price;
                if [input, output, cached_input, cache_write].iter().any(|price| !price.is_finite() || *price < 0.0) {
                    bail!("The prices of {name}/{} must be 0 or more.", model.id);
                }
            }
        }
        if let Some(level) = self.effort.as_deref().filter(|level| !known(level)) {
            bail!("Unknown effort level `{level}`. Use one of {}", LEVELS.join(", "));
        }
        if self.max_subagents == Some(0) {
            bail!("max_subagents must be 1 or more.");
        }
        Ok(())
    }

    /// The provider for a server and a key. One that describes its models comes first, because it can take another one.
    pub fn provider_for(&self, address: &str, api_key: &str) -> Option<&Provider> {
        let fitting = self.providers.values().filter(|provider| provider.is_for(address, api_key));
        fitting.min_by_key(|provider| provider.models.is_empty())
    }

    pub fn has_provider(&self, kind: Kind) -> bool {
        self.providers.values().any(|provider| provider.kind == kind)
    }

    pub fn models(&self) -> Vec<Model> {
        let listed = |(name, provider): (&String, &Provider)| -> Vec<Model> {
            provider.models.iter().map(|model| Model::new(name, provider, model.clone())).collect()
        };
        self.providers.iter().flat_map(listed).collect()
    }

    /// Folders with skills, in the order in which they are searched.
    pub fn skill_dirs(&self, cwd: &Path) -> Vec<PathBuf> {
        let mut dirs = agent_paths("skills", cwd);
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
        mode.with_context(|| format!("There is no permission mode {name}. The modes are yolo, manual and auto"))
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

/// Choices made inside sai, such as the last model. They are in state.json, so config.toml stays as the user wants it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub model: Option<String>,
    /// Effort level per model.
    pub effort: BTreeMap<String, String>,
    pub permissions: Mode,
    /// Model that judges tool calls in auto mode. The session model when unset.
    pub classifier: Option<String>,
    /// How many subagents run at once.
    pub max_subagents: Option<usize>,
    /// The part of the window that the panel on the right takes.
    pub panel: Option<f32>,
    /// Whether the text of all thoughts is shown.
    pub thoughts: bool,
    /// A hash of each skill that sai has installed, see `docs::install_skills`.
    pub skills: BTreeMap<String, String>,
    /// The `SKILL.md` files that the user has turned off.
    pub skills_off: BTreeSet<PathBuf>,
    /// Whether the user has turned off the notes that the agent keeps, see `memory::is_on`.
    pub memory_off: bool,
    /// Whether a server of an `mcp.json` file is on, by its name, where the user wanted something else than the file said.
    pub servers: BTreeMap<PathBuf, BTreeMap<String, bool>>,
    /// The Python environment that the user has chosen for a folder in the browser. Commands do not use it.
    pub environments: BTreeMap<PathBuf, PathBuf>,
}

impl State {
    /// Moves the choices for a model to its new name.
    pub fn rename_model(&mut self, old: &str, new: &str) {
        for model in [&mut self.model, &mut self.classifier].into_iter().flatten().filter(|model| *model == old) {
            *model = new.into();
        }
        if let Some(level) = self.effort.remove(old) {
            self.effort.insert(new.into(), level);
        }
    }

    pub fn switch_skill(&mut self, file: &Path, is_on: bool) {
        if is_on {
            self.skills_off.remove(file);
        } else {
            self.skills_off.insert(file.into());
        }
    }

    /// None leaves it to the file.
    pub fn switch_server(&mut self, file: &Path, name: &str, is_on: Option<bool>) {
        let servers = self.servers.entry(file.into()).or_default();
        match is_on {
            Some(is_on) => drop(servers.insert(name.into(), is_on)),
            None => drop(servers.remove(name)),
        }
        self.servers.retain(|_, servers| !servers.is_empty());
    }

    pub fn server_choice(&self, file: &Path, name: &str) -> Option<bool> {
        self.servers.get(file)?.get(name).copied()
    }

    fn path() -> PathBuf {
        sai_dir().join("state.json")
    }

    pub fn load() -> Result<Self> {
        let path = Self::path();
        serde_json::from_slice(&Self::read(&path)?).with_context(|| format!("{} is damaged", display_path(&path)))
    }

    fn read(path: &Path) -> Result<Vec<u8>> {
        match fs::read(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok("{}".into()),
            result => result.with_context(|| format!("Cannot read {}", display_path(path))),
        }
    }

    /// Used when the state cannot be read, because yolo must never be the result of a damaged file.
    pub fn cautious() -> Self {
        Self { permissions: Mode::Manual, ..Self::default() }
    }

    /// Saves one change on top of what other running sai processes saved. Their choices do not apply to this process.
    pub fn update(change: impl FnOnce(&mut Self)) -> Result<()> {
        let _lock = lock_sai_dir()?;
        Self::update_file(&Self::path(), change)
    }

    /// Replaces a damaged file by a valid one.
    fn update_file(path: &Path, change: impl FnOnce(&mut Self)) -> Result<()> {
        let mut state = serde_json::from_slice(&Self::read(path)?).unwrap_or_else(|_| Self::cautious());
        change(&mut state);
        let text = serde_json::to_string_pretty(&state)?;
        replace_file(path, text).with_context(|| format!("Cannot write {}", display_path(path)))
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
    fn only_real_variables_can_be_set() {
        let error = |line: &str| {
            let config: Config = toml::from_str(&format!("[env]\n{line}")).unwrap();
            config.validate().err().map(|error| error.to_string())
        };
        assert_eq!(error("EXA_API_KEY = \"a=b\""), None);
        // The standard library panics on these.
        for line in ["\"\" = \"a\"", "\"A=B\" = \"a\"", "A = \"a\\u0000\""] {
            assert!(error(line).unwrap().ends_with("in [env] cannot be an environment variable."), "{line}");
        }
        assert!(error("SAI_HOME = \"/a\"").unwrap().contains("says where this file is"));
    }

    #[test]
    fn an_error_names_the_line_without_quoting_it() {
        let error = |text: &str| {
            let error = format!("{:#}", Config::parse(text).unwrap_err());
            assert!(!error.contains("sk-secret"), "{error}");
            error.split_once("config.toml").unwrap().1.to_string()
        };
        assert_eq!(error("\n[env]\nA = sk-secret\n"), ", line 3: string values must be quoted, expected literal string");
        assert_eq!(error("[env]\r\nA = \"sk-secret\r\n"), ", line 2: invalid basic string, expected `\"`");
        // Only the names are in these, so the user sees what to change.
        let provider = "[providers.a]\nbase_url = \"http://a\"\n";
        assert!(
            error(&format!("{provider}apikey = \"sk-secret\"")).starts_with(", line 3: unknown field `apikey`, expected one of `type`, ")
        );
        assert_eq!(error(&format!("{provider}[[providers.a.models]]\nname = \"sk-secret\"")), ", line 3: missing field `id`");
        assert_eq!(error("max_subagents = 0"), ": max_subagents must be 1 or more.");
    }

    #[test]
    fn a_server_address_is_checked() {
        let error = |address: &str| {
            let config: Config = toml::from_str(&format!("[providers.local]\nbase_url = \"{address}\"")).unwrap();
            config.validate().unwrap_err().to_string()
        };
        assert_eq!(error("localhost:8000/v1"), "The base_url of local must start with http:// or https://");
        assert_eq!(error("http://localhost:80800/v1"), "The base_url of local is not an address: invalid port number");
    }

    #[test]
    fn claude_code_has_no_minimal_effort() {
        let error = |provider: &str| {
            let text = format!("[providers.a]\n{provider}\nmodels = [{{ id = \"m\", effort = [\"minimal\", \"low\"] }}]");
            Config::parse(&text).err().map(|error| error.root_cause().to_string())
        };
        assert_eq!(error("base_url = \"http://a\""), None);
        let expected = "Unknown effort level `minimal` for a/m. Use one of off, low, medium, high, xhigh, max";
        assert_eq!(error("type = \"claude-code\"").as_deref(), Some(expected));
    }

    #[test]
    fn a_provider_describes_each_model_once() {
        let provider = |name: &str, models: &str| format!("[providers.{name}]\nbase_url = \"http://a\"\nmodels = [{models}]\n");
        let (fast, creative) = ("{ id = \"m\", name = \"Fast\" }", "{ id = \"m\", name = \"Creative\" }");
        let twice = Config::parse(&provider("a", &format!("{fast}, {creative}"))).unwrap_err().root_cause().to_string();
        assert_eq!(twice, "The model a/m is described twice. Remove one, or put it under another provider.");
        assert!(Config::parse(&(provider("a", fast) + &provider("b", creative))).is_ok());
    }

    #[test]
    fn at_least_one_subagent_can_run() {
        let error = Config::parse("max_subagents = 0").unwrap_err().root_cause().to_string();
        assert_eq!(error, "max_subagents must be 1 or more.");
        assert_eq!(Config::parse("max_subagents = 1").unwrap().max_subagents, Some(1));
    }

    #[test]
    fn a_price_counts_each_token_once() {
        let config = |price: &str| {
            Config::parse(&format!("[providers.a]\nbase_url = \"http://a\"\nmodels = [{{ id = \"m\", price = {{ {price} }} }}]"))
        };
        let price = |text: &str| config(text).unwrap().providers["a"].models[0].price;
        // 100 new tokens, 1000 from the cache, 10 written to it.
        let usage = Usage { input: 1110, output: 50, reasoning: None, cached: 1000, written: 10, cost: 0.0 };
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
