use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Local};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::agent::memory;
use crate::agent::prompt::{self, SKILL_COMMAND};
use crate::agent::subagent::{self, Subagent};
use crate::agent::{Choice, Role};
use crate::browser;
use crate::config::{Config, Kind as ProviderKind, Mode, Model, State};
use crate::files::read_text;
use crate::llm::message::Message;
use crate::mcp;
use crate::process::background::{Status, WatchMode};
use crate::session::{self, Entry, Session};
use crate::setup::Seen;
use crate::start;
use crate::text::{
    clip, display_path, first_names, format_duration, format_interval, format_tokens, plain, plural, single_line, without_period,
};
use crate::tui::app::{App, Focus, Request, View};
use crate::tui::cell::{Cell, Icon, status_icon};
use crate::tui::click::{self, Hints};
use crate::tui::complete::{Command, typed_path};
use crate::tui::dialog::{Item, List, Pager, draw_frame, frame_rows, hint_area, inner_width, title};
use crate::tui::draft::{Image, Prompt};
use crate::tui::form::{FieldHit, FormHits};
use crate::tui::history;
use crate::tui::panel::SPLIT_WIDTH;
use crate::tui::provider::{Setup, provider_keys};
use crate::tui::row;
use crate::tui::theme::{ALT, ANSWER_KEYS, EDIT_KEY, bold, dim, error, hints};
use crate::tui::transcript::{Transcript, prompt_text};
use crate::tui::tree::Tree;
use crate::tui::usage;
use crate::tui::variables::Variable;

const PAGER_ROWS: u16 = 24;
const HELP_ROWS: usize = 20;
/// Running tasks that are named before a session is left.
const MAX_TASKS: usize = 8;
/// The most characters in the name of a session.
const MAX_NAME: usize = 100;
/// The authors of messages in lists.
const USER: &str = "You";
pub const ASSISTANT: &str = "Assistant";
/// The classifier entry that means the model of the session.
const SESSION_MODEL: &str = "";

/// What can follow a command, as the input box shows it.
#[derive(Clone, Copy, PartialEq)]
enum Argument {
    None,
    Optional(&'static str),
    Required(&'static str),
}

impl Argument {
    fn hint(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Optional(hint) | Self::Required(hint) => hint,
        }
    }
}

/// Name, description and argument.
const COMMANDS: [(&str, &str, Argument); 23] = [
    ("agents", "view subagents", Argument::None),
    ("bg", "view and stop background tasks", Argument::None),
    ("btw", "ask a side question, also while the agent works", Argument::Optional("[question]")),
    ("cd", "change the working directory", Argument::Required("<folder>")),
    ("compact", "summarize the conversation to free context", Argument::Optional("[focus]")),
    ("effort", "choose the effort", Argument::Optional("[level]")),
    ("env", "show and change environment variables", Argument::None),
    ("help", "show keys and commands", Argument::None),
    ("mcp", "show MCP servers and turn them on or off", Argument::None),
    ("memory", "show the notes of the agent and turn memory on or off", Argument::None),
    ("model", "choose the model", Argument::Optional("[name]")),
    ("new", "start a new session", Argument::None),
    ("permissions", "choose which tool calls need approval", Argument::Optional("[mode]")),
    ("pin", "keep a message in view", Argument::None),
    ("provider", "add, edit and remove models", Argument::Optional("[openai-chat-completions, claude-code, codex or a model]")),
    ("quit", "quit sai", Argument::None),
    ("recap", "show a short summary of the session", Argument::None),
    ("reload", "load the configuration again", Argument::None),
    ("rename", "name the session", Argument::Required("<name>")),
    ("resume", "continue another session", Argument::Optional("[id or name]")),
    ("skills", "show skills and turn them on or off", Argument::None),
    ("tree", "go back to a message or another branch", Argument::None),
    ("usage", "show the context, tokens, cost and limits", Argument::None),
];

/// How the line about memory in the header starts.
const MEMORY_FACT: &str = "Memory: ";

/// Other names of commands, which are not shown.
const ALIASES: [(&str, &str); 4] = [("clear", "new"), ("exit", "quit"), ("fork", "tree"), ("rewind", "tree")];

pub enum Dialog {
    List {
        kind: Kind,
        title: &'static str,
        list: List,
    },
    /// `list` is the dialog it was opened from, and `source` what changes while it is open.
    Text {
        title: String,
        pager: Pager,
        list: Option<Box<Dialog>>,
        source: Option<Source>,
    },
    /// `list` is the dialog that is shown again after the answer.
    Confirm {
        title: String,
        lines: Vec<Line<'static>>,
        then: Next,
        list: Option<Box<Dialog>>,
    },
    Setup(Box<Setup>),
    Variable(Box<Variable>),
}

/// Which action the user saw, even when a list or a form changes before the release.
#[derive(Debug, Clone, PartialEq)]
enum Page {
    List(Kind, Option<String>),
    Text(String, Option<Source>),
    Confirm(Next),
    Models(Option<String>),
    Setup(usize, Option<Icon>),
    Variable(usize, Option<Icon>),
}

#[derive(Debug, Clone, PartialEq)]
enum Action {
    Key(KeyEvent),
    Item { at: (u16, u16), id: String, key: KeyCode },
    Field(FieldHit),
}

#[derive(Debug, Clone, PartialEq)]
pub struct DialogHit {
    page: Page,
    action: Action,
}

impl DialogHit {
    pub fn is_step(&self) -> bool {
        matches!(&self.action, Action::Key(key) if click::is_step(*key))
    }
}

#[derive(Default)]
pub struct DialogHits {
    page: Option<Page>,
    keys: Hints,
    pub fields: FormHits,
}

impl DialogHits {
    pub fn hints<'a>(&mut self, area: Rect, pairs: impl IntoIterator<Item = (&'a str, &'a str)> + Clone) -> Line<'static> {
        // With only one row, a warning replaces the field.
        let warning = matches!(self.page, Some(Page::Setup(_, Some(_)) | Page::Variable(_, Some(_))));
        let has_body = area.height > frame_rows(1) + u16::from(warning);
        let shown = |(key, _): &(&str, &str)| has_body || *key == "esc";
        self.keys.clear();
        self.keys.add(hint_area(area), pairs.clone().into_iter().filter(shown));
        hints(pairs.into_iter().filter(shown))
    }
}

impl Dialog {
    fn page(&self) -> Page {
        let id = |list: &List| list.selected().map(|item| item.id.clone());
        match self {
            Self::List { kind, list, .. } => Page::List(*kind, id(list)),
            Self::Text { title, source, .. } => Page::Text(title.clone(), source.clone()),
            Self::Confirm { then, .. } => Page::Confirm(then.clone()),
            Self::Setup(setup) => match &setup.list {
                Some(list) => Page::Models(id(list)),
                None => Page::Setup(setup.form.focus(), setup.form.told()),
            },
            Self::Variable(variable) => Page::Variable(variable.form.focus(), variable.form.told()),
        }
    }

    /// The list on screen, if the dialog shows one.
    pub fn list(&mut self) -> Option<&mut List> {
        match self {
            Self::List { list, .. } => Some(list),
            Self::Setup(setup) => setup.list.as_mut(),
            Self::Text { .. } | Self::Confirm { .. } | Self::Variable(_) => None,
        }
    }

    /// Where the last frame had a text to type.
    pub fn typing_areas(&self, hits: &DialogHits) -> Vec<Rect> {
        let (list, form) = match self {
            Self::List { list, .. } => (Some(list), None),
            Self::Setup(setup) => (setup.list.as_ref(), Some(&setup.form)),
            Self::Variable(variable) => (None, Some(&variable.form)),
            Self::Text { .. } | Self::Confirm { .. } => (None, None),
        };
        // The list covers the form that it was opened from.
        match (list, form) {
            (Some(list), _) => vec![list.filter_area],
            (None, Some(form)) => form.text_areas(&hits.fields),
            (None, None) => Vec::new(),
        }
    }
}

/// A background task by its ID, or an MCP server by its name.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Task(String),
    Server(String),
}

/// The title of the dialog that changes when the limits arrive.
pub const USAGE: &str = "Usage";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Agents,
    Classifier,
    Effort,
    Help,
    Memory,
    Models,
    Permissions,
    Pins,
    Providers,
    Servers,
    Sessions { all: bool },
    Skills,
    Tasks,
    Tree,
    Variables,
}

/// The name and the argument of a line that starts with a slash.
pub fn split_command(text: &str) -> Option<(&str, &str)> {
    let line = text.strip_prefix('/')?;
    let (name, argument) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    Some((name, argument.trim()))
}

/// Whether a line in the input is a built-in command.
pub fn is_builtin(text: &str) -> bool {
    let name = split_command(text).map(|(name, _)| name);
    let names = COMMANDS.iter().map(|(name, ..)| *name).chain(ALIASES.iter().map(|(alias, _)| *alias));
    names.into_iter().any(|command| Some(command) == name)
}

pub fn is_alias(name: &str) -> bool {
    ALIASES.iter().any(|(alias, _)| *alias == name)
}

/// What happens once the user accepts that background work ends, or that something is deleted.
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    New,
    Open(PathBuf),
    Quit,
    DeleteNote(PathBuf),
    DeleteVariable(String),
    /// A model or a program in the config.
    Remove(Seen),
}

fn ago(time: SystemTime) -> String {
    let seconds = time.elapsed().unwrap_or_default().as_secs();
    match seconds {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86_400 => format!("{}h ago", seconds / 3600),
        86_400..2_592_000 => format!("{}d ago", seconds / 86_400),
        _ => DateTime::<Local>::from(time).format("%Y-%m-%d").to_string(),
    }
}

/// What the user typed, when the entry is a message of the user.
fn typed_prompt(entry: &Entry) -> Option<Prompt> {
    match entry {
        Entry::Message { message: Message::User { content } } => Some(Prompt::from_content(content.clone())),
        _ => None,
    }
}

impl App {
    /// Runs a built-in command, if there is one with this name.
    pub fn command(&mut self, typed: &str, argument: &str, images: &[Image]) -> Option<Result<()>> {
        let name = ALIASES.iter().find(|(alias, _)| *alias == typed).map_or(typed, |(_, name)| name);
        let (.., accepted) = COMMANDS.iter().find(|(command, ..)| *command == name)?;
        if *accepted == Argument::None && !argument.is_empty() {
            return Some(Err(anyhow!("/{typed} takes no argument.")));
        }
        match name {
            "agents" => self.open_agents(),
            "bg" => self.open_tasks(),
            "btw" => return Some(self.ask_aside(Prompt { text: argument.into(), images: images.to_vec() })),
            "cd" => return Some(self.change_dir(argument)),
            "compact" => self.compact(argument),
            "effort" if argument.is_empty() => return Some(self.open_effort()),
            "effort" => return Some(self.set_level(argument)),
            "env" => return Some(self.open_variables("")),
            "help" => self.open_help(),
            "mcp" => {
                // The files may have changed, for example because the agent has added a server.
                self.load_servers(false);
                self.open_list(Kind::Servers, "MCP servers", List::new(self.servers(), "No MCP servers are configured."));
            }
            "memory" => self.open_list(Kind::Memory, "Memory", List::new(self.memory_items(), "").with_switch()),
            "model" if argument.is_empty() => self.open_models(),
            "model" => return Some(self.set_model(argument)),
            "new" => return Some(self.leave(Next::New)),
            "permissions" if argument.is_empty() => self.open_permissions(),
            "permissions" => return Some(Mode::named(argument).map(|mode| self.set_mode(mode))),
            "pin" => self.open_pins(),
            "provider" => return Some(self.open_provider(argument)),
            "quit" => return Some(self.leave(Next::Quit)),
            "recap" => self.make_recap(),
            "reload" => return Some(self.reload()),
            "rename" => return Some(self.rename(argument)),
            "resume" if !argument.is_empty() => return Some(self.resume(argument)),
            "resume" => return Some(self.check_idle().map(|()| self.open_sessions(false))),
            "skills" => {
                // A skill may have been added or removed, and the agents hear of it with this.
                self.update_skills();
                let list = List::new(self.skill_items(), "There are no skills.").filterable();
                self.open_list(Kind::Skills, "Skills", list);
            }
            "tree" => return Some(self.open_tree()),
            "usage" => {
                self.open_text(USAGE, usage::lines(&self.agent), None);
                for kind in [ProviderKind::ClaudeCode, ProviderKind::Codex] {
                    let has_limits = self.shared.limits(kind).is_some_and(|plan| !plan.current().is_empty());
                    if has_limits || self.agent.provider_kind() == Some(kind) || self.agent.has_used(kind) {
                        self.ask_limits(kind);
                    }
                }
            }
            _ => return None,
        }
        Some(Ok(()))
    }

    fn compact(&mut self, focus: &str) {
        self.view(&self.agent.id.clone());
        if self.agent.is_running() {
            self.notify("Compacts when the agent is done.");
        }
        self.agent.request_compaction(focus.into());
    }

    fn make_recap(&mut self) {
        self.view(&self.agent.id.clone());
        if !self.agent.start_recap(self.settled.clone()) {
            self.notify("A recap is already being made.");
        }
    }

    pub fn open_list(&mut self, kind: Kind, title: &'static str, list: List) {
        self.dialog = Some(Dialog::List { kind, title, list });
    }

    pub fn open_text(&mut self, title: impl Into<String>, lines: Vec<Line<'static>>, source: Option<Source>) {
        self.dialog = Some(Dialog::Text { title: title.into(), pager: Pager::new(lines), list: None, source });
    }

    // Model and effort.

    /// Applies a choice to this process and saves it for later ones.
    pub fn save(&mut self, change: impl Fn(&mut State)) {
        change(&mut self.shared.state.write().unwrap());
        if let Err(error) = State::update(change) {
            self.tell(Icon::Stopped, format!("The choice is not saved. {error:#}"));
        }
    }

    pub fn toggle_thoughts(&mut self) {
        let shown = !self.shared.state.read().unwrap().thoughts;
        self.save(|state| state.thoughts = shown);
    }

    /// Asks the servers again, because one may have started since the last time.
    fn update_models(&mut self) {
        if self.is_listed {
            self.list_models();
        }
    }

    pub fn open_models(&mut self) {
        self.update_models();
        let current = self.current_model();
        let list = List::new(self.models(&current), "").filterable().select(&current);
        self.open_list(Kind::Models, "Model", list);
    }

    fn current_model(&self) -> String {
        self.shown().choice().map(|choice| choice.model.name()).unwrap_or_default()
    }

    fn models(&self, current: &str) -> Vec<Item> {
        let models = self.shared.models.read().unwrap();
        let item = |model: &Arc<Model>| {
            let name = model.name();
            let assumed = if model.config.context_window.is_none() { " assumed" } else { "" };
            let window = format!("{} context{assumed}", format_tokens(model.config.window()));
            let item = match &model.config.name {
                Some(label) => Item::new(&name, label, format!("{name} · {window}")),
                None => Item::new(&name, &name, window),
            };
            item.current(name == current)
        };
        models.iter().map(item).collect()
    }

    /// Applies a choice to the agent on screen. That of the main agent is also the default for later sessions.
    fn set_choice(&mut self, choice: Choice, default: impl Fn(&mut State)) {
        self.shown().set_choice(choice);
        if self.is_main() {
            self.settle();
            self.save(default);
        }
    }

    pub fn set_model(&mut self, name: &str) -> Result<()> {
        let model = self.shared.find_model(name).with_context(|| self.shared.unknown_model(name))?;
        let name = model.name();
        let level = start::level(&self.shared, &self.shown().session(), &model);
        self.set_choice(Choice { model, level, is_fallback: false }, |state| state.model = Some(name.clone()));
        self.show_limits();
        Ok(())
    }

    /// The choice of the agent on screen, when its model has effort levels.
    fn effort_choice(&self) -> Result<Choice> {
        let choice = self.shown().choice().context("No model is selected.")?;
        if choice.model.config.effort.levels().is_empty() {
            let name = choice.model.name();
            bail!("{name} has no effort levels. Add them to the config, such as effort = [\"low\", \"high\"]");
        }
        Ok(choice)
    }

    fn open_effort(&mut self) -> Result<()> {
        let level = self.effort_choice()?.level;
        self.open_list(Kind::Effort, "Effort", List::new(self.levels(), "").select(&level));
        Ok(())
    }

    fn levels(&self) -> Vec<Item> {
        let Some(Choice { model, level, .. }) = self.shown().choice() else { return Vec::new() };
        model.config.effort.levels().into_iter().map(|name| Item::new(name, name, "").current(name == level)).collect()
    }

    fn set_level(&mut self, level: &str) -> Result<()> {
        let mut choice = self.effort_choice()?;
        if !choice.model.config.effort.levels().contains(&level) {
            bail!("{} has no effort level {level}", choice.model.name());
        }
        choice.level = level.into();
        let name = choice.model.name();
        self.set_choice(choice, |state| drop(state.effort.insert(name.clone(), level.into())));
        Ok(())
    }

    pub fn cycle_effort(&mut self) -> Result<()> {
        let choice = self.effort_choice()?;
        let levels = choice.model.config.effort.levels();
        if levels.len() == 1 {
            self.notify(format!("{} has one effort level.", choice.model.name()));
            return Ok(());
        }
        let index = levels.iter().position(|level| *level == choice.level).map_or(0, |index| (index + 1) % levels.len());
        self.set_level(levels[index])
    }

    // Permissions.

    fn mode(&self) -> Mode {
        self.shared.state.read().unwrap().permissions
    }

    fn open_permissions(&mut self) {
        self.open_list(Kind::Permissions, "Permissions", List::new(self.modes(), "").select(self.mode().name()));
    }

    fn modes(&self) -> Vec<Item> {
        let current = self.mode();
        let mut items: Vec<Item> =
            Mode::ALL.iter().map(|mode| Item::new(mode.name(), mode.name(), mode.describe()).current(*mode == current)).collect();
        let classifier = self.shared.state.read().unwrap().classifier.clone();
        items.push(Item::new("classifier", "auto mode classifier", classifier.as_deref().unwrap_or("session model")));
        items
    }

    fn set_mode(&mut self, mode: Mode) {
        self.save(|state| state.permissions = mode);
        self.settle();
    }

    fn open_classifier(&mut self) {
        self.update_models();
        let current = self.current_classifier();
        let list = List::new(self.classifiers(&current), "").filterable().select(&current);
        self.open_list(Kind::Classifier, "Auto mode classifier", list);
    }

    fn current_classifier(&self) -> String {
        self.shared.state.read().unwrap().classifier.clone().unwrap_or_else(|| SESSION_MODEL.into())
    }

    fn classifiers(&self, current: &str) -> Vec<Item> {
        let mut items = self.models(current);
        items.insert(0, Item::new(SESSION_MODEL, "session model", "").current(current == SESSION_MODEL));
        items
    }

    // Sessions and folders.

    pub fn open_sessions(&mut self, all: bool) {
        let cwd = self.agent.cwd();
        let sessions = session::list((!all).then_some(cwd.as_path())).into_iter().filter(|session| session.id != self.agent.id);
        let item = |session: session::Info| {
            let place = if all { format!(" · {}", display_path(&session.cwd)) } else { String::new() };
            let detail = format!("{}{place}", ago(session.modified));
            let path = session.path.to_string_lossy();
            match session.name {
                Some(name) => Item::new(path, name, detail).more(session.title),
                None => Item::new(path, session.title, detail),
            }
        };
        let empty = if all { "There are no other sessions." } else { "There are no other sessions in this folder." };
        self.open_list(Kind::Sessions { all }, "Resume a session", List::new(sessions.map(item).collect(), empty).filterable());
    }

    fn rename(&mut self, argument: &str) -> Result<()> {
        let name = single_line(argument);
        if name.is_empty() {
            bail!("Add a name, such as /rename login page");
        }
        if name.chars().count() > MAX_NAME {
            bail!("The name is too long. It can have {MAX_NAME} characters.");
        }
        self.notify(format!("Named the session \"{name}\""));
        self.agent.push(Entry::Name { name });
        self.show_title();
        Ok(())
    }

    fn resume(&mut self, wanted: &str) -> Result<()> {
        let session = session::find(wanted)?;
        if session.id == self.agent.id {
            bail!("The session \"{wanted}\" is already open.");
        }
        self.leave(Next::Open(session.path))
    }

    pub fn check_idle(&self) -> Result<()> {
        if self.agent.is_running() || !self.agent.queue().messages.is_empty() {
            bail!("The agent is working. {}", self.interrupt_hint());
        }
        Ok(())
    }

    /// How to stop the work of the main agent. With a subagent on screen, esc goes back first.
    fn interrupt_hint(&self) -> &'static str {
        if self.is_main() { "Press esc to interrupt it first." } else { "Go back to Main with esc and interrupt it there first." }
    }

    /// Asks first when running commands or background work would end.
    pub fn leave(&mut self, next: Next) -> Result<()> {
        if !matches!(next, Next::Quit) {
            self.check_idle()?;
        }
        let tasks = self.running_tasks();
        if tasks.is_empty() {
            return self.proceed(next);
        }
        let what = plural(tasks.len(), "unfinished task", "unfinished tasks");
        let more = tasks.len().saturating_sub(MAX_TASKS);
        let mut lines: Vec<Line> = tasks.iter().take(MAX_TASKS).map(|task| Line::raw(single_line(task))).collect();
        if more > 0 {
            lines.push(Line::styled(format!("… {more} more"), dim()));
        }
        self.dialog = Some(Dialog::Confirm { title: format!("Leaving interrupts {what}"), lines, then: next, list: None });
        Ok(())
    }

    /// What leaving the session would interrupt.
    fn running_tasks(&self) -> Vec<String> {
        let answer = self.agent.is_running().then(|| "agent: still working".to_string());
        let commands = self.shells.iter().map(|shell| format!("command: {}", shell.command));
        answer.into_iter().chain(self.agent.task_labels()).chain(commands).collect()
    }

    fn proceed(&mut self, next: Next) -> Result<()> {
        // The agent can have started to work while the question was open.
        if matches!(next, Next::New | Next::Open(_)) {
            self.check_idle()?;
        }
        match next {
            Next::New => self.switch(Session::new(&self.agent.cwd())),
            // Its file is locked until then.
            Next::Open(path) if self.closing.iter().any(|(left, driver)| *left == path && !driver.is_finished()) => {
                bail!("The tasks of this session are still ending. Try again in a moment.")
            }
            Next::Open(path) => self.switch(start::resume(&path, &self.agent.cwd())?),
            Next::Quit => self.exit = Some(0),
            Next::DeleteNote(path) => {
                self.agent.delete_note(&path).with_context(|| format!("Cannot delete {}", display_path(&path)))?;
                self.show_memory();
                let items = self.memory_items();
                if let Some(Dialog::List { list, .. }) = &mut self.dialog {
                    list.set_items_after_deletion(items);
                }
            }
            Next::DeleteVariable(name) => self.delete_variable(&name)?,
            Next::Remove(seen) => self.remove_provider(&seen)?,
        }
        Ok(())
    }

    fn change_dir(&mut self, argument: &str) -> Result<()> {
        if argument.is_empty() {
            bail!("Name a folder, such as /cd src");
        }
        self.check_unused()?;
        let path = start::find_folder(&typed_path(argument, &self.shown().cwd()))?;
        if path == self.agent.cwd() {
            self.notify("This is already the working directory.");
            return Ok(());
        }
        self.agent.change_dir(&path);
        self.view(&self.agent.id.clone());
        self.enter_folder(true);
        Ok(())
    }

    /// Reads all files that configure sai again. An error in the config changes nothing.
    fn reload(&mut self) -> Result<()> {
        self.check_unused()?;
        let config = Config::load()?;
        let needs_restart = self.needs_restart(&config.env);
        self.use_config(config);
        // Subagents can be in other folders than the one that is entered now.
        self.shared.update_skills();
        self.agent.enter(&self.agent.cwd());
        self.enter_folder(true);
        self.notify("Reloaded the config, AGENTS.md, skills, notes and MCP servers.");
        if needs_restart {
            self.warn("Restart sai to apply the changes of [env]".into());
        }
        Ok(())
    }

    /// Fails while an agent uses the system prompt and the MCP servers.
    pub fn check_unused(&self) -> Result<()> {
        self.check_idle()?;
        if self.agent.subagents.has_active() {
            bail!("Subagents are running. Wait for them or stop them in /agents");
        }
        Ok(())
    }

    /// Loads what depends on the working directory.
    pub fn enter_folder(&mut self, retry_servers: bool) {
        self.load_servers(retry_servers);
        let cwd = self.agent.cwd();
        self.show_title();

        let mut prompts: Vec<String> =
            self.agent.session().entries().iter().filter_map(typed_prompt).map(|prompt| prompt.text_only()).collect();
        prompts.extend(history::load(&cwd));
        self.composer.set_history(prompts);
        self.set_side_folder(&cwd);
        self.main().set_cwd(&cwd);
        self.enter_shown_folder();

        self.show_header();
        let (_, failed) = prompt::context_files(&cwd);
        failed.into_iter().for_each(|text| self.warn(text));
    }

    /// Names the session or its folder in the title of the terminal.
    fn show_title(&mut self) {
        if browser::is_in_browser() {
            self.requests.push(Request::Report);
            return;
        }
        let cwd = self.agent.cwd();
        let folder = || cwd.file_name().map_or_else(|| "/".into(), |name| name.to_string_lossy().into_owned());
        let name = self.agent.session().name().map(String::from).unwrap_or_else(folder);
        let title = format!("sai · {}", name.replace(char::is_control, " "));
        self.requests.push(Request::Title(title));
    }

    /// Shows the header of the conversation as it is now, also in the views of its subagents, each for its own folder.
    pub fn show_header(&mut self) {
        let has_header = |view: &View| !matches!(view.agent.role, Role::Side(_));
        let mut headers = HashMap::new();
        let main = self.agent.id.clone();
        let key = |view: &View| (view.agent.cwd(), view.agent.id == main);
        for view in self.views.values().filter(|view| has_header(view)) {
            headers.entry(key(view)).or_insert_with_key(|(cwd, is_main)| self.header(cwd, *is_main));
        }
        for view in self.views.values_mut().filter(|view| has_header(view)) {
            if let Some(header) = headers.get(&key(view)) {
                view.transcript.set_header(header.clone());
            }
        }
    }

    /// Reads the skills again for all agents, the header and the input box.
    fn update_skills(&mut self) {
        self.shared.update_skills();
        self.load_skills();
        self.show_header();
    }

    /// Turns the skill of an item on or off. Each agent tells its model with the next message, also while it works.
    fn switch_skill(&mut self, name: &str) {
        let Some(skill) = self.skills.iter().find(|skill| skill.name == name) else { return };
        let (file, is_on) = (skill.path.clone(), skill.is_off);
        self.save(|state| state.switch_skill(&file, is_on));
        self.update_skills();
    }

    /// Finds the skills for the folder of the agent on screen and completes them together with the commands.
    pub fn load_skills(&mut self) {
        (self.skills, self.skipped) = prompt::skills(&self.shared.config(), &self.shared.state.read().unwrap(), &self.shown().cwd());
        // Those that are off too, because the model may have read them before.
        let files = self.skills.iter().map(|skill| (skill.path.clone(), skill.name.clone())).collect();
        if *self.skill_files != files {
            self.skill_files = Arc::new(files);
        }

        let builtin = COMMANDS.map(|(name, description, argument)| Command {
            name: name.into(),
            description: description.into(),
            argument: argument.hint(),
            needs_argument: matches!(argument, Argument::Required(_)),
        });
        let skills = self.skills.iter().filter(|skill| !skill.is_off).map(|skill| Command {
            name: format!("{SKILL_COMMAND}{}", skill.name),
            description: skill.description.clone(),
            argument: "[request]",
            needs_argument: false,
        });
        self.composer.set_commands(builtin.into_iter().chain(skills).collect());
    }

    fn skill_items(&self) -> Vec<Item> {
        let folder = |path: &Path| display_path(path.parent().unwrap_or(path));
        let found = self.skills.iter().map(|skill| {
            let (icon, state) = if skill.is_off { (Icon::Waiting, "off · ") } else { (Icon::Running, "") };
            let hidden = if skill.hidden { "only you · " } else { "" };
            Item::new(&skill.name, &skill.name, format!("{state}{hidden}{}", folder(&skill.path))).icon(icon).on(Some(!skill.is_off))
        });
        let skipped =
            self.skipped.iter().map(|(path, reason)| Item::new(folder(path), folder(path), "").icon(Icon::Failed).problem(reason));
        found.chain(skipped).collect()
    }

    // Memory.

    fn is_memory_on(&self) -> bool {
        !self.shared.state.read().unwrap().memory_off
    }

    /// The switch, then the notes for the folder of the main agent.
    fn memory_items(&self) -> Vec<Item> {
        let is_on = self.is_memory_on();
        let (icon, state) = if is_on { (Icon::Running, "on") } else { (Icon::Waiting, "off") };
        let switch = Item::new("switch", format!("Memory is {state}"), "").icon(icon).on(Some(is_on));

        let folder = memory::folder(&self.agent.cwd());
        let note = |note: memory::Note| Item::new(note.path.to_string_lossy(), note.name, "").more(without_period(&note.description));
        let mut items: Vec<Item> = memory::notes(&folder).into_iter().map(note).collect();
        if items.is_empty() {
            items.push(Item::new("none", "No notes", display_path(&folder)));
        }
        items.insert(0, switch);
        items
    }

    /// Turns memory on or off. The agent tells its model with the next message, also while it works.
    fn switch_memory(&mut self) {
        let is_off = self.is_memory_on();
        self.save(|state| state.memory_off = is_off);
        self.show_memory();
    }

    fn memory_fact(&self) -> String {
        let count = || memory::notes(&memory::folder(&self.agent.cwd())).len();
        let state = match self.is_memory_on().then(count) {
            None => "off".into(),
            Some(0) => "on · no notes".into(),
            Some(count) => format!("on · {}", plural(count, "note", "notes")),
        };
        format!("{MEMORY_FACT}{state}")
    }

    /// Updates the header after the notes or the switch have changed.
    /// Its other lines stay, because the model has the files and skills as they were when the header was made.
    pub fn show_memory(&mut self) {
        let fact = Line::styled(self.memory_fact(), dim());
        self.main().set_header_line(MEMORY_FACT, fact);
    }

    /// What a conversation in this folder starts with. Only the main agent has memory.
    pub fn header(&self, cwd: &Path, is_main: bool) -> Vec<Line<'static>> {
        let fact = |text: String| Line::styled(single_line(&text), dim());
        let mut facts: Vec<Line> = prompt::context_files(cwd).0.iter().map(|(path, _)| fact(display_path(path))).collect();
        if is_main {
            facts.push(fact(self.memory_fact()));
        }
        let (skills, skipped) = prompt::skills(&self.shared.config(), &self.shared.state.read().unwrap(), cwd);
        let skills: Vec<String> = skills.into_iter().filter(|skill| !skill.is_off).map(|skill| skill.name).collect();
        if !skills.is_empty() {
            facts.push(fact(format!("Skills: {}", first_names(&skills))));
        }
        if !skipped.is_empty() {
            facts.push(Line::from_iter(Icon::Stopped.with(&format!("{} not loaded · /skills", plural(skipped.len(), "skill", "skills")))));
        }
        let is_usable = |server: &mcp::ServerInfo| !matches!(server.status, mcp::Status::Failed(_) | mcp::Status::Disabled);
        let servers: Vec<String> = self.shared.mcp.servers().into_iter().filter(is_usable).map(|server| server.name).collect();
        if !servers.is_empty() {
            facts.push(fact(format!("MCP servers: {}", first_names(&servers))));
        }
        let version = Line::styled(concat!("v", env!("CARGO_PKG_VERSION")), bold());
        let mut lines = vec![version, Line::styled(display_path(cwd), dim()), crate::tui::cell::help_hint()];
        if !facts.is_empty() {
            lines.push(Line::default());
        }
        lines.extend(facts);
        lines
    }

    // Going back and to other branches.

    pub fn open_tree(&mut self) -> Result<()> {
        self.check_idle()?;
        let list = {
            let session = self.agent.session();
            let tree = Tree::new(&session);
            List::new(tree.items(), "There are no messages yet.").filterable().select(&tree.here().to_string())
        };
        self.open_list(Kind::Tree, "Continue from a message", list);
        Ok(())
    }

    /// Continues from a row of the tree. A message of the user returns to the input box.
    fn continue_from(&mut self, row: usize) -> Result<()> {
        self.check_idle()?;
        if !self.shells.is_empty() {
            bail!("A command is running. {}", self.interrupt_hint());
        }
        let (after, is_here, prompt) = {
            let session = self.agent.session();
            let after = Tree::new(&session).place(row);
            (after, after == session.end(), typed_prompt(&session.entries()[row]))
        };

        if !is_here {
            self.agent.go_to(after);
            self.load_transcript();
            self.enter_folder(false);
            self.notify("Files stay as they are.");
        }
        self.view(&self.agent.id.clone());
        self.focus = Focus::Input;
        if let Some(prompt) = prompt {
            self.composer.prepend(prompt);
        }
        Ok(())
    }

    // Pinned message.

    fn open_pins(&mut self) {
        let list = List::new(self.pins(), "There are no messages yet.").at_end();
        self.open_list(Kind::Pins, "Pin a message", list);
    }

    fn pins(&self) -> Vec<Item> {
        let pinned = self.panel.pin.as_ref().map(|(index, _)| *index);
        let session = self.agent.session();
        let item =
            |(index, entry): (usize, &Entry)| Some(Item::new(index.to_string(), message_label(entry)?, "").current(Some(index) == pinned));
        session.visible().into_iter().filter_map(item).collect()
    }

    /// Shows new messages and the pinned one while the list is open.
    pub fn refresh_pins(&mut self) {
        let items = match &self.dialog {
            Some(Dialog::List { kind: Kind::Pins, .. }) => self.pins(),
            _ => return,
        };
        if let Some(Dialog::List { list, .. }) = &mut self.dialog {
            list.set_items(items);
        }
    }

    /// Shows the message of a session entry in the panel.
    pub fn set_pin(&mut self, index: Option<usize>) {
        self.panel.pin = index.and_then(|index| {
            let (author, text) = message_text(self.agent.session().entries().get(index)?)?;
            let cell = if author == USER { Cell::Prompt(text) } else { Cell::answer(text) };
            Some((index, Transcript::of_cell(cell)))
        });
    }

    pub fn unpin(&mut self) {
        self.set_pin(None);
        self.agent.push(Entry::Pin { entry: None });
    }

    /// Pins the message before or after the pinned one. Returns false for other keys and when none is in view.
    pub fn pin_key(&mut self, key: KeyEvent) -> bool {
        let is_next = key.code == KeyCode::Down;
        if key.modifiers != KeyModifiers::SHIFT || !is_next && key.code != KeyCode::Up {
            return false;
        }
        let Some((pinned, _)) = self.panel.pin.as_ref().filter(|_| self.panel.shows_pin()) else { return false };
        let is_beside = |index: &usize| if is_next { index > pinned } else { index < pinned };
        let neighbour = {
            let session = self.agent.session();
            let mut others = session.visible().into_iter().filter(|(index, entry)| is_beside(index) && message_text(entry).is_some());
            let nearest = if is_next { others.next() } else { others.next_back() };
            nearest.map(|(index, _)| index)
        };
        neighbour.into_iter().for_each(|index| self.pin(index));
        true
    }

    fn pin(&mut self, index: usize) {
        self.set_pin(Some(index));
        self.agent.push(Entry::Pin { entry: Some(index) });
        if crossterm::terminal::size().is_ok_and(|(width, _)| width < SPLIT_WIDTH) {
            self.tell(Icon::Stopped, format!("The pinned message needs a window of {SPLIT_WIDTH} columns."));
        } else if self.panel.shows_side() {
            self.tell(Icon::Stopped, "The pinned message shows when the side chat is closed.");
        }
    }

    // Subagents.

    pub fn agent_item(&self, child: &Subagent) -> Item {
        let progress = child.progress();
        let (status, elapsed) = (progress.status.name(), progress.elapsed());
        let mut facts: Vec<String> = child.agent.choice().iter().map(Choice::label).collect();
        facts.push(if elapsed.is_zero() { status.into() } else { format!("{status} {}", format_duration(elapsed)) });
        if child.agent.has_answered() {
            facts.push(format_tokens(child.agent.context().0));
        }
        Item::new(child.id(), &child.title, facts.join(" · ")).icon(status_icon(progress.status))
    }

    fn agents(&self) -> Vec<Item> {
        self.agent.subagents.list().iter().map(|child| self.agent_item(child)).collect()
    }

    pub fn open_agents(&mut self) {
        self.open_list(Kind::Agents, "Subagents", List::new(self.agents(), "This session has no subagents."));
    }

    pub fn stop_agent(&mut self, id: &str) {
        if let Ok(child) = self.agent.subagents.find(id) {
            child.stop(&self.agent);
        }
    }

    /// Changes how many subagents run at once. None that runs is stopped.
    fn set_max_subagents(&mut self, count: usize) {
        // The number of the config counts until it is changed here.
        if count == self.shared.max_subagents() {
            return;
        }
        self.save(|state| state.max_subagents = Some(count));
        subagent::start_queued(&self.agent);
    }

    // Background tasks.

    fn tasks(&self) -> Vec<Item> {
        let mut items = Vec::new();
        for job in self.agent.background.jobs() {
            let view = job.view();
            let icon = match view.status {
                Status::Running => Icon::Running,
                Status::Completed => Icon::Done,
                Status::Failed => Icon::Failed,
                Status::Stopped => Icon::Stopped,
            };
            let detail = format!("{} · {} {}", job.id, view.status.name(), format_duration(view.elapsed));
            items.push(Item::new(&job.id, job.label(), detail).icon(icon));
        }
        for watcher in self.agent.background.watchers() {
            let detail = format!("{} · {} every {}", watcher.id, watcher.mode.name(), format_interval(watcher.interval));
            items.push(Item::new(&watcher.id, watcher.label(), detail).icon(Icon::Running));
        }
        items.sort_by_key(|item| !item.is_active());
        for item in &mut items {
            item.section = if item.is_active() { "Running" } else { "Finished" };
        }
        items
    }

    pub fn open_tasks(&mut self) {
        self.open_list(Kind::Tasks, "Background tasks", List::new(self.tasks(), "There are no background tasks."));
    }

    fn task_details(&self, id: &str) -> Option<Vec<Line<'static>>> {
        let mut lines = Vec::new();
        let exit_code = |code: Option<i32>| code.map(|code| format!(", exit code {code}")).unwrap_or_default();
        let (spec, error, output, log) = if let Ok(job) = self.agent.background.job(id) {
            let view = job.view();
            let elapsed = format_duration(view.elapsed);
            lines.extend(field("Status", &format!("{} {elapsed}{}", view.status.name(), exit_code(view.exit_code))));
            lines.extend(field("Command", &job.spec.command));
            (job.spec.clone(), view.error, view.output, view.log_path)
        } else {
            let watcher = self.agent.background.watcher(id)?;
            let view = watcher.view();
            lines.extend(field("Mode", &format!("{} every {}", watcher.mode.name(), format_interval(watcher.interval))));
            if watcher.mode != WatchMode::Interval {
                lines.extend(field("Command", &watcher.spec.command));
            }
            if let Some(time) = view.last_check {
                lines.extend(field("Last check", &format!("{}{}", time.format("%-I:%M:%S %p"), exit_code(view.exit_code))));
            }
            (watcher.spec.clone(), view.error, view.output, view.log_path)
        };
        lines.extend(spec.instruction.iter().flat_map(|text| field("Instruction", text)));
        lines.extend(field("Folder", &display_path(&spec.cwd)));
        lines.extend(log.iter().flat_map(|path| field("Log", &display_path(path))));
        lines.extend(error.iter().flat_map(|text| labelled("Error", error_lines(text))));
        if !output.trim().is_empty() {
            lines.push(Line::default());
            lines.extend(text_lines(output.trim_end()));
        }
        Some(lines)
    }

    /// Stops a task for the user and tells the model, without starting a run.
    fn stop_task(&mut self, id: &str) {
        let background = self.agent.background.clone();
        if !background.is_active(id) {
            return;
        }
        let agent = self.agent.clone();
        let job = background.job(id).ok();
        let label = match &job {
            Some(job) => job.label(),
            None => background.watcher(id).map(|watcher| watcher.label()).unwrap_or_default(),
        };
        let mut text = format!("The user stopped the background task {id}: {label}");
        if let Some(job) = job {
            tokio::spawn(async move {
                if background.stop_process(&job.id).await.is_ok() {
                    text.extend(job.view().error.map(|error| format!("\n{error}")));
                    agent.note(Message::Note { text });
                }
            });
        } else if background.delete_watcher(id).is_ok() {
            agent.note(Message::Note { text });
        }
    }

    fn servers(&self) -> Vec<Item> {
        let item = |server: mcp::ServerInfo| {
            let (icon, state) = server_state(&server);
            let file = display_path(&server.file);
            // A file that cannot be used has its path as the name.
            let detail = if server.name == file { state } else { format!("{state} · {file}") };
            let is_on = server.can_switch.then_some(server.status != mcp::Status::Disabled);
            Item::new(&server.name, &server.name, detail).icon(icon).on(is_on)
        };
        self.shared.mcp.servers().into_iter().map(item).collect()
    }

    /// Turns the server of an item on or off, which starts or stops it at once.
    fn switch_server(&mut self, name: &str) -> Result<()> {
        let servers = self.shared.mcp.servers();
        let Some(server) = servers.into_iter().find(|server| server.name == name && server.can_switch) else { return Ok(()) };
        // An agent may be using one that works.
        if server.status == mcp::Status::Connected {
            self.check_unused()?;
        }
        // The opposite of a choice is what the file says, which needs none.
        let choice = (!server.is_chosen).then_some(server.status == mcp::Status::Disabled);
        self.save(|state| state.switch_server(&server.file, &server.name, choice));
        self.load_servers(false);
        Ok(())
    }

    /// Where a server comes from and its state, then its error or its tools. Tools that the model cannot get are dim.
    fn server_details(&self, name: &str) -> Option<Vec<Line<'static>>> {
        let server = self.shared.mcp.servers().into_iter().find(|server| server.name == name)?;
        let mut lines = field("File", &display_path(&server.file));
        lines.extend(field("State", &server_state(&server).1));
        lines.push(Line::default());
        let loaded = self.agent.session().loaded_tools(0);
        let tool = |tool: &Arc<mcp::Tool>| {
            let style = if tool.definition.is_some() { bold() } else { dim() };
            let is_loaded = server.is_on_demand && tool.exposed().is_some_and(|name| loaded.iter().any(|loaded| loaded == name));
            let mut line = Line::from(Span::styled(single_line(&tool.name), style));
            if is_loaded {
                line.push_span(" ");
                line.spans.extend(Icon::Running.with("loaded"));
            }
            line.push_span(Span::styled(format!(" {}", without_period(&tool.summary())), dim()));
            line
        };
        match &server.status {
            mcp::Status::Failed(error) => lines.extend(error_lines(error)),
            _ => lines.extend(server.tools.iter().map(tool)),
        }
        Some(lines)
    }

    fn open_help(&mut self) {
        let (send, background) = (format!("{ALT}+s"), format!("{ALT}+b"));
        let line = format!("add a line, also {ALT}+enter, in some terminals shift+enter");
        let keys = [
            ("enter", "send, or steer while the agent works"),
            ("ctrl+j", line.as_str()),
            ("↑", "earlier prompts"),
            ("ctrl+_", "undo"),
            ("ctrl+w/u/k", "delete a word or to the start or end of the line"),
            ("ctrl+y", "insert what was deleted"),
            ("esc", "interrupt, close, or leave shell mode"),
            ("esc esc", "go back to a message or another branch"),
            ("ctrl+c", "clear the input, interrupt, pause the subagent on screen, or twice to quit"),
            ("ctrl+d", "close the panel on the right, or quit"),
            ("shift+↑/↓", "pin the previous or next message, while one is in view"),
            ("ctrl+x", "clear the side chat, or stop the selected subagent"),
            ("tab", "send as a follow-up, or switch waiting messages when the input is empty"),
            (send.as_str(), "interrupt and send waiting messages now"),
            (EDIT_KEY, "edit waiting messages"),
            (background.as_str(), "send the running command to the background, when the input is empty"),
            ("↓", "select a subagent or the background tasks, also with a click"),
            ("shift+tab", "change the effort"),
            ("ctrl+l", "choose the model"),
            ("ctrl+o", "show or hide details"),
            ("ctrl+t", "show or hide thinking"),
            ("ctrl+g", "edit the input in $EDITOR"),
            ("ctrl+v", "paste an image or text"),
            ("ctrl+z", "suspend sai"),
            ("pgup/pgdn", "scroll"),
            ("ctrl+home/end", "go to the start or end of the conversation"),
            (ANSWER_KEYS, "previous or next answer"),
            ("@", "complete a file"),
            ("!", "shell mode: run a command and show its output to the model"),
        ];
        let config = display_path(&Config::path());
        let keys = keys.into_iter().map(|(key, action)| Item::new(key, key, action));
        let commands = COMMANDS.iter().map(|(name, description, _)| Item::new(format!("/{name}"), format!("/{name}"), *description));
        let items = keys.chain(commands).chain([Item::new("config", "config", config)]).collect();
        self.open_list(Kind::Help, "Help", List::new(items, "").filterable().rows_at_most(HELP_ROWS));
    }

    // Dialogs.

    pub fn dialog_hit(&self, at: (u16, u16)) -> Option<DialogHit> {
        let dialog = self.dialog.as_ref()?;
        let page = dialog.page();
        if self.dialog_hits.page.as_ref() != Some(&page) {
            return None;
        }
        let action = if let Some(key) = self.dialog_hits.keys.at(at) {
            Action::Key(key)
        } else if matches!(page, Page::Setup(..) | Page::Variable(..)) {
            Action::Field(self.dialog_hits.fields.at(at)?)
        } else {
            let list = match dialog {
                Dialog::List { list, .. } => list,
                Dialog::Setup(setup) => setup.list.as_ref()?,
                _ => return None,
            };
            let (item, icon) = list.item_at(at)?;
            let toggle = icon || (matches!(page, Page::List(Kind::Memory, _)) && item.is_on.is_some());
            let key = if toggle { KeyCode::Char(' ') } else { KeyCode::Enter };
            Action::Item { at, id: item.id.clone(), key }
        };
        Some(DialogHit { page, action })
    }

    pub fn activate_dialog(&mut self, hit: DialogHit) {
        let Some(dialog) = self.dialog.as_mut().filter(|dialog| dialog.page() == hit.page) else { return };
        self.dialog_hits.page = None;
        match hit.action {
            Action::Key(key) => self.dialog_key(key),
            Action::Item { at, id, key } => {
                if let Some(list) = dialog.list()
                    && list.press(at)
                    && list.selected().is_some_and(|item| item.id == id)
                {
                    self.dialog_key(key.into());
                }
            }
            Action::Field(field) => match dialog {
                Dialog::Setup(_) => self.press_setup(field),
                Dialog::Variable(variable) => {
                    variable.form.press(field);
                }
                _ => {}
            },
        }
    }

    pub fn dialog_key(&mut self, key: KeyEvent) {
        let Some(mut dialog) = self.dialog.take() else { return };
        if let Dialog::Setup(setup) = dialog {
            return self.setup_key(setup, key);
        }
        if let Dialog::Variable(variable) = dialog {
            return self.variable_key(variable, key);
        }
        let is_x = key.code == KeyCode::Char('x') && key.modifiers.is_empty();
        match &mut dialog {
            Dialog::List { kind, list, .. } => match key.code {
                KeyCode::Esc => {
                    if *kind == Kind::Classifier {
                        self.open_permissions();
                    }
                    return;
                }
                KeyCode::Enter => {
                    let is_switch = |item: &&Item| *kind == Kind::Memory && item.is_on.is_some();
                    let Some(item) = list.selected().filter(|item| !is_switch(item)).cloned() else { return self.dialog = Some(dialog) };
                    self.choose(*kind, item).unwrap_or_else(|error| self.report(&error));
                    if let Some(Dialog::Text { list, .. }) = &mut self.dialog {
                        *list = Some(Box::new(dialog));
                    }
                    return;
                }
                KeyCode::Tab => {
                    if let Kind::Sessions { all } = *kind {
                        self.open_sessions(!all);
                        if let Some(Dialog::List { list: opened, .. }) = &mut self.dialog {
                            opened.type_filter(list.filter());
                        }
                        return;
                    }
                }
                // So the filter of the skills cannot have a space. No name of a skill has one.
                KeyCode::Char(' ') if matches!(kind, Kind::Skills | Kind::Servers | Kind::Memory) => {
                    let Some(item) = list.selected().filter(|item| item.is_on.is_some()).cloned() else {
                        return self.dialog = Some(dialog);
                    };
                    if *kind == Kind::Skills {
                        self.switch_skill(&item.id);
                        list.set_items(self.skill_items());
                    } else if *kind == Kind::Memory {
                        self.switch_memory();
                        list.set_items(self.memory_items());
                    } else if let Err(error) = self.switch_server(&item.id) {
                        return self.report(&error);
                    }
                }
                KeyCode::Char('r') if *kind == Kind::Servers => {
                    let selected = list.selected().cloned();
                    // An agent may be using one that works.
                    if selected.as_ref().is_some_and(|item| self.shared.mcp.status(&item.id) == Some(mcp::Status::Connected))
                        && let Err(error) = self.check_unused()
                    {
                        return self.report(&error);
                    }
                    // The files may have changed while the list is open.
                    self.load_servers(false);
                    if let Some(item) = selected {
                        self.reconnect_server(item.id);
                    }
                }
                KeyCode::Char('+') if *kind == Kind::Agents => self.set_max_subagents(self.shared.max_subagents().saturating_add(1)),
                KeyCode::Char('-') if *kind == Kind::Agents => self.set_max_subagents((self.shared.max_subagents() - 1).max(1)),
                KeyCode::Char('a') if *kind == Kind::Variables && key.modifiers.is_empty() => {
                    let selected = list.selected().map(|item| item.id.clone()).unwrap_or_default();
                    return self.add_variable(&selected);
                }
                _ if is_x && matches!(kind, Kind::Memory | Kind::Variables) => {
                    let is_variable = *kind == Kind::Variables;
                    let Some(item) = list.selected().filter(|item| is_variable || is_note(item)).cloned() else {
                        return self.dialog = Some(dialog);
                    };
                    let (title, more, then) = if is_variable {
                        ("Delete this variable", item.detail, Next::DeleteVariable(item.id))
                    } else {
                        ("Delete this note", item.more, Next::DeleteNote(item.id.into()))
                    };
                    let lines = vec![Line::raw(single_line(&item.label)), Line::styled(single_line(&more), dim())];
                    return self.dialog = Some(Dialog::Confirm { title: title.into(), lines, then, list: Some(Box::new(dialog)) });
                }
                _ if is_x && *kind == Kind::Providers => {
                    let can_remove = |item: &&Item| provider_keys(&self.shared.config(), &item.id).iter().any(|(key, _)| *key == "x");
                    let Some(item) = list.selected().filter(can_remove) else { return self.dialog = Some(dialog) };
                    let (title, lines, then) = match self.removal(item) {
                        Ok(question) => question,
                        Err(error) => return self.report(&error),
                    };
                    return self.dialog = Some(Dialog::Confirm { title, lines, then, list: Some(Box::new(dialog)) });
                }
                _ if is_x && matches!(kind, Kind::Pins | Kind::Tasks | Kind::Agents) => {
                    if let Some(item) = list.selected() {
                        self.remove(*kind, &item.id.clone());
                    }
                }
                _ => list.key(key),
            },
            Dialog::Text { pager, list, source, .. } => match key.code {
                KeyCode::Esc => return self.dialog = list.take().map(|list| *list),
                _ if is_x => {
                    if let Some(Source::Task(id)) = source {
                        self.stop_task(id);
                    }
                }
                code => drop(pager.key(code)),
            },
            Dialog::Confirm { list, .. } => match key.code {
                KeyCode::Enter => {
                    if let Dialog::Confirm { then, list, .. } = dialog {
                        self.dialog = list.map(|list| *list);
                        self.proceed(then).unwrap_or_else(|error| self.report(&error));
                    }
                    return;
                }
                KeyCode::Esc => return self.dialog = list.take().map(|list| *list),
                _ => {}
            },
            Dialog::Setup(_) | Dialog::Variable(_) => {}
        }
        self.dialog = Some(dialog);
    }

    /// Enter on an item of a list.
    fn choose(&mut self, kind: Kind, item: Item) -> Result<()> {
        match kind {
            Kind::Agents => {
                self.view(&item.id);
                self.focus = Focus::Input;
            }
            Kind::Models => self.set_model(&item.id)?,
            Kind::Classifier => {
                self.save(|state| state.classifier = Some(item.id.clone()).filter(|id| id != SESSION_MODEL));
                self.settle();
                self.open_permissions();
            }
            Kind::Effort => self.set_level(&item.id)?,
            // A command means the same in the side chat, where the help can be opened too.
            Kind::Help if is_command(&item) => drop(self.typing().type_text(&format!("{} ", item.id))),
            Kind::Permissions if item.id == "classifier" => self.open_classifier(),
            Kind::Permissions => self.set_mode(Mode::named(&item.id)?),
            Kind::Pins => {
                if let Ok(index) = item.id.parse() {
                    self.pin(index);
                }
            }
            Kind::Providers => self.choose_provider(&item.id)?,
            Kind::Skills if item.is_on == Some(true) => {
                self.focus = Focus::Input;
                // In front of a draft, which becomes the request.
                self.composer.prepend(Prompt { text: format!("/{SKILL_COMMAND}{} ", item.id), images: Vec::new() });
            }
            Kind::Memory if is_note(&item) => {
                let path = Path::new(&item.id);
                let text = read_text(path).with_context(|| format!("Cannot read {}", display_path(path)))?;
                let mut lines = field("File", &display_path(path));
                lines.push(Line::default());
                lines.extend(text_lines(&text));
                self.open_text(item.label, lines, None);
            }
            Kind::Skills if item.icon == Some(Icon::Failed) => self.open_text(item.label, error_lines(&item.problem), None),
            Kind::Help | Kind::Skills | Kind::Memory => self.open_text(item.label, text_lines(&item.detail), None),
            Kind::Servers => {
                let lines = self.server_details(&item.id).unwrap_or_default();
                self.open_text(item.label, lines, Some(Source::Server(item.id)));
            }
            Kind::Sessions { .. } => self.leave(Next::Open(item.id.into()))?,
            Kind::Tasks => {
                let lines = self.task_details(&item.id).unwrap_or_default();
                self.open_text(item.label, lines, Some(Source::Task(item.id)));
            }
            Kind::Tree => self.continue_from(item.id.parse()?)?,
            Kind::Variables => self.edit_variable(&item.id)?,
        }
        Ok(())
    }

    /// `x` on an item of a list.
    fn remove(&mut self, kind: Kind, id: &str) {
        match kind {
            Kind::Pins if self.panel.pin.as_ref().is_some_and(|(index, _)| index.to_string() == id) => self.unpin(),
            Kind::Tasks => self.stop_task(id),
            Kind::Agents => self.stop_agent(id),
            _ => {}
        }
    }

    /// Updates lists and details that change while they are open.
    pub fn refresh_dialog(&mut self) {
        let Some(mut dialog) = self.dialog.take() else { return };
        match &mut dialog {
            Dialog::List { kind, list, .. } => match kind {
                Kind::Agents => list.set_items(self.agents()),
                Kind::Models => {
                    let current = self.current_model();
                    list.set_items(self.models(&current));
                    list.follow(&current);
                    list.empty = if self.is_listed { "No model is available." } else { "Asking the servers for their models" };
                }
                Kind::Classifier => {
                    let current = self.current_classifier();
                    list.set_items(self.classifiers(&current));
                    list.follow(&current);
                }
                Kind::Servers => list.set_items(self.servers()),
                Kind::Tasks => list.set_items(self.tasks()),
                // Updated with every new entry, because all messages of the session are in it.
                Kind::Pins => {}
                Kind::Effort | Kind::Help | Kind::Permissions | Kind::Providers => {}
                Kind::Memory | Kind::Sessions { .. } | Kind::Skills | Kind::Tree | Kind::Variables => {}
            },
            Dialog::Text { pager, source: Some(source), .. } => {
                let lines = match source {
                    Source::Task(id) => self.task_details(id),
                    Source::Server(name) => self.server_details(name),
                };
                // The details stay when the task or the server is gone.
                if let Some(lines) = lines {
                    pager.set_lines(lines);
                }
            }
            Dialog::Text { .. } | Dialog::Confirm { .. } | Dialog::Setup(_) | Dialog::Variable(_) => {}
        }
        self.dialog = Some(dialog);
    }

    /// Whether the dialog shows something that changes without an event, such as the time that a running task has taken.
    pub fn is_dialog_live(&self) -> bool {
        match &self.dialog {
            // The items are those of the last frame, so the end of the last active one is still drawn.
            Some(Dialog::List { kind: Kind::Agents | Kind::Tasks, list, .. }) => list.has_active(),
            Some(Dialog::Text { source: Some(Source::Task(id)), .. }) => self.agent.background.is_active(id),
            // `Done::Servers` arrives only when the slowest one has connected or failed.
            Some(Dialog::List { kind: Kind::Servers, .. } | Dialog::Text { source: Some(Source::Server(_)), .. }) => {
                self.shared.mcp.is_connecting()
            }
            _ => false,
        }
    }

    pub fn dialog_height(&mut self, width: u16) -> u16 {
        match &mut self.dialog {
            Some(Dialog::List { list, .. }) => list.rows() + frame_rows(1),
            Some(Dialog::Text { pager, .. }) => {
                let rows = pager.rows(inner_width(width));
                u16::try_from(rows).unwrap_or(u16::MAX).min(PAGER_ROWS) + frame_rows(1)
            }
            Some(Dialog::Confirm { lines, then, .. }) => confirm_rows(lines, then, inner_width(width)).len() as u16 + frame_rows(1),
            Some(Dialog::Setup(setup)) => setup.height(width),
            Some(Dialog::Variable(variable)) => variable.height(width),
            None => 0,
        }
    }

    pub fn draw_dialog(&mut self, frame: &mut Frame, area: Rect) {
        let pinned = self.panel.pin.as_ref().map(|(index, _)| index.to_string());
        let Some(dialog) = &mut self.dialog else { return };
        let hits = &mut self.dialog_hits;
        hits.page = Some(dialog.page());
        match dialog {
            Dialog::List { kind, title: name, list } => {
                let selected = list.selected();
                let id = selected.map(|item| item.id.as_str());
                let is_on = selected.and_then(|item| item.is_on);
                let (is_active, is_note) = (selected.is_some_and(Item::is_active), selected.is_some_and(is_note));
                let limit = format!("max {}", self.shared.max_subagents());
                let mut keys = Vec::new();
                if list.count() > 0 {
                    keys.push(("↑/↓", "select"));
                }
                match kind {
                    _ if id.is_none() => {}
                    Kind::Help if !selected.is_some_and(is_command) => keys.push(("enter", "view")),
                    Kind::Skills if is_on != Some(true) => keys.push(("enter", "view")),
                    Kind::Skills | Kind::Help => keys.push(("enter", "use")),
                    Kind::Pins if id == pinned.as_deref() => keys.push(("x", "unpin")),
                    Kind::Pins => keys.push(("enter", "pin")),
                    Kind::Memory if is_on.is_some() => {}
                    Kind::Agents | Kind::Memory | Kind::Tasks | Kind::Servers => keys.push(("enter", "view")),
                    Kind::Sessions { .. } => keys.push(("enter", "resume")),
                    Kind::Tree => keys.push(("enter", "continue")),
                    Kind::Variables => keys.push(("enter", "change")),
                    Kind::Providers => keys.extend(provider_keys(&self.shared.config(), id.unwrap_or_default())),
                    _ => keys.push(("enter", "choose")),
                }
                if is_on.is_some() {
                    keys.push(("space", "toggle"));
                }
                if matches!(kind, Kind::Tasks | Kind::Agents) && is_active {
                    keys.push(("x", "stop"));
                }
                if *kind == Kind::Variables {
                    keys.push(("a", "add"));
                }
                if (*kind == Kind::Memory && is_note) || (*kind == Kind::Variables && id.is_some()) {
                    keys.push(("x", "delete"));
                }
                if *kind == Kind::Agents {
                    keys.push(("+/-", &limit));
                }
                let status = id.filter(|_| *kind == Kind::Servers).and_then(|id| self.shared.mcp.status(id));
                if matches!(status, Some(mcp::Status::Connected | mcp::Status::Failed(_))) {
                    keys.push(("r", "reconnect"));
                }
                if let Kind::Sessions { all } = kind {
                    keys.push(("tab", if *all { "show fewer" } else { "show all" }));
                }
                keys.push(("esc", if *kind == Kind::Classifier { "back" } else { "close" }));
                // The key that is easiest to guess gives way to the others.
                if hints(keys.iter().copied()).width() > inner_width(area.width) {
                    keys.retain(|(key, _)| *key != "↑/↓");
                }
                list.draw(frame, area, name, hits.hints(area, keys));
            }
            Dialog::Text { title: name, pager, list, source } => {
                let body = pager.view(inner_width(area.width), area.height.saturating_sub(frame_rows(1)).into());
                let mut keys = Vec::new();
                if pager.is_scrollable() {
                    keys.push(("↑/↓", "scroll"));
                }
                if matches!(source, Some(Source::Task(id)) if self.agent.background.is_active(id)) {
                    keys.push(("x", "stop"));
                }
                keys.push(("esc", if list.is_some() { "back" } else { "close" }));
                draw_frame(frame, area, title(name), vec![body], hits.hints(area, keys));
                pager.draw_bar(frame, area);
            }
            Dialog::Confirm { title: name, lines, then, .. } => {
                let action = match then {
                    Next::DeleteNote(_) | Next::DeleteVariable(_) => "delete",
                    Next::Remove(_) => "remove",
                    Next::New | Next::Open(_) | Next::Quit => "leave",
                };
                // A click must not delete something whose name was cut.
                let width = inner_width(area.width);
                let lines = confirm_rows(lines, then, width);
                let fits = area.height >= frame_rows(1).saturating_add(lines.len() as u16)
                    && row::width(name) <= width
                    && lines.iter().all(|line| row::line_width(line) <= width);
                let confirm = fits.then_some(("enter", action));
                let keys = hits.hints(area, confirm.into_iter().chain([("esc", "cancel")]));
                draw_frame(frame, area, title(name), vec![lines], keys);
            }
            Dialog::Setup(setup) => setup.draw(frame, area, hits),
            Dialog::Variable(variable) => variable.draw(frame, area, hits),
        }
    }
}

/// The body of a question. What is deleted is named in full, and a running command can be too long for that.
fn confirm_rows(lines: &[Line<'static>], then: &Next, width: usize) -> Vec<Line<'static>> {
    match then {
        Next::New | Next::Open(_) | Next::Quit => lines.to_vec(),
        _ => {
            let rows = |line: &Line<'static>| {
                let style = line.style;
                row::wrap(line, width.max(1), &[], &[]).into_iter().map(move |row| row.line.style(style))
            };
            lines.iter().flat_map(rows).collect()
        }
    }
}

/// Whether an item of the help is a command.
fn is_command(item: &Item) -> bool {
    item.id.starts_with('/')
}

/// Whether an item of the memory is a note, which always has a description.
fn is_note(item: &Item) -> bool {
    !item.more.is_empty()
}

pub fn text_lines(text: &str) -> Vec<Line<'static>> {
    plain(text).lines().map(|line| Line::raw(line.to_string())).collect()
}

fn error_lines(text: &str) -> Vec<Line<'static>> {
    plain(text).lines().map(|line| Line::from(Span::styled(line.to_string(), error()))).collect()
}

fn server_state(server: &mcp::ServerInfo) -> (Icon, String) {
    match server.status {
        mcp::Status::Connecting => (Icon::Running, "connecting".into()),
        mcp::Status::Connected => {
            let count = server.tools.iter().filter(|tool| tool.definition.is_some()).count();
            let access = if server.is_on_demand { "on demand" } else { "always loaded" };
            (Icon::Running, format!("{} {access}", plural(count, "tool", "tools")))
        }
        mcp::Status::Failed(_) => (Icon::Failed, "failed".into()),
        // By the user, or with `disabled` in its file.
        mcp::Status::Disabled => (Icon::Waiting, if server.is_chosen { "off" } else { "disabled" }.into()),
    }
}

/// A named value in the details of a task or a server.
fn field(name: &str, value: &str) -> Vec<Line<'static>> {
    labelled(name, text_lines(value))
}

fn labelled(name: &str, mut lines: Vec<Line<'static>>) -> Vec<Line<'static>> {
    if let Some(first) = lines.first_mut() {
        first.spans.insert(0, Span::styled(format!("{name} "), dim()));
    }
    lines
}

/// How lists name a message.
pub fn message_label(entry: &Entry) -> Option<String> {
    let (author, text) = message_text(entry)?;
    Some(format!("{author}: {}", clip(text.trim(), 300)))
}

/// Author and text of messages that can be pinned.
fn message_text(entry: &Entry) -> Option<(&'static str, String)> {
    let (author, text) = match entry {
        Entry::Message { message: Message::User { content } } => (USER, prompt_text(content)),
        Entry::Message { message: Message::Assistant(message) } => (ASSISTANT, message.text.trim().to_string()),
        _ => return None,
    };
    (!text.trim().is_empty()).then_some((author, text))
}
