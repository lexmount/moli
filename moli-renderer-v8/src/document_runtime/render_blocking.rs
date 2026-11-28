use std::time::{Duration, Instant};

use super::{DocumentRuntime, DomHandle};

// HTML permits rendering to resume after an implementation-defined interval.
const RENDER_BLOCKING_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub(super) struct RenderBlockingElement {
    document: DomHandle,
    implicit: bool,
}

impl DocumentRuntime {
    pub(crate) fn element_can_block_rendering(&self, element: DomHandle) -> bool {
        self.dom_host.is_connected(element)
            && self
                .dom_host
                .owner_document_handle(element)
                .is_some_and(|document| {
                    self.dom_host
                        .dom()
                        .document_allows_adding_render_blocking_elements(document)
                })
    }

    pub(crate) fn block_rendering_on(&mut self, element: DomHandle, implicit: bool) {
        if self.dom_host.is_connected(element)
            && let Some(document) = self.dom_host.owner_document_handle(element)
        {
            // Resource preparation has already captured eligibility. The body
            // may be present by the time a prepared load is admitted.
            self.render_blocking_elements
                .insert(element, RenderBlockingElement { document, implicit });
        }
    }

    pub(crate) fn unblock_rendering_on(&mut self, element: DomHandle) {
        self.render_blocking_elements.remove(&element);
    }

    pub(crate) fn clear_document_render_blockers(&mut self, document: DomHandle) {
        self.render_blocking_elements
            .retain(|_, blocker| blocker.document != document);
    }

    pub(crate) fn block_rendering_on_stylesheet(&mut self, owner: DomHandle) {
        let implicit = self.dom_host.node(owner).is_some_and(|node| {
            node.as_element().is_some_and(|element| {
                if element.is_html_element("link") {
                    element.link_created_by_parser()
                } else {
                    node.flags().parser_created()
                }
            })
        });
        self.block_rendering_on(owner, implicit);
    }

    pub(super) fn remove_disconnected_render_blockers(&mut self, root: DomHandle) {
        self.render_blocking_elements.retain(|&element, _| {
            !self
                .dom_host
                .dom()
                .is_host_including_inclusive_ancestor(root, element)
        });
    }

    pub(super) fn remove_explicit_render_blocker_if_token_removed(&mut self, element: DomHandle) {
        if self
            .render_blocking_elements
            .get(&element)
            .is_some_and(|blocker| !blocker.implicit)
            && !self.element_explicitly_blocks_rendering(element)
        {
            self.unblock_rendering_on(element);
        }
    }

    fn element_explicitly_blocks_rendering(&self, element: DomHandle) -> bool {
        self.dom_host
            .node(element)
            .and_then(|node| node.as_element())
            .and_then(|element| element.attribute_ns("", "blocking"))
            .is_some_and(|tokens| {
                tokens
                    .split_ascii_whitespace()
                    .any(|token| token.eq_ignore_ascii_case("render"))
            })
    }

    pub(crate) fn main_document_render_blocking_start(&self) -> Instant {
        self.timing.started_at()
    }

    pub(crate) fn document_has_active_render_blockers(
        &self,
        document: DomHandle,
        started_at: Instant,
    ) -> bool {
        if self.render_blocking_elements.is_empty()
            || started_at.elapsed() >= RENDER_BLOCKING_TIMEOUT
        {
            return false;
        }
        let waiting_for_body = self
            .dom_host
            .dom()
            .document_allows_adding_render_blocking_elements(document);
        self.render_blocking_elements
            .iter()
            .any(|(&element, blocker)| {
                blocker.document == document
                && self.dom_host.is_connected(element)
                && self.dom_host.owner_document_handle(element) == Some(document)
                // Implicit parser blockers govern the rendered body. Early
                // updates with no body establish the initial viewport and
                // page reveal timing. An explicit token gates those updates too.
                && (!blocker.implicit
                    || !waiting_for_body
                    || self.element_explicitly_blocks_rendering(element))
            })
    }
}
