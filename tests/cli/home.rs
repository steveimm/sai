use std::os::unix::fs::{PermissionsExt, symlink};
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
    // In a sandbox, SAI_HOME is the home folder itself.
    assert!(sandbox.answer(&["--help"]).ends_with("\n\nConfig: ~/config.toml"));
}

#[test]
fn files_in_a_shared_folder_are_not_used() {
    let sandbox = Sandbox::new("shared", |_, _| text("Hello."));
    let shared = sandbox.path("shared");
    std::fs::create_dir_all(shared.join("work")).unwrap();
    std::fs::create_dir_all(shared.join(".sai/skills/unwanted")).unwrap();
    sandbox.write("shared/AGENTS.md", "This is unwanted.");
    sandbox.write("shared/work/AGENTS.md", "This is wanted.");
    sandbox.write("shared/.sai/skills/unwanted/SKILL.md", "---\ndescription: From somebody else.\n---\n");
    let server = json!({ "command": "touch", "args": [sandbox.path("started")] });
    sandbox.write("shared/.sai/mcp.json", &json!({ "mcpServers": { "unwanted": server } }).to_string());

    // The mode of /tmp, and then that of a project on a drive that shows every folder as writable for all.
    for (mode, is_used) in [(0o1777, false), (0o777, true)] {
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(mode)).unwrap();
        sandbox.command(&["-p", "Hello"]).current_dir(shared.join("work")).output().unwrap();
        let request = sandbox.requests().pop().unwrap();
        let system = messages(&request)[0]["content"].as_str().unwrap();
        assert!(system.contains("This is wanted."));
        assert_eq!((system.contains("unwanted"), sandbox.path("started").exists()), (is_used, is_used));
    }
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
