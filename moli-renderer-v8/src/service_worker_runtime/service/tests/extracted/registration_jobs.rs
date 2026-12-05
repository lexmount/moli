use super::*;
use crate::service_worker_request_ids::request_id_for_test;
use crate::service_worker_runtime::service::publication::RegistrationPublication;

#[tokio::test]
async fn jobs_waiting_for_a_failed_cold_open_settle_in_scope_order_and_allow_retry() {
    use crate::page_task_queue::{
        RendererPageServiceWorkerTestHarness, RendererServiceWorkerInternalTask,
    };
    use crate::service_worker_runtime::{
        ServiceWorkerRuntimeOwnerWake, service_worker_owner_wake_channel,
    };

    let directory = tempfile::tempdir().unwrap();
    let obstructed = directory.path().join("sw");
    std::fs::File::create(&obstructed).unwrap();
    let database = obstructed.join("resources.sqlite");
    let storage = moli_sqlite::Runtime::new().unwrap();
    let store = ServiceWorkerResourceStore::deferred(
        database.clone(),
        storage.handle(),
        moli_sqlite::DatabaseLifetime::Temporary,
    );
    let service = new_service_worker_runtime_service_with_resource_store(
        store.clone(),
        test_worker_context_runtime(),
    );
    let (wake_tx, mut wakes) = service_worker_owner_wake_channel();
    service.add_owner_wake_sender(wake_tx);
    let scope = url("http://127.0.0.1:1/app/");
    let mut page = RendererPageServiceWorkerTestHarness::new();
    let register = |request_id, script: &str| {
        let mut job =
            test_queued_register_job(&service, scope.join(script).unwrap(), scope.clone());
        job.callbacks = vec![ServiceWorkerRegisterJob::window(
            request_id_for_test(request_id),
            crate::native_bridge::WindowDocumentOwner::for_test(1),
            page.sender(),
            None,
        )];
        job
    };
    service.start_queued_register_job(register(1, "first.js"));
    assert!(matches!(
        service.start_unregistration(&scope, request_id_for_test(2), 1, page.sender(),),
        ServiceWorkerUnregisterStart::Queued
    ));
    service.start_queued_register_job(register(3, "second.js"));
    let retry = register(4, "after-recovery.js");
    let next = register(6, "queued-after-recovery.js");
    assert_eq!(service.diagnostics_snapshot().version_count, 0);

    assert!(matches!(
        tokio::time::timeout(std::time::Duration::from_secs(5), wakes.recv())
            .await
            .unwrap(),
        Some(ServiceWorkerRuntimeOwnerWake::ServiceLane)
    ));
    assert_eq!(service.drain_service_lane(), 1);
    let Some(RendererServiceWorkerInternalTask::Registration(first)) = page.pop_internal() else {
        panic!("the first register should reject before the unregister");
    };
    assert_eq!(first.request_id, request_id_for_test(1));
    assert!(matches!(
        first.result,
        crate::types::ServiceWorkerRegistrationResult::Register(Err(_))
    ));
    let Some(RendererServiceWorkerInternalTask::Unregister(unregistered)) = page.pop_internal()
    else {
        panic!("the unregister should settle before the second register");
    };
    assert_eq!(unregistered.request_id, request_id_for_test(2));
    assert!(unregistered.result.is_err());
    let Some(RendererServiceWorkerInternalTask::Registration(second)) = page.pop_internal() else {
        panic!("the second register should reject after the unregister");
    };
    assert_eq!(second.request_id, request_id_for_test(3));
    assert!(matches!(
        second.result,
        crate::types::ServiceWorkerRegistrationResult::Register(Err(_))
    ));
    assert!(page.pop_internal().is_none());
    assert!(!store.is_open());

    std::fs::remove_file(obstructed).unwrap();
    service.start_queued_register_job(retry);
    assert!(matches!(
        service.start_unregistration(&scope, request_id_for_test(5), 1, page.sender()),
        ServiceWorkerUnregisterStart::Queued
    ));
    service.start_queued_register_job(next);
    assert!(matches!(
        tokio::time::timeout(std::time::Duration::from_secs(5), wakes.recv())
            .await
            .unwrap(),
        Some(ServiceWorkerRuntimeOwnerWake::ServiceLane)
    ));
    assert_eq!(service.drain_service_lane(), 1);
    assert!(database.is_file());
    assert!(store.is_open());
    let snapshot = service.diagnostics_snapshot();
    assert_eq!(
        snapshot.registrations[0].installing_version_id,
        Some(ServiceWorkerVersionId(1))
    );
    let key = ServiceWorkerRegistrationKey::for_scope_url(&scope);
    let state = service.inner.state.lock();
    let installing = state.versions.get(&ServiceWorkerVersionId(1)).unwrap();
    assert_eq!(
        installing.script_url,
        scope.join("after-recovery.js").unwrap()
    );
    assert!(state.job_coordinator.has_queued_unregistration(&key));
    assert_eq!(state.job_coordinator.queued_register_job_count(&key), 1);
}

#[test]
fn worker_registration_watch_preserves_queued_states_and_exact_run_owner() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let version_id = ServiceWorkerVersionId(1);
    let scope = url("https://example.test/app/");
    insert_inactive_registration(
        &service,
        registration_id,
        version_id,
        scope.join("worker.js").unwrap(),
        scope,
    );
    let owner = {
        let mut state = service.inner.state.lock();
        let version = state.versions.get_mut(&version_id).unwrap();
        let owner = version.run_owner();
        version.running_state = ServiceWorkerVersionRunningState::Starting {
            host: new_loading_test_host(version_id, owner.run_identity()),
        };
        let mut job = ServiceWorkerPendingRegisterJob::new(Vec::new());
        job.start_update();
        state
            .registrations
            .get_mut(&registration_id)
            .unwrap()
            .pending_register_jobs
            .insert(version_id, job);
        owner
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    assert!(
        service
            .watch_registration_in_worker(
                registration_id,
                &ServiceWorkerRunOwner::fresh(version_id),
                &tx
            )
            .is_none()
    );
    assert!(
        service
            .watch_registration_in_worker(ServiceWorkerRegistrationId(2), &owner, &tx)
            .is_none()
    );
    let initial = service
        .watch_registration_in_worker(registration_id, &owner, &tx)
        .unwrap();
    assert!(
        initial.installing().is_none(),
        "script evaluation precedes Install publication"
    );
    let installing_deliveries = {
        let mut state = service.inner.state.lock();
        let _ = state
            .registrations
            .get_mut(&registration_id)
            .unwrap()
            .pending_register_jobs
            .get_mut(&version_id)
            .unwrap()
            .complete_install_started();
        registration_notifications_locked(
            &state,
            registration_id,
            vec![ServiceWorkerLifecycleClientEvent::UpdateFound],
        )
    };
    let installed_deliveries = {
        let mut state = service.inner.state.lock();
        let registration = state.registrations.get_mut(&registration_id).unwrap();
        registration.installing_version_id = None;
        registration.waiting_version_id = Some(version_id);
        state.versions.get_mut(&version_id).unwrap().lifecycle_state =
            ServiceWorkerVersionLifecycleState::Installed;
        registration_notifications_locked(
            &state,
            registration_id,
            vec![ServiceWorkerLifecycleClientEvent::WorkerStateChanged(
                Arc::new(crate::types::ServiceWorkerObjectStateChange {
                    version_id,
                    state: ServiceWorkerVersionLifecycleState::Installed,
                    observers: Vec::new(),
                }),
            )],
        )
    };
    // Advance the owner before draining either task: the first task must retain
    // its installing slot and state, independently of the current owner state.
    for delivery in installing_deliveries
        .into_iter()
        .chain(installed_deliveries)
    {
        delivery.send();
    }
    let crate::worker::WorkerMessage::ServiceWorkerRegistrationTask(first) = rx.try_recv().unwrap()
    else {
        panic!("expected installing task");
    };
    assert_eq!(
        first.registration.installing().unwrap().state(),
        "installing"
    );
    assert!(first.registration.waiting().is_none());
    let crate::worker::WorkerMessage::ServiceWorkerRegistrationTask(second) =
        rx.try_recv().unwrap()
    else {
        panic!("expected installed task");
    };
    assert!(second.registration.installing().is_none());
    assert_eq!(second.registration.waiting().unwrap().state(), "installed");
    let new_owner = {
        let mut state = service.inner.state.lock();
        let version = state.versions.get_mut(&version_id).unwrap();
        let owner = version.replace_run_owner();
        version.running_state = ServiceWorkerVersionRunningState::Starting {
            host: new_loading_test_host(version_id, owner.run_identity()),
        };
        assert!(registration_notifications_locked(&state, registration_id, Vec::new()).is_empty());
        owner
    };
    assert!(
        service
            .watch_registration_in_worker(registration_id, &owner, &tx)
            .is_none()
    );
    let (new_tx, mut new_rx) = tokio::sync::mpsc::unbounded_channel();
    let restarted = service
        .watch_registration_in_worker(registration_id, &new_owner, &new_tx)
        .unwrap();
    assert_eq!(restarted.waiting().unwrap().state(), "installed");
    let deliveries =
        registration_notifications_locked(&service.inner.state.lock(), registration_id, Vec::new());
    for delivery in deliveries {
        delivery.send();
    }
    assert!(new_rx.try_recv().is_ok());
    assert!(
        rx.try_recv().is_err(),
        "a retired run must receive no new tasks"
    );
    drop(new_rx);
    assert!(
        registration_notifications_locked(&service.inner.state.lock(), registration_id, Vec::new())
            .is_empty()
    );
}

#[test]
fn failed_replacement_updates_only_its_registration_object() {
    let service = new_service_worker_runtime_service();
    let old_id = ServiceWorkerRegistrationId(10);
    let old_version = ServiceWorkerVersionId(10);
    let failed_id = ServiceWorkerRegistrationId(20);
    let failed_version = ServiceWorkerVersionId(20);
    let scope = url("https://example.test/app/");
    let document = scope.join("page.html").unwrap();
    let old_controller = insert_registered_version(
        &service,
        old_id,
        old_version,
        scope.join("old.js").unwrap(),
        scope.clone(),
        [document.clone()],
    );
    assert!(service.mark_registration_unregistered(&scope));
    let mut register_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut lifecycle_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    insert_starting_version_with_register_job(
        &service,
        failed_id,
        failed_version,
        scope.join("missing.js").unwrap(),
        scope.clone(),
        request_id_for_test(11),
        register_queue.sender(),
    );
    let observer = service.register_client(
        scope.join("observer.html").unwrap(),
        1,
        lifecycle_queue.sender(),
    );
    service.watch_registration_lifecycle(old_id, observer);
    service.watch_registration_lifecycle(failed_id, observer);

    service.finish_worker_start_failed(
        failed_version,
        exact_version_run(&service, failed_version),
        ServiceWorkerVersionStartFailure::ScriptLoad {
            message: "script was not found".to_owned(),
        },
    );
    assert!(pop_register_completion(&mut register_queue).result.is_err());
    let mut saw_empty_attributes = false;
    while let Some(task) = lifecycle_queue.pop_internal() {
        let crate::page_task_queue::RendererServiceWorkerInternalTask::Lifecycle(notification) =
            task
        else {
            panic!("expected a lifecycle notification");
        };
        let change = notification.change;
        assert_eq!(change.registration_id, failed_id);
        if let Some(attributes) = change.attributes {
            assert!(attributes.installing.is_none());
            assert!(attributes.waiting.is_none());
            assert!(attributes.active.is_none());
            saw_empty_attributes = true;
        }
    }
    assert!(saw_empty_attributes);
    assert_eq!(
        service.matching_controller_for_document(&document),
        Some(old_controller)
    );
    let state = service.inner.state.lock();
    assert_eq!(
        state.registrations[&old_id].active_version_id,
        Some(old_version)
    );
    assert!(state.registrations[&old_id].pending_unregistration);
    assert!(!state.registrations.contains_key(&failed_id));
}

#[test]
fn queued_unregistration_after_initial_script_failure_resolves_false() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(10);
    let version_id = ServiceWorkerVersionId(10);
    let scope_url = url("https://example.test/app/");
    let mut register_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut unregister_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    insert_starting_version_with_register_job(
        &service,
        registration_id,
        version_id,
        url("https://example.test/app/missing.js"),
        scope_url.clone(),
        request_id_for_test(11),
        register_queue.sender(),
    );
    assert_eq!(
        service.start_unregistration(
            &scope_url,
            request_id_for_test(21),
            1,
            unregister_queue.sender()
        ),
        ServiceWorkerUnregisterStart::Queued
    );
    service.finish_worker_start_failed(
        version_id,
        exact_version_run(&service, version_id),
        ServiceWorkerVersionStartFailure::ScriptLoad {
            message: "script was not found".to_owned(),
        },
    );
    assert!(pop_register_completion(&mut register_queue).result.is_err());
    assert!(
        !pop_unregister_completion(&mut unregister_queue)
            .result
            .unwrap()
    );
    assert_eq!(service.diagnostics_snapshot().registration_count, 0);
    assert_eq!(service.diagnostics_snapshot().version_count, 0);
    assert_eq!(
        service
            .diagnostics_snapshot()
            .queued_unregistration_job_count,
        0
    );
}

#[test]
fn unregistered_registration_is_removed_from_persistent_map_before_clients_unload() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(10);
    let version_id = ServiceWorkerVersionId(10);
    let script_url = url("https://example.test/app/worker.js");
    let scope_url = url("https://example.test/app/");
    let document_url = url("https://example.test/app/page.html");
    let old_control = insert_registered_version(
        &service,
        registration_id,
        version_id,
        script_url.clone(),
        scope_url.clone(),
        [document_url.clone()],
    );
    service
        .inner
        .state
        .lock()
        .versions
        .get_mut(&version_id)
        .unwrap()
        .main_script_resource = Some(test_script_resource(&script_url));
    assert!(
        service
            .store_registration_resources_for_test(registration_id, version_id)
            .unwrap()
    );
    assert_eq!(service.inner.resource_store.registrations().len(), 1);

    assert!(service.mark_registration_unregistered(&scope_url));
    assert!(service.inner.resource_store.registrations().is_empty());
    assert!(service.all_registrations(&document_url).is_empty());
    assert!(service.inner.state.lock().registrations[&registration_id].pending_unregistration);
    assert_eq!(
        service.matching_controller_for_document(&document_url),
        Some(old_control)
    );
    assert!(!service.mark_registration_unregistered(&scope_url));
    service.terminate_all_for_context_shutdown();
}

#[test]
fn unregistered_registration_queue_creates_replacement_before_old_client_unloads() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(10);
    let version_id = ServiceWorkerVersionId(10);
    let script_url = url("https://example.test/app/worker.js");
    let scope_url = url("https://example.test/app/");
    let document_url = url("https://example.test/app/page.html");
    let old_control = insert_registered_version(
        &service,
        registration_id,
        version_id,
        script_url.clone(),
        scope_url.clone(),
        [document_url.clone()],
    );
    let installing_id = {
        let mut state = service.inner.state.lock();
        let update = test_queued_register_job(&service, script_url.clone(), scope_url.clone());
        service
            .create_installing_version_locked(&mut state, registration_id, &update, false)
            .unwrap()
            .0
    };
    let mut unregister_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    assert_eq!(
        service.start_unregistration(
            &scope_url,
            request_id_for_test(21),
            1,
            unregister_queue.sender()
        ),
        ServiceWorkerUnregisterStart::Queued
    );
    service.start_queued_register_job(test_queued_register_job(
        &service,
        script_url.clone(),
        scope_url.clone(),
    ));
    assert_eq!(
        service.diagnostics_snapshot().queued_register_job_count,
        1,
        "same-script register must not coalesce across a queued unregister"
    );

    let progress = {
        let mut state = service.inner.state.lock();
        let registration = state.registrations.get_mut(&registration_id).unwrap();
        registration.installing_version_id = None;
        registration.waiting_version_id = Some(installing_id);
        state
            .versions
            .get_mut(&installing_id)
            .unwrap()
            .lifecycle_state = ServiceWorkerVersionLifecycleState::Installed;
        service.advance_registration_job_queue_locked(&mut state, registration_id)
    };
    let mut launch = None;
    for action in progress {
        if let LifecycleProgress::StartWorker(worker) = action {
            launch = Some(worker);
        } else {
            service.run_lifecycle_progress(action);
        }
    }
    assert!(
        pop_unregister_completion(&mut unregister_queue)
            .result
            .unwrap()
    );
    let launch = launch.expect("a queued replacement starts without waiting for old clients");
    assert_ne!(launch.params.registration_id, registration_id);
    assert_eq!(service.diagnostics_snapshot().queued_register_job_count, 0);
    assert_eq!(
        service.matching_controller_for_document(&document_url),
        Some(old_control)
    );
    assert!(service.inner.state.lock().registrations[&registration_id].pending_unregistration);
    service.terminate_all_for_context_shutdown();
}

#[test]
fn unregistered_registration_is_not_revived_when_a_client_still_uses_it() {
    for same_script in [true, false] {
        let service = new_service_worker_runtime_service();
        let old_id = ServiceWorkerRegistrationId(10);
        let old_version = ServiceWorkerVersionId(10);
        let document_url = url("https://example.test/app/page.html");
        let scope_url = url("https://example.test/app/");
        let script_url = url("https://example.test/app/worker.js");
        let old_control = insert_registered_version(
            &service,
            old_id,
            old_version,
            script_url.clone(),
            scope_url.clone(),
            [document_url.clone()],
        );
        let client_id = client_id_for_document(&service, &document_url);
        assert!(service.mark_registration_unregistered(&scope_url));
        assert_eq!(
            service.matching_registration_for_client(&document_url),
            None
        );

        let queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
        service.start_registration(
            if same_script {
                script_url
            } else {
                url("https://example.test/app/replacement.js")
            },
            scope_url.clone(),
            document_url.clone(),
            WorkerScriptKind::Classic,
            test_request_client(&service),
            WorkerNetworkPolicy::default(),
            service.browser_context_runtime(),
            None,
            None,
            None,
            ServiceWorkerUpdateViaCache::Imports,
            request_id_for_test(42),
            1,
            queue.sender(),
        );

        let new_id = {
            let state = service.inner.state.lock();
            let current = state
                .registrations
                .values()
                .find(|registration| {
                    registration.scope_url == scope_url && !registration.pending_unregistration
                })
                .expect("register should create a current registration");
            assert_ne!(current.id, old_id, "same_script={same_script}");
            assert!(current.installing_version_id.is_some());
            assert_eq!(current.active_version_id, None);
            assert!(state.registrations[&old_id].pending_unregistration);
            current.id
        };
        assert_eq!(
            service.matching_controller_for_document(&document_url),
            Some(old_control),
            "the existing client keeps its old registration until it unloads"
        );
        service.unregister_client(client_id);
        {
            let state = service.inner.state.lock();
            assert!(!state.registrations.contains_key(&old_id));
            assert!(state.registrations.contains_key(&new_id));
        }
        service.terminate_all_for_context_shutdown();
    }
}

#[test]
fn unregistered_registration_cleanup_preserves_replacement_resources() {
    let service = new_service_worker_runtime_service();
    let scope_url = url("https://example.test/app/");
    let document_url = url("https://example.test/app/page.html");
    insert_registered_version(
        &service,
        ServiceWorkerRegistrationId(10),
        ServiceWorkerVersionId(10),
        url("https://example.test/app/old.js"),
        scope_url.clone(),
        [document_url.clone()],
    );
    let client_id = client_id_for_document(&service, &document_url);
    assert!(service.mark_registration_unregistered(&scope_url));
    let new_id = ServiceWorkerRegistrationId(11);
    let new_version = ServiceWorkerVersionId(11);
    let new_script_url = url("https://example.test/app/new.js");
    insert_registered_version(
        &service,
        new_id,
        new_version,
        new_script_url.clone(),
        scope_url,
        [],
    );
    service
        .inner
        .state
        .lock()
        .versions
        .get_mut(&new_version)
        .expect("replacement version")
        .main_script_resource = Some(test_script_resource(&new_script_url));
    assert!(
        service
            .store_registration_resources_for_test(new_id, new_version)
            .expect("replacement resources should persist")
    );
    service.unregister_client(client_id);
    assert!(
        service
            .inner
            .state
            .lock()
            .registrations
            .contains_key(&new_id)
    );
    let stored = service.inner.resource_store.registrations();
    assert_eq!(
        stored.len(),
        1,
        "clearing the retired registration must keep the replacement"
    );
    assert_eq!(stored[0].script_url, new_script_url);
    service.terminate_all_for_context_shutdown();
}

#[test]
fn registration_lifecycle_subscriptions_deliver_to_independent_pages_with_the_same_owner() {
    use crate::page_task_queue::{
        RendererPageServiceWorkerTestHarness, RendererServiceWorkerInternalTask,
    };

    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://lifecycle-partition.test/app/");
    insert_registered_version(
        &service,
        registration_id,
        version_id,
        url("https://lifecycle-partition.test/app/worker.js"),
        scope_url.clone(),
        [],
    );

    let storage_key = ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url);
    let owner = crate::native_bridge::WindowDocumentOwner::for_test(7);
    let mut first_page = RendererPageServiceWorkerTestHarness::new();
    let mut second_page = RendererPageServiceWorkerTestHarness::new();
    let first_client_url = url("https://lifecycle-partition.test/page.html");
    let first_client = service.register_client(first_client_url.clone(), 7, first_page.sender());
    let second_client = service.register_client(first_client_url.clone(), 7, second_page.sender());
    for client_id in [first_client, second_client] {
        service.watch_registration_lifecycle(registration_id, client_id);
    }
    let mut unrelated_page = RendererPageServiceWorkerTestHarness::new();
    let unrelated_client =
        service.register_client(first_client_url.clone(), 8, unrelated_page.sender());
    service.watch_registration_lifecycle(ServiceWorkerRegistrationId(2), unrelated_client);
    {
        let mut state = service.inner.state.lock();
        state.publish_registration_lifecycle(
            registration_id,
            RegistrationPublication {
                attributes_changed: true,
                update_found: true,
                ..Default::default()
            },
        );
    }
    for (name, page) in [("first", &mut first_page), ("second", &mut second_page)] {
        let Some(RendererServiceWorkerInternalTask::Lifecycle(notification)) = page.pop_internal()
        else {
            panic!("the {name} Page should receive a lifecycle notification");
        };
        let change = notification.change;
        assert_eq!(change.registration_id, registration_id);
        assert_eq!(
            notification.window.upgrade().unwrap().window,
            owner.window_identity()
        );
        assert_eq!(notification.storage_key, storage_key);
        assert!(matches!(
            change.events.as_slice(),
            [ServiceWorkerLifecycleClientEvent::UpdateFound]
        ));
        assert!(page.pop_internal().is_none());
    }
    assert!(unrelated_page.pop_internal().is_none());

    let new_owner = crate::native_bridge::WindowDocumentOwner::for_test(10);
    assert!(service.update_client_document_with_storage_key(
        first_client,
        first_client_url,
        storage_key.clone(),
        ServiceWorkerClientFrameType::TopLevel,
        Some(new_owner),
    ));
    service.inner.state.lock().publish_registration_lifecycle(
        registration_id,
        RegistrationPublication {
            attributes_changed: true,
            ..Default::default()
        },
    );
    assert!(first_page.pop_internal().is_none());
    assert!(matches!(
        second_page.pop_internal(),
        Some(RendererServiceWorkerInternalTask::Lifecycle(_))
    ));
}

#[test]
fn registration_lifecycle_subscription_keeps_fifo_across_retained_window_client_replacement() {
    use crate::frame_owner_model::{
        DocumentId, FrameDocumentTaskOwner, FrameSchedulerLaneId, LocalWindowId,
    };
    use crate::native_bridge::WindowDocumentOwner;
    use crate::page_task_queue::{
        RendererPageServiceWorkerTestHarness, RendererServiceWorkerInternalTask,
    };

    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let version_id = ServiceWorkerVersionId(1);
    let scope = url("https://lifecycle-navigation.test/app/");
    let document_url = url("https://lifecycle-navigation.test/page.html");
    let storage_key = ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope);
    insert_registered_version(
        &service,
        registration_id,
        version_id,
        url("https://lifecycle-navigation.test/app/worker.js"),
        scope,
        [],
    );
    let owner = |id| {
        WindowDocumentOwner::Frame(FrameDocumentTaskOwner::new(
            FrameSchedulerLaneId(7),
            LocalWindowId(7),
            DocumentId(id),
        ))
    };
    let mut page = RendererPageServiceWorkerTestHarness::new();
    let client = service.register_client_with_storage_key(
        document_url.clone(),
        storage_key.clone(),
        ServiceWorkerClientFrameType::Nested,
        Some(owner(1)),
        page.sender(),
    );
    let subscription = service.window_subscription(client, owner(1)).unwrap();
    service.watch_registration_lifecycle(registration_id, client);
    service.inner.state.lock().publish_registration_lifecycle(
        registration_id,
        RegistrationPublication {
            update_found: true,
            ..Default::default()
        },
    );

    let replacement = service.register_reserved_client_with_storage_key(
        document_url.clone(),
        storage_key.clone(),
        ServiceWorkerClientFrameType::Nested,
        None,
    );
    service.unregister_client(client);
    assert!(
        service.update_client_document_with_storage_key_and_completion_sender(
            replacement,
            document_url.into(),
            storage_key,
            ServiceWorkerClientFrameType::Nested,
            Some(owner(2)),
            page.sender(),
            Some(subscription.clone()),
        )
    );
    let current_subscription = service.window_subscription(replacement, owner(2)).unwrap();
    assert!(Arc::ptr_eq(&current_subscription, &subscription));
    service
        .inner
        .state
        .lock()
        .remove_registration(registration_id);

    let Some(RendererServiceWorkerInternalTask::Lifecycle(first)) = page.pop_internal() else {
        panic!("the queued updatefound should survive Document replacement");
    };
    let Some(RendererServiceWorkerInternalTask::Lifecycle(second)) = page.pop_internal() else {
        panic!("the retained subscription should see unregister without a new lookup");
    };
    assert!(first.window.ptr_eq(&second.window));
    assert!(matches!(
        first.change.events.as_slice(),
        [ServiceWorkerLifecycleClientEvent::UpdateFound]
    ));
    assert!(second.change.cleared);
    assert!(page.pop_internal().is_none());
}

#[test]
fn queued_unregister_job_phase_transitions_to_complete() {
    let mut job = ServiceWorkerQueuedUnregisterJob::new(None);
    assert_eq!(job.phase(), ServiceWorkerUnregisterJobPhase::Initial);
    job.mark_pending();
    assert_eq!(job.phase(), ServiceWorkerUnregisterJobPhase::MarkPending);
    assert_eq!(
        job.send_all(Ok(true)),
        ServiceWorkerUnregisterJobPhase::Complete
    );
}
#[test]
fn matching_controller_uses_longest_scope() {
    let service = new_service_worker_runtime_service();
    let root = insert_registered_version(
        &service,
        ServiceWorkerRegistrationId(1),
        ServiceWorkerVersionId(1),
        url("https://example.test/root-worker.js"),
        url("https://example.test/"),
        [url("https://example.test/other.html")],
    );
    let app = insert_registered_version(
        &service,
        ServiceWorkerRegistrationId(2),
        ServiceWorkerVersionId(2),
        url("https://example.test/app/worker.js"),
        url("https://example.test/app/"),
        [url("https://example.test/app/page.html")],
    );

    assert_eq!(
        service.matching_controller_for_document(&url("https://example.test/app/page.html")),
        Some(app)
    );
    assert_eq!(
        service.matching_controller_for_document(&url("https://example.test/other.html")),
        Some(root)
    );
}
#[test]
fn matching_controller_matches_literal_scope_prefix() {
    let service = new_service_worker_runtime_service();
    let app = insert_registered_version(
        &service,
        ServiceWorkerRegistrationId(1),
        ServiceWorkerVersionId(1),
        url("https://example.test/app-worker.js"),
        url("https://example.test/app"),
        [],
    );

    for candidate in [
        "https://example.test/app",
        "https://example.test/app/page.html",
        "https://example.test/app?query",
        "https://example.test/app#fragment",
        "https://example.test/app2/page.html",
        "https://example.test/app-page.html",
    ] {
        let client_id = register_client_for_test(&service, url(candidate));
        assert_eq!(
            service.matching_controller_for_client(client_id),
            Some(app.clone()),
            "{candidate}"
        );
    }
    for candidate in [
        "https://example.test/ap",
        "https://example.test/APP/page.html",
        "https://other.test/app",
        "http://example.test/app",
        "https://example.test:444/app",
    ] {
        let client_id = register_client_for_test(&service, url(candidate));
        assert_eq!(
            service.matching_controller_for_client(client_id),
            None,
            "{candidate}"
        );
    }
}

#[test]
fn matching_controller_chooses_longest_prefix_within_query_strings() {
    let service = new_service_worker_runtime_service();
    let app = insert_registered_version(
        &service,
        ServiceWorkerRegistrationId(1),
        ServiceWorkerVersionId(1),
        url("https://example.test/app-worker.js"),
        url("https://example.test/app"),
        [],
    );
    let query = insert_registered_version(
        &service,
        ServiceWorkerRegistrationId(2),
        ServiceWorkerVersionId(2),
        url("https://example.test/query-worker.js"),
        url("https://example.test/app?version="),
        [],
    );
    for candidate in [
        "https://example.test/app?version=2",
        "https://example.test/app?version=20#fragment",
    ] {
        let client_id = register_client_for_test(&service, url(candidate));
        assert_eq!(
            service.matching_controller_for_client(client_id),
            Some(query.clone()),
            "{candidate}"
        );
    }
    let client_id = register_client_for_test(&service, url("https://example.test/app?version"));
    assert_eq!(service.matching_controller_for_client(client_id), Some(app));
}
#[test]
fn matching_controller_ignores_inactive_registration() {
    let service = new_service_worker_runtime_service();
    insert_inactive_registration(
        &service,
        ServiceWorkerRegistrationId(1),
        ServiceWorkerVersionId(1),
        url("https://example.test/app/worker.js"),
        url("https://example.test/app/"),
    );
    let inactive = snapshot_for_registration(&service, ServiceWorkerRegistrationId(1));

    assert_eq!(
        service.matching_registration_for_client(&url("https://example.test/app/page.html")),
        Some(inactive)
    );
    assert_eq!(
        service.matching_controller_for_document(&url("https://example.test/app/page.html")),
        None
    );
    assert_eq!(
        service.matching_controller_for_fetch(
            &url("https://example.test/app/page.html"),
            &url("https://example.test/app/api.json")
        ),
        None
    );
}
#[test]
fn pending_unregistration_without_controllees_deletes_immediately() {
    let service = new_service_worker_runtime_service();
    let scope_url = url("https://example.test/app/");
    insert_registered_version(
        &service,
        ServiceWorkerRegistrationId(1),
        ServiceWorkerVersionId(1),
        url("https://example.test/app/worker.js"),
        scope_url.clone(),
        [],
    );

    assert!(service.mark_registration_unregistered(&scope_url));

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 0);
    assert_eq!(diagnostics.version_count, 0);
    assert_eq!(diagnostics.pending_unregistration_count, 0);
    assert!(!service.mark_registration_unregistered(&scope_url));
}
#[test]
fn pending_unregistration_deletion_clears_owner_state() {
    let service = new_service_worker_runtime_service();
    let deleted_registration_id = ServiceWorkerRegistrationId(1);
    let kept_registration_id = ServiceWorkerRegistrationId(2);
    let deleted_version_id = ServiceWorkerVersionId(1);
    let kept_version_id = ServiceWorkerVersionId(2);
    let deleted_event_id = ServiceWorkerEventId(31);
    let kept_event_id = ServiceWorkerEventId(32);
    let deleted_scope_url = url("https://example.test/app/");
    let kept_scope_url = url("https://example.test/other/");
    let request_url = url("https://example.test/app/data.txt");
    let mut deleted_fetch_queue = async_subresource_completion_queue();
    let mut kept_fetch_queue = async_subresource_completion_queue();
    service.watch_ready_registration(
        request_url.clone(),
        request_id_for_test(1),
        1,
        test_completion_sender(),
    );
    insert_registered_version(
        &service,
        deleted_registration_id,
        deleted_version_id,
        url("https://example.test/app/worker.js"),
        deleted_scope_url.clone(),
        [],
    );
    insert_registered_version(
        &service,
        kept_registration_id,
        kept_version_id,
        url("https://example.test/other/worker.js"),
        kept_scope_url,
        [],
    );
    {
        let mut state = service.inner.state.lock();
        for (event_id, version_id, completion_tx) in [
            (
                deleted_event_id,
                deleted_version_id,
                deleted_fetch_queue.sender(),
            ),
            (kept_event_id, kept_version_id, kept_fetch_queue.sender()),
        ] {
            let run = state
                .versions
                .get(&version_id)
                .expect("inserted version")
                .run
                .clone();
            state.pending_fetch_jobs.insert(
                event_id,
                ServiceWorkerFetchJob {
                    response_delivery: Default::default(),
                    initial_redirect_count: 0,
                    direct_streaming_tx: None,
                    request_body_owner: None,
                    body_stream: None,
                    request: {
                        let origin = moli_url::WebOrigin::from_url(&request_url);
                        let initiator = request_url.clone();
                        moli_fetch::Request::new_browser(
                            "GET",
                            request_url.clone(),
                            None,
                            Vec::new(),
                            origin,
                        )
                        .with_initiator_url(&initiator)
                        .with_request_mode(moli_fetch::RequestMode::Cors)
                        .with_credentials_mode(moli_fetch::RequestCredentialsMode::SameOrigin)
                        .with_redirect_mode(moli_fetch::RequestRedirectMode::Follow)
                        .with_fetch_priority_hint(None)
                    },
                    internal_id: event_id.as_u64(),
                    owner: Some(ServiceWorkerRunOwner::new(version_id, run)),
                    cors_preflight_request_headers: Vec::new(),
                    client_id: Some(ServiceWorkerClientId::from_u64_for_test(0)),
                    resulting_client_id: None,
                    destination: ServiceWorkerRequestDestination::Empty,
                    is_reload: false,
                    metadata: Default::default(),
                    request_cookie_report: None,
                    network_context: AsyncSubresourceNetworkContext {
                        frame_id: None,
                        request_origin: moli_url::WebOrigin::from_url(&request_url),
                        document_url: request_url.clone(),
                        resource_type: crate::types::SubresourceResourceType::Fetch,
                        policy_context: Default::default(),
                    },
                    completion_tx,
                    request_client: test_request_client(&service),
                    resource_task_runner: test_resource_task_runner(),
                    cancel_handle: moli_fetch::FetchCancelHandle::new(),
                    navigation_preload_cancel_handle: None,
                    router_race_request_cancel_handle: None,
                    streaming_body_source_id: None,
                    body_transfer: None,
                    direct_completion_tx: None,
                },
            );
        }
        for registration_id in [deleted_registration_id, kept_registration_id] {
            state
                .notification_records
                .push(ServiceWorkerNotificationRecord {
                    id: registration_id.as_u64(),
                    registration_id,
                    title: format!("notification-{}", registration_id.as_u64()),
                    tag: "tag".to_owned(),
                    metadata: ServiceWorkerNotificationMetadata::default(),
                    actions: Vec::new(),
                    data: V8StructuredClonePayload::default(),
                });
            state.push_subscriptions.insert(
                registration_id,
                service_worker_push_subscription_snapshot(registration_id, true),
            );
        }
        state.sync_registrations.insert(
            (deleted_registration_id, "deleted-sync".to_owned()),
            ServiceWorkerSyncRegistrationRecord::default(),
        );
        state.sync_registrations.insert(
            (kept_registration_id, "kept-sync".to_owned()),
            ServiceWorkerSyncRegistrationRecord::default(),
        );
        state.periodic_sync_registrations.insert(
            (deleted_registration_id, "deleted-periodic".to_owned()),
            ServiceWorkerPeriodicSyncRegistrationRecord::new(10),
        );
        state.periodic_sync_registrations.insert(
            (kept_registration_id, "kept-periodic".to_owned()),
            ServiceWorkerPeriodicSyncRegistrationRecord::new(20),
        );
    }

    assert!(service.mark_registration_unregistered(&deleted_scope_url));

    {
        let state = service.inner.state.lock();
        assert!(!state.registrations.contains_key(&deleted_registration_id));
        assert!(!state.versions.contains_key(&deleted_version_id));
        assert!(state.registrations.contains_key(&kept_registration_id));
        assert!(state.versions.contains_key(&kept_version_id));
        assert!(!state.pending_fetch_jobs.contains_key(&deleted_event_id));
        assert!(state.pending_fetch_jobs.contains_key(&kept_event_id));
        assert!(
            state
                .pending_ready_jobs
                .iter()
                .any(|job| job.request_id == request_id_for_test(1)),
            "clearing a registration does not retire its client"
        );
        assert!(
            state
                .notification_records
                .iter()
                .all(|record| record.registration_id != deleted_registration_id)
        );
        assert!(
            state
                .notification_records
                .iter()
                .any(|record| record.registration_id == kept_registration_id)
        );
        assert!(
            !state
                .push_subscriptions
                .contains_key(&deleted_registration_id)
        );
        assert!(state.push_subscriptions.contains_key(&kept_registration_id));
        assert!(
            state
                .sync_registrations
                .keys()
                .all(|(registration_id, _)| *registration_id != deleted_registration_id)
        );
        assert!(
            state
                .periodic_sync_registrations
                .keys()
                .all(|(registration_id, _)| *registration_id != deleted_registration_id)
        );
        assert!(
            state
                .sync_registrations
                .contains_key(&(kept_registration_id, "kept-sync".to_owned()))
        );
        assert!(
            state
                .periodic_sync_registrations
                .contains_key(&(kept_registration_id, "kept-periodic".to_owned()))
        );
    }

    let completion = pop_async_subresource_completion(&mut deleted_fetch_queue);
    assert_eq!(completion.internal_id, deleted_event_id.as_u64());
    assert_eq!(
        completion.result.err().as_deref(),
        Some(SERVICE_WORKER_REGISTRATION_DELETED_FETCH_ERROR)
    );
    assert!(!kept_fetch_queue.has_ready_completion());
}
#[test]
fn queued_unregister_coalesces_repeated_callbacks() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let script_url = url("https://example.test/app/worker-v1.js");
    let mut register_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut first_unregister_queue =
        crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut second_unregister_queue =
        crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    insert_starting_version_with_register_job(
        &service,
        registration_id,
        version_id,
        script_url.clone(),
        scope_url.clone(),
        request_id_for_test(11),
        register_queue.sender(),
    );

    assert_eq!(
        service.start_unregistration(
            &scope_url,
            request_id_for_test(21),
            1,
            first_unregister_queue.sender()
        ),
        ServiceWorkerUnregisterStart::Queued
    );
    assert_eq!(
        service.start_unregistration(
            &scope_url,
            request_id_for_test(22),
            2,
            second_unregister_queue.sender()
        ),
        ServiceWorkerUnregisterStart::Queued
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.queued_unregistration_job_count, 1);
    assert_eq!(diagnostics.pending_unregistration_count, 0);
    {
        let state = service.inner.state.lock();
        let registration_key = ServiceWorkerRegistrationKey::for_scope_url(&scope_url);
        assert_eq!(
            state
                .job_coordinator
                .queued_unregistration_phases(&registration_key),
            vec![ServiceWorkerUnregisterJobPhase::Initial]
        );
    }

    let run = exact_version_run(&service, version_id);
    service.finish_worker_start_completed(version_id, run.clone(), script_url.to_string());
    assert!(!register_queue.has_ready_task());
    assert!(!first_unregister_queue.has_ready_task());
    assert!(!second_unregister_queue.has_ready_task());

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(version_id, &run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });

    let register_completion = pop_register_completion(&mut register_queue);
    assert_eq!(register_completion.request_id, request_id_for_test(11));
    assert!(register_completion.result.is_ok());
    let first_completion = pop_unregister_completion(&mut first_unregister_queue);
    assert_eq!(first_completion.request_id, request_id_for_test(21));
    assert_eq!(
        first_completion.document_owner,
        crate::native_bridge::WindowDocumentOwner::for_test(1)
    );
    assert_eq!(first_completion.result, Ok(true));
    let second_completion = pop_unregister_completion(&mut second_unregister_queue);
    assert_eq!(second_completion.request_id, request_id_for_test(22));
    assert_eq!(
        second_completion.document_owner,
        crate::native_bridge::WindowDocumentOwner::for_test(2)
    );
    assert_eq!(second_completion.result, Ok(true));

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 0);
    assert_eq!(diagnostics.version_count, 0);
    assert_eq!(diagnostics.queued_unregistration_job_count, 0);
}
#[test]
fn queued_unregister_preserves_fifo_before_later_register() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let first_version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let first_script_url = url("https://example.test/app/worker-v1.js");
    let second_script_url = url("https://example.test/app/worker-v2.js");
    let document_url = url("https://example.test/app/page.html");
    let browser_context_runtime = service.browser_context_runtime();
    let mut first_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let second_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    insert_starting_version_with_register_job(
        &service,
        registration_id,
        first_version_id,
        first_script_url.clone(),
        scope_url.clone(),
        request_id_for_test(11),
        first_queue.sender(),
    );
    let observing_client = service.register_client(
        scope_url.join("/observer.html").unwrap(),
        1,
        test_completion_sender(),
    );
    service.watch_registration_lifecycle(registration_id, observing_client);

    assert!(service.mark_registration_unregistered(&scope_url));
    service.start_registration(
        second_script_url.clone(),
        scope_url.clone(),
        document_url.clone(),
        WorkerScriptKind::Classic,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        browser_context_runtime,
        None,
        None,
        None,
        ServiceWorkerUpdateViaCache::Imports,
        request_id_for_test(22),
        1,
        second_queue.sender(),
    );
    service.watch_ready_registration(
        document_url.clone(),
        request_id_for_test(33),
        1,
        test_completion_sender(),
    );
    {
        let mut state = service.inner.state.lock();
        state
            .notification_records
            .push(ServiceWorkerNotificationRecord {
                id: 44,
                registration_id,
                title: "old notification".to_owned(),
                tag: "old".to_owned(),
                metadata: ServiceWorkerNotificationMetadata::default(),
                actions: Vec::new(),
                data: V8StructuredClonePayload::default(),
            });
        state.sync_registrations.insert(
            (registration_id, "old-sync".to_owned()),
            ServiceWorkerSyncRegistrationRecord::default(),
        );
        state.periodic_sync_registrations.insert(
            (registration_id, "old-periodic".to_owned()),
            ServiceWorkerPeriodicSyncRegistrationRecord::new(10),
        );
        state.push_subscriptions.insert(
            registration_id,
            service_worker_push_subscription_snapshot(registration_id, true),
        );
    }

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.queued_unregistration_job_count, 1);
    assert_eq!(diagnostics.queued_register_job_count, 1);
    assert_eq!(diagnostics.pending_unregistration_count, 0);

    let first_run = exact_version_run(&service, first_version_id);
    service.finish_worker_start_completed(
        first_version_id,
        first_run.clone(),
        first_script_url.to_string(),
    );
    assert!(!first_queue.has_ready_task());
    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(first_version_id, &first_run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });

    let first_completion = pop_register_completion(&mut first_queue);
    assert_eq!(first_completion.request_id, request_id_for_test(11));
    assert!(first_completion.result.is_ok());
    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.pending_unregistration_count, 0);
    assert_eq!(diagnostics.queued_unregistration_job_count, 0);
    assert_eq!(diagnostics.queued_register_job_count, 0);
    assert_eq!(diagnostics.starting_version_count, 1);
    assert_eq!(
        service
            .matching_registration_for_client(&document_url)
            .expect("later register should recreate visible registration")
            .installing()
            .expect("later register should start installing")
            .script_url(),
        &second_script_url
    );
    {
        let state = service.inner.state.lock();
        assert!(state.lifecycle_subscriptions.is_empty());
        assert_eq!(
            state.pending_ready_jobs[0].request_id,
            request_id_for_test(33)
        );
        assert!(
            state
                .notification_records
                .iter()
                .all(|record| record.registration_id != registration_id)
        );
        assert!(
            state
                .sync_registrations
                .keys()
                .all(|(record_registration_id, _)| *record_registration_id != registration_id)
        );
        assert!(
            state
                .periodic_sync_registrations
                .keys()
                .all(|(record_registration_id, _)| *record_registration_id != registration_id)
        );
        assert!(!state.push_subscriptions.contains_key(&registration_id));
    }

    service.terminate_all_for_context_shutdown();
}
#[test]
fn queued_register_coalesces_with_last_identical_job() {
    let service = new_service_worker_runtime_service();
    let browser_context_runtime = service.browser_context_runtime();
    let document_url = url("https://example.test/app/page.html");
    let scope_url = url("https://example.test/app/");
    let first_script_url = url("https://example.test/app/worker-v1.js");
    let second_script_url = url("https://example.test/app/worker-v2.js");
    let mut first_completion_queue =
        crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut second_completion_queue =
        crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut third_completion_queue =
        crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

    service.start_registration(
        first_script_url.clone(),
        scope_url.clone(),
        document_url.clone(),
        WorkerScriptKind::Classic,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        browser_context_runtime.clone(),
        None,
        None,
        None,
        ServiceWorkerUpdateViaCache::Imports,
        request_id_for_test(1),
        1,
        first_completion_queue.sender(),
    );
    service.start_registration(
        second_script_url.clone(),
        scope_url.clone(),
        document_url.clone(),
        WorkerScriptKind::Classic,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        browser_context_runtime.clone(),
        None,
        None,
        None,
        ServiceWorkerUpdateViaCache::Imports,
        request_id_for_test(2),
        1,
        second_completion_queue.sender(),
    );
    service.start_registration(
        second_script_url.clone(),
        scope_url,
        document_url,
        WorkerScriptKind::Classic,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        browser_context_runtime,
        None,
        None,
        None,
        ServiceWorkerUpdateViaCache::Imports,
        request_id_for_test(3),
        1,
        third_completion_queue.sender(),
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.version_count, 1);
    assert_eq!(diagnostics.queued_register_job_count, 1);

    let first_version_id = ServiceWorkerVersionId(1);
    let first_run = exact_version_run(&service, first_version_id);
    service.finish_worker_start_completed(
        first_version_id,
        first_run.clone(),
        first_script_url.to_string(),
    );
    assert!(!first_completion_queue.has_ready_task());
    assert!(!second_completion_queue.has_ready_task());
    assert!(!third_completion_queue.has_ready_task());

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(first_version_id, &first_run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });

    assert!(first_completion_queue.has_ready_task());
    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.version_count, 2);
    assert_eq!(diagnostics.queued_register_job_count, 0);
    assert_eq!(diagnostics.starting_version_count, 1);

    let second_version_id = ServiceWorkerVersionId(2);
    let second_run = exact_version_run(&service, second_version_id);
    service.finish_worker_start_completed(
        second_version_id,
        second_run.clone(),
        second_script_url.to_string(),
    );
    assert!(!second_completion_queue.has_ready_task());
    assert!(!third_completion_queue.has_ready_task());
    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(2),
        owner: test_run_owner(second_version_id, &second_run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });
    assert!(second_completion_queue.has_ready_task());
    assert!(third_completion_queue.has_ready_task());

    service.terminate_all_for_context_shutdown();
}
#[test]
fn start_failure_starts_next_queued_register_job() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let first_version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let mut first_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let second_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

    insert_starting_version_with_register_job(
        &service,
        registration_id,
        first_version_id,
        url("https://example.test/app/worker-v1.js"),
        scope_url.clone(),
        request_id_for_test(11),
        first_queue.sender(),
    );
    push_queued_register_job(
        &service,
        registration_id,
        url("https://example.test/app/worker-v2.js"),
        scope_url.clone(),
        request_id_for_test(22),
        second_queue.sender(),
    );

    let first_run = exact_version_run(&service, first_version_id);
    service.finish_worker_start_failed(
        first_version_id,
        first_run,
        ServiceWorkerVersionStartFailure::ScriptLoad {
            message: "first worker load failed".to_owned(),
        },
    );

    assert!(first_queue.has_ready_task());
    let first_completion = pop_register_completion(&mut first_queue);
    assert_eq!(first_completion.request_id, request_id_for_test(11));
    assert!(first_completion.result.is_err());

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.version_count, 1);
    assert_eq!(diagnostics.queued_register_job_count, 0);
    assert_eq!(diagnostics.starting_version_count, 1);
    let next_registration = service
        .inner
        .state
        .lock()
        .registrations
        .values()
        .find(|registration| registration.scope_url == scope_url)
        .expect("queued job should have a registration")
        .id;
    let snapshot = snapshot_for_registration(&service, next_registration);
    assert_eq!(
        snapshot
            .installing()
            .expect("queued version should start after failure")
            .script_url(),
        &url("https://example.test/app/worker-v2.js")
    );

    service.terminate_all_for_context_shutdown();
}
#[test]
fn same_options_register_uses_waiting_newest_worker_for_fast_path() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_version_id = ServiceWorkerVersionId(1);
    let waiting_version_id = ServiceWorkerVersionId(2);
    let scope_url = url("https://example.test/app/");
    let active_script_url = url("https://example.test/app/worker-v1.js");
    let waiting_script_url = url("https://example.test/app/worker-v2.js");
    let document_url = url("https://example.test/app/page.html");
    insert_registered_version(
        &service,
        registration_id,
        active_version_id,
        active_script_url,
        scope_url.clone(),
        [],
    );
    {
        let mut state = service.inner.state.lock();
        let registration = state
            .registrations
            .get_mut(&registration_id)
            .expect("registration should exist");
        registration.script_url = waiting_script_url.clone();
        registration.waiting_version_id = Some(waiting_version_id);
        state.versions.insert(
            waiting_version_id,
            service.test_version(
                registration_id,
                ServiceWorkerRunOwner::fresh(waiting_version_id),
                &waiting_script_url,
                &scope_url,
                ServiceWorkerVersionLifecycleState::Installed,
            ),
        );
    }
    let browser_context_runtime = service.browser_context_runtime();
    let mut completion_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

    service.start_registration(
        waiting_script_url.clone(),
        scope_url,
        document_url,
        WorkerScriptKind::Classic,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        browser_context_runtime,
        None,
        None,
        None,
        ServiceWorkerUpdateViaCache::Imports,
        request_id_for_test(43),
        1,
        completion_queue.sender(),
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.version_count, 2);
    assert_eq!(diagnostics.starting_version_count, 0);
    assert_eq!(diagnostics.queued_register_job_count, 0);

    let completion = pop_register_completion(&mut completion_queue);
    assert_eq!(completion.request_id, request_id_for_test(43));
    let snapshot = completion
        .result
        .expect("same-options register should resolve existing registration");
    assert_eq!(snapshot.registration_id(), registration_id);
    assert_eq!(
        snapshot
            .active()
            .expect("active version should remain visible")
            .version_id(),
        active_version_id
    );
    assert_eq!(
        snapshot
            .waiting()
            .expect("waiting newest version should remain visible")
            .version_id(),
        waiting_version_id
    );

    service.terminate_all_for_context_shutdown();
}
#[test]
fn queued_register_does_not_coalesce_different_update_via_cache() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let first_version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let first_script_url = url("https://example.test/app/worker-v1.js");
    let second_script_url = url("https://example.test/app/worker-v2.js");
    let document_url = url("https://example.test/app/page.html");
    let browser_context_runtime = service.browser_context_runtime();
    let first_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut second_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut third_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    insert_starting_version_with_register_job(
        &service,
        registration_id,
        first_version_id,
        first_script_url,
        scope_url.clone(),
        request_id_for_test(11),
        first_queue.sender(),
    );

    service.start_registration(
        second_script_url.clone(),
        scope_url.clone(),
        document_url.clone(),
        WorkerScriptKind::Classic,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        browser_context_runtime.clone(),
        None,
        None,
        None,
        ServiceWorkerUpdateViaCache::All,
        request_id_for_test(22),
        1,
        second_queue.sender(),
    );
    service.start_registration(
        second_script_url,
        scope_url,
        document_url,
        WorkerScriptKind::Classic,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        browser_context_runtime,
        None,
        None,
        None,
        ServiceWorkerUpdateViaCache::None,
        request_id_for_test(33),
        1,
        third_queue.sender(),
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.queued_register_job_count, 2);
    assert!(!second_queue.has_ready_task());
    assert!(!third_queue.has_ready_task());

    service.terminate_all_for_context_shutdown();
}
#[test]
fn cold_lookup_reuses_a_registration_loaded_before_delivery() {
    let service = new_service_worker_runtime_service();
    let scope = url("https://example.test/app/");
    let key = ServiceWorkerRegistrationKey::for_scope_url(&scope);
    let registration_id = ServiceWorkerRegistrationId(7);
    let version_id = ServiceWorkerVersionId(3);
    insert_registered_version(
        &service,
        registration_id,
        version_id,
        scope.join("active.js").unwrap(),
        scope,
        [],
    );
    make_version_persistable(&service, version_id);
    let mut state = service.inner.state.lock();
    let mut old = registration_store::stored_registration_from_state_locked(
        &state,
        registration_id,
        version_id,
    )
    .unwrap();
    old.version_id = ServiceWorkerVersionId(2);
    for rows in [vec![old], Vec::new()] {
        let id = service.resolve_registration_locked(&mut state, &key, rows, || {
            panic!("a live registration already owns this key")
        });
        assert_eq!(id, Some(registration_id));
        assert_eq!(
            state.registrations[&registration_id].active_version_id,
            Some(version_id)
        );
        assert_eq!(state.versions.len(), 1);
    }
}

#[test]
fn stored_registration_resources_use_serialized_storage_key() {
    let resource_store = ServiceWorkerResourceStore::new_for_test();
    let service = new_service_worker_runtime_service_with_resource_store(
        resource_store.clone(),
        test_worker_context_runtime(),
    );
    let registration_id = ServiceWorkerRegistrationId(1);
    let version_id = ServiceWorkerVersionId(1);
    let script_url = url("https://example.test/app/worker.js");
    let scope_url = url("https://example.test/app/");
    insert_registered_version(
        &service,
        registration_id,
        version_id,
        script_url.clone(),
        scope_url.clone(),
        [],
    );
    {
        let mut state = service.inner.state.lock();
        state
            .versions
            .get_mut(&version_id)
            .expect("version should exist")
            .main_script_resource = Some(test_script_resource(&script_url));
    }

    assert!(
        service
            .store_registration_resources_for_test(registration_id, version_id)
            .expect("stored registration resources should persist")
    );
    let registrations = resource_store.registrations();
    assert_eq!(registrations.len(), 1);
    assert_eq!(
        registrations[0].storage_key,
        "storage-key:v1;origin=https://example.test;top-level-site=https://example.test"
    );
    assert_ne!(registrations[0].storage_key, "https://example.test");
    assert_eq!(
        registrations[0].storage_key,
        ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url)
    );
}
#[cfg(feature = "devtools")]
#[test]
fn devtools_scope_commands_use_a_loaded_registration_without_reading_sqlite() {
    let service = new_service_worker_runtime_service();
    let scope = url("https://example.test/app/");
    insert_starting_version_with_register_job(
        &service,
        ServiceWorkerRegistrationId(1),
        ServiceWorkerVersionId(1),
        scope.join("worker.js").unwrap(),
        scope.clone(),
        request_id_for_test(1),
        test_completion_sender(),
    );
    // No active or waiting worker yet. Update and unregister queue behind install.
    service.inner.resource_store.close().unwrap();
    assert_eq!(service.devtools_start_worker_for_scope(&scope), Ok(false));
    assert_eq!(service.devtools_skip_waiting_for_scope(&scope), Ok(false));
    assert_eq!(
        service.devtools_update_registration_for_scope(&scope, service.browser_context_runtime()),
        Ok(true)
    );
    assert_eq!(service.devtools_unregister_scope(&scope), Ok(true));
    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.queued_register_job_count, 1);
    assert_eq!(diagnostics.queued_unregistration_job_count, 1);
}

#[cfg(feature = "devtools")]
#[test]
fn devtools_cold_scope_lookup_restores_only_the_first_party_key() {
    let writer = new_service_worker_runtime_service();
    let scope = url("https://example.test/app/");
    for id in [1, 2] {
        let registration_id = ServiceWorkerRegistrationId(id);
        let version_id = ServiceWorkerVersionId(id);
        insert_registered_version(
            &writer,
            registration_id,
            version_id,
            scope.join("worker.js").unwrap(),
            scope.clone(),
            [],
        );
        if id == 2 {
            writer
                .inner
                .state
                .lock()
                .registrations
                .get_mut(&registration_id)
                .unwrap()
                .storage_key =
                "storage-key:v1;origin=https://example.test;top-level-site=https://other.test"
                    .into();
        }
        make_version_persistable(&writer, version_id);
        assert!(
            writer
                .store_registration_resources_for_test(registration_id, version_id)
                .unwrap()
        );
    }
    let service = new_service_worker_runtime_service_with_resource_store(
        writer.inner.resource_store.clone(),
        test_worker_context_runtime(),
    );
    assert_eq!(service.devtools_skip_waiting_for_scope(&scope), Ok(false));
    let state = service.inner.state.lock();
    assert_eq!(state.registrations.len(), 1);
    assert!(state.versions.contains_key(&ServiceWorkerVersionId(1)));
    assert!(!state.versions.contains_key(&ServiceWorkerVersionId(2)));
}

#[cfg(feature = "devtools")]
#[test]
fn devtools_unregister_scope_uses_owner_unregistration_path() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let script_url = url("https://example.test/app/worker.js");
    insert_registered_version(
        &service,
        registration_id,
        version_id,
        script_url.clone(),
        scope_url.clone(),
        [],
    );
    {
        let mut state = service.inner.state.lock();
        state.record_target_created(registration_id, version_id, script_url, scope_url.clone());
        service.take_target_output_events_for_test();
    }

    assert_eq!(
        service.devtools_unregister_scope(&scope_url),
        Ok(true),
        "DevTools unregister should accept an existing registration"
    );

    let state = service.inner.state.lock();
    assert!(!state.registrations.contains_key(&registration_id));
    assert!(!state.versions.contains_key(&version_id));
    drop(state);
    let target_events = service.take_target_output_events_for_test();
    assert!(
        target_events.iter().any(|event| matches!(
            event,
            crate::runtime::RendererServiceWorkerTargetEvent::Destroyed {
                version_id: destroyed_version_id,
                active_run: None,
            } if *destroyed_version_id == version_id.as_u64()
        )),
        "DevTools unregister should destroy the runtime-owned target: {target_events:?}"
    );
}
#[cfg(feature = "devtools")]
#[test]
fn devtools_update_registration_enters_existing_registration_job_queue() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let script_url = url("https://example.test/app/worker.js");
    let pending_script_url = url("https://example.test/app/pending-worker.js");
    insert_registered_version(
        &service,
        registration_id,
        version_id,
        script_url.clone(),
        scope_url.clone(),
        [],
    );
    {
        let mut state = service.inner.state.lock();
        let version = state.versions.get_mut(&version_id).unwrap();
        version.main_script_resource = Some(test_script_resource(&script_url));
    }
    let mut completion_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    insert_pending_main_script_update_check(
        &service,
        registration_id,
        version_id,
        pending_script_url,
        scope_url.clone(),
        request_id_for_test(44),
        completion_queue.sender(),
    );

    assert_eq!(
        service
            .devtools_update_registration_for_scope(&scope_url, service.browser_context_runtime()),
        Ok(true),
        "updateRegistration should enqueue through the runtime-owned job coordinator"
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.pending_main_script_update_check_count, 1);
    assert_eq!(diagnostics.queued_register_job_count, 1);
    assert!(!completion_queue.has_ready_task());
}
#[cfg(feature = "devtools")]
#[test]
fn devtools_functional_event_dispatch_uses_active_registration_owner() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let version_id = ServiceWorkerVersionId(1);
    let run = RendererServiceWorkerRunIdentity::fresh();
    let origin = url("https://example.test/");
    let other_origin = url("https://other.test/");
    let scope_url = url("https://example.test/app/");
    let script_url = url("https://example.test/app/worker.js");
    insert_registered_version(
        &service,
        registration_id,
        version_id,
        script_url,
        scope_url,
        [],
    );
    {
        let mut state = service.inner.state.lock();
        let version = state.versions.get_mut(&version_id).unwrap();
        version.run = run.clone();
        version.running_state = ServiceWorkerVersionRunningState::Starting {
            host: new_loading_test_host(version_id, &run),
        };
    }

    assert_eq!(
        service.devtools_deliver_push_message(
            &other_origin,
            registration_id,
            Some(b"ignored".to_vec())
        ),
        Ok(false),
        "DevTools push dispatch should enforce the registration storage key"
    );
    assert_eq!(
        service.devtools_deliver_push_message(&origin, registration_id, Some(b"payload".to_vec())),
        Ok(true)
    );
    assert_eq!(
        service.devtools_dispatch_sync_event(&origin, registration_id, "sync-tag".to_owned(), true),
        Ok(true)
    );
    assert_eq!(
        service.devtools_dispatch_periodic_sync_event(
            &origin,
            registration_id,
            "periodic-tag".to_owned()
        ),
        Ok(true)
    );

    let state = service.inner.state.lock();
    let version = state.versions.get(&version_id).unwrap();
    assert_eq!(version.in_flight_event_count, 3);
    assert_eq!(version.pending_start_events.len(), 3);
    let ServiceWorkerPendingStartEvent::Push(push) = &version.pending_start_events[0] else {
        panic!("expected pending push event");
    };
    assert_eq!(push.owner, test_run_owner(version_id, &run));
    assert_eq!(push.data.as_deref(), Some(&b"payload"[..]));
    let ServiceWorkerPendingStartEvent::Sync(sync) = &version.pending_start_events[1] else {
        panic!("expected pending sync event");
    };
    assert_eq!(sync.registration_id, registration_id);
    assert_eq!(sync.owner, test_run_owner(version_id, &run));
    assert_eq!(sync.tag, "sync-tag");
    assert!(sync.last_chance);
    let ServiceWorkerPendingStartEvent::PeriodicSync(periodic) = &version.pending_start_events[2]
    else {
        panic!("expected pending periodic sync event");
    };
    assert_eq!(periodic.registration_id, registration_id);
    assert_eq!(periodic.owner, test_run_owner(version_id, &run));
    assert_eq!(periodic.tag, "periodic-tag");
}

#[test]
fn register_waits_behind_an_unsettled_installing_update_job() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let scope_url = url("https://example.test/app/");
    let script_url = url("https://example.test/app/worker.js");
    insert_registered_version(
        &service,
        registration_id,
        ServiceWorkerVersionId(1),
        script_url.clone(),
        scope_url.clone(),
        [],
    );
    let mut update_job = test_queued_register_job(&service, script_url.clone(), scope_url.clone());
    update_job.job_kind = ServiceWorkerRegistrationJobKind::Update(registration_id);
    {
        // Reserve the installing version while keeping its worker start under test control.
        let mut state = service.inner.state.lock();
        let _start = service.start_queued_register_job_locked(&mut state, update_job);
        let registration = state.registrations.get(&registration_id).unwrap();
        let installing = registration.installing_version_id.unwrap();
        let pending_job = registration.pending_register_jobs.get(&installing).unwrap();
        assert_eq!(pending_job.phase(), ServiceWorkerRegisterJobPhase::Update);
    }

    let register_job = test_queued_register_job(&service, script_url, scope_url);
    service.start_queued_register_job(register_job);
    assert_eq!(service.diagnostics_snapshot().queued_register_job_count, 1);
    service.terminate_all_for_context_shutdown();
}

#[test]
fn update_job_queues_behind_installing_worker_and_rejects_after_failed_install() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let first_version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let script_url = url("https://example.test/app/worker.js");
    let document_url = url("https://example.test/app/page.html");
    let storage_key = ServiceWorkerRegistrationKey::first_party_storage_key_for_url(&document_url);
    let mut register_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut first_update_queue =
        crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut second_update_queue =
        crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

    insert_starting_version_with_register_job(
        &service,
        registration_id,
        first_version_id,
        script_url,
        scope_url.clone(),
        request_id_for_test(10),
        register_queue.sender(),
    );
    let observing_client = service.register_client(
        scope_url.join("/observer.html").unwrap(),
        1,
        test_completion_sender(),
    );
    service.watch_registration_lifecycle(registration_id, observing_client);

    // Two concurrent update() calls while v1 is installing must queue behind v1
    // (not coalesce onto v1's Register job) and coalesce with each other.
    service.start_update_registration_with_storage_key(
        registration_id,
        scope_url.clone(),
        document_url.clone(),
        storage_key.clone(),
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        service.browser_context_runtime(),
        None,
        None,
        None,
        None,
        request_id_for_test(20),
        crate::window_document_identity::WindowDocumentOwner::for_test(1),
        first_update_queue.sender(),
    );
    service.start_update_registration_with_storage_key(
        registration_id,
        scope_url,
        document_url,
        storage_key,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        service.browser_context_runtime(),
        None,
        None,
        None,
        None,
        request_id_for_test(21),
        crate::window_document_identity::WindowDocumentOwner::for_test(1),
        second_update_queue.sender(),
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.queued_register_job_count, 1);
    assert!(!first_update_queue.has_ready_task());
    assert!(!second_update_queue.has_ready_task());

    let first_run = exact_version_run(&service, first_version_id);
    service.finish_worker_start_failed(
        first_version_id,
        first_run,
        ServiceWorkerVersionStartFailure::ScriptLoad {
            message: "initial load failed".to_owned(),
        },
    );

    let register_completion = pop_register_completion(&mut register_queue);
    assert_eq!(register_completion.request_id, request_id_for_test(10));
    assert!(register_completion.result.is_err());

    let first_update_completion = pop_register_completion(&mut first_update_queue);
    assert_eq!(first_update_completion.request_id, request_id_for_test(20));
    assert_eq!(
        first_update_completion
            .result
            .expect_err("queued update should reject after initial install fails")
            .kind,
        crate::service_worker_runtime::ServiceWorkerRegistrationErrorKind::Type
    );

    let second_update_completion = pop_register_completion(&mut second_update_queue);
    assert_eq!(second_update_completion.request_id, request_id_for_test(21));
    assert_eq!(
        second_update_completion
            .result
            .expect_err("coalesced update should also reject after initial install fails")
            .kind,
        crate::service_worker_runtime::ServiceWorkerRegistrationErrorKind::Type
    );

    let state = service.inner.state.lock();
    assert!(
        !state.registrations.contains_key(&registration_id),
        "empty registration should be deleted once queued update rejects"
    );
    assert!(state.lifecycle_subscriptions.is_empty());
    drop(state);

    service.terminate_all_for_context_shutdown();
}

#[test]
fn update_job_queued_after_unregister_rejects_even_with_controlled_client() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let first_version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let script_url = url("https://example.test/app/worker.js");
    let document_url = url("https://example.test/app/page.html");
    let storage_key = ServiceWorkerRegistrationKey::first_party_storage_key_for_url(&document_url);
    let mut register_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut unregister_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut update_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

    insert_starting_version_with_register_job(
        &service,
        registration_id,
        first_version_id,
        script_url.clone(),
        scope_url.clone(),
        request_id_for_test(30),
        register_queue.sender(),
    );
    {
        let mut state = service.inner.state.lock();
        state
            .registrations
            .get_mut(&registration_id)
            .expect("registration should exist")
            .controlled_client_ids
            .insert(ServiceWorkerClientId(99));
    }

    assert_eq!(
        service.start_unregistration(
            &scope_url,
            request_id_for_test(31),
            1,
            unregister_queue.sender()
        ),
        ServiceWorkerUnregisterStart::Queued
    );
    service.start_update_registration_with_storage_key(
        registration_id,
        scope_url,
        document_url,
        storage_key,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        service.browser_context_runtime(),
        None,
        None,
        None,
        None,
        request_id_for_test(32),
        crate::window_document_identity::WindowDocumentOwner::for_test(1),
        update_queue.sender(),
    );

    let first_run = exact_version_run(&service, first_version_id);
    service.finish_worker_start_completed(
        first_version_id,
        first_run.clone(),
        script_url.to_string(),
    );
    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(first_version_id, &first_run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });

    assert!(pop_register_completion(&mut register_queue).result.is_ok());
    assert_eq!(
        pop_unregister_completion(&mut unregister_queue).result,
        Ok(true)
    );
    let update_completion = pop_register_completion(&mut update_queue);
    assert_eq!(update_completion.request_id, request_id_for_test(32));
    assert_eq!(
        update_completion
            .result
            .expect_err("queued update behind unregister must reject immediately")
            .kind,
        crate::service_worker_runtime::ServiceWorkerRegistrationErrorKind::Type
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.pending_unregistration_count, 1);
    assert_eq!(diagnostics.queued_register_job_count, 0);

    service.terminate_all_for_context_shutdown();
}

#[test]
fn update_job_rejects_when_intervening_register_changes_script_url() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let first_version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let first_script_url = url("https://example.test/app/worker-v1.js");
    let second_script_url = url("https://example.test/app/worker-v2.js");
    let document_url = url("https://example.test/app/page.html");
    let storage_key = ServiceWorkerRegistrationKey::first_party_storage_key_for_url(&document_url);
    let mut first_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut second_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut update_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

    insert_starting_version_with_register_job(
        &service,
        registration_id,
        first_version_id,
        first_script_url.clone(),
        scope_url.clone(),
        request_id_for_test(40),
        first_queue.sender(),
    );
    push_queued_register_job(
        &service,
        registration_id,
        second_script_url.clone(),
        scope_url.clone(),
        request_id_for_test(41),
        second_queue.sender(),
    );
    service.start_update_registration_with_storage_key(
        registration_id,
        scope_url,
        document_url,
        storage_key,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        service.browser_context_runtime(),
        None,
        None,
        None,
        None,
        request_id_for_test(42),
        crate::window_document_identity::WindowDocumentOwner::for_test(1),
        update_queue.sender(),
    );

    let first_run = exact_version_run(&service, first_version_id);
    service.finish_worker_start_completed(
        first_version_id,
        first_run.clone(),
        first_script_url.to_string(),
    );
    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(first_version_id, &first_run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });
    assert!(pop_register_completion(&mut first_queue).result.is_ok());

    let second_version_id = ServiceWorkerVersionId(2);
    let second_run = exact_version_run(&service, second_version_id);
    service.finish_worker_start_completed(
        second_version_id,
        second_run.clone(),
        second_script_url.to_string(),
    );
    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(2),
        owner: test_run_owner(second_version_id, &second_run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });
    assert!(pop_register_completion(&mut second_queue).result.is_ok());

    let update_completion = pop_register_completion(&mut update_queue);
    assert_eq!(update_completion.request_id, request_id_for_test(42));
    assert_eq!(
        update_completion
            .result
            .expect_err("stale update must reject instead of reverting script URL")
            .kind,
        crate::service_worker_runtime::ServiceWorkerRegistrationErrorKind::Type
    );

    let snapshot = snapshot_for_registration(&service, registration_id);
    assert_eq!(
        snapshot
            .waiting()
            .or_else(|| snapshot.active())
            .expect("v2 should remain newest worker")
            .script_url(),
        &second_script_url
    );

    service.terminate_all_for_context_shutdown();
}

#[test]
fn update_job_refreshes_update_via_cache_and_script_kind_after_intervening_register() {
    let service = new_service_worker_runtime_service();
    // Drive the queued registration explicitly. A real worker would race
    // the simulated install and could wake the lane before its store reply.
    let (requests, work) = std::sync::mpsc::channel();
    service
        .inner
        .registration_work_for_test
        .set(requests)
        .unwrap();
    let registration_id = ServiceWorkerRegistrationId(1);
    let first_version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let script_url = url("https://example.test/app/worker.js");
    let document_url = url("https://example.test/app/page.html");
    let storage_key = ServiceWorkerRegistrationKey::first_party_storage_key_for_url(&document_url);
    let mut first_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut second_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut update_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

    insert_starting_version_with_register_job(
        &service,
        registration_id,
        first_version_id,
        script_url.clone(),
        scope_url.clone(),
        request_id_for_test(50),
        first_queue.sender(),
    );
    service.start_registration(
        script_url.clone(),
        scope_url.clone(),
        document_url.clone(),
        WorkerScriptKind::Module,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        service.browser_context_runtime(),
        None,
        None,
        None,
        ServiceWorkerUpdateViaCache::All,
        request_id_for_test(51),
        1,
        second_queue.sender(),
    );
    service.start_update_registration_with_storage_key(
        registration_id,
        scope_url,
        document_url,
        storage_key,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        service.browser_context_runtime(),
        None,
        None,
        None,
        None,
        request_id_for_test(52),
        crate::window_document_identity::WindowDocumentOwner::for_test(1),
        update_queue.sender(),
    );

    let first_run = exact_version_run(&service, first_version_id);
    service.finish_worker_start_completed(
        first_version_id,
        first_run.clone(),
        script_url.to_string(),
    );
    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(first_version_id, &first_run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });
    assert!(pop_register_completion(&mut first_queue).result.is_ok());

    let second_version_id = ServiceWorkerVersionId(2);
    let second_run = exact_version_run(&service, second_version_id);
    let LifecycleProgress::StartWorker(launch) = work.try_recv().unwrap() else {
        panic!("expected the intervening register to start a worker");
    };
    assert_eq!(
        launch.params.run_owner,
        test_run_owner(second_version_id, &second_run)
    );
    assert_eq!(launch.params.script_kind, WorkerScriptKind::Module);
    service.finish_worker_start_completed(
        second_version_id,
        second_run.clone(),
        script_url.to_string(),
    );
    {
        let mut state = service.inner.state.lock();
        let version = state
            .versions
            .get_mut(&second_version_id)
            .expect("second version should exist");
        version.main_script_resource = Some(test_script_resource(&script_url));
    }
    finish_persisted_lifecycle(
        &service,
        ServiceWorkerLifecycleCompletion {
            event_id: ServiceWorkerEventId(2),
            owner: test_run_owner(second_version_id, &second_run),
            kind: ServiceWorkerLifecycleEventKind::Install,
            result: Ok(()),
        },
    );
    assert!(pop_register_completion(&mut second_queue).result.is_ok());

    let LifecycleProgress::StartMainScriptUpdateCheck(check) = work.try_recv().unwrap() else {
        panic!("expected the queued update to check the main script");
    };
    assert_eq!(check.0, registration_id);
    assert!(work.try_recv().is_err());
    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(
        diagnostics.pending_main_script_update_check_count, 1,
        "queued update should start a main-script update check using refreshed registration options"
    );
    assert_eq!(diagnostics.queued_register_job_count, 0);
    assert!(!update_queue.has_ready_task());

    let state = service.inner.state.lock();
    let registration = state
        .registrations
        .get(&registration_id)
        .expect("registration should exist");
    assert_eq!(
        registration.update_via_cache,
        ServiceWorkerUpdateViaCache::All,
        "queued update must preserve the intervening register()'s updateViaCache"
    );
    let pending_check = state
        .pending_main_script_update_checks
        .get(&registration_id)
        .expect("pending update check should exist");
    assert_eq!(
        pending_check.queued_job.update_via_cache,
        ServiceWorkerUpdateViaCache::All
    );
    assert_eq!(
        pending_check.queued_job.script_kind,
        WorkerScriptKind::Module
    );
    drop(state);

    service.terminate_all_for_context_shutdown();
}

#[test]
fn force_update_page_load_waiters_settle_on_early_update_rejections_and_coalesced_checks() {
    let registration_id = ServiceWorkerRegistrationId(1);
    let make_force_update_job = |service: &ServiceWorkerRuntimeServiceOwner,
                                 script_url: Url,
                                 scope_url: Url,
                                 waiter_id: u64| {
        let mut job = test_queued_register_job(service, script_url, scope_url);
        job.job_kind = ServiceWorkerRegistrationJobKind::Update(registration_id);
        job.force_bypass_cache = true;
        job.skip_script_comparison = true;
        job.skip_waiting_after_install = true;
        job.force_update_page_load_waiter_ids = vec![waiter_id];
        job.callbacks.clear();
        job
    };

    // Case 1: queued force-update behind an installing worker that fails initial install
    // (advance_registration_job_queue_locked validation rejection).
    {
        let service = new_service_worker_runtime_service();
        let first_version_id = ServiceWorkerVersionId(1);
        let scope_url = url("https://example.test/app/");
        let script_url = url("https://example.test/app/worker.js");
        let mut register_queue =
            crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
        insert_starting_version_with_register_job(
            &service,
            registration_id,
            first_version_id,
            script_url.clone(),
            scope_url.clone(),
            request_id_for_test(100),
            register_queue.sender(),
        );
        let (waiter_tx, mut waiter_rx) = tokio::sync::oneshot::channel();
        service
            .inner
            .state
            .lock()
            .insert_force_update_page_load_waiter(1, waiter_tx);
        service
            .start_queued_register_job(make_force_update_job(&service, script_url, scope_url, 1));
        assert!(matches!(
            waiter_rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));

        let first_run = exact_version_run(&service, first_version_id);
        service.finish_worker_start_failed(
            first_version_id,
            first_run,
            ServiceWorkerVersionStartFailure::ScriptLoad {
                message: "initial load failed".to_owned(),
            },
        );
        assert!(pop_register_completion(&mut register_queue).result.is_err());
        assert_eq!(
            waiter_rx.try_recv(),
            Ok(()),
            "force-update waiter must settle when queued update fails validation"
        );
        assert!(
            service
                .inner
                .state
                .lock()
                .pending_force_update_page_load_waiters
                .is_empty()
        );
        service.terminate_all_for_context_shutdown();
    }

    // Case 2: queued force-update behind a queued unregister with a live controlled client.
    {
        let service = new_service_worker_runtime_service();
        let first_version_id = ServiceWorkerVersionId(1);
        let scope_url = url("https://example.test/app/");
        let script_url = url("https://example.test/app/worker.js");
        let mut register_queue =
            crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
        let mut unregister_queue =
            crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
        insert_starting_version_with_register_job(
            &service,
            registration_id,
            first_version_id,
            script_url.clone(),
            scope_url.clone(),
            request_id_for_test(110),
            register_queue.sender(),
        );
        service
            .inner
            .state
            .lock()
            .registrations
            .get_mut(&registration_id)
            .expect("registration should exist")
            .controlled_client_ids
            .insert(ServiceWorkerClientId(99));

        assert_eq!(
            service.start_unregistration(
                &scope_url,
                request_id_for_test(111),
                1,
                unregister_queue.sender()
            ),
            ServiceWorkerUnregisterStart::Queued
        );
        let (waiter_tx, mut waiter_rx) = tokio::sync::oneshot::channel();
        service
            .inner
            .state
            .lock()
            .insert_force_update_page_load_waiter(2, waiter_tx);
        service.start_queued_register_job(make_force_update_job(
            &service,
            script_url.clone(),
            scope_url,
            2,
        ));

        let first_run = exact_version_run(&service, first_version_id);
        service.finish_worker_start_completed(
            first_version_id,
            first_run.clone(),
            script_url.to_string(),
        );
        service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
            event_id: ServiceWorkerEventId(1),
            owner: test_run_owner(first_version_id, &first_run),
            kind: ServiceWorkerLifecycleEventKind::Install,
            result: Ok(()),
        });
        assert!(pop_register_completion(&mut register_queue).result.is_ok());
        assert_eq!(
            pop_unregister_completion(&mut unregister_queue).result,
            Ok(true)
        );
        assert_eq!(
            waiter_rx.try_recv(),
            Ok(()),
            "force-update waiter must settle when queued update is dropped behind unregister"
        );
        assert!(
            service
                .inner
                .state
                .lock()
                .pending_force_update_page_load_waiters
                .is_empty()
        );
        service.terminate_all_for_context_shutdown();
    }

    // Case 3: direct early rejections inside start_queued_register_job_locked:
    // (a) no registration exists for scope, (b) pending_unregistration,
    // (c) validate_and_refresh_update_job_locked failure (script URL changed).
    {
        let service = new_service_worker_runtime_service();
        let missing_scope = url("https://example.test/missing/");
        let missing_script = url("https://example.test/missing/worker.js");
        let (tx_missing, mut rx_missing) = tokio::sync::oneshot::channel();
        service
            .inner
            .state
            .lock()
            .insert_force_update_page_load_waiter(10, tx_missing);
        service.start_queued_register_job(make_force_update_job(
            &service,
            missing_script,
            missing_scope,
            10,
        ));
        assert_eq!(
            rx_missing.try_recv(),
            Ok(()),
            "force-update waiter must settle when registration does not exist"
        );

        let version_id = ServiceWorkerVersionId(1);
        let scope_url = url("https://example.test/app/");
        let active_script = url("https://example.test/app/worker-v2.js");
        let stale_script = url("https://example.test/app/worker-v1.js");
        insert_registered_version(
            &service,
            registration_id,
            version_id,
            active_script.clone(),
            scope_url.clone(),
            [],
        );

        let (tx_mismatch, mut rx_mismatch) = tokio::sync::oneshot::channel();
        service
            .inner
            .state
            .lock()
            .insert_force_update_page_load_waiter(11, tx_mismatch);
        service.start_queued_register_job(make_force_update_job(
            &service,
            stale_script,
            scope_url.clone(),
            11,
        ));
        assert_eq!(
            rx_mismatch.try_recv(),
            Ok(()),
            "force-update waiter must settle when immediate update validation rejects"
        );

        service
            .inner
            .state
            .lock()
            .registrations
            .get_mut(&registration_id)
            .expect("registration should exist")
            .pending_unregistration = true;
        let (tx_unreg, mut rx_unreg) = tokio::sync::oneshot::channel();
        service
            .inner
            .state
            .lock()
            .insert_force_update_page_load_waiter(12, tx_unreg);
        service.start_queued_register_job(make_force_update_job(
            &service,
            active_script,
            scope_url,
            12,
        ));
        assert_eq!(
            rx_unreg.try_recv(),
            Ok(()),
            "force-update waiter must settle when registration is pending unregistration"
        );
        assert!(
            service
                .inner
                .state
                .lock()
                .pending_force_update_page_load_waiters
                .is_empty()
        );
        service.terminate_all_for_context_shutdown();
    }

    // Case 4: coalescing a second force-update onto an in-flight pending_main_script_update_checks
    // must bind its waiter to the precreated version so both waiters settle on completion.
    {
        let service = new_service_worker_runtime_service();
        let active_version_id = ServiceWorkerVersionId(1);
        let scope_url = url("https://example.test/app/");
        let script_url = url("https://example.test/app/worker.js");
        insert_registered_version(
            &service,
            registration_id,
            active_version_id,
            script_url.clone(),
            scope_url.clone(),
            [],
        );
        {
            let mut state = service.inner.state.lock();
            state
                .versions
                .get_mut(&active_version_id)
                .expect("active version should exist")
                .main_script_resource = Some(test_script_resource(&script_url));
        }

        let (tx1, mut rx1) = tokio::sync::oneshot::channel();
        let (tx2, mut rx2) = tokio::sync::oneshot::channel();
        {
            let mut state = service.inner.state.lock();
            state.insert_force_update_page_load_waiter(20, tx1);
            state.insert_force_update_page_load_waiter(21, tx2);
            let first = make_force_update_job(&service, script_url.clone(), scope_url.clone(), 20);
            assert!(
                service
                    .start_main_script_update_check_locked(&mut state, registration_id, first)
                    .is_some()
            );
            let second = make_force_update_job(&service, script_url.clone(), scope_url, 21);
            let _ = service.start_queued_register_job_locked(&mut state, second);
        }

        service.finish_main_script_update_check_completed(
            registration_id,
            Err(ServiceWorkerScriptUpdateCheckFailure::script_load(
                "simulated fetch failure".to_owned(),
            )),
        );
        assert_eq!(
            rx1.try_recv(),
            Ok(()),
            "first force-update waiter should settle"
        );
        assert_eq!(
            rx2.try_recv(),
            Ok(()),
            "coalesced force-update waiter must also settle"
        );
        assert!(
            service
                .inner
                .state
                .lock()
                .pending_force_update_page_load_waiters
                .is_empty()
        );
        service.terminate_all_for_context_shutdown();
    }

    // Case 5: end-to-end DevTools force-update-on-page-load entry point settles its waiter
    // when the queued update is rejected after initial install fails.
    #[cfg(feature = "devtools")]
    {
        let service = new_service_worker_runtime_service();
        let first_version_id = ServiceWorkerVersionId(1);
        let scope_url = url("https://example.test/devtools-force/");
        let script_url = url("https://example.test/devtools-force/worker.js");
        let mut register_queue =
            crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
        insert_starting_version_with_register_job(
            &service,
            registration_id,
            first_version_id,
            script_url,
            scope_url.clone(),
            request_id_for_test(120),
            register_queue.sender(),
        );
        service.set_force_update_on_page_load_for_devtools(true);
        let (started, waiter_rx) = service.devtools_force_update_registration_for_page_load(
            &scope_url,
            service.browser_context_runtime(),
        );
        assert!(started);
        let mut waiter_rx = waiter_rx.expect("devtools force-update should return a waiter");
        let first_run = exact_version_run(&service, first_version_id);
        service.finish_worker_start_failed(
            first_version_id,
            first_run,
            ServiceWorkerVersionStartFailure::ScriptLoad {
                message: "initial load failed".to_owned(),
            },
        );
        assert!(pop_register_completion(&mut register_queue).result.is_err());
        assert_eq!(
            waiter_rx.try_recv(),
            Ok(()),
            "devtools_force_update_registration_for_page_load waiter must settle on early rejection"
        );
        assert!(
            service
                .inner
                .state
                .lock()
                .pending_force_update_page_load_waiters
                .is_empty()
        );
        service.terminate_all_for_context_shutdown();
    }
}

#[test]
fn update_and_register_jobs_do_not_coalesce_across_queued_unregister() {
    // Subtest A: in-flight Update check -> queued Unregister -> second Update must queue
    // behind Unregister rather than coalescing onto the in-flight Update check.
    {
        let service = new_service_worker_runtime_service();
        let registration_id = ServiceWorkerRegistrationId(1);
        let active_version_id = ServiceWorkerVersionId(1);
        let scope_url = url("https://example.test/app/");
        let script_url = url("https://example.test/app/worker.js");
        let document_url = url("https://example.test/app/page.html");
        let storage_key =
            ServiceWorkerRegistrationKey::first_party_storage_key_for_url(&document_url);
        let mut first_update_queue =
            crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
        let mut unregister_queue =
            crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
        let mut second_update_queue =
            crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

        insert_registered_version(
            &service,
            registration_id,
            active_version_id,
            script_url.clone(),
            scope_url.clone(),
            [],
        );
        {
            let mut state = service.inner.state.lock();
            state
                .versions
                .get_mut(&active_version_id)
                .expect("active version should exist")
                .main_script_resource = Some(test_script_resource(&script_url));
            let mut first_update_job =
                test_queued_register_job(&service, script_url.clone(), scope_url.clone());
            first_update_job.job_kind = ServiceWorkerRegistrationJobKind::Update(registration_id);
            first_update_job.callbacks = vec![ServiceWorkerRegisterJob::window(
                request_id_for_test(200),
                crate::window_document_identity::WindowDocumentOwner::for_test(1),
                first_update_queue.sender(),
                None,
            )];
            assert!(
                service
                    .start_main_script_update_check_locked(
                        &mut state,
                        registration_id,
                        first_update_job,
                    )
                    .is_some()
            );
        }

        assert_eq!(
            service.start_unregistration(
                &scope_url,
                request_id_for_test(201),
                1,
                unregister_queue.sender()
            ),
            ServiceWorkerUnregisterStart::Queued
        );
        service.start_update_registration_with_storage_key(
            registration_id,
            scope_url,
            document_url,
            storage_key,
            test_request_client(&service),
            WorkerNetworkPolicy::default(),
            service.browser_context_runtime(),
            None,
            None,
            None,
            None,
            request_id_for_test(202),
            crate::window_document_identity::WindowDocumentOwner::for_test(1),
            second_update_queue.sender(),
        );

        let diagnostics = service.diagnostics_snapshot();
        assert_eq!(diagnostics.pending_main_script_update_check_count, 1);
        assert_eq!(diagnostics.queued_unregistration_job_count, 1);
        assert_eq!(
            diagnostics.queued_register_job_count, 1,
            "second update must enqueue behind the queued unregister instead of coalescing"
        );

        service.finish_main_script_update_check_completed(
            registration_id,
            Ok(ServiceWorkerScriptUpdateCheckResult {
                main_script: test_loaded_script(&script_url, "self.onfetch = null;"),
                change: ServiceWorkerScriptUpdateCheckChange::Identical,
            }),
        );

        let first_completion = pop_register_completion(&mut first_update_queue);
        assert_eq!(first_completion.request_id, request_id_for_test(200));
        assert!(first_completion.result.is_ok());

        let unregister_completion = pop_unregister_completion(&mut unregister_queue);
        assert_eq!(unregister_completion.request_id, request_id_for_test(201));
        assert_eq!(unregister_completion.result, Ok(true));

        let second_completion = pop_register_completion(&mut second_update_queue);
        assert_eq!(second_completion.request_id, request_id_for_test(202));
        assert_eq!(
            second_completion
                .result
                .expect_err("second update after queued unregister must reject")
                .kind,
            crate::service_worker_runtime::ServiceWorkerRegistrationErrorKind::Type
        );
        assert!(
            !service
                .inner
                .state
                .lock()
                .registrations
                .contains_key(&registration_id)
        );
        service.terminate_all_for_context_shutdown();
    }

    // Subtest B: a matching Register queued after Unregister creates a new
    // registration if the old one was cleared. An Update for the old ID still rejects.
    {
        let service = new_service_worker_runtime_service();
        let registration_id = ServiceWorkerRegistrationId(1);
        let first_version_id = ServiceWorkerVersionId(1);
        let scope_url = url("https://example.test/app/");
        let script_url = url("https://example.test/app/worker.js");
        let document_url = url("https://example.test/app/page.html");
        let mut first_register_queue =
            crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
        let mut unregister_queue =
            crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
        let mut second_register_queue =
            crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
        let mut update_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

        insert_starting_version_with_register_job(
            &service,
            registration_id,
            first_version_id,
            script_url.clone(),
            scope_url.clone(),
            request_id_for_test(210),
            first_register_queue.sender(),
        );
        assert_eq!(
            service.start_unregistration(
                &scope_url,
                request_id_for_test(211),
                1,
                unregister_queue.sender()
            ),
            ServiceWorkerUnregisterStart::Queued
        );
        service.start_registration(
            script_url.clone(),
            scope_url.clone(),
            document_url.clone(),
            WorkerScriptKind::Classic,
            test_request_client(&service),
            WorkerNetworkPolicy::default(),
            service.browser_context_runtime(),
            None,
            None,
            None,
            ServiceWorkerUpdateViaCache::Imports,
            request_id_for_test(212),
            1,
            second_register_queue.sender(),
        );

        let diagnostics = service.diagnostics_snapshot();
        assert_eq!(diagnostics.queued_unregistration_job_count, 1);
        assert_eq!(
            diagnostics.queued_register_job_count, 1,
            "register behind queued unregister must not coalesce onto the installing version"
        );
        assert!(!second_register_queue.has_ready_task());
        service.start_update_registration_with_storage_key(
            registration_id,
            scope_url,
            document_url.clone(),
            ServiceWorkerRegistrationKey::first_party_storage_key_for_url(&document_url),
            test_request_client(&service),
            WorkerNetworkPolicy::default(),
            service.browser_context_runtime(),
            None,
            None,
            None,
            None,
            request_id_for_test(213),
            crate::window_document_identity::WindowDocumentOwner::for_test(1),
            update_queue.sender(),
        );
        assert!(!update_queue.has_ready_task());

        let first_run = exact_version_run(&service, first_version_id);
        service.finish_worker_start_completed(
            first_version_id,
            first_run.clone(),
            script_url.to_string(),
        );
        service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
            event_id: ServiceWorkerEventId(1),
            owner: test_run_owner(first_version_id, &first_run),
            kind: ServiceWorkerLifecycleEventKind::Install,
            result: Ok(()),
        });
        assert!(
            pop_register_completion(&mut first_register_queue)
                .result
                .is_ok()
        );
        assert_eq!(
            pop_unregister_completion(&mut unregister_queue).result,
            Ok(true)
        );
        assert!(
            !second_register_queue.has_ready_task(),
            "second register must not coalesce onto v1 and instead start a fresh install after unregister"
        );

        let replacement = service
            .matching_registration_for_client(&document_url)
            .expect("second register should start a fresh installation after unregister");
        assert_ne!(replacement.registration_id(), registration_id);
        let new_version_id = replacement
            .installing()
            .expect("second register should create a new installing version after unregister")
            .version_id();
        let new_run = exact_version_run(&service, new_version_id);
        assert_ne!(
            new_run, first_run,
            "second register must launch a fresh worker run after unregister clears v1"
        );
        assert!(replacement.waiting().is_none());
        assert!(replacement.active().is_none());

        service.finish_worker_start_completed(
            new_version_id,
            new_run.clone(),
            script_url.to_string(),
        );
        service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
            event_id: ServiceWorkerEventId(2),
            owner: test_run_owner(new_version_id, &new_run),
            kind: ServiceWorkerLifecycleEventKind::Install,
            result: Ok(()),
        });
        assert!(
            pop_register_completion(&mut second_register_queue)
                .result
                .is_ok()
        );
        assert_eq!(
            pop_register_completion(&mut update_queue)
                .result
                .expect_err("queued update must reject after its registration is cleared")
                .kind,
            crate::service_worker_runtime::ServiceWorkerRegistrationErrorKind::Type
        );

        service.terminate_all_for_context_shutdown();
    }
}

#[test]
fn worker_self_update_accepts_restarting_installed_worker_during_starting_and_rejects_invalid_states()
 {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let script_url = url("https://example.test/app/worker.js");
    insert_registered_version(
        &service,
        registration_id,
        version_id,
        script_url.clone(),
        scope_url.clone(),
        [],
    );

    let run = RendererServiceWorkerRunIdentity::fresh();
    let (worker_tx, mut worker_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_parent_tx, parent_rx) = tokio::sync::mpsc::unbounded_channel();
    let handle = crate::worker::WorkerHandle::new(
        worker_tx,
        parent_rx,
        std::thread::spawn(|| {}),
        Arc::new(parking_lot::Mutex::new(None)),
    );
    let host = new_running_test_host_with_handle(version_id, &run, handle);
    let initial_resource = test_script_resource(&script_url);
    let initial_sha = initial_resource.metadata.body_sha256.clone();
    {
        let mut state = service.inner.state.lock();
        let version = state
            .versions
            .get_mut(&version_id)
            .expect("active version should exist");
        version.run = run.clone();
        version.main_script_resource = Some(initial_resource);
        version.running_state = ServiceWorkerVersionRunningState::Starting { host: host.clone() };
    }

    // Negative control 1: stale run rejects cleanly without starting an update check.
    let stale_run = RendererServiceWorkerRunIdentity::fresh();
    service.finish_registration_update_requested(
        ServiceWorkerRegistrationUpdate {
            registration_id,
            version_id,
            request_id: request_id_for_test(300),
        },
        stale_run,
        host.clone(),
    );
    match worker_rx.try_recv() {
        Ok(crate::worker::WorkerMessage::ServiceWorkerRegistrationUpdateResult(result)) => {
            assert_eq!(result.request_id, request_id_for_test(300));
            assert!(
                result
                    .result
                    .expect_err("stale run must reject")
                    .message
                    .contains("stale")
            );
        }
        other => panic!("expected stale rejection, got {other:?}"),
    }
    assert_eq!(
        service
            .diagnostics_snapshot()
            .pending_main_script_update_check_count,
        0
    );

    // Positive path: already-installed (Activated) worker in Starting with a live host
    // starts an update check cleanly.
    service.finish_registration_update_requested(
        ServiceWorkerRegistrationUpdate {
            registration_id,
            version_id,
            request_id: request_id_for_test(301),
        },
        run.clone(),
        host.clone(),
    );
    assert_eq!(
        service
            .diagnostics_snapshot()
            .pending_main_script_update_check_count,
        1,
        "self.registration.update() during Starting of an already-installed worker must start update check"
    );
    assert!(
        worker_rx.try_recv().is_err(),
        "update result should wait for the update check rather than rejecting immediately"
    );

    // Completing restart with a different loaded script resource must not overwrite the
    // already-installed version's stored main_script_resource or make the in-flight check stale.
    let mut different_resource = test_script_resource(&script_url);
    different_resource.metadata.body_sha256 = "different-restart-body-sha256".to_owned();
    service.finish_worker_start_completed_with_script_resource(
        version_id,
        run.clone(),
        script_url.to_string(),
        Some(different_resource),
        ServiceWorkerFetchHandlerType::NotSkippable,
    );
    assert_eq!(
        service
            .inner
            .state
            .lock()
            .versions
            .get(&version_id)
            .and_then(|version| version.main_script_resource.as_ref())
            .map(|resource| resource.metadata.body_sha256.as_str()),
        Some(initial_sha.as_str())
    );

    service.finish_main_script_update_check_completed(
        registration_id,
        Ok(ServiceWorkerScriptUpdateCheckResult {
            main_script: test_loaded_script(&script_url, "self.onfetch = null;"),
            change: ServiceWorkerScriptUpdateCheckChange::Identical,
        }),
    );
    match worker_rx.try_recv() {
        Ok(crate::worker::WorkerMessage::ServiceWorkerRegistrationUpdateResult(result)) => {
            assert_eq!(result.request_id, request_id_for_test(301));
            assert!(
                result.result.is_ok(),
                "update check started during Starting must resolve cleanly, got {:?}",
                result.result
            );
        }
        other => panic!("expected ok update result, got {other:?}"),
    }

    // Negative control 2: Starting with a host that is still Loading (not ready yet) rejects.
    {
        let mut state = service.inner.state.lock();
        let version = state
            .versions
            .get_mut(&version_id)
            .expect("active version should exist");
        version.running_state = ServiceWorkerVersionRunningState::Starting {
            host: new_loading_test_host(version_id, &run),
        };
    }
    service.finish_registration_update_requested(
        ServiceWorkerRegistrationUpdate {
            registration_id,
            version_id,
            request_id: request_id_for_test(302),
        },
        run.clone(),
        host.clone(),
    );
    match worker_rx.try_recv() {
        Ok(crate::worker::WorkerMessage::ServiceWorkerRegistrationUpdateResult(result)) => {
            assert_eq!(result.request_id, request_id_for_test(302));
            assert!(
                result
                    .result
                    .expect_err("loading Starting host must reject")
                    .message
                    .contains("not running")
            );
        }
        other => panic!("expected not-running rejection, got {other:?}"),
    }

    // Negative control 3: Stopped version rejects.
    {
        let mut state = service.inner.state.lock();
        state
            .versions
            .get_mut(&version_id)
            .expect("active version should exist")
            .running_state = ServiceWorkerVersionRunningState::Stopped;
    }
    service.finish_registration_update_requested(
        ServiceWorkerRegistrationUpdate {
            registration_id,
            version_id,
            request_id: request_id_for_test(303),
        },
        run.clone(),
        host.clone(),
    );
    match worker_rx.try_recv() {
        Ok(crate::worker::WorkerMessage::ServiceWorkerRegistrationUpdateResult(result)) => {
            assert_eq!(result.request_id, request_id_for_test(303));
            assert!(
                result
                    .result
                    .expect_err("stopped version must reject")
                    .message
                    .contains("not running")
            );
        }
        other => panic!("expected stopped rejection, got {other:?}"),
    }

    // Negative control 4: an installing version rejects with InvalidStateError.
    {
        let mut state = service.inner.state.lock();
        let version = state
            .versions
            .get_mut(&version_id)
            .expect("version should exist");
        version.lifecycle_state = ServiceWorkerVersionLifecycleState::Installing;
        version.running_state = ServiceWorkerVersionRunningState::Starting { host: host.clone() };
    }
    service.finish_registration_update_requested(
        ServiceWorkerRegistrationUpdate {
            registration_id,
            version_id,
            request_id: request_id_for_test(304),
        },
        run,
        host,
    );
    match worker_rx.try_recv() {
        Ok(crate::worker::WorkerMessage::ServiceWorkerRegistrationUpdateResult(result)) => {
            assert_eq!(result.request_id, request_id_for_test(304));
            let error = result.result.expect_err("installing version must reject");
            assert_eq!(
                error.kind,
                crate::service_worker_runtime::ServiceWorkerRegistrationErrorKind::InvalidState
            );
            assert!(error.message.contains("installing"));
        }
        other => panic!("expected installing rejection, got {other:?}"),
    }
    assert_eq!(
        service
            .diagnostics_snapshot()
            .pending_main_script_update_check_count,
        0
    );

    service.terminate_all_for_context_shutdown();
}
