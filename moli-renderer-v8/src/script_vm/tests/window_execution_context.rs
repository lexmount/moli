use super::*;

#[tokio::test]
async fn first_document_retains_captured_window_identity_after_close() {
    assert_document_retains_window_identity_after_close(false).await;
}

#[tokio::test]
async fn replacement_document_retains_window_identity_after_target_unregistration() {
    assert_document_retains_window_identity_after_close(true).await;
}

async fn assert_document_retains_window_identity_after_close(replacement: bool) {
    use crate::{
        network::{RendererResourceTaskRunner, context::DocumentResourceLoaderBootstrap},
        runtime::{
            RendererBrowserContextRuntime, RendererOutputStreamIdentity, RendererTurnOutputJournal,
        },
        script_vm::{RendererIsolateHandle, RendererPageScriptEnvironment},
    };

    crate::ensure_v8_for_test();
    for (auxiliary, window_name) in [
        (false, ""),
        (false, "retiring-page"),
        (true, ""),
        (true, "retiring-page"),
    ] {
        let runtime_owner = RendererBrowserContextRuntime::new();
        let runtime = runtime_owner.handle();
        let root_frame_id = "TID-retiring-page";
        let name = crate::runtime::RendererBrowsingContextName::default();
        name.set(window_name.to_owned());
        let group = name.group();
        let window = auxiliary.then(|| runtime.new_auxiliary_window());
        let identity =
            crate::runtime::RendererPageWindowIdentity::new(name.clone(), window.clone());
        let tasks = crate::page_task_queue::PageTaskQueueTestHarness::new();
        let task_sender = tasks.owner_attached_runtime_page_task_sender_for_test();
        let bootstrap = RendererIsolateHandle::new_standalone_without_owner_reservation_for_test(
            task_sender.v8_foreground_task_sender(),
        )
        .expect("Page isolate");
        let inspector = bootstrap.inspector_isolate_backend_handle();
        let page_stop = inspector.page_execution_stop();
        let environment = RendererPageScriptEnvironment::new(
            12346,
            bootstrap.clone_renderer_document_isolate_handle_for_owner_retention(),
            inspector,
            tasks.residence().runtime_source(),
            RendererTurnOutputJournal::new(
                RendererOutputStreamIdentity::new_page_for_protocol_test(
                    crate::PageId::new_for_testing(12346),
                ),
            ),
            identity.clone(),
        );
        // The protocol owner can unregister a Target before admitted
        // Document work finishes. Bootstrap needs only its captured identity.
        environment.close_browsing_context();
        if let Some(window) = &window {
            window.close();
        }
        let loader =
            ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
        let document = DomHost::from_dom(NativeDom::new(
            Url::parse("https://retiring-page.test/replacement").unwrap(),
        ));
        let document_bootstrap = if replacement {
            environment
                .bootstrap_replacement_document_isolate()
                .expect("replacement isolate")
        } else {
            bootstrap.with_renderer_page_script_environment(environment.clone())
        };
        let mut vm = ScriptVmDefaultWorldBootstrap::from_dom_host_with_resource_completion_sender_browser_context_runtime_and_document_isolate(
            document,
            &Default::default(),
            task_sender,
            tasks.parser_boundary_sender(),
            RendererResourceCompletionSender::direct_completion_only(),
            DocumentResourceLoaderBootstrap::new(
                loader.handle(),
                RendererResourceTaskRunner::from_current_tokio().unwrap(),
            ),
            runtime,
            identity,
            Default::default(),
            document_bootstrap,
            &[],
            crate::runtime::new_shared_renderer_backend_node_registry(),
            Some(root_frame_id.to_owned()),
            None,
            None,
            None,
            Default::default(),
            None,
            &crate::RendererWebStorageHandles::ephemeral(),
            None,
        )
        .expect("replacement bootstrap")
        .finish()
        .expect("replacement ownership");

        assert!(std::rc::Rc::ptr_eq(
            &vm._context_host.borrow().page_stop,
            &page_stop
        ));
        assert!(vm._context_host.borrow().browsing_context_is_closed());
        assert_eq!(*vm._context_host.borrow().browsing_context_name(), name);
        assert_eq!(
            vm._context_host.borrow().browsing_context_name().group(),
            group
        );
        assert_eq!(vm._context_host.borrow().auxiliary_window(), window);
        assert_eq!(vm.eval("window.name").unwrap(), window_name);
        if let Some(window) = window {
            assert!(
                window.is_closed(),
                "replacement must retain the closed auxiliary identity"
            );
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn strict_window_binding_resolves_registry_policy_and_rejects_retired_realm() {
    let mut vm = new_storage_test_vm("https://strict-window-binding.test/");
    let runtime_enable_messages = vm
        .dispatch_inspector_protocol_message(
            &serde_json::json!({
                "id": 1,
                "method": "Runtime.enable",
            })
            .to_string(),
        )
        .expect("Runtime.enable should attach the primary Inspector session");
    assert!(
        runtime_enable_messages
            .iter()
            .any(|message| message["id"] == serde_json::json!(1)),
        "Runtime.enable should return its protocol response"
    );
    assert_eq!(
        vm.page_inspector
            .context_registration_count_for_diagnostics(),
        1,
        "the document should initially own only its default context registration"
    );
    let context_id = vm
        .create_isolated_world("strict-window-binding", true)
        .expect("universal isolated world should be created");
    assert_eq!(
        vm.page_inspector
            .context_registration_count_for_diagnostics(),
        2,
        "creating an isolated world should add one document-owned registration"
    );
    let created_context_ids = vm
        .page_inspector
        .take_outbound_messages_for_session(None)
        .into_iter()
        .filter(|message| message.method() == Some("Runtime.executionContextCreated"))
        .filter_map(|message| message.value()["params"]["context"]["id"].as_i64())
        .collect::<Vec<_>>();
    assert_eq!(
        created_context_ids,
        vec![context_id],
        "the isolated registration should report exactly one context creation"
    );
    let context_ptr = {
        let world = vm
            .page_isolated_world_contexts
            .context(context_id)
            .expect("isolated world should be tracked");
        &world.context as *const _
    };
    let binding = vm
        .with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, host_ptr| {
            let host = unsafe { &mut *host_ptr };
            let binding = host
                .current_runtime_window_execution_context_binding(scope)
                .expect("isolated world should expose an exact Window realm binding");
            let identity = binding
                .resolve_identity(host)
                .expect("binding should resolve through the realm registry");
            assert!(
                identity.grants_universal_access(),
                "access policy must come from the authoritative registry registration"
            );
            Ok(binding)
        })
        .expect("isolated binding capture should succeed");

    assert!(binding.is_current(&vm._context_host.borrow()));
    vm.destroy_isolated_world_context(context_id);
    assert_eq!(
        vm.page_inspector
            .context_registration_count_for_diagnostics(),
        1,
        "destroying the isolated world should release exactly its registration"
    );
    let destroyed_context_ids = vm
        .page_inspector
        .take_outbound_messages_for_session(None)
        .into_iter()
        .filter(|message| message.method() == Some("Runtime.executionContextDestroyed"))
        .filter_map(|message| message.value()["params"]["executionContextId"].as_i64())
        .collect::<Vec<_>>();
    assert_eq!(
        destroyed_context_ids,
        vec![context_id],
        "the registration guard should report exactly one context destruction"
    );
    vm.destroy_isolated_world_context(context_id);
    assert_eq!(
        vm.page_inspector
            .context_registration_count_for_diagnostics(),
        1,
        "repeated isolated-world teardown must not release the default registration"
    );
    assert!(
        vm.page_inspector
            .take_outbound_messages_for_session(None)
            .is_empty(),
        "repeated isolated-world teardown must not emit another Inspector event"
    );
    assert!(
        !binding.is_current(&vm._context_host.borrow()),
        "a retained V8 Global must not make a retired realm current again"
    );
}

#[test]
fn borrowed_fetch_rejects_cross_origin_receiver_before_entering_its_realm() {
    let mut vm = new_storage_test_vm("https://fetch-accessing-origin.test/");
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Fetch,
        ),
    );
    vm.exec(
        r#"
        const frame = document.createElement("iframe");
        frame.src = "data:text/html,<title>opaque</title>";
        (document.body || document.documentElement || document).appendChild(frame);
        globalThis.__crossOriginFetchFrame = frame;
        "#,
        None,
    )
    .expect("cross-origin Fetch receiver should be created");
    vm.drain_pending_child_frame_work_for_test();

    assert_eq!(
        vm.eval(
            r#"
            (() => {
              globalThis.__crossOriginFetchResult = "pending";
              globalThis.__crossOriginFetchConversions = 0;
              const input = {toString() { __crossOriginFetchConversions++; return "/blocked"; }};
              const promise = fetch.call(__crossOriginFetchFrame.contentWindow, input);
              promise.then(
                () => { __crossOriginFetchResult = "resolved"; },
                error => {
                  __crossOriginFetchResult = `${error && error.name}:${error instanceof DOMException}`;
                }
              );
              return Object.getPrototypeOf(promise) === Promise.prototype;
            })()
            "#,
        )
        .expect("cross-origin Fetch receiver probe should evaluate"),
        "true"
    );
    assert_eq!(
        vm.eval("__crossOriginFetchResult")
            .expect("cross-origin Fetch rejection should be observable"),
        "SecurityError:true"
    );
    assert_eq!(
        vm.eval("String(__crossOriginFetchConversions)").unwrap(),
        "0",
        "cross-origin authorization must precede argument conversion"
    );
    assert!(
        vm.take_pending_subresource_fetch_infos().is_empty(),
        "cross-origin authorization must run before a request or target-realm Promise is created"
    );
}

#[test]
fn chromium_fetch_promise_realm_matrix_uses_current_realm_for_pre_idl_errors() {
    let mut vm = new_storage_test_vm("https://fetch-promise-realm.test/");
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Fetch,
        ),
    );
    vm.eval(
        r#"
        const frame = document.createElement("iframe");
        globalThis.__fetchPromiseRealmFrame = frame;
        (document.body || document.documentElement || document).appendChild(frame);
        void frame.contentWindow;
        "frame-ready"
        "#,
    )
    .expect("same-origin Fetch receiver should be created");
    materialize_single_child_default_realm_for_test(&mut vm, "Fetch Promise realm receiver");

    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const same = __fetchPromiseRealmFrame.contentWindow;
              const regular = fetch.call(same, "/regular");
              const currentMissing = fetch.call();
              const childFunctionMissing = same.fetch.call();
              const borrowedMissing = fetch.call(same);
              const illegal = fetch.call({});
              for (const promise of [
                currentMissing,
                childFunctionMissing,
                borrowedMissing,
                illegal
              ]) {
                promise.catch(() => {});
              }
              return JSON.stringify([
                regular.constructor.constructor === same.Function,
                currentMissing.constructor.constructor === Function,
                childFunctionMissing.constructor.constructor === same.Function,
                borrowedMissing.constructor.constructor === Function,
                illegal.constructor.constructor === Function
              ]);
            })()
            "#,
        )
        .expect("Chromium Fetch Promise realm matrix should evaluate"),
        "[true,true,true,true,true]",
        "normal promises use the receiver relevant realm, while binding-time TypeErrors use the current function realm"
    );
}

#[test]
fn fetch_receiver_generation_is_frozen_before_request_init_getters_run() {
    let mut vm = new_storage_test_vm("https://fetch-receiver-generation.test/");
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Fetch,
        ),
    );
    vm.eval(
        r#"
        const frame = document.createElement("iframe");
        globalThis.__fetchGenerationFrame = frame;
        (document.body || document.documentElement || document).appendChild(frame);
        void frame.contentWindow;
        "frame-ready"
        "#,
    )
    .expect("Fetch generation child should be exposed");
    materialize_single_child_default_realm_for_test(&mut vm, "Fetch generation receiver");

    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const frame = __fetchGenerationFrame;
              const staleWindow = frame.contentWindow;
              let replaced = false;
              const init = {
                get method() {
                  if (!replaced) {
                    replaced = true;
                    frame.remove();
                    (document.body || document.documentElement || document)
                      .appendChild(frame);
                    globalThis.__fetchGenerationReplacement = frame.contentWindow;
                  }
                  return "GET";
                }
              };
              globalThis.__fetchGenerationResult = "pending";
              const promise = fetch.call(staleWindow, "/must-not-start", init);
              promise.then(
                () => { __fetchGenerationResult = "resolved"; },
                error => {
                  __fetchGenerationResult = JSON.stringify([
                    error instanceof TypeError,
                    error.message.includes("shutting down")
                  ]);
                }
              );
              return JSON.stringify([
                staleWindow !== __fetchGenerationReplacement,
                Object.getPrototypeOf(promise) === Promise.prototype
              ]);
            })()
            "#,
        )
        .expect("RequestInit getter should be allowed to replace the receiver Window"),
        "[true,true]",
        "reattaching the same iframe element should create a new Window generation while the failure Promise remains in the calling realm"
    );
    vm.eval("0")
        .expect("stale Fetch receiver rejection checkpoint should evaluate");
    assert_eq!(
        vm.eval("__fetchGenerationResult")
            .expect("stale Fetch receiver rejection should be observable"),
        "[true,true]"
    );
    assert!(
        vm.take_pending_subresource_fetch_infos().is_empty(),
        "Fetch must reject against the captured stale LocalWindow instead of rebinding through the reused iframe handle"
    );
}

#[test]
fn detached_fetch_receiver_returns_a_rejected_current_realm_promise() {
    let mut vm = new_storage_test_vm("https://detached-fetch-receiver.test/");
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Fetch,
        ),
    );

    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const frame = document.createElement("iframe");
              (document.body || document.documentElement || document).appendChild(frame);
              globalThis.__detachedFetchWindow = frame.contentWindow;
              frame.remove();
              globalThis.__detachedFetchResult = "pending";
              let promise;
              try {
                promise = fetch.call(__detachedFetchWindow, "/never-started");
              } catch (error) {
                return "sync:" + (error && error.name);
              }
              promise.then(
                () => { __detachedFetchResult = "resolved"; },
                error => {
                  __detachedFetchResult =
                    `${error && error.name}:${String(error && error.message).includes("shutting down")}`;
                }
              );
              return [
                "promise",
                Object.getPrototypeOf(promise) === Promise.prototype
              ].join(":");
            })()
            "#,
        )
        .expect("detached Fetch receiver probe should evaluate"),
        "promise:true",
        "Promise-returning WebIDL operations convert shutdown failure into a current-realm rejection"
    );
    vm.eval("0")
        .expect("detached Fetch rejection checkpoint should evaluate");
    assert_eq!(
        vm.eval("__detachedFetchResult")
            .expect("detached Fetch rejection should be observable"),
        "TypeError:true"
    );
    assert!(
        vm.take_pending_subresource_fetch_infos().is_empty(),
        "detached receivers must not start a request"
    );
}

#[test]
fn chromium_discarded_window_fetch_rejects_in_the_detached_function_realm() {
    let mut vm = new_storage_test_vm("https://discarded-window-fetch.test/");

    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const frame = document.createElement("iframe");
              (document.body || document.documentElement || document).appendChild(frame);
              const discarded = frame.contentWindow;
              frame.remove();
              globalThis.__discardedWindowFetchResult = "pending";
              const promise = discarded.fetch("/never-started");
              promise.then(
                () => { __discardedWindowFetchResult = "resolved"; },
                error => {
                  __discardedWindowFetchResult = JSON.stringify([
                    error instanceof discarded.TypeError,
                    error.message ===
                      "Failed to execute 'fetch' on 'Window': The global scope is shutting down."
                  ]);
                }
              );
              return JSON.stringify([
                typeof discarded.fetch === "function",
                Object.getPrototypeOf(promise) === discarded.Promise.prototype
              ]);
            })()
            "#,
        )
        .expect("discarded Window Fetch should return its realm's Promise"),
        "[true,true]"
    );
    vm.eval("0")
        .expect("discarded Window Fetch rejection checkpoint should evaluate");
    assert_eq!(
        vm.eval("__discardedWindowFetchResult")
            .expect("discarded Window Fetch rejection should be observable"),
        "[true,true]"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn parent_request_uses_its_own_base_during_child_fetch_reactions() {
    let server = StaticHttpServer::spawn(1).await;
    let origin = server.base_url().origin().ascii_serialization();
    let loader = static_http_loader([]);
    let mut vm = new_parsed_page_task_executor_test_vm(
        &format!("{origin}/page/index.html"),
        r#"<!doctype html><base href="/parent/"><body>"#,
        &loader,
    );
    vm.eval(
        r#"
        const frame = document.body.appendChild(document.createElement('iframe'));
        const child = frame.contentWindow;
        const base = child.document.createElement('base');
        base.href = 'https://child-base.test/frame/';
        child.document.head.appendChild(base);
        // The parent callback runs at the child fetch's microtask checkpoint.
        globalThis.urls = null;
        child.fetch(location.origin + '/completion').then(() => {
            const request = new Request('item', {referrer: 'source'});
            urls = [
                document.baseURI, new Request('/api').url, request.url, request.referrer,
                Response.redirect('next').headers.get('Location'),
                new child.Request('item').url
            ];
        }).catch(error => { urls = String(error); });
        "#,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(urls !== null)",
        "true",
        "parent reaction to child Fetch should run",
    )
    .await;
    let actual: serde_json::Value =
        serde_json::from_str(&vm.eval("JSON.stringify(urls)").unwrap()).unwrap();
    assert_eq!(
        actual,
        serde_json::json!([
            format!("{origin}/parent/"),
            format!("{origin}/api"),
            format!("{origin}/parent/item"),
            format!("{origin}/parent/source"),
            format!("{origin}/parent/next"),
            "https://child-base.test/frame/item",
        ])
    );
    assert_eq!(server.finish_targets().await, ["/completion"]);
}

#[tokio::test(flavor = "current_thread")]
async fn borrowed_fetch_uses_receiver_realm_and_keeps_reaction_realm_independent() {
    let (mut vm, loader) =
        new_promise_rejection_test_page("https://borrowed-fetch-context.test/top/");
    vm.set_fetch_subresource_interception(
        crate::types::SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Fetch,
        ),
    );
    vm.eval(
        r#"
        const frame = document.createElement("iframe");
        globalThis.__borrowedFetchFrame = frame;
        (document.body || document.documentElement || document).appendChild(frame);
        void frame.contentWindow;
        "frame-ready"
        "#,
    )
    .expect("borrowed Fetch child should be exposed");
    assert!(
        vm.run_one_exact_selected_page_task_executor_turn(
            crate::runtime::PageSelectedTaskTestSelector::ChildRealmMaterialization,
            &loader,
        )
        .await
        .expect("borrowed Fetch child realm materialization should run")
    );
    let child_context_id = vm
        .live_child_default_runtime_realm_inventory()
        .into_iter()
        .next()
        .expect("the only child should have a live default realm")
        .context_id;
    let child_handle = vm
        .child_frame_realm_store
        .get(&child_context_id)
        .expect("borrowed Fetch child realm")
        .child_handle;
    let child_owner = vm
        ._context_host
        .borrow()
        .current_window_execution_context_owner(crate::native_bridge::OwnerDispatchScope::Child(
            child_handle,
        ))
        .expect("borrowed Fetch child LocalWindow");
    vm.eval(
        r#"
        const childBase = __borrowedFetchFrame.contentDocument.createElement("base");
        childBase.href = "https://borrowed-fetch-context.test/child-base/";
        (__borrowedFetchFrame.contentDocument.head ||
          __borrowedFetchFrame.contentDocument.documentElement
        ).appendChild(childBase);
        "#,
    )
    .expect("borrowed Fetch child base should be installed without replacing its realm");
    assert_eq!(
        vm.eval(
            r#"
            const borrowedFetch = fetch;
            globalThis.__borrowedFetchResult = "pending";
            globalThis.__borrowedFetchRejections = [];
            addEventListener("unhandledrejection", event => {
              __borrowedFetchRejections.push(
                "parent:" + String(event.reason && event.reason.message)
              );
              event.preventDefault();
            });
            __borrowedFetchFrame.contentWindow.addEventListener(
              "unhandledrejection",
              event => {
                __borrowedFetchRejections.push(
                  "child:" + String(event.reason && event.reason.message)
                );
                event.preventDefault();
              }
            );
            globalThis.__borrowedFetchCompletion = borrowedFetch.call(
              __borrowedFetchFrame.contentWindow,
              "completion"
            );
            globalThis.__borrowedFetchOrdinary = borrowedFetch.call(
              __borrowedFetchFrame.contentWindow,
              "ordinary"
            );
            globalThis.__borrowedFetchKeepalive = borrowedFetch.call(
              __borrowedFetchFrame.contentWindow,
              "keepalive",
              { keepalive: true }
            );
            __borrowedFetchCompletion.then(response => {
              __borrowedFetchResult =
                "child-response:" +
                String(
                  Object.getPrototypeOf(response) ===
                    __borrowedFetchFrame.contentWindow.Response.prototype
                );
            });
            globalThis.__borrowedFetchReaction =
              __borrowedFetchCompletion.then(() => {
                throw new Error("borrowed-reaction");
              });
            globalThis.__borrowedFetchChildReaction =
              __borrowedFetchCompletion.then(
                __borrowedFetchFrame.contentWindow.Function(
                  'throw new Error("child-reaction")'
                )
              );
            JSON.stringify([
              Object.getPrototypeOf(__borrowedFetchCompletion) ===
                __borrowedFetchFrame.contentWindow.Promise.prototype,
              Object.getPrototypeOf(__borrowedFetchOrdinary) ===
                __borrowedFetchFrame.contentWindow.Promise.prototype,
              Object.getPrototypeOf(__borrowedFetchKeepalive) ===
                __borrowedFetchFrame.contentWindow.Promise.prototype
            ])
            "#,
        )
        .expect("borrowed Fetch calls should evaluate"),
        "[true,true,true]",
        "Blink selects the receiver Window's relevant realm, not the borrowed function object's realm"
    );

    let contexts = vm
        ._context_host
        .borrow()
        .active_window_fetch_contexts_for_test();
    assert_eq!(contexts.len(), 3);
    let child_realm_token = contexts[0].3;
    assert!(contexts.iter().all(
        |(_, promise_owner, promise_scope, realm_token, request_target)| {
            *promise_owner == child_owner
                && *promise_scope == crate::native_bridge::OwnerDispatchScope::Child(child_handle)
                && *realm_token == child_realm_token
                && *request_target
                    == crate::native_bridge::WindowTaskTarget::new(
                        crate::native_bridge::OwnerDispatchScope::Child(child_handle),
                        child_owner,
                    )
        }
    ));

    let mut infos = vm.take_pending_subresource_fetch_infos();
    infos.sort_by(|left, right| left.url.as_str().cmp(right.url.as_str()));
    assert_eq!(infos.len(), 3);
    assert!(
        infos.iter().all(|info| info
            .url
            .as_str()
            .starts_with("https://borrowed-fetch-context.test/child-base/")),
        "relative Fetch URLs must use the receiver Window's document base"
    );
    let completion_id = infos
        .iter()
        .find(|info| info.url.as_str().ends_with("/completion"))
        .expect("borrowed completion request")
        .internal_id;
    let keepalive_id = infos
        .iter()
        .find(|info| info.url.as_str().ends_with("/keepalive"))
        .expect("borrowed keepalive request")
        .internal_id;

    let completion_url = Url::parse("https://borrowed-fetch-context.test/child-base/completion")
        .expect("completion URL");
    vm.complete_async_subresource_fetch(crate::types::AsyncSubresourceFetchCompletion {
        body_is_null: None,
        internal_id: completion_id,
        request_url: completion_url.clone(),
        request_method: "GET".to_owned(),
        request_headers: Vec::new().into(),
        request_body: None,
        response_status_text: Some("OK".to_owned()),
        skip_fetch_security_validation: true,
        response_filter: None,
        network_error_text: None,
        result: Ok(crate::types::NavigationResponse::from_text_body(
            completion_url,
            200,
            vec![("content-type".to_owned(), b"text/plain".to_vec())],
            "borrowed completion".to_owned(),
        ))
        .into(),
    })
    .expect("borrowed Fetch completion should enter the receiver Promise realm");
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    assert_eq!(
        vm.eval("__borrowedFetchResult")
            .expect("borrowed Fetch result should evaluate"),
        "child-response:true",
        "Response construction and Promise settlement must use the receiver relevant realm"
    );
    assert_eq!(
        vm.eval("JSON.stringify(__borrowedFetchRejections)")
            .expect("borrowed Fetch rejection routing should evaluate"),
        r#"["parent:borrowed-reaction","child:child-reaction"]"#,
        "each later reaction is reported to its callback's current realm, independently of the Fetch Promise and request owner"
    );

    assert_eq!(
        vm._context_host
            .borrow_mut()
            .retire_window_fetches_for_execution_context_owner(child_owner),
        (1, 1),
        "receiver LocalWindow retirement must follow the request target"
    );
    assert!(
        vm._context_host
            .borrow()
            .active_window_fetch_contexts_for_test()
            .is_empty()
    );
    assert_eq!(
        vm._context_host
            .borrow()
            .pending_window_fetch_execution_contexts_for_test(),
        vec![(
            keepalive_id,
            true,
            Some(child_owner),
            Some(child_realm_token)
        )],
        "detached keepalive must preserve its receiver Window owner and receiver realm token"
    );
    assert!(
        vm._context_host
            .borrow_mut()
            .abort_subresource_fetch(keepalive_id)
    );
}

#[tokio::test(flavor = "current_thread")]
async fn window_event_callbacks_project_same_window_realms_in_all_layout_modes() {
    for policy in [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
        moli_page_types::LayoutPolicy::Realtime,
    ] {
        let mut vm = new_storage_test_vm("https://window-event-realms.test/");
        vm.set_layout_policy(policy);
        vm.eval(
            r#"
            globalThis.defaultFacts = [];
            globalThis.original = null;
            addEventListener('window-realm-probe', function(event) {
                defaultFacts.push([
                    this === window, event === original, event instanceof Event,
                    event.target === window, event.currentTarget === window,
                    event.composedPath()[0] === window, window.event === event
                ]);
            });
            'ready'
        "#,
        )
        .unwrap();
        let isolated = vm
            .create_isolated_world("window-event-listeners", false)
            .unwrap();
        vm.eval_in_isolated_context(
            isolated,
            r#"
            globalThis.isolatedFacts = [];
            globalThis.savedEvent = null;
            addEventListener('window-realm-probe', function(event) {
                savedEvent = event;
                isolatedFacts.push([
                    this === window, event instanceof Event,
                    event.target === window, event.currentTarget === window,
                    event.composedPath()[0] === window, window.event === event,
                    event.defaultOnly === undefined
                ]);
                event.preventDefault();
            });
            const objectListener = {
                handleEvent(event) {
                    isolatedFacts.push([
                        this === objectListener, event === savedEvent,
                        event.defaultPrevented, event.currentTarget === window
                    ]);
                }
            };
            addEventListener('window-realm-probe', objectListener);
            'ready'
        "#,
        )
        .unwrap();
        let builds = vm.layout_pass_observability_for_test().1;
        assert_eq!(
            vm.eval(
                r#"
            original = new Event('window-realm-probe', {cancelable: true});
            original.defaultOnly = 'default';
            JSON.stringify([
                dispatchEvent(original), original.defaultPrevented,
                original.currentTarget === null, original.composedPath().length === 0
            ])
        "#
            )
            .unwrap(),
            "[false,true,true,true]",
            "{policy:?}"
        );
        assert_eq!(
            vm.eval("JSON.stringify(defaultFacts)").unwrap(),
            "[[true,true,true,true,true,true,true]]",
            "{policy:?}"
        );
        assert_eq!(
            vm.eval_in_isolated_context(isolated, "JSON.stringify(isolatedFacts)")
                .unwrap(),
            "[[true,true,true,true,true,true,true],[true,true,true,true]]",
            "{policy:?}"
        );
        assert_eq!(vm.eval_in_isolated_context(isolated,
            "JSON.stringify([savedEvent.currentTarget === null, savedEvent.composedPath().length === 0, savedEvent.defaultPrevented])"
        ).unwrap(), "[true,true,true]", "{policy:?}");
        assert_eq!(
            vm.layout_pass_observability_for_test().1,
            builds,
            "event Realm conversion must not request layout: {policy:?}"
        );

        vm.destroy_isolated_world_context(isolated);
        assert_eq!(vm.eval(r#"
            original = new Event('window-realm-probe', {cancelable: true});
            JSON.stringify([dispatchEvent(original), original.defaultPrevented, defaultFacts.length])
        "#).unwrap(), "[true,false,2]", "retired isolated listeners: {policy:?}");
        assert_eq!(
            vm.layout_pass_observability_for_test().1,
            builds,
            "Realm retirement and dispatch must not request layout: {policy:?}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn borrowed_default_world_window_callback_keeps_target_window_and_event_identity() {
    for policy in [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
        moli_page_types::LayoutPolicy::Realtime,
    ] {
        let mut vm = new_storage_test_vm("https://borrowed-window-event.test/");
        vm.set_layout_policy(policy);
        vm.eval(
            r#"
            globalThis.frame = document.createElement('iframe');
            (document.body || document.documentElement || document).appendChild(frame);
            'ready'
        "#,
        )
        .unwrap();
        materialize_single_child_default_realm_for_test(&mut vm, "borrowed Window callback");
        vm.eval(
            r#"
            globalThis.borrowedFacts = [];
            globalThis.original = null;
            const child = frame.contentWindow;
            addEventListener('borrowed-window-probe', child.Function('event', `
                parent.borrowedFacts.push([
                    this === parent, this !== window, event === parent.original,
                    event.target === parent, event.currentTarget === parent,
                    event.composedPath()[0] === parent,
                    event instanceof parent.Event, !(event instanceof Event),
                    window.event === event
                ]);
            `));
            'ready'
        "#,
        )
        .unwrap();
        let builds = vm.layout_pass_observability_for_test().1;
        assert_eq!(
            vm.eval(
                r#"
            original = new Event('borrowed-window-probe');
            dispatchEvent(original);
            JSON.stringify(borrowedFacts)
        "#
            )
            .unwrap(),
            "[[true,true,true,true,true,true,true,true,true]]",
            "{policy:?}"
        );
        assert_eq!(
            vm.layout_pass_observability_for_test().1,
            builds,
            "borrowed callback must not obtain geometry to resolve its Window: {policy:?}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn listener_and_handler_order_survives_mutation_and_nested_dispatch() {
    let mut vm = new_parsed_test_vm("https://listener-order.test/", "<body></body>");
    assert_eq!(
        vm.eval(include_str!("ordered_event_listeners.js")).unwrap(),
        "ok"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn inline_handlers_require_an_element_with_global_event_handlers() {
    let mut vm = new_parsed_test_vm("https://handler-interface.test/", "<body></body>");
    let facts = vm
        .eval(
            r#"
        JSON.stringify(['urn:example', 'http://www.w3.org/1999/xhtml',
                        'http://www.w3.org/2000/svg', 'http://www.w3.org/1998/Math/MathML']
            .map(ns => {
                const element = document.createElementNS(ns, 'item');
                document.body.append(element);
                window.calls = 0;
                element.setAttribute('onclick', '++window.calls');
                element.dispatchEvent(new Event('click'));
                return [calls, typeof element.onclick];
            }))
    "#,
        )
        .unwrap();
    assert_eq!(
        facts,
        r#"[[0,"undefined"],[1,"function"],[1,"function"],[1,"function"]]"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn inline_handler_mutations_use_the_dom_attribute_name() {
    let mut vm = new_parsed_test_vm("https://handler-name.test/", "<body></body>");
    let facts = vm
        .eval(
            r#"
        JSON.stringify([document.createElement('button'),
                        document.createElementNS('http://www.w3.org/2000/svg', 'svg'),
                        document.createElementNS('http://www.w3.org/1998/Math/MathML', 'math')]
            .map(element => {
                document.body.append(element);
                window.calls = '';
                element.setAttribute('onclick', 'window.calls += "a"');
                element.dispatchEvent(new Event('click'));
                element.setAttribute('OnClick', 'window.calls += "b"');
                element.dispatchEvent(new Event('click'));
                element.removeAttribute('ONCLICK');
                element.dispatchEvent(new Event('click'));
                return [calls, element.hasAttribute('onclick'), element.onclick === null];
            }))
    "#,
        )
        .unwrap();
    assert_eq!(
        facts,
        r#"[["ab",false,true],["aaa",true,false],["aaa",true,false]]"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn listener_exceptions_follow_the_callback_world_in_both_directions() {
    let mut vm = new_parsed_test_vm("https://listener-errors.test/", "<body><button></button>");
    let isolated = vm.create_isolated_world("listener-errors", false).unwrap();
    let setup = r#"
        window.errors = [];
        addEventListener('error', event => { errors.push('listener:' + event.error); event.preventDefault(); });
        window.onerror = (message, url, line, col, error) => { errors.push('handler:' + error); return true; };
        window.button = document.querySelector('button');
    "#;
    vm.eval(setup).unwrap();
    vm.eval_in_isolated_context(isolated, setup).unwrap();
    vm.eval("button.addEventListener('click', () => { throw 'main'; })")
        .unwrap();
    vm.eval_in_isolated_context(
        isolated,
        "button.dispatchEvent(new Event('click')); button.oninput = () => { throw 'isolated'; };",
    )
    .unwrap();
    vm.eval("button.dispatchEvent(new Event('input'))").unwrap();
    assert_eq!(
        vm.eval("errors.join()").unwrap(),
        "listener:main,handler:main"
    );
    assert_eq!(
        vm.eval_in_isolated_context(isolated, "errors.join()")
            .unwrap(),
        "listener:isolated,handler:isolated"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn window_handler_assignments_are_local_to_each_world() {
    let mut vm = new_parsed_test_vm(
        "https://window-handlers.test/",
        r#"<body onerror="++window.calls; return true"></body>"#,
    );
    vm.eval("window.calls = 0").unwrap();
    let first = vm.create_isolated_world("first", false).unwrap();
    let second = vm.create_isolated_world("second", false).unwrap();
    for world in [first, second] {
        assert_eq!(
            vm.eval_in_isolated_context(
                world,
                "window.onerror === null && document.body.onerror === null"
            )
            .unwrap(),
            "true"
        );
        vm.eval_in_isolated_context(
            world,
            "window.calls = 0; window.onerror = function own() { ++calls; return true; }; true",
        )
        .unwrap();
    }
    let report = "reportError(new Error('probe')); calls";
    assert_eq!(vm.eval(report).unwrap(), "1");
    assert_eq!(vm.eval_in_isolated_context(first, report).unwrap(), "1");
    assert_eq!(vm.eval_in_isolated_context(second, "calls").unwrap(), "0");

    vm.eval_in_isolated_context(first, "window.onerror = null")
        .unwrap();
    assert_eq!(vm.eval(report).unwrap(), "2");
    assert_eq!(vm.eval_in_isolated_context(second, report).unwrap(), "1");

    // A plain Event named "error" has no world-specific exception payload.
    assert_eq!(
        vm.eval("dispatchEvent(new Event('error')); calls").unwrap(),
        "3"
    );
    assert_eq!(vm.eval_in_isolated_context(first, "calls").unwrap(), "1");
    assert_eq!(vm.eval_in_isolated_context(second, "calls").unwrap(), "2");
    vm.destroy_isolated_world_context(second);
    assert_eq!(vm.eval(report).unwrap(), "4");
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn child_window_error_handlers_are_local_to_each_world() {
    let mut vm = new_storage_test_vm("https://window-handlers.test/");
    let isolated = super::window_node_worlds::child_node_world(&mut vm, "sender").await;
    let child = vm.live_child_default_runtime_realm_inventory()[0].context_id;
    let setup = "window.calls = 0; window.onerror = () => { ++calls; return true; }; true";
    let report = "reportError(new Error('probe')); calls";
    vm.eval_in_child_default_context(child, setup).unwrap();
    assert_eq!(
        vm.eval_in_isolated_context(isolated, "window.onerror === null")
            .unwrap(),
        "true"
    );
    vm.eval_in_isolated_context(isolated, "window.onerror = null")
        .unwrap();
    assert_eq!(
        vm.eval_in_child_default_context(child, report).unwrap(),
        "1"
    );
    vm.eval_in_isolated_context(isolated, setup).unwrap();
    assert_eq!(
        vm.eval_in_child_default_context(child, report).unwrap(),
        "2"
    );
    assert_eq!(vm.eval_in_isolated_context(isolated, report).unwrap(), "1");
    assert_eq!(
        vm.eval_in_child_default_context(child, "calls").unwrap(),
        "2"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn isolated_dispatch_compiles_inline_handlers_in_the_document_world() {
    let mut vm = new_parsed_test_vm(
        "https://window-handlers.test/",
        r#"<body onresize="trace.push('body')"><button onclick="trace.push('button')"></button></body>"#,
    );
    vm.eval("window.trace = []; true").unwrap();
    let isolated = vm.create_isolated_world("sender", false).unwrap();
    let trace = vm
        .eval_in_isolated_context(
            isolated,
            r#"
        window.trace = [];
        const button = document.querySelector("button");
        button.onclick = () => trace.push("click");
        window.onresize = () => trace.push("resize");
        button.click();
        dispatchEvent(new Event("resize"));
        trace.join(",");
    "#,
        )
        .unwrap();
    assert_eq!(trace, "click,resize");
    assert_eq!(vm.eval("trace.join(',')").unwrap(), "button,body");
}

#[tokio::test(flavor = "current_thread")]
async fn native_window_error_events_preserve_type_and_onerror_arguments_in_isolated_worlds() {
    for policy in [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
    ] {
        let mut vm = new_storage_test_vm("https://window-error-event-realms.test/");
        vm.set_layout_policy(policy);
        vm.eval("globalThis.defaultErrorEvent = null;").unwrap();
        let isolated = vm
            .create_isolated_world("window-error-listeners", false)
            .unwrap();
        vm.eval_in_isolated_context(
            isolated,
            r#"
            globalThis.errorFacts = {listener: [], handler: []};
            globalThis.savedErrorEvent = null;
            globalThis.handlerEvent = null;
            globalThis.handlerError = null;
            globalThis.handlerEventIsErrorEvent = false;
            globalThis.onErrorCallback = function(message, source, line, column, error) {
                handlerEvent = window.event;
                handlerError = error;
                handlerEventIsErrorEvent = handlerEvent instanceof ErrorEvent;
                errorFacts.handler.push([
                    this === window, arguments.length === 5,
                    message.includes('native-window-error'), typeof source === 'string',
                    Number.isFinite(line), Number.isFinite(column),
                    error === handlerEvent.error, window.event === handlerEvent
                ]);
                return true;
            };
        "#,
        )
        .unwrap();
        let context_ptr = {
            let world = vm
                .page_isolated_world_contexts
                .context(isolated)
                .expect("isolated error listener world should be tracked");
            &world.context as *const _
        };
        let onerror_callback = vm
            .with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _host_ptr| {
                let global = scope.get_current_context().global(scope);
                let key = v8::String::new(scope, "onErrorCallback").unwrap();
                let callback = global.get(scope, key.into()).unwrap();
                let callback = v8::Local::<v8::Function>::try_from(callback)
                    .expect("isolated onerror callback should be callable");
                Ok(v8::Global::new(scope, callback))
            })
            .unwrap();
        // Register on the main Window through its setter. This preserves
        // the borrowed function's isolated relevant Realm.
        vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
            let global = scope.get_current_context().global(scope);
            let key = v8::String::new(scope, "onerror").unwrap();
            let callback = v8::Local::new(scope, &onerror_callback);
            assert_eq!(global.set(scope, key.into(), callback.into()), Some(true));
            let installed = global.get(scope, key.into()).unwrap();
            assert!(
                installed.strict_equals(callback.into()),
                "the target Window must expose the exact borrowed onerror callback"
            );
            Ok(())
        })
        .unwrap();
        drop(onerror_callback);
        // The main setter registered the borrowed callback. Its creation
        // context must neither hide it here nor expose it in the source world.
        #[cfg(feature = "devtools")]
        for (context, expected) in [
            (None, serde_json::json!([true, [true]])),
            (Some(isolated), serde_json::json!([false, []])),
        ] {
            let mut params = serde_json::json!({
                "expression": r#"[
                    typeof window.onerror === "function",
                    (getEventListeners(window).error ?? []).map(e => e.listener === window.onerror)
                ]"#,
                "includeCommandLineAPI": true,
                "returnByValue": true,
            });
            if let Some(id) = context {
                params["contextId"] = id.into();
            }
            let replies = vm
                .dispatch_inspector_protocol_message(
                    &serde_json::json!({
                        "id": 1,
                        "method": "Runtime.evaluate",
                        "params": params,
                    })
                    .to_string(),
                )
                .unwrap();
            let reply = replies.iter().find(|reply| reply["id"] == 1).unwrap();
            assert_eq!(
                reply["result"]["result"]["value"], expected,
                "{policy:?}, {context:?}: {reply}"
            );
        }

        vm.eval("addEventListener('error', event => { defaultErrorEvent = event; });")
            .unwrap();
        vm.eval_in_isolated_context(
            isolated,
            r#"
            addEventListener('error', function(event) {
                savedErrorEvent = event;
                errorFacts.listener.push([
                    this === window, event instanceof ErrorEvent, event instanceof Event,
                    event.isTrusted, event.target === window, event.currentTarget === window,
                    event.composedPath()[0] === window,
                    event.error.message === 'native-window-error'
                ]);
            });
        "#,
        )
        .unwrap();
        let builds = vm.layout_pass_observability_for_test().1;
        assert_eq!(
            vm.eval(
                r#"
                reportError(new Error('native-window-error'));
                JSON.stringify([
                    defaultErrorEvent instanceof ErrorEvent,
                    defaultErrorEvent.isTrusted,
                    defaultErrorEvent.defaultPrevented
                ])
            "#,
            )
            .unwrap(),
            "[true,true,true]",
            "{policy:?}"
        );
        assert_eq!(
            vm.eval_in_isolated_context(
                isolated,
                r#"JSON.stringify({
                    listener: errorFacts.listener,
                    handler: errorFacts.handler,
                    handlerEventIsErrorEvent,
                    noIsolatedListener: savedErrorEvent === null,
                    sameError: handlerError === handlerEvent.error
                })"#,
            )
            .unwrap(),
            r#"{"listener":[],"handler":[[true,true,true,true,true,true,true,true]],"handlerEventIsErrorEvent":true,"noIsolatedListener":true,"sameError":true}"#,
            "the main-world handler runs in the borrowed realm, but its listeners stay isolated: {policy:?}"
        );
        assert_eq!(
            vm.eval_in_isolated_context(isolated, r#"
                reportError(new Error('native-window-error'));
                JSON.stringify([errorFacts.listener, errorFacts.handler.length, savedErrorEvent !== handlerEvent])
            "#).unwrap(),
            "[[[true,true,true,true,true,true,true,true]],1,true]",
            "an isolated error must reach only the isolated registration: {policy:?}"
        );
        assert_eq!(
            vm.eval("defaultErrorEvent.defaultPrevented").unwrap(),
            "true"
        );
        assert_eq!(
            vm.layout_pass_observability_for_test().1,
            builds,
            "native exception reporting must not request layout: {policy:?}"
        );
    }
}

fn isolated_window_world_for_test(
    vm: &mut ScriptVm,
    execution_context_id: i64,
) -> crate::native_bridge::IsolatedWindowWorldId {
    let context_ptr = vm
        .page_isolated_world_contexts
        .context(execution_context_id)
        .map(|world| &world.context as *const v8::Global<v8::Context>)
        .expect("isolated Context should exist");
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        crate::native_bridge::isolated_window_world_for_context(scope.get_current_context())
            .ok_or_else(|| anyhow::anyhow!("isolated Context must carry a wrapper-world identity"))
    })
    .expect("isolated wrapper-world identity")
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn isolated_window_world_ids_reuse_names_across_frames_but_separate_isolates() {
    for policy in [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
        moli_page_types::LayoutPolicy::Realtime,
    ] {
        let mut vm = new_storage_test_vm("https://window-world-identity.test/");
        vm.set_layout_policy(policy);
        assert!(
            vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
                Ok(crate::native_bridge::isolated_window_world_for_context(
                    scope.get_current_context(),
                ))
            })
            .unwrap()
            .is_none(),
            "the main world has no isolated-world allocation: {policy:?}"
        );
        let builds = vm.layout_pass_observability_for_test().1;
        let first = vm.create_isolated_world("same-name", false).unwrap();
        let first_world = isolated_window_world_for_test(&mut vm, first);
        assert_eq!(vm.create_isolated_world("same-name", false).unwrap(), first);
        assert_eq!(isolated_window_world_for_test(&mut vm, first), first_world);
        let second = vm.create_isolated_world("different-name", false).unwrap();
        assert_ne!(isolated_window_world_for_test(&mut vm, second), first_world);

        vm.eval(
            "globalThis.frame=document.createElement('iframe');\
             (document.body||document.documentElement||document).appendChild(frame);'ready'",
        )
        .unwrap();
        let child_default =
            materialize_single_child_default_realm_for_test(&mut vm, "world identity child");
        let child_context_ptr = vm
            .child_frame_realm_context_ptr_for_execution_context_id(child_default)
            .expect("child default Context");
        assert!(
            vm.with_context_scope_by_ptr_and_checkpoint_for_test(child_context_ptr, |scope, _| {
                Ok(crate::native_bridge::isolated_window_world_for_context(
                    scope.get_current_context(),
                ))
            })
            .unwrap()
            .is_none()
        );
        let frame_id = vm
            .live_child_default_runtime_realm_inventory()
            .into_iter()
            .find(|realm| realm.context_id == child_default)
            .and_then(|realm| realm.frame_id)
            .expect("child frame identity");
        let child = vm
            .create_isolated_world_for_frame(&frame_id, "same-name", false)
            .unwrap();
        assert_ne!(child, first, "member Realms keep separate Context ids");
        assert_eq!(
            isolated_window_world_for_test(&mut vm, child),
            first_world,
            "same-name inspector worlds share one definition across frames: {policy:?}"
        );
        assert_eq!(
            vm.layout_pass_observability_for_test().1,
            builds,
            "world identity must not request geometry: {policy:?}"
        );

        let mut other_vm = new_storage_test_vm("https://other-window-world-identity.test/");
        other_vm.set_layout_policy(policy);
        let other = other_vm.create_isolated_world("same-name", false).unwrap();
        assert_ne!(
            isolated_window_world_for_test(&mut other_vm, other),
            first_world,
            "Host-local Context counters cannot identify wrapper worlds: {policy:?}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn isolated_window_world_reuse_does_not_revive_retired_realm_authority() {
    for policy in [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
        moli_page_types::LayoutPolicy::Realtime,
    ] {
        let mut vm = new_storage_test_vm("https://window-world-rewrite.test/");
        vm.set_layout_policy(policy);
        let isolated = vm.create_isolated_world("rewrite-world", false).unwrap();
        vm.eval_in_isolated_context(isolated, "globalThis.worldMarker=17")
            .unwrap();
        let world = isolated_window_world_for_test(&mut vm, isolated);
        let context_ptr = &vm
            .page_isolated_world_contexts
            .context(isolated)
            .unwrap()
            .context as *const v8::Global<v8::Context>;
        let binding = vm
            .with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, host_ptr| {
                let context = scope.get_current_context();
                let identity = unsafe { &*host_ptr }
                    .window_execution_context_identity_for_access_check(context)
                    .expect("isolated Realm authority");
                Ok(crate::native_bridge::WindowExecutionContextBinding::new(
                    identity.owner(),
                    identity.dispatch_scope(),
                    identity.realm_token(),
                    v8::Global::new(scope, context),
                ))
            })
            .unwrap();
        vm.eval(
            "document.open();document.write('<!doctype html><body>replacement</body>');\
             document.close();'done'",
        )
        .unwrap();
        assert_eq!(
            vm.create_isolated_world("rewrite-world", false).unwrap(),
            isolated,
            "document.open preserves the concrete Window Realm: {policy:?}"
        );
        assert_eq!(isolated_window_world_for_test(&mut vm, isolated), world);
        assert_eq!(
            vm.eval_in_isolated_context(isolated, "worldMarker")
                .unwrap(),
            "17"
        );
        assert!(binding.is_current(&vm._context_host.borrow()));
        vm.destroy_isolated_world_context(isolated);
        assert!(!binding.is_current(&vm._context_host.borrow()));
        let replacement = vm.create_isolated_world("rewrite-world", false).unwrap();
        assert_eq!(
            isolated_window_world_for_test(&mut vm, replacement),
            world,
            "a live world definition can outlive a retired member Realm: {policy:?}"
        );
        assert_eq!(
            vm.eval_in_isolated_context(replacement, "typeof worldMarker")
                .unwrap(),
            "undefined"
        );
        assert_ne!(replacement, isolated);
        assert!(!binding.is_current(&vm._context_host.borrow()));
    }
}

#[test]
fn inherited_isolated_world_identity_does_not_authorize_an_unregistered_context() {
    let mut vm = new_storage_test_vm("https://window-world-authority.test/");
    let isolated = vm.create_isolated_world("world-authority", false).unwrap();
    let world = isolated_window_world_for_test(&mut vm, isolated);
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host_ptr| {
        let foreign = v8::Context::new(scope, Default::default());
        crate::native_bridge::install_isolated_window_world_for_context(foreign, world);
        assert_eq!(
            crate::native_bridge::isolated_window_world_for_context(foreign),
            Some(world)
        );
        assert!(
            unsafe { &*host_ptr }
                .window_execution_context_identity_for_access_check(foreign)
                .is_none(),
            "wrapper-world membership must not manufacture Window/Realm authority"
        );
        Ok(())
    })
    .unwrap();
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn foreign_window_callbacks_use_the_target_context_in_the_listener_world() {
    for policy in [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
        moli_page_types::LayoutPolicy::Realtime,
    ] {
        let mut vm = new_storage_test_vm("https://foreign-window-world.test/");
        vm.set_layout_policy(policy);
        vm.eval(
            "globalThis.frame=document.createElement('iframe');\
             (document.body||document.documentElement||document).appendChild(frame);\
             globalThis.defaultOnly='parent-default';'ready'",
        )
        .unwrap();
        let child_default =
            materialize_single_child_default_realm_for_test(&mut vm, "foreign world callback");
        let frame_id = vm
            .live_child_default_runtime_realm_inventory()
            .into_iter()
            .find(|realm| realm.context_id == child_default)
            .and_then(|realm| realm.frame_id)
            .expect("child frame identity");
        let isolated = vm
            .create_isolated_world_for_frame(&frame_id, "cross-window-world", false)
            .unwrap();
        let builds = vm.layout_pass_observability_for_test().1;
        vm.eval_in_isolated_context(
            isolated,
            r#"
            globalThis.facts=[];
            globalThis.childWorldTag='child-isolated';
            parent.addEventListener('cross-world-probe', function(event) {
                facts.push([
                    this===parent, this!==window,
                    parent.defaultOnly===undefined, event.defaultOnly===undefined,
                    event instanceof parent.Event, !(event instanceof Event),
                    Object.getPrototypeOf(event)===parent.Event.prototype,
                    event.target===parent, event.currentTarget===parent,
                    event.composedPath()[0]===parent, window.event===event
                ]);
                parent.parentWorldTag='parent-isolated';
                globalThis.savedEvent=event;
                event.preventDefault();
            }); 'ready'
            "#,
        )
        .unwrap();
        let parent_result = vm
            .eval(
                r#"(() => {
                    const event=new Event('cross-world-probe',{cancelable:true});
                    event.defaultOnly='default-event';
                    return JSON.stringify([
                        dispatchEvent(event)===false, event.defaultPrevented,
                        globalThis.parentWorldTag===undefined
                    ]);
                })()"#,
            )
            .unwrap();
        let child_result = vm
            .eval_in_isolated_context(isolated, "JSON.stringify(facts)")
            .unwrap();
        assert_eq!(
            (parent_result.as_str(), child_result.as_str()),
            (
                "[true,true,true]",
                "[[true,true,true,true,true,true,true,true,true,true,true]]"
            ),
            "target-Window isolation must agree with Chromium: {policy:?}"
        );
        assert_eq!(
            vm.eval_in_isolated_context(
                isolated,
                "JSON.stringify([savedEvent.target===parent,\
                 savedEvent.currentTarget===null,savedEvent.composedPath().length===0,\
                 savedEvent.defaultPrevented,savedEvent.defaultOnly===undefined])",
            )
            .unwrap(),
            "[true,true,true,true,true]"
        );
        assert_eq!(
            vm.eval_in_isolated_context(
                isolated,
                "JSON.stringify([parent.frames[0]===window,parent[0]===window,\
                 Object.getOwnPropertyDescriptor(parent,'0').value===window,\
                 parent.document.querySelector('iframe').contentWindow===window])"
            )
            .unwrap(),
            "[true,true,true,true]",
            "all Window exposure paths use the same world member: {policy:?}"
        );
        let parent_isolated = vm
            .create_isolated_world("cross-window-world", false)
            .unwrap();
        assert_eq!(
            vm.eval_in_isolated_context(
                parent_isolated,
                "JSON.stringify([globalThis.parentWorldTag==='parent-isolated',\
                 document.querySelector('iframe').contentWindow.childWorldTag==='child-isolated',\
                 globalThis.defaultOnly===undefined])",
            )
            .unwrap(),
            "[true,true,true]",
            "explicit creation reuses the existing implicit member: {policy:?}"
        );
        assert_eq!(vm.layout_pass_observability_for_test().1, builds);
    }
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn implicit_window_world_members_retire_independently_and_release_the_host() {
    for policy in [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
        moli_page_types::LayoutPolicy::Realtime,
    ] {
        let mut vm = new_storage_test_vm("https://window-world-members.test/");
        vm.set_layout_policy(policy);
        vm.eval(
            "globalThis.frame=document.createElement('iframe');\
            (document.body||document.documentElement||document).appendChild(frame);'ready'",
        )
        .unwrap();
        let child_default =
            materialize_single_child_default_realm_for_test(&mut vm, "world member retirement");
        let frame_id = vm
            .live_child_default_runtime_realm_inventory()
            .into_iter()
            .find(|realm| realm.context_id == child_default)
            .and_then(|realm| realm.frame_id)
            .unwrap();
        let session =
            moli_page_types::DevToolsSessionKey::Attached("world-member-session".to_owned());
        let child = vm
            .ensure_isolated_world_for_frame_owner(Some(&session), &frame_id, "members", false)
            .unwrap();
        vm.eval_in_isolated_context(
            child,
            "parent.survivor='parent-world';parent.savedChild=window;\
             parent.addEventListener('retire-probe',()=>{parent.callbackWasRun=true});'ready'",
        )
        .unwrap();
        let parent = vm
            .page_isolated_world_contexts
            .contexts_with_ids()
            .find_map(|(id, world)| (!world.explicit && world.child_handle.is_none()).then_some(id))
            .unwrap();
        assert_eq!(
            isolated_window_world_for_test(&mut vm, child),
            isolated_window_world_for_test(&mut vm, parent)
        );
        let child_ptr = &vm
            .page_isolated_world_contexts
            .context(child)
            .unwrap()
            .context as *const v8::Global<v8::Context>;
        let binding = vm
            .with_context_scope_by_ptr_and_checkpoint_for_test(child_ptr, |scope, host_ptr| {
                let context = scope.get_current_context();
                let identity = unsafe { &*host_ptr }
                    .window_execution_context_identity_for_access_check(context)
                    .unwrap();
                Ok(crate::native_bridge::WindowExecutionContextBinding::new(
                    identity.owner(),
                    identity.dispatch_scope(),
                    identity.realm_token(),
                    v8::Global::new(scope, context),
                ))
            })
            .unwrap();
        vm.eval("frame.remove();dispatchEvent(new Event('retire-probe'));'removed'")
            .unwrap();
        assert!(vm.page_isolated_world_contexts.context(child).is_none());
        assert!(!binding.is_current(&vm._context_host.borrow()));
        assert_eq!(
            vm.eval_in_isolated_context(
                parent,
                "JSON.stringify([survivor==='parent-world',globalThis.callbackWasRun===undefined,\
             savedChild.closed===true])"
            )
            .unwrap(),
            "[true,true,true]",
            "{policy:?}"
        );
        assert_eq!(vm.retire_isolated_worlds_for_devtools_session(&session), 1);
        assert!(vm.page_isolated_world_contexts.context(parent).is_none());
        assert!(
            vm.prebootstrapped_child_default_contexts
                .borrow()
                .pending_isolated_count_for_test()
                == 0
        );
        drop(binding);
        let weak = vm.context_host_weak_for_test();
        let isolate = vm.renderer_document_isolate.clone();
        drop(vm);
        for _ in 0..2 {
            isolate.with_renderer_document_isolate_mut(|isolate| isolate.low_memory_notification());
        }
        assert!(
            weak.upgrade().is_none(),
            "weak world indices must not root the retired Host: {policy:?}"
        );
    }
}

#[test]
fn failed_target_window_world_bootstrap_does_not_publish_a_partial_realm() {
    let mut vm = new_storage_test_vm("https://window-world-failure.test/");
    vm.eval(
        "globalThis.frame=document.createElement('iframe');\
        (document.body||document.documentElement||document).appendChild(frame);'ready'",
    )
    .unwrap();
    materialize_single_child_default_realm_for_test(&mut vm, "world bootstrap failure");
    let root = vm
        .create_isolated_world("failed-target-member", false)
        .unwrap();
    vm._context_host
        .borrow_mut()
        .force_child_default_context_preflight_failure_for_test();
    let failure = vm
        .eval_in_isolated_context(root, "document.querySelector('iframe').contentWindow")
        .unwrap_err();
    assert!(
        failure
            .to_string()
            .contains("forced child default context preflight failure"),
        "{failure:#}"
    );
    drop(failure);
    assert_eq!(vm.page_isolated_world_contexts.len(), 1);
    assert!(
        vm.prebootstrapped_child_default_contexts
            .borrow()
            .pending_isolated_count_for_test()
            == 0
    );
    let weak = vm.context_host_weak_for_test();
    let isolate = vm.renderer_document_isolate.clone();
    drop(vm);
    for _ in 0..2 {
        isolate.with_renderer_document_isolate_mut(|isolate| isolate.low_memory_notification());
    }
    assert!(
        weak.upgrade().is_none(),
        "partial bootstrap must release its native Host"
    );
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn isolated_window_proxies_follow_child_navigation_in_surviving_worlds() {
    for policy in [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
        moli_page_types::LayoutPolicy::Realtime,
    ] {
        let mut vm = new_storage_test_vm("https://isolated-proxy-navigation.test/");
        vm.set_layout_policy(policy);
        vm.eval(
            "globalThis.frame=document.createElement('iframe');\
             frame.srcdoc='<!doctype html><body>first</body>';\
             (document.body||document.documentElement||document).appendChild(frame);'ready'",
        )
        .unwrap();
        run_child_navigation_commit_and_host_load_for_test(&mut vm, "first proxy document").await;
        let child_default = vm
            .live_child_default_runtime_realm_inventory()
            .into_iter()
            .next()
            .expect("the committed child must already own its default Realm")
            .context_id;
        let frame_id = vm
            .live_child_default_runtime_realm_inventory()
            .into_iter()
            .find(|realm| realm.context_id == child_default)
            .and_then(|realm| realm.frame_id)
            .unwrap();
        let child = vm
            .create_isolated_world_for_frame(&frame_id, "navigation-world", false)
            .unwrap();
        vm.eval_in_isolated_context(
            child,
            "globalThis.childTag='retired-child';parent.parentTag='survivor';\
             parent.savedChild=window;parent.oldClosure=()=>childTag;parent.addEventListener('old-child-listener',\
             ()=>{parent.oldListenerRan=true});'saved'",
        )
        .unwrap();
        let parent = vm
            .page_isolated_world_contexts
            .contexts_with_ids()
            .find_map(|(id, world)| (!world.explicit && world.child_handle.is_none()).then_some(id))
            .unwrap();
        let root = vm.create_isolated_world("navigation-root", false).unwrap();
        vm.eval_in_isolated_context(
            root,
            "globalThis.savedChild=document.querySelector('iframe').contentWindow;\
             savedChild.childTag='other-world-child';'saved'",
        )
        .unwrap();
        vm.eval("globalThis.savedDefault=frame.contentWindow;'saved'")
            .unwrap();

        for text in ["second", "third"] {
            vm.eval(&format!(
                "frame.srcdoc={};'navigating'",
                serde_json::to_string(&format!("<!doctype html><body>{text}</body>")).unwrap()
            ))
            .unwrap();
            run_child_navigation_commit_and_host_load_for_test(&mut vm, text).await;
            // Read the saved proxy first. An alias getter must not be needed
            // to attach the already-exposed proxy to the replacement Window.
            for context in [parent, root] {
                assert_eq!(
                    vm.eval_in_isolated_context(
                        context,
                        "savedChild.document.body.textContent+'|'+String(savedChild.childTag===undefined)",
                    )
                    .unwrap(),
                    format!("{text}|true"),
                    "saved proxy must already expose the new Window: {policy:?}"
                );
                assert_eq!(
                    vm.eval_in_isolated_context(
                        context,
                        "JSON.stringify([savedChild===frames[0],savedChild!==window,\
                         savedChild.Event.prototype!==Event.prototype])",
                    )
                    .unwrap(),
                    "[true,true,true]"
                );
            }
            assert!(vm.page_isolated_world_contexts.context(child).is_none());
            assert_eq!(
                vm.eval("String(savedDefault===frame.contentWindow)")
                    .unwrap(),
                "true"
            );
            assert_eq!(
                vm.eval_in_isolated_context(
                    parent,
                    "parentTag+'|'+String(globalThis.oldListenerRan===undefined)",
                )
                .unwrap(),
                "survivor|true"
            );
            assert_eq!(
                vm.eval_in_isolated_context(parent, "oldClosure()").unwrap(),
                "retired-child",
                "retained functions keep their outgoing inner global: {policy:?}"
            );
            assert_eq!(
                vm.eval("String(dispatchEvent(new Event('old-child-listener')))")
                    .unwrap(),
                "true"
            );
        }
        let explicit = vm
            .create_isolated_world_for_frame(&frame_id, "navigation-world", false)
            .unwrap();
        assert_ne!(child, explicit);
        assert_eq!(
            vm.eval_in_isolated_context(
                explicit,
                "String(parent.parentTag===undefined)+'|'+String(globalThis.childTag===undefined)",
            )
            .unwrap(),
            "false|true"
        );
        assert_eq!(
            isolated_window_world_for_test(&mut vm, explicit),
            isolated_window_world_for_test(&mut vm, parent)
        );
        vm.eval("frame.remove();'removed'").unwrap();
        for context in [parent, root] {
            assert_eq!(
                vm.eval_in_isolated_context(context, "String(savedChild.closed)")
                    .unwrap(),
                "true"
            );
        }
        let weak = vm.context_host_weak_for_test();
        let isolate = vm.renderer_document_isolate.clone();
        drop(vm);
        for _ in 0..2 {
            isolate.with_renderer_document_isolate_mut(|isolate| isolate.low_memory_notification());
        }
        assert!(weak.upgrade().is_none(), "{policy:?}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn isolated_proxy_navigation_rechecks_origin_and_universal_access() {
    for policy in [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
        moli_page_types::LayoutPolicy::Realtime,
    ] {
        let mut vm = new_storage_test_vm("https://isolated-proxy-origin.test/");
        vm.set_layout_policy(policy);
        vm.eval("globalThis.frame=document.createElement('iframe');frame.srcdoc='<body>first</body>';(document.body||document.documentElement||document).appendChild(frame);'ready'").unwrap();
        run_child_navigation_commit_and_host_load_for_test(&mut vm, "origin proxy setup").await;
        let enforced = vm.create_isolated_world("enforced-proxy", false).unwrap();
        let universal = vm.create_isolated_world("universal-proxy", true).unwrap();
        for context in [enforced, universal] {
            vm.eval_in_isolated_context(context,"globalThis.savedChild=document.querySelector('iframe').contentWindow;savedChild.childTag='old';'saved'").unwrap();
        }
        vm.eval("frame.removeAttribute('srcdoc');frame.src='data:text/html,<body>opaque-secret</body>'; 'navigate'").unwrap();
        run_child_navigation_commit_and_host_load_for_test(&mut vm, "opaque proxy replacement")
            .await;
        assert_eq!(vm.eval_in_isolated_context(enforced,
            "(()=>{try{savedChild.document;return 'accepted'}catch(error){return error.name+':'+(error instanceof DOMException)}})()")
            .unwrap(),"SecurityError:true","{policy:?}");
        assert_eq!(
            vm.eval_in_isolated_context(
                universal,
                "savedChild.document.body.textContent+'|'+String(savedChild.childTag===undefined)"
            )
            .unwrap(),
            "opaque-secret|true",
            "{policy:?}"
        );
        for context in [enforced, universal] {
            assert_eq!(
                vm.eval_in_isolated_context(
                    context,
                    r#"(() => {
                        const reads = [
                            ['index', () => savedChild === frames[0]],
                            ['self', () => savedChild.self === savedChild],
                            ['window', () => savedChild.window === savedChild],
                            ['frames', () => savedChild.frames === savedChild],
                            ['parent', () => savedChild.parent === window],
                            ['top', () => savedChild.top === window],
                            ['descriptor', () => Object.getOwnPropertyDescriptor(savedChild, 'self').get.call(savedChild) === savedChild],
                        ];
                        return JSON.stringify(reads.map(([name, read]) => {
                            try { return name + ':' + read(); }
                            catch (error) { return name + ':' + error.name; }
                        }));
                    })()"#
                )
                .unwrap(),
                r#"["index:true","self:true","window:true","frames:true","parent:true","top:true","descriptor:true"]"#,
                "{policy:?}"
            );
        }
        vm.eval("frame.srcdoc='<body>restored</body>'; 'navigate'")
            .unwrap();
        run_child_navigation_commit_and_host_load_for_test(&mut vm, "same-origin proxy restored")
            .await;
        for context in [enforced, universal] {
            assert_eq!(
                vm.eval_in_isolated_context(
                    context,
                    "savedChild.document.body.textContent+'|'+String(savedChild===frames[0])"
                )
                .unwrap(),
                "restored|true",
                "{policy:?}"
            );
        }
    }
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn closed_isolated_session_proxies_are_not_restored_by_navigation() {
    let mut vm = new_storage_test_vm("https://isolated-proxy-session.test/");
    vm.eval("globalThis.frame=document.createElement('iframe');frame.srcdoc='<body>first</body>';(document.body||document.documentElement||document).appendChild(frame);'ready'").unwrap();
    run_child_navigation_commit_and_host_load_for_test(&mut vm, "session proxy setup").await;
    let session = moli_page_types::DevToolsSessionKey::Attached("proxy-session".to_owned());
    let root = vm
        .ensure_isolated_world_for_owner(Some(&session), "session-root", false)
        .unwrap();
    vm.eval_in_isolated_context(
        root,
        "globalThis.savedChild=document.querySelector('iframe').contentWindow;'saved'",
    )
    .unwrap();
    let retained = vm
        .page_isolated_world_contexts
        .context(root)
        .unwrap()
        .context
        .clone();
    assert_eq!(vm.retire_isolated_worlds_for_devtools_session(&session), 2);
    assert_eq!(vm.page_isolated_world_contexts.len(), 0);
    vm.eval("frame.srcdoc='<body>second</body>'; 'navigate'")
        .unwrap();
    run_child_navigation_commit_and_host_load_for_test(&mut vm, "closed session navigation").await;
    assert_eq!(
        vm.page_isolated_world_contexts.len(),
        0,
        "retained JS proxies must not revive a closed session's execution authority"
    );
    drop(retained);
    let weak = vm.context_host_weak_for_test();
    let isolate = vm.renderer_document_isolate.clone();
    drop(vm);
    for _ in 0..2 {
        isolate.with_renderer_document_isolate_mut(|isolate| isolate.low_memory_notification());
    }
    assert!(weak.upgrade().is_none());
}

#[test]
fn reused_isolated_proxy_recovers_after_bootstrap_fails_after_attachment() {
    let mut vm = new_storage_test_vm("https://isolated-proxy-abort.test/");
    vm.eval("globalThis.frame=document.createElement('iframe');(document.body||document.documentElement||document).appendChild(frame);'ready'").unwrap();
    materialize_single_child_default_realm_for_test(&mut vm, "proxy abort setup");
    let root = vm.create_isolated_world("abort-root", false).unwrap();
    vm.eval_in_isolated_context(root,"globalThis.savedChild=document.querySelector('iframe').contentWindow;savedChild.oldTag='outgoing';'saved'").unwrap();
    let (child, token) = vm
        .page_isolated_world_contexts
        .contexts_with_ids()
        .find_map(|(id, world)| {
            (!world.explicit && world.child_handle.is_some())
                .then_some((id, world.runtime_observable_context_token))
        })
        .unwrap();
    let resource_owner_id = vm.resource_owner_id;
    vm._context_host
        .borrow_mut()
        .retire_isolated_window_execution_context(token, resource_owner_id);
    vm._context_host
        .borrow()
        .fail_next_reused_isolated_proxy_bootstrap_for_test();
    let failure = vm
        .eval_in_isolated_context(root, "document.querySelector('iframe').contentWindow")
        .unwrap_err();
    assert!(
        failure
            .to_string()
            .contains("forced isolated WindowProxy bootstrap failure after attachment"),
        "{failure:#}"
    );
    drop(failure);
    vm.destroy_isolated_world_context(child);
    assert_eq!(vm.eval_in_isolated_context(root,
        "String(savedChild===document.querySelector('iframe').contentWindow)+'|'+String(savedChild.oldTag===undefined)+'|'+String(savedChild.document===frames[0].document)")
        .unwrap(),"true|true|true");
    let weak = vm.context_host_weak_for_test();
    let isolate = vm.renderer_document_isolate.clone();
    drop(vm);
    for _ in 0..2 {
        isolate.with_renderer_document_isolate_mut(|isolate| isolate.low_memory_notification());
    }
    assert!(weak.upgrade().is_none());
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "current_thread")]
async fn named_inspector_world_promotes_implicit_members_within_its_session() {
    for policy in [
        moli_page_types::LayoutPolicy::Mock,
        moli_page_types::LayoutPolicy::Lazy,
    ] {
        let mut vm = new_storage_test_vm("https://named-inspector-world.test/");
        vm.set_layout_policy(policy);
        vm.eval("globalThis.frame=document.createElement('iframe');(document.body||document.documentElement||document).appendChild(frame);'ready'").unwrap();
        let child_default =
            materialize_single_child_default_realm_for_test(&mut vm, "named world child");
        let frame_id = vm
            .live_child_default_runtime_realm_inventory()
            .into_iter()
            .find(|realm| realm.context_id == child_default)
            .and_then(|realm| realm.frame_id)
            .unwrap();
        let session =
            moli_page_types::DevToolsSessionKey::Attached("named-world-session".to_owned());
        let child = vm
            .ensure_isolated_world_for_frame_owner(Some(&session), &frame_id, "W", false)
            .unwrap();
        vm.eval_in_isolated_context(child, "parent.marker=1;globalThis.childMarker=2;'written'")
            .unwrap();
        let implicit = vm
            .page_isolated_world_contexts
            .contexts_with_ids()
            .find_map(|(id, member)| {
                (!member.explicit && member.child_handle.is_none() && member.name == "W")
                    .then_some(id)
            })
            .unwrap();
        let count = vm.page_isolated_world_contexts.len();
        let parent = vm
            .ensure_isolated_world_for_owner(Some(&session), "W", false)
            .unwrap();
        assert_eq!(
            parent, implicit,
            "promote the same member Context, without replacing its global: {policy:?}"
        );
        assert_eq!(vm.page_isolated_world_contexts.len(), count);
        assert_eq!(vm.eval_in_isolated_context(parent, "marker").unwrap(), "1");
        assert_eq!(
            isolated_window_world_for_test(&mut vm, parent),
            isolated_window_world_for_test(&mut vm, child)
        );
        assert!(
            vm.page_isolated_world_contexts
                .context(parent)
                .unwrap()
                .explicit
        );
        assert_eq!(vm.eval("typeof marker").unwrap(), "undefined");
        assert_eq!(
            vm.eval_in_isolated_context(
                parent,
                "document.querySelector('iframe').contentWindow.childMarker"
            )
            .unwrap(),
            "2"
        );
        let other_session =
            moli_page_types::DevToolsSessionKey::Attached("other-world-session".to_owned());
        let other = vm
            .ensure_isolated_world_for_owner(Some(&other_session), "W", false)
            .unwrap();
        assert_ne!(
            isolated_window_world_for_test(&mut vm, other),
            isolated_window_world_for_test(&mut vm, parent)
        );
        assert_eq!(
            vm.eval_in_isolated_context(other, "typeof marker").unwrap(),
            "undefined"
        );
        assert_eq!(vm.retire_isolated_worlds_for_devtools_session(&session), 2);
        assert_eq!(
            vm.eval_in_isolated_context(other, "typeof marker").unwrap(),
            "undefined"
        );
        assert!(vm.eval_in_isolated_context(parent, "marker").is_err());
    }
}

#[cfg(feature = "devtools")]
#[test]
fn renderer_output_settlement_records_contexts_without_materializing_ordinary_messages() {
    use crate::runtime::{
        PendingRendererOutputRecord, RendererOutputItem, RendererProtocolObservation,
        RendererRuntimeInspectorMessage, RendererRuntimeInspectorMessageBatch,
    };
    let mut vm = new_storage_test_vm("https://inspector-output.test/");
    vm.dispatch_inspector_protocol_message(r#"{"id":1,"method":"Runtime.enable"}"#)
        .unwrap();
    let default_id = vm.default_execution_context_id().unwrap();
    let isolated_id = vm.create_isolated_world("output-probe", false).unwrap();
    vm.take_runtime_inspector_messages(None);
    vm.bind_page_command_output_for_test(crate::PageId::new_for_testing(12345));
    let raw = format!(
        r#"{{"method":"Debugger.scriptParsed","params":{{"sourceMapURL":"{}","text":"\ud800"}}}}"#,
        "x".repeat(1024 * 1024)
    );
    let source = moli_inspector_json::InspectorJson::from_slice(raw.as_bytes()).unwrap();
    let encoded = source.to_string();
    let created = |id, name, default| {
        serde_json::json!({
        "method":"Runtime.executionContextCreated", "params":{"context":{
            "id":id,"uniqueId":format!("realm-{id}"),"name":name,"origin":"https://inspector-output.test",
            "auxData":{"isDefault":default,"type":if default {"default"} else {"isolated"}}
        }}})
    };
    let destroyed = |id| {
        serde_json::json!({"method":"Runtime.executionContextDestroyed",
        "params":{"executionContextId":id,"executionContextUniqueId":format!("realm-{id}")}})
    };
    let cleared = serde_json::json!({"method":"Runtime.executionContextsCleared"});
    for (step, events) in [
        vec![
            cleared.clone(),
            created(default_id, "default", true),
            created(isolated_id, "output-probe", false),
        ],
        vec![destroyed(default_id), destroyed(isolated_id)],
        vec![
            created(default_id, "default", true),
            created(isolated_id, "output-probe", false),
        ],
        vec![cleared],
    ]
    .into_iter()
    .enumerate()
    {
        let mut messages = events
            .into_iter()
            .enumerate()
            .map(|(index, event)| {
                if (step + index) % 2 == 0 {
                    RendererRuntimeInspectorMessage::from_v8_inspector_message(event)
                } else {
                    RendererRuntimeInspectorMessage::protocol(event)
                }
            })
            .collect::<Vec<_>>();
        messages.insert(1, RendererRuntimeInspectorMessage::protocol(source.clone()));
        let count = messages.len();
        let agent = vm.devtools_agent_token();
        vm.append_renderer_output_records([PendingRendererOutputRecord::observation(
            None,
            RendererProtocolObservation::RuntimeInspector(
                RendererRuntimeInspectorMessageBatch::new(
                    agent,
                    moli_page_types::DevToolsSessionKey::Primary,
                    messages,
                ),
            ),
        )]);
        let output = vm
            .settle_renderer_output_publication()
            .expect("actual renderer output settlement");
        assert!(
            !source.is_materialized(),
            "ordinary notification was decoded at step {step}"
        );
        let batch = output
            .records()
            .iter()
            .find_map(|record| match record.item() {
                RendererOutputItem::Observation(RendererProtocolObservation::RuntimeInspector(
                    batch,
                )) => Some(batch),
                _ => None,
            })
            .unwrap();
        assert_eq!(batch.messages.len(), count);
        let RendererRuntimeInspectorMessage::Protocol(notice) = &batch.messages[1] else {
            panic!("ordinary protocol notification")
        };
        assert!(!notice.payload().is_materialized());
        assert_eq!(notice.payload().to_string(), encoded);
        let alive = step % 2 == 0;
        assert_eq!(
            vm.default_execution_context_id(),
            alive.then_some(default_id)
        );
        assert_eq!(
            vm.inspector_execution_context_id_for_isolated_context(isolated_id),
            alive.then_some(isolated_id)
        );
        assert_eq!(
            vm.page_isolated_world_contexts
                .context(isolated_id)
                .unwrap()
                .inspector_execution_context_realm_id,
            alive.then(|| format!("realm-{isolated_id}"))
        );
    }
}
