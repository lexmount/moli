use super::*;
use crate::service_worker_request_ids::request_id_for_test;

#[test]
fn skip_waiting_request_requires_current_run_and_accepts_starting_installers() {
    for starting in [true, false] {
        let service = new_service_worker_runtime_service();
        let registration_id = ServiceWorkerRegistrationId(1);
        let version_id = ServiceWorkerVersionId(1);
        insert_inactive_registration(
            &service,
            registration_id,
            version_id,
            url("https://example.test/app/worker.js"),
            url("https://example.test/app/"),
        );
        let owner = {
            let mut state = service.inner.state.lock();
            let version = state.versions.get_mut(&version_id).unwrap();
            let owner = version.run_owner();
            let host = new_running_test_host(version_id, owner.run_identity());
            version.running_state = if starting {
                ServiceWorkerVersionRunningState::Starting { host }
            } else {
                ServiceWorkerVersionRunningState::Running { host }
            };
            owner
        };
        service.finish_worker_skip_waiting_requested(
            registration_id,
            ServiceWorkerRunOwner::fresh(version_id),
            request_id_for_test(1),
        );
        assert!(!service.inner.state.lock().versions[&version_id].skip_waiting_requested);
        service.finish_worker_skip_waiting_requested(
            ServiceWorkerRegistrationId(2),
            owner.clone(),
            request_id_for_test(2),
        );
        assert!(!service.inner.state.lock().versions[&version_id].skip_waiting_requested);
        let running = {
            let mut state = service.inner.state.lock();
            std::mem::replace(
                &mut state.versions.get_mut(&version_id).unwrap().running_state,
                ServiceWorkerVersionRunningState::Stopped,
            )
        };
        service.finish_worker_skip_waiting_requested(
            registration_id,
            owner.clone(),
            request_id_for_test(3),
        );
        assert!(!service.inner.state.lock().versions[&version_id].skip_waiting_requested);
        service
            .inner
            .state
            .lock()
            .versions
            .get_mut(&version_id)
            .unwrap()
            .running_state = running;
        service.finish_worker_skip_waiting_requested(
            registration_id,
            owner,
            request_id_for_test(4),
        );
        let state = service.inner.state.lock();
        assert!(state.versions[&version_id].skip_waiting_requested);
        assert_eq!(
            state.versions[&version_id].lifecycle_state,
            ServiceWorkerVersionLifecycleState::Installing
        );
        assert_eq!(
            state.registrations[&registration_id].installing_version_id,
            Some(version_id)
        );
        assert_eq!(
            state.registrations[&registration_id].waiting_version_id,
            None
        );
    }
}

fn prepare_waiting_worker_replacement(
    service: &ServiceWorkerRuntimeServiceOwner,
) -> (
    SharedRendererServiceWorkerHost,
    crate::page_task_queue::RendererPageServiceWorkerTestHarness,
) {
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_id = ServiceWorkerVersionId(1);
    let waiting_id = ServiceWorkerVersionId(2);
    let installing_id = ServiceWorkerVersionId(3);
    let scope = url("https://example.test/app/");
    insert_registered_version(
        service,
        registration_id,
        active_id,
        scope.join("active.js").unwrap(),
        scope.clone(),
        [scope.join("client.html").unwrap()],
    );
    let mut register_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    insert_starting_version_with_register_job(
        service,
        registration_id,
        waiting_id,
        scope.join("waiting.js").unwrap(),
        scope.clone(),
        request_id_for_test(2),
        register_queue.sender(),
    );
    let waiting_run = exact_version_run(service, waiting_id);
    let waiting_host = new_running_test_host(waiting_id, &waiting_run);
    {
        let mut state = service.inner.state.lock();
        let registration = state.registrations.get_mut(&registration_id).unwrap();
        registration.installing_version_id = None;
        registration.waiting_version_id = Some(waiting_id);
        registration.pending_register_jobs.remove(&waiting_id);
        let waiting = state.versions.get_mut(&waiting_id).unwrap();
        waiting.lifecycle_state = ServiceWorkerVersionLifecycleState::Installed;
        waiting.running_state = ServiceWorkerVersionRunningState::Running {
            host: waiting_host.clone(),
        };
        state.record_target_created(
            registration_id,
            waiting_id,
            scope.join("waiting.js").unwrap(),
            scope.clone(),
        );
    }
    insert_starting_version_with_register_job(
        service,
        registration_id,
        installing_id,
        scope.join("replacement.js").unwrap(),
        scope.clone(),
        request_id_for_test(3),
        register_queue.sender(),
    );
    {
        let mut state = service.inner.state.lock();
        let installing = state.versions.get_mut(&installing_id).unwrap();
        installing.running_state = ServiceWorkerVersionRunningState::Running {
            host: new_running_test_host(installing_id, &installing.run),
        };
        installing.in_flight_event_count = 1;
        installing.main_script_resource = Some(test_script_resource(&installing.script_url));
    }
    service.take_target_output_events_for_test();
    assert!(!register_queue.has_ready_task());
    (waiting_host, register_queue)
}

#[test]
fn installed_replacement_retires_previous_waiting_worker_before_publishing_new_waiting() {
    let service = new_service_worker_runtime_service();
    let (waiting_host, mut register_queue) = prepare_waiting_worker_replacement(&service);
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_id = ServiceWorkerVersionId(1);
    let waiting_id = ServiceWorkerVersionId(2);
    let installing_id = ServiceWorkerVersionId(3);
    let scope = url("https://example.test/app/");
    let mut lifecycle_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let observer = service.register_client(
        scope.join("observer.html").unwrap(),
        1,
        lifecycle_queue.sender(),
    );
    let observed = {
        let mut state = service.inner.state.lock();
        let window = state.window_subscription_for_client(observer).unwrap();
        let snapshot = Arc::new(service_worker_registration_snapshot(
            &state,
            &state.registrations[&registration_id],
        ));
        state.export_registration(snapshot, Some(&window))
    };
    let installing_run = exact_version_run(&service, installing_id);

    finish_persisted_lifecycle(
        &service,
        ServiceWorkerLifecycleCompletion {
            event_id: ServiceWorkerEventId(3),
            owner: test_run_owner(installing_id, &installing_run),
            kind: ServiceWorkerLifecycleEventKind::Install,
            result: Ok(()),
        },
    );

    assert!(pop_register_completion(&mut register_queue).result.is_ok());
    let Some(crate::page_task_queue::RendererServiceWorkerInternalTask::Lifecycle(retired)) =
        lifecycle_queue.pop_internal()
    else {
        panic!("old waiting worker must receive its redundant statechange");
    };
    assert!(matches!(
        retired.change.events.as_slice(),
        [ServiceWorkerLifecycleClientEvent::WorkerStateChanged(change)]
            if change.version_id == waiting_id
                && change.state == ServiceWorkerVersionLifecycleState::Redundant
                && change.observes(observed.waiting.as_ref().unwrap())
    ));
    assert!(retired.change.attributes.is_none());
    assert_eq!(
        observed.snapshot.waiting().unwrap().version_id(),
        waiting_id
    );
    assert_eq!(
        observed.snapshot.installing().unwrap().version_id(),
        installing_id
    );
    let Some(crate::page_task_queue::RendererServiceWorkerInternalTask::Lifecycle(installed)) =
        lifecycle_queue.pop_internal()
    else {
        panic!("new waiting worker must receive its installed statechange");
    };
    assert!(matches!(
        installed.change.events.as_slice(),
        [ServiceWorkerLifecycleClientEvent::WorkerStateChanged(change)]
            if change.version_id == installing_id
                && change.state == ServiceWorkerVersionLifecycleState::Installed
                && change.observes(observed.installing.as_ref().unwrap())
    ));
    let snapshot = installed.change.attributes.unwrap().snapshot;
    assert!(snapshot.installing().is_none());
    assert_eq!(snapshot.waiting().unwrap().version_id(), installing_id);
    assert!(!lifecycle_queue.has_ready_task());
    assert!(!waiting_host.has_running_worker());
    assert!(service.take_target_output_events_for_test().iter().any(|event| matches!(
        event,
        crate::runtime::RendererServiceWorkerTargetEvent::Destroyed { version_id, active_run: Some(run) }
            if *version_id == waiting_id.as_u64() && *run == waiting_host.run_identity()
    )));
    let state = service.inner.state.lock();
    assert!(!state.versions.contains_key(&waiting_id));
    assert_eq!(
        state.registrations[&registration_id].active_version_id,
        Some(active_id)
    );
    assert_eq!(
        state.registrations[&registration_id].waiting_version_id,
        Some(installing_id)
    );
    assert_eq!(
        state.versions[&active_id].lifecycle_state,
        ServiceWorkerVersionLifecycleState::Activated
    );
    assert_eq!(
        state.versions[&installing_id].lifecycle_state,
        ServiceWorkerVersionLifecycleState::Installed
    );
}

#[test]
fn failed_replacement_install_keeps_previous_waiting_worker_running() {
    for storage_failure in [false, true] {
        let service = new_service_worker_runtime_service();
        let (waiting_host, mut register_queue) = prepare_waiting_worker_replacement(&service);
        let registration_id = ServiceWorkerRegistrationId(1);
        let waiting_id = ServiceWorkerVersionId(2);
        let installing_id = ServiceWorkerVersionId(3);
        let installing_run = exact_version_run(&service, installing_id);

        if storage_failure {
            service.inner.resource_store.fail_next_persist_for_test();
        }

        let completion = ServiceWorkerLifecycleCompletion {
            event_id: ServiceWorkerEventId(3),
            owner: test_run_owner(installing_id, &installing_run),
            kind: ServiceWorkerLifecycleEventKind::Install,
            result: if storage_failure {
                Ok(())
            } else {
                Err("install rejected".to_owned())
            },
        };
        if storage_failure {
            finish_persisted_lifecycle(&service, completion);
        } else {
            service.finish_lifecycle_event_completed(completion);
        }

        assert!(pop_register_completion(&mut register_queue).result.is_err());
        assert!(waiting_host.has_running_worker());
        assert!(
            !service
                .take_target_output_events_for_test()
                .iter()
                .any(|event| matches!(
                    event,
                    crate::runtime::RendererServiceWorkerTargetEvent::Destroyed { version_id, .. }
                        if *version_id == waiting_id.as_u64()
                ))
        );
        let state = service.inner.state.lock();
        assert_eq!(
            state.registrations[&registration_id].waiting_version_id,
            Some(waiting_id)
        );
        assert_eq!(
            state.versions[&waiting_id].lifecycle_state,
            ServiceWorkerVersionLifecycleState::Installed
        );
        assert!(!state.versions.contains_key(&installing_id));
    }
}

#[test]
fn unregister_queues_behind_installing_registration_job() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let script_url = url("https://example.test/app/worker-v1.js");
    let mut completion_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    insert_starting_version_with_register_job(
        &service,
        registration_id,
        version_id,
        script_url.clone(),
        scope_url.clone(),
        request_id_for_test(11),
        completion_queue.sender(),
    );

    assert!(service.mark_registration_unregistered(&scope_url));
    assert!(!service.mark_registration_unregistered(&scope_url));

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.pending_unregistration_count, 0);
    assert_eq!(diagnostics.queued_unregistration_job_count, 1);
    assert_eq!(
        service
            .matching_registration_for_client(&url("https://example.test/app/page.html"))
            .expect("installing registration should remain visible before queued unregister")
            .installing()
            .expect("installing worker should remain current")
            .script_url(),
        &script_url
    );

    let run = exact_version_run(&service, version_id);
    service.finish_worker_start_completed(version_id, run.clone(), script_url.to_string());
    assert!(!completion_queue.has_ready_task());
    assert_eq!(
        service
            .diagnostics_snapshot()
            .queued_unregistration_job_count,
        1
    );

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(version_id, &run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });

    let completion = pop_register_completion(&mut completion_queue);
    assert_eq!(completion.request_id, request_id_for_test(11));
    assert!(completion.result.is_ok());
    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 0);
    assert_eq!(diagnostics.version_count, 0);
    assert_eq!(diagnostics.pending_unregistration_count, 0);
    assert_eq!(diagnostics.queued_unregistration_job_count, 0);
    assert_eq!(
        service.matching_registration_for_client(&url("https://example.test/app/page.html")),
        None
    );
}
#[test]
fn start_registration_queues_same_scope_job_while_installing() {
    let service = new_service_worker_runtime_service();
    let browser_context_runtime = service.browser_context_runtime();
    let document_url = url("https://example.test/app/page.html");
    let mut first_completion_queue =
        crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut second_completion_queue =
        crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    service.start_registration(
        url("https://example.test/app/worker-v1.js"),
        url("https://example.test/app/"),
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
        url("https://example.test/app/worker-v2.js"),
        url("https://example.test/app/"),
        document_url,
        WorkerScriptKind::Module,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        browser_context_runtime,
        None,
        None,
        None,
        ServiceWorkerUpdateViaCache::Imports,
        request_id_for_test(2),
        1,
        second_completion_queue.sender(),
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 1);
    assert_eq!(diagnostics.version_count, 1);
    assert_eq!(diagnostics.queued_register_job_count, 1);
    assert!(!first_completion_queue.has_ready_task());
    assert!(!second_completion_queue.has_ready_task());
    assert_eq!(
        service
            .matching_registration_for_client(&url("https://example.test/app/client.html"))
            .expect("registration should exist")
            .installing()
            .expect("first registration version should keep installing")
            .script_url(),
        &url("https://example.test/app/worker-v1.js")
    );

    service.terminate_all_for_context_shutdown();
}
#[test]
fn start_registration_coalesces_same_installing_register_callbacks() {
    let service = new_service_worker_runtime_service();
    let browser_context_runtime = service.browser_context_runtime();
    let document_url = url("https://example.test/app/page.html");
    let script_url = url("https://example.test/app/worker.js");
    let scope_url = url("https://example.test/app/");
    let mut first_completion_queue =
        crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut second_completion_queue =
        crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

    service.start_registration(
        script_url.clone(),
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
        script_url.clone(),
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
        request_id_for_test(2),
        1,
        second_completion_queue.sender(),
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 1);
    assert_eq!(diagnostics.version_count, 1);
    assert_eq!(diagnostics.queued_register_job_count, 0);
    assert!(!first_completion_queue.has_ready_task());
    assert!(!second_completion_queue.has_ready_task());

    let version_id = ServiceWorkerVersionId(1);
    let run = exact_version_run(&service, version_id);
    service.finish_worker_start_completed(version_id, run.clone(), script_url.to_string());

    assert!(!first_completion_queue.has_ready_task());
    assert!(!second_completion_queue.has_ready_task());
    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(version_id, &run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });

    assert!(first_completion_queue.has_ready_task());
    assert!(second_completion_queue.has_ready_task());
    service.terminate_all_for_context_shutdown();
}
#[test]
fn installing_register_coalesces_late_callback_until_install_completes() {
    let service = new_service_worker_runtime_service();
    let browser_context_runtime = service.browser_context_runtime();
    let document_url = url("https://example.test/app/page.html");
    let script_url = url("https://example.test/app/worker.js");
    let scope_url = url("https://example.test/app/");
    let mut first_completion_queue =
        crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut second_completion_queue =
        crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

    service.start_registration(
        script_url.clone(),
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
    let version_id = ServiceWorkerVersionId(1);
    let run = exact_version_run(&service, version_id);
    service.finish_worker_start_completed(version_id, run.clone(), script_url.to_string());
    assert!(!first_completion_queue.has_ready_task());

    service.start_registration(
        script_url,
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
        request_id_for_test(2),
        1,
        second_completion_queue.sender(),
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.version_count, 1);
    assert_eq!(diagnostics.queued_register_job_count, 0);
    assert!(!first_completion_queue.has_ready_task());
    assert!(!second_completion_queue.has_ready_task());

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(version_id, &run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });

    assert!(first_completion_queue.has_ready_task());
    assert!(second_completion_queue.has_ready_task());

    service.terminate_all_for_context_shutdown();
}
#[test]
fn register_job_waits_for_install_completion_when_install_event_is_not_dispatched() {
    let service = new_service_worker_runtime_service();
    let browser_context_runtime = service.browser_context_runtime();
    let document_url = url("https://example.test/app/page.html");
    let script_url = url("https://example.test/app/worker.js");
    let scope_url = url("https://example.test/app/");
    let mut completion_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

    service.start_registration(
        script_url.clone(),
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
        request_id_for_test(1),
        1,
        completion_queue.sender(),
    );
    let version_id = ServiceWorkerVersionId(1);
    let run = exact_version_run(&service, version_id);
    service.finish_worker_start_completed(version_id, run.clone(), script_url.to_string());

    assert!(!completion_queue.has_ready_task());
    {
        let state = service.inner.state.lock();
        let registration = state
            .registrations
            .get(&ServiceWorkerRegistrationId(1))
            .expect("registration should exist");
        let pending_job = registration
            .pending_register_jobs
            .get(&ServiceWorkerVersionId(1))
            .expect("register job should wait for install completion");
        assert_eq!(pending_job.phase(), ServiceWorkerRegisterJobPhase::Update);
    }

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(version_id, &run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });

    let completion = pop_register_completion(&mut completion_queue);
    assert_eq!(completion.request_id, request_id_for_test(1));
    let snapshot = completion
        .result
        .expect("register should resolve after install store succeeds");
    assert!(snapshot.installing().is_none());
    assert!(
        snapshot.waiting().is_some(),
        "installed worker should be visible as waiting"
    );
    {
        let state = service.inner.state.lock();
        let registration = state
            .registrations
            .get(&ServiceWorkerRegistrationId(1))
            .expect("registration should exist");
        assert!(
            !registration
                .pending_register_jobs
                .contains_key(&ServiceWorkerVersionId(1))
        );
    }
    service.terminate_all_for_context_shutdown();
}
#[test]
fn install_completion_starts_next_queued_register_job() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let first_version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let mut first_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let mut second_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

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
    service.finish_worker_start_completed(
        first_version_id,
        first_run.clone(),
        "https://example.test/app/worker-v1.js".to_owned(),
    );
    assert!(!first_queue.has_ready_task());
    assert!(!second_queue.has_ready_task());

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(first_version_id, &first_run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });

    assert!(first_queue.has_ready_task());
    assert!(!second_queue.has_ready_task());
    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.version_count, 2);
    assert_eq!(diagnostics.queued_register_job_count, 0);
    assert_eq!(diagnostics.starting_version_count, 1);
    let snapshot = snapshot_for_registration(&service, registration_id);
    assert_eq!(
        snapshot
            .installing()
            .expect("queued version should start installing")
            .script_url(),
        &url("https://example.test/app/worker-v2.js")
    );

    service.terminate_all_for_context_shutdown();
}
#[test]
fn start_registration_preserves_existing_active_version_for_same_scope() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_version_id = ServiceWorkerVersionId(1);
    let active_state = insert_registered_version(
        &service,
        registration_id,
        active_version_id,
        url("https://example.test/app/worker-v1.js"),
        url("https://example.test/app/"),
        [url("https://example.test/app/page.html")],
    );
    let browser_context_runtime = service.browser_context_runtime();
    let completion_tx = test_completion_sender();
    service.start_registration(
        url("https://example.test/app/worker-v2.js"),
        url("https://example.test/app/"),
        url("https://example.test/app/page.html"),
        WorkerScriptKind::Classic,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        browser_context_runtime,
        None,
        None,
        None,
        ServiceWorkerUpdateViaCache::Imports,
        request_id_for_test(1),
        1,
        completion_tx,
    );

    let snapshot = service
        .matching_registration_for_client(&url("https://example.test/app/page.html"))
        .expect("registration should exist");
    assert_eq!(snapshot.registration_id(), registration_id);
    assert_eq!(
        snapshot
            .active()
            .expect("existing active version should be preserved")
            .version_id(),
        active_version_id
    );
    assert_eq!(
        service.matching_controller_for_document(&url("https://example.test/app/page.html")),
        Some(active_state)
    );

    service.terminate_all_for_context_shutdown();
}
#[test]
fn same_options_active_register_resolves_without_new_version() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let script_url = url("https://example.test/app/worker.js");
    let document_url = url("https://example.test/app/page.html");
    let active_state = insert_registered_version(
        &service,
        registration_id,
        active_version_id,
        script_url.clone(),
        scope_url.clone(),
        [document_url.clone()],
    );
    let browser_context_runtime = service.browser_context_runtime();
    let mut completion_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

    service.start_registration(
        script_url.clone(),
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
        request_id_for_test(42),
        1,
        completion_queue.sender(),
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 1);
    assert_eq!(diagnostics.version_count, 1);
    assert_eq!(diagnostics.starting_version_count, 0);
    assert_eq!(diagnostics.queued_register_job_count, 0);

    let completion = pop_register_completion(&mut completion_queue);
    assert_eq!(completion.request_id, request_id_for_test(42));
    let snapshot = completion
        .result
        .expect("same-options register should resolve existing registration");
    assert_eq!(snapshot.registration_id(), registration_id);
    assert!(snapshot.installing().is_none());
    assert!(snapshot.waiting().is_none());
    assert_eq!(
        snapshot
            .active()
            .expect("active version should be visible")
            .version_id(),
        active_version_id
    );
    assert_eq!(
        service.matching_controller_for_document(&document_url),
        Some(active_state)
    );

    service.terminate_all_for_context_shutdown();
}
#[test]
fn different_update_via_cache_register_starts_new_version() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_version_id = ServiceWorkerVersionId(1);
    let scope_url = url("https://example.test/app/");
    let script_url = url("https://example.test/app/worker.js");
    let document_url = url("https://example.test/app/page.html");
    insert_registered_version(
        &service,
        registration_id,
        active_version_id,
        script_url.clone(),
        scope_url.clone(),
        [document_url.clone()],
    );
    let browser_context_runtime = service.browser_context_runtime();
    let mut completion_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

    service.start_registration(
        script_url.clone(),
        scope_url,
        document_url,
        WorkerScriptKind::Classic,
        test_request_client(&service),
        WorkerNetworkPolicy::default(),
        browser_context_runtime,
        None,
        None,
        None,
        ServiceWorkerUpdateViaCache::All,
        request_id_for_test(44),
        1,
        completion_queue.sender(),
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 1);
    assert_eq!(diagnostics.version_count, 2);
    assert_eq!(diagnostics.starting_version_count, 1);
    assert_eq!(diagnostics.queued_register_job_count, 0);
    assert!(!completion_queue.has_ready_task());
    {
        let state = service.inner.state.lock();
        let registration = state
            .registrations
            .get(&registration_id)
            .expect("registration should exist");
        assert_eq!(
            registration.update_via_cache,
            ServiceWorkerUpdateViaCache::All
        );
        assert_eq!(registration.active_version_id, Some(active_version_id));
        assert!(registration.installing_version_id.is_some());
    }

    service.terminate_all_for_context_shutdown();
}
#[test]
fn worker_start_failed_prunes_empty_registration_and_destroys_installing_target() {
    let service = new_service_worker_runtime_service();
    let (script_url, scope_url, registration_id, version_id) = insert_starting_version(&service);
    let created_run = {
        let mut state = service.inner.state.lock();
        state.record_target_created(registration_id, version_id, script_url, scope_url);
        exact_created_target_run(&service.take_target_output_events_for_test(), version_id)
    };
    service.enqueue_worker_start_failed(
        test_run_owner(version_id, &created_run),
        ServiceWorkerVersionStartFailure::ScriptLoad {
            message: "service worker script load failed: network request client not available"
                .to_owned(),
        },
    );

    let pre_drain_diagnostics = service.diagnostics_snapshot();
    assert_eq!(pre_drain_diagnostics.pending_service_lane_event_count, 1);
    assert_eq!(pre_drain_diagnostics.starting_version_count, 1);
    assert_eq!(pre_drain_diagnostics.stopped_version_count, 0);

    assert_eq!(service.drain_service_lane(), 1);

    let state = service.inner.state.lock();
    assert_eq!(state.registrations.len(), 0);
    assert_eq!(state.versions.len(), 0);
    drop(state);

    let target_events = service.take_target_output_events_for_test();
    assert!(
        target_events.iter().any(|event| matches!(
            event,
            crate::runtime::RendererServiceWorkerTargetEvent::Destroyed {
                version_id: destroyed_version_id,
                active_run: Some(active_run),
            } if *destroyed_version_id == version_id.as_u64()
                && active_run == &created_run
        )),
        "failed installing target should destroy its exact starting run: {target_events:?}"
    );
    assert!(
        !target_events.iter().any(|event| matches!(
            event,
            crate::runtime::RendererServiceWorkerTargetEvent::Stopped {
                version_id: stopped_version_id,
                ..
            } if *stopped_version_id == version_id.as_u64()
        )),
        "failed installing target should not be retained as stopped: {target_events:?}"
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 0);
    assert_eq!(diagnostics.version_count, 0);
    assert_eq!(diagnostics.installing_version_count, 0);
    assert_eq!(diagnostics.redundant_version_count, 0);
    assert_eq!(diagnostics.stopped_version_count, 0);
    assert_eq!(diagnostics.failed_start_count, 0);
    assert_eq!(diagnostics.pending_service_lane_event_count, 0);
}
#[test]
fn install_completion_queues_service_worker_target_installed_version_update() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let version_id = ServiceWorkerVersionId(1);
    let script_url = url("https://example.test/app/sw.js");
    let scope_url = url("https://example.test/app/");
    let mut completion_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    insert_starting_version_with_register_job(
        &service,
        registration_id,
        version_id,
        script_url.clone(),
        scope_url.clone(),
        request_id_for_test(11),
        completion_queue.sender(),
    );
    {
        let mut state = service.inner.state.lock();
        state.record_target_created(
            registration_id,
            version_id,
            script_url.clone(),
            scope_url.clone(),
        );
        service.take_target_output_events_for_test();
    }

    let run = exact_version_run(&service, version_id);
    service.finish_worker_start_completed(version_id, run.clone(), script_url.to_string());
    service.take_target_output_events_for_test();

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(version_id, &run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });
    let install_events = service.take_target_output_events_for_test();
    assert!(
        install_events.iter().any(|event| matches!(
            event,
            crate::runtime::RendererServiceWorkerTargetEvent::VersionUpdated {
                version_id: updated_version_id,
                status: crate::runtime::RendererServiceWorkerVersionStatus::Installed,
            } if *updated_version_id == version_id.as_u64()
        )),
        "install completion should refresh target status to installed: {install_events:?}"
    );

    assert!(
        pop_register_completion(&mut completion_queue)
            .result
            .is_ok()
    );
}
#[test]
fn stale_worker_start_completion_does_not_advance_version_state() {
    let service = new_service_worker_runtime_service();
    let (script_url, _, _, version_id) = insert_starting_version(&service);

    service.enqueue_worker_start_completed(
        ServiceWorkerRunOwner::fresh(version_id),
        "https://example.test/app/sw.js".to_owned(),
        test_script_resource(&script_url),
        ServiceWorkerFetchHandlerType::NotSkippable,
    );
    assert_eq!(service.pending_service_lane_event_count(), 1);
    assert_eq!(service.drain_service_lane(), 1);

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.running_version_count, 0);
    assert_eq!(diagnostics.starting_version_count, 1);
    assert_eq!(diagnostics.versions[0].final_script_url, None);
    assert_eq!(diagnostics.versions[0].main_script_status, None);
}
#[cfg(feature = "devtools")]
#[test]
fn devtools_pause_on_start_defers_initial_install_launch_after_target_creation() {
    let service = new_service_worker_runtime_service();
    service.set_pause_new_workers_on_start_for_devtools(true);
    let script_url = url("https://example.test/app/worker.js");
    let scope_url = url("https://example.test/app/");
    let document_url = url("https://example.test/app/page.html");
    let browser_context_runtime = service.browser_context_runtime();
    let mut completion_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();

    service.start_registration(
        script_url,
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
        request_id_for_test(42),
        1,
        completion_queue.sender(),
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 1);
    assert_eq!(diagnostics.version_count, 1);
    assert_eq!(diagnostics.installing_version_count, 1);
    assert_eq!(diagnostics.starting_version_count, 1);
    assert_eq!(diagnostics.running_host_count, 0);
    assert_eq!(diagnostics.pending_main_script_update_check_count, 0);
    assert!(!completion_queue.has_ready_task());

    let version_id = {
        let state = service.inner.state.lock();
        assert_eq!(state.pending_devtools_launches.len(), 1);
        let (version_id, launch) = state
            .pending_devtools_launches
            .iter()
            .next()
            .expect("install launch should wait for debugger");
        assert_eq!(launch.params.run_owner.version_id(), *version_id);
        assert_eq!(
            launch.params.run_owner.run_identity(),
            &state
                .versions
                .get(version_id)
                .expect("starting version")
                .run
        );
        assert!(launch.preloaded_script.is_none());
        *version_id
    };
    let target_events = service.take_target_output_events_for_test();
    let created_run = exact_created_target_run(&target_events, version_id);
    assert!(
        target_events.iter().any(|event| matches!(
            event,
            crate::runtime::RendererServiceWorkerTargetEvent::Created { info, .. }
                if info.version_id == version_id.as_u64()
        )),
        "deferred install launch should still expose the installing target: {target_events:?}"
    );

    service.terminate_all_for_context_shutdown();
    let shutdown_events = service.take_target_output_events_for_test();
    assert!(
        shutdown_events.iter().any(|event| matches!(
            event,
            crate::runtime::RendererServiceWorkerTargetEvent::Destroyed {
                version_id: destroyed_version_id,
                active_run: Some(active_run),
            } if *destroyed_version_id == version_id.as_u64()
                && active_run == &created_run
        )),
        "context shutdown should destroy the pending launch's exact run: {shutdown_events:?}"
    );
}
#[test]
fn force_update_page_load_install_reports_devtools_warning() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_version_id = ServiceWorkerVersionId(1);
    let script_url = url("https://example.test/app/worker.js");
    let scope_url = url("https://example.test/app/");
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
    let mut queued_job = test_queued_register_job(&service, script_url.clone(), scope_url);
    queued_job.force_bypass_cache = true;
    queued_job.skip_script_comparison = true;
    queued_job.skip_waiting_after_install = true;
    queued_job.force_update_page_load_waiter_ids = vec![1];

    let new_version_id = {
        let (force_update_tx, _force_update_rx) = tokio::sync::oneshot::channel();
        let mut state = service.inner.state.lock();
        state.insert_force_update_page_load_waiter(1, force_update_tx);
        match service
            .start_main_script_update_check_locked(&mut state, registration_id, queued_job)
            .expect("force update should start update check")
        {
            ServiceWorkerMainScriptUpdateCheckStart::Start(_) => {}
            ServiceWorkerMainScriptUpdateCheckStart::WaitForDebugger => {
                panic!("force update should not wait for debugger by default")
            }
        }
        state
            .registrations
            .get(&registration_id)
            .expect("registration should exist")
            .installing_version_id
            .expect("update check should precreate an installing version")
    };

    let target_events = service.take_target_output_events_for_test();
    assert!(
        target_events.iter().any(|event| matches!(
            event,
            crate::runtime::RendererServiceWorkerTargetEvent::Created { info, .. }
                if info.version_id == new_version_id.as_u64()
        )),
        "force-update update check should precreate a Service Worker target: {target_events:?}"
    );
    assert!(
        target_events.iter().all(|event| !matches!(
            event,
            crate::runtime::RendererServiceWorkerTargetEvent::Console { .. }
        )),
        "force-update warning should wait until the install launch starts: {target_events:?}"
    );

    service.finish_main_script_update_check_completed(
        registration_id,
        Ok(ServiceWorkerScriptUpdateCheckResult {
            main_script: test_loaded_script(&script_url, "self.skipWaiting();"),
            change: ServiceWorkerScriptUpdateCheckChange::ScriptComparisonSkipped,
        }),
    );

    let target_events = service.take_target_output_events_for_test();
    assert!(
        target_events.iter().any(|event| matches!(
            event,
            crate::runtime::RendererServiceWorkerTargetEvent::Console {
                version_id,
                message,
                ..
            } if *version_id == new_version_id.as_u64()
                && message.message == SERVICE_WORKER_FORCE_UPDATE_DEVTOOLS_CONSOLE_MESSAGE
                && message.args.is_empty()
                && message.stack.is_none()
        )),
        "force-update install should report Chromium DevTools warning: {target_events:?}"
    );
    service.terminate_all_for_context_shutdown();
}
#[test]
fn resource_store_failure_deletes_initial_install_registration() {
    let resource_store = failing_resource_store();
    let service = new_service_worker_runtime_service_with_resource_store(
        resource_store.clone(),
        test_worker_context_runtime(),
    );
    let (script_url, _, registration_id, version_id) = insert_starting_version(&service);
    {
        let mut state = service.inner.state.lock();
        state
            .versions
            .get_mut(&version_id)
            .expect("installing version should exist")
            .main_script_resource = Some(test_script_resource(&script_url));
    }
    let run = exact_version_run(&service, version_id);

    finish_persisted_lifecycle(
        &service,
        ServiceWorkerLifecycleCompletion {
            event_id: ServiceWorkerEventId(1),
            owner: test_run_owner(version_id, &run),
            kind: ServiceWorkerLifecycleEventKind::Install,
            result: Ok(()),
        },
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.registration_count, 0);
    assert_eq!(diagnostics.version_count, 0);
    assert_eq!(resource_store.registration_count(), 0);
    let state = service.inner.state.lock();
    assert!(!state.registrations.contains_key(&registration_id));
    assert!(!state.versions.contains_key(&version_id));
}
#[test]
fn identical_main_script_update_check_destroys_precreated_installing_version() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_version_id = ServiceWorkerVersionId(1);
    let script_url = url("https://example.test/app/worker.js");
    let scope_url = url("https://example.test/app/");
    let document_url = url("https://example.test/app/page.html");
    insert_registered_version(
        &service,
        registration_id,
        active_version_id,
        script_url.clone(),
        scope_url.clone(),
        [document_url.clone()],
    );
    {
        let mut state = service.inner.state.lock();
        state
            .registrations
            .get_mut(&registration_id)
            .expect("registration should exist")
            .last_update_check_time_ms = Some(1);
        state
            .versions
            .get_mut(&active_version_id)
            .expect("active version should exist")
            .main_script_resource = Some(test_script_resource(&script_url));
    }
    let mut completion_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let new_version_id = insert_pending_main_script_update_check(
        &service,
        registration_id,
        active_version_id,
        script_url.clone(),
        scope_url,
        request_id_for_test(42),
        completion_queue.sender(),
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.version_count, 2);
    assert_eq!(diagnostics.installing_version_count, 1);
    assert_eq!(diagnostics.starting_version_count, 1);
    assert_eq!(diagnostics.pending_main_script_update_check_count, 1);
    let target_events = service.take_target_output_events_for_test();
    let created_run = exact_created_target_run(&target_events, new_version_id);
    assert!(
        target_events.iter().any(|event| matches!(
            event,
            crate::runtime::RendererServiceWorkerTargetEvent::Created { info, .. }
                if info.version_id == new_version_id.as_u64()
                    && info.registration_id == registration_id.as_u64()
                    && info.script_url == script_url.as_str()
        )),
        "pending update check should create a Service Worker target: {target_events:?}"
    );
    assert!(!completion_queue.has_ready_task());

    service.finish_main_script_update_check_completed(
        registration_id,
        Ok(test_update_check_result(&script_url, "abc", false)),
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.version_count, 1);
    assert_eq!(diagnostics.installing_version_count, 0);
    assert_eq!(diagnostics.starting_version_count, 0);
    assert_eq!(diagnostics.pending_main_script_update_check_count, 0);
    let target_events = service.take_target_output_events_for_test();
    assert!(
        target_events.iter().any(|event| matches!(
            event,
            crate::runtime::RendererServiceWorkerTargetEvent::Destroyed {
                version_id,
                active_run: Some(active_run),
            } if *version_id == new_version_id.as_u64()
                && active_run == &created_run
        )),
        "identical update check should destroy the precreated target's exact run: {target_events:?}"
    );
    let update_check = diagnostics.registrations[0]
        .last_main_script_update_check
        .as_ref()
        .expect("identical update check should be diagnosed");
    assert_eq!(update_check.script_url, script_url.as_str());
    assert_eq!(update_check.newest_version_id, active_version_id);
    assert_eq!(update_check.result, "identical");
    assert_eq!(update_check.failure_status, None);
    assert_eq!(update_check.message, None);
    assert_eq!(update_check.imported_script_url, None);
    assert!(
        diagnostics.registrations[0]
            .last_update_check_time_ms
            .is_some_and(|value| value > 1),
        "successful identical update check should bump last update check time"
    );

    let completion = pop_register_completion(&mut completion_queue);
    assert_eq!(completion.request_id, request_id_for_test(42));
    let snapshot = completion
        .result
        .expect("identical update check should resolve existing registration");
    assert!(snapshot.installing().is_none());
    assert_eq!(
        snapshot
            .active()
            .expect("active version should remain")
            .version_id(),
        active_version_id
    );
}
#[test]
fn imported_script_update_check_change_creates_installing_version() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_version_id = ServiceWorkerVersionId(1);
    let script_url = url("https://example.test/app/worker.js");
    let scope_url = url("https://example.test/app/");
    let document_url = url("https://example.test/app/page.html");
    insert_registered_version(
        &service,
        registration_id,
        active_version_id,
        script_url.clone(),
        scope_url.clone(),
        [document_url],
    );
    {
        let mut state = service.inner.state.lock();
        state
            .registrations
            .get_mut(&registration_id)
            .expect("registration should exist")
            .last_update_check_time_ms = Some(1);
        state
            .versions
            .get_mut(&active_version_id)
            .expect("active version should exist")
            .main_script_resource = Some(test_script_resource(&script_url));
    }
    let mut completion_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let new_version_id = insert_pending_main_script_update_check(
        &service,
        registration_id,
        active_version_id,
        script_url.clone(),
        scope_url,
        request_id_for_test(42),
        completion_queue.sender(),
    );
    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.version_count, 2);
    assert_eq!(diagnostics.installing_version_count, 1);
    assert_eq!(diagnostics.starting_version_count, 1);
    assert_eq!(
        diagnostics.registrations[0].installing_version_id,
        Some(new_version_id)
    );

    service.finish_main_script_update_check_completed(
        registration_id,
        Ok(test_update_check_result(&script_url, "abc", true)),
    );

    let diagnostics = service.diagnostics_snapshot();
    assert_eq!(diagnostics.version_count, 2);
    assert_eq!(diagnostics.installing_version_count, 1);
    assert_eq!(diagnostics.pending_main_script_update_check_count, 0);
    let update_check = diagnostics.registrations[0]
        .last_main_script_update_check
        .as_ref()
        .expect("imported script change should be diagnosed");
    assert_eq!(update_check.result, "imported-script-different");
    assert_eq!(
        update_check.imported_script_url.as_deref(),
        Some("https://example.test/app/dep.js")
    );
    assert!(
        diagnostics.registrations[0]
            .last_update_check_time_ms
            .is_some_and(|value| value > 1),
        "successful changed update check should bump last update check time"
    );
    assert!(!completion_queue.has_ready_task());
}
#[cfg(feature = "devtools")]
#[test]
fn devtools_skip_waiting_scope_uses_activation_progress() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_version_id = ServiceWorkerVersionId(1);
    let waiting_version_id = ServiceWorkerVersionId(2);
    let scope_url = url("https://example.test/app/");
    let active_script_url = url("https://example.test/app/worker-v1.js");
    let waiting_script_url = url("https://example.test/app/worker-v2.js");
    let waiting_run = RendererServiceWorkerRunIdentity::fresh();
    insert_registered_version(
        &service,
        registration_id,
        active_version_id,
        active_script_url.clone(),
        scope_url.clone(),
        [],
    );
    let waiting_host = new_running_test_host(waiting_version_id, &waiting_run);
    {
        let mut state = service.inner.state.lock();
        let registration = state.registrations.get_mut(&registration_id).unwrap();
        registration.script_url = waiting_script_url.clone();
        registration.waiting_version_id = Some(waiting_version_id);
        state.versions.insert(
            waiting_version_id,
            ServiceWorkerVersion {
                running_state: ServiceWorkerVersionRunningState::Running { host: waiting_host },
                ..service.test_version(
                    registration_id,
                    test_run_owner(waiting_version_id, &waiting_run),
                    &waiting_script_url,
                    &scope_url,
                    ServiceWorkerVersionLifecycleState::Installed,
                )
            },
        );
    }

    assert_eq!(
        service.devtools_skip_waiting_for_scope(&scope_url),
        Ok(true),
        "DevTools skipWaiting should accept the waiting worker"
    );

    let state = service.inner.state.lock();
    let registration = state.registrations.get(&registration_id).unwrap();
    assert_eq!(registration.active_version_id, Some(waiting_version_id));
    assert_eq!(registration.waiting_version_id, None);
    let waiting = state.versions.get(&waiting_version_id).unwrap();
    assert!(waiting.skip_waiting_requested);
    assert_eq!(
        waiting.lifecycle_state,
        ServiceWorkerVersionLifecycleState::Activating
    );
    assert_eq!(waiting.in_flight_event_count, 1);
}
#[test]
fn install_completion_moves_version_to_waiting_and_decrements_event_count() {
    let service = new_service_worker_runtime_service();
    let (registration_id, version_id) = insert_running_installing_version(&service);
    let run = exact_version_run(&service, version_id);

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(version_id, &run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });

    let state = service.inner.state.lock();
    let registration = state.registrations.get(&registration_id).unwrap();
    assert_eq!(registration.installing_version_id, None);
    assert_eq!(registration.waiting_version_id, Some(version_id));
    assert_eq!(registration.active_version_id, None);
    let version = state.versions.get(&version_id).unwrap();
    assert_eq!(
        version.lifecycle_state,
        ServiceWorkerVersionLifecycleState::Installed
    );
    assert_eq!(version.in_flight_event_count, 0);
}
#[test]
fn install_rejection_deletes_initial_install_registration() {
    let service = new_service_worker_runtime_service();
    let resume = service.inner.resource_store.pause_writes_for_test();
    let (registration_id, version_id) = insert_running_installing_version(&service);
    let run = exact_version_run(&service, version_id);

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(version_id, &run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Err("service worker waitUntil promise rejected".to_owned()),
    });

    resume
        .send(())
        .expect("a rejected install waited on storage");
    let state = service.inner.state.lock();
    assert!(!state.registrations.contains_key(&registration_id));
    assert!(!state.versions.contains_key(&version_id));
}
#[test]
fn activate_rejection_still_commits_active_version() {
    let service = new_service_worker_runtime_service();
    let (registration_id, version_id) = insert_running_installing_version(&service);
    let run = exact_version_run(&service, version_id);
    {
        let mut state = service.inner.state.lock();
        let registration = state.registrations.get_mut(&registration_id).unwrap();
        registration.installing_version_id = None;
        registration.waiting_version_id = None;
        registration.active_version_id = Some(version_id);
        let version = state.versions.get_mut(&version_id).unwrap();
        version.lifecycle_state = ServiceWorkerVersionLifecycleState::Activating;
        version.in_flight_event_count = 1;
    }

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(2),
        owner: test_run_owner(version_id, &run),
        kind: ServiceWorkerLifecycleEventKind::Activate,
        result: Err("service worker waitUntil promise rejected".to_owned()),
    });

    let state = service.inner.state.lock();
    let registration = state.registrations.get(&registration_id).unwrap();
    assert_eq!(registration.installing_version_id, None);
    assert_eq!(registration.waiting_version_id, None);
    assert_eq!(registration.active_version_id, Some(version_id));
    let version = state.versions.get(&version_id).unwrap();
    assert_eq!(
        version.lifecycle_state,
        ServiceWorkerVersionLifecycleState::Activated
    );
    assert_eq!(version.in_flight_event_count, 0);
    assert_eq!(
        version.last_start_error.as_deref(),
        Some("service worker waitUntil promise rejected")
    );
}
#[tokio::test]
async fn activation_commit_retries_without_replacing_active_or_clearing_newer_install() {
    check_activation_commit_retry(false).await;
}

#[tokio::test]
async fn activation_commit_repeated_storage_failure_retires_waiter() {
    check_activation_commit_retry(true).await;
}

fn prepare_activation_commit(
    service: &ServiceWorkerRuntimeServiceOwner,
) -> (
    ServiceWorkerRegistrationKey,
    ServiceWorkerLifecycleCompletion,
) {
    let registration_id = ServiceWorkerRegistrationId(1);
    let previous_active_version_id = ServiceWorkerVersionId(1);
    let activating_version_id = ServiceWorkerVersionId(2);
    let installing_version_id = ServiceWorkerVersionId(3);
    let scope_url = url("https://example.test/app/");
    let previous_script_url = url("https://example.test/app/worker-v1.js");
    let activating_script_url = url("https://example.test/app/worker-v2.js");
    let installing_script_url = url("https://example.test/app/worker-v3.js");
    {
        let mut state = service.inner.state.lock();
        state.registrations.insert(
            registration_id,
            ServiceWorkerRegistration {
                id: registration_id,
                registration_order: registration_id.as_u64(),
                storage_key: ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
                scope_url: scope_url.clone(),
                script_url: installing_script_url.clone(),
                installing_version_id: Some(installing_version_id),
                waiting_version_id: Some(activating_version_id),
                active_version_id: Some(previous_active_version_id),
                pending_unregistration: false,
                update_via_cache: ServiceWorkerUpdateViaCache::Imports,
                navigation_preload_state: ServiceWorkerNavigationPreloadState::default(),
                last_update_check_time_ms: None,
                pending_register_jobs: HashMap::new(),
                controlled_client_ids: HashSet::new(),
            },
        );
        for (version_id, script_url, lifecycle_state, in_flight_event_count) in [
            (
                previous_active_version_id,
                previous_script_url,
                ServiceWorkerVersionLifecycleState::Activated,
                0,
            ),
            (
                activating_version_id,
                activating_script_url,
                ServiceWorkerVersionLifecycleState::Installed,
                0,
            ),
            (
                installing_version_id,
                installing_script_url,
                ServiceWorkerVersionLifecycleState::Installing,
                0,
            ),
        ] {
            state.versions.insert(
                version_id,
                ServiceWorkerVersion {
                    in_flight_event_count,
                    ..service.test_version(
                        registration_id,
                        ServiceWorkerRunOwner::fresh(version_id),
                        &script_url,
                        &scope_url,
                        lifecycle_state,
                    )
                },
            );
        }
    }
    for id in [previous_active_version_id, activating_version_id] {
        make_version_persistable(service, id);
        // Use valid source for the real Worker that postMessage starts.
        {
            let mut state = service.inner.state.lock();
            let version = state.versions.get_mut(&id).unwrap();
            let script = version.main_script_resource.as_mut().unwrap();
            let js = b"self.addEventListener('message', () => { self.received = true; });";
            script.metadata.body_sha256 = moli_crypto::sha256_hex(js);
            script.metadata.body_len = js.len();
            script.stage_body(bytes::Bytes::from_static(js));
            if id == previous_active_version_id {
                let dependency = scope_url.join("old-dependency.js").unwrap();
                version
                    .imported_script_resources
                    .insert(dependency.to_string(), test_script_resource(&dependency));
            }
        }
        assert!(
            service
                .store_registration_resources_for_test(registration_id, id)
                .unwrap()
        );
    }
    let key = ServiceWorkerRegistrationKey::for_scope_and_storage_key(
        &scope_url,
        ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
    );
    {
        let mut state = service.inner.state.lock();
        let version = state.versions.get_mut(&activating_version_id).unwrap();
        version.lifecycle_state = ServiceWorkerVersionLifecycleState::Activating;
        version.in_flight_event_count = 1;
    }
    let activating_run = exact_version_run(service, activating_version_id);
    let completion = ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(2),
        owner: test_run_owner(activating_version_id, &activating_run),
        kind: ServiceWorkerLifecycleEventKind::Activate,
        result: Ok(()),
    };
    (key, completion)
}

async fn check_activation_commit_retry(retry_also_fails: bool) {
    let temp = TempSqliteStorePath::new("activate-retry");
    let resource_store = temp.open();
    let service = new_service_worker_runtime_service_with_resource_store(
        resource_store,
        test_worker_context_runtime(),
    );
    let registration_id = ServiceWorkerRegistrationId(1);
    let previous_active_version_id = ServiceWorkerVersionId(1);
    let activating_version_id = ServiceWorkerVersionId(2);
    let installing_version_id = ServiceWorkerVersionId(3);
    let (key, mut completion) = prepare_activation_commit(&service);
    completion.result = Err("activate waitUntil rejected".into());
    let store = &service.inner.resource_store;
    let (wake_tx, mut wake_rx) = tokio::sync::mpsc::unbounded_channel();
    service.add_owner_wake_sender(wake_tx);
    store.fail_next_persist_for_test();
    let resume = store.pause_writes_for_test();
    service.finish_lifecycle_event_completed(completion);
    // The SQL queue is stopped. The same owner can inspect runtime state
    // and still observes the original controller until persistence succeeds.
    assert_eq!(
        service.inner.state.lock().registrations[&registration_id].active_version_id,
        Some(previous_active_version_id)
    );
    assert_eq!(service.pending_service_lane_event_count(), 0);
    resume.send(()).expect("activation waited on the database");

    tokio::time::timeout(std::time::Duration::from_secs(5), wake_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(service.drain_service_lane(), 1);

    {
        let state = service.inner.state.lock();
        assert_eq!(
            state.registrations[&registration_id].active_version_id,
            Some(previous_active_version_id)
        );
        assert_eq!(
            state.versions[&activating_version_id].lifecycle_state,
            ServiceWorkerVersionLifecycleState::Activating
        );
        assert_eq!(
            state.versions[&activating_version_id].in_flight_event_count,
            1
        );
    }
    let stored = store.versions_for_key(&key);
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].version_id, previous_active_version_id);
    assert_eq!(stored[1].version_id, activating_version_id);

    // A scheduled retry belongs to the accepted activation, even across a run change.
    service
        .inner
        .state
        .lock()
        .versions
        .get_mut(&activating_version_id)
        .unwrap()
        .replace_run_owner();
    if retry_also_fails {
        // The retry and the first attempt to retire the waiting version both fail.
        store.fail_next_persists_for_test(2);
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), wake_rx.recv())
        .await
        .expect("the activation retry must wake the service lane")
        .expect("the owner wake sender must still be live");
    assert_eq!(service.drain_service_lane(), 1);
    tokio::time::timeout(std::time::Duration::from_secs(5), wake_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(service.drain_service_lane(), 1);
    if retry_also_fails {
        let state = service.inner.state.lock();
        let registration = &state.registrations[&registration_id];
        assert_eq!(
            registration.active_version_id,
            Some(previous_active_version_id)
        );
        assert_eq!(registration.waiting_version_id, None);
        assert_eq!(
            registration.installing_version_id,
            Some(installing_version_id)
        );
        assert!(!state.versions.contains_key(&activating_version_id));
        drop(state);

        // No subsequent database operation is needed for orderly shutdown to
        // finish the retirement. Reopening must keep the original active version.
        store.close().unwrap();
        let reopened = temp.open();
        let stored = reopened.versions_for_key(&key);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].version_id, previous_active_version_id);
        return;
    }
    let stored = store.versions_for_key(&key);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].version_id, activating_version_id);
    assert_eq!(
        stored[0].lifecycle_state,
        ServiceWorkerVersionLifecycleState::Activated
    );

    let state = service.inner.state.lock();
    let registration = state.registrations.get(&registration_id).unwrap();
    assert_eq!(
        registration.installing_version_id,
        Some(installing_version_id)
    );
    assert_eq!(registration.waiting_version_id, None);
    assert_eq!(registration.active_version_id, Some(activating_version_id));
    assert_eq!(
        state.versions[&activating_version_id]
            .last_start_error
            .as_deref(),
        Some("activate waitUntil rejected")
    );
    assert_eq!(
        state
            .versions
            .get(&previous_active_version_id)
            .unwrap()
            .lifecycle_state,
        ServiceWorkerVersionLifecycleState::Redundant
    );
    assert_eq!(
        state
            .versions
            .get(&installing_version_id)
            .unwrap()
            .lifecycle_state,
        ServiceWorkerVersionLifecycleState::Installing
    );
}

#[test]
fn rejected_promotion_submission_settles_waiting_fetch_before_removing_version() {
    let service = new_service_worker_runtime_service();
    let (key, completion) = prepare_activation_commit(&service);
    let version_id = completion.owner.version_id();
    let event_id = ServiceWorkerEventId(41);
    let client = ServiceWorkerClientId::from_u64_for_test(1);
    let request_url = key.scope_url.join("data").unwrap();
    let mut queue = async_subresource_completion_queue();
    let preload = moli_fetch::FetchCancelHandle::new();
    insert_pending_navigation_preload_fetch_job(
        &service,
        event_id,
        41,
        version_id,
        completion.owner.run_identity(),
        client,
        key.scope_url,
        request_url.clone(),
        queue.sender(),
        moli_fetch::FetchCancelHandle::new(),
        preload.clone(),
    );
    service
        .inner
        .state
        .lock()
        .versions
        .get_mut(&version_id)
        .unwrap()
        .pending_activation_fetch_events
        .push_back(ServiceWorkerFetchEvent {
            event_id,
            owner: completion.owner.clone(),
            request: test_fetch_request(client, request_url),
            client_ids: Default::default(),
            navigation_preload_sent: true,
        });

    service.inner.resource_store.close().unwrap();
    service.finish_lifecycle_event_completed(completion.clone());
    assert_eq!(service.drain_service_lane(), 1);
    let failure = pop_async_subresource_completion(&mut queue);
    assert_eq!(failure.internal_id, 41);
    assert!(failure.result.err().unwrap().contains("could not promote"));
    assert!(preload.is_cancelled());
    let state = service.inner.state.lock();
    assert!(!state.versions.contains_key(&version_id));
    assert!(!state.pending_fetch_jobs.contains_key(&event_id));
    drop(state);
    service.finish_fetch_event_completed(ServiceWorkerFetchCompletion {
        event_id,
        owner: completion.owner,
        result: ServiceWorkerFetchResult::Fallback,
    });
    assert!(!queue.has_ready_completion());
}

#[test]
fn install_retires_the_previous_waiter_unless_activation_has_started() {
    for activating in [false, true] {
        let service = new_service_worker_runtime_service();
        let (key, activation) = prepare_activation_commit(&service);
        let old = activation.owner.version_id();
        let new = ServiceWorkerVersionId(3);
        let registration_id = ServiceWorkerRegistrationId(1);
        {
            let mut state = service.inner.state.lock();
            state
                .registrations
                .get_mut(&registration_id)
                .unwrap()
                .controlled_client_ids
                .insert(ServiceWorkerClientId::from_u64_for_test(1));
            if !activating {
                let version = state.versions.get_mut(&old).unwrap();
                version.lifecycle_state = ServiceWorkerVersionLifecycleState::Installed;
                version.in_flight_event_count = 0;
            }
            state.versions.get_mut(&new).unwrap().in_flight_event_count = 1;
        }
        make_version_persistable(&service, new);
        finish_persisted_lifecycle(
            &service,
            ServiceWorkerLifecycleCompletion {
                event_id: ServiceWorkerEventId(3),
                owner: test_run_owner(new, &exact_version_run(&service, new)),
                kind: ServiceWorkerLifecycleEventKind::Install,
                result: Ok(()),
            },
        );
        {
            let state = service.inner.state.lock();
            assert_eq!(
                state.registrations[&registration_id].waiting_version_id,
                Some(new)
            );
            assert_eq!(state.versions.contains_key(&old), activating);
        }
        if activating {
            finish_persisted_lifecycle(&service, activation);
        }
        let active = if activating {
            old
        } else {
            ServiceWorkerVersionId(1)
        };
        let stored = service.inner.resource_store.versions_for_key(&key);
        assert_eq!(
            stored
                .iter()
                .map(|record| record.version_id)
                .collect::<Vec<_>>(),
            [active, new]
        );
        let state = service.inner.state.lock();
        assert_eq!(
            state.registrations[&registration_id].active_version_id,
            Some(active)
        );
        assert_eq!(
            state.registrations[&registration_id].waiting_version_id,
            Some(new)
        );
    }
}

#[tokio::test]
async fn promotion_keeps_old_scripts_until_the_owner_publishes_replacement() {
    use crate::service_worker_runtime::resource_store::InstalledScriptLookup;

    let temp = TempSqliteStorePath::new("activate-script-retirement");
    let service = new_service_worker_runtime_service_with_resource_store(
        temp.open(),
        test_worker_context_runtime(),
    );
    let (key, completion) = prepare_activation_commit(&service);
    let promoted = completion.owner.version_id();
    let store = &service.inner.resource_store;
    let old = store.registration_for_key(&key).unwrap();
    let dependency = old.imported_script_resources.values().next().unwrap();
    let url = &dependency.metadata.request_url;
    let (wake_tx, mut wake_rx) = tokio::sync::mpsc::unbounded_channel();
    service.add_owner_wake_sender(wake_tx);
    service.finish_lifecycle_event_completed(completion);
    tokio::time::timeout(std::time::Duration::from_secs(5), wake_rx.recv())
        .await
        .unwrap()
        .unwrap();

    // Promotion is durable, but importScripts() still runs against the old active.
    let stored = store.versions_for_key(&key);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].version_id, promoted);
    let (_, bytes) = service
        .load_installed_script_for_run(old.version_id, url)
        .unwrap()
        .unwrap();
    assert_eq!(bytes.as_ref(), b"abc");

    // Publication must not wait for the physical deletion to finish.
    let resume = store.pause_writes_for_test();
    assert_eq!(service.drain_service_lane(), 1);
    assert_eq!(
        service.inner.state.lock().versions[&old.version_id].lifecycle_state,
        ServiceWorkerVersionLifecycleState::Redundant,
    );
    resume.send(()).expect("publication waited on the database");
    let error = store
        .read_installed_source(InstalledScriptLookup {
            version_id: old.version_id,
            request_url: url.clone(),
            digest: dependency.metadata.body_sha256.clone(),
        })
        .unwrap_err();
    assert!(error.to_string().contains("is missing"));
}

#[tokio::test]
async fn activation_commit_survives_worker_restart() {
    ensure_v8_for_test();
    let temp = TempSqliteStorePath::new("activate-restart");
    let resource_store = temp.open();
    let service = new_service_worker_runtime_service_with_resource_store(
        resource_store,
        test_worker_context_runtime(),
    );
    let client = register_client_for_test(&service, url("https://example.test/app/page.html"));
    let (key, completion) = prepare_activation_commit(&service);
    let activating_version_id = completion.owner.version_id();
    let activating_run = completion.owner.cloned_run_identity();
    let registration_id = ServiceWorkerRegistrationId(1);
    let store = &service.inner.resource_store;
    let mut activation = {
        let mut state = service.inner.state.lock();
        let version = state.versions.get_mut(&activating_version_id).unwrap();
        version.running_state = ServiceWorkerVersionRunningState::Running {
            host: new_running_test_host(activating_version_id, &version.run),
        };
        state.watch_page_load_activation(activating_version_id)
    };
    let (wake_tx, mut wake_rx) = tokio::sync::mpsc::unbounded_channel();
    service.add_owner_wake_sender(wake_tx);

    let resume = store.pause_writes_for_test();
    service.finish_lifecycle_event_completed(completion);
    assert_eq!(service.pending_service_lane_event_count(), 0);
    service.stop_all_running_hosts_for_test();
    assert!(!activation.has_changed().unwrap());
    assert!(service.dispatch_message_to_version(
        activating_version_id,
        client,
        Some("https://example.test".into()),
        Some(
            crate::service_worker_runtime::ServiceWorkerWindowClientState {
                frame_type: ServiceWorkerClientFrameType::TopLevel,
                visibility_state: ServiceWorkerClientVisibilityState::Visible,
                focused: false,
                last_focus_order: None,
                ancestor_origins: Vec::new(),
            }
        ),
        serialize_test_string("ping")
    ));
    assert_ne!(
        activating_run,
        exact_version_run(&service, activating_version_id)
    );
    assert_eq!(
        service.inner.state.lock().versions[&activating_version_id].in_flight_event_count,
        2
    );
    resume.send(()).unwrap();
    let stored = store.versions_for_key(&key);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].version_id, activating_version_id);
    assert_eq!(
        stored[0].lifecycle_state,
        ServiceWorkerVersionLifecycleState::Activated
    );
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            wake_rx.recv().await.unwrap();
            service.drain_service_lane();
            let state = service.inner.state.lock();
            let version = &state.versions[&activating_version_id];
            assert_eq!(version.last_start_error, None);
            if matches!(
                version.running_state,
                ServiceWorkerVersionRunningState::Running { .. }
            ) && version.pending_start_events.is_empty()
                && version.in_flight_event_count == 0
            {
                break;
            }
        }
        activation.changed().await.unwrap();
    })
    .await
    .unwrap();
    let state = service.inner.state.lock();
    let reg = &state.registrations[&registration_id];
    let version = &state.versions[&activating_version_id];
    assert_eq!(reg.active_version_id, Some(activating_version_id));
    assert_eq!(reg.waiting_version_id, None);
    assert_eq!(
        version.lifecycle_state,
        ServiceWorkerVersionLifecycleState::Activated
    );
    assert_eq!(version.pending_commit, None);
    assert_eq!(version.in_flight_event_count, 0);
    drop(state);
    service.terminate_all_for_context_shutdown();
}

#[tokio::test]
async fn shutdown_cancels_pending_activation_once_before_its_receipt() {
    let service = new_service_worker_runtime_service();
    let (key, completion) = prepare_activation_commit(&service);
    let id = completion.owner.version_id();
    let registration_id = service.inner.state.lock().versions[&id].registration_id;
    let original_active =
        service.inner.state.lock().registrations[&registration_id].active_version_id;
    let store = &service.inner.resource_store;
    let (wake_tx, mut wake_rx) = tokio::sync::mpsc::unbounded_channel();
    service.add_owner_wake_sender(wake_tx);
    let resume = store.pause_writes_for_test();
    // An unrelated event makes a duplicate decrement observable.
    service
        .inner
        .state
        .lock()
        .versions
        .get_mut(&id)
        .unwrap()
        .in_flight_event_count += 1;
    service.finish_lifecycle_event_completed(completion);
    service.terminate_all_for_context_shutdown();
    assert_eq!(
        service.inner.state.lock().versions[&id].in_flight_event_count,
        1
    );

    // The admitted SQL still commits. Its late receipt must not publish into the old context.
    resume.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), wake_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(service.drain_service_lane(), 1);
    let stored = store.versions_for_key(&key);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].version_id, id);
    let state = service.inner.state.lock();
    assert_eq!(state.versions[&id].pending_commit, None);
    assert_eq!(state.versions[&id].in_flight_event_count, 1);
    assert_eq!(
        state.registrations[&registration_id].active_version_id,
        original_active
    );
}

#[tokio::test]
async fn install_commit_freezes_script_resources_until_publication() {
    let temp = TempSqliteStorePath::new("install-freeze");
    let service = new_service_worker_runtime_service_with_resource_store(
        temp.open(),
        test_worker_context_runtime(),
    );
    let store = &service.inner.resource_store;
    let (rid, id) = insert_running_installing_version(&service);
    let run = exact_version_run(&service, id);
    make_version_persistable(&service, id);
    let key = service.inner.state.lock().registrations[&rid].key();
    let dep = url("https://example.test/app/dep.js");
    let extra = url("https://example.test/app/extra.js");
    service.finish_imported_script_loaded(rid, id, run.clone(), test_script_resource(&dep));
    let (wake_tx, mut wake_rx) = tokio::sync::mpsc::unbounded_channel();
    service.add_owner_wake_sender(wake_tx);
    let resume = store.pause_writes_for_test();
    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(id, &run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });
    assert_eq!(service.pending_service_lane_event_count(), 0);
    let check_snapshot = || {
        let (_, bytes) = service
            .load_installed_script_for_run(id, &dep)
            .unwrap()
            .unwrap();
        assert_eq!(bytes.as_ref(), b"abc");
        let error = service
            .load_installed_script_for_run(id, &extra)
            .unwrap_err();
        assert!(error.contains("was not installed"));
    };
    check_snapshot();
    // The async loader can use the same staged snapshot without joining the paused FIFO.
    let (tx, rx) = tokio::sync::oneshot::channel();
    service
        .enqueue_installed_script_for_run(id, dep.clone(), move |result| {
            tx.send(result).unwrap();
        })
        .unwrap();
    let (_, bytes) = tokio::time::timeout(std::time::Duration::from_secs(5), rx)
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(bytes.as_ref(), b"abc");
    // Discard both a late replacement and a newly reported dependency.
    let mut updated = test_script_resource(&dep);
    updated.metadata.body_sha256 = moli_crypto::sha256_hex(b"def");
    updated.stage_body(bytes::Bytes::from_static(b"def"));
    service.finish_imported_script_loaded(rid, id, run.clone(), updated);
    service.finish_imported_script_loaded(rid, id, run, test_script_resource(&extra));
    resume.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), wake_rx.recv())
        .await
        .unwrap()
        .unwrap();
    // SQLite has committed but the owner has not yet handled the receipt.
    assert!(
        service.inner.state.lock().versions[&id]
            .main_script_resource
            .as_ref()
            .unwrap()
            .staged_body()
            .is_none()
    );
    check_snapshot();
    assert_eq!(service.drain_service_lane(), 1);
    let persisted = store.registration_for_key(&key).unwrap();
    let saved = &persisted.imported_script_resources;
    let memory = service.inner.state.lock().versions[&id]
        .imported_script_resources
        .clone();
    assert_eq!(saved.len(), 1);
    assert_eq!(memory, *saved);
    check_snapshot();
}

#[test]
fn activate_completion_resumes_newer_waiting_version_in_order() {
    check_activation_with_newer_waiter(false);
}

#[test]
fn activation_commit_missing_version_releases_newer_waiter() {
    check_activation_with_newer_waiter(true);
}

fn check_activation_with_newer_waiter(missing_activating_record: bool) {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let previous_active_version_id = ServiceWorkerVersionId(1);
    let activating_version_id = ServiceWorkerVersionId(2);
    let waiting_version_id = ServiceWorkerVersionId(3);
    let scope_url = url("https://example.test/app/");
    let previous_script_url = url("https://example.test/app/worker-v1.js");
    let activating_script_url = url("https://example.test/app/worker-v2.js");
    let waiting_script_url = url("https://example.test/app/worker-v3.js");
    {
        let mut state = service.inner.state.lock();
        state.registrations.insert(
            registration_id,
            ServiceWorkerRegistration {
                id: registration_id,
                registration_order: registration_id.as_u64(),
                storage_key: ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
                scope_url: scope_url.clone(),
                script_url: waiting_script_url.clone(),
                installing_version_id: None,
                waiting_version_id: Some(waiting_version_id),
                active_version_id: Some(previous_active_version_id),
                pending_unregistration: false,
                update_via_cache: ServiceWorkerUpdateViaCache::Imports,
                navigation_preload_state: ServiceWorkerNavigationPreloadState::default(),
                last_update_check_time_ms: None,
                pending_register_jobs: HashMap::new(),
                controlled_client_ids: HashSet::new(),
            },
        );
        for (version_id, script_url, lifecycle_state, in_flight_event_count) in [
            (
                previous_active_version_id,
                previous_script_url,
                ServiceWorkerVersionLifecycleState::Activated,
                0,
            ),
            (
                activating_version_id,
                activating_script_url,
                ServiceWorkerVersionLifecycleState::Activating,
                1,
            ),
            (
                waiting_version_id,
                waiting_script_url,
                ServiceWorkerVersionLifecycleState::Installed,
                0,
            ),
        ] {
            state.versions.insert(
                version_id,
                ServiceWorkerVersion {
                    in_flight_event_count,
                    ..service.test_version(
                        registration_id,
                        ServiceWorkerRunOwner::fresh(version_id),
                        &script_url,
                        &scope_url,
                        lifecycle_state,
                    )
                },
            );
        }
    }
    if missing_activating_record {
        for id in [previous_active_version_id, waiting_version_id] {
            make_version_persistable(&service, id);
            assert!(
                service
                    .store_registration_resources_for_test(registration_id, id)
                    .unwrap()
            );
        }
        make_version_persistable(&service, activating_version_id);
    }
    let activating_run = exact_version_run(&service, activating_version_id);
    assert!(
        service
            .activation_progress_for_registration_if_ready_locked(
                &mut service.inner.state.lock(),
                registration_id,
            )
            .is_empty(),
        "the newer version must wait while activation is in progress"
    );

    let event = ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(2),
        owner: test_run_owner(activating_version_id, &activating_run),
        kind: ServiceWorkerLifecycleEventKind::Activate,
        result: Ok(()),
    };
    if missing_activating_record {
        finish_persisted_lifecycle(&service, event);
    } else {
        service.finish_lifecycle_event_completed(event);
    }

    let state = service.inner.state.lock();
    let registration = state.registrations.get(&registration_id).unwrap();
    assert_eq!(registration.installing_version_id, None);
    // The next activation publishes its controller immediately. Until that
    // activation completes, storage still holds the last successful promotion.
    assert_eq!(registration.waiting_version_id, None);
    assert_eq!(registration.active_version_id, Some(waiting_version_id));
    assert_eq!(
        state.versions[&previous_active_version_id].lifecycle_state,
        ServiceWorkerVersionLifecycleState::Redundant
    );
    if missing_activating_record {
        assert!(!state.versions.contains_key(&activating_version_id));
        let stored = service
            .inner
            .resource_store
            .versions_for_key(&registration.key());
        assert_eq!(
            stored
                .iter()
                .map(|version| version.version_id)
                .collect::<Vec<_>>(),
            vec![previous_active_version_id, waiting_version_id]
        );
    } else {
        assert_eq!(
            state.versions[&activating_version_id].lifecycle_state,
            ServiceWorkerVersionLifecycleState::Redundant
        );
    }
    assert_eq!(
        state
            .versions
            .get(&waiting_version_id)
            .unwrap()
            .lifecycle_state,
        ServiceWorkerVersionLifecycleState::Activating
    );
}
#[test]
fn pending_ready_job_waits_for_target_registration_activation() {
    let service = new_service_worker_runtime_service();
    let root_registration_id = ServiceWorkerRegistrationId(1);
    let root_version_id = ServiceWorkerVersionId(1);
    let admin_registration_id = ServiceWorkerRegistrationId(2);
    let admin_version_id = ServiceWorkerVersionId(2);
    let root_scope_url = url("https://example.test/app/");
    let admin_scope_url = url("https://example.test/app/admin/");
    let document_url = url("https://example.test/app/admin/page.html");
    // Both clients subscribe before either matching scope exists. Only the
    // surviving client should observe the eventual, most-specific activation.
    let mut retired = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let client = service.register_client(document_url.clone(), 2, retired.sender());
    service.watch_ready_registration_with_storage_key(
        document_url.clone(),
        ServiceWorkerRegistrationKey::first_party_storage_key_for_url(&document_url),
        client,
        request_id_for_test(91),
        crate::native_bridge::WindowDocumentOwner::for_test(2),
        retired.sender(),
    );
    let mut ready_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    service.watch_ready_registration(
        document_url,
        request_id_for_test(91),
        1,
        ready_queue.sender(),
    );
    assert!(!ready_queue.has_ready_task());

    service.unregister_client(client);
    insert_inactive_registration(
        &service,
        root_registration_id,
        root_version_id,
        url("https://example.test/app/root-sw.js"),
        root_scope_url,
    );
    insert_inactive_registration(
        &service,
        admin_registration_id,
        admin_version_id,
        url("https://example.test/app/admin/sw.js"),
        admin_scope_url.clone(),
    );

    {
        let mut state = service.inner.state.lock();
        state
            .registrations
            .get_mut(&root_registration_id)
            .unwrap()
            .installing_version_id = None;
        state
            .registrations
            .get_mut(&root_registration_id)
            .unwrap()
            .waiting_version_id = Some(root_version_id);
        let root_version = state.versions.get_mut(&root_version_id).unwrap();
        root_version.lifecycle_state = ServiceWorkerVersionLifecycleState::Activating;
        root_version.in_flight_event_count = 1;
    }
    publish_activating_version_for_test(&service, root_registration_id, root_version_id);
    let root_run = exact_version_run(&service, root_version_id);
    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(2),
        owner: test_run_owner(root_version_id, &root_run),
        kind: ServiceWorkerLifecycleEventKind::Activate,
        result: Ok(()),
    });
    assert!(
        !ready_queue.has_ready_task(),
        "broader scope activation must not resolve ready job for narrower scope"
    );

    {
        let mut state = service.inner.state.lock();
        state
            .registrations
            .get_mut(&admin_registration_id)
            .unwrap()
            .installing_version_id = None;
        state
            .registrations
            .get_mut(&admin_registration_id)
            .unwrap()
            .waiting_version_id = Some(admin_version_id);
        let admin_version = state.versions.get_mut(&admin_version_id).unwrap();
        admin_version.lifecycle_state = ServiceWorkerVersionLifecycleState::Activating;
        admin_version.in_flight_event_count = 1;
    }
    publish_activating_version_for_test(&service, admin_registration_id, admin_version_id);
    let admin_run = exact_version_run(&service, admin_version_id);
    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(3),
        owner: test_run_owner(admin_version_id, &admin_run),
        kind: ServiceWorkerLifecycleEventKind::Activate,
        result: Ok(()),
    });

    assert!(
        !retired.has_ready_task(),
        "retired clients must not receive ready"
    );
    let completion = match ready_queue.pop_internal() {
        Some(crate::page_task_queue::RendererServiceWorkerInternalTask::Ready(completion)) => {
            completion
        }
        other => panic!("expected ready completion, got {other:?}"),
    };
    assert_eq!(completion.request_id, request_id_for_test(91));
    assert_eq!(
        completion.registration.snapshot.scope_url(),
        &admin_scope_url
    );
}
#[test]
fn update_install_waits_when_existing_active_version_has_not_been_skipped() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_version_id = ServiceWorkerVersionId(1);
    let installing_version_id = ServiceWorkerVersionId(2);
    let scope_url = url("https://example.test/app/");
    let active_script_url = url("https://example.test/app/worker-v1.js");
    let installing_script_url = url("https://example.test/app/worker-v2.js");
    let installing_run = RendererServiceWorkerRunIdentity::fresh();
    let host = new_running_test_host(installing_version_id, &installing_run);
    let (force_update_tx, mut force_update_rx) = tokio::sync::oneshot::channel();
    {
        let mut state = service.inner.state.lock();
        let client_id = ServiceWorkerClientId::from_u64_for_test(1);
        state.insert_force_update_page_load_waiter(1, force_update_tx);
        state.bind_force_update_page_load_waiters(installing_version_id, vec![1]);
        state.live_clients.insert(
            client_id,
            ServiceWorkerClient {
                id: client_id,
                exposed_id: service_worker_exposed_client_id(client_id),
                creation_url: scope_url.clone(),
                document_url: scope_url.clone(),
                client_type: ServiceWorkerClientType::Window,
                frame_type: ServiceWorkerClientFrameType::TopLevel,
                visibility_state: ServiceWorkerClientVisibilityState::Visible,
                storage_key: ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
                secure_context: true,
                execution_ready: true,
                discarded_or_frozen: false,
                window_document: Some(ServiceWorkerClientDocument::new(
                    crate::native_bridge::WindowDocumentOwner::for_test(0),
                )),
                window_subscription: None,
                endpoint: ServiceWorkerClientEndpoint::Page(test_completion_sender()),
                focused: false,
            },
        );
        state.registrations.insert(
            registration_id,
            ServiceWorkerRegistration {
                id: registration_id,
                registration_order: registration_id.as_u64(),
                storage_key: ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
                scope_url: scope_url.clone(),
                script_url: installing_script_url.clone(),
                installing_version_id: Some(installing_version_id),
                waiting_version_id: None,
                active_version_id: Some(active_version_id),
                pending_unregistration: false,
                update_via_cache: ServiceWorkerUpdateViaCache::Imports,
                navigation_preload_state: ServiceWorkerNavigationPreloadState::default(),
                last_update_check_time_ms: None,
                pending_register_jobs: HashMap::new(),
                controlled_client_ids: HashSet::from([client_id]),
            },
        );
        state.versions.insert(
            active_version_id,
            service.test_version(
                registration_id,
                ServiceWorkerRunOwner::fresh(active_version_id),
                &active_script_url,
                &scope_url,
                ServiceWorkerVersionLifecycleState::Activated,
            ),
        );
        state.versions.insert(
            installing_version_id,
            ServiceWorkerVersion {
                running_state: ServiceWorkerVersionRunningState::Running { host },
                in_flight_event_count: 1,
                ..service.test_version(
                    registration_id,
                    test_run_owner(installing_version_id, &installing_run),
                    &installing_script_url,
                    &scope_url,
                    ServiceWorkerVersionLifecycleState::Installing,
                )
            },
        );
    }

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(installing_version_id, &installing_run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });

    {
        let state = service.inner.state.lock();
        let registration = state.registrations.get(&registration_id).unwrap();
        assert_eq!(registration.active_version_id, Some(active_version_id));
        assert_eq!(registration.waiting_version_id, Some(installing_version_id));
        let installed = state.versions.get(&installing_version_id).unwrap();
        assert_eq!(
            installed.lifecycle_state,
            ServiceWorkerVersionLifecycleState::Installed
        );
        assert_eq!(installed.in_flight_event_count, 0);
        let active = state.versions.get(&active_version_id).unwrap();
        assert_eq!(
            active.lifecycle_state,
            ServiceWorkerVersionLifecycleState::Activated
        );
    }

    service.finish_worker_skip_waiting_requested(
        registration_id,
        test_run_owner(installing_version_id, &installing_run),
        request_id_for_test(1),
    );

    let state = service.inner.state.lock();
    let registration = state.registrations.get(&registration_id).unwrap();
    assert_eq!(registration.active_version_id, Some(installing_version_id));
    assert_eq!(registration.waiting_version_id, None);
    let activating = state.versions.get(&installing_version_id).unwrap();
    assert_eq!(
        activating.lifecycle_state,
        ServiceWorkerVersionLifecycleState::Activating
    );
    assert!(activating.skip_waiting_requested);
    assert_eq!(activating.in_flight_event_count, 1);
    assert_eq!(
        force_update_rx.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty),
        "force-update page load must keep waiting until activation settles"
    );
    drop(state);

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(2),
        owner: test_run_owner(installing_version_id, &installing_run),
        kind: ServiceWorkerLifecycleEventKind::Activate,
        result: Ok(()),
    });

    let state = service.inner.state.lock();
    let registration = state.registrations.get(&registration_id).unwrap();
    assert_eq!(registration.active_version_id, Some(installing_version_id));
    assert_eq!(
        state
            .versions
            .get(&active_version_id)
            .unwrap()
            .lifecycle_state,
        ServiceWorkerVersionLifecycleState::Redundant
    );
    assert_eq!(force_update_rx.try_recv(), Ok(()));
}
#[test]
fn force_update_install_skips_waiting_even_with_active_controllee() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_version_id = ServiceWorkerVersionId(1);
    let installing_version_id = ServiceWorkerVersionId(2);
    let scope_url = url("https://example.test/app/");
    let active_script_url = url("https://example.test/app/worker-v1.js");
    let installing_script_url = url("https://example.test/app/worker-v2.js");
    let installing_run = RendererServiceWorkerRunIdentity::fresh();
    let host = new_running_test_host(installing_version_id, &installing_run);
    {
        let mut state = service.inner.state.lock();
        let client_id = ServiceWorkerClientId::from_u64_for_test(1);
        state.live_clients.insert(
            client_id,
            ServiceWorkerClient {
                id: client_id,
                exposed_id: service_worker_exposed_client_id(client_id),
                creation_url: url("https://example.test/app/page.html"),
                document_url: url("https://example.test/app/page.html"),
                client_type: ServiceWorkerClientType::Window,
                frame_type: ServiceWorkerClientFrameType::TopLevel,
                visibility_state: ServiceWorkerClientVisibilityState::Visible,
                storage_key: ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
                secure_context: true,
                execution_ready: true,
                discarded_or_frozen: false,
                window_document: Some(ServiceWorkerClientDocument::new(
                    crate::native_bridge::WindowDocumentOwner::for_test(0),
                )),
                window_subscription: None,
                endpoint: ServiceWorkerClientEndpoint::Page(test_completion_sender()),
                focused: false,
            },
        );
        state.registrations.insert(
            registration_id,
            ServiceWorkerRegistration {
                id: registration_id,
                registration_order: registration_id.as_u64(),
                storage_key: ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
                scope_url: scope_url.clone(),
                script_url: installing_script_url.clone(),
                installing_version_id: Some(installing_version_id),
                waiting_version_id: None,
                active_version_id: Some(active_version_id),
                pending_unregistration: false,
                update_via_cache: ServiceWorkerUpdateViaCache::Imports,
                navigation_preload_state: ServiceWorkerNavigationPreloadState::default(),
                last_update_check_time_ms: None,
                pending_register_jobs: HashMap::from([(
                    installing_version_id,
                    ServiceWorkerPendingRegisterJob::new_with_options(
                        ServiceWorkerRegistrationJobKind::Register,
                        Vec::new(),
                        true,
                    ),
                )]),
                controlled_client_ids: HashSet::from([client_id]),
            },
        );
        state.versions.insert(
            active_version_id,
            service.test_version(
                registration_id,
                ServiceWorkerRunOwner::fresh(active_version_id),
                &active_script_url,
                &scope_url,
                ServiceWorkerVersionLifecycleState::Activated,
            ),
        );
        state.versions.insert(
            installing_version_id,
            ServiceWorkerVersion {
                running_state: ServiceWorkerVersionRunningState::Running { host },
                in_flight_event_count: 1,
                ..service.test_version(
                    registration_id,
                    test_run_owner(installing_version_id, &installing_run),
                    &installing_script_url,
                    &scope_url,
                    ServiceWorkerVersionLifecycleState::Installing,
                )
            },
        );
    }

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(installing_version_id, &installing_run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });

    let state = service.inner.state.lock();
    let registration = state.registrations.get(&registration_id).unwrap();
    assert_eq!(registration.active_version_id, Some(installing_version_id));
    assert_eq!(registration.waiting_version_id, None);
    let activating = state.versions.get(&installing_version_id).unwrap();
    assert_eq!(
        activating.lifecycle_state,
        ServiceWorkerVersionLifecycleState::Activating
    );
    assert!(activating.skip_waiting_requested);
    assert_eq!(activating.in_flight_event_count, 1);
}
#[test]
fn update_install_activates_when_existing_active_has_no_controllees() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_version_id = ServiceWorkerVersionId(1);
    let installing_version_id = ServiceWorkerVersionId(2);
    let scope_url = url("https://example.test/app/");
    let active_script_url = url("https://example.test/app/worker-v1.js");
    let installing_script_url = url("https://example.test/app/worker-v2.js");
    let installing_run = RendererServiceWorkerRunIdentity::fresh();
    let host = new_running_test_host(installing_version_id, &installing_run);
    {
        let mut state = service.inner.state.lock();
        state.registrations.insert(
            registration_id,
            ServiceWorkerRegistration {
                id: registration_id,
                registration_order: registration_id.as_u64(),
                storage_key: ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
                scope_url: scope_url.clone(),
                script_url: installing_script_url.clone(),
                installing_version_id: Some(installing_version_id),
                waiting_version_id: None,
                active_version_id: Some(active_version_id),
                pending_unregistration: false,
                update_via_cache: ServiceWorkerUpdateViaCache::Imports,
                navigation_preload_state: ServiceWorkerNavigationPreloadState::default(),
                last_update_check_time_ms: None,
                pending_register_jobs: HashMap::new(),
                controlled_client_ids: HashSet::new(),
            },
        );
        state.versions.insert(
            active_version_id,
            service.test_version(
                registration_id,
                ServiceWorkerRunOwner::fresh(active_version_id),
                &active_script_url,
                &scope_url,
                ServiceWorkerVersionLifecycleState::Activated,
            ),
        );
        state.versions.insert(
            installing_version_id,
            ServiceWorkerVersion {
                running_state: ServiceWorkerVersionRunningState::Running { host },
                in_flight_event_count: 1,
                ..service.test_version(
                    registration_id,
                    test_run_owner(installing_version_id, &installing_run),
                    &installing_script_url,
                    &scope_url,
                    ServiceWorkerVersionLifecycleState::Installing,
                )
            },
        );
    }

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(1),
        owner: test_run_owner(installing_version_id, &installing_run),
        kind: ServiceWorkerLifecycleEventKind::Install,
        result: Ok(()),
    });

    let state = service.inner.state.lock();
    let registration = state.registrations.get(&registration_id).unwrap();
    assert_eq!(registration.active_version_id, Some(installing_version_id));
    assert_eq!(registration.waiting_version_id, None);
    let installing = state.versions.get(&installing_version_id).unwrap();
    assert_eq!(
        installing.lifecycle_state,
        ServiceWorkerVersionLifecycleState::Activating
    );
    assert_eq!(installing.in_flight_event_count, 1);
    drop(state);
    assert_eq!(service.pending_service_lane_event_count(), 1);
}
#[test]
fn activate_completion_queues_service_worker_target_activated_version_update() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let version_id = ServiceWorkerVersionId(2);
    let run = RendererServiceWorkerRunIdentity::fresh();
    let scope_url = url("https://example.test/app/");
    let script_url = url("https://example.test/app/worker.js");
    let host = new_running_test_host(version_id, &run);
    {
        let mut state = service.inner.state.lock();
        state.registrations.insert(
            registration_id,
            ServiceWorkerRegistration {
                id: registration_id,
                registration_order: registration_id.as_u64(),
                storage_key: ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
                scope_url: scope_url.clone(),
                script_url: script_url.clone(),
                installing_version_id: None,
                waiting_version_id: Some(version_id),
                active_version_id: None,
                pending_unregistration: false,
                update_via_cache: ServiceWorkerUpdateViaCache::Imports,
                navigation_preload_state: ServiceWorkerNavigationPreloadState::default(),
                last_update_check_time_ms: None,
                pending_register_jobs: HashMap::new(),
                controlled_client_ids: HashSet::new(),
            },
        );
        state.versions.insert(
            version_id,
            ServiceWorkerVersion {
                running_state: ServiceWorkerVersionRunningState::Running { host },
                in_flight_event_count: 1,
                ..service.test_version(
                    registration_id,
                    test_run_owner(version_id, &run),
                    &script_url,
                    &scope_url,
                    ServiceWorkerVersionLifecycleState::Activating,
                )
            },
        );
        state.record_target_created(
            registration_id,
            version_id,
            script_url.clone(),
            scope_url.clone(),
        );
        service.take_target_output_events_for_test();
    }

    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(7),
        owner: test_run_owner(version_id, &run),
        kind: ServiceWorkerLifecycleEventKind::Activate,
        result: Ok(()),
    });

    let activation_events = service.take_target_output_events_for_test();
    assert!(
        activation_events.iter().any(|event| matches!(
            event,
            crate::runtime::RendererServiceWorkerTargetEvent::VersionUpdated {
                version_id: updated_version_id,
                status: crate::runtime::RendererServiceWorkerVersionStatus::Activated,
            } if *updated_version_id == version_id.as_u64()
        )),
        "activate completion should refresh target status to activated: {activation_events:?}"
    );
}
#[test]
fn skip_waiting_update_activation_replaces_previous_active_version() {
    let service = new_service_worker_runtime_service();
    let registration_id = ServiceWorkerRegistrationId(1);
    let active_version_id = ServiceWorkerVersionId(1);
    let waiting_version_id = ServiceWorkerVersionId(2);
    let scope_url = url("https://example.test/app/");
    let active_script_url = url("https://example.test/app/worker-v1.js");
    let waiting_script_url = url("https://example.test/app/worker-v2.js");
    let waiting_run = RendererServiceWorkerRunIdentity::fresh();
    let mut client_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
    let client_id = ServiceWorkerClientId::from_u64_for_test(1);
    let before_activation = {
        let mut state = service.inner.state.lock();
        state.live_clients.insert(
            client_id,
            ServiceWorkerClient {
                id: client_id,
                exposed_id: service_worker_exposed_client_id(client_id),
                creation_url: url("https://example.test/app/page.html"),
                document_url: url("https://example.test/app/page.html"),
                client_type: ServiceWorkerClientType::Window,
                frame_type: ServiceWorkerClientFrameType::TopLevel,
                visibility_state: ServiceWorkerClientVisibilityState::Visible,
                storage_key: ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
                secure_context: true,
                execution_ready: true,
                discarded_or_frozen: false,
                window_document: Some(ServiceWorkerClientDocument::new(
                    crate::native_bridge::WindowDocumentOwner::for_test(0),
                )),
                window_subscription: None,
                endpoint: ServiceWorkerClientEndpoint::Page(client_queue.sender()),
                focused: false,
            },
        );
        state.registrations.insert(
            registration_id,
            ServiceWorkerRegistration {
                id: registration_id,
                registration_order: registration_id.as_u64(),
                storage_key: ServiceWorkerRegistrationKey::storage_key_for_scope_url(&scope_url),
                scope_url: scope_url.clone(),
                script_url: waiting_script_url.clone(),
                installing_version_id: None,
                waiting_version_id: Some(waiting_version_id),
                active_version_id: Some(active_version_id),
                pending_unregistration: false,
                update_via_cache: ServiceWorkerUpdateViaCache::Imports,
                navigation_preload_state: ServiceWorkerNavigationPreloadState::default(),
                last_update_check_time_ms: None,
                pending_register_jobs: HashMap::new(),
                controlled_client_ids: HashSet::from([client_id]),
            },
        );
        state.versions.insert(
            active_version_id,
            service.test_version(
                registration_id,
                ServiceWorkerRunOwner::fresh(active_version_id),
                &active_script_url,
                &scope_url,
                ServiceWorkerVersionLifecycleState::Activated,
            ),
        );
        state.versions.insert(
            waiting_version_id,
            ServiceWorkerVersion {
                in_flight_event_count: 1,
                skip_waiting_requested: true,
                ..service.test_version(
                    registration_id,
                    test_run_owner(waiting_version_id, &waiting_run),
                    &waiting_script_url,
                    &scope_url,
                    ServiceWorkerVersionLifecycleState::Installed,
                )
            },
        );
        let window = state.window_subscription_for_client(client_id).unwrap();
        let snapshot =
            service_worker_registration_snapshot(&state, &state.registrations[&registration_id]);
        state.export_registration(Arc::new(snapshot), Some(&window))
    };

    publish_activating_version_for_test(&service, registration_id, waiting_version_id);
    {
        let state = service.inner.state.lock();
        assert_eq!(
            state
                .registrations
                .get(&registration_id)
                .unwrap()
                .active_version_id,
            Some(waiting_version_id)
        );
        assert_eq!(
            state
                .versions
                .get(&active_version_id)
                .unwrap()
                .lifecycle_state,
            ServiceWorkerVersionLifecycleState::Redundant
        );
    }
    service.finish_lifecycle_event_completed(ServiceWorkerLifecycleCompletion {
        event_id: ServiceWorkerEventId(2),
        owner: test_run_owner(waiting_version_id, &waiting_run),
        kind: ServiceWorkerLifecycleEventKind::Activate,
        result: Ok(()),
    });

    let state = service.inner.state.lock();
    let registration = state.registrations.get(&registration_id).unwrap();
    assert_eq!(registration.active_version_id, Some(waiting_version_id));
    assert_eq!(registration.waiting_version_id, None);
    assert_eq!(
        state
            .versions
            .get(&waiting_version_id)
            .unwrap()
            .lifecycle_state,
        ServiceWorkerVersionLifecycleState::Activated
    );
    assert_eq!(
        state
            .versions
            .get(&active_version_id)
            .unwrap()
            .lifecycle_state,
        ServiceWorkerVersionLifecycleState::Redundant
    );
    drop(state);
    let Some(crate::page_task_queue::RendererServiceWorkerInternalTask::Lifecycle(lifecycle)) =
        client_queue.pop_internal()
    else {
        panic!("publish the active worker before controllerchange");
    };
    let lifecycle = lifecycle.change;
    assert_eq!(
        lifecycle
            .attributes
            .as_ref()
            .unwrap()
            .snapshot
            .active()
            .unwrap()
            .version_id(),
        waiting_version_id
    );
    let [redundant, activating] = lifecycle.worker_states.as_slice() else {
        panic!("publish both the retiring and activating worker states");
    };
    assert_eq!(
        (redundant.version_id, redundant.state),
        (
            active_version_id,
            ServiceWorkerVersionLifecycleState::Redundant
        )
    );
    assert_eq!(
        (activating.version_id, activating.state),
        (
            waiting_version_id,
            ServiceWorkerVersionLifecycleState::Activating
        )
    );
    let waiting_observation = before_activation.waiting.as_ref().unwrap();
    let active_observation = before_activation.active.as_ref().unwrap();
    assert!(redundant.observes(active_observation));
    assert!(activating.observes(waiting_observation));
    assert!(matches!(
        lifecycle.events.as_slice(),
        [
            ServiceWorkerLifecycleClientEvent::WorkerStateChanged(previous),
            ServiceWorkerLifecycleClientEvent::WorkerStateChanged(current),
        ] if Arc::ptr_eq(previous, redundant) && Arc::ptr_eq(current, activating)
    ));

    let Some(crate::page_task_queue::RendererServiceWorkerInternalTask::ControllerChange(
        completion,
    )) = client_queue.pop_internal()
    else {
        panic!("expected replacement controllerchange completion");
    };
    assert_eq!(completion.target.client_id, client_id);
    let controller = completion
        .controller
        .expect("new active worker is the controller");
    assert_eq!(
        controller.snapshot.lifecycle_state(),
        ServiceWorkerVersionLifecycleState::Activating
    );
    assert!(!activating.observes(&controller.observation));

    let Some(crate::page_task_queue::RendererServiceWorkerInternalTask::Lifecycle(lifecycle)) =
        client_queue.pop_internal()
    else {
        panic!("publish activation completion after controllerchange");
    };
    let lifecycle = lifecycle.change;
    assert_eq!(lifecycle.registration_id, registration_id);
    assert!(lifecycle.attributes.is_none());
    let [activated] = lifecycle.worker_states.as_slice() else {
        panic!("publish the worker's completed activation");
    };
    assert_eq!(
        (activated.version_id, activated.state),
        (
            waiting_version_id,
            ServiceWorkerVersionLifecycleState::Activated
        )
    );
    assert!(activated.observes(waiting_observation));
    assert!(activated.observes(&controller.observation));
    assert!(matches!(
        lifecycle.events.as_slice(),
        [ServiceWorkerLifecycleClientEvent::WorkerStateChanged(change)]
            if Arc::ptr_eq(change, activated)
    ));
    assert!(!client_queue.has_ready_task());
}
