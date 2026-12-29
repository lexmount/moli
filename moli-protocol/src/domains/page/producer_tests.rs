use moli_core::RendererDocumentTitleChanged;
use moli_core::page::{
    ChildFrameDocumentNetworkActivitySnapshot, ChildFrameDocumentNetworkSnapshot,
    ChildFrameNavigationSnapshot, RENDERER_BACKEND_NODE_ID_START,
    RendererDocumentLifecycleIdentity, RendererDocumentLifecycleSnapshot,
    RendererDocumentSourcedSameDocumentNavigation,
    RendererDocumentSourcedTopLevelLocationNavigation, RendererDocumentToken, RendererFrameToken,
    RendererJavaScriptDialogCompletion, RendererJavaScriptDialogId, RendererJavaScriptDialogSource,
    RendererLifecycleEpoch, RendererLifecycleEventStamp, RendererPageCreationArtifacts,
    RendererPendingDownloadActivation, RendererPendingFileChooserActivation,
    RendererPendingJavaScriptDialog, RendererPendingPopupActivation,
    RendererPendingSameDocumentNavigation, RendererPopupDisposition, RendererWindowDocumentSource,
    SubresourceResponseBody,
};
use serde_json::{Value, json};

use crate::automation::{AutomationEvent, NavigationFrameEventKind};
use crate::conn::{
    BackgroundProtocolEvent, BrowserContext, CdpConnection, CdpTargetFilter, CommandOwnerScope,
};
use crate::domains::activity::{
    ProtocolOutputPayloads, ProtocolOutputProjectionContext, ProtocolOutputSlot,
};
use crate::domains::input::{InputPreparedOutputSlot, InputPreparedOutputs};
use crate::testing::TestContext;

fn renderer_document_identity_for_test(
    lifecycle_document_id: u64,
    epoch: u64,
) -> RendererDocumentLifecycleIdentity {
    let page_id = moli_core::PageId::new_for_testing(1);
    RendererDocumentLifecycleIdentity {
        frame: RendererFrameToken { page_id },
        document: RendererDocumentToken::new_for_testing(page_id, lifecycle_document_id),
        epoch: RendererLifecycleEpoch(epoch),
    }
}

fn bind_renderer_document_for_test(
    conn: &mut CdpConnection,
    session_id: &str,
    frame_id: &str,
    identity: RendererDocumentLifecycleIdentity,
) {
    bind_renderer_document_for_owner_for_test(
        conn,
        &CommandOwnerScope::for_session(session_id),
        frame_id,
        identity,
    );
}

fn bind_renderer_document_for_owner_for_test(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
    frame_id: &str,
    identity: RendererDocumentLifecycleIdentity,
) {
    let runtime_slot = conn
        .runtime_session_owner_slot_mut_for_owner(owner)
        .expect("test target should expose a runtime owner slot");
    if runtime_slot.page_attachment_id().is_none() {
        runtime_slot.set_page_attachment_id_for_test(identity.document.page_id.as_u64());
    }
    let lifecycle_snapshot = RendererDocumentLifecycleSnapshot {
        frame: identity.frame,
        document: identity.document,
        epoch: identity.epoch,
        started: RendererLifecycleEventStamp {
            sequence: 1,
            timestamp_micros: 1,
        },
        dom_content_loaded: None,
        load: None,
        terminated: None,
    };
    let (binding, initial_events) = conn.bind_and_ingest_lifecycle_for_test(
        owner,
        RendererPageCreationArtifacts {
            active_document: identity.document,
            active_epoch: identity.epoch,
            lifecycle_snapshot,
        },
        Vec::new(),
        None,
        frame_id.to_owned(),
        super::LOADER_ID.to_owned(),
    );
    assert!(binding.is_some(), "test renderer Document should bind");
    assert!(initial_events.is_empty());
}

fn page_residence_identity_for_test(
    conn: &mut CdpConnection,
    session_id: &str,
) -> crate::conn::TargetPageResidenceIdentity {
    let runtime_slot = conn
        .runtime_session_owner_slot_mut(Some(session_id))
        .expect("test target should expose a runtime owner slot");
    if runtime_slot.page_attachment_id().is_none() {
        runtime_slot.replace_page_attachment_id_for_test();
    }
    conn.target_page_residence_identity_for_session(Some(session_id))
        .expect("test target should expose a Page residence identity")
}

fn take_top_level_location_navigation_work_for_test(
    conn: &mut CdpConnection,
) -> crate::domains::activity::ProtocolSchedulerWork {
    let [work]: [crate::ProtocolSchedulerWork; 1] = conn
        .take_published_protocol_work()
        .try_into()
        .expect("prepared navigation should publish one concrete scheduler action");
    assert!(work.is_top_level_navigation_owner_action());
    work
}

fn root_document_attachment_for_test(
    conn: &CdpConnection,
    session_id: &str,
    source_document: RendererDocumentLifecycleIdentity,
) -> crate::conn::TargetRootDocumentProtocolAttachmentIdentity {
    conn.target_root_document_protocol_attachment_identity_for_owner(
        &CommandOwnerScope::for_session(session_id),
        source_document,
    )
    .expect("test target should expose the exact root Document attachment")
}

fn prepared_child_frame_activity_for_test(
    conn: &CdpConnection,
    session_id: &str,
    source_document: RendererDocumentLifecycleIdentity,
    document: super::PagePreparedChildFrameDocumentActivity,
) -> super::PagePreparedChildFrameActivity {
    let binding = root_document_attachment_for_test(conn, session_id, source_document);
    super::PagePreparedChildFrameActivity::from_document(binding, document)
}

fn default_prepared_child_frame_activity_for_test(
    conn: &CdpConnection,
    session_id: &str,
    source_document: RendererDocumentLifecycleIdentity,
) -> super::PagePreparedChildFrameActivity {
    super::PagePreparedOutputs::from_child_frame_activity_for_test(
        root_document_attachment_for_test(conn, session_id, source_document),
    )
    .child_frame_activities
    .pop()
    .expect("default child-frame fixture should contain one activity batch")
}

fn javascript_dialog_scope_for_test(
    conn: &CdpConnection,
    session_id: &str,
) -> crate::conn::TargetJavaScriptDialogScopeObserver {
    conn.runtime_session_owner_slot(Some(session_id))
        .map(|slot| slot.javascript_dialog_scope_observer())
        .unwrap_or_else(|| {
            crate::conn::TargetJavaScriptDialogScopeObserver::stale_for_absent_owner_test()
        })
}

fn document_sourced_same_document_navigation_for_test(
    source_document: RendererDocumentLifecycleIdentity,
    url: &str,
) -> RendererDocumentSourcedSameDocumentNavigation {
    RendererDocumentSourcedSameDocumentNavigation::new(
        source_document,
        RendererPendingSameDocumentNavigation {
            url: url.to_owned(),
            navigation_type: "fragment".to_owned(),
        },
    )
}

fn renderer_javascript_dialog_for_test(
    source_document: RendererDocumentLifecycleIdentity,
    frame_id: &str,
    message: &str,
    completion: Option<RendererJavaScriptDialogCompletion>,
) -> RendererPendingJavaScriptDialog {
    RendererPendingJavaScriptDialog::new(
        RendererJavaScriptDialogId::new(1),
        source_document,
        RendererJavaScriptDialogSource::ChildFrame {
            frame_id: frame_id.to_owned(),
            local_window_id: 1,
            document_id: 1,
        },
        "https://example.test/dialog-source".to_owned(),
        "alert".to_owned(),
        message.to_owned(),
        String::new(),
        completion,
    )
}

fn renderer_popup_javascript_dialog_for_test(
    source_document: RendererDocumentLifecycleIdentity,
    popup_id: u64,
    popup_document_id: u64,
    message: &str,
    completion: Option<RendererJavaScriptDialogCompletion>,
) -> RendererPendingJavaScriptDialog {
    RendererPendingJavaScriptDialog::new(
        RendererJavaScriptDialogId::new(2),
        source_document,
        RendererJavaScriptDialogSource::LightweightPopup {
            popup_id,
            popup_document_id,
        },
        "https://popup.example/dialog-source".to_owned(),
        "alert".to_owned(),
        message.to_owned(),
        String::new(),
        completion,
    )
}

fn protocol_messages_from_background_events(events: Vec<BackgroundProtocolEvent>) -> Vec<Value> {
    events
        .into_iter()
        .filter_map(BackgroundProtocolEvent::into_wire_message)
        .collect()
}

#[test]
fn background_document_title_uses_its_frozen_page_residence() {
    let mut conn = CdpConnection::default();
    let mut bc = BrowserContext::new("BID-title-source".into());
    bc.set_active_target_id("TID-background");
    bc.attach_active_session("SID-background");
    bc.stage_foreground_target(
        "TID-foreground".into(),
        Some("SID-foreground".into()),
        "about:blank".into(),
        None,
    );
    conn.install_browser_context_fixture_for_test(bc);
    let background_document = renderer_document_identity_for_test(1, 1);
    bind_renderer_document_for_test(
        &mut conn,
        "SID-background",
        "TID-background",
        background_document,
    );
    bind_renderer_document_for_test(
        &mut conn,
        "SID-foreground",
        "TID-foreground",
        renderer_document_identity_for_test(2, 2),
    );
    let owner = CommandOwnerScope::for_route(crate::conn::CdpSessionRoute::PageTarget {
        browser_context_id: "BID-title-source".into(),
        target_id: "TID-background".into(),
        session_key: moli_page_types::DevToolsSessionKey::Primary,
    });
    let title = RendererDocumentTitleChanged {
        source_document: background_document,
        title: "background title".into(),
    };
    assert_eq!(
        conn.apply_renderer_document_title_for_owner(&owner, &title),
        Some(true)
    );
    assert_eq!(
        conn.browser_context
            .as_ref()
            .unwrap()
            .target_info("TID-background")
            .unwrap()["title"],
        json!("background title"),
    );
    bind_renderer_document_for_test(
        &mut conn,
        "SID-background",
        "TID-background",
        renderer_document_identity_for_test(3, 3),
    );
    assert_eq!(
        conn.apply_renderer_document_title_for_owner(&owner, &title),
        None,
        "replacing the background Document still revokes its old title authority"
    );
}

#[test]
fn stale_document_title_cannot_overwrite_replacement_target_metadata() {
    let mut conn = CdpConnection::default();
    let mut bc = BrowserContext::new("BID-title-source".into());
    bc.set_active_target_id("TID-title-source");
    bc.attach_active_session("SID-title-source");
    conn.install_browser_context_fixture_for_test(bc);

    let predecessor = renderer_document_identity_for_test(1, 1);
    bind_renderer_document_for_test(
        &mut conn,
        "SID-title-source",
        "TID-title-source",
        predecessor,
    );
    assert_eq!(
        conn.apply_renderer_document_title_for_owner(
            &CommandOwnerScope::for_session("SID-title-source"),
            &RendererDocumentTitleChanged {
                source_document: predecessor,
                title: "predecessor".to_owned(),
            },
        ),
        Some(true)
    );

    let replacement = renderer_document_identity_for_test(2, 2);
    bind_renderer_document_for_test(
        &mut conn,
        "SID-title-source",
        "TID-title-source",
        replacement,
    );
    assert_eq!(
        conn.apply_renderer_document_title_for_owner(
            &CommandOwnerScope::for_session("SID-title-source"),
            &RendererDocumentTitleChanged {
                source_document: replacement,
                title: "replacement".to_owned(),
            },
        ),
        Some(true)
    );

    assert_eq!(
        conn.apply_renderer_document_title_for_owner(
            &CommandOwnerScope::for_session("SID-title-source"),
            &RendererDocumentTitleChanged {
                source_document: predecessor,
                title: "late predecessor".to_owned(),
            },
        ),
        None,
        "an old renderer Document must lose authority at replacement commit"
    );
    assert_eq!(
        conn.browser_context
            .as_ref()
            .and_then(|context| context.target_info("TID-title-source"))
            .and_then(|target| target["title"].as_str().map(str::to_owned)),
        Some("replacement".to_owned())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn javascript_dialog_drain_consumes_prepared_dialogs_without_page_readback() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-active");
    bc.attach_active_session("SID-1");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    ctx.with_fixture(|conn| {
        assert!(conn.set_page_domain_enabled_for_session_owner(Some("SID-1"), true))
    });
    let page_owner = ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-1"));
    let source_document = renderer_document_identity_for_test(1, 1);
    let mut out: Vec<BackgroundProtocolEvent> = Vec::new();
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_javascript_dialogs_for_test(
                page_owner.clone(),
                Some("SID-1"),
                ctx.with_fixture(|conn| javascript_dialog_scope_for_test(conn, "SID-1")),
                "TID-active",
                vec![renderer_javascript_dialog_for_test(
                    source_document,
                    "FRAME-1",
                    "prepared dialog",
                    None,
                )],
            ),
        ));

    ctx.with_fixture(|conn| {
        super::emit_javascript_dialog_activity_background_events(conn, &mut out, &mut prepared)
    });

    assert_eq!(out.len(), 2);
    let message = out
        .iter()
        .cloned()
        .find_map(BackgroundProtocolEvent::into_wire_message)
        .expect("CDP opening");
    let automation_event = out.into_iter().find_map(|event| event.into_parts().1);
    assert_eq!(message["method"], json!("Page.javascriptDialogOpening"));
    assert_eq!(message["params"]["frameId"], json!("FRAME-1"));
    assert_eq!(message["params"]["type"], json!("alert"));
    assert_eq!(message["params"]["message"], json!("prepared dialog"));
    assert_eq!(message["sessionId"], json!("SID-1"));
    let Some(AutomationEvent::PageJavaScriptDialogOpening(event)) = automation_event else {
        panic!("expected a separate native Page.javascriptDialogOpening fact");
    };
    assert_eq!(
        event.frame_id.as_ref().map(|frame_id| frame_id.as_str()),
        Some("FRAME-1")
    );
    assert_eq!(event.dialog_type, "alert");
    assert_eq!(event.message, "prepared dialog");
    assert!(!event.has_browser_handler);
    ctx.with_fixture(|conn| {
        let installed = {
            conn.target_javascript_dialog_state_for_owner(&crate::conn::CommandOwnerScope::capture(
                conn,
                Some("SID-1"),
            ))
            .expect("target page session state should exist")
            .pending_dialogs()
        };
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].page_owner(), &page_owner);
        assert_eq!(installed[0].source_frame_id(), "FRAME-1");
        assert_eq!(installed[0].message(), "prepared dialog");
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn child_dialog_output_stays_with_its_exact_protocol_attachment() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut browser_context = BrowserContext::new("BID-dialog-attachment".into());
    browser_context.set_active_target_id("TID-dialog-attachment");
    browser_context.attach_active_session("SID-primary");
    assert!(
        browser_context
            .assign_attached_session_to_target("TID-dialog-attachment", "SID-attached".to_owned(),)
    );
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser_context));
    let page_owner =
        ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-attached"));
    ctx.with_fixture(|conn| {
        assert!(conn.set_page_domain_enabled_for_session_owner(Some("SID-attached"), true))
    });
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_javascript_dialogs_for_test(
                page_owner,
                Some("SID-attached"),
                ctx.with_fixture(|conn| javascript_dialog_scope_for_test(conn, "SID-attached")),
                "TID-dialog-attachment",
                vec![renderer_javascript_dialog_for_test(
                    renderer_document_identity_for_test(1, 1),
                    "FRAME-child",
                    "attached-session dialog",
                    None,
                )],
            ),
        ));

    let mut out = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_javascript_dialog_activity_background_events(conn, &mut out, &mut prepared)
    });

    assert_eq!(out.len(), 2);
    let message = out
        .into_iter()
        .find_map(BackgroundProtocolEvent::into_wire_message)
        .expect("CDP opening");
    assert_eq!(message["sessionId"], json!("SID-attached"));
    assert_eq!(message["params"]["frameId"], json!("FRAME-child"));
    ctx.with_fixture(|conn| {
        assert!(
            conn.target_javascript_dialog_state_for_owner(&CommandOwnerScope::for_session(
                "SID-attached"
            ),)
                .expect("primary session state")
                .pending_dialogs()
                .len()
                == 1,
            "the canonical Page residence owns exactly one installed dialog"
        )
    });
    ctx.with_fixture(|conn| {
        assert!(
            std::ptr::eq(
                conn.target_javascript_dialog_state_for_owner(&CommandOwnerScope::for_session(
                    "SID-primary"
                ))
                .unwrap(),
                conn.target_javascript_dialog_state_for_owner(&CommandOwnerScope::for_session(
                    "SID-attached"
                ))
                .unwrap(),
            ),
            "both sessions must address the same Page-owned dialog state"
        )
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn detached_source_attachment_dismisses_prepared_child_dialog() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut browser_context = BrowserContext::new("BID-dialog-detached".into());
    browser_context.set_active_target_id("TID-dialog-detached");
    browser_context.attach_active_session("SID-primary");
    assert!(
        browser_context
            .assign_attached_session_to_target("TID-dialog-detached", "SID-detached".to_owned(),)
    );
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser_context));
    let completion = RendererJavaScriptDialogCompletion::pending();
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_javascript_dialogs_for_test(
                ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-detached")),
                Some("SID-detached"),
                ctx.with_fixture(|conn| javascript_dialog_scope_for_test(conn, "SID-detached")),
                "TID-dialog-detached",
                vec![renderer_javascript_dialog_for_test(
                    renderer_document_identity_for_test(1, 1),
                    "FRAME-detached",
                    "detached attachment dialog",
                    Some(completion.clone()),
                )],
            ),
        ));
    ctx.with_fixture(|conn| {
        assert!(
            conn.browser_context
                .as_mut()
                .expect("browser context")
                .remove_page_session_binding(
                    "TID-dialog-detached",
                    "SID-detached",
                    &moli_page_types::DevToolsSessionKey::Attached("SID-detached".to_owned()),
                )
        )
    });
    ctx.with_fixture(|conn| conn.rollback_attached_session_without_event("SID-detached"));

    let mut out = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_javascript_dialog_activity_background_events(conn, &mut out, &mut prepared)
    });

    assert!(out.is_empty());
    assert!(!completion.finish(true, String::new()));
    assert!(!completion.wait().accepted);
}

#[tokio::test(flavor = "multi_thread")]
async fn pending_popup_dialog_rejects_a_retired_source_attachment() {
    const POPUP_ID: u64 = 76;

    let mut ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut browser_context = BrowserContext::new("BID-popup-stale-source".into());
    browser_context.set_active_target_id("TID-popup-stale-source");
    browser_context.attach_active_session("SID-primary");
    assert!(
        browser_context
            .assign_attached_session_to_target("TID-popup-stale-source", "SID-source".to_owned(),)
    );
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser_context));
    ctx.with_fixture(|conn| {
        conn.set_auto_attach_owner(
            None,
            true,
            false,
            CdpTargetFilter::default_auto_attach(),
            true,
        )
    });
    let page_owner = ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-source"));
    let source_document = renderer_document_identity_for_test(1, 1);
    let completion = RendererJavaScriptDialogCompletion::pending();
    let mut dialog_output =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_javascript_dialogs_for_test(
                page_owner.clone(),
                Some("SID-source"),
                ctx.with_fixture(|conn| javascript_dialog_scope_for_test(conn, "SID-source")),
                "TID-popup-stale-source",
                vec![renderer_popup_javascript_dialog_for_test(
                    source_document,
                    POPUP_ID,
                    8,
                    "stale source popup dialog",
                    Some(completion.clone()),
                )],
            ),
        ));
    let mut out = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_javascript_dialog_activity_background_events(conn, &mut out, &mut dialog_output)
    });
    assert!(
        out.is_empty(),
        "dialog should remain pending before popup creation"
    );

    ctx.with_fixture(|conn| {
        assert!(
            conn.browser_context
                .as_mut()
                .expect("browser context")
                .remove_page_session_binding(
                    "TID-popup-stale-source",
                    "SID-source",
                    &moli_page_types::DevToolsSessionKey::Attached("SID-source".to_owned()),
                )
        )
    });
    ctx.with_fixture(|conn| conn.rollback_attached_session_without_event("SID-source"));
    let mut popup_output =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_popup_activations_for_test(
                page_owner,
                vec![RendererPendingPopupActivation::window(
                    source_document,
                    RendererWindowDocumentSource::RootFrame,
                    true,
                    Some(POPUP_ID),
                    "about:blank".to_owned(),
                    "_blank".to_owned(),
                    RendererPopupDisposition::Background,
                )],
            ),
        ));
    crate::domains::activity::project_frozen_slot_for_test(
        &mut ctx,
        crate::domains::activity::ProtocolOutputSlot::Popup,
        &mut popup_output,
        crate::conn::CommandOwnerScope::for_route(crate::conn::CdpSessionRoute::Browser),
        &mut out,
    )
    .await;

    let messages = protocol_messages_from_background_events(out);
    assert!(
        messages
            .iter()
            .any(|message| message["method"] == json!("Target.attachedToTarget")),
        "the popup must have a real attachment so source retirement is the rejection reason"
    );
    assert!(
        messages
            .iter()
            .all(|message| message["method"] != json!("Page.javascriptDialogOpening"))
    );
    assert!(!completion.finish(true, String::new()));
    assert!(!completion.wait().accepted);
}

#[tokio::test(flavor = "multi_thread")]
async fn lightweight_popup_dialog_waits_for_and_uses_popup_attachment() {
    const POPUP_ID: u64 = 77;

    let mut ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut browser_context = BrowserContext::new("BID-popup-dialog".into());
    browser_context.set_active_target_id("TID-opener");
    browser_context.attach_active_session("SID-opener");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser_context));
    ctx.with_fixture(|conn| {
        assert!(conn.register_automation_javascript_dialog_handler(
            crate::automation::FrontendProtocol::WebDriverClassic,
            true,
        ))
    });
    ctx.with_fixture(|conn| {
        conn.set_auto_attach_owner(
            None,
            true,
            false,
            CdpTargetFilter::default_auto_attach(),
            true,
        )
    });
    let page_owner = ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-opener"));
    let source_dialog_scope =
        ctx.with_fixture(|conn| javascript_dialog_scope_for_test(conn, "SID-opener"));
    let source_document = renderer_document_identity_for_test(1, 1);
    let completion = RendererJavaScriptDialogCompletion::pending();
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_javascript_dialogs_for_test(
                page_owner.clone(),
                Some("SID-opener"),
                source_dialog_scope.clone(),
                "TID-opener",
                vec![renderer_popup_javascript_dialog_for_test(
                    source_document,
                    POPUP_ID,
                    9,
                    "popup-owned dialog",
                    Some(completion.clone()),
                )],
            ),
        ));
    prepared.extend_payload(
        super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_popup_activations_for_test(
                page_owner.clone(),
                vec![RendererPendingPopupActivation::window(
                    source_document,
                    RendererWindowDocumentSource::RootFrame,
                    true,
                    Some(POPUP_ID),
                    "about:blank".to_owned(),
                    "_blank".to_owned(),
                    RendererPopupDisposition::Background,
                )],
            ),
        )
        .into(),
    );

    let mut out = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_javascript_dialog_activity_background_events(conn, &mut out, &mut prepared)
    });
    assert!(
        out.is_empty(),
        "dialog must wait for its popup target instead of falling back to the opener"
    );

    crate::domains::activity::project_frozen_slot_for_test(
        &mut ctx,
        crate::domains::activity::ProtocolOutputSlot::Popup,
        &mut prepared,
        crate::conn::CommandOwnerScope::for_route(crate::conn::CdpSessionRoute::Browser),
        &mut out,
    )
    .await;

    let (popup_target_id, popup_session_id) = ctx.with_fixture(|conn| {
        let browser_context = {
            conn.browser_context_by_id("BID-popup-dialog")
                .expect("popup browser context")
        };
        let popup_target_id = browser_context
            .target_id_for_popup_id(POPUP_ID)
            .expect("popup id should resolve to its created target")
            .to_owned();
        let popup_session_id = browser_context
            .background_target(&popup_target_id)
            .and_then(|target| target.session_id())
            .expect("auto-attached popup session")
            .to_owned();
        (popup_target_id, popup_session_id)
    });
    let dialog_event = out
        .iter()
        .filter_map(|event| event.clone().into_parts().1)
        .find_map(|event| match event {
            AutomationEvent::PageJavaScriptDialogOpening(event) => Some(event),
            _ => None,
        })
        .expect("native automation must observe the popup-owned dialog");
    assert_eq!(
        dialog_event.frame_id.as_ref().map(|frame| frame.as_str()),
        Some(popup_target_id.as_str())
    );
    assert_eq!(dialog_event.message, "popup-owned dialog");
    let observed_messages = protocol_messages_from_background_events(out);
    assert!(
        observed_messages
            .iter()
            .all(|message| message["method"] != "Page.javascriptDialogOpening"),
        "an auto-attached session without Page.enable must not receive CDP dialog events: {observed_messages:?}"
    );
    ctx.with_fixture(|conn| {
        assert!(
            conn.target_javascript_dialog_state_for_owner(
                &crate::conn::CommandOwnerScope::capture(conn, Some("SID-opener"))
            )
            .expect("opener session state")
            .is_empty(),
            "opener session must not own the popup's modal dialog"
        )
    });
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.target_javascript_dialog_state_for_owner(
                &crate::conn::CommandOwnerScope::capture(conn, Some(&popup_session_id))
            )
            .expect("popup session state")
            .pending_dialogs()
            .len(),
            1
        )
    });

    ctx.with_fixture(|conn| {
        assert!(conn.set_page_domain_enabled_for_session_owner(Some(&popup_session_id), true))
    });
    let mut later_dialog =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_javascript_dialogs_for_test(
                page_owner,
                Some("SID-opener"),
                source_dialog_scope,
                "TID-opener",
                vec![renderer_popup_javascript_dialog_for_test(
                    source_document,
                    POPUP_ID,
                    9,
                    "later popup-owned dialog",
                    None,
                )],
            ),
        ));
    let mut later_out = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_javascript_dialog_activity_background_events(
            conn,
            &mut later_out,
            &mut later_dialog,
        )
    });
    let later_messages = protocol_messages_from_background_events(later_out);
    assert!(later_messages.iter().any(|message| {
        message["method"] == json!("Page.javascriptDialogOpening")
            && message["sessionId"] == json!(popup_session_id)
            && message["params"]["message"] == json!("later popup-owned dialog")
    }));
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.target_javascript_dialog_state_for_owner(
                &crate::conn::CommandOwnerScope::capture(conn, Some(&popup_session_id))
            )
            .expect("popup session state")
            .pending_dialogs()
            .len(),
            2,
            "a later output batch should resolve through the existing popup attachment"
        )
    });
    ctx.with_fixture(|conn| {
        conn.with_target_javascript_dialog_state_for_owner_mut(
            &crate::conn::CommandOwnerScope::capture(conn, Some(&popup_session_id)),
            |state| state.clear(),
        )
        .expect("popup session state should clear")
    });
    assert!(!completion.wait().accepted);
}

#[tokio::test(flavor = "multi_thread")]
async fn unattached_popup_dialog_is_dismissed_without_opener_fallback() {
    const POPUP_ID: u64 = 78;

    let mut ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut browser_context = BrowserContext::new("BID-popup-no-session".into());
    browser_context.set_active_target_id("TID-opener-no-session");
    browser_context.attach_active_session("SID-opener-no-session");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser_context));
    let page_owner =
        ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-opener-no-session"));
    let source_document = renderer_document_identity_for_test(1, 1);
    let completion = RendererJavaScriptDialogCompletion::pending();
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_javascript_dialogs_for_test(
                page_owner.clone(),
                Some("SID-opener-no-session"),
                ctx.with_fixture(|conn| {
                    javascript_dialog_scope_for_test(conn, "SID-opener-no-session")
                }),
                "TID-opener-no-session",
                vec![renderer_popup_javascript_dialog_for_test(
                    source_document,
                    POPUP_ID,
                    10,
                    "unattached popup dialog",
                    Some(completion.clone()),
                )],
            ),
        ));
    prepared.extend_payload(
        super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_popup_activations_for_test(
                page_owner,
                vec![RendererPendingPopupActivation::window(
                    source_document,
                    RendererWindowDocumentSource::RootFrame,
                    true,
                    Some(POPUP_ID),
                    "about:blank".to_owned(),
                    "_blank".to_owned(),
                    RendererPopupDisposition::Background,
                )],
            ),
        )
        .into(),
    );

    let mut out = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_javascript_dialog_activity_background_events(conn, &mut out, &mut prepared)
    });
    crate::domains::activity::project_frozen_slot_for_test(
        &mut ctx,
        crate::domains::activity::ProtocolOutputSlot::Popup,
        &mut prepared,
        crate::conn::CommandOwnerScope::for_route(crate::conn::CdpSessionRoute::Browser),
        &mut out,
    )
    .await;

    let messages = protocol_messages_from_background_events(out);
    assert!(
        messages
            .iter()
            .all(|message| message["method"] != json!("Page.javascriptDialogOpening"))
    );
    ctx.with_fixture(|conn| {
        assert!(
            conn.target_javascript_dialog_state_for_owner(
                &crate::conn::CommandOwnerScope::capture(conn, Some("SID-opener-no-session"))
            )
            .expect("opener session state")
            .is_empty()
        )
    });
    assert!(!completion.finish(true, String::new()));
    assert!(!completion.wait().accepted);
}

#[test]
fn renderer_document_epoch_change_retires_page_dialog_scope_once() {
    let mut conn = CdpConnection::default();
    let mut bc = BrowserContext::new("BID-dialog-epoch".into());
    bc.set_active_target_id("TID-dialog-epoch");
    bc.attach_active_session("SID-dialog-epoch");
    conn.install_browser_context_fixture_for_test(bc);
    let first_document = renderer_document_identity_for_test(1, 1);
    bind_renderer_document_for_test(
        &mut conn,
        "SID-dialog-epoch",
        "TID-dialog-epoch",
        first_document,
    );
    let observer = conn
        .runtime_session_owner_slot(Some("SID-dialog-epoch"))
        .expect("target Page runtime slot")
        .javascript_dialog_scope_observer();

    bind_renderer_document_for_test(
        &mut conn,
        "SID-dialog-epoch",
        "TID-dialog-epoch",
        first_document,
    );
    assert!(
        conn.runtime_session_owner_slot(Some("SID-dialog-epoch"))
            .expect("target Page runtime slot")
            .observes_javascript_dialog_scope(&observer),
        "rebinding the same exact renderer Document must preserve prepared dialog output"
    );

    bind_renderer_document_for_test(
        &mut conn,
        "SID-dialog-epoch",
        "TID-dialog-epoch",
        renderer_document_identity_for_test(1, 2),
    );
    assert!(
        !conn
            .runtime_session_owner_slot(Some("SID-dialog-epoch"))
            .expect("target Page runtime slot")
            .observes_javascript_dialog_scope(&observer),
        "a new lifecycle epoch for the same Document token must retire old prepared dialogs"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn javascript_dialog_prepared_action_dismisses_replacement_page_output() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-dialog-stale-page".into());
    bc.set_active_target_id("TID-dialog-stale-page");
    bc.attach_active_session("SID-dialog-stale-page");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    let page_owner =
        ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-dialog-stale-page"));
    let completion = moli_core::page::RendererJavaScriptDialogCompletion::pending();
    let dialog = renderer_javascript_dialog_for_test(
        renderer_document_identity_for_test(1, 1),
        "FRAME-stale-page",
        "stale page dialog",
        Some(completion.clone()),
    );
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_javascript_dialogs_for_test(
                page_owner.clone(),
                Some("SID-dialog-stale-page"),
                ctx.with_fixture(|conn| {
                    javascript_dialog_scope_for_test(conn, "SID-dialog-stale-page")
                }),
                "TID-dialog-stale-page",
                vec![dialog],
            ),
        ));
    ctx.with_fixture(|conn| {
        conn.runtime_session_owner_slot_mut(Some("SID-dialog-stale-page"))
            .expect("test target runtime slot")
            .replace_page_attachment_id_for_test()
    });

    let mut out = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_javascript_dialog_activity_background_events(conn, &mut out, &mut prepared)
    });

    assert!(out.is_empty());
    ctx.with_fixture(|conn| {
        assert!(
            conn.target_javascript_dialog_state_for_owner(
                &crate::conn::CommandOwnerScope::capture(conn, Some("SID-dialog-stale-page"))
            )
            .expect("target page session state")
            .is_empty()
        )
    });
    assert!(
        !completion.finish(true, "late accept".to_owned()),
        "stale apply must already dismiss the renderer completion"
    );
    let result = completion.wait();
    assert!(!result.accepted);
    assert!(result.user_input.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn javascript_dialog_prepared_action_dismisses_retired_dialog_scope() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-dialog-generation".into());
    bc.set_active_target_id("TID-dialog-generation");
    bc.attach_active_session("SID-dialog-generation");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    let page_owner =
        ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-dialog-generation"));
    let completion = moli_core::page::RendererJavaScriptDialogCompletion::pending();
    let dialog = renderer_javascript_dialog_for_test(
        renderer_document_identity_for_test(1, 1),
        "FRAME-dialog-generation",
        "retired dialog",
        Some(completion.clone()),
    );
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_javascript_dialogs_for_test(
                page_owner,
                Some("SID-dialog-generation"),
                ctx.with_fixture(|conn| {
                    javascript_dialog_scope_for_test(conn, "SID-dialog-generation")
                }),
                "TID-dialog-generation",
                vec![dialog],
            ),
        ));
    ctx.with_fixture(|conn| {
        conn.runtime_session_owner_slot_mut(Some("SID-dialog-generation"))
            .expect("target Page runtime slot")
            .retire_javascript_dialog_scope()
    });
    ctx.with_fixture(|conn| {
        conn.with_target_javascript_dialog_state_for_owner_mut(
            &crate::conn::CommandOwnerScope::capture(conn, Some("SID-dialog-generation")),
            |state| state.clear(),
        )
        .expect("target session state should retire its dialog scope")
    });

    let mut out = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_javascript_dialog_activity_background_events(conn, &mut out, &mut prepared)
    });

    assert!(out.is_empty());
    assert!(!completion.finish(true, String::new()));
    assert!(!completion.wait().accepted);
}

#[tokio::test(flavor = "multi_thread")]
async fn javascript_dialog_projection_uses_captured_url_and_frame() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-dialog-source".into());
    bc.set_active_target_id("TID-dialog-source");
    bc.set_committed_url_for_test("https://example.test/current-before-capture".to_owned());
    bc.attach_active_session("SID-dialog-source");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    ctx.with_fixture(|conn| {
        assert!(conn.set_page_domain_enabled_for_session_owner(Some("SID-dialog-source"), true))
    });
    let page_owner =
        ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-dialog-source"));
    let dialog = RendererPendingJavaScriptDialog::new(
        RendererJavaScriptDialogId::new(9),
        renderer_document_identity_for_test(2, 3),
        RendererJavaScriptDialogSource::ChildFrame {
            frame_id: "FRAME-source".to_owned(),
            local_window_id: 4,
            document_id: 5,
        },
        "https://source.example/dialog".to_owned(),
        "alert".to_owned(),
        "source identity".to_owned(),
        String::new(),
        None,
    );
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_javascript_dialogs_for_test(
                page_owner,
                Some("SID-dialog-source"),
                ctx.with_fixture(|conn| {
                    javascript_dialog_scope_for_test(conn, "SID-dialog-source")
                }),
                "TID-dialog-source",
                vec![dialog],
            ),
        ));
    ctx.with_fixture(|conn| {
        conn.browser_context
            .as_mut()
            .expect("browser context")
            .set_committed_url_for_test("https://replacement.example/current".to_owned())
    });

    let mut out = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_javascript_dialog_activity_background_events(conn, &mut out, &mut prepared)
    });

    assert_eq!(out.len(), 2);
    let message = out
        .into_iter()
        .find_map(BackgroundProtocolEvent::into_wire_message)
        .expect("CDP opening");
    assert_eq!(message["params"]["frameId"], json!("FRAME-source"));
    assert_eq!(
        message["params"]["url"],
        json!("https://source.example/dialog")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn canonical_activity_drain_order_survives_ordered_typed_event_stream() {
    let mut ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    ctx.with_fixture(|conn| conn.set_root_target_discovery_enabled(true));
    ctx.with_fixture(|conn| {
        conn.download_behavior
            .set_global("deny".to_owned(), None, true)
    });
    let mut bc = BrowserContext::new("BID-activity-order".into());
    bc.set_active_target_id("TID-activity-order");
    bc.set_committed_url_for_test("https://example.test/page".to_owned());
    bc.attach_active_session("SID-activity-order");
    bc.active_page_target_mut().devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_file_chooser_opened_event_enabled = true;
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-activity-order",
            "TID-activity-order",
            source_document,
        )
    });
    let page_owner =
        ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-activity-order"));

    let mut prepared = ProtocolOutputPayloads::from_slot(InputPreparedOutputSlot::from_outputs(
        InputPreparedOutputs::from_file_chooser_activations_for_test(
            page_owner.clone(),
            "TID-activity-order",
            vec![RendererPendingFileChooserActivation::new(
                source_document,
                Some("TID-activity-order".to_owned()),
                RENDERER_BACKEND_NODE_ID_START + 42,
                false,
            )],
        ),
    ));
    prepared.extend_payload(
        InputPreparedOutputSlot::from_outputs(
            InputPreparedOutputs::from_download_activations_for_test(vec![
                RendererPendingDownloadActivation::new(
                    "https://example.test/report.txt".to_owned(),
                    None,
                    Some("report.txt".to_owned()),
                    None,
                ),
            ]),
        )
        .into(),
    );
    prepared.extend_payload(
        super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_javascript_dialogs_for_test(
                page_owner.clone(),
                Some("SID-activity-order"),
                ctx.with_fixture(|conn| {
                    javascript_dialog_scope_for_test(conn, "SID-activity-order")
                }),
                "TID-activity-order",
                vec![renderer_javascript_dialog_for_test(
                    source_document,
                    "TID-activity-order",
                    "ordered dialog",
                    None,
                )],
            ),
        )
        .into(),
    );
    prepared.extend_payload(
        super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_popup_activations_for_test(
                page_owner.clone(),
                vec![RendererPendingPopupActivation::window(
                    source_document,
                    RendererWindowDocumentSource::RootFrame,
                    true,
                    None,
                    "data:text/html,%3Cmain%3Eordered-popup%3C/main%3E".to_owned(),
                    "_blank".to_owned(),
                    RendererPopupDisposition::Background,
                )],
            ),
        )
        .into(),
    );

    let owner = crate::conn::CommandOwnerScope::for_session("SID-activity-order");
    let mut command_context = crate::conn::CommandDispatchContext::default();
    let projection = crate::domains::activity::PreparedProtocolOutputs::from_slots_for_test(
        [
            ProtocolOutputSlot::FileChooser,
            ProtocolOutputSlot::Download,
            ProtocolOutputSlot::JavascriptDialog,
            ProtocolOutputSlot::Popup,
        ],
        prepared,
    );
    ctx.project_fixture_outputs(projection, owner, &mut command_context)
        .await
        .unwrap();

    let events = command_context.take_protocol_events();
    let parts = events
        .into_iter()
        .map(BackgroundProtocolEvent::into_parts)
        .collect::<Vec<_>>();
    let ordered_methods = parts
        .iter()
        .filter_map(|(message, automation_event)| match automation_event {
            Some(AutomationEvent::BrowserDownloadWillBegin(_)) => Some("Browser.downloadWillBegin"),
            Some(AutomationEvent::BrowserDownloadProgress(_)) => Some("Browser.downloadProgress"),
            Some(AutomationEvent::PageJavaScriptDialogOpening(_)) => {
                Some("Page.javascriptDialogOpening")
            }
            _ => message["method"].as_str(),
        })
        .filter(|method| {
            matches!(
                *method,
                "Page.fileChooserOpened"
                    | "Browser.downloadWillBegin"
                    | "Browser.downloadProgress"
                    | "Page.javascriptDialogOpening"
                    | "Target.targetCreated"
            )
        })
        .collect::<Vec<_>>();

    assert_eq!(
        ordered_methods,
        vec![
            "Page.fileChooserOpened",
            "Browser.downloadWillBegin",
            "Browser.downloadProgress",
            "Page.javascriptDialogOpening",
            "Target.targetCreated",
        ],
        "typed activity sidecars must stay in canonical activity order"
    );
    assert_eq!(
        parts[0].0["params"]["backendNodeId"],
        json!(RENDERER_BACKEND_NODE_ID_START + 42)
    );
    assert!(parts[0].1.is_none());
    assert!(
        parts.iter().any(|(_, event)| matches!(
            event,
            Some(AutomationEvent::BrowserDownloadWillBegin(download))
                if download.suggested_filename == "report.txt"
        )),
        "download willBegin should retain its typed sidecar in the ordered stream"
    );
    assert!(
        parts.iter().any(|(_, event)| matches!(
            event,
            Some(AutomationEvent::PageJavaScriptDialogOpening(dialog))
                if dialog.message == "ordered dialog"
        )),
        "javascript dialog should retain its typed sidecar in the ordered stream"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn later_navigation_drain_order_survives_ordered_typed_event_stream() {
    let mut ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-later-activity-order".into());
    bc.set_active_target_id("TID-later-activity-order");
    bc.set_committed_url_for_test("https://example.test/page".to_owned());
    bc.attach_active_session("SID-later-activity-order");
    bc.active_page_target_mut().devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_lifecycle_events = true;
    bc.active_page_target_mut().devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_domain_enabled = true;
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-later-activity-order",
            "TID-later-activity-order",
            source_document,
        )
    });

    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_child_frame_activity_for_test(ctx.with_fixture(
                |conn| {
                    root_document_attachment_for_test(
                        conn,
                        "SID-later-activity-order",
                        source_document,
                    )
                },
            )),
        ));
    prepared.extend_payload(
        super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_same_document_navigations_for_test(
                ctx.with_fixture(|conn| {
                    page_residence_identity_for_test(conn, "SID-later-activity-order")
                }),
                vec![document_sourced_same_document_navigation_for_test(
                    source_document,
                    "https://example.test/page#ordered",
                )],
            ),
        )
        .into(),
    );
    prepared.extend_payload(
        super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_top_level_location_navigation_for_test(
                ctx.with_fixture(|conn| {
                    page_residence_identity_for_test(conn, "SID-later-activity-order")
                }),
                Some(RendererDocumentSourcedTopLevelLocationNavigation::new(
                    source_document,
                    "data:text/html,%3Cmain%3Eordered-location%3C/main%3E".to_owned(),
                )),
            ),
        )
        .into(),
    );

    let owner = crate::conn::CommandOwnerScope::for_session("SID-later-activity-order");
    let mut command_context = crate::conn::CommandDispatchContext::default();
    let projection = crate::domains::activity::PreparedProtocolOutputs::from_slots_for_test(
        [
            ProtocolOutputSlot::ChildFrameActivity,
            ProtocolOutputSlot::SameDocumentNavigation,
            ProtocolOutputSlot::TopLevelLocationNavigation,
        ],
        prepared,
    );
    ctx.project_fixture_outputs(projection, owner, &mut command_context)
        .await
        .unwrap();

    let work = ctx.with_fixture(take_top_level_location_navigation_work_for_test);
    let (navigation_events, _nested_scheduler_events) = ctx
        .run_fixture_scheduler_work(work)
        .await
        .into_protocol_event_parts();
    assert!(
        !ctx.with_fixture(|conn| conn.take_published_protocol_work())
            .iter()
            .any(|work| work.is_top_level_navigation_owner_action()),
        "executing the concrete navigation must not republish its own owner action"
    );
    command_context
        .protocol_events_mut()
        .extend(navigation_events);

    let events = command_context.take_protocol_events();
    let parts = events
        .into_iter()
        .map(BackgroundProtocolEvent::into_parts)
        .collect::<Vec<_>>();
    let ordered_markers = parts
        .iter()
        .filter_map(|(message, _)| {
            let method = message["method"].as_str()?;
            let params = &message["params"];
            match method {
                "Page.frameAttached"
                    if params["frameId"] == json!("CHILD-FRAME-1")
                        && params["parentFrameId"] == json!("TID-1") =>
                {
                    Some("child-frame-completion")
                }
                "Page.navigatedWithinDocument"
                    if params["url"] == json!("https://example.test/page#ordered") =>
                {
                    Some("same-document-navigation")
                }
                "Page.frameStartedNavigating"
                    if params["url"]
                        == json!("data:text/html,%3Cmain%3Eordered-location%3C/main%3E") =>
                {
                    Some("top-level-location-navigation")
                }
                _ => None,
            }
        })
        .collect::<Vec<_>>();

    let child_frame_completion_index = ordered_markers
        .iter()
        .position(|marker| *marker == "child-frame-completion")
        .expect("child-frame completion marker");
    let same_document_navigation_index = ordered_markers
        .iter()
        .position(|marker| *marker == "same-document-navigation")
        .expect("same-document navigation marker");
    let top_level_location_navigation_index = ordered_markers
        .iter()
        .position(|marker| *marker == "top-level-location-navigation")
        .expect("top-level location navigation marker");

    assert!(
        child_frame_completion_index < same_document_navigation_index
            && same_document_navigation_index < top_level_location_navigation_index,
        "typed navigation activity sidecars must not be appended after later raw activity output: {ordered_markers:?}"
    );
    assert!(
        parts.iter().any(|(_, event)| matches!(
            event,
            Some(AutomationEvent::NavigationFrame(navigation))
                if navigation.kind == NavigationFrameEventKind::Navigated
                    && navigation.frame_id.as_str() == "CHILD-FRAME-1"
                    && navigation.loader_id.as_ref().is_some_and(|loader_id| {
                        loader_id.as_str() == "LOADER-CHILD-FRAME-1"
                    })
                    && navigation.url == "https://example.test/child"
        )),
        "child-frame completion should regain its typed navigation sidecar after out projection"
    );
    assert!(
        parts.iter().any(|(_, event)| matches!(
            event,
            Some(AutomationEvent::SameDocumentNavigation(navigation))
                if navigation.url == "https://example.test/page#ordered"
        )),
        "same-document navigation should regain its typed sidecar after out projection"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_initiated_child_frame_completion_omits_renderer_request_events() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-1");
    bc.set_committed_url_for_test("https://example.test/page".to_owned());
    bc.attach_active_session("SID-1");
    bc.active_page_target_mut().devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_lifecycle_events = true;
    bc.active_page_target_mut().devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_domain_enabled = true;
    bc.active_page_target_mut().devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
        .runtime_session_state
        .runtime_frontend_enabled = true;
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(conn, "SID-1", "TID-1", source_document)
    });
    let mut background_events = Vec::new();
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_child_frame_activity_for_test(ctx.with_fixture(
                |conn| root_document_attachment_for_test(conn, "SID-1", source_document),
            )),
        ));
    let activity = prepared
        .page_mut()
        .and_then(super::PagePreparedOutputSlot::take_child_frame_activity)
        .and_then(|mut activities| activities.pop())
        .expect("test prepared output should carry one child frame activity");

    ctx.with_fixture(|conn| {
        super::emit_prepared_child_frame_activity(
            conn,
            &mut background_events,
            activity,
            Some("CHILD-FRAME-1"),
        )
    });
    let out = protocol_messages_from_background_events(background_events);

    ctx.with_fixture(|conn| {
        assert!(
            conn.runtime_session_owner_slot(Some("SID-1"))
                .expect("runtime owner slot should exist")
                .loaded_page()
                .is_none(),
            "prepared child-frame completion emission must not require a loaded page"
        )
    });
    assert!(out.iter().any(|message| {
        message["method"] == json!("Page.frameAttached")
            && message["params"]["frameId"] == json!("CHILD-FRAME-1")
            && message["params"]["parentFrameId"] == json!("TID-1")
            && message["sessionId"] == json!("SID-1")
    }));
    assert!(out.iter().any(|message| {
        message["method"] == json!("Page.frameNavigated")
            && message["params"]["frame"]["id"] == json!("CHILD-FRAME-1")
            && message["params"]["frame"]["url"] == json!("https://example.test/child")
            && message["sessionId"] == json!("SID-1")
    }));
    assert!(out.iter().any(|message| {
        message["method"] == json!("Page.frameStoppedLoading")
            && message["params"]["frameId"] == json!("CHILD-FRAME-1")
    }));
    assert!(out.iter().any(|message| {
        message["method"] == json!("Page.frameStartedNavigating")
            && message["params"]["frameId"] == json!("CHILD-FRAME-1")
    }));
    assert!(
        !out.iter().any(|message| matches!(
            message["method"].as_str(),
            Some(
                "Page.frameScheduledNavigation"
                    | "Page.frameRequestedNavigation"
                    | "Page.frameClearedScheduledNavigation"
            )
        )),
        "Page.navigate(frameId=child) must not fabricate renderer navigation probes: {out:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn child_frame_activity_emits_navigation_before_init_before_lifecycle_terminal() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-1");
    bc.set_committed_url_for_test("https://example.test/page".to_owned());
    bc.attach_active_session("SID-1");
    bc.active_page_target_mut().devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_lifecycle_events = true;
    bc.active_page_target_mut().devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_domain_enabled = true;
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(conn, "SID-1", "TID-1", source_document)
    });
    let mut background_events = Vec::new();
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_child_frame_activity_for_test(ctx.with_fixture(
                |conn| root_document_attachment_for_test(conn, "SID-1", source_document),
            )),
        ));
    let activity = prepared
        .page_mut()
        .and_then(super::PagePreparedOutputSlot::take_child_frame_activity)
        .and_then(|mut activities| activities.pop())
        .expect("test prepared output should carry one child frame activity");

    ctx.with_fixture(|conn| {
        super::emit_prepared_child_frame_activity(conn, &mut background_events, activity, None)
    });
    let out = protocol_messages_from_background_events(background_events);

    let navigated_index = out
        .iter()
        .position(|message| {
            message["method"] == json!("Page.frameNavigated")
                && message["params"]["frame"]["id"] == json!("CHILD-FRAME-1")
        })
        .expect("child frameNavigated should be emitted");
    let init_index = out
        .iter()
        .position(|message| {
            message["method"] == json!("Page.lifecycleEvent")
                && message["params"]["frameId"] == json!("CHILD-FRAME-1")
                && message["params"]["name"] == json!("init")
        })
        .expect("child init lifecycle should be emitted");
    let stopped_index = out
        .iter()
        .position(|message| {
            message["method"] == json!("Page.frameStoppedLoading")
                && message["params"]["frameId"] == json!("CHILD-FRAME-1")
        })
        .expect("child frameStoppedLoading should be emitted");

    assert!(
        navigated_index < init_index,
        "frameNavigated must precede child init lifecycle output"
    );
    assert!(
        init_index < stopped_index,
        "child lifecycle terminal markers must precede stoppedLoading"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn child_frame_activity_fans_out_page_events_to_enabled_attached_session() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-child-page-fanout".into());
    bc.set_active_target_id("TID-child-page-fanout");
    bc.set_committed_url_for_test("https://example.test/page".to_owned());
    bc.attach_active_session("SID-primary");
    assert!(
        bc.assign_attached_session_to_target("TID-child-page-fanout", "SID-attached".to_owned(),)
    );
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    ctx.with_fixture(|conn| {
        conn.with_target_devtools_session_state_for_session_mut(Some("SID-attached"), |state| {
            state.page_session_state.page_domain_enabled = true;
            state.page_session_state.page_lifecycle_events = true;
        })
        .expect("attached session should expose Page state")
    });

    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-primary",
            "TID-child-page-fanout",
            source_document,
        )
    });
    let activity = ctx.with_fixture(|conn| {
        default_prepared_child_frame_activity_for_test(conn, "SID-primary", source_document)
    });
    let mut background_events = Vec::new();

    ctx.with_fixture(|conn| {
        super::emit_prepared_child_frame_activity(conn, &mut background_events, activity, None)
    });
    let out = protocol_messages_from_background_events(background_events);

    for method in [
        "Page.frameAttached",
        "Page.frameNavigated",
        "Page.frameStoppedLoading",
    ] {
        assert!(
            out.iter().any(|message| {
                message["sessionId"] == json!("SID-attached") && message["method"] == json!(method)
            }),
            "Page-enabled attached session should receive {method}: {out:?}"
        );
        assert!(
            !out.iter().any(|message| {
                message["sessionId"] == json!("SID-primary") && message["method"] == json!(method)
            }),
            "Page-disabled primary session must not receive {method}: {out:?}"
        );
    }
    assert!(out.iter().any(|message| {
        message["sessionId"] == json!("SID-attached")
            && message["method"] == json!("Page.lifecycleEvent")
            && message["params"]["frameId"] == json!("CHILD-FRAME-1")
    }));
}

#[tokio::test(flavor = "multi_thread")]
async fn child_frame_activity_projects_sandboxed_about_blank_from_document_url() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-1");
    bc.set_committed_url_for_test("https://top.example/page".to_owned());
    bc.attach_active_session("SID-1");
    bc.active_page_target_mut().devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_domain_enabled = true;
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(conn, "SID-1", "TID-1", source_document)
    });
    let mut background_events = Vec::new();
    let mut document = super::PagePreparedChildFrameDocumentActivity::from_parts(
        12.5,
        vec![super::PagePreparedChildFrameTreeEvent::Attached {
            frame_id: "CHILD-FRAME-1".to_owned(),
            parent_frame_id: "TID-1".to_owned(),
        }],
        Vec::new(),
        Vec::new(),
        vec![ChildFrameNavigationSnapshot {
            frame_id: "CHILD-FRAME-1".to_owned(),
            parent_frame_id: Some("TID-1".to_owned()),
            loader_id: Some("LID-CHILD-1".to_owned()),
            name: Some("sandboxed-blank".to_owned()),
            url: "about:blank".to_owned(),
            document_open_replacement: false,
            security_origin_inherited: true,
            security_origin_opaque: true,
        }],
        "https://top.example".to_owned(),
        "Secure".to_owned(),
    );
    document.commits = document
        .loads
        .iter()
        .map(|load| load.navigation_commit.clone())
        .collect();
    let activity = ctx.with_fixture(|conn| {
        prepared_child_frame_activity_for_test(conn, "SID-1", source_document, document)
    });

    ctx.with_fixture(|conn| {
        super::emit_prepared_child_frame_activity(conn, &mut background_events, activity, None)
    });
    let out = protocol_messages_from_background_events(background_events);

    let navigated = out
        .iter()
        .find(|message| {
            message["method"] == json!("Page.frameNavigated")
                && message["params"]["frame"]["id"] == json!("CHILD-FRAME-1")
        })
        .expect("child frame navigation event");
    // Page.Frame projects securityOrigin from DocumentLoader::Url while
    // secureContextType still reflects the live inherited security state.
    assert_eq!(navigated["params"]["frame"]["securityOrigin"], json!("://"));
    assert_eq!(
        navigated["params"]["frame"]["secureContextType"],
        json!("Secure")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn unattached_child_frame_activity_uses_captured_owner_for_network_and_lifecycle() {
    use crate::automation::{
        AutomationContext, DevToolsAddNetworkDataCollectorCommand, DevToolsNetworkDataCollectorId,
        DevToolsNetworkDataType, DevToolsTargetId, FrontendProtocol,
    };
    use moli_page_types::DevToolsSessionKey;

    for (network_enabled, lifecycle_enabled, page_enabled) in [
        (true, true, true),
        (true, false, true),
        (false, true, true),
        (true, true, false),
        (false, false, false),
    ] {
        let mut conn = CdpConnection::default();
        let mut foreground = BrowserContext::new("BID-foreground".into());
        foreground.set_active_target_id("TID-foreground");
        foreground
            .active_page_target_mut()
            .runtime_slot
            .enable_primary_network_events();
        foreground.active_page_target_mut().devtools_sessions[DevToolsSessionKey::Primary]
            .page_session_state
            .page_lifecycle_events = !lifecycle_enabled;
        conn.install_browser_context_fixture_for_test(foreground);

        let mut background = BrowserContext::new("BID-background".into());
        background.set_active_target_id("TID-background");
        let target = background.active_page_target_mut();
        target.devtools_sessions[DevToolsSessionKey::Primary]
            .page_session_state
            .page_domain_enabled = page_enabled;
        target.devtools_sessions[DevToolsSessionKey::Primary]
            .page_session_state
            .page_lifecycle_events = lifecycle_enabled;
        if network_enabled {
            target.runtime_slot.enable_primary_network_events();
        }
        conn.push_inactive_browser_context_fixture_for_test(background);
        let owner = CommandOwnerScope::for_route(crate::conn::CdpSessionRoute::PageTarget {
            browser_context_id: "BID-background".into(),
            target_id: "TID-background".into(),
            session_key: DevToolsSessionKey::Primary,
        });
        assert_eq!(owner.session_id(), None);
        let source_document = renderer_document_identity_for_test(1, 1);
        bind_renderer_document_for_owner_for_test(
            &mut conn,
            &owner,
            "TID-background",
            source_document,
        );

        for label in ["foreground", "background"] {
            conn.network_data_collectors
                .add_collector(DevToolsAddNetworkDataCollectorCommand {
                    context: AutomationContext {
                        protocol: FrontendProtocol::WebDriverBidi,
                        session_id: None,
                        target_id: None,
                        browser_context_id: None,
                    },
                    collector_id: DevToolsNetworkDataCollectorId::from(format!(
                        "collector-{label}"
                    )),
                    data_types: vec![DevToolsNetworkDataType::Response],
                    max_encoded_data_size: 1000,
                    target_ids: vec![DevToolsTargetId::from(format!("TID-{label}"))],
                    browser_context_ids: Vec::new(),
                })
                .expect("valid context-scoped collector");
        }
        let network = ChildFrameDocumentNetworkSnapshot {
            phase: Default::default(),
            request_url: "https://example.test/child".into(),
            request_method: "GET".into(),
            request_headers: Vec::new(),
            final_url: "https://example.test/child".into(),
            status: 200,
            response_headers: vec![("Content-Type".into(), b"text/html".to_vec())],
            encoded_data_length: 10,
            response_body: Some(SubresourceResponseBody::from_bytes(b"child body".to_vec())),
            from_cache: false,
            cache_state: Default::default(),
            request_body: None,
            request_load_metadata: None,
            redirect_chain: Vec::new(),
            network_response_extra_info: None,
            network_metadata: Default::default(),
            preload_state: Default::default(),
            resource_timing_body_visible: false,
            resource_timing_response: None,
            resource_timing_allowed: false,
            resource_timing_redirected: false,
            resource_timing_protocol: None,
        };
        let mut document = super::PagePreparedChildFrameDocumentActivity::from_parts(
            12.5,
            vec![super::PagePreparedChildFrameTreeEvent::Attached {
                frame_id: "CHILD-background".into(),
                parent_frame_id: "TID-background".into(),
            }],
            Vec::new(),
            vec![
                ChildFrameDocumentNetworkActivitySnapshot {
                    frame_id: "RETIRED-CHILD-background".into(),
                    parent_frame_id: Some("TID-background".into()),
                    loader_id: "LID-historical-background".into(),
                    snapshot: network.clone(),
                },
                ChildFrameDocumentNetworkActivitySnapshot {
                    frame_id: "CHILD-background".into(),
                    parent_frame_id: Some("TID-background".into()),
                    loader_id: "LID-background".into(),
                    snapshot: network,
                },
            ],
            vec![ChildFrameNavigationSnapshot {
                frame_id: "CHILD-background".into(),
                parent_frame_id: Some("TID-background".into()),
                loader_id: Some("LID-background".into()),
                name: None,
                url: "https://example.test/child".into(),
                document_open_replacement: false,
                security_origin_inherited: false,
                security_origin_opaque: false,
            }],
            "https://example.test".into(),
            "Secure".into(),
        );
        document.commits = document
            .loads
            .iter()
            .map(|load| load.navigation_commit.clone())
            .collect();
        let binding = conn
            .target_root_document_protocol_attachment_identity_for_owner(&owner, source_document)
            .expect("unattached background Page has a frozen root Document");
        let activity = super::PagePreparedChildFrameActivity::from_document(binding, document);
        let mut events = Vec::new();
        super::emit_prepared_child_frame_activity(&mut conn, &mut events, activity, None);

        assert!(
            !events.is_empty(),
            "background events must survive route binding"
        );
        assert!(events.iter().all(|event| {
            event.protocol_session_id().is_none()
                && event.navigation_gate_target_id() == Some("TID-background")
                && event.route_is_current(&conn)
        }));
        let messages = protocol_messages_from_background_events(events.clone());
        assert_eq!(
            messages
                .iter()
                .any(|message| message["method"] == "Page.lifecycleEvent"),
            lifecycle_enabled && page_enabled,
            "lifecycle subscription must come from the background Page: {messages:?}",
        );
        assert_eq!(
            messages
                .iter()
                .any(|message| message["method"] == "Page.frameAttached"),
            page_enabled
        );
        assert!(events.iter().cloned().map(BackgroundProtocolEvent::into_parts).any(|(_, fact)| matches!(fact,
            Some(crate::automation::AutomationEvent::DocumentLifecycle(event)) if event.phase == crate::automation::DocumentLifecyclePhase::Load
                && event.target_id.as_str() == "TID-background" && event.frame_id.as_str() == "CHILD-background")));
        for request_id in ["LID-background", "LID-historical-background"] {
            assert_eq!(
                messages.iter().any(|message| {
                    message["method"] == "Network.loadingFinished"
                        && message["params"]["requestId"] == request_id
                }),
                network_enabled,
            );
            let background_body = conn
                .runtime_session_owner_slot_for_owner(&owner)
                .unwrap()
                .captured_response_body(request_id);
            assert_eq!(background_body.is_some(), network_enabled);
            assert!(
                conn.runtime_session_owner_slot(None)
                    .unwrap()
                    .captured_response_body(request_id)
                    .is_none()
            );
            let collected = conn
                .network_data_collectors
                .collected_body(request_id, DevToolsNetworkDataType::Response);
            assert_eq!(collected.is_some(), network_enabled);
            if let Some(collected) = collected {
                assert!(collected.was_collected_by("collector-background"));
                assert!(!collected.was_collected_by("collector-foreground"));
                assert_eq!(collected.body_bytes_limited(1000).unwrap(), b"child body");
            }
        }
        assert_eq!(conn.browser_context.as_ref().unwrap().id, "BID-foreground");
        // Capturing the correct owner must not weaken the queued event's
        // revocation when that Page replaces its root Document.
        bind_renderer_document_for_owner_for_test(
            &mut conn,
            &owner,
            "TID-background",
            renderer_document_identity_for_test(2, 2),
        );
        assert!(events.iter().all(|event| !event.route_is_current(&conn)));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn child_frame_activity_emits_document_network_events_before_load_completion() {
    let mut conn = CdpConnection::default();
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-1");
    bc.set_committed_url_for_test("https://example.test/page".to_owned());
    bc.attach_active_session("SID-1");
    assert!(bc.assign_attached_session_to_target("TID-1", "SID-ATTACHED".to_owned(),));
    conn.install_browser_context_fixture_for_test(bc);
    assert!(conn.enable_network_listener_for_session_owner(Some("SID-1")));
    assert!(conn.enable_network_listener_for_session_owner(Some("SID-ATTACHED")));
    let source_document = renderer_document_identity_for_test(1, 1);
    bind_renderer_document_for_test(&mut conn, "SID-1", "TID-1", source_document);
    let mut background_events = Vec::new();
    let network = ChildFrameDocumentNetworkSnapshot {
        phase: Default::default(),
        request_url: "https://example.test/child".to_owned(),
        request_method: "GET".to_owned(),
        request_headers: vec![("Accept".to_owned(), "text/html".to_owned())],
        final_url: "https://example.test/child".to_owned(),
        status: 200,
        response_headers: vec![("Content-Type".to_owned(), b"text/html".to_vec())],
        encoded_data_length: 3,
        response_body: Some(SubresourceResponseBody::from_bytes(vec![0x00, 0xff, b'a'])),
        from_cache: true,
        cache_state: moli_fetch::ResponseCacheState::Local,
        request_body: None,
        request_load_metadata: None,
        redirect_chain: Vec::new(),
        network_response_extra_info: None,
        network_metadata: Default::default(),
        preload_state: Default::default(),
        resource_timing_body_visible: false,
        resource_timing_response: None,
        resource_timing_allowed: false,
        resource_timing_redirected: false,
        resource_timing_protocol: None,
    };
    let document = super::PagePreparedChildFrameDocumentActivity::from_parts(
        12.5,
        vec![super::PagePreparedChildFrameTreeEvent::Attached {
            frame_id: "CHILD-FRAME-1".to_owned(),
            parent_frame_id: "TID-1".to_owned(),
        }],
        Vec::new(),
        vec![ChildFrameDocumentNetworkActivitySnapshot {
            frame_id: "CHILD-FRAME-1".to_owned(),
            parent_frame_id: Some("TID-1".to_owned()),
            loader_id: "LID-CHILD-1".to_owned(),
            snapshot: network,
        }],
        Vec::new(),
        "https://example.test".to_owned(),
        "Secure".to_owned(),
    );
    let activity =
        prepared_child_frame_activity_for_test(&conn, "SID-1", source_document, document);

    super::emit_prepared_child_frame_activity(&mut conn, &mut background_events, activity, None);
    let out = protocol_messages_from_background_events(background_events);
    assert!(
        !out.iter().any(|message| matches!(
            message["method"].as_str(),
            Some("Page.frameNavigated" | "Page.frameStoppedLoading")
        )),
        "a completed network response must be observable before document lifecycle completion: {out:?}"
    );

    let request = out
        .iter()
        .find(|message| message["method"] == json!("Network.requestWillBeSent"))
        .expect("child document request event");
    assert_eq!(request["sessionId"], json!("SID-1"));
    assert_eq!(request["params"]["frameId"], json!("CHILD-FRAME-1"));
    assert_eq!(request["params"]["loaderId"], json!("LID-CHILD-1"));
    assert_eq!(
        request["params"]["request"]["url"],
        json!("https://example.test/child")
    );
    assert_eq!(request["params"]["type"], json!("Document"));

    let request_index = out
        .iter()
        .position(|message| message["method"] == json!("Network.requestWillBeSent"))
        .expect("child document request event index");
    let cached_index = out
        .iter()
        .position(|message| message["method"] == json!("Network.requestServedFromCache"))
        .expect("child document cache event");
    let response = out
        .iter()
        .find(|message| message["method"] == json!("Network.responseReceived"))
        .expect("child document response event");
    let response_index = out
        .iter()
        .position(|message| message["method"] == json!("Network.responseReceived"))
        .expect("child document response event index");
    assert!(request_index < cached_index && cached_index < response_index);
    assert_eq!(
        out[cached_index]["params"]["requestId"],
        json!("LID-CHILD-1")
    );
    assert_eq!(response["params"]["frameId"], json!("CHILD-FRAME-1"));
    assert_eq!(response["params"]["loaderId"], json!("LID-CHILD-1"));
    assert_eq!(
        response["params"]["response"]["url"],
        json!("https://example.test/child")
    );
    assert_eq!(response["params"]["response"]["status"], json!(200));
    assert_eq!(response["params"]["response"]["fromDiskCache"], json!(true));

    let data = out
        .iter()
        .find(|message| message["method"] == json!("Network.dataReceived"))
        .expect("child document dataReceived event");
    assert_eq!(data["params"]["requestId"], json!("LID-CHILD-1"));
    assert_eq!(data["params"]["dataLength"], json!(3));
    assert_eq!(data["params"]["encodedDataLength"], json!(0));
    let finished = out
        .iter()
        .find(|message| message["method"] == json!("Network.loadingFinished"))
        .expect("child document loadingFinished event");
    assert_eq!(finished["params"]["requestId"], json!("LID-CHILD-1"));
    assert_eq!(finished["params"]["encodedDataLength"], json!(0));
    assert!(out.iter().any(|message| {
        message["sessionId"] == json!("SID-ATTACHED")
            && message["method"] == json!("Network.loadingFinished")
            && message["params"]["requestId"] == json!("LID-CHILD-1")
    }));

    let mut ctx = TestContext::from_conn(conn);
    ctx.process_async(json!({
        "id": 7_501,
        "method": "Network.getResponseBody",
        "sessionId": "SID-1",
        "params": { "requestId": "LID-CHILD-1" }
    }))
    .await;
    ctx.expect_result(
        7_501,
        json!({ "body": "AP9h", "base64Encoded": true }),
        Some("SID-1"),
    );
    ctx.process_async(json!({
        "id": 7_504,
        "method": "Network.getResponseBody",
        "sessionId": "SID-ATTACHED",
        "params": { "requestId": "LID-CHILD-1" }
    }))
    .await;
    ctx.expect_result(
        7_504,
        json!({ "body": "AP9h", "base64Encoded": true }),
        Some("SID-ATTACHED"),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_child_document_response_emits_network_without_navigation_or_lifecycle() {
    let mut conn = CdpConnection::default();
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-1");
    bc.set_committed_url_for_test("https://example.test/page".to_owned());
    bc.attach_active_session("SID-1");
    bc.active_page_target_mut().devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_lifecycle_events = true;
    bc.active_page_target_mut().devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_domain_enabled = true;
    conn.install_browser_context_fixture_for_test(bc);
    assert!(conn.enable_network_listener_for_session_owner(Some("SID-1")));
    let source_document = renderer_document_identity_for_test(1, 1);
    bind_renderer_document_for_test(&mut conn, "SID-1", "TID-1", source_document);
    let document = super::PagePreparedChildFrameDocumentActivity::from_parts(
        19.25,
        Vec::new(),
        Vec::new(),
        vec![ChildFrameDocumentNetworkActivitySnapshot {
            frame_id: "RETIRED-CHILD-FRAME".to_owned(),
            parent_frame_id: Some("TID-1".to_owned()),
            loader_id: "LID-RETIRED-CHILD".to_owned(),
            snapshot: ChildFrameDocumentNetworkSnapshot {
                phase: Default::default(),
                request_url: "https://example.test/retired-child".to_owned(),
                request_method: "GET".to_owned(),
                request_headers: Vec::new(),
                final_url: "https://example.test/retired-child".to_owned(),
                status: 200,
                response_headers: vec![("Content-Type".to_owned(), b"text/html".to_vec())],
                encoded_data_length: 21,
                response_body: Some(SubresourceResponseBody::from_bytes(
                    b"historical child body".to_vec(),
                )),
                from_cache: false,
                cache_state: Default::default(),
                request_body: None,
                request_load_metadata: None,
                redirect_chain: Vec::new(),
                network_response_extra_info: None,
                network_metadata: Default::default(),
                preload_state: Default::default(),
                resource_timing_body_visible: false,
                resource_timing_response: None,
                resource_timing_allowed: false,
                resource_timing_redirected: false,
                resource_timing_protocol: None,
            },
        }],
        Vec::new(),
        "https://example.test".to_owned(),
        "Secure".to_owned(),
    );
    let activity =
        prepared_child_frame_activity_for_test(&conn, "SID-1", source_document, document);
    let mut background_events = Vec::new();

    super::emit_prepared_child_frame_activity(&mut conn, &mut background_events, activity, None);
    let out = protocol_messages_from_background_events(background_events);

    assert_eq!(
        out.iter()
            .filter(|message| {
                matches!(
                    message["method"].as_str(),
                    Some(
                        "Network.requestWillBeSent"
                            | "Network.responseReceived"
                            | "Network.dataReceived"
                            | "Network.loadingFinished"
                    )
                )
            })
            .count(),
        4,
        "historical response should retain its complete Network event family: {out:?}"
    );
    assert_eq!(
        out.iter()
            .filter_map(|message| message["method"].as_str())
            .filter(|method| method.starts_with("Network."))
            .collect::<Vec<_>>(),
        vec![
            "Network.requestWillBeSent",
            "Network.responseReceived",
            "Network.dataReceived",
            "Network.loadingFinished",
        ],
        "historical response must preserve the request/response/data/finish protocol order"
    );
    assert!(
        out.iter().all(|message| {
            !matches!(
                message["method"].as_str(),
                Some(
                    "Page.frameNavigated"
                        | "Page.frameStartedLoading"
                        | "Page.frameStoppedLoading"
                        | "Page.frameStartedNavigating"
                        | "Page.frameRequestedNavigation"
                        | "Page.frameScheduledNavigation"
                        | "Page.lifecycleEvent"
                )
            )
        }),
        "historical Network-only output must not imply a commit or lifecycle transition: {out:?}"
    );
    let request = out
        .iter()
        .find(|message| message["method"] == json!("Network.requestWillBeSent"))
        .expect("historical request event");
    assert_eq!(request["params"]["frameId"], json!("RETIRED-CHILD-FRAME"));
    assert_eq!(request["params"]["loaderId"], json!("LID-RETIRED-CHILD"));

    let mut ctx = TestContext::from_conn(conn);
    ctx.process_async(json!({
        "id": 7_502,
        "method": "Network.getResponseBody",
        "sessionId": "SID-1",
        "params": { "requestId": "LID-RETIRED-CHILD" }
    }))
    .await;
    ctx.expect_result(
        7_502,
        json!({ "body": "historical child body", "base64Encoded": false }),
        Some("SID-1"),
    );
}

fn child_document_network_headers() -> ChildFrameDocumentNetworkSnapshot {
    ChildFrameDocumentNetworkSnapshot {
        phase: Default::default(),
        request_url: "https://example.test/legacy-child".to_owned(),
        request_method: "GET".to_owned(),
        request_headers: Vec::new(),
        final_url: "https://example.test/legacy-child".to_owned(),
        status: 200,
        response_headers: vec![("Content-Type".to_owned(), b"text/html".to_vec())],
        encoded_data_length: 0,
        response_body: None,
        from_cache: false,
        cache_state: Default::default(),
        request_body: None,
        request_load_metadata: None,
        redirect_chain: Vec::new(),
        network_response_extra_info: None,
        network_metadata: Default::default(),
        preload_state: Default::default(),
        resource_timing_body_visible: false,
        resource_timing_response: None,
        resource_timing_allowed: false,
        resource_timing_redirected: false,
        resource_timing_protocol: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn streamed_child_document_finishes_once_with_the_complete_body() {
    use moli_page_types::ChildFrameDocumentNetworkPhase as Phase;

    let mut conn = CdpConnection::default();
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-1");
    bc.attach_active_session("SID-1");
    conn.install_browser_context_fixture_for_test(bc);
    assert!(conn.enable_network_listener_for_session_owner(Some("SID-1")));
    let mut snapshot = child_document_network_headers();
    let mut emit = |network: &ChildFrameDocumentNetworkSnapshot| {
        let mut events = Vec::new();
        crate::domains::network::emit_child_document_navigation_network_background_events(
            &mut conn,
            &mut events,
            &CommandOwnerScope::for_session("SID-1"),
            "CHILD-FRAME-1",
            "LID-CHILD-1",
            "LID-CHILD-1",
            12.5,
            network,
        );
        protocol_messages_from_background_events(events)
    };
    snapshot.phase = Phase::ResponseStarted;
    let headers = emit(&snapshot);
    assert_eq!(
        headers
            .iter()
            .map(|event| event["method"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Network.requestWillBeSent", "Network.responseReceived"]
    );
    snapshot.phase = Phase::BodyFinished;
    snapshot.encoded_data_length = 6;
    snapshot.response_body = Some(SubresourceResponseBody::from_bytes(b"abcdef".to_vec()));
    let terminal = emit(&snapshot);
    assert_eq!(terminal.len(), 2);
    assert_eq!(terminal[0]["method"], "Network.dataReceived");
    assert_eq!(terminal[0]["params"]["dataLength"], 6);
    assert_eq!(terminal[1]["method"], "Network.loadingFinished");
    assert_eq!(terminal[1]["params"]["encodedDataLength"], 6);
    let mut ctx = TestContext::from_conn(conn);
    ctx.process_async(json!({
        "id": 7_504,
        "method": "Network.getResponseBody",
        "sessionId": "SID-1",
        "params": { "requestId": "LID-CHILD-1" }
    }))
    .await;
    ctx.expect_result(
        7_504,
        json!({ "body": "abcdef", "base64Encoded": false }),
        Some("SID-1"),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn child_document_network_without_body_records_known_no_data() {
    let mut conn = CdpConnection::default();
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-1");
    bc.attach_active_session("SID-1");
    conn.install_browser_context_fixture_for_test(bc);
    assert!(conn.enable_network_listener_for_session_owner(Some("SID-1")));
    let snapshot = child_document_network_headers();
    let mut background_events = Vec::new();

    crate::domains::network::emit_child_document_navigation_network_background_events(
        &mut conn,
        &mut background_events,
        &CommandOwnerScope::for_session("SID-1"),
        "CHILD-FRAME-LEGACY",
        "LID-CHILD-LEGACY",
        "LID-CHILD-LEGACY",
        12.5,
        &snapshot,
    );

    let messages = protocol_messages_from_background_events(background_events);
    assert!(
        messages
            .iter()
            .any(|message| message["method"] == json!("Network.loadingFinished"))
    );
    let mut ctx = TestContext::from_conn(conn);
    ctx.process_async(json!({
        "id": 7_503,
        "method": "Network.getResponseBody",
        "sessionId": "SID-1",
        "params": { "requestId": "LID-CHILD-LEGACY" }
    }))
    .await;
    ctx.expect_error(
        7_503,
        -32000,
        "No data found for resource with given identifier",
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn child_frame_activity_drain_preserves_prepared_attachment_only_token() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-1");
    bc.set_committed_url_for_test("https://example.test/page".to_owned());
    bc.attach_active_session("SID-1");
    bc.active_page_target_mut().devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_domain_enabled = true;
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(conn, "SID-1", "TID-1", source_document)
    });
    let document = super::PagePreparedChildFrameDocumentActivity::from_parts(
        12.5,
        vec![super::PagePreparedChildFrameTreeEvent::Attached {
            frame_id: "CHILD-FRAME-ATTACH-ONLY".to_owned(),
            parent_frame_id: "TID-1".to_owned(),
        }],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        "https://example.test".to_owned(),
        "Secure".to_owned(),
    );
    let outputs = super::PagePreparedOutputs {
        javascript_dialogs: Vec::new(),
        window_open_events: Vec::new(),
        popup_activations: Vec::new(),
        document_title_changes: Vec::new(),
        document_lifecycle_events: Vec::new(),
        child_frame_activities: vec![super::PagePreparedChildFrameActivity::from_document(
            ctx.with_fixture(|conn| {
                root_document_attachment_for_test(conn, "SID-1", source_document)
            }),
            document,
        )],
        same_document_navigations: Vec::new(),
        top_level_location_navigation: None,
    };
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(outputs));
    let owner = crate::conn::CommandOwnerScope::for_session("SID-1");
    let mut command_context = crate::conn::CommandDispatchContext::default();
    let mut context = ProtocolOutputProjectionContext::new(&owner, &mut command_context);

    ctx.with_fixture(|conn| {
        super::output::project_page_output_finite(
            ProtocolOutputSlot::ChildFrameActivity,
            conn,
            &mut context,
            &mut prepared,
        )
    });

    let events = context
        .command
        .take_protocol_events()
        .into_iter()
        .filter_map(BackgroundProtocolEvent::into_wire_message)
        .collect::<Vec<_>>();
    assert_eq!(
        events
            .iter()
            .filter(|message| message["method"] == json!("Page.frameAttached"))
            .count(),
        1,
        "prepared child-frame completion must not drop attachment-only tokens"
    );
    assert!(events.iter().any(|message| {
        message["method"] == json!("Page.frameAttached")
            && message["params"]["frameId"] == json!("CHILD-FRAME-ATTACH-ONLY")
            && message["params"]["parentFrameId"] == json!("TID-1")
            && message["sessionId"] == json!("SID-1")
    }));
    assert!(
        events
            .iter()
            .all(|message| message["method"] != json!("Page.frameNavigated")),
        "attachment-only child-frame token should not synthesize navigation events"
    );
    ctx.with_fixture(|conn| {
        assert!(
            conn.runtime_session_owner_slot(Some("SID-1"))
                .expect("runtime owner slot should exist")
                .loaded_page()
                .is_none(),
            "prepared attachment-only emission must not require live page readback"
        )
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn prepared_child_frame_activity_does_not_follow_replacement_page_residence() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut browser_context = BrowserContext::new("BID-child-page-owner".into());
    browser_context.set_active_target_id("TID-child-page-owner");
    browser_context.set_committed_url_for_test("https://example.test/page".to_owned());
    browser_context.attach_active_session("SID-child-page-owner");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser_context));
    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-child-page-owner",
            "TID-child-page-owner",
            source_document,
        )
    });
    let activity = ctx.with_fixture(|conn| {
        default_prepared_child_frame_activity_for_test(
            conn,
            "SID-child-page-owner",
            source_document,
        )
    });
    ctx.with_fixture(|conn| {
        conn.runtime_session_owner_slot_mut(Some("SID-child-page-owner"))
            .expect("test runtime owner")
            .replace_page_attachment_id_for_test()
    });

    let mut events = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_prepared_child_frame_activity(conn, &mut events, activity, None)
    });

    assert!(
        events.is_empty(),
        "retired Page output must not be projected through its replacement attachment"
    );
    ctx.with_fixture(|conn| {
        assert!(
            !conn.has_attached_child_frame_id("CHILD-FRAME-1"),
            "retired Page output must not mutate the replacement attached-frame registry"
        )
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn prepared_child_frame_activity_does_not_follow_root_document_open_replacement() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut browser_context = BrowserContext::new("BID-child-root-document".into());
    browser_context.set_active_target_id("TID-child-root-document");
    browser_context.set_committed_url_for_test("https://example.test/page".to_owned());
    browser_context.attach_active_session("SID-child-root-document");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser_context));
    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-child-root-document",
            "TID-child-root-document",
            source_document,
        )
    });
    let activity = ctx.with_fixture(|conn| {
        default_prepared_child_frame_activity_for_test(
            conn,
            "SID-child-root-document",
            source_document,
        )
    });
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-child-root-document",
            "TID-child-root-document",
            renderer_document_identity_for_test(2, 2),
        )
    });

    let mut events = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_prepared_child_frame_activity(conn, &mut events, activity, None)
    });

    assert!(
        events.is_empty(),
        "old root Document output must not appear in the document.open replacement"
    );
    ctx.with_fixture(|conn| {
        assert!(
            !conn.has_attached_child_frame_id("CHILD-FRAME-1"),
            "old root Document output must not mutate the replacement child-frame registry"
        )
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn prepared_child_frame_activity_keeps_implicit_owner_after_foreground_changes() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut browser = BrowserContext::new("BID-child-owner".into());
    browser.set_active_target_id("TID-1");
    browser.attach_active_session("SID-1");
    browser.active_page_target_mut().devtools_sessions
        [moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_domain_enabled = true;
    browser.stage_background_target(
        "TID-2".into(),
        Some("SID-2".into()),
        "about:blank".into(),
        None,
        None,
    );
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser));
    ctx.with_fixture(|conn| assert!(conn.enable_network_listener_for_session_owner(Some("SID-1"))));
    ctx.with_fixture(|conn| assert!(conn.enable_network_listener_for_session_owner(Some("SID-2"))));
    let source = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| bind_renderer_document_for_test(conn, "SID-1", "TID-1", source));
    let residence = ctx.with_fixture(|conn| {
        conn.target_page_residence_identity_for_session(Some("SID-1"))
            .unwrap()
    });
    let binding = crate::conn::TargetRootDocumentProtocolAttachmentIdentity::new(
        crate::conn::TargetPageProtocolAttachmentIdentity::new(residence, None),
        source,
    );
    let child_id = "child-with-implicit-owner";
    let loader_id = "child-with-implicit-owner-loader";
    let document = super::PagePreparedChildFrameDocumentActivity::from_parts(
        12.5,
        vec![super::PagePreparedChildFrameTreeEvent::Attached {
            frame_id: child_id.into(),
            parent_frame_id: "TID-1".into(),
        }],
        Vec::new(),
        vec![ChildFrameDocumentNetworkActivitySnapshot {
            frame_id: child_id.into(),
            parent_frame_id: Some("TID-1".into()),
            loader_id: loader_id.into(),
            snapshot: ChildFrameDocumentNetworkSnapshot {
                phase: Default::default(),
                request_url: "https://example.test/child".into(),
                request_method: "GET".into(),
                request_headers: Vec::new(),
                final_url: "https://example.test/child".into(),
                status: 200,
                response_headers: Vec::new(),
                encoded_data_length: 5,
                response_body: Some(SubresourceResponseBody::from_bytes(b"child".to_vec())),
                from_cache: false,
                cache_state: Default::default(),
                request_body: None,
                request_load_metadata: None,
                redirect_chain: Vec::new(),
                network_response_extra_info: None,
                network_metadata: Default::default(),
                preload_state: Default::default(),
                resource_timing_body_visible: false,
                resource_timing_response: None,
                resource_timing_allowed: false,
                resource_timing_redirected: false,
                resource_timing_protocol: None,
            },
        }],
        Vec::new(),
        "https://example.test".into(),
        "Secure".into(),
    );
    let activity = super::PagePreparedChildFrameActivity::from_document(binding, document);
    ctx.with_fixture(|conn| {
        conn.with_target_host_for_session_mut(Some("SID-2"), |state| {
            state
                .document
                .observe_frame_index_document(renderer_document_identity_for_test(2, 1));
            state
                .document
                .frame_index
                .insert(crate::frame_index::FrameRecord::new(
                    "peer-child",
                    Some("TID-2".into()),
                    "TID-2",
                    Some("BID-1".into()),
                ));
        })
        .unwrap()
    });
    ctx.with_fixture(|conn| {
        conn.browser_context
            .as_mut()
            .unwrap()
            .set_active_target_id("TID-2")
    });

    let mut events = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_prepared_child_frame_activity(conn, &mut events, activity, None)
    });
    assert!(!events.is_empty());
    ctx.with_fixture(|conn| assert!(events.iter().all(|event| event.route_is_current(conn))));
    ctx.with_fixture(|conn| {
        assert!(
            conn.target_host_for_session(Some("SID-1"))
                .unwrap()
                .document
                .has_attached_child_frame_id(child_id)
        )
    });
    ctx.with_fixture(|conn| {
        let peer = conn.target_host_for_session(Some("SID-2")).unwrap();
        assert!(peer.document.has_attached_child_frame_id("peer-child"));
        assert!(!peer.document.has_attached_child_frame_id(child_id));
    });
    ctx.with_fixture(|conn| {
        assert!(
            conn.runtime_session_owner_slot(Some("SID-1"))
                .unwrap()
                .has_captured_response_body(loader_id)
        )
    });
    ctx.with_fixture(|conn| {
        assert!(
            !conn
                .runtime_session_owner_slot(Some("SID-2"))
                .unwrap()
                .has_captured_response_body(loader_id)
        )
    });
    let messages = protocol_messages_from_background_events(events);
    assert!(
        messages
            .iter()
            .all(|message| message["sessionId"] == "SID-1")
    );
    assert!(
        messages
            .iter()
            .any(|message| message["method"] == "Page.frameAttached")
    );
    assert!(
        messages
            .iter()
            .any(|message| message["method"] == "Network.loadingFinished")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn prepared_child_frame_activity_keeps_root_document_route_until_delivery() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut browser_context = BrowserContext::new("BID-child-delivery-route".into());
    browser_context.set_active_target_id("TID-child-delivery-route");
    browser_context.set_committed_url_for_test("https://example.test/page".to_owned());
    browser_context.attach_active_session("SID-child-delivery-route");
    browser_context.active_page_target_mut().devtools_sessions
        [moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_domain_enabled = true;
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser_context));
    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-child-delivery-route",
            "TID-child-delivery-route",
            source_document,
        )
    });
    let activity = ctx.with_fixture(|conn| {
        default_prepared_child_frame_activity_for_test(
            conn,
            "SID-child-delivery-route",
            source_document,
        )
    });

    let mut events = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_prepared_child_frame_activity(conn, &mut events, activity, None)
    });

    assert!(
        !events.is_empty(),
        "live child activity should produce output"
    );
    ctx.with_fixture(|conn| assert!(events.iter().all(|event| event.route_is_current(conn))));

    // Projection and scheduler delivery are separate steps. A replacement
    // root Document may commit between them, so the concrete events must
    // retain their exact Document route instead of inheriting the new
    // target's still-live session.
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-child-delivery-route",
            "TID-child-delivery-route",
            renderer_document_identity_for_test(2, 2),
        )
    });

    ctx.with_fixture(|conn| {
        assert!(
            events.iter().all(|event| !event.route_is_current(conn)),
            "already-projected child output must not enter the replacement Document's FIFO"
        )
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn prepared_child_frame_activity_does_not_follow_detached_protocol_session() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut browser_context = BrowserContext::new("BID-child-session".into());
    browser_context.set_active_target_id("TID-child-session");
    browser_context.set_committed_url_for_test("https://example.test/page".to_owned());
    browser_context.attach_active_session("SID-child-session");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser_context));
    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-child-session",
            "TID-child-session",
            source_document,
        )
    });
    let activity = ctx.with_fixture(|conn| {
        default_prepared_child_frame_activity_for_test(conn, "SID-child-session", source_document)
    });
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.browser_context
                .as_mut()
                .expect("test browser context")
                .detach_active_session()
                .as_deref(),
            Some("SID-child-session")
        )
    });
    ctx.with_fixture(|conn| conn.rollback_attached_session_without_event("SID-child-session"));

    let mut events = Vec::new();
    ctx.with_fixture(|conn| {
        super::emit_prepared_child_frame_activity(conn, &mut events, activity, None)
    });

    assert!(
        events.is_empty(),
        "held output must not be routed after its exact protocol attachment detaches"
    );
    ctx.with_fixture(|conn| {
        assert!(
            !conn.has_attached_child_frame_id("CHILD-FRAME-1"),
            "detached-session output must not mutate target-wide child-frame state"
        )
    });
}

#[test]
fn child_frame_tree_emission_deduplicates_attach_and_removes_owner_state_on_detach() {
    let mut conn = CdpConnection::default();
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-1");
    bc.set_committed_url_for_test("about:blank".to_owned());
    bc.attach_active_session("SID-1");
    bc.active_page_target_mut().devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
        .page_session_state
        .page_domain_enabled = true;
    conn.install_browser_context_fixture_for_test(bc);
    let child_frame_id = "CHILD-FRAME-1".to_owned();
    let mut emitted = Vec::new();
    super::emit_prepared_child_frame_tree_background_events(
        &mut conn,
        &mut emitted,
        &CommandOwnerScope::for_session("SID-1"),
        vec![super::PagePreparedChildFrameTreeEvent::Attached {
            frame_id: child_frame_id.clone(),
            parent_frame_id: "TID-1".to_owned(),
        }],
    );
    assert_eq!(emitted.len(), 2);
    assert_eq!(
        emitted
            .iter()
            .filter(|event| event.has_protocol_wire_message())
            .count(),
        1
    );
    assert!(
        conn.target_host_for_session(Some("SID-1"))
            .expect("owner state should exist")
            .document
            .has_attached_child_frame_id(&child_frame_id),
        "initial child-frame attachment should be recorded before the next prepare"
    );
    super::emit_prepared_child_frame_tree_background_events(
        &mut conn,
        &mut emitted,
        &CommandOwnerScope::for_session("SID-1"),
        vec![
            super::PagePreparedChildFrameTreeEvent::Attached {
                frame_id: child_frame_id.clone(),
                parent_frame_id: "TID-1".to_owned(),
            },
            super::PagePreparedChildFrameTreeEvent::Detached {
                frame_id: child_frame_id.clone(),
            },
        ],
    );

    assert_eq!(
        emitted
            .iter()
            .filter_map(BackgroundProtocolEvent::protocol_method)
            .collect::<Vec<_>>(),
        vec!["Page.frameAttached", "Page.frameDetached"],
        "duplicate attach should be suppressed without suppressing the following detach"
    );
    assert!(
        !conn
            .target_host_for_session(Some("SID-1"))
            .expect("owner state should exist")
            .document
            .has_attached_child_frame_id(&child_frame_id),
        "detach must remove the child frame from the owner state"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn child_frame_activity_drain_requires_prepared_output() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-1");
    bc.set_committed_url_for_test("https://example.test/page".to_owned());
    bc.attach_active_session("SID-1");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    let owner = crate::conn::CommandOwnerScope::for_session("SID-1");
    let mut command_context = crate::conn::CommandDispatchContext::default();
    let mut context = ProtocolOutputProjectionContext::new(&owner, &mut command_context);

    ctx.with_fixture(|conn| {
        super::output::project_page_output_finite(
            ProtocolOutputSlot::ChildFrameActivity,
            conn,
            &mut context,
            &mut ProtocolOutputPayloads::default(),
        )
    });

    assert!(
        command_context.take_protocol_events().is_empty(),
        "child-frame completion drain should not emit from live page state without prepared output"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn popup_activation_creates_target_and_schedules_navigation_without_page_readback() {
    let mut ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    ctx.with_fixture(|conn| conn.set_root_target_discovery_enabled(true));
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-active");
    bc.attach_active_session("SID-1");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    let page_owner = ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-1"));
    let source_document = renderer_document_identity_for_test(1, 1);
    let mut out = Vec::new();
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_popup_activations_for_test(
                page_owner,
                vec![RendererPendingPopupActivation::window(
                    source_document,
                    RendererWindowDocumentSource::RootFrame,
                    true,
                    None,
                    "data:text/html,%3Cmain%3Eprepared-popup%3C/main%3E".to_owned(),
                    "_blank".to_owned(),
                    RendererPopupDisposition::Background,
                )],
            ),
        ));

    crate::domains::activity::project_frozen_slot_for_test(
        &mut ctx,
        crate::domains::activity::ProtocolOutputSlot::Popup,
        &mut prepared,
        crate::conn::CommandOwnerScope::for_route(crate::conn::CdpSessionRoute::Browser),
        &mut out,
    )
    .await;

    let events = out
        .into_iter()
        .map(BackgroundProtocolEvent::into_parts)
        .collect::<Vec<_>>();
    let (target_created, target_created_sidecar) = events
        .iter()
        .find(|(message, _)| message["method"] == json!("Target.targetCreated"))
        .unwrap_or_else(|| panic!("missing Target.targetCreated event: {events:?}"));
    assert_eq!(
        target_created["params"]["targetInfo"]["url"],
        json!("data:text/html,%3Cmain%3Eprepared-popup%3C/main%3E")
    );
    assert!(matches!(
        target_created_sidecar,
        Some(AutomationEvent::TargetCreated(event))
            if event.url == "data:text/html,%3Cmain%3Eprepared-popup%3C/main%3E"
    ));
    assert!(
        events
            .iter()
            .all(|(message, _)| message["method"] != json!("Page.frameNavigated")),
        "the opener action must not join the popup Page stream; its concrete commit is published by that stream: {events:?}"
    );
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.browser_context
                .as_ref()
                .unwrap()
                .background_target_count(),
            1,
            "prepared popup should create the owner popup target without reading a loaded page"
        )
    });
    let initialization = ctx.with_fixture(|conn| {
        let mut initialization = None;
        let mut other = Vec::new();
        for event in conn.take_scheduler_events() {
            match event {
                crate::conn::CdpSchedulerEvent::ProtocolTaskPrepared { pending } => {
                    assert!(
                        initialization.replace(pending).is_none(),
                        "one initialization owner"
                    );
                }
                event => other.push(event),
            }
        }
        conn.extend_scheduler_events(other);
        initialization.expect("creation transfers initialization to its own task")
    });
    let completed = ctx.drive_owned_wait(initialization.wait()).await;
    let (_, _scheduler_events) = ctx
        .with_fixture(|conn| conn.complete_owned_protocol_scheduler_work(completed))
        .into_protocol_event_parts();
    ctx.with_fixture(|conn| {
        assert!(
            conn.browser_context
                .as_ref()
                .unwrap()
                .background_targets()
                .next()
                .and_then(|target| target.loaded_page())
                .is_some_and(|page| moli_url::is_about_blank(page.final_url())),
            "target creation should install only the initial empty Document"
        )
    });
    let publications = ctx.with_fixture(|conn| conn.take_published_protocol_work());
    assert!(matches!(
        publications.as_slice(),
        [work]
            if work.kind()
                == crate::domains::activity::ProtocolSchedulerWorkKind::PopupTargetNavigationOwnerAction
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn popup_activation_publishes_automation_lifecycle_without_cdp_discovery() {
    let mut ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-automation".into());
    bc.set_active_target_id("TID-opener");
    bc.attach_active_session("SID-opener");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    let page_owner = ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-opener"));
    let source_document = renderer_document_identity_for_test(1, 1);
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_popup_activations_for_test(
                page_owner,
                vec![RendererPendingPopupActivation::window(
                    source_document,
                    RendererWindowDocumentSource::RootFrame,
                    true,
                    None,
                    "data:text/html,%3Cmain%3Eautomation-popup%3C/main%3E".to_owned(),
                    "_blank".to_owned(),
                    RendererPopupDisposition::Background,
                )],
            ),
        ));
    let mut out = Vec::new();

    crate::domains::activity::project_frozen_slot_for_test(
        &mut ctx,
        crate::domains::activity::ProtocolOutputSlot::Popup,
        &mut prepared,
        crate::conn::CommandOwnerScope::for_route(crate::conn::CdpSessionRoute::Browser),
        &mut out,
    )
    .await;

    let events = out
        .into_iter()
        .map(BackgroundProtocolEvent::into_parts)
        .collect::<Vec<_>>();
    assert!(
        events
            .iter()
            .all(|(message, _)| message["method"] != json!("Target.targetCreated")),
        "CDP discovery must remain the gate for Target.targetCreated: {events:?}"
    );
    assert!(
        events.iter().any(|(_, event)| {
            matches!(
                event,
                Some(AutomationEvent::TargetCreated(event))
                    if event.url
                        == "data:text/html,%3Cmain%3Eautomation-popup%3C/main%3E"
            )
        }),
        "popup creation must publish its internal browsing-context lifecycle fact even without CDP discovery: {events:?}"
    );
}

#[test]
#[should_panic(expected = "popup activation must not carry an existing-context special target")]
fn popup_carrier_rejects_existing_context_special_targets() {
    let _ = RendererPendingPopupActivation::window(
        renderer_document_identity_for_test(1, 1),
        RendererWindowDocumentSource::RootFrame,
        true,
        None,
        "https://example.test/self".to_owned(),
        "_self".to_owned(),
        RendererPopupDisposition::Background,
    );
}

fn emit_committed_history_and_navigation_for_test(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    owner: &CommandOwnerScope,
    prepared: &mut ProtocolOutputPayloads,
) {
    // The Browser owner applies each committed history update before the
    // observer notification.
    if let Some(slot) = prepared.page_mut() {
        for navigation in &slot.outputs.same_document_navigations {
            super::admit_renderer_session_history_update(
                conn,
                owner,
                navigation.owner(),
                &moli_page_types::SessionHistoryUpdate {
                    position: moli_session_history::SessionHistoryPosition::INITIAL,
                    update: moli_page_types::SessionHistoryUpdateKind::Push,
                    root_url: navigation.clone().into_navigation().url,
                    root_entry_steps: vec![0],
                },
            );
        }
    }
    super::emit_same_document_navigation_activity_background_events(conn, out, owner, prepared);
}

#[tokio::test(flavor = "multi_thread")]
async fn same_document_drain_consumes_prepared_navigations_without_page_readback() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-1".into());
    bc.set_active_target_id("TID-1");
    bc.set_committed_url_for_test("https://example.test/page".to_owned());
    bc.attach_active_session("SID-1");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(conn, "SID-1", "TID-1", source_document)
    });
    let mut out = Vec::new();
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_same_document_navigations_for_test(
                ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-1")),
                vec![document_sourced_same_document_navigation_for_test(
                    source_document,
                    "https://example.test/page#prepared",
                )],
            ),
        ));

    ctx.with_fixture(|conn| {
        emit_committed_history_and_navigation_for_test(
            conn,
            &mut out,
            &CommandOwnerScope::for_session("SID-1"),
            &mut prepared,
        )
    });

    ctx.with_fixture(|conn| {
        assert!(
            conn.runtime_session_owner_slot(Some("SID-1"))
                .expect("runtime owner slot should exist")
                .loaded_page()
                .is_none(),
            "prepared same-document navigation emission must not require a loaded page"
        )
    });
    assert_eq!(out.len(), 1);
    assert!(
        out[0].protocol_message().is_none(),
        "same-document navigation should stay typed until wire projection"
    );
    assert!(!out[0].has_protocol_wire_message());
    let (_, fact) = out.remove(0).into_parts();
    assert!(matches!(
        fact,
        Some(AutomationEvent::SameDocumentNavigation(event))
            if event.target_id.as_str() == "TID-1"
                && event.frame_id.as_str() == "TID-1"
                && event.url == "https://example.test/page#prepared"
                && event.navigation_type == "fragment"
    ));
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.browser_context.as_ref().unwrap().visible_url(),
            "https://example.test/page#prepared",
            "prepared same-document navigation should still update owner URL state"
        )
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn document_open_replacement_keeps_same_document_navigation_handoff() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-document-open-same-document".into());
    bc.set_active_target_id("TID-document-open-same-document");
    bc.set_committed_url_for_test("https://example.test/source".to_owned());
    bc.attach_active_session("SID-document-open-same-document");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));

    let source_document = renderer_document_identity_for_test(1, 1);
    let replacement_document = renderer_document_identity_for_test(1, 2);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-document-open-same-document",
            "TID-document-open-same-document",
            source_document,
        )
    });
    let owner = ctx.with_fixture(|conn| {
        page_residence_identity_for_test(conn, "SID-document-open-same-document")
    });
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-document-open-same-document",
            "TID-document-open-same-document",
            replacement_document,
        )
    });
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_same_document_navigations_for_test(
                owner,
                vec![document_sourced_same_document_navigation_for_test(
                    source_document,
                    "https://example.test/source#preserved",
                )],
            ),
        ));
    let mut out = Vec::new();

    ctx.with_fixture(|conn| {
        emit_committed_history_and_navigation_for_test(
            conn,
            &mut out,
            &CommandOwnerScope::for_session("SID-document-open-same-document"),
            &mut prepared,
        )
    });

    assert_eq!(
        out.len(),
        1,
        "document.open must not erase prior history output"
    );
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.browser_context.as_ref().unwrap().visible_url(),
            "https://example.test/source#preserved",
            "same-Document history mutation survives replacement of only the Document shell"
        )
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_page_residence_same_document_navigation_cannot_mutate_replacement() {
    let ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-stale-page-same-document".into());
    bc.set_active_target_id("TID-stale-page-same-document");
    bc.set_committed_url_for_test("https://example.test/replacement".to_owned());
    bc.attach_active_session("SID-stale-page-same-document");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));

    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-stale-page-same-document",
            "TID-stale-page-same-document",
            source_document,
        )
    });
    let owner = ctx.with_fixture(|conn| {
        page_residence_identity_for_test(conn, "SID-stale-page-same-document")
    });
    ctx.with_fixture(|conn| {
        conn.runtime_session_owner_slot_mut(Some("SID-stale-page-same-document"))
            .expect("test runtime slot should exist")
            .replace_page_attachment_id_for_test()
    });
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_same_document_navigations_for_test(
                owner,
                vec![document_sourced_same_document_navigation_for_test(
                    source_document,
                    "https://example.test/replacement#stale",
                )],
            ),
        ));
    let mut out = Vec::new();

    ctx.with_fixture(|conn| {
        emit_committed_history_and_navigation_for_test(
            conn,
            &mut out,
            &CommandOwnerScope::for_session("SID-stale-page-same-document"),
            &mut prepared,
        )
    });

    assert!(
        out.is_empty(),
        "a retired Page residence must emit no event"
    );
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.browser_context.as_ref().unwrap().visible_url(),
            "https://example.test/replacement",
            "a retired Page's output must not update replacement target state"
        )
    });
}

fn initial_document_navigation_context_for_test() -> (TestContext, CommandOwnerScope) {
    let ctx = TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-initial-navigation".into());
    bc.set_active_target_id("TID-initial-navigation");
    bc.begin_active_target_initial_empty_document("about:blank".to_owned());
    bc.attach_active_session("SID-initial-navigation");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    (
        ctx,
        CommandOwnerScope::for_session("SID-initial-navigation"),
    )
}

fn bind_pending_initial_navigation_page_for_test(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
) {
    let slot = conn
        .runtime_session_owner_slot_mut_for_owner(owner)
        .unwrap();
    slot.start_initial_document_page_build();
    assert!(slot.bind_initial_document_page_build_renderer_page(
        crate::conn::RendererPageResidenceIdentity::from_parts(
            moli_core::RendererOwnerLocalHostId::new_for_testing(7),
            moli_core::PageId::new_for_testing(1),
        ),
    ));
}

fn prepare_initial_document_navigation_for_test(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
    url: &str,
) -> super::PreparedRendererNavigation {
    let page = conn
        .pending_target_page_residence_identity_for_owner(owner)
        .or_else(|| conn.target_page_residence_identity_for_owner(owner))
        .unwrap();
    let action = crate::conn::TopLevelNavigationOwnerAction::from_prepared(
        page,
        RendererDocumentSourcedTopLevelLocationNavigation::new(
            renderer_document_identity_for_test(1, 1),
            url.to_owned(),
        ),
    );
    super::PreparedRendererNavigation::prepare_owner_action(conn, action)
        .expect("an exact initial Page's accepted navigation must survive pending adoption")
}

#[tokio::test(flavor = "multi_thread")]
async fn initial_document_navigation_waits_for_adoption_and_honors_cancellation() {
    let (mut ctx, owner) = initial_document_navigation_context_for_test();
    let prepared = ctx.with_fixture(|conn| {
        bind_pending_initial_navigation_page_for_test(conn, &owner);
        prepare_initial_document_navigation_for_test(conn, &owner, "https://example.test/next")
    });
    let mut command = crate::conn::CommandDispatchContext::default();
    let (mut context, _scope) =
        crate::conn::CommandWorkflowContext::take_from(&mut command, None, None);
    let mut driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
    {
        let mut running = Box::pin(prepared.run(&mut driver, &mut context));
        assert!(futures_util::poll!(&mut running).is_pending());
        ctx.with_fixture(|conn| {
            let slot = conn
                .runtime_session_owner_slot_mut_for_owner(&owner)
                .unwrap();
            assert!(slot.has_initial_document_page_build_in_progress());
            assert!(!slot.has_loaded_page());
            slot.fail_initial_document_page_build("target closed before adoption".to_owned());
        });
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            ctx.drive_owned_wait(running),
        )
        .await
        .expect("cancelling adoption must wake the running navigation workflow")
        .unwrap();
    }
    ctx.with_fixture(|conn| {
        context.finish_projection(conn, &mut command);
        assert_eq!(
            conn.browser_context.as_ref().unwrap().visible_url(),
            "about:blank"
        );
        assert!(!conn.has_pending_document_navigation_for_owner(&owner));
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn initial_document_navigation_resumes_after_successful_adoption() {
    let (mut ctx, owner) = initial_document_navigation_context_for_test();
    let pending = ctx.with_fixture(|conn| {
        conn.start_initial_document_page_ensure_for_owner(&owner)
            .unwrap()
            .unwrap()
    });
    let completed = ctx.drive_owned_wait(pending.wait()).await.unwrap();
    let url = "data:text/html,<title>resumed-navigation</title>";
    let prepared =
        ctx.with_fixture(|conn| prepare_initial_document_navigation_for_test(conn, &owner, url));
    let mut command = crate::conn::CommandDispatchContext::default();
    let (mut context, _scope) =
        crate::conn::CommandWorkflowContext::take_from(&mut command, None, None);
    let mut driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
    {
        let mut running = Box::pin(prepared.run(&mut driver, &mut context));
        assert!(futures_util::poll!(&mut running).is_pending());
        ctx.with_fixture(|conn| assert!(!conn.has_pending_document_navigation_for_owner(&owner)));
        let mut installer = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
        ctx.drive_owned_wait(completed.install_using(&mut installer))
            .await
            .unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            ctx.drive_owned_wait(running),
        )
        .await
        .expect("adoption must resume the accepted navigation")
        .unwrap();
    }
    ctx.with_fixture(|conn| {
        context.finish_projection(conn, &mut command);
        assert_eq!(conn.browser_context.as_ref().unwrap().visible_url(), url);
        assert_eq!(
            conn.loaded_page_mut_for_owner(&owner)
                .unwrap()
                .final_url()
                .as_str(),
            url
        );
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn initial_document_navigation_exits_when_replacement_navigation_starts() {
    let (mut ctx, owner) = initial_document_navigation_context_for_test();
    let (prepared, joiner) = ctx.with_fixture(|conn| {
        bind_pending_initial_navigation_page_for_test(conn, &owner);
        let joiner = conn
            .runtime_session_owner_slot_for_owner(&owner)
            .unwrap()
            .initial_document_page_build_waiter()
            .unwrap();
        (
            prepare_initial_document_navigation_for_test(conn, &owner, "https://example.test/old"),
            joiner,
        )
    });
    let mut command = crate::conn::CommandDispatchContext::default();
    let (mut context, _scope) =
        crate::conn::CommandWorkflowContext::take_from(&mut command, None, None);
    let mut driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
    let token;
    {
        let mut running = Box::pin(prepared.run(&mut driver, &mut context));
        let mut joining = Box::pin(joiner.wait());
        assert!(futures_util::poll!(&mut running).is_pending());
        assert!(futures_util::poll!(&mut joining).is_pending());
        token = ctx.with_fixture(|conn| {
            conn.start_document_navigation_for_owner(
                &owner,
                "LID-replacement-without-commit".into(),
            )
            .unwrap()
        });
        assert!(
            matches!(
                futures_util::poll!(&mut joining),
                std::task::Poll::Ready(Err(_))
            ),
            "revoking the initial Page reservation must cancel its build waiters immediately"
        );
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            ctx.drive_owned_wait(running),
        )
        .await
        .expect("the old navigation must not wait for the replacement to commit")
        .unwrap();
    }
    ctx.with_fixture(|conn| {
        context.finish_projection(conn, &mut command);
        assert!(conn.accepts_pending_document_navigation_for_owner(&owner, &token));
        let slot = conn.runtime_session_owner_slot_for_owner(&owner).unwrap();
        assert!(!slot.has_loaded_page());
        assert!(!slot.has_initial_document_page_build_in_progress());
        assert_eq!(
            conn.browser_context.as_ref().unwrap().visible_url(),
            "about:blank"
        );
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn initial_document_navigation_new_request_releases_older_wait_before_adoption() {
    let (ctx, owner) = initial_document_navigation_context_for_test();
    let first = ctx.with_fixture(|conn| {
        bind_pending_initial_navigation_page_for_test(conn, &owner);
        prepare_initial_document_navigation_for_test(conn, &owner, "https://example.test/first")
    });
    let mut command = crate::conn::CommandDispatchContext::default();
    let (mut context, _scope) =
        crate::conn::CommandWorkflowContext::take_from(&mut command, None, None);
    let mut driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
    {
        let mut running = Box::pin(first.run(&mut driver, &mut context));
        assert!(futures_util::poll!(&mut running).is_pending());
        let second = ctx.with_fixture(|conn| {
            prepare_initial_document_navigation_for_test(
                conn,
                &owner,
                "https://example.test/second",
            )
        });
        assert!(matches!(
            futures_util::poll!(&mut running),
            std::task::Poll::Ready(Ok(()))
        ));
        ctx.with_fixture(|conn| {
            let slot = conn.runtime_session_owner_slot_for_owner(&owner).unwrap();
            assert!(slot.has_initial_document_page_build_in_progress());
            assert!(!slot.has_loaded_page());
            assert!(!conn.has_pending_document_navigation_for_owner(&owner));
            conn.runtime_session_owner_slot_mut_for_owner(&owner)
                .unwrap()
                .fail_initial_document_page_build("test teardown".to_owned());
        });
        drop(second);
    }
    ctx.with_fixture(|conn| context.finish_projection(conn, &mut command));
}

#[tokio::test(flavor = "multi_thread")]
async fn initial_document_navigation_noop_history_preserves_accepted_location() {
    // Delta zero here is an internal Noop traversal, not history.go(0),
    // which the renderer represents as a Location reload instead.
    for delta in [i64::MIN, -999, 0, 999, i64::MAX] {
        let (mut ctx, owner) = initial_document_navigation_context_for_test();
        let pending = ctx.with_fixture(|conn| {
            conn.start_initial_document_page_ensure_for_owner(&owner)
                .unwrap()
                .unwrap()
        });
        let completed = ctx.drive_owned_wait(pending.wait()).await.unwrap();
        let url = "data:text/html,<title>first-navigation</title>";
        let first = ctx
            .with_fixture(|conn| prepare_initial_document_navigation_for_test(conn, &owner, url));
        let mut command = crate::conn::CommandDispatchContext::default();
        let (mut context, _scope) =
            crate::conn::CommandWorkflowContext::take_from(&mut command, None, None);
        let mut driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
        {
            let mut running = Box::pin(first.run(&mut driver, &mut context));
            assert!(futures_util::poll!(&mut running).is_pending());
            let history = ctx.with_fixture(|conn| {
                let page = conn
                    .pending_target_page_residence_identity_for_owner(&owner)
                    .unwrap();
                super::PreparedRendererNavigation::prepare_owner_action(
                    conn,
                    crate::conn::TopLevelNavigationOwnerAction::history(
                        page,
                        moli_core::page::RendererPendingTopLevelHistoryTraversal::new(delta, false),
                    ),
                )
            });
            assert!(
                futures_util::poll!(&mut running).is_pending(),
                "Noop history delta {delta} must not cancel the accepted Location navigation"
            );
            let mut installer = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
            ctx.drive_owned_wait(completed.install_using(&mut installer))
                .await
                .unwrap();
            if let Some(history) = history {
                let mut history_command = crate::conn::CommandDispatchContext::default();
                ctx.run_fixture_projection(&mut history_command, move |driver, context| {
                    Box::pin(history.run(driver, context))
                })
                .await
                .unwrap();
            }
            tokio::time::timeout(
                std::time::Duration::from_secs(10),
                ctx.drive_owned_wait(running),
            )
            .await
            .expect("the valid navigation must resume after adoption")
            .unwrap();
        }
        ctx.with_fixture(|conn| {
            context.finish_projection(conn, &mut command);
            assert_eq!(conn.browser_context.as_ref().unwrap().visible_url(), url);
            assert_eq!(
                conn.loaded_page_mut_for_owner(&owner)
                    .unwrap()
                    .final_url()
                    .as_str(),
                url
            );
        });
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn initial_document_navigation_valid_history_supersedes_older_admission() {
    let (ctx, owner) = initial_document_navigation_context_for_test();
    let first = ctx.with_fixture(|conn| {
        bind_pending_initial_navigation_page_for_test(conn, &owner);
        let state = &mut conn
            .browser_context
            .as_mut()
            .unwrap()
            .active_page_target_mut();
        for url in ["data:text/html,previous", "about:blank"] {
            state.record_loaded_page_navigation_history((url.to_owned(), String::new()));
        }
        prepare_initial_document_navigation_for_test(conn, &owner, "data:text/html,first")
    });
    let mut command = crate::conn::CommandDispatchContext::default();
    let (mut context, _scope) =
        crate::conn::CommandWorkflowContext::take_from(&mut command, None, None);
    let mut driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
    {
        let mut running = Box::pin(first.run(&mut driver, &mut context));
        assert!(futures_util::poll!(&mut running).is_pending());
        let history = ctx.with_fixture(|conn| {
            let page = conn
                .pending_target_page_residence_identity_for_owner(&owner)
                .unwrap();
            super::PreparedRendererNavigation::prepare_owner_action(
                conn,
                crate::conn::TopLevelNavigationOwnerAction::history(
                    page,
                    moli_core::page::RendererPendingTopLevelHistoryTraversal::new(-1, false),
                ),
            )
            .expect("a traversal with an existing destination must remain admissible")
        });
        assert!(matches!(
            futures_util::poll!(&mut running),
            std::task::Poll::Ready(Ok(()))
        ));
        ctx.with_fixture(|conn| {
            assert!(!conn.has_pending_document_navigation_for_owner(&owner));
            conn.runtime_session_owner_slot_mut_for_owner(&owner)
                .unwrap()
                .fail_initial_document_page_build("test teardown".to_owned());
        });
        drop(history);
    }
    ctx.with_fixture(|conn| context.finish_projection(conn, &mut command));
}

#[tokio::test(flavor = "multi_thread")]
async fn initial_document_navigation_latest_request_wins_in_either_resume_order() {
    for newer_first in [false, true] {
        let (mut ctx, owner) = initial_document_navigation_context_for_test();
        let pending = ctx.with_fixture(|conn| {
            conn.start_initial_document_page_ensure_for_owner(&owner)
                .unwrap()
                .unwrap()
        });
        let completed = ctx.drive_owned_wait(pending.wait()).await.unwrap();
        let first = ctx.with_fixture(|conn| {
            prepare_initial_document_navigation_for_test(conn, &owner, "data:text/html,first")
        });
        let mut first_command = crate::conn::CommandDispatchContext::default();
        let (mut first_context, _first_scope) =
            crate::conn::CommandWorkflowContext::take_from(&mut first_command, None, None);
        let mut first_driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
        let mut second_command = crate::conn::CommandDispatchContext::default();
        let (mut second_context, _second_scope) =
            crate::conn::CommandWorkflowContext::take_from(&mut second_command, None, None);
        let mut second_driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
        {
            let mut first_running = Box::pin(first.run(&mut first_driver, &mut first_context));
            assert!(futures_util::poll!(&mut first_running).is_pending());
            let second = ctx.with_fixture(|conn| {
                prepare_initial_document_navigation_for_test(conn, &owner, "data:text/html,second")
            });
            let mut second_running = Box::pin(second.run(&mut second_driver, &mut second_context));
            assert!(futures_util::poll!(&mut second_running).is_pending());
            let mut installer = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
            ctx.drive_owned_wait(completed.install_using(&mut installer))
                .await
                .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                if newer_first {
                    ctx.drive_owned_wait(second_running).await.unwrap();
                    ctx.drive_owned_wait(first_running).await.unwrap();
                } else {
                    ctx.drive_owned_wait(first_running).await.unwrap();
                    ctx.drive_owned_wait(second_running).await.unwrap();
                }
            })
            .await
            .expect("both navigation workflows must finish");
        }
        ctx.with_fixture(|conn| {
            first_context.finish_projection(conn, &mut first_command);
            second_context.finish_projection(conn, &mut second_command);
            assert_eq!(
                conn.browser_context.as_ref().unwrap().visible_url(),
                "data:text/html,second",
                "the last accepted request must win even when the older waiter resumes first"
            );
            assert_eq!(
                conn.loaded_page_mut_for_owner(&owner)
                    .unwrap()
                    .final_url()
                    .as_str(),
                "data:text/html,second"
            );
        });
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn initial_document_navigation_survives_newer_fragment_navigation() {
    for via_protocol in [false, true] {
        let (mut ctx, owner) = initial_document_navigation_context_for_test();
        let pending = ctx.with_fixture(|conn| {
            conn.start_initial_document_page_ensure_for_owner(&owner)
                .unwrap()
                .unwrap()
        });
        let completed = ctx.drive_owned_wait(pending.wait()).await.unwrap();
        let prepared = ctx.with_fixture(|conn| {
            prepare_initial_document_navigation_for_test(conn, &owner, "data:text/html,older")
        });
        let mut command = crate::conn::CommandDispatchContext::default();
        let (mut context, _scope) =
            crate::conn::CommandWorkflowContext::take_from(&mut command, None, None);
        let mut driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
        {
            let mut running = Box::pin(prepared.run(&mut driver, &mut context));
            assert!(futures_util::poll!(&mut running).is_pending());
            let mut installer = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
            ctx.drive_owned_wait(completed.install_using(&mut installer))
                .await
                .unwrap();
            if via_protocol {
                let messages = ctx.dispatch_raw_command(r#"{"id":1,"sessionId":"SID-initial-navigation","method":"Page.navigate","params":{"url":"about:blank#newer"}}"#).await;
                assert!(
                    messages
                        .iter()
                        .any(|message| message["id"] == 1 && message.get("result").is_some())
                );
            } else {
                let work = ctx.with_fixture(|conn| {
                    let page = conn
                        .target_page_residence_identity_for_owner(&owner)
                        .unwrap();
                    conn.publish_prepared_top_level_navigation_owner_action(
                        page,
                        RendererDocumentSourcedTopLevelLocationNavigation::new(
                            renderer_document_identity_for_test(1, 1),
                            "about:blank#newer".to_owned(),
                        ),
                        None,
                    );
                    take_top_level_location_navigation_work_for_test(conn)
                });
                let outcome = ctx.run_fixture_scheduler_work(work).await;
                let (_, scheduler) = ctx
                    .route_completed_command_outcome_for_test(
                        outcome.with_renderer_output_predecessor(None),
                    )
                    .await;
                ctx.route_direct_command_output_for_test(Vec::new(), scheduler)
                    .await;
            }
            assert_eq!(
                ctx.evaluate_fixture_page_expression(
                    Some("SID-initial-navigation"),
                    "location.href",
                    false,
                )
                .await
                .unwrap(),
                json!({"type": "string", "value": "about:blank#newer"}),
                "the fragment must apply before the pending cross-Document navigation resumes",
            );
            ctx.drive_owned_wait(running).await.unwrap();
        }
        assert_eq!(
            ctx.evaluate_fixture_page_expression(
                Some("SID-initial-navigation"),
                "location.href",
                false,
            )
            .await
            .unwrap(),
            json!({"type": "string", "value": "data:text/html,older"}),
            "a fragment navigation must not abort an ongoing cross-Document navigation",
        );
        ctx.with_fixture(|conn| {
            context.finish_projection(conn, &mut command);
            assert_eq!(
                conn.browser_context.as_ref().unwrap().visible_url(),
                "data:text/html,older"
            );
            assert_eq!(
                conn.loaded_page_mut_for_owner(&owner)
                    .unwrap()
                    .final_url()
                    .as_str(),
                "data:text/html,older"
            );
        });
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn initial_document_navigation_only_committed_root_traversal_supersedes() {
    use moli_page_types::SessionHistoryUpdateKind;

    for (update, url, index, length, root_steps, supersedes) in [
        (
            SessionHistoryUpdateKind::Push,
            "about:blank#new",
            2,
            3,
            &[2][..],
            false,
        ),
        (
            SessionHistoryUpdateKind::Replace,
            "about:blank#new",
            1,
            2,
            &[1][..],
            false,
        ),
        (
            SessionHistoryUpdateKind::Traverse { delta: -1 },
            "about:blank#first",
            0,
            2,
            &[0][..],
            true,
        ),
        // Distinct root entries may have the same URL. Conversely, joint
        // steps from child navigations can share one root entry.
        (
            SessionHistoryUpdateKind::Traverse { delta: -1 },
            "about:blank#second",
            0,
            2,
            &[0][..],
            true,
        ),
        (
            SessionHistoryUpdateKind::Traverse { delta: -1 },
            "about:blank#second",
            0,
            2,
            &[0, 1][..],
            false,
        ),
    ] {
        let (ctx, owner) = initial_document_navigation_context_for_test();
        let (page, mut build, admission) = ctx.with_fixture(|conn| {
            bind_pending_initial_navigation_page_for_test(conn, &owner);
            let state = &mut conn
                .browser_context
                .as_mut()
                .unwrap()
                .active_page_target_mut();
            state.navigation_history.clear();
            for (index, entry_url) in ["about:blank#first", "about:blank#second"]
                .into_iter()
                .enumerate()
            {
                let entry_url = if root_steps.contains(&index) {
                    url
                } else {
                    entry_url
                };
                state.record_loaded_page_navigation_history((entry_url.to_owned(), String::new()));
            }
            let page = conn
                .pending_target_page_residence_identity_for_owner(&owner)
                .unwrap();
            let slot = conn
                .runtime_session_owner_slot_mut_for_owner(&owner)
                .unwrap();
            let (build, admission) = slot.reserve_initial_document_navigation().unwrap();
            (page, Box::pin(build.wait()), admission)
        });
        assert!(futures_util::poll!(&mut build).is_pending());
        assert!(admission.is_active());

        // Exercise the owner-side effect of the native commit, independently
        // of Page adoption. Cancellation or rejection emits no such update.
        ctx.with_fixture(|conn| {
            conn.record_session_history_update_for_owner(
                &owner,
                &moli_page_types::SessionHistoryUpdate {
                    position: moli_session_history::SessionHistoryPosition::new(index, length)
                        .unwrap(),
                    update: update.clone(),
                    root_url: url.to_owned(),
                    root_entry_steps: root_steps.to_vec(),
                },
            );
            assert_eq!(conn.browser_context.as_ref().unwrap().visible_url(), url);
            assert_eq!(
                conn.pending_target_page_residence_identity_for_owner(&owner),
                Some(page)
            );
        });
        assert_eq!(
            admission.is_active(),
            !supersedes,
            "{update:?}, root steps {root_steps:?}"
        );
        assert!(
            futures_util::poll!(&mut build).is_pending(),
            "committed traversal supersedes navigation without cancelling Page construction",
        );
        ctx.with_fixture(|conn| {
            conn.runtime_session_owner_slot_mut_for_owner(&owner)
                .unwrap()
                .fail_initial_document_page_build("test teardown".to_owned());
        });
        assert!(build.await.is_err());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn initial_document_navigation_survives_rejected_navigation_commands() {
    let (mut ctx, owner) = initial_document_navigation_context_for_test();
    let pending = ctx.with_fixture(|conn| {
        conn.start_initial_document_page_ensure_for_owner(&owner)
            .unwrap()
            .unwrap()
    });
    let completed = ctx.drive_owned_wait(pending.wait()).await.unwrap();
    let url = "data:text/html,accepted";
    let prepared =
        ctx.with_fixture(|conn| prepare_initial_document_navigation_for_test(conn, &owner, url));
    let mut command = crate::conn::CommandDispatchContext::default();
    let (mut context, _scope) =
        crate::conn::CommandWorkflowContext::take_from(&mut command, None, None);
    let mut driver = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
    {
        let mut running = Box::pin(prepared.run(&mut driver, &mut context));
        assert!(futures_util::poll!(&mut running).is_pending());
        let mut installer = crate::conn::ProtocolWorkflowDriver::new(ctx.handle());
        ctx.drive_owned_wait(completed.install_using(&mut installer))
            .await
            .unwrap();
        for (method, params, code) in [
            ("Page.navigate", json!({}), -32602),
            (
                "Page.navigateToHistoryEntry",
                json!({"entryId": "invalid"}),
                -32602,
            ),
            (
                "Page.navigateToHistoryEntry",
                json!({"entryId": -999}),
                -32000,
            ),
        ] {
            let messages = ctx
                .dispatch_raw_command(
                    &json!({
                        "id": 1,
                        "sessionId": "SID-initial-navigation",
                        "method": method,
                        "params": params,
                    })
                    .to_string(),
                )
                .await;
            assert!(
                messages
                    .iter()
                    .any(|m| m["id"] == 1 && m["error"]["code"] == code),
                "{messages:?}"
            );
        }
        ctx.drive_owned_wait(running).await.unwrap();
    }
    assert_eq!(
        ctx.evaluate_fixture_page_expression(
            Some("SID-initial-navigation"),
            "location.href",
            false
        )
        .await
        .unwrap(),
        json!({"type": "string", "value": url}),
    );
    ctx.with_fixture(|conn| {
        context.finish_projection(conn, &mut command);
        assert_eq!(conn.browser_context.as_ref().unwrap().visible_url(), url);
        assert_eq!(
            conn.loaded_page_mut_for_owner(&owner)
                .unwrap()
                .final_url()
                .as_str(),
            url
        );
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn prepared_top_level_location_navigation_waits_for_its_scheduler_turn() {
    let mut ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-location".into());
    bc.set_active_target_id("TID-location");
    bc.set_committed_url_for_test("about:blank".to_owned());
    bc.attach_active_session("SID-location");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(conn, "SID-location", "TID-location", source_document)
    });

    let target_url = "data:text/html,%3Cmain%3Eprepared-location%3C/main%3E".to_owned();
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_top_level_location_navigation_for_test(
                ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-location")),
                Some(RendererDocumentSourcedTopLevelLocationNavigation::new(
                    source_document,
                    target_url.clone(),
                )),
            ),
        ));

    ctx.with_fixture(|conn| {
        super::publish_prepared_top_level_navigation_owner_action(conn, &mut prepared, None)
    });

    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.browser_context.as_ref().unwrap().visible_url(),
            "about:blank",
            "capturing prepared output must not execute its owner action"
        )
    });
    ctx.with_fixture(|conn| {
        assert!(
            !conn.has_pending_document_navigation_for_session_owner(Some("SID-location")),
            "capturing prepared output must not start navigation"
        )
    });

    let work = ctx.with_fixture(take_top_level_location_navigation_work_for_test);
    let (events, _scheduler_events) = ctx
        .run_fixture_scheduler_work(work)
        .await
        .into_protocol_event_parts();
    assert!(
        !ctx.with_fixture(|conn| conn.take_published_protocol_work())
            .iter()
            .any(|work| work.is_top_level_navigation_owner_action())
    );
    let events = events
        .into_iter()
        .map(BackgroundProtocolEvent::into_parts)
        .collect::<Vec<_>>();
    let automation_event = events.iter().find_map(|(_, fact)| fact.as_ref());
    assert!(matches!(
        automation_event,
        Some(AutomationEvent::NavigationFrame(event))
            if event.kind == NavigationFrameEventKind::StartedNavigating
                && event.frame_id.as_str() == "TID-location"
                && event.loader_id.as_ref().map(|id| id.as_str()) == Some(super::LOADER_ID)
                && event.url == target_url
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn document_open_replacement_keeps_requested_top_level_navigation() {
    let mut ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-document-open-location".into());
    bc.set_active_target_id("TID-document-open-location");
    bc.set_committed_url_for_test("https://example.test/source".to_owned());
    bc.attach_active_session("SID-document-open-location");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));

    let source_document = renderer_document_identity_for_test(1, 1);
    let replacement_document = renderer_document_identity_for_test(2, 2);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-document-open-location",
            "TID-document-open-location",
            source_document,
        )
    });
    let owner = ctx
        .with_fixture(|conn| page_residence_identity_for_test(conn, "SID-document-open-location"));
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-document-open-location",
            "TID-document-open-location",
            replacement_document,
        )
    });
    let target_url = "data:text/html,%3Cmain%3Epreserved%3C/main%3E".to_owned();
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_top_level_location_navigation_for_test(
                owner,
                Some(RendererDocumentSourcedTopLevelLocationNavigation::new(
                    source_document,
                    target_url.clone(),
                )),
            ),
        ));
    ctx.with_fixture(|conn| {
        super::publish_prepared_top_level_navigation_owner_action(conn, &mut prepared, None)
    });
    let work = ctx.with_fixture(take_top_level_location_navigation_work_for_test);
    let (out, _scheduler_events) = ctx
        .run_fixture_scheduler_work(work)
        .await
        .into_protocol_event_parts();
    assert!(
        !ctx.with_fixture(|conn| conn.take_published_protocol_work())
            .iter()
            .any(|work| work.is_top_level_navigation_owner_action())
    );

    assert!(
        out.into_iter().any(|event| matches!(
            event.into_parts().1,
            Some(AutomationEvent::NavigationFrame(event))
                if event.kind == NavigationFrameEventKind::StartedNavigating
                    && event.target_id.as_str() == "TID-document-open-location"
                    && event.url == target_url
        )),
        "document.open must not cancel a navigation already requested by the same Page"
    );
    // A data: navigation may complete and clear its pending token before
    // this helper returns; the typed frame-start event proves the action
    // was admitted rather than discarded as a stale Document.
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_page_residence_top_level_navigation_cannot_replace_current_page() {
    let mut ctx = crate::testing::TestContext::from_conn(CdpConnection::default());
    let mut bc = BrowserContext::new("BID-stale-page-location".into());
    bc.set_active_target_id("TID-stale-page-location");
    bc.set_committed_url_for_test("https://example.test/replacement".to_owned());
    bc.attach_active_session("SID-stale-page-location");
    ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));

    let source_document = renderer_document_identity_for_test(1, 1);
    ctx.with_fixture(|conn| {
        bind_renderer_document_for_test(
            conn,
            "SID-stale-page-location",
            "TID-stale-page-location",
            source_document,
        )
    });
    let owner =
        ctx.with_fixture(|conn| page_residence_identity_for_test(conn, "SID-stale-page-location"));
    ctx.with_fixture(|conn| {
        conn.runtime_session_owner_slot_mut(Some("SID-stale-page-location"))
            .expect("test runtime slot should exist")
            .replace_page_attachment_id_for_test()
    });
    let mut prepared =
        ProtocolOutputPayloads::from_slot(super::PagePreparedOutputSlot::from_outputs(
            super::PagePreparedOutputs::from_top_level_location_navigation_for_test(
                owner,
                Some(RendererDocumentSourcedTopLevelLocationNavigation::new(
                    source_document,
                    "data:text/html,%3Cmain%3Estale%3C/main%3E".to_owned(),
                )),
            ),
        ));
    ctx.with_fixture(|conn| {
        super::publish_prepared_top_level_navigation_owner_action(conn, &mut prepared, None)
    });
    let work = ctx.with_fixture(take_top_level_location_navigation_work_for_test);
    let (out, _scheduler_events) = ctx
        .run_fixture_scheduler_work(work)
        .await
        .into_protocol_event_parts();
    assert!(_scheduler_events.is_empty());

    assert!(out.is_empty(), "a retired Page must start no navigation");
    ctx.with_fixture(|conn| {
        assert_eq!(
            conn.browser_context.as_ref().unwrap().visible_url(),
            "https://example.test/replacement",
            "a retired Page's action must not navigate its replacement"
        )
    });
    ctx.with_fixture(|conn| {
        assert!(
            !conn
                .has_pending_document_navigation_for_session_owner(Some("SID-stale-page-location")),
            "discarding the retired Page action must install no navigation token"
        )
    });
}
