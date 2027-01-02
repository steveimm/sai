use std::sync::Arc;
use std::time::Instant;

use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::agent::{Agent, Event, Retry};
use crate::llm::message::{from_sai, push_user, to_wire};
use crate::llm::{Delta, Failure, Request};
use crate::session::Entry;
use crate::text::tokens;
use crate::tools;

const PROMPT: &str = include_str!("prompts/recap.md");

/// A recap that is being made.
#[derive(Clone)]
pub struct Recap {
    pub started: Instant,
    pub retry: Option<Retry>,
    cancel: CancellationToken,
}

impl Agent {
    /// Makes a recap next to the run of the agent, and neither waits for the other. False when one is already being made.
    /// Once `settled` is cancelled, it is certain which model the session uses.
    pub fn start_recap(self: &Arc<Self>, settled: CancellationToken) -> bool {
        let cancel = CancellationToken::new();
        let mut current = self.recap.lock().unwrap();
        if current.is_some() {
            return false;
        }
        *current = Some(Recap { started: Instant::now(), retry: None, cancel: cancel.clone() });
        drop(current);

        let agent = self.clone();
        self.by_user.lock().unwrap().spawn(async move {
            cancel.run_until_cancelled(settled.cancelled()).await;
            let result = agent.recap(&cancel).await;
            let outcome = agent.summary_outcome(result, &cancel);
            // When it was stopped, another one can be there already.
            agent.recap.lock().unwrap().take_if(|_| !cancel.is_cancelled());
            agent.emit(Event::RecapEnded { outcome });
        });
        true
    }

    /// The recap that is being made and was not stopped.
    pub fn current_recap(&self) -> Option<Recap> {
        self.recap.lock().unwrap().clone()
    }

    /// Stops the recap. False when none is being made.
    pub fn stop_recap(&self) -> bool {
        let mut current = self.recap.lock().unwrap();
        current.take().is_some_and(|recap| {
            recap.cancel.cancel();
            true
        })
    }

    /// Shows a short summary of the conversation to the user. The conversation itself stays as it is.
    async fn recap(&self, cancel: &CancellationToken) -> Result<(), String> {
        if self.session().context().is_empty() {
            return Err("There is nothing to summarize yet.".into());
        }
        let choice = self.find_choice(cancel).await?;

        tools::ready(self, cancel).await;
        // The request repeats the last one, so the server can reuse its prompt cache.
        let (conversation, after) = self.whole_context();
        let mut messages = to_wire(&self.system(), &conversation, &choice.model);
        let instruction = from_sai(PROMPT.trim_end());
        push_user(&mut messages, json!(instruction));
        // During a run, results can have arrived since the last count.
        let (used, window) = (self.update_context(), self.window());
        let config = self.shared.config();
        let request = Request {
            model: &choice.model,
            level: &choice.level,
            messages,
            tools: &tools::definitions(self),
            response_format: None,
            allow_tools: false,
            prompt_tokens: used + tokens(instruction.len()),
            window,
            compaction: &config.compaction,
            cwd: self.cwd(),
            worker: None,
            codex: None,
        };
        let on = |delta: Delta| {
            if let Delta::Retry { attempt, delay, error } = delta
                && let Some(recap) = &mut *self.recap.lock().unwrap()
            {
                recap.retry = Some((attempt, Instant::now() + delay, error.into()));
            }
        };
        let text = self.summarize(request, cancel, on).await.map_err(|failure| match failure {
            Failure::Overflow { message, .. } => {
                self.remember_refusal();
                format!("The conversation is too long for a recap. Use /compact first.\n{message}")
            }
            failure => format!("The recap failed. {}", failure.message()),
        })?;
        self.push(Entry::Recap { text, after });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use serde_json::Value;

    use super::*;
    use crate::agent::Outcome;
    use crate::agent::prompt::System;
    use crate::config::{Model, ModelConfig, Provider};
    use crate::llm::message::{Assistant, Message, Part, ToolCall, ToolResult, ToolStatus, Usage};
    use crate::session::Session;

    /// A server that gives these answers with their finish reasons, one for each request, and keeps the requests.
    /// With the reason "error", the text says why the request was refused. All others count 40 tokens.
    fn serve(answers: &'static [(&str, &str)]) -> (String, Arc<Mutex<Vec<Value>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let requests: Arc<Mutex<Vec<Value>>> = Arc::default();
        let seen = requests.clone();
        std::thread::spawn(move || {
            for ((text, finish), stream) in answers.iter().zip(listener.incoming()) {
                let mut reader = BufReader::new(stream.unwrap());
                let head: Vec<String> = reader.by_ref().lines().map(Result::unwrap).take_while(|line| !line.is_empty()).collect();
                let length = head.iter().find_map(|line| line.to_lowercase().strip_prefix("content-length: ")?.parse().ok());
                let mut body = vec![0; length.unwrap()];
                reader.read_exact(&mut body).unwrap();
                seen.lock().unwrap().push(serde_json::from_slice(&body).unwrap());

                let chunk = match *finish {
                    "error" => json!({ "error": { "message": text } }),
                    _ => json!({
                        "choices": [{ "delta": { "content": text }, "finish_reason": finish }],
                        "usage": { "completion_tokens": 40 },
                    }),
                };
                let reply = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
                write!(reader.get_mut(), "{reply}data: {chunk}\n\ndata: [DONE]\n\n").unwrap();
            }
        });
        (url, requests)
    }

    /// An agent that has not chosen the only model yet, and the folder of its session.
    fn agent(name: &str, base_url: String) -> (Arc<Agent>, PathBuf) {
        let provider = Provider { base_url, ..Provider::default() };
        let model = Model::new("p", &provider, ModelConfig { images: true, max_tokens: Some(100_000), ..ModelConfig::named("m") });
        let (agent, folder) = Agent::in_folder(name, System { text: "Be brief.".into(), ..System::default() });
        agent.shared.models.write().unwrap().push(Arc::new(model));
        (agent, folder)
    }

    fn recaps(agent: &Agent) -> Vec<String> {
        let session = Session::read(&agent.session().path).unwrap();
        let text = |entry: &Entry| if let Entry::Recap { text, .. } = entry { Some(text.clone()) } else { None };
        session.entries().iter().filter_map(text).collect()
    }

    /// The number that the last compaction shows.
    fn freed(agent: &Agent) -> u64 {
        match agent.session().entries().last() {
            Some(Entry::Compaction { tokens_freed, .. }) => *tokens_freed,
            _ => panic!("The last entry is no compaction."),
        }
    }

    #[tokio::test]
    async fn a_recap_looks_for_a_model_when_none_was_there_at_the_start() {
        let (base_url, _) = serve(&[("You wanted a build.", "stop")]);
        let (agent, folder) = agent("recap-model", base_url);
        agent.push(Entry::Message { message: Message::User { content: vec![Part::text("Build it.")] } });
        assert_eq!(agent.recap(&CancellationToken::new()).await, Ok(()));
        assert_eq!(recaps(&agent), ["You wanted a build."]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn a_conversation_that_is_too_long_for_a_recap_can_be_compacted() {
        const TOO_LONG: (&str, &str) = ("The prompt is too long.", "error");
        const SUMMARY: (&str, &str) = ("You wanted a build.", "stop");
        let (base_url, _) = serve(&[TOO_LONG, SUMMARY, TOO_LONG, SUMMARY, TOO_LONG, SUMMARY, TOO_LONG]);
        let (agent, folder) = agent("recap-long", base_url);
        let cancel = CancellationToken::new();
        let texts = ["Build it. ".repeat(400), "Test it.".into(), "Ship it.".into()];
        agent.push_all(texts.map(|text| Message::User { content: vec![Part::text(text)] }));
        assert_eq!(agent.compact(None, false, &cancel).await, Ok(false));

        // The recent messages go only when nothing older is left.
        for (compacted, messages) in [(true, 3), (true, 2), (true, 1), (false, 1)] {
            assert!(agent.recap(&cancel).await.unwrap_err().contains("Use /compact first."));
            let before = agent.update_context();
            assert_eq!(agent.compact(None, false, &cancel).await, Ok(compacted));
            assert_eq!(agent.session().context().len(), messages);
            if compacted {
                assert_eq!(freed(&agent), before.saturating_sub(agent.context().0));
            }
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn a_compaction_frees_what_the_size_drops_by_also_after_going_back() {
        for goes_back in [false, true] {
            let (base_url, _) = serve(&[("You wanted a build.", "stop")]);
            let (agent, folder) = agent(&format!("freed-{goes_back}"), base_url);
            let user = |text: String| Message::User { content: vec![Part::text(text)] };
            // The server has counted more than the estimate.
            let usage = Some(Usage { input: 60_000, ..Usage::default() });
            let answer = Message::Assistant(Assistant { text: "Built.".into(), usage, ..Assistant::default() });
            agent.push_all([user("Build it.".into()), answer, user("Test it. ".repeat(9_000))]);
            if goes_back {
                // The model then hears of the work that it no longer sees, in front of the summary.
                let here = agent.session().entries().len() - 1;
                let call = ToolCall { id: "a".into(), name: "bash".into(), arguments: "{}".into(), extra_content: None, refusal: None };
                let result = ToolResult::new("a", "bash", ToolStatus::Completed, vec![Part::text("tested")]);
                agent.push_all([Message::Assistant(Assistant { tool_calls: vec![call], ..Assistant::default() }), Message::Tool(result)]);
                agent.go_to(here);
            }

            let before = agent.update_context();
            assert_eq!(agent.compact(None, false, &CancellationToken::new()).await, Ok(true));
            assert_eq!(agent.session().context().len(), if goes_back { 3 } else { 2 });
            assert_eq!(freed(&agent), before - agent.context().0);
            assert!(freed(&agent) > 50_000);
            assert_eq!(agent.generated.load(Ordering::Relaxed), 40);
            std::fs::remove_dir_all(folder).unwrap();
        }
    }

    #[tokio::test]
    async fn a_named_window_counts_at_once_and_leaves_less_room_for_the_answer() {
        const REFUSED: &str = "This model's maximum context length is 14000 tokens. However, you requested 104000 tokens.";
        let (base_url, requests) = serve(&[(REFUSED, "error"), ("You wanted a build.", "stop")]);
        let (agent, folder) = agent("recap-room", base_url);
        agent.push(Entry::Message { message: Message::User { content: vec![Part::text("Build it.")] } });
        assert_eq!(agent.recap(&CancellationToken::new()).await, Ok(()));
        assert_eq!(agent.window(), 14_000);

        let requests = requests.lock().unwrap();
        assert_eq!(requests[0]["messages"], requests[1]["messages"]);
        assert!(requests[1]["max_tokens"].as_u64().unwrap() < 14_000);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn images_that_a_server_refuses_are_not_replaced_by_a_summary() {
        let (base_url, requests) = serve(&[("decoded body exceeds 100 bytes", "error"), ("You sent an image.", "stop")]);
        let (agent, folder) = agent("recap-image", base_url);
        let cancel = CancellationToken::new();
        let image = Part::Image { mime: "image/png".into(), data: "QQ==".into() };
        agent.push_all([vec![Part::text("Hello.")], vec![image]].map(|content| Message::User { content }));
        assert!(agent.recap(&cancel).await.is_err());
        assert_eq!(agent.compact(None, false, &cancel).await, Ok(false));
        assert_eq!(requests.lock().unwrap().len(), 1);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn a_recap_during_a_call_changes_neither_the_run_nor_its_next_request() {
        let (base_url, requests) = serve(&[("You wanted a build.\n", "stop"), ("You wan", "length")]);
        let (agent, folder) = agent("recap", base_url);
        let cancel = CancellationToken::new();
        let choice = agent.find_choice(&cancel).await.unwrap();
        let call = |id: &str| ToolCall { id: id.into(), name: "bash".into(), arguments: "{}".into(), extra_content: None, refusal: None };
        let result = |id: &str| Message::Tool(ToolResult::new(id, "bash", ToolStatus::Completed, vec![Part::text("built")]));
        let response = Message::Assistant(Assistant { tool_calls: vec![call("a"), call("b")], ..Assistant::default() });
        agent.begin();
        agent.push_all([Message::User { content: vec![Part::text("Build it.")] }, response, result("a")]);
        let events = agent.shared.events.clone();
        while events.try_recv().is_some() {}

        let generated = agent.generated.load(Ordering::Relaxed);
        assert_eq!(agent.recap(&cancel).await, Ok(()));
        // The result that had arrived was counted for the room of the answer.
        assert_eq!(agent.context().0, agent.update_context());
        // The one that was cut is not kept.
        assert!(agent.recap(&cancel).await.is_err());
        assert_eq!(recaps(&agent), ["You wanted a build."]);
        let is_entry = |(_, event): &(String, Event)| matches!(event, Event::Entry(_, Entry::Usage { .. } | Entry::Recap { .. }));
        assert!(std::iter::from_fn(|| events.try_recv()).all(|event| is_entry(&event)));
        assert_eq!(agent.generated.load(Ordering::Relaxed), generated);

        agent.push_all([result("b")]);
        let next = agent.conversation(&choice.model);
        let requests = requests.lock().unwrap();
        let asked = requests[0]["messages"].as_array().unwrap();
        assert_eq!((&asked[..4], next.len()), (&next[..4], 5));
        assert_eq!((&asked[4]["tool_call_id"], asked[4]["content"] == next[4]["content"]), (&json!("b"), false));
        assert_eq!(asked[5..], [json!({ "role": "user", "content": from_sai(PROMPT.trim_end()) })]);
        assert_eq!((&requests[0]["tools"], &requests[0]["tool_choice"]), (&json!(tools::definitions(&agent)), &json!("none")));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn a_recap_that_was_stopped_makes_room_for_another_one_and_ends_with_the_session() {
        const BUSY: (&str, &str) = ("Overloaded", "error");
        let (base_url, _) = serve(&[BUSY, BUSY]);
        let (agent, folder) = agent("recap-stop", base_url);
        agent.push(Entry::Message { message: Message::User { content: vec![Part::text("Build it.")] } });
        let settled = CancellationToken::new();
        settled.cancel();
        // Until the first attempt has failed. Then it waits before the next one.
        let has_failed = async || {
            while agent.current_recap().unwrap().retry.is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };

        assert!(agent.start_recap(settled.clone()) && !agent.start_recap(settled.clone()));
        has_failed().await;
        assert!(agent.stop_recap() && !agent.stop_recap());
        assert!(agent.start_recap(settled));
        let events = agent.shared.events.clone();
        let outcome = loop {
            if let (_, Event::RecapEnded { outcome }) = events.recv().await {
                break outcome;
            }
        };
        assert_eq!(outcome, Outcome::Interrupted);
        // The end of the first one leaves the second one alone.
        has_failed().await;

        agent.close();
        agent.clone().drive().await;
        assert!(agent.current_recap().is_none());
        assert_eq!(Arc::strong_count(&agent), 1);
        assert!(recaps(&agent).is_empty());
        // Both requests count.
        assert_eq!(Session::read(&agent.session().path).unwrap().usages().len(), 2);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
