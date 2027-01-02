use std::fs;

use crate::sandbox::{Sandbox, text};
use crate::terminal::Terminal;

#[test]
fn clicks_select_a_field_save_the_variable_and_confirm_its_deletion() {
    let sandbox = Sandbox::new("form-click", |_, _| text("Hello."));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/env\r");
    terminal.click_text("a add");
    terminal.wait_for("Add a variable");
    terminal.click_text("Value");
    terminal.wait_for("› Value");
    terminal.write("walrus");
    terminal.wait_for("walrus");
    terminal.click_text("Name");
    terminal.wait_for("› Name");
    terminal.write("SAI_TEST_NAME");
    terminal.wait_for("SAI_TEST_NAME");
    terminal.click_text("enter save");
    terminal.wait_for("Saved SAI_TEST_NAME");
    let config = sandbox.path("home/config.toml");
    assert!(fs::read_to_string(&config).unwrap().contains("walrus"));

    terminal.click_text("x delete");
    terminal.wait_for("Delete this variable");
    terminal.resize(22, 14);
    terminal.wait_for("esc cancel");
    assert!(!terminal.has("enter delete"));
    terminal.click_text("esc cancel");
    // A frame in the new size between press and release would move the hint.
    terminal.wait_until_gone("esc cancel");
    terminal.resize(80, 24);
    terminal.wait_for("Environment variables");
    assert!(fs::read_to_string(&config).unwrap().contains("walrus"));

    terminal.click_text("x delete");
    terminal.wait_for("Delete this variable");
    terminal.click_text("enter delete");
    terminal.wait_for("Deleted SAI_TEST_NAME");
    assert!(!fs::read_to_string(&config).unwrap().contains("walrus"));
    terminal.click_text("esc close");
    terminal.wait_for("Ask anything");
    terminal.close();
}

#[test]
fn switches_and_dialog_keys_work_from_the_rows_that_were_drawn() {
    let sandbox = Sandbox::new("switch-click", |_, _| text("Hello."));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/memory\r");
    terminal.click_text("Memory is on");
    terminal.wait_for("Memory is off");
    assert_eq!(sandbox.state()["memory_off"], true);
    terminal.click_text("space toggle");
    terminal.wait_for("Memory is on");
    assert_eq!(sandbox.state()["memory_off"], false);
    terminal.click_text("esc close");
    terminal.wait_for("Ask anything");

    terminal.write("/skills\r");
    terminal.click_text("● coding");
    terminal.wait_for("○ coding · off");
    terminal.click_text("coding · off");
    terminal.wait_for("esc back");
    terminal.click_text("esc back");
    terminal.wait_for("○ coding · off");
    terminal.click_text("space toggle");
    terminal.wait_for("● coding");
    terminal.click_text("esc close");
    terminal.wait_for("Ask anything");
    terminal.close();
}

#[test]
fn a_provider_option_can_be_chosen_without_pressing_tab() {
    let sandbox = Sandbox::new("provider-click", |_, _| text("Hello."));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.resize(105, 28);
    terminal.wait_for("Ask anything");
    terminal.write("/provider openai-chat-completions\r");
    terminal.wait_for("Add a provider");
    terminal.click_text("○ medium");
    terminal.wait_for("● medium");
    terminal.click_text("space toggle");
    terminal.wait_for("○ medium");
    terminal.click_text("tab next");
    terminal.wait_for("› Template kwargs");
    terminal.click_text("supported");
    terminal.wait_for("● supported");
    terminal.click_text("esc close");
    terminal.wait_for("Ask anything");
    terminal.close();
}

#[test]
fn the_input_that_covers_help_no_longer_opens_it() {
    let sandbox = Sandbox::new("hidden-help", |_, _| text("Hello."));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.resize(180, 24);
    let (x, y) = terminal.place_of("show keys and commands");
    terminal.resize(180, 5);
    terminal.wait_for("Ask anything");
    assert!(!terminal.has("show keys and commands"));
    terminal.click(x, y);
    terminal.write("draft");
    terminal.wait_for("› draft");
    terminal.close();
}

#[test]
fn keys_cannot_act_on_a_hidden_item_or_field() {
    let sandbox = Sandbox::new("hidden-dialog", |_, _| text("Hello."));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/memory\r");
    terminal.wait_for("space toggle");
    terminal.resize(80, 6);
    terminal.wait_for("esc close");
    assert!(!terminal.has("space toggle"));
    terminal.click_text("esc close");
    terminal.wait_for("Ask anything");
    terminal.resize(80, 24);
    // sai can draw in the new size before it reads the resize, which would then drop a click on that frame.
    terminal.wait_for("Ask anything");
    terminal.write("/env\r");
    terminal.click_text("a add");
    terminal.click_text("enter save");
    terminal.wait_for("Enter a name");
    terminal.resize(80, 8);
    terminal.wait_for("esc back");
    assert!(!terminal.has("enter save"));
    terminal.click_text("esc back");
    terminal.click_text("esc close");
    terminal.wait_for("Ask anything");
    terminal.close();
}
