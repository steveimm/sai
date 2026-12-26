use std::convert::Infallible;
use std::sync::Arc;

use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::web::project::Project;
use crate::web::projects::{self, Projects};
use crate::web::{branches, changes, files, hidden, names, search};

/// More than the text of any file that the page can edit.
const MAX_BODY: usize = 20 << 20;

pub type Reply = Response<UnsyncBoxBody<Bytes, Infallible>>;

/// Why a request has failed, as a sentence for the user.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Failure {
    #[serde(skip)]
    pub status: StatusCode,
    pub error: String,
}

impl Failure {
    pub fn new(status: StatusCode, error: impl Into<String>) -> Self {
        Self { status, error: error.into() }
    }

    pub fn reply(&self) -> Reply {
        json(self.status, self)
    }
}

/// The input of a request without any.
#[derive(Deserialize)]
pub struct Nothing {}

/// Answers a request that comes from the page. Each handler gets the project and its input, and may block.
/// The path is that behind the ID of the project.
pub async fn answer(project: Arc<Project>, path: &str, request: Request<Incoming>) -> Result<Reply, Failure> {
    match (request.method(), path) {
        (&Method::GET, "/api/project") => run(project, request, projects::again).await,
        (&Method::GET, "/api/changes") => run_git(project, request, changes::list).await,
        (&Method::GET, "/api/changes/file") => run_git(project, request, changes::file).await,
        (&Method::POST, "/api/changes/stage") => run_git(project, request, changes::stage).await,
        (&Method::POST, "/api/changes/unstage") => run_git(project, request, changes::unstage).await,
        (&Method::POST, "/api/changes/discard") => run_git(project, request, changes::discard).await,
        (&Method::POST, "/api/changes/commit") => run_git(project, request, changes::commit).await,
        (&Method::POST, "/api/changes/undo") => run_git(project, request, changes::undo).await,
        (&Method::POST, "/api/changes/push") => run_git(project, request, changes::push).await,
        (&Method::POST, "/api/changes/pull") => run_git(project, request, changes::pull).await,
        (&Method::POST, "/api/changes/accept") => run_git(project, request, hidden::accept).await,
        (&Method::POST, "/api/changes/init") => run_git(project, request, hidden::create_repository).await,
        (&Method::GET, "/api/branches") => run_git(project, request, branches::list).await,
        (&Method::POST, "/api/branches/switch") => run_git(project, request, branches::switch).await,
        (&Method::POST, "/api/branches/create") => run_git(project, request, branches::create).await,
        (&Method::POST, "/api/branches/fetch") => run_git(project, request, branches::fetch).await,
        (&Method::GET, "/api/files") => run(project, request, files::list).await,
        (&Method::POST, "/api/files/create") => run(project, request, files::create).await,
        (&Method::POST, "/api/files/rename") => run(project, request, files::rename).await,
        (&Method::POST, "/api/files/delete") => run(project, request, files::delete).await,
        (&Method::GET, "/api/file") => run(project, request, files::open).await,
        (&Method::PUT, "/api/file") => run(project, request, files::save).await,
        (&Method::POST, "/api/lines") => run(project, request, files::lines).await,
        (&Method::GET, "/api/names") => run(project, request, names::list).await,
        (&Method::POST, "/api/links") => run(project, request, names::follow).await,
        (&Method::POST, "/api/search") => search::search(project, &read(request).await?),
        (&Method::POST, "/api/replace") => run(project, request, search::replace).await,
        _ => Err(Failure::new(StatusCode::NOT_FOUND, "There is nothing at this address.")),
    }
}

/// Answers a request that is about no single project.
pub async fn answer_all(projects: Arc<Projects>, request: Request<Incoming>) -> Result<Reply, Failure> {
    match (request.method(), request.uri().path()) {
        (&Method::GET, "/api/projects") => run(projects, request, projects::list).await,
        (&Method::POST, "/api/projects/open") => run(projects, request, projects::open).await,
        (&Method::POST, "/api/projects/close") => run(projects, request, projects::close).await,
        _ => Err(Failure::new(StatusCode::NOT_FOUND, "There is nothing at this address.")),
    }
}

/// `place` is a project, or all of them.
async fn run<Place, Input, Output>(
    place: Arc<Place>,
    request: Request<Incoming>,
    handler: impl FnOnce(&Place, Input) -> Result<Output, Failure> + Send + 'static,
) -> Result<Reply, Failure>
where
    Place: Send + Sync + 'static,
    Input: DeserializeOwned + Send + 'static,
    Output: Serialize + Send + 'static,
{
    let input = read(request).await?;
    let output = tokio::task::spawn_blocking(move || handler(&place, input)).await.expect("a panic ends sai")?;
    Ok(json(StatusCode::OK, &output))
}

/// For a handler that waits for git. It goes on when the tab is gone, and ends with the server.
async fn run_git<Input, Output, Answer>(
    project: Arc<Project>,
    request: Request<Incoming>,
    handler: impl FnOnce(Arc<Project>, Input) -> Answer,
) -> Result<Reply, Failure>
where
    Input: DeserializeOwned,
    Output: Serialize + Send + 'static,
    Answer: Future<Output = Result<Output, Failure>> + Send + 'static,
{
    let input = read(request).await?;
    let output = tokio::spawn(handler(project, input)).await.expect("a panic ends sai")?;
    Ok(json(StatusCode::OK, &output))
}

/// The input of a GET request is in its address, and that of all others is JSON.
async fn read<Input: DeserializeOwned>(request: Request<Incoming>) -> Result<Input, Failure> {
    let invalid = |error: String| Failure::new(StatusCode::BAD_REQUEST, format!("Cannot read the request: {error}"));
    if request.method() == Method::GET {
        return serde_urlencoded::from_str(request.uri().query().unwrap_or_default()).map_err(|error| invalid(error.to_string()));
    }
    let body = Limited::new(request.into_body(), MAX_BODY).collect().await.map_err(|error| invalid(error.to_string()))?;
    serde_json::from_slice(&body.to_bytes()).map_err(|error| invalid(error.to_string()))
}

fn json(status: StatusCode, value: &impl Serialize) -> Reply {
    let text = serde_json::to_vec(value).expect("these types have only text as keys");
    let mut reply = Response::new(Full::from(text).boxed_unsync());
    *reply.status_mut() = status;
    reply.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    reply.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    reply
}
