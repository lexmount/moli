mod cache;
mod collectors;

use std::{
    ffi::{c_char, c_long},
    net::IpAddr,
    str,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use curl::easy::{Auth, Easy2, Handler, HttpVersion, List};
use moli_cookie_jar::{
    NetworkCookieRequestContext, SharedBrowserCookieStore, StoredCookieQueryReport,
    StoredCookieSetReport, same_site_urls,
};
use moli_curl::{HostResolveOverrides, ProxyScheme};
use moli_url::{is_potentially_trustworthy_url, same_origin};
use moli_url_policy::ensure_http_network_transport_url;
use tracing::debug;
use url::{Host, Url};

pub(crate) use self::cache::{
    CachedStreamingResponseLookup, cached_streaming_response_body_exceeds_response_limit,
    cached_streaming_response_needs_validation,
    create_streaming_cache_body_writer_for_response_parts, finish_streaming_cached_response,
    load_cached_streaming_response_lookup, merge_cached_not_modified_streaming_response_lookup,
    next_followed_redirect_url_from_parts, next_redirect_url_from_parts, remove_cached_response,
    request_cache_policy_for_url, response_headers_forbid_cache_storage,
    validation_headers_for_cached_streaming_response_lookup,
};
pub use self::cache::{
    clear_http_cache, clear_http_cache_for_origin, clear_http_cache_root,
    clear_http_cache_root_for_origin, http_cache_stats, trim_http_cache,
};
pub(crate) use self::collectors::{
    RawStreamingResponseCollector, RequestTransferMetrics, ResponseCollector, StreamingCachePlan,
    log_request_completion, transfer_metrics_from_easy,
};

use crate::{
    CookieHeaderPolicy, FetchConfig, NegotiatedHttpVersion, NetworkRequestExtraInfo, RedirectInfo,
    Request, RequestAuthScheme, RequestAuthTarget, ResponseHead, proxy::HttpProxyRoute,
};

const MAX_REDIRECTS: usize = 10;
// curl-sys in the pinned curl-rust fork does not yet export the string options
// added in libcurl 7.85.0. CURLoption values are stable public ABI values; keep
// these definitions adjacent to the only raw setopt call that needs them.
const CURL_OPTION_PROTOCOLS_STR: curl_sys::CURLoption = curl_sys::CURLOPTTYPE_OBJECTPOINT + 318;
const CURL_OPTION_REDIR_PROTOCOLS_STR: curl_sys::CURLoption =
    curl_sys::CURLOPTTYPE_OBJECTPOINT + 319;
const CURL_HTTP_PROTOCOL_ALLOWLIST: &[u8; 11] = b"http,https\0";
// Stable curl.h long option, absent from the pinned curl-sys Rust exports.
const CURL_OPTION_KEEP_SENDING_ON_ERROR: curl_sys::CURLoption = curl_sys::CURLOPTTYPE_LONG + 245;
// Leave enough of the default page deadline to settle a failed DCL-critical
// child request and continue parsing. Main navigations retain caller policy.
const DEFAULT_BROWSER_SUBRESOURCE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RequestHttpVersion {
    #[default]
    PreferHttp2,
    Http1Only,
}

#[derive(Debug)]
pub struct StreamingHtmlResponseStart {
    pub final_url: Url,
    pub status: u16,
    pub status_text: Option<String>,
    pub headers: Vec<(String, Vec<u8>)>,
    pub request_cookie_report: Option<StoredCookieQueryReport>,
    pub request_include_credentials: bool,
    pub cookie_set_reports: Vec<StoredCookieSetReport>,
    pub redirected: bool,
    pub redirect_chain: Vec<RedirectInfo>,
    pub from_cache: bool,
    pub cache_state: crate::ResponseCacheState,
    pub preload_state: crate::ResponsePreloadState,
    pub negotiated_http_version: Option<NegotiatedHttpVersion>,
    pub network_request_extra_info: Option<NetworkRequestExtraInfo>,
}

impl StreamingHtmlResponseStart {
    pub fn into_head(self) -> ResponseHead {
        ResponseHead {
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
            negotiated_http_version: self.negotiated_http_version,
        }
    }
}

pub use collectors::StreamingResponseCollector;

pub fn cookie_header_for_request(
    cookie_store: &SharedBrowserCookieStore,
    request_url: &Url,
    request_context: NetworkCookieRequestContext,
) -> Result<Option<String>> {
    let request_cookie_report =
        cookie_access_report_for_request(cookie_store, request_url, request_context)?;
    Ok(cookie_header_from_report(request_cookie_report.as_ref()))
}

pub(crate) fn cookie_access_report_for_request(
    cookie_store: &SharedBrowserCookieStore,
    request_url: &Url,
    request_context: NetworkCookieRequestContext,
) -> Result<Option<StoredCookieQueryReport>> {
    let mut cookie_store = cookie_store.lock()?;
    let report = cookie_store.cookie_access_report_for_request(request_url, request_context);
    Ok(
        (!report.included_cookies.is_empty() || !report.excluded_cookies.is_empty())
            .then_some(report),
    )
}

pub fn observe_cookie_access_report_for_request(
    cookie_store: &SharedBrowserCookieStore,
    request_url: &Url,
    request_context: NetworkCookieRequestContext,
) -> Result<Option<StoredCookieQueryReport>> {
    let mut cookie_store = cookie_store.lock()?;
    let report =
        cookie_store.observe_cookie_access_report_for_request(request_url, request_context);
    Ok(
        (!report.included_cookies.is_empty() || !report.excluded_cookies.is_empty())
            .then_some(report),
    )
}

pub(crate) fn cookie_header_from_report(
    report: Option<&StoredCookieQueryReport>,
) -> Option<String> {
    let report = report?;
    if report.included_cookies.is_empty() {
        return None;
    }
    Some(
        report
            .included_cookies
            .iter()
            .map(|entry| format!("{}={}", entry.cookie.name, entry.cookie.value))
            .collect::<Vec<_>>()
            .join("; "),
    )
}

#[cfg(any(test, feature = "test-support"))]
pub fn outgoing_request_headers(
    config: &FetchConfig,
    request: &Request,
    cookie_header: Option<&str>,
) -> Vec<(String, String)> {
    outgoing_request_headers_for_url(config, request, &request.url, cookie_header)
}

// String views used by observation and cache metadata are isomorphic byte
// projections. The transport itself keeps the encoded representation below.
pub(crate) fn outgoing_request_headers_for_url(
    config: &FetchConfig,
    request: &Request,
    request_url: &Url,
    cookie_header: Option<&str>,
) -> Vec<(String, String)> {
    // Cache/diagnostic previews can precede admission. Reuse its preparation
    // contract; admitted requests keep the borrowed, allocation-free path.
    let mut prepared = std::borrow::Cow::Borrowed(request);
    if !header_present(&request.request_headers, "accept") {
        prepared.to_mut().prepare_accept_header(config);
    }
    outgoing_request_header_bytes_for_url(config, &prepared, request_url, cookie_header)
        .to_byte_strings()
}

// Header emission and cache eligibility must select the same literal data,
// including host scope, credentials, empty values and explicit-header overrides.
fn literal_cookie_header_for_request<'a>(
    config: &'a FetchConfig,
    request: &'a Request,
    request_url: &Url,
) -> Option<&'a str> {
    request
        .additional_cookies()
        .or_else(|| config.additional_cookies_for_request(request, request_url))
        .filter(|value| !value.is_empty())
        .filter(|_| request.allows_credentials_for_url(request_url))
        .filter(|_| {
            !request
                .request_headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("cookie"))
                && !config
                    .default_request_headers()
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("cookie"))
        })
}

pub(crate) fn outgoing_request_header_bytes_for_url(
    config: &FetchConfig,
    request: &Request,
    request_url: &Url,
    cookie_header: Option<&str>,
) -> crate::RequestHeaders {
    let mut outgoing = crate::RequestHeaders::default();

    let additional = literal_cookie_header_for_request(config, request, request_url);
    let cookie_header = match (cookie_header, additional) {
        (Some(stored), Some(literal)) => {
            Some(std::borrow::Cow::Owned(format!("{stored}; {literal}")))
        }
        (Some(value), None) | (None, Some(value)) => Some(std::borrow::Cow::Borrowed(value)),
        (None, None) => None,
    };
    let cookie_header = cookie_header.as_deref();

    if let Some(cookie_header) = cookie_header {
        outgoing.push(("Cookie".to_owned(), cookie_header.as_bytes().to_vec()));
    }

    // Scope custom credentials to the transfer's initial origin. Preserve the
    // configured headers so returning to that origin can restore them.
    let initial_origin = same_origin(request.initial_url(), request_url);
    let send_authorization =
        initial_origin || request.allows_interception_authorization_for_url(request_url);
    let send_explicit_cookies = match request.cookie_header_policy() {
        CookieHeaderPolicy::PreferStore => cookie_header.is_none(),
        CookieHeaderPolicy::PreserveExplicit => initial_origin,
    };

    for (name, value) in config.default_request_headers() {
        if (!send_explicit_cookies && name.eq_ignore_ascii_case("cookie"))
            || (!initial_origin && name.eq_ignore_ascii_case("authorization"))
            || (name.eq_ignore_ascii_case("accept")
                && header_present(&request.request_headers, "accept"))
        {
            continue;
        }
        outgoing.push((name.clone(), value.as_bytes().to_vec()));
    }

    for (name, value) in request.request_headers.iter() {
        if (!send_explicit_cookies && name.eq_ignore_ascii_case("cookie"))
            || (!send_authorization && name.eq_ignore_ascii_case("authorization"))
        {
            continue;
        }
        outgoing.push((name.clone(), value.clone()));
    }

    // Cache modes affect intermediary caches as well as our local lookup.
    // Explicit request fields retain precedence, including empty values.
    match request.effective_cache_mode() {
        crate::RequestCacheMode::Validate => {
            if !header_present(&outgoing, "cache-control") {
                outgoing.push(("Cache-Control".to_owned(), b"max-age=0".to_vec()));
            }
        }
        crate::RequestCacheMode::Bypass | crate::RequestCacheMode::NoStore => {
            if !header_present(&outgoing, "pragma") {
                outgoing.push(("Pragma".to_owned(), b"no-cache".to_vec()));
            }
            if !header_present(&outgoing, "cache-control") {
                outgoing.push(("Cache-Control".to_owned(), b"no-cache".to_vec()));
            }
        }
        _ => {}
    }

    // Fetch selects identity whenever Range is present, even with an invalid
    // value. Explicit embedder encoding preferences still take precedence.
    if !header_present(&outgoing, "accept-encoding") {
        let value = if header_present(&outgoing, "range") {
            "identity".to_owned()
        } else {
            if request.compression_dictionary.is_some() {
                crate::content_coding::dictionary_accept_encoding()
            } else {
                crate::content_coding::default_accept_encoding()
            }
        };
        outgoing.push(("Accept-Encoding".to_owned(), value.into_bytes()));
    }
    if let Some(dictionary) = &request.compression_dictionary {
        crate::compression_dictionary::append_request_headers(&mut outgoing, dictionary);
    }

    if request.has_browser_identity_override() {
        append_encoded_header_if_missing(
            &mut outgoing,
            "User-Agent",
            request.browser_identity(config).user_agent().to_owned(),
        );
    }

    append_browser_navigation_headers(&mut outgoing, config, request, request_url);
    append_browser_subresource_headers(&mut outgoing, config, request, request_url);
    append_browser_storage_access_header(&mut outgoing, request, request_url);

    if let Some(origin) = request.origin_header_value(request_url, config.web_security_disabled()) {
        append_encoded_header_if_missing(&mut outgoing, "Origin", origin);
    }

    if !header_present(&outgoing, "referer")
        && let Some(referer) = request.referrer_header_value(request_url)
    {
        outgoing.push(("Referer".to_owned(), referer.into_bytes()));
    }

    if !header_present(&outgoing, "authorization")
        && let Some((username, password)) =
            request.preemptive_server_basic_auth_for_url(request_url)
    {
        // Basic auth is just a deterministic request header. Sending it
        // preemptively lets streaming transports avoid libcurl's intermediate
        // 401 retry body while Digest/NTLM/Negotiate stay on the buffered path.
        outgoing.push((
            "Authorization".to_owned(),
            format!("Basic {}", encode_basic_auth(username, password)).into_bytes(),
        ));
    }

    outgoing
}

pub(crate) fn network_request_extra_info_from_headers(
    config: &FetchConfig,
    request: &Request,
    outgoing_headers: &[(String, String)],
    cookie_report: Option<&StoredCookieQueryReport>,
) -> NetworkRequestExtraInfo {
    let mut headers = outgoing_headers.to_vec();
    append_header_if_missing(
        &mut headers,
        "User-Agent",
        request.browser_identity(config).user_agent().to_owned(),
    );
    NetworkRequestExtraInfo {
        headers,
        cookie_report: cookie_report.cloned().unwrap_or_default(),
    }
}

fn header_present<V>(headers: &[(String, V)], name: &str) -> bool {
    headers
        .iter()
        .any(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
}

fn header_utf8_byte_string(value: &str) -> String {
    crate::headers::decode_http_header_bytes(value.as_bytes()).into_owned()
}

fn append_header_if_missing(headers: &mut Vec<(String, String)>, name: &str, value: String) {
    if !header_present(headers, name) {
        headers.push((name.to_owned(), header_utf8_byte_string(&value)));
    }
}

fn append_encoded_header_if_missing(
    headers: &mut crate::RequestHeaders,
    name: &str,
    value: String,
) {
    if !header_present(headers, name) {
        headers.push((name.to_owned(), value.into_bytes()));
    }
}

fn append_browser_navigation_headers(
    outgoing: &mut crate::RequestHeaders,
    config: &FetchConfig,
    request: &Request,
    request_url: &Url,
) {
    if !request.is_navigation_request() || !matches!(request_url.scheme(), "http" | "https") {
        return;
    }

    append_encoded_header_if_missing(
        outgoing,
        "Accept-Language",
        request
            .browser_identity(config)
            .accept_language()
            .to_owned(),
    );
    append_encoded_header_if_missing(outgoing, "Upgrade-Insecure-Requests", "1".to_owned());
    append_fetch_metadata_headers(
        outgoing,
        request,
        request_url,
        "navigate",
        request.navigation_destination().as_str(),
    );

    if request.browser_navigation_kind() == crate::BrowserNavigationRequestKind::Reload {
        append_encoded_header_if_missing(outgoing, "Cache-Control", "max-age=0".to_owned());
    }

    append_browser_client_hints(outgoing, request.browser_identity(config));
}

fn append_browser_subresource_headers(
    outgoing: &mut crate::RequestHeaders,
    config: &FetchConfig,
    request: &Request,
    request_url: &Url,
) {
    if !matches!(request_url.scheme(), "http" | "https") {
        return;
    }
    let Some(metadata) = request.browser_request_metadata() else {
        if matches!(
            request.resource_type,
            crate::RequestResourceType::Script
                | crate::RequestResourceType::ParserBlockingScript
                | crate::RequestResourceType::ClassicAsyncOrDeferScript
                | crate::RequestResourceType::LatePreloadScript
        ) {
            append_encoded_header_if_missing(outgoing, "Accept", "*/*".to_owned());
            append_encoded_header_if_missing(
                outgoing,
                "Accept-Language",
                request
                    .browser_identity(config)
                    .accept_language()
                    .to_owned(),
            );
            append_fetch_metadata_headers(
                outgoing,
                request,
                request_url,
                request.request_mode.as_ref(),
                "script",
            );
            append_browser_client_hints(outgoing, request.browser_identity(config));
        }
        return;
    };

    append_encoded_header_if_missing(
        outgoing,
        "Accept-Language",
        request
            .browser_identity(config)
            .accept_language()
            .to_owned(),
    );
    let destination = metadata.fetch_destination();
    append_fetch_metadata_headers(
        outgoing,
        request,
        request_url,
        request.request_mode.as_ref(),
        destination,
    );
    append_browser_client_hints(outgoing, request.browser_identity(config));
}

// Fetch Metadata uses the current URL, including on every redirect hop.
// Loopback and localhost HTTP destinations are potentially trustworthy too.
fn append_fetch_metadata_headers(
    outgoing: &mut crate::RequestHeaders,
    request: &Request,
    request_url: &Url,
    mode: &str,
    destination: &str,
) {
    if !is_potentially_trustworthy_url(request_url) {
        return;
    }
    append_encoded_header_if_missing(outgoing, "Sec-Fetch-Mode", mode.to_owned());
    append_encoded_header_if_missing(outgoing, "Sec-Fetch-Dest", destination.to_owned());
    append_encoded_header_if_missing(
        outgoing,
        "Sec-Fetch-Site",
        request_sec_fetch_site(request, request_url),
    );
    if request.is_navigation_request()
        && request.is_top_level_navigation_request()
        && request.cookie_context.initiator_url.is_none()
    {
        append_encoded_header_if_missing(outgoing, "Sec-Fetch-User", "?1".to_owned());
    }
}

fn append_browser_client_hints(
    outgoing: &mut crate::RequestHeaders,
    identity: &moli_browser_profile::BrowserIdentityProfile,
) {
    let Some(sec_ch_ua) = identity.sec_ch_ua_value() else {
        return;
    };
    append_encoded_header_if_missing(outgoing, "Sec-CH-UA", sec_ch_ua);
    append_encoded_header_if_missing(
        outgoing,
        "Sec-CH-UA-Mobile",
        if identity.mobile() { "?1" } else { "?0" }.to_owned(),
    );
    append_encoded_header_if_missing(
        outgoing,
        "Sec-CH-UA-Platform",
        format!("\"{}\"", identity.platform()),
    );
}

fn append_browser_storage_access_header(
    outgoing: &mut crate::RequestHeaders,
    request: &Request,
    request_url: &Url,
) {
    if request.credentials_mode != crate::RequestCredentialsMode::Include
        || (!request.is_navigation_request() && request.browser_request_metadata().is_none())
        || !matches!(request_url.scheme(), "http" | "https")
        || !is_potentially_trustworthy_url(request_url)
    {
        return;
    }

    let Some(site_for_cookies) = request.cookie_context.browser_context.site_basis_url() else {
        return;
    };
    if same_site_urls(site_for_cookies, request_url, true) {
        return;
    }

    // Chromium reports `active` whenever a third-party, credentialed request
    // has unpartitioned cookie access, even when no cookie happens to match.
    // Moli does not currently expose a third-party-cookie blocking mode,
    // so its network cookie policy has the same effective state. If such a
    // blocker is added, this value must be derived from that policy instead.
    append_encoded_header_if_missing(outgoing, "Sec-Fetch-Storage-Access", "active".to_owned());
}

fn request_sec_fetch_site(request: &Request, request_url: &Url) -> String {
    if request.is_navigation_request() && request.cookie_context.initiator_url.is_none() {
        return "none".to_owned();
    }
    let Some(origin) = request.request_origin() else {
        return "none".to_owned();
    };
    let Ok(initiator_url) = Url::parse(origin.ascii_serialization()) else {
        return "cross-site".to_owned();
    };
    let urls = request.url_list(request_url);
    if !urls.has_cross_origin_url(origin) {
        "same-origin".to_owned()
    } else if urls.has_cross_site_url(&initiator_url) {
        "cross-site".to_owned()
    } else {
        "same-site".to_owned()
    }
}

pub(crate) fn configure_http_easy(
    easy: &mut Easy2<crate::runtime::FetchTransferHandler>,
    config: &FetchConfig,
    proxy_route: &HttpProxyRoute,
    request: &Request,
    request_url: &Url,
    cookie_header: Option<&str>,
    http_version: RequestHttpVersion,
    validation_headers: Option<Vec<(String, Vec<u8>)>>,
) -> Result<Vec<(String, String)>> {
    let outgoing_headers = configure_easy(
        easy,
        config,
        proxy_route,
        request,
        request_url,
        cookie_header,
        http_version,
        validation_headers,
    )?;
    let handler = easy.get_mut();
    handler.begin_dictionary_response(request, request_url);
    Ok(outgoing_headers)
}

pub(crate) fn configure_easy<H: Handler>(
    easy: &mut Easy2<H>,
    config: &FetchConfig,
    proxy_route: &HttpProxyRoute,
    request: &Request,
    request_url: &Url,
    cookie_header: Option<&str>,
    http_version: RequestHttpVersion,
    validation_headers: Option<Vec<(String, Vec<u8>)>>,
) -> Result<Vec<(String, String)>> {
    ensure_http_network_transport_url(request_url)?;
    if crate::should_request_be_blocked_due_to_bad_port(request_url) {
        bail!("blocked bad port for `{request_url}`");
    }
    if matches!(proxy_route, HttpProxyRoute::Direct) {
        enforce_request_target_address_policy(config, request_url)?;
    }
    configure_curl_http_protocol_allowlist(easy)?;
    easy.fresh_connect(request.new_connection_fetch)
        .context("failed to configure a fresh connection for a 421 retry")?;

    // Keep proxy CONNECT handshake headers out of the response callbacks so
    // the collector only processes real HTTP responses.
    let setopt_result = unsafe {
        curl_sys::curl_easy_setopt(
            easy.raw(),
            curl_sys::CURLOPT_SUPPRESS_CONNECT_HEADERS,
            1 as c_long,
        )
    };
    if setopt_result != curl_sys::CURLE_OK {
        return Err(curl::Error::new(setopt_result))
            .context("failed to suppress proxy CONNECT headers");
    }

    let request_timeout = request.effective_request_timeout(config);
    easy.timeout(request_timeout)
        .context("failed to set curl request timeout")?;
    easy.progress(true)
        .context("failed to enable curl progress callback")?;
    if let Some(connect_timeout) = effective_connect_timeout(config, request) {
        easy.connect_timeout(connect_timeout)
            .context("failed to set curl connect timeout")?;
    }

    let streaming_upload = request.upload_body.is_some();
    // Chromium's half-duplex fetch finishes the upload before settling even
    // when the server has already replied with a redirect or error status.
    let result = unsafe {
        curl_sys::curl_easy_setopt(
            easy.raw(),
            CURL_OPTION_KEEP_SENDING_ON_ERROR,
            c_long::from(streaming_upload),
        )
    };
    if result != curl_sys::CURLE_OK {
        return Err(curl::Error::new(result))
            .context("failed to configure early-response upload handling");
    }
    let curl_http_version = match (streaming_upload, http_version) {
        (true, _) => {
            anyhow::ensure!(
                request_url.scheme() == "https",
                "streaming request bodies require HTTP/2 over HTTPS"
            );
            HttpVersion::V2PriorKnowledge
        }
        (false, RequestHttpVersion::PreferHttp2) => HttpVersion::V2TLS,
        (false, RequestHttpVersion::Http1Only) => HttpVersion::V11,
    };
    if let Err(error) = easy.http_version(curl_http_version) {
        if streaming_upload {
            return Err(error).context("failed to require HTTP/2 for a streaming upload");
        }
        debug!(url = %request_url, ?http_version, "failed to configure HTTP version for request: {error}");
    }
    // Do not enable CURLOPT_PIPEWAIT here. Moli often discovers a burst
    // of same-origin script/modulepreload requests during parsing, and DCL can
    // depend on one of those scripts. Waiting for a pending HTTPS connection to
    // become multiplexable can put critical script fetches behind a slow TLS/H2
    // setup or slow stream. Let libcurl start eligible transfers immediately;
    // the runtime-level max-active / max-host caps still bound concurrency.
    if let Err(error) = easy.tcp_keepalive(true) {
        debug!(url = %request_url, "failed to enable TCP keepalive: {error}");
    }
    if let Some(max_connects) = config
        .http_max_total_connections()
        .or_else(|| config.effective_http_max_host_connections().map(u16::from))
        .filter(|value| *value > 0)
        && let Err(error) = easy.max_connects(u32::from(max_connects))
    {
        debug!(url = %request_url, "failed to configure curl max_connects: {error}");
    }

    easy.follow_location(false)
        .context("failed to disable curl redirect following")?;
    easy.accept_encoding("")
        .context("failed to enable curl response decompression")?;
    easy.http_content_decoding(false)
        .context("failed to configure response content decoding")?;
    if request_url.scheme() == "https" {
        // TLS client identities are Fetch credentials. Apply the credentials
        // policy for this redirect target before curl matches reusable connections.
        config.tls_config().configure_for_url(
            easy,
            request_url,
            request.allows_credentials_for_url(request_url),
        )?;
    }
    easy.useragent(request.browser_identity(config).user_agent())
        .context("failed to set curl user-agent")?;
    // Browser URL credentials are selected only after an eligible 401. Do
    // not let libcurl independently turn userinfo into a preemptive header.
    let mut transport_url = request_url.clone();
    if request.request_origin().is_some() {
        let _ = transport_url.set_username("");
        let _ = transport_url.set_password(None);
    }
    easy.url(transport_url.as_str())
        .with_context(|| anyhow!("failed to set curl request url to {}", request_url))?;

    if streaming_upload {
        anyhow::ensure!(
            !matches!(request.method.as_str(), "GET" | "HEAD"),
            "GET and HEAD requests cannot have streaming bodies"
        );
        easy.upload(true)
            .context("failed to configure streaming request upload")?;
        easy.custom_request(&request.method)
            .context("failed to configure streaming request method")?;
    } else {
        match request.method.as_str() {
            "GET" => easy.get(true).context("failed to configure GET request")?,
            "HEAD" => easy
                .nobody(true)
                .context("failed to configure HEAD request")?,
            "POST" => {}
            method => easy
                .custom_request(method)
                .with_context(|| anyhow!("failed to configure {method} request"))?,
        }
        if request_sends_body(request) {
            // With a size and no curl-owned POSTFIELDS buffer, libcurl reads
            // directly from the shared request snapshot and can rewind it on retry.
            easy.post(true)
                .context("failed to configure request upload")?;
            easy.post_field_size(request.body.as_ref().map_or(0, |body| body.len() as u64))
                .context("failed to set request body length")?;
        }
    }

    match proxy_route {
        HttpProxyRoute::Direct => easy
            .proxy("")
            .context("failed to disable the HTTP proxy for a direct request")?,
        HttpProxyRoute::Proxy(proxy) => {
            easy.proxy(proxy.curl_url())
                .with_context(|| anyhow!("failed to configure HTTP proxy `{}`", proxy.url()))?;
            if proxy.scheme() == ProxyScheme::Https {
                config.tls_config().configure_https_proxy(easy)?;
            }
            configure_proxy_headers(easy, config, request, proxy.scheme().uses_http_headers())?;
        }
    }
    // Proxy bypass has already been resolved into `proxy_route`. Keep curl
    // from re-evaluating environment `no_proxy` after that security decision.
    easy.noproxy("")
        .context("failed to disable curl HTTP no_proxy evaluation")?;
    if !config.http_host_resolve().is_empty() {
        let mut resolve = List::new();
        for entry in normalized_http_host_resolve_entries(config.http_host_resolve())? {
            resolve
                .append(&entry)
                .with_context(|| anyhow!("failed to build curl host resolve entry `{entry}`"))?;
        }
        easy.resolve(resolve)
            .context("failed to configure curl host resolve overrides")?;
    }

    let mut headers = List::new();
    let mut outgoing_headers =
        outgoing_request_header_bytes_for_url(config, request, request_url, cookie_header);
    // A 407 can come from a transparent proxy even when no explicit proxy
    // route is configured. In that case the connected endpoint receives the
    // challenge response as a normal request header. Explicit proxies use the
    // separate CURLOPT_PROXYHEADER path configured above.
    if matches!(proxy_route, HttpProxyRoute::Direct)
        && let Some(authorization) = proxy_header_authorization(request)
        && !header_present(&outgoing_headers, "proxy-authorization")
    {
        outgoing_headers.push(("Proxy-Authorization".to_owned(), authorization.into_bytes()));
    }
    if let Some(web_bot_auth) = config.web_bot_auth() {
        let mut signed_headers = outgoing_headers.to_byte_strings();
        web_bot_auth
            .append_request_headers(&mut signed_headers, &request.method, request_url)
            .with_context(|| anyhow!("failed to sign web bot auth request for {request_url}"))?;
        outgoing_headers = crate::RequestHeaders::from_byte_strings(&signed_headers)?;
    }

    let mut has_content_type_header = false;
    if streaming_upload {
        suppress_curl_generated_header(&mut headers, "Expect")
            .context("failed to suppress curl streaming upload expectation")?;
    }
    for (name, value) in outgoing_headers.iter() {
        has_content_type_header |= name.eq_ignore_ascii_case("content-type");
        append_curl_request_header(&mut headers, name, value)
            .context("failed to build request header")?;
    }
    if let Some(validation_headers) = validation_headers {
        // Preserve cached response validator bytes in the conditional request.
        let validation_headers = crate::RequestHeaders::from_bytes(validation_headers);
        for (name, value) in validation_headers.iter() {
            has_content_type_header |= name.eq_ignore_ascii_case("content-type");
            append_curl_request_header(&mut headers, name, value)
                .context("failed to build cache validation request header")?;
        }
    }
    if !has_content_type_header {
        // BodyInit and caller headers determine whether Content-Type is present.
        // Suppress libcurl's upload default when neither supplies one.
        suppress_curl_generated_header(&mut headers, "Content-Type")
            .context("failed to suppress curl default content-type")?;
    }

    if let Some(auth) = request.transport_auth_for_url(request_url)
        && request.auth_requires_buffered_transport()
    {
        let mut methods = Auth::new();
        match auth.scheme {
            RequestAuthScheme::Basic => {
                methods.basic(true);
            }
            RequestAuthScheme::Digest => {
                methods.digest(true);
            }
            RequestAuthScheme::Negotiate => {
                methods.gssnegotiate(true);
            }
            RequestAuthScheme::Ntlm => {
                methods.ntlm(true);
            }
        }
        match auth.target {
            RequestAuthTarget::Server => {
                easy.username(&auth.username)
                    .context("failed to set server auth username")?;
                easy.password(&auth.password)
                    .context("failed to set server auth password")?;
                easy.http_auth(&methods)
                    .context("failed to configure server auth scheme")?;
            }
            RequestAuthTarget::Proxy => {
                easy.proxy_username(&auth.username)
                    .context("failed to set proxy auth username")?;
                easy.proxy_password(&auth.password)
                    .context("failed to set proxy auth password")?;
                easy.proxy_auth(&methods)
                    .context("failed to configure proxy auth scheme")?;
            }
            RequestAuthTarget::ProxyHeader => {}
        }
    }

    easy.http_headers(headers)
        .context("failed to attach curl request headers")?;
    Ok(outgoing_headers.to_byte_strings())
}

pub(crate) fn request_sends_body(request: &Request) -> bool {
    match request.method.as_str() {
        "GET" | "HEAD" => false,
        // Fetch sends Content-Length: 0 for a bodyless POST or PUT.
        "POST" | "PUT" => true,
        _ => request.body.is_some(),
    }
}

fn append_curl_request_header(headers: &mut List, name: &str, value: &[u8]) -> Result<()> {
    let mut line = name.as_bytes().to_vec();
    if value.is_empty() {
        // CURLOPT_HTTPHEADER interprets `Name:` as header removal.
        // `Name;` is libcurl's syntax for sending an explicit empty value.
        line.push(b';');
    } else {
        line.extend_from_slice(b": ");
        line.extend_from_slice(value);
    }
    headers.append_bytes(&line)?;
    Ok(())
}

fn suppress_curl_generated_header(headers: &mut List, name: &str) -> Result<()> {
    headers.append(&format!("{name}:"))?;
    Ok(())
}

fn configure_proxy_headers<H: Handler>(
    easy: &mut Easy2<H>,
    config: &FetchConfig,
    request: &Request,
    proxy_uses_http_headers: bool,
) -> Result<()> {
    let explicit_proxy_header_auth = proxy_header_authorization(request);
    if !proxy_uses_http_headers {
        if config.proxy_bearer_token().is_some() || explicit_proxy_header_auth.is_some() {
            bail!("Proxy-Authorization headers require an HTTP(S) proxy");
        }
        return Ok(());
    }

    easy.separate_proxy_headers(true)
        .context("failed to separate proxy headers from origin request headers")?;
    let authorization = config
        .proxy_bearer_token()
        .map(|token| format!("Bearer {token}"))
        .or(explicit_proxy_header_auth);
    if let Some(authorization) = authorization {
        let mut headers = List::new();
        headers
            .append(&format!("Proxy-Authorization: {authorization}"))
            .context("failed to build proxy authorization header")?;
        easy.proxy_headers(headers)
            .context("failed to configure HTTP proxy headers")?;
    }
    Ok(())
}

fn proxy_header_authorization(request: &Request) -> Option<String> {
    request
        .auth()
        .filter(|auth| auth.target == RequestAuthTarget::ProxyHeader)
        .map(|auth| {
            format!(
                "Basic {}",
                encode_basic_auth(&auth.username, &auth.password)
            )
        })
}

fn enforce_request_target_address_policy(config: &FetchConfig, request_url: &Url) -> Result<()> {
    if !config.block_private_networks() && config.block_cidrs().is_empty() {
        return Ok(());
    }

    let Some(host) = request_url.host() else {
        return Ok(());
    };
    let host_text = request_url
        .host_str()
        .expect("a parsed URL host must have text");
    let port = request_url
        .port_or_known_default()
        .ok_or_else(|| anyhow!("could not determine port for request url `{request_url}`"))?;

    let policy = config.network_address_policy();
    if let Some(addresses) =
        resolve_host_resolve_override_ips(config.http_host_resolve(), host_text, port)?
    {
        return policy.check_addresses(&addresses, request_url.as_str());
    }

    match host {
        Host::Ipv4(address) => policy.check_address(IpAddr::V4(address), request_url.as_str()),
        Host::Ipv6(address) => policy.check_address(IpAddr::V6(address), request_url.as_str()),
        Host::Domain(_) => Ok(()),
    }
}

pub(crate) fn resolve_host_resolve_override_ips(
    entries: &[String],
    host: &str,
    port: u16,
) -> Result<Option<Vec<IpAddr>>> {
    Ok(HostResolveOverrides::parse(entries)?
        .addresses_for(host, port)
        .map(<[IpAddr]>::to_vec))
}

pub(crate) fn normalized_http_host_resolve_entries(entries: &[String]) -> Result<Vec<String>> {
    Ok(HostResolveOverrides::parse(entries)?.normalized_entries())
}

fn configure_curl_http_protocol_allowlist<H: Handler>(easy: &mut Easy2<H>) -> Result<()> {
    for (option, description) in [
        (CURL_OPTION_PROTOCOLS_STR, "request protocols"),
        (CURL_OPTION_REDIR_PROTOCOLS_STR, "redirect protocols"),
    ] {
        let setopt_result = unsafe {
            curl_sys::curl_easy_setopt(
                easy.raw(),
                option,
                CURL_HTTP_PROTOCOL_ALLOWLIST.as_ptr().cast::<c_char>(),
            )
        };
        if setopt_result != curl_sys::CURLE_OK {
            return Err(curl::Error::new(setopt_result))
                .with_context(|| format!("failed to restrict curl {description} to HTTP(S)"));
        }
    }
    Ok(())
}

fn encode_basic_auth(username: &str, password: &str) -> String {
    const BASE64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let input = format!("{username}:{password}");
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let word = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(BASE64[((word >> 18) & 0x3f) as usize] as char);
        out.push(BASE64[((word >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            BASE64[((word >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64[(word & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn effective_connect_timeout(config: &FetchConfig, request: &Request) -> Option<Duration> {
    config
        .http_connect_timeout_ms()
        .map(Duration::from_millis)
        .or_else(|| {
            (!request.is_top_level_navigation_request())
                .then_some(DEFAULT_BROWSER_SUBRESOURCE_CONNECT_TIMEOUT)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BrowserRequestMetadata, RequestMode};

    fn url(value: &str) -> Url {
        Url::parse(value).expect("valid URL")
    }

    fn header_value(headers: &[(String, String)], name: &str) -> Option<String> {
        headers
            .iter()
            .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.clone())
    }

    #[test]
    fn ordered_language_preferences_survive_user_agent_changes() {
        let mut config = FetchConfig::default();
        config
            .set_languages(vec!["zh-CN".to_owned(), "en-US".to_owned()])
            .unwrap();
        config.set_user_agent("Moli/Test-UA");
        assert!(config.set_languages(Vec::new()).is_err());
        assert!(config.default_request_headers().is_empty());
        assert_eq!(config.browser_identity().languages(), ["zh-CN", "en-US"]);
        assert_eq!(
            config.accept_language(),
            "zh-CN,zh;q=0.9,en-US;q=0.8,en;q=0.7"
        );
    }

    #[test]
    fn language_setting_and_default_headers_keep_browser_requests_in_sync() {
        let request = Request::get("https://example.test/").unwrap();
        let assert_language = |config: &FetchConfig, expected: &str| {
            let headers = outgoing_request_headers_for_url(config, &request, &request.url, None);
            let languages: Vec<_> = headers
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case("accept-language"))
                .map(|(_, value)| value.as_str())
                .collect();
            assert_eq!(languages, [expected]);
            assert_eq!(config.accept_language(), expected);
            assert_eq!(config.browser_identity().language(), expected);
        };

        let mut config = FetchConfig::default();
        config.push_default_request_header("aCcEpT-LaNgUaGe", "en-US");
        config.set_accept_language("zh-CN");
        assert_language(&config, "zh-CN");
        assert_eq!(config.default_request_headers()[0].1, "zh-CN");

        let mut config = FetchConfig::default();
        config.set_accept_language("zh-CN");
        assert!(config.default_request_headers().is_empty());

        config.push_default_request_header("X-Test", "1");
        assert_language(&config, "zh-CN");
        config.set_default_request_headers(vec![("X-Test".into(), "2".into())]);
        assert_language(&config, "zh-CN");

        config.set_default_request_headers(vec![("Accept-Language".into(), "fr-CA".into())]);
        assert_language(&config, "fr-CA");
        config.set_default_request_headers(Vec::new());
        assert_eq!(
            config.accept_language(),
            moli_browser_profile::DEFAULT_ACCEPT_LANGUAGE
        );
        assert_eq!(config.browser_identity().language(), "en-US");
    }

    struct ProtocolAllowlistHandler;

    impl Handler for ProtocolAllowlistHandler {}

    #[test]
    fn script_headers_use_request_identity_with_or_without_browser_metadata() {
        let config = FetchConfig::default();
        let overridden = std::sync::Arc::new(
            moli_browser_profile::BrowserIdentityProfile::from_devtools_override(
                config.browser_identity(),
                "OverrideBrowser/1",
                Some("fr-FR".to_owned()),
                None,
                None,
            ),
        );
        for resource_type in [
            crate::RequestResourceType::Script,
            crate::RequestResourceType::ParserBlockingScript,
            crate::RequestResourceType::ClassicAsyncOrDeferScript,
            crate::RequestResourceType::LatePreloadScript,
        ] {
            for metadata in [false, true] {
                for override_identity in [false, true] {
                    let mut request =
                        Request::new("GET", "https://app.test/script.js", None, Vec::new())
                            .unwrap()
                            .with_resource_type(resource_type);
                    if metadata {
                        request =
                            request.with_browser_request_metadata(BrowserRequestMetadata::Script);
                    }
                    if override_identity {
                        request = request.with_browser_identity(overridden.clone());
                    }
                    for target in [&request.url, &url("https://cdn.test/redirected.js")] {
                        let headers =
                            outgoing_request_headers_for_url(&config, &request, target, None);
                        assert_eq!(
                            header_value(&headers, "Accept-Language").as_deref(),
                            Some(if override_identity {
                                "fr-FR"
                            } else {
                                config.browser_identity().accept_language()
                            }),
                            "{resource_type:?} metadata={metadata} override={override_identity} target={target}"
                        );
                        if override_identity {
                            assert_eq!(
                                header_value(&headers, "User-Agent").as_deref(),
                                Some("OverrideBrowser/1")
                            );
                            for name in ["Sec-CH-UA", "Sec-CH-UA-Mobile", "Sec-CH-UA-Platform"] {
                                assert_eq!(header_value(&headers, name), None, "{name}");
                            }
                        } else {
                            assert_eq!(
                                header_value(&headers, "Sec-CH-UA"),
                                config.browser_identity().sec_ch_ua_value()
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn curl_string_protocol_allowlist_rejects_file_transfer() {
        let mut easy = Easy2::new(ProtocolAllowlistHandler);
        configure_curl_http_protocol_allowlist(&mut easy)
            .expect("libcurl should accept the string protocol allowlist options");
        easy.url("file:///moli-policy-must-not-open")
            .expect("file URL should parse as a curl URL");

        let error = easy
            .perform()
            .expect_err("the curl backstop must reject a file transfer");
        assert_eq!(error.code(), curl_sys::CURLE_UNSUPPORTED_PROTOCOL);
    }

    fn redirect(from_url: &Url, to_url: &Url) -> RedirectInfo {
        RedirectInfo {
            source: crate::RedirectSource::Network,
            from_url: from_url.clone(),
            to_url: to_url.clone(),
            status: 302,
            headers: Vec::new(),
            network_extra_info_available: true,
            request_extra_info: None,
            dispatched_request: None,
            response_extra_info: None,
            redirect_has_extra_info: true,
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            from_cache: false,
            negotiated_http_version: None,
        }
    }

    #[test]
    fn curl_explicit_cookie_headers_are_scoped_to_the_initial_origin() {
        let initial_url = url("https://example.test/start");
        let mut config = FetchConfig::default();
        config.push_default_request_header("cOoKiE", "config=secret");
        config.push_default_request_header("X-Config", "retained");
        let original = Request::new(
            "GET",
            initial_url.as_str(),
            None,
            vec![
                ("Cookie".to_owned(), "request=secret".to_owned()),
                ("COOKIE".to_owned(), "duplicate=secret".to_owned()),
                ("X-Request".to_owned(), "retained".to_owned()),
            ],
        )
        .unwrap()
        .with_cookie_header_policy(CookieHeaderPolicy::PreserveExplicit);

        for (target, allowed) in [
            ("https://EXAMPLE.test:443/final", true),
            ("https://other.test/final", false),
            ("https://sub.example.test/final", false),
            ("https://example.test:444/final", false),
            ("http://example.test:443/final", false),
            ("http://example.test/final", false),
        ] {
            let target_url = url(target);
            let mut followed = original.clone();
            followed
                .follow_redirect(redirect(&initial_url, &target_url))
                .unwrap();
            // The runtime retains request.url, while caller-owned redirect
            // loops update it. Both must scope headers to the initial URL.
            for request in [&original, &followed] {
                let headers = outgoing_request_headers_for_url(
                    &config,
                    request,
                    &target_url,
                    Some("target=stored"),
                );
                let cookies = headers
                    .iter()
                    .filter(|(name, _)| name.eq_ignore_ascii_case("cookie"))
                    .map(|(_, value)| value.as_str())
                    .collect::<Vec<_>>();
                assert_eq!(
                    cookies,
                    if allowed {
                        vec![
                            "target=stored",
                            "config=secret",
                            "request=secret",
                            "duplicate=secret",
                        ]
                    } else {
                        vec!["target=stored"]
                    },
                    "{target}"
                );
                assert_eq!(
                    header_value(&headers, "x-config").as_deref(),
                    Some("retained")
                );
                assert_eq!(
                    header_value(&headers, "x-request").as_deref(),
                    Some("retained")
                );
            }
        }
    }

    #[test]
    fn curl_cookie_headers_restore_only_when_returning_to_the_initial_origin() {
        let mut request = Request::new(
            "GET",
            "https://initial.test/start",
            None,
            vec![("Cookie".to_owned(), "intercepted=once".to_owned())],
        )
        .unwrap()
        .with_cookie_header_policy(CookieHeaderPolicy::PreserveExplicit)
        .with_redirect_headers(Some(
            vec![("Cookie".to_owned(), "manual=secret".to_owned())].into(),
        ))
        .with_additional_cookies(Some("literal=suppressed".to_owned()));
        let config = FetchConfig::default();
        for (target, expected) in [
            ("https://other.test/middle", None),
            ("https://other.test/final", None),
            ("https://initial.test/returned", Some("manual=secret")),
        ] {
            request
                .follow_redirect(redirect(&request.url, &url(target)))
                .unwrap();
            let headers = outgoing_request_headers_for_url(&config, &request, &request.url, None);
            assert_eq!(
                header_value(&headers, "cookie").as_deref(),
                expected,
                "{target}"
            );
        }
    }

    #[test]
    fn curl_literal_and_store_cookies_remain_independent_of_header_redirect_scope() {
        let target_url = url("http://other.test/final");
        for literal_in_config in [false, true] {
            let mut config = FetchConfig::default();
            let mut request = Request::get("https://initial.test/start")
                .unwrap()
                .with_cookie_header_policy(CookieHeaderPolicy::PreserveExplicit);
            if literal_in_config {
                config.set_additional_cookies(Some("literal=retained".to_owned()));
                config.bind_additional_cookie_scope(&request);
            } else {
                request = request.with_additional_cookies(Some("literal=retained".to_owned()));
            }
            let headers = outgoing_request_headers_for_url(
                &config,
                &request,
                &target_url,
                Some("target=stored"),
            );
            assert_eq!(
                header_value(&headers, "cookie").as_deref(),
                Some("target=stored; literal=retained")
            );
        }
    }

    #[test]
    fn default_connect_timeout_only_bounds_subresources() {
        let config = FetchConfig::default();
        let navigation = Request::get("https://example.test/").unwrap();
        let subresource =
            Request::new("GET", "https://example.test/script.js", None, Vec::new()).unwrap();

        assert_eq!(effective_connect_timeout(&config, &navigation), None);
        assert_eq!(
            effective_connect_timeout(&config, &subresource),
            Some(Duration::from_secs(10))
        );
    }

    #[test]
    fn explicit_connect_timeout_overrides_navigation_and_subresource_defaults() {
        let mut config = FetchConfig::default();
        config.set_connect_timeout_ms(Some(1_234));
        let navigation = Request::get("https://example.test/").unwrap();
        let subresource =
            Request::new("GET", "https://example.test/script.js", None, Vec::new()).unwrap();

        assert_eq!(
            effective_connect_timeout(&config, &navigation),
            Some(Duration::from_millis(1_234))
        );
        assert_eq!(
            effective_connect_timeout(&config, &subresource),
            Some(Duration::from_millis(1_234))
        );
    }

    #[test]
    fn disabled_web_security_preserves_renderer_resource_and_form_origins() {
        let mut config = FetchConfig::default();
        config.set_web_security_disabled(true);
        let origin = moli_url::WebOrigin::from_url(&url("https://page.test/"));
        for metadata in [
            BrowserRequestMetadata::Style,
            BrowserRequestMetadata::Image,
            BrowserRequestMetadata::Font,
            BrowserRequestMetadata::SharedWorker,
            BrowserRequestMetadata::ServiceWorker,
            BrowserRequestMetadata::Fetch,
            BrowserRequestMetadata::Xhr,
            BrowserRequestMetadata::EventSource,
            BrowserRequestMetadata::Manifest,
            BrowserRequestMetadata::Audio,
            BrowserRequestMetadata::Video,
        ] {
            let request = Request::new("GET", "https://resource.test/item", None, Vec::new())
                .unwrap()
                .with_request_origin(origin.clone())
                .with_request_mode(RequestMode::Cors)
                .with_browser_request_metadata(metadata);
            let headers = outgoing_request_headers_for_url(&config, &request, &request.url, None);
            let expected = (!matches!(
                metadata,
                BrowserRequestMetadata::Fetch
                    | BrowserRequestMetadata::Xhr
                    | BrowserRequestMetadata::EventSource
                    | BrowserRequestMetadata::Manifest
                    | BrowserRequestMetadata::Audio
                    | BrowserRequestMetadata::Video
            ))
            .then_some("https://page.test");
            assert_eq!(
                header_value(&headers, "origin").as_deref(),
                expected,
                "{metadata:?}"
            );
        }
        let request = Request::new("POST", "https://resource.test/form", None, Vec::new())
            .unwrap()
            .with_request_origin(origin)
            .with_request_mode(crate::RequestMode::Navigate)
            .with_top_level_navigation_cookie_context();
        let headers = outgoing_request_headers_for_url(&config, &request, &request.url, None);
        assert_eq!(
            header_value(&headers, "origin").as_deref(),
            Some("https://page.test")
        );
    }

    #[test]
    fn disabled_web_security_makes_resource_origin_opaque_on_cross_origin_redirect() {
        let source = url("https://page.test/style.css");
        for disabled in [false, true] {
            let mut config = FetchConfig::default();
            config.set_web_security_disabled(disabled);
            for (target, expected) in [
                (source.join("other.css").unwrap(), Some("https://page.test")),
                (
                    url("https://other.test/style.css"),
                    Some(if disabled {
                        "null"
                    } else {
                        "https://page.test"
                    }),
                ),
            ] {
                let mut request = Request::new("GET", source.as_str(), None, Vec::new())
                    .unwrap()
                    .with_request_origin(moli_url::WebOrigin::from_url(&source))
                    .with_request_mode(RequestMode::Cors)
                    .with_browser_request_metadata(BrowserRequestMetadata::Style);
                request
                    .follow_redirect_with_web_security(redirect(&source, &target), disabled)
                    .unwrap();
                let headers = outgoing_request_headers_for_url(&config, &request, &target, None);
                assert_eq!(header_value(&headers, "origin").as_deref(), expected);
            }
        }
    }

    #[test]
    fn form_redirects_keep_the_selected_origin_independent_of_referrer_policy() {
        let source = url("https://page.test/form");
        let first = url("https://other.test/submit");
        for disabled in [false, true] {
            let mut config = FetchConfig::default();
            config.set_web_security_disabled(disabled);
            for (policy, response_policy) in [
                ("no-referrer", "unsafe-url"),
                ("same-origin", "unsafe-url"),
                ("origin", "unsafe-url"),
                ("origin", "no-referrer"),
            ] {
                for status in [302, 307, 308] {
                    for target in [first.join("received").unwrap(), source.clone()] {
                        let mut request = Request::new("POST", first.as_str(), None, Vec::new())
                            .unwrap()
                            .with_request_origin(moli_url::WebOrigin::from_url(&source))
                            .with_request_mode(crate::RequestMode::Navigate)
                            .with_top_level_navigation_cookie_context()
                            .with_initiator_url(&source)
                            .with_subresource_request_metadata(crate::SubresourceRequestMetadata {
                                document_referrer_policy: Some(policy.to_owned()),
                                ..Default::default()
                            });
                        let expected = if policy == "origin" {
                            "https://page.test"
                        } else {
                            "null"
                        };
                        let headers =
                            outgoing_request_headers_for_url(&config, &request, &first, None);
                        assert_eq!(header_value(&headers, "origin").as_deref(), Some(expected));
                        let mut hop = redirect(&first, &target);
                        hop.status = status;
                        hop.headers.push((
                            "Referrer-Policy".to_owned(),
                            response_policy.as_bytes().to_vec(),
                        ));
                        request
                            .follow_redirect_with_web_security(hop, disabled)
                            .unwrap();
                        for headers in [
                            outgoing_request_headers_for_url(&config, &request, &target, None),
                            request
                                .interception_request_headers_with_web_security(disabled)
                                .to_byte_strings(),
                        ] {
                            assert_eq!(
                                header_value(&headers, "origin").as_deref(),
                                (status != 302).then_some(if target == source {
                                    "null"
                                } else {
                                    expected
                                }),
                                "{policy}, {response_policy}, {status}, {target}, disabled={disabled}"
                            );
                        }
                        assert_eq!(
                            request.request_origin().unwrap().ascii_serialization(),
                            "https://page.test"
                        );
                        if policy != "origin" || response_policy == "no-referrer" {
                            assert!(request.referrer_header_value(&target).is_none());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn form_origin_applies_referrer_policy_in_network_and_interception_headers() {
        let source = url("https://page.test/form");
        let origin = moli_url::WebOrigin::from_url(&source);
        // Expected Origin for a same-origin, cross-origin, and downgraded POST.
        let cases = [
            ("no-referrer", ["null", "null", "null"]),
            ("same-origin", ["https://page.test", "null", "null"]),
            (
                "strict-origin",
                ["https://page.test", "https://page.test", "null"],
            ),
            (
                "strict-origin-when-cross-origin",
                ["https://page.test", "https://page.test", "null"],
            ),
            (
                "no-referrer-when-downgrade",
                ["https://page.test", "https://page.test", "null"],
            ),
            ("origin", ["https://page.test"; 3]),
            ("origin-when-cross-origin", ["https://page.test"; 3]),
            ("unsafe-url", ["https://page.test"; 3]),
        ];
        for disabled in [false, true] {
            let mut config = FetchConfig::default();
            config.set_web_security_disabled(disabled);
            for (policy, expected) in cases {
                for (target, expected) in [
                    ("https://page.test/submit", expected[0]),
                    ("https://other.test/submit", expected[1]),
                    ("http://other.test/submit", expected[2]),
                ] {
                    let request = Request::new("POST", target, None, Vec::new())
                        .unwrap()
                        .with_request_origin(origin.clone())
                        .with_request_mode(crate::RequestMode::Navigate)
                        .with_top_level_navigation_cookie_context()
                        .with_initiator_url(&source)
                        .with_subresource_request_metadata(crate::SubresourceRequestMetadata {
                            document_referrer_policy: Some(policy.to_owned()),
                            ..Default::default()
                        });
                    for headers in [
                        outgoing_request_headers_for_url(&config, &request, &request.url, None),
                        request
                            .interception_request_headers_with_web_security(disabled)
                            .to_byte_strings(),
                    ] {
                        assert_eq!(
                            header_value(&headers, "origin").as_deref(),
                            Some(expected),
                            "{policy}, {target}, disabled={disabled}"
                        );
                    }
                }
            }
        }
        // CORS explicitly shares the source origin, regardless of referrer policy.
        let request = Request::new("POST", "https://other.test/submit", None, Vec::new())
            .unwrap()
            .with_request_origin(origin)
            .with_request_mode(RequestMode::Cors)
            .with_subresource_request_metadata(crate::SubresourceRequestMetadata {
                referrer_policy: Some("no-referrer".to_owned()),
                ..Default::default()
            });
        assert_eq!(
            request.origin_header_value(&request.url, false).as_deref(),
            Some("https://page.test")
        );
    }

    #[test]
    fn fetch_post_origin_is_independent_of_referrer_policy() {
        let source = url("https://page.test/page");
        for disabled in [false, true] {
            let mut config = FetchConfig::default();
            config.set_web_security_disabled(disabled);
            for mode in [
                RequestMode::Cors,
                RequestMode::NoCors,
                RequestMode::SameOrigin,
            ] {
                for (policy, referrer) in [
                    ("no-referrer", None),
                    ("same-origin", Some("https://page.test/page")),
                    ("origin", Some("https://page.test/")),
                ] {
                    let request =
                        Request::new("POST", "https://page.test/submit", None, Vec::new())
                            .unwrap()
                            .with_request_origin((&source).into())
                            .with_initiator_url(&source)
                            .with_browser_request_metadata(BrowserRequestMetadata::Fetch)
                            .with_request_mode(mode)
                            .with_subresource_request_metadata(crate::SubresourceRequestMetadata {
                                document_referrer_policy: Some(policy.to_owned()),
                                ..Default::default()
                            });
                    let headers =
                        outgoing_request_headers_for_url(&config, &request, &request.url, None);
                    assert_eq!(header_value(&headers, "referer").as_deref(), referrer);
                    for headers in [
                        headers,
                        request
                            .interception_request_headers_with_web_security(disabled)
                            .to_byte_strings(),
                    ] {
                        assert_eq!(
                            header_value(&headers, "origin").as_deref(),
                            (!disabled).then_some("https://page.test"),
                            "{mode:?}, {policy}, disabled={disabled}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn browser_subresource_origin_header_is_method_mode_and_origin_aware() {
        struct Case {
            name: &'static str,
            method: &'static str,
            mode: RequestMode,
            initiator: Option<&'static str>,
            request_url: &'static str,
            expected: Option<&'static str>,
        }

        let cases = [
            Case {
                name: "same-origin CORS GET",
                method: "GET",
                mode: RequestMode::Cors,
                initiator: Some("https://app.test/page"),
                request_url: "https://app.test/data",
                expected: None,
            },
            Case {
                name: "same-origin CORS HEAD",
                method: "HEAD",
                mode: RequestMode::Cors,
                initiator: Some("https://app.test/page"),
                request_url: "https://app.test/data",
                expected: None,
            },
            Case {
                name: "same-origin CORS POST",
                method: "POST",
                mode: RequestMode::Cors,
                initiator: Some("https://app.test/page"),
                request_url: "https://app.test/data",
                expected: Some("https://app.test"),
            },
            Case {
                name: "cross-origin CORS GET",
                method: "GET",
                mode: RequestMode::Cors,
                initiator: Some("https://app.test/page"),
                request_url: "https://api.test/data",
                expected: Some("https://app.test"),
            },
            Case {
                name: "cross-origin CORS HEAD",
                method: "HEAD",
                mode: RequestMode::Cors,
                initiator: Some("https://app.test/page"),
                request_url: "https://api.test/data",
                expected: Some("https://app.test"),
            },
            Case {
                name: "cross-origin no-CORS GET",
                method: "GET",
                mode: RequestMode::NoCors,
                initiator: Some("https://app.test/page"),
                request_url: "https://api.test/data",
                expected: None,
            },
            Case {
                name: "same-origin no-CORS POST",
                method: "POST",
                mode: RequestMode::NoCors,
                initiator: Some("https://app.test/page"),
                request_url: "https://app.test/beacon",
                expected: Some("https://app.test"),
            },
            Case {
                name: "opaque initiator POST",
                method: "POST",
                mode: RequestMode::Cors,
                initiator: Some("data:text/html,opaque"),
                request_url: "https://api.test/data",
                expected: Some("null"),
            },
            Case {
                name: "missing initiator POST",
                method: "POST",
                mode: RequestMode::Cors,
                initiator: None,
                request_url: "https://api.test/data",
                expected: Some("null"),
            },
        ];

        let config = FetchConfig::default();
        for case in cases {
            let request_url = url(case.request_url);
            let mut request = Request::new(case.method, case.request_url, None, Vec::new())
                .unwrap()
                .with_request_origin(moli_url::WebOrigin::Opaque)
                .with_request_mode(case.mode)
                .with_browser_request_metadata(BrowserRequestMetadata::Fetch);
            if let Some(initiator) = case.initiator {
                request = request
                    .with_initiator_url(&url(initiator))
                    .with_request_origin(moli_url::WebOrigin::from_url(&url(initiator)));
            }

            let headers = outgoing_request_headers_for_url(&config, &request, &request_url, None);
            assert_eq!(
                header_value(&headers, "origin").as_deref(),
                case.expected,
                "{}",
                case.name
            );
        }
    }

    #[test]
    fn explicit_origin_header_is_preserved() {
        let config = FetchConfig::default();
        let request_url = url("https://app.test/data");
        let request = Request::new(
            "POST",
            request_url.as_str(),
            None,
            vec![("oRiGiN".to_owned(), "https://explicit.test".to_owned())],
        )
        .unwrap()
        .with_initiator_url(&url("https://app.test/page"))
        .with_request_origin(moli_url::WebOrigin::from_url(&url("https://app.test/page")))
        .with_browser_request_metadata(BrowserRequestMetadata::Xhr);

        let headers = outgoing_request_headers_for_url(&config, &request, &request_url, None);
        assert_eq!(
            headers
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case("origin"))
                .map(|(_, value)| value.as_str())
                .collect::<Vec<_>>(),
            vec!["https://explicit.test"]
        );
    }

    #[test]
    fn opaque_request_origin_is_cross_origin_without_hiding_referrer_url() {
        let config = FetchConfig::default();
        let request_url = url("https://app.test/data");
        let request = Request::new("GET", request_url.as_str(), None, Vec::new())
            .unwrap()
            .with_initiator_url(&url("https://app.test/sandboxed-frame"))
            .with_request_origin(moli_url::WebOrigin::Opaque)
            .with_browser_request_metadata(BrowserRequestMetadata::Fetch);

        let headers = outgoing_request_headers_for_url(&config, &request, &request_url, None);

        assert_eq!(header_value(&headers, "origin").as_deref(), Some("null"));
        assert_eq!(
            header_value(&headers, "sec-fetch-site").as_deref(),
            Some("cross-site")
        );
        assert_eq!(
            header_value(&headers, "referer").as_deref(),
            Some("https://app.test/sandboxed-frame")
        );
    }

    #[test]
    fn post_navigation_without_an_initiator_serializes_opaque_origin() {
        let config = FetchConfig::default();
        let request_url = url("https://app.test/submit");
        let request = Request::new("POST", request_url.as_str(), None, Vec::new())
            .unwrap()
            .with_request_origin(moli_url::WebOrigin::Opaque)
            .with_request_mode(crate::RequestMode::Navigate)
            .with_top_level_navigation_cookie_context();

        let headers = outgoing_request_headers_for_url(&config, &request, &request_url, None);
        assert_eq!(header_value(&headers, "origin").as_deref(), Some("null"));
        assert_eq!(
            header_value(&headers, "sec-fetch-site").as_deref(),
            Some("none")
        );
    }

    #[test]
    fn browser_subresource_origin_uses_redirect_target_url() {
        for scheme in ["http", "https"] {
            let config = FetchConfig::default();
            let initiator_url = url(&format!("{scheme}://app.test/page"));
            let original_url = url(&format!("{scheme}://app.test/redirect"));
            let redirected_url = url(&format!("{scheme}://api.test/data"));
            let request = Request::new("GET", original_url.as_str(), None, Vec::new())
                .unwrap()
                .with_initiator_url(&initiator_url)
                .with_request_origin(moli_url::WebOrigin::from_url(&initiator_url))
                .with_browser_request_metadata(BrowserRequestMetadata::Fetch);
            let redirect_chain = vec![redirect(&original_url, &redirected_url)];
            let request = request.with_redirect_chain(redirect_chain);

            let headers =
                outgoing_request_headers_for_url(&config, &request, &redirected_url, None);

            assert_eq!(
                header_value(&headers, "origin"),
                Some(format!("{scheme}://app.test"))
            );
            assert_eq!(
                header_value(&headers, "sec-fetch-site"),
                (scheme == "https").then(|| "cross-site".to_owned())
            );
            if scheme == "http" {
                assert!(
                    headers
                        .iter()
                        .all(|(name, _)| { !name.to_ascii_lowercase().starts_with("sec-fetch-") })
                );
            }
        }
    }

    #[test]
    fn browser_subresource_origin_uses_blob_initiator_tuple_origin() {
        let config = FetchConfig::default();
        let initiator_url = url("blob:https://flights.ctrip.com/1");
        let request_url = url("https://m.ctrip.com/restapi/soa2/20589/SaveTraceInfo");
        let request = Request::new(
            "POST",
            request_url.as_str(),
            Some(String::new()),
            Vec::new(),
        )
        .unwrap()
        .with_initiator_url(&initiator_url)
        .with_request_origin(moli_url::WebOrigin::from_url(&initiator_url))
        .with_browser_request_metadata(BrowserRequestMetadata::Xhr);

        let headers = outgoing_request_headers_for_url(&config, &request, &request_url, None);

        assert_eq!(
            header_value(&headers, "origin"),
            Some("https://flights.ctrip.com".to_owned())
        );
        assert_eq!(
            header_value(&headers, "sec-fetch-site"),
            Some("same-site".to_owned())
        );
    }

    #[test]
    fn browser_subresource_origin_serializes_null_after_cross_site_redirect() {
        for scheme in ["http", "https"] {
            let config = FetchConfig::default();
            let initiator_url = url(&format!("{scheme}://app.test/page"));
            let original_url = url(&format!("{scheme}://api.test/redirect"));
            let redirected_url = url(&format!("{scheme}://app.test/data"));
            let request = Request::new("GET", original_url.as_str(), None, Vec::new())
                .unwrap()
                .with_initiator_url(&initiator_url)
                .with_request_origin(moli_url::WebOrigin::from_url(&initiator_url))
                .with_browser_request_metadata(BrowserRequestMetadata::Fetch);
            let redirect_chain = vec![redirect(&original_url, &redirected_url)];
            let request = request.with_redirect_chain(redirect_chain);

            let headers =
                outgoing_request_headers_for_url(&config, &request, &redirected_url, None);

            assert_eq!(header_value(&headers, "origin"), Some("null".to_owned()));
            assert_eq!(
                header_value(&headers, "sec-fetch-site"),
                (scheme == "https").then(|| "cross-site".to_owned())
            );
            if scheme == "http" {
                assert!(
                    headers
                        .iter()
                        .all(|(name, _)| { !name.to_ascii_lowercase().starts_with("sec-fetch-") })
                );
            }
        }
    }

    #[test]
    fn browser_subresource_origin_serializes_null_after_same_site_redirect_chain() {
        for scheme in ["http", "https"] {
            let config = FetchConfig::default();
            let initiator_url = url(&format!("{scheme}://app.test:8000/page"));
            let original_url = url(&format!("{scheme}://app.test:8000/redirect"));
            let intermediate_url = url(&format!("{scheme}://app.test:8001/redirect"));
            let final_url = url(&format!("{scheme}://app.test:8000/data"));
            let request = Request::new("GET", original_url.as_str(), None, Vec::new())
                .unwrap()
                .with_initiator_url(&initiator_url)
                .with_request_origin(moli_url::WebOrigin::from_url(&initiator_url))
                .with_browser_request_metadata(BrowserRequestMetadata::Fetch);
            let redirect_chain = vec![
                redirect(&original_url, &intermediate_url),
                redirect(&intermediate_url, &final_url),
            ];
            let request = request.with_redirect_chain(redirect_chain);

            let headers = outgoing_request_headers_for_url(&config, &request, &final_url, None);

            assert_eq!(header_value(&headers, "origin"), Some("null".to_owned()));
            assert_eq!(
                header_value(&headers, "sec-fetch-site"),
                (scheme == "https").then(|| "same-site".to_owned())
            );
            if scheme == "http" {
                assert!(
                    headers
                        .iter()
                        .all(|(name, _)| { !name.to_ascii_lowercase().starts_with("sec-fetch-") })
                );
            }
        }
    }

    #[test]
    fn browser_subresource_origin_serializes_null_after_cross_site_redirect_chain_returns_to_origin()
     {
        for scheme in ["http", "https"] {
            let config = FetchConfig::default();
            let initiator_url = url(&format!("{scheme}://app.test/page"));
            let original_url = url(&format!("{scheme}://app.test/redirect"));
            let cross_site_url = url(&format!("{scheme}://cross.test/redirect"));
            let final_url = url(&format!("{scheme}://app.test/data"));
            let request = Request::new("GET", original_url.as_str(), None, Vec::new())
                .unwrap()
                .with_initiator_url(&initiator_url)
                .with_request_origin(moli_url::WebOrigin::from_url(&initiator_url))
                .with_browser_request_metadata(BrowserRequestMetadata::Fetch);
            let redirect_chain = vec![
                redirect(&original_url, &cross_site_url),
                redirect(&cross_site_url, &final_url),
            ];
            let request = request.with_redirect_chain(redirect_chain);

            let headers = outgoing_request_headers_for_url(&config, &request, &final_url, None);

            assert_eq!(header_value(&headers, "origin"), Some("null".to_owned()));
            assert_eq!(
                header_value(&headers, "sec-fetch-site"),
                (scheme == "https").then(|| "cross-site".to_owned())
            );
            if scheme == "http" {
                assert!(
                    headers
                        .iter()
                        .all(|(name, _)| { !name.to_ascii_lowercase().starts_with("sec-fetch-") })
                );
            }
        }
    }

    #[test]
    fn browser_subresource_origin_serializes_null_after_cross_site_redirect_chain_stays_cross_site()
    {
        for scheme in ["http", "https"] {
            let config = FetchConfig::default();
            let initiator_url = url(&format!("{scheme}://app.test/page"));
            let original_url = url(&format!("{scheme}://app.test/redirect"));
            let cross_site_redirect_url = url(&format!("{scheme}://cross.test/redirect"));
            let final_url = url(&format!("{scheme}://api.test/data"));
            let request = Request::new("GET", original_url.as_str(), None, Vec::new())
                .unwrap()
                .with_initiator_url(&initiator_url)
                .with_request_origin(moli_url::WebOrigin::from_url(&initiator_url))
                .with_browser_request_metadata(BrowserRequestMetadata::Fetch);
            let redirect_chain = vec![
                redirect(&original_url, &cross_site_redirect_url),
                redirect(&cross_site_redirect_url, &final_url),
            ];
            let request = request.with_redirect_chain(redirect_chain);

            let headers = outgoing_request_headers_for_url(&config, &request, &final_url, None);

            assert_eq!(header_value(&headers, "origin"), Some("null".to_owned()));
            assert_eq!(
                header_value(&headers, "sec-fetch-site"),
                (scheme == "https").then(|| "cross-site".to_owned())
            );
            if scheme == "http" {
                assert!(
                    headers
                        .iter()
                        .all(|(name, _)| { !name.to_ascii_lowercase().starts_with("sec-fetch-") })
                );
            }
        }
    }

    #[test]
    fn origin_header_does_not_require_browser_metadata() {
        let config = FetchConfig::default();
        let initiator = url("https://app.test/page");
        for (method, target, mode, expected) in [
            (
                "GET",
                "https://cdn.test/script.js",
                RequestMode::Cors,
                Some("https://app.test"),
            ),
            (
                "HEAD",
                "https://cdn.test/script.js",
                RequestMode::Cors,
                Some("https://app.test"),
            ),
            ("GET", "https://app.test/script.js", RequestMode::Cors, None),
            (
                "GET",
                "https://cdn.test/script.js",
                RequestMode::NoCors,
                None,
            ),
            (
                "POST",
                "https://app.test/data",
                RequestMode::NoCors,
                Some("https://app.test"),
            ),
        ] {
            let request = Request::new(method, target, None, Vec::new())
                .unwrap()
                .with_initiator_url(&initiator)
                .with_request_origin(moli_url::WebOrigin::from_url(&initiator))
                .with_request_mode(mode);
            assert_eq!(request.browser_request_metadata(), None);
            let headers = outgoing_request_headers_for_url(&config, &request, &request.url, None);
            assert_eq!(
                header_value(&headers, "origin").as_deref(),
                expected,
                "{method} {target} {mode:?}"
            );
        }
    }

    #[test]
    fn browser_subresource_sec_fetch_mode_uses_request_mode() {
        let config = FetchConfig::default();
        let request_url = url("https://app.test/assets/script.js");
        let request = Request::new("GET", request_url.as_str(), None, Vec::new())
            .unwrap()
            .with_request_mode(RequestMode::NoCors)
            .with_initiator_url(&url("https://app.test/page"))
            .with_request_origin(moli_url::WebOrigin::from_url(&url("https://app.test/page")))
            .with_browser_request_metadata(BrowserRequestMetadata::Fetch);

        let headers = outgoing_request_headers_for_url(&config, &request, &request_url, None);

        assert_eq!(
            header_value(&headers, "sec-fetch-mode"),
            Some("no-cors".to_owned())
        );
    }

    #[test]
    fn subframe_navigation_uses_document_headers_without_top_level_activation() {
        let config = FetchConfig::default();
        let request_url = url("https://frame.test/challenge");
        let request = Request::new("GET", request_url.as_str(), None, Vec::new())
            .unwrap()
            .with_initiator_url(&url("https://page.test/"))
            .with_request_origin(moli_url::WebOrigin::from_url(&url("https://page.test/")))
            .with_request_mode(crate::RequestMode::Navigate)
            .with_subframe_context(true)
            .with_subframe_navigation_cookie_context();

        let headers = outgoing_request_headers_for_url(&config, &request, &request_url, None);

        assert_eq!(
            header_value(&headers, "sec-fetch-mode").as_deref(),
            Some("navigate")
        );
        assert_eq!(
            header_value(&headers, "sec-fetch-dest").as_deref(),
            Some("iframe")
        );
        assert_eq!(
            header_value(&headers, "sec-fetch-site").as_deref(),
            Some("cross-site")
        );
        assert_eq!(header_value(&headers, "sec-fetch-user"), None);
        assert_eq!(
            header_value(&headers, "sec-fetch-storage-access").as_deref(),
            Some("active")
        );
        assert!(header_value(&headers, "accept").is_some());
        assert!(header_value(&headers, "sec-ch-ua").is_some());
    }

    #[test]
    fn http_host_resolve_entries_are_normalized_before_curl_configuration() {
        let entries = normalized_http_host_resolve_entries(&[
            " localhost:80: 1.1.1.1 , [2001:db8::1] ".to_owned(),
            " [2001:db8::2]:443: 192.0.2.1 ".to_owned(),
        ])
        .unwrap();

        assert_eq!(
            entries,
            vec![
                "localhost:80:1.1.1.1,[2001:db8::1]".to_owned(),
                "[2001:db8::2]:443:192.0.2.1".to_owned()
            ]
        );
    }

    #[test]
    fn http_host_resolve_rejects_curl_prefix_syntax() {
        for entry in [
            "+example.test:443:93.184.216.34",
            "-example.test:443",
            "-example.test:443:93.184.216.34",
        ] {
            let error = normalized_http_host_resolve_entries(&[entry.to_owned()]).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("does not support `+` or `-` prefixes"),
                "{error:#}"
            );
        }
    }

    #[test]
    fn configured_proxy_bearer_token_is_not_an_origin_header() {
        let mut config = FetchConfig::default();
        config.set_proxy_options(
            Some("http://proxy.test:8080".to_owned()),
            Some("secret".to_owned()),
        );
        let request = Request::get("http://example.test/").unwrap();

        let headers = outgoing_request_headers_for_url(&config, &request, &request.url, None);

        assert!(!header_present(&headers, "proxy-authorization"));
    }

    #[test]
    fn third_party_credentialed_request_reports_active_storage_access() {
        let config = FetchConfig::default();
        let request_url = url("https://frame.test/challenge-response");
        let request = Request::new("POST", request_url.as_str(), None, Vec::new())
            .unwrap()
            .with_initiator_url(&url("https://frame.test/challenge"))
            .with_request_origin(moli_url::WebOrigin::from_url(&url(
                "https://frame.test/challenge",
            )))
            .with_site_for_cookies_url(&url("https://page.test/"))
            .with_browser_request_metadata(BrowserRequestMetadata::Fetch)
            .with_credentials_mode(crate::RequestCredentialsMode::Include)
            .with_request_mode(crate::RequestMode::Cors);

        let headers = outgoing_request_headers_for_url(&config, &request, &request_url, None);

        assert_eq!(
            header_value(&headers, "sec-fetch-site").as_deref(),
            Some("same-origin")
        );
        assert_eq!(
            header_value(&headers, "sec-fetch-storage-access").as_deref(),
            Some("active")
        );
    }

    #[test]
    fn third_party_same_origin_credentials_mode_omits_storage_access() {
        let config = FetchConfig::default();
        let request_url = url("https://frame.test/challenge-response");
        let request = Request::new("POST", request_url.as_str(), None, Vec::new())
            .unwrap()
            .with_initiator_url(&url("https://frame.test/challenge"))
            .with_request_origin(moli_url::WebOrigin::from_url(&url(
                "https://frame.test/challenge",
            )))
            .with_site_for_cookies_url(&url("https://page.test/"))
            .with_browser_request_metadata(BrowserRequestMetadata::Xhr)
            .with_credentials_mode(crate::RequestCredentialsMode::SameOrigin)
            .with_request_mode(crate::RequestMode::Cors);

        let headers = outgoing_request_headers_for_url(&config, &request, &request_url, None);

        assert_eq!(
            header_value(&headers, "sec-fetch-site").as_deref(),
            Some("same-origin")
        );
        assert_eq!(header_value(&headers, "sec-fetch-storage-access"), None);
    }

    #[test]
    fn untrustworthy_request_omits_storage_access() {
        let config = FetchConfig::default();
        let request_url = url("http://frame.test/challenge-response");
        let request = Request::new("POST", request_url.as_str(), None, Vec::new())
            .unwrap()
            .with_initiator_url(&url("http://frame.test/challenge"))
            .with_request_origin(moli_url::WebOrigin::from_url(&url(
                "http://frame.test/challenge",
            )))
            .with_site_for_cookies_url(&url("http://page.test/"))
            .with_browser_request_metadata(BrowserRequestMetadata::Xhr)
            .with_credentials_mode(crate::RequestCredentialsMode::Include);

        let headers = outgoing_request_headers_for_url(&config, &request, &request_url, None);

        assert_eq!(header_value(&headers, "sec-fetch-storage-access"), None);
    }
}
