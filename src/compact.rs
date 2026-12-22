use std::sync::atomic::Ordering;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::agent::{Agent, Event};
use crate::llm::{self, Delta, Failure, Request};
use crate::message::{Message, Stop, to_wire};
use crate::session::Entry;
use crate::text::{head_str, tokens};
use crate::tools;

const PROMPT: &str = include_str!("prompts/compact.md");
const ONLY_TEXT: &str = "\n\nOutput only the summary as plain text and do not call any tool.";
/// Tool results are cut to this size when the summary request itself does not fit.
const SHORT_RESULT: usize = 2000;

impl Agent {
    /// Replaces older messages by a summary. Returns false when there is nothing to replace.
    pub async fn compact(&self, focus: Option<&str>, cancel: &CancellationToken) -> Result<bool, String> {
        let Some(choice) = self.choice() else { return Err("Choose a model first.".into()) };
        let context = self.session().context();
        let tokens_before = self.context().0;
        let window = self.context().1;
        let cut = cut_point(&context, self.shared.config.compaction.keep(window), window / 2);
        if !context[..cut].iter().any(|(_, message)| !matches!(message, Message::Summary { .. })) {
            return Ok(false);
        }

        let mut instruction = self.shared.config.compaction.prompt.clone().unwrap_or_else(|| PROMPT.into());
        if let Some(focus) = focus.filter(|focus| !focus.trim().is_empty()) {
            instruction.push_str(&format!("\n\nPay special attention to: {}", focus.trim()));
        }
        instruction.push_str(ONLY_TEXT);
        // The request repeats the start of the last one, so the server can reuse its prompt cache.
        let mut messages: Vec<Message> = context[..cut].iter().map(|(_, message)| message.clone()).collect();
        messages.push(Message::user(instruction));
        let tools = tools::definitions(self);
        let system = self.system();
        let mut request = Request {
            model: &choice.model,
            level: &choice.level,
            messages: to_wire(&system, &messages, &choice.model),
            tools: &tools,
            response_format: None,
            allow_tools: false,
            prompt_tokens: tokens_before,
        };

        self.emit(Event::Compacting(true));
        let mut reply = self.summarize(&request, cancel).await;
        if let Err(Failure::Overflow { .. }) = &reply {
            request.messages.iter_mut().for_each(shorten);
            reply = self.summarize(&request, cancel).await;
        }
        self.emit(Event::Compacting(false));

        let message = reply.map_err(|failure| format!("Compaction failed. {}", failure.message()))?;
        let summary = message.text.trim();
        if summary.is_empty() || message.stop == Stop::Length || !message.tool_calls.is_empty() {
            return Err("Compaction failed. The model gave no complete summary.".into());
        }
        let first_kept = context.get(cut).map_or_else(|| self.session().entries().len(), |(entry, _)| *entry);
        let summary = format!("{summary}{}", self.running_tasks());
        self.push(Entry::Compaction { summary, first_kept, tokens_before });
        self.update_context();
        self.emit(Event::Changed);
        Ok(true)
    }

    async fn summarize(&self, request: &Request<'_>, cancel: &CancellationToken) -> Result<crate::message::Assistant, Failure> {
        llm::complete(request, cancel, |delta| match delta {
            Delta::Text(text) | Delta::Reasoning(text) => {
                self.generated.fetch_add(tokens(text.len()), Ordering::Relaxed);
            }
            Delta::Retry { attempt, delay, error } => self.emit(Event::Retry { attempt, delay, error: error.into() }),
            Delta::Tool { .. } => {}
        })
        .await
    }

    /// IDs that the agent needs to manage its background work, which a summary may leave out.
    fn running_tasks(&self) -> String {
        let tasks = self.task_labels();
        let transcript = self.session().path.display().to_string();
        let running =
            if tasks.is_empty() { String::new() } else { format!("\n\nStill running in the background:\n- {}", tasks.join("\n- ")) };
        format!("{running}\n\nThe full conversation is in {transcript}, one JSON entry per line.")
    }
}

/// The start of the recent messages that stay as they are. Never separates a call from its result.
/// The last step stays when it is larger than `keep`, unless it is larger than `most`.
fn cut_point(context: &[(usize, Message)], keep: u64, most: u64) -> usize {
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

fn shorten(message: &mut Value) {
    if message["role"] == "tool"
        && let Some(text) = message["content"].as_str().filter(|text| text.len() > SHORT_RESULT)
    {
        message["content"] = format!("{}\n[cut]", head_str(text, SHORT_RESULT)).into();
    }
}
