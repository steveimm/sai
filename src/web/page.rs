use http_body_util::Full;
use hyper::Response;
use hyper::body::Bytes;
use hyper::header::{self, HeaderValue};

/// A file of the page, compressed with gzip.
struct File {
    path: &'static str,
    kind: &'static str,
    content: &'static [u8],
}

// build.rs writes `FILES` with what is in web/dist.
include!(concat!(env!("OUT_DIR"), "/page.rs"));

/// The file at a path of the address, without a login. Nothing in it is secret.
pub fn find(path: &str) -> Option<Response<Full<Bytes>>> {
    let file = FILES.iter().find(|file| file.path == path)?;
    let mut reply = Response::new(Full::from(file.content));
    let headers = reply.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(file.kind));
    headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    // These have a hash in their name.
    let keep = if path.starts_with("/assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(keep));
    Some(reply)
}
