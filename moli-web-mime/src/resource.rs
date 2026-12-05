use crate::data_url::data_url_mime_type;
use crate::parse::mime_essence;

pub fn resource_mime_essence_for_url(url: &str, path: &str) -> Option<String> {
    let trimmed_url = url.trim_start();
    if trimmed_url.starts_with("data:") {
        return data_url_mime_type(trimmed_url).and_then(|mime| mime_essence(&mime));
    }
    resource_mime_essence_for_path(path).map(str::to_owned)
}

pub fn resource_mime_essence_for_path(path: &str) -> Option<&'static str> {
    let extension = path.rsplit_once('.')?.1.to_ascii_lowercase();
    known_extension_mime_essence(&extension).or(match extension.as_str() {
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wave"),
        "mp4" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "otf" => Some("font/otf"),
        "ttf" => Some("font/ttf"),
        "woff" => Some("font/woff"),
        "woff2" => Some("font/woff2"),
        _ => None,
    })
}

pub fn known_url_path_mime_essence(path: &str) -> Option<&'static str> {
    let extension = path.rsplit_once('.')?.1.to_ascii_lowercase();
    known_extension_mime_essence(&extension)
}

fn known_extension_mime_essence(extension: &str) -> Option<&'static str> {
    match extension {
        "bmp" => Some("image/bmp"),
        "css" => Some("text/css"),
        "gif" => Some("image/gif"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "txt" => Some("text/plain"),
        "html" | "htm" => Some("text/html"),
        "svg" => Some("image/svg+xml"),
        "xhtml" => Some("application/xhtml+xml"),
        "xml" => Some("application/xml"),
        _ => None,
    }
}
