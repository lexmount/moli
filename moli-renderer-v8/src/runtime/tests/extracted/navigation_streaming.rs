use super::*;
use crate::types::SubresourceInterceptionClasses;

#[tokio::test(flavor = "multi_thread")]
async fn external_raw_xml_document_decodes_response_bytes() {
    const SOURCE: &str = "<feed xmlns='http://www.w3.org/2005/Atom'>\
                         <meta charset='windows-1252'/><title>café</title></feed>";
    let legacy_body = b"<feed xmlns='http://www.w3.org/2005/Atom'>\
                        <meta charset='UTF-8'/><title>caf\xe9</title></feed>";
    let cases = [
        (
            "application/atom+xml; charset=windows-1252",
            legacy_body.to_vec(),
            "windows-1252",
        ),
        (
            "application/atom+xml",
            [
                b"<?xml version='1.0' encoding='windows-1252'?>".as_slice(),
                legacy_body,
            ]
            .concat(),
            "windows-1252",
        ),
        (
            "application/atom+xml; charset=windows-1252",
            [
                vec![0xff, 0xfe],
                SOURCE.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            ]
            .concat(),
            "UTF-16LE",
        ),
        (
            "application/atom+xml",
            [
                vec![0xfe, 0xff],
                SOURCE.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            ]
            .concat(),
            "UTF-16BE",
        ),
    ];
    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    for (content_type, body, encoding) in cases {
        let (completion_tx, completion_rx) = oneshot::channel();
        let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
        let producer = tokio::spawn(async move {
            for byte in body {
                body_tx
                    .send(vec![byte])
                    .await
                    .expect("body byte should send");
            }
            completion_tx.send(Ok(())).expect("body should complete");
        });
        let prepared = prepare_test_external_raw_document_with_content_type(
            &runtime,
            &loader,
            url::Url::parse("https://example.test/feed").unwrap(),
            content_type,
            raw_body,
        )
        .await;
        let permit = prepared.issue_commit_permit();
        let (mut page, _, _, _, pending_download) =
            prepared.commit(permit).await.expect("XML should commit");
        assert!(pending_download.is_none());
        producer.await.expect("body producer should finish");
        let (reply, _) = page
            .run_async_command(RendererPageCommand::EvaluateExpression {
                expression: concat!(
                    "JSON.stringify((() => { const root=document.getElementsByTagNameNS(",
                    "'http://www.w3.org/2005/Atom','feed')[0]; ",
                    "return [root.localName,root.namespaceURI,root.textContent,",
                    "document.contentType,document.characterSet]; })())",
                )
                .to_owned(),
                await_promise: false,
            })
            .await
            .expect("XML response metadata and text should evaluate");
        assert_eq!(
            renderer_json_value(reply),
            Some(serde_json::Value::String(
                serde_json::json!([
                    "feed",
                    "http://www.w3.org/2005/Atom",
                    "café",
                    "application/atom+xml",
                    encoding
                ])
                .to_string()
            )),
            "{content_type}: {encoding}"
        );
        page.close_async().await.expect("XML page should close");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_xml_document_executes_parser_blocking_xhtml_script() {
    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let url = url::Url::parse("https://example.test/initial.xhtml").unwrap();
    let source = concat!(
        "<html xmlns='http://www.w3.org/1999/xhtml'><head>",
        "<script>try { document.write('&lt;future/&gt;'); } ",
        "catch (error) { globalThis.__xmlWriteError = error.name; } ",
        "globalThis.__initialXhtmlHandoff = 'executed';</script>",
        "</head><body /></html>",
    );
    let prepared = prepare_test_external_raw_document_with_content_type(
        &runtime,
        &loader,
        url,
        "application/xhtml+xml",
        ExternalRawDocumentBodyStream::from_bytes(source.as_bytes().to_vec()),
    )
    .await;
    let permit = prepared.issue_commit_permit();
    let (mut page, page_state, _, _, pending_download) = prepared
        .commit(permit)
        .await
        .expect("incremental XHTML document should commit");
    assert!(pending_download.is_none());

    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: concat!(
                "JSON.stringify([document.contentType, ",
                "document.getElementsByTagName('script').length, ",
                "String(globalThis.__initialXhtmlHandoff), ",
                "String(globalThis.__xmlWriteError), ",
                "document.getElementsByTagName('future').length])",
            )
            .to_owned(),
            await_promise: false,
        })
        .await
        .expect("initial XHTML script side effect should be observable");
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!(
            r#"["application/xhtml+xml",1,"executed","InvalidStateError",0]"#
        )),
        "XML script report: {:#?}",
        page_state.script_execution.runs,
    );
    page.close_async().await.expect("XHTML page should close");
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_xml_document_prepares_scripts_after_mutation_observers() {
    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let source = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
      <script><![CDATA[
        globalThis.steps = [];
        new MutationObserver(records => {
          for (const record of records) {
            for (const node of record.addedNodes) {
              if (node.localName !== "script") continue;
              steps.push(node.id);
              if (node.id === "disable") node.type = "text/plain";
              if (node.id === "enable") node.type = "text/javascript";
              if (node.id === "remove") node.remove();
            }
          }
        }).observe(document.body, {childList: true});
      ]]></script>
      <script id="disable">steps.push("ran disabled")</script>
      <script id="enable" type="text/plain">steps.push("ran enabled")</script>
      <script id="remove">steps.push("ran removed")</script>
      <script id="last">steps.push("ran last")</script>
    </body></html>"#;
    let prepared = prepare_test_external_raw_document_with_content_type(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/observer.xhtml").unwrap(),
        "application/xhtml+xml",
        ExternalRawDocumentBodyStream::from_bytes(source.as_bytes().to_vec()),
    )
    .await;
    let permit = prepared.issue_commit_permit();
    let (mut page, _, _, _, _) = prepared.commit(permit).await.expect("XHTML should commit");
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "steps.join(',')".to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!(
            "disable,enable,ran enabled,remove,last,ran last"
        ))
    );
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_unstyled_xml_converts_live_document_before_domcontentloaded() {
    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let url = url::Url::parse("https://example.test/document.xml").unwrap();
    let source = "<semantic-root id='source'><child>xml-ready</child></semantic-root>";
    let prepared = prepare_test_external_raw_document_with_content_type(
        &runtime,
        &loader,
        url,
        "application/xml",
        ExternalRawDocumentBodyStream::from_bytes(source.as_bytes().to_vec()),
    )
    .await;
    prepared
        .update_commit_configuration(RendererPreparedDocumentCommitConfiguration {
            web_mcp_invocation: None,
            document_start_scripts: vec![crate::DocumentStartScript {
                registry_key: None,
                devtools_session: None,
                source: concat!(
                    "globalThis.__xmlViewerDcl = null;",
                    "document.addEventListener('DOMContentLoaded', () => {",
                    "  const source = document.getElementById('source');",
                    "  const style = document.getElementById('xml-viewer-style');",
                    "  globalThis.__xmlViewerDcl = [",
                    "    document.documentElement.localName,",
                    "    source && source.parentNode && source.parentNode.id,",
                    "    source && source.textContent,",
                    "    !!(style && style.sheet),",
                    "    getComputedStyle(source.parentNode).display",
                    "  ];",
                    "});",
                )
                .to_owned(),
                world_name: None,
                has_bidi_channel_argument: false,
                bidi_channel_handoffs: Vec::new(),
            }],
            runtime_bindings: Vec::new(),
            runtime_inspector_session_restore_snapshots: Vec::new(),
            runtime_isolated_worlds: Vec::new(),
            permission_overrides: Vec::new(),
            extra_http_headers: Default::default(),
            document_settings: Default::default(),
            browser_resource_runtime: loader.browser_resource_runtime(),
            navigator_identity: loader.browser_identity().clone(),
            network_offline: false,
            bypass_service_worker: false,
            cache_disabled: false,
            blocked_url_patterns: Vec::new(),
            fetch_subresource_interception_classes: SubresourceInterceptionClasses::NONE,
        })
        .await
        .expect("prepared XML should accept the lifecycle probe");

    let permit = prepared.issue_commit_permit();
    let (mut page, _, _, _, pending_download) = prepared
        .commit(permit)
        .await
        .expect("unstyled XML document should commit");
    assert!(pending_download.is_none());
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: concat!(
                "JSON.stringify([",
                "document.documentElement.localName,",
                "document.documentElement.namespaceURI,",
                "globalThis.__xmlViewerDcl",
                "])",
            )
            .to_owned(),
            await_promise: false,
        })
        .await
        .expect("live XML viewer state should evaluate");
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!(
            r#"["html","http://www.w3.org/1999/xhtml",["html","webkit-xml-viewer-source-xml","xml-ready",true,"none"]]"#
        ))
    );
    page.close_async()
        .await
        .expect("unstyled XML page should close");
}
#[tokio::test(flavor = "multi_thread")]
async fn streaming_document_start_script_exception_does_not_abort_commit() {
    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let url = url::Url::parse("https://example.test/").unwrap();
    let prepared = prepare_test_external_raw_document(
        &runtime,
        &loader,
        url,
        ExternalRawDocumentBodyStream::from_bytes(
            b"<!doctype html><title>t</title><body><p id='parsed'>x</p></body>".to_vec(),
        ),
    )
    .await;
    let document_start_script = |source: &str| crate::DocumentStartScript {
        registry_key: None,
        devtools_session: None,
        source: source.to_owned(),
        world_name: None,
        has_bidi_channel_argument: false,
        bidi_channel_handoffs: Vec::new(),
    };
    prepared
        .update_commit_configuration(RendererPreparedDocumentCommitConfiguration {
            web_mcp_invocation: None,
            document_start_scripts: vec![
                document_start_script(concat!(
                    "globalThis.__startErrors = [];",
                    "addEventListener('error', (event) => {",
                    "  globalThis.__startErrors.push(event.message);",
                    "});",
                )),
                // No element exists yet at document start, so this throws a TypeError.
                document_start_script(
                    "document.documentElement.appendChild(document.createElement('div'));",
                ),
                document_start_script("throw new Error('boom');"),
                document_start_script("globalThis.__ranAfterThrow = true;"),
            ],
            runtime_bindings: Vec::new(),
            runtime_inspector_session_restore_snapshots: Vec::new(),
            runtime_isolated_worlds: Vec::new(),
            permission_overrides: Vec::new(),
            extra_http_headers: Default::default(),
            document_settings: Default::default(),
            browser_resource_runtime: loader.browser_resource_runtime(),
            navigator_identity: loader.browser_identity().clone(),
            network_offline: false,
            bypass_service_worker: false,
            cache_disabled: false,
            blocked_url_patterns: Vec::new(),
            fetch_subresource_interception_classes: SubresourceInterceptionClasses::NONE,
        })
        .await
        .expect("prepared document should accept the throwing scripts");

    let permit = prepared.issue_commit_permit();
    let (mut page, _, _, _, pending_download) = prepared
        .commit(permit)
        .await
        .expect("a throwing document-start script should not abort the commit");
    assert!(pending_download.is_none());
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: concat!(
                "JSON.stringify([",
                "document.getElementById('parsed') !== null,",
                "globalThis.__ranAfterThrow,",
                "globalThis.__startErrors.length,",
                "globalThis.__startErrors[1].includes('boom')",
                "])",
            )
            .to_owned(),
            await_promise: false,
        })
        .await
        .expect("committed page should evaluate");
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("[true,true,2,true]"))
    );
    page.close_async().await.expect("page should close");
}
#[tokio::test(flavor = "multi_thread")]
async fn prepared_streaming_xml_document_waits_for_permit_and_uses_latest_configuration() {
    let runtime = JsRuntime::initialize();
    let baseline_isolates = runtime.document_isolate_accounting_for_diagnostics();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let (base_url, mut side_effect_request_seen, release_side_effect_response, server) =
        spawn_owner_wake_gated_server_with_content_type(
            "/native-author-side-effect",
            "ok",
            "text/plain",
        )
        .await;
    let url = url::Url::parse(&format!("{base_url}/prepared.xhtml")).expect("prepared XHTML url");
    let source = concat!(
        "<html xmlns='http://www.w3.org/1999/xhtml'><head><script>",
        "globalThis.__nativeCommitObserved = JSON.stringify([",
        "globalThis.__nativePreload, typeof nativeBinding]);",
        "fetch('/native-author-side-effect');",
        "</script></head><body /></html>",
    );
    let prepared = prepare_test_external_raw_document_with_content_type(
        &runtime,
        &loader,
        url.clone(),
        "application/xhtml+xml",
        ExternalRawDocumentBodyStream::from_bytes(source.as_bytes().to_vec()),
    )
    .await;
    let prepared_agent = prepared.renderer_devtools_agent_token();
    let prepared_isolates = runtime.document_isolate_accounting_for_diagnostics();
    assert_eq!(prepared_isolates.created, baseline_isolates.created + 1);
    assert_eq!(prepared_isolates.live, baseline_isolates.live + 1);
    assert_eq!(prepared_isolates.reserved, baseline_isolates.reserved + 1);
    assert_eq!(
        runtime.renderer_owner_handle().len(),
        0,
        "preparing a streaming XML document must not install a Page"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut side_effect_request_seen)
            .await
            .is_err(),
        "the XML parser handoff must not execute before the commit permit"
    );

    prepared
        .update_commit_configuration(RendererPreparedDocumentCommitConfiguration {
            web_mcp_invocation: None,
            document_start_scripts: vec![
                crate::DocumentStartScript {
                    registry_key: None,
                    devtools_session: None,
                    source: r#"globalThis.__nativePreload = "ready";"#.to_owned(),
                    world_name: None,
                    has_bidi_channel_argument: false,
                    bidi_channel_handoffs: Vec::new(),
                },
                crate::DocumentStartScript {
                    registry_key: None,
                    devtools_session: None,
                    source: r#"globalThis.__nativeWorldPreload = "ready";"#.to_owned(),
                    world_name: Some("native-world".to_owned()),
                    has_bidi_channel_argument: false,
                    bidi_channel_handoffs: Vec::new(),
                },
            ],
            runtime_bindings: vec![crate::protocol_types::RuntimeBindingRegistration {
                devtools_session: None,
                name: "nativeBinding".to_owned(),
                execution_context_name: None,
            }],
            runtime_inspector_session_restore_snapshots: vec![
                RendererInspectorSessionRestoreSnapshot {
                    protocol_configuration: RendererInspectorProtocolConfiguration {
                        runtime_frontend_enabled: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ],
            runtime_isolated_worlds: vec![crate::protocol_types::RuntimeIsolatedWorldDefinition {
                name: "native-world".to_owned(),
                grant_universal_access: false,
            }],
            permission_overrides: Vec::new(),
            extra_http_headers: Default::default(),
            document_settings: Default::default(),
            browser_resource_runtime: loader.browser_resource_runtime(),
            navigator_identity: loader.browser_identity().clone(),
            network_offline: false,
            bypass_service_worker: false,
            cache_disabled: false,
            blocked_url_patterns: Vec::new(),
            fetch_subresource_interception_classes: SubresourceInterceptionClasses::NONE,
        })
        .await
        .expect("prepared streaming XML should accept live commit configuration");

    let permit = prepared.issue_commit_permit();
    let (mut page, _, diagnostics, _, pending_download) =
        prepared.commit(permit).await.expect("permit should commit");
    assert!(pending_download.is_none());
    assert_eq!(
        page.devtools_agent_token(),
        prepared_agent,
        "streaming XML commit must attach the agent reserved during prepare"
    );
    tokio::time::timeout(Duration::from_secs(2), &mut side_effect_request_seen)
        .await
        .expect("the XML parser handoff should run after commit")
        .expect("author fetch observation should stay open");
    release_side_effect_response
        .send(())
        .expect("release author fetch response");

    let (observed, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "globalThis.__nativeCommitObserved".to_owned(),
            await_promise: false,
        })
        .await
        .expect("XML author-observed configuration should evaluate");
    assert_eq!(
        renderer_json_value(observed),
        Some(serde_json::json!(r#"["ready","function"]"#))
    );
    let world_context_id = diagnostics
        .initial_runtime_realms
        .iter()
        .find(|realm| realm.name == "native-world")
        .map(|realm| realm.context_id)
        .expect("the streaming XML named world should exist at initial commit");
    let (world_marker, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpressionInExecutionContext {
            execution_context_id: world_context_id,
            expression: "globalThis.__nativeWorldPreload".to_owned(),
            await_promise: false,
        })
        .await
        .expect("streaming XML named-world preload marker should evaluate");
    assert_eq!(
        renderer_json_value(world_marker),
        Some(serde_json::json!("ready"))
    );

    page.close_async()
        .await
        .expect("committed streaming XML page should close");
    server
        .await
        .expect("NativeDom author side-effect server should finish");
}
#[tokio::test(flavor = "current_thread")]
async fn external_raw_streaming_page_command_builds_phase_one_page() {
    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let requested_url = url::Url::parse("https://example.test/raw-stream").unwrap();
    let final_url = url::Url::parse("https://example.test/raw-stream-final").unwrap();
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    let html = "<!doctype html><html><body><main id='external-raw'>外部 raw stream</main><script>document.body.setAttribute('data-streamed','yes')</script></body></html>";
    let split = html.find("raw stream").expect("split marker");
    let first_chunk = html.as_bytes()[..split].to_vec();
    let second_chunk = html.as_bytes()[split..].to_vec();

    let producer = tokio::spawn(async move {
        body_tx
            .send(first_chunk)
            .await
            .expect("first chunk should send");
        body_tx
            .send(second_chunk)
            .await
            .expect("second chunk should send");
        drop(body_tx);
        completion_tx.send(Ok(())).expect("completion should send");
    });

    let (page, snapshot, _creation_diagnostics, _creation_artifacts, pending_download) = runtime
        .create_streaming_raw_page_from_external_body(
            requested_url.clone(),
            final_url.clone(),
            None,
            true,
            1,
            Vec::new(),
            203,
            vec![(
                "content-type".to_owned(),
                b"text/html; charset=UTF-8".to_vec(),
            )],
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
            crate::RendererDocumentOptions {
                ..Default::default()
            },
        )
        .await
        .expect("external raw streaming page should build");
    producer.await.expect("producer should finish");

    assert!(pending_download.is_none());
    assert_eq!(snapshot.requested_url, requested_url);
    assert_eq!(snapshot.final_url(), &final_url);
    assert_eq!(snapshot.status, 203);
    assert_eq!(snapshot.navigation_redirect_count, 1);
    assert!(snapshot.navigation_redirected);
    let html = serialize_html_for_renderer_page(&page).await;
    assert!(html.contains("id=\"external-raw\""));
    assert!(html.contains("外部 raw stream"));
    assert!(html.contains("data-streamed=\"yes\""));
}
#[tokio::test(flavor = "multi_thread")]
async fn external_raw_streaming_body_failure_preserves_committed_document_and_owner() {
    let runtime = JsRuntime::initialize();
    let (output_tx, mut output_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(output_tx);
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let url = url::Url::parse("https://example.test/failed-main-document")
        .expect("failed main document url");
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    body_tx
        .send(
            b"<!doctype html><main id='partial'>partial body before transport failure</main>"
                .to_vec(),
        )
        .await
        .expect("partial main document body should send");
    let prepared = prepare_test_external_raw_document_with_content_type_and_reply_boundary(
        &runtime,
        &loader,
        url,
        "text/html",
        raw_body,
        RendererReplyBoundary::DocumentCommit,
    )
    .await;
    drop(body_tx);
    completion_tx
        .send(Err(anyhow::anyhow!(
            "synthetic partial main document body failure"
        )))
        .expect("main document body failure should send");
    let permit = prepared.issue_commit_permit();
    let (mut page, _, _, creation_artifacts, pending_download) =
        tokio::time::timeout(Duration::from_secs(5), prepared.commit(permit))
            .await
            .expect("partial main document should reach its response commit boundary")
            .expect("partial main document should attach before its body terminal");
    assert!(pending_download.is_none());
    assert!(
        creation_artifacts.lifecycle_snapshot.load.is_none(),
        "open main document must attach before load"
    );
    page.take_committed_document_post_response_continuation()
        .expect("DocumentCommit should retain parser work until its response boundary")
        .release();

    let failure_events = tokio::time::timeout(Duration::from_secs(5), async {
        let mut events = Vec::new();
        loop {
            let publication = output_rx
                .recv()
                .await
                .expect("renderer output transport should stay open");
            if !publication_is_for_page(&publication, &page) {
                continue;
            }
            let publication_events = publication_document_lifecycle_events(&publication)
                .copied()
                .collect::<Vec<_>>();
            let main_resource_failed = publication_events.iter().any(|event| {
                event.kind
                    == RendererDocumentLifecycleEventKind::Terminated {
                        last_reached: None,
                        reason: super::RendererDocumentTerminationReason::MainResourceLoadFailed,
                    }
            });
            events.extend(publication_events);
            if main_resource_failed {
                return events;
            }
        }
    })
    .await
    .expect("main-resource failure should terminate the parser lifecycle");
    assert!(failure_events.iter().all(|event| {
        event.kind
            != RendererDocumentLifecycleEventKind::Milestone(
                RendererDocumentLifecycleMilestone::DomContentLoaded,
            )
            && event.kind
                != RendererDocumentLifecycleEventKind::Milestone(
                    RendererDocumentLifecycleMilestone::Load,
                )
    }));
    assert_eq!(
        runtime.renderer_owner_handle().len(),
        1,
        "a committed partial Document should remain resident like Blink's failed DocumentLoader"
    );

    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "document.querySelector('#partial').textContent".to_owned(),
            await_promise: false,
        })
        .await
        .expect("committed partial Document should remain script-observable");
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("partial body before transport failure"))
    );
    let (reply, _) = tokio::time::timeout(
        Duration::from_secs(2),
        page.run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "new Promise(resolve => setTimeout(() => resolve(document.readyState), 0))"
                .to_owned(),
            await_promise: true,
        }),
    )
    .await
    .expect("a failed committed Document should keep running ordinary Page tasks")
    .expect("a failed committed Document should resolve a newly scheduled timer");
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("loading")),
        "stopping a failed parser must not synthesize DCL or a successful EOF"
    );
    page.close_async()
        .await
        .expect("failed committed page should close normally");

    let recovery_url =
        url::Url::parse("https://example.test/recovery-after-body-failure").expect("recovery url");
    let mut recovery_page = tokio::time::timeout(
        Duration::from_secs(5),
        create_test_html_page(
            &runtime,
            &loader,
            recovery_url,
            "<!doctype html><main id='recovered'>recovered</main>",
        ),
    )
    .await
    .expect("renderer owner should accept a page after the failed candidate");
    let (reply, _) = recovery_page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "document.querySelector('#recovered').textContent".to_owned(),
            await_promise: false,
        })
        .await
        .expect("recovery page should remain usable");
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("recovered"))
    );
    recovery_page
        .close_async()
        .await
        .expect("recovery page should close");
}
#[tokio::test(flavor = "multi_thread")]
async fn prepared_external_raw_document_waits_for_matching_commit_permit() {
    let runtime = JsRuntime::initialize();
    let baseline_isolates = runtime.document_isolate_accounting_for_diagnostics();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let (base_url, mut side_effect_request_seen, release_side_effect_response, server) =
        spawn_owner_wake_gated_server_with_content_type("/author-side-effect", "ok", "text/plain")
            .await;
    let url = url::Url::parse(&format!("{base_url}/prepared")).expect("prepared url");
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    let producer = tokio::spawn(async move {
        body_tx
            .send(
                br#"<!doctype html><script>
globalThis.__preparedAuthorScript = "executed";
localStorage.setItem("prepared-commit", "executed");
fetch("/author-side-effect");
</script><main>prepared</main>"#
                    .to_vec(),
            )
            .await
            .expect("prepared document body should send");
        drop(body_tx);
        completion_tx.send(Ok(())).expect("completion should send");
    });

    let prepared = prepare_test_external_raw_document(&runtime, &loader, url, raw_body).await;
    let prepared_agent = prepared.renderer_devtools_agent_token();
    producer
        .await
        .expect("prepared body producer should finish");
    let prepared_isolates = runtime.document_isolate_accounting_for_diagnostics();
    assert_eq!(prepared_isolates.created, baseline_isolates.created + 1);
    assert_eq!(prepared_isolates.live, baseline_isolates.live + 1);
    assert_eq!(prepared_isolates.reserved, baseline_isolates.reserved + 1);
    assert_eq!(
        runtime.renderer_owner_handle().len(),
        0,
        "prepare must not install a Page before the commit permit"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut side_effect_request_seen)
            .await
            .is_err(),
        "author fetch must not run while the prepared document is held"
    );

    let permit = prepared.issue_commit_permit();
    let (mut page, _, _, _, pending_download) =
        prepared.commit(permit).await.expect("permit should commit");
    assert!(pending_download.is_none());
    assert_eq!(
        page.devtools_agent_token(),
        prepared_agent,
        "commit must attach the agent allocated before the permit"
    );
    tokio::time::timeout(Duration::from_secs(2), &mut side_effect_request_seen)
        .await
        .expect("author fetch should run after commit")
        .expect("author fetch observation should stay open");
    release_side_effect_response
        .send(())
        .expect("release author fetch response");

    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: r#"JSON.stringify([
globalThis.__preparedAuthorScript,
localStorage.getItem("prepared-commit")
])"#
            .to_owned(),
            await_promise: false,
        })
        .await
        .expect("committed author state should evaluate");
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!(r#"["executed","executed"]"#))
    );
    page.close_async()
        .await
        .expect("committed prepared page should close");
    server
        .await
        .expect("author side-effect server should finish");
}
#[tokio::test(flavor = "multi_thread")]
async fn prepared_document_uses_latest_commit_configuration_before_author_script() {
    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let url =
        url::Url::parse("https://example.test/prepared-latest-inspector").expect("prepared url");
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    let producer = tokio::spawn(async move {
        body_tx
            .send(
                br#"<!doctype html><script>
globalThis.__preparedCommitObserved = JSON.stringify([
  globalThis.__latestPreload,
  typeof latestBinding,
  Notification.permission
]);
</script>"#
                    .to_vec(),
            )
            .await
            .expect("prepared body should send");
        drop(body_tx);
        completion_tx.send(Ok(())).expect("completion should send");
    });

    let prepared = prepare_test_external_raw_document(&runtime, &loader, url, raw_body).await;
    producer
        .await
        .expect("prepared body producer should finish");
    let configuration = RendererPreparedDocumentCommitConfiguration {
        web_mcp_invocation: None,
        document_start_scripts: vec![
            crate::DocumentStartScript {
                registry_key: None,
                devtools_session: None,
                source: r#"globalThis.__latestPreload = "ready";"#.to_owned(),
                world_name: None,
                has_bidi_channel_argument: false,
                bidi_channel_handoffs: Vec::new(),
            },
            crate::DocumentStartScript {
                registry_key: None,
                devtools_session: None,
                source: r#"globalThis.__latestWorld = "ready";"#.to_owned(),
                world_name: Some("latest-world".to_owned()),
                has_bidi_channel_argument: false,
                bidi_channel_handoffs: Vec::new(),
            },
        ],
        runtime_bindings: vec![crate::protocol_types::RuntimeBindingRegistration {
            devtools_session: None,
            name: "latestBinding".to_owned(),
            execution_context_name: None,
        }],
        runtime_inspector_session_restore_snapshots: vec![
            RendererInspectorSessionRestoreSnapshot {
                protocol_configuration: RendererInspectorProtocolConfiguration {
                    runtime_frontend_enabled: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        ],
        runtime_isolated_worlds: vec![crate::protocol_types::RuntimeIsolatedWorldDefinition {
            name: "latest-world".to_owned(),
            grant_universal_access: false,
        }],
        permission_overrides: vec![crate::protocol_types::PermissionOverrideRegistration {
            permission: serde_json::Value::String("notifications".to_owned()),
            setting: "granted".to_owned(),
            origin: None,
            embedded_origin: None,
        }],
        extra_http_headers: Default::default(),
        document_settings: Default::default(),
        browser_resource_runtime: loader.browser_resource_runtime(),
        navigator_identity: loader.browser_identity().clone(),
        network_offline: false,
        bypass_service_worker: false,
        cache_disabled: false,
        blocked_url_patterns: Vec::new(),
        fetch_subresource_interception_classes: SubresourceInterceptionClasses::NONE,
    };

    let permit = prepared.issue_commit_permit();
    let (mut page, _, diagnostics, _, pending_download) = prepared
        .start_commit(permit, Some(configuration))
        .expect("configured commit should be admitted synchronously")
        .await
        .expect("permit should commit with the latest configuration");
    assert!(pending_download.is_none());
    assert!(
        diagnostics.renderer_output_predecessor.is_some(),
        "the commit-time Runtime enable/context output must be published through the concrete Page stream"
    );
    assert!(
        diagnostics
            .initial_runtime_realms
            .iter()
            .any(|realm| realm.is_default),
        "the committed Page must expose its authoritative default-realm inventory"
    );
    let (observed, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "globalThis.__preparedCommitObserved".to_owned(),
            await_promise: false,
        })
        .await
        .expect("author-observed commit configuration should evaluate");
    assert_eq!(
        renderer_json_value(observed),
        Some(serde_json::json!(r#"["ready","function","granted"]"#))
    );
    let world_context_id = diagnostics
        .initial_runtime_realms
        .iter()
        .find(|realm| realm.name == "latest-world")
        .map(|realm| realm.context_id)
        .expect("commit-time named world should register before initial diagnostics complete");
    let (world_marker, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpressionInExecutionContext {
            execution_context_id: world_context_id,
            expression: "globalThis.__latestWorld".to_owned(),
            await_promise: false,
        })
        .await
        .expect("commit-time named-world preload marker should evaluate");
    assert_eq!(
        renderer_json_value(world_marker),
        Some(serde_json::json!("ready"))
    );

    page.close_async()
        .await
        .expect("committed prepared page should close");
}
#[tokio::test(flavor = "multi_thread")]
async fn prepared_document_rejects_a_peer_commit_permit_without_consuming_its_owner() {
    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let first_url =
        url::Url::parse("https://example.test/prepared-first").expect("first prepared url");
    let second_url =
        url::Url::parse("https://example.test/prepared-second").expect("second prepared url");
    let (first_completion_tx, first_completion_rx) = oneshot::channel();
    let (first_body_tx, first_raw_body) =
        ExternalRawDocumentBodyStream::channel(first_completion_rx);
    let first_producer = tokio::spawn(async move {
        first_body_tx
            .send(b"<!doctype html><main id='first'>first</main>".to_vec())
            .await
            .expect("first prepared body should send");
        drop(first_body_tx);
        first_completion_tx
            .send(Ok(()))
            .expect("first completion should send");
    });
    let (second_completion_tx, second_completion_rx) = oneshot::channel();
    let (second_body_tx, second_raw_body) =
        ExternalRawDocumentBodyStream::channel(second_completion_rx);
    let second_producer = tokio::spawn(async move {
        second_body_tx
            .send(b"<!doctype html><main id='second'>second</main>".to_vec())
            .await
            .expect("second prepared body should send");
        drop(second_body_tx);
        second_completion_tx
            .send(Ok(()))
            .expect("second completion should send");
    });

    let first =
        prepare_test_external_raw_document(&runtime, &loader, first_url, first_raw_body).await;
    let second =
        prepare_test_external_raw_document(&runtime, &loader, second_url, second_raw_body).await;
    first_producer
        .await
        .expect("first prepared producer should finish");
    second_producer
        .await
        .expect("second prepared producer should finish");

    let first_permit = first.issue_commit_permit();
    let mismatch = second.commit(first_permit).await;
    assert!(
        mismatch
            .as_ref()
            .is_err_and(|error| error.to_string().contains("does not belong")),
        "a peer permit must be rejected before either residence is consumed"
    );

    let first_permit = first.issue_commit_permit();
    let (mut page, _snapshot, _, _, pending_download) = first
        .commit(first_permit)
        .await
        .expect("the matching owner should remain committable");
    assert!(pending_download.is_none());
    let html = serialize_html_for_renderer_page(&page).await;
    assert!(html.contains("id=\"first\""));
    assert!(!html.contains("id=\"second\""));
    page.close_async()
        .await
        .expect("matching prepared page should close");
}
#[tokio::test(flavor = "multi_thread")]
async fn canceled_prepared_external_raw_document_has_no_author_side_effects() {
    let runtime = JsRuntime::initialize();
    let baseline_isolates = runtime.document_isolate_accounting_for_diagnostics();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let (base_url, mut side_effect_request_seen, _release_side_effect_response, server) =
        spawn_owner_wake_gated_server_with_content_type(
            "/canceled-author-side-effect",
            "ok",
            "text/plain",
        )
        .await;
    let url = url::Url::parse(&format!("{base_url}/canceled")).expect("canceled url");
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    let producer = tokio::spawn(async move {
        body_tx
            .send(
                br#"<!doctype html><script>
globalThis.__canceledPreparedAuthorScript = "executed";
localStorage.setItem("prepared-cancel", "executed");
fetch("/canceled-author-side-effect");
</script><main>cancel me</main>"#
                    .to_vec(),
            )
            .await
            .expect("canceled prepared document body should send");
        drop(body_tx);
        completion_tx.send(Ok(())).expect("completion should send");
    });

    let prepared =
        prepare_test_external_raw_document(&runtime, &loader, url.clone(), raw_body).await;
    producer
        .await
        .expect("canceled body producer should finish");
    let prepared_isolates = runtime.document_isolate_accounting_for_diagnostics();
    assert_eq!(prepared_isolates.created, baseline_isolates.created + 1);
    assert_eq!(prepared_isolates.live, baseline_isolates.live + 1);
    assert_eq!(prepared_isolates.reserved, baseline_isolates.reserved + 1);
    prepared
        .cancel()
        .await
        .expect("prepared document should cancel");
    let canceled_isolates = runtime.document_isolate_accounting_for_diagnostics();
    assert_eq!(canceled_isolates.live, baseline_isolates.live);
    assert_eq!(canceled_isolates.reserved, baseline_isolates.reserved);
    assert_eq!(canceled_isolates.destroyed, baseline_isolates.destroyed + 1);
    assert_eq!(
        runtime.renderer_owner_handle().len(),
        0,
        "cancel must not install a Page"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut side_effect_request_seen)
            .await
            .is_err(),
        "canceled author fetch must never start"
    );

    let probe_url = url.join("/probe").expect("same-origin probe url");
    let mut probe = create_test_html_page(
        &runtime,
        &loader,
        probe_url,
        "<!doctype html><main>probe</main>",
    )
    .await;
    let (reply, _) = probe
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: r#"JSON.stringify([
typeof globalThis.__canceledPreparedAuthorScript,
localStorage.getItem("prepared-cancel")
])"#
            .to_owned(),
            await_promise: false,
        })
        .await
        .expect("same-origin cancellation probe should evaluate");
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!(r#"["undefined",null]"#)),
        "cancel must leave neither JS nor storage side effects"
    );
    probe
        .close_async()
        .await
        .expect("cancellation probe should close");
    server.abort();
}
#[tokio::test(flavor = "current_thread")]
async fn canceled_prepared_document_closes_its_ordered_output_stream() {
    let runtime = JsRuntime::initialize();
    let (output_tx, mut output_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(output_tx);
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let url = url::Url::parse("https://example.test/prepared-output-cancel")
        .expect("prepared output URL");
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    drop(body_tx);
    completion_tx
        .send(Ok(()))
        .expect("prepared output completion should send");

    let prepared = prepare_test_external_raw_document(&runtime, &loader, url, raw_body).await;
    let token = prepared.token();
    let expected_residence = RendererOutputResidenceIdentity::Page {
        owner_local_host_id: token.local_host_id(),
        page_id: token.page_id(),
    };
    let opened_stream = match output_rx.recv_message().await {
        RendererOutputTransportMessage::StreamControl(
            super::RendererOutputStreamControl::Opened { stream },
        ) => stream,
        other => panic!("prepared isolate reservation must open its stream first, got {other:?}"),
    };
    assert_eq!(opened_stream.residence(), expected_residence);
    assert!(matches!(
        output_rx.recv_message().await,
        RendererOutputTransportMessage::PageReservationReleased {
            owner_local_host_id,
            page_id,
        } if owner_local_host_id == token.local_host_id() && page_id == token.page_id()
    ));

    prepared
        .cancel()
        .await
        .expect("prepared document should cancel");
    assert!(matches!(
        output_rx.recv_message().await,
        RendererOutputTransportMessage::StreamControl(
            super::RendererOutputStreamControl::Closed {
                stream,
                reason: super::RendererOutputStreamCloseReason::ResidenceRetired,
                ..
            },
        ) if stream == opened_stream
    ));
}
#[tokio::test(flavor = "multi_thread")]
async fn dropping_prepared_external_raw_document_releases_only_its_residence() {
    let runtime = JsRuntime::initialize();
    let baseline_isolates = runtime.document_isolate_accounting_for_diagnostics();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let (base_url, mut side_effect_request_seen, _release_side_effect_response, server) =
        spawn_owner_wake_gated_server_with_content_type(
            "/dropped-author-side-effect",
            "ok",
            "text/plain",
        )
        .await;
    let dropped_url = url::Url::parse(&format!("{base_url}/dropped")).expect("dropped url");
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    let producer = tokio::spawn(async move {
        body_tx
            .send(
                br#"<!doctype html><script>fetch("/dropped-author-side-effect")</script>"#.to_vec(),
            )
            .await
            .expect("dropped prepared body should send");
        drop(body_tx);
        completion_tx.send(Ok(())).expect("completion should send");
    });
    let dropped =
        prepare_test_external_raw_document(&runtime, &loader, dropped_url, raw_body).await;
    producer.await.expect("dropped body producer should finish");
    drop(dropped);

    let barrier_url =
        url::Url::parse("https://example.test/prepared-drop-barrier").expect("barrier url");
    let (barrier_completion_tx, barrier_completion_rx) = oneshot::channel();
    let (barrier_body_tx, barrier_raw_body) =
        ExternalRawDocumentBodyStream::channel(barrier_completion_rx);
    drop(barrier_body_tx);
    barrier_completion_tx
        .send(Ok(()))
        .expect("barrier completion should send");
    let barrier =
        prepare_test_external_raw_document(&runtime, &loader, barrier_url, barrier_raw_body).await;
    let after_drop = runtime.document_isolate_accounting_for_diagnostics();
    assert_eq!(after_drop.created, baseline_isolates.created + 2);
    assert_eq!(after_drop.destroyed, baseline_isolates.destroyed + 1);
    assert_eq!(after_drop.live, baseline_isolates.live + 1);
    assert_eq!(after_drop.reserved, baseline_isolates.reserved + 1);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut side_effect_request_seen)
            .await
            .is_err(),
        "dropping a prepared document must not execute its author body"
    );

    barrier
        .cancel()
        .await
        .expect("barrier prepared document should cancel");
    let after_barrier = runtime.document_isolate_accounting_for_diagnostics();
    assert_eq!(after_barrier.live, baseline_isolates.live);
    assert_eq!(after_barrier.reserved, baseline_isolates.reserved);
    assert_eq!(after_barrier.destroyed, baseline_isolates.destroyed + 2);
    server.abort();
}
#[tokio::test(flavor = "current_thread")]
async fn external_raw_streaming_empty_document_reaches_dom_content_loaded() {
    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let url = url::Url::parse("https://example.test/empty.html").unwrap();
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);

    let producer = tokio::spawn(async move {
        body_tx
            .send(b"<!DOCTYPE html>\n<html></html>".to_vec())
            .await
            .expect("empty html chunk should send");
        drop(body_tx);
        completion_tx.send(Ok(())).expect("completion should send");
    });

    let (page, snapshot, _creation_diagnostics, _creation_artifacts, pending_download) = runtime
        .create_streaming_raw_page_from_external_body(
            url.clone(),
            url.clone(),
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
            PageVmInitStage::DomContentLoaded,
            crate::RendererReplyBoundary::Stage,
            RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter,
            RendererNavigationReplyPolicy::FollowBeforeReply,
            None,
            None,
            crate::RendererDocumentOptions {
                ..Default::default()
            },
        )
        .await
        .expect("empty external raw streaming page should reach DOMContentLoaded");
    producer.await.expect("producer should finish");

    assert!(pending_download.is_none());
    assert_eq!(snapshot.final_url(), &url);
    assert_eq!(snapshot.status, 200);
    assert!(
        serialize_html_for_renderer_page(&page)
            .await
            .contains("<html")
    );
}
#[tokio::test(flavor = "current_thread")]
async fn same_document_navigation_publication_carries_exact_source_document() {
    let runtime = JsRuntime::initialize();
    let (output_tx, mut output_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(output_tx);
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let page_url = url::Url::parse("https://example.test/source.html").unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        page_url,
        "<!doctype html><body>source</body>",
    )
    .await;

    let (snapshot, _) = page
        .run_async_command(RendererPageCommand::PageDiagnosticsSnapshot)
        .await
        .expect("page diagnostics snapshot should be readable");
    let RendererPageReply::PageDiagnosticsSnapshot(snapshot) = snapshot else {
        panic!("expected page diagnostics snapshot");
    };
    let source_document = snapshot
        .document_lifecycle_identity()
        .expect("attached Page should expose its exact Document identity");
    while output_rx.try_recv().is_ok() {}

    page.enqueue_async_command(RendererPageCommand::EvaluateExpression {
        expression: r##"history.pushState(null, "", "#captured");"done""##.to_owned(),
        await_promise: false,
    })
    .expect("same-Document navigation command should enqueue")
    .wait()
    .await
    .expect("same-Document navigation should execute");
    let navigations = output_rx
        .drain()
        .into_iter()
        .flat_map(RendererOutputPublication::into_records)
        .filter_map(|record| match record.into_parts().1 {
            RendererOutputItem::OwnerAction(RendererOwnerAction::SameDocumentNavigation(
                navigation,
            )) => Some(navigation),
            _ => None,
        })
        .collect::<Vec<_>>();

    assert_eq!(navigations.len(), 1);
    assert_eq!(navigations[0].source_document(), source_document);
    assert_eq!(
        navigations[0].navigation().url,
        "https://example.test/source.html#captured"
    );
    page.close_async()
        .await
        .expect("same-Document navigation test page should close");
}

#[tokio::test(flavor = "current_thread")]
async fn javascript_url_navigation_delegates_before_queued_document_events() {
    let runtime = JsRuntime::initialize();
    let (output_tx, mut output_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(output_tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let url = url::Url::parse("https://navigation.test/start").unwrap();
    let pending = runtime
        .start_create_html_page_from_response(
            runtime.reserve_page_for_creation(),
            url.clone(),
            url,
            None,
            false,
            0,
            200,
            vec![
                ("content-type".into(), b"text/html".to_vec()),
                (
                    "content-security-policy".into(),
                    b"connect-src 'none'".to_vec(),
                ),
                (
                    "content-security-policy-report-only".into(),
                    b"require-trusted-types-for 'script'".to_vec(),
                ),
            ],
            &loader,
            crate::RendererWebStorageHandles::ephemeral(),
            r#"<!doctype html><a href="javascript:location.href='/original';'ignored string'">go</a>"#.into(),
            None,
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
            crate::RendererDocumentOptions::default(),
        )
        .unwrap();
    let (mut page, _, _, _, _) = pending.await_ready().await.unwrap();
    output_rx.drain();
    page.run_async_command(RendererPageCommand::EvaluateExpression {
        expression: r#"
            const events = [];
            navigation.onnavigate = e => events.push(new URL(e.destination.url).pathname);
            addEventListener('beforeunload', () => events.push('beforeunload'));
            addEventListener('securitypolicyviolation', e => {
              events.push(e.effectiveDirective);
              if (e.effectiveDirective === 'connect-src') location.href = '/replacement';
            });
            document.querySelector('a').click();
            // As in the popup WPT, the outgoing document waits for a second
            // policy event queued by a beforeunload microtask.
            addEventListener('beforeunload', () => queueMicrotask(() => {
              try { new WebSocket('wss://navigation.test/'); } catch {}
            }), {once:true});
            void 0;
        "#
        .to_owned(),
        await_promise: false,
    })
    .await
    .unwrap();

    // The browser starts the first request immediately. Until it commits,
    // the same Document can still issue a second request from a later task.
    let navigations = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut navigations = Vec::new();
        while navigations.len() < 2 {
            for record in output_rx.recv().await.unwrap().into_records() {
                if let RendererOutputItem::OwnerAction(
                    RendererOwnerAction::TopLevelLocationNavigation(navigation),
                ) = record.into_parts().1
                {
                    navigations.push(navigation);
                }
            }
        }
        navigations
    })
    .await
    .expect("both the initial request and its replacement should reach the browser");
    assert_eq!(navigations[0].url(), "https://navigation.test/original");
    assert_eq!(navigations[1].url(), "https://navigation.test/replacement");
    assert_eq!(
        navigations[0].source_document(),
        navigations[1].source_document()
    );
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "events.join(',')".into(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!(
            "/original,beforeunload,require-trusted-types-for,connect-src,/replacement,beforeunload"
        ))
    );
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn named_form_javascript_url_runs_in_the_source_before_a_same_named_child() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = create_test_html_page_with_navigation_dispatch(
        &runtime,
        &loader,
        url::Url::parse("https://navigation.test/start").unwrap(),
        r#"<!doctype html><a href="/canceled">go</a>
           <form target="source" action="javascript:run()"></form>
           <iframe name="source"></iframe>"#,
        RendererTopLevelNavigationDispatch::DelegateToBrowser,
    )
    .await;
    page.run_async_command(RendererPageCommand::EvaluateExpression {
        expression: r#"
            const events = [];
            const done = new Promise(resolve => {
              addEventListener('beforeunload', () => events.push('beforeunload'));
              navigation.onnavigate = e => {
                const path = new URL(e.destination.url).pathname;
                events.push(path);
                if (path === '/canceled') e.preventDefault();
                if (path === '/intercepted') e.intercept({handler() {
                  resolve(events.join(','));
                }});
              };
            });
            function run() {
              document.querySelector('a').click();
              location.replace('/intercepted');
            }
            window.name = 'source';
            location.href = "javascript:document.forms[0].submit();void 0";
            void 0;
        "#
        .into(),
        await_promise: false,
    })
    .await
    .unwrap();
    let (reply, _) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        page.run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "done".into(),
            await_promise: true,
        }),
    )
    .await
    .expect("the second javascript: task should run in the same document")
    .unwrap();
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("/canceled,/intercepted"))
    );
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn delegated_same_url_link_publishes_its_history_mutation() {
    let runtime = JsRuntime::initialize();
    let (output_tx, mut output_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(output_tx);
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let current = "https://example.test/source.html";
    let mut page = create_test_html_page_with_navigation_dispatch(
        &runtime,
        &loader,
        url::Url::parse(current).unwrap(),
        r#"<!doctype html><a href="/source.html" target="_top">Open</a>"#,
        RendererTopLevelNavigationDispatch::DelegateToBrowser,
    )
    .await;
    output_rx.drain();
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: r#"
                let kind;
                navigation.onnavigate = event => kind = event.navigationType;
                document.querySelector('a').click();
                kind;
            "#
            .to_owned(),
            await_promise: false,
        })
        .await
        .expect("click same-URL link");
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("replace"))
    );
    let navigation = output_rx
        .drain()
        .into_iter()
        .flat_map(RendererOutputPublication::into_records)
        .find_map(|record| match record.into_parts().1 {
            RendererOutputItem::OwnerAction(RendererOwnerAction::TopLevelLocationNavigation(
                navigation,
            )) => Some(navigation),
            _ => None,
        })
        .expect("same-URL link must be delegated");
    assert_eq!(navigation.url(), current);
    assert_eq!(
        navigation.history_mutation(),
        moli_page_types::NavigationHistoryMutation::Replace
    );
    page.close_async().await.expect("close same-URL fixture");
}

#[tokio::test(flavor = "current_thread")]
async fn document_open_preserves_document_sourced_navigation_handoffs() {
    let runtime = JsRuntime::initialize();
    let (output_tx, mut output_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(output_tx);
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let page_url = url::Url::parse("https://example.test/source.html").unwrap();
    let mut page = create_test_html_page_with_navigation_dispatch(
        &runtime,
        &loader,
        page_url,
        "<!doctype html><body>source</body>",
        RendererTopLevelNavigationDispatch::DelegateToBrowser,
    )
    .await;

    let (snapshot, _) = page
        .run_async_command(RendererPageCommand::PageDiagnosticsSnapshot)
        .await
        .expect("source snapshot should be readable");
    let RendererPageReply::PageDiagnosticsSnapshot(snapshot) = snapshot else {
        panic!("expected source activity snapshot");
    };
    let source_document = snapshot
        .document_lifecycle_identity()
        .expect("source Document identity should exist");
    while output_rx.try_recv().is_ok() {}

    page.enqueue_async_command(RendererPageCommand::EvaluateExpression {
        expression: r##"
history.pushState(null, "", "#retired");
location.href = "https://example.test/pending-target.html";
document.open();
document.write("<!doctype html><body>replacement</body>");
document.close();
"done";
"##
        .to_owned(),
        await_promise: false,
    })
    .expect("document.open replacement command should enqueue")
    .wait()
    .await
    .expect("document.open replacement should execute");
    let records = output_rx
        .drain()
        .into_iter()
        .flat_map(RendererOutputPublication::into_records)
        .collect::<Vec<_>>();

    let (snapshot, _) = page
        .run_async_command(RendererPageCommand::PageDiagnosticsSnapshot)
        .await
        .expect("replacement snapshot should be readable");
    let RendererPageReply::PageDiagnosticsSnapshot(snapshot) = snapshot else {
        panic!("expected replacement activity snapshot");
    };
    let replacement_document = snapshot
        .document_lifecycle_identity()
        .expect("replacement Document identity should exist");
    assert_ne!(replacement_document, source_document);

    let navigations = records
        .iter()
        .filter_map(|record| match record.item() {
            RendererOutputItem::OwnerAction(RendererOwnerAction::SameDocumentNavigation(
                navigation,
            )) => Some(navigation),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(navigations.len(), 1);
    assert_eq!(
        navigations[0].source_document(),
        source_document,
        "document.open must not relabel the already-applied history mutation"
    );
    assert_eq!(
        navigations[0].navigation().url,
        "https://example.test/source.html#retired"
    );

    let navigation = records
        .iter()
        .find_map(|record| match record.item() {
            RendererOutputItem::OwnerAction(RendererOwnerAction::TopLevelLocationNavigation(
                navigation,
            )) => Some(navigation),
            _ => None,
        })
        .expect("expected concrete top-level location navigation action");
    assert_eq!(
        navigation.source_document(),
        source_document,
        "location action must retain the producer Document rather than adopt the replacement"
    );
    assert_ne!(navigation.source_document(), replacement_document);
    assert_eq!(navigation.url(), "https://example.test/pending-target.html");
    page.close_async()
        .await
        .expect("document.open navigation identity test page should close");
}
#[tokio::test(flavor = "current_thread")]
async fn committed_navigation_bootstrap_failure_retires_page_before_follow_settlement() {
    assert_committed_navigation_bootstrap_injection_retires_page(
        "x-moli-test-fail-after-navigation-commit",
        "injected failure after main navigation commit for testing",
    )
    .await;
}
#[tokio::test(flavor = "current_thread")]
async fn committed_navigation_bootstrap_panic_returns_committed_entry_to_owner() {
    assert_committed_navigation_bootstrap_injection_retires_page(
        "x-moli-test-panic-after-navigation-commit",
        "local task ended before restoring its page entry",
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn committed_navigation_source_detach_panic_returns_committed_entry_to_owner() {
    assert_committed_navigation_bootstrap_injection_retires_page(
        "x-moli-test-panic-after-source-detach",
        "local task ended before restoring its page entry",
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn committed_navigation_source_retirement_panic_returns_committed_entry_to_owner() {
    assert_committed_navigation_bootstrap_injection_retires_page(
        "x-moli-test-panic-during-source-retirement",
        "local task ended before restoring its page entry",
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn external_raw_streaming_delegates_post_load_meta_refresh_to_browser() {
    let runtime = JsRuntime::initialize();
    let (activity_wake_tx, mut activity_wake_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(activity_wake_tx);
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let url = url::Url::parse("https://example.test/redirect_http_equiv.html").unwrap();
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);

    let producer = tokio::spawn(async move {
        body_tx
            .send(
                br#"<!doctype html><head><meta http-equiv="refresh" content="0;redirected.html"></head>"#
                    .to_vec(),
            )
            .await
            .expect("meta refresh html chunk should send");
        drop(body_tx);
        completion_tx.send(Ok(())).expect("completion should send");
    });

    let (page, snapshot, _creation_diagnostics, creation_artifacts, pending_download) = runtime
        .create_streaming_raw_page_from_external_body(
            url.clone(),
            url.clone(),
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
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
            RendererNavigationReplyPolicy::ReturnWithPendingNavigation,
            None,
            None,
            crate::RendererDocumentOptions {
                ..Default::default()
            },
        )
        .await
        .expect("meta refresh streaming page should attach first document");
    producer.await.expect("producer should finish");
    assert!(pending_download.is_none());
    assert_eq!(snapshot.final_url(), &url);
    assert!(
        creation_artifacts.lifecycle_snapshot.load.is_some(),
        "the source Document must reach load before an immediate refresh comes due"
    );
    assert_eq!(
        creation_artifacts.active_document,
        creation_artifacts.lifecycle_snapshot.document
    );
    assert_eq!(
        creation_artifacts.active_epoch,
        creation_artifacts.lifecycle_snapshot.epoch
    );
    let expected_source_document = creation_artifacts.lifecycle_snapshot.into();
    let navigation = tokio::time::timeout(
        Duration::from_millis(500),
        activity_wake_rx.recv_top_level_location_navigation(),
    )
    .await
    .expect("load and its exact-source meta refresh should publish a concrete navigation action")
    .expect("external activity transport should stay open");
    assert_eq!(navigation.source_document(), expected_source_document);
    assert_eq!(navigation.url(), "https://example.test/redirected.html");
    assert_eq!(
        has_pending_location_navigation_for_test(&page).await,
        Some(false),
        "the browser-owned action must be moved into concrete output instead of remaining mutable Page state"
    );
}
#[tokio::test(flavor = "current_thread")]
async fn external_raw_streaming_defers_dcl_handler_navigation_to_page_reply() {
    let runtime = JsRuntime::initialize();
    let (activity_wake_tx, mut activity_wake_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(activity_wake_tx);
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let url = url::Url::parse("https://example.test/dcl-handler.html").unwrap();
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    let producer = tokio::spawn(async move {
        body_tx
            .send(
                br#"<!doctype html><script>document.addEventListener('DOMContentLoaded', () => location.href = '/next.html', {once:true})</script><main>source</main>"#
                    .to_vec(),
            )
            .await
            .expect("DCL handler document should send");
        drop(body_tx);
        completion_tx.send(Ok(())).expect("completion should send");
    });

    let (page, _, _, creation_artifacts, pending_download) = runtime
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
            PageVmInitStage::DomContentLoaded,
            crate::RendererReplyBoundary::Stage,
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
            RendererNavigationReplyPolicy::ReturnWithPendingNavigation,
            None,
            None,
            crate::RendererDocumentOptions {
                ..Default::default()
            },
        )
        .await
        .expect("DCL handler page should reach its reply boundary");
    producer.await.expect("producer should finish");

    assert!(pending_download.is_none());
    assert!(
        creation_artifacts
            .lifecycle_snapshot
            .dom_content_loaded
            .is_some()
    );
    let expected_source_document = creation_artifacts.lifecycle_snapshot.into();
    let navigation = tokio::time::timeout(
        Duration::from_millis(500),
        activity_wake_rx.recv_top_level_location_navigation(),
    )
    .await
    .expect("the exact DCL action should publish its concrete browser navigation")
    .expect("external activity transport should stay open");
    assert_eq!(navigation.source_document(), expected_source_document);
    assert_eq!(navigation.url(), "https://example.test/next.html");
    assert_eq!(
        has_pending_location_navigation_for_test(&page).await,
        Some(false),
        "the browser-owned DCL navigation must not remain as mutable Page state"
    );
}
#[tokio::test(flavor = "current_thread")]
async fn external_raw_streaming_dcl_reply_resumes_ordinary_page_work() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
        .expect("default resource request client");
    let url = url::Url::parse("https://example.test/dcl-resume.html").unwrap();
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    let producer = tokio::spawn(async move {
        body_tx
            .send(
                br#"<!doctype html><script>
globalThis.__ordinaryAfterDcl = new Promise(resolve => {
  document.addEventListener('DOMContentLoaded', () => {
    setTimeout(() => resolve('resumed'), 0);
  }, {once: true});
});
</script>"#
                    .to_vec(),
            )
            .await
            .expect("DCL resume document should send");
        drop(body_tx);
        completion_tx.send(Ok(())).expect("completion should send");
    });

    let (mut page, _, _, creation_artifacts, pending_download) = runtime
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
            PageVmInitStage::DomContentLoaded,
            crate::RendererReplyBoundary::Stage,
            RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter,
            RendererNavigationReplyPolicy::FollowBeforeReply,
            None,
            None,
            crate::RendererDocumentOptions {
                ..Default::default()
            },
        )
        .await
        .expect("page should reach its DCL reply boundary");
    producer.await.expect("producer should finish");

    assert!(pending_download.is_none());
    assert!(
        creation_artifacts
            .lifecycle_snapshot
            .dom_content_loaded
            .is_some()
    );
    let (reply, _) = tokio::time::timeout(
        Duration::from_secs(2),
        page.run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "__ordinaryAfterDcl".to_owned(),
            await_promise: true,
        }),
    )
    .await
    .expect("ordinary work held at the DCL reply boundary should be resumed")
    .expect("DCL continuation result should evaluate");
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("resumed"))
    );

    page.close_async()
        .await
        .expect("DCL continuation test page should close");
}
#[tokio::test(flavor = "current_thread")]
async fn renderer_owned_navigation_survives_page_creation_observer_detach() {
    let runtime = JsRuntime::initialize();
    let (activity_wake_tx, mut activity_wake_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(activity_wake_tx);
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let source_url = url::Url::parse("https://example.test/renderer-owned-source").unwrap();
    let replacement_url = url::Url::parse(
        "data:text/html,%3Cmain%20id%3D%22replacement%22%3Erenderer-owned%3C%2Fmain%3E",
    )
    .unwrap();
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    let replacement_href = replacement_url.as_str().to_owned();
    let producer = tokio::spawn(async move {
        body_tx
            .send(
                format!(
                    "<!doctype html><script>window.addEventListener('load', () => location.href = {replacement_href:?}, {{once:true}})</script><main>source</main>"
                )
                .into_bytes(),
            )
            .await
            .expect("renderer-owned source should send");
        drop(body_tx);
        completion_tx.send(Ok(())).expect("completion should send");
    });

    let (mut page, _, _, creation_artifacts, pending_download) = runtime
        .create_streaming_raw_page_from_external_body(
            source_url.clone(),
            source_url,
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
            RendererReplyBoundary::DocumentCommit,
            RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter,
            RendererNavigationReplyPolicy::FollowBeforeReply,
            None,
            None,
            crate::RendererDocumentOptions {
                ..Default::default()
            },
        )
        .await
        .expect("source should attach at its document commit boundary");
    producer.await.expect("producer should finish");
    assert!(pending_download.is_none());
    assert!(creation_artifacts.lifecycle_snapshot.load.is_none());
    page.take_committed_document_post_response_continuation()
        .expect("DocumentCommit should defer parser continuation")
        .release();

    let initial_document = creation_artifacts.active_document;
    let replacement_document = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(publication) = activity_wake_rx.recv().await {
            if let Some(document) = publication_document_lifecycle_events(&publication)
                .find(|event| {
                    event.document != initial_document
                        && event.kind
                            == RendererDocumentLifecycleEventKind::Milestone(
                                RendererDocumentLifecycleMilestone::Load,
                            )
                })
                .map(|event| event.document)
            {
                return document;
            }
        }
        panic!("external activity wake channel closed before renderer-owned replacement")
    })
    .await
    .expect("renderer ownership should outlive the detached creation observer");
    assert_ne!(replacement_document, initial_document);

    // A concrete lifecycle record is a source-owned fact, not a wake granting
    // permission to snapshot mutable Page state. The final navigation
    // continuation may still be immediately behind this publication and it
    // explicitly permits one ready command to overtake. Serializing the live
    // replacement Document consumes that bounded overtake; the following
    // owner-state query is therefore ordered after the final commit.
    let html = serialize_html_for_renderer_page(&page).await;
    assert!(html.contains("renderer-owned"));
    let final_snapshot = RendererPageTestingHandle::new_for_testing(&page)
        .current_page_state_async()
        .await
        .expect("replacement commit should refresh the owner Page state");
    assert_eq!(final_snapshot.final_url(), &replacement_url);
    assert_eq!(
        has_pending_location_navigation_for_test(&page).await,
        Some(false)
    );
    page.close_async()
        .await
        .expect("renderer-owned navigation test page should close");
}
#[cfg(feature = "devtools")]
#[tokio::test(flavor = "multi_thread")]
async fn replacement_navigation_releases_old_inspector_deferred_response_callbacks() {
    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let page_url = url::Url::parse("https://example.test/deferred-navigation-source").unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        page_url,
        "<!doctype html><body>deferred navigation source</body>",
    )
    .await;
    let mut pending_responses = Vec::new();
    for index in 0..12 {
        let call_id = 710_001 + index;
        let inspector_session_id = (index % 2 == 1).then(|| "session-a".to_owned());
        let (response_tx, mut response_rx) = oneshot::channel();
        let (dispatch, _) = page
            .run_async_command(
                RendererPageCommand::dispatch_runtime_protocol_message_with_deferred_response(
                    inspector_session_id,
                    serde_json::json!({
                        "id": call_id,
                        "method": "Runtime.evaluate",
                        "params": {
                            "expression": format!(
                                "(globalThis.__pendingInspectorPromises ??= [], globalThis.__pendingInspectorPromises[{index}] = new Promise(() => {{}}))"
                            ),
                            "awaitPromise": true,
                        },
                    })
                    .to_string(),
                    RendererRuntimeInspectorResponseSender::new(
                        call_id,
                        response_tx,
                    ),
                ),
            )
            .await
            .expect("never-settling Runtime.evaluate should register a deferred callback");
        assert!(matches!(
            dispatch,
            RendererPageReply::RuntimeInspectorProtocolMessages(ref messages) if messages.is_empty()
        ));
        assert!(matches!(
            response_rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        pending_responses.push((call_id, response_rx));
    }

    let replacement_url = "data:text/html,<!doctype html><body>replacement</body>";
    page.run_async_command(
        RendererPageCommand::EvaluateExpressionAndFollowPendingNavigation {
            expression: format!("location.href = {replacement_url:?}; 'navigating'"),
            await_promise: false,
        },
    )
    .await
    .expect("renderer-owned navigation should install the replacement PageVm");

    for (call_id, mut response_rx) in pending_responses {
        let completion = response_rx
            .try_recv()
            .expect("V8 teardown should finish each old deferred command");
        assert_eq!(completion.call_id, call_id);
        let response = completion
            .output
            .protocol_response(call_id)
            .expect("teardown completion should contain its protocol response");
        assert_eq!(response["id"], serde_json::json!(call_id));
        assert_eq!(response["error"]["code"], serde_json::json!(-32000));
        assert_eq!(
            response["error"]["message"],
            serde_json::json!("Execution context was destroyed.")
        );
    }

    let reused_call_id = 710_001;
    let (replacement_response_tx, mut replacement_response_rx) = oneshot::channel();
    let replacement_completion = page
        .enqueue_async_command(
            RendererPageCommand::dispatch_runtime_protocol_message_with_deferred_response(
                Some("session-a".to_owned()),
                serde_json::json!({
                    "id": reused_call_id,
                    "method": "Runtime.evaluate",
                    "params": {
                        "expression": "42",
                        "awaitPromise": true,
                        "returnByValue": true,
                    },
                })
                .to_string(),
                RendererRuntimeInspectorResponseSender::new(
                    reused_call_id,
                    replacement_response_tx,
                ),
            ),
        )
        .expect("replacement PageVM command should enqueue")
        .wait()
        .await
        .expect("replacement PageVM should accept a reused frontend call id");
    let (replacement_completion, _renderer_output_predecessor) =
        replacement_completion.into_completion_and_predecessor();
    let replacement_response = replacement_completion
        .runtime_inspector_output()
        .and_then(|output| output.protocol_response(reused_call_id))
        .expect("synchronous replacement response should stay in the command completion");
    assert_eq!(
        replacement_response["result"]["result"]["value"],
        serde_json::json!(42)
    );
    let (replacement_dispatch, _, _) = replacement_completion.into_parts();
    assert!(matches!(
        replacement_dispatch,
        RendererPageReply::RuntimeInspectorProtocolMessages(ref messages) if !messages.is_empty()
    ));
    assert!(matches!(
        replacement_response_rx.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    page.close_async()
        .await
        .expect("replacement page should close");
}
#[tokio::test(flavor = "multi_thread")]
async fn protocol_navigation_never_reuses_the_replaced_document_globals_snapshot() {
    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let initial_url =
        url::Url::parse("https://example.test/globals-snapshot/old").expect("page url");
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        initial_url,
        r#"<!doctype html><script>globalThis.__lm_old_document_global = "old";</script>"#,
    )
    .await;
    let replacement_html = r#"<!doctype html><title>new document</title><script>
globalThis.__lm_new_document_global = "new";
</script>"#;
    let encoded_replacement_html =
        percent_encoding::utf8_percent_encode(replacement_html, percent_encoding::NON_ALPHANUMERIC);
    let replacement_url = format!("data:text/html;charset=utf-8,{encoded_replacement_html}");

    let output = page
        .enqueue_protocol_command(
            RendererPageCommand::EvaluateExpressionAndFollowPendingNavigation {
                expression: format!(r#"location.href = {replacement_url:?}; "navigating""#),
                await_promise: false,
            },
        )
        .expect("protocol navigation command should enqueue")
        .wait()
        .await
        .expect("protocol navigation command should finish");
    let replacement_state = output.completion().page_state();

    assert_eq!(replacement_state.document_title(), "new document");
    assert_eq!(
        replacement_state.script_execution.globals_snapshot_state(),
        crate::types::ScriptGlobalsSnapshotState::Dirty
    );
    assert!(
        replacement_state
            .script_execution
            .global("__lm_old_document_global")
            .is_none(),
        "an old-Document snapshot must never cross the replacement boundary"
    );
    assert!(
        replacement_state
            .script_execution
            .global("__lm_new_document_global")
            .is_none(),
        "the replacement's pre-lifecycle full capture may predate its script, so Dirty must not pretend that value is current"
    );

    let (_, refreshed) = page
        .run_async_command(RendererPageCommand::RefreshFullPageState)
        .await
        .expect("replacement full report refresh should finish");
    assert!(refreshed.script_execution.globals_are_fresh());
    assert_eq!(
        refreshed
            .script_execution
            .global("__lm_new_document_global"),
        Some(&crate::types::JsValueSnapshot::String("new".to_owned()))
    );

    page.close_async()
        .await
        .expect("replacement globals freshness test page should close");
}
#[tokio::test(flavor = "multi_thread")]
async fn followed_navigation_replays_ready_document_write_after_older_timer_turn() {
    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let (base_url, request_seen, release_response, server) =
        spawn_owner_wake_gated_server_with_content_type(
            "/replacement-document-write-after-timer.js",
            "globalThis.__lm_replacement_document_write_events.push('external');",
            "application/javascript",
        )
        .await;
    let initial_url = url::Url::parse(&format!("{base_url}/initial")).expect("initial page url");
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        initial_url,
        "<!doctype html><body>initial</body>",
    )
    .await;
    let replacement_html = format!(
        r#"<!doctype html><script>
globalThis.__lm_replacement_document_write_events = ['inline-before'];
setTimeout(() => globalThis.__lm_replacement_document_write_events.push('timer'), 0);
document.write(`<script src="{base_url}/replacement-document-write-after-timer.js" onload="globalThis.__lm_replacement_document_write_events.push('load')"><\/script>`);
globalThis.__lm_replacement_document_write_events.push('inline-after');
</script>"#,
    );
    let encoded_replacement_html = percent_encoding::utf8_percent_encode(
        &replacement_html,
        percent_encoding::NON_ALPHANUMERIC,
    );
    let replacement_url = format!("data:text/html;charset=utf-8,{encoded_replacement_html}");
    let release = tokio::spawn(async move {
        request_seen
            .await
            .expect("replacement document.write request should start");
        release_response
            .send(())
            .expect("replacement document.write response should release");
    });

    let (reply, _) = page
        .run_async_command(
            RendererPageCommand::EvaluateExpressionAndFollowPendingNavigation {
                expression: format!(r#"location.href = {replacement_url:?}; "navigating""#),
                await_promise: false,
            },
        )
        .await
        .expect("document.write replacement navigation should complete naturally");
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("navigating"))
    );
    release
        .await
        .expect("replacement response release task should finish");
    server
        .await
        .expect("replacement document.write server should finish");

    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "JSON.stringify(globalThis.__lm_replacement_document_write_events)"
                .to_owned(),
            await_promise: false,
        })
        .await
        .expect("replacement timer/document.write result should evaluate");
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!(
            r#"["inline-before","inline-after","timer","external","load"]"#
        )),
        "followed navigation must preserve source-specific admission across PageVm installation"
    );

    page.close_async()
        .await
        .expect("replacement document.write page should close");
}

#[tokio::test(flavor = "multi_thread")]
async fn canceling_prepared_live_page_replacement_preserves_page_and_output_stream() {
    let runtime = JsRuntime::initialize();
    let (output_tx, mut output_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(output_tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let initial_url = url::Url::parse("https://example.test/replacement/initial").unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        initial_url.clone(),
        "<!doctype html><p>original</p><script>window.retained = {value: 17}</script>",
    )
    .await;
    let testing = RendererPageTestingHandle::new_for_testing(&page);
    let before = testing.renderer_page_view_async().await.unwrap();
    let baseline_isolates = runtime.document_isolate_accounting_for_diagnostics();
    let mut live_stream = None;
    while let Ok(message) = output_rx.0.try_recv() {
        if let RendererOutputTransportMessage::StreamControl(
            super::RendererOutputStreamControl::Opened { stream },
        ) = message
        {
            live_stream = Some(stream);
        }
    }
    let live_stream = live_stream.expect("initial Page stream opened");
    let reservation = page
        .reserve_replacement_document_for_navigation()
        .await
        .unwrap();
    assert_eq!(reservation.page_id(), page.renderer_page_id());
    assert_eq!(
        reservation.replacement.unwrap().expected_vm_creation_id,
        before.vm_creation_id
    );
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    drop(body_tx);
    completion_tx.send(Ok(())).unwrap();
    let next_url = initial_url.join("next").unwrap();
    let prepared = runtime
        .prepare_streaming_raw_document_from_external_body(
            reservation,
            next_url.clone(),
            next_url,
            None,
            false,
            0,
            Vec::new(),
            200,
            vec![("content-type".into(), b"text/html".to_vec())],
            &loader,
            crate::RendererWebStorageHandles::ephemeral(),
            body,
            false,
            PageVmInitStage::Load,
            RendererReplyBoundary::Stage,
            RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter,
            RendererNavigationReplyPolicy::FollowBeforeReply,
            None,
            None,
            crate::RendererDocumentOptions::default(),
        )
        .await
        .unwrap();
    let during = runtime.document_isolate_accounting_for_diagnostics();
    assert_eq!(during.created, baseline_isolates.created);
    assert_eq!(during.reserved, baseline_isolates.reserved + 1);
    prepared.cancel().await.unwrap();
    assert_eq!(
        runtime.document_isolate_accounting_for_diagnostics(),
        baseline_isolates
    );
    let after = testing.renderer_page_view_async().await.unwrap();
    assert_eq!(after.vm_creation_id, before.vm_creation_id);
    while let Ok(message) = output_rx.0.try_recv() {
        assert!(
            !matches!(message,
                RendererOutputTransportMessage::StreamControl(
                    super::RendererOutputStreamControl::Closed {stream, ..}
                ) if stream == live_stream
            ),
            "canceling a borrowed Document reservation must keep the Page stream open"
        );
        assert!(
            !matches!(
                message,
                RendererOutputTransportMessage::StreamControl(
                    super::RendererOutputStreamControl::Opened { .. }
                )
            ),
            "a replacement must not open another Page stream"
        );
    }
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression:
                "JSON.stringify([retained.value, document.querySelector('p').textContent, closed])"
                    .into(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("[17,\"original\",false]"))
    );
    page.close_async().await.unwrap();
}

async fn prepare_live_replacement_for_test(
    runtime: &JsRuntime,
    loader: &ResourceRequestClient,
    reservation: crate::runtime::RendererPageReservationToken,
    lifecycle_decider: Option<crate::RendererLifecycleDecider>,
) -> anyhow::Result<PreparedRendererDocument> {
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    drop(body_tx);
    completion_tx.send(Ok(())).unwrap();
    let url = url::Url::parse("https://example.test/replacement/new").unwrap();
    runtime
        .prepare_streaming_raw_document_from_external_body(
            reservation,
            url.clone(),
            url,
            None,
            false,
            0,
            Vec::new(),
            200,
            vec![("content-type".into(), b"text/html".to_vec())],
            loader,
            crate::RendererWebStorageHandles::ephemeral(),
            raw_body,
            false,
            PageVmInitStage::Load,
            RendererReplyBoundary::Stage,
            RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter,
            RendererNavigationReplyPolicy::FollowBeforeReply,
            None,
            lifecycle_decider,
            crate::RendererDocumentOptions::default(),
        )
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_replacement_supersedes_only_the_previous_preparation() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/replacement/original").unwrap(),
        "<!doctype html><p>original</p>",
    )
    .await;
    let baseline = runtime.document_isolate_accounting_for_diagnostics();
    let first = page
        .reserve_replacement_document_for_navigation()
        .await
        .unwrap();
    let second = page
        .reserve_replacement_document_for_navigation()
        .await
        .unwrap();
    assert_ne!(first, second);
    assert_eq!(first.page_id(), second.page_id());
    let error = prepare_live_replacement_for_test(&runtime, &loader, first, None)
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("superseded or canceled"));
    let second_prepared = prepare_live_replacement_for_test(&runtime, &loader, second, None)
        .await
        .unwrap();
    let third = page
        .reserve_replacement_document_for_navigation()
        .await
        .unwrap();
    assert_eq!(
        runtime.document_isolate_accounting_for_diagnostics(),
        baseline
    );
    let third_prepared = prepare_live_replacement_for_test(&runtime, &loader, third, None)
        .await
        .unwrap();
    second_prepared.cancel().await.unwrap();
    assert_eq!(
        runtime
            .document_isolate_accounting_for_diagnostics()
            .reserved,
        baseline.reserved + 1
    );
    let permit = third_prepared.issue_commit_permit();
    let error = third_prepared.commit(permit).await.err().unwrap();
    assert!(error.to_string().contains("stable Page commit entry point"));
    assert_eq!(
        runtime.document_isolate_accounting_for_diagnostics(),
        baseline
    );
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "document.querySelector('p').textContent".into(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("original"))
    );
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_live_page_releases_its_prepared_replacement() {
    let runtime = JsRuntime::initialize();
    let baseline = runtime.document_isolate_accounting_for_diagnostics();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/replacement/closing").unwrap(),
        "<!doctype html><p>original</p>",
    )
    .await;
    let reservation = page
        .reserve_replacement_document_for_navigation()
        .await
        .unwrap();
    let prepared = prepare_live_replacement_for_test(&runtime, &loader, reservation, None)
        .await
        .unwrap();
    page.close_async().await.unwrap();
    let closed = runtime.document_isolate_accounting_for_diagnostics();
    assert_eq!(closed.live, baseline.live);
    assert_eq!(closed.reserved, baseline.reserved);
    prepared.cancel().await.unwrap();
    assert_eq!(
        runtime.document_isolate_accounting_for_diagnostics(),
        closed
    );
}

async fn prepare_live_response_for_test(
    runtime: &JsRuntime,
    page: &RendererPageHandle,
    loader: &ResourceRequestClient,
    url: url::Url,
    content_type: &str,
    raw_body: ExternalRawDocumentBodyStream,
) -> PreparedRendererDocument {
    prepare_live_response_with_boundary_for_test(
        runtime,
        page,
        loader,
        url,
        content_type,
        raw_body,
        RendererReplyBoundary::DocumentCommit,
    )
    .await
}

async fn prepare_live_response_with_boundary_for_test(
    runtime: &JsRuntime,
    page: &RendererPageHandle,
    loader: &ResourceRequestClient,
    url: url::Url,
    content_type: &str,
    raw_body: ExternalRawDocumentBodyStream,
    reply_boundary: RendererReplyBoundary,
) -> PreparedRendererDocument {
    let reservation = page
        .reserve_replacement_document_for_navigation()
        .await
        .unwrap();
    runtime
        .prepare_streaming_raw_document_from_external_body(
            reservation,
            url.clone(),
            url,
            Some(url::Url::parse("https://example.test/initiator").unwrap()),
            false,
            0,
            Vec::new(),
            203,
            vec![("content-type".into(), content_type.as_bytes().to_vec())],
            loader,
            crate::RendererWebStorageHandles::ephemeral(),
            raw_body,
            false,
            PageVmInitStage::Load,
            reply_boundary,
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
            RendererNavigationReplyPolicy::ReturnWithPendingNavigation,
            None,
            None,
            crate::RendererDocumentOptions::default(),
        )
        .await
        .unwrap()
}

async fn completed_raw_body_for_replacement_test(source: &[u8]) -> ExternalRawDocumentBodyStream {
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    body_tx.send(source.to_vec()).await.unwrap();
    drop(body_tx);
    completion_tx.send(Ok(())).unwrap();
    body
}

#[tokio::test(flavor = "multi_thread")]
async fn lazy_navigation_reservation_observes_first_script_before_commit() {
    for activate_source in [false, true] {
        let runtime = JsRuntime::initialize();
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let mut page = create_test_html_page(
            &runtime,
            &loader,
            url::Url::parse("https://example.test/replacement/lazy-source").unwrap(),
            "<!doctype html><p>source</p>",
        )
        .await;
        let before = runtime_heap_usage_for_test(&page).await;
        assert_eq!(
            before["moli"]["runtime"]["inspectorContextRegistrationCount"],
            0
        );
        let body =
            completed_raw_body_for_replacement_test(b"<!doctype html><p>replacement</p>").await;
        let prepared = prepare_live_response_for_test(
            &runtime,
            &page,
            &loader,
            url::Url::parse("https://example.test/replacement/lazy-destination").unwrap(),
            "text/html",
            body,
        )
        .await;
        let source_proxy = if activate_source {
            page.run_async_command(RendererPageCommand::EvaluateExpression {
                expression: "globalThis.sourceOnly = true".to_owned(),
                await_promise: false,
            })
            .await
            .unwrap();
            runtime_heap_usage_for_test(&page).await["moli"]["runtime"]["mainWindowProxyIdentityHash"].clone()
        } else {
            serde_json::Value::Null
        };
        let permit = prepared.issue_commit_permit();
        let replacement = prepared.commit_page_replacement(permit).await.unwrap();
        page.adopt_document_replacement(replacement).unwrap();
        if let Some(continuation) = page.take_committed_document_post_response_continuation() {
            continuation.release();
        }
        let after = runtime_heap_usage_for_test(&page).await;
        assert_eq!(
            after["moli"]["runtime"]["inspectorContextRegistrationCount"],
            u64::from(activate_source),
            "{after}"
        );
        assert_eq!(
            after["moli"]["runtime"]["mainWindowProxyIdentityHash"],
            source_proxy
        );
        let (reply, _) = page
            .run_async_command(RendererPageCommand::EvaluateExpression {
                expression: "typeof sourceOnly".to_owned(),
                await_promise: false,
            })
            .await
            .unwrap();
        assert_eq!(
            renderer_json_value(reply),
            Some(serde_json::json!("undefined"))
        );
        page.close_async().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_replacement_commits_into_the_same_page_and_window_proxy() {
    let runtime = JsRuntime::initialize();
    let (output_tx, mut output_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(output_tx);
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/replacement/initial").unwrap(),
        "<!doctype html><p>original</p><script>void 0</script>",
    )
    .await;
    let testing = RendererPageTestingHandle::new_for_testing(&page);
    let mut before = testing.renderer_page_view_async().await.unwrap();
    let original_heap = runtime_heap_usage_for_test(&page).await;
    let original_proxy = original_heap["moli"]["runtime"]["mainWindowProxyIdentityHash"].clone();
    let baseline = runtime.document_isolate_accounting_for_diagnostics();
    while output_rx.0.try_recv().is_ok() {}
    for (content_type, source, expected) in [
        (
            "text/html",
            "<!doctype html><p>replacement</p><script>window.answer = 42</script>",
            "replacement",
        ),
        (
            "application/atom+xml; charset=utf-8",
            "<feed xmlns='http://www.w3.org/2005/Atom'><title>café</title></feed>",
            "café",
        ),
    ] {
        let body = completed_raw_body_for_replacement_test(source.as_bytes()).await;
        let url = url::Url::parse("https://example.test/replacement/current").unwrap();
        let prepared = prepare_live_response_for_test(
            &runtime,
            &page,
            &loader,
            url.clone(),
            content_type,
            body,
        )
        .await;
        let expected_agent = prepared.renderer_devtools_agent_token();
        let permit = prepared.issue_commit_permit();
        let replacement = tokio::time::timeout(
            Duration::from_secs(5),
            prepared.commit_page_replacement(permit),
        )
        .await
        .unwrap()
        .unwrap();
        let (snapshot, _, artifacts) = page.adopt_document_replacement(replacement).unwrap();
        assert_eq!(snapshot.final_url(), &url);
        assert_eq!(snapshot.status, 203);
        assert_eq!(
            snapshot.navigation_initiator_url.as_ref().unwrap().as_str(),
            "https://example.test/initiator"
        );
        assert_eq!(page.devtools_agent_token(), expected_agent);
        assert_eq!(page.renderer_page_id(), before.page_id);
        if let Some(continuation) = page.take_committed_document_post_response_continuation() {
            continuation.release();
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let publication = output_rx.recv().await.unwrap();
                if publication_document_lifecycle_events(&publication).any(|event| {
                    event.document == artifacts.active_document
                        && event.kind
                            == RendererDocumentLifecycleEventKind::Milestone(
                                RendererDocumentLifecycleMilestone::Load,
                            )
                }) {
                    break;
                }
            }
        })
        .await
        .expect("replacement should load on the stable Page");
        let html = serialize_html_for_renderer_page(&page).await;
        assert!(html.contains(expected), "{html}");
        let after = testing.renderer_page_view_async().await.unwrap();
        assert_ne!(after.vm_creation_id, before.vm_creation_id);
        assert!(after.view_generation > before.view_generation);
        let heap = runtime_heap_usage_for_test(&page).await;
        assert_eq!(
            heap["moli"]["runtime"]["mainWindowProxyIdentityHash"],
            original_proxy
        );
        assert_eq!(
            runtime
                .document_isolate_accounting_for_diagnostics()
                .created,
            baseline.created
        );
        assert_eq!(
            runtime
                .document_isolate_accounting_for_diagnostics()
                .reserved,
            baseline.reserved
        );
        assert_eq!(runtime.renderer_owner_handle().len(), 1);
        before = after;
    }
    page.close_async().await.unwrap();
    assert!(runtime.renderer_owner_handle().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_replacement_discards_old_parser_releases_and_transport_failures() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/replacement/initial").unwrap(),
        "<p>original</p>",
    )
    .await;
    let (first_done, first_completion) = oneshot::channel();
    let (first_body_tx, first_body) = ExternalRawDocumentBodyStream::channel(first_completion);
    first_body_tx
        .send(b"<!doctype html><p>first pending</p>".to_vec())
        .await
        .unwrap();
    let first = prepare_live_response_for_test(
        &runtime,
        &page,
        &loader,
        url::Url::parse("https://example.test/replacement/first").unwrap(),
        "text/html",
        first_body,
    )
    .await;
    let permit = first.issue_commit_permit();
    let first = first.commit_page_replacement(permit).await.unwrap();
    page.adopt_document_replacement(first).unwrap();
    let old_release = page
        .take_committed_document_post_response_continuation()
        .unwrap();
    let (base_url, mut request_seen, release_response, server) =
        spawn_owner_wake_gated_server_with_content_type("/script-effect", "ok", "text/plain").await;
    let body = completed_raw_body_for_replacement_test(
        b"<!doctype html><p>second</p><script>fetch('/script-effect'); window.answer = 42</script>",
    )
    .await;
    let second = prepare_live_response_for_test(
        &runtime,
        &page,
        &loader,
        url::Url::parse(&format!("{base_url}/second")).unwrap(),
        "text/html",
        body,
    )
    .await;
    let permit = second.issue_commit_permit();
    let second = second.commit_page_replacement(permit).await.unwrap();
    page.adopt_document_replacement(second).unwrap();
    let new_release = page
        .take_committed_document_post_response_continuation()
        .unwrap();
    old_release.release();
    drop(first_body_tx);
    let _ = first_done.send(Err(anyhow::anyhow!("late old body failure")));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut request_seen)
            .await
            .is_err(),
        "the old commit response must not release the new parser"
    );
    new_release.release();
    tokio::time::timeout(Duration::from_secs(5), &mut request_seen)
        .await
        .unwrap()
        .unwrap();
    release_response.send(()).unwrap();
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "JSON.stringify([document.querySelector('p').textContent, answer, closed])"
                .into(),
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("[\"second\",42,false]"))
    );
    page.close_async().await.unwrap();
    server.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_replacement_bootstrap_failure_retires_the_committed_page() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/replacement/initial").unwrap(),
        "<p>original</p>",
    )
    .await;
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    let prepared = prepare_live_response_for_test(
        &runtime,
        &page,
        &loader,
        url::Url::parse("https://example.test/replacement/failed.xml").unwrap(),
        "application/xml",
        body,
    )
    .await;
    drop(body_tx);
    completion_tx
        .send(Err(anyhow::anyhow!("replacement XML body failed")))
        .unwrap();
    let permit = prepared.issue_commit_permit();
    let error = prepared
        .commit_page_replacement(permit)
        .await
        .err()
        .unwrap();
    assert!(format!("{error:#}").contains("replacement XML body failed"));
    assert_eq!(
        error.disposition(),
        crate::RendererPageReplacementFailureDisposition::DocumentUnavailable
    );
    assert!(
        runtime.renderer_owner_handle().is_empty(),
        "a source realm that has committed away cannot be restored after bootstrap failure"
    );
    assert_eq!(
        runtime
            .document_isolate_accounting_for_diagnostics()
            .reserved,
        0
    );
    page.close_async().await.unwrap();
    let mut peer = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/replacement/peer").unwrap(),
        "<p>peer</p>",
    )
    .await;
    assert!(
        serialize_html_for_renderer_page(&peer)
            .await
            .contains("peer")
    );
    peer.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_replacement_rejects_unsupported_policy_before_detaching_the_document() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/replacement/initial").unwrap(),
        "<p>original</p>",
    )
    .await;
    let testing = RendererPageTestingHandle::new_for_testing(&page);
    let before = testing.renderer_page_view_async().await.unwrap();
    let reservation = page
        .reserve_replacement_document_for_navigation()
        .await
        .unwrap();
    let prepared = prepare_live_replacement_for_test(
        &runtime,
        &loader,
        reservation,
        Some(crate::RendererLifecycleDecider::new(|_| {
            Ok(crate::RendererLifecycleDecision::Finish)
        })),
    )
    .await
    .unwrap();
    let permit = prepared.issue_commit_permit();
    let error = prepared
        .commit_page_replacement(permit)
        .await
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("Page-creation lifecycle decider")
    );
    assert_eq!(
        error.disposition(),
        crate::RendererPageReplacementFailureDisposition::DocumentPreserved
    );
    assert_eq!(
        testing
            .renderer_page_view_async()
            .await
            .unwrap()
            .vm_creation_id,
        before.vm_creation_id
    );
    assert_eq!(
        runtime
            .document_isolate_accounting_for_diagnostics()
            .reserved,
        0
    );
    assert!(
        serialize_html_for_renderer_page(&page)
            .await
            .contains("original")
    );
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_replacement_cannot_adopt_a_superseded_commit_reply() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/replacement/initial").unwrap(),
        "<p>original</p>",
    )
    .await;
    let first_body = completed_raw_body_for_replacement_test(b"<p>first</p>").await;
    let prepared = prepare_live_response_for_test(
        &runtime,
        &page,
        &loader,
        url::Url::parse("https://example.test/replacement/first").unwrap(),
        "text/html",
        first_body,
    )
    .await;
    let permit = prepared.issue_commit_permit();
    let first = prepared.commit_page_replacement(permit).await.unwrap();
    let second_body = completed_raw_body_for_replacement_test(b"<p>second</p>").await;
    let prepared = prepare_live_response_for_test(
        &runtime,
        &page,
        &loader,
        url::Url::parse("https://example.test/replacement/second").unwrap(),
        "text/html",
        second_body,
    )
    .await;
    let permit = prepared.issue_commit_permit();
    let second = prepared.commit_page_replacement(permit).await.unwrap();
    let error = page.adopt_document_replacement(first).err().unwrap();
    assert!(error.to_string().contains("superseded"));
    page.adopt_document_replacement(second).unwrap();
    page.take_committed_document_post_response_continuation()
        .unwrap()
        .release();
    assert!(
        serialize_html_for_renderer_page(&page)
            .await
            .contains("second")
    );
    page.close_async().await.unwrap();
}

#[tokio::test]
async fn live_page_replacement_is_enqueued_before_the_owned_wait_is_polled() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/replacement/before-admission").unwrap(),
        "<p>original</p>",
    )
    .await;
    let body = completed_raw_body_for_replacement_test(b"<p>admitted</p>").await;
    let prepared = prepare_live_response_for_test(
        &runtime,
        &page,
        &loader,
        url::Url::parse("https://example.test/replacement/admitted").unwrap(),
        "text/html",
        body,
    )
    .await;
    let (entered, release) = runtime.install_owner_command_dispatch_gate_for_testing();
    let permit = prepared.issue_commit_permit();
    let pending = prepared
        .start_commit_page_replacement(permit, None)
        .unwrap();
    // No task has polled pending.wait(). A renderer-side signal proves the
    // commit was already enqueued by synchronous protocol admission.
    tokio::task::spawn_blocking(move || entered.recv_timeout(Duration::from_secs(5)))
        .await
        .unwrap()
        .expect("renderer must receive the commit before its reply wait is polled");
    release.send(()).unwrap();
    page.adopt_document_replacement(pending.wait().await.unwrap())
        .unwrap();
    page.take_committed_document_post_response_continuation()
        .unwrap()
        .release();
    assert!(
        serialize_html_for_renderer_page(&page)
            .await
            .contains("admitted")
    );
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn live_page_replacement_stage_reply_drains_large_body_and_finishes_scripts() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/replacement/before-stage").unwrap(),
        "<p>old</p>",
    )
    .await;
    let original_page_id = page.page_id();
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, body) = ExternalRawDocumentBodyStream::channel(completion_rx);
    let prepared = prepare_live_response_with_boundary_for_test(
        &runtime,
        &page,
        &loader,
        url::Url::parse("https://example.test/replacement/large-stage").unwrap(),
        "text/html",
        body,
        RendererReplyBoundary::Stage,
    )
    .await;
    let producer = tokio::spawn(async move {
        body_tx
            .send(b"<!doctype html><title>large replacement</title><pre>".to_vec())
            .await
            .unwrap();
        for _ in 0..20 {
            body_tx.send(vec![b'x'; 64 * 1024]).await.unwrap();
        }
        body_tx
            .send(b"</pre><script>window.lastScriptRan = true</script>".to_vec())
            .await
            .unwrap();
        drop(body_tx);
        completion_tx.send(Ok(())).unwrap();
    });
    let permit = prepared.issue_commit_permit();
    let replacement = tokio::time::timeout(
        Duration::from_secs(10),
        prepared.commit_page_replacement(permit),
    )
    .await
    .unwrap()
    .unwrap();
    let (state, _, artifacts) = page.adopt_document_replacement(replacement).unwrap();
    assert_eq!(page.page_id(), original_page_id);
    assert_eq!(state.document_title(), "large replacement");
    assert!(artifacts.lifecycle_snapshot.load.is_some());
    assert!(
        page.take_committed_document_post_response_continuation()
            .is_none()
    );
    let (reply, _) = page.run_async_command(RendererPageCommand::EvaluateExpression {
        expression: "JSON.stringify([lastScriptRan, document.querySelector('pre').textContent.length, document.readyState])".into(),
        await_promise: false,
    }).await.unwrap();
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("[true,1310720,\"complete\"]"))
    );
    producer.await.unwrap();
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sniffed_plain_navigation_replays_every_byte_without_executing_late_markup() {
    let runtime = JsRuntime::initialize();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let source = format!(
        "ordinary text {}<script>globalThis.sneaked=true</script>",
        "a".repeat(1600)
    );
    let prepared = prepare_test_external_raw_document_with_content_type(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/mime/plain").unwrap(),
        "",
        ExternalRawDocumentBodyStream::from_bytes(source.as_bytes().to_vec()),
    )
    .await;
    let permit = prepared.issue_commit_permit();
    let (mut page, state, _, _, download) = prepared.commit(permit).await.unwrap();
    assert!(download.is_none());
    assert_eq!(state.document_content_type, "text/plain");
    assert_eq!(
        state.headers,
        vec![("content-type".to_owned(), Vec::<u8>::new())]
    );
    let expression = format!(
        "JSON.stringify([document.contentType,typeof sneaked,document.body.textContent==={}])",
        serde_json::to_string(&source).unwrap(),
    );
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression,
            await_promise: false,
        })
        .await
        .unwrap();
    assert_eq!(
        renderer_json_value(reply),
        Some(serde_json::json!("[\"text/plain\",\"undefined\",true]"))
    );
    page.close_async().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn undecided_navigation_mime_keeps_the_old_document_live_on_cancel_and_failure() {
    for fail in [false, true] {
        let runtime = JsRuntime::initialize();
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let mut page = create_test_html_page(
            &runtime, &loader,
            url::Url::parse("https://example.test/mime/original").unwrap(),
            "<!doctype html><p>original</p><script>globalThis.retained=17;globalThis.oldCounter=0</script>",
        ).await;
        let testing = RendererPageTestingHandle::new_for_testing(&page);
        let before = testing.renderer_page_view_async().await.unwrap();
        let accounting = runtime.document_isolate_accounting_for_diagnostics();
        let (completion_tx, completion_rx) = oneshot::channel();
        let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
        body_tx.send(b"\x89PNG\r\n\x1a".to_vec()).await.unwrap();
        let target = page.document_replacement_target(moli_fetch::FetchCancelHandle::new());
        let url = url::Url::parse("https://example.test/mime/undecided").unwrap();
        let mut prepare = Box::pin(runtime.prepare_streaming_raw_document_from_external_body(
            target,
            url.clone(),
            url,
            None,
            false,
            0,
            Vec::new(),
            200,
            Vec::new(),
            &loader,
            crate::RendererWebStorageHandles::ephemeral(),
            raw_body,
            false,
            PageVmInitStage::Load,
            RendererReplyBoundary::DocumentCommit,
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
            RendererNavigationReplyPolicy::ReturnWithPendingNavigation,
            None,
            None,
            crate::RendererDocumentOptions::default(),
        ));
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                tokio::select! {
                    _ = &mut prepare => panic!("an incomplete PNG signature must not prepare a Document"),
                    _ = tokio::task::yield_now() => {},
                }
                if body_tx.capacity() == body_tx.max_capacity() {
                    break;
                }
            }
        }).await.unwrap();
        let (reply, _) = page.run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "JSON.stringify([retained, document.querySelector('p').textContent, ++oldCounter])".to_owned(),
            await_promise: false,
        }).await.unwrap();
        assert_eq!(
            renderer_json_value(reply),
            Some(serde_json::json!("[17,\"original\",1]"))
        );
        assert_eq!(
            runtime.document_isolate_accounting_for_diagnostics(),
            accounting
        );
        if fail {
            drop(body_tx);
            completion_tx
                .send(Err(anyhow::anyhow!("sniff transport failed")))
                .unwrap();
            let error = prepare
                .await
                .err()
                .expect("failed sniff must reject preparation");
            assert!(
                error.to_string().contains("sniff transport failed"),
                "{error:#}"
            );
        } else {
            drop(prepare);
            assert!(
                body_tx.is_closed(),
                "cancelled sniff must release the producer"
            );
            assert!(completion_tx.send(Ok(())).is_err());
        }
        let after = testing.renderer_page_view_async().await.unwrap();
        assert_eq!(after.vm_creation_id, before.vm_creation_id);
        assert_eq!(
            runtime.document_isolate_accounting_for_diagnostics(),
            accounting
        );
        let (reply, _) = page
            .run_async_command(RendererPageCommand::EvaluateExpression {
                expression: "String(++oldCounter)".to_owned(),
                await_promise: false,
            })
            .await
            .unwrap();
        assert_eq!(renderer_json_value(reply), Some(serde_json::json!("2")));
        page.close_async().await.unwrap();
    }
}
