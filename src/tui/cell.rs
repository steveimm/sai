use std::sync::LazyLock;
use std::time::{Duration, Instant};

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::message::{ToolResult, ToolStatus, text_of};
use crate::text::{format_seconds, format_tokens, head_str, plain, plural, single_line, tokens};
use crate::tui::diff::{self, DiffLine};
use crate::tui::markdown::{self, Stream};
use crate::tui::row::{Join, Row, truncate, wrap};
use crate::tui::theme::{ALT, accent, bold, dim, error, hint, success, theme, warning};

/// The name of commands that the user runs with `!`.
pub const SHELL: &str = "!";
/// Rows of output in a collapsed cell.
const PREVIEW_ROWS: usize = 10;
const DIFF_ROWS: usize = 40;
const COMMAND_ROWS: usize = 5;
const THINKING_ROWS: usize = 4;
/// Longer lines are cut before wrapping, because one line can hold a whole file.
const MAX_LINE: usize = 4000;

/// One block of the transcript.
pub enum Cell {
    Prompt(String),
    Thinking {
        text: String,
        live: bool,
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
    Lines(Vec<Line<'static>>),
    Note(String),
    Problem {
        text: String,
        severe: bool,
    },
    Timing(String),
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
}

pub struct Tool {
    pub id: String,
    pub name: String,
    /// The arguments as JSON, incomplete while they are being received.
    pub arguments: String,
    pub started: Option<Instant>,
    pub result: Option<ToolResult>,
    pub output: String,
    pub note: Option<String>,
    /// Whether alt+b would move this command to the background.
    pub can_move: bool,
}

impl Tool {
    pub fn new(id: &str, name: &str, arguments: &str) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
            started: None,
            result: None,
            output: String::new(),
            note: None,
            can_move: false,
        }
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
                ToolStatus::NotRun => Icon::Stopped,
                ToolStatus::Failed | ToolStatus::Rejected => Icon::Failed,
            },
            (None, Some(_)) => Icon::Running,
            (None, None) => Icon::Waiting,
        }
    }

    fn rows(&self, width: usize, expanded: bool) -> Vec<Row> {
        let mut rows = self.header(width, expanded);
        let mut body = self.body(width.saturating_sub(2).max(1), expanded);
        let status = self.status();
        let closed = !status.spans.is_empty();
        if closed {
            body.push(Row::new(truncate(&status, width.saturating_sub(2))));
        }
        let last = body.len().saturating_sub(1);
        rows.extend(body.into_iter().enumerate().map(|(index, row)| {
            let bar = if index == last && closed { "╰ " } else { "│ " };
            row.prefixed(Span::styled(bar, dim()))
        }));
        rows
    }

    fn header(&self, width: usize, expanded: bool) -> Vec<Row> {
        let summary = summary(&self.name, &self.arguments, expanded);
        let gutter = [self.icon().span(), Span::raw(" ")];
        let lines: Vec<&str> = summary.lines().collect();
        let mut rows = Vec::new();
        for (index, line) in lines.iter().enumerate().take(if expanded { usize::MAX } else { COMMAND_ROWS }) {
            let line = Span::raw(plain(head_str(line, MAX_LINE)));
            let (line, first) = match index {
                0 => (Line::from(vec![Span::styled(self.name.clone(), bold()), Span::raw(" "), line]), gutter.as_slice()),
                _ => (Line::from(line), &[Span::raw("  ")][..]),
            };
            rows.extend(wrap(&line, width, first, &[Span::raw("  ")]));
        }
        if rows.is_empty() {
            rows.push(Row::new(Line::from(vec![gutter[0].clone(), Span::raw(" "), Span::styled(self.name.clone(), bold())])));
        }
        let shown = if expanded { rows.len() } else { rows.len().min(COMMAND_ROWS) };
        if shown < rows.len() || (!expanded && lines.len() > COMMAND_ROWS) {
            rows.truncate(shown);
            rows.push(more("  ", "more of the call"));
        }
        rows
    }

    fn body(&self, width: usize, expanded: bool) -> Vec<Row> {
        let Some(result) = &self.result else {
            let limit = if expanded { usize::MAX } else { PREVIEW_ROWS };
            return tail_rows(&plain(&self.output), width, limit, Style::new());
        };
        if !result.diff.is_empty() {
            return self.diff_rows(&result.diff, width, expanded);
        }

        let output = plain(&text_of(&result.content));
        let output = output.trim_matches('\n');
        let failed = result.status != ToolStatus::Completed;
        // The status line already says who rejected the call.
        if result.status == ToolStatus::Rejected && result.note.is_some() {
            return Vec::new();
        }
        // Files are on disk and tasks have a list of their own, so these are only shown on demand.
        let on_demand = matches!(self.name.as_str(), "read" | "subagent" | "bg_process" | "bg_watch");
        if output.is_empty() || (on_demand && !expanded && !failed) {
            return Vec::new();
        }
        let limit = if expanded { usize::MAX } else { PREVIEW_ROWS };
        // Failures of tools are one sentence. A failed command has output of its own.
        let style = if failed && !self.is_command() { error() } else { Style::new() };
        if self.is_command() { tail_rows(output, width, limit, style) } else { head_rows(output, width, limit, style) }
    }

    fn diff_rows(&self, lines: &[DiffLine], width: usize, expanded: bool) -> Vec<Row> {
        let path = argument(&self.arguments, "path").unwrap_or_default();
        let shown = if expanded { lines } else { &lines[..lines.len().min(DIFF_ROWS)] };
        let mut rows = diff::render(shown, &path, width);
        if shown.len() < lines.len() {
            rows.push(more("", &format!("{} more lines", lines.len() - shown.len())));
        }
        rows
    }

    fn status(&self) -> Line<'static> {
        let mut parts: Vec<Vec<Span<'static>>> = Vec::new();
        let mut text = |text: String| parts.push(vec![Span::styled(text, dim())]);
        match (&self.result, self.started) {
            (Some(result), _) => {
                if !result.diff.is_empty() {
                    let (added, removed) = diff::counts(&result.diff);
                    text(format!("+{added} -{removed}"));
                } else if self.name == "read" && result.status == ToolStatus::Completed {
                    text(plural(text_of(&result.content).lines().count(), "line", "lines"));
                }
                if !matches!(result.status, ToolStatus::NotRun | ToolStatus::Rejected) {
                    text(format!("Took {}", format_seconds(Duration::from_millis(result.duration_ms))));
                }
            }
            (None, Some(started)) => text(format!("Elapsed {}", format_seconds(started.elapsed()))),
            (None, None) => {}
        }
        if let Some(note) = self.result.as_ref().and_then(|result| result.note.as_ref()).or(self.note.as_ref()) {
            text(note.clone());
        }
        if self.can_move && self.result.is_none() {
            parts.push(hint(&format!("{ALT}+b"), "send to background").to_vec());
        }
        Line::from(parts.join(&Span::styled(" · ", dim())))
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

/// What a call does, in the words of its main argument.
pub fn summary(name: &str, arguments: &str, expanded: bool) -> String {
    let get = |name: &str| argument(arguments, name);
    let parsed: Map<String, Value> = serde_json::from_str(arguments).unwrap_or_default();
    let number = |name: &str| parsed.get(name).and_then(Value::as_u64);
    match name {
        "bash" | SHELL => {
            let timeout = number("timeout").map(|seconds| format!(" (timeout {seconds}s)")).unwrap_or_default();
            format!("{}{timeout}", get("command").unwrap_or_default())
        }
        "read" => {
            let start = number("offset").unwrap_or(1);
            let range = match number("limit") {
                Some(limit) => format!(":{start}-{}", start + limit.saturating_sub(1)),
                None if start > 1 => format!(":{start}"),
                None => String::new(),
            };
            format!("{}{range}", get("path").unwrap_or_default())
        }
        "edit" | "write" => get("path").unwrap_or_default(),
        "grep" | "find" => {
            let place = get("path").map(|path| format!(" in {path}")).unwrap_or_default();
            let glob = get("glob").map(|glob| format!(" ({glob})")).unwrap_or_default();
            format!("{}{place}{glob}", get("pattern").unwrap_or_default())
        }
        "web_search" => get("query").unwrap_or_default(),
        "web_fetch" => {
            let find = get("find").map(|find| format!(" ({find})")).unwrap_or_default();
            format!("{}{find}", get("url").unwrap_or_default())
        }
        "subagent" | "bg_process" | "bg_watch" if !expanded => {
            let what = ["title", "label", "command", "instruction", "id"].iter().find_map(|name| get(name));
            format!("{} {}", get("action").unwrap_or_default(), single_line(&what.unwrap_or_default()))
        }
        _ => {
            let value = |value: &Value| value.as_str().map_or_else(|| value.to_string(), String::from);
            let pairs = parsed.iter().map(|(name, field)| match expanded {
                true => format!("\n{name}: {}", value(field)),
                false => format!("{name}={}", single_line(&value(field))),
            });
            let text = pairs.collect::<Vec<_>>().join(if expanded { "" } else { " " });
            if expanded || text.len() <= 200 { text } else { format!("{}…", head_str(&text, 200)) }
        }
    }
}

fn more(indent: &str, what: &str) -> Row {
    let mut spans = vec![Span::styled(format!("{indent}… {what} · "), dim())];
    spans.extend(hint("ctrl+o", "expand"));
    Row::decoration(spans)
}

fn text_rows(line: &str, width: usize, style: Style) -> Vec<Row> {
    wrap(&Line::styled(head_str(line, MAX_LINE).to_string(), style), width, &[], &[])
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
    if rows.len() > limit || left > 0 {
        rows.truncate(limit);
        let what = if left > 0 { plural(left, "more line", "more lines") } else { "rest of the line".into() };
        rows.push(more("", &what));
    }
    rows
}

/// The last rows of an output, because that is where commands report their result.
fn tail_rows(text: &str, width: usize, limit: usize, style: Style) -> Vec<Row> {
    let mut lines = text.trim_end().lines().rev();
    let mut left = lines.clone().count();
    let mut rows: Vec<Row> = Vec::new();
    while rows.len() < limit
        && let Some(line) = lines.next()
    {
        rows.extend(text_rows(line, width, style).into_iter().rev());
        left -= 1;
    }
    let cut = rows.len() > limit;
    rows.truncate(limit);
    if cut || left > 0 {
        let what = if left > 0 { plural(left, "earlier line", "earlier lines") } else { "start of the line".into() };
        rows.push(more("", &what));
    }
    rows.reverse();
    rows
}

fn indented(rows: Vec<Row>, first: Span<'static>) -> Vec<Row> {
    let mut first = Some(first);
    rows.into_iter().map(|row| row.prefixed(first.take().unwrap_or(Span::raw("  ")))).collect()
}

impl Cell {
    pub fn answer(source: impl Into<String>) -> Self {
        Self::Answer { source: source.into(), live: None }
    }

    /// Whether the cell changes while time passes.
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Tool(tool) if tool.is_running())
    }

    /// Whether ctrl+o or a click shows more of this cell.
    pub fn is_expandable(&self) -> bool {
        match self {
            Self::Thinking { live, .. } => !live,
            Self::Tool(_) => true,
            Self::Event { details, .. } => !details.is_empty(),
            _ => false,
        }
    }

    pub fn rows(&mut self, width: usize, expanded: bool) -> Vec<Row> {
        let inner = width.saturating_sub(2).max(1);
        match self {
            Self::Prompt(text) => prompt_rows(text, width),
            Self::Thinking { text, live } => {
                let label = if *live { "Thinking".into() } else { format!("Thought · {} tokens", format_tokens(tokens(text.len()))) };
                let mut rows = vec![Row::new(Span::styled(label, dim()))];
                let text = plain(text);
                if *live {
                    let mut tail = tail_rows(&text, inner, THINKING_ROWS, dim());
                    tail.retain(|row| row.join != Join::Decoration);
                    rows.extend(tail);
                } else if expanded {
                    rows.extend(text.trim().lines().flat_map(|line| text_rows(line, inner, dim())));
                }
                indented(rows, Span::styled("• ", dim()))
            }
            Self::Answer { source, live } => {
                let rows = match live {
                    Some(stream) => stream.rows(inner).to_vec(),
                    None => markdown::render(source, inner),
                };
                indented(rows, Span::styled("• ", dim()))
            }
            Self::Tool(tool) => tool.rows(width, expanded),
            Self::Event { icon, title, details } => {
                let mut rows = wrap(title, width, &[icon.span(), Span::raw(" ")], &[Span::raw("  ")]);
                if expanded && !details.is_empty() {
                    rows.extend(markdown::render(details, inner).into_iter().map(|row| row.prefixed(Span::styled("│ ", dim()))));
                }
                rows
            }
            Self::Lines(lines) => lines.iter().flat_map(|line| wrap(line, width, &[Span::raw("  ")], &[Span::raw("  ")])).collect(),
            Self::Note(text) => wrap(&Line::styled(plain(text), dim()), width, &[Span::raw("  ")], &[Span::raw("  ")]),
            Self::Problem { text, severe } => {
                let style = if *severe { error() } else { warning() };
                let text = plain(text);
                let rows = text.lines().flat_map(|line| text_rows(line, inner, style)).collect();
                indented(rows, Span::styled("■ ", style))
            }
            Self::Timing(text) => vec![Row { gutter: 2, ..Row::new(Span::styled(format!("  {text}"), dim())) }],
        }
    }
}

/// A submitted prompt looks like the input box it came from.
fn prompt_rows(text: &str, width: usize) -> Vec<Row> {
    let background = Style { bg: theme().prompt_bg, ..Style::new() };
    let first = [Span::styled("› ", bold().patch(dim()))];
    let rest = [Span::raw("  ")];
    let mut rows: Vec<Row> = Vec::new();
    for line in plain(text).trim_end().lines() {
        let gutter = if rows.is_empty() { &first } else { &rest };
        rows.extend(wrap(&Line::raw(line.to_string()), width.saturating_sub(1).max(1), gutter, &rest));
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
