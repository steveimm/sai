use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::mcp::MCP_SERVER;
#[cfg(debug_assertions)]
use crate::print::{AFTER_REJECTED, four_calls, four_results};
use crate::sandbox::{Reply, Sandbox, calls, last, messages, text, wait_until};
use crate::subagents::{act, started};

const COLUMNS: u16 = 80;
const ROWS: u16 = 24;

/// The interface of sai, seen from the side of the terminal.
pub struct Terminal {
    pub sai: Child,
    side: File,
    /// The characters of each row.
    screen: Vec<Vec<char>>,
    /// The row and the column of the cursor.
    cursor: (usize, usize),
}

impl Terminal {
    /// Starts sai when this text was already typed. If there is any, the answer about the colors comes as late as over a slow connection.
    pub fn start(mut command: Command, typed: &str) -> Self {
        let (mut ours, mut its) = (0, 0);
        let (ours, its) = unsafe {
            assert_eq!(libc::openpty(&mut ours, &mut its, null_mut(), null_mut(), null_mut()), 0);
            // sai must not have our side too, or the terminal stays open.
            libc::fcntl(ours, libc::F_SETFD, libc::FD_CLOEXEC);
            command.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY as _, 0);
                Ok(())
            });
            (File::from_raw_fd(ours), File::from_raw_fd(its))
        };
        command.stdin(its.try_clone().unwrap()).stdout(its.try_clone().unwrap()).stderr(its);
        let mut terminal = Self { sai: command.spawn().unwrap(), side: ours, screen: Vec::new(), cursor: (0, 0) };

        // The first frame has no rows.
        terminal.resize(COLUMNS, 0);
        terminal.write(typed);
        terminal.read_until("\x1b[c");
        if !typed.is_empty() {
            std::thread::sleep(Duration::from_millis(300));
        }
        terminal.write("\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\\x1b[?62c");
        terminal.read_until("\x1b[?1049h");
        terminal.resize(COLUMNS, ROWS);
        terminal
    }

    /// Changes the size of the window, which sai then draws again as a whole.
    pub fn resize(&mut self, columns: u16, rows: u16) {
        self.screen = vec![vec![' '; columns.into()]; rows.into()];
        let size = libc::winsize { ws_row: rows, ws_col: columns, ws_xpixel: 0, ws_ypixel: 0 };
        assert_eq!(unsafe { libc::ioctl(self.side.as_raw_fd(), libc::TIOCSWINSZ as _, &size) }, 0);
    }

    pub fn write(&mut self, keys: &str) {
        self.side.write_all(keys.as_bytes()).unwrap();
    }

    /// Clicks with the left button. Columns and rows count from 1.
    pub fn click(&mut self, column: u16, row: u16) {
        self.write(&format!("\x1b[<0;{column};{row}M\x1b[<0;{column};{row}m"));
    }

    /// The first cell of the last occurrence, because the transcript can name a key too.
    pub fn place_of(&mut self, text: &str) -> (u16, u16) {
        self.wait_for(text);
        let cells: Vec<char> = text.chars().collect();
        let find = |(row, line): (usize, &Vec<char>)| {
            let column = line.windows(cells.len()).rposition(|part| part == cells)?;
            Some((column as u16 + 1, row as u16 + 1))
        };
        self.screen.iter().enumerate().rev().find_map(find).unwrap()
    }

    pub fn click_text(&mut self, text: &str) {
        let (column, row) = self.place_of(text);
        self.click(column, row);
    }

    /// Waits until sai has written this text, or until a row that it has changed has it.
    /// sai skips each character that is already in its place.
    fn read_until(&mut self, text: &str) {
        self.read_while(text, |terminal, written| {
            let changed = terminal.show(written);
            !written.contains(text) && !changed.iter().any(|row| row.contains(text))
        });
    }

    /// Waits until this text is on the screen, which it can be already.
    pub fn wait_for(&mut self, text: &str) {
        self.read_while(text, |terminal, written| {
            terminal.show(written);
            !terminal.has(text)
        });
    }

    /// Waits until this text is no longer on the screen.
    pub fn wait_until_gone(&mut self, text: &str) {
        self.read_while(text, |terminal, written| {
            terminal.show(written);
            terminal.has(text)
        });
    }

    pub fn has(&self, text: &str) -> bool {
        self.rows().iter().any(|row| row.contains(text))
    }

    /// Waits until a question takes keys. Those that come at once are for something else, see `SETTLE` in src/tui/dialog.rs.
    pub fn let_question_settle(&self) {
        std::thread::sleep(Duration::from_millis(700));
    }

    /// Waits until the line below the input box starts with this text.
    fn wait_for_status(&mut self, text: &str) {
        self.read_while(text, |terminal, written| {
            terminal.show(written);
            !terminal.rows().last().unwrap().trim_start().starts_with(text)
        });
    }

    pub fn rows(&self) -> Vec<String> {
        self.screen.iter().map(|row| row.iter().collect()).collect()
    }

    /// Reads whole frames, because the next call would not understand the rest of one.
    fn read_while(&mut self, text: &str, is_missing: impl Fn(&mut Self, &str) -> bool) {
        let mut bytes = Vec::new();
        let mut buffer = [0; 4096];
        let started = Instant::now();
        loop {
            let written = String::from_utf8_lossy(&bytes).into_owned();
            let is_whole = written.matches("\x1b[?2026h").count() == written.matches("\x1b[?2026l").count();
            if is_whole && !is_missing(self, &written) {
                return;
            }
            // What changes by itself, such as the time of a running task, is drawn again and again, so there can always be something to read.
            assert!(started.elapsed() < Duration::from_secs(10), "No {text:?} in {written:?} on {:#?}", self.rows());
            let mut poll = libc::pollfd { fd: self.side.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            if unsafe { libc::poll(&mut poll, 1, 1000) } == 0 {
                continue;
            }
            let count = self.side.read(&mut buffer).unwrap_or(0);
            assert_ne!(count, 0, "sai has ended: {written}");
            bytes.extend_from_slice(&buffer[..count]);
        }
    }

    /// Puts what sai has written on the screen and returns the rows with it.
    fn show(&mut self, written: &str) -> Vec<String> {
        let mut changed = BTreeSet::new();
        let mut parts = written.split('\x1b');
        let start = parts.next().unwrap_or_default();
        for part in std::iter::once(format!("m{start}")).chain(parts.map(String::from)) {
            // Colors, titles and questions to the terminal move nothing.
            let end = part.find(|char: char| char.is_ascii_alphabetic() || char == '\x07').map_or(part.len(), |end| end + 1);
            let (code, text) = part.split_at(end);
            if let Some(place) = code.strip_prefix('[').and_then(|code| code.strip_suffix('H')) {
                let number = |text: Option<&str>| text.and_then(|text| text.parse::<usize>().ok()).unwrap_or(1) - 1;
                let mut numbers = place.split(';');
                self.cursor = (number(numbers.next()), number(numbers.next()));
            }
            for char in text.chars().filter(|char| !char.is_control()) {
                let (row, column) = self.cursor;
                if let Some(cell) = self.screen.get_mut(row).and_then(|row| row.get_mut(column)) {
                    *cell = char;
                    changed.insert(row);
                }
                self.cursor.1 += 1;
            }
        }
        changed.into_iter().map(|row| self.screen[row].iter().collect()).collect()
    }

    /// Whether sai still draws when nothing is typed and what was on its way has arrived.
    fn is_drawn_again(&mut self) -> bool {
        let started = Instant::now();
        let mut buffer = [0; 4096];
        loop {
            let is_settled = started.elapsed() > Duration::from_millis(700);
            let mut poll = libc::pollfd { fd: self.side.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            match unsafe { libc::poll(&mut poll, 1, 1200) } {
                0 => return false,
                _ if is_settled => return true,
                _ => drop(self.side.read(&mut buffer).unwrap()),
            }
        }
    }

    /// Closes the terminal and returns the exit code of sai, unless it goes on without one.
    pub fn close(mut self) -> Option<i32> {
        drop(self.side);
        for _ in 0..1000 {
            if let Some(status) = self.sai.try_wait().unwrap() {
                return status.code();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.sai.kill().unwrap();
        None
    }
}

#[test]
fn text_typed_during_the_start_is_in_the_input_box() {
    let sandbox = Sandbox::new("typed", |_, _| text("Understood."));
    // The last key before the answer is esc, which also starts the answer.
    // Neither enter nor tab sends a part of it.
    let mut terminal = Terminal::start(sandbox.command(&[]), "very\r\tearlt\x7fy\x1b");
    terminal.read_until("early");
    terminal.write(" and late\r");
    terminal.read_until("Understood.");
    assert_eq!(last(&sandbox.requests()[0]), "very\nearly and late");
    assert_eq!(terminal.close(), Some(129));
}

#[test]
fn text_typed_before_a_list_opens_is_its_filter() {
    let sandbox = Sandbox::new("filter", |_, _| text("Understood."));
    let mut terminal = Terminal::start(sandbox.command(&["--resume"]), "login");
    terminal.read_until("login");
    terminal.write("\x03hello\r");
    terminal.read_until("Understood.");
    assert_eq!(last(&sandbox.requests()[0]), "hello");
    terminal.close();
}

#[test]
fn a_draft_is_kept_when_the_terminal_closes_while_a_dialog_is_open() {
    let sandbox = Sandbox::new("closed", |_, _| text("Hello."));
    let mut terminal = Terminal::start(sandbox.command(&[]), "unfinished");
    terminal.read_until("unfinished");
    terminal.write("\x0c");
    terminal.read_until("Model");
    assert_eq!(terminal.close(), Some(129));
    assert!(std::fs::read_to_string(sandbox.path("home/history.jsonl")).unwrap().contains("unfinished"));
}

#[test]
fn the_status_line_starts_with_the_name_of_the_session() {
    let sandbox = Sandbox::new("name", |_, _| text("Hello."));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    for name in ["login page", "a name that is much too long for the status line"] {
        terminal.write(&format!("/rename {name}\r"));
        terminal.read_until(&format!(" {} · m · ", if name.len() > 30 { "a name that is much t…" } else { name }));
    }
    terminal.close();
}

#[test]
fn over_ssh_only_a_forwarded_display_has_the_clipboard_of_the_user() {
    let sandbox = Sandbox::new("ssh", |_, _| text("Hello."));
    let xclip = r#"#!/bin/sh
        case $DISPLAY in
            localhost:10.0) printf '\211PNG\r\n' ;;
            localhost:11.0) echo "Error: target image/png not available" >&2; exit 1 ;;
            *) echo "Error: Can't open display: $DISPLAY" >&2; exit 1 ;;
        esac"#;
    sandbox.program("xclip", xclip);
    // They would use the clipboard of the computer with sai.
    for program in ["wl-paste", "pngpaste"] {
        sandbox.program(program, "#!/bin/sh\nprintf 'GIF89a'\n");
    }
    let path = format!("{}:{}", sandbox.path("bin").display(), std::env::var("PATH").unwrap());
    for (display, shown) in [
        ("localhost:10.0", "[Image 1]"),
        ("localhost:11.0", "No image or text found"),
        ("localhost:12.0", "The forwarded display does not answer."),
        (":0", "Images need ssh -X or sai serve"),
    ] {
        let mut command = sandbox.command(&[]);
        command.env("PATH", &path).env("SSH_CONNECTION", "10.0.0.1 50000 10.0.0.2 22").env("DISPLAY", display);
        let mut terminal = Terminal::start(command, "");
        terminal.write("\x16");
        terminal.wait_for(shown);
        terminal.close();
    }
}

#[test]
fn text_is_still_bold_without_colors() {
    let sandbox = Sandbox::new("colors", |_, _| text("Hello."));
    let mut command = sandbox.command(&[]);
    command.env("NO_COLOR", "1");
    let mut terminal = Terminal::start(command, "");
    terminal.write("\x0c");
    terminal.read_until("\x1b[1mModel");
    terminal.close();
}

/// Lets the main agent start a subagent, which waits for a file, and shows this one.
fn view_subagent(sandbox: &Sandbox) -> Terminal {
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("Go\r");
    terminal.read_until("Started.");
    // The list has Main in row 22 and the subagent in row 23.
    terminal.click(6, 23);
    terminal.read_until("ctrl+x");
    terminal
}

/// What the main agent and the subagent do until the user writes something.
pub fn start_subagent(request: &Value) -> Reply {
    match last(request) {
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Find it" }))]),
        "<task>\nFind it\n</task>" => calls(&[("bash", json!({ "command": "until [ -e go ]; do sleep 0.05; done" }))]),
        content if content.starts_with("Started subagent") => text("Started."),
        content if content.contains("status=\"completed\"") => text("Bye."),
        _ => text("Done."),
    }
}

#[test]
fn an_agent_that_was_chosen_keeps_the_focus_and_gets_what_is_typed() {
    let sandbox = Sandbox::new("agents", |_, request| match last(request) {
        "xml is fine" => text("Understood."),
        _ => start_subagent(request),
    });
    let mut terminal = view_subagent(&sandbox);
    terminal.wait_for("show keys and commands");
    // Without the focus on the list, this key would bring back the last prompt.
    terminal.write("\x1b[A");
    terminal.read_until("enter");
    terminal.write("\x1b[B\r");
    terminal.read_until("ctrl+x");
    // The first letter is not the key that stops the subagent, and none is lost.
    terminal.write("xml is fine");
    terminal.read_until("back to Main");
    terminal.write("\r");
    terminal.read_until("steering xml is fine");
    sandbox.write("work/go", "");
    terminal.read_until("Understood.");
    terminal.wait_for("Find it");
    terminal.write("\x1b");
    terminal.read_until("Bye.");

    let requests = sandbox.requests();
    let [request] = requests.iter().filter(|request| last(request) == "xml is fine").collect::<Vec<_>>()[..] else {
        panic!("it is sent once")
    };
    assert_eq!(messages(request)[1]["content"], "<task>\nFind it\n</task>");
    terminal.close();
}

#[test]
fn tab_sends_a_follow_up_that_waits_until_the_agent_is_done() {
    let sandbox = Sandbox::new("follow-up", |_, request| match last(request) {
        "Go" => calls(&[("bash", json!({ "command": "until [ -e go ]; do sleep 0.05; done" }))]),
        content => text(&format!("Answer to {content}.")),
    });
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    // Nothing runs, so it is sent at once.
    terminal.write("Go\t");
    terminal.wait_for("Elapsed");
    // A double press switches nothing.
    terminal.write("one\t\t");
    terminal.wait_for("follow-up one");
    terminal.write("two\t");
    terminal.wait_for("follow-up two");
    assert!(terminal.has("follow-up one"));
    terminal.write("now\r");
    terminal.wait_for("steering now");
    terminal.wait_for("tab follow up");
    // All become follow-ups and then steering messages, and those that come later have a delivery of their own.
    terminal.write("\t");
    terminal.wait_for("follow-up now");
    terminal.write("\t");
    terminal.wait_for("steering two");
    terminal.write("three\t");
    terminal.wait_for("… 1 more");
    // They return in the order in which they would be sent.
    terminal.write("\x1b[1;3A");
    terminal.wait_for("› now");
    terminal.wait_for("  three");
    terminal.write("\x03last\t");
    terminal.wait_for("follow-up last");
    terminal.write("first\r");
    terminal.wait_for("steering first");

    // What is no message stays in the input box.
    terminal.write("!touch wrong\t\t");
    terminal.write("\x03/compact now\t\t");
    terminal.wait_for("› /compact now");
    sandbox.write("work/go", "");
    terminal.wait_for("Answer to last.");
    let asked: Vec<String> = sandbox.requests().iter().map(|request| last(request).to_string()).collect();
    assert_eq!(asked, ["Go", "first", "last"]);
    assert!(!sandbox.path("work/wrong").exists());
    terminal.close();
}

/// Answers a recap once it is allowed to, and says how many there were before it.
fn recap(request: &Value, can_answer: &AtomicBool, count: &AtomicUsize) -> Option<Reply> {
    if !last(request).contains("Recap the conversation above") {
        return None;
    }
    let number = count.fetch_add(1, Ordering::Relaxed);
    while !can_answer.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(10));
    }
    Some(text(&format!("Recap number {number}.")))
}

#[test]
fn a_recap_and_the_agent_do_not_wait_for_each_other() {
    let (can_answer, count) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let (answers, counted) = (can_answer.clone(), count.clone());
    let sandbox = Sandbox::new("recap", move |_, request| {
        recap(request, &answers, &counted).unwrap_or_else(|| match last(request) {
            "Go" => calls(&[("bash", json!({ "command": "until [ -e go ]; do sleep 0.05; done; echo built" }))]),
            "Again" => calls(&[("bash", json!({ "command": "sleep 300" }))]),
            "Hello" => text("Welcome."),
            _ => text("Finished."),
        })
    });
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/recap\r");
    terminal.wait_for("✗ There is nothing to summarize yet.");
    terminal.write("Go\r");
    terminal.wait_for("Elapsed");
    terminal.write("/recap\r");
    terminal.wait_for("Making a recap");
    let row = |terminal: &Terminal, text: &str| terminal.rows().into_iter().find(|row| row.contains(text)).unwrap();
    assert!(row(&terminal, "Working").contains("esc interrupt") && !row(&terminal, "Making").contains("esc"));
    terminal.write("/recap\r");
    terminal.wait_for("A recap is already being made.");

    // The call and the answer after it come while the server still works on the recap.
    wait_until(&mut terminal.sai, || count.load(Ordering::Relaxed) == 1);
    sandbox.write("work/go", "");
    terminal.wait_for("Finished.");
    terminal.wait_until_gone("Working");
    assert!(row(&terminal, "Making").contains("esc interrupt"));
    can_answer.store(true, Ordering::Relaxed);
    terminal.wait_for("Recap: Recap number 0.");
    terminal.wait_until_gone("Making a recap");

    let requests = sandbox.requests();
    let [_, asked, next] = &requests[..] else { panic!("{requests:#?}") };
    let (asked, next) = (messages(asked), messages(next));
    assert_eq!((&asked[..3], asked.len(), next.len()), (&next[..3], 5, 4));
    assert!(asked[3]["content"].as_str().unwrap().contains("not here yet") && next[3]["content"].as_str().unwrap().contains("built"));
    assert_eq!(asked[3]["tool_call_id"], next[3]["tool_call_id"]);

    // The first esc is for the agent, and the second one for the recap.
    can_answer.store(false, Ordering::Relaxed);
    terminal.write("Again\r");
    terminal.wait_for("Elapsed");
    terminal.write("/recap\r");
    terminal.wait_for("Making a recap");
    wait_until(&mut terminal.sai, || count.load(Ordering::Relaxed) == 2);
    terminal.write("\x1b");
    terminal.wait_for("Interrupted after");
    terminal.wait_until_gone("Working");
    assert!(row(&terminal, "Making").contains("esc interrupt"));
    terminal.write("\x1b");
    terminal.wait_until_gone("Making a recap");

    // Leaving ends the next one, which gets to no other session.
    terminal.write("/recap\r");
    terminal.wait_for("Making a recap");
    wait_until(&mut terminal.sai, || count.load(Ordering::Relaxed) == 3);
    terminal.write("/new\rHello\r");
    terminal.wait_for("Welcome.");
    can_answer.store(true, Ordering::Relaxed);
    assert!(!terminal.has("Making a recap") && !terminal.has("Recap number"));
    terminal.close();
    let sessions = std::fs::read_dir(sandbox.path("home/sessions")).unwrap();
    let texts = sessions.map(|folder| std::fs::read_to_string(folder.unwrap().path().join("session.jsonl")).unwrap());
    let mut recaps: Vec<usize> = texts.map(|text| text.matches(r#""type":"recap""#).count()).collect();
    recaps.sort();
    assert_eq!(recaps, [0, 1]);
    // Those that were stopped count too.
    assert_eq!(sandbox.usage().len(), sandbox.requests().len());
}

#[test]
fn a_recap_is_only_shown_in_the_branch_that_it_is_about() {
    let (can_answer, count) = (Arc::new(AtomicBool::new(false)), AtomicUsize::new(0));
    let answers = can_answer.clone();
    let sandbox = Sandbox::new("recap-branch", move |_, request| {
        recap(request, &answers, &count).unwrap_or_else(|| text(&format!("Answer to {}.", last(request))))
    });
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    for prompt in ["one", "two"] {
        terminal.write(&format!("{prompt}\r"));
        terminal.wait_for(&format!("Answer to {prompt}."));
    }
    terminal.write("/recap\r");
    terminal.wait_for("Making a recap");
    // From the last answer to the prompt before it.
    terminal.write("/tree\r");
    terminal.wait_for("Continue from a message");
    terminal.write("\x1b[A\r");
    terminal.wait_until_gone("Answer to two.");
    can_answer.store(true, Ordering::Relaxed);
    terminal.wait_until_gone("Making a recap");
    assert!(!terminal.has("Recap number"));
    terminal.write("\x03three\r");
    terminal.wait_for("Answer to three.");
    assert!(!sandbox.requests().last().unwrap().to_string().contains("Recap number"));

    terminal.write("/tree\r");
    terminal.wait_for("Continue from a message");
    terminal.write("Answer to two\r");
    terminal.wait_for("Recap: Recap number 0.");
    assert!(terminal.has("Answer to two.") && !terminal.has("Answer to three."));
    terminal.close();
}

#[test]
fn tab_sends_nothing_behind_a_question() {
    let sandbox = Sandbox::new("no-tab", |_, request| match last(request) {
        "Go" => calls(&[("bash", json!({ "command": "echo done" }))]),
        content if content.contains("done") => text("Ready."),
        _ => text("Understood."),
    });
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/permissions manual\r");
    terminal.wait_for("manual mode");
    terminal.write("Go\r");
    terminal.wait_for("Waiting for approval");
    terminal.let_question_settle();
    // A message that was sent would return in a line of its own, before the rest.
    terminal.write("half\t\t of it");
    terminal.let_question_settle();
    terminal.write("\x03");
    terminal.wait_for("Interrupted after");
    terminal.wait_for("› half of it");
    assert_eq!(sandbox.requests().len(), 1);
    terminal.write("\t");
    terminal.wait_for("Understood.");
    assert_eq!(last(&sandbox.requests()[1]), "half of it");
    terminal.close();
}

/// Only a debug build can wait for less than 30 seconds.
#[cfg(debug_assertions)]
#[test]
fn a_flagged_call_that_nobody_answers_is_rejected_and_the_run_goes_on() {
    let sandbox = Sandbox::new("no-answer", |_, request| match last(request) {
        content if content.ends_with("Decide about pending_call.") => {
            let is_safe = !content.rsplit("pending_call\"").next().unwrap().contains("risky");
            text(&json!({ "allow": is_safe, "reason": "It deletes the backups" }).to_string())
        }
        "Go" => calls(&[("bash", json!({ "command": "touch risky" }))]),
        content if content.starts_with("Not run") => calls(&[("bash", json!({ "command": "touch other" }))]),
        _ => text("The backups are left."),
    });
    sandbox.choose(&json!({ "permissions": "auto" }));
    let mut command = sandbox.command(&[]);
    command.env("SAI_TEST_ANSWER_SECONDS", "3");
    let mut terminal = Terminal::start(command, "");
    terminal.write("Go\r");
    terminal.wait_for("  Reject · in ");
    terminal.wait_for("flagged by classifier, rejected, no answer in 3s");
    terminal.wait_for("The backups are left.");
    terminal.wait_until_gone("Working");
    assert!(!sandbox.path("work/risky").exists() && sandbox.path("work/other").exists());
    assert!(!terminal.is_drawn_again());
    terminal.close();

    let requests = sandbox.requests();
    let [_, _, told, check, _] = &requests[..] else { panic!("{requests:#?}") };
    let result = "Not run: this call needs approval, and the user did not answer within 3 seconds. \
                  Auto mode flagged this call: It deletes the backups\n";
    assert!(last(told).starts_with(result), "{}", last(told));
    assert!(last(check).contains("\"outcome\": \"rejected\""), "{}", last(check));
}

#[cfg(debug_assertions)]
#[test]
fn after_a_call_that_nobody_answers_the_later_ones_neither_ask_nor_run() {
    let sandbox = Sandbox::new("no-answer-later", |_, request| four_calls(request));
    sandbox.choose(&json!({ "permissions": "auto" }));
    let mut command = sandbox.command(&[]);
    command.env("SAI_TEST_ANSWER_SECONDS", "2");
    let mut terminal = Terminal::start(command, "");
    terminal.write("Go\r");
    terminal.wait_for("Finished.");
    let notes = |text: &str| terminal.rows().iter().filter(|row| row.contains(text)).count();
    assert_eq!((notes("no answer in 2s"), notes("╰ not run, an earlier call was rejected")), (1, 2), "{:#?}", terminal.rows());
    terminal.close();
    let results = four_results(&sandbox);
    assert!(results[0].contains("did not answer within 2 seconds") && !results[2].starts_with("Not run"), "{results:?}");
    assert_eq!([&results[1], &results[3]], [AFTER_REJECTED; 2]);
}

#[test]
fn a_follow_up_goes_to_the_subagent_on_screen() {
    let sandbox = Sandbox::new("subagent-follow-up", |_, request| match last(request) {
        content if content.starts_with("Look") => text(&format!("Answer to {content}.")),
        _ => start_subagent(request),
    });
    let mut terminal = view_subagent(&sandbox);
    terminal.write("Look twice");
    terminal.wait_for("› Look twice");
    // The cursor is in the list, so tab only goes back to the input box.
    terminal.write("\x1b[B");
    terminal.wait_for("ctrl+x");
    terminal.write("\t");
    terminal.wait_for("back to Main");
    terminal.wait_for("› Look twice");
    terminal.write("\t");
    terminal.wait_for("follow-up Look twice");
    terminal.write("Look now\r");
    terminal.wait_for("steering Look now");
    sandbox.write("work/go", "");
    terminal.wait_for("Answer to Look twice.");
    terminal.write("\x1b");
    terminal.wait_for("Bye.");

    let requests = sandbox.requests();
    let asked = requests.iter().map(last).filter(|content| content.starts_with("Look")).collect::<Vec<_>>();
    assert_eq!(asked, ["Look now", "Look twice"]);
    // The main agent gets one answer, after both.
    assert_eq!(requests.iter().filter(|request| last(request).contains("<subagent")).count(), 1);
    terminal.close();
}

#[test]
fn tab_asks_in_the_side_chat_like_enter() {
    let sandbox = Sandbox::new("side-tab", |_, _| text("Because."));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/btw\r");
    terminal.wait_for("Ask a side question");
    terminal.write("/model x\t");
    terminal.wait_for("› /model x");
    terminal.write("\x03Why?\t");
    terminal.wait_for("Because.");
    assert_eq!(sandbox.requests().len(), 1);
    assert!(last(&sandbox.requests()[0]).ends_with("Why?"));
    terminal.close();
}

#[test]
fn a_task_that_a_running_subagent_has_not_read_waits_above_the_input_box() {
    let sandbox = Sandbox::new("steering", |_, request| match last(request) {
        "Correct it" => {
            let (tool, mut arguments) = act("resume", started(request));
            arguments["task"] = json!("Only in src");
            calls(&[(tool, arguments)])
        }
        content if content.ends_with("Only in src\n</task>") => text("Nothing there."),
        content if content.contains("after its current calls") => text("Corrected."),
        _ => start_subagent(request),
    });
    let mut terminal = view_subagent(&sandbox);
    // From the list to the input box, and then to the main agent.
    terminal.write("\x1b");
    terminal.wait_for("back to Main");
    terminal.write("\x1b");
    terminal.wait_for("Started.");
    terminal.write("Correct it\r");
    terminal.read_until("Corrected.");
    terminal.wait_for("✓ subagent resume Look");
    // At another place than the click before, or it could count as a double click.
    terminal.click(8, 23);
    terminal.wait_for("From Main Only in src");
    sandbox.write("work/go", "");
    terminal.wait_for("Nothing there.");
    terminal.wait_for("› Only in src");
    assert!(!terminal.has("From Main Only"));
    terminal.close();
}

#[test]
fn the_effort_and_a_pause_are_for_the_subagent_on_screen() {
    let sandbox = Sandbox::new("shown", |_, request| match last(request) {
        content if content.ends_with("Count them") => text("There are 3."),
        _ => start_subagent(request),
    });
    sandbox.configure("effort = [\"low\", \"high\"]");
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    sandbox.write("home/config.toml", &format!("effort = \"low\"\n{config}"));
    let mut terminal = view_subagent(&sandbox);
    terminal.write("\x1b[Z");
    terminal.wait_for_status("m high · ");
    terminal.write("\x03");
    terminal.read_until("paused");
    // The view stays, so this goes to the subagent, which goes on.
    terminal.write("Count them\r");
    terminal.read_until("There are 3.");
    terminal.write("\x1b");
    terminal.read_until("Bye.");
    terminal.wait_for_status("m low · ");

    let requests = sandbox.requests();
    let efforts = |text: &str| {
        let matching = requests.iter().filter(|request| last(request).contains(text));
        matching.map(|request| request["reasoning_effort"].as_str().unwrap()).collect::<Vec<_>>()
    };
    assert_eq!((efforts("Find it"), efforts("Count them")), (vec!["low"], vec!["high"]));
    assert_eq!(efforts("status=\"completed\""), ["low"]);
    let told = |request: &Value| request.to_string().contains("The user paused the subagent");
    assert!(told(requests.last().unwrap()));
    // The next session does not start with it.
    assert!(!std::fs::read_to_string(sandbox.path("home/state.json")).unwrap_or_default().contains("high"));
    terminal.close();
}

#[test]
fn changed_variables_of_the_config_need_a_restart() {
    let sandbox = Sandbox::new("reload-variables", |_, _| text("Hello."));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    sandbox.write("home/config.toml", &format!("{config}[env]\nSAI_TEST = \"a\"\n"));
    let warning = "■ Restart sai to apply the changes of [env]";
    // It still needs one after the first time.
    for _ in 0..2 {
        terminal.write("/reload\r");
        terminal.wait_for(warning);
        terminal.write("/new\r");
        terminal.wait_until_gone(warning);
    }
    // The change is taken back.
    sandbox.write("home/config.toml", &config);
    terminal.write("/reload\rHi\r");
    terminal.wait_for("Hello.");
    assert!(!terminal.has(warning));
    terminal.close();
}

#[test]
fn a_subagent_on_screen_has_the_new_config_and_the_skills_of_its_folder() {
    let sandbox = Sandbox::new("folder", |_, request| match last(request) {
        content if content.ends_with("Now") => text("It is near."),
        _ => start_subagent(request),
    });
    std::fs::create_dir_all(sandbox.path("work/.sai/skills/near")).unwrap();
    sandbox.write("work/.sai/skills/near/SKILL.md", "---\nname: near\ndescription: Looks near.\n---\nLook near.");
    std::fs::create_dir(sandbox.path("other")).unwrap();
    let mut terminal = view_subagent(&sandbox);
    terminal.write("Look again\r");
    terminal.read_until("steering Look again");
    sandbox.write("work/go", "");
    terminal.wait_for("Done.");
    terminal.write("\x1b");
    terminal.wait_for("Bye.");
    terminal.write("/cd ../other\r");
    terminal.wait_for_status("m · ");
    terminal.write("/agents\r");
    terminal.read_until("completed");
    terminal.write("\r");
    terminal.wait_for("back to Main");
    // Only the main agent has memory.
    terminal.write("\x1b[5~\x1b[5~");
    terminal.wait_for("Skills: ");
    assert!(!terminal.has("Memory: "));

    sandbox.configure("effort = [\"low\", \"high\"]");
    terminal.write("/reload\r");
    terminal.read_until("Reloaded");
    terminal.write("/effort high\r");
    terminal.wait_for_status("m high · ");
    terminal.write("/skill:near Now\r");
    terminal.wait_for("It is near.");

    let requests = sandbox.requests();
    let request = requests.iter().find(|request| last(request).ends_with("Now")).unwrap();
    assert!(last(request).contains("Look near."));
    assert_eq!(request["reasoning_effort"], "high");
    terminal.close();
}

/// Whether the main agent has the answer of the subagent and heard that its folder is gone, which can have come with an earlier message.
fn knows_new_folder(request: &Value) -> bool {
    let has_note = |message: &Value| message["content"].as_str().is_some_and(|text| text.contains(" no longer exists.\n</sai>"));
    last(request).contains("It is here.") && messages(request).iter().any(has_note)
}

#[test]
fn a_subagent_on_screen_shows_its_folder_and_where_it_goes_on_when_that_is_gone() {
    let sandbox = Sandbox::new("gone-folder", |_, request| match last(request) {
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Find it", "cwd": "../tree" }))]),
        content if content.ends_with("Again") => text("It is here."),
        _ => start_subagent(request),
    });
    std::fs::create_dir(sandbox.path("tree")).unwrap();
    sandbox.write("work/near.txt", "");
    sandbox.write("tree/near.txt", "");
    let mut terminal = view_subagent(&sandbox);
    terminal.wait_for("/tree · ");
    // The command would run in the folder of the main agent, which has a file with the same name.
    terminal.write("!cat @nea");
    terminal.wait_for("near.txt");
    terminal.write("\r");
    terminal.wait_for("/tree/near.txt");
    terminal.write("\x03");
    sandbox.write("tree/go", "");
    terminal.wait_for("Done.");

    std::fs::remove_dir_all(sandbox.path("tree")).unwrap();
    terminal.write("Again\r");
    terminal.wait_for("It is here.");
    terminal.wait_for("/work · ");
    terminal.write("@nea");
    terminal.wait_for("near.txt");
    // The main agent has sent nothing, but it has to know where the changes are.
    wait_until(&mut terminal.sai, || sandbox.requests().iter().any(knows_new_folder));
    terminal.close();
}

#[test]
fn a_subagent_that_loses_its_folder_before_its_turn_leaves_the_list_of_files_open() {
    for is_on_screen in [false, true] {
        let sandbox = Sandbox::new(&format!("lost-turn-{is_on_screen}"), |_, request| match last(request) {
            "Go" => calls(&[
                ("subagent", json!({ "action": "start", "title": "First", "task": "Find it" })),
                ("subagent", json!({ "action": "start", "title": "Second", "task": "Look", "cwd": "../tree" })),
            ]),
            content if content.ends_with("<task>\nLook\n</task>") => text("It is here."),
            _ => start_subagent(request),
        });
        let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
        sandbox.write("home/config.toml", &format!("max_subagents = 1\n{config}"));
        std::fs::create_dir(sandbox.path("tree")).unwrap();
        sandbox.write("work/near.txt", "");
        sandbox.write("tree/near.txt", "");
        let mut terminal = Terminal::start(sandbox.command(&[]), "");
        terminal.write("Go\r");
        terminal.wait_for("Second · m · queued");
        if is_on_screen {
            terminal.click(6, 23);
            terminal.wait_for("/tree · ");
        }
        terminal.write("@nea");
        terminal.wait_for("› near.txt");
        std::fs::remove_dir_all(sandbox.path("tree")).unwrap();
        sandbox.write("work/go", "");
        wait_until(&mut terminal.sai, || sandbox.requests().iter().any(knows_new_folder));
        terminal.wait_for(if is_on_screen { "It is here." } else { "completed Second" });
        terminal.wait_for("› near.txt");
        // Enter takes the file from the list and sends nothing.
        terminal.write("\ris it");
        terminal.wait_for("› near.txt is it");
        assert!(sandbox.requests().iter().all(|request| !last(request).contains("@nea")));
        terminal.close();
    }
}

#[test]
fn a_message_that_a_stopped_subagent_has_not_read_returns_to_the_input_box() {
    let sandbox = Sandbox::new("unread", |_, request| start_subagent(request));
    let mut terminal = view_subagent(&sandbox);
    terminal.write("Look in b.txt\r");
    terminal.read_until("steering Look in b.txt");
    terminal.write("\x1b[B");
    terminal.read_until("ctrl+x");
    terminal.write("\x18");
    terminal.read_until("› Look in b.txt");
    assert!(sandbox.requests().iter().all(|request| !request.to_string().contains("b.txt")));
    terminal.close();
}

#[test]
fn a_paused_subagent_is_there_after_a_restart_and_gets_what_the_user_writes() {
    let sandbox = Sandbox::new("restart", |_, request| match last(request) {
        content if content.ends_with("Count them") => text("There are 3."),
        _ => start_subagent(request),
    });
    sandbox.configure("effort = [\"low\", \"high\"]");
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    sandbox.write("home/config.toml", &format!("effort = \"low\"\n{config}"));
    let mut terminal = view_subagent(&sandbox);
    terminal.write("\x03");
    terminal.wait_for("· paused");
    // Its choice changes also while it does not run.
    terminal.write("\x1b[Z");
    terminal.wait_for("Look · m high · paused");
    terminal.close();

    let mut terminal = Terminal::start(sandbox.command(&["--continue"]), "");
    terminal.wait_for("Look · m high · paused");
    // Nothing ends with this session, so sai asks nothing. The other one is opened in the same process.
    terminal.write("/new\r");
    terminal.wait_until_gone("paused");
    let folder = sandbox.session_file().parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
    terminal.write(&format!("/resume {}\r", folder.rsplit_once('_').unwrap().1));
    terminal.read_until("Look · m high · paused");
    terminal.click(6, 23);
    terminal.wait_for("From Main");
    terminal.wait_for("Find it");
    terminal.write("Count them\r");
    terminal.wait_for("There are 3.");
    terminal.write("\x1b");
    terminal.wait_for("Bye.");
    terminal.write("/agents\r");
    terminal.wait_for("Look · m high · completed");
    terminal.close();

    let requests = sandbox.requests();
    let resumed = requests.iter().find(|request| last(request).ends_with("Count them")).unwrap();
    let [_, task, call, result, _] = messages(resumed) else { panic!("{resumed}") };
    assert_eq!((&task["content"], &call["tool_calls"][0]["id"]), (&json!("<task>\nFind it\n</task>"), &result["tool_call_id"]));
    assert_eq!(resumed["reasoning_effort"], "high");
    assert!(last(requests.last().unwrap()).contains("status=\"completed\">\nThere are 3."));
    // Nothing was lost, so there is nothing to say.
    sandbox.answer(&["-c", "-p", "More?"]);
    assert_eq!(last(sandbox.requests().last().unwrap()), "More?");
}

#[test]
fn after_a_crash_the_main_agent_hears_once_of_a_subagent_that_only_the_user_had_written_to() {
    let sandbox = Sandbox::new("only-user", |_, request| match last(request) {
        "Look again" => calls(&[("bash", json!({ "command": "touch again; exec sleep 5" }))]),
        _ => start_subagent(request),
    });
    sandbox.write("work/go", "");
    assert_eq!(sandbox.answer(&["-p", "Go"]), "Bye.");

    let mut terminal = Terminal::start(sandbox.command(&["--continue"]), "");
    terminal.write("/agents\r");
    terminal.read_until("completed");
    terminal.write("\r");
    terminal.wait_for("back to Main");
    terminal.write("Look again\r");
    wait_until(&mut terminal.sai, || sandbox.path("work/again").exists());
    terminal.write("And there\r");
    terminal.wait_for("steering And there");
    terminal.sai.kill().unwrap();
    terminal.close();
    for prompt in ["Hello?", "More?"] {
        sandbox.answer(&["-c", "-p", prompt]);
    }

    let requests = sandbox.requests();
    let [.., hello, more] = &requests[..] else { panic!("{}", requests.len()) };
    let told = last(hello);
    let names_it = told.contains(": Look\nOne that was working may not have read");
    assert!(told.starts_with("<sai>\nThe session was opened again.") && names_it, "{told}");
    assert_eq!(last(more), "More?");
}

#[test]
fn the_number_of_subagents_that_run_at_once_changes_while_they_run() {
    let sandbox = Sandbox::new("at-once", |_, request| {
        let start = |name: &str| ("subagent", json!({ "action": "start", "title": name, "task": format!("Wait for {name}") }));
        let content = last(request);
        let task = content.strip_prefix("<task>\nWait for ").and_then(|rest| rest.strip_suffix("\n</task>"));
        match content {
            "Go" => calls(&[start("one"), start("two"), start("three")]),
            _ if task.is_some() => calls(&[("bash", json!({ "command": format!("until [ -e {} ]; do sleep 0.05; done", task.unwrap()) }))]),
            _ if content.starts_with("Started subagent") => text("Started."),
            _ if content.contains("three") => text("Bye."),
            _ => text("Noted."),
        }
    });
    let has_started = |name: &str| sandbox.requests().iter().any(|request| last(request).contains(&format!("Wait for {name}")));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/agents\r");
    terminal.read_until("+/- max 4");
    let config = std::fs::read_to_string(sandbox.path("home/config.toml")).unwrap();
    sandbox.write("home/config.toml", &format!("max_subagents = 1\n{config}"));
    terminal.write("\x03/reload\r");
    terminal.read_until("Reloaded");
    terminal.write("Go\r");
    terminal.read_until("Started.");
    terminal.write("/agents\r");
    terminal.read_until("+/- max 1");
    // It stays at one, which is still the number of the config and no choice of the user.
    terminal.write("-\x03");
    terminal.read_until("Main");
    assert!(has_started("one") && !has_started("two") && sandbox.state()["max_subagents"].is_null());

    terminal.write("/agents\r+");
    terminal.read_until("+/- max 2");
    wait_until(&mut terminal.sai, || has_started("two"));
    // All hints of a subagent that runs fit into a narrow window.
    terminal.resize(60, 24);
    terminal.read_until("x stop · +/- max 2 · esc close");
    terminal.write("-");
    terminal.read_until("+/- max 1");
    assert_eq!(sandbox.state()["max_subagents"], 1);

    // Both still run, so the end of the first one leaves no room.
    sandbox.write("work/one", "");
    terminal.read_until("one · m · completed");
    assert!(!has_started("three"));
    sandbox.write("work/two", "");
    terminal.read_until("two · m · completed");
    wait_until(&mut terminal.sai, || has_started("three"));
    sandbox.write("work/three", "");
    terminal.read_until("three · m · completed");
    terminal.close();
}

#[test]
fn a_subagent_shows_its_context_once_the_server_has_counted_it() {
    let can_answer = Arc::new(AtomicBool::new(false));
    let answers = can_answer.clone();
    let sandbox = Sandbox::new("context", move |_, request| match last(request) {
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Find it" }))]),
        "<task>\nFind it\n</task>" => {
            while !answers.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let call = json!({ "id": "a", "function": { "name": "bash", "arguments": "{\"command\": \"sleep 300\"}" } });
            let usage = json!({ "prompt_tokens": 11_980, "completion_tokens": 20 });
            let choice = json!({ "message": { "tool_calls": [call] }, "finish_reason": "tool_calls" });
            Reply::Raw("application/json", json!({ "choices": [choice], "usage": usage }).to_string())
        }
        _ => text("Started."),
    });
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("Go\r");
    terminal.read_until("Look · m · running ");
    let row = |terminal: &Terminal| terminal.screen[22].iter().collect::<String>();
    assert!(row(&terminal).trim_end().ends_with('s'), "{}", row(&terminal));

    // Its first command still runs.
    can_answer.store(true, Ordering::Relaxed);
    terminal.read_until("s · 12k");
    assert!(row(&terminal).trim_end().ends_with("s · 12k"), "{}", row(&terminal));
    terminal.close();
}

#[test]
fn keys_pin_the_message_before_and_after() {
    let sandbox = Sandbox::new("pin-keys", |_, request| match last(request) {
        "Go" => calls(&[("bg_process", json!({ "action": "start", "command": "sleep 300" }))]),
        content if messages(request).last().unwrap()["role"] == "tool" => text(&format!("It runs: {}", content.len())),
        content => text(&format!("Answer to {content}.")),
    });
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    // The panel needs a wide window.
    terminal.resize(120, ROWS);
    for message in ["one", "two"] {
        terminal.write(&format!("{message}\r"));
        terminal.wait_for(&format!("Answer to {message}."));
    }

    let up = "\x1b[1;2A";
    let down = "\x1b[1;2B";
    // The first row with text below the title.
    let pinned = |terminal: &Terminal| -> Option<String> {
        let rows = terminal.rows();
        let start = rows[0].find("Pinned").map(|at| rows[0][..at].chars().count())?;
        rows[1..].iter().map(|row| row.chars().skip(start).collect::<String>().trim().to_string()).find(|row| !row.is_empty())
    };
    let wait = |terminal: &mut Terminal, message: Option<&str>| {
        terminal.read_while(message.unwrap_or("nothing"), |terminal, written| {
            terminal.show(written);
            pinned(terminal).as_deref() != message
        });
    };
    terminal.write(&format!("{up}/pin\r"));
    terminal.wait_for("Pin a message");
    terminal.write("\r");
    wait(&mut terminal, Some("• Answer to two."));
    assert!(terminal.has("shift+↑/↓ browse · ctrl+d close"));
    // Also with a draft, and it stops at the ends.
    terminal.write("draft");
    for (key, message) in [(up, "› two"), (up, "• Answer to one."), (up, "› one"), (up, "› one"), (down, "• Answer to one.")] {
        terminal.write(key);
        wait(&mut terminal, Some(message));
    }
    // Also while a row below the input box is selected.
    terminal.write("\x15Go\r");
    terminal.wait_for("It runs: ");
    terminal.write("\x1b[B");
    for (key, message) in [(up, "› one"), (down, "• Answer to one."), (down, "› two")] {
        terminal.write(key);
        wait(&mut terminal, Some(message));
    }
    terminal.write("\x1b");
    terminal.wait_until_gone("enter open");
    terminal.write("\x04");
    wait(&mut terminal, None);
    terminal.write(&format!("{down}three\r"));
    terminal.wait_for("Answer to three.");
    assert_eq!(pinned(&terminal), None);
    terminal.close();
}

#[test]
fn a_stopped_task_moves_below_running_tasks_and_keeps_the_cursor() {
    let sandbox = Sandbox::new("task-sections", |_, request| match last(request) {
        "Go" => calls(&[
            ("bg_process", json!({ "action": "start", "command": "sleep 60", "label": "First build" })),
            ("bg_process", json!({ "action": "start", "command": "sleep 61", "label": "Second build" })),
            ("bg_watch", json!({ "action": "create", "mode": "interval", "interval_seconds": 600, "instruction": "Check builds" })),
        ]),
        _ => text("Started."),
    });
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("Go\r");
    terminal.wait_for("Started.");
    terminal.write("/bg\r");
    terminal.wait_for("› ● First build");
    terminal.write("x");
    terminal.wait_for("› ■ First build");
    let rows = terminal.rows();
    let at = |label: &str| rows.iter().rposition(|row| row.contains(label)).unwrap_or_else(|| panic!("{label} in {rows:#?}"));
    let places = ["Running", "● Second build", "● Check builds", "Finished", "› ■ First build"].map(at);
    assert!(places.is_sorted(), "{rows:#?}");
    terminal.write("\x1b[A");
    terminal.wait_for("› ● Check builds");
    terminal.write("\x1b[B\r");
    terminal.wait_for("sleep 60");
    terminal.close();
}

#[test]
fn a_click_opens_background_tasks_and_what_a_dialog_lists() {
    let sandbox = Sandbox::new("clicks", |_, request| match last(request) {
        "Go" => calls(&[
            ("bg_process", json!({ "action": "start", "command": "sleep 60" })),
            ("bg_process", json!({ "action": "start", "command": "sleep 61", "instruction": "Read it" })),
        ]),
        _ => text("Started."),
    });
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("Go\r");
    terminal.read_until("Started.");
    terminal.click(50, 24);
    terminal.read_until("Background tasks");
    // The frame, the title and the hints are not items, and the footer is behind the dialog. None of them opens the first task.
    for row in [16, 17, 18, 21, 22, 23, 24] {
        terminal.click(50, row);
    }
    // Only the second task has an instruction.
    terminal.click(10, 20);
    terminal.read_until("Instruction");
    terminal.write("x");
    terminal.read_until("stopped");
    terminal.close();
}

/// Writes a skill for the user.
fn write_skill(sandbox: &Sandbox, name: &str) {
    std::fs::create_dir_all(sandbox.path(&format!("home/skills/{name}"))).unwrap();
    sandbox.write(&format!("home/skills/{name}/SKILL.md"), &format!("---\ndescription: To {name}.\n---\nText of {name}."));
}

pub fn system(request: &Value) -> &str {
    messages(request)[0]["content"].as_str().unwrap()
}

/// The messages of a request that tell the model which skills it has now.
fn told_skills(request: &Value) -> Vec<&str> {
    let texts = messages(request)[1..].iter().filter_map(|message| message["content"].as_str());
    texts.filter(|text| text.contains("The skills have changed.")).collect()
}

#[test]
fn skills_that_were_turned_off_are_told_once_and_stay_off() {
    let sandbox = Sandbox::new("skills-off", |_, request| match last(request) {
        "Go" => calls(&[("bash", json!({ "command": "until [ -e go ]; do sleep 0.05; done" }))]),
        content => text(&format!("Answer to {}.", content.lines().last().unwrap_or("the call"))),
    });
    ["deploy", "review", "test"].iter().for_each(|name| write_skill(&sandbox, name));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("one\r");
    terminal.wait_for("Answer to one.");

    // The filter stays as it was typed, and the cursor on its item.
    terminal.write("/skills\rrev");
    terminal.wait_for("● review · ~/skills/review");
    terminal.wait_for("enter use · space toggle");
    terminal.write(" ");
    terminal.wait_for("○ review · off · ~/skills/review");
    terminal.wait_for("enter view · space toggle");
    terminal.write("\x7f\x7f\x7fdeploy ");
    terminal.wait_for("○ deploy · off");
    terminal.write("\x1b");
    terminal.wait_until_gone("○ deploy");
    terminal.write("two\r");
    terminal.wait_for("Answer to two.");
    terminal.write("/skill:review it\r");
    terminal.wait_for("The skill \"review\" is turned off. Turn it on in /skills");

    // What was taken back is no news.
    terminal.write("\x03/skills\rtest ");
    terminal.wait_for("○ test · off");
    terminal.write(" ");
    terminal.wait_for("● test");
    terminal.write("\x1b");
    terminal.wait_until_gone("● test");
    terminal.write("three\r");
    terminal.wait_for("Answer to three.");

    // A list that opens reads the folders again, and an agent that works hears of it with its next request.
    terminal.write("Go\r");
    terminal.wait_for("Elapsed");
    write_skill(&sandbox, "new");
    terminal.write("/skills\rdeploy ");
    terminal.wait_for("● deploy");
    terminal.write("\x1b");
    sandbox.write("work/go", "");
    wait_until(&mut terminal.sai, || sandbox.requests().len() == 5);
    terminal.wait_until_gone("Working");

    let requests = sandbox.requests();
    let counts: Vec<usize> = requests.iter().map(|request| told_skills(request).len()).collect();
    assert_eq!(counts, [0, 1, 1, 1, 2]);
    assert!(requests.iter().all(|request| system(request) == system(&requests[0])));
    let named = |text: &str| ["deploy", "new", "review", "test"].map(|name| text.contains(&format!("\n- {name} (")));
    assert_eq!(named(system(&requests[0])), [true, false, true, true]);
    let told = told_skills(&requests[4]);
    assert_eq!([named(told[0]), named(told[1])], [[false, false, false, true], [true, true, false, true]]);
    assert!(told[0].starts_with("<sai>\n") && told[0].contains("even if you have read it before"), "{}", told[0]);

    // The new system prompt has it too, and the conversation has nothing to add.
    terminal.write("/reload\r");
    terminal.wait_for("Reloaded");
    terminal.write("four\r");
    terminal.wait_for("Answer to four.");
    terminal.close();
    sandbox.answer(&["-c", "-p", "five"]);
    for request in &sandbox.requests()[5..] {
        assert_eq!((named(system(request)), told_skills(request).len()), ([true, true, false, true], 2));
    }
    let output = sandbox.sai(&["-p", "/skill:review it"]);
    assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains("is turned off"));

    // Without the choices, everything counts as its files say.
    sandbox.write("home/state.json", "{ \"skills_off\": 5 }");
    let output = sandbox.sai(&["-p", "six"]);
    assert!(output.status.success() && String::from_utf8_lossy(&output.stderr).contains("state.json is damaged"));
    assert!(named(system(sandbox.requests().last().unwrap()))[2]);
}

#[test]
fn a_subagent_that_works_hears_of_a_skill_that_was_turned_off() {
    let sandbox = Sandbox::new("skills-subagent", |_, request| match last(request) {
        "Go" => calls(&[("subagent", json!({ "action": "start", "title": "Look", "task": "Find it", "cwd": "../tree" }))]),
        _ => start_subagent(request),
    });
    std::fs::create_dir(sandbox.path("tree")).unwrap();
    write_skill(&sandbox, "review");
    let mut terminal = view_subagent(&sandbox);
    terminal.wait_for("Skills: coding, review, subagent-orchestrate");
    // Back to the main agent, so that the list is not for the folder of the subagent.
    terminal.write("\x1b");
    terminal.wait_for("back to Main");
    terminal.write("\x1b");
    terminal.wait_for("Started.");
    terminal.write("/skills\rreview ");
    terminal.wait_for("○ review · off");
    terminal.write("\x1b");
    terminal.wait_until_gone("○ review");
    // At another place than the click before, or it could count as a double click.
    terminal.click(8, 23);
    terminal.wait_for("ctrl+x");
    terminal.wait_for("Skills: coding, subagent-orchestrate");
    terminal.write("\x1b");
    terminal.wait_for("back to Main");
    terminal.write("\x1b");
    sandbox.write("tree/go", "");
    terminal.wait_for("Bye.");
    let requests = sandbox.requests();
    let last_of = |start: &str| requests.iter().rfind(|request| messages(request)[1]["content"].as_str().unwrap().contains(start)).unwrap();
    for request in [last_of("Find it"), last_of("Go")] {
        let told = told_skills(request);
        assert!(told.len() == 1 && !told[0].contains("- review ("), "{told:?}");
    }
    terminal.close();
}

#[test]
fn a_server_is_turned_on_against_its_file_and_a_working_one_only_when_no_agent_uses_it() {
    let sandbox = Sandbox::new("servers-off", |_, request| match last(request) {
        "Go" => calls(&[("bash", json!({ "command": "until [ -e go ]; do sleep 0.05; done" }))]),
        _ => text("Done."),
    });
    let server = |is_off: bool| json!({ "command": "sh", "args": [sandbox.path("work/server.sh")], "disabled": is_off });
    let written = json!({ "mcpServers": { "demo": server(false), "idle": server(true), "only": { "disabled": true } } }).to_string();
    sandbox.write("home/mcp.json", &written);
    sandbox.write("work/server.sh", MCP_SERVER);
    let file = sandbox.path("home/mcp.json").display().to_string();

    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("Go\r");
    terminal.wait_for("Elapsed");
    terminal.write("/mcp\r");
    terminal.wait_for("● demo · 2 tools on demand");
    terminal.wait_for("○ idle · disabled");
    terminal.write(" ");
    terminal.wait_for("The agent is working.");
    sandbox.write("work/go", "");
    terminal.wait_for("Done.");
    terminal.wait_until_gone("Working");

    terminal.write("/mcp\r");
    terminal.wait_for("space toggle · r reconnect");
    terminal.write(" ");
    terminal.wait_for("○ demo · off");
    terminal.write("\x1b[B");
    terminal.wait_for("› ○ idle");
    terminal.write(" ");
    terminal.wait_for("● idle · 2 tools on demand");
    // It has nothing to start.
    terminal.write("\x1b[B");
    terminal.wait_for("› ○ only");
    terminal.wait_until_gone("space");
    terminal.write(" ");
    terminal.write("\x1b");
    terminal.wait_until_gone("MCP servers\u{20} ");
    assert_eq!(sandbox.state()["servers"], json!({ file.as_str(): { "demo": false, "idle": true } }));
    terminal.write("More\r");
    wait_until(&mut terminal.sai, || sandbox.requests().len() == 3);
    terminal.close();

    // The choices count after a restart, and the file is as it was.
    sandbox.answer(&["-p", "Hello"]);
    let requests = sandbox.requests();
    let named = |text: &str| ["demo", "idle"].map(|name| text.contains(&format!("\n- {name}\n")));
    let news = messages(&requests[2]).iter().filter_map(|message| message["content"].as_str());
    let news: Vec<&str> = news.filter(|text| text.contains("The MCP servers have changed.")).collect();
    assert_eq!((news.len(), named(news[0])), (1, [false, true]));
    assert_eq!([named(system(&requests[0])), named(system(&requests[3]))], [[true, false], [false, true]]);
    assert_eq!(std::fs::read_to_string(sandbox.path("home/mcp.json")).unwrap(), written);

    // What the file says needs no choice.
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/mcp\r");
    terminal.wait_for("● idle");
    terminal.write(" ");
    terminal.wait_for("● demo");
    terminal.write("\x1b[B ");
    terminal.wait_for("○ idle · disabled");
    assert_eq!(sandbox.state()["servers"], json!({}));
    terminal.close();
}

#[test]
fn an_open_list_of_servers_is_drawn_again_only_while_one_connects() {
    let sandbox = Sandbox::new("servers-live", |_, _| text("Hello."));
    let server = |command: String| json!({ "command": "sh", "args": ["-c", command] });
    let program = sandbox.path("work/server.sh").display().to_string();
    // The second one would arrive with the event for all servers only when the first one has connected too.
    let waits = server("until [ -e go ]; do sleep 0.05; done; exec sh server.sh".into());
    let late = server(format!("until [ -e late ]; do sleep 0.05; done; exec sh {program}"));
    sandbox.write("home/mcp.json", &json!({ "mcpServers": { "late": late, "waits": waits } }).to_string());
    sandbox.write("work/server.sh", MCP_SERVER);
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/mcp\r");
    terminal.wait_for("● late · connecting");
    terminal.wait_for("enter view · space toggle · esc close");
    sandbox.write("work/late", "");
    terminal.wait_for("● late · 2 tools on demand");
    assert!(terminal.has("● waits · connecting"));
    sandbox.write("work/go", "");
    terminal.wait_for("● waits · 2 tools on demand");
    assert!(!terminal.is_drawn_again());
    terminal.close();
}

#[test]
fn quick_clicks_choose_nothing_in_the_list_that_the_first_one_has_opened() {
    let sandbox = Sandbox::new("quick", |_, _| text("Hello."));
    let mut terminal = Terminal::start(sandbox.command(&[]), "");
    terminal.write("/permissions\r");
    terminal.read_until("classifier");
    terminal.click(10, 20);
    terminal.read_until("filter");
    // A model is there now.
    terminal.click(10, 20);
    terminal.click(10, 20);
    // The list is still open and takes a filter.
    terminal.write("nothing");
    terminal.read_until("No match");
    terminal.close();
}
