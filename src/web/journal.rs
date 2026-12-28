//! What happens in `sai serve`, for the terminal in which it was started.

use std::fmt::Display;
use std::io::{IsTerminal, Write, stdout};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread;

use chrono::Local;
use hyper::Method;

use crate::colors;
use crate::text::{clip, display_path, first_names, plain, single_line};
use crate::web::api::Failure;
use crate::web::git::{State, read, shown};
use crate::web::project::Project;

/// How many lines can wait while the terminal takes none, such as after ctrl+s. More are lost.
const MAX_WAITING: usize = 1000;
/// The bytes of a line. A commit can have a subject without an end.
const MAX_LINE: usize = 300;
const DIM: &str = "\x1b[2m";
const RED: &str = "\x1b[31m";
const CYAN: &str = "\x1b[36m";
const BOLD: &str = "\x1b[1m";
const END: &str = "\x1b[0m";

static LINES: OnceLock<SyncSender<String>> = OnceLock::new();

/// Shows how to open the page, and from then on what happens. For another program, the address is the first line.
pub fn start(folder: &Path, address: &str, token: &str) {
    let link = format!("{address}/#token={token}");
    let text = if stdout().is_terminal() { banner(folder, &link, token) } else { format!("{link}\n{token}") };
    let (sender, lines) = sync_channel(MAX_WAITING);
    let _ = sender.send(text);
    let _ = LINES.set(sender);
    // A terminal can make it wait, and the server may not.
    thread::spawn(move || lines.into_iter().try_for_each(|line| writeln!(stdout(), "{line}")));
}

/// It looks like the start of sai in a terminal.
fn banner(folder: &Path, link: &str, token: &str) -> String {
    let is_dark = colors::background().map(colors::is_dark);
    let letter = |(c, at): (char, f32)| {
        let color = match is_dark {
            _ if colors::are_off() => String::new(),
            None => CYAN.into(),
            Some(is_dark) => {
                let (r, g, b) = colors::logo(at, is_dark);
                format!("\x1b[38;2;{r};{g};{b}m")
            }
        };
        if c == ' ' { c.into() } else { format!("{color}{}{c}{END}", if c == '█' { "" } else { DIM }) }
    };
    let beside = [
        format!("{BOLD}v{}{END}", env!("CARGO_PKG_VERSION")),
        format!("{DIM}{}{END}", plain(&display_path(folder))),
        String::new(),
        format!("{BOLD}ctrl+c{END}{DIM} end sai and all terminals{END}"),
    ];
    let mut text = String::from("\n");
    for (row, letters) in colors::logo_rows().enumerate() {
        text += &letters.into_iter().map(letter).collect::<String>();
        text += beside.get(row).map_or("", String::as_str);
        text.truncate(text.trim_end().len());
        text.push('\n');
    }
    text + &format!("\n{link}\n\n{DIM}Token{END}\n{token}\n")
}

/// Adds a line about a folder.
pub fn tell(folder: &Path, text: impl Display) {
    add(Some(folder), "", text);
}

/// Adds a line about the server itself.
pub fn tell_all(text: impl Display) {
    add(None, "", text);
}

/// The same for what has failed. Without a folder, it is about the server.
pub fn warn(folder: Option<&Path>, text: impl Display) {
    add(folder, "✗ ", text);
}

fn add(folder: Option<&Path>, mark: &str, text: impl Display) {
    let Some(lines) = LINES.get() else { return };
    let text = clip(&harmless(&text.to_string()), MAX_LINE);
    let name = folder.map_or("sai serve".into(), |folder| plain(&folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy()));
    let time = Local::now().format("%H:%M:%S");
    let (dim, red, end) = if stdout().is_terminal() { (DIM, if mark.is_empty() { "" } else { RED }, END) } else { ("", "", "") };
    let _ = lines.try_send(format!("{dim}{time}  {name}{end}  {red}{mark}{text}{end}"));
}

/// Names of files and commits come from anybody. In one line they can neither control the terminal nor hide what stands before them.
fn harmless(text: &str) -> String {
    single_line(&text.replace(['\r', '\u{8}'], " "))
}

/// A page, from its login until it is gone.
pub struct Visit(PathBuf);

impl Visit {
    pub fn new(folder: &Path) -> Self {
        tell(folder, "page connected");
        Self(folder.into())
    }
}

impl Drop for Visit {
    fn drop(&mut self) {
        tell(&self.0, "page disconnected");
    }
}

/// Adds what a request has done. What it changes in files and commits is not here, because the look at the disk finds that, whoever did it.
pub fn answered<Reply>(folder: &Path, method: &Method, path: &str, result: &Result<Reply, Failure>) {
    let done = match (path, result) {
        // The page asks for some things again and again.
        (_, Err(failure)) if method != Method::GET => {
            let action = path.rsplit('/').next().unwrap_or(path);
            // The output of a hook can name what has worked first.
            let is_long = failure.error.trim().contains('\n');
            return warn(
                Some(folder),
                if is_long { format!("{action} has failed, and the page shows why") } else { failure.error.clone() },
            );
        }
        ("/api/changes/publish", Ok(_)) => "branch published",
        ("/api/changes/push", Ok(_)) => "pushed",
        ("/api/changes/pull", Ok(_)) => "pulled",
        ("/api/changes/sync", Ok(_)) => "pulled and pushed",
        ("/api/branches/fetch", Ok(_)) => "fetched",
        ("/api/changes/discard", Ok(_)) => "changes discarded",
        ("/api/changes/accept", Ok(_)) => "changes accepted",
        ("/api/changes/init", Ok(_)) => "repository created",
        _ => return,
    };
    tell(folder, done);
}

/// Adds the files that have changed on disk, with whether each one is still there.
pub fn files(folder: &Path, files: &[(PathBuf, bool)]) {
    for (wanted, name) in [(true, "changed"), (false, "deleted")] {
        let names: Vec<_> = files.iter().filter(|(_, is_there)| *is_there == wanted).map(|(path, _)| shown(path)).collect();
        if !names.is_empty() {
            tell(folder, format!("{name} {}", first_names(&names)));
        }
    }
}

/// The branch and the commit of a project as last seen.
#[derive(Default)]
pub struct Seen(Option<(Option<String>, Option<String>)>);

impl Seen {
    /// Adds a switch and new commits, whoever has made them.
    pub async fn look(&mut self, project: &Project, state: &State) {
        let now = (state.branch.clone(), state.commit.clone());
        let Some((branch, commit)) = self.0.replace(now.clone()).filter(|before| *before != now) else { return };
        let folder = project.folder();
        if branch != state.branch {
            return tell(folder, state.branch.as_ref().map_or("on no branch".into(), |branch| format!("on branch {branch}")));
        }

        let Some(latest) = &state.commit else { return };
        let range = commit.map_or(latest.clone(), |before| format!("{before}..{latest}"));
        let count = read(folder, ["rev-list", "--count", &range]).await.unwrap_or_default();
        let subject = read(folder, ["log", "--no-show-signature", "--format=%h %s", "-n", "1", latest]).await.unwrap_or_default();
        tell(
            folder,
            match count.trim_end() {
                "0" => format!("back at commit {subject}"),
                "1" => format!("commit {subject}"),
                count => format!("{count} commits, the latest is {subject}"),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_hides_nothing_of_its_line() {
        let line = |name: &str| harmless(&format!("changed {name}"));
        assert_eq!(line("a\rREADME.md"), "changed a README.md");
        assert_eq!(line("\u{1b}[2Ja\nb\u{8}\u{8}\u{7}c"), "changed a b c");
    }
}
