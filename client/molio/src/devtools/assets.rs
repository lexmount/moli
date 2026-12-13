//! The pinned frontend is a sequence of gzip members. Every request is a
//! slice of the executable, including lazily imported panels and workers.
use std::{collections::HashMap, sync::LazyLock};

use axum::{
    extract::Path,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};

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
