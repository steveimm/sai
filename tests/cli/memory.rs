use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use crate::sandbox::{Reply, Sandbox, calls, last, messages, text, wait_until};
use crate::terminal::{Terminal, system};

const OFF: &str = "Memory is off now. This replaces all instructions about it: do not read or write notes any more. \
    When the user asks you to remember something for later, say that memory is off.";

/// The section of the system prompt, and the folder that it names.
fn section(request: &Value) -> Option<(&str, &str)> {
    let start = system(request).find("# Memory\n")?;
    let section = system(request)[start..].split("\n\n").next().unwrap();
    let (_, rest) = section.split_once("Your notes for later sessions are in ").unwrap();
    Some((section, rest.split_once(". A `<sai>` message").unwrap().0))
}

/// What sai has said about memory in the conversation, the oldest first.
fn told(request: &Value) -> Vec<&str> {
    let texts = messages(request)[1..].iter().filter_map(|message| message["content"].as_str());
    let parts = texts.flat_map(|text| text.split("<sai>\n").skip(1)).filter_map(|part| part.split("\n</sai>").next());
    parts.filter(|part| part.starts_with("Memory is ")).collect()
}

fn on(list: &str) -> String {
    format!("Memory is on, as the section \"Memory\" says. {list}")
}

fn note(folder: &str, name: &str, description: &str) -> PathBuf {
    std::fs::create_dir_all(folder).unwrap();
    let path = Path::new(folder).join(format!("{name}.md"));
    std::fs::write(&path, format!("---\ndescription: {description}\n---\nText of {name}.\n")).unwrap();
    path
}

/// The list of these notes, which have the name as the description.
fn list(folder: &str, names: &[&str]) -> String {
    let lines: String = names.iter().map(|name| format!("\n- {name} ({folder}/{name}.md): {name}")).collect();
    format!("These are all notes of this project now:{lines}")
}

/// Sends a message and returns the request, which has to repeat everything of the one before.
fn send(terminal: &mut Terminal, sandbox: &Sandbox, message: &str) -> Value {
    let before = sandbox.requests();
    terminal.write(&format!("{message}\r"));
    terminal.wait_for(&format!("Answer to {message}."));
    terminal.wait_until_gone("Working");
    let requests = sandbox.requests();
    assert_eq!(requests.len(), before.len() + 1);
    requests[before.len()].clone()
}

fn continues(request: &Value, before: &Value) -> bool {
    messages(request).starts_with(messages(before))
}

fn switch(terminal: &mut Terminal, is_on: bool) {
    let state = |is_on| if is_on { "● Memory is on" } else { "○ Memory is off" };
    terminal.write("/memory\r");
    terminal.wait_for(state(!is_on));
    terminal.write(" ");
    terminal.wait_for(state(is_on));
    terminal.write("\x1b");
    terminal.wait_until_gone("space toggle");
}

/// Deletes the note that is the last one in the list.
fn delete_last(terminal: &mut Terminal, name: &str) {
    terminal.write("/memory\r");
    terminal.wait_for("space toggle");
    terminal.write("\x1b[F");
    terminal.wait_for(&format!("›   {name}"));
    terminal.write("x");
    terminal.wait_for("Delete this note");
    terminal.write("\r");
    terminal.wait_until_gone("Delete this note");
    terminal.write("\x1b");
    terminal.wait_until_gone("↑/↓ select");
}

/// Continues after the answer to a message, when the latest answer is another one.
fn go_back(terminal: &mut Terminal, message: &str, latest: &str) {
    terminal.write(&format!("/tree\rAnswer to {message}."));
    terminal.wait_for(&format!("/ Answer to {message}."));
    terminal.write("\r");
    terminal.wait_until_gone(&format!("Answer to {latest}."));
}

fn echo(request: &Value) -> Reply {
    let asked = last(request);
    if asked.contains("Summarize the conversation above") {
        return text("Summary of it.");
    }
    text(&format!("Answer to {}.", asked.rsplit("\n\n").next().unwrap()))
}

#[test]
fn a_switch_is_one_message_at_the_end_and_changes_nothing_before_it() {
    let sandbox = Sandbox::new("notes-switch", |_, request| echo(request));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    let one = send(&mut terminal, &sandbox, "one");
    let (_, folder) = section(&one).unwrap();
    assert!(told(&one).is_empty() && folder.starts_with(sandbox.path("home/memory/work-").to_str().unwrap()), "{folder}");

    // A note that arrives during the session is no news, also when memory is off for a moment.
    note(folder, "a", "a");
    let two = send(&mut terminal, &sandbox, "two");
    switch(&mut terminal, false);
    switch(&mut terminal, true);
    let three = send(&mut terminal, &sandbox, "three");
    assert!(told(&two).is_empty() && told(&three).is_empty());

    switch(&mut terminal, false);
    let four = send(&mut terminal, &sandbox, "four");
    assert_eq!(last(&four), format!("<sai>\n{OFF}\n</sai>\n\nfour"));
    let five = send(&mut terminal, &sandbox, "five");
    switch(&mut terminal, true);
    let six = send(&mut terminal, &sandbox, "six");
    let all = [OFF.to_string(), on(&list(folder, &["a"]))];
    assert_eq!((told(&five), told(&six)), (vec![OFF], all.iter().map(String::as_str).collect()));
    let seven = send(&mut terminal, &sandbox, "seven");
    assert_eq!(last(&seven), "seven");

    let requests = [one.clone(), two, three, four, five, six, seven];
    assert!(requests.is_sorted_by(|before, request| continues(request, before)));
    terminal.close();
}

#[test]
fn memory_that_is_off_at_the_start_leaves_no_trace_and_brings_its_section_later() {
    let sandbox = Sandbox::new("notes-off", |_, request| echo(request));
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    sandbox.write("home/config.toml", &format!("{config}[compaction]\nkeep_tokens = 1\n"));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    let with_memory = send(&mut terminal, &sandbox, "zero");
    terminal.close();
    let (instructions, folder) = section(&with_memory).unwrap();
    note(folder, "a", "a");

    sandbox.choose(&json!({ "memory_off": true }));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    let one = send(&mut terminal, &sandbox, "one");
    assert_eq!(system(&one), system(&with_memory).replace(&format!("{instructions}\n\n"), ""));
    let naming: Vec<&str> = system(&one).lines().filter(|line| line.to_lowercase().contains("memory")).collect();
    assert!(naming.len() == 1 && naming[0].starts_with("- memory.md: ") && last(&one) == "one", "{naming:?}");

    switch(&mut terminal, true);
    note(folder, "z", "z");
    let two = send(&mut terminal, &sandbox, "two");
    let brings = |names: &[&str]| format!("Memory is on now, as this section says.\n\n{instructions}\n\n{}", list(folder, names));
    let brought = brings(&["a", "z"]);
    assert!(continues(&two, &one) && last(&two) == format!("<sai>\n{brought}\n</sai>\n\ntwo"), "{}", last(&two));
    // The section is in the conversation now, so only the list comes again.
    delete_last(&mut terminal, "z");
    let three = send(&mut terminal, &sandbox, "three");
    let shorter = on(&list(folder, &["a"]));
    assert!(continues(&three, &two) && last(&three) == format!("<sai>\n{shorter}\n</sai>\n\nthree"), "{}", last(&three));

    // The message is no longer in the conversation, so the next one says how it is now.
    let compact = |terminal: &mut Terminal, count: usize| {
        terminal.write("/compact\r");
        wait_until(&mut terminal.sai, || sandbox.requests().len() == count);
        terminal.wait_for("Compacted the conversation");
        terminal.wait_until_gone("Compacting");
    };
    compact(&mut terminal, 5);
    note(folder, "b", "b");
    let four = send(&mut terminal, &sandbox, "four");
    // It was read after the compaction, and so before this note came.
    assert!(messages(&four)[1]["content"].as_str().unwrap().contains("Summary of it."));
    let brought = brings(&["a"]);
    assert_eq!(told(&four), [&brought]);
    switch(&mut terminal, false);
    let five = send(&mut terminal, &sandbox, "five");
    assert_eq!(told(&five), [&brought, OFF]);
    // "Off" has replaced the section.
    switch(&mut terminal, true);
    let back = send(&mut terminal, &sandbox, "back");
    assert_eq!(told(&back), [&brought, OFF, &brings(&["a", "b"])]);
    switch(&mut terminal, false);
    send(&mut terminal, &sandbox, "gone");
    // The summary may still speak of the notes.
    compact(&mut terminal, 10);
    let six = send(&mut terminal, &sandbox, "six");
    assert_eq!(told(&six), [OFF]);
    assert_eq!(told(&send(&mut terminal, &sandbox, "seven")), [OFF]);

    // On another branch, the model knows nothing of memory but that it is off.
    go_back(&mut terminal, "one", "seven");
    let other = send(&mut terminal, &sandbox, "other");
    assert!(told(&other).is_empty() && continues(&other, &one));
    switch(&mut terminal, true);
    let more = send(&mut terminal, &sandbox, "more");
    assert_eq!(told(&more).len(), 1);
    assert!(told(&more)[0].contains(instructions) && told(&more)[0].ends_with(&list(folder, &["a", "b"])));
    assert!(sandbox.requests()[1..].iter().all(|request| system(request) == system(&one)));
    terminal.close();
}

#[test]
fn another_branch_hears_of_new_notes_and_that_memory_is_off() {
    let sandbox = Sandbox::new("notes-tree", |_, request| echo(request));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    let one = send(&mut terminal, &sandbox, "one");
    let (_, folder) = section(&one).unwrap();
    // As if the model had saved it on the branch that is left.
    note(folder, "a", "a");
    assert!(told(&send(&mut terminal, &sandbox, "two")).is_empty());
    go_back(&mut terminal, "one", "two");
    let other = send(&mut terminal, &sandbox, "other");
    assert!(continues(&other, &one) && last(&other) == format!("<sai>\n{}\n</sai>\n\nother", on(&list(folder, &["a"]))));

    switch(&mut terminal, false);
    assert_eq!(told(&send(&mut terminal, &sandbox, "three")).last(), Some(&OFF));
    go_back(&mut terminal, "one", "three");
    let more = send(&mut terminal, &sandbox, "more");
    assert!(continues(&more, &one) && last(&more) == format!("<sai>\n{OFF}\n</sai>\n\nmore"));
    terminal.close();
}

#[test]
fn a_model_that_has_saved_a_note_hears_that_memory_is_off() {
    for way in ["open", "reload", "print"] {
        let sandbox = Sandbox::new(&format!("notes-saved-{way}"), move |_, request| {
            let folder = section(request).map(|(_, folder)| folder.to_string()).unwrap_or_default();
            match last(request) {
                "Save" if way == "open" && !folder.is_empty() => write(format!("{folder}/own.md")),
                "Save" => write(format!("~/memory/{}/own.md", folder.rsplit('/').next().unwrap())),
                _ if messages(request).last().unwrap()["role"] == "tool" => text("Saved."),
                _ => echo(request),
            }
        });
        let mut terminal = Terminal::start(sandbox.command(&[]), "");
        terminal.write("Save\r");
        terminal.wait_for("Saved.");
        terminal.wait_until_gone("Working");
        if way == "print" {
            terminal.close();
            sandbox.answer(&["-c", "-p", "More"]);
        } else {
            switch(&mut terminal, false);
            if way == "open" {
                terminal.close();
                terminal = Terminal::start(sandbox.command(&["-c"]), "");
            } else {
                terminal.write("/reload\r");
                terminal.wait_for("Reloaded");
            }
            send(&mut terminal, &sandbox, "More");
            terminal.close();
        }
        let request = sandbox.requests().pop().unwrap();
        assert!(section(&request).is_none() && last(&request) == format!("<sai>\n{OFF}\n</sai>\n\nMore"), "{way}: {}", last(&request));
        sandbox.answer(&["-c", "-p", "Again"]);
        assert_eq!(told(&sandbox.requests().pop().unwrap()), [OFF]);

        // Without memory, the user can ask for the notes, and nothing forbids it in the middle of that.
        sandbox.answer(&["-p", "Save"]);
        assert!(told(&sandbox.requests().pop().unwrap()).is_empty());
    }
}

#[test]
fn the_system_prompt_and_the_conversation_agree_wherever_the_session_goes_on() {
    let sandbox = Sandbox::new("notes-again", |_, request| echo(request));
    std::fs::create_dir(sandbox.path("other")).unwrap();
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    let folder = section(&send(&mut terminal, &sandbox, "zero")).unwrap().1.to_string();
    terminal.close();
    std::fs::remove_dir_all(sandbox.path("home/sessions")).unwrap();
    note(&folder, "a", "a");
    let reload = |terminal: &mut Terminal| {
        // The keys that follow wait until it is done. Its notice can still be there from the last time.
        terminal.write("/reload\r");
    };
    let mut expected = vec![on(&list(&folder, &["a"]))];
    let mut before: Vec<Value> = Vec::new();
    let mut check = |request: &Value, is_on: bool, new: Option<String>| {
        // Only the system prompt can be another one.
        assert!(messages(request)[1..].starts_with(&before));
        before = messages(request)[1..].to_vec();
        expected.extend(new);
        assert_eq!((told(request), section(request).is_some()), (expected.iter().map(String::as_str).collect(), is_on));
    };

    // The list comes before the first message of the user.
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    let one = send(&mut terminal, &sandbox, "one");
    assert_eq!(last(&one), format!("<sai>\n{}\n</sai>\n\none", on(&list(&folder, &["a"]))));
    check(&one, true, None);
    reload(&mut terminal);
    check(&send(&mut terminal, &sandbox, "two"), true, None);
    note(&folder, "b", "b");
    reload(&mut terminal);
    check(&send(&mut terminal, &sandbox, "three"), true, Some(on(&list(&folder, &["a", "b"]))));

    switch(&mut terminal, false);
    reload(&mut terminal);
    check(&send(&mut terminal, &sandbox, "four"), false, Some(OFF.into()));
    reload(&mut terminal);
    check(&send(&mut terminal, &sandbox, "five"), false, None);
    switch(&mut terminal, true);
    reload(&mut terminal);
    check(&send(&mut terminal, &sandbox, "six"), true, Some(on(&list(&folder, &["a", "b"]))));

    // Off while the prompt is built, but on again before the model hears of it: the old list is there, and the section was lost.
    switch(&mut terminal, false);
    reload(&mut terminal);
    switch(&mut terminal, true);
    let seven = send(&mut terminal, &sandbox, "seven");
    assert!(section(&seven).is_none() && told(&seven).len() == 5 && told(&seven)[4].contains("\n\n# Memory\nYour notes "));
    check(&seven, false, Some(told(&seven)[4].into()));

    terminal.write("/cd ../other\r");
    terminal.wait_for("/other · ");
    let eight = send(&mut terminal, &sandbox, "eight");
    let other = section(&eight).unwrap().1.to_string();
    assert!(other.contains("/memory/other-"));
    check(&eight, true, Some(on(&format!("There are no notes in {other} now."))));
    terminal.close();

    // Opened again, there is nothing to add until something has changed.
    let open = |arguments: &[&str]| {
        let file = sandbox.session_file();
        let (_, id) = file.parent().unwrap().to_str().unwrap().rsplit_once('_').unwrap();
        let arguments = [&["--resume", id], arguments].concat();
        sandbox.command(&arguments)
    };
    let mut terminal = Terminal::start(open(&[]), "");
    check(&send(&mut terminal, &sandbox, "nine"), true, None);
    terminal.close();
    sandbox.choose(&json!({ "memory_off": true }));
    let mut terminal = Terminal::start(open(&[]), "");
    check(&send(&mut terminal, &sandbox, "ten"), false, Some(OFF.into()));
    terminal.close();

    // Print mode has no memory, whatever the user has chosen.
    sandbox.choose(&json!({ "memory_off": false }));
    let print = |message: &str| {
        assert!(open(&["-p", message]).output().unwrap().status.success());
        sandbox.requests().pop().unwrap()
    };
    check(&print("eleven"), false, None);
    let mut terminal = Terminal::start(open(&[]), "");
    check(&send(&mut terminal, &sandbox, "twelve"), true, Some(on(&format!("There are no notes in {other} now."))));
    terminal.close();
    check(&print("thirteen"), false, Some(OFF.into()));
    check(&print("fourteen"), false, None);
    sandbox.answer(&["-p", "New"]);
    let new = sandbox.requests().pop().unwrap();
    assert!(section(&new).is_none() && messages(&new).len() == 2 && last(&new) == "New");
}

/// Writes a file and says so.
fn write(path: String) -> Reply {
    calls(&[("write", json!({ "path": path, "content": "---\ndescription: Mine.\n---\n" }))])
}

#[test]
fn memory_activity_stays_visible_after_the_answer_and_on_reopening() {
    let sandbox = Sandbox::new("notes-shown", |index, request| {
        if index > 0 {
            return text("Finished.");
        }
        let folder = section(request).unwrap().1;
        let path = format!("{folder}/build.md");
        calls(&[
            ("write", json!({ "path": path, "content": "Run tests." })),
            ("edit", json!({ "path": path, "edits": [{ "old_text": "tests", "new_text": "checks" }] })),
            ("read", json!({ "path": path, "limit": 1 })),
            ("grep", json!({ "path": folder, "pattern": "checks" })),
            ("read", json!({ "path": format!("{folder}/gone.md") })),
            ("read", json!({ "path": "build.md" })),
        ])
    });
    sandbox.write("work/build.md", "Local file.");
    for args in [&[][..], &["-c"]] {
        let mut command = sandbox.command(args);
        command.env("SAI_HOME", "../home");
        let mut terminal = Terminal::start(command, "");
        terminal.resize(90, 60);
        if args.is_empty() {
            terminal.write("Go\r");
        }
        terminal.wait_for("Finished.");
        terminal.wait_until_gone("Working");
        for label in [
            "✓ Saved memory · build.md",
            "✓ Updated memory · build.md",
            "✓ Recalled memory · build.md:1-1",
            "✓ Searched memory · checks",
            "✗ Read memory · gone.md",
            "Read 1 file",
        ] {
            assert!(terminal.has(label), "{label} in {:#?}", terminal.rows());
        }
        terminal.close();
        if args.is_empty() {
            let folder = section(&sandbox.requests()[0]).unwrap().1.to_string();
            std::fs::remove_file(sandbox.path("work").join(folder).join("build.md")).unwrap();
        }
    }
}

#[test]
fn the_agent_writes_its_own_notes_without_approval_until_memory_is_turned_off() {
    let (is_asked, can_answer) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (asked, answers) = (is_asked.clone(), can_answer.clone());
    let sandbox = Sandbox::new("notes-approval", move |_, request| {
        let folder = section(request).map(|(_, folder)| folder.to_string()).unwrap_or_default();
        match last(request) {
            "Save" => write(format!("{folder}/own.md")),
            "Link" => write(format!("{folder}/link.md")),
            "Other" => write(format!("{folder}/../other-12345678/a.md")),
            "Remove" => calls(&[("bash", json!({ "command": format!("rm {folder}/own.md") }))]),
            "Late" => {
                asked.store(true, Ordering::Relaxed);
                while !answers.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                write(format!("{folder}/late.md"))
            }
            _ => text("Done."),
        }
    });
    sandbox.choose(&json!({ "permissions": "manual" }));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("Save\r");
    terminal.wait_for("Done.");
    terminal.wait_until_gone("Working");
    assert!(terminal.has("Saved memory · own.md"));
    let folder = section(&sandbox.requests()[0]).unwrap().1.to_string();
    let own = Path::new(&folder).join("own.md");
    assert!(own.exists());

    symlink(sandbox.path("work/outside"), Path::new(&folder).join("link.md")).unwrap();
    for (message, is_allowed) in [("Link", false), ("Other", false), ("Remove", true)] {
        terminal.write(&format!("{message}\r"));
        terminal.wait_for("esc reject");
        terminal.let_question_settle();
        terminal.write(if is_allowed { "\r" } else { "\x1b" });
        terminal.wait_until_gone("esc reject");
        terminal.wait_until_gone("Working");
    }
    assert!(!sandbox.path("work/outside").exists() && !sandbox.path("home/memory/other-12345678").exists() && !own.exists());

    // The switch counts for the call that the model makes next, which does not know of it yet.
    terminal.write("Late\r");
    wait_until(&mut terminal.sai, || is_asked.load(Ordering::Relaxed));
    switch(&mut terminal, false);
    can_answer.store(true, Ordering::Relaxed);
    terminal.wait_for("esc reject");
    terminal.let_question_settle();
    let before = sandbox.requests();
    terminal.write("\r");
    wait_until(&mut terminal.sai, || sandbox.requests().len() > before.len());
    let after = sandbox.requests().pop().unwrap();
    assert!(continues(&after, before.last().unwrap()) && last(&after) == format!("<sai>\n{OFF}\n</sai>"), "{}", last(&after));
    terminal.close();
}

#[test]
fn only_the_main_agent_has_memory_and_the_classifier_knows_its_folder() {
    let sandbox = Sandbox::new("notes-classifier", |_, request| {
        if system(request).starts_with("You are the safety check") {
            return text(r#"{ "allow": true, "reason": "" }"#);
        }
        let run = |command: &str| calls(&[("bash", json!({ "command": command }))]);
        let start = |title: &str, task: &str| calls(&[("subagent", json!({ "action": "start", "title": title, "task": task }))]);
        match last(request) {
            "Go" => start("First", "Look"),
            "<task>\nLook\n</task>" => run("until [ -e go ]; do sleep 0.05; done # by first"),
            asked if asked.ends_with("Main") => run("true # by main"),
            asked if asked.ends_with("Again") => start("Second", "Count"),
            "<task>\nCount\n</task>" => run("true # by second"),
            asked if asked.ends_with("Off") => run("true # while off"),
            asked if asked.contains("Started subagent") => text("Started."),
            _ => text("Finished."),
        }
    });
    sandbox.choose(&json!({ "permissions": "auto" }));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("Go\r");
    terminal.wait_for("Started.");
    let is_checked = |command: &str| {
        let requests = sandbox.requests();
        let checks = requests.iter().filter(|request| system(request).starts_with("You are the safety check"));
        checks.map(last).find(|question| question.contains(command)).map(|question| {
            let input: Value = serde_json::from_str(question.rsplit_once("\n\n").unwrap().0).unwrap();
            let pending = input["pending_call"]["arguments"]["command"].as_str().unwrap().contains(command);
            assert!(pending);
            input["environment"].get("memory_folder").cloned()
        })
    };
    terminal.write("Main\r");
    wait_until(&mut terminal.sai, || is_checked("# by main").is_some());
    terminal.wait_for("Finished.");
    terminal.wait_until_gone("esc interrupt");

    // The first subagent works while memory is turned off, and the second one starts after that.
    switch(&mut terminal, false);
    terminal.write("Off\r");
    wait_until(&mut terminal.sai, || is_checked("# while off").is_some());
    sandbox.write("work/go", "");
    switch(&mut terminal, true);
    terminal.write("Again\r");
    wait_until(&mut terminal.sai, || is_checked("# by second").is_some());
    let of_subagents = || {
        let requests = sandbox.requests().into_iter();
        requests.filter(|request| system(request).contains("You are a subagent.")).collect::<Vec<_>>()
    };
    wait_until(&mut terminal.sai, || of_subagents().len() == 4);

    let requests = sandbox.requests();
    let folder = json!(section(&requests[0]).unwrap().1);
    assert_eq!(is_checked("# by main"), Some(Some(folder)));
    assert_eq!(["# while off", "# by first", "# by second"].map(is_checked), [Some(None), Some(None), Some(None)]);
    let of_subagents = of_subagents();
    assert!(of_subagents.iter().all(|request| section(request).is_none() && told(request).is_empty()));
    assert!(of_subagents.iter().all(|request| system(request) == system(&of_subagents[0])));
    terminal.close();
}

#[test]
fn the_dialog_shows_and_deletes_notes_also_while_memory_is_off() {
    let sandbox = Sandbox::new("notes-dialog", |_, request| match last(request) {
        "Save" => write(format!("{}/own.md", section(request).unwrap().1)),
        _ if messages(request).last().unwrap()["role"] == "tool" => text("Saved."),
        _ => echo(request),
    });
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.wait_for("Memory: on · no notes");
    switch(&mut terminal, false);
    terminal.wait_for("Memory: off  ");
    switch(&mut terminal, true);
    terminal.write("/memory\r");
    terminal.wait_for("› ● Memory is on");
    terminal.wait_for("No notes · ~/memory/work-");
    // Neither key does anything on the switch.
    terminal.write("\rx");
    terminal.write("\x1b[B");
    terminal.wait_for("›   No notes");
    assert!(terminal.has("enter view") && !terminal.has("delete"));
    terminal.write("\x1b");
    terminal.wait_until_gone("No notes");

    terminal.write("Save\r");
    terminal.wait_for("Saved.");
    terminal.wait_until_gone("Working");
    terminal.wait_for("Memory: on · 1 note ");
    // The model has not got a file that was added since, so the header does not name it.
    sandbox.write("work/AGENTS.md", "Be brief.");
    switch(&mut terminal, false);
    terminal.wait_for("Memory: off  ");
    switch(&mut terminal, true);
    terminal.wait_for("Memory: on · 1 note ");
    assert!(terminal.has("Skills: ") && !terminal.has("AGENTS.md"));
    std::fs::remove_file(sandbox.path("work/AGENTS.md")).unwrap();
    let folder = section(&sandbox.requests()[0]).unwrap().1.to_string();
    note(&folder, "kept", "kept");
    sandbox.write("work/target.md", "Stay.");
    symlink(sandbox.path("work/target.md"), Path::new(&folder).join("linked.md")).unwrap();

    terminal.write("/memory\r\x1b[B");
    terminal.wait_for("›   kept · kept");
    terminal.wait_for("enter view · x delete · esc close");
    terminal.write("\r");
    terminal.wait_for("File ~/memory/work-");
    terminal.wait_for("Text of kept.");
    terminal.write("\x1b");
    terminal.wait_for("›   kept · kept");
    terminal.write("\x1b[B");
    terminal.wait_for("›   linked · Stay");
    terminal.write("x");
    terminal.wait_for("Delete this note");
    terminal.wait_for("enter delete · esc cancel");
    terminal.write("\x1b");
    terminal.wait_for("›   linked · Stay");
    terminal.write("x");
    terminal.wait_for("Delete this note");
    terminal.write("\r");
    terminal.wait_for("›   own · Mine");
    terminal.wait_until_gone("linked");
    assert!(std::fs::symlink_metadata(Path::new(&folder).join("linked.md")).is_err() && sandbox.path("work/target.md").exists());

    // The model has written this one itself. It was the last one, so the cursor goes to the one before it.
    terminal.write("x");
    terminal.wait_for("Delete this note");
    terminal.write("\r");
    terminal.wait_for("›   kept · kept");
    terminal.wait_until_gone("own · Mine");
    terminal.write("\x1b");
    terminal.wait_until_gone("↑/↓ select");
    let all = on(&list(&folder, &["kept"]));
    assert_eq!(told(&send(&mut terminal, &sandbox, "one")), [&all]);

    // The model writes it again, so it knows a note that no list has had.
    terminal.write("Save\r");
    wait_until(&mut terminal.sai, || Path::new(&folder).join("own.md").exists());
    terminal.wait_until_gone("Working");
    delete_last(&mut terminal, "own");
    assert_eq!(told(&send(&mut terminal, &sandbox, "two")), [&all, &all]);
    assert_eq!(told(&send(&mut terminal, &sandbox, "three")).len(), 2);

    switch(&mut terminal, false);
    assert_eq!(sandbox.state()["memory_off"], true);
    terminal.write("/memory\r\x1b[B");
    terminal.wait_for("›   kept");
    terminal.write("x");
    terminal.wait_for("Delete this note");
    terminal.write("\r");
    terminal.wait_for("No notes · ~/memory/work-");
    terminal.write("\x1b");
    terminal.wait_until_gone("Memory is off");
    assert_eq!(told(&send(&mut terminal, &sandbox, "four")).last(), Some(&OFF));

    // The title counts only the notes.
    (10..21).for_each(|number| drop(note(&folder, &number.to_string(), "Many.")));
    terminal.write("/memory\r");
    terminal.wait_for("Memory · 11 ");
    terminal.close();
}
