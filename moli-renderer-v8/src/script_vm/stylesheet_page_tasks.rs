use std::collections::HashSet;

use super::ScriptVm;
use crate::{
    document_runtime::StylesheetImportCompletionAuthority,
    frame_owner_model::DocumentLoadDelaySettlement,
    page_task_queue::{
        PageConnectedStyleEventTargetEffect, PageConnectedStyleLoadDelayEffect,
        PageStylesheetNetworkingTargetEffect, RendererPageConnectedStyleEventTask,
        RendererPageStylesheetCompletion, RendererPageStylesheetNetworkingTask,
        RendererPageStylesheetTaskOwner,
    },
    runtime::RendererDocumentToken,
    stylesheet_blocking::DocumentBlockingStylesheetSignature,
};

impl ScriptVm {
    pub(crate) fn apply_css_image_decode(
        &mut self,
        completion: crate::native_bridge::CssImageDecodeCompletion,
    ) -> bool {
        self._context_host
            .borrow_mut()
            .apply_css_image_decode(completion)
    }

    pub(crate) fn publish_ready_stylesheet_results(&mut self) {
        self.publish_ready_stylesheet_results_for_owner(None);
    }

    fn publish_ready_stylesheet_results_for_owner(
        &mut self,
        owner: Option<crate::frame_owner_model::FrameDocumentTaskOwner>,
    ) {
        let Some(mut publication) = self.document_runtime.take_ready_stylesheet_publication()
        else {
            return;
        };
        if self.current_main_world().is_none()
            && self
                .document_runtime
                .publish_stylesheet_preload_results_before_main_world(
                    &mut self._context_host.borrow_mut(),
                    &mut publication,
                    owner,
                )
        {
            return;
        }
        if let Err(error) =
            self.with_main_world_document_scope(|scope, host_ptr, document_runtime| {
                document_runtime.publish_stylesheet_results_in_current_scope(
                    scope,
                    host_ptr,
                    owner,
                    publication,
                );
                Ok(())
            })
        {
            self.record_runtime_warning(format_args!("stylesheet publication failed: {error}"));
        }
    }

    pub(crate) fn prepare_parser_stylesheet_gate(
        &mut self,
        signatures: &HashSet<DocumentBlockingStylesheetSignature>,
    ) -> bool {
        self.publish_ready_stylesheet_results();
        self.document_runtime
            .has_pending_parser_script_blocking_stylesheet_signatures(signatures)
    }

    /// Validate both the Page epoch and the Document that owns the stylesheet.
    ///
    /// PageVm and low-level typed-source fixtures share this authorization
    /// boundary. Tests therefore cannot accidentally apply a stale task by
    /// unpacking its transport envelope themselves.
    pub(crate) fn stylesheet_task_owner_is_current(
        &self,
        root_document: RendererDocumentToken,
        owner: RendererPageStylesheetTaskOwner,
    ) -> bool {
        let expected =
            crate::page_resource_completion::RendererPageResourceCompletionOwner::stylesheet(owner);
        self.current_page_resource_completion_owner_for_root(root_document, expected)
            == Some(expected)
    }

    pub(crate) fn apply_page_stylesheet_networking_task(
        &mut self,
        root_document: RendererDocumentToken,
        mut task: RendererPageStylesheetNetworkingTask,
    ) -> PageStylesheetNetworkingTargetEffect {
        let owner = task.owner();
        let current = self.stylesheet_task_owner_is_current(root_document, owner);
        let parser_was_blocked = current
            && self
                ._context_host
                .borrow()
                .stylesheet_blocks_parser(owner.document_owner());
        let import_authority = if current {
            self._context_host
                .borrow_mut()
                .queue_stylesheet_fetch_csp_violations(
                    owner.document_owner(),
                    task.take_csp_violations(),
                );
            StylesheetImportCompletionAuthority::CurrentDocument
        } else {
            StylesheetImportCompletionAuthority::HistoricalOnly
        };
        match task.into_completion() {
            RendererPageStylesheetCompletion::Blocking(completion) => self
                .document_runtime
                .apply_blocking_stylesheet_completion(completion),
            RendererPageStylesheetCompletion::ReusedLink(load) => {
                if current {
                    self.document_runtime
                        .apply_reused_stylesheet_link_completion(load);
                }
            }
            RendererPageStylesheetCompletion::Connected(completion) => self
                .document_runtime
                .apply_connected_style_load_completion(completion),
            RendererPageStylesheetCompletion::LinkedImport(completion) => self
                .document_runtime
                .apply_linked_stylesheet_import_graph_completion(completion, import_authority),
            RendererPageStylesheetCompletion::LiveImport(completion) => self
                .document_runtime
                .apply_live_stylesheet_import_load_completion(completion, import_authority),
        }
        self.publish_ready_stylesheet_results_for_owner(Some(owner.document_owner()));
        if current {
            if parser_was_blocked {
                self._context_host
                    .borrow_mut()
                    .stylesheet_blockers_changed(owner.document_owner(), true);
            }
            PageStylesheetNetworkingTargetEffect::AppliedToCurrentOwner
        } else {
            PageStylesheetNetworkingTargetEffect::RecordedForStaleOwner
        }
    }

    /// Apply the synchronous body of one selected connected style/link event.
    ///
    /// Dispatch and exact load-delay settlement belong to the DOM event task
    /// itself. The selected Page-task dispatcher owns the later agent
    /// checkpoint, child synchronization, and runtime follow-up.
    pub(crate) fn apply_page_connected_style_event_task_body(
        &mut self,
        root_document: RendererDocumentToken,
        task: RendererPageConnectedStyleEventTask,
    ) -> PageConnectedStyleEventTargetEffect {
        let owner = task.owner();
        if !self.stylesheet_task_owner_is_current(root_document, owner) {
            tracing::debug!(
                ?owner,
                "discarded stale exact-Document connected style event task"
            );
            return PageConnectedStyleEventTargetEffect::DiscardedStaleOwner;
        }
        let ready = task.into_ready();
        let binding = ready.load_event_binding();
        let parser_was_blocked = self
            ._context_host
            .borrow()
            .stylesheet_blocks_parser(owner.document_owner());
        let dispatched = self.dispatch_connected_style_load(ready);
        let load_delay_effect = self.settle_connected_style_load(binding);
        self._context_host
            .borrow_mut()
            .stylesheet_blockers_changed(owner.document_owner(), parser_was_blocked);
        if dispatched {
            PageConnectedStyleEventTargetEffect::DispatchedToCurrentOwner { load_delay_effect }
        } else {
            PageConnectedStyleEventTargetEffect::CurrentOwnerHadNoEvent { load_delay_effect }
        }
    }

    pub(crate) fn settle_connected_style_load(
        &mut self,
        binding: Option<crate::frame_owner_model::DocumentStyleLoadEventBinding>,
    ) -> PageConnectedStyleLoadDelayEffect {
        let Some(binding) = binding else {
            return PageConnectedStyleLoadDelayEffect::NoBindingRequired;
        };
        if !self
            ._context_host
            .borrow()
            .style_load_event_is_current(binding)
        {
            tracing::debug!(
                owner = ?binding.owner(),
                element = ?binding.element(),
                load_delay_token = ?binding.load_delay_token(),
                "left a connected style load binding with its retired Document"
            );
            return PageConnectedStyleLoadDelayEffect::ExactBindingRetiredWithDocument;
        }
        let settled = self
            ._context_host
            .borrow_mut()
            .settle_style_load_event(binding);
        assert!(
            settled.settled(),
            "a current connected style event must settle its exact load-delay binding"
        );
        tracing::debug!(
            owner = ?binding.owner(),
            element = ?binding.element(),
            load_delay_token = ?binding.load_delay_token(),
            ?settled,
            "settled connected style load inside selected event body"
        );
        match settled {
            DocumentLoadDelaySettlement::NoDelayRequired => {
                PageConnectedStyleLoadDelayEffect::NoBindingRequired
            }
            DocumentLoadDelaySettlement::Released => {
                PageConnectedStyleLoadDelayEffect::ReleasedExactBinding
            }
            DocumentLoadDelaySettlement::Invalidated => {
                PageConnectedStyleLoadDelayEffect::InvalidatedExactBinding
            }
            DocumentLoadDelaySettlement::NotOwned => unreachable!("settlement checked above"),
        }
    }
}
