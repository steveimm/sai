use std::borrow::Cow;
use std::sync::Arc;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::agent::prompt::System;
use crate::agent::{Agent, Moment, Outcome, Role, estimate};
use crate::config::Model;
use crate::llm::message::{Message, Part, Stop, ToolCall, ToolResult, ToolStatus, first_unseen, to_wire};
use crate::llm::{Failure, Request};
use crate::session::{Entry, Session};
use crate::tools;

/// Stands between the main conversation and the questions.
const NOTE: &str = "\
Everything above is the main conversation, which goes on elsewhere. From here on, the user asks you side questions about it. \
Answer them from what you know. You cannot use tools here, so do not call any, and do not continue the main task. \
The main conversation does not get these questions and answers.";
/// Results are stored in the order of the calls, so a finished call can wait for an earlier one.
const UNFINISHED: &str = "The result of this call is not here yet. The call may be waiting, running or already finished.";
/// `Message::Interrupted` speaks of stopped calls, but the only ones here are those of the main agent, which go on.
const INTERRUPTED: &str = "The user interrupted your answer here.";

/// Messages with their entries, see `Session::context`.
type Context<'a> = [(usize, Cow<'a, Message>)];

impl Agent {
    /// Starts a chat about the conversation of this agent, which stays as it is.
    pub fn side_chat(self: &Arc<Self>) -> Arc<Self> {
        let session = Session::side(&self.cwd(), &self.session().folder());
        Self::new(self.shared.clone(), session, System::default(), None, Role::Side(Arc::downgrade(self)))
    }

    /// Answers the questions that wait with one request to the model of the main agent.
    pub async fn answer_aside(&self, main: &Agent, cancel: &CancellationToken) -> Outcome {
        let before = self.session().end();
        let outcome = self.ask_model(main, cancel).await;
        if matches!(outcome, Outcome::Failed(_)) {
            // A question that the server refuses would make all later ones fail too.
            self.push(Entry::Branch { after: before });
        }
        outcome
    }

    async fn ask_model(&self, main: &Agent, cancel: &CancellationToken) -> Outcome {
        self.push_all(self.take_inputs(Moment::Start, cancel));
        let choice = match main.find_choice(cancel).await {
            _ if cancel.is_cancelled() => return Outcome::Interrupted,
            Ok(choice) => choice,
            Err(error) => return self.fail(error),
        };

        tools::ready(main, cancel).await;
        let (used, window) = main.context();
        let config = self.shared.config();
        let (asked, has_image) = {
            let session = self.session();
            let context = session.context();
            (estimate(&context), context[first_unseen(&context)..].iter().any(|(_, message)| message.has_image()))
        };
        let messages = {
            let (system, is_running) = (main.system(), main.is_running());
            let (conversation, questions) = (main.session(), self.session());
            to_ask(&system, &conversation.context(), is_running, &questions.context(), &choice.model)
        };
        let request = Request {
            model: &choice.model,
            level: &choice.level,
            messages,
            tools: &tools::definitions(main),
            response_format: None,
            allow_tools: false,
            prompt_tokens: used + asked,
            window,
            compaction: &config.compaction,
            cwd: self.cwd(),
            worker: Some(&self.claude),
        };
        let mut message = match self.stream(request, cancel).await {
            Ok(message) => message,
            Err(Failure::Aborted(partial)) => return self.interrupted(*partial),
            // Compaction does not help against a large question, such as a pasted log, or an image that has too many bytes.
            Err(Failure::Overflow { message, limit }) if asked > used || has_image && limit.is_none() => {
                return self.fail(format!("The question is too large.\n{message}"));
            }
            Err(Failure::Overflow { message, .. }) => {
                main.remember_refusal();
                return self.fail(format!("The conversation is too long for a side question. Use /compact first.\n{message}"));
            }
            Err(failure) => return self.fail(failure.message()),
        };

        // Some servers ignore that the model must not call tools.
        let has_calls = !std::mem::take(&mut message.tool_calls).is_empty();
        let mut outcome = if message.stop == Stop::Length { Outcome::Cut } else { Outcome::Done };
        if message.stop == Stop::Tools {
            message.stop = Stop::End;
        }
        if has_calls && message.is_empty() {
            let error = "The model called a tool instead of answering. A side chat has no tools.".to_string();
            message.stop = Stop::Error;
            message.error = Some(error.clone());
            outcome = Outcome::Failed(error);
        }
        self.push(Entry::Message { message: Message::Assistant(message) });
        outcome
    }
}

/// Starts like the last request of the main agent, so that the server can reuse its prompt cache.
fn to_ask(system: &str, conversation: &Context, is_running: bool, questions: &Context, model: &Model) -> Vec<Value> {
    let open = open_calls(conversation, is_running);
    let [note, interrupted] = [NOTE, INTERRUPTED].map(|text| Message::Note { text: text.into() });
    let before = conversation.iter().map(|(_, message)| message.as_ref()).chain(&open);
    let questions = questions.iter().map(|(_, message)| match message.as_ref() {
        Message::Interrupted => &interrupted,
        message => message,
    });
    to_wire(system, before.chain([&note]).chain(questions), model)
}

/// Results for the calls of the last response that have none yet. When the main agent does not run, such a call was interrupted.
pub(super) fn open_calls(conversation: &Context, is_running: bool) -> Vec<Message> {
    if !is_running {
        return Vec::new();
    }
    let results = conversation.iter().rev().map_while(|(_, message)| match message.as_ref() {
        Message::Tool(result) => Some(result.call_id.as_str()),
        _ => None,
    });
    let finished: Vec<&str> = results.collect();
    let last = conversation.iter().rev().nth(finished.len()).map(|(_, message)| message.as_ref());
    let Some(Message::Assistant(response)) = last else { return Vec::new() };

    let open = response.tool_calls.iter().filter(|call| !finished.contains(&call.id.as_str()));
    let result = |call: &ToolCall| ToolResult::new(&call.id, &call.name, ToolStatus::NotRun, vec![Part::text(UNFINISHED)]);
    open.map(result).map(Message::Tool).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ModelConfig, Provider};
    use crate::llm::message::{Assistant, from_sai};

    #[test]
    fn a_question_repeats_the_conversation_and_shows_which_calls_have_no_result() {
        let provider = Provider::default();
        let model = Model::new("p", &provider, ModelConfig::named("m"));
        let user = |text: &str| Message::User { content: vec![Part::text(text)] };
        let call = |id: &str| ToolCall { id: id.into(), name: "bash".into(), arguments: "{}".into(), extra_content: None, refusal: None };
        let result = |id: &str| Message::Tool(ToolResult::new(id, "bash", ToolStatus::Completed, vec![Part::text("built")]));
        let response = Message::Assistant(Assistant { tool_calls: vec![call("a"), call("b")], ..Assistant::default() });
        let conversation = [user("Build it."), response, result("a")];

        let context = |messages: &[Message]| messages.iter().cloned().map(|message| (0, Cow::Owned(message))).collect::<Vec<_>>();
        let ask = |is_running, questions: &[Message]| to_ask("Be brief.", &context(&conversation), is_running, &context(questions), &model);
        let running = ask(true, &[user("Why?")]);
        assert_eq!(running[..4], to_wire("Be brief.", &conversation, &model)[..4]);
        assert_eq!((running[4]["tool_call_id"].as_str(), running[4]["content"].as_str()), (Some("b"), Some(UNFINISHED)));
        let [note, interrupted] = [NOTE, INTERRUPTED].map(from_sai);
        assert_eq!(running[5]["content"], format!("{note}\n\nWhy?"));

        // The call was lost when sai was killed.
        assert_ne!(ask(false, &[user("Why?")])[4]["content"], UNFINISHED);

        // The user stopped an answer here, and the calls of the main agent went on.
        let stopped = ask(true, &[user("How long?"), Message::Interrupted, user("Why?")]);
        assert_eq!(stopped[5]["content"], format!("{note}\n\nHow long?\n\n{interrupted}\n\nWhy?"));
    }
}
