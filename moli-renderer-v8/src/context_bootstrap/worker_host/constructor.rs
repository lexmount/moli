use super::*;
use crate::web_api_interfaces;
use moli_webapi::worker_options::WorkerOptionsMembers;

use crate::context_bootstrap::navigation_serialize::current_document_referrer_policy;
use crate::document_runtime::DomHandle;
use crate::service_worker_runtime::{ServiceWorkerClientId, ServiceWorkerClientType};
use crate::types::DedicatedWorkerId;
use crate::webidl;
use crate::worker::{NestedWorkerContext, WorkerScriptCsp, WorkerScriptKind};
use moli_encoding::{encode_url_query_for_legacy_web, form_output_encoding_for_label};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use url::Url;

const WORKER_CONTEXT_UNAVAILABLE: &str =
    "Failed to construct 'Worker': execution context is no longer available.";
const WORKER_INVALID_URL_MESSAGE: &str =
    "Failed to construct 'Worker': the provided URL is invalid.";
const WORKER_SCRIPT_URL_CONVERSION_SLOT: &str = "__moliWorkerScriptUrlConversion";
const WORKER_RECURSIVE_CONSTRUCTOR_MESSAGE: &str = "Maximum call stack size exceeded";

#[derive(Copy, Clone)]
struct WorkerEventHandler {
    slot_name: &'static str,
    event_type: &'static str,
}

const WORKER_EVENT_HANDLERS: &[WorkerEventHandler] = &[
    WorkerEventHandler {
        slot_name: WORKER_ONMESSAGE_SLOT,
        event_type: "message",
    },
    WorkerEventHandler {
        slot_name: WORKER_ONMESSAGEERROR_SLOT,
        event_type: "messageerror",
    },
    WorkerEventHandler {
        slot_name: WORKER_ONERROR_SLOT,
        event_type: "error",
    },
];

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Worker)]
struct WorkerObjectDeclaration {
    #[webapi(slot = SIMPLE_EVENT_TARGET_LISTENERS_SLOT, init = "null_object")]
    event_listeners: (),

    #[webapi(slot = WORKER_ONMESSAGE_SLOT, init = "null")]
    onmessage_slot: (),

    #[webapi(slot = WORKER_ONMESSAGEERROR_SLOT, init = "null")]
    onmessageerror_slot: (),

    #[webapi(slot = WORKER_ONERROR_SLOT, init = "null")]
    onerror_slot: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Worker, signature)]
pub(in crate::context_bootstrap) struct WorkerEventHandlers {
    #[webapi(
        accessor_property,
        enumerable,
        getter = worker_event_handler_getter,
        setter = worker_event_handler_setter,
        data = callback_data_index_value(scope, 0)
    )]
    onmessage: (),

    #[webapi(
        accessor_property,
        enumerable,
        getter = worker_event_handler_getter,
        setter = worker_event_handler_setter,
        data = callback_data_index_value(scope, 1)
    )]
    onmessageerror: (),

    #[webapi(
        accessor_property,
        enumerable,
        getter = worker_event_handler_getter,
        setter = worker_event_handler_setter,
        data = callback_data_index_value(scope, 2)
    )]
    onerror: (),
}

pub(in crate::context_bootstrap) fn worker_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'Worker': Please use the 'new' operator.",
        );
        return;
    }

    if args.length() == 0 {
        throw_type_error(
            scope,
            "Failed to construct 'Worker': 1 argument required, but only 0 present.",
        );
        return;
    }
    let script_url_value = args.get(0);
    let worker_options = match parse_worker_options(scope, &args) {
        Ok(worker_options) => worker_options,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let worker = args.this();
    WorkerObjectDeclaration::new()
        .initialize(scope, worker)
        .expect("Worker declaration should initialize");
    let host_ptr = context_host_ptr_from_global_bridge(scope);
    let requirements = match host_ptr {
        Some(host) => unsafe { &*host }.trusted_types_for_script_requirements(scope),
        None => {
            crate::worker::worker_trusted_types_for_script_requirements(scope).unwrap_or_default()
        }
    };
    let Some(script_url_input) = trusted_worker_script_url_string_or_throw(
        scope,
        script_url_value,
        requirements,
        "Worker constructor",
        "Worker",
    ) else {
        return;
    };
    let id = if let Some(host_ptr) = host_ptr {
        let global = scope.get_current_context().global(scope);
        let referrer_policy = current_document_referrer_policy(scope, global);
        start_document_worker(
            scope,
            unsafe { &mut *host_ptr },
            worker,
            &script_url_input,
            worker_options,
            referrer_policy,
        )
    } else if let Some(state) = crate::worker::get_worker_state(scope) {
        start_nested_worker(scope, &state, worker, &script_url_input, worker_options)
    } else {
        #[cfg(not(test))]
        throw_type_error(scope, WORKER_CONTEXT_UNAVAILABLE);
        #[cfg(test)]
        if let Some(handle) =
            start_standalone_test_worker(scope, script_url_input, worker_options.worker_type)
        {
            set_worker_handle(scope, worker, handle);
            rv.set(worker.into());
        }
        return;
    };
    if let Some(worker_id) = id {
        set_private_value(
            scope,
            worker,
            WORKER_ID_SLOT,
            v8::Number::new(scope, worker_id.as_u64() as f64).into(),
        );
        rv.set(worker.into());
    }
}

fn start_document_worker<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: &mut crate::native_bridge::PageScriptHost,
    worker: v8::Local<'s, v8::Object>,
    script_url_input: &str,
    worker_options: WorkerOptionsMembers,
    document_referrer_policy: Option<String>,
) -> Option<DedicatedWorkerId> {
    let child_handle = current_child_context_handle(scope)
        .or_else(|| child_context_handle_from_object_creation_context(scope, worker))
        .or_else(|| host.active_child_subresource_request_handle())
        .or_else(|| crate::native_bridge::active_child_window_handle(scope));
    let active_popup_base_url = child_handle
        .is_none()
        .then(|| host.active_lightweight_popup_base_url(scope))
        .flatten();
    let base_url = child_handle
        .and_then(|handle| host.child_browsing_context_base_url(handle))
        .or(active_popup_base_url)
        .unwrap_or_else(|| worker_constructor_base_url(host));
    let network_partition_key =
        child_handle.and_then(|handle| host.child_browsing_context_network_partition_key(handle));
    let query_encoding = document_query_encoding_override(host);
    let creator_storage_key = host
        .active_storage_context(scope, child_handle)
        .storage_key()
        .clone();
    let creator_top_level_site = creator_storage_key.top_level_site().to_owned();
    let owner_scope = if let Some(handle) = child_handle {
        crate::native_bridge::WorkerOwnerScope::Child(handle)
    } else if let Some(popup_id) = crate::native_bridge::active_lightweight_popup_id(scope) {
        crate::native_bridge::WorkerOwnerScope::LightweightPopup(popup_id)
    } else {
        crate::native_bridge::WorkerOwnerScope::Top
    };
    let dispatch_scope = crate::native_bridge::OwnerDispatchScope::from(owner_scope);
    let (Some(loader), Some(execution_context_owner)) = (
        host.document_resource_loader_for_dispatch_scope(dispatch_scope),
        host.current_window_execution_context_binding(scope, dispatch_scope),
    ) else {
        throw_type_error(scope, WORKER_CONTEXT_UNAVAILABLE);
        return None;
    };
    let creator_policy_context =
        crate::network_host::effective_subresource_policy_context(scope, host, dispatch_scope);
    let resolved_url = resolve_dedicated_worker_url(
        scope,
        &base_url,
        script_url_input,
        query_encoding,
        loader.request_client(),
        host.window_document_origin(dispatch_scope).as_deref(),
        &creator_storage_key,
    )?;
    let creator_csp = host.check_worker_script_csp_for_owner(scope, dispatch_scope, &resolved_url);
    let blocked_by_csp = creator_csp.is_none();
    let creator_secure_context = worker_creator_secure_context(scope, host, child_handle);
    // Only an allowed script can read a blob, decode data or reserve a fetch client.
    let load = match creator_csp {
        None => {
            Err("Failed to load worker script: blocked by the document's Content Security Policy.")
        }
        Some(_) if !worker_script_scheme_can_load(&resolved_url) => {
            Err("Failed to load worker script: unsupported worker script URL scheme.")
        }
        Some(policy) => {
            let source = materialize_worker_script_source(&resolved_url, loader.request_client())
                .map_err(|message| throw_type_error(scope, &message))
                .ok()?;
            Ok((source, policy))
        }
    };
    if let Ok((Some(script), policy)) = load {
        let request_url = worker_script_resource_url(&resolved_url);
        let network_response = local_worker_main_script_network_response(&request_url, &script);
        let secure_context =
            WorkerSecureContextPolicy::Inherited(creator_secure_context).resolve(&resolved_url);
        let network_policy =
            host.dedicated_worker_network_policy(secure_context, network_partition_key);
        let parent_service_worker_client_id =
            host.service_worker_client_id_for_worker_owner(owner_scope);
        let reserved_service_worker_client_id =
            reserve_inherited_service_worker_worker_client_for_local_script(
                host.browser_context_runtime(),
                &resolved_url,
                creator_storage_key.serialized_storage_key(),
                secure_context,
                parent_service_worker_client_id,
            );
        let mut worker_policy_context = creator_policy_context;
        if resolved_url.scheme() == "data" {
            worker_policy_context.cross_origin_isolated = false;
        }
        let mut options = WorkerSpawnOptions::new_with_request_client(
            script.source,
            resolved_url.to_string(),
            loader.request_client().clone(),
        )
        .with_script_kind(worker_options.worker_type)
        .with_module_credentials_mode(worker_options.credentials_mode.0)
        .with_module_static_import_initiator_url(base_url.clone())
        .with_module_static_import_content_security_policies(policy.enforce.clone())
        .with_script_csp(policy)
        .with_network_policy(network_policy)
        .with_policy_context(worker_policy_context)
        .with_worker_context_runtime(host.browser_context_runtime().worker_context_runtime())
        .with_service_worker_runtime(host.browser_context_runtime().service_worker_runtime())
        .with_global_kind(WorkerGlobalKind::Dedicated {
            name: worker_options.name.clone(),
        })
        .with_storage_key_top_level_site(Some(creator_top_level_site))
        .with_creator_storage_key(creator_storage_key)
        .with_creator_message_security(host.window_message_source_security(dispatch_scope))
        .with_indexed_db_manager(host.indexed_db_manager())
        .with_storage_bucket_store(host.storage_bucket_store())
        .with_pause_evaluation_until_debugger(
            host.browser_context_runtime()
                .dedicated_worker_waits_for_debugger(),
        );
        options.reserved_service_worker_client_id = reserved_service_worker_client_id;
        let wait_for_debugger = options.pause_evaluation_until_debugger;
        let worker_id = host.register_worker(
            scope,
            worker,
            options,
            execution_context_owner,
            base_url,
            request_url,
            worker_options.name,
        );
        let recorded = host.record_dedicated_worker_target_script_loaded(
            worker_id,
            resolved_url.to_string(),
            Box::new(network_response),
        );
        debug_assert!(
            recorded,
            "newly registered local DedicatedWorker must publish its main script response"
        );
        host.publish_live_turn_output_prefix();
        if !wait_for_debugger {
            host.start_registered_local_worker(worker_id);
        }
        return Some(worker_id);
    }

    let Some(outside_settings_load) =
        host.register_dedicated_worker_outside_settings_load(dispatch_scope)
    else {
        throw_type_error(scope, WORKER_CONTEXT_UNAVAILABLE);
        return None;
    };
    let reserved_service_worker_client_id = load.is_ok().then(|| {
        host.browser_context_runtime()
            .register_reserved_service_worker_worker_client(
                resolved_url.clone(),
                creator_storage_key.serialized_storage_key(),
                ServiceWorkerClientType::DedicatedWorker,
                WorkerSecureContextPolicy::Inherited(creator_secure_context).resolve(&resolved_url),
            )
    });
    let worker_id = host.register_loading_worker(
        scope,
        worker,
        creator_top_level_site,
        creator_storage_key,
        worker_options.name.clone(),
        worker_options.credentials_mode.0,
        reserved_service_worker_client_id,
        outside_settings_load,
        execution_context_owner,
    );
    // A policy refusal creates a wrapper, but no DevTools target.
    if !blocked_by_csp {
        let recorded = host.record_dedicated_worker_target_created(
            worker_id,
            base_url.clone(),
            worker_script_resource_url(&resolved_url),
            worker_options.name.clone(),
        );
        debug_assert!(recorded, "newly registered worker must publish its target");
    }
    let started = match load {
        Err(failure) => host.start_failed_worker_script_load(worker_id, resolved_url, failure),
        Ok((_, policy)) => {
            // A <base> element affects URL resolution, not the fetch initiator.
            let initiator_url = host
                .document_referrer_source_url_for_dispatch_scope(dispatch_scope)
                .unwrap_or(base_url);
            host.start_worker_script_load(
                worker_id,
                resolved_url,
                initiator_url,
                creator_secure_context,
                network_partition_key,
                creator_policy_context,
                worker_options.worker_type,
                worker_options.credentials_mode.0,
                document_referrer_policy,
                policy.enforce,
                worker_options.name,
                reserved_service_worker_client_id,
            )
        }
    };
    if !started {
        host.forget_worker(worker_id);
        throw_type_error(
            scope,
            "Failed to construct 'Worker': runtime is unavailable.",
        );
        return None;
    }
    Some(worker_id)
}

fn start_nested_worker<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &std::cell::RefCell<crate::worker::WorkerGlobalState>,
    worker: v8::Local<'s, v8::Object>,
    script_url_input: &str,
    worker_options: WorkerOptionsMembers,
) -> Option<DedicatedWorkerId> {
    let Some(nested_context) = state.borrow().nested_worker_context() else {
        throw_type_error(scope, WORKER_CONTEXT_UNAVAILABLE);
        return None;
    };
    let resolved_url = resolve_dedicated_worker_url(
        scope,
        &nested_context.base_url,
        script_url_input,
        None,
        nested_context.loader.request_client(),
        nested_context.creator_message_security.serialized_origin(),
        &nested_context.creator_storage_key,
    )?;
    // Register after synchronous validation so a rejected URL leaves no wrapper.
    let worker_id = state.borrow_mut().register_nested_worker(scope, worker);
    let (script_url, script_source, policy) = match materialize_nested_worker_script_source(
        scope,
        &resolved_url,
        &nested_context,
        worker_options.worker_type,
        worker_options.credentials_mode.0,
    ) {
        Ok(source) => source,
        Err(message) => {
            nested_context
                .worker_context_runtime
                .emit_diagnostic(|source| {
                    crate::DiagnosticEvent::script_load_failure(
                        source,
                        resolved_url.as_str(),
                        resolved_url.as_str(),
                        &message,
                    )
                });
            let error = crate::worker::WorkerErrorReport::new(
                message,
                resolved_url.to_string(),
                (0, 0),
                crate::worker::WorkerParentErrorEventKind::Event,
                crate::worker::WorkerErrorPhase::Bootstrap,
                crate::worker::WorkerErrorSource::Runtime,
            );
            let _ = nested_context
                .wake_tx
                .send(crate::worker::WorkerMessage::NestedWorkerEvent {
                    worker_id,
                    message: Box::new(crate::worker::WorkerToParentMessage::Error(error)),
                });
            return Some(worker_id);
        }
    };
    let secure_context = nested_context
        .network_policy
        .secure_context
        .resolve(&script_url);
    let reserved_service_worker_client_id =
        reserve_nested_inherited_service_worker_worker_client_for_local_script(
            &resolved_url,
            &nested_context,
            secure_context,
        );
    let mut network_policy = nested_context.network_policy;
    network_policy.secure_context = WorkerSecureContextPolicy::Inherited(secure_context);
    let mut worker_policy_context = nested_context.policy_context;
    if resolved_url.scheme() == "data" {
        worker_policy_context.cross_origin_isolated = false;
    }
    let mut options = WorkerSpawnOptions::new_with_request_client(
        script_source,
        script_url.into(),
        nested_context.loader.request_client().clone(),
    )
    .with_interception_context(nested_context.interception_context)
    .with_script_kind(worker_options.worker_type)
    .with_module_credentials_mode(worker_options.credentials_mode.0)
    .with_module_static_import_initiator_url(nested_context.base_url)
    .with_module_static_import_content_security_policies(nested_context.creator_csp.enforce)
    .with_script_csp(policy)
    .with_network_policy(network_policy)
    .with_policy_context(worker_policy_context)
    .with_worker_context_runtime(nested_context.worker_context_runtime)
    .with_global_kind(WorkerGlobalKind::Dedicated {
        name: worker_options.name,
    })
    .with_storage_key_top_level_site(Some(nested_context.storage_key_top_level_site))
    .with_creator_storage_key(nested_context.creator_storage_key)
    .with_creator_message_security(Some(nested_context.creator_message_security))
    .with_indexed_db_manager(nested_context.indexed_db_manager)
    .with_storage_bucket_store(nested_context.storage_bucket_store);
    options.service_worker_runtime = nested_context.service_worker_runtime;
    options.reserved_service_worker_client_id = reserved_service_worker_client_id;
    let mut worker_handle = spawn_worker_with_options(options);
    if let Some(mut rx) = worker_handle.take_receiver() {
        let wake_tx = nested_context.wake_tx;
        let closed_owner_error_tx = nested_context.closed_owner_error_tx;
        let _ = std::thread::Builder::new()
            .name(format!("nested-worker-pump:{worker_id}"))
            .spawn(move || {
                while let Some(message) = rx.blocking_recv() {
                    if let Err(error) =
                        wake_tx.send(crate::worker::WorkerMessage::NestedWorkerEvent {
                            worker_id,
                            message: Box::new(message),
                        })
                        && let Some(parent_tx) = &closed_owner_error_tx
                    {
                        crate::worker::forward_nested_worker_error_after_owner_close(
                            error.0, parent_tx,
                        );
                    }
                }
            });
    }
    set_worker_handle(scope, worker, worker_handle);
    Some(worker_id)
}

#[cfg(test)]
fn start_standalone_test_worker(
    scope: &mut v8::PinScope<'_, '_>,
    script_url_input: String,
    script_kind: WorkerScriptKind,
) -> Option<WorkerHandle> {
    // V8 surface tests can install Worker without a Document or parent Worker.
    // Their isolate owns the standalone fetch runtime.
    let Some(request_client) = scope
        .get_slot::<crate::network::ResourceRequestClientOwner>()
        .map(crate::network::ResourceRequestClientOwner::handle)
    else {
        throw_type_error(
            scope,
            "Failed to construct 'Worker': standalone test fetch runtime is unavailable.",
        );
        return None;
    };
    let script_source = match Url::parse(&script_url_input)
        .ok()
        .map(|url| materialize_worker_script_source(&url, &request_client))
    {
        Some(Ok(Some(script))) => script.source,
        Some(Ok(None)) | None => script_url_input.clone(),
        Some(Err(message)) => {
            throw_type_error(scope, &message);
            return None;
        }
    };
    Some(spawn_worker_with_options(
        WorkerSpawnOptions::new_with_request_client(
            script_source,
            script_url_input,
            request_client,
        )
        .with_script_kind(script_kind),
    ))
}

pub(in crate::context_bootstrap) fn trusted_worker_script_url_string_or_throw<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    requirements: crate::content_security_policy::TrustedTypesForScriptRequirements,
    sink: &'static str,
    api_name: &'static str,
) -> Option<String> {
    let global = scope.get_current_context().global(scope);
    let previous = get_private_value(scope, global, WORKER_SCRIPT_URL_CONVERSION_SLOT);
    if previous.as_ref().is_some_and(|value| value.is_true()) {
        throw_range_error(scope, WORKER_RECURSIVE_CONSTRUCTOR_MESSAGE);
        return None;
    }

    set_private_value(
        scope,
        global,
        WORKER_SCRIPT_URL_CONVERSION_SLOT,
        v8::Boolean::new(scope, true).into(),
    );
    let result = crate::context_bootstrap::trusted_script_url_string_or_throw(
        scope,
        value,
        requirements,
        sink,
        api_name,
    );
    let global = scope.get_current_context().global(scope);
    let restored = previous.unwrap_or_else(|| v8::undefined(scope).into());
    set_private_value(scope, global, WORKER_SCRIPT_URL_CONVERSION_SLOT, restored);
    result
}

fn worker_event_handler_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(handler) =
        callback_data_item(scope, &args, WORKER_EVENT_HANDLERS, "Worker event handlers")
    else {
        return;
    };
    let value = get_private_value(scope, args.this(), handler.slot_name)
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(value);
}

fn worker_event_handler_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(handler) =
        callback_data_item(scope, &args, WORKER_EVENT_HANDLERS, "Worker event handlers")
    else {
        return;
    };
    simple_object_event_set_handler(
        scope,
        args.this(),
        handler.event_type,
        handler.slot_name,
        args.get(0),
    );
    if handler.event_type == "message" && args.get(0).is_object() {
        super::flush_pending_worker_messages_for_listener(scope, args.this());
    }
}

fn parse_worker_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<WorkerOptionsMembers, webidl::WebIdlError> {
    webidl::convert::<webidl::Dictionary<WorkerOptionsMembers>>(
        scope,
        args.get(1),
        webidl::Context::argument("Worker", 2),
    )
    .map(|value| value.0)
}

/// Check the creator's origin before consulting CSP or publishing a target.
/// The resolution base can point at an unrelated origin.
fn resolve_dedicated_worker_url(
    scope: &mut v8::PinScope<'_, '_>,
    base_url: &Url,
    input: &str,
    query_encoding: Option<&'static encoding_rs::Encoding>,
    client: &crate::network::ResourceRequestClient,
    creator_origin: Option<&str>,
    creator_storage_key: &moli_storage_key::MoliStorageKey,
) -> Option<Url> {
    let url = resolve_worker_script_url(base_url, input, query_encoding)
        .map_err(|message| throw_worker_dom_exception(scope, "SyntaxError", 12, &message))
        .ok()?;
    // data: workers have an opaque origin. Blob URLs with an embedded
    // tuple origin follow the same rule as network scripts.
    if client.web_security_disabled() || !matches!(url.scheme(), "http" | "https" | "blob") {
        return Some(url);
    }
    let origin = moli_url::WebOrigin::from_url(&url);
    let creator = creator_origin.unwrap_or("null");
    let same_origin = if url.scheme() == "blob" && origin.is_opaque() {
        // Different opaque origins all serialize as "null". Check the live
        // registration without reading the script before the CSP decision.
        creator == "null"
            && crate::blob::can_access_object_url(scope, url.as_str(), creator_storage_key)
    } else {
        origin.ascii_serialization() == creator
    };
    if same_origin {
        return Some(url);
    }
    throw_worker_dom_exception(
        scope,
        "SecurityError",
        18,
        &format!(
            "Failed to construct 'Worker': Script at '{url}' cannot be accessed from origin '{creator}'."
        ),
    );
    None
}

pub(in crate::context_bootstrap) fn resolve_worker_script_url(
    base_url: &Url,
    input: &str,
    query_encoding: Option<&'static encoding_rs::Encoding>,
) -> Result<Url, String> {
    if let Some(encoding) = query_encoding {
        let input = encode_url_query_for_legacy_web(input, encoding);
        return Url::options()
            .base_url(Some(base_url))
            .parse(input.as_ref())
            .map_err(|_| WORKER_INVALID_URL_MESSAGE.to_owned());
    }
    Url::options()
        .base_url(Some(base_url))
        .parse(input)
        .map_err(|_| WORKER_INVALID_URL_MESSAGE.to_owned())
}

pub(in crate::context_bootstrap) fn document_query_encoding_override(
    host: &crate::native_bridge::PageScriptHost,
) -> Option<&'static encoding_rs::Encoding> {
    form_output_encoding_for_label(host.document_character_set())
        .filter(|encoding| *encoding != encoding_rs::UTF_8)
}

pub(in crate::context_bootstrap) fn worker_constructor_base_url(
    host: &crate::native_bridge::PageScriptHost,
) -> Url {
    host.active_child_subresource_request_handle()
        .and_then(|handle| host.child_browsing_context_base_url(handle))
        .unwrap_or_else(|| {
            host.dom_host()
                .document_base_url()
                .unwrap_or_else(|| host.document_url().clone())
        })
}

pub(in crate::context_bootstrap) fn worker_creator_secure_context(
    scope: &mut v8::PinScope<'_, '_>,
    host: &crate::native_bridge::PageScriptHost,
    child_handle: Option<DomHandle>,
) -> bool {
    // Loaded lightweight popups share the opener's V8 realm, but have their
    // own Document security state. A base URL cannot determine that state.
    // Initial about:blank popups still inherit their creator's realm state.
    if child_handle.is_none()
        && let Some(popup_id) = crate::native_bridge::active_lightweight_popup_id(scope)
        && let Some(document_url) = host.lightweight_popup_document_url(popup_id)
        && !moli_url::is_about_blank(&document_url)
    {
        return moli_url::is_potentially_trustworthy_url(&document_url);
    }
    let creator_window = scope.get_current_context().global(scope);
    crate::context_bootstrap::window_realm_secure_context_available(scope, creator_window)
}

pub(in crate::context_bootstrap) fn worker_script_resource_url(script_url: &Url) -> Url {
    let mut url = script_url.clone();
    url.set_fragment(None);
    url
}

pub(in crate::context_bootstrap) fn worker_script_scheme_can_load(script_url: &Url) -> bool {
    matches!(script_url.scheme(), "http" | "https" | "data" | "blob")
}

fn current_child_context_handle(scope: &mut v8::PinScope<'_, '_>) -> Option<DomHandle> {
    let global = scope.get_current_context().global(scope);
    child_context_handle_from_global(scope, global)
}

fn child_context_handle_from_object_creation_context(
    scope: &mut v8::PinScope<'_, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Option<DomHandle> {
    let context = object.get_creation_context(scope)?;
    let global = context.global(scope);
    child_context_handle_from_global(scope, global)
}

fn child_context_handle_from_global<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> Option<DomHandle> {
    let value = get_private_value(
        scope,
        global,
        crate::context_bootstrap::CHILD_BROWSING_CONTEXT_HANDLE_SLOT,
    )?;
    value
        .number_value(scope)
        .filter(|value| value.is_finite() && *value >= 0.0 && value.fract() == 0.0)
        .map(|value| DomHandle::new(value as usize))
}

fn materialize_nested_worker_script_source(
    scope: &mut v8::PinScope<'_, '_>,
    script_url: &Url,
    context: &NestedWorkerContext,
    script_kind: WorkerScriptKind,
    module_credentials_mode: moli_fetch::RequestCredentialsMode,
) -> Result<(Url, String, WorkerScriptCsp), String> {
    context.check_script_csp(scope, script_url)?;
    let client = context.loader.request_client();
    if let Some(script) = materialize_worker_script_source(script_url, client)? {
        return Ok((
            script_url.clone(),
            script.source,
            context.creator_csp.clone(),
        ));
    }
    let resource_url = worker_script_resource_url(script_url);
    let request = crate::worker::dedicated_worker_script_request(
        &resource_url,
        &context.base_url,
        moli_url::WebOrigin::from_serialized(
            context
                .creator_message_security
                .serialized_origin()
                .unwrap_or("null"),
        ),
        context.network_policy.network_partition_key.clone(),
        script_kind,
        module_credentials_mode,
    )?;
    let response = client
        .fetch_text_for_worker_blocking_boundary(request)
        .map_err(|error| format!("Failed to load worker script `{resource_url}`: {error}"))?;
    if !client.web_security_disabled() {
        crate::worker::ensure_worker_script_redirect_chain_same_origin(
            &context.base_url,
            &response.redirect_chain,
            &response.final_url,
        )
        .map_err(|message| format!("Failed to construct 'Worker': {message}"))?;
    }
    moli_fetch::ensure_http_status_success(response.final_url.as_str(), response.status, false)
        .map_err(|error| error.to_string())?;
    crate::worker::ensure_worker_script_mime_acceptable(
        &response.final_url,
        &response.headers,
        response.body_bytes(),
    )?;
    let (head, body) = response.into_text_parts();
    let mut final_url = head.final_url;
    final_url.set_fragment(script_url.fragment());
    let policy = WorkerScriptCsp::from_response(&head.headers, &final_url);
    Ok((final_url, body, policy))
}

fn worker_script_inherits_parent_service_worker_controller(script_url: &Url) -> bool {
    script_url.scheme() == "blob"
}

fn reserve_inherited_service_worker_worker_client_for_local_script(
    browser_context_runtime: crate::runtime::RendererBrowserContextRuntime,
    script_url: &Url,
    storage_key: String,
    secure_context: bool,
    parent_client_id: ServiceWorkerClientId,
) -> Option<ServiceWorkerClientId> {
    if !worker_script_inherits_parent_service_worker_controller(script_url) {
        return None;
    }
    browser_context_runtime.register_reserved_service_worker_worker_client_inheriting_controller(
        script_url.clone(),
        storage_key,
        ServiceWorkerClientType::DedicatedWorker,
        secure_context,
        parent_client_id,
    )
}

fn reserve_nested_inherited_service_worker_worker_client_for_local_script(
    script_url: &Url,
    context: &NestedWorkerContext,
    secure_context: bool,
) -> Option<ServiceWorkerClientId> {
    let service_worker_runtime = context.service_worker_runtime.as_ref()?;
    let parent_client_id = context.service_worker_client_id?;
    if !worker_script_inherits_parent_service_worker_controller(script_url) {
        return None;
    }
    service_worker_runtime.register_reserved_worker_client_inheriting_controller_from_client(
        script_url.clone(),
        context.creator_storage_key.serialized_storage_key(),
        ServiceWorkerClientType::DedicatedWorker,
        secure_context,
        parent_client_id,
    )
}

pub(in crate::context_bootstrap) fn is_cross_origin_http_worker_script(
    base_url: &Url,
    script_url: &Url,
) -> bool {
    matches!(script_url.scheme(), "http" | "https") && !moli_url::same_origin(base_url, script_url)
}

pub(in crate::context_bootstrap) fn throw_worker_dom_exception(
    scope: &mut v8::PinScope<'_, '_>,
    name: &'static str,
    _code: i32,
    message: &str,
) {
    let exception = crate::context_bootstrap::new_dom_exception_value(scope, message, name);
    scope.throw_exception(exception);
}

struct LocalWorkerScript {
    source: String,
    mime_type: String,
}

fn materialize_worker_script_source(
    script_url: &Url,
    client: &crate::network::ResourceRequestClient,
) -> Result<Option<LocalWorkerScript>, String> {
    let (source, mime_type) = match script_url.scheme() {
        "data" => {
            let resource_url = worker_script_resource_url(script_url);
            let source = crate::worker::decode_data_url_script_source(
                &resource_url,
                "Failed to construct 'Worker'",
            )?;
            (
                source,
                moli_web_mime::data_url_mime_type(resource_url.as_str()).unwrap_or_default(),
            )
        }
        "blob" => client.object_url_body_and_type(script_url).ok_or_else(|| {
            format!("Failed to construct 'Worker': blob URL `{script_url}` is unavailable.")
        })?,
        "http" | "https" => return Ok(None),
        _ => {
            return Err(format!(
                "Failed to construct 'Worker': URL scheme `{}` is not allowed.",
                script_url.scheme()
            ));
        }
    };
    Ok(Some(LocalWorkerScript { source, mime_type }))
}

fn local_worker_main_script_network_response(
    resource_url: &Url,
    script: &LocalWorkerScript,
) -> crate::protocol_types::NavigationResponse {
    let mime_type = if script.mime_type.is_empty() {
        "text/javascript"
    } else {
        &script.mime_type
    };
    crate::protocol_types::NavigationResponse::from_text_body(
        resource_url.clone(),
        200,
        vec![(
            "content-type".to_owned(),
            moli_fetch::header_value_from_byte_string(mime_type)
                .expect("serialized MIME types contain ByteStrings"),
        )],
        script.source.clone(),
    )
}

/// Get the WorkerHandle pointer from a Worker JS object.
pub(super) fn get_worker_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    worker: v8::Local<'s, v8::Object>,
) -> Option<*mut WorkerHandle> {
    let val = get_private_value(scope, worker, WORKER_HANDLE_SLOT)?;
    let external = v8::Local::<v8::External>::try_from(val).ok()?;
    let ptr = external.value() as *mut WorkerHandle;
    if ptr.is_null() { None } else { Some(ptr) }
}

fn set_worker_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    worker: v8::Local<'s, v8::Object>,
    handle: WorkerHandle,
) {
    let ptr = Box::into_raw(Box::new(handle));
    let external = v8::External::new(scope, ptr.cast());
    set_private_value(scope, worker, WORKER_HANDLE_SLOT, external.into());
}

pub(super) fn worker_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    worker: v8::Local<'s, v8::Object>,
) -> Option<DedicatedWorkerId> {
    let value = get_private_value(scope, worker, WORKER_ID_SLOT)?;
    value
        .integer_value(scope)
        .and_then(|id| u64::try_from(id).ok())
        .map(DedicatedWorkerId::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_script_url_query_uses_document_encoding_override() {
        let base = Url::parse("https://example.test/page.html").expect("base url");
        let resolved = resolve_worker_script_url(
            &base,
            "resources/worker.js?\u{00df}",
            Some(encoding_rs::WINDOWS_1252),
        )
        .expect("worker URL should resolve");

        assert_eq!(
            resolved.as_str(),
            "https://example.test/resources/worker.js?%DF"
        );
    }

    #[test]
    fn worker_script_url_query_defaults_to_utf8_without_document_encoding_override() {
        let base = Url::parse("https://example.test/page.html").expect("base url");
        let resolved = resolve_worker_script_url(&base, "resources/worker.js?\u{00df}", None)
            .expect("worker URL should resolve");

        assert_eq!(
            resolved.as_str(),
            "https://example.test/resources/worker.js?%C3%9F"
        );
    }

    #[test]
    fn only_blob_worker_scripts_inherit_parent_service_worker_controller() {
        assert!(worker_script_inherits_parent_service_worker_controller(
            &Url::parse("blob:https://example.test/id").expect("blob url")
        ));
        assert!(!worker_script_inherits_parent_service_worker_controller(
            &Url::parse("data:text/javascript,postMessage(1)").expect("data url")
        ));
        assert!(!worker_script_inherits_parent_service_worker_controller(
            &Url::parse("https://example.test/worker.js").expect("http url")
        ));
    }

    #[test]
    fn worker_script_url_resolves_parseable_non_fetch_schemes() {
        let base = Url::parse("https://example.test/page.html").expect("base url");

        for (input, expected) in [
            ("unsupported:", "unsupported:"),
            ("about:blank", "about:blank"),
            ("javascript:postMessage(1)", "javascript:postMessage(1)"),
        ] {
            let resolved = resolve_worker_script_url(&base, input, None)
                .expect("parseable worker URL should resolve");
            assert_eq!(resolved.as_str(), expected);
            assert!(
                !worker_script_scheme_can_load(&resolved),
                "{resolved} should not be routed to worker script fetch"
            );
        }
    }
}
