#[cfg(test)]
use super::super::state::PreparedRendererAgentAttachment;
use anyhow::Result;

use super::super::state::{
    CommittedRendererAgentAttachment, TargetPageAbsenceReason, TargetPageAttachmentId,
};
use super::super::{BrowserContext, PageTargetHost, TargetRuntimeSlot};
use crate::conn::{NETWORK_ERROR_PAGE_URL, TargetPageResidenceIdentity};
use moli_core::page::{Page, RendererPageCommandPostResponseContinuation};
use url::Url;

pub(crate) struct LoadedNavigationPageCommit {
    pub(crate) replaced_page_owner: Option<TargetPageResidenceIdentity>,
    pub(crate) committed_document_post_response_continuation:
        Option<RendererPageCommandPostResponseContinuation>,
}

/// Installation is finite; only the retired Page remains to be closed.
pub(crate) struct InstalledNavigationPage {
    commit: LoadedNavigationPageCommit,
    previous: Option<Page>,
}

impl InstalledNavigationPage {
    pub(crate) async fn close_previous(self) -> LoadedNavigationPageCommit {
        if let Some(page) = self.previous {
            BrowserContext::close_page_best_effort(page).await;
        }
        self.commit
    }
}

pub(crate) enum LoadedNavigationRendererAttachmentCommit {
    #[cfg(test)]
    Prepare(Option<PreparedRendererAgentAttachment>),
    AlreadyCommitted(CommittedRendererAgentAttachment),
}

impl BrowserContext {
    async fn close_page_best_effort(page: Page) {
        let _ = page.close_async().await;
    }

    pub(crate) fn loaded_page(&self) -> Option<&Page> {
        self.page_targets
            .active()
            .and_then(|host| host.runtime_slot.loaded_page())
    }

    pub(crate) fn has_loaded_page(&self) -> bool {
        self.page_targets
            .active()
            .is_some_and(|host| host.runtime_slot.has_loaded_page())
    }

    pub(crate) fn page_attachment_id(&self) -> Option<TargetPageAttachmentId> {
        self.page_targets
            .active()
            .and_then(|host| host.runtime_slot.page_attachment_id())
    }

    #[cfg(test)]
    fn clear_active_target_loaded_document_session_state(&mut self) {
        self.active_page_target_mut()
            .clear_loaded_document_context_state();
    }

    #[cfg(test)]
    pub(crate) fn replace_loaded_page(&mut self, page: Option<Page>) -> Option<Page> {
        let previous = self
            .active_page_target_mut()
            .runtime_slot
            .replace_loaded_page(page);
        self.ingest_active_target_output_updates();
        self.active_page_target_mut()
            .owner_state
            .clear_loaded_document_context_state();
        self.clear_active_target_loaded_document_session_state();
        previous
    }

    #[cfg(test)]
    pub(crate) fn clear_loaded_page_with_reason(
        &mut self,
        reason: TargetPageAbsenceReason,
    ) -> Option<Page> {
        let previous = self
            .active_page_target_mut()
            .runtime_slot
            .clear_loaded_page_with_reason(reason);
        self.ingest_active_target_output_updates();
        self.active_page_target_mut()
            .owner_state
            .clear_loaded_document_context_state();
        self.clear_active_target_loaded_document_session_state();
        previous
    }

    #[cfg(test)]
    pub(crate) async fn set_loaded_page_async(&mut self, mut page: Page) {
        // BrowserContext owns document-cookie facade overrides for the active
        // browsing context. New pages should inherit the current browser
        // policy surface before any JS observes `document.cookie` or
        // `navigator.cookieEnabled`.
        self.active_page_target()
            .document_cookie_manager_surface
            .apply_to_page_async(&mut page)
            .await;
        let _ = self.replace_loaded_page(Some(page));
    }

    #[cfg(test)]
    pub(crate) fn clear_loaded_page(&mut self) -> bool {
        self.clear_loaded_page_with_reason(TargetPageAbsenceReason::TestFixture)
            .is_some()
    }

    #[cfg(test)]
    pub(crate) fn ingest_active_target_output_updates(&mut self) -> bool {
        self.active_page_target_mut()
            .runtime_slot
            .ingest_owner_page_observable_output_updates()
    }

    pub(crate) async fn close_all_pages_async(&mut self) {
        for target in self.page_targets.iter_mut() {
            target.close_page_async().await;
        }
    }
}

impl PageTargetHost {
    pub(crate) fn install_loaded_navigation_page(
        &mut self,
        browser_context_id: &str,
        mut page: Page,
        renderer_attachment_commit: LoadedNavigationRendererAttachmentCommit,
        history_url: &Url,
        document: moli_core::RendererDocumentLifecycleIdentity,
        browsing_context_group: moli_core::page::RendererBrowsingContextGroup,
    ) -> Result<InstalledNavigationPage> {
        let committed_document_post_response_continuation =
            page.take_committed_document_post_response_continuation();
        let previous_page_owner =
            self.runtime_slot
                .page_attachment_id()
                .map(|page_attachment_id| {
                    TargetPageResidenceIdentity::new(
                        browser_context_id.to_owned(),
                        Some(self.target_id().to_owned()),
                        page_attachment_id,
                    )
                });
        let primary_session_id = self.session_id().map(str::to_owned);
        let previous_title = self
            .owner_state
            .committed_document_title()
            .map(str::to_owned)
            .or_else(|| self.loaded_page().map(Page::document_title));
        let previous_attachment = match renderer_attachment_commit {
            #[cfg(test)]
            LoadedNavigationRendererAttachmentCommit::Prepare(renderer_agent_candidate) => self
                .runtime_slot
                .commit_loaded_navigation_renderer_attachment(
                    &mut page,
                    renderer_agent_candidate,
                )?,
            LoadedNavigationRendererAttachmentCommit::AlreadyCommitted(transaction) => {
                self.runtime_slot
                    .bind_page_to_committed_renderer_agent_candidate(&mut page, &transaction)?;
                transaction.previous()
            }
        };
        let new_attachment_id = page
            .renderer_agent_attachment_id()
            .expect("committed navigation Page must have a renderer attachment");
        if let Some(previous_attachment) = previous_attachment
            && previous_attachment.id() != new_attachment_id
        {
            let replacements = self.devtools_sessions.prepare_renderer_call_replacements(
                primary_session_id.as_deref(),
                previous_attachment.id(),
                new_attachment_id,
            )?;
            self.runtime_slot
                .install_pending_renderer_call_replacements(replacements);
        }

        self.commit_loaded_document_protocol_state(
            previous_title,
            page.document_title(),
            history_url,
            page.final_url().as_str() == NETWORK_ERROR_PAGE_URL,
            (
                crate::conn::RendererPageResidenceIdentity::from_page(&page),
                document,
            ),
            browsing_context_group,
        );

        let previous = self.replace_loaded_page(Some(page));
        self.runtime_slot.finish_loaded_document_network_adoption();
        let replaced_page_owner = previous.as_ref().and(previous_page_owner);
        Ok(InstalledNavigationPage {
            previous,
            commit: LoadedNavigationPageCommit {
                replaced_page_owner,
                committed_document_post_response_continuation,
            },
        })
    }

    fn commit_loaded_document_protocol_state(
        &mut self,
        previous_title: Option<String>,
        committed_document_title: String,
        history_url: &Url,
        is_error_document: bool,
        native_source: (
            crate::conn::RendererPageResidenceIdentity,
            moli_core::RendererDocumentLifecycleIdentity,
        ),
        browsing_context_group: moli_core::page::RendererBrowsingContextGroup,
    ) {
        self.owner_state.mark_initial_empty_document_exited();
        // The reply owns its exact Document even when its native commit
        // publication has not been projected yet. document.open() restarts
        // its lifecycle epoch without starting another history navigation.
        let history_document = (native_source.0, native_source.1.document);
        let already_committed =
            self.owner_state.navigation_history_document == Some(history_document);
        if !already_committed || self.owner_state.committed_document.is_none() {
            self.owner_state
                .commit_document_url(history_url.clone(), is_error_document);
        }
        // A published title from an earlier epoch must not override the
        // reply's replacement title, even though both share one history entry.
        let same_published_lifecycle = self
            .runtime_slot
            .page_slot()
            .prepared_document_output_binding()
            .is_none_or(|(page, binding)| {
                (page, binding.renderer_document_identity()) == native_source
            });
        let committed_document_title = if already_committed && same_published_lifecycle {
            self.owner_state
                .committed_document_title
                .clone()
                .unwrap_or(committed_document_title)
        } else {
            committed_document_title
        };
        if already_committed {
            self.owner_state
                .refresh_current_navigation_history_title(committed_document_title.clone());
            self.owner_state.clear_pending_navigation_history_update();
        } else {
            if let Some(previous_title) = previous_title {
                self.owner_state
                    .refresh_current_navigation_history_title(previous_title);
            }
            self.owner_state
                .record_loaded_page_navigation_history_with_group(
                    (history_url.to_string(), committed_document_title.clone()),
                    Some(browsing_context_group),
                );
        }
        self.owner_state.navigation_history_document = Some(history_document);
        // Concrete child output may precede Page-handle adoption. Retain only
        // the tree already observed for this exact Native Document.
        self.owner_state
            .clear_committed_document_navigation_state_for_document(Some(native_source.1));
        self.owner_state
            .commit_document_title(committed_document_title);
        for session in self.devtools_sessions.states_mut() {
            session.clear_runtime_context_metadata();
        }
        self.clear_loaded_document_context_state();
    }

    pub(crate) fn commit_existing_page_navigation(
        &mut self,
        expected: &crate::conn::StablePageNavigationCommitTarget,
        transaction: CommittedRendererAgentAttachment,
        history_url: &Url,
        document: moli_core::RendererDocumentLifecycleIdentity,
        browsing_context_group: moli_core::page::RendererBrowsingContextGroup,
    ) -> Result<LoadedNavigationPageCommit> {
        anyhow::ensure!(
            self.runtime_slot.page_attachment_id()
                == Some(expected.target_page.page_attachment_id())
                && self
                    .loaded_page()
                    .map(crate::conn::RendererPageResidenceIdentity::from_page)
                    == Some(expected.renderer_page),
            "committed Document no longer belongs to its target Page residence"
        );
        self.runtime_slot
            .bind_existing_page_to_committed_renderer_agent_candidate(&transaction)?;
        let previous_title = self
            .owner_state
            .committed_document_title()
            .map(str::to_owned);
        let new_attachment_id = transaction.current().id();
        if let Some(previous) = transaction.previous()
            && previous.id() != new_attachment_id
        {
            let primary_session_id = self.session_id().map(str::to_owned);
            let replacements = self.devtools_sessions.prepare_renderer_call_replacements(
                primary_session_id.as_deref(),
                previous.id(),
                new_attachment_id,
            )?;
            self.runtime_slot
                .install_pending_renderer_call_replacements(replacements);
        }
        let page = self
            .loaded_page_mut()
            .expect("validated Page must remain resident");
        let title = page.document_title();
        let is_error_document = page.final_url().as_str() == NETWORK_ERROR_PAGE_URL;
        let committed_document_post_response_continuation =
            page.take_committed_document_post_response_continuation();
        self.commit_loaded_document_protocol_state(
            previous_title,
            title,
            history_url,
            is_error_document,
            (expected.renderer_page, document),
            browsing_context_group,
        );
        self.runtime_slot.finish_existing_page_document_commit();
        self.initialize_runtime_inspector_sessions();
        self.runtime_slot.finish_loaded_document_network_adoption();
        Ok(LoadedNavigationPageCommit {
            // Old Document producers were retired by the renderer commit.
            // Retiring all workers by this stable Page identity would also
            // destroy workers created by the replacement Document.
            replaced_page_owner: None,
            committed_document_post_response_continuation,
        })
    }

    pub(crate) fn committed_url(&self) -> Option<&Url> {
        self.owner_state
            .committed_document
            .as_ref()
            .map(|document| &document.url)
    }

    pub(crate) fn document_url(&self) -> Option<&str> {
        let slot = self.runtime_slot.page_slot();
        if let Some(url) = slot.prepared_document_url() {
            return Some(url);
        }
        if let Some(page) = self.loaded_page() {
            return Some(page.final_url().as_str());
        }
        match slot.loaded_page_absence_reason()? {
            TargetPageAbsenceReason::NoTarget
            | TargetPageAbsenceReason::InitialDocumentPageBuildPending
            | TargetPageAbsenceReason::InitialDocumentPageBuildInProgress => {
                self.committed_url().map(Url::as_str)
            }
            TargetPageAbsenceReason::NavigationFailed
            | TargetPageAbsenceReason::TargetClosed
            | TargetPageAbsenceReason::TargetCrashed => None,
            #[cfg(test)]
            TargetPageAbsenceReason::TestFixture => self.committed_url().map(Url::as_str),
        }
    }

    /// DevTools target discovery can advertise the first pending navigation
    /// while the initial empty Document is still current.
    pub(crate) fn visible_url(&self) -> &str {
        self.initial_pending_url()
            .or_else(|| self.committed_url().map(Url::as_str))
            .unwrap_or("about:blank")
    }

    pub(crate) fn initial_pending_url(&self) -> Option<&str> {
        if self.owner_state.is_on_initial_empty_document() != Some(true) {
            return None;
        }
        self.runtime_slot()
            .page_slot()
            .pending_navigation_url()
            .map(Url::as_str)
            .or_else(|| self.owner_state.pending_initial_navigation_url())
    }

    #[cfg(test)]
    pub(crate) fn set_committed_url_for_test(&mut self, url: String) {
        self.owner_state
            .commit_document_url(Url::parse(&url).expect("valid fixture document URL"), false);
    }

    pub(crate) fn set_target_security_origin(&mut self, security_origin: String) {
        self.target_identity.set_security_origin(security_origin);
    }

    pub(crate) fn set_target_secure_context_type(&mut self, secure_context_type: String) {
        self.target_identity
            .set_secure_context_type(secure_context_type);
    }

    pub(crate) fn target_identity(&self) -> &super::super::TargetIdentityState {
        &self.target_identity
    }

    pub(crate) fn runtime_slot(&self) -> &TargetRuntimeSlot {
        &self.runtime_slot
    }

    pub(crate) fn loaded_page(&self) -> Option<&Page> {
        self.runtime_slot.loaded_page()
    }

    pub(crate) fn loaded_page_mut(&mut self) -> Option<&mut Page> {
        self.runtime_slot.loaded_page_mut()
    }

    pub(crate) fn has_loaded_page(&self) -> bool {
        self.loaded_page().is_some()
    }

    pub(crate) fn initialize_runtime_inspector_sessions(&self) {
        let Some(endpoint) = self.runtime_slot.current_inspector_endpoint() else {
            return;
        };
        // Endpoint membership includes empty sessions; configuration snapshots
        // alone cannot decide whether a first IO command has a receiver.
        for (key, bindings) in self.devtools_sessions.runtime_inspector_connections() {
            endpoint.connect(key.wire_session_id().map(str::to_owned), bindings);
        }
    }

    pub(crate) fn replace_loaded_page(&mut self, page: Option<Page>) -> Option<Page> {
        let previous = self.runtime_slot.replace_loaded_page(page);
        self.initialize_runtime_inspector_sessions();
        self.runtime_slot
            .ingest_owner_page_observable_output_updates();
        previous
    }

    #[cfg(test)]
    pub(crate) fn page_attachment_id(&self) -> Option<TargetPageAttachmentId> {
        self.runtime_slot.page_attachment_id()
    }

    pub(crate) async fn close_page_async(&mut self) {
        self.javascript_dialog_state.clear();
        if let Some(page) = self
            .runtime_slot
            .clear_loaded_page_with_reason(TargetPageAbsenceReason::TargetClosed)
        {
            BrowserContext::close_page_best_effort(page).await;
        }
    }
}
