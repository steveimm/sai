use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use crate::sandbox::{Sandbox, last};
use crate::terminal::{Terminal, start_subagent};

#[test]
fn a_model_is_renamed_and_removed_together_with_the_choices_of_all_agents() {
    let sandbox = Sandbox::new("provider", |_, request| start_subagent(request));
    let file = sandbox.path("home/config.toml");
    let server = fs::read_to_string(&file).unwrap().replace("models = [{ id = \"m\" }]\n", "");
    let second = "# second\n[[providers.mock.models]]\nid = \"other\"\n";
    let config = |id: &str| format!("# mine\n{server}\n[[providers.mock.models]]\nid = \"{id}\" # fast\nmax_tokens = 1000\n\n{second}");
    fs::write(&file, config("m")).unwrap();
    fs::set_permissions(&file, Permissions::from_mode(0o640)).unwrap();
    sandbox.choose(&serde_json::json!({ "model": "mock/m", "classifier": "mock/m" }));
    let model_of = |prompt: &str| sandbox.requests().iter().rfind(|request| last(request) == prompt).unwrap()["model"].clone();

    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.resize(100, 40);
    terminal.write("Go\r");
    terminal.wait_for("Started.");
    terminal.write("/provider mock/m\r");
    terminal.wait_for("Edit mock/m");
    assert!(terminal.has("Also used by 1 other model of"), "{:#?}", terminal.rows());
    // A key that was given up is named as a change before it can be saved, and esc drops it.
    terminal.write("\x1b[Bsk-half");
    terminal.wait_for("› API key             •••••••");
    // With a kept change, a second enter right after the one that opens the form does nothing.
    for (hint, enter) in [("enter save · esc close", "\r\r"), ("tab next · esc drop", "\r")] {
        terminal.wait_for(hint);
        terminal.write("\x1b");
        terminal.wait_until_gone("Edit mock/m");
        terminal.write(&format!("/provider mock/m{enter}"));
        terminal.wait_for("Edit mock/m");
        assert_eq!(terminal.has("○ These changes are not saved yet. Press esc to drop them."), enter == "\r\r");
    }
    terminal.wait_for("  API key             none");
    terminal.write("\x1b[B\x1b[B");
    terminal.wait_for("› Model ID");
    terminal.write("\x15n");
    terminal.wait_for("› Model ID            n");
    // What was typed is still there, but not in the form for a new model.
    terminal.write("\x1b");
    terminal.wait_until_gone("Edit mock/m");
    terminal.write("/provider openai-chat-completions\r");
    terminal.wait_for("Add a provider");
    assert!(terminal.has("choose from the server"), "{:#?}", terminal.rows());
    terminal.write("\x1b");
    terminal.wait_until_gone("Add a provider");
    terminal.write("/provider mock/m\r");
    terminal.wait_for("› Model ID            n");
    // After another key, esc keeps the changes again.
    terminal.write("\x1b[D");
    terminal.wait_until_gone("These changes are not saved yet.");
    terminal.write("\x1b");
    terminal.wait_until_gone("Edit mock/m");
    terminal.write("/provider mock/m\r");
    terminal.wait_for("These changes are not saved yet.");
    terminal.write("\x1b[D");
    terminal.wait_for("enter save");
    terminal.write("\r");
    // The server of the test has no list of models.
    terminal.wait_for("Press enter again to save the model anyway.");
    terminal.write("\r");
    terminal.wait_for("✗ An agent is working.");
    assert_eq!(fs::read_to_string(&file).unwrap(), config("m"));
    sandbox.write("work/go", "");
    terminal.wait_for("Bye.");
    terminal.wait_until_gone("Working");
    terminal.write("\r");
    terminal.wait_for("Press enter again to save the model anyway.");
    terminal.write("\r");
    terminal.wait_for("Saved mock/n");
    assert_eq!(fs::read_to_string(&file).unwrap(), config("n"));
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o640);
    assert_eq!((&sandbox.state()["model"], &sandbox.state()["classifier"]), (&"mock/n".into(), &"mock/n".into()));
    assert!(!terminal.has("not available"), "{:#?}", terminal.rows());

    terminal.write("To main\r");
    terminal.wait_for("Done.");
    terminal.write("/agents\r");
    terminal.wait_for("✓ Look");
    terminal.write("\r");
    terminal.wait_for("Find it");
    terminal.write("To the subagent\r");
    terminal.wait_for("Done.");
    terminal.wait_until_gone("Working");
    terminal.write("\x1b");
    terminal.wait_for("To main");
    assert_eq!([model_of("To main"), model_of("To the subagent")], ["n", "n"]);

    // The cursor goes around the start to the last model.
    terminal.write("/provider\r");
    terminal.wait_for("› openai-chat-completions");
    terminal.write("\x1b[A\x1b[A");
    terminal.wait_for("› mock/n · http://127.0.0.1:");
    terminal.write("x");
    terminal.wait_for("Remove this model from config.toml");
    // In a narrow window, the whole name is still there, and the key that acts.
    terminal.resize(40, 40);
    terminal.wait_for("│ mock/n ");
    terminal.wait_for("enter remove");
    terminal.resize(100, 40);
    terminal.wait_for("enter remove");
    terminal.write("\r");
    terminal.wait_for("Removed mock/n ");
    terminal.wait_for("■ Auto mode uses the session model now.");
    terminal.wait_for("The model mock/n is not available.");
    terminal.wait_for("Using mock/other");
    terminal.wait_for("› mock/other");
    assert_eq!(fs::read_to_string(&file).unwrap(), format!("# mine\n{server}\n{second}"));
    assert!(sandbox.state()["model"].is_null() && sandbox.state()["classifier"].is_null());
    terminal.write("\x1b");
    terminal.wait_until_gone("› mock/other");
    terminal.write("/agents\r");
    terminal.wait_for("✓ Look · other · completed");
    terminal.write("\x1b");
    terminal.wait_until_gone("✓ Look · other · completed");
    terminal.write("/provider\r");
    terminal.wait_for("› openai-chat-completions");
    terminal.write("\x1b[A");
    terminal.wait_for("› mock/other");

    terminal.write("x");
    terminal.wait_for("Also removes the provider mock");
    terminal.write("\r");
    terminal.wait_for("No provider is configured.");
    // The other comment was between the provider and its model.
    assert_eq!(fs::read_to_string(&file).unwrap(), "# mine\n");
    terminal.close();
}
