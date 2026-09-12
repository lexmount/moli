use super::*;
use moli_web_mime::data_url_body_and_mime_type;
use std::fmt;

#[derive(Debug)]
pub(crate) enum LocalUrlError {
    BlobMethod { method: String },
    BlobUnavailable { url: url::Url },
    InvalidData { url: url::Url },
}

impl fmt::Display for LocalUrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BlobMethod { method } => write!(f, "blob URL fetch requires GET, got `{method}`"),
            Self::BlobUnavailable { url } => write!(f, "blob URL `{url}` is unavailable"),
            Self::InvalidData { url } => write!(f, "data URL `{url}` is invalid"),
        }
    }
}

impl std::error::Error for LocalUrlError {}

pub(crate) enum LocalUrlAccess<'a> {
    Resource(Option<&'a blob::ObjectUrlAccessKey>),
    TopLevelNavigation,
}

impl LocalUrlAccess<'_> {
    fn blob_url_response(self, url: &url::Url) -> Option<Response> {
        let (body_bytes, mime_type) = match self {
            Self::Resource(key) => key?.bytes_and_type(url.as_str())?,
            Self::TopLevelNavigation => blob::top_level_navigation_blob_bytes(url.as_str())?,
        };
        let headers = moli_fetch::headers_from_byte_strings(&[
            ("Content-Length".to_owned(), body_bytes.len().to_string()),
            ("Content-Type".to_owned(), mime_type),
        ])
        .expect("Blob response headers contain ByteStrings");
        Some(local_response(url, headers, body_bytes))
    }

    /// Resolves renderer-owned URL schemes without falling through to the network
    /// transport when the local resource is malformed, revoked, or unavailable.
    ///
    /// `None` means that the URL is not owned by this resolver. `Some(Err(..))`
    /// means that it is a local URL and therefore must fail locally instead of
    /// being handed to libcurl.
    /// `method` is the request's already normalized method.
    pub(crate) fn resolve(
        self,
        url: &url::Url,
        method: &str,
    ) -> Option<Result<Response, LocalUrlError>> {
        match url.scheme() {
            "blob" if method != "GET" => Some(Err(LocalUrlError::BlobMethod {
                method: method.to_owned(),
            })),
            "blob" => Some(
                self.blob_url_response(url)
                    .ok_or_else(|| LocalUrlError::BlobUnavailable { url: url.clone() }),
            ),
            "data" => Some(
                data_url_response(url)
                    .ok_or_else(|| LocalUrlError::InvalidData { url: url.clone() }),
            ),
            _ => None,
        }
    }
}

impl ResourceRequestClient {
    pub(crate) fn local_url_response_result(
        &self,
        url: &url::Url,
        method: &str,
    ) -> Option<Result<Response, LocalUrlError>> {
        LocalUrlAccess::Resource(self.object_url_access_key()).resolve(url, method)
    }

    pub(super) fn local_url_response(
        &self,
        url: &url::Url,
    ) -> Result<Option<Response>, LocalUrlError> {
        self.local_url_response_result(url, "GET").transpose()
    }
}

pub(crate) fn data_url_response(url: &url::Url) -> Option<Response> {
    let (body_bytes, mime_type) = data_url_body_and_mime_type(url.as_str())?;
    let content_type = moli_fetch::header_value_from_byte_string(&mime_type)
        .expect("serialized MIME types contain ByteStrings");
    Some(local_response(
        url,
        vec![("Content-Type".to_owned(), content_type)],
        body_bytes,
    ))
}

fn local_response(
    url: &url::Url,
    headers: Vec<(String, Vec<u8>)>,
    body_bytes: Vec<u8>,
) -> Response {
    Response::from_head_and_lossy_body_bytes(
        moli_fetch::ResponseHead {
            status_text: None,
            final_url: url.clone(),
            status: 200,
            headers,
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            redirected: false,
            redirect_chain: Vec::new(),
            from_cache: false,
            cache_state: Default::default(),
            network_metadata: Default::default(),
        },
        body_bytes,
    )
}

pub(super) fn blob_response(url: &url::Url, body_bytes: Vec<u8>, mime_type: String) -> Response {
    let headers = moli_fetch::headers_from_byte_strings(&[
        ("Content-Length".to_owned(), body_bytes.len().to_string()),
        ("Content-Type".to_owned(), mime_type),
    ])
    .expect("Blob response headers contain ByteStrings");
    local_response(url, headers, body_bytes)
}

pub(crate) fn local_url_response_with_blob_entry(
    url: &url::Url,
    method: &str,
    entry: Option<&CapturedBlobUrl>,
) -> Option<Result<Response, LocalUrlError>> {
    let result = match url.scheme() {
        "blob" if method != "GET" => Some(Err(LocalUrlError::BlobMethod {
            method: method.to_owned(),
        })),
        "blob" => {
            let response = match entry.filter(|entry| entry.matches(url)) {
                Some(entry) => entry.response(url),
                None => LocalUrlAccess::Resource(None).blob_url_response(url),
            };
            Some(response.ok_or_else(|| LocalUrlError::BlobUnavailable { url: url.clone() }))
        }
        "data" => Some(
            data_url_response(url).ok_or_else(|| LocalUrlError::InvalidData { url: url.clone() }),
        ),
        _ => None,
    }?;
    Some(result.map(|response| {
        if !response_has_null_body(method, response.head().status) {
            return response;
        }
        // Apply the Fetch body filter before recording or delivering a local
        // response, while preserving its status, MIME type and other headers.
        let (head, _) = response.into_body();
        Response::from_head_and_lossy_body_bytes(head, Vec::new())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_url_response_decodes_plain_and_base64_payloads() {
        let plain = url::Url::parse("data:,BB-8").unwrap();
        let (_, body) = data_url_response(&plain).unwrap().into_body();
        let (text, _) = body.try_into_lossy_materialized_text().unwrap();
        assert_eq!(text, "BB-8");

        let base64 = url::Url::parse("data:text/plain;base64,Sy0yU08=").unwrap();
        let (_, body) = data_url_response(&base64).unwrap().into_body();
        let (text, _) = body.try_into_lossy_materialized_text().unwrap();
        assert_eq!(text, "K-2SO");
    }

    #[test]
    fn data_url_response_preserves_supplied_charset_parameter() {
        let url = url::Url::parse("data:text/html;charset=iso-2022-jp,hello").unwrap();
        let response = data_url_response(&url).unwrap();

        assert_eq!(
            response
                .head()
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map(|(_, value)| value.as_slice()),
            Some(b"text/html;charset=iso-2022-jp".as_slice())
        );
    }

    #[test]
    fn unavailable_blob_url_is_a_local_failure() {
        let url = url::Url::parse("blob:https://example.test/not-registered").unwrap();

        let error = LocalUrlAccess::Resource(None)
            .resolve(&url, "GET")
            .expect("blob URL must be owned by the local resolver")
            .expect_err("an unregistered blob URL must fail locally");

        assert_eq!(
            error.to_string(),
            "blob URL `blob:https://example.test/not-registered` is unavailable"
        );
    }
}
