use super::*;
use crate::conn::{
    BackgroundNavigationClaimError, DocumentNavigationToken, NavigationLoadOutcome,
    NavigationNetworkError, NavigationNetworkErrorKind, NavigationRequestLoadPolicy,
};
use moli_core::page::{SubresourceAuthCredentials, SubresourceAuthScheme, SubresourceAuthTarget};

const OFFLINE_ERROR_TEXT: &str = "net::ERR_INTERNET_DISCONNECTED";

#[tokio::test]
async fn stale_navigation_failure_cleanup_cannot_clear_a_successor_with_the_same_loader() {
    let (mut ctx, initial, state) = navigation_fixture();
    ctx.with_fixture(|conn| {
        conn.finish_renderer_document_navigation(&state.target_owner, &initial)
            .unwrap()
    });
    ctx.with_fixture(|conn| {
        conn.clear_pending_document_navigation_for_owner_if_loader_matches(
            &state.protocol_scope(),
            &initial.loader_id,
        )
    });
    ctx.install_navigation_fixture_for_session_owner("about:blank", Some("SID-1"))
        .await;
    let old = ctx.with_fixture(|conn| {
        conn.start_document_navigation_for_owner(&state.protocol_scope(), state.loader_id.clone())
            .unwrap()
    });
    let successor = ctx.with_fixture(|conn| {
        conn.start_document_navigation_for_owner(&state.protocol_scope(), state.loader_id.clone())
            .unwrap()
    });
    let current_page = ctx.with_fixture(|conn| {
        conn.renderer_page_residence_identity_for_owner(&state.protocol_scope())
    });
    let failure = ctx.with_fixture(|conn| {
        crate::domains::network::materialize_navigation_failure_preserving_committed_document(
            conn,
            &state,
            "old failure".to_owned(),
        )
    });
    let crate::domains::network::MaterializedNavigationLoadOutcome::Failed(failure) = failure
    else {
        unreachable!()
    };
    let owner = state.protocol_scope();
    let mut output = crate::domains::command_output::CommandOutputBuffer::default();
    let cleanup = ctx.with_fixture(|conn| {
        crate::domains::page::prepare_failed_navigation_cleanup(
            conn,
            &mut output,
            old,
            state,
            failure,
        )
    });
    cleanup
        .wait_using(&mut crate::conn::ProtocolWorkflowDriver::new(ctx.handle()))
        .await
        .unwrap();
    ctx.with_fixture(|conn| {
        assert!({ conn.accepts_pending_document_navigation_for_owner(&owner, &successor) })
    });
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.renderer_page_residence_identity_for_owner(&owner),
            current_page
        )
    });
}

#[tokio::test]
async fn failed_navigation_cleanup_requires_current_request_and_exact_page() {
    let (mut ctx, initial, navigation) = navigation_fixture();
    ctx.with_fixture(|conn| {
        conn.finish_renderer_document_navigation(&navigation.target_owner, &initial)
            .unwrap()
    });
    ctx.with_fixture(|conn| {
        conn.clear_pending_document_navigation_for_owner_if_loader_matches(
            &navigation.protocol_scope(),
            &initial.loader_id,
        )
    });
    ctx.install_navigation_fixture_for_session_owner("about:blank", Some("SID-1"))
        .await;
    let expected = crate::conn::StablePageNavigationCommitTarget {
        target_page: ctx.with_fixture(|conn| {
            conn.target_page_residence_identity_for_owner(&navigation.protocol_scope())
                .unwrap()
        }),
        renderer_page: ctx.with_fixture(|conn| {
            conn.renderer_page_residence_identity_for_owner(&navigation.protocol_scope())
                .unwrap()
        }),
    };
    let old = ctx.with_fixture(|conn| {
        conn.start_document_navigation_for_owner(&navigation.protocol_scope(), "same-loader".into())
            .unwrap()
    });
    let current = ctx.with_fixture(|conn| {
        conn.start_document_navigation_for_owner(&navigation.protocol_scope(), "same-loader".into())
            .unwrap()
    });
    assert_ne!(old, current);
    ctx.with_fixture(|conn| {
        assert!(
            conn.take_loaded_page_after_failed_navigation_for_target(
                &navigation.target_owner,
                &old,
                Some(&expected),
            )
            .is_none(),
            "an old request cannot discard B even when both use the same Page and loader"
        )
    });

    let mut stale_page = expected.clone();
    stale_page.target_page = crate::conn::TargetPageResidenceIdentity::new(
        "other-context".into(),
        Some("TID-1".into()),
        expected.target_page.page_attachment_id(),
    );
    ctx.with_fixture(|conn| {
        assert!({
            conn.take_loaded_page_after_failed_navigation_for_target(
                &navigation.target_owner,
                &current,
                Some(&stale_page),
            )
            .is_none()
        })
    });
    for renderer_page in [
        crate::conn::RendererPageResidenceIdentity::new(
            moli_core::RendererOwnerLocalHostId::new_for_testing(u64::MAX),
            expected.renderer_page.page_id(),
        ),
        crate::conn::RendererPageResidenceIdentity::new(
            expected.renderer_page.owner_local_host_id(),
            moli_core::PageId::new_for_testing(u64::MAX),
        ),
    ] {
        let stale_renderer = crate::conn::StablePageNavigationCommitTarget {
            renderer_page,
            ..expected.clone()
        };
        ctx.with_fixture(|conn| {
            assert!({
                conn.take_loaded_page_after_failed_navigation_for_target(
                    &navigation.target_owner,
                    &current,
                    Some(&stale_renderer),
                )
                .is_none()
            })
        });
    }
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.renderer_page_residence_identity_for_owner(&navigation.protocol_scope()),
            Some(expected.renderer_page)
        )
    });
    ctx.with_fixture(|conn| {
        assert!({ conn.accepts_pending_document_navigation(&navigation.target_owner, &current) })
    });

    let failed_page = ctx.with_fixture(|conn| {
        conn.take_loaded_page_after_failed_navigation_for_target(
            &navigation.target_owner,
            &current,
            Some(&expected),
        )
        .expect("the exact failing request must still discard its unavailable Page")
    });
    ctx.with_fixture(|conn| {
        assert!({
            conn.renderer_page_residence_identity_for_owner(&navigation.protocol_scope())
                .is_none()
        })
    });
    ctx.with_fixture(|conn| {
        assert!(!{ conn.accepts_pending_document_navigation(&navigation.target_owner, &current) })
    });
    failed_page.close_async().await.unwrap();
}

#[tokio::test]
async fn prepared_navigation_request_freezes_policy_and_cancels_before_headers_on_replacement() {
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (requested_tx, requested_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 4096];
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let size = stream.read(&mut bytes).await.unwrap();
            assert!(size > 0);
            request.extend_from_slice(&bytes[..size]);
        }
        let request = String::from_utf8_lossy(&request);
        assert!(
            request
                .lines()
                .any(|line| line.eq_ignore_ascii_case("X-Snapshot: before")),
            "{request}"
        );
        requested_tx.send(()).unwrap();
        // No headers are ever sent; EOF proves cancellation reached transport.
        while stream.read(&mut bytes).await.unwrap_or(0) != 0 {}
    });
    let (mut ctx, token, mut navigation) = navigation_fixture();
    navigation.requested_url = Url::parse(&format!("http://{address}/held")).unwrap();
    ctx.process_async(json!({"id": 9, "sessionId": "SID-1", "method": "Network.enable"}))
        .await;
    ctx.expect_result(9, json!({}), Some("SID-1"));
    ctx.process_async(json!({"id": 10, "sessionId": "SID-1", "method": "Network.setExtraHTTPHeaders", "params": {"headers": {"X-Snapshot": "before"}}})).await;
    ctx.expect_result(10, json!({}), Some("SID-1"));
    let job = ctx.with_fixture(|conn| {
        conn.prepare_navigation_request(&token, &navigation, None)
            .unwrap()
    });
    ctx.process_async(json!({"id": 11, "sessionId": "SID-1", "method": "Network.setExtraHTTPHeaders", "params": {"headers": {"X-Snapshot": "after"}}})).await;
    ctx.expect_result(11, json!({}), Some("SID-1"));
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let (result, ()) = tokio::join!(job.fetch_raw_stream(), async {
            requested_rx.await.unwrap();
            ctx.with_fixture(|conn| {
                conn.start_document_navigation_for_owner(
                    &navigation.protocol_scope(),
                    "replacement".into(),
                )
                .unwrap()
            });
        });
        let error = result.expect_err("replacing A must cancel its header wait");
        assert!(moli_fetch::is_fetch_cancelled(&error), "{error:#}");
        server.await.unwrap();
    })
    .await;
    result.expect("replacement must release the owned transport without headers");
}

#[tokio::test]
async fn dropping_prepared_navigation_header_wait_cancels_its_transport() {
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (requested_tx, requested_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 4096];
        assert!(stream.read(&mut bytes).await.unwrap() > 0);
        requested_tx.send(()).unwrap();
        while stream.read(&mut bytes).await.unwrap_or(0) != 0 {}
    });
    let (ctx, token, mut navigation) = navigation_fixture();
    navigation.requested_url = Url::parse(&format!("http://{address}/held")).unwrap();
    let job = ctx.with_fixture(|conn| {
        conn.prepare_navigation_request(&token, &navigation, None)
            .unwrap()
    });
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let mut wait = Box::pin(job.fetch_raw_stream());
        tokio::select! {
            result = &mut wait => panic!("headers must stay held: {result:?}"),
            requested = requested_rx => requested.unwrap(),
        }
        drop(wait);
        server.await.unwrap();
    })
    .await
    .expect("dropping the wait must disconnect transport while the owner is still alive");
    ctx.with_fixture(|conn| {
        assert!({ conn.accepts_pending_document_navigation(&navigation.target_owner, &token) })
    });
}

#[tokio::test]
async fn cancelled_background_transport_does_not_prepare_a_network_error_document() {
    use tokio::io::AsyncReadExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (request_tx, request_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buffer = [0; 4096];
        assert!(stream.read(&mut buffer).await.unwrap() > 0);
        request_tx.send(()).unwrap();
        // Hold response metadata until cancellation disconnects the transport.
        while stream.read(&mut buffer).await.unwrap_or(0) != 0 {}
    });

    let (ctx, token, mut navigation) = navigation_fixture();
    navigation.requested_url = Url::parse(&format!("http://{address}/pending-head")).unwrap();
    let cancellation = ctx.with_fixture(|conn| {
        conn.document_navigation_cancellation_handle(&token)
            .unwrap()
    });
    let job = ctx.with_fixture(|conn| {
        conn.background_navigation_load_job_for_navigation(
            &token,
            &navigation,
            Default::default(),
            None,
        )
        .unwrap()
    });
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let (result, ()) = tokio::join!(job.run(None), async {
            request_rx.await.unwrap();
            cancellation.cancel();
        });
        result
    })
    .await;
    server.abort();
    let (result, _) = result.expect("cancellation must release the pending transport");
    let error = result.expect_err("cancellation must not prepare a browser-owned error page");
    assert!(
        error
            .downcast_ref::<moli_fetch::NetworkFetchFailureContext>()
            .is_some()
    );
    assert!(moli_fetch::is_fetch_cancelled(&error));
    let outcome = ctx.with_fixture(|conn| {
        crate::domains::network::materialize_navigation_load_result(
            conn,
            &navigation,
            Err(error.context("background navigation")),
        )
    });
    let MaterializedNavigationLoadOutcome::Failed(failure) = outcome else {
        panic!("cancelled transport must remain a failure, not a replacement document");
    };
    assert_eq!(
        failure.document_policy,
        FailedNavigationDocumentPolicy::PreserveCommittedDocument
    );
}

#[tokio::test]
async fn context_wrapped_cancellation_preserves_the_committed_page_and_releases_navigation() {
    let (mut ctx, fixture_token, navigation) = navigation_fixture();
    // This fixture starts an uncommitted request; retire it before installing
    // the old document so it cannot keep the channel suspended during the test.
    ctx.with_fixture(|conn| {
        conn.finish_renderer_document_navigation(&navigation.target_owner, &fixture_token)
            .unwrap()
    });
    ctx.with_fixture(|conn| {
        conn.clear_pending_document_navigation_for_owner_if_loader_matches(
            &navigation.protocol_scope(),
            &fixture_token.loader_id,
        )
    });
    ctx.install_navigation_fixture_for_session_owner("about:blank", Some("SID-1"))
        .await;
    let old_page = ctx.with_fixture(|conn| {
        conn.runtime_session_owner_slot(Some("SID-1"))
            .unwrap()
            .loaded_page()
            .unwrap()
            .page_id()
    });

    for error in [
        anyhow::Error::new(moli_fetch::FetchCancelled),
        anyhow::Error::new(crate::automation::DevToolsRequestFailure::Aborted),
    ] {
        let token = ctx.with_fixture(|conn| {
            conn.start_document_navigation_for_owner(
                &navigation.protocol_scope(),
                navigation.loader_id.clone(),
            )
            .unwrap()
        });
        let error = error
            .context("failed to prepare page")
            .context("failed to continue intercepted navigation");
        let expected_text = format!("{error:#}");
        let materialized = ctx.with_fixture(|conn| {
            crate::domains::network::materialize_navigation_load_result(
                conn,
                &navigation,
                Err(error),
            )
        });
        let MaterializedNavigationLoadOutcome::Failed(failure) = &materialized else {
            panic!("cancellation must produce a terminal failure");
        };
        assert_eq!(
            failure.document_policy,
            FailedNavigationDocumentPolicy::PreserveCommittedDocument
        );
        assert_eq!(failure.error_text, expected_text);
        let mut out = Vec::new();
        out.extend(
            ctx.apply_fixture_navigation_completion(
                MaterializedNavigationCompletion::new(token, navigation.clone(), materialized),
                &mut CommandDispatchContext::default(),
            )
            .await,
        );
        ctx.with_fixture(|conn| {
            assert_eq!(
                conn.runtime_session_owner_slot(Some("SID-1"))
                    .unwrap()
                    .loaded_page()
                    .expect("cancel must retain the old page")
                    .page_id(),
                old_page
            )
        });
        ctx.with_fixture(|conn| {
            assert!(!{
                conn.renderer_document_navigation_is_suspended_for_session_owner(Some("SID-1"))
            })
        });
        assert!(
            out.iter()
                .any(|message| message["error"]["message"] == expected_text)
        );
    }
    ctx.process_async(json!({
        "id": 700, "sessionId": "SID-1", "method": "Runtime.evaluate",
        "params": { "expression": "6 * 7" }
    }))
    .await;
    assert_eq!(
        ctx.take_response_by_id(700)["result"]["result"]["value"],
        json!(42)
    );
}

fn failing_streamed_document(
    navigation: &NavigationDispatchState,
) -> crate::conn::DocumentBodySource {
    let (chunks_tx, chunks_rx) = tokio::sync::mpsc::channel(1);
    chunks_tx.try_send(b"partial document".to_vec()).unwrap();
    drop(chunks_tx);
    let (completion_tx, completion_rx) = tokio::sync::oneshot::channel();
    completion_tx
        .send(Err(anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "typed response body failure",
        ))
        .context("response transport failed")))
        .unwrap();
    let response = moli_fetch::StreamingRawResponse::new(
        navigation.requested_url.clone(),
        200,
        Vec::new(),
        None,
        Vec::new(),
        false,
        Vec::new(),
        chunks_rx,
        moli_fetch::FetchCancelHandle::new(),
        completion_rx,
    );
    crate::conn::DocumentBodySource::StreamingRaw {
        disk_pool: None,
        requested_url: navigation.requested_url.clone(),
        request_method: navigation.request_method.clone(),
        request_headers: navigation.request_headers.clone(),
        response,
        network_observation_journal: Default::default(),
        body_progress_source: Default::default(),
    }
}

#[tokio::test]
async fn fetch_body_materialization_preserves_error_type_and_request_identity() {
    let (_ctx, _token, navigation) = navigation_fixture();
    let (reported, body) = failing_streamed_document(&navigation)
        .materialize_body_limited_async(1024)
        .await
        .expect_err("partial transport failure must fail body materialization");
    let crate::conn::DocumentBodySource::Failed { head, error, .. } = body else {
        panic!("a truncated response must retain the failure with its headers");
    };
    assert_eq!(
        error
            .downcast_ref::<std::io::Error>()
            .expect("materialization must preserve the I/O cause")
            .kind(),
        std::io::ErrorKind::UnexpectedEof
    );
    assert!(format!("{error:#}").contains("response transport failed"));
    assert!(format!("{error:#}").contains("failed to read page body from stream"));
    assert_eq!(format!("{reported:#}"), format!("{error:#}"));
    assert_eq!(head.final_url, navigation.requested_url);
    assert_eq!(head.status, 200);
}

#[tokio::test]
async fn fetch_body_stream_read_preserves_error_type_and_paused_transfer() {
    let (_ctx, _token, navigation) = navigation_fixture();
    let body = failing_streamed_document(&navigation);
    let transfer = crate::conn::PausedDocumentTransfer::pending_for_test(
        "fetch-typed-error".to_owned(),
        None,
        navigation,
        None,
        body,
    )
    .open_body_stream("stream-typed-error".to_owned())
    .expect("streamed response should open")
    .transfer;
    let mut transfers = crate::conn::PausedDocumentTransfers::default();
    transfers.register("fetch-typed-error".to_owned(), transfer);
    let crate::conn::PendingFetchResponseBodyStreamReadStart::Pending(read) =
        transfers.start_body_stream_read("stream-typed-error", None, None)
    else {
        panic!("stream read must start");
    };
    let error = transfers
        .finish_body_read(read.wait().await.completed)
        .expect("the request is still registered")
        .result
        .expect_err("partial transport failure must fail the stream read");
    assert_eq!(
        transfers
            .get("fetch-typed-error")
            .unwrap()
            .fetch_request_id(),
        "fetch-typed-error"
    );
    assert_eq!(
        error
            .downcast_ref::<std::io::Error>()
            .expect("stream read must preserve the I/O cause")
            .kind(),
        std::io::ErrorKind::UnexpectedEof
    );
    assert!(format!("{error:#}").contains("response transport failed"));
    assert!(format!("{error:#}").contains("failed to read page body from stream"));
}

pub(super) fn navigation_fixture() -> (
    TestContext,
    DocumentNavigationToken,
    NavigationDispatchState,
) {
    let ctx = TestContext::new();
    let mut browser_context = BrowserContext::new("BID-1".to_owned());
    browser_context.set_active_target_id("TID-1");
    browser_context.attach_active_session("SID-1");
    let token = browser_context
        .start_document_navigation_for_active_target("LID-test".to_owned())
        .expect("fixture navigation should start");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser_context));
    let navigation = NavigationDispatchState {
        load_metadata: None,
        web_mcp_invocation: None,
        navigation_initiator: None,
        initial_document_environment: None,
        auxiliary_document_response: None,
        redirect_chain: Vec::new(),
        redirect_headers: None,
        reply_to: Some(crate::conn::NavigationReplyTarget::new(1, Some("SID-1"))),
        target_owner: crate::conn::PageTargetIdentity::new("BID-1", "TID-1"),
        result_projection: NavigationResultProjection::Cdp(json!({
            "frameId": "TID-1", "loaderId": "LID-test",
        })),
        frame_id: "TID-1".to_owned(),
        request_id: Some("LID-test".to_owned()),
        loader_id: "LID-test".to_owned(),
        request_announced: true,
        announced_redirects: 0,
        requested_url: Url::parse("https://original.example/document").unwrap(),
        request_method: "GET".to_owned(),
        request_body: None,
        request_headers: Vec::new().into(),
        request_load_policy: NavigationRequestLoadPolicy::BrowserInitiated,
        timestamp: 0.0,
        source_document_security: Default::default(),
    };
    (ctx, token, navigation)
}

fn streaming_response_job(
    conn: &mut CdpConnection,
    token: &DocumentNavigationToken,
    navigation: &NavigationDispatchState,
) -> (
    Result<
        crate::conn::runtime_load::PreparedStreamingNavigationResponse,
        BackgroundNavigationClaimError,
    >,
    moli_fetch::FetchCancelHandle,
) {
    let crate::conn::DocumentBodySource::StreamingRaw { response, .. } =
        failing_streamed_document(navigation)
    else {
        unreachable!()
    };
    let cancellation = response.cancellation_handle();
    let job = conn.prepare_streaming_navigation_response(
        token,
        navigation,
        moli_core::network::NavigationMainResource::without_request_observation(response),
        Default::default(),
        None,
        None,
    );
    (job, cancellation)
}

#[tokio::test]
async fn document_navigation_cancellation_requires_the_exact_pending_token() {
    let (mut ctx, _, _) = navigation_fixture();
    ctx.install_navigation_fixture_for_session_owner("about:blank", Some("SID-1"))
        .await;
    let current_cancellation = ctx.with_fixture(|conn| {
        let slot = {
            conn.browser_context
                .as_mut()
                .unwrap()
                .active_page_target_mut()
                .runtime_slot
                .page_slot_mut()
        };
        let first = slot.start_document_navigation("TID-1".to_owned(), "LID-test".to_owned());
        let first_cancellation = slot
            .document_navigation_cancellation_handle(&first)
            .unwrap();
        assert!(!first_cancellation.is_cancelled());
        let current = slot.start_document_navigation("TID-1".to_owned(), "LID-test".to_owned());
        assert!(first_cancellation.is_cancelled());

        for mismatch in [
            first,
            DocumentNavigationToken {
                target_id: "other target".to_owned(),
                ..current.clone()
            },
            DocumentNavigationToken {
                loader_id: "other loader".to_owned(),
                ..current.clone()
            },
        ] {
            assert!(
                slot.document_navigation_cancellation_handle(&mismatch)
                    .is_none()
            );
        }
        let current_cancellation = slot
            .document_navigation_cancellation_handle(&current)
            .unwrap();
        assert!(!current_cancellation.is_cancelled());
        assert!(slot.commit_pending_document_navigation_if_matches(&current));
        assert!(
            slot.document_navigation_cancellation_handle(&current)
                .is_none()
        );
        current_cancellation
    });
    assert!(!current_cancellation.is_cancelled());
}

#[tokio::test]
async fn superseded_streaming_response_cannot_arm_the_current_navigation() {
    let (ctx, stale, navigation) = navigation_fixture();
    // Even reusing the target, loader and URL must not reuse a request's authority.
    let current = ctx.with_fixture(|conn| {
        conn.browser_context
            .as_mut()
            .unwrap()
            .start_document_navigation_for_active_target(navigation.loader_id.clone())
            .unwrap()
    });
    let current_cancellation = ctx.with_fixture(|conn| {
        conn.document_navigation_cancellation_handle(&current)
            .unwrap()
    });
    assert_ne!(stale.request_id, current.request_id);

    let (job, stale_cancellation) =
        ctx.with_fixture(|conn| streaming_response_job(conn, &stale, &navigation));
    assert!(
        matches!(job, Err(BackgroundNavigationClaimError::Stale)),
        "stale responses must not create renderer preparation jobs"
    );
    assert!(stale_cancellation.is_cancelled());
    assert!(!current_cancellation.is_cancelled());
    ctx.with_fixture(|conn| assert!(!conn.has_inflight_background_navigation()));

    let (job, current_response_cancellation) =
        ctx.with_fixture(|conn| streaming_response_job(conn, &current, &navigation));
    assert!(job.is_ok(), "the matching response must still be accepted");
    ctx.with_fixture(|conn| assert!(conn.has_inflight_background_navigation()));

    let (stale_job, stale_cancellation) =
        ctx.with_fixture(|conn| streaming_response_job(conn, &stale, &navigation));
    assert!(matches!(
        stale_job,
        Err(BackgroundNavigationClaimError::Stale)
    ));
    assert!(stale_cancellation.is_cancelled());
    assert!(!current_response_cancellation.is_cancelled());
    ctx.with_fixture(|conn| assert!(conn.has_inflight_background_navigation()));
}

#[tokio::test]
async fn duplicate_streaming_response_does_not_cancel_the_armed_navigation() {
    let (ctx, token, navigation) = navigation_fixture();
    let (first, first_cancellation) =
        ctx.with_fixture(|conn| streaming_response_job(conn, &token, &navigation));
    assert!(first.is_ok());
    let (duplicate, duplicate_cancellation) =
        ctx.with_fixture(|conn| streaming_response_job(conn, &token, &navigation));
    assert!(
        matches!(
            duplicate,
            Err(BackgroundNavigationClaimError::AlreadyClaimed)
        ),
        "an already claimed request must not spawn another job"
    );
    assert!(duplicate_cancellation.is_cancelled());
    assert!(!first_cancellation.is_cancelled());
    ctx.with_fixture(|conn| assert!(conn.has_inflight_background_navigation()));
    ctx.with_fixture(|conn| {
        assert!(matches!(
            conn.background_navigation_load_job_for_navigation(
                &token,
                &navigation,
                Default::default(),
                None,
            ),
            Err(BackgroundNavigationClaimError::AlreadyClaimed)
        ))
    });
    assert!(!first_cancellation.is_cancelled());
}

#[tokio::test]
async fn duplicate_background_jobs_preserve_the_original_renderer_reservation() {
    let (ctx, token, navigation) = navigation_fixture();
    let original_page = crate::conn::RendererPageResidenceIdentity::new(
        moli_core::RendererOwnerLocalHostId::new_for_testing(41),
        moli_core::PageId::new_for_testing(17),
    );
    let cancellation = ctx.with_fixture(|conn| {
        let slot = conn.runtime_session_owner_slot_mut(Some("SID-1")).unwrap();
        let cancellation = slot
            .claim_background_navigation_completion(&token, None)
            .unwrap();
        assert!(
            slot.page_slot_mut()
                .bind_pending_document_navigation_renderer_page(&token, original_page)
        );
        cancellation
    });

    ctx.with_fixture(|conn| {
        assert!(matches!(
            conn.background_navigation_load_job_for_navigation(
                &token,
                &navigation,
                Default::default(),
                None,
            ),
            Err(BackgroundNavigationClaimError::AlreadyClaimed)
        ))
    });
    let (response, response_cancellation) =
        ctx.with_fixture(|conn| streaming_response_job(conn, &token, &navigation));
    assert!(matches!(
        response,
        Err(BackgroundNavigationClaimError::AlreadyClaimed)
    ));
    assert!(response_cancellation.is_cancelled());
    assert!(!cancellation.is_cancelled());
    ctx.with_fixture(|conn| assert!(conn.has_inflight_background_navigation()));
    ctx.with_fixture(|conn| { assert!(
        conn
            .runtime_session_owner_slot(Some("SID-1"))
            .unwrap()
            .page_slot()
            .routes_renderer_page(original_page),
        "rejecting duplicate work must not reserve a new renderer Page and replace the original binding"
    ) });
}

#[tokio::test]
async fn background_claim_checks_dispatch_identity_and_owner_before_claiming() {
    let (ctx, token, navigation) = navigation_fixture();
    let mut other = BrowserContext::new("BID-other".to_owned());
    other.set_active_target_id("TID-other");
    other.attach_active_session("SID-other");
    other
        .start_document_navigation_for_active_target(token.loader_id.clone())
        .unwrap();
    ctx.with_fixture(|conn| conn.push_inactive_browser_context_fixture_for_test(other));
    let cancellation = ctx.with_fixture(|conn| {
        conn.document_navigation_cancellation_handle(&token)
            .unwrap()
    });
    for mismatch in [
        NavigationDispatchState {
            load_metadata: None,
            web_mcp_invocation: None,
            frame_id: "other frame".into(),
            ..navigation.clone()
        },
        NavigationDispatchState {
            load_metadata: None,
            web_mcp_invocation: None,
            loader_id: "other loader".into(),
            ..navigation.clone()
        },
        NavigationDispatchState {
            load_metadata: None,
            web_mcp_invocation: None,
            target_owner: crate::conn::PageTargetIdentity::new("BID-1", "missing target"),
            ..navigation.clone()
        },
        NavigationDispatchState {
            load_metadata: None,
            web_mcp_invocation: None,
            target_owner: crate::conn::PageTargetIdentity::new("BID-other", "TID-other"),
            ..navigation.clone()
        },
    ] {
        let (response, response_cancellation) =
            ctx.with_fixture(|conn| streaming_response_job(conn, &token, &mismatch));
        assert!(matches!(
            response,
            Err(BackgroundNavigationClaimError::Stale)
        ));
        assert!(response_cancellation.is_cancelled());
        ctx.with_fixture(|conn| {
            assert!(matches!(
                conn.background_navigation_load_job_for_navigation(
                    &token,
                    &mismatch,
                    Default::default(),
                    None,
                ),
                Err(BackgroundNavigationClaimError::Stale)
            ))
        });
        ctx.with_fixture(|conn| assert!(!conn.has_inflight_background_navigation()));
        assert!(!cancellation.is_cancelled());
    }
    let job = ctx.with_fixture(|conn| {
        conn.background_navigation_load_job_for_navigation(
            &token,
            &navigation,
            Default::default(),
            None,
        )
        .expect("rejected claims must leave the matching navigation available")
    });
    ctx.with_fixture(|conn| {
        assert!(conn.has_inflight_background_navigation_for_target(&token.target_id))
    });
    ctx.with_fixture(|conn| {
        assert!(!conn.has_inflight_background_navigation_for_target("TID-other"))
    });
    drop(job);
}

#[tokio::test]
async fn streaming_claim_rejects_committed_and_cleared_requests() {
    for (background, committed) in [(false, false), (false, true), (true, true)] {
        let (ctx, token, navigation) = navigation_fixture();
        let (response, response_cancellation) = ctx.with_fixture(|conn| {
            let slot = {
                conn.runtime_session_owner_slot_mut(Some("SID-1"))
                    .unwrap()
                    .page_slot_mut()
            };
            if background {
                slot.claim_background_navigation_completion(&token, None)
                    .unwrap();
            }
            if committed {
                assert!(slot.commit_pending_document_navigation_if_matches(&token));
            } else {
                slot.clear_document_navigation_state();
            }
            let (response, response_cancellation) =
                streaming_response_job(conn, &token, &navigation);
            (response, response_cancellation)
        });
        assert!(matches!(
            response,
            Err(BackgroundNavigationClaimError::Stale)
        ));
        assert!(response_cancellation.is_cancelled());
        ctx.with_fixture(|conn| assert_eq!(conn.has_inflight_background_navigation(), background));
    }
}

#[tokio::test]
async fn background_claims_are_target_owned_in_inactive_browser_contexts() {
    let (ctx, token, navigation) = navigation_fixture();
    let mut other = BrowserContext::new("BID-other".to_owned());
    other.set_active_target_id("TID-other");
    other.attach_active_session("SID-other");
    let other_token = other
        .start_document_navigation_for_active_target(token.loader_id.clone())
        .unwrap();
    ctx.with_fixture(|conn| conn.push_inactive_browser_context_fixture_for_test(other));
    let other_navigation = NavigationDispatchState {
        load_metadata: None,
        web_mcp_invocation: None,
        reply_to: Some(crate::conn::NavigationReplyTarget::new(
            1,
            Some("SID-other"),
        )),
        target_owner: crate::conn::PageTargetIdentity::new("BID-other", "TID-other"),
        frame_id: other_token.target_id.clone(),
        ..navigation.clone()
    };
    let (other_job, other_cancellation) =
        ctx.with_fixture(|conn| streaming_response_job(conn, &other_token, &other_navigation));
    assert!(other_job.is_ok());
    ctx.with_fixture(|conn| {
        assert!(!conn.has_inflight_background_navigation_for_target(&token.target_id))
    });
    let job = ctx.with_fixture(|conn| {
        conn.background_navigation_load_job_for_navigation(
            &token,
            &navigation,
            Default::default(),
            None,
        )
        .unwrap()
    });
    ctx.with_fixture(|conn| {
        conn.runtime_session_owner_slot_mut(Some("SID-1"))
            .unwrap()
            .page_slot_mut()
            .clear_document_navigation_state()
    });
    assert!(!other_cancellation.is_cancelled());
    ctx.with_fixture(|conn| {
        assert!({ conn.has_inflight_background_navigation_for_target(&other_token.target_id) })
    });
    ctx.with_fixture(|conn| assert!(!conn.settle_background_navigation_completion(&token)));
    ctx.with_fixture(|conn| {
        assert!({ conn.has_inflight_background_navigation_for_target(&other_token.target_id) })
    });
    drop(job);
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_navigation_loaders_preserve_typed_error_causes_through_context() {
    let (mut ctx, token, mut navigation) = navigation_fixture();
    navigation.request_method = "POST".to_owned();
    navigation.request_headers =
        moli_fetch::RequestHeaders::from_bytes(vec![("x-request".to_owned(), vec![0xe9, 0xff])]);
    ctx.process_async(json!({
        "id": 2,
        "method": "Network.emulateNetworkConditions",
        "sessionId": "SID-1",
        "params": {
            "offline": true, "latency": 0,
            "downloadThroughput": -1, "uploadThroughput": -1,
        },
    }))
    .await;
    ctx.expect_result(2, json!({}), Some("SID-1"));

    let method = &navigation.request_method;
    let headers = &navigation.request_headers;
    let document_load = ctx
        .with_fixture(|conn| {
            conn.background_navigation_load_job_for_navigation(
                &token,
                &navigation,
                Default::default(),
                None,
            )
        })
        .expect("offline request should retain its navigation claim");
    let document = document_load
        .run(None)
        .await
        .0
        .expect("the Document loader materializes an offline error page");
    let NavigationLoadOutcome::ResponseCommitReady(document) = document else {
        panic!("offline navigation must retain an error Document commit");
    };
    let permit = document.issue_commit_permit();
    let configuration = ctx.with_fixture(|conn| {
        conn.prepared_document_commit_configuration_for_owner(
            &navigation.protocol_scope(),
            document.final_url(),
        )
        .unwrap()
    });
    let document = document
        .commit(permit, configuration)
        .await
        .expect("offline error Document should commit");
    assert_eq!(document.requested_url, navigation.requested_url);
    assert_eq!(document.request_method, *method);
    assert_eq!(document.request_headers, *headers);
    assert_eq!(document.response_status, 0);
    assert!(document.response_headers.fields.is_empty());
    assert!(document.response_headers.mime.is_none());
    let failure = document
        .document_progress
        .expect_err("offline failure must retain its Document error metadata");
    assert!(failure.pending_response.is_none());
    assert_eq!(failure.unreachable_url(), &navigation.requested_url);
    assert_eq!(failure.error_text(), OFFLINE_ERROR_TEXT);
    let buffered_error = async {
        let request =
            ctx.with_fixture(|conn| conn.prepare_navigation_request(&token, &navigation, None))?;
        request.fetch_buffered().await
    }
    .await
    .expect_err("offline response fetch must fail");
    let streaming_error = async {
        let request =
            ctx.with_fixture(|conn| conn.prepare_navigation_request(&token, &navigation, None))?;
        request.fetch_raw_stream().await
    }
    .await
    .expect_err("offline streaming response fetch must fail");
    let auth_error = async {
        let request = ctx.with_fixture(|conn| {
            conn.prepare_navigation_request(
                &token,
                &navigation,
                Some(SubresourceAuthCredentials {
                    target: SubresourceAuthTarget::Server,
                    scheme: SubresourceAuthScheme::Basic,
                    username: "test-user".to_owned(),
                    password: "test-password".to_owned(),
                }),
            )
        })?;
        request.fetch_buffered().await
    }
    .await
    .expect_err("offline authenticated response fetch must fail");
    let errors = [buffered_error, streaming_error, auth_error];
    for error in errors {
        let error = error
            .context("failed to load document")
            .context("failed to continue intercepted navigation");
        let network_error = error
            .downcast_ref::<NavigationNetworkError>()
            .expect("navigation request identity must survive diagnostic context");
        assert_eq!(
            network_error.kind,
            NavigationNetworkErrorKind::InternetDisconnected
        );
        assert_eq!(network_error.to_string(), OFFLINE_ERROR_TEXT);
        assert_eq!(network_error.unreachable_url, navigation.requested_url);
        assert_eq!(network_error.request_method, *method);
        assert_eq!(network_error.request_headers, *headers);
        assert!(
            error.root_cause().is::<NavigationNetworkError>(),
            "network failure must be the error cause, not a context wrapper: {error:#}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_error_document_uses_typed_failure_request_after_context() {
    let (ctx, token, navigation) = navigation_fixture();
    let unreachable_url = Url::parse("https://overridden.example/unreachable").unwrap();
    let request_headers = vec![("x-request".to_owned(), "overridden-request".to_owned())];
    let error = anyhow::Error::new(NavigationNetworkError {
        kind: NavigationNetworkErrorKind::InternetDisconnected,
        unreachable_url: unreachable_url.clone(),
        request_method: "POST".to_owned(),
        request_headers: request_headers.clone().into(),
    })
    .context("failed to load document")
    .context("failed to continue intercepted navigation");
    let outcome = async {
        ctx.with_fixture(|conn| {
            conn.prepare_navigation_load_error(Some(&token), &navigation, error)
        })?
        .run()
        .await
    }
    .await
    .expect("typed network failure should prepare an error document");
    let NavigationLoadOutcome::ResponseCommitReady(prepared) = outcome else {
        panic!("network failure must prepare an error document commit");
    };
    let permit = prepared.issue_commit_permit();
    let configuration = ctx.with_fixture(|conn| {
        conn.prepared_document_commit_configuration_for_owner(
            &navigation.protocol_scope(),
            prepared.final_url(),
        )
        .unwrap()
    });
    let loaded = prepared
        .commit(permit, configuration)
        .await
        .expect("error document should commit");
    assert_eq!(loaded.requested_url, unreachable_url);
    assert_eq!(loaded.request_method, "POST");
    assert_eq!(loaded.request_headers, request_headers.into());
    let error_page = loaded
        .document_progress
        .expect_err("network error page metadata");
    assert_eq!(error_page.unreachable_url(), &unreachable_url);
    assert_eq!(error_page.error_text(), OFFLINE_ERROR_TEXT);
}

#[tokio::test(flavor = "multi_thread")]
async fn navigation_error_boundary_does_not_classify_display_text_as_network_failure() {
    let (ctx, token, navigation) = navigation_fixture();
    for error in [
        anyhow::anyhow!(OFFLINE_ERROR_TEXT),
        anyhow::anyhow!(OFFLINE_ERROR_TEXT)
            .context("failed to load document")
            .context("failed to continue intercepted navigation"),
    ] {
        let expected_chain = format!("{error:#}");
        let error = async {
            ctx.with_fixture(|conn| {
                conn.prepare_navigation_load_error(Some(&token), &navigation, error)
            })?
            .run()
            .await
        }
        .await
        .expect_err("a matching display string must remain a non-network error");
        assert!(error.downcast_ref::<NavigationNetworkError>().is_none());
        assert_eq!(format!("{error:#}"), expected_chain);
        assert_eq!(error.root_cause().to_string(), OFFLINE_ERROR_TEXT);
    }
}
