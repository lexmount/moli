use std::sync::Arc;

use super::ProtocolWorkflowState;
use crate::conn::{
    BackgroundPreparedNavigationCommit, CommandDispatchContext, CommandOwnerScope,
    CommandWorkflowContext, DocumentNavigationToken, PageTargetIdentity,
    PreparedRendererNavigationFinish, TargetPageResidenceIdentity,
};
use crate::domains::{
    command_output::CommandOutputPlan,
    page::{
        CompletedNavigationProtocolCompletion, NavigationProtocolCleanup,
        PreparedNavigationProtocolCompletion,
    },
    runtime::PreparedBidiPreloadChannelListeners,
    target::PreparedDedicatedWorkerRetirement,
};
use moli_core::page::{
    RendererAgentAttachmentId, RendererMainDocumentCommit,
    RendererPageCommandPostResponseContinuation, RendererRuntimeRealmInfo,
};
use url::Url;

impl ProtocolWorkflowState<'_> {
    pub(crate) fn prepare_navigation_protocol_completion_with_output(
        self,
        completion: BackgroundPreparedNavigationCommit,
        context: &mut CommandWorkflowContext,
        output: crate::domains::page::NavigationCommandOutput,
        prefix: Vec<crate::conn::BackgroundProtocolEvent>,
    ) -> PreparedNavigationProtocolCompletion {
        PreparedNavigationProtocolCompletion::prepare_with_output(
            self.connection,
            completion,
            context,
            output,
            prefix,
        )
    }

    pub(crate) fn prepare_navigation_protocol_completion(
        self,
        completion: BackgroundPreparedNavigationCommit,
        context: &mut CommandWorkflowContext,
    ) -> PreparedNavigationProtocolCompletion {
        PreparedNavigationProtocolCompletion::prepare(self.connection, completion, context)
    }

    pub(crate) fn prepare_replaced_navigation_workers(
        self,
        page: Option<TargetPageResidenceIdentity>,
        cleanup: NavigationProtocolCleanup,
    ) -> Vec<PreparedDedicatedWorkerRetirement> {
        let workers = page
            .map(|page| {
                PreparedDedicatedWorkerRetirement::prepare_for_replaced_page(self.connection, &page)
            })
            .unwrap_or_default();
        cleanup.register(&workers);
        workers
    }

    pub(crate) fn prepare_navigation_commit_preloads(
        self,
        target: PageTargetIdentity,
        token: DocumentNavigationToken,
        attachment: RendererAgentAttachmentId,
        main_commit: Arc<RendererMainDocumentCommit>,
        url: Url,
        realms: Vec<RendererRuntimeRealmInfo>,
        continuation: Option<RendererPageCommandPostResponseContinuation>,
        context: &mut CommandDispatchContext,
    ) -> Vec<PreparedBidiPreloadChannelListeners> {
        let conn = self.connection;
        if let Some(continuation) = continuation {
            context
                .response_flush()
                .defer_until_response_settled(move || continuation.release());
        }
        if !conn.accepts_pending_document_navigation(&target, &token)
            || conn.current_renderer_agent_attachment_id_for_target(&target) != Some(attachment)
        {
            return Vec::new();
        }
        let _ =
            conn.commit_loaded_navigation_document_state_for_target(&target, &main_commit, &url);
        let owner = CommandOwnerScope::for_page_target(&target);
        for session_id in conn.page_event_session_ids_for_owner(&owner) {
            let session_owner = session_id
                .as_deref()
                .map(CommandOwnerScope::for_session)
                .unwrap_or_else(|| owner.clone());
            if conn
                .target_runtime_configuration_for_owner(&session_owner)
                .is_some_and(|state| state.runtime_frontend_enabled)
            {
                let _ = conn.set_renderer_runtime_agent_owns_page_console_api_events_for_owner(
                    &session_owner,
                    true,
                );
            }
        }
        conn.commit_document_navigation_for_target_if_matches(&target, &token);
        if !conn.target_owner_has_bidi_channel_preload_script_for_owner(&owner) {
            return Vec::new();
        }
        let mut ids = Vec::new();
        for realm in realms {
            if realm.realm_id.as_deref().is_some_and(|id| !id.is_empty())
                && !ids.contains(&realm.context_id)
            {
                ids.push(realm.context_id);
            }
        }
        ids.into_iter()
            .filter_map(|id| PreparedBidiPreloadChannelListeners::prepare(conn, &owner, id))
            .collect()
    }

    pub(crate) fn prepare_navigation_protocol_finish(
        self,
        target: PageTargetIdentity,
        token: DocumentNavigationToken,
    ) -> PreparedRendererNavigationFinish {
        self.connection
            .prepare_renderer_navigation_finish(&target, &token)
    }

    pub(crate) fn publish_prepared_navigation_protocol_completion(
        self,
        completion: CompletedNavigationProtocolCompletion,
        context: &mut CommandDispatchContext,
    ) -> CommandOutputPlan {
        completion.publish(self.connection, context)
    }
}
