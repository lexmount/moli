use super::*;

#[tokio::test(flavor = "current_thread")]
async fn service_worker_register_after_popup_close_settles_without_admitting_work() {
    let mut vm = new_storage_page_task_executor_test_vm(
        "https://closed-service-worker-owner.test/page.html",
    );
    assert_eq!(
        vm.eval(
            r#"
            globalThis.__closedPopupRegistration = "pending";
            let popup = open("about:blank");
            const container = popup.navigator.serviceWorker;
            popup.close();
            const closed = popup.closed;
            popup = null;
            (async () => {
              try {
                await container.register(
                  "https://closed-service-worker-owner.test/worker.js"
                );
                __closedPopupRegistration = "resolved";
              } catch {
                __closedPopupRegistration = "rejected";
              }
            })();
            String(closed)
            "#,
        )
        .expect("retained ServiceWorkerContainer should remain callable after close"),
        "true"
    );
    assert_eq!(
        vm.eval("__closedPopupRegistration")
            .expect("the surviving caller should observe the rejected registration"),
        "rejected",
        "registration after close must settle before its owner cleanup can discard the resolver"
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_service_worker_registration_owners_for_test()
            .is_empty(),
        "a closed popup must not admit a new service worker registration"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn service_worker_register_argument_conversion_closes_popup_before_admission() {
    let mut vm = new_storage_page_task_executor_test_vm(
        "https://closed-service-worker-owner.test/page.html",
    );
    vm.eval(
        r#"
        globalThis.__convertedPopupRegistration = "pending";
        const popup = open("about:blank");
        const container = popup.navigator.serviceWorker;
        const script = {
          toString() {
            popup.close();
            return "https://closed-service-worker-owner.test/worker.js";
          }
        };
        (async () => {
          try {
            await container.register(script);
            __convertedPopupRegistration = "resolved";
          } catch {
            __convertedPopupRegistration = "rejected";
          }
        })();
        "called"
        "#,
    )
    .expect("register argument conversion should be allowed to close its popup");
    assert_eq!(
        vm.eval("__convertedPopupRegistration")
            .expect("the surviving caller should observe the rejected registration"),
        "rejected",
        "request admission must use the popup state after WebIDL conversion"
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_service_worker_registration_owners_for_test()
            .is_empty()
    );
}

#[tokio::test(flavor = "current_thread")]
async fn service_worker_register_after_auxiliary_page_close_settles_without_admitting_work() {
    let mut vm = new_storage_page_task_executor_test_vm(
        "https://closed-service-worker-owner.test/page.html",
    );
    let auxiliary_window = vm
        ._context_host
        .borrow()
        .browser_context_runtime()
        .new_auxiliary_window();
    vm._context_host
        .borrow_mut()
        .bind_auxiliary_window_for_test(Some(auxiliary_window));
    assert_eq!(
        vm.eval(
            r#"
            const container = navigator.serviceWorker;
            close();
            globalThis.__closedPageRegistration = "pending";
            (async () => {
              try {
                await container.register(
                  "https://closed-service-worker-owner.test/worker.js"
                );
                __closedPageRegistration = "resolved";
              } catch {
                __closedPageRegistration = "rejected";
              }
            })();
            String(closed)
            "#,
        )
        .expect("a renderer-owned auxiliary Page should retain its container during close"),
        "true"
    );
    assert_eq!(
        vm.eval("__closedPageRegistration")
            .expect("the closed Page registration should settle"),
        "rejected",
        "a renderer-owned popup uses its Page's top-level service worker owner"
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_service_worker_registration_owners_for_test()
            .is_empty()
    );
}

#[tokio::test(flavor = "current_thread")]
async fn service_worker_register_during_active_auxiliary_beforeunload_keeps_request() {
    let mut vm = new_storage_page_task_executor_test_vm(
        "https://closed-service-worker-owner.test/page.html",
    );
    let auxiliary_window = vm
        ._context_host
        .borrow()
        .browser_context_runtime()
        .new_auxiliary_window();
    vm._context_host
        .borrow_mut()
        .bind_auxiliary_window_for_test(Some(auxiliary_window));
    assert_eq!(
        vm.eval(
            r#"
            globalThis.__beforeunloadWasClosed = "not-called";
            addEventListener("beforeunload", () => {
              __beforeunloadWasClosed = String(closed);
              navigator.serviceWorker.register(
                "https://closed-service-worker-owner.test/worker.js"
              );
            });
            "ready"
            "#,
        )
        .expect("the active auxiliary Page should accept a beforeunload listener"),
        "ready"
    );
    // Enter main's existing lifecycle dispatcher explicitly: close() owner
    // routing is separate from the service worker admission invariant.
    vm.with_default_context_scope(|scope, _| {
        let owner = scope.get_current_context().global(scope);
        crate::context_bootstrap::dispatch_beforeunload_for_runtime_owner(scope, owner);
        Ok(())
    })
    .expect("beforeunload should run while the auxiliary Page is active");
    assert_eq!(vm.eval("__beforeunloadWasClosed").unwrap(), "false");
    let pending = vm
        ._context_host
        .borrow()
        .pending_service_worker_registration_owners_for_test();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].1.dispatch_scope(),
        crate::native_bridge::OwnerDispatchScope::Top,
        "the still-active auxiliary Page must admit its own request during beforeunload"
    );
    assert_eq!(vm.eval("close(); String(closed)").unwrap(), "true");
}

#[test]
fn isolated_realm_destruction_retires_dedicated_worker_without_retiring_local_window() {
    let mut vm = new_storage_test_vm("https://isolated-worker-owner.test/");
    let main_owner = vm
        .current_main_document_task_owner()
        .expect("main document owner");
    let isolated_context_id = vm
        .create_isolated_world("worker-owner", false)
        .expect("isolated world should be created");
    let isolated_context_ptr = {
        let world = vm
            .page_isolated_world_contexts
            .context(isolated_context_id)
            .expect("isolated world should be tracked");
        &world.context as *const _
    };
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(
        isolated_context_ptr,
        |scope, host_ptr| {
            let host = unsafe { &mut *host_ptr };
            let owner = host
                .current_runtime_window_execution_context_binding(scope)
                .expect("isolated Worker should capture its relevant realm");
            let outside_settings_load = host
                .register_dedicated_worker_outside_settings_load(owner.dispatch_scope())
                .expect("isolated Worker should capture its Document script-load authority");
            let creator_storage_key = host
                .active_storage_context(scope, None)
                .storage_key()
                .clone();
            let top_level_site = creator_storage_key.top_level_site().to_owned();
            host.register_loading_worker(
                scope,
                v8::Object::new(scope),
                top_level_site,
                creator_storage_key,
                String::new(),
                moli_fetch::RequestCredentialsMode::SameOrigin,
                None,
                outside_settings_load,
                owner,
            );
            Ok(())
        },
    )
    .expect("isolated Worker should register");
    assert_eq!(
        vm._context_host
            .borrow()
            .worker_execution_contexts_for_test()
            .len(),
        1
    );

    vm.destroy_isolated_world_context(isolated_context_id);

    assert!(
        vm._context_host
            .borrow()
            .worker_execution_contexts_for_test()
            .is_empty(),
        "destroying the Worker relevant realm must terminate the Worker"
    );
    assert_eq!(
        vm.current_main_document_task_owner()
            .map(|owner| owner.local_window_id),
        Some(main_owner.local_window_id),
        "realm retirement must not retire the owning LocalWindow"
    );
}
#[tokio::test(flavor = "current_thread")]
async fn popup_replacement_retires_local_window_owned_dedicated_worker() {
    let mut vm = new_storage_test_vm("https://popup-owner-worker.test/");
    assert_eq!(
        vm.eval(
            r#"
            globalThis.__ownerBoundWorkerPopup = open(
              "about:blank",
              "dedicated-worker-owner-popup"
            );
            __ownerBoundWorkerPopup.location.href = "about:blank?committed";
            String(globalThis.__ownerBoundWorkerPopup !== null)
            "#,
        )
        .expect("popup Worker owner window should open"),
        "true"
    );
    let popup_id = vm
        .take_pending_popup_activations()
        .into_iter()
        .next()
        .and_then(|activation| activation.popup_id())
        .expect("popup Worker owner id");
    let initial_local_window_id = vm
        ._context_host
        .borrow()
        .current_lightweight_popup_local_window_id(popup_id)
        .expect("initial popup LocalWindow owner");

    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
        let previous_popup =
            crate::native_bridge::enter_active_lightweight_popup_scope(scope, popup_id);
        let host = unsafe { &mut *host_ptr };
        let owner = host
            .current_runtime_window_execution_context_binding(scope)
            .expect("popup Worker should capture its LocalWindow");
        let outside_settings_load = host
            .register_dedicated_worker_outside_settings_load(owner.dispatch_scope())
            .expect("popup Worker should capture its Document script-load authority");
        let creator_storage_key = host
            .active_storage_context(scope, None)
            .storage_key()
            .clone();
        let top_level_site = creator_storage_key.top_level_site().to_owned();
        host.register_loading_worker(
            scope,
            v8::Object::new(scope),
            top_level_site,
            creator_storage_key,
            String::new(),
            moli_fetch::RequestCredentialsMode::SameOrigin,
            None,
            outside_settings_load,
            owner,
        );
        crate::native_bridge::restore_active_lightweight_popup_scope(scope, previous_popup);
        Ok(())
    })
    .expect("popup Worker should register");
    assert_eq!(
        vm._context_host
            .borrow()
            .worker_execution_contexts_for_test()
            .into_iter()
            .map(|(_, owner, _)| owner)
            .collect::<Vec<_>>(),
        vec![
            crate::native_bridge::WindowExecutionContextOwner::LightweightPopup {
                popup_id,
                local_window_id: initial_local_window_id,
            }
        ]
    );

    vm.eval(
        r#"
        open("about:blank", "dedicated-worker-owner-popup");
        "replacement-committed"
        "#,
    )
    .expect("named popup replacement should commit");

    assert!(
        vm._context_host
            .borrow()
            .worker_execution_contexts_for_test()
            .is_empty(),
        "popup replacement must actively terminate old-LocalWindow Workers"
    );
}
#[tokio::test(flavor = "current_thread")]
async fn service_worker_window_requests_bind_and_retire_exact_document_owners() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://service-worker-owner.test/page.html",
        &loader,
    );
    let main_owner = vm
        .current_main_document_task_owner()
        .expect("initial main document owner");
    assert!(
        vm._context_host
            .borrow()
            .pending_service_worker_ready_owners_for_test()
            .is_empty(),
        "lazy Navigator bootstrap must not create a service worker ready request"
    );
    vm.eval("void navigator.serviceWorker.ready")
        .expect("top-level service worker ready promise should materialize");
    assert!(
        vm._context_host
            .borrow()
            .pending_service_worker_ready_owners_for_test()
            .into_iter()
            .any(|(_, owner)| owner.owner().frame_document_owner() == Some(main_owner)),
        "the top-level ready promise must bind the initial main document owner"
    );

    vm.eval(
        r#"
        (() => {
          const frame = document.createElement("iframe");
          (document.body || document.documentElement || document).appendChild(frame);
          globalThis.__serviceWorkerOwnerFrame = frame;
        })();
        "frame-ready"
        "#,
    )
    .expect("service worker owner frame should schedule");
    assert_initial_about_blank_child_completed_through_page_for_test(
        &mut vm,
        &loader,
        "service worker container setup",
    )
    .await;
    vm.eval(
        "void globalThis.__serviceWorkerOwnerFrame.contentWindow.navigator.serviceWorker.ready",
    )
    .expect("child service worker ready promise should materialize");

    let child_owner = {
        let host = vm._context_host.borrow();
        let child_handle = host
            .child_browsing_context_handles_in_document_order()
            .into_iter()
            .next()
            .expect("child browsing context");
        host.current_child_document_task_owner(child_handle)
            .expect("child document owner")
    };
    let ready_owners = vm
        ._context_host
        .borrow()
        .pending_service_worker_ready_owners_for_test();
    assert!(
        ready_owners
            .iter()
            .any(|(_, owner)| owner.owner().frame_document_owner() == Some(main_owner)),
        "materializing child ready must not overwrite the main ready resolver"
    );
    assert!(
        ready_owners
            .iter()
            .any(|(_, owner)| owner.owner().frame_document_owner() == Some(child_owner)),
        "child ready must bind the child document owner"
    );
    let (child_ready_request_id, child_ready_owner) = ready_owners
        .iter()
        .copied()
        .find(|(_, owner)| owner.owner().frame_document_owner() == Some(child_owner))
        .expect("child ready request");
    vm.eval(
        r#"
        (() => {
          const child = globalThis.__serviceWorkerOwnerFrame.contentWindow;
          child.__serviceWorkerOwnerReadyScope = "pending";
          child.navigator.serviceWorker.ready.then(registration => {
            child.__serviceWorkerOwnerReadyScope = registration.scope;
          });
        })()
        "#,
    )
    .expect("child ready observer should install");
    let ready_scope = url::Url::parse("https://service-worker-owner.test/").unwrap();
    vm.current_service_worker_task_sender_for_test()
        .send_service_worker_ready(crate::types::ServiceWorkerReadyCompletion {
            request_id: child_ready_request_id,
            document_owner: child_ready_owner.owner(),
            registration:
                crate::service_worker_runtime::ServiceWorkerRegistrationObjectInfo::for_binding_test(
                    crate::service_worker_runtime::ServiceWorkerRegistrationSnapshot::active_for_binding_test(
                        ready_scope.clone(),
                        url::Url::parse("https://service-worker-owner.test/ready-worker.js").unwrap(),
                    ),
                ),
        })
        .expect("owner-bound child ready completion should enter the typed Page source");
    run_page_service_worker_internal_tasks_until_request_consumed_for_test(
        &mut vm,
        &loader,
        PendingServiceWorkerInternalRequestForTest::Ready(child_ready_request_id),
        "owner-bound child ready completion",
    )
    .await;
    assert_eq!(
        vm.eval(
            "globalThis.__serviceWorkerOwnerFrame.contentWindow.__serviceWorkerOwnerReadyScope",
        )
        .expect("child ready result should evaluate"),
        ready_scope.as_str()
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_service_worker_ready_owners_for_test()
            .into_iter()
            .any(|(_, owner)| owner.owner().frame_document_owner() == Some(main_owner)),
        "settling child ready must leave the main ready request pending"
    );

    vm.eval(
        r#"
        (() => {
          const child = globalThis.__serviceWorkerOwnerFrame.contentWindow;
          child.__serviceWorkerOwnerRegisterResult = "pending";
          child.navigator.serviceWorker.register(
            "https://service-worker-owner.test/worker.js"
          ).then(
            () => { child.__serviceWorkerOwnerRegisterResult = "resolved"; },
            error => {
              child.__serviceWorkerOwnerRegisterResult =
                error.name + ":" + error.message;
            }
          );
        })();
        "register-pending"
        "#,
    )
    .expect("child service worker register should schedule");
    let (request_id, register_owner) = vm
        ._context_host
        .borrow()
        .pending_service_worker_registration_owners_for_test()
        .into_iter()
        .next()
        .expect("pending child service worker register");
    assert_eq!(
        register_owner.owner().frame_document_owner(),
        Some(child_owner)
    );
    assert!(register_owner.dispatch_scope().child_window().is_some());

    vm.current_service_worker_task_sender_for_test()
        .send_service_worker_registration(crate::types::ServiceWorkerRegistrationCompletion {
            request_id,
            document_owner: register_owner.owner(),
            result: crate::types::ServiceWorkerRegistrationResult::Register(Err(
                crate::service_worker_runtime::ServiceWorkerRegistrationError::type_error(
                    "forced owner completion",
                ),
            )),
        })
        .expect("owner-bound child register failure should enter the typed Page source");
    run_page_service_worker_internal_tasks_until_request_consumed_for_test(
        &mut vm,
        &loader,
        PendingServiceWorkerInternalRequestForTest::Register(request_id),
        "owner-bound child register failure",
    )
    .await;
    assert_eq!(
        vm.eval(
            r#"
            globalThis.__serviceWorkerOwnerFrame.contentWindow
              .__serviceWorkerOwnerRegisterResult
            "#,
        )
        .expect("child register result should evaluate"),
        "TypeError:forced owner completion"
    );
    assert_eq!(
        vm.eval("typeof globalThis.__serviceWorkerOwnerRegisterResult")
            .expect("main register result should evaluate"),
        "undefined",
        "child completion must not settle through the top-level container realm"
    );

    vm.eval(
        r#"
        (() => {
          const child = globalThis.__serviceWorkerOwnerFrame.contentWindow;
          child.__serviceWorkerOwnerRegistrationScope = "pending";
          child.navigator.serviceWorker.register(
            "https://service-worker-owner.test/bound-worker.js"
          ).then(registration => {
            child.__serviceWorkerOwnerRegistration = registration;
            child.__serviceWorkerOwnerRegistrationScope = registration.scope;
          });
        })();
        "binding-register-pending"
        "#,
    )
    .expect("child registration binding should schedule");
    let (binding_request_id, binding_owner) = vm
        ._context_host
        .borrow()
        .pending_service_worker_registration_owners_for_test()
        .into_iter()
        .next()
        .expect("pending child registration binding");
    assert_eq!(
        binding_owner.owner().frame_document_owner(),
        Some(child_owner)
    );
    let registration_scope = url::Url::parse("https://service-worker-owner.test/").unwrap();
    let registration_snapshot =
        crate::service_worker_runtime::ServiceWorkerRegistrationSnapshot::active_for_binding_test(
            registration_scope.clone(),
            url::Url::parse("https://service-worker-owner.test/bound-worker.js").unwrap(),
        );
    vm.current_service_worker_task_sender_for_test()
        .send_service_worker_registration(crate::types::ServiceWorkerRegistrationCompletion {
            request_id: binding_request_id,
            document_owner: binding_owner.owner(),
            result: crate::types::ServiceWorkerRegistrationResult::Register(Ok(
                crate::service_worker_runtime::ServiceWorkerRegistrationObjectInfo::for_binding_test(registration_snapshot.clone()),
            )),
        })
        .expect("owner-bound child registration should enter the typed Page source");
    run_page_service_worker_internal_tasks_until_request_consumed_for_test(
        &mut vm,
        &loader,
        PendingServiceWorkerInternalRequestForTest::Register(binding_request_id),
        "owner-bound child registration",
    )
    .await;
    assert_eq!(
        vm.eval(
            "globalThis.__serviceWorkerOwnerFrame.contentWindow.__serviceWorkerOwnerRegistrationScope",
        )
        .expect("child registration scope should evaluate"),
        registration_scope.as_str()
    );
    let (_, lifecycle_storage_key) = vm
        ._context_host
        .borrow()
        .service_worker_container_observers_for_test()
        .into_iter()
        .find(|(owner, _)| owner.owner().frame_document_owner() == Some(child_owner))
        .expect("registration lifecycle watcher must retain the child document owner");
    vm.eval(
        r#"
        (() => {
          const child = globalThis.__serviceWorkerOwnerFrame.contentWindow;
          child.__serviceWorkerOwnerLifecycle = "pending";
          child.__serviceWorkerOwnerRegistration.addEventListener(
            "updatefound",
            () => { child.__serviceWorkerOwnerLifecycle = "child:updatefound"; }
          );
        })()
        "#,
    )
    .expect("child lifecycle listener should install");
    vm.current_service_worker_task_sender_for_test()
        .send_service_worker_lifecycle(crate::types::ServiceWorkerLifecycleNotification {
            window: vm
                .service_worker_subscription_for_test(binding_owner.owner())
                .unwrap(),
            storage_key: "wrong-partition".to_owned(),
            change: crate::types::ServiceWorkerRegistrationChange {
                registration_id: registration_snapshot.registration_id(),
                attributes: Some(crate::service_worker_runtime::ServiceWorkerRegistrationObjectInfo::for_binding_test(registration_snapshot.clone())),
                cleared: false,
                worker_states: Vec::new(),
                events: vec![crate::types::ServiceWorkerLifecycleClientEvent::UpdateFound],
            },
        })
        .expect("wrong-partition lifecycle completion should enter the typed Page source");
    run_page_service_worker_internal_task_for_test(
        &mut vm,
        &loader,
        "wrong-partition lifecycle completion",
    )
    .await;
    assert_eq!(
        vm.eval(
            "globalThis.__serviceWorkerOwnerFrame.contentWindow.__serviceWorkerOwnerLifecycle",
        )
        .expect("child lifecycle result should evaluate"),
        "pending",
        "lifecycle notification from another storage partition must not fan out"
    );
    vm.current_service_worker_task_sender_for_test()
        .send_service_worker_lifecycle(crate::types::ServiceWorkerLifecycleNotification {
            window: vm
                .service_worker_subscription_for_test(binding_owner.owner())
                .unwrap(),
            storage_key: lifecycle_storage_key,
            change: crate::types::ServiceWorkerRegistrationChange {
                registration_id: registration_snapshot.registration_id(),
                attributes: Some(crate::service_worker_runtime::ServiceWorkerRegistrationObjectInfo::for_binding_test(registration_snapshot)),
                cleared: false,
                worker_states: Vec::new(),
                events: vec![crate::types::ServiceWorkerLifecycleClientEvent::UpdateFound],
            },
        })
        .expect("owner-bound lifecycle completion should enter the typed Page source");
    run_page_service_worker_internal_task_for_test(
        &mut vm,
        &loader,
        "owner-bound lifecycle completion",
    )
    .await;
    assert_eq!(
        vm.eval(
            "globalThis.__serviceWorkerOwnerFrame.contentWindow.__serviceWorkerOwnerLifecycle",
        )
        .expect("child lifecycle result should evaluate"),
        "child:updatefound",
        "lifecycle notification must dispatch through the child owner scope"
    );
    assert_eq!(
        vm.eval("typeof globalThis.__serviceWorkerOwnerLifecycle")
            .expect("main lifecycle result should evaluate"),
        "undefined"
    );

    vm.eval(
        r#"
        globalThis.__serviceWorkerOwnerFrame.contentWindow.navigator.serviceWorker
          .register("https://service-worker-owner.test/stale-worker.js");
        globalThis.__serviceWorkerOwnerFrame.srcdoc = "<p>replacement child</p>";
        "stale-register-pending"
        "#,
    )
    .expect("old child register and replacement should schedule");
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_service_worker_registration_owners_for_test()
            .len(),
        1
    );
    run_page_realm_prerequisite_then_expected_child_frame_semantic_turn(
        &mut vm,
        &loader,
        ChildFrameSemanticTurnKind::NavigationCommit,
        "child replacement must commit before stale wrapper reuse is tested",
    )
    .await;
    let replacement_child_owner = {
        let host = vm._context_host.borrow();
        let child_handle = host
            .child_browsing_context_handles_in_document_order()
            .into_iter()
            .next()
            .expect("replacement child browsing context");
        host.current_child_document_task_owner(child_handle)
            .expect("replacement child document owner")
    };
    assert_ne!(replacement_child_owner, child_owner);
    assert!(
        vm._context_host
            .borrow()
            .pending_service_worker_registration_owners_for_test()
            .is_empty(),
        "child navigation must retire pending register work from the old document"
    );
    assert!(
        vm._context_host
            .borrow()
            .service_worker_container_observers_for_test()
            .into_iter()
            .all(|(owner, _)| owner.owner().frame_document_owner() != Some(child_owner)),
        "child navigation must retire old registration lifecycle watchers"
    );

    vm.eval(
        r#"
        globalThis.__serviceWorkerOwnerFrame.contentWindow.navigator.serviceWorker
          .register("https://service-worker-owner.test/current-worker.js");
        "current-register-pending"
        "#,
    )
    .expect("replacement child register should schedule");
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_service_worker_registration_owners_for_test()
            .into_iter()
            .map(|(_, owner)| owner.owner().frame_document_owner())
            .collect::<Vec<_>>(),
        vec![Some(replacement_child_owner)]
    );

    vm.eval("document.open(); 'replaced'")
        .expect("main replacement should retire main and descendant service worker owners");
    assert!(
        vm._context_host
            .borrow()
            .pending_service_worker_registration_owners_for_test()
            .is_empty(),
        "detaching the child document must retire its pending register resolver"
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_service_worker_ready_owners_for_test()
            .into_iter()
            .all(|(_, owner)| {
                owner.owner().frame_document_owner() != Some(child_owner)
                    && owner.owner().frame_document_owner() != Some(replacement_child_owner)
            }),
        "replacement must retire ready resolvers for the detached child"
    );
    assert!(
        vm._context_host
            .borrow()
            .service_worker_container_observers_for_test()
            .into_iter()
            .all(|(owner, _)| owner.dispatch_scope()
                == crate::native_bridge::OwnerDispatchScope::Top),
        "replacement must retire container observers for the detached child"
    );
}
#[tokio::test]
async fn script_vm_drop_unregisters_child_service_worker_window_clients() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let (mut vm, browser_context_runtime) =
        new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
            "https://child-client-teardown.test/page.html",
            &loader,
        );

    let created = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement("html"));
  const body = document.body || root.appendChild(document.createElement("body"));
  const frame = document.createElement("iframe");
  body.appendChild(frame);
  return "created";
})()
"#,
        )
        .expect("child frame setup should evaluate");
    assert_eq!(created, "created");
    while vm
        .run_one_oldest_ready_page_task_executor_turn(&loader)
        .await
        .expect("child frame Page task should apply")
    {}
    let child_handle = vm
        ._context_host
        .borrow()
        .child_browsing_context_handle_by_index(0)
        .expect("test iframe should have a child browsing context");
    vm._context_host
        .borrow_mut()
        .register_or_update_service_worker_child_client(child_handle)
        .expect("child frame should register a service worker window client");
    let active_diagnostics = browser_context_runtime
        .service_worker_runtime()
        .diagnostics_snapshot();
    assert_eq!(
        active_diagnostics.live_client_count, 2,
        "top-level page and child frame should both be live window clients before teardown"
    );

    drop(vm);
    let after_drop_diagnostics = browser_context_runtime
        .service_worker_runtime()
        .diagnostics_snapshot();
    assert_eq!(
        after_drop_diagnostics.live_client_count, 0,
        "dropping ScriptVm should unregister top-level and child window clients"
    );
}
