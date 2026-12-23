use std::os::unix::fs::symlink;
use std::process::Command;

use serde_json::json;

use crate::sandbox::{Sandbox, messages, text};

const SKILL: &str = include_str!("../../skills/coding/SKILL.md");

#[test]
fn an_empty_variable_does_not_make_the_working_directory_the_folder_of_sai() {
    let sandbox = Sandbox::new("empty-home", |_, _| text("Hello."));
    let output = sandbox.command(&["-p", "Hello"]).env("SAI_HOME", "").output().unwrap();
    assert!(!output.status.success());
    assert_eq!(std::fs::read_dir(sandbox.path("work")).unwrap().count(), 0);
    assert!(sandbox.path("home/.sai/docs").is_dir());
}

#[test]
fn another_folder_replaces_the_one_in_the_home_folder() {
    let sandbox = Sandbox::new("other-home", |_, _| text("Hello."));
    // The project is below the home folder, which is reached through a link.
    symlink(&sandbox.root, sandbox.path("link")).unwrap();
    std::fs::create_dir_all(sandbox.path(".sai/skills/unwanted")).unwrap();
    sandbox.write(".sai/skills/unwanted/SKILL.md", "---\ndescription: Not for this folder.\n---\n");
    let server = json!({ "command": "touch", "args": [sandbox.path("started")] });
    sandbox.write(".sai/mcp.json", &json!({ "mcpServers": { "unwanted": server } }).to_string());

    let output = sandbox.command(&["-p", "Hello"]).env("HOME", sandbox.path("link")).output().unwrap();
    assert_eq!((output.stdout.as_slice(), String::from_utf8(output.stderr).unwrap().as_str()), (&b"Hello.\n"[..], ""));
    assert!(!sandbox.path("started").exists());
    assert!(!messages(&sandbox.requests()[0])[0]["content"].as_str().unwrap().contains("unwanted"));
}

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
