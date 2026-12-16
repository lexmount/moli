//! Stylesheet processing and connected-load runtime owned by `DocumentRuntime`.
//!
//! This module is a child of `document_runtime` so it can use the runtime's
//! private owner façade without widening DOM, V8, or StyleEngine internals.

use super::*;
use crate::modulepreload::{
    ModulepreloadAsState, modulepreload_as_state, modulepreload_fetch_candidate,
};

mod attributes;
mod blocking;
mod blocking_import_graph;
mod client_index;
mod completion;
mod connected;
mod import_graph;
mod import_graph_projection;
mod link_state;
mod linked_import_graph;
mod load;
mod owner_state;
mod publication;
mod settlement;
mod source_install;
#[cfg(test)]
mod test_driver;

pub(crate) use attributes::attribute_reprocesses_connected_stylesheet;
pub(crate) use blocking::OwnerlessStylesheetAdmissionError;
pub(super) use client_index::StylesheetLinkClientIndex;
pub(crate) use completion::{
    ConnectedLoadCompletion, LiveStylesheetImportLoadCompletion,
    StylesheetImportCompletionAuthority,
};
pub(crate) use connected::ConnectedStyleLoadPrimeResult;
pub(super) use connected::ConnectedStyleRequestSource;
pub(super) use import_graph::ConnectedStyleImportReadiness;
pub(crate) use import_graph::{fetch_complete_stylesheet_import_graph, stylesheet_import_options};
pub(super) use import_graph_projection::fetch_observed_stylesheet_import_graph;
pub(crate) use import_graph_projection::live_stylesheet_import_responses;
pub(super) use link_state::{LinkStyleSettlement, LinkStyleState, StylesheetCompletionState};
pub(crate) use linked_import_graph::LinkedStylesheetImportGraphCompletion;
pub(super) use linked_import_graph::{
    LinkedStylesheetImportGraphAdmission, LinkedStylesheetImportGraphs,
};
pub(crate) use load::ConnectedLoadOperation;
pub(super) use load::{
    ConnectedLinkReadinessFetchOptions, ConnectedLoadParameters, InlineStyleImportSource,
    QueuedConnectedStyleLoad, ReadyConnectedStyleLoadOperation,
};
pub(crate) use load::{ConnectedStyleEventElementKind, ReadyConnectedStyleLoad};
pub(crate) use load::{ConnectedStyleLoadEventAdmission, ConnectedStyleLoadEventPlan};
pub(crate) use load::{NativeModulepreloadLinkFetchOutcome, PendingNativeModulepreloadLinkEvent};
pub(crate) use load::{StylesheetLinkClient, StylesheetLinkClientTerminal};
pub(super) use owner_state::{StylesheetOwnerCspDisposition, StylesheetOwnerRuntimeStates};
pub(crate) use source_install::{InstallLinkedStylesheet, PreparedLinkedStylesheetResource};

impl DocumentRuntime {
    pub(super) fn begin_style_module_registration(&mut self, owner: DomHandle) -> bool {
        self.dom_host.is_connected(owner)
            && self
                .dom_host
                .node_mut(owner)
                .and_then(|node| node.data_mut().as_element_mut())
                .is_some_and(|element| element.begin_style_module_registration())
    }

    pub(crate) fn process_declarative_css_module(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        owner: DomHandle,
    ) {
        use crate::native_bridge::OwnerDispatchScope;

        if !self.begin_style_module_registration(owner)
            || self.stylesheet_owner_is_csp_blocked(owner)
        {
            return;
        }
        let Some(specifier) = self
            .dom_host
            .get_attribute(owner, "specifier")
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let Some(document) = self.dom_host.owner_document_handle(owner) else {
            return;
        };
        // The source and its object URL belong to the style's document, even
        // when a script in another Window performs the insertion.
        let Some(context) =
            native_bridge::node_owner_document_relevant_context(scope, host_ptr, owner)
        else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        // SAFETY: the parser or mutation callback keeps this host alive.
        let host = unsafe { &mut *host_ptr };
        let Some(dispatch) = host.owner_dispatch_scope_for_node(owner) else {
            return;
        };
        let Some(storage) = host.storage_context_for_dispatch_scope(dispatch) else {
            return;
        };
        let css = self.dom_host.dom().child_text_content(owner);
        let Some(blob) =
            crate::blob::build_blob_object(scope, css.as_bytes().to_vec(), "text/css".into())
        else {
            return;
        };
        let key = storage.storage_key().clone();
        let Some(url) = crate::blob::create_object_url_for_object(scope, blob, key.clone()) else {
            return;
        };
        let base = host.document_base_url_for_handle(document);
        let registered = match dispatch {
            OwnerDispatchScope::Top => self
                .script_lifecycle
                .scripts_mut()
                .register_inline_module(&specifier, &url, &base),
            OwnerDispatchScope::Child(child) => host
                .current_child_document_import_map_mut(child, document)
                .is_some_and(|map| map.register_inline_module(&specifier, &url, &base)),
            OwnerDispatchScope::LightweightPopup(_) => false,
        };
        if !registered {
            crate::blob::revoke_object_url(scope, &url, key);
            return;
        }
        // Declarative shadow roots can adopt the sheet synchronously. A later
        // static or dynamic import must expose that very same CSSStyleSheet.
        native_bridge::element::css_module_sheet_for_url(scope, &url, &url, Some(&css));
    }

    pub(crate) fn apply_default_style_pragma(
        &mut self,
        host: &mut PageScriptHost,
        meta: DomHandle,
    ) {
        let Some(document) = self.dom_host.owner_document_handle(meta) else {
            return;
        };
        if self.dom_host.root_node_handle(meta) != Some(document) {
            return;
        }
        let Some(element) = self.dom_host.node(meta).and_then(Node::as_element) else {
            return;
        };
        if !element.is_html_element("meta")
            || !element
                .attribute("http-equiv")
                .is_some_and(|value| value.eq_ignore_ascii_case("default-style"))
        {
            return;
        }
        let Some(name) = element.attribute("content").filter(|name| !name.is_empty()) else {
            return;
        };
        let name = name.to_owned();
        if self
            .dom_host
            .set_document_preferred_stylesheet_set_name(document, &name)
        {
            host.note_preferred_stylesheet_set_change(document);
        }
    }

    pub(crate) fn apply_parser_default_style_pragmas(
        &mut self,
        host: &mut PageScriptHost,
        effects: &crate::dom::native::DomMutationEffects,
    ) {
        let metas = effects
            .tree()
            .connected_roots()
            .iter()
            .flat_map(|&root| self.dom_host.shadow_including_subtree(root))
            .filter(|&handle| self.dom_host.is_html_element_named(handle, "meta"))
            .collect::<Vec<_>>();
        for meta in metas {
            self.apply_default_style_pragma(host, meta);
        }
    }
}

pub(super) fn is_declarative_css_module_style_element(
    element: &crate::dom::native::Element,
) -> bool {
    element.is_declarative_css_module()
}

pub(super) fn is_inline_style_element(element: &crate::dom::native::Element) -> bool {
    element.is_inline_style_element()
}
