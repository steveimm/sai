use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

use serde_json::json;

use crate::sandbox::{Sandbox, end_when, text};

fn sandbox(name: &str) -> Sandbox {
    let sandbox = Sandbox::new(name, |_, _| text("Hello."));
    std::fs::create_dir(sandbox.path("tmp")).unwrap();
    sandbox
}

/// Writes a file and the folders above it.
fn write(sandbox: &Sandbox, path: &str, text: &str) {
    std::fs::create_dir_all(sandbox.path(path).parent().unwrap()).unwrap();
    sandbox.write(path, text);
}

fn skill(sandbox: &Sandbox, folder: &str, header: &str) {
    write(sandbox, &format!("{folder}/SKILL.md"), &format!("---\n{header}\n---\nBody\n"));
}

fn git(folder: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    command.args(["-c", "user.name=a", "-c", "user.email=a@example.com", "-c", "commit.gpgsign=false"]).args(args);
    let output = command.current_dir(folder).env("GIT_CONFIG_GLOBAL", "/dev/null").output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

fn commit(folder: &Path) {
    git(folder, &["add", "--all"]);
    git(folder, &["commit", "--quiet", "--message", "Change"]);
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

#[test]
fn a_skill_of_a_repository_is_installed_updated_and_removed() {
    let sandbox = sandbox("skill-command");
    let repository = sandbox.path("owner/repo");
    skill(&sandbox, "owner/repo/skills/review", "description: Reviews.");
    skill(&sandbox, "owner/repo/skills/review/examples/inner", "description: Comes with it.");
    skill(&sandbox, "owner/repo/other", "name: plan\ndescription: Plans.\ndisable-model-invocation: true");
    write(&sandbox, "owner/repo/broken/SKILL.md", "Nothing");
    write(&sandbox, "owner/repo/skills/review/scripts/run.sh", "#!/bin/sh\n");
    write(&sandbox, "owner/repo/skills/review/old.md", "old");
    std::fs::set_permissions(sandbox.path("owner/repo/skills/review/scripts/run.sh"), PermissionsExt::from_mode(0o755)).unwrap();
    write(&sandbox, "secret", "secret");
    symlink(sandbox.path("secret"), repository.join("skills/review/secret")).unwrap();
    git(&repository, &["init", "--quiet"]);
    commit(&repository);
    // Stands for GitHub.
    let config = format!("[url \"file://{}/\"]\n\tinsteadOf = https://github.com/\n", sandbox.root.display());
    sandbox.write("home/.gitconfig", &config);

    let source = "https://github.com/owner/repo";
    let error = sandbox.error(&["skill", "install", "owner/repo"]);
    assert_eq!(error, format!("sai: {source} has several skills. Name those that you want, or use --all: plan, review."));
    let error = sandbox.error(&["skill", "install", "owner/repo", "review", "broken"]);
    assert!(error.ends_with("It has: inner, plan, review.\nbroken: It has no description."), "{error}");
    assert!(!sandbox.path("home/skills").exists());

    let run = |args: &[&str]| {
        let output = sandbox.command(args).env("TMPDIR", sandbox.path("tmp")).output().unwrap();
        assert!(output.status.success() && names(&sandbox.path("tmp")).is_empty(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(
        run(&["skill", "install", "owner/repo", "review"]),
        "Installed review in ~/skills/review.\nLeft out, because sai copies only regular files: secret.\nRun /reload in an open sai.\n"
    );
    let folder = sandbox.path("home/skills/review");
    assert_eq!(names(&folder), [".sai-source.json", "SKILL.md", "examples", "old.md", "scripts"]);
    let mode = |path: &str| std::fs::metadata(folder.join(path)).unwrap().permissions().mode() & 0o100;
    assert_eq!((mode("scripts/run.sh"), mode("old.md")), (0o100, 0));
    // The project gets its own files, which a repository can share.
    run(&["skill", "install", "--project", "owner/repo", "plan"]);
    let list = run(&["skill", "list"]);
    let plan = sandbox.path("work/.sai/skills/plan").canonicalize().unwrap();
    assert!(list.contains(&format!("{}  {source} (other) · hidden from the model\n", plan.display())), "{list}");
    assert!(list.contains(&format!("{source} (skills/review)\n")), "{list}");
    let error = sandbox.error(&["skill", "remove", "plan"]);
    assert!(error.contains(&format!("in {} and not in a folder below ~/skills. Add --project", plan.display())), "{error}");

    // What a script leaves behind is no change of the user.
    write(&sandbox, "home/skills/review/scripts/__pycache__/a.pyc", "");
    assert_eq!(run(&["skill", "update"]), "review is up to date.\n");
    std::fs::remove_file(repository.join("skills/review/old.md")).unwrap();
    std::fs::create_dir(repository.join("moved")).unwrap();
    std::fs::rename(repository.join("skills/review"), repository.join("moved/review")).unwrap();
    write(&sandbox, "owner/repo/moved/review/new.md", "new");
    commit(&repository);
    run(&["skill", "update", "review"]);
    assert_eq!(names(&folder), [".sai-source.json", "SKILL.md", "examples", "new.md", "scripts"]);
    assert_eq!(run(&["skill", "update"]), "review is up to date.\n");

    write(&sandbox, "home/skills/review/new.md", "mine");
    write(&sandbox, "owner/repo/moved/review/new.md", "newer");
    commit(&repository);
    assert!(run(&["skill", "update"]).starts_with("review stays as it is, because its files were changed."));
    assert_eq!(std::fs::read_to_string(folder.join("new.md")).unwrap(), "mine");
    assert_eq!(names(&sandbox.path("home/skills")), ["review"]);
    // The user keeps the own version in a repository.
    std::fs::write(folder.join("new.md"), "new").unwrap();
    git(&folder, &["init", "--quiet"]);
    assert!(run(&["skill", "update"]).starts_with("review stays as it is"));
    assert!(folder.join(".git/HEAD").exists());

    assert_eq!(run(&["skill", "remove", "review"]), "Removed ~/skills/review.\nRun /reload in an open sai.\n");
    assert!(!folder.exists() && plan.exists());
}

#[test]
fn a_change_that_is_made_while_the_source_is_fetched_stays() {
    let sandbox = sandbox("skill-changed");
    let repository = sandbox.path("source");
    skill(&sandbox, "source", "name: a\ndescription: First.");
    git(&repository, &["init", "--quiet"]);
    commit(&repository);
    sandbox.answer(&["skill", "install", &format!("file://{}", repository.display())]);
    skill(&sandbox, "source", "name: a\ndescription: Second.");
    commit(&repository);

    // The user writes while git works.
    write(&sandbox, "bin/git", "#!/bin/sh\nPATH=\"$REAL_PATH\" git \"$@\" && echo Mine. >> \"$HOME/skills/a/SKILL.md\"\n");
    std::fs::set_permissions(sandbox.path("bin/git"), PermissionsExt::from_mode(0o755)).unwrap();
    let path = std::env::var("PATH").unwrap();
    let mut update = sandbox.command(&["skill", "update"]);
    update.env("PATH", format!("{}:{path}", sandbox.path("bin").display())).env("REAL_PATH", &path);
    let output = update.output().unwrap();
    let shown = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success() && shown.starts_with("a stays as it is, because its files were changed."), "{shown}");
    let text = std::fs::read_to_string(sandbox.path("home/skills/a/SKILL.md")).unwrap();
    assert!(text.contains("First.") && text.ends_with("Mine.\n"), "{text}");
}

#[test]
fn a_skill_never_leaves_its_folder_or_replaces_another_one() {
    let sandbox = sandbox("skill-names");
    skill(&sandbox, "source/up", "name: ..\ndescription: Leads out.");
    skill(&sandbox, "source/path", "name: ../../outside\ndescription: Leads out.");
    skill(&sandbox, "source/taken", "description: Is there already.");
    skill(&sandbox, "home/skills/taken", "description: Mine.");
    let source = sandbox.path("source").display().to_string();
    assert!(sandbox.error(&["skill", "install", "../source/up"]).contains("Its name \"..\" cannot be the name of a folder."));

    // As when sai loads it, the name of the folder takes the place of one with a slash.
    let output = sandbox.sai(&["skill", "install", "--all", &source]);
    let (shown, error) = (String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap());
    assert_eq!((output.status.code(), shown.as_str()), (Some(1), "Installed path in ~/skills/path.\nRun /reload in an open sai.\n"));
    assert_eq!(error, "sai: taken: ~/skills/taken is already there, so nothing was installed.\n");
    assert!(std::fs::read_to_string(sandbox.path("home/skills/taken/SKILL.md")).unwrap().contains("Mine."));
    assert_eq!(names(&sandbox.path("home/skills")), ["path", "taken"]);
    assert_eq!(names(&sandbox.root), ["home", "source", "tmp", "work"]);

    // The user can move the folder and give it another name. In the project, another skill hides it.
    skill(&sandbox, "source/path", "name: path\ndescription: Has a name.");
    sandbox.answer(&["skill", "update"]);
    skill(&sandbox, "work/.sai/skills/path", "description: In the project.");
    std::fs::create_dir(sandbox.path("home/skills/group")).unwrap();
    std::fs::rename(sandbox.path("home/skills/path"), sandbox.path("home/skills/group/renamed")).unwrap();
    assert_eq!(sandbox.answer(&["skill", "update"]), "path is up to date.");
    assert_eq!(sandbox.answer(&["skill", "update", "path"]), "path is up to date.");
    assert!(sandbox.answer(&["skill", "remove", "path"]).starts_with("Removed ~/skills/group/renamed.\n"));

    // Finder stores the letter in parts, and sai as one.
    skill(&sandbox, "source/cafe\u{301}", "description: Coffee.");
    sandbox.answer(&["skill", "install", &source, "cafe\u{301}", "path"]);
    sandbox.answer(&["skill", "remove", "cafe\u{301}"]);

    // Without its main file it is no skill any more, but it is still in the way of a new one.
    std::fs::remove_file(sandbox.path("home/skills/path/SKILL.md")).unwrap();
    assert!(sandbox.error(&["skill", "install", &source, "path"]).contains("is already there"));
    assert!(sandbox.answer(&["skill", "update", "path"]).starts_with("path stays as it is, because its files were changed."));
    sandbox.answer(&["skill", "remove", "path"]);
    sandbox.answer(&["skill", "install", &source, "path"]);

    // One failure does not stop the others.
    skill(&sandbox, "source/path", "description: New.");
    let output = sandbox.sai(&["skill", "update", "taken", "path"]);
    assert_eq!((output.status.code(), output.stdout.starts_with(b"Updated path.\n")), (Some(1), true));
    assert!(String::from_utf8(output.stderr).unwrap().starts_with("sai: taken: sai does not know where it comes from"));
}

#[test]
fn a_skill_that_is_off_stays_off_until_it_is_removed_or_installed_again() {
    let sandbox = sandbox("skill-off");
    skill(&sandbox, "source/one", "description: One.");
    skill(&sandbox, "source/one/inner", "description: Comes with it.");
    skill(&sandbox, "source/one-more", "description: Starts with the same name.");
    let source = sandbox.path("source").canonicalize().unwrap().display().to_string();
    let file = |name: &str| sandbox.path("home/skills").join(name).join("SKILL.md").display().to_string();
    let off = |files: &[&str]| json!({ "permissions": "manual", "skills_off": files });
    let (one, inner, more) = (file("one"), file("one/inner"), file("one-more"));

    // The user has deleted a skill with this name by hand.
    sandbox.choose(&off(&[&one, &more]));
    sandbox.answer(&["skill", "install", &source, "one"]);
    assert_eq!(sandbox.state()["skills_off"], json!([more]));
    sandbox.answer(&["skill", "install", &source, "one-more"]);
    assert_eq!((&sandbox.state()["skills_off"], &sandbox.state()["permissions"]), (&json!([]), &json!("manual")));

    let chosen = off(&[&one, &inner, &more]);
    sandbox.choose(&chosen);
    skill(&sandbox, "source/one", "description: New.");
    assert!(sandbox.answer(&["skill", "update"]).contains("Updated one."));
    sandbox.error(&["skill", "install", &source, "one"]);
    assert_eq!(std::fs::read_to_string(sandbox.path("home/state.json")).unwrap(), chosen.to_string());
    let list = sandbox.answer(&["skill", "list"]);
    assert!(list.contains(&format!("~/skills/one        off · {source} (one)\n")), "{list}");

    sandbox.answer(&["skill", "remove", "one"]);
    assert_eq!(sandbox.state()["skills_off"], json!([more]));
}

#[test]
fn a_record_that_is_no_regular_file_is_not_read() {
    let sandbox = sandbox("skill-record");
    for name in ["device", "pipe"] {
        skill(&sandbox, &format!("home/skills/{name}"), "description: Has a strange record.");
    }
    symlink("/dev/zero", sandbox.path("home/skills/device/.sai-source.json")).unwrap();
    assert!(Command::new("mkfifo").arg(sandbox.path("home/skills/pipe/.sai-source.json")).status().unwrap().success());

    let output = sandbox.limited(&["skill", "list"]);
    assert_eq!((output.status.code(), output.stdout.is_empty()), (Some(0), false));
    let output = sandbox.limited(&["skill", "update"]);
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!((output.status.code(), error.matches("it is not a regular file").count()), (Some(1), 2), "{error}");
}

#[test]
fn a_signal_stops_the_copying_of_a_large_skill() {
    let sandbox = sandbox("skill-signal");
    skill(&sandbox, "source/large", "description: Is large.");
    for number in 0..100 {
        std::fs::File::create(sandbox.path(&format!("source/large/{number}"))).unwrap().set_len(1_000_000).unwrap();
    }
    let is_copying = || names(&sandbox.path("home")).iter().any(|name| name.starts_with("sai-"));
    assert_eq!(end_when(sandbox.command(&["skill", "install", "../source"]), is_copying).code(), Some(143));
    assert_eq!((is_copying(), names(&sandbox.path("home/skills"))), (false, vec![]));
}

#[test]
fn a_skill_that_cannot_be_removed_stays_off() {
    let sandbox = sandbox("skill-read-only");
    skill(&sandbox, "home/skills/one", "description: One.");
    let folder = sandbox.path("home/skills/one");
    let state = json!({ "skills_off": [folder.join("SKILL.md")] });
    sandbox.choose(&state);
    std::fs::set_permissions(&folder, PermissionsExt::from_mode(0o555)).unwrap();
    let error = sandbox.error(&["skill", "remove", "one"]);
    std::fs::set_permissions(&folder, PermissionsExt::from_mode(0o755)).unwrap();
    assert!(error.contains("Cannot remove ~/skills/one"), "{error}");
    assert_eq!(sandbox.state(), state);
}

#[test]
fn only_a_skill_itself_is_removed() {
    let sandbox = sandbox("skill-remove");
    skill(&sandbox, "elsewhere/linked", "description: Is somewhere else.");
    skill(&sandbox, "elsewhere/group/inner", "description: Is somewhere else.");
    skill(&sandbox, "home/skills/work/one", "description: One of several.");
    skill(&sandbox, "home/skills/folder", "name: other\ndescription: Has another name.");
    for name in ["linked", "group"] {
        symlink(sandbox.path("elsewhere").join(name), sandbox.path("home/skills").join(name)).unwrap();
    }

    for name in ["..", ".", "", "../skills", "work", "folder", "inner", sandbox.path("elsewhere/linked").to_str().unwrap()] {
        sandbox.error(&["skill", "remove", name]);
    }
    assert_eq!(names(&sandbox.path("home/skills")), ["folder", "group", "linked", "work"]);
    // With the slash that a shell adds, the path would be the folder behind the link.
    sandbox.answer(&["skill", "remove", "linked/", "one", "group"]);
    assert_eq!(names(&sandbox.path("home/skills")), ["folder", "work"]);
    assert!(sandbox.path("elsewhere/linked/SKILL.md").exists() && sandbox.path("elsewhere/group/inner/SKILL.md").exists());
}

#[test]
fn a_clone_that_fails_or_is_stopped_leaves_nothing() {
    let sandbox = sandbox("skill-clone");
    let address = format!("file://{}", sandbox.path("nothing").display());
    let command = |args: &[&str]| {
        let mut command = sandbox.command(args);
        command.env("TMPDIR", sandbox.path("tmp"));
        command
    };
    let failed = |mut command: Command| {
        let output = command.output().unwrap();
        assert_eq!((output.status.code(), names(&sandbox.path("tmp"))), (Some(1), vec![]));
        String::from_utf8(output.stderr).unwrap()
    };
    let error = failed(command(&["skill", "install", &address]));
    assert!(error.starts_with(&format!("sai: Cannot get {address}.\nfatal: ")), "{error}");
    // An address that looks like an option stays an address.
    let option = format!("--upload-pack=touch {}://", sandbox.path("started").display());
    failed(command(&["skill", "install", "--", &option]));
    assert!(!sandbox.path("started").exists());

    let mut without_git = command(&["skill", "install", "owner/repo"]);
    without_git.env("PATH", sandbox.path("tmp"));
    assert!(failed(without_git).starts_with("sai: git is not installed or not in PATH"));

    // A git that waits forever.
    write(&sandbox, "bin/git", "#!/bin/sh\necho $$ > \"$TMPDIR/../started\"\nfor last; do :; done\nmkdir -p \"$last\"\nsleep 300\n");
    std::fs::set_permissions(sandbox.path("bin/git"), PermissionsExt::from_mode(0o755)).unwrap();
    let mut slow = command(&["skill", "install", "owner/repo"]);
    slow.env("PATH", format!("{}:{}", sandbox.path("bin").display(), std::env::var("PATH").unwrap()));
    let is_cloning = || std::fs::read_dir(sandbox.path("tmp")).unwrap().flatten().any(|folder| folder.path().join("repo").exists());
    assert_eq!(end_when(slow, is_cloning).code(), Some(143));
    assert!(names(&sandbox.path("tmp")).is_empty() && !sandbox.path("home/skills").exists());
    let process = std::fs::read_to_string(sandbox.path("started")).unwrap();
    // The system removes a killed process a moment later.
    let has_ended = (0..1000).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(10));
        !Command::new("kill").args(["-0", process.trim()]).output().unwrap().status.success()
    });
    assert!(has_ended, "git goes on.");
}
