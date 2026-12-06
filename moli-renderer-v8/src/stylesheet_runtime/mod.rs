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
pub(super) use import_graph::{ConnectedStyleImportReadiness, connected_style_import_readiness};
pub(crate) use import_graph::{
    fetch_complete_stylesheet_import_graph, fetch_complete_stylesheet_import_graph_from_root,
    stylesheet_import_options,
};
pub(super) use import_graph_projection::fetch_observed_stylesheet_import_graph;
pub(crate) use import_graph_projection::live_stylesheet_import_responses;
pub(super) use link_state::{LinkStyleSettlement, LinkStyleState, StylesheetCompletionState};
pub(crate) use linked_import_graph::LinkedStylesheetImportGraphCompletion;
pub(super) use linked_import_graph::{
    LinkedStylesheetImportGraphAdmission, LinkedStylesheetImportGraphs,
};
pub(crate) use load::StylesheetLinkClientTerminal;
pub(super) use load::{
    ConnectedLinkReadinessFetchOptions, ConnectedLoadOperation, ConnectedLoadParameters,
    InlineStyleImportSource, QueuedConnectedStyleLoad, ReadyConnectedStyleLoadOperation,
    StylesheetLinkClient,
};
pub(crate) use load::{ConnectedStyleEventElementKind, ReadyConnectedStyleLoad};
pub(crate) use load::{ConnectedStyleLoadEventAdmission, ConnectedStyleLoadEventPlan};
pub(crate) use load::{NativeModulepreloadLinkFetchOutcome, PendingNativeModulepreloadLinkEvent};
pub(super) use owner_state::{StylesheetOwnerCspDisposition, StylesheetOwnerRuntimeStates};
pub(crate) use source_install::{InstallLinkedStylesheet, PreparedLinkedStylesheetResource};

impl DocumentRuntime {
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
    element.is_html_element("style")
        && element
            .attribute("type")
            .is_some_and(|value| value.eq_ignore_ascii_case("module"))
}

pub(super) fn is_inline_style_element(element: &crate::dom::native::Element) -> bool {
    element.is_inline_style_element()
}
