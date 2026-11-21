use std::{
    num::NonZeroU64,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Instant,
};

use anyhow::{Result, anyhow};
use moli_cookie_jar::{StoredCookieQueryReport, StoredCookieSetReport};
use url::Url;

use crate::{StreamingHtmlResponse, StreamingRawResponse};

/// Fetch's response cache state, retained separately from the legacy
/// `from_cache` flag so Resource Timing can distinguish a 304 validation from
/// a response served without a network request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResponseCacheState {
    #[default]
    None,
    Local,
    Validated,
}

/// Response delivery captured by a Document preload. A Service Worker may
/// forward intrinsic URL/filter/TAO metadata that the transport cannot infer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PreloadResponseFilter {
    Network(crate::FetchResponseType),
    ServiceWorker(crate::FetchResponseMetadata),
}

impl PreloadResponseFilter {
    pub fn is_readable(&self) -> bool {
        match self {
            Self::Network(kind) => kind.is_readable(),
            Self::ServiceWorker(metadata) => metadata.response_type.is_readable(),
        }
    }
}

const TIMING_RENDER_BLOCKING: u8 = 1;
const TIMING_REPORTED: u8 = 2;

/// Render-blocking status of one physical resource request. An eligible
/// consumer can upgrade a preload up to the point its timing is reported.
#[derive(Debug, Clone)]
pub struct ResourceRenderBlockingTiming(Arc<AtomicU8>);

impl ResourceRenderBlockingTiming {
    pub fn new(render_blocking: bool) -> Self {
        Self(Arc::new(AtomicU8::new(if render_blocking {
            TIMING_RENDER_BLOCKING
        } else {
            0
        })))
    }

    pub fn mark_blocking(&self) {
        let _ = self.0.compare_exchange(
            0,
            TIMING_RENDER_BLOCKING,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }

    pub fn is_blocking(&self) -> bool {
        self.0.load(Ordering::Relaxed) & TIMING_RENDER_BLOCKING != 0
    }

    pub fn report(&self) -> bool {
        self.0.fetch_or(TIMING_REPORTED, Ordering::Relaxed) & TIMING_RENDER_BLOCKING != 0
    }
}

/// A consumed preload retains its response filter and reports Resource Timing
/// only for the producer. This is independent of HTTP cache state: a no-store
/// response can also be preloaded.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResponsePreloadState {
    #[default]
    None,
    Consumed {
        filter: Option<PreloadResponseFilter>,
        from_service_worker: bool,
    },
}

impl ResponsePreloadState {
    pub fn is_consumed(&self) -> bool {
        matches!(self, Self::Consumed { .. })
    }

    pub fn from_service_worker(&self) -> bool {
        matches!(
            self,
            Self::Consumed {
                from_service_worker: true,
                ..
            }
        )
    }

    pub fn response_filter(&self) -> Option<&PreloadResponseFilter> {
        match self {
            Self::Consumed { filter, .. } => filter.as_ref(),
            Self::None => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NegotiatedHttpVersion {
    Http09,
    Http10,
    Http11,
    Http2,
    Http3,
}

impl NegotiatedHttpVersion {
    pub fn protocol_name(self) -> &'static str {
        match self {
            Self::Http09 => "http/0.9",
            Self::Http10 => "http/1.0",
            Self::Http11 => "http/1.1",
            Self::Http2 => "h2",
            Self::Http3 => "h3",
        }
    }

    pub(crate) fn from_status_line(line: &str) -> Option<Self> {
        let version = line.strip_prefix("HTTP/")?.split_whitespace().next()?;
        match version {
            "0.9" => Some(Self::Http09),
            "1.0" => Some(Self::Http10),
            "1.1" => Some(Self::Http11),
            "2" | "2.0" => Some(Self::Http2),
            "3" | "3.0" => Some(Self::Http3),
            _ => None,
        }
    }
}

/// Transport facts for one response, including when it becomes a redirect.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkResponseMetadata {
    pub negotiated_http_version: Option<NegotiatedHttpVersion>,
    pub connection: Option<Arc<NetworkConnectionInfo>>,
}

impl NetworkResponseMetadata {
    /// Charge each queued response for the shared connection it keeps alive.
    pub fn retained_bytes(&self) -> usize {
        let Some(connection) = self.connection.as_deref() else {
            return 0;
        };
        let bytes = std::mem::size_of_val(connection);
        #[cfg(feature = "tls-observation")]
        if let Some(tls) = connection.tls.as_deref() {
            return bytes + tls.retained_bytes();
        }
        bytes
    }
}

impl From<NegotiatedHttpVersion> for NetworkResponseMetadata {
    fn from(version: NegotiatedHttpVersion) -> Self {
        Self {
            negotiated_http_version: Some(version),
            connection: None,
        }
    }
}

/// Shared by the response, its wire observation and protocol subscribers.
/// Local cache hits and synthetic responses have no live connection.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct NetworkConnectionInfo {
    /// Connection pool identifier, shifted by one to reserve zero for unknown.
    pub id: Option<NonZeroU64>,
    pub reused: bool,
    pub peer: Option<std::net::SocketAddr>,
    pub timing: Option<NetworkResponseTiming>,
    #[cfg(feature = "tls-observation")]
    pub tls: Option<Arc<crate::TlsConnectionInfo>>,
}

/// One HTTP hop. The offsets are microseconds from the start of this transfer.
#[derive(Debug, PartialEq, Eq)]
pub struct NetworkResponseTiming {
    pub request_start: Instant,
    pub dns_end_us: u64,
    pub connect_end_us: u64,
    pub tls_end_us: u64,
    pub send_start_us: u64,
    pub send_end_us: u64,
    pub headers_start_us: u64,
    pub headers_end_us: u64,
}

#[derive(Debug, Clone)]
pub struct ResponseHead {
    pub final_url: Url,
    pub status: u16,
    /// The received HTTP status message. `Some("")` is an explicitly empty
    /// message, including HTTP/2 and HTTP/3 responses. `None` permits synthetic
    /// responses without a supplied message to use the canonical phrase.
    pub status_text: Option<String>,
    pub headers: Vec<(String, Vec<u8>)>,
    pub request_cookie_report: Option<StoredCookieQueryReport>,
    /// Fetch's credentials flag for this response's final request. It remains
    /// true even when the cookie jar is empty, and survives opaque filtering.
    pub request_include_credentials: bool,
    pub cookie_set_reports: Vec<StoredCookieSetReport>,
    pub redirected: bool,
    pub redirect_chain: Vec<RedirectInfo>,
    pub from_cache: bool,
    pub cache_state: crate::ResponseCacheState,
    pub preload_state: crate::ResponsePreloadState,
    pub network_metadata: NetworkResponseMetadata,
}

impl ResponseHead {
    /// Records one response-driven redirect. The caller supplies its source
    /// and whether this hop has observable network metadata; request/response
    /// ExtraInfo and the dispatched destination request are attached later by
    /// their observation owners.
    pub fn into_redirect(
        self,
        to_url: Url,
        source: RedirectSource,
        network_extra_info_available: bool,
    ) -> RedirectInfo {
        RedirectInfo {
            source,
            from_url: self.final_url,
            to_url,
            status: self.status,
            headers: self.headers,
            network_extra_info_available,
            request_extra_info: None,
            dispatched_request: None,
            response_extra_info: None,
            redirect_has_extra_info: network_extra_info_available,
            request_cookie_report: self.request_cookie_report,
            cookie_set_reports: self.cookie_set_reports,
            from_cache: self.from_cache,
            network_metadata: self.network_metadata,
        }
    }

    pub fn url_list(&self) -> crate::FetchUrlList<'_> {
        crate::FetchUrlList::new(&self.final_url, &self.redirect_chain)
    }

    /// Capture Fetch's response state before CORS/opaque header filtering.
    /// Consumers of an existing Response must carry this result, not repeat
    /// these checks against a filtered header list or just the final URL.
    pub fn fetch_metadata(
        &self,
        origin: &moli_url::WebOrigin,
        mode: crate::RequestMode,
    ) -> crate::FetchResponseMetadata {
        self.fetch_metadata_with_web_security(origin, mode, false)
    }

    /// Classify using the associated client's startup policy without changing
    /// the request mode, real origin, redirect list or timing authorization.
    pub fn fetch_metadata_with_web_security(
        &self,
        origin: &moli_url::WebOrigin,
        mode: crate::RequestMode,
        disabled: bool,
    ) -> crate::FetchResponseMetadata {
        let mut metadata = crate::FetchResponseMetadata {
            cors_exposed_header_names: None,
            request_include_credentials: self.request_include_credentials,
            response_type: self.fetch_response_type_with_web_security(origin, mode, disabled),
            url_list: self.url_list().to_vec(),
            timing_allow_passed: self.timing_allow_passed(origin),
            redirected: self.redirected,
        };
        metadata.capture_cors_exposed_headers(&self.headers);
        metadata
    }

    /// Classify without allocating response metadata or evaluating TAO.
    pub fn fetch_response_type(
        &self,
        origin: &moli_url::WebOrigin,
        mode: crate::RequestMode,
    ) -> crate::FetchResponseType {
        self.fetch_response_type_with_web_security(origin, mode, false)
    }

    /// Classify with the associated client's startup policy without allocating
    /// response metadata or evaluating TAO.
    pub fn fetch_response_type_with_web_security(
        &self,
        origin: &moli_url::WebOrigin,
        mode: crate::RequestMode,
        web_security_disabled: bool,
    ) -> crate::FetchResponseType {
        use crate::FetchResponseType;
        if matches!(self.status, 301 | 302 | 303 | 307 | 308)
            && self
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("location"))
        {
            FetchResponseType::OpaqueRedirect
        } else if web_security_disabled
            || self.final_url.scheme() == "data"
            || !self.url_list().has_cross_origin_url(origin)
        {
            FetchResponseType::Basic
        } else if mode == crate::RequestMode::NoCors {
            FetchResponseType::Opaque
        } else {
            FetchResponseType::Cors
        }
    }

    /// A failed redirect TAO check is sticky, including redirects back to the
    /// initiating origin. This is independent of CORS response readability.
    pub fn timing_allow_passed(&self, origin: &moli_url::WebOrigin) -> bool {
        let mut cross_origin = false;
        for (index, redirect) in self.redirect_chain.iter().enumerate() {
            cross_origin |= !origin.same_origin_url(&redirect.from_url);
            let urls = crate::FetchUrlList::new(&redirect.from_url, &self.redirect_chain[..index]);
            if cross_origin
                && !headers_allow_timing(&redirect.headers, &urls.serialized_origin(origin))
            {
                return false;
            }
        }
        cross_origin |= !origin.same_origin_url(&self.final_url);
        !cross_origin
            || headers_allow_timing(&self.headers, &self.url_list().serialized_origin(origin))
    }
    pub fn status_text(&self) -> &str {
        self.status_text.as_deref().unwrap_or_else(|| {
            if matches!(
                self.network_metadata.negotiated_http_version,
                Some(NegotiatedHttpVersion::Http2 | NegotiatedHttpVersion::Http3)
            ) {
                ""
            } else {
                http::StatusCode::from_u16(self.status)
                    .ok()
                    .and_then(|status| status.canonical_reason())
                    .unwrap_or("")
            }
        })
    }
}

fn headers_allow_timing(headers: &[(String, Vec<u8>)], origin: &str) -> bool {
    let combined = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("timing-allow-origin"))
        .map(|(_, value)| crate::decode_header_value(value))
        .collect::<Vec<_>>()
        .join(",");
    crate::split_http_header_list(&combined)
        .map(|value| value.trim_matches(|ch: char| ch.is_ascii_whitespace()))
        .any(|value| value == "*" || value == origin)
}

pub(crate) struct HttpResponseStatusLine {
    pub status: u16,
    pub status_text: String,
    pub version: Option<NegotiatedHttpVersion>,
}

pub(crate) fn parse_http_response_status_line(data: &[u8]) -> Option<HttpResponseStatusLine> {
    if !data.starts_with(b"HTTP/") {
        return None;
    }
    let line = data.strip_suffix(b"\n").unwrap_or(data);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let boundary = line.iter().position(u8::is_ascii_whitespace)?;
    let version = std::str::from_utf8(&line[..boundary])
        .ok()
        .and_then(NegotiatedHttpVersion::from_status_line);
    let rest = line[boundary..].trim_ascii_start();
    let code_end = rest
        .iter()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(rest.len());
    let status = std::str::from_utf8(&rest[..code_end]).ok()?.parse().ok()?;
    let status_text = if matches!(
        version,
        Some(NegotiatedHttpVersion::Http2 | NegotiatedHttpVersion::Http3)
    ) {
        String::new()
    } else {
        // Status messages are ByteStrings. Preserve obs-text as Latin-1 and
        // internal whitespace; Chromium only strips surrounding SP bytes.
        rest[code_end..]
            .iter()
            .copied()
            .map(char::from)
            .collect::<String>()
            .trim_matches(' ')
            .to_owned()
    };
    Some(HttpResponseStatusLine {
        status,
        status_text,
        version,
    })
}

#[derive(Debug)]
pub enum ResponseBody {
    MaterializedText {
        text: String,
        exact_bytes: Option<Vec<u8>>,
    },
    MaterializedBytes(Vec<u8>),
    StreamingText(Box<StreamingHtmlResponse>),
    StreamingBytes(Box<StreamingRawResponse>),
}

impl ResponseBody {
    pub fn materialized_text(text: String, bytes: Vec<u8>) -> Self {
        let exact_bytes = (!bytes.is_empty()).then_some(bytes);
        Self::MaterializedText { text, exact_bytes }
    }

    /// Builds a text body from exact bytes without retaining a second copy
    /// when the bytes are already valid UTF-8.
    pub fn lossy_text_from_bytes(bytes: Vec<u8>) -> Self {
        match String::from_utf8(bytes) {
            Ok(text) => Self::MaterializedText {
                text,
                exact_bytes: None,
            },
            Err(error) => {
                let bytes = error.into_bytes();
                let text = String::from_utf8_lossy(&bytes).into_owned();
                Self::MaterializedText {
                    text,
                    exact_bytes: Some(bytes),
                }
            }
        }
    }

    pub fn materialized_bytes(bytes: Vec<u8>) -> Self {
        Self::MaterializedBytes(bytes)
    }

    pub fn is_streaming(&self) -> bool {
        matches!(self, Self::StreamingText(_) | Self::StreamingBytes(_))
    }

    pub fn try_into_materialized_bytes(self) -> std::result::Result<Vec<u8>, Self> {
        match self {
            Self::MaterializedBytes(bytes) => Ok(bytes),
            Self::MaterializedText { text, exact_bytes } => {
                Ok(exact_bytes.unwrap_or_else(|| text.into_bytes()))
            }
            Self::StreamingText(_) | Self::StreamingBytes(_) => Err(self),
        }
    }

    pub fn as_materialized_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::MaterializedBytes(bytes) => Some(bytes),
            Self::MaterializedText { text, exact_bytes } => {
                Some(exact_bytes.as_deref().unwrap_or(text.as_bytes()))
            }
            Self::StreamingText(_) | Self::StreamingBytes(_) => None,
        }
    }

    pub fn clone_materialized(&self) -> Option<Self> {
        match self {
            Self::MaterializedBytes(bytes) => Some(Self::MaterializedBytes(bytes.clone())),
            Self::MaterializedText { text, exact_bytes } => Some(Self::MaterializedText {
                text: text.clone(),
                exact_bytes: exact_bytes.clone(),
            }),
            Self::StreamingText(_) | Self::StreamingBytes(_) => None,
        }
    }

    pub fn as_materialized_text(&self) -> Option<&str> {
        match self {
            Self::MaterializedText { text, .. } => Some(text),
            Self::MaterializedBytes(_) | Self::StreamingText(_) | Self::StreamingBytes(_) => None,
        }
    }

    pub fn try_into_lossy_materialized_text(self) -> std::result::Result<(String, Vec<u8>), Self> {
        match self {
            Self::MaterializedText { text, exact_bytes } => {
                let bytes = exact_bytes.unwrap_or_else(|| text.as_bytes().to_vec());
                Ok((text, bytes))
            }
            Self::MaterializedBytes(bytes) => {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                Ok((text, bytes))
            }
            Self::StreamingText(_) | Self::StreamingBytes(_) => Err(self),
        }
    }

    /// Converts an already-materialized body to its text representation.
    pub fn try_into_materialized_text_body(self) -> std::result::Result<Self, Self> {
        match self {
            Self::MaterializedText { .. } => Ok(self),
            Self::MaterializedBytes(bytes) => Ok(Self::lossy_text_from_bytes(bytes)),
            Self::StreamingText(_) | Self::StreamingBytes(_) => Err(self),
        }
    }

    /// Drains any streaming source and returns a complete byte body.
    ///
    /// This is an explicit compatibility boundary. Prefer chunked consumption
    /// when the caller can avoid building a full response body in memory.
    pub async fn into_materialized_bytes(self) -> Result<Vec<u8>> {
        match self {
            Self::MaterializedBytes(bytes) => Ok(bytes),
            Self::MaterializedText { text, exact_bytes } => {
                Ok(exact_bytes.unwrap_or_else(|| text.into_bytes()))
            }
            Self::StreamingText(response) => {
                let mut response = *response;
                let mut bytes = Vec::new();
                while let Some(chunk) = response.next_chunk().await {
                    bytes.extend_from_slice(chunk.as_bytes());
                }
                response.finish().await?;
                Ok(bytes)
            }
            Self::StreamingBytes(response) => {
                let mut response = *response;
                let mut bytes = Vec::new();
                while let Some(chunk) = response.next_chunk().await {
                    bytes.extend_from_slice(&chunk);
                }
                response.finish().await?;
                Ok(bytes)
            }
        }
    }

    /// Drains any streaming source and returns a complete lossy text body plus
    /// the exact bytes used to derive it.
    pub async fn into_lossy_materialized_text(self) -> Result<(String, Vec<u8>)> {
        match self {
            Self::MaterializedText { text, exact_bytes } => {
                let bytes = exact_bytes.unwrap_or_else(|| text.as_bytes().to_vec());
                Ok((text, bytes))
            }
            Self::MaterializedBytes(bytes) => {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                Ok((text, bytes))
            }
            Self::StreamingText(response) => {
                let mut response = *response;
                let mut text = String::new();
                while let Some(chunk) = response.next_chunk().await {
                    text.push_str(&chunk);
                }
                response.finish().await?;
                let bytes = text.as_bytes().to_vec();
                Ok((text, bytes))
            }
            Self::StreamingBytes(response) => {
                let bytes = Self::StreamingBytes(response)
                    .into_materialized_bytes()
                    .await?;
                let text = String::from_utf8_lossy(&bytes).into_owned();
                Ok((text, bytes))
            }
        }
    }

    /// Drains a body source and returns a materialized text body.
    pub async fn into_materialized_text_body(self) -> Result<Self> {
        match self {
            Self::MaterializedText { .. } => Ok(self),
            Self::MaterializedBytes(bytes) => Ok(Self::lossy_text_from_bytes(bytes)),
            Self::StreamingText(response) => {
                let mut response = *response;
                let mut text = String::new();
                while let Some(chunk) = response.next_chunk().await {
                    text.push_str(&chunk);
                }
                response.finish().await?;
                Ok(Self::MaterializedText {
                    text,
                    exact_bytes: None,
                })
            }
            Self::StreamingBytes(response) => {
                let bytes = Self::StreamingBytes(response)
                    .into_materialized_bytes()
                    .await?;
                Ok(Self::lossy_text_from_bytes(bytes))
            }
        }
    }
}

#[derive(Debug)]
pub struct Response {
    pub final_url: Url,
    pub status: u16,
    pub status_text: Option<String>,
    pub headers: Vec<(String, Vec<u8>)>,
    body: ResponseBody,
    pub request_cookie_report: Option<StoredCookieQueryReport>,
    pub request_include_credentials: bool,
    pub cookie_set_reports: Vec<StoredCookieSetReport>,
    pub redirected: bool,
    pub redirect_chain: Vec<RedirectInfo>,
    pub from_cache: bool,
    pub cache_state: crate::ResponseCacheState,
    pub preload_state: crate::ResponsePreloadState,
    pub network_metadata: NetworkResponseMetadata,
    network_request_extra_info: Option<NetworkRequestExtraInfo>,
}

impl Clone for Response {
    fn clone(&self) -> Self {
        Self {
            final_url: self.final_url.clone(),
            status: self.status,
            status_text: self.status_text.clone(),
            headers: self.headers.clone(),
            body: self
                .body
                .clone_materialized()
                .expect("Response body should remain materialized"),
            request_cookie_report: self.request_cookie_report.clone(),
            request_include_credentials: self.request_include_credentials,
            cookie_set_reports: self.cookie_set_reports.clone(),
            redirected: self.redirected,
            redirect_chain: self.redirect_chain.clone(),
            from_cache: self.from_cache,
            cache_state: self.cache_state,
            preload_state: self.preload_state.clone(),
            network_metadata: self.network_metadata.clone(),
            network_request_extra_info: self.network_request_extra_info.clone(),
        }
    }
}

impl Response {
    pub fn with_network_request_extra_info(
        mut self,
        network_request_extra_info: Option<NetworkRequestExtraInfo>,
    ) -> Self {
        self.network_request_extra_info = network_request_extra_info;
        self
    }

    pub fn network_request_extra_info(&self) -> Option<&NetworkRequestExtraInfo> {
        self.network_request_extra_info.as_ref()
    }

    pub fn body_text(&self) -> &str {
        self.body
            .as_materialized_text()
            .expect("Response body should remain materialized text")
    }

    pub fn body_bytes(&self) -> &[u8] {
        self.body
            .as_materialized_bytes()
            .expect("Response body should remain materialized")
    }

    /// Clones the complete materialized byte payload for compatibility callers
    /// whose public contract requires an owned full-body buffer.
    pub fn clone_body_bytes(&self) -> Vec<u8> {
        self.body_bytes().to_vec()
    }

    pub fn materialized_body(&self) -> ResponseBody {
        self.body
            .clone_materialized()
            .expect("Response body should remain materialized")
    }

    pub fn head(&self) -> ResponseHead {
        ResponseHead {
            final_url: self.final_url.clone(),
            status: self.status,
            status_text: self.status_text.clone(),
            headers: self.headers.clone(),
            request_cookie_report: self.request_cookie_report.clone(),
            request_include_credentials: self.request_include_credentials,
            cookie_set_reports: self.cookie_set_reports.clone(),
            redirected: self.redirected,
            redirect_chain: self.redirect_chain.clone(),
            from_cache: self.from_cache,
            cache_state: self.cache_state,
            preload_state: self.preload_state.clone(),
            network_metadata: self.network_metadata.clone(),
        }
    }

    pub fn from_head_and_body(head: ResponseHead, body: String, body_bytes: Vec<u8>) -> Self {
        Self::from_head_and_materialized_body(
            head,
            ResponseBody::materialized_text(body, body_bytes),
        )
        .expect("materialized text body should build a Response")
    }

    pub fn from_head_and_text_body(head: ResponseHead, body: String) -> Self {
        Self::from_head_and_body(head, body, Vec::new())
    }

    /// Builds a materialized text response from exact bytes by deriving the
    /// compatibility text view with UTF-8 replacement semantics.
    pub fn from_head_and_lossy_body_bytes(head: ResponseHead, body_bytes: Vec<u8>) -> Self {
        Self::from_head_and_materialized_body(head, ResponseBody::lossy_text_from_bytes(body_bytes))
            .expect("materialized text body should build a Response")
    }

    pub fn from_head_and_materialized_body(head: ResponseHead, body: ResponseBody) -> Result<Self> {
        let body = body.try_into_materialized_text_body().map_err(|_| {
            anyhow!("cannot build materialized Response from streaming response body")
        })?;
        Ok(Self {
            final_url: head.final_url,
            status: head.status,
            status_text: head.status_text,
            headers: head.headers,
            body,
            request_cookie_report: head.request_cookie_report,
            request_include_credentials: head.request_include_credentials,
            cookie_set_reports: head.cookie_set_reports,
            redirected: head.redirected,
            redirect_chain: head.redirect_chain,
            from_cache: head.from_cache,
            cache_state: head.cache_state,
            preload_state: head.preload_state.clone(),
            network_metadata: head.network_metadata,
            network_request_extra_info: None,
        })
    }

    pub async fn from_head_and_body_source(head: ResponseHead, body: ResponseBody) -> Result<Self> {
        let body = body.into_materialized_text_body().await?;
        Ok(Self {
            final_url: head.final_url,
            status: head.status,
            status_text: head.status_text,
            headers: head.headers,
            body,
            request_cookie_report: head.request_cookie_report,
            request_include_credentials: head.request_include_credentials,
            cookie_set_reports: head.cookie_set_reports,
            redirected: head.redirected,
            redirect_chain: head.redirect_chain,
            from_cache: head.from_cache,
            cache_state: head.cache_state,
            preload_state: head.preload_state.clone(),
            network_metadata: head.network_metadata,
            network_request_extra_info: None,
        })
    }

    pub fn into_parts(self) -> (ResponseHead, String, Vec<u8>) {
        let head = ResponseHead {
            final_url: self.final_url,
            status: self.status,
            status_text: self.status_text,
            headers: self.headers,
            request_cookie_report: self.request_cookie_report,
            request_include_credentials: self.request_include_credentials,
            cookie_set_reports: self.cookie_set_reports,
            redirected: self.redirected,
            redirect_chain: self.redirect_chain,
            from_cache: self.from_cache,
            cache_state: self.cache_state,
            preload_state: self.preload_state.clone(),
            network_metadata: self.network_metadata,
        };
        let (body, body_bytes) = self
            .body
            .try_into_lossy_materialized_text()
            .expect("Response body should remain materialized text");
        (head, body, body_bytes)
    }

    /// Consumes a materialized response when the next layer only accepts text
    /// and intentionally discards the exact byte payload.
    pub fn into_text_parts(self) -> (ResponseHead, String) {
        let (head, body, _) = self.into_parts();
        (head, body)
    }

    /// Consumes a materialized response and transfers its exact byte payload
    /// without retaining the text view or copying UTF-8 text storage.
    pub fn into_byte_parts(self) -> (ResponseHead, Vec<u8>) {
        let (head, body) = self.into_body();
        let bytes = body
            .try_into_materialized_bytes()
            .expect("Response body should remain materialized");
        (head, bytes)
    }

    pub fn into_body(self) -> (ResponseHead, ResponseBody) {
        let head = ResponseHead {
            final_url: self.final_url,
            status: self.status,
            status_text: self.status_text,
            headers: self.headers,
            request_cookie_report: self.request_cookie_report,
            request_include_credentials: self.request_include_credentials,
            cookie_set_reports: self.cookie_set_reports,
            redirected: self.redirected,
            redirect_chain: self.redirect_chain,
            from_cache: self.from_cache,
            cache_state: self.cache_state,
            preload_state: self.preload_state.clone(),
            network_metadata: self.network_metadata,
        };
        (head, self.body)
    }

    pub fn into_materialized_raw_response(self) -> RawResponse {
        let network_request_extra_info = self.network_request_extra_info.clone();
        let (head, body) = self.into_body();
        RawResponse::from_head_and_materialized_body(head, body)
            .expect("Response::into_body returns a materialized body")
            .with_network_request_extra_info(network_request_extra_info)
    }
}

#[derive(Debug)]
pub struct RawResponse {
    pub final_url: Url,
    pub status: u16,
    pub status_text: Option<String>,
    pub headers: Vec<(String, Vec<u8>)>,
    body: ResponseBody,
    body_sizes: Option<crate::FetchResponseBodySizes>,
    pub request_cookie_report: Option<StoredCookieQueryReport>,
    pub request_include_credentials: bool,
    pub cookie_set_reports: Vec<StoredCookieSetReport>,
    pub redirected: bool,
    pub redirect_chain: Vec<RedirectInfo>,
    pub from_cache: bool,
    pub cache_state: crate::ResponseCacheState,
    pub preload_state: crate::ResponsePreloadState,
    pub network_metadata: NetworkResponseMetadata,
    network_request_extra_info: Option<NetworkRequestExtraInfo>,
}

impl Clone for RawResponse {
    fn clone(&self) -> Self {
        Self {
            body_sizes: self.body_sizes,
            final_url: self.final_url.clone(),
            status: self.status,
            status_text: self.status_text.clone(),
            headers: self.headers.clone(),
            body: self
                .body
                .clone_materialized()
                .expect("RawResponse body should remain materialized"),
            request_cookie_report: self.request_cookie_report.clone(),
            request_include_credentials: self.request_include_credentials,
            cookie_set_reports: self.cookie_set_reports.clone(),
            redirected: self.redirected,
            redirect_chain: self.redirect_chain.clone(),
            from_cache: self.from_cache,
            cache_state: self.cache_state,
            preload_state: self.preload_state.clone(),
            network_metadata: self.network_metadata.clone(),
            network_request_extra_info: self.network_request_extra_info.clone(),
        }
    }
}

impl RawResponse {
    pub fn body_sizes(&self) -> Option<crate::FetchResponseBodySizes> {
        self.body_sizes
    }

    pub fn with_body_sizes(mut self, sizes: Option<crate::FetchResponseBodySizes>) -> Self {
        self.body_sizes = sizes;
        self
    }

    pub fn with_network_request_extra_info(
        mut self,
        network_request_extra_info: Option<NetworkRequestExtraInfo>,
    ) -> Self {
        self.network_request_extra_info = network_request_extra_info;
        self
    }

    pub fn network_request_extra_info(&self) -> Option<&NetworkRequestExtraInfo> {
        self.network_request_extra_info.as_ref()
    }

    pub fn body_bytes(&self) -> &[u8] {
        self.body
            .as_materialized_bytes()
            .expect("RawResponse body should remain materialized")
    }

    /// Clones the complete materialized byte payload for compatibility callers
    /// whose public contract requires an owned full-body buffer.
    pub fn clone_body_bytes(&self) -> Vec<u8> {
        self.body_bytes().to_vec()
    }

    pub fn materialized_body(&self) -> ResponseBody {
        self.body
            .clone_materialized()
            .expect("RawResponse body should remain materialized")
    }

    pub fn head(&self) -> ResponseHead {
        ResponseHead {
            final_url: self.final_url.clone(),
            status: self.status,
            status_text: self.status_text.clone(),
            headers: self.headers.clone(),
            request_cookie_report: self.request_cookie_report.clone(),
            request_include_credentials: self.request_include_credentials,
            cookie_set_reports: self.cookie_set_reports.clone(),
            redirected: self.redirected,
            redirect_chain: self.redirect_chain.clone(),
            from_cache: self.from_cache,
            cache_state: self.cache_state,
            preload_state: self.preload_state.clone(),
            network_metadata: self.network_metadata.clone(),
        }
    }

    pub fn from_head_and_body(head: ResponseHead, body: Vec<u8>) -> Self {
        Self::from_head_and_materialized_body(head, ResponseBody::materialized_bytes(body))
            .expect("materialized bytes body should build a RawResponse")
    }

    pub fn from_head_and_materialized_body(head: ResponseHead, body: ResponseBody) -> Result<Self> {
        let body = body.try_into_materialized_bytes().map_err(|_| {
            anyhow!("cannot build materialized RawResponse from streaming response body")
        })?;
        Ok(Self {
            final_url: head.final_url,
            status: head.status,
            status_text: head.status_text,
            headers: head.headers,
            body: ResponseBody::materialized_bytes(body),
            body_sizes: None,
            request_cookie_report: head.request_cookie_report,
            request_include_credentials: head.request_include_credentials,
            cookie_set_reports: head.cookie_set_reports,
            redirected: head.redirected,
            redirect_chain: head.redirect_chain,
            from_cache: head.from_cache,
            cache_state: head.cache_state,
            preload_state: head.preload_state.clone(),
            network_metadata: head.network_metadata,
            network_request_extra_info: None,
        })
    }

    pub async fn from_head_and_body_source(head: ResponseHead, body: ResponseBody) -> Result<Self> {
        let body = body.into_materialized_bytes().await?;
        Ok(Self {
            final_url: head.final_url,
            status: head.status,
            status_text: head.status_text,
            headers: head.headers,
            body: ResponseBody::materialized_bytes(body),
            body_sizes: None,
            request_cookie_report: head.request_cookie_report,
            request_include_credentials: head.request_include_credentials,
            cookie_set_reports: head.cookie_set_reports,
            redirected: head.redirected,
            redirect_chain: head.redirect_chain,
            from_cache: head.from_cache,
            cache_state: head.cache_state,
            preload_state: head.preload_state.clone(),
            network_metadata: head.network_metadata,
            network_request_extra_info: None,
        })
    }

    pub fn into_parts(self) -> (ResponseHead, ResponseBody) {
        let head = ResponseHead {
            final_url: self.final_url,
            status: self.status,
            status_text: self.status_text,
            headers: self.headers,
            request_cookie_report: self.request_cookie_report,
            request_include_credentials: self.request_include_credentials,
            cookie_set_reports: self.cookie_set_reports,
            redirected: self.redirected,
            redirect_chain: self.redirect_chain,
            from_cache: self.from_cache,
            cache_state: self.cache_state,
            preload_state: self.preload_state.clone(),
            network_metadata: self.network_metadata,
        };
        (head, self.body)
    }

    pub fn into_body(self) -> (ResponseHead, ResponseBody) {
        self.into_parts()
    }

    pub fn into_lossy_materialized_text_response(self) -> Response {
        let network_request_extra_info = self.network_request_extra_info.clone();
        let (head, body) = self.into_body();
        Response::from_head_and_materialized_body(head, body)
            .expect("RawResponse::into_body returns a materialized body")
            .with_network_request_extra_info(network_request_extra_info)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkRequestExtraInfo {
    pub headers: Vec<(String, String)>,
    pub cookie_report: StoredCookieQueryReport,
}

/// One effective request accepted by a fetch destination. Independent of HTTP
/// ExtraInfo: cache and service-worker destinations also have request metadata.
/// Redirect records share this snapshot and its immutable upload bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchedRequest {
    pub load_metadata: Option<crate::RequestLoadMetadata>,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<bytes::Bytes>,
    /// Serializer-provided protocol view, shared independently of upload bytes.
    pub body_text: Option<Arc<str>>,
}

impl DispatchedRequest {
    pub fn body_text(&self) -> Option<std::borrow::Cow<'_, str>> {
        self.body.as_deref().map(|body| {
            self.body_text
                .as_deref()
                .map_or_else(|| String::from_utf8_lossy(body), std::borrow::Cow::Borrowed)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkResponseExtraInfo {
    pub request_extra_info: NetworkRequestExtraInfo,
    pub status: u16,
    pub headers: Vec<(String, Vec<u8>)>,
    pub cookie_set_reports: Vec<StoredCookieSetReport>,
}

/// The producer of a redirect response, independent of cache and network
/// observation metadata. HTTP responses and their synthetic replacements
/// are subject to CORS checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectSource {
    /// An HTTP response, including one reused from the HTTP cache.
    Network,
    /// A synthetic response handled by the HTTP redirect pipeline.
    SyntheticResponse,
    /// A response returned by a service worker's FetchEvent.respondWith().
    ServiceWorker,
    /// A browser-generated redirect such as an HTTPS upgrade or client hint retry.
    Internal(InternalRedirectKind),
}

impl RedirectSource {
    pub fn is_internal(self) -> bool {
        matches!(self, Self::Internal(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InternalRedirectKind {
    HttpsUpgrade,
    HttpsFallback,
    CriticalClientHintRestart,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedirectInfo {
    pub source: RedirectSource,
    pub from_url: Url,
    pub to_url: Url,
    pub status: u16,
    pub headers: Vec<(String, Vec<u8>)>,
    /// Whether this redirect came from an observable HTTP response header block.
    ///
    /// Cached and browser-internal redirects do not have Network ExtraInfo even
    /// though they still participate in the public redirect chain.
    pub network_extra_info_available: bool,
    pub request_extra_info: Option<NetworkRequestExtraInfo>,
    /// The request to `to_url`, captured after redirect/interception changes.
    /// None until a destination accepts this hop; HTTP observations are separate.
    pub dispatched_request: Option<Arc<DispatchedRequest>>,
    pub response_extra_info: Option<NetworkResponseExtraInfo>,
    pub redirect_has_extra_info: bool,
    pub request_cookie_report: Option<StoredCookieQueryReport>,
    pub cookie_set_reports: Vec<StoredCookieSetReport>,
    pub from_cache: bool,
    pub network_metadata: NetworkResponseMetadata,
}

#[cfg(test)]
mod resource_timing_tests {
    use crate::resource_timing_content_encoding;

    #[test]
    fn content_encoding_reports_supported_codings_without_reflecting_private_values() {
        for (values, expected) in [
            (vec![], ""),
            (vec![""], ""),
            (vec!["gZip "], "gzip"),
            (vec!["deflate"], "deflate"),
            (vec!["br"], "br"),
            (vec!["zStd "], "zstd"),
            (vec!["dcb"], "dcb"),
            (vec!["dcz"], "dcz"),
            (vec!["gzip, deflate, Apple"], "multiple"),
            (vec!["gzip, "], "multiple"),
            (vec!["gzip", "deflate"], "multiple"),
            (vec!["identity"], "@unknown"),
            (vec!["private-user-codec"], "@unknown"),
            (vec!["\"gzip\""], ""),
            (vec!["bad token"], ""),
        ] {
            let headers = values
                .iter()
                .map(|value| ("Content-Encoding".to_owned(), value.as_bytes().to_vec()))
                .collect::<Vec<_>>();
            assert_eq!(
                resource_timing_content_encoding(&headers),
                expected,
                "{values:?}"
            );
        }
    }
}
