use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::agent::memory::{self, Target};
use crate::agent::prompt::split_header;
use crate::agent::subagent::Status;
use crate::colors::{self, LOGO, LOGO_WIDTH};
use crate::diff::{DiffLine, counts};
use crate::llm::message::{Part, SHELL, ToolResult, ToolStatus, text_of};
use crate::text::{clip, count_tokens, display_path, format_seconds, plain, plural, resolve, single_line, tokens};
use crate::tools::read::{EMPTY_FILE, EMPTY_FOLDER};
use crate::tools::{MAX_LINES, given};
use crate::tui::diff;
use crate::tui::markdown::{self, Stream};
use crate::tui::row::{Hint, Join, Row, wrap};
use crate::tui::theme::{ALT, accent, bold, dim, error, hint, hints, success, theme, warning};

/// Rows of output in a collapsed cell.
const PREVIEW_ROWS: usize = 10;
const DIFF_ROWS: usize = 40;
const COMMAND_ROWS: usize = 5;
const THINKING_ROWS: usize = 4;
/// With fewer columns next to the logo, the text of the header is below it.
const MIN_BESIDE: usize = 30;
/// How many columns of a row the lines of a text fill on average, because many are short.
const FILLED: usize = 50;

/// Stands above a prompt of the main agent in the view of a subagent.
pub const FROM_MAIN: &str = "From Main";

/// One block of the transcript.
pub enum Cell {
    Prompt(String),
    /// A prompt that the main agent has written to a subagent.
    Task(String),
    Thinking {
        text: String,
        live: bool,
        /// What a live thought has already cleaned, so a delta cleans only what is new.
        cleaned: Cleaned,
    },
    Answer {
        source: String,
        live: Option<Box<Stream>>,
    },
    Tool(Box<Tool>),
    /// Something that happened outside the conversation, with details behind ctrl+o.
    Event {
        icon: Icon,
        title: Line<'static>,
        details: String,
    },
    /// What the main conversation starts with. The first lines stand next to the logo.
    Header(Vec<Line<'static>>),
    Note(String),
    Problem {
        text: String,
        severe: bool,
    },
    Timing(String),
}

/// The text for the screen of a live thought, kept between frames so a delta cleans and wraps only what is new.
#[derive(Default)]
pub struct Cleaned {
    /// The text on screen: the lines that are complete, then the one that is still growing.
    text: String,
    /// How much of `text` is complete, and how much of the source it holds.
    stable: usize,
    done: usize,
    /// The line breaks in the complete part, those in the spaces at its end, and whether it has text.
    breaks: usize,
    tail: usize,
    has_text: bool,
    /// The rows of the complete lines, with whether a line has no text.
    lines: Vec<Wrapped>,
    /// The width the rows are wrapped for, and how much of the complete text they wrap.
    width: usize,
    wrapped: usize,
    /// Whether a line with text has been wrapped, so the first one loses the spaces in front of it
    /// and blank ones before it are left out.
    started: bool,
}

/// The rows of one complete line of a live thought.
#[derive(Default)]
struct Wrapped {
    rows: Vec<Row>,
    blank: bool,
}

impl Cleaned {
    /// Moves the lines before the last one into `text` and returns what of them is new since the last frame.
    /// The lines before the last one are complete, because no escape sequence reaches over a line break.
    fn complete(&mut self, source: &str) -> String {
        let end = source.rfind('\n').map_or(0, |at| at + 1);
        self.text.truncate(self.stable);
        if end <= self.done {
            return String::new();
        }
        let part = plain(&source[self.done..end]);
        let trimmed = part.trim_end();
        if trimmed.is_empty() {
            self.tail += part.matches('\n').count();
        } else {
            self.tail = part[trimmed.len()..].matches('\n').count();
            self.has_text = true;
        }
        self.breaks += part.matches('\n').count();
        self.text.push_str(&part);
        self.stable = self.text.len();
        self.done = end;
        part
    }

    /// The text of the source for the screen, and how many lines it shows.
    fn clean(&mut self, source: &str) -> (&str, usize) {
        self.complete(source);
        self.text.truncate(self.stable);
        let chunk = plain(&source[self.done..]);
        let lines = if chunk.trim_end().is_empty() { self.breaks - self.tail + usize::from(self.has_text) } else { self.breaks + 1 };
        self.text.push_str(&chunk);
        (&self.text, lines)
    }

    /// The rows of the thought with every line shown, each prefixed with the indent of the text.
    /// Complete lines keep their rows, and only the line that is still growing is wrapped again.
    fn expanded(&mut self, source: &str, width: usize) -> Vec<Row> {
        if self.width != width {
            self.width = width;
            self.lines.clear();
            self.started = false;
            self.wrapped = 0;
        }
        if self.wrapped < self.stable {
            // The thought was collapsed since the last frame, and its complete lines are not wrapped yet.
            let rest = self.text[self.wrapped..self.stable].to_string();
            for line in rest.lines() {
                self.wrap_line(line);
            }
        }
        for line in self.complete(source).lines() {
            self.wrap_line(line);
        }
        self.wrapped = self.stable;

        let chunk = plain(&source[self.done..]);
        let blank_chunk = chunk.trim_end().is_empty();
        let mut end = self.lines.len();
        if blank_chunk {
            // The spaces at the end of the text hide the blank lines before them and the line that has them.
            while end > 0 && self.lines[end - 1].blank {
                end -= 1;
            }
        }
        let cut = usize::from(blank_chunk && end > 0);
        let mut rows: Vec<Row> = Vec::new();
        for line in &self.lines[..end - cut] {
            rows.extend(line.rows.iter().cloned());
        }
        if blank_chunk && end > 0 {
            // The last line with text is the end of the text now, so the spaces at its end are wrapped away.
            let trimmed = self.text[..self.stable].trim_end();
            let last = &trimmed[trimmed.rfind('\n').map_or(0, |at| at + 1)..];
            let last = if end == 1 { last.trim_start() } else { last };
            rows.extend(text_rows(last, width, dim()).into_iter().map(|row| row.prefixed(Span::raw("  "))));
        }
        if !blank_chunk {
            let line = if self.started { chunk.trim_end() } else { chunk.trim() };
            if !line.is_empty() {
                rows.extend(text_rows(line, width, dim()).into_iter().map(|row| row.prefixed(Span::raw("  "))));
            }
        }
        rows
    }

    /// Wraps a complete line and keeps its rows.
    fn wrap_line(&mut self, line: &str) {
        let blank = line.trim().is_empty();
        if !self.started && blank {
            return;
        }
        let line = if self.started { line } else { line.trim_start() };
        self.started = true;
        let rows = text_rows(line, self.width, dim()).into_iter().map(|row| row.prefixed(Span::raw("  "))).collect();
        self.lines.push(Wrapped { rows, blank });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Waiting,
    Running,
    Done,
    Failed,
    Stopped,
}

impl Icon {
    pub fn span(self) -> Span<'static> {
        match self {
            Self::Waiting => Span::styled("○", dim()),
            Self::Running => Span::styled("●", accent()),
            Self::Done => Span::styled("✓", success()),
            Self::Failed => Span::styled("✗", error()),
            Self::Stopped => Span::styled("■", warning()),
        }
    }

    /// How the text of an error or a warning looks. Any other text has the given style.
    pub fn style_or(self, other: Style) -> Style {
        if matches!(self, Self::Failed | Self::Stopped) { self.span().style } else { other }
    }

    /// The icon of an error or a warning with its text.
    pub fn with(self, text: &str) -> [Span<'static>; 2] {
        [self.span(), Span::styled(format!(" {text}"), self.style_or(Style::new()))]
    }
}

/// The icon of a subagent.
pub fn status_icon(status: Status) -> Icon {
    match status {
        Status::Queued | Status::Paused => Icon::Waiting,
        Status::Running => Icon::Running,
        Status::Completed => Icon::Done,
        Status::Rejected | Status::Failed => Icon::Failed,
        Status::Incomplete | Status::Stopped => Icon::Stopped,
    }
}

pub struct Tool {
    pub id: String,
    pub name: String,
    /// The arguments as JSON, incomplete while they are being received.
    pub arguments: String,
    /// The working directory, which paths in it leave out.
    cwd: PathBuf,
    pub started: Option<Instant>,
    pub result: Option<ToolResult>,
    pub output: String,
    pub note: Option<String>,
    /// The ID of the process that alt+b would move to the background.
    pub movable: Option<String>,
    /// The name of the skill whose file this call reads.
    pub skill: Option<String>,
    memory: Option<Target>,
    /// The title of the subagent that this call resumes, pauses or stops.
    pub subagent: Option<String>,
}

impl Tool {
    pub fn new(id: &str, name: &str, arguments: &str, cwd: &Path) -> Self {
        let memory = match name {
            "read" | "write" | "edit" | "grep" | "find" => {
                let path = argument(arguments, "path").map(|path| resolve(&path, cwd));
                match path.as_deref().and_then(memory::target) {
                    Some(Target::Folder) if matches!(name, "write" | "edit") => None,
                    target => target,
                }
            }
            _ => None,
        };
        Self {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
            cwd: cwd.into(),
            started: None,
            result: None,
            output: String::new(),
            note: None,
            movable: None,
            skill: None,
            memory,
            subagent: None,
        }
    }

    /// The file that this call reads.
    pub fn read_path(&self) -> Option<PathBuf> {
        if self.name != "read" {
            return None;
        }
        let path = argument(&self.arguments, "path")?;
        Some(resolve(&path, &self.cwd))
    }

    fn with_lines(&self, name: &str) -> String {
        format!("{name}{}", line_range(&serde_json::from_str(&self.arguments).unwrap_or_default()))
    }

    /// The name of the skill, with the lines when the call does not read all of it.
    fn skill_title(&self) -> Option<Line<'static>> {
        Some(skill_title(&self.with_lines(self.skill.as_ref()?)))
    }

    fn memory_title(&self, expanded: bool) -> Option<Line<'static>> {
        let target = self.memory.as_ref()?;
        let done = self.icon() == Icon::Done;
        let action = match (self.name.as_str(), target, done) {
            ("read", Target::Note(_), true) => "Recalled memory",
            ("read", Target::Folder, true) => "Listed memory",
            ("write", _, true) => "Saved memory",
            ("edit", _, true) => "Updated memory",
            ("grep" | "find", _, true) => "Searched memory",
            ("read", _, _) => "Read memory",
            ("write", _, _) => "Write memory",
            ("edit", _, _) => "Edit memory",
            _ => "Search memory",
        };
        let detail = match target {
            Target::Note(name) if !expanded && self.name == "read" => self.with_lines(name),
            Target::Note(name) if !expanded && matches!(self.name.as_str(), "edit" | "write") => name.clone(),
            _ => single_line(&self.summary(expanded)),
        };
        Some(Line::from(vec![Span::styled(action, accent().patch(bold())), Span::raw(format!(" · {detail}"))]))
    }

    /// Whether a call of read asks for line numbers.
    fn is_numbered(&self) -> bool {
        serde_json::from_str::<Value>(&self.arguments).is_ok_and(|arguments| arguments["line_numbers"] == true)
    }

    /// The action and the ID of a call about a subagent that is already there.
    pub fn subagent_call(&self) -> Option<(String, String)> {
        if self.name != "subagent" {
            return None;
        }
        let action = argument(&self.arguments, "action").filter(|action| matches!(action.as_str(), "resume" | "pause" | "stop"))?;
        Some((action, argument(&self.arguments, "id").unwrap_or_default().trim().into()))
    }

    /// What the main agent writes to a subagent.
    fn task(&self) -> Option<String> {
        if self.name != "subagent" {
            return None;
        }
        let action = argument(&self.arguments, "action")?;
        argument(&self.arguments, "task").filter(|task| matches!(action.as_str(), "start" | "resume") && !task.trim().is_empty())
    }

    pub fn shell_arguments(command: &str) -> String {
        json!({ "command": command }).to_string()
    }

    pub fn is_command(&self) -> bool {
        self.name == "bash" || self.name == SHELL
    }

    pub fn is_running(&self) -> bool {
        self.started.is_some() && self.result.is_none()
    }

    fn icon(&self) -> Icon {
        match (&self.result, self.started) {
            (Some(result), _) => match result.status {
                ToolStatus::Completed => Icon::Done,
                ToolStatus::InBackground => Icon::Running,
                ToolStatus::Stopped | ToolStatus::NotRun => Icon::Stopped,
                ToolStatus::Failed | ToolStatus::Rejected => Icon::Failed,
            },
            (None, Some(_)) => Icon::Running,
            (None, None) => Icon::Waiting,
        }
    }

    fn rows(&self, width: usize, expanded: bool) -> Vec<Row> {
        // The view of a skill is markdown, which would join numbered lines.
        if let (Some(title), Some(result), Icon::Done) = (self.skill_title(), &self.result, self.icon())
            && !self.is_numbered()
        {
            return Cell::skill(title, &text_of(&result.content)).rows(width, expanded);
        }
        let mut rows: Vec<Row> = self.header(width, expanded).into_iter().map(Row::toggling).collect();
        let mut body = self.body(width.saturating_sub(2).max(1), expanded);
        let status = self.status();
        if !status.line.spans.is_empty() {
            body.push(status.toggling());
        }
        let last = body.len().saturating_sub(1);
        rows.extend(body.into_iter().enumerate().map(|(index, row)| {
            let bar = if index == last { "╰ " } else { "│ " };
            row.prefixed(Span::styled(bar, dim()))
        }));
        rows
    }

    /// Whether the text of the result is in view.
    fn shows_output(&self, result: &ToolResult, expanded: bool) -> bool {
        // Files are on disk and tasks have a list of their own, so these are only shown on demand.
        let on_demand = matches!(self.name.as_str(), "read" | "subagent" | "bg_process" | "bg_watch");
        expanded || !on_demand || result.status != ToolStatus::Completed
    }

    /// One row for the call, one for its status, and the task of an opened call and the output between them.
    fn estimate(&self, width: usize, expanded: bool) -> usize {
        let shown = |rows: usize, limit: usize| if expanded { rows } else { rows.min(limit) };
        let task = self.task().filter(|_| expanded).map_or(0, |task| estimate(task.len(), width));
        let Some(result) = self.result.as_ref().filter(|result| self.shows_output(result, expanded)) else { return 2 + task };
        let length = |part: &Part| match part {
            Part::Text { text } => text.len(),
            Part::Image { .. } => 0,
        };
        let (rows, limit) = match result.diff.len() {
            0 => (estimate(result.content.iter().map(length).sum(), width), PREVIEW_ROWS),
            lines => (lines, DIFF_ROWS),
        };
        2 + task + shown(rows, limit)
    }

    /// What the call does. A subagent has its title there, and what it is told is in the body.
    fn summary(&self, expanded: bool) -> String {
        let (known, has_task) = (self.subagent_call(), self.task().is_some());
        let title = match &known {
            Some((action, id)) => format!("{action} {}", single_line(self.subagent.as_ref().unwrap_or(id))),
            // A new one has its title in the call.
            None if has_task => summary(&self.name, &self.arguments, &self.cwd, false),
            None => return summary(&self.name, &self.arguments, &self.cwd, expanded),
        };
        if !expanded {
            return title;
        }
        let mut others: Map<String, Value> = serde_json::from_str(&self.arguments).unwrap_or_default();
        others.retain(|name, value| match name.as_str() {
            "action" => false,
            "task" => !has_task,
            "title" => known.is_some() || !value.is_string(),
            _ => true,
        });
        title + &argument_lines(&others)
    }

    fn header(&self, width: usize, expanded: bool) -> Vec<Row> {
        if let Some(title) = self.skill_title().or_else(|| self.memory_title(expanded)) {
            return wrap(&title, width, &[self.icon().span(), Span::raw(" ")], &[Span::raw("  ")]);
        }
        let summary = self.summary(expanded);
        // What a command is for comes first, and the command itself below it.
        let purpose = argument(&self.arguments, "description").filter(|text| self.is_command() && !text.trim().is_empty());
        let style = if purpose.is_some() { dim() } else { Style::new() };
        let purpose = purpose.map(|text| single_line(&text));
        let lines: Vec<(&str, Style)> =
            purpose.iter().map(|text| (text.as_str(), Style::new())).chain(summary.lines().map(|line| (line, style))).collect();

        let gutter = [self.icon().span(), Span::raw(" ")];
        let mut rows = Vec::new();
        for (index, (line, style)) in lines.iter().enumerate().take(if expanded { usize::MAX } else { COMMAND_ROWS }) {
            let line = Span::styled(plain(line), *style);
            let (line, first) = match index {
                0 => (Line::from(vec![Span::styled(single_line(&self.name), bold()), Span::raw(" "), line]), gutter.as_slice()),
                _ => (Line::from(line), &[Span::raw("  ")][..]),
            };
            rows.extend(wrap(&line, width, first, &[Span::raw("  ")]));
        }
        if rows.is_empty() {
            rows.push(Row::new(Line::from(vec![gutter[0].clone(), Span::raw(" "), Span::styled(single_line(&self.name), bold())])));
        }
        let shown = if expanded { rows.len() } else { rows.len().min(COMMAND_ROWS) };
        if shown < rows.len() || (!expanded && lines.len() > COMMAND_ROWS) {
            rows.truncate(shown);
            rows.push(more("  ", "more of the call"));
        }
        rows
    }

    fn body(&self, width: usize, expanded: bool) -> Vec<Row> {
        let limit = if expanded { usize::MAX } else { PREVIEW_ROWS };
        let task = self.task().filter(|_| expanded);
        let mut rows = task.map_or_else(Vec::new, |task| head_rows(plain(&task).trim_matches('\n'), width, limit, Style::new()));
        rows.extend(self.output(width, limit, expanded));
        rows
    }

    fn output(&self, width: usize, limit: usize, expanded: bool) -> Vec<Row> {
        let Some(result) = &self.result else {
            return tail_rows(&plain(&self.output), width, limit, Style::new());
        };
        if !result.diff.is_empty() {
            return self.diff_rows(&result.diff, width, expanded);
        }

        let output = plain(&text_of(&result.content));
        let output = output.trim_matches('\n');
        let failed = result.status != ToolStatus::Completed;
        // The status line already says why the call did not run.
        if matches!(result.status, ToolStatus::NotRun | ToolStatus::Rejected) && result.note.is_some() {
            return Vec::new();
        }
        if output.is_empty() || !self.shows_output(result, expanded) {
            return Vec::new();
        }
        let style = match () {
            // Failures of tools are one sentence. A failed command has output of its own.
            _ if failed && !self.is_command() => self.icon().style_or(Style::new()),
            // Tells it from the task above it.
            _ if self.task().is_some() => dim(),
            _ => Style::new(),
        };
        if self.is_command() { tail_rows(output, width, limit, style) } else { head_rows(output, width, limit, style) }
    }

    fn diff_rows(&self, lines: &[DiffLine], width: usize, expanded: bool) -> Vec<Row> {
        let path = argument(&self.arguments, "path").unwrap_or_default();
        if expanded {
            return diff::render(lines, &path, width);
        }
        let mut rows = diff::render(&lines[..lines.len().min(DIFF_ROWS)], &path, width);
        let shown = rows.iter().take(DIFF_ROWS).filter(|row| row.join == Join::Newline).count();
        cut(&mut rows, DIFF_ROWS, lines.len() - shown);
        rows
    }

    fn status(&self) -> Row {
        let mut parts: Vec<Vec<Span<'static>>> = Vec::new();
        let mut text = |text: String| parts.push(vec![Span::styled(text, dim())]);
        match (&self.result, self.started) {
            (Some(result), _) => {
                if !result.diff.is_empty() {
                    let (added, removed) = counts(&result.diff);
                    text(format!("+{added} -{removed}"));
                } else if self.name == "read"
                    && result.status == ToolStatus::Completed
                    && let [Part::Text { text: read }, notes @ ..] = result.content.as_slice()
                    && !notes.iter().any(|part| matches!(part, Part::Image { .. }))
                    && ![EMPTY_FILE, EMPTY_FOLDER].contains(&read.as_str())
                {
                    text(plural(read.split('\n').count(), "line", "lines"));
                }
                if !matches!(result.status, ToolStatus::NotRun | ToolStatus::Rejected) {
                    text(format!("Took {}", format_seconds(Duration::from_millis(result.duration_ms))));
                }
            }
            (None, Some(started)) => text(format!("Elapsed {}", format_seconds(started.elapsed()))),
            (None, None) => {}
        }
        // An approved call that did not run has a result without the note.
        if let Some(note) = self.result.as_ref().map_or(self.note.as_ref(), |result| result.note.as_ref()) {
            text(note.clone());
        }
        let movable = self.movable.is_some() && self.result.is_none();
        if movable {
            parts.push(hint(&format!("{ALT}+b"), "send to background").to_vec());
        }
        Row { hint: movable.then_some(Hint::Background), ..Row::new(parts.join(&Span::styled(" · ", dim()))) }
    }
}

/// The value of a text argument, also when the JSON is still incomplete.
fn argument(arguments: &str, name: &str) -> Option<String> {
    if let Ok(parsed) = serde_json::from_str::<Map<String, Value>>(arguments) {
        return parsed.get(name)?.as_str().map(String::from);
    }
    static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""(\w+)"\s*:\s*"((?:[^"\\]|\\.)*)"?"#).unwrap());
    let found = FIELD.captures_iter(arguments).find(|found| &found[1] == name)?;
    let quoted = format!("\"{}\"", &found[2]);
    Some(serde_json::from_str(&quoted).unwrap_or_else(|_| found[2].to_string()))
}

/// A path as the user knows it: from the working directory, or else with `~` for the home folder.
fn short_path(path: &str, cwd: &Path) -> String {
    match Path::new(path).strip_prefix(cwd) {
        Ok(rest) if rest.as_os_str().is_empty() => ".".into(),
        Ok(rest) => rest.display().to_string(),
        Err(_) => display_path(Path::new(path)),
    }
}

/// The lines that a call of read asks for, unless these are all.
fn line_range(arguments: &Map<String, Value>) -> String {
    let number = |name: &str| given(arguments.get(name).and_then(Value::as_u64));
    let start = number("offset").unwrap_or(1);
    match number("limit") {
        Some(limit) => format!(":{start}-{}", start.saturating_add(limit.min(MAX_LINES as u64) - 1)),
        None if start > 1 => format!(":{start}"),
        None => String::new(),
    }
}

/// Each argument in a line of its own.
fn argument_lines(arguments: &Map<String, Value>) -> String {
    arguments.iter().map(|(name, value)| format!("\n{name}: {}", argument_text(value))).collect()
}

fn argument_text(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), String::from)
}

/// What a call does, in the words of its main argument.
pub fn summary(name: &str, arguments: &str, cwd: &Path, expanded: bool) -> String {
    let get = |name: &str| argument(arguments, name);
    let path = || get("path").map(|path| short_path(&path, cwd));
    let parsed: Map<String, Value> = serde_json::from_str(arguments).unwrap_or_default();
    let number = |name: &str| given(parsed.get(name).and_then(Value::as_u64));
    match name {
        "bash" | SHELL => {
            let timeout = number("timeout").map(|seconds| format!(" (timeout {seconds}s)")).unwrap_or_default();
            format!("{}{timeout}", get("command").unwrap_or_default())
        }
        "read" => path().unwrap_or_default() + &line_range(&parsed),
        "edit" | "write" => path().unwrap_or_default(),
        "grep" | "find" => {
            let place = path().map(|path| format!(" in {path}")).unwrap_or_default();
            let glob = get("glob").map(|glob| format!(" ({glob})")).unwrap_or_default();
            format!("{}{place}{glob}", get("pattern").unwrap_or_default())
        }
        "web_search" | "tool_search" => get("query").unwrap_or_default(),
        "web_fetch" => {
            let find = get("find").map(|find| format!(" ({find})")).unwrap_or_default();
            format!("{}{find}", get("url").unwrap_or_default())
        }
        "subagent" | "bg_process" | "bg_watch" if !expanded => {
            let what = ["title", "label", "command", "instruction", "id"].iter().find_map(|name| get(name));
            format!("{} {}", get("action").unwrap_or_default(), single_line(&what.unwrap_or_default()))
        }
        _ if expanded => argument_lines(&parsed),
        _ => {
            let pairs = parsed.iter().map(|(name, value)| format!("{name}={}", single_line(&argument_text(value))));
            clip(&pairs.collect::<Vec<_>>().join(" "), 200)
        }
    }
}

pub fn skill_title(name: &str) -> Line<'static> {
    let style = Style::new().fg(theme().skill);
    Line::from(vec![Span::styled("skill", style.patch(bold())), Span::styled(format!(" {}", single_line(name)), style)])
}

/// How finished calls are counted once they are folded. Other calls always stay in view.
fn counted(name: &str) -> Option<[&'static str; 3]> {
    Some(match name {
        "read" => ["read", "file", "files"],
        "grep" | "find" => ["ran", "search", "searches"],
        "bash" => ["ran", "command", "commands"],
        "web_search" => ["ran", "web search", "web searches"],
        "web_fetch" => ["read", "web page", "web pages"],
        "tool_search" => ["ran", "tool search", "tool searches"],
        name if name.starts_with("mcp__") => ["made", "MCP call", "MCP calls"],
        _ => return None,
    })
}

/// One line for a group of finished calls, such as "Read 2 files, ran 1 command".
pub fn fold_row<'a>(cells: impl Iterator<Item = &'a Cell>) -> Row {
    let mut kinds: Vec<([&str; 3], HashSet<String>)> = Vec::new();
    let mut failed = 0;
    for cell in cells {
        let Cell::Tool(tool) = cell else { continue };
        let Some(words) = counted(&tool.name) else { continue };
        // A file that was read in parts counts once.
        let target = match tool.name.as_str() {
            "read" => argument(&tool.arguments, "path"),
            "web_fetch" => argument(&tool.arguments, "url"),
            _ => None,
        };
        let target = target.unwrap_or_else(|| tool.id.clone());
        match kinds.iter_mut().find(|(other, _)| *other == words) {
            Some((_, targets)) => drop(targets.insert(target)),
            None => kinds.push((words, HashSet::from([target]))),
        }
        failed += usize::from(tool.result.as_ref().is_some_and(|result| result.status == ToolStatus::Failed));
    }

    let mut text = String::new();
    let mut last = "";
    for ([verb, one, many], targets) in kinds {
        let comma = if text.is_empty() { "" } else { ", " };
        let verb_once = if verb == last { String::new() } else { format!("{verb} ") };
        text.push_str(&format!("{comma}{verb_once}{}", plural(targets.len(), one, many)));
        last = verb;
    }
    let mut spans = vec![Span::raw("  "), Span::styled(text[..1].to_uppercase() + &text[1..], dim())];
    if failed > 0 {
        spans.extend([Span::styled(" · ", dim()), Span::styled(format!("{failed} failed"), error())]);
    }
    Row { gutter: 2, ..Row::new(spans).toggling() }
}

fn more(indent: &str, what: &str) -> Row {
    let mut spans = vec![Span::styled(format!("{indent}… {what} · "), dim())];
    spans.extend(hint("ctrl+o", "expand"));
    Row { hint: Some(Hint::Expand), ..Row::decoration(spans).toggling() }
}

/// About how many rows a text of this length needs.
fn estimate(length: usize, width: usize) -> usize {
    length.div_ceil(width.clamp(1, FILLED))
}

fn text_rows(line: &str, width: usize, style: Style) -> Vec<Row> {
    wrap(&Line::styled(line.to_string(), style), width, &[], &[])
}

/// The first rows of an output.
fn head_rows(text: &str, width: usize, limit: usize, style: Style) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut lines = text.lines();
    let mut left = lines.clone().count();
    while rows.len() < limit
        && let Some(line) = lines.next()
    {
        rows.extend(text_rows(line, width, style));
        left -= 1;
    }
    cut(&mut rows, limit, left);
    rows
}

/// Keeps the first rows and says what is missing, where `left` lines have no row in them.
fn cut(rows: &mut Vec<Row>, limit: usize, left: usize) {
    if rows.len() > limit || left > 0 {
        rows.truncate(limit);
        let what = if left > 0 { plural(left, "more line", "more lines") } else { "rest of the line".into() };
        rows.push(more("", &what));
    }
}

/// The last rows of an output, because that is where commands report their result.
fn tail_rows(text: &str, width: usize, limit: usize, style: Style) -> Vec<Row> {
    tail(text, text.trim_end().lines().count(), width, limit, style)
}

/// The last rows, with the number of lines given when it is known.
fn tail(text: &str, mut left: usize, width: usize, limit: usize, style: Style) -> Vec<Row> {
    let mut lines = text.trim_end().lines().rev();
    let mut rows: Vec<Row> = Vec::new();
    while rows.len() < limit
        && let Some(line) = lines.next()
    {
        rows.extend(text_rows(line, width, style).into_iter().rev());
        left -= 1;
    }
    let cut = rows.len() > limit;
    rows.truncate(limit);
    // Also when the start of its line is cut off, so that copied text does not go on from the title.
    if let Some(first) = rows.last_mut() {
        first.join = Join::Newline;
    }
    if cut || left > 0 {
        let what = if left > 0 { plural(left, "earlier line", "earlier lines") } else { "start of the line".into() };
        rows.push(more("", &what));
    }
    rows.reverse();
    rows
}

/// The logo with its margins. The shadow of its letters is fainter.
fn logo_rows() -> impl Iterator<Item = Vec<Span<'static>>> {
    let letter = |(c, at): (char, f32)| {
        let style = Style::new().fg(theme().logo(at));
        Span::styled(c.to_string(), if c == '█' { style } else { style.patch(dim()) })
    };
    colors::logo_rows().map(move |row| row.into_iter().map(letter).collect())
}

pub fn help_hint() -> Line<'static> {
    hints([("/help", "show keys and commands")])
}

fn header_rows(lines: &[Line<'static>], width: usize) -> Vec<Row> {
    let indent = |width: usize| [Span::raw(" ".repeat(width))];
    let help = help_hint();
    let text = |width: usize, margin: &[Span<'static>]| {
        lines
            .iter()
            .flat_map(|line| {
                let mut rows = wrap(line, width, margin, margin);
                if *line == help {
                    rows.iter_mut().for_each(|row| row.hint = Some(Hint::Help));
                }
                rows
            })
            .collect::<Vec<_>>()
    };
    if width < LOGO_WIDTH + MIN_BESIDE {
        let logo = logo_rows().filter(|_| width >= LOGO_WIDTH).map(Row::decoration);
        return logo.chain([Row::blank()]).chain(text(width, &indent(2))).collect();
    }

    let mut rows = text(width, &indent(LOGO_WIDTH));
    rows.resize_with(rows.len().max(LOGO.len()), || Row::decoration(Line::from(indent(LOGO_WIDTH).to_vec())));
    for (row, logo) in rows.iter_mut().zip(logo_rows()) {
        row.line.spans.splice(..1, logo);
    }
    rows
}

/// Whether a row of markdown is the first of a list item. A numbered heading looks similar, but its number is bold.
fn is_item(row: &Row) -> bool {
    let Some(first) = row.line.spans.first().filter(|span| span.style == Style::new()) else { return false };
    let is_numbered =
        first.content.split_once(". ").is_some_and(|(number, _)| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()));
    is_numbered || first.content.starts_with(['•', '☐', '☑'])
}

fn indented(rows: Vec<Row>, first: Span<'static>) -> Vec<Row> {
    let mut first = Some(first);
    rows.into_iter().map(|row| row.prefixed(first.take().unwrap_or(Span::raw("  ")))).collect()
}

impl Cell {
    pub fn answer(source: impl Into<String>) -> Self {
        Self::Answer { source: source.into(), live: None }
    }

    /// A skill that the user or the agent uses, with its text behind it.
    pub fn skill(title: Line<'static>, text: &str) -> Self {
        Self::Event { icon: Icon::Done, title, details: split_header(text.trim_start_matches('\u{feff}')).1.trim().into() }
    }

    /// Whether this is a thought or a call that folds into one line with its neighbours.
    pub fn is_step(&self) -> bool {
        let is_shown = |result: &ToolResult| matches!(result.status, ToolStatus::Rejected | ToolStatus::NotRun);
        match self {
            Self::Thinking { .. } => true,
            Self::Tool(tool) => {
                counted(&tool.name).is_some()
                    && !tool.result.as_ref().is_some_and(is_shown)
                    && tool.skill.is_none()
                    && tool.memory.is_none()
            }
            _ => false,
        }
    }

    pub fn is_thought(&self) -> bool {
        matches!(self, Self::Thinking { .. })
    }

    /// Whether the icon blinks, for a call that runs and a thought that is arriving.
    pub fn blinks(&self) -> bool {
        self.is_running() || matches!(self, Self::Thinking { live: true, .. })
    }

    pub fn is_unfinished(&self) -> bool {
        matches!(self, Self::Tool(tool) if tool.result.is_none())
    }

    /// Whether the cell changes while time passes.
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Tool(tool) if tool.is_running())
    }

    /// About how many rows the cell has, only from the length of its text.
    pub fn estimate(&self, width: usize, expanded: bool) -> usize {
        match self {
            Self::Prompt(text) => 2 + estimate(text.len(), width),
            Self::Task(text) => 3 + estimate(text.len(), width),
            Self::Answer { source, .. } => estimate(source.len(), width),
            Self::Note(text) | Self::Problem { text, .. } => estimate(text.len(), width),
            Self::Thinking { text, .. } if expanded => 1 + estimate(text.len(), width),
            Self::Event { details, .. } if expanded => 1 + estimate(details.len(), width),
            Self::Thinking { .. } | Self::Event { .. } | Self::Timing(_) => 1,
            Self::Tool(tool) => tool.estimate(width, expanded),
            Self::Header(lines) => lines.len().max(LOGO.len()),
        }
    }

    pub fn recolor(&mut self) {
        if let Self::Answer { live: Some(stream), .. } = self {
            stream.recolor();
        }
    }

    pub fn rows(&mut self, width: usize, expanded: bool) -> Vec<Row> {
        let inner = width.saturating_sub(2).max(1);
        match self {
            Self::Prompt(text) => prompt_rows(text, width, None),
            Self::Task(text) => prompt_rows(text, width, Some(FROM_MAIN)),
            Self::Thinking { text, live, cleaned } => {
                let label = if *live { "Thinking".into() } else { format!("Thought · {}", count_tokens(tokens(text.len()))) };
                let label = Row::new(Span::styled(label, dim())).toggling();
                if *live {
                    let mut rows = vec![label.prefixed(Span::styled("• ", dim()))];
                    if expanded {
                        rows.extend(cleaned.expanded(text, inner));
                    } else {
                        // A delta only cleans and wraps the line that is still growing.
                        let (text, lines) = cleaned.clean(text);
                        let mut tail = tail(text, lines, inner, THINKING_ROWS, dim());
                        tail.retain(|row| row.join != Join::Decoration);
                        rows.extend(tail.into_iter().map(|row| row.prefixed(Span::raw("  "))));
                    }
                    rows
                } else if expanded {
                    let mut rows = vec![label];
                    let text = plain(text);
                    rows.extend(text.trim().lines().flat_map(|line| text_rows(line, inner, dim())));
                    indented(rows, Span::styled("• ", dim()))
                } else {
                    vec![label.prefixed(Span::styled("• ", dim()))]
                }
            }
            Self::Answer { source, live } => {
                let rows = match live {
                    Some(stream) => stream.rows(inner).to_vec(),
                    None => markdown::render(source, inner),
                };
                // The first item of a list has a marker of its own.
                let is_list = rows.first().is_some_and(is_item);
                indented(rows, if is_list { Span::raw("  ") } else { Span::styled("• ", dim()) })
            }
            Self::Tool(tool) => tool.rows(width, expanded),
            Self::Event { icon, title, details } => {
                let mut rows = wrap(title, width, &[icon.span(), Span::raw(" ")], &[Span::raw("  ")]);
                rows.iter_mut().for_each(|row| row.toggles = !details.is_empty());
                if expanded && !details.is_empty() {
                    rows.extend(markdown::render(details, inner).into_iter().map(|row| row.prefixed(Span::styled("│ ", dim()))));
                }
                rows
            }
            Self::Header(lines) => header_rows(lines, width),
            Self::Note(text) => {
                let rows = plain(text).lines().flat_map(|line| text_rows(line, inner, dim())).collect();
                indented(rows, Span::raw("  "))
            }
            Self::Problem { text, severe } => {
                let icon = if *severe { Icon::Failed } else { Icon::Stopped }.span();
                let rows = plain(text).lines().flat_map(|line| text_rows(line, inner, icon.style)).collect();
                indented(rows, Span::styled(format!("{} ", icon.content), icon.style))
            }
            Self::Timing(text) => vec![Row { gutter: 2, ..Row::new(Span::styled(format!("  {text}"), dim())) }],
        }
    }
}

/// A submitted prompt looks like the input box it came from. A line above it says when the user has not written it.
fn prompt_rows(text: &str, width: usize, author: Option<&str>) -> Vec<Row> {
    let background = Style { bg: theme().prompt_bg, ..Style::new() };
    let first = [Span::styled("› ", bold().patch(dim()))];
    let rest = [Span::raw("  ")];
    let mut rows: Vec<Row> = Vec::new();
    for line in plain(text).trim_end().lines() {
        let gutter = if rows.is_empty() { &first } else { &rest };
        rows.extend(wrap(&Line::raw(line.to_string()), width.saturating_sub(1).max(1), gutter, &rest));
    }
    if let Some(author) = author {
        // The style of the line is that of the block, so the text has its own.
        rows.insert(0, Row::decoration(Span::styled(format!("  {author}"), dim())));
    }
    if theme().prompt_bg.is_some() {
        rows.insert(0, Row::decoration(Line::default()));
        rows.push(Row::decoration(Line::default()));
    }
    for row in &mut rows {
        row.line.style = background;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_shown_as_the_user_knows_them() {
        let shown = |path: &str| short_path(path, Path::new("/work/app"));
        assert_eq!([shown("/work/app/src/a.rs"), shown("/work/app"), shown("src/a.rs")], ["src/a.rs", ".", "src/a.rs"]);
        assert_eq!([shown("/work/app2/a.rs"), shown("../b")], ["/work/app2/a.rs", "../b"]);
    }

    #[test]
    fn a_collapsed_diff_has_few_rows_and_says_what_is_missing() {
        let shown = |new: &str| {
            let tool = Tool::new("", "write", "{}", Path::new("/"));
            let rows = tool.diff_rows(&crate::diff::diff("", new, 3), 50, false);
            (rows.len(), rows.last().unwrap().line.to_string())
        };
        assert_eq!(shown(&"a\n".repeat(41)), (41, "… 1 more line · ctrl+o expand".into()));
        assert_eq!(shown(&"word ".repeat(1000)), (41, "… rest of the line · ctrl+o expand".into()));
    }

    #[test]
    fn the_text_of_the_header_is_beside_the_logo_or_below_it() {
        let shown = |lines: usize, width: usize| -> Vec<String> {
            let lines = (0..lines).map(|line| Line::raw(format!("line {line}"))).collect();
            Cell::Header(lines).rows(width, false).iter().map(|row| row.line.to_string().trim_end().to_string()).collect()
        };
        let logo = |row: usize| format!("  {}", LOGO[row]);
        let beside = shown(7, 60);
        assert_eq!(
            (beside.len(), &beside[0], &beside[6]),
            (7, &format!("{}   line 0", logo(0)), &format!("{}line 6", " ".repeat(LOGO_WIDTH)))
        );
        assert_eq!(shown(1, 60)[1..], [1, 2, 3, 4, 5].map(logo));
        assert_eq!(shown(1, 40)[5..], [logo(5), String::new(), "  line 0".into()]);
        assert_eq!(shown(1, 20), ["", "  line 0"]);
    }

    #[test]
    fn long_lines_are_complete_when_open_and_show_their_end_in_a_preview() {
        let shown =
            |cell: &mut Cell, expanded| cell.rows(60, expanded).iter().map(|row| row.line.to_string()).collect::<Vec<_>>().join("\n");
        let long = |start: &str, end: &str| format!("{start}{}{end}", "word ".repeat(2000));

        let mut tool = Tool::new("1", "bash", &Tool::shell_arguments(&long("echo ", ";LAST")), Path::new(""));
        tool.output = long("START ", "END");
        let mut command = Cell::Tool(Box::new(tool));
        let preview = shown(&mut command, false);
        assert!(preview.contains("more of the call") && preview.contains("start of the line") && preview.ends_with("END"));
        let open = shown(&mut command, true);
        assert!(open.contains(";LAST") && open.contains("START") && open.ends_with("END"));

        let mut thought = Cell::Thinking { text: long("START ", "END"), live: true, cleaned: Default::default() };
        assert!(shown(&mut thought, false).ends_with("END") && shown(&mut thought, true).contains("START"));
    }

    #[test]
    fn a_read_call_shows_the_lines_that_were_read() {
        let read = |offset: u64, limit: u64| {
            let arguments = json!({ "path": "Cargo.toml", "offset": offset, "limit": limit });
            let cwd = Path::new(env!("CARGO_MANIFEST_DIR"));
            let content = crate::tools::read::run(arguments.clone(), cwd).unwrap().content;
            let mut tool = Tool::new("1", "read", &arguments.to_string(), cwd);
            tool.result = Some(ToolResult::new("1", "read", ToolStatus::Completed, content));
            tool.rows(80, false).iter().map(|row| row.line.to_string()).collect::<Vec<_>>()
        };
        // The last of these lines is blank, and a note follows it.
        assert_eq!(read(0, 9), ["✓ read Cargo.toml:1-9", "╰ 9 lines · Took 0.0s"]);
        assert_eq!(read(3, 2), ["✓ read Cargo.toml:3-4", "╰ 2 lines · Took 0.0s"]);
        assert_eq!(read(0, 0)[0], "✓ read Cargo.toml");
        assert_eq!(read(2, u64::MAX)[0], "✓ read Cargo.toml:2-2001");

        let mut skill = Tool::new("1", "read", r#"{"path":"a","line_numbers":true}"#, Path::new(""));
        skill.skill = Some("coding".into());
        skill.result = Some(ToolResult::new("1", "read", ToolStatus::Completed, vec![Part::text("1:---\n2:name: coding\n3:---")]));
        let rows: Vec<String> = skill.rows(80, true).iter().map(|row| row.line.to_string()).collect();
        assert_eq!(rows, ["✓ skill coding", "│ 1:---", "│ 2:name: coding", "│ 3:---", "╰ 3 lines · Took 0.0s"]);

        let shown = |status, text: &str| {
            let mut tool = Tool::new("1", "read", r#"{"path":"a"}"#, Path::new(""));
            tool.result = Some(ToolResult::new("1", "read", status, vec![Part::text(text)]));
            tool.rows(80, true).iter().map(|row| row.line.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(shown(ToolStatus::Completed, EMPTY_FILE), ["✓ read a", "│ (empty file)", "╰ Took 0.0s"]);
        // Without a status, the frame ends with the output.
        assert_eq!(shown(ToolStatus::NotRun, "Not run."), ["■ read a", "╰ Not run."]);

        let bash = json!({ "command": "ls", "timeout": 0 }).to_string();
        assert_eq!(summary("bash", &bash, Path::new(""), true), "ls");
    }

    #[test]
    fn an_answer_that_starts_with_a_list_has_one_marker() {
        let first = |source: &str| Cell::answer(source).rows(40, false)[0].line.to_string();
        assert_eq!([first("- one\n- two"), first("1. one"), first("- [ ] one")], ["  • one", "  1. one", "  ☐ one"]);
        assert_eq!([first("One. Two"), first("2 of 3"), first("## 1. One")], ["• One. Two", "• 2 of 3", "• 1. One"]);
    }

    #[test]
    fn a_live_thought_shows_the_text_that_cleaning_it_at_once_would_give() {
        let deltas = [
            "  Th",
            "inking\n",
            "hard\tly\n",
            "  \n",
            "a\rb\n",
            "\x1b[31mred\x1b[0m\n",
            "\x1b]8;;x\x07link\n",
            "end\n\x1b[3",
            "more\n\n",
            "\n",
            // A sequence that is cut at the end of a frame and reaches over the line break of the next one.
            "\x1b]8;;cut",
            "ted\n",
            " \n",
            "over \n",
            "and\n\nout\n",
        ];
        let mut cleaned = Cleaned::default();
        let mut source = String::new();
        for delta in deltas {
            source.push_str(delta);
            let (text, lines) = cleaned.clean(&source);
            assert_eq!(text, plain(&source));
            assert_eq!(lines, text.trim_end().lines().count());

            let shown: Vec<String> = cleaned.expanded(&source, 40).iter().map(|row| row.line.to_string()).collect();
            let reference: Vec<String> = plain(&source)
                .trim()
                .lines()
                .flat_map(|line| text_rows(line, 40, dim()))
                .map(|row| row.prefixed(Span::raw("  ")).line.to_string())
                .collect();
            assert_eq!(shown, reference);
        }
    }
}
