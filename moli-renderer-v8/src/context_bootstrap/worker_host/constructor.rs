use super::*;
use crate::web_api_interfaces;
use moli_webapi::worker_options::WorkerOptionsMembers;

use crate::context_bootstrap::navigation_serialize::current_document_referrer_policy;
use crate::document_runtime::DomHandle;
use crate::service_worker_runtime::{ServiceWorkerClientId, ServiceWorkerClientType};
use crate::types::DedicatedWorkerId;
use crate::webidl;
use crate::worker::{NestedWorkerContext, WorkerScriptKind};
use moli_encoding::{encode_url_query_for_legacy_web, form_output_encoding_for_label};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use url::Url;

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
    let audio_worklet_module_url = v8::Local::<v8::Object>::try_from(args.get(1))
        .ok()
        .and_then(|options| get_private_value(scope, options, AUDIO_WORKLET_WORKER_OPTION_SLOT))
        .and_then(|value| v8::Local::<v8::String>::try_from(value).ok())
        .and_then(|value| Url::parse(&value.to_rust_string_lossy(scope)).ok());
    WorkerObjectDeclaration::new()
        .initialize(scope, worker)
        .expect("Worker declaration should initialize");
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        let requirements = unsafe { &*host_ptr }.trusted_types_for_script_requirements(scope);
        let Some(script_url_input) = trusted_worker_script_url_string_or_throw(
            scope,
            script_url_value,
            requirements,
            "Worker constructor",
            "Worker",
        ) else {
            return;
        };
        let global = scope.get_current_context().global(scope);
        let document_referrer_policy = current_document_referrer_policy(scope, global);
        let host = unsafe { &mut *host_ptr };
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
        let network_partition_key = child_handle
            .and_then(|handle| host.child_browsing_context_network_partition_key(handle));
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
        let document_content_security_policies = host
            .local_worker_content_security_policy_source_for_owner(dispatch_scope)
            .map(|source| source.read().enforced_policies())
            .unwrap_or_default();
        let Some(creator_document_loader) =
            host.document_resource_loader_for_dispatch_scope(dispatch_scope)
        else {
            throw_type_error(
                scope,
                "Failed to construct 'Worker': execution context is no longer available.",
            );
            return;
        };
        let creator_request_client = creator_document_loader.request_client().clone();
        let Some(execution_context_owner) =
            host.current_window_execution_context_binding(scope, dispatch_scope)
        else {
            throw_type_error(
                scope,
                "Failed to construct 'Worker': execution context is no longer available.",
            );
            return;
        };
        let creator_policy_context =
            crate::network_host::effective_subresource_policy_context(scope, host, dispatch_scope);
        let Some(resolved_url) = resolve_dedicated_worker_url(
            scope,
            &base_url,
            &script_url_input,
            query_encoding,
            &creator_request_client,
            host.window_document_origin(dispatch_scope).as_deref(),
            &creator_storage_key,
        ) else {
            return;
        };
        let blocked_by_csp = host
            .check_worker_script_csp_for_owner(scope, dispatch_scope, &resolved_url)
            .blocks_request();
        if blocked_by_csp || !worker_script_scheme_can_load(&resolved_url) {
            let Some(outside_settings_load) =
                host.register_dedicated_worker_outside_settings_load(dispatch_scope)
            else {
                throw_type_error(
                    scope,
                    "Failed to construct 'Worker': execution context is no longer available.",
                );
                return;
            };
            let worker_id = host.register_loading_worker(
                scope,
                worker,
                creator_top_level_site,
                creator_storage_key,
                worker_options.name.clone(),
                worker_options.credentials_mode.0,
                None,
                outside_settings_load,
                execution_context_owner,
            );
            let recorded = host.record_dedicated_worker_target_created(
                worker_id,
                base_url,
                worker_script_resource_url(&resolved_url),
                worker_options.name,
            );
            debug_assert!(
                recorded,
                "newly registered DedicatedWorker must publish its target before load failure"
            );
            let started = host.start_failed_worker_script_load(
                worker_id,
                resolved_url,
                if blocked_by_csp {
                    "Failed to load worker script: blocked by Content Security Policy."
                } else {
                    "Failed to load worker script: unsupported worker script URL scheme."
                },
            );
            if !started {
                host.forget_worker(worker_id);
                throw_type_error(
                    scope,
                    "Failed to construct 'Worker': runtime is unavailable.",
                );
                return;
            }
            set_private_value(
                scope,
                worker,
                WORKER_ID_SLOT,
                v8::Number::new(scope, worker_id.as_u64() as f64).into(),
            );
            rv.set(worker.into());
            return;
        }
        // Capture the creator policy before loading the body so concurrent URL
        // revocation cannot leave a loaded script without its policy.
        let blob_policy = (resolved_url.scheme() == "blob")
            .then(|| crate::blob::object_url_policy(resolved_url.as_str()));
        let blob_access_key = crate::blob::ObjectUrlAccessKey::new(
            host.browser_context_runtime().storage_partition_identity(),
            creator_storage_key.clone(),
            host.window_message_source_security(dispatch_scope)
                .and_then(|security| security.opaque_origin()),
        );
        let (materialized, blob_load_failed) =
            match materialize_worker_script_source(&resolved_url, Some(&blob_access_key)) {
                Ok(source) => (source, false),
                Err(_) if resolved_url.scheme() == "blob" => (None, true),
                Err(message) => {
                    throw_type_error(scope, &message);
                    return;
                }
            };
        let creator_secure_context = host
            .current_runtime_window_execution_context_identity(scope)
            .and_then(|identity| {
                host.secure_context_available_for_window_execution_context_identity(identity)
            })
            .unwrap_or(false);
        let worker_id = if let Some(script_source) = materialized {
            let (inherited_policy, inherited_referrer_policy) = if let Some(policy) = blob_policy {
                let policy = policy.unwrap_or_default();
                (policy.content_security_policy, policy.referrer_policy)
            } else {
                (
                    host.local_worker_content_security_policy_source_for_owner(dispatch_scope)
                        .map(|source| source.read().clone())
                        .unwrap_or_default(),
                    document_referrer_policy,
                )
            };
            let request_url = worker_script_resource_url(&resolved_url);
            let network_response =
                local_worker_main_script_network_response(&resolved_url, &script_source);
            let secure_context =
                WorkerSecureContextPolicy::Inherited(creator_secure_context).resolve(&resolved_url);
            let network_policy = WorkerNetworkPolicy {
                secure_context: WorkerSecureContextPolicy::Inherited(secure_context),
                permission_overrides: host.permission_overrides().to_vec(),
                extra_http_headers: host.extra_http_headers().clone(),
                network_offline: host.network_offline(),
                blocked_url_patterns: host.blocked_url_patterns().to_vec(),
                network_partition_key: network_partition_key.clone(),
                hardware_concurrency_override: host
                    .navigator_overrides()
                    .queries
                    .hardware_concurrency,
            };
            let parent_service_worker_client_id =
                host.service_worker_client_id_for_worker_owner(owner_scope);
            let reserved_service_worker_client_id = if audio_worklet_module_url.is_some() {
                None
            } else {
                reserve_inherited_service_worker_worker_client_for_local_script(
                    host.browser_context_runtime(),
                    &resolved_url,
                    creator_storage_key.serialized_storage_key(),
                    secure_context,
                    parent_service_worker_client_id,
                )
            };
            let audio_worklet_fetch_context = audio_worklet_module_url.map(|module_url| {
                let document_url = creator_document_loader
                    .fetch_context()
                    .document_url()
                    .clone();
                crate::worker::AudioWorkletFetchContext {
                    module_url,
                    referrer_url: host
                        .document_referrer_source_url_for_dispatch_scope(dispatch_scope)
                        .unwrap_or_else(|| document_url.clone()),
                    document_url,
                    origin: creator_document_loader.fetch_context().request_origin(),
                    service_worker_client_id: parent_service_worker_client_id,
                }
            });
            let mut worker_policy_context = creator_policy_context;
            if resolved_url.scheme() == "data" {
                worker_policy_context.cross_origin_isolated = false;
            }
            // Local scripts inherit enforced COEP, but a report-only creator
            // with unsafe-none still reports the inheritance violation.
            if creator_policy_context
                .cross_origin_embedder_policy_report_only
                .enables_cross_origin_isolation()
                && !worker_policy_context
                    .cross_origin_embedder_policy
                    .enables_cross_origin_isolation()
            {
                let owner_url =
                    crate::context_bootstrap::worker_creator_document_url(host, dispatch_scope)
                        .expect("current Worker creator document");
                let allowed = crate::context_bootstrap::check_dedicated_worker_embedder_policy(
                    scope,
                    creator_policy_context,
                    worker_policy_context.cross_origin_embedder_policy,
                    &owner_url,
                    &resolved_url,
                );
                debug_assert!(
                    allowed,
                    "local scripts inherit their creator's enforced COEP"
                );
            }
            let mut options = WorkerSpawnOptions::new_with_request_client(
                script_source,
                resolved_url.to_string(),
                creator_request_client.clone(),
            )
            .with_resource_task_runner(creator_document_loader.task_runner())
            .with_script_kind(worker_options.worker_type)
            .with_content_security_policy_snapshot(inherited_policy)
            .with_referrer_policy(inherited_referrer_policy)
            .with_module_credentials_mode(worker_options.credentials_mode.0)
            .with_module_static_import_initiator_url(base_url.clone())
            .with_module_static_import_content_security_policies(document_content_security_policies)
            .with_network_policy(network_policy)
            .with_policy_context(worker_policy_context)
            .with_worker_context_runtime(host.browser_context_runtime().worker_context_runtime())
            .with_service_worker_runtime(host.browser_context_runtime().service_worker_runtime())
            .with_global_kind(WorkerGlobalKind::Dedicated {
                name: worker_options.name.clone(),
            })
            .with_storage_key_top_level_site(Some(creator_top_level_site.clone()))
            .with_creator_storage_key(creator_storage_key)
            .with_creator_message_security(host.window_message_source_security(dispatch_scope))
            .with_indexed_db_manager(host.indexed_db_manager())
            .with_storage_bucket_store(host.storage_bucket_store())
            .with_pause_evaluation_until_debugger(
                host.browser_context_runtime()
                    .dedicated_worker_waits_for_debugger(),
            );
            if let Some(client_id) = reserved_service_worker_client_id {
                options = options.with_reserved_service_worker_client_id(client_id);
            }
            if let Some(context) = audio_worklet_fetch_context {
                options = options.with_audio_worklet_fetch_context(context);
            }
            let wait_for_debugger = options.pause_evaluation_until_debugger;
            let worker_id = host.register_worker(
                scope,
                worker,
                options,
                execution_context_owner,
                base_url.clone(),
                request_url,
                worker_options.name.clone(),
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
            worker_id
        } else {
            let reserved_service_worker_client_id = if blob_load_failed {
                None
            } else {
                Some(
                    host.browser_context_runtime()
                        .register_reserved_service_worker_worker_client(
                            resolved_url.clone(),
                            creator_storage_key.serialized_storage_key(),
                            ServiceWorkerClientType::DedicatedWorker,
                            WorkerSecureContextPolicy::Inherited(creator_secure_context)
                                .resolve(&resolved_url),
                        ),
                )
            };
            let Some(outside_settings_load) =
                host.register_dedicated_worker_outside_settings_load(dispatch_scope)
            else {
                throw_type_error(
                    scope,
                    "Failed to construct 'Worker': execution context is no longer available.",
                );
                return;
            };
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
            let recorded = host.record_dedicated_worker_target_created(
                worker_id,
                base_url.clone(),
                worker_script_resource_url(&resolved_url),
                worker_options.name.clone(),
            );
            debug_assert!(
                recorded,
                "newly registered loading DedicatedWorker must publish its target before loading"
            );
            let started = if blob_load_failed {
                host.start_failed_worker_script_load(
                    worker_id,
                    resolved_url,
                    "Failed to load worker script: blob URL is unavailable.",
                )
            } else {
                host.start_worker_script_load(
                    scope,
                    worker_id,
                    resolved_url,
                    base_url,
                    creator_secure_context,
                    network_partition_key,
                    creator_policy_context,
                    worker_options.worker_type,
                    worker_options.credentials_mode.0,
                    document_referrer_policy,
                    document_content_security_policies,
                    worker_options.name.clone(),
                    reserved_service_worker_client_id,
                )
            };
            if !started {
                host.forget_worker(worker_id);
                throw_type_error(
                    scope,
                    "Failed to construct 'Worker': runtime is unavailable.",
                );
                return;
            }
            worker_id
        };
        set_private_value(
            scope,
            worker,
            WORKER_ID_SLOT,
            v8::Number::new(scope, worker_id.as_u64() as f64).into(),
        );
    } else if let Some(state) = crate::worker::get_worker_state(scope) {
        let Some(nested_context) =
            crate::worker::reserve_nested_worker_context(&mut state.borrow_mut())
        else {
            throw_type_error(
                scope,
                "Failed to construct 'Worker': execution context is no longer available.",
            );
            return;
        };
        let Some(script_url_input) = trusted_worker_script_url_string_or_throw(
            scope,
            script_url_value,
            crate::content_security_policy::TrustedTypesForScriptRequirements::enforced_only(
                nested_context.require_trusted_types_for_script,
            ),
            "Worker constructor",
            "Worker",
        ) else {
            return;
        };
        let Some(resolved_url) = resolve_dedicated_worker_url(
            scope,
            &nested_context.base_url,
            &script_url_input,
            None,
            nested_context.loader.request_client(),
            nested_context.creator_message_security.serialized_origin(),
            &nested_context.creator_storage_key,
        ) else {
            return;
        };
        // Only retain the wrapper once construction can no longer throw.
        state
            .borrow_mut()
            .register_nested_worker(scope, worker, nested_context.worker_id);
        if let Err(message) =
            crate::worker::check_and_queue_nested_worker_constructor_csp(scope, &resolved_url)
        {
            queue_nested_worker_script_load_error(
                scope,
                worker,
                &nested_context,
                &resolved_url,
                message,
            );
            return;
        }
        let loaded = match materialize_nested_worker_local_script(&resolved_url, &nested_context) {
            Ok(Some(source)) => source,
            Ok(None) => {
                start_nested_worker_script_load(
                    scope,
                    worker,
                    nested_context,
                    resolved_url,
                    worker_options,
                );
                return;
            }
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
                queue_nested_worker_script_load_error(
                    scope,
                    worker,
                    &nested_context,
                    &resolved_url,
                    message,
                );
                return;
            }
        };
        let secure_context = nested_context
            .network_policy
            .secure_context
            .resolve(&resolved_url);
        let reserved_client =
            reserve_nested_inherited_service_worker_worker_client_for_local_script(
                &resolved_url,
                &nested_context,
                secure_context,
            )
            .map(|client_id| ReservedNestedWorkerClient {
                runtime: nested_context
                    .service_worker_runtime
                    .clone()
                    .expect("reserved client runtime"),
                client_id: Some(client_id),
            });
        spawn_nested_worker_from_loaded_script(
            scope,
            worker,
            nested_context,
            resolved_url,
            worker_options,
            loaded,
            reserved_client,
        );
    } else {
        #[cfg(not(test))]
        {
            throw_type_error(
                scope,
                "Failed to construct 'Worker': execution context is no longer available.",
            );
            return;
        }

        #[cfg(test)]
        {
            // Narrow V8 surface tests intentionally install only the Worker
            // constructor. Their isolate owns one standalone fetch runtime;
            // each Worker receives only its cloneable request handle. The
            // production callback never admits a Worker without a registered
            // Document or parent Worker authority.
            let Some(request_client) = scope
                .get_slot::<crate::network::ResourceRequestClientOwner>()
                .map(crate::network::ResourceRequestClientOwner::handle)
            else {
                throw_type_error(
                    scope,
                    "Failed to construct 'Worker': standalone test fetch runtime is unavailable.",
                );
                return;
            };
            let Some(script_url_input) = trusted_worker_script_url_string_or_throw(
                scope,
                script_url_value,
                crate::content_security_policy::TrustedTypesForScriptRequirements::default(),
                "Worker constructor",
                "Worker",
            ) else {
                return;
            };
            let script_source = match Url::parse(&script_url_input)
                .ok()
                .map(|url| materialize_worker_script_source(&url, None))
            {
                Some(Ok(Some(source))) => source,
                Some(Ok(None)) | None => script_url_input.clone(),
                Some(Err(message)) => {
                    throw_type_error(scope, &message);
                    return;
                }
            };
            let worker_handle = spawn_worker_with_options(
                WorkerSpawnOptions::new_with_request_client(
                    script_source,
                    script_url_input,
                    request_client,
                )
                .with_resource_task_runner(crate::network::RendererResourceTaskRunner::for_test())
                .with_script_kind(worker_options.worker_type),
            );
            let handle_box = Box::new(worker_handle);
            let handle_ptr = Box::into_raw(handle_box);
            let external = v8::External::new(scope, handle_ptr as *mut std::ffi::c_void);
            set_private_value(scope, worker, WORKER_HANDLE_SLOT, external.into());
        }
    }

    rv.set(worker.into());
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

struct ReservedNestedWorkerClient {
    runtime: crate::service_worker_runtime::ServiceWorkerRuntimeService,
    client_id: Option<ServiceWorkerClientId>,
}

impl Drop for ReservedNestedWorkerClient {
    fn drop(&mut self) {
        if let Some(client_id) = self.client_id.take() {
            self.runtime.unregister_client(client_id);
        }
    }
}

pub(crate) struct NestedWorkerScriptLoad {
    context: NestedWorkerContext,
    script_url: Url,
    options: WorkerOptionsMembers,
    reserved_client: Option<ReservedNestedWorkerClient>,
}

pub(crate) struct NestedWorkerScriptLoadCompletion {
    worker_id: DedicatedWorkerId,
    result: Result<LoadedNestedWorkerScript, String>,
    timing: crate::context_bootstrap::ResourcePerformanceEntry,
}

impl std::fmt::Debug for NestedWorkerScriptLoadCompletion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NestedWorkerScriptLoadCompletion")
            .field("worker_id", &self.worker_id)
            .field("loaded", &self.result.is_ok())
            .finish_non_exhaustive()
    }
}

fn start_nested_worker_script_load(
    scope: &mut v8::PinScope<'_, '_>,
    worker: v8::Local<'_, v8::Object>,
    context: NestedWorkerContext,
    script_url: Url,
    options: WorkerOptionsMembers,
) {
    let cancel = moli_fetch::FetchCancelHandle::new();
    set_private_value(
        scope,
        worker,
        WORKER_ID_SLOT,
        v8::Number::new(scope, context.worker_id.as_u64() as f64).into(),
    );
    let Some(lease) = context.loader.register_load(
        crate::network::loads::ResourceLoadKind::Script,
        crate::network::loads::ResourceLoadDisposition::Ordinary,
        Some(cancel.clone()),
    ) else {
        queue_nested_worker_script_load_error(
            scope,
            worker,
            &context,
            &script_url,
            "Worker creator is no longer active.".to_owned(),
        );
        return;
    };
    let secure_context = context.network_policy.secure_context.resolve(&script_url);
    let reserved_client = context
        .service_worker_runtime
        .as_ref()
        .map(|runtime| ReservedNestedWorkerClient {
            runtime: runtime.clone(),
            client_id: Some(runtime.register_reserved_worker_client_with_storage_key(
                script_url.clone(),
                context.creator_storage_key.serialized_storage_key(),
                ServiceWorkerClientType::DedicatedWorker,
                secure_context,
            )),
        })
        // Network-only loads register their final response URL when the
        // global starts. Controlled requests need a reserved identity for
        // FetchEvent.resultingClientId before their script can run.
        .filter(|client| {
            client
                .runtime
                .matching_controller_for_client(client.client_id.expect("reserved worker client"))
                .is_some()
        });
    let reserved_client_id = reserved_client.as_ref().and_then(|client| client.client_id);
    let Some(origin) = crate::worker::worker_global_origin(scope) else {
        lease.finish();
        queue_nested_worker_script_load_error(
            scope,
            worker,
            &context,
            &script_url,
            "Worker creator settings are unavailable.".to_owned(),
        );
        return;
    };
    let timing = crate::context_bootstrap::FetchResourceTiming::capture_for_initiator_type(
        scope,
        &origin,
        match options.worker_type {
            WorkerScriptKind::Classic => "other",
            WorkerScriptKind::Module => "script",
        },
    );
    let script_kind = options.worker_type;
    let credentials = options.credentials_mode.0;
    if !crate::worker::begin_nested_worker_script_load(
        scope,
        context.worker_id,
        cancel.clone(),
        NestedWorkerScriptLoad {
            context: context.clone(),
            script_url: script_url.clone(),
            options,
            reserved_client,
        },
    ) {
        return;
    }
    let runner = lease.task_runner();
    runner.spawn(async move {
        let request_client = lease.request_client();
        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned()),
            result = fetch_nested_worker_main_script(&script_url, &context, &origin, script_kind, credentials, reserved_client_id, cancel.clone(), &request_client) => result,
        };
        let completed = std::time::Instant::now();
        let head = response.as_ref().ok().map(|response| response.head());
        let entry = timing.complete_worker_script_fetch(
            &worker_script_resource_url(&script_url), &origin,
            head.as_ref().zip(response.as_ref().ok().map(|response| response.body_bytes().len())),
            cancel.response_timing(), completed,
        );
        let result = response.and_then(|response| loaded_nested_worker_script_from_response(response, &script_url, &context));
        lease.finish();
        let wake_tx = context.wake_tx.clone();
        let _ = wake_tx.send(crate::worker::WorkerMessage::NestedWorkerScriptLoaded(Box::new(NestedWorkerScriptLoadCompletion {
            worker_id: context.worker_id, result, timing: entry,
        })));
    });
}

pub(crate) fn complete_nested_worker_script_load(
    scope: &mut v8::PinScope<'_, '_>,
    completion: NestedWorkerScriptLoadCompletion,
) {
    let NestedWorkerScriptLoadCompletion {
        worker_id,
        result,
        timing,
    } = completion;
    let Some(worker) = crate::worker::nested_worker_wrapper(scope, worker_id) else {
        return;
    };
    let Some(NestedWorkerScriptLoad {
        context,
        script_url,
        options,
        reserved_client,
    }) = crate::worker::take_nested_worker_script_load(scope, worker_id)
    else {
        return;
    };
    crate::context_bootstrap::record_resource_performance_entry(scope, timing);
    match result {
        Ok(loaded) => spawn_nested_worker_from_loaded_script(
            scope,
            worker,
            context,
            script_url,
            options,
            loaded,
            reserved_client,
        ),
        Err(message) => {
            queue_nested_worker_script_load_error(scope, worker, &context, &script_url, message)
        }
    }
}

fn spawn_nested_worker_from_loaded_script(
    scope: &mut v8::PinScope<'_, '_>,
    worker: v8::Local<'_, v8::Object>,
    nested_context: NestedWorkerContext,
    resolved_url: Url,
    worker_options: WorkerOptionsMembers,
    loaded: LoadedNestedWorkerScript,
    mut reserved_client: Option<ReservedNestedWorkerClient>,
) {
    let loaded_url = Url::parse(&loaded.script_url).expect("native Worker script URL");
    if !crate::context_bootstrap::check_dedicated_worker_embedder_policy(
        scope,
        nested_context.policy_context,
        loaded.policy_context.cross_origin_embedder_policy,
        &nested_context.base_url,
        &loaded_url,
    ) {
        queue_nested_worker_script_load_error(
            scope,
            worker,
            &nested_context,
            &resolved_url,
            "Worker script was blocked by Cross-Origin-Embedder-Policy.".to_owned(),
        );
        return;
    }
    if let Some(client) = reserved_client.as_ref()
        && !client.runtime.update_reserved_worker_client_creation_url(
            client.client_id.expect("reserved worker client"),
            loaded_url.clone(),
        )
    {
        queue_nested_worker_script_load_error(
            scope,
            worker,
            &nested_context,
            &resolved_url,
            "Worker client is no longer available.".to_owned(),
        );
        return;
    }
    let mut network_policy = nested_context.network_policy.clone();
    let secure_context = nested_context
        .network_policy
        .secure_context
        .resolve(&loaded_url);
    network_policy.secure_context = WorkerSecureContextPolicy::Inherited(secure_context);
    let mut worker_policy_context = loaded.policy_context;
    if resolved_url.scheme() == "data" {
        worker_policy_context.cross_origin_isolated = false;
    }
    let options = WorkerSpawnOptions::new_with_request_client(
        loaded.source,
        loaded.script_url,
        nested_context.loader.request_client().clone(),
    )
    .with_interception_context(nested_context.interception_context.clone())
    .with_resource_task_runner(nested_context.loader.task_runner())
    .with_content_security_policy_snapshot(loaded.content_security_policy)
    .with_referrer_policy(loaded.referrer_policy)
    .with_script_kind(worker_options.worker_type)
    .with_module_credentials_mode(worker_options.credentials_mode.0)
    .with_module_static_import_initiator_url(nested_context.base_url.clone())
    .with_module_static_import_content_security_policies(
        nested_context.module_static_import_content_security_policies,
    )
    .with_network_policy(network_policy)
    .with_policy_context(worker_policy_context)
    .with_worker_context_runtime(nested_context.worker_context_runtime.clone())
    .with_global_kind(WorkerGlobalKind::Dedicated {
        name: worker_options.name.clone(),
    })
    .with_storage_key_top_level_site(Some(nested_context.storage_key_top_level_site.clone()))
    .with_creator_storage_key(nested_context.creator_storage_key.clone())
    .with_creator_message_security(Some(nested_context.creator_message_security.clone()))
    .with_indexed_db_manager(nested_context.indexed_db_manager.clone())
    .with_storage_bucket_store(nested_context.storage_bucket_store.clone());
    let options = if let Some(runtime) = nested_context.service_worker_runtime.clone() {
        options.with_service_worker_runtime(runtime)
    } else {
        options
    };
    let options =
        if let Some(client_id) = reserved_client.as_ref().and_then(|client| client.client_id) {
            options.with_reserved_service_worker_client_id(client_id)
        } else {
            options
        };
    let mut worker_handle = spawn_worker_with_options(options);
    if let Some(client) = reserved_client.as_mut() {
        client.client_id = None;
    }
    if let Some(mut rx) = worker_handle.take_receiver() {
        let wake_tx = nested_context.wake_tx.clone();
        let closed_owner_error_tx = nested_context.closed_owner_error_tx;
        let worker_id = nested_context.worker_id;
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
    let registered = crate::worker::register_nested_worker_handle(
        scope,
        nested_context.worker_id,
        worker_handle,
    );
    debug_assert!(
        registered,
        "reserved nested Worker must own its native handle"
    );
    set_private_value(
        scope,
        worker,
        WORKER_ID_SLOT,
        v8::Number::new(scope, nested_context.worker_id.as_u64() as f64).into(),
    );
}

fn queue_nested_worker_script_load_error(
    scope: &mut v8::PinScope<'_, '_>,
    worker: v8::Local<'_, v8::Object>,
    context: &NestedWorkerContext,
    script_url: &Url,
    message: String,
) {
    crate::worker::fail_nested_worker_script_load(scope, context.worker_id);
    let _ = context
        .wake_tx
        .send(crate::worker::WorkerMessage::NestedWorkerEvent {
            worker_id: context.worker_id,
            message: Box::new(crate::worker::WorkerToParentMessage::Error(
                crate::worker::WorkerErrorReport::new(
                    message,
                    script_url.to_string(),
                    (0, 0),
                    crate::worker::WorkerParentErrorEventKind::Event,
                    crate::worker::WorkerErrorPhase::Bootstrap,
                    crate::worker::WorkerErrorSource::Runtime,
                ),
            )),
        });
    set_private_value(
        scope,
        worker,
        WORKER_ID_SLOT,
        v8::Number::new(scope, context.worker_id.as_u64() as f64).into(),
    );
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

struct LoadedNestedWorkerScript {
    script_url: String,
    source: String,
    content_security_policy: crate::content_security_policy::InheritedContentSecurityPolicy,
    referrer_policy: Option<String>,
    policy_context: crate::types::SubresourcePolicyContext,
}

fn materialize_nested_worker_local_script(
    script_url: &Url,
    context: &NestedWorkerContext,
) -> Result<Option<LoadedNestedWorkerScript>, String> {
    let blob_policy = (script_url.scheme() == "blob")
        .then(|| crate::blob::object_url_policy(script_url.as_str()));
    let blob_access_key = crate::blob::ObjectUrlAccessKey::new(
        context.worker_context_runtime.storage_partition_identity(),
        context.creator_storage_key.clone(),
        context.creator_message_security.opaque_origin(),
    );
    if let Some(source) = materialize_worker_script_source(script_url, Some(&blob_access_key))? {
        let (content_security_policy, referrer_policy) = if let Some(policy) = blob_policy {
            let policy = policy.unwrap_or_default();
            (policy.content_security_policy, policy.referrer_policy)
        } else {
            (
                context.content_security_policy_snapshot.clone(),
                context.referrer_policy.clone(),
            )
        };
        return Ok(Some(LoadedNestedWorkerScript {
            script_url: script_url.to_string(),
            source,
            content_security_policy,
            referrer_policy,
            policy_context: context.policy_context,
        }));
    }
    Ok(None)
}

async fn fetch_nested_worker_main_script(
    script_url: &Url,
    context: &NestedWorkerContext,
    origin: &moli_url::WebOrigin,
    script_kind: WorkerScriptKind,
    module_credentials_mode: moli_fetch::RequestCredentialsMode,
    reserved_client_id: Option<ServiceWorkerClientId>,
    cancel: moli_fetch::FetchCancelHandle,
    request_client: &crate::network::ResourceRequestClient,
) -> Result<crate::protocol_types::NavigationResponse, String> {
    let resource_url = worker_script_resource_url(script_url);
    let request = moli_fetch::Request::new("GET", resource_url.as_str(), None, vec![])
        .map_err(|error| error.to_string())?
        .with_request_mode(moli_fetch::RequestMode::SameOrigin)
        .with_browser_request_metadata(moli_fetch::BrowserRequestMetadata::Worker)
        .with_credentials_mode(match script_kind {
            WorkerScriptKind::Classic => moli_fetch::RequestCredentialsMode::SameOrigin,
            WorkerScriptKind::Module => module_credentials_mode,
        })
        .with_page_network_policy()
        .with_network_partition_key(context.network_policy.network_partition_key.clone())
        .with_initiator_url(&context.base_url)
        .with_request_origin(origin.clone())
        .with_script_fetch_metadata(moli_fetch::ScriptFetchRequestMetadata {
            document_referrer_policy: context.referrer_policy.clone(),
            ..Default::default()
        });
    if let (Some(runtime), Some(client_id)) = (&context.service_worker_runtime, reserved_client_id)
        && let Some(response) = runtime
            .fetch_main_resource_for_worker_client(
                client_id,
                context.service_worker_client_id,
                &request,
                request_client,
                context.loader.task_runner(),
                crate::service_worker_runtime::ServiceWorkerRequestDestination::Worker,
                cancel.clone(),
            )
            .await?
    {
        return Ok(response);
    }
    request_client
        .fetch_text_stream_with_cancel(request, cancel)
        .await
        .map(crate::protocol_types::NavigationResponse::from)
        .map_err(|error| format!("Failed to load worker script `{resource_url}`: {error}"))
}

fn loaded_nested_worker_script_from_response(
    response: crate::protocol_types::NavigationResponse,
    script_url: &Url,
    context: &NestedWorkerContext,
) -> Result<LoadedNestedWorkerScript, String> {
    let head = response.head();
    if !context.loader.request_client().web_security_disabled() {
        crate::worker::ensure_worker_script_redirect_chain_same_origin(
            &context.base_url,
            &head.redirect_chain,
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
    let source = response.body_text().to_owned();
    let policy_context = crate::worker::dedicated_worker_policy_context_from_headers(
        &head.headers,
        context.policy_context,
    );
    let referrer_policy =
        crate::referrer_policy::response_referrer_policy_from_headers(&head.headers);
    let policy = crate::content_security_policy::InheritedContentSecurityPolicy {
        self_url: Some(head.final_url.clone()),
        header_policies: crate::content_security_policy::content_security_policy_headers(
            &head.headers,
        ),
        report_only_policies:
            crate::content_security_policy::content_security_policy_report_only_headers(
                &head.headers,
            ),
        reporting_endpoints:
            crate::content_security_policy::content_security_policy_reporting_endpoints_from_headers(
                &head.headers,
                &head.final_url,
            ),
        meta_policies: Vec::new(),
    };
    let mut final_url = head.final_url;
    final_url.set_fragment(script_url.fragment());
    Ok(LoadedNestedWorkerScript {
        script_url: final_url.to_string(),
        source,
        content_security_policy: policy,
        referrer_policy,
        policy_context,
    })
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

pub(in crate::context_bootstrap) fn materialize_worker_script_source(
    script_url: &Url,
    blob_access_key: Option<&crate::blob::ObjectUrlAccessKey>,
) -> Result<Option<String>, String> {
    match script_url.scheme() {
        "data" => {
            let resource_url = worker_script_resource_url(script_url);
            crate::worker::decode_data_url_script_source(
                &resource_url,
                "Failed to construct 'Worker'",
            )
            .map(Some)
        }
        "blob" => blob_access_key
            .and_then(|access_key| {
                crate::blob::object_url_body_and_type_with_access_key(
                    worker_script_resource_url(script_url).as_str(),
                    access_key,
                )
            })
            .map(|(body, _)| Some(body))
            .ok_or_else(|| {
                format!(
                    "Failed to construct 'Worker': blob URL `{}` is unavailable.",
                    script_url
                )
            }),
        "http" | "https" => Ok(None),
        _ => Err(format!(
            "Failed to construct 'Worker': URL scheme `{}` is not allowed.",
            script_url.scheme()
        )),
    }
}

fn local_worker_main_script_network_response(
    script_url: &Url,
    source: &str,
) -> crate::protocol_types::NavigationResponse {
    let resource_url = worker_script_resource_url(script_url);
    let mime_type = match script_url.scheme() {
        "blob" => crate::blob::object_url_body_and_type(resource_url.as_str())
            .map(|(_, mime_type)| mime_type),
        "data" => moli_web_mime::data_url_mime_type(resource_url.as_str()),
        _ => None,
    }
    .filter(|mime_type| !mime_type.is_empty())
    .unwrap_or_else(|| "text/javascript".to_owned());
    crate::protocol_types::NavigationResponse::from_text_body(
        resource_url,
        200,
        vec![(
            "content-type".to_owned(),
            moli_fetch::header_value_from_byte_string(&mime_type)
                .expect("serialized MIME types contain ByteStrings"),
        )],
        source.to_owned(),
    )
}

/// Get the WorkerHandle pointer from a Worker JS object.
#[cfg(test)]
pub(super) fn get_worker_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    worker: v8::Local<'s, v8::Object>,
) -> Option<*mut WorkerHandle> {
    let val = get_private_value(scope, worker, WORKER_HANDLE_SLOT)?;
    let external = v8::Local::<v8::External>::try_from(val).ok()?;
    let ptr = external.value() as *mut WorkerHandle;
    if ptr.is_null() { None } else { Some(ptr) }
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
