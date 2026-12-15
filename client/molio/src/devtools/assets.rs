//! The pinned frontend is a sequence of gzip members. Every request is a
//! slice of the executable except the desktop entry document.
use std::{collections::HashMap, io::Read, sync::LazyLock};

use axum::{
    extract::Path,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use flate2::read::GzDecoder;

static FILES: LazyLock<HashMap<&str, &[u8]>> = LazyLock::new(|| {
    let mut blob = include_bytes!("../../vendor/devtools/resources.gz").as_slice();
    let files = include_str!("../../vendor/devtools/resources.txt")
        .lines()
        .map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let name = fields.next().expect("resource path");
            let size = fields
                .next()
                .expect("gzip length")
                .parse()
                .expect("integer");
            let (file, rest) = blob.split_at(size);
            blob = rest;
            (name, file)
        })
        .collect();
    assert!(blob.is_empty());
    files
});

// Use the pinned document verbatim apart from bootstrapping the host before
// the application. This also keeps initial theme styling and CSS load order.
static DESKTOP_ENTRY: LazyLock<String> = LazyLock::new(|| {
    let mut html = String::new();
    GzDecoder::new(FILES["devtools_app.html"])
        .read_to_string(&mut html)
        .expect("pinned DevTools entry document");
    let script = html.find("<script").expect("DevTools application module");
    html.insert_str(
        script,
        "<script type=\"module\" src=\"./molio.js\"></script>\n",
    );
    html
});

pub(super) async fn desktop_entry() -> impl IntoResponse {
    // Apply the embedder's stricter policy in addition to the upstream meta tag.
    const POLICY: &str = "default-src 'self' data:; style-src 'self' 'unsafe-inline'; \
        object-src 'none'; script-src 'self'; img-src 'self' data: blob:; \
        frame-src 'self' data:; connect-src data: 'self' ws://127.0.0.1:*";
    (
        [(header::CONTENT_SECURITY_POLICY, POLICY)],
        axum::response::Html(DESKTOP_ENTRY.as_str()),
    )
}

pub(super) async fn serve(Path(path): Path<String>) -> Response {
    let Some(&file) = FILES.get(path.as_str()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = match path.rsplit('.').next() {
        Some("js") => "text/javascript",
        Some("css") => "text/css",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("avif") => "image/avif",
        Some("html") => "text/html; charset=utf-8",
        Some("json") => "application/json",
        Some("md") => "text/markdown; charset=utf-8",
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CONTENT_ENCODING, "gzip"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        file,
    )
        .into_response()
}
