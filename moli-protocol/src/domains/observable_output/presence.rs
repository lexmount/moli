use moli_core::page::{InspectorIssueSnapshot, RuntimeConsoleMessageSnapshot};
#[cfg(test)]
use moli_core::page::{RendererPageDiagnosticsSnapshot, RendererRuntimeObservableSourceSummary};

#[cfg(test)]
use super::ObservableOutputProjectionStep;
use super::ObservableSourceIdentity;
use super::output_queue::{
    ObservablePreparedOutputs, ObservableSessionAuditsPreparedRange, TargetObservableOutputQueue,
};
use crate::conn::{CdpConnection, CommandOwnerScope, TargetRuntimeSlot};

#[derive(Clone, Copy)]
enum RuntimeObservableAudience {
    SourceSession,
    EnabledTargetAttachments,
}

#[cfg(test)]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::domains) struct ObservableActivityOutputs {
    prepared: ObservablePreparedOutputs,
}

#[cfg(test)]
impl ObservableActivityOutputs {
    pub(in crate::domains) fn outputs(&self) -> Vec<ObservableOutputProjectionStep> {
        let mut outputs = Vec::new();
        if self.prepared.has_audits() {
            outputs.push(ObservableOutputProjectionStep::Audits);
        }
        if self.prepared.has_console() {
            outputs.push(ObservableOutputProjectionStep::Console);
        }
        if self.prepared.has_log() {
            outputs.push(ObservableOutputProjectionStep::Log);
        }
        if self.prepared.has_runtime_observable() {
            outputs.push(ObservableOutputProjectionStep::RuntimeObservable);
        }
        outputs
    }

    pub(crate) fn into_prepared_slot(self) -> super::ObservablePreparedOutputSlot {
        super::ObservablePreparedOutputSlot::from_outputs(self.prepared)
    }

    #[cfg(test)]
    pub(crate) fn console_outputs(&self) -> Vec<ObservableOutputProjectionStep> {
        self.outputs()
            .into_iter()
            .filter(|output| matches!(output, ObservableOutputProjectionStep::Console))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn log_outputs(&self) -> Vec<ObservableOutputProjectionStep> {
        self.outputs()
            .into_iter()
            .filter(|output| matches!(output, ObservableOutputProjectionStep::Log))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn runtime_observable_outputs(&self) -> Vec<ObservableOutputProjectionStep> {
        self.outputs()
            .into_iter()
            .filter(|output| matches!(output, ObservableOutputProjectionStep::RuntimeObservable))
            .collect()
    }
}

#[cfg(test)]
pub(in crate::domains) fn observable_source_activity_outputs(
    conn: &mut CdpConnection,
    snapshot: &RendererPageDiagnosticsSnapshot,
    session_id: Option<&str>,
) -> ObservableActivityOutputs {
    ObservableActivityOutputs {
        prepared: observable_source_prepared_outputs(conn, snapshot, session_id),
    }
}

pub(in crate::domains) fn runtime_console_message_prepared_outputs(
    conn: &mut CdpConnection,
    message: RuntimeConsoleMessageSnapshot,
    owner: &CommandOwnerScope,
) -> ObservablePreparedOutputs {
    let mut prepared = ObservablePreparedOutputs::default();
    if !admit_runtime_console_message(conn, message, owner) {
        return prepared;
    }

    push_runtime_observable_tail_prepared_outputs(
        &mut prepared,
        conn,
        owner,
        true,
        RuntimeObservableAudience::SourceSession,
    );
    prepared
}

pub(in crate::domains) fn runtime_lifecycle_error_prepared_outputs(
    conn: &mut CdpConnection,
    text: String,
    execution_context_id: Option<i64>,
    owner: &CommandOwnerScope,
) -> ObservablePreparedOutputs {
    let mut prepared = ObservablePreparedOutputs::default();
    if !admit_runtime_lifecycle_error(conn, text, execution_context_id, owner) {
        return prepared;
    }

    push_runtime_observable_tail_prepared_outputs(
        &mut prepared,
        conn,
        owner,
        true,
        RuntimeObservableAudience::EnabledTargetAttachments,
    );
    prepared
}

pub(in crate::domains) fn inspector_issue_prepared_outputs(
    conn: &mut CdpConnection,
    source_document: moli_core::RendererDocumentLifecycleIdentity,
    issue: InspectorIssueSnapshot,
    owner: &CommandOwnerScope,
) -> ObservablePreparedOutputs {
    let mut prepared = ObservablePreparedOutputs::default();
    // Inspector issues are Document facts. Resolve them only against the
    // exact committed Document captured by the renderer; otherwise a late
    // issue from a retired generation could be stored and replayed as if it
    // belonged to its replacement.
    let Some(document_binding) = conn
        .runtime_session_owner_slot_for_owner(owner)
        .and_then(|slot| slot.committed_renderer_document_binding())
    else {
        return prepared;
    };
    if document_binding.renderer_document_identity() != source_document {
        return prepared;
    }
    let page_attachment_id = document_binding.page_attachment_id;
    let frame_id = document_binding.frame_id.clone();
    let loader_id = document_binding.loader_id.clone();
    let Some(storage) = conn.with_target_host_for_owner_mut(owner, |target| {
        let document = &mut target.document;
        document.audits_storage_state.append_concrete_issue(issue);
        document.audits_storage_state.clone()
    }) else {
        return prepared;
    };

    // One concrete Page fact updates the target-owned replay storage once,
    // then fans out to every enabled frontend session. Each session keeps its
    // own cursor, matching Blink's per-session Audits agent state without
    // rediscovering the issue from a later Page snapshot.
    for event_session_id in conn.page_event_session_ids_for_owner(owner) {
        let event_session_id = event_session_id.as_deref();
        let event_owner = event_session_id
            .map(CommandOwnerScope::for_session)
            .unwrap_or_else(|| owner.clone());
        let Some(cursor) = conn
            .target_page_session_state_for_owner(&event_owner)
            .and_then(|state| state.audits.pending_cursor(&storage))
        else {
            continue;
        };
        let Some(issues) = storage.issues_for_cursor(cursor) else {
            continue;
        };
        prepared.push_audits(ObservableSessionAuditsPreparedRange::new(
            event_session_id,
            source_document,
            frame_id.clone(),
            loader_id.clone(),
            page_attachment_id,
            issues,
            cursor,
        ));
    }
    prepared
}

#[cfg(test)]
fn observable_source_prepared_outputs(
    conn: &mut CdpConnection,
    snapshot: &RendererPageDiagnosticsSnapshot,
    session_id: Option<&str>,
) -> ObservablePreparedOutputs {
    let mut prepared = ObservablePreparedOutputs::default();
    if let Some(source) = snapshot.runtime_observable_source() {
        push_runtime_observable_source_prepared_outputs(&mut prepared, conn, source, session_id);
    }
    prepared
}

#[cfg(test)]
fn push_runtime_observable_source_prepared_outputs(
    prepared: &mut ObservablePreparedOutputs,
    conn: &mut CdpConnection,
    source: &RendererRuntimeObservableSourceSummary,
    session_id: Option<&str>,
) {
    let owner = CommandOwnerScope::capture(conn, session_id);
    if !sync_runtime_observable_source_for_session_owner(conn, source, session_id) {
        return;
    }

    push_runtime_observable_tail_prepared_outputs(
        prepared,
        conn,
        &owner,
        false,
        RuntimeObservableAudience::SourceSession,
    );
}

fn push_runtime_observable_tail_prepared_outputs(
    prepared: &mut ObservablePreparedOutputs,
    conn: &CdpConnection,
    owner: &CommandOwnerScope,
    deliver_log_to_enabled_sessions: bool,
    runtime_audience: RuntimeObservableAudience,
) {
    let Some(target) = conn.target_host_for_owner(owner) else {
        return;
    };
    let Some(source) = conn
        .runtime_session_owner_slot_for_owner(owner)
        .and_then(TargetRuntimeSlot::observable_output_latest_source_tail)
    else {
        return;
    };
    let document = &target.document;
    let include_console_api_messages = !renderer_agent_owns_page_console_api_events(conn, owner);

    push_console_log_source_prepared_outputs(
        prepared,
        conn,
        source,
        owner,
        document,
        include_console_api_messages,
        deliver_log_to_enabled_sessions,
    );

    let attachments = match runtime_audience {
        RuntimeObservableAudience::SourceSession => conn
            .target_page_protocol_attachment_identity_for_owner(owner)
            .into_iter()
            .collect(),
        RuntimeObservableAudience::EnabledTargetAttachments => conn
            .runtime_event_protocol_attachments_for_owner(owner)
            .unwrap_or_default(),
    };
    for attachment in attachments {
        let event_session_id = attachment.session_id();
        let event_owner = event_session_id
            .map(CommandOwnerScope::for_session)
            .unwrap_or_else(|| owner.clone());
        if !conn
            .target_runtime_session_state_for_owner(&event_owner)
            .is_some_and(|state| state.runtime_frontend_enabled)
        {
            continue;
        }
        let include_runtime_console_api_messages =
            !renderer_runtime_agent_owns_page_console_api_events(conn, &event_owner);
        if let Some(items) = source.source_items_prepared_for_state(
            &document.runtime_observable_state,
            include_runtime_console_api_messages,
        ) {
            prepared.push_runtime_observable_items(attachment, items);
        }
    }
}

fn push_console_log_source_prepared_outputs(
    prepared: &mut ObservablePreparedOutputs,
    conn: &CdpConnection,
    source: &super::TargetRuntimeObservableSourceOutput,
    owner: &CommandOwnerScope,
    document: &crate::conn::TargetDocumentState,
    include_console_api_messages: bool,
    deliver_log_to_enabled_sessions: bool,
) {
    let queue = TargetObservableOutputQueue::from_runtime_source_output_ref(Some(source));
    if let Some(devtools_session_state) = conn.target_devtools_session_state_for_owner(owner) {
        prepared.extend(
            queue.console_log_backlog_ranges(
                source.url(),
                source.identity(),
                devtools_session_state
                    .console_output_session_state
                    .console_enabled,
                false,
                include_console_api_messages,
                document,
                &devtools_session_state.console_output_session_state,
                owner.session_id(),
            ),
        );
    }

    // The cfg(test) snapshot synchronizer above may update replay storage, but
    // it is deliberately not a second live-event producer. Only the concrete
    // renderer record which introduced the fact may fan it out to Log agents.
    if !deliver_log_to_enabled_sessions {
        return;
    }

    push_log_prepared_outputs_for_enabled_sessions(
        prepared,
        conn,
        &queue,
        source.url(),
        source.identity(),
        document,
        owner,
    );
}

fn renderer_agent_owns_page_console_api_events(
    conn: &CdpConnection,
    owner: &CommandOwnerScope,
) -> bool {
    if owner.session_id().is_some_and(|session_id| {
        conn.shared_worker_target_for_session(Some(session_id))
            .is_some()
    }) {
        return false;
    }
    let Some(runtime_slot) = conn.runtime_session_owner_slot_for_owner(owner) else {
        return false;
    };
    if !runtime_slot.has_loaded_page() {
        return false;
    }
    conn.target_devtools_session_state_for_owner(owner)
        .is_some_and(|state| {
            state
                .console_output_session_state
                .renderer_console_agent_owns_page_console_api_events
        })
}

fn renderer_runtime_agent_owns_page_console_api_events(
    conn: &CdpConnection,
    owner: &CommandOwnerScope,
) -> bool {
    if owner.session_id().is_some_and(|session_id| {
        conn.shared_worker_target_for_session(Some(session_id))
            .is_some()
    }) {
        return false;
    }
    let Some(runtime_slot) = conn.runtime_session_owner_slot_for_owner(owner) else {
        return false;
    };
    if !runtime_slot.has_loaded_page() {
        return false;
    }
    conn.target_devtools_session_state_for_owner(owner)
        .is_some_and(|state| {
            state
                .console_output_session_state
                .renderer_runtime_agent_owns_page_console_api_events
        })
}

#[cfg(test)]
fn sync_runtime_observable_source_for_session_owner(
    conn: &mut CdpConnection,
    source: &RendererRuntimeObservableSourceSummary,
    session_id: Option<&str>,
) -> bool {
    let owner = CommandOwnerScope::capture(conn, session_id);
    let Some(url) = conn
        .runtime_session_owner_document_url_for_owner(&owner)
        .map(str::to_owned)
    else {
        return false;
    };
    conn.runtime_session_owner_slot_mut(session_id)
        .and_then(|slot| {
            slot.sync_observable_output_source_from_renderer_runtime_source(url, source)
        })
        .is_some()
}

fn admit_runtime_console_message(
    conn: &mut CdpConnection,
    message: RuntimeConsoleMessageSnapshot,
    owner: &CommandOwnerScope,
) -> bool {
    let Some(url) = conn
        .runtime_session_owner_document_url_for_owner(owner)
        .map(str::to_owned)
    else {
        return false;
    };
    conn.runtime_session_owner_slot_mut_for_owner(owner)
        .and_then(|slot| slot.append_renderer_runtime_console_message(url, message))
        .is_some()
}

fn admit_runtime_lifecycle_error(
    conn: &mut CdpConnection,
    text: String,
    execution_context_id: Option<i64>,
    owner: &CommandOwnerScope,
) -> bool {
    let Some(url) = conn
        .runtime_session_owner_document_url_for_owner(owner)
        .map(str::to_owned)
    else {
        return false;
    };
    conn.runtime_session_owner_slot_mut_for_owner(owner)
        .and_then(|slot| {
            slot.append_renderer_runtime_lifecycle_error(url, text, execution_context_id)
        })
        .is_some()
}

#[cfg(test)]
pub(in crate::domains) fn observable_backlog_activity_outputs_for_session_owner(
    conn: &CdpConnection,
    session_id: Option<&str>,
) -> ObservableActivityOutputs {
    ObservableActivityOutputs {
        prepared: observable_backlog_prepared_outputs_for_session_owner(conn, session_id),
    }
}

#[cfg(test)]
pub(in crate::domains) fn observable_backlog_prepared_outputs_for_session_owner(
    conn: &CdpConnection,
    session_id: Option<&str>,
) -> ObservablePreparedOutputs {
    observable_console_log_prepared_outputs_for_session_owner(conn, session_id, true, true)
        .unwrap_or_default()
}

/// Freezes the Log-domain fan-out caused by the renderer Network fact that was
/// just ingested. Late `Log.enable` replay uses `TargetLogReplaySnapshot`
/// instead and never calls this live projection entry point.
pub(in crate::domains) fn live_log_prepared_outputs_for_renderer_network_fact(
    conn: &CdpConnection,
    owner: &CommandOwnerScope,
) -> ObservablePreparedOutputs {
    let Some(target) = conn.target_host_for_owner(owner) else {
        return ObservablePreparedOutputs::default();
    };
    let document = &target.document;
    let Some(runtime_slot) = conn.runtime_session_owner_slot_for_owner(owner) else {
        return ObservablePreparedOutputs::default();
    };
    let Some(url) = conn.runtime_session_owner_document_url_for_owner(owner) else {
        return ObservablePreparedOutputs::default();
    };
    let Some(queue) = TargetObservableOutputQueue::from_log_storage(runtime_slot) else {
        return ObservablePreparedOutputs::default();
    };
    let Some(source) = runtime_slot.observable_source_identity() else {
        return ObservablePreparedOutputs::default();
    };
    let mut prepared = ObservablePreparedOutputs::default();
    push_log_prepared_outputs_for_enabled_sessions(
        &mut prepared,
        conn,
        &queue,
        url,
        source,
        document,
        owner,
    );
    prepared
}

#[cfg(test)]
fn observable_console_log_prepared_outputs_for_session_owner(
    conn: &CdpConnection,
    session_id: Option<&str>,
    console_allowed: bool,
    log_allowed: bool,
) -> Option<ObservablePreparedOutputs> {
    let document = &conn.target_host_for_session(session_id)?.document;
    let runtime_slot = conn.runtime_session_owner_slot(session_id)?;
    let owner = CommandOwnerScope::capture(conn, session_id);
    let url = conn.runtime_session_owner_document_url_for_owner(&owner)?;
    let queue = super::output_queue::TargetObservableOutputQueue::from_runtime_slot(runtime_slot)?;
    let source = runtime_slot.observable_source_identity()?;
    let include_console_api_messages = !renderer_agent_owns_page_console_api_events(
        conn,
        &CommandOwnerScope::capture(conn, session_id),
    );
    let mut prepared = ObservablePreparedOutputs::default();

    if console_allowed
        && let Some(devtools_session_state) =
            conn.target_devtools_session_state_for_session(session_id)
    {
        prepared.extend(
            queue.console_log_backlog_ranges(
                url,
                source,
                devtools_session_state
                    .console_output_session_state
                    .console_enabled,
                false,
                include_console_api_messages,
                document,
                &devtools_session_state.console_output_session_state,
                session_id,
            ),
        );
    }

    if log_allowed {
        push_log_prepared_outputs_for_enabled_sessions(
            &mut prepared,
            conn,
            &queue,
            url,
            source,
            document,
            &owner,
        );
    }

    Some(prepared)
}

fn push_log_prepared_outputs_for_enabled_sessions(
    prepared: &mut ObservablePreparedOutputs,
    conn: &CdpConnection,
    queue: &TargetObservableOutputQueue,
    url: &str,
    source: ObservableSourceIdentity,
    document: &crate::conn::TargetDocumentState,
    owner: &CommandOwnerScope,
) {
    // A concrete Page error is stored once but observed by every Log agent
    // attached to that target. The publication route names one canonical
    // session only; it must not accidentally turn a target-owned fact into a
    // single-session event.
    for event_session_id in conn.page_event_session_ids_for_owner(owner) {
        let event_session_id = event_session_id.as_deref();
        let event_owner = event_session_id
            .map(CommandOwnerScope::for_session)
            .unwrap_or_else(|| owner.clone());
        let Some(devtools_session_state) =
            conn.target_devtools_session_state_for_owner(&event_owner)
        else {
            continue;
        };
        if !devtools_session_state.page_session_state.log_enabled {
            continue;
        }
        prepared.extend(queue.console_log_backlog_ranges(
            url,
            source,
            false,
            true,
            true,
            document,
            &devtools_session_state.console_output_session_state,
            event_session_id,
        ));
    }
}

#[cfg(test)]
mod tests {
    use moli_core::page::{
        RendererActivityDiagnostics, RendererPageDiagnosticsSnapshot,
        RendererRuntimeObservableSourceSummary, RuntimeConsoleMessageSnapshot,
    };

    use crate::conn::{BrowserContext, CommandOwnerScope};
    use crate::domains::observable_output::output_queue::TargetObservableOutputQueue;
    use crate::testing::TestContext;

    use super::{
        ObservableOutputProjectionStep,
        observable_backlog_activity_outputs_for_session_owner as observable_backlog_activity_outputs,
        observable_source_activity_outputs, runtime_lifecycle_error_prepared_outputs,
    };

    fn runtime_lifecycle_error_audience(enabled_session_ids: &[&str]) -> Vec<Option<String>> {
        let mut conn = crate::conn::CdpConnection::default();
        let mut bc = BrowserContext::new("BID-runtime-lifecycle".to_owned());
        bc.set_active_target_id("TID-runtime-lifecycle".to_owned());
        bc.set_committed_url_for_test("https://example.test/runtime-lifecycle".to_owned());
        bc.attach_active_session("SID-runtime-a".to_owned());
        assert!(bc.assign_attached_session_to_target(
            "TID-runtime-lifecycle",
            "SID-runtime-b".to_owned(),
        ));
        assert!(bc.assign_attached_session_to_target(
            "TID-runtime-lifecycle",
            "SID-runtime-disabled".to_owned(),
        ));
        bc.active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(17);
        conn.install_browser_context_fixture_for_test(bc);
        for session_id in enabled_session_ids {
            conn.with_target_devtools_session_state_for_session_mut(Some(session_id), |state| {
                state.runtime_session_state.runtime_frontend_enabled = true
            })
            .expect("Runtime audience session should be mutable");
        }

        runtime_lifecycle_error_prepared_outputs(
            &mut conn,
            "uncaught timer error".to_owned(),
            Some(7),
            &CommandOwnerScope::for_session("SID-runtime-a"),
        )
        .take_runtime_observable_items()
        .into_iter()
        .map(|prepared| prepared.session_id().map(str::to_owned))
        .collect()
    }

    #[test]
    fn observable_source_outputs_own_runtime_observable_presence() {
        let mut conn = crate::conn::CdpConnection::default();
        let mut bc = BrowserContext::new_with_page_for_test("BID-1", "TID-1");
        bc.active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(1);
        bc.active_page_target_mut().devtools_sessions
            [moli_page_types::DevToolsSessionKey::Primary]
            .runtime_session_state
            .runtime_frontend_enabled = true;
        conn.install_browser_context_fixture_for_test(bc);

        assert_eq!(
            observable_source_activity_outputs(
                &mut conn,
                &RendererPageDiagnosticsSnapshot::from_runtime_observable_source(
                    RendererRuntimeObservableSourceSummary::from_source_messages(
                        Some(7),
                        Vec::new(),
                        vec!["runtime observable source".to_owned()],
                    ),
                ),
                None,
            )
            .runtime_observable_outputs(),
            &[ObservableOutputProjectionStep::RuntimeObservable],
            "RuntimeObservable source presence should be part of the observable output queue batch"
        );
    }

    #[test]
    fn runtime_lifecycle_error_freezes_every_enabled_attachment_only() {
        assert_eq!(
            runtime_lifecycle_error_audience(&["SID-runtime-b"]),
            vec![Some("SID-runtime-b".to_owned())],
            "a disabled source attachment must not hide its enabled peer"
        );
        assert_eq!(
            runtime_lifecycle_error_audience(&["SID-runtime-a", "SID-runtime-b"]),
            vec![
                Some("SID-runtime-a".to_owned()),
                Some("SID-runtime-b".to_owned()),
            ],
            "one target-owned exception must freeze all Runtime-enabled attachments"
        );
    }

    #[test]
    fn observable_source_sync_is_independent_from_runtime_emission() {
        let mut conn = crate::conn::CdpConnection::default();
        let mut bc = BrowserContext::new_with_page_for_test("BID-1", "TID-1");
        bc.set_committed_url_for_test("data:text/html,console-only-source".to_owned());
        bc.active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(1);
        bc.active_page_target_mut().devtools_sessions
            [moli_page_types::DevToolsSessionKey::Primary]
            .console_output_session_state
            .console_enabled = true;
        bc.active_page_target_mut().devtools_sessions
            [moli_page_types::DevToolsSessionKey::Primary]
            .page_session_state
            .log_enabled = true;
        bc.active_page_target_mut().devtools_sessions
            [moli_page_types::DevToolsSessionKey::Primary]
            .runtime_session_state
            .runtime_frontend_enabled = false;
        conn.install_browser_context_fixture_for_test(bc);

        let outputs = observable_source_activity_outputs(
            &mut conn,
            &RendererPageDiagnosticsSnapshot::from_runtime_observable_source(
                RendererRuntimeObservableSourceSummary::from_source_messages(
                    Some(7),
                    vec![RuntimeConsoleMessageSnapshot {
                        execution_context_id: 7,
                        message: "console before runtime enable".to_owned(),
                        args: Vec::new(),
                        stack: None,
                    }],
                    vec!["lifecycle before runtime enable".to_owned()],
                ),
            ),
            None,
        );

        assert_eq!(
            outputs.console_outputs(),
            &[ObservableOutputProjectionStep::Console],
            "Console source output should be visible even when Runtime is disabled"
        );
        assert_eq!(
            outputs.log_outputs(),
            &[],
            "renderer source output should synchronize Log storage without creating a second delivery owner"
        );
        assert!(
            outputs.runtime_observable_outputs().is_empty(),
            "Runtime.consoleAPICalled emission should remain gated by Runtime.enable"
        );
    }

    #[test]
    fn observable_source_outputs_require_concrete_runtime_prepared_items() {
        let mut conn = crate::conn::CdpConnection::default();
        let mut bc = BrowserContext::new_with_page_for_test("BID-1", "TID-1");
        bc.active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(1);
        bc.active_page_target_mut().devtools_sessions
            [moli_page_types::DevToolsSessionKey::Primary]
            .runtime_session_state
            .runtime_frontend_enabled = true;
        conn.install_browser_context_fixture_for_test(bc);

        assert!(
            observable_source_activity_outputs(
                &mut conn,
                &RendererPageDiagnosticsSnapshot::from_diagnostics(RendererActivityDiagnostics {
                    runtime_console_messages_with_context: 1,
                    runtime_lifecycle_errors: 1,
                    ..Default::default()
                },),
                None,
            )
            .runtime_observable_outputs()
            .is_empty(),
            "RuntimeObservable source presence should require concrete prepared items, not a diagnostics-only readback token"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn observable_prepared_outputs_keep_console_api_out_of_log_backlog() {
        let mut ctx = TestContext::new();
        let mut bc = BrowserContext::new("BID-1".into());
        bc.set_active_target_id("TID-1".to_owned());
        bc.set_committed_url_for_test("data:text/html,observable-backlog-test".to_owned());
        bc.attach_active_session("SID-1".to_owned());
        let page = ctx
            .build_fixture_page(
                "data:text/html,<!doctype html><script>console.warn('observable')</script>",
            )
            .await
            .expect("test page should load");
        let _ = bc
            .active_page_target_mut()
            .runtime_slot
            .replace_loaded_page(Some(page));
        bc.active_page_target_mut().devtools_sessions
            [moli_page_types::DevToolsSessionKey::Primary]
            .console_output_session_state
            .console_enabled = true;
        bc.active_page_target_mut().devtools_sessions
            [moli_page_types::DevToolsSessionKey::Primary]
            .page_session_state
            .log_enabled = true;
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));

        let outputs = ctx.with_fixture(|conn| observable_backlog_activity_outputs(conn, None));
        assert_eq!(
            outputs.console_outputs(),
            &[ObservableOutputProjectionStep::Console],
            "Console backlog cursor should be batched as observable output"
        );
        assert_eq!(
            outputs.log_outputs(),
            &[],
            "Log backlog should ignore console API messages"
        );
        let mut prepared = outputs.into_prepared_slot();
        assert!(
            prepared
                .outputs_mut_for_test()
                .take_console_range()
                .is_some(),
            "Console backlog output should carry a prepared Console drain range"
        );
        assert!(
            prepared.outputs_mut_for_test().take_log_range().is_none(),
            "console-only backlog should not carry a prepared Log drain range"
        );

        let (console_message_count, lifecycle_error_count) = {
            let queue = ctx.with_fixture(|conn| {
                let runtime_slot = {
                    conn.browser_context
                        .as_ref()
                        .map(|bc| &bc.active_page_target().runtime_slot)
                        .expect("browser context should be loaded")
                };

                TargetObservableOutputQueue::from_runtime_slot(runtime_slot)
                    .expect("queue should load")
            });
            (queue.console_message_count(), queue.lifecycle_error_count())
        };
        assert_eq!(
            console_message_count, 1,
            "observable backlog queue should capture the renderer console output count"
        );
        assert_eq!(
            lifecycle_error_count, 0,
            "observable backlog queue should capture the renderer lifecycle error count"
        );
        ctx.with_fixture(|conn| {
            assert_eq!(
                observable_backlog_activity_outputs(conn, None).console_outputs(),
                &[ObservableOutputProjectionStep::Console],
                "Log domain absence should not consume Console domain output"
            )
        });
        ctx.with_fixture(|conn| {
            assert!(
                observable_backlog_activity_outputs(conn, None)
                    .log_outputs()
                    .is_empty(),
                "console-only backlog should not leave Log visible"
            )
        });
    }
}
