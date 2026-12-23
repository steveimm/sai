use std::sync::LazyLock;
use std::time::Duration;

use futures_util::{Stream, StreamExt, stream};
use serde_json::Value;

use crate::text::head_str;

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent(concat!("sai/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .expect("the TLS backend is compiled in")
});

pub fn client() -> &'static reqwest::Client {
    &CLIENT
}

/// The error with its causes, because reqwest's own text leaves out why a connection failed.
pub fn describe(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text = format!("{text}: {cause_text}");
        }
        source = cause.source();
    }
    text
}

/// What an error response says, with its status. Most servers put the message into a JSON body.
pub fn error_text(status: Option<u16>, body: &str, limit: usize) -> String {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let inner = parsed.as_ref().and_then(|value| {
        value["error"]["message"]
            .as_str()
            .or_else(|| value["message"].as_str())
            .or_else(|| value["error"].as_str())
            .or_else(|| value["detail"].as_str())
    });
    let text = head_str(inner.unwrap_or(body).trim(), limit);
    match status {
        Some(status) if text.is_empty() => format!("HTTP {status}"),
        Some(status) => format!("HTTP {status}: {text}"),
        None => text.to_string(),
    }
}

/// Splits a stream of server-sent events into the content of their data lines.
#[derive(Default)]
pub struct EventLines(Vec<u8>);

impl EventLines {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        let start = self.0.len();
        self.0.extend_from_slice(bytes);
        // A line can end with LF, CRLF or CR. The empty lines that CRLF leaves are skipped.
        let Some(end) = bytes.iter().rposition(|byte| b"\n\r".contains(byte)) else { return Vec::new() };
        let complete: Vec<u8> = self.0.drain(..=start + end).collect();
        let text = String::from_utf8_lossy(&complete);
        text.split(['\n', '\r']).filter_map(|line| line.strip_prefix("data:")).map(|data| data.trim().to_string()).collect()
    }
}

/// The body of a response, followed by a line end, because the last line may come without one.
pub fn event_bytes(response: reqwest::Response) -> impl Stream<Item = reqwest::Result<impl AsRef<[u8]>>> + Unpin {
    response.bytes_stream().chain(stream::iter([Ok("\n".into())]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_of_an_error_is_taken_out_of_its_body() {
        for body in [r#"{"error":{"message":"No key"}}"#, r#"{"error":"No key"}"#, r#"{"detail":"No key"}"#, " No key\n"] {
            assert_eq!(error_text(Some(401), body, 300), "HTTP 401: No key");
        }
        assert_eq!(error_text(Some(502), "", 300), "HTTP 502");
    }
}
