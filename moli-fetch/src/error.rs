use anyhow::{Result, bail};
use http::StatusCode;

pub const NET_ERR_INVALID_RESPONSE_ERROR_TEXT: &str = "net::ERR_INVALID_RESPONSE";
pub const NET_ERR_ABORTED_ERROR_TEXT: &str = "net::ERR_ABORTED";

/// Explicit request cancellation, independent of diagnostic context or wording.
#[derive(Debug, Clone, Copy)]
pub struct FetchCancelled;

impl std::fmt::Display for FetchCancelled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(NET_ERR_ABORTED_ERROR_TEXT)
    }
}

impl std::error::Error for FetchCancelled {}

#[derive(Debug, thiserror::Error)]
#[error("blocked bad port for `{0}`")]
pub(crate) struct UnsafePort(pub(crate) url::Url);

/// A cache-only Fetch request cannot be satisfied without network access.
#[derive(Debug, Clone, Copy)]
pub struct FetchCacheMiss;

impl std::fmt::Display for FetchCacheMiss {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("net::ERR_CACHE_MISS")
    }
}

impl std::error::Error for FetchCacheMiss {}

/// Recognizes cancellation through typed causes, including shared body errors.
pub fn is_fetch_cancelled(error: &anyhow::Error) -> bool {
    error.is::<FetchCancelled>()
        || error.chain().any(|cause| {
            cause.is::<FetchCancelled>()
                || cause
                    .downcast_ref::<curl::Error>()
                    .is_some_and(curl::Error::is_aborted_by_callback)
        })
}

pub(crate) fn browser_network_error_text(error: &anyhow::Error) -> &'static str {
    if is_fetch_cancelled(error) {
        return NET_ERR_ABORTED_ERROR_TEXT;
    }

    if error.is::<FetchCacheMiss>() {
        return "net::ERR_CACHE_MISS";
    }

    if error.is::<UnsafePort>() {
        return "net::ERR_UNSAFE_PORT";
    }

    let Some(error) = error.downcast_ref::<curl::Error>() else {
        return "net::ERR_FAILED";
    };
    if error.is_couldnt_resolve_host() {
        "net::ERR_NAME_NOT_RESOLVED"
    } else if error.is_couldnt_resolve_proxy() {
        "net::ERR_PROXY_CONNECTION_FAILED"
    } else if error.is_couldnt_connect() {
        "net::ERR_CONNECTION_REFUSED"
    } else if error.is_operation_timedout() {
        "net::ERR_TIMED_OUT"
    } else if error.is_recv_error() {
        "net::ERR_CONNECTION_RESET"
    } else if error.is_got_nothing() {
        "net::ERR_EMPTY_RESPONSE"
    } else if error.is_too_many_redirects() {
        "net::ERR_TOO_MANY_REDIRECTS"
    } else if error.is_peer_failed_verification()
        || error.is_ssl_cacert()
        || error.is_ssl_certproblem()
    {
        "net::ERR_CERT_AUTHORITY_INVALID"
    } else {
        "net::ERR_FAILED"
    }
}

/// A transfer known to be short, excluding explicit cancellation.
pub fn is_response_body_truncated(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<curl::Error>()
        .is_some_and(curl::Error::is_partial_file)
        && !is_fetch_cancelled(error)
}

/// Classify a failed body while the original headers and typed transport
/// error are still available, before sharing the cause with the parser.
pub fn response_body_error_text(
    error: &anyhow::Error,
    headers: &[(String, Vec<u8>)],
) -> &'static str {
    if is_response_body_truncated(error) {
        // curl reports the same partial-file error for both forms of HTTP/1 framing.
        if headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("transfer-encoding")
                && value
                    .split(|b| *b == b',')
                    .any(|token| token.trim_ascii().eq_ignore_ascii_case(b"chunked"))
        }) {
            return "net::ERR_INCOMPLETE_CHUNKED_ENCODING";
        }
        return "net::ERR_CONTENT_LENGTH_MISMATCH";
    }
    browser_network_error_text(error)
}

/// A failed HTTPS GET that can be retried after a server certificate decision.
pub fn tls_certificate_error_url(error: &anyhow::Error) -> Option<&url::Url> {
    let transport = error.downcast_ref::<curl::Error>()?;
    if !transport.is_peer_failed_verification() && !transport.is_ssl_cacert() {
        return None;
    }
    let request = error
        .downcast_ref::<crate::NetworkFetchFailureContext>()?
        .request_context()?;
    let url = request.current_url();
    (url.scheme() == "https" && request.request_method() == "GET").then_some(url)
}

pub fn ensure_http_status_success(
    request_url: &str,
    status: u16,
    allow_http_auth_challenge_status: bool,
) -> Result<()> {
    if (200..=299).contains(&status) {
        return Ok(());
    }

    if allow_http_auth_challenge_status && matches!(status, 401 | 407) {
        return Ok(());
    }

    let reason = StatusCode::from_u16(status)
        .ok()
        .and_then(|status| status.canonical_reason())
        .unwrap_or("Unknown");
    bail!("HTTP request `{request_url}` returned {} {reason}", status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_survives_context_without_matching_diagnostic_text() {
        for error in [
            anyhow::Error::new(FetchCancelled),
            anyhow::Error::new(FetchCancelled)
                .context("transport stopped")
                .context("failed to prepare page"),
            anyhow::anyhow!("inner detail").context(FetchCancelled),
            anyhow::Error::new(curl::Error::new(curl_sys::CURLE_ABORTED_BY_CALLBACK))
                .context("arbitrary diagnostic"),
        ] {
            assert!(is_fetch_cancelled(&error), "{error:#}");
            assert_eq!(
                browser_network_error_text(&error),
                NET_ERR_ABORTED_ERROR_TEXT
            );
        }
    }

    #[test]
    fn cancellation_words_cannot_change_a_non_cancelled_failure() {
        for message in ["net::ERR_ABORTED", "request cancelled", "Callback aborted"] {
            let error = anyhow::anyhow!(message).context("failed to fetch");
            assert!(!is_fetch_cancelled(&error));
            assert_eq!(browser_network_error_text(&error), "net::ERR_FAILED");

            let error =
                anyhow::Error::new(curl::Error::new(curl_sys::CURLE_RECV_ERROR)).context(message);
            assert!(!is_fetch_cancelled(&error));
            assert_eq!(
                browser_network_error_text(&error),
                "net::ERR_CONNECTION_RESET"
            );
        }
    }

    #[test]
    fn truncated_fixed_length_and_chunked_responses_have_distinct_errors() {
        let partial =
            anyhow::Error::new(curl::Error::new(curl_sys::CURLE_PARTIAL_FILE)).context("transfer");
        assert!(is_response_body_truncated(&partial));
        assert_eq!(
            response_body_error_text(&partial, &[("Content-Length".into(), b"20".to_vec())]),
            "net::ERR_CONTENT_LENGTH_MISMATCH"
        );
        assert_eq!(
            response_body_error_text(
                &partial,
                &[("Transfer-Encoding".into(), b"gzip, Chunked".to_vec())]
            ),
            "net::ERR_INCOMPLETE_CHUNKED_ENCODING"
        );
        // A cancellation can race with curl detecting a short body.
        let cancelled = partial.context(FetchCancelled);
        assert!(!is_response_body_truncated(&cancelled));
        assert_eq!(
            response_body_error_text(&cancelled, &[]),
            NET_ERR_ABORTED_ERROR_TEXT
        );
    }

    #[test]
    fn curl_receive_failure_maps_to_browser_connection_reset() {
        let error = anyhow::Error::new(curl::Error::new(curl_sys::CURLE_RECV_ERROR))
            .context("curl request failed");

        assert_eq!(
            browser_network_error_text(&error),
            "net::ERR_CONNECTION_RESET"
        );
    }
}
