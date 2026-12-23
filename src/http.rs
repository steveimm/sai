use std::sync::LazyLock;
use std::time::Duration;

use futures_util::{Stream, StreamExt, stream};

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
