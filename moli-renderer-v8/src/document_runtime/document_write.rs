use super::script_scheduling::DocumentWriteCurrentScriptEventBehavior;
use super::*;
use crate::document_script_scheduler::{
    DocumentScriptExecutionLane, MainParserAsyncModuleAdmission, PageOwnedDocumentScriptWork,
};
use crate::dom::native::DomStringValue;
use crate::frame_owner_model::MainDocumentScriptLoadDelayKind;
use crate::host::{ScriptEventKind, ScriptEventTask};
use crate::live_document_parser::LiveDocumentParserOwner;
use crate::parser::{
    DocumentStream, ParserPumpStep, ParserScriptHandoff, ParserYield, PreparedImportMap,
    PreparedImportMapSource,
};
use crate::planning::SharedScriptSourceLoad;
use crate::stylesheet_blocking::DocumentBlockingStylesheetSignature;
use crate::types::{ScriptKind, ScriptMode};
use html5ever::tree_builder::QuirksMode;
use moli_parser::{
    HtmlFragmentContext, HtmlFragmentStream, HtmlSanitizer, InvalidFragmentStreamReference,
    ParserDomMutation, ParserDomMutationConsumer, ParserDomReadConsumer,
    ParserElementCreationConsumer, ParserElementCreationRequest, ParserMutationEffectConsumer,
    ParserPumpOutcome, XmlFragmentParseError, XmlParser,
};
use std::collections::HashSet;
use tracing::debug;

mod windowless;
pub(super) use windowless::WindowlessDocumentParserState;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FragmentPurpose {
    Range,
    Insertion,
}

struct DocumentWriteParserPumpStep {
    outcome: ParserPumpOutcome,
}

enum DocumentWriteParserPumpInput<'a> {
    Inserted(&'a str),
    Ordinary(&'a str),
    QueuedOrBuffered,
}

struct DocumentWriteParserMutationOwner<'a, 'scope, 'pin> {
    runtime: &'a mut DocumentRuntime,
    scope: &'a mut v8::PinScope<'scope, 'pin>,
    host_ptr: *mut PageScriptHost,
    target: DocumentWriteParserMutationTarget,
}

#[derive(Clone, Copy)]
enum DocumentWriteParserMutationTarget {
    LiveDocument,
    LiveFragment,
    WindowlessDocument {
        owner_document: DomHandle,
    },
    DetachedFragment {
        run_scripts: bool,
        registry: custom_elements::CustomElementRegistryAssociation,
    },
}

impl DocumentWriteParserMutationOwner<'_, '_, '_> {
    fn targets_live_document(&self) -> bool {
        matches!(self.target, DocumentWriteParserMutationTarget::LiveDocument)
    }
}

impl LiveDocumentParserOwner for DocumentWriteParserMutationOwner<'_, '_, '_> {}

impl ParserMutationEffectConsumer for DocumentWriteParserMutationOwner<'_, '_, '_> {
    fn update_html_parser_open_elements(
        &mut self,
        document: DomHandle,
        elements: &mut dyn Iterator<Item = DomHandle>,
    ) {
        if matches!(self.target, DocumentWriteParserMutationTarget::LiveDocument) {
            unsafe { &mut *self.host_ptr }.update_html_parser_open_elements(document, elements);
        }
    }

    fn adjust_throw_on_dynamic_markup_insertion_counter(
        &mut self,
        document: DomHandle,
        entering: bool,
    ) {
        self.runtime
            .adjust_throw_on_dynamic_markup_insertion_counter(document, entering);
    }

    fn consume_parser_mutation_effects(&mut self, effects: DomMutationEffects) {
        if matches!(
            self.target,
            DocumentWriteParserMutationTarget::DetachedFragment { .. }
        ) {
            return;
        }
        self.runtime
            .apply_parser_stream_mutation_effects_to_live_dom_host(
                self.scope,
                self.host_ptr,
                effects,
            );
    }
    fn finish_parser_dom_mutations(&mut self) -> std::ops::ControlFlow<()> {
        if matches!(self.target, DocumentWriteParserMutationTarget::LiveFragment) {
            // Fragment insertion can supply a target while the document parser
            // is suspended. The fragment has a separate parser stack.
            unsafe { &mut *self.host_ptr }.reprocess_pending_expect_links(None);
        }
        if matches!(
            self.target,
            DocumentWriteParserMutationTarget::LiveDocument
                | DocumentWriteParserMutationTarget::LiveFragment
        ) {
            self.runtime
                .run_pending_parser_post_step_runtime_work(self.scope, self.host_ptr);
        }
        std::ops::ControlFlow::Continue(())
    }
}

impl ParserDomReadConsumer for DocumentWriteParserMutationOwner<'_, '_, '_> {
    fn has_customized_template_definition(
        &mut self,
        template: DomHandle,
        parent: DomHandle,
    ) -> bool {
        let registry = match self.target {
            DocumentWriteParserMutationTarget::DetachedFragment { registry, .. } => Some(registry),
            _ => None,
        };
        // SAFETY: the parser owner keeps its page host alive throughout this read.
        unsafe { &*self.host_ptr }.has_customized_template_definition(template, parent, registry)
    }

    fn plan_html_content_patch(
        &mut self,
        scope: DomHandle,
        name: &str,
    ) -> Option<moli_dom::native::HtmlContentPatchPlan> {
        self.runtime.dom_host().plan_html_content_patch(scope, name)
    }

    fn stylesheet_media_matches(&mut self, media: &str) -> bool {
        self.runtime.stylesheet_media_matches(media)
    }

    fn node_exists(&mut self, node_id: DomHandle) -> bool {
        self.runtime.parser_runtime_dom_node_exists(node_id)
    }

    fn is_connected(&mut self, node_id: DomHandle) -> bool {
        self.runtime.parser_runtime_dom_is_connected(node_id)
    }

    fn is_text_node(&mut self, node_id: DomHandle) -> bool {
        self.runtime.parser_runtime_dom_is_text_node(node_id)
    }

    fn owner_document(&mut self, node_id: DomHandle) -> Option<DomHandle> {
        self.runtime.parser_runtime_dom_owner_document(node_id)
    }

    fn parent_node(&mut self, node_id: DomHandle) -> Option<DomHandle> {
        self.runtime.parser_runtime_dom_parent_node(node_id)
    }

    fn previous_sibling(&mut self, node_id: DomHandle) -> Option<DomHandle> {
        self.runtime.parser_runtime_dom_previous_sibling(node_id)
    }

    fn last_child(&mut self, node_id: DomHandle) -> Option<DomHandle> {
        self.runtime.parser_runtime_dom_last_child(node_id)
    }

    fn child_handles(&mut self, node_id: DomHandle) -> Vec<DomHandle> {
        self.runtime.parser_runtime_dom_child_handles(node_id)
    }

    fn document_order_script_handles(&mut self, document_handle: DomHandle) -> Vec<DomHandle> {
        self.runtime
            .parser_runtime_dom_document_order_script_handles(document_handle)
    }

    fn document_order_stylesheet_candidate_handles_before(
        &mut self,
        document_handle: DomHandle,
        stop_at: Option<DomHandle>,
    ) -> Vec<DomHandle> {
        self.runtime
            .parser_runtime_dom_document_order_stylesheet_candidate_handles_before(
                document_handle,
                stop_at,
            )
    }

    fn document_element_handle_for_document(
        &mut self,
        document_handle: DomHandle,
    ) -> Option<DomHandle> {
        self.runtime
            .dom_host()
            .dom()
            .document_element_handle_for_document(document_handle)
    }

    fn document_body_handle_for_document(
        &mut self,
        document_handle: DomHandle,
    ) -> Option<DomHandle> {
        self.runtime
            .parser_runtime_dom_document_body_handle_for_document(document_handle)
    }

    fn document_base_url(&mut self, document_handle: DomHandle) -> Option<url::Url> {
        self.runtime
            .parser_runtime_dom_document_base_url(document_handle)
    }

    fn template_contents_handle(&mut self, node_id: DomHandle) -> Option<DomHandle> {
        self.runtime
            .parser_runtime_dom_template_contents_handle(node_id)
    }

    fn is_html_element_named(&mut self, node_id: DomHandle, local_name: &str) -> bool {
        self.runtime
            .parser_runtime_dom_is_html_element_named(node_id, local_name)
    }

    fn is_external_async_classic_candidate(&mut self, node_id: DomHandle) -> bool {
        self.runtime
            .parser_runtime_dom_is_external_async_classic_candidate(node_id)
    }

    fn parser_script_read(&mut self, node_id: DomHandle) -> Option<crate::ParserScriptRead> {
        self.runtime.parser_runtime_dom_parser_script_read(node_id)
    }

    fn stylesheet_element(&mut self, node_id: DomHandle) -> Option<crate::StylesheetElementRead> {
        self.runtime.parser_runtime_dom_stylesheet_element(node_id)
    }

    fn child_text_content(&mut self, node_id: DomHandle) -> String {
        self.runtime.parser_runtime_dom_child_text_content(node_id)
    }
}

impl ParserDomMutationConsumer for DocumentWriteParserMutationOwner<'_, '_, '_> {
    fn parser_template_contents_owner_document(&mut self, document: DomHandle) -> DomHandle {
        self.runtime
            .dom_host_mut_for_active_parser_step()
            .parser_template_contents_owner_document(document)
    }

    fn apply_parser_dom_mutation(&mut self, mutation: ParserDomMutation) -> Option<DomHandle> {
        if matches!(
            self.target,
            DocumentWriteParserMutationTarget::DetachedFragment { .. }
        ) {
            let _ = mutation
                .apply_to_detached_dom_host(self.runtime.dom_host_mut_for_active_parser_step());
            return None;
        }
        let live_fragment = matches!(self.target, DocumentWriteParserMutationTarget::LiveFragment);
        self.runtime.apply_parser_dom_mutation_to_live_dom_host(
            self.scope,
            self.host_ptr,
            mutation,
            live_fragment,
        )
    }

    fn prepare_script_after_child_insertion(&mut self, script: DomHandle) {
        self.runtime
            .prepare_script_after_parser_child_insertion(self.scope, self.host_ptr, script);
    }

    fn create_element_for_document_without_attributes(
        &mut self,
        document_handle: DomHandle,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> DomHandle {
        self.runtime
            .create_element_for_document_without_attributes_in_live_dom_host(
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
        self.runtime
            .create_parser_element_with_name_in_live_dom_host(construction, document_handle, name)
    }

    fn create_parser_element_for_document_without_attributes(
        &mut self,
        construction: &moli_dom::native::ParserConstruction,
        document_handle: DomHandle,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> DomHandle {
        self.runtime
            .create_parser_element_for_document_without_attributes_in_live_dom_host(
                construction,
                document_handle,
                local_name,
                namespace,
                prefix,
            )
    }

    fn add_attrs_if_missing_for_parser(
        &mut self,
        node_id: DomHandle,
        attrs: moli_dom::native::ParserAttributes,
    ) {
        // New live elements register handlers on insertion. A merge into an
        // existing connected body has no insertion follow-up; detached fragment
        // and windowless parser attributes need admission in their original
        // Document's relevant global before later connection or adoption.
        let window_handlers = if matches!(
            self.target,
            DocumentWriteParserMutationTarget::DetachedFragment { .. }
                | DocumentWriteParserMutationTarget::WindowlessDocument { .. }
        ) || self.runtime.dom_host().is_connected(node_id)
        {
            crate::native_bridge::element::ParserAddedEventHandlers::capture(
                self.runtime.dom_host(),
                node_id,
                &attrs,
            )
        } else {
            None
        };
        self.runtime
            .add_attrs_if_missing_for_parser_in_live_dom_host(node_id, attrs);
        if matches!(
            self.target,
            DocumentWriteParserMutationTarget::DetachedFragment {
                run_scripts: true,
                ..
            }
        ) {
            let dom = self.runtime.dom_host_mut_for_active_parser_step();
            if let Some(script) = dom
                .node(node_id)
                .and_then(Node::as_element)
                .filter(|element| element.is_script_element())
            {
                // These scripts are prepared on insertion into the document.
                let force_async = !script.has_attribute("async");
                dom.set_script_parser_inserted_for_prepare(node_id, false);
                dom.set_script_force_async(node_id, force_async);
            }
        }
        if let Some(handlers) = window_handlers {
            handlers.initialize(self.scope, self.host_ptr);
        }
    }

    fn apply_parser_registry_association(
        &mut self,
        association: crate::parser::ParserCustomElementRegistryAssociation,
    ) -> bool {
        custom_elements::apply_parser_created_registry_associations(self.host_ptr, &[association]);
        true
    }

    fn create_text_node(&mut self, document_handle: DomHandle, text: String) -> DomHandle {
        self.runtime
            .dom_host_mut_for_active_parser_step()
            .create_text_node_for_document(document_handle, text)
    }

    fn create_comment(&mut self, document_handle: DomHandle, text: String) -> DomHandle {
        self.runtime
            .dom_host_mut_for_active_parser_step()
            .create_comment_for_document(document_handle, &text)
    }

    fn create_processing_instruction(
        &mut self,
        document_handle: DomHandle,
        target: String,
        data: String,
    ) -> DomHandle {
        self.runtime
            .dom_host_mut_for_active_parser_step()
            .create_processing_instruction_for_document(document_handle, &target, &data)
    }

    fn create_cdata_section(&mut self, document_handle: DomHandle, data: String) -> DomHandle {
        self.runtime
            .dom_host_mut_for_active_parser_step()
            .create_cdata_section_for_document(document_handle, &data)
    }

    fn create_document_type(
        &mut self,
        document_handle: DomHandle,
        name: String,
        public_id: String,
        system_id: String,
    ) -> DomHandle {
        self.runtime
            .dom_host_mut_for_active_parser_step()
            .create_document_type_for_document(document_handle, &name, &public_id, &system_id)
    }

    fn prepend_text_to_text_node(
        &mut self,
        node_id: DomHandle,
        text: String,
    ) -> DomMutationEffects {
        self.runtime
            .prepend_text_to_text_node_in_live_dom_host(node_id, text)
    }

    fn append_text_to_text_node(&mut self, node_id: DomHandle, text: String) -> DomMutationEffects {
        self.runtime
            .append_text_to_text_node_in_live_dom_host(node_id, text)
    }

    fn push_parse_error(&mut self, error: String) {
        if matches!(self.target, DocumentWriteParserMutationTarget::LiveDocument) {
            self.runtime.push_parse_error_in_live_dom_host(error);
        }
    }

    fn set_html_quirks_mode_for_parser(&mut self, quirks_mode: QuirksMode) {
        if self.targets_live_document() {
            self.runtime
                .set_html_quirks_mode_for_parser_in_live_dom_host(quirks_mode);
        } else if let DocumentWriteParserMutationTarget::WindowlessDocument { owner_document } =
            self.target
        {
            self.runtime
                .dom_host_mut_for_active_parser_step()
                .set_html_quirks_mode_for_parser_document(owner_document, quirks_mode);
        }
    }

    fn mark_script_already_started_for_parser(&mut self, node_id: DomHandle) {
        self.runtime
            .mark_script_already_started_for_parser_in_live_dom_host(node_id);
    }

    fn mark_unclosed_form_control_for_parser(&mut self, node_id: DomHandle) {
        let _ = self
            .runtime
            .dom_host_mut()
            .set_blocks_form_submission(node_id, true);
    }

    fn finish_parsing_children(
        &mut self,
        construction: &moli_dom::native::ParserConstruction,
        node_id: DomHandle,
    ) {
        if matches!(
            self.target,
            DocumentWriteParserMutationTarget::DetachedFragment { .. }
        ) {
            construction.finish_children_without_runtime(self.runtime.dom_host_mut(), node_id);
            return;
        }
        let effects = construction.finish_children(self.runtime.dom_host_mut(), node_id);
        self.consume_parser_mutation_effects(effects);
        if matches!(
            self.target,
            DocumentWriteParserMutationTarget::WindowlessDocument { .. }
        ) && self.runtime.dom_host.is_script_element(node_id)
        {
            // Windowless document.write has no execution handoff. It must still
            // prepare completed scripts so a later adoption cannot revive them.
            // Empty or unsupported scripts retain the loader's early bailout.
            let (_, decision) = crate::host::ScriptElementLoader::prepare(
                &mut self.runtime.dom_host,
                node_id,
                crate::host::ScriptElementLoaderOptions::with_scripting_enabled(false),
            )
            .into_parts();
            if let crate::host::RuntimeScriptStartDecision::Skip {
                commit_start: true, ..
            } = decision
            {
                let _ = self
                    .runtime
                    .dom_host
                    .set_script_already_started(node_id, true);
            }
        }
    }

    fn maybe_clone_an_option_into_selectedcontent(&mut self, node_id: DomHandle) {
        let _ = self
            .runtime
            .sync_selectedcontents_after_parser_option_finished(self.scope, self.host_ptr, node_id);
    }

    fn attach_declarative_shadow_for_parser(
        &mut self,
        host_id: DomHandle,
        template_id: DomHandle,
        attrs: Vec<crate::dom::native::Attribute>,
    ) -> bool {
        let effects = self
            .runtime
            .attach_declarative_shadow_for_parser_in_live_dom_host(host_id, template_id, attrs);
        let attached = effects.did_change();
        if !effects.style().focus_state_changes().is_empty() {
            self.consume_parser_mutation_effects(effects);
        }
        if attached
            && self.runtime.dom_host().is_connected(host_id)
            && let Some(root) = self.runtime.dom_host().shadow_root_handle(host_id)
        {
            crate::native_bridge::element::initialize_declarative_adopted_style_sheets(
                self.scope,
                unsafe { &mut *self.host_ptr },
                root,
            );
        }
        attached
    }

    fn associate_parser_form_owner(&mut self, target: DomHandle, form: DomHandle) -> bool {
        self.runtime
            .associate_parser_form_owner_in_live_dom_host(target, form)
    }
}

impl ParserElementCreationConsumer for DocumentWriteParserMutationOwner<'_, '_, '_> {
    fn create_parser_element(
        &mut self,
        request: ParserElementCreationRequest<'_>,
    ) -> Option<DomHandle> {
        let runtime = &mut *self.runtime;
        let create_candidate = |document_handle, local_name, namespace, prefix| {
            runtime.create_parser_element_for_document_without_attributes_in_live_dom_host(
                request.construction,
                document_handle,
                local_name,
                namespace,
                prefix,
            )
        };
        if matches!(self.target, DocumentWriteParserMutationTarget::LiveFragment) {
            return custom_elements::create_and_enqueue_fragment_parser_custom_element(
                self.scope,
                self.host_ptr,
                &request,
                create_candidate,
            );
        }
        custom_elements::create_and_construct_parser_custom_element_direct_for_document(
            self.scope,
            self.host_ptr,
            request.document_handle,
            request.local_name,
            request.namespace,
            request.prefix,
            request.attributes,
            request.intended_parent,
            create_candidate,
        )
    }
}

// This slice groups the HTML-fragment and document.write-adjacent paths.
//
// The reason to isolate it as one unit is that these entrypoints all sit at the boundary between:
// - parsing HTML into a parser-owned fragment or document.write stream
// - applying produced nodes through the runtime mutation owner
// - running the follow-up effects that fragment insertion or document.write can trigger
//
// It is still intentionally *not* the general DOM-mutation facade. Plain append/insert/remove
// commands stay in `document_runtime.rs` for now. This keeps the file boundary aligned with
// "HTML string -> parser output -> document.write/fragment effects" rather than mixing two different
// mutation models in one refactor slice.
impl DocumentRuntime {
    pub(crate) fn document_write_stream_is_open(&self) -> bool {
        self.root_document_parser
            .as_ref()
            .is_some_and(|parser| parser.lifetime() == DocumentParserLifetime::Open)
    }

    pub(crate) fn close_root_document_parser_stream(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
    ) -> bool {
        let Some(parser) = self.root_document_parser.as_mut() else {
            return false;
        };
        if parser.lifetime() == DocumentParserLifetime::Open {
            parser.request_close();
        }
        let _ = self.finish_root_document_parser_stream_if_ready(scope, host_ptr);
        true
    }

    fn finish_root_document_parser_stream_if_ready(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
    ) -> bool {
        if self
            .root_document_parser
            .as_ref()
            .is_none_or(|parser| parser.lifetime() != DocumentParserLifetime::Closing)
            || self.has_pending_document_write_parser_blocking_work()
            || self
                .root_document_parser
                .as_ref()
                .is_some_and(|parser| !parser.input_is_empty())
        {
            return false;
        }
        let parser = self
            .root_document_parser
            .as_mut()
            .expect("closing root parser existence was checked");
        // This is an actual attempt to end, not merely the earlier close/EOF
        // notification. If it overlaps a pump, suspension, or parser script,
        // retain that fact so the next owner boundary must explicitly admit
        // the delayed finish.
        parser.request_finish();
        let _ = parser.admit_delayed_finish_at_local_owner_boundary();
        if !parser.can_finish_now() {
            return false;
        }
        let owner = unsafe { &*host_ptr }.current_main_document_task_owner();
        let Some(mut parser) = self.root_document_parser.take() else {
            return false;
        };
        let finish_signals = self.with_dom_host_parse_step(|runtime| {
            let mut mutation_owner = DocumentWriteParserMutationOwner {
                runtime,
                scope,
                host_ptr,
                target: DocumentWriteParserMutationTarget::LiveDocument,
            };
            parser.finish(&mut mutation_owner)
        });
        custom_elements::apply_parser_created_registry_associations(
            host_ptr,
            &finish_signals.parser_created_registry_associations,
        );
        self.accept_document_write_parser_modulepreloads(
            scope,
            host_ptr,
            finish_signals.discovery_signals.preload_link_candidates,
        );
        self.accept_parser_stylesheet_inputs_in_current_scope(
            scope,
            host_ptr,
            &finish_signals.discovery_signals.stylesheet_inputs,
        );
        unsafe { &mut *host_ptr }.resync_child_browsing_contexts(scope);
        self.run_pending_parser_post_step_runtime_work(scope, host_ptr);
        self.style_source_document_sync_pending = true;
        if let Some(owner) = owner {
            self.finish_root_document_parser_lifecycle(scope, host_ptr, owner);
        }
        true
    }

    fn finish_root_document_parser_lifecycle(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    ) {
        let Some(action) = unsafe { &mut *host_ptr }.finish_current_main_document_parsing(owner)
        else {
            return;
        };
        self.clear_main_document_script_preload_store();
        if !unsafe { &mut *host_ptr }.apply_current_main_document_interactive_transition(action) {
            return;
        }
        // Reaching EOF updates readiness on the parser's current stack, including
        // document.close(). DCL and load still belong to their queued tasks.
        self.set_document_ready_state(DocumentReadyState::Interactive);
        unsafe { &*host_ptr }.sync_document_readiness_promises(scope, self.document_handle());
        unsafe { &mut *host_ptr }.clear_document_expect_links(self.document_handle());
        let Some(context) = unsafe { &*host_ptr }.page_default_context(scope) else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let handle = self.document_handle();
        if let Some(document) = unsafe { &mut *host_ptr }
            .native_bridge_mut()
            .wrap_handle(scope, host_ptr, handle)
            && let Ok(event) = crate::host::create_host_event(
                scope,
                "readystatechange",
                document.into(),
                document.into(),
                false,
                false,
            )
        {
            let _ = self.dispatch_public_event_best_effort(
                scope,
                host_ptr,
                EventTargetHandle::Node(handle),
                event,
                "main document parser interactive readiness",
            );
        }
        // A readiness listener may open a new stream on the same Document.
        if unsafe { &*host_ptr }.main_document_task_owner_is_current(owner) {
            self.queue_current_main_document_image_load_events(scope, host_ptr);
            self.queue_current_main_document_media_loads(scope, host_ptr);
        }
    }

    pub(crate) fn inner_html_document_handle(&self, handle: DomHandle) -> Option<DomHandle> {
        if self.dom_host().node(handle).is_some_and(Node::is_document) {
            Some(handle)
        } else {
            self.dom_host()
                .node(handle)
                .and_then(Node::owner_document)
                .or_else(|| Some(self.dom_host().document_handle()))
        }
    }

    pub(crate) fn fragment_context_custom_element_registry_association(
        &self,
        host_ptr: *mut PageScriptHost,
        context_handle: DomHandle,
    ) -> custom_elements::CustomElementRegistryAssociation {
        if self
            .dom_host()
            .node(context_handle)
            .is_some_and(|node| node.is_html_element_named("template"))
        {
            return custom_elements::CustomElementRegistryAssociation::Null;
        }
        unsafe { &*host_ptr }.effective_custom_element_registry_association(context_handle)
    }

    fn set_fragment_root_custom_element_registry_association(
        &mut self,
        host_ptr: *mut PageScriptHost,
        root: DomHandle,
        association: custom_elements::CustomElementRegistryAssociation,
    ) {
        if self.dom_host().node(root).is_some_and(|node| {
            node.is_document() || node.is_document_fragment() || node.is_element()
        }) {
            let host = unsafe { &mut *host_ptr };
            // Preserve a registry opt-out when the node leaves the parser's synthetic root.
            if host.custom_element_registry_association(root)
                != Some(custom_elements::CustomElementRegistryAssociation::Null)
                && !host
                    .dom_host()
                    .node_keeps_custom_element_registry_null(root)
                && host.effective_custom_element_registry_association(root) != association
            {
                host.set_custom_element_registry_association(root, association);
            }
        }
    }

    fn build_html_fragment(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        context_handle: Option<DomHandle>,
        html: &str,
        run_scripts: bool,
        purpose: FragmentPurpose,
        allow_declarative_shadow_roots: bool,
        sanitizer: Option<HtmlSanitizer>,
    ) -> Option<DomHandle> {
        let first_node_index = self.dom_host().dom().len();
        let host = unsafe { &*host_ptr };
        let scripting_enabled = context_handle.map_or_else(
            || host.document_scripting_enabled(document_handle),
            |context| host.node_document_scripting_enabled(context),
        );
        let parser = HtmlParser::with_scripting_enabled(scripting_enabled);
        // Tokenization uses the host of a ShadowRoot, while the registry
        // comes from the actual fragment context.
        let parsing_context = context_handle
            .map(|context| self.dom_host().shadow_root_host(context).unwrap_or(context));
        let context_node = parsing_context.and_then(|element| self.dom_host().node(element));
        let mut context = match (parsing_context, context_node.and_then(Node::as_element)) {
            (Some(id), Some(element)) => HtmlFragmentContext::from_element(id, element),
            _ => HtmlFragmentContext::new(parsing_context, "http://www.w3.org/1999/xhtml", "body"),
        }
        .with_script_execution(run_scripts);
        if let Some(sanitizer) = sanitizer {
            context = context.with_sanitizer(sanitizer);
        }
        let is_frameset_context = context_node
            .and_then(Node::as_element)
            .is_some_and(|element| {
                element.namespace() == "http://www.w3.org/1999/xhtml"
                    && element.local_name().eq_ignore_ascii_case("frameset")
            });
        let registry_association = match context_handle {
            Some(element) => {
                self.fragment_context_custom_element_registry_association(host_ptr, element)
            }
            None => unsafe { &*host_ptr }
                .default_custom_element_registry_association_for_document(document_handle),
        };
        let fragment = self.create_document_fragment_for_document(document_handle);
        let finish_signals = self.with_dom_host_parse_step(|runtime| {
            let mut mutation_owner = DocumentWriteParserMutationOwner {
                runtime,
                scope,
                host_ptr,
                target: DocumentWriteParserMutationTarget::DetachedFragment {
                    run_scripts,
                    registry: registry_association,
                },
            };
            parser.parse_fragment_into_live_dom(
                mutation_owner.runtime.document_url().clone(),
                fragment,
                document_handle,
                context,
                html,
                &mut mutation_owner,
                allow_declarative_shadow_roots,
            )
        });
        // The parser already linked the final roots into this detached
        // fragment. Save the next sibling before filtering a frameset child.
        let mut next = self.dom_host().first_child(fragment);
        while let Some(child) = next {
            next = self.dom_host().next_sibling(child);
            if is_frameset_context && self.dom_host().is_html_element_named(child, "template") {
                let _ = self.dom_host_mut().remove_child(fragment, child);
                continue;
            }
            self.set_fragment_root_custom_element_registry_association(
                host_ptr,
                child,
                registry_association,
            );
            if !run_scripts {
                self.dom_host_mut()
                    .set_subtree_script_already_started(child, true);
            }
        }
        custom_elements::apply_parser_created_registry_associations(
            host_ptr,
            &finish_signals.parser_created_registry_associations,
        );
        self.finish_fragment_parsing(scope, host_ptr, fragment, purpose, first_node_index)
    }

    fn finish_fragment_parsing(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        fragment: DomHandle,
        purpose: FragmentPurpose,
        first_node_index: usize,
    ) -> Option<DomHandle> {
        if purpose == FragmentPurpose::Range {
            // Constructors can move siblings. Snapshot the upgrade order
            // only for callers that upgrade before returning the fragment.
            let fragment_roots = self.dom_host().child_handles(fragment).collect::<Vec<_>>();
            let upgraded =
                custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
                    for root in fragment_roots {
                        if !custom_elements::upgrade_subtree_if_defined(scope, host_ptr, root) {
                            return false;
                        }
                    }
                    true
                });
            if !upgraded {
                return None;
            }
        }
        unsafe { &mut *host_ptr }.capture_node_creation_stack_traces_since(scope, first_node_index);
        Some(fragment)
    }

    pub(crate) fn build_range_contextual_fragment(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        context_handle: Option<DomHandle>,
        markup: &DomStringValue,
    ) -> Result<Option<DomHandle>, XmlFragmentParseError> {
        self.build_fragment_from_markup(
            scope,
            host_ptr,
            document_handle,
            context_handle,
            markup,
            FragmentPurpose::Range,
        )
    }

    pub(crate) fn build_editing_fragment(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        context_handle: DomHandle,
        markup: &str,
        sanitizer: Option<HtmlSanitizer>,
    ) -> Option<DomHandle> {
        let fragment = self.build_html_fragment(
            scope,
            host_ptr,
            document_handle,
            Some(context_handle),
            markup,
            false,
            FragmentPurpose::Insertion,
            false,
            sanitizer,
        )?;
        // Drop document-level metadata from pasted content before connecting
        // the fragment to the editing host.
        let dom = self.dom_host_mut();
        let mut pending = dom.child_handles(fragment).collect::<Vec<_>>();
        while let Some(child) = pending.pop() {
            let Some(element) = dom.node(child).and_then(Node::as_element) else {
                continue;
            };
            if matches!(
                (element.namespace(), element.local_name()),
                (
                    "http://www.w3.org/1999/xhtml",
                    "base" | "link" | "meta" | "style" | "title"
                ) | ("http://www.w3.org/2000/svg", "style")
            ) {
                let parent = dom.parent_node(child)?;
                dom.remove_child_without_mutation_effects(parent, child);
            } else {
                pending.extend(dom.child_handles(child));
            }
        }
        Some(fragment)
    }

    fn build_fragment_from_markup(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        context_handle: Option<DomHandle>,
        markup: &DomStringValue,
        purpose: FragmentPurpose,
    ) -> Result<Option<DomHandle>, XmlFragmentParseError> {
        let Some(is_html_document) = self
            .dom_host()
            .node_document_is_html_document(document_handle)
        else {
            return Ok(None);
        };
        if !is_html_document {
            let context_handle = context_handle
                .unwrap_or_else(|| self.create_fragment_body_context(document_handle));
            return self.build_xml_fragment(
                scope,
                host_ptr,
                document_handle,
                context_handle,
                markup,
                purpose,
            );
        }
        Ok(self.build_html_fragment(
            scope,
            host_ptr,
            document_handle,
            context_handle,
            markup.as_str_lossy(),
            purpose == FragmentPurpose::Range,
            purpose,
            false,
            None,
        ))
    }

    fn build_xml_fragment(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        context_handle: DomHandle,
        markup: &DomStringValue,
        purpose: FragmentPurpose,
    ) -> Result<Option<DomHandle>, XmlFragmentParseError> {
        let parsing_context = self
            .dom_host()
            .shadow_root_host(context_handle)
            .unwrap_or(context_handle);
        let parsed = XmlParser.parse_fragment(self.dom_host(), parsing_context, markup)?;
        let first_node_index = self.dom_host().dom().len();
        let registry_association =
            self.fragment_context_custom_element_registry_association(host_ptr, context_handle);
        let fragment = self.create_document_fragment_for_document(document_handle);
        let mut roots = parsed.children().iter().copied();
        let mut promoted = Vec::new();
        while let Some(source) = promoted.pop().or_else(|| roots.next()) {
            // XML parsing retains document wrappers. For createContextualFragment,
            // promote their children in tree order before importing or upgrading
            // any roots. Descendants of retained elements stay inside them.
            if purpose == FragmentPurpose::Range
                && let Some(element) = parsed.document().element(source)
                && matches!(
                    (element.namespace(), element.local_name()),
                    ("http://www.w3.org/1999/xhtml", "html" | "head" | "body")
                )
            {
                promoted.extend(parsed.document().child_ids_reversed(source));
                continue;
            }
            let Some(child) = self.dom_host_mut().import_foreign_node(
                document_handle,
                parsed.document(),
                source,
                true,
            ) else {
                return Ok(None);
            };
            if !self
                .dom_host_mut()
                .append_child_without_mutation_effects(fragment, child)
            {
                return Ok(None);
            }
            self.set_fragment_root_custom_element_registry_association(
                host_ptr,
                child,
                registry_association,
            );
        }
        Ok(self.finish_fragment_parsing(scope, host_ptr, fragment, purpose, first_node_index))
    }

    fn build_html_insertion_fragment(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        context_handle: DomHandle,
        html: &str,
        sanitizer: Option<HtmlSanitizer>,
        run_scripts: bool,
    ) -> Option<DomHandle> {
        self.build_html_fragment(
            scope,
            host_ptr,
            document_handle,
            Some(context_handle),
            html,
            run_scripts,
            FragmentPurpose::Insertion,
            true,
            sanitizer,
        )
    }

    fn is_template_contents_fragment(&self, handle: DomHandle) -> bool {
        let Some(fragment) = self
            .dom_host()
            .node(handle)
            .and_then(Node::as_document_fragment)
        else {
            return false;
        };
        let Some(host) = fragment.host() else {
            return false;
        };
        // Parser-only template nodes can alias a declarative ShadowRoot.
        // The fragment's actual host distinguishes it from template contents
        // without scanning every node in the arena.
        self.dom_host()
            .node(host)
            .and_then(Node::as_element)
            .and_then(|element| element.template_contents())
            == Some(handle)
    }

    fn enqueue_parsed_fragment_upgrades(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_parent: DomHandle,
        fragment: DomHandle,
    ) {
        if self.is_template_contents_fragment(insertion_parent)
            || unsafe { &*host_ptr }.custom_elements_subtree_lifecycle_quiescent()
        {
            return;
        }
        custom_elements::enqueue_fragment_upgrade_reactions(scope, host_ptr, fragment);
    }

    pub(crate) fn set_inner_html(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        html: &DomStringValue,
    ) -> Result<bool, XmlFragmentParseError> {
        let context = handle;
        let target = self
            .dom_host()
            .node(handle)
            .and_then(Node::as_element)
            .and_then(|element| element.template_contents())
            .unwrap_or(handle);
        let Some(document_handle) = self.inner_html_document_handle(target) else {
            return Ok(false);
        };
        let empty_html_context_creates_document_wrappers = self
            .dom_host()
            .node(context)
            .is_some_and(|node| node.is_html_element_named("html"));
        if self
            .dom_host()
            .node_document_is_html_document(document_handle)
            == Some(true)
            && html.is_empty()
            && self.dom_host().child_handles(target).next().is_none()
            && !empty_html_context_creates_document_wrappers
        {
            return Ok(false);
        }
        let Some(fragment) = self.build_fragment_from_markup(
            scope,
            host_ptr,
            document_handle,
            Some(context),
            html,
            FragmentPurpose::Insertion,
        )?
        else {
            return Ok(false);
        };
        Ok(self.apply_parsed_html(
            scope,
            host_ptr,
            target,
            fragment,
            HtmlInsertionAction::ReplaceAll,
        ))
    }

    pub(crate) fn start_html_fragment_stream(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: &HtmlInsertionTarget,
        reference_child: Option<DomHandle>,
        sanitizer: Option<HtmlSanitizer>,
        run_scripts: bool,
    ) -> Option<HtmlFragmentStream> {
        let document_handle = self.inner_html_document_handle(target.parent)?;
        let parsing_context = self
            .dom_host()
            .shadow_root_host(target.context)
            .unwrap_or(target.context);
        let element = self.dom_host().node(parsing_context)?.as_element()?;
        let mut context = HtmlFragmentContext::from_element(parsing_context, element);
        if let Some(sanitizer) = sanitizer {
            context = context.with_sanitizer(sanitizer);
        }
        let host = unsafe { &*host_ptr };
        let scripting_enabled = host.node_document_scripting_enabled(parsing_context);
        let run_scripts = run_scripts && host.document_scripting_enabled(document_handle);
        let parser = HtmlParser::with_scripting_enabled(scripting_enabled);
        let registry =
            self.fragment_context_custom_element_registry_association(host_ptr, target.context);
        let final_url = host.document_url_for_handle(document_handle);
        let fragment = self.create_document_fragment_for_document(document_handle);
        Some(self.with_dom_host_parse_step(|runtime| {
            let mut owner = DocumentWriteParserMutationOwner {
                runtime,
                scope,
                host_ptr,
                target: DocumentWriteParserMutationTarget::DetachedFragment {
                    run_scripts: false,
                    registry,
                },
            };
            parser.start_fragment_stream(
                final_url,
                fragment,
                document_handle,
                context,
                target.parent,
                reference_child,
                run_scripts,
                &mut owner,
            )
        }))
    }

    pub(crate) fn enqueue_html_fragment_stream(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        stream: &HtmlFragmentStream,
        chunk: String,
    ) -> Result<(), InvalidFragmentStreamReference> {
        self.with_dom_host_parse_step(|runtime| {
            let mut owner = DocumentWriteParserMutationOwner {
                runtime,
                scope,
                host_ptr,
                target: DocumentWriteParserMutationTarget::LiveFragment,
            };
            stream.enqueue(chunk, &mut owner)
        })
    }

    pub(crate) fn pump_html_fragment_stream(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        stream: &HtmlFragmentStream,
    ) -> Result<ParserPumpStep, InvalidFragmentStreamReference> {
        let result = self.with_dom_host_parse_step(|runtime| {
            let mut owner = DocumentWriteParserMutationOwner {
                runtime,
                scope,
                host_ptr,
                target: DocumentWriteParserMutationTarget::LiveFragment,
            };
            stream.pump_next(&mut owner)
        });
        custom_elements::apply_parser_created_registry_associations(
            host_ptr,
            &stream.take_registry_associations(),
        );
        result
    }

    pub(crate) fn prepare_html_fragment_script(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        stream: &HtmlFragmentStream,
        request: moli_parser::ParserScriptPreparationRequest,
    ) -> ParserScriptHandoff {
        self.with_dom_host_parse_step(|runtime| {
            let mut owner = DocumentWriteParserMutationOwner {
                runtime,
                scope,
                host_ptr,
                target: DocumentWriteParserMutationTarget::LiveFragment,
            };
            stream.prepare_script(request, &mut owner)
        })
    }

    pub(crate) fn close_html_fragment_stream(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        stream: HtmlFragmentStream,
    ) -> Result<(), InvalidFragmentStreamReference> {
        let signals = self.with_dom_host_parse_step(|runtime| {
            let mut owner = DocumentWriteParserMutationOwner {
                runtime,
                scope,
                host_ptr,
                target: DocumentWriteParserMutationTarget::LiveFragment,
            };
            stream.close(&mut owner)
        })?;
        custom_elements::apply_parser_created_registry_associations(
            host_ptr,
            &signals.parser_created_registry_associations,
        );
        Ok(())
    }

    pub(crate) fn abort_html_fragment_stream(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        stream: HtmlFragmentStream,
    ) {
        let associations = self.with_dom_host_parse_step(|runtime| {
            let mut owner = DocumentWriteParserMutationOwner {
                runtime,
                scope,
                host_ptr,
                target: DocumentWriteParserMutationTarget::LiveFragment,
            };
            stream.abort(&mut owner)
        });
        custom_elements::apply_parser_created_registry_associations(host_ptr, &associations);
    }

    pub(crate) fn insert_parsed_html(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        target: HtmlInsertionTarget,
        html: &str,
        sanitizer: Option<HtmlSanitizer>,
        run_scripts: bool,
    ) -> bool {
        let Some(document_handle) = self.inner_html_document_handle(target.parent) else {
            return false;
        };
        let Some(fragment) = self.build_html_insertion_fragment(
            scope,
            host_ptr,
            document_handle,
            target.context,
            html,
            sanitizer,
            run_scripts,
        ) else {
            return false;
        };
        self.apply_parsed_html(scope, host_ptr, target.parent, fragment, target.action)
    }

    /// Queue upgrades for the parsed nodes before replacement queues
    /// disconnections. The outer reaction scope invokes them after mutation.
    fn apply_parsed_html(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        fragment: DomHandle,
        action: HtmlInsertionAction,
    ) -> bool {
        self.enqueue_parsed_fragment_upgrades(scope, host_ptr, parent, fragment);
        match action {
            HtmlInsertionAction::ReplaceAll => {
                (self.dom_host().first_child(fragment).is_some()
                    || self.dom_host().first_child(parent).is_some())
                    && self
                        .replace_all_children_with_html_fragment(scope, host_ptr, parent, fragment)
            }
            HtmlInsertionAction::InsertBefore(reference) => self
                .insert_html_fragment_child_appending_to_current_reaction_queue(
                    scope, host_ptr, parent, fragment, reference,
                ),
            HtmlInsertionAction::Replace(old_child) => self
                .replace_child_appending_to_current_reaction_queue(
                    scope, host_ptr, parent, fragment, old_child,
                ),
        }
    }

    pub(crate) fn set_outer_html(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        markup: &DomStringValue,
    ) -> Result<bool, XmlFragmentParseError> {
        let Some(parent) = self.dom_host().parent_node(handle) else {
            return Ok(false);
        };
        let Some(document_handle) = self.inner_html_document_handle(handle) else {
            return Ok(false);
        };
        if markup.is_empty()
            && self
                .dom_host()
                .node_document_is_html_document(document_handle)
                == Some(true)
        {
            return Ok(self.remove_child_appending_to_current_reaction_queue(
                scope, host_ptr, parent, handle,
            ));
        }
        let context = if self.dom_host().node(parent).is_some_and(Node::is_element) {
            parent
        } else {
            self.create_fragment_body_context(document_handle)
        };
        // Parsing can fail without disconnecting the old node or invoking its
        // lifecycle callbacks. Replacement begins only after a complete fragment.
        let Some(fragment) = self.build_fragment_from_markup(
            scope,
            host_ptr,
            document_handle,
            Some(context),
            markup,
            FragmentPurpose::Insertion,
        )?
        else {
            return Ok(false);
        };
        let added_children = self.dom_host().child_handles(fragment).collect::<Vec<_>>();
        let previous_sibling = self.dom_host().node(handle).and_then(Node::prev_sibling);
        let next_sibling = self.dom_host().node(handle).and_then(Node::next_sibling);
        let records_enabled = self.dom_host().mutation_records_enabled();
        self.enqueue_parsed_fragment_upgrades(scope, host_ptr, parent, fragment);
        if !self.remove_child_appending_to_current_reaction_queue(scope, host_ptr, parent, handle) {
            return Ok(false);
        }
        if added_children.is_empty() {
            return Ok(true);
        }
        let changed = self.insert_html_fragment_child_appending_to_current_reaction_queue(
            scope,
            host_ptr,
            parent,
            fragment,
            next_sibling,
        );
        if changed && records_enabled {
            crate::observer_runtime::coalesce_child_list_replacement_records(
                host_ptr,
                parent,
                &added_children,
                std::slice::from_ref(&handle),
                previous_sibling,
                next_sibling,
            );
        }
        Ok(changed)
    }

    fn create_fragment_body_context(&mut self, document_handle: DomHandle) -> DomHandle {
        self.dom_host_mut()
            .create_element_without_attributes_for_document(
                document_handle,
                "body".into(),
                "http://www.w3.org/1999/xhtml".into(),
                None,
            )
    }

    pub(crate) fn insert_adjacent_html(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        context_handle: DomHandle,
        markup: &DomStringValue,
        insert: impl FnOnce(
            &mut Self,
            &mut v8::PinScope<'_, '_>,
            *mut PageScriptHost,
            DomHandle,
        ) -> bool,
    ) -> Result<bool, XmlFragmentParseError> {
        let registry_association =
            self.fragment_context_custom_element_registry_association(host_ptr, context_handle);
        let context_is_element = self
            .dom_host()
            .node(context_handle)
            .is_some_and(Node::is_element);
        let context_is_html_root = self
            .dom_host()
            .node_document_is_html_document(document_handle)
            == Some(true)
            && self
                .dom_host()
                .node(context_handle)
                .is_some_and(|node| node.is_html_element_named("html"));
        let context_handle = if !context_is_element || context_is_html_root {
            let body = self.create_fragment_body_context(document_handle);
            self.set_fragment_root_custom_element_registry_association(
                host_ptr,
                body,
                registry_association,
            );
            body
        } else {
            context_handle
        };
        let Some(fragment) = self.build_fragment_from_markup(
            scope,
            host_ptr,
            document_handle,
            Some(context_handle),
            markup,
            FragmentPurpose::Insertion,
        )?
        else {
            return Ok(false);
        };
        self.enqueue_parsed_fragment_upgrades(scope, host_ptr, context_handle, fragment);
        Ok(insert(self, scope, host_ptr, fragment))
    }

    pub(crate) fn has_pending_document_write_external_script_load(&self) -> bool {
        self.document_write_external_script_fetch_target().is_some()
    }

    fn document_write_external_script_fetch_target(
        &self,
    ) -> Option<crate::types::DocumentWriteExternalScriptFetchTarget> {
        match &self.pending_parser_insertion()?.work {
            ParserInsertionWork::ExternalScript { target, .. } => Some(*target),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn pending_document_write_external_script_fetch_target(
        &self,
    ) -> Option<crate::types::DocumentWriteExternalScriptFetchTarget> {
        self.document_write_external_script_fetch_target()
    }

    pub(crate) fn has_document_write_external_script_fetch_target(
        &self,
        target: crate::types::DocumentWriteExternalScriptFetchTarget,
    ) -> bool {
        self.document_write_external_script_fetch_target() == Some(target)
            || self
                .document_write_script_preloads
                .values()
                .any(|preload| preload.target == target)
    }

    pub(crate) fn has_pending_document_write_parser_blocking_work(&self) -> bool {
        self.pending_parser_insertion().is_some()
    }

    pub(crate) fn has_unfinished_root_document_parser_stream(&self) -> bool {
        self.root_document_parser.is_some()
    }

    pub(crate) fn has_pending_document_write_stylesheet_blocked_script(&self) -> bool {
        self.pending_parser_insertion()
            .is_some_and(|pending| !pending.blocking_signatures.is_empty())
    }

    pub(crate) fn document_write_stylesheet_blocked_script_is_ready(&self) -> bool {
        self.pending_parser_insertion().is_some_and(|pending| {
            !pending.blocking_signatures.is_empty()
                && !self.has_pending_parser_script_blocking_stylesheet_signatures(
                    &pending.blocking_signatures,
                )
        })
    }

    fn allocate_document_write_external_script_load_id(&mut self) -> u64 {
        let load_id = self.next_document_write_external_script_load_id;
        self.next_document_write_external_script_load_id = self
            .next_document_write_external_script_load_id
            .checked_add(1)
            .expect("document.write external-script load id space exhausted");
        load_id
    }

    fn scan_document_write_script_preloads(
        &mut self,
        host_ptr: *mut PageScriptHost,
        html: &str,
        reset_scanner: bool,
    ) {
        // Match the class-precise script interception gates (phase-one
        // admission and scanned script preloads): speculative preloads are
        // skipped only when the Script class itself routes through the
        // protocol, not whenever interception is enabled for any class.
        if html.is_empty()
            || unsafe { &*host_ptr }
                .should_intercept_subresource(crate::types::SubresourceResourceType::Script)
        {
            return;
        }
        let Some(resource_loader) = self.current_document_resource_loader() else {
            return;
        };
        let request_client = resource_loader.request_client().clone();
        if reset_scanner || self.document_write_script_preload_scanner.is_none() {
            let initiator_url = self
                .dom_host
                .document_base_url()
                .unwrap_or_else(|| self.document_url().clone());
            self.document_write_script_preload_scanner = Some(Box::new(
                crate::runtime::IncrementalBufferedScriptPreloadScanner::new(initiator_url),
            ));
        }
        let requests = self
            .document_write_script_preload_scanner
            .as_mut()
            .expect("document-write preload scanner must be installed")
            .push_html(html);
        let completion_tx = unsafe { &*host_ptr }.resource_completion_sender();
        let document_character_set = self.document_character_set().to_owned();
        let Some(task_owner) = unsafe { &*host_ptr }.current_main_document_task_owner() else {
            return;
        };
        let document_url = self.document_url().clone();
        let document_allows_render_blocking = self
            .dom_host
            .dom()
            .document_allows_adding_render_blocking_elements(self.document_handle());
        for request in requests {
            if !request.is_parser_blocking_classic() {
                continue;
            }
            if self
                .script_element_request_csp_violation_with_request(
                    &request.url,
                    crate::content_security_policy::ContentSecurityPolicyScriptElementRequest {
                        nonce: request.fetch_metadata().nonce.as_deref(),
                        integrity: request.fetch_metadata().integrity.as_deref(),
                        parser_inserted: true,
                    },
                )
                .is_some()
            {
                // The real parser-owned script element remains responsible for
                // violation reporting and its eventual error transition.
                continue;
            }
            let key = request.cache_key();
            if self.document_write_script_preloads.contains_key(&key) {
                continue;
            }
            let mut script = request.to_preload_script();
            if crate::planning::has_document_preload_for_script(&resource_loader, &script) {
                continue;
            }
            let load_id = self.allocate_document_write_external_script_load_id();
            let target =
                crate::types::DocumentWriteExternalScriptFetchTarget::new(task_owner, load_id);
            script.fetch_metadata.render_blocking &= document_allows_render_blocking;
            let resource_type_hint = request.resource_type_hint();
            self.document_write_script_preloads.insert(
                key,
                DocumentWriteScriptPreload {
                    request,
                    target,
                    ready_completion: None,
                },
            );
            let request_client = request_client.clone();
            let completion_tx = completion_tx.clone();
            let document_character_set = document_character_set.clone();
            let network_attribution =
                crate::types::DocumentWriteExternalScriptNetworkAttribution::new(
                    document_url.clone(),
                    script.url.clone(),
                );
            let request_origin = resource_loader.fetch_context().request_origin();
            resource_loader.spawn_resource_task(async move {
                let outcome = crate::planning::load_prepared_script_source_outcome_with_document_character_set(
                    &script,
&request_origin,
                    &request_client,
                    Some(&document_character_set),
                    Some(resource_type_hint),
                )
                .await;
                let mut script = script;
                outcome.apply_fetch_metadata(&mut script);
                let _ = completion_tx.send_document_write_external_script(
                    crate::types::DocumentWriteExternalScriptLoadCompletion::new(
                        target,
                        outcome.source_result,
                        outcome.network_result,
                        network_attribution,
                    ).with_script(script),
                );
            });
        }
    }

    fn take_matching_document_write_script_preload(
        &mut self,
        script: &PreparedScript,
    ) -> Option<DocumentWriteScriptPreload> {
        let key = crate::runtime::BufferedScriptPreloadKey::from_script(script)?;
        let preload = self.document_write_script_preloads.remove(&key)?;
        if preload.request.matches_script(script) {
            Some(preload)
        } else {
            self.document_write_script_preloads.insert(key, preload);
            None
        }
    }

    fn append_to_pending_parser_insertion(&mut self, html: &str) -> bool {
        let Some(pending) = self.pending_parser_insertion() else {
            return false;
        };
        let controller = pending.insertion.parser_bridge.insertion_controller();
        let input = controller.input_session();
        if !input.append_to_current_script_input(html) {
            // A script-created parser can also receive writes from its caller
            // outside parser-connected execution. Its insertion point is EOF.
            controller.with_parser_stream(|stream| stream.append_to_end(html.to_owned()));
        }
        input.enqueue_script_input_preload_html(html.to_owned());
        true
    }

    fn start_document_write_external_script_load(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        start: DocumentWriteExternalScriptStart,
        insertion: SuspendedDocumentWriteInsertion,
        blocking_signatures_before: HashSet<DocumentBlockingStylesheetSignature>,
    ) -> bool {
        if let Some(pending) = self.pending_parser_insertion_mut() {
            tracing::error!(
                queued_url = %start.script.url,
                "document.write external script load attempted while another parser blocker is pending"
            );
            pending.resume_after_completion.push_back(
                SuspendedDocumentWriteContinuation::StartExternal {
                    start,
                    insertion,
                    blocking_signatures_before,
                },
            );
            return true;
        }
        let Some(resource_loader) = unsafe { &*host_ptr }.current_main_document_resource_loader()
        else {
            return false;
        };
        let loader = resource_loader.request_client().clone();
        let preload =
            if crate::planning::has_document_preload_for_script(&resource_loader, &start.script) {
                None
            } else {
                self.take_matching_document_write_script_preload(&start.script)
            };
        let (target, preload_was_started, ready_completion) = match preload {
            Some(preload) => (preload.target, true, preload.ready_completion),
            None => {
                let Some(task_owner) = unsafe { &*host_ptr }.current_main_document_task_owner()
                else {
                    return false;
                };
                let load_id = self.allocate_document_write_external_script_load_id();
                (
                    crate::types::DocumentWriteExternalScriptFetchTarget::new(task_owner, load_id),
                    false,
                    None,
                )
            }
        };
        let network_attribution = crate::types::DocumentWriteExternalScriptNetworkAttribution::new(
            self.document_url().clone(),
            start.script.url.clone(),
        );
        let script_for_load = start.script.clone();
        if script_for_load.fetch_metadata.render_blocking
            && self.element_can_block_rendering(script_for_load.node_id)
        {
            self.block_rendering_on(script_for_load.node_id, true);
        }
        let source_ready = ready_completion.is_some();
        self.install_pending_parser_insertion(PendingParserInsertion {
            insertion,
            blocking_signatures: blocking_signatures_before,
            work: ParserInsertionWork::ExternalScript {
                target,
                start,
                ready_completion: ready_completion.map(Box::new),
            },
            resume_after_completion: VecDeque::new(),
        });
        // Both source and stylesheet completion use the same readiness check.
        // Take the work before executing; nested writes may install a new one.
        if source_ready {
            let _ = self.resume_ready_parser_insertion(scope, host_ptr);
            return true;
        }
        if preload_was_started {
            return true;
        }
        let completion_tx = unsafe { &*host_ptr }.resource_completion_sender();
        let document_character_set = self.document_character_set().to_owned();
        let request_origin = resource_loader.fetch_context().request_origin();
        resource_loader.spawn_resource_task(async move {
            let outcome =
                crate::planning::load_prepared_script_source_outcome_with_document_character_set(
                    &script_for_load,
                    &request_origin,
                    &loader,
                    Some(&document_character_set),
                    None,
                )
                .await;
            let mut script = script_for_load;
            outcome.apply_fetch_metadata(&mut script);
            let _ = completion_tx.send_document_write_external_script(
                crate::types::DocumentWriteExternalScriptLoadCompletion::new(
                    target,
                    outcome.source_result,
                    outcome.network_result,
                    network_attribution,
                )
                .with_script(script),
            );
        });
        true
    }

    fn queue_document_write_continuations_after_pending(
        &mut self,
        mut continuations: VecDeque<SuspendedDocumentWriteContinuation>,
    ) {
        let Some(pending) = self.pending_parser_insertion_mut() else {
            debug_assert!(
                continuations.is_empty(),
                "document.write continuations should only be queued behind an active pending load"
            );
            return;
        };
        pending.resume_after_completion.append(&mut continuations);
    }

    fn resume_document_write_continuation(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        continuation: SuspendedDocumentWriteContinuation,
    ) -> bool {
        match continuation {
            SuspendedDocumentWriteContinuation::ResumeAfterCompleted { start, insertion } => {
                let parser_bridge = insertion.parser_bridge.clone();
                self.set_current_script_context(CurrentScriptContextSpec {
                    handle: Some(start.node),
                    parser_write_insertion_point_active: true,
                    parser_bridge: Some(parser_bridge),
                });
                let changed =
                    self.resume_suspended_document_write_insertion(scope, host_ptr, insertion);
                self.clear_current_script_handle();
                changed
            }
            SuspendedDocumentWriteContinuation::StartExternal {
                start,
                insertion,
                blocking_signatures_before,
            } => self.start_document_write_external_script_load(
                scope,
                host_ptr,
                start,
                insertion,
                blocking_signatures_before,
            ),
        }
    }

    fn resume_document_write_continuations(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        mut remaining: VecDeque<SuspendedDocumentWriteContinuation>,
    ) -> bool {
        let mut changed = false;
        while let Some(continuation) = remaining.pop_front() {
            let insertion = match &continuation {
                SuspendedDocumentWriteContinuation::ResumeAfterCompleted { insertion, .. }
                | SuspendedDocumentWriteContinuation::StartExternal { insertion, .. } => insertion,
            };
            if insertion.document_incarnation != self.document_incarnation {
                continue;
            }
            if self.has_pending_document_write_parser_blocking_work() {
                remaining.push_front(continuation);
                self.queue_document_write_continuations_after_pending(remaining);
                return true;
            }
            changed |= self.resume_document_write_continuation(scope, host_ptr, continuation);
        }
        changed
    }

    fn resume_suspended_document_write_insertion(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        mut insertion: SuspendedDocumentWriteInsertion,
    ) -> bool {
        if insertion.document_incarnation != self.document_incarnation {
            return false;
        }
        if self.park_suspended_insertion_behind_reentrant_parser_work(&mut insertion) {
            return true;
        }
        if !Self::resume_document_write_insertion_permit(&mut insertion) {
            tracing::debug!(
                document_handle = ?insertion.document_handle,
                permit = ?insertion.resume_permit,
                run_state = ?insertion.parser_bridge.run_state(),
                "dropping stale document.write parser continuation"
            );
            return false;
        }
        let mut changed = false;

        let parser_input_session = insertion
            .parser_bridge
            .insertion_controller()
            .input_session();
        while let Some(script_input_html) = parser_input_session.take_next_script_input_html() {
            if self.write_html_via_parser_stream(
                scope,
                host_ptr,
                insertion.document_handle,
                &script_input_html,
                false,
                &insertion.parser_bridge,
            ) {
                changed = true;
            }
            if self.has_pending_document_write_parser_blocking_work() {
                return true;
            }
        }

        // The blocker yielded from an insertion frame that is still resident
        // in HtmlParserSession. Draining one frame restores its parent and
        // reports an input boundary before that parent is pumped. Keep driving
        // the parser-owned segment stack until the complete input is drained
        // or another parser-blocking boundary takes ownership.
        loop {
            if self.write_html_via_parser_stream(
                scope,
                host_ptr,
                insertion.document_handle,
                "",
                true,
                &insertion.parser_bridge,
            ) {
                changed = true;
            }
            if self.has_pending_document_write_parser_blocking_work() {
                return true;
            }
            if !insertion
                .parser_bridge
                .insertion_controller()
                .with_parser_stream(DocumentStream::has_pending_input)
            {
                break;
            }
        }

        changed
    }

    fn resume_document_write_insertion_permit(
        insertion: &mut SuspendedDocumentWriteInsertion,
    ) -> bool {
        if insertion.resume_permit_consumed {
            return insertion.parser_bridge.run_state() == DocumentParserRunState::Ready;
        }
        let resumed = match insertion.parser_bridge.run_state() {
            DocumentParserRunState::Ready => false,
            DocumentParserRunState::Suspended { .. } => {
                insertion.parser_bridge.resume(insertion.resume_permit)
            }
            DocumentParserRunState::Pumping { .. }
            | DocumentParserRunState::Finishing
            | DocumentParserRunState::Finished
            | DocumentParserRunState::Stopped(_) => false,
        };
        if resumed {
            insertion.resume_permit_consumed = true;
        }
        resumed
    }

    fn resuspend_document_write_insertion(
        insertion: &mut SuspendedDocumentWriteInsertion,
        cause: ParserSuspensionCause,
    ) {
        insertion.resume_permit = insertion.parser_bridge.suspend(cause);
        insertion.resume_permit_consumed = false;
    }

    /// A resumed parser script may synchronously create a newer blocking
    /// owner through document.write(). The older suspension's parser tail then
    /// belongs behind that new owner; consuming it immediately would parse
    /// past a stylesheet or script boundary that Blink keeps closed.
    fn park_suspended_insertion_behind_reentrant_parser_work(
        &mut self,
        _insertion: &mut SuspendedDocumentWriteInsertion,
    ) -> bool {
        // Every insertion frame and parent tail already resides in the shared
        // HtmlParserSession stack. A newer blocking owner therefore parks the
        // older continuation by ownership alone; there is no tail to move.
        self.has_pending_document_write_parser_blocking_work()
    }

    fn complete_document_write_script_preload(
        &mut self,
        completion: crate::types::DocumentWriteExternalScriptLoadCompletion,
    ) -> bool {
        let target = completion.target();
        let Some(preload) = self
            .document_write_script_preloads
            .values_mut()
            .find(|preload| preload.target == target)
        else {
            return false;
        };
        debug_assert!(
            preload.ready_completion.is_none(),
            "one speculative parser-script load must produce exactly one completion"
        );
        preload.ready_completion = Some(completion);
        true
    }

    pub(crate) fn complete_document_write_external_script_load(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        completion: crate::types::DocumentWriteExternalScriptLoadCompletion,
    ) -> super::DocumentWriteExternalScriptLoadApplication {
        let completion_target = completion.target();
        if self.document_write_external_script_fetch_target() != Some(completion_target) {
            return if self.complete_document_write_script_preload(completion) {
                super::DocumentWriteExternalScriptLoadApplication::Applied
            } else {
                super::DocumentWriteExternalScriptLoadApplication::RejectedStaleTarget
            };
        }
        if unsafe { &*host_ptr }.current_main_document_task_owner()
            != Some(completion_target.task_owner())
        {
            return super::DocumentWriteExternalScriptLoadApplication::RejectedStaleTarget;
        }
        let pending = self
            .pending_parser_insertion_mut()
            .expect("matching script completion must retain its pending owner");
        let ParserInsertionWork::ExternalScript {
            ready_completion, ..
        } = &mut pending.work
        else {
            unreachable!()
        };
        // A repeated delivery is stale even if stylesheets still keep the
        // first terminal parked. It must never replace an accepted result.
        if ready_completion.is_some() {
            return super::DocumentWriteExternalScriptLoadApplication::RejectedStaleTarget;
        }
        *ready_completion = Some(Box::new(completion));
        self.resume_ready_parser_insertion(scope, host_ptr)
            .unwrap_or(super::DocumentWriteExternalScriptLoadApplication::Applied)
    }

    fn finish_document_write_external_script_load(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        pending: PendingParserInsertion,
    ) -> super::DocumentWriteExternalScriptLoadApplication {
        let PendingParserInsertion {
            mut insertion,
            mut resume_after_completion,
            work,
            ..
        } = pending;
        let ParserInsertionWork::ExternalScript {
            mut start,
            ready_completion: Some(completion),
            ..
        } = work
        else {
            unreachable!("only a ready external source can be executed")
        };
        self.unblock_rendering_on(start.script.node_id);
        let completion_target = completion.target();
        if !Self::resume_document_write_insertion_permit(&mut insertion) {
            tracing::debug!(
                target = ?completion_target,
                permit = ?insertion.resume_permit,
                run_state = ?insertion.parser_bridge.run_state(),
                "rejecting document.write external-script terminal for a stale parser suspension"
            );
            return super::DocumentWriteExternalScriptLoadApplication::RejectedStaleTarget;
        }
        // A preload may have been prepared for a different script element.
        // Transfer only response-derived state to the actual parser script.
        if let Some(loaded) = completion.script() {
            start.script.base_url.clone_from(&loaded.base_url);
            start.script.fetch_metadata.muted_errors = loaded.fetch_metadata.muted_errors;
        }
        match completion.into_result() {
            Ok(source) => {
                let csp_request =
                    crate::content_security_policy::ContentSecurityPolicyScriptElementRequest {
                        nonce: start.script.fetch_metadata.nonce.as_deref(),
                        integrity: start.script.fetch_metadata.integrity.as_deref(),
                        parser_inserted: true,
                    };
                if let Some(violation) = self
                    .script_element_request_csp_report_only_violation_with_request(
                        &start.script.url,
                        csp_request,
                    )
                {
                    self.queue_content_security_policy_violation_event_best_effort(
                        scope, host_ptr, &violation,
                    );
                }
                if let Some(violation) = self.script_element_request_csp_violation_with_request(
                    &start.script.url,
                    csp_request,
                ) {
                    self.queue_content_security_policy_violation_event_best_effort(
                        scope, host_ptr, &violation,
                    );
                    let task =
                        ScriptEventTask::new(ScriptEventKind::Error, &start.host_script_handle);
                    if let Err(error) = self.host_dispatch_script_event(scope, host_ptr, &task) {
                        tracing::debug!(
                            host_script_handle = start.host_script_handle.as_str(),
                            url = %start.script.url,
                            error,
                            "document.write external script CSP error event dispatch failed"
                        );
                    }
                } else {
                    self.execute_document_write_immediate_script(
                        scope,
                        host_ptr,
                        start.node,
                        &start.host_script_handle,
                        source,
                        &start.script,
                        Some(insertion.parser_bridge.clone()),
                        DocumentWriteCurrentScriptEventBehavior::DispatchImmediately(
                            ScriptEventKind::Load,
                        ),
                    );
                }
            }
            Err(error_message) => {
                unsafe { &*host_ptr }
                    .emit_script_load_failure(start.script.url.as_str(), &error_message);
                tracing::debug!(
                    host_script_handle = start.host_script_handle.as_str(),
                    url = %start.script.url,
                    error = error_message.as_str(),
                    "document.write external script load failed"
                );
                let task = ScriptEventTask::new(ScriptEventKind::Error, &start.host_script_handle);
                if let Err(error) = self.host_dispatch_script_event(scope, host_ptr, &task) {
                    tracing::debug!(
                        host_script_handle = start.host_script_handle.as_str(),
                        url = %start.script.url,
                        error,
                        "document.write external script error event dispatch failed"
                    );
                }
            }
        }

        if unsafe { &*host_ptr }.current_main_document_task_owner()
            != Some(completion_target.task_owner())
        {
            return super::DocumentWriteExternalScriptLoadApplication::SupersededDuringApplication;
        }

        resume_after_completion.push_front(
            SuspendedDocumentWriteContinuation::ResumeAfterCompleted { start, insertion },
        );
        let _ = self.resume_document_write_continuations(scope, host_ptr, resume_after_completion);
        let _ = self.finish_root_document_parser_stream_if_ready(scope, host_ptr);
        if unsafe { &*host_ptr }.current_main_document_task_owner()
            == Some(completion_target.task_owner())
        {
            super::DocumentWriteExternalScriptLoadApplication::Applied
        } else {
            super::DocumentWriteExternalScriptLoadApplication::SupersededDuringApplication
        }
    }

    fn pump_document_write_parser_step(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        stream: &DocumentStream,
        input: DocumentWriteParserPumpInput<'_>,
    ) -> DocumentWriteParserPumpStep {
        let outcome =
            self.with_dom_host_parse_step(|runtime| {
                let mut mutation_owner = DocumentWriteParserMutationOwner {
                    runtime,
                    scope,
                    host_ptr,
                    target: DocumentWriteParserMutationTarget::LiveDocument,
                };
                match input {
                    DocumentWriteParserPumpInput::Inserted(chunk) => stream
                        .pump_parser_inserted_step_with_runtime_dom_consumer(
                            chunk,
                            &mut mutation_owner,
                        ),
                    DocumentWriteParserPumpInput::Ordinary(chunk) => stream
                        .pump_parser_step_with_runtime_dom_consumer(chunk, &mut mutation_owner),
                    DocumentWriteParserPumpInput::QueuedOrBuffered => stream
                        .pump_next_parser_step_with_runtime_dom_consumer(0, &mut mutation_owner),
                }
            });
        let custom_element_registry_associations =
            stream.take_parser_stream_custom_element_registry_associations();
        custom_elements::apply_parser_created_registry_associations(
            host_ptr,
            &custom_element_registry_associations,
        );
        unsafe { &mut *host_ptr }.resync_child_browsing_contexts(scope);
        DocumentWriteParserPumpStep { outcome }
    }

    fn take_suspended_document_write_insertion(
        &mut self,
        document_handle: DomHandle,
        parser_bridge: &ParserConnectedScriptBridge,
        cause: ParserSuspensionCause,
    ) -> SuspendedDocumentWriteInsertion {
        SuspendedDocumentWriteInsertion {
            document_handle,
            document_incarnation: self.document_incarnation.clone(),
            parser_bridge: parser_bridge.clone(),
            resume_permit: parser_bridge.suspend(cause),
            resume_permit_consumed: false,
        }
    }

    fn suspend_document_write_stylesheet_blocked_script(
        &mut self,
        document_handle: DomHandle,
        parser_bridge: &ParserConnectedScriptBridge,
        node: DomHandle,
        start_line: u64,
        start_column: u64,
        script: PreparedScript,
        blocking_signatures_before: HashSet<DocumentBlockingStylesheetSignature>,
    ) -> bool {
        self.note_parser_script_start_position(node, start_line, start_column);
        let _ = self.dom_host_mut().set_script_already_started(node, true);
        let insertion = self.take_suspended_document_write_insertion(
            document_handle,
            parser_bridge,
            ParserSuspensionCause::ParserClassicStylesheets { script: node },
        );
        self.install_pending_parser_insertion(PendingParserInsertion {
            insertion,
            blocking_signatures: blocking_signatures_before,
            work: ParserInsertionWork::Script {
                node,
                start_line,
                start_column,
                script,
            },
            resume_after_completion: VecDeque::new(),
        });
        true
    }

    fn suspend_document_write_stylesheet_parser_pause(
        &mut self,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        parser_bridge: &ParserConnectedScriptBridge,
        stylesheet_owner: DomHandle,
        blocking_signatures: HashSet<DocumentBlockingStylesheetSignature>,
    ) -> bool {
        let insertion = self.take_suspended_document_write_insertion(
            document_handle,
            parser_bridge,
            ParserSuspensionCause::ParserCreatedStylesheet {
                owner: stylesheet_owner,
            },
        );
        let preload_html = parser_bridge
            .insertion_controller()
            .with_parser_stream(DocumentStream::snapshot_pending_input);
        self.scan_document_write_script_preloads(host_ptr, &preload_html, true);
        self.install_pending_parser_insertion(PendingParserInsertion {
            insertion,
            blocking_signatures,
            work: ParserInsertionWork::StylesheetBoundary,
            resume_after_completion: VecDeque::new(),
        });
        true
    }

    fn start_document_write_stylesheet_blocked_external_script(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        parser_bridge: &ParserConnectedScriptBridge,
        node: DomHandle,
        start_line: u64,
        start_column: u64,
        script: PreparedScript,
        blocking_signatures_before: HashSet<DocumentBlockingStylesheetSignature>,
    ) -> bool {
        self.note_parser_script_start_position(node, start_line, start_column);
        let _ = self.dom_host_mut().set_script_already_started(node, false);
        let DocumentWriteScriptRunOutcome::Suspend(start) = self
            .run_prepared_document_write_connected_script(
                scope,
                host_ptr,
                node,
                script,
                Some(parser_bridge.clone()),
            )
        else {
            return false;
        };
        let insertion = self.take_suspended_document_write_insertion(
            document_handle,
            parser_bridge,
            ParserSuspensionCause::ParserClassicSource { script: node },
        );
        self.start_document_write_external_script_load(
            scope,
            host_ptr,
            *start,
            insertion,
            blocking_signatures_before,
        );
        true
    }

    pub(crate) fn resume_document_write_stylesheet_blocked_script(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
    ) -> bool {
        self.resume_ready_parser_insertion(scope, host_ptr)
            .is_some()
    }

    /// Resource notifications update the pending work, then enter this common
    /// gate. Neither source completion nor stylesheet completion can execute
    /// a script while the other prerequisite remains unresolved.
    fn resume_ready_parser_insertion(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
    ) -> Option<DocumentWriteExternalScriptLoadApplication> {
        let signatures = self.pending_parser_insertion()?.blocking_signatures.clone();
        if self.prepare_parser_stylesheet_gate_in_current_scope(scope, host_ptr, &signatures) {
            return None;
        }
        let pending = self.pending_parser_insertion_mut()?;
        pending.blocking_signatures.clear();
        if matches!(
            &pending.work,
            ParserInsertionWork::ExternalScript {
                ready_completion: None,
                ..
            }
        ) {
            return (!signatures.is_empty())
                .then_some(DocumentWriteExternalScriptLoadApplication::Applied);
        }
        let pending = self.take_pending_parser_insertion()?;
        match &pending.work {
            ParserInsertionWork::ExternalScript { .. } => {
                Some(self.finish_document_write_external_script_load(scope, host_ptr, pending))
            }
            ParserInsertionWork::Script { .. } => {
                self.finish_stylesheet_blocked_parser_script(scope, host_ptr, pending);
                Some(DocumentWriteExternalScriptLoadApplication::Applied)
            }
            ParserInsertionWork::StylesheetBoundary => {
                self.document_write_script_preload_scanner = None;
                let _ = self.resume_suspended_document_write_insertion(
                    scope,
                    host_ptr,
                    pending.insertion,
                );
                let _ = self.resume_document_write_continuations(
                    scope,
                    host_ptr,
                    pending.resume_after_completion,
                );
                let _ = self.finish_root_document_parser_stream_if_ready(scope, host_ptr);
                Some(DocumentWriteExternalScriptLoadApplication::Applied)
            }
        }
    }

    fn finish_stylesheet_blocked_parser_script(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        pending: PendingParserInsertion,
    ) -> bool {
        let PendingParserInsertion {
            mut insertion,
            work,
            resume_after_completion,
            ..
        } = pending;
        let ParserInsertionWork::Script {
            node,
            start_line,
            start_column,
            script,
        } = work
        else {
            unreachable!()
        };
        if !Self::resume_document_write_insertion_permit(&mut insertion) {
            return false;
        }
        self.note_parser_script_start_position(node, start_line, start_column);
        let _ = self.dom_host_mut().set_script_already_started(node, false);
        match self.run_prepared_document_write_connected_script(
            scope,
            host_ptr,
            node,
            script,
            Some(insertion.parser_bridge.clone()),
        ) {
            DocumentWriteScriptRunOutcome::Complete => {
                if insertion.document_incarnation != self.document_incarnation {
                    return false;
                }
                let parser_bridge = insertion.parser_bridge.clone();
                self.set_current_script_context(CurrentScriptContextSpec {
                    handle: Some(node),
                    parser_write_insertion_point_active: true,
                    parser_bridge: Some(parser_bridge),
                });
                let _ = self.resume_suspended_document_write_insertion(scope, host_ptr, insertion);
                self.clear_current_script_handle();
                let _ = self.resume_document_write_continuations(
                    scope,
                    host_ptr,
                    resume_after_completion,
                );
                let _ = self.finish_root_document_parser_stream_if_ready(scope, host_ptr);
                true
            }
            DocumentWriteScriptRunOutcome::Suspend(start) => {
                if insertion.document_incarnation != self.document_incarnation {
                    return false;
                }
                Self::resuspend_document_write_insertion(
                    &mut insertion,
                    ParserSuspensionCause::ParserClassicSource { script: node },
                );
                self.start_document_write_external_script_load(
                    scope,
                    host_ptr,
                    *start,
                    insertion,
                    HashSet::new(),
                );
                let _ = self.resume_document_write_continuations(
                    scope,
                    host_ptr,
                    resume_after_completion,
                );
                true
            }
        }
    }

    fn run_prepared_document_write_parser_script(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        parser_bridge: &ParserConnectedScriptBridge,
        node: DomHandle,
        start_line: u64,
        start_column: u64,
        script: PreparedScript,
    ) -> bool {
        self.note_parser_script_start_position(node, start_line, start_column);
        let _ = self.dom_host_mut().set_script_already_started(node, false);
        match self.run_prepared_document_write_connected_script(
            scope,
            host_ptr,
            node,
            script,
            Some(parser_bridge.clone()),
        ) {
            DocumentWriteScriptRunOutcome::Complete => {
                self.has_pending_document_write_parser_blocking_work()
            }
            DocumentWriteScriptRunOutcome::Suspend(start) => self
                .suspend_document_write_parser_handoff(
                    scope,
                    host_ptr,
                    document_handle,
                    parser_bridge,
                    start,
                ),
        }
    }
    fn queue_document_write_parser_owned_post_parse_script(
        &mut self,
        host_ptr: *mut PageScriptHost,
        node: DomHandle,
        start_line: u64,
        start_column: u64,
        blocking_signatures_before: HashSet<DocumentBlockingStylesheetSignature>,
        mut script: PreparedScript,
    ) {
        self.note_parser_script_start_position(node, start_line, start_column);
        let handle = script
            .host_script_handle
            .get_or_insert_with(|| self.bind_parser_owned_script_handle_for_node(node));
        if script.mode == ScriptMode::Async {
            // Its event and load-delay settlement must use the same runtime
            // source as the script, including after the parser queue is idle.
            self.set_script_handle_followup_lane(
                handle,
                DeferredPageTaskLane::PostDomContentLoaded,
            );
        }
        let _ = self.dom_host_mut().set_script_already_started(node, true);

        let render_blocking =
            script.fetch_metadata.render_blocking && self.element_can_block_rendering(node);

        if matches!(script.mode, ScriptMode::Defer | ScriptMode::ModuleDefer) {
            let script_node_id = script.node_id;
            let script_url = script.url.clone();
            let host = unsafe { &mut *host_ptr };
            let Some(task_owner) = host.current_main_document_task_owner() else {
                debug!(
                    ?script_node_id,
                    url = %script_url,
                    "dropping document.write parser-deferred script without a main document owner"
                );
                return;
            };
            let Some(load_delay_token) =
                host.acquire_current_main_parser_deferred_script_load_delay(task_owner)
            else {
                debug!(
                    ?task_owner,
                    ?script_node_id,
                    url = %script_url,
                    "dropping document.write parser-deferred script without lifecycle ownership"
                );
                return;
            };
            let preload = self
                .main_document_script_preloads
                .classic_source_for_script(&script, |load| {
                    crate::parser_script::main_document::MainParserClassicSource::observe(
                        task_owner,
                        host.resource_completion_sender(),
                        load,
                    )
                });
            let document_character_set = self.document_character_set().to_owned();
            let Some(start) = self.accept_main_parser_deferred_script(
                task_owner,
                script,
                preload,
                Some(&document_character_set),
                blocking_signatures_before,
                load_delay_token,
            ) else {
                let released = host
                    .release_main_parser_deferred_script_load_delay(task_owner, load_delay_token);
                debug_assert!(
                    released,
                    "rejected document.write parser-deferred acceptance must release its lifecycle token"
                );
                return;
            };
            self.enqueue_main_parser_deferred_script_start(start);
            if render_blocking {
                self.block_rendering_on(node, false);
            }
            tracing::debug!(
                ?task_owner,
                ?load_delay_token,
                ?script_node_id,
                url = %script_url,
                "accepted document.write parser-deferred PendingScript before graph/source start"
            );
            return;
        }

        if script.mode == ScriptMode::Normal {
            self.send_parser_owned_pre_domcontentloaded_page_owned_work(vec![
                parser_prepared_script_page_owned_work(script, blocking_signatures_before),
            ]);
            return;
        }

        assert_eq!(
            script.mode,
            ScriptMode::Async,
            "defer-like parser scripts must enter the parser-deferred scheduler"
        );
        // A newly bound parser handle defaults to the pre-DCL lane. Async
        // load/error events and load-delay settlement must remain runnable
        // after DCL, including in a replacement Document.
        self.set_script_handle_followup_lane(
            script
                .host_script_handle
                .as_deref()
                .expect("queued parser script must retain its bound handle"),
            crate::document_runtime::DeferredPageTaskLane::PostDomContentLoaded,
        );
        let task_owner = (unsafe { &*host_ptr })
            .current_main_document_task_owner()
            .expect("document.write async script requires the current main Document owner");
        let load_delay_kind = if script.kind == ScriptKind::Module {
            MainDocumentScriptLoadDelayKind::Module
        } else {
            MainDocumentScriptLoadDelayKind::Classic
        };
        let load_delay_binding = (unsafe { &mut *host_ptr })
            .acquire_current_main_document_script_load_delay(task_owner, load_delay_kind)
            .expect("document.write async script requires exact lifecycle ownership");
        if render_blocking {
            self.block_rendering_on(node, false);
        }

        if script.kind == ScriptKind::Module {
            let admission = MainParserAsyncModuleAdmission::new(script, load_delay_binding);
            let result = self.enqueue_main_parser_async_module_admission(admission);
            assert!(
                result.is_ok(),
                "a live document.write module must retain its exact main-runtime admission route"
            );
            return;
        }

        let resource_loader = (unsafe { &*host_ptr })
            .current_main_document_resource_loader()
            .expect("document.write async classic requires its exact Document resource loader");
        let source_load = SharedScriptSourceLoad::spawn_with_request_resource_type(
            script.clone(),
            resource_loader.fetch_context().request_origin(),
            resource_loader.request_client().clone(),
            resource_loader.task_runner(),
            Some(self.document_character_set().to_owned()),
            None,
        );
        let work = PostParsePageOwnedWork::document_script_work(
            PageOwnedDocumentScriptWork::parser_async_script_waiting_for_source(
                DocumentScriptExecutionLane::AsyncPhase,
                script,
                source_load,
                Some(load_delay_binding),
            ),
        );
        let result = self.enqueue_main_document_post_parse_work(work);
        assert!(
            result.is_ok(),
            "a live document.write async classic must retain its exact main-runtime route"
        );
    }

    fn run_prepared_document_write_import_map(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        node: DomHandle,
        start_line: u64,
        start_column: u64,
        import_map: PreparedImportMap,
    ) {
        self.note_parser_script_start_position(node, start_line, start_column);
        let host_script_handle = self.bind_parser_owned_script_handle_for_node(import_map.node_id);
        let _ = self.dom_host_mut().set_script_already_started(node, true);
        match import_map.source {
            PreparedImportMapSource::Inline(source) => {
                if let Err(message) =
                    self.register_import_map_source_with_base_url(&source, &import_map.base_url)
                    && let Err(error) = context_bootstrap::dispatch_window_report_error_message(
                        scope,
                        host_ptr,
                        &message,
                        Some(import_map.initiator_url.as_str()),
                    )
                {
                    debug!(
                        host_script_handle,
                        error, "document.write inline importmap window error dispatch failed"
                    );
                }
            }
            PreparedImportMapSource::ExternalUnsupported => {
                unsafe { &mut *host_ptr }.queue_script_preparation_error(scope, node);
            }
        }
    }

    fn suspend_document_write_parser_handoff(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        parser_bridge: &ParserConnectedScriptBridge,
        start: Box<DocumentWriteExternalScriptStart>,
    ) -> bool {
        let script = start.node;
        let insertion = self.take_suspended_document_write_insertion(
            document_handle,
            parser_bridge,
            ParserSuspensionCause::ParserClassicSource { script },
        );
        self.start_document_write_external_script_load(
            scope,
            host_ptr,
            *start,
            insertion,
            HashSet::new(),
        )
    }

    fn handle_document_write_parser_handoff(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        parser_bridge: &ParserConnectedScriptBridge,
        handoff: ParserScriptHandoff,
    ) -> bool {
        match handoff {
            ParserScriptHandoff::BlockingClassic {
                node_id,
                start_line,
                start_column,
                blocking_signatures_before,
                script,
            } => {
                // Preparing an inline script while another parser script runs raises
                // HTML's script nesting level above one, so it executes immediately.
                let nested_inline =
                    matches!(script.source, crate::planning::ScriptSource::Inline(_))
                        && parser_bridge.parser_script_nesting_level() > 0;
                if self.prepare_parser_stylesheet_gate_in_current_scope(
                    scope,
                    host_ptr,
                    &blocking_signatures_before,
                ) && !nested_inline
                {
                    if matches!(script.source, crate::planning::ScriptSource::External) {
                        self.start_document_write_stylesheet_blocked_external_script(
                            scope,
                            host_ptr,
                            document_handle,
                            parser_bridge,
                            node_id,
                            start_line,
                            start_column,
                            script,
                            blocking_signatures_before,
                        )
                    } else {
                        self.suspend_document_write_stylesheet_blocked_script(
                            document_handle,
                            parser_bridge,
                            node_id,
                            start_line,
                            start_column,
                            script,
                            blocking_signatures_before,
                        )
                    }
                } else {
                    self.run_prepared_document_write_parser_script(
                        scope,
                        host_ptr,
                        document_handle,
                        parser_bridge,
                        node_id,
                        start_line,
                        start_column,
                        script,
                    )
                }
            }
            ParserScriptHandoff::AsyncPostParse {
                node_id,
                start_line,
                start_column,
                script,
            } => {
                self.queue_document_write_parser_owned_post_parse_script(
                    host_ptr,
                    node_id,
                    start_line,
                    start_column,
                    HashSet::new(),
                    script,
                );
                false
            }
            ParserScriptHandoff::NonAsyncPostParse {
                node_id,
                start_line,
                start_column,
                blocking_signatures_before,
                script,
            } => {
                self.queue_document_write_parser_owned_post_parse_script(
                    host_ptr,
                    node_id,
                    start_line,
                    start_column,
                    blocking_signatures_before,
                    script,
                );
                false
            }
            ParserScriptHandoff::ImportMap {
                node_id,
                start_line,
                start_column,
                import_map,
            } => {
                self.run_prepared_document_write_import_map(
                    scope,
                    host_ptr,
                    node_id,
                    start_line,
                    start_column,
                    import_map,
                );
                false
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
                false
            }
            ParserScriptHandoff::PreparationFailure {
                node_id, failure, ..
            } => {
                crate::host::apply_parser_script_element_state_transition(
                    self.dom_host_mut(),
                    node_id,
                    failure.element_state_transition(),
                );
                if failure.is_external_source_failure() {
                    unsafe { &mut *host_ptr }.queue_script_preparation_error(scope, node_id);
                } else {
                    self.send_parser_owned_pre_domcontentloaded_page_owned_work(vec![
                        parser_script_preparation_failure_page_owned_work(failure),
                    ]);
                }
                false
            }
        }
    }

    fn write_html_via_parser_stream(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        html: &str,
        resume_existing_insertion: bool,
        parser_bridge: &ParserConnectedScriptBridge,
    ) -> bool {
        let insertion_controller = parser_bridge.insertion_controller();
        let parser_input_session = insertion_controller.input_session();
        parser_input_session.enqueue_script_input_preload_html(html.to_owned());

        let mut chunk = parser_input_session.take_current_script_input_html();
        chunk.push_str(html);
        if chunk.is_empty() && !resume_existing_insertion {
            return true;
        }
        // One logical pump session includes processing the tokenizer yield and
        // any synchronous parser continuation it triggers. In particular, a
        // cache-hot external script can suspend and resume recursively before
        // this call returns. Parser finalization must wait for the outermost
        // pump frame, matching Blink's nested PumpTokenizer session boundary.
        let _pump_guard = parser_bridge.begin_pump();
        let _parser_insertion_session = self.enter_parser_insertion_session();
        let document_incarnation = self.document_incarnation.clone();
        let mut begin_insertion = !chunk.is_empty();

        loop {
            let parser_step = {
                let input = if begin_insertion {
                    DocumentWriteParserPumpInput::Inserted(chunk.as_str())
                } else if resume_existing_insertion && chunk.is_empty() {
                    // Resuming a parser-inserted frame can expose either the
                    // tokenizer's buffered parent frame or a later root input
                    // segment. The parser owns that ordering; selecting its
                    // next queued input is required to make progress once the
                    // tokenizer buffer itself is empty.
                    DocumentWriteParserPumpInput::QueuedOrBuffered
                } else {
                    DocumentWriteParserPumpInput::Ordinary(chunk.as_str())
                };
                insertion_controller.with_parser_stream(|stream| {
                    self.pump_document_write_parser_step(scope, host_ptr, stream, input)
                })
            };
            let DocumentWriteParserPumpStep {
                outcome:
                    ParserPumpOutcome {
                        result,
                        discovered_async_prefetch_scripts: _,
                        discovered_preload_link_candidates,
                        discovered_stylesheet_inputs,
                    },
            } = parser_step;
            let discovered_parser_meta_csp_candidates = insertion_controller
                .with_parser_stream(DocumentStream::drain_discovered_parser_meta_csp_candidates);
            for handle in &discovered_parser_meta_csp_candidates {
                self.process_parser_meta_content_security_policy(*handle);
            }
            parser_input_session
                .note_processed_insertion_meta_csp(discovered_parser_meta_csp_candidates.len());
            self.accept_document_write_parser_modulepreloads(
                scope,
                host_ptr,
                discovered_preload_link_candidates,
            );
            self.run_pending_parser_post_step_runtime_work(scope, host_ptr);
            if self.document_incarnation != document_incarnation {
                return true;
            }
            chunk.clear();
            begin_insertion = false;

            self.accept_parser_stylesheet_inputs_in_current_scope(
                scope,
                host_ptr,
                &discovered_stylesheet_inputs,
            );

            let result = if let ParserPumpStep::Yield(ParserYield::ScriptPreparation(request)) =
                result
            {
                let owner = unsafe { &*host_ptr }.current_main_document_task_owner();
                if request.needs_microtask_checkpoint()
                    && let Err(error) =
                        crate::script_cleanup::perform_parser_script_preparation_checkpoint(scope)
                {
                    tracing::warn!(%error, "document.write parser preparation checkpoint failed");
                }
                if unsafe { &*host_ptr }.current_main_document_task_owner() != owner {
                    return true;
                }
                let handoff = insertion_controller.with_parser_stream(|stream| {
                    self.with_dom_host_parse_step(|runtime| {
                        let mut mutation_owner = DocumentWriteParserMutationOwner {
                            runtime,
                            scope,
                            host_ptr,
                            target: DocumentWriteParserMutationTarget::LiveDocument,
                        };
                        stream
                            .prepare_script_with_runtime_dom_consumer(*request, &mut mutation_owner)
                    })
                });
                ParserPumpStep::Yield(ParserYield::Script(Box::new(handoff)))
            } else {
                result
            };

            match result {
                ParserPumpStep::Yield(ParserYield::ScriptPreparation(_)) => {
                    unreachable!("document.write parser preparation was resolved before dispatch")
                }
                ParserPumpStep::InputDrained
                | ParserPumpStep::Yield(ParserYield::OwnerInterrupted) => {
                    return true;
                }
                ParserPumpStep::Yield(ParserYield::CustomElementConstruction(_handoff)) => {
                    // The handoff data is parser-side infrastructure for the future token-time
                    // construction owner. document.write keeps current post-sync construction
                    // behavior until that owner can safely run constructors from a shallow V8
                    // entry.
                }
                ParserPumpStep::Yield(ParserYield::BlockingStylesheet(pause)) => {
                    if self.current_document_resource_loader().is_none() {
                        continue;
                    }
                    let blocking_signatures = discovered_stylesheet_inputs
                        .iter()
                        .map(|input| input.signature().clone())
                        .collect::<HashSet<_>>();
                    if self.prepare_parser_stylesheet_gate_in_current_scope(
                        scope,
                        host_ptr,
                        &blocking_signatures,
                    ) && self.suspend_document_write_stylesheet_parser_pause(
                        host_ptr,
                        document_handle,
                        parser_bridge,
                        pause.node_id,
                        blocking_signatures,
                    ) {
                        return true;
                    }
                }
                ParserPumpStep::Yield(ParserYield::Script(handoff)) => {
                    if self.handle_document_write_parser_handoff(
                        scope,
                        host_ptr,
                        document_handle,
                        parser_bridge,
                        *handoff,
                    ) {
                        return true;
                    }
                }
            }
        }
    }

    /// Applies parser-discovered modulepreload insertion work before the
    /// document.write parser resumes. This mirrors the normal main-parser
    /// boundary: module-map registration and fetch start are synchronous with
    /// link insertion; only link errors and network terminals are queued.
    fn accept_document_write_parser_modulepreloads(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        link_handles: Vec<DomHandle>,
    ) {
        if link_handles.is_empty() {
            return;
        }
        let (document_owner, resource_scheduler) = unsafe {
            let host = &*host_ptr;
            let Some(document_owner) = host.current_main_document_task_owner() else {
                tracing::error!(
                    "document.write parser discovered modulepreload without a current Document owner"
                );
                return;
            };
            if host.current_main_document_resource_loader().is_none() {
                tracing::error!(
                    ?document_owner,
                    "document.write parser discovered modulepreload without a Document resource authority"
                );
                return;
            }
            (document_owner, host.resource_scheduler())
        };

        let (requests, runtime_warnings, _) = self
            .accept_parser_discovered_modulepreload_links(link_handles)
            .into_parts();
        for runtime_warning in runtime_warnings {
            record_document_write_modulepreload_warning(scope, host_ptr, runtime_warning);
        }
        for request in requests {
            match self.start_main_document_modulepreload_fetch(
                document_owner,
                &resource_scheduler,
                request,
            ) {
                Ok(outcome) => {
                    let (_, csp_violations, runtime_warning) = outcome.into_parts();
                    for violation in csp_violations {
                        self.queue_content_security_policy_violation_event_best_effort(
                            scope, host_ptr, &violation,
                        );
                    }
                    if let Some(runtime_warning) = runtime_warning {
                        record_document_write_modulepreload_warning(
                            scope,
                            host_ptr,
                            runtime_warning,
                        );
                    }
                }
                Err(error) => record_document_write_modulepreload_warning(
                    scope,
                    host_ptr,
                    format!(
                        "parser-discovered modulepreload failed before fetch scheduling: {}",
                        error.message()
                    ),
                ),
            }
        }
    }

    pub(crate) fn write_html(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document_handle: DomHandle,
        html: &str,
    ) -> bool {
        if self.has_pending_document_write_parser_blocking_work() {
            self.scan_document_write_script_preloads(host_ptr, html, false);
        }
        if self.append_to_pending_parser_insertion(html) {
            return true;
        }

        let parser_bridge = self
            .root_document_parser
            .as_ref()
            .and_then(ParserConnectedScriptBridge::for_session)
            .or_else(|| self.current_parser_bridge())
            .expect("document.write() must have a live root stream or parser insertion controller");
        self.write_html_via_parser_stream(
            scope,
            host_ptr,
            document_handle,
            html,
            false,
            &parser_bridge,
        )
    }
}

fn record_document_write_modulepreload_warning(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    message: String,
) {
    tracing::warn!(warning = %message, "document.write modulepreload warning");
    let Some(context_token) = crate::native_bridge::current_runtime_observable_context_token(scope)
    else {
        return;
    };
    let execution_context_id = i64::from(v8::inspector::V8Inspector::execution_context_id(
        scope.get_current_context(),
    ));
    if execution_context_id == 0 {
        return;
    }
    unsafe {
        (*host_ptr).record_runtime_observable_console_source_event(
            context_token,
            execution_context_id,
            message.clone(),
            vec![serde_json::Value::String(message)],
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document_script_scheduler::ParserDeferredScriptStartAction,
        frame_owner_model::{
            DocumentId, DocumentLoadDelayTokenId, FrameDocumentTaskOwner, FrameSchedulerLaneId,
            LocalWindowId,
        },
        parser::HtmlParser,
        planning::{PreparedScript, ScriptFetchMetadata, ScriptSource},
        types::{ScriptKind, ScriptMode, ScriptSourceKind},
    };
    use url::Url;

    fn prepared_script(
        node_id: DomHandle,
        kind: ScriptKind,
        mode: ScriptMode,
        url: Url,
    ) -> PreparedScript {
        PreparedScript {
            source_fetch_timing: None,
            resource_timing_initiator_url: None,
            document_referrer_policy: None,
            position: node_id.index(),
            node_id,
            kind,
            mode,
            source_kind: ScriptSourceKind::External,
            fetch_metadata: ScriptFetchMetadata::default(),
            source: ScriptSource::External,
            url: url.clone(),
            base_url: url.clone(),
            initiator_url: url,
            host_script_handle: None,
        }
    }

    #[test]
    fn root_document_parser_is_owned_by_shared_open_session() {
        let document_url = Url::parse("https://document-write.test/root-owner.html").unwrap();
        let document =
            HtmlParser::SCRIPTING_ENABLED.parse(document_url, "<!doctype html>".to_owned());
        let mut runtime = DocumentRuntime::new(&document);

        runtime.open_document();

        let parser = runtime
            .root_document_parser
            .as_ref()
            .expect("root replacement parser session");
        assert_eq!(parser.lifetime(), DocumentParserLifetime::Open);
        assert_eq!(parser.run_state(), DocumentParserRunState::Ready);
        assert_eq!(
            parser.finish_request_state(),
            crate::live_document_parser::DocumentParserFinishRequestState::NotRequested
        );
    }

    #[test]
    #[should_panic(expected = "document.write external-script load id space exhausted")]
    fn document_write_external_script_load_ids_never_wrap() {
        let document_url = Url::parse("https://document-write.test/load-id.html").unwrap();
        let document =
            HtmlParser::SCRIPTING_ENABLED.parse(document_url, "<!doctype html>".to_owned());
        let mut runtime = DocumentRuntime::new(&document);
        runtime.next_document_write_external_script_load_id = u64::MAX;

        let _ = runtime.allocate_document_write_external_script_load_id();
    }

    #[test]
    fn document_write_deferred_handoff_claims_parser_pending_before_start() {
        for (index, (html, kind, mode)) in [
            (
                "<!doctype html><script defer src='/classic.js'></script>",
                ScriptKind::Classic,
                ScriptMode::Defer,
            ),
            (
                "<!doctype html><script type='module' src='/module.js'></script>",
                ScriptKind::Module,
                ScriptMode::ModuleDefer,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let document_url = Url::parse("https://document-write.test/page.html").unwrap();
            let document =
                HtmlParser::SCRIPTING_ENABLED.parse(document_url.clone(), html.to_owned());
            let node = document.script_handles()[0];
            let mut runtime = DocumentRuntime::new(&document);
            let script = prepared_script(node, kind, mode, document_url);
            let owner = FrameDocumentTaskOwner::new(
                FrameSchedulerLaneId(1),
                LocalWindowId(2),
                DocumentId(3),
            );

            let start = runtime
                .accept_main_parser_deferred_script(
                    owner,
                    script,
                    None,
                    Some("UTF-8"),
                    HashSet::new(),
                    DocumentLoadDelayTokenId(index as u64 + 1),
                )
                .expect("parser-deferred handoff should establish PendingScript ownership");
            let (accepted_owner, _, action) = start.into_parts();

            assert_eq!(accepted_owner, owner);
            assert!(matches!(
                (kind, action),
                (
                    ScriptKind::Classic,
                    ParserDeferredScriptStartAction::ClassicSource(_)
                ) | (
                    ScriptKind::Module,
                    ParserDeferredScriptStartAction::ModuleGraph(_)
                )
            ));
            assert!(
                runtime
                    .pop_parser_owned_pre_domcontentloaded_action()
                    .is_none(),
                "parser-deferred acceptance must not create broad page-owned execution work"
            );
        }
    }
}
