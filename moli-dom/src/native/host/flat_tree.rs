use super::*;
use crate::native::{DialogOpening, DialogOpeningChange};

#[cfg(test)]
mod tests;

impl DomHost {
    /// Parent in the distributed tree used for rendering and click targeting.
    /// Shadow roots are transparent; assigned light children belong to slots.
    pub fn flat_tree_parent(&self, node: DomHandle) -> Option<DomHandle> {
        let parent = self.composed_parent(node)?;
        Some(self.shadow_root_host(parent).unwrap_or(parent))
    }

    /// A focused node and its flat-tree element ancestors through the first
    /// top-layer element, inclusive.
    pub fn focus_within_ancestors(
        &self,
        focused: Option<DomHandle>,
    ) -> impl Iterator<Item = DomHandle> {
        std::iter::successors(focused, |&node| {
            if self.is_in_top_layer(node) {
                return None;
            }
            self.flat_tree_parent(node)
        })
        .filter(|&handle| self.element(handle).is_some())
    }

    pub fn is_in_top_layer(&self, handle: DomHandle) -> bool {
        self.element(handle)
            .is_some_and(|element| element.dialog_modal() || element.popover_open())
            && self.is_connected(handle)
    }

    /// Includes the ShadowRoot as a transparent link. Unassigned light nodes
    /// and replaced slot fallback have no parent in the composed tree.
    pub fn composed_parent(&self, node: DomHandle) -> Option<DomHandle> {
        if let Some(host) = self.shadow_root_host(node) {
            return Some(host);
        }
        if let Some(slot) = self.assigned_slot_for_node(node) {
            return Some(slot);
        }
        let parent = self.parent_node(node)?;
        if self.shadow_root_handle(parent).is_some()
            || (self.is_html_element_named(parent, "slot")
                && self.containing_shadow_root(parent).is_some()
                && !self
                    .assigned_nodes_for_slot_with_options(parent, false)
                    .is_empty())
        {
            return None;
        }
        Some(parent)
    }

    pub fn active_modal_dialog_for_document(&self, document: DomHandle) -> Option<DomHandle> {
        self.node(document)?
            .as_document()?
            .top_layer()
            .iter()
            .rev()
            .copied()
            .find(|handle| {
                self.is_connected(*handle)
                    && self.owner_document_handle(*handle) == Some(document)
                    && self.element(*handle).is_some_and(|element| {
                        element.is_html_element("dialog") && element.dialog_modal()
                    })
            })
    }

    pub fn last_open_dialog(&self, document: DomHandle) -> Option<DomHandle> {
        self.node(document)?.as_document()?.last_open_dialog()
    }

    pub fn dialog_opening(&self, document: DomHandle, dialog: DomHandle) -> Option<u64> {
        self.node(document)?.as_document()?.dialog_opening(dialog)
    }

    pub fn dialog_openings(&self, document: DomHandle) -> impl Iterator<Item = DialogOpening> + '_ {
        self.node(document)
            .and_then(Node::as_document)
            .into_iter()
            .flat_map(|node| node.open_dialogs())
            .map(move |&(dialog, generation)| DialogOpening {
                document,
                dialog,
                generation,
            })
    }

    pub fn record_dialog_opening_changes(&mut self) {
        self.dom.dialog_opening_changes.get_or_insert_with(Vec::new);
    }

    pub fn take_dialog_opening_changes(&mut self) -> Vec<DialogOpeningChange> {
        self.dom
            .dialog_opening_changes
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    pub fn replace_dialog_pointerdown_target(
        &mut self,
        document: DomHandle,
        target: Option<DomHandle>,
    ) -> Option<DomHandle> {
        self.node_mut(document)?
            .data_mut()
            .as_document_mut()?
            .replace_dialog_pointerdown_target(target)
    }

    /// The select's display button must be its first element child in the
    /// DOM, before slot assignment.
    pub fn select_display_button(&self, select: DomHandle) -> Option<DomHandle> {
        self.node(select)
            .filter(|node| node.is_html_element_named("select"))?
            .first_element_child(self.dom())
            .filter(|&child| self.is_html_element_named(child, "button"))
    }

    fn is_inert_root(&self, id: DomHandle) -> bool {
        let Some(element) = self.element(id) else {
            return false;
        };
        if element.namespace() == "http://www.w3.org/1999/xhtml" && element.has_attribute("inert") {
            return true;
        }
        element.is_html_button()
            && self
                .parent_node(id)
                .and_then(|parent| self.select_display_button(parent))
                == Some(id)
    }

    pub fn is_inert_in_document(&self, node: DomHandle) -> bool {
        let modal = self
            .owner_document_handle(node)
            .and_then(|document| self.active_modal_dialog_for_document(document));
        let mut current = Some(node);
        while let Some(id) = current {
            if self.is_inert_root(id) {
                return true;
            }
            if Some(id) == modal {
                return false;
            }
            current = self.composed_parent(id);
        }
        modal.is_some()
    }
}
