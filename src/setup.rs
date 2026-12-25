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

use crate::config::{Config, Kind, Model, Price, Provider, lock_sai_dir};
use crate::llm::{ask_models, claude, list_models, read_models};
use crate::text::display_path;

/// Domains that exist only in a local network, where few servers have https.
const LOCAL_DOMAINS: [&str; 5] = [".local", ".lan", ".internal", ".home.arpa", ".localhost"];

/// A model and its server, as the user describes them in the interface.
#[derive(Debug, Clone, Default)]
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
            bail!("{name}/{} is already in {}. Change it there.", self.id, display_path(&Config::path()));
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
        let Price { input, output, cached_input, cache_write } = self.price;
        let prices = [("input", input), ("output", output), ("cached_input", cached_input), ("cache_write", cache_write)];
        let prices: Vec<String> =
            prices.iter().filter(|(_, price)| *price > 0.0).map(|(name, price)| format!("{name} = {price}")).collect();
        if !prices.is_empty() {
            lines.push_str(&format!("price = {{ {} }}\n", prices.join(", ")));
        }

        // Nothing is sent for a listed `off`, so the server has to be told, unless `$thinking` does that.
        let list = |item: fn(&&str) -> String| self.levels.iter().map(item).collect::<Vec<_>>().join(", ");
        if self.levels.contains(&"off") && !has(&self.template_kwargs, "$thinking") {
            let levels = list(|level| format!("{level} = \"{}\"", if *level == "off" { "none" } else { level }));
            lines.push_str(&format!("effort = {{ {levels} }}\n"));
        } else if !self.levels.is_empty() {
            lines.push_str(&format!("effort = [{}]\n", list(|level| format!("\"{level}\""))));
        }
        if !self.template_kwargs.is_empty() {
            let body = toml::Value::try_from(json!({ "chat_template_kwargs": self.template_kwargs })).ok();
            let problem = "The template kwargs have a value that config.toml cannot hold, such as null or a very large number. Remove it.";
            lines.push_str(&format!("extra_body = {}\n", body.context(problem)?));
        }
        Ok(lines)
    }
}

/// Whether somebody is signed in to Claude Code, and whether this version works with sai.
pub async fn check_claude_code() -> Result<()> {
    claude::check_login().await?;
    list_models("", &Provider { kind: Kind::ClaudeCode, ..Provider::default() }).await.map(drop)
}

/// Adds Claude Code to the end of the config. Returns whether it was not there yet.
pub fn add_claude_code() -> Result<bool> {
    let _lock = lock_sai_dir()?;
    let text = Config::read()?;
    let Some(lines) = claude_code(&text)? else { return Ok(false) };
    append(&text, &lines, false)?;
    Ok(true)
}

/// What adds Claude Code to the text of a config, unless it is there already.
fn claude_code(text: &str) -> Result<Option<String>> {
    let config = Config::parse(text)?;
    if config.has_claude_code() {
        return Ok(None);
    }
    Ok(Some(format!("{}[providers.{}]\ntype = \"claude-code\"\n", gap(text), free_name("claude-code", &config.providers))))
}

/// What stands between the text of the config and new lines at its end.
pub fn gap(text: &str) -> &'static str {
    match text {
        _ if text.trim().is_empty() => "",
        _ if text.ends_with('\n') => "\n",
        _ => "\n\n",
    }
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
    format!(
        "All providers in {path} are in one pair of brackets, so sai cannot add to them. Write each one below its own [providers.name]."
    )
}

pub fn quote(text: &str) -> String {
    toml::Value::from(text).to_string()
}

pub fn key(name: &str) -> String {
    let is_bare = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if !name.is_empty() && name.chars().all(is_bare) { name.into() } else { quote(name) }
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
        bail!("Enter the address of the server, such as http://localhost:8000/v1.");
    }
    let host = typed.split(['/', ':']).next().unwrap_or_default();
    let is_local = !host.contains('.') || host.parse::<IpAddr>().is_ok() || LOCAL_DOMAINS.iter().any(|domain| host.ends_with(domain));
    let scheme = if is_local { "http" } else { "https" };
    let address = if typed.contains("://") { typed.to_string() } else { format!("{scheme}://{typed}") };

    let url = Url::parse(&address).ok().filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host());
    let url = url.context("This is not an address. Enter one such as http://localhost:8000/v1.")?;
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

/// Asks a server which models it has, with the key and the headers that the config already has for it.
/// Also returns which of the addresses is the right one, or the most likely one when there is no answer.
pub async fn find_models(addresses: Vec<String>, api_key: &str, config: &Config) -> (String, Result<Vec<Model>>) {
    let ask = |address: String| async move {
        let known = config.provider_for(&address, api_key).cloned();
        let new = || Provider { base_url: address.clone(), api_key: Some(api_key.into()), ..Provider::default() };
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
        text += &claude_code(&text).unwrap().unwrap();
        assert!(text.ends_with("\"http://a\"\n\n[providers.claude-code-2]\ntype = \"claude-code\"\n"), "{text}");
        assert_eq!(claude_code(&text).unwrap(), None);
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
            async move { find_models(addresses, key, &Config::parse(&config).unwrap()).await }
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
