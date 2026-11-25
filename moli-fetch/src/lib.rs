//! Fetch transport primitives for Moli.
//!
//! This crate provides fetch configuration, request/response models, async HTTP
//! execution, authorized file streaming, and cookie-aware helper utilities
//! used by higher-level browser code.

#[cfg(feature = "tls-observation")]
mod tls_observation;
#[cfg(feature = "tls-observation")]
pub use tls_observation::TlsConnectionInfo;
mod auth_retry;
mod blocking;
mod cancellation;
mod clear_site_data;
mod client;
mod client_hints;
mod compression_dictionary;
mod config;
mod connection_timing;
mod content_coding;
mod content_decoding;
mod cors;
mod cross_origin_resource_policy;
mod dns;
mod error;
mod fetch_url_list;
mod file_loader;
mod headers;
mod http_authentication;
mod navigation_https;
mod network_fetch_result;
mod proxy;
mod proxy_connect;
mod referrer_policy;
mod request;
mod request_body;
mod request_policy;
mod response;
mod response_effects;
mod runtime;
mod streaming_response;
#[cfg(test)]
mod tests;
#[cfg(feature = "tls-certificate-exceptions")]
mod tls_exceptions;
mod upload;
mod upload_body;
mod url_pattern;

pub use auth_retry::AuthRetryBudget;
#[cfg(any(test, feature = "test-support"))]
pub use blocking::{
    StreamingHtmlResponseStart, StreamingResponseCollector, outgoing_request_headers,
};
pub use blocking::{
    clear_http_cache, clear_http_cache_for_origin, clear_http_cache_root,
    clear_http_cache_root_for_origin, cookie_header_for_request, http_cache_stats,
    observe_cookie_access_report_for_request, trim_http_cache,
};
pub use cancellation::{
    FetchCancelHandle, FetchResponseBodySizes, FetchResponseTiming, ServiceWorkerRouterSource,
    ServiceWorkerRouterTiming,
};
pub use client::{FetchClient, FetchClientHandle};
pub use compression_dictionary::cache_vary_header_names;
pub use config::FetchConfig;
pub use connection_timing::{FetchConnectionTiming, FetchCurlTiming};
pub use content_coding::resource_timing_content_encoding;
pub use cors::{validate_cors_response_chain, validate_cors_response_for_origin};
pub use cross_origin_resource_policy::CrossOriginResourcePolicy;
pub use error::{
    FetchCacheMiss, FetchCancelled, NET_ERR_ABORTED_ERROR_TEXT, ensure_http_status_success,
    is_fetch_cancelled, tls_certificate_error_url,
};
pub use fetch_url_list::FetchUrlList;
pub use headers::{
    DefaultAcceptKind, cors_unsafe_request_header_names, default_accept_header,
    encode_redirect_location, identity_encoded_content_length, is_cors_safelisted_method,
    is_cors_safelisted_request_content_type, is_cors_safelisted_request_header,
    is_cors_safelisted_request_range, is_cors_unsafe_request_header_byte,
    is_forbidden_request_header_name, is_forbidden_request_header_override_value,
    is_forbidden_response_header_name, is_no_cors_safelisted_request_header,
    split_http_header_list,
};
pub use moli_cookie_jar::SharedBrowserCookieStore as SharedCookieStore;
pub use moli_curl::websocket::CurlWebSocketConnector;
pub use moli_curl::{CurlTlsConfig, DnsOverHttps, EchMode};
pub use moli_fetch_types::{FetchPriorityHint, FetchResponseMetadata, FetchResponseType};
pub use moli_header_field::HeaderFields as RequestHeaders;
pub use moli_header_field::HeaderFields as ResponseHeaders;
pub use moli_header_field::{
    decode_header_value, deserialize_headers, header_value_from_byte_string,
    headers_from_byte_strings, headers_to_byte_strings,
};
pub use moli_http_cache::HttpCacheStore;
pub use moli_url_policy::{LocalFileNavigationAccess, LocalFilePolicy};
pub use moli_web_bot_auth::{WebBotAuthProfile, WebBotAuthSigner};
pub use moli_webtransport::Connector as WebTransportConnector;
pub use network_fetch_result::{
    NetworkExchangeObservation, NetworkFetchFailureContext, NetworkFetchFailureRequestContext,
    NetworkFetchResult, NetworkObservationJournal, NetworkRequestObservation,
    NetworkResponseObservation,
};
pub use referrer_policy::{
    DEFAULT_REFERRER_POLICY, effective_referrer_policy, normalize_referrer_policy,
    origin_referrer_url, referrer_header_value, referrer_value,
    response_referrer_policy_from_headers, sanitized_referrer_url,
};
pub use request::{
    BrowserNavigationRequestKind, BrowserRequestMetadata, CookieHeaderPolicy,
    NavigationRequestDestination, NetworkObservationMode, Request, RequestAuth, RequestAuthScheme,
    RequestAuthTarget, RequestCacheMode, RequestCredentialsMode, RequestHeaderOverride,
    RequestLoadMetadata, RequestMode, RequestOverrides, RequestPriorityHints, RequestRedirectCheck,
    RequestRedirectHandling, RequestRedirectMode, RequestRedirectPolicy, RequestResourceType,
    ResourceLoadPriority, ScriptFetchRequestMetadata, ScriptFetchSchedulerPriority,
    SubresourceRequestMetadata,
};
pub use request_body::{RequestBody, UploadSource};
mod mixed_content;
pub use mixed_content::RequestMixedContentPolicy;
pub use request_policy::{is_bad_port, should_request_be_blocked_due_to_bad_port};
pub use response::{
    DispatchedRequest, InternalRedirectKind, MaterializedResponseBody, NegotiatedHttpVersion,
    NetworkConnectionInfo, NetworkRequestExtraInfo, NetworkResponseExtraInfo,
    NetworkResponseMetadata, NetworkResponseTiming, PreloadResponseFilter, RawResponse,
    RedirectInfo, RedirectSource, ResourceRenderBlockingTiming, Response, ResponseBody,
    ResponseCacheState, ResponseHead, ResponsePreloadState,
};
pub use response_effects::InterceptedResponseKind;
pub use runtime::PendingStreamingRawResponse;
pub use runtime::{FetchRuntimeIdentity, FetchRuntimeJoinReport, FetchRuntimeJoinStatus};
pub use streaming_response::{StreamingHtmlResponse, StreamingRawResponse};
pub use upload::{UploadEvent, UploadObserver, UploadReport};
pub use upload_body::{UploadBody, UploadBodyError, UploadBodySender};
pub use url_pattern::url_pattern_matches;
