use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;

use serde_json::json;

use crate::sandbox::{Sandbox, calls, last, text};
use crate::terminal::Terminal;

/// The text of all files below a folder.
fn all_text(folder: &Path) -> String {
    let paths = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    paths.map(|path| if path.is_dir() { all_text(&path) } else { fs::read_to_string(path).unwrap_or_default() }).collect()
}

/// Waits for a notice that says only this.
fn wait_for_notice(terminal: &mut Terminal, text: &str) {
    terminal.wait_for(text);
    assert!(terminal.rows().iter().any(|row| row.trim() == text), "{:#?}", terminal.rows());
}

#[test]
fn variables_are_changed_while_the_agent_works_and_their_values_stay_in_the_config() {
    let sandbox = Sandbox::new("env", |_, request| match last(request) {
        "Go" => calls(&[("bash", json!({ "command": "until [ -e go ]; do sleep 0.05; done; echo \"B is $SAI_TEST_B\"" }))]),
        _ => text("Finished."),
    });
    let provider = fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    let config = |variables: &str| format!("# mine\n[env]\n{variables}\n{provider}");
    // The config is a link into a folder with the settings of the user.
    let (file, link) = (sandbox.path("dotfiles.toml"), sandbox.path("home/config.toml"));
    fs::write(&file, config("SAI_TEST_A = 'first-secret-1234' # a\nSAI_TEST_B = \"other-secret-5678\"\n")).unwrap();
    fs::set_permissions(&file, Permissions::from_mode(0o640)).unwrap();
    fs::remove_file(&link).unwrap();
    symlink("../dotfiles.toml", &link).unwrap();
    let mut command = sandbox.command(&[]);
    command.env("SAI_TEST_B", "shell");
    let mut terminal = Terminal::start(command, "");
    terminal.write("Go\r");
    terminal.wait_for("Elapsed");

    terminal.write("/env\r");
    terminal.wait_for("› SAI_TEST_A · ••••1234  ");
    terminal.wait_for("  SAI_TEST_B · ••••5678 · ■ overridden by the shell");
    terminal.write("\r");
    terminal.wait_for("› Value  first-secret-1234");
    terminal.write("5\r");
    terminal.wait_for("› SAI_TEST_A · ••••2345 · ■ restart required");
    wait_for_notice(&mut terminal, "Saved SAI_TEST_A.");

    // What was typed is still there after an error.
    terminal.write("aSAI_TEST_B\t\\new  \"한\" it's\r");
    terminal.wait_for("SAI_TEST_B already exists.");
    assert!(terminal.has("› Name"));
    terminal.write("\x15HOME\r");
    terminal.wait_for("HOME cannot be in [env], because it says where this file is.");
    terminal.write("\x15SAI_TEST_C\r");
    terminal.wait_for("› SAI_TEST_C · •••• · ■ restart required");
    let added = "SAI_TEST_C = '''\\new  \"한\" it's'''\n";
    let changed = "SAI_TEST_A = \"first-secret-12345\" # a\nSAI_TEST_B = \"other-secret-5678\"\n";
    let saved = fs::read_to_string(&file).unwrap();
    assert_eq!(saved, config(&format!("{changed}{added}")));

    terminal.write("\x1b[Ax");
    terminal.wait_for("Delete this variable");
    terminal.write("\x1b");
    terminal.wait_for("a add");
    terminal.write("\x1b[Ax");
    terminal.wait_for("Delete this variable");
    terminal.write("\r");
    wait_for_notice(&mut terminal, "■ Deleted SAI_TEST_A. Restart required.");
    terminal.wait_for("› SAI_TEST_B");
    assert_eq!(fs::read_to_string(&file).unwrap(), config(&format!("SAI_TEST_B = \"other-secret-5678\"\n{added}")));
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);

    terminal.write("\r");
    terminal.wait_for("› Value  other-secret-5678");
    terminal.write("\x1b");
    terminal.wait_for("a add");
    terminal.write("\x1b");
    terminal.wait_until_gone("a add");
    sandbox.write("work/go", "");
    terminal.wait_for("Finished.");
    terminal.wait_until_gone("Working");
    assert!(!terminal.has("-secret-") && !terminal.has("\\new"), "{:#?}", terminal.rows());
    terminal.close();
    assert!(sandbox.requests().last().unwrap().to_string().contains("B is shell"));
    let all = all_text(&sandbox.path("home")).replace(&fs::read_to_string(&file).unwrap(), "");
    assert!(!all.contains("-secret-") && !all.contains("\\new") && !format!("{:?}", sandbox.requests()).contains("-secret-"));

    // After the restart, the new one has its value.
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/env\r");
    terminal.wait_for("› SAI_TEST_B · ••••5678  ");
    terminal.wait_for("  SAI_TEST_C · ••••  ");
    terminal.close();
}

#[test]
fn the_first_variable_makes_a_private_config_and_a_damaged_one_is_not_touched() {
    let sandbox = Sandbox::new("env-first", |_, _| text("Hello."));
    let file = sandbox.path("home/config.toml");
    fs::remove_file(&file).unwrap();
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/env\r");
    terminal.wait_for("There are no variables.");
    // There is nothing to edit or to delete.
    terminal.write("x\ra");
    terminal.wait_for("Add a variable");
    terminal.write("SAI_TEST\tlong-secret-value\r");
    terminal.wait_for("› SAI_TEST · ••••alue · ■ restart required");
    assert_eq!(fs::read_to_string(&file).unwrap(), "[env]\nSAI_TEST = \"long-secret-value\"\n");
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);

    // It was never set, so nothing stays.
    terminal.write("x\r");
    wait_for_notice(&mut terminal, "Deleted SAI_TEST.");
    terminal.wait_for("There are no variables.");
    assert_eq!(fs::read_to_string(&file).unwrap(), "[env]\n");

    // The form has one line, so this is only shown.
    fs::write(&file, "[env]\nSAI_TEST = \"\"\"\nline one\nline  two\"\"\"\n").unwrap();
    terminal.write("\x1b");
    terminal.wait_until_gone("a add");
    terminal.write("/env\r");
    terminal.wait_for("› SAI_TEST");
    terminal.write("\r");
    terminal.wait_for("Change this variable in ~/config.toml.");
    terminal.wait_for("line  two");
    terminal.write("\x1b");
    terminal.wait_for("a add");

    let damaged = "[env]\nSAI_TEST = long-secret-value\n";
    fs::write(&file, damaged).unwrap();
    terminal.write("aOTHER\tb\r");
    terminal.wait_for("✗ Invalid config in ~/config.toml, line 2: ");
    assert!(terminal.has("› Value  b"));
    for command in ["/env", "/reload"] {
        terminal.write(&format!("\x03{command}\r"));
        terminal.wait_for("✗ Invalid config in ~/config.toml, line 2: ");
        assert!(!terminal.has("-secret-"), "{:#?}", terminal.rows());
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), damaged);
    terminal.close();
    let error = sandbox.error(&["-p", "Hello"]);
    assert!(error.contains("config.toml, line 2: ") && !error.contains("-secret-"), "{error}");
}

#[test]
fn what_another_program_or_the_user_has_done_with_the_config_stays() {
    let sandbox = Sandbox::new("env-other", |_, _| text("Hello."));
    let file = sandbox.path("home/config.toml");
    fs::write(&file, "[env]\nSAI_TEST = \"first\"\n").unwrap();
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/env\r");
    terminal.wait_for("› SAI_TEST");
    terminal.write("\r");
    terminal.wait_for("› Value  first");
    let other = "[env]\nSAI_TEST = \"second\"\n";
    fs::write(&file, other).unwrap();
    terminal.write(" one\r");
    terminal.wait_for("✗ SAI_TEST has changed in the config.");
    assert!(terminal.has("› Value  first one") && fs::read_to_string(&file).unwrap() == other);

    // Opened again, the form has the new value.
    terminal.write("\x1b");
    terminal.wait_for("a add");
    terminal.write("\r");
    terminal.wait_for("› Value  second");
    fs::set_permissions(&file, Permissions::from_mode(0o400)).unwrap();
    // The user root can write every file.
    if fs::File::options().append(true).open(&file).is_err() {
        terminal.write(" two\r");
        terminal.wait_for("✗ Cannot write ~/config.toml: Permission denied");
        assert!(terminal.has("› Value  second two") && fs::read_to_string(&file).unwrap() == other);
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o400);
    }
    terminal.close();
}

#[test]
fn a_value_of_the_shell_counts_also_when_the_config_had_the_same() {
    let sandbox = Sandbox::new("env-same", |_, _| text("Hello."));
    sandbox.write("home/config.toml", "[env]\nSAI_TEST = \"same\"\n");
    let mut command = sandbox.command(&[]);
    command.env("SAI_TEST", "same");
    let mut terminal = Terminal::start(command, "");
    terminal.write("/env\r");
    terminal.wait_for("› SAI_TEST · ••••  ");
    terminal.write("\r");
    terminal.wait_for("› Value  same");
    terminal.write("2\r");
    terminal.wait_for("› SAI_TEST · •••• · ■ overridden by the shell");
    terminal.write("x\r");
    wait_for_notice(&mut terminal, "Deleted SAI_TEST.");

    // The shell still sets it, so a restart would change nothing.
    terminal.write("\x1b");
    terminal.wait_until_gone("a add");
    terminal.write("/reload\r");
    terminal.wait_for("Reloaded");
    assert!(!terminal.has("Restart sai"), "{:#?}", terminal.rows());
    terminal.close();
}
