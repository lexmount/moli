use std::collections::HashMap;

use percent_encoding::percent_decode_str;
use url::Position;

use super::PageScriptHost;
use crate::{
    document_runtime::DomHandle,
    dom::native::{
        DocumentReadyState, DomHost, DomMutationEffects, DomStylesheetOwnerChangeKind, Node,
    },
    mutation_coordinator::DomMutationSource,
    stylesheet_blocking::link_rel_includes_token,
};

#[derive(Default)]
pub(super) struct ExpectLinkState {
    blockers: HashMap<DomHandle, DomHandle>,
    open_elements: HashMap<DomHandle, Vec<DomHandle>>,
}

impl PageScriptHost {
    pub(crate) fn note_expect_link_mutation(
        &mut self,
        dom_host: &DomHost,
        effects: &DomMutationEffects,
        source: DomMutationSource,
    ) {
        // The DOM uses the same element candidates for any HTML link, including
        // ones that currently have no rel or do not load an external resource.
        for change in effects.stylesheet_owners().changes() {
            let link = change.owner();
            let process = match change.kind() {
                DomStylesheetOwnerChangeKind::Registered
                | DomStylesheetOwnerChangeKind::Unregistered
                | DomStylesheetOwnerChangeKind::OwnerDocumentChanged
                | DomStylesheetOwnerChangeKind::TreeConnectionChanged { .. } => true,
                DomStylesheetOwnerChangeKind::Attribute {
                    namespace,
                    local_name,
                } => {
                    namespace.is_none()
                        && matches!(local_name.as_str(), "rel" | "href" | "media" | "blocking")
                }
                _ => false,
            };
            if process && dom_host.is_html_element_named(link, "link") {
                self.process_expect_link(dom_host, link);
            }
        }

        // Parser insertion runs before the node is on the open-element stack.
        // Reprocess at the completed token instead, before invoking callbacks.
        if source == DomMutationSource::JsDomApi
            && !self.expect_links.blockers.is_empty()
            && (!effects.style().child_list_mutations().is_empty()
                || effects.style().attribute_mutations().iter().any(|change| {
                    change.namespace().is_none()
                        && matches!(change.local_name(), "id" | "name" | "href")
                }))
        {
            self.reprocess_pending_expect_links(None);
        }
    }

    pub(crate) fn update_html_parser_open_elements(
        &mut self,
        document: DomHandle,
        elements: &mut dyn Iterator<Item = DomHandle>,
    ) {
        let has_blocker = self
            .expect_links
            .blockers
            .values()
            .any(|&owner| owner == document);
        if has_blocker
            || self
                .dom_host()
                .dom()
                .document_allows_adding_render_blocking_elements(document)
        {
            let open_elements = self.expect_links.open_elements.entry(document).or_default();
            open_elements.clear();
            open_elements.extend(elements);
        } else {
            self.expect_links.open_elements.remove(&document);
        }
        if has_blocker {
            self.reprocess_pending_expect_links(Some(document));
        }
    }

    pub(crate) fn reprocess_pending_expect_links(&mut self, document: Option<DomHandle>) {
        if self.expect_links.blockers.is_empty() {
            return;
        }
        let mut blockers = std::mem::take(&mut self.expect_links.blockers);
        blockers.retain(|&link, &mut owner| {
            document.is_some_and(|document| document != owner)
                || self.expect_link_is_waiting(self.dom_host(), link, owner)
        });
        self.expect_links.blockers = blockers;
    }

    pub(crate) fn clear_document_expect_links(&mut self, document: DomHandle) {
        self.expect_links
            .blockers
            .retain(|_, owner| *owner != document);
        self.expect_links.open_elements.remove(&document);
    }

    pub(super) fn document_has_expect_link_blocker(&self, document: DomHandle) -> bool {
        self.expect_links
            .blockers
            .values()
            .any(|&owner| owner == document)
            && self.dom_host().document_ready_state_for_handle(document)
                == Some(DocumentReadyState::Loading)
    }

    fn process_expect_link(&mut self, dom_host: &DomHost, link: DomHandle) {
        let pending_document = dom_host.owner_document_handle(link).filter(|&document| {
            (self.expect_links.blockers.get(&link) == Some(&document)
                || dom_host
                    .dom()
                    .document_allows_adding_render_blocking_elements(document))
                && self.expect_link_is_waiting(dom_host, link, document)
        });
        if let Some(document) = pending_document {
            self.expect_links.blockers.insert(link, document);
        } else {
            self.expect_links.blockers.remove(&link);
        }
    }

    fn expect_link_is_waiting(
        &self,
        dom_host: &DomHost,
        link: DomHandle,
        document: DomHandle,
    ) -> bool {
        let Some(document_data) = dom_host.node(document).and_then(Node::as_document) else {
            return false;
        };
        if document_data.ready_state() != DocumentReadyState::Loading
            || !dom_host.is_connected(link)
            || dom_host.owner_document_handle(link) != Some(document)
            || !self.document_has_browsing_context(document)
        {
            return false;
        }
        let Some(element) = dom_host.node(link).and_then(Node::as_element) else {
            return false;
        };
        if !element.is_html_element("link")
            || !element
                .attribute_ns("", "rel")
                .is_some_and(|rel| link_rel_includes_token(rel, "expect"))
            || !element
                .attribute_ns("", "blocking")
                .is_some_and(|blocking| link_rel_includes_token(blocking, "render"))
        {
            return false;
        }
        let Some(url) = element
            .attribute_ns("", "href")
            .map(str::trim_ascii)
            .filter(|href| !href.is_empty())
            .and_then(|href| document_data.base_url().join(href).ok())
        else {
            return false;
        };
        if url[..Position::AfterQuery] != document_data.url()[..Position::AfterQuery]
            || element.attribute_ns("", "media").is_some_and(|media| {
                !media.trim().is_empty() && !self.media_query_matches_for_document(document, media)
            })
        {
            return false;
        }
        let target = url.fragment().and_then(|fragment| {
            dom_host
                .find_document_anchor(document, fragment)
                .or_else(|| {
                    let decoded = percent_decode_str(fragment).decode_utf8_lossy();
                    dom_host.find_document_anchor(document, &decoded)
                })
        });
        target.is_none_or(|target| {
            self.expect_links
                .open_elements
                .get(&document)
                .is_some_and(|elements| elements.contains(&target))
        })
    }
}
