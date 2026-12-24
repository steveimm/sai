use std::error::Error;
use std::io;
use std::sync::LazyLock;
use std::time::Duration;

use futures_util::{Stream, StreamExt, stream};
use serde_json::Value;

use crate::text::clip;

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| builder().build().expect("the TLS backend is compiled in"));

/// What all clients have in common.
pub fn builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().user_agent(concat!("sai/", env!("CARGO_PKG_VERSION"))).connect_timeout(Duration::from_secs(10))
}

pub fn client() -> &'static reqwest::Client {
    &CLIENT
}

pub fn header<'a>(response: &'a reqwest::Response, name: &str) -> Option<&'a str> {
    // Some servers send addresses with letters beyond ASCII.
    std::str::from_utf8(response.headers().get(name)?.as_bytes()).ok()
}

/// Whether an address has the scheme of a web server. Without one, `localhost:8000` would be read as the scheme `localhost`.
pub fn has_scheme(address: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| address.starts_with(scheme))
}

/// The error with its causes, because reqwest's own text leaves out why a connection failed.
/// Names only the server, because the rest of an address can have a key.
pub fn describe(error: &reqwest::Error) -> String {
    let causes: Vec<&dyn Error> = std::iter::successors(error.source(), |&cause| cause.source()).collect();
    let server = error.url().map(|url| url.origin().ascii_serialization());
    if let Some(server) = server.as_ref().filter(|_| error.is_timeout()) {
        return format!("{server} did not answer in time.");
    }
    if let Some((server, cause)) = server.as_ref().zip(causes.last()).filter(|_| error.is_connect()) {
        let is_refused = cause.downcast_ref::<io::Error>().is_some_and(|error| error.kind() == io::ErrorKind::ConnectionRefused);
        let question = if is_refused { " Is the server running?" } else { "" };
        return format!("Cannot connect to {server}: {cause}.{question}");
    }

    let mut text = error.to_string();
    if let Some((url, server)) = error.url().zip(server) {
        text = text.replace(url.as_str(), &server);
    }
    for cause in causes.iter().map(|cause| cause.to_string()) {
        if !text.contains(&cause) {
            text = format!("{text}: {cause}");
        }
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
    let text = clip(inner.unwrap_or(body).trim(), limit);
    match status {
        Some(status) if text.is_empty() => format!("HTTP {status}"),
        Some(status) => format!("HTTP {status}: {text}"),
        None => text,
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
