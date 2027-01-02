use moli_core::page::RendererMainDocumentCommit;

use crate::conn::{CdpConnection, CommandOwnerScope};
use crate::domains::activity::{
    ProtocolOutputPayloads, ProtocolOutputProjectionContext, ProtocolOutputSink, ProtocolOutputSlot,
};

/// Move-owned main-frame commit facts captured between V8's context reset and
/// creation of the replacement default context.
///
/// The renderer freezes these values at the commit boundary. Projection must
/// never rebuild them from the protocol's current target state: by the time a
/// publication arrives, another navigation may already own the target.
#[derive(Debug)]
struct MainDocumentCommitEvent {
    source_document: moli_core::RendererDocumentLifecycleIdentity,
    commit: RendererMainDocumentCommit,
    content_type: String,
}

#[derive(Debug)]
pub(in crate::domains) struct MainDocumentCommitPreparedOutput {
    commits: Vec<MainDocumentCommitEvent>,
}

impl MainDocumentCommitPreparedOutput {
    fn take_commits(&mut self) -> Vec<MainDocumentCommitEvent> {
        std::mem::take(&mut self.commits)
    }

    pub(in crate::domains) fn extend(&mut self, other: Self) {
        self.commits.extend(other.commits);
    }
}

pub(in crate::domains) fn project_main_document_commit(
    conn: &mut CdpConnection,
    context: &mut ProtocolOutputProjectionContext<'_>,
    payloads: &mut ProtocolOutputPayloads,
) {
    let Some(commits) = payloads
        .main_document_commit_mut()
        .map(MainDocumentCommitPreparedOutput::take_commits)
    else {
        return;
    };

    for MainDocumentCommitEvent {
        source_document,
        commit,
        content_type,
    } in commits
    {
        let owner = context.owner();
        let Some((current_frame_id, _, _, _)) =
            conn.target_session_owner_frame_tree_identity_for_owner(owner)
        else {
            continue;
        };
        let loader_is_current = conn
            .target_session_owner_frame_tree_loader_id_for_owner(owner)
            .as_deref()
            == Some(commit.loader_id.as_str());
        // A prepared transaction is the authority even when a test/client
        // reuses a loader id. Never let the legacy loader check admit a fact
        // which that transaction explicitly rejected.
        let commit_is_current = conn
            .observe_prepared_renderer_document_commit_for_owner(owner, &commit, source_document)
            .unwrap_or(loader_is_current);
        if current_frame_id != commit.frame_id || !commit_is_current {
            // Stream routing binds the publication to an exact Page
            // generation. This additional loader check prevents a queued
            // commit fact from being projected after replacement.
            continue;
        }
        // Error Documents have no author work to unblock before adoption.
        // Their navigation activity owns the loadingFailed prefix and must
        // publish it before the frame commit. Keep the native source identity
        // above, but leave public frame/lifecycle observations to that activity.
        if commit.unreachable_url.is_some() {
            continue;
        }

        let mut events = Vec::new();
        if let Some(mut progress) =
            conn.main_document_progress_for_source(owner, source_document, &commit.loader_id)
        {
            progress.publish_prepared_response_metadata(&mut events);
        }
        events.extend(main_document_commit_background_events(
            conn,
            owner,
            &commit,
            &content_type,
        ));
        context.command.protocol_events_mut().extend(events);
    }
}

/// Project one frozen commit at the output boundary owned by its navigation.
/// Ordinary Documents use native ingress; error Documents use the activity
/// which first publishes their network failure.
pub(crate) fn main_document_commit_background_events(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
    commit: &RendererMainDocumentCommit,
    content_type: &str,
) -> Vec<crate::conn::BackgroundProtocolEvent> {
    let session_ids = conn.page_event_session_ids_for_owner(owner);
    let mut events = Vec::new();
    let Some(frame) = super::lifecycle::frame_record_for_event(
        conn,
        owner,
        &commit.frame_id,
        None,
        &commit.loader_id,
        &commit.url,
    ) else {
        return events;
    };
    super::lifecycle::push_navigation_frame_fact(
        &mut events,
        &frame,
        crate::automation::NavigationFrameEventKind::Navigated,
    );
    super::lifecycle::push_document_lifecycle_fact(
        &mut events,
        &frame,
        crate::automation::DocumentLifecyclePhase::Init,
        commit.timestamp,
    );
    for session_id in session_ids {
        let event_owner = session_id
            .as_deref()
            .map(CommandOwnerScope::for_session)
            .unwrap_or_else(|| owner.clone());
        let lifecycle_enabled = conn
            .target_page_session_state_for_owner(&event_owner)
            .is_some_and(|state| state.page_lifecycle_events);
        let dom_enabled = crate::domains::dom::dom_agent_enabled_for_owner(conn, &event_owner);
        if !conn
            .target_page_session_state_for_owner(&event_owner)
            .is_some_and(|state| state.page_domain_enabled)
        {
            if dom_enabled {
                events.push(crate::conn::BackgroundProtocolEvent::page_navigation_frame(
                    session_id.as_deref(),
                    super::lifecycle::navigation_frame_fact(
                        &frame,
                        crate::automation::NavigationFrameEventKind::DocumentUpdated,
                    ),
                ));
            }
            continue;
        }

        super::emit_navigation_lifecycle_init_background_events(
            &mut events,
            session_id.as_deref(),
            lifecycle_enabled,
            &commit.frame_id,
            &commit.loader_id,
            commit.timestamp,
        );
        super::emit_navigation_frame_commit_background_events(
            &mut events,
            session_id.as_deref(),
            dom_enabled,
            &commit.frame_id,
            &commit.loader_id,
            &commit.url,
            content_type,
            commit.unreachable_url.as_deref(),
            &commit.security_origin,
            &commit.secure_context_type,
        );
    }
    // A history update changes the URL but keeps the Document's controller.
    // Reconcile page-owned SW sessions only when a new Document commits.
    crate::domains::target::refresh_page_service_workers(conn, owner, &mut events);
    events
}

pub(in crate::domains) const SLOT_MAIN_DOCUMENT_COMMIT: ProtocolOutputSlot =
    ProtocolOutputSlot::MainDocumentCommit;

pub(in crate::domains) fn append_renderer_main_document_commit_to_output_sink(
    source_document: moli_core::RendererDocumentLifecycleIdentity,
    commit: RendererMainDocumentCommit,
    content_type: String,
    sink: &mut (impl ProtocolOutputSink + ?Sized),
) {
    sink.push_produced_slot(SLOT_MAIN_DOCUMENT_COMMIT);
    sink.push_prepared_payload(
        MainDocumentCommitPreparedOutput {
            commits: vec![MainDocumentCommitEvent {
                source_document,
                commit,
                content_type,
            }],
        }
        .into(),
    );
}
