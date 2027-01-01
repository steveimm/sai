use std::sync::Arc;

use anyhow::{Context, Result, bail};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use serde_json::{Map, json};

use crate::agent::Agent;
use crate::agent::events::Event;
use crate::config::{Config, Kind as ProviderKind, LEVELS, Model, Price, State};
use crate::config_text::key;
use crate::session::Entry as SessionEntry;
use crate::setup::{self, Described, Entry, Seen, addresses, already_there, described, find_models, has, has_changed, programs};
use crate::start;
use crate::text::{display_path, format_tokens, new_id, plain, plural, single_line};
use crate::tui::app::{App, Done};
use crate::tui::cell::Icon;
use crate::tui::commands::{Dialog, DialogHits, Kind, Next};
use crate::tui::composer::is_system_key;
use crate::tui::dialog::{Item, List, frame_rows};
use crate::tui::draft::paste_line;
use crate::tui::form::{Field, FieldHit, Form};
use crate::tui::theme::dim;

const OPENAI: &str = ProviderKind::OpenaiChatCompletions.id();
const CLAUDE_CODE: &str = ProviderKind::ClaudeCode.id();
const CODEX: &str = ProviderKind::Codex.id();
/// What `/provider` can add.
const KINDS: [(&str, &str); 3] = [
    (OPENAI, "any server with an OpenAI-compatible Chat Completions endpoint"),
    (CLAUDE_CODE, "the models of Claude Code, which has to be installed and signed in"),
    (CODEX, "the models of Codex, which has to be installed and signed in"),
];

// The fields of the form.
const ADDRESS: usize = 0;
const KEY: usize = 1;
const ID: usize = 2;
const NAME: usize = 3;
const EFFORT: usize = 4;
const KWARGS: usize = 5;
const WINDOW: usize = 6;
const IMAGES: usize = 7;
const PRICES: [usize; 4] = [8, 9, 10, 11];

/// The right address of a server, or the most likely one, and its models.
pub type Found = (String, Result<Vec<Model>>);

/// The form that describes a model and its server.
pub struct Setup {
    pub(super) form: Form,
    /// The models of the server while the user chooses one.
    pub list: Option<List>,
    known: Option<Known>,
    asked: Option<Question>,
    /// The model that the form changes, or None for a new one.
    edited: Option<Edited>,
}

struct Edited {
    described: Described,
    /// Whether the form was opened from the list and goes back to it.
    from_list: bool,
}

/// What is known about the server with an address and a key.
struct Known {
    entered: [String; 2],
    address: String,
    /// None when it did not answer.
    models: Option<Vec<Model>>,
}

/// A question to the server whose answer is still to come.
struct Question {
    id: String,
    /// Whether the form goes on as after enter once the answer is there.
    is_submitted: bool,
}

/// What enter leads to.
enum Step {
    /// The user has to do something first.
    Stay,
    Ask,
    Save(Box<Entry>),
}

impl Setup {
    fn new() -> Self {
        let key = "It is saved in config.toml, and ${NAME} stands for an environment variable. \
                   Leave it empty when the server has none or config.toml already has it.";
        Self::with("", key)
    }

    /// The form of a model that the config has.
    fn edit(mut described: Described, from_list: bool) -> Self {
        let others = plural(described.others.len(), "other model", "other models");
        let used = match described.others.is_empty() {
            true => String::new(),
            false => format!(" Also used by {others} of {}.", single_line(&described.provider)),
        };
        let key = "It is saved in config.toml, and ${NAME} stands for an environment variable. Leave it empty when the server has none.";
        let mut setup = Self::with(&used, key);

        let (form, entry) = (&mut setup.form, &mut described.entry);
        let price = |price: f64| if price > 0.0 { price.to_string() } else { String::new() };
        form.set_text(ADDRESS, &entry.base_url);
        form.set_text(KEY, &entry.api_key);
        form.set_text(ID, &entry.id);
        form.set_text(NAME, &entry.name);
        form.choose(EFFORT, &entry.levels);
        if !entry.template_kwargs.is_empty() {
            // All spaces count in there.
            form.go_to(KWARGS);
            form.insert(&json!(entry.template_kwargs).to_string());
            form.go_to(ADDRESS);
        }
        form.set_text(WINDOW, &entry.context_window.map(|window| window.to_string()).unwrap_or_default());
        form.choose(IMAGES, if entry.images { &["supported"] } else { &[] });
        let prices = [entry.price.input, entry.price.output, entry.price.cached_input, entry.price.cache_write];
        PRICES.into_iter().zip(prices).for_each(|(field, value)| form.set_text(field, &price(value)));

        // The form leaves out some spaces, which is no change by the user.
        for (field, text) in [(KEY, &mut entry.api_key), (ID, &mut entry.id), (NAME, &mut entry.name)] {
            *text = form.text(field).into();
        }
        setup.edited = Some(Edited { described, from_list });
        setup
    }

    /// `used` says who else has the address, and `key` what to do with the key.
    fn with(used: &str, key: &'static str) -> Self {
        let address = format!("The address of the server. It ends where /chat/completions begins.{used}");
        let fields = vec![
            Field::text("Address", "http://localhost:8000/v1", address),
            Field::secret("API key", "none", key),
            Field::text(
                "Model ID",
                "choose from the server",
                "The name of the model on the server. Press enter while it is empty to see the list.",
            ),
            Field::text("Name", "same as the model ID", "How sai shows the model"),
            Field::options("Effort", &LEVELS, "The levels of reasoning that the model supports. Leave all off when it has none."),
            Field::text(
                "Template kwargs",
                r#"none, or for example {"enable_thinking": "$thinking"}"#,
                "Optional chat_template_kwargs as JSON. \
                 $thinking is true, or false for off. $effort is the level. For off, it is none, or left out if $thinking is used.",
            ),
            Field::text("Context window", "as the server says", "In tokens"),
            Field::options("Images", &["supported"], "Whether the model can read images"),
            Field::text("Input price", "0", "In dollars per million tokens. With prices, sai shows what a session costs."),
            Field::text("Output price", "0", "In dollars per million tokens"),
            Field::text("Cached input price", "0", "In dollars per million tokens of the input that the server had in its cache"),
            Field::text("Cache write price", "0", "In dollars per million tokens of the input that the server wrote to its cache"),
        ];
        Self { form: Form::new(fields), list: None, known: None, asked: None, edited: None }
    }

    /// The entry before the user has changed it.
    fn old(&self) -> Option<&Entry> {
        self.edited.as_ref().map(|edited| &edited.described.entry)
    }

    /// The addresses that the user can mean. The one in the config is complete.
    fn addresses(&self) -> Result<Vec<String>> {
        let typed = self.form.text(ADDRESS).trim_end_matches('/');
        match self.old() {
            Some(old) if old.base_url.trim_end_matches('/') == typed => Ok(vec![typed.into()]),
            _ => addresses(self.form.text(ADDRESS)),
        }
    }

    /// Checks what was entered, or says what is wrong in which field. The ID can still be empty.
    fn entry(&self) -> Result<Entry, (usize, String)> {
        let text = |field| self.form.text(field).to_string();
        let mut base_url = match self.known() {
            Some(known) => known.address.clone(),
            None => self.addresses().map_err(|error| (ADDRESS, error.to_string()))?.swap_remove(0),
        };
        if let Some(old) = self.old().filter(|old| old.base_url.trim_end_matches('/') == base_url) {
            base_url = old.base_url.clone();
        }
        let id = text(ID);
        if let Some(Edited { described, .. }) = &self.edited
            && described.others.contains(&id)
        {
            return Err((ID, already_there(&described.provider, &id)));
        }
        let template_kwargs = match self.form.text(KWARGS) {
            "" => Map::new(),
            json => serde_json::from_str(json).map_err(|error| (KWARGS, format!("This is not a JSON object: {error}")))?,
        };
        let levels = self.form.chosen(EFFORT);
        let is_new = self.old().is_none_or(|old| old.levels != levels || old.template_kwargs != template_kwargs);
        if is_new && levels.is_empty() && ["$thinking", "$effort"].iter().any(|placeholder| has(&template_kwargs, placeholder)) {
            return Err((EFFORT, "The template kwargs use the level, so choose the levels, such as off and high".into()));
        }
        let context_window = match self.form.text(WINDOW).replace(['_', ',', ' '], "").as_str() {
            "" => None,
            number => Some(number.parse().ok().filter(|window| *window > 0).ok_or((WINDOW, "This is not a number of tokens.".into()))?),
        };
        let images = !self.form.chosen(IMAGES).is_empty();
        let [input, output, cached_input, cache_write] = PRICES.map(|field| self.price(field));
        let price = Price { input: input?, output: output?, cached_input: cached_input?, cache_write: cache_write? };
        Ok(Entry { base_url, api_key: text(KEY), id, name: text(NAME), levels, template_kwargs, context_window, images, price })
    }

    fn price(&self, field: usize) -> Result<f64, (usize, String)> {
        match self.form.text(field).trim_start_matches('$') {
            "" => Ok(0.0),
            number => number
                .parse()
                .ok()
                .filter(|price: &f64| price.is_finite() && *price >= 0.0)
                .ok_or((field, "This is not a price, such as 0.28".into())),
        }
    }

    fn fail(&mut self, field: usize, problem: impl Into<String>) {
        self.form.go_to(field);
        self.form.tell(Icon::Failed, problem);
    }

    /// The address and the key as they are now.
    fn entered(&self) -> [String; 2] {
        [ADDRESS, KEY].map(|field| self.form.text(field).to_string())
    }

    fn known(&self) -> Option<&Known> {
        self.known.as_ref().filter(|known| known.entered == self.entered())
    }

    fn models(&self) -> Option<&[Model]> {
        self.known()?.models.as_deref()
    }

    /// Goes on after enter as far as possible.
    fn submit(&mut self) -> Step {
        let entry = match self.entry() {
            Ok(entry) => entry,
            Err((field, problem)) => {
                self.fail(field, problem);
                return Step::Stay;
            }
        };
        // The user reads a warning, which any other key would have taken away.
        if matches!(self.form.told(), Some(Icon::Stopped)) {
            return Step::Save(entry.into());
        }
        let on_server = |entry: &Entry| (entry.base_url.clone(), entry.api_key.clone(), entry.id.clone(), entry.context_window);
        if self.old().is_some_and(|old| on_server(old) == on_server(&entry)) {
            return Step::Save(entry.into());
        }
        let Some(models) = self.models() else { return Step::Ask };
        if let Some(model) = models.iter().find(|model| model.config.id == entry.id) {
            let is_same = self.old().is_some_and(|old| old.context_window == entry.context_window);
            let context_window = entry.context_window.or(model.config.context_window.filter(|_| !is_same));
            return Step::Save(Entry { context_window, ..entry }.into());
        }
        if entry.id.is_empty() {
            self.offer();
        } else {
            self.form.go_to(ID);
            self.form
                .tell(Icon::Stopped, format!("The server does not list {}. Press enter again to {} it anyway.", entry.id, self.action()));
        }
        Step::Stay
    }

    /// Lets the user choose a model of the server, or fills in the only one.
    fn offer(&mut self) {
        let window = |model: &Model| model.config.context_window.map_or(String::new(), |window| format_tokens(window) + " context");
        let models = self.models().unwrap_or_default().iter();
        let mut items: Vec<Item> = models.map(|model| Item::new(&model.config.id, &model.config.id, window(model))).collect();
        match items.len() {
            0 => {
                // The next enter asks again, because a model may be loaded until then.
                self.known = None;
                self.fail(ID, "The server lists no models. Enter the ID, or press enter to ask again.");
            }
            1 => {
                let id = items.remove(0).id;
                self.form.go_to(ID);
                self.form.set_text(ID, &id);
                self.form.tell(Icon::Done, "This is the only model of the server.");
            }
            _ => self.list = Some(List::new(items, "").filterable()),
        }
    }

    /// What enter does in the end.
    fn action(&self) -> &'static str {
        if self.edited.is_some() { "save" } else { "add" }
    }

    /// Goes on with a form that was closed. Only what was entered counts, because the server may have changed.
    fn reopen(mut self, closed: Self) -> Self {
        self.form.take_over(closed.form);
        if self.edited.is_some() {
            // Otherwise a change that the user has given up could be saved later, and a key is only dots.
            self.form.tell(Icon::Waiting, "These changes are not saved yet. Press esc to drop them.");
        }
        self
    }

    /// Whether the note about changes of a form that was closed is shown.
    fn offers_to_drop(&self) -> bool {
        matches!(self.form.told(), Some(Icon::Waiting))
    }

    /// Whether the user has entered something else than the config says. What is not valid is never in the config.
    fn is_changed(&self) -> bool {
        self.entry().ok().as_ref() != self.old()
    }

    /// The model that the form changes, as the user has seen it.
    fn seen(&self) -> Option<&Seen> {
        self.edited.as_ref().map(|edited| &edited.described.seen)
    }

    /// Takes the answer of the server. Returns whether to go on as after enter.
    fn answer(&mut self, (address, models): Found) -> bool {
        let is_submitted = self.asked.take().is_some_and(|question| question.is_submitted);
        if matches!(self.form.told(), Some(Icon::Running)) {
            self.form.go_to(self.form.focus());
        }
        let is_on_id = self.form.focus() == ID && self.form.told().is_none();
        let has_id = !self.form.text(ID).is_empty();

        let (models, error) = match models {
            Ok(models) => (Some(models), None),
            // An unfinished escape sequence would take away what is added below.
            Err(error) => (None, Some(plain(&format!("{error:#}")))),
        };
        if models.is_some() {
            self.form.set_text(ADDRESS, &address);
        }
        self.known = Some(Known { entered: self.entered(), address, models });
        match error {
            None if is_submitted => return true,
            None if is_on_id && !has_id => self.offer(),
            Some(error) if is_submitted && has_id => {
                self.form.tell(Icon::Stopped, format!("{error}\nPress enter again to {} the model anyway.", self.action()));
            }
            Some(error) if is_submitted => self.fail(ADDRESS, error),
            Some(error) if is_on_id => self.form.tell(Icon::Failed, error),
            _ => {}
        }
        false
    }

    /// Returns whether the server has to be asked, because the user has come to the field for the ID.
    fn change(&mut self, input: impl FnOnce(&mut Form) -> bool) -> bool {
        let (entered, field) = (self.entered(), self.form.focus());
        if input(&mut self.form) || self.form.focus() != field {
            self.changed(&entered);
        }
        let has_come = self.form.focus() == ID && field != ID;
        if has_come && self.models().is_some() && self.form.text(ID).is_empty() {
            self.offer();
        }
        has_come && self.models().is_none() && self.addresses().is_ok()
    }

    /// After a change or in another field, the user has to press enter again. An answer about another address or key is worth nothing.
    fn changed(&mut self, before: &[String; 2]) {
        let is_same = self.entered() == *before;
        self.asked = self.asked.take().filter(|_| is_same).map(|question| Question { is_submitted: false, ..question });
    }

    pub fn paste(&mut self, text: &str) {
        match &mut self.list {
            Some(list) => list.type_filter(&paste_line(text)),
            None => {
                let entered = self.entered();
                if self.form.paste(text) {
                    self.changed(&entered);
                }
            }
        }
    }

    pub fn height(&self, width: u16) -> u16 {
        match &self.list {
            Some(list) => list.rows() + frame_rows(1),
            None => self.form.height(width),
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect, hits: &mut DialogHits) {
        if let Some(list) = &mut self.list {
            let found = (list.count() > 0).then_some([("↑/↓", "select"), ("enter", "choose")]);
            let keys = hits.hints(area, found.into_iter().flatten().chain([("esc", "back")]));
            return list.draw(frame, area, "Model ID", keys);
        }

        let options = self.form.is_on_options().then_some([("←/→", "select"), ("space", "toggle")]);
        let is_choosing = self.form.focus() == ID && self.form.text(ID).is_empty();
        let enter = (!self.offers_to_drop()).then_some(("enter", if is_choosing { "choose" } else { self.action() }));
        let esc = match &self.edited {
            _ if self.offers_to_drop() => "drop",
            Some(edited) if edited.from_list => "back",
            _ => "close",
        };
        let keys = hits.hints(area, options.into_iter().flatten().chain([("tab", "next")]).chain(enter).chain([("esc", esc)]));
        let title = self.edited.as_ref().map(|edited| format!("Edit {}", edited.described.seen.name));
        self.form.draw(frame, area, title.as_deref().unwrap_or("Add a provider"), keys, &mut hits.fields);
    }
}

impl App {
    /// `/provider`, with what to add, a model to edit, or a list to choose from.
    pub fn open_provider(&mut self, name: &str) -> Result<()> {
        self.check_idle()?;
        match name {
            "" => self.open_providers("")?,
            OPENAI => {
                self.open_setup(Setup::new());
            }
            CLAUDE_CODE | CODEX => {
                let kind = if name == CODEX { ProviderKind::Codex } else { ProviderKind::ClaudeCode };
                if self.shared.config().has_provider(kind) {
                    self.open_models();
                    return Ok(());
                }
                let done = self.done.clone();
                self.notify(format!("Asking {} for its models", kind.name()));
                tokio::spawn(async move { done.send(Done::Program(kind, setup::check_program(kind).await)) });
            }
            _ => match Described::load(name)? {
                Some(described) => self.edit_model(described, false),
                None => bail!("There is no provider or model {name}. See /provider"),
            },
        }
        Ok(())
    }

    /// What can be added, and the models that the config describes, with the cursor on one of them.
    fn open_providers(&mut self, selected: &str) -> Result<()> {
        let list = List::new(providers(&Config::load()?), "").select(selected);
        self.open_list(Kind::Providers, "Provider", list);
        Ok(())
    }

    /// Enter on an item of the list.
    pub fn choose_provider(&mut self, name: &str) -> Result<()> {
        if !is_model(name) {
            return self.open_provider(name);
        }
        self.check_idle()?;
        self.edit_model(Described::load(name)?.with_context(|| has_changed(name))?, true);
        Ok(())
    }

    fn edit_model(&mut self, described: Described, from_list: bool) {
        self.open_setup(Setup::edit(described, from_list));
    }

    /// Opens a form with what was entered before it was closed, unless the config says something else about the model since then.
    fn open_setup(&mut self, setup: Setup) {
        let closed = self.setups.iter().position(|closed| closed.seen() == setup.seen()).map(|at| self.setups.remove(at));
        let setup = match closed {
            Some(closed) => setup.reopen(closed),
            None => setup,
        };
        self.dialog = Some(Dialog::Setup(Box::new(setup)));
    }

    /// The question before an item of the list is removed: its title, more about it, and what happens then.
    pub fn removal(&self, item: &Item) -> Result<(String, Vec<Line<'static>>, Next)> {
        let config = Config::load()?;
        let is_shown = |other: &Item| other.id == item.id && other.detail == item.detail;
        let seen = Seen::load(&item.id)?.filter(|_| providers(&config).iter().any(is_shown)).with_context(|| has_changed(&item.id))?;
        let provider = seen.last_of.iter().map(|provider| format!("Also removes the provider {}", single_line(provider)));
        let address = is_model(&item.id).then(|| single_line(&item.detail));
        let programs = programs(&config, &item.id).map(|name| format!("[providers.{}]", single_line(&key(name))));
        let more = address.into_iter().chain(provider).chain(programs).map(|line| Line::styled(line, dim()));
        let lines = std::iter::once(Line::raw(single_line(&item.label))).chain(more).collect();
        let what = if is_model(&item.id) { "model" } else { "provider" };
        Ok((format!("Remove this {what} from config.toml"), lines, Next::Remove(seen)))
    }

    /// Removes a model or a program from the config, with the list on screen.
    pub fn remove_provider(&mut self, seen: &Seen) -> Result<()> {
        self.check_unused()?;
        let old = self.shared.config();
        seen.remove()?;
        let is_gone = |model: &str| seen.has_model(&old, model);
        let state = self.shared.state.read().unwrap().clone();
        let [had_model, had_classifier] = [&state.model, &state.classifier].map(|model| model.as_deref().is_some_and(is_gone));
        self.notify(format!("Removed {}", seen.name));
        if had_classifier {
            self.warn("Auto mode uses the session model now.".into());
        }
        if had_model || had_classifier {
            self.save(|state| {
                state.model.take_if(|model| is_gone(model));
                state.classifier.take_if(|model| is_gone(model));
            });
        }

        // Before the new config is used, because the servers have to list their models again after that.
        self.shared.models.write().unwrap().retain(|model| !is_gone(&model.name()));
        for child in self.agent.subagents.list() {
            let agent = &child.agent;
            if !agent.choice().is_some_and(|choice| is_gone(&choice.model.name())) {
                continue;
            }
            let found = start::choose_for_subagent(&self.shared, &agent.session());
            match found {
                Some((choice, warning)) => {
                    agent.set_choice(choice);
                    warning.into_iter().for_each(|text| agent.emit(Event::Warning(text)));
                }
                None => agent.forget_choice(),
            }
        }
        let config = Config::load()?;
        let items = providers(&config);
        self.use_config(config);
        if let Some(Dialog::List { list, .. }) = &mut self.dialog {
            list.set_items_after_deletion(items);
        }
        Ok(())
    }

    /// Adds the program after it was found to work, and lets the user choose one of its models.
    pub fn program_answered(&mut self, kind: ProviderKind, tried: Result<()>) {
        let name = kind.name();
        let added = tried.and_then(|()| {
            if self.check_idle().is_err() {
                bail!("The agent is working, so {name} was not added. Run /provider {} again when it is done.", kind.id());
            }
            let is_new = setup::add_program(kind)?;
            self.use_config(Config::load()?);
            Ok(is_new)
        });
        let is_new = match added {
            Ok(is_new) => is_new,
            Err(error) => return self.report(&error),
        };
        // When the user did not wait for the answer, the list would get what they type.
        let is_busy = self.dialog.is_some() || !self.typing().is_empty();
        if is_new {
            let next = if is_busy { ". Choose a model with /model" } else { "" };
            self.notify(format!("Added {name} to {}{next}", display_path(&Config::path())));
        }
        if !is_busy {
            self.open_models();
        }
    }

    pub fn press_setup(&mut self, field: FieldHit) {
        let Some(Dialog::Setup(mut setup)) = self.dialog.take() else { return };
        if setup.change(|form| form.press(field)) {
            self.ask_server(&mut setup, false);
        }
        self.dialog = Some(Dialog::Setup(setup));
    }

    /// What was entered is still there when the form opens again. Without a change, there is nothing to keep.
    pub fn close_setup(&mut self, setup: Box<Setup>) {
        let name = |setup: &Setup| setup.seen().map(|seen| seen.name.clone());
        self.setups.retain(|closed| name(closed) != name(&setup));
        if setup.edited.is_none() || setup.is_changed() {
            self.setups.push(*setup);
        }
    }

    pub fn setup_key(&mut self, mut setup: Box<Setup>, key: KeyEvent) {
        let is_dropped = setup.offers_to_drop() && key.code == KeyCode::Esc;
        if setup.offers_to_drop() {
            // A second enter right after the one that has opened the form would save what the user has not read about.
            if key.code == KeyCode::Enter {
                return self.dialog = Some(Dialog::Setup(setup));
            }
            setup.form.go_to(setup.form.focus());
        }
        match (&mut setup.list, key.code) {
            (Some(_), KeyCode::Esc) => setup.list = None,
            (Some(list), KeyCode::Enter) => {
                if let Some(id) = list.selected().map(|item| item.id.clone()) {
                    setup.list = None;
                    setup.form.set_text(ID, &id);
                    setup.form.go_to(NAME);
                }
            }
            (Some(list), _) => list.key(key),
            (None, KeyCode::Esc) => {
                let listed = setup.edited.as_ref().filter(|edited| edited.from_list).map(|edited| edited.described.seen.name.clone());
                if !is_dropped {
                    self.close_setup(setup);
                }
                return listed.map_or(Ok(()), |name| self.open_providers(&name)).unwrap_or_else(|error| self.report(&error));
            }
            (None, KeyCode::Enter) if !is_system_key(key) => return self.submit_setup(setup),
            (None, KeyCode::Char('v')) if key.modifiers == KeyModifiers::CONTROL => self.paste_clipboard(),
            (None, _) => {
                if setup.change(|form| form.key(key)) {
                    self.ask_server(&mut setup, false);
                }
            }
        }
        self.dialog = Some(Dialog::Setup(setup));
    }

    fn ask_server(&self, setup: &mut Setup, is_submitted: bool) {
        setup.form.tell(Icon::Running, "Asking the server for its models");
        if let Some(question) = &mut setup.asked {
            question.is_submitted |= is_submitted;
            return;
        }
        let [_, key] = setup.entered();
        let Ok(addresses) = setup.addresses() else { return };
        let server = setup.edited.as_ref().map(|edited| edited.described.server.clone());
        let (id, config, done) = (new_id(), self.shared.config(), self.done.clone());
        setup.asked = Some(Question { id: id.clone(), is_submitted });
        tokio::spawn(async move { done.send(Done::Setup(id, find_models(addresses, &key, server.as_ref(), &config).await)) });
    }

    fn submit_setup(&mut self, mut setup: Box<Setup>) {
        match setup.submit() {
            Step::Stay => {}
            Step::Ask => self.ask_server(&mut setup, true),
            Step::Save(entry) => return self.save_setup(setup, &entry),
        }
        self.dialog = Some(Dialog::Setup(setup));
    }

    pub fn setup_answered(&mut self, id: &str, found: Found) {
        match self.dialog.take() {
            Some(Dialog::Setup(mut setup)) if setup.asked.as_ref().is_some_and(|question| question.id == id) => {
                if setup.answer(found) {
                    return self.submit_setup(setup);
                }
                self.dialog = Some(Dialog::Setup(setup));
            }
            // The form was closed or the server changed in the meantime.
            other => self.dialog = other,
        }
    }

    fn save_setup(&mut self, mut setup: Box<Setup>, entry: &Entry) {
        let saved = match &setup.edited {
            Some(edited) => self.save_edited(edited, entry),
            None => self.save_entry(entry).map(|()| self.notify(format!("Added {} to {}", entry.id, display_path(&Config::path())))),
        };
        match saved {
            Ok(()) => {}
            Err(error) => {
                setup.form.tell(Icon::Failed, format!("{error:#}"));
                self.dialog = Some(Dialog::Setup(setup));
            }
        }
    }

    /// Adds the model to the config and continues with it.
    fn save_entry(&mut self, entry: &Entry) -> Result<()> {
        // A background task can have started a run while the form was open.
        if self.check_idle().is_err() {
            bail!("The agent is working. Close the form and add the model when it is done. What you entered is kept.");
        }
        let name = entry.save()?;
        self.use_config(Config::load()?);
        self.set_model(&name)
    }

    /// Changes the model in the config. All agents with this model go on with it, also under another name.
    fn save_edited(&mut self, edited: &Edited, entry: &Entry) -> Result<()> {
        if self.check_unused().is_err() {
            bail!("An agent is working. Press enter again when it is done.");
        }
        let old = &edited.described.seen.name;
        let new = edited.described.save(entry)?;
        if *old != new {
            self.rename_model(old, &new);
        }
        let config = Config::load()?;
        self.use_config(config);
        self.notify(format!("Saved {new}"));
        if edited.from_list { self.open_providers(&new) } else { Ok(()) }
    }

    /// Gives a model another name in the choices of the user and the agents, before the config with this name is used.
    fn rename_model(&mut self, old: &str, new: &str) {
        let configured = self.shared.config().model.as_ref().and_then(|name| self.shared.find_model(name));
        let is_default = configured.is_some_and(|model| model.name() == old);
        self.save(|state: &mut State| {
            state.rename_model(old, new);
            // The config still has the old name there.
            if is_default {
                state.model.get_or_insert_with(|| new.into());
            }
        });

        let rename = |agent: &Arc<Agent>| {
            let level = agent.session().last_model().filter(|(model, _)| *model == old).map(|(_, level)| level.to_string());
            if let Some(level) = level {
                agent.push(SessionEntry::Model { model: new.into(), level });
                agent.forget_choice();
            }
        };
        rename(&self.agent);
        self.agent.subagents.list().iter().for_each(|child| rename(&child.agent));
    }
}

/// What can be added, and the models in the config, which can be edited.
fn providers(config: &Config) -> Vec<Item> {
    let kinds = KINDS.iter().map(|(name, detail)| Item::new(*name, *name, *detail));
    kinds.chain(described(config).map(|(name, address)| Item::new(&name, &name, address))).collect()
}

/// Whether an item of the list is a model, and not what can be added.
fn is_model(name: &str) -> bool {
    KINDS.iter().all(|(kind, _)| *kind != name)
}

/// The keys for an item of the list.
pub fn provider_keys(config: &Config, name: &str) -> Vec<(&'static str, &'static str)> {
    let is_there = [ProviderKind::ClaudeCode, ProviderKind::Codex].iter().any(|kind| kind.id() == name && config.has_provider(*kind));
    match is_model(name) {
        true => vec![("enter", "edit"), ("x", "remove")],
        // Its models are shown then.
        false if is_there => vec![("enter", "choose"), ("x", "remove")],
        false => vec![("enter", "add")],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ModelConfig, Provider};

    fn models(ids: &[&str]) -> Found {
        found("http://a/v1", ids)
    }

    fn found(address: &str, ids: &[&str]) -> Found {
        let provider: Provider = toml::from_str("base_url = \"http://a\"").unwrap();
        let model = |id: &&str| Model::new("", &provider, ModelConfig { context_window: Some(1000), ..ModelConfig::named(id) });
        (address.into(), Ok(ids.iter().map(model).collect()))
    }

    fn press(setup: &mut Setup, code: KeyCode) -> bool {
        setup.change(|form| form.key(KeyEvent::new(code, KeyModifiers::NONE)))
    }

    fn note(setup: &Setup) -> String {
        let ([_, note], _) = setup.form.lines(200, 20, &mut Default::default());
        note.iter().map(|line| line.to_string()).collect::<String>()
    }

    /// The answer of the server ends inside an escape sequence, as when a long one is cut.
    fn failed(address: &str) -> Found {
        (address.into(), Err(anyhow::anyhow!("Down.\u{1b}]8;;http://a")))
    }

    /// The form after the server was asked, by enter or because the user has come to the field for the ID.
    fn asked(id: &str, is_submitted: bool) -> Setup {
        let mut setup = Setup::new();
        setup.form.set_text(ADDRESS, "a");
        setup.form.set_text(ID, id);
        press(&mut setup, KeyCode::Tab);
        assert!(press(&mut setup, KeyCode::Tab), "the server is asked");
        setup.form.tell(Icon::Running, "Asking.");
        setup.asked = Some(Question { id: "1".into(), is_submitted });
        setup
    }

    #[test]
    fn the_models_of_the_server_are_offered_for_an_empty_id() {
        let mut setup = asked("", false);
        assert!(!setup.answer(models(&["one", "two"])) && setup.list.is_some());
        assert_eq!(setup.form.text(ADDRESS), "http://a/v1");
        setup.paste("\u{1b}[1mtwo\u{1b}[0m\r");
        assert_eq!(setup.list.as_ref().and_then(List::selected).unwrap().id, "two");
        // It is known now, so coming back does not ask again.
        setup.list = None;
        press(&mut setup, KeyCode::Tab);
        assert!(!press(&mut setup, KeyCode::BackTab) && setup.list.is_some());

        let mut setup = asked("", false);
        assert!(!setup.answer(models(&["only"])) && setup.list.is_none());
        assert_eq!(setup.form.text(ID), "only");
        let Step::Save(entry) = setup.submit() else { panic!("it is complete") };
        assert_eq!((entry.base_url.as_str(), entry.context_window), ("http://a/v1", Some(1000)));

        // What the user types or does in the meantime is not disturbed.
        let mut setup = asked("", false);
        press(&mut setup, KeyCode::Char('x'));
        assert!(!setup.answer(models(&["one", "two"])) && setup.list.is_none());
        let mut setup = asked("", false);
        press(&mut setup, KeyCode::Tab);
        setup.form.tell(Icon::Failed, "A problem.");
        assert!(!setup.answer(models(&["one", "two"])) && setup.list.is_none());
        assert_eq!((setup.form.focus(), note(&setup).as_str()), (NAME, "✗ A problem."));
    }

    #[test]
    fn prices_are_numbers_and_0_when_left_out() {
        let mut setup = asked("one", true);
        setup.answer(models(&["one"]));
        setup.form.set_text(PRICES[0], "$0.28");
        setup.form.set_text(PRICES[1], "cheap");
        assert!(matches!(setup.submit(), Step::Stay));
        assert_eq!((setup.form.focus(), note(&setup).as_str()), (PRICES[1], "✗ This is not a price, such as 0.28"));
        setup.form.set_text(PRICES[1], "");
        let Step::Save(entry) = setup.submit() else { panic!("it is complete") };
        assert_eq!(entry.price, Price { input: 0.28, ..Price::default() });
    }

    #[test]
    fn a_model_that_the_server_does_not_confirm_needs_a_second_enter() {
        let mut setup = asked("three", true);
        assert!(setup.answer(models(&["one", "two"])));
        assert!(matches!(setup.submit(), Step::Stay) && note(&setup).starts_with("■ The server does not list three."));
        assert!(matches!(setup.submit(), Step::Save(_)));
        press(&mut setup, KeyCode::Char('x'));
        assert!(matches!(setup.submit(), Step::Stay), "a change is checked again");

        // Without an answer it is the same, but only while the warning is there.
        let mut setup = asked("one", true);
        assert!(!setup.answer(failed("http://a")) && note(&setup) == "■ Down.  Press enter again to add the model anyway.");
        assert!(matches!(setup.submit(), Step::Save(entry) if entry.base_url == "http://a" && entry.context_window.is_none()));
        press(&mut setup, KeyCode::Tab);
        assert!(press(&mut setup, KeyCode::BackTab) && matches!(setup.submit(), Step::Ask));
        setup.asked = Some(Question { id: "2".into(), is_submitted: true });
        assert!(setup.answer(models(&["one"])));
        assert!(matches!(setup.submit(), Step::Save(entry) if entry.context_window == Some(1000)));

        // Without an ID there is nothing to add.
        let mut setup = asked("", true);
        assert!(!setup.answer(failed("http://a")) && setup.form.focus() == ADDRESS);
        assert!(matches!(setup.submit(), Step::Ask));
    }

    #[test]
    fn enter_counts_only_until_the_user_goes_to_another_field() {
        let mut setup = asked("one", true);
        press(&mut setup, KeyCode::Tab);
        assert!(!setup.answer(models(&["one"])));
        assert!(matches!(setup.submit(), Step::Save(_)), "the answer is not lost");
    }

    #[test]
    fn an_address_that_has_worked_is_the_one_that_is_added() {
        let mut setup = asked("", false);
        setup.answer(found("http://a", &["only"]));
        assert!(matches!(setup.submit(), Step::Save(entry) if entry.base_url == "http://a"));
        setup.form.set_text(ID, "other");
        assert!(matches!(setup.submit(), Step::Stay));
        assert!(matches!(setup.submit(), Step::Save(entry) if entry.base_url == "http://a" && entry.id == "other"));
    }

    #[test]
    fn only_what_was_entered_is_left_when_the_form_opens_again() {
        let setup = Setup::new().reopen(asked("", true));
        assert!(setup.asked.is_none() && !note(&setup).contains("Asking") && setup.form.text(ADDRESS) == "a");

        let mut setup = asked("", false);
        setup.answer(models(&["one", "two"]));
        let mut setup = Setup::new().reopen(setup);
        assert!(setup.list.is_none() && matches!(setup.submit(), Step::Ask));
    }

    const CONFIG: &str = "[providers.local]\nbase_url = \"http://a/v1/\"\napi_key_env = \"KEY\"\n\
                          [[providers.local.models]]\nid = \"one\"\nname = \"One  two\"\ncontext_window = 500\nprice = { input = 0.28 }\n\
                          extra_body = { chat_template_kwargs = { a = \"b  c\", on = \"$thinking\" } }\n\
                          [[providers.local.models]]\nid = \"two\"\nimages = true\neffort = [\"low\", \"high\"]\n";

    fn edited(name: &str) -> (Setup, Entry) {
        let setup = Setup::edit(Described::find(CONFIG, name).unwrap().unwrap(), true);
        let old = setup.old().unwrap().clone();
        (setup, old)
    }

    #[test]
    fn a_form_that_was_not_changed_has_the_entry_of_the_config() {
        for name in ["local/one", "local/two"] {
            let (mut setup, old) = edited(name);
            // Nothing that the server knows has changed, so it is not asked.
            let Step::Save(entry) = setup.submit() else { panic!("{name}: {}", note(&setup)) };
            assert_eq!(*entry, old);

            // Its answer changes nothing either, such as the slash of the address or the context window.
            assert!(!setup.answer(models(&["one", "two"])));
            assert!(matches!(setup.submit(), Step::Save(entry) if *entry == old), "{name}");
        }
        let (setup, _) = edited("local/one");
        assert_eq!((setup.form.text(KEY), setup.form.text(PRICES[0]), setup.form.text(PRICES[1])), ("${KEY}", "0.28", ""));
        assert!(setup.form.lines(200, 20, &mut Default::default()).0[1][0].to_string().ends_with("Also used by 1 other model of local."));
        assert_eq!(edited("local/two").0.form.chosen(EFFORT), ["low", "high"]);
    }

    #[test]
    fn a_closed_form_is_for_its_model_as_long_as_the_config_says_the_same() {
        let (mut closed, _) = edited("local/one");
        closed.form.set_text(NAME, "Typed");
        let other = CONFIG.replace("500", "600");
        let changed = Setup::edit(Described::find(&other, "local/one").unwrap().unwrap(), true);
        for other in [&Setup::new(), &edited("local/two").0, &changed] {
            assert_ne!(other.seen(), closed.seen());
        }
        let (again, _) = edited("local/one");
        assert_eq!(again.seen(), closed.seen());
        assert!(closed.is_changed() && !again.is_changed());
        let mut again = again.reopen(closed);
        assert!(note(&again).starts_with("○ These changes are not saved yet."));
        assert!(matches!(again.submit(), Step::Save(entry) if entry.name == "Typed" && entry.price.input == 0.28));
    }

    #[test]
    fn only_a_form_with_changes_is_kept() {
        for (field, text, is_changed) in [
            (ADDRESS, "http://a/v1", false),
            (WINDOW, "5_00", false),
            (PRICES[1], "0", false),
            (WINDOW, "many", true),
            (KEY, "${KEY", true),
            (ID, "", true),
        ] {
            let (mut setup, _) = edited("local/one");
            setup.form.set_text(field, text);
            assert_eq!(setup.is_changed(), is_changed, "{text:?}");
        }
    }

    #[test]
    fn a_change_that_the_server_knows_about_is_checked_there() {
        let (mut setup, _) = edited("local/one");
        setup.form.set_text(ID, "two");
        assert!(matches!(setup.submit(), Step::Stay) && note(&setup).starts_with("✗ local/two is already in "));
        setup.form.set_text(ID, "three");
        assert!(matches!(setup.submit(), Step::Ask));
        setup.asked = Some(Question { id: "1".into(), is_submitted: true });
        assert!(setup.answer(models(&["one", "three"])));
        assert!(matches!(setup.submit(), Step::Save(entry) if entry.id == "three" && entry.context_window == Some(500)));

        // An empty window is what the server says.
        setup.form.set_text(WINDOW, "");
        assert!(matches!(setup.submit(), Step::Save(entry) if entry.context_window == Some(1000)));
        setup.form.set_text(ID, "four");
        assert!(matches!(setup.submit(), Step::Stay) && note(&setup).ends_with("Press enter again to save it anyway."));
    }

    #[test]
    fn a_server_without_models_is_asked_again() {
        let mut setup = asked("", false);
        assert!(!setup.answer(models(&[])) && note(&setup).starts_with("✗ The server lists no models."));
        assert!(matches!(setup.submit(), Step::Ask));
    }

    #[test]
    fn wrong_values_are_named_before_the_server_is_asked() {
        let mut setup = Setup::new();
        for (field, text, focus) in [
            (ADDRESS, "", ADDRESS),
            (KWARGS, "[1]", KWARGS),
            (KWARGS, r#"{"enable_thinking": "$thinking"}"#, EFFORT),
            (WINDOW, "many", WINDOW),
        ] {
            setup.form.set_text(ADDRESS, "a");
            setup.form.set_text(KWARGS, "");
            setup.form.set_text(field, text);
            assert!(matches!(setup.submit(), Step::Stay) && setup.form.focus() == focus && note(&setup).starts_with('✗'), "{text}");
        }
        setup.form.set_text(WINDOW, "128,000");
        assert_eq!(setup.entry().ok().unwrap().context_window, Some(128_000));
    }
}
