use std::convert::Infallible;
use std::fmt::Display;
use std::sync::Arc;

use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::web::language::{environment, programs};
use crate::web::project::Project;
use crate::web::projects::{self, Projects};
use crate::web::work;
use crate::web::{branches, changes, commits, files, hidden, language, names, remote, search, terminals};

/// More than the text of any file that the page can edit. Several files that are saved together, as after a rename, share it.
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
        (&Method::GET, "/api/changes") => run_async(project, request, changes::list).await,
        (&Method::GET, "/api/changes/file") => run_async(project, request, changes::file).await,
        (&Method::POST, "/api/changes/stage") => run_async(project, request, changes::stage).await,
        (&Method::POST, "/api/changes/unstage") => run_async(project, request, changes::unstage).await,
        (&Method::POST, "/api/changes/discard") => run_async(project, request, changes::discard).await,
        (&Method::POST, "/api/changes/commit") => run_async(project, request, commits::commit).await,
        (&Method::POST, "/api/changes/undo") => run_async(project, request, commits::undo).await,
        (&Method::POST, "/api/changes/push") => run_async(project, request, remote::push).await,
        (&Method::POST, "/api/changes/sync") => run_async(project, request, remote::sync).await,
        (&Method::GET, "/api/commits") => run_async(project, request, commits::more).await,
        (&Method::GET, "/api/commits/files") => run_async(project, request, commits::files).await,
        (&Method::GET, "/api/commits/file") => run_async(project, request, commits::file).await,
        (&Method::POST, "/api/changes/pull") => run_async(project, request, remote::pull).await,
        (&Method::POST, "/api/changes/accept") => run_async(project, request, hidden::accept).await,
        (&Method::POST, "/api/changes/init") => run_async(project, request, hidden::create_repository).await,
        (&Method::GET, "/api/branches") => run_async(project, request, branches::list).await,
        (&Method::POST, "/api/branches/switch") => run_async(project, request, branches::switch).await,
        (&Method::POST, "/api/branches/create") => run_async(project, request, branches::create).await,
        (&Method::POST, "/api/branches/fetch") => run_async(project, request, branches::fetch).await,
        (&Method::GET, "/api/files") => run(project, request, files::list).await,
        (&Method::POST, "/api/files/create") => run(project, request, files::create).await,
        (&Method::POST, "/api/files/rename") => run(project, request, files::rename).await,
        (&Method::POST, "/api/files/delete") => run(project, request, files::delete).await,
        (&Method::GET, "/api/file") => run(project, request, files::open).await,
        (&Method::PUT, "/api/file") => run(project, request, files::save).await,
        (&Method::POST, "/api/lines") => run(project, request, files::lines).await,
        (&Method::GET, "/api/languages/part") => run(project, request, environment::part).await,
        (&Method::GET, "/api/languages/environments") => run(project, request, environment::list).await,
        (&Method::POST, "/api/languages/environment") => run_async(project, request, environment::choose).await,
        (&Method::GET, "/api/languages") => run_async(project, request, programs::list).await,
        (&Method::POST, "/api/languages/start") => run_async(project, request, language::start).await,
        (&Method::POST, "/api/languages/stop") => run_async(project, request, language::stop).await,
        (&Method::POST, "/api/files/save") => run(project, request, files::save_all).await,
        (&Method::POST, "/api/terminals/start") => run_async(project, request, terminals::start).await,
        (&Method::POST, "/api/terminals/close") => run_async(project, request, terminals::close).await,
        (&Method::GET, "/api/names") => run(project, request, names::list).await,
        (&Method::POST, "/api/links") => run(project, request, names::follow).await,
        (&Method::POST, "/api/search") => search::search(project, read(request).await?),
        (&Method::POST, "/api/replace") => run(project, request, search::replace).await,
        _ => Err(Failure::new(StatusCode::NOT_FOUND, "There is nothing at this address.")),
    }
}

/// Answers a request that is about no single project.
pub async fn answer_all(projects: Arc<Projects>, request: Request<Incoming>) -> Result<Reply, Failure> {
    match (request.method(), request.uri().path()) {
        (&Method::GET, "/api/projects") => run(projects, request, projects::list).await,
        (&Method::POST, "/api/projects/open") => run(projects, request, projects::open).await,
        (&Method::POST, "/api/projects/close") => run_async(projects, request, projects::close).await,
        (&Method::POST, "/api/programs/install") => run_async(projects, request, programs::install).await,
        (&Method::POST, "/api/programs/remove") => run_async(projects, request, programs::remove).await,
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
    let output = work::on_disk(move || handler(&place, input)).await?;
    Ok(json(StatusCode::OK, &output))
}

/// For an async handler, such as one that waits for git. It goes on when the tab is gone, and ends with the server.
async fn run_async<Place, Input, Output, Answer>(
    place: Arc<Place>,
    request: Request<Incoming>,
    handler: impl FnOnce(Arc<Place>, Input) -> Answer,
) -> Result<Reply, Failure>
where
    Input: DeserializeOwned,
    Output: Serialize + Send + 'static,
    Answer: Future<Output = Result<Output, Failure>> + Send + 'static,
{
    let input = read(request).await?;
    let output = work::result_of(tokio::spawn(handler(place, input))).await?;
    Ok(json(StatusCode::OK, &output))
}

fn invalid(error: impl Display) -> Failure {
    Failure::new(StatusCode::BAD_REQUEST, format!("Cannot read the request: {error}"))
}

pub fn query<Input: DeserializeOwned>(request: &Request<Incoming>) -> Result<Input, Failure> {
    serde_urlencoded::from_str(request.uri().query().unwrap_or_default()).map_err(invalid)
}

/// The input of a GET request is in its address, and that of all others is JSON.
async fn read<Input: DeserializeOwned>(request: Request<Incoming>) -> Result<Input, Failure> {
    if request.method() == Method::GET {
        return query(&request);
    }
    let mut body = request.into_body();
    match Limited::new(&mut body, MAX_BODY).collect().await {
        Ok(input) => serde_json::from_slice(&input.to_bytes()).map_err(invalid),
        Err(error) if error.is::<LengthLimitError>() => {
            // With a part of it unread, the connection would end before the page has the answer.
            while let Some(Ok(_)) = body.frame().await {}
            Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE, "This is more than 20 MB at once."))
        }
        Err(error) => Err(invalid(error)),
    }
}

fn json(status: StatusCode, value: &impl Serialize) -> Reply {
    let text = serde_json::to_vec(value).expect("these types have only text as keys");
    let mut reply = Response::new(Full::from(text).boxed_unsync());
    *reply.status_mut() = status;
    reply.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    reply.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    reply
}
