use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::agent::{Agent, Event};
use crate::llm::message::{from_sai, push_user};
use crate::llm::{Failure, Request};
use crate::session::Entry;
use crate::text::tokens;
use crate::tools;

const PROMPT: &str = include_str!("prompts/recap.md");

impl Agent {
    /// Shows a short summary of the conversation to the user. The conversation itself stays as it is.
    pub async fn recap(&self, cancel: &CancellationToken) -> Result<(), String> {
        if self.session().context().is_empty() {
            return Err("There is nothing to summarize yet.".into());
        }
        let choice = self.find_choice(cancel).await?;

        self.emit(Event::Activity(Some("Summarizing")));
        tools::ready(self, cancel).await;
        // The request repeats the last one, so the server can reuse its prompt cache.
        let mut messages = self.conversation(&choice.model);
        let instruction = from_sai(PROMPT.trim_end());
        push_user(&mut messages, json!(instruction));
        let (used, window) = self.context();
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
        };
        let text = self.summarize(request, cancel).await.map_err(|failure| match failure {
            Failure::Overflow { message, .. } => {
                self.remember_refusal();
                format!("The conversation is too long for a recap. Use /compact first.\n{message}")
            }
            failure => format!("The recap failed. {}", failure.message()),
        })?;
        self.push(Entry::Recap { text });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use serde_json::Value;

    use super::*;
    use crate::agent::prompt::System;
    use crate::agent::{Delivery, Summary};
    use crate::config::{Model, ModelConfig, Provider};
    use crate::llm::message::{Message, Part};
    use crate::session::Session;

    /// A server that gives these answers with their finish reasons, one for each request, and keeps the requests.
    /// With the reason "error", the text says why the request was refused.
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
                    _ => json!({ "choices": [{ "delta": { "content": text }, "finish_reason": finish }] }),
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
        let text = |entry: &Entry| if let Entry::Recap { text } = entry { Some(text.clone()) } else { None };
        session.entries().iter().filter_map(text).collect()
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
            assert_eq!(agent.compact(None, false, &cancel).await, Ok(compacted));
            assert_eq!(agent.session().context().len(), messages);
        }
        std::fs::remove_dir_all(folder).unwrap();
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
    async fn a_recap_repeats_the_conversation_and_never_becomes_part_of_it() {
        let (base_url, requests) =
            serve(&[("Built.", "stop"), ("You wanted a build.\n", "stop"), ("You wan", "length"), ("Tested.", "stop")]);
        let (agent, folder) = agent("recap", base_url);
        let events = agent.shared.events.clone();
        let ended = async || while !matches!(events.recv().await, (_, Event::RunEnded { .. })) {};

        // The message goes first, although the recap was asked for before it.
        agent.request_summary(Summary::Recap);
        agent.submit(vec![Part::text("Build it.")], Delivery::Steer);
        agent.force_send();
        let driver = tokio::spawn(agent.clone().drive());
        ended().await;
        ended().await;
        agent.request_summary(Summary::Recap);
        ended().await;
        agent.submit(vec![Part::text("Test it.")], Delivery::Steer);
        ended().await;
        agent.close();
        driver.await.unwrap();

        let requests = requests.lock().unwrap();
        let messages = |index: usize| requests[index]["messages"].as_array().unwrap().as_slice();
        let answered = [messages(0), &[json!({ "role": "assistant", "content": "Built." })]].concat();
        assert_eq!(messages(1), [answered.as_slice(), &[json!({ "role": "user", "content": from_sai(PROMPT.trim_end()) })]].concat());
        assert_eq!(messages(3), [answered.as_slice(), &[json!({ "role": "user", "content": "Test it." })]].concat());
        assert_eq!((&requests[1]["tools"], &requests[1]["tool_choice"]), (&requests[0]["tools"], &json!("none")));

        // The one that was cut is not kept.
        assert_eq!(recaps(&agent), ["You wanted a build."]);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
