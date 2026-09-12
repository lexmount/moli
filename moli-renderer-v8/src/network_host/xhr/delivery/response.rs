use super::super::events::{
    xhr_dispatch_progress_event_with_length_computable, xhr_is_aborted, xhr_is_async,
};
use super::super::*;
use crate::types::{XhrDocumentMetadata, XhrStreamingDecoder, XhrTextDecoder};
use moli_encoding::{XhrResponseDecoder, XhrResponseTextKind, encoding_for_label};
use moli_web_mime::{extract_response_mime_type, parse_mime_type};

pub(crate) fn apply_xhr_response(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    response: Response,
) {
    let (head, body) = response.into_body();
    apply_xhr_response_body_source(scope, xhr, head, body);
}

pub(crate) fn apply_xhr_response_body_source(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    head: moli_fetch::ResponseHead,
    body: moli_fetch::ResponseBody,
) {
    apply_xhr_response_body_source_with_status_text(scope, xhr, head, body, None);
}

pub(crate) fn apply_xhr_response_body_source_with_status_text(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    head: moli_fetch::ResponseHead,
    body: moli_fetch::ResponseBody,
    status_text: Option<&str>,
) {
    apply_xhr_response_body_source_with_mode(
        scope,
        xhr,
        head,
        body,
        status_text,
        XhrResponseDeliveryMode::Buffered,
    );
}

pub(crate) enum XhrStreamingBody {
    DecodedText {
        tail: String,
        document: Option<XhrDocumentMetadata>,
        loaded: usize,
    },
    Document {
        source: Option<(String, XhrDocumentMetadata)>,
        loaded: usize,
    },
    Blob(moli_file_api::BlobData),
    Materialized(moli_fetch::ResponseBody),
}

pub(crate) fn xhr_response_accepts_lazy_blob(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
) -> bool {
    xhr_response_type(scope, xhr) == XmlHttpRequestResponseType::Blob
}

pub(crate) fn apply_xhr_streaming_response_body_source(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    head: moli_fetch::ResponseHead,
    body: XhrStreamingBody,
    internal_id: u64,
) {
    if !super::progress::flush_xhr_streaming_progress(scope, xhr, internal_id) {
        return;
    }
    let mode = XhrResponseDeliveryMode::Streaming { internal_id };
    let (text, document, loaded) = match body {
        XhrStreamingBody::DecodedText {
            tail,
            document,
            loaded,
        } => {
            // Deferred progress must see the pre-EOF text. Only DONE sees the
            // decoder's final output, including any incomplete trailing sequence.
            let Some(text) = xhr_text_with_suffix(scope, xhr, &tail) else {
                super::apply_xhr_streaming_failure(scope, xhr, internal_id);
                return;
            };
            (XhrText::Streamed(text), document, loaded)
        }
        XhrStreamingBody::Document { source, loaded } => {
            let (text, document) = source.unzip();
            (
                XhrText::Buffered(text.unwrap_or_default()),
                document,
                loaded,
            )
        }
        XhrStreamingBody::Blob(data) => {
            let loaded = data.len();
            let mime_type = xhr_response_blob_mime_type(scope, xhr, &head.headers);
            let value = blob::build_blob_object_from_data(scope, data, mime_type)
                .map(Into::into)
                .unwrap_or_else(|| v8::undefined(scope).into());
            return apply_xhr_response_prebuilt_value(
                scope,
                xhr,
                head,
                XmlHttpRequestResponseType::Blob,
                value,
                loaded,
                None,
                mode,
            );
        }
        XhrStreamingBody::Materialized(body) => {
            return apply_xhr_response_body_source_with_mode(scope, xhr, head, body, None, mode);
        }
    };

    let Some(response_type) = prepare_xhr_response(scope, xhr, &head, None, mode) else {
        return;
    };
    let value = xhr_decoded_text_value(scope, xhr, &head.headers, response_type, text, document);
    let progress = xhr_response_progress(&head, loaded as f64);
    finish_xhr_response(scope, xhr, response_type, value, progress, mode);
}

fn apply_xhr_response_body_source_with_mode(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    head: moli_fetch::ResponseHead,
    body: moli_fetch::ResponseBody,
    status_text: Option<&str>,
    mode: XhrResponseDeliveryMode,
) {
    let body_bytes = body
        .try_into_materialized_bytes()
        .expect("XHR response body should remain materialized at the V8 boundary");
    apply_xhr_response_body(scope, xhr, head, body_bytes, status_text, mode);
}

#[derive(Clone, Copy)]
enum XhrResponseDeliveryMode {
    Buffered,
    Streaming { internal_id: u64 },
}

#[derive(Clone, Copy)]
struct XhrResponseProgress {
    loaded: f64,
    length_computable: bool,
    total: f64,
}

fn apply_xhr_response_body(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    head: moli_fetch::ResponseHead,
    body_bytes: Vec<u8>,
    status_text: Option<&str>,
    mode: XhrResponseDeliveryMode,
) {
    // Fulfilled and worker responses can bypass the HTTP transport's body
    // filtering. Discard forbidden bytes before decoding any response type.
    let body_bytes = if xhr_response_has_null_body(scope, xhr, &head) {
        Vec::new()
    } else {
        body_bytes
    };
    let Some(response_type) = prepare_xhr_response(scope, xhr, &head, status_text, mode) else {
        return;
    };
    let loaded = body_bytes.len() as f64;
    let progress = xhr_response_progress(&head, loaded);
    let response_val: v8::Local<'_, v8::Value> = match response_type {
        XmlHttpRequestResponseType::Json => parse_xhr_json_response(scope, &body_bytes),
        XmlHttpRequestResponseType::Document => {
            let document = parse_xhr_response_document(
                scope,
                xhr,
                &head,
                &body_text,
                response_type,
                character_set,
            );
            set_xhr_state_value(scope, xhr, XHR_RESPONSE_XML_SLOT, document);
            document
        }
        XmlHttpRequestResponseType::ArrayBuffer => blob::array_buffer_from_bytes(scope, body_bytes)
            .map(|value| value.into())
            .unwrap_or_else(|| v8::undefined(scope).into()),
        XmlHttpRequestResponseType::Blob => {
            let mime_type = xhr_response_blob_mime_type(scope, xhr, &head.headers);
            blob::build_blob_object(scope, body_bytes, mime_type)
                .map(|value| value.into())
                .unwrap_or_else(|| v8::undefined(scope).into())
        }
        XmlHttpRequestResponseType::Default
        | XmlHttpRequestResponseType::Text
        | XmlHttpRequestResponseType::Document => {
            if let Some(mut decoder) = xhr_text_decoder(scope, xhr, &head.headers, response_type) {
                let text = decoder.inner.push(&body_bytes);
                let (text, document) = decoder.finish(text);
                xhr_decoded_text_value(
                    scope,
                    xhr,
                    &head,
                    &body_text,
                    response_type,
                    XhrText::Buffered(text),
                    document,
                )
            } else {
                v8::null(scope).into()
            }
        }
    };
    finish_xhr_response(scope, xhr, response_type, response_val, progress, mode);
}

enum XhrText<'s> {
    Buffered(String),
    Streamed(v8::Local<'s, v8::String>),
}

fn xhr_decoded_text_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    xhr: v8::Local<'_, v8::Object>,
    headers: &[(String, Vec<u8>)],
    response_type: XmlHttpRequestResponseType,
    text: XhrText<'s>,
    document: Option<XhrDocumentMetadata>,
) -> v8::Local<'s, v8::Value> {
    if matches!(
        response_type,
        XmlHttpRequestResponseType::Default | XmlHttpRequestResponseType::Document
    ) {
        let document = match document {
            Some(metadata) => parse_xhr_response_document(scope, &text, headers, &metadata),
            None => v8::null(scope).into(),
        };
        if response_type == XmlHttpRequestResponseType::Document {
            return document;
        }
        set_xhr_state_value(scope, xhr, XHR_RESPONSE_XML_SLOT, document);
    }
    match text {
        XhrText::Buffered(text) => v8_string(scope, &text)
            .map(Into::into)
            .unwrap_or_else(|| v8::undefined(scope).into()),
        XhrText::Streamed(text) => text.into(),
    }
}

fn parse_xhr_json_response<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: &[u8],
) -> v8::Local<'s, v8::Value> {
    // XHR JSON uses UTF-8 regardless of MIME overrides and consumes exactly
    // one leading UTF-8 BOM. Parse failures produce null, not a script error.
    let text = moli_encoding::decode_utf8(bytes);
    v8::tc_scope!(let scope, scope);
    v8_string(scope, &text)
        .and_then(|text| v8::json::parse(scope, text))
        .unwrap_or_else(|| v8::null(scope).into())
}

fn apply_xhr_response_prebuilt_value(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    head: moli_fetch::ResponseHead,
    response_type: XmlHttpRequestResponseType,
    response_val: v8::Local<'_, v8::Value>,
    loaded: usize,
    status_text: Option<&str>,
    mode: XhrResponseDeliveryMode,
) {
    let Some(_) = prepare_xhr_response(scope, xhr, &head, status_text, mode) else {
        return;
    };
    let progress = xhr_response_progress(&head, loaded as f64);
    finish_xhr_response(scope, xhr, response_type, response_val, progress, mode);
}

/// Returns whether the transport state should remain registered.
pub(crate) fn apply_xhr_streaming_response_head(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    head: &moli_fetch::ResponseHead,
    internal_id: u64,
) -> bool {
    if !super::progress::xhr_stream_is_current(scope, xhr, internal_id) {
        return false;
    }
    set_xhr_response_head(scope, xhr, head, None);
    super::super::events::xhr_fire_readystatechange(scope, xhr, XhrReadyState::HeadersReceived);
    if scope.is_execution_terminating()
        || !super::progress::xhr_stream_is_current(scope, xhr, internal_id)
    {
        return false;
    }
    if xhr_response_has_null_body(scope, xhr, head) {
        // XHR handles a null body's end immediately after HEADERS_RECEIVED.
        // Keep transport bookkeeping alive, but retire this XHR delivery so
        // subsequent chunks and terminal errors cannot alter its response.
        let generation = xhr_state_number_property(scope, xhr, XHR_OPEN_GENERATION_SLOT);
        apply_xhr_streaming_response_body_source(
            scope,
            xhr,
            head.clone(),
            moli_fetch::ResponseBody::materialized_bytes(Vec::new()),
            internal_id,
        );
        return !scope.is_execution_terminating()
            && !xhr_is_aborted(scope, xhr)
            && xhr_state_number_property(scope, xhr, XHR_OPEN_GENERATION_SLOT) == generation;
    }
    true
}

fn xhr_text_with_suffix<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    xhr: v8::Local<'_, v8::Object>,
    suffix: &str,
) -> Option<v8::Local<'s, v8::String>> {
    let prefix = xhr_state_value(scope, xhr, XHR_RESPONSE_TEXT_SLOT)
        .and_then(|value| v8::Local::<v8::String>::try_from(value).ok())
        .unwrap_or_else(|| v8::String::empty(scope));
    if suffix.is_empty() {
        return Some(prefix);
    }
    let suffix = v8_string(scope, suffix)?;
    v8::String::concat(scope, prefix, suffix)
}

pub(crate) fn apply_xhr_streaming_response_chunk(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    internal_id: u64,
    decoded_text: &str,
    loaded: usize,
    total: Option<usize>,
) -> bool {
    if !super::progress::xhr_stream_is_current(scope, xhr, internal_id) {
        return false;
    }
    if !decoded_text.is_empty() {
        let Some(text) = xhr_text_with_suffix(scope, xhr, decoded_text) else {
            super::apply_xhr_streaming_failure(scope, xhr, internal_id);
            return false;
        };
        set_xhr_state_value(scope, xhr, XHR_RESPONSE_TEXT_SLOT, text.into());
        set_xhr_state_value(scope, xhr, XHR_RESPONSE_SLOT, text.into());
    }

    super::progress::dispatch_or_defer_xhr_streaming_progress(
        scope,
        xhr,
        internal_id,
        loaded,
        total,
    )
}

fn prepare_xhr_response(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    head: &moli_fetch::ResponseHead,
    status_text: Option<&str>,
    mode: XhrResponseDeliveryMode,
) -> Option<XmlHttpRequestResponseType> {
    if let XhrResponseDeliveryMode::Streaming { internal_id } = mode
        && !super::progress::xhr_stream_is_current(scope, xhr, internal_id)
    {
        return None;
    }
    super::cancel_xhr_timeout(scope, xhr);
    super::clear_xhr_timeout_start(scope, xhr);
    clear_xhr_active_request(scope, xhr);
    if xhr_is_aborted(scope, xhr) {
        return None;
    }
    if matches!(mode, XhrResponseDeliveryMode::Buffered) {
        set_xhr_response_head(scope, xhr, head, status_text);
        if xhr_is_async(scope, xhr) {
            let generation = xhr_state_number_property(scope, xhr, XHR_OPEN_GENERATION_SLOT);
            super::super::events::xhr_fire_readystatechange(
                scope,
                xhr,
                XhrReadyState::HeadersReceived,
            );
            if scope.is_execution_terminating()
                || xhr_is_aborted(scope, xhr)
                || xhr_state_number_property(scope, xhr, XHR_OPEN_GENERATION_SLOT) != generation
            {
                return None;
            }
        }
    }
    Some(xhr_response_type(scope, xhr))
}

fn set_xhr_response_head(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    head: &moli_fetch::ResponseHead,
    status_text: Option<&str>,
) {
    set_xhr_state_number(scope, xhr, XHR_STATUS_SLOT, head.status as f64);
    set_xhr_state_string(
        scope,
        xhr,
        XHR_STATUS_TEXT_SLOT,
        status_text.unwrap_or_else(|| head.status_text()),
    );
    let response_url = xhr_response_url(head);
    set_xhr_state_string(scope, xhr, XHR_RESPONSE_URL_SLOT, response_url.as_str());

    // All delivery paths expose the same filtered header list, including
    // synchronous workers and responses fulfilled without HTTP transport.
    // Keep head.headers intact for MIME processing and network metadata.
    let headers = super::super::header_surface::xhr_response_headers_for_script(&head.headers);
    let headers_json = serde_json::to_string(&headers).unwrap_or_else(|_| "[]".to_owned());
    set_xhr_state_string(scope, xhr, XHR_RESPONSE_HEADERS_SLOT, &headers_json);
}

fn finish_xhr_response(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    response_type: XmlHttpRequestResponseType,
    response_val: v8::Local<'_, v8::Value>,
    progress: XhrResponseProgress,
    mode: XhrResponseDeliveryMode,
) {
    match response_type {
        XmlHttpRequestResponseType::Default => {}
        XmlHttpRequestResponseType::Document => {
            set_xhr_state_value(scope, xhr, XHR_RESPONSE_XML_SLOT, response_val);
        }
        _ => set_xhr_state_value(scope, xhr, XHR_RESPONSE_XML_SLOT, v8::null(scope).into()),
    }

    let dispatch_intermediate_events =
        matches!(mode, XhrResponseDeliveryMode::Buffered) && xhr_is_async(scope, xhr);
    if matches!(
        response_type,
        XmlHttpRequestResponseType::Default | XmlHttpRequestResponseType::Text
    ) {
        set_xhr_state_value(scope, xhr, XHR_RESPONSE_TEXT_SLOT, response_val);
    } else {
        set_xhr_state_string(scope, xhr, XHR_RESPONSE_TEXT_SLOT, "");
    }
    set_xhr_state_value(scope, xhr, XHR_RESPONSE_SLOT, response_val);
    if dispatch_intermediate_events && progress.loaded > 0.0 {
        super::super::events::xhr_fire_readystatechange(scope, xhr, XhrReadyState::Loading);
        if scope.is_execution_terminating() {
            return;
        }
        if xhr_is_aborted(scope, xhr) {
            return;
        }
    }
    // A zero-byte stream has no chunk that could have dispatched progress.
    // It still needs the end-of-body event, without synthesizing LOADING.
    if xhr_is_async(scope, xhr)
        && (matches!(mode, XhrResponseDeliveryMode::Buffered) || progress.loaded == 0.0)
    {
        xhr_dispatch_progress_event_with_length_computable(
            scope,
            xhr,
            "progress",
            progress.length_computable,
            progress.loaded,
            progress.total,
        );
        if scope.is_execution_terminating() {
            return;
        }
        if xhr_is_aborted(scope, xhr) {
            return;
        }
    }
    super::super::events::xhr_fire_readystatechange(scope, xhr, XhrReadyState::Done);
    if scope.is_execution_terminating() {
        return;
    }
    if xhr_is_aborted(scope, xhr) {
        return;
    }

    xhr_dispatch_progress_event_with_length_computable(
        scope,
        xhr,
        "load",
        progress.length_computable,
        progress.loaded,
        progress.total,
    );
    if scope.is_execution_terminating() {
        return;
    }
    xhr_dispatch_progress_event_with_length_computable(
        scope,
        xhr,
        "loadend",
        progress.length_computable,
        progress.loaded,
        progress.total,
    );
}

fn xhr_response_progress(head: &moli_fetch::ResponseHead, loaded: f64) -> XhrResponseProgress {
    if matches!(head.final_url.scheme(), "data" | "blob") {
        return XhrResponseProgress {
            loaded,
            length_computable: loaded > 0.0,
            total: loaded,
        };
    }

    let total = identity_encoded_content_length(&head.headers)
        .filter(|value| *value > 0)
        .map(|value| value as f64);
    XhrResponseProgress {
        loaded,
        length_computable: total.is_some(),
        total: total.unwrap_or(0.0),
    }
}

fn identity_encoded_content_length(headers: &[(String, Vec<u8>)]) -> Option<u64> {
    let headers = moli_fetch::headers_to_byte_strings(headers);
    let cannot_compare_delivered_body_length = headers.iter().any(|(name, value)| {
        (name.eq_ignore_ascii_case("content-encoding")
            && !value.trim().eq_ignore_ascii_case("identity"))
            || name.eq_ignore_ascii_case("transfer-encoding")
    });
    if cannot_compare_delivered_body_length {
        return None;
    }

    let mut values = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .flat_map(|(_, value)| value.split(','))
        .map(|value| value.trim().parse::<u64>());
    let first = values.next()?.ok()?;
    values
        .all(|value| value.ok() == Some(first))
        .then_some(first)
}

fn xhr_response_type(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
) -> XmlHttpRequestResponseType {
    xhr_state_string_property(scope, xhr, XHR_RESPONSE_TYPE_SLOT)
        .as_deref()
        .and_then(XmlHttpRequestResponseType::parse)
        .unwrap_or(XmlHttpRequestResponseType::Default)
}

pub(crate) fn xhr_streaming_text_decoder(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    headers: &[(String, Vec<u8>)],
) -> XhrStreamingDecoder {
    let response_type = xhr_response_type(scope, xhr);
    if matches!(
        response_type,
        XmlHttpRequestResponseType::Json
            | XmlHttpRequestResponseType::ArrayBuffer
            | XmlHttpRequestResponseType::Blob
    ) {
        return XhrStreamingDecoder::Bytes;
    }
    match xhr_text_decoder(scope, xhr, headers, response_type) {
        Some(decoder) if response_type == XmlHttpRequestResponseType::Document => {
            XhrStreamingDecoder::Document {
                decoder,
                source: String::new(),
            }
        }
        Some(decoder) => XhrStreamingDecoder::Text(decoder),
        None => XhrStreamingDecoder::NullDocument,
    }
}

fn xhr_text_decoder(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    headers: &[(String, Vec<u8>)],
    response_type: XmlHttpRequestResponseType,
) -> Option<XhrTextDecoder> {
    let override_mime = xhr_state_string_property(scope, xhr, XHR_OVERRIDE_MIME_TYPE_SLOT)
        .as_deref()
        .and_then(parse_mime_type);
    // Extract the response MIME once, including repeated Content-Type fields.
    // The parser must use the same decision as the byte decoder.
    let response_mime = extract_response_mime_type(headers);
    let charset = override_mime
        .as_ref()
        .and_then(|mime| mime.parameter("charset"))
        .filter(|label| !label.is_empty())
        .or_else(|| response_mime.as_ref()?.parameter("charset"));
    let mime = override_mime
        .as_ref()
        .or(response_mime.as_ref())
        .map(|mime| mime.essence())
        .unwrap_or_else(|| "text/xml".to_owned());
    let kind = xhr_text_kind(response_type, &mime)?;
    Some(XhrTextDecoder {
        inner: XhrResponseDecoder::new(kind, charset.and_then(encoding_for_label)),
        document_mime: matches!(kind, XhrResponseTextKind::Html | XhrResponseTextKind::Xml)
            .then_some(mime),
    })
}

fn xhr_text_kind(
    response_type: XmlHttpRequestResponseType,
    mime: &str,
) -> Option<XhrResponseTextKind> {
    match response_type {
        XmlHttpRequestResponseType::Document if mime == "text/html" => {
            Some(XhrResponseTextKind::Html)
        }
        XmlHttpRequestResponseType::Default | XmlHttpRequestResponseType::Document
            if matches!(mime, "text/xml" | "application/xml") || mime.ends_with("+xml") =>
        {
            Some(XhrResponseTextKind::Xml)
        }
        XmlHttpRequestResponseType::Default | XmlHttpRequestResponseType::Text => {
            Some(XhrResponseTextKind::Text)
        }
        // Other MIME types have no document to parse. Keep progress and the
        // network capture without decoding or materializing a response string.
        _ => None,
    }
}

fn xhr_response_url(head: &moli_fetch::ResponseHead) -> &url::Url {
    head.redirect_chain
        .last()
        .map(|redirect| &redirect.to_url)
        .unwrap_or(&head.final_url)
}

fn parse_xhr_response_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    xhr: v8::Local<'_, v8::Object>,
    head: &moli_fetch::ResponseHead,
    body_text: &str,
    response_type: XmlHttpRequestResponseType,
    character_set: &str,
) -> v8::Local<'s, v8::Value> {
    // An empty HTML body can create a Document, but a null body cannot.
    if xhr_response_has_null_body(scope, xhr, head) {
        return v8::null(scope).into();
    }
    // XHR defaults a missing or invalid response MIME type to text/xml.
    // Its XML MIME types include any +xml subtype, unlike DOMParser's enum.
    let mime = xhr_response_mime_essence(scope, xhr, &head.headers)
        .unwrap_or_else(|| "text/xml".to_owned());
    let is_xml = matches!(mime.as_str(), "text/xml" | "application/xml") || mime.ends_with("+xml");
    let is_html = is_html_document_mime(&mime);
    if (!is_xml && !is_html) || (is_html && response_type != XmlHttpRequestResponseType::Document) {
        return v8::null(scope).into();
    }
    build_xhr_response_document(scope, xhr, head, body_text, &mime, character_set)
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into())
}

fn xhr_response_has_null_body(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    head: &moli_fetch::ResponseHead,
) -> bool {
    let method = xhr_state_string_property(scope, xhr, XHR_METHOD_SLOT).unwrap_or_default();
    response_has_null_body(&method, head.status)
}

fn build_xhr_response_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    xhr: v8::Local<'_, v8::Object>,
    head: &moli_fetch::ResponseHead,
    body_text: &str,
    mime: &str,
    character_set: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let xhr = v8::Global::new(scope, xhr);
    let xhr = v8::Local::new(scope, xhr);
    let context = xhr.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let host_ptr = context_host_ptr_from_global_bridge(scope)?;
    let host = unsafe { &*host_ptr };
    let binding = xhr_execution_context_binding(scope, host, xhr)?;
    let origin_document_handle = match binding.dispatch_scope() {
        crate::native_bridge::OwnerDispatchScope::Top => host.document_handle(),
        crate::native_bridge::OwnerDispatchScope::Child(handle) => {
            host.child_browsing_context_document_handle(handle)?
        }
        crate::native_bridge::OwnerDispatchScope::LightweightPopup(popup_id) => {
            host.lightweight_popup_document_handle(popup_id)?
        }
    };
    let origin_document = unsafe { &mut *host_ptr }.native_bridge_mut().wrap_handle(
        scope,
        host_ptr,
        origin_document_handle,
    )?;
    let response_url = xhr_response_url(head).clone();
    let document = if is_html_document_mime(mime) {
        dom_parser::parse_detached_html_document_from_source_with_encoding(
            scope,
            response_url,
            body_text,
            Some(character_set),
        )
    } else {
        dom_parser::parse_detached_xml_document_from_source(
            scope,
            response_url,
            body_text,
            mime,
            dom_parser::XmlParseErrorBehavior::ReturnNone,
        )
    }?;
    let (runtime_ptr, document_handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, document)
            .ok()?;
    // Source metadata belongs to this response Document, independently of
    // the requesting Document and any later reuse of the XHR object.
    let dom = unsafe { &mut *runtime_ptr }.dom_host_mut();
    dom.set_document_character_set_for_handle(document_handle, character_set);
    dom.set_document_source_last_modified_for_handle(
        document_handle,
        crate::document_last_modified::document_last_modified_from_headers(&head.headers),
    );
    // The response URL controls relative URL resolution; its origin does not
    // replace the XHR environment's origin (including for CORS responses).
    crate::native_bridge::document::inherit_detached_document_origin(
        scope,
        document,
        origin_document,
    );
    Some(document)
}

fn xhr_response_blob_mime_type(
    scope: &mut v8::PinScope<'_, '_>,
    xhr: v8::Local<'_, v8::Object>,
    headers: &[(String, Vec<u8>)],
) -> String {
    // overrideMimeType already stores a parsed and serialized MIME record.
    // Native response Blobs use that record, not Blob constructor normalization.
    xhr_state_string_property(scope, xhr, XHR_OVERRIDE_MIME_TYPE_SLOT)
        .filter(|mime| !mime.is_empty())
        .or_else(|| extract_response_mime_type(headers).map(|mime| mime.to_string()))
        .unwrap_or_else(|| "text/xml".to_owned())
}

#[cfg(test)]
mod tests {
    use super::{XmlHttpRequestResponseType, xhr_text_kind};

    #[test]
    fn xhr_unsupported_document_mime_needs_no_decoder() {
        for mime in ["text/plain", "application/octet-stream"] {
            assert!(xhr_text_kind(XmlHttpRequestResponseType::Document, mime).is_none());
            assert!(xhr_text_kind(XmlHttpRequestResponseType::Default, mime).is_some());
        }
    }
}
