use moli_core::page::{
    Page, RendererAgentAttachmentId, RendererDevToolsAgentToken, RendererDocumentLifecycleIdentity,
    RendererRuntimeInspectorMessageBatch, RendererTopLevelHistoryTraversalCompletion,
    ScriptNetworkOutputItem, SubresourceNetworkRequestHandle,
};
#[cfg(test)]
use moli_core::page::{RendererPageDiagnosticsSnapshot, RendererRuntimeObservableSourceSummary};
use serde_json::{Value, json};

use crate::{
    conn::{CapturedBody, ConnectionNetworkRequestIdAllocator},
    domains::{
        log_output_state::{TargetLogOutputQueueState, TargetNetworkLogEntry},
        network::{
            CapturedRequestBody, CapturedResponseBody, CapturedResponseBodyState,
            NavigationFetchHopIds, NetworkBacklogPreferredRequestId,
            PendingNetworkBacklogDeliverySnapshot, RetiringTargetNetworkAgentState,
            TargetNetworkAgentState, TargetNetworkBacklogPreparedDelivery,
        },
        observable_output::{
            ObservableSourceIdentity, TargetRuntimeObservableQueueState,
            TargetRuntimeObservableSourceOutput,
        },
    },
};

use super::devtools_renderer_channel::{DevToolsRendererChannel, RendererAgentDetachReason};
use super::page_slot::{
    DocumentNavigationToken, InitialDocumentPageBuildWaiter, TargetPageAbsenceReason,
    TargetPageSlot,
};
use super::{
    CommittedRendererAgentAttachment, CommittedRendererDocumentBinding,
    DevToolsRendererChannelError, PreparedRendererAgentAttachment,
    PreparedRendererCallReplacements, RendererAgentAttachment, RendererPageResidenceIdentity,
    TargetJavaScriptDialogScope, TargetJavaScriptDialogScopeObserver, TargetPageAttachmentId,
};

pub(crate) struct FinishedRendererDocumentNavigation {
    pub(crate) renderer_call_replacements: Option<PreparedRendererCallReplacements>,
}

#[derive(Debug)]
struct RetiringRendererDocumentOutput {
    renderer_page: RendererPageResidenceIdentity,
    page_attachment_id: TargetPageAttachmentId,
    binding: CommittedRendererDocumentBinding,
    network_agent: RetiringTargetNetworkAgentState,
    predecessor_output_drained: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::conn::state) struct TargetNetworkRequestCounters {
    pub(in crate::conn::state) next_fetch_request_id: u32,
    pub(in crate::conn::state) next_subresource_fetch_request_id: u32,
}

/// Native output has crossed the exact Document commit, while protocol Page
/// adoption is still waiting. Its agent storage already belongs to this
/// Document and must survive that later adoption without another rotation.
#[derive(Debug)]
struct PreparedDocumentOutput {
    renderer_page: RendererPageResidenceIdentity,
    binding: CommittedRendererDocumentBinding,
}

/// A reserved replacement agent does not retire the source Document yet.
/// Its synchronous unload prefix remains observable until the replacement's
/// native Started fact crosses the same FIFO stream.
#[derive(Debug)]
struct OutgoingRendererDocumentOutput {
    document: RendererDocumentLifecycleIdentity,
    attachment: RendererAgentAttachment,
}

#[derive(Debug, Default)]
pub(crate) struct TargetRuntimeSlot {
    pub(crate) document_certificate: crate::domains::network::DocumentCertificate,
    page_slot: TargetPageSlot,
    pending_auxiliary_page: Option<moli_core::page::RendererPendingAuxiliaryPage>,
    devtools_renderer_channel: DevToolsRendererChannel,
    pending_renderer_call_replacements: PreparedRendererCallReplacements,
    javascript_dialog_scope: TargetJavaScriptDialogScope,
    network_agent: TargetNetworkAgentState,
    network_subscription: Option<moli_core::network::NetworkEventSubscription>,
    network_collector_limit: usize,
    prepared_document_output: Option<PreparedDocumentOutput>,
    outgoing_document_output: Option<OutgoingRendererDocumentOutput>,
    retiring_renderer_document_outputs: Vec<RetiringRendererDocumentOutput>,
    last_started_output_document: Option<moli_core::RendererDocumentLifecycleIdentity>,
    log_output_queue: TargetLogOutputQueueState,
    observable_queue: TargetRuntimeObservableQueueState,
    request_counters: TargetNetworkRequestCounters,
}

pub(crate) struct TargetNetworkRequestIdAllocator<'a> {
    runtime_slot: &'a mut TargetRuntimeSlot,
}

impl TargetNetworkRequestIdAllocator<'_> {
    pub(crate) fn allocate_fetch_navigation_request_id(&mut self) -> String {
        self.runtime_slot.request_counters.next_fetch_request_id += 1;
        format!(
            "INT-{}",
            self.runtime_slot.request_counters.next_fetch_request_id
        )
    }

    pub(crate) fn allocate_pending_subresource_fetch_request_ids(
        &mut self,
        network_request_id_allocator: &mut ConnectionNetworkRequestIdAllocator,
    ) -> (String, String) {
        self.runtime_slot
            .request_counters
            .next_subresource_fetch_request_id += 1;
        let request_id = format!(
            "INT-SUB-{}",
            self.runtime_slot
                .request_counters
                .next_subresource_fetch_request_id
        );
        let network_request_id = network_request_id_allocator.allocate_request_id();
        (request_id, network_request_id)
    }

    #[cfg(test)]
    pub(crate) fn allocate_network_request_id(&mut self) -> String {
        self.runtime_slot
            .network_agent
            .allocate_network_request_id()
    }
}

impl TargetRuntimeSlot {
    pub(crate) fn pending_auxiliary_page(
        &self,
    ) -> Option<&moli_core::page::RendererPendingAuxiliaryPage> {
        self.pending_auxiliary_page.as_ref()
    }

    pub(crate) fn stage_auxiliary_page(
        &mut self,
        page: moli_core::page::RendererPendingAuxiliaryPage,
    ) {
        assert!(!self.has_loaded_page() && self.pending_auxiliary_page.is_none());
        self.pending_auxiliary_page = Some(page);
    }

    pub(crate) fn take_auxiliary_page(
        &mut self,
    ) -> Option<moli_core::page::RendererPendingAuxiliaryPage> {
        self.pending_auxiliary_page.take()
    }

    pub(crate) fn from_page_slot(page_slot: TargetPageSlot) -> Self {
        let mut slot = Self {
            page_slot,
            ..Default::default()
        };
        slot.ensure_loaded_page_renderer_attachment();
        slot.ingest_owner_page_observable_output_updates();
        slot
    }

    pub(in crate::conn) fn page_slot(&self) -> &TargetPageSlot {
        &self.page_slot
    }

    pub(in crate::conn) fn page_slot_mut(&mut self) -> &mut TargetPageSlot {
        &mut self.page_slot
    }

    pub(crate) fn inspector_endpoint_before_adoption(
        &self,
    ) -> Option<moli_core::page::RendererPageInspectorEndpoint> {
        // An outgoing Document can pause in a pagehide or unload handler
        // after the replacement's endpoint has been admitted.
        self.loaded_page()
            .map(Page::inspector_endpoint)
            .filter(moli_core::page::RendererPageInspectorEndpoint::has_announced_pause)
            .or_else(|| self.page_slot.prepared_document_inspector_endpoint())
    }

    pub(crate) fn current_inspector_endpoint(
        &self,
    ) -> Option<moli_core::page::RendererPageInspectorEndpoint> {
        self.inspector_endpoint_before_adoption()
            .or_else(|| self.loaded_page().map(Page::inspector_endpoint))
    }

    pub(crate) fn retain_history_traversal_completion(
        &mut self,
        token: &DocumentNavigationToken,
        completion: RendererTopLevelHistoryTraversalCompletion,
    ) -> Option<RendererTopLevelHistoryTraversalCompletion> {
        self.page_slot
            .retain_history_traversal_completion(token, completion)
    }

    pub(crate) fn pending_document_navigation_token(&self) -> Option<&DocumentNavigationToken> {
        self.page_slot.pending_document_navigation_token()
    }

    pub(crate) fn loaded_page(&self) -> Option<&Page> {
        self.page_slot.loaded_page()
    }

    pub(crate) fn committed_renderer_document_binding(
        &self,
    ) -> Option<&CommittedRendererDocumentBinding> {
        self.page_slot.adopted_renderer_document_lifecycle_binding()
    }

    pub(crate) fn loaded_page_mut(&mut self) -> Option<&mut Page> {
        self.page_slot.loaded_page_mut()
    }

    pub(crate) fn has_loaded_page(&self) -> bool {
        self.page_slot.has_loaded_page()
    }

    pub(crate) fn has_pending_initial_document_page_build(&self) -> bool {
        matches!(
            self.page_slot.loaded_page_absence_reason(),
            Some(
                TargetPageAbsenceReason::InitialDocumentPageBuildPending
                    | TargetPageAbsenceReason::InitialDocumentPageBuildInProgress
            )
        )
    }

    pub(crate) fn has_initial_document_page_build_in_progress(&self) -> bool {
        self.page_slot.loaded_page_absence_reason()
            == Some(TargetPageAbsenceReason::InitialDocumentPageBuildInProgress)
    }

    pub(crate) fn initial_document_page_build_waiter(
        &self,
    ) -> Option<InitialDocumentPageBuildWaiter> {
        self.page_slot.initial_document_page_build_waiter()
    }

    pub(crate) fn reserve_initial_document_navigation(
        &mut self,
    ) -> Option<(
        InitialDocumentPageBuildWaiter,
        crate::conn::CommandWaitLifetime,
    )> {
        self.page_slot.reserve_initial_document_navigation()
    }

    pub(crate) fn navigation_page_adoption_waiter(
        &self,
    ) -> Option<crate::conn::CommandWaitLifetime> {
        self.page_slot.navigation_page_adoption_waiter()
    }

    pub(crate) fn start_initial_document_page_build(&mut self) {
        self.page_slot.start_initial_document_page_build();
    }

    pub(crate) fn supersede_buffered_navigation(&mut self) {
        self.page_slot.supersede_buffered_navigation();
    }

    pub(crate) fn bind_initial_document_page_build_renderer_page(
        &mut self,
        renderer_page: RendererPageResidenceIdentity,
    ) -> bool {
        self.page_slot
            .bind_initial_document_page_build_renderer_page(renderer_page)
    }

    pub(crate) fn complete_initial_document_page_build(&mut self) {
        self.page_slot.complete_initial_document_page_build();
    }

    pub(crate) fn fail_initial_document_page_build(&mut self, message: String) {
        self.page_slot.fail_initial_document_page_build(message);
    }

    pub(crate) fn transient_no_page_reason_for_protocol_output(&self) -> Option<&'static str> {
        let reason = self.page_slot.loaded_page_absence_reason()?;
        match reason {
            TargetPageAbsenceReason::InitialDocumentPageBuildPending
            | TargetPageAbsenceReason::InitialDocumentPageBuildInProgress => None,
            TargetPageAbsenceReason::NoTarget
            | TargetPageAbsenceReason::NavigationFailed
            | TargetPageAbsenceReason::TargetClosed
            | TargetPageAbsenceReason::TargetCrashed => None,
            #[cfg(test)]
            TargetPageAbsenceReason::TestFixture => None,
        }
    }

    pub(crate) fn replace_loaded_page(&mut self, page: Option<Page>) -> Option<Page> {
        let mut page = page;
        self.rotate_current_document_output_for_replacement();
        self.ensure_renderer_attachment_for_replacement(page.as_mut());
        let previous = self.page_slot.replace_loaded_page(page);
        self.ingest_owner_page_observable_output_updates();
        previous
    }

    pub(crate) fn finish_existing_page_document_commit(&mut self) {
        self.rotate_current_document_output_for_replacement();
        self.page_slot.finish_existing_page_document_commit();
        self.ingest_owner_page_observable_output_updates();
    }

    fn rotate_current_document_output_for_replacement(&mut self) {
        if self
            .prepared_document_output
            .as_ref()
            .is_some_and(|output| {
                output
                    .binding
                    .navigation
                    .as_ref()
                    .is_some_and(|navigation| {
                        self.page_slot.owns_prepared_document_handoff(navigation)
                    })
                    && self.page_slot.accepts_prepared_parser_script_source(
                        self.devtools_renderer_channel
                            .current()
                            .map(|attachment| attachment.id()),
                        output.binding.renderer_document_identity(),
                    ) == Some(true)
            })
        {
            return;
        }
        self.rotate_native_document_output();
    }

    fn rotate_native_document_output(&mut self) {
        self.javascript_dialog_scope.retire();
        // This is the handoff before the new Document can publish subresources.
        // A navigation that keeps the old Document never reaches this point.
        self.network_agent
            .retain_main_document_response(self.page_slot.current_document_loader_id());
        let retiring_document = self
            .prepared_document_output
            .take()
            .map(|output| {
                (
                    output.renderer_page,
                    output.binding.page_attachment_id,
                    output.binding,
                )
            })
            .or_else(|| {
                self.page_slot
                    .loaded_page()
                    .zip(self.page_slot.renderer_document_lifecycle_binding())
                    .map(|(loaded_page, binding)| {
                        (
                            RendererPageResidenceIdentity::from_page(loaded_page),
                            binding.page_attachment_id,
                            binding.clone(),
                        )
                    })
            });
        let retiring_document =
            retiring_document.map(|(renderer_page, page_attachment_id, binding)| {
                RetiringRendererDocumentOutput {
                    predecessor_output_drained: self.last_started_output_document.is_some_and(
                        |document| {
                            document.document.page_id == binding.renderer_document.page_id
                                && document.document != binding.renderer_document
                        },
                    ),
                    renderer_page,
                    page_attachment_id,
                    binding,
                    network_agent: self.network_agent.rotate_document_for_replacement(),
                }
            });
        if let Some(retiring_document) = retiring_document {
            self.retiring_renderer_document_outputs
                .push(retiring_document);
            self.reset_replacement_document_output_state();
        } else {
            self.reset_document_output_state();
        }
    }

    pub(crate) fn clear_loaded_page_with_reason(
        &mut self,
        reason: TargetPageAbsenceReason,
    ) -> Option<Page> {
        self.javascript_dialog_scope.retire();
        self.prepared_document_output = None;
        self.outgoing_document_output = None;
        let previous = self.page_slot.replace_loaded_page_with_reason(None, reason);
        self.transition_renderer_channel_for_page_absence(reason);
        self.reset_document_output_state();
        self.ingest_owner_page_observable_output_updates();
        previous
    }

    /// Retires protocol storage owned by the replaced main Document.
    ///
    /// Blink clears its Page `ConsoleMessageStorage` from `Page::DidCommitLoad`
    /// before a new main-frame Document becomes observable. Keep Network,
    /// Log, and Runtime/Console storage on the same commit boundary here: a
    /// late `Log.enable` may replay the current Document, but must neither
    /// retain response bodies nor rediscover errors from an older Document.
    fn reset_document_output_state(&mut self) {
        self.network_agent.reset_output_queue();
        self.reset_replacement_document_output_state();
    }

    fn reset_replacement_document_output_state(&mut self) {
        self.log_output_queue.reset();
        self.observable_queue.reset_output_queue();
    }

    #[cfg(test)]
    pub(crate) fn clear_loaded_page_for_test_fixture(&mut self) -> Option<Page> {
        self.clear_loaded_page_with_reason(TargetPageAbsenceReason::TestFixture)
    }

    pub(crate) fn mark_loaded_page_absent(&mut self, reason: TargetPageAbsenceReason) {
        self.javascript_dialog_scope.retire();
        self.outgoing_document_output = None;
        self.page_slot.mark_loaded_page_absent(reason);
        self.transition_renderer_channel_for_page_absence(reason);
    }

    #[cfg(test)]
    pub(crate) fn set_loaded_page_for_test(&mut self, page: Page) {
        let _ = self.replace_loaded_page(Some(page));
    }

    pub(crate) fn page_attachment_id(&self) -> Option<TargetPageAttachmentId> {
        self.page_slot.page_attachment_id()
    }

    pub(crate) fn pending_page_attachment_id(&self) -> Option<TargetPageAttachmentId> {
        self.page_slot.pending_page_attachment_id()
    }

    pub(crate) fn reserve_renderer_page_attachment(
        &mut self,
        renderer_page: RendererPageResidenceIdentity,
    ) -> TargetPageAttachmentId {
        self.page_slot
            .reserve_renderer_page_attachment(renderer_page)
    }

    #[cfg(test)]
    pub(crate) fn set_page_attachment_id_for_test(&mut self, raw: u64) -> TargetPageAttachmentId {
        let attachment_changed = self
            .page_slot
            .page_attachment_id()
            .map(TargetPageAttachmentId::get)
            != Some(raw);
        if attachment_changed {
            self.javascript_dialog_scope.retire();
        }
        self.page_slot.set_page_attachment_id_for_test(raw)
    }

    #[cfg(test)]
    pub(crate) fn replace_page_attachment_id_for_test(&mut self) -> TargetPageAttachmentId {
        self.javascript_dialog_scope.retire();
        self.page_slot.replace_page_attachment_id_for_test()
    }

    #[cfg(test)]
    pub(crate) fn install_page_attachment_id_for_test(
        &mut self,
        attachment_id: TargetPageAttachmentId,
    ) {
        if self.page_slot.page_attachment_id() != Some(attachment_id) {
            self.javascript_dialog_scope.retire();
        }
        self.page_slot
            .install_page_attachment_id_for_test(attachment_id);
    }

    pub(crate) fn javascript_dialog_scope_observer(&self) -> TargetJavaScriptDialogScopeObserver {
        self.javascript_dialog_scope.observe()
    }

    pub(crate) fn observes_javascript_dialog_scope(
        &self,
        observer: &TargetJavaScriptDialogScopeObserver,
    ) -> bool {
        self.javascript_dialog_scope.observes(observer)
    }

    pub(crate) fn retire_javascript_dialog_scope(&mut self) {
        self.javascript_dialog_scope.retire();
    }

    pub(crate) fn start_document_navigation(
        &mut self,
        target_id: String,
        loader_id: String,
    ) -> DocumentNavigationToken {
        if let Some(previous) = self.current_document_loader_id().map(str::to_owned) {
            self.network_agent
                .clear_fetch_pause_announced_request_id(&previous);
        }
        self.devtools_renderer_channel.reopen_after_target_crash();
        let token = self
            .page_slot
            .start_document_navigation(target_id, loader_id);
        self.devtools_renderer_channel
            .navigation_started(token.clone())
            .expect("an open target runtime slot must accept a new document navigation");
        token
    }

    #[cfg(test)]
    pub(crate) fn prepare_renderer_agent_candidate(
        &self,
        token: &DocumentNavigationToken,
        page: &mut Page,
    ) -> Result<PreparedRendererAgentAttachment, DevToolsRendererChannelError> {
        let candidate = self
            .prepare_renderer_agent_candidate_token(token, page.renderer_devtools_agent_token())?;
        page.bind_renderer_agent_attachment(candidate.id());
        Ok(candidate)
    }

    pub(crate) fn prepare_renderer_agent_candidate_token(
        &self,
        token: &DocumentNavigationToken,
        agent_token: RendererDevToolsAgentToken,
    ) -> Result<PreparedRendererAgentAttachment, DevToolsRendererChannelError> {
        self.devtools_renderer_channel
            .attach_candidate(token, agent_token)
    }

    #[cfg(test)]
    pub(crate) fn commit_renderer_agent_candidate(
        &mut self,
        candidate: PreparedRendererAgentAttachment,
    ) -> Result<Option<RendererAgentAttachment>, DevToolsRendererChannelError> {
        self.devtools_renderer_channel.commit_candidate(candidate)
    }

    pub(crate) fn commit_renderer_agent_candidate_transaction(
        &mut self,
        candidate: PreparedRendererAgentAttachment,
        renderer_page: RendererPageResidenceIdentity,
    ) -> Result<CommittedRendererAgentAttachment, DevToolsRendererChannelError> {
        let transaction = self
            .devtools_renderer_channel
            .commit_candidate_transaction(candidate)?;
        if self
            .page_slot
            .bind_pending_document_navigation_renderer_page(transaction.navigation(), renderer_page)
        {
            if self.outgoing_document_output.is_none()
                && let Some(attachment) = transaction.previous()
                && self.page_slot.loaded_page().is_some_and(|page| {
                    page.renderer_agent_attachment_id() == Some(attachment.id())
                        && page.renderer_devtools_agent_token() == attachment.agent_token()
                })
                && let Some(binding) = self.page_slot.renderer_document_lifecycle_binding()
            {
                self.outgoing_document_output = Some(OutgoingRendererDocumentOutput {
                    document: binding.renderer_document_identity(),
                    attachment,
                });
            }
            return Ok(transaction);
        }
        self.devtools_renderer_channel
            .rollback_committed_candidate(transaction)?;
        if self
            .outgoing_document_output
            .as_ref()
            .is_some_and(|output| {
                self.devtools_renderer_channel.current() == Some(output.attachment)
            })
        {
            self.outgoing_document_output = None;
        }
        Err(DevToolsRendererChannelError::CommittedCandidateMismatch)
    }

    pub(crate) fn rollback_committed_renderer_agent_candidate(
        &mut self,
        transaction: CommittedRendererAgentAttachment,
    ) -> Result<(), DevToolsRendererChannelError> {
        let loader_id = transaction.navigation().loader_id.clone();
        self.devtools_renderer_channel
            .rollback_committed_candidate(transaction)?;
        self.page_slot
            .clear_pending_document_navigation_if_loader_matches(&loader_id);
        if self
            .outgoing_document_output
            .as_ref()
            .is_some_and(|output| {
                self.devtools_renderer_channel.current() == Some(output.attachment)
            })
        {
            self.outgoing_document_output = None;
        }
        Ok(())
    }

    pub(crate) fn bind_page_to_committed_renderer_agent_candidate(
        &self,
        page: &mut Page,
        transaction: &CommittedRendererAgentAttachment,
    ) -> Result<(), DevToolsRendererChannelError> {
        let current = transaction.current();
        if self.devtools_renderer_channel.current() != Some(current)
            || page.renderer_devtools_agent_token() != current.agent_token()
        {
            return Err(DevToolsRendererChannelError::CommittedCandidateMismatch);
        }
        page.bind_renderer_agent_attachment(current.id());
        Ok(())
    }

    pub(crate) fn bind_existing_page_to_committed_renderer_agent_candidate(
        &mut self,
        transaction: &CommittedRendererAgentAttachment,
    ) -> Result<(), DevToolsRendererChannelError> {
        let current = transaction.current();
        if self.devtools_renderer_channel.current() != Some(current) {
            return Err(DevToolsRendererChannelError::CommittedCandidateMismatch);
        }
        let Some(page) = self.page_slot.loaded_page_mut() else {
            return Err(DevToolsRendererChannelError::CommittedCandidateMismatch);
        };
        if page.renderer_devtools_agent_token() != current.agent_token() {
            return Err(DevToolsRendererChannelError::CommittedCandidateMismatch);
        }
        page.bind_renderer_agent_attachment(current.id());
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn commit_loaded_navigation_renderer_attachment(
        &mut self,
        page: &mut Page,
        candidate: Option<PreparedRendererAgentAttachment>,
    ) -> Result<Option<RendererAgentAttachment>, DevToolsRendererChannelError> {
        let Some(candidate) = candidate else {
            return self.attach_page_renderer_agent_as_current(page);
        };
        if page.renderer_agent_attachment_id() != Some(candidate.id()) {
            return Err(DevToolsRendererChannelError::CandidatePageAttachmentMismatch);
        }
        self.commit_renderer_agent_candidate(candidate)
    }

    pub(crate) fn route_current_renderer_inspector_output(
        &mut self,
        attachment_id: RendererAgentAttachmentId,
        batches: Vec<RendererRuntimeInspectorMessageBatch>,
    ) -> Result<Vec<RendererRuntimeInspectorMessageBatch>, DevToolsRendererChannelError> {
        if let Some(output) = &self.outgoing_document_output
            && output.attachment.id() == attachment_id
            && !self.devtools_renderer_channel.is_closed()
            && batches
                .iter()
                .all(|batch| batch.agent_token == output.attachment.agent_token())
        {
            return Ok(batches);
        }
        self.devtools_renderer_channel
            .route_current_output(attachment_id, batches)
    }

    pub(crate) fn renderer_output_attachment_for_agent(
        &self,
        agent: RendererDevToolsAgentToken,
    ) -> Option<RendererAgentAttachment> {
        if self.devtools_renderer_channel.is_closed() {
            return None;
        }
        self.devtools_renderer_channel
            .current()
            .filter(|attachment| attachment.agent_token() == agent)
            .or_else(|| {
                self.outgoing_document_output
                    .as_ref()
                    .map(|output| output.attachment)
                    .filter(|attachment| attachment.agent_token() == agent)
            })
    }

    pub(crate) fn finish_renderer_document_navigation(
        &mut self,
        token: &DocumentNavigationToken,
    ) -> Result<FinishedRendererDocumentNavigation, DevToolsRendererChannelError> {
        let resumed = self.devtools_renderer_channel.navigation_finished(token)?;
        let renderer_call_replacements = resumed
            .then(|| std::mem::take(&mut self.pending_renderer_call_replacements))
            .filter(|replacements| !replacements.is_empty());
        Ok(FinishedRendererDocumentNavigation {
            renderer_call_replacements,
        })
    }

    pub(crate) fn install_pending_renderer_call_replacements(
        &mut self,
        replacements: PreparedRendererCallReplacements,
    ) {
        self.pending_renderer_call_replacements = replacements;
    }

    pub(crate) fn renderer_document_navigation_is_suspended(&self) -> bool {
        self.devtools_renderer_channel.navigation_is_pending()
    }

    pub(crate) fn current_renderer_attachment(&self) -> Option<RendererAgentAttachment> {
        self.devtools_renderer_channel.current()
    }

    pub(crate) fn routes_current_renderer_page_owner(
        &self,
        renderer_page: RendererPageResidenceIdentity,
        page_attachment_id: TargetPageAttachmentId,
    ) -> bool {
        self.page_slot
            .routes_renderer_page_owner(renderer_page, page_attachment_id)
    }

    pub(crate) fn routes_retiring_renderer_page_owner(
        &self,
        renderer_page: RendererPageResidenceIdentity,
        page_attachment_id: TargetPageAttachmentId,
    ) -> bool {
        self.retiring_renderer_document_outputs.iter().any(|entry| {
            entry.renderer_page == renderer_page && entry.page_attachment_id == page_attachment_id
        })
    }

    pub(crate) fn finish_renderer_page_output_retirement(
        &mut self,
        renderer_page: RendererPageResidenceIdentity,
    ) {
        self.retiring_renderer_document_outputs.retain(|entry| {
            if entry.renderer_page != renderer_page {
                return true;
            }
            let unterminated_requests = entry
                .network_agent
                .unterminated_document_bound_request_diagnostics();
            if !unterminated_requests.is_empty() {
                tracing::warn!(
                    ?renderer_page,
                    renderer_document = ?entry.binding.renderer_document_identity(),
                    ?unterminated_requests,
                    "retired renderer Page closed before all subresource terminals reached protocol ingress"
                );
            }
            false
        });
    }

    pub(crate) fn observe_renderer_output_document_start(
        &mut self,
        document: moli_core::RendererDocumentLifecycleIdentity,
    ) {
        if self
            .outgoing_document_output
            .as_ref()
            .is_some_and(|output| {
                output.document.frame == document.frame
                    && output.document.document != document.document
            })
        {
            self.outgoing_document_output = None;
        }
        self.last_started_output_document = Some(document);
        // A replacement VM starts only after its predecessor has retired its
        // producers and journaled their final synchronous output. The stable
        // Page stream orders that prefix before this Started record. Keepalive
        // requests retain their own entries until their later terminal facts.
        for entry in &mut self.retiring_renderer_document_outputs {
            if entry.binding.renderer_document.page_id == document.document.page_id
                && entry.binding.renderer_document != document.document
            {
                entry.predecessor_output_drained = true;
            }
        }
    }

    pub(crate) fn finish_retiring_document_output_projection(&mut self) {
        self.retiring_renderer_document_outputs.retain(|entry| {
            !entry.predecessor_output_drained || entry.network_agent.has_pending_renderer_requests()
        });
    }

    #[cfg(test)]
    pub(crate) fn attach_page_renderer_agent_as_current(
        &mut self,
        page: &mut Page,
    ) -> Result<Option<RendererAgentAttachment>, DevToolsRendererChannelError> {
        let previous = self
            .devtools_renderer_channel
            .attach_current(page.renderer_devtools_agent_token())?;
        let current = self
            .devtools_renderer_channel
            .current()
            .expect("attaching a renderer agent must install a current attachment");
        page.bind_renderer_agent_attachment(current.id());
        Ok(previous)
    }

    pub(crate) fn accepts_pending_document_navigation_event(
        &self,
        token: &DocumentNavigationToken,
    ) -> bool {
        self.page_slot
            .accepts_pending_document_navigation_event(token)
    }

    pub(crate) fn document_navigation_cancellation_handle(
        &self,
        token: &DocumentNavigationToken,
    ) -> Option<moli_fetch::FetchCancelHandle> {
        self.page_slot
            .document_navigation_cancellation_handle(token)
    }

    pub(crate) fn claim_background_navigation_completion(
        &mut self,
        token: &DocumentNavigationToken,
        additional_cancellation: Option<moli_fetch::FetchCancelHandle>,
    ) -> Result<moli_fetch::FetchCancelHandle, super::BackgroundNavigationClaimError> {
        self.page_slot
            .claim_background_navigation_completion(token, additional_cancellation)
    }

    pub(crate) fn settle_background_navigation_completion(
        &mut self,
        token: &DocumentNavigationToken,
    ) -> bool {
        self.page_slot
            .settle_background_navigation_completion(token)
    }

    pub(crate) fn supervise_background_navigation(
        &mut self,
        token: &DocumentNavigationToken,
        task: crate::conn::OwnedProtocolWaitTask,
    ) -> bool {
        self.page_slot.supervise_background_navigation(token, task)
    }

    pub(crate) fn has_supervised_background_navigation(&self) -> bool {
        self.page_slot.has_supervised_background_navigation()
    }

    pub(crate) fn register_renderer_document_commit(
        &mut self,
        token: &DocumentNavigationToken,
        attachment: RendererAgentAttachmentId,
        fact: std::sync::Arc<moli_core::page::RendererMainDocumentCommit>,
        inspector_endpoint: Option<moli_core::page::RendererPageInspectorEndpoint>,
        network_progress: Option<crate::domains::network::MainDocumentProgressGate>,
    ) -> bool {
        self.page_slot.register_renderer_document_commit(
            token,
            attachment,
            fact,
            inspector_endpoint,
            network_progress,
        )
    }

    pub(crate) fn observe_prepared_renderer_document_commit(
        &mut self,
        fact: &moli_core::page::RendererMainDocumentCommit,
        source_document: moli_core::RendererDocumentLifecycleIdentity,
    ) -> Option<bool> {
        let accepted = self.page_slot.observe_prepared_renderer_document_commit(
            self.devtools_renderer_channel
                .current()
                .map(|attachment| attachment.id()),
            fact,
            source_document,
        )?;
        if accepted {
            self.adopt_prepared_document_output();
        }
        Some(accepted)
    }

    fn adopt_prepared_document_output(&mut self) {
        if let Some((renderer_page, binding)) = self.page_slot.prepared_document_output_binding()
            && self
                .prepared_document_output
                .as_ref()
                .is_none_or(|output| output.binding != binding)
        {
            self.rotate_native_document_output();
            self.prepared_document_output = Some(PreparedDocumentOutput {
                renderer_page,
                binding,
            });
        }
    }

    pub(crate) fn has_prepared_document_output(&self) -> bool {
        self.prepared_document_output.is_some()
    }

    pub(crate) fn complete_prepared_document_output_adoption(&mut self) {
        if self
            .prepared_document_output
            .as_ref()
            .is_some_and(|output| {
                self.page_slot
                    .renderer_document_lifecycle_binding()
                    .is_some_and(|binding| {
                        binding.navigation == output.binding.navigation
                            && binding.renderer_frame == output.binding.renderer_frame
                            && binding.renderer_document == output.binding.renderer_document
                            && binding.page_attachment_id == output.binding.page_attachment_id
                    })
                    && self.page_slot.loaded_page().is_some_and(|page| {
                        RendererPageResidenceIdentity::from_page(page) == output.renderer_page
                    })
            })
        {
            self.prepared_document_output = None;
        }
    }

    pub(crate) fn finish_loaded_document_network_adoption(&mut self) {
        if self.prepared_document_output.is_none() {
            self.network_agent.reset_subresource_cursor();
            self.network_agent.clear_websocket_artifacts();
        }
        // Native admission already rotated a prepared Document's storage.
        // Its parser may have published requests or WebSockets while the
        // protocol Page reply was waiting; adoption must retain that prefix.
    }

    pub(crate) fn accepts_resource_fetch_source(
        &self,
        source: moli_core::RendererDocumentLifecycleIdentity,
    ) -> bool {
        // Started and the frozen main Document commit are ordered on the same
        // native FIFO. Their conjunction identifies the unadopted Document;
        // it grants native resource pauses progress without a Page command.
        self.page_slot
            .accepts_prepared_parser_script_source(
                self.devtools_renderer_channel
                    .current()
                    .map(|attachment| attachment.id()),
                source,
            )
            .unwrap_or_else(|| {
                self.page_slot
                    .renderer_document_lifecycle_binding()
                    .is_some_and(|binding| binding.renderer_document_identity() == source)
            })
    }

    pub(crate) fn abandon_unbound_prepared_document_navigation(
        &mut self,
        token: &DocumentNavigationToken,
    ) -> bool {
        self.page_slot
            .abandon_unbound_prepared_document_navigation(token)
    }

    pub(crate) fn stage_prepared_document_title(
        &mut self,
        change: &moli_core::RendererDocumentTitleChanged,
    ) -> bool {
        self.page_slot.stage_prepared_document_title(
            self.devtools_renderer_channel
                .current()
                .map(|attachment| attachment.id()),
            change,
        )
    }

    pub(crate) fn take_prepared_document_title(
        &mut self,
        token: &DocumentNavigationToken,
        artifacts: &moli_core::page::RendererPageCreationArtifacts,
    ) -> Option<moli_core::RendererDocumentTitleChanged> {
        self.page_slot
            .take_prepared_document_title(token, artifacts)
    }

    pub(crate) fn take_prepared_document_lifecycle_events(
        &mut self,
        token: &DocumentNavigationToken,
        artifacts: &moli_core::page::RendererPageCreationArtifacts,
    ) -> Vec<moli_core::page::RendererDocumentLifecycleEvent> {
        self.page_slot
            .take_prepared_document_lifecycle_events(token, artifacts)
    }

    pub(crate) fn frame_tree_document_loader_id(&self) -> Option<&str> {
        self.page_slot.frame_tree_document_loader_id()
    }

    pub(crate) fn take_background_navigation_task(
        &mut self,
    ) -> Option<crate::conn::OwnedProtocolWaitTask> {
        self.page_slot.take_background_navigation_task()
    }

    pub(crate) fn has_inflight_background_navigation(&self) -> bool {
        self.page_slot.has_inflight_background_navigation()
    }

    pub(crate) fn accepts_document_body_completion_event(
        &self,
        token: &DocumentNavigationToken,
    ) -> bool {
        self.page_slot.accepts_document_body_completion_event(token)
    }

    pub(crate) fn has_pending_document_navigation(&self) -> bool {
        self.page_slot.has_pending_document_navigation()
    }

    pub(crate) fn stop_pending_document_navigation(
        &mut self,
        source_document: RendererDocumentLifecycleIdentity,
    ) -> bool {
        if self
            .committed_renderer_document_binding()
            .map(CommittedRendererDocumentBinding::renderer_document_identity)
            != Some(source_document)
        {
            return false;
        }
        self.page_slot.cancel_uncommitted_document_navigation()
    }

    pub(crate) fn moli_memory_diagnostics(&self) -> Value {
        json!({
            "hasLoadedPage": self.has_loaded_page(),
            "loadedPageAbsenceReason": self
                .page_slot
                .loaded_page_absence_reason()
                .map(TargetPageAbsenceReason::label),
            "pageAttachmentId": self.page_attachment_id().map(TargetPageAttachmentId::get),
            "hasPendingDocumentNavigation": self.has_pending_document_navigation(),
            "rendererChannelClosed": self.devtools_renderer_channel.is_closed(),
            "rendererChannelHasCurrentAttachment":
                self.devtools_renderer_channel.current().is_some(),
            "rendererChannelInflightNavigationCount":
                self.devtools_renderer_channel.inflight_navigation_count(),
            "hasNetworkEventListeners": self.has_network_event_listeners(),
            "nextFetchRequestId": self.request_counters.next_fetch_request_id,
            "nextSubresourceFetchRequestId": self.request_counters.next_subresource_fetch_request_id,
        })
    }

    pub(crate) fn record_subresource_request_id_for_handle_if_absent(
        &mut self,
        handle: SubresourceNetworkRequestHandle,
        request_id: String,
    ) {
        self.network_agent
            .record_subresource_request_id_for_handle_if_absent(handle, request_id);
    }

    pub(crate) fn record_fetch_pause_announced_request_id(&mut self, request_id: String) {
        self.network_agent
            .record_fetch_pause_announced_request_id(request_id);
    }

    pub(crate) fn record_subresource_announced_redirects(
        &mut self,
        request_id: &str,
        count: usize,
    ) {
        self.network_agent
            .record_subresource_announced_redirects(request_id, count);
    }

    pub(crate) fn fetch_pause_announced_redirects(&self, request_id: &str) -> usize {
        self.network_agent
            .fetch_pause_announced_redirects(request_id)
    }

    pub(crate) fn start_navigation_fetch_hop(
        &mut self,
        network_id: String,
        allocated: Vec<(Option<String>, String)>,
        redirected: bool,
    ) -> NavigationFetchHopIds {
        self.network_agent
            .start_navigation_fetch_hop(network_id, allocated, redirected)
    }

    pub(crate) fn navigation_fetch_request_id(
        &self,
        network_id: &str,
        session_id: Option<&str>,
    ) -> Option<&str> {
        self.network_agent
            .navigation_fetch_request_id(network_id, session_id)
    }

    pub(crate) fn record_navigation_fetch_response_id(
        &mut self,
        network_id: &str,
        session_id: Option<&str>,
        request_id: &str,
    ) -> Option<&str> {
        self.network_agent
            .record_navigation_fetch_response_id(network_id, session_id, request_id)
    }

    pub(crate) fn request_was_announced_by_fetch_pause(&self, request_id: &str) -> bool {
        self.network_agent
            .request_was_announced_by_fetch_pause(request_id)
    }

    pub(crate) fn clear_fetch_pause_announced_request_id(&mut self, request_id: &str) {
        self.network_agent
            .clear_fetch_pause_announced_request_id(request_id);
    }

    pub(crate) fn network_request_id_for_subresource_handle(
        &mut self,
        handle: SubresourceNetworkRequestHandle,
        request_id_allocator: &mut ConnectionNetworkRequestIdAllocator,
    ) -> String {
        self.network_agent
            .request_id_for_subresource_handle(handle, request_id_allocator)
    }

    pub(crate) fn claim_completed_subresource_request_id(&mut self, request_id: &str) -> bool {
        self.network_agent
            .claim_completed_subresource_request_id(request_id)
    }

    pub(crate) fn current_document_loader_id(&self) -> Option<&str> {
        self.page_slot.current_document_loader_id()
    }

    pub(crate) fn committed_document_loader_id(&self) -> Option<&str> {
        self.page_slot.committed_document_loader_id()
    }

    pub(crate) fn commit_pending_document_navigation_if_matches(
        &mut self,
        token: &DocumentNavigationToken,
    ) -> bool {
        let committed = self
            .page_slot
            .commit_pending_document_navigation_if_matches(token);
        if committed {
            self.network_agent
                .clear_fetch_pause_announced_request_id(&token.loader_id);
        }
        committed
    }

    pub(crate) fn clear_pending_document_navigation_if_loader_matches(
        &mut self,
        loader_id: &str,
    ) -> bool {
        self.network_agent
            .clear_fetch_pause_announced_request_id(loader_id);
        self.page_slot
            .clear_pending_document_navigation_if_loader_matches(loader_id)
    }

    pub(crate) fn clear_document_navigation_state(&mut self) {
        self.javascript_dialog_scope.retire();
        self.page_slot.clear_document_navigation_state();
    }

    /// Native navigations have already committed in the renderer. They never
    /// stage a CDP navigation or suspend the channel for a candidate renderer.
    #[cfg(feature = "molio")]
    pub(crate) fn adopt_viewport_document(
        &mut self,
        id: &str,
        loader: String,
        state: &moli_core::RendererPageNavigationState,
    ) -> Option<()> {
        if self.has_pending_document_navigation() {
            return None;
        }
        let page = self.page_slot.loaded_page_mut()?;
        let lifecycle = page.adopt_viewport_document(state)?;
        self.devtools_renderer_channel
            .attach_current(page.renderer_devtools_agent_token())
            .ok()?;
        page.bind_renderer_agent_attachment(self.devtools_renderer_channel.current()?.id());
        let token = self
            .page_slot
            .start_document_navigation(id.to_owned(), loader.clone());
        self.commit_pending_document_navigation_if_matches(&token);
        self.page_slot.bind_renderer_document_lifecycle(
            lifecycle,
            Some(token),
            id.to_owned(),
            loader,
        );
        Some(())
    }

    fn ensure_loaded_page_renderer_attachment(&mut self) {
        let Some(page) = self.page_slot.loaded_page_mut() else {
            return;
        };
        let agent_token = page.renderer_devtools_agent_token();
        let attachment = self
            .devtools_renderer_channel
            .attach_current(agent_token)
            .expect("a loaded page cannot be attached to a closed renderer channel");
        debug_assert!(attachment.is_none());
        let current = self
            .devtools_renderer_channel
            .current()
            .expect("a loaded page must have a renderer attachment");
        page.bind_renderer_agent_attachment(current.id());
    }

    fn transition_renderer_channel_for_page_absence(&mut self, reason: TargetPageAbsenceReason) {
        match reason {
            TargetPageAbsenceReason::TargetClosed => {
                let _ = self
                    .devtools_renderer_channel
                    .close(RendererAgentDetachReason::TargetClosed);
            }
            TargetPageAbsenceReason::TargetCrashed => {
                let _ = self
                    .devtools_renderer_channel
                    .close(RendererAgentDetachReason::TargetCrashed);
            }
            TargetPageAbsenceReason::NavigationFailed
            | TargetPageAbsenceReason::NoTarget
            | TargetPageAbsenceReason::InitialDocumentPageBuildPending
            | TargetPageAbsenceReason::InitialDocumentPageBuildInProgress => {
                let _ = self
                    .devtools_renderer_channel
                    .detach_current(RendererAgentDetachReason::ExplicitDetach);
            }
            #[cfg(test)]
            TargetPageAbsenceReason::TestFixture => {
                let _ = self
                    .devtools_renderer_channel
                    .detach_current(RendererAgentDetachReason::ExplicitDetach);
            }
        }
    }

    fn ensure_renderer_attachment_for_replacement(&mut self, page: Option<&mut Page>) {
        if self.devtools_renderer_channel.current().is_some() {
            return;
        }
        let Some(page) = page else {
            return;
        };
        let attachment = self
            .devtools_renderer_channel
            .attach_current(page.renderer_devtools_agent_token())
            .expect("a loaded page cannot be installed into a closed renderer channel");
        debug_assert!(attachment.is_none());
        let current = self
            .devtools_renderer_channel
            .current()
            .expect("a loaded page must have a renderer attachment");
        page.bind_renderer_agent_attachment(current.id());
    }

    pub(crate) fn active_worker_requests(&self) -> Vec<SubresourceNetworkRequestHandle> {
        self.network_agent.active_subresource_handles()
    }

    pub(crate) fn retire_worker_network_state(&mut self) {
        // Keep listeners and ID allocators on the version target across restarts.
        self.network_agent.rotate_document_for_replacement();
        self.clear_network_body_artifacts();
    }

    pub(crate) fn ingest_worker_network_output(
        &mut self,
        item: &ScriptNetworkOutputItem,
        allocator: &mut ConnectionNetworkRequestIdAllocator,
    ) -> PendingNetworkBacklogDeliverySnapshot {
        let mut delivery = self
            .network_agent
            .ingest_renderer_output_item_and_prepare_live_delivery(
                item, "", None, None, None, allocator,
            );
        self.network_agent
            .pending_network_backlog_delivery_snapshot_from_backlog(&mut delivery)
            .unwrap_or_default()
    }

    /// Appends one concrete renderer-produced network fact to the protocol
    /// queue for the exact committed Document that produced it.
    ///
    /// The accumulated `Page` report remains useful to CLI/diagnostic
    /// consumers, but it is no longer the discovery mechanism for live
    /// protocol output. A replacement Document must not inherit a late item
    /// merely because it occupies the same Page residence.
    pub(crate) fn ingest_renderer_network_output_item_and_prepare_live_delivery(
        &mut self,
        source_renderer_page: Option<RendererPageResidenceIdentity>,
        source_document: RendererDocumentLifecycleIdentity,
        item: &ScriptNetworkOutputItem,
        trigger_session_id: Option<&str>,
        primary_session_id: Option<&str>,
        preferred_request_id: Option<NetworkBacklogPreferredRequestId<'_>>,
        network_request_id_allocator: &mut ConnectionNetworkRequestIdAllocator,
    ) -> Option<PendingNetworkBacklogDeliverySnapshot> {
        let (current_renderer_page, binding) = match self.prepared_document_output.as_ref() {
            Some(output) => (Some(output.renderer_page), Some(&output.binding)),
            None => (
                self.page_slot
                    .loaded_page()
                    .map(RendererPageResidenceIdentity::from_page),
                self.page_slot.renderer_document_lifecycle_binding(),
            ),
        };
        if let Some(binding) = binding
            // document.open() advances the lifecycle epoch while retaining
            // the Page/Window's admitted requests and their captured identity.
            // Only Network facts can cross that same-Document epoch boundary;
            // owner actions still require their exact lifecycle identity.
            && binding.renderer_document_identity().frame == source_document.frame
            && binding.renderer_document_identity().document == source_document.document
            && source_document.epoch <= binding.renderer_document_identity().epoch
            && source_renderer_page.is_none_or(|page| Some(page) == current_renderer_page)
        {
            let loader_id = binding.loader_id.clone();
            self.log_output_queue
                .ingest_renderer_network_output_item(item);
            let mut delivery = self
                .network_agent
                .ingest_renderer_output_item_and_prepare_live_delivery(
                    item,
                    &loader_id,
                    trigger_session_id,
                    primary_session_id,
                    preferred_request_id,
                    network_request_id_allocator,
                );
            return Some(
                self.network_agent
                    .pending_network_backlog_delivery_snapshot_from_backlog(&mut delivery)
                    .unwrap_or_default(),
            );
        }

        let event_session_ids = self
            .network_agent
            .event_session_ids(trigger_session_id, primary_session_id);
        let retiring = self
            .retiring_renderer_document_outputs
            .iter_mut()
            .find(|entry| {
                let retired = entry.binding.renderer_document_identity();
                retired.frame == source_document.frame
                    && retired.document == source_document.document
                    && source_document.epoch <= retired.epoch
                    && source_renderer_page.is_none_or(|page| entry.renderer_page == page)
            })?;
        Some(
            retiring
                .network_agent
                .ingest_renderer_output_item_and_prepare_live_delivery(
                    item,
                    &retiring.binding.loader_id,
                    event_session_ids,
                    preferred_request_id,
                    network_request_id_allocator,
                ),
        )
    }

    pub(crate) fn renderer_subresources_are_idle(&self) -> bool {
        // The armed network-idle lifecycle binding belongs to the current
        // loader. A predecessor queue is retained only to deliver its final
        // protocol facts; detached keepalive work from that Document must not
        // hold the successor loader's network-idle milestone.
        self.network_agent.renderer_subresources_are_idle()
    }

    pub(crate) fn network_log_entries(&self) -> Option<&[TargetNetworkLogEntry]> {
        self.page_slot
            .has_loaded_page()
            .then(|| self.log_output_queue.network_entries())
    }
    #[cfg(test)]
    pub(crate) fn observable_output_queue_snapshot(
        &self,
    ) -> Option<crate::domains::observable_output::TargetRuntimeObservableQueueSnapshot> {
        self.page_slot
            .has_loaded_page()
            .then(|| self.observable_queue.snapshot())
    }

    pub(crate) fn observable_output_latest_source_tail(
        &self,
    ) -> Option<&TargetRuntimeObservableSourceOutput> {
        self.observable_queue
            .source_tail_for_identity(self.observable_source_identity()?)
    }

    pub(crate) fn observable_source_identity(&self) -> Option<ObservableSourceIdentity> {
        if let Some((_, binding)) = self.page_slot.prepared_document_output_binding() {
            return Some(ObservableSourceIdentity {
                attachment: binding.page_attachment_id,
                document: Some(binding.renderer_document_identity()),
            });
        }
        Some(ObservableSourceIdentity {
            attachment: self.page_attachment_id()?,
            document: self
                .committed_renderer_document_binding()
                .map(CommittedRendererDocumentBinding::renderer_document_identity),
        })
    }

    pub(crate) fn observable_output_cursor_end(&self) -> Option<(usize, usize)> {
        self.page_slot
            .has_loaded_page()
            .then(|| self.observable_queue.observable_output_cursor_end())
            .flatten()
    }

    #[cfg(test)]
    pub(crate) fn sync_observable_output_source_from_renderer_snapshot(
        &mut self,
        url: String,
        source: &RendererPageDiagnosticsSnapshot,
    ) -> Option<TargetRuntimeObservableSourceOutput> {
        let identity = self.observable_source_identity()?;
        self.observable_queue
            .sync_source_from_renderer_snapshot(url, identity, source)
    }

    #[cfg(test)]
    pub(crate) fn sync_observable_output_source_from_renderer_runtime_source(
        &mut self,
        url: String,
        source: &RendererRuntimeObservableSourceSummary,
    ) -> Option<TargetRuntimeObservableSourceOutput> {
        let identity = self.observable_source_identity()?;
        self.observable_queue
            .sync_source_from_renderer_runtime_source(url, identity, source)
    }

    pub(crate) fn append_renderer_runtime_console_message(
        &mut self,
        url: String,
        message: moli_core::page::RuntimeConsoleMessageSnapshot,
    ) -> Option<&TargetRuntimeObservableSourceOutput> {
        let identity = self.observable_source_identity()?;
        Some(
            self.observable_queue
                .append_renderer_console_message(url, identity, message),
        )
    }

    pub(crate) fn append_renderer_runtime_lifecycle_error(
        &mut self,
        url: String,
        text: String,
        execution_context_id: Option<i64>,
    ) -> Option<&TargetRuntimeObservableSourceOutput> {
        let identity = self.observable_source_identity()?;
        Some(self.observable_queue.append_renderer_lifecycle_error(
            url,
            identity,
            text,
            execution_context_id,
        ))
    }

    pub(crate) fn ingest_owner_page_observable_output_updates(&mut self) -> bool {
        let Some(page) = self.page_slot.loaded_page() else {
            self.observable_queue.reset_output_queue();
            return false;
        };
        self.observable_queue
            .ingest_page_report(page.script_execution());
        true
    }

    pub(crate) fn primary_network_events_enabled(&self) -> bool {
        self.network_agent.primary_events_enabled()
    }

    pub(crate) fn set_primary_network_events_enabled(&mut self, enabled: bool) {
        self.network_agent.set_primary_events_enabled(enabled);
        self.sync_network_subscription();
    }

    #[cfg(test)]
    pub(crate) fn enable_primary_network_events(&mut self) {
        self.network_agent.enable_primary_events();
        self.sync_network_subscription();
    }

    pub(crate) fn disable_primary_network_events(&mut self) {
        self.network_agent.disable_primary_events();
        self.sync_network_subscription();
    }

    pub(crate) fn bind_network_subscription(
        &mut self,
        subscription: moli_core::network::NetworkEventSubscription,
    ) {
        self.network_subscription = Some(subscription);
        self.sync_network_subscription();
    }

    pub(crate) fn post_data_limits(&self) -> &crate::domains::network::PostDataLimits {
        &self.network_agent.post_data_limits
    }

    pub(crate) fn set_post_data_limit(&mut self, session: Option<&str>, limit: Option<usize>) {
        self.network_agent.post_data_limits.set(session, limit);
    }

    pub(crate) fn set_response_body_limits(
        &mut self,
        session_id: Option<&str>,
        limits: moli_bounded_buffer::ByteLimits,
    ) {
        self.network_agent
            .set_response_body_limits(session_id, limits);
        self.sync_network_subscription();
    }

    pub(crate) fn set_network_collector_limit(&mut self, limit: usize) {
        self.network_collector_limit = limit;
        self.sync_network_subscription();
    }

    fn sync_network_subscription(&mut self) {
        let enabled = self.has_network_event_listeners();
        if let Some(subscription) = &self.network_subscription {
            if !enabled && subscription.enabled() {
                // A late completion from the old observation must not populate
                // the next subscriber's document certificate.
                self.document_certificate = Default::default();
            }
            let limits = self.network_agent.response_body_limits();
            let collector = if enabled {
                self.network_collector_limit
            } else {
                0
            };
            subscription.set_inspector_capture_limits(
                limits.max_total_bytes.max(collector),
                limits.max_entry_bytes.max(collector),
            );
            subscription.set_enabled(enabled);
        }
    }

    pub(crate) fn has_network_event_listeners(&self) -> bool {
        self.network_agent.has_event_listeners()
    }

    pub(crate) fn enable_attached_network_events(&mut self, session_id: &str) {
        self.network_agent.enable_attached_events(session_id);
        self.sync_network_subscription();
    }

    pub(crate) fn disable_attached_network_events(&mut self, session_id: &str) -> bool {
        let removed = self.network_agent.disable_attached_events(session_id);
        self.sync_network_subscription();
        removed
    }

    pub(crate) fn remove_attached_network_session(&mut self, session_id: &str) {
        self.network_agent.remove_attached_session(session_id);
        self.sync_network_subscription();
    }

    pub(crate) fn attached_network_events_enabled_for_session(&self, session_id: &str) -> bool {
        self.network_agent
            .attached_events_enabled_for_session(session_id)
    }

    pub(crate) fn network_event_session_ids(
        &self,
        trigger_session_id: Option<&str>,
        primary_session_id: Option<&str>,
    ) -> Vec<Option<String>> {
        self.network_agent
            .event_session_ids(trigger_session_id, primary_session_id)
    }

    pub(crate) fn pending_network_backlog_delivery_snapshot(
        &mut self,
        trigger_session_id: Option<&str>,
        primary_session_id: Option<&str>,
        preferred_request_id: Option<NetworkBacklogPreferredRequestId<'_>>,
        network_request_id_allocator: &mut ConnectionNetworkRequestIdAllocator,
    ) -> Option<PendingNetworkBacklogDeliverySnapshot> {
        self.network_agent
            .pending_network_backlog_delivery_snapshot(
                trigger_session_id,
                primary_session_id,
                preferred_request_id,
                network_request_id_allocator,
            )
    }

    pub(crate) fn pending_network_backlog_delivery_snapshot_from_backlog(
        &mut self,
        backlog: &mut TargetNetworkBacklogPreparedDelivery,
    ) -> Option<PendingNetworkBacklogDeliverySnapshot> {
        self.network_agent
            .pending_network_backlog_delivery_snapshot_from_backlog(backlog)
    }

    pub(crate) fn network_backlog_prepared_delivery(
        &mut self,
        trigger_session_id: Option<&str>,
        primary_session_id: Option<&str>,
        preferred_request_id: Option<NetworkBacklogPreferredRequestId<'_>>,
        network_request_id_allocator: &mut ConnectionNetworkRequestIdAllocator,
    ) -> TargetNetworkBacklogPreparedDelivery {
        self.network_agent.backlog_prepared_delivery(
            trigger_session_id,
            primary_session_id,
            preferred_request_id,
            network_request_id_allocator,
        )
    }

    pub(crate) fn initialize_network_session_observation_cursor_at_output_tail(
        &mut self,
        session_id: Option<&str>,
    ) {
        self.network_agent
            .initialize_session_observation_cursor_at_output_tail(session_id);
    }

    pub(crate) fn remove_network_session_observation_cursor(&mut self, session_id: Option<&str>) {
        self.network_agent
            .remove_session_observation_cursor(session_id);
    }

    pub(crate) fn request_id_allocator(&mut self) -> TargetNetworkRequestIdAllocator<'_> {
        TargetNetworkRequestIdAllocator { runtime_slot: self }
    }

    #[cfg(test)]
    pub(crate) fn record_captured_response_body(
        &mut self,
        request_id: String,
        response_body: String,
        session_ids: impl IntoIterator<Item = Option<String>>,
    ) {
        self.record_captured_response_body_source(
            request_id,
            CapturedBody::from_string(response_body),
            session_ids,
        );
    }

    #[cfg(test)]
    pub(crate) fn record_captured_response_body_source(
        &mut self,
        request_id: String,
        response_body: CapturedBody,
        session_ids: impl IntoIterator<Item = Option<String>>,
    ) {
        self.record_captured_response_body_source_with_collector_scope(
            request_id,
            response_body,
            session_ids,
            std::iter::empty::<String>(),
            false,
        );
    }

    pub(crate) fn record_captured_response_body_source_with_collector_scope(
        &mut self,
        request_id: String,
        response_body: CapturedBody,
        session_ids: impl IntoIterator<Item = Option<String>>,
        collector_ids: impl IntoIterator<Item = String>,
        collection_was_gated: bool,
    ) {
        self.network_agent.record_response(
            request_id,
            CapturedResponseBodyState::Ready(response_body),
            session_ids,
            collector_ids,
            collection_was_gated,
        );
    }

    pub(crate) fn record_captured_request_body_with_collector_scope(
        &mut self,
        request_id: String,
        request_body: bytes::Bytes,
        session_ids: impl IntoIterator<Item = Option<String>>,
        collector_ids: impl IntoIterator<Item = String>,
        collection_was_gated: bool,
    ) {
        self.network_agent
            .record_captured_request_body_with_collector_scope(
                request_id,
                request_body,
                session_ids,
                collector_ids,
                collection_was_gated,
            );
    }

    pub(crate) fn record_pending_response_body_with_collector_scope(
        &mut self,
        request_id: String,
        session_ids: impl IntoIterator<Item = Option<String>>,
        collector_ids: impl IntoIterator<Item = String>,
        collection_was_gated: bool,
    ) {
        self.network_agent.record_response(
            request_id,
            CapturedResponseBodyState::Pending,
            session_ids,
            collector_ids,
            collection_was_gated,
        );
    }

    pub(crate) fn record_failed_response_body_with_collector_scope(
        &mut self,
        request_id: String,
        error_text: String,
        session_ids: impl IntoIterator<Item = Option<String>>,
        collector_ids: impl IntoIterator<Item = String>,
        collection_was_gated: bool,
    ) {
        self.network_agent.record_response(
            request_id,
            CapturedResponseBodyState::Failed(error_text),
            session_ids,
            collector_ids,
            collection_was_gated,
        );
    }

    #[cfg(test)]
    pub(crate) fn record_pending_response_body(
        &mut self,
        request_id: String,
        session_ids: impl IntoIterator<Item = Option<String>>,
    ) {
        self.record_pending_response_body_with_collector_scope(request_id, session_ids, [], false);
    }

    pub(crate) fn charge_response_body_chunk(
        &mut self,
        request_id: &str,
        sessions: &[Option<String>],
        len: usize,
    ) {
        self.network_agent
            .charge_response_body_chunk(request_id, sessions, len);
    }

    pub(crate) fn response_body_for_session(
        &self,
        request_id: &str,
        session_id: Option<&str>,
    ) -> Option<&CapturedResponseBody> {
        self.network_agent
            .response_body_for_session(request_id, session_id)
    }

    #[cfg(test)]
    pub(crate) fn captured_response_body(&self, request_id: &str) -> Option<&CapturedResponseBody> {
        self.network_agent.captured_response_body(request_id)
    }

    pub(crate) fn captured_request_body(&self, request_id: &str) -> Option<&CapturedRequestBody> {
        self.network_agent.captured_request_body(request_id)
    }

    pub(crate) fn collected_network_data_artifacts(
        &self,
    ) -> Vec<crate::domains::network::CollectedNetworkDataArtifact> {
        self.network_agent.collected_network_data_artifacts()
    }

    pub(crate) fn clear_captured_response_bodies(&mut self) {
        self.network_agent.clear_captured_response_bodies();
    }

    pub(crate) fn clear_network_body_artifacts(&mut self) {
        self.network_agent.clear_body_artifacts();
    }

    pub(crate) fn allocate_io_stream_handle(&mut self) -> String {
        self.network_agent.allocate_io_stream_handle()
    }

    #[cfg(test)]
    pub(crate) fn insert_io_stream(&mut self, handle: String, bytes: Vec<u8>, offset: usize) {
        self.network_agent.insert_io_stream(handle, bytes, offset);
    }

    pub(crate) fn insert_io_stream_body_source(
        &mut self,
        handle: String,
        body: impl Into<crate::conn::ProtocolResponseBody>,
        offset: usize,
    ) {
        self.network_agent
            .insert_io_stream_body_source(handle, body, offset);
    }

    pub(crate) fn io_stream(&self, handle: &str) -> Option<crate::conn::IoStreamState> {
        self.network_agent.io_stream(handle)
    }

    #[cfg(test)]
    pub(crate) fn read_io_stream(
        &mut self,
        handle: &str,
        offset: Option<usize>,
        size: Option<usize>,
    ) -> Option<crate::domains::network::TargetIoStreamRead> {
        self.network_agent.read_io_stream(handle, offset, size)
    }

    pub(crate) fn close_io_stream(&mut self, handle: &str) -> bool {
        self.network_agent.close_io_stream(handle)
    }

    #[cfg(test)]
    pub(crate) fn mark_subresource_records_emitted(
        &mut self,
        session_id: Option<&str>,
        start_index: usize,
        record_count: usize,
    ) {
        self.network_agent
            .mark_subresource_records_emitted(session_id, start_index, record_count);
    }

    pub(crate) fn reset_subresource_cursor(&mut self) {
        self.network_agent.reset_subresource_cursor();
    }

    pub(crate) fn mark_network_backlog_delivery_snapshot_emitted(
        &mut self,
        snapshot: &PendingNetworkBacklogDeliverySnapshot,
    ) {
        self.network_agent
            .mark_network_backlog_delivery_snapshot_emitted(snapshot);
    }

    pub(crate) fn clear_websocket_request_ids(&mut self) {
        self.network_agent.clear_websocket_request_ids();
    }

    pub(crate) fn clear_websocket_artifacts(&mut self) {
        self.network_agent.clear_websocket_artifacts();
    }

    pub(crate) fn register_synthetic_websocket_request(
        &mut self,
        request_id: String,
        network_request_id: String,
        socket_id: u64,
    ) {
        self.network_agent.register_synthetic_websocket_request(
            request_id,
            network_request_id,
            socket_id,
        );
    }

    pub(crate) fn synthetic_websocket_socket_id_for_request(
        &self,
        request_id: &str,
    ) -> Option<u64> {
        self.network_agent
            .synthetic_websocket_socket_id_for_request(request_id)
    }

    pub(crate) fn reset_all_target_scoped_network_artifacts(&mut self) {
        self.network_agent.reset_all_target_scoped_artifacts();
    }

    #[cfg(test)]
    pub(crate) fn has_attached_network_events_for_session(&self, session_id: &str) -> bool {
        self.network_agent
            .has_attached_events_for_session(session_id)
    }

    #[cfg(test)]
    pub(crate) fn has_captured_response_body(&self, request_id: &str) -> bool {
        self.network_agent.has_captured_response_body(request_id)
    }

    #[cfg(test)]
    pub(crate) fn captured_response_bodies_empty(&self) -> bool {
        self.network_agent.captured_response_bodies_empty()
    }

    #[cfg(test)]
    pub(crate) fn set_next_network_request_sequence_for_test(&mut self, sequence: u64) {
        self.network_agent
            .set_next_network_request_sequence_for_test(sequence);
    }

    #[cfg(test)]
    pub(crate) fn next_network_request_sequence_for_test(&self) -> u64 {
        self.network_agent.next_network_request_sequence_for_test()
    }

    #[cfg(test)]
    pub(crate) fn io_streams_empty_for_test(&self) -> bool {
        self.network_agent.io_streams_empty()
    }

    #[cfg(test)]
    pub(crate) fn set_next_io_stream_sequence_for_test(&mut self, sequence: u64) {
        self.network_agent
            .set_next_io_stream_sequence_for_test(sequence);
    }

    #[cfg(test)]
    pub(crate) fn next_io_stream_sequence_for_test(&self) -> u64 {
        self.network_agent.next_io_stream_sequence_for_test()
    }

    #[cfg(test)]
    pub(crate) fn set_subresource_emitted_record_count_for_test(&mut self, count: usize) {
        self.network_agent
            .set_subresource_emitted_record_count_for_test(count);
    }

    #[cfg(test)]
    pub(crate) fn set_session_observation_cursor_at_counts_for_test(
        &mut self,
        session_id: Option<&str>,
        subresource_count: usize,
        websocket_count: usize,
    ) {
        self.network_agent
            .set_session_observation_cursor_at_counts_for_test(
                session_id,
                subresource_count,
                websocket_count,
            );
    }

    #[cfg(test)]
    pub(crate) fn emitted_subresource_record_count_for_session_for_test(
        &self,
        session_id: Option<&str>,
    ) -> usize {
        self.network_agent
            .emitted_subresource_record_count_for_session_for_test(session_id)
    }

    #[cfg(test)]
    pub(crate) fn emitted_websocket_event_count_for_session_for_test(
        &self,
        session_id: Option<&str>,
    ) -> usize {
        self.network_agent
            .emitted_websocket_event_count_for_session_for_test(session_id)
    }

    #[cfg(test)]
    pub(crate) fn network_artifacts_are_default_for_test(&self) -> bool {
        self.network_agent.artifacts_are_default_for_test()
            && self.request_counters == TargetNetworkRequestCounters::default()
    }

    #[cfg(test)]
    pub(crate) fn subresource_emitted_record_count_for_test(&self) -> usize {
        self.network_agent
            .subresource_emitted_record_count_for_test()
    }

    #[cfg(test)]
    pub(crate) fn set_network_request_counters_for_test(
        &mut self,
        next_fetch_request_id: u32,
        next_subresource_fetch_request_id: u32,
    ) {
        self.request_counters = TargetNetworkRequestCounters {
            next_fetch_request_id,
            next_subresource_fetch_request_id,
        };
    }

    #[cfg(test)]
    pub(crate) fn set_next_subresource_fetch_request_id_for_test(&mut self, id: u32) {
        self.request_counters.next_subresource_fetch_request_id = id;
    }

    #[cfg(test)]
    pub(crate) fn next_fetch_request_id_for_test(&self) -> u32 {
        self.request_counters.next_fetch_request_id
    }

    #[cfg(test)]
    pub(crate) fn next_subresource_fetch_request_id_for_test(&self) -> u32 {
        self.request_counters.next_subresource_fetch_request_id
    }
}

#[cfg(test)]
mod tests {
    use moli_core::{
        RendererOwnerLocalHostId,
        network::ResourceInterceptionEvent,
        page::{
            RendererDocumentToken, RendererFrameToken, RendererLifecycleEpoch,
            ScriptNetworkOutputItem, SubresourceNetworkRecord, SubresourceRequestInitiatorType,
            SubresourceRequestSnapshot, SubresourceResourceType, WebSocketFrameDirection,
            WebSocketFrameOpcode, WebSocketNetworkEvent,
        },
    };
    use moli_shared_worker::SharedWorkerInstanceId;
    use url::Url;

    use super::*;
    use crate::conn::{BrowserContext, CdpConnection, SharedWorkerTargetState};
    use crate::domains::target::prepare_worker_resource;

    #[test]
    fn network_capture_follows_primary_and_attached_listeners_until_the_last_detach() {
        let default_limit = if cfg!(target_os = "android") {
            5_000_000
        } else {
            20_000_000
        };
        let subscription = moli_core::network::NetworkEventSubscription::default();
        let mut slot = TargetRuntimeSlot::default();
        slot.enable_primary_network_events();
        slot.bind_network_subscription(subscription.clone());
        assert!(subscription.enabled());
        assert_eq!(subscription.response_body_limit(), default_limit);
        slot.set_response_body_limits(None, moli_bounded_buffer::ByteLimits::new(100, 8));
        assert_eq!(subscription.response_body_limit(), 8);
        slot.enable_attached_network_events("a");
        slot.enable_attached_network_events("b");
        slot.set_response_body_limits(Some("a"), moli_bounded_buffer::ByteLimits::new(100, 32));
        slot.set_response_body_limits(Some("b"), moli_bounded_buffer::ByteLimits::new(100, 16));
        assert_eq!(subscription.response_body_limit(), 32);
        slot.disable_primary_network_events();
        slot.disable_attached_network_events("a");
        assert!(subscription.enabled());
        assert_eq!(subscription.response_body_limit(), 16);
        slot.set_network_collector_limit(64);
        assert_eq!(subscription.response_body_limit(), 64);
        slot.set_network_collector_limit(0);
        assert_eq!(subscription.response_body_limit(), 16);
        slot.remove_attached_network_session("b");
        assert!(!subscription.enabled());
        assert_eq!(subscription.response_body_limit(), 0);
        slot.enable_primary_network_events();
        assert!(subscription.enabled());
        assert_eq!(subscription.response_body_limit(), default_limit);
        slot.disable_primary_network_events();
        assert!(!subscription.enabled());
    }

    #[test]
    fn worker_network_disable_reclaims_websocket_frames_with_another_listener() {
        const CONTEXT: &str = "BID-worker";
        const TARGET: &str = "TID-worker";
        const ACTIVE: &str = "SID-active";
        const DISABLED: &str = "SID-disabled";
        const SOCKET: u64 = 7;
        let script_url = Url::parse("https://example.test/worker.js").unwrap();
        let socket_url = Url::parse("wss://example.test/socket").unwrap();
        let mut target = SharedWorkerTargetState::new(
            RendererOwnerLocalHostId::new_for_testing(1),
            SharedWorkerInstanceId::from_u64(1),
            TARGET.to_owned(),
            None,
            script_url.to_string(),
            String::new(),
        );
        target.attach_session(ACTIVE.to_owned());
        target.attach_session(DISABLED.to_owned());
        let mut context = BrowserContext::new(CONTEXT.to_owned());
        context.insert_shared_worker_target(target);
        let mut conn = CdpConnection::default();
        conn.install_browser_context_fixture_for_test(context);
        assert!(conn.enable_network_listener_for_session_owner(Some(ACTIVE)));
        assert!(conn.enable_network_listener_for_session_owner(Some(DISABLED)));

        let publish = |conn: &mut CdpConnection, item| {
            let events = prepare_worker_resource(
                conn,
                crate::conn::CdpSessionRoute::SharedWorkerTarget {
                    browser_context_id: CONTEXT.to_owned(),
                    target_id: TARGET.to_owned(),
                },
                ResourceInterceptionEvent::Network(Box::new(item)),
                None,
            )
            .expect("Worker target stays live");
            events
                .into_iter()
                .filter_map(|event| event.into_wire_message())
                .collect::<Vec<_>>()
        };
        let handshake = SubresourceNetworkRecord::success(
            None,
            script_url.clone(),
            socket_url.clone(),
            "GET".to_owned(),
            Default::default(),
            None,
            SubresourceResourceType::WebSocket,
            None,
            Vec::new(),
            socket_url.clone(),
            101,
            Vec::new(),
            String::new(),
            Vec::new(),
        )
        .with_websocket_socket_id(SOCKET);
        let handshake_events = publish(
            &mut conn,
            ScriptNetworkOutputItem::SubresourceNetworkRecord(Box::new(handshake)),
        );
        assert_eq!(
            handshake_events
                .iter()
                .filter(|event| event["method"] == "Network.webSocketHandshakeResponseReceived")
                .count(),
            2
        );

        let frame = ScriptNetworkOutputItem::WebSocketNetworkEvent(WebSocketNetworkEvent::new(
            SOCKET,
            script_url,
            socket_url,
            WebSocketFrameDirection::Received,
            WebSocketFrameOpcode::Text,
            3,
        ));
        let first = publish(&mut conn, frame.clone());
        assert_eq!(first.len(), 2);
        assert_eq!(first[0]["sessionId"], ACTIVE);
        assert_eq!(first[1]["sessionId"], DISABLED);
        let request_id = first[0]["params"]["requestId"].clone();
        assert_eq!(first[1]["params"]["requestId"], request_id);

        assert!(conn.disable_network_listener_for_session_owner(Some(DISABLED)));
        for _ in 0..8 {
            let events = publish(&mut conn, frame.clone());
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["method"], "Network.webSocketFrameReceived");
            assert_eq!(events[0]["sessionId"], ACTIVE);
            assert_eq!(events[0]["params"]["requestId"], request_id);
        }
        let target = conn
            .shared_worker_target_for_session(Some(DISABLED))
            .expect("Network.disable keeps the session attached");
        assert!(!target.network_enabled(DISABLED));
        assert_eq!(
            target
                .resources
                .runtime_slot
                .network_agent
                .retained_delivery_output_count(),
            0
        );
    }

    #[test]
    fn successor_network_idle_ignores_retained_predecessor_delivery_state() {
        assert_predecessor_network_retirement(false);
        assert_predecessor_network_retirement(true);
    }

    fn assert_predecessor_network_retirement(keepalive: bool) {
        let page_id = moli_core::PageId::new_for_testing(41);
        let handle = SubresourceNetworkRequestHandle::new(7);
        let document_url = Url::parse("https://old.example/").expect("document URL should parse");
        let request_url =
            Url::parse("https://old.example/keepalive").expect("request URL should parse");
        let started = ScriptNetworkOutputItem::SubresourceRequestStarted(Box::new(
            SubresourceRequestSnapshot::new(
                handle,
                None,
                document_url,
                request_url,
                "POST".to_owned(),
                Vec::new().into(),
                None,
                SubresourceResourceType::Fetch,
                SubresourceRequestInitiatorType::Script,
                None,
            )
            .with_keepalive(keepalive),
        ));
        let mut predecessor_agent = TargetNetworkAgentState::default();
        predecessor_agent.ingest_renderer_output_item(&started, "LOADER-old");
        let retiring_agent = predecessor_agent.rotate_document_for_replacement();
        assert_eq!(
            retiring_agent
                .unterminated_document_bound_request_diagnostics()
                .len(),
            usize::from(!keepalive)
        );

        let mut slot = TargetRuntimeSlot::default();
        slot.retiring_renderer_document_outputs
            .push(RetiringRendererDocumentOutput {
                renderer_page: RendererPageResidenceIdentity::new(
                    moli_core::RendererOwnerLocalHostId::new_for_testing(3),
                    page_id,
                ),
                page_attachment_id: TargetPageAttachmentId::from_raw_for_test(1),
                binding: CommittedRendererDocumentBinding {
                    renderer_frame: RendererFrameToken { page_id },
                    renderer_document: RendererDocumentToken::new_for_testing(page_id, 1),
                    renderer_epoch: RendererLifecycleEpoch(1),
                    navigation: None,
                    frame_id: "FRAME-old".to_owned(),
                    loader_id: "LOADER-old".to_owned(),
                    page_attachment_id: TargetPageAttachmentId::from_raw_for_test(1),
                    document_open_replacement_epoch: None,
                },
                network_agent: retiring_agent,
                predecessor_output_drained: false,
            });

        assert!(
            slot.renderer_subresources_are_idle(),
            "predecessor delivery state must not hold the current loader's network-idle milestone"
        );
        slot.finish_retiring_document_output_projection();
        assert_eq!(slot.retiring_renderer_document_outputs.len(), 1);
        slot.observe_renderer_output_document_start(moli_core::RendererDocumentLifecycleIdentity {
            frame: RendererFrameToken { page_id },
            document: RendererDocumentToken::new_for_testing(page_id, 2),
            epoch: RendererLifecycleEpoch(2),
        });
        slot.finish_retiring_document_output_projection();
        assert_eq!(
            slot.retiring_renderer_document_outputs.len(),
            1,
            "even detached keepalive requests need their predecessor's request correlations"
        );
        let source = slot.retiring_renderer_document_outputs[0]
            .binding
            .renderer_document_identity();
        let terminal = ScriptNetworkOutputItem::SubresourceBodyFinished(Box::new(
            moli_core::page::SubresourceBodyFinished::failed(handle, "finished".to_owned()),
        ));
        assert!(
            slot.ingest_renderer_network_output_item_and_prepare_live_delivery(
                None,
                source,
                &terminal,
                None,
                None,
                None,
                &mut ConnectionNetworkRequestIdAllocator::default(),
            )
            .is_some()
        );
        slot.finish_retiring_document_output_projection();
        assert!(
            slot.retiring_renderer_document_outputs.is_empty(),
            "completed predecessor state must not accumulate on the stable Page stream"
        );
    }
}
