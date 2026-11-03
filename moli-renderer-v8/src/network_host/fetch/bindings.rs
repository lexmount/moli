mod paths;
mod request;
mod service_worker;

use self::paths::{
    local_fetch_error_text, record_intercepted_fetch, reject_bad_port_fetch, reject_blocked_fetch,
    reject_csp_fetch, reject_offline_fetch, reject_url_policy_fetch, resolve_local_fetch,
    spawn_network_fetch,
};
use self::request::{PreparedWindowFetchRequest, prepare_window_fetch_request};
use self::service_worker::dispatch_service_worker_fetch;
use super::input::parse_window_fetch_input;
use super::promise::{make_rejected_promise, make_rejected_promise_with_value};
use super::*;
use crate::native_bridge::abort::abort_error_value;
use crate::structured_clone::V8StructuredClonePayload;
use moli_webapi::abort_signal::abort_listener_options;
use moli_webapi_declare::ObjectLiteralDeclaration;

fn window_fetch_abort_listener_id(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<u64> {
    if let Ok(value) = v8::Local::<v8::BigInt>::try_from(value) {
        let (internal_id, lossless) = value.u64_value();
        return lossless.then_some(internal_id);
    }
    value
        .number_value(scope)
        .filter(|value| value.is_finite() && *value >= 1.0 && value.fract() == 0.0)
        .map(|value| value as u64)
}

fn window_fetch_abort_signal_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(internal_id) = window_fetch_abort_listener_id(scope, args.data()) else {
        rv.set_undefined();
        return;
    };
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set_undefined();
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let reason = Some(args.this())
        .and_then(|signal| host.abort_signal_reason(scope, signal))
        .unwrap_or_else(|| abort_error_value(scope));
    let reason_payload = structured_serialize_fetch_abort_reason(scope, reason);
    let upload = host.window_request_upload(internal_id);
    let timing = host.abort_fetch_promise(scope, internal_id, reason, reason_payload);
    if let Some(upload) = upload {
        upload.stop(scope, reason);
    }
    // The signal can belong to another realm. Report in the fetch's client
    // realm, after releasing the mutable request-host borrow.
    if let Some((context, entry)) = timing {
        let context = v8::Local::new(scope, &context);
        let scope = &mut v8::ContextScope::new(scope, context);
        crate::context_bootstrap::record_resource_performance_entry(scope, entry);
    }
    rv.set_undefined();
}

fn structured_serialize_fetch_abort_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reason: v8::Local<'s, v8::Value>,
) -> Option<V8StructuredClonePayload> {
    let clone_value = error_name_message_snapshot(scope, reason).unwrap_or(reason);
    crate::context_bootstrap::structured_serialize_value_for_post_message(
        scope,
        clone_value,
        None,
        "AbortSignal",
    )
}

fn error_name_message_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let error_constructor = crate::util::registered_ecmascript_constructor(scope, global, "Error")?;
    if !value.instance_of(scope, error_constructor).unwrap_or(false) {
        return None;
    }
    let object = v8::Local::<v8::Object>::try_from(value).ok()?;
    let snapshot = ObjectLiteralDeclaration::bind(scope);
    for key in ["name", "message"] {
        let key_value = v8str(scope, key);
        if let Some(value) = object.get(scope, key_value.into()) {
            snapshot.set_value_property(scope, key_value.into(), value);
        }
    }
    Some(snapshot.into_value())
}

pub(crate) fn window_fetch_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set(make_rejected_promise(scope, "failed to get native bridge").into());
        return;
    };

    let receiver = crate::native_bridge::WindowOperationReceiver::capture_after_access_check(
        scope,
        args.this(),
        unsafe { &*host_ptr },
    );

    if args.length() < 1 {
        // This validation precedes ScriptState::ForRelevantRealm in Blink's
        // generated binding. The rejection therefore belongs to the current
        // function realm, even when a different same-origin Window is used as
        // `this`. Argument conversion and the native Fetch implementation run
        // only after this pre-IDL boundary.
        rv.set(
            make_rejected_promise(
                scope,
                &crate::webidl::WebIdlError::missing_required(crate::webidl::Context::argument(
                    "fetch", 1,
                ))
                .to_string(),
            )
            .into(),
        );
        return;
    }

    // Generated Blink bindings convert RequestInfo and RequestInit while the
    // caller's realm is still current. Besides choosing the right realm for
    // conversion failures, this permits getters to run; the frozen receiver
    // is revalidated only after all such author code has completed.
    let mut parsed =
        match convert_fetch_arguments(scope, |scope| parse_window_fetch_input(scope, &args)) {
            Ok(parsed) => parsed,
            Err(exception) => {
                rv.set(make_rejected_promise_with_value(scope, exception).into());
                return;
            }
        };

    let Some(binding) = receiver.resolve_live_binding(unsafe { &*host_ptr }) else {
        // This also catches the subtle generation race where a RequestInit
        // getter navigated the iframe. Never look up the replacement
        // LocalWindow by the stable child handle.
        rv.set(
            make_rejected_promise(
                scope,
                "Failed to execute 'fetch' on 'Window': The global scope is shutting down.",
            )
            .into(),
        );
        return;
    };
    let Some(blob_environment) =
        BlobUrlFetchEnvironment::for_window(unsafe { &mut *host_ptr }, &binding)
    else {
        rv.set(
            make_rejected_promise(scope, "fetch: document execution context is unavailable").into(),
        );
        return;
    };
    let fetch_context = crate::native_bridge::WindowFetchContext::from_realm(binding);
    let relevant_context = {
        let context = fetch_context.script_realm().context(scope);
        v8::Global::new(scope, context)
    };
    let relevant_context = v8::Local::new(scope, &relevant_context);
    let signal = parsed.signal.take();
    let request_body_owner = parsed.request_body_owner.take();
    let prepared = {
        let scope = &mut v8::ContextScope::new(scope, relevant_context);
        prepare_window_fetch_request(
            scope,
            parsed,
            fetch_context,
            unsafe { &*host_ptr },
            &blob_environment,
        )
    };
    let mut prepared = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            // Request construction uses the receiver's settings, but Blink's
            // binding rejects construction exceptions in the function realm.
            rv.set(make_rejected_promise(scope, &error.to_string()).into());
            return;
        }
    };
    let scope = &mut v8::ContextScope::new(scope, relevant_context);
    if let Some(request_body_owner) = request_body_owner {
        let request_body_owner = v8::Local::new(scope, request_body_owner);
        match mark_request_input_body_used_for_fetch(scope, request_body_owner) {
            Ok(locked) => prepared.body_stream_locked = locked,
            Err(error) => {
                rv.set(make_rejected_promise(scope, &error.to_string()).into());
                return;
            }
        }
    }
    window_fetch_callback_in_relevant_realm(scope, prepared, signal, rv);
}

fn window_fetch_callback_in_relevant_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prepared: PreparedWindowFetchRequest,
    signal: Option<v8::Global<v8::Object>>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set(make_rejected_promise(scope, "failed to get native bridge").into());
        return;
    };

    let host = unsafe { &mut *host_ptr };
    let signal = signal.as_ref().map(|signal| v8::Local::new(scope, signal));
    host.break_on_dom_debugger_xhr_or_fetch_network_request(prepared.resolved_url.as_str());
    if let Some(signal) = signal
        && host.abort_signal_aborted(scope, signal)
    {
        let reason = host
            .abort_signal_reason(scope, signal)
            .unwrap_or_else(|| abort_error_value(scope));
        rv.set(make_rejected_promise_with_value(scope, reason).into());
        if let Some(stream) = prepared.body_stream {
            let stream = v8::Local::new(scope, stream);
            crate::context_bootstrap::cancel_readable_stream_for_fetch(scope, stream, reason);
        }
        return;
    }

    let owner = prepared.request_scope();
    let check = prepared.connect_policy.check_url(
        &prepared.document_url,
        &prepared.resolved_url,
        crate::content_security_policy::ContentSecurityPolicyRedirectStatus::NoRedirect,
    );
    if let Some(violation) = host
        .queue_document_connect_csp_check_with_script_location(scope, owner, check)
        .into_blocking_violation()
    {
        let message = crate::document_runtime::document_content_security_policy_error_message(
            &violation, "fetch",
        );
        let message = reject_csp_fetch(host, prepared, message);
        rv.set(make_rejected_promise(scope, &message).into());
        return;
    }

    if let Err(message) = prepared.mixed_content_policy.check(&prepared.resolved_url) {
        let message = reject_url_policy_fetch(host, prepared, message);
        rv.set(make_rejected_promise(scope, &message).into());
        return;
    }

    if !prepared
        .resource_loader
        .request_client()
        .permits_file_script_read(&prepared.resolved_url)
        && let Err(error) = moli_url_policy::route_fetch_url(&prepared.resolved_url)
    {
        let message = reject_url_policy_fetch(host, prepared, error.to_string());
        rv.set(make_rejected_promise(scope, &message).into());
        return;
    }

    if moli_fetch::should_request_be_blocked_due_to_bad_port(&prepared.resolved_url) {
        let message = reject_bad_port_fetch(host, prepared);
        rv.set(make_rejected_promise(scope, &message).into());
        return;
    }

    let authorized_blob = prepared
        .blob_url_entry
        .as_ref()
        .is_some_and(|entry| entry.is_authorized_fetch(&prepared.resolved_url));
    if !authorized_blob && !prepared.resource_loader.request_client().web_security_disabled()
        && let Err(error) = moli_fetch::FetchUrlList::new(&prepared.resolved_url, &[])
            .validate_request_mode(prepared.request_mode, &prepared.request_origin)
    {
        rv.set(make_rejected_promise(scope, &error.to_string()).into());
        return;
    }

    if !prepared
        .resource_loader
        .request_client()
        .web_security_disabled()
        && let Err(error) = validate_no_cors_http_redirect_mode(
            &prepared.request_origin,
            &prepared.resolved_url,
            prepared.request_mode,
            prepared.redirect_mode,
        )
    {
        let message = reject_url_policy_fetch(host, prepared, error.to_string());
        rv.set(make_rejected_promise(scope, &message).into());
        return;
    }

    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        rv.set_undefined();
        return;
    };
    let promise = resolver.get_promise(scope);

    if host.is_url_blocked(&prepared.resolved_url) {
        let message = reject_blocked_fetch(host, prepared);
        rv.set(make_rejected_promise(scope, &message).into());
        return;
    }

    // Renderer-owned URLs, including local errors, bypass network interception.
    match resolve_local_fetch(host, &prepared) {
        Ok(Some(response)) => {
            let (head, body) = response.into_body();
            let mut metadata = head.fetch_metadata(&prepared.request_origin, prepared.request_mode);
            if authorized_blob {
                metadata.response_type = moli_fetch_types::FetchResponseType::Basic;
            }
            let response_obj =
                build_fetch_response_object_from_body_source_for_request_mode_with_metadata(
                    scope,
                    FetchResponseRequest {
                        method: &prepared.method,
                        mode: prepared.request_mode,
                        redirect_mode: prepared.redirect_mode,
                    },
                    head,
                    body,
                    metadata,
                );
            resolver.resolve(scope, response_obj.into());
            rv.set(promise.into());
            return;
        }
        Ok(None) => {}
        Err(error) => {
            let message = local_fetch_error_text(&error);
            let exception = v8_string(scope, &message)
                .map(|message| v8::Exception::type_error(scope, message))
                .unwrap_or_else(|| v8::undefined(scope).into());
            resolver.reject(scope, exception);
            rv.set(promise.into());
            return;
        }
    }

    if host.should_intercept_subresource(SubresourceResourceType::Fetch) {
        let internal_id = match record_intercepted_fetch(scope, host, resolver, prepared) {
            Ok(internal_id) => internal_id,
            Err(message) => {
                rv.set(make_rejected_promise(scope, &message).into());
                return;
            }
        };
        if let Some(signal) = signal {
            install_window_fetch_abort_listener(scope, signal, internal_id);
        }
        rv.set(promise.into());
        return;
    }

    if host.network_offline() {
        let message = reject_offline_fetch(host, prepared);
        rv.set(make_rejected_promise(scope, &message).into());
        return;
    }

    match dispatch_service_worker_fetch(scope, host, resolver, &prepared) {
        Ok(Some(internal_id)) => {
            if let Some(signal) = signal {
                install_window_fetch_abort_listener(scope, signal, internal_id);
                if let Some(stream) = prepared.body_stream.as_ref() {
                    let stream = v8::Local::new(scope, stream);
                    crate::context_bootstrap::install_request_body_abort(scope, stream, signal);
                }
            }
            rv.set(promise.into());
            return;
        }
        Ok(None) => {}
        Err(error) => {
            rv.set(make_rejected_promise(scope, &error.to_string()).into());
            return;
        }
    }

    let internal_id = match spawn_network_fetch(scope, host, resolver, prepared) {
        Ok(internal_id) => internal_id,
        Err(error) => {
            let message =
                v8_string(scope, &error.to_string()).unwrap_or_else(|| v8::String::empty(scope));
            let exception = v8::Exception::type_error(scope, message);
            resolver.reject(scope, exception);
            rv.set(promise.into());
            return;
        }
    };
    if let Some(signal) = signal {
        install_window_fetch_abort_listener(scope, signal, internal_id);
    }
    rv.set(promise.into());
}

fn install_window_fetch_abort_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    signal: v8::Local<'s, v8::Object>,
    internal_id: u64,
) {
    let Some(listener) = v8::Function::builder(window_fetch_abort_signal_callback)
        .data(v8::BigInt::new_from_u64(scope, internal_id).into())
        .length(1)
        .build(scope)
    else {
        return;
    };
    let Some(add_event_listener) = signal
        .get(scope, v8str(scope, "addEventListener").into())
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
    else {
        return;
    };
    let options = abort_listener_options(scope);
    let _ = add_event_listener.call(
        scope,
        signal.into(),
        &[
            v8str(scope, "abort").into(),
            listener.into(),
            options.into(),
        ],
    );
}
