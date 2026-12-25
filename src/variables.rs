use std::fs::File;
use std::os::unix::fs::OpenOptionsExt;

use anyhow::{Context, Result, bail};
use toml::de::DeTable;

use crate::config::{Config, lock_sai_dir};
use crate::files::{follow_links, replace_file_with_mode};
use crate::setup::{gap, key, quote};
use crate::text::display_path;

/// A name and a value.
type Variable<'a> = (&'a str, &'a str);

/// Replaces the variable `old` in `[env]` of the config by `new` and leaves the rest of the file as it is.
/// Without `old` it is added, and without `new` it is deleted. Fails when the file no longer has what the user has seen.
pub fn change(old: Option<Variable>, new: Option<Variable>) -> Result<()> {
    let _lock = lock_sai_dir()?;
    let text = changed(&Config::read()?, old, new)?;

    let path = Config::path();
    let file = follow_links(&path).unwrap_or_else(|| path.clone());
    // This fails when the user cannot write the file, which could be replaced all the same.
    let opened = File::options().append(true).create(true).mode(0o600).open(&file);
    let written = opened.and_then(|_| replace_file_with_mode(&file, text, Some(0o600)));
    written.with_context(|| format!("Cannot write {}", display_path(&path)))
}

/// What the user has to do when sai cannot change a variable.
pub fn by_hand() -> String {
    format!("Change this variable in {}.", display_path(&Config::path()))
}

/// The text of the config after the change.
fn changed(text: &str, old: Option<Variable>, new: Option<Variable>) -> Result<String> {
    let mut wanted = Config::parse(text)?.env;
    if let Some((name, value)) = old
        && wanted.remove(name).as_deref() != Some(value)
    {
        bail!("{name} has changed in the config.");
    }
    if let Some((name, value)) = new
        && wanted.insert(name.into(), value.into()).is_some()
    {
        bail!("{name} has changed in the config.");
    }

    // This makes the change safe, so `edit` does not have to know every form of TOML.
    let is_right = |changed: &String| {
        Config::parse(changed).is_ok_and(|config| config.env == wanted)
            && without_env(changed).is_some_and(|rest| Some(rest) == without_env(text))
    };
    edit(text, old, new).filter(is_right).with_context(by_hand)
}

fn without_env(text: &str) -> Option<toml::Table> {
    let mut table: toml::Table = toml::from_str(text).ok()?;
    table.remove("env");
    Some(table)
}

/// Changes only the text of this variable, which `changed` checks. None when there is no simple place for it.
fn edit(text: &str, old: Option<Variable>, new: Option<Variable>) -> Option<String> {
    let config = DeTable::parse(text).ok()?;
    let line_end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let line = new.map(|(name, value)| format!("{} = {}", key(name), quote(value)));
    let Some(table) = config.get_ref().get("env") else {
        let gap = gap(text).replace('\n', line_end);
        return Some(format!("{text}{gap}[env]{line_end}{}{line_end}", line?));
    };

    // The place of a table is its header, the braces with all in them, or the key in front of the first dot.
    let place = table.span();
    let is_inline = text[place.clone()].starts_with('{');
    let entries = table.get_ref().as_table()?;
    let entry = old.and_then(|(old, _)| entries.get_key_value(old));
    let line_start = |at: usize| text[..at].rfind('\n').map_or(0, |end| end + 1);
    let mut changed = text.to_string();
    match (entry, new) {
        (Some((name, value)), Some((new_name, new_value))) => {
            // The value comes first, because it is behind the name.
            if value.get_ref().as_str() != Some(new_value) {
                changed.replace_range(value.span(), &quote(new_value));
            }
            if name.get_ref() != new_name {
                changed.replace_range(name.span(), &key(new_name));
            }
        }
        // Commas and comments would have to change too.
        _ if is_inline => return None,
        (Some((name, value)), None) => {
            let length = text[value.span().end..].split_inclusive('\n').next().map_or(0, str::len);
            changed.replace_range(line_start(name.span().start)..value.span().end + length, "");
        }
        (None, _) => {
            let last = entries.iter().map(|(name, value)| (name.span().start, value.span().end)).max();
            // What is in front of the last name can be spaces or `env.`, which the new line needs too.
            let start = last.map_or("", |(name, _)| &text[line_start(name)..name]);
            let end = last.map_or(place.end, |(_, value)| value);
            let length = text[end..].lines().next().map_or(0, str::len);
            changed.insert_str(end + length, &format!("{line_end}{start}{}", line?));
        }
    }
    Some(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: Option<Variable> = Some(("A", "a"));

    fn check(before: &str, old: Option<Variable>, new: Option<Variable>, after: &str) {
        assert_eq!(changed(before, old, new).unwrap(), after, "{before:?} {old:?} {new:?}");
    }

    #[test]
    fn a_variable_is_added_in_every_form_of_the_table() {
        for (before, after) in [
            ("", "[env]\nN = \"v\"\n"),
            ("effort = \"low\"", "effort = \"low\"\n\n[env]\nN = \"v\"\n"),
            ("effort = \"low\"\r\n", "effort = \"low\"\r\n\r\n[env]\r\nN = \"v\"\r\n"),
            ("[env]", "[env]\nN = \"v\""),
            ("[ \"env\" ] # mine\n# A = \"\"\n\n[compaction]\n", "[ \"env\" ] # mine\nN = \"v\"\n# A = \"\"\n\n[compaction]\n"),
            (
                "[env]\nB = \"b\"\n  A = \"a\" # why\n# end\n\n[compaction]\nauto = false\n",
                "[env]\nB = \"b\"\n  A = \"a\" # why\n  N = \"v\"\n# end\n\n[compaction]\nauto = false\n",
            ),
            ("[env]\r\nA = \"a\"\r\n[compaction]\r\n", "[env]\r\nA = \"a\"\r\nN = \"v\"\r\n[compaction]\r\n"),
            ("[env]\nA = '''\na\nb''' # c\n", "[env]\nA = '''\na\nb''' # c\nN = \"v\"\n"),
            ("env.A = \"a\"\neffort = \"low\"\n", "env.A = \"a\"\nenv.N = \"v\"\neffort = \"low\"\n"),
        ] {
            check(before, None, Some(("N", "v")), after);
        }
    }

    #[test]
    fn only_the_value_or_the_name_changes() {
        for (before, value, name) in [
            ("[env]\nA = \"a\" # c", "[env]\nA = \"v\" # c", "[env]\nN = \"a\" # c"),
            (
                "[env]\r\n  \"A\"  =  'a'\r\nB = \"a\"\r\n",
                "[env]\r\n  \"A\"  =  \"v\"\r\nB = \"a\"\r\n",
                "[env]\r\n  N  =  'a'\r\nB = \"a\"\r\n",
            ),
            (
                "[env]\nA = \"\"\"\na\"\"\" # c\n[compaction]",
                "[env]\nA = \"v\" # c\n[compaction]",
                "[env]\nN = \"\"\"\na\"\"\" # c\n[compaction]",
            ),
            ("[env]\nA = '''a'''\n", "[env]\nA = \"v\"\n", "[env]\nN = '''a'''\n"),
            ("env.A = \"a\"\nenv.B = \"b\"\n", "env.A = \"v\"\nenv.B = \"b\"\n", "env.N = \"a\"\nenv.B = \"b\"\n"),
            ("env = { B = \"b\", A = \"a\" }", "env = { B = \"b\", A = \"v\" }", "env = { B = \"b\", N = \"a\" }"),
        ] {
            check(before, OLD, Some(("A", "v")), value);
            check(before, OLD, Some(("N", "a")), name);
            check(before, OLD, OLD, before);
        }
        check("[env]\nA = \"a\"\n", OLD, Some(("a b.c", "v")), "[env]\n\"a b.c\" = \"v\"\n");
    }

    #[test]
    fn a_change_by_another_program_is_not_undone() {
        for (text, old, new) in [
            ("[env]\nA = \"other\"\n", OLD, Some(("A", "v"))),
            ("[env]\nA = \"other\"\n", OLD, Some(("N", "a"))),
            ("[env]\nA = \"other\"\n", OLD, None),
            ("[env]\n", OLD, OLD),
            ("", OLD, Some(("N", "a"))),
            ("[env]\nA = \"other\"\n", None, Some(("A", "v"))),
            ("[env]\nA = \"other\"\nB = \"b\"\n", Some(("B", "b")), Some(("A", "b"))),
        ] {
            assert_eq!(changed(text, old, new).unwrap_err().to_string(), "A has changed in the config.", "{text:?} {old:?} {new:?}");
        }
    }

    #[test]
    fn a_deletion_leaves_everything_else() {
        for (before, after) in [
            ("# x\n[env]\n# about A\nA = \"a\" # c\nB = \"b\"\n", "# x\n[env]\n# about A\nB = \"b\"\n"),
            ("[env]\r\nB = \"b\"\r\nA = \"a\"", "[env]\r\nB = \"b\"\r\n"),
            ("env.A = \"a\"\neffort = \"low\"\n", "effort = \"low\"\n"),
        ] {
            check(before, OLD, None, after);
        }
        let lines = Some(("A", "a\n[b]\n"));
        check("[env]\nA = '''\na\n[b]\n''' # c\n\n[compaction]\n", lines, None, "[env]\n\n[compaction]\n");
    }

    #[test]
    fn every_value_is_read_again_as_it_was_written() {
        for value in ["", "it's \"x\"", "C:\\new\\table", "한 # é", "${A}", "'''", "\"\"\"'''\\", "a\nb\r\n\tc", "{ a = 1 }"] {
            for (before, old) in [("", None), ("[env]\nA = \"a\"\n", OLD), ("env = { A = \"a\" }", OLD), ("env.A = \"a\"", None)] {
                let text = changed(before, old, Some(("N", value))).unwrap();
                assert_eq!(Config::parse(&text).unwrap().env["N"], value, "{text}");
            }
        }
    }

    #[test]
    fn what_sai_cannot_change_is_refused_without_a_value_in_the_error() {
        let new = Some(("N", "secret"));
        // Rare forms have no simple place for the change, or the file cannot be compared.
        for (text, old, new) in [
            ("env = {}", None, new),
            ("env = { B = \"secret\" }", None, new),
            ("env = { A = \"a\", # one, two\n  B = \"b\" }", OLD, None),
            ("\u{feff}env.B = \"secret\"", None, new),
            ("[providers.a]\nbase_url = \"http://a\"\nmodels = [{ id = \"m\", extra_body = { x = nan } }]", None, new),
        ] {
            assert_eq!(changed(text, old, new).unwrap_err().to_string(), by_hand(), "{text}");
        }
        assert!(changed("[env]\nA = \"secret\n", None, new).unwrap_err().to_string().ends_with("config.toml, line 2"));
    }
}
