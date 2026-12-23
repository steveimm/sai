use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use super::message::{Assistant, Stop};
use super::{Attempt, Delta, Failure, IDLE_TIMEOUT, Request};
use crate::config::{Effort, Model, ModelConfig, Provider};
use crate::text::{NO_HASH, hash};
use convert::{blocks, changed_system, frames, instructions, tools, user_message};
use process::{Launch, OFF, Process, Resume};
use reply::Reply;

mod convert;
mod process;
mod reply;

pub use process::check_login;

/// How long the process of an agent waits for the next request. It needs much memory, and another one starts quickly.
const REST: Duration = Duration::from_secs(5 * 60);
/// The same while it waits for the result of a call.
const LONG_REST: Duration = Duration::from_secs(60 * 60);
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// How long it can take until an answer with calls is in the session. Any other answer is there when it arrives.
const WRITE_TIME: Duration = Duration::from_secs(1);
/// How many answers it goes back to find one that Claude Code still has.
const MAX_PLACES: usize = 3;
const WINDOW: u64 = 1_000_000;
/// The window up to version 4.6. Claude Code does not name it, and later models have the large one.
const OLD_WINDOW: u64 = 200_000;
const LOST: &str = "Claude Code no longer has all of this conversation, so the model does not see its earlier reasoning.";
const PAID: &str = "Claude Code charges these requests as extra usage, because the limit of your plan is reached.";

/// Where Claude Code has an answer. It keeps the reasoning, which the server accepts only after exactly the same conversation.
/// So sai never sends reasoning itself, but goes on in this session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    session: String,
    /// The ID of the last part of the answer.
    message: String,
    /// A hash of the conversation before the answer. When it differs, for example after compaction, the session is another conversation.
    history: u64,
    /// A hash of the instructions that the model knows. The ones at the start of a session never change.
    system: u64,
}

/// The Claude Code of one agent. Its process goes on as long as the conversation only grows.
#[derive(Default)]
pub struct Worker {
    state: Mutex<State>,
    /// How many requests there were, to see whether one came in the meantime.
    requests: AtomicU64,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    /// The last answer. Nothing that comes after it in its session is needed.
    latest: Option<Place>,
}

struct Running {
    process: Process,
    /// Its last answer.
    tip: Option<Place>,
    /// When this answer came, if it has calls.
    called: Option<Instant>,
    model: String,
    level: String,
    has_warned: bool,
}

impl Worker {
    /// Ends the process. The next request starts another one.
    pub async fn stop(&self) {
        if let Some(running) = self.state.lock().await.running.take() {
            running.stop().await;
        }
    }

    fn rest(self: &Arc<Self>, limit: Duration) {
        let (worker, before) = (Arc::downgrade(self), self.requests.load(Ordering::Relaxed));
        tokio::spawn(async move {
            tokio::time::sleep(limit).await;
            if let Some(worker) = worker.upgrade().filter(|worker| worker.requests.load(Ordering::Relaxed) == before) {
                worker.stop().await;
            }
        });
    }
}

/// The models of the account that is signed in.
pub async fn list_models(name: &str, provider: &Provider) -> Result<Vec<Model>> {
    let cwd = std::env::temp_dir();
    let launch = Launch { model: "default", level: "", system: "", cwd: &cwd, tools: Vec::new(), resume: None, is_saved: false };
    let (_process, about) = Process::start(launch).await?;
    let models = about["models"].as_array().ok_or_else(|| anyhow!("Claude Code did not name its models."))?;
    Ok(models.iter().filter_map(|model| Some(Model::new(name, provider, describe(model)?))).collect())
}

fn describe(model: &Value) -> Option<ModelConfig> {
    // It stands for one of the others.
    let id = model["value"].as_str().filter(|id| *id != "default")?;
    let levels = model["supportedEffortLevels"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let mut levels: Vec<String> = levels.map(String::from).collect();
    if model["supportsThinkingOff"] == true {
        if levels.is_empty() {
            levels.push("high".into());
        }
        levels.push(OFF.into());
    }
    let resolved = model["resolvedModel"].as_str().unwrap_or(id);
    Some(ModelConfig {
        name: model["displayName"].as_str().map(String::from),
        context_window: Some(if version(resolved) <= (4, 6) { OLD_WINDOW } else { WINDOW }),
        images: true,
        effort: Effort::Names(levels),
        ..ModelConfig::named(id)
    })
}

/// The version in the ID of a model, such as 4.5 in `claude-haiku-4-5-20251001`.
fn version(id: &str) -> (u32, u32) {
    let mut numbers = id.split(['-', '[']).filter_map(|part| part.parse().ok()).filter(|number| *number < 100);
    let major = numbers.next().unwrap_or(u32::MAX);
    (major, numbers.next().unwrap_or(0))
}

/// Sends what is new in the conversation and reads the answer.
pub(super) async fn stream(request: &Request<'_>, cancel: &CancellationToken, on: &mut impl FnMut(Delta)) -> Result<Assistant, Attempt> {
    // Without a worker, nothing follows, so the process ends and leaves no session.
    let single = Arc::default();
    let worker = request.worker.unwrap_or(&single);
    worker.requests.fetch_add(1, Ordering::Relaxed);
    let mut state = worker.state.lock().await;

    let mut reply = Reply::new(request.empty_message(), request.tools);
    let answered = cancel.run_until_cancelled(answer(request, &mut state, &mut reply, on)).await;
    match answered {
        // What was dropped with the future ends the process, and with it the response.
        None => return Err(Attempt::Final(Failure::Aborted(Box::new(reply.message)))),
        Some(result) => result?,
    }
    drop(state);
    if request.worker.is_some() {
        worker.rest(if reply.message.stop == Stop::Tools { LONG_REST } else { REST });
    }
    Ok(reply.message)
}

async fn answer(request: &Request<'_>, state: &mut State, reply: &mut Reply, on: &mut impl FnMut(Delta)) -> Result<(), Attempt> {
    let (system, messages) = request.messages.split_first().map_or((&Value::Null, &[][..]), |(system, messages)| (system, messages));
    let conversation = Conversation::read(instructions(system["content"].as_str().unwrap_or_default()), messages);

    let running = state.running.take().filter(|running| running.can_continue(request, &conversation));
    let mut running = match running {
        Some(mut running) => {
            running.go_on(request, &conversation).await.map_err(again)?;
            running
        }
        None => begin(request, &conversation, state.latest.as_ref(), on).await?,
    };
    running.read(reply, on).await?;

    if request.worker.is_some() {
        let place = Place {
            session: std::mem::take(&mut reply.session),
            message: std::mem::take(&mut reply.last_part),
            history: conversation.hash,
            system: conversation.system_hash,
        };
        reply.message.place = Some(place.clone());
        running.tip = Some(place.clone());
        running.called = (reply.message.stop == Stop::Tools).then(Instant::now);
        if reply.waits_for_results() {
            state.latest = Some(place);
            state.running = Some(running);
        } else {
            // Its session has other results than sai now, so the next process goes on in a copy without them.
            state.latest = None;
            running.stop().await;
        }
    }
    Ok(())
}

fn again(error: anyhow::Error) -> Attempt {
    Attempt::again(format!("{error:#}"))
}

fn fatal(error: anyhow::Error) -> Attempt {
    Attempt::Final(Failure::Fatal { status: None, message: format!("{error:#}") })
}

/// A conversation in the format of Chat Completions, without its system prompt.
struct Conversation<'a> {
    system: String,
    system_hash: u64,
    messages: &'a [Value],
    hash: u64,
    /// The answers that are in a session of Claude Code after the same conversation, each with the number of messages up to it.
    places: Vec<(usize, Place)>,
}

impl<'a> Conversation<'a> {
    fn read(system: String, messages: &'a [Value]) -> Self {
        let (mut hash_so_far, mut places) = (NO_HASH, Vec::new());
        for (index, message) in messages.iter().enumerate() {
            let place = Place::deserialize(&message["place"]).ok().filter(|place| place.history == hash_so_far);
            places.extend(place.map(|place| (index + 1, place)));
            // Reasoning is left out, because it depends on the model that is chosen now.
            let parts = ["role", "content", "tool_calls", "tool_call_id"].map(|key| message[key].to_string());
            hash_so_far = parts.iter().fold(hash_so_far, |before, part| hash(before, part.as_bytes()));
        }
        let system_hash = hash(NO_HASH, system.as_bytes());
        Self { system, system_hash, messages, hash: hash_so_far, places }
    }

    /// The instructions, when the model knows others.
    fn new_system(&self, known: &Place) -> Option<&str> {
        (known.system != self.system_hash).then_some(self.system.as_str())
    }
}

impl Running {
    async fn stop(self) {
        if self.called.is_some_and(|called| called.elapsed() < WRITE_TIME) {
            self.process.finish().await;
        }
    }

    /// Whether the conversation has only grown by results and messages of the user since the last answer.
    fn can_continue(&self, request: &Request, conversation: &Conversation) -> bool {
        let Some((known, place)) = conversation.places.last() else { return false };
        let is_same = self.tip.as_ref() == Some(place) && (self.level == OFF) == (request.level == OFF);
        is_same && !conversation.messages[*known..].iter().any(|message| message["role"] == "assistant")
    }

    async fn go_on(&mut self, request: &Request<'_>, conversation: &Conversation<'_>) -> Result<()> {
        let Some((known, place)) = conversation.places.last() else { return Ok(()) };
        if self.model != request.model.config.id {
            self.model = request.model.config.id.clone();
            self.process.control(json!({ "subtype": "set_model", "model": self.model }), REPLY_TIMEOUT).await?;
        }
        if self.level != request.level {
            self.level = request.level.into();
            let settings = json!({ "effortLevel": self.level });
            self.process.control(json!({ "subtype": "apply_flag_settings", "settings": settings }), REPLY_TIMEOUT).await?;
        }
        self.process.set_tools(tools(request.tools)).await?;

        let new = &conversation.messages[*known..];
        let results: Vec<&Value> = new.iter().filter(|message| message["role"] == "tool").collect();
        let mut content = Vec::from_iter(conversation.new_system(place).map(changed_system));
        content.extend(new.iter().filter(|message| message["role"] == "user").flat_map(|message| blocks(&message["content"])));
        // Before the results, so that it comes together with them.
        if !content.is_empty() || results.is_empty() {
            self.process.write(&user_message(content, true)).await?;
        }
        for result in results {
            let content = blocks(&result["content"]);
            self.process.give(result["tool_call_id"].as_str().unwrap_or_default(), json!({ "content": content })).await?;
        }
        Ok(())
    }

    /// Gives a new process what its session does not have, and asks for the answer.
    async fn catch_up(&mut self, conversation: &Conversation<'_>, known: usize, place: Option<&Place>) -> Result<()> {
        let calls = known.checked_sub(1).map_or(&Value::Null, |last| &conversation.messages[last]["tool_calls"]);
        let mut frames = frames(&conversation.messages[known..], calls);
        if frames.last().is_none_or(|(role, _)| *role != "user") {
            frames.push(("user", Vec::new()));
        }
        if let (Some(system), Some((_, content))) = (place.and_then(|place| conversation.new_system(place)), frames.last_mut()) {
            content.insert(0, changed_system(system));
        }

        let last = frames.len() - 1;
        for (index, (role, content)) in frames.into_iter().enumerate() {
            if role == "assistant" {
                self.process.write(&json!({ "type": "assistant", "message": { "role": "assistant", "content": content } })).await?;
                continue;
            }
            self.process.write(&user_message(content, index == last)).await?;
            // It confirms each message that asks for nothing.
            while index < last && tokio::time::timeout(REPLY_TIMEOUT, self.process.next()).await??["type"] != "result" {}
        }
        Ok(())
    }

    async fn read(&mut self, reply: &mut Reply, on: &mut impl FnMut(Delta)) -> Result<(), Attempt> {
        loop {
            let event = tokio::time::timeout(IDLE_TIMEOUT, self.process.next()).await;
            let event = event.map_err(|_| Attempt::again("Claude Code did not answer in time."))?.map_err(again)?;
            match event["type"].as_str() {
                Some("stream_event") if reply.take(&event["event"], on) => return Ok(()),
                Some("assistant") => {
                    reply.session = event["session_id"].as_str().unwrap_or_default().into();
                    reply.last_part = event["uuid"].as_str().unwrap_or_default().into();
                }
                Some("result") => return reply.end(&event),
                Some("rate_limit_event") if event["rate_limit_info"]["isUsingOverage"] == true && !self.has_warned => {
                    self.has_warned = true;
                    on(Delta::Notice(PAID));
                }
                Some("system") if event["subtype"] == "api_retry" => {
                    let attempt = event["attempt"].as_u64().and_then(|attempt| attempt.try_into().ok()).unwrap_or(1);
                    let delay = Duration::from_millis(event["retry_delay_ms"].as_f64().unwrap_or_default().max(0.0) as u64);
                    let error = event["error"].as_str().unwrap_or("unknown error").replace('_', " ");
                    on(Delta::Retry { attempt, delay, error: &format!("Claude Code: {error}") });
                }
                _ => {}
            }
        }
    }
}

/// Starts a process that has as much of the conversation as Claude Code still knows, and gives it the rest.
async fn begin(
    request: &Request<'_>,
    conversation: &Conversation<'_>,
    latest: Option<&Place>,
    on: &mut impl FnMut(Delta),
) -> Result<Running, Attempt> {
    let start = async |place: Option<&Place>| {
        let resume = place.map(|place| Resume { session: &place.session, message: &place.message, is_copied: latest != Some(place) });
        let (model, level) = (request.model.config.id.as_str(), request.level);
        let has_levels = !request.model.config.effort.levels().is_empty();
        let level = if has_levels { level } else { "" };
        let (tools, is_saved) = (tools(request.tools), request.worker.is_some());
        Process::start(Launch { model, level, system: &conversation.system, cwd: &request.cwd, tools, resume, is_saved }).await
    };

    let mut found = None;
    for (known, place) in conversation.places.iter().rev().take(MAX_PLACES) {
        match start(Some(place)).await {
            Ok((process, _)) => {
                found = Some((process, *known, Some(place)));
                break;
            }
            // Claude Code deletes old sessions, and the end of one is missing when it was stopped too early.
            Err(error) if ["No conversation found", "No message found"].iter().any(|text| error.to_string().contains(text)) => {}
            Err(error) => return Err(fatal(error)),
        }
    }
    let newest = conversation.places.last().map(|(_, place)| place);
    if newest.is_some() && newest != found.as_ref().and_then(|(.., place)| *place) {
        on(Delta::Notice(LOST));
    }
    let (process, known, place) = match found {
        Some(found) => found,
        None => (start(None).await.map_err(fatal)?.0, 0, None),
    };

    let (model, level) = (request.model.config.id.clone(), request.level.to_string());
    let mut running = Running { process, tip: None, called: None, model, level, has_warned: false };
    running.catch_up(conversation, known, place).await.map_err(again)?;
    Ok(running)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(role: &str, text: &str) -> Value {
        json!({ "role": role, "content": text })
    }

    fn read(messages: &[Value]) -> Conversation<'_> {
        Conversation::read("Be brief.".into(), messages)
    }

    /// An answer that Claude Code has in its session after these messages.
    fn answer(before: &[Value], id: &str) -> Value {
        let mut message = said("assistant", id);
        message["place"] = json!(Place { session: "s".into(), message: id.into(), history: read(before).hash, system: 0 });
        message
    }

    #[test]
    fn an_answer_counts_only_after_the_same_conversation() {
        let mut messages = vec![said("user", "a")];
        messages.push(answer(&messages, "b"));
        messages.push(said("user", "c"));
        messages.push(answer(&messages, "d"));
        messages.push(said("user", "e"));
        let places =
            |messages: &[Value]| read(messages).places.iter().map(|(known, place)| format!("{known}{}", place.message)).collect::<Vec<_>>();
        assert_eq!(places(&messages), ["2b", "4d"]);

        // Reasoning depends on the model that is chosen, and is not part of what counts.
        messages[1]["reasoning"] = json!("Hm.");
        assert_eq!(places(&messages), ["2b", "4d"]);
        messages[2] = said("user", "x");
        assert_eq!(places(&messages), ["2b"]);
        // As after compaction.
        messages[0] = said("user", "Summary");
        assert!(places(&messages).is_empty());
    }

    #[test]
    fn models_are_described_as_claude_code_lists_them() {
        let model = |value: Value| describe(&value).unwrap();
        let new = model(
            json!({ "value": "opus", "resolvedModel": "claude-opus-5-6", "displayName": "Opus 5.6", "supportedEffortLevels": ["low", "max"] }),
        );
        assert_eq!((new.name.as_deref(), new.window(), new.effort.levels()), (Some("Opus 5.6"), 1_000_000, vec!["low", "max"]));
        let old = model(json!({ "value": "claude-haiku-4-5-20251001", "supportsThinkingOff": true }));
        assert_eq!((old.window(), old.effort.levels()), (200_000, vec!["off", "high"]));
        assert!(describe(&json!({ "value": "default" })).is_none());
        assert_eq!([version("claude-sonnet-5"), version("claude-opus-4-6[1m]")], [(5, 0), (4, 6)]);
    }
}
