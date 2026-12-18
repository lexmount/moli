use super::*;
use crate::document_script_scheduler::ParseTimeDocumentScriptEvent;

pub(super) const IMAGE_DOCUMENT_SHELL: &str =
    r#"<!doctype html><meta name=viewport content="width=device-width"><body><img>"#;

pub(super) struct ImageDocument {
    pub(super) mime: String,
    pub(super) bytes: Vec<u8>,
    #[cfg(feature = "molio")]
    pub(super) download_headers: Vec<(String, Vec<u8>)>,
}

pub(super) struct ParseTimeDriverState {
    pub(super) final_url: Url,
    pub(super) document_character_set: String,
    pub(super) parser_session: DocumentParserSession,
    pub(super) scheduler: DocumentScriptScheduler,
    pub(super) buffered_document_preloads: Box<BufferedDocumentPreloadState>,
    pub(super) service_worker_preload_context: Option<ServiceWorkerScriptPreloadContext>,
    pub(super) input_closed: bool,
    pub(super) is_text_document: bool,
    pub(super) image_document: Option<Box<ImageDocument>>,
}

impl ParseTimeDriverState {
    #[cfg(test)]
    pub(super) fn new_with_scripting_enabled_for_test(final_url: Url) -> Self {
        Self::new_with_scripting_enabled(final_url, true)
    }

    fn with_parser(final_url: Url, parser_session: DocumentParserSession) -> Self {
        Self {
            parser_session,
            final_url,
            document_character_set: "UTF-8".to_owned(),
            scheduler: DocumentScriptScheduler::new(),
            buffered_document_preloads: Box::default(),
            service_worker_preload_context: None,
            input_closed: false,
            is_text_document: false,
            image_document: None,
        }
    }

    pub(super) fn new_with_scripting_enabled(final_url: Url, scripting_enabled: bool) -> Self {
        let parser =
            DocumentParserSession::start_main_document(final_url.clone(), scripting_enabled);
        Self::with_parser(final_url, parser)
    }

    pub(super) fn new_text(final_url: Url, mime: &str) -> Self {
        let parser = DocumentParserSession::start_main_text_document(final_url.clone(), mime);
        let mut state = Self::with_parser(final_url, parser);
        state.is_text_document = true;
        state
    }

    pub(super) fn new_image(final_url: Url, image: ImageDocument) -> Self {
        let mut state = Self::new_with_scripting_enabled(final_url, false);
        // Only the browser-owned shell enters the parser. The navigation body
        // is consumed once by the image loader, without a speculative fetch.
        state
            .parser_session
            .queue_arrived_chunk(IMAGE_DOCUMENT_SHELL.to_owned());
        state.image_document = Some(Box::new(image));
        state
    }

    pub(super) fn new_xml(
        final_url: Url,
        document_content_type: String,
        document_character_set: &str,
        source: String,
        loader: &ResourceRequestClient,
        env: &PageVmEnvConfig,
        runtime_hooks: &PageVmRuntimeHooks,
    ) -> Self {
        let parser = DocumentParserSession::start_main_xml_document(final_url.clone());
        let mut state = Self::with_parser(final_url, parser);
        state.document_character_set = document_character_set.to_owned();
        state
            .buffered_document_preloads
            .set_document_character_set(document_character_set);
        state
            .parser_session
            .set_xml_document_content_type(document_content_type);
        let service_worker_preload_context = state.bind_preload_runtime(env, runtime_hooks);
        state
            .buffered_document_preloads
            .append_to_main_document_scan_with_service_worker_context(
                &state.final_url,
                &source,
                loader,
                service_worker_preload_context.as_ref(),
            );
        state.parser_session.queue_arrived_chunk(source);
        state.parser_session.declare_eof();
        state
    }

    pub(super) fn bind_preload_runtime(
        &mut self,
        env: &PageVmEnvConfig,
        runtime_hooks: &PageVmRuntimeHooks,
    ) -> Option<ServiceWorkerScriptPreloadContext> {
        self.buffered_document_preloads
            .set_script_fetch_requires_owner_admission(script_preloads_require_owner_admission(
                env,
            ));
        self.buffered_document_preloads
            .set_response_csp_requires_parser_admission(
                !env.document_policy_container
                    .response_content_security_policies
                    .is_empty(),
            );
        self.buffered_document_preloads.bind_resource_runtime(
            runtime_hooks.owner_wake(),
            runtime_hooks.resource_task_runner(),
        );
        let service_worker_preload_context =
            env.reserved_service_worker_client_id.map(|client_id| {
                ServiceWorkerScriptPreloadContext::new(
                    runtime_hooks.browser_context_runtime.clone(),
                    client_id,
                    self.final_url.clone(),
                    runtime_hooks.owner_wake(),
                )
            });
        self.service_worker_preload_context = service_worker_preload_context.clone();
        service_worker_preload_context
    }

    pub(super) fn close_input(&mut self) {
        if self.input_closed {
            return;
        }
        self.parser_session.request_finish();
        self.input_closed = true;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ParseTimeOwner {
    Parser,
    Document,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PendingParsingBlockingWait {
    None,
    LegacyDocumentProcessing,
    PageTaskBlockingStylesheet,
    PageNetworkingDocumentWriteExternalScript,
}

impl PendingParsingBlockingWait {
    pub(super) const fn is_pending(self) -> bool {
        !matches!(self, Self::None)
    }

    pub(super) const fn waits_for_legacy_document_processing(self) -> bool {
        matches!(self, Self::LegacyDocumentProcessing)
    }

    pub(super) const fn waits_for_page_task(self) -> bool {
        matches!(
            self,
            Self::PageTaskBlockingStylesheet | Self::PageNetworkingDocumentWriteExternalScript
        )
    }
}

pub(in crate::runtime) struct ConcurrentParseTimeRuntime {
    #[cfg(feature = "molio")]
    pub(super) viewport_source: Option<String>,
    pub(super) loader: ResourceRequestClient,
    pub(super) stage: PageVmInitStage,
    pub(super) state: ParseTimeDriverState,
    pub(super) page_vm: PageVm,
    pub(super) parser_document_owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    pub(super) owner: ParseTimeOwner,
    pub(super) parser_step_ready: bool,
    pub(super) pending_parsing_blocking_wait: PendingParsingBlockingWait,
}

impl ConcurrentParseTimeRuntime {
    pub(in crate::runtime) fn publish_processing_main_document_phase(&self) {
        self.page_vm.runtime_hooks.set_page_creation_phase(
            crate::runtime::RendererPageCreationPhase::ProcessingMainDocument,
        );
    }

    pub(in crate::runtime) fn publish_pending_page_creation_phase(&self) {
        let phase = match self.pending_parsing_blocking_wait {
            PendingParsingBlockingWait::PageTaskBlockingStylesheet => {
                crate::runtime::RendererPageCreationPhase::WaitingForParserBlockingStylesheet
            }
            PendingParsingBlockingWait::LegacyDocumentProcessing
            | PendingParsingBlockingWait::PageNetworkingDocumentWriteExternalScript => {
                crate::runtime::RendererPageCreationPhase::WaitingForParserBlockingScript
            }
            PendingParsingBlockingWait::None
                if self.has_unready_pending_parser_blocking_source_load() =>
            {
                crate::runtime::RendererPageCreationPhase::WaitingForParserBlockingScript
            }
            PendingParsingBlockingWait::None if !self.state.input_closed => {
                crate::runtime::RendererPageCreationPhase::StreamingMainBody
            }
            PendingParsingBlockingWait::None => {
                crate::runtime::RendererPageCreationPhase::ProcessingMainDocument
            }
        };
        self.page_vm.runtime_hooks.set_page_creation_phase(phase);
    }

    pub(super) fn publish_target_lifecycle_phase(&self) {
        let phase = match self.stage {
            PageVmInitStage::DomContentLoaded => {
                crate::runtime::RendererPageCreationPhase::WaitingForDomContentLoaded
            }
            PageVmInitStage::Load => crate::runtime::RendererPageCreationPhase::WaitingForLoad,
        };
        self.page_vm.runtime_hooks.set_page_creation_phase(phase);
    }

    pub(in crate::runtime) fn page_vm(&self) -> &PageVm {
        &self.page_vm
    }

    pub(in crate::runtime) fn page_vm_mut(&mut self) -> &mut PageVm {
        &mut self.page_vm
    }

    pub(super) fn retire_main_parser_continuation(
        &mut self,
    ) -> (
        Vec<ParseTimeDocumentScriptEvent>,
        Vec<PostParsePageOwnedWork>,
    ) {
        let document = &mut self.page_vm.vm_mut().document_runtime;
        document.deactivate_main_parser_continuation();
        // The Document outlives this driver on main-resource failure and
        // navigation. Retire its pending script with the execution owner.
        // A replacement document.write parser owns its own insertion work.
        let _ = document.take_pending_main_parser_script();
        (
            self.page_vm
                .page_task_queue
                .take_parse_time_document_script_events(),
            self.page_vm
                .page_task_queue
                .take_parse_time_lifecycle_work(),
        )
    }

    /// Stop a committed parser after its main-resource body reaches a failed
    /// terminal while retaining the partial Document as the active Page.
    ///
    /// Blink's `DocumentLoader::LoadFailed` stops parsing and reports a failed
    /// navigation; it does not destroy the committed LocalFrame. Mirror that
    /// ownership transition here: parser-only state is discarded, while the
    /// PageVm and its observable DOM remain resident for automation and a
    /// subsequent navigation.
    pub(super) fn into_main_resource_load_failed_page_vm(mut self) -> PageVm {
        self.state
            .parser_session
            .stop(ParserStopReason::MainResourceLoadFailure);
        drop(self.retire_main_parser_continuation());
        let _ = self.page_vm.document_lifecycle.request_termination(
            self.page_vm.document_lifecycle.identity(),
            RendererDocumentTerminationReason::MainResourceLoadFailed,
        );
        self.page_vm
    }

    /// Leave phase one after script requested a top-level navigation.
    ///
    /// The current `PageVm` stays live while the navigation is fetched, but
    /// the phase-one driver is consumed by this transition. Retire its parser
    /// continuation before returning the Page so an already-queued Networking
    /// task cannot grant an admission to a driver that no longer exists.
    pub(super) fn into_navigation_triggered_page_vm(mut self) -> PageVm {
        drop(self.retire_main_parser_continuation());
        self.page_vm
    }

    pub(super) fn new_parser_owner(
        loader: ResourceRequestClient,
        stage: PageVmInitStage,
        state: ParseTimeDriverState,
        mut page_vm: PageVm,
    ) -> Self {
        page_vm.set_target_stage(stage);
        page_vm
            .vm_mut()
            .document_runtime
            .bind_main_document_script_preload_store(
                state
                    .buffered_document_preloads
                    .document_script_preload_store(),
            );
        let parser_document_owner = page_vm
            .vm()
            .current_main_document_task_owner()
            .expect("phase-one parser runtime requires an installed main document owner");
        page_vm
            .vm_mut()
            .document_runtime
            .activate_main_parser_continuation(parser_document_owner);
        Self {
            #[cfg(feature = "molio")]
            viewport_source: page_vm
                .devtools
                .viewport_document_source
                .as_ref()
                .map(|_| String::new()),
            loader,
            stage,
            state,
            page_vm,
            parser_document_owner,
            owner: ParseTimeOwner::Parser,
            parser_step_ready: false,
            pending_parsing_blocking_wait: PendingParsingBlockingWait::None,
        }
    }

    pub(super) fn has_pending_parser_blocking_source_load(&self) -> bool {
        self.pending_parser_blocking_source_load().is_some()
    }

    /// Consume the permission granted by one selected Networking continuation.
    ///
    /// The task never carries parser state. It merely lets this sole runtime
    /// re-enter the parser after the producer has committed input/resource
    /// state in its authoritative store.
    pub(super) fn admit_selected_main_parser_continuation(&mut self) -> bool {
        if !self
            .page_vm
            .vm_mut()
            .document_runtime
            .take_main_parser_continuation_admission()
        {
            return false;
        }
        let _ = self
            .state
            .parser_session
            .admit_delayed_finish_continuation();
        self.owner = ParseTimeOwner::Parser;
        self.parser_step_ready = true;
        self.pending_parsing_blocking_wait = PendingParsingBlockingWait::None;
        true
    }

    pub(super) fn pending_parser_blocking_source_load(
        &self,
    ) -> Option<crate::planning::SharedScriptSourceLoad> {
        self.page_vm
            .vm()
            .document_runtime
            .pending_main_parser_script()
            .and_then(|script| script.context().source_load.as_ref())
            .map(|source| source.shared_load())
    }

    pub(super) fn has_unready_pending_parser_blocking_source_load(&self) -> bool {
        self.pending_parser_blocking_source_load()
            .is_some_and(|load| load.try_outcome().is_none())
    }

    pub(super) async fn run_one_page_creation_event_loop_turn(
        &mut self,
    ) -> Result<PageTaskTurnResult> {
        let ConcurrentParseTimeRuntime { state, page_vm, .. } = self;
        let mut context = DocumentTurnContext {
            scheduler: &mut state.scheduler,
            parser_session: &state.parser_session,
        };
        context.run_parse_time_turn(page_vm).await
    }

    pub(in crate::runtime) fn owner_wake_token(&self) -> Option<crate::runtime::RendererPageToken> {
        self.page_vm
            .runtime_hooks
            .owner_wake()
            .map(|owner_wake| owner_wake.token())
    }
}
