use anyhow::Result;

use crate::{
    module_script_continuation::MainParserDeferredClassicSourceLoadCompletion,
    page_resource_completion::{
        PageResourceCompletionOutputEffect, PageResourceCompletionTurnAction,
        RendererPageResourceCompletionOwner,
    },
    parser_script::main_document::{MainParserBlockingSource, MainParserBlockingSourceCompletion},
    planning::SharedScriptSourceLoad,
    runtime::RendererOwnerResourceActivitySource,
    types::DocumentWriteExternalScriptLoadCompletion,
};

use super::super::PageVm;

/// Proof that the Page lane executor matched one `document.write()` fetch
/// terminal against its complete current root/main-Document/load target.
pub(crate) struct AuthorizedCurrentDocumentWriteExternalScriptLoadCompletion(
    DocumentWriteExternalScriptLoadCompletion,
);

impl AuthorizedCurrentDocumentWriteExternalScriptLoadCompletion {
    fn new(completion: DocumentWriteExternalScriptLoadCompletion) -> Self {
        Self(completion)
    }

    pub(crate) fn into_completion(self) -> DocumentWriteExternalScriptLoadCompletion {
        self.0
    }
}

impl PageVm {
    pub(super) fn apply_document_write_external_script_terminal(
        &mut self,
        source: RendererOwnerResourceActivitySource,
        owner: RendererPageResourceCompletionOwner,
        completion: DocumentWriteExternalScriptLoadCompletion,
    ) -> Result<PageResourceCompletionTurnAction> {
        let current_owner = self.current_page_resource_completion_owner(owner);
        if current_owner != Some(owner) {
            return Ok(PageResourceCompletionTurnAction::discarded_stale(
                source,
                owner,
                current_owner,
                PageResourceCompletionOutputEffect::None,
            ));
        }

        if let Some(network_result) = completion.network_result() {
            self.vm_mut().record_script_resource_timing(
                completion.network_attribution().document_url().clone(),
                completion.network_attribution().request_url().clone(),
                network_result.as_ref(),
            );
        }
        let application = self
            .vm_mut()
            .apply_current_document_write_external_script_load_completion(
                AuthorizedCurrentDocumentWriteExternalScriptLoadCompletion::new(completion),
            )?;
        let action = match application {
            crate::document_runtime::DocumentWriteExternalScriptLoadApplication::Applied => {
                PageResourceCompletionTurnAction::applied_after_page_code(
                    source,
                    owner,
                    PageResourceCompletionOutputEffect::CaptureRequired,
                )
            }
            crate::document_runtime::DocumentWriteExternalScriptLoadApplication::SupersededDuringApplication => {
                PageResourceCompletionTurnAction::superseded_after_page_code(
                    source,
                    owner,
                    self.current_page_resource_completion_owner(owner),
                    PageResourceCompletionOutputEffect::CaptureRequired,
                )
            }
            crate::document_runtime::DocumentWriteExternalScriptLoadApplication::RejectedStaleTarget => {
                PageResourceCompletionTurnAction::current_owner_without_payload(
                    source,
                    owner,
                    PageResourceCompletionOutputEffect::CaptureRequired,
                )
            }
        };
        Ok(action)
    }

    /// Bind after speculative Network output has been adopted. Even a load
    /// that already finished must take its own place in the Networking FIFO.
    pub(in crate::runtime) fn observe_main_parser_blocking_source(
        &self,
        load: &SharedScriptSourceLoad,
    ) -> MainParserBlockingSource {
        let vm = self.vm();
        let owner = vm
            .current_main_document_task_owner()
            .expect("parser Document");
        let sender = vm.resource_completion_sender();
        let (source, complete) = MainParserBlockingSource::pending(owner);
        load.on_complete(move |outcome| {
            let _ = sender.send_main_parser_blocking_source(complete(outcome.clone()));
        });
        source
    }

    pub(super) fn apply_main_parser_blocking_source_terminal(
        &mut self,
        source: RendererOwnerResourceActivitySource,
        owner: RendererPageResourceCompletionOwner,
        completion: MainParserBlockingSourceCompletion,
    ) -> PageResourceCompletionTurnAction {
        let current_owner = self.current_page_resource_completion_owner(owner);
        if current_owner != Some(owner) {
            return PageResourceCompletionTurnAction::discarded_stale(
                source,
                owner,
                current_owner,
                PageResourceCompletionOutputEffect::None,
            );
        }

        let Some(delivered) = completion.deliver() else {
            return PageResourceCompletionTurnAction::current_owner_without_payload(
                source,
                owner,
                PageResourceCompletionOutputEffect::None,
            );
        };
        // A preload may finish before it has a consumer. Only the exact
        // current blocker earns a parser turn, with no second wake to merge.
        let document = &mut self.vm_mut().document_runtime;
        if document
            .pending_main_parser_script()
            .and_then(|script| script.context().source_load.as_ref())
            .is_some_and(|pending| pending.source().same_resource(&delivered))
            && let Some(producer) = document.main_parser_continuation_producer()
        {
            document.admit_selected_main_parser_continuation(producer.owner());
        }
        PageResourceCompletionTurnAction::applied(
            source,
            owner,
            PageResourceCompletionOutputEffect::None,
        )
    }

    pub(super) fn apply_main_parser_deferred_classic_source_terminal(
        &mut self,
        source: RendererOwnerResourceActivitySource,
        owner: RendererPageResourceCompletionOwner,
        completion: MainParserDeferredClassicSourceLoadCompletion,
    ) -> Result<PageResourceCompletionTurnAction> {
        let current_owner = self.current_page_resource_completion_owner(owner);
        if current_owner != Some(owner) {
            return Ok(PageResourceCompletionTurnAction::discarded_stale(
                source,
                owner,
                current_owner,
                PageResourceCompletionOutputEffect::None,
            ));
        }

        // Resource loads publish their Network terminal before
        // entering the parser queue; this turn only delivers the source.
        self.vm_mut()
            .complete_main_parser_deferred_classic_source_load(completion);
        Ok(PageResourceCompletionTurnAction::applied(
            source,
            owner,
            PageResourceCompletionOutputEffect::CaptureRequired,
        ))
    }
}
