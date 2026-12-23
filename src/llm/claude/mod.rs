use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use super::message::{Assistant, Stop};
use super::{Attempt, Delta, Failure, IDLE_TIMEOUT, Request};
use crate::config::{Effort, Model, ModelConfig, Provider};
use crate::text::{NO_HASH, hash};
use convert::{blocks, changed_system, frames, instructions, mcp_blocks, tools, user_message};
use process::{Launch, OFF, Process, REPLY_TIMEOUT, Resume};
use reply::Reply;

mod convert;
mod process;
mod reply;

pub use process::check_login;

/// How long the process of an agent waits for the next request. It needs much memory, and another one starts quickly.
const REST: Duration = Duration::from_secs(5 * 60);
/// The same while it waits for the result of a call.
const LONG_REST: Duration = Duration::from_secs(60 * 60);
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
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    session: String,
    /// The ID of the last part of the answer.
    message: String,
    /// A hash of the conversation before the answer. When it differs, for example after compaction, the session is another conversation.
    history: u64,
    /// A hash of the instructions that the model knows. The ones at the start of a session never change.
    system: u64,
    /// All tools of the session, if they are others than at the place before this one. Reasoning is bound to them too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Value>,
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
    /// How many earlier thoughts were not accepted in the last request.
    dropped: usize,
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
        self.state.lock().await.stop().await;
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

impl State {
    /// An answer with calls is in the session a moment after it has arrived, so the process may have to finish first.
    async fn stop(&mut self) {
        let Some(running) = self.running.take() else { return };
        if running.called.is_some_and(|called| called.elapsed() < WRITE_TIME) {
            running.process.finish().await;
        }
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
    reply.dropped = state.dropped;
    let answered = cancel.run_until_cancelled(answer(request, &mut state, &mut reply, on)).await;
    if !matches!(answered, Some(Ok(()))) {
        // This ends the response too.
        state.stop().await;
    }
    drop(state);
    match answered {
        None => {
            // They may be cut off, and none of them was made.
            reply.message.tool_calls.clear();
            return Err(Attempt::Final(Failure::Aborted(Box::new(reply.message))));
        }
        Some(result) => result?,
    }
    if request.worker.is_some() {
        worker.rest(if reply.message.stop == Stop::Tools { LONG_REST } else { REST });
    }
    Ok(reply.message)
}

async fn answer(request: &Request<'_>, state: &mut State, reply: &mut Reply, on: &mut impl FnMut(Delta)) -> Result<(), Attempt> {
    let (system, messages) = request.messages.split_first().map_or((&Value::Null, &[][..]), |(system, messages)| (system, messages));
    let conversation = Conversation::read(instructions(system["content"].as_str().unwrap_or_default()), messages);

    if !state.running.as_ref().is_some_and(|running| running.can_continue(request, &conversation)) {
        state.stop().await;
    }
    let running = match &mut state.running {
        Some(running) => {
            running.go_on(request, &conversation).await.map_err(again)?;
            running
        }
        none => none.insert(begin(request, &conversation, state.latest.as_ref(), on).await?),
    };
    running.read(reply, on).await?;

    state.dropped = reply.dropped;
    if reply.last_part.is_empty() {
        // Claude Code has nothing of this answer.
        state.running = None;
    } else if request.worker.is_some() {
        let tools = &running.process.tools;
        let place = Place {
            session: std::mem::take(&mut reply.session),
            message: std::mem::take(&mut reply.last_part),
            history: conversation.hash,
            system: conversation.system_hash,
            tools: if tools == conversation.tools { Vec::new() } else { tools.clone() },
        };
        reply.message.place = Some(Box::new(place.clone()));
        running.tip = Some(place.clone());
        running.called = (reply.message.stop == Stop::Tools).then(Instant::now);
        state.latest = Some(place);
        let is_waiting = reply.waits_for_results(&running.process.tools) && (request.allow_tools || reply.message.tool_calls.is_empty());
        if !is_waiting {
            // Its session gets other results than sai, or none, so the next process goes on in a copy without them.
            state.latest = None;
            state.stop().await;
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
    /// The answers that are in a session of Claude Code after the same conversation.
    places: Vec<Known<'a>>,
    /// The tools at the last place, also when that does not count.
    tools: &'a [Value],
}

struct Known<'a> {
    place: Place,
    /// The number of messages up to the answer.
    messages: usize,
    /// The tools of its session at that time.
    tools: &'a [Value],
}

impl<'a> Conversation<'a> {
    fn read(system: String, messages: &'a [Value]) -> Self {
        let (mut hash_so_far, mut places, mut tools) = (NO_HASH, Vec::new(), &[][..]);
        for (index, message) in messages.iter().enumerate() {
            tools = message["place"]["tools"].as_array().map_or(tools, Vec::as_slice);
            let place = Place::deserialize(&message["place"]).ok().filter(|place| place.history == hash_so_far);
            places.extend(place.map(|place| Known { place, messages: index + 1, tools }));
            // Reasoning is left out, because it depends on the model that is chosen now.
            let parts = ["role", "content", "tool_calls", "tool_call_id"].map(|key| message[key].to_string());
            hash_so_far = parts.iter().fold(hash_so_far, |before, part| hash(before, part.as_bytes()));
        }
        let system_hash = hash(NO_HASH, system.as_bytes());
        Self { system, system_hash, messages, hash: hash_so_far, places, tools }
    }

    /// The instructions, when the model knows others.
    fn new_system(&self, known: &Place) -> Option<&str> {
        (known.system != self.system_hash).then_some(self.system.as_str())
    }
}

impl Running {
    /// Whether the conversation has only grown by results and messages of the user since the last answer.
    fn can_continue(&self, request: &Request, conversation: &Conversation) -> bool {
        let Some(known) = conversation.places.last() else { return false };
        let is_same = self.tip.as_ref() == Some(&known.place) && (self.level == OFF) == (request.level == OFF);
        is_same && !conversation.messages[known.messages..].iter().any(|message| message["role"] == "assistant")
    }

    async fn go_on(&mut self, request: &Request<'_>, conversation: &Conversation<'_>) -> Result<()> {
        let Some(known) = conversation.places.last() else { return Ok(()) };
        if self.model != request.model.config.id {
            self.model = request.model.config.id.clone();
            self.process.control(json!({ "subtype": "set_model", "model": self.model }), REPLY_TIMEOUT).await?;
        }
        if self.level != request.level {
            self.level = request.level.into();
            let settings = json!({ "effortLevel": self.level });
            self.process.control(json!({ "subtype": "apply_flag_settings", "settings": settings }), REPLY_TIMEOUT).await?;
        }
        self.process.add_tools(tools(request.tools, false)).await?;

        let mut content = Vec::from_iter(conversation.new_system(&known.place).map(changed_system));
        let mut results: Vec<(&str, Vec<Value>)> = Vec::new();
        for message in &conversation.messages[known.messages..] {
            match (message["tool_call_id"].as_str(), results.last_mut()) {
                (Some(id), _) => results.push((id, mcp_blocks(&message["content"]))),
                (None, Some((_, result))) if message["is_data"] == true => result.extend(mcp_blocks(&message["content"])),
                _ => content.extend(blocks(&message["content"])),
            }
        }
        // Before the results, so that it comes together with them.
        if !content.is_empty() || results.is_empty() {
            self.process.write(&user_message(content, true)).await?;
        }
        for (id, content) in results {
            self.process.give(id, json!({ "content": content })).await?;
        }
        Ok(())
    }

    /// Gives a new process what its session does not have, and asks for the answer.
    async fn catch_up(&mut self, conversation: &Conversation<'_>, known: Option<&Known<'_>>) -> Result<()> {
        let (before, new) = conversation.messages.split_at(known.map_or(0, |known| known.messages));
        let calls = before.last().map_or(&Value::Null, |answer| &answer["tool_calls"]);
        let mut frames = frames(new, calls);
        if frames.last().is_none_or(|(role, _)| *role != "user") {
            frames.push(("user", Vec::new()));
        }
        if let (Some(system), Some((_, content))) = (known.and_then(|known| conversation.new_system(&known.place)), frames.last_mut()) {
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
            while index < last && self.confirmation().await?["type"] != "result" {}
        }
        Ok(())
    }

    async fn confirmation(&mut self) -> Result<Value> {
        tokio::time::timeout(REPLY_TIMEOUT, self.process.next()).await.context("Claude Code does not respond")?
    }

    async fn read(&mut self, reply: &mut Reply, on: &mut impl FnMut(Delta)) -> Result<(), Attempt> {
        loop {
            let event = tokio::time::timeout(IDLE_TIMEOUT, self.process.next()).await;
            let event = event.map_err(|_| Attempt::again("Claude Code did not answer in time."))?.map_err(again)?;
            match event["type"].as_str() {
                Some("stream_event") if reply.take(&event["event"], on) => return Ok(()),
                Some("assistant") => reply.confirm(&event),
                Some("result") => return reply.end(&event),
                Some("rate_limit_event") if event["rate_limit_info"]["isUsingOverage"] == true && !self.has_warned => {
                    self.has_warned = true;
                    on(Delta::Notice(PAID));
                }
                Some("system") if event["subtype"] == "api_retry" => {
                    let attempt = event["attempt"].as_u64().and_then(|attempt| attempt.try_into().ok()).unwrap_or(1);
                    let delay = Duration::from_millis(event["retry_delay_ms"].as_f64().unwrap_or_default().max(0.0) as u64);
                    let error = match (event["error"].as_str(), event["error_status"].as_u64()) {
                        (_, Some(status)) => format!("HTTP {status}"),
                        (None | Some("unknown"), None) => "no answer from its server".into(),
                        (Some(error), None) => error.replace('_', " "),
                    };
                    reply.retry(attempt, delay, &error, on);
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
    let start = async |known: Option<&Known<'_>>| {
        let resume =
            known.map(|Known { place, .. }| Resume { session: &place.session, message: &place.message, is_copied: latest != Some(place) });
        // Tools that are new to the session come with the next request. Before the first one, they would change its start.
        let tools = known.map_or_else(|| tools(request.tools, true), |known| known.tools.to_vec());
        let (model, level) = (request.model.config.id.as_str(), request.level);
        let has_levels = !request.model.config.effort.levels().is_empty();
        let level = if has_levels { level } else { "" };
        let is_saved = request.worker.is_some();
        Process::start(Launch { model, level, system: &conversation.system, cwd: &request.cwd, tools, resume, is_saved }).await
    };

    let mut found = None;
    for known in conversation.places.iter().rev().take(MAX_PLACES) {
        match start(Some(known)).await {
            Ok((process, _)) => {
                found = Some((process, Some(known)));
                break;
            }
            // Claude Code deletes old sessions, and the end of one is missing when it was stopped too early.
            Err(error) if ["No conversation found", "No message found"].iter().any(|text| error.to_string().contains(text)) => {}
            Err(error) => return Err(fatal(error)),
        }
    }
    let count = |known: Option<&Known>| known.map_or(0, |known| known.messages);
    if count(conversation.places.last()) > count(found.as_ref().and_then(|(_, known)| *known)) {
        on(Delta::Notice(LOST));
    }
    let (process, known) = match found {
        Some(found) => found,
        None => (start(None).await.map_err(fatal)?.0, None),
    };

    let (model, level) = (request.model.config.id.clone(), request.level.to_string());
    let mut running = Running { process, tip: None, called: None, model, level, has_warned: false };
    running.catch_up(conversation, known).await.map_err(again)?;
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
        message["place"] = json!(Place { session: "s".into(), message: id.into(), history: read(before).hash, ..Place::default() });
        message
    }

    #[test]
    fn an_answer_counts_only_after_the_same_conversation() {
        let mut messages = vec![said("user", "a")];
        messages.push(answer(&messages, "b"));
        messages.push(said("user", "c"));
        messages.push(answer(&messages, "d"));
        messages.push(said("user", "e"));
        let places = |messages: &[Value]| -> Vec<String> {
            read(messages).places.iter().map(|known| format!("{}{}", known.messages, known.place.message)).collect()
        };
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
    fn a_session_keeps_the_tools_that_it_had() {
        let mut messages = Vec::new();
        for (id, tools) in [("a", Some(json!(["read"]))), ("b", None), ("c", Some(json!(["read", "echo"]))), ("d", None)] {
            messages.push(said("user", "Go on."));
            let mut answer = answer(&messages, id);
            if let Some(tools) = tools {
                answer["place"]["tools"] = tools;
            }
            messages.push(answer);
        }
        let conversation = read(&messages);
        let known: Vec<usize> = conversation.places.iter().map(|known| known.tools.len()).collect();
        assert_eq!((known, conversation.tools.len()), (vec![1, 1, 2, 2], 2));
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
