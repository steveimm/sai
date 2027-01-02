use std::cmp::Reverse;
use std::path::Path;

use chrono::{DateTime, Local};
use ratatui::text::{Line, Span};

use crate::agent::Agent;
use crate::agent::prompt;
use crate::config::Kind;
use crate::llm::limits::Limit;
use crate::llm::message::{Message, ToolResult, Usage};
use crate::mcp::ServerInfo;
use crate::session::{self, Session};
use crate::text::{clip, count_tokens, format_cost, format_tokens, plural, single_line, tokens};
use crate::tools;
use crate::tui::cell::summary;
use crate::tui::row;
use crate::tui::theme::{bold, dim, urgency};
use crate::tui::transcript::prompt_text;

/// How much of a message or call is enough to recognize it.
const MAX_NAME: usize = 40;

/// A part of what a request consists of, with a rough size.
struct Part {
    name: &'static str,
    tokens: u64,
    /// The largest thing in it that the user can change.
    largest: Option<(String, u64)>,
}

/// What fills the context window and what the session has used so far.
pub fn lines(agent: &Agent) -> Vec<Line<'static>> {
    let mut lines = context_lines(agent);
    let models = by_model(&agent.session());
    let cost: f64 = models.iter().map(|(.., usage)| usage.cost).sum();
    let title = Line::from(vec![Span::styled("Tokens of this session", bold()), Span::styled(cost_of(cost), dim())]);
    lines.extend([Line::default(), title]);
    if models.is_empty() {
        lines.push(Line::styled("No requests were counted yet.", dim()));
    }
    for (model, requests, usage) in models {
        let count = format!(" · {}", plural(requests, "request", "requests"));
        let used = match usage.total() {
            0 => "  The server reported no tokens.".into(),
            _ => used_line(&usage),
        };
        lines.push(vec![Span::raw(single_line(&model)), Span::styled(count, dim())].into());
        lines.push(Line::styled(used, dim()));
    }
    for (kind, title) in [(Kind::ClaudeCode, "Limits of the Claude plan"), (Kind::Codex, "Limits of the Codex plan")] {
        if let Some(limits) = agent.shared.limits(kind) {
            lines.extend(limit_lines(title, &limits.current()));
        }
    }
    lines
}

/// The line about the tokens of one model. Many servers report no cache, or only what was read from it.
fn used_line(usage: &Usage) -> String {
    let cache: String = [(usage.cached, "cached"), (usage.written, "written")]
        .into_iter()
        .filter(|(tokens, _)| *tokens > 0)
        .map(|(tokens, name)| format!(", {} {name}", format_tokens(tokens)))
        .collect();
    format!("  {} input{cache} · {} output{}", format_tokens(usage.input), format_tokens(usage.output), cost_of(usage.cost))
}

fn limit_lines(title: &'static str, limits: &[Limit]) -> Vec<Line<'static>> {
    if limits.is_empty() {
        return Vec::new();
    }
    let width = limits.iter().map(|limit| row::width(&limit.name)).max().unwrap_or(0);
    let mut lines = vec![Line::default(), Line::styled(title, bold())];
    lines.extend(limits.iter().map(|limit| {
        let today = Local::now().date_naive();
        let time = |reset: DateTime<Local>| reset.format(if reset.date_naive() == today { "%-I:%M %p" } else { "%b %-d, %-I:%M %p" });
        let reset = limit.reset.map_or_else(String::new, |reset| format!(" · resets {}", time(reset)));
        let padding = " ".repeat(width - row::width(&limit.name) + 6 - percent(limit).width());
        Line::from(vec![Span::raw(limit.name.clone() + &padding), percent(limit), Span::styled(reset, dim())])
    }));
    lines
}

/// The tokens in use in the color of their urgency, and the size of the window. None without a model.
pub fn context(agent: &Agent) -> Option<[Span<'static>; 2]> {
    let (used, window) = agent.context();
    let percent = (used * 100).checked_div(window)?;
    Some([Span::styled(format_tokens(used), urgency(percent)), Span::styled(format!("/{}", format_tokens(window)), dim())])
}

/// How much of a limit is used up, in the color of its urgency.
pub fn percent(limit: &Limit) -> Span<'static> {
    Span::styled(format!("{}%", limit.percent), urgency(limit.percent))
}

/// The end of a line with the cost, when there is one.
fn cost_of(dollars: f64) -> String {
    if dollars > 0.0 { format!(" · {}", format_cost(dollars)) } else { String::new() }
}

/// The requests and tokens of the session, its subagents and its side chats for each model, the largest first.
fn by_model(session: &Session) -> Vec<(String, usize, Usage)> {
    let mut models: Vec<(String, usize, Usage)> = Vec::new();
    for (model, usage, late) in session::usages(session) {
        let index = models.iter().position(|(name, ..)| *name == model).unwrap_or_else(|| {
            models.push((model, 0, Usage::default()));
            models.len() - 1
        });
        let (_, requests, sum) = &mut models[index];
        *requests += usize::from(!late);
        *sum += usage;
    }
    models.sort_by_key(|(.., usage)| Reverse(usage.total()));
    models
}

fn context_lines(agent: &Agent) -> Vec<Line<'static>> {
    let total = agent.update_context();
    let used = if agent.count_context().1 == 0 { format_tokens(total) } else { format!("about {}", format_tokens(total)) };
    let title = match agent.context().1 {
        0 => format!(" · {used} tokens"),
        window => format!(" · {used} of {}", count_tokens(window)),
    };

    let parts = parts(agent);
    // The server counts only the whole, so the estimates of the parts are scaled to it.
    let sum = parts.iter().map(|part| part.tokens).sum::<u64>().max(1);
    let about = |size: u64| format!("about {}", format_tokens(size * total / sum));
    let mut lines = vec![Line::from(vec![Span::styled("Context", bold()), Span::styled(title, dim())])];
    for Part { name, tokens, largest } in parts.into_iter().filter(|part| part.tokens > 0) {
        lines.push(format!("{name:<16}{}", about(tokens)).into());
        lines.extend(largest.map(|(what, size)| Line::styled(format!("  largest: {what}, {}", about(size)), dim())));
    }
    lines
}

fn parts(agent: &Agent) -> Vec<Part> {
    let largest = |sizes: Vec<(String, u64)>| sizes.into_iter().max_by_key(|(_, size)| *size).filter(|(_, size)| *size > 0);
    let additions = prompt::additions(&agent.cwd(), &agent.named_skills());
    let additions = additions.into_iter().map(|(name, bytes)| (name, tokens(bytes))).collect();

    let declared = tools::definitions(agent);
    let server = |server: ServerInfo| {
        let definitions = server.tools.iter().filter_map(|tool| tool.definition.as_ref());
        (server.name, tools::estimate(definitions.filter(|definition| declared.contains(definition))))
    };
    let servers: Vec<(String, u64)> = agent.shared.mcp.servers().into_iter().map(server).collect();
    let of_servers: u64 = servers.iter().map(|(_, size)| size).sum();

    let session = agent.session();
    let context = session.context();
    let messages: Vec<&Message> = context.iter().map(|(_, message)| message.as_ref()).collect();
    let heaviest = messages.iter().max_by_key(|message| message.estimate());
    let conversation = messages.iter().map(|message| message.estimate()).sum();
    vec![
        Part { name: "Instructions", tokens: tokens(agent.system().len()), largest: largest(additions) },
        Part { name: "Built-in tools", tokens: tools::estimate(&declared).saturating_sub(of_servers), largest: None },
        Part { name: "MCP tools", tokens: of_servers, largest: largest(servers) },
        Part {
            name: "Conversation",
            tokens: conversation,
            largest: heaviest.map(|message| (name_of(message, &messages, &agent.cwd()), message.estimate())),
        },
    ]
}

/// How the user recognizes a message.
fn name_of(message: &Message, messages: &[&Message], cwd: &Path) -> String {
    let quoted = |text: &str| format!("\"{}\"", clip(&single_line(text), MAX_NAME));
    match message {
        Message::User { content } => format!("your message {}", quoted(&prompt_text(content))),
        Message::Shell { command, .. } => format!("the output of {}", quoted(command)),
        Message::Tool(ToolResult { call_id, name, .. }) => {
            let calls = messages.iter().filter_map(|message| match message {
                Message::Assistant(message) => Some(&message.tool_calls),
                _ => None,
            });
            let call = calls.flatten().find(|call| call.id == *call_id);
            let what = call.map(|call| summary(name, &call.arguments, cwd, false)).unwrap_or_default();
            let quoted = if what.is_empty() { String::new() } else { format!(" {}", quoted(&what)) };
            format!("the result of {name}{quoted}")
        }
        Message::Assistant(_) => "a response of the model".into(),
        Message::Updates { .. } => "updates of background tasks".into(),
        Message::Subagents { .. } => "answers of subagents".into(),
        Message::Task { .. } => "a task of the main agent".into(),
        Message::Summary { .. } => "the summary of earlier messages".into(),
        Message::Memory { .. } => "the list of notes".into(),
        Message::Note { .. } | Message::Servers { .. } | Message::Skills { .. } | Message::Interrupted => "a note of sai".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Entry;

    #[test]
    fn a_late_cost_is_not_a_request_but_an_interrupted_one_is() {
        let mut session = Session::new(Path::new("/"));
        let answered = Usage { input: 427, output: 20, ..Usage::default() };
        let only_cost = Usage { cost: 1.0, ..Usage::default() };
        for (usage, late) in [(answered, false), (only_cost, false), (only_cost, true)] {
            session.push(Entry::Usage { model: "m".into(), usage, late }).unwrap();
        }
        assert_eq!(by_model(&session), [("m".into(), 2, Usage { cost: 2.0, ..answered })]);
    }

    #[test]
    fn the_cache_is_shown_only_when_the_server_reported_it() {
        let usage = |cached, written| Usage { input: 120_000, cached, written, output: 4_000, ..Usage::default() };
        assert_eq!(used_line(&usage(0, 0)), "  120k input · 4.0k output");
        assert_eq!(used_line(&usage(90_000, 8_000)), "  120k input, 90k cached, 8.0k written · 4.0k output");
        assert_eq!(used_line(&usage(90_000, 0)), "  120k input, 90k cached · 4.0k output");
    }
}
