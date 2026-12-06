use std::io;

use crate::conn::BrowserContext;

use super::*;

#[tokio::test]
async fn acknowledges_blocked_download_settings_without_applying_them() {
    let mut fetch = moli_fetch::FetchConfig::default();
    fetch.set_local_file_policy(moli_fetch::LocalFilePolicy::BlockHostFileAccess);
    let mut conn = CdpConnection::new_with_fetch_config(fetch);
    let mut context = BrowserContext::new("DownloadContext".into());
    context.set_active_target_id("DownloadPage");
    conn.install_browser_context_fixture_for_test(context);
    let mut ctx = crate::testing::TestContext::from_conn(conn);

    for (id, method, context) in [
        (1, "Browser.setDownloadBehavior", None),
        (2, "Page.setDownloadBehavior", Some("DownloadContext")),
    ] {
        ctx.process_async(json!({
            "id": id,
            "method": method,
            "params": {
                "behavior": "allowAndName",
                "downloadPath": "/tmp/client-downloads",
                "eventsEnabled": true
            }
        }))
        .await;
        ctx.expect_result(id, json!({}), None);
        ctx.with_fixture(move |conn| {
            assert_eq!(
                conn.download_behavior
                    .effective_for_browser_context(context),
                crate::conn::BrowserDownloadBehaviorSettings::default()
            );
        });
    }

    ctx.with_fixture(|conn| {
        let command = DevToolsSetDownloadBehaviorCommand {
            context: crate::automation::AutomationContext {
                protocol: FrontendProtocol::WebDriverBidi,
                session_id: None,
                target_id: None,
                browser_context_id: None,
            },
            behavior: Some(crate::automation::DevToolsDownloadBehaviorSetting {
                behavior: "allow".into(),
                download_path: Some("/tmp/client-downloads".into()),
                events_enabled: true,
            }),
            user_contexts: None,
        };
        assert!(matches!(
            execute_devtools_set_download_behavior(conn, command),
            Ok(AutomationResult::Empty)
        ));
        assert_eq!(
            conn.download_behavior.effective_for_browser_context(None),
            crate::conn::BrowserDownloadBehaviorSettings::default()
        );
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_version_ignores_runtime_identity_changes() {
    use crate::testing::TestContext;

    let mut fetch = moli_fetch::FetchConfig::default();
    fetch.set_user_agent("BrowserStartup/1.0");
    let mut conn = CdpConnection::new_with_fetch_config(fetch);
    // This API can change even the base identity before a Context exists.
    // Browser version reporting must retain the original launch identity.
    conn.set_user_agent_override_async("RuntimeDefault/2.0")
        .await;
    assert_eq!(conn.user_agent(), "RuntimeDefault/2.0");
    let mut ctx = TestContext::from_conn(conn);
    ctx.process_async(json!({"id": 1, "method": "Browser.getVersion"}))
        .await;
    let browser = ctx.take_response_by_id(1)["result"].clone();
    assert_eq!(browser["userAgent"], "BrowserStartup/1.0");

    ctx.with_fixture(|conn| {
        conn.set_global_browser_identity_override_from_user_agent(Some(
            "RuntimeGlobal/3.0".to_owned(),
        ));
        assert_eq!(conn.user_agent(), "RuntimeGlobal/3.0");
    });
    ctx.process_async(json!({"id": 2, "method": "Browser.getVersion"}))
        .await;
    assert_eq!(ctx.take_response_by_id(2)["result"], browser);

    ctx.with_fixture(|conn| {
        let fallback = conn.base_browser_identity().clone();
        let mut first = BrowserContext::new_with_page_for_test("Context-A", "Page-A");
        first.set_default_user_agent_override(Some("ContextA/4.0".to_owned()), &fallback);
        conn.install_browser_context_fixture_for_test(first);
        let mut second = BrowserContext::new_with_page_for_test("Context-B", "Page-B");
        second.set_default_user_agent_override(Some("ContextB/5.0".to_owned()), &fallback);
        conn.push_inactive_browser_context_fixture_for_test(second);
    });
    for (index, (context, user_agent)) in [
        ("Context-A", "ContextA/4.0"),
        ("Context-B", "ContextB/5.0"),
        ("Context-A", "ContextA/4.0"),
    ]
    .into_iter()
    .enumerate()
    {
        ctx.with_fixture(|conn| {
            assert!(conn.activate_browser_context_by_id(context));
            assert_eq!(conn.user_agent(), user_agent);
        });
        let id = 3 + index as u64;
        ctx.process_async(json!({"id": id, "method": "Browser.getVersion"}))
            .await;
        assert_eq!(ctx.take_response_by_id(id)["result"], browser);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn permission_projection_retains_live_owner_error_source() {
    let mut conn = CdpConnection::new();
    let mut context = BrowserContext::new("permission-error-context".to_owned());
    context.set_active_target_id("permission-error-target");
    conn.install_browser_context_fixture_for_test(context);
    let page = conn
        .load_page_via_runtime_async("about:blank")
        .await
        .unwrap();
    conn.browser_context
        .as_mut()
        .unwrap()
        .active_page_target_mut()
        .runtime_slot
        .set_loaded_page_for_test(page);
    let page = conn
        .browser_context
        .as_ref()
        .unwrap()
        .active_page_target()
        .loaded_page()
        .unwrap();
    let host = conn
        .browser_context
        .as_ref()
        .unwrap()
        .active_page_target()
        .host_identity();
    let target = PendingBrowserPageTarget {
        host,
        target: crate::conn::PageTargetIdentity::new(
            "permission-error-context",
            "permission-error-target",
        ),
        page_id: page.page_id(),
        attachment_id: page.renderer_agent_attachment_id(),
    };

    let error = finish_pending_permission_override_command(
        &mut conn,
        CompletedBrowserPageCommand {
            target,
            completed: Err(io::Error::from(io::ErrorKind::BrokenPipe).into()),
        },
    )
    .unwrap_err();
    assert_eq!(
        error.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::BrokenPipe
    );
}

#[tokio::test]
async fn download_task_retains_join_error() {
    let pending = PendingBrowserCommandDispatch {
        command_id: Some(1),
        response_session_id: None,
        kind: PendingBrowserCommandKind::OpenDownloadAsStream {
            pending: tokio::spawn(async { panic!("download task failed") }),
        },
    };
    let CompletedBrowserCommandKind::OpenDownloadAsStream { completed } = pending.wait().await.kind
    else {
        panic!("expected download completion");
    };
    assert!(
        completed
            .unwrap_err()
            .downcast_ref::<tokio::task::JoinError>()
            .unwrap()
            .is_panic()
    );
}

#[tokio::test]
async fn browser_permission_update_survives_page_detach_and_reply_loss() {
    use crate::conn::{CdpCommandTaskStep, CommandDispatchContext, ParsedCdpCommand};
    use crate::testing::TestContext;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route(
                "/",
                axum::routing::get(|| async {
                    axum::response::Html("<main>permission policy</main>")
                }),
            ),
        )
        .await
        .unwrap();
    });
    for keep_reply in [true, false] {
        let mut ctx = TestContext::new();
        ctx.process_async(json!({"id": 69, "method": "Target.createBrowserContext"}))
            .await;
        let context_id = ctx.take_response_by_id(69)["result"]["browserContextId"].clone();
        assert!(context_id.is_string(), "{context_id}");
        ctx.process_async(
            json!({"id": 70, "method": "Target.createTarget", "params": {
                "browserContextId": context_id, "url": origin,
            }}),
        )
        .await;
        let target_id = ctx.take_response_by_id(70)["result"]["targetId"].clone();
        assert!(target_id.is_string(), "{target_id}");
        ctx.process_async(
            json!({"id": 71, "method": "Target.attachToTarget", "params": {
                "targetId": target_id, "flatten": true,
            }}),
        )
        .await;
        let page_session = ctx.take_response_by_id(71)["result"]["sessionId"]
            .as_str()
            .unwrap()
            .to_owned();
        let (entered, waiting) = tokio::sync::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (gate, guard) = ctx.with_fixture(|conn| {
            conn.loaded_page_mut_for_protocol_access(Some(&page_session))
                .unwrap()
                .start_cdp_call(
                    72,
                    None,
                    moli_core::RendererNativeOperation::then(
                        moli_core::RendererPageCommand::ChildFrameTreeSnapshot,
                        move |_| {
                            let _ = entered.send(());
                            let _ = held.recv();
                            moli_core::RendererNativeOperationStep::Complete(
                                moli_core::RendererNativeProtocolResponse::success(json!({})),
                            )
                        },
                    ),
                )
                .unwrap()
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
            .await
            .unwrap()
            .unwrap();

        let update = ParsedCdpCommand::from_serializable(
            json!({"id": 73, "method": "Browser.setPermission", "params": {
                "permission": {"name": "geolocation"}, "setting": "granted", "origin": origin,
                "browserContextId": context_id,
            }}),
        )
        .unwrap();
        let mut update_context = CommandDispatchContext::default();
        let update = ctx.with_fixture(|conn| {
            let step =
                conn.start_parsed_command_dispatch_with_context(&update, &mut update_context);
            assert_eq!(conn.permission_overrides.len(), 1);
            step
        });
        assert!(matches!(update, CdpCommandTaskStep::Pending(_)));
        let update = keep_reply.then_some(update);

        let detach = ParsedCdpCommand::from_serializable(
            json!({"id": 74, "method": "Target.detachFromTarget", "params": {
                "sessionId": page_session,
            }}),
        )
        .unwrap();
        let mut detach_context = CommandDispatchContext::default();
        let detach = ctx.with_fixture(|conn| {
            conn.start_parsed_command_dispatch_with_context(&detach, &mut detach_context)
        });
        assert!(ctx.with_fixture(|conn| !conn.has_attached_devtools_session(&page_session)));
        drop(release);
        gate.wait().await.unwrap();
        drop(guard);
        let (messages, events) = ctx
            .complete_command_task_step_with_context_for_test(detach, &mut detach_context)
            .await;
        assert!(
            messages.contains(&json!({"id": 74, "result": {}})),
            "{messages:?}"
        );
        ctx.route_direct_command_output_for_test(Vec::new(), events)
            .await;
        if let Some(update) = update {
            let (messages, events) = ctx
                .complete_command_task_step_with_context_for_test(update, &mut update_context)
                .await;
            assert!(
                messages.contains(&json!({"id": 73, "result": {}})),
                "{messages:?}"
            );
            ctx.route_direct_command_output_for_test(Vec::new(), events)
                .await;
        }
        ctx.process_async(
            json!({"id": 75, "method": "Target.attachToTarget", "params": {
                "targetId": target_id, "flatten": true,
            }}),
        )
        .await;
        let observer = ctx.take_response_by_id(75)["result"]["sessionId"].clone();
        ctx.process_and_wait_for_response_async(json!({"id": 76, "sessionId": observer, "method": "Runtime.evaluate", "params": {
            "expression": "navigator.permissions.query({name:'geolocation'}).then(status => ({state: status.state, origin: location.origin}))",
            "awaitPromise": true, "returnByValue": true,
        }})).await;
        assert_eq!(
            ctx.take_response_by_id(76)["result"]["result"]["value"],
            json!({"state": "granted", "origin": origin}),
            "keep_reply={keep_reply}"
        );
    }
    server.abort();
}
