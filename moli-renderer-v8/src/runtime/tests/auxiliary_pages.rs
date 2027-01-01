#[path = "auxiliary_pages/split30_registry_native_owner.rs"]
mod split30_registry_native_owner;

use super::*;
use crate::RendererPopupActivationSource;

async fn create_cross_origin_isolated_popup_test_page(
    runtime: &JsRuntime,
    loader: &ResourceRequestClient,
    path: &str,
) -> RendererPageHandle {
    let url = url::Url::parse(&format!("https://shared-memory.test/{path}")).unwrap();
    let (page, _, _, _, _) = runtime
        .start_create_html_page_from_response(
            runtime.reserve_page_for_creation(),
            url.clone(),
            url,
            None,
            false,
            0,
            200,
            vec![
                ("content-type".to_owned(), b"text/html".to_vec()),
                (
                    "cross-origin-opener-policy".to_owned(),
                    b"same-origin".to_vec(),
                ),
                (
                    "cross-origin-embedder-policy".to_owned(),
                    b"require-corp".to_vec(),
                ),
            ],
            loader,
            crate::RendererWebStorageHandles::ephemeral(),
            "<!doctype html><body>isolated page</body>".to_owned(),
            None,
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
            crate::RendererDocumentOptions::default(),
        )
        .unwrap()
        .await_ready()
        .await
        .unwrap();
    page
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn related_popup_shares_memory_with_its_cross_origin_isolated_opener() {
    let runtime = JsRuntime::initialize();
    runtime
        .browser_context_runtime()
        .delegate_auxiliary_document_responses_to_browser();
    let (tx, mut rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut opener =
        create_cross_origin_isolated_popup_test_page(&runtime, &loader, "opener").await;
    rx.drain();
    let (opened, _) = opener
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "globalThis.popup = open('about:blank', '_blank'); !!popup".to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(renderer_json_value(opened), Some(serde_json::json!(true)));
    let publications = rx.drain();
    let activations = popup_activations_for_page(&publications, &opener);
    assert_eq!(activations.len(), 1);
    let pending = activations[0].pending_auxiliary_page().unwrap();
    let crate::RendererPopupActivationParts {
        session_storage_store: session_storage,
        initial_empty_document_storage_key: storage_key,
        ..
    } = activations[0].clone().into_parts();
    let blank = url::Url::parse("about:blank").unwrap();
    let (mut popup, _, _, _, _) = runtime
        .start_create_html_page_from_response(
            pending.page_reservation(),
            blank.clone(),
            blank,
            None,
            false,
            0,
            200,
            vec![("content-type".to_owned(), b"text/html".to_vec())],
            &loader,
            crate::RendererWebStorageHandles::new(
                moli_web_storage::new_test_web_storage_store(),
                session_storage.unwrap(),
            ),
            "<!doctype html><body>popup</body>".to_owned(),
            storage_key,
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
            crate::RendererDocumentOptions::default(),
        )
        .unwrap()
        .await_ready()
        .await
        .unwrap();
    let (ready, _) = popup
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: r#"
                globalThis.delivery = new Promise(resolve => {
                    onmessage = event => {
                        Atomics.store(new Int32Array(event.data), 0, 42);
                        resolve("message");
                    };
                    onmessageerror = () => resolve("messageerror");
                });
                crossOriginIsolated
            "#
            .to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(renderer_json_value(ready), Some(serde_json::json!(true)));
    let (sent, _) = opener
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: r#"
                globalThis.buffer = new SharedArrayBuffer(4);
                popup.postMessage(buffer, '*');
                crossOriginIsolated
            "#
            .to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(renderer_json_value(sent), Some(serde_json::json!(true)));
    let (reply, _) = tokio::time::timeout(
        Duration::from_secs(10),
        popup.run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "delivery".to_owned(),
            await_promise: true,
        }),
    )
    .await
    .expect("renderer-owned popup should receive its message")
    .unwrap();
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("message"))
    );
    let (value, _) = opener
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "Atomics.load(new Int32Array(buffer), 0)".to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    popup.close_async().await.unwrap();
    opener.close_async().await.unwrap();
    assert_eq!(renderer_json_value(value), Some(serde_json::json!(42)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn isolated_same_origin_pages_in_separate_groups_cannot_share_memory() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut sender =
        create_cross_origin_isolated_popup_test_page(&runtime, &loader, "sender").await;
    let mut receiver =
        create_cross_origin_isolated_popup_test_page(&runtime, &loader, "receiver").await;
    let (ready, _) = receiver
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: r#"
            globalThis.receiver = new BroadcastChannel("shared-memory-group");
            globalThis.delivery = new Promise(resolve => {
                receiver.onmessage = () => resolve("message");
                receiver.onmessageerror = () => resolve("messageerror");
            });
            crossOriginIsolated
        "#
            .to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(renderer_json_value(ready), Some(serde_json::json!(true)));
    let (sent, _) = sender
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: r#"
                new BroadcastChannel("shared-memory-group").postMessage(new SharedArrayBuffer(4));
                crossOriginIsolated
            "#
            .to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(renderer_json_value(sent), Some(serde_json::json!(true)));
    let (reply, _) = tokio::time::timeout(
        Duration::from_secs(10),
        receiver.run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "delivery".to_owned(),
            await_promise: true,
        }),
    )
    .await
    .expect("BroadcastChannel should report the delivery result")
    .unwrap();
    sender.close_async().await.unwrap();
    receiver.close_async().await.unwrap();
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("messageerror"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn related_popup_initial_document_inherits_layout_configuration() {
    use moli_page_types::LayoutPolicy;

    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for (policy, scrollbars_hidden, client_size) in [
        (LayoutPolicy::Mock, false, [100, 20]),
        (LayoutPolicy::Lazy, false, [200, 100]),
        (LayoutPolicy::Lazy, true, [200, 100]),
        (LayoutPolicy::Realtime, false, [200, 100]),
        (LayoutPolicy::Realtime, true, [200, 100]),
    ] {
        let runtime = JsRuntime::initialize();
        runtime
            .browser_context_runtime()
            .delegate_auxiliary_document_responses_to_browser();
        runtime
            .renderer_owner_handle()
            .configure_layout(policy, scrollbars_hidden)
            .unwrap();
        let mut page = create_test_html_page_with_navigation_dispatch(
            &runtime,
            &loader,
            url::Url::parse("https://example.test/popup-layout").unwrap(),
            "<!doctype html><body>opener</body>",
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
        )
        .await;
        let (reply, _) = page
            .run_async_command(RendererPageCommand::EvaluateExpression {
                // Measure the initial document in the turn that opens it.
                expression: r#"(() => {
                    const popup = window.open('about:blank', '_blank');
                    try {
                        const scroller = popup.document.createElement('div');
                        scroller.style.cssText =
                            'position:absolute;left:0;top:0;width:200px;height:100px;overflow:scroll';
                        scroller.innerHTML = '<div style="width:400px;height:300px"></div>';
                        popup.document.body.append(scroller);
                        const client = [scroller.clientWidth, scroller.clientHeight];
                        scroller.style.width = '240px';
                        return JSON.stringify([...client, scroller.getBoundingClientRect().width]);
                    } finally {
                        popup.close();
                    }
                })()"#
                    .to_owned(),
                await_promise: false,
            })
            .await
            .expect("initial popup geometry should be readable");
        page.close_async().await.unwrap();

        let result = renderer_json_value(reply).expect("popup measurement should return a value");
        let measured: [i64; 3] = serde_json::from_str(result.as_str().unwrap()).unwrap();
        assert_eq!(
            measured[..2],
            client_size,
            "{policy:?}, scrollbars_hidden={scrollbars_hidden}"
        );
        if policy == LayoutPolicy::Realtime {
            assert_eq!(
                measured[2], 240,
                "Realtime popup must update the same-turn read"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn popup_request_context_keeps_the_accepted_source_url_and_referrer_policy() {
    let runtime = JsRuntime::initialize();
    runtime
        .browser_context_runtime()
        .delegate_auxiliary_document_responses_to_browser();
    let (tx, mut rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let source = url::Url::parse("https://source.test/accepted?query=value#fragment").unwrap();
    let mut page = create_test_html_page_with_navigation_dispatch(
        &runtime,
        &loader,
        source.clone(),
        "<!doctype html><meta name=referrer content=origin><body><a id=link href='https://destination.test/link' target=link rel=noreferrer>link</a>",
        RendererTopLevelNavigationDispatch::DelegateToBrowser,
    )
    .await;
    rx.drain();
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "open('https://destination.test/child','child');open('https://destination.test/private','private','noreferrer');document.getElementById('link').click();document.querySelector('meta').content='unsafe-url';history.replaceState(null,'','/later');true".to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(renderer_json_value(reply), Some(serde_json::json!(true)));
    let publications = rx.drain();
    let activations = popup_activations_for_page(&publications, &page);
    assert_eq!(activations.len(), 3);
    for (activation, (expected_policy, expected_referrer)) in activations.iter().zip([
        ("origin", "https://source.test/"),
        ("no-referrer", ""),
        ("no-referrer", ""),
    ]) {
        let initiator = activation.navigation_initiator().unwrap();
        assert_eq!(initiator.url(), &source);
        assert_eq!(
            initiator.request_metadata().referrer_policy.as_deref(),
            Some(expected_policy)
        );
        assert_eq!(
            initiator.document_referrer(&url::Url::parse(activation.url()).unwrap()),
            expected_referrer
        );
    }
    drop(activations);
    drop(publications);
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nested_srcdoc_popup_requests_use_the_ancestor_document_referrer_url() {
    let runtime = JsRuntime::initialize();
    runtime
        .browser_context_runtime()
        .delegate_auxiliary_document_responses_to_browser();
    let (tx, mut rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let source = url::Url::parse("https://source.test/ancestor?accepted=true#fragment").unwrap();
    let mut page = create_test_html_page_with_navigation_dispatch(
        &runtime,
        &loader,
        source.clone(),
        "<!doctype html><base href='https://different.test/base/'><body></body>",
        RendererTopLevelNavigationDispatch::DelegateToBrowser,
    )
    .await;
    rx.drain();
    let inner = "<!doctype html><meta name=referrer content=origin><a id=link href='https://destination.test/link' target=link rel=opener>link</a><script>open('https://destination.test/child','child');document.getElementById('link').click();</script>";
    let outer = format!(
        "<!doctype html><body><script>const frame=document.createElement('iframe');frame.srcdoc={};document.body.append(frame);</script>",
        serde_json::to_string(inner)
            .unwrap()
            .replace("</script>", "<\\/script>")
    );
    page.run_async_command(RendererPageCommand::EvaluateExpression {
        expression: format!(
            "const frame=document.createElement('iframe');frame.srcdoc={};document.body.append(frame);true",
            serde_json::to_string(&outer).unwrap()
        ),
        await_promise: false,
    })
    .await
    .unwrap();
    page.run_async_command(
        RendererPageCommand::CompleteChildFrameLifecycleWorkBestEffort {
            timeout_ms: 2_000,
            loader: loader.clone(),
        },
    )
    .await
    .unwrap();
    let publications = rx.drain();
    let activations = popup_activations_for_page(&publications, &page);
    assert_eq!(activations.len(), 2);
    for activation in &activations {
        let initiator = activation.navigation_initiator().unwrap();
        assert_eq!(initiator.url(), &source);
        assert_eq!(
            initiator.origin().ascii_serialization(),
            "https://source.test"
        );
        assert_eq!(
            initiator.document_referrer(&url::Url::parse(activation.url()).unwrap()),
            "https://source.test/"
        );
    }
    drop(activations);
    drop(publications);
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opaque_popup_initiators_do_not_send_a_referrer_from_their_http_url() {
    let runtime = JsRuntime::initialize();
    runtime
        .browser_context_runtime()
        .delegate_auxiliary_document_responses_to_browser();
    let (tx, mut rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let source = url::Url::parse("https://source.test/private?secret=value").unwrap();
    let (mut page, _, _, _, _) = runtime.create_html_page_from_response(
        source.clone(), source.clone(), None, false, 0, 200,
        vec![
            ("content-type".to_owned(), b"text/html".to_vec()),
            ("content-security-policy".to_owned(), b"sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox".to_vec()),
        ], &loader, crate::RendererWebStorageHandles::ephemeral(),
        "<!doctype html><meta name=referrer content=unsafe-url><a id=link target=link rel=opener href='https://source.test/link'>link</a>".to_owned(),
        crate::RendererDocumentOptions::default(),
    ).await.unwrap();
    rx.drain();
    page.run_async_command(RendererPageCommand::EvaluateExpression {
        expression:
            "open('https://source.test/child','child');document.getElementById('link').click();true"
                .to_owned(),
        await_promise: false,
    })
    .await
    .unwrap();
    let publications = rx.drain();
    let activations = popup_activations_for_page(&publications, &page);
    assert_eq!(activations.len(), 2);
    for activation in &activations {
        let initiator = activation.navigation_initiator().unwrap();
        assert_eq!(initiator.url(), &source);
        assert!(initiator.origin().is_opaque());
        assert_eq!(
            initiator.request_metadata().referrer_policy.as_deref(),
            Some("no-referrer")
        );
        assert_eq!(
            initiator.document_referrer(&url::Url::parse(activation.url()).unwrap()),
            ""
        );
    }
    drop(activations);
    drop(publications);
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selected_navigation_referrer_precedes_parser_and_document_start_scripts() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let url = url::Url::parse("https://destination.test/child").unwrap();
    for referrer in ["https://source.test/accepted", ""] {
        let (mut page, _, _, _, _) = runtime
            .create_html_page_from_response(
                url.clone(),
                url.clone(),
                None,
                false,
                0,
                200,
                vec![
                    ("content-type".to_owned(), b"text/html".to_vec()),
                    ("referrer-policy".to_owned(), b"no-referrer".to_vec()),
                ],
                &loader,
                crate::RendererWebStorageHandles::ephemeral(),
                "<!doctype html><script>window.parserReferrer=document.referrer</script>"
                    .to_owned(),
                crate::RendererDocumentOptions {
                    main_document_commit: Some(crate::RendererMainDocumentCommit {
                        frame_id: "referrer-frame".to_owned(),
                        loader_id: "referrer-loader".to_owned(),
                        url: url.to_string(),
                        unreachable_url: None,
                        security_origin: "https://destination.test".to_owned(),
                        secure_context_type: "Secure".to_owned(),
                        document_referrer: Some(referrer.to_owned()),
                        timestamp: 0.0,
                        session_history_position: None,
                        browsing_context_group: None,
                    }),
                    document_start_scripts: vec![crate::DocumentStartScript {
                        registry_key: None,
                        devtools_session: None,
                        source: "window.startReferrer=document.referrer".to_owned(),
                        world_name: None,
                        has_bidi_channel_argument: false,
                        bidi_channel_handoffs: Vec::new(),
                    }],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let (reply, _) = page
            .run_async_command(RendererPageCommand::EvaluateExpression {
                expression: "JSON.stringify([document.referrer,startReferrer,parserReferrer])"
                    .to_owned(),
                await_promise: false,
            })
            .await
            .unwrap();
        assert_eq!(
            renderer_json_value(reply),
            Some(serde_json::Value::String(
                serde_json::json!([referrer, referrer, referrer]).to_string()
            ))
        );
        page.close_async().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn noopener_initial_pages_keep_creator_security_and_fresh_session_storage() {
    let runtime = JsRuntime::initialize();
    runtime
        .browser_context_runtime()
        .delegate_auxiliary_document_responses_to_browser();
    let (tx, mut rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for (origin, secure) in [("https://source.test", true), ("http://source.test", false)] {
        let source_url = url::Url::parse(&format!("{origin}/creator")).unwrap();
        let storage = crate::RendererWebStorageHandles::ephemeral();
        let (mut parent, _, _, _, _) = runtime
            .start_create_html_page_from_response(
                runtime.reserve_page_for_creation(),
                source_url.clone(),
                source_url,
                None,
                false,
                0,
                200,
                vec![("content-type".to_owned(), b"text/html".to_vec())],
                &loader,
                storage.clone(),
                "<!doctype html><body>creator</body>".to_owned(),
                None,
                RendererTopLevelNavigationDispatch::DelegateToBrowser,
                crate::RendererDocumentOptions::default(),
            )
            .unwrap()
            .await_ready()
            .await
            .unwrap();
        for (href, features) in [
            ("", "noopener"),
            ("about:blank", "noopener"),
            ("", "noreferrer"),
            ("about:blank", "noreferrer"),
        ] {
            rx.drain();
            let (reply, _) = parent.run_async_command(RendererPageCommand::EvaluateExpression {
                expression: format!("localStorage.setItem('shared','creator');sessionStorage.setItem('private','creator');open({href:?},'detached',{features:?})===null"),
                await_promise: false,
            }).await.unwrap();
            assert_eq!(renderer_json_value(reply), Some(serde_json::json!(true)));
            let publications = rx.drain();
            let activations = popup_activations_for_page(&publications, &parent);
            assert_eq!(activations.len(), 1);
            let activation = &activations[0];
            assert!(matches!(
                activation.source(),
                RendererPopupActivationSource::Window {
                    exposes_opener: false,
                    ..
                }
            ));
            let pending = activation
                .pending_auxiliary_page()
                .expect("noopener has a concrete initial Page");
            let crate::RendererPopupActivationParts {
                session_storage_store: session_storage,
                initial_empty_document_storage_key: storage_key,
                ..
            } = activation.clone().into_parts();
            let blank = url::Url::parse("about:blank").unwrap();
            let (mut child, _, _, _, _) = runtime
                .start_create_html_page_from_response(
                    pending.page_reservation(),
                    blank.clone(),
                    blank,
                    None,
                    false,
                    0,
                    200,
                    vec![("content-type".to_owned(), b"text/html".to_vec())],
                    &loader,
                    crate::RendererWebStorageHandles::new(
                        storage.local_storage(),
                        session_storage.unwrap(),
                    ),
                    "<!doctype html><body></body>".to_owned(),
                    storage_key,
                    RendererTopLevelNavigationDispatch::DelegateToBrowser,
                    crate::RendererDocumentOptions::default(),
                )
                .unwrap()
                .await_ready()
                .await
                .unwrap();
            let (reply, _) = child.run_async_command(RendererPageCommand::EvaluateExpression {
                expression: "JSON.stringify([location.href,origin,isSecureContext,opener===null,document.baseURI,localStorage.getItem('shared'),sessionStorage.getItem('private'),document.referrer])".to_owned(),
                await_promise: false,
            }).await.unwrap();
            assert_eq!(
                renderer_json_value(reply),
                Some(serde_json::Value::String(
                    serde_json::json!([
                        "about:blank",
                        origin,
                        secure,
                        true,
                        "about:blank",
                        "creator",
                        null,
                        if features == "noreferrer" {
                            String::new()
                        } else {
                            format!("{origin}/")
                        }
                    ])
                    .to_string()
                )),
                "{origin}, {href:?}, {features}"
            );
            let detached_group = activation.browsing_context_name().unwrap().group();
            rx.drain();
            parent
                .run_async_command(RendererPageCommand::EvaluateExpression {
                    expression: "open('', 'detached');true".to_owned(),
                    await_promise: false,
                })
                .await
                .unwrap();
            let related = rx.drain();
            let related_activations = popup_activations_for_page(&related, &parent);
            assert_eq!(related_activations.len(), 1);
            assert_ne!(
                related_activations[0]
                    .browsing_context_name()
                    .unwrap()
                    .group(),
                detached_group
            );
            drop(related_activations);
            drop(related);
            child.close_async().await.unwrap();
        }
        parent.close_async().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auxiliary_blank_pages_use_the_inherited_security_origin_for_document_domain() {
    let runtime = JsRuntime::initialize();
    runtime
        .browser_context_runtime()
        .delegate_auxiliary_document_responses_to_browser();
    let (tx, mut rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for (origin, domain) in [
        ("https://sub.example.test", "sub.example.test"),
        ("http://127.0.0.1:8000", "127.0.0.1"),
        ("http://[::1]:8000", "::1"),
    ] {
        let mut parent = create_test_html_page_with_navigation_dispatch(
            &runtime,
            &loader,
            url::Url::parse(&format!("{origin}/creator")).unwrap(),
            "<!doctype html><body>creator</body>",
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
        )
        .await;
        rx.drain();
        parent
            .run_async_command(RendererPageCommand::EvaluateExpression {
                expression: "open('about:blank','child');true".to_owned(),
                await_promise: false,
            })
            .await
            .unwrap();
        let publications = rx.drain();
        let activations = popup_activations_for_page(&publications, &parent);
        assert_eq!(activations.len(), 1);
        let pending = activations[0].pending_auxiliary_page().unwrap();
        let crate::RendererPopupActivationParts {
            session_storage_store: session_storage,
            initial_empty_document_storage_key: storage_key,
            ..
        } = activations[0].clone().into_parts();
        let blank = url::Url::parse("about:blank").unwrap();
        let (mut child, _, _, _, _) = runtime
            .start_create_html_page_from_response(
                pending.page_reservation(),
                blank.clone(),
                blank,
                None,
                false,
                0,
                200,
                vec![("content-type".to_owned(), b"text/html".to_vec())],
                &loader,
                crate::RendererWebStorageHandles::new(
                    moli_web_storage::new_test_web_storage_store(),
                    session_storage.unwrap(),
                ),
                "<!doctype html><body></body>".to_owned(),
                storage_key,
                RendererTopLevelNavigationDispatch::DelegateToBrowser,
                crate::RendererDocumentOptions::default(),
            )
            .unwrap()
            .await_ready()
            .await
            .unwrap();
        let (reply, _) = child.run_async_command(RendererPageCommand::EvaluateExpression {
            expression: format!("(()=>{{const initial=document.domain;document.domain={domain:?};let invalid;try{{document.domain='different.invalid';invalid='accepted'}}catch(e){{invalid=e.name}}return JSON.stringify([initial,document.domain,origin,invalid])}})()"),
            await_promise: false,
        }).await.unwrap();
        assert_eq!(
            renderer_json_value(reply),
            Some(serde_json::Value::String(
                serde_json::json!([domain, domain, origin, "SecurityError"]).to_string()
            ))
        );
        child.close_async().await.unwrap();
        parent.close_async().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abandoning_auxiliary_adoption_retires_only_the_reserved_page() {
    let runtime = JsRuntime::initialize();
    runtime
        .browser_context_runtime()
        .delegate_auxiliary_document_responses_to_browser();
    let (tx, mut rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = create_test_html_page_with_navigation_dispatch(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/creator").unwrap(),
        "<!doctype html><body>creator</body>",
        RendererTopLevelNavigationDispatch::DelegateToBrowser,
    )
    .await;
    rx.drain();
    let baseline = runtime.document_isolate_accounting_for_diagnostics();
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "window.p=open('about:blank','pending'); p.closed".to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(renderer_json_value(reply), Some(serde_json::json!(false)));
    let publications = rx.drain();
    let activations = popup_activations_for_page(&publications, &page);
    assert_eq!(activations.len(), 1);
    let pending = activations[0].pending_auxiliary_page().unwrap();
    let description = format!("{pending:?}");
    assert!(description.contains(&format!("{:?}", pending.page_reservation())));
    assert!(description.contains(&format!("popup_id: {}", pending.popup_id())));
    assert!(!description.contains("JsRuntimeInner"));
    let retained = pending.clone();
    drop(activations);
    drop(publications);
    drop(pending);
    assert_eq!(
        runtime
            .document_isolate_accounting_for_diagnostics()
            .reserved,
        baseline.reserved + 1
    );
    // A cloned protocol capability keeps the one initial Page alive. Only
    // the final drop cancels its owner-local reservation.
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression:
                "[p.closed,p.document.body.textContent,document.body.textContent].join('|')"
                    .to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("false||creator"))
    );
    drop(retained);
    tokio::time::timeout(Duration::from_secs(5), async {
        while runtime
            .document_isolate_accounting_for_diagnostics()
            .reserved
            != baseline.reserved
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("abandoned initial Page must release its isolate reservation");
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "p.closed && document.body.textContent === 'creator'".to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(renderer_json_value(reply), Some(serde_json::json!(true)));
    assert_eq!(runtime.renderer_page_count_for_testing(), 1);
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopted_same_origin_popup_wakes_opener_pending_await_promise_without_timer() {
    let runtime = JsRuntime::initialize();
    runtime
        .browser_context_runtime()
        .delegate_auxiliary_document_responses_to_browser();
    let (tx, mut rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut opener = create_test_html_page_with_navigation_dispatch(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/opener-cross-page-await").unwrap(),
        "<!doctype html><body>opener</body>",
        RendererTopLevelNavigationDispatch::DelegateToBrowser,
    )
    .await;
    rx.drain();
    opener
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "window.__popup = open('about:blank', 'cross-page-await'); true".to_owned(),
            await_promise: false,
        })
        .await
        .expect("opener should open auxiliary popup");
    let publications = rx.drain();
    let activations = popup_activations_for_page(&publications, &opener);
    assert_eq!(activations.len(), 1);
    let pending = activations[0].pending_auxiliary_page().unwrap();
    let crate::RendererPopupActivationParts {
        session_storage_store: session_storage,
        initial_empty_document_storage_key: storage_key,
        ..
    } = activations[0].clone().into_parts();
    let blank = url::Url::parse("about:blank").unwrap();
    let (mut popup, _, _, _, _) = runtime
        .start_create_html_page_from_response(
            pending.page_reservation(),
            blank.clone(),
            blank,
            None,
            false,
            0,
            200,
            vec![("content-type".to_owned(), b"text/html".to_vec())],
            &loader,
            crate::RendererWebStorageHandles::new(
                moli_web_storage::new_test_web_storage_store(),
                session_storage.unwrap(),
            ),
            "<!doctype html><body>popup</body>".to_owned(),
            storage_key,
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
            crate::RendererDocumentOptions::default(),
        )
        .unwrap()
        .await_ready()
        .await
        .unwrap();

    // Park an awaitPromise evaluation on the opener with no opener timer.
    let pending_opener = opener
        .enqueue_async_command(RendererPageCommand::EvaluateExpression {
            expression:
                "new Promise(resolve => { globalThis.__resolveOpenerFromPopup = resolve; })"
                    .to_owned(),
            await_promise: true,
        })
        .expect("opener awaitPromise expression should enqueue");
    let (installed, _) = opener
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "typeof __resolveOpenerFromPopup".to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(
        renderer_json_value(installed),
        Some(serde_json::json!("function"))
    );

    let (popup_reply, _) = popup
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "opener.__resolveOpenerFromPopup('settled-by-popup'); 'resolved'"
                .to_owned(),
            await_promise: false,
        })
        .await
        .expect("popup should resolve opener promise");
    assert_eq!(
        renderer_json_value(popup_reply),
        Some(serde_json::json!("resolved"))
    );

    let output = tokio::time::timeout(Duration::from_secs(2), pending_opener.wait())
        .await
        .expect("cross-Page promise settlement must wake the awaiting opener Page promptly")
        .expect("opener awaitPromise should succeed");
    let (completion, _) = output.into_completion_and_predecessor();
    let (opener_reply, _, _) = completion.into_parts();
    assert_eq!(
        renderer_json_value(opener_reply),
        Some(serde_json::json!("settled-by-popup"))
    );

    // Also verify `WaitForScriptTruthy` awaits a cross-Page promise on the
    // opener with no opener timer and wakes promptly when the popup resolves it.
    let pending_truthy = opener
        .enqueue_async_command(RendererPageCommand::WaitForScriptTruthy {
            expression:
                "() => new Promise(resolve => { globalThis.__resolveTruthyFromPopup = resolve; })"
                    .to_owned(),
            timeout_ms: 10_000,
            loader: loader.clone(),
        })
        .expect("opener WaitForScriptTruthy should enqueue");
    let (installed, _) = opener
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "typeof __resolveTruthyFromPopup".to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(
        renderer_json_value(installed),
        Some(serde_json::json!("function"))
    );

    popup
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "opener.__resolveTruthyFromPopup(true); 'truthy-resolved'".to_owned(),
            await_promise: false,
        })
        .await
        .expect("popup should resolve opener WaitForScriptTruthy promise");

    tokio::time::timeout(Duration::from_secs(2), pending_truthy.wait())
        .await
        .expect("cross-Page promise settlement must wake opener WaitForScriptTruthy promptly")
        .expect("opener WaitForScriptTruthy should succeed");

    popup.close_async().await.unwrap();
    opener.close_async().await.unwrap();
}

async fn check_related_page_collections(expression: &str) {
    let runtime = JsRuntime::initialize();
    runtime
        .browser_context_runtime()
        .delegate_auxiliary_document_responses_to_browser();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut opener = create_test_html_page_with_navigation_dispatch(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/related-collections").unwrap(),
        "<!doctype html><body>opener</body>",
        RendererTopLevelNavigationDispatch::DelegateToBrowser,
    )
    .await;
    let (reply, _) = opener
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: expression.to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    opener.close_async().await.unwrap();
    assert_eq!(renderer_json_value(reply), Some(serde_json::json!("ok")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopting_a_foreign_factory_node_preserves_descendant_facades() {
    check_related_page_collections(r#"(() => {
        const page = open("about:blank", "_blank");
        try {
            const source = page.document.implementation.createHTMLDocument("source");
            const root = source.body.appendChild(source.createElement("div"));
            const item = root.appendChild(source.createElement("i"));
            item.marker = 42;
            if (document.adoptNode(root) !== root) return "adoption";
            if (root.ownerDocument !== document || item.ownerDocument !== document) return "document";
            if (root.firstChild !== item || root.firstChild.marker !== 42) return "child";
            return "ok";
        } finally {
            page.close();
        }
    })()"#).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adoption_across_pages_uses_the_native_node_kind_without_calling_accessors() {
    check_related_page_collections(r#"(() => {
        const page = open("about:blank", "_blank");
        try {
            const other = page.document;
            const parsed = new DOMParser().parseFromString("<p>text</p>", "text/html");
            for (const [source, target] of [[document, other], [other, document], [parsed, other]]) {
                const root = source.createElement("div");
                const leaf = root.appendChild(source.createElement("span"));
                let calls = 0;
                for (const key of ["nodeType", "parentNode", "childNodes", "attributes", "firstChild"]) {
                    Object.defineProperty(root, key, {configurable:true, get() {
                        ++calls;
                        throw new Error("unexpected source accessor " + key);
                    }});
                }
                Object.defineProperty(leaf, "nodeType", {get() {
                    ++calls;
                    leaf.remove();
                    return 3;
                }});
                if (target.adoptNode(root) !== root || calls) return "accessor";
                delete root.firstChild;
                if (root.ownerDocument !== target || leaf.ownerDocument !== target) return "owner";
                if (root.firstChild !== leaf || leaf.parentNode !== root) return "identity";
            }
            return "ok";
        } finally {
            page.close();
        }
    })()"#).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_adoption_reads_the_native_type_of_the_current_delegate() {
    check_related_page_collections(
        r#"(() => {
        const first = open("about:blank"), second = open("about:blank");
        try {
            const type = Object.getOwnPropertyDescriptor(Node.prototype, "nodeType").get;
            const root = document.createElement("div");
            let calls = 0;
            Object.defineProperty(root, "nodeType", {get() { ++calls; return 3; }});
            for (const doc of [first.document, second.document, document]) {
                if (doc.adoptNode(root) !== root || root.ownerDocument !== doc) return "owner";
                if (calls || type.call(root) !== 1 || root.nodeName !== "DIV") return "type";
                doc.body.appendChild(root);
            }
            return "ok";
        } finally {
            first.close();
            second.close();
        }
    })()"#,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collection_index_of_recognizes_a_node_returned_to_its_original_page() {
    check_related_page_collections(r#"(() => {
        const page = open("about:blank");
        try {
            for (const explicit of [true, false]) {
                const item = document.createElement("i");
                const owner = document.createElement("section");
                if (explicit) {
                    page.document.adoptNode(item);
                    document.adoptNode(item);
                } else {
                    page.document.body.appendChild(item);
                }
                owner.appendChild(item);
                owner.appendChild(document.createElement("i"));
                for (const list of [owner.children, owner.childNodes, owner.querySelectorAll("i")]) {
                    const find = Array.prototype.indexOf;
                    if (list[0] !== item || find.call(list, item) !== 0 ||
                        find.call(list, item, -2) !== 0 || find.call(list, item, 1) !== -1)
                        return "indexOf";
                }
            }
            return "ok";
        } finally {
            page.close();
        }
    })()"#).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopted_child_lists_resolve_in_the_related_page_host() {
    check_related_page_collections(r#"(() => {
                const popup = open("about:blank", "_blank");
                try {
                    // Populate both caches over an overlapping range of host-local IDs.
                    const decoys = Array.from({length:64}, () => {
                        const empty = document.createElement("div");
                        return [empty.children, empty.childNodes];
                    });
                    const other = popup.document;
                    for (let i = 0; i < 16; ++i) other.createElement("div");
                    const root = document.createElement("main");
                    if (other.adoptNode(root) !== root) return "adoption";
                    const children = root.children;
                    const nodes = root.childNodes;
                    if (decoys.some(([a,b]) => a === children || b === nodes)) return "collision";
                    if (!(children instanceof HTMLCollection && nodes instanceof NodeList)) return "realm";
                    const child = other.createElement("span");
                    root.appendChild(child);
                    if (root.children !== children || root.childNodes !== nodes) return "identity";
                    if (children[0] !== child || nodes.item(0) !== child) return "member";
                    const get = Object.getOwnPropertyDescriptor(popup.Node.prototype, "childNodes").get;
                    if (get.call(root) !== nodes) return "borrowed";
                    root.removeChild(child);
                    if (children.length || nodes.length) return "stale";
                    return "ok";
                } finally {
                    popup.close();
                }
            })()"#).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopted_collection_queries_use_the_live_host_and_receiver_prototype() {
    check_related_page_collections(r#"(() => {
        const popup = open("about:blank", "_blank");
        try {
            const other = popup.document;
            const queries = el => [
                el.getElementsByTagName("span"),
                el.getElementsByTagNameNS("*", "span"),
                el.getElementsByClassName("lookup"),
            ];
            const decoys = Array.from({length:64}, () => queries(document.createElement("div")));
            for (let i = 0; i < 16; ++i) other.createElement("div");
            const root = document.createElement("main");
            other.adoptNode(root);
            const lists = queries(root);
            if (lists.some((list,i) => decoys.some(row => row[i] === list))) return "collision";
            const child = other.createElement("span");
            child.className = "lookup";
            root.appendChild(child);
            if (!lists.every(list => list instanceof HTMLCollection && list[0] === child)) return "member";
            const snapshot = root.querySelectorAll("span");
            if (!(snapshot instanceof NodeList) || snapshot[0] !== child) return "snapshot";
            const proto = Object.create(HTMLCollection.prototype);
            Object.setPrototypeOf(lists[0], proto);
            if (Object.getPrototypeOf(root.getElementsByTagName("span")) !== proto) return "prototype";
            root.removeChild(child);
            if (lists.some(list => list.length) || snapshot[0] !== child) return "liveness";
            for (const method of ["querySelector", "querySelectorAll", "getElementsByTagName"]) {
                const el = document.createElement("main");
                const item = other.createElement("span");
                const value = el[method]({toString() {
                    other.adoptNode(el);
                    el.appendChild(item);
                    return "span";
                }});
                if ((method === "querySelector" ? value : value[0]) !== item) return method;
            }
            return "ok";
        } finally {
            popup.close();
        }
    })()"#).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopted_radio_node_lists_follow_the_form_in_both_directions() {
    check_related_page_collections(
        r#"(() => {
            const popup = open("about:blank", "_blank");
            try {
                const form = document.createElement("form");
                form.innerHTML = '<input type=radio name=r value=one checked>' +
                    '<input type=radio name=r value=two>';
                const controls = form.elements;
                const a = controls.namedItem("r"), b = controls.namedItem("r");
                const cached = form.r, first = a[0];
                const lists = [a, b, cached];
                a.marker = 1;
                b.marker = 2;
                if (a.length !== 2 || b.value !== "one") return "initial";
                for (const [doc, value] of [[popup.document, "three"], [document, "four"]]) {
                    doc.adoptNode(form);
                    const radio = doc.createElement("input");
                    radio.type = "radio";
                    radio.name = "r";
                    radio.value = value;
                    form.appendChild(radio);
                    const fresh = controls.namedItem("r");
                    if (lists.includes(fresh) || form.r !== cached || form.elements !== controls ||
                        a.marker !== 1 || b.marker !== 2) return "identity " + value;
                    lists.push(fresh);
                    const last = controls.length - 1;
                    if (lists.some(list => list.length !== controls.length || list[0] !== first ||
                        list[last] !== radio || list.item(last) !== radio)) return "read " + value;
                    b.value = value;
                    if (!radio.checked || lists.some(list => list.value !== value)) return "write " + value;
                }
                return "ok";
            } finally {
                popup.close();
            }
        })()"#,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopted_specialized_collections_use_the_live_host() {
    check_related_page_collections(
        r#"(() => {
        const popup = open("about:blank", "_blank");
        try {
            const other = popup.document;
            // Offset the two arenas, but keep the target IDs inside each
            // block of decoys by allocating in both documents in lockstep.
            for (let i = 0; i < 16; ++i) other.createElement("div");
            for (const [tag, keys] of [
                ["map", ["areas"]],
                ["datalist", ["options"]],
                ["form", ["elements"]],
                ["fieldset", ["elements"]],
                ["select", ["options", "selectedOptions", "labels"]],
                ["table", ["rows", "tBodies"]],
            ]) {
                const decoys = Array.from({length:48}, () => {
                    const empty = document.createElement(tag);
                    return keys.map(k => empty[k]);
                });
                const root = document.createElement(tag);
                other.adoptNode(root);
                for (const [i, key] of keys.entries()) {
                    const list = root[key];
                    if (!list || decoys.some(row => row[i] === list) || root[key] !== list) {
                        return tag + "." + key;
                    }
                }
                for (let i = 0; i < 48; ++i) other.createElement("div");
            }
            return "ok";
        } finally {
            popup.close();
        }
    })()"#,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopted_internals_and_borrowed_select_views_do_not_share_ids_across_pages() {
    check_related_page_collections(
        r#"(() => {
            const popup = open("about:blank", "_blank");
            try {
                const other = popup.document;
                for (const page of [window, popup]) {
                    page.customElements.define("x-probe", class extends page.HTMLElement {
                        static formAssociated = true;
                        constructor() {
                            super();
                            this.state = this.attachInternals();
                        }
                    });
                }
                const decoys = Array.from({length:64}, () => {
                    const input = document.createElement("select");
                    const custom = document.createElement("x-probe");
                    return [input.options, input.labels, custom.state.labels];
                });
                for (let i = 0; i < 16; ++i) other.createElement("div");
                const select = other.createElement("select");
                const getter = key => Object.getOwnPropertyDescriptor(
                    HTMLSelectElement.prototype, key
                ).get.call(select);
                const options = getter("options");
                const labels = getter("labels");
                select.appendChild(other.createElement("option"));
                if (options !== select.options || labels !== select.labels || options.length !== 1) {
                    return "borrowed";
                }
                const el = document.createElement("x-probe");
                const internals = el.state;
                other.adoptNode(el);
                const own = internals.labels;
                if (!(own instanceof NodeList) || internals.labels !== own) return "internals";
                if (decoys.flat().some(list => list === options || list === labels || list === own)) {
                    return "collision";
                }
                return "ok";
            } finally {
                popup.close();
            }
        })()"#,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopting_a_parsed_subtree_does_not_consume_an_unrelated_page_local_handle() {
    check_related_page_collections(
        r#"(() => {
            const popup = open("about:blank", "_blank");
            try {
                const parsed = new DOMParser().parseFromString("<main></main>", "text/html");
                const root = parsed.querySelector("main");
                const other = popup.document;
                const holder = other.createElement("section");
                const decoys = Array.from({length:48}, () => holder.appendChild(other.createElement("div")));
                if (other.adoptNode(root) !== root || root.ownerDocument !== other) return "adoption";
                if (decoys.some(node => node.parentNode !== holder)) return "unrelated child";
                const lists = [
                    root.children, root.childNodes, root.getElementsByTagName("span"),
                    root.getElementsByClassName("match"), root.getElementsByTagNameNS("*", "span")
                ];
                const child = other.createElement("span");
                child.className = "match";
                root.appendChild(child);
                if (!lists.every(list => list.length === 1 && list[0] === child)) return "lists";
                if (root.querySelectorAll("span")[0] !== child) return "snapshot";
                if (root.querySelector("span") !== child || root.firstChild !== child) return "member";
                return "ok";
            } finally {
                popup.close();
            }
        })()"#,
    )
    .await;
}

#[cfg(feature = "devtools")]
async fn check_isolated_popup_world(steps: &[(bool, &str)]) {
    check_isolated_popup_document("https://example.test/isolated-collections", None, steps).await;
}

#[cfg(feature = "devtools")]
async fn check_isolated_popup_document(url: &str, csp: Option<&str>, steps: &[(bool, &str)]) {
    let runtime = JsRuntime::initialize();
    runtime
        .browser_context_runtime()
        .delegate_auxiliary_document_responses_to_browser();
    // Keep the activation alive between commands as the browser would.
    let (tx, _output) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let url = url::Url::parse(url).unwrap();
    let mut headers = vec![("content-type".to_owned(), b"text/html".to_vec())];
    if let Some(policy) = csp {
        headers.push((
            "content-security-policy".to_owned(),
            policy.as_bytes().to_vec(),
        ));
    }
    let (mut opener, _, _, _, _) = runtime
        .start_create_html_page_from_response(
            runtime.reserve_page_for_creation(),
            url.clone(),
            url,
            None,
            false,
            0,
            200,
            headers,
            &loader,
            crate::RendererWebStorageHandles::ephemeral(),
            "<!doctype html><body>opener</body>".to_owned(),
            None,
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
            crate::RendererDocumentOptions::default(),
        )
        .unwrap()
        .await_ready()
        .await
        .unwrap();
    let (world, _) = opener
        .run_async_command(RendererPageCommand::DevTools(
            RendererDevToolsPageCommand::CreateIsolatedWorld {
                name: "collection-world".to_owned(),
                grant_universal_access: false,
                frame_id: None,
            },
        ))
        .await
        .unwrap();
    let RendererPageReply::DevTools(RendererDevToolsPageReply::ExecutionContextId(
        execution_context_id,
    )) = world
    else {
        panic!("expected an isolated world");
    };
    for &(isolated, expression) in steps {
        let command = if isolated {
            RendererPageCommand::EvaluateExpressionInExecutionContext {
                execution_context_id,
                expression: expression.to_owned(),
                await_promise: false,
            }
        } else {
            RendererPageCommand::EvaluateExpression {
                expression: expression.to_owned(),
                await_promise: false,
            }
        };
        let (reply, _) = opener.run_async_command(command).await.unwrap();
        assert_eq!(renderer_json_value(reply), Some(serde_json::json!("ok")));
    }
    opener.close_async().await.unwrap();
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopted_factory_nodes_keep_preexisting_collections_in_both_worlds() {
    let probe = r#"(() => {
        const popup = open('about:blank');
        try {
            const factory = document.implementation.createHTMLDocument('');
            for (const source of [factory, document, factory]) {
                const root = source.createElement('div');
                const elements = root.children, nodes = root.childNodes;
                const spans = root.getElementsByTagName('span');
                if (popup.document.adoptNode(root) !== root) return 'adoption';
                const item = root.appendChild(popup.document.createElement('span'));
                if (root.children !== elements || root.childNodes !== nodes ||
                    root.getElementsByTagName('span') !== spans) return 'identity';
                if (![nodes, elements, spans].every(view => view.length === 1 && view[0] === item))
                    return 'member';
                if (document.adoptNode(root) !== root || root.ownerDocument !== document ||
                    root.firstChild !== item || item.ownerDocument !== document) return 'return';
                if (root.children !== elements || root.childNodes !== nodes ||
                    nodes[0] !== item || elements[0] !== item || spans[0] !== item) return 'views';
                root.removeChild(item);
                if (nodes.length || elements.length || spans.length) return 'stale';
            }
            return 'ok';
        } finally {
            popup.close();
        }
    })()"#;
    check_isolated_popup_world(&[(false, probe), (true, probe)]).await;
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopted_collections_and_relatives_share_the_isolated_popup_world() {
    check_isolated_popup_world(&[(true, r#"(() => {
            const popup = open("about:blank", "_blank");
            try {
                const other = popup.document;
                for (let i = 0; i < 16; ++i) other.createElement("div");
                const root = document.createElement("main");
                if (other.adoptNode(root) !== root || root.ownerDocument !== other) return "adoption";
                const lists = [root.children, root.childNodes, root.getElementsByTagName("span")];
                const child = other.createElement("span");
                child.localValue = "isolated";
                root.appendChild(child);
                lists.push(root.querySelectorAll("span"));
                if (!lists.every(list => list[0] === child && list.item(0) === child)) return "collection";
                if (root.firstChild !== child || root.querySelector("span") !== child) return "relative";
                if (child.parentNode !== root || root.children[0].localValue !== "isolated") return "identity";
                return "ok";
            } finally {
                popup.close();
            }
        })()"#)]).await;
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn named_popup_shares_dom_but_keeps_window_and_collection_wrappers_per_world() {
    check_isolated_popup_world(&[
        (
            false,
            r#"(() => {
            const page = globalThis.popup = open("about:blank", "related-test");
            const body = page.document.body;
            body.id = "shared";
            page.localValue = body.localValue = body.children.localValue = "main";
            return page.opener === window ? "ok" : "initial opener";
        })()"#,
        ),
        (
            true,
            r#"(() => {
            const page = open("", "related-test");
            const body = page.document.body;
            if (page.opener !== window || body.id !== "shared") return "isolated opener";
            if ([page, body, body.children].some(value => value.localValue !== undefined)) {
                return "shared wrapper";
            }
            page.localValue = body.localValue = body.children.localValue = "isolated";
            const child = body.appendChild(page.document.createElement("span"));
            return body.children[0] === child ? "ok" : "isolated child";
        })()"#,
        ),
        (
            false,
            r#"(() => {
            try {
                const body = popup.document.body;
                if (body.children.length !== 1) return "shared DOM";
                if ([popup, body, body.children].some(value => value.localValue !== "main")) {
                    return "modified wrapper";
                }
                return popup.opener === window ? "ok" : "changed opener world";
            } finally {
                popup.close();
            }
        })()"#,
        ),
    ])
    .await;
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fresh_isolated_popup_inherits_the_opener_opaque_origin() {
    check_isolated_popup_document(
        "about:blank",
        None,
        &[(
            true,
            r#"(() => {
        const page = open("about:blank", "opaque-child");
        try {
            const doc = page.document;
            const parent = document.createElement("main");
            doc.adoptNode(parent);
            const child = doc.createElement("span");
            parent.appendChild(child);
            if (parent.ownerDocument !== doc || parent.children[0] !== child) return "member";
            if (open("", "opaque-child") !== page) return "reused";
            return parent.querySelectorAll("span")[0] === child ? "ok" : "snapshot";
        } finally {
            page.close();
        }
    })()"#,
        )],
    )
    .await;
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn propagated_origin_sandbox_keeps_isolated_popup_document_separate() {
    check_isolated_popup_document(
        "https://example.test/sandboxed",
        Some("sandbox allow-scripts allow-popups"),
        &[(
            true,
            r#"(() => {
            const page = open("about:blank", "_blank");
            if (!page) return "popup blocked";
            try {
                void page.document;
                return "unexpected access";
            } catch (error) {
                return error.name === "SecurityError" ? "ok" : error.name;
            } finally {
                page.close();
            }
        })()"#,
        )],
    )
    .await;
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopted_subtree_preserves_existing_wrappers_in_both_worlds() {
    const REMEMBER: &str = r#"(() => {
        const root = document.getElementById('owner');
        const first = root.firstChild;
        const views = () => [root.children, root.childNodes, root.getElementsByTagName('span')];
        const saved = views();
        const marker = {};
        for (const object of [root, first, ...saved]) {
            if (object.marker !== undefined) return 'shared expando';
            object.marker = marker;
        }
        globalThis.owner = root;
        globalThis.check = (count, away) =>
            (root.ownerDocument !== document) === away &&
            root.ownerDocument.getElementById('owner') === root &&
            root.marker === marker && first.marker === marker &&
            views().every((view, index) => view === saved[index] && view.marker === marker &&
                view.length === count && view[0] === first && view.item(count - 1) === root.lastChild);
        return 'ok';
    })()"#;
    check_isolated_popup_world(&[
        (
            false,
            r#"document.body.innerHTML = '<section id="owner"><span></span></section>'; 'ok'"#,
        ),
        (false, REMEMBER),
        (true, REMEMBER),
        (
            false,
            r#"(() => {
            globalThis.other = open('about:blank', '_blank');
            const doc = other.document;
            doc.adoptNode(owner);
            owner.appendChild(doc.createElement('span'));
            doc.body.appendChild(owner);
            return check(2, true) ? 'ok' : 'outgoing main';
        })()"#,
        ),
        (
            true,
            r#"(() => {
            if (!check(2, true)) return 'outgoing isolated';
            const last = document.createElement('span');
            const result = owner.childNodes.item({ valueOf() {
                document.adoptNode(owner);
                owner.appendChild(last);
                document.body.appendChild(owner);
                return 2;
            }});
            return result === last && check(3, false) ? 'ok' : 'return isolated';
        })()"#,
        ),
        (
            false,
            "other.close(); check(3, false) ? 'ok' : 'return main'",
        ),
    ])
    .await;
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopted_factory_facade_lives_with_its_transferred_view() {
    check_idle_page_gc(
        r#"(() => {
            const pages = globalThis.pages = [open('about:blank')];
            const target = pages[0].document;
            const factory = document.implementation.createHTMLDocument('');
            const node = factory.createElement('div');
            globalThis.keep = node.childNodes;
            target.adoptNode(node);
            const child = node.appendChild(target.createElement('span'));
            globalThis.refs = [node, child, keep].map(value => new WeakRef(value));
            return node.ownerDocument === target && keep === node.childNodes;
        })()"#,
        &[
            r#"(() => {
                const [node, child, nodes] = refs.map(ref => ref.deref());
                const live = node && child && keep === nodes && node.childNodes === nodes &&
                    nodes[0] === child && child.parentNode === node;
                keep = null;
                return live;
            })()"#,
            "refs.every(ref => !ref.deref()) && !pages[0].closed",
        ],
    )
    .await;
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opener_publishes_edits_to_idle_auxiliary_documents() {
    check_idle_page_gc(
        r#"(() => {
        const pages = globalThis.pages = [open('about:blank'), open('about:blank')];
        globalThis.refs = pages.map((page, i) => {
            const doc = page.document;
            const root = doc.createElement('section');
            const first = root.appendChild(doc.createElement('span'));
            const elements = root.children, nodes = root.childNodes;
            let last;
            function nested() {
                last = root.appendChild(doc.createElement('span'));
                root.removeEventListener('edit', nested);
            }
            root.addEventListener('edit', nested);
            const result = elements.item({valueOf() {
                root.dispatchEvent(new Event('edit'));
                return 1;
            }});
            if (!last || result !== last || nodes.length !== 2) throw Error('nested edit');
            if (!i) globalThis.keep = nodes;
            return [root, first, elements, nodes, last].map(v => new WeakRef(v));
        });
        // Neither auxiliary document gets another edit or script turn.
        const marker = document.body.appendChild(document.createElement('span'));
        return document.body.lastChild === marker;
    })()"#,
        &[
            r#"(() => {
            const [root, first, elements, nodes, last] = refs[0].map(r => r.deref());
            const live = root && keep === nodes && root.children === elements &&
                elements[0] === first && nodes[1] === last;
            keep = null;
            return live && refs[1].every(r => !r.deref());
        })()"#,
            "refs.every(row => row.every(r => !r.deref())) && pages.every(p => !p.closed)",
        ],
    )
    .await;
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopted_listener_lives_with_its_target_even_when_it_captures_the_node() {
    check_idle_page_gc(
        r#"(() => {
            const pages = globalThis.pages = [open('about:blank')];
            const node = document.createElement('div');
            const onPulse = () => node.pulses++;
            const afterMove = () => node.after++;
            node.pulses = 0;
            node.after = 0;
            node.addEventListener('pulse', onPulse);
            pages[0].document.adoptNode(node);
            node.addEventListener('pulse', afterMove);
            globalThis.refs = [new WeakRef(node), new WeakRef(onPulse), new WeakRef(afterMove)];
            globalThis.keep = node;
            return node.ownerDocument === pages[0].document;
        })()"#,
        &[
            r#"(() => {
                keep.dispatchEvent(new Event('pulse'));
                const delivered = keep.pulses === 1 && keep.after === 1 && refs.every(r => r.deref());
                keep = null;
                return delivered;
            })()"#,
            "refs.every(r => !r.deref()) && !pages[0].closed",
        ],
    )
    .await;
}

#[cfg(feature = "devtools")]
async fn check_idle_page_gc(setup: &str, checks: &[&str]) {
    crate::script_vm::ScriptVm::initialize_for_dom_lifetime_tests();
    let runtime = JsRuntime::initialize();
    runtime
        .browser_context_runtime()
        .delegate_auxiliary_document_responses_to_browser();
    let (tx, _output) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut opener = create_test_html_page_with_navigation_dispatch(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/idle-views").unwrap(),
        "<!doctype html><body>opener</body>",
        RendererTopLevelNavigationDispatch::DelegateToBrowser,
    )
    .await;
    let evaluate = |expression: &str| RendererPageCommand::EvaluateExpression {
        expression: expression.to_owned(),
        await_promise: false,
    };
    // All commands run on the opener. The receiving pages remain idle.
    let (created, _) = opener.run_async_command(evaluate(setup)).await.unwrap();
    assert_eq!(renderer_json_value(created), Some(serde_json::json!(true)));
    for check in checks {
        for _ in 0..4 {
            // The opener has returned from script. A conservative scan may
            // retain an entire idle page's detached tree via a stale stack slot.
            opener
                .run_async_command(RendererPageCommand::CollectAtTurnBoundaryForTesting)
                .await
                .unwrap();
        }
        let (reply, _) = opener.run_async_command(evaluate(check)).await.unwrap();
        assert_eq!(
            renderer_json_value(reply),
            Some(serde_json::json!(true)),
            "{check}"
        );
    }
    opener
        .run_async_command(evaluate("pages.forEach(p => p.close())"))
        .await
        .unwrap();
    opener.close_async().await.unwrap();
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unread_static_members_follow_their_target_in_the_readers_world() {
    check_isolated_popup_world(&[
        (false, r#"(() => {
            const root = globalThis.root = document.body.appendChild(document.createElement('section'));
            root.innerHTML = '<i></i>'.repeat(1001);
            return 'ok';
        })()"#),
        (true, r#"(() => {
            const root = document.querySelector('section');
            const native = root.querySelectorAll('i');
            const frame = document.body.appendChild(document.createElement('iframe'));
            void frame.contentWindow;
            frame.remove();
            const other = root.querySelectorAll('i');
            const first = root.firstChild;
            first.marker = 'isolated';
            globalThis.checkMembers = away => {
                const last = root.lastChild;
                const next = native.item(999);
                for (const list of [native, other]) {
                    if (list.length !== 1001 || list[0] !== first ||
                        first.marker !== 'isolated') return 'existing';
                    if (list[1000] !== last || list.item(999) !== next ||
                        next !== last.previousSibling || last.sourceOnly ||
                        last.ownerDocument !== root.ownerDocument ||
                        (last.ownerDocument !== document) !== away) return 'cold';
                    if (Object.getOwnPropertyDescriptor(list, '1000').value !== last ||
                        Array.prototype.indexOf.call(list, last, 999) !== 1000) return 'lookup';
                }
                if (away) last.readerOnly = 17;
                return last.readerOnly === 17 ? 'ok' : 'identity';
            };
            return 'ok';
        })()"#),
        (false, r#"(() => {
            const popup = globalThis.popup = open('about:blank', '_blank');
            const doc = popup.document;
            doc.body.appendChild(doc.adoptNode(root));
            root.lastChild.sourceOnly = 21;
            return 'ok';
        })()"#),
        (true, "checkMembers(true)"),
        (false, r#"(() => {
            document.body.appendChild(document.adoptNode(root));
            popup.close();
            return root.lastChild.sourceOnly === 21 && !root.lastChild.readerOnly
                ? 'ok' : 'world';
        })()"#),
        (true, "checkMembers(false)"),
    ])
    .await;
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_index_of_borrows_the_adopting_windows_array_intrinsic() {
    // A standalone VM exposes the auxiliary document but has no separate
    // Array constructor. Exercise borrowing in a real second Window realm.
    let probe = r#"(() => {
        const owner = document.createElement('section');
        owner.innerHTML = 't<i></i><b></b>';
        const elements = owner.children, nodes = owner.childNodes;
        const first = elements[0], last = elements[1];
        const popup = open('about:blank', '_blank');
        try {
            const borrowed = popup.Array.prototype.indexOf;
            if (borrowed === Array.prototype.indexOf) return 'same realm';
            const start = {valueOf() {
                popup.document.adoptNode(owner);
                owner.insertBefore(last, first);
                return -2;
            }};
            if (Array.prototype.indexOf.call(elements, first, start) !== 1 ||
                owner.ownerDocument !== popup.document) return 'move';
            if (borrowed.call(elements, last) !== 0 || borrowed.call(nodes, last) !== 1)
                return 'borrow';
            const back = {valueOf() {
                document.adoptNode(owner);
                owner.appendChild(last);
                return -1;
            }};
            return borrowed.call(nodes, last, back) === 2 &&
                borrowed.call(elements, last) === 1 && owner.ownerDocument === document
                ? 'ok' : 'return';
        } finally {
            popup.close();
        }
    })()"#;
    check_isolated_popup_world(&[(false, probe), (true, probe)]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_page_adoption_preserves_control_state_shadow_and_template_identity() {
    check_related_page_collections(r#"(() => {
        const page = open("about:blank", "_blank");
        try {
            const host = document.createElement("section");
            host.innerHTML = '<input value="old"><input type="checkbox"><textarea>old</textarea>' +
                '<select><option>A</option><option>B</option></select><template><b>content</b></template>';
            const [input, checkbox, area, select, template] = host.children;
            input.value = area.value = "new";
            checkbox.checked = true;
            select.selectedIndex = 1;
            const options = select.options;
            const shadow = host.attachShadow({mode:"open"});
            const item = shadow.appendChild(document.createElement("em"));
            const fragment = template.content, child = fragment.firstChild;
            for (const target of [page.document, document]) {
                const previous = fragment.ownerDocument;
                if (target.adoptNode(host) !== host) return "host";
                if (input.value !== "new" || !checkbox.checked || area.value !== "new") return "control";
                if (select.options !== options || select.selectedIndex !== 1 || options.selectedIndex !== 1) return "select";
                if (host.shadowRoot !== shadow || shadow.host !== host || shadow.firstChild !== item ||
                    item.ownerDocument !== target || shadow.ownerDocument !== target) return "shadow";
                if (template.content !== fragment || fragment.firstChild !== child ||
                    fragment.ownerDocument === previous || child.ownerDocument !== fragment.ownerDocument ||
                    template.innerHTML !== "<b>content</b>") return "template";
            }
            return "ok";
        } finally {
            page.close();
        }
    })()"#).await;
}
