use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::time::SystemTime;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Local};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::agent::{Choice, Event};
use crate::background::{Status, WatchMode};
use crate::config::{Config, Mode, State};
use crate::mcp;
use crate::message::Message;
use crate::session::{self, Entry, Session};
use crate::subagent::Subagent;
use crate::text::{
    count_tokens, display_path, format_duration, format_interval, format_tokens, head_str, plain, plural, resolve, single_line,
};
use crate::tui::app::{App, Focus, PIN_WIDTH, Request, View, to_prompt};
use crate::tui::cell::{Cell, Icon};
use crate::tui::complete::{Command, unquote};
use crate::tui::dialog::{Item, List, Pager, draw_frame, frame_rows, title};
use crate::tui::draft::Prompt;
use crate::tui::history;
use crate::tui::theme::{ALT, ANSWER_KEYS, bold, dim, hint, hints};
use crate::tui::transcript::{Transcript, prompt_text, status_icon};
use crate::{prompt, start};

const PAGER_ROWS: u16 = 24;
/// Running tasks that are named before a session is left.
const MAX_TASKS: usize = 8;
/// The author of prompts in lists.
const USER: &str = "You";
/// The classifier entry that means the model of the session.
const SESSION_MODEL: &str = "";

#[derive(Clone, Copy, PartialEq)]
enum Argument {
    None,
    Optional,
    Required,
}

/// Name, description and argument.
const COMMANDS: [(&str, &str, Argument); 16] = [
    ("agents", "view subagents", Argument::None),
    ("bg", "view and stop background tasks", Argument::None),
    ("cd", "change the working directory", Argument::Required),
    ("compact", "summarize the conversation to free context", Argument::Optional),
    ("copy", "copy the last answer", Argument::None),
    ("help", "show keys and commands", Argument::None),
    ("mcp", "show MCP servers", Argument::None),
    ("model", "choose the model", Argument::Optional),
    ("new", "start a new session", Argument::None),
    ("permissions", "choose which tool calls need approval", Argument::Optional),
    ("pin", "keep a message in view", Argument::None),
    ("quit", "quit sai", Argument::None),
    ("resume", "continue another session", Argument::Optional),
    ("rewind", "go back to an earlier message", Argument::None),
    ("skills", "show skills", Argument::None),
    ("thinking", "choose the thinking level", Argument::Optional),
];

/// Other names of commands, which are not shown.
const ALIASES: [(&str, &str); 2] = [("clear", "new"), ("exit", "quit")];

pub enum Dialog {
    List { kind: Kind, title: &'static str, list: List },
    Text { title: String, pager: Pager, task: Option<String> },
    Confirm { title: String, lines: Vec<Line<'static>>, then: Next },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Agents,
    Classifier,
    Models,
    Permissions,
    Pins,
    Rewind,
    Servers,
    Sessions { all: bool },
    Skills,
    Tasks,
    Thinking,
}

/// Whether a line in the input is a built-in command.
pub fn is_builtin(text: &str) -> bool {
    let name = text.strip_prefix('/').and_then(|line| line.split(char::is_whitespace).next());
    let names = COMMANDS.iter().map(|(name, ..)| *name).chain(ALIASES.iter().map(|(alias, _)| *alias));
    names.into_iter().any(|command| Some(command) == name)
}

/// What happens once the user accepts that background work ends.
pub enum Next {
    New,
    Open(PathBuf),
    Quit,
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

impl App {
    /// Runs a built-in command, if there is one with this name.
    pub fn command(&mut self, typed: &str, argument: &str) -> Option<Result<()>> {
        let name = ALIASES.iter().find(|(alias, _)| *alias == typed).map_or(typed, |(_, name)| name);
        let (.., accepted) = COMMANDS.iter().find(|(command, ..)| *command == name)?;
        if *accepted == Argument::None && !argument.is_empty() {
            return Some(Err(anyhow!("/{typed} takes no argument.")));
        }
        match name {
            "agents" => self.open_agents(),
            "bg" => self.open_tasks(),
            "cd" => return Some(self.change_dir(argument)),
            "compact" => {
                if self.agent.is_running() {
                    self.notify("Compacts when the agent is done.");
                }
                self.agent.request_compaction(argument.into());
            }
            "copy" => match self.agent.last_answer() {
                Some(answer) => self.copy(&answer),
                None => self.notify("There is no answer to copy yet."),
            },
            "help" => self.open_help(),
            "mcp" => self.open_list(Kind::Servers, "MCP servers", List::new(self.servers(), "No MCP servers are configured.")),
            "model" if argument.is_empty() => self.open_models(),
            "model" => return Some(self.set_model(argument)),
            "new" => return Some(self.leave(Next::New)),
            "permissions" if argument.is_empty() => self.open_permissions(),
            "permissions" => return Some(Mode::named(argument).map(|mode| self.set_mode(mode))),
            "pin" => self.open_pins(),
            "quit" => return Some(self.leave(Next::Quit)),
            "resume" if !argument.is_empty() => return Some(self.resume(argument)),
            "resume" => return Some(self.check_idle().map(|()| self.open_sessions(false))),
            "rewind" => return Some(self.open_rewind()),
            "skills" => {
                let list = List::new(self.skill_items(), "There are no skills.").filterable();
                self.open_list(Kind::Skills, "Skills", list);
            }
            "thinking" if argument.is_empty() => {
                let Some(Choice { model, level }) = self.agent.choice() else { return Some(Err(anyhow!("No model is selected."))) };
                if model.config.thinking.levels().is_empty() {
                    return Some(Err(anyhow!(
                        "{} has no thinking levels. Add them to the config, such as thinking = [\"low\", \"high\"].",
                        model.name()
                    )));
                }
                self.open_list(Kind::Thinking, "Thinking", List::new(self.levels(), "").select(&level));
            }
            "thinking" => return Some(self.set_level(argument)),
            _ => return None,
        }
        Some(Ok(()))
    }

    fn open_list(&mut self, kind: Kind, title: &'static str, list: List) {
        self.dialog = Some(Dialog::List { kind, title, list });
    }

    // Model and thinking level.

    /// Applies a choice to this process and saves it for later ones.
    fn save(&mut self, change: impl Fn(&mut State)) {
        change(&mut self.shared.state.write().unwrap());
        if let Err(error) = State::update(change) {
            self.notify(format!("The choice is not saved. {error:#}"));
        }
    }

    pub fn open_models(&mut self) {
        // A server may have started since the last time.
        if self.is_listed {
            self.list_models();
        }
        let current = self.agent.choice().map(|choice| choice.model.name()).unwrap_or_default();
        let list = List::new(self.models(&current), "").filterable().select(&current);
        self.open_list(Kind::Models, "Model", list);
    }

    fn models(&self, current: &str) -> Vec<Item> {
        let models = self.shared.models.read().unwrap();
        let item = |model: &std::sync::Arc<crate::config::Model>| {
            let name = model.name();
            let assumed = if model.config.context_window.is_none() { " assumed" } else { "" };
            let window = format!("{} context{assumed}", format_tokens(model.config.window()));
            Item::new(&name, &name, window).current(name == current)
        };
        models.iter().map(item).collect()
    }

    fn set_model(&mut self, name: &str) -> Result<()> {
        let model = self.shared.find_model(name).with_context(|| self.shared.unknown_model(name))?;
        let name = model.name();
        let level = start::default_level(&self.shared, &self.shared.state.read().unwrap(), &model);
        self.agent.set_choice(Choice { model, level });
        self.settled.cancel();
        self.notify(format!("Model: {name}"));
        self.save(|state| state.model = Some(name.clone()));
        Ok(())
    }

    fn levels(&self) -> Vec<Item> {
        let Some(Choice { model, level }) = self.agent.choice() else { return Vec::new() };
        model.config.thinking.levels().into_iter().map(|name| Item::new(name, name, "").current(name == level)).collect()
    }

    fn set_level(&mut self, level: &str) -> Result<()> {
        let mut choice = self.agent.choice().context("No model is selected.")?;
        if !choice.model.config.thinking.levels().contains(&level) {
            bail!("{} has no thinking level {level}.", choice.model.name());
        }
        choice.level = level.into();
        let name = choice.model.name();
        self.agent.set_choice(choice);
        self.notify(format!("Thinking: {level}"));
        let level = level.to_string();
        self.save(|state| drop(state.thinking.insert(name.clone(), level.clone())));
        Ok(())
    }

    pub fn cycle_thinking(&mut self) {
        let Some(choice) = self.agent.choice() else { return };
        let levels = choice.model.config.thinking.levels();
        let index = levels.iter().position(|level| *level == choice.level).map_or(0, |index| (index + 1) % levels.len());
        match levels.get(index) {
            Some(level) if levels.len() > 1 => self.set_level(level).unwrap_or_else(|error| self.report(&error)),
            _ => self.notify(format!("{} has one thinking level.", choice.model.name())),
        }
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
        self.notify(format!("Permissions: {}", mode.name()));
        self.save(|state| state.permissions = mode);
    }

    fn open_classifier(&mut self) {
        let current = self.shared.state.read().unwrap().classifier.clone().unwrap_or_default();
        let mut items = self.models(&current);
        items.insert(0, Item::new(SESSION_MODEL, "session model", "").current(current.is_empty()));
        self.open_list(Kind::Classifier, "Auto mode classifier", List::new(items, "").filterable().select(&current));
    }

    // Sessions and folders.

    pub fn open_sessions(&mut self, all: bool) {
        let cwd = self.agent.cwd();
        let sessions = session::list((!all).then_some(cwd.as_path())).into_iter().filter(|session| session.id != self.agent.id);
        let item = |session: session::Info| {
            let place = if all { format!(" · {}", display_path(&session.cwd)) } else { String::new() };
            Item::new(session.path.to_string_lossy(), session.title, format!("{}{place}", ago(session.modified)))
        };
        let empty = if all { "There are no other sessions." } else { "There are no other sessions in this folder." };
        self.open_list(Kind::Sessions { all }, "Resume a session", List::new(sessions.map(item).collect(), empty).filterable());
    }

    fn resume(&mut self, id: &str) -> Result<()> {
        let session = session::find(id)?;
        if session.id == self.agent.id {
            bail!("The session {id} is already open.");
        }
        self.leave(Next::Open(session.path))
    }

    fn check_idle(&self) -> Result<()> {
        if self.agent.is_running() || !self.agent.queue().messages.is_empty() {
            bail!("The agent is working. Press esc to interrupt it first.");
        }
        Ok(())
    }

    /// Asks first when running commands or background work would end.
    pub fn leave(&mut self, next: Next) -> Result<()> {
        if !matches!(next, Next::Quit) {
            self.check_idle()?;
        }
        let mut tasks = self.agent.task_labels();
        tasks.extend(self.shells.iter().map(|shell| format!("command: {}", single_line(&shell.command))));
        if tasks.is_empty() {
            return self.proceed(next);
        }
        let what = plural(tasks.len(), "running task ends", "running tasks end");
        let more = tasks.len().saturating_sub(MAX_TASKS);
        let mut lines: Vec<Line> = tasks.into_iter().take(MAX_TASKS).map(Line::raw).collect();
        if more > 0 {
            lines.push(Line::styled(format!("{more} more"), dim()));
        }
        self.dialog = Some(Dialog::Confirm { title: format!("{what} with this session"), lines, then: next });
        Ok(())
    }

    fn proceed(&mut self, next: Next) -> Result<()> {
        match next {
            Next::New => self.switch(Session::new(&self.agent.cwd())),
            Next::Open(path) => self.switch(start::resume(&path, &self.agent.cwd())?),
            Next::Quit => self.exit = Some(0),
        }
        Ok(())
    }

    fn change_dir(&mut self, argument: &str) -> Result<()> {
        if argument.is_empty() {
            self.notify(display_path(&self.agent.cwd()));
            return Ok(());
        }
        self.check_idle()?;
        let (_, path) = unquote(argument);
        let path = resolve(path, &self.agent.cwd()).canonicalize().with_context(|| format!("Cannot open {path}"))?;
        std::fs::read_dir(&path).with_context(|| format!("Cannot open {}", display_path(&path)))?;
        self.agent.change_dir(&path);
        self.enter_folder();
        self.notify(format!("Working directory: {}", display_path(&path)));
        Ok(())
    }

    /// Loads what depends on the working directory.
    pub fn enter_folder(&mut self) {
        self.load_skills();
        let cwd = self.agent.cwd();
        let folder = cwd.file_name().map_or_else(|| "/".into(), |name| name.to_string_lossy().into_owned());
        self.requests.push(Request::Title(format!("sai · {}", folder.replace(char::is_control, " "))));

        let mut prompts = self.agent.session().prompts();
        prompts.extend(history::load(&cwd));
        self.composer.set_history(prompts);
        let (files, failed) = prompt::context_files(&cwd);
        self.composer.set_cwd(cwd);

        let is_new = !self.agent.session().visible().iter().any(|(_, entry)| matches!(entry, Entry::Message { .. }));
        if is_new {
            let header = self.header(&files);
            self.main().set_header(header);
        }
        failed.into_iter().for_each(|text| self.warn(text));
    }

    /// Finds the skills of the working directory and completes them together with the commands.
    pub fn load_skills(&mut self) {
        let names: Vec<&str> = COMMANDS.iter().map(|(name, ..)| *name).chain(ALIASES.map(|(alias, _)| alias)).collect();
        let is_command = |skill: &prompt::Skill| names.contains(&skill.name.as_str());
        let (skills, skipped) = prompt::skills(&self.shared.config, &self.agent.cwd());
        let (taken, skills): (Vec<_>, Vec<_>) = skills.into_iter().partition(is_command);
        self.skipped = skipped;
        self.skipped.extend(taken.into_iter().map(|skill| (skill.path, "Only the model can use it. A command has the same name.".into())));
        self.skills = skills;

        let builtin = COMMANDS.map(|(name, description, argument)| Command {
            name: name.into(),
            description: description.into(),
            takes_argument: argument == Argument::Required,
        });
        let skills = self.skills.iter().map(|skill| Command {
            name: skill.name.clone(),
            description: skill.description.clone(),
            takes_argument: false,
        });
        self.composer.set_commands(builtin.into_iter().chain(skills).collect());
    }

    fn skill_items(&self) -> Vec<Item> {
        let folder = |path: &Path| display_path(path.parent().unwrap_or(path));
        let usable = self.skills.iter().map(|skill| {
            let hidden = if skill.hidden { "only you · " } else { "" };
            Item::new(&skill.name, &skill.name, format!("{hidden}{}", folder(&skill.path)))
        });
        let skipped = self.skipped.iter().map(|(path, reason)| Item::new(folder(path), folder(path), reason).icon(Icon::Failed));
        usable.chain(skipped).collect()
    }

    /// What a new session starts with.
    fn header(&self, files: &[(PathBuf, String)]) -> Vec<Line<'static>> {
        let cwd = self.agent.cwd();
        let mut facts: Vec<String> = files.iter().map(|(path, _)| display_path(path)).collect();
        if !self.skills.is_empty() {
            facts.push(plural(self.skills.len(), "skill", "skills"));
        }
        if !self.skipped.is_empty() {
            facts.push(format!("{} not loaded · /skills", plural(self.skipped.len(), "skill", "skills")));
        }
        let servers = self.shared.config.mcp.values().filter(|server| !server.disabled).count();
        if servers > 0 {
            facts.push(plural(servers, "MCP server", "MCP servers"));
        }
        let name = vec![Span::styled("sai", bold()), Span::styled(format!(" {}", env!("CARGO_PKG_VERSION")), dim())];
        let mut lines = vec![name.into(), Line::styled(display_path(&cwd), dim())];
        lines.extend(facts.into_iter().map(|fact| Line::styled(fact, dim())));
        let [key, action] = hint("/help", "show keys and commands");
        lines.extend([Line::default(), vec![key, action].into()]);
        lines
    }

    // Going back.

    /// What the user can go back to, newest first.
    pub fn prompts(&self) -> Vec<Item> {
        let session = self.agent.session();
        let item = |(index, entry): (usize, &Entry)| {
            let (author, text) = message_text(entry)?;
            (author == USER).then(|| Item::new(index.to_string(), head_str(text.trim(), 300), ""))
        };
        session.visible().into_iter().rev().filter_map(item).collect()
    }

    pub fn open_rewind(&mut self) -> Result<()> {
        self.check_idle()?;
        self.open_list(Kind::Rewind, "Go back to a message", List::new(self.prompts(), "There are no messages yet.").filterable());
        Ok(())
    }

    /// Continues before a message, which returns to the input box.
    fn go_back(&mut self, index: usize) -> Result<()> {
        self.check_idle()?;
        if !self.shells.is_empty() {
            bail!("A command is running. Press esc to interrupt it first.");
        }
        let content = match self.agent.session().entries().get(index) {
            Some(Entry::Message { message: Message::User { content } }) => content.clone(),
            _ => bail!("This message no longer exists."),
        };
        self.agent.rewind(index);
        self.load_transcript();
        self.enter_folder();
        self.composer.prepend(to_prompt(content));
        self.notify("Files stay as they are.");
        Ok(())
    }

    // Pinned message.

    fn open_pins(&mut self) {
        let pinned = self.pin.as_ref().map(|(index, _)| index.to_string()).unwrap_or_default();
        let list = List::new(self.pins(), "There are no messages yet.").select(&pinned);
        self.open_list(Kind::Pins, "Pin a message", list);
    }

    fn pins(&self) -> Vec<Item> {
        let pinned = self.pin.as_ref().map(|(index, _)| *index);
        let session = self.agent.session();
        let item = |(index, entry): (usize, &Entry)| {
            let (author, text) = message_text(entry)?;
            let label = format!("{author}: {}", head_str(text.trim(), 300));
            Some(Item::new(index.to_string(), label, "").current(Some(index) == pinned))
        };
        session.visible().into_iter().rev().filter_map(item).collect()
    }

    /// Shows the message of a session entry in the pinned pane.
    pub fn set_pin(&mut self, index: Option<usize>) {
        self.pin = index.and_then(|index| {
            let (author, text) = message_text(self.agent.session().entries().get(index)?)?;
            let cell = if author == USER { Cell::Prompt(text) } else { Cell::answer(text) };
            Some((index, Transcript::of_cell(cell)))
        });
    }

    pub fn unpin(&mut self) {
        self.set_pin(None);
        self.agent.push(Entry::Pin { entry: None });
    }

    fn pin(&mut self, index: usize) {
        self.set_pin(Some(index));
        self.agent.push(Entry::Pin { entry: Some(index) });
        if crossterm::terminal::size().is_ok_and(|(width, _)| width < PIN_WIDTH) {
            self.notify(format!("The pinned message shows in windows of at least {PIN_WIDTH} columns."));
        }
    }

    // Subagents.

    pub fn agent_item(&self, child: &Subagent) -> Item {
        let progress = child.progress();
        let mut detail = progress.status.name().to_string();
        if progress.started.is_some() {
            detail.push_str(&format!(" {}", format_duration(progress.elapsed())));
        }
        let tokens = child.agent.generated.load(std::sync::atomic::Ordering::Relaxed);
        if tokens > 0 {
            detail.push_str(&format!(" · {}", count_tokens(tokens)));
        }
        Item::new(child.id(), &child.title, detail).icon(status_icon(progress.status))
    }

    fn agents(&self) -> Vec<Item> {
        let live = self.agent.subagents.list();
        self.earlier.iter().cloned().chain(live.iter().map(|child| self.agent_item(child))).collect()
    }

    /// Subagents of an earlier run are only known from their transcripts, which are read once.
    fn open_agents(&mut self) {
        let live = self.agent.subagents.list();
        let folder = self.agent.session().folder();
        let id = |path: &PathBuf| path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let saved = session::subagents(&folder).into_iter().filter(|path| !live.iter().any(|child| child.id() == id(path)));
        let saved = saved.filter_map(|path| {
            let session = Session::read(&path).ok()?;
            Some(Item::new(id(&path), session.title().unwrap_or("(no title)"), "earlier"))
        });
        self.earlier = saved.collect();
        self.open_list(Kind::Agents, "Subagents", List::new(self.agents(), "This session has no subagents."));
    }

    fn view_agent(&mut self, id: &str) -> Result<()> {
        if self.earlier.iter().any(|item| item.id == id) {
            let session = Session::read(&self.agent.session().folder().join(format!("{id}.jsonl")))?;
            self.views.insert(id.into(), View::new(Transcript::load(&session)));
        }
        self.view(id);
        Ok(())
    }

    pub fn stop_agent(&mut self, id: &str) {
        if let Some(child) = self.agent.subagents.active().into_iter().find(|child| child.id() == id) {
            child.stop(&self.agent);
        }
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
        items
    }

    pub fn open_tasks(&mut self) {
        self.open_list(Kind::Tasks, "Background tasks", List::new(self.tasks(), "There are no background tasks."));
    }

    fn task_details(&self, id: &str) -> Option<Vec<Line<'static>>> {
        let field = |name: &str, value: String| Line::from(vec![Span::styled(format!("{name} "), dim()), Span::raw(plain(&value))]);
        let mut lines = Vec::new();
        let (spec, error, output, log) = if let Some(job) = self.agent.background.jobs().into_iter().find(|job| job.id == id) {
            let view = job.view();
            let code = view.exit_code.map(|code| format!(", exit code {code}")).unwrap_or_default();
            lines.push(field("Status", format!("{} {}{code}", view.status.name(), format_duration(view.elapsed))));
            lines.push(field("Command", job.spec.command.clone()));
            (job.spec.clone(), view.error, view.output, view.log_path)
        } else {
            let watcher = self.agent.background.watchers().into_iter().find(|watcher| watcher.id == id)?;
            let view = watcher.view();
            lines.push(field("Mode", format!("{} every {}", watcher.mode.name(), format_interval(watcher.interval))));
            if watcher.mode != WatchMode::Interval {
                lines.push(field("Command", watcher.spec.command.clone()));
            }
            if let Some(time) = view.last_check {
                let code = view.exit_code.map(|code| format!(", exit code {code}")).unwrap_or_default();
                lines.push(field("Last check", format!("{}{code}", time.format("%-I:%M:%S %p"))));
            }
            (watcher.spec.clone(), view.error, view.output, view.log_path)
        };
        lines.extend(spec.instruction.map(|text| field("Instruction", text)));
        lines.push(field("Folder", display_path(&spec.cwd)));
        lines.push(field("Log", display_path(&log)));
        lines.extend(error.map(|text| field("Error", text)));
        let output = plain(&output);
        if !output.trim().is_empty() {
            lines.push(Line::default());
            lines.extend(output.trim_end().lines().map(|line| Line::raw(line.to_string())));
        }
        Some(lines)
    }

    /// Stops a task for the user and tells the model, without starting a run.
    fn stop_task(&mut self, id: &str) {
        let background = self.agent.background.clone();
        let agent = self.agent.clone();
        let label = self.tasks().into_iter().find(|item| item.id == id).map(|item| item.label).unwrap_or_default();
        let text = format!("The user stopped the background task {id}: {label}");
        if let Some(job) = background.running_jobs().into_iter().find(|job| job.id == id) {
            tokio::spawn(async move {
                if background.stop_process(&job.id).await.is_ok() {
                    agent.note(Message::Note { text });
                }
            });
        } else if background.watchers().iter().any(|watcher| watcher.id == id) && background.delete_watcher(id).is_ok() {
            agent.note(Message::Note { text });
        }
    }

    fn servers(&self) -> Vec<Item> {
        let item = |server: mcp::ServerInfo| {
            let (icon, detail) = match server.status {
                mcp::Status::Connecting => (Icon::Waiting, "connecting".into()),
                mcp::Status::Connected => {
                    let count = server.tools.iter().filter(|tool| tool.definition.is_some()).count();
                    (Icon::Done, plural(count, "tool", "tools"))
                }
                mcp::Status::Failed(error) => (Icon::Failed, error),
                mcp::Status::Disabled => (Icon::Stopped, "disabled".into()),
            };
            Item::new(&server.name, &server.name, detail).icon(icon)
        };
        self.shared.mcp.servers().into_iter().map(item).collect()
    }

    /// The error of a failed server, or its tools. Those that the model does not get are dim.
    fn server_details(&self, name: &str) -> Vec<Line<'static>> {
        let Some(server) = self.shared.mcp.servers().into_iter().find(|server| server.name == name) else { return Vec::new() };
        if let mcp::Status::Failed(error) = server.status {
            return plain(&error).lines().map(|line| Line::raw(line.to_string())).collect();
        }
        let tool = |tool: &std::sync::Arc<mcp::Tool>| {
            let style = if tool.definition.is_some() { bold() } else { dim() };
            let description = single_line(tool.description.trim().lines().next().unwrap_or_default());
            Line::from(vec![Span::styled(single_line(&tool.name), style), Span::styled(format!(" {description}"), dim())])
        };
        server.tools.iter().map(tool).collect()
    }

    fn reconnect_server(&self, name: String) {
        let agent = self.agent.clone();
        tokio::spawn(async move {
            agent.shared.mcp.reconnect(&name).await;
            agent.emit(Event::Changed);
        });
    }

    fn open_help(&mut self) {
        let (send, edit, background) = (format!("{ALT}+s"), format!("{ALT}+↑"), format!("{ALT}+b"));
        let line = format!("add a line, also {ALT}+enter, in some terminals shift+enter");
        let keys = [
            ("enter", "send, or queue while the agent works"),
            ("ctrl+j", line.as_str()),
            ("↑", "earlier prompts"),
            ("ctrl+_", "undo"),
            ("ctrl+w/u/k", "delete a word or to the start or end of the line"),
            ("esc", "interrupt, or close"),
            ("esc esc", "go back to an earlier message"),
            ("ctrl+c", "clear the input, twice to quit"),
            ("tab", "switch queued messages between steering and follow-up"),
            (send.as_str(), "interrupt and send queued messages now"),
            (edit.as_str(), "edit queued messages"),
            (background.as_str(), "send the running command to the background"),
            ("↓", "select a subagent or the background tasks"),
            ("shift+tab", "change the thinking level"),
            ("ctrl+l", "choose the model"),
            ("ctrl+o", "show or hide details"),
            ("ctrl+g", "edit the input in $EDITOR"),
            ("ctrl+v", "paste an image or text"),
            ("pgup/pgdn", "scroll"),
            (ANSWER_KEYS, "previous or next answer"),
            ("@", "complete a file"),
            ("!", "run a command and show its output to the model"),
        ];
        let mut lines: Vec<Line> = keys.iter().map(|(key, action)| Line::from(hint(key, action).to_vec())).collect();
        lines.push(Line::default());
        lines.extend(COMMANDS.iter().map(|(name, description, _)| Line::from(hint(&format!("/{name}"), description).to_vec())));
        lines.push(Line::default());
        lines.push(Line::styled(format!("Config: {}", display_path(&Config::path())), dim()));
        self.dialog = Some(Dialog::Text { title: "Help".into(), pager: Pager::new(lines), task: None });
    }

    // Dialogs.

    pub fn dialog_key(&mut self, key: KeyEvent) {
        let Some(mut dialog) = self.dialog.take() else { return };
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
                    let Some(item) = list.selected().cloned() else { return self.dialog = Some(dialog) };
                    return self.choose(*kind, item).unwrap_or_else(|error| self.report(&error));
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
                KeyCode::Char('p') if *kind == Kind::Pins => {
                    if let Some(index) = list.selected().and_then(|item| item.id.parse().ok()) {
                        self.pin(index);
                    }
                }
                KeyCode::Char('r') if *kind == Kind::Servers => {
                    if let Some(item) = list.selected() {
                        self.reconnect_server(item.id.clone());
                    }
                }
                _ if is_x && matches!(kind, Kind::Pins | Kind::Tasks | Kind::Agents) => {
                    if let Some(item) = list.selected() {
                        self.remove(*kind, &item.id.clone());
                    }
                }
                _ => list.key(key),
            },
            Dialog::Text { pager, task, .. } => match key.code {
                KeyCode::Esc => {
                    if let Some(task) = task {
                        self.open_list(
                            Kind::Tasks,
                            "Background tasks",
                            List::new(self.tasks(), "There are no background tasks.").select(task),
                        );
                    }
                    return;
                }
                _ if is_x => {
                    if let Some(task) = task {
                        self.stop_task(task);
                    }
                }
                code => drop(pager.key(code)),
            },
            Dialog::Confirm { .. } => match key.code {
                KeyCode::Enter => {
                    if let Dialog::Confirm { then, .. } = dialog {
                        self.proceed(then).unwrap_or_else(|error| self.report(&error));
                    }
                    return;
                }
                KeyCode::Esc => return,
                _ => {}
            },
        }
        self.dialog = Some(dialog);
    }

    /// Enter on an item of a list.
    fn choose(&mut self, kind: Kind, item: Item) -> Result<()> {
        match kind {
            Kind::Agents => self.view_agent(&item.id)?,
            Kind::Models => self.set_model(&item.id)?,
            Kind::Classifier => {
                self.save(|state| state.classifier = Some(item.id.clone()).filter(|id| id != SESSION_MODEL));
                self.open_permissions();
            }
            Kind::Permissions if item.id == "classifier" => self.open_classifier(),
            Kind::Permissions => drop(self.command("permissions", &item.id)),
            Kind::Pins => {
                if let Ok(index) = item.id.parse() {
                    self.pin(index);
                }
            }
            Kind::Rewind => self.go_back(item.id.parse()?)?,
            Kind::Skills if item.icon.is_none() => {
                self.focus = Focus::Input;
                self.composer.paste(&format!("/{} ", item.id));
            }
            Kind::Skills => {
                let lines = vec![Line::raw(plain(&item.detail))];
                self.dialog = Some(Dialog::Text { title: item.label, pager: Pager::new(lines), task: None });
            }
            Kind::Servers => {
                let mut lines = self.server_details(&item.id);
                if lines.is_empty() {
                    lines.push(Line::raw(item.detail));
                }
                self.dialog = Some(Dialog::Text { title: item.label, pager: Pager::new(lines), task: None });
            }
            Kind::Sessions { .. } => self.leave(Next::Open(item.id.into()))?,
            Kind::Tasks => {
                let lines = self.task_details(&item.id).unwrap_or_default();
                self.dialog = Some(Dialog::Text { title: item.label, pager: Pager::new(lines), task: Some(item.id) });
            }
            Kind::Thinking => self.set_level(&item.id)?,
        }
        Ok(())
    }

    /// `x` on an item of a list.
    fn remove(&mut self, kind: Kind, id: &str) {
        match kind {
            Kind::Pins if self.pin.as_ref().is_some_and(|(index, _)| index.to_string() == id) => self.unpin(),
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
                    let current = self.agent.choice().map(|choice| choice.model.name()).unwrap_or_default();
                    list.set_items(self.models(&current));
                    list.empty = if self.is_listed { "No model is available." } else { "Asking the servers for their models." };
                }
                Kind::Pins => list.set_items(self.pins()),
                Kind::Servers => list.set_items(self.servers()),
                Kind::Tasks => list.set_items(self.tasks()),
                Kind::Classifier | Kind::Permissions | Kind::Rewind | Kind::Sessions { .. } | Kind::Skills | Kind::Thinking => {}
            },
            Dialog::Text { pager, task: Some(task), .. } => {
                // The details stay when the task is gone.
                if let Some(lines) = self.task_details(task) {
                    pager.set_lines(lines);
                }
            }
            Dialog::Text { .. } | Dialog::Confirm { .. } => {}
        }
        self.dialog = Some(dialog);
    }

    pub fn dialog_height(&mut self, width: u16) -> u16 {
        match &mut self.dialog {
            Some(Dialog::List { list, .. }) => list.rows() + frame_rows(1),
            Some(Dialog::Text { pager, .. }) => {
                let rows = pager.rows(width.saturating_sub(4).into());
                u16::try_from(rows).unwrap_or(u16::MAX).min(PAGER_ROWS) + frame_rows(1)
            }
            Some(Dialog::Confirm { lines, .. }) => lines.len() as u16 + frame_rows(1),
            None => 0,
        }
    }

    pub fn draw_dialog(&mut self, frame: &mut Frame, area: Rect) {
        let pinned = self.pin.as_ref().map(|(index, _)| index.to_string());
        let Some(dialog) = &mut self.dialog else { return };
        let height = usize::from(area.height.saturating_sub(frame_rows(1)));
        let width = usize::from(area.width.saturating_sub(4));
        match dialog {
            Dialog::List { kind, title: name, list } => {
                let selected = list.selected();
                let id = selected.map(|item| item.id.as_str());
                let is_failed = selected.is_some_and(|item| matches!(item.icon, Some(Icon::Failed)));
                let is_active = selected.is_some_and(|item| matches!(item.icon, Some(Icon::Running | Icon::Waiting)));
                let mut keys = Vec::new();
                if list.len() > 0 {
                    keys.push(("↑/↓", "select"));
                }
                match kind {
                    _ if id.is_none() => {}
                    Kind::Pins if id == pinned.as_deref() => keys.push(("x", "unpin")),
                    Kind::Pins => keys.push(("p", "pin")),
                    Kind::Agents => keys.push(("enter", "view")),
                    Kind::Tasks | Kind::Servers => keys.push(("enter", "details")),
                    Kind::Rewind => keys.push(("enter", "go back")),
                    Kind::Sessions { .. } => keys.push(("enter", "resume")),
                    Kind::Skills if is_failed => keys.push(("enter", "details")),
                    Kind::Skills => keys.push(("enter", "use")),
                    _ => keys.push(("enter", "choose")),
                }
                if matches!(kind, Kind::Tasks | Kind::Agents) && is_active {
                    keys.push(("x", "stop"));
                }
                if *kind == Kind::Servers && is_failed {
                    keys.push(("r", "reconnect"));
                }
                if let Kind::Sessions { all } = kind {
                    keys.push(("tab", if *all { "this folder" } else { "all folders" }));
                }
                keys.push(("esc", if *kind == Kind::Classifier { "back" } else { "close" }));
                let mut heading = title(name);
                if list.len() > usize::from(list.rows()) {
                    heading.push_span(Span::styled(format!(" · {}", list.len()), dim()));
                }
                draw_frame(frame, area, heading, vec![list.lines(width, height)], hints(keys));
            }
            Dialog::Text { title: name, pager, task } => {
                let body = pager.view(width, height);
                let mut keys = Vec::new();
                if pager.is_scrollable() {
                    keys.push(("↑/↓", "scroll"));
                }
                if let Some(task) = task {
                    let background = &self.agent.background;
                    if background.running_jobs().iter().any(|job| job.id == *task) || background.watchers().iter().any(|w| w.id == *task) {
                        keys.push(("x", "stop"));
                    }
                }
                keys.push(("esc", if task.is_some() { "back" } else { "close" }));
                draw_frame(frame, area, title(name), vec![body], hints(keys));
            }
            Dialog::Confirm { title: name, lines, .. } => {
                draw_frame(frame, area, title(name), vec![lines.clone()], hints([("enter", "continue"), ("esc", "cancel")]));
            }
        }
    }

    /// Opens the draft in the user's editor.
    pub fn edit_draft(&mut self) -> Result<()> {
        let editor = ["VISUAL", "EDITOR"].iter().find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()));
        let editor = editor.unwrap_or_else(|| "vi".into());
        let prompt = self.composer.input();
        let text = edit(&editor, &prompt.text)?.trim_end().to_string();
        self.composer.set(Prompt { text, images: prompt.images });
        self.focus = Focus::Input;
        Ok(())
    }
}

/// Lets a program change a text in a private temporary file.
fn edit(editor: &str, text: &str) -> Result<String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path = std::env::temp_dir().join(format!("sai-{}.md", crate::text::new_id()));
    let mut file =
        std::fs::File::options().write(true).create_new(true).mode(0o600).open(&path).context("Cannot create a temporary file")?;
    file.write_all(text.as_bytes())?;
    drop(file);
    // The variable can contain arguments, as in `code --wait`.
    let status = Process::new("sh").args(["-c", &format!("{editor} \"$1\""), "sh"]).arg(&path).status();
    let edited = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    if !status.with_context(|| format!("Cannot start {editor}"))?.success() {
        bail!("{editor} failed, so the input is unchanged.");
    }
    edited.context("Cannot read the edited text")
}

/// Author and text of messages that can be pinned.
fn message_text(entry: &Entry) -> Option<(&'static str, String)> {
    let (author, text) = match entry {
        Entry::Message { message: Message::User { content } } => (USER, prompt_text(content)),
        Entry::Message { message: Message::Assistant(message) } => ("sai", message.text.trim().to_string()),
        _ => return None,
    };
    (!text.trim().is_empty()).then_some((author, text))
}
