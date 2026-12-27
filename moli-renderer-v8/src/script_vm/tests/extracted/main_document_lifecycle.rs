use super::*;

#[test]
fn main_document_close_updates_interactive_before_returning() {
    let mut vm = new_storage_test_vm("https://main-parser-close.test/");
    finish_main_document_load_for_test(&mut vm);
    assert_eq!(
        vm.eval(
            r#"
            globalThis.closeEvents = [];
            document.open();
            document.write('<!doctype html><p>replacement</p>');
            document.addEventListener('readystatechange', () => {
                closeEvents.push('ready:' + document.readyState);
            });
            document.addEventListener('DOMContentLoaded', () => closeEvents.push('DCL'));
            window.addEventListener('load', () => closeEvents.push('load'));
            closeEvents.push('before:' + document.readyState);
            document.close();
            closeEvents.push('after:' + document.readyState);
            document.close();
            closeEvents.join('|');
            "#,
        )
        .unwrap(),
        "before:loading|ready:interactive|after:interactive"
    );
    let owner = vm.current_main_document_task_owner().unwrap();
    assert!(vm.finish_current_main_document_parsing(owner).is_none());
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_domcontentloaded_transition_is_ready(owner),
        Some(true),
        "the native lifecycle must advance with the observable readiness"
    );
    vm.dispatch_main_document_domcontentloaded_lifecycle(owner);
    vm.dispatch_main_document_window_load_lifecycle(owner)
        .unwrap();
    assert_eq!(
        vm.eval("closeEvents.join('|')").unwrap(),
        "before:loading|ready:interactive|after:interactive|DCL|ready:complete|load"
    );
}

#[test]
fn main_document_close_readiness_listener_can_open_another_stream() {
    let mut vm = new_storage_test_vm("https://main-parser-close-reentry.test/");
    assert_eq!(
        vm.eval(
            r#"
            globalThis.closeEvents = [];
            document.open();
            document.write('<!doctype html><p>first</p>');
            document.addEventListener('readystatechange', () => {
                closeEvents.push('first:' + document.readyState);
                document.open();
                document.write('<!doctype html><p>second</p>');
                document.addEventListener('readystatechange', () => {
                    closeEvents.push('second:' + document.readyState);
                });
            }, {once: true});
            document.close();
            closeEvents.push('after-first:' + document.readyState);
            document.close();
            closeEvents.push('after-second:' + document.readyState);
            closeEvents.push(document.body.textContent);
            closeEvents.join('|');
            "#,
        )
        .unwrap(),
        "first:interactive|after-first:loading|second:interactive|after-second:interactive|second"
    );
}

#[test]
fn main_document_owner_transition_retires_script_vm_local_state_once() {
    let mut vm = new_storage_test_vm("https://main-owner-transition.test/");
    let retired_owner = vm
        .current_main_document_task_owner()
        .expect("initial main document owner");
    vm.pressed_mouse_buttons = 1;

    vm.eval("document.open(); 'replaced'")
        .expect("document.open should commit the replacement owner transaction");

    let current_owner = vm
        .current_main_document_task_owner()
        .expect("replacement main document owner");
    assert_ne!(current_owner, retired_owner);
    assert_eq!(
        vm.pressed_mouse_buttons, 0,
        "runtime turn exit must retire ScriptVm-local input state from the owner transition"
    );
    assert!(
        vm._context_host
            .borrow_mut()
            .take_pending_main_document_owner_transitions()
            .is_empty(),
        "runtime turn exit must claim the replacement transaction exactly once"
    );

    vm.pressed_mouse_buttons = 1;
    vm.refresh_script_vm_local_document_state();
    assert_eq!(
        vm.pressed_mouse_buttons, 1,
        "refresh without a new owner transition must not replay document retirement"
    );
}
#[test]
fn main_document_open_preserves_already_recorded_runtime_binding_calls() {
    let mut vm = new_storage_test_vm("https://main-runtime-binding-owner.test/");
    vm.install_runtime_binding("ownerBoundRuntimeBinding", None, None)
        .expect("main Runtime binding should install");
    let retired_owner = vm
        .current_main_document_task_owner()
        .expect("initial main Runtime binding owner");

    vm.eval(r#"ownerBoundRuntimeBinding("retired-document")"#)
        .expect("initial Runtime binding call");
    vm.page_diagnostics_snapshot()
        .expect("the initial call should enter the Page activity residence");

    vm.eval(
        r#"
        document.open();
        ownerBoundRuntimeBinding("replacement-document");
        document.close();
        "done"
        "#,
    )
    .expect("same-realm document.open Runtime binding sequence should evaluate");

    let current_owner = vm
        .current_main_document_task_owner()
        .expect("replacement main Runtime binding owner");
    assert_ne!(retired_owner.document_id, current_owner.document_id);
    assert_eq!(retired_owner.local_window_id, current_owner.local_window_id);
    let calls = vm.take_runtime_binding_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls
            .iter()
            .map(|call| call.payload.as_str())
            .collect::<Vec<_>>(),
        ["retired-document", "replacement-document"],
        "document.open() must not erase a binding invocation which was already accepted and published as Page activity"
    );
    assert_eq!(calls[0].source, calls[1].source);
}
#[test]
fn main_document_open_rebinds_preserved_isolated_runtime_binding_context() {
    let mut vm = new_storage_test_vm("https://isolated-runtime-binding-owner.test/");
    let isolated_context_id = vm
        .create_isolated_world("runtime-binding-owner", false)
        .expect("main isolated Runtime binding world should be created");
    vm.install_runtime_binding(
        "isolatedOwnerBoundRuntimeBinding",
        None,
        Some(isolated_context_id),
    )
    .expect("isolated Runtime binding should install");
    let retired_owner = vm
        .current_main_document_task_owner()
        .expect("initial isolated Runtime binding document owner");

    vm.exec_in_execution_context(
        isolated_context_id,
        r#"
        isolatedOwnerBoundRuntimeBinding("retired-document");
        document.open();
        isolatedOwnerBoundRuntimeBinding("replacement-document");
        document.close();
        "#,
    )
    .expect("preserved isolated Runtime binding context should execute across document.open");

    let current_owner = vm
        .current_main_document_task_owner()
        .expect("replacement isolated Runtime binding document owner");
    assert_ne!(retired_owner.document_id, current_owner.document_id);
    assert_eq!(retired_owner.local_window_id, current_owner.local_window_id);
    let calls = vm.take_runtime_binding_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls
            .iter()
            .map(|call| call.payload.as_str())
            .collect::<Vec<_>>(),
        ["retired-document", "replacement-document"]
    );
    assert!(
        calls
            .iter()
            .all(|call| call.execution_context_id == isolated_context_id)
    );
    assert_eq!(calls[0].source, calls[1].source);
}
#[tokio::test(flavor = "current_thread")]
async fn main_document_open_preserves_local_window_owned_webcrypto_task_body_authority() {
    let mut vm = new_storage_test_vm("https://main-owner-webcrypto.test/");
    let before_document_owner = vm
        .current_main_document_task_owner()
        .expect("initial main document owner");
    let execution_context_owner = crate::native_bridge::WindowExecutionContextOwner::Frame(
        before_document_owner.local_window_id,
    );
    let completion = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
            let resolver =
                v8::PromiseResolver::new(scope).expect("WebCrypto test resolver should exist");
            let promise = resolver.get_promise(scope);
            let context = scope.get_current_context();
            assert_eq!(
                context.global(scope).set(
                    scope,
                    crate::util::v8str(scope, "__localWindowWebCryptoPromise").into(),
                    promise.into(),
                ),
                Some(true)
            );
            let completion = unsafe { &mut *host_ptr }
                .register_pending_webcrypto_task(scope, resolver)
                .expect("WebCrypto task should capture the current execution context");
            Ok(completion)
        })
        .expect("WebCrypto test task should register");
    vm.eval(
        r#"
        globalThis.__localWindowWebCryptoResult = "pending";
        globalThis.__localWindowWebCryptoPromise.then(value => {
          globalThis.__localWindowWebCryptoResult = String(value);
        });
        "attached"
        "#,
    )
    .expect("WebCrypto test reaction should attach");
    let pending_before_open = vm
        ._context_host
        .borrow()
        .pending_webcrypto_execution_contexts_for_test();
    assert_eq!(pending_before_open.len(), 1);
    assert_eq!(pending_before_open[0].0, execution_context_owner);

    vm.eval(
        r#"
        document.open();
        document.write("<!doctype html><title>replacement</title>");
        document.close();
        "replaced"
        "#,
    )
    .expect("document.open should replace only the Document");

    let after_document_owner = vm
        .current_main_document_task_owner()
        .expect("replacement main document owner");
    assert_eq!(
        after_document_owner.local_window_id, before_document_owner.local_window_id,
        "document.open must preserve the Window execution context"
    );
    assert_ne!(
        after_document_owner.document_id, before_document_owner.document_id,
        "document.open must still rotate the Document owner"
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_webcrypto_execution_contexts_for_test(),
        pending_before_open,
        "document.open must neither retire nor rebind LocalWindow-owned WebCrypto work"
    );

    completion
        .send(Ok(crate::context_bootstrap::WebCryptoTaskResult::Bool(
            true,
        )))
        .expect("preserved WebCrypto completion should enter its production source");
    assert!(
        vm.run_webcrypto_task_body_for_authorization_test()
            .expect("preserved WebCrypto task body should settle")
    );
    assert_eq!(
        vm.eval("globalThis.__localWindowWebCryptoResult")
            .expect("WebCrypto reaction state should remain readable after document.open"),
        "pending",
        "the low-level body authority must leave Promise reactions to the selected-task checkpoint"
    );
    assert_eq!(vm._context_host.borrow().pending_webcrypto_task_count(), 0);
}
#[tokio::test(flavor = "current_thread")]
async fn main_document_open_preserves_local_window_owned_dedicated_worker() {
    let mut vm = new_storage_test_vm("https://main-owner-worker.test/");
    let before_document_owner = vm
        .current_main_document_task_owner()
        .expect("initial main document owner");
    let expected_owner = crate::native_bridge::WindowExecutionContextOwner::Frame(
        before_document_owner.local_window_id,
    );
    let expected_realm = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
            crate::native_bridge::current_runtime_observable_context_token(scope)
                .ok_or_else(|| anyhow::anyhow!("main realm should expose an observable token"))
        })
        .expect("main realm token should be readable");

    vm.eval(
        r#"
        globalThis.__localWindowWorker = new Worker(
          "data:text/javascript,onmessage = () => {}"
        );
        "created"
        "#,
    )
    .expect("main DedicatedWorker should register");
    let workers_before_open = vm
        ._context_host
        .borrow()
        .worker_execution_contexts_for_test();
    assert_eq!(workers_before_open.len(), 1);
    assert_eq!(workers_before_open[0].1, expected_owner);
    assert_eq!(workers_before_open[0].2, expected_realm);

    vm.eval(
        r#"
        document.open();
        document.write("<!doctype html><title>replacement</title>");
        document.close();
        "replaced"
        "#,
    )
    .expect("document.open should replace only the Document");

    let after_document_owner = vm
        .current_main_document_task_owner()
        .expect("replacement main document owner");
    assert_eq!(
        after_document_owner.local_window_id, before_document_owner.local_window_id,
        "document.open must preserve the Window execution context"
    );
    assert_ne!(
        after_document_owner.document_id,
        before_document_owner.document_id
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .worker_execution_contexts_for_test(),
        workers_before_open,
        "document.open must neither retire nor rebind a LocalWindow-owned Worker"
    );

    vm._context_host
        .borrow_mut()
        .forget_worker(workers_before_open[0].0);
}
#[tokio::test(flavor = "current_thread")]
async fn main_document_open_preserves_active_xhr_and_its_wrapper() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_test_vm("https://main-owner-xhr.test/");
    vm.eval("globalThis.__preservedXhrWrapper = new XMLHttpRequest(); 'created'")
        .expect("main XHR wrapper should capture its creation execution context");
    let before_document_owner = vm
        .current_main_document_task_owner()
        .expect("initial main document owner");
    let cancel_handle = moli_fetch::FetchCancelHandle::new();
    let (internal_id, owner, realm_token) = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
            Ok(register_pending_window_xhr_for_test(
                scope,
                unsafe { &mut *host_ptr },
                cancel_handle.clone(),
            ))
        })
        .expect("main XHR should register");
    assert_eq!(
        owner,
        crate::native_bridge::WindowExecutionContextOwner::Frame(
            before_document_owner.local_window_id
        )
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_window_xhr_execution_contexts_for_test(),
        vec![(internal_id, owner, realm_token)]
    );

    vm.eval(
        r#"
        document.open();
        document.write("<!doctype html><title>replacement</title>");
        document.close();
        "replaced"
        "#,
    )
    .expect("document.open should replace only the Document");

    let after_document_owner = vm
        .current_main_document_task_owner()
        .expect("replacement main document owner");
    assert_eq!(
        after_document_owner.local_window_id, before_document_owner.local_window_id,
        "document.open must preserve the XHR-owning LocalWindow"
    );
    assert_ne!(
        after_document_owner.document_id, before_document_owner.document_id,
        "document.open must still rotate Document identity"
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_window_xhr_execution_contexts_for_test(),
        vec![(internal_id, owner, realm_token)],
        "document.open must preserve an active XHR owned by the same LocalWindow"
    );
    assert!(!cancel_handle.is_cancelled());
    assert!(
        vm._context_host
            .borrow_mut()
            .abort_subresource_fetch(internal_id),
        "the preserved XHR must remain in the live request registry"
    );
    assert!(cancel_handle.is_cancelled());

    vm.eval(
        r#"
        __preservedXhrWrapper.open("GET", "data:text/plain,preserved");
        __preservedXhrWrapper.send();
        "queued"
        "#,
    )
    .expect("the same-LocalWindow XHR wrapper should remain usable after document.open");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("the preserved XHR networking task should run");
    assert_eq!(
        vm.eval("__preservedXhrWrapper.responseText")
            .expect("preserved XHR response should be readable"),
        "preserved"
    );
}
#[test]
fn main_document_open_preserves_ordinary_and_keepalive_fetches() {
    let mut vm = new_storage_test_vm("https://main-owner-fetch.test/");
    let before_document_owner = vm
        .current_main_document_task_owner()
        .expect("initial main document owner");
    let (ordinary, keepalive) = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
            let host = unsafe { &mut *host_ptr };
            Ok((
                register_pending_window_fetch_for_test(
                    scope,
                    host,
                    false,
                    PendingWindowFetchTestStage::Pending,
                ),
                register_pending_window_fetch_for_test(
                    scope,
                    host,
                    true,
                    PendingWindowFetchTestStage::Pending,
                ),
            ))
        })
        .expect("main Fetches should register");
    vm.eval(
        r#"
        document.open();
        document.write("<!doctype html><title>replacement</title>");
        document.close();
        "replaced"
        "#,
    )
    .expect("document.open should replace only the Document");

    let after_document_owner = vm
        .current_main_document_task_owner()
        .expect("replacement main document owner");
    assert_eq!(
        after_document_owner.local_window_id, before_document_owner.local_window_id,
        "document.open must preserve the Fetch-owning LocalWindow"
    );
    assert_ne!(
        after_document_owner.document_id, before_document_owner.document_id,
        "document.open must still rotate Document identity"
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_window_fetch_execution_contexts_for_test(),
        vec![
            (ordinary.0, false, Some(ordinary.1), Some(ordinary.2)),
            (keepalive.0, false, Some(keepalive.1), Some(keepalive.2)),
        ],
        "document.open must preserve both Fetches and their JS delivery endpoints"
    );
    assert!(!ordinary.3.is_cancelled());
    assert!(!keepalive.3.is_cancelled());

    assert!(
        vm._context_host
            .borrow_mut()
            .abort_subresource_fetch(ordinary.0),
        "the preserved ordinary Fetch must remain explicitly cancellable"
    );
    assert!(
        vm._context_host
            .borrow_mut()
            .abort_subresource_fetch(keepalive.0)
    );
    assert!(ordinary.3.is_cancelled());
    assert!(keepalive.3.is_cancelled());
}
#[test]
fn main_document_open_fetch_redirect_uses_source_document_csp_report_context() {
    let mut vm = new_storage_test_vm("https://main-fetch-csp-owner.test/source-document");
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::CspReport,
        ),
    );
    let request_url = Url::parse("https://main-fetch-csp-owner.test/accepted").unwrap();
    let final_url = Url::parse("https://redirected-fetch-csp-owner.test/final").unwrap();
    let report_url = Url::parse("https://main-fetch-csp-owner.test/report").unwrap();
    let policy = crate::document_runtime::DocumentPolicyContainer {
        response_content_security_report_only_policies: vec![
            format!("connect-src 'none'; report-uri {report_url}").into(),
        ],
        ..Default::default()
    };
    let registered = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
            Ok(register_pending_window_fetch_with_connect_policy_for_test(
                scope,
                unsafe { &mut *host_ptr },
                false,
                policy,
                request_url.clone(),
            ))
        })
        .expect("main Fetch should capture its source Document CSP context");
    let source_document_owner = registered.4.owner();

    vm.eval(
        r#"
        document.open();
        document.write("<!doctype html><title>replacement</title>");
        document.close();
        globalThis.__replacementFetchCspEvents = 0;
        document.addEventListener("securitypolicyviolation", () => {
          globalThis.__replacementFetchCspEvents += 1;
        });
        "replaced"
        "#,
    )
    .expect("document.open should preserve the Fetch execution context");
    let replacement_owner = vm
        .current_main_document_task_owner()
        .expect("replacement main owner");
    assert_eq!(
        Some(replacement_owner.local_window_id),
        match source_document_owner {
            crate::native_bridge::WindowDocumentOwner::Frame(owner) => {
                Some(owner.local_window_id)
            }
            crate::native_bridge::WindowDocumentOwner::LightweightPopup(_) => None,
        }
    );
    assert_ne!(
        source_document_owner,
        crate::native_bridge::WindowDocumentOwner::Frame(replacement_owner)
    );

    vm.complete_async_subresource_fetch(crate::types::AsyncSubresourceFetchCompletion {
        body_is_null: None,
        internal_id: registered.0,
        request_url: request_url.clone(),
        request_method: "GET".to_owned(),
        request_headers: Vec::new().into(),
        request_body: None,
        response_status_text: Some("OK".to_owned()),
        skip_fetch_security_validation: true,
        response_filter: None,
        network_error_text: None,
        result: Ok(redirected_fetch_response(&request_url, final_url)).into(),
    })
    .expect("source-owned Fetch redirect should complete in the preserved LocalWindow");

    assert_eq!(
        vm.eval("String(globalThis.__replacementFetchCspEvents)")
            .expect("replacement CSP event count"),
        "0",
        "an old Document's redirect violation must not dispatch into its replacement"
    );
    let reports = vm
        ._context_host
        .borrow()
        .pending_window_csp_report_execution_contexts_for_test();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].1, registered.4);
    assert!(!reports[0].2, "CSP report transport must not retain V8");
    assert!(vm.take_network_output().into_items().any(|item| matches!(
        item,
        crate::types::ScriptNetworkOutputItem::SubresourceNetworkRecord(record)
            if record.resource_type() == crate::types::SubresourceResourceType::Fetch
                && matches!(record.outcome(), crate::types::SubresourceNetworkOutcome::Success { .. })
    )));
}
#[test]
fn main_document_open_preserves_accepted_beacon_without_rebind() {
    let mut vm = new_storage_test_vm("https://main-owner-beacon.test/");
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Ping,
        ),
    );
    let before_owner = vm
        .current_main_document_task_owner()
        .expect("initial main document owner");
    assert_eq!(
        vm.eval(
            r#"String(navigator.sendBeacon(
              "https://beacon-execution-context.test/main",
              "payload"
            ))"#,
        )
        .expect("main Beacon should be accepted"),
        "true"
    );
    let accepted = vm
        ._context_host
        .borrow()
        .pending_window_beacon_execution_contexts_for_test();
    assert_eq!(accepted.len(), 1);
    assert!(!accepted[0].2, "accepted Beacon must not retain V8");

    vm.eval(
        r#"
        document.open();
        document.write("<!doctype html><title>replacement</title>");
        document.close();
        "replaced"
        "#,
    )
    .expect("document.open should replace only the Document");
    let after_owner = vm
        .current_main_document_task_owner()
        .expect("replacement main document owner");
    assert_eq!(after_owner.local_window_id, before_owner.local_window_id);
    assert_ne!(after_owner.document_id, before_owner.document_id);
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_window_beacon_execution_contexts_for_test(),
        accepted,
        "document.open must not retire or rebind accepted LocalWindow Beacon work"
    );

    let request_url = Url::parse("https://beacon-execution-context.test/main").unwrap();
    vm.complete_async_subresource_fetch(crate::types::AsyncSubresourceFetchCompletion {
        body_is_null: None,
        internal_id: accepted[0].0,
        request_url: request_url.clone(),
        request_method: "POST".to_owned(),
        request_headers: Vec::new().into(),
        request_body: Some("payload".to_owned().into()),
        response_status_text: Some("No Content".to_owned()),
        skip_fetch_security_validation: false,
        response_filter: None,
        network_error_text: None,
        result: Ok(crate::types::NavigationResponse::from_text_body(
            request_url,
            204,
            Vec::new(),
            String::new(),
        ))
        .into(),
    })
    .expect("accepted main Beacon should complete without entering V8");
    assert!(
        vm._context_host
            .borrow()
            .pending_window_beacon_execution_contexts_for_test()
            .is_empty()
    );
}
#[test]
fn main_document_open_preserves_accepted_csp_report_but_rejects_stale_owner_reuse() {
    let document_url = Url::parse("https://main-owner-csp-report.test/page").unwrap();
    let report_url = Url::parse("https://main-owner-csp-report.test/report").unwrap();
    let violation = test_window_csp_report_violation(&document_url, &report_url);
    let mut vm = new_storage_test_vm(document_url.as_str());
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::CspReport,
        ),
    );
    let before_owner = vm
        .current_main_document_task_owner()
        .expect("initial main CSP report owner");
    vm.queue_content_security_policy_violation_event_best_effort(&violation);
    let accepted = vm
        ._context_host
        .borrow()
        .pending_window_csp_report_execution_contexts_for_test();
    assert_eq!(accepted.len(), 1);
    assert_eq!(
        accepted[0].1.owner(),
        crate::native_bridge::WindowDocumentOwner::Frame(before_owner)
    );
    assert!(!accepted[0].2);

    vm.eval(
        r#"
        document.open();
        document.write("<!doctype html><title>replacement</title>");
        document.close();
        "replaced"
        "#,
    )
    .expect("document.open should rotate the report Document owner");
    let after_owner = vm
        .current_main_document_task_owner()
        .expect("replacement main CSP report owner");
    assert_eq!(after_owner.local_window_id, before_owner.local_window_id);
    assert_ne!(after_owner.document_id, before_owner.document_id);
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_window_csp_report_execution_contexts_for_test(),
        accepted
    );

    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
        crate::network_host::send_content_security_policy_reports_for_window(
            scope,
            unsafe { &mut *host_ptr },
            crate::native_bridge::WindowDocumentTaskTarget::new(
                crate::native_bridge::WindowDocumentOwner::Frame(before_owner),
                crate::native_bridge::OwnerDispatchScope::Top,
            ),
            &violation,
        );
        Ok(())
    })
    .expect("stale main report attempt should be consumed");
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_window_csp_report_execution_contexts_for_test(),
        accepted,
        "old main Document owner must not enqueue a second report after document.open"
    );

    vm.complete_async_subresource_fetch(crate::types::AsyncSubresourceFetchCompletion {
        body_is_null: None,
        internal_id: accepted[0].0,
        request_url: report_url.clone(),
        request_method: "POST".to_owned(),
        request_headers: Vec::new().into(),
        request_body: Some("report".to_owned().into()),
        response_status_text: Some("No Content".to_owned()),
        skip_fetch_security_validation: false,
        response_filter: None,
        network_error_text: None,
        result: Ok(crate::types::NavigationResponse::from_text_body(
            report_url,
            204,
            Vec::new(),
            String::new(),
        ))
        .into(),
    })
    .expect("accepted main CSP report should complete without entering V8");
    assert!(
        vm._context_host
            .borrow()
            .pending_window_csp_report_execution_contexts_for_test()
            .is_empty()
    );
}
#[tokio::test(flavor = "current_thread")]
async fn main_document_replacement_preserves_queued_service_worker_lifecycle() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://service-worker-main-rebind.test/page.html",
        &loader,
    );
    let retired_owner = vm
        .current_main_document_task_owner()
        .expect("initial main document owner");
    vm.eval(
        r#"
        globalThis.__mainServiceWorkerRegistration = null;
        navigator.serviceWorker.register(
          "https://service-worker-main-rebind.test/worker.js"
        ).then(registration => {
          globalThis.__mainServiceWorkerRegistration = registration;
        });
        "register-pending"
        "#,
    )
    .expect("main service worker register should schedule");
    let (request_id, register_owner) = vm
        ._context_host
        .borrow()
        .pending_service_worker_registration_owners_for_test()
        .into_iter()
        .next()
        .expect("pending main service worker register");
    assert_eq!(
        register_owner.owner().frame_document_owner(),
        Some(retired_owner)
    );
    let registration_scope = url::Url::parse("https://service-worker-main-rebind.test/").unwrap();
    let registration_snapshot =
        crate::service_worker_runtime::ServiceWorkerRegistrationSnapshot::active_for_binding_test(
            registration_scope,
            url::Url::parse("https://service-worker-main-rebind.test/worker.js").unwrap(),
        );
    vm.current_service_worker_task_sender_for_test()
        .send_service_worker_registration(crate::types::ServiceWorkerRegistrationCompletion {
            request_id,
            document_owner: register_owner.owner(),
            result: crate::types::ServiceWorkerRegistrationResult::Register(Ok(
                crate::service_worker_runtime::ServiceWorkerRegistrationObjectInfo::for_binding_test(registration_snapshot.clone()),
            )),
        })
        .expect("main service worker registration should enter the typed Page source");
    run_page_service_worker_internal_tasks_until_request_consumed_for_test(
        &mut vm,
        &loader,
        PendingServiceWorkerInternalRequestForTest::Register(request_id),
        "main service worker registration",
    )
    .await;
    vm.eval(
        r#"
        globalThis.__mainServiceWorkerLifecycle = "pending";
        globalThis.__mainServiceWorkerRegistration.addEventListener(
          "updatefound",
          () => { globalThis.__mainServiceWorkerLifecycle = "updatefound"; }
        );
        "listener-ready"
        "#,
    )
    .expect("main lifecycle listener should install");

    let (_, storage_key) = vm
        .service_worker_container_observer_for_test(crate::native_bridge::OwnerDispatchScope::Top)
        .expect("the Window should observe its registration");
    vm.current_service_worker_task_sender_for_test()
        .send_service_worker_lifecycle(crate::types::ServiceWorkerLifecycleNotification {
            window: vm
                .service_worker_subscription_for_test(register_owner.owner())
                .unwrap(),
            storage_key,
            change: crate::types::ServiceWorkerRegistrationChange {
                registration_id: registration_snapshot.registration_id(),
                attributes: Some(crate::service_worker_runtime::ServiceWorkerRegistrationObjectInfo::for_binding_test(registration_snapshot)),
                cleared: false,
                worker_states: Vec::new(),
                events: vec![crate::types::ServiceWorkerLifecycleClientEvent::UpdateFound],
            },
        })
        .expect("queue a lifecycle notification before document.open()");

    vm.eval("document.open(); 'replaced'")
        .expect("main document replacement should commit");
    let current_owner = vm
        .current_main_document_task_owner()
        .expect("replacement Document");
    assert_ne!(current_owner.document_id, retired_owner.document_id);
    assert_eq!(current_owner.local_window_id, retired_owner.local_window_id);
    assert_eq!(
        vm.eval("globalThis.__mainServiceWorkerLifecycle").unwrap(),
        "pending"
    );
    run_page_service_worker_internal_task_for_test(
        &mut vm,
        &loader,
        "queued lifecycle notification",
    )
    .await;
    assert_eq!(
        vm.eval("globalThis.__mainServiceWorkerLifecycle").unwrap(),
        "updatefound"
    );
    assert_eq!(
        vm.eval("__mainServiceWorkerRegistration.active.state")
            .unwrap(),
        "activated"
    );
}

#[test]
fn main_connected_style_event_delays_complete_until_event_task_settles() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_test_vm(
        "https://main-style-lifecycle.test/",
        concat!(
            "<!doctype html><html><head>",
            "<style id='sheet'>body { color: black; }</style>",
            "</head><body></body></html>",
        ),
    );
    vm.replace_document_resource_runtime(&loader);
    vm.exec(
        r#"
        globalThis.__mainStyleLifecycleEvents = [];
        document.getElementById("sheet").addEventListener("load", () => {
          __mainStyleLifecycleEvents.push(`style:${document.readyState}`);
        });
        window.addEventListener("load", () => {
          __mainStyleLifecycleEvents.push(`window:${document.readyState}`);
        });
        "#,
        None,
    )
    .expect("main style lifecycle listeners should install");
    let owner = vm
        .current_main_document_task_owner()
        .expect("main document owner");

    vm.queue_initial_connected_style_loads_for_current_owner();
    let ready = vm
        .take_next_connected_style_event_body_for_test()
        .expect("inline stylesheet should queue one ready element event");
    let ready = ready.into_ready();
    let binding = ready
        .load_event_binding()
        .expect("main style event should retain its exact lifecycle binding");
    assert_eq!(
        binding.element(),
        vm.document_runtime
            .get_element_by_id("sheet")
            .expect("stylesheet link")
    );
    assert_eq!(binding.owner(), owner);

    let interactive = vm
        .finish_current_main_document_parsing(owner)
        .expect("parser EOF should prepare interactive");
    vm.apply_main_document_interactive_lifecycle_action(interactive)
        .expect("interactive transition should apply");
    vm.dispatch_main_document_domcontentloaded_lifecycle(owner);
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_complete_transition_is_ready(owner),
        Some(false),
        "the exact style event binding must delay complete after DOMContentLoaded"
    );

    assert!(vm.dispatch_connected_style_load(ready));
    assert_eq!(
        vm.eval("__mainStyleLifecycleEvents.join('|')")
            .expect("style event trace"),
        "style:interactive",
        "the element event must run before window load"
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_complete_transition_is_ready(owner),
        Some(false),
        "dispatching the event must not release its load delay early"
    );

    assert_eq!(
        vm.settle_connected_style_load(Some(binding)),
        crate::page_task_queue::PageConnectedStyleLoadDelayEffect::ReleasedExactBinding
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_complete_transition_is_ready(owner),
        Some(true),
        "settling the event task must release the exact lifecycle delay"
    );
}
#[tokio::test]
async fn main_static_image_event_delays_complete_and_runs_before_window_load() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://main-image-lifecycle.test/",
        concat!(
            "<!doctype html><html><head></head><body>",
            "<img id='hero' src='data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7'>",
            "</body></html>",
        ),
        &loader,
    );
    vm.exec(
        r#"
        globalThis.__mainImageLifecycleEvents = [];
        document.getElementById("hero").addEventListener("load", () => {
          __mainImageLifecycleEvents.push(`image:${document.readyState}`);
        });
        window.addEventListener("load", () => {
          __mainImageLifecycleEvents.push(`window:${document.readyState}`);
        });
        "#,
        None,
    )
    .expect("main image lifecycle listeners should install");
    let owner = vm
        .current_main_document_task_owner()
        .expect("main document owner");
    let image = vm
        .document_runtime
        .get_element_by_id("hero")
        .expect("static image");

    let interactive = vm
        .finish_current_main_document_parsing(owner)
        .expect("parser EOF should prepare interactive");
    vm.apply_main_document_interactive_lifecycle_action(interactive)
        .expect("interactive transition should register static images");
    let pending = vm
        ._context_host
        .borrow()
        .pending_image_load_event(image)
        .expect("static image should own one pending event");
    assert!(matches!(
        pending.owner(),
        crate::native_bridge::PendingImageLoadEventOwner::Main(binding)
            if binding.owner() == owner
                && binding.element() == image
                && binding.load_delay_token().is_some()
    ));

    vm.dispatch_main_document_domcontentloaded_lifecycle(owner);
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_complete_transition_is_ready(owner),
        Some(false),
        "the image event task must delay complete without a pending-image scan"
    );

    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ImageLoadEvent,
            &loader,
        )
        .await
        .expect("the image event owner turn should run")
    );
    assert_eq!(
        vm.eval("__mainImageLifecycleEvents.join('|')")
            .expect("image event trace"),
        "image:interactive",
        "the image event must be a separate turn before Window load"
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_complete_transition_is_ready(owner),
        Some(true),
        "the image event callback must settle its exact lifecycle delay"
    );
    assert!(
        vm.dispatch_main_document_window_load_lifecycle(owner)
            .expect("main Window load lifecycle should apply")
            .is_none()
    );
    assert_eq!(
        vm.eval("__mainImageLifecycleEvents.join('|')")
            .expect("complete image lifecycle trace"),
        "image:interactive|window:complete",
        "DCL, the image DOM task, and Window load must remain separate ordered turns"
    );
}
#[tokio::test]
async fn main_document_replacement_retires_pending_image_request_sequence() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://main-image-replacement.test/",
        "<!doctype html><html><head></head><body></body></html>",
        &loader,
    );
    vm.exec(
        r#"
        globalThis.__staleMainImageEventCount = 0;
        const image = document.createElement("img");
        image.id = "stale-image";
        image.src = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
        image.addEventListener("load", () => {
          globalThis.__staleMainImageEventCount += 1;
        });
        document.body.appendChild(image);
        "#,
        None,
    )
    .expect("stale main image should queue");
    let retired_owner = vm
        .current_main_document_task_owner()
        .expect("retired main document owner");
    let image = vm
        .document_runtime
        .get_element_by_id("stale-image")
        .expect("stale image handle");
    assert!(
        vm._context_host
            .borrow()
            .pending_image_load_event(image)
            .is_some()
    );

    vm.exec(
        "document.open(); document.write('<!doctype html><p>replacement</p>'); document.close();",
        None,
    )
    .expect("main document replacement should complete");
    let current_owner = vm
        .current_main_document_task_owner()
        .expect("replacement main document owner");
    assert_ne!(retired_owner, current_owner);
    assert!(
        vm._context_host
            .borrow()
            .pending_image_load_event(image)
            .is_none()
    );
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ImageLoadEvent,
            &loader,
        )
        .await
        .expect("stale image task should be consumed without dispatch")
    );
    assert_eq!(
        vm.eval("String(globalThis.__staleMainImageEventCount)")
            .expect("stale image event count"),
        "0"
    );
    assert_eq!(
        vm.current_main_document_task_owner(),
        Some(current_owner),
        "stale image event must not replace or mutate the new owner"
    );
}
#[tokio::test]
async fn main_image_network_terminal_queues_later_load_event_and_retires_delay() {
    let (image_url, request_rx, release_tx, server) = spawn_gated_image_resource_server(200).await;
    let document_url = image_url.replace("/image.png", "/page");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&document_url, &loader);

    vm.eval(&format!(
        r#"
(() => {{
  globalThis.__networkImageEvents = [];
  const image = document.createElement("img");
  image.id = "network-image";
  image.addEventListener("load", () => __networkImageEvents.push("load:" + image.complete));
  image.addEventListener("error", () => __networkImageEvents.push("error:" + image.complete));
  image.src = {image_url:?};
  (document.body || document.documentElement || document).appendChild(image);
}})()
"#
    ))
    .expect("network image setup should evaluate");
    let image = vm
        .document_runtime
        .get_element_by_id("network-image")
        .expect("network image handle");
    let pending = vm
        ._context_host
        .borrow()
        .pending_image_load_event(image)
        .expect("network image sequence");
    assert!(pending.network_request_id().is_some());
    assert!(matches!(
        pending.owner(),
        crate::native_bridge::PendingImageLoadEventOwner::Main(binding)
            if binding.element() == image && binding.load_delay_token().is_some()
    ));

    let request = request_rx.await.expect("image request should arrive");
    let request_lower = request.to_ascii_lowercase();
    assert!(request.starts_with("GET /image.png HTTP/1.1"));
    assert!(request_lower.contains("sec-fetch-dest: image"));
    assert!(request_lower.contains("sec-fetch-mode: no-cors"));
    assert!(request_lower.contains("accept: image/avif,image/webp"));
    assert_eq!(
        vm.eval("JSON.stringify({events: __networkImageEvents, complete: document.getElementById('network-image').complete})")
            .expect("pre-terminal image state"),
        r#"{"events":[],"complete":false}"#
    );

    release_tx.send(()).expect("release image response");
    wait_for_one_page_resource_completion_executor_test_turn(
        &mut vm,
        "main image network completion",
    )
    .await;
    assert_eq!(
        vm.eval("__networkImageEvents.join('|')")
            .expect("image completion trace"),
        "",
        "resource completion may only enqueue the image event follow-up"
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_image_load_event(image)
            .is_some()
    );
    wait_for_image_load_event_executor_test_task(&mut vm, "network image decode completion").await;

    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ImageLoadEvent,
            &loader,
        )
        .await
        .expect("network image load event turn")
    );
    assert_eq!(
        vm.eval("__networkImageEvents.join('|')")
            .expect("image load trace"),
        "load:true"
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_image_load_event(image)
            .is_none()
    );
    server.await.expect("image server should finish");
}
#[tokio::test]
async fn main_image_http_failure_dispatches_error_only_on_later_event_turn() {
    let (image_url, request_rx, release_tx, server) = spawn_gated_image_resource_server(404).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        &image_url.replace("/image.png", "/page"),
        &loader,
    );

    vm.eval(&format!(
        r#"
(() => {{
  globalThis.__failedImageEvents = [];
  const image = document.createElement("img");
  image.id = "failed-image";
  image.onload = () => __failedImageEvents.push("load");
  image.onerror = () => __failedImageEvents.push("error:" + image.complete);
  image.src = {image_url:?};
  (document.body || document.documentElement || document).appendChild(image);
}})()
"#
    ))
    .expect("failed image setup should evaluate");
    let image = vm
        .document_runtime
        .get_element_by_id("failed-image")
        .expect("failed image handle");
    request_rx
        .await
        .expect("failed image request should arrive");
    release_tx.send(()).expect("release failed image response");
    wait_for_one_page_resource_completion_executor_test_turn(
        &mut vm,
        "failed image network completion",
    )
    .await;
    assert_eq!(
        vm.eval("__failedImageEvents.join('|')")
            .expect("failed image completion trace"),
        ""
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_image_load_event(image)
            .is_some()
    );

    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ImageLoadEvent,
            &loader,
        )
        .await
        .expect("failed image error event turn")
    );
    assert_eq!(
        vm.eval("__failedImageEvents.join('|')")
            .expect("failed image event trace"),
        "error:true"
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_image_load_event(image)
            .is_none()
    );
    server.await.expect("failed image server should finish");
}
#[tokio::test]
async fn main_image_source_restart_cancels_exact_request_and_drops_stale_terminal() {
    let (image_url, request_rx, release_tx, server) = spawn_gated_image_resource_server(200).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_image_fetch_enabled(true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        &image_url.replace("/image.png", "/page"),
        &loader,
    );

    vm.eval(&format!(
        r#"
(() => {{
  globalThis.__restartedImageEvents = [];
  const image = document.createElement("img");
  image.id = "restarted-image";
  image.onload = () => __restartedImageEvents.push("load:" + image.currentSrc);
  image.onerror = () => __restartedImageEvents.push("error");
  image.src = {image_url:?};
  (document.body || document.documentElement || document).appendChild(image);
}})()
"#
    ))
    .expect("network image restart setup should evaluate");
    let image = vm
        .document_runtime
        .get_element_by_id("restarted-image")
        .expect("restarted image handle");
    let first = vm
        ._context_host
        .borrow()
        .pending_image_load_event(image)
        .expect("first image sequence");
    let first_request_id = first
        .network_request_id()
        .expect("first image sequence should bind its request");
    request_rx.await.expect("first image request should arrive");

    vm.eval(
        "document.getElementById('restarted-image').src = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';",
    )
    .expect("replacement image source should evaluate");
    let second = vm
        ._context_host
        .borrow()
        .pending_image_load_event(image)
        .expect("replacement image sequence");
    assert_ne!(first.id(), second.id());
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_subresource_request_count(),
        0,
        "source restart must cancel the exact pending image request"
    );

    vm.complete_async_subresource_fetch(crate::types::AsyncSubresourceFetchCompletion {
        body_is_null: None,
        internal_id: first_request_id,
        request_url: Url::parse(&image_url).expect("image request URL"),
        request_method: "GET".to_owned(),
        request_headers: Vec::new().into(),
        request_body: None,
        response_status_text: None,
        skip_fetch_security_validation: false,
        response_filter: None,
        network_error_text: None,
        result: Err("stale cancelled image completion".to_owned()).into(),
    })
    .expect("stale cancelled image completion should be harmless");
    wait_for_image_load_event_executor_test_task(&mut vm, "replacement image decode completion")
        .await;
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ImageLoadEvent,
            &loader,
        )
        .await
        .expect("replacement image event turn")
    );
    assert!(
        vm.eval("__restartedImageEvents.join('|')")
            .expect("replacement image trace")
            .starts_with("load:data:image/gif")
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_image_load_event(image)
            .is_none()
    );

    release_tx.send(()).expect("release cancelled image server");
    server.await.expect("cancelled image server should finish");
}
#[tokio::test]
async fn main_static_media_load_delays_complete_until_loadeddata_owner_turn() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://main-media-lifecycle.test/",
        concat!(
            "<!doctype html><html><head></head><body>",
            "<video id='clip' src='data:video/webm;base64,AA=='>",
            "</video></body></html>",
        ),
        &loader,
    );
    vm.exec(
        r#"
        globalThis.__mainMediaLifecycleEvents = [];
        const clip = document.getElementById("clip");
        for (const type of ["loadstart", "loadedmetadata", "loadeddata", "canplay", "canplaythrough", "progress", "suspend"]) {
          clip.addEventListener(type, () => {
            __mainMediaLifecycleEvents.push(`${type}:${document.readyState}`);
          });
        }
        window.addEventListener("load", () => {
          __mainMediaLifecycleEvents.push(`window:${document.readyState}`);
        });
        "#,
        None,
    )
    .expect("main media lifecycle listeners should install");
    let owner = vm
        .current_main_document_task_owner()
        .expect("main document owner");
    let media = vm
        .document_runtime
        .get_element_by_id("clip")
        .expect("static media element");

    let interactive = vm
        .finish_current_main_document_parsing(owner)
        .expect("parser EOF should prepare interactive");
    vm.apply_main_document_interactive_lifecycle_action(interactive)
        .expect("interactive transition should register static media");
    vm.eval("void 0")
        .expect("static media selection should reach stable state");
    let pending = vm
        ._context_host
        .borrow()
        .pending_media_load_sequence(media)
        .expect("static media should own one pending sequence");
    assert!(matches!(
        pending.load_delay(),
        Some(crate::native_bridge::PendingMediaLoadDelay::Main(binding)) if binding.owner() == owner
            && binding.element() == media
            && binding.load_delay_token().is_some()
    ));

    vm.dispatch_main_document_domcontentloaded_lifecycle(owner);
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_complete_transition_is_ready(owner),
        Some(false),
        "media resource selection must delay complete without blocking DOMContentLoaded"
    );

    run_next_page_media_element_event_for_test(&mut vm, &loader, "loadstart owner turn").await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "durationchange owner turn").await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "resize owner turn").await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "loadedmetadata owner turn").await;
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_complete_transition_is_ready(owner),
        Some(false),
        "metadata must not release the media delay"
    );
    run_next_page_media_element_event_for_test(&mut vm, &loader, "loadeddata owner turn").await;
    assert_eq!(
        vm.eval("__mainMediaLifecycleEvents.join('|')")
            .expect("main media event trace"),
        "loadstart:interactive|loadedmetadata:interactive|loadeddata:interactive"
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_complete_transition_is_ready(owner),
        Some(true),
        "loadeddata dispatch must settle the exact media delay"
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_media_load_sequence(media)
            .expect("canplay continuation should remain queued")
            .load_delay()
            .is_none()
    );

    run_next_page_media_element_event_for_test(&mut vm, &loader, "canplay owner turn").await;
    assert!(
        vm._context_host
            .borrow()
            .pending_media_load_sequence(media)
            .is_some(),
        "canplay must leave the terminal event owned by this sequence"
    );
    assert_eq!(
        vm.eval("__mainMediaLifecycleEvents.some(event => event.startsWith('canplaythrough:'))")
            .unwrap(),
        "false"
    );
    run_next_page_media_element_event_for_test(&mut vm, &loader, "canplaythrough owner turn").await;
    assert_eq!(
        vm.eval("__mainMediaLifecycleEvents.at(-1).startsWith('canplaythrough:')")
            .unwrap(),
        "true"
    );
    for event_type in ["progress", "suspend"] {
        run_next_page_media_element_event_for_test(&mut vm, &loader, event_type).await;
        assert_eq!(
            vm.eval(&format!(
                "__mainMediaLifecycleEvents.at(-1).startsWith('{event_type}:')"
            ))
            .unwrap(),
            "true"
        );
    }
    assert!(
        vm._context_host
            .borrow()
            .pending_media_load_sequence(media)
            .is_none(),
        "the terminal media event must retire the sequence"
    );
}
#[tokio::test]
async fn main_media_source_mutation_replaces_sequence_without_stale_settlement() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://main-media-source-restart.test/",
        "<!doctype html><html><head></head><body><video id='clip'></video></body></html>",
        &loader,
    );
    vm.exec(
        r#"
        globalThis.__mainMediaRestartEvents = [];
        const clip = document.getElementById("clip");
        for (const type of ["abort", "emptied", "loadstart", "loadedmetadata", "loadeddata", "canplay"]) {
          clip.addEventListener(type, () => __mainMediaRestartEvents.push(type));
        }
        clip.setAttribute("src", "data:video/webm;base64,AA==");
        "#,
        None,
    )
    .expect("first media source should queue");
    let owner = vm
        .current_main_document_task_owner()
        .expect("main document owner");
    let media = vm
        .document_runtime
        .get_element_by_id("clip")
        .expect("media element");
    let first = vm
        ._context_host
        .borrow()
        .pending_media_load_sequence(media)
        .expect("first source sequence");

    vm.exec(
        "document.getElementById('clip').setAttribute('src', 'data:video/webm;base64,AQ==');",
        None,
    )
    .expect("second media source should replace the sequence");
    let second = vm
        ._context_host
        .borrow()
        .pending_media_load_sequence(media)
        .expect("second source sequence");
    assert_ne!(first.id(), second.id());

    let interactive = vm
        .finish_current_main_document_parsing(owner)
        .expect("parser EOF should prepare interactive");
    vm.apply_main_document_interactive_lifecycle_action(interactive)
        .expect("interactive transition should apply");
    vm.dispatch_main_document_domcontentloaded_lifecycle(owner);
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_complete_transition_is_ready(owner),
        Some(false)
    );

    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "stale first-source task should be consumed",
    )
    .await;
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_media_load_sequence(media)
            .expect("new sequence must survive the stale callback")
            .id(),
        second.id()
    );
    assert_eq!(
        vm.eval("__mainMediaRestartEvents.join('|')")
            .expect("media restart event trace"),
        ""
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_complete_transition_is_ready(owner),
        Some(false),
        "the stale callback must not settle the replacement sequence"
    );

    run_next_page_media_element_event_for_test(&mut vm, &loader, "source restart abort").await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "source restart emptied").await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "new loadstart owner turn").await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "new durationchange owner turn")
        .await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "new resize owner turn").await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "new loadedmetadata owner turn")
        .await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "new loadeddata owner turn").await;
    assert_eq!(
        vm.eval("__mainMediaRestartEvents.join('|')")
            .expect("new media event trace"),
        "abort|emptied|loadstart|loadedmetadata|loadeddata"
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_complete_transition_is_ready(owner),
        Some(true)
    );

    vm.exec(
        "document.getElementById('clip').removeAttribute('src');",
        None,
    )
    .expect("removing src should preserve the in-flight media load");
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_media_load_sequence(media)
            .expect("removing src should preserve the canplay continuation")
            .id(),
        second.id()
    );
    vm.exec("document.getElementById('clip').load();", None)
        .expect("explicit load should cancel the canplay continuation");
    assert!(
        vm._context_host
            .borrow()
            .pending_media_load_sequence(media)
            .is_none()
    );
    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "cancelled canplay task should be consumed",
    )
    .await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "explicit load abort").await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "explicit load emptied").await;
    assert_eq!(
        vm.eval("__mainMediaRestartEvents.join('|')")
            .expect("cancelled media event trace"),
        "abort|emptied|loadstart|loadedmetadata|loadeddata|abort|emptied"
    );
}
#[tokio::test]
async fn main_media_network_terminal_drives_readiness_on_later_event_turns() {
    let (media_url, request_rx, release_tx, server) = spawn_gated_media_resource_server(200).await;
    let document_url = media_url.replace("/media", "/page");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_optional_resource_fetch_enabled(crate::types::SubresourceResourceType::Video, true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&document_url, &loader);

    vm.eval(&format!(
        r#"
(() => {{
  globalThis.__networkMediaEvents = [];
  const media = document.createElement("video");
  media.id = "network-media";
  for (const type of ["loadstart", "loadedmetadata", "loadeddata", "canplay",
                      "canplaythrough", "progress", "suspend", "error"]) {{
    media.addEventListener(type, () => __networkMediaEvents.push(type));
  }}
  media.src = {media_url:?};
  (document.body || document.documentElement || document).appendChild(media);
}})()
"#
    ))
    .expect("network media setup should evaluate");

    let request = request_rx.await.expect("media request should arrive");
    assert!(request.starts_with("GET /media HTTP/1.1"));
    assert!(
        request
            .to_ascii_lowercase()
            .contains("sec-fetch-dest: video")
    );
    assert!(
        request
            .to_ascii_lowercase()
            .contains("sec-fetch-mode: no-cors")
    );
    run_next_page_media_element_event_for_test(&mut vm, &loader, "network media loadstart turn")
        .await;
    let snapshot = r#"(() => {
      const media = document.getElementById('network-media');
      return JSON.stringify({events: __networkMediaEvents, ready: media.readyState, network: media.networkState});
    })()"#;
    assert_eq!(
        vm.eval(snapshot)
            .expect("pre-terminal media state should evaluate"),
        r#"{"events":["loadstart"],"ready":0,"network":2}"#,
        "loadstart must not synthesize media readiness before the network terminal"
    );
    assert!(
        !vm.apply_one_page_resource_terminal_owner_admission()
            .expect("pre-terminal media resource source should be readable")
    );

    release_tx.send(()).expect("release media response");
    wait_for_one_page_resource_completion_executor_test_turn(&mut vm, "media network completion")
        .await;
    assert_eq!(
        vm.eval("__networkMediaEvents.join('|')")
            .expect("media events after network completion should evaluate"),
        "loadstart",
        "resource completion may only enqueue the media event follow-up"
    );

    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "network media durationchange turn",
    )
    .await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "network media resize turn").await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "network media metadata turn")
        .await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "network media data turn").await;
    run_next_page_media_element_event_for_test(&mut vm, &loader, "network media canplay turn")
        .await;
    assert_eq!(
        vm.eval(snapshot)
            .expect("playable media state should evaluate"),
        r#"{"events":["loadstart","loadedmetadata","loadeddata","canplay"],"ready":4,"network":2}"#
    );
    for phase in ["canplaythrough", "progress", "suspend"] {
        run_next_page_media_element_event_for_test(&mut vm, &loader, phase).await;
    }
    assert_eq!(
        vm.eval(snapshot)
            .expect("terminal media state should evaluate"),
        r#"{"events":["loadstart","loadedmetadata","loadeddata","canplay","canplaythrough","progress","suspend"],"ready":4,"network":1}"#
    );
    server.await.expect("media server should finish");
}
#[tokio::test]
async fn main_media_http_failure_dispatches_error_later_and_retires_delay() {
    let (media_url, request_rx, release_tx, server) = spawn_gated_media_resource_server(404).await;
    let document_url = media_url.replace("/media", "/page");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_optional_resource_fetch_enabled(crate::types::SubresourceResourceType::Audio, true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&document_url, &loader);

    vm.eval(&format!(
        r#"
(() => {{
  globalThis.__failedMediaEvents = [];
  const media = document.createElement("audio");
  media.id = "failed-media";
  for (const type of ["loadstart", "loadedmetadata", "loadeddata", "canplay", "error"]) {{
    media.addEventListener(type, () => __failedMediaEvents.push(type));
  }}
  media.src = {media_url:?};
  (document.body || document.documentElement || document).appendChild(media);
}})()
"#
    ))
    .expect("failed media setup should evaluate");
    let media = vm
        .document_runtime
        .get_element_by_id("failed-media")
        .expect("failed media handle");
    assert!(
        vm._context_host
            .borrow()
            .pending_media_load_sequence(media)
            .is_some(),
        "network media must own a lifecycle delay before completion"
    );
    let request = request_rx
        .await
        .expect("failed media request should arrive");
    assert!(
        request
            .to_ascii_lowercase()
            .contains("sec-fetch-dest: audio")
    );
    run_next_page_media_element_event_for_test(&mut vm, &loader, "failed media loadstart turn")
        .await;
    release_tx.send(()).expect("release failed media response");
    wait_for_one_page_resource_completion_executor_test_turn(
        &mut vm,
        "failed media network completion",
    )
    .await;
    assert_eq!(
        vm.eval("__failedMediaEvents.join('|')")
            .expect("failed media completion trace should evaluate"),
        "loadstart",
        "network failure must not dispatch the element error inline"
    );

    run_next_page_media_element_event_for_test(&mut vm, &loader, "failed media error turn").await;
    assert_eq!(
        vm.eval(
            "JSON.stringify({events: __failedMediaEvents, ready: document.getElementById('failed-media').readyState, network: document.getElementById('failed-media').networkState})"
        )
        .expect("failed media terminal state should evaluate"),
        r#"{"events":["loadstart","error"],"ready":0,"network":3}"#
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_media_load_sequence(media)
            .is_none(),
        "the error event turn must settle and retire the exact lifecycle sequence"
    );
    server.await.expect("failed media server should finish");
}
#[tokio::test]
async fn main_media_source_restart_cancels_exact_network_request_and_stale_terminal() {
    let (media_url, request_rx, release_tx, server) = spawn_gated_media_resource_server(200).await;
    let document_url = media_url.replace("/media", "/page");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_optional_resource_fetch_enabled(crate::types::SubresourceResourceType::Video, true);
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&document_url, &loader);

    vm.eval(&format!(
        r#"
(() => {{
  globalThis.__restartedNetworkMediaEvents = [];
  const media = document.createElement("video");
  media.id = "restarted-network-media";
  for (const type of ["abort", "emptied", "loadstart", "loadedmetadata", "loadeddata", "canplay", "error"]) {{
    media.addEventListener(type, () => __restartedNetworkMediaEvents.push(type));
  }}
  media.src = {media_url:?};
  (document.body || document.documentElement || document).appendChild(media);
}})()
"#
    ))
    .expect("network media restart setup should evaluate");
    let media = vm
        .document_runtime
        .get_element_by_id("restarted-network-media")
        .expect("restarted network media handle");
    let first = vm
        ._context_host
        .borrow()
        .pending_media_load_sequence(media)
        .expect("first network media sequence");
    let first_request_id = first
        .network_request_id()
        .expect("first media sequence should bind its exact network request");
    request_rx.await.expect("first media request should arrive");
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_subresource_request_count(),
        1
    );

    vm.eval(
        "document.getElementById('restarted-network-media').src = 'data:video/webm;base64,AQ==';",
    )
    .expect("replacement media source should evaluate");
    let second = vm
        ._context_host
        .borrow()
        .pending_media_load_sequence(media)
        .expect("replacement media sequence");
    assert_ne!(first.id(), second.id());
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_subresource_request_count(),
        0,
        "source restart must cancel and remove the exact pending media request"
    );

    vm.complete_async_subresource_fetch(crate::types::AsyncSubresourceFetchCompletion {
        body_is_null: None,
        internal_id: first_request_id,
        request_url: Url::parse(&media_url).expect("media request URL"),
        request_method: "GET".to_owned(),
        request_headers: Vec::new().into(),
        request_body: None,
        response_status_text: None,
        skip_fetch_security_validation: false,
        response_filter: None,
        network_error_text: None,
        result: Err("stale cancelled media completion".to_owned()).into(),
    })
    .expect("stale cancelled media completion should be harmless");

    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "stale first media loadstart task",
    )
    .await;
    assert_eq!(
        vm.eval("__restartedNetworkMediaEvents.join('|')")
            .expect("stale media callback trace should evaluate"),
        ""
    );
    for phase in [
        "abort",
        "emptied",
        "loadstart",
        "durationchange",
        "resize",
        "loadedmetadata",
        "loadeddata",
        "canplay",
    ] {
        run_next_page_media_element_event_for_test(
            &mut vm,
            &loader,
            &format!("replacement media {phase} turn"),
        )
        .await;
    }
    assert_eq!(
        vm.eval("__restartedNetworkMediaEvents.join('|')")
            .expect("replacement media trace should evaluate"),
        "abort|emptied|loadstart|loadedmetadata|loadeddata|canplay"
    );
    release_tx.send(()).expect("release cancelled media server");
    server.await.expect("cancelled media server should finish");
}
#[tokio::test]
async fn main_media_source_mutations_preserve_selection_until_explicit_load() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://main-media-source-child.test/",
        concat!(
            "<!doctype html><html><head></head><body>",
            "<video id='clip'><source id='source' src='data:video/webm;base64,AA=='></video>",
            "</body></html>",
        ),
        &loader,
    );
    vm.exec(
        r#"
        globalThis.__sourceChildMediaEvents = [];
        const clip = document.getElementById("clip");
        for (const type of ["loadstart", "loadedmetadata", "loadeddata", "canplay"]) {
          clip.addEventListener(type, () => __sourceChildMediaEvents.push(type));
        }
        "#,
        None,
    )
    .expect("source child media listeners should install");
    let owner = vm
        .current_main_document_task_owner()
        .expect("main document owner");
    let interactive = vm
        .finish_current_main_document_parsing(owner)
        .expect("parser EOF should prepare interactive");
    vm.apply_main_document_interactive_lifecycle_action(interactive)
        .expect("interactive should select the source child");
    vm.eval("void 0")
        .expect("source child selection should reach stable state");
    let media = vm
        .document_runtime
        .get_element_by_id("clip")
        .expect("source child media handle");
    let first = vm
        ._context_host
        .borrow()
        .pending_media_load_sequence(media)
        .expect("source child should create a parent media sequence");

    vm.exec(
        "document.getElementById('source').src = 'data:video/webm;base64,AQ==';",
        None,
    )
    .expect("source child src should be writable");
    let current = vm
        ._context_host
        .borrow()
        .pending_media_load_sequence(media)
        .expect("source child mutation should preserve the parent sequence");
    assert_eq!(first.id(), current.id());
    for phase in [
        "loadstart",
        "durationchange",
        "resize",
        "loadedmetadata",
        "loadeddata",
        "canplay",
        "canplaythrough",
    ] {
        run_next_page_media_element_event_for_test(
            &mut vm,
            &loader,
            &format!("source child media {phase} turn"),
        )
        .await;
    }
    assert_eq!(
        vm.eval("__sourceChildMediaEvents.join('|')")
            .expect("source child media trace should evaluate"),
        "loadstart|loadedmetadata|loadeddata|canplay"
    );

    vm.exec(
        r#"
        const source = document.getElementById("source");
        source.remove();
        const replacement = document.createElement("source");
        replacement.src = "data:video/webm;base64,Ag==";
        document.getElementById("clip").appendChild(replacement);
        "#,
        None,
    )
    .expect("source child replacement should be possible while media is ready");
    assert!(
        vm._context_host
            .borrow()
            .pending_media_load_sequence(media)
            .is_none(),
        "replacing a source child must preserve the loaded media"
    );
    assert_eq!(
        vm.eval("document.getElementById('clip').currentSrc")
            .expect("current source should be readable"),
        "data:video/webm;base64,AA=="
    );
    vm.exec("document.getElementById('clip').load();", None)
        .expect("explicit load should restart resource selection");
    let replacement = vm
        ._context_host
        .borrow()
        .pending_media_load_sequence(media)
        .expect("explicit load should select the replacement source");
    assert_ne!(first.id(), replacement.id());
    assert_eq!(
        vm.eval("document.getElementById('clip').currentSrc")
            .expect("replacement source should be readable"),
        "data:video/webm;base64,Ag=="
    );
}
#[tokio::test]
async fn main_static_text_track_starts_at_interactive_before_window_load() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://main-track-lifecycle.test/",
        concat!(
            "<!doctype html><html><head></head><body><video>",
            "<track id='captions' default ",
            "src='data:text/vtt,WEBVTT%0A%0A00%3A00%3A00.000%20--%3E%2000%3A00%3A01.000%0Ahello'>",
            "</video></body></html>",
        ),
        &loader,
    );
    vm.exec(
        r#"
        globalThis.__mainTrackLifecycleEvents = [];
        const captions = document.getElementById("captions");
        captions.addEventListener("load", () => {
          __mainTrackLifecycleEvents.push(`track:${document.readyState}`);
        });
        void captions.parentElement.textTracks;
        "#,
        None,
    )
    .expect("main text-track lifecycle listener should install");
    let owner = vm
        .current_main_document_task_owner()
        .expect("main document owner");
    let interactive = vm
        .finish_current_main_document_parsing(owner)
        .expect("parser EOF should prepare interactive");
    vm.apply_main_document_interactive_lifecycle_action(interactive)
        .expect("interactive transition should seed static text tracks");

    run_page_text_track_selection_for_test(&mut vm, &loader).await;
    assert!(
        vm.run_next_media_element_event_of_kind_for_test(
            crate::page_task_queue::RendererPageMediaElementEventTaskKind::Playback,
            &loader,
        )
        .await
        .expect("default selection should queue one change event")
    );
    assert!(
        !vm.run_one_media_element_event_executor_turn(&loader)
            .await
            .expect("duplicate selection probe"),
        "parser insertion and interactive discovery must coalesce selection for the same media"
    );
    assert!(
        vm.run_one_text_track_networking_task_executor_turn(&loader)
            .await
            .expect("track load-start networking turn")
    );
    assert!(
        vm.run_one_text_track_networking_task_executor_turn(&loader)
            .await
            .expect("track terminal networking turn")
    );
    assert_eq!(
        vm.eval("__mainTrackLifecycleEvents.join('|')")
            .expect("main track event trace"),
        "track:interactive",
        "static tracks must start at interactive rather than inside Window load"
    );
}
#[tokio::test]
async fn main_text_track_network_terminal_gates_canplay_without_delaying_complete() {
    let (track_url, request_rx, release_tx, server) =
        spawn_gated_text_track_resource_server(200).await;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_optional_resource_fetch_enabled(
        crate::types::SubresourceResourceType::TextTrack,
        true,
    );
    let document_url = track_url.replace("/captions.vtt", "/page.html");
    let markup = format!(
        concat!(
            "<!doctype html><html><body>",
            "<video id='clip' src='data:video/webm;base64,AA=='>",
            "<track id='captions' default src='{track_url}'>",
            "</video></body></html>"
        ),
        track_url = track_url,
    );
    let mut vm = new_parsed_page_task_executor_test_vm(&document_url, &markup, &loader);
    vm.exec(
        r#"
        globalThis.__trackMediaEvents = [];
        globalThis.__trackMediaListEvents = [];
        const clip = document.getElementById("clip");
        const captions = document.getElementById("captions");
        for (const type of ["loadstart", "loadedmetadata", "loadeddata", "canplay", "canplaythrough", "progress", "suspend"]) {
          clip.addEventListener(type, () => __trackMediaEvents.push(type));
        }
        for (const type of ["addtrack", "change"]) {
          clip.textTracks.addEventListener(type, () => __trackMediaListEvents.push(type));
        }
        captions.addEventListener("load", () => {
          __trackMediaEvents.push(`track-load:${captions.readyState}:${captions.track.cues.length}`);
        });
        captions.addEventListener("error", () => __trackMediaEvents.push("track-error"));
        void captions.track;
        "#,
        None,
    )
    .expect("text-track/media listeners should install");
    let owner = vm
        .current_main_document_task_owner()
        .expect("main document owner");
    let media = vm
        .document_runtime
        .get_element_by_id("clip")
        .expect("media handle");
    let track = vm
        .document_runtime
        .get_element_by_id("captions")
        .expect("track handle");

    let interactive = vm
        .finish_current_main_document_parsing(owner)
        .expect("parser EOF should prepare interactive");
    vm.apply_main_document_interactive_lifecycle_action(interactive)
        .expect("interactive should start media and text-track owner sequences");
    vm.dispatch_main_document_domcontentloaded_lifecycle(owner);
    let media_sequence = vm
        ._context_host
        .borrow()
        .pending_media_load_sequence(media)
        .expect("media sequence")
        .id();
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_media_text_track_count(media, media_sequence),
        Some(0),
        "the stable resource-selection step must wait for the media track-selection task"
    );
    run_page_text_track_selection_for_test(&mut vm, &loader).await;
    let track_sequence = vm
        ._context_host
        .borrow()
        .pending_text_track_load_sequence(track)
        .expect("text-track sequence");
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_media_text_track_count(media, media_sequence),
        Some(1),
        "automatic selection before loadstart must register the enabled text track"
    );
    assert!(track_sequence.network_request_id().is_none());

    assert!(
        vm.run_one_text_track_networking_task_executor_turn(&loader)
            .await
            .expect("text-track stable-state networking turn")
    );
    let request = request_rx.await.expect("text-track request should arrive");
    let request = request.to_ascii_lowercase();
    assert!(request.starts_with("get /captions.vtt http/1.1"));
    assert!(request.contains("accept: text/vtt,*/*;q=0.1"));
    assert!(request.contains("sec-fetch-dest: track"));
    assert!(request.contains("sec-fetch-mode: same-origin"));
    let text_track_request_count = vm
        .take_network_output()
        .into_items()
        .filter(|item| {
            matches!(
                item,
                crate::types::ScriptNetworkOutputItem::SubresourceRequestStarted(request)
                    if request.resource_type() == crate::types::SubresourceResourceType::TextTrack
            )
        })
        .count();
    assert_eq!(
        text_track_request_count, 1,
        "the element sequence must be the sole text-track request producer"
    );

    for _ in 0..6 {
        run_next_page_media_element_event_for_test(&mut vm, &loader, "remaining media setup event")
            .await;
    }
    assert_eq!(
        vm.eval("__trackMediaListEvents.join('|')")
            .expect("text-track list event trace"),
        "addtrack|change"
    );
    assert_eq!(
        vm.eval("__trackMediaEvents.join('|')")
            .expect("pre-track-terminal event trace"),
        "loadstart|loadedmetadata|loadeddata",
        "canplay must wait for the selection-time text track"
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .current_main_document_complete_transition_is_ready(owner),
        Some(true),
        "loadeddata still releases the media load delay while the track remains pending"
    );

    release_tx.send(()).expect("release text-track response");
    wait_for_one_page_resource_completion_executor_test_turn(
        &mut vm,
        "text-track network completion",
    )
    .await;
    assert_eq!(
        vm.eval("__trackMediaEvents.join('|')")
            .expect("resource completion event trace"),
        "loadstart|loadedmetadata|loadeddata",
        "resource completion may only queue the later track event"
    );

    assert!(
        vm.run_one_text_track_networking_task_executor_turn(&loader)
            .await
            .expect("text-track load-event networking turn")
    );
    assert_eq!(
        vm.eval("__trackMediaEvents.join('|')")
            .expect("track event trace"),
        "loadstart|loadedmetadata|loadeddata|track-load:2:1"
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_media_text_track_count(media, media_sequence),
        Some(0)
    );
    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "media canplay follow-up owner turn",
    )
    .await;
    assert_eq!(
        vm.eval("__trackMediaEvents.join('|')")
            .expect("canplay event trace"),
        "loadstart|loadedmetadata|loadeddata|track-load:2:1|canplay"
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_media_load_sequence(media)
            .is_some(),
        "canplay must retain its canplaythrough continuation"
    );
    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "media canplaythrough follow-up owner turn",
    )
    .await;
    assert_eq!(
        vm.eval("__trackMediaEvents.join('|')").unwrap(),
        "loadstart|loadedmetadata|loadeddata|track-load:2:1|canplay|canplaythrough"
    );
    for event_type in ["progress", "suspend"] {
        run_next_page_media_element_event_for_test(&mut vm, &loader, event_type).await;
        assert_eq!(vm.eval("__trackMediaEvents.at(-1)").unwrap(), event_type);
    }
    assert!(
        vm._context_host
            .borrow()
            .pending_media_load_sequence(media)
            .is_none()
    );
    server.await.expect("text-track server should finish");
}
#[tokio::test]
async fn main_document_open_preserves_media_sequence_without_parser_delay() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://main-media-replacement.test/",
        "<!doctype html><html><head></head><body></body></html>",
        &loader,
    );
    vm.exec(
        r#"
        globalThis.__staleMainMediaEventCount = 0;
        globalThis.__staleMainTextTrackEventCount = 0;
        const media = document.createElement("video");
        media.id = "stale-media";
        media.addEventListener("loadstart", () => {
          globalThis.__staleMainMediaEventCount += 1;
        });
        media.src = "data:video/webm;base64,AA==";
        const track = document.createElement("track");
        track.id = "stale-track";
        track.src = "data:text/vtt,WEBVTT%0A%0A00%3A00%3A00.000%20--%3E%2000%3A00%3A01.000%0Astale";
        for (const type of ["load", "error"]) {
          track.addEventListener(type, () => {
            globalThis.__staleMainTextTrackEventCount += 1;
          });
        }
        media.appendChild(track);
        document.body.appendChild(media);
        track.track.mode = "hidden";
        "#,
        None,
    )
    .expect("stale main media should queue");
    let retired_owner = vm
        .current_main_document_task_owner()
        .expect("retired main document owner");
    let media = vm
        .document_runtime
        .get_element_by_id("stale-media")
        .expect("stale media handle");
    let track = vm
        .document_runtime
        .get_element_by_id("stale-track")
        .expect("stale text-track handle");
    assert!(
        vm._context_host
            .borrow()
            .pending_media_load_sequence(media)
            .is_some()
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_text_track_load_sequence(track)
            .is_some()
    );

    vm.exec(
        "document.open(); document.write('<!doctype html><p>replacement</p>'); document.close();",
        None,
    )
    .expect("main document replacement should complete");
    let current_owner = vm
        .current_main_document_task_owner()
        .expect("replacement main document owner");
    assert_ne!(retired_owner, current_owner);
    let continued = vm
        ._context_host
        .borrow()
        .pending_media_load_sequence(media)
        .expect("same-Window document.open preserves the media resource sequence");
    assert!(
        continued.load_delay().is_none(),
        "old parser delay must be released"
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_media_load_sequence_is_current(media, continued.id())
    );
    assert!(
        vm._context_host
            .borrow()
            .pending_text_track_load_sequence(track)
            .is_none()
    );

    run_next_page_media_element_event_for_test(
        &mut vm,
        &loader,
        "old media listeners were cleared while the resource task remains current",
    )
    .await;
    assert!(
        vm.run_one_text_track_networking_task_executor_turn(&loader)
            .await
            .expect("stale text-track networking task should settle")
    );
    assert_eq!(
        vm.eval("String(globalThis.__staleMainMediaEventCount)")
            .expect("stale media event count"),
        "0"
    );
    assert_eq!(
        vm.eval("String(globalThis.__staleMainTextTrackEventCount)")
            .expect("stale text-track event count"),
        "0"
    );
    assert_eq!(vm.current_main_document_task_owner(), Some(current_owner));
}

#[tokio::test(flavor = "current_thread")]
async fn web_font_reconciliation_keeps_style_world_lazy_without_active_author_sources() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    loader.set_optional_resource_fetch_mask(crate::protocol_types::OptionalResourceFetchMask::FONT);
    let (mut vm, _resource_completions) =
        new_parsed_test_vm_with_loader_and_resource_completion_queue(
            "https://font-reconciliation-fast-path.test/",
            concat!(
                "<!doctype html><html><head>",
                "<link rel='author' href='/not-a-stylesheet.css'>",
                "</head><body></body></html>",
            ),
            &loader,
        );
    let document = vm._context_host.borrow().document_handle();

    let rebuilds = vm.retained_style_system_rebuild_count_for_document_for_test(document);
    let materializations = vm
        ._context_host
        .borrow()
        .style_world_update_materializations_for_test();
    assert_eq!(vm.document_web_font_counts_for_test(), (0, 0, 0));
    vm.reconcile_document_font_resources();
    assert_eq!(
        vm.retained_style_system_rebuild_count_for_document_for_test(document),
        rebuilds,
        "font reconciliation must not build retained styles without an active author source",
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .style_world_update_materializations_for_test(),
        materializations,
        "font reconciliation must not materialize a style-world update without an active author source",
    );
    assert_eq!(vm.document_web_font_counts_for_test(), (0, 0, 0));

    assert_eq!(
        vm.eval(
            r#"
const host = document.createElement('div');
host.attachShadow({mode: 'open'}).innerHTML = '<style>div { color: red }</style><div></div>';
document.body.appendChild(host);
const target = host.shadowRoot.querySelector('div');
const initial = getComputedStyle(target).color;
host.remove();
host.shadowRoot.querySelector('style').remove();
globalThis.__fontReconciliationDetachedShadow = {host, target};
initial;
"#,
        )
        .expect("detached shadow style fixture should evaluate"),
        "rgb(255, 0, 0)",
    );
    let materializations = vm
        ._context_host
        .borrow()
        .style_world_update_materializations_for_test();
    vm.reconcile_document_font_resources();
    assert!(
        vm._context_host
            .borrow()
            .style_world_update_materializations_for_test()
            > materializations,
        "an existing style world must still reconcile after its active sources disappear",
    );
    assert_ne!(
        vm.eval(
            r#"
document.body.appendChild(__fontReconciliationDetachedShadow.host);
getComputedStyle(__fontReconciliationDetachedShadow.target).color;
"#,
        )
        .expect("reconnected shadow style should evaluate"),
        "rgb(255, 0, 0)",
    );
}

#[test]
fn web_font_active_author_stylesheet_probe_includes_connected_shadow_adopted_sheets() {
    let mut vm = new_parsed_test_vm(
        "https://shadow-adopted-font-source.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    let document = vm._context_host.borrow().document_handle();
    vm.eval(
        r#"
const host = document.createElement('div');
const shadow = host.attachShadow({mode: 'open'});
const sheet = new CSSStyleSheet();
sheet.replaceSync(':host { color: red; }');
shadow.adoptedStyleSheets = [sheet];
globalThis.__detachedShadowStylesheetHost = host;
"#,
    )
    .expect("detached shadow adopted stylesheet fixture should evaluate");

    assert!(
        !vm._context_host
            .borrow()
            .document_has_active_author_stylesheet_sources(document),
        "a detached shadow scope must not count as an active document source",
    );
    vm.eval("document.body.appendChild(__detachedShadowStylesheetHost)")
        .expect("shadow stylesheet host should connect");
    assert!(
        vm._context_host
            .borrow()
            .document_has_active_author_stylesheet_sources(document),
        "a connected shadow adopted stylesheet must prevent the font fast path",
    );
}

#[tokio::test(flavor = "current_thread")]
async fn fetch_csp_redirect_reports_initial_url_without_a_script_location() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for enforce in [false, true] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://fetch-csp-redirect.test/page.html",
            &loader,
        );
        vm.eval(
            r#"
globalThis.redirectCspEvents = [];
document.addEventListener('securitypolicyviolation', e => {
  redirectCspEvents.push([e.blockedURI, e.sourceFile, e.lineNumber, e.columnNumber]);
});
"#,
        )
        .unwrap();
        let policies = vec!["connect-src 'self'".into()];
        let policy = if enforce {
            crate::document_runtime::DocumentPolicyContainer {
                response_content_security_policies: policies,
                ..Default::default()
            }
        } else {
            crate::document_runtime::DocumentPolicyContainer {
                response_content_security_report_only_policies: policies,
                ..Default::default()
            }
        };
        let request_url = Url::parse("https://fetch-csp-redirect.test/request?public").unwrap();
        let final_url = Url::parse("https://private-redirect.test/secret?token").unwrap();
        let registered = vm
            .with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
                Ok(register_pending_window_fetch_with_connect_policy_for_test(
                    scope,
                    unsafe { &mut *host_ptr },
                    false,
                    policy,
                    request_url.clone(),
                ))
            })
            .unwrap();
        vm.complete_async_subresource_fetch(crate::types::AsyncSubresourceFetchCompletion {
            body_is_null: None,
            internal_id: registered.0,
            request_url: request_url.clone(),
            request_method: "GET".to_owned(),
            request_headers: Default::default(),
            request_body: None,
            response_status_text: Some("OK".to_owned()),
            skip_fetch_security_validation: true,
            response_filter: None,
            network_error_text: None,
            result: Ok(redirected_fetch_response(&request_url, final_url)).into(),
        })
        .unwrap();
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await;
        assert_eq!(
            vm.eval("JSON.stringify(redirectCspEvents)").unwrap(),
            r#"[["https://fetch-csp-redirect.test/request?public","",0,0]]"#,
            "redirect CSP fields, enforce={enforce}",
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn async_fetch_csp_violation_survives_abort_and_keeps_its_source_document() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for replace_document in [false, true] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://fetch-csp-queued.test/source",
            &loader,
        );
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                crate::types::SubresourceResourceType::CspReport,
            ),
        );
        let request_url = Url::parse("https://fetch-csp-queued.test/request").unwrap();
        let policy = crate::document_runtime::DocumentPolicyContainer {
            response_content_security_policies: vec![
                "connect-src 'self'; report-uri /report".to_owned().into(),
            ],
            ..Default::default()
        };
        let snapshot =
            crate::document_runtime::DocumentConnectPolicySnapshot::from_policy_container(
                &policy,
                [],
            );
        let (registered, report_context) = vm
            .with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
                let host = unsafe { &mut *host_ptr };
                let report_context =
                    crate::network_host::capture_window_csp_report_request_context(
                        scope,
                        host,
                        crate::native_bridge::OwnerDispatchScope::Top,
                    )
                    .unwrap();
                Ok((
                    register_pending_window_fetch_with_connect_policy_for_test(
                        scope,
                        host,
                        false,
                        policy,
                        request_url.clone(),
                    ),
                    report_context,
                ))
            })
            .unwrap();
        assert!(
            vm._context_host
                .borrow_mut()
                .abort_subresource_fetch(registered.0)
        );
        if replace_document {
            vm.eval("document.open(); document.write('<!doctype html><body>replacement'); document.close()").unwrap();
        }
        vm.eval("globalThis.queuedCspEvents = 0; document.addEventListener('securitypolicyviolation', () => queuedCspEvents++)").unwrap();
        let mut violation = snapshot.check_url(
            &Url::parse("https://fetch-csp-queued.test/source").unwrap(),
            &Url::parse("https://forbidden.test/private").unwrap(),
            crate::content_security_policy::ContentSecurityPolicyRedirectStatus::FollowedRedirect,
        ).into_violations().1.into_iter().next().unwrap();
        violation.blocked_uri = request_url.to_string();
        crate::content_security_policy::ContentSecurityPolicySourceLocation::default()
            .apply_to(&mut violation);
        let activity = vm
            .complete_async_subresource_fetch_event_body(
                crate::types::AsyncSubresourceFetchEvent::ContentSecurityPolicyViolation {
                    report_context: Box::new(report_context),
                    violation: Box::new(violation),
                },
            )
            .unwrap();
        assert_eq!(
            matches!(
                activity,
                crate::script_vm::AsyncSubresourceFetchBodyActivity::WindowRealmEntered
            ),
            !replace_document
        );
        drain_content_security_policy_violation_tasks_for_test(&mut vm, &loader).await;
        assert_eq!(
            vm.eval("String(queuedCspEvents)").unwrap(),
            if replace_document { "0" } else { "1" }
        );
        let reports = vm
            ._context_host
            .borrow()
            .pending_window_csp_report_execution_contexts_for_test();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].1, registered.4);
        assert!(
            !reports[0].2,
            "network reporting must not retain the source V8 realm"
        );
    }
}
