use serde_json::json;

use crate::sandbox::{Sandbox, calls, text};
use crate::terminal::Terminal;

#[test]
fn clicking_the_choice_only_runs_the_approved_call() {
    for (choice, allowed) in [("Allow", true), ("Reject", false), ("esc reject", false)] {
        let sandbox = Sandbox::new("click-approval", |index, _| match index {
            0 => calls(&[("write", json!({ "path": "out", "content": "saved" }))]),
            _ => text("Finished."),
        });
        let mut terminal = Terminal::start(sandbox.command(&[]), "");
        terminal.write("/permissions manual\r");
        terminal.wait_for("manual mode");
        terminal.write("Save a file.\r");
        terminal.wait_for("Allow write?");
        terminal.let_question_settle();
        terminal.click_text(choice);
        terminal.wait_for(if allowed { "Finished." } else { "rejected by user" });
        assert_eq!(sandbox.path("work/out").exists(), allowed);
        terminal.close();
    }
}
