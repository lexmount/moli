use crate::network_host::request_scope::callback_child_handle;
mod init;

use self::init::{ConstructedRequest, construct_request};
use super::input::request_headers_guard_for_mode;
use super::*;
use crate::network_host::fetch_surface::set_request_slot_value;
use crate::web_api_interfaces;
use crate::webidl;
use moli_webapi_declare::WebApiObject;

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Request)]
struct RequestInstanceDeclaration<'scope> {
    #[webapi(slot = REQUEST_METHOD_SLOT)]
    method: String,
    #[webapi(slot = REQUEST_URL_SLOT)]
    url: String,
    #[webapi(slot = REQUEST_HEADERS_SLOT)]
    headers: v8::Local<'scope, v8::Object>,
    #[webapi(slot = REQUEST_DESTINATION_SLOT)]
    destination: String,
    #[webapi(slot = REQUEST_REFERRER_SLOT)]
    referrer: String,
    #[webapi(slot = REQUEST_REFERRER_POLICY_SLOT)]
    referrer_policy: String,
    #[webapi(slot = REQUEST_MODE_SLOT)]
    mode: String,
    #[webapi(slot = REQUEST_CREDENTIALS_SLOT)]
    credentials: String,
    #[webapi(slot = REQUEST_CACHE_SLOT)]
    cache: String,
    #[webapi(slot = REQUEST_REDIRECT_SLOT)]
    redirect: String,
    #[webapi(slot = REQUEST_INTEGRITY_SLOT)]
    integrity: String,
    #[webapi(slot = REQUEST_KEEPALIVE_SLOT)]
    keepalive: bool,
    #[webapi(slot = REQUEST_PRIORITY_SLOT)]
    priority: String,
    #[webapi(slot = REQUEST_SIGNAL_SLOT)]
    signal: v8::Local<'scope, v8::Value>,
    #[webapi(slot = REQUEST_DUPLEX_SLOT)]
    duplex: String,
    #[webapi(slot = REQUEST_IS_HISTORY_NAVIGATION_SLOT)]
    is_history_navigation: bool,
    #[webapi(slot = REQUEST_IS_RELOAD_NAVIGATION_SLOT)]
    is_reload_navigation: bool,
    #[webapi(slot = REQUEST_BODY_SLOT)]
    body: v8::Local<'scope, v8::Value>,
    #[webapi(slot = REQUEST_BODY_USED_SLOT, init = false)]
    body_used: (),
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Request")]
struct RequestConstructorArgs<'s> {
    #[webidl(required, converter = "raw")]
    input: super::input::RequestInfo<'s>,
    #[webidl(dictionary)]
    init: super::init::RequestInitMembers<'s>,
}

pub(crate) fn request_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'Request': Please use the 'new' operator.",
        );
        return;
    }

    let Some(parsed) = webidl::parse_args::<RequestConstructorArgs>(scope, &args) else {
        return;
    };
    let obj = args.this();
    let data = args.data();
    let child_handle = callback_child_handle(scope, data);
    let base_url = callback_base_url(scope, data);
    let ConstructedRequest {
        url,
        request,
        body,
        router_race_event_id,
    } = match construct_request(scope, parsed, child_handle, base_url) {
        Ok(request) => request,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let cache = request.cache_label().to_owned();
    // Resolve new URLs after RequestInit conversion. Keep the entry of
    // an input Request even if a getter revoked the URL.
    let blob_url_entry = request.blob_url_entry.or_else(|| {
        url::Url::parse(&url)
            .ok()
            .and_then(|url| CapturedBlobUrl::capture(&url))
    });
    set_blob_url_entry(scope, obj, blob_url_entry);
    let headers_obj = build_headers_object_with_state(
        scope,
        &request.headers,
        request_headers_guard_for_mode(request.mode.as_ref()),
        false,
    );

    let signal_source = request
        .signal
        .as_ref()
        .map(|signal| v8::Local::new(scope, signal));
    let signal = match new_abort_signal_for_request_with_source(scope, signal_source) {
        Some(signal) => signal,
        None if request.signal.is_some() => return,
        None => v8::undefined(scope).into(),
    };
    let body_value = match body {
        Some(body) => {
            let Some(stream) = body.into_stream(scope, obj) else {
                return;
            };
            stream.into()
        }
        None => v8::null(scope).into(),
    };
    RequestInstanceDeclaration::new(
        request.method,
        url,
        headers_obj,
        String::new(),
        request.referrer,
        request.referrer_policy,
        request.mode.as_ref().to_owned(),
        request.credentials.as_ref().to_owned(),
        cache,
        request.redirect.as_ref().to_owned(),
        request.integrity,
        request.keepalive,
        request.priority.unwrap_or_default().as_ref().to_owned(),
        signal,
        request.duplex,
        request.is_history_navigation,
        request.is_reload_navigation,
        body_value,
    )
    .initialize(scope, obj)
    .expect("Request instance declaration should initialize");
    mark_request_object(scope, obj);
    if let Some(event_id) = router_race_event_id {
        set_request_static_router_race_id(scope, obj, event_id);
    }

    rv.set(obj.into());
}

use crate::network_host::fetch_surface::callback_base_url;

pub(crate) fn cached_request_from_native<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    request: v8::Local<'s, v8::Object>,
) -> moli_storage_service::StorageBucketCachedRequest {
    use moli_storage_service::{StorageBucketCachedRequest, StorageBucketCachedRequestMetadata};
    let defaults = StorageBucketCachedRequestMetadata::default();
    StorageBucketCachedRequest {
        method: request_method(scope, request),
        headers: request_headers_entries(scope, request),
        metadata: StorageBucketCachedRequestMetadata {
            destination: request_slot_string(scope, request, REQUEST_DESTINATION_SLOT)
                .unwrap_or(defaults.destination),
            referrer: request_slot_string(scope, request, REQUEST_REFERRER_SLOT)
                .unwrap_or(defaults.referrer),
            referrer_policy: request_slot_string(scope, request, REQUEST_REFERRER_POLICY_SLOT)
                .unwrap_or(defaults.referrer_policy),
            mode: request_slot_string(scope, request, REQUEST_MODE_SLOT).unwrap_or(defaults.mode),
            credentials: request_slot_string(scope, request, REQUEST_CREDENTIALS_SLOT)
                .unwrap_or(defaults.credentials),
            cache: request_slot_string(scope, request, REQUEST_CACHE_SLOT)
                .unwrap_or(defaults.cache),
            redirect: request_slot_string(scope, request, REQUEST_REDIRECT_SLOT)
                .unwrap_or(defaults.redirect),
            integrity: request_slot_string(scope, request, REQUEST_INTEGRITY_SLOT)
                .unwrap_or(defaults.integrity),
            keepalive: request_slot_bool(scope, request, REQUEST_KEEPALIVE_SLOT),
            priority: request_slot_string(scope, request, REQUEST_PRIORITY_SLOT)
                .unwrap_or(defaults.priority),
            duplex: request_slot_string(scope, request, REQUEST_DUPLEX_SLOT)
                .unwrap_or(defaults.duplex),
            is_history_navigation: request_slot_bool(
                scope,
                request,
                REQUEST_IS_HISTORY_NAVIGATION_SLOT,
            ),
            is_reload_navigation: request_slot_bool(
                scope,
                request,
                REQUEST_IS_RELOAD_NAVIGATION_SLOT,
            ),
        },
    }
}

/// Create Cache.keys() results directly from the stored internal request.
/// RequestInit conversion would reject navigation modes, clear destinations,
/// and resolve referrers against the querying realm instead of preserving them.
pub(crate) fn build_cached_request_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    url: &str,
    request: &moli_storage_service::StorageBucketCachedRequest,
) -> Option<v8::Local<'s, v8::Object>> {
    let metadata = &request.metadata;
    let headers = build_headers_object_with_state(
        scope,
        &request.headers,
        request_headers_guard_for_mode(&metadata.mode),
        true,
    );
    let signal = new_abort_signal_for_request_with_source(scope, None)?;
    RequestInstanceDeclaration::new(
        request.method.clone(),
        url.to_owned(),
        headers,
        metadata.destination.clone(),
        metadata.referrer.clone(),
        metadata.referrer_policy.clone(),
        metadata.mode.clone(),
        metadata.credentials.clone(),
        metadata.cache.clone(),
        metadata.redirect.clone(),
        metadata.integrity.clone(),
        metadata.keepalive,
        metadata.priority.clone(),
        signal,
        metadata.duplex.clone(),
        metadata.is_history_navigation,
        metadata.is_reload_navigation,
        v8::null(scope).into(),
    )
    .bind(scope)
    .ok()
}

/// Build an intercepted internal Request without invoking author constructors
/// or RequestInit conversion, retaining its privileged header entries.
pub(crate) fn build_service_worker_request_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: &crate::service_worker_runtime::ServiceWorkerFetchRequest,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>)> {
    let mode: &'static str = source.request_mode.into();
    let credentials: &'static str = source.credentials_mode.into();
    let redirect: &'static str = source.redirect_mode.into();
    let priority: &'static str = source.priority.map_or("auto", Into::into);
    let headers = build_headers_object_with_state(
        scope,
        &source.headers,
        request_headers_guard_for_mode(mode),
        true,
    );
    let signal = new_abort_signal_for_request_with_source(scope, None)?;
    let signal_object = v8::Local::<v8::Object>::try_from(signal).ok()?;
    let request = RequestInstanceDeclaration::new(
        source.method.clone(),
        source.url.to_string(),
        headers,
        source.destination.as_str().to_owned(),
        source.metadata.referrer.clone(),
        source.metadata.referrer_policy.clone(),
        mode.to_owned(),
        credentials.to_owned(),
        source.metadata.cache.clone(),
        redirect.to_owned(),
        source.metadata.integrity.clone(),
        source.metadata.keepalive,
        priority.to_owned(),
        signal,
        "half".to_owned(),
        source.metadata.is_history_navigation,
        source.is_reload,
        v8::null(scope).into(),
    )
    .bind(scope)
    .ok()?;
    if let Some(payload) = &source.body_stream {
        let stream = crate::context_bootstrap::build_readable_stream_clone_shell(scope);
        crate::context_bootstrap::initialize_request_body_stream(scope, stream, payload)?;
        set_request_slot_value(scope, request, REQUEST_BODY_SLOT, stream.into());
    } else if let Some(bytes) = &source.body {
        let body = PreparedBodySource::buffered(bytes.bytes().clone(), bytes.has_blob_upload())
            .into_body_stream(scope, request)?;
        set_request_slot_value(scope, request, REQUEST_BODY_SLOT, body.into());
    }
    Some((request, signal_object))
}
