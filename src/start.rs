use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context, Result, bail};
use futures_util::future::join_all;

use crate::agent::events::Events;
use crate::agent::prompt;
use crate::agent::{Agent, Choice, Role, Shared};
use crate::config::{Config, Model, State, sai_dir};
use crate::docs;
use crate::llm::list_models;
use crate::llm::message::Message;
use crate::mcp::Mcp;
use crate::session::{self, Entry, Session};
use crate::tools::web::Web;
use crate::{Open, Options};

/// Everything that lives as long as the process.
pub fn shared(options: &Options) -> Result<(Arc<Shared>, Events, Option<String>)> {
    let config = Config::load()?;
    let (mut state, error) = match State::load() {
        Ok(state) => (state, None),
        Err(error) => (State::cautious(), Some(error)),
    };
    state.permissions = options.permissions.unwrap_or(state.permissions);
    // Without them sai still works, and the model says so when it cannot read one.
    let _ = docs::install();
    let warning = error.map(|error| format!("{error:#}. Permissions are set to {}.", state.permissions.name()));
    let events = Events::default();
    let shared = Shared {
        models: RwLock::new(config.models().into_iter().map(Arc::new).collect()),
        asked: Mutex::new(options.model.clone()),
        mcp: Mcp::default(),
        config,
        state: RwLock::new(state),
        without_schema: Mutex::default(),
        web: Web::default(),
        files: Default::default(),
        events: events.clone(),
        interactive: !options.print,
    };
    Ok((Arc::new(shared), events, warning))
}

pub fn open_session(open: &Open, cwd: &Path) -> Result<Session> {
    match open {
        Open::New | Open::Choose => Ok(Session::new(cwd)),
        Open::Latest => match session::list(Some(cwd)).first() {
            Some(info) => resume(&info.path, cwd),
            None => bail!("There is no session in this folder yet."),
        },
        Open::Given(session) => resume(&session::find(session)?.path, cwd),
    }
}

/// What the model hears when nothing recorded which tasks were lost. A crash leaves their processes running.
const REOPENED: &str = "The session was opened again. Background tasks and subagents without a result until here will not report one, \
                        but their processes may still run.";

/// Opens a saved session. It continues in `cwd` when its own folder no longer exists.
pub fn resume(path: &Path, cwd: &Path) -> Result<Session> {
    let mut session = Session::open(path)?;
    if !session.cwd.is_dir() {
        let message = Message::folder_changed(&session.cwd, cwd);
        session.set_cwd(cwd)?;
        session.push(Entry::Message { message })?;
    }
    if session.may_have_tasks() {
        // With a full disk, the session can still be read. The next entry writes them or shows the error.
        let _ = session.push(Entry::Message { message: Message::Note { text: REOPENED.into() } });
        let _ = session.push(Entry::Closed);
    }
    Ok(session)
}

/// Asks the servers of providers without configured models what they offer. Returns what failed.
pub async fn discover_models(shared: &Shared) -> Vec<String> {
    let open = shared.config.providers.iter().filter(|(_, provider)| provider.models.is_empty());
    let lists = join_all(open.map(|(name, provider)| async move { (name, list_models(name, provider).await) })).await;
    let mut failed = Vec::new();
    for (name, list) in lists {
        match list {
            Ok(models) => {
                let mut known = shared.models.write().unwrap();
                known.retain(|model| model.provider != *name);
                known.extend(models.into_iter().map(Arc::new));
            }
            Err(error) => failed.push(format!("Cannot list the models of {name}. {error:#}")),
        }
    }
    failed
}

/// The models to start with, the most wanted first: the one asked for, that of the session, the last one used and the configured one.
fn wanted(shared: &Shared, session: &Session) -> Vec<String> {
    let asked = shared.asked.lock().unwrap().clone();
    let last = session.last_model().map(|(model, _)| model.to_string());
    let used = shared.state.read().unwrap().model.clone();
    [asked, last, used, shared.config.model.clone()].into_iter().flatten().collect()
}

/// The first wanted model that is available, or the first of all.
/// Comes with a warning when the most wanted one is not available.
pub fn choose(shared: &Shared, session: &Session) -> Option<(Choice, Option<String>)> {
    let names = wanted(shared, session);
    let first = || shared.models.read().unwrap().first().cloned();
    let model = names.iter().find_map(|name| shared.find_model(name)).or_else(first)?;
    let last = session.last_model().filter(|(name, level)| *name == model.name() && model.config.effort.levels().contains(level));
    let level = last.map(|(_, level)| level.to_string()).unwrap_or_else(|| default_level(shared, &shared.state.read().unwrap(), &model));

    let asked = shared.asked.lock().unwrap().take();
    let missing = names.first().filter(|name| shared.find_model(name).is_none());
    let warning = missing.map(|name| match asked {
        Some(_) => shared.unknown_model(name),
        None => format!("The model {name} is not available. Using {}.", model.name()),
    });
    Some((Choice { model, level }, warning))
}

/// Whether `choose` finds the model that is wanted most, also before the servers have listed theirs.
pub fn is_settled(shared: &Shared, session: &Session) -> bool {
    let models = shared.models.read().unwrap();
    match wanted(shared, session).first() {
        // Another server may have a model with the same ID, so an ID alone is not certain yet.
        Some(name) => models.iter().any(|model| model.name() == *name),
        None => !models.is_empty(),
    }
}

/// The level last used with this model, or the configured one, as far as the model supports it.
pub fn default_level(shared: &Shared, state: &State, model: &Model) -> String {
    let wanted = state.effort.get(&model.name()).or(shared.config.effort.as_ref());
    model.config.effort.nearest(wanted.map_or("medium", String::as_str)).unwrap_or("off").into()
}

pub fn agent(shared: &Arc<Shared>, mut session: Session, choice: Option<Choice>) -> Arc<Agent> {
    if let Some(choice) = &choice
        && session.last_model() != Some((&choice.model.name(), choice.saved_level()))
    {
        // Kept for resuming. Nothing is written before the first message, so this cannot fail for a new session.
        let _ = session.push(Entry::Model { model: choice.model.name(), level: choice.saved_level().into() });
    }
    let system = prompt::system(&shared.config, &session.cwd, false);
    Agent::new(shared.clone(), session, system, choice, Role::Main)
}

/// What a config needs at least.
const EXAMPLE: &str = "\
[providers.local]
base_url = \"http://localhost:8000/v1\"
# api_key_env = \"MY_KEY\"";

pub fn no_model(shared: &Shared, failed: &[String]) -> anyhow::Error {
    let path = Config::path();
    let text = match shared.asked.lock().unwrap().as_deref() {
        _ if shared.config.providers.is_empty() => {
            let guide = sai_dir().join("docs/models.md");
            format!("Add a provider to {}, for example:\n\n{EXAMPLE}\n\nMore is in {}.", path.display(), guide.display())
        }
        Some(name) => shared.unknown_model(name),
        None => "No model is available.".into(),
    };
    anyhow::anyhow!("{}", [&[text], failed].concat().join("\n"))
}

pub fn current_dir() -> Result<std::path::PathBuf> {
    std::env::current_dir().context("The current folder no longer exists")
}
