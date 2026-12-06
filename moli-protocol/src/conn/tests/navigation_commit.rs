use super::*;
use crate::conn::{
    CapturedBody, CdpCommandTaskStep, CommandOwnerScope, DocumentNavigationToken,
    NavigationLoadOutcome, ResponseCommitReady,
};
use crate::domains::page::BackgroundNavigationCompletion;
use moli_core::RendererDevToolsPageCommand;
use serde_json::Value;
use tokio::sync::mpsc;

struct CommitFixture {
    ctx: TestContext,
    token: DocumentNavigationToken,
    navigation: NavigationDispatchState,
    prepared: ResponseCommitReady,
    completions: mpsc::UnboundedReceiver<BackgroundNavigationCompletion>,
}

async fn commit_fixture(replace_existing: bool) -> CommitFixture {
    prepare_commit_fixture(replace_existing, None).await
}

async fn prepare_commit_fixture(
    replace_existing: bool,
    streamed_html: Option<&str>,
) -> CommitFixture {
    let (mut ctx, mut token, mut navigation) = super::navigation_error::navigation_fixture();
    if replace_existing {
        ctx.with_fixture(|conn| {
            conn.finish_renderer_document_navigation(&navigation.target_owner, &token)
                .unwrap()
        });
        ctx.with_fixture(|conn| {
            conn.clear_pending_document_navigation_for_owner_if_loader_matches(
                &navigation.protocol_scope(),
                &token.loader_id,
            )
        });
        ctx.install_navigation_fixture_for_session_owner("about:blank", Some("SID-1"))
            .await;
        token = ctx.with_fixture(|conn| {
            conn.start_document_navigation_for_owner(
                &navigation.protocol_scope(),
                navigation.loader_id.clone(),
            )
            .unwrap()
        });
    }
    navigation.requested_url = Url::parse("https://example.test/prepared").unwrap();
    let prepared = if let Some(html) = streamed_html {
        let (chunks_tx, chunks_rx) = mpsc::channel(1);
        chunks_tx.try_send(html.as_bytes().to_vec()).unwrap();
        drop(chunks_tx);
        let (completion_tx, completion_rx) = tokio::sync::oneshot::channel();
        completion_tx.send(Ok(())).unwrap();
        let response = moli_fetch::StreamingRawResponse::new(
            navigation.requested_url.clone(),
            200,
            vec![("content-type".into(), b"text/html".to_vec())],
            None,
            Vec::new(),
            false,
            Vec::new(),
            chunks_rx,
            moli_fetch::FetchCancelHandle::new(),
            completion_rx,
        );
        ctx.with_fixture(|conn| {
            conn.prepare_streaming_navigation_response(
                &token,
                &navigation,
                moli_core::network::NavigationMainResource::without_request_observation(response),
                Default::default(),
                None,
                None,
            )
        })
        .unwrap()
        .run()
        .await
        .unwrap()
    } else {
        ctx.with_fixture(|conn| {
            conn.runtime_session_owner_slot_mut_for_owner(&navigation.protocol_scope())
                .unwrap()
                .claim_background_navigation_completion(&token, None)
                .unwrap();
            let head = CdpConnection::synthetic_navigation_head(
                &navigation,
                200,
                vec![("Content-Type".into(), b"text/html".to_vec())],
                None,
            );
            conn.prepare_captured_navigation_response(
                Some(&token),
                &navigation,
                moli_core::network::NavigationMainResource::without_request_observation((
                    head,
                    CapturedBody::from_string("<title>prepared</title><p>first</p>".into()),
                )),
                Default::default(),
                Some(moli_fetch::InterceptedResponseKind::Fulfill),
            )
            .unwrap()
        })
        .run()
        .await
        .unwrap()
    };
    let NavigationLoadOutcome::ResponseCommitReady(prepared) = prepared else {
        panic!("fixture must stop before the renderer commit");
    };
    assert_eq!(prepared.stable_page_target().is_some(), replace_existing);
    let (sender, completions) = mpsc::unbounded_channel();
    ctx.with_fixture(|conn| conn.set_background_navigation_completion_sender(sender));
    CommitFixture {
        ctx,
        token,
        navigation,
        prepared: *prepared,
        completions,
    }
}

async fn independent_command(ctx: &mut TestContext, id: u64) {
    ctx.process_async(json!({"id": id, "method": "Browser.getVersion"}))
        .await;
    assert!(ctx.take_response_by_id(id)["result"]["product"].is_string());
}

#[tokio::test]
async fn beforeunload_reaches_active_document_before_replacement_adoption() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let CommitFixture {
                ctx,
                token,
                navigation,
                prepared,
                ..
            } = commit_fixture(true).await;
            let old_agent = ctx.with_fixture(|conn| {
                conn.loaded_page_mut_for_owner(&navigation.protocol_scope())
                    .unwrap()
                    .renderer_devtools_agent_token()
            });
            let commit = crate::conn::PreparedDocumentCommitState::new();
            let mut driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
            let mut pending_commit =
                Box::pin(commit.commit_using(&mut driver, token, &navigation, prepared));
            assert!(futures_util::poll!(&mut pending_commit).is_pending());

            // A direct owner command runs behind the native commit. Keep the
            // commit future unpolled so protocol cannot yet adopt its new agent.
            let native_barrier = ctx.with_fixture(|conn| {
                conn.loaded_page_mut_for_owner(&navigation.protocol_scope())
                    .unwrap()
                    .start_runtime_realm_inventory()
                    .unwrap()
            });
            let native_barrier =
                tokio::time::timeout(std::time::Duration::from_secs(10), native_barrier.wait())
                    .await
                    .expect("native commit must reach its Page owner")
                    .unwrap();
            assert_eq!(
                native_barrier
                    .into_output()
                    .completion()
                    .page_state()
                    .final_url
                    .as_str(),
                "https://example.test/prepared",
                "the native Document must be installed before cancellation"
            );
            // A newer navigation cancels the old task before its ready native
            // result is adopted. This is the Page.navigate overlap window.
            let successor = ctx.with_fixture(|conn| {
                conn.start_document_navigation_for_owner(
                    &navigation.protocol_scope(),
                    "LID-successor".into(),
                )
                .unwrap()
            });
            drop(pending_commit);
            let beforeunload = ctx.with_fixture(|conn| {
                let page = conn
                    .loaded_page_mut_for_owner(&navigation.protocol_scope())
                    .unwrap();
                assert_eq!(page.renderer_devtools_agent_token(), old_agent);
                assert!(page.renderer_agent_attachment_id().is_some());
                page.start_check_main_document_beforeunload().unwrap()
            });
            let completed = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                beforeunload.wait(),
            )
            .await
            .expect("beforeunload cannot wait on the previous document's retired DevTools agent")
            .unwrap();
            assert_eq!(completed.bool_reply_value(), Some(true));
            ctx.with_fixture(|conn| {
                assert!(conn.accepts_pending_document_navigation_for_owner(
                    &navigation.protocol_scope(),
                    &successor,
                ));
            });
        })
        .await;
}

#[tokio::test]
async fn prepared_network_policy_reaches_native_document_before_commit_publication() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for replace_existing in [false, true] {
                for fetch in [false, true] {
                    let CommitFixture {
                        ctx,
                        token,
                        navigation,
                        prepared,
                        mut completions,
                    } = commit_fixture(replace_existing).await;
                    ctx.with_fixture(|conn| {
                        conn.start_background_prepared_navigation_commit(
                            token,
                            navigation.clone(),
                            prepared,
                        )
                    });
                    // Keep the native result and its output unpublished. The
                    // Document exists, but protocol has not learned its token.
                    let completion = tokio::time::timeout(
                        std::time::Duration::from_secs(10),
                        completions.recv(),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                    let BackgroundNavigationCompletion::PreparedDocument(completion) = completion else {
                        panic!("native commit result expected");
                    };
                    assert!(completion.navigation.is_ok(), "native Document must exist before updating its policy");
                    ctx.with_fixture(|conn| {
                        assert!(conn
                            .runtime_session_owner_slot_for_owner(&navigation.protocol_scope())
                            .unwrap()
                            .page_slot()
                            .prepared_document_output_binding()
                            .is_none());
                    });
                    let pending = ctx.with_fixture(|conn| {
                        if fetch {
                            conn.start_enable_fetch_for_owner(&navigation.protocol_scope(), false, Vec::new())
                        } else {
                            conn.start_set_blocked_url_patterns_for_session_owner(
                                Some("SID-1"),
                                vec!["*/blocked".into()],
                            )
                        }
                    })
                    .unwrap()
                    .unwrap_or_else(|| {
                        panic!("{replace_existing}/{fetch}: policy ACK needs a native update even before commit publication")
                    });
                    // Do not drive the test protocol scheduler while waiting:
                    // processing commit output would hide the routing window.
                    tokio::time::timeout(std::time::Duration::from_secs(10), pending.wait())
                        .await
                        .unwrap()
                        .unwrap()
                        .into_unit_reply()
                        .unwrap();
                    ctx.with_fixture(|conn| {
                        assert!(conn
                            .runtime_session_owner_slot_for_owner(&navigation.protocol_scope())
                            .unwrap()
                            .page_slot()
                            .prepared_document_output_binding()
                            .is_none());
                    });
                    drop(completion);
                }
            }
        })
        .await;
}

async fn project_child_fact_during_handoff(
    handle: &crate::conn::ProtocolStateHandle,
    owner: &CommandOwnerScope,
    source: moli_core::RendererDocumentLifecycleIdentity,
) -> Vec<crate::conn::BackgroundProtocolEvent> {
    use moli_core::page::{ChildFrameAttachmentSnapshot, ChildFrameTreeEventSnapshot};
    use moli_core::{
        RendererOutputCursor, RendererOutputItem, RendererOutputRecord, RendererOwnerAction,
    };
    let mut command = CommandDispatchContext::default();
    let (mut context, _scope) =
        crate::conn::CommandWorkflowContext::take_from(&mut command, None, None);
    let (owner, child) = handle
        .with_state(|state| {
            state.fixture(|conn| {
                let (page, binding) = conn
                    .runtime_session_owner_slot_for_owner(owner)
                    .unwrap()
                    .page_slot()
                    .prepared_document_output_binding()
                    .unwrap();
                let page_owner = conn
                    .pending_target_page_residence_identity_for_owner(owner)
                    .or_else(|| conn.target_page_residence_identity_for_owner(owner))
                    .unwrap();
                assert_eq!(page_owner.page_attachment_id(), binding.page_attachment_id);
                let publication_owner =
                    crate::domains::activity::RendererPublicationOwner::PageTarget {
                        browser_context_id: page_owner.browser_context_id().into(),
                        target_id: page_owner.target_id().map(str::to_owned),
                        renderer_page: page,
                        page_owner,
                    };
                let stream = moli_core::RendererOutputStreamIdentity::new_page_for_protocol_test(
                    source.frame.page_id,
                );
                crate::domains::activity::RendererOutputProjection::prepare_record(
                    conn,
                    publication_owner,
                    RendererOutputCursor::new_for_test(stream, 1),
                    RendererOutputRecord::new_for_test(RendererOutputItem::OwnerAction(
                        RendererOwnerAction::ChildFrameTree {
                            source_document: source,
                            event: ChildFrameTreeEventSnapshot::Attached(
                                ChildFrameAttachmentSnapshot {
                                    frame_id: "child-during-binding-handoff".into(),
                                    parent_frame_id: Some(binding.frame_id),
                                },
                            ),
                        },
                    )),
                    &mut context,
                )
                .unwrap()
            })
        })
        .unwrap();
    child
        .project_using(
            &mut crate::conn::ProtocolWorkflowDriver::new(handle.clone()),
            owner,
            &mut context,
        )
        .unwrap();
    handle
        .with_state(|state| state.fixture(|conn| context.finish_projection(conn, &mut command)))
        .unwrap();
    // FrameIndex facts have their own typed delivery path. Retain the CDP
    // event whose route this test follows across the binding handoff.
    command
        .take_protocol_events()
        .into_iter()
        .filter(crate::conn::BackgroundProtocolEvent::has_protocol_wire_message)
        .collect()
}

#[tokio::test]
async fn background_protocol_completion_rejoins_waits_and_keeps_its_original_publication_boundary()
{
    use crate::domains::activity::{ProtocolNavigationDependency, ProtocolSchedulerWorkKind};
    use futures_util::FutureExt as _;
    tokio::task::LocalSet::new().run_until(async {
        for replace_existing in [false, true] {
            for already_acked in [false, true] {
                for cancel_phase in 0..3 {
                    let CommitFixture { mut ctx, token, mut navigation, prepared,  mut completions } = commit_fixture(replace_existing).await;
                    if already_acked { navigation.reply_to = None; }
                    ctx.enable_page_events_for_test(Some("SID-1"));
                    ctx.process_async(json!({"id":180,"sessionId":"SID-1","method":"Network.enable"})).await;
                    ctx.expect_result(180, json!({}), Some("SID-1"));
                    ctx.with_fixture(|conn| conn.start_background_prepared_navigation_commit(token, navigation.clone(), prepared));

                    let native = completions.recv().await.unwrap();
                    let started = ctx.with_fixture(|conn| conn.admit_background_navigation_completion(native)) ;
                    let (events, scheduler_events, predecessor) = started.into_protocol_event_parts();
                    assert!(predecessor.is_empty());
                    assert!(events.is_empty(), "the finite admission does not publish a source result");
                    let mut work = None;
                    for candidate in ctx.with_fixture(|conn| conn.take_published_protocol_work()) {
                            if candidate.kind() == ProtocolSchedulerWorkKind::NavigationProtocolCompletionOwnerAction {
                                assert_eq!(candidate.navigation_dependency(), ProtocolNavigationDependency::ReplacesPendingLoad);
                                assert_eq!(candidate.navigation_gate_target_id(), Some("TID-1"));
                                assert!(work.replace(candidate).is_none());
                            } else {
                                panic!("unexpected work: {candidate:?}");
                            }
                    }
                    ctx.route_direct_command_output_for_test(Vec::new(), scheduler_events).await;
                    let pending = ctx.with_fixture(|conn| conn.try_start_owned_protocol_scheduler_work(work.unwrap())
                        .unwrap_or_else(|_| panic!("navigation uses the existing owner-work supervisor"))
                        .expect("the prepared tail has native work"));
                    let original = pending.clone();
                    let mut wait = Box::pin(pending.wait());
                    if cancel_phase == 1 {
                        drop(wait.as_mut().now_or_never());
                    }
                    if cancel_phase == 2 {
                        let completed = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                            (&mut wait).await
                        }).await.unwrap();
                        drop(completed);
                    }
                    drop(wait);
                    for id in 210..218 { independent_command(&mut ctx, id).await; }
                    let mut wait = Box::pin(original.clone().wait());
                    let completed = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                        (&mut wait).await
                    }).await.unwrap();
                    let handoff = ctx.with_fixture(|conn| conn.complete_owned_protocol_scheduler_work(completed));
                    let (events, _) = handoff.into_protocol_event_parts();
                    assert!(events.is_empty(), "the generic supervisor does not flatten a navigation cursor");
                    let ready = completions.recv().await.unwrap();
                    assert_eq!(ready.kind(), "protocol_workflow_ready");
                    drop(ready);
                    let ready = completions.recv().await.unwrap();
                    assert_eq!(ready.kind(), "protocol_workflow_ready", "delivery loss retains actual success and the same finalizer");
                    // A second ready notification can only observe the same
                    // already-claimed result; it cannot enqueue another source.
                    let duplicate = original.wait().await;
                    ctx.with_fixture(|conn| conn.complete_owned_protocol_scheduler_work(duplicate));
                    assert!(completions.try_recv().is_err());
                    let outcome = ctx.with_fixture(|conn| conn.admit_background_navigation_completion(ready)) ;
                    let (mut messages, scheduler_events) = ctx.route_completed_command_outcome_for_test(outcome).await;
                    let sent_start = ctx.sent.len();
                    ctx.route_direct_command_output_for_test(Vec::new(), scheduler_events).await;
                    if !messages.iter().any(|message| message["method"] == "Page.frameStoppedLoading") {
                        crate::testing::wait_until_frame_stopped_loading(&mut ctx, "TID-1").await;
                    }
                    messages.extend(ctx.sent.drain(sent_start..));
                    assert_eq!(messages.iter().filter(|message| message["id"] == 1).count(), usize::from(!already_acked));
                    for method in ["Network.responseReceived", "Page.frameNavigated", "Page.domContentEventFired", "Page.loadEventFired"] {
                        assert_eq!(messages.iter().filter(|message| message["method"] == method).count(), 1, "{method}: {messages:?}");
                    }
                    let metadata = messages.iter().position(|message| message["method"] == "Network.responseReceived").unwrap();
                    let commit = messages.iter().position(|message| message["method"] == "Page.frameNavigated").unwrap();
                    let load = messages.iter().position(|message| message["method"] == "Page.loadEventFired").unwrap();
                    assert!(metadata < commit && commit < load);
                    assert!(completions.try_recv().is_err(), "the completed source obligation is disarmed");
                }
            }
        }
    }).await;
}

fn start_owned_protocol_tail(
    conn: &mut CdpConnection,
    completion: crate::conn::BackgroundPreparedNavigationCommit,
    context: &mut CommandDispatchContext,
) -> crate::conn::PendingCdpCommandDispatch {
    let access = conn.protocol_state_access();
    let workflow = crate::conn::PreparedCommandWorkflow::new(move |mut context| async move {
        let mut driver = crate::conn::ProtocolWorkflowDriver::new(access);
        let prepared = context
            .with_state(&mut driver, move |state, context| {
                state.prepare_navigation_protocol_completion(completion, context)
            })
            .unwrap();
        prepared
            .run(
                &mut driver,
                context,
                crate::domains::page::NavigationProtocolCleanup::default(),
                || {},
            )
            .await
    });
    let CdpCommandTaskStep::Pending(pending) =
        conn.start_command_workflow(workflow, Some(190), Some("SID-1"), context)
    else {
        panic!("the navigation protocol tail owns its waits");
    };
    *pending
}

#[tokio::test]
async fn owned_protocol_tail_preserves_the_renderer_journal_prefix_during_document_handoff() {
    use moli_core::page::{
        RendererDocumentLifecycleEvent, RendererDocumentLifecycleEventKind,
        RendererDocumentLifecycleMilestone,
    };
    tokio::task::LocalSet::new()
        .run_until(async {
            for settle_in_gap in [false, true] {
                for observe_commit_in_gap in [false, true] {
                    let CommitFixture {
                        mut ctx,
                        token,
                        navigation,
                        prepared,

                        mut completions,
                    } = commit_fixture(true).await;
                    ctx.process_async(
                        json!({"id": 189, "sessionId": "SID-1", "method": "Page.enable"}),
                    )
                    .await;
                    ctx.expect_result(189, json!({}), Some("SID-1"));
                    let output_start = ctx.sent.len();
                    let previous_source = ctx.with_fixture(|conn| conn
                        .target_root_document_lifecycle_identity_for_owner(&navigation.protocol_scope())
                        .expect("the predecessor has a bound native Document"));
                    ctx.with_fixture(|conn| conn.start_background_prepared_navigation_commit(
                        token.clone(),
                        navigation.clone(),
                        prepared,
                    ));
                    let BackgroundNavigationCompletion::PreparedDocument(mut completion) =
                        completions.recv().await.unwrap()
                    else {
                        panic!("native commit expected")
                    };
                    if !settle_in_gap {
                        ctx.with_fixture(|conn| { assert!(conn.settle_background_navigation_completion(&token)) });
                    }
                    let loaded = completion.navigation.as_mut().unwrap();
                    let snapshot = loaded.page_creation_artifacts.lifecycle_snapshot;
                    let dcl = snapshot.dom_content_loaded.unwrap();
                    let facts = std::iter::once((
                        dcl,
                        RendererDocumentLifecycleMilestone::DomContentLoaded,
                    ))
                    .chain(
                        snapshot
                            .load
                            .map(|stamp| (stamp, RendererDocumentLifecycleMilestone::Load)),
                    )
                    .map(|(stamp, milestone)| RendererDocumentLifecycleEvent {
                        frame: snapshot.frame,
                        document: snapshot.document,
                        epoch: snapshot.epoch,
                        sequence: stamp.sequence,
                        timestamp_micros: stamp.timestamp_micros,
                        kind: RendererDocumentLifecycleEventKind::Milestone(milestone),
                    })
                    .collect();
                    loaded
                        .page_creation_artifacts
                        .lifecycle_snapshot
                        .dom_content_loaded = None;
                    loaded.page_creation_artifacts.lifecycle_snapshot.load = None;
                    let predecessor = loaded.renderer_output_predecessor.clone().unwrap();
                    let source = moli_core::RendererDocumentLifecycleIdentity {
                        frame: snapshot.frame,
                        document: snapshot.document,
                        epoch: snapshot.epoch,
                    };
                    let mut child_events = Vec::new();
                    if !observe_commit_in_gap {
                        ctx.route_direct_command_renderer_predecessor_for_test(predecessor.clone())
                            .await;
                        child_events = project_child_fact_during_handoff(&ctx.handle(), &navigation.protocol_scope(), source).await;
                        assert_eq!(child_events.len(), 1, "Native child output precedes Page-handle adoption");
                        ctx.with_fixture(|conn| { assert!(child_events[0].route_is_current(conn)) });
                    }
                    let mut context = CommandDispatchContext::default();
                    let pending =
                        ctx.with_fixture(|conn| start_owned_protocol_tail(conn, *completion, &mut context));
                    let mut wait = Box::pin(pending.wait());
                    let completed = ctx.drive_owned_wait(&mut wait).await;
                    let history_before_publication = ctx.with_fixture(|conn| {
                        assert_eq!(
                            conn.with_target_host_for_owner_mut(&navigation.protocol_scope(), |owner| owner.navigation_history.recorded_document.map(|(_, document)| document)).flatten(),
                            Some(source.document),
                            "adoption retains the reply's stable Document before its native journal is consumed"
                        );
                        conn.target_session_owner_navigation_history_snapshot_for_owner(&navigation.protocol_scope()).unwrap()
                    });
                    ctx.with_fixture(|conn| { assert!(
                        !conn.accepts_pending_document_navigation(&navigation.target_owner,
                            &token
                        )
                    ) });
                    if settle_in_gap {
                        ctx.with_fixture(|conn| { assert!(conn.settle_background_navigation_completion(&token)) });
                    }
                    if observe_commit_in_gap {
                        ctx.route_direct_command_renderer_predecessor_for_test(predecessor)
                            .await;
                    }
                    ctx.with_fixture(|conn| {
                        let history_after_publication = conn.target_session_owner_navigation_history_snapshot_for_owner(&navigation.protocol_scope()).unwrap();
                        assert_eq!(history_after_publication.0, history_before_publication.0, "late native publication cannot append the adopted Document a second time");
                        assert_eq!(history_after_publication.1.iter().map(|entry| entry.id).collect::<Vec<_>>(), history_before_publication.1.iter().map(|entry| entry.id).collect::<Vec<_>>());
                    });
                    ctx.with_fixture(|conn| {
let slot = conn
                        .runtime_session_owner_slot_for_owner(&navigation.protocol_scope())
                        .unwrap();
                    assert!(
                        slot.accepts_resource_fetch_source(source),
                        "the original parser retains progress authority until binding handoff"
                    );
                    let (page, binding) = slot
                        .page_slot()
                        .prepared_document_output_binding()
                        .expect("committed but unbound Document keeps its temporary output route");
                    assert_eq!(page.page_id(), snapshot.frame.page_id);
                    assert_eq!(binding.renderer_document_identity(), source);
});
                    ctx.with_fixture(|conn| { assert!(conn.target_root_document_protocol_attachment_identity_for_owner(&navigation.protocol_scope(), source).is_none(), "retaining metadata does not grant the unbound Document new business authority") });
                    let late_child = project_child_fact_during_handoff(&ctx.handle(), &navigation.protocol_scope(), source).await;
                    assert_eq!(late_child.len(), usize::from(observe_commit_in_gap), "adoption must preserve the original child fact without replaying it");
                    child_events.extend(late_child);
                    assert_eq!(child_events.len(), 1, "the exact Native child fact must survive protocol binding handoff");
                    ctx.with_fixture(|conn| { assert!(child_events[0].route_is_current(conn)) });
                    for title in ["first unbound title", "latest unbound title"] {
                        ctx.with_fixture(|conn| { assert_eq!(
                            conn.apply_renderer_document_title_for_owner(
                                &navigation.protocol_scope(),
                                &moli_core::RendererDocumentTitleChanged {
                                    source_document: source,
                                    title: title.into()
                                },
                            ),
                            Some(true),
                            "the native commit owns its published history metadata before adoption"
                        ) });
                    }
                    ctx.with_fixture(|conn| {
                        assert_eq!(conn.apply_renderer_document_title_for_owner(
                            &navigation.protocol_scope(),
                            &moli_core::RendererDocumentTitleChanged {
                                source_document: previous_source,
                                title: "late predecessor title".into(),
                            },
                        ), None, "the former protocol binding cannot overwrite the new native entry");
                        assert_eq!(conn.devtools_target_info("TID-1").unwrap().title, "latest unbound title");
                    });
                    let (_, visible) = ctx.with_fixture(|conn| conn
                        .ingest_renderer_document_lifecycle_events_for_owner(
                            &navigation.protocol_scope(),
                            facts,
                        ));
                    assert!(visible.is_empty());
                    independent_command(&mut ctx, 191).await;
                    let CdpCommandTaskStep::Complete(outcome) = ctx.with_fixture(|conn| conn
                        .complete_command_dispatch_with_context(completed, &mut context)
                        )
                    else {
                        panic!("no wait remains")
                    };
                    let mut messages = ctx.sent[output_start..].to_vec();
                    let prefix_len = messages.len();
                    let (tail, _) = ctx.route_completed_command_outcome_for_test(outcome).await;
                    messages.extend(tail);
                    ctx.with_fixture(|conn| { assert!(child_events[0].route_is_current(conn), "adoption retains the original Native child event route") });
                    ctx.with_fixture(|conn| { assert_eq!(
                        conn
                            .devtools_target_info("TID-1")
                            .unwrap()
                            .title,
                        "latest unbound title",
                        "the original Document title joins its binding before load publication"
                    ) });
                    let milestone_index = |method: &str, stamp: moli_core::page::RendererLifecycleEventStamp| {
                        let time = stamp.timestamp_micros as f64 / 1_000_000.0;
                        let indices: Vec<_> = messages.iter().enumerate().filter_map(|(i, message)| {
                            (message["method"] == method && message["params"]["timestamp"].as_f64() == Some(time)).then_some(i)
                        }).collect();
                        assert_eq!(indices.len(), 1, "{method} for the prepared document: {messages:?}");
                        indices[0]
                    };
                    for id in [1, 190] {
                        assert_eq!(
                            messages
                                .iter()
                                .filter(|message| message["id"] == id)
                                .count(),
                            1
                        );
                    }
                    let response = messages
                        .iter()
                        .position(|message| message["id"] == 190)
                        .unwrap();
                    let dcl_index = milestone_index("Page.domContentEventFired", dcl);
                    // Routing the native fence delivers its recorded prefix even while
                    // the synthetic wrapper 190 is waiting for its Page handoff. A
                    // milestone first published by the wrapper follows its response.
                    assert!(response >= prefix_len);
                    if !observe_commit_in_gap {
                        assert!(dcl_index < prefix_len, "the fixture delivered the native prefix before starting the wrapper");
                    }
                    if dcl_index < prefix_len {
                        assert!(dcl_index < response);
                    } else {
                        assert!(response < dcl_index);
                    }
                    if let Some(load) = snapshot.load {
                        assert!(dcl_index < milestone_index("Page.loadEventFired", load));
                    }
                    ctx.with_fixture(|conn| { assert!(
                        !conn
                            .runtime_session_owner_slot_for_owner(&navigation.protocol_scope())
                            .unwrap()
                            .page_slot()
                            .owns_prepared_document_handoff(&token)
                    ) });
                }
            }
        })
        .await;
}

#[tokio::test]
async fn owned_protocol_tail_does_not_finish_a_rebound_sessions_successor_navigation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let CommitFixture {
                mut ctx,
                token,
                navigation,
                prepared,

                mut completions,
            } = commit_fixture(true).await;
            ctx.process_async(json!({"id": 188, "sessionId": "SID-1", "method": "Network.enable"}))
                .await;
            ctx.expect_result(188, json!({}), Some("SID-1"));
            ctx.with_fixture(|conn| {
                conn.start_background_prepared_navigation_commit(
                    token.clone(),
                    navigation.clone(),
                    prepared,
                )
            });
            let BackgroundNavigationCompletion::PreparedDocument(completion) =
                completions.recv().await.unwrap()
            else {
                panic!("native commit expected")
            };
            ctx.with_fixture(|conn| conn.settle_background_navigation_completion(&token));
            let mut context = CommandDispatchContext::default();
            let pending =
                ctx.with_fixture(|conn| start_owned_protocol_tail(conn, *completion, &mut context));
            let mut wait = Box::pin(pending.wait());
            let completed = ctx.drive_owned_wait(&mut wait).await;
            let route = ctx.with_fixture(|conn| conn.session_route(Some("SID-1")).unwrap());
            ctx.with_fixture(|conn| conn.register_session_route_for_test("SID-1", route));
            let successor = ctx.with_fixture(|conn| {
                conn.start_document_navigation_for_owner(
                    &navigation.protocol_scope(),
                    "LID-successor".into(),
                )
                .unwrap()
            });
            let CdpCommandTaskStep::Complete(outcome) = ctx.with_fixture(|conn| {
                conn.complete_command_dispatch_with_context(completed, &mut context)
            }) else {
                panic!("no wait remains")
            };
            let (messages, _) = ctx.route_completed_command_outcome_for_test(outcome).await;
            assert_eq!(
                messages
                    .iter()
                    .filter(|message| message["id"] == 190 && message.get("result").is_some())
                    .count(),
                1
            );
            assert_eq!(
                messages.iter().filter(|message| message["id"] == 1).count(),
                1
            );
            assert_eq!(
                messages
                    .iter()
                    .filter(|message| message["method"] == "Network.responseReceived"
                        && message["params"]["loaderId"] == navigation.loader_id)
                    .count(),
                1,
                "the original frozen response metadata survives replacement"
            );
            ctx.with_fixture(|conn| {
                assert!({
                    conn.accepts_pending_document_navigation(&navigation.target_owner, &successor)
                })
            });
            ctx.with_fixture(|conn| {
                assert!({
                    conn.renderer_document_navigation_is_suspended_for_session_owner(Some("SID-1"))
                })
            });
        })
        .await;
}

#[tokio::test]
async fn early_journal_load_rechecks_network_idle_when_navigation_finishes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let CommitFixture {
                mut ctx,
                token,
                navigation,
                prepared,
                mut completions,
            } = commit_fixture(true).await;
            ctx.enable_page_events_for_test(Some("SID-1"));
            ctx.process_async(json!({
                "id": 82,
                "sessionId": "SID-1",
                "method": "Page.setLifecycleEventsEnabled",
                "params": { "enabled": true },
            }))
            .await;
            ctx.expect_result(82, json!({}), Some("SID-1"));
            ctx.sent.clear();

            ctx.with_fixture(|conn| {
                conn.start_background_prepared_navigation_commit(
                    token,
                    navigation.clone(),
                    prepared,
                )
            });
            let completion = ctx
                .route_load_before_navigation_completion_for_test(
                    &navigation.loader_id,
                    completions.recv(),
                )
                .await
                .unwrap();
            let is_milestone = |message: &Value, name: &str| {
                message["method"] == "Page.lifecycleEvent"
                    && message["sessionId"] == "SID-1"
                    && message["params"]["loaderId"] == navigation.loader_id
                    && message["params"]["name"] == name
            };
            let milestone_count = |messages: &[Value], name: &str| {
                messages
                    .iter()
                    .filter(|message| is_milestone(message, name))
                    .count()
            };
            assert_eq!(milestone_count(&ctx.sent, "load"), 1);
            let load_timestamp = ctx
                .sent
                .iter()
                .find(|message| is_milestone(message, "load"))
                .unwrap()["params"]["timestamp"]
                .clone();
            assert_eq!(milestone_count(&ctx.sent, "networkAlmostIdle"), 0);
            assert_eq!(milestone_count(&ctx.sent, "networkIdle"), 0);
            ctx.with_fixture(|conn| {
                assert!(
                    conn.runtime_session_owner_slot_for_owner(&navigation.protocol_scope())
                        .unwrap()
                        .page_slot()
                        .has_pending_document_navigation()
                );
            });

            let outcome =
                ctx.with_fixture(|conn| conn.admit_background_navigation_completion(completion));
            let tail = ctx
                .route_fixture_background_turns(&mut completions, outcome)
                .await;
            ctx.sent.extend(tail);
            assert_eq!(
                milestone_count(&ctx.sent, "networkAlmostIdle"),
                1,
                "{:#?}",
                ctx.sent
            );
            assert_eq!(
                milestone_count(&ctx.sent, "networkIdle"),
                1,
                "{:#?}",
                ctx.sent
            );
            assert_eq!(milestone_count(&ctx.sent, "load"), 1);
            assert_eq!(
                ctx.sent
                    .iter()
                    .filter(|message| {
                        message["method"] == "Page.loadEventFired"
                            && message["sessionId"] == "SID-1"
                            && message["params"]["timestamp"] == load_timestamp
                    })
                    .count(),
                1
            );
            assert_eq!(
                ctx.sent
                    .iter()
                    .filter(|message| {
                        message["method"] == "Page.frameStoppedLoading"
                            && message["params"]["frameId"] == navigation.frame_id
                    })
                    .count(),
                1
            );
        })
        .await;
}

#[tokio::test]
async fn streamed_body_and_load_settle_before_stopping_prepared_navigation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let html = "<!doctype html><title>streamed</title><p>original body</p>";
            let CommitFixture {
                mut ctx,
                token,
                navigation,
                prepared,
                mut completions,
            } = prepare_commit_fixture(true, Some(html)).await;
            ctx.enable_page_events_for_test(Some("SID-1"));
            ctx.process_async(json!({
                "id": 8, "sessionId": "SID-1", "method": "Network.enable",
            }))
            .await;
            ctx.expect_result(8, json!({}), Some("SID-1"));
            ctx.process_async(json!({
                "id": 9, "sessionId": "SID-1", "method": "Page.setLifecycleEventsEnabled",
                "params": { "enabled": true },
            }))
            .await;
            ctx.expect_result(9, json!({}), Some("SID-1"));
            ctx.sent.clear();

            ctx.with_fixture(|conn| {
                conn.start_background_prepared_navigation_commit(
                    token.clone(),
                    navigation.clone(),
                    prepared,
                )
            });
            let held_adoption = ctx
                .route_load_before_navigation_completion_for_test(
                    &navigation.loader_id,
                    completions.recv(),
                )
                .await
                .expect("Native commit completes before its protocol adoption");
            let timestamp = ctx
                .sent
                .iter()
                .find(|message| {
                    message["method"] == "Page.lifecycleEvent"
                        && message["params"]["name"] == "load"
                        && message["params"]["loaderId"] == navigation.loader_id
                })
                .expect("the new document's subscribed Load is visible before adoption")["params"]
                ["timestamp"]
                .clone();
            let load_events = |messages: &[Value]| {
                messages
                    .iter()
                    .filter_map(|message| {
                        if message["sessionId"] != "SID-1" {
                            return None;
                        }
                        match message["method"].as_str()? {
                            "Network.loadingFinished"
                                if message["params"]["requestId"] == navigation.loader_id =>
                            {
                                assert_eq!(message["params"]["encodedDataLength"], html.len());
                                Some("Network.loadingFinished")
                            }
                            "Page.loadEventFired"
                                if message["params"]["timestamp"] == timestamp =>
                            {
                                Some("Page.loadEventFired")
                            }
                            "Page.lifecycleEvent"
                                if message["params"]["name"] == "load"
                                    && message["params"]["loaderId"] == navigation.loader_id =>
                            {
                                Some("Page.lifecycleEvent")
                            }
                            _ => None,
                        }
                    })
                    .collect::<Vec<_>>()
            };
            let expected = [
                "Network.loadingFinished",
                "Page.loadEventFired",
                "Page.lifecycleEvent",
            ];
            assert_eq!(load_events(&ctx.sent), expected);
            assert!(!ctx.sent.iter().any(|message| message["id"] == 1));
            assert!(ctx.with_fixture(|conn| {
                conn.accepts_pending_document_navigation(&navigation.target_owner, &token)
            }));
            ctx.process_async(json!({
                "id": 10, "sessionId": "SID-1", "method": "Network.getResponseBody",
                "params": { "requestId": navigation.loader_id },
            }))
            .await;
            ctx.expect_result(
                10,
                json!({"body": html, "base64Encoded": false}),
                Some("SID-1"),
            );
            ctx.process_async(json!({
                "id": 11, "sessionId": "SID-1", "method": "Page.stopLoading",
            }))
            .await;
            ctx.expect_result(11, json!({}), Some("SID-1"));
            assert!(!ctx.with_fixture(|conn| {
                conn.accepts_pending_document_navigation(&navigation.target_owner, &token)
            }));
            let outcome =
                ctx.with_fixture(|conn| conn.admit_background_navigation_completion(held_adoption));
            let tail = ctx
                .route_fixture_background_turns(&mut completions, outcome)
                .await;
            ctx.sent.extend(tail);
            assert_eq!(load_events(&ctx.sent), expected);
        })
        .await;
}

#[tokio::test]
async fn prepared_document_lifecycle_arriving_before_protocol_binding_is_replayed() {
    use moli_core::page::{
        RendererDocumentLifecycleEvent, RendererDocumentLifecycleEventKind,
        RendererDocumentLifecycleMilestone,
    };
    tokio::task::LocalSet::new()
        .run_until(async {
            let CommitFixture {
                mut ctx,
                token,
                navigation,
                prepared,

                mut completions,
            } = commit_fixture(true).await;
            ctx.process_async(json!({"id": 60, "sessionId": "SID-1", "method": "Page.enable"}))
                .await;
            ctx.expect_result(60, json!({}), Some("SID-1"));
            ctx.with_fixture(|conn| {
                conn.start_background_prepared_navigation_commit(
                    token,
                    navigation.clone(),
                    prepared,
                )
            });
            let mut completion = completions.recv().await.unwrap();
            let BackgroundNavigationCompletion::PreparedDocument(result) = &mut completion else {
                panic!("prepared commit expected")
            };
            let artifacts = &mut result.navigation.as_mut().unwrap().page_creation_artifacts;
            let snapshot = artifacts.lifecycle_snapshot;
            let dcl = snapshot
                .dom_content_loaded
                .expect("buffered fixture reaches DCL");
            let milestones =
                std::iter::once((dcl, RendererDocumentLifecycleMilestone::DomContentLoaded)).chain(
                    snapshot
                        .load
                        .map(|stamp| (stamp, RendererDocumentLifecycleMilestone::Load)),
                );
            let events = milestones
                .map(|(stamp, milestone)| RendererDocumentLifecycleEvent {
                    frame: snapshot.frame,
                    document: snapshot.document,
                    epoch: snapshot.epoch,
                    sequence: stamp.sequence,
                    timestamp_micros: stamp.timestamp_micros,
                    kind: RendererDocumentLifecycleEventKind::Milestone(milestone),
                })
                .collect::<Vec<_>>();
            // Model the production DocumentCommit reply boundary: the frozen
            // prefix predates DCL/load, whose exact native facts arrive while
            // the actor has not yet installed the protocol lifecycle binding.
            artifacts.lifecycle_snapshot.dom_content_loaded = None;
            artifacts.lifecycle_snapshot.load = None;
            let predecessor = result
                .navigation
                .as_ref()
                .unwrap()
                .renderer_output_predecessor
                .clone()
                .unwrap();
            // Consume the concrete prefix now as well. Leaving a duplicate
            // native fact queued until after binding would conceal the loss.
            let start = ctx.sent.len();
            ctx.route_direct_command_renderer_predecessor_for_test(predecessor)
                .await;
            let mut messages = ctx.sent[start..].to_vec();
            let (_, visible) = ctx.with_fixture(|conn| {
                conn.ingest_renderer_document_lifecycle_events_for_owner(
                    &navigation.protocol_scope(),
                    events,
                )
            });
            assert!(
                visible.is_empty(),
                "duplicate journal records cannot publish twice"
            );
            let outcome =
                ctx.with_fixture(|conn| conn.admit_background_navigation_completion(completion));
            messages.extend(
                ctx.route_fixture_background_turns(&mut completions, outcome)
                    .await,
            );
            let methods = std::iter::once("Page.domContentEventFired")
                .chain(snapshot.load.map(|_| "Page.loadEventFired"));
            for method in methods {
                assert_eq!(
                    messages
                        .iter()
                        .filter(|message| message["method"] == method)
                        .count(),
                    1,
                    "{method} must survive binding: {messages:#?}"
                );
            }
        })
        .await;
}

async fn process_preload_command(ctx: &mut TestContext, command: Value) {
    let command = crate::conn::ParsedCdpCommand::parse_value(command).unwrap();
    let mut context = CommandDispatchContext::default();
    let mut step = ctx.with_fixture(|conn| {
        conn.start_parsed_command_dispatch_with_context(&command, &mut context)
    });
    loop {
        match step {
            CdpCommandTaskStep::Complete(outcome) => {
                let (messages, _) = ctx.route_completed_command_outcome_for_test(outcome).await;
                ctx.sent.extend(messages);
                return;
            }
            CdpCommandTaskStep::Pending(pending) => {
                let mut wait = Box::pin(pending.wait());
                let completed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    (&mut wait).await
                })
                .await
                .unwrap();
                step = ctx.with_fixture(|conn| {
                    conn.complete_command_dispatch_with_context(completed, &mut context)
                });
            }
        }
    }
}

#[tokio::test]
async fn commit_captures_preload_changes_accepted_before_native_admission() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for replace_existing in [false, true] {
                for remove_preload in [false, true] {
                    let CommitFixture {
                        mut ctx,
                        token,
                        navigation,
                        prepared,

                        mut completions,
                    } = commit_fixture(replace_existing).await;
                    let mut preload_id = None;
                    if remove_preload {
                        process_preload_command(&mut ctx, json!({
                            "id": 70, "sessionId": "SID-1",
                            "method": "Page.addScriptToEvaluateOnNewDocument",
                            "params": {"source": "globalThis.__commitConfiguration = 'removed'"}
                        })).await;
                        preload_id = Some(ctx.take_response_by_id(70)["result"]["identifier"].clone());
                    }
                    if let Some(identifier) = preload_id {
                        assert!(identifier.is_string());
                        process_preload_command(&mut ctx, json!({
                            "id": 71, "sessionId": "SID-1",
                            "method": "Page.removeScriptToEvaluateOnNewDocument",
                            "params": {"identifier": identifier}
                        })).await;
                        ctx.expect_result(71, json!({}), Some("SID-1"));
                    } else {
                        process_preload_command(&mut ctx, json!({
                            "id": 71, "sessionId": "SID-1",
                            "method": "Page.addScriptToEvaluateOnNewDocument",
                            "params": {"source": "globalThis.__commitConfiguration = 'latest'"}
                        })).await;
                        assert!(ctx.take_response_by_id(71)["result"]["identifier"].is_string());
                    }
                    independent_command(&mut ctx, 72).await;
                    assert!(completions.try_recv().is_err());
                    ctx.with_fixture(|conn| conn.start_background_prepared_navigation_commit(
                        token,
                        navigation,
                        prepared,
                    ));

                    let completion = completions.recv().await.unwrap();
                    assert!(matches!(&completion, BackgroundNavigationCompletion::PreparedDocument(result) if result.navigation.is_ok()));
                    let outcome = ctx.with_fixture(|conn| conn.admit_background_navigation_completion(completion));
            let messages = ctx.route_fixture_background_turns(&mut completions, outcome).await;
                    assert_eq!(messages.iter().filter(|message| message["id"] == json!(1)).count(), 1);
                    ctx.process_async(json!({
                        "id": 73, "sessionId": "SID-1", "method": "Runtime.evaluate",
                        "params": {"expression": "String(globalThis.__commitConfiguration)", "returnByValue": true}
                    })).await;
                    assert_eq!(
                        ctx.take_response_by_id(73)["result"]["result"]["value"],
                        json!(if remove_preload { "undefined" } else { "latest" }),
                        "replace_existing={replace_existing}, remove_preload={remove_preload}"
                    );
                }
            }
        })
        .await;
}

#[tokio::test]
async fn aborting_owned_commit_before_admission_preserves_page_and_reports_failure() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let CommitFixture {
                mut ctx,
                token,
                navigation,
                prepared,

                mut completions,
            } = commit_fixture(true).await;
            ctx.process_async(json!({"id": 89, "method": "Network.enable", "sessionId": "SID-1"}))
                .await;
            let previous = ctx.with_fixture(|conn| {
                conn.renderer_page_residence_identity_for_owner(&navigation.protocol_scope())
            });
            ctx.with_fixture(|conn| {
                conn.start_background_prepared_navigation_commit(
                    token,
                    navigation.clone(),
                    prepared,
                )
            });
            let tasks = ctx.with_fixture(|conn| conn.take_background_navigation_tasks());
            assert_eq!(tasks.len(), 1);
            for task in tasks {
                task.cancel_and_join().await;
            }
            let completion = completions.recv().await.unwrap();
            let outcome =
                ctx.with_fixture(|conn| conn.admit_background_navigation_completion(completion));
            let messages = ctx
                .route_fixture_background_turns(&mut completions, outcome)
                .await;
            assert_eq!(
                messages
                    .iter()
                    .filter(|message| message["id"] == json!(1))
                    .count(),
                1
            );
            assert!(
                messages
                    .iter()
                    .any(|message| message["id"] == json!(1) && message.get("error").is_some())
            );
            assert_eq!(
                messages
                    .iter()
                    .filter(|message| message["method"] == "Network.loadingFailed")
                    .count(),
                1,
                "commit failure must settle the original network request: {messages:#?}"
            );
            ctx.with_fixture(|conn| {
                assert_eq!(
                    conn.renderer_page_residence_identity_for_owner(&navigation.protocol_scope()),
                    previous
                )
            });
            ctx.with_fixture(|conn| assert!(!conn.has_inflight_background_navigation()));
            assert!(completions.try_recv().is_err());
        })
        .await;
}

#[tokio::test]
async fn prepared_navigation_commit_releases_state_during_native_wait_and_before_publication() {
    use futures_util::FutureExt as _;
    tokio::task::LocalSet::new().run_until(async {
        for replace_existing in [false, true] {
            let CommitFixture { mut ctx, token, navigation, prepared, mut completions } = commit_fixture(replace_existing).await;
            let gate = if replace_existing { Some(ctx.hold_fixture_renderer(Some("SID-1")).await) } else { None };
            let commit = crate::conn::PreparedDocumentCommitState::new();
            let mut waiting = Box::pin(commit.commit(ctx.handle(), token.clone(), &navigation, prepared));
            if gate.is_some() {
                assert!(waiting.as_mut().now_or_never().is_none(), "the real renderer commit is held");
            }
            independent_command(&mut ctx, 90).await;
            drop(gate);
            let result = ctx.drive_owned_wait(waiting).await;
            assert!(result.is_ok());
            // The Native result is retained outside state until its original finite publication.
            independent_command(&mut ctx, 91).await;
            let completion = BackgroundNavigationCompletion::PreparedDocument(Box::new(commit.complete(token, navigation, result)));
            let outcome = ctx.with_fixture(|conn| conn.admit_background_navigation_completion(completion));
            let messages = ctx.route_fixture_background_turns(&mut completions, outcome).await;
            assert_eq!(messages.iter().filter(|message| message["id"] == 1).count(), 1);
            ctx.with_fixture(|conn| assert!(!conn.has_inflight_background_navigation()));
            ctx.process_async(json!({"id":92,"sessionId":"SID-1","method":"Runtime.evaluate","params":{"expression":"document.title","returnByValue":true}})).await;
            assert_eq!(ctx.take_response_by_id(92)["result"]["result"]["value"], "prepared");
        }
    }).await;
}

#[tokio::test]
async fn replaced_navigation_cancels_queued_commit_admission_and_settles_once() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let CommitFixture { mut ctx, token, navigation, prepared,  mut completions } = commit_fixture(true).await;
            ctx.with_fixture(|conn| conn.start_background_prepared_navigation_commit(token.clone(), navigation.clone(), prepared));
            let current = ctx.with_fixture(|conn| conn.start_document_navigation_for_owner(&navigation.protocol_scope(), "replacement".into()).unwrap());
            let completion = completions.recv().await.unwrap();
            assert!(matches!(&completion, BackgroundNavigationCompletion::PreparedDocument(result) if result.transaction.is_none() && result.navigation.is_err()));
            let page_before = ctx.with_fixture(|conn| conn.renderer_page_residence_identity_for_owner(&navigation.protocol_scope()));
            let outcome = ctx.with_fixture(|conn| conn.admit_background_navigation_completion(completion));
            let messages = ctx.route_fixture_background_turns(&mut completions, outcome).await;
            assert_eq!(messages.iter().filter(|message| message["id"] == json!(1)).count(), 1);
            assert!(messages.iter().any(|message| message["result"]["errorText"] == json!("net::ERR_ABORTED")));
            ctx.with_fixture(|conn| { assert_eq!(conn.renderer_page_residence_identity_for_owner(&navigation.protocol_scope()), page_before) });
            ctx.with_fixture(|conn| { assert!(conn.accepts_pending_document_navigation(&navigation.target_owner, &current)) });
            assert!(completions.try_recv().is_err());
        })
        .await;
}

#[tokio::test]
async fn cancelled_adoption_cannot_clean_up_a_replacement_page() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let CommitFixture { mut ctx, token, navigation, prepared,  mut completions } = commit_fixture(true).await;
            use futures_util::FutureExt as _;
            let gate = ctx.hold_fixture_renderer(Some("SID-1")).await;
            let commit = crate::conn::PreparedDocumentCommitState::new();
            let mut waiting = Box::pin(commit.commit(ctx.handle(), token.clone(), &navigation, prepared));
            assert!(waiting.as_mut().now_or_never().is_none(), "hold the real admitted Native replacement");
            let current = ctx.with_fixture(|conn| conn.start_document_navigation_for_owner(&navigation.protocol_scope(), "replacement".into()).unwrap());
            drop(waiting);
            let completion = BackgroundNavigationCompletion::PreparedDocument(Box::new(commit.cancel(token.clone(), navigation.clone())));
            drop(gate);
            assert!(matches!(&completion, BackgroundNavigationCompletion::PreparedDocument(result) if result.transaction.is_some() && result.navigation.is_err()));
            ctx.with_fixture(|conn| conn.finish_renderer_document_navigation(&navigation.target_owner, &current).unwrap());
            ctx.with_fixture(|conn| conn.clear_pending_document_navigation_for_owner_if_loader_matches(&navigation.protocol_scope(), &current.loader_id));
            ctx.install_navigation_fixture_for_session_owner("data:text/html,<title>replacement</title>", Some("SID-1")).await;
            let replacement = ctx.with_fixture(|conn| conn.renderer_page_residence_identity_for_owner(&navigation.protocol_scope()));
            let attachment = ctx.with_fixture(|conn| conn.current_renderer_agent_attachment_id_for_owner(&navigation.protocol_scope()));
            let outcome = ctx.with_fixture(|conn| conn.admit_background_navigation_completion(completion));
            let messages = ctx.route_fixture_background_turns(&mut completions, outcome).await;
            assert_eq!(messages.iter().filter(|message| message["id"] == json!(1)).count(), 1);
            ctx.with_fixture(|conn| { assert_eq!(conn.renderer_page_residence_identity_for_owner(&navigation.protocol_scope()), replacement) });
            ctx.with_fixture(|conn| { assert_eq!(conn.current_renderer_agent_attachment_id_for_owner(&navigation.protocol_scope()), attachment) });
            ctx.process_async(json!({
                "id": 95, "sessionId": "SID-1", "method": "Runtime.evaluate",
                "params": {"expression": "document.title", "returnByValue": true}
            })).await;
            assert_eq!(ctx.take_response_by_id(95)["result"]["result"]["value"], json!("replacement"));
            assert!(completions.try_recv().is_err());
        })
        .await;
}

#[tokio::test]
async fn non_document_background_completion_keeps_one_terminal_and_preserves_successor() {
    use crate::domains::network::{
        CompletedDownloadProgressTransfer, CompletedMainDocumentNetworkEvents,
    };
    for download in [false, true] {
        for successor in [false, true] {
            let CommitFixture {
                mut ctx,
                token,
                navigation,
                prepared,

                mut completions,
            } = commit_fixture(true).await;
            drop(prepared);
            let current_page = ctx.with_fixture(|conn| {
                conn.renderer_page_residence_identity_for_owner(&navigation.protocol_scope())
            });
            let replacement = successor.then(|| {
                ctx.with_fixture(|conn| {
                    conn.start_document_navigation_for_owner(
                        &navigation.protocol_scope(),
                        navigation.loader_id.clone(),
                    )
                    .unwrap()
                })
            });
            let command_id = navigation.reply_command_id().unwrap();
            let owner = navigation.protocol_scope();
            let response = if download {
                Ok(NavigationLoadOutcome::download(
                    crate::conn::DownloadNavigation {
                        final_url: navigation.requested_url.clone(),
                        progress_transfer: CompletedDownloadProgressTransfer::new(
                            vec![1, 2, 3],
                            CompletedMainDocumentNetworkEvents::new(
                                None,
                                200,
                                vec![("Content-Type".into(), b"application/octet-stream".to_vec())],
                                Vec::new(),
                                Vec::new(),
                                false,
                                false,
                            ),
                        ),
                    },
                ))
            } else {
                Err(moli_fetch::FetchCancelled.into())
            };
            let completion = BackgroundNavigationCompletion::new(token, navigation, response);
            let first =
                ctx.with_fixture(|conn| conn.admit_background_navigation_completion(completion));
            let messages = ctx
                .route_fixture_background_turns(&mut completions, first)
                .await;
            let replies: Vec<_> = messages
                .iter()
                .filter(|message| message["id"] == command_id)
                .collect();
            assert_eq!(replies.len(), 1, "source terminates once: {messages:?}");
            if download && !successor {
                assert_eq!(replies[0]["result"]["isDownload"], true, "{messages:?}");
            } else {
                assert!(
                    replies[0].get("error").is_some()
                        || replies[0]["result"]["errorText"].is_string(),
                    "{replies:?}"
                );
            }
            ctx.with_fixture(|conn| {
                assert_eq!(
                    conn.renderer_page_residence_identity_for_owner(&owner),
                    current_page
                )
            });
            if let Some(replacement) = replacement {
                ctx.with_fixture(|conn| {
                    assert!({
                        conn.accepts_pending_document_navigation_for_owner(&owner, &replacement)
                    })
                });
            } else {
                ctx.with_fixture(|conn| {
                    assert!(!conn.has_pending_document_navigation_for_owner(&owner))
                });
            }
            assert!(
                completions.try_recv().is_err(),
                "accepted source output cannot synthesize a second completion"
            );
        }
    }
}

#[tokio::test]
async fn cancelled_replacement_observer_keeps_adopted_page_runnable() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let CommitFixture {
                ctx,
                token,
                navigation,
                prepared,
                ..
            } = commit_fixture(true).await;
            let old_agent = ctx.with_fixture(|conn| {
                conn.loaded_page_mut_for_owner(&navigation.protocol_scope())
                    .unwrap()
                    .renderer_devtools_agent_token()
            });
            // Hold the renderer until the commit and its following barrier are
            // queued; a free renderer can finish during the very first poll.
            let gate = ctx.hold_fixture_renderer(Some("SID-1")).await;
            let commit = crate::conn::PreparedDocumentCommitState::new();
            let mut driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
            let mut pending_commit =
                Box::pin(commit.commit_using(&mut driver, token, &navigation, prepared));
            assert!(futures_util::poll!(&mut pending_commit).is_pending());

            // A direct owner command runs behind the native commit. Keep the
            // commit future unpolled so protocol cannot yet adopt its new agent.
            let native_barrier = ctx.with_fixture(|conn| {
                conn.loaded_page_mut_for_owner(&navigation.protocol_scope())
                    .unwrap()
                    .start_runtime_realm_inventory()
                    .unwrap()
            });
            drop(gate);
            let native_barrier =
                tokio::time::timeout(std::time::Duration::from_secs(10), native_barrier.wait())
                    .await
                    .expect("native commit must reach its Page owner")
                    .unwrap();
            assert_eq!(
                native_barrier
                    .into_output()
                    .completion()
                    .page_state()
                    .final_url
                    .as_str(),
                "https://example.test/prepared",
                "the native Document must be installed before cancellation"
            );
            // A newer navigation cancels the old task before its ready native
            // result is adopted. This is the Page.navigate overlap window.
            let successor = ctx.with_fixture(|conn| {
                conn.start_document_navigation_for_owner(
                    &navigation.protocol_scope(),
                    "LID-successor".into(),
                )
                .unwrap()
            });
            drop(pending_commit);
            let next_command = ctx.with_fixture(|conn| {
                let page = conn
                    .loaded_page_mut_for_owner(&navigation.protocol_scope())
                    .unwrap();
                assert_eq!(page.renderer_devtools_agent_token(), old_agent);
                assert!(page.renderer_agent_attachment_id().is_some());
                page.start_runtime_realm_inventory().unwrap()
            });
            let completed = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                next_command.wait(),
            )
            .await
            .expect("native owner commands must survive cancellation of the replacement observer")
            .unwrap();
            assert_eq!(
                completed
                    .into_output()
                    .completion()
                    .page_state()
                    .final_url
                    .as_str(),
                "https://example.test/prepared"
            );
            ctx.with_fixture(|conn| {
                assert!(
                    conn.accepts_pending_document_navigation(&navigation.target_owner, &successor,)
                );
            });
        })
        .await;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LateRequestPolicy {
    EnableFetch,
    DisableFetch,
    BlockUrls,
    RestoreCache,
}

#[tokio::test]
async fn prepared_document_request_policy_reaches_native_before_commit_projection() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for replace_existing in [false, true] {
                for policy in [
                    LateRequestPolicy::EnableFetch,
                    LateRequestPolicy::DisableFetch,
                    LateRequestPolicy::BlockUrls,
                    LateRequestPolicy::RestoreCache,
                ] {
                    verify_unprojected_request_policy(replace_existing, policy).await;
                }
            }
        })
        .await;
}

async fn verify_unprojected_request_policy(replace_existing: bool, policy: LateRequestPolicy) {
    use moli_core::page::{ScriptNetworkOutputItem, SubresourceNetworkOutcome};
    use moli_core::{
        RendererOutputItem, RendererOutputTransportMessage, RendererOwnerAction,
        RendererProtocolObservation,
    };

    let CommitFixture {
        mut ctx,
        token,
        navigation,
        prepared,
        mut completions,
    } = commit_fixture(replace_existing).await;
    // Like the websocket regression, exercise the policy of an enabled
    // Network handler; disabled handlers retain but do not apply blocked URLs.
    let session_id = "SID-1";
    ctx.process_async(json!({"id": 190, "sessionId": session_id, "method": "Network.enable"}))
        .await;
    ctx.expect_result(190, json!({}), Some(session_id));
    if policy == LateRequestPolicy::RestoreCache {
        ctx.process_async(json!({
            "id": 191, "sessionId": session_id, "method": "Network.setCacheDisabled",
            "params": {"cacheDisabled": true}
        }))
        .await;
        ctx.expect_result(191, json!({}), Some(session_id));
    }
    let enable = |conn: &mut CdpConnection| {
        conn.start_enable_fetch_for_owner(
            &CommandOwnerScope::for_session(session_id),
            false,
            vec![crate::conn::FetchInterceptionPattern {
                url_pattern: "*/policy-probe".into(),
                resource_type_filter: Some(crate::conn::FetchResourceTypeFilter::Fetch),
                request_stage: crate::conn::FetchRequestStage::Request,
            }],
        )
    };
    if policy == LateRequestPolicy::DisableFetch
        && let Some(update) = ctx.with_fixture(enable).unwrap()
    {
        update.wait().await.unwrap().into_unit_reply().unwrap();
    }
    // Hold real native output rather than racing the actor that projects it.
    let mut output = ctx.take_renderer_transport_for_owned_state_test();
    ctx.with_fixture(|conn| {
        conn.start_background_prepared_navigation_commit(token, navigation.clone(), prepared)
    });
    let BackgroundNavigationCompletion::PreparedDocument(completion) =
        tokio::time::timeout(std::time::Duration::from_secs(10), completions.recv())
            .await
            .unwrap()
            .unwrap()
    else {
        panic!("native commit expected")
    };
    ctx.with_fixture(|conn| {
        assert!(
            conn.runtime_session_owner_slot_for_owner(&navigation.protocol_scope())
                .unwrap()
                .page_slot()
                .prepared_document_output_binding()
                .is_none(),
            "the commit publication must remain outside protocol state"
        )
    });

    let loaded = completion.navigation.as_ref().unwrap();
    let artifacts = &loaded.page_creation_artifacts;
    let document = moli_core::RendererDocumentLifecycleIdentity {
        frame: artifacts.lifecycle_snapshot.frame,
        document: artifacts.active_document,
        epoch: artifacts.active_epoch,
    };
    let native = match &loaded.page {
        crate::conn::CommittedNavigationPage::Created(page) => {
            page.document_command_target(document).unwrap()
        }
        crate::conn::CommittedNavigationPage::Replaced(_) => ctx.with_fixture(|conn| {
            conn.loaded_page_mut_for_owner(&navigation.protocol_scope())
                .unwrap()
                .document_command_target(document)
                .unwrap()
        }),
    };
    // Suppress external I/O in the negative controls. Interception runs before
    // offline rejection, while a matching blocked URL has its own error.
    native
        .start(moli_core::RendererPageCommand::SetNetworkOffline(true))
        .unwrap()
        .wait()
        .await
        .unwrap()
        .into_unit_reply()
        .unwrap();
    let update = ctx
        .with_fixture(|conn| match policy {
            LateRequestPolicy::EnableFetch => enable(conn),
            LateRequestPolicy::DisableFetch => {
                let (_, update) = conn
                    .start_disable_fetch_for_session_owner(Some(session_id))
                    .unwrap();
                update.transpose()
            }
            LateRequestPolicy::BlockUrls => conn.start_set_blocked_url_patterns_for_session_owner(
                Some(session_id),
                vec!["*/policy-probe".into()],
            ),
            LateRequestPolicy::RestoreCache => {
                conn.start_set_cache_disabled_for_session_owner(Some(session_id), false)
            }
        })
        .unwrap()
        .expect("policy must reach the admitted Page even before its first projection");
    assert!(
        update.renderer_agent_attachment_id().is_none(),
        "policy must not target the previous Document's Inspector"
    );
    update.wait().await.unwrap().into_unit_reply().unwrap();
    let evaluation = native
        .start(moli_core::RendererPageCommand::EvaluateExpression {
            expression: "fetch('/policy-probe').catch(()=>{}); 'scheduled'".into(),
            await_promise: false,
        })
        .unwrap()
        .wait()
        .await
        .unwrap();
    let fence = evaluation
        .renderer_output_predecessor()
        .expect("native evaluation publication");
    let mut pauses = Vec::new();
    let mut failures = Vec::new();
    // Inspect exactly the output preceding this evaluation reply. A missing
    // pause is an immediate assertion failure, not an event-wait timeout.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let message = output.recv().await.expect("native output remains live");
            let RendererOutputTransportMessage::Publication(publication) = message else {
                continue;
            };
            for record in publication.records() {
                match record.item() {
                    RendererOutputItem::OwnerAction(
                        RendererOwnerAction::SubresourceFetchPause { info, .. },
                    ) if info.url.path() == "/policy-probe" => pauses.push(info.internal_id),
                    RendererOutputItem::Observation(RendererProtocolObservation::Network {
                        item: ScriptNetworkOutputItem::SubresourceNetworkRecord(record),
                        ..
                    }) if record.url().path() == "/policy-probe" => {
                        if let SubresourceNetworkOutcome::Failure { error_text } = record.outcome()
                        {
                            failures.push(error_text.clone());
                        }
                    }
                    _ => {}
                }
            }
            if publication.cursor() == fence.cursor() {
                break;
            }
        }
    })
    .await
    .expect("the native reply's output fence must be delivered");
    let context = format!("replace_existing={replace_existing}, policy={policy:?}");
    match policy {
        LateRequestPolicy::EnableFetch => {
            assert_eq!(
                pauses.len(),
                1,
                "{context}: the policy must intercept before commit projection; failures={failures:?}"
            );
            assert!(failures.is_empty(), "{context}: {failures:?}");
            native
                .start(moli_core::RendererPageCommand::DevTools(
                    RendererDevToolsPageCommand::FailPendingSubresourceFetch {
                        internal_id: pauses[0],
                        error_text: "test cleanup".into(),
                    },
                ))
                .unwrap()
                .wait()
                .await
                .unwrap()
                .into_unit_reply()
                .unwrap();
        }
        LateRequestPolicy::DisableFetch
        | LateRequestPolicy::BlockUrls
        | LateRequestPolicy::RestoreCache => {
            assert!(
                pauses.is_empty(),
                "{context}: the policy must not leave interception enabled"
            );
            let expected = match policy {
                LateRequestPolicy::BlockUrls => "net::ERR_BLOCKED_BY_CLIENT",
                _ => "Network emulation offline",
            };
            assert_eq!(
                failures,
                [expected],
                "{context}: the effective native policy must match the ACK"
            );
        }
    }
}

#[tokio::test]
async fn stale_replacement_completion_keeps_newer_document_parser_handoff() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let CommitFixture {
                ctx,
                token,
                navigation,
                prepared,
                ..
            } = commit_fixture(true).await;
            let commit = crate::conn::PreparedDocumentCommitState::new();
            let mut driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
            let loaded = commit
                .commit_using(&mut driver, token.clone(), &navigation, prepared)
                .await
                .unwrap();
            let previous_agent = ctx.with_fixture(|conn| {
                conn.loaded_page_mut_for_owner(&navigation.protocol_scope())
                    .unwrap()
                    .renderer_devtools_agent_token()
            });
            let stale_completion = commit.complete(token, navigation.clone(), Ok(loaded));
            let successor = ctx.with_fixture(|conn| {
                conn.start_document_navigation_for_owner(
                    &navigation.protocol_scope(),
                    "LID-newer".into(),
                )
                .unwrap()
            });
            let mut newer = navigation.clone();
            newer.loader_id = successor.loader_id.clone();
            newer.requested_url =
                Url::parse("data:text/html,<!doctype html><title>newer-document</title>").unwrap();
            let job = ctx.with_fixture(|conn| {
                conn.background_navigation_load_job_for_navigation(
                    &successor,
                    &newer,
                    Default::default(),
                    None,
                )
                .unwrap()
            });
            let (prepared, _) = job.run(None).await;
            let NavigationLoadOutcome::ResponseCommitReady(prepared) = prepared.unwrap() else {
                panic!("newer background response must retain its DocumentCommit boundary");
            };
            let next_commit = crate::conn::PreparedDocumentCommitState::new();
            let loaded = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                next_commit.commit_using(&mut driver, successor.clone(), &newer, *prepared),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(
                loaded
                    .page_creation_artifacts
                    .lifecycle_snapshot
                    .load
                    .is_none()
            );
            let newer_agent = ctx.with_fixture(|conn| {
                conn.loaded_page_mut_for_owner(&newer.protocol_scope())
                    .unwrap()
                    .renderer_devtools_agent_token()
            });
            assert_ne!(newer_agent, previous_agent);
            let mut output = crate::conn::CommandDispatchContext::default();
            let (mut context, _) = crate::conn::CommandWorkflowContext::take_from(
                &mut output,
                None,
                Some("SID-1".into()),
            );
            let stale = context
                .with_state(&mut driver, move |state, context| {
                    state.prepare_navigation_protocol_completion(stale_completion, context)
                })
                .unwrap();
            stale
                .run_into_context(&mut driver, &mut context)
                .await
                .unwrap();
            let retained = ctx
                .with_fixture(|conn| {
                    let page = conn
                        .loaded_page_mut_for_owner(&newer.protocol_scope())
                        .unwrap();
                    assert_eq!(page.renderer_devtools_agent_token(), newer_agent);
                    page.take_committed_document_post_response_continuation()
                })
                .expect("a stale completion must not release the newer adopted Document's parser");
            assert!(ctx.with_fixture(|conn| {
                conn.accepts_pending_document_navigation_for_owner(
                    &newer.protocol_scope(),
                    &successor,
                )
            }));
            retained.release();
        })
        .await;
}

#[tokio::test]
async fn superseded_adopted_replacement_releases_its_parser_before_beforeunload() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mut ctx, initial, mut navigation) = super::navigation_error::navigation_fixture();
            ctx.with_fixture(|conn| {
                conn.finish_renderer_document_navigation_for_owner(
                    &navigation.protocol_scope(),
                    &initial,
                )
                .unwrap();
                conn.clear_pending_document_navigation_for_owner_if_loader_matches(
                    &navigation.protocol_scope(),
                    &initial.loader_id,
                );
            });
            ctx.install_navigation_fixture_for_session_owner("about:blank", Some("SID-1"))
                .await;
            let token = ctx.with_fixture(|conn| {
                conn.start_document_navigation_for_owner(
                    &navigation.protocol_scope(),
                    navigation.loader_id.clone(),
                )
                .unwrap()
            });
            navigation.requested_url = Url::parse(
                "data:text/html,<!doctype html><title>adopted-before-publication</title>",
            )
            .unwrap();
            let job = ctx.with_fixture(|conn| {
                conn.background_navigation_load_job_for_navigation(
                    &token,
                    &navigation,
                    Default::default(),
                    None,
                )
                .unwrap()
            });
            let (prepared, _) = job.run(None).await;
            let NavigationLoadOutcome::ResponseCommitReady(prepared) = prepared.unwrap() else {
                panic!("background job must retain its native DocumentCommit boundary");
            };
            let old_agent = ctx.with_fixture(|conn| {
                conn.loaded_page_mut_for_owner(&navigation.protocol_scope())
                    .unwrap()
                    .renderer_devtools_agent_token()
            });
            let commit = crate::conn::PreparedDocumentCommitState::new();
            let mut driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
            let loaded = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                commit.commit_using(&mut driver, token.clone(), &navigation, *prepared),
            )
            .await
            .expect("native replacement must be adopted before supersession")
            .unwrap();
            assert!(
                loaded
                    .page_creation_artifacts
                    .lifecycle_snapshot
                    .load
                    .is_none()
            );
            let adopted_agent = ctx.with_fixture(|conn| {
                conn.loaded_page_mut_for_owner(&navigation.protocol_scope())
                    .unwrap()
                    .renderer_devtools_agent_token()
            });
            assert_ne!(adopted_agent, old_agent);
            let completion = commit.complete(token, navigation.clone(), Ok(loaded));
            let successor = ctx.with_fixture(|conn| {
                conn.start_document_navigation_for_owner(
                    &navigation.protocol_scope(),
                    "LID-successor".into(),
                )
                .unwrap()
            });
            let mut output = crate::conn::CommandDispatchContext::default();
            let (mut context, _) = crate::conn::CommandWorkflowContext::take_from(
                &mut output,
                None,
                Some("SID-1".into()),
            );
            let stale = context
                .with_state(&mut driver, move |state, context| {
                    state.prepare_navigation_protocol_completion(completion, context)
                })
                .unwrap();
            assert!(stale.source_terminal_is_retained());
            stale
                .run_into_context(&mut driver, &mut context)
                .await
                .unwrap();

            let pending = ctx.with_fixture(|conn| {
                conn.loaded_page_mut_for_owner(&navigation.protocol_scope())
                    .unwrap()
                    .start_check_main_document_beforeunload()
                    .unwrap()
            });
            let completed =
                tokio::time::timeout(std::time::Duration::from_secs(10), pending.wait())
                    .await
                    .expect("a stale adopted navigation must release its parser handoff")
                    .unwrap();
            assert_eq!(completed.bool_reply_value(), Some(true));
            ctx.with_fixture(|conn| {
                assert_eq!(
                    conn.loaded_page_mut_for_owner(&navigation.protocol_scope())
                        .unwrap()
                        .renderer_devtools_agent_token(),
                    adopted_agent
                );
                assert!(conn.accepts_pending_document_navigation_for_owner(
                    &navigation.protocol_scope(),
                    &successor,
                ));
            });
        })
        .await;
}
