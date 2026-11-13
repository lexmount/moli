pub(crate) use async_fetch::next_redirect_url;

mod async_fetch;
mod beacon;
mod bindings;
mod blob_resource;
mod blob_url_entry;
mod body;
mod body_source;
mod browser_response;
mod csp_redirect;
mod csp_reports;
mod dictionary;
mod event_source;
mod fetch;
mod fetch_surface;
mod font_face;
use moli_webapi::headers;
mod image;
mod input_image;
pub(crate) use input_image::update_input_image;
mod js_values;
mod loaded_response;
mod media;
mod preflight_events;
mod preload;
mod redirect_owner;
mod request;
mod request_scope;
mod request_upload;
mod response;
mod response_hop;
pub(crate) use response_hop::{
    SubresourceResponseTransition, advance_subresource_response, network_response_extra_info,
};
mod stylesheet_subresource;
mod svg_use;
pub(crate) use svg_use::queue_svg_use_resource;
mod subresource;
pub(crate) use subresource::SubresourceRequestDispatch;
mod text_track;
mod url_helpers;
mod xhr;

pub(crate) use font_face::{
    capture_font_face_request_context, resolve_font_face_sources, start_font_face_fetch,
};
pub(crate) use headers::validated_header_entry_or_throw;
use moli_fetch::{Request, Response, observe_cookie_access_report_for_request};

pub(crate) use self::redirect_owner::{RedirectAdmission, RedirectOwner};
pub(crate) use self::request_upload::RequestUpload;
use crate::network::ResourceRequestClient;

pub(crate) use self::async_fetch::deliver_document_body;
pub use self::blob_resource::CapturedBlobResource;

pub(in crate::network_host) use self::blob_url_entry::BLOB_URL_ENTRY_SLOT;
pub(crate) use self::blob_url_entry::{
    BlobUrlFetchEnvironment, CapturedBlobUrl, blob_url_entry, set_blob_url_entry,
};

pub(crate) use self::async_fetch::{
    ManualCorsRedirectState, collect_image_response_into_parkable, fetch_browser_subresource_with_preflight_headers,
    fetch_browser_subresource_raw_stream_for_owner,
    fetch_cors_script_text, observe_async_xhr_upload, spawn_async_subresource_fetch,
};
#[cfg(any(test, feature = "devtools"))]
pub(crate) use self::async_fetch::{
    fetch_browser_subresource_for_owner, fetch_intercepted_window_hop,
};
pub(crate) use self::beacon::{navigator_send_beacon_callback, send_link_audit_ping};
pub(super) use self::bindings::install_window_network_bindings;
pub(crate) use self::body::append_default_body_content_type;
pub(crate) use self::body::body_stream_object;
pub(in crate::network_host) use self::body::{
    PreparedBodyInit, PreparedBodySource, body_init, readable_body_stream_unusable,
};
pub(crate) use self::body_source::consume_response_body_into_sink;
#[cfg(test)]
pub(crate) use self::body_source::pending_network_body_source_buffered_len_for_test;
pub(crate) use self::body_source::{
    BodyChunkSink,
    PendingNetworkBodySourceState,
    ServiceWorkerNativeBody,
    announce_pending_network_body_bytes,
    bind_pending_network_body_capture,
    close_pending_network_body_stream,
    enqueue_pending_network_body_chunk,
    error_pending_network_body_stream,
    error_pending_network_body_stream_with_reason,
    new_network_body_source_id,
    pending_network_body_stream,
    abort_pending_network_body_stream,
    retain_pending_network_body_state_in_retired_realm,
    take_service_worker_native_body,
    release_pending_opaque_response_body,
};
pub(in crate::network_host) use self::body_source::{
    NetworkBodyConsumption, NetworkBodyConsumptionKind,
    clone_filtered_response_internal_body_source, consume_fetch_body_value_from_object,
    consume_filtered_response_internal_body_value_from_object_with_chunk_sink,
    consume_network_body_value_from_object, consume_network_body_value_from_object_with_chunk_sink,
    network_body_source_from_object, network_body_source_object_from_bytes,
    network_body_stream_from_response_body, set_filtered_response_internal_body_from_blob,
    set_filtered_response_internal_body_from_pending_stream,
    set_filtered_response_internal_body_from_response_body, set_network_body_owned_bytes,
    take_network_body_bytes_from_object, try_network_body_bytes_from_object,
};
pub(crate) use self::browser_response::{
    LocalUrlError, local_url_response, local_url_response_result,
    local_url_response_with_blob_entry,
};
pub(crate) use self::csp_redirect::{
    FetchCspRedirectState, WindowCspRequestContext, window_csp_redirect_check,
};
pub(crate) use self::csp_reports::{
    WindowCspReportRequestContext, capture_window_csp_report_request_context,
    capture_window_csp_report_request_context_for_owner,
    send_content_security_policy_reports_for_lightweight_popup,
    send_content_security_policy_reports_for_window,
    send_content_security_policy_violation_report_from_window_context,
};
pub(crate) use self::dictionary::start_response_dictionary_loads;
pub(crate) use self::event_source::{
    EVENT_SOURCE_CLOSED, EVENT_SOURCE_OPEN, EventSourceMessage, EventSourceParser,
    EventSourceTerminalMode, dispatch_event_source_message, event_source_active_request_id,
    event_source_connection_url, event_source_constructor_callback, event_source_last_event_id,
    event_source_ready_state, event_source_reconnect_delay_ms, event_source_response_error,
    event_source_with_credentials, fail_event_source_connection, install_event_source_bindings,
    open_event_source_connection, set_event_source_active_request_id,
    update_event_source_stream_state,
};
pub(crate) use self::fetch::{
    fetch_native_request, validate_fetch_response_integrity, validate_no_cors_http_redirect_mode,
};
pub(crate) use self::fetch_surface::set_response_slot_string;
pub(in crate::network_host) use self::fetch_surface::{
    REQUEST_BODY_SLOT, REQUEST_BODY_USED_SLOT, REQUEST_CACHE_SLOT, REQUEST_CREDENTIALS_SLOT,
    REQUEST_DESTINATION_SLOT, REQUEST_DUPLEX_SLOT, REQUEST_HEADERS_SLOT, REQUEST_INTEGRITY_SLOT,
    REQUEST_IS_HISTORY_NAVIGATION_SLOT, REQUEST_IS_RELOAD_NAVIGATION_SLOT, REQUEST_KEEPALIVE_SLOT,
    REQUEST_METHOD_SLOT, REQUEST_MODE_SLOT, REQUEST_PRIORITY_SLOT, REQUEST_REDIRECT_SLOT,
    REQUEST_REFERRER_POLICY_SLOT, REQUEST_REFERRER_SLOT, REQUEST_SIGNAL_SLOT,
    new_abort_signal_for_request_with_source,
};
pub(crate) use self::fetch_surface::{
    REQUEST_URL_SLOT, is_branded_request_object, request_headers_entries, request_method,
    request_slot_string, set_response_slot_bool,
};
pub(crate) use self::fetch_surface::{
    RESPONSE_BODY_SLOT, RESPONSE_BODY_USED_SLOT, RESPONSE_HEADERS_SLOT, RESPONSE_STATUS_SLOT,
    RESPONSE_STATUS_TEXT_SLOT, RESPONSE_URL_SLOT, is_branded_response_object,
};
pub(crate) use self::fetch_surface::{
    consume_webassembly_streaming_response_value, install_request_bindings,
    install_response_bindings,
};
pub(in crate::network_host) use self::fetch_surface::{
    mark_request_object, request_slot_bool, request_slot_object, request_slot_value,
    response_slot_bool, response_slot_object, response_slot_string, response_slot_value,
    set_request_slot_bool, set_response_slot_value,
};
pub(crate) use self::headers::headers_constructor_callback;
pub(crate) use self::headers::install_headers_template_bindings;
pub(crate) use self::headers::{HeadersGuard, combined_headers_entries, filter_headers_for_guard};
pub(crate) use self::image::{
    ImageElementResourceFetchStart, ScannedImagePreloadStart, image_response_descriptor_from_bytes,
    image_response_descriptor_from_parkable, image_response_origin_clean,
    start_image_element_resource_fetch, start_scanned_image_preload,
};
pub(in crate::network_host) use self::js_values::defined_object_string_property;
#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
pub(crate) use self::media::is_mp4_video_response;
pub(crate) use self::media::{
    MediaElementResourceFetchStart, media_response_status_is_successful,
    start_media_element_resource_fetch,
};
pub(in crate::network_host) use self::preflight_events::CorsPreflightNetworkObserver;
pub(crate) use self::preload::{
    apply_response_preload_request_metadata, start_document_response_links,
};
pub(crate) use self::request::build_service_worker_request_object;
pub(crate) use self::request::{
    FetchArgs, RequestInfo, RequestInputUrl, parse_fetch_init, parse_request_redirect_mode_label,
    request_object_credentials_mode, validate_fetch_body,
};
pub(crate) use self::request::{FetchArgumentError, convert_fetch_arguments};
pub(in crate::network_host) use self::request::{RequestMethodError, normalize_request_method};
pub(crate) use self::request::{
    build_cached_request_object, cached_request_from_native, request_constructor_callback,
};
pub(crate) use self::request::{
    mark_request_input_body_used_for_fetch, request_body_already_used_error,
    request_headers_guard_for_mode, try_resolve_request_constructor_url_for_base,
    try_resolve_request_constructor_url_for_child, validate_request_method_body,
};
pub(crate) use self::request::{request_static_router_race_id, set_request_static_router_race_id};
pub(in crate::network_host) use self::request_scope::{
    XHR_CHILD_CONTEXT_HANDLE_SLOT, active_subresource_network_partition_key,
    effective_subresource_referrer_policy, effective_subresource_request_owner,
    observe_subresource_request_cookie_report,
};
pub(crate) use self::request_scope::{
    effective_subresource_policy_context, subresource_api_base_url,
};
#[cfg(test)]
pub(crate) use self::response::materialize_response_object;
#[cfg(test)]
pub(crate) use self::response::response_metadata;
pub(crate) use self::response::{
    FetchResponseRequest, FetchResponseSecurityViolation, MaterializedResponseBody,
    MaterializedResponseHead, build_error_response_object,
    build_fetch_response_object_for_request_mode,
    build_fetch_response_object_from_body_source_with_metadata,
    build_fetch_response_object_from_stream_with_metadata, build_filtered_cached_response_object,
    build_navigation_preload_response_object_from_stream_with_metadata,
    build_null_body_fetch_response_object_with_metadata,
    check_opaque_response_policy, cors_preflight_request_headers,
    fetch_response_needs_orb_body_validation, filter_cors_exposed_response_headers,
    is_cors_policy_failure_message, materialize_cache_response_object_head,
    materialize_response_object_body_preserving_error,
    materialize_response_object_body_with_chunk_sink, materialize_response_object_head,
    materialize_response_object_head_for_service_worker_respond_with,
    materialized_body_bytes_from_value, network_response_filter, response_constructor_callback,
    response_has_null_body, set_cached_response_head, validate_cors_preflight_response,
    validate_cors_response_chain, validate_cross_origin_embedder_and_document_isolation_policy,
    validate_cross_origin_resource_policy, validate_fetch_response_headers,
    validate_fetch_response_security_policy, validate_fetch_response_security_policy_with_body,
    validate_fetch_response_security_policy_with_body_classified,
    validate_opaque_response_blocking_with_body, validated_opaque_response_body,
};
pub(crate) use self::stylesheet_subresource::{
    StylesheetSubresourceFetchStart, start_stylesheet_subresource_fetch,
};
pub(crate) use self::text_track::{
    TextTrackResourceFetchStart, start_text_track_resource_fetch, text_track_response_terminal,
};
pub(crate) use self::url_helpers::merge_byte_string_request_headers;
pub(in crate::network_host) use self::url_helpers::merge_subresource_request_headers;
pub(crate) use self::url_helpers::{ResolveContextUrlError, resolve_context_url};
#[cfg(test)]
pub(crate) use self::xhr::prepare_xhr_send_body;
pub(crate) use self::xhr::{
    PreparedXhrSendBody, WindowXhrLifecycleObserver, XHR_ABORTED_SLOT, XHR_ACTIVE_INTERNAL_ID_SLOT,
    XHR_ASYNC_SLOT, XHR_METHOD_SLOT, XHR_OPEN_GENERATION_SLOT, XHR_SEND_FLAG_SLOT,
    XHR_TIMEOUT_SLOT, XHR_TIMEOUT_START_MS_SLOT, XHR_TIMEOUT_TIMER_SLOT, XHR_URL_SLOT,
    XHR_WITH_CREDENTIALS_SLOT, XhrStreamingBody, apply_xhr_document_abort, apply_xhr_failure,
    apply_xhr_response, apply_xhr_response_body_source,
    apply_xhr_response_body_source_with_status_text, apply_xhr_streaming_failure,
    apply_xhr_streaming_response_body_source, apply_xhr_streaming_response_chunk,
    apply_xhr_streaming_response_head, apply_xhr_timeout, apply_xhr_upload_event, begin_xhr_send,
    capture_xhr_upload_listener_flag, convert_xhr_send_body_from_args, dispatch_xhr_loadstart,
    finish_xhr_abort, install_progress_event_template_bindings,
    install_window_xml_http_request_template_bindings, install_xml_http_request_bindings,
    install_xml_http_request_event_target_bindings, progress_event_constructor_callback,
    reset_xhr_response, retire_window_xhrs_in_current_context, set_xhr_state_number,
    throw_synchronous_xhr_failure, xhr_author_request_headers, xhr_constructor_callback,
    xhr_ensure_send_allowed, xhr_response_accepts_lazy_blob, xhr_response_headers_for_filter,
    xhr_response_text_decoder, xhr_state_bool_property, xhr_state_number_property,
    xhr_state_string_property,
};
pub(in crate::network_host) const NETWORK_BODY_SLOT: &str = "__lmBody";
pub(in crate::network_host) const NETWORK_BODY_BYTES_SLOT: &str = "__lmBodyBytes";
pub(in crate::network_host) const NETWORK_BODY_SOURCE_SLOT: &str = "__lmNetworkBodySource";
pub(in crate::network_host) const NETWORK_BODY_SOURCE_KIND_SLOT: &str = "__lmNetworkBodySourceKind";
pub(crate) const BLOCKED_BY_CLIENT_ERROR_TEXT: &str = "net::ERR_BLOCKED_BY_CLIENT";
pub(crate) const FILE_NOT_FOUND_ERROR_TEXT: &str = "net::ERR_FILE_NOT_FOUND";
pub(crate) const FAILED_ERROR_TEXT: &str = "net::ERR_FAILED";
pub(crate) use crate::protocol_types::extract_subresource_auth_challenge;
pub(crate) use moli_fetch::NET_ERR_ABORTED_ERROR_TEXT as ABORTED_ERROR_TEXT;

use super::{
    blob,
    context_bootstrap::{new_readable_stream_from_array_buffer, new_readable_stream_from_source},
    dom_parser,
    native_bridge::PageScriptHost,
    page_task_queue::RendererResourceCompletionSender,
    types::{
        AsyncSubresourceFetchCompletion, AsyncSubresourceFetchEvent,
        AsyncSubresourceNetworkContext, AsyncSubresourceStreamingChunk,
        AsyncSubresourceStreamingFinished, AsyncSubresourceStreamingStarted,
        PendingSubresourceFetchInfo, SubresourceNetworkRecord, SubresourceResourceType,
    },
    util::{context_host_ptr_from_global_bridge, throw_type_error, v8_string, v8str},
};

#[cfg(test)]
pub(crate) use self::body_source::consume_native_body_value_for_teardown_test;

fn cross_origin_request_modes(
    element: &crate::dom::native::Element,
) -> (moli_fetch::RequestMode, moli_fetch::RequestCredentialsMode) {
    match element
        .attribute_ns("", "crossorigin")
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None => (
            moli_fetch::RequestMode::NoCors,
            moli_fetch::RequestCredentialsMode::Include,
        ),
        Some("use-credentials") => (
            moli_fetch::RequestMode::Cors,
            moli_fetch::RequestCredentialsMode::Include,
        ),
        Some(_) => (
            moli_fetch::RequestMode::Cors,
            moli_fetch::RequestCredentialsMode::SameOrigin,
        ),
    }
}

pub(crate) use response::fetch_response_metadata;
#[cfg(test)]
pub(crate) use response::set_response_metadata;

#[cfg(test)]
pub(crate) use response::build_fetch_response_object_from_stream_for_request_mode;

pub(crate) mod controlled_resource;

#[cfg(test)]
pub(crate) use response::build_fetch_response_object_for_request_mode;

#[cfg(test)]
pub(crate) use response::materialize_response_object_head;
