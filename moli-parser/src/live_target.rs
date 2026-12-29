use std::{collections::HashMap, ptr::NonNull, rc::Rc};

use crate::{HtmlSanitizer, ParserCustomElementRegistryAssociation};

use html5ever::{
    Attribute, Namespace, QualName,
    tree_builder::{ElementFlags, InsertionPoint, NodeOrText, QuirksMode, SanitizerAction},
};
use url::Url;

use crate::dom_host::ParserDomHost;
use crate::script_planning::{ParserPlanningReadView, ParserScriptRead};
use moli_dom::{
    NodeId,
    native::{
        Attribute as NativeAttribute, DomHost, DomMutationEffects, HtmlContentPatchPlan, NativeDom,
        NativeNodeId, Node, ParserAttributes, ParserConstruction,
    },
};
use moli_stylesheet_blocking::{
    StylesheetBlockingReadView, StylesheetElementRead,
    document_owned_stylesheet_discovery_input_for_node, link_rel_includes_token,
};

use super::{HtmlTreeSinkState, stream::HtmlTreeSinkStream};
use crate::html::{
    FragmentStreamState, HtmlFragmentContext, ParseHandle, ParserCustomElementConstructionHandoff,
    ParserElementFlags,
};

#[cfg(test)]
mod pending_text_tests;

#[allow(unused_imports)]
use super::html_chunks;

pub trait ParserMutationEffectConsumer {
    fn consume_parser_mutation_effects(&mut self, effects: DomMutationEffects);

    /// Publishes the completed token's parser state before any author callbacks.
    fn update_html_parser_open_elements(
        &mut self,
        _document: NativeNodeId,
        _elements: &mut dyn Iterator<Item = NativeNodeId>,
    ) {
    }

    /// Changes the document's counter around parser-driven patch removals.
    /// The counter update itself must not invoke callbacks.
    fn adjust_throw_on_dynamic_markup_insertion_counter(
        &mut self,
        _document: NativeNodeId,
        _entering: bool,
    ) {
    }

    /// Run callbacks after the tree builder has completed the current token.
    /// Break if a callback suspended or canceled the owning parser session.
    fn finish_parser_dom_mutations(&mut self) -> std::ops::ControlFlow<()> {
        std::ops::ControlFlow::Continue(())
    }
}

#[derive(Clone, Copy)]
struct ParserMutationEffectSink {
    data: NonNull<()>,
    consume: unsafe fn(NonNull<()>, DomMutationEffects),
    update_open_elements:
        unsafe fn(NonNull<()>, NativeNodeId, &mut dyn Iterator<Item = NativeNodeId>),
    finish: unsafe fn(NonNull<()>) -> std::ops::ControlFlow<()>,
    adjust_throw_on_dynamic_markup_insertion_counter: unsafe fn(NonNull<()>, NativeNodeId, bool),
}

impl ParserMutationEffectSink {
    unsafe fn from_consumer_unchecked<T: ParserMutationEffectConsumer>(consumer: &mut T) -> Self {
        unsafe fn consume_impl<T: ParserMutationEffectConsumer>(
            data: NonNull<()>,
            effects: DomMutationEffects,
        ) {
            // SAFETY: ParserMutationEffectSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.consume_parser_mutation_effects(effects);
        }

        unsafe fn finish_impl<T: ParserMutationEffectConsumer>(
            data: NonNull<()>,
        ) -> std::ops::ControlFlow<()> {
            // SAFETY: the same scoped consumer owns both callbacks.
            unsafe { data.cast::<T>().as_mut() }.finish_parser_dom_mutations()
        }

        unsafe fn update_open_elements_impl<T: ParserMutationEffectConsumer>(
            data: NonNull<()>,
            document: NativeNodeId,
            elements: &mut dyn Iterator<Item = NativeNodeId>,
        ) {
            // SAFETY: the parser step keeps the consumer live and exclusive.
            unsafe { data.cast::<T>().as_mut() }
                .update_html_parser_open_elements(document, elements);
        }

        unsafe fn adjust_counter_impl<T: ParserMutationEffectConsumer>(
            data: NonNull<()>,
            document: NativeNodeId,
            entering: bool,
        ) {
            // SAFETY: the same scoped consumer owns the effect callbacks.
            unsafe { data.cast::<T>().as_mut() }
                .adjust_throw_on_dynamic_markup_insertion_counter(document, entering);
        }

        Self {
            data: NonNull::from(consumer).cast(),
            consume: consume_impl::<T>,
            update_open_elements: update_open_elements_impl::<T>,
            finish: finish_impl::<T>,
            adjust_throw_on_dynamic_markup_insertion_counter: adjust_counter_impl::<T>,
        }
    }

    fn finish(self) -> std::ops::ControlFlow<()> {
        // SAFETY: the parser step keeps the consumer alive until this callback returns.
        unsafe { (self.finish)(self.data) }
    }

    fn consume(self, effects: DomMutationEffects) {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.consume)(self.data, effects) };
    }

    fn update_open_elements(
        self,
        document: NativeNodeId,
        elements: &mut dyn Iterator<Item = NativeNodeId>,
    ) {
        // SAFETY: the callback shares the lifetime of the active parser step.
        unsafe { (self.update_open_elements)(self.data, document, elements) };
    }

    fn block_dynamic_markup_insertion(
        self,
        document: NativeNodeId,
    ) -> ParserDynamicMarkupInsertionGuard {
        // SAFETY: the guard is local to the current tree-builder callback.
        unsafe {
            (self.adjust_throw_on_dynamic_markup_insertion_counter)(self.data, document, true)
        };
        ParserDynamicMarkupInsertionGuard {
            sink: self,
            document,
        }
    }
}

struct ParserDynamicMarkupInsertionGuard {
    sink: ParserMutationEffectSink,
    document: NativeNodeId,
}

pub(super) struct ContentPatchGuards {
    _parser: Option<ParserDynamicMarkupInsertionGuard>,
    _scope: ParserDynamicMarkupInsertionGuard,
}

impl Drop for ParserDynamicMarkupInsertionGuard {
    fn drop(&mut self) {
        // SAFETY: the guard is dropped while the parser step still owns the sink.
        unsafe {
            (self.sink.adjust_throw_on_dynamic_markup_insertion_counter)(
                self.sink.data,
                self.document,
                false,
            );
        }
    }
}

pub trait ParserDomReadConsumer {
    /// Returns a read-only snapshot of the parser's current executable
    /// Document when the embedding runtime can provide one.
    ///
    /// Most parser turns only need narrow node reads. The snapshot is reserved
    /// for end-of-document algorithms, such as Chromium-compatible unstyled
    /// XML presentation, which must inspect the complete tree before applying
    /// mutations back through the live parser mutation sink.
    fn snapshot_parser_document(&mut self) -> Option<NativeDom> {
        None
    }

    fn node_exists(&mut self, node_id: NativeNodeId) -> bool;

    fn is_connected(&mut self, node_id: NativeNodeId) -> bool;

    fn is_text_node(&mut self, node_id: NativeNodeId) -> bool;

    fn owner_document(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId>;

    fn parent_node(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId>;

    fn previous_sibling(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId>;

    fn last_child(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId>;

    fn child_handles(&mut self, node_id: NativeNodeId) -> Vec<NativeNodeId>;

    /// The parser can run without a JavaScript registry.
    fn has_customized_template_definition(
        &mut self,
        _template: NativeNodeId,
        _parent: NativeNodeId,
    ) -> bool {
        false
    }

    fn plan_html_content_patch(
        &mut self,
        scope: NativeNodeId,
        name: &str,
    ) -> Option<HtmlContentPatchPlan>;

    fn document_order_script_handles(
        &mut self,
        document_handle: NativeNodeId,
    ) -> Vec<NativeNodeId> {
        let mut handles = Vec::new();
        let mut stack = vec![document_handle];
        while let Some(handle) = stack.pop() {
            if self.parser_script_read(handle).is_some() {
                handles.push(handle);
            }
            let mut children = self.child_handles(handle);
            children.reverse();
            stack.extend(children);
        }
        handles
    }

    fn document_order_stylesheet_candidate_handles_before(
        &mut self,
        document_handle: NativeNodeId,
        stop_at: Option<NativeNodeId>,
    ) -> Vec<NativeNodeId> {
        let mut handles = Vec::new();
        let mut stack = vec![document_handle];
        while let Some(handle) = stack.pop() {
            if Some(handle) == stop_at {
                break;
            }
            if self.is_html_element_named(handle, "link")
                || self.is_html_element_named(handle, "style")
            {
                handles.push(handle);
            }
            let mut children = self.child_handles(handle);
            children.reverse();
            stack.extend(children);
        }
        handles
    }

    fn document_element_handle_for_document(
        &mut self,
        document_handle: NativeNodeId,
    ) -> Option<NativeNodeId>;

    fn document_body_handle_for_document(
        &mut self,
        document_handle: NativeNodeId,
    ) -> Option<NativeNodeId>;

    fn document_base_url(&mut self, _document_handle: NativeNodeId) -> Option<Url> {
        None
    }

    fn template_contents_handle(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId>;

    fn is_html_element_named(&mut self, node_id: NativeNodeId, local_name: &str) -> bool;

    fn is_external_async_classic_candidate(&mut self, node_id: NativeNodeId) -> bool;

    fn parser_script_read(&mut self, node_id: NativeNodeId) -> Option<ParserScriptRead>;

    /// Uses the live Document media environment without invoking page script.
    fn stylesheet_media_matches(&mut self, media: &str) -> bool;

    fn stylesheet_element(&mut self, node_id: NativeNodeId) -> Option<StylesheetElementRead>;

    fn child_text_content(&mut self, node_id: NativeNodeId) -> String;
}

#[derive(Clone, Copy)]
struct ParserDomReadSink {
    data: NonNull<()>,
    snapshot_parser_document: unsafe fn(NonNull<()>) -> Option<NativeDom>,
    node_exists: unsafe fn(NonNull<()>, NativeNodeId) -> bool,
    is_connected: unsafe fn(NonNull<()>, NativeNodeId) -> bool,
    is_text_node: unsafe fn(NonNull<()>, NativeNodeId) -> bool,
    owner_document: unsafe fn(NonNull<()>, NativeNodeId) -> Option<NativeNodeId>,
    parent_node: unsafe fn(NonNull<()>, NativeNodeId) -> Option<NativeNodeId>,
    previous_sibling: unsafe fn(NonNull<()>, NativeNodeId) -> Option<NativeNodeId>,
    last_child: unsafe fn(NonNull<()>, NativeNodeId) -> Option<NativeNodeId>,
    child_handles: unsafe fn(NonNull<()>, NativeNodeId) -> Vec<NativeNodeId>,
    has_customized_template_definition: unsafe fn(NonNull<()>, NativeNodeId, NativeNodeId) -> bool,
    plan_html_content_patch:
        unsafe fn(NonNull<()>, NativeNodeId, &str) -> Option<HtmlContentPatchPlan>,
    document_order_script_handles: unsafe fn(NonNull<()>, NativeNodeId) -> Vec<NativeNodeId>,
    document_order_stylesheet_candidate_handles_before:
        unsafe fn(NonNull<()>, NativeNodeId, Option<NativeNodeId>) -> Vec<NativeNodeId>,
    document_element_handle_for_document:
        unsafe fn(NonNull<()>, NativeNodeId) -> Option<NativeNodeId>,
    document_body_handle_for_document: unsafe fn(NonNull<()>, NativeNodeId) -> Option<NativeNodeId>,
    document_base_url: unsafe fn(NonNull<()>, NativeNodeId) -> Option<Url>,
    template_contents_handle: unsafe fn(NonNull<()>, NativeNodeId) -> Option<NativeNodeId>,
    is_html_element_named: unsafe fn(NonNull<()>, NativeNodeId, &str) -> bool,
    is_external_async_classic_candidate: unsafe fn(NonNull<()>, NativeNodeId) -> bool,
    parser_script_read: unsafe fn(NonNull<()>, NativeNodeId) -> Option<ParserScriptRead>,
    stylesheet_media_matches: unsafe fn(NonNull<()>, &str) -> bool,
    stylesheet_element: unsafe fn(NonNull<()>, NativeNodeId) -> Option<StylesheetElementRead>,
    child_text_content: unsafe fn(NonNull<()>, NativeNodeId) -> String,
}

impl ParserDomReadSink {
    fn stylesheet_media_matches(self, media: &str) -> bool {
        // SAFETY: this callback is bound to the live consumer for this pump step.
        unsafe { (self.stylesheet_media_matches)(self.data, media) }
    }
    unsafe fn from_consumer_unchecked<T: ParserDomReadConsumer>(consumer: &mut T) -> Self {
        unsafe fn snapshot_parser_document_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
        ) -> Option<NativeDom> {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.snapshot_parser_document()
        }

        unsafe fn node_exists_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) -> bool {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.node_exists(node_id)
        }
        unsafe fn is_connected_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) -> bool {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.is_connected(node_id)
        }
        unsafe fn is_text_node_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) -> bool {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.is_text_node(node_id)
        }
        unsafe fn owner_document_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) -> Option<NativeNodeId> {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.owner_document(node_id)
        }
        unsafe fn parent_node_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) -> Option<NativeNodeId> {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.parent_node(node_id)
        }
        unsafe fn previous_sibling_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) -> Option<NativeNodeId> {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.previous_sibling(node_id)
        }
        unsafe fn last_child_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) -> Option<NativeNodeId> {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.last_child(node_id)
        }
        unsafe fn child_handles_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) -> Vec<NativeNodeId> {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.child_handles(node_id)
        }
        unsafe fn has_customized_template_definition_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            template: NativeNodeId,
            parent: NativeNodeId,
        ) -> bool {
            // SAFETY: the same consumer is borrowed for this parser step.
            unsafe { data.cast::<T>().as_mut() }
                .has_customized_template_definition(template, parent)
        }
        unsafe fn plan_html_content_patch_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            scope: NativeNodeId,
            name: &str,
        ) -> Option<HtmlContentPatchPlan> {
            // SAFETY: the consumer remains live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.plan_html_content_patch(scope, name)
        }
        unsafe fn document_order_script_handles_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            document_handle: NativeNodeId,
        ) -> Vec<NativeNodeId> {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.document_order_script_handles(document_handle)
        }
        unsafe fn document_order_stylesheet_candidate_handles_before_impl<
            T: ParserDomReadConsumer,
        >(
            data: NonNull<()>,
            document_handle: NativeNodeId,
            stop_at: Option<NativeNodeId>,
        ) -> Vec<NativeNodeId> {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }
                .document_order_stylesheet_candidate_handles_before(document_handle, stop_at)
        }
        unsafe fn document_base_url_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            document_handle: NativeNodeId,
        ) -> Option<Url> {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.document_base_url(document_handle)
        }
        unsafe fn document_element_handle_for_document_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            document_handle: NativeNodeId,
        ) -> Option<NativeNodeId> {
            // SAFETY: the parser turn exclusively owns the consumer for the callback.
            unsafe { data.cast::<T>().as_mut() }
                .document_element_handle_for_document(document_handle)
        }
        unsafe fn document_body_handle_for_document_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            document_handle: NativeNodeId,
        ) -> Option<NativeNodeId> {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.document_body_handle_for_document(document_handle)
        }
        unsafe fn template_contents_handle_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) -> Option<NativeNodeId> {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.template_contents_handle(node_id)
        }
        unsafe fn is_html_element_named_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
            local_name: &str,
        ) -> bool {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.is_html_element_named(node_id, local_name)
        }
        unsafe fn is_external_async_classic_candidate_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) -> bool {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.is_external_async_classic_candidate(node_id)
        }
        unsafe fn parser_script_read_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) -> Option<ParserScriptRead> {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.parser_script_read(node_id)
        }
        unsafe fn stylesheet_media_matches_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            media: &str,
        ) -> bool {
            // SAFETY: this consumer is exclusive and live for the parser pump step.
            unsafe { data.cast::<T>().as_mut() }.stylesheet_media_matches(media)
        }
        unsafe fn stylesheet_element_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) -> Option<StylesheetElementRead> {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.stylesheet_element(node_id)
        }
        unsafe fn child_text_content_impl<T: ParserDomReadConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) -> String {
            // SAFETY: ParserDomReadSink::from_consumer_unchecked requires the pointed-to
            // consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.child_text_content(node_id)
        }

        Self {
            data: NonNull::from(consumer).cast(),
            snapshot_parser_document: snapshot_parser_document_impl::<T>,
            node_exists: node_exists_impl::<T>,
            is_connected: is_connected_impl::<T>,
            is_text_node: is_text_node_impl::<T>,
            owner_document: owner_document_impl::<T>,
            parent_node: parent_node_impl::<T>,
            previous_sibling: previous_sibling_impl::<T>,
            last_child: last_child_impl::<T>,
            child_handles: child_handles_impl::<T>,
            has_customized_template_definition: has_customized_template_definition_impl::<T>,
            plan_html_content_patch: plan_html_content_patch_impl::<T>,
            document_order_script_handles: document_order_script_handles_impl::<T>,
            document_order_stylesheet_candidate_handles_before:
                document_order_stylesheet_candidate_handles_before_impl::<T>,
            document_element_handle_for_document: document_element_handle_for_document_impl::<T>,
            document_body_handle_for_document: document_body_handle_for_document_impl::<T>,
            document_base_url: document_base_url_impl::<T>,
            template_contents_handle: template_contents_handle_impl::<T>,
            is_html_element_named: is_html_element_named_impl::<T>,
            is_external_async_classic_candidate: is_external_async_classic_candidate_impl::<T>,
            parser_script_read: parser_script_read_impl::<T>,
            stylesheet_media_matches: stylesheet_media_matches_impl::<T>,
            stylesheet_element: stylesheet_element_impl::<T>,
            child_text_content: child_text_content_impl::<T>,
        }
    }

    fn snapshot_parser_document(self) -> Option<NativeDom> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current parser operation.
        unsafe { (self.snapshot_parser_document)(self.data) }
    }

    fn node_exists(self, node_id: NativeNodeId) -> bool {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.node_exists)(self.data, node_id) }
    }

    fn is_connected(self, node_id: NativeNodeId) -> bool {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.is_connected)(self.data, node_id) }
    }

    fn is_text_node(self, node_id: NativeNodeId) -> bool {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.is_text_node)(self.data, node_id) }
    }

    fn owner_document(self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.owner_document)(self.data, node_id) }
    }

    fn parent_node(self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.parent_node)(self.data, node_id) }
    }

    fn previous_sibling(self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.previous_sibling)(self.data, node_id) }
    }

    fn last_child(self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.last_child)(self.data, node_id) }
    }

    fn child_handles(self, node_id: NativeNodeId) -> Vec<NativeNodeId> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.child_handles)(self.data, node_id) }
    }

    fn has_customized_template_definition(
        self,
        template: NativeNodeId,
        parent: NativeNodeId,
    ) -> bool {
        // SAFETY: the consumer remains live and exclusive for the pump step.
        unsafe { (self.has_customized_template_definition)(self.data, template, parent) }
    }

    fn plan_html_content_patch(
        self,
        scope: NativeNodeId,
        name: &str,
    ) -> Option<HtmlContentPatchPlan> {
        // SAFETY: the consumer remains live and exclusive for the pump step.
        unsafe { (self.plan_html_content_patch)(self.data, scope, name) }
    }

    fn document_order_script_handles(self, document_handle: NativeNodeId) -> Vec<NativeNodeId> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.document_order_script_handles)(self.data, document_handle) }
    }

    fn document_order_stylesheet_candidate_handles_before(
        self,
        document_handle: NativeNodeId,
        stop_at: Option<NativeNodeId>,
    ) -> Vec<NativeNodeId> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe {
            (self.document_order_stylesheet_candidate_handles_before)(
                self.data,
                document_handle,
                stop_at,
            )
        }
    }

    fn document_base_url(self, document_handle: NativeNodeId) -> Option<Url> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.document_base_url)(self.data, document_handle) }
    }

    fn document_element_handle_for_document(
        self,
        document_handle: NativeNodeId,
    ) -> Option<NativeNodeId> {
        // SAFETY: the callback borrows the consumer only for this parser read.
        unsafe { (self.document_element_handle_for_document)(self.data, document_handle) }
    }

    fn document_body_handle_for_document(
        self,
        document_handle: NativeNodeId,
    ) -> Option<NativeNodeId> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.document_body_handle_for_document)(self.data, document_handle) }
    }

    fn template_contents_handle(self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.template_contents_handle)(self.data, node_id) }
    }

    fn is_html_element_named(self, node_id: NativeNodeId, local_name: &str) -> bool {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.is_html_element_named)(self.data, node_id, local_name) }
    }

    fn is_external_async_classic_candidate(self, node_id: NativeNodeId) -> bool {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.is_external_async_classic_candidate)(self.data, node_id) }
    }

    fn parser_script_read(self, node_id: NativeNodeId) -> Option<ParserScriptRead> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.parser_script_read)(self.data, node_id) }
    }

    fn stylesheet_element(self, node_id: NativeNodeId) -> Option<StylesheetElementRead> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.stylesheet_element)(self.data, node_id) }
    }

    fn child_text_content(self, node_id: NativeNodeId) -> String {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.child_text_content)(self.data, node_id) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParserDomMutation {
    AppendChild {
        parent: NativeNodeId,
        child: NativeNodeId,
    },
    InsertBefore {
        parent: NativeNodeId,
        child: NativeNodeId,
        reference_child: Option<NativeNodeId>,
    },
    RemoveChild {
        parent: NativeNodeId,
        child: NativeNodeId,
    },
}

impl ParserDomMutation {
    pub fn apply_to_dom_host(self, host: &mut DomHost) -> DomMutationEffects {
        match self {
            Self::AppendChild { parent, child } => {
                host.parser_insert_before_effects(parent, child, None)
            }
            Self::InsertBefore {
                parent,
                child,
                reference_child,
            } => host.parser_insert_before_effects(parent, child, reference_child),
            Self::RemoveChild { parent, child } => host.remove_child_effects(parent, child),
        }
    }

    /// Applies a parser tree edit to an unexposed staging fragment.
    ///
    /// The fragment acquires normal Web mutation semantics when its roots are
    /// inserted into the live tree. Running the observer/style/slot pipeline
    /// for every tokenizer splice before then is redundant and expensive.
    pub fn apply_to_detached_dom_host(self, host: &mut DomHost) -> bool {
        match self {
            Self::AppendChild { parent, child } => host.append_detached_parser_child(parent, child),
            Self::InsertBefore {
                parent,
                child,
                reference_child,
            } => host.insert_before_without_mutation_effects(parent, child, reference_child),
            Self::RemoveChild { parent, child } => {
                host.remove_child_without_mutation_effects(parent, child)
            }
        }
    }
}

pub trait ParserDomMutationConsumer {
    fn parser_template_contents_owner_document(&mut self, document: NativeNodeId) -> NativeNodeId;

    /// Return a dynamic script parent whose child insertion steps need to run
    /// after the tree sink releases its structural borrow.
    fn apply_parser_dom_mutation(&mut self, mutation: ParserDomMutation) -> Option<NativeNodeId>;

    fn prepare_script_after_child_insertion(&mut self, _script: NativeNodeId) {}

    fn create_element_for_document_without_attributes(
        &mut self,
        document_handle: NativeNodeId,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> NativeNodeId;

    fn create_parser_element_for_document_without_attributes(
        &mut self,
        construction: &ParserConstruction,
        document_handle: NativeNodeId,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> NativeNodeId;

    /// Token delivery keeps interned names intact. Consumers that only
    /// implement the string API still receive the same name components.
    fn create_parser_element_with_name(
        &mut self,
        construction: &ParserConstruction,
        document_handle: NativeNodeId,
        name: QualName,
    ) -> NativeNodeId {
        self.create_parser_element_for_document_without_attributes(
            construction,
            document_handle,
            name.local.to_string(),
            name.ns.to_string(),
            name.prefix.map(|prefix| prefix.to_string()),
        )
    }

    fn add_attrs_if_missing_for_parser(&mut self, node_id: NativeNodeId, attrs: ParserAttributes);

    fn apply_parser_registry_association(
        &mut self,
        _association: ParserCustomElementRegistryAssociation,
    ) -> bool {
        false
    }

    fn create_text_node(&mut self, document_handle: NativeNodeId, text: String) -> NativeNodeId;

    fn create_comment(&mut self, document_handle: NativeNodeId, text: String) -> NativeNodeId;

    fn create_processing_instruction(
        &mut self,
        document_handle: NativeNodeId,
        target: String,
        data: String,
    ) -> NativeNodeId;

    fn create_cdata_section(&mut self, document_handle: NativeNodeId, data: String)
    -> NativeNodeId;

    fn create_document_type(
        &mut self,
        document_handle: NativeNodeId,
        name: String,
        public_id: String,
        system_id: String,
    ) -> NativeNodeId;

    /// Return notifications for text coalescing just as for node insertion.
    /// The sink delivers them after releasing its structural borrow.
    fn prepend_text_to_text_node(
        &mut self,
        node_id: NativeNodeId,
        text: String,
    ) -> DomMutationEffects;

    fn append_text_to_text_node(
        &mut self,
        node_id: NativeNodeId,
        text: String,
    ) -> DomMutationEffects;

    fn push_parse_error(&mut self, error: String);

    fn set_html_quirks_mode_for_parser(&mut self, quirks_mode: QuirksMode);

    fn mark_script_already_started_for_parser(&mut self, node_id: NativeNodeId);

    fn mark_unclosed_form_control_for_parser(&mut self, node_id: NativeNodeId);

    /// Complete the session-owned element and deliver its DOM lifecycle effects.
    fn finish_parsing_children(&mut self, construction: &ParserConstruction, node_id: NativeNodeId);

    fn maybe_clone_an_option_into_selectedcontent(&mut self, _node_id: NativeNodeId) {}

    fn attach_declarative_shadow_for_parser(
        &mut self,
        host_id: NativeNodeId,
        template_id: NativeNodeId,
        attrs: Vec<NativeAttribute>,
    ) -> bool;

    fn associate_parser_form_owner(&mut self, target: NativeNodeId, form: NativeNodeId) -> bool;
}

#[derive(Clone, Copy)]
struct ParserDomMutationSink {
    data: NonNull<()>,
    apply: unsafe fn(NonNull<()>, ParserDomMutation) -> Option<ParserScriptPreparation>,
    parser_template_contents_owner_document: unsafe fn(NonNull<()>, NativeNodeId) -> NativeNodeId,
    create_element_for_document_without_attributes:
        unsafe fn(NonNull<()>, NativeNodeId, String, String, Option<String>) -> NativeNodeId,
    create_parser_element_with_name:
        unsafe fn(NonNull<()>, &ParserConstruction, NativeNodeId, QualName) -> NativeNodeId,
    add_attrs_if_missing_for_parser: unsafe fn(NonNull<()>, NativeNodeId, ParserAttributes),
    apply_parser_registry_association:
        unsafe fn(NonNull<()>, ParserCustomElementRegistryAssociation) -> bool,
    create_text_node: unsafe fn(NonNull<()>, NativeNodeId, String) -> NativeNodeId,
    create_comment: unsafe fn(NonNull<()>, NativeNodeId, String) -> NativeNodeId,
    create_processing_instruction:
        unsafe fn(NonNull<()>, NativeNodeId, String, String) -> NativeNodeId,
    create_cdata_section: unsafe fn(NonNull<()>, NativeNodeId, String) -> NativeNodeId,
    create_document_type:
        unsafe fn(NonNull<()>, NativeNodeId, String, String, String) -> NativeNodeId,
    prepend_text_to_text_node: unsafe fn(NonNull<()>, NativeNodeId, String) -> DomMutationEffects,
    append_text_to_text_node: unsafe fn(NonNull<()>, NativeNodeId, String) -> DomMutationEffects,
    push_parse_error: unsafe fn(NonNull<()>, String),
    set_html_quirks_mode_for_parser: unsafe fn(NonNull<()>, QuirksMode),
    mark_script_already_started_for_parser: unsafe fn(NonNull<()>, NativeNodeId),
    mark_unclosed_form_control_for_parser: unsafe fn(NonNull<()>, NativeNodeId),
    finish_parsing_children: unsafe fn(NonNull<()>, &ParserConstruction, NativeNodeId),
    maybe_clone_an_option_into_selectedcontent: unsafe fn(NonNull<()>, NativeNodeId),
    attach_declarative_shadow_for_parser:
        unsafe fn(NonNull<()>, NativeNodeId, NativeNodeId, Vec<NativeAttribute>) -> bool,
    associate_parser_form_owner: unsafe fn(NonNull<()>, NativeNodeId, NativeNodeId) -> bool,
}

impl ParserDomMutationSink {
    unsafe fn from_consumer_unchecked<T: ParserDomMutationConsumer>(consumer: &mut T) -> Self {
        unsafe fn apply_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            mutation: ParserDomMutation,
        ) -> Option<ParserScriptPreparation> {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            let script =
                unsafe { data.cast::<T>().as_mut() }.apply_parser_dom_mutation(mutation)?;
            Some(ParserScriptPreparation {
                data,
                script,
                prepare: prepare_script_impl::<T>,
            })
        }

        unsafe fn prepare_script_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            script: NativeNodeId,
        ) {
            // SAFETY: the same consumer owns the insertion and the script callback.
            unsafe { data.cast::<T>().as_mut() }.prepare_script_after_child_insertion(script);
        }
        unsafe fn parser_template_contents_owner_document_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            document: NativeNodeId,
        ) -> NativeNodeId {
            // SAFETY: the parser step keeps the consumer live and exclusive.
            unsafe { data.cast::<T>().as_mut() }.parser_template_contents_owner_document(document)
        }
        unsafe fn create_element_for_document_without_attributes_impl<
            T: ParserDomMutationConsumer,
        >(
            data: NonNull<()>,
            document_handle: NativeNodeId,
            local_name: String,
            namespace: String,
            prefix: Option<String>,
        ) -> NativeNodeId {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.create_element_for_document_without_attributes(
                document_handle,
                local_name,
                namespace,
                prefix,
            )
        }
        unsafe fn create_parser_element_with_name_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            construction: &ParserConstruction,
            document_handle: NativeNodeId,
            name: QualName,
        ) -> NativeNodeId {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.create_parser_element_with_name(
                construction,
                document_handle,
                name,
            )
        }
        unsafe fn add_attrs_if_missing_for_parser_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
            attrs: ParserAttributes,
        ) {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.add_attrs_if_missing_for_parser(node_id, attrs);
        }
        unsafe fn apply_parser_registry_association_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            association: ParserCustomElementRegistryAssociation,
        ) -> bool {
            // SAFETY: the parser step keeps the consumer live and exclusive.
            unsafe { data.cast::<T>().as_mut() }.apply_parser_registry_association(association)
        }
        unsafe fn create_text_node_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            document_handle: NativeNodeId,
            text: String,
        ) -> NativeNodeId {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.create_text_node(document_handle, text)
        }
        unsafe fn create_comment_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            document_handle: NativeNodeId,
            text: String,
        ) -> NativeNodeId {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.create_comment(document_handle, text)
        }
        unsafe fn create_processing_instruction_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            document_handle: NativeNodeId,
            target: String,
            data_text: String,
        ) -> NativeNodeId {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.create_processing_instruction(
                document_handle,
                target,
                data_text,
            )
        }
        unsafe fn create_cdata_section_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            document_handle: NativeNodeId,
            cdata: String,
        ) -> NativeNodeId {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.create_cdata_section(document_handle, cdata)
        }
        unsafe fn create_document_type_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            document_handle: NativeNodeId,
            name: String,
            public_id: String,
            system_id: String,
        ) -> NativeNodeId {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.create_document_type(
                document_handle,
                name,
                public_id,
                system_id,
            )
        }
        unsafe fn prepend_text_to_text_node_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
            text: String,
        ) -> DomMutationEffects {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.prepend_text_to_text_node(node_id, text)
        }
        unsafe fn append_text_to_text_node_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
            text: String,
        ) -> DomMutationEffects {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.append_text_to_text_node(node_id, text)
        }
        unsafe fn push_parse_error_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            error: String,
        ) {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.push_parse_error(error);
        }
        unsafe fn set_html_quirks_mode_for_parser_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            quirks_mode: QuirksMode,
        ) {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.set_html_quirks_mode_for_parser(quirks_mode);
        }
        unsafe fn mark_script_already_started_for_parser_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.mark_script_already_started_for_parser(node_id);
        }
        unsafe fn mark_unclosed_form_control_for_parser_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.mark_unclosed_form_control_for_parser(node_id);
        }
        unsafe fn finish_parsing_children_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            construction: &ParserConstruction,
            node_id: NativeNodeId,
        ) {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.finish_parsing_children(construction, node_id);
        }
        unsafe fn maybe_clone_an_option_into_selectedcontent_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            node_id: NativeNodeId,
        ) {
            // SAFETY: ParserDomMutationSink::from_consumer requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }
                .maybe_clone_an_option_into_selectedcontent(node_id);
        }
        unsafe fn attach_declarative_shadow_for_parser_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            host_id: NativeNodeId,
            template_id: NativeNodeId,
            attrs: Vec<NativeAttribute>,
        ) -> bool {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.attach_declarative_shadow_for_parser(
                host_id,
                template_id,
                attrs,
            )
        }
        unsafe fn associate_parser_form_owner_impl<T: ParserDomMutationConsumer>(
            data: NonNull<()>,
            target: NativeNodeId,
            form: NativeNodeId,
        ) -> bool {
            // SAFETY: ParserDomMutationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.associate_parser_form_owner(target, form)
        }

        Self {
            data: NonNull::from(consumer).cast(),
            apply: apply_impl::<T>,
            parser_template_contents_owner_document: parser_template_contents_owner_document_impl::<
                T,
            >,
            create_element_for_document_without_attributes:
                create_element_for_document_without_attributes_impl::<T>,
            create_parser_element_with_name: create_parser_element_with_name_impl::<T>,
            add_attrs_if_missing_for_parser: add_attrs_if_missing_for_parser_impl::<T>,
            apply_parser_registry_association: apply_parser_registry_association_impl::<T>,
            create_text_node: create_text_node_impl::<T>,
            create_comment: create_comment_impl::<T>,
            create_processing_instruction: create_processing_instruction_impl::<T>,
            create_cdata_section: create_cdata_section_impl::<T>,
            create_document_type: create_document_type_impl::<T>,
            prepend_text_to_text_node: prepend_text_to_text_node_impl::<T>,
            append_text_to_text_node: append_text_to_text_node_impl::<T>,
            push_parse_error: push_parse_error_impl::<T>,
            set_html_quirks_mode_for_parser: set_html_quirks_mode_for_parser_impl::<T>,
            mark_script_already_started_for_parser: mark_script_already_started_for_parser_impl::<T>,
            mark_unclosed_form_control_for_parser: mark_unclosed_form_control_for_parser_impl::<T>,
            finish_parsing_children: finish_parsing_children_impl::<T>,
            maybe_clone_an_option_into_selectedcontent:
                maybe_clone_an_option_into_selectedcontent_impl::<T>,
            attach_declarative_shadow_for_parser: attach_declarative_shadow_for_parser_impl::<T>,
            associate_parser_form_owner: associate_parser_form_owner_impl::<T>,
        }
    }

    fn apply(self, mutation: ParserDomMutation) -> Option<ParserScriptPreparation> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.apply)(self.data, mutation) }
    }

    fn parser_template_contents_owner_document(self, document: NativeNodeId) -> NativeNodeId {
        // SAFETY: the consumer remains live for the current runtime-DOM step.
        unsafe { (self.parser_template_contents_owner_document)(self.data, document) }
    }

    fn create_element_for_document_without_attributes(
        self,
        document_handle: NativeNodeId,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> NativeNodeId {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe {
            (self.create_element_for_document_without_attributes)(
                self.data,
                document_handle,
                local_name,
                namespace,
                prefix,
            )
        }
    }

    fn create_parser_element_with_name(
        self,
        construction: &ParserConstruction,
        document_handle: NativeNodeId,
        name: QualName,
    ) -> NativeNodeId {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe {
            (self.create_parser_element_with_name)(self.data, construction, document_handle, name)
        }
    }

    fn add_attrs_if_missing_for_parser(self, node_id: NativeNodeId, attrs: ParserAttributes) {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.add_attrs_if_missing_for_parser)(self.data, node_id, attrs) };
    }

    fn apply_parser_registry_association(
        self,
        association: ParserCustomElementRegistryAssociation,
    ) -> bool {
        // SAFETY: the consumer remains live for the current parser step.
        unsafe { (self.apply_parser_registry_association)(self.data, association) }
    }

    fn create_text_node(self, document_handle: NativeNodeId, text: String) -> NativeNodeId {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.create_text_node)(self.data, document_handle, text) }
    }

    fn create_comment(self, document_handle: NativeNodeId, text: String) -> NativeNodeId {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.create_comment)(self.data, document_handle, text) }
    }

    fn create_processing_instruction(
        self,
        document_handle: NativeNodeId,
        target: String,
        data: String,
    ) -> NativeNodeId {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.create_processing_instruction)(self.data, document_handle, target, data) }
    }

    fn create_cdata_section(self, document_handle: NativeNodeId, data: String) -> NativeNodeId {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.create_cdata_section)(self.data, document_handle, data) }
    }

    fn create_document_type(
        self,
        document_handle: NativeNodeId,
        name: String,
        public_id: String,
        system_id: String,
    ) -> NativeNodeId {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe {
            (self.create_document_type)(self.data, document_handle, name, public_id, system_id)
        }
    }

    fn prepend_text_to_text_node(self, node_id: NativeNodeId, text: String) -> DomMutationEffects {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.prepend_text_to_text_node)(self.data, node_id, text) }
    }

    fn append_text_to_text_node(self, node_id: NativeNodeId, text: String) -> DomMutationEffects {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.append_text_to_text_node)(self.data, node_id, text) }
    }

    fn push_parse_error(self, error: String) {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.push_parse_error)(self.data, error) };
    }

    fn set_html_quirks_mode_for_parser(self, quirks_mode: QuirksMode) {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.set_html_quirks_mode_for_parser)(self.data, quirks_mode) };
    }

    fn mark_script_already_started_for_parser(self, node_id: NativeNodeId) {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.mark_script_already_started_for_parser)(self.data, node_id) };
    }

    fn mark_unclosed_form_control_for_parser(self, node_id: NativeNodeId) {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.mark_unclosed_form_control_for_parser)(self.data, node_id) };
    }

    fn finish_parsing_children(self, construction: &ParserConstruction, node_id: NativeNodeId) {
        // SAFETY: the consumer remains live and exclusive for this parser step.
        unsafe { (self.finish_parsing_children)(self.data, construction, node_id) };
    }

    fn maybe_clone_an_option_into_selectedcontent(self, node_id: NativeNodeId) {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.maybe_clone_an_option_into_selectedcontent)(self.data, node_id) };
    }

    fn attach_declarative_shadow_for_parser(
        self,
        host_id: NativeNodeId,
        template_id: NativeNodeId,
        attrs: Vec<NativeAttribute>,
    ) -> bool {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe {
            (self.attach_declarative_shadow_for_parser)(self.data, host_id, template_id, attrs)
        }
    }

    fn associate_parser_form_owner(self, target: NativeNodeId, form: NativeNodeId) -> bool {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.associate_parser_form_owner)(self.data, target, form) }
    }
}

pub struct ParserElementCreationRequest<'a> {
    pub construction: &'a ParserConstruction,
    pub document_handle: NativeNodeId,
    pub intended_parent: Option<NativeNodeId>,
    pub local_name: &'a str,
    pub namespace: &'a str,
    pub prefix: Option<&'a str>,
    pub attributes: &'a ParserAttributes,
}

pub trait ParserElementCreationConsumer {
    fn create_parser_element(
        &mut self,
        request: ParserElementCreationRequest<'_>,
    ) -> Option<NativeNodeId>;
}

#[derive(Clone, Copy)]
struct ParserElementCreationSink {
    data: NonNull<()>,
    create:
        for<'a> unsafe fn(NonNull<()>, ParserElementCreationRequest<'a>) -> Option<NativeNodeId>,
}

/// Step-scoped sink bundle for mutating the runtime-owned DOM during one
/// parser pump.
///
/// The parser crate stores only callable sinks here, never a live `DomHost`
/// pointer or owner token. TreeSink callbacks may synchronously re-enter the
/// renderer for custom-element construction, but this bundle must not be stored
/// in async work, microtasks, reactions, or scheduler queues.
pub(super) struct ParserRuntimeDomSinks {
    dom_read_sink: ParserDomReadSink,
    dom_mutation_sink: ParserDomMutationSink,
    mutation_effect_sink: ParserMutationEffectSink,
    element_creation_sink: Option<ParserElementCreationSink>,
}

impl ParserRuntimeDomSinks {
    fn new(
        dom_read_sink: ParserDomReadSink,
        dom_mutation_sink: ParserDomMutationSink,
        mutation_effect_sink: ParserMutationEffectSink,
        element_creation_sink: Option<ParserElementCreationSink>,
    ) -> Self {
        Self {
            dom_read_sink,
            dom_mutation_sink,
            mutation_effect_sink,
            element_creation_sink,
        }
    }

    /// Creates an erased bundle whose pointers are valid only while `consumer`
    /// remains exclusively borrowed by the enclosing scoped parser operation.
    pub(super) unsafe fn from_consumer<T>(consumer: &mut T) -> Self
    where
        T: ParserDomReadConsumer
            + ParserDomMutationConsumer
            + ParserMutationEffectConsumer
            + ParserElementCreationConsumer,
    {
        Self::new(
            // SAFETY: the scoped DocumentStream entrypoint keeps the one mutable
            // consumer borrow alive until its Drop guard removes this bundle.
            unsafe { ParserDomReadSink::from_consumer_unchecked(&mut *consumer) },
            // SAFETY: callbacks are invoked serially during the same scoped pump.
            unsafe { ParserDomMutationSink::from_consumer_unchecked(&mut *consumer) },
            // SAFETY: callbacks are invoked serially during the same scoped pump.
            unsafe { ParserMutationEffectSink::from_consumer_unchecked(&mut *consumer) },
            Some(
                // SAFETY: callbacks are invoked serially during the same scoped pump.
                unsafe { ParserElementCreationSink::from_consumer_unchecked(&mut *consumer) },
            ),
        )
    }

    pub(super) unsafe fn from_consumer_without_element_creation<T>(consumer: &mut T) -> Self
    where
        T: ParserDomReadConsumer + ParserDomMutationConsumer + ParserMutationEffectConsumer,
    {
        Self::new(
            // SAFETY: the scoped DocumentStream entrypoint keeps the one mutable
            // consumer borrow alive until its Drop guard removes this bundle.
            unsafe { ParserDomReadSink::from_consumer_unchecked(&mut *consumer) },
            // SAFETY: callbacks are invoked serially during the same scoped pump.
            unsafe { ParserDomMutationSink::from_consumer_unchecked(&mut *consumer) },
            // SAFETY: callbacks are invoked serially during the same scoped pump.
            unsafe { ParserMutationEffectSink::from_consumer_unchecked(&mut *consumer) },
            None,
        )
    }

    pub(super) unsafe fn from_consumers<T, E>(consumer: &mut T, element_consumer: &mut E) -> Self
    where
        T: ParserDomReadConsumer + ParserDomMutationConsumer + ParserMutationEffectConsumer,
        E: ParserElementCreationConsumer,
    {
        Self::new(
            // SAFETY: the scoped DocumentStream entrypoint keeps both disjoint
            // mutable borrows alive until its Drop guard removes this bundle.
            unsafe { ParserDomReadSink::from_consumer_unchecked(&mut *consumer) },
            // SAFETY: callbacks are invoked serially during the same scoped pump.
            unsafe { ParserDomMutationSink::from_consumer_unchecked(&mut *consumer) },
            // SAFETY: callbacks are invoked serially during the same scoped pump.
            unsafe { ParserMutationEffectSink::from_consumer_unchecked(&mut *consumer) },
            Some(
                // SAFETY: `element_consumer` is a distinct exclusive borrow.
                unsafe {
                    ParserElementCreationSink::from_consumer_unchecked(&mut *element_consumer)
                },
            ),
        )
    }

    fn mutation_effect_sink(&self) -> ParserMutationEffectSink {
        self.mutation_effect_sink
    }

    fn dom_read_sink(&self) -> ParserDomReadSink {
        self.dom_read_sink
    }

    fn dom_mutation_sink(&self) -> ParserDomMutationSink {
        self.dom_mutation_sink
    }

    fn element_creation_sink(&self) -> Option<ParserElementCreationSink> {
        self.element_creation_sink
    }
}

impl ParserElementCreationSink {
    unsafe fn from_consumer_unchecked<T: ParserElementCreationConsumer>(consumer: &mut T) -> Self {
        unsafe fn create_impl<T: ParserElementCreationConsumer>(
            data: NonNull<()>,
            request: ParserElementCreationRequest<'_>,
        ) -> Option<NativeNodeId> {
            // SAFETY: ParserElementCreationSink::from_consumer_unchecked requires the
            // pointed-to consumer to remain live and exclusive for the pump step.
            unsafe { data.cast::<T>().as_mut() }.create_parser_element(request)
        }

        Self {
            data: NonNull::from(consumer).cast(),
            create: create_impl::<T>,
        }
    }

    fn create_parser_element(
        self,
        request: ParserElementCreationRequest<'_>,
    ) -> Option<NativeNodeId> {
        // SAFETY: construction ties the raw pointer and callback to the same
        // consumer remains live for the current runtime-DOM sink step.
        unsafe { (self.create)(self.data, request) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ParserInsertionPoint {
    pub(super) parent: NativeNodeId,
    pub(super) reference_child: Option<NativeNodeId>,
}

struct ParserScriptPreparation {
    data: NonNull<()>,
    script: NativeNodeId,
    prepare: unsafe fn(NonNull<()>, NativeNodeId),
}

pub(super) struct ParserMutationEffectDelivery {
    script: Option<ParserScriptPreparation>,
    effects: DomMutationEffects,
    sink: Option<ParserMutationEffectSink>,
    runtime_dom_sinks_active: bool,
}

impl ParserMutationEffectDelivery {
    fn none() -> Self {
        Self {
            script: None,
            effects: DomMutationEffects::default(),
            sink: None,
            runtime_dom_sinks_active: false,
        }
    }

    pub(super) fn consume(self) {
        if let Some(script) = self.script {
            // One token can insert multiple nodes. Script may change the next
            // insertion point, so waiting for the end of the token is too late.
            // SAFETY: delivery is consumed within the current runtime sink step.
            unsafe { (script.prepare)(script.data, script.script) };
        }
        if !self.effects.did_change() {
            return;
        }
        if let Some(sink) = self.sink {
            sink.consume(self.effects);
            return;
        }
        assert!(
            !self.runtime_dom_sinks_active,
            "runtime DOM sink mutation requires an external mutation effect sink"
        );
        // Before bootstrap the parser still owns the initial DomHost. The DOM
        // mutation itself has already happened synchronously, and there is no
        // runtime owner yet that could observe records, reactions, style work, or
        // connected-script work. Parser mutation against the live DOM
        // owner must use the explicit sink above.
    }
}

fn template_contents_handle_in_host(host: &DomHost, node_id: NativeNodeId) -> Option<NativeNodeId> {
    host.parser_template_contents_handle(node_id)
}

fn is_html_element_named_in_host(host: &DomHost, node_id: NativeNodeId, local_name: &str) -> bool {
    host.dom().is_html_element_named(node_id, local_name)
}

fn is_external_async_classic_candidate_in_host(host: &DomHost, node_id: NativeNodeId) -> bool {
    let Some(element) = host.node(node_id).and_then(Node::as_element) else {
        return false;
    };
    if !element.is_script_element() {
        return false;
    }
    if element.script_source_attribute().is_none() || element.attribute("async").is_none() {
        return false;
    }
    if element.is_html_script() && element.attribute("nomodule").is_some() {
        return false;
    }
    let Some(script_type) = element.attribute("type") else {
        return true;
    };
    if script_type.is_empty() {
        return true;
    }
    moli_script::classify_script_kind(Some(script_type)) == moli_page_types::ScriptKind::Classic
}

fn is_preload_link_candidate(
    token_local_name: &str,
    token_namespace: &str,
    token_attributes: &[NativeAttribute],
) -> bool {
    if token_namespace != "http://www.w3.org/1999/xhtml" || token_local_name != "link" {
        return false;
    }
    let mut has_preload_rel = false;
    let mut has_non_empty_href = false;
    for attribute in token_attributes {
        match attribute.local_name() {
            "rel" => {
                has_preload_rel |= link_rel_includes_token(attribute.value(), "modulepreload")
                    || link_rel_includes_token(attribute.value(), "preload");
            }
            "href" => {
                has_non_empty_href |= !attribute.value().trim().is_empty();
            }
            _ => {}
        }
    }
    has_preload_rel && has_non_empty_href
}

fn is_meta_csp_candidate(
    token_local_name: &str,
    _token_namespace: &str,
    token_attributes: &[NativeAttribute],
) -> bool {
    token_local_name == "meta"
        && token_attributes.iter().any(|attribute| {
            attribute.local_name().eq_ignore_ascii_case("http-equiv")
                && attribute
                    .value()
                    .eq_ignore_ascii_case("content-security-policy")
        })
}

fn parser_script_read_in_host(host: &DomHost, node_id: NativeNodeId) -> Option<ParserScriptRead> {
    <DomHost as ParserPlanningReadView>::parser_script_read(host, node_id)
}

fn stylesheet_element_in_host(
    host: &DomHost,
    node_id: NativeNodeId,
) -> Option<StylesheetElementRead> {
    StylesheetElementRead::from_dom(host.dom(), node_id)
}

fn child_text_content_in_host(host: &DomHost, node_id: NativeNodeId) -> String {
    host.dom().child_text_content(node_id)
}

#[cfg(test)]
struct TestMutationEffectCollector<'a> {
    host: *mut DomHost,
    effects: &'a mut DomMutationEffects,
    panic_on_mutation: bool,
    finish_texts: Option<&'a mut Vec<String>>,
}

#[cfg(test)]
impl ParserDomReadConsumer for TestMutationEffectCollector<'_> {
    fn plan_html_content_patch(
        &mut self,
        scope: NativeNodeId,
        name: &str,
    ) -> Option<HtmlContentPatchPlan> {
        unsafe { &*self.host }.plan_html_content_patch(scope, name)
    }

    fn stylesheet_media_matches(&mut self, media: &str) -> bool {
        // SAFETY: the fixture keeps its DomHost alive throughout this parser step.
        unsafe { &*self.host }.media_query_matches(media)
    }

    fn node_exists(&mut self, node_id: NativeNodeId) -> bool {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }.node(node_id).is_some()
    }

    fn is_connected(&mut self, node_id: NativeNodeId) -> bool {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }.is_connected(node_id)
    }

    fn is_text_node(&mut self, node_id: NativeNodeId) -> bool {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }
            .node(node_id)
            .and_then(Node::as_text)
            .is_some()
    }

    fn owner_document(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }.owner_document_handle(node_id)
    }

    fn parent_node(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }
            .node(node_id)
            .and_then(Node::parent_node)
    }

    fn previous_sibling(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }
            .node(node_id)
            .and_then(Node::prev_sibling)
    }

    fn last_child(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }
            .node(node_id)
            .and_then(Node::last_child)
    }

    fn child_handles(&mut self, node_id: NativeNodeId) -> Vec<NativeNodeId> {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }.child_handles(node_id).collect()
    }

    fn document_element_handle_for_document(
        &mut self,
        document_handle: NativeNodeId,
    ) -> Option<NativeNodeId> {
        // SAFETY: the test keeps the DomHost alive throughout the parser step.
        unsafe { &*self.host }
            .dom()
            .document_element_handle_for_document(document_handle)
    }

    fn document_body_handle_for_document(
        &mut self,
        document_handle: NativeNodeId,
    ) -> Option<NativeNodeId> {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }.document_body_handle_for_document(document_handle)
    }

    fn template_contents_handle(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        template_contents_handle_in_host(unsafe { &*self.host }, node_id)
    }

    fn is_html_element_named(&mut self, node_id: NativeNodeId, local_name: &str) -> bool {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        is_html_element_named_in_host(unsafe { &*self.host }, node_id, local_name)
    }

    fn is_external_async_classic_candidate(&mut self, node_id: NativeNodeId) -> bool {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        is_external_async_classic_candidate_in_host(unsafe { &*self.host }, node_id)
    }

    fn parser_script_read(&mut self, node_id: NativeNodeId) -> Option<ParserScriptRead> {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        parser_script_read_in_host(unsafe { &*self.host }, node_id)
    }

    fn stylesheet_element(&mut self, node_id: NativeNodeId) -> Option<StylesheetElementRead> {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        stylesheet_element_in_host(unsafe { &*self.host }, node_id)
    }

    fn child_text_content(&mut self, node_id: NativeNodeId) -> String {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        child_text_content_in_host(unsafe { &*self.host }, node_id)
    }
}

#[cfg(test)]
impl ParserDomMutationConsumer for TestMutationEffectCollector<'_> {
    fn parser_template_contents_owner_document(&mut self, document: NativeNodeId) -> NativeNodeId {
        // SAFETY: the test keeps the DomHost alive for this parser pump step.
        unsafe { &mut *self.host }.parser_template_contents_owner_document(document)
    }

    fn apply_parser_dom_mutation(&mut self, mutation: ParserDomMutation) -> Option<NativeNodeId> {
        if self.panic_on_mutation {
            self.panic_on_mutation = false;
            panic!("test parser mutation panic");
        }
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        let effects = mutation.apply_to_dom_host(unsafe { &mut *self.host });
        self.effects.merge(effects);
        None
    }

    fn create_element_for_document_without_attributes(
        &mut self,
        document_handle: NativeNodeId,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> NativeNodeId {
        // SAFETY: tests keep the DomHost alive and exclusive for this parser step.
        unsafe { &mut *self.host }.create_element_without_attributes_for_document(
            document_handle,
            local_name,
            namespace,
            prefix,
        )
    }

    fn create_parser_element_for_document_without_attributes(
        &mut self,
        construction: &ParserConstruction,
        document_handle: NativeNodeId,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> NativeNodeId {
        // SAFETY: tests keep the DomHost alive and exclusive for this parser step.
        construction.create_element(
            unsafe { &mut *self.host },
            document_handle,
            local_name,
            namespace,
            prefix,
        )
    }

    fn add_attrs_if_missing_for_parser(&mut self, node_id: NativeNodeId, attrs: ParserAttributes) {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.add_attrs_if_missing_for_parser(node_id, attrs);
    }

    fn create_text_node(&mut self, document_handle: NativeNodeId, text: String) -> NativeNodeId {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.create_text_node_for_document(document_handle, text)
    }

    fn create_comment(&mut self, document_handle: NativeNodeId, text: String) -> NativeNodeId {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.create_comment_for_document(document_handle, &text)
    }

    fn create_processing_instruction(
        &mut self,
        document_handle: NativeNodeId,
        target: String,
        data: String,
    ) -> NativeNodeId {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.create_processing_instruction_for_document(
            document_handle,
            &target,
            &data,
        )
    }

    fn create_cdata_section(
        &mut self,
        document_handle: NativeNodeId,
        data: String,
    ) -> NativeNodeId {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.create_cdata_section_for_document(document_handle, &data)
    }

    fn create_document_type(
        &mut self,
        document_handle: NativeNodeId,
        name: String,
        public_id: String,
        system_id: String,
    ) -> NativeNodeId {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.create_document_type_for_document(
            document_handle,
            &name,
            &public_id,
            &system_id,
        )
    }

    fn prepend_text_to_text_node(
        &mut self,
        node_id: NativeNodeId,
        text: String,
    ) -> DomMutationEffects {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        prepend_text_to_text_node_in_host(unsafe { &mut *self.host }, node_id, text)
    }

    fn append_text_to_text_node(
        &mut self,
        node_id: NativeNodeId,
        text: String,
    ) -> DomMutationEffects {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        append_text_to_text_node_in_host(unsafe { &mut *self.host }, node_id, text)
    }

    fn push_parse_error(&mut self, error: String) {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.push_parse_error(error);
    }

    fn set_html_quirks_mode_for_parser(&mut self, quirks_mode: QuirksMode) {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.set_html_quirks_mode_for_parser(quirks_mode);
    }

    fn mark_script_already_started_for_parser(&mut self, node_id: NativeNodeId) {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        let _ = unsafe { &mut *self.host }.set_script_already_started(node_id, true);
    }

    fn mark_unclosed_form_control_for_parser(&mut self, node_id: NativeNodeId) {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        let _ = unsafe { &mut *self.host }.set_blocks_form_submission(node_id, true);
    }

    fn finish_parsing_children(
        &mut self,
        construction: &ParserConstruction,
        node_id: NativeNodeId,
    ) {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        let effects = construction.finish_children(unsafe { &mut *self.host }, node_id);
        self.consume_parser_mutation_effects(effects);
    }

    fn attach_declarative_shadow_for_parser(
        &mut self,
        host_id: NativeNodeId,
        template_id: NativeNodeId,
        attrs: Vec<NativeAttribute>,
    ) -> bool {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.attach_declarative_shadow_for_parser(
            host_id,
            template_id,
            &attrs,
        )
    }

    fn associate_parser_form_owner(&mut self, target: NativeNodeId, form: NativeNodeId) -> bool {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.associate_parser_form_owner(target, form)
    }
}

#[cfg(test)]
impl ParserElementCreationConsumer for TestMutationEffectCollector<'_> {
    fn create_parser_element(
        &mut self,
        _: ParserElementCreationRequest<'_>,
    ) -> Option<NativeNodeId> {
        None
    }
}

#[cfg(test)]
impl ParserMutationEffectConsumer for TestMutationEffectCollector<'_> {
    fn consume_parser_mutation_effects(&mut self, effects: DomMutationEffects) {
        self.effects.merge(effects);
    }

    fn finish_parser_dom_mutations(&mut self) -> std::ops::ControlFlow<()> {
        if let Some(texts) = &mut self.finish_texts {
            // SAFETY: the test owns the host throughout the scoped pump.
            let host = unsafe { &*self.host };
            texts.push(
                host.text_content(host.document_handle())
                    .unwrap_or_default(),
            );
        }
        std::ops::ControlFlow::Continue(())
    }
}

fn prepend_text_to_text_node_in_host(
    host: &mut DomHost,
    node_id: NativeNodeId,
    text: String,
) -> DomMutationEffects {
    let Some(previous) = host.node(node_id).and_then(Node::as_text) else {
        return DomMutationEffects::default();
    };
    let mut merged = text;
    merged.push_str(previous.data());
    host.set_text_content_effects(node_id, &merged)
}

fn append_text_to_text_node_in_host(
    host: &mut DomHost,
    node_id: NativeNodeId,
    text: String,
) -> DomMutationEffects {
    host.append_text_to_text_node_effects(node_id, &text)
}

#[cfg(test)]
struct TestReadTrackingCollector<'a> {
    host: *mut DomHost,
    effects: &'a mut DomMutationEffects,
    read_calls: &'a std::cell::Cell<usize>,
    read_events: Option<&'a std::cell::RefCell<Vec<&'static str>>>,
}

#[cfg(test)]
impl TestReadTrackingCollector<'_> {
    fn record_read(&self) {
        self.read_calls.set(self.read_calls.get() + 1);
    }

    fn record_read_event(&self, event: &'static str) {
        self.record_read();
        if let Some(read_events) = self.read_events {
            read_events.borrow_mut().push(event);
        }
    }
}

#[cfg(test)]
impl ParserDomReadConsumer for TestReadTrackingCollector<'_> {
    fn plan_html_content_patch(
        &mut self,
        scope: NativeNodeId,
        name: &str,
    ) -> Option<HtmlContentPatchPlan> {
        unsafe { &*self.host }.plan_html_content_patch(scope, name)
    }

    fn stylesheet_media_matches(&mut self, media: &str) -> bool {
        // SAFETY: the fixture keeps its DomHost alive throughout this parser step.
        unsafe { &*self.host }.media_query_matches(media)
    }

    fn node_exists(&mut self, node_id: NativeNodeId) -> bool {
        self.record_read();
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }.node(node_id).is_some()
    }

    fn is_connected(&mut self, node_id: NativeNodeId) -> bool {
        self.record_read_event("connected");
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }.is_connected(node_id)
    }

    fn is_text_node(&mut self, node_id: NativeNodeId) -> bool {
        self.record_read();
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }
            .node(node_id)
            .and_then(Node::as_text)
            .is_some()
    }

    fn parent_node(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        self.record_read();
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }
            .node(node_id)
            .and_then(Node::parent_node)
    }

    fn previous_sibling(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        self.record_read();
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }
            .node(node_id)
            .and_then(Node::prev_sibling)
    }

    fn last_child(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        self.record_read();
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }
            .node(node_id)
            .and_then(Node::last_child)
    }

    fn child_handles(&mut self, node_id: NativeNodeId) -> Vec<NativeNodeId> {
        self.record_read();
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }.child_handles(node_id).collect()
    }

    fn document_order_script_handles(
        &mut self,
        document_handle: NativeNodeId,
    ) -> Vec<NativeNodeId> {
        self.record_read_event("document-order-scripts");
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }.script_handles_in_light_subtree(document_handle)
    }

    fn document_order_stylesheet_candidate_handles_before(
        &mut self,
        document_handle: NativeNodeId,
        stop_at: Option<NativeNodeId>,
    ) -> Vec<NativeNodeId> {
        self.record_read_event("document-order-stylesheet-candidates");
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }
            .stylesheet_candidate_handles_before_in_tree_scope(document_handle, stop_at)
    }

    fn owner_document(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        self.record_read_event("owner-document");
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }.owner_document_handle(node_id)
    }

    fn document_element_handle_for_document(
        &mut self,
        document_handle: NativeNodeId,
    ) -> Option<NativeNodeId> {
        self.record_read_event("document-element");
        // SAFETY: the test keeps the DomHost alive throughout the parser step.
        unsafe { &*self.host }
            .dom()
            .document_element_handle_for_document(document_handle)
    }

    fn document_body_handle_for_document(
        &mut self,
        document_handle: NativeNodeId,
    ) -> Option<NativeNodeId> {
        self.record_read_event("document-body");
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &*self.host }.document_body_handle_for_document(document_handle)
    }

    fn template_contents_handle(&mut self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        self.record_read_event("template-contents");
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        template_contents_handle_in_host(unsafe { &*self.host }, node_id)
    }

    fn is_html_element_named(&mut self, node_id: NativeNodeId, local_name: &str) -> bool {
        self.record_read_event("html-element-name");
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        is_html_element_named_in_host(unsafe { &*self.host }, node_id, local_name)
    }

    fn is_external_async_classic_candidate(&mut self, node_id: NativeNodeId) -> bool {
        self.record_read_event("async-classic-candidate");
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        is_external_async_classic_candidate_in_host(unsafe { &*self.host }, node_id)
    }

    fn parser_script_read(&mut self, node_id: NativeNodeId) -> Option<ParserScriptRead> {
        self.record_read_event("parser-script-read");
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        parser_script_read_in_host(unsafe { &*self.host }, node_id)
    }

    fn stylesheet_element(&mut self, node_id: NativeNodeId) -> Option<StylesheetElementRead> {
        self.record_read_event("stylesheet-element");
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        stylesheet_element_in_host(unsafe { &*self.host }, node_id)
    }

    fn child_text_content(&mut self, node_id: NativeNodeId) -> String {
        self.record_read_event("child-text-content");
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        child_text_content_in_host(unsafe { &*self.host }, node_id)
    }
}

#[cfg(test)]
impl ParserDomMutationConsumer for TestReadTrackingCollector<'_> {
    fn parser_template_contents_owner_document(&mut self, document: NativeNodeId) -> NativeNodeId {
        // SAFETY: the test keeps the DomHost alive for this parser pump step.
        unsafe { &mut *self.host }.parser_template_contents_owner_document(document)
    }

    fn apply_parser_dom_mutation(&mut self, mutation: ParserDomMutation) -> Option<NativeNodeId> {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        let effects = mutation.apply_to_dom_host(unsafe { &mut *self.host });
        self.effects.merge(effects);
        None
    }

    fn create_element_for_document_without_attributes(
        &mut self,
        document_handle: NativeNodeId,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> NativeNodeId {
        // SAFETY: tests keep the DomHost alive and exclusive for this parser step.
        unsafe { &mut *self.host }.create_element_without_attributes_for_document(
            document_handle,
            local_name,
            namespace,
            prefix,
        )
    }

    fn create_parser_element_for_document_without_attributes(
        &mut self,
        construction: &ParserConstruction,
        document_handle: NativeNodeId,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> NativeNodeId {
        // SAFETY: tests keep the DomHost alive and exclusive for this parser step.
        construction.create_element(
            unsafe { &mut *self.host },
            document_handle,
            local_name,
            namespace,
            prefix,
        )
    }

    fn add_attrs_if_missing_for_parser(&mut self, node_id: NativeNodeId, attrs: ParserAttributes) {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.add_attrs_if_missing_for_parser(node_id, attrs);
    }

    fn create_text_node(&mut self, document_handle: NativeNodeId, text: String) -> NativeNodeId {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.create_text_node_for_document(document_handle, text)
    }

    fn create_comment(&mut self, document_handle: NativeNodeId, text: String) -> NativeNodeId {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.create_comment_for_document(document_handle, &text)
    }

    fn create_processing_instruction(
        &mut self,
        document_handle: NativeNodeId,
        target: String,
        data: String,
    ) -> NativeNodeId {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.create_processing_instruction_for_document(
            document_handle,
            &target,
            &data,
        )
    }

    fn create_cdata_section(
        &mut self,
        document_handle: NativeNodeId,
        data: String,
    ) -> NativeNodeId {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.create_cdata_section_for_document(document_handle, &data)
    }

    fn create_document_type(
        &mut self,
        document_handle: NativeNodeId,
        name: String,
        public_id: String,
        system_id: String,
    ) -> NativeNodeId {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.create_document_type_for_document(
            document_handle,
            &name,
            &public_id,
            &system_id,
        )
    }

    fn prepend_text_to_text_node(
        &mut self,
        node_id: NativeNodeId,
        text: String,
    ) -> DomMutationEffects {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        prepend_text_to_text_node_in_host(unsafe { &mut *self.host }, node_id, text)
    }

    fn append_text_to_text_node(
        &mut self,
        node_id: NativeNodeId,
        text: String,
    ) -> DomMutationEffects {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        append_text_to_text_node_in_host(unsafe { &mut *self.host }, node_id, text)
    }

    fn push_parse_error(&mut self, error: String) {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.push_parse_error(error);
    }

    fn set_html_quirks_mode_for_parser(&mut self, quirks_mode: QuirksMode) {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.set_html_quirks_mode_for_parser(quirks_mode);
    }

    fn mark_script_already_started_for_parser(&mut self, node_id: NativeNodeId) {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        let _ = unsafe { &mut *self.host }.set_script_already_started(node_id, true);
    }

    fn mark_unclosed_form_control_for_parser(&mut self, node_id: NativeNodeId) {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        let _ = unsafe { &mut *self.host }.set_blocks_form_submission(node_id, true);
    }

    fn finish_parsing_children(
        &mut self,
        construction: &ParserConstruction,
        node_id: NativeNodeId,
    ) {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        let effects = construction.finish_children(unsafe { &mut *self.host }, node_id);
        self.consume_parser_mutation_effects(effects);
    }

    fn attach_declarative_shadow_for_parser(
        &mut self,
        host_id: NativeNodeId,
        template_id: NativeNodeId,
        attrs: Vec<NativeAttribute>,
    ) -> bool {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.attach_declarative_shadow_for_parser(
            host_id,
            template_id,
            &attrs,
        )
    }

    fn associate_parser_form_owner(&mut self, target: NativeNodeId, form: NativeNodeId) -> bool {
        // SAFETY: tests keep the borrowed DomHost pointer alive and route the
        // parser pump through this collector for the duration of the step.
        unsafe { &mut *self.host }.associate_parser_form_owner(target, form)
    }
}

#[cfg(test)]
impl ParserMutationEffectConsumer for TestReadTrackingCollector<'_> {
    fn consume_parser_mutation_effects(&mut self, effects: DomMutationEffects) {
        self.effects.merge(effects);
    }
}

#[cfg(test)]
struct TestElementCreationCollector {
    dom_host: *mut DomHost,
    created_handle: Option<NativeNodeId>,
    saw_no_token_attributes_before_append: bool,
    request_ids_and_intended_parents: Vec<(String, Option<NativeNodeId>)>,
}

#[cfg(test)]
impl ParserElementCreationConsumer for TestElementCreationCollector {
    fn create_parser_element(
        &mut self,
        request: ParserElementCreationRequest<'_>,
    ) -> Option<NativeNodeId> {
        if request.local_name != "x-sync" {
            return None;
        }
        let id = request
            .attributes
            .iter()
            .find(|attribute| attribute.local_name() == "id")
            .map(|attribute| attribute.value().to_owned())
            .unwrap_or_default();
        self.request_ids_and_intended_parents
            .push((id, request.intended_parent));
        // SAFETY: the test keeps the borrowed DomHost pointer alive and
        // exclusively routes this parser pump through the test sink.
        let host = unsafe { &mut *self.dom_host };
        let handle = request.construction.create_element(
            host,
            request.document_handle,
            request.local_name.to_owned(),
            request.namespace.to_owned(),
            request.prefix.map(str::to_owned),
        );
        self.saw_no_token_attributes_before_append = host.get_attribute(handle, "id").is_none();
        host.add_attrs_if_missing_for_parser(handle, request.attributes.clone());
        self.created_handle = Some(handle);
        Some(handle)
    }
}

pub(super) struct ParserStreamHtmlTreeSinkTarget<'host> {
    /// Live runtime steps use callbacks instead of a direct host.
    host: Option<ParserDomHost<'host>>,
    /// Root that html5ever mutates for this parser stream. This is normally a
    /// Document, but fragment parsing targets a detached DocumentFragment.
    parser_root_handle: Option<NativeNodeId>,
    /// Document that owns nodes created by this parser stream. This differs
    /// from `parser_root_handle` only for fragment parsing.
    parser_owner_document_handle: Option<NativeNodeId>,
    /// Parser document URL cached outside the active DomHost so runtime sink
    /// steps do not need to read the document node.
    parser_document_url: Option<Url>,
    /// Runtime-owned read/mutation/effect sinks for the current parser step.
    /// Present only while a runtime DOM sink step is active.
    runtime_dom_sinks: Option<ParserRuntimeDomSinks>,
    suspended_runtime_dom_sinks: Vec<ParserRuntimeDomSinks>,
    /// The actual template insertion target may be an inert fragment or
    /// a declarative shadow root with its own custom element registry.
    next_template_contents_insertion: Option<NativeNodeId>,
    next_content_patch_insertion_parent: Option<NativeNodeId>,
    active_content_patches: Vec<(NativeNodeId, ActiveContentPatch)>,
    sanitizer: Option<ParserSanitizer>,
    fragment_insertion: Option<FragmentInsertion>,
    next_fragment_element_insertion: Option<ParserInsertionPoint>,
    open_template_element_depth: usize,
    pending_open_parser_element: Option<NativeNodeId>,
    open_parser_elements: Vec<OpenParserElement>,
    construction: ParserConstruction,
    allow_declarative_shadow_roots: bool,
    pending_custom_element_registry_associations: Vec<ParserCustomElementRegistryAssociation>,
    state: HtmlTreeSinkState,
}

pub(super) struct FragmentInsertion {
    pub(super) root: NativeNodeId,
    pub(super) target: ParserInsertionPoint,
    pub(super) state: Rc<FragmentStreamState>,
    pub(super) runs_scripts: bool,
}

struct ParserSanitizer {
    config: Box<HtmlSanitizer>,
    inert_document: NativeNodeId,
    omitted: HashMap<NativeNodeId, SanitizerAction>,
    redirects: HashMap<NativeNodeId, ParserInsertionPoint>,
}

impl ParserSanitizer {
    fn new(config: Box<HtmlSanitizer>, inert_document: NativeNodeId) -> Self {
        Self {
            config,
            inert_document,
            omitted: HashMap::new(),
            redirects: HashMap::new(),
        }
    }

    fn note_action(&mut self, node: NativeNodeId, action: SanitizerAction) {
        if action != SanitizerAction::Keep {
            self.omitted.insert(node, action);
        }
    }
}

struct OpenParserElement {
    node_id: NativeNodeId,
    name: QualName,
}

impl OpenParserElement {
    fn is_html_template(&self) -> bool {
        self.name.ns == html5ever::ns!(html)
            && self.name.local == html5ever::local_name!("template")
    }
}

#[cfg(test)]
struct ParserRuntimeDomTargetStep<'a, 'host> {
    target: &'a mut ParserStreamHtmlTreeSinkTarget<'host>,
}

#[cfg(test)]
impl Drop for ParserRuntimeDomTargetStep<'_, '_> {
    fn drop(&mut self) {
        self.target.clear_runtime_dom_sinks_after_parse_step();
    }
}

#[derive(Clone, Copy)]
struct ActiveContentPatch {
    target: NativeNodeId,
    start_marker: NativeNodeId,
    end_marker: Option<NativeNodeId>,
}

impl<'host> ParserStreamHtmlTreeSinkTarget<'host> {
    pub(super) fn mutation_finisher(
        &self,
    ) -> Option<impl FnOnce() -> std::ops::ControlFlow<()> + use<>> {
        let sink = self.runtime_dom_sinks.as_ref()?.mutation_effect_sink();
        Some(move || sink.finish())
    }

    pub(super) fn has_runtime_dom_consumer(&self) -> bool {
        self.runtime_dom_sinks.is_some()
    }

    pub(super) fn new_with_declarative_shadow_roots_and_scripting(
        final_url: Url,
        allow_declarative_shadow_roots: bool,
        scripting_enabled: bool,
    ) -> Self {
        let mut host = DomHost::from_dom(NativeDom::new_html_with_scripting(
            final_url.clone(),
            scripting_enabled,
        ));
        let document_handle = host.document_handle();
        host.set_document_allow_declarative_shadow_roots_for_handle(
            document_handle,
            allow_declarative_shadow_roots,
        );
        Self::document_root(
            final_url,
            document_handle,
            allow_declarative_shadow_roots,
            Some(ParserDomHost::Owned(Box::new(host))),
        )
    }

    pub(super) fn new_xml(final_url: Url) -> Self {
        let host = DomHost::from_dom(NativeDom::new_xml(final_url.clone()));
        Self::document_root(
            final_url,
            host.document_handle(),
            false,
            Some(ParserDomHost::Owned(Box::new(host))),
        )
    }

    pub(super) fn new_live_document_root(final_url: Url, document_handle: NativeNodeId) -> Self {
        Self::document_root(final_url, document_handle, true, None)
    }

    pub(super) fn new_live_xml_document_root(
        final_url: Url,
        document_handle: NativeNodeId,
    ) -> Self {
        Self::document_root(final_url, document_handle, false, None)
    }

    pub(super) fn new_inert_document(
        host: &'host mut DomHost,
        document: NativeNodeId,
        allow_declarative_shadow_roots: bool,
    ) -> Option<Self> {
        let metadata = host.node(document)?.as_document()?;
        if !metadata.is_html_document() || host.first_child(document).is_some() {
            return None;
        }
        let final_url = metadata.url().clone();
        host.set_document_allow_declarative_shadow_roots_for_handle(
            document,
            allow_declarative_shadow_roots,
        );
        Some(Self::document_root(
            final_url,
            document,
            allow_declarative_shadow_roots,
            Some(ParserDomHost::Borrowed(host)),
        ))
    }

    fn document_root(
        final_url: Url,
        document_handle: NativeNodeId,
        allow_declarative_shadow_roots: bool,
        host: Option<ParserDomHost<'host>>,
    ) -> Self {
        let construction = match host {
            Some(ParserDomHost::Borrowed(_)) => ParserConstruction::inert(),
            _ => ParserConstruction::default(),
        };
        Self {
            host,
            parser_root_handle: Some(document_handle),
            parser_owner_document_handle: Some(document_handle),
            parser_document_url: Some(final_url),
            runtime_dom_sinks: None,
            suspended_runtime_dom_sinks: Vec::new(),
            next_template_contents_insertion: None,
            next_content_patch_insertion_parent: None,
            active_content_patches: Vec::new(),
            sanitizer: None,
            fragment_insertion: None,
            next_fragment_element_insertion: None,
            open_template_element_depth: 0,
            pending_open_parser_element: None,
            open_parser_elements: Vec::new(),
            construction,
            allow_declarative_shadow_roots,
            pending_custom_element_registry_associations: Vec::new(),
            state: HtmlTreeSinkState::default(),
        }
    }

    pub(super) fn new_live_fragment_root(
        final_url: Url,
        fragment_handle: NativeNodeId,
        owner_document_handle: NativeNodeId,
        runtime_dom_sinks: ParserRuntimeDomSinks,
        allow_declarative_shadow_roots: bool,
    ) -> Self {
        Self {
            host: None,
            parser_root_handle: Some(fragment_handle),
            parser_owner_document_handle: Some(owner_document_handle),
            parser_document_url: Some(final_url),
            runtime_dom_sinks: Some(runtime_dom_sinks),
            suspended_runtime_dom_sinks: Vec::new(),
            next_template_contents_insertion: None,
            next_content_patch_insertion_parent: None,
            active_content_patches: Vec::new(),
            sanitizer: None,
            fragment_insertion: None,
            next_fragment_element_insertion: None,
            open_template_element_depth: 0,
            pending_open_parser_element: None,
            open_parser_elements: Vec::new(),
            construction: ParserConstruction::default(),
            allow_declarative_shadow_roots,
            pending_custom_element_registry_associations: Vec::new(),
            state: HtmlTreeSinkState::default(),
        }
    }

    fn dom_host(&self) -> &DomHost {
        assert!(
            self.runtime_dom_sinks.is_none(),
            "parser stream must use read/mutation sinks while a runtime-DOM sink step is active"
        );
        self.host
            .as_ref()
            .expect("parser stream has no direct DOM backend")
    }

    fn dom_host_mut(&mut self) -> &mut DomHost {
        assert!(
            self.runtime_dom_sinks.is_none(),
            "parser stream must use read/mutation sinks while a runtime-DOM sink step is active"
        );
        self.host
            .as_mut()
            .expect("parser stream has no direct DOM backend")
    }

    fn read_node_exists(&self, node_id: NativeNodeId) -> bool {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().node_exists(node_id)
        } else {
            self.dom_host().node(node_id).is_some()
        }
    }

    pub(super) fn snapshot_current_parser_document(&self) -> Option<NativeDom> {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().snapshot_parser_document()
        } else {
            Some(self.dom_host().snapshot_document())
        }
    }

    fn read_is_connected(&self, node_id: NativeNodeId) -> bool {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().is_connected(node_id)
        } else {
            self.dom_host().is_connected(node_id)
        }
    }

    fn read_is_text_node(&self, node_id: NativeNodeId) -> bool {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().is_text_node(node_id)
        } else {
            self.dom_host()
                .node(node_id)
                .and_then(Node::as_text)
                .is_some()
        }
    }

    fn read_owner_document(&self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().owner_document(node_id)
        } else {
            self.dom_host().owner_document_handle(node_id)
        }
    }

    pub(super) fn read_parent_node(&self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().parent_node(node_id)
        } else {
            self.dom_host().node(node_id).and_then(Node::parent_node)
        }
    }

    fn read_previous_sibling(&self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().previous_sibling(node_id)
        } else {
            self.dom_host().node(node_id).and_then(Node::prev_sibling)
        }
    }

    fn read_last_child(&self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().last_child(node_id)
        } else {
            self.dom_host().node(node_id).and_then(Node::last_child)
        }
    }

    fn read_child_handles(&self, node_id: NativeNodeId) -> Vec<NativeNodeId> {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().child_handles(node_id)
        } else {
            self.dom_host().child_handles(node_id).collect()
        }
    }

    fn read_document_base_url(&self) -> Option<Url> {
        let document_handle = self.parser_owner_document_node_id();
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().document_base_url(document_handle)
        } else {
            self.dom_host()
                .document_base_url_for_handle(document_handle)
        }
    }

    pub(super) fn read_document_element_handle(&self) -> Option<NativeNodeId> {
        let document_handle = self.parser_owner_document_node_id();
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_read_sink()
                .document_element_handle_for_document(document_handle)
        } else {
            self.dom_host()
                .dom()
                .document_element_handle_for_document(document_handle)
        }
    }

    fn read_document_body_handle(&self) -> Option<NativeNodeId> {
        let document_handle = self.parser_owner_document_node_id();
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_read_sink()
                .document_body_handle_for_document(document_handle)
        } else {
            self.dom_host()
                .document_body_handle_for_document(document_handle)
        }
    }

    fn read_template_contents_handle(&self, node_id: NativeNodeId) -> Option<NativeNodeId> {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().template_contents_handle(node_id)
        } else {
            template_contents_handle_in_host(self.dom_host(), node_id)
        }
    }

    pub(super) fn read_is_html_element_named(
        &self,
        node_id: NativeNodeId,
        local_name: &str,
    ) -> bool {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_read_sink()
                .is_html_element_named(node_id, local_name)
        } else {
            is_html_element_named_in_host(self.dom_host(), node_id, local_name)
        }
    }

    fn read_is_external_async_classic_candidate(&self, node_id: NativeNodeId) -> bool {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_read_sink()
                .is_external_async_classic_candidate(node_id)
        } else {
            is_external_async_classic_candidate_in_host(self.dom_host(), node_id)
        }
    }

    fn read_parser_script(&self, node_id: NativeNodeId) -> Option<ParserScriptRead> {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().parser_script_read(node_id)
        } else {
            parser_script_read_in_host(self.dom_host(), node_id)
        }
    }

    fn read_stylesheet_element(&self, node_id: NativeNodeId) -> Option<StylesheetElementRead> {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().stylesheet_element(node_id)
        } else {
            stylesheet_element_in_host(self.dom_host(), node_id)
        }
    }

    fn read_child_text_content(&self, node_id: NativeNodeId) -> String {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().child_text_content(node_id)
        } else {
            child_text_content_in_host(self.dom_host(), node_id)
        }
    }

    pub(super) fn parser_root_node_id(&self) -> NativeNodeId {
        self.parser_root_handle
            .expect("parser stream should record its parser root handle")
    }

    pub(super) fn parser_owner_document_node_id(&self) -> NativeNodeId {
        self.parser_owner_document_handle
            .expect("parser stream should record its owner Document handle")
    }

    fn parses_whole_document(&self) -> bool {
        self.parser_root_node_id() == self.parser_owner_document_node_id()
    }

    // The node's document is guarded by the operation itself. A document parser
    // must also guard its own document if the insertion point was adopted.
    // Streaming fragments have no such parser document.
    fn guard_parser_for_adopted_node(
        &self,
        node_document: NativeNodeId,
    ) -> Option<ParserDynamicMarkupInsertionGuard> {
        let parser_document = self.parser_owner_document_node_id();
        if parser_document == node_document || !self.parses_whole_document() {
            return None;
        }
        let sink = self.runtime_dom_sinks.as_ref()?.mutation_effect_sink();
        Some(sink.block_dynamic_markup_insertion(parser_document))
    }

    pub(super) fn update_html_parser_open_elements(
        &self,
        elements: &mut dyn Iterator<Item = NativeNodeId>,
    ) {
        if self.parses_whole_document()
            && let Some(owner) = &self.runtime_dom_sinks
        {
            owner
                .mutation_effect_sink()
                .update_open_elements(self.parser_owner_document_node_id(), elements);
        }
    }

    fn intended_parent_for_next_parser_element(&self) -> Option<NativeNodeId> {
        self.open_parser_elements
            .last()
            .map(|element| element.node_id)
            .or_else(|| Some(self.parser_root_node_id()))
    }

    fn owner_document_for_next_parser_node(&self) -> NativeNodeId {
        self.next_content_patch_insertion_parent
            .or(self.next_template_contents_insertion)
            .and_then(|handle| self.read_owner_document(handle))
            .or_else(|| {
                self.intended_parent_for_next_parser_element()
                    .and_then(|handle| self.read_owner_document(handle))
            })
            .unwrap_or_else(|| self.parser_owner_document_node_id())
    }

    fn parser_document_url(&self) -> Option<&Url> {
        self.parser_document_url.as_ref()
    }

    fn collect_script_handles_from_parser_root(
        &self,
        include_template_contents: bool,
    ) -> Vec<NativeNodeId> {
        if !include_template_contents && let Some(owner) = &self.runtime_dom_sinks {
            return owner
                .dom_read_sink()
                .document_order_script_handles(self.parser_root_node_id());
        }
        let mut handles = Vec::new();
        self.collect_script_handles_from_node(
            self.parser_root_node_id(),
            include_template_contents,
            &mut handles,
        );
        handles
    }

    fn collect_script_handles_from_node(
        &self,
        current: NativeNodeId,
        include_template_contents: bool,
        handles: &mut Vec<NativeNodeId>,
    ) {
        if !self.read_node_exists(current) {
            return;
        }
        if self.read_parser_script(current).is_some() {
            handles.push(current);
        }
        if include_template_contents
            && let Some(template_contents) = self.read_template_contents_handle(current)
        {
            self.collect_script_handles_from_node(template_contents, true, handles);
        }
        for child in self.read_child_handles(current) {
            self.collect_script_handles_from_node(child, include_template_contents, handles);
        }
    }

    fn owned_dom_host_for_readback(&self) -> &DomHost {
        assert!(
            self.runtime_dom_sinks.is_none(),
            "cannot snapshot parser stream while a runtime-DOM sink step is active"
        );
        self.host
            .as_ref()
            .expect("owned parser stream DOM should exist for snapshot/readback")
    }

    pub(super) fn snapshot_parser_stream_document(&self) -> NativeDom {
        self.owned_dom_host_for_readback().snapshot_document()
    }

    pub(super) fn snapshot_parser_stream_dom_host(&self) -> DomHost {
        self.owned_dom_host_for_readback().clone()
    }

    pub(super) fn take_parser_stream_custom_element_registry_associations(
        &mut self,
    ) -> Vec<ParserCustomElementRegistryAssociation> {
        std::mem::take(&mut self.pending_custom_element_registry_associations)
    }

    fn record_parser_registry_association(
        &mut self,
        association: ParserCustomElementRegistryAssociation,
    ) {
        if !self.runtime_dom_sinks.as_ref().is_some_and(|sinks| {
            sinks
                .dom_mutation_sink()
                .apply_parser_registry_association(association)
        }) {
            self.pending_custom_element_registry_associations
                .push(association);
        }
    }

    pub(super) fn take_parser_stream_document(&mut self) -> DomHost {
        assert!(
            self.runtime_dom_sinks.is_none(),
            "cannot take owned DomHost while a runtime-DOM sink step is active"
        );
        debug_assert!(
            self.parser_root_handle.is_some()
                && self.parser_owner_document_handle.is_some()
                && self.parser_document_url.is_some(),
            "parser stream should cache document handle/url before runtime takes the DOM"
        );
        self.host
            .take()
            .expect("parser stream bootstrap DOM should exist before runtime takeover")
            .into_owned()
    }

    fn mutation_effect_delivery(
        &self,
        effects: DomMutationEffects,
    ) -> ParserMutationEffectDelivery {
        ParserMutationEffectDelivery {
            script: None,
            effects,
            sink: self
                .runtime_dom_sinks
                .as_ref()
                .map(ParserRuntimeDomSinks::mutation_effect_sink),
            runtime_dom_sinks_active: self.runtime_dom_sinks.is_some(),
        }
    }

    fn record_parser_dom_mutation(
        &mut self,
        mutation: ParserDomMutation,
    ) -> ParserMutationEffectDelivery {
        if let Some(owner) = &self.runtime_dom_sinks {
            return ParserMutationEffectDelivery {
                script: owner.dom_mutation_sink().apply(mutation),
                ..ParserMutationEffectDelivery::none()
            };
        }
        let effects = mutation.apply_to_dom_host(self.dom_host_mut());
        self.mutation_effect_delivery(effects)
    }

    pub(super) fn append_existing_node(&mut self, parent: NativeNodeId, child: NativeNodeId) {
        self.record_parser_dom_mutation(ParserDomMutation::AppendChild { parent, child })
            .consume();
    }

    pub(super) fn remove_existing_node(&mut self, parent: NativeNodeId, child: NativeNodeId) {
        self.record_parser_dom_mutation(ParserDomMutation::RemoveChild { parent, child })
            .consume();
    }

    fn apply_parser_node_insertion(
        &mut self,
        handle: &ParseHandle,
        mutation: ParserDomMutation,
    ) -> ParserMutationEffectDelivery {
        let delivery = self.record_parser_dom_mutation(mutation);
        self.note_parser_element_appended(handle);
        delivery
    }

    fn note_parser_element_appended(&mut self, handle: &ParseHandle) {
        let Some(node_id) = handle.dom_node_id() else {
            return;
        };
        if let Some(name) = &handle.element_name
            && self.pending_open_parser_element == Some(node_id)
            && self.read_node_exists(node_id)
        {
            let element = OpenParserElement {
                node_id,
                name: name.clone(),
            };
            // Only an inserted template makes its contents inert. A token
            // consumed by shadow attachment or a content patch is never appended.
            if element.is_html_template() {
                self.open_template_element_depth += 1;
            }
            self.open_parser_elements.push(element);
            self.pending_open_parser_element = None;
            if self.state.parser_meta_csp_candidates.remove(&node_id)
                && self.read_is_connected(node_id)
                && self.read_owner_document(node_id) == Some(self.parser_owner_document_node_id())
            {
                self.state
                    .discovered_parser_meta_csp_candidates
                    .push_back(node_id);
            }
            self.note_blocking_stylesheet_pause_if_needed(node_id);
            if name.ns == html5ever::ns!(html)
                && AsRef::<str>::as_ref(&name.local).eq_ignore_ascii_case("link")
            {
                // `<link>` is a void element, so html5ever does not necessarily
                // call TreeSink::pop(). Blink still runs
                // HTMLLinkElement::FinishParsingChildren at this token
                // boundary; consume the link-specific parser state here.
                self.note_parser_element_popped(node_id);
            }
        }
    }

    fn note_blocking_stylesheet_pause_if_needed(&mut self, node_id: NativeNodeId) {
        if let Some(pending) = self.state.pending_blocking_stylesheet_pause {
            debug_assert_eq!(
                pending, node_id,
                "parser cannot discover another blocking stylesheet before yielding the pending pause"
            );
            return;
        }
        if !self.capture_parser_stylesheet(node_id) {
            return;
        }
        if self.state.finishing_tree_builder {
            // EOF can close an unterminated body <style>. Its operation still
            // delays load, but there is no remaining tokenizer input to pause.
            return;
        }
        let Some(body) = self.read_document_body_handle() else {
            return;
        };
        let mut ancestor = self.read_parent_node(node_id);
        let mut is_in_body = false;
        while let Some(current) = ancestor {
            if current == body {
                is_in_body = true;
                break;
            }
            ancestor = self.read_parent_node(current);
        }
        if !is_in_body {
            return;
        }
        self.state.pending_blocking_stylesheet_pause = Some(node_id);
    }

    fn capture_parser_stylesheet(&mut self, node_id: NativeNodeId) -> bool {
        // Parser-created stylesheets only block the parser when they belong to
        // its connected Document tree.  Nodes in HTMLTemplateElement.content
        // are owned by an inert template Document and must never start the
        // main Document's resource lifecycle.
        if !self.read_is_connected(node_id)
            || self.read_owner_document(node_id) != Some(self.parser_owner_document_node_id())
        {
            return false;
        }
        let Some(input) =
            document_owned_stylesheet_discovery_input_for_node(self, NodeId::new(node_id.index()))
        else {
            return false;
        };
        // Stylesheets inserted by a fragment belong to its target document.
        // The fragment parser has its own script queue and never waits on them.
        let blocks_scripts = self.fragment_insertion.is_none() && input.blocks_scripts();
        if self.state.captured_stylesheet_nodes.insert(node_id) {
            if blocks_scripts {
                self.state
                    .captured_blocking_stylesheet_signatures
                    .insert(input.signature().clone());
            }
            self.state.discovered_stylesheet_inputs.push_back(input);
        }
        blocks_scripts
    }

    fn note_parser_element_popped(&mut self, node_id: NativeNodeId) {
        let element = self
            .open_parser_elements
            .iter()
            .rposition(|candidate| candidate.node_id == node_id)
            .map(|index| self.open_parser_elements.remove(index));
        if element
            .as_ref()
            .is_some_and(OpenParserElement::is_html_template)
        {
            self.open_template_element_depth -= 1;
        }
        if !self.construction.is_pending(node_id) {
            return;
        }
        if self.read_is_html_element_named(node_id, "link") {
            // Capture parser-inserted blocking state before completion consumes it.
            let _ = self.capture_parser_stylesheet(node_id);
        }
        self.finish_parsing_children(node_id);
        if element.is_some_and(|element| {
            AsRef::<str>::as_ref(&element.name.local) == "style"
                && matches!(
                    AsRef::<str>::as_ref(&element.name.ns),
                    "http://www.w3.org/1999/xhtml" | "http://www.w3.org/2000/svg"
                )
        }) {
            self.note_blocking_stylesheet_pause_if_needed(node_id);
        }
    }

    pub(super) fn note_foreign_end_tag_processed(
        &mut self,
        local_name: &str,
    ) -> Option<NativeNodeId> {
        let mut first = true;
        let mut matching_index = None;
        for (index, element) in self.open_parser_elements.iter().enumerate().rev() {
            let is_html = AsRef::<str>::as_ref(&element.name.ns) == "http://www.w3.org/1999/xhtml";
            if !first && is_html {
                return None;
            }
            if AsRef::<str>::as_ref(&element.name.local).eq_ignore_ascii_case(local_name) {
                matching_index = Some(index);
                break;
            }
            first = false;
        }
        let matching_index = matching_index?;
        let matching_node = self.open_parser_elements[matching_index].node_id;
        let matching_svg_script = local_name.eq_ignore_ascii_case("script")
            && self.read_parser_script(matching_node).is_some();
        let closed = self.open_parser_elements[matching_index..]
            .iter()
            .rev()
            .map(|element| element.node_id)
            .collect::<Vec<_>>();
        for node_id in closed {
            if matching_svg_script && node_id == matching_node {
                self.note_node_closed(node_id, true);
            } else {
                self.note_node_popped_without_script_handoff(node_id);
            }
        }
        matching_svg_script.then_some(matching_node)
    }

    pub(super) fn note_self_closing_foreign_element_processed(
        &mut self,
        local_name: &str,
    ) -> Option<NativeNodeId> {
        let element = self.open_parser_elements.last()?;
        if AsRef::<str>::as_ref(&element.name.ns) == "http://www.w3.org/1999/xhtml"
            || !AsRef::<str>::as_ref(&element.name.local).eq_ignore_ascii_case(local_name)
        {
            return None;
        }
        let node_id = element.node_id;
        let svg_script = self.read_parser_script(node_id).is_some();
        self.note_node_closed(node_id, svg_script);
        svg_script.then_some(node_id)
    }

    fn create_parser_element_with_name(
        &mut self,
        document_handle: NativeNodeId,
        name: QualName,
    ) -> NativeNodeId {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_mutation_sink().create_parser_element_with_name(
                &self.construction,
                document_handle,
                name,
            )
        } else {
            self.construction.create_element_with_name(
                self.host.as_mut().expect("parser DOM"),
                document_handle,
                name,
            )
        }
    }

    /// Build generated DOM without entering the tokenizer's construction lifecycle.
    pub(super) fn create_element_without_attributes(
        &mut self,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> NativeNodeId {
        let document = self.parser_owner_document_node_id();
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .create_element_for_document_without_attributes(
                    document, local_name, namespace, prefix,
                )
        } else {
            self.dom_host_mut()
                .create_element_without_attributes_for_document(
                    document, local_name, namespace, prefix,
                )
        }
    }

    pub(super) fn add_attrs_if_missing_for_parser(
        &mut self,
        node_id: NativeNodeId,
        attrs: impl Into<ParserAttributes>,
    ) {
        let (values, source_location) = attrs.into().into_parts();
        let source_location =
            source_location.or_else(|| self.parser_attribute_source_location(&values));
        let attrs = ParserAttributes::new(values, source_location);
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .add_attrs_if_missing_for_parser(node_id, attrs);
        } else {
            self.dom_host_mut()
                .add_attrs_if_missing_for_parser(node_id, attrs);
        }
    }

    fn parser_attribute_source_location(
        &self,
        attrs: &[NativeAttribute],
    ) -> Option<std::sync::Arc<moli_dom::native::SourceLocation>> {
        // Fragment handlers originate in the calling script, not at a cursor
        // in the host document. Only parser tokens with handlers need metadata.
        if !self.parses_whole_document()
            || !attrs.iter().any(|attribute| {
                attribute.namespace().is_empty() && attribute.local_name().starts_with("on")
            })
        {
            return None;
        }
        Some(std::sync::Arc::new(moli_dom::native::SourceLocation::new(
            self.parser_document_url()?.as_str(),
            self.state.current_position.line,
            self.state.current_position.column,
        )))
    }

    pub(super) fn create_text_node_for_document(
        &mut self,
        document_handle: NativeNodeId,
        text: String,
    ) -> NativeNodeId {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .create_text_node(document_handle, text)
        } else {
            self.dom_host_mut()
                .create_text_node_for_document(document_handle, text)
        }
    }

    pub(super) fn create_comment_node(&mut self, text: String) -> NativeNodeId {
        let document_handle = self.owner_document_for_next_parser_node();
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .create_comment(document_handle, text)
        } else {
            self.dom_host_mut()
                .create_comment_for_document(document_handle, &text)
        }
    }

    pub(super) fn create_processing_instruction_node(
        &mut self,
        target: String,
        data: String,
    ) -> NativeNodeId {
        let document_handle = self.owner_document_for_next_parser_node();
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .create_processing_instruction(document_handle, target, data)
        } else {
            self.dom_host_mut()
                .create_processing_instruction_for_document(document_handle, &target, &data)
        }
    }

    pub(super) fn create_cdata_section_node(&mut self, data: String) -> NativeNodeId {
        let document_handle = self.owner_document_for_next_parser_node();
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .create_cdata_section(document_handle, data)
        } else {
            self.dom_host_mut()
                .create_cdata_section_for_document(document_handle, &data)
        }
    }

    pub(super) fn create_document_type_node(
        &mut self,
        name: String,
        public_id: String,
        system_id: String,
    ) -> NativeNodeId {
        let document_handle = self.parser_owner_document_node_id();
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_mutation_sink().create_document_type(
                document_handle,
                name,
                public_id,
                system_id,
            )
        } else {
            self.dom_host_mut().create_document_type_for_document(
                document_handle,
                &name,
                &public_id,
                &system_id,
            )
        }
    }

    fn prepend_text_to_text_node(
        &mut self,
        node_id: NativeNodeId,
        text: String,
    ) -> DomMutationEffects {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .prepend_text_to_text_node(node_id, text)
        } else {
            prepend_text_to_text_node_in_host(self.dom_host_mut(), node_id, text)
        }
    }

    fn append_text_to_text_node(
        &mut self,
        node_id: NativeNodeId,
        text: String,
    ) -> DomMutationEffects {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .append_text_to_text_node(node_id, text)
        } else {
            append_text_to_text_node_in_host(self.dom_host_mut(), node_id, text)
        }
    }

    fn push_parse_error_to_dom_host(&mut self, error: String) {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_mutation_sink().push_parse_error(error);
        } else {
            self.dom_host_mut().push_parse_error(error);
        }
    }

    fn set_html_quirks_mode_for_dom_host(&mut self, quirks_mode: QuirksMode) {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .set_html_quirks_mode_for_parser(quirks_mode);
        } else {
            let document = self.parser_owner_document_node_id();
            self.dom_host_mut()
                .set_html_quirks_mode_for_parser_document(document, quirks_mode);
        }
    }

    fn mark_script_already_started_for_dom_host(&mut self, node_id: NativeNodeId) {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .mark_script_already_started_for_parser(node_id);
        } else {
            let _ = self
                .dom_host_mut()
                .set_script_already_started(node_id, true);
        }
    }

    fn mark_unclosed_form_control_for_dom_host(&mut self, node_id: NativeNodeId) {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .mark_unclosed_form_control_for_parser(node_id);
        } else {
            let _ = self
                .dom_host_mut()
                .set_blocks_form_submission(node_id, true);
        }
    }

    fn finish_parsing_children(&mut self, node_id: NativeNodeId) {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .finish_parsing_children(&self.construction, node_id);
        } else {
            self.construction
                .finish_children_without_runtime(self.host.as_mut().expect("parser DOM"), node_id);
        }
    }

    pub(super) fn finish_construction(&self) {
        self.construction.finish();
    }

    pub(super) fn maybe_clone_an_option_into_selectedcontent(&mut self, node_id: NativeNodeId) {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .maybe_clone_an_option_into_selectedcontent(node_id);
        }
    }

    fn attach_declarative_shadow_for_dom_host(
        &mut self,
        host_id: NativeNodeId,
        template_id: NativeNodeId,
        attrs: Vec<NativeAttribute>,
    ) -> bool {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_mutation_sink()
                .attach_declarative_shadow_for_parser(host_id, template_id, attrs)
        } else {
            self.dom_host_mut()
                .attach_declarative_shadow_for_parser(host_id, template_id, &attrs)
        }
    }

    pub(super) fn drain_ready_parser_scripts(&mut self) -> Vec<NativeNodeId> {
        self.state.ready_parser_scripts.drain(..).collect()
    }

    pub(super) fn drain_discovered_async_prefetch_candidates(&mut self) -> Vec<NativeNodeId> {
        self.state
            .discovered_async_prefetch_candidates
            .drain(..)
            .collect()
    }

    pub(super) fn drain_discovered_preload_link_candidates(&mut self) -> Vec<NativeNodeId> {
        self.state
            .discovered_preload_link_candidates
            .drain(..)
            .collect()
    }

    pub(super) fn drain_discovered_parser_meta_csp_candidates(&mut self) -> Vec<NativeNodeId> {
        self.state
            .discovered_parser_meta_csp_candidates
            .drain(..)
            .collect()
    }

    pub(super) fn note_defined_autonomous_custom_element(&mut self, local_name: &str) {
        self.state
            .defined_autonomous_custom_elements
            .insert(local_name.to_ascii_lowercase());
    }

    pub(super) fn drain_pending_custom_element_construction_handoffs(
        &mut self,
    ) -> Vec<ParserCustomElementConstructionHandoff> {
        self.state
            .pending_custom_element_construction_handoffs
            .drain(..)
            .collect()
    }

    pub(super) fn front_pending_custom_element_construction_handoff(
        &self,
    ) -> Option<&ParserCustomElementConstructionHandoff> {
        self.state
            .pending_custom_element_construction_handoffs
            .front()
    }

    pub(super) fn pop_pending_custom_element_construction_handoff(
        &mut self,
    ) -> Option<ParserCustomElementConstructionHandoff> {
        self.state
            .pending_custom_element_construction_handoffs
            .pop_front()
    }

    pub(super) fn front_pending_blocking_stylesheet_pause(&self) -> Option<NativeNodeId> {
        self.state.pending_blocking_stylesheet_pause
    }

    pub(super) fn pop_pending_blocking_stylesheet_pause(&mut self) -> Option<NativeNodeId> {
        self.state.pending_blocking_stylesheet_pause.take()
    }

    pub(super) fn begin_tree_builder_finish(&mut self, unclosed_form_controls: &[NativeNodeId]) {
        self.state.finishing_tree_builder = true;
        for &node_id in unclosed_form_controls {
            self.mark_unclosed_form_control_for_dom_host(node_id);
        }
    }

    pub(super) fn drain_discovered_stylesheet_inputs(
        &mut self,
    ) -> Vec<moli_stylesheet_blocking::DocumentOwnedStylesheetDiscoveryInput> {
        self.state.discovered_stylesheet_inputs.drain(..).collect()
    }

    pub(super) fn captured_blocking_stylesheet_signatures(
        &self,
    ) -> std::collections::HashSet<moli_stylesheet_blocking::DocumentBlockingStylesheetSignature>
    {
        self.state.captured_blocking_stylesheet_signatures.clone()
    }

    fn needs_custom_element_handoff(&self, local_name: &str, namespace: &str) -> bool {
        namespace == "http://www.w3.org/1999/xhtml"
            && self
                .state
                .defined_autonomous_custom_elements
                .contains(local_name)
    }

    fn parser_custom_element_handoff_for_created_element(
        &self,
        node_id: NativeNodeId,
        token_name: &QualName,
        token_attributes: Option<ParserAttributes>,
    ) -> Option<ParserCustomElementConstructionHandoff> {
        let (local_name, namespace, prefix, attributes) = if self.runtime_dom_sinks.is_some() {
            let attributes = token_attributes?;
            (
                token_name.local.as_ref(),
                token_name.ns.as_ref(),
                token_name.prefix.as_deref(),
                attributes,
            )
        } else {
            let element = self.dom_host().node(node_id)?.as_element()?;
            if !self.needs_custom_element_handoff(element.local_name(), element.namespace()) {
                return None;
            }
            (
                element.local_name(),
                element.namespace(),
                element.prefix(),
                ParserAttributes::new(
                    element.attributes().to_vec(),
                    self.parser_attribute_source_location(element.attributes()),
                ),
            )
        };
        Some(ParserCustomElementConstructionHandoff {
            placeholder: node_id,
            local_name: local_name.to_owned(),
            namespace: namespace.to_owned(),
            prefix: prefix.map(str::to_owned),
            attributes,
            owner_document: self.read_owner_document(node_id)?,
            parent_at_creation: self.read_parent_node(node_id),
        })
    }

    fn append_text(
        &mut self,
        parent_id: NativeNodeId,
        text: String,
    ) -> ParserMutationEffectDelivery {
        let point = self.text_insertion_point(parent_id);
        self.insert_buffered_text(point, text)
    }

    pub(super) fn set_fragment_insertion(&mut self, insertion: FragmentInsertion) {
        self.fragment_insertion = Some(insertion);
    }

    pub(super) fn script_changed_document(&self, node_id: NativeNodeId) -> bool {
        let has_intended_document = self.parses_whole_document()
            || self
                .fragment_insertion
                .as_ref()
                .is_some_and(|fragment| fragment.runs_scripts);
        has_intended_document
            && self.read_owner_document(node_id) != Some(self.parser_owner_document_node_id())
    }

    pub(super) fn is_streaming_fragment(&self) -> bool {
        self.fragment_insertion.is_some()
    }

    pub(super) fn fragment_reference_is_invalid(&self) -> bool {
        self.fragment_insertion
            .as_ref()
            .is_some_and(|insertion| insertion.state.invalid_reference.get())
    }

    pub(super) fn fragment_abort_requested(&self) -> bool {
        self.fragment_insertion
            .as_ref()
            .is_some_and(|insertion| insertion.state.abort_requested.get())
    }

    pub(super) fn fragment_insertion_stopped(&self) -> bool {
        self.fragment_reference_is_invalid() || self.fragment_abort_requested()
    }

    fn resolve_insertion_point(
        &self,
        location: &InsertionPoint<ParseHandle>,
    ) -> ParserInsertionPoint {
        match location {
            InsertionPoint::LastChild(parent) => ParserInsertionPoint {
                parent: parent.insertion_parent_id(),
                reference_child: None,
            },
            InsertionPoint::BeforeSibling { parent, sibling } => ParserInsertionPoint {
                parent: parent.insertion_parent_id(),
                reference_child: Some(sibling.node_id()),
            },
            InsertionPoint::TableFosterParenting {
                element,
                prev_element,
            } => self.foster_parenting_insertion_point(
                element.node_id(),
                prev_element.insertion_parent_id(),
            ),
        }
    }

    pub(super) fn prepare_fragment_element(&mut self, location: &InsertionPoint<ParseHandle>) {
        self.next_fragment_element_insertion = Some(self.resolve_insertion_point(location));
    }

    fn adjusted_insertion_location(&self, point: ParserInsertionPoint) -> ParserInsertionPoint {
        let point = self
            .sanitizer
            .as_ref()
            .and_then(|sanitizer| sanitizer.redirects.get(&point.parent))
            .copied()
            .unwrap_or(point);
        match &self.fragment_insertion {
            Some(insertion) if point.parent == insertion.root => insertion.target,
            _ => point,
        }
    }

    fn can_insert_at(&self, point: ParserInsertionPoint) -> bool {
        if self.fragment_insertion_stopped() {
            return false;
        }
        if point
            .reference_child
            .is_some_and(|child| self.read_parent_node(child) != Some(point.parent))
        {
            if let Some(insertion) = &self.fragment_insertion
                && point == insertion.target
            {
                insertion.state.invalid_reference.set(true);
            }
            return false;
        }
        true
    }

    pub(super) fn text_insertion_point(&mut self, parent: NativeNodeId) -> ParserInsertionPoint {
        self.clear_template_insertion_hints();
        self.adjusted_insertion_location(ParserInsertionPoint {
            parent,
            reference_child: None,
        })
    }

    pub(super) fn text_insertion_point_before_sibling(
        &mut self,
        sibling: NativeNodeId,
    ) -> Option<ParserInsertionPoint> {
        self.clear_template_insertion_hints();
        Some(ParserInsertionPoint {
            parent: self.read_parent_node(sibling)?,
            reference_child: Some(sibling),
        })
    }

    pub(super) fn text_insertion_point_based_on_parent_node(
        &mut self,
        element: NativeNodeId,
        previous_element: NativeNodeId,
    ) -> ParserInsertionPoint {
        self.clear_template_insertion_hints();
        let point = self.foster_parenting_insertion_point(element, previous_element);
        if point.reference_child.is_some() {
            point
        } else {
            self.adjusted_insertion_location(point)
        }
    }

    fn foster_parenting_insertion_point(
        &self,
        element: NativeNodeId,
        previous_element: NativeNodeId,
    ) -> ParserInsertionPoint {
        let table_parent = self.read_parent_node(element);
        let parent = table_parent.unwrap_or(previous_element);
        if let Some(contents) = self.read_template_contents_handle(parent) {
            return ParserInsertionPoint {
                parent: contents,
                reference_child: None,
            };
        }
        ParserInsertionPoint {
            parent,
            reference_child: table_parent.map(|_| element),
        }
    }

    pub(super) fn insert_buffered_text(
        &mut self,
        point: ParserInsertionPoint,
        text: String,
    ) -> ParserMutationEffectDelivery {
        // An embedder callback may have detached the insertion anchor. Do not
        // replay text into a different parent after a reentrant DOM change.
        if !self.can_insert_at(point) {
            return ParserMutationEffectDelivery::none();
        }
        self.insert_text_node(point.parent, point.reference_child, text)
    }

    fn insert_text_node(
        &mut self,
        parent_id: NativeNodeId,
        reference_child: Option<NativeNodeId>,
        text: String,
    ) -> ParserMutationEffectDelivery {
        if text.is_empty() || !self.read_node_exists(parent_id) {
            return ParserMutationEffectDelivery::none();
        }

        if let Some(reference_child) = reference_child {
            if self.fragment_insertion.is_none() && self.read_is_text_node(reference_child) {
                let effects = self.prepend_text_to_text_node(reference_child, text);
                return self.mutation_effect_delivery(effects);
            }

            if let Some(previous) = self.read_previous_sibling(reference_child)
                && self.read_is_text_node(previous)
            {
                let effects = self.append_text_to_text_node(previous, text);
                return self.mutation_effect_delivery(effects);
            }
        } else if let Some(last_child) = self.read_last_child(parent_id)
            && self.read_is_text_node(last_child)
        {
            let effects = self.append_text_to_text_node(last_child, text);
            return self.mutation_effect_delivery(effects);
        }

        let document_handle = self
            .read_owner_document(parent_id)
            .unwrap_or_else(|| self.parser_owner_document_node_id());
        let text_node = self.create_text_node_for_document(document_handle, text);
        if let Some(reference_child) = reference_child {
            let Some(parent) = self.read_parent_node(reference_child) else {
                return ParserMutationEffectDelivery::none();
            };
            self.record_parser_dom_mutation(ParserDomMutation::InsertBefore {
                parent,
                child: text_node,
                reference_child: Some(reference_child),
            })
        } else {
            self.record_parser_dom_mutation(ParserDomMutation::AppendChild {
                parent: parent_id,
                child: text_node,
            })
        }
    }

    fn is_external_async_classic_candidate(&self, node_id: NativeNodeId) -> bool {
        self.read_is_external_async_classic_candidate(node_id)
    }

    pub(super) fn push_parse_error(&mut self, error: String) {
        if self.parses_whole_document() {
            self.push_parse_error_to_dom_host(error);
        }
    }

    pub(super) fn document_handle(&self) -> ParseHandle {
        ParseHandle::new(self.parser_root_node_id(), None)
    }

    pub(super) fn set_html_quirks_mode(&mut self, quirks_mode: QuirksMode) {
        self.state.html_quirks_mode = quirks_mode;
        if self.parses_whole_document() {
            self.set_html_quirks_mode_for_dom_host(quirks_mode);
        }
    }

    pub(super) fn set_current_position(&mut self, line_number: u64, column_number: u64) {
        self.state.current_position = crate::ParserSourcePosition {
            line: line_number,
            column: column_number,
        };
    }

    pub(super) fn script_start_line(&self, node_id: NativeNodeId) -> Option<u64> {
        self.script_start_position(node_id)
            .map(|(line, _column)| line)
    }

    pub(super) fn script_start_position(&self, node_id: NativeNodeId) -> Option<(u64, u64)> {
        self.state
            .script_start_positions
            .get(&node_id)
            .map(|position| (position.line, position.column))
    }

    pub(super) fn create_element(
        &mut self,
        name: QualName,
        mut attrs: Vec<Attribute>,
        flags: ElementFlags,
        script_nonceable: Option<bool>,
    ) -> ParseHandle {
        let parser_flags = ParserElementFlags::from_html5ever(&flags);
        self.filter_sanitized_attributes(&name, &mut attrs);
        let action = self
            .sanitizer
            .as_ref()
            .map_or(SanitizerAction::Keep, |sanitizer| {
                sanitizer.config.element_action(&name)
            });
        let template_parent = self
            .next_content_patch_insertion_parent
            .take()
            .or(self.next_template_contents_insertion.take());
        let fragment_point = self
            .next_fragment_element_insertion
            .take()
            .map(|point| self.adjusted_insertion_location(point));
        let intended_parent = fragment_point.map(|point| point.parent).or_else(|| {
            let parent =
                template_parent.or_else(|| self.intended_parent_for_next_parser_element())?;
            Some(
                self.adjusted_insertion_location(ParserInsertionPoint {
                    parent,
                    reference_child: None,
                })
                .parent,
            )
        });
        let document_handle = match &self.sanitizer {
            Some(sanitizer) if action != SanitizerAction::Keep => sanitizer.inert_document,
            _ => intended_parent
                .and_then(|handle| self.read_owner_document(handle))
                .unwrap_or_else(|| self.parser_owner_document_node_id()),
        };
        let dropped = self.fragment_insertion_stopped()
            || fragment_point.is_some_and(|point| !self.can_insert_at(point));
        let document_handle = if dropped {
            if let Some(owner) = &self.runtime_dom_sinks {
                owner
                    .dom_mutation_sink()
                    .parser_template_contents_owner_document(document_handle)
            } else {
                self.dom_host_mut()
                    .parser_template_contents_owner_document(document_handle)
            }
        } else {
            document_handle
        };
        let local_name: &str = name.local.as_ref();
        let namespace: &str = name.ns.as_ref();
        let prefix = name.prefix.as_deref();
        let is_script = local_name == "script"
            && matches!(
                namespace,
                "http://www.w3.org/1999/xhtml" | "http://www.w3.org/2000/svg"
            );
        let mut has_null_custom_element_registry_attribute = false;
        let attributes: Vec<NativeAttribute> = attrs
            .into_iter()
            .map(|attribute| {
                if namespace == "http://www.w3.org/1999/xhtml"
                    && attribute.name.ns.to_string().is_empty()
                    && AsRef::<str>::as_ref(&attribute.name.local)
                        .eq_ignore_ascii_case("customelementregistry")
                {
                    has_null_custom_element_registry_attribute = true;
                }
                NativeAttribute::new(
                    attribute.name.local.to_string(),
                    attribute.name.ns.to_string(),
                    attribute
                        .name
                        .prefix
                        .as_ref()
                        .map(|prefix| prefix.to_string()),
                    attribute.value.to_string(),
                )
            })
            .collect();
        let source_location = self.parser_attribute_source_location(&attributes);
        let attributes = ParserAttributes::new(attributes, source_location);

        // Capture discovery results before transferring the token's attributes
        // to the DOM. Only a defined custom element needs its own snapshot.
        let preload = is_preload_link_candidate(local_name, namespace, &attributes);
        let meta_csp = is_meta_csp_candidate(local_name, namespace, &attributes);
        let needs_snapshot = !dropped
            && !has_null_custom_element_registry_attribute
            && self.runtime_dom_sinks.is_some()
            && self.needs_custom_element_handoff(local_name, namespace);

        let created = if !dropped
            && action == SanitizerAction::Keep
            && self.open_template_element_depth == 0
            && let Some(sink) = self
                .runtime_dom_sinks
                .as_ref()
                .and_then(ParserRuntimeDomSinks::element_creation_sink)
        {
            let request = ParserElementCreationRequest {
                construction: &self.construction,
                document_handle,
                intended_parent,
                local_name,
                namespace,
                prefix,
                attributes: &attributes,
            };
            let created = {
                let _parser = self.guard_parser_for_adopted_node(document_handle);
                sink.create_parser_element(request)
            };
            created.filter(|&node| self.read_node_exists(node))
        } else {
            None
        };
        let (node_id, snapshot) = if let Some(node) = created {
            (node, needs_snapshot.then_some(attributes))
        } else {
            let node = self.create_parser_element_with_name(document_handle, name.clone());
            let snapshot = needs_snapshot.then(|| attributes.clone());
            self.add_attrs_if_missing_for_parser(node, attributes);
            (node, snapshot)
        };

        if dropped {
            return ParseHandle::new_element(node_id, name, parser_flags);
        }
        if let Some(sanitizer) = &mut self.sanitizer {
            sanitizer.note_action(node_id, action);
        }
        if has_null_custom_element_registry_attribute {
            if self.runtime_dom_sinks.is_none()
                && let Some(element) = self
                    .dom_host_mut()
                    .node_mut(node_id)
                    .and_then(|node| node.data_mut().as_element_mut())
            {
                element.mark_keep_custom_element_registry_null();
            }
            self.record_parser_registry_association(ParserCustomElementRegistryAssociation::Null(
                node_id,
            ));
        }
        if is_script {
            if self
                .fragment_insertion
                .as_ref()
                .is_some_and(|fragment| !fragment.runs_scripts)
            {
                self.mark_script_already_started_for_dom_host(node_id);
            }
            if script_nonceable == Some(false) {
                self.state.non_nonceable_parser_scripts.insert(node_id);
            }
            self.state
                .script_start_positions
                .insert(node_id, self.state.current_position);
        }
        if self.is_external_async_classic_candidate(node_id) {
            self.state
                .discovered_async_prefetch_candidates
                .push_back(node_id);
        }
        if preload {
            self.state
                .discovered_preload_link_candidates
                .push_back(node_id);
        }
        if meta_csp {
            self.state.parser_meta_csp_candidates.insert(node_id);
        }
        self.pending_open_parser_element = Some(node_id);
        if !has_null_custom_element_registry_attribute
            && let Some(handoff) =
                self.parser_custom_element_handoff_for_created_element(node_id, &name, snapshot)
        {
            self.state
                .pending_custom_element_construction_handoffs
                .push_back(handoff);
        }
        ParseHandle::new_element(node_id, name, parser_flags)
    }

    pub(super) fn owned_template_contents_document(&mut self) -> NativeNodeId {
        let document = self.parser_owner_document_node_id();
        self.dom_host_mut()
            .parser_template_contents_owner_document(document)
    }

    pub(super) fn install_sanitizer(
        &mut self,
        config: Box<HtmlSanitizer>,
        inert_document: NativeNodeId,
    ) {
        self.sanitizer = Some(ParserSanitizer::new(config, inert_document));
    }

    pub(super) fn sanitizer_action(&self, node: NativeNodeId) -> SanitizerAction {
        self.sanitizer
            .as_ref()
            .and_then(|sanitizer| sanitizer.omitted.get(&node).copied())
            .unwrap_or(SanitizerAction::Keep)
    }

    pub(super) fn sanitizer_allows_attribute(&self, element: &QualName, attr: &Attribute) -> bool {
        self.sanitizer
            .as_ref()
            .is_none_or(|sanitizer| sanitizer.config.allows_attribute(element, attr))
    }

    pub(super) fn has_sanitizer_redirect(&self, node: NativeNodeId) -> bool {
        self.sanitizer
            .as_ref()
            .is_some_and(|sanitizer| sanitizer.redirects.contains_key(&node))
    }

    pub(super) fn redirect_sanitized_insertions(
        &mut self,
        node: NativeNodeId,
        parent: NativeNodeId,
        reference_child: Option<NativeNodeId>,
    ) {
        let point = self.adjusted_insertion_location(ParserInsertionPoint {
            parent,
            reference_child,
        });
        if let Some(sanitizer) = &mut self.sanitizer {
            sanitizer.redirects.insert(node, point);
        }
    }

    pub(super) fn filter_sanitized_attributes(
        &self,
        element: &QualName,
        attrs: &mut Vec<Attribute>,
    ) {
        if let Some(sanitizer) = &self.sanitizer {
            sanitizer.config.filter_attributes(element, attrs);
        }
    }

    pub(super) fn create_comment(&mut self, text: String) -> ParseHandle {
        let node = self.create_comment_node(text);
        if let Some(sanitizer) = &mut self.sanitizer
            && !sanitizer.config.comments
        {
            sanitizer.note_action(node, SanitizerAction::Remove);
        }
        ParseHandle::new(node, None)
    }

    pub(super) fn create_processing_instruction(
        &mut self,
        target: String,
        data: String,
    ) -> ParseHandle {
        let allowed = self
            .sanitizer
            .as_ref()
            .is_none_or(|sanitizer| sanitizer.config.allows_processing_instruction(&target));
        let node = self.create_processing_instruction_node(target, data);
        if let Some(sanitizer) = &mut self.sanitizer
            && !allowed
        {
            sanitizer.note_action(node, SanitizerAction::Remove);
        }
        ParseHandle::new(node, None)
    }

    pub(super) fn create_cdata_section(&mut self, data: String) -> ParseHandle {
        ParseHandle::new(self.create_cdata_section_node(data), None)
    }

    pub(super) fn append_xml(
        &mut self,
        parent: NativeNodeId,
        child: NodeOrText<ParseHandle>,
    ) -> ParserMutationEffectDelivery {
        let NodeOrText::AppendNode(handle) = child else {
            return self.append(parent, child);
        };
        // XML appends to the parser's parent even if a customized built-in
        // constructor has already put the element in another container.
        self.clear_template_insertion_hints();
        self.apply_parser_node_insertion(
            &handle,
            ParserDomMutation::AppendChild {
                parent,
                child: handle.node_id(),
            },
        )
    }

    pub(super) fn append(
        &mut self,
        parent_id: NativeNodeId,
        child: NodeOrText<ParseHandle>,
    ) -> ParserMutationEffectDelivery {
        self.clear_template_insertion_hints();
        match child {
            NodeOrText::AppendNode(handle) => self.insert_parser_child(
                ParserInsertionPoint {
                    parent: parent_id,
                    reference_child: None,
                },
                &handle,
            ),
            NodeOrText::AppendText(text) => self.append_text(parent_id, text.to_string()),
        }
    }

    pub(super) fn append_before_sibling(
        &mut self,
        sibling_id: NativeNodeId,
        child: NodeOrText<ParseHandle>,
    ) -> ParserMutationEffectDelivery {
        let Some(point) = self.text_insertion_point_before_sibling(sibling_id) else {
            return ParserMutationEffectDelivery::none();
        };
        match child {
            NodeOrText::AppendNode(handle) => self.insert_parser_child(point, &handle),
            NodeOrText::AppendText(text) => self.insert_buffered_text(point, text.to_string()),
        }
    }

    fn insert_parser_child(
        &mut self,
        point: ParserInsertionPoint,
        child: &ParseHandle,
    ) -> ParserMutationEffectDelivery {
        let point = self.adjusted_insertion_location(point);
        if !self.can_insert_at(point) {
            return ParserMutationEffectDelivery::none();
        }
        self.insert_parser_child_at(point, child)
    }

    pub(super) fn move_fragment_node(
        &mut self,
        location: &InsertionPoint<ParseHandle>,
        child: &ParseHandle,
    ) -> (bool, ParserMutationEffectDelivery) {
        let point = self.adjusted_insertion_location(self.resolve_insertion_point(location));
        if !self.can_insert_at(point) {
            return (false, ParserMutationEffectDelivery::none());
        }
        (true, self.insert_parser_child_at(point, child))
    }

    fn insert_parser_child_at(
        &mut self,
        point: ParserInsertionPoint,
        child: &ParseHandle,
    ) -> ParserMutationEffectDelivery {
        let child_id = child.node_id();
        // HTML skips insertion if a constructor or attribute reaction
        // already placed the element, but it still parses the children.
        if self.pending_open_parser_element == Some(child_id)
            && self.read_parent_node(child_id).is_some()
        {
            self.note_parser_element_appended(child);
            return ParserMutationEffectDelivery::none();
        }
        if let Some(sanitizer) = &mut self.sanitizer {
            match sanitizer.omitted.get(&child_id) {
                Some(SanitizerAction::ReplaceWithChildren) => {
                    sanitizer.redirects.insert(child_id, point);
                    self.note_parser_element_appended(child);
                    return ParserMutationEffectDelivery::none();
                }
                Some(SanitizerAction::Remove) => {
                    self.note_parser_element_appended(child);
                    return ParserMutationEffectDelivery::none();
                }
                _ => {}
            }
        }
        let mutation = match point.reference_child {
            Some(reference) => ParserDomMutation::InsertBefore {
                parent: point.parent,
                child: child_id,
                reference_child: Some(reference),
            },
            None => ParserDomMutation::AppendChild {
                parent: point.parent,
                child: child_id,
            },
        };
        self.apply_parser_node_insertion(child, mutation)
    }

    pub(super) fn append_based_on_parent_node(
        &mut self,
        element_id: NativeNodeId,
        prev_element_id: NativeNodeId,
        child: NodeOrText<ParseHandle>,
    ) -> ParserMutationEffectDelivery {
        match child {
            NodeOrText::AppendNode(handle) => {
                self.clear_template_insertion_hints();
                let point = self.foster_parenting_insertion_point(element_id, prev_element_id);
                self.insert_parser_child(point, &handle)
            }
            NodeOrText::AppendText(text) => {
                let point =
                    self.text_insertion_point_based_on_parent_node(element_id, prev_element_id);
                self.insert_buffered_text(point, text.to_string())
            }
        }
    }

    pub(super) fn append_doctype(
        &mut self,
        name: String,
        public_id: String,
        system_id: String,
    ) -> ParserMutationEffectDelivery {
        let document_handle = self.parser_root_node_id();
        let doctype = self.create_document_type_node(name, public_id, system_id);
        self.record_parser_dom_mutation(ParserDomMutation::AppendChild {
            parent: document_handle,
            child: doctype,
        })
    }

    pub(super) fn template_contents_handle(
        &mut self,
        node_id: NativeNodeId,
    ) -> Option<ParseHandle> {
        let handle = self
            .read_template_contents_handle(node_id)
            .map(|handle| ParseHandle::new(handle, None));
        if let Some(handle) = handle.as_ref() {
            self.next_template_contents_insertion = Some(handle.node_id());
            self.next_content_patch_insertion_parent = None;
        }
        handle
    }

    pub(super) fn template_contents_parent_handle(
        &self,
        node_id: NativeNodeId,
    ) -> Option<ParseHandle> {
        self.read_template_contents_handle(node_id)
            .map(|handle| ParseHandle::new(handle, None))
    }

    fn clear_template_insertion_hints(&mut self) {
        self.next_template_contents_insertion = None;
        self.next_content_patch_insertion_parent = None;
    }

    pub(super) fn current_parent(&self, node: NativeNodeId) -> Option<ParseHandle> {
        self.read_parent_node(node)
            .map(|parent| ParseHandle::new(parent, None))
    }

    pub(super) fn prepare_content_patch(
        &mut self,
        template: NativeNodeId,
        scope: NativeNodeId,
        scope_is_open: bool,
        name: &str,
        fragment_context: Option<&QualName>,
    ) -> Option<(Vec<NativeNodeId>, Option<ContentPatchGuards>, Namespace)> {
        if self.sanitizer_action(template) != SanitizerAction::Keep {
            return None;
        }
        let point = self.adjusted_insertion_location(ParserInsertionPoint {
            parent: scope,
            reference_child: None,
        });
        if !self.can_insert_at(point) {
            return None;
        }
        if let Some(owner) = &self.runtime_dom_sinks
            && owner
                .dom_read_sink()
                .has_customized_template_definition(template, point.parent)
        {
            return None;
        }
        let adjusted_scope = point.parent;
        // A streaming fragment's open synthetic root can redirect to a body
        // that is outside its stack. Only a body on the stack can patch head.
        let scope = if scope_is_open
            && scope == adjusted_scope
            && self.read_document_body_handle() == Some(scope)
        {
            self.read_parent_node(scope)?
        } else {
            adjusted_scope
        };
        let plan = if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().plan_html_content_patch(scope, name)
        } else {
            self.dom_host().plan_html_content_patch(scope, name)
        }?;
        let namespace = match (plan.target_namespace, fragment_context) {
            (Some(namespace), _) => namespace,
            (None, Some(context)) => {
                html5ever::tree_builder::content_patch_namespace(context.expanded())?
            }
            (None, None) => html5ever::ns!(html),
        };
        self.active_content_patches.push((
            template,
            ActiveContentPatch {
                target: plan.target,
                start_marker: plan.start_marker,
                end_marker: plan.end_marker,
            },
        ));
        let guard = if !plan.nodes_to_remove.is_empty()
            && let Some(owner) = &self.runtime_dom_sinks
            && let Some(document) = self.read_owner_document(scope)
        {
            // A removal callback can adopt the scope again. Keep the original
            // documents guarded until the entire removal loop has finished.
            Some(ContentPatchGuards {
                _scope: owner
                    .mutation_effect_sink()
                    .block_dynamic_markup_insertion(document),
                _parser: self.guard_parser_for_adopted_node(document),
            })
        } else {
            None
        };
        Some((plan.nodes_to_remove, guard, namespace))
    }

    fn active_content_patch(&self, template: NativeNodeId) -> Option<ActiveContentPatch> {
        self.active_content_patches
            .iter()
            .rev()
            .find_map(|&(key, patch)| (key == template).then_some(patch))
    }

    pub(super) fn content_patch_insertion_location(
        &mut self,
        template: NativeNodeId,
    ) -> Option<(ParseHandle, Option<ParseHandle>)> {
        let patch = self.active_content_patch(template)?;
        let reference = patch
            .end_marker
            .filter(|&end| self.read_parent_node(end) == Some(patch.target));
        self.next_template_contents_insertion = None;
        self.next_content_patch_insertion_parent = Some(patch.target);
        Some((
            ParseHandle::new(patch.target, None),
            reference.map(|end| ParseHandle::new(end, None)),
        ))
    }

    pub(super) fn content_patch_markers(
        &self,
        template: NativeNodeId,
    ) -> Option<(NativeNodeId, Option<NativeNodeId>)> {
        let patch = self.active_content_patch(template)?;
        Some((
            patch.start_marker,
            patch.end_marker.filter(|&end| end != patch.start_marker),
        ))
    }

    pub(super) fn attach_declarative_shadow(
        &mut self,
        host_id: NativeNodeId,
        template_id: NativeNodeId,
        attrs: &[Attribute],
    ) -> bool {
        if !self.allow_declarative_shadow_roots
            || self.sanitizer_action(template_id) != SanitizerAction::Keep
        {
            return false;
        }
        let attrs = attrs
            .iter()
            .map(|attribute| {
                NativeAttribute::new(
                    attribute.name.local.to_string(),
                    attribute.name.ns.to_string(),
                    attribute
                        .name
                        .prefix
                        .as_ref()
                        .map(|prefix| prefix.to_string()),
                    attribute.value.to_string(),
                )
            })
            .collect::<Vec<_>>();
        let null_registry = attrs
            .iter()
            .any(|attribute| attribute.local_name() == "shadowrootcustomelementregistry");
        let attached = self.attach_declarative_shadow_for_dom_host(host_id, template_id, attrs);
        if attached && let Some(root) = self.read_template_contents_handle(template_id) {
            let association = if null_registry {
                ParserCustomElementRegistryAssociation::Null(root)
            } else {
                ParserCustomElementRegistryAssociation::DocumentDefault(root)
            };
            self.record_parser_registry_association(association);
        }
        attached
    }

    pub(super) fn add_attrs_if_missing(&mut self, node_id: NativeNodeId, attrs: Vec<Attribute>) {
        let attrs: Vec<NativeAttribute> = attrs
            .into_iter()
            .map(|attribute| {
                NativeAttribute::new(
                    attribute.name.local.to_string(),
                    attribute.name.ns.to_string(),
                    attribute.name.prefix.map(|prefix| prefix.to_string()),
                    attribute.value.to_string(),
                )
            })
            .collect();
        self.add_attrs_if_missing_for_parser(node_id, attrs);
    }

    pub(super) fn associate_with_form(&mut self, target: NativeNodeId, form: NativeNodeId) {
        if let Some(owner) = &self.runtime_dom_sinks {
            let _ = owner
                .dom_mutation_sink()
                .associate_parser_form_owner(target, form);
        } else {
            let _ = self
                .dom_host_mut()
                .associate_parser_form_owner(target, form);
        }
    }

    pub(super) fn remove_from_parent(
        &mut self,
        node_id: NativeNodeId,
    ) -> ParserMutationEffectDelivery {
        let Some(parent) = self.read_parent_node(node_id) else {
            return ParserMutationEffectDelivery::none();
        };
        self.record_parser_dom_mutation(ParserDomMutation::RemoveChild {
            parent,
            child: node_id,
        })
    }

    pub(super) fn reparent_children(
        &mut self,
        node_id: NativeNodeId,
        new_parent_id: NativeNodeId,
    ) -> ParserMutationEffectDelivery {
        let child_ids = self.read_child_handles(node_id);
        let mut delivery = ParserMutationEffectDelivery::none();
        for child in child_ids {
            let insertion = self.record_parser_dom_mutation(ParserDomMutation::AppendChild {
                parent: new_parent_id,
                child,
            });
            delivery.effects.merge(insertion.effects);
            // All insertions have the same parent.
            delivery.script = insertion.script.or(delivery.script);
        }
        delivery
    }

    pub(super) fn mark_script_already_started(&mut self, node_id: NativeNodeId) {
        self.mark_script_already_started_for_dom_host(node_id);
    }

    pub(super) fn mark_open_fragment_scripts_already_started(&mut self) {
        if !self
            .fragment_insertion
            .as_ref()
            .is_some_and(|fragment| fragment.runs_scripts)
        {
            return;
        }
        for index in 0..self.open_parser_elements.len() {
            let node_id = self.open_parser_elements[index].node_id;
            if self.state.script_start_positions.contains_key(&node_id) {
                self.mark_script_already_started_for_dom_host(node_id);
            }
        }
    }

    pub(super) fn note_node_closed(&mut self, node_id: NativeNodeId, is_script_element: bool) {
        let ready_script = is_script_element && self.construction.is_pending(node_id);
        self.note_node_popped_without_script_handoff(node_id);
        if ready_script {
            self.state.ready_parser_scripts.push_back(node_id);
        }
    }

    fn note_node_popped_without_script_handoff(&mut self, node_id: NativeNodeId) {
        if let Some(index) = self
            .active_content_patches
            .iter()
            .rposition(|&(template, _)| template == node_id)
        {
            self.active_content_patches.remove(index);
        }
        self.note_parser_element_popped(node_id);
    }

    pub(super) fn restore_parser_stream_dom_host(&mut self, dom_host: DomHost) {
        assert!(
            self.host.is_none() && self.runtime_dom_sinks.is_none(),
            "owned parser stream DOM should only be restored after take_parser_stream_document()"
        );
        self.host = Some(ParserDomHost::Owned(Box::new(dom_host)));
    }

    pub(super) fn enter_runtime_dom_sinks_parse_step(&mut self, sinks: ParserRuntimeDomSinks) {
        assert!(
            self.host.is_none(),
            "parser target should not hold an owned DOM backend when entering a runtime-DOM sink step"
        );
        if let Some(previous) = self.runtime_dom_sinks.replace(sinks) {
            self.suspended_runtime_dom_sinks.push(previous);
        }
    }

    #[cfg(test)]
    fn with_runtime_dom_consumer_for_test<T, R>(
        &mut self,
        consumer: &mut T,
        op: impl FnOnce(&mut Self) -> R,
    ) -> R
    where
        T: ParserDomReadConsumer + ParserDomMutationConsumer + ParserMutationEffectConsumer,
    {
        // SAFETY: `consumer` remains exclusively borrowed until the target-step
        // guard clears every erased callback, including during unwinding.
        let sinks =
            unsafe { ParserRuntimeDomSinks::from_consumer_without_element_creation(consumer) };
        self.enter_runtime_dom_sinks_parse_step(sinks);
        let step = ParserRuntimeDomTargetStep { target: self };
        op(&mut *step.target)
    }

    /// Clears the runtime DOM sinks after a parse pump step.
    pub(super) fn clear_runtime_dom_sinks_after_parse_step(&mut self) {
        assert!(
            self.runtime_dom_sinks.is_some(),
            "parser target should hold runtime DOM sinks during a runtime-DOM sink step"
        );
        self.runtime_dom_sinks = self.suspended_runtime_dom_sinks.pop();
    }

    pub(super) fn replace_parser_stream_document(&mut self, document: NativeDom) {
        self.parser_root_handle = Some(document.document_node_id());
        self.parser_owner_document_handle = Some(document.document_node_id());
        self.parser_document_url = document.final_url().cloned();
        self.host = Some(ParserDomHost::Owned(Box::new(DomHost::from_dom(document))));
    }

    pub(super) fn finish_dom_host(self) -> DomHost {
        assert!(
            self.runtime_dom_sinks.is_none(),
            "cannot finish parser stream while a runtime-DOM sink step is active"
        );
        self.host
            .expect("owned parser stream DOM should exist when finishing the parser stream")
            .into_owned()
    }
}

pub(super) fn new_parser_stream_html_tree_sink_target(
    final_url: Url,
    scripting_enabled: bool,
) -> ParserStreamHtmlTreeSinkTarget<'static> {
    ParserStreamHtmlTreeSinkTarget::new_with_declarative_shadow_roots_and_scripting(
        final_url,
        true,
        scripting_enabled,
    )
}

pub(super) fn new_parser_stream_html_tree_sink_stream(
    final_url: Url,
    scripting_enabled: bool,
) -> HtmlTreeSinkStream {
    HtmlTreeSinkStream::from_target_with_scripting(
        new_parser_stream_html_tree_sink_target(final_url, scripting_enabled),
        scripting_enabled,
    )
}

pub(super) fn new_live_document_root_html_tree_sink_stream(
    final_url: Url,
    document_handle: NativeNodeId,
    scripting_enabled: bool,
    allow_declarative_shadow_roots: bool,
) -> HtmlTreeSinkStream {
    HtmlTreeSinkStream::from_target_with_scripting(
        ParserStreamHtmlTreeSinkTarget::document_root(
            final_url,
            document_handle,
            allow_declarative_shadow_roots,
            None,
        ),
        scripting_enabled,
    )
}

pub(super) fn new_live_fragment_root_html_tree_sink_stream(
    final_url: Url,
    fragment_handle: NativeNodeId,
    owner_document_handle: NativeNodeId,
    context: HtmlFragmentContext,
    runtime_dom_sinks: ParserRuntimeDomSinks,
    allow_declarative_shadow_roots: bool,
    scripting_enabled: bool,
) -> HtmlTreeSinkStream {
    let stream = HtmlTreeSinkStream::from_fragment_target(
        ParserStreamHtmlTreeSinkTarget::new_live_fragment_root(
            final_url,
            fragment_handle,
            owner_document_handle,
            runtime_dom_sinks,
            allow_declarative_shadow_roots,
        ),
        context,
        scripting_enabled,
    );
    stream.clear_runtime_dom_sinks_after_parse_step();
    stream
}

impl ParserPlanningReadView for ParserStreamHtmlTreeSinkTarget<'_> {
    fn parser_script_read(&self, node_id: NativeNodeId) -> Option<ParserScriptRead> {
        let mut script = self.read_parser_script(node_id)?;
        if self.state.non_nonceable_parser_scripts.contains(&node_id) {
            script.fetch_metadata.nonce = None;
        }
        Some(script)
    }

    fn script_handles(&self) -> Vec<NativeNodeId> {
        self.collect_script_handles_from_parser_root(true)
    }

    fn is_connected(&self, node_id: NativeNodeId) -> bool {
        self.read_is_connected(node_id)
    }

    fn document_order_script_handles(&self) -> Vec<NativeNodeId> {
        self.collect_script_handles_from_parser_root(false)
    }

    fn final_url_clone(&self) -> Option<Url> {
        self.parser_document_url().cloned()
    }

    fn document_base_url_clone(&self) -> Option<Url> {
        self.read_document_base_url()
            .or_else(|| self.parser_document_url().cloned())
    }

    fn script_start_line(&self, node_id: NativeNodeId) -> Option<u64> {
        self.script_start_line(node_id)
    }
}

impl StylesheetBlockingReadView for ParserStreamHtmlTreeSinkTarget<'_> {
    fn media_query_matches(&self, media: &str) -> bool {
        if let Some(owner) = &self.runtime_dom_sinks {
            owner.dom_read_sink().stylesheet_media_matches(media)
        } else {
            self.dom_host().media_query_matches(media)
        }
    }
    fn stylesheet_element(&self, node_id: NativeNodeId) -> Option<StylesheetElementRead> {
        self.read_stylesheet_element(node_id)
    }

    fn child_ids(&self, node_id: NativeNodeId) -> Vec<NativeNodeId> {
        self.read_child_handles(node_id)
    }

    fn child_text_content(&self, node_id: NativeNodeId) -> String {
        self.read_child_text_content(node_id)
    }

    fn final_url_clone(&self) -> Option<Url> {
        self.parser_document_url().cloned()
    }

    fn document_base_url_clone(&self) -> Option<Url> {
        self.read_document_base_url()
            .or_else(|| self.parser_document_url().cloned())
    }

    fn document_node_id(&self) -> NativeNodeId {
        self.parser_owner_document_node_id()
    }

    fn document_is_quirks_mode(&self) -> bool {
        matches!(self.state.html_quirks_mode, QuirksMode::Quirks)
    }

    fn document_order_stylesheet_candidate_ids_before(
        &self,
        target_node_id: Option<NodeId>,
    ) -> Vec<NativeNodeId> {
        let stop_at = target_node_id.map(|node_id| NativeNodeId::new(node_id.index()));
        if let Some(owner) = &self.runtime_dom_sinks {
            owner
                .dom_read_sink()
                .document_order_stylesheet_candidate_handles_before(
                    self.parser_root_node_id(),
                    stop_at,
                )
        } else {
            self.dom_host()
                .stylesheet_candidate_handles_before_in_tree_scope(
                    self.parser_root_node_id(),
                    stop_at,
                )
        }
    }
}

#[test]
fn parser_stream_html_tree_sink_target_builds_dom_and_records_parser_state() {
    let html = "<!doctype html><html><head><template id=t><span>inner</span></template><script>window.inline = true;</script><script async src=\"/async.js\"></script></head><body><div>hello</div></body></html>";
    let url = Url::parse("https://example.test/").expect("test url");

    let live = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url.clone());
    for chunk in html_chunks(html) {
        live.feed(chunk);
    }
    let parser = crate::HtmlParser::SCRIPTING_ENABLED;
    let expected = parser.parse(url, html.to_owned());
    let actual = live.snapshot_parser_stream_document();

    assert_eq!(actual.parse_errors(), expected.parse_errors());
    assert_eq!(actual.final_url(), expected.final_url());
    assert_eq!(actual.document_order_script_handles().len(), 2);
    assert_eq!(
        actual.document_order_script_handles().len(),
        expected.document_order_script_handles().len()
    );
    assert_eq!(
        actual.text_content(actual.document_body_handle().expect("body")),
        expected.text_content(expected.document_body_handle().expect("body"))
    );

    let ready = live.drain_ready_parser_scripts();
    assert_eq!(
        ready.len(),
        2,
        "both closed script elements should be recorded as ready"
    );

    let async_candidates = live.drain_discovered_async_prefetch_candidates();
    assert_eq!(
        async_candidates.len(),
        1,
        "external async classic should be discovered early"
    );

    let template = actual
        .elements_by_tag_name(actual.document_node_id(), "template", false)
        .into_iter()
        .next()
        .expect("template element");
    let template_contents = actual
        .node(template)
        .and_then(Node::as_element)
        .and_then(|element| element.template_contents());
    assert!(
        template_contents.is_some(),
        "template contents should be preserved"
    );
}

#[test]
fn parser_stream_marks_only_eof_unclosed_form_controls_as_submission_blocking() {
    let cases = [
        (
            "select",
            "<!doctype html><form><select><option>secret<element attribute></element>",
            true,
        ),
        (
            "select",
            "<!doctype html><form><select><option>safe</option></select></form>",
            false,
        ),
        (
            "textarea",
            "<!doctype html><form><textarea>secret<element attribute></element>",
            true,
        ),
        (
            "textarea",
            "<!doctype html><form><textarea>safe</textarea></form>",
            false,
        ),
    ];

    for (tag_name, html, expected) in cases {
        let url = Url::parse("https://dangling-markup.test/").expect("test url");
        let stream = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url);
        stream.feed(html);
        let document = stream.finish();
        let control = document
            .elements_by_tag_name(document.document_node_id(), tag_name, false)
            .into_iter()
            .next()
            .expect("form control should be parsed");

        assert_eq!(
            document
                .node(control)
                .and_then(Node::as_element)
                .is_some_and(|element| element.blocks_form_submission()),
            expected,
            "{tag_name} EOF state for {html:?}"
        );
    }
}

#[test]
fn annotation_xml_fragment_keeps_html_templates_and_their_markers() {
    let url = Url::parse("https://fragment.test/").unwrap();
    let mut host = DomHost::from_dom(NativeDom::new_html(url.clone()));
    let document = host.document_handle();
    let id = host
        .create_element_ns(Some("http://www.w3.org/1998/Math/MathML"), "annotation-xml")
        .unwrap();
    host.set_attribute(id, "encoding", "APPLICATION/XHTML+XML");
    let context =
        HtmlFragmentContext::from_element(id, host.node(id).unwrap().as_element().unwrap());
    let fragment = host.create_document_fragment();
    let mut effects = DomMutationEffects::default();
    let mut collector = TestMutationEffectCollector {
        host: &mut host,
        effects: &mut effects,
        panic_on_mutation: false,
        finish_texts: None,
    };
    crate::HtmlParser::with_scripting_enabled(true).parse_fragment_into_live_dom(
        url,
        fragment,
        document,
        context,
        r#"<?marker name="slot"><template for="slot"><span>kept</span></template>"#,
        &mut collector,
        false,
    );
    let template = host.last_child(fragment).unwrap();
    assert!(host.is_html_element_named(template, "template"));
    assert_eq!(
        host.inner_html(template).as_deref(),
        Some("<span>kept</span>")
    );
    assert_eq!(host.child_handles(fragment).count(), 2);
}

#[test]
fn live_fragment_parser_preserves_the_contexts_submission_blocking_state() {
    for (tag_name, html) in [("select", "<option>value</option>"), ("textarea", "value")] {
        for blocked in [false, true] {
            let url = Url::parse("https://fragment.test/").expect("test url");
            let mut dom_host = DomHost::from_dom(NativeDom::new_html(url.clone()));
            let document = dom_host.document_handle();
            let context = dom_host.create_element(tag_name);
            dom_host.set_blocks_form_submission(context, blocked);
            let fragment = dom_host.create_document_fragment();
            let mut effects = DomMutationEffects::default();
            let mut collector = TestMutationEffectCollector {
                host: &mut dom_host,
                effects: &mut effects,
                panic_on_mutation: false,
                finish_texts: None,
            };
            crate::HtmlParser::with_scripting_enabled(true).parse_fragment_into_live_dom(
                url,
                fragment,
                document,
                HtmlFragmentContext::new(Some(context), "http://www.w3.org/1999/xhtml", tag_name),
                html,
                &mut collector,
                false,
            );
            assert_eq!(
                dom_host
                    .node(context)
                    .and_then(Node::as_element)
                    .is_some_and(|element| element.blocks_form_submission()),
                blocked,
                "fragment parsing must preserve {tag_name}'s pre-existing EOF state"
            );
        }
    }
}

#[test]
fn parser_stream_async_prefetch_uses_shared_script_type_classification() {
    let html = concat!(
        "<!doctype html><html><head>",
        "<script async src=\"/classic.js\"></script>",
        "<script async type=\"   \" src=\"/data-block.js\"></script>",
        "<script async type=\" text/javascript \" src=\"/typed-classic.js\"></script>",
        "</head></html>",
    );
    let url = Url::parse("https://example.test/").expect("test url");

    let live = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url);
    for chunk in html_chunks(html) {
        live.feed(chunk);
    }

    let actual = live.snapshot_parser_stream_document();
    let candidate_srcs: Vec<_> = live
        .drain_discovered_async_prefetch_candidates()
        .into_iter()
        .map(|node_id| {
            actual
                .node(node_id)
                .and_then(Node::as_element)
                .and_then(|element| element.attribute("src"))
                .expect("async prefetch candidate should be a script with src")
                .to_owned()
        })
        .collect();

    assert_eq!(
        candidate_srcs,
        vec!["/classic.js".to_owned(), "/typed-classic.js".to_owned()]
    );
}

#[test]
fn parser_stream_discovers_preload_link_candidates() {
    let html = concat!(
        "<!doctype html><html><head>",
        "<link rel='modulepreload' href='/entry.mjs'>",
        "<link rel='dns-prefetch MODULEPRELOAD' href='/caps.mjs'>",
        "<link rel='modulepreload' href='   '>",
        "<link rel='preload' as='script' href='/classic.js'>",
        "<link rel='dns-prefetch PRELOAD' as='style' href='/style.css'>",
        "<link rel='preload' href=''>",
        "<link rel='prefetch' href='/other.js'>",
        "</head></html>",
    );
    let url = Url::parse("https://example.test/").expect("test url");

    let live = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url);
    let mut preload_candidates = Vec::new();
    for chunk in html_chunks(html) {
        let outcome = live.pump_parser_step(chunk);
        assert!(
            outcome.discovered_async_prefetch_scripts.is_empty(),
            "preload links should not be reported as async script prefetches"
        );
        preload_candidates.extend(outcome.discovered_preload_link_candidates);
    }

    let actual = live.snapshot_parser_stream_document();
    let candidate_hrefs: Vec<_> = preload_candidates
        .into_iter()
        .map(|node_id| {
            actual
                .node(node_id)
                .and_then(Node::as_element)
                .and_then(|element| element.attribute("href"))
                .expect("preload candidate should be a link with href")
                .to_owned()
        })
        .collect();

    assert_eq!(
        candidate_hrefs,
        vec![
            "/entry.mjs".to_owned(),
            "/caps.mjs".to_owned(),
            "/classic.js".to_owned(),
            "/style.css".to_owned(),
        ]
    );
}

#[test]
fn parser_stream_html_tree_sink_target_matches_parser_for_parser_created_flag() {
    let html = "<!doctype html><html><body><script src=\"/app.js\"></script><style>@import url('/a.css');</style></body></html>";
    let url = Url::parse("https://example.test/").expect("test url");
    let live = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url.clone());
    for chunk in html_chunks(html) {
        live.feed(chunk);
    }
    let parser = crate::HtmlParser::SCRIPTING_ENABLED;
    let expected = parser.parse(url, html.to_owned());
    let actual = live.snapshot_parser_stream_document();

    let actual_flags = actual.script_handles().into_iter().all(|handle| {
        actual
            .node(handle)
            .is_some_and(|node| node.flags().parser_created())
    });
    let expected_flags = expected.script_handles().into_iter().all(|handle| {
        expected
            .node(handle)
            .is_some_and(|node| node.flags().parser_created())
    });

    assert_eq!(actual_flags, expected_flags);
}

#[test]
fn parser_stream_runtime_dom_sinks_pump_preserves_runtime_mutation_effects() {
    let url = Url::parse("https://example.test/").expect("test url");
    let stream = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url);
    let mut dom_host = stream.take_parser_stream_dom_host();
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();

    {
        let mut collector = TestMutationEffectCollector {
            host: ptr,
            effects: &mut effects,
            panic_on_mutation: false,
            finish_texts: None,
        };
        let _ = stream.pump_parser_step_with_runtime_dom_consumer_without_element_creation(
            "<!doctype html><html><body><div id='a'></div><script src='/app.js'></script></body></html>",
            &mut collector,
        );
    }
    stream.restore_parser_stream_dom_host(dom_host);

    assert!(
        effects.did_change(),
        "external runtime DOM sink pump sink should retain runtime-visible mutation effects"
    );
    assert!(
        !effects.tree().connected_roots().is_empty(),
        "connected subtree signals must survive for the runtime mutation owner"
    );
    assert!(
        !effects.style().child_list_mutations().is_empty(),
        "style child-list signals must survive for parser/runtime owner alignment"
    );
    assert!(
        !effects.scripts().prepare_triggers().is_empty(),
        "script prepare triggers should be retained and then gated by renderer policy"
    );
}

#[test]
fn parser_stream_runtime_dom_consumer_is_cleared_when_pump_unwinds() {
    let url = Url::parse("https://example.test/").expect("test url");
    let stream = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url);
    let mut dom_host = stream.take_parser_stream_dom_host();
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();
    let mut collector = TestMutationEffectCollector {
        host: ptr,
        effects: &mut effects,
        panic_on_mutation: true,
        finish_texts: None,
    };

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = stream.pump_parser_step_with_runtime_dom_consumer_without_element_creation(
            "<!doctype html><html><body><p>panic</p></body></html>",
            &mut collector,
        );
    }));
    assert!(
        result.is_err(),
        "test consumer should abort the parser pump"
    );

    stream.restore_parser_stream_dom_host(dom_host);
    let _ = stream.snapshot_parser_stream_document();
}

#[test]
#[should_panic(expected = "cannot snapshot parser stream while a runtime-DOM sink step is active")]
fn parser_stream_runtime_dom_sinks_rejects_snapshot_readback() {
    let url = Url::parse("https://example.test/").expect("test url");
    let mut dom_host = DomHost::from_dom(NativeDom::new_html(url.clone()));
    let document = dom_host.document_handle();
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();

    let mut collector = TestMutationEffectCollector {
        host: ptr,
        effects: &mut effects,
        panic_on_mutation: false,
        finish_texts: None,
    };
    let mut target = ParserStreamHtmlTreeSinkTarget::new_live_document_root(url, document);
    target.with_runtime_dom_consumer_for_test(&mut collector, |target| {
        let _ = target.snapshot_parser_stream_document();
    });
}

#[test]
fn parser_stream_runtime_dom_sinks_routes_parser_state_writes_through_sink() {
    let url = Url::parse("https://example.test/").expect("test url");
    let mut dom_host = DomHost::from_dom(NativeDom::new_html(url.clone()));
    let document = dom_host.document_handle();
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();
    let script;

    {
        let mut collector = TestMutationEffectCollector {
            host: ptr,
            effects: &mut effects,
            panic_on_mutation: false,
            finish_texts: None,
        };
        let mut target = ParserStreamHtmlTreeSinkTarget::new_live_document_root(url, document);
        script = target.with_runtime_dom_consumer_for_test(&mut collector, |target| {
            target.push_parse_error("state write through sink".to_owned());
            target.set_html_quirks_mode(QuirksMode::Quirks);
            let script = target.create_parser_element_with_name(
                document,
                QualName::new(None, "http://www.w3.org/1999/xhtml".into(), "script".into()),
            );
            target.mark_script_already_started(script);
            script
        });
    }

    assert_eq!(
        dom_host.dom().parse_errors(),
        &["state write through sink".to_owned()]
    );
    assert_eq!(
        format!(
            "{:?}",
            dom_host.dom().document().expect("document").quirks_mode()
        ),
        "Quirks"
    );
    assert!(
        dom_host
            .node(script)
            .and_then(Node::as_element)
            .is_some_and(|element| element.script_already_started()),
        "script already-started flag should be written through the live parser sink"
    );
}

#[test]
fn parser_stream_runtime_dom_sinks_routes_declarative_shadow_attach_through_sink() {
    let url = Url::parse("https://example.test/").expect("test url");
    let stream = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url);
    let mut dom_host = stream.take_parser_stream_dom_host();
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();

    {
        let mut collector = TestMutationEffectCollector {
            host: ptr,
            effects: &mut effects,
            panic_on_mutation: false,
            finish_texts: None,
        };
        let _ = stream.pump_parser_step_with_runtime_dom_consumer_without_element_creation(
            concat!(
                "<!doctype html><html><body>",
                "<div id='host'>",
                "<template shadowrootmode='open'><span>shadow text</span></template>",
                "<p id='light'>light text</p>",
                "</div></body></html>"
            ),
            &mut collector,
        );
    }

    let host = dom_host
        .element_handle_by_id("host")
        .expect("declarative shadow host");
    let shadow_root = dom_host
        .shadow_root_handle(host)
        .expect("shadow root should be attached through parser sink");
    assert_eq!(
        dom_host.text_content(shadow_root).as_deref(),
        Some("shadow text")
    );
    assert!(
        dom_host
            .elements_by_tag_name(host, "template", false)
            .is_empty(),
        "parser attach should remove the declarative template from light DOM"
    );
    assert!(
        dom_host.element_handle_by_id("light").is_some(),
        "light DOM siblings after the declarative template should remain"
    );
}

#[test]
fn parser_stream_runtime_dom_sinks_routes_tree_adjacency_reads_through_sink() {
    let url = Url::parse("https://example.test/").expect("test url");
    let mut dom_host = DomHost::from_dom(NativeDom::new_html(url.clone()));
    let document = dom_host.document_handle();
    let body = dom_host.create_parser_element_without_attributes(
        "body".to_owned(),
        "http://www.w3.org/1999/xhtml".to_owned(),
        None,
    );
    let _ = dom_host.append_child(document, body);
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();
    let read_calls = std::cell::Cell::new(0);

    {
        let mut collector = TestReadTrackingCollector {
            host: ptr,
            effects: &mut effects,
            read_calls: &read_calls,
            read_events: None,
        };
        let mut target = ParserStreamHtmlTreeSinkTarget::new_live_document_root(url, document);
        target.with_runtime_dom_consumer_for_test(&mut collector, |target| {
            target
                .append(body, NodeOrText::AppendText("hello".into()))
                .consume();
            target
                .append(body, NodeOrText::AppendText(" world".into()))
                .consume();
        });
    }

    assert!(
        read_calls.get() > 0,
        "live parser tree-adjacency reads should route through ParserDomReadSink"
    );
    assert_eq!(
        dom_host.text_content(body).as_deref(),
        Some("hello world"),
        "text merge should still preserve parser-visible DOM output"
    );
}

#[test]
fn parser_stream_runtime_dom_sinks_routes_script_planning_reads_through_sink() {
    let url = Url::parse("https://example.test/").expect("test url");
    let stream = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url);
    let mut dom_host = stream.take_parser_stream_dom_host();
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();
    let read_calls = std::cell::Cell::new(0);
    let read_events = std::cell::RefCell::new(Vec::new());
    let outcome;

    {
        let mut collector = TestReadTrackingCollector {
            host: ptr,
            effects: &mut effects,
            read_calls: &read_calls,
            read_events: Some(&read_events),
        };
        outcome = stream.pump_parser_step_with_runtime_dom_consumer_without_element_creation(
            concat!(
                "<!doctype html><html><head>",
                "<template id='t'><span>inside</span></template>",
                "<script async src='/async.js'></script>",
                "</head><body></body></html>"
            ),
            &mut collector,
        );
    }
    stream.restore_parser_stream_dom_host(dom_host);

    let events = read_events.borrow();
    for expected in [
        "template-contents",
        "html-element-name",
        "async-classic-candidate",
        "parser-script-read",
    ] {
        assert!(
            events.contains(&expected),
            "live parser planning read should route {expected} through ParserDomReadSink; got {events:?}"
        );
    }
    assert!(
        !events.contains(&"document-order-scripts"),
        "parser-boundary preparation must use its stable parser position instead of rescanning document-order scripts; got {events:?}"
    );
    assert!(
        !outcome.discovered_async_prefetch_scripts.is_empty(),
        "async script should still be prepared while planning reads route through the sink"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| **event == "parser-script-read")
            .count(),
        1,
        "one parser boundary must classify and prepare an async script exactly once, even when the same payload is emitted for prefetch and handoff; got {events:?}"
    );
    assert!(
        read_calls.get() >= events.len(),
        "specific read events should also count as general read sink calls"
    );
}

#[test]
fn parser_stream_runtime_dom_sinks_routes_stylesheet_blocking_reads_through_sink() {
    let url = Url::parse("https://example.test/").expect("test url");
    let stream = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url);
    let mut dom_host = stream.take_parser_stream_dom_host();
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();
    let read_calls = std::cell::Cell::new(0);
    let read_events = std::cell::RefCell::new(Vec::new());

    {
        let mut collector = TestReadTrackingCollector {
            host: ptr,
            effects: &mut effects,
            read_calls: &read_calls,
            read_events: Some(&read_events),
        };
        let _ = stream.pump_parser_step_with_runtime_dom_consumer_without_element_creation(
            concat!(
                "<!doctype html><html><head>",
                "<style>@import url('/blocking.css');</style>",
                "<script src='/app.js'></script>",
                "</head><body></body></html>"
            ),
            &mut collector,
        );
    }
    stream.restore_parser_stream_dom_host(dom_host);

    let events = read_events.borrow();
    for expected in ["stylesheet-element", "child-text-content"] {
        assert!(
            events.contains(&expected),
            "live parser stylesheet-blocking read should route {expected} through ParserDomReadSink; got {events:?}"
        );
    }
    assert!(
        !events.contains(&"document-order-stylesheet-candidates"),
        "token-time stylesheet capture must read the exact owner instead of rescanning the candidate registry; got {events:?}"
    );
}

#[test]
fn parser_stream_live_document_root_writes_detached_document() {
    let main_url = Url::parse("https://parent.example.test/").expect("test url");
    let child_url = Url::parse("https://parent.example.test/child.html").expect("test url");
    let mut dom_host = DomHost::from_dom(NativeDom::new_html(main_url));
    let child_document = dom_host.create_detached_html_document_with_url(child_url.clone());
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();
    let stream = crate::DocumentStream::new_scripting_enabled_live_document_root_for_testing(
        child_url,
        child_document,
    );

    {
        let mut collector = TestMutationEffectCollector {
            host: ptr,
            effects: &mut effects,
            panic_on_mutation: false,
            finish_texts: None,
        };
        let _ = stream.pump_parser_step_with_runtime_dom_consumer_without_element_creation(
            "<!doctype html><html><body><p id='child'>child text</p></body></html>",
            &mut collector,
        );
    }

    assert!(
        effects.did_change(),
        "live document root parse should still emit runtime mutation effects"
    );
    assert!(
        dom_host
            .elements_by_tag_name(dom_host.document_handle(), "p", false)
            .is_empty(),
        "live child document root parse must not write into the main document root"
    );
    let child_paragraphs = dom_host.elements_by_tag_name(child_document, "p", false);
    assert_eq!(
        child_paragraphs.len(),
        1,
        "parser should write elements under the live child document root"
    );
    assert_eq!(
        dom_host.text_content(child_paragraphs[0]).as_deref(),
        Some("child text")
    );
}

#[test]
fn live_fragment_links_children_directly_during_the_first_pump() {
    let url = Url::parse("https://example.test/").expect("test url");
    let mut dom_host = DomHost::from_dom(NativeDom::new_html(url.clone()));
    let document = dom_host.document_handle();
    let fragment = dom_host.create_document_fragment();
    let context = dom_host.create_parser_element_without_attributes(
        "div".to_owned(),
        "http://www.w3.org/1999/xhtml".to_owned(),
        None,
    );
    let before = dom_host.dom().len();
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();

    {
        let mut collector = TestMutationEffectCollector {
            host: ptr,
            effects: &mut effects,
            panic_on_mutation: false,
            finish_texts: None,
        };
        let stream = crate::DocumentStream::new_live_fragment_root_for_testing(
            url,
            fragment,
            document,
            HtmlFragmentContext::new(Some(context), "http://www.w3.org/1999/xhtml", "div"),
            &mut collector,
            false,
            true,
        );
        let _ = stream.pump_parser_step_with_runtime_dom_consumer_without_element_creation(
            "<span id='frag'>fragment text</span>",
            &mut collector,
        );
    }

    assert!(
        effects.did_change(),
        "live fragment root parse should emit runtime mutation effects"
    );
    // There is no finish/normalization step in this test. Only the span
    // and its text may have acquired DOM slots during parsing.
    assert_eq!(dom_host.dom().len(), before + 2);
    let span = dom_host.first_child(fragment).expect("parsed span");
    assert_eq!(dom_host.last_child(fragment), Some(span));
    assert_eq!(dom_host.parent_node(span), Some(fragment));
    assert!(dom_host.is_html_element_named(span, "span"));
    assert_eq!(
        dom_host.text_content(span).as_deref(),
        Some("fragment text")
    );
    assert_eq!(
        dom_host.owner_document_handle(span),
        Some(document),
        "live fragment nodes must be owned by the target Document, not by the fragment root"
    );
    assert!(
        dom_host
            .elements_by_tag_name(dom_host.document_handle(), "span", false)
            .is_empty(),
        "live fragment root parse must not append roots under the document"
    );
}

#[cfg(test)]
fn live_fragment_stream_for_test<'a>(
    host: &mut DomHost,
    effects: &'a mut DomMutationEffects,
    run_scripts: bool,
) -> (
    crate::HtmlFragmentStream,
    NativeNodeId,
    TestMutationEffectCollector<'a>,
) {
    let parser = crate::HtmlParser::SCRIPTING_ENABLED;
    let url = Url::parse("https://example.test/").unwrap();
    let document = host.document_handle();
    let root = host.create_element("html");
    let target = host.create_element("body");
    assert!(host.append_child(document, root));
    assert!(host.append_child(root, target));
    let fragment = host.create_document_fragment();
    let mut owner = TestMutationEffectCollector {
        host,
        effects,
        panic_on_mutation: false,
        finish_texts: None,
    };
    let stream = parser.start_fragment_stream(
        url,
        fragment,
        document,
        HtmlFragmentContext::new(Some(target), "http://www.w3.org/1999/xhtml", "body"),
        target,
        None,
        run_scripts,
        &mut owner,
    );
    (stream, target, owner)
}

#[test]
fn executable_fragment_stream_yields_in_order_at_script_boundaries() {
    use crate::{ParserPumpStep, ParserScriptHandoff, ParserYield, ScriptSource};

    let mut host = DomHost::from_dom(NativeDom::new_html(
        Url::parse("https://example.test/").unwrap(),
    ));
    let mut effects = DomMutationEffects::default();
    let (stream, target, mut owner) = live_fragment_stream_for_test(&mut host, &mut effects, true);
    stream
        .enqueue(
            "<style>@import url('/sheet.css');</style><script>const value".into(),
            &mut owner,
        )
        .unwrap();
    assert!(matches!(
        stream.pump_next(&mut owner).unwrap(),
        ParserPumpStep::InputDrained
    ));

    stream
        .enqueue(
            " = 42;</script><p>tail</p><svg><script>svgCode()</script></svg>".into(),
            &mut owner,
        )
        .unwrap();
    for (expected_source, expected_children) in [("const value = 42;", 2), ("svgCode()", 4)] {
        let step = stream.pump_next(&mut owner).unwrap();
        let ParserPumpStep::Yield(ParserYield::ScriptPreparation(request)) = step else {
            panic!("expected script preparation, got {step:?}");
        };
        let prepared = stream.prepare_script(*request, &mut owner);
        let ParserScriptHandoff::BlockingClassic { script, .. } = prepared else {
            panic!("expected a blocking inline classic, got {prepared:?}");
        };
        assert!(matches!(script.source, ScriptSource::Inline(source) if source == expected_source));
        assert_eq!(host.child_handles(target).count(), expected_children);
        if expected_children == 2 {
            stream
                .enqueue("<i>write while paused</i>".into(), &mut owner)
                .unwrap();
            stream
                .enqueue("<i>write during script execution</i>".into(), &mut owner)
                .unwrap();
        }
    }

    while stream.has_pending_input() {
        assert!(matches!(
            stream.pump_next(&mut owner).unwrap(),
            ParserPumpStep::InputDrained
        ));
    }
    stream.close(&mut owner).unwrap();
    let children = host.child_handles(target).collect::<Vec<_>>();
    assert_eq!(children.len(), 6);
    assert_eq!(host.text_content(children[2]).as_deref(), Some("tail"));
    assert_eq!(
        host.text_content(children[4]).as_deref(),
        Some("write while paused")
    );
    assert_eq!(
        host.text_content(children[5]).as_deref(),
        Some("write during script execution")
    );
}

#[test]
fn fragment_stream_keeps_existing_nodes_when_a_pending_move_loses_its_reference() {
    let url = Url::parse("https://example.test/").unwrap();
    let mut host = DomHost::from_dom(NativeDom::new_html(url.clone()));
    let document = host.document_handle();
    let root = host.create_element("html");
    let target = host.create_element("body");
    let reference = host.create_element("span");
    assert!(host.append_child(document, root));
    assert!(host.append_child(root, target));
    assert!(host.append_child(target, reference));
    let fragment = host.create_document_fragment();
    let mut effects = DomMutationEffects::default();
    let mut owner = TestMutationEffectCollector {
        host: &mut host,
        effects: &mut effects,
        panic_on_mutation: false,
        finish_texts: None,
    };
    let stream = crate::HtmlParser::SCRIPTING_ENABLED.start_fragment_stream(
        url,
        fragment,
        document,
        HtmlFragmentContext::new(Some(target), "http://www.w3.org/1999/xhtml", "body"),
        target,
        Some(reference),
        false,
        &mut owner,
    );

    stream.write("<b><p>text", &mut owner).unwrap();
    let formatting = host.child_handles(target).next().unwrap();
    let paragraph = host.child_handles(formatting).next().unwrap();
    stream.enqueue("</b>".into(), &mut owner).unwrap();
    assert!(host.remove_child(target, reference));

    assert!(stream.pump_next(&mut owner).is_err());
    stream.abort(&mut owner);
    assert_eq!(host.parent_node(paragraph), Some(formatting));
    assert_eq!(host.text_content(paragraph).as_deref(), Some("text"));
}

#[test]
fn executable_fragment_stream_prevents_scripts_from_running_in_an_adopting_document() {
    use crate::{
        ParserPumpStep, ParserScriptElementStateTransition, ParserScriptHandoff, ParserYield,
    };

    let mut host = DomHost::from_dom(NativeDom::new_html(
        Url::parse("https://example.test/").unwrap(),
    ));
    let mut effects = DomMutationEffects::default();
    let (stream, target, mut owner) = live_fragment_stream_for_test(&mut host, &mut effects, true);
    stream
        .enqueue("<script>adoptedCode()".into(), &mut owner)
        .unwrap();
    assert!(matches!(
        stream.pump_next(&mut owner).unwrap(),
        ParserPumpStep::InputDrained
    ));

    let script = host.child_handles(target).next().unwrap();
    let new_document = host.create_detached_html_document();
    assert_eq!(host.adopt_node(new_document, script), Some(script));
    assert!(host.append_child(new_document, script));
    host.mark_subtree_connected_preserving_owner_document(new_document);
    assert!(host.is_connected(script));

    stream.enqueue("</script>".into(), &mut owner).unwrap();
    let step = stream.pump_next(&mut owner).unwrap();
    let ParserPumpStep::Yield(ParserYield::ScriptPreparation(request)) = step else {
        panic!("expected script preparation, got {step:?}");
    };
    let prepared = stream.prepare_script(*request, &mut owner);
    let ParserScriptHandoff::NoExecution {
        node_id, outcome, ..
    } = prepared
    else {
        panic!("expected an inert adopted script, got {prepared:?}");
    };
    assert_eq!(node_id, script);
    assert_eq!(
        outcome.element_state_transition(),
        ParserScriptElementStateTransition::MarkAlreadyStarted
    );
    stream.close(&mut owner).unwrap();
}

#[test]
fn fragment_stream_keeps_inert_and_unclosed_scripts_already_started() {
    for (run_scripts, abort, markup) in [
        (
            false,
            false,
            "<script>htmlCode()</script><svg><script>svgCode()</script></svg>",
        ),
        (true, false, "<script>unclosed()"),
        (true, true, "<svg><script>unclosed()"),
    ] {
        let url = Url::parse("https://example.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        let mut effects = DomMutationEffects::default();
        let (stream, target, mut owner) =
            live_fragment_stream_for_test(&mut host, &mut effects, run_scripts);
        if run_scripts {
            stream.enqueue(markup.into(), &mut owner).unwrap();
            assert!(matches!(
                stream.pump_next(&mut owner).unwrap(),
                crate::ParserPumpStep::InputDrained
            ));
        } else {
            stream.write(markup, &mut owner).unwrap();
        }
        if abort {
            stream.abort(&mut owner);
        } else {
            stream.close(&mut owner).unwrap();
        }
        let scripts = host.elements_by_tag_name(target, "script", false);
        assert_eq!(scripts.len(), if run_scripts { 1 } else { 2 });
        for script in scripts {
            assert!(
                host.node(script)
                    .unwrap()
                    .as_element()
                    .unwrap()
                    .script_already_started()
            );
        }
    }
}

#[test]
fn live_fragment_matches_children_of_the_standalone_html_root() {
    let url = Url::parse("https://example.test/").unwrap();
    let parser = crate::HtmlParser::SCRIPTING_ENABLED;
    let html = "http://www.w3.org/1999/xhtml";
    let svg = "http://www.w3.org/2000/svg";
    for (namespace, context, input) in [
        (html, "div", ""),
        (html, "div", "<html lang=en>lead<!--note--><b>x</b>tail"),
        (html, "div", "<table>before<tr><td>cell</table>after"),
        (html, "table", "lead<tr><td>one<td>two"),
        (html, "div", "<b><i>one</b>two</i>three"),
        (html, "html", "<title>title</title><p>body"),
        (html, "template", "<tr><td>cell"),
        (
            svg,
            "svg",
            "<html/><foreignObject><p>text</p></foreignObject>",
        ),
    ] {
        let standalone = parser.parse_fragment_without_declarative_shadow_roots(
            url.clone(),
            namespace,
            context,
            input,
        );
        let root = standalone
            .document_element_handle()
            .expect("standalone root");
        let expected = standalone.inner_html(root).expect("standalone children");
        let mut host = DomHost::from_dom(NativeDom::new_html(url.clone()));
        let document = host.document_handle();
        let fragment = host.create_document_fragment();
        let before = host.dom().len();
        let mut effects = DomMutationEffects::default();
        let mut collector = TestMutationEffectCollector {
            host: &mut host,
            effects: &mut effects,
            panic_on_mutation: false,
            finish_texts: None,
        };
        parser.parse_fragment_into_live_dom(
            url.clone(),
            fragment,
            document,
            HtmlFragmentContext::new(None, namespace, context),
            input,
            &mut collector,
            false,
        );
        assert_eq!(
            host.inner_html(fragment).as_deref(),
            Some(expected.as_str()),
            "{context}: {input}"
        );
        if input.is_empty() {
            assert_eq!(host.dom().len(), before);
            assert!(!effects.did_change());
        }
    }
}

#[test]
fn live_fragment_parser_preserves_noscript_when_scripting_is_disabled() {
    let url = Url::parse("https://example.test/").expect("test url");
    let mut dom_host = DomHost::from_dom(NativeDom::new_html_with_scripting(url.clone(), false));
    let document = dom_host.document_handle();
    let html = dom_host.create_element("html");
    let body = dom_host.create_element("body");
    assert!(dom_host.append_child(document, html));
    assert!(dom_host.append_child(html, body));
    let existing_noscript = dom_host.create_element("noscript");
    let existing_text = dom_host.create_text_node("<em>existing&</em>");
    assert!(dom_host.append_child(existing_noscript, existing_text));
    assert!(dom_host.append_child(body, existing_noscript));
    let fragment = dom_host.create_document_fragment_for_document(document);
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();

    {
        let mut collector = TestMutationEffectCollector {
            host: ptr,
            effects: &mut effects,
            panic_on_mutation: false,
            finish_texts: None,
        };
        crate::HtmlParser::with_scripting_enabled(false).parse_fragment_into_live_dom(
            url,
            fragment,
            document,
            HtmlFragmentContext::new(Some(body), "http://www.w3.org/1999/xhtml", "body"),
            "<noscript>&lt;em&gt;fallback&amp;&lt;/em&gt;</noscript><span>tail</span>",
            &mut collector,
            false,
        );
    }

    assert_eq!(
        dom_host
            .elements_by_tag_name(fragment, "noscript", false)
            .len(),
        1,
        "a scripting-disabled live fragment must preserve its noscript root"
    );
    assert_eq!(
        dom_host.elements_by_tag_name(fragment, "span", false).len(),
        1
    );
}

#[test]
fn sanitized_fragment_filters_before_inserting_and_redirects_children() {
    use crate::{SanitizerElement, SanitizerFilter, SanitizerName};

    let url = Url::parse("https://example.test/").expect("test url");
    let mut host = DomHost::from_dom(NativeDom::new_html(url.clone()));
    let document = host.document_handle();
    let context = host.create_element("div");
    let fragment = host.create_document_fragment_for_document(document);
    let mut effects = DomMutationEffects::default();
    let mut consumer = TestMutationEffectCollector {
        host: &mut host,
        effects: &mut effects,
        panic_on_mutation: false,
        finish_texts: None,
    };
    let html_namespace = "http://www.w3.org/1999/xhtml";
    let html_name = |name| SanitizerName::new(name, Some(html_namespace));
    let sanitizer = HtmlSanitizer {
        elements: SanitizerFilter::Remove(vec![SanitizerElement {
            name: html_name("aside"),
            attributes: None,
            remove_attributes: Vec::new(),
        }]),
        replace_with_children: vec![html_name("section"), html_name("article")],
        attributes: SanitizerFilter::Remove(vec![
            SanitizerName::new("hidden", None),
            SanitizerName::new("shadowrootmode", None),
        ]),
        processing_instructions: SanitizerFilter::Allow(vec![
            "keep".into(),
            "start".into(),
            "end".into(),
        ]),
        ..HtmlSanitizer::default()
    };
    crate::HtmlParser::with_scripting_enabled(true).parse_fragment_into_live_dom(
        url,
        fragment,
        document,
        HtmlFragmentContext::new(Some(context), html_namespace, "div").with_sanitizer(sanitizer),
        concat!(
            "start<!--discard--><aside><span>discard</span></aside>",
            "<section><article>middle<a hidden href='javascript:0'>link</a>",
            "</article></section>end<?discard data?><?keep data?>",
            "<div><template shadowrootmode='open'><em>template</em></template></div>",
            "<div><?start name=\"patch\">old<?end><template for=patch shadowrootmode=open>new</template></div>",
            "<table><section>before<span>table</span></section><tr><td>cell</td></tr></table>",
        ),
        &mut consumer,
        true,
    );
    assert_eq!(
        host.inner_html(fragment).as_deref(),
        Some(concat!(
            "startmiddle<a>link</a>end<?keep data?><div><template><em>template</em></template></div>",
            "<div>new</div>",
            "before<span>table</span><table><tbody><tr><td>cell</td></tr></tbody></table>",
        ))
    );
    assert!(host.snapshot_shadow_root_bindings().is_empty());
}

#[test]
fn sanitized_foster_parenting_keeps_nodes_in_template_contents() {
    use crate::{SanitizerElement, SanitizerFilter, SanitizerName};

    let namespace = "http://www.w3.org/1999/xhtml";
    let table = SanitizerName::new("table", Some(namespace));
    let cases = [
        (
            HtmlSanitizer::default(),
            "<template>prex<span>fostered</span><table><tbody><tr><td>cell</td></tr></tbody></table>post</template>",
        ),
        (
            HtmlSanitizer {
                replace_with_children: vec![table.clone()],
                ..HtmlSanitizer::default()
            },
            "<template>prex<span>fostered</span><tbody><tr><td>cell</td></tr></tbody>post</template>",
        ),
        (
            HtmlSanitizer {
                elements: SanitizerFilter::Remove(vec![SanitizerElement {
                    name: table,
                    attributes: None,
                    remove_attributes: Vec::new(),
                }]),
                ..HtmlSanitizer::default()
            },
            "<template>prex<span>fostered</span>post</template>",
        ),
    ];

    for (sanitizer, expected) in cases {
        let url = Url::parse("https://example.test/").expect("test url");
        let mut host = DomHost::from_dom(NativeDom::new_html(url.clone()));
        let document = host.document_handle();
        let context = host.create_element("div");
        let fragment = host.create_document_fragment_for_document(document);
        let mut effects = DomMutationEffects::default();
        let mut consumer = TestMutationEffectCollector {
            host: &mut host,
            effects: &mut effects,
            panic_on_mutation: false,
            finish_texts: None,
        };
        crate::HtmlParser::with_scripting_enabled(true).parse_fragment_into_live_dom(
            url,
            fragment,
            document,
            HtmlFragmentContext::new(Some(context), namespace, "div").with_sanitizer(sanitizer),
            "<template>pre<table>x<span>fostered</span><tr><td>cell</td></tr></table>post</template>",
            &mut consumer,
            false,
        );
        assert_eq!(host.inner_html(fragment).as_deref(), Some(expected));
        let template = host.first_child(fragment).expect("template");
        assert_eq!(host.first_child(template), None);
    }
}

#[test]
fn sanitized_fragment_applies_element_actions_during_adoption_agency() {
    use crate::{SanitizerElement, SanitizerFilter, SanitizerName};

    let namespace = "http://www.w3.org/1999/xhtml";
    let bold = SanitizerName::new("b", Some(namespace));
    let cases = [
        (
            HtmlSanitizer {
                elements: SanitizerFilter::Remove(vec![SanitizerElement {
                    name: bold.clone(),
                    attributes: None,
                    remove_attributes: Vec::new(),
                }]),
                ..HtmlSanitizer::default()
            },
            "<p>third</p>",
        ),
        (
            HtmlSanitizer {
                replace_with_children: vec![bold],
                ..HtmlSanitizer::default()
            },
            "first<p>secondthird</p>",
        ),
    ];

    for (sanitizer, expected) in cases {
        let url = Url::parse("https://example.test/").expect("test url");
        let mut host = DomHost::from_dom(NativeDom::new_html(url.clone()));
        let document = host.document_handle();
        let context = host.create_element("div");
        let fragment = host.create_document_fragment_for_document(document);
        let mut effects = DomMutationEffects::default();
        let mut consumer = TestMutationEffectCollector {
            host: &mut host,
            effects: &mut effects,
            panic_on_mutation: false,
            finish_texts: None,
        };
        crate::HtmlParser::with_scripting_enabled(true).parse_fragment_into_live_dom(
            url,
            fragment,
            document,
            HtmlFragmentContext::new(Some(context), namespace, "div").with_sanitizer(sanitizer),
            "<b>first<p>second</b>third",
            &mut consumer,
            false,
        );
        assert_eq!(host.inner_html(fragment).as_deref(), Some(expected));
    }
}

#[test]
fn live_fragment_parser_uses_template_contents_owner_document() {
    let url = Url::parse("https://example.test/").expect("test url");
    let mut dom_host = DomHost::from_dom(NativeDom::new_html(url.clone()));
    let document = dom_host.document_handle();
    let fragment = dom_host.create_document_fragment_for_document(document);
    let context = dom_host.create_parser_element_without_attributes_for_document(
        document,
        "div".to_owned(),
        "http://www.w3.org/1999/xhtml".to_owned(),
        None,
    );
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();

    let signals = {
        let mut collector = TestMutationEffectCollector {
            host: ptr,
            effects: &mut effects,
            panic_on_mutation: false,
            finish_texts: None,
        };
        crate::HtmlParser::with_scripting_enabled(true).parse_fragment_into_live_dom(
            url,
            fragment,
            document,
            HtmlFragmentContext::new(Some(context), "http://www.w3.org/1999/xhtml", "div"),
            "<template><span>inside</span></template>",
            &mut collector,
            false,
        )
    };

    assert!(signals.parser_created_registry_associations.is_empty());
    let template = dom_host
        .elements_by_tag_name(fragment, "template", false)
        .into_iter()
        .next()
        .expect("parsed template");
    let contents = dom_host
        .parser_template_contents_handle(template)
        .expect("template contents");
    let contents_document = dom_host
        .owner_document_handle(contents)
        .expect("template contents owner Document");
    let span = dom_host
        .child_handles(contents)
        .next()
        .expect("template contents child");

    assert_eq!(dom_host.owner_document_handle(template), Some(document));
    assert_ne!(contents_document, document);
    assert_eq!(
        dom_host.owner_document_handle(span),
        Some(contents_document)
    );
}

#[test]
fn parser_stream_element_creation_sink_can_own_token_attributes() {
    let url = Url::parse("https://example.test/").expect("test url");
    let stream = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url);
    let mut dom_host = stream.take_parser_stream_dom_host();
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();
    let mut element_creation = TestElementCreationCollector {
        dom_host: ptr,
        created_handle: None,
        saw_no_token_attributes_before_append: false,
        request_ids_and_intended_parents: Vec::new(),
    };

    {
        let mut mutation_collector = TestMutationEffectCollector {
            host: ptr,
            effects: &mut effects,
            panic_on_mutation: false,
            finish_texts: None,
        };
        let _ = stream.pump_parser_step_with_runtime_dom_consumers(
            "<!doctype html><html><body><x-sync id='owned'></x-sync><p id='default'></p></body></html>",
            &mut mutation_collector,
            &mut element_creation,
        );
    }

    let created = element_creation
        .created_handle
        .expect("element sink should create x-sync");
    assert!(
        element_creation.saw_no_token_attributes_before_append,
        "creation sink should observe the constructor-before-token-attributes slot"
    );
    assert_eq!(
        dom_host.get_attribute(created, "id").as_deref(),
        Some("owned")
    );
    assert!(
        dom_host
            .node(created)
            .is_some_and(|node| node.flags().parser_created())
    );
    stream.restore_parser_stream_dom_host(dom_host);
}

#[test]
fn parser_stream_element_creation_request_reports_intended_parent() {
    let url = Url::parse("https://example.test/").expect("test url");
    let stream = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url);
    let mut dom_host = stream.take_parser_stream_dom_host();
    let document = dom_host.document_handle();
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();
    let mut element_creation = TestElementCreationCollector {
        dom_host: ptr,
        created_handle: None,
        saw_no_token_attributes_before_append: false,
        request_ids_and_intended_parents: Vec::new(),
    };

    {
        let mut mutation_collector = TestMutationEffectCollector {
            host: ptr,
            effects: &mut effects,
            panic_on_mutation: false,
            finish_texts: None,
        };
        let _ = stream.pump_parser_step_with_runtime_dom_consumers(
            "<!doctype html><html><body><svg><g/><x-sync id='inside-svg'></x-sync></svg><x-sync id='after-svg'></x-sync><x-sync id='outer'><x-sync id='inner'></x-sync></x-sync></body></html>",
            &mut mutation_collector,
            &mut element_creation,
        );
    }

    let inside_svg_parent = element_creation
        .request_ids_and_intended_parents
        .iter()
        .find_map(|(id, parent)| (id == "inside-svg").then_some(*parent))
        .expect("inside-svg request should be recorded");
    let after_svg_parent = element_creation
        .request_ids_and_intended_parents
        .iter()
        .find_map(|(id, parent)| (id == "after-svg").then_some(*parent))
        .expect("after-svg request should be recorded");
    let outer_parent = element_creation
        .request_ids_and_intended_parents
        .iter()
        .find_map(|(id, parent)| (id == "outer").then_some(*parent))
        .expect("outer x-sync request should be recorded");
    let inner_parent = element_creation
        .request_ids_and_intended_parents
        .iter()
        .find_map(|(id, parent)| (id == "inner").then_some(*parent))
        .expect("inner x-sync request should be recorded");
    let outer = dom_host
        .element_handle_by_id("outer")
        .expect("outer x-sync should be created");
    let inside_svg = dom_host
        .element_handle_by_id("inside-svg")
        .expect("inside-svg should be created");
    let body = dom_host
        .document_body_handle()
        .expect("parsed document should have a body");

    assert_eq!(
        inside_svg_parent,
        dom_host.parent_node(inside_svg),
        "self-closing foreign elements must not remain as the mirrored parser parent"
    );
    assert_eq!(
        after_svg_parent,
        Some(body),
        "closing an SVG subtree must restore the mirrored HTML parser parent"
    );

    assert_ne!(
        outer_parent,
        Some(document),
        "outer custom element should be created under the current body/html context, not a bare document fallback"
    );
    assert_eq!(
        inner_parent,
        Some(outer),
        "nested custom element lookup should use the open parser parent"
    );
    stream.restore_parser_stream_dom_host(dom_host);
}

#[test]
fn parser_stream_element_creation_sink_uses_live_document_root_handle() {
    let main_url = Url::parse("https://parent.example.test/").expect("test url");
    let child_url = Url::parse("https://parent.example.test/child.html").expect("test url");
    let mut dom_host = DomHost::from_dom(NativeDom::new_html(main_url));
    let child_document = dom_host.create_detached_html_document_with_url(child_url.clone());
    let ptr = &mut dom_host as *mut DomHost;
    let mut effects = DomMutationEffects::default();
    let stream = crate::DocumentStream::new_scripting_enabled_live_document_root_for_testing(
        child_url,
        child_document,
    );
    let mut element_creation = TestElementCreationCollector {
        dom_host: ptr,
        created_handle: None,
        saw_no_token_attributes_before_append: false,
        request_ids_and_intended_parents: Vec::new(),
    };

    {
        let mut mutation_collector = TestMutationEffectCollector {
            host: ptr,
            effects: &mut effects,
            panic_on_mutation: false,
            finish_texts: None,
        };
        let _ = stream.pump_parser_step_with_runtime_dom_consumers(
            "<!doctype html><html><body><x-sync id='child-owned'></x-sync></body></html>",
            &mut mutation_collector,
            &mut element_creation,
        );
    }

    let created = element_creation
        .created_handle
        .expect("element sink should create x-sync in the child document");
    assert_eq!(
        dom_host.owner_document_handle(created),
        Some(child_document),
        "parser element creation request should carry the live document root, not the main document"
    );
    assert_eq!(
        dom_host.get_attribute(created, "id").as_deref(),
        Some("child-owned")
    );
}

#[test]
fn parser_stream_owned_bootstrap_builds_dom_without_mutation_owner() {
    let url = Url::parse("https://example.test/").expect("test url");
    let stream = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url);

    stream.feed(
        "<!doctype html><html><body><div id='a'></div><script src='/app.js'></script></body></html>",
    );
    let document = stream.snapshot_parser_stream_document();

    assert!(
        document
            .elements_by_tag_name(document.document_node_id(), "div", false)
            .into_iter()
            .any(|handle| document
                .node(handle)
                .and_then(Node::as_element)
                .and_then(|element| element.attribute("id"))
                == Some("a")),
        "bootstrap-owned parser mutations should build the owned DOM synchronously"
    );
}

#[test]
fn parser_stream_does_not_prefetch_whitespace_type_async_script() {
    let html = "<!doctype html><html><head><script async src=\"/data.js\" type=\"   \"></script></head><body></body></html>";
    let url = Url::parse("https://example.test/").expect("test url");
    let live = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url);
    for chunk in html_chunks(html) {
        live.feed(chunk);
    }

    let async_candidates = live.drain_discovered_async_prefetch_candidates();
    assert!(
        async_candidates.is_empty(),
        "whitespace-only script type is a data block, not an async classic candidate"
    );
}

#[test]
fn live_parser_fragment_token_transfer_preserves_registered_attributes_and_skips_foreign_names() {
    let url = Url::parse("https://example.test/").unwrap();
    let stream = crate::DocumentStream::new_scripting_enabled_parser_stream_for_testing(url);
    let mut host = stream.take_parser_stream_dom_host();
    let mut effects = DomMutationEffects::default();
    let mut collector = TestMutationEffectCollector {
        host: &mut host,
        effects: &mut effects,
        panic_on_mutation: false,
        finish_texts: None,
    };
    stream.note_defined_autonomous_custom_element("x-test");
    let result = stream.pump_parser_step_with_runtime_dom_consumer_without_element_creation(
        concat!(
            "<!doctype html><body><span title='ordinary'></span>",
            "<svg><x-test id='svg'/></svg>",
            "<x-test id='html' title='one &amp; two' data-extra='3'></x-test>"
        ),
        &mut collector,
    );
    let crate::ParserPumpStep::Yield(crate::ParserYield::CustomElementConstruction(handoff)) =
        result.result
    else {
        panic!("missing registered HTML element");
    };
    assert_eq!(handoff.local_name, "x-test");
    assert_eq!(handoff.namespace, "http://www.w3.org/1999/xhtml");
    let pairs = |attr: &NativeAttribute| (attr.name(), attr.value().to_owned());
    let saved = handoff.attributes.iter().map(pairs).collect::<Vec<_>>();
    assert_eq!(
        saved,
        [
            ("id".to_owned(), "html".to_owned()),
            ("title".to_owned(), "one & two".to_owned()),
            ("data-extra".to_owned(), "3".to_owned()),
        ]
    );
    let dom = host
        .node(handoff.placeholder)
        .and_then(Node::as_element)
        .unwrap();
    assert_eq!(
        dom.attributes().iter().map(pairs).collect::<Vec<_>>(),
        saved
    );
}
