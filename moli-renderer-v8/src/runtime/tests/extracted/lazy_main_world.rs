use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn scriptless_document_keeps_main_world_lazy_until_evaluate() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let url = url::Url::parse("https://example.test/lazy-main-world").unwrap();
    let (mut page, _, _, _, download) = runtime.create_html_page_from_response(
        url.clone(), url, None, false, 0, 200,
        vec![
            ("content-type".to_owned(), b"text/html".to_vec()),
            ("content-security-policy".to_owned(), b"style-src 'unsafe-inline'".to_vec()),
        ],
        &loader, crate::RendererWebStorageHandles::ephemeral(),
        "<!doctype html><title>Lazy Document</title><style>p {color:blue}</style><p style='margin-left:7px'>Native content</p>".to_owned(),
        crate::RendererDocumentOptions::default(),
    ).await.expect("scriptless page must reach load without a main world");
    assert!(download.is_none());
    for command in [
        RendererPageCommand::SerializeDocument {
            options: crate::RendererHtmlSerializeOptions::default(),
        },
        RendererPageCommand::RenderMarkdown {
            options: crate::RendererMarkdownOptions::default(),
        },
    ] {
        let (dump, _) = page
            .run_async_command(command)
            .await
            .expect("native export should not create a script realm");
        let text = match dump {
            RendererPageReply::SerializedDocument { html, .. } => html,
            RendererPageReply::OptionalString(Some(text)) => text,
            _ => panic!("missing native export"),
        };
        assert!(text.contains("Native content"), "{text}");
    }
    let before = runtime_heap_usage_for_test(&page).await;
    assert_eq!(
        before["moli"]["runtime"]["inspectorContextRegistrationCount"], 0,
        "{before}"
    );
    assert_eq!(
        before["moli"]["runtime"]["mainWindowProxyIdentityHash"],
        serde_json::Value::Null,
        "{before}"
    );
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression:
                "document.title + ':' + document.readyState + ':' + document.body.textContent"
                    .to_owned(),
            await_promise: false,
        })
        .await
        .expect("evaluate must initialize the same live Document");
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("Lazy Document:complete:Native content"))
    );
    assert_eq!(
        evaluate_lazy_test(&page, "getComputedStyle(document.querySelector('p')).color").await,
        "rgb(0, 0, 255)"
    );
    assert_eq!(
        evaluate_lazy_test(
            &page,
            "getComputedStyle(document.querySelector('p')).marginLeft"
        )
        .await,
        "7px"
    );
    let after = runtime_heap_usage_for_test(&page).await;
    assert_eq!(
        after["moli"]["runtime"]["inspectorContextRegistrationCount"], 1,
        "{after}"
    );
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn stylesheet_preload_timing_survives_a_blocked_first_external_script() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = url::Url::parse(&format!(
        "http://{}/page.html",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let resource_url = url.join("/preload.css").unwrap();
    let (release_gate, gate) = oneshot::channel();
    let (release_stylesheet, stylesheet_gate) = oneshot::channel();
    let server = tokio::spawn(async move {
        let mut blocked_script = None;
        let mut stylesheet = None;
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let mut buffer = [0; 4096];
                let size = socket.read(&mut buffer).await.unwrap();
                assert!(size != 0 && request.len() < 65536);
                request.extend_from_slice(&buffer[..size]);
            }
            if request.starts_with(b"GET /gate.js ") {
                assert!(blocked_script.replace(socket).is_none());
            } else {
                assert!(request.starts_with(b"GET /preload.css "));
                assert!(stylesheet.replace(socket).is_none());
            }
        }
        stylesheet_gate.await.unwrap();
        stylesheet.unwrap().write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/css\r\nContent-Length: 7\r\nConnection: close\r\n\r\nbody {}").await.unwrap();
        gate.await.unwrap();
        let script = r#"
            const preloadUrl = new URL('/preload.css', location.href).href;
            globalThis.preloadInitiatorsInFirstScript = JSON.stringify(
              performance.getEntriesByName(preloadUrl).map(entry => entry.initiatorType)
            );
        "#;
        blocked_script.unwrap().write_all(format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{script}", script.len(),
        ).as_bytes()).await.unwrap();
    });
    let runtime = JsRuntime::initialize();
    let (output_tx, mut output_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(output_tx);
    let mut config = moli_fetch::FetchConfig::default();
    config.set_http_no_proxy(Some("*".to_owned()));
    let loader = ResourceRequestClient::new(&config).unwrap();
    loader.set_optional_resource_fetch_mask(moli_page_types::OptionalResourceFetchMask::ALL);
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    body_tx
        .send(
            br#"<!doctype html><head>
<script src=/gate.js></script>
<link rel=preload as=style href=/preload.css>
</head><body>parser preload"#
                .to_vec(),
        )
        .await
        .unwrap();
    let prepared = tokio::time::timeout(
        Duration::from_secs(5),
        prepare_test_external_raw_document_with_content_type_and_reply_boundary(
            &runtime,
            &loader,
            url,
            "text/html",
            body,
            RendererReplyBoundary::DocumentCommit,
        ),
    )
    .await
    .expect("the real streaming Document must prepare before parser continuation");
    let permit = prepared.issue_commit_permit();
    let (mut page, _, _, _, _) = tokio::time::timeout(
        Duration::from_secs(5),
        prepared.start_commit(permit, None).unwrap(),
    )
    .await
    .expect("the native Document must commit before waiting for the external script")
    .unwrap();
    page.take_committed_document_post_response_continuation()
        .expect("DocumentCommit must retain its parser continuation")
        .release();
    let (timing_recorded, timing_ready) = oneshot::channel();
    page.run_async_command(RendererPageCommand::ObserveStylesheetTimingForTesting {
        url: resource_url.to_string(),
        completed: timing_recorded,
    })
    .await
    .expect("register a native timing observer without entering JavaScript");
    release_stylesheet.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut report = crate::types::ScriptExecutionReport::default();
        while let Some(publication) = output_rx.recv().await {
            if !publication_is_for_page(&publication, &page) {
                continue;
            }
            let mut completed = false;
            for record in publication.records() {
                match record.item() {
                    RendererOutputItem::Observation(RendererProtocolObservation::Network {
                        item,
                        ..
                    }) => {
                        report.extend_network_output(
                            moli_page_types::ScriptNetworkOutput::from_items(vec![item.clone()]),
                        );
                        for network in report.take_subresource_network_records() {
                            if network.url() == &resource_url {
                                assert!(matches!(
                                    network.outcome(),
                                    moli_page_types::SubresourceNetworkOutcome::Success {
                                        status: 200,
                                        ..
                                    }
                                ));
                                completed = true;
                            }
                        }
                    }
                    RendererOutputItem::Observation(
                        RendererProtocolObservation::RuntimeLifecycleError { text, .. },
                    ) => panic!("cold preload lifecycle error: {text}"),
                    _ => {}
                }
            }
            if completed {
                return;
            }
        }
        panic!("renderer output closed before the real preload completed");
    })
    .await
    .expect(
        "the scanner's preload must finish while the parser waits for its first external script",
    );
    let before = runtime_heap_usage_for_test(&page).await;
    assert_eq!(
        before["moli"]["scriptExecution"]["externalExecutionCount"], 0,
        "{before}"
    );
    tokio::time::timeout(Duration::from_secs(5), timing_ready)
        .await
        .expect("the stylesheet Networking task must record timing before the script is released")
        .expect("native timing observer must survive until its matching entry");
    assert_main_world_count(&page, 0).await;
    release_gate.send(()).unwrap();
    drop(body_tx);
    completion_tx.send(Ok(())).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(publication) = output_rx.recv().await {
            if publication_is_for_page(&publication, &page)
                && publication_document_lifecycle_events(&publication).any(|event| {
                    matches!(
                        event.kind,
                        RendererDocumentLifecycleEventKind::Milestone(
                            RendererDocumentLifecycleMilestone::Load
                        )
                    )
                })
            {
                return;
            }
        }
        panic!("renderer output closed before Load");
    })
    .await
    .expect("releasing the script and the stream must finish the real Document");
    assert_eq!(
        evaluate_lazy_test(&page, "preloadInitiatorsInFirstScript").await,
        r#"["link"]"#
    );
    let expression = format!(
        "JSON.stringify(performance.getEntriesByName({}).map(entry => entry.initiatorType))",
        serde_json::to_string(resource_url.as_str()).unwrap(),
    );
    assert_eq!(evaluate_lazy_test(&page, &expression).await, r#"["link"]"#);
    assert_main_world_count(&page, 1).await;
    server.await.unwrap();
    page.close_async().await.unwrap();
}

async fn lazy_test_page(
    html: &str,
    options: crate::RendererDocumentOptions,
) -> (JsRuntimeOwner, RendererPageHandle) {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let url = url::Url::parse("https://example.test/lazy-main-world").unwrap();
    let page = runtime
        .create_html_page_from_response(
            url.clone(),
            url,
            None,
            false,
            0,
            200,
            vec![("content-type".to_owned(), b"text/html".to_vec())],
            &loader,
            crate::RendererWebStorageHandles::ephemeral(),
            html.to_owned(),
            options,
        )
        .await
        .unwrap()
        .0;
    (runtime, page)
}

async fn assert_main_world_count(page: &RendererPageHandle, expected: u64) {
    let usage = runtime_heap_usage_for_test(page).await;
    assert_eq!(usage["numberOfNativeContexts"], expected, "{usage}");
    assert_eq!(
        usage["moli"]["runtime"]["inspectorContextRegistrationCount"], expected,
        "{usage}"
    );
}

async fn evaluate_lazy_test(page: &RendererPageHandle, source: &str) -> serde_json::Value {
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: source.to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    renderer_json_value(reply).expect("evaluation returns a JSON value")
}

#[tokio::test(flavor = "multi_thread")]
async fn native_environment_updates_survive_main_world_activation() {
    let (_runtime, mut page) = lazy_test_page(
        "<!doctype html><p>Native environment before script</p>",
        Default::default(),
    )
    .await;
    assert_main_world_count(&page, 0).await;
    for command in [
        RendererPageCommand::SetNavigatorOverrides(moli_page_types::NavigatorOverrides {
            online: Some(false),
            max_touch_points: 7,
            ..Default::default()
        }),
        RendererPageCommand::SetIdleOverride(Some(moli_page_types::EmulatedIdleOverride {
            is_user_active: false,
            is_screen_unlocked: false,
        })),
        RendererPageCommand::SetEmulatedMedia(moli_page_types::EmulatedMediaOverrides {
            media: Some("print".to_owned()),
            color_scheme: Some("dark".to_owned()),
            ..Default::default()
        }),
    ] {
        let (reply, _) = page.run_async_command(command).await.unwrap();
        assert!(matches!(reply, RendererPageReply::Unit));
        assert_main_world_count(&page, 0).await;
    }
    let expression = "JSON.stringify({online:navigator.onLine, touch:navigator.maxTouchPoints, print:matchMedia('print').matches, dark:matchMedia('(prefers-color-scheme: dark)').matches})";
    assert_eq!(
        evaluate_lazy_test(&page, expression).await,
        r#"{"online":false,"touch":7,"print":true,"dark":true}"#
    );
    assert_main_world_count(&page, 1).await;

    page.run_async_command(RendererPageCommand::SetNavigatorOverrides(
        moli_page_types::NavigatorOverrides {
            online: Some(true),
            max_touch_points: 2,
            ..Default::default()
        },
    ))
    .await
    .unwrap();
    assert_eq!(
        evaluate_lazy_test(&page, expression).await,
        r#"{"online":true,"touch":2,"print":true,"dark":true}"#
    );
    assert_main_world_count(&page, 1).await;
    page.close_async().await.unwrap();
}

/// One rule decides the touch surface: touch points present when the realm is
/// created expose the handler attributes on every GlobalEventHandlers owner
/// and let `createEvent('TouchEvent')` succeed (Chromium with touch emulation).
#[tokio::test(flavor = "multi_thread")]
async fn touch_surface_follows_max_touch_points_at_realm_creation() {
    let (_runtime, mut page) =
        lazy_test_page("<!doctype html><p>Touch device</p>", Default::default()).await;
    let (reply, _) = page
        .run_async_command(RendererPageCommand::SetNavigatorOverrides(
            moli_page_types::NavigatorOverrides {
                max_touch_points: 5,
                ..Default::default()
            },
        ))
        .await
        .unwrap();
    assert!(matches!(reply, RendererPageReply::Unit));
    let expression = "(() => { const names = ['ontouchstart','ontouchend','ontouchmove','ontouchcancel']; \
        const owners = [window, HTMLElement.prototype, SVGElement.prototype, Document.prototype]; \
        let created; try { created = document.createEvent('TouchEvent').constructor.name; } \
        catch (error) { created = error.name; } \
        return JSON.stringify({all: names.every(n => owners.every(o => \
        Object.getOwnPropertyDescriptor(o, n)?.set)), created, touch: navigator.maxTouchPoints}); })()";
    assert_eq!(
        evaluate_lazy_test(&page, expression).await,
        r#"{"all":true,"created":"TouchEvent","touch":5}"#
    );
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn unobserved_inline_attributes_and_native_toggle_tasks_keep_main_world_lazy() {
    for html in [
        "<!doctype html><button onclick='globalThis.unusedHandler=1'>Native button</button>",
        "<!doctype html><p onclick='function ('>Uncompiled malformed source</p>",
        "<!doctype html><div onmadeupevent='throw 1'>Unknown event attribute</div>",
        "<!doctype html><div onload='globalThis.unusedHandler=1'>Unrelated load target</div>",
        "<!doctype html><body onerror='globalThis.unusedHandler=1'>Unused error handler",
        "<!doctype html><details open><summary>Native details</summary>Native toggle</details>",
    ] {
        let (_runtime, mut page) = lazy_test_page(html, Default::default()).await;
        assert_main_world_count(&page, 0).await;
        page.close_async().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn parser_details_group_exclusivity_is_independent_of_realm_activation() {
    for name in ["group", " ", ""] {
        for prefix in ["", "<script>void 0</script>"] {
            let html = format!(
                "<!doctype html>{prefix}\
                 <details id='a' name='{name}' open><summary>A</summary>A content</details>\
                 <details id='b' name='{name}' open><summary>B</summary>B content</details>"
            );
            let (_runtime, mut page) = lazy_test_page(&html, Default::default()).await;
            // Inspect the native state before any evaluation or Runtime agent:
            // named groups need the full insertion pipeline, empty names do not.
            let expected_contexts = u64::from(!name.is_empty() || !prefix.is_empty());
            assert_main_world_count(&page, expected_contexts).await;
            assert_eq!(
                evaluate_lazy_test(
                    &page,
                    "JSON.stringify([document.querySelector('#a').open, document.querySelector('#b').open])",
                )
                .await,
                serde_json::Value::String(serde_json::json!([true, name.is_empty()]).to_string()),
                "name={name:?}, prefix={prefix:?}"
            );
            assert_main_world_count(&page, 1).await;
            page.close_async().await.unwrap();
        }
    }
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread")]
async fn native_input_activates_the_live_document_and_its_inline_handler_once() {
    let runtime = initialize_layout_test_runtime();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/lazy-native-input").unwrap(),
        "<!doctype html><button style='position:absolute;left:10px;top:10px;width:200px;height:80px' onclick='globalThis.hits=(globalThis.hits||0)+1;globalThis.receiver=this===event.currentTarget;globalThis.trusted=event.isTrusted'>Native button</button>",
    ).await;
    assert_main_world_count(&page, 0).await;
    capture_screenshot_for_renderer_page(&page).await;
    assert_main_world_count(&page, 0).await;
    for event in ["mousemove", "mousedown", "mouseup"] {
        let (reply, _) = page
            .run_async_command(RendererPageCommand::DevTools(
                RendererDevToolsPageCommand::DispatchMouseEventAtPoint {
                    x: 30.0,
                    y: 30.0,
                    event_name: event.to_owned(),
                    button: if event == "mousemove" { -1 } else { 0 },
                    buttons: Some(if event == "mousedown" { 1 } else { 0 }),
                    click_count: 1,
                    delta_x: 0.0,
                    delta_y: 0.0,
                    pointer: RendererPointerEventProperties::default(),
                    modifiers: 0,
                    intercept_drags: false,
                },
            ))
            .await
            .unwrap();
        assert!(matches!(
            reply,
            RendererPageReply::DevTools(RendererDevToolsPageReply::InputDispatchOutcome(_))
        ));
    }
    assert_main_world_count(&page, 1).await;
    assert_eq!(
        evaluate_lazy_test(&page, "JSON.stringify({hits,receiver,trusted})").await,
        r#"{"hits":1,"receiver":true,"trusted":true}"#
    );
    page.close_async().await.unwrap();
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread")]
async fn cold_runtime_binding_install_initializes_main_world() {
    for execution_context_id in [None, Some(0)] {
        let (_runtime, mut page) = lazy_test_page(
            "<!doctype html><p>Native binding installation</p>",
            Default::default(),
        )
        .await;
        assert_main_world_count(&page, 0).await;
        let (reply, _) = page
            .run_async_command(RendererPageCommand::DevTools(
                RendererDevToolsPageCommand::InstallRuntimeBinding {
                    name: "coldBinding".to_owned(),
                    execution_context_name: None,
                    execution_context_id,
                },
            ))
            .await
            .expect("native binding installation must activate the default realm");
        assert!(matches!(reply, RendererPageReply::Unit));
        assert_main_world_count(&page, 1).await;
        assert_eq!(
            evaluate_lazy_test(&page, "typeof coldBinding").await,
            "function"
        );
        let (reply, _) = page
            .run_async_command(RendererPageCommand::DevTools(
                RendererDevToolsPageCommand::RemoveRuntimeBinding("coldBinding".to_owned()),
            ))
            .await
            .expect("a materialized binding must remain removable");
        assert!(matches!(reply, RendererPageReply::Unit));
        assert_eq!(
            evaluate_lazy_test(&page, "typeof coldBinding").await,
            "undefined"
        );
        page.close_async().await.unwrap();
    }
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread")]
async fn cold_runtime_binding_removal_keeps_main_world_deferred() {
    for command in [
        RendererPageCommand::DevTools(RendererDevToolsPageCommand::RemoveRuntimeBinding(
            "coldBinding".to_owned(),
        )),
        RendererPageCommand::DevTools(RendererDevToolsPageCommand::RemoveDefaultRuntimeBinding(
            "coldBinding".to_owned(),
        )),
    ] {
        let (_runtime, mut page) = lazy_test_page(
            "<!doctype html><p>Native binding removal</p>",
            Default::default(),
        )
        .await;
        assert_main_world_count(&page, 0).await;
        let (reply, _) = page
            .run_async_command(command)
            .await
            .expect("removing a binding without a realm must complete natively");
        assert!(matches!(reply, RendererPageReply::Unit));
        assert_main_world_count(&page, 0).await;
        assert_eq!(
            evaluate_lazy_test(&page, "typeof coldBinding").await,
            "undefined"
        );
        assert_main_world_count(&page, 1).await;
        page.close_async().await.unwrap();
    }
}

#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread")]
async fn cold_runtime_binding_protocol_removal_clears_pending_world_registration() {
    for remove in [false, true] {
        let (_runtime, mut page) = lazy_test_page(
            "<!doctype html><p>Pending named-world binding</p>",
            Default::default(),
        )
        .await;
        let binding = crate::protocol_types::RuntimeBindingRegistration {
            devtools_session: None,
            name: "pendingBinding".to_owned(),
            execution_context_name: Some("pending-binding-world".to_owned()),
        };
        set_runtime_binding_state_for_test(
            &page,
            None,
            vec![
                binding
                    .clone()
                    .with_devtools_session(DevToolsSessionKey::Primary),
            ],
            vec![binding.clone()],
        )
        .await
        .unwrap();
        assert_main_world_count(&page, 0).await;
        if remove {
            page.run_async_command(RendererPageCommand::runtime_binding_events(
                None, binding, true,
            ))
            .await
            .expect("protocol removal must clear a registration before its world exists");
        }
        let execution_context_id =
            create_isolated_world_runtime_activity_for_test(&page, None, "pending-binding-world")
                .await
                .unwrap();
        let (reply, _) = page
            .run_async_command(RendererPageCommand::EvaluateExpressionInExecutionContext {
                execution_context_id,
                expression: "typeof pendingBinding".to_owned(),
                await_promise: false,
            })
            .await
            .unwrap();
        assert_eq!(
            renderer_json_value(reply),
            Some(serde_json::json!(if remove {
                "undefined"
            } else {
                "function"
            })),
            "a removed registration must not be restored when its world is created"
        );
        page.close_async().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn scriptless_document_can_close_without_initializing_main_world() {
    for html in [
        "<!doctype html><p>Never executes script</p>",
        "<!doctype html><script type='application/ld+json'>{\"name\":\"Native data block\"}</script><p>Never executes script</p>",
    ] {
        let (_runtime, mut page) = lazy_test_page(html, Default::default()).await;
        assert_main_world_count(&page, 0).await;
        page.close_async().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn lazy_main_world_preserves_document_timing_without_replaying_load() {
    let before = crate::context_bootstrap::unix_epoch_millis();
    let (_runtime, mut page) = lazy_test_page(
        "<!doctype html><title>Before JS</title><p>Complete</p>",
        Default::default(),
    )
    .await;
    let loaded = crate::context_bootstrap::unix_epoch_millis();
    assert_main_world_count(&page, 0).await;
    let value = evaluate_lazy_test(&page, r#"JSON.stringify({
        title: document.title, readyState: document.readyState,
        origin: performance.timeOrigin, timing: performance.getEntriesByType('navigation')[0].toJSON(),
        historyLength: history.length
    })"#).await;
    let value: serde_json::Value = serde_json::from_str(value.as_str().unwrap()).unwrap();
    assert_eq!(value["title"], "Before JS");
    assert_eq!(value["readyState"], "complete");
    let origin = value["origin"].as_f64().unwrap();
    assert!(origin >= before && origin <= loaded, "{value}");
    let timing = &value["timing"];
    let dcl_start = timing["domContentLoadedEventStart"].as_f64().unwrap();
    let dcl_end = timing["domContentLoadedEventEnd"].as_f64().unwrap();
    let load_start = timing["loadEventStart"].as_f64().unwrap();
    let load_end = timing["loadEventEnd"].as_f64().unwrap();
    assert!(
        0.0 < dcl_start && dcl_start <= dcl_end && dcl_end <= load_start && load_start <= load_end,
        "{value}"
    );
    assert_eq!(value["historyLength"], 1);
    assert_eq!(evaluate_lazy_test(&page, "globalThis.lazyLoadCount = 0; addEventListener('load', () => lazyLoadCount++); lazyLoadCount").await, 0);
    assert_eq!(evaluate_lazy_test(&page, "lazyLoadCount").await, 0);
    assert_main_world_count(&page, 1).await;
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn first_parser_script_and_inline_load_handler_initialize_main_world() {
    for html in [
        "<!doctype html><script>globalThis.firstScriptCount = (globalThis.firstScriptCount || 0) + 1</script>",
        "<!doctype html><script defer src='data:text/javascript,globalThis.firstScriptCount=1'></script>",
        "<!doctype html><script type='module'>globalThis.firstScriptCount=1</script>",
        "<!doctype html><body onload='globalThis.firstScriptCount=1'><p>Inline handler</p>",
    ] {
        let (_runtime, mut page) = lazy_test_page(html, Default::default()).await;
        assert_main_world_count(&page, 1).await;
        assert_eq!(
            evaluate_lazy_test(&page, "firstScriptCount").await,
            1,
            "{html}"
        );
        page.close_async().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn document_start_script_initializes_main_world_before_parser_script() {
    let (_runtime, mut page) = lazy_test_page(
        "<!doctype html><script>globalThis.observedPreload = firstScriptCount</script>",
        crate::RendererDocumentOptions {
            document_start_scripts: vec![crate::DocumentStartScript {
                registry_key: None,
                devtools_session: None,
                source: "globalThis.firstScriptCount = 1".to_owned(),
                world_name: None,
                has_bidi_channel_argument: false,
                bidi_channel_handoffs: Vec::new(),
            }],
            ..Default::default()
        },
    )
    .await;
    assert_eq!(evaluate_lazy_test(&page, "observedPreload").await, 1);
    assert_main_world_count(&page, 1).await;
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn stylesheet_preload_timing_is_available_to_the_first_parser_script() {
    for (source, initiator, render_blocking) in [
        (
            "<link rel=preload as=style href=/preload.css>",
            "link",
            "non-blocking",
        ),
        (
            "<link rel=stylesheet href=/preload.css>",
            "link",
            "blocking",
        ),
        ("<style>@import '/preload.css';</style>", "css", "blocking"),
        (
            "</head><body><link rel=stylesheet blocking=render href=/preload.css>",
            "link",
            "non-blocking",
        ),
        (
            "Visible text<style>@import '/preload.css';</style>",
            "css",
            "non-blocking",
        ),
    ] {
        assert_early_stylesheet_timing(source, initiator, render_blocking).await;
    }
}

async fn assert_early_stylesheet_timing(source: &str, initiator: &str, render_blocking: &str) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = url::Url::parse(&format!(
        "http://{}/page.html",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let resource_url = url.join("/preload.css").unwrap();
    let (release_gate, gate) = oneshot::channel();
    let (release_stylesheet, stylesheet_gate) = oneshot::channel();
    let server = tokio::spawn(async move {
        let mut blocked_script = None;
        let mut stylesheet = None;
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let mut buffer = [0; 4096];
                let size = socket.read(&mut buffer).await.unwrap();
                assert!(size != 0 && request.len() < 65536);
                request.extend_from_slice(&buffer[..size]);
            }
            if request.starts_with(b"GET /gate.js ") {
                assert!(blocked_script.replace(socket).is_none());
            } else {
                assert!(request.starts_with(b"GET /preload.css "));
                assert!(stylesheet.replace(socket).is_none());
            }
        }
        stylesheet_gate.await.unwrap();
        stylesheet.unwrap().write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/css\r\nContent-Length: 7\r\nConnection: close\r\n\r\nbody {}").await.unwrap();
        gate.await.unwrap();
        let script = r#"globalThis.timingInFirstScript = JSON.stringify(performance
            .getEntriesByName(new URL('/preload.css', location.href).href)
            .map(entry => [entry.initiatorType, entry.renderBlockingStatus]));"#;
        blocked_script.unwrap().write_all(format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{script}", script.len(),
        ).as_bytes()).await.unwrap();
    });
    let runtime = JsRuntime::initialize();
    let (output_tx, mut output_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(output_tx);
    let mut config = moli_fetch::FetchConfig::default();
    config.set_http_no_proxy(Some("*".to_owned()));
    let loader = ResourceRequestClient::new(&config).unwrap();
    loader.set_optional_resource_fetch_mask(moli_page_types::OptionalResourceFetchMask::ALL);
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    body_tx
        .send(format!("<!doctype html><head><script src=/gate.js></script>{source}").into_bytes())
        .await
        .unwrap();
    let prepared = tokio::time::timeout(
        Duration::from_secs(5),
        prepare_test_external_raw_document_with_content_type_and_reply_boundary(
            &runtime,
            &loader,
            url,
            "text/html",
            body,
            RendererReplyBoundary::DocumentCommit,
        ),
    )
    .await
    .expect("the real streaming Document must prepare before parser continuation");
    let permit = prepared.issue_commit_permit();
    let (mut page, _, _, _, _) = tokio::time::timeout(
        Duration::from_secs(5),
        prepared.start_commit(permit, None).unwrap(),
    )
    .await
    .expect("the native Document must commit before waiting for the external script")
    .unwrap();
    page.take_committed_document_post_response_continuation()
        .expect("DocumentCommit must retain its parser continuation")
        .release();
    let (timing_recorded, timing_ready) = oneshot::channel();
    page.run_async_command(RendererPageCommand::ObserveStylesheetTimingForTesting {
        url: resource_url.to_string(),
        completed: timing_recorded,
    })
    .await
    .expect("register a native timing observer without entering JavaScript");
    release_stylesheet.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut report = crate::types::ScriptExecutionReport::default();
        while let Some(publication) = output_rx.recv().await {
            if !publication_is_for_page(&publication, &page) {
                continue;
            }
            let mut completed = false;
            for record in publication.records() {
                match record.item() {
                    RendererOutputItem::Observation(RendererProtocolObservation::Network {
                        item,
                        ..
                    }) => {
                        report.extend_network_output(
                            moli_page_types::ScriptNetworkOutput::from_items(vec![item.clone()]),
                        );
                        for network in report.take_subresource_network_records() {
                            if network.url() == &resource_url {
                                assert!(matches!(
                                    network.outcome(),
                                    moli_page_types::SubresourceNetworkOutcome::Success {
                                        status: 200,
                                        ..
                                    }
                                ));
                                completed = true;
                            }
                        }
                    }
                    RendererOutputItem::Observation(
                        RendererProtocolObservation::RuntimeLifecycleError { text, .. },
                    ) => panic!("cold preload lifecycle error: {text}"),
                    _ => {}
                }
            }
            if completed {
                return;
            }
        }
        panic!("renderer output closed before the real preload completed");
    })
    .await
    .expect(
        "the scanner's preload must finish while the parser waits for its first external script",
    );
    tokio::time::timeout(Duration::from_secs(5), timing_ready)
        .await
        .expect("the stylesheet Networking task must record timing before the script is released")
        .expect("native timing observer must survive until its matching entry");
    release_gate.send(()).unwrap();
    drop(body_tx);
    completion_tx.send(Ok(())).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(publication) = output_rx.recv().await {
            if publication_is_for_page(&publication, &page)
                && publication_document_lifecycle_events(&publication).any(|event| {
                    matches!(
                        event.kind,
                        RendererDocumentLifecycleEventKind::Milestone(
                            RendererDocumentLifecycleMilestone::Load
                        )
                    )
                })
            {
                return;
            }
        }
        panic!("renderer output closed before Load");
    })
    .await
    .expect("releasing the script and the stream must finish the real Document");
    let expected = serde_json::to_string(&[[initiator, render_blocking]]).unwrap();
    assert_eq!(
        evaluate_lazy_test(&page, "timingInFirstScript").await,
        expected.as_str(),
        "{source}"
    );
    let expression = format!(
        "JSON.stringify(performance.getEntriesByName({}).map(entry => [entry.initiatorType, entry.renderBlockingStatus]))",
        serde_json::to_string(resource_url.as_str()).unwrap(),
    );
    assert_eq!(
        evaluate_lazy_test(&page, &expression).await,
        expected.as_str(),
        "{source}"
    );
    assert_eq!(
        evaluate_lazy_test(&page, &expression).await,
        expected.as_str(),
        "{source}"
    );
    assert_main_world_count(&page, 1).await;
    server.await.unwrap();
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_scriptless_document_keeps_main_world_lazy() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let url = url::Url::parse("https://example.test/lazy-stream").unwrap();
    let (completion_tx, completion_rx) = tokio::sync::oneshot::channel();
    let (body_tx, raw_body) = crate::ExternalRawDocumentBodyStream::channel(completion_rx);
    let producer = tokio::spawn(async move {
        body_tx
            .send(b"<!doctype html><title>Streamed</title><main>First".to_vec())
            .await
            .unwrap();
        body_tx.send(b" and last</main>".to_vec()).await.unwrap();
        drop(body_tx);
        completion_tx.send(Ok(())).unwrap();
    });
    let (mut page, _, _, _, _) = runtime
        .create_streaming_raw_page_from_external_body(
            url.clone(),
            url,
            None,
            false,
            0,
            Vec::new(),
            200,
            vec![("content-type".to_owned(), b"text/html".to_vec())],
            &loader,
            crate::RendererWebStorageHandles::ephemeral(),
            raw_body,
            false,
            PageVmInitStage::Load,
            crate::RendererReplyBoundary::Stage,
            RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter,
            RendererNavigationReplyPolicy::FollowBeforeReply,
            None,
            None,
            Default::default(),
        )
        .await
        .unwrap();
    producer.await.unwrap();
    assert_main_world_count(&page, 0).await;
    assert_eq!(
        evaluate_lazy_test(&page, "document.title + ':' + document.body.textContent").await,
        "Streamed:First and last"
    );
    page.close_async().await.unwrap();
}
