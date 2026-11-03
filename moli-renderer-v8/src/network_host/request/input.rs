use super::super::headers::{HeadersGuard, headers_list};
use super::*;
use crate::native_bridge::WindowEnvironmentSettings;
use crate::webidl;
use moli_fetch::{FetchPriorityHint, RequestCredentialsMode, RequestMode, RequestRedirectMode};
use moli_url::WebOrigin;
use moli_webapi::fetch_request::{RequestCacheWebIdl, RequestCredentialsModeWebIdl};
use moli_webidl::WebIdlEnum;
use url::Url;

pub(super) fn normalize_fetch_request_method(method: &str) -> Result<String, webidl::WebIdlError> {
    normalize_request_method(method).map_err(|error| {
        webidl::WebIdlError::custom_message(match error {
            RequestMethodError::InvalidToken => "Request method is not a valid HTTP token",
            RequestMethodError::Forbidden => "Request method is forbidden",
        })
    })
}

#[derive(Debug)]
pub(in crate::network_host) enum RequestMethodError {
    InvalidToken,
    Forbidden,
}

pub(in crate::network_host) fn normalize_request_method(
    method: &str,
) -> Result<String, RequestMethodError> {
    if method.is_empty()
        || !method.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
    {
        return Err(RequestMethodError::InvalidToken);
    }
    let normalized = method.to_ascii_uppercase();
    if matches!(normalized.as_str(), "CONNECT" | "TRACE" | "TRACK") {
        return Err(RequestMethodError::Forbidden);
    }
    if matches!(
        normalized.as_str(),
        "DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT"
    ) {
        Ok(normalized)
    } else {
        Ok(method.to_owned())
    }
}

pub(super) fn request_method_allows_body(method: &str) -> bool {
    !matches!(method, "GET" | "HEAD")
}

pub(super) fn request_headers_guard_for_mode(mode: &str) -> HeadersGuard {
    if mode == "no-cors" {
        HeadersGuard::RequestNoCors
    } else {
        HeadersGuard::Request
    }
}

/// Standard RequestInfo paths retain the native Request or converted URL.
/// The boxed snapshot is confined to the existing request-like object extension.
pub(crate) enum RequestInfo<'s> {
    Native(v8::Local<'s, v8::Object>),
    Url(String),
    Legacy(Box<RequestInputSnapshot>),
}

impl<'s> webidl::WebIdlConverter<'s> for RequestInfo<'s> {
    type Options = ();
    fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        value: v8::Local<'s, v8::Value>,
        context: webidl::Context,
        _: &(),
    ) -> Result<Self, webidl::WebIdlError> {
        if let Ok(object) = v8::Local::<v8::Object>::try_from(value) {
            if is_branded_request_object(scope, object) {
                return Ok(Self::Native(object));
            }
            if let Some(snapshot) = legacy_request_snapshot(scope, object)? {
                return Ok(Self::Legacy(Box::new(snapshot)));
            }
        }
        webidl::convert::<webidl::UsvString>(scope, value, context).map(|value| Self::Url(value.0))
    }
}

/// Keep native URL authority through constructor and fetch preparation.
/// The request-like compatibility extension still uses ordinary URL validation.
pub(crate) enum RequestInputUrl {
    Native(String),
    Converted(String),
}

impl RequestInputUrl {
    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Native(url) | Self::Converted(url) => url,
        }
    }

    pub(crate) fn validate_credentials(&self, parsed: &Url) -> Result<(), webidl::WebIdlError> {
        match self {
            Self::Native(_) => Ok(()),
            Self::Converted(_) => validate_request_url_credentials(parsed),
        }
    }

    pub(super) fn constructor_url(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: Option<crate::document_runtime::DomHandle>,
        base_url: Option<Url>,
    ) -> Result<String, webidl::WebIdlError> {
        match self {
            Self::Native(url) => Ok(url.clone()),
            Self::Converted(url) => {
                let resolved = try_resolve_request_constructor_url_for_scope(
                    scope,
                    url,
                    child_handle,
                    base_url,
                )
                .map_err(|_| {
                    webidl::WebIdlError::custom_message(
                        "Failed to construct 'Request': invalid URL",
                    )
                })?;
                if let Ok(parsed) = Url::parse(&resolved) {
                    validate_request_url_credentials(&parsed)?;
                }
                Ok(resolved)
            }
        }
    }
}

impl<'s> RequestInfo<'s> {
    pub(crate) fn materialize(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<(RequestInputSnapshot, Option<v8::Local<'s, v8::Object>>), webidl::WebIdlError>
    {
        match self {
            Self::Url(url) => Ok((RequestInputSnapshot::from_url(url), None)),
            Self::Legacy(snapshot) => Ok((*snapshot, None)),
            Self::Native(source) => Ok((
                request_input_snapshot_from_private_slots(scope, source)?,
                Some(source),
            )),
        }
    }
}

pub(crate) struct RequestInputSnapshot {
    pub url: RequestInputUrl,
    pub blob_url_entry: Option<CapturedBlobUrl>,
    pub is_history_navigation: bool,
    pub is_reload_navigation: bool,
    pub method: String,
    pub mode: RequestMode,
    pub cache: RequestCacheWebIdl,
    pub credentials: RequestCredentialsMode,
    pub redirect: RequestRedirectMode,
    pub referrer: String,
    pub referrer_policy: String,
    pub integrity: String,
    pub keepalive: bool,
    pub priority: Option<FetchPriorityHint>,
    pub duplex: String,
    pub body: Option<moli_fetch::RequestBody>,
    pub body_unusable: bool,
    pub headers: Vec<(String, String)>,
    pub signal: Option<v8::Global<v8::Object>>,
}

impl RequestInputSnapshot {
    fn from_url(url: String) -> Self {
        Self {
            url: RequestInputUrl::Converted(url),
            blob_url_entry: None,
            is_history_navigation: false,
            is_reload_navigation: false,
            method: "GET".to_owned(),
            mode: RequestMode::Cors,
            cache: RequestCacheWebIdl::default(),
            credentials: RequestCredentialsMode::SameOrigin,
            redirect: RequestRedirectMode::Follow,
            referrer: "about:client".to_owned(),
            referrer_policy: String::new(),
            integrity: String::new(),
            keepalive: false,
            priority: None,
            duplex: "half".to_owned(),
            body: None,
            body_unusable: false,
            headers: Vec::new(),
            signal: None,
        }
    }
}

pub(crate) fn mark_request_input_body_used_for_fetch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Result<bool, FetchArgumentError> {
    if !is_branded_request_object(scope, object) {
        return Ok(false);
    }
    if request_body_unusable(scope, object) {
        return Err(request_body_already_used_error().into());
    }
    let has_body = request_slot_value(scope, object, REQUEST_BODY_SLOT)
        .is_some_and(|body| !body.is_null_or_undefined());
    if has_body {
        let locked = body_stream_object(scope, object).is_some_and(|stream| {
            crate::context_bootstrap::begin_readable_stream_body_consumption(scope, stream)
        });
        set_request_slot_bool(scope, object, REQUEST_BODY_USED_SLOT, true);
        return Ok(locked);
    }
    Ok(false)
}

fn legacy_request_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Result<Option<RequestInputSnapshot>, webidl::WebIdlError> {
    let Some(url) = defined_object_string_property(scope, object, "url") else {
        return Ok(None);
    };
    let mut request = RequestInputSnapshot::from_url(url);
    if let Some(value) = defined_object_string_property(scope, object, "method") {
        request.method = normalize_fetch_request_method(&value)?;
    }
    if let Some(mode) =
        defined_object_string_property(scope, object, "mode").and_then(|value| value.parse().ok())
    {
        request.mode = mode;
    }
    if let Some(cache) = defined_object_string_property(scope, object, "cache") {
        request.cache = RequestCacheWebIdl::parse_token(&cache).unwrap_or_default();
    }
    if let Some(credentials) =
        webidl::optional_member::<webidl::EnumValue<RequestCredentialsModeWebIdl>>(
            scope,
            object,
            "credentials",
            webidl::Context::member("Request", "credentials"),
        )?
    {
        request.credentials = credentials.0.0;
    }
    if let Some(redirect) = defined_object_string_property(scope, object, "redirect")
        .and_then(|value| value.parse().ok())
    {
        request.redirect = redirect;
    }
    if let Some(referrer) = defined_object_string_property(scope, object, "referrer") {
        request.referrer = referrer;
    }
    request.referrer_policy =
        defined_object_string_property(scope, object, "referrerPolicy").unwrap_or_default();
    request.integrity =
        defined_object_string_property(scope, object, "integrity").unwrap_or_default();
    request.keepalive = object_bool_property(scope, object, "keepalive").unwrap_or(false);
    request.priority = defined_object_string_property(scope, object, REQUEST_PRIORITY_SLOT)
        .and_then(|value| value.parse().ok())
        .filter(|priority| *priority != FetchPriorityHint::Auto);
    if let Some(duplex) = defined_object_string_property(scope, object, "duplex") {
        request.duplex = duplex;
    }
    request.body = try_network_body_bytes_from_object(scope, object)
        .map_err(|_| webidl::WebIdlError::custom_message("Failed to materialize request body"))?
        .map(|bytes| moli_fetch::RequestBody::from(bytes::Bytes::from(bytes)));
    request.headers = webidl::property_result(
        scope,
        object,
        "headers",
        webidl::Context::member("Request", "headers"),
    )?
    .map(|value| headers_entries_from_init(scope, value))
    .transpose()?
    .unwrap_or_default();
    request.signal = request_signal_snapshot_from_property(scope, object)?;
    Ok(Some(request))
}

fn request_input_snapshot_from_private_slots<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Result<RequestInputSnapshot, webidl::WebIdlError> {
    let url = RequestInputUrl::Native(
        request_slot_string(scope, object, REQUEST_URL_SLOT).unwrap_or_default(),
    );
    let method =
        request_slot_string(scope, object, REQUEST_METHOD_SLOT).unwrap_or_else(|| "GET".to_owned());
    let mode = request_slot_string(scope, object, REQUEST_MODE_SLOT)
        .and_then(|value| value.parse().ok())
        .unwrap_or(RequestMode::Cors);
    let cache = request_slot_string(scope, object, REQUEST_CACHE_SLOT)
        .as_deref()
        .and_then(RequestCacheWebIdl::parse_token)
        .unwrap_or_default();
    let credentials = request_slot_string(scope, object, REQUEST_CREDENTIALS_SLOT)
        .and_then(|value| value.parse().ok())
        .unwrap_or(RequestCredentialsMode::SameOrigin);
    let redirect = request_slot_string(scope, object, REQUEST_REDIRECT_SLOT)
        .and_then(|value| value.parse().ok())
        .unwrap_or(RequestRedirectMode::Follow);
    let referrer = request_slot_string(scope, object, REQUEST_REFERRER_SLOT)
        .unwrap_or_else(|| "about:client".to_owned());
    let referrer_policy =
        request_slot_string(scope, object, REQUEST_REFERRER_POLICY_SLOT).unwrap_or_default();
    let integrity = request_slot_string(scope, object, REQUEST_INTEGRITY_SLOT).unwrap_or_default();
    let keepalive = request_slot_bool(scope, object, REQUEST_KEEPALIVE_SLOT);
    let priority = request_slot_string(scope, object, REQUEST_PRIORITY_SLOT)
        .and_then(|value| value.parse().ok())
        .filter(|priority| *priority != FetchPriorityHint::Auto);
    let duplex = request_slot_string(scope, object, REQUEST_DUPLEX_SLOT)
        .unwrap_or_else(|| "half".to_owned());
    let body_unusable = request_body_unusable(scope, object);
    // A Request copies its internal list, without consulting a script-defined
    // headers getter or the Headers object's public iterator.
    let headers = request_slot_object(scope, object, REQUEST_HEADERS_SLOT)
        .map(|headers| headers_list(scope, headers))
        .unwrap_or_default();
    let signal = request_slot_value(scope, object, REQUEST_SIGNAL_SLOT)
        .map(|value| request_signal_snapshot_from_value(scope, value))
        .transpose()?
        .flatten();
    Ok(RequestInputSnapshot {
        url,
        blob_url_entry: blob_url_entry(scope, object),
        method,
        mode,
        cache,
        credentials,
        redirect,
        referrer,
        referrer_policy,
        integrity,
        keepalive,
        is_history_navigation: request_slot_bool(scope, object, REQUEST_IS_HISTORY_NAVIGATION_SLOT),
        is_reload_navigation: request_slot_bool(scope, object, REQUEST_IS_RELOAD_NAVIGATION_SLOT),
        priority,
        duplex,
        // The constructor transfers the input stream. Fetch reads bytes only
        // when it actually inherits the body.
        body: None,
        body_unusable,
        headers,
        signal,
    })
}

pub(crate) fn request_body_already_used_error() -> webidl::WebIdlError {
    webidl::WebIdlError::custom_message(
        "Cannot construct a Request with a Request object that has already been used.",
    )
}

fn request_body_unusable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> bool {
    // The public stream.locked property is overrideable. Consult the native
    // state so a disturbed stream remains unusable after releaseLock().
    body_stream_object(scope, object).is_some_and(|stream| {
        request_slot_bool(scope, object, REQUEST_BODY_USED_SLOT)
            || readable_body_stream_unusable(scope, stream)
    })
}

fn request_signal_snapshot_from_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Result<Option<v8::Global<v8::Object>>, webidl::WebIdlError> {
    webidl::property_result(
        scope,
        object,
        "signal",
        webidl::Context::member("Request", "signal"),
    )?
    .map(|value| request_signal_snapshot_from_value(scope, value))
    .transpose()
    .map(Option::flatten)
}

pub(super) fn request_signal_snapshot_from_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<Option<v8::Global<v8::Object>>, webidl::WebIdlError> {
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    let Ok(signal) = v8::Local::<v8::Object>::try_from(value) else {
        return Err(webidl::WebIdlError::custom_message(
            "Request signal must be an AbortSignal",
        ));
    };
    Ok(Some(v8::Global::new(scope, signal)))
}

fn object_bool_property(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
    key: &str,
) -> Option<bool> {
    let key = v8_string(scope, key)?;
    object
        .get(scope, key.into())
        .map(|value| value.boolean_value(scope))
}

pub(crate) fn try_resolve_request_constructor_url(
    scope: &mut v8::PinScope<'_, '_>,
    input: &str,
) -> Result<String, RequestUrlError> {
    try_resolve_request_constructor_url_for_scope(scope, input, None, None)
}

pub(crate) fn try_resolve_request_constructor_url_for_child(
    scope: &mut v8::PinScope<'_, '_>,
    input: &str,
    child_handle: Option<crate::document_runtime::DomHandle>,
) -> Result<String, RequestUrlError> {
    try_resolve_request_constructor_url_for_scope(scope, input, child_handle, None)
}

pub(crate) fn try_resolve_request_constructor_url_for_base(
    scope: &mut v8::PinScope<'_, '_>,
    input: &str,
    base_url: Option<url::Url>,
) -> Result<String, RequestUrlError> {
    try_resolve_request_constructor_url_for_scope(scope, input, None, base_url)
}

pub(crate) fn try_resolve_request_constructor_url_for_scope(
    scope: &mut v8::PinScope<'_, '_>,
    input: &str,
    child_handle: Option<crate::document_runtime::DomHandle>,
    base_url: Option<url::Url>,
) -> Result<String, RequestUrlError> {
    if url::Url::parse(input).is_ok() {
        return Ok(input.to_owned());
    }
    if let Some(base_url) = base_url {
        return resolve_context_url(&base_url, input, None)
            .map(|url| url.to_string())
            .map_err(RequestUrlError::from);
    }
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        let host = unsafe { &*host_ptr };
        let api_base_url =
            if let Some(settings) = WindowEnvironmentSettings::for_current_realm(scope) {
                settings
                    .api_base_url(host)
                    .ok_or(RequestUrlError::AssociatedDocumentUnavailable)?
            } else {
                child_handle
                    .and_then(|handle| host.child_browsing_context_base_url(handle))
                    .unwrap_or_else(|| {
                        let owner = effective_subresource_request_owner(scope, host);
                        subresource_api_base_url(scope, host, owner)
                            .unwrap_or_else(|| host.document_url().clone())
                    })
            };
        resolve_context_url(&api_base_url, input, None)
            .map(|url| url.to_string())
            .map_err(RequestUrlError::from)
    } else if let Some(worker_url) = crate::context_bootstrap::current_worker_script_url(scope) {
        if worker_url.scheme() == "blob" {
            return Err(RequestUrlError::OpaqueWorkerBase {
                input: input.to_owned(),
            });
        }
        resolve_context_url(&worker_url, input, None)
            .map(|url| url.to_string())
            .map_err(RequestUrlError::from)
    } else {
        Ok(input.to_owned())
    }
}

pub(super) fn normalize_request_referrer(
    scope: &mut v8::PinScope<'_, '_>,
    input: &str,
) -> Result<String, RequestUrlError> {
    if input.is_empty() || input == "about:client" {
        return Ok(input.to_owned());
    }

    let resolved = try_resolve_request_constructor_url(scope, input)?;
    let Some(context_origin) = current_request_context_origin(scope) else {
        return Ok(resolved);
    };
    if Url::parse(&resolved).is_ok_and(|url| WebOrigin::from_url(&url).same_origin(&context_origin))
    {
        Ok(resolved)
    } else {
        Ok("about:client".to_owned())
    }
}

fn current_request_context_origin(scope: &mut v8::PinScope<'_, '_>) -> Option<WebOrigin> {
    if let Some(settings) = WindowEnvironmentSettings::for_current_realm(scope) {
        return Some(settings.origin().clone());
    }
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        let host = unsafe { &*host_ptr };
        let owner = effective_subresource_request_owner(scope, host);
        let loader = host.document_resource_loader_for_dispatch_scope(owner)?;
        Some(loader.fetch_context().request_origin())
    } else {
        crate::worker::worker_global_origin(scope)
    }
}

fn validate_request_url_credentials(url: &url::Url) -> Result<(), webidl::WebIdlError> {
    if !url.username().is_empty() || url.password().is_some_and(|value| !value.is_empty()) {
        return Err(webidl::WebIdlError::custom_message(
            "Request URL must not include credentials",
        ));
    }
    Ok(())
}
