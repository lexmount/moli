use crate::classification::{
    is_binary_document_mime_type, is_binary_navigation_mime_essence, is_inline_media_mime_essence,
};
use crate::parse::mime_essence;

pub fn response_header_value(headers: &[(String, Vec<u8>)], name: &str) -> Option<String> {
    response_header_values(headers, name).into_iter().next()
}

pub fn response_header_values(headers: &[(String, Vec<u8>)], name: &str) -> Vec<String> {
    let Some(name) = parsed_header_name(name) else {
        return Vec::new();
    };
    headers
        .iter()
        .filter(|(header_name, _)| header_name_matches(header_name, &name))
        .map(|(_, value)| moli_header_field::decode_header_value(value).into_owned())
        .collect()
}

pub fn response_content_type(headers: &[(String, Vec<u8>)]) -> Option<String> {
    response_header_value(headers, "content-type")
}

/// The MIME record returned by Fetch's "extract a MIME type" algorithm.
///
/// Combine Content-Type fields before splitting so quoted strings, including
/// unterminated ones, can span fields. Ignore invalid MIME values and `*/*`.
/// Repeated values with the same essence inherit the first value's charset
/// when their own charset is absent.
pub fn extract_response_mime_type(
    headers: &[(String, Vec<u8>)],
) -> Option<moli_content_type::MimeType> {
    let combined = response_header_values(headers, "content-type").join(", ");
    let mut quoted = false;
    let mut escaped = false;
    let mut essence = None;
    let mut charset = None;
    let mut mime_type = None;
    for value in combined.split(|character| {
        if escaped {
            escaped = false;
            false
        } else if quoted && character == '\\' {
            escaped = true;
            false
        } else if character == '"' {
            quoted = !quoted;
            false
        } else {
            character == ',' && !quoted
        }
    }) {
        let Some(mut parsed) = moli_content_type::parse_mime_type(value) else {
            continue;
        };
        let parsed_essence = parsed.essence();
        if parsed_essence == "*/*" {
            continue;
        }
        if essence.as_ref() != Some(&parsed_essence) {
            charset = parsed.parameter("charset").map(str::to_owned);
            essence = Some(parsed_essence);
        } else if parsed.parameter("charset").is_none()
            && let Some(charset) = &charset
        {
            parsed.set_parameter("charset", charset);
        }
        mime_type = Some(parsed);
    }
    mime_type
}

/// The essence returned by Fetch's "extract a MIME type" algorithm.
pub fn extract_response_mime_essence(headers: &[(String, Vec<u8>)]) -> Option<String> {
    extract_response_mime_type(headers).map(|mime| mime.essence())
}

pub fn response_headers_indicate_attachment_download(headers: &[(String, Vec<u8>)]) -> bool {
    headers.iter().any(|(name, value)| {
        let Ok(name) = http::HeaderName::from_bytes(name.as_bytes()) else {
            return false;
        };
        name == http::header::CONTENT_DISPOSITION
            && content_disposition::parse_content_disposition(
                &moli_header_field::decode_header_value(value),
            )
            .disposition
                == content_disposition::DispositionType::Attachment
    })
}

pub fn response_headers_indicate_binary_document(headers: &[(String, Vec<u8>)]) -> bool {
    response_document_content_type(headers)
        .as_deref()
        .is_some_and(is_binary_document_mime_type)
}

/// Selects raw bytes for the document fetch API, including renderable images.
pub fn response_headers_indicate_raw_document(headers: &[(String, Vec<u8>)]) -> bool {
    response_headers_indicate_attachment_download(headers)
        || response_headers_indicate_binary_document(headers)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum NavigationDisposition {
    #[default]
    Document,
    NoContent,
    Download,
    /// An HTTP error cannot be saved as a navigation download.
    InvalidResponse,
}

pub fn is_no_content_status(status: u16) -> bool {
    matches!(status, 204 | 205)
}

pub fn is_http_error_status(status: u16) -> bool {
    (400..600).contains(&status)
}

pub fn navigation_disposition(status: u16, headers: &[(String, Vec<u8>)]) -> NavigationDisposition {
    classify_navigation(status, headers, false)
}

pub fn child_navigation_disposition(
    status: u16,
    headers: &[(String, Vec<u8>)],
) -> NavigationDisposition {
    classify_navigation(status, headers, true)
}

fn classify_navigation(
    status: u16,
    headers: &[(String, Vec<u8>)],
    child: bool,
) -> NavigationDisposition {
    // A child can retain inline media. At the top level Moli hands
    // the bytes to the download owner only if there can be a body.
    let empty = is_no_content_status(status);
    let download = response_headers_indicate_attachment_download(headers)
        || response_document_content_type(headers).is_some_and(|mime| {
            let inline = (child || empty)
                && (mime == "application/pdf" || is_inline_media_mime_essence(&mime));
            !inline && is_binary_navigation_mime_essence(&mime)
        });
    match (download, empty) {
        (true, _) if is_http_error_status(status) => NavigationDisposition::InvalidResponse,
        (true, _) => NavigationDisposition::Download,
        (false, true) => NavigationDisposition::NoContent,
        (false, false) => NavigationDisposition::Document,
    }
}

pub fn response_document_content_type(headers: &[(String, Vec<u8>)]) -> Option<String> {
    extract_response_mime_essence(headers)
}

pub fn effective_response_mime_type(
    headers: &[(String, Vec<u8>)],
    override_mime_type: Option<&str>,
) -> Option<String> {
    override_mime_type
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| response_content_type(headers))
}

pub fn effective_response_mime_essence(
    headers: &[(String, Vec<u8>)],
    override_mime_type: Option<&str>,
) -> Option<String> {
    effective_response_mime_type(headers, override_mime_type)
        .as_deref()
        .and_then(mime_essence)
}

fn parsed_header_name(name: &str) -> Option<http::HeaderName> {
    http::HeaderName::from_bytes(name.as_bytes()).ok()
}

fn header_name_matches(candidate: &str, expected: &http::HeaderName) -> bool {
    parsed_header_name(candidate).is_some_and(|candidate| candidate == *expected)
}
