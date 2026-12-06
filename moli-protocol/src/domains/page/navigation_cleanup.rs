use anyhow::Result;

use crate::conn::{
    CdpConnection, DocumentNavigationToken, NavigationDispatchState,
    PreparedRendererNavigationFinish, ProtocolWorkflowDriver, StablePageNavigationCommitTarget,
};
use crate::domains::{
    activity,
    command_output::CommandOutputBuffer,
    network::{self, MaterializedFailedDocumentProgress},
};

/// Retirement is applied once, while the original navigation is current. The
/// remaining native work owns its Page and original renderer response leases.
pub(crate) struct PreparedNavigationFailureCleanup {
    page: Option<moli_core::page::Page>,
    renderer: PreparedRendererNavigationFinish,
}

impl PreparedNavigationFailureCleanup {
    pub(super) fn superseded(
        conn: &mut CdpConnection,
        output: &mut CommandOutputBuffer,
        token: DocumentNavigationToken,
        state: NavigationDispatchState,
    ) -> Self {
        if let Some(invocation) = state.web_mcp_invocation.as_ref() {
            output.extend_background_events_after_messages(
                super::super::web_mcp::navigation_failed(
                    conn,
                    &state.protocol_scope(),
                    invocation.invocation_id,
                ),
            );
        }
        super::push_superseded_navigation_result(output, &state);
        Self {
            page: None,
            renderer: conn.prepare_renderer_navigation_finish(&state.target_owner, &token),
        }
    }

    pub(crate) async fn wait_using(
        self,
        driver: &mut ProtocolWorkflowDriver,
    ) -> Result<Vec<crate::conn::BackgroundProtocolEvent>> {
        if let Some(page) = self.page {
            let _ = page.close_async().await;
        }
        self.renderer.wait_using(driver).await
    }
}

pub(crate) fn prepare_failed_navigation_cleanup(
    conn: &mut CdpConnection,
    output: &mut CommandOutputBuffer,
    token: DocumentNavigationToken,
    state: NavigationDispatchState,
    failure: MaterializedFailedDocumentProgress,
) -> PreparedNavigationFailureCleanup {
    let owner = state.protocol_scope();
    let loader = state.loader_id.clone();
    let current = conn.accepts_pending_document_navigation(&state.target_owner, &token);
    if !current {
        return PreparedNavigationFailureCleanup::superseded(conn, output, token, state);
    }
    if let Some(invocation) = state.web_mcp_invocation.as_ref() {
        output.extend_background_events_after_messages(super::super::web_mcp::navigation_failed(
            conn,
            &owner,
            invocation.invocation_id,
        ));
    }
    conn.clear_pending_navigation_history_update(&state.target_owner);
    let network::MaterializedFailedDocumentProgress {
        error_text,
        document_policy,
        response_mode,
        progress_gate,
    } = failure;
    let (cleanup, events) = conn.with_initial_navigation_url_change(&owner, |conn| {
        let page = if document_policy.invalidates_committed_document() {
            let expected = conn
                .target_page_residence_identity(&state.target_owner)
                .zip(conn.renderer_page_residence_identity_for_target(&state.target_owner))
                .map(
                    |(target_page, renderer_page)| StablePageNavigationCommitTarget {
                        target_page,
                        renderer_page,
                    },
                );
            conn.take_loaded_page_after_failed_navigation_for_target(
                &state.target_owner,
                &token,
                expected.as_ref(),
            )
        } else {
            None
        };
        let renderer = conn.prepare_renderer_navigation_finish(&state.target_owner, &token);
        conn.clear_pending_document_navigation_for_target_if_loader_matches(
            &state.target_owner,
            &loader,
        );
        PreparedNavigationFailureCleanup { page, renderer }
    });
    activity::MainDocumentFailedNavigationActivity::new(state, progress_gate, response_mode)
        .emit_navigation_error_into_buffer(output, &error_text);
    output.extend_background_events_after_messages(events.into_background_events());
    cleanup
}
