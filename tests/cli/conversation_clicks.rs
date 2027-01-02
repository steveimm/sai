use crate::sandbox::{Sandbox, text};
use crate::terminal::Terminal;

#[test]
fn a_click_opens_help_and_suggestions_only_complete() {
    let sandbox = Sandbox::new("click-completion", |_, _| text("Unexpected."));
    sandbox.write("work/build notes.md", "Notes");
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.click_text("show keys and commands");
    terminal.wait_for("Help");
    terminal.write("\x1b");
    terminal.wait_until_gone("Help");
    terminal.wait_for("Ask anything");
    terminal.write("/m");
    terminal.click_text("/memory");
    terminal.wait_until_gone("turn memory on or off");
    terminal.wait_for("› /memory");
    terminal.write("\x15Read @build");
    // The file is already there after a part of the name, and a click before the frame of the last key does nothing.
    terminal.wait_for("› Read @build");
    terminal.click_text("build notes.md");
    terminal.wait_for("Read \"build notes.md\"");
    assert!(sandbox.requests().is_empty());
    terminal.close();
}

#[test]
fn the_side_chat_accepts_its_own_completion_and_hints() {
    let sandbox = Sandbox::new("click-side", |_, _| text("Noted."));
    sandbox.write("work/hello.txt", "Hi");
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.resize(150, 30);
    terminal.write("/btw\r");
    terminal.wait_for("Ask a side question");
    terminal.write("Read @hel");
    terminal.wait_for("› Read @hel");
    terminal.click_text("hello.txt");
    terminal.wait_for("Read hello.txt");
    terminal.click_text("enter ask");
    terminal.wait_for("Noted.");
    terminal.click_text("esc back");
    terminal.click_text("/btw ask");
    terminal.click_text("ctrl+x clear chat");
    terminal.wait_until_gone("Noted.");
    terminal.click_text("ctrl+d close");
    terminal.wait_until_gone("Side chat");
    assert_eq!(sandbox.requests().len(), 1);
    terminal.close();
}

#[test]
fn a_click_sends_a_running_command_to_the_background() {
    let sandbox = Sandbox::new("click-background", |_, _| text("Unexpected."));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("!sleep 20\r");
    terminal.click_text("send to background");
    terminal.wait_for("Moved to the background as process-");
    terminal.wait_for("1 background process");
    terminal.close();
}

#[test]
fn the_pin_hints_follow_the_message_on_screen() {
    let sandbox = Sandbox::new("click-pin", |_, _| text("Hello."));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.resize(120, 24);
    terminal.write("Hello there\r");
    terminal.wait_for("Hello.");
    terminal.write("/pin\r");
    terminal.wait_for("Pin a message");
    terminal.write("\r");
    terminal.wait_for("Pinned");
    terminal.click_text("↑/↓ browse");
    terminal.wait_for("│ › Hello there");
    terminal.click_text("↓ browse");
    terminal.wait_for("│ • Hello.");
    terminal.click_text("ctrl+d close");
    terminal.wait_until_gone("Pinned");
    terminal.close();
}
