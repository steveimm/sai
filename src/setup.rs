use std::collections::BTreeMap;
use std::fs::{File, Permissions};
use std::io::Write;
use std::net::IpAddr;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use anyhow::{Context, Result, bail};
use futures_util::future::join_all;
use reqwest::{StatusCode, Url};
use serde_json::{Map, Value, json};

use crate::config::{Config, Effort, Kind, Model, Price, Provider, lock_sai_dir};
use crate::config_text::{self, Draft, Step, gap, key, quote};
use crate::llm::{ask_models, claude, list_models, read_models};
use crate::text::display_path;

/// Domains that exist only in a local network, where few servers have https.
const LOCAL_DOMAINS: [&str; 5] = [".local", ".lan", ".internal", ".home.arpa", ".localhost"];

// Keys of a model in the config.
const EXTRA_BODY: &str = "extra_body";
const TEMPLATE_KWARGS: &str = "chat_template_kwargs";

/// A model and its server, as the user describes them in the interface.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Entry {
    pub base_url: String,
    /// The key, or `${NAME}`. Empty for a server without one, or whose key is already in the config.
    pub api_key: String,
    pub id: String,
    pub name: String,
    pub levels: Vec<&'static str>,
    /// What the chat template of the model gets. `$thinking` and `$effort` stand for the level, see `llm`.
    pub template_kwargs: Map<String, Value>,
    pub context_window: Option<u64>,
    pub images: bool,
    pub price: Price,
}

/// Whether the template kwargs have a placeholder, such as `$thinking`.
pub fn has(kwargs: &Map<String, Value>, placeholder: &str) -> bool {
    json!(kwargs).to_string().contains(&format!("\"{placeholder}\""))
}

impl Entry {
    /// Adds the model to the end of the config, where the rest of the file stays as the user wrote it. Returns `provider/model`.
    pub fn save(&self) -> Result<String> {
        let _lock = lock_sai_dir()?;
        let text = Config::read()?;
        let (lines, name) = self.lines(&text)?;
        append(&text, &lines, !self.api_key.is_empty())?;
        Ok(name)
    }

    /// What to add to the text of a config, and `provider/model`.
    fn lines(&self, text: &str) -> Result<(String, String)> {
        let config = Config::parse(text)?;
        let has_model = |provider: &Provider| provider.models.iter().any(|model| model.id == self.id);
        let is_same = |provider: &Provider| provider.is_for(&self.base_url, &self.api_key) && has_model(provider);
        if let Some((name, _)) = config.providers.iter().find(|(_, provider)| is_same(provider)) {
            bail!("{}. Change it with /provider {name}/{}", already_there(name, &self.id), self.id);
        }

        let same = config.provider_for(&self.base_url, &self.api_key);
        let access = |provider: &Provider| (provider.written_key(), provider.headers.clone());
        // A provider without models offers all of its server, and would lose them with the first one described.
        let can_grow = |provider: &Provider| {
            !provider.models.is_empty() && provider.is_for(&self.base_url, &self.api_key) && same.map(access) == Some(access(provider))
        };
        let known = config.providers.iter().filter(|(_, provider)| can_grow(provider)).map(|(name, _)| (name.as_str(), String::new()));
        let new = new_name(&self.base_url, &config.providers);
        let server = self.server(&new, same)?;

        // A list of models in brackets cannot grow at the end of the file, so the server gets a second entry then.
        for (name, server) in known.chain([(new.as_str(), server)]) {
            let lines = format!("{}{server}[[providers.{}.models]]\n{}", gap(text), key(name), self.model()?);
            let is_added = |config: Config| config.providers.get(name).is_some_and(has_model);
            if Config::parse(&format!("{text}{lines}")).is_ok_and(is_added) {
                return Ok((lines, format!("{name}/{}", self.id)));
            }
        }
        bail!(closed(&Config::path()))
    }

    /// An entry for the server, with the key and the headers that the config already has for it.
    fn server(&self, name: &str, same: Option<&Provider>) -> Result<String> {
        let typed = || Provider { api_key: Some(self.api_key.clone()).filter(|key| !key.is_empty()), ..Provider::default() };
        let same = same.cloned().unwrap_or_else(typed);
        let mut lines = format!("[providers.{name}]\nbase_url = {}\n", quote(&self.base_url));
        for (name, value) in [("api_key", same.api_key), ("api_key_env", same.api_key_env)] {
            if let Some(value) = value {
                lines.push_str(&format!("{name} = {}\n", quote(&value)));
            }
        }
        if !same.headers.is_empty() {
            lines.push_str(&format!("headers = {}\n", toml::Value::try_from(&same.headers)?));
        }
        Ok(lines + "\n")
    }

    fn model(&self) -> Result<String> {
        let mut lines = format!("id = {}\n", quote(&self.id));
        if !self.name.is_empty() && self.name != self.id {
            lines.push_str(&format!("name = {}\n", quote(&self.name)));
        }
        if let Some(window) = self.context_window {
            lines.push_str(&format!("context_window = {window}\n"));
        }
        if self.images {
            lines.push_str("images = true\n");
        }
        if let Some(price) = self.price_text() {
            lines.push_str(&format!("price = {price}\n"));
        }
        if let Some(effort) = self.effort_text(&Effort::default()) {
            lines.push_str(&format!("effort = {effort}\n"));
        }
        if !self.template_kwargs.is_empty() {
            lines.push_str(&format!("extra_body = {{ {TEMPLATE_KWARGS} = {} }}\n", self.kwargs_text()?));
        }
        Ok(lines)
    }

    // The values of a model in TOML.

    fn price_text(&self) -> Option<String> {
        let prices = prices(&self.price).into_iter().filter(|(_, price)| *price > 0.0);
        let prices: Vec<String> = prices.map(|(name, price)| format!("{name} = {price}")).collect();
        (!prices.is_empty()).then(|| format!("{{ {} }}", prices.join(", ")))
    }

    /// Keeps what the config says for the levels that it already has.
    fn effort_text(&self, old: &Effort) -> Option<String> {
        if self.levels.is_empty() {
            return None;
        }
        // Nothing is sent for a listed `off`, so the server has to be told, unless `$thinking` does that.
        let is_told = !self.levels.contains(&"off") || old.levels().contains(&"off") || has(&self.template_kwargs, "$thinking");
        if matches!(old, Effort::Names(_)) && is_told {
            return Some(toml::Value::from(self.levels.clone()).to_string());
        }
        let value = |level: &str| {
            let known = matches!(old, Effort::Values(_)).then(|| old.value(level)).flatten();
            let known = known.and_then(|value| toml::Value::try_from(value).ok());
            known.unwrap_or_else(|| if level == "off" { "none" } else { level }.into())
        };
        let levels: Vec<String> = self.levels.iter().map(|level| format!("{level} = {}", value(level))).collect();
        Some(format!("{{ {} }}", levels.join(", ")))
    }

    fn kwargs_text(&self) -> Result<String> {
        let problem = "The template kwargs have a value that config.toml cannot hold, such as null or a very large number. Remove it.";
        Ok(toml::Value::try_from(&self.template_kwargs).ok().context(problem)?.to_string())
    }
}

/// The prices with their names in the config.
fn prices(price: &Price) -> [(&'static str, f64); 4] {
    let Price { input, output, cached_input, cache_write } = *price;
    [("input", input), ("output", output), ("cached_input", cached_input), ("cache_write", cache_write)]
}

/// Why a provider cannot get this model.
pub fn already_there(provider: &str, id: &str) -> String {
    format!("{provider}/{id} is already in {}", display_path(&Config::path()))
}

/// Why nothing was written for an entry.
pub fn has_changed(name: &str) -> String {
    format!("{name} has changed in the config.")
}

/// What the config says about a model or a program when the user sees it, with all that goes when it is removed.
#[derive(Debug, Clone, PartialEq)]
pub struct Seen {
    /// The full name of a model, or the ID of the kind of a program.
    pub name: String,
    /// The provider that is removed with its last model.
    pub last_of: Option<String>,
    said: toml::Value,
}

impl Seen {
    /// None when the config does not have it.
    pub fn load(name: &str) -> Result<Option<Self>> {
        Self::find(&Config::read()?, name)
    }

    fn find(text: &str, name: &str) -> Result<Option<Self>> {
        let config = Config::parse(text)?;
        let table: toml::Table = toml::from_str(text)?;
        let mut providers = table.get("providers").and_then(toml::Value::as_table).cloned().unwrap_or_default();
        if let Some((provider, server, index)) = find_model(&config, name) {
            // Another model of this provider can change in the meantime.
            let mut said = providers.remove(provider).context("The provider is in the config")?;
            let models = said.as_table_mut().and_then(|provider| provider.remove("models"));
            let model = models.as_ref().and_then(|models| models.get(index)).cloned().context("The model is in the config")?;
            let last_of = (server.models.len() == 1).then(|| provider.into());
            return Ok(Some(Self { name: name.into(), last_of, said: toml::Value::Array(vec![said, model]) }));
        }
        providers.retain(|provider, _| programs(&config, name).any(|program| program == provider));
        Ok((!providers.is_empty()).then(|| Self { name: name.into(), last_of: None, said: providers.into() }))
    }

    /// Reads the text of the config, which has to say the same as when the user has seen it.
    fn check(&self, text: &str) -> Result<Config> {
        if Self::find(text, &self.name)?.as_ref() != Some(self) {
            bail!(has_changed(&self.name));
        }
        Config::parse(text)
    }

    /// Whether this is the model, or one of the program. `config` still has the provider.
    pub fn has_model(&self, config: &Config, model: &str) -> bool {
        let is_of = |provider: &str| model.strip_prefix(provider).is_some_and(|rest| rest.starts_with('/'));
        self.name == model || programs(config, &self.name).any(is_of)
    }

    /// Removes it from the config. The last model takes its provider with it, which would offer all models of its server otherwise.
    pub fn remove(&self) -> Result<()> {
        let _lock = lock_sai_dir()?;
        config_text::write(&self.removed(&Config::read()?)?, false)
    }

    fn removed(&self, text: &str) -> Result<String> {
        let config = self.check(text)?;
        let whole = |draft: &mut Draft, provider: &str| draft.remove(&[Step::Name("providers"), Step::Name(provider)]);
        let remove = |draft: &mut Draft| match find_model(&config, &self.name) {
            Some((provider, _, index)) if self.last_of.is_none() => draft.remove(&place(provider, index)),
            Some((provider, ..)) => whole(draft, provider),
            None => programs(&config, &self.name).try_for_each(|provider| whole(draft, provider)),
        };
        config_text::edit(text, remove).with_context(by_hand)
    }
}

/// What the user has to do when sai cannot change an entry.
fn by_hand() -> String {
    format!("sai cannot change this entry. Do it in {}", display_path(&Config::path()))
}

fn servers(config: &Config) -> impl Iterator<Item = (&String, &Provider)> {
    config.providers.iter().filter(|(_, provider)| provider.kind == Kind::OpenaiChatCompletions)
}

/// The full names of the models that the config describes for servers, with their addresses.
pub fn described(config: &Config) -> impl Iterator<Item = (String, &str)> {
    servers(config)
        .flat_map(|(name, provider)| provider.models.iter().map(move |model| (format!("{name}/{}", model.id), provider.base_url.as_str())))
}

/// The provider of a model by its full name, and its place in the list there.
fn find_model<'a>(config: &'a Config, name: &str) -> Option<(&'a str, &'a Provider, usize)> {
    servers(config).find_map(|(provider, server)| {
        let id = name.strip_prefix(provider.as_str())?.strip_prefix('/')?;
        Some((provider.as_str(), server, server.models.iter().position(|model| model.id == id)?))
    })
}

/// The names of the providers for a program.
pub fn programs<'a>(config: &'a Config, kind: &str) -> impl Iterator<Item = &'a str> {
    let is_program = move |provider: &Provider| provider.kind != Kind::OpenaiChatCompletions && provider.kind.id() == kind;
    config.providers.iter().filter(move |(_, provider)| is_program(provider)).map(|(name, _)| name.as_str())
}

fn place(provider: &str, index: usize) -> [Step<'_>; 4] {
    [Step::Name("providers"), Step::Name(provider), Step::Name("models"), Step::At(index)]
}

/// A model in the config that the user changes.
#[derive(Debug, Clone)]
pub struct Described {
    pub seen: Seen,
    /// What the form has before the user changes it.
    pub entry: Entry,
    pub provider: String,
    pub server: Provider,
    /// The IDs of the other models of the provider.
    pub others: Vec<String>,
}

impl Described {
    /// None when the config does not have the model.
    pub fn load(name: &str) -> Result<Option<Self>> {
        Self::find(&Config::read()?, name)
    }

    pub fn find(text: &str, name: &str) -> Result<Option<Self>> {
        let config = Config::parse(text)?;
        let (Some(seen), Some((provider, server, index))) = (Seen::find(text, name)?, find_model(&config, name)) else {
            return Ok(None);
        };
        let mut server = server.clone();
        let model = server.models.remove(index);
        let others = std::mem::take(&mut server.models).into_iter().map(|model| model.id).collect();
        let entry = Entry {
            base_url: server.base_url.clone(),
            api_key: server.written_key().unwrap_or_default(),
            id: model.id,
            name: model.name.unwrap_or_default(),
            levels: model.effort.levels(),
            template_kwargs: model.extra_body.get(TEMPLATE_KWARGS).and_then(Value::as_object).cloned().unwrap_or_default(),
            context_window: model.context_window,
            images: model.images,
            price: model.price,
        };
        Ok(Some(Self { seen, entry, provider: provider.into(), server, others }))
    }

    /// Writes what differs from the entry into the config. Returns the full name of the model after that.
    pub fn save(&self, new: &Entry) -> Result<String> {
        let _lock = lock_sai_dir()?;
        let has_secret = new.api_key != self.entry.api_key && !new.api_key.is_empty();
        config_text::write(&self.changed(&Config::read()?, new)?, has_secret)?;
        Ok(format!("{}/{}", self.provider, new.id))
    }

    fn changed(&self, text: &str, new: &Entry) -> Result<String> {
        let config = self.seen.check(text)?;
        let (provider, server, index) = find_model(&config, &self.seen.name).with_context(by_hand)?;
        let kwargs = new.kwargs_text()?;
        let place = place(provider, index);
        config_text::edit(text, |draft| {
            self.edit_server(draft, &place[..2], new)?;
            self.edit_model(draft, &place, new, &server.models[index].effort, &kwargs)
        })
        .with_context(by_hand)
    }

    fn edit_server(&self, draft: &mut Draft, server: &[Step], new: &Entry) -> Option<()> {
        if new.base_url != self.entry.base_url {
            draft.set(server, "base_url", Some(&quote(&new.base_url)))?;
        }
        if new.api_key != self.entry.api_key {
            let has = |draft: &Draft, name| draft.get(server).is_some_and(|server| server.get(name).is_some());
            if has(draft, "api_key_env") && !has(draft, "api_key") && !new.api_key.is_empty() {
                // So its place and its comment stay.
                draft.rename(server, "api_key_env", "api_key")?;
            }
            draft.set(server, "api_key_env", None)?;
            draft.set(server, "api_key", (!new.api_key.is_empty()).then(|| quote(&new.api_key)).as_deref())?;
        }
        Some(())
    }

    fn edit_model(&self, draft: &mut Draft, model: &[Step], new: &Entry, effort: &Effort, kwargs: &str) -> Option<()> {
        let old = &self.entry;
        if new.id != old.id {
            draft.set(model, "id", Some(&quote(&new.id)))?;
        }
        if new.name != old.name {
            let is_own = !new.name.is_empty() && new.name != new.id;
            draft.set(model, "name", is_own.then(|| quote(&new.name)).as_deref())?;
        }
        if new.context_window != old.context_window {
            draft.set(model, "context_window", new.context_window.map(|window| window.to_string()).as_deref())?;
        }
        if new.images != old.images {
            draft.set(model, "images", Some(if new.images { "true" } else { "false" }))?;
        }

        let inside = |name| [model, &[Step::Name(name)]].concat();
        for ((name, new_price), (_, old_price)) in prices(&new.price).into_iter().zip(prices(&old.price)) {
            if new_price != old_price {
                match draft.get(&inside("price")) {
                    Some(_) => draft.set(&inside("price"), name, Some(&new_price.to_string()))?,
                    None => draft.set(model, "price", new.price_text().as_deref())?,
                }
            }
        }
        if new.levels != old.levels {
            draft.set(model, "effort", new.effort_text(effort).as_deref())?;
        }
        if new.template_kwargs != old.template_kwargs {
            let value = (!new.template_kwargs.is_empty()).then_some(kwargs);
            let keys = draft.get(&inside(EXTRA_BODY)).and_then(toml::Value::as_table).map(toml::Table::len);
            match value {
                Some(kwargs) if keys.is_none() => draft.set(model, EXTRA_BODY, Some(&format!("{{ {TEMPLATE_KWARGS} = {kwargs} }}")))?,
                // A table with a header of its own stays and is empty then.
                None if keys == Some(1) => {
                    let removed = draft.set(model, EXTRA_BODY, None);
                    removed.or_else(|| draft.set(&inside(EXTRA_BODY), TEMPLATE_KWARGS, None))?;
                }
                _ => draft.set(&inside(EXTRA_BODY), TEMPLATE_KWARGS, value)?,
            }
        }
        Some(())
    }
}

/// Checks the login and asks the program for its models.
pub async fn check_program(kind: Kind) -> Result<()> {
    if kind == Kind::ClaudeCode {
        claude::check_login().await?;
    }
    list_models("", &Provider { kind, ..Provider::default() }).await.map(drop)
}

/// Adds a program to the end of the config. Returns whether it was not there yet.
pub fn add_program(kind: Kind) -> Result<bool> {
    let _lock = lock_sai_dir()?;
    let text = Config::read()?;
    let Some(lines) = program(&text, kind)? else { return Ok(false) };
    append(&text, &lines, false)?;
    Ok(true)
}

fn program(text: &str, kind: Kind) -> Result<Option<String>> {
    let config = Config::parse(text)?;
    if config.has_provider(kind) {
        return Ok(None);
    }
    let id = kind.id();
    Ok(Some(format!("{}[providers.{}]\ntype = \"{id}\"\n", gap(text), free_name(id, &config.providers))))
}

/// Adds lines to the end of the config, whose text is `text`. A secret makes the file private.
fn append(text: &str, lines: &str, has_secret: bool) -> Result<()> {
    let path = Config::path();
    if Config::parse(&format!("{text}{lines}")).is_err() {
        bail!(closed(&path));
    }
    let write = || {
        let mut file = File::options().append(true).create(true).mode(0o600).open(&path)?;
        if has_secret {
            file.set_permissions(Permissions::from_mode(0o600))?;
        }
        let length = file.metadata()?.len();
        file.write_all(lines.as_bytes()).inspect_err(|_| {
            // With half a line at its end, the config would be invalid.
            let _ = file.set_len(length);
        })
    };
    write().with_context(|| format!("Cannot write {}", display_path(&path)))
}

/// Why a valid file does not take new lines.
fn closed(path: &Path) -> String {
    let path = display_path(path);
    format!("All providers in {path} are in one pair of brackets, so sai cannot add to them. Write each one below its own [providers.name]")
}

/// Names a provider after its host, such as `deepseek` for `api.deepseek.com`, and `local` when it has only an address.
fn new_name(base_url: &str, taken: &BTreeMap<String, Provider>) -> String {
    let url = Url::parse(base_url).ok();
    let host = url.as_ref().and_then(Url::domain).unwrap_or_default();
    let label = host.trim_start_matches("www.").trim_start_matches("api.").split('.').next().unwrap_or_default();
    free_name(if label.is_empty() || label == "localhost" { "local" } else { label }, taken)
}

/// The name, or the same with a number when a provider has it already.
fn free_name(name: &str, taken: &BTreeMap<String, Provider>) -> String {
    let numbered = (2..).map(|number| format!("{name}-{number}"));
    std::iter::once(name.to_string()).chain(numbered).find(|name| !taken.contains_key(name)).expect("the numbers never end")
}

/// The addresses that the user can mean, the most likely one first.
/// The scheme and `/v1` can be left out, and the full address of the endpoint works too.
pub fn addresses(typed: &str) -> Result<Vec<String>> {
    let typed = typed.trim();
    if typed.is_empty() {
        bail!("Enter the address of the server, such as http://localhost:8000/v1");
    }
    let host = typed.split(['/', ':']).next().unwrap_or_default();
    let is_local = !host.contains('.') || host.parse::<IpAddr>().is_ok() || LOCAL_DOMAINS.iter().any(|domain| host.ends_with(domain));
    let scheme = if is_local { "http" } else { "https" };
    let address = if typed.contains("://") { typed.to_string() } else { format!("{scheme}://{typed}") };

    let url = Url::parse(&address).ok().filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host());
    let url = url.context("This is not an address. Enter one such as http://localhost:8000/v1")?;
    if url.query().is_some() || url.fragment().is_some() {
        bail!("Leave out the end of the address, from ? or # on.");
    }
    let address = url.as_str().trim_end_matches('/');
    let endpoint = ["/chat/completions", "/models"].iter().find_map(|end| address.strip_suffix(end));
    Ok(match endpoint {
        Some(address) => vec![address.trim_end_matches('/').into()],
        None if url.path() == "/" => vec![format!("{address}/v1"), address.into()],
        None => vec![address.into()],
    })
}

/// Asks a server which models it has, with the key and the headers that the config has for it or for `changed`, which the user edits.
/// Also returns which of the addresses is the right one, or the most likely one when there is no answer.
pub async fn find_models(
    addresses: Vec<String>,
    api_key: &str,
    changed: Option<&Provider>,
    config: &Config,
) -> (String, Result<Vec<Model>>) {
    let ask = |address: String| async move {
        let known = if changed.is_none() { config.provider_for(&address, api_key).cloned() } else { None };
        let new = || Provider { base_url: address.clone(), api_key: Some(api_key.into()), ..changed.cloned().unwrap_or_default() };
        let models = models_at(&address, &known.unwrap_or_else(new)).await;
        (address, models)
    };
    let mut answers = join_all(addresses.into_iter().map(ask)).await;
    let doubt = |(address, models): &(String, Result<Vec<Model>>)| match models {
        Ok(_) if config.provider_for(address, api_key).is_some() => 0,
        Ok(_) => 1,
        Err(_) if config.provider_for(address, api_key).is_some() => 2,
        Err(error) if !format!("{error:#}").contains("HTTP 404") => 3,
        Err(_) => 4,
    };
    let best = (0..answers.len()).min_by_key(|&index| doubt(&answers[index])).unwrap_or(0);
    answers.swap_remove(best)
}

/// The models of a server. One that redirects is an error, because a prompt loses its text at a 301 or 302.
async fn models_at(address: &str, provider: &Provider) -> Result<Vec<Model>> {
    let response = ask_models(provider).await?;
    match redirected(address, response.url()) {
        // find_models takes an address with this status last, because its path can be wrong.
        Some(other) if response.status() == StatusCode::NOT_FOUND => {
            bail!("The server redirects to {other}, which lists no models (HTTP 404). Use that address.")
        }
        Some(other) => bail!("The server redirects to {other}. Use that address."),
        None => read_models("", provider, response).await,
    }
}

/// The address to which a server has redirected the question for its models. An added slash is no other address.
fn redirected(address: &str, answered: &Url) -> Option<String> {
    let place = |url: &Url| url.origin().ascii_serialization() + url.path().trim_end_matches('/');
    let (asked, answered) = (place(&Url::parse(&format!("{address}/models")).ok()?), place(answered));
    let other = answered.strip_suffix("/models")?;
    (asked != answered).then(|| other.into())
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn at(base_url: &str) -> Entry {
        Entry { base_url: base_url.into(), id: "org/model".into(), ..Entry::default() }
    }

    /// The config after adding, and the name of the model.
    fn add(entry: &Entry, text: &str) -> (Config, String, String) {
        let (lines, name) = entry.lines(text).unwrap();
        (Config::parse(&format!("{text}{lines}")).unwrap(), name, lines)
    }

    #[test]
    fn claude_code_is_added_once() {
        let mut text = "[providers.claude-code]\nbase_url = \"http://a\"".to_string();
        text += &program(&text, Kind::ClaudeCode).unwrap().unwrap();
        assert!(text.ends_with("\"http://a\"\n\n[providers.claude-code-2]\ntype = \"claude-code\"\n"), "{text}");
        assert_eq!(program(&text, Kind::ClaudeCode).unwrap(), None);
    }

    #[test]
    fn a_model_is_written_with_all_that_was_entered() {
        let kwargs = json!({ "enable_thinking": "$thinking", "depth": 2, "tags": ["a"], "more": { "odd key": "it's \"x\"\\" } });
        let entry = Entry {
            api_key: "${KEY}".into(),
            name: "My \"model\"".into(),
            levels: vec!["off", "high"],
            template_kwargs: kwargs.as_object().unwrap().clone(),
            context_window: Some(1000),
            images: true,
            price: Price { input: 3.0, cached_input: 0.028, ..Price::default() },
            ..at("https://api.example.com/v1")
        };
        let (config, name, lines) = add(&entry, "");
        assert!(name == "example/org/model" && lines.starts_with("[providers.example]\n"), "{lines}");
        let provider = &config.providers["example"];
        let model = &provider.models[0];
        assert_eq!((provider.base_url.as_str(), provider.api_key.as_deref()), ("https://api.example.com/v1", Some("${KEY}")));
        assert_eq!((model.name.as_deref(), model.context_window, model.images), (Some("My \"model\""), Some(1000), true));
        assert_eq!((model.price, lines.contains("\nprice = { input = 3, cached_input = 0.028 }\n")), (entry.price, true));
        assert_eq!(model.extra_body["chat_template_kwargs"], kwargs);
        assert_eq!((model.effort.levels(), model.effort.value("off")), (vec!["off", "high"], None));

        // Without a placeholder, the server hears of `off` in the request.
        let (config, ..) = add(&Entry { template_kwargs: Map::new(), ..entry }, "");
        let effort = &config.providers["example"].models[0].effort;
        assert_eq!((effort.value("off"), effort.value("high")), (Some("none".into()), Some("high".into())));

        // Otherwise the template would hear nothing at the level off.
        let kwargs = json!({ "reasoning_effort": "$effort" }).as_object().unwrap().clone();
        let (config, ..) = add(&Entry { levels: vec!["off", "low"], template_kwargs: kwargs, ..at("http://a/v1") }, "");
        assert_eq!(config.providers["a"].models[0].effort.value("off"), Some("none".into()));
    }

    #[test]
    fn a_server_keeps_its_entry_as_long_as_a_model_can_be_added_to_it() {
        let server = "# mine\n[providers.gpu]\nbase_url = \"http://10.0.0.1/v1/\"\napi_key = \"k\"\n";
        let described = format!("{server}[[providers.gpu.models]]\nid = \"a\"\n\n[compaction]\nauto = false");
        let entry = at("http://10.0.0.1/v1");
        let (config, name, _) = add(&entry, &described);
        assert_eq!((name.as_str(), config.providers["gpu"].models.len(), config.compaction.auto), ("gpu/org/model", 2, false));

        let name = |entry: &Entry, text: &str| add(entry, text).1;
        assert_eq!(name(&Entry { api_key: "k".into(), ..entry.clone() }, &described), "gpu/org/model");
        assert_eq!(name(&Entry { api_key: "other".into(), ..entry.clone() }, &described), "local/org/model");
        assert_eq!(name(&entry, server), "local/org/model");

        // A list in brackets leads to a second entry, which gets the next models too. An entry with another key does not.
        let full = format!("{server}models = [{{ id = \"a\" }}]");
        let (_, first, lines) = add(&entry, &full);
        let open = "[providers.hall]\nbase_url = \"http://10.0.0.1/v1\"\n[[providers.hall.models]]\nid = \"a\"";
        let next = Entry { id: "next".into(), ..entry.clone() };
        assert_eq!((first.as_str(), name(&next, &format!("{full}{lines}\n{open}")).as_str()), ("local/org/model", "local/next"));

        // A new entry for the same server can reach it as the old one does.
        let hidden = "[providers.gpu]\nbase_url = \"http://10.0.0.1/v1\"\napi_key_env = \"KEY\"\nheaders = { \"X-A\" = \"b\" }";
        let (config, name, _) = add(&entry, hidden);
        let provider = &config.providers["local"];
        assert_eq!(
            (name.as_str(), provider.api_key_env.as_deref(), provider.headers["X-A"].as_str()),
            ("local/org/model", Some("KEY"), "b")
        );
        // The same key can be written in another way.
        let typed = Entry { api_key: "${KEY}".into(), ..entry.clone() };
        assert_eq!(add(&typed, hidden).2, add(&entry, hidden).2);
        assert_eq!(add(&typed, &format!("{hidden}\n[[providers.gpu.models]]\nid = \"a\"")).1, "gpu/org/model");

        let there = format!("{server}models = [{{ id = \"org/model\" }}]");
        assert!(entry.lines(&there).unwrap_err().to_string().starts_with("gpu/org/model is already in "));
        assert!(entry.lines("providers = {}\n").unwrap_err().to_string().contains("in one pair of brackets"));
    }

    /// The config after a change of a model in the form.
    fn edit(text: &str, name: &str, change: impl FnOnce(&mut Entry)) -> Result<String> {
        let described = Described::find(text, name).unwrap().unwrap();
        let mut entry = described.entry.clone();
        change(&mut entry);
        described.changed(text, &entry)
    }

    fn remove(text: &str, name: &str) -> Result<String> {
        Seen::find(text, name).unwrap().unwrap().removed(text)
    }

    const MINE: &str = "# mine\nmodel = \"gpu/a\"\n\n\
        [providers.gpu] # the large one\nbase_url = 'http://10.0.0.1/v1/' # lab\napi_key_env = \"KEY\" # from the vault\n\n\
        # first\n[[providers.gpu.models]]\nid = \"a\" # fast\nmax_tokens = 1000\nprice = { input = 1, output = 2.50 } # old\n\
        effort = { off = \"none\", high = \"xhigh\" }\n\
        extra_body = { temperature = 0.60, chat_template_kwargs = { think = \"$thinking\" } }\n# end of a\n\n\
        # second\n[[providers.gpu.models]]\nid = \"b\"\nreasoning = \"never\"\n\n\
        [compaction]\nauto = false\n";

    #[test]
    fn only_the_changed_fields_of_a_model_change_in_the_text() {
        assert_eq!(edit(MINE, "gpu/a", |_| {}).unwrap(), MINE);
        let kwargs = |text: &str| serde_json::from_str::<Map<String, Value>>(text).unwrap();
        type Change = Box<dyn Fn(&mut Entry)>;
        let changes: [(&str, Change, &str, &str); 14] = [
            ("gpu/a", Box::new(|entry| entry.id = "org/c".into()), "\"a\" # fast", "\"org/c\" # fast"),
            ("gpu/a", Box::new(|entry| entry.price.input = 0.5), "input = 1,", "input = 0.5,"),
            ("gpu/a", Box::new(|entry| entry.price.cached_input = 0.1), "output = 2.50 }", "output = 2.50, cached_input = 0.1 }"),
            (
                "gpu/a",
                Box::new(|entry| entry.levels = vec!["high", "max"]),
                "off = \"none\", high = \"xhigh\"",
                "high = \"xhigh\", max = \"max\"",
            ),
            ("gpu/a", Box::new(|entry| entry.levels = vec![]), "effort = { off = \"none\", high = \"xhigh\" }\n", ""),
            ("gpu/a", Box::new(move |entry| entry.template_kwargs = kwargs("{\"b\": 2}")), "{ think = \"$thinking\" }", "{ b = 2 }"),
            (
                "gpu/a",
                Box::new(|entry| entry.template_kwargs.clear()),
                "{ temperature = 0.60, chat_template_kwargs = { think = \"$thinking\" } }",
                "{ temperature = 0.60 }",
            ),
            ("gpu/a", Box::new(|entry| entry.context_window = Some(9)), "\"$thinking\" } }\n", "\"$thinking\" } }\ncontext_window = 9\n"),
            ("gpu/b", Box::new(|entry| entry.images = true), "\"never\"\n", "\"never\"\nimages = true\n"),
            ("gpu/b", Box::new(|entry| entry.price.output = 3.0), "\"never\"\n", "\"never\"\nprice = { output = 3 }\n"),
            (
                "gpu/b",
                Box::new(move |entry| entry.template_kwargs = kwargs("{\"b\": [1]}")),
                "\"never\"\n",
                "\"never\"\nextra_body = { chat_template_kwargs = { b = [1] } }\n",
            ),
            ("gpu/b", Box::new(|entry| entry.base_url = "http://h/v1".into()), "'http://10.0.0.1/v1/' # lab", "\"http://h/v1\" # lab"),
            ("gpu/b", Box::new(|entry| entry.api_key = "k".into()), "api_key_env = \"KEY\" # from", "api_key = \"k\" # from"),
            ("gpu/b", Box::new(|entry| entry.api_key.clear()), "api_key_env = \"KEY\" # from the vault\n", ""),
        ];
        for (name, change, before, after) in changes {
            assert_eq!(MINE.matches(before).count(), 1, "{before}");
            assert_eq!(edit(MINE, name, change).unwrap(), MINE.replace(before, after));
        }
    }

    #[test]
    fn a_model_in_another_form_is_changed_where_it_has_a_place() {
        let server = "[providers.a]\r\nbase_url = \"http://a\"\r\n";
        let tables = format!(
            "{server}[[providers.a.models]]\r\n  id = \"m\"\r\n[providers.a.models.price]\r\ninput = 1\r\n\
             [providers.a.models.extra_body.chat_template_kwargs]\r\nx = 1\r\n"
        );
        let prices = edit(&tables, "a/m", |entry| (entry.price.output, entry.images) = (2.0, true)).unwrap();
        assert_eq!(
            prices,
            tables.replace("input = 1\r\n", "input = 1\r\noutput = 2\r\n").replace("\"m\"\r\n", "\"m\"\r\n  images = true\r\n")
        );
        assert_eq!(edit(&tables, "a/m", |entry| entry.template_kwargs.clear()).unwrap_err().to_string(), by_hand());

        let braces = format!("{server}models = [{{ id = \"m\" }}, {{ id = \"n\" }}]\r\n");
        assert_eq!(edit(&braces, "a/n", |entry| entry.id = "o".into()).unwrap(), braces.replace("\"n\"", "\"o\""));
        assert_eq!(edit(&braces, "a/n", |entry| entry.images = true).unwrap(), braces.replace("\"n\"", "\"n\", images = true"));
        assert_eq!(remove(&braces, "a/n").unwrap_err().to_string(), by_hand());
    }

    #[test]
    fn what_the_user_wrote_in_braces_stays_or_the_change_is_refused() {
        let config = |model: &str| {
            format!("[providers]\na = {{ base_url = \"http://a\", api_key_env = \"K\", models = [{{ id = \"m\", {model} }}] }}\n")
        };
        let kwargs = |entry: &mut Entry| entry.template_kwargs = serde_json::from_str("{\"a\": 1}").unwrap();
        let clear = |entry: &mut Entry| entry.template_kwargs.clear();
        let key = |entry: &mut Entry| entry.api_key = "k".into();
        let added = "chat_template_kwargs = { a = 1 }";

        let body = config("extra_body = {\n  top_p = 0.90, # measured\n  x.y = 0x10,\n  temperature = 1e0, # never above 1\n}");
        let full = edit(&body, "a/m", kwargs).unwrap();
        assert_eq!(full, body.replace("1e0,", &format!("1e0, {added},")));
        assert_eq!(edit(&full, "a/m", clear).unwrap(), body);
        assert_eq!(edit(&body, "a/m", key).unwrap(), body.replace("api_key_env = \"K\"", "api_key = \"k\""));
        let dotted = config("extra_body = { temperature = 1e0, x.y = 0x10 }");
        assert_eq!(edit(&dotted, "a/m", kwargs).unwrap(), dotted.replace("0x10", &format!("0x10, {added}")));
        for (before, after) in [("{}", format!("{{ {added} }}")), ("{ # none\n}", format!("{{ {added} # none\n}}"))] {
            assert_eq!(edit(&config(&format!("extra_body = {before}")), "a/m", kwargs).unwrap(), config(&format!("extra_body = {after}")));
        }

        for (before, after) in [
            ("{ b = \"#1\", chat_template_kwargs = { a = \"#2\" }, c = 1e0 }", "{ b = \"#1\", c = 1e0 }"),
            ("{\n  b = 1, # one\n  chat_template_kwargs = { a = 1 },\n  c = 1e0, # two\n}", "{\n  b = 1, # one\n  c = 1e0, # two\n}"),
            ("{\n  b = 1e0,\n  chat_template_kwargs = { a = 1 },\n}", "{\n  b = 1e0,\n}"),
        ] {
            assert_eq!(edit(&config(&format!("extra_body = {before}")), "a/m", clear).unwrap(), config(&format!("extra_body = {after}")));
        }
        for body in [
            "{\n  b = 1, # one\n  chat_template_kwargs = { a = 1 }\n}",
            "{\n  b = 1,\n  chat_template_kwargs = { a = 1 }, # two\n}",
            "{\n  chat_template_kwargs = { a = 1 }, # two\n  b = 1\n}",
            "{ b = 1, chat_template_kwargs = {\n  a = 1, # two\n} }",
        ] {
            let text = config(&format!("extra_body = {body}"));
            assert_eq!(edit(&text, "a/m", clear).unwrap_err().to_string(), by_hand(), "{body}");
        }
        // A comment in the value would be lost with it.
        let text = config("extra_body = { chat_template_kwargs = {\n  b = 1, # two\n} }");
        assert_eq!(edit(&text, "a/m", kwargs).unwrap_err().to_string(), by_hand());

        let header = "[providers.a]\nbase_url = \"http://a\"\n[[providers.a.models]]\nid = \"m\"\n[providers.a.models.extra_body]\n";
        let full = format!("{header}{added}\n");
        assert_eq!((edit(header, "a/m", kwargs).unwrap(), edit(&full, "a/m", clear).unwrap()), (full.clone(), header.into()));
    }

    #[test]
    fn a_removed_entry_takes_only_its_own_lines() {
        let (first, second) = (MINE.find("[[providers").unwrap(), MINE.find("# second").unwrap());
        assert_eq!(remove(MINE, "gpu/a").unwrap(), format!("{}{}", &MINE[..first], &MINE[second..]));
        let without_b = remove(MINE, "gpu/b").unwrap();
        assert_eq!(without_b, MINE.replace("[[providers.gpu.models]]\nid = \"b\"\nreasoning = \"never\"\n\n", ""));
        // The provider goes with its last model, or it would offer all models of its server.
        let provider = MINE.find("[providers.gpu]").unwrap();
        assert_eq!(remove(&without_b, "gpu/a").unwrap(), format!("{}# second\n[compaction]\nauto = false\n", &MINE[..provider]));

        // `/provider` adds a model at the end, so other tables can be in between.
        let other = "[providers.b]\nbase_url = \"http://b\"\nmodels = [{ id = \"m\" }]\n";
        let apart = format!("[providers.a]\nbase_url = \"http://a\"\nheaders = {{}}\n\n{other}\n[[providers.a.models]]\nid = \"m\"\n");
        assert_eq!(remove(&apart, "a/m").unwrap(), other);
        assert_eq!(remove(&apart, "b/m").unwrap(), apart.replace(&format!("{other}\n"), ""));
        assert_eq!(remove(other, "b/m").unwrap(), "");

        // What was added and removed again leaves nothing.
        let (lines, name) = at("http://c/v1").lines(MINE).unwrap();
        assert_eq!(remove(&format!("{MINE}{lines}"), &name).unwrap(), MINE);
    }

    #[test]
    fn a_program_is_removed_by_its_type() {
        let text =
            "[providers.mine]\ntype = \"claude-code\"\n[[providers.mine.models]]\nid = \"haiku\"\n\n[providers.codex]\ntype = \"codex\"\n";
        assert_eq!(remove(text, "claude-code").unwrap(), "[providers.codex]\ntype = \"codex\"\n");
        assert_eq!(Seen::find(text, "mine/haiku").unwrap(), None);
        let config = Config::parse(text).unwrap();
        let seen = Seen::find(text, "claude-code").unwrap().unwrap();
        assert!(seen.has_model(&config, "mine/haiku") && !seen.has_model(&config, "codex/a") && described(&config).next().is_none());
        assert_eq!(remove("[providers]\nx = { type = \"codex\" }\n", "codex").unwrap_err().to_string(), by_hand());
    }

    #[test]
    fn an_entry_that_has_changed_in_between_stays() {
        let (model, program) = (Described::find(MINE, "gpu/a").unwrap().unwrap(), "[providers.codex]\ntype = \"codex\"\n");
        for (before, after) in [("max_tokens = 1000", "max_tokens = 2"), ("10.0.0.1", "10.0.0.2"), ("\"a\" # fast", "\"x\"")] {
            let text = MINE.replace(before, after);
            for changed in [model.changed(&text, &model.entry), model.seen.removed(&text)] {
                assert_eq!(changed.unwrap_err().to_string(), "gpu/a has changed in the config.");
            }
        }
        // Another model of the provider does not count.
        assert!(model.changed(&MINE.replace("\"never\"", "\"auto\""), &model.entry).is_ok());
        let seen = Seen::find(program, "codex").unwrap().unwrap();
        assert!(seen.removed(&format!("{program}models = [{{ id = \"m\" }}]\n")).is_err());
    }

    #[tokio::test]
    async fn the_most_likely_address_of_a_server_is_found() {
        // Knows only the address without `/v1`, and needs a key.
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", server.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = server.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let length = stream.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..length]).to_lowercase();
                let (status, body) = match request.starts_with("get /models ") {
                    false if request.starts_with("get /old/") => ("301 Moved Permanently\r\nlocation: /models", ""),
                    false if request.starts_with("get /moved/") => ("301 Moved Permanently\r\nlocation: /new/models?from=moved", ""),
                    false if request.starts_with("get /slash/models ") => ("307 Temporary Redirect\r\nlocation: /slash/models/", ""),
                    false if request.starts_with("get /slash/models/ ") => ("200 OK", r#"[{ "id": "m" }]"#),
                    false if !request.contains("bearer both") => ("404 Not Found", ""),
                    _ if request.contains("bearer right") || request.contains("bearer both") => {
                        ("200 OK", r#"{ "data": [{ "id": "m" }] }"#)
                    }
                    _ => ("401 Unauthorized", ""),
                };
                let head = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
                stream.write_all((head + body).as_bytes()).await.unwrap();
            }
        });
        let ask = |address: &str, key: &'static str, config: String| {
            let addresses = addresses(address).unwrap();
            async move { find_models(addresses, key, None, &Config::parse(&config).unwrap()).await }
        };

        let (address, models) = ask(&root, "wrong", String::new()).await;
        assert!(address == root && format!("{:#}", models.unwrap_err()).contains("HTTP 401"));
        let (address, models) = ask(&root, "right", String::new()).await;
        assert_eq!((address, models.unwrap()[0].config.id.as_str()), (root.clone(), "m"));
        // Prompts would fail there, and so does the list when it needs the key, which is not sent to another address.
        for key in ["right", "wrong"] {
            let error = ask(&format!("{root}/old/v1"), key, String::new()).await.1.unwrap_err();
            assert_eq!(error.to_string(), format!("The server redirects to {root}. Use that address."));
        }
        // A server without a list redirects its prompts too.
        let error = ask(&format!("{root}/moved"), "", String::new()).await.1.unwrap_err();
        assert_eq!(error.to_string(), format!("The server redirects to {root}/new, which lists no models (HTTP 404). Use that address."));
        assert_eq!(ask(&format!("{root}/slash"), "", String::new()).await.1.unwrap().len(), 1);
        // The key comes from the entry that the model would be added to.
        let provider = |name: &str, more: &str| format!("[providers.{name}]\nbase_url = \"{root}\"\n{more}\n");
        let config = provider("a", "api_key = \"wrong\"") + &provider("b", "api_key = \"right\"\nmodels = [{ id = \"n\" }]");
        assert!(ask(&root, "", config).await.1.is_ok());

        // A server that the config knows stays the same one, also when it answers at both addresses or is down.
        assert_eq!(ask(&root, "both", String::new()).await.0, format!("{root}/v1"));
        assert_eq!(ask(&root, "both", provider("a", "api_key = \"both\"")).await.0, root);
        let config = "[providers.a]\nbase_url = \"http://127.0.0.1:9\"".to_string();
        assert_eq!(ask("127.0.0.1:9", "", config).await.0, "http://127.0.0.1:9");
        assert_eq!(ask("127.0.0.1:9", "", String::new()).await.0, "http://127.0.0.1:9/v1");
    }

    #[test]
    fn providers_are_named_after_their_host() {
        let taken =
            Config::parse("[providers.local]\nbase_url = \"http://a\"\n[providers.local-2]\nbase_url = \"http://b\"").unwrap().providers;
        for (url, name) in [
            ("https://api.deepseek.com/v1", "deepseek"),
            ("https://openrouter.ai/api/v1", "openrouter"),
            ("http://gpu-1:8000/v1", "gpu-1"),
            ("http://localhost:8000/v1", "local-3"),
            ("http://[::1]:8000/v1", "local-3"),
        ] {
            assert_eq!(new_name(url, &taken), name);
        }
    }

    #[test]
    fn an_address_can_be_incomplete() {
        let first = |typed: &str| addresses(typed).map(|found| found[0].clone()).unwrap_or_default();
        for (typed, address) in [
            ("localhost:8000", "http://localhost:8000/v1"),
            ("10.0.0.1:8000/v1/", "http://10.0.0.1:8000/v1"),
            (" api.deepseek.com ", "https://api.deepseek.com/v1"),
            ("https://openrouter.ai/api/v1/chat/completions/", "https://openrouter.ai/api/v1"),
            ("HTTP://gpu/", "http://gpu/v1"),
            ("gpu.local:8000", "http://gpu.local:8000/v1"),
            ("ftp://a", ""),
            ("https://a/v1/chat/completions?version=1", ""),
            ("", ""),
        ] {
            assert_eq!(first(typed), address, "{typed}");
        }
        assert_eq!(addresses("http://a").unwrap(), ["http://a/v1", "http://a"]);
        assert_eq!(addresses("http://a/v2").unwrap(), ["http://a/v2"]);
        // Who enters the whole endpoint knows that there is no `/v1`.
        assert_eq!(addresses("http://a/chat/completions").unwrap(), ["http://a"]);
    }
}
