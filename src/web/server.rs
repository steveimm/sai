use std::convert::Infallible;
use std::path::Path;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::service::service_fn;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::handshake::server::create_response_with_body;

use crate::text::secret;
use crate::web::agents::Agents;
use crate::web::api::{self, Failure, Reply};
use crate::web::files::download;
use crate::web::journal;
use crate::web::language::{self, Joining, kind_of};
use crate::web::page;
use crate::web::projects::Projects;
use crate::web::tab::{self, Stream};
use crate::web::terminal::{self, Named};

/// How long a connection may take to say what it wants.
const REQUEST_TIME: Duration = Duration::from_secs(10);
/// How long a connection without a login may stay, also when it reads nothing.
const VISIT_TIME: Duration = Duration::from_secs(30);
/// xterm.js adds its styles to the page and has no way to give them a nonce.
const CONTENT_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; \
                              media-src blob:; frame-src blob:; connect-src 'self'; frame-ancestors 'none'; \
                              base-uri 'none'; form-action 'none'";

/// Everything that lives as long as `sai serve`.
pub struct Server {
    token: String,
    pub projects: Arc<Projects>,
    pub agents: Arc<Agents>,
}

impl Server {
    /// Opens the first folder.
    pub fn new(folder: &Path) -> Result<Self> {
        let token = secret().context("Cannot make a token")?;
        Ok(Self { token, projects: Arc::new(Projects::new(folder)?), agents: Arc::new(Agents::new()?) })
    }

    /// Ends sai and all that runs in the terminals.
    pub async fn end(&self) {
        tokio::join!(self.projects.end(), self.agents.end());
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// Takes the same time for every wrong token of the same length.
    pub fn is_token(&self, given: &str) -> bool {
        given.len() == self.token.len() && given.bytes().zip(self.token.bytes()).fold(0, |all, (a, b)| all | (a ^ b)) == 0
    }

    pub async fn connect(self: Arc<Self>, stream: TcpStream) {
        // Keys and their echo are small and must not wait for more.
        let _ = stream.set_nodelay(true);
        let has_login = AtomicBool::new(false);
        let address = stream.peer_addr().map(|address| address.ip().to_string()).unwrap_or_default();
        let service = service_fn(|request| {
            let is_right = self.has_token(&request);
            has_login.fetch_or(is_right, Ordering::Relaxed);
            if !is_right && token_of(&request).is_some_and(|token| !token.is_empty()) {
                journal::warn(None, format!("login with a wrong token from {address}"));
            }
            let (server, has_login) = (self.clone(), &has_login);
            async move {
                let is_download = download_in(request.uri().path()).is_some();
                let reply = server.answer(request).await;
                has_login.fetch_or(is_download && reply.status().is_success(), Ordering::Relaxed);
                Ok::<_, Infallible>(reply)
            }
        });
        let mut connection = hyper::server::conn::http1::Builder::new();
        connection.timer(TokioTimer::new()).header_read_timeout(REQUEST_TIME);
        let mut visit = pin!(connection.serve_connection(TokioIo::new(stream), service).with_upgrades());
        // A WebSocket is no longer a part of this and has a time limit of its own.
        if tokio::time::timeout(VISIT_TIME, &mut visit).await.is_err() && has_login.load(Ordering::Relaxed) {
            let _ = visit.await;
        }
    }

    fn has_token(&self, request: &Request<Incoming>) -> bool {
        token_of(request).is_some_and(|token| self.is_token(token))
    }

    async fn answer(self: Arc<Self>, request: Request<Incoming>) -> Reply {
        let mut reply = self.route(request).await.unwrap_or_else(|failure| failure.reply());
        let headers = reply.headers_mut();
        headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CONTENT_POLICY));
        headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
        reply
    }

    /// Only the files of the page are for everyone, and a download for whoever has its address.
    async fn route(self: Arc<Self>, request: Request<Incoming>) -> Result<Reply, Failure> {
        let headers = request.headers();
        if request.method() == Method::GET
            && let Some(file) = page::find(request.uri().path())
        {
            return Ok(file.map(api::whole));
        }
        // A request about a project has its ID in front. There is no other way to one, and no default.
        let path = request.uri().path().to_string();
        let own = own_path(&path);
        if let Some((id, path @ ("/socket" | "/language" | "/terminal"))) = own {
            check_origin(headers)?;
            let project = self.projects.find(id)?;
            return match path {
                "/socket" => {
                    let kept = api::query(&request)?;
                    open_socket(request, |stream| tab::talk(self, project, kept, stream))
                }
                "/terminal" => {
                    let Named { id } = api::query(&request)?;
                    open_socket(request, |stream| terminal::talk(self, project, id, stream))
                }
                _ => {
                    let joining: Joining = api::query(&request)?;
                    let kind = kind_of(&joining.server)?;
                    open_socket(request, |stream| language::talk(self, project, kind, joining, stream))
                }
            };
        }

        // A link cannot send the token, so its address has a ticket for one download.
        if request.method() == Method::GET
            && let Some((id, ticket)) = download_in(&path)
        {
            return download::send(self.projects.find(id)?, ticket).await;
        }
        if !self.has_token(&request) {
            return Err(Failure::new(StatusCode::UNAUTHORIZED, "The token is missing or wrong."));
        }
        if request.method() != Method::GET {
            check_origin(headers)?;
            let is_upload = own.is_some_and(|(_, path)| path == api::UPLOAD);
            // A page elsewhere can send neither of them without a question to this server.
            let wanted = if is_upload { "application/octet-stream" } else { "application/json" };
            if text(headers, header::CONTENT_TYPE) != Some(wanted) {
                return Err(Failure::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, format!("The request is not {wanted}.")));
            }
        }
        match own {
            Some((id, path)) => {
                let (project, method) = (self.projects.find(id)?, request.method().clone());
                let result = api::answer(project.clone(), path, request).await;
                journal::answered(project.folder(), &method, path, &result);
                result
            }
            None => api::answer_all(self.projects.clone(), self.agents.clone(), request).await,
        }
    }
}

/// The ID of a project in an address, and the path behind it.
fn own_path(path: &str) -> Option<(&str, &str)> {
    let path = path.strip_prefix("/project/")?;
    Some(path.split_at(path.find('/')?))
}

/// The ID of a project and the ticket for one of its downloads.
fn download_in(path: &str) -> Option<(&str, &str)> {
    let (id, path) = own_path(path)?;
    Some((id, path.strip_prefix("/download/")?))
}

/// The token comes as the first message, because a page cannot add a header here.
fn open_socket<Talk>(mut request: Request<Incoming>, talk: impl FnOnce(Stream) -> Talk + Send + 'static) -> Result<Reply, Failure>
where
    Talk: Future<Output = Result<()>> + Send,
{
    let reply = create_response_with_body(&request, || api::whole(Full::default()));
    let reply = reply.map_err(|error| Failure::new(StatusCode::BAD_REQUEST, format!("This is not a WebSocket: {error}")))?;
    tokio::spawn(async move {
        if let Ok(stream) = hyper::upgrade::on(&mut request).await {
            // It ends with an error when the tab is gone, which nobody has to know.
            let _ = talk(TokioIo::new(stream)).await;
        }
    });
    Ok(reply)
}

/// Refuses other pages. A tunnel can change the port and a proxy the scheme, so both only have to agree with the address in the browser.
fn check_origin(headers: &HeaderMap) -> Result<(), Failure> {
    let origin = text(headers, header::ORIGIN).and_then(|origin| Some(origin.split_once("://")?.1));
    if origin.is_some() && origin == text(headers, header::HOST) {
        return Ok(());
    }
    Err(Failure::new(StatusCode::FORBIDDEN, "Another page may not do this."))
}

fn token_of(request: &Request<Incoming>) -> Option<&str> {
    text(request.headers(), header::AUTHORIZATION)?.strip_prefix("Bearer ")
}

fn text(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    headers.get(name)?.to_str().ok()
}
