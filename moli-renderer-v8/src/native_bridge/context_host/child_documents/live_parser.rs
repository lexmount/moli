use super::super::{ChildParserClassicScriptCandidate, PageScriptHost};
use crate::{
    StylesheetBlockingReadView, StylesheetElementRead,
    content_security_policy::ContentSecurityPolicyScriptElementRequest,
    custom_elements,
    document_runtime::DomHandle,
    document_script_scheduler::FrameDocumentClassicScriptSchedulerWork,
    dom::native::{
        Attribute, DocumentReadyState, DomMutationEffects, DomStylesheetOwnerChange, Node,
    },
    frame_owner_model::{
        DocumentId, FrameClassicDocumentScriptExecutionStart,
        FrameDocumentClassicCompletionFinishAction, FrameDocumentClassicParserResumeApplication,
        FrameDocumentClassicParserResumeSkipReason, FrameDocumentInteractiveLifecycleAction,
        FrameDocumentOwner, FrameDocumentTaskOwner, FrameScriptJob, FrameScriptSource,
        LocalWindowId,
    },
    live_document_parser::{
        DocumentParserCloseDisposition, DocumentParserLifetime, DocumentParserRunState,
        DocumentParserSession, LiveDocumentParserOwner, LiveDocumentParserStepOutcome,
        ParserStopReason, ParserSuspensionCause,
    },
    modulepreload::{
        invalid_modulepreload_as_value, invalid_modulepreload_as_warning,
        modulepreload_fetch_candidate, modulepreload_href, resolve_parser_network_resource_url,
    },
    parser::{
        ParserDomMutation, ParserDomMutationConsumer, ParserDomReadConsumer,
        ParserElementCreationConsumer, ParserElementCreationRequest, ParserMutationEffectConsumer,
        ParserPlanningReadView, ParserScriptHandoff, ParserScriptRead, PreparedImportMapSource,
    },
    parser_mutation_effects::{ParserMutationEffectsOwner, apply_parser_mutation_effects},
    planning::ScriptSource,
    types::{ScriptKind, ScriptSourceKind},
};
use html5ever::tree_builder::QuirksMode;
use url::Url;

pub(in crate::native_bridge::context_host) struct ChildLiveDocumentParserStartResult {
    pub(crate) initial_classic_ready_work: Option<FrameDocumentClassicScriptSchedulerWork>,
    pub(crate) parser_stop_action: Option<FrameDocumentInteractiveLifecycleAction>,
}

impl ChildLiveDocumentParserStartResult {
    fn parser_stopped(action: Option<FrameDocumentInteractiveLifecycleAction>) -> Self {
        Self {
            initial_classic_ready_work: None,
            parser_stop_action: action,
        }
    }

    fn parser_blocked(work: Option<FrameDocumentClassicScriptSchedulerWork>) -> Self {
        Self {
            initial_classic_ready_work: work,
            parser_stop_action: None,
        }
    }
}

struct ChildFrameLiveParserOwner<'a, 'scope, 'pin> {
    host: &'a mut PageScriptHost,
    scope: &'a mut v8::PinScope<'scope, 'pin>,
    child_document_handle: DomHandle,
    document_owner: Option<FrameDocumentOwner>,
    parser_control: Option<crate::live_document_parser::DocumentParserSessionControlHandle>,
    mutation_effects: ChildParserMutationEffects,
}

struct ChildParserMutationEffects {
    document_handle: DomHandle,
    reaction_queue_active: bool,
}

impl ParserMutationEffectsOwner for ChildParserMutationEffects {
    type Prepared = Vec<DomStylesheetOwnerChange>;

    fn prepare_parser_mutation_effects(&mut self, effects: &DomMutationEffects) -> Self::Prepared {
        effects.stylesheet_owners().changes().to_vec()
    }

    fn ensure_parser_reaction_queue(&mut self, host_ptr: *mut PageScriptHost) {
        if !self.reaction_queue_active {
            custom_elements::push_parser_custom_element_reaction_queue(host_ptr);
            self.reaction_queue_active = true;
        }
    }

    fn finish_parser_mutation_effects(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        prepared: Self::Prepared,
    ) {
        unsafe { &mut *host_ptr }.sync_child_browsing_context_subtree(scope, self.document_handle);
        crate::native_bridge::document::apply_stylesheet_owner_css_projections(
            scope,
            unsafe { &*host_ptr },
            &prepared,
        );
    }
}

impl<'a, 'scope, 'pin> ChildFrameLiveParserOwner<'a, 'scope, 'pin> {
    fn new(
        host: &'a mut PageScriptHost,
        scope: &'a mut v8::PinScope<'scope, 'pin>,
        child_document_handle: DomHandle,
    ) -> Self {
        let document_owner = host
            .child_browsing_context_host_for_document_handle(child_document_handle)
            .and_then(|child| host.frame_owner_store.current_child_document_owner(child));
        let parser_control = document_owner
            .and_then(|owner| host.child_document_parsers.insertion_handle(owner))
            .map(|insertion| insertion.control_handle());
        Self {
            host,
            scope,
            child_document_handle,
            document_owner,
            parser_control,
            mutation_effects: ChildParserMutationEffects {
                document_handle: child_document_handle,
                reaction_queue_active: false,
            },
        }
    }

    fn targets_current_document(&self) -> bool {
        self.host
            .child_browsing_context_host_for_document_handle(self.child_document_handle)
            .and_then(|child| {
                self.host
                    .frame_owner_store
                    .current_child_document_owner(child)
            })
            == self.document_owner
    }
}

impl LiveDocumentParserOwner for ChildFrameLiveParserOwner<'_, '_, '_> {}

struct ChildStylesheetReadView<'a> {
    host: &'a PageScriptHost,
    child_document_handle: DomHandle,
}

impl StylesheetBlockingReadView for ChildStylesheetReadView<'_> {
    fn media_query_matches(&self, media: &str) -> bool {
        self.host
            .media_query_matches_for_document(self.child_document_handle, media)
    }

    fn stylesheet_element(&self, node_id: DomHandle) -> Option<StylesheetElementRead> {
        self.host
            .dom_host()
            .node(node_id)
            .and_then(StylesheetElementRead::from_node)
    }

    fn child_ids(&self, node_id: DomHandle) -> Vec<DomHandle> {
        self.host.dom_host().child_handles(node_id).collect()
    }

    fn child_text_content(&self, node_id: DomHandle) -> String {
        self.host.dom_host().dom().child_text_content(node_id)
    }

    fn inline_style_import_urls(&self, node_id: DomHandle) -> Vec<Url> {
        self.host
            .owner_style_sheet_processing_source(node_id)
            .map_or_else(Vec::new, |source| source.import_urls().to_vec())
    }

    fn final_url_clone(&self) -> Option<Url> {
        self.host
            .dom_host()
            .node(self.child_document_handle)
            .and_then(Node::as_document)
            .map(|document| document.url().clone())
    }

    fn document_base_url_clone(&self) -> Option<Url> {
        Some(
            self.host
                .document_base_url_for_handle(self.child_document_handle),
        )
    }

    fn document_node_id(&self) -> DomHandle {
        self.child_document_handle
    }

    fn document_is_quirks_mode(&self) -> bool {
        self.host
            .dom_host()
            .node(self.child_document_handle)
            .and_then(Node::as_document)
            .is_some_and(|document| document.is_quirks_mode())
    }

    fn document_order_stylesheet_candidate_ids_before(
        &self,
        target_node_id: Option<crate::dom::NodeId>,
    ) -> Vec<DomHandle> {
        self.host
            .dom_host()
            .stylesheet_candidate_handles_before_in_tree_scope(
                self.child_document_handle,
                target_node_id.map(|node_id| DomHandle::new(node_id.index())),
            )
    }
}

impl ParserMutationEffectConsumer for ChildFrameLiveParserOwner<'_, '_, '_> {
    fn consume_parser_mutation_effects(&mut self, effects: DomMutationEffects) {
        if !self.targets_current_document() {
            return;
        }
        for &root in effects.tree().connected_roots() {
            crate::native_bridge::element::initialize_parser_inserted_body_window_event_handlers(
                self.scope, self.host, root,
            );
        }
        apply_parser_mutation_effects(self.scope, self.host, &mut self.mutation_effects, &effects);
        if self.targets_current_document() {
            // Register parser declarations before the parser can run a later
            // script, using the same path as script-created declarations.
            let host_ptr = self.host as *mut PageScriptHost;
            let runtime = unsafe { &mut *self.host.document_runtime };
            runtime.note_parser_meta_refresh_mutation(self.scope, host_ptr, &effects);
            runtime
                .process_connected_meta_content_security_policies(effects.tree().connected_roots());
            let mut checked_inline_styles = Vec::new();
            for change in effects.stylesheet_owners().changes() {
                let owner = change.owner();
                if runtime.dom_host().is_inline_style_sheet_owner(owner)
                    && !checked_inline_styles.contains(&owner)
                {
                    checked_inline_styles.push(owner);
                    runtime.apply_inline_style_element_csp_check(self.scope, host_ptr, owner);
                }
            }

            // Admit the resource while this parser element is inserted/finished,
            // before a later meta can become policy for an earlier request.
            let view = ChildStylesheetReadView {
                host: self.host,
                child_document_handle: self.child_document_handle,
            };
            let stylesheet_inputs = effects
                .stylesheet_owners()
                .changes()
                .iter()
                .filter(|change| self.host.dom_host().is_connected(change.owner()))
                .filter_map(|change| {
                    crate::stylesheet_blocking::document_owned_stylesheet_discovery_input_for_node(
                        &view,
                        crate::dom::NodeId::new(change.owner().index()),
                    )
                })
                .collect::<Vec<_>>();
            self.host
                .accept_child_parser_stylesheet_inputs(self.scope, &stylesheet_inputs);
        }
    }

    fn finish_parser_dom_mutations(&mut self) -> std::ops::ControlFlow<()> {
        if std::mem::take(&mut self.mutation_effects.reaction_queue_active) {
            custom_elements::flush_parser_custom_element_reaction_queue(self.scope, self.host);
        }
        if !self.targets_current_document()
            || self.parser_control.as_ref().is_some_and(|control| {
                !matches!(
                    control.run_state(),
                    DocumentParserRunState::Ready | DocumentParserRunState::Pumping { .. }
                )
            })
        {
            return std::ops::ControlFlow::Break(());
        }
        std::ops::ControlFlow::Continue(())
    }
}

impl ParserDomReadConsumer for ChildFrameLiveParserOwner<'_, '_, '_> {
    fn stylesheet_media_matches(&mut self, media: &str) -> bool {
        self.host
            .media_query_matches_for_document(self.child_document_handle, media)
    }

    fn node_exists(&mut self, node_id: DomHandle) -> bool {
        self.host.dom_host().node(node_id).is_some()
    }

    fn is_connected(&mut self, node_id: DomHandle) -> bool {
        self.host.dom_host().is_connected(node_id)
    }

    fn is_text_node(&mut self, node_id: DomHandle) -> bool {
        self.host
            .dom_host()
            .node(node_id)
            .and_then(Node::as_text)
            .is_some()
    }

    fn owner_document(&mut self, node_id: DomHandle) -> Option<DomHandle> {
        self.host.dom_host().owner_document_handle(node_id)
    }

    fn parent_node(&mut self, node_id: DomHandle) -> Option<DomHandle> {
        self.host
            .dom_host()
            .node(node_id)
            .and_then(Node::parent_node)
    }

    fn previous_sibling(&mut self, node_id: DomHandle) -> Option<DomHandle> {
        self.host
            .dom_host()
            .node(node_id)
            .and_then(Node::prev_sibling)
    }

    fn last_child(&mut self, node_id: DomHandle) -> Option<DomHandle> {
        self.host
            .dom_host()
            .node(node_id)
            .and_then(Node::last_child)
    }

    fn child_handles(&mut self, node_id: DomHandle) -> Vec<DomHandle> {
        self.host.dom_host().child_handles(node_id).collect()
    }

    fn document_element_handle_for_document(
        &mut self,
        document_handle: DomHandle,
    ) -> Option<DomHandle> {
        self.host
            .dom_host()
            .dom()
            .document_element_handle_for_document(document_handle)
    }

    fn document_body_handle_for_document(
        &mut self,
        document_handle: DomHandle,
    ) -> Option<DomHandle> {
        self.host
            .dom_host()
            .document_body_handle_for_document(document_handle)
    }

    fn document_base_url(&mut self, document_handle: DomHandle) -> Option<Url> {
        self.host
            .dom_host()
            .document_base_url_for_handle(document_handle)
    }

    fn template_contents_handle(&mut self, node_id: DomHandle) -> Option<DomHandle> {
        self.host
            .dom_host()
            .parser_template_contents_handle(node_id)
    }

    fn is_html_element_named(&mut self, node_id: DomHandle, local_name: &str) -> bool {
        self.host
            .dom_host()
            .dom()
            .is_html_element_named(node_id, local_name)
    }

    fn is_external_async_classic_candidate(&mut self, node_id: DomHandle) -> bool {
        let Some(element) = self
            .host
            .dom_host()
            .node(node_id)
            .and_then(Node::as_element)
        else {
            return false;
        };
        if !element.is_html_element("script")
            || element.attribute("src").is_none()
            || element.attribute("async").is_none()
            || element.attribute("nomodule").is_some()
        {
            return false;
        }
        let Some(script_type) = element.attribute("type") else {
            return true;
        };
        script_type.is_empty()
            || moli_script::classify_script_kind(Some(script_type))
                == crate::types::ScriptKind::Classic
    }

    fn parser_script_read(&mut self, node_id: DomHandle) -> Option<ParserScriptRead> {
        <crate::dom::native::DomHost as ParserPlanningReadView>::parser_script_read(
            self.host.dom_host(),
            node_id,
        )
    }

    fn stylesheet_element(&mut self, node_id: DomHandle) -> Option<StylesheetElementRead> {
        self.host
            .dom_host()
            .node(node_id)
            .and_then(StylesheetElementRead::from_node)
    }

    fn child_text_content(&mut self, node_id: DomHandle) -> String {
        self.host.dom_host().dom().child_text_content(node_id)
    }
}

impl ParserDomMutationConsumer for ChildFrameLiveParserOwner<'_, '_, '_> {
    fn apply_parser_dom_mutation(&mut self, mutation: ParserDomMutation) {
        if !self.targets_current_document() {
            return;
        }
        // The tree sink invokes this queue after releasing its structural
        // borrow, before returning to the tree builder. Nested document.write
        // can then use the insertion point preceding this element's children.
        self.mutation_effects
            .ensure_parser_reaction_queue(self.host);
        let effects = mutation.apply_to_dom_host(self.host.dom_host_mut());
        self.consume_parser_mutation_effects(effects);
    }

    fn create_element_for_document_without_attributes(
        &mut self,
        document_handle: DomHandle,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> DomHandle {
        self.host
            .dom_host_mut()
            .create_element_without_attributes_for_document(
                document_handle,
                local_name,
                namespace,
                prefix,
            )
    }

    fn create_parser_element_with_name(
        &mut self,
        construction: &moli_dom::native::ParserConstruction,
        document_handle: DomHandle,
        name: html5ever::QualName,
    ) -> DomHandle {
        construction.create_element_with_name(self.host.dom_host_mut(), document_handle, name)
    }

    fn create_parser_element_for_document_without_attributes(
        &mut self,
        construction: &moli_dom::native::ParserConstruction,
        document_handle: DomHandle,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> DomHandle {
        construction.create_element(
            self.host.dom_host_mut(),
            document_handle,
            local_name,
            namespace,
            prefix,
        )
    }

    fn add_attrs_if_missing_for_parser(&mut self, node_id: DomHandle, attrs: Vec<Attribute>) {
        for name in self.host.merge_parser_attributes(node_id, attrs) {
            self.host.update_inline_handler(node_id, &name);
        }
    }

    fn create_text_node(&mut self, document_handle: DomHandle, text: String) -> DomHandle {
        self.host
            .dom_host_mut()
            .create_text_node_for_document(document_handle, text)
    }

    fn create_comment(&mut self, document_handle: DomHandle, text: String) -> DomHandle {
        self.host
            .dom_host_mut()
            .create_comment_for_document(document_handle, &text)
    }

    fn create_processing_instruction(
        &mut self,
        document_handle: DomHandle,
        target: String,
        data: String,
    ) -> DomHandle {
        self.host
            .dom_host_mut()
            .create_processing_instruction_for_document(document_handle, &target, &data)
    }

    fn create_cdata_section(&mut self, document_handle: DomHandle, data: String) -> DomHandle {
        self.host
            .dom_host_mut()
            .create_cdata_section_for_document(document_handle, &data)
    }

    fn create_document_type(
        &mut self,
        document_handle: DomHandle,
        name: String,
        public_id: String,
        system_id: String,
    ) -> DomHandle {
        self.host.dom_host_mut().create_document_type_for_document(
            document_handle,
            &name,
            &public_id,
            &system_id,
        )
    }

    fn prepend_text_to_text_node(
        &mut self,
        node_id: DomHandle,
        text: String,
    ) -> DomMutationEffects {
        let host = self.host.dom_host_mut();
        let Some(previous) = host.node(node_id).and_then(Node::as_text) else {
            return DomMutationEffects::default();
        };
        let mut merged = text;
        merged.push_str(previous.data());
        host.set_text_content_effects(node_id, &merged)
    }

    fn append_text_to_text_node(&mut self, node_id: DomHandle, text: String) -> DomMutationEffects {
        let host = self.host.dom_host_mut();
        let Some(previous) = host.node(node_id).and_then(Node::as_text) else {
            return DomMutationEffects::default();
        };
        let mut merged = previous.data().to_owned();
        merged.push_str(&text);
        host.set_text_content_effects(node_id, &merged)
    }

    fn push_parse_error(&mut self, error: String) {
        self.host.dom_host_mut().push_parse_error(error);
    }

    fn set_html_quirks_mode_for_parser(&mut self, quirks_mode: QuirksMode) {
        self.host
            .dom_host_mut()
            .set_html_quirks_mode_for_parser_document(self.child_document_handle, quirks_mode);
    }

    fn mark_script_already_started_for_parser(&mut self, node_id: DomHandle) {
        self.host
            .dom_host_mut()
            .set_script_already_started(node_id, true);
    }

    fn mark_unclosed_form_control_for_parser(&mut self, node_id: DomHandle) {
        if !self.targets_current_document() {
            return;
        }
        let _ = self
            .host
            .dom_host_mut()
            .set_blocks_form_submission(node_id, true);
    }

    fn finish_parsing_children(
        &mut self,
        construction: &moli_dom::native::ParserConstruction,
        node_id: DomHandle,
    ) {
        if !self.targets_current_document() {
            return;
        }
        let effects = construction.finish_children(self.host.dom_host_mut(), node_id);
        self.consume_parser_mutation_effects(effects);
    }

    fn maybe_clone_an_option_into_selectedcontent(&mut self, node_id: DomHandle) {
        let host_ptr = self.host as *mut PageScriptHost;
        let _ = self
            .host
            .sync_selectedcontents_after_parser_option_finished(self.scope, host_ptr, node_id);
    }

    fn attach_declarative_shadow_for_parser(
        &mut self,
        host_id: DomHandle,
        template_id: DomHandle,
        attrs: Vec<Attribute>,
    ) -> bool {
        let effects = self
            .host
            .dom_host_mut()
            .attach_declarative_shadow_for_parser_effects(host_id, template_id, &attrs);
        let attached = effects.did_change();
        if !effects.style().focus_state_changes().is_empty() {
            self.consume_parser_mutation_effects(effects);
        }
        attached
    }

    fn associate_parser_form_owner(&mut self, target: DomHandle, form: DomHandle) -> bool {
        self.host
            .dom_host_mut()
            .associate_parser_form_owner(target, form)
    }
}

impl ParserElementCreationConsumer for ChildFrameLiveParserOwner<'_, '_, '_> {
    fn create_parser_element(
        &mut self,
        request: ParserElementCreationRequest<'_>,
    ) -> Option<DomHandle> {
        if !self.targets_current_document() {
            return None;
        }
        let child_handle = self
            .host
            .child_browsing_context_host_for_document_handle(request.document_handle)?;
        // A child with a registered definition already has a realm. Keep the
        // initial parser lazy, and create wrappers in that realm once it exists.
        let context = self
            .host
            .child_browsing_context_relevant_context(self.scope, child_handle)?;
        let scope = &mut v8::ContextScope::new(self.scope, context);
        let host_ptr = self.host as *mut PageScriptHost;
        custom_elements::create_and_construct_parser_custom_element_direct_for_document(
            scope,
            host_ptr,
            request.document_handle,
            request.local_name,
            request.namespace,
            request.prefix,
            request.attributes,
            request.intended_parent,
            |document_handle, local_name, namespace, prefix| {
                request.construction.create_element(
                    self.host.dom_host_mut(),
                    document_handle,
                    local_name,
                    namespace,
                    prefix,
                )
            },
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ParserProgress {
    /// Every parser-owned input frame is empty and this parser's lifetime
    /// requires finalization.
    ReadyToFinish,
    /// Every parser-owned input frame is empty, but an explicitly open parser
    /// remains resident for a later `document.write()` or `document.close()`.
    WaitingForInput,
    /// The parser queued a parser-blocking classic script and must be saved until
    /// that script completes or reports source failure.
    BlockedOnParserScript {
        ready_work: Option<Box<FrameDocumentClassicScriptSchedulerWork>>,
    },
    /// The parser stopped immediately after a parser-created blocking
    /// stylesheet in the body. The exact parser entry remains resident until
    /// that document owner's stylesheet readiness settles.
    BlockedOnStylesheetPause,
    /// Parser ownership changed while a synchronous handoff was being applied.
    /// The stale parser must be stopped rather than finalized or parked.
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ScriptDisposition {
    /// The handoff was applied, skipped, or otherwise settled synchronously.
    Continue,
    /// A parser-blocking classic script owns the next parser wake.
    BlockedOnParserScript {
        cause: ParserSuspensionCause,
        ready_work: Option<Box<FrameDocumentClassicScriptSchedulerWork>>,
    },
    /// The script could not enter its selected scheduler. The parser driver
    /// decides whether to skip it for the current Document or stop a stale
    /// parser.
    AdmissionFailed { script_handle: DomHandle },
}

impl PageScriptHost {
    pub(crate) fn child_parser_stylesheet_input_after_mutation(
        &self,
        stylesheet: DomHandle,
    ) -> Option<crate::stylesheet_blocking::DocumentOwnedStylesheetDiscoveryInput> {
        let document = self.dom_host().owner_document_handle(stylesheet)?;
        let child = self.child_browsing_context_host_for_document_handle(document)?;
        let owner = self
            .current_child_document_task_owner(child)?
            .document_owner();
        if !self.dom_host().is_connected(stylesheet)
            || !(self.child_document_parsers.contains(owner)
                || self
                    .frame_parser_deferred_script_order
                    .head(owner)
                    .is_some())
        {
            return None;
        }
        let view = ChildStylesheetReadView {
            host: self,
            child_document_handle: document,
        };
        crate::stylesheet_blocking::document_owned_stylesheet_discovery_input_for_node(
            &view,
            crate::dom::NodeId::new(stylesheet.index()),
        )
    }

    fn suspend_live_child_parser(parser: &mut DocumentParserSession, cause: ParserSuspensionCause) {
        let _ = parser.suspend(cause);
    }

    fn live_child_parser_document_is_current(
        &self,
        child_handle: DomHandle,
        document_handle: DomHandle,
    ) -> bool {
        self.child_browsing_context_host_for_document_handle(document_handle) == Some(child_handle)
    }

    fn resolve_live_child_parser_script_preparation(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        document_handle: DomHandle,
        prepare_script: impl FnOnce(
            crate::parser::ParserScriptPreparationRequest,
            &mut ChildFrameLiveParserOwner<'_, '_, '_>,
        ) -> ParserScriptHandoff,
        outcome: LiveDocumentParserStepOutcome,
    ) -> Option<LiveDocumentParserStepOutcome> {
        let LiveDocumentParserStepOutcome::ScriptPreparation(request) = outcome else {
            return Some(outcome);
        };
        let document_owner = self
            .frame_owner_store
            .current_child_document_owner(child_handle);
        if request.needs_microtask_checkpoint()
            && let Err(error) =
                crate::script_cleanup::perform_parser_script_preparation_checkpoint(scope)
        {
            tracing::warn!(%error, "child parser preparation checkpoint failed");
        }
        if self
            .frame_owner_store
            .current_child_document_owner(child_handle)
            != document_owner
            || !self.live_child_parser_document_is_current(child_handle, document_handle)
        {
            return None;
        }
        let mut owner = ChildFrameLiveParserOwner::new(self, scope, document_handle);
        let handoff = prepare_script(*request, &mut owner);
        Some(LiveDocumentParserStepOutcome::ScriptHandoff(Box::new(
            handoff,
        )))
    }

    fn recover_current_child_parser_script_admission_failure(
        &mut self,
        child_handle: DomHandle,
        document_handle: DomHandle,
        script_handle: DomHandle,
    ) -> bool {
        if !self.live_child_parser_document_is_current(child_handle, document_handle) {
            tracing::debug!(
                ?child_handle,
                ?document_handle,
                ?script_handle,
                "stopping stale child parser after script scheduler admission failed"
            );
            return false;
        }
        let _ = self
            .dom_host_mut()
            .set_script_already_started(script_handle, true);
        tracing::warn!(
            ?child_handle,
            ?document_handle,
            ?script_handle,
            "skipping current child parser script after scheduler admission failed"
        );
        true
    }

    fn advance_child_parser_step(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        document_handle: DomHandle,
        parser: &mut DocumentParserSession,
    ) -> LiveDocumentParserStepOutcome {
        let owner = self
            .frame_owner_store
            .current_child_document_owner(child_handle)
            .expect("active child parser must own a document");
        let _active = parser
            .insertion_handle()
            .map(|handle| self.child_document_parsers.enter_active(owner, handle));
        let outcome = {
            let mut parser_owner = ChildFrameLiveParserOwner::new(self, scope, document_handle);
            parser.advance_queued_or_resume_step(&mut parser_owner)
        };
        if self
            .frame_owner_store
            .current_child_document_owner(child_handle)
            != Some(owner)
        {
            parser.stop(ParserStopReason::DocumentReplacement);
        }
        outcome
    }

    fn drive_live_child_document_parser(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        document_handle: DomHandle,
        parser: &mut DocumentParserSession,
    ) -> ParserProgress {
        loop {
            if !self.live_child_parser_document_is_current(child_handle, document_handle) {
                parser.stop(ParserStopReason::DocumentReplacement);
                return ParserProgress::Stopped;
            }
            let outcome =
                self.advance_child_parser_step(scope, child_handle, document_handle, parser);
            if matches!(parser.run_state(), DocumentParserRunState::Stopped(_)) {
                return ParserProgress::Stopped;
            }
            // Reentry may suspend the parser while this step is active. Admit
            // resources discovered by the outer step before parking it too.
            let discovery_signals = parser.take_discovery_signals();
            self.queue_live_child_parser_discovery_signals(
                scope,
                child_handle,
                document_handle,
                discovery_signals,
            );
            if let Some(cause) = parser.suspension_cause() {
                return match cause {
                    ParserSuspensionCause::ParserCreatedStylesheet { .. } => {
                        ParserProgress::BlockedOnStylesheetPause
                    }
                    _ => ParserProgress::BlockedOnParserScript { ready_work: None },
                };
            }
            let Some(outcome) = self.resolve_live_child_parser_script_preparation(
                scope,
                child_handle,
                document_handle,
                |request, owner| parser.prepare_script(request, owner),
                outcome,
            ) else {
                parser.stop(ParserStopReason::DocumentReplacement);
                return ParserProgress::Stopped;
            };
            match outcome {
                LiveDocumentParserStepOutcome::ScriptPreparation(_) => {
                    unreachable!("child parser preparation was resolved before dispatch")
                }
                LiveDocumentParserStepOutcome::InputBoundary => {
                    if parser.input_is_empty() {
                        return if parser.finishes_on_empty_input() {
                            ParserProgress::ReadyToFinish
                        } else {
                            ParserProgress::WaitingForInput
                        };
                    }
                    // Draining one insertion frame restores its parent input
                    // inside the same feed and still reports an input
                    // boundary. Keep driving until the parser-owned input
                    // stack is truly empty.
                    continue;
                }
                LiveDocumentParserStepOutcome::CustomElementConstructionHandoff(_) => {}
                LiveDocumentParserStepOutcome::BlockingStylesheetPause(pause) => {
                    tracing::debug!(
                        child_handle = child_handle.index(),
                        stylesheet_node_id = pause.node_id.index(),
                        "child document parser paused on a body blocking stylesheet"
                    );
                    let remains_blocked = self
                        .frame_owner_store
                        .current_child_document_owner(child_handle)
                        .is_some_and(|owner| {
                            self.child_document_has_script_blocking_stylesheets(owner)
                        });
                    if remains_blocked {
                        Self::suspend_live_child_parser(
                            parser,
                            ParserSuspensionCause::ParserCreatedStylesheet {
                                owner: pause.node_id,
                            },
                        );
                        return ParserProgress::BlockedOnStylesheetPause;
                    }
                }
                LiveDocumentParserStepOutcome::ScriptHandoff(handoff) => {
                    match self.queue_live_child_parser_script_handoff(
                        scope,
                        child_handle,
                        document_handle,
                        *handoff,
                    ) {
                        ScriptDisposition::Continue => {}
                        ScriptDisposition::BlockedOnParserScript { cause, ready_work } => {
                            Self::suspend_live_child_parser(parser, cause);
                            return ParserProgress::BlockedOnParserScript { ready_work };
                        }
                        ScriptDisposition::AdmissionFailed { script_handle } => {
                            if !self.recover_current_child_parser_script_admission_failure(
                                child_handle,
                                document_handle,
                                script_handle,
                            ) {
                                parser.stop(ParserStopReason::DocumentReplacement);
                                return ParserProgress::Stopped;
                            }
                        }
                    }
                }
            }
        }
    }

    fn queue_live_child_parser_script_handoff(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        document_handle: DomHandle,
        mut handoff: ParserScriptHandoff,
    ) -> ScriptDisposition {
        let (script_handle, start_line, start_column) = handoff.start_position();
        self.note_parser_script_start_position(script_handle, start_line, start_column);

        if !self.child_browsing_context_scripting_enabled(child_handle) {
            crate::host::apply_parser_script_element_state_without_execution(
                self.dom_host_mut(),
                &handoff,
            );
            return ScriptDisposition::Continue;
        }

        if let Some(initiator_url) = self.child_browsing_context_request_initiator_url(child_handle)
        {
            match &mut handoff {
                ParserScriptHandoff::BlockingClassic { script, .. }
                | ParserScriptHandoff::AsyncPostParse { script, .. }
                | ParserScriptHandoff::NonAsyncPostParse { script, .. } => {
                    script.initiator_url = initiator_url;
                }
                _ => {}
            }
        }

        match handoff {
            ParserScriptHandoff::BlockingClassic {
                node_id,
                start_line,
                script,
                ..
            } => {
                let waits_for_stylesheets = self
                    .current_child_document_task_owner(child_handle)
                    .is_some_and(|owner| {
                        self.child_document_has_script_blocking_stylesheets(owner.document_owner())
                    });
                let queued = self.push_child_parser_classic_script_for_current_document(
                    child_handle,
                    document_handle,
                    ChildParserClassicScriptCandidate::from_parser_handoff(
                        node_id, start_line, script,
                    ),
                );
                if let Some(queued) = queued {
                    let cause = if waits_for_stylesheets {
                        ParserSuspensionCause::ParserClassicStylesheets { script: node_id }
                    } else {
                        ParserSuspensionCause::ParserClassicSource { script: node_id }
                    };
                    ScriptDisposition::BlockedOnParserScript {
                        cause,
                        ready_work: queued.ready_work.map(Box::new),
                    }
                } else {
                    ScriptDisposition::AdmissionFailed {
                        script_handle: node_id,
                    }
                }
            }
            ParserScriptHandoff::AsyncPostParse {
                node_id,
                start_line,
                script,
                ..
            } => self.queue_live_child_parser_async_post_parse_script_handoff(
                child_handle,
                document_handle,
                node_id,
                start_line,
                script,
            ),
            ParserScriptHandoff::NonAsyncPostParse {
                node_id,
                start_line,
                script,
                ..
            } => self.queue_live_child_parser_non_async_post_parse_script_handoff(
                child_handle,
                document_handle,
                node_id,
                start_line,
                script,
            ),
            ParserScriptHandoff::ImportMap {
                node_id,
                import_map,
                ..
            } => {
                let _ = self
                    .dom_host_mut()
                    .set_script_already_started(node_id, true);
                match import_map.source {
                    PreparedImportMapSource::Inline(source) => {
                        if let Err(error) = self.register_current_child_document_import_map(
                            child_handle,
                            document_handle,
                            &source,
                            &import_map.base_url,
                        ) {
                            tracing::warn!(
                                child_handle = ?child_handle,
                                document_handle = ?document_handle,
                                script_handle = ?node_id,
                                %error,
                                "child parser import map registration failed"
                            );
                        }
                    }
                    PreparedImportMapSource::ExternalUnsupported => {
                        if !self.queue_script_preparation_error(scope, node_id) {
                            return ScriptDisposition::AdmissionFailed {
                                script_handle: node_id,
                            };
                        }
                    }
                }
                ScriptDisposition::Continue
            }
            ParserScriptHandoff::NoExecution {
                node_id, outcome, ..
            } => {
                crate::host::apply_parser_script_element_state_transition(
                    self.dom_host_mut(),
                    node_id,
                    outcome.element_state_transition(),
                );
                if let (_, _, Some(run)) = outcome.into_parts() {
                    self.record_parser_no_execution_run(run);
                }
                ScriptDisposition::Continue
            }
            ParserScriptHandoff::PreparationFailure {
                node_id, failure, ..
            } => {
                crate::host::apply_parser_script_element_state_transition(
                    self.dom_host_mut(),
                    node_id,
                    failure.element_state_transition(),
                );
                if failure.is_external_source_failure()
                    && !self.queue_script_preparation_error(scope, node_id)
                {
                    return ScriptDisposition::AdmissionFailed {
                        script_handle: node_id,
                    };
                }
                ScriptDisposition::Continue
            }
        }
    }

    fn queue_live_child_parser_async_post_parse_script_handoff(
        &mut self,
        child_handle: DomHandle,
        document_handle: DomHandle,
        script_handle: DomHandle,
        _start_line: u64,
        mut script: crate::planning::PreparedScript,
    ) -> ScriptDisposition {
        if script.kind == ScriptKind::Module {
            return self.queue_live_child_parser_post_parse_module_handoff(
                child_handle,
                script_handle,
                script,
            );
        }
        if script.kind != ScriptKind::Classic || script.source_kind != ScriptSourceKind::External {
            return ScriptDisposition::Continue;
        }
        if !matches!(script.source, ScriptSource::External) {
            return ScriptDisposition::Continue;
        }
        script.node_id = crate::dom::NodeId::new(script_handle.index());
        if !self.queue_child_external_classic_document_script_for_current_document(
            child_handle,
            document_handle,
            script_handle,
            script,
        ) {
            return ScriptDisposition::AdmissionFailed { script_handle };
        }
        ScriptDisposition::Continue
    }

    fn queue_live_child_parser_post_parse_module_handoff(
        &mut self,
        child_handle: DomHandle,
        script_handle: DomHandle,
        script: crate::planning::PreparedScript,
    ) -> ScriptDisposition {
        if script.kind != ScriptKind::Module {
            return ScriptDisposition::Continue;
        }
        if !self.queue_child_module_script_for_current_document(
            child_handle,
            script_handle,
            script,
        ) {
            return ScriptDisposition::AdmissionFailed { script_handle };
        }
        let _ = self
            .dom_host_mut()
            .set_script_already_started(script_handle, true);
        ScriptDisposition::Continue
    }

    fn queue_live_child_parser_non_async_post_parse_script_handoff(
        &mut self,
        child_handle: DomHandle,
        document_handle: DomHandle,
        script_handle: DomHandle,
        start_line: u64,
        script: crate::planning::PreparedScript,
    ) -> ScriptDisposition {
        if script.kind == ScriptKind::Module {
            return self.queue_live_child_parser_post_parse_module_handoff(
                child_handle,
                script_handle,
                script,
            );
        }
        if script.kind != ScriptKind::Classic || script.source_kind != ScriptSourceKind::External {
            return ScriptDisposition::Continue;
        }
        if !matches!(script.source, ScriptSource::External) {
            return ScriptDisposition::Continue;
        }
        if self
            .push_child_parser_classic_script_for_current_document(
                child_handle,
                document_handle,
                ChildParserClassicScriptCandidate::from_deferred_handoff(
                    script_handle,
                    start_line,
                    script,
                ),
            )
            .is_none()
        {
            return ScriptDisposition::AdmissionFailed { script_handle };
        }
        ScriptDisposition::Continue
    }

    fn finish_live_child_document_parser(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        owner: FrameDocumentOwner,
        document_handle: DomHandle,
        mut parser: DocumentParserSession,
    ) -> Option<crate::frame_owner_model::FrameDocumentInteractiveLifecycleAction> {
        parser.request_finish();
        let _ = parser.admit_delayed_finish_at_local_owner_boundary();
        let finish_signals = {
            let mut owner = ChildFrameLiveParserOwner::new(self, scope, document_handle);
            parser.finish(&mut owner)
        };
        self.queue_live_child_parser_discovery_signals(
            scope,
            child_handle,
            document_handle,
            finish_signals.discovery_signals,
        );
        self.sync_child_browsing_context_subtree(scope, document_handle);
        let _ = self
            .dom_host_mut()
            .update_document_target_from_url(document_handle);
        self.install_prepared_style_sheets_for_document(document_handle);
        self.dom_host_mut()
            .mark_subtree_connected_preserving_owner_document(document_handle);
        let document_url = self.document_url_for_handle(document_handle);
        let document_base_url = self.document_base_url_for_handle(document_handle);
        let _ = self.frame_owner_store.update_current_child_document_urls(
            child_handle,
            document_url,
            document_base_url,
        );
        self.frame_owner_store
            .finish_current_child_document_parsing(child_handle, owner)
    }

    fn finish_and_queue_live_child_document_parser(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        owner: FrameDocumentOwner,
        document_handle: DomHandle,
        parser: DocumentParserSession,
    ) {
        if let Some(action) = self.finish_live_child_document_parser(
            scope,
            child_handle,
            owner,
            document_handle,
            parser,
        ) {
            self.finish_child_document_parser_stop(scope, action);
        }
    }

    fn queue_live_child_parser_discovery_signals(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        document_handle: DomHandle,
        discovery_signals: crate::live_document_parser::LiveDocumentParserDiscoverySignals,
    ) {
        let async_prefetch_count = discovery_signals.async_prefetch_scripts.len();
        let modulepreload_link_count = discovery_signals.modulepreload_link_candidates.len();
        let stylesheet_count = discovery_signals.stylesheet_inputs.len();
        let modulepreload_link_candidates = discovery_signals.modulepreload_link_candidates;
        let stylesheet_inputs = discovery_signals.stylesheet_inputs;
        if async_prefetch_count != 0 || modulepreload_link_count != 0 || stylesheet_count != 0 {
            tracing::debug!(
                child_document_handle = ?document_handle,
                async_prefetch_count,
                modulepreload_link_count,
                stylesheet_count,
                "child live parser emitted document-owned discovery signals"
            );
        }
        self.accept_child_parser_stylesheet_inputs(scope, &stylesheet_inputs);
        self.queue_child_parser_discovered_modulepreload_links(
            child_handle,
            document_handle,
            modulepreload_link_candidates,
        );
    }

    fn queue_child_parser_discovered_modulepreload_links(
        &mut self,
        child_handle: DomHandle,
        document_handle: DomHandle,
        link_handles: Vec<DomHandle>,
    ) {
        if link_handles.is_empty() || !self.child_browsing_context_scripting_enabled(child_handle) {
            return;
        }
        for link_handle in link_handles {
            if self.dom_host().owner_document_handle(link_handle) != Some(document_handle) {
                continue;
            }
            let Some(element) = self
                .dom_host()
                .node(link_handle)
                .and_then(crate::dom::native::Node::as_element)
            else {
                continue;
            };
            if let Some(invalid_as) = invalid_modulepreload_as_value(element) {
                tracing::debug!(
                    child_handle = ?child_handle,
                    document_handle = ?document_handle,
                    link_handle = ?link_handle,
                    warning = %invalid_modulepreload_as_warning(&invalid_as),
                    "queueing child parser-discovered modulepreload error task"
                );
                let _ = self.queue_child_modulepreload_link_error_for_current_document(
                    child_handle,
                    link_handle,
                );
                continue;
            }
            let Some(raw_href) = modulepreload_href(element) else {
                continue;
            };
            let Some(initiator_url) =
                self.child_browsing_context_request_initiator_url(child_handle)
            else {
                continue;
            };
            let document_base_url = self.document_base_url_for_handle(document_handle);
            let Some(request_url) =
                resolve_parser_network_resource_url(&document_base_url, raw_href)
            else {
                continue;
            };
            if element.attribute("media").is_some_and(|media| {
                !self.media_query_matches_for_document(document_handle, media.trim())
            }) {
                continue;
            }
            let Some(candidate) =
                modulepreload_fetch_candidate(element, request_url, &initiator_url, None)
            else {
                continue;
            };
            tracing::debug!(
                child_handle = ?child_handle,
                document_handle = ?document_handle,
                link_handle = ?link_handle,
                url = %candidate.key.url(),
                "queueing child parser-discovered modulepreload fetch task"
            );
            let _ = self.queue_child_modulepreload_fetch_for_current_document(
                child_handle,
                link_handle,
                candidate.request,
            );
        }
    }

    pub(in crate::native_bridge::context_host) fn install_child_document_write_parser(
        &mut self,
        child_handle: DomHandle,
        owner: FrameDocumentOwner,
        document_handle: DomHandle,
        document_url: Url,
    ) {
        assert_eq!(
            self.frame_owner_store
                .current_child_document_owner(child_handle),
            Some(owner),
            "committed child document-open parser owner must remain current"
        );
        assert_eq!(
            self.child_browsing_context_document_handle(child_handle),
            Some(document_handle),
            "committed child document-open parser must target the current Document"
        );
        let task_owner = self
            .frame_owner_store
            .current_child_document_task_owner(child_handle)
            .expect("committed child document-open parser must have a task owner");
        assert_eq!(task_owner.document_owner(), owner);
        // open() resets the mode before any input is consumed. The new parser
        // can select quirks mode later, after a complete doctype token or EOF.
        self.dom_host_mut()
            .set_html_quirks_mode_for_parser_document(document_handle, QuirksMode::NoQuirks);
        let parser = DocumentParserSession::start_open_live_document(
            document_url,
            document_handle,
            self.child_browsing_context_scripting_enabled(child_handle),
        );
        self.child_document_parsers.replace(owner, parser);
        // The document-open transaction has erased the old listeners, so its
        // loading transition cannot invoke author callbacks. Reset the native
        // state before any explicit or implicit-open write consumes input.
        let _ = self
            .set_dom_document_ready_state_for_handle(document_handle, DocumentReadyState::Loading);
    }

    pub(in crate::native_bridge::context_host) fn child_document_parser_is_active(
        &self,
        child_handle: DomHandle,
    ) -> bool {
        self.frame_owner_store
            .current_child_document_owner(child_handle)
            .is_some_and(|owner| self.child_document_parsers.contains(owner))
    }

    pub(crate) fn enter_child_parser_script_input_context(
        &self,
        child_handle: DomHandle,
        owner: FrameDocumentTaskOwner,
    ) -> Option<moli_parser::ParserInputContext> {
        if self.current_child_document_task_owner(child_handle) != Some(owner) {
            return None;
        }
        self.child_document_parsers
            .insertion_handle(owner.document_owner())
            .map(|insertion| insertion.enter_script_input_context())
    }

    pub(in crate::native_bridge::context_host) fn pump_child_document_write_parser(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        script_context: v8::Local<'_, v8::Context>,
        child_handle: DomHandle,
        document_handle: DomHandle,
        chunk: Option<String>,
        close_requested: bool,
    ) -> bool {
        let Some(owner) = self
            .frame_owner_store
            .current_child_document_owner(child_handle)
        else {
            return false;
        };
        let Some(insertion) = self.child_document_parsers.insertion_handle(owner) else {
            return !close_requested;
        };
        // Document.close() only supplies EOF to a script-created parser. A
        // navigation/srcdoc parser keeps its own input and completion owner.
        if close_requested && insertion.lifetime() == DocumentParserLifetime::Finite {
            return true;
        }
        let executing_parser_script =
            self.child_document_is_executing_parser_script(document_handle);
        let nested_insertion = matches!(
            insertion.run_state(),
            DocumentParserRunState::Pumping { .. }
        );
        let parser_insertion_only = chunk.is_some()
            && !close_requested
            && (insertion.lifetime() == DocumentParserLifetime::Finite
                || executing_parser_script
                || nested_insertion);
        let ready = if close_requested {
            // Record EOF during parser-script execution and let its continuation finish.
            insertion.request_close() == DocumentParserCloseDisposition::DrainNow
                && !executing_parser_script
        } else {
            matches!(
                insertion.run_state(),
                DocumentParserRunState::Ready | DocumentParserRunState::Pumping { .. }
            )
        };
        if let Some(chunk) = chunk {
            if nested_insertion && !executing_parser_script {
                // A reaction runs inside token consumption, not at a script
                // handoff. Keep the current insertion point: existing input
                // before it is consumed before this write's characters.
                insertion.append_at_current_insertion_point(&chunk);
            } else if ready || parser_insertion_only && !executing_parser_script {
                insertion.enqueue_script_input_html(chunk);
            } else if executing_parser_script {
                if !insertion.append_to_current_script_input(&chunk) {
                    insertion.enqueue_script_input_html(chunk);
                }
            } else {
                // Writes made outside the suspended parser belong after its
                // buffered insertion tails, in the owning session's input.
                insertion.queue_arrived_chunk(chunk);
            }
        }
        if !ready {
            return true;
        }

        loop {
            if self
                .frame_owner_store
                .current_child_document_owner(child_handle)
                != Some(owner)
                || matches!(insertion.run_state(), DocumentParserRunState::Stopped(_))
            {
                insertion.stop(ParserStopReason::DocumentReplacement);
                return false;
            }
            if insertion.is_suspended() {
                return true;
            }
            let outcome = {
                let mut parser_owner = ChildFrameLiveParserOwner::new(self, scope, document_handle);
                insertion.advance_queued_or_resume_step(&mut parser_owner)
            };
            if matches!(insertion.run_state(), DocumentParserRunState::Stopped(_)) {
                return false;
            }
            self.queue_live_child_parser_discovery_signals(
                scope,
                child_handle,
                document_handle,
                insertion.take_discovery_signals(),
            );
            if insertion.is_suspended() {
                return true;
            }
            let Some(outcome) = self.resolve_live_child_parser_script_preparation(
                scope,
                child_handle,
                document_handle,
                |request, owner| insertion.prepare_script(request, owner),
                outcome,
            ) else {
                insertion.stop(ParserStopReason::DocumentReplacement);
                return false;
            };
            match outcome {
                LiveDocumentParserStepOutcome::ScriptPreparation(_) => {
                    unreachable!("child parser preparation was resolved before dispatch")
                }
                LiveDocumentParserStepOutcome::InputBoundary => {
                    if parser_insertion_only {
                        return true;
                    }
                    if !insertion.input_is_empty() {
                        continue;
                    }
                    if matches!(
                        insertion.lifetime(),
                        DocumentParserLifetime::Finite | DocumentParserLifetime::Closing
                    ) {
                        // Only the owning session may finish. All borrowed
                        // insertion access must be gone before consuming it.
                        drop(insertion);
                        let Some(entry) = self.child_document_parsers.take(owner) else {
                            return true;
                        };
                        if entry.lifetime() == DocumentParserLifetime::Closing {
                            self.finish_child_document_write_parser_on_current_stack(
                                scope,
                                script_context,
                                child_handle,
                                owner,
                                document_handle,
                                entry,
                            );
                        } else {
                            self.finish_and_queue_live_child_document_parser(
                                scope,
                                child_handle,
                                owner,
                                document_handle,
                                entry,
                            );
                        }
                    }
                    return true;
                }
                LiveDocumentParserStepOutcome::CustomElementConstructionHandoff(handoff) => {
                    let host_ptr = self as *mut PageScriptHost;
                    let _ =
                        custom_elements::construct_parser_created_autonomous_element_from_handoff(
                            scope, host_ptr, &handoff,
                        );
                    custom_elements::flush_parser_custom_element_handoff_replacements(
                        scope, host_ptr,
                    );
                }
                LiveDocumentParserStepOutcome::BlockingStylesheetPause(pause) => {
                    if self.child_document_has_script_blocking_stylesheets(owner) {
                        insertion.suspend(ParserSuspensionCause::ParserCreatedStylesheet {
                            owner: pause.node_id,
                        });
                        return false;
                    }
                }
                LiveDocumentParserStepOutcome::ScriptHandoff(handoff) => {
                    if self.try_execute_child_document_write_inline_classic_handoff(
                        scope,
                        script_context,
                        child_handle,
                        document_handle,
                        &handoff,
                    ) {
                        continue;
                    }
                    match self.queue_live_child_parser_script_handoff(
                        scope,
                        child_handle,
                        document_handle,
                        *handoff,
                    ) {
                        ScriptDisposition::Continue => {}
                        ScriptDisposition::BlockedOnParserScript { cause, ready_work } => {
                            insertion.suspend(cause);
                            if let Some(ready_work) = ready_work {
                                self.push_child_document_script_ready_input(*ready_work);
                            }
                            return true;
                        }
                        ScriptDisposition::AdmissionFailed { script_handle } => {
                            if !self.recover_current_child_parser_script_admission_failure(
                                child_handle,
                                document_handle,
                                script_handle,
                            ) {
                                insertion.stop(ParserStopReason::DocumentReplacement);
                                return false;
                            }
                        }
                    }
                }
            }
        }
    }

    fn finish_child_document_write_parser_on_current_stack(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        script_context: v8::Local<'_, v8::Context>,
        child_handle: DomHandle,
        owner: FrameDocumentOwner,
        document_handle: DomHandle,
        parser: DocumentParserSession,
    ) {
        let Some(interactive) = self.finish_live_child_document_parser(
            scope,
            child_handle,
            owner,
            document_handle,
            parser,
        ) else {
            return;
        };
        let ready_work = self
            .apply_child_document_interactive_for_script_created_parser_close(scope, interactive);
        // Blink runs the eligible defer head during parser close, then posts a
        // separate script task for the next item instead of draining the queue.
        if let Some(work) = ready_work
            && let Some(next_work) = self
                .run_child_document_write_deferred_classic_on_current_stack(
                    scope,
                    script_context,
                    work,
                )
        {
            self.push_child_document_script_ready_input(next_work);
        }
        // Document.close() makes a synchronously stopped script-created parser
        // complete before returning. DOMContentLoaded/load keep their queued
        // delivery, and must not repeat this readiness transition.
        if self
            .frame_owner_store
            .current_child_document_owner(child_handle)
            == Some(owner)
            && let Some(document) =
                self.child_browsing_context_document_wrapper(scope, child_handle)
        {
            super::lifecycle::dispatch_child_document_readiness_event(
                scope,
                document,
                crate::dom::native::DocumentReadyState::Complete,
            );
        }
    }

    fn run_child_document_write_deferred_classic_on_current_stack(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        script_context: v8::Local<'_, v8::Context>,
        work: FrameDocumentClassicScriptSchedulerWork,
    ) -> Option<FrameDocumentClassicScriptSchedulerWork> {
        let completion = match work {
            FrameDocumentClassicScriptSchedulerWork::Ready(ready) => {
                let start = self
                    .prepare_child_classic_script_execution(ready)
                    .into_start();
                match start {
                    FrameClassicDocumentScriptExecutionStart::Execute(action) => {
                        let (job, finish) = action.into_parts();
                        let child_handle = finish.child_handle;
                        if let Err(error) = self.execute_child_frame_script_job_on_current_stack(
                            scope,
                            script_context,
                            job,
                        ) {
                            tracing::warn!(
                                child_handle = ?child_handle,
                                %error,
                                "synchronous child document.close defer script failed"
                            );
                        }
                        self.finish_executing_child_classic_script(finish)
                    }
                    FrameClassicDocumentScriptExecutionStart::Complete(completion) => {
                        Some(*completion)
                    }
                    FrameClassicDocumentScriptExecutionStart::Dropped => None,
                }
            }
            FrameDocumentClassicScriptSchedulerWork::SourceFailed(failed) => {
                tracing::warn!(
                    child_handle = ?failed.target().child_handle(),
                    script_handle = ?failed.script_handle(),
                    url = %failed.script_url(),
                    error = failed.error(),
                    "synchronous child document.close defer source failed"
                );
                self.report_child_classic_script_source_failure(failed)
                    .into_completion()
            }
        }?;
        self.apply_child_document_write_classic_completion(scope, completion)
    }

    pub(in crate::native_bridge::context_host) fn execute_child_frame_script_job_on_current_stack(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        script_context: v8::Local<'_, v8::Context>,
        mut job: FrameScriptJob,
    ) -> anyhow::Result<()> {
        let child_handle = self.frame_owner_child_handle_for_script_job(&job);
        let host_ptr = self as *mut PageScriptHost;
        let allowed = {
            let script_scope = &mut v8::ContextScope::new(scope, script_context);
            crate::native_bridge::element::prepare_inline_classic_frame_script_job_for_execution(
                script_scope,
                host_ptr,
                &mut job,
            )?
        };
        if !allowed {
            if let Some(document_handle) = child_handle
                .and_then(|child_handle| self.child_browsing_context_document_handle(child_handle))
            {
                self.sync_child_browsing_context_subtree(scope, document_handle);
            }
            return Ok(());
        }
        let _ignore_writes = self.ignore_destructive_writes_for_frame_script(&job);
        let current_script = self.push_frame_script_job_current_script(&job);
        let FrameScriptJob {
            source,
            script_url,
            base_url,
            script_nonce,
            ..
        } = job;
        let result = match source {
            FrameScriptSource::SourceText(source) => {
                let script_scope = &mut v8::ContextScope::new(scope, script_context);
                crate::script_vm::execute_source_text_on_current_stack(
                    script_scope,
                    &source,
                    Some(&script_url),
                    Some(&base_url),
                    0,
                    script_nonce.as_deref(),
                    true,
                )
            }
            #[cfg(test)]
            FrameScriptSource::FunctionConstructor(_) => Err(anyhow::anyhow!(
                "child document.close classic work is not a source-text job"
            )),
        };
        if let Some(current_script) = current_script {
            self.pop_child_current_script(current_script);
        }
        if let Some(document_handle) = child_handle
            .and_then(|child_handle| self.child_browsing_context_document_handle(child_handle))
        {
            self.sync_child_browsing_context_subtree(scope, document_handle);
        }
        result
    }

    fn apply_child_document_write_classic_completion(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        completion: crate::frame_owner_model::FrameDocumentClassicScriptCompletionAction,
    ) -> Option<FrameDocumentClassicScriptSchedulerWork> {
        let action = FrameDocumentClassicCompletionFinishAction::from_completion(completion);
        if let Some(event_action) = action.script_element_event_action() {
            let _ = self.dispatch_child_script_element_event(scope, event_action.event());
        }
        self.complete_child_deferred_classic_script(action.target())
            .into_scheduler_work()
    }

    fn try_execute_child_document_write_inline_classic_handoff(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        script_context: v8::Local<'_, v8::Context>,
        child_handle: DomHandle,
        document_handle: DomHandle,
        handoff: &ParserScriptHandoff,
    ) -> bool {
        let ParserScriptHandoff::BlockingClassic {
            node_id,
            start_line,
            blocking_signatures_before,
            script,
            ..
        } = handoff
        else {
            return false;
        };
        let source = match (&script.kind, &script.source) {
            (ScriptKind::Classic, ScriptSource::Inline(source)) => source.clone(),
            _ => return false,
        };
        // Only nested inline parser scripts bypass blocking stylesheets. A direct
        // document.write() into a script-created parser must wait for them.
        if !self.child_document_is_executing_parser_script(document_handle)
            && self
                .frame_owner_store
                .current_child_document_owner(child_handle)
                .is_some_and(|owner| {
                    self.frame_document_stylesheets
                        .blocks_signatures(owner, blocking_signatures_before.iter())
                })
        {
            return false;
        }
        let Some(mut job) = self.frame_owner_child_parser_classic_script_job(
            child_handle,
            Some(*node_id),
            source.clone(),
        ) else {
            return false;
        };
        job.script_url = script.url.clone();
        job.base_url = script.base_url.clone();
        job.referrer_policy = script.fetch_metadata.referrer_policy.clone();
        if self.dom_host().containing_shadow_root(*node_id).is_some() {
            job.current_script = None;
        }
        let _ = self
            .dom_host_mut()
            .set_script_already_started(*node_id, true);
        let host_ptr = self as *mut PageScriptHost;
        let source = {
            let script_scope = &mut v8::ContextScope::new(scope, script_context);
            crate::native_bridge::element::inline_script_source_for_execution(
                script_scope,
                host_ptr,
                *node_id,
                &source,
                ContentSecurityPolicyScriptElementRequest {
                    nonce: script.fetch_metadata.nonce.as_deref(),
                    integrity: script.fetch_metadata.integrity.as_deref(),
                    parser_inserted: true,
                },
            )
        };
        let Some(source) = source else {
            self.sync_child_browsing_context_subtree(scope, document_handle);
            return true;
        };
        job.source = FrameScriptSource::SourceText(source.clone());
        let current_script = self.push_frame_script_job_current_script(&job);
        let parser_script_owner = self.current_child_document_task_owner(child_handle);
        let entered_parser_script_nesting = parser_script_owner.is_some_and(|task_owner| {
            self.enter_child_parser_script_nesting(child_handle, task_owner)
        });
        let _parser_script_nesting = self
            .frame_owner_store
            .current_child_document_owner(child_handle)
            .and_then(|owner| self.child_document_parsers.insertion_handle(owner))
            .map(|insertion| insertion.control_handle().enter_parser_script_nesting());
        let result = {
            let _input_context = parser_script_owner.and_then(|owner| {
                self.enter_child_parser_script_input_context(child_handle, owner)
            });
            let script_scope = &mut v8::ContextScope::new(scope, script_context);
            crate::script_vm::execute_source_text_on_current_stack(
                script_scope,
                &source,
                Some(&job.script_url),
                Some(&job.base_url),
                (*start_line).saturating_sub(1).min(i32::MAX as u64) as i32,
                script.fetch_metadata.nonce.as_deref(),
                true,
            )
        };
        if entered_parser_script_nesting && let Some(task_owner) = parser_script_owner {
            self.exit_child_parser_script_nesting(child_handle, task_owner);
        }
        if let Some(current_script) = current_script {
            self.pop_child_current_script(current_script);
        }
        if let Err(error) = result {
            tracing::debug!(
                ?child_handle,
                script_handle = ?node_id,
                %error,
                "child document.write inline parser script failed"
            );
        }
        self.sync_child_browsing_context_subtree(scope, document_handle);
        true
    }

    pub(in crate::native_bridge::context_host) fn create_empty_live_child_html_document(
        &mut self,
        document_url: Url,
        content_type: Option<&str>,
    ) -> DomHandle {
        let document_handle = self
            .dom_host_mut()
            .create_detached_html_document_with_url(document_url);
        self.dom_host_mut()
            .set_document_allow_declarative_shadow_roots_for_handle(document_handle, true);
        if let Some(content_type) = content_type {
            let _ = self.set_dom_document_content_type_for_handle(document_handle, content_type);
        }
        document_handle
    }

    pub(in crate::native_bridge::context_host) fn start_live_child_document_parser(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        document_handle: DomHandle,
        owner_local_window_id: LocalWindowId,
        owner_document_id: DocumentId,
        document_url: Url,
        markup: &str,
        is_xml_document: bool,
        content_type: Option<&str>,
    ) -> ChildLiveDocumentParserStartResult {
        let owner = FrameDocumentOwner::new(owner_local_window_id, owner_document_id);
        self.child_document_parsers.clear(owner);
        let mut parser = if is_xml_document {
            DocumentParserSession::start_finite_live_xml_document(document_url, document_handle)
        } else if content_type.is_some_and(moli_web_mime::is_text_document_mime) {
            let mut parser_owner = ChildFrameLiveParserOwner::new(self, scope, document_handle);
            DocumentParserSession::start_finite_live_text_document(
                document_url,
                document_handle,
                &mut parser_owner,
            )
        } else {
            DocumentParserSession::start_finite_live_document(
                document_url,
                document_handle,
                self.child_browsing_context_scripting_enabled(child_handle),
            )
        };
        let task_owner = self
            .frame_owner_store
            .current_child_document_task_owner(child_handle)
            .expect("committed child parser must have a current task owner");
        assert_eq!(task_owner.document_owner(), owner);
        parser.queue_arrived_chunk(markup.to_owned());
        parser.declare_eof();
        let outcome = self.drive_live_child_document_parser(
            scope,
            child_handle,
            document_handle,
            &mut parser,
        );
        match outcome {
            ParserProgress::ReadyToFinish => {
                let parser_stop_action = self.finish_live_child_document_parser(
                    scope,
                    child_handle,
                    owner,
                    document_handle,
                    parser,
                );
                ChildLiveDocumentParserStartResult::parser_stopped(parser_stop_action)
            }
            ParserProgress::WaitingForInput => {
                self.child_document_parsers.replace(owner, parser);
                ChildLiveDocumentParserStartResult::parser_blocked(None)
            }
            ParserProgress::BlockedOnParserScript { ready_work } => {
                self.child_document_parsers.replace(owner, parser);
                ChildLiveDocumentParserStartResult::parser_blocked(ready_work.map(|work| *work))
            }
            ParserProgress::BlockedOnStylesheetPause => {
                self.child_document_parsers.replace(owner, parser);
                ChildLiveDocumentParserStartResult::parser_blocked(None)
            }
            ParserProgress::Stopped => ChildLiveDocumentParserStartResult::parser_stopped(None),
        }
    }

    pub(crate) fn resume_live_child_document_parser_after_blocker(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        owner: FrameDocumentOwner,
    ) -> FrameDocumentClassicParserResumeApplication {
        if !self
            .frame_owner_store
            .child_document_owner_is_current(child_handle, owner)
        {
            self.child_document_parsers.clear(owner);
            return FrameDocumentClassicParserResumeApplication::skipped(
                FrameDocumentClassicParserResumeSkipReason::StaleDocumentOwner,
            );
        }
        let Some(snapshot) = self.frame_owner_current_child_snapshot(child_handle) else {
            self.child_document_parsers.clear(owner);
            return FrameDocumentClassicParserResumeApplication::skipped(
                FrameDocumentClassicParserResumeSkipReason::MissingCurrentChildSnapshot,
            );
        };
        let Some(mut entry) = self.child_document_parsers.take(owner) else {
            return FrameDocumentClassicParserResumeApplication::skipped(
                FrameDocumentClassicParserResumeSkipReason::MissingLiveParser,
            );
        };
        let parser_was_suspended_for_classic_script = matches!(
            entry.suspension_cause(),
            Some(
                ParserSuspensionCause::ParserClassicSource { .. }
                    | ParserSuspensionCause::ParserClassicStylesheets { .. }
            )
        );
        if parser_was_suspended_for_classic_script
            && self
                .frame_parser_classic_scripts
                .has_current_parser_blocking_script(owner)
        {
            if let Some(work) =
                self.take_child_classic_script_scheduler_work_for_current_document(child_handle)
            {
                self.child_document_parsers.replace(owner, entry);
                return FrameDocumentClassicParserResumeApplication::resumed(Some(work));
            }
            let _ = self.queue_child_classic_script_source_load_task(child_handle);
            self.child_document_parsers.replace(owner, entry);
            return FrameDocumentClassicParserResumeApplication::resumed(None);
        }
        match entry.run_state() {
            DocumentParserRunState::Ready => {}
            DocumentParserRunState::Suspended { .. } => {
                let Some(permit) = entry.current_resume_permit() else {
                    self.child_document_parsers.replace(owner, entry);
                    return FrameDocumentClassicParserResumeApplication::skipped(
                        FrameDocumentClassicParserResumeSkipReason::StaleParserSuspension,
                    );
                };
                if !entry.resume(permit) {
                    self.child_document_parsers.replace(owner, entry);
                    return FrameDocumentClassicParserResumeApplication::skipped(
                        FrameDocumentClassicParserResumeSkipReason::StaleParserSuspension,
                    );
                }
            }
            DocumentParserRunState::Pumping { .. }
            | DocumentParserRunState::Finishing
            | DocumentParserRunState::Finished
            | DocumentParserRunState::Stopped(_) => {
                self.child_document_parsers.replace(owner, entry);
                return FrameDocumentClassicParserResumeApplication::skipped(
                    FrameDocumentClassicParserResumeSkipReason::StaleParserSuspension,
                );
            }
        }
        let document_handle = snapshot.document_handle;
        let outcome =
            self.drive_live_child_document_parser(scope, child_handle, document_handle, &mut entry);
        match outcome {
            ParserProgress::ReadyToFinish => {
                self.finish_and_queue_live_child_document_parser(
                    scope,
                    child_handle,
                    owner,
                    document_handle,
                    entry,
                );
                FrameDocumentClassicParserResumeApplication::resumed(None)
            }
            ParserProgress::WaitingForInput => {
                self.child_document_parsers.replace(owner, entry);
                FrameDocumentClassicParserResumeApplication::resumed(None)
            }
            ParserProgress::BlockedOnParserScript { ready_work } => {
                self.child_document_parsers.replace(owner, entry);
                FrameDocumentClassicParserResumeApplication::resumed(ready_work.map(|work| *work))
            }
            ParserProgress::BlockedOnStylesheetPause => {
                self.child_document_parsers.replace(owner, entry);
                FrameDocumentClassicParserResumeApplication::resumed(None)
            }
            ParserProgress::Stopped => FrameDocumentClassicParserResumeApplication::resumed(None),
        }
    }

    pub(crate) fn resume_live_child_document_parser_for_classic_execution(
        &mut self,
        child_handle: DomHandle,
        task_owner: FrameDocumentTaskOwner,
        script_handle: DomHandle,
    ) -> bool {
        if self.current_child_document_task_owner(child_handle) != Some(task_owner) {
            return false;
        }
        let owner = task_owner.document_owner();
        let Some(mut entry) = self.child_document_parsers.take(owner) else {
            return false;
        };
        let resumed = match entry.run_state() {
            // Source completion may already have consumed the exact permit
            // while promoting ready scheduler work. The current task owner and
            // realm gate still authorize this parser execution.
            DocumentParserRunState::Ready => true,
            DocumentParserRunState::Suspended { .. }
                if matches!(
                    entry.suspension_cause(),
                    Some(ParserSuspensionCause::ParserClassicSource { script }
                        | ParserSuspensionCause::ParserClassicStylesheets { script })
                        if script == script_handle
                ) =>
            {
                entry
                    .current_resume_permit()
                    .is_some_and(|permit| entry.resume(permit))
            }
            DocumentParserRunState::Pumping { .. }
            | DocumentParserRunState::Suspended { .. }
            | DocumentParserRunState::Finishing
            | DocumentParserRunState::Finished
            | DocumentParserRunState::Stopped(_) => false,
        };
        self.child_document_parsers.replace(owner, entry);
        resumed
    }
}
