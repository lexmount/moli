use moli_core::{
    PageId, RendererDocumentLifecycleIdentity, RendererOutputCursor, RendererOutputFence,
    RendererOutputItem, RendererOutputPublication, RendererOutputRecord,
    RendererOutputStreamControl, RendererOutputStreamIdentity, RendererOutputTransportMessage,
    RendererProtocolObservation, RendererRuntimeInspectorAsyncCompletion,
    page::{
        RendererDocumentLifecycleEvent, RendererDocumentLifecycleEventKind,
        RendererDocumentLifecycleMilestone, RendererDocumentToken, RendererFrameToken,
        RendererLifecycleEpoch,
    },
};
use moli_protocol::{
    BackgroundProtocolEvent, CdpConnection, CdpSchedulerEvent, ProtocolSchedulerWork,
    automation::{
        AutomationCommand, AutomationContext, AutomationEvent, AutomationResult,
        BrowserDownloadWillBeginEvent, DevToolsCreateTargetCommand, DevToolsFrameId,
        DevToolsLoaderId, DevToolsNavigationWait, DevToolsNetworkResourceType, DevToolsRequestId,
        DevToolsSessionId, DevToolsTargetId, FrontendProtocol, NavigationFrameEvent,
        NavigationFrameEventKind, NetworkRequestEvent,
    },
    conn::RuntimeInspectorResponseReady,
    test_support::{
        arm_background_navigation_request,
        root_frame_stopped_loading_work as make_root_frame_stopped_loading_work,
        root_frame_stopped_loading_work_for_target, settle_background_navigation_request,
    },
};
use moli_protocol_cdp_defs::LocalCdpEvent;
use serde_json::json;

use super::{
    CdpScheduler, ForegroundNavigationNetworkBarrier, ProtocolOutputSequence,
    ProtocolSchedulerStep, ReadyProtocolTurn, SchedulerQueues, WorkQueue,
    devtools_navigation_lifecycle_milestone, drain_pending_background_events,
    page_screencast_interval,
};

#[test]
fn screencast_interval_respects_configured_milliseconds() {
    assert_eq!(
        page_screencast_interval(1000, 1),
        std::time::Duration::from_secs(1)
    );
    assert_eq!(
        page_screencast_interval(1000, 3),
        std::time::Duration::from_secs(3)
    );

    assert_eq!(
        page_screencast_interval(17, 1),
        std::time::Duration::from_millis(17)
    );
    assert_eq!(
        page_screencast_interval(17, 3),
        std::time::Duration::from_millis(51)
    );
    assert_eq!(
        page_screencast_interval(u32::MAX, 2),
        std::time::Duration::from_millis(8_589_934_590),
        "multiplying the millisecond interval must not overflow u32"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn screencast_awaiting_ack_and_stopped_generation_have_no_capture_work() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use moli_core::{
                LayoutPolicy, OptionalResourceFetchMask, runtime::NavigationRuntimeConfig,
            };
            use moli_protocol::{CdpInitialStoragePartition, PageScreencastSubscriptionStatus};

            async fn command(
                scheduler: &mut CdpScheduler,
                receivers: &mut super::CdpSchedulerEventReceivers,
                message: serde_json::Value,
            ) -> serde_json::Value {
                let id = message["id"].as_u64().expect("command ID");
                let session_id = message.get("sessionId").cloned();
                let output = scheduler
                    .execute_internal_protocol_message(receivers, message)
                    .await
                    .unwrap_or_else(|failure| {
                        let (prefix, error) = failure.into_parts();
                        panic!(
                            "command {id} failed: {error:?}; projected prefix: {:?}",
                            prefix.into_messages()
                        );
                    });
                let messages = output.into_messages();
                let responses = messages
                    .iter()
                    .filter(|message| message["id"].as_u64() == Some(id))
                    .collect::<Vec<_>>();
                assert_eq!(responses.len(), 1, "command {id}: {messages:#?}");
                let response = responses[0];
                assert_eq!(response.get("sessionId"), session_id.as_ref());
                assert!(response.get("error").is_none(), "{response:#?}");
                response.get("result").expect("command result").clone()
            }

            let config = NavigationRuntimeConfig::new(
                moli_fetch::FetchConfig::default(),
                OptionalResourceFetchMask::NONE,
                true,
                LayoutPolicy::Realtime,
            );
            let (mut scheduler, mut receivers) =
                CdpScheduler::new_with_initial_state_runtime_config(
                    CdpInitialStoragePartition::memory(),
                    config,
                );
            // Target creation materializes a real initial Document. The registration
            // and AwaitingAck state below come from actual commands and capture.
            let created = command(
                &mut scheduler,
                &mut receivers,
                json!({"id": 1, "method": "Target.createTarget", "params": {"url": "about:blank"}}),
            )
            .await;
            let target_id = created["targetId"].as_str().expect("created target");
            let attached = command(
                &mut scheduler,
                &mut receivers,
                json!({"id": 2, "method": "Target.attachToTarget", "params": {
                    "targetId": target_id, "flatten": true,
                }}),
            )
            .await;
            let session_id = attached["sessionId"].as_str().expect("attached session");
            command(
        &mut scheduler,
        &mut receivers,
        json!({"id": 3, "method": "Emulation.setDeviceMetricsOverride", "sessionId": session_id,
            "params": {"width": 8, "height": 8, "deviceScaleFactor": 1, "mobile": false}}),
    )
    .await;
            command(
                &mut scheduler,
                &mut receivers,
                json!({"id": 4, "method": "Page.startScreencast", "sessionId": session_id,
            "params": {"format": "png", "maxWidth": 8, "maxHeight": 8, "everyNthFrame": 3}}),
            )
            .await;

            let session_key = Some(session_id.to_owned());
            assert_eq!(scheduler.page_screencasts.len(), 1);
            let registration = scheduler.page_screencasts[&session_key]
                .registration
                .clone();
            assert_eq!(registration.session_id(), Some(session_id));
            assert_eq!(
                scheduler
                    .state
                    .with_state(|state| state.page_screencast_subscription_status(&registration))
                    .expect("live protocol actor state"),
                PageScreencastSubscriptionStatus::Ready
            );
            let first_due = scheduler
                .next_page_screencast_deadline()
                .expect("first capture deadline");
            let capture_started = first_due + std::time::Duration::from_millis(100);
            let mut captures = scheduler.start_due_page_screencast_captures(capture_started);
            assert_eq!(
                captures.len(),
                1,
                "the real first capture must be submitted"
            );
            assert_eq!(
                scheduler
                    .state
                    .with_state(|state| state.page_screencast_subscription_status(&registration))
                    .expect("live protocol actor state"),
                PageScreencastSubscriptionStatus::CaptureInProgress
            );
            let completed = captures.pop().expect("first pending capture").wait().await;
            let interval =
                std::time::Duration::from_millis(u64::from(scheduler.page_screencast_interval_ms))
                    * 3;
            let next_due = first_due + interval;
            let emitted_at = next_due + std::time::Duration::from_millis(10);
            let frame = scheduler
                .complete_page_screencast_capture(completed, emitted_at)
                .expect("the first actual capture must produce a frame");
            assert_eq!(frame.session_id, session_key);
            assert_eq!(frame.generation, registration.generation());
            let event = frame.event.into_protocol_message();
            assert_eq!(event["sessionId"], session_id);
            assert_eq!(event["method"], "Page.screencastFrame");
            assert_eq!(event["params"]["sessionId"], registration.generation());
            assert!(
                event["params"]["data"]
                    .as_str()
                    .is_some_and(|data| !data.is_empty())
            );
            scheduler.note_page_screencast_frame_emitted(
                &frame.session_id,
                frame.generation,
                frame.visual_state,
            );

            assert_eq!(
                scheduler
                    .state
                    .with_state(|state| state.page_screencast_subscription_status(&registration))
                    .expect("live protocol actor state"),
                PageScreencastSubscriptionStatus::AwaitingAck
            );
            assert!(scheduler.next_page_screencast_deadline().is_none());
            assert_eq!(
                scheduler.page_screencasts.len(),
                1,
                "keep the live subscription"
            );
            let blocked_due = scheduler.page_screencasts[&session_key].next_due_at;
            assert_eq!(blocked_due, next_due);
            let far_due = emitted_at + std::time::Duration::from_secs(3600);
            assert!(blocked_due <= far_due);
            // This is an explicit scheduler poll input, not elapsed wall time. Even
            // an overdue live subscription cannot submit work before its frame ACK.
            assert!(
                scheduler
                    .start_due_page_screencast_captures(far_due)
                    .is_empty()
            );
            assert_eq!(scheduler.page_screencasts.len(), 1);
            assert_eq!(
                scheduler.page_screencasts[&session_key].next_due_at,
                blocked_due
            );
            assert_eq!(
                scheduler
                    .state
                    .with_state(|state| state.page_screencast_subscription_status(&registration))
                    .expect("live protocol actor state"),
                PageScreencastSubscriptionStatus::AwaitingAck
            );
            assert!(scheduler.next_page_screencast_deadline().is_none());

            command(
                &mut scheduler,
                &mut receivers,
                json!({"id": 5, "method": "Page.screencastFrameAck", "sessionId": session_id,
                    "params": {"sessionId": registration.generation()}}),
            )
            .await;
            assert_eq!(scheduler.next_page_screencast_deadline(), Some(next_due));

            let mut captures = scheduler.start_due_page_screencast_captures(far_due);
            assert_eq!(captures.len(), 1, "skip missed intervals");
            let next_due = far_due + interval;
            let completed = captures.pop().expect("overdue capture").wait().await;
            assert!(
                scheduler
                    .complete_page_screencast_capture(
                        completed,
                        far_due + std::time::Duration::from_millis(5),
                    )
                    .is_none(),
                "the page has no new visual state"
            );
            assert_eq!(scheduler.next_page_screencast_deadline(), Some(next_due));

            command(
        &mut scheduler,
        &mut receivers,
        json!({"id": 6, "method": "Page.stopScreencast", "sessionId": session_id, "params": {}}),
    )
    .await;
            assert_eq!(
                scheduler
                    .state
                    .with_state(|state| state.page_screencast_subscription_status(&registration))
                    .expect("live protocol actor state"),
                PageScreencastSubscriptionStatus::Inactive
            );
            assert!(scheduler.next_page_screencast_deadline().is_none());
            assert!(scheduler.page_screencasts.is_empty());

            command(
                &mut scheduler,
                &mut receivers,
                json!({"id": 7, "method": "Page.screencastFrameAck", "sessionId": session_id,
            "params": {"sessionId": registration.generation()}}),
            )
            .await;
            assert_eq!(
                scheduler
                    .state
                    .with_state(|state| state.page_screencast_subscription_status(&registration))
                    .expect("live protocol actor state"),
                PageScreencastSubscriptionStatus::Inactive
            );
            assert!(scheduler.next_page_screencast_deadline().is_none());
            assert!(scheduler.page_screencasts.is_empty());
            assert!(
                scheduler
                    .start_due_page_screencast_captures(far_due)
                    .is_empty()
            );
            assert!(scheduler.page_screencasts.is_empty());

            let closed = command(
                &mut scheduler,
                &mut receivers,
                json!({"id": 8, "method": "Target.closeTarget", "params": {"targetId": target_id}}),
            )
            .await;
            assert_eq!(closed["success"], true);
        })
        .await;
}

#[test]
fn navigation_wait_maps_only_observable_document_milestones() {
    use moli_core::page::RendererDocumentLifecycleMilestone;

    assert_eq!(
        devtools_navigation_lifecycle_milestone(Some(DevToolsNavigationWait::DomContentLoaded)),
        Some(RendererDocumentLifecycleMilestone::DomContentLoaded)
    );
    assert_eq!(
        devtools_navigation_lifecycle_milestone(Some(DevToolsNavigationWait::Load)),
        Some(RendererDocumentLifecycleMilestone::Load)
    );
    assert_eq!(
        devtools_navigation_lifecycle_milestone(Some(DevToolsNavigationWait::None)),
        None
    );
    assert_eq!(devtools_navigation_lifecycle_milestone(None), None);
}

#[tokio::test]
async fn dialog_handling_reaches_its_owner_during_pending_document_admission() {
    let mut conn = CdpConnection::new();
    let navigation = arm_background_navigation_request(&mut conn, "LOADER-dialog-control");
    let target = navigation.target_id().to_owned();
    let (mut scheduler, protocol_work_completion_rx) = CdpScheduler::new(conn);
    let mut receivers = super::CdpSchedulerEventReceivers {
        state_events_ready: Default::default(),
        protocol_work_completion_rx,
        document_activity_completion_rx: tokio::sync::mpsc::unbounded_channel().1,
        background_event_rx: tokio::sync::mpsc::unbounded_channel().1,
        background_navigation_completion_rx: tokio::sync::mpsc::unbounded_channel().1,
        renderer_publication_rx: moli_core::renderer_output_transport_channel().1,
    };
    let (ready, _ready_rx) = tokio::sync::mpsc::unbounded_channel();
    let command = AutomationCommand::HandleJavaScriptDialog(
        moli_protocol::automation::DevToolsHandleJavaScriptDialogCommand {
            context: AutomationContext {
                protocol: FrontendProtocol::WebDriverBidi,
                session_id: None,
                target_id: Some(target.clone().into()),
                browser_context_id: None,
            },
            accept: true,
            prompt_text: Some(String::new()),
        },
    );
    let progress = scheduler
        .start_owned_automation_command_progress(&mut receivers, &ready, command, None)
        .await
        .expect("handling an existing dialog must not wait for a replacement Document");
    let super::AutomationCommandProgress::Complete(execution) = progress else {
        panic!("dialog handling is a finite owner operation");
    };
    assert_eq!(
        execution.result.unwrap_err().kind,
        moli_protocol::automation::DevToolsErrorKind::NoSuchAlert,
        "the real handler must check the target's dialog even while navigation is pending"
    );
    assert!(
        scheduler
            .state
            .with_state(|state| state.has_inflight_background_navigation_for_target(&target))
            .unwrap()
    );
    assert!(!navigation.is_cancelled());
}

fn classic_alert_command(operation: &str, context: AutomationContext) -> AutomationCommand {
    use moli_protocol::automation::{
        DevToolsGetJavaScriptDialogCommand, DevToolsHandleJavaScriptDialogCommand,
        DevToolsSetJavaScriptDialogPromptTextCommand,
    };
    match operation {
        "get" => {
            AutomationCommand::GetJavaScriptDialog(DevToolsGetJavaScriptDialogCommand { context })
        }
        "set" => AutomationCommand::SetJavaScriptDialogPromptText(
            DevToolsSetJavaScriptDialogPromptTextCommand {
                context,
                prompt_text: "Classic text".to_owned(),
            },
        ),
        "accept" | "dismiss" => {
            AutomationCommand::HandleJavaScriptDialog(DevToolsHandleJavaScriptDialogCommand {
                context,
                accept: operation == "accept",
                prompt_text: None,
            })
        }
        _ => panic!("unknown alert operation"),
    }
}

#[tokio::test]
async fn classic_alert_wait_is_interrupted_by_a_dialog_not_by_a_blanket_exemption() {
    use moli_core::page::{
        RendererJavaScriptDialogCompletion, RendererJavaScriptDialogId,
        RendererJavaScriptDialogSource, RendererPendingJavaScriptDialog,
    };
    for operation in ["get", "set", "accept", "dismiss"] {
        for dialog_already_open in [false, true] {
            let mut conn = CdpConnection::new();
            let navigation = arm_background_navigation_request(&mut conn, "LOADER-classic-alert");
            let context = AutomationContext {
                protocol: FrontendProtocol::WebDriverClassic,
                session_id: None,
                target_id: Some(navigation.target_id().into()),
                browser_context_id: None,
            };
            let completion = RendererJavaScriptDialogCompletion::pending();
            let page_id = PageId::new_for_testing(77);
            let dialog = RendererPendingJavaScriptDialog::new(
                RendererJavaScriptDialogId::new(1),
                RendererDocumentLifecycleIdentity {
                    frame: RendererFrameToken { page_id },
                    document: RendererDocumentToken::new_for_testing(page_id, 1),
                    epoch: RendererLifecycleEpoch(1),
                },
                RendererJavaScriptDialogSource::RootFrame,
                "about:blank".to_owned(),
                "prompt".to_owned(),
                "Classic prompt".to_owned(),
                String::new(),
                Some(completion.clone()),
            );
            let (mut scheduler, protocol_work_completion_rx) = CdpScheduler::new(conn);
            let state = scheduler.state.handle();
            let (document_tx, document_activity_completion_rx) =
                tokio::sync::mpsc::unbounded_channel();
            let (background_tx, background_event_rx) = tokio::sync::mpsc::unbounded_channel();
            let (navigation_tx, background_navigation_completion_rx) =
                tokio::sync::mpsc::unbounded_channel();
            let (renderer_tx, renderer_publication_rx) =
                moli_core::renderer_output_transport_channel();
            let ready = scheduler.state.scheduler_events_ready();
            let mut receivers = super::CdpSchedulerEventReceivers {
                state_events_ready: ready.clone(),
                protocol_work_completion_rx,
                document_activity_completion_rx,
                background_event_rx,
                background_navigation_completion_rx,
                renderer_publication_rx,
            };
            let install = || {
                state
                    .with_state(|state| {
                        state.push_page_javascript_dialog_for_test(&context, dialog);
                    })
                    .unwrap();
                ready.notify_one();
            };
            let command = classic_alert_command(operation, context.clone());
            let execution = if dialog_already_open {
                install();
                let wait = scheduler
                    .execute_automation_command_with_external_load_wait_and_document_residence(
                        &mut receivers,
                        command,
                        Some(std::time::Duration::ZERO),
                        None,
                    );
                tokio::pin!(wait);
                match futures_util::poll!(&mut wait) {
                    std::task::Poll::Ready(execution) => execution.execution.result,
                    std::task::Poll::Pending => {
                        panic!("{operation} must reach the existing prompt")
                    }
                }
            } else {
                let wait = scheduler
                    .execute_automation_command_with_external_load_wait(&mut receivers, command);
                tokio::pin!(wait);
                assert!(
                    futures_util::poll!(&mut wait).is_pending(),
                    "{operation} must still wait when no prompt exists"
                );
                install();
                match futures_util::poll!(&mut wait) {
                    std::task::Poll::Ready(execution) => execution,
                    std::task::Poll::Pending => {
                        panic!("{operation} must recheck the prompt during navigation wait")
                    }
                }
            };
            let result = execution.expect("finite alert operation");
            if operation == "get" {
                let AutomationResult::JavaScriptDialog(dialog) = result else {
                    panic!("dialog result")
                };
                assert_eq!(dialog.message, "Classic prompt");
            } else {
                assert!(matches!(result, AutomationResult::Empty));
            }
            assert!(
                state
                    .with_state(|state| state
                        .has_inflight_background_navigation_for_target(navigation.target_id()))
                    .unwrap()
            );
            assert!(!navigation.is_cancelled());
            if matches!(operation, "get" | "set") {
                let execution = scheduler
                    .execute_automation_command_with_external_load_wait(
                        &mut receivers,
                        classic_alert_command("accept", context),
                    )
                    .await;
                execution.unwrap();
            }
            let response = completion.wait();
            assert_eq!(response.accepted, operation != "dismiss");
            assert_eq!(
                response.user_input,
                if operation == "set" {
                    "Classic text"
                } else {
                    ""
                }
            );
            assert!(!completion.finish(false, String::new()));
            drop((document_tx, background_tx, navigation_tx, renderer_tx));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn classic_alert_navigation_deadline_stops_only_the_timed_out_navigation() {
    use std::time::Duration;

    tokio::task::LocalSet::new().run_until(async {
        for operation in ["get", "set", "accept", "dismiss"] {
            for duration in [Duration::ZERO, Duration::from_millis(200)] {
                let mut conn = CdpConnection::new();
                let navigation = arm_background_navigation_request(&mut conn, "LOADER-alert-timeout");
                let context = AutomationContext {
                    protocol: FrontendProtocol::WebDriverClassic,
                    session_id: None,
                    target_id: Some(navigation.target_id().into()),
                    browser_context_id: None,
                };
                let (mut scheduler, protocol_work_completion_rx) = CdpScheduler::new(conn);
                let (document_tx, document_activity_completion_rx) = tokio::sync::mpsc::unbounded_channel();
                let (background_tx, background_event_rx) = tokio::sync::mpsc::unbounded_channel();
                let (navigation_tx, background_navigation_completion_rx) = tokio::sync::mpsc::unbounded_channel();
                let (renderer_tx, renderer_publication_rx) = moli_core::renderer_output_transport_channel();
                let marker = json!({
                    "method": "Runtime.consoleAPICalled",
                    "params": {"type": "log", "args": [], "executionContextId": 1,
                               "timestamp": 0, "marker": "before-alert-deadline"}
                });
                if !duration.is_zero() {
                    background_tx.send(BackgroundProtocolEvent::immediate_event(
                        LocalCdpEvent::RuntimeConsoleApiCalled, marker["params"].clone(), None,
                    )).unwrap();
                }
                let mut receivers = super::CdpSchedulerEventReceivers {
                    state_events_ready: scheduler.state.scheduler_events_ready(),
                    protocol_work_completion_rx,
                    document_activity_completion_rx,
                    background_event_rx,
                    background_navigation_completion_rx,
                    renderer_publication_rx,
                };
                let started = tokio::time::Instant::now();
                let execution = tokio::time::timeout(
                    duration + Duration::from_millis(1),
                    scheduler.execute_automation_command_with_external_load_wait_and_document_residence(
                        &mut receivers, classic_alert_command(operation, context), Some(duration), None,
                    ),
                ).await.expect("configured page-load deadline must end the wait without navigation input");
                assert_eq!(tokio::time::Instant::now() - started, duration);
                assert_eq!(execution.execution.protocol_output.events.iter().filter(|event| event.protocol_message()==Some(&marker)).count(), usize::from(!duration.is_zero()), "selected input output must survive the timeout and cleanup exactly once");
                assert_eq!(execution.execution.result.unwrap_err().kind, moli_protocol::automation::DevToolsErrorKind::Timeout);
                assert!(navigation.is_cancelled(), "timeout must stop the held request before returning");
                assert!(!scheduler.state.with_state(|state| state.has_inflight_background_navigation_for_target(navigation.target_id())).unwrap());
                drop((document_tx, background_tx, navigation_tx, renderer_tx));
            }
        }
    }).await;
}

#[tokio::test]
async fn classic_alert_timeout_does_not_wait_for_a_blocked_native_stop() {
    use std::time::Duration;

    tokio::task::LocalSet::new()
        .run_until(async {
            for operation in ["get", "set", "accept", "dismiss"] {
                let (mut scheduler, mut receivers) =
                    CdpScheduler::new_with_initial_state_runtime_config(
                        moli_protocol::CdpInitialStoragePartition::memory(),
                        moli_core::runtime::NavigationRuntimeConfig::new(
                            moli_fetch::FetchConfig::default(),
                            moli_core::OptionalResourceFetchMask::NONE,
                            true,
                            moli_core::LayoutPolicy::Lazy,
                        ),
                    );
                let context = AutomationContext {
                    protocol: FrontendProtocol::WebDriverClassic,
                    session_id: None,
                    target_id: Some(moli_protocol::DEFAULT_CDP_PAGE_TARGET_ID.into()),
                    browser_context_id: None,
                };
                let installed = scheduler
                    .execute_automation_command_with_protocol_messages(
                        &mut receivers,
                        AutomationCommand::Navigate(
                            moli_protocol::automation::DevToolsNavigateCommand {
                                context: context.clone(),
                                url: "about:blank".to_owned(),
                                referrer: None,
                                wait: DevToolsNavigationWait::Load,
                            },
                        ),
                    )
                    .await;
                installed.result.expect("fixture Page installed");
                let mut gate = scheduler
                    .state
                    .with_state(|state| state.hold_renderer_for_test(&context))
                    .unwrap();
                tokio::time::timeout(Duration::from_secs(30), gate.wait_until_entered())
                    .await
                    .unwrap();
                let navigation = scheduler
                    .state
                    .with_state(|state| {
                        state.arm_background_navigation_for_test(
                            moli_protocol::DEFAULT_CDP_PAGE_TARGET_ID,
                            "LOADER-blocked-native-stop",
                        )
                    })
                    .unwrap();

                tokio::time::pause();
                let duration = Duration::from_millis(200);
                let execution = tokio::time::timeout(
                    duration + Duration::from_millis(1),
                    scheduler
                        .execute_automation_command_with_external_load_wait_and_document_residence(
                            &mut receivers,
                            classic_alert_command(operation, context),
                            Some(duration),
                            None,
                        ),
                )
                .await
                .expect(
                    "alert timeout must return while both navigation and Native owner remain held",
                );
                tokio::time::resume();
                assert_eq!(
                    execution.execution.result.unwrap_err().kind,
                    moli_protocol::automation::DevToolsErrorKind::Timeout
                );
                assert!(navigation.is_cancelled());

                let successor = scheduler
                    .state
                    .with_state(|state| {
                        state.arm_background_navigation_for_test(
                            navigation.target_id(),
                            "LOADER-after-blocked-native-stop",
                        )
                    })
                    .unwrap();
                drop(gate);
                // Drive the supervised cleanup, rather than relying on an old
                // command waiter to keep polling it after its timeout response.
                let completed = tokio::time::timeout(
                    Duration::from_secs(30),
                    receivers.protocol_work_completion_rx.recv(),
                )
                .await
                .unwrap()
                .expect("Native cleanup remains supervised");
                let output = scheduler.complete_protocol_work(completed).unwrap();
                assert!(
                    scheduler.protocol_tasks.take_tasks().is_empty(),
                    "the stopped Page's cleanup must have completed"
                );
                assert!(
                    output.events.iter().all(|event| event
                        .protocol_message()
                        .is_none_or(|message| message.get("id").is_none())),
                    "late cleanup must not emit another command response"
                );
                assert!(
                    !successor.is_cancelled(),
                    "late cleanup must retain its original navigation identity"
                );
                assert!(
                    scheduler
                        .state
                        .with_state(|state| state
                            .has_inflight_background_navigation_for_target(successor.target_id()))
                        .unwrap()
                );
                assert!(
                    scheduler
                        .state
                        .with_state(|state| state.settle_background_navigation_for_test(&successor))
                        .unwrap()
                );
            }
        })
        .await;
}

fn navigation_started_automation_event() -> AutomationEvent {
    AutomationEvent::NavigationFrame(NavigationFrameEvent {
        target_id: DevToolsTargetId::from("TID-output"),
        frame_id: DevToolsFrameId::from("TID-output"),
        parent_frame_id: None,
        loader_id: Some(DevToolsLoaderId::from("LOADER-output")),
        url: "https://example.test/output".to_owned(),
        kind: NavigationFrameEventKind::StartedNavigating,
        frame_name: None,
        security_origin: None,
        secure_context_type: None,
    })
}

#[test]
fn protocol_output_sequence_preserves_background_event_sidecar() {
    let message = json!({
        "method": "Page.frameStartedNavigating",
        "params": {
            "frameId": "TID-output",
            "loaderId": "LOADER-output",
            "url": "https://example.test/output",
            "navigationType": "differentDocument"
        }
    });
    let automation_event = navigation_started_automation_event();

    let output = ProtocolOutputSequence::from_background_event(
        BackgroundProtocolEvent::inspector_message(message.clone(), Some(automation_event.clone())),
    );
    let mut events = output.into_background_events();
    let (actual_message, actual_automation_event) = events
        .pop()
        .expect("protocol output should keep event")
        .into_parts();

    assert_eq!(actual_message, message);
    assert_eq!(actual_automation_event, Some(automation_event));
}

#[test]
fn mixed_network_and_page_observations_keep_their_source_order() {
    let network = network_response_event(DevToolsNetworkResourceType::EventSource, "REQ-sse");
    let page_effect = download_will_begin_event("FRAME-nav", "download-after-load");
    let output =
        ProtocolOutputSequence::from_background_events(vec![network.clone(), page_effect.clone()]);

    assert_eq!(output.into_background_events(), vec![network, page_effect]);
}

fn download_will_begin_event(frame_id: &str, guid: &str) -> BackgroundProtocolEvent {
    BackgroundProtocolEvent::inspector_message(
        json!({
            "method": "Browser.downloadWillBegin",
            "params": {
                "frameId": frame_id,
                "guid": guid,
                "url": "https://example.test/download",
                "suggestedFilename": "download.bin"
            }
        }),
        Some(AutomationEvent::BrowserDownloadWillBegin(
            BrowserDownloadWillBeginEvent {
                frame_id: DevToolsFrameId::from(frame_id),
                guid: guid.to_owned(),
                url: "https://example.test/download".to_owned(),
                suggested_filename: "download.bin".to_owned(),
            },
        )),
    )
}

#[test]
fn navigation_download_observation_ignores_output_before_command_boundary() {
    let mut output = ProtocolOutputSequence::from_background_event(download_will_begin_event(
        "FRAME-nav",
        "old-download",
    ));
    let command_output_start = output.len();

    assert!(!output.contains_download_start_for_frame_since("FRAME-nav", command_output_start,));

    output.append(ProtocolOutputSequence::from_background_event(
        download_will_begin_event("FRAME-nav", "current-download"),
    ));
    assert!(output.contains_download_start_for_frame_since("FRAME-nav", command_output_start,));
}

#[test]
fn drain_pending_background_events_preserves_typed_sidecar() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let message = json!({
        "method": "Page.frameStartedNavigating",
        "params": {
            "frameId": "TID-output",
            "loaderId": "LOADER-output",
            "url": "https://example.test/output",
            "navigationType": "differentDocument"
        }
    });
    let automation_event = navigation_started_automation_event();
    tx.send(BackgroundProtocolEvent::inspector_message(
        message.clone(),
        Some(automation_event.clone()),
    ))
    .expect("background event receiver should be open");

    let output = drain_pending_background_events(&mut rx);
    let mut events = output.into_background_events();
    let (actual_message, actual_automation_event) = events
        .pop()
        .expect("renderer publication ingress should preserve event")
        .into_parts();

    assert_eq!(actual_message, message);
    assert_eq!(actual_automation_event, Some(automation_event));
}

fn runtime_response_ready_event(command_id: u64) -> BackgroundProtocolEvent {
    BackgroundProtocolEvent::runtime_inspector_response_ready(RuntimeInspectorResponseReady::new(
        command_id,
        None,
        Ok(
            RendererRuntimeInspectorAsyncCompletion::from_protocol_message(
                i32::try_from(command_id).expect("test command id should fit i32"),
                json!({
                    "id": command_id,
                    "result": {}
                }),
            ),
        ),
    ))
}

#[test]
fn protocol_output_loose_response_take_ignores_typed_runtime_response() {
    let mut output =
        ProtocolOutputSequence::from_background_event(runtime_response_ready_event(42));

    let events = output.take_protocol_events_with_id(42);

    assert!(
        events.is_empty(),
        "typed runtime responses must not be flattened by loose protocol response scans"
    );
    let Some((prefix, response)) = output.split_next_runtime_response_ready() else {
        panic!("typed runtime response should remain available for typed routing");
    };
    assert!(prefix.is_empty());
    assert_eq!(response.command_id(), 42);
}

#[test]
fn protocol_output_loose_response_split_ignores_typed_runtime_response() {
    let mut output = ProtocolOutputSequence::from_background_events(vec![
        runtime_response_ready_event(42),
        BackgroundProtocolEvent::inspector_message(
            json!({
                "id": 7,
                "result": {}
            }),
            None,
        ),
    ]);

    assert!(
        output
            .split_next_protocol_message_with_any_id(&[42])
            .is_none(),
        "typed runtime responses must not satisfy loose protocol response lookup"
    );
    let Some((mut prefix, command_id, event)) =
        output.split_next_protocol_message_with_any_id(&[7])
    else {
        panic!("ordinary protocol responses should still be found");
    };
    assert_eq!(command_id, 7);
    let message = event.into_protocol_message();
    assert_eq!(message["id"], json!(7));
    let Some((typed_prefix, response)) = prefix.split_next_runtime_response_ready() else {
        panic!("typed runtime response should stay in the prefix for typed routing");
    };
    assert!(typed_prefix.is_empty());
    assert_eq!(response.command_id(), 42);
}

fn network_response_event(
    resource_type: DevToolsNetworkResourceType,
    request_id: &str,
) -> BackgroundProtocolEvent {
    network_response_event_for_target(resource_type, request_id, "TID-nav")
}

fn network_response_event_for_target(
    resource_type: DevToolsNetworkResourceType,
    request_id: &str,
    target_id: &str,
) -> BackgroundProtocolEvent {
    let message = json!({
        "method": "Network.responseReceived",
        "params": {
            "requestId": request_id,
            "type": resource_type.as_cdp_type(),
            "response": {
                "url": "https://example.test/resource",
                "status": 200,
                "fromDiskCache": false
            }
        }
    });
    let automation_event = AutomationEvent::NetworkResponseStarted(NetworkRequestEvent {
        target_id: DevToolsTargetId::from(target_id),
        frame_id: Some(DevToolsFrameId::from("FRAME-nav")),
        request_id: DevToolsRequestId::from(request_id),
        loader_id: Some(DevToolsLoaderId::from("LOADER-nav")),
        url: "https://example.test/resource".to_owned(),
        document_url: None,
        method: None,
        request_headers: Vec::new(),
        request_body: None,
        request_initiator_type: None,
        bidi_request_initiator_type: None,
        redirect_response: None,
        redirect_has_extra_info: false,
        request_cookie_report: None,
        resource_type: Some(resource_type),
        timestamp: Some(1.0),
        wall_time: None,
        status: Some(200),
        status_text: None,
        response_headers: Vec::new(),
        response_mime_type: None,
        response_protocol: None,
        has_extra_info: false,
        encoded_data_length: Some(0),
        from_cache: false,
        fetch_request_id: None,
        error_text: None,
        loading_failed_canceled: false,
        blocked_intercepts: Vec::new(),
        network_id: None,

        auth_challenge: None,
    });
    BackgroundProtocolEvent::inspector_message(message, Some(automation_event))
}

fn network_request_event_for_target(
    resource_type: DevToolsNetworkResourceType,
    request_id: &str,
    target_id: &str,
) -> BackgroundProtocolEvent {
    let (_, Some(AutomationEvent::NetworkResponseStarted(mut network_event))) =
        network_response_event_for_target(resource_type, request_id, target_id).into_parts()
    else {
        unreachable!("network response fixture should retain its typed sidecar")
    };
    network_event.status = None;
    network_event.encoded_data_length = None;
    BackgroundProtocolEvent::inspector_message(
        json!({
            "method": "Network.requestWillBeSent",
            "params": {
                "requestId": request_id,
                "loaderId": "LOADER-nav",
                "type": resource_type.as_cdp_type(),
                "request": {
                    "url": "https://example.test/resource",
                    "method": "GET"
                }
            }
        }),
        Some(AutomationEvent::NetworkBeforeRequestSent(network_event)),
    )
}

fn network_finished_event_for_target(
    resource_type: DevToolsNetworkResourceType,
    request_id: &str,
    target_id: &str,
) -> BackgroundProtocolEvent {
    let (_, Some(AutomationEvent::NetworkResponseStarted(network_event))) =
        network_response_event_for_target(resource_type, request_id, target_id).into_parts()
    else {
        unreachable!("network response fixture should retain its typed sidecar")
    };
    BackgroundProtocolEvent::inspector_message(
        json!({
            "method": "Network.loadingFinished",
            "params": {
                "requestId": request_id,
                "timestamp": 2.0,
                "encodedDataLength": 0
            }
        }),
        Some(AutomationEvent::NetworkResponseCompleted(network_event)),
    )
}

#[test]
fn mixed_owner_protocol_output_retains_only_its_known_targets() {
    let mut conn = CdpConnection::new();
    let navigation = arm_background_navigation_request(&mut conn, "LOADER-known");
    let target_id = navigation.target_id().to_owned();
    let known = network_response_event_for_target(
        DevToolsNetworkResourceType::Xhr,
        "REQ-known",
        &target_id,
    );
    let owner = moli_protocol::ProtocolStateOwner::new(conn);
    assert_eq!(
        owner
            .with_state(|state| {
                ProtocolOutputSequence::from_background_event(known.clone())
                    .navigation_gate_target_ids(&state)
            })
            .unwrap(),
        std::slice::from_ref(&target_id)
    );

    let unresolved = BackgroundProtocolEvent::inspector_message(
        json!({
            "method": "Runtime.consoleAPICalled",
            "sessionId": "SID-missing",
            "params": {}
        }),
        None,
    );
    let mixed = ProtocolOutputSequence::from_background_events(vec![known, unresolved]);
    assert_eq!(
        owner
            .with_state(|state| mixed.navigation_gate_target_ids(&state))
            .unwrap(),
        [target_id],
        "an unresolved sibling does not expand a batch's exact Target ownership"
    );
}

fn output_request_ids(output: ProtocolOutputSequence) -> Vec<String> {
    output
        .into_background_events()
        .into_iter()
        .map(|event| {
            let (message, automation_event) = event.into_parts();
            assert!(
                automation_event.is_some(),
                "deferred background events must preserve typed sidecars"
            );
            message["params"]["requestId"]
                .as_str()
                .expect("network event request id")
                .to_owned()
        })
        .collect()
}

fn renderer_output_record(page_id: PageId, sequence: u64) -> RendererOutputRecord {
    RendererOutputRecord::new_for_test(RendererOutputItem::Observation(
        RendererProtocolObservation::DocumentLifecycle(RendererDocumentLifecycleEvent {
            frame: RendererFrameToken { page_id },
            document: RendererDocumentToken::new_for_testing(page_id, 1),
            epoch: RendererLifecycleEpoch(1),
            sequence,
            timestamp_micros: sequence,
            kind: RendererDocumentLifecycleEventKind::Milestone(
                RendererDocumentLifecycleMilestone::DomContentLoaded,
            ),
        }),
    ))
}

fn renderer_publication(page_id: PageId, sequence: u64) -> RendererOutputTransportMessage {
    let stream = RendererOutputStreamIdentity::new_page_for_protocol_test(page_id);
    RendererOutputPublication::new_for_test(
        RendererOutputCursor::new_for_test(stream, sequence),
        vec![renderer_output_record(page_id, sequence)],
    )
    .into()
}

fn unconstrained_renderer_publication(page_id: PageId) -> RendererOutputTransportMessage {
    renderer_publication(page_id, 1)
}

fn publication_cursor(publication: &RendererOutputTransportMessage) -> RendererOutputCursor {
    let RendererOutputTransportMessage::Publication(publication) = publication else {
        panic!("test fixture must contain one concrete publication");
    };
    publication.cursor()
}

fn root_document_lifecycle_identity(
    page_id: PageId,
    identity_value: u64,
) -> RendererDocumentLifecycleIdentity {
    RendererDocumentLifecycleIdentity {
        frame: RendererFrameToken { page_id },
        document: RendererDocumentToken::new_for_testing(page_id, identity_value),
        epoch: RendererLifecycleEpoch(identity_value),
    }
}

fn root_frame_stopped_loading_work(publish_sequence: u64, frame_id: &str) -> ProtocolSchedulerWork {
    make_root_frame_stopped_loading_work(
        publish_sequence,
        vec![Some("SID-nav".to_owned())],
        frame_id.to_owned(),
        format!("LOADER-{frame_id}"),
    )
}

#[test]
fn delayed_command_wake_cannot_hold_or_reorder_published_work() {
    use moli_protocol::CommandResponseFlushState;
    use moli_protocol::test_support::{
        command_output_with_scheduler_events, publish_protocol_work,
    };

    let mut conn = CdpConnection::new();
    let (permit, context) = conn.begin_command_response_flush_permit();
    publish_protocol_work(&mut conn, |sequence| {
        root_frame_stopped_loading_work(sequence, "FRAME-first")
    });
    let held_command = command_output_with_scheduler_events(conn.take_scheduler_events());
    publish_protocol_work(&mut conn, |sequence| {
        root_frame_stopped_loading_work(sequence, "FRAME-second")
    });
    let later_wake = conn.take_scheduler_events();
    assert!(matches!(
        later_wake.as_slice(),
        [CdpSchedulerEvent::ProtocolWorkReady]
    ));
    let (mut scheduler, _receivers) = CdpScheduler::new(conn);

    // The first command has not even materialized its output yet. A later
    // wake still admits both concrete publications, in their original order.
    scheduler.apply_scheduler_events(later_wake);
    let sequences = scheduler
        .queues
        .work_queue(WorkQueue::BrowserOutput)
        .iter()
        .map(|work| work.publish_sequence().get())
        .collect::<Vec<_>>();
    assert_eq!(sequences, [1, 2]);
    assert_eq!(context.state(), CommandResponseFlushState::Pending);
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::CompleteReadyResidence,
        "ordinary work has no blanket command-output dependency"
    );

    for _ in 0..2 {
        assert_eq!(
            scheduler.next_protocol_scheduler_step(),
            ProtocolSchedulerStep::CompleteReadyResidence
        );
        let _ = scheduler.complete_next_protocol_residence();
    }
    assert_eq!(scheduler.queues.protocol_residence_len(), 0);
    let super::CommandTaskStep::Complete(output) =
        scheduler.materialize_command_dispatch_step(held_command)
    else {
        panic!("the held command has a completed output plan");
    };
    assert_eq!(
        scheduler.queues.protocol_residence_len(),
        0,
        "a stale wake must not duplicate already consumed publications"
    );
    let (_, _, _, _, _, release) = output
        .with_output_release_permit(super::CommandOutputReleasePermit::new(permit, None))
        .into_parts();
    assert_eq!(context.state(), CommandResponseFlushState::Pending);
    assert!(
        scheduler
            .finish_command_dispatch_output_flush(release)
            .is_empty()
    );
    assert_eq!(context.state(), CommandResponseFlushState::Flushed);
}

#[test]
fn lifecycle_work_observes_only_its_existing_command_output_permit() {
    use moli_protocol::CommandResponseFlushState;
    use moli_protocol::test_support::publish_retired_target_termination_after_command_output;

    let mut conn = CdpConnection::new();
    let (first_permit, first) = conn.begin_command_response_flush_permit();
    let (second_permit, second) = conn.begin_command_response_flush_permit();
    publish_retired_target_termination_after_command_output(&mut conn, "TID-first", first.clone());
    publish_retired_target_termination_after_command_output(
        &mut conn,
        "TID-second",
        second.clone(),
    );
    let wake = conn.take_scheduler_events();
    let (mut scheduler, _receivers) = CdpScheduler::new(conn);
    scheduler.apply_scheduler_events(wake);
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::Wait
    );

    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::Wait
    );

    let _ = scheduler.finish_command_dispatch_output_flush(Some(
        super::CommandOutputReleasePermit::new(second_permit, None),
    ));
    assert_eq!(first.state(), CommandResponseFlushState::Pending);
    assert_eq!(second.state(), CommandResponseFlushState::Flushed);
    assert_eq!(
        ready_work(&scheduler),
        Some((WorkQueue::OwnerAction, 2)),
        "an independent target need not wait for an earlier command"
    );

    let _ = scheduler.complete_next_protocol_residence();
    assert_eq!(scheduler.queues.protocol_residence_len(), 1);
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::Wait
    );

    let _ = scheduler.finish_command_dispatch_output_flush(Some(
        super::CommandOutputReleasePermit::new(first_permit, None),
    ));
    assert_eq!(first.state(), CommandResponseFlushState::Flushed);
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::CompleteReadyResidence
    );

    let _ = scheduler.complete_next_protocol_residence();
    assert_eq!(scheduler.queues.protocol_residence_len(), 0);
}

#[tokio::test]
async fn abandoned_command_output_wakes_lifecycle_work_without_reporting_a_flush() {
    use futures_util::FutureExt as _;
    use moli_protocol::CommandResponseFlushState;
    use moli_protocol::test_support::publish_retired_target_termination_after_command_output;

    let mut conn = CdpConnection::new();
    let (permit, context) = conn.begin_command_response_flush_permit();
    publish_retired_target_termination_after_command_output(
        &mut conn,
        "TID-abandoned",
        context.clone(),
    );
    let wake = conn.take_scheduler_events();
    let (mut scheduler, _receivers) = CdpScheduler::new(conn);
    scheduler.apply_scheduler_events(wake);
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::Wait
    );
    let ready = scheduler.state.scheduler_events_ready();
    while ready.notified().now_or_never().is_some() {}

    std::thread::spawn(move || drop(permit)).join().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), ready.notified())
        .await
        .expect("abandoning the original permit wakes its scheduler dependency");
    assert_eq!(context.state(), CommandResponseFlushState::Cancelled);
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::CompleteReadyResidence
    );

    let _ = scheduler.complete_next_protocol_residence();
    assert_eq!(
        scheduler.queues.protocol_residence_len(),
        0,
        "abandonment must not leave cleanup parked forever"
    );
}

#[test]
fn command_dependent_retirement_does_not_block_its_targets_output() {
    use moli_protocol::test_support::{
        publish_protocol_work, publish_retired_target_termination_after_command_output,
    };
    for bounded_drain in [false, true] {
        let mut conn = CdpConnection::new();
        let (permit, context) = conn.begin_command_response_flush_permit();
        publish_retired_target_termination_after_command_output(
            &mut conn,
            "TID-held",
            context.clone(),
        );
        publish_protocol_work(&mut conn, |sequence| {
            root_frame_stopped_loading_work_for_target(
                sequence,
                vec![None],
                "BID-held".into(),
                "TID-held".into(),
                "FRAME-held".into(),
                "LOADER-held".into(),
            )
        });
        let wake = conn.take_scheduler_events();
        let (mut scheduler, _receivers) = CdpScheduler::new(conn);
        scheduler.apply_scheduler_events(wake);
        assert_eq!(
            ready_work(&scheduler),
            Some((WorkQueue::BrowserOutput, 2)),
            "a pending owner action cannot turn its command dependency into an output barrier"
        );
        if bounded_drain {
            let _ = scheduler.complete_bounded_protocol_work(|_| true, true);
        } else {
            let _ = scheduler.complete_next_protocol_residence();
        }
        assert_eq!(
            context.state(),
            moli_protocol::CommandResponseFlushState::Pending
        );
        assert_eq!(scheduler.queues.protocol_residence_len(), 1);
        assert!(
            scheduler
                .queues
                .work_queue(WorkQueue::OwnerAction)
                .front()
                .is_some_and(|work| work.publish_sequence().get() == 1)
        );
        let _ = scheduler.finish_command_dispatch_output_flush(Some(
            super::CommandOutputReleasePermit::new(permit, None),
        ));

        let _ = scheduler.complete_next_protocol_residence();
        assert_eq!(scheduler.queues.protocol_residence_len(), 0);
    }
}

/// Retain a real publication until its explicit cross-stream creation receipt.
fn hold_delivery(
    scheduler: &mut CdpScheduler,
    cursor: RendererOutputCursor,
) -> RendererOutputCursor {
    let creation = publication_cursor(&renderer_publication(PageId::new_for_testing(1234), 1));
    scheduler
        .queues
        .enqueue_pending_renderer_output_projection(creation);
    scheduler
        .queues
        .bind_renderer_delivery_predecessor(cursor, Some(creation));
    creation
}

fn release_delivery(scheduler: &mut CdpScheduler, creation: RendererOutputCursor) {
    assert!(
        scheduler
            .queues
            .complete_renderer_output_projection(creation, ProtocolOutputSequence::empty())
    );
    assert!(
        scheduler
            .try_deliver_renderer_output(creation)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn timers_and_load_use_their_own_stream_across_command_and_external_drains() {
    for timer_before_load in [false, true] {
        for through_command in [false, true] {
            let (mut scheduler, _) = CdpScheduler::new(CdpConnection::new());
            let first = publication_cursor(&renderer_publication(PageId::new_for_testing(7), 1));
            let second = RendererOutputCursor::new_for_test(first.stream(), 2);
            let peer = publication_cursor(&renderer_publication(PageId::new_for_testing(8), 1));
            let timer = json!({"method": "Runtime.consoleAPICalled"});
            let load = json!({"method": "Page.loadEventFired"});
            let expected = if timer_before_load {
                [timer, load]
            } else {
                [load, timer]
            };
            scheduler
                .queues
                .enqueue_pending_renderer_output_projection(first);
            scheduler.queues.enqueue_renderer_output_publication(
                second,
                ProtocolOutputSequence::from_messages(vec![expected[1].clone()]),
            );
            scheduler.queues.enqueue_renderer_output_publication(
                peer,
                ProtocolOutputSequence::from_messages(vec![json!({"id":24})]),
            );
            let drain = if through_command {
                scheduler.complete_ready_protocol_residences_after_command()
            } else {
                scheduler.complete_ready_protocol_residences_for_external_load_wait()
            };
            assert!(drain.is_empty());
            assert!(scheduler.try_deliver_renderer_output(second).is_none());
            assert_eq!(
                scheduler
                    .try_deliver_renderer_output(peer)
                    .unwrap()
                    .into_messages(),
                [json!({"id":24})]
            );
            assert!(scheduler.queues.complete_renderer_output_projection(
                first,
                ProtocolOutputSequence::from_messages(vec![expected[0].clone()])
            ));
            assert_eq!(
                scheduler
                    .complete_renderer_output_predecessor_before_runtime_response(
                        &RendererOutputFence::new_for_test(second)
                    )
                    .into_messages(),
                expected
            );
        }
    }
}

#[test]
fn pending_renderer_projection_keeps_its_position_while_peer_work_advances() {
    let (mut scheduler, _) = CdpScheduler::new(CdpConnection::new());
    let cursor = publication_cursor(&renderer_publication(PageId::new_for_testing(7), 1));
    scheduler
        .queues
        .enqueue_pending_renderer_output_projection(cursor);
    scheduler
        .queues
        .enqueue_protocol_work(observable_protocol_work(1));
    assert_eq!(ready_work(&scheduler), Some((WorkQueue::BrowserOutput, 1)));
    let _ = scheduler.complete_next_protocol_residence();
    assert_eq!(scheduler.queues.protocol_residence_len(), 1);
    assert!(scheduler.try_deliver_renderer_output(cursor).is_none());
}

#[test]
fn renderer_owner_work_waits_for_its_original_projection() {
    let (mut scheduler, _) = CdpScheduler::new(CdpConnection::new());
    let cursor = publication_cursor(&renderer_publication(PageId::new_for_testing(7), 1));
    scheduler
        .queues
        .enqueue_pending_renderer_output_projection(cursor);
    scheduler.queues.enqueue_protocol_work(
        moli_protocol::test_support::protocol_work_from_renderer_output(
            moli_protocol::test_support::retired_location_navigation_work_for_target(
                1,
                "BID-owner".into(),
                "TID-owner".into(),
                root_document_lifecycle_identity(PageId::new_for_testing(7), 1),
            ),
            cursor,
        ),
    );
    assert!(
        scheduler
            .complete_ready_protocol_residences_after_command()
            .is_empty()
    );
    assert_eq!(scheduler.next_ready_turn(), None);
    assert!(
        scheduler
            .queues
            .complete_renderer_output_projection(cursor, ProtocolOutputSequence::empty())
    );
    assert!(scheduler.try_deliver_renderer_output(cursor).is_some());
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::CompleteReadyResidence
    );
}

#[tokio::test]
async fn location_navigation_preserves_its_source_facts_behind_a_native_predecessor() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use moli_core::{
                LayoutPolicy, OptionalResourceFetchMask, runtime::NavigationRuntimeConfig,
            };

            let (mut scheduler, mut receivers) =
                CdpScheduler::new_with_initial_state_runtime_config(
                    moli_protocol::CdpInitialStoragePartition::memory(),
                    NavigationRuntimeConfig::new(
                        moli_fetch::FetchConfig::default(),
                        OptionalResourceFetchMask::NONE,
                        true,
                        LayoutPolicy::Lazy,
                    ),
                );
            let target_id = moli_protocol::DEFAULT_CDP_PAGE_TARGET_ID;
            let initial = scheduler
                .execute_automation_command_with_protocol_messages(
                    &mut receivers,
                    AutomationCommand::Navigate(
                        moli_protocol::automation::DevToolsNavigateCommand {
                            context: AutomationContext {
                                target_id: Some(target_id.into()),
                                protocol: FrontendProtocol::WebDriverClassic,
                                session_id: None,
                                browser_context_id: None,
                            },
                            url: "data:text/html,<title>original</title>".into(),
                            referrer: None,
                            wait: DevToolsNavigationWait::Load,
                        },
                    ),
                )
                .await;
            initial.result.expect("initial Page");
            let observation =
                json!({"method": "Page.frameStoppedLoading", "params": {"frameId": target_id}});
            let (source, frozen) = scheduler
                .state
                .with_state(|state| {
                    state.queue_location_navigation_with_a_document_fact_for_test(
                        target_id,
                        observation.clone(),
                    )
                })
                .unwrap();
            scheduler.queues.enqueue_renderer_output_publication(
                source,
                ProtocolOutputSequence::from_background_events(vec![frozen.clone()]),
            );
            let native_predecessor = hold_delivery(&mut scheduler, source);
            scheduler.apply_protocol_state_events();
            assert!(scheduler.try_deliver_renderer_output(source).is_none());

            // If the same-source location action was allowed through this gap,
            // let the real replacement revoke its predecessor Document's route.
            if let Some((WorkQueue::OwnerAction, _)) = ready_work(&scheduler) {
                let _ = scheduler.complete_next_protocol_residence();
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    while scheduler
                        .state
                        .with_state(|state| state.background_event_is_current(&frozen))
                        .unwrap()
                    {
                        let input = receivers.recv_interleaved_input().await.unwrap();
                        scheduler
                            .complete_interleaved_scheduler_input(&mut receivers, input)
                            .await
                            .unwrap_or_else(|failure| {
                                panic!("navigation progress: {:?}", failure.into_parts().1)
                            });
                    }
                })
                .await
                .expect("a wrongly admitted navigation replaces the source Document");
            }

            release_delivery(&mut scheduler, native_predecessor);
            assert_eq!(
                scheduler
                    .complete_renderer_output_predecessor_before_runtime_response(
                        &RendererOutputFence::new_for_test(source)
                    )
                    .into_messages(),
                [observation],
                "the original Document's accepted fact must reach the client before replacement"
            );
            assert!(matches!(
                ready_work(&scheduler),
                Some((WorkQueue::OwnerAction, _))
            ));
        })
        .await;
}

#[test]
fn cleanup_output_reaches_the_client_before_retirement() {
    use moli_protocol::test_support::bind_renderer_page_output_stream_to_retired_owner;

    let source = publication_cursor(&renderer_publication(PageId::new_for_testing(113), 1));
    let publication = renderer_publication(PageId::new_for_testing(117), 1);
    let native = publication_cursor(&publication);
    let mut conn = CdpConnection::new();
    let _navigation = arm_background_navigation_request(&mut conn, "LOADER-held-during-cleanup");
    bind_renderer_page_output_stream_to_retired_owner(&mut conn, native.stream());
    conn.admit_renderer_output(
        RendererOutputStreamControl::Opened {
            stream: native.stream(),
        }
        .into(),
    );
    let (mut scheduler, _receivers) = CdpScheduler::new(conn);
    scheduler
        .queues
        .enqueue_renderer_output_publication(source, ProtocolOutputSequence::empty());
    let cleanup = json!({"method":"Network.loadingFailed", "params":{"requestId":"closing-request", "type":"XHR"}});
    let cleanup_event = BackgroundProtocolEvent::inspector_message(cleanup.clone(), None);
    assert!(cleanup_event.should_wait_for_background_navigation_completion());
    scheduler
        .state
        .with_state(|state| {
            state.queue_page_close_with_cleanup_for_test(
                source,
                RendererOutputFence::new_for_test(native),
                cleanup_event,
            );
        })
        .unwrap();
    scheduler.apply_protocol_state_events();

    assert!(
        scheduler
            .try_deliver_renderer_output(source)
            .unwrap()
            .is_empty()
    );
    assert!(
        ready_work(&scheduler).is_none(),
        "a delivered source does not complete cleanup output"
    );
    scheduler
        .queues
        .enqueue_pending_renderer_output_projection(native);
    let native_delivery = hold_delivery(&mut scheduler, native);
    let prefix = scheduler.ingest_renderer_publication(publication);
    assert!(prefix.is_empty());
    assert!(
        ready_work(&scheduler).is_none(),
        "projected Native cleanup facts still owe delivery"
    );
    release_delivery(&mut scheduler, native_delivery);
    assert!(
        scheduler
            .try_deliver_renderer_output(native)
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        ready_work(&scheduler),
        Some((WorkQueue::BrowserOutput, _))
    ));
    assert_eq!(
        scheduler.complete_next_protocol_residence().into_messages(),
        [cleanup]
    );
    assert!(matches!(
        ready_work(&scheduler),
        Some((WorkQueue::OwnerAction, _))
    ));
}

#[test]
fn owner_result_keeps_its_batch_before_and_after_source_delivery() {
    for completed_early in [true, false] {
        let (mut scheduler, _) = CdpScheduler::new(CdpConnection::new());
        let source = publication_cursor(&renderer_publication(PageId::new_for_testing(119), 1));
        let fact = json!({"method": "Runtime.consoleAPICalled"});
        let result = json!({"method": "Runtime.bindingCalled"});
        let publish_result = |scheduler: &mut CdpScheduler| {
            scheduler
                .state
                .with_state(|state| {
                    state.publish_independent_result_for_test(
                        source,
                        BackgroundProtocolEvent::inspector_message(result.clone(), None),
                    );
                })
                .unwrap();
            scheduler.apply_protocol_state_events();
        };
        scheduler.queues.enqueue_renderer_output_publication(
            source,
            ProtocolOutputSequence::from_messages(vec![fact.clone()]),
        );
        if completed_early {
            publish_result(&mut scheduler);
            assert!(ready_work(&scheduler).is_none());
        }
        assert_eq!(
            scheduler
                .try_deliver_renderer_output(source)
                .unwrap()
                .into_messages(),
            [fact]
        );
        if !completed_early {
            publish_result(&mut scheduler);
        }
        assert!(matches!(
            ready_work(&scheduler),
            Some((WorkQueue::BrowserOutput, _))
        ));
        assert_eq!(
            scheduler.complete_next_protocol_residence().into_messages(),
            [result]
        );
        assert_eq!(scheduler.queues.protocol_residence_len(), 0);
    }
}

#[test]
fn complete_creation_delivery_blocks_child_across_specialized_drains() {
    let parent = publication_cursor(&renderer_publication(PageId::new_for_testing(7), 1));
    let child = publication_cursor(&renderer_publication(PageId::new_for_testing(8), 1));
    let (mut scheduler, _tasks) = CdpScheduler::new(CdpConnection::new());
    scheduler
        .queues
        .enqueue_pending_renderer_output_projection(parent);
    scheduler
        .queues
        .enqueue_pending_renderer_output_projection(child);
    scheduler
        .queues
        .bind_renderer_delivery_predecessor(child, Some(parent));
    assert!(scheduler.queues.complete_renderer_output_projection(
        parent,
        ProtocolOutputSequence::from_messages(vec![json!({"method":"Target.targetCreated"})])
    ));
    assert!(scheduler.queues.complete_renderer_output_projection(
        child,
        ProtocolOutputSequence::from_messages(vec![
            json!({"method":"Page.javascriptDialogOpening"})
        ])
    ));
    assert!(
        scheduler.try_deliver_renderer_output(child).is_none(),
        "projection is not delivery"
    );
    assert!(
        scheduler
            .complete_renderer_output_predecessor_before_runtime_response(
                &RendererOutputFence::new_for_test(child)
            )
            .is_empty()
    );
    assert_eq!(scheduler.queues.protocol_residence_len(), 2);
    let mut output = scheduler.try_deliver_renderer_output(parent).unwrap();
    output.append(scheduler.try_deliver_renderer_output(child).unwrap());
    assert_eq!(
        output.into_messages(),
        [
            json!({"method":"Target.targetCreated"}),
            json!({"method":"Page.javascriptDialogOpening"})
        ]
    );
    assert_eq!(scheduler.queues.protocol_residence_len(), 0);
}

#[test]
fn fenced_creation_stays_in_the_complete_source_publication() {
    use moli_core::{RendererOutputFence, RendererOutputStreamIdentity};
    use moli_protocol::test_support::{
        protocol_work_from_renderer_output, renderer_fenced_output_work,
    };
    let creation = moli_core::RendererOutputCursor::new_for_test(
        RendererOutputStreamIdentity::new_shared_worker_for_protocol_test(81),
        1,
    );
    let native = moli_core::RendererOutputCursor::new_for_test(
        RendererOutputStreamIdentity::new_shared_worker_for_protocol_test(82),
        1,
    );
    let child = moli_core::RendererOutputCursor::new_for_test(
        RendererOutputStreamIdentity::new_shared_worker_for_protocol_test(83),
        1,
    );
    let (mut scheduler, _receivers) = CdpScheduler::new(CdpConnection::new());
    scheduler
        .queues
        .enqueue_pending_renderer_output_projection(creation);
    scheduler
        .queues
        .complete_renderer_output_projection(creation, ProtocolOutputSequence::empty());
    scheduler
        .queues
        .enqueue_protocol_work(protocol_work_from_renderer_output(
            renderer_fenced_output_work(
                1,
                vec![BackgroundProtocolEvent::inspector_message(
                    json!({"method":"Target.targetCreated"}),
                    None,
                )],
                vec![RendererOutputFence::new_for_test(native)],
            ),
            creation,
        ));
    assert_eq!(
        scheduler.queues.protocol_residence_len(),
        1,
        "the original cursor owns all creation output"
    );
    assert!(
        scheduler.try_deliver_renderer_output(creation).is_none(),
        "an empty original cannot escape its fenced output"
    );
    scheduler
        .queues
        .enqueue_pending_renderer_output_projection(child);
    scheduler
        .queues
        .bind_renderer_delivery_predecessor(child, Some(creation));
    scheduler.queues.complete_renderer_output_projection(
        child,
        ProtocolOutputSequence::from_messages(vec![
            json!({"method":"Page.javascriptDialogOpening"}),
        ]),
    );
    assert!(scheduler.try_deliver_renderer_output(child).is_none());
    assert!(
        scheduler.try_deliver_renderer_output(creation).is_none(),
        "a real independent Native fence still holds creation"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn navigation_tail_waits_for_native_delivery_independently_of_source_facts() {
    use moli_protocol::test_support::{
        bind_renderer_page_output_stream_to_retired_owner, protocol_work_after_renderer_delivery,
        protocol_work_from_renderer_output, renderer_fenced_output_work,
    };
    tokio::task::LocalSet::new()
        .run_until(async {
            for source_attribution in [false, true] {
                for bounded_drain in [false, true] {
                    let source = publication_cursor(&unconstrained_renderer_publication(
                        PageId::new_for_testing(91),
                    ));
                    let native_publication =
                        unconstrained_renderer_publication(PageId::new_for_testing(92));
                    let native = publication_cursor(&native_publication);
                    let mut conn = CdpConnection::new();
                    bind_renderer_page_output_stream_to_retired_owner(&mut conn, native.stream());
                    conn.admit_renderer_output(
                        RendererOutputStreamControl::Opened {
                            stream: native.stream(),
                        }
                        .into(),
                    );
                    let (mut scheduler, mut completions) = CdpScheduler::new(conn);
                    scheduler.queues.enqueue_renderer_output_publication(
                        source,
                        ProtocolOutputSequence::from_messages(vec![
                            json!({"method":"CSS.styleSheetAdded"}),
                            json!({"method":"CSS.styleSheetRemoved"}),
                        ]),
                    );
                    scheduler
                        .queues
                        .enqueue_pending_renderer_output_projection(native);
                    scheduler
                        .queues
                        .append_renderer_output_projection(
                            native,
                            ProtocolOutputSequence::from_messages(vec![
                                json!({"method":"Tracing.dataCollected"}),
                            ]),
                        )
                        .unwrap();
                    let mut tail = protocol_work_after_renderer_delivery(
                        renderer_fenced_output_work(
                            1,
                            vec![BackgroundProtocolEvent::inspector_message(
                                json!({"method":"Tracing.tracingComplete"}),
                                None,
                            )],
                            vec![RendererOutputFence::new_for_test(native)],
                        ),
                        native,
                    );
                    assert!(
                        tail.renderer_output_source().is_none(),
                        "navigation completion starts independently"
                    );
                    if source_attribution {
                        tail = protocol_work_from_renderer_output(tail, source);
                    }
                    scheduler.apply_protocol_work_publications(vec![tail]);
                    assert_eq!(
                        scheduler.queues.protocol_residence_len(),
                        3,
                        "a delivery-dependent tail is not merged into source facts"
                    );
                    assert_eq!(
                        scheduler.complete_next_protocol_residence().into_messages(),
                        [
                            json!({"method":"CSS.styleSheetAdded"}),
                            json!({"method":"CSS.styleSheetRemoved"}),
                        ]
                    );
                    let receipt = hold_delivery(&mut scheduler, native);
                    assert!(
                        scheduler
                            .ingest_renderer_publication(native_publication)
                            .is_empty()
                    );
                    assert!(
                        completions.try_recv().is_err(),
                        "finite projection owns no asynchronous task"
                    );
                    assert!(
                        scheduler
                            .state
                            .with_state(|state| state.renderer_output_cursor_is_projected(native))
                            .unwrap()
                    );
                    assert_eq!(
                        scheduler.next_protocol_scheduler_step(),
                        ProtocolSchedulerStep::Wait
                    );
                    assert!(
                        scheduler.complete_next_protocol_residence().is_empty(),
                        "projection alone cannot release the navigation tail"
                    );
                    release_delivery(&mut scheduler, receipt);
                    let commit = if bounded_drain {
                        scheduler.complete_renderer_output_predecessor_before_runtime_response(
                            &RendererOutputFence::new_for_test(native),
                        )
                    } else {
                        scheduler.complete_next_protocol_residence()
                    };
                    assert_eq!(
                        commit.into_messages(),
                        [json!({"method":"Tracing.dataCollected"})]
                    );
                    assert_eq!(
                        scheduler.complete_next_protocol_residence().into_messages(),
                        [json!({"method":"Tracing.tracingComplete"})]
                    );
                    assert_eq!(scheduler.queues.protocol_residence_len(), 0);
                    assert!(scheduler.complete_next_protocol_residence().is_empty());
                }
            }
        })
        .await;
}

fn ready_work(scheduler: &CdpScheduler) -> Option<(WorkQueue, u64)> {
    match scheduler.next_ready_turn()? {
        ReadyProtocolTurn::Work(queue, sequence) => Some((queue, sequence.get())),
        ReadyProtocolTurn::RendererOutput(_) => None,
    }
}

fn observable_protocol_work(sequence: u64) -> ProtocolSchedulerWork {
    moli_protocol::test_support::renderer_fenced_output_work(
        sequence,
        vec![BackgroundProtocolEvent::inspector_message(
            json!({"method":"Tracing.dataCollected", "params":{"sequence":sequence}}),
            None,
        )],
        Vec::new(),
    )
}

#[test]
fn command_output_keeps_its_response_while_admitting_shared_publications() {
    use moli_protocol::test_support::publish_protocol_work;
    let mut conn = CdpConnection::new();
    publish_protocol_work(&mut conn, observable_protocol_work);
    let response = json!({"id":41,"result":{}});
    let complete = moli_protocol::test_support::command_completion_with_scheduler_events(
        vec![BackgroundProtocolEvent::inspector_message(
            response.clone(),
            None,
        )],
        conn.take_scheduler_events(),
    );
    publish_protocol_work(&mut conn, observable_protocol_work);
    let later_wake = conn.take_scheduler_events();
    let (mut scheduler, _tasks) = CdpScheduler::new(conn);
    let super::CommandTaskStep::Complete(output) =
        scheduler.materialize_command_dispatch_step(complete)
    else {
        panic!("finite completion");
    };
    let (output, _, _, _, _, release) = output.into_parts();
    assert_eq!(output.into_messages(), [response]);
    assert_eq!(scheduler.queues.protocol_residence_len(), 2);
    scheduler.apply_scheduler_events(later_wake);
    assert!(
        scheduler
            .finish_command_dispatch_output_flush(release)
            .is_empty()
    );
    assert_eq!(
        scheduler.queues.protocol_residence_len(),
        2,
        "the command's later wake must not duplicate work"
    );
    for sequence in [1, 2] {
        let messages = scheduler.complete_next_protocol_residence().into_messages();
        assert_eq!(
            messages,
            [json!({"method":"Tracing.dataCollected", "params":{"sequence":sequence}})],
            "coalesced wakes must retain publication order and execute each payload once"
        );
    }
    assert_eq!(scheduler.queues.protocol_residence_len(), 0);
}

#[test]
fn renderer_output_handoff_keeps_before_and_after_response_order() {
    let publication = renderer_publication(PageId::new_for_testing(7), 1);
    let cursor = publication_cursor(&publication);
    let (mut scheduler, _receivers) = CdpScheduler::new(CdpConnection::new());
    scheduler
        .queues
        .enqueue_pending_renderer_output_projection(cursor);
    scheduler
        .queues
        .append_renderer_output_projection(
            cursor,
            ProtocolOutputSequence::from_messages(vec![
                json!({"method": "Tracing.tracingComplete"}),
            ]),
        )
        .unwrap();
    assert!(scheduler.try_deliver_renderer_output(cursor).is_none());
    assert!(scheduler.queues.complete_renderer_output_projection(
        cursor,
        ProtocolOutputSequence::from_messages(vec![json!({"method": "Debugger.paused"})])
    ));
    assert_eq!(
        scheduler
            .try_deliver_renderer_output(cursor)
            .unwrap()
            .into_messages(),
        vec![
            json!({"method": "Debugger.paused"}),
            json!({"method": "Tracing.tracingComplete"})
        ]
    );
    assert_eq!(scheduler.queues.protocol_residence_len(), 0);
}

#[test]
fn concrete_renderer_output_precedes_work_published_by_the_same_ingress() {
    let publication = renderer_publication(PageId::new_for_testing(7), 1);
    let cursor = publication_cursor(&publication);
    let mut queues = SchedulerQueues::default();
    queues.enqueue_renderer_output_publication(
        cursor,
        ProtocolOutputSequence::from_messages(vec![json!({"method": "Page.loadEventFired"})]),
    );
    queues.enqueue_protocol_work(root_frame_stopped_loading_work(1, "FRAME-1"));

    assert!(queues.renderer_output(cursor).is_some());
    assert_eq!(
        queues
            .work_queue(WorkQueue::BrowserOutput)
            .front()
            .unwrap()
            .publish_sequence()
            .get(),
        1
    );
}

#[tokio::test]
async fn runtime_response_releases_its_frozen_renderer_publication_predecessor() {
    let publication = renderer_publication(PageId::new_for_testing(1), 1);
    let cursor = publication_cursor(&publication);
    let (mut scheduler, _protocol_completions) = CdpScheduler::new(CdpConnection::new());
    scheduler.queues.enqueue_renderer_output_publication(
        cursor,
        ProtocolOutputSequence::from_messages(vec![json!({
            "method": "Page.navigatedWithinDocument"
        })]),
    );

    let output = scheduler.complete_renderer_output_predecessor_before_runtime_response(
        &RendererOutputFence::new_for_test(cursor),
    );

    assert_eq!(
        output.into_messages(),
        vec![json!({"method": "Page.navigatedWithinDocument"})],
        "the publication must precede its later Runtime response"
    );
    assert_eq!(scheduler.queues.protocol_residence_len(), 0);
}

#[tokio::test]
async fn runtime_response_cannot_release_renderer_output_with_an_exact_delivery_predecessor() {
    let publication = renderer_publication(PageId::new_for_testing(1), 1);
    let cursor = publication_cursor(&publication);
    let (mut scheduler, _protocol_completions) = CdpScheduler::new(CdpConnection::new());
    scheduler.queues.enqueue_renderer_output_publication(
        cursor,
        ProtocolOutputSequence::from_messages(vec![json!({
            "method": "Runtime.consoleAPICalled"
        })]),
    );

    let receipt = hold_delivery(&mut scheduler, cursor);
    let later = RendererOutputCursor::new_for_test(cursor.stream(), cursor.sequence() + 1);
    scheduler.queues.enqueue_renderer_output_publication(
        later,
        ProtocolOutputSequence::from_messages(vec![json!({"id": 7, "result": {}})]),
    );
    let boundary = RendererOutputFence::new_for_test(later);
    assert!(
        scheduler
            .complete_renderer_output_predecessor_before_runtime_response(&boundary)
            .is_empty()
    );
    assert_eq!(scheduler.queues.protocol_residence_len(), 3);
    let peer = publication_cursor(&unconstrained_renderer_publication(
        PageId::new_for_testing(2),
    ));
    scheduler.queues.enqueue_renderer_output_publication(
        peer,
        ProtocolOutputSequence::from_messages(vec![json!({"id": 8})]),
    );
    assert_eq!(
        scheduler.complete_next_protocol_residence().into_messages(),
        [json!({"id":8})]
    );
    release_delivery(&mut scheduler, receipt);
    let output = scheduler.complete_renderer_output_predecessor_before_runtime_response(&boundary);
    assert_eq!(
        output.into_messages(),
        [
            json!({"method":"Runtime.consoleAPICalled"}),
            json!({"id":7,"result":{}})
        ]
    );
}

#[tokio::test]
async fn external_load_wait_cannot_publish_post_load_before_held_load_output() {
    async fn command(
        scheduler: &mut CdpScheduler,
        receivers: &mut super::CdpSchedulerEventReceivers,
        message: serde_json::Value,
    ) -> ProtocolOutputSequence {
        let handle = scheduler.state.handle();
        let raw = message.to_string();
        let pending = handle.process_message_for_test(&raw);
        tokio::pin!(pending);
        let mut output = ProtocolOutputSequence::empty();
        loop {
            tokio::select! {
                biased;
                outcome = &mut pending => {
                    output.append(scheduler.apply_renderer_owner_turn_outcome(receivers, outcome.unwrap()).await
                        .unwrap_or_else(|failure| panic!("fixture command failed: {:?}", failure.into_parts().1)));
                    let sent = messages(&output);
                    assert!(sent.iter().any(|event| event["id"] == message["id"] && event.get("result").is_some()),
                        "fixture command failed: {message}; output={sent:?}");
                    return output;
                }
                input = receivers.recv_interleaved_input() => {
                    output.append(scheduler.complete_interleaved_scheduler_input(receivers, input.unwrap()).await
                        .unwrap_or_else(|failure| panic!("fixture input failed: {:?}", failure.into_parts().1)));
                }
            }
        }
    }

    async fn next_client_batch(
        scheduler: &mut CdpScheduler,
        receivers: &mut super::CdpSchedulerEventReceivers,
    ) -> ProtocolOutputSequence {
        if scheduler.next_protocol_scheduler_step() == ProtocolSchedulerStep::CompleteReadyResidence
        {
            return scheduler.complete_next_protocol_residence();
        }
        let input = receivers.recv_interleaved_input().await.unwrap();
        scheduler
            .complete_interleaved_scheduler_input(receivers, input)
            .await
            .unwrap_or_else(|failure| panic!("fixture input failed: {:?}", failure.into_parts().1))
    }

    fn messages(output: &ProtocolOutputSequence) -> Vec<serde_json::Value> {
        output
            .events
            .iter()
            .cloned()
            .filter_map(BackgroundProtocolEvent::into_wire_message)
            .collect()
    }

    tokio::task::LocalSet::new().run_until(async {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let (release, stylesheet) = tokio::sync::watch::channel(false);
            let fixture = axum::Router::new()
                .route("/page", axum::routing::get(|| async {
                    axum::response::Html("<link rel=stylesheet href=/held.css><body>load order</body>")
                }))
                .route("/held.css", axum::routing::get(move || {
                    let mut stylesheet = stylesheet.clone();
                    async move {
                        stylesheet.wait_for(|ready| *ready).await.unwrap();
                        ([("Content-Type", "text/css")], "body { color: black; }")
                    }
                }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
            let (mut scheduler, mut receivers) = CdpScheduler::new_with_initial_state_runtime_config(
                moli_protocol::CdpInitialStoragePartition::memory(),
                moli_core::runtime::NavigationRuntimeConfig::new(
                    moli_fetch::FetchConfig::default(), moli_core::OptionalResourceFetchMask::NONE,
                    true, moli_core::LayoutPolicy::Lazy,
                ),
            );
            command(&mut scheduler, &mut receivers, json!({"id": 1, "method": "Page.enable"})).await;
            let owner = AutomationContext {
                protocol: FrontendProtocol::Cdp, session_id: None,
                target_id: Some(DevToolsTargetId::from(moli_protocol::DEFAULT_CDP_PAGE_TARGET_ID)),
                browser_context_id: None,
            };
            command(&mut scheduler, &mut receivers, json!({"id": 2, "method": "Network.enable"})).await;
            command(&mut scheduler, &mut receivers, json!({"id": 3, "method": "Page.setLifecycleEventsEnabled", "params": {"enabled": true}})).await;
            let navigation = scheduler.execute_automation_command_with_protocol_messages(
                &mut receivers, AutomationCommand::Navigate(moli_protocol::automation::DevToolsNavigateCommand {
                    context: owner.clone(), url: format!("http://{address}/page"), referrer: None,
                    wait: DevToolsNavigationWait::None,
                }),
            ).await;
            let AutomationResult::Navigate(navigated) = navigation.result.unwrap() else {
                panic!("fixture navigation should return its committed loader");
            };
            let loader = navigated.loader_id.unwrap().into_string();
            let mut client = navigation.protocol_output.into_messages();
            while !client.iter().any(|event| event["method"] == "Page.domContentEventFired") {
                client.extend(next_client_batch(&mut scheduler, &mut receivers).await.into_messages());
            }
            assert!(client.iter().all(|event| event["method"] != "Page.loadEventFired"),
                "the held stylesheet must keep Load pending");
            release.send_replace(true);

            // Consume real Native publications until the Document has produced
            // Load. Retain that frozen batch at the scheduler delivery boundary
            // instead of handing it to the client.
            let frozen = loop {
                let output = next_client_batch(&mut scheduler, &mut receivers).await;
                let projected = messages(&output);
                if projected.iter().any(|event| event["method"] == "Page.loadEventFired") {
                    break output;
                }
                client.extend(projected);
            };
            let held = messages(&frozen);
            assert!(held.iter().any(|event| event["method"] == "Page.frameStoppedLoading"),
                "Load and stopped-loading must share the journal publication: {held:?}");
            let external = messages(&scheduler.complete_ready_protocol_residences_for_external_load_wait());
            assert!(!external.iter().any(|event| event["method"] == "Page.frameStoppedLoading"));
            client.extend(held);
            let load = client.iter().position(|event| event["method"] == "Page.loadEventFired").unwrap();
            let stopped = client.iter().position(|event| event["method"] == "Page.frameStoppedLoading").unwrap();
            let document_request = client.iter().find(|event| event["method"] == "Network.requestWillBeSent"
                && event["params"]["loaderId"] == loader && event["params"]["type"] == "Document")
                .unwrap()["params"]["requestId"].clone();
            let finished = client.iter().position(|event| event["method"] == "Network.loadingFinished"
                && event["params"]["requestId"] == document_request).unwrap();
            assert!(finished < load && load < stopped, "invalid delivery order: {client:#?}");
            server.abort();
        }).await.expect("held-load ordering fixture should finish");
    }).await;
}

#[tokio::test]
async fn renderer_stream_control_is_consumed_without_protocol_residence() {
    let control: RendererOutputTransportMessage = RendererOutputStreamControl::Opened {
        stream: RendererOutputStreamIdentity::new_page_for_protocol_test(PageId::new_for_testing(
            7,
        )),
    }
    .into();
    let (mut scheduler, _protocol_completions) = CdpScheduler::new(CdpConnection::new());
    let output = scheduler.ingest_renderer_publication(control);

    assert!(output.is_empty());
    assert_eq!(scheduler.queues.protocol_residence_len(), 0);
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::Wait
    );
}

#[tokio::test]
async fn closed_renderer_transport_fails_an_unprojected_command_fence() {
    let (_background_event_tx, background_event_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_navigation_tx, background_navigation_completion_rx) =
        tokio::sync::mpsc::unbounded_channel();
    let (renderer_tx, renderer_publication_rx) = moli_core::renderer_output_transport_channel();
    drop(renderer_tx);
    let (_activity_tx, document_activity_completion_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut receivers = super::CdpSchedulerEventReceivers {
        state_events_ready: Default::default(),
        protocol_work_completion_rx: tokio::sync::mpsc::unbounded_channel().1,
        document_activity_completion_rx,
        background_event_rx,
        background_navigation_completion_rx,
        renderer_publication_rx,
    };
    let stream =
        RendererOutputStreamIdentity::new_page_for_protocol_test(PageId::new_for_testing(90));
    let predecessor =
        RendererOutputFence::new_for_test(RendererOutputCursor::new_for_test(stream, 1));
    let (mut scheduler, _protocol_completions) = CdpScheduler::new(CdpConnection::new());

    let failure = scheduler
        .project_renderer_output_predecessor_before_devtools_result(&mut receivers, &predecessor)
        .await
        .expect_err("transport terminal must fail rather than wait forever");
    let (output, error) = failure.into_parts();
    assert!(output.is_empty());
    assert_eq!(
        error.kind,
        moli_protocol::automation::DevToolsErrorKind::Internal
    );
    assert!(error.message.contains("closed"));
}

#[test]
fn ordinary_protocol_work_is_ready_without_a_permission_turn() {
    let (mut scheduler, _protocol_completions) = CdpScheduler::new(CdpConnection::new());
    scheduler.apply_protocol_work_publications(vec![root_frame_stopped_loading_work(1, "FRAME-1")]);

    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::CompleteReadyResidence
    );

    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::CompleteReadyResidence
    );

    let Some(ReadyProtocolTurn::Work(queue @ WorkQueue::BrowserOutput, sequence)) =
        scheduler.next_ready_turn()
    else {
        panic!("expected frozen output");
    };
    let work = scheduler.queues.take_work(queue, sequence);
    assert_eq!(work.publish_sequence().get(), 1);
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::Wait
    );
}

#[test]
fn concrete_protocol_output_preserves_protocol_publish_order() {
    let (mut scheduler, _protocol_completions) = CdpScheduler::new(CdpConnection::new());
    scheduler.apply_protocol_work_publications(vec![
        root_frame_stopped_loading_work(1, "FRAME-1"),
        root_frame_stopped_loading_work(2, "FRAME-2"),
    ]);

    let sequences = scheduler
        .queues
        .work_queue(WorkQueue::BrowserOutput)
        .iter()
        .map(|work| work.publish_sequence().get())
        .collect::<Vec<_>>();
    assert_eq!(sequences, [1, 2]);
}

#[test]
#[should_panic(expected = "protocol work must be admitted in exact publication order")]
fn concrete_protocol_output_rejects_duplicate_publication_sequence() {
    let mut queues = SchedulerQueues::default();
    queues.enqueue_protocol_work(root_frame_stopped_loading_work(1, "FRAME-1"));
    queues.enqueue_protocol_work(root_frame_stopped_loading_work(1, "FRAME-1-DUPLICATE"));
}

#[test]
#[should_panic(expected = "protocol work must be admitted in exact publication order")]
fn concrete_protocol_output_rejects_missing_earlier_publication() {
    let mut queues = SchedulerQueues::default();
    queues.enqueue_protocol_work(root_frame_stopped_loading_work(2, "FRAME-2"));
}

#[tokio::test]
async fn pending_navigation_does_not_suspend_projected_renderer_notifications() {
    let publication = renderer_publication(PageId::new_for_testing(7), 1);
    let mut conn = CdpConnection::new();
    let navigation = arm_background_navigation_request(&mut conn, "LOADER-next");
    let (mut scheduler, _protocol_completions) = CdpScheduler::new(conn);
    let message = json!({"method": "Runtime.consoleAPICalled", "params": {"marker": "current"}});
    scheduler.queues.enqueue_renderer_output_publication(
        publication_cursor(&publication),
        ProtocolOutputSequence::from_messages(vec![message.clone()]),
    );

    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::CompleteReadyResidence
    );
    assert_eq!(
        scheduler.complete_next_protocol_residence().into_messages(),
        vec![message]
    );
    assert!(
        scheduler
            .state
            .with_state(
                |state| state.has_inflight_background_navigation_for_target(navigation.target_id())
            )
            .expect("live protocol actor state")
    );
    assert_eq!(scheduler.queues.protocol_residence_len(), 0);
}

#[tokio::test]
async fn navigation_notification_drain_preserves_explicit_delivery_predecessor() {
    let publication = renderer_publication(PageId::new_for_testing(7), 1);
    let cursor = publication_cursor(&publication);
    let mut conn = CdpConnection::new();
    let navigation = arm_background_navigation_request(&mut conn, "LOADER-next");
    let (mut scheduler, _protocol_completions) = CdpScheduler::new(conn);
    let message = json!({"method": "Runtime.consoleAPICalled", "params": {"marker": "after-load"}});
    scheduler.queues.enqueue_renderer_output_publication(
        cursor,
        ProtocolOutputSequence::from_messages(vec![message.clone()]),
    );
    let receipt = hold_delivery(&mut scheduler, cursor);
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::Wait
    );
    let fence = RendererOutputFence::new_for_test(cursor);
    assert!(
        scheduler
            .complete_renderer_output_predecessor_before_runtime_response(&fence)
            .is_empty()
    );
    assert_eq!(scheduler.queues.protocol_residence_len(), 2);

    release_delivery(&mut scheduler, receipt);
    assert_eq!(
        scheduler
            .complete_renderer_output_predecessor_before_runtime_response(&fence)
            .into_messages(),
        vec![message]
    );
    assert!(
        scheduler
            .state
            .with_state(
                |state| state.has_inflight_background_navigation_for_target(navigation.target_id())
            )
            .expect("live protocol actor state")
    );
    assert_eq!(scheduler.queues.protocol_residence_len(), 0);
}

#[tokio::test]
async fn background_navigation_blocks_only_its_target_protocol_residences() {
    let mut conn = CdpConnection::new();
    let navigation = arm_background_navigation_request(&mut conn, "LOADER-nav");
    let navigation_target_id = navigation.target_id().to_owned();
    let browser_context_id = conn.default_browser_context_id().to_owned();
    let (mut scheduler, _protocol_completions) = CdpScheduler::new(conn);
    scheduler.apply_protocol_work_publications(vec![
        root_frame_stopped_loading_work_for_target(
            1,
            vec![Some("SID-A".to_owned())],
            browser_context_id.clone(),
            navigation_target_id,
            "FRAME-A".to_owned(),
            "LOADER-A".to_owned(),
        ),
        root_frame_stopped_loading_work_for_target(
            2,
            vec![Some("SID-B".to_owned())],
            browser_context_id,
            "TID-independent".to_owned(),
            "FRAME-B".to_owned(),
            "LOADER-B".to_owned(),
        ),
    ]);

    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::CompleteReadyResidence,
        "the independent target must advance around target A's navigation"
    );

    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::CompleteReadyResidence
    );
    assert!(scheduler.complete_next_protocol_residence().is_empty());
    let remaining_sequences = scheduler
        .queues
        .work_queue(WorkQueue::BrowserOutput)
        .iter()
        .map(|work| work.publish_sequence().get())
        .collect::<Vec<_>>();
    assert_eq!(remaining_sequences, [1]);
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::Wait,
        "target A's own residence must remain gated"
    );
}

#[tokio::test]
async fn bounded_drain_skips_another_targets_navigation_gate() {
    let mut conn = CdpConnection::new();
    let navigation = arm_background_navigation_request(&mut conn, "LOADER-A");
    let target_a = navigation.target_id().to_owned();
    let browser_context_id = conn.default_browser_context_id().to_owned();
    let (mut scheduler, _protocol_completions) = CdpScheduler::new(conn);
    scheduler.apply_protocol_work_publications(vec![
        root_frame_stopped_loading_work_for_target(
            1,
            vec![Some("SID-A".to_owned())],
            browser_context_id.clone(),
            target_a,
            "FRAME-A".to_owned(),
            "LOADER-A".to_owned(),
        ),
        root_frame_stopped_loading_work_for_target(
            2,
            vec![Some("SID-B".to_owned())],
            browser_context_id,
            "TID-B".to_owned(),
            "FRAME-B".to_owned(),
            "LOADER-B".to_owned(),
        ),
    ]);

    assert!(
        scheduler
            .complete_bounded_protocol_work(|_| true, true)
            .is_empty()
    );
    let remaining_sequences = scheduler
        .queues
        .work_queue(WorkQueue::BrowserOutput)
        .iter()
        .map(|work| work.publish_sequence().get())
        .collect::<Vec<_>>();
    assert_eq!(remaining_sequences, [1]);
}

#[test]
fn replacement_navigation_cancels_and_exactly_settles_the_target_owned_request() {
    let mut conn = CdpConnection::new();
    let source = arm_background_navigation_request(&mut conn, "LOADER-source");
    let replacement = arm_background_navigation_request(&mut conn, "LOADER-replacement");
    assert!(source.is_cancelled());
    assert!(!replacement.is_cancelled());

    assert!(!settle_background_navigation_request(&mut conn, &source));
    assert!(
        conn.has_inflight_background_navigation(),
        "a stale completion must not clear the replacement request"
    );
    assert!(settle_background_navigation_request(
        &mut conn,
        &replacement
    ));
    assert!(!conn.has_inflight_background_navigation());
}

#[test]
fn unattributed_fence_wait_does_not_block_an_independent_target() {
    for bounded_drain in [false, true] {
        let unresolved = publication_cursor(&unconstrained_renderer_publication(
            PageId::new_for_testing(101),
        ));
        let conn = CdpConnection::new();
        let context = conn.default_browser_context_id().to_owned();
        let (mut scheduler, _tasks) = CdpScheduler::new(conn);
        scheduler.apply_protocol_work_publications(vec![
            moli_protocol::test_support::renderer_fenced_output_work(
                1,
                Vec::new(),
                vec![RendererOutputFence::new_for_test(unresolved)],
            ),
            root_frame_stopped_loading_work_for_target(
                2,
                vec![None],
                context,
                "TID-independent".into(),
                "FRAME-independent".into(),
                "LOADER-independent".into(),
            ),
        ]);
        if bounded_drain {
            assert!(
                scheduler
                    .complete_bounded_protocol_work(|_| true, true)
                    .is_empty()
            );
        } else {
            assert_eq!(ready_work(&scheduler), Some((WorkQueue::BrowserOutput, 2)));
            assert!(scheduler.complete_next_protocol_residence().is_empty());
        }
        assert_eq!(scheduler.queues.protocol_residence_len(), 1);
        assert!(
            scheduler
                .queues
                .work_queue(WorkQueue::BrowserOutput)
                .front()
                .is_some_and(|work| work.publish_sequence().get() == 1)
        );
    }
}

#[test]
fn channel_cleanup_does_not_wait_for_its_targets_navigation() {
    for bounded_drain in [false, true] {
        let mut conn = CdpConnection::new();
        let pending = arm_background_navigation_request(&mut conn, "LOADER-pending");
        moli_protocol::test_support::publish_bidi_channel_cleanup(&mut conn, "retired-channel");
        let wake = conn.take_scheduler_events();
        let (mut scheduler, _tasks) = CdpScheduler::new(conn);
        scheduler.apply_scheduler_events(wake);
        if bounded_drain {
            assert!(
                scheduler
                    .complete_bounded_protocol_work(|_| true, true)
                    .is_empty()
            );
        } else {
            assert_eq!(ready_work(&scheduler), Some((WorkQueue::OwnerAction, 1)));
            assert!(scheduler.complete_next_protocol_residence().is_empty());
        }
        assert_eq!(scheduler.queues.protocol_residence_len(), 0);
        assert!(
            !pending.is_cancelled(),
            "cleanup does not replace the navigation"
        );
    }
}

#[tokio::test]
async fn target_retirement_waits_for_its_command_but_not_the_load_it_cancels() {
    tokio::task::LocalSet::new().run_until(async {
    for bounded_drain in [false, true] {
        let mut conn = CdpConnection::new();
        let pending = arm_background_navigation_request(&mut conn, "LOADER-pending");
        let context = conn.default_browser_context_id().to_owned();
        let target = pending.target_id().to_owned();
        moli_protocol::test_support::publish_protocol_work(&mut conn, |sequence| {
            root_frame_stopped_loading_work_for_target(
                sequence,
                vec![None],
                context,
                target.clone(),
                "FRAME-pending".into(),
                "LOADER-pending".into(),
            )
        });
        let (permit, output) = conn.begin_command_response_flush_permit();
        moli_protocol::test_support::publish_retired_target_termination_after_command_output(
            &mut conn, &target, output,
        );
        let wake = conn.take_scheduler_events();
        let (mut scheduler, _tasks) = CdpScheduler::new(conn);
        scheduler.apply_scheduler_events(wake);
        assert_eq!(scheduler.next_ready_turn(), None);
        let _ = scheduler.finish_command_dispatch_output_flush(Some(
            super::CommandOutputReleasePermit::new(permit, None),
        ));
        if bounded_drain {
            let _ = scheduler.complete_bounded_protocol_work(|_| true, true);
        } else {
            assert_eq!(ready_work(&scheduler), Some((WorkQueue::OwnerAction, 2)));
            let _ = scheduler.complete_next_protocol_residence();
        }
        assert_eq!(scheduler.queues.protocol_residence_len(), 1);
        assert!(scheduler.queues.work_queue(WorkQueue::BrowserOutput).front().is_some_and(|work| work.is_root_frame_stopped_loading()));
    }
    }).await;
}

#[test]
fn replacement_navigation_cannot_bypass_its_explicit_delivery_predecessor() {
    for bounded_drain in [false, true] {
        let mut conn = CdpConnection::new();
        let pending = arm_background_navigation_request(&mut conn, "LOADER-pending");
        let target = pending.target_id().to_owned();
        let context = conn.default_browser_context_id().to_owned();
        let source = publication_cursor(&unconstrained_renderer_publication(
            PageId::new_for_testing(102),
        ));
        let unresolved = publication_cursor(&unconstrained_renderer_publication(
            PageId::new_for_testing(103),
        ));
        let (mut scheduler, _tasks) = CdpScheduler::new(conn);
        scheduler.queues.enqueue_renderer_output_publication(
            source,
            ProtocolOutputSequence::from_background_event(network_response_event_for_target(
                DevToolsNetworkResourceType::Xhr,
                "REQ-before-replacement",
                &target,
            )),
        );
        scheduler.apply_protocol_work_publications(vec![
            moli_protocol::test_support::protocol_work_from_renderer_output(
                moli_protocol::test_support::renderer_fenced_output_work(
                    1,
                    Vec::new(),
                    vec![RendererOutputFence::new_for_test(unresolved)],
                ),
                source,
            ),
            // Sharing a Target alone does not establish execution order. The
            // navigation depends on delivery of this particular publication.
            moli_protocol::test_support::protocol_work_after_renderer_delivery(
                moli_protocol::test_support::retired_location_navigation_work_for_target(
                    2,
                    context,
                    target,
                    root_document_lifecycle_identity(PageId::new_for_testing(99), 1),
                ),
                source,
            ),
        ]);
        if bounded_drain {
            assert!(
                scheduler
                    .complete_bounded_protocol_work(|_| true, true)
                    .is_empty()
            );
        } else {
            assert_eq!(
                scheduler.next_ready_turn(),
                None,
                "replacing a load does not satisfy an unrelated Renderer fence"
            );
            assert!(scheduler.complete_next_protocol_residence().is_empty());
        }
        assert_eq!(scheduler.queues.protocol_residence_len(), 2);
        assert!(!pending.is_cancelled());
    }
}

#[tokio::test]
async fn replacement_navigation_passes_load_blocked_observations_but_checks_its_owner() {
    for (bounded_drain, source_is_held) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let mut conn = CdpConnection::new();
        let navigation = arm_background_navigation_request(&mut conn, "LOADER-pending");
        let target = navigation.target_id().to_owned();
        let context = conn.default_browser_context_id().to_owned();
        let (mut scheduler, _protocol_completions) = CdpScheduler::new(conn);
        let publications = vec![
            root_frame_stopped_loading_work_for_target(
                1,
                vec![None],
                context.clone(),
                target.clone(),
                "FRAME-pending".to_owned(),
                "LOADER-pending".to_owned(),
            ),
            moli_protocol::test_support::retired_location_navigation_work_for_target(
                2,
                context,
                target.clone(),
                root_document_lifecycle_identity(PageId::new_for_testing(99), 1),
            ),
        ];
        let mut receipt = None;
        if source_is_held {
            // A navigation published by a still-loading document must reach
            // its owner before that load completes, so it can cancel the load.
            let publication = renderer_publication(PageId::new_for_testing(7), 1);
            let cursor = publication_cursor(&publication);
            scheduler.queues.enqueue_renderer_output_publication(
                cursor,
                ProtocolOutputSequence::from_background_event(network_response_event_for_target(
                    DevToolsNetworkResourceType::Xhr,
                    "REQ-held-source",
                    &target,
                )),
            );
            receipt = Some(hold_delivery(&mut scheduler, cursor));
            scheduler.apply_protocol_work_publications(
                publications
                    .into_iter()
                    .map(|work| {
                        moli_protocol::test_support::protocol_work_from_renderer_output(
                            work, cursor,
                        )
                    })
                    .collect(),
            );
        } else {
            scheduler.apply_protocol_work_publications(publications);
        }
        assert_eq!(
            ready_work(&scheduler),
            Some((WorkQueue::OwnerAction, 2)),
            "replacement must reach its owner even behind a load-blocked observation"
        );
        if bounded_drain {
            assert!(
                scheduler
                    .complete_bounded_protocol_work(|_| true, true)
                    .is_empty()
            );
        } else {
            assert!(scheduler.complete_next_protocol_residence().is_empty());
        }
        assert_eq!(
            scheduler.queues.protocol_residence_len(),
            if source_is_held { 3 } else { 1 },
            "the held observation remains, while the replacement action is consumed"
        );
        assert!(
            !navigation.is_cancelled(),
            "an action from a retired owner has no execution authority"
        );
        assert!(
            scheduler
                .state
                .with_state(|state| state.has_inflight_background_navigation())
                .expect("live protocol actor state")
        );
        assert!(
            scheduler
                .state
                .with_state(|state| state.settle_background_navigation_for_test(&navigation))
                .unwrap()
        );
        if let Some(receipt) = receipt {
            release_delivery(&mut scheduler, receipt);
        }
        assert_eq!(
            scheduler.next_protocol_scheduler_step(),
            ProtocolSchedulerStep::CompleteReadyResidence
        );
    }
}

#[test]
fn scheduler_defers_subresource_network_events_until_background_navigation_gate_clears() {
    let mut conn = CdpConnection::new();
    let navigation = arm_background_navigation_request(&mut conn, "LOADER-nav");
    let target_id = navigation.target_id().to_owned();
    let (mut scheduler, _protocol_completions) = CdpScheduler::new(conn);

    let document_output = scheduler.route_background_event_around_inflight_navigation(
        network_response_event_for_target(
            DevToolsNetworkResourceType::Document,
            "REQ-document",
            &target_id,
        ),
    );
    assert_eq!(output_request_ids(document_output), ["REQ-document"]);

    let script_output = scheduler.route_background_event_around_inflight_navigation(
        network_response_event_for_target(
            DevToolsNetworkResourceType::Script,
            "REQ-script",
            &target_id,
        ),
    );
    assert!(script_output.is_empty());
    let script_terminal = scheduler.route_background_event_around_inflight_navigation(
        network_finished_event_for_target(
            DevToolsNetworkResourceType::Script,
            "REQ-script",
            &target_id,
        ),
    );
    assert!(script_terminal.is_empty());
    assert_eq!(scheduler.pending_navigation_background_events.len(), 2);

    assert!(
        scheduler
            .state
            .with_state(|state| state.settle_background_navigation_for_test(&navigation))
            .unwrap()
    );
    let released = scheduler.drain_pending_navigation_background_events();
    let released = released
        .into_background_events()
        .into_iter()
        .map(BackgroundProtocolEvent::into_protocol_message)
        .map(|message| {
            (
                message["method"].as_str().unwrap().to_owned(),
                message["params"]["requestId"].as_str().unwrap().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        released,
        [
            (
                "Network.responseReceived".to_owned(),
                "REQ-script".to_owned()
            ),
            (
                "Network.loadingFinished".to_owned(),
                "REQ-script".to_owned()
            ),
        ]
    );
}

#[tokio::test]
async fn target_a_navigation_does_not_defer_target_b_network_events() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mut scheduler, mut receivers) =
                CdpScheduler::new_with_initial_state_runtime_config(
                    moli_protocol::CdpInitialStoragePartition::memory(),
                    moli_core::runtime::NavigationRuntimeConfig::new(
                        moli_fetch::FetchConfig::default(),
                        moli_core::OptionalResourceFetchMask::NONE,
                        true,
                        moli_core::LayoutPolicy::Lazy,
                    ),
                );
            let context = AutomationContext {
                protocol: FrontendProtocol::WebDriverBidi,
                session_id: Some(DevToolsSessionId::from("bidi-test")),
                target_id: None,
                browser_context_id: None,
            };
            let create_target = |context: AutomationContext| {
                AutomationCommand::CreateTarget(DevToolsCreateTargetCommand {
                    context,
                    url: "about:blank".to_owned(),
                    browser_context_id: None,
                    activate: false,
                })
            };
            let first_create = scheduler
                .execute_automation_command_with_protocol_messages(
                    &mut receivers,
                    create_target(context.clone()),
                )
                .await;
            let first_result = first_create.result;
            let AutomationResult::CreateTarget(first_result) =
                first_result.expect("first target should be created")
            else {
                panic!("expected create-target result")
            };
            let first_target_id = first_result.target_id.into_string();
            let second_create = scheduler
                .execute_automation_command_with_protocol_messages(
                    &mut receivers,
                    create_target(context),
                )
                .await;
            let second_result = second_create.result;
            let AutomationResult::CreateTarget(second_result) =
                second_result.expect("second target should be created")
            else {
                panic!("expected create-target result")
            };
            let second_target_id = second_result.target_id.into_string();
            assert_ne!(first_target_id, second_target_id);
            let navigation = scheduler
                .state
                .with_state(|state| {
                    state.arm_background_navigation_for_test(&first_target_id, "LOADER-A")
                })
                .unwrap();
            let target_a = navigation.target_id().to_owned();
            let target_b = if target_a == second_target_id {
                first_target_id
            } else {
                second_target_id
            };
            assert!(
                scheduler
                    .state
                    .with_state(
                        |state| state.has_inflight_background_navigation_for_target(&target_a)
                    )
                    .unwrap()
            );
            assert!(
                !scheduler
                    .state
                    .with_state(
                        |state| state.has_inflight_background_navigation_for_target(&target_b)
                    )
                    .unwrap()
            );
            let target_b_output = scheduler.route_background_event_around_inflight_navigation(
                network_response_event_for_target(
                    DevToolsNetworkResourceType::Xhr,
                    "REQ-B",
                    &target_b,
                ),
            );
            assert_eq!(output_request_ids(target_b_output), ["REQ-B"]);

            let navigation_b = scheduler
                .state
                .with_state(|state| state.arm_background_navigation_for_test(&target_b, "LOADER-B"))
                .unwrap();
            let target_b_held = scheduler.route_background_event_around_inflight_navigation(
                network_response_event_for_target(
                    DevToolsNetworkResourceType::Xhr,
                    "REQ-B-held",
                    &target_b,
                ),
            );
            assert!(target_b_held.is_empty());
            let target_a_output = scheduler.route_background_event_around_inflight_navigation(
                network_response_event_for_target(
                    DevToolsNetworkResourceType::Xhr,
                    "REQ-A",
                    &target_a,
                ),
            );
            assert!(target_a_output.is_empty());
            assert_eq!(scheduler.pending_navigation_background_events.len(), 2);

            assert!(
                scheduler
                    .state
                    .with_state(|state| state.settle_background_navigation_for_test(&navigation))
                    .unwrap()
            );
            assert_eq!(
                output_request_ids(scheduler.drain_pending_navigation_background_events()),
                ["REQ-A"],
                "settling target A must not release target B's held event"
            );
            assert_eq!(scheduler.pending_navigation_background_events.len(), 1);
            assert!(
                scheduler
                    .state
                    .with_state(|state| state.settle_background_navigation_for_test(&navigation_b))
                    .unwrap()
            );
            assert_eq!(
                output_request_ids(scheduler.drain_pending_navigation_background_events()),
                ["REQ-B-held"]
            );
        })
        .await;
}

#[test]
fn navigation_gate_release_precedes_later_renderer_boundary_network_output() {
    let mut conn = CdpConnection::new();
    let navigation = arm_background_navigation_request(&mut conn, "LOADER-nav");
    let target_id = navigation.target_id().to_owned();
    let (mut scheduler, _protocol_completions) = CdpScheduler::new(conn);

    let request_id = "REQ-boundary-race";
    assert!(
        scheduler
            .route_background_event_around_inflight_navigation(network_request_event_for_target(
                DevToolsNetworkResourceType::Xhr,
                request_id,
                &target_id,
            ))
            .is_empty()
    );

    assert!(
        scheduler
            .state
            .with_state(|state| state.settle_background_navigation_for_test(&navigation))
            .unwrap()
    );
    let mut output = ProtocolOutputSequence::empty();
    scheduler.append_navigation_gate_release_before_renderer_boundary(&mut output);
    output.append(ProtocolOutputSequence::from_background_event(
        network_response_event_for_target(DevToolsNetworkResourceType::Xhr, request_id, &target_id),
    ));
    output.append(ProtocolOutputSequence::from_background_event(
        network_finished_event_for_target(DevToolsNetworkResourceType::Xhr, request_id, &target_id),
    ));

    let methods = output
        .into_background_events()
        .into_iter()
        .map(BackgroundProtocolEvent::into_protocol_message)
        .map(|message| message["method"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        methods,
        [
            "Network.requestWillBeSent",
            "Network.responseReceived",
            "Network.loadingFinished",
        ]
    );
}

#[test]
fn foreground_load_wait_network_barrier_keeps_unrelated_raw_events_opaque() {
    let mut barrier =
        ForegroundNavigationNetworkBarrier::for_navigation_wait(Some(DevToolsNavigationWait::Load));
    let raw = format!(
        r#"{{"method":"Debugger.scriptParsed","params":{{"sourceMapURL":"{}","description":"\ud800"}}}}"#,
        "x".repeat(256 * 1024)
    );
    let message = moli_inspector_json::InspectorJson::from_slice(raw.as_bytes()).unwrap();
    let events = barrier
        .route_event(BackgroundProtocolEvent::inspector_message(message, None))
        .into_background_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].protocol_method(), Some("Debugger.scriptParsed"));
    assert!(!events[0].protocol_json().unwrap().is_materialized());
    assert_eq!(
        events
            .into_iter()
            .next()
            .unwrap()
            .into_cdp_message()
            .to_string(),
        raw
    );
    assert!(barrier.finish().is_empty());
}

#[test]
fn foreground_load_wait_network_barrier_releases_document_response_before_subresources() {
    let mut barrier =
        ForegroundNavigationNetworkBarrier::for_navigation_wait(Some(DevToolsNavigationWait::Load));

    let script_output = barrier.route_event(network_response_event(
        DevToolsNetworkResourceType::Script,
        "REQ-script",
    ));
    assert!(script_output.is_empty());

    let document_output = barrier.route_event(network_response_event(
        DevToolsNetworkResourceType::Document,
        "REQ-document",
    ));
    assert_eq!(
        output_request_ids(document_output),
        ["REQ-document", "REQ-script"]
    );

    let image_output = barrier.route_event(network_response_event(
        DevToolsNetworkResourceType::Image,
        "REQ-image",
    ));
    assert_eq!(output_request_ids(image_output), ["REQ-image"]);
    assert!(barrier.finish().is_empty());
}

#[test]
fn foreground_load_wait_network_barrier_drains_subresources_if_document_response_never_arrives() {
    let mut barrier =
        ForegroundNavigationNetworkBarrier::for_navigation_wait(Some(DevToolsNavigationWait::Load));

    let script_output = barrier.route_event(network_response_event(
        DevToolsNetworkResourceType::Script,
        "REQ-script",
    ));
    assert!(script_output.is_empty());

    assert_eq!(output_request_ids(barrier.finish()), ["REQ-script"]);
}

#[tokio::test]
async fn attachment_churn_needs_no_browser_readiness_waiter_and_reclaims_native_cleanup() {
    async fn command(
        scheduler: &mut CdpScheduler,
        value: serde_json::Value,
    ) -> Vec<serde_json::Value> {
        let command = moli_protocol::ParsedCdpCommand::parse_str(value.to_string()).unwrap();
        let (mut step, permit, mut context) = scheduler.start_command_dispatch(&command);
        loop {
            match step {
                super::CommandTaskStep::Pending(pending) => {
                    let completed = pending.wait().await;
                    step = scheduler
                        .complete_pending_command_dispatch_with_context(completed, &mut context);
                }
                super::CommandTaskStep::Complete(output) => {
                    let (messages, _, _, _, _, release) =
                        output.with_output_release_permit(permit).into_parts();
                    scheduler.finish_command_dispatch_output_flush(release);
                    return messages.into_messages();
                }
            }
        }
    }

    async fn detach(scheduler: &mut CdpScheduler, session: &str) {
        let detached = command(
            scheduler,
            json!({"id":2,"method":"Target.detachFromTarget","params":{"sessionId":session}}),
        )
        .await;
        assert!(
            detached
                .iter()
                .any(|value| value["id"] == 2 && value.get("result").is_some()),
            "detach: {detached:?}"
        );
    }

    tokio::task::LocalSet::new()
        .run_until(async {
            let (mut scheduler, mut receivers) =
                CdpScheduler::new_with_initial_state_runtime_config(
                    moli_protocol::CdpInitialStoragePartition::memory(),
                    moli_core::runtime::NavigationRuntimeConfig::new(
                        moli_fetch::FetchConfig::default(),
                        moli_core::OptionalResourceFetchMask::NONE,
                        true,
                        moli_core::LayoutPolicy::Lazy,
                    ),
                );
            let context = AutomationContext {
                protocol: FrontendProtocol::Cdp,
                session_id: None,
                target_id: Some(moli_protocol::DEFAULT_CDP_PAGE_TARGET_ID.into()),
                browser_context_id: None,
            };
            scheduler
                .execute_automation_command_with_protocol_messages(
                    &mut receivers,
                    AutomationCommand::Navigate(
                        moli_protocol::automation::DevToolsNavigateCommand {
                            context: context.clone(),
                            url: "about:blank".to_owned(),
                            referrer: None,
                            wait: DevToolsNavigationWait::Load,
                        },
                    ),
                )
                .await
                .result
                .expect("fixture page installed");
            while let Ok(completion) = receivers.protocol_work_completion_rx.try_recv() {
                scheduler.complete_protocol_work(completion).unwrap();
            }
            assert!(scheduler.protocol_tasks.take_tasks().is_empty());

            let root = command(
                &mut scheduler,
                json!({"id":99,"method":"Target.attachToTarget","params":{
                    "targetId":moli_protocol::DEFAULT_CDP_PAGE_TARGET_ID,"flatten":true
                }}),
            )
            .await;
            let root_session =
                root.iter().find(|value| value["id"] == 99).unwrap()["result"]["sessionId"]
                    .as_str()
                    .unwrap()
                    .to_owned();
            command(
                &mut scheduler,
                json!({"id":100,"sessionId":root_session,"method":"Page.enable"}),
            )
            .await;
            for cycle in 0..64_u64 {
                let attach = command(
                    &mut scheduler,
                    json!({"id":1,"method":"Target.attachToTarget","params":{
                        "targetId":moli_protocol::DEFAULT_CDP_PAGE_TARGET_ID,"flatten":true
                    }}),
                )
                .await;
                let session = attach
                    .iter()
                    .find(|value| value["id"] == 1)
                    .and_then(|value| value["result"]["sessionId"].as_str())
                    .expect("attach acknowledged")
                    .to_owned();
                assert_eq!(
                    scheduler.protocol_tasks.task_count(),
                    0,
                    "Browser attach owns no readiness observer"
                );
                // Only native cleanup is supervised. Real modal blocking is
                // covered by the WebSocket lifecycle regression.
                detach(&mut scheduler, &session).await;
                assert_eq!(scheduler.protocol_tasks.task_count(), 1);
                let completion = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    receivers.protocol_work_completion_rx.recv(),
                )
                .await
                .expect("native cleanup completion")
                .expect("live supervisor");
                scheduler.complete_protocol_work(completion).unwrap();
                assert_eq!(
                    scheduler.protocol_tasks.task_count(),
                    0,
                    "no task survives cycle {cycle}"
                );
            }
        })
        .await;
}

#[test]
fn ready_stream_heads_rotate_and_close_a_gap_without_reordering_output() {
    let (mut scheduler, _) = CdpScheduler::new(CdpConnection::new());
    let a = publication_cursor(&renderer_publication(PageId::new_for_testing(71), 1));
    let b = publication_cursor(&renderer_publication(PageId::new_for_testing(72), 1));
    let second = RendererOutputCursor::new_for_test(a.stream(), a.sequence() + 1);
    let third = RendererOutputCursor::new_for_test(a.stream(), a.sequence() + 2);
    for (cursor, value) in [(third, 3), (a, 1), (b, 4), (second, 2)] {
        scheduler.queues.enqueue_renderer_output_publication(
            cursor,
            ProtocolOutputSequence::from_messages(vec![json!({"id":value})]),
        );
    }
    assert!(scheduler.try_deliver_renderer_output(third).is_none());
    for expected in [1, 4, 2, 3] {
        assert_eq!(
            scheduler.complete_next_protocol_residence().into_messages(),
            [json!({"id":expected})]
        );
    }
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::Wait
    );
}

#[test]
fn later_same_stream_publication_waits_for_earlier_resident_output() {
    let page_id = PageId::new_for_testing(9);
    let earlier_pub = renderer_publication(page_id, 1);
    let earlier = publication_cursor(&earlier_pub);
    let later = RendererOutputCursor::new_for_test(earlier.stream(), earlier.sequence() + 1);
    let (mut scheduler, _tasks) = CdpScheduler::new(CdpConnection::new());

    // Both outputs are ready, and only the earlier can be selected.
    scheduler
        .queues
        .enqueue_pending_renderer_output_projection(earlier);
    scheduler
        .queues
        .enqueue_pending_renderer_output_projection(later);
    assert!(scheduler.queues.complete_renderer_output_projection(
        earlier,
        ProtocolOutputSequence::from_messages(vec![json!({
            "method": "Runtime.consoleAPICalled",
            "params": {"marker": "timer-console"},
        })]),
    ));
    assert!(scheduler.queues.complete_renderer_output_projection(
        later,
        ProtocolOutputSequence::from_messages(vec![json!({
            "id": 7,
            "result": {"result": {"type": "string", "value": "done"}},
        })]),
    ));

    assert!(
        scheduler.try_deliver_renderer_output(later).is_none(),
        "a later publication on the same stream must not overtake an undelivered earlier batch"
    );
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::CompleteReadyResidence
    );
    let mut delivered = scheduler.complete_next_protocol_residence();
    assert_eq!(
        scheduler.next_protocol_scheduler_step(),
        ProtocolSchedulerStep::CompleteReadyResidence
    );
    delivered.append(scheduler.complete_next_protocol_residence());
    assert_eq!(
        delivered.into_messages(),
        vec![
            json!({
                "method": "Runtime.consoleAPICalled",
                "params": {"marker": "timer-console"},
            }),
            json!({
                "id": 7,
                "result": {"result": {"type": "string", "value": "done"}},
            }),
        ],
    );
    assert_eq!(scheduler.queues.protocol_residence_len(), 0);

    // Case 2: while an earlier same-stream publication is still projecting,
    // a later projected batch on the same stream cannot jump ahead either.
    let third = RendererOutputCursor::new_for_test(earlier.stream(), earlier.sequence() + 2);
    let fourth = RendererOutputCursor::new_for_test(earlier.stream(), earlier.sequence() + 3);
    scheduler
        .queues
        .enqueue_pending_renderer_output_projection(third);
    scheduler
        .queues
        .enqueue_pending_renderer_output_projection(fourth);
    assert!(scheduler.queues.complete_renderer_output_projection(
        fourth,
        ProtocolOutputSequence::from_messages(vec![json!({"id": 8, "result": {}})]),
    ));
    assert!(
        scheduler.try_deliver_renderer_output(fourth).is_none(),
        "a later same-stream batch cannot release while an earlier projection is still pending"
    );
    assert_eq!(scheduler.next_ready_turn(), None);
    assert!(scheduler.queues.complete_renderer_output_projection(
        third,
        ProtocolOutputSequence::from_messages(vec![json!({"method": "Runtime.consoleAPICalled"})]),
    ));
    let mut second_round = scheduler
        .try_deliver_renderer_output(third)
        .expect("earlier batch releases once its own projection finishes");
    second_round.append(
        scheduler
            .try_deliver_renderer_output(fourth)
            .expect("later batch releases once the earlier same-stream batch is delivered"),
    );
    assert_eq!(
        second_round.into_messages(),
        vec![
            json!({"method": "Runtime.consoleAPICalled"}),
            json!({"id": 8, "result": {}}),
        ],
    );
}
