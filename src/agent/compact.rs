use std::borrow::Cow;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::agent::{Agent, Event, estimate};
use crate::llm::message::{Message, Stop, first_unseen, push_user, to_wire};
use crate::llm::{Delta, Failure, Request};
use crate::session::Entry;
use crate::text::{middle_cut, tokens};
use crate::tools;

const PROMPT: &str = include_str!("prompts/compact.md");
/// Comes first, because a model can ignore it at the end of the instruction.
/// The message before it can be a request of the user that is still open, and both are sent as one message.
const NOT_THE_USER: &str = "Everything from here on comes from sai and not from the user, so leave it out of the summary. \
What the user said before it stays part of the conversation.\n\n";
const ONLY_TEXT: &str = "\n\nOutput only the summary as plain text and do not call any tool.";
const CUT: &str = "The summary was cut by the output limit.";
/// How long one text may be when the summary request itself does not fit, tried in this order.
const SHORT_TEXTS: [usize; 3] = [16_000, 4_000, 1_000];

impl Agent {
    /// Whether there are messages that are old enough for a summary.
    pub fn can_compact(&self) -> bool {
        self.cut(&self.session().context(), false).is_some()
    }

    /// How many messages at the start a summary would replace. None when there are only earlier summaries.
    fn cut(&self, context: &[(usize, Cow<Message>)], was_refused: bool) -> Option<usize> {
        let (used, window) = self.context();
        // What was refused is larger than the real window, which the server may not have named.
        let most = if was_refused { window.min(used.max(estimate(context))) } else { window };
        let mut cuts = vec![cut_point(context, self.shared.config().compaction.keep(most), most / 2)];
        if was_refused {
            // It has to get shorter. When nothing older is left, only the last step stays, and in the end nothing.
            cuts.extend([cut_point(context, 0, most / 2), context.len()]);
            // What the model has not seen yet goes after all the rest, unless it is too long by itself.
            let new = unseen_step(context);
            if used.saturating_sub(estimate(&context[..new])) < window {
                cuts = cuts.iter().map(|cut| new.min(*cut)).chain(cuts.clone()).collect();
            }
        }
        let has_messages = |cut: &usize| context[..*cut].iter().any(|(_, message)| !matches!(message.as_ref(), Message::Summary { .. }));
        cuts.into_iter().find(has_messages)
    }

    /// Replaces older messages by a summary. Returns false when there is nothing to replace.
    pub async fn compact(&self, focus: Option<&str>, cancel: &CancellationToken) -> Result<bool, String> {
        let choice = self.find_choice(cancel).await?;
        let system = self.system();
        // The request repeats the start of the last one, so the server can reuse its prompt cache.
        let (mut history, old_tokens, kept_tokens, first_kept) = {
            let session = self.session();
            let context = session.context();
            let Some(cut) = self.cut(&context, self.was_refused()) else { return Ok(false) };
            let (old, kept) = context.split_at(cut);
            let history = to_wire(&system, old.iter().map(|(_, message)| message.as_ref()), &choice.model);
            (history, estimate(old), estimate(kept), kept.first().map(|(entry, _)| *entry))
        };

        let mut instruction = NOT_THE_USER.to_string() + self.shared.config().compaction.prompt.as_deref().unwrap_or(PROMPT);
        if let Some(focus) = focus.filter(|focus| !focus.trim().is_empty()) {
            instruction.push_str(&format!("\n\nPay special attention to: {}", focus.trim()));
        }
        instruction.push_str(ONLY_TEXT);

        self.emit(Event::Activity(Some("Compacting")));
        tools::ready(self, cancel).await;
        let tools = tools::definitions(self);
        let fixed = tokens(system.len() + instruction.len()) + tools::estimate(&tools);
        let mut estimated = fixed + old_tokens;
        // The server has counted most of the conversation, which is more exact than the estimate.
        let tokens_before = self.update_context();
        let mut size = tokens_before.saturating_sub(kept_tokens) + tokens(instruction.len());
        let window = self.window();
        let mut room = window - self.shared.config().compaction.reserve(window);

        let reply = loop {
            if size > room {
                estimated = fixed + shorten(&mut history, room.saturating_sub(fixed));
                size = estimated;
            }
            let mut messages = history.clone();
            push_user(&mut messages, json!(instruction));
            let request = Request {
                model: &choice.model,
                level: &choice.level,
                messages,
                tools: &tools,
                response_format: None,
                allow_tools: false,
                prompt_tokens: size,
                window: self.window(),
                cwd: self.cwd(),
                worker: None,
            };
            match self.summarize(request, cancel).await {
                // A history that is still larger than its room cannot get any shorter.
                Err(Failure::Overflow { limit, .. }) if size <= room => {
                    self.remember_refusal();
                    // The server may have counted too little before.
                    size = size.max(estimated);
                    // Only the history can get shorter.
                    room = (room.min(size).min(limit.unwrap_or(u64::MAX)) + fixed) / 2;
                }
                reply => break reply,
            }
        };
        self.emit(Event::Activity(None));

        let summary = reply.map_err(|failure| format!("Compaction failed. {}", failure.message()))?;
        let first_kept = first_kept.unwrap_or_else(|| self.session().entries().len());
        let summary = format!("{summary}{}", self.appendix());
        self.push(Entry::Compaction { summary, first_kept, tokens_before });
        self.refused.store(false, Ordering::Relaxed);
        self.update_context();
        self.emit(Event::Changed);
        Ok(true)
    }

    /// Sends a request for a summary and returns its text, which is never empty or cut.
    pub async fn summarize(&self, request: Request<'_>, cancel: &CancellationToken) -> Result<String, Failure> {
        let mut has_less_room = false;
        let on = |delta: Delta| match delta {
            Delta::Text(text) | Delta::Reasoning(text) => {
                self.generated.fetch_add(tokens(text.len()), Ordering::Relaxed);
            }
            Delta::Window(_) => has_less_room = true,
            Delta::Retry { attempt, delay, error } => self.emit(Event::Retry { attempt, delay, error: error.into() }),
            // The next request of the conversation says it too.
            Delta::Notice(_) | Delta::Tool { .. } | Delta::Usage(_) | Delta::Limits(_) => {}
        };
        let message = self.complete(request, cancel, on).await?;
        let text = message.text.trim();
        let problem = match () {
            // The prompt can fit and still leave too little room.
            _ if message.stop == Stop::Length && (has_less_room || self.was_refused()) => {
                return Err(Failure::Overflow { message: CUT.into(), limit: None });
            }
            _ if message.stop == Stop::Length => CUT,
            _ if !message.tool_calls.is_empty() => "The model called a tool instead of answering.",
            _ if text.is_empty() => "The model returned an empty response.",
            _ => return Ok(text.into()),
        };
        Err(Failure::Fatal { status: None, message: problem.into() })
    }

    /// What a summary may leave out: the IDs of background work, which the agent needs to manage it, and the path of the transcript.
    fn appendix(&self) -> String {
        let tasks = self.task_labels();
        let transcript = self.session().path.display().to_string();
        let running =
            if tasks.is_empty() { String::new() } else { format!("\n\nStill running in the background:\n- {}", tasks.join("\n- ")) };
        format!("{running}\n\nThe full conversation is in {transcript}, one JSON entry per line.")
    }
}

/// The start of the recent messages that stay as they are. Never separates a call from its result.
/// The last step stays when it is larger than `keep`, unless it is larger than `most`.
fn cut_point(context: &[(usize, Cow<Message>)], keep: u64, most: u64) -> usize {
    let mut kept = 0;
    let mut cut = context.len();
    for (position, (_, message)) in context.iter().enumerate().rev() {
        kept += message.estimate();
        if kept > if cut == context.len() { most } else { keep } {
            break;
        }
        if message.starts_step() {
            cut = position;
        }
    }
    cut
}

/// Where the messages start that the model has not seen yet. Results of calls stay with the answer that made them.
fn unseen_step(context: &[(usize, Cow<Message>)]) -> usize {
    let new = first_unseen(context);
    let has_calls = context.get(new).is_some_and(|(_, message)| !message.starts_step());
    new.saturating_sub(usize::from(has_calls))
}

/// Cuts long texts, then leaves out the oldest steps, until the messages after the system prompt fit. Returns their size.
fn shorten(history: &mut Vec<Value>, room: u64) -> u64 {
    let size = |messages: &[Value]| messages.iter().map(|message| tokens(message.to_string().len())).sum::<u64>();
    let original = std::mem::take(history);
    for limit in SHORT_TEXTS {
        *history = original.iter().take(1).cloned().chain(original.iter().skip(1).map(|message| cut(message, limit))).collect();
        if size(&history[1..]) <= room {
            break;
        }
    }

    // The first message holds the task or the previous summary. The next one stays an answer of the model.
    let mut total = size(&history[1..]);
    while total > room && history.len() > 2 {
        let end = (3..history.len()).find(|&at| history[at]["role"] == "assistant").unwrap_or(history.len());
        total -= size(&history[2..end]);
        history.drain(2..end);
    }
    total
}

/// The message without images and reasoning, and with every text cut to the limit.
fn cut(message: &Value, limit: usize) -> Value {
    let mut message = message.clone();
    for (key, value) in message.as_object_mut().into_iter().flatten() {
        match (key.as_str(), &mut *value) {
            ("role" | "tool_call_id", _) | ("content", Value::Null) => {}
            ("content", Value::Array(parts)) => {
                let texts: Vec<&str> = parts.iter().filter_map(|part| part["text"].as_str()).collect();
                *value = json!(middle_cut(&texts.join("\n"), limit));
            }
            ("content", text) => *value = json!(middle_cut(text.as_str().unwrap_or_default(), limit)),
            ("tool_calls", Value::Array(calls)) => {
                for arguments in calls.iter_mut().map(|call| &mut call["function"]["arguments"]) {
                    let text = arguments.as_str().unwrap_or_default();
                    if text.len() > limit {
                        *arguments = json!(json!({ "cut": middle_cut(text, limit) }).to_string());
                    }
                }
            }
            // Some servers want the reasoning field to be there, also when it is empty.
            (_, Value::String(reasoning)) => reasoning.clear(),
            (_, other) => *other = json!([]),
        }
    }
    message
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::agent::Choice;
    use crate::agent::prompt::System;
    use crate::config::{Model, ModelConfig, Provider};
    use crate::llm::message::{Assistant, Part, ToolCall, ToolResult, ToolStatus};

    #[tokio::test]
    async fn what_the_model_has_not_seen_yet_is_replaced_last() {
        let (agent, _) = Agent::in_folder("cut", System::default());
        let config = ModelConfig { context_window: Some(10_000), ..ModelConfig::named("m") };
        let model = Arc::new(Model::new("p", &Provider::default(), config));
        agent.set_choice(Choice { model, level: "off".into(), is_fallback: false });

        let long = |tokens: usize| vec![Part::text("word".repeat(tokens))];
        let user = |tokens| Message::User { content: long(tokens) };
        let answer = Message::Assistant(Assistant { text: "Hello.".into(), ..Assistant::default() });
        let step = |tokens| {
            let call = ToolCall { id: "a".into(), name: "read".into(), arguments: "{}".into(), extra_content: None, refusal: None };
            let result = ToolResult::new("a", "read", ToolStatus::Completed, long(tokens));
            [Message::Assistant(Assistant { tool_calls: vec![call], ..Assistant::default() }), Message::Tool(result)]
        };
        // Before and after the server has refused a conversation with this many tokens.
        let cuts = |used: u64, messages: &[&[Message]]| {
            agent.context_tokens.store(used, Ordering::Relaxed);
            let messages = messages.concat();
            let context: Vec<_> = messages.iter().map(|message| (0, Cow::Borrowed(message))).collect();
            [false, true].map(|was_refused| agent.cut(&context, was_refused))
        };

        let start = [user(50), answer.clone()];
        assert_eq!(cuts(6_000, &[&start, &step(1_000)]), [None, Some(2)]);
        assert_eq!(cuts(9_000, &[&start, &step(6_000)]), [Some(4), Some(2)]);
        assert_eq!(cuts(9_000, &[&start, &[user(6_000)]]), [Some(3), Some(2)]);
        // It is too long by itself.
        assert_eq!(cuts(14_000, &[&start, &step(8_000)]), [Some(4), Some(4)]);
        // Nothing else is left, and the session must not get stuck.
        assert_eq!(cuts(9_000, &[&[Message::Summary { text: "Earlier.".into() }, user(1_000)]]), [None, Some(2)]);
        assert_eq!(cuts(9_000, &[&start]), [None, Some(1)]);
    }
}
