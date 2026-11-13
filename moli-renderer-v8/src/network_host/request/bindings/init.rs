use super::super::input::{RequestInputSnapshot, request_body_already_used_error};
use super::*;
use crate::webidl;

pub(super) enum RequestBody<'s> {
    Extracted(PreparedBodySource),
    Inherited {
        stream: v8::Local<'s, v8::Object>,
        source: Option<v8::Local<'s, v8::Object>>,
    },
}

impl<'s> RequestBody<'s> {
    pub(super) fn into_stream(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: v8::Local<'s, v8::Object>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        match self {
            Self::Extracted(body) => body.into_body_stream(scope, owner),
            Self::Inherited { stream, source } => {
                let proxy = crate::context_bootstrap::proxy_fetch_body_stream(scope, stream)?;
                if let Some(source) = source {
                    body_source::set_network_body_stream_source(scope, owner, source);
                }
                Some(proxy)
            }
        }
    }
}

pub(super) struct ConstructedRequest<'s> {
    pub(super) url: String,
    pub(super) router_race_event_id: Option<crate::service_worker_runtime::ServiceWorkerEventId>,
    pub(super) request: RequestInputSnapshot,
    pub(super) body: Option<RequestBody<'s>>,
}

pub(super) fn construct_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: RequestConstructorArgs<'s>,
    child_handle: Option<crate::document_runtime::DomHandle>,
    base_url: Option<url::Url>,
) -> Result<ConstructedRequest<'s>, webidl::WebIdlError> {
    let (mut request, source) = args.input.materialize(scope)?;
    let url = request.url.constructor_url(scope, child_handle, base_url)?;
    let has_init = args.init.has_any_member();
    // A new abort source owns a different fetch lifetime.
    let router_race_event_id = source
        .filter(|_| args.init.signal.is_none())
        .and_then(|input| request_static_router_race_id(scope, input));
    let duplex_present = args.init.duplex.is_some();
    let override_body = args.init.body.filter(|value| !value.is_null());
    request.apply_init(scope, args.init)?;
    if request.mode == moli_fetch::RequestMode::NoCors
        && !moli_fetch::is_cors_safelisted_method(&request.method)
    {
        return Err(webidl::WebIdlError::custom_message(
            "Request method is unsupported in no-cors mode.",
        ));
    }
    // Empty dictionaries preserve an internal request's privileged headers.
    if has_init {
        request.headers = filter_headers_for_guard(
            &request.headers,
            request_headers_guard_for_mode(request.mode.as_ref()),
        );
    }
    let body = if let Some(value) = override_body {
        request.validate_body_method(true)?;
        let body = body_init(scope, value, webidl::Context::member("RequestInit", "body"))?;
        if let Some(body) = body {
            if matches!(body.source, PreparedBodySource::Stream(_)) {
                request.validate_stream_body(duplex_present)?;
            }
            append_default_body_content_type(&mut request.headers, body.content_type.as_deref());
            Some(RequestBody::Extracted(body.source))
        } else {
            None
        }
    } else if let Some(input) = source {
        if request.body_unusable {
            return Err(request_body_already_used_error());
        }
        if let Some(stream) = body_stream_object(scope, input) {
            request.validate_body_method(true)?;
            let source = network_body_source_from_object(scope, input);
            if source.is_none() {
                request.validate_stream_mode()?;
            }
            Some(RequestBody::Inherited { stream, source })
        } else {
            None
        }
    } else {
        request.validate_body_method(request.body.is_some())?;
        request.body.take().map(|bytes| {
            RequestBody::Extracted(PreparedBodySource::buffered(
                bytes.bytes().clone(),
                bytes.has_blob_upload(),
            ))
        })
    };
    Ok(ConstructedRequest {
        url,
        request,
        body,
        router_race_event_id,
    })
}
