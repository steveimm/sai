use serde_json::json;

use crate::sandbox::{Sandbox, calls, last, text};
use crate::terminal::Terminal;

#[test]
fn the_footer_opens_the_right_dialog_and_never_replaces_a_draft() {
    let sandbox = Sandbox::new("footer-click", |_, _| text("Hello."));
    sandbox.configure(r#"name = "Local model", effort = ["low", "high"], context_window = 128000"#);
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/rename Plan\r");
    terminal.wait_for("Plan · Local model high");
    terminal.write("draft");
    terminal.wait_for("› draft");

    for (label, dialog) in [("Local model", "Model"), ("high ·", "Effort"), ("/128k", "Usage"), ("yolo mode", "Permissions")] {
        terminal.click_text(label);
        terminal.wait_for(dialog);
        terminal.write("\x1b");
        terminal.wait_for("› draft");
    }

    terminal.click_text("Plan ·");
    terminal.wait_for("Finish your draft before /rename");
    assert!(terminal.has("› draft"));
    terminal.write("\x03");
    terminal.wait_for("Ask anything");
    terminal.click_text("/work");
    terminal.wait_for("› /cd ");
    terminal.write("\x03");
    terminal.wait_for("Ask anything");
    terminal.click_text("Plan ·");
    terminal.wait_for("› /rename ");
    assert!(sandbox.requests().is_empty());
    terminal.close();
}

#[test]
fn a_click_changes_delivery_edits_the_queue_or_interrupts_the_run() {
    let sandbox = Sandbox::new("queue-click", |_, request| match last(request) {
        "Go" => calls(&[("bash", json!({ "command": "sleep 60" }))]),
        _ => text("Received."),
    });
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("Go\r");
    terminal.wait_for("Elapsed");
    terminal.write("next\r");
    terminal.wait_for("steering next");
    terminal.click_text("tab follow up");
    terminal.wait_for("follow-up next");
    terminal.click_text("↑ edit");
    terminal.wait_for("› next");
    terminal.click_text("esc interrupt");
    terminal.wait_for("Interrupted after");
    assert!(terminal.has("› next"));
    assert_eq!(sandbox.requests().len(), 1);
    terminal.close();
}

#[test]
fn a_click_on_stop_stays_in_the_main_conversation() {
    let sandbox = Sandbox::new("agent-stop-click", |_, request| crate::terminal::start_subagent(request));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("Go\r");
    terminal.wait_for("Started.");
    terminal.write("\x1b[B");
    terminal.click_text("ctrl+x stop");
    terminal.wait_for("subagent stopped");
    assert!(!terminal.has("back to Main"));
    terminal.close();
}
