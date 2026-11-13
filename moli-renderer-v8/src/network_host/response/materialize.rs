use super::super::fetch_surface::{
    RESPONSE_BODY_USED_SLOT, RESPONSE_INTERNAL_HEADERS_SLOT, RESPONSE_INTERNAL_STATUS_SLOT,
    RESPONSE_INTERNAL_STATUS_TEXT_SLOT, body_already_used, mark_response_object,
    response_slot_number,
};
use super::*;
use crate::network_host::headers::headers_list;
use crate::types::NetworkBodySourceId;
use crate::web_api_interfaces;
use moli_fetch::RequestMode;
use moli_fetch_types::{FetchResponseMetadata, FetchResponseType as FetchResponseFilter};
use moli_url::WebOrigin;
use moli_webapi::fetch_response::{
    FetchResponseBodyDeclaration, FetchResponseHeadDeclaration, response_metadata,
    set_response_metadata,
};

#[derive(Clone, Copy)]
pub(crate) struct FetchResponseRequest<'a> {
    pub(crate) method: &'a str,
    pub(crate) mode: RequestMode,
    pub(crate) redirect_mode: RequestRedirectMode,
}

fn has_null_body(method: &str, status: u16) -> bool {
    crate::network_host::response_has_null_body(method, status)
}

/// Classifies a network response using the whole redirect chain. A no-cors
/// response stays opaque even when a cross-origin hop redirects back home.
/// Service worker responses must retain their own filter instead: their URL
/// does not determine whether the worker returned a readable response.
pub(crate) fn network_response_filter(
    request_origin: impl Into<WebOrigin>,
    head: &moli_fetch::ResponseHead,
    request_mode: RequestMode,
    redirect_mode: RequestRedirectMode,
    web_security_disabled: bool,
) -> Option<crate::types::AsyncSubresourceFetchResponseFilter> {
    if let Some(filter) = head.preload_state.response_filter() {
        return Some(filter.clone().into());
    }
    let kind = if redirect_mode == RequestRedirectMode::Manual
        && matches!(head.status, 301 | 302 | 303 | 307 | 308)
    {
        FetchResponseFilter::OpaqueRedirect
    } else {
        head.fetch_response_type_with_web_security(
            &request_origin.into(),
            request_mode,
            web_security_disabled,
        )
    };
    matches!(
        kind,
        FetchResponseFilter::Opaque | FetchResponseFilter::OpaqueRedirect
    )
    .then(|| kind.into())
}

fn filtered_response_status(head: &moli_fetch::ResponseHead, filter: FetchResponseFilter) -> u16 {
    if filter.is_readable() { head.status } else { 0 }
}

fn filtered_response_exposes_body(filter: FetchResponseFilter) -> bool {
    filter.is_readable()
}

fn filtered_response_exposes_headers(filter: FetchResponseFilter) -> bool {
    filter.is_readable()
}

fn filtered_response_status_text(
    head: &moli_fetch::ResponseHead,
    filter: FetchResponseFilter,
) -> &str {
    if filter.is_readable() {
        head.status_text()
    } else {
        ""
    }
}

pub(crate) fn build_fetch_response_object_for_request_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    request_origin: impl Into<WebOrigin>,
    request: FetchResponseRequest<'_>,
    response: Response,
) -> v8::Local<'s, v8::Object> {
    let request_origin = request_origin.into();
    let (head, body) = response.into_body();
    build_fetch_response_object_from_body_source_for_request_mode(
        scope,
        &request_origin,
        request,
        head,
        body,
    )
}

pub(crate) fn build_fetch_response_object_from_body_source_for_request_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    request_origin: impl Into<WebOrigin>,
    request: FetchResponseRequest<'_>,
    head: moli_fetch::ResponseHead,
    body: moli_fetch::ResponseBody,
) -> v8::Local<'s, v8::Object> {
    let mut metadata = head.fetch_metadata(&request_origin.into(), request.mode);
    if request.redirect_mode == RequestRedirectMode::Manual
        && matches!(head.status, 301 | 302 | 303 | 307 | 308)
    {
        metadata.response_type = FetchResponseFilter::OpaqueRedirect;
    }
    build_fetch_response_object_from_body_source_with_metadata(
        scope,
        request.method,
        head,
        body,
        &metadata,
    )
}

/// A controller or CacheStorage supplied an actual null internal body. Keep
/// the established immutable metadata and create no readable body source.
pub(crate) fn build_null_body_fetch_response_object_with_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    head: moli_fetch::ResponseHead,
    metadata: &FetchResponseMetadata,
) -> v8::Local<'s, v8::Object> {
    let obj = build_fetch_response_object_head(scope, &head, metadata, None);
    finish_fetch_response_object_with_body_stream(scope, obj, &head, None, metadata.response_type)
}

pub(crate) fn build_fetch_response_object_from_body_source_with_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    head: moli_fetch::ResponseHead,
    body: moli_fetch::ResponseBody,
    metadata: &FetchResponseMetadata,
) -> v8::Local<'s, v8::Object> {
    let filter = metadata.response_type;
    let obj = build_fetch_response_object_head(scope, &head, metadata, None);
    let body_stream = if has_null_body(method, head.status) {
        None
    } else if filtered_response_exposes_body(filter) {
        network_body_stream_from_response_body(scope, obj, body)
    } else {
        set_filtered_response_internal_body_from_response_body(scope, obj, body);
        None
    };
    finish_fetch_response_object_with_body_stream(scope, obj, &head, body_stream, filter)
}

#[cfg(test)]
pub(crate) fn build_fetch_response_object_from_stream_for_request_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    request_origin: impl Into<WebOrigin>,
    request: FetchResponseRequest<'_>,
    head: moli_fetch::ResponseHead,
    body_source_id: NetworkBodySourceId,
) -> v8::Local<'s, v8::Object> {
    let mut metadata = head.fetch_metadata(&request_origin.into(), request.mode);
    if request.redirect_mode == RequestRedirectMode::Manual
        && matches!(head.status, 301 | 302 | 303 | 307 | 308)
    {
        metadata.response_type = FetchResponseFilter::OpaqueRedirect;
    }
    build_fetch_response_object_from_stream_with_metadata(
        scope,
        request.method,
        head,
        body_source_id,
        &metadata,
    )
}

pub(crate) fn build_fetch_response_object_from_stream_with_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    head: moli_fetch::ResponseHead,
    body_source_id: NetworkBodySourceId,
    metadata: &FetchResponseMetadata,
) -> v8::Local<'s, v8::Object> {
    build_fetch_response_object_from_stream_with_surface_url(
        scope,
        method,
        head,
        body_source_id,
        None,
        metadata,
    )
}

pub(crate) fn build_navigation_preload_response_object_from_stream_with_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    request_url: &url::Url,
    method: &str,
    head: moli_fetch::ResponseHead,
    body_source_id: NetworkBodySourceId,
    metadata: &FetchResponseMetadata,
) -> v8::Local<'s, v8::Object> {
    build_fetch_response_object_from_stream_with_surface_url(
        scope,
        method,
        head,
        body_source_id,
        Some(request_url.as_str()),
        metadata,
    )
}

fn build_fetch_response_object_from_stream_with_surface_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    head: moli_fetch::ResponseHead,
    body_source_id: NetworkBodySourceId,
    filtered_surface_url: Option<&str>,
    metadata: &FetchResponseMetadata,
) -> v8::Local<'s, v8::Object> {
    let filter = metadata.response_type;
    let filtered_surface_url = (filter == FetchResponseFilter::OpaqueRedirect)
        .then_some(filtered_surface_url)
        .flatten();
    let obj = build_fetch_response_object_head(scope, &head, metadata, filtered_surface_url);
    if has_null_body(method, head.status) {
        // Fetch nulls the internal body, including for filtered responses. Do
        // not register a body source: subsequent transport chunks and terminal
        // events then have no stream to enqueue into or retain bytes for.
        return finish_fetch_response_object_with_body_stream(scope, obj, &head, None, filter);
    }
    if !filtered_response_exposes_body(filter) {
        set_filtered_response_internal_body_from_pending_stream(scope, obj, body_source_id);
        return finish_fetch_response_object_with_body_stream(scope, obj, &head, None, filter);
    }
    let stream = pending_network_body_stream(scope, obj, body_source_id);
    finish_fetch_response_object_with_body_stream(scope, obj, &head, Some(stream), filter)
}

fn build_fetch_response_object_head<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    head: &moli_fetch::ResponseHead,
    metadata: &FetchResponseMetadata,
    filtered_surface_url: Option<&str>,
) -> v8::Local<'s, v8::Object> {
    let filter = metadata.response_type;
    let status = filtered_response_status(head, filter);
    let obj = FetchResponseHeadDeclaration::new(status as f64, (200..300).contains(&status))
        .bind(scope)
        .expect("Fetch Response head declaration should bind");
    set_response_metadata(scope, obj, metadata);
    if let Some(url) = filtered_surface_url {
        set_response_slot_string(scope, obj, RESPONSE_URL_SLOT, url);
    }
    if !filter.is_readable() {
        set_response_slot_value(
            scope,
            obj,
            RESPONSE_INTERNAL_STATUS_SLOT,
            v8::Number::new(scope, head.status as f64).into(),
        );
        set_response_slot_string(
            scope,
            obj,
            RESPONSE_INTERNAL_STATUS_TEXT_SLOT,
            head.status_text(),
        );
        let internal_headers = filter_headers_for_guard(
            &moli_fetch::headers_to_byte_strings(&head.headers),
            HeadersGuard::Response,
        );
        let internal_headers_obj =
            build_headers_object_with_state(scope, &internal_headers, HeadersGuard::Response, true);
        set_response_slot_value(
            scope,
            obj,
            RESPONSE_INTERNAL_HEADERS_SLOT,
            internal_headers_obj.into(),
        );
    }
    mark_response_object(scope, obj);
    obj
}

fn finish_fetch_response_object_with_body_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    head: &moli_fetch::ResponseHead,
    body_stream: Option<v8::Local<'s, v8::Object>>,
    filter: FetchResponseFilter,
) -> v8::Local<'s, v8::Object> {
    let header_entries = if filtered_response_exposes_headers(filter) {
        head.headers.as_slice()
    } else {
        &[][..]
    };
    let headers = filter_headers_for_guard(
        &moli_fetch::headers_to_byte_strings(header_entries),
        HeadersGuard::Response,
    );
    let headers_obj =
        build_headers_object_with_state(scope, &headers, HeadersGuard::Response, true);
    set_response_slot_value(scope, obj, RESPONSE_HEADERS_SLOT, headers_obj.into());

    let body_value = if !filtered_response_exposes_body(filter) {
        v8::null(scope).into()
    } else if let Some(stream) = body_stream {
        stream.into()
    } else {
        v8::null(scope).into()
    };
    FetchResponseBodyDeclaration::new(
        filtered_response_status_text(head, filter).to_owned(),
        body_value,
    )
    .initialize(scope, obj)
    .expect("Fetch Response body declaration should initialize");
    obj
}

pub(crate) fn build_filtered_cached_response_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    head: MaterializedResponseHead,
    body: moli_file_api::BlobData,
) -> Option<v8::Local<'s, v8::Object>> {
    if !matches!(
        head.metadata.response_type,
        FetchResponseFilter::Opaque | FetchResponseFilter::OpaqueRedirect
    ) {
        return None;
    }
    let obj = FetchResponseHeadDeclaration::new(0.0, false)
        .bind(scope)
        .ok()?;
    set_response_metadata(scope, obj, &head.metadata);
    mark_response_object(scope, obj);
    let headers = filter_headers_for_guard(&[], HeadersGuard::Response);
    let headers_obj =
        build_headers_object_with_state(scope, &headers, HeadersGuard::Response, true);
    set_response_slot_value(scope, obj, RESPONSE_HEADERS_SLOT, headers_obj.into());
    set_response_slot_value(
        scope,
        obj,
        RESPONSE_INTERNAL_STATUS_SLOT,
        v8::Number::new(scope, head.status as f64).into(),
    );
    set_response_slot_string(
        scope,
        obj,
        RESPONSE_INTERNAL_STATUS_TEXT_SLOT,
        &head.status_text,
    );
    let internal_headers = filter_headers_for_guard(
        &moli_fetch::headers_to_byte_strings(&head.headers),
        HeadersGuard::Response,
    );
    let internal_headers =
        build_headers_object_with_state(scope, &internal_headers, HeadersGuard::Response, true);
    set_response_slot_value(
        scope,
        obj,
        RESPONSE_INTERNAL_HEADERS_SLOT,
        internal_headers.into(),
    );
    if !head.body_is_null {
        let blob = crate::blob::build_blob_object_from_data(scope, body, String::new())?;
        let stream = crate::blob::stream_blob(scope, blob)?;
        set_filtered_response_internal_body_from_blob(scope, obj, blob, stream);
    }
    FetchResponseBodyDeclaration::new(String::new(), v8::null(scope).into())
        .initialize(scope, obj)
        .ok()?;
    Some(obj)
}

#[cfg(test)]
use moli_fetch_types::FetchResponse as MaterializedResponseObject;
pub(crate) use moli_fetch_types::FetchResponseHead as MaterializedResponseHead;

pub(crate) enum MaterializedResponseBody<'s> {
    Ready(Vec<u8>),
    Pending(v8::Local<'s, v8::Promise>),
    Failure(String),
}

#[cfg(test)]
pub(crate) fn materialize_response_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    context: &str,
) -> Result<MaterializedResponseObject, String> {
    let (head, response) = materialize_response_object_head(scope, value, context)?;
    let body_is_null = response_slot_value(scope, response, RESPONSE_BODY_SLOT)
        .is_some_and(|body| body.is_null_or_undefined());
    let body = match try_network_body_bytes_from_object(scope, response) {
        Ok(Some(body)) => body,
        Ok(None) if body_is_null => Vec::new(),
        Ok(None) => {
            return Err(format!("{context} requires a materialized Response body."));
        }
        Err(error) => return Err(error),
    };
    set_response_slot_bool(scope, response, RESPONSE_BODY_USED_SLOT, true);
    Ok(head.with_body(body))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResponseMaterializationPurpose {
    RespondWith,
    CachePut,
}

pub(crate) fn materialize_response_object_head<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    context: &str,
) -> Result<(MaterializedResponseHead, v8::Local<'s, v8::Object>), String> {
    materialize_response_head_for_purpose(
        scope,
        value,
        context,
        ResponseMaterializationPurpose::RespondWith,
    )
}

pub(crate) fn materialize_cache_response_object_head<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<(MaterializedResponseHead, v8::Local<'s, v8::Object>), String> {
    let (mut head, response) = materialize_response_head_for_purpose(
        scope,
        value,
        "Cache.put",
        ResponseMaterializationPurpose::CachePut,
    )?;
    capture_response_internal_head(scope, response, &mut head);
    Ok((head, response))
}

fn materialize_response_head_for_purpose<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    context: &str,
    purpose: ResponseMaterializationPurpose,
) -> Result<(MaterializedResponseHead, v8::Local<'s, v8::Object>), String> {
    let response = v8::Local::<v8::Object>::try_from(value)
        .map_err(|_| format!("{context} requires a Response."))?;
    if !is_branded_response_object(scope, response) {
        return Err(format!("{context} requires a Response."));
    }
    let metadata = response_metadata(scope, response)
        .ok_or_else(|| format!("{context} requires a Response with native metadata."))?;
    if metadata.response_type == FetchResponseFilter::Error
        && purpose == ResponseMaterializationPurpose::RespondWith
    {
        return Err(format!("{context} rejected an error Response."));
    }
    let status = response_slot_value(scope, response, RESPONSE_STATUS_SLOT)
        .and_then(|value| value.number_value(scope))
        .ok_or_else(|| format!("{context} requires a Response."))?;
    let filtered_response_type = matches!(
        metadata.response_type,
        FetchResponseFilter::Opaque | FetchResponseFilter::OpaqueRedirect
    );
    let status_allowed = (200.0..=599.0).contains(&status)
        || (filtered_response_type || metadata.response_type == FetchResponseFilter::Error)
            && status == 0.0;
    if !status_allowed {
        return Err(format!(
            "{context} requires a Response with status 200-599."
        ));
    }
    let status_text =
        response_slot_string(scope, response, RESPONSE_STATUS_TEXT_SLOT).unwrap_or_default();
    let headers = response_slot_object(scope, response, RESPONSE_HEADERS_SLOT)
        .map(|headers| {
            moli_fetch::headers_from_byte_strings(&headers_list(scope, headers))
                .expect("Headers contain ByteStrings")
        })
        .unwrap_or_default();

    if purpose == ResponseMaterializationPurpose::CachePut {
        if status == 206.0 {
            return Err(format!("{context} rejected a Response with status 206."));
        }
        if headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("vary")
                && moli_fetch::decode_header_value(value)
                    .split(',')
                    .any(|field| field.trim_matches([' ', '\t']) == "*")
        }) {
            return Err(format!("{context} rejected a Response with Vary: *."));
        }
    }
    if body_already_used(scope, response, RESPONSE_BODY_USED_SLOT) {
        return Err(format!(
            "{context} rejected a Response whose body is already used."
        ));
    }
    if response_body_locked(scope, response) {
        return Err(format!(
            "{context} rejected a Response whose body is locked."
        ));
    }

    Ok((
        MaterializedResponseHead {
            body_is_null: if filtered_response_type {
                crate::network_host::body_source::filtered_response_internal_body_source_from_object(scope, response).is_none()
            } else {
                body_stream_object(scope, response).is_none()
            },
            metadata,
            status: status as u16,
            status_text,
            headers,
        },
        response,
    ))
}

pub(crate) fn materialize_response_object_head_for_service_worker_respond_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    context: &str,
) -> Result<(MaterializedResponseHead, v8::Local<'s, v8::Object>), String> {
    let (mut head, response) = materialize_response_object_head(scope, value, context)?;
    if head.metadata.response_type == FetchResponseFilter::OpaqueRedirect
        && let Some(internal_status) =
            response_slot_number(scope, response, RESPONSE_INTERNAL_STATUS_SLOT)
    {
        head.status = internal_status as u16;
        head.status_text =
            response_slot_string(scope, response, RESPONSE_INTERNAL_STATUS_TEXT_SLOT)
                .unwrap_or_default();
        head.headers = response_slot_object(scope, response, RESPONSE_INTERNAL_HEADERS_SLOT)
            .map(|headers| {
                moli_fetch::headers_from_byte_strings(&headers_list(scope, headers))
                    .expect("Headers contain ByteStrings")
            })
            .unwrap_or_default();
    }
    Ok((head, response))
}

/// Cache's ReadAllBytes rejection preserves the stream's original reason.
/// In particular an AbortError or author sentinel must not be stringified.
pub(crate) fn materialize_response_object_body_preserving_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    response: v8::Local<'s, v8::Object>,
    context: &str,
) -> Result<MaterializedResponseBody<'s>, v8::Local<'s, v8::Value>> {
    if response_metadata(scope, response)
        .is_some_and(|metadata| metadata.response_type == FetchResponseFilter::Error)
    {
        return Ok(MaterializedResponseBody::Ready(Vec::new()));
    }
    if body_stream_object(scope, response).is_none()
        && crate::network_host::body_source::filtered_response_internal_body_source_from_object(
            scope, response,
        )
        .is_none()
    {
        return Ok(MaterializedResponseBody::Ready(Vec::new()));
    }
    set_response_slot_bool(scope, response, RESPONSE_BODY_USED_SLOT, true);
    let consumption = consume_filtered_response_internal_body_value_from_object(
        scope,
        response,
        NetworkBodyConsumptionKind::Bytes,
    )
    .unwrap_or_else(|| {
        consume_network_body_value_from_object(scope, response, NetworkBodyConsumptionKind::Bytes)
    });
    Ok(match consumption {
        NetworkBodyConsumption::Ready(value) => {
            match materialized_body_bytes_from_value(scope, value) {
                Ok(bytes) => MaterializedResponseBody::Ready(bytes),
                Err(error) => MaterializedResponseBody::Failure(format!("{context} {error}")),
            }
        }
        NetworkBodyConsumption::Rejected(error) => return Err(error),
        NetworkBodyConsumption::Pending(promise) => MaterializedResponseBody::Pending(promise),
        NetworkBodyConsumption::Failed => MaterializedResponseBody::Failure(format!(
            "{context} requires a materialized Response body."
        )),
    })
}

pub(crate) fn materialize_response_object_body_with_chunk_sink<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    response: v8::Local<'s, v8::Object>,
    context: &str,
    sink: BodyChunkSink<'s>,
) -> (MaterializedResponseBody<'s>, Option<v8::Global<v8::Object>>) {
    set_response_slot_bool(scope, response, RESPONSE_BODY_USED_SLOT, true);
    let (consumption, stream_cancel_handle) = if let Some(consumption) =
        consume_filtered_response_internal_body_value_from_object_with_chunk_sink(
            scope,
            response,
            NetworkBodyConsumptionKind::Bytes,
            sink.clone(),
        ) {
        consumption
    } else {
        consume_network_body_value_from_object_with_chunk_sink(
            scope,
            response,
            NetworkBodyConsumptionKind::Bytes,
            sink,
        )
    };
    let body = match consumption {
        NetworkBodyConsumption::Ready(value) => {
            match materialized_body_bytes_from_value(scope, value) {
                Ok(bytes) => MaterializedResponseBody::Ready(bytes),
                Err(error) => MaterializedResponseBody::Failure(format!("{context} {error}")),
            }
        }
        NetworkBodyConsumption::Rejected(error) => MaterializedResponseBody::Failure(format!(
            "{context} failed to materialize Response body: {}",
            js_value_string(scope, error)
        )),
        NetworkBodyConsumption::Pending(promise) => MaterializedResponseBody::Pending(promise),
        NetworkBodyConsumption::Failed => MaterializedResponseBody::Failure(format!(
            "{context} requires a materialized Response body."
        )),
    };
    (body, stream_cancel_handle)
}

pub(crate) fn materialized_body_bytes_from_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Result<Vec<u8>, String> {
    crate::blob::buffer_source_bytes_from_value(scope, value)
        .ok_or_else(|| "failed to materialize Response body bytes.".to_owned())
}

fn js_value_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> String {
    value
        .to_string(scope)
        .map(|value| value.to_rust_string_lossy(scope))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown rejection".to_owned())
}

fn response_body_locked<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    response: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(body) = response_slot_value(scope, response, RESPONSE_BODY_SLOT) else {
        return false;
    };
    if body.is_null_or_undefined() {
        return false;
    }
    let Ok(stream) = v8::Local::<v8::Object>::try_from(body) else {
        return false;
    };
    if !web_api_interfaces::ReadableStream::is_instance(scope, stream) {
        return false;
    }
    stream
        .get(scope, crate::util::v8str(scope, "locked").into())
        .is_some_and(move |value| value.boolean_value(scope))
}
