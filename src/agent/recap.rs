use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::agent::{Agent, Event};
use crate::llm::message::push_user;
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
        let Some(choice) = self.choice() else { return Err("Choose a model first.".into()) };

        self.emit(Event::Activity(Some("Summarizing")));
        self.shared.mcp.ready(cancel).await;
        // The request repeats the last one, so the server can reuse its prompt cache.
        let mut messages = self.conversation(&choice.model);
        push_user(&mut messages, json!(PROMPT));
        let (used, window) = self.context();
        let request = Request {
            model: &choice.model,
            level: &choice.level,
            messages,
            tools: &tools::definitions(self),
            response_format: None,
            allow_tools: false,
            prompt_tokens: used + tokens(PROMPT.len()),
            window,
        };
        let text = self.summarize(request, cancel).await.map_err(|failure| match failure {
            Failure::Overflow { message, .. } => format!("The conversation is too long for a recap. Use /compact first.\n{message}"),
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
    use std::sync::{Arc, Mutex};

    use serde_json::Value;

    use super::*;
    use crate::agent::{Choice, Role, Shared, Summary};
    use crate::config::{Model, ModelConfig, Provider};
    use crate::llm::message::Part;
    use crate::session::Session;

    /// A server that gives these answers with their finish reasons, one for each request, and keeps the requests.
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

                let chunk = json!({ "choices": [{ "delta": { "content": text }, "finish_reason": finish }] });
                let reply = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
                write!(reader.get_mut(), "{reply}data: {chunk}\n\ndata: [DONE]\n\n").unwrap();
            }
        });
        (url, requests)
    }

    #[tokio::test]
    async fn a_recap_repeats_the_conversation_and_never_becomes_part_of_it() {
        let (base_url, requests) =
            serve(&[("Built.", "stop"), ("You wanted a build.\n", "stop"), ("You wan", "length"), ("Tested.", "stop")]);
        let provider = Provider { base_url, api_key: None, api_key_env: None, headers: Default::default(), models: Vec::new() };
        let choice = Choice { model: Arc::new(Model::new("p", &provider, ModelConfig::named("m"))), level: String::new() };
        let shared = Shared::in_memory();
        let events = shared.events.clone();
        let folder = std::env::temp_dir().join(format!("sai-test-{}-recap", std::process::id()));
        // The session of a subagent, because it can be in any folder.
        let session = Session::child(&std::env::temp_dir(), &folder, "Test");
        let agent = Agent::new(shared, session, "Be brief.".into(), Some(choice), Role::Main);
        let driver = tokio::spawn(agent.clone().drive());

        let ended = async || while !matches!(events.recv().await, (_, Event::RunEnded { .. })) {};
        agent.submit(vec![Part::text("Build it.")]);
        ended().await;
        for _ in 0..2 {
            agent.request_summary(Summary::Recap);
            ended().await;
        }
        agent.submit(vec![Part::text("Test it.")]);
        ended().await;
        agent.close();
        driver.await.unwrap();

        let requests = requests.lock().unwrap();
        let messages = |index: usize| requests[index]["messages"].as_array().unwrap().as_slice();
        let answered = [messages(0), &[json!({ "role": "assistant", "content": "Built." })]].concat();
        assert_eq!(messages(1), [answered.as_slice(), &[json!({ "role": "user", "content": PROMPT })]].concat());
        assert_eq!(messages(3), [answered.as_slice(), &[json!({ "role": "user", "content": "Test it." })]].concat());
        assert_eq!((&requests[1]["tools"], &requests[1]["tool_choice"]), (&requests[0]["tools"], &json!("none")));

        // The one that was cut is not kept.
        let session = Session::read(&agent.session().path).unwrap();
        let recaps = session.entries().iter().filter_map(|entry| match entry {
            Entry::Recap { text } => Some(text.as_str()),
            _ => None,
        });
        assert_eq!(recaps.collect::<Vec<_>>(), ["You wanted a build."]);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
