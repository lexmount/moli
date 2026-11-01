use super::input::{
    RequestInfo, RequestInputSnapshot, normalize_fetch_request_method, normalize_request_referrer,
};
use super::*;
use crate::webidl;
use moli_fetch::RequestMode;
use moli_webapi::fetch_request::RequestCacheWebIdl;
pub(crate) use moli_webapi::fetch_request::RequestInitMembers;
use moli_webidl::WebIdlEnumSnapshot;

/// Fetch rejects with the original conversion exception, including primitive
/// values. Keep the catch boundary around argument conversion, before a body
/// is consumed or any request is dispatched.
pub(crate) fn convert_fetch_arguments<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    convert: impl FnOnce(&mut v8::PinScope<'s, '_>) -> Result<T, FetchArgumentError>,
) -> Result<T, v8::Local<'s, v8::Value>> {
    let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
    let mut conversion_scope = try_catch.init();
    let result = convert(&mut conversion_scope);
    if !conversion_scope.has_caught()
        && let Err(error) = &result
    {
        // WebIDL's PendingException already carries an exception through V8;
        // only ordinary validation failures need a new TypeError here.
        error.throw(&mut conversion_scope);
    }
    if conversion_scope.has_caught() {
        let exception = conversion_scope
            .exception()
            .unwrap_or_else(|| v8::undefined(&conversion_scope).into());
        conversion_scope.reset();
        return Err(exception);
    }
    result.map_err(|_| v8::undefined(&conversion_scope).into())
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "fetch")]
pub(crate) struct FetchArgs<'s> {
    #[webidl(
        required,
        converter = "raw",
        missing_message = "fetch: Argument 1 is required"
    )]
    pub(crate) input: RequestInfo<'s>,
    #[webidl(dictionary)]
    pub(crate) init: RequestInitMembers<'s>,
}

impl RequestInputSnapshot {
    /// Apply a converted dictionary to the input request before transferring
    /// its body or observing its signal. Relative referrers use the receiver's
    /// settings, even when fetch was borrowed from another window.
    pub(in crate::network_host) fn apply_init(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        init: RequestInitMembers<'_>,
    ) -> Result<(), webidl::WebIdlError> {
        if init.window.is_some_and(|value| !value.is_null()) {
            return Err(webidl::WebIdlError::custom_message(
                "RequestInit's window member must be null",
            ));
        }
        if init.has_any_member() {
            self.is_history_navigation = false;
            self.is_reload_navigation = false;
            if self.mode == RequestMode::Navigate {
                self.mode = RequestMode::SameOrigin;
            }
            self.referrer = match init.referrer {
                Some(value) => normalize_request_referrer(scope, &value).map_err(|_| {
                    webidl::WebIdlError::custom_message("Request referrer is not a valid URL")
                })?,
                None => "about:client".to_owned(),
            };
            self.referrer_policy = init
                .referrer_policy
                .map(|policy| policy.snapshot_token().to_owned())
                .unwrap_or_default();
        }
        if let Some(mode) = init.mode {
            if mode.0 == RequestMode::Navigate {
                return Err(webidl::WebIdlError::custom_message(
                    "Cannot construct a Request with mode navigate",
                ));
            }
            self.mode = mode.0;
        }
        if let Some(credentials) = init.credentials_mode {
            self.credentials = credentials.0;
        }
        if let Some(cache) = init.cache {
            self.cache = cache;
        }
        if self.cache == RequestCacheWebIdl::OnlyIfCached && self.mode != RequestMode::SameOrigin {
            return Err(webidl::WebIdlError::custom_message(
                "Request cache only-if-cached requires mode same-origin",
            ));
        }
        if let Some(redirect) = init.redirect {
            self.redirect = redirect.0;
        }
        if let Some(integrity) = init.integrity {
            self.integrity = integrity;
        }
        if let Some(keepalive) = init.keepalive {
            self.keepalive = keepalive;
        }
        if let Some(method) = init.method {
            self.method = normalize_fetch_request_method(&method)?;
        }
        if let Some(signal) = init.signal {
            self.signal = signal;
        }
        if let Some(priority) = init.priority {
            self.priority = Some(priority.0);
        }
        if let Some(headers) = init.headers {
            self.headers = headers;
        }
        if let Some(duplex) = init.duplex {
            self.duplex = duplex.snapshot_token().to_owned();
        }
        Ok(())
    }

    pub(crate) fn cache_label(&self) -> &'static str {
        self.cache.snapshot_token()
    }

    pub(in crate::network_host) fn validate_stream_body(
        &self,
        duplex_present: bool,
    ) -> Result<(), webidl::WebIdlError> {
        if self.keepalive {
            return Err(webidl::WebIdlError::custom_message(
                "Request with keepalive cannot have a ReadableStream body",
            ));
        }
        if !duplex_present {
            return Err(webidl::WebIdlError::custom_message(
                "Request with a ReadableStream body requires duplex",
            ));
        }
        self.validate_stream_mode()
    }

    pub(in crate::network_host) fn validate_stream_mode(&self) -> Result<(), webidl::WebIdlError> {
        if !matches!(self.mode, RequestMode::Cors | RequestMode::SameOrigin) {
            return Err(webidl::WebIdlError::custom_message(
                "Request with a ReadableStream body requires cors or same-origin mode",
            ));
        }
        Ok(())
    }

    pub(in crate::network_host) fn validate_body_method(
        &self,
        has_body: bool,
    ) -> Result<(), webidl::WebIdlError> {
        if has_body && !super::input::request_method_allows_body(&self.method) {
            return Err(webidl::WebIdlError::custom_message(
                "Request with GET/HEAD method cannot have body",
            ));
        }
        Ok(())
    }
}
