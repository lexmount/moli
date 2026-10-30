use anyhow::Context as _;
use anyhow::Result;

use moli_core::page::{
    DevToolsSessionKey, RendererAgentAttachmentId, RendererDevToolsAgentToken,
    RendererRuntimeInspectorMessageBatch,
};

use super::state::{
    CommittedRendererAgentAttachment, FinishedRendererDocumentNavigation,
    PreparedRendererAgentAttachment, RendererAgentAttachment, RendererPageResidenceIdentity,
};
use super::{
    CdpConnection, CommandOwnerScope, DocumentNavigationToken, NoDocumentLoaded, PageTargetIdentity,
};

#[derive(Debug, thiserror::Error)]
enum NavigationAttachmentError {
    #[error("renderer channel navigation target owner mismatch")]
    TargetOwnerMismatch,
    #[error("NavigationTargetOwnerMissing")]
    TargetOwnerMissing,
    #[error("NavigationTargetPageChanged")]
    TargetPageChanged,
}

impl CdpConnection {
    pub(crate) fn renderer_agent_attachment_is_current_for_session_owner(
        &self,
        session_id: Option<&str>,
        attachment_id: RendererAgentAttachmentId,
    ) -> bool {
        self.runtime_session_owner_slot(session_id)
            .and_then(|slot| slot.current_renderer_attachment())
            .is_some_and(|attachment| attachment.id() == attachment_id)
    }

    pub(crate) fn current_renderer_agent_attachment_id_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<RendererAgentAttachmentId> {
        self.runtime_session_owner_slot_for_owner(owner)
            .and_then(|slot| slot.current_renderer_attachment())
            .map(RendererAgentAttachment::id)
    }

    pub(crate) fn current_renderer_agent_attachment_id_for_target(
        &self,
        target: &PageTargetIdentity,
    ) -> Option<RendererAgentAttachmentId> {
        self.page_target_for_identity(target)?
            .runtime_slot
            .current_renderer_attachment()
            .map(RendererAgentAttachment::id)
    }

    pub(crate) fn prepare_renderer_agent_candidate_token(
        &mut self,
        target: &PageTargetIdentity,
        token: &DocumentNavigationToken,
        agent_token: RendererDevToolsAgentToken,
    ) -> Result<PreparedRendererAgentAttachment> {
        Ok(self
            .navigation_target_runtime_slot(target, token)?
            .prepare_renderer_agent_candidate_token(token, agent_token)?)
    }

    pub(crate) fn route_current_renderer_inspector_output_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        batches: Vec<RendererRuntimeInspectorMessageBatch>,
    ) -> Vec<RendererRuntimeInspectorMessageBatch> {
        let session_id = owner.session_id();
        let mut batches = self.filter_renderer_inspector_batches_for_target_owner(owner, batches);
        if batches.is_empty() {
            return Vec::new();
        }
        let current_attachment = self
            .runtime_session_owner_slot_for_owner(owner)
            .and_then(|slot| slot.current_renderer_attachment());
        if let Some(slot) = self.runtime_session_owner_slot_for_owner(owner) {
            // Page-creation facts are frozen before protocol installs the new
            // Page attachment. When their exact Page stream reaches ingress,
            // bind only batches from that same DevTools agent to the now
            // committed attachment. This is a one-time route completion, not
            // a projection-time fallback to whichever Page happens to exist.
            for batch in &mut batches {
                if batch.renderer_agent_attachment_id().is_none()
                    && let Some(attachment) =
                        slot.renderer_output_attachment_for_agent(batch.agent_token)
                {
                    batch.bind_renderer_agent_attachment(attachment.id());
                }
            }
        }
        let Some(attachment_id) = batches
            .first()
            .and_then(RendererRuntimeInspectorMessageBatch::renderer_agent_attachment_id)
        else {
            tracing::debug!(
                session_id,
                "dropping renderer Inspector output without a source attachment"
            );
            return Vec::new();
        };
        if batches
            .iter()
            .any(|batch| batch.renderer_agent_attachment_id() != Some(attachment_id))
        {
            tracing::debug!(
                session_id,
                "dropping renderer Inspector output spanning multiple attachment leases"
            );
            return Vec::new();
        }
        let state_updates = batches
            .iter()
            // The outgoing Document may still publish its unload prefix, but
            // must not overwrite the replacement agent's Inspector state.
            .filter(|_| current_attachment.is_some_and(|current| current.id() == attachment_id))
            .filter_map(|batch| {
                batch
                    .v8_state_update
                    .clone()
                    .map(|state| (batch.session.clone(), state))
            })
            .collect::<Vec<_>>();
        let Some(slot) = self.runtime_session_owner_slot_mut_for_owner(owner) else {
            return Vec::new();
        };
        match slot.route_current_renderer_inspector_output(attachment_id, batches) {
            Ok(batches) => {
                let primary_session_id =
                    self.runtime_session_owner_primary_session_id_for_owner(owner);
                for (session, state) in state_updates {
                    let state_session_id = match &session {
                        DevToolsSessionKey::Primary => primary_session_id.as_deref(),
                        DevToolsSessionKey::Attached(session_id) => Some(session_id.as_str()),
                    };
                    let state_owner = state_session_id
                        .map(CommandOwnerScope::for_session)
                        .unwrap_or_else(|| owner.clone());
                    let _ = self.merge_v8_inspector_session_state_for_owner(&state_owner, state);
                }
                batches
            }
            Err(error) => {
                tracing::debug!(
                    %error,
                    session_id,
                    "dropping renderer Inspector output rejected by the target channel"
                );
                Vec::new()
            }
        }
    }

    pub(crate) fn commit_renderer_agent_candidate(
        &mut self,
        target: &PageTargetIdentity,
        candidate: PreparedRendererAgentAttachment,
        renderer_page: RendererPageResidenceIdentity,
    ) -> Result<CommittedRendererAgentAttachment> {
        let transaction = self
            .navigation_target_runtime_slot(target, candidate.navigation())?
            .commit_renderer_agent_candidate_transaction(candidate, renderer_page)?;
        let page_owner = self
            .pending_target_page_residence_identity(target)
            .context(NavigationAttachmentError::TargetOwnerMissing)?;
        self.bind_renderer_page_output_owner(renderer_page, page_owner);
        Ok(transaction)
    }

    pub(crate) fn commit_renderer_agent_candidate_for_existing_page(
        &mut self,
        target: &PageTargetIdentity,
        candidate: PreparedRendererAgentAttachment,
        expected: &crate::conn::StablePageNavigationCommitTarget,
    ) -> Result<CommittedRendererAgentAttachment> {
        if self.target_page_residence_identity(target).as_ref() != Some(&expected.target_page)
            || !self.target_page_residence_identity_is_current(&expected.target_page)
        {
            return Err(NavigationAttachmentError::TargetPageChanged.into());
        }
        if !self
            .navigation_target_runtime_slot(target, candidate.navigation())?
            .page_slot_mut()
            .bind_existing_page_document_navigation(
                candidate.navigation(),
                expected.renderer_page,
                expected.target_page.page_attachment_id(),
            )
        {
            return Err(NavigationAttachmentError::TargetPageChanged.into());
        }
        self.commit_renderer_agent_candidate(target, candidate, expected.renderer_page)
    }

    pub(crate) fn rollback_committed_renderer_agent_candidate(
        &mut self,
        target: &PageTargetIdentity,
        transaction: CommittedRendererAgentAttachment,
    ) -> Result<()> {
        self.navigation_target_runtime_slot(target, transaction.navigation())?
            .rollback_committed_renderer_agent_candidate(transaction)?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn finish_renderer_document_navigation_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        token: &DocumentNavigationToken,
    ) -> Option<FinishedRendererDocumentNavigation> {
        let target = self.page_target_identity_for_owner(owner)?;
        self.finish_renderer_document_navigation(&target, token)
    }

    pub(crate) fn finish_renderer_document_navigation(
        &mut self,
        target: &PageTargetIdentity,
        token: &DocumentNavigationToken,
    ) -> Option<FinishedRendererDocumentNavigation> {
        let slot = self.navigation_target_runtime_slot(target, token).ok()?;
        match slot.finish_renderer_document_navigation(token) {
            Ok(finish) => Some(finish),
            Err(error) => {
                tracing::debug!(
                    %error,
                    target_id = target.target_id(),
                    loader_id = token.loader_id,
                    "renderer channel rejected navigation completion"
                );
                None
            }
        }
    }

    fn filter_renderer_inspector_batches_for_target_owner(
        &self,
        owner: &CommandOwnerScope,
        batches: Vec<RendererRuntimeInspectorMessageBatch>,
    ) -> Vec<RendererRuntimeInspectorMessageBatch> {
        let owner_identity = self.target_owner_identity_for_owner(owner);
        batches
            .into_iter()
            .filter(|batch| match &batch.session {
                DevToolsSessionKey::Primary => owner_identity.is_some(),
                DevToolsSessionKey::Attached(attached_session_id) => {
                    owner_identity.is_some()
                        && self.target_owner_identity_for_session(Some(attached_session_id))
                            == owner_identity
                }
            })
            .collect()
    }

    fn navigation_target_runtime_slot(
        &mut self,
        target: &PageTargetIdentity,
        token: &DocumentNavigationToken,
    ) -> Result<&mut super::TargetRuntimeSlot> {
        let host = self
            .page_target_mut_for_identity(target)
            .context(NoDocumentLoaded)?;
        if target.target_id() != token.target_id {
            return Err(NavigationAttachmentError::TargetOwnerMismatch.into());
        }
        Ok(&mut host.runtime_slot)
    }
}

#[cfg(test)]
mod tests {
    use moli_core::page::{
        RendererDevToolsAgentToken, RendererRuntimeCommandOutput, RendererRuntimeInspectorMessage,
        V8InspectorSessionState,
    };
    use serde_json::json;

    use super::*;
    use crate::conn::{BrowserContext, PageTargetHost};
    use crate::testing::TestContext;

    #[test]
    fn navigation_attachment_errors_keep_the_original_typed_cause() {
        let mut conn = CdpConnection::default();
        let target = PageTargetIdentity::new("BID-typed-navigation", "TID-typed-navigation");
        let absent = DocumentNavigationToken {
            target_id: "TID-typed-navigation".to_owned(),
            loader_id: "LID-absent".into(),
            request_id: crate::conn::state::NavigationRequestId::allocate(),
        };
        let error = conn
            .prepare_renderer_agent_candidate_token(
                &target,
                &absent,
                RendererDevToolsAgentToken::allocate(),
            )
            .unwrap_err();
        assert!(error.is::<NoDocumentLoaded>());

        let mut context = BrowserContext::new("BID-typed-navigation".to_owned());
        context.set_active_target_id("TID-typed-navigation".to_owned());
        conn.install_browser_context_fixture_for_test(context);
        let original = conn
            .browser_context_by_id_mut(target.browser_context_id())
            .unwrap()
            .start_document_navigation_for_target(target.target_id(), "LID-original".into())
            .unwrap();
        let mut other_target = original.clone();
        other_target.target_id = "TID-unrelated".into();
        let error = conn
            .prepare_renderer_agent_candidate_token(
                &target,
                &other_target,
                RendererDevToolsAgentToken::allocate(),
            )
            .unwrap_err();
        assert!(matches!(
            error.downcast_ref::<NavigationAttachmentError>(),
            Some(NavigationAttachmentError::TargetOwnerMismatch)
        ));

        let _successor = conn
            .browser_context_by_id_mut(target.browser_context_id())
            .unwrap()
            .start_document_navigation_for_target(target.target_id(), "LID-successor".into())
            .unwrap();
        let candidate = conn
            .prepare_renderer_agent_candidate_token(
                &target,
                &original,
                RendererDevToolsAgentToken::allocate(),
            )
            .unwrap();
        // Candidate capture can precede commit. Rejection belongs to commit,
        // before this obsolete operation is allowed to bind a renderer Page.
        let error = conn
            .commit_renderer_agent_candidate(
                &target,
                candidate,
                crate::conn::RendererPageResidenceIdentity::new(
                    moli_core::RendererOwnerLocalHostId::new_for_testing(900),
                    moli_core::PageId::new_for_testing(900),
                ),
            )
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<crate::conn::state::DevToolsRendererChannelError>(),
            Some(&crate::conn::state::DevToolsRendererChannelError::SupersededNavigation)
        );
        assert!(
            !error.is::<NoDocumentLoaded>(),
            "a stale navigation is not a missing Document"
        );
    }

    fn batch(session: DevToolsSessionKey) -> RendererRuntimeInspectorMessageBatch {
        RendererRuntimeInspectorMessageBatch::new(
            RendererDevToolsAgentToken::allocate(),
            session,
            vec![RendererRuntimeInspectorMessage::protocol(json!({
                "method": "Runtime.consoleAPICalled",
                "params": {},
            }))],
        )
    }

    #[test]
    fn renderer_output_session_filter_rejects_other_target_sessions() {
        let mut browser_context = BrowserContext::new("BID-route".to_owned());
        browser_context.set_active_target_id("TID-active".to_owned());
        browser_context.attach_active_session("SID-active-primary".to_owned());
        browser_context.insert_page_target_host(PageTargetHost::with_url(
            "TID-background".to_owned(),
            Some("SID-background-primary".to_owned()),
            "about:blank#background".to_owned(),
        ));
        assert!(
            browser_context
                .assign_attached_session_to_target("TID-active", "SID-active-attached".to_owned(),)
        );
        assert!(browser_context.assign_attached_session_to_target(
            "TID-background",
            "SID-background-attached".to_owned(),
        ));
        let mut conn = CdpConnection::default();
        conn.install_browser_context_fixture_for_test(browser_context);

        let filtered = conn.filter_renderer_inspector_batches_for_target_owner(
            &CommandOwnerScope::for_session("SID-active-primary"),
            vec![
                batch(DevToolsSessionKey::Primary),
                batch(DevToolsSessionKey::Attached(
                    "SID-active-attached".to_owned(),
                )),
                batch(DevToolsSessionKey::Attached(
                    "SID-background-attached".to_owned(),
                )),
                batch(DevToolsSessionKey::Attached("SID-unknown".to_owned())),
            ],
        );

        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].session, DevToolsSessionKey::Primary);
        assert_eq!(
            filtered[1].session,
            DevToolsSessionKey::Attached("SID-active-attached".to_owned())
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn inspector_state_updates_require_the_current_attachment_and_agent() {
        let mut ctx = TestContext::new();
        let page = ctx
            .build_fixture_page("data:text/html,<title>inspector-state-source-validation</title>")
            .await
            .expect("state source validation page should load");
        let mut browser_context = BrowserContext::new("BID-state-route".to_owned());
        browser_context.set_active_target_id("TID-state-route".to_owned());
        browser_context.attach_active_session("SID-state-primary".to_owned());
        assert!(
            browser_context.assign_attached_session_to_target(
                "TID-state-route",
                "SID-state-attached".to_owned(),
            )
        );
        browser_context.set_loaded_page_async(page).await;
        let current = browser_context
            .active_page_target()
            .runtime_slot
            .current_renderer_attachment()
            .expect("installed page should have a renderer attachment");
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser_context));

        let accepted_state = V8InspectorSessionState::from_bytes(vec![1, 2, 3]);
        let mut accepted = batch(DevToolsSessionKey::Primary);
        accepted.agent_token = current.agent_token();
        accepted.v8_state_update = Some(accepted_state.clone());
        accepted.bind_renderer_agent_attachment(current.id());
        ctx.with_fixture(|conn| {
            {
                assert_eq!(
                    conn.route_current_renderer_inspector_output_for_owner(
                        &CommandOwnerScope::capture(conn, None),
                        vec![accepted],
                    )
                    .len(),
                    1
                )
            }
        });
        ctx.with_fixture(|conn| {
            assert_eq!(
                conn.browser_context
                    .as_ref()
                    .expect("browser context")
                    .active_page_target()
                    .devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
                    .inspector_session_state
                    .v8_state,
                Some(accepted_state.clone())
            )
        });

        let attached_state = V8InspectorSessionState::from_bytes(vec![7, 8]);
        let mut attached = batch(DevToolsSessionKey::Attached(
            "SID-state-attached".to_owned(),
        ));
        attached.agent_token = current.agent_token();
        attached.v8_state_update = Some(attached_state.clone());
        attached.bind_renderer_agent_attachment(current.id());
        ctx.with_fixture(|conn| {
            assert_eq!(
                conn.route_current_renderer_inspector_output_for_owner(
                    &CommandOwnerScope::for_session("SID-state-primary"),
                    vec![attached],
                )
                .len(),
                1
            )
        });
        ctx.with_fixture(|conn| {
            assert_eq!(
                conn.browser_context
                    .as_ref()
                    .expect("browser context")
                    .active_page_target()
                    .devtools_sessions
                    .attached("SID-state-attached")
                    .expect("attached session state")
                    .inspector_session_state
                    .v8_state,
                Some(attached_state),
                "attached session cookies must remain isolated from the primary session"
            )
        });

        let rejected_state = V8InspectorSessionState::from_bytes(vec![9, 9, 9]);
        let mut stale_attachment = batch(DevToolsSessionKey::Primary);
        stale_attachment.agent_token = current.agent_token();
        stale_attachment.v8_state_update = Some(rejected_state.clone());
        stale_attachment.bind_renderer_agent_attachment(RendererAgentAttachmentId::allocate());
        ctx.with_fixture(|conn| {
            {
                assert!({
                    conn.route_current_renderer_inspector_output_for_owner(
                        &CommandOwnerScope::capture(conn, None),
                        vec![stale_attachment],
                    )
                    .is_empty()
                })
            }
        });

        let mut stale_agent = batch(DevToolsSessionKey::Primary);
        stale_agent.v8_state_update = Some(rejected_state.clone());
        stale_agent.bind_renderer_agent_attachment(current.id());
        ctx.with_fixture(|conn| {
            {
                assert!({
                    conn.route_current_renderer_inspector_output_for_owner(
                        &CommandOwnerScope::capture(conn, None),
                        vec![stale_agent],
                    )
                    .is_empty()
                })
            }
        });

        let route_completed_state = V8InspectorSessionState::from_bytes(vec![4, 4, 4]);
        let mut page_creation_batch = batch(DevToolsSessionKey::Primary);
        page_creation_batch.agent_token = current.agent_token();
        page_creation_batch.v8_state_update = Some(route_completed_state.clone());
        ctx.with_fixture(|conn| { { assert_eq!(
            conn
                .route_current_renderer_inspector_output_for_owner(
                    &CommandOwnerScope::capture(conn, None),
                    vec![page_creation_batch],
                )
                .len(),
            1,
            "a page-creation batch may bind its matching agent to the attachment committed after it was frozen"
        ) } });
        ctx.with_fixture(|conn| {
            assert_eq!(
                conn.browser_context
                    .as_ref()
                    .expect("browser context")
                    .active_page_target()
                    .devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
                    .inspector_session_state
                    .v8_state,
                Some(route_completed_state)
            )
        });

        let response_state = V8InspectorSessionState::from_bytes(vec![4, 5, 6]);
        let output = RendererRuntimeCommandOutput::from_parts(
            Some(current.id()),
            Some(response_state.clone()),
            Vec::new(),
        );
        let mut ordered_events = Vec::new();
        let owner = ctx.with_fixture(|conn| CommandOwnerScope::capture(conn, None));
        ctx.with_fixture(|conn| {
            assert!(
                !conn.route_renderer_runtime_command_output_for_owner_into(
                    output,
                    Some(77),
                    &owner,
                    &mut ordered_events,
                ),
                "a validated state-only response must not invent a frontend completion"
            )
        });
        assert!(ordered_events.is_empty());
        ctx.with_fixture(|conn| {
            assert_eq!(
                conn.browser_context
                    .as_ref()
                    .expect("browser context")
                    .active_page_target()
                    .devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
                    .inspector_session_state
                    .v8_state,
                Some(response_state),
                "current attachment state must merge even when no pending call matches"
            )
        });
    }
}
