use super::{DomHandle, DomHost, Element};

pub struct LabelAssociation {
    /// The control used for activation, live label lists and accessible names.
    pub control: DomHandle,
    /// An explicit for attribute reflects the host in the label's own tree.
    pub reflected: DomHandle,
}

impl DomHost {
    pub fn label_association(
        &self,
        label: DomHandle,
        is_labelable: impl Fn(DomHandle, &Element) -> bool,
    ) -> Option<LabelAssociation> {
        let element = self
            .element(label)
            .filter(|element| element.is_html_label())?;
        let resolve = |candidate| {
            let control = self.resolve_reference_target_chain(candidate)?;
            is_labelable(control, self.element(control)?).then_some(control)
        };
        if let Some(id) = element.attribute("for") {
            // An empty or unmatched for attribute suppresses implicit association.
            if id.is_empty() {
                return None;
            }
            let root = self.root_node_handle(label)?;
            let reflected = self.element_handle_by_id_in_subtree(root, id)?;
            return Some(LabelAssociation {
                control: resolve(reflected)?,
                reflected,
            });
        }

        // A shadow host contributes its reference target as a single candidate.
        let mut pending = self.child_ids_reversed(label).collect::<Vec<_>>();
        while let Some(candidate) = pending.pop() {
            if let Some(control) = resolve(candidate) {
                return Some(LabelAssociation {
                    control,
                    reflected: control,
                });
            }
            if self.shadow_root_handle(candidate).is_none() {
                pending.extend(self.child_ids_reversed(candidate));
            }
        }
        None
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
        let Some(root) = self.shadow_including_root_handle(control) else {
            return Vec::new();
        };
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
