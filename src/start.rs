use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::future::join_all;
use tokio::sync::Notify;

use crate::agent::events::Events;
use crate::agent::prompt;
use crate::agent::{Agent, Choice, Role, Shared};
use crate::config::{Config, Model, State, sai_dir};
use crate::docs;
use crate::llm::list_models;
use crate::llm::message::Message;
use crate::mcp::Mcp;
use crate::session::{self, Entry, Session};
use crate::text::display_path;
use crate::tools::web::Web;
use crate::{Open, Options};

static PANICKED: Notify = Notify::const_new();

/// Makes `panicked` report every panic. One in a task ends only the task, and what waits for it would wait forever.
pub fn watch_panics() {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        hook(info);
        PANICKED.notify_one();
    }));
}

/// Waits for a panic in any thread.
pub async fn panicked() {
    PANICKED.notified().await;
}

/// Everything that lives as long as the process.
pub fn shared(options: &Options) -> Result<(Arc<Shared>, Events, Option<String>)> {
    // Without them sai still works, and the model says so when it cannot read one.
    let _ = docs::install();
    let config = Config::load()?;
    if options.print && config.providers.is_empty() {
        bail!(no_provider());
    }
    let (mut state, error) = match State::load() {
        Ok(mut state) => {
            // As with the documentation, sai works without them.
            let _ = docs::install_skills(&mut state);
            (state, None)
        }
        Err(error) => (State::cautious(), Some(error)),
    };
    state.permissions = options.permissions.unwrap_or(state.permissions);
    let warning = error.map(|error| format!("{error:#}. Permissions are set to {}.", state.permissions.name()));
    let events = Events::default();
    let shared = Shared {
        config: RwLock::default(),
        models: RwLock::default(),
        asked: Mutex::new(options.model.clone()),
        mcp: Mcp::default(),
        state: RwLock::new(state),
        without_schema: Mutex::default(),
        web: Web::default(),
        files: Default::default(),
        limits: Mutex::default(),
        events: events.clone(),
        interactive: !options.print,
    };
    shared.set_config(config);
    Ok((Arc::new(shared), events, warning))
}

/// Says how to add the first provider.
fn no_provider() -> String {
    let (path, guide) = (display_path(&Config::path()), display_path(&sai_dir().join("docs/models.md")));
    format!("No provider is configured. Add one with /provider, or in {path} as {guide} describes.")
}

pub fn open_session(open: &Open, cwd: &Path) -> Result<Session> {
    match open {
        Open::New | Open::Choose => check_folder(cwd).map(|()| Session::new(cwd)),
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
    // After going back, the next message comes with these notes, see `Agent::changes`.
    let needs_notes = session.moved().is_none();
    if !session.cwd.is_dir() {
        check_folder(cwd)?;
        let message = Message::folder_changed(&session.cwd, cwd);
        session.set_cwd(cwd)?;
        if needs_notes {
            session.push(Entry::Message { message })?;
        }
    }
    if session.may_have_tasks() {
        // With a full disk, the session can still be read. The next entry writes them or shows the error.
        if needs_notes {
            let _ = session.push(Entry::Message { message: Message::Note { text: REOPENED.into() } });
        }
        let _ = session.push(Entry::Closed);
    }
    Ok(session)
}

/// Asks the servers of providers without configured models what they offer. Returns what failed.
pub async fn discover_models(shared: &Shared) -> Vec<String> {
    loop {
        let config = shared.config();
        let open = config.providers.iter().filter(|(_, provider)| provider.models.is_empty());
        let lists = join_all(open.map(|(name, provider)| async move { (name, list_models(name, provider).await) })).await;

        let mut known = shared.models.write().unwrap();
        // The config was loaded again in the meantime, so other servers may have to be asked.
        if !Arc::ptr_eq(&config, &shared.config()) {
            continue;
        }
        let mut failed = Vec::new();
        for (name, list) in lists {
            match list {
                Ok(models) => {
                    known.retain(|model| model.provider != *name);
                    known.extend(models.into_iter().map(Arc::new));
                }
                Err(error) => failed.push(format!("Cannot list the models of {name}. {error:#}")),
            }
        }
        return failed;
    }
}

/// The models to start with, the most wanted first: the one asked for, that of the session, the last one used and the configured one.
/// Each is a name and the model, if it is available.
fn wanted(shared: &Shared, session: &Session) -> Vec<(String, Option<Arc<Model>>)> {
    let written = |name: String| (name.clone(), shared.find_model(&name));
    let stored = |name: String| (name.clone(), shared.model_named(&name));

    let asked = shared.asked.lock().unwrap().clone().map(written);
    let last = session.last_model().map(|(model, _)| stored(model.into()));
    let used = shared.state.read().unwrap().model.clone().map(stored);
    let configured = shared.config().model.clone().map(written);
    [asked, last, used, configured].into_iter().flatten().collect()
}

/// The first wanted model that is available, or the first of all.
/// Comes with a warning when the most wanted one is not available.
pub fn choose(shared: &Shared, session: &Session) -> Option<(Choice, Option<String>)> {
    let wanted = wanted(shared, session);
    let first = || shared.models.read().unwrap().first().cloned();
    let model = wanted.iter().find_map(|(_, model)| model.clone()).or_else(first)?;
    let level = level(shared, session, &model);

    let asked = shared.asked.lock().unwrap().take();
    let missing = wanted.iter().take_while(|(_, model)| model.is_none()).count();
    let warning = wanted.first().filter(|_| missing > 0).map(|(name, _)| {
        let problem = match asked {
            Some(_) => shared.unknown_model(name),
            None => format!("The model {name} is not available."),
        };
        format!("{problem} Using {}.", model.name())
    });
    // A wrong name after `-m` counts for nothing, so the next one is what the user wants.
    let is_fallback = missing > usize::from(asked.is_some());
    Some((Choice { model, level, is_fallback }, warning))
}

/// Whether `choose` finds the model that is wanted most and the classifier is known, also before the servers have listed their models.
pub fn is_settled(shared: &Shared, session: &Session) -> bool {
    if !shared.knows_classifier() {
        return false;
    }
    match wanted(shared, session).first() {
        // Another server may have a model with the same ID, so an ID alone is not certain yet.
        Some((name, _)) => shared.model_named(name).is_some(),
        None => !shared.models.read().unwrap().is_empty(),
    }
}

/// The level of the session with this model, the one last used with it or the configured one, as far as the model supports it.
pub fn level(shared: &Shared, session: &Session, model: &Model) -> String {
    let (name, config, state) = (model.name(), shared.config(), shared.state.read().unwrap());
    let own = session.last_model().filter(|(last, level)| *last == name && !level.is_empty()).map(|(_, level)| level);
    let wanted = own.or(state.effort.get(&name).or(config.effort.as_ref()).map(String::as_str));
    model.config.effort.nearest(wanted.unwrap_or("medium")).unwrap_or("off").into()
}

pub fn agent(shared: &Arc<Shared>, mut session: Session, choice: Option<Choice>) -> Arc<Agent> {
    if let Some(entry) = choice.as_ref().and_then(|choice| choice.entry(&session)) {
        // Kept for resuming. Nothing is written before the first message, so this cannot fail for a new session.
        let _ = session.push(entry);
    }
    let system = prompt::system(shared, &session.cwd, false);
    Agent::new(shared.clone(), session, system, choice, Role::Main)
}

pub fn no_model(shared: &Shared, failed: &[String]) -> anyhow::Error {
    if shared.config().providers.is_empty() {
        return anyhow!(no_provider());
    }
    let text = match shared.asked.lock().unwrap().as_deref() {
        Some(name) => shared.unknown_model(name),
        None => "No model is available.".into(),
    };
    anyhow!("{}", [&[text], failed].concat().join("\n"))
}

pub fn current_dir() -> Result<PathBuf> {
    std::env::current_dir().context("The current folder no longer exists")
}

/// Sessions, requests and updates of background tasks have the working directory as text.
pub fn check_folder(path: &Path) -> Result<()> {
    if path.to_str().is_none() {
        bail!("Cannot work in {}. This path is not valid UTF-8, so rename the folder first.", display_path(path));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::config::Mode;

    fn config(text: &str) -> Config {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn a_new_config_keeps_the_model_of_the_session_as_far_as_it_can() {
        let shared = Shared::in_memory();
        let mut session = Session::new(Path::new("/"));
        session.push(Entry::Model { model: "p/m".into(), level: "high".into() }).unwrap();
        let choose_with = |models: &str| {
            shared.set_config(config(&format!("effort = \"low\"\n[providers.p]\nbase_url = \"http://a\"\nmodels = [{models}]")));
            let (Choice { model, level, .. }, warning) = choose(&shared, &session).unwrap();
            (model.name(), model.config.window(), level, warning)
        };

        let new = choose_with("{ id = \"m\", context_window = 9, effort = [\"low\", \"medium\"] }");
        assert_eq!(new, ("p/m".into(), 9, "medium".into(), None));
        let (name, .., warning) = choose_with("{ id = \"other\" }");
        assert_eq!((name.as_str(), warning.as_deref()), ("p/other", Some("The model p/m is not available. Using p/other.")));

        *shared.asked.lock().unwrap() = Some("typo".into());
        let (.., warning) = choose_with("{ id = \"other\" }");
        assert_eq!(warning.as_deref(), Some("There is no model named typo. Available: p/other. Using p/other."));
    }

    #[test]
    fn only_auto_mode_waits_for_the_model_that_checks_calls() {
        let shared = Shared::in_memory();
        shared.set_config(config(
            "[providers.p]\nbase_url = \"http://a\"\nmodels = [{ id = \"m\" }]\n[providers.q]\nbase_url = \"http://b\"",
        ));
        let is_settled = |permissions, classifier: &str| {
            *shared.state.write().unwrap() = State { permissions, classifier: Some(classifier.into()), ..State::default() };
            super::is_settled(&shared, &Session::new(Path::new("/")))
        };
        assert!(!is_settled(Mode::Auto, "q/other") && is_settled(Mode::Auto, "p/m"));
        assert!(is_settled(Mode::Yolo, "q/other") && is_settled(Mode::Manual, "q/other"));
    }

    #[tokio::test]
    async fn a_list_of_models_that_was_asked_for_by_an_old_config_is_dropped() {
        let shared = Shared::in_memory();
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        shared.set_config(config(&format!("[providers.p]\nbase_url = \"http://{}\"", server.local_addr().unwrap())));

        let reply = async {
            let (mut stream, _) = server.accept().await.unwrap();
            stream.read_buf(&mut Vec::new()).await.unwrap();
            shared.set_config(config("[providers.p]\nbase_url = \"http://a\"\nmodels = [{ id = \"new\" }]"));
            let body = "{\"data\": [{\"id\": \"old\"}]}";
            let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
            stream.write_all(format!("{head}{body}").as_bytes()).await.unwrap();
        };
        let both = async { tokio::join!(discover_models(&shared), reply) };
        let (failed, ()) = tokio::time::timeout(Duration::from_secs(20), both).await.unwrap();
        let names: Vec<String> = shared.models.read().unwrap().iter().map(|model| model.name()).collect();
        assert_eq!((failed.is_empty(), names), (true, vec!["p/new".to_string()]));
    }

    #[test]
    fn a_wrong_name_after_m_does_not_make_the_next_wanted_model_a_fallback() {
        let shared = Shared::in_memory();
        shared.set_config(config("[providers.p]\nbase_url = \"http://a\"\nmodels = [{ id = \"m\" }]"));
        let is_fallback = |used: &str| {
            *shared.asked.lock().unwrap() = Some("typo".into());
            shared.state.write().unwrap().model = Some(used.into());
            let (choice, warning) = choose(&shared, &Session::new(Path::new("/"))).unwrap();
            assert_eq!(warning.unwrap(), "There is no model named typo. Available: p/m. Using p/m.");
            choice.is_fallback
        };
        assert_eq!([is_fallback("p/m"), is_fallback("p/gone")], [false, true]);
    }
}
