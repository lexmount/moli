use super::*;

pub(super) fn install_service_worker_global_runtime<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    registration_id: crate::runtime::ServiceWorkerRegistrationId,
    version_id: crate::runtime::ServiceWorkerVersionId,
    scope_url: &Url,
) -> Result<()> {
    let registration = build_service_worker_global_registration(
        scope,
        registration_id,
        Some(version_id),
        scope_url,
    )?;
    set_private_value(
        scope,
        global,
        SERVICE_WORKER_GLOBAL_REGISTRATION_SLOT,
        registration.into(),
    );
    let clients = ServiceWorkerClientsDeclaration::default()
        .bind(scope)
        .map_err(|error| anyhow!("failed to build service worker clients: {error}"))?;
    ServiceWorkerGlobalRuntimeDeclaration::new(registration, clients)
        .initialize(scope, global)
        .map_err(|error| anyhow!("failed to initialize service worker global: {error}"))
}

pub(super) fn build_service_worker_global_registration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    registration_id: crate::runtime::ServiceWorkerRegistrationId,
    version_id: Option<crate::runtime::ServiceWorkerVersionId>,
    scope_url: &Url,
) -> Result<v8::Local<'s, v8::Object>> {
    let sync_manager = ServiceWorkerGlobalSyncManagerDeclaration {
        register: (),
        get_tags: (),
    }
    .bind(scope)
    .map_err(|error| anyhow!("failed to build service worker sync manager: {error:?}"))?;
    let periodic_sync_manager = ServiceWorkerGlobalPeriodicSyncManagerDeclaration {
        register: (),
        get_tags: (),
        unregister: (),
    }
    .bind(scope)
    .map_err(|error| anyhow!("failed to build service worker periodic sync manager: {error:?}"))?;
    let push_manager = crate::context_bootstrap::push_interfaces::build_manager(scope)
        .ok_or_else(|| anyhow!("failed to build service worker push manager"))?;
    let navigation_preload =
        build_service_worker_global_navigation_preload_manager(scope, registration_id)?;
    let prototype = crate::context_bootstrap::ensure_intrinsic_interface_prototype(
        scope,
        "ServiceWorkerRegistration",
    )?;
    let update_via_cache = get_worker_state(scope)
        .and_then(|state| {
            state
                .borrow()
                .service_worker_registration
                .as_ref()
                .map(|snapshot| snapshot.update_via_cache().as_str())
        })
        .unwrap_or("imports");
    let registration = ServiceWorkerRegistrationObjectDeclaration {
        prototype,
        scope: scope_url.as_str().to_owned(),
        update_via_cache,
        sync: Some(sync_manager),
        periodic_sync: Some(periodic_sync_manager),
        push_manager: Some(push_manager),
        navigation_preload: Some(navigation_preload),
    }
    .bind(scope)
    .map_err(|error| anyhow!("failed to build service worker registration: {error:?}"))?;
    crate::context_bootstrap::initialize_simple_event_target(scope, registration);
    let scope_value = v8_string(scope, scope_url.as_str())
        .ok_or_else(|| anyhow!("failed to allocate service worker registration scope"))?;
    set_private_value(
        scope,
        registration,
        SERVICE_WORKER_REGISTRATION_SCOPE_SLOT,
        scope_value.into(),
    );
    let registration_id_value = v8::BigInt::new_from_u64(scope, registration_id.as_u64());
    set_private_value(
        scope,
        registration,
        SERVICE_WORKER_REGISTRATION_ID_SLOT,
        registration_id_value.into(),
    );
    if let Some(version_id) = version_id {
        let version_id_value = v8::BigInt::new_from_u64(scope, version_id.as_u64());
        set_private_value(
            scope,
            registration,
            SERVICE_WORKER_VERSION_ID_SLOT,
            version_id_value.into(),
        );
    }
    Ok(registration)
}

pub(in crate::worker) fn apply_service_worker_registration_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    task: crate::service_worker_runtime::ServiceWorkerRegistrationTask,
) {
    use crate::types::ServiceWorkerLifecycleClientEvent;

    let Some(state) = get_worker_state(scope) else {
        return;
    };
    if !state.borrow().callback_task_delivery_allowed() {
        return;
    }
    let own_registration = matches!(state.borrow().global_kind, WorkerGlobalKind::Service { registration_id, .. } if registration_id == task.registration.registration_id());
    if own_registration {
        state.borrow_mut().service_worker_registration = Some(task.registration.clone());
    }
    let Ok(registration) = build_worker_service_worker_registration(scope, &task.registration)
    else {
        return;
    };
    {
        let mut state = state.borrow_mut();
        if let Some(entry) = state
            .service_worker_registrations
            .get_mut(&task.registration.registration_id())
        {
            entry.snapshot = task.registration.clone();
        }
    }
    let update_via_cache = v8str(scope, task.registration.update_via_cache().as_str());
    set_private_value(
        scope,
        registration,
        crate::context_bootstrap::service_worker_interfaces::REGISTRATION_UPDATE_VIA_CACHE,
        update_via_cache.into(),
    );
    // Materialize the slot objects before dispatch, reusing this realm's
    // wrappers. Getters only observe this task's snapshot, never owner state.
    for version in [
        task.registration.installing(),
        task.registration.waiting(),
        task.registration.active(),
    ]
    .into_iter()
    .flatten()
    {
        if let Ok(worker) = build_service_worker_global_service_worker(scope, version) {
            set_service_worker_object_state(scope, worker, version.state());
        }
    }
    for event in task.events {
        match event {
            ServiceWorkerLifecycleClientEvent::UpdateFound => {
                dispatch_service_worker_object_event(scope, registration, "updatefound");
            }
            ServiceWorkerLifecycleClientEvent::WorkerStateChanged(change) => {
                let worker = state
                    .borrow()
                    .service_worker_objects
                    .get(&change.version_id)
                    .cloned();
                if let Some(worker) = worker {
                    let worker = v8::Local::new(scope, worker);
                    set_service_worker_object_state(scope, worker, change.state.as_str());
                    dispatch_service_worker_object_event(scope, worker, "statechange");
                }
            }
        }
    }
}

fn set_service_worker_object_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    worker: v8::Local<'s, v8::Object>,
    state: &'static str,
) {
    let state = v8str(scope, state);
    set_private_value(
        scope,
        worker,
        crate::context_bootstrap::service_worker_interfaces::WORKER_STATE,
        state.into(),
    );
}

fn dispatch_service_worker_object_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    event_type: &str,
) {
    let Ok(prototype) =
        crate::context_bootstrap::ensure_intrinsic_interface_prototype(scope, "Event")
    else {
        return;
    };
    let event = moli_webapi_declare::web_api_object(scope);
    let _ = event.set_prototype(scope, prototype.into());
    crate::context_bootstrap::initialize_event_object(scope, event, event_type, false, false);
    crate::context_bootstrap::mark_event_trusted(scope, event);
    crate::context_bootstrap::dispatch_simple_event_target_event(scope, target, event_type, event);
}

fn build_service_worker_global_navigation_preload_manager<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    registration_id: crate::runtime::ServiceWorkerRegistrationId,
) -> Result<v8::Local<'s, v8::Object>> {
    let prototype = crate::context_bootstrap::ensure_intrinsic_interface_prototype(
        scope,
        "NavigationPreloadManager",
    )?;
    let navigation_preload = NavigationPreloadManagerObjectDeclaration::new(prototype)
        .bind(scope)
        .map_err(|error| anyhow!("failed to build navigation preload manager: {error:?}"))?;
    let id = v8::BigInt::new_from_u64(scope, registration_id.as_u64());
    set_private_value(
        scope,
        navigation_preload,
        SERVICE_WORKER_NAVIGATION_PRELOAD_MANAGER_ID_SLOT,
        id.into(),
    );
    Ok(navigation_preload)
}

enum ServiceWorkerRegistrationWorkerPhase {
    Installing,
    Waiting,
    Active,
}

pub(super) fn service_worker_registration_installing_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(service_worker_registration_worker_value(
        scope,
        args.this(),
        ServiceWorkerRegistrationWorkerPhase::Installing,
    ));
}

pub(super) fn service_worker_registration_waiting_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(service_worker_registration_worker_value(
        scope,
        args.this(),
        ServiceWorkerRegistrationWorkerPhase::Waiting,
    ));
}

pub(super) fn service_worker_registration_active_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    rv.set(service_worker_registration_worker_value(
        scope,
        args.this(),
        ServiceWorkerRegistrationWorkerPhase::Active,
    ));
}

fn service_worker_registration_worker_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    registration: v8::Local<'s, v8::Object>,
    phase: ServiceWorkerRegistrationWorkerPhase,
) -> v8::Local<'s, v8::Value> {
    let Some(state) = get_worker_state(scope) else {
        return v8::null(scope).into();
    };
    let registration_id =
        get_private_value(scope, registration, SERVICE_WORKER_REGISTRATION_ID_SLOT)
            .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())
            .map(|value| value.u64_value().0);
    let snapshot = {
        let state = state.borrow();
        state
            .service_worker_registrations
            .values()
            .find(|entry| Some(entry.snapshot.registration_id().as_u64()) == registration_id)
            .map(|entry| entry.snapshot.clone())
            .or_else(|| {
                state
                    .service_worker_registration
                    .as_ref()
                    .filter(|snapshot| Some(snapshot.registration_id().as_u64()) == registration_id)
                    .cloned()
            })
    };
    let Some(snapshot) = snapshot else {
        return v8::null(scope).into();
    };
    let version = match phase {
        ServiceWorkerRegistrationWorkerPhase::Installing => snapshot.installing(),
        ServiceWorkerRegistrationWorkerPhase::Waiting => snapshot.waiting(),
        ServiceWorkerRegistrationWorkerPhase::Active => snapshot.active(),
    };
    version
        .and_then(|version| build_service_worker_global_service_worker(scope, version).ok())
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into())
}

pub(in crate::worker) fn build_service_worker_global_service_worker<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    version: &crate::service_worker_runtime::ServiceWorkerVersionSnapshot,
) -> Result<v8::Local<'s, v8::Object>> {
    build_worker_service_worker_object(
        scope,
        version.version_id(),
        version.script_url(),
        version.state(),
    )
}

pub(crate) fn worker_service_worker_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    version_id: ServiceWorkerVersionId,
    script_url: &Url,
    lifecycle_state: &'static str,
) -> Option<v8::Local<'s, v8::Object>> {
    get_worker_state(scope)?;
    build_worker_service_worker_object(scope, version_id, script_url, lifecycle_state).ok()
}

fn build_worker_service_worker_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    version_id: ServiceWorkerVersionId,
    script_url: &Url,
    lifecycle_state: &'static str,
) -> Result<v8::Local<'s, v8::Object>> {
    if let Some(state) = get_worker_state(scope)
        && let Some(worker) = state.borrow().service_worker_objects.get(&version_id)
    {
        return Ok(v8::Local::new(scope, worker));
    }
    let prototype =
        crate::context_bootstrap::ensure_intrinsic_interface_prototype(scope, "ServiceWorker")?;
    let worker = ServiceWorkerObjectDeclaration {
        prototype,
        script_url: script_url.as_str().to_owned(),
        state: lifecycle_state,
    }
    .bind(scope)
    .map_err(|error| anyhow!("failed to build worker ServiceWorker object: {error:?}"))?;
    let version_id_value = v8::BigInt::new_from_u64(scope, version_id.as_u64());
    set_private_value(
        scope,
        worker,
        SERVICE_WORKER_VERSION_ID_SLOT,
        version_id_value.into(),
    );
    initialize_simple_event_target(scope, worker);
    if let Some(state) = get_worker_state(scope) {
        state
            .borrow_mut()
            .service_worker_objects
            .insert(version_id, v8::Global::new(scope, worker));
    }
    Ok(worker)
}

pub(super) fn service_worker_registration_update_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if get_worker_state(scope).is_some_and(|state| {
        !matches!(state.borrow().global_kind, crate::worker::thread::WorkerGlobalKind::Service { .. })
    }) {
        update_worker_container_registration(scope, args, rv);
        return;
    }
    const RUNTIME_UNAVAILABLE: &str = "Failed to execute 'update' on 'ServiceWorkerRegistration': Service Worker runtime is unavailable.";
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        reject_worker_type_error(
            scope,
            resolver,
            "Failed to execute 'update' on 'ServiceWorkerRegistration': registration is unavailable.",
        );
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        reject_worker_type_error(scope, resolver, RUNTIME_UNAVAILABLE);
        return;
    };
    let sent = state
        .borrow_mut()
        .service_worker_requests()
        .registration_updates
        .publish_request(
            PendingServiceWorkerRegistrationUpdate {
                resolver: v8::Global::new(scope, resolver),
                registration: v8::Global::new(scope, args.this()),
            },
            |request_id| {
                parent_tx
                    .send(WorkerToParentMessage::ServiceWorkerRegistrationUpdate(
                        crate::runtime::ServiceWorkerRegistrationUpdate {
                            request_id,
                            registration_id,
                            version_id,
                        },
                    ))
                    .is_ok()
            },
        );
    if !sent {
        reject_worker_type_error(scope, resolver, RUNTIME_UNAVAILABLE);
    }
}

fn update_worker_container_registration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    rv.set(resolver.get_promise(scope).into());
    let registration_id =
        get_private_value(scope, args.this(), SERVICE_WORKER_REGISTRATION_ID_SLOT)
            .and_then(|value| v8::Local::<v8::BigInt>::try_from(value).ok())
            .map(|value| value.u64_value())
            .filter(|(_, lossless)| *lossless)
            .map(|(value, _)| {
                crate::service_worker_runtime::ServiceWorkerRegistrationId::from_u64_for_binding(
                    value,
                )
            });
    let Some(registration_id) = registration_id else {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Illegal invocation of ServiceWorkerRegistration.update",
                ),
            ),
        );
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        return;
    };
    let Some(runtime) = worker_service_worker_runtime(scope) else {
        let error = crate::context_bootstrap::new_dom_exception_value(
            scope,
            "The registration runtime is unavailable.",
            "InvalidStateError",
        );
        let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
        return;
    };
    let request = {
        let mut state = state.borrow_mut();
        let caller_version_id = match state.global_kind {
            crate::worker::thread::WorkerGlobalKind::Service { version_id, .. } => Some(version_id),
            _ => None,
        };
        let Some(document_url) = state.current_script_url.clone() else {
            return;
        };
        let request_id = state
            .service_worker_requests()
            .container_updates
            .insert_request(PendingServiceWorkerUpdate {
                resolver: v8::Global::new(scope, resolver),
                registration: Some(v8::Global::new(scope, args.this())),
            });
        crate::service_worker_runtime::ServiceWorkerContainerUpdate {
            registration_id,
            caller_version_id,
            storage_key: state.storage_key.serialized_storage_key(),
            document_url,
            request_client: state.loader.request_client().clone(),
            network_policy: crate::worker::handle::WorkerNetworkPolicy {
                hardware_concurrency_override: None,
                secure_context: crate::worker::WorkerSecureContextPolicy::Inherited(
                    state.secure_context,
                ),
                permission_overrides: state.permission_overrides.clone(),
                extra_http_headers: state.extra_http_headers.clone(),
                network_offline: state.network_offline,
                blocked_url_patterns: state.blocked_url_patterns.clone(),
                network_partition_key: state.network_partition_key.clone(),
            },
            worker_context_runtime: state.worker_context_runtime.clone(),
            broadcast_channel_top_level_site: Some(state.storage_key.top_level_site().to_owned()),
            indexed_db_manager: state.indexed_db_manager.clone(),
            storage_bucket_store: state.storage_bucket_store.clone(),
            completion: crate::service_worker_runtime::ServiceWorkerRegisterJob::WorkerContainer {
                request_id,
                completion_tx: state.worker_wake_tx.clone(),
            },
        }
    };
    runtime.start_registration_update(request);
}

pub(super) fn service_worker_registration_unregister_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    rv.set(resolver.get_promise(scope).into());
    worker_service_worker_registration_unregister(scope, args.this(), resolver);
}

pub(super) fn service_worker_registration_show_notification_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let Some((title, options)) =
        crate::context_bootstrap::notification_options_payload(scope, &args)
    else {
        return;
    };
    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Failed to execute 'showNotification' on 'ServiceWorkerRegistration': registration is unavailable.",
                ),
            ),
        );
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Failed to execute 'showNotification' on 'ServiceWorkerRegistration': Service Worker runtime is unavailable.",
                ),
            ),
        );
        return;
    };
    let permission_state = {
        let state = state.borrow();
        worker_permission_state(&state, "notifications")
    };
    if permission_state != "granted" {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Failed to execute 'showNotification' on 'ServiceWorkerRegistration': notification permission has not been granted.",
                ),
            ),
        );
        return;
    }
    let sent = state
        .borrow_mut()
        .service_worker_requests()
        .show_notifications
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(WorkerToParentMessage::ServiceWorkerShowNotification(
                    Box::new(crate::runtime::ServiceWorkerShowNotification {
                        request_id,
                        registration_id,
                        version_id,
                        title,
                        tag: options.tag,
                        metadata: options.metadata,
                        actions: options.actions,
                        data: options.data,
                    }),
                ))
                .is_ok()
        });
    if !sent {
        reject_worker_type_error(
            scope,
            resolver,
            "Failed to execute 'showNotification' on 'ServiceWorkerRegistration': Service Worker runtime is unavailable.",
        );
    }
}

pub(super) fn service_worker_registration_get_notifications_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let Some(tag) = crate::context_bootstrap::notification_get_options_tag(scope, args.get(0))
    else {
        return;
    };
    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Failed to execute 'getNotifications' on 'ServiceWorkerRegistration': registration is unavailable.",
                ),
            ),
        );
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Failed to execute 'getNotifications' on 'ServiceWorkerRegistration': Service Worker runtime is unavailable.",
                ),
            ),
        );
        return;
    };
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .get_notifications
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(WorkerToParentMessage::ServiceWorkerGetNotifications(
                    crate::runtime::ServiceWorkerGetNotifications {
                        request_id,
                        registration_id,
                        version_id,
                        tag,
                    },
                ))
                .is_ok()
        });
}

pub(super) fn service_worker_sync_manager_register_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let Some(tag) = webidl::required_argument::<webidl::DomString>(
        scope,
        &args,
        0,
        webidl::Context::argument("SyncManager.register", 1),
        "Failed to execute 'register' on 'SyncManager': 1 argument required, but only 0 present.",
    ) else {
        return;
    };
    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Failed to execute 'register' on 'SyncManager': registration is unavailable.",
                ),
            ),
        );
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Failed to execute 'register' on 'SyncManager': Service Worker runtime is unavailable.",
                ),
            ),
        );
        return;
    };
    let permission_state = {
        let state = state.borrow();
        service_worker_background_sync_permission_state(&state)
    };
    if permission_state != "granted" {
        let reason = worker_dom_exception_value(
            scope,
            "Background Sync permission has not been granted.",
            "NotAllowedError",
        );
        let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
        return;
    }
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .sync_registrations
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(WorkerToParentMessage::ServiceWorkerSyncRegistration(
                    crate::runtime::ServiceWorkerSyncRegistration {
                        request_id,
                        registration_id,
                        version_id,
                        tag: tag.0,
                    },
                ))
                .is_ok()
        });
}

pub(super) fn service_worker_sync_manager_get_tags_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Failed to execute 'getTags' on 'SyncManager': registration is unavailable.",
                ),
            ),
        );
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Failed to execute 'getTags' on 'SyncManager': Service Worker runtime is unavailable.",
                ),
            ),
        );
        return;
    };
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .sync_get_tags
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(WorkerToParentMessage::ServiceWorkerSyncGetTags(
                    crate::runtime::ServiceWorkerSyncGetTags {
                        request_id,
                        registration_id,
                        version_id,
                    },
                ))
                .is_ok()
        });
}

pub(super) fn service_worker_periodic_sync_manager_register_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let Some(tag) = webidl::required_argument::<webidl::DomString>(
        scope,
        &args,
        0,
        webidl::Context::argument("PeriodicSyncManager.register", 1),
        "Failed to execute 'register' on 'PeriodicSyncManager': 1 argument required, but only 0 present.",
    ) else {
        return;
    };
    let Some(options) = service_worker_periodic_sync_options(scope, args.get(1)) else {
        return;
    };
    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Failed to execute 'register' on 'PeriodicSyncManager': registration is unavailable.",
                ),
            ),
        );
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Failed to execute 'register' on 'PeriodicSyncManager': Service Worker runtime is unavailable.",
                ),
            ),
        );
        return;
    };
    let permission_state = {
        let state = state.borrow();
        service_worker_periodic_sync_permission_state(&state)
    };
    if permission_state != "granted" {
        let reason = worker_dom_exception_value(
            scope,
            "Periodic Background Sync permission has not been granted.",
            "NotAllowedError",
        );
        let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
        return;
    }
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .periodic_sync_registrations
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(
                    WorkerToParentMessage::ServiceWorkerPeriodicSyncRegistration(
                        crate::runtime::ServiceWorkerPeriodicSyncRegistration {
                            request_id,
                            registration_id,
                            version_id,
                            tag: tag.0,
                            min_interval_ms: options.min_interval,
                        },
                    ),
                )
                .is_ok()
        });
}

pub(super) fn service_worker_periodic_sync_manager_get_tags_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Failed to execute 'getTags' on 'PeriodicSyncManager': registration is unavailable.",
                ),
            ),
        );
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(
                scope,
                v8str(
                    scope,
                    "Failed to execute 'getTags' on 'PeriodicSyncManager': Service Worker runtime is unavailable.",
                ),
            ),
        );
        return;
    };
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .periodic_sync_get_tags
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(WorkerToParentMessage::ServiceWorkerPeriodicSyncGetTags(
                    crate::runtime::ServiceWorkerPeriodicSyncGetTags {
                        request_id,
                        registration_id,
                        version_id,
                    },
                ))
                .is_ok()
        });
}

pub(super) fn service_worker_periodic_sync_manager_unregister_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let Some(tag) = webidl::required_argument::<webidl::DomString>(
        scope,
        &args,
        0,
        webidl::Context::argument("PeriodicSyncManager.unregister", 1),
        "Failed to execute 'unregister' on 'PeriodicSyncManager': 1 argument required, but only 0 present.",
    ) else {
        return;
    };
    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        return;
    };
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .periodic_sync_unregistrations
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(
                    WorkerToParentMessage::ServiceWorkerPeriodicSyncUnregistration(
                        crate::runtime::ServiceWorkerPeriodicSyncUnregistration {
                            request_id,
                            registration_id,
                            version_id,
                            tag: tag.0,
                        },
                    ),
                )
                .is_ok()
        });
}

use moli_webapi::worker_options::service_worker::service_worker_periodic_sync_options;

fn service_worker_background_sync_permission_state(state: &WorkerGlobalState) -> String {
    if !state.secure_context {
        return "denied".to_owned();
    }
    match worker_permission_state(state, "background-sync").as_str() {
        "granted" => "granted",
        "denied" => "denied",
        _ => "prompt",
    }
    .to_owned()
}

fn service_worker_periodic_sync_permission_state(state: &WorkerGlobalState) -> String {
    if !state.secure_context {
        return "denied".to_owned();
    }
    match worker_permission_state(state, "periodic-background-sync").as_str() {
        "granted" => "granted",
        "denied" => "denied",
        _ => "prompt",
    }
    .to_owned()
}

pub(super) fn service_worker_navigation_preload_manager_enable_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    service_worker_navigation_preload_manager_set_enabled(scope, args, rv, true);
}

pub(super) fn service_worker_navigation_preload_manager_disable_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    service_worker_navigation_preload_manager_set_enabled(scope, args, rv, false);
}

fn service_worker_navigation_preload_manager_set_enabled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
    enabled: bool,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());
    let Some(registration_id) =
        service_worker_navigation_preload_manager_id_from_this(scope, args.this())
    else {
        reject_worker_type_error(
            scope,
            resolver,
            "Failed to execute navigation preload operation: registration is unavailable.",
        );
        return;
    };
    let Some(runtime) = worker_service_worker_runtime(scope) else {
        reject_worker_type_error(
            scope,
            resolver,
            "Failed to execute navigation preload operation: Service Worker runtime is unavailable.",
        );
        return;
    };
    match runtime.set_navigation_preload_enabled_for_registration(registration_id, enabled) {
        Ok(()) => {
            let _ =
                moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        }
        Err(error) => reject_worker_navigation_preload_state_error(scope, resolver, error),
    }
}

pub(super) fn service_worker_navigation_preload_manager_set_header_value_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());
    let header_value = match service_worker_navigation_preload_header_value(scope, &args) {
        Ok(header_value) => header_value,
        Err(error) => {
            reject_worker_type_error(scope, resolver, &error.to_string());
            return;
        }
    };
    if !service_worker_navigation_preload_valid_header_value(&header_value) {
        reject_worker_type_error(
            scope,
            resolver,
            "The string provided to setHeaderValue is not a valid HTTP header field value.",
        );
        return;
    }
    let Some(registration_id) =
        service_worker_navigation_preload_manager_id_from_this(scope, args.this())
    else {
        reject_worker_type_error(
            scope,
            resolver,
            "Failed to execute 'setHeaderValue' on 'NavigationPreloadManager': registration is unavailable.",
        );
        return;
    };
    let Some(runtime) = worker_service_worker_runtime(scope) else {
        reject_worker_type_error(
            scope,
            resolver,
            "Failed to execute 'setHeaderValue' on 'NavigationPreloadManager': Service Worker runtime is unavailable.",
        );
        return;
    };
    match runtime
        .set_navigation_preload_header_value_for_registration(registration_id, header_value)
    {
        Ok(()) => {
            let _ =
                moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        }
        Err(error) => reject_worker_navigation_preload_state_error(scope, resolver, error),
    }
}

pub(super) fn service_worker_navigation_preload_manager_get_state_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());
    let Some(registration_id) =
        service_worker_navigation_preload_manager_id_from_this(scope, args.this())
    else {
        reject_worker_type_error(
            scope,
            resolver,
            "Failed to execute 'getState' on 'NavigationPreloadManager': registration is unavailable.",
        );
        return;
    };
    let Some(runtime) = worker_service_worker_runtime(scope) else {
        reject_worker_navigation_preload_state_error(
            scope,
            resolver,
            ServiceWorkerNavigationPreloadStateError::InvalidState,
        );
        return;
    };
    let Some(state) = runtime.navigation_preload_state_for_registration(registration_id) else {
        reject_worker_navigation_preload_state_error(
            scope,
            resolver,
            ServiceWorkerNavigationPreloadStateError::InvalidState,
        );
        return;
    };
    let state_object = build_worker_navigation_preload_state_object(scope, &state);
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, state_object.into());
}

fn worker_service_worker_runtime(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<crate::service_worker_runtime::ServiceWorkerRuntimeService> {
    let state = get_worker_state(scope)?;
    state.borrow().service_worker_runtime.clone()
}

fn service_worker_navigation_preload_manager_id_from_this<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
) -> Option<crate::runtime::ServiceWorkerRegistrationId> {
    let value = get_private_value(
        scope,
        this,
        SERVICE_WORKER_NAVIGATION_PRELOAD_MANAGER_ID_SLOT,
    )?;
    let (id, lossless) = v8::Local::<v8::BigInt>::try_from(value).ok()?.u64_value();
    lossless.then(|| crate::runtime::ServiceWorkerRegistrationId::from_u64_for_binding(id))
}

use moli_webapi::worker_options::service_worker::service_worker_navigation_preload_header_value;

fn service_worker_navigation_preload_valid_header_value(value: &str) -> bool {
    value
        .chars()
        .all(|ch| ch as u32 <= 0xff && !matches!(ch, '\0' | '\r' | '\n'))
}

fn build_worker_navigation_preload_state_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: &ServiceWorkerNavigationPreloadState,
) -> v8::Local<'s, v8::Object> {
    let object = v8::Object::new(scope);
    let _ = WorkerNavigationPreloadStateDeclaration::new(state.enabled, state.header_value.clone())
        .initialize(scope, object);
    object
}

fn reject_worker_navigation_preload_state_error(
    scope: &mut v8::PinScope<'_, '_>,
    resolver: v8::Local<'_, v8::PromiseResolver>,
    error: ServiceWorkerNavigationPreloadStateError,
) {
    match error {
        ServiceWorkerNavigationPreloadStateError::InvalidState => {
            let reason = worker_dom_exception_value(
                scope,
                "Registration failed - no active Service Worker",
                "InvalidStateError",
            );
            let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
        }
        ServiceWorkerNavigationPreloadStateError::StorageFailure => {
            reject_worker_type_error(
                scope,
                resolver,
                "Failed to persist navigation preload state.",
            );
        }
    }
}

fn reject_worker_type_error(
    scope: &mut v8::PinScope<'_, '_>,
    resolver: v8::Local<'_, v8::PromiseResolver>,
    message: &str,
) {
    let Some(message) = v8_string(scope, message) else {
        let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
        return;
    };
    let _ = moli_v8_util::js::pending::reject(
        scope,
        resolver,
        v8::Exception::type_error(scope, message),
    );
}

pub(super) fn service_worker_push_manager_subscribe_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(options) = crate::context_bootstrap::push_interfaces::parse_options(scope, &args)
    else {
        return;
    };
    let Some(context) = args.this().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    if options.has_application_server_key {
        let reason = worker_dom_exception_value(
            scope,
            "Push encryption and application server keys are not supported.",
            "NotSupportedError",
        );
        let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
        return;
    }

    if service_worker_push_permission_state(scope) != "granted" {
        let reason = worker_dom_exception_value(
            scope,
            "Push permission has not been granted.",
            "NotAllowedError",
        );
        let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
        return;
    }
    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        let Some(message) = v8_string(
            scope,
            "Failed to execute 'subscribe' on 'PushManager': registration is unavailable.",
        ) else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        let Some(message) = v8_string(
            scope,
            "Failed to execute 'subscribe' on 'PushManager': Service Worker runtime is unavailable.",
        ) else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    let user_visible_only = options.user_visible_only;
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .push_subscriptions
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(WorkerToParentMessage::ServiceWorkerPushSubscribe(
                    crate::runtime::ServiceWorkerPushSubscribe {
                        request_id,
                        registration_id,
                        version_id,
                        user_visible_only,
                    },
                ))
                .is_ok()
        });
}

pub(super) fn service_worker_push_manager_get_subscription_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(context) = args.this().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        let Some(message) = v8_string(
            scope,
            "Failed to execute 'getSubscription' on 'PushManager': registration is unavailable.",
        ) else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        let Some(message) = v8_string(
            scope,
            "Failed to execute 'getSubscription' on 'PushManager': Service Worker runtime is unavailable.",
        ) else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .push_get_subscriptions
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(WorkerToParentMessage::ServiceWorkerPushGetSubscription(
                    crate::runtime::ServiceWorkerPushGetSubscription {
                        request_id,
                        registration_id,
                        version_id,
                    },
                ))
                .is_ok()
        });
}

pub(super) fn service_worker_push_manager_permission_state_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if crate::context_bootstrap::push_interfaces::parse_options(scope, &args).is_none() {
        return;
    }
    let Some(context) = args.this().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());
    let state = service_worker_push_permission_state(scope);
    let value = v8_string(scope, &state)
        .map(v8::Local::into)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
}

fn service_worker_push_permission_state(scope: &mut v8::PinScope<'_, '_>) -> String {
    let Some(state) = get_worker_state(scope) else {
        return "prompt".to_owned();
    };
    let state = state.borrow();
    if !state.secure_context {
        return "denied".to_owned();
    }
    match worker_permission_state(&state, "notifications").as_str() {
        "granted" => "granted",
        "denied" => "denied",
        _ => "prompt",
    }
    .to_owned()
}

pub(super) fn build_service_worker_push_subscription_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: &ServiceWorkerPushSubscriptionSnapshot,
) -> Option<v8::Local<'s, v8::Object>> {
    crate::context_bootstrap::push_interfaces::build_subscription(scope, snapshot)
}

pub(super) fn service_worker_push_subscription_unsubscribe_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(context) = args.this().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        let Some(message) = v8_string(
            scope,
            "Failed to execute 'unsubscribe' on 'PushSubscription': registration is unavailable.",
        ) else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        let Some(message) = v8_string(
            scope,
            "Failed to execute 'unsubscribe' on 'PushSubscription': Service Worker runtime is unavailable.",
        ) else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .push_unsubscriptions
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(WorkerToParentMessage::ServiceWorkerPushUnsubscribe(
                    crate::runtime::ServiceWorkerPushUnsubscribe {
                        request_id,
                        registration_id,
                        version_id,
                    },
                ))
                .is_ok()
        });
}

pub(super) fn service_worker_skip_waiting_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    rv.set(resolver.get_promise(scope).into());
    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        return;
    };
    let published = state
        .borrow_mut()
        .service_worker_requests()
        .skip_waiting
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(WorkerToParentMessage::ServiceWorkerSkipWaiting {
                    request_id,
                    registration_id,
                    version_id,
                })
                .is_ok()
        });
    if !published {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
    }
}

pub(super) fn service_worker_clients_claim_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    rv.set(resolver.get_promise(scope).into());
    if let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
        && let Some(state) = get_worker_state(scope)
        && state
            .borrow_mut()
            .service_worker_requests()
            .client_claims
            .publish_request(
                v8::Global::new(scope, resolver),
                |request_id| {
                    parent_tx
                        .send(WorkerToParentMessage::ServiceWorkerClientsClaim {
                            registration_id,
                            version_id,
                            request_id,
                        })
                        .is_ok()
                },
            )
    {
        return;
    }
    let error = crate::context_bootstrap::new_dom_exception_value(
        scope,
        "The Service Worker is not active.",
        "InvalidStateError",
    );
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
}

pub(super) fn service_worker_clients_get_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());
    let id = args.get(0).to_rust_string_lossy(scope);
    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        let _ = moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        return;
    };
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .client_queries
        .publish_request(
            PendingServiceWorkerClientQuery {
                resolver: v8::Global::new(scope, resolver),
                query_type: PendingServiceWorkerClientQueryType::Get,
            },
            |request_id| {
                parent_tx
                    .send(WorkerToParentMessage::ServiceWorkerClientQuery(
                        crate::runtime::ServiceWorkerClientQuery {
                            request_id,
                            registration_id,
                            version_id,
                            kind: crate::runtime::ServiceWorkerClientQueryKind::Get {
                                exposed_client_id: id,
                            },
                        },
                    ))
                    .is_ok()
            },
        );
}

pub(super) fn service_worker_clients_match_all_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());
    let Some((registration_id, version_id, parent_tx)) = service_worker_runtime_identity(scope)
    else {
        let _ =
            moli_v8_util::js::pending::resolve(scope, resolver, v8::Array::new(scope, 0).into());
        return;
    };
    let Some(state) = get_worker_state(scope) else {
        let _ =
            moli_v8_util::js::pending::resolve(scope, resolver, v8::Array::new(scope, 0).into());
        return;
    };
    let options = service_worker_client_query_options(scope, args.get(0));
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .client_queries
        .publish_request(
            PendingServiceWorkerClientQuery {
                resolver: v8::Global::new(scope, resolver),
                query_type: PendingServiceWorkerClientQueryType::MatchAll,
            },
            |request_id| {
                parent_tx
                    .send(WorkerToParentMessage::ServiceWorkerClientQuery(
                        crate::runtime::ServiceWorkerClientQuery {
                            request_id,
                            registration_id,
                            version_id,
                            kind: crate::runtime::ServiceWorkerClientQueryKind::MatchAll {
                                options,
                            },
                        },
                    ))
                    .is_ok()
            },
        );
}

pub(super) fn service_worker_clients_open_window_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let url = args.get(0).to_rust_string_lossy(scope);
    let Some(state) = get_worker_state(scope) else {
        let Some(message) = v8_string(scope, "Service Worker runtime is unavailable.") else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    let base_url = {
        let state = state.borrow();
        state.current_script_url.clone()
    };
    let parsed_url = base_url
        .as_ref()
        .and_then(|base_url| base_url.join(&url).ok())
        .or_else(|| Url::parse(&url).ok());
    let Some(parsed_url) = parsed_url else {
        let Some(message) = v8_string(scope, &format!("'{url}' is not a valid URL.")) else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    if !service_worker_clients_open_window_scheme_can_display(&parsed_url) {
        let Some(message) = v8_string(
            scope,
            &format!("'{}' cannot be opened.", parsed_url.as_str()),
        ) else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    }
    if !state
        .borrow_mut()
        .consume_service_worker_window_interaction()
    {
        let reason = worker_dom_exception_value(
            scope,
            "Not allowed to open a window.",
            "InvalidAccessError",
        );
        let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
        return;
    }

    let Some((source_version_id, parent_tx)) = service_worker_runtime_message_identity(scope)
    else {
        let Some(message) = v8_string(scope, "Service Worker runtime is unavailable.") else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .open_windows
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(WorkerToParentMessage::ServiceWorkerClientsOpenWindow(
                    crate::runtime::ServiceWorkerClientsOpenWindow {
                        request_id,
                        source_version_id,
                        url: parsed_url,
                    },
                ))
                .is_ok()
        });
}

fn service_worker_clients_open_window_scheme_can_display(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

fn service_worker_client_query_options(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> crate::runtime::ServiceWorkerClientQueryOptions {
    let default = crate::runtime::ServiceWorkerClientQueryOptions {
        include_uncontrolled: false,
        client_type: ServiceWorkerClientQueryType::Window,
    };
    let Ok(object) = v8::Local::<v8::Object>::try_from(value) else {
        return default;
    };
    let include_uncontrolled = object
        .get(scope, v8str(scope, "includeUncontrolled").into())
        .is_some_and(|value| value.boolean_value(scope));
    let client_type = object
        .get(scope, v8str(scope, "type").into())
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .map(|value| match value.as_str() {
            "all" => ServiceWorkerClientQueryType::All,
            "worker" => ServiceWorkerClientQueryType::Worker,
            "sharedworker" => ServiceWorkerClientQueryType::SharedWorker,
            "window" => ServiceWorkerClientQueryType::Window,
            _ => ServiceWorkerClientQueryType::Window,
        })
        .unwrap_or(ServiceWorkerClientQueryType::Window);
    crate::runtime::ServiceWorkerClientQueryOptions {
        include_uncontrolled,
        client_type,
    }
}

pub(crate) fn service_worker_runtime_identity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<(
    ServiceWorkerRegistrationId,
    ServiceWorkerVersionId,
    mpsc::UnboundedSender<WorkerToParentMessage>,
)> {
    let state = get_worker_state(scope)?;
    let state = state.borrow();
    let WorkerGlobalKind::Service {
        registration_id,
        version_id,
        ..
    } = &state.global_kind
    else {
        return None;
    };
    Some((*registration_id, *version_id, state.parent_tx.clone()))
}

fn worker_permission_state(state: &WorkerGlobalState, permission_name: &str) -> String {
    let current_origin = state
        .current_script_url
        .as_ref()
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_default();
    let mut fallback_state = None;

    for override_entry in state.permission_overrides.iter().rev() {
        let Some(name) = worker_permission_override_name(override_entry) else {
            continue;
        };
        if name != permission_name {
            continue;
        }

        if let Some(embedded_origin) = override_entry.embedded_origin.as_deref() {
            if embedded_origin == current_origin {
                return override_entry.setting.clone();
            }
            continue;
        }

        if override_entry
            .origin
            .as_deref()
            .is_some_and(|origin| origin == current_origin)
        {
            return override_entry.setting.clone();
        }

        if override_entry.origin.is_none() && fallback_state.is_none() {
            fallback_state = Some(override_entry.setting.clone());
        }
    }

    fallback_state.unwrap_or_else(|| match permission_name {
        "background-sync" | "periodic-background-sync" | "persistent-storage" => {
            "granted".to_owned()
        }
        _ => "prompt".to_owned(),
    })
}

pub(crate) fn worker_notification_permission_state(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<String> {
    let state = get_worker_state(scope)?;
    let state = state.borrow();
    if !state.secure_context {
        return Some("denied".to_owned());
    }
    Some(
        match worker_permission_state(&state, "notifications").as_str() {
            "granted" => "granted",
            "denied" => "denied",
            _ => "default",
        }
        .to_owned(),
    )
}

fn worker_permission_override_name(
    override_entry: &crate::protocol_types::PermissionOverrideRegistration,
) -> Option<&str> {
    match &override_entry.permission {
        serde_json::Value::String(name) => Some(name.as_str()),
        serde_json::Value::Object(map) => map.get("name").and_then(serde_json::Value::as_str),
        _ => None,
    }
}

pub(in crate::worker) fn build_service_worker_client_object_from_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    client: &ServiceWorkerClientSnapshot,
) -> Option<v8::Local<'s, v8::Object>> {
    build_service_worker_client_object(
        scope,
        client.id,
        &client.exposed_id,
        client.url.as_str(),
        client.client_type.as_webidl_str(),
        client.frame_type.as_webidl_str(),
        client.visibility_state.as_webidl_str(),
        client.focused,
        &client.ancestor_origins,
    )
}

pub(in crate::worker) fn build_service_worker_client_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    client_id: crate::runtime::ServiceWorkerClientId,
    exposed_client_id: &str,
    url: &str,
    client_type: &'static str,
    frame_type: &'static str,
    visibility_state: &'static str,
    focused: bool,
    ancestor_origins: &[String],
) -> Option<v8::Local<'s, v8::Object>> {
    let url = v8_string(scope, url).unwrap_or_else(|| v8::String::empty(scope));
    let client = if client_type == "window" {
        let origins = crate::util::serialize_v8_array(scope, ancestor_origins)?;
        if origins.set_integrity_level(scope, v8::IntegrityLevel::Frozen) != Some(true) {
            return None;
        }
        let client = ServiceWorkerWindowClientDeclaration {
            id: exposed_client_id.to_owned(),
            url,
            client_type,
            frame_type,
            lifecycle_state: "active",
            visibility_state,
            focused,
            post_message: (),
            focus: (),
            navigate: (),
        }
        .bind(scope)
        .ok()?;
        set_private_value(
            scope,
            client,
            SERVICE_WORKER_CLIENT_ANCESTOR_ORIGINS_SLOT,
            origins.into(),
        );
        client
    } else {
        ServiceWorkerBaseClientDeclaration {
            id: exposed_client_id.to_owned(),
            url,
            client_type,
            frame_type,
            post_message: (),
        }
        .bind(scope)
        .ok()?
    };
    set_private_value(
        scope,
        client,
        SERVICE_WORKER_CLIENT_ID_SLOT,
        v8::BigInt::new_from_u64(scope, client_id.as_u64()).into(),
    );
    Some(client)
}

pub(super) fn install_window_client_ancestor_origins_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::Object>,
) -> Result<()> {
    WindowClientAncestorOriginsPrototypeDeclaration::default()
        .initialize(scope, prototype)
        .map_err(|error| anyhow!("failed to initialize WindowClient ancestorOrigins: {error}"))
}

fn service_worker_window_client_ancestor_origins_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(origins) = get_private_value(
        scope,
        args.this(),
        SERVICE_WORKER_CLIENT_ANCESTOR_ORIGINS_SLOT,
    )
    .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set(origins.into());
}

fn service_worker_client_id_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    client: v8::Local<'s, v8::Object>,
) -> Option<crate::runtime::ServiceWorkerClientId> {
    let value = get_private_value(scope, client, SERVICE_WORKER_CLIENT_ID_SLOT)?;
    let big = v8::Local::<v8::BigInt>::try_from(value).ok()?;
    let (id, lossless) = big.u64_value();
    lossless.then(|| crate::runtime::ServiceWorkerClientId::from_u64_for_worker(id))
}

fn service_worker_version_id_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    worker: v8::Local<'s, v8::Object>,
) -> Option<crate::runtime::ServiceWorkerVersionId> {
    let value = get_private_value(scope, worker, SERVICE_WORKER_VERSION_ID_SLOT)?;
    let big = v8::Local::<v8::BigInt>::try_from(value).ok()?;
    let (id, lossless) = big.u64_value();
    lossless.then(|| crate::runtime::ServiceWorkerVersionId::from_u64_for_binding(id))
}

pub(super) fn service_worker_worker_post_message_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if args.length() == 0 {
        throw_type_error(
            scope,
            "Failed to execute 'postMessage' on 'ServiceWorker': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(target_version_id) = service_worker_version_id_from_object(scope, args.this()) else {
        return;
    };
    if get_worker_state(scope)
        .is_some_and(|state| state.borrow().service_worker_client_id.is_some())
    {
        let transfer_arg = (args.length() > 1).then(|| args.get(1));
        if let Some(payload) = crate::context_bootstrap::structured_serialize_value_for_post_message(
            scope,
            args.get(0),
            transfer_arg,
            "ServiceWorker",
        ) {
            dispatch_service_worker_message_from_worker_client(scope, target_version_id, payload);
        }
        return;
    }
    let Some((source_version_id, parent_tx)) = service_worker_runtime_message_identity(scope)
    else {
        return;
    };
    let transfer_arg = (args.length() > 1).then(|| args.get(1));
    let Some(payload) = crate::context_bootstrap::structured_serialize_value_for_post_message(
        scope,
        args.get(0),
        transfer_arg,
        "ServiceWorker",
    ) else {
        return;
    };
    let _ = parent_tx.send(WorkerToParentMessage::ServiceWorkerWorkerMessage(
        crate::runtime::ServiceWorkerWorkerMessage {
            source_version_id,
            target_version_id,
            payload,
        },
    ));
}

fn service_worker_runtime_message_identity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<(
    crate::runtime::ServiceWorkerVersionId,
    mpsc::UnboundedSender<WorkerToParentMessage>,
)> {
    let state = get_worker_state(scope)?;
    let state = state.borrow();
    let WorkerGlobalKind::Service { version_id, .. } = &state.global_kind else {
        return None;
    };
    Some((*version_id, state.parent_tx.clone()))
}

pub(super) fn service_worker_client_post_message_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if args.length() == 0 {
        throw_type_error(
            scope,
            "Failed to execute 'postMessage' on 'Client': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(target_client_id) = service_worker_client_id_from_object(scope, args.this()) else {
        return;
    };
    let Some((source_version_id, parent_tx)) = service_worker_runtime_message_identity(scope)
    else {
        return;
    };
    let transfer_arg = (args.length() > 1).then(|| args.get(1));
    let Some(payload) = crate::context_bootstrap::structured_serialize_value_for_post_message(
        scope,
        args.get(0),
        transfer_arg,
        "Client",
    ) else {
        return;
    };
    let _ = parent_tx.send(WorkerToParentMessage::ServiceWorkerClientMessage(
        crate::runtime::ServiceWorkerClientMessage {
            source_version_id,
            target_client_id,
            payload,
        },
    ));
}

pub(super) fn service_worker_window_client_focus_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let Some(state) = get_worker_state(scope) else {
        let Some(message) = v8_string(scope, "Service Worker runtime is unavailable.") else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    if !state
        .borrow_mut()
        .consume_service_worker_window_interaction()
    {
        let reason = worker_dom_exception_value(
            scope,
            "Not allowed to focus a window.",
            "InvalidAccessError",
        );
        let _ = moli_v8_util::js::pending::reject(scope, resolver, reason);
        return;
    }
    let Some(target_client_id) = service_worker_client_id_from_object(scope, args.this()) else {
        let Some(message) = v8_string(scope, "The client was not found.") else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    let Some((source_version_id, parent_tx)) = service_worker_runtime_message_identity(scope)
    else {
        let Some(message) = v8_string(scope, "Service Worker runtime is unavailable.") else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .client_focuses
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(WorkerToParentMessage::ServiceWorkerClientFocus(
                    crate::runtime::ServiceWorkerClientFocus {
                        request_id,
                        source_version_id,
                        target_client_id,
                    },
                ))
                .is_ok()
        });
}

pub(super) fn service_worker_window_client_navigate_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());
    let url = args.get(0).to_rust_string_lossy(scope);
    let Some(target_client_id) = service_worker_client_id_from_object(scope, args.this()) else {
        let Some(message) = v8_string(scope, "The client was not found.") else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    let Some((source_version_id, parent_tx)) = service_worker_runtime_message_identity(scope)
    else {
        let Some(message) = v8_string(scope, "Service Worker runtime is unavailable.") else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    let base_url = {
        let Some(state) = get_worker_state(scope) else {
            let Some(message) = v8_string(scope, "Service Worker runtime is unavailable.") else {
                let _ =
                    moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
                return;
            };
            let _ = moli_v8_util::js::pending::reject(
                scope,
                resolver,
                v8::Exception::type_error(scope, message),
            );
            return;
        };
        let state = state.borrow();
        state.current_script_url.clone()
    };
    let parsed_url = base_url
        .as_ref()
        .and_then(|base_url| base_url.join(&url).ok())
        .or_else(|| Url::parse(&url).ok());
    if parsed_url
        .as_ref()
        .is_none_or(|url| url.scheme() == "about")
    {
        let Some(message) = v8_string(
            scope,
            "Failed to execute 'navigate' on 'WindowClient': URL is invalid.",
        ) else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    }
    let parsed_url = parsed_url.expect("checked parsed service worker client navigate URL");
    if !service_worker_window_client_can_display_url(&parsed_url) {
        let message = format!("'{}' cannot navigate.", parsed_url.as_str());
        let Some(message) = v8_string(scope, &message) else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    }
    let Some(state) = get_worker_state(scope) else {
        let Some(message) = v8_string(scope, "Service Worker runtime is unavailable.") else {
            let _ = moli_v8_util::js::pending::reject(scope, resolver, v8::undefined(scope).into());
            return;
        };
        let _ = moli_v8_util::js::pending::reject(
            scope,
            resolver,
            v8::Exception::type_error(scope, message),
        );
        return;
    };
    let _ = state
        .borrow_mut()
        .service_worker_requests()
        .client_navigations
        .publish_request(v8::Global::new(scope, resolver), |request_id| {
            parent_tx
                .send(WorkerToParentMessage::ServiceWorkerClientNavigate(
                    crate::runtime::ServiceWorkerClientNavigate {
                        request_id,
                        source_version_id,
                        target_client_id,
                        url: parsed_url,
                    },
                ))
                .is_ok()
        });
}

fn service_worker_window_client_can_display_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

pub(super) const SERVICE_WORKER_REGISTRATION_SCOPE_SLOT: &str =
    "__moliServiceWorkerRegistrationScope";

pub(super) const SERVICE_WORKER_REGISTRATION_ID_SLOT: &str = "__moliServiceWorkerRegistrationId";

pub(super) const SERVICE_WORKER_VERSION_ID_SLOT: &str = "__moliServiceWorkerVersionId";

const SERVICE_WORKER_NAVIGATION_PRELOAD_MANAGER_ID_SLOT: &str =
    "__moliServiceWorkerNavigationPreloadManagerId";

pub(super) const SERVICE_WORKER_CLIENT_ID_SLOT: &str = "__lmServiceWorkerClientId";
const SERVICE_WORKER_CLIENT_ANCESTOR_ORIGINS_SLOT: &str = "__lmServiceWorkerClientAncestorOrigins";

#[derive(Default, WebApiObject)]
#[webapi(interface = web_api_interfaces::Clients, prototype = "Object")]
struct ServiceWorkerClientsDeclaration {
    #[webapi(method, callback = service_worker_clients_claim_callback, length = 0)]
    claim: (),
    #[webapi(method, callback = service_worker_clients_get_callback, length = 1)]
    get: (),
    #[webapi(
        method = "matchAll",
        callback = service_worker_clients_match_all_callback,
        length = 0
    )]
    match_all: (),
    #[webapi(
        method = "openWindow",
        callback = service_worker_clients_open_window_callback,
        length = 1
    )]
    open_window: (),
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct ServiceWorkerGlobalRuntimeDeclaration<'scope> {
    #[webapi(data_property, readonly)]
    registration: v8::Local<'scope, v8::Object>,
    #[webapi(data_property, readonly)]
    clients: v8::Local<'scope, v8::Object>,
    #[webapi(method = "skipWaiting", callback = service_worker_skip_waiting_callback, length = 0)]
    skip_waiting: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ServiceWorkerRegistration, enumerable)]
struct ServiceWorkerRegistrationPrototypeDeclaration {
    #[webapi(accessor_property, getter = service_worker_registration_installing_getter)]
    installing: (),
    #[webapi(accessor_property, getter = service_worker_registration_waiting_getter)]
    waiting: (),
    #[webapi(accessor_property, getter = service_worker_registration_active_getter)]
    active: (),
    #[webapi(method, callback = service_worker_registration_unregister_callback, length = 0, returns_promise)]
    unregister: (),
    #[webapi(method, callback = service_worker_registration_update_callback, length = 0, returns_promise)]
    update: (),

    #[webapi(
        method = "showNotification",
        returns_promise,
        callback = service_worker_registration_show_notification_callback,
        length = 1
    )]
    show_notification: (),

    #[webapi(
        method = "getNotifications",
        returns_promise,
        callback = service_worker_registration_get_notifications_callback,
        length = 0
    )]
    get_notifications: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ServiceWorker, enumerable)]
struct ServiceWorkerPrototypeDeclaration {
    #[webapi(method = "postMessage", callback = service_worker_worker_post_message_callback, length = 1)]
    post_message: (),
}

pub(crate) fn install_service_worker_interface_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let prototype = template.prototype_template(scope);
    match name {
        "ServiceWorkerRegistration" => {
            ServiceWorkerRegistrationPrototypeDeclaration::initialize_prototype_template(
                scope, prototype,
            )
        }
        "ServiceWorker" => {
            ServiceWorkerPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        "PushManager" => ServiceWorkerGlobalPushManagerDeclaration::initialize_prototype_template(
            scope, prototype,
        ),
        "PushSubscription" => {
            PushSubscriptionMethods::initialize_prototype_template(scope, prototype)
        }
        "NavigationPreloadManager" => {
            ServiceWorkerGlobalNavigationPreloadManagerDeclaration::initialize_prototype_template(
                scope, prototype,
            )
        }
        _ => {}
    }
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::SyncManager)]
struct ServiceWorkerGlobalSyncManagerDeclaration {
    #[webapi(
        method = "register",
        callback = service_worker_sync_manager_register_callback,
        length = 1
    )]
    register: (),

    #[webapi(
        method = "getTags",
        callback = service_worker_sync_manager_get_tags_callback,
        length = 0
    )]
    get_tags: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::PeriodicSyncManager)]
struct ServiceWorkerGlobalPeriodicSyncManagerDeclaration {
    #[webapi(
        method = "register",
        callback = service_worker_periodic_sync_manager_register_callback,
        length = 1
    )]
    register: (),

    #[webapi(
        method = "getTags",
        callback = service_worker_periodic_sync_manager_get_tags_callback,
        length = 0
    )]
    get_tags: (),

    #[webapi(
        method = "unregister",
        callback = service_worker_periodic_sync_manager_unregister_callback,
        length = 1
    )]
    unregister: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::PushManager, enumerable)]
struct ServiceWorkerGlobalPushManagerDeclaration {
    #[webapi(
        method = "subscribe",
        callback = service_worker_push_manager_subscribe_callback,
        returns_promise,
        length = 0
    )]
    subscribe: (),

    #[webapi(
        method = "getSubscription",
        callback = service_worker_push_manager_get_subscription_callback,
        returns_promise,
        length = 0
    )]
    get_subscription: (),

    #[webapi(
        method = "permissionState",
        callback = service_worker_push_manager_permission_state_callback,
        returns_promise,
        length = 0
    )]
    permission_state: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::PushSubscription, enumerable)]
struct PushSubscriptionMethods {
    #[webapi(method, callback = service_worker_push_subscription_unsubscribe_callback, length = 0, returns_promise)]
    unsubscribe: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::NavigationPreloadManager, enumerable)]
struct ServiceWorkerGlobalNavigationPreloadManagerDeclaration {
    #[webapi(
        method,
        callback = service_worker_navigation_preload_manager_enable_callback,
        returns_promise,
        length = 0
    )]
    enable: (),

    #[webapi(
        method,
        callback = service_worker_navigation_preload_manager_disable_callback,
        returns_promise,
        length = 0
    )]
    disable: (),

    #[webapi(
        method = "setHeaderValue",
        callback = service_worker_navigation_preload_manager_set_header_value_callback,
        returns_promise,
        length = 1
    )]
    set_header_value: (),

    #[webapi(
        method = "getState",
        callback = service_worker_navigation_preload_manager_get_state_callback,
        returns_promise,
        length = 0
    )]
    get_state: (),
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct WorkerNavigationPreloadStateDeclaration {
    #[webapi(data_property, enumerable)]
    enabled: bool,

    #[webapi(data_property = "headerValue", enumerable)]
    header_value: String,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::Client)]
pub(in crate::worker) struct ServiceWorkerBaseClientDeclaration<'scope> {
    #[webapi(data_property, readonly)]
    id: String,

    #[webapi(data_property, readonly)]
    url: v8::Local<'scope, v8::String>,

    #[webapi(data_property = "type", readonly)]
    client_type: &'static str,

    #[webapi(data_property = "frameType", readonly)]
    frame_type: &'static str,

    #[webapi(method = "postMessage", callback = service_worker_client_post_message_callback, length = 1)]
    post_message: (),
}

#[derive(Default, WebApiObject)]
#[webapi(plain)]
struct WindowClientAncestorOriginsPrototypeDeclaration {
    #[webapi(accessor_property, getter = service_worker_window_client_ancestor_origins_getter, enumerable)]
    ancestor_origins: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::WindowClient)]
pub(in crate::worker) struct ServiceWorkerWindowClientDeclaration<'scope> {
    #[webapi(data_property, readonly)]
    id: String,

    #[webapi(data_property, readonly)]
    url: v8::Local<'scope, v8::String>,

    #[webapi(data_property = "type", readonly)]
    client_type: &'static str,

    #[webapi(data_property = "frameType", readonly)]
    frame_type: &'static str,

    #[webapi(data_property = "lifecycleState", readonly)]
    lifecycle_state: &'static str,

    #[webapi(data_property = "visibilityState", readonly)]
    visibility_state: &'static str,

    #[webapi(data_property, readonly)]
    focused: bool,

    #[webapi(method = "postMessage", callback = service_worker_client_post_message_callback, length = 1)]
    post_message: (),

    #[webapi(method, callback = service_worker_window_client_focus_callback, length = 0)]
    focus: (),

    #[webapi(method, callback = service_worker_window_client_navigate_callback, length = 1)]
    navigate: (),
}
pub(super) const SERVICE_WORKER_GLOBAL_REGISTRATION_SLOT: &str =
    "__moliServiceWorkerGlobalRegistration";
