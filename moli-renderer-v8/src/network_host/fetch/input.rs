use super::*;
use crate::network_host::request::{
    FetchArgs, RequestInitMembers, RequestInputSnapshot, request_body_already_used_error,
};
use crate::webidl;

/// Conversion can run author code. Finish it before a Window receiver is
/// revalidated, but defer URL and RequestInit resolution to its own settings.
pub(crate) struct FetchInput<'s> {
    request: RequestInputSnapshot,
    body_owner: Option<v8::Local<'s, v8::Object>>,
    init: RequestInitMembers<'s>,
    body: Option<PreparedBodyInit>,
}

impl<'s> FetchInput<'s> {
    pub(crate) fn inherits_signal(&self) -> bool {
        self.init.signal.is_none()
    }

    pub(crate) fn convert(
        scope: &mut v8::PinScope<'s, '_>,
        args: &v8::FunctionCallbackArguments<'s>,
    ) -> Result<Self, FetchArgumentError> {
        let FetchArgs { input, init } = webidl::try_parse_args::<FetchArgs>(scope, args)?;
        let (mut request, source) = input.materialize(scope)?;
        // Only read an input stream when RequestInit leaves it in place.
        // An override can replace even a locked or previously used body.
        let body_owner = source
            .filter(|owner| !init.body_is_present() && body_stream_object(scope, *owner).is_some());
        if let Some(owner) = body_owner
            && !request.body_unusable
        {
            let has_blob_upload =
                crate::network_host::body_source::network_body_has_blob_upload(scope, owner);
            request.body = try_network_body_bytes_from_object(scope, owner)
                .map_err(|_| {
                    webidl::WebIdlError::custom_message("Failed to materialize request body")
                })?
                .map(|bytes| moli_fetch::RequestBody::buffered(bytes.into(), has_blob_upload));
        }
        let body = init
            .body
            .map(|value| body_init(scope, value, webidl::Context::member("RequestInit", "body")))
            .transpose()?
            .flatten();
        // Legacy request-like objects have not passed RequestInit conversion.
        // An explicit signal (including null) replaces their signal.
        if init.signal.is_none()
            && let Some(signal) = &request.signal
        {
            let signal = v8::Local::new(scope, signal);
            webidl::convert::<crate::abort_signal_route::ResolvedAbortSignal>(
                scope,
                signal.into(),
                webidl::Context::member("Request", "signal"),
            )?;
        }
        Ok(Self {
            request,
            body_owner,
            init,
            body,
        })
    }

    pub(crate) fn resolve(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        base_url: &url::Url,
        interface: Option<&'static str>,
    ) -> Result<ResolvedFetchInput<'s>, FetchArgumentError> {
        let Self {
            mut request,
            body_owner,
            init,
            body,
        } = self;
        let resolved_url = resolve_context_url(base_url, request.url.as_str(), None)?;
        request.url.validate_credentials(&resolved_url)?;
        let duplex_present = init.duplex.is_some();
        let headers_present = init.headers.is_some();
        request.apply_init(scope, init)?;
        let guard = if request.mode == moli_fetch::RequestMode::NoCors {
            if !moli_fetch::is_cors_safelisted_method(&request.method) {
                return Err(FetchArgumentError::UnsupportedNoCorsMethod {
                    method: request.method,
                    interface,
                });
            }
            HeadersGuard::RequestNoCors
        } else {
            HeadersGuard::Request
        };
        request.validate_body_method(
            body.is_some() || body_owner.is_some() || request.body.is_some(),
        )?;
        let body_source_is_null = match &body {
            Some(body) => matches!(&body.source, PreparedBodySource::Stream(_)),
            None => body_owner
                .is_some_and(|owner| network_body_source_from_object(scope, owner).is_none()),
        };
        let mut body_stream = None;
        if let Some(body) = body {
            append_default_body_content_type(&mut request.headers, body.content_type.as_deref());
            request.body = Some(match body.source {
                PreparedBodySource::Stream(stream) => {
                    body_stream = Some(stream);
                    request.validate_stream_body(duplex_present)?;
                    bytes::Bytes::new().into()
                }
                source => source.into_request_body(scope)?,
            });
        } else if let Some(owner) = body_owner {
            body_stream =
                body_stream_object(scope, owner).map(|stream| v8::Global::new(scope, stream));
            if body_source_is_null {
                request.validate_stream_mode()?;
            }
            if request.body_unusable {
                return Err(request_body_already_used_error().into());
            }
        }
        if headers_present || request.mode == moli_fetch::RequestMode::NoCors {
            request.headers = filter_headers_for_guard(&request.headers, guard);
        }
        Ok(ResolvedFetchInput {
            resolved_url,
            request,
            body_owner,
            body_stream,
            body_source_is_null,
        })
    }
}

pub(crate) struct ResolvedFetchInput<'s> {
    resolved_url: url::Url,
    request: RequestInputSnapshot,
    body_owner: Option<v8::Local<'s, v8::Object>>,
    body_stream: Option<v8::Global<v8::Object>>,
    body_source_is_null: bool,
}

pub(crate) struct FetchUpload {
    pub(crate) stream: Option<v8::Global<v8::Object>>,
    pub(crate) source_is_null: bool,
    pub(crate) locked: bool,
}

impl<'s> ResolvedFetchInput<'s> {
    /// Commit body ownership only after all fallible preparation succeeds.
    pub(crate) fn into_request(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Result<(url::Url, RequestInputSnapshot, FetchUpload), FetchArgumentError> {
        let locked = if let Some(owner) = self.body_owner {
            mark_request_input_body_used_for_fetch(scope, owner)?
        } else {
            false
        };
        let upload = FetchUpload {
            stream: self.body_stream,
            source_is_null: self.body_source_is_null,
            locked,
        };
        Ok((self.resolved_url, self.request, upload))
    }
}
