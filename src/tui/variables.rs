use std::collections::BTreeMap;
use std::ffi::OsStr;

use anyhow::{Error, Result};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;

use crate::config::{Config, check_variable};
use crate::text::{display_path, single_line};
use crate::tui::app::App;
use crate::tui::cell::Icon;
use crate::tui::commands::{Dialog, DialogHits, Kind, text_lines};
use crate::tui::composer::is_system_key;
use crate::tui::dialog::{Item, List};
use crate::tui::form::{Field, Form};
use crate::variables;

// The fields of the form.
const NAME: usize = 0;
const VALUE: usize = 1;

/// Why a value has no effect that sai would have after a restart.
const RESTART: &str = "restart required";

/// Characters at the end of a value that the list shows, and how long the value has to be for that.
const SHOWN_CHARS: usize = 4;
const MIN_CHARS: usize = 16;

/// The form for one variable in `[env]` of the config. It was opened from the list and goes back to it.
pub struct Variable {
    pub(super) form: Form,
    /// The name and the value that the user has seen, or None for a new one.
    old: Option<(String, String)>,
    /// The item of the list with the cursor.
    selected: String,
}

impl Variable {
    fn new(old: Option<(&str, &str)>, selected: &str) -> Self {
        let value = Field::text("Value", "empty", "It is saved in config.toml");
        let mut form = Form::new(vec![Field::text("Name", "such as EXA_API_KEY", ""), value]);
        if let Some((name, value)) = old {
            form.set_text(NAME, name);
            form.go_to(VALUE);
            form.insert(value);
        }
        Self { form, old: old.map(|(name, value)| (name.into(), value.into())), selected: selected.into() }
    }

    pub fn paste(&mut self, text: &str) {
        // A line that was copied as a whole ends with its line break.
        let text = text.trim_end_matches(['\r', '\n']);
        if text.contains(char::is_control) {
            let file = display_path(&Config::path());
            self.form.tell(Icon::Failed, format!("Line breaks do not fit here. Add this value in {file}"));
        } else {
            self.form.insert(text);
        }
    }

    /// Saves what was entered, or says what is wrong in which field.
    fn save(&self) -> Result<(), (usize, String)> {
        let (name, value) = (self.form.text(NAME), self.form.exact_text(VALUE));
        let old = self.old.as_ref().map(|(name, value)| (name.as_str(), value.as_str()));
        let failed = |error: Error| (self.form.focus(), format!("{error:#}"));
        let is_new = old.is_none_or(|(old, _)| old != name);
        let problem = match name {
            "" => Some("Enter a name.".into()),
            _ if name.contains('=') => Some("A name cannot have =".into()),
            _ if is_new && Config::load().map_err(failed)?.env.contains_key(name) => Some(format!("{name} already exists.")),
            _ => check_variable(name, value).err().map(|error| error.to_string()),
        };
        match problem {
            Some(problem) => Err((NAME, problem)),
            None => variables::change(old, Some((name, value))).map_err(failed),
        }
    }

    pub fn height(&self, width: u16) -> u16 {
        self.form.height(width)
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, hits: &mut DialogHits) {
        let title = if self.old.is_some() { "Change a variable" } else { "Add a variable" };
        let keys = hits.hints(area, [("tab", "next"), ("enter", "save"), ("esc", "back")]);
        self.form.draw(frame, area, title, keys, &mut hits.fields);
    }
}

/// The end of a value, or nothing of one that is short.
fn hidden(value: &str) -> String {
    let count = value.chars().count();
    let shown = if count < MIN_CHARS { count } else { count - SHOWN_CHARS };
    "••••".chars().chain(value.chars().skip(shown)).collect()
}

impl App {
    /// `/env`, with the cursor on a variable, if it is there.
    pub fn open_variables(&mut self, selected: &str) -> Result<()> {
        let list = List::new(self.variables()?, "There are no variables.").select(selected);
        self.open_list(Kind::Variables, "Environment variables", list);
        Ok(())
    }

    fn variables(&self) -> Result<Vec<Item>> {
        let item = |(name, value): (&String, &String)| Item::new(name, name, hidden(value)).problem(self.variable_problem(name, value));
        Ok(Config::load()?.env.iter().map(item).collect())
    }

    /// Why a value has no effect now, if that is so.
    fn variable_problem(&self, name: &str, value: &str) -> &'static str {
        let current = std::env::var_os(name);
        if current.as_deref() == Some(OsStr::new(value)) {
            ""
        } else if current.is_none() || self.set_env.contains(name) {
            RESTART
        } else {
            "overridden by the shell"
        }
    }

    /// Whether sai would have other variables after a restart with this `[env]`.
    pub fn needs_restart(&self, env: &BTreeMap<String, String>) -> bool {
        self.set_env.iter().any(|name| !env.contains_key(name))
            || env.iter().any(|(name, value)| self.variable_problem(name, value) == RESTART)
    }

    pub fn add_variable(&mut self, selected: &str) {
        self.dialog = Some(Dialog::Variable(Box::new(Variable::new(None, selected))));
    }

    /// Opens the form of a variable, or only its text when the form would change it.
    pub fn edit_variable(&mut self, name: &str) -> Result<()> {
        match Config::load()?.env.get(name) {
            Some(value) if single_line(name) == name && !value.contains(char::is_control) => {
                self.dialog = Some(Dialog::Variable(Box::new(Variable::new(Some((name, value)), name))));
            }
            Some(value) => self.open_text(name, text_lines(&format!("{}\n\n{value}", variables::by_hand())), None),
            None => self.open_variables("")?,
        }
        Ok(())
    }

    pub fn variable_key(&mut self, mut variable: Box<Variable>, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => return self.open_variables(&variable.selected).unwrap_or_else(|error| self.report(&error)),
            KeyCode::Enter if !is_system_key(key) => return self.save_variable(variable),
            KeyCode::Char('v') if key.modifiers == KeyModifiers::CONTROL => self.paste_clipboard(),
            _ => drop(variable.form.key(key)),
        }
        self.dialog = Some(Dialog::Variable(variable));
    }

    fn save_variable(&mut self, mut variable: Box<Variable>) {
        if let Err((field, problem)) = variable.save() {
            variable.form.go_to(field);
            variable.form.tell(Icon::Failed, problem);
            return self.dialog = Some(Dialog::Variable(variable));
        }
        let name = variable.form.text(NAME);
        self.notify(format!("Saved {name}"));
        self.open_variables(name).unwrap_or_else(|error| self.report(&error));
    }

    /// Deletes a variable, with the list on screen.
    pub fn delete_variable(&mut self, name: &str) -> Result<()> {
        if let Some(value) = Config::load()?.env.get(name) {
            variables::change(Some((name, value)), None)?;
        }
        let items = self.variables()?;
        if let Some(Dialog::List { list, .. }) = &mut self.dialog {
            list.set_items_after_deletion(items);
        }
        let deleted = format!("Deleted {}", single_line(name));
        if self.set_env.contains(name) {
            self.tell(Icon::Stopped, format!("{deleted}. Restart required."));
        } else {
            self.notify(deleted);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_shows_only_a_small_part_of_a_value() {
        for (value, shown) in [
            ("", "••••"),
            ("hunter2", "••••"),
            ("fifteen letters", "••••"),
            ("0123456789abcdef", "••••cdef"),
            ("한글한글한글한글한글한글한글한글", "••••한글한글"),
        ] {
            assert_eq!(hidden(value), shown);
        }
    }

    #[test]
    fn spaces_stay_and_control_characters_are_refused() {
        let mut variable = Variable::new(Some(("A", " a  b")), "A");
        for text in ["one\r\ntwo", "one\ttwo", "\u{1b}[1mone"] {
            variable.paste(text);
            assert_eq!((variable.form.exact_text(VALUE), variable.form.told().is_some()), (" a  b", true), "{text:?}");
        }
        variable.paste("  c \\\"한\"\r\n");
        variable.form.key(KeyCode::Char(' ').into());
        variable.form.key(KeyCode::Char(' ').into());
        assert_eq!((variable.form.exact_text(VALUE), variable.form.told().is_some()), (" a  b  c \\\"한\"  ", false));
    }

    #[test]
    fn a_wrong_name_is_refused_without_quoting_it() {
        for (name, problem) in [("", "Enter a name."), (" ", "Enter a name."), ("EXA_API_KEY=sk-secret", "A name cannot have =")] {
            let mut variable = Variable::new(None, "");
            variable.paste(name);
            assert_eq!(variable.save(), Err((NAME, problem.into())));
        }
    }
}
