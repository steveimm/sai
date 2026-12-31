use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::message::Assistant;
use super::{Attempt, Delta, Failure, IDLE_TIMEOUT, Request};
use crate::config::{Effort, Model, ModelConfig, Provider};
use crate::text::{NO_HASH, hash};
use convert::{changed_system, frames, instructions, new_tools, news, tools, user_message};
use process::{Launch, OFF, Process, REPLY_TIMEOUT, Resume, USAGE};
use reply::Reply;

mod convert;
mod limits;
mod process;
mod reply;

use super::limits::Limit;
pub use process::{check_login, within};

/// How long the process of an agent waits for the next request. It needs much memory, and another one starts quickly.
const REST: Duration = Duration::from_secs(5 * 60);
/// The same while it waits for the result of a call.
const LONG_REST: Duration = Duration::from_secs(60 * 60);
/// How long it can take until an answer with calls is in the session. Any other answer is there when it arrives.
const WRITE_TIME: Duration = Duration::from_millis(300);
/// How long the end of a process waits for its cost. Claude Code first asks its server for the limits of the plan.
const COST_TIMEOUT: Duration = Duration::from_secs(2);
/// How many answers it goes back to find one that Claude Code still has.
const MAX_PLACES: usize = 3;
const WINDOW: u64 = 1_000_000;
/// The window up to version 4.6, unless the ID ends in `[1m]`. Claude Code does not name it, and later models have the large one.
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
    /// Set for a subagent, which seldom waits for longer than five minutes between its requests.
    has_short_cache: bool,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    /// The last answer, as long as nothing comes after it in its session. A session only finds the messages of its latest branch.
    latest: Option<Place>,
    /// How many earlier thoughts were not accepted in the last request.
    dropped: usize,
    /// The cost of ended processes in dollars that no request has counted yet.
    uncounted: f64,
    /// The same for processes that still have to say it.
    ending: JoinSet<f64>,
}

struct Running {
    process: Process,
    /// Its last answer.
    tip: Option<Place>,
    /// When this answer came, if it has calls.
    called: Option<Instant>,
    /// Whether it still has to say what this answer has cost.
    owes_cost: bool,
    /// The calls of this answer that Claude Code did not refuse, so it waits for their results.
    accepted: Vec<String>,
    /// How many of its tools the last request had. The model hears of the others with the next one.
    tools: usize,
    /// Tools that are new to the session. Before the first request, they would change its start.
    new_tools: Vec<Value>,
    model: String,
    provider: String,
    level: String,
    has_warned: bool,
    /// What its session has cost so far in dollars, with all earlier processes. None until it has said so.
    cost: Option<f64>,
}

impl Worker {
    pub fn new(has_short_cache: bool) -> Self {
        Self { has_short_cache, ..Self::default() }
    }

    /// Ends the process. Returns the cost in dollars that no request has counted yet.
    pub async fn stop(&self) -> f64 {
        let mut state = self.state.lock().await;
        state.finish().await;
        let ending = std::mem::take(&mut state.ending).join_all().await;
        std::mem::take(&mut state.uncounted) + ending.iter().sum::<f64>()
    }

    /// Ends a process that has asked the model again by itself, when nobody waits for the answer.
    pub async fn stop_alone(&self) {
        let mut state = self.state.lock().await;
        if state.running.as_ref().is_some_and(Running::is_alone) {
            state.finish().await;
        }
    }

    fn rest(self: &Arc<Self>, limit: Duration) {
        let (worker, before) = (Arc::downgrade(self), self.requests.load(Ordering::Relaxed));
        tokio::spawn(async move {
            tokio::time::sleep(limit).await;
            if let Some(worker) = worker.upgrade().filter(|worker| worker.requests.load(Ordering::Relaxed) == before) {
                worker.state.lock().await.finish().await;
            }
        });
    }
}

impl State {
    /// Ends the process, but not before its last answer is in the session, where the next process needs it.
    async fn stop(&mut self) {
        if let Some(running) = self.running.take() {
            running.wait_for_session().await;
        }
    }

    /// The same, but first asks for the cost of an answer with calls, which otherwise comes with the next request.
    async fn finish(&mut self) {
        if let Some(running) = &mut self.running {
            self.uncounted += running.owed_cost().await;
        }
        self.stop().await;
    }

    /// The same after a request that was stopped or has failed. The user does not wait for the cost,
    /// so a later request or `Worker::stop` counts it.
    async fn leave(&mut self) {
        let Some(mut running) = self.running.take_if(|running| running.owes_cost) else { return self.stop().await };
        running.wait_for_session().await;
        self.ending.spawn(async move { running.owed_cost().await });
    }
}

/// Starts Claude Code to ask it something about the account that is signed in, and not a model.
async fn start() -> Result<(Process, Value)> {
    let cwd = std::env::temp_dir();
    let launch = Launch {
        model: "default",
        level: "",
        system: "",
        cwd: &cwd,
        tools: Vec::new(),
        resume: None,
        is_saved: false,
        has_short_cache: true,
    };
    Process::start(launch).await
}

/// How much of the limits of the plan is used up. During a conversation, the answers come with it.
pub async fn limits() -> Result<Vec<Limit>> {
    let (mut process, _) = start().await?;
    Ok(Limit::read(&process.usage().await?))
}

pub async fn list_models(name: &str, provider: &Provider) -> Result<Vec<Model>> {
    let (_, about) = start().await?;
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
    let is_large = version(resolved) > (4, 6) || [id, resolved].iter().any(|name| name.ends_with("[1m]"));
    Some(ModelConfig {
        name: model["displayName"].as_str().map(String::from),
        context_window: Some(if is_large { WINDOW } else { OLD_WINDOW }),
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
    // Without a worker, nothing follows, so the process leaves no session.
    let single = Arc::default();
    let worker = request.worker.unwrap_or(&single);
    worker.requests.fetch_add(1, Ordering::Relaxed);
    let mut state = worker.state.lock().await;

    let mut reply = Reply::new(request.empty_message(), request.tools);
    reply.dropped = state.dropped;
    let answered = cancel.run_until_cancelled(answer(request, &mut state, &mut reply, on)).await;
    state.dropped = reply.dropped;
    if !matches!(answered, Some(Ok(()))) {
        // This ends the response too, but only after the cost of the answer before is known.
        state.leave().await;
    }
    while let Some(Ok(cost)) = state.ending.try_join_next() {
        state.uncounted += cost;
    }
    reply.add_cost(std::mem::take(&mut state.uncounted), on);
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
        worker.rest(if reply.message.tool_calls.is_empty() { REST } else { LONG_REST });
    }
    Ok(reply.message)
}

async fn answer(request: &Request<'_>, state: &mut State, reply: &mut Reply, on: &mut impl FnMut(Delta)) -> Result<(), Attempt> {
    let (system, messages) = request.messages.split_first().map_or((&Value::Null, &[][..]), |(system, messages)| (system, messages));
    let conversation = Conversation::read(instructions(system["content"].as_str().unwrap_or_default()), messages);

    let can_continue = match &mut state.running {
        Some(running) => running.can_continue(request, &conversation).await,
        None => false,
    };
    if !can_continue {
        state.finish().await;
    }
    let latest = state.latest.take();
    let running = match &mut state.running {
        Some(running) => {
            running.go_on(request, &conversation).await.map_err(again)?;
            running
        }
        none => none.insert(begin(request, &conversation, latest.as_ref(), on).await?),
    };
    running.read(reply, on).await?;

    let tools = &running.process.tools[..running.tools];
    let place = Place {
        session: std::mem::take(&mut reply.session),
        message: std::mem::take(&mut reply.last_part),
        history: conversation.hash,
        system: conversation.system_hash,
        tools: if tools == conversation.tools { Vec::new() } else { tools.to_vec() },
    };
    let has_calls = !reply.message.tool_calls.is_empty();
    running.called = has_calls.then(Instant::now);
    running.owes_cost = has_calls;
    running.accepted = reply.accepted();
    running.tip = Some(place.clone());
    if !has_calls {
        state.latest = Some(place.clone());
    }
    if request.worker.is_none() || place.message.is_empty() {
        state.finish().await;
    }
    if !place.message.is_empty() {
        reply.message.place = Some(Box::new(place));
    }
    Ok(())
}

fn again(error: anyhow::Error) -> Attempt {
    Attempt::again(format!("{error:#}"))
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

/// Folds the bytes that a value serializes to into a hash, without building a String of them.
struct Hashing(u64);

impl std::io::Write for Hashing {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = hash(self.0, bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> Conversation<'a> {
    fn read(system: String, messages: &'a [Value]) -> Self {
        let (mut hash_so_far, mut places, mut tools) = (NO_HASH, Vec::new(), &[][..]);
        for (index, message) in messages.iter().enumerate() {
            tools = message["place"]["tools"].as_array().map_or(tools, Vec::as_slice);
            let place = Place::deserialize(&message["place"]).ok().filter(|place| place.history == hash_so_far);
            places.extend(place.map(|place| Known { place, messages: index + 1, tools }));
            // Reasoning is left out, because it depends on the model that is chosen now.
            let mut hasher = Hashing(hash_so_far);
            for key in ["role", "content", "tool_calls", "tool_call_id"] {
                serde_json::to_writer(&mut hasher, &message[key]).expect("a Value serializes without an error");
            }
            hash_so_far = hasher.0;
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
    /// Whether Claude Code refused all calls of the last answer. Then it asks for the next answer at once.
    fn is_alone(&self) -> bool {
        self.called.is_some() && self.accepted.is_empty()
    }

    /// Whether the conversation has only grown by results and messages of the user since the last answer.
    async fn can_continue(&mut self, request: &Request<'_>, conversation: &Conversation<'_>) -> bool {
        let Some(known) = conversation.places.last() else { return false };
        let level = request.model.config.effort.chosen(request.level);
        // A running process can only change between these.
        let is_effort = |level: &str| !["", OFF].contains(&level);
        let keeps_level = self.level == level || is_effort(&self.level) && is_effort(level);
        let is_same = self.tip.as_ref() == Some(&known.place) && keeps_level;
        let has_new = |role: &str| conversation.messages[known.messages..].iter().any(|message| message["role"] == role);
        if !is_same || has_new("assistant") {
            return false;
        }
        if self.is_alone() {
            // It has asked for the next answer already, so a message would come too late.
            return !has_new("user") && conversation.new_system(&known.place).is_none();
        }
        !self.process.has_gone_on().await.unwrap_or(true)
    }

    /// What the session has cost since the last time. Of an answer with calls, that comes with the next request.
    fn new_cost(&mut self, total: &Value) -> f64 {
        let Some(total) = total.as_f64() else { return 0.0 };
        self.owes_cost = false;
        (total - self.cost.replace(total).unwrap_or(total)).max(0.0)
    }

    /// Asks for the cost of an answer with calls, if no request has brought it.
    async fn owed_cost(&mut self) -> f64 {
        if !self.owes_cost {
            return 0.0;
        }
        let usage = within(COST_TIMEOUT, self.process.usage()).await.unwrap_or_default();
        self.new_cost(&usage["session"]["total_cost_usd"])
    }

    /// Waits until its last answer is in the session.
    async fn wait_for_session(&self) {
        if let Some(called) = self.called {
            tokio::time::sleep_until((called + WRITE_TIME).into()).await;
        }
    }

    async fn go_on(&mut self, request: &Request<'_>, conversation: &Conversation<'_>) -> Result<()> {
        let Some(known) = conversation.places.last() else { return Ok(()) };
        self.process.ask_usage().await?;
        if self.model != request.model.config.id {
            self.model = request.model.config.id.clone();
            self.process.control(json!({ "subtype": "set_model", "model": self.model }), REPLY_TIMEOUT).await?;
        }
        let level = request.model.config.effort.chosen(request.level);
        if self.level != level {
            self.level = level.into();
            let settings = json!({ "effortLevel": self.level });
            self.process.control(json!({ "subtype": "apply_flag_settings", "settings": settings }), REPLY_TIMEOUT).await?;
        }
        self.process.add_tools(tools(request.tools, false)).await?;
        self.tools = self.process.tools.len();

        let (mut content, results) = news(&conversation.messages[known.messages..], &self.accepted);
        content.splice(..0, conversation.new_system(&known.place).map(changed_system));
        // Before the results, so that it comes together with them.
        if !content.is_empty() || results.is_empty() {
            self.process.write(&user_message(content, true)).await?;
        }
        // Also those of calls that it should have refused. Nothing happens when it did, and otherwise it would wait for them.
        for (id, content) in results {
            self.process.give(id, json!({ "content": content })).await?;
        }
        Ok(())
    }

    /// Gives a new process what its session does not have, and asks for the answer.
    async fn catch_up(&mut self, conversation: &Conversation<'_>, known: Option<&Known<'_>>) -> Result<()> {
        self.process.ask_usage().await?;
        let (before, new) = conversation.messages.split_at(known.map_or(0, |known| known.messages));
        let calls = before.last().map_or(&Value::Null, |answer| &answer["tool_calls"]);
        let mut frames = frames(new, calls);
        if frames.last().is_none_or(|(role, _)| *role != "user") {
            frames.push(("user", Vec::new()));
        }
        if let Some((_, content)) = frames.last_mut() {
            let system = known.and_then(|known| conversation.new_system(&known.place)).map(changed_system);
            let is_new = |tool: &&Value| self.process.tools.iter().all(|known| known["name"] != tool["name"]);
            let names: Vec<&str> = self.new_tools.iter().filter(is_new).filter_map(|tool| tool["name"].as_str()).collect();
            let tools = (!names.is_empty()).then(|| new_tools(&names));
            // Results have to come first, and what the user said stays at the end.
            let results = content.iter().take_while(|block| block["type"] == "tool_result").count();
            content.splice(results..results, system.into_iter().chain(tools));
        }

        let last = frames.len() - 1;
        for (index, (role, content)) in frames.into_iter().enumerate() {
            if role == "assistant" {
                self.process.write(&json!({ "type": "assistant", "message": { "role": "assistant", "content": content } })).await?;
                continue;
            }
            self.process.write(&user_message(content, index == last)).await?;
            // It confirms each message that asks for nothing.
            if index < last {
                within(REPLY_TIMEOUT, self.process.wait_for(|event| event["type"] == "result")).await?;
            }
        }
        Ok(())
    }

    /// Waits until Claude Code makes the first call or says that it makes none. The answers to refused calls came before.
    async fn hear_of_calls(&mut self, reply: &mut Reply) -> Result<()> {
        let accepted = reply.accepted();
        if accepted.is_empty() {
            return Ok(());
        }
        let is_accepted = |id: &Value| accepted.iter().any(|accepted| id == accepted);
        let is_result = |event: &Value| event["type"] == "user" && is_accepted(&event["message"]["content"][0]["tool_use_id"]);
        let is_call = |event: &Value| event["request"]["message"]["method"] == "tools/call";
        let is_sign = |event: &Value| is_result(event) || is_call(event);
        let sign = match self.process.take_early(is_sign) {
            Some(sign) => sign,
            None => within(REPLY_TIMEOUT, self.process.wait_for(is_sign)).await?,
        };
        if is_result(&sign) {
            reply.refuse_all(&sign["message"]["content"][0]);
        }
        Ok(())
    }

    async fn read(&mut self, reply: &mut Reply, on: &mut impl FnMut(Delta)) -> Result<(), Attempt> {
        let mut deadline = Instant::now() + IDLE_TIMEOUT;
        loop {
            let event = tokio::time::timeout_at(deadline.into(), self.process.next()).await;
            let event = event.map_err(|_| Attempt::again("Claude Code did not answer in time."))?.map_err(again)?;
            // While it waits for something, it only says that every now and then.
            if event["type"] != "tool_progress" {
                deadline = Instant::now() + IDLE_TIMEOUT;
            }
            match event["type"].as_str() {
                Some("stream_event") => {
                    if reply.take(&event["event"], on) {
                        // It has read a list of tools that came with the beginning of the answer long before the end.
                        reply.refuse(&self.process.tools);
                        if reply.is_blocked() {
                            self.hear_of_calls(reply).await.map_err(again)?;
                        }
                        return Ok(());
                    }
                    if event["event"]["type"] == "message_start" {
                        self.process.add_tools(std::mem::take(&mut self.new_tools)).await.map_err(again)?;
                    }
                }
                Some("assistant") => reply.keep(&event),
                Some("control_response") if event["response"]["request_id"] == USAGE => {
                    let usage = &event["response"]["response"];
                    reply.add_cost(self.new_cost(&usage["session"]["total_cost_usd"]), on);
                    on(Delta::Limits(Limit::read(usage)));
                }
                Some("result") => {
                    reply.add_cost(self.new_cost(&event["total_cost_usd"]), on);
                    return reply.end(&event);
                }
                Some("rate_limit_event") if event["rate_limit_info"]["isUsingOverage"] == true && !self.has_warned => {
                    self.has_warned = true;
                    on(Delta::Warning(PAID));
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
                Some("system") if event["subtype"] == "model_refusal_fallback" => {
                    let warning = refusal_warning(&event, &self.model);
                    on(Delta::Warning(&warning));
                    if let Some(fallback) = event["fallback_model"].as_str() {
                        reply.message.model = format!("{}/{fallback}", self.provider);
                        if event["scope"] != "local" {
                            self.model = fallback.into();
                        }
                    }
                }
                Some("system") if event["subtype"] == "model_refusal_no_fallback" => {
                    let warning = refusal_warning(&event, &self.model);
                    on(Delta::Warning(&warning));
                }
                _ => {}
            }
        }
    }
}

fn refusal_warning(event: &Value, model: &str) -> String {
    let details = event["api_refusal_category"]
        .as_str()
        .filter(|category| !category.is_empty())
        .map_or_else(String::new, |category| format!(" ({category})"));
    let original = event["original_model"].as_str().unwrap_or(model);
    match (event["subtype"].as_str(), event["fallback_model"].as_str()) {
        (Some("model_refusal_fallback"), Some(fallback)) => {
            format!("Claude Code switched from {original} to {fallback} after a safeguard flagged the request{details}.")
        }
        _ => format!("Claude Code did not switch from {original} after a safeguard flagged the request{details}."),
    }
}

/// Starts a process that has as much of the conversation as Claude Code still knows, and gives it the rest.
async fn begin(
    request: &Request<'_>,
    conversation: &Conversation<'_>,
    latest: Option<&Place>,
    on: &mut impl FnMut(Delta),
) -> Result<Running, Attempt> {
    let level = request.model.config.effort.chosen(request.level);
    let start = async |known: Option<&Known<'_>>| {
        let resume =
            known.map(|Known { place, .. }| Resume { session: &place.session, message: &place.message, is_copied: latest != Some(place) });
        let tools = known.map_or_else(|| tools(request.tools, true), |known| known.tools.to_vec());
        let model = request.model.config.id.as_str();
        let is_saved = request.worker.is_some();
        let has_short_cache = request.worker.is_none_or(|worker| worker.has_short_cache);
        Process::start(Launch { model, level, system: &conversation.system, cwd: &request.cwd, tools, resume, is_saved, has_short_cache })
            .await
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
            Err(error) => return Err(error.into()),
        }
    }
    let count = |known: Option<&Known>| known.map_or(0, |known| known.messages);
    if count(conversation.places.last()) > count(found.as_ref().and_then(|(_, known)| *known)) {
        on(Delta::Warning(LOST));
    }
    let (process, known) = match found {
        Some(found) => found,
        None => (start(None).await?.0, None),
    };

    let (model, level) = (request.model.config.id.clone(), level.to_string());
    let provider = request.model.provider.clone();
    // Only a new session has cost nothing yet for sure.
    let cost = known.is_none().then_some(0.0);
    let (tools, new_tools) = (process.tools.len(), tools(request.tools, false));
    let mut running = Running {
        process,
        tip: None,
        called: None,
        owes_cost: false,
        accepted: Vec::new(),
        tools,
        new_tools,
        model,
        provider,
        level,
        has_warned: false,
        cost,
    };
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
    fn refusal_warnings_name_the_models_and_omit_a_missing_category() {
        let fallback = json!({
            "subtype": "model_refusal_fallback",
            "original_model": "claude-opus-5",
            "fallback_model": "claude-opus-4-8",
            "api_refusal_category": "cyber",
        });
        assert_eq!(
            refusal_warning(&fallback, "default"),
            "Claude Code switched from claude-opus-5 to claude-opus-4-8 after a safeguard flagged the request (cyber)."
        );
        let no_category = json!({
            "subtype": "model_refusal_fallback",
            "original_model": "claude-opus-5",
            "fallback_model": "claude-opus-4-8",
            "api_refusal_category": null,
        });
        assert_eq!(
            refusal_warning(&no_category, "default"),
            "Claude Code switched from claude-opus-5 to claude-opus-4-8 after a safeguard flagged the request."
        );
        let no_fallback = json!({
            "subtype": "model_refusal_no_fallback",
            "original_model": "claude-opus-4-8",
            "api_refusal_category": "cyber",
        });
        assert_eq!(
            refusal_warning(&no_fallback, "default"),
            "Claude Code did not switch from claude-opus-4-8 after a safeguard flagged the request (cyber)."
        );
    }

    #[test]
    fn models_are_described_as_claude_code_lists_them() {
        let model = |value: Value| describe(&value).unwrap();
        let new = model(json!({
            "value": "opus",
            "resolvedModel": "claude-opus-5-6",
            "displayName": "Opus 5.6",
            "supportedEffortLevels": ["low", "max"],
        }));
        assert_eq!((new.name.as_deref(), new.window(), new.effort.levels()), (Some("Opus 5.6"), 1_000_000, vec!["low", "max"]));
        let old = model(json!({ "value": "claude-haiku-4-5-20251001", "supportsThinkingOff": true }));
        assert_eq!((old.window(), old.effort.levels()), (200_000, vec!["off", "high"]));
        let window = |resolved: &str| model(json!({ "value": "sonnet", "resolvedModel": resolved })).window();
        assert_eq!([window("claude-sonnet-4-6"), window("claude-sonnet-4-6[1m]")], [200_000, 1_000_000]);
        assert!(describe(&json!({ "value": "default" })).is_none());
        assert_eq!([version("claude-sonnet-5"), version("claude-opus-4-6[1m]")], [(5, 0), (4, 6)]);
    }
}
