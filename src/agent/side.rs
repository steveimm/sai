use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::agent::prompt::System;
use crate::agent::{Agent, Choice, Moment, Outcome, Role, estimate};
use crate::llm::Failure;
use crate::llm::message::{Assistant, Message, Part, Stop, ToolCall, ToolResult, ToolStatus, first_unseen, to_wire};
use crate::session::{Entry, Session};
use crate::tools;

/// Stands between the main conversation and the questions.
const NOTE: &str = "\
Everything above is the main conversation, which goes on elsewhere. From here on, the user asks you side questions about it. \
Answer them from what you know when that is enough, or with read, grep, find, web_search, web_fetch and MCP tools that only read. \
Do not use other tools, and do not continue the main task. The main conversation does not get these questions and answers.";
/// Results are stored in the order of the calls, so a finished call can wait for an earlier one.
const UNFINISHED: &str = "The result of this call is not here yet. The call may be waiting, running or already finished.";
/// `Message::Interrupted` speaks of all work, but that of the main agent goes on.
const INTERRUPTED: &str = "The user interrupted your answer here.";

/// Messages with their entries, see `Session::context`.
type Context<'a> = [(usize, Cow<'a, Message>)];

/// What the main agent had when a question was asked. All requests for the answer start with it, also when the main agent goes on.
/// Otherwise the calls of the side chat would move, and the server could not reuse its cache.
struct Main {
    choice: Choice,
    system: String,
    /// Each call has a result.
    conversation: Vec<Message>,
    tools: Vec<Value>,
    tokens: u64,
}

impl Main {
    fn of(agent: &Agent, choice: Choice) -> Self {
        let (system, tools, (tokens, _)) = (agent.system(), tools::definitions(agent), agent.context());
        Self { choice, system, conversation: agent.whole_context().0, tools, tokens }
    }
}

impl Agent {
    /// The messages the model should see, with a result for each call, also during a run. Then the entry where the conversation is.
    pub(super) fn whole_context(&self) -> (Vec<Message>, usize) {
        let is_running = self.is_running();
        let session = self.session();
        let context = session.context();
        let open = open_calls(&context, is_running);
        (context.into_iter().map(|(_, message)| message.into_owned()).chain(open).collect(), session.end())
    }

    /// Starts a chat about the conversation of this agent, which stays as it is.
    pub fn side_chat(self: &Arc<Self>) -> Arc<Self> {
        let session = Session::side(&self.cwd(), &self.session().folder());
        Self::new(self.shared.clone(), session, System::default(), None, Role::Side(Arc::downgrade(self)))
    }

    /// Answers the questions that wait with the model of the main agent.
    pub async fn answer_aside(self: &Arc<Self>, main: &Agent, cancel: &CancellationToken) -> Outcome {
        let (old, cwd) = (self.cwd(), main.cwd());
        if old != cwd {
            self.place.write().unwrap().cwd.clone_from(&cwd);
            self.record_dir(&old, &cwd);
        }
        let before = self.session().end();
        let outcome = self.answer(main, before, cancel).await;
        if matches!(outcome, Outcome::Failed(_)) {
            // A question that the server refuses would make all later ones fail too.
            self.push(Entry::Branch { after: before });
        }
        outcome
    }

    /// Asks the model until it answers without a call. `before` is the entry in front of the questions.
    async fn answer(self: &Arc<Self>, main: &Agent, before: usize, cancel: &CancellationToken) -> Outcome {
        self.push_all(self.take_inputs(Moment::Start, cancel));
        let choice = match main.find_choice(cancel).await {
            _ if cancel.is_cancelled() => return Outcome::Interrupted,
            Ok(choice) => choice,
            Err(error) => return self.fail(error),
        };
        // The classifier of auto mode is this model too, unless the user has chosen one.
        *self.choice.lock().unwrap() = Some(choice.clone());
        self.window.store(main.window(), Ordering::Relaxed);
        tools::ready(main, cancel).await;
        let start = Main::of(main, choice);

        loop {
            if cancel.is_cancelled() {
                return Outcome::Interrupted;
            }
            let (messages, asked) = {
                let session = self.session();
                let questions = session.context();
                (to_ask(&start, &questions), estimate(&questions))
            };
            let message = match self.ask(&start.choice, messages, &start.tools, start.tokens + asked, cancel).await {
                Ok(message) if message.stop == Stop::Length && self.fills_window(&message) => {
                    let error = self.too_long(main, &start, before, false).to_string();
                    let cut = Assistant { stop: Stop::Error, error: Some(error.clone()), tool_calls: Vec::new(), ..message };
                    self.push(Entry::Message { message: Message::Assistant(cut) });
                    return Outcome::Failed(error);
                }
                Ok(message) => message,
                Err(Failure::Aborted(partial)) => return self.interrupted(*partial),
                Err(Failure::Overflow { message, limit }) => {
                    return self.fail(format!("{}\n{message}", self.too_long(main, &start, before, limit.is_none())));
                }
                Err(failure) => return self.fail(failure.message()),
            };
            self.push(Entry::Message { message: Message::Assistant(message.clone()) });
            if message.tool_calls.is_empty() {
                return if message.stop == Stop::Length { Outcome::Cut } else { Outcome::Done };
            }
            if let Some(outcome) = self.execute(&message, cancel).await {
                return outcome;
            }
        }
    }

    /// Says what the user can do when the request does not fit any more, by what takes most of it.
    /// `may_be_image` is set when the server has named no limit, because an image can have too many bytes too.
    fn too_long(&self, main: &Agent, start: &Main, before: usize, may_be_image: bool) -> &'static str {
        let session = self.session();
        let context = session.context();
        let (earlier, question) = context.split_at(context.partition_point(|(entry, _)| *entry <= before));
        let has_new_image = context[first_unseen(&context)..].iter().any(|(_, message)| message.has_image());
        let (earlier, question) = (estimate(earlier), estimate(question));

        if may_be_image && has_new_image || question > earlier.max(start.tokens) {
            "The question and what was read for it are too large. Ask a smaller one."
        } else if earlier > start.tokens {
            "The side chat is too long. Clear it with ctrl+x."
        } else if start.conversation.is_empty() {
            "The system prompt and the tools leave no room for this question. Choose a model with a larger window."
        } else {
            main.remember_refusal();
            "The conversation is too long for a side question. Use /compact first."
        }
    }
}

/// Starts like the last request of the main agent, so that the server can reuse its prompt cache.
fn to_ask(main: &Main, questions: &Context) -> Vec<Value> {
    let [note, interrupted] = [NOTE, INTERRUPTED].map(|text| Message::Note { text: text.into() });
    let questions = questions.iter().map(|(_, message)| match message.as_ref() {
        Message::Interrupted => &interrupted,
        message => message,
    });
    to_wire(&main.system, main.conversation.iter().chain([&note]).chain(questions), &main.choice.model)
}

/// Results for the calls of the last response that have none yet. When the main agent does not run, such a call was interrupted.
fn open_calls(conversation: &Context, is_running: bool) -> Vec<Message> {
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
    use crate::config::{Model, ModelConfig, Provider};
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
        let choice = Choice { model: Arc::new(model.clone()), level: "off".into(), is_fallback: false };
        let ask = |is_running, questions: &[Message]| {
            let open = open_calls(&context(&conversation), is_running);
            let conversation = conversation.iter().cloned().chain(open).collect();
            let main = Main { choice: choice.clone(), system: "Be brief.".into(), conversation, tools: Vec::new(), tokens: 0 };
            to_ask(&main, &context(questions))
        };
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
