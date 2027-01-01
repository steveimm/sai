use std::fs::File;
use std::ops::Range;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

use anyhow::{Context, Result};
use toml::de::{DeTable, DeValue};
use toml::{Spanned, Table, Value};

use crate::config::Config;
use crate::files::{follow_links, replace_file_with_mode};
use crate::text::display_path;

/// A step on the way to a table: its name in the table around it, or its place in a list.
#[derive(Debug, Clone, Copy)]
pub enum Step<'a> {
    Name(&'a str),
    At(usize),
}

/// Changes the text of a config and leaves the rest as the user wrote it.
/// None when a change has no simple place, or when the result would not say exactly what was wanted.
pub fn edit(text: &str, change: impl FnOnce(&mut Draft) -> Option<()>) -> Option<String> {
    let mut draft = Draft { text: text.into(), wanted: toml::from_str(text).ok()? };
    change(&mut draft)?;

    // This makes every change safe, so `Draft` does not have to know every form of TOML.
    let said: Table = toml::from_str(&draft.text).ok()?;
    let is_right = without_empty(said) == without_empty(draft.wanted) && Config::parse(&draft.text).is_ok();
    is_right.then_some(draft.text)
}

/// The header of an empty table can stay or not, such as `[providers]`.
fn without_empty(mut table: Table) -> Table {
    table.retain(|_, value| !value.as_table().is_some_and(Table::is_empty));
    table
}

/// The text of a config and what it has to say after all changes. A change that returns None has changed nothing.
pub struct Draft {
    text: String,
    wanted: Table,
}

impl Draft {
    pub fn get(&self, path: &[Step]) -> Option<&Value> {
        let (first, rest) = path.split_first()?;
        let Step::Name(name) = first else { return None };
        rest.iter().try_fold(self.wanted.get(*name)?, |value, step| match step {
            Step::Name(name) => value.get(name),
            Step::At(index) => value.get(index),
        })
    }

    fn get_mut(&mut self, path: &[Step]) -> Option<&mut Value> {
        let (first, rest) = path.split_first()?;
        let Step::Name(name) = first else { return None };
        rest.iter().try_fold(self.wanted.get_mut(*name)?, |value, step| match step {
            Step::Name(name) => value.get_mut(name),
            Step::At(index) => value.get_mut(index),
        })
    }

    /// Changes the value of a key in the table at `path`, adds the key, or deletes it without a value, which is in TOML.
    pub fn set(&mut self, path: &[Step], name: &str, value: Option<&str>) -> Option<()> {
        let new = match value {
            Some(value) => toml::from_str::<Table>(&format!("value = {value}")).ok()?.remove("value"),
            None => None,
        };
        // The same value can be written in another way, which stays.
        if self.get(path)?.get(name) == new.as_ref() {
            return Some(());
        }
        self.text = with_value(&self.text, path, name, value)?;
        let table = self.get_mut(path)?.as_table_mut()?;
        match new {
            Some(new) => table.insert(name.into(), new),
            None => table.remove(name),
        };
        Some(())
    }

    pub fn rename(&mut self, path: &[Step], old: &str, new: &str) -> Option<()> {
        if old == new {
            return Some(());
        }
        let place = {
            let root = DeTable::parse(&self.text).ok()?;
            find(root.get_ref(), path)?.get_ref().as_table()?.get_key_value(old)?.0.span()
        };
        self.text.replace_range(place, &key(new));
        let table = self.get_mut(path)?.as_table_mut()?;
        let value = table.remove(old)?;
        table.insert(new.into(), value);
        Some(())
    }

    /// Removes a table that has a header, with all tables below it.
    pub fn remove(&mut self, path: &[Step]) -> Option<()> {
        self.text = without_table(&self.text, path)?;
        let (last, above) = path.split_last()?;
        match (last, self.get_mut(above)?) {
            (Step::Name(name), Value::Table(table)) => drop(table.remove(*name)?),
            (Step::At(index), Value::Array(list)) => drop(list.remove(*index)),
            _ => return None,
        }
        Some(())
    }
}

fn find<'t, 'a>(root: &'t DeTable<'a>, path: &[Step]) -> Option<&'t Spanned<DeValue<'a>>> {
    let (first, rest) = path.split_first()?;
    let Step::Name(name) = first else { return None };
    rest.iter().try_fold(root.get(*name)?, |value, step| match step {
        Step::Name(name) => value.get_ref().as_table()?.get(*name),
        Step::At(index) => value.get_ref().as_array()?.get(*index),
    })
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |end| end + 1)
}

/// How the lines of the text end.
pub fn line_end(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// Whether the place of a value does not have all of it.
/// The place of a table is its header, the braces with all in them, or the key in front of the first dot.
fn is_split(text: &str, value: &Spanned<DeValue>) -> bool {
    value.get_ref().is_table() && !text[value.span()].starts_with('{')
}

/// Where a value ends, also with a key with dots, whose own place is only its first part.
fn end_of(text: &str, value: &Spanned<DeValue>) -> usize {
    match value.get_ref() {
        DeValue::Table(table) if is_split(text, value) => table.iter().map(|(_, value)| end_of(text, value)).max(),
        _ => None,
    }
    .unwrap_or(value.span().end)
}

/// Whether a range with this value in it has a comment, and not only a `#` in the texts and keys of the value.
fn has_comment(text: &str, range: Range<usize>, value: &Spanned<DeValue>) -> bool {
    fn count_quoted(text: &str, value: &Spanned<DeValue>) -> usize {
        let count = |range: Range<usize>| text[range].matches('#').count();
        match value.get_ref() {
            DeValue::Table(table) => table.iter().map(|(name, value)| count(name.span()) + count_quoted(text, value)).sum(),
            DeValue::Array(list) => list.iter().map(|value| count_quoted(text, value)).sum(),
            _ => count(value.span()),
        }
    }
    text[range].matches('#').count() > count_quoted(text, value)
}

fn with_value(text: &str, path: &[Step], name: &str, value: Option<&str>) -> Option<String> {
    let root = DeTable::parse(text).ok()?;
    let table = find(root.get_ref(), path)?;
    let entries = table.get_ref().as_table()?;
    let ends = || entries.iter().map(|(name, value)| (name.span().start, end_of(text, value)));

    let mut changed = text.to_string();
    match (entries.get_key_value(name), value) {
        (Some((_, old)), _) if is_split(text, old) => return None,
        (Some((_, old)), _) if has_comment(text, old.span(), old) => return None,
        (Some((_, old)), Some(value)) => changed.replace_range(old.span(), value),
        (Some((name, old)), None) if !is_split(text, table) => {
            let (start, end) = (name.span().start, old.span().end);
            let inside = table.span().start + 1..table.span().end - 1;
            let before = ends().map(|(_, end)| end).filter(|end| *end < start).max();
            let after = ends().map(|(start, _)| start).filter(|start| *start > end).min();
            // A comment behind the last key would get to the one before it, unless both are in one line.
            let line_end = text[end..inside.end].find('\n').map_or(inside.end, |length| end + length);
            let (range, seen) = match (before, after) {
                (_, Some(after)) => (start..after, start..after),
                (Some(before), None) if text[before..start].contains('\n') => (before..end, before..line_end),
                (Some(before), None) => (before..end, before..end),
                (None, None) => (inside.clone(), inside),
            };
            if has_comment(text, seen, old) {
                return None;
            }
            changed.replace_range(range, "");
        }
        (None, Some(value)) if !is_split(text, table) => {
            let entry = format!("{} = {value}", key(name));
            match ends().map(|(_, end)| end).max() {
                Some(end) => changed.insert_str(end, &format!(", {entry}")),
                None if text[table.span()].contains('#') => changed.insert_str(table.span().start + 1, &format!(" {entry}")),
                None => changed.replace_range(table.span(), &format!("{{ {entry} }}")),
            }
        }
        (Some((name, old)), None) => {
            let length = text[old.span().end..].split_inclusive('\n').next().map_or(0, str::len);
            changed.replace_range(line_start(text, name.span().start)..old.span().end + length, "");
        }
        (None, _) => {
            // A table below this one has a header of its own.
            let is_line = |at: usize| !text[line_start(text, at)..].trim_start().starts_with('[');
            let last = ends().filter(|(name, _)| is_line(*name)).max();
            // What is in front of the last name can be spaces or `env.`, which the new line needs too.
            let start = last.map_or("", |(name, _)| &text[line_start(text, name)..name]);
            let end = last.map_or(table.span().end, |(_, value)| value);
            let length = text[end..].lines().next().map_or(0, str::len);
            changed.insert_str(end + length, &format!("{}{start}{} = {}", line_end(text), key(name), value?));
        }
    }
    Some(changed)
}

fn without_table(text: &str, path: &[Step]) -> Option<String> {
    let root = DeTable::parse(text).ok()?;
    let mut own = Vec::new();
    find_headers(text, find(root.get_ref(), path)?, &mut own);
    let mut all = Vec::new();
    root.get_ref().iter().for_each(|(_, value)| find_headers(text, value, &mut all));
    all.sort_unstable();

    // Other tables can be between those that belong together.
    let runs: Vec<&[usize]> = all.chunk_by(|a, b| own.contains(a) == own.contains(b)).collect();
    let mut changed = text.to_string();
    for (index, run) in runs.iter().enumerate().rev().filter(|(_, run)| own.contains(&run[0])) {
        let next = runs.get(index + 1).map_or(text.len(), |run| run[0]);
        changed.replace_range(lines_of(text, run[0]..next), "");
    }
    (!own.is_empty()).then_some(changed)
}

/// Where the lines with a header begin, for a value and all below it.
fn find_headers(text: &str, value: &Spanned<DeValue>, found: &mut Vec<usize>) {
    match value.get_ref() {
        DeValue::Table(table) => {
            if text[value.span()].starts_with('[') {
                found.push(line_start(text, value.span().start));
            }
            table.iter().for_each(|(_, value)| find_headers(text, value, found));
        }
        DeValue::Array(list) => list.iter().for_each(|value| find_headers(text, value, found)),
        _ => {}
    }
}

/// The lines of a table, whose header is at the start of the range and the next header at its end, with the gap to what follows.
/// Comments right below the last value belong to it, unless they are right above the next header.
fn lines_of(text: &str, range: Range<usize>) -> Range<usize> {
    let lines: Vec<&str> = text[range.clone()].split_inclusive('\n').collect();
    let is_blank = |line: &&&str| line.trim().is_empty();
    let has_value = |line: &&str| !line.trim().is_empty() && !line.trim().starts_with('#');
    let mut count = lines.iter().rposition(has_value).map_or(0, |last| last + 1);
    let comments = lines[count..].iter().take_while(|line| !is_blank(line)).count();
    if count + comments < lines.len() || range.end == text.len() {
        count += comments;
    }
    count += lines[count..].iter().take_while(is_blank).count();
    let end = range.start + lines[..count].iter().map(|line| line.len()).sum::<usize>();

    // At the end of the file, the gap is above it.
    let above = text[..range.start].split_inclusive('\n').rev().take_while(|line| end == text.len() && line.trim().is_empty());
    range.start - above.map(str::len).sum::<usize>()..end
}

/// Replaces the config. With a secret, only the user can read it from then on.
pub fn write(text: &str, has_secret: bool) -> Result<()> {
    let path = Config::path();
    let file = follow_links(&path).unwrap_or_else(|| path.clone());
    let write = || {
        // This fails when the user cannot write the file, which could be replaced all the same.
        let old = File::options().append(true).create(true).mode(0o600).open(&file)?;
        let mode = if has_secret { 0o600 } else { old.metadata()?.mode() & 0o7777 };
        replace_file_with_mode(&file, text, Some(mode))
    };
    write().with_context(|| format!("Cannot write {}", display_path(&path)))
}

pub fn quote(text: &str) -> String {
    Value::from(text).to_string()
}

pub fn key(name: &str) -> String {
    let is_bare = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if !name.is_empty() && name.chars().all(is_bare) { name.into() } else { quote(name) }
}

/// What stands between the text of the config and new lines at its end.
pub fn gap(text: &str) -> &'static str {
    match text {
        _ if text.trim().is_empty() => "",
        _ if text.ends_with('\n') => "\n",
        _ => "\n\n",
    }
}
