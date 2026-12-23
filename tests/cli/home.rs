use std::process::Command;

use crate::sandbox::{Sandbox, text};

const SKILL: &str = include_str!("../../skills/coding/SKILL.md");

#[test]
fn a_skill_that_did_not_fit_on_the_disk_is_written_at_the_next_start() {
    let sandbox = Sandbox::new("full-disk", |_, _| text("Hello."));
    // A limit for the size of files breaks a write off like a full disk.
    let limited = "trap '' XFSZ; ulimit -f 1; exec \"$0\" -p Hello";
    let mut command = Command::new("sh");
    command.args(["-c", limited, env!("CARGO_BIN_EXE_sai")]).current_dir(sandbox.path("work"));
    command.env("SAI_HOME", sandbox.path("home")).env("HOME", sandbox.path("home")).output().unwrap();

    let path = sandbox.path("home/skills/coding/SKILL.md");
    assert!(!path.exists());
    sandbox.answer(&["-p", "Hello"]);
    assert_eq!(std::fs::read_to_string(path).unwrap(), SKILL);
}
