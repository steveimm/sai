use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use tokio::sync::Notify;

use crate::agent::events::Events;
use crate::agent::{Agent, Choice, Role, Shared};
use crate::agent::{prompt, subagent};
use crate::config::{Config, Model, Provider, State, sai_dir};
use crate::docs;
use crate::llm::list_models;
use crate::llm::message::Message;
use crate::session::{self, Entry, Session};
use crate::text::display_path;
use crate::{Open, Options};

/// The name of the terminal in the page of `sai serve`, as `TERM_PROGRAM` has it.
pub const BROWSER: &str = "sai";

/// The browser can be on another computer than sai, and it says when its colors change, see `Order::Recolor`.
pub fn is_in_browser() -> bool {
    std::env::var("TERM_PROGRAM").is_ok_and(|name| name == BROWSER)
}

pub const LOGO: [&str; 6] = [
    "███████╗  █████╗  ██╗",
    "██╔════╝ ██╔══██╗ ██║",
    "███████╗ ███████║ ██║",
    "╚════██║ ██╔══██║ ██║",
    "███████║ ██║  ██║ ██║",
    "╚══════╝ ╚═╝  ╚═╝ ╚═╝",
];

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
    let warning = error.map(|error| format!("{error:#}. Permissions are set to {}", state.permissions.name()));
    let events = Events::default();
    let shared = Shared {
        state: RwLock::new(state),
        asked: Mutex::new(options.model.clone()),
        events: events.clone(),
        interactive: !options.print,
        ..Shared::default()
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
const REOPENED: &str = "The session was opened again. Background tasks without a result until here will not report one, \
                        but their processes may still run.";
/// What is written to a subagent that works is not saved until it reads it.
const UNREAD: &str = "One that was working may not have read the last messages from you or the user.";

/// Opens a saved session.
pub fn resume(path: &Path, cwd: &Path) -> Result<Session> {
    let mut session = Session::open(path)?;
    leave_lost_folder(&mut session, cwd)?;
    Ok(session)
}

/// Continues a saved session in `cwd` when its own folder no longer exists.
fn leave_lost_folder(session: &mut Session, cwd: &Path) -> Result<()> {
    if session.cwd.is_dir() {
        return Ok(());
    }
    check_folder(cwd)?;
    // After going back, the next message comes with this note, see `Agent::changes`.
    let needs_note = session.moved().is_none();
    let message = Message::folder_changed(&session.cwd, cwd);
    session.set_cwd(cwd)?;
    if needs_note {
        session.push(Entry::Message { message })?;
    }
    Ok(())
}

/// Records that a crash has ended all tasks. When a session is left, `Agent::drive` does that.
fn record_crash(agent: &Agent) {
    let paused = agent.paused_note().map(|note| format!("\n{note}\n{UNREAD}")).unwrap_or_default();
    let mut session = agent.session();
    if !session.may_have_tasks() {
        return;
    }
    // With a full disk, the session can still be read. The next entry writes them or shows the error.
    if session.moved().is_none() {
        let _ = session.push(Entry::Message { message: Message::Note { text: format!("{REOPENED}{paused}") } });
    }
    let _ = session.push(Entry::Closed);
    drop(session);
    agent.update_context();
}

/// Asks the servers of providers without configured models what they offer. Returns what failed.
/// Each list can be used as soon as it has arrived, which `on_list` reports.
pub async fn discover_models(shared: &Shared, on_list: impl Fn()) -> Vec<String> {
    'config: loop {
        let config = shared.config();
        let is_open = |provider: &Provider| provider.models.is_empty();
        let open = config.providers.iter().filter(|(_, provider)| is_open(provider));
        let mut lists: FuturesUnordered<_> =
            open.map(|(name, provider)| async move { (name, list_models(name, provider).await) }).collect();
        let mut failed = Vec::new();
        while let Some((name, list)) = lists.next().await {
            let mut known = shared.models.write().unwrap();
            // The config was loaded again in the meantime, so other servers may have to be asked.
            if !Arc::ptr_eq(&config, &shared.config()) {
                continue 'config;
            }
            match list {
                Ok(models) => {
                    known.retain(|model| model.provider != *name);
                    known.extend(models.into_iter().map(Arc::new));
                    // The order does not depend on which server is faster: the models of the config, then the lists by provider.
                    known.sort_by_key(|model| (config.providers.get(&model.provider).is_none_or(is_open), model.provider.clone()));
                }
                Err(error) => failed.push(format!("Cannot list the models of {name}. {error:#}")),
            }
            drop(known);
            on_list();
        }
        failed.sort();
        return failed;
    }
}

/// The models to start with, the most wanted first: the one asked for, that of the session, the last one used and the configured one.
/// Each is a name and the model, if it is available.
fn wanted(shared: &Shared, session: &Session, asked: Option<String>) -> Vec<(String, Option<Arc<Model>>)> {
    let written = |name: String| (name.clone(), shared.find_model(&name));
    let stored = |name: String| (name.clone(), shared.model_named(&name));

    let asked = asked.map(written);
    let last = session.last_model().map(|(model, _)| stored(model.into()));
    let used = shared.state.read().unwrap().model.clone().map(stored);
    let configured = shared.config().model.clone().map(written);
    [asked, last, used, configured].into_iter().flatten().collect()
}

/// The first wanted model that is available, or the first of all.
/// Comes with a warning when the most wanted one is not available.
pub fn choose(shared: &Shared, session: &Session) -> Option<(Choice, Option<String>)> {
    let asked = shared.asked.lock().unwrap().clone();
    let found = first_available(shared, session, asked)?;
    shared.asked.lock().unwrap().take();
    Some(found)
}

/// The same for a subagent. The model named on the command line is for the main agent.
pub fn choose_for_subagent(shared: &Shared, session: &Session) -> Option<(Choice, Option<String>)> {
    first_available(shared, session, None)
}

fn first_available(shared: &Shared, session: &Session, asked: Option<String>) -> Option<(Choice, Option<String>)> {
    let wanted = wanted(shared, session, asked.clone());
    let first = || shared.models.read().unwrap().first().cloned();
    let model = wanted.iter().find_map(|(_, model)| model.clone()).or_else(first)?;
    let level = level(shared, session, &model);

    let missing = wanted.iter().take_while(|(_, model)| model.is_none()).count();
    let warning = wanted.first().filter(|_| missing > 0).map(|(name, _)| {
        let problem = match asked {
            Some(_) => shared.unknown_model(name),
            None => format!("The model {name} is not available."),
        };
        format!("{problem}\nUsing {}", model.name())
    });
    // A wrong name after `-m` counts for nothing, so the next one is what the user wants.
    let is_fallback = missing > usize::from(asked.is_some());
    Some((Choice { model, level, is_fallback }, warning))
}

/// The model and the level that a session had last, if the model is available.
pub fn last_choice(shared: &Shared, session: &Session) -> Option<Choice> {
    let model = shared.model_named(session.last_model()?.0)?;
    Some(Choice { level: level(shared, session, &model), model, is_fallback: false })
}

/// Whether `choose` finds the model that is wanted most and the classifier is known, also before the servers have listed their models.
pub fn is_settled(shared: &Shared, session: &Session) -> bool {
    if !shared.knows_classifier() {
        return false;
    }
    let asked = shared.asked.lock().unwrap().clone();
    match wanted(shared, session, asked).first() {
        // Another server may have a model with the same ID, so an ID alone is not certain yet.
        Some((name, _)) => shared.model_named(name).is_some(),
        // The first of all is certain only when the config names it.
        None => shared.config().providers.values().any(|provider| !provider.models.is_empty()),
    }
}

/// The level of the session with this model, the one last used with it or the configured one, as far as the model supports it.
pub fn level(shared: &Shared, session: &Session, model: &Model) -> String {
    let (name, config, state) = (model.name(), shared.config(), shared.state.read().unwrap());
    let own = session.last_model().filter(|(last, level)| *last == name && !level.is_empty()).map(|(_, level)| level);
    let wanted = own.or(state.effort.get(&name).or(config.effort.as_ref()).map(String::as_str));
    model.config.effort.nearest(wanted.unwrap_or("medium")).unwrap_or("off").into()
}

/// The main agent of a session, with the subagents that the session already has.
pub fn agent(shared: &Arc<Shared>, session: Session, choice: Option<Choice>) -> Arc<Agent> {
    let system = prompt::system(shared, &session.cwd, None);
    let agent = Agent::new(shared.clone(), session, system, choice, Role::Main);
    subagent::reopen(&agent);
    record_crash(&agent);
    agent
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

/// The real path of a folder that the user or the model has named, if an agent can work there.
pub fn find_folder(path: &Path) -> Result<PathBuf> {
    let context = || format!("Cannot open {}", display_path(path));
    let folder = path.canonicalize().with_context(context)?;
    check_folder(&folder)?;
    std::fs::read_dir(&folder).with_context(context)?;
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;
    use crate::config::Mode;

    fn config(text: &str) -> Config {
        toml::from_str(text).unwrap()
    }

    fn names(shared: &Shared) -> Vec<String> {
        shared.models.read().unwrap().iter().map(|model| model.name()).collect()
    }

    /// Waits for a request.
    async fn asked(server: &TcpListener) -> TcpStream {
        let (mut stream, _) = server.accept().await.unwrap();
        stream.read_buf(&mut Vec::new()).await.unwrap();
        stream
    }

    /// Answers a request for the models of a server.
    async fn list(mut stream: TcpStream, id: &str) {
        let body = format!("{{\"data\": [{{\"id\": \"{id}\"}}]}}");
        let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
        stream.write_all(format!("{head}{body}").as_bytes()).await.unwrap();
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
        assert_eq!((name.as_str(), warning.as_deref()), ("p/other", Some("The model p/m is not available.\nUsing p/other")));

        *shared.asked.lock().unwrap() = Some("typo".into());
        let (.., warning) = choose_with("{ id = \"other\" }");
        assert_eq!(warning.as_deref(), Some("There is no model named typo. Available: p/other\nUsing p/other"));
    }

    #[test]
    fn a_subagent_does_not_take_the_model_named_on_the_command_line() {
        let shared = Shared::in_memory();
        shared.set_config(config("[providers.p]\nbase_url = \"http://a\"\nmodels = [{ id = \"other\" }, { id = \"m\" }]"));
        *shared.asked.lock().unwrap() = Some("other".into());
        let mut session = Session::new(Path::new("/"));
        for (own, expected) in [("p/m", ("p/m", None)), ("p/gone", ("p/other", Some("The model p/gone is not available.\nUsing p/other")))]
        {
            session.push(Entry::Model { model: own.into(), level: String::new() }).unwrap();
            let (choice, warning) = choose_for_subagent(&shared, &session).unwrap();
            assert_eq!((choice.model.name().as_str(), warning.as_deref()), expected);
            assert_eq!(choice.is_fallback, warning.is_some());
        }
        assert!(shared.asked.lock().unwrap().is_some());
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
            let stream = asked(&server).await;
            shared.set_config(config("[providers.p]\nbase_url = \"http://a\"\nmodels = [{ id = \"new\" }]"));
            list(stream, "old").await;
        };
        let both = async { tokio::join!(discover_models(&shared, || ()), reply) };
        let (failed, ()) = tokio::time::timeout(Duration::from_secs(20), both).await.unwrap();
        assert_eq!((failed.is_empty(), names(&shared)), (true, vec!["p/new".to_string()]));
    }

    #[tokio::test]
    async fn each_list_of_models_counts_as_soon_as_it_has_arrived() {
        let shared = Shared::in_memory();
        let servers = [TcpListener::bind("127.0.0.1:0").await.unwrap(), TcpListener::bind("127.0.0.1:0").await.unwrap()];
        let provider =
            |name: &str, server: &TcpListener| format!("[providers.{name}]\nbase_url = \"http://{}\"\n", server.local_addr().unwrap());
        shared.set_config(config(&(provider("slow", &servers[0]) + &provider("z", &servers[1]))));
        let is_settled = |wanted: Option<&str>| {
            shared.state.write().unwrap().model = wanted.map(String::from);
            super::is_settled(&shared, &Session::new(Path::new("/")))
        };

        let arrived = Notify::new();
        let replies = async {
            list(asked(&servers[1]).await, "m").await;
            arrived.notified().await;
            assert_eq!(names(&shared), ["z/m"]);
            // Without a wanted model, the first one of all is used, which can still come.
            assert!(is_settled(Some("z/m")) && !is_settled(Some("slow/m")) && !is_settled(None));
            list(asked(&servers[0]).await, "m").await;
        };
        let (failed, ()) = tokio::join!(discover_models(&shared, || arrived.notify_one()), replies);
        assert_eq!((failed.len(), names(&shared)), (0, vec!["slow/m".into(), "z/m".into()]));
    }

    #[test]
    fn a_wrong_name_after_m_does_not_make_the_next_wanted_model_a_fallback() {
        let shared = Shared::in_memory();
        shared.set_config(config("[providers.p]\nbase_url = \"http://a\"\nmodels = [{ id = \"m\" }]"));
        let is_fallback = |used: &str| {
            *shared.asked.lock().unwrap() = Some("typo".into());
            shared.state.write().unwrap().model = Some(used.into());
            let (choice, warning) = choose(&shared, &Session::new(Path::new("/"))).unwrap();
            assert_eq!(warning.unwrap(), "There is no model named typo. Available: p/m\nUsing p/m");
            choice.is_fallback
        };
        assert_eq!([is_fallback("p/m"), is_fallback("p/gone")], [false, true]);
    }
}
