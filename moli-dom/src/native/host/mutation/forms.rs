//! Capture the affected declarative forms while the control's tree and owner
//! are still available. Registration and schema construction belong to WebMCP.
use super::*;
use thin_vec::ThinVec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DomToolFormChange {
    pub document: DomHandle,
    pub form: DomHandle,
    /// Retire the old registration even if a later change restores this form.
    pub removed: bool,
}

type Changes = ThinVec<DomToolFormChange>;

impl DomHost {
    fn mark_tool_form(&self, changes: &mut Changes, form: DomHandle) {
        if self.is_connected_declarative_tool_form(form)
            && let Some(document) = self.owner_document_handle(form)
        {
            let change = DomToolFormChange {
                document,
                form,
                removed: false,
            };
            // Contiguous controls usually share an owner. The registration
            // task deduplicates across independent changes and batches.
            if changes.last() != Some(&change) {
                changes.push(change);
            }
        }
    }

    fn mark_control_owner(&self, changes: &mut Changes, control: DomHandle) {
        if let Some(form) = self.form_control_owner(control) {
            self.mark_tool_form(changes, form);
        }
    }

    fn mark_label_control(&self, changes: &mut Changes, label: DomHandle) {
        let Some(element) = self.element(label).filter(|e| e.is_html_label()) else {
            return;
        };
        if element.has_attribute("for") {
            if let Some(association) =
                self.label_association(label, |_, e| e.is_builtin_labelable())
            {
                self.mark_control_owner(changes, association.control);
            }
            return;
        }
        // An insertion or removal can change the first labelable descendant.
        // Both candidates are present just after insertion or before removal.
        for child in self.dom.light_subtree_handles(label, false) {
            if let Some(control) = self.resolve_reference_target_chain(child)
                && self
                    .element(control)
                    .is_some_and(Element::is_builtin_labelable)
            {
                self.mark_control_owner(changes, control);
            }
        }
    }

    // A duplicate ID can hide or reveal a form or a label's control. Restrict
    // invalidation to potential targets of this ID in the same tree scope.
    fn mark_id_targets(&self, changes: &mut Changes, handle: DomHandle, id: &str) {
        let Some(root) = self.root_node_handle(handle) else {
            return;
        };
        self.visit_id_candidates_in_tree_scope(root, id, |candidate| {
            if let Some(target) = self.resolve_reference_target_chain(candidate) {
                self.mark_tool_form(changes, target);
                self.mark_control_owner(changes, target);
            }
        });
    }

    fn mark_fieldset_controls(&self, changes: &mut Changes, fieldset: DomHandle) {
        for handle in self.dom.light_subtree_handles(fieldset, false) {
            self.mark_control_owner(changes, handle);
        }
    }

    pub(super) fn tool_form_attribute_change(
        &mut self,
        handle: DomHandle,
        name: &str,
        changes: &mut Changes,
    ) {
        if matches!(name, "toolname" | "tooldescription")
            && self.refresh_tool_form_candidate(handle)
            && self.is_connected(handle)
            && let Some(document) = self.owner_document_handle(handle)
        {
            changes.push(DomToolFormChange {
                document,
                form: handle,
                removed: true,
            });
            return;
        }
        if self.declarative_tool_forms.is_empty() || !self.is_connected(handle) {
            return;
        }
        match name {
            "toolname" | "tooldescription" | "tooltitle" | "toolautosubmit" => {
                self.mark_tool_form(changes, handle);
            }
            "for" => self.mark_label_control(changes, handle),
            "id" => {
                if let Some(id) = self.element(handle).and_then(Element::id) {
                    self.mark_id_targets(changes, handle, id);
                }
            }
            "disabled" | "toolparamdescription"
                if self.is_html_element_named(handle, "fieldset") =>
            {
                self.mark_fieldset_controls(changes, handle);
            }
            "name"
            | "type"
            | "form"
            | "disabled"
            | "readonly"
            | "required"
            | "min"
            | "max"
            | "step"
            | "pattern"
            | "multiple"
            | "value"
            | "toolparamdescription"
            | "aria-description" => {
                self.mark_control_owner(changes, handle);
                if name == "type" || self.is_html_element_named(handle, "option") {
                    self.tool_form_text_change(handle, changes);
                }
            }
            _ => {}
        }
    }

    pub(super) fn tool_form_text_change(&self, target: DomHandle, changes: &mut Changes) {
        if self.declarative_tool_forms.is_empty() || !self.is_connected(target) {
            return;
        }
        let mut ancestor = Some(target);
        while let Some(handle) = ancestor {
            if let Some(element) = self.element(handle) {
                if element.is_html_label() {
                    self.mark_label_control(changes, handle);
                } else if element.is_html_select() {
                    self.mark_control_owner(changes, handle);
                }
            }
            ancestor = self.parent_node(handle);
        }
    }

    pub(super) fn tool_form_tree_change(
        &self,
        parent: DomHandle,
        roots: &[DomHandle],
        removing: bool,
        changes: &mut Changes,
    ) {
        if self.declarative_tool_forms.is_empty() || !self.is_connected(parent) {
            return;
        }
        if self.is_html_element_named(parent, "form") {
            self.mark_tool_form(changes, parent);
        }
        self.tool_form_text_change(parent, changes);
        if self.is_html_element_named(parent, "fieldset")
            && roots
                .iter()
                .any(|&root| self.is_html_element_named(root, "legend"))
        {
            self.mark_fieldset_controls(changes, parent);
        }
        for &root in roots {
            for handle in self.shadow_including_subtree(root) {
                let Some(element) = self.element(handle) else {
                    continue;
                };
                if element.is_html_form()
                    && self.declarative_tool_forms.contains(&handle)
                    && let Some(document) = self.owner_document_handle(handle)
                {
                    changes.push(DomToolFormChange {
                        document,
                        form: handle,
                        removed: removing,
                    });
                } else if is_builtin_reassociateable_form_associated_element(element) {
                    self.mark_control_owner(changes, handle);
                } else if element.is_html_label() {
                    self.mark_label_control(changes, handle);
                }
                if let Some(id) = element.id() {
                    self.mark_id_targets(changes, handle, id);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_form_changes_are_sparse_and_preserve_removal_across_a_batch() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            Url::parse("https://tools.test/").unwrap(),
        ));
        let document = host.document_handle();
        let root = host.create_element("section");
        let form = host.create_element("form");
        let unrelated = host.create_element("div");
        host.append_child(document, root);
        assert!(
            host.append_child_effects(root, form)
                .tool_form_changes()
                .is_empty()
        );
        assert!(
            host.set_attribute_effects(form, "toolname", "search")
                .tool_form_changes()
                .is_empty()
        );
        let added = host.set_attribute_effects(form, "tooldescription", "Search");
        let change = |removed| DomToolFormChange {
            document,
            form,
            removed,
        };
        assert_eq!(added.tool_form_changes(), [change(false)]);
        assert!(
            host.append_child_effects(root, unrelated)
                .tool_form_changes()
                .is_empty()
        );
        assert!(
            host.set_attribute_effects(unrelated, "id", "other")
                .tool_form_changes()
                .is_empty()
        );

        let mut batch = host.remove_attribute_effects(form, "toolname");
        batch.merge(host.set_attribute_effects(form, "toolname", "restored"));
        assert_eq!(batch.tool_form_changes(), [change(true), change(false)]);
        assert!(host.is_connected_declarative_tool_form(form));
    }
}
