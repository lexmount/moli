use super::{DomHandle, DomHost, Element};
use crate::native::NodeRef;

pub struct LabelAssociation {
    /// The control used for activation, live label lists and accessible names.
    pub control: DomHandle,
    /// The JS binding reflects the candidate in the label's own tree.
    pub reflected: DomHandle,
}

impl DomHost {
    // A Document and a ShadowRoot provide ID lookup, even when the
    // document is inactive or the shadow host is disconnected. An
    // ordinary detached subtree or DocumentFragment has no such scope.
    fn label_tree_scope(&self, node: DomHandle) -> Option<DomHandle> {
        let current = self.node(node)?;
        if current.flags().in_document_tree() {
            return current.owner_document();
        }
        let root = self.root_node_handle(node)?;
        (self.is_shadow_root(root) || self.node(root)?.is_document()).then_some(root)
    }

    pub fn label_association(
        &self,
        label: DomHandle,
        is_labelable: impl Fn(DomHandle, &Element) -> bool,
    ) -> Option<LabelAssociation> {
        let label_node = self.dom.node_ref(label)?;
        let element = label_node
            .value()
            .as_element()
            .filter(|element| element.is_html_label())?;
        let resolve = |candidate: NodeRef<'_>| {
            let reflected = candidate.id();
            let element = candidate.value().as_element()?;
            let control = self.resolve_reference_target_chain(reflected)?;
            let target = if control == reflected {
                element
            } else {
                self.element(control)?
            };
            is_labelable(control, target).then_some(LabelAssociation { control, reflected })
        };
        if let Some(id) = element.attribute("for") {
            // An empty or unmatched for attribute suppresses implicit association.
            if id.is_empty() {
                return None;
            }
            let root = self.label_tree_scope(label)?;
            let reflected = self.element_handle_by_id_in_tree_scope(root, id)?;
            return resolve(self.dom.node_ref(reflected)?);
        }

        // Implicit association searches light DOM descendants even in a
        // detached label. Never expose a host's shadow target to script.
        label_node.descendants().find_map(resolve)
    }

    pub fn labels_for_control(
        &self,
        control: DomHandle,
        is_labelable: impl Fn(DomHandle, &Element) -> bool,
    ) -> Vec<DomHandle> {
        if !self
            .element(control)
            .is_some_and(|element| is_labelable(control, element))
        {
            return Vec::new();
        }
        // A live labels list searches the control's current tree scope.
        // A detached implicit label can still activate a child, while
        // the child has no tree scope in which to find that label.
        let Some(mut root) = self.label_tree_scope(control) else {
            return Vec::new();
        };
        while let Some(host) = self.shadow_root_host(root) {
            if self.resolve_reference_target_chain(host) != Some(control) {
                break;
            }
            let Some(outer) = self.label_tree_scope(host) else {
                return Vec::new();
            };
            root = outer;
        }
        let mut labels =
            self.html_elements_by_local_name_in_shadow_including_subtree(root, "label");
        labels.retain(|&label| {
            self.label_association(label, &is_labelable)
                .is_some_and(|association| association.control == control)
        });
        // The tag index has no tree-order guarantee. Sort only matches.
        labels.sort_unstable_by(|&a, &b| self.compare_handles_in_shadow_including_tree_order(a, b));
        labels
    }
}
