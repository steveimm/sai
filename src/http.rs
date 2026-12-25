use std::error::Error;
use std::io;
use std::net::IpAddr;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::{Stream, StreamExt, stream};
use reqwest::redirect::Policy;
use reqwest::{Client, ClientBuilder, Method, Response, Url};
use serde_json::Value;

use crate::text::clip;

/// Whether the system has no CA certificates, so that no https server can be trusted.
static NO_CERTIFICATES: AtomicBool = AtomicBool::new(false);

/// Builds a client with what all of them have in common, and with what `add` adds.
pub fn build(add: impl Fn(ClientBuilder) -> ClientBuilder) -> Client {
    let agent = concat!("sai/", env!("CARGO_PKG_VERSION"));
    // An address can have a key, so a redirect does not tell the new server the old one.
    let builder = || add(Client::builder().user_agent(agent).connect_timeout(Duration::from_secs(10)).referer(false));
    builder().build().unwrap_or_else(|_| {
        // This fails without CA certificates, which http servers do not need.
        NO_CERTIFICATES.store(true, Ordering::Relaxed);
        builder().tls_certs_only([]).build().expect("the TLS backend is compiled in")
    })
}

/// The client for a request. A server on this computer is asked without the proxy, which could not reach it.
pub fn client(method: &Method, url: &str) -> &'static Client {
    static READING: [LazyLock<Client>; 2] =
        [LazyLock::new(|| build(|builder| builder)), LazyLock::new(|| build(|builder| builder.no_proxy()))];
    static SENDING: [LazyLock<Client>; 2] = [
        LazyLock::new(|| build(|builder| builder.redirect(keep_body()))),
        LazyLock::new(|| build(|builder| builder.redirect(keep_body()).no_proxy())),
    ];
    let clients = if *method == Method::GET { &READING } else { &SENDING };
    &clients[Url::parse(url).is_ok_and(|url| is_here(&url)) as usize]
}

/// Stops at a redirect that turns a POST into a GET, because that loses the body.
fn keep_body() -> Policy {
    Policy::custom(|attempt| match attempt.status().as_u16() {
        301..=303 => attempt.stop(),
        _ => Policy::default().redirect(attempt),
    })
}

/// The new address of a server, when a redirect to it has lost the body or the key of the request.
pub fn moved(asked: &str, response: &Response) -> Option<Url> {
    match response.status().as_u16() {
        301..=303 => response.url().join(header(response, "location")?).ok(),
        401 | 403 if Url::parse(asked).ok()?.origin() != response.url().origin() => Some(response.url().clone()),
        _ => None,
    }
}

/// The host of an address when it is an IP address.
pub fn host_ip(url: &Url) -> Option<IpAddr> {
    url.host_str()?.trim_matches(['[', ']']).parse().ok()
}

/// Whether the server runs on this computer.
fn is_here(url: &Url) -> bool {
    let is_name = url.host_str().is_some_and(|host| host == "localhost" || host.ends_with(".localhost"));
    is_name || host_ip(url).is_some_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

/// The environment variable with the proxy for an address. `no_proxy` can still exclude it.
fn proxy_variable(url: &Url) -> Option<&'static str> {
    let own = if url.scheme() == "https" { ["HTTPS_PROXY", "https_proxy"] } else { ["HTTP_PROXY", "http_proxy"] };
    let is_set = |name: &&str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    own.into_iter().chain(["ALL_PROXY", "all_proxy"]).find(is_set).filter(|_| !is_here(url))
}

pub fn header<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
    // Some servers send addresses with letters beyond ASCII.
    std::str::from_utf8(response.headers().get(name)?.as_bytes()).ok()
}

/// Whether an address has the scheme of a web server. Without one, `localhost:8000` would be read as the scheme `localhost`.
pub fn has_scheme(address: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| address.starts_with(scheme))
}

/// The error of a request that `client` has sent.
pub fn describe(error: &reqwest::Error) -> String {
    let text = describe_direct(error);
    match error.url().and_then(proxy_variable).filter(|_| error.is_connect()) {
        Some(name) => format!("{text} The proxy in {name} can be the cause too, unless no_proxy names this server."),
        None => text,
    }
}

/// The error with its causes, because reqwest's own text leaves out why a connection failed.
/// Names only the server, because the rest of an address can have a key.
pub fn describe_direct(error: &reqwest::Error) -> String {
    let causes: Vec<&dyn Error> = std::iter::successors(error.source(), |&cause| cause.source()).collect();
    let server = error.url().map(|url| url.origin().ascii_serialization());
    if let Some(server) = server.as_ref().filter(|_| error.is_timeout()) {
        return format!("{server} did not answer in time.");
    }
    if let Some((server, cause)) = server.as_ref().zip(causes.last()).filter(|_| error.is_connect()) {
        let is_refused = cause.downcast_ref::<io::Error>().is_some_and(|error| error.kind() == io::ErrorKind::ConnectionRefused);
        let is_untrusted = NO_CERTIFICATES.load(Ordering::Relaxed) && cause.to_string().contains("certificate");
        let hint = match () {
            _ if is_refused => " Is the server running?",
            _ if is_untrusted => " This system has no CA certificates.",
            _ => "",
        };
        return format!("Cannot connect to {server}: {cause}.{hint}");
    }
    if let Some((server, cause)) = server.as_ref().zip(causes.last()).filter(|_| error.is_request()) {
        return format!("The connection broke: {cause} ({server}).");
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

/// The server wants no more requests for this long, which is zero when it does not say.
#[derive(Debug)]
pub struct TooManyRequests(pub Duration);

impl std::fmt::Display for TooManyRequests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The server takes no more requests for now")
    }
}

impl std::error::Error for TooManyRequests {}

/// How long the server asks to wait before the next request.
pub fn retry_after(response: &Response) -> Option<Duration> {
    if let Some(millis) = header(response, "retry-after-ms").and_then(|value| value.trim().parse().ok()) {
        return Some(Duration::from_millis(millis));
    }
    let value = header(response, "retry-after")?;
    let seconds = match value.trim().parse::<f64>() {
        Ok(seconds) => seconds,
        Err(_) => (chrono::DateTime::parse_from_rfc2822(value).ok()?.timestamp() - chrono::Utc::now().timestamp()) as f64,
    };
    Duration::try_from_secs_f64(seconds.max(0.0)).ok()
}

/// What an error response says, with its status. Most servers put the message into a JSON body.
pub fn error_text(status: Option<u16>, body: &str, limit: usize) -> String {
    let parsed: Value = serde_json::from_str(body).unwrap_or_default();
    // Gemini puts the error into a list.
    let value = parsed.get(0).unwrap_or(&parsed);
    let inner = value["error"]["message"]
        .as_str()
        .or_else(|| value["message"].as_str())
        .or_else(|| value["error"].as_str())
        .or_else(|| value["detail"].as_str());
    let mut text = inner.unwrap_or(body).trim().to_string();
    // OpenRouter adds what the provider behind it has said, which is often JSON too.
    if let Some(raw) = value["error"]["metadata"]["raw"].as_str().filter(|raw| inner.is_some() && !raw.trim().is_empty()) {
        text = format!("{text}: {}", error_text(None, raw, limit));
    }
    let text = clip(&text, limit);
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
pub fn event_bytes(response: Response) -> impl Stream<Item = reqwest::Result<impl AsRef<[u8]>>> + Unpin {
    response.bytes_stream().chain(stream::iter([Ok("\n".into())]))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn a_connection_that_breaks_is_described_without_the_path_of_the_address() {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", server.local_addr().unwrap());
        tokio::spawn(async move { while server.accept().await.is_ok() {} });
        let url = format!("{address}/secret?key=secret");
        let error = client(&Method::POST, &url).post(&url).send().await.unwrap_err();
        let text = describe(&error);
        assert!(text.starts_with("The connection broke: ") && text.ends_with(&format!(" ({address}).")), "{text}");
    }

    #[test]
    fn the_message_of_an_error_is_taken_out_of_its_body() {
        for body in [r#"{"error":{"message":"No key"}}"#, r#"{"error":"No key"}"#, r#"{"detail":"No key"}"#, " No key\n"] {
            assert_eq!(error_text(Some(401), body, 300), "HTTP 401: No key");
        }
        assert_eq!(error_text(Some(502), "", 300), "HTTP 502");

        assert_eq!(error_text(Some(400), r#"[{"error":{"code":400,"message":"No key"}}]"#, 300), "HTTP 400: No key");
        for raw in [json!("No key"), json!(r#"{"error":{"message":"No key"}}"#)] {
            let body = json!({ "error": { "message": "Provider returned error", "metadata": { "raw": raw } } });
            assert_eq!(error_text(Some(400), &body.to_string(), 300), "HTTP 400: Provider returned error: No key");
        }
    }
}
