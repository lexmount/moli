//! Capture the affected declarative forms while the control's tree and owner
//! are still available. Registration and schema construction belong to WebMCP.
use super::*;
use crate::native::CustomElementState;
use thin_vec::ThinVec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DomToolFormChange {
    Form {
        document: DomHandle,
        form: DomHandle,
        /// Retire the old registration even if a later change restores this form.
        removed: bool,
    },
    /// Only the renderer knows the element's definition and association state.
    CustomElement(DomHandle),
    /// Resolve the final association once per registration task.
    Label(DomHandle),
}

type Changes = ThinVec<DomToolFormChange>;

impl DomHost {
    // Called only after a successful splice. A move can reconnect the same
    // form in the insertion walk, possibly under a different document.
    pub(super) fn forget_removed_tool_forms(&mut self, changes: &[DomToolFormChange]) {
        for change in changes {
            if let DomToolFormChange::Form {
                form,
                removed: true,
                ..
            } = change
            {
                self.declarative_tool_forms.remove(form);
            }
        }
    }

    fn mark_tool_form(&self, changes: &mut Changes, form: DomHandle) {
        if self.is_connected_declarative_tool_form(form)
            && let Some(document) = self.owner_document_handle(form)
        {
            let change = DomToolFormChange::Form {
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
        } else if self
            .element(control)
            .is_some_and(|e| e.custom_element_state() == CustomElementState::Custom)
        {
            changes.push(DomToolFormChange::CustomElement(control));
        }
    }

    // A duplicate ID can hide or reveal a form or a label's control. Restrict
    // invalidation to potential targets of this ID in the same tree scope.
    fn mark_id_targets(&self, changes: &mut Changes, root: DomHandle, id: &str) {
        if self.shadow_root_reference_target(root).flatten().as_deref() == Some(id) {
            self.mark_reference_host(changes, root);
        }
        self.visit_id_candidates_in_tree_scope(root, id, |candidate| {
            if let Some(target) = self.resolve_reference_target_chain(candidate) {
                self.mark_tool_form(changes, target);
                self.mark_control_owner(changes, target);
            }
        });
    }

    // Reference forwarding can change the first labelable descendant outside
    // this shadow tree. Follow only the hosts that forward the affected ID.
    fn mark_reference_host(&self, changes: &mut Changes, mut root: DomHandle) {
        while let Some(host) = self.author_shadow_root_host(root) {
            self.tool_form_text_change(host, changes);
            if let Some(target) = self.resolve_reference_target_chain(host) {
                self.mark_tool_form(changes, target);
                self.mark_control_owner(changes, target);
            }
            let Some(outer) = self.containing_shadow_root(host) else {
                break;
            };
            let Some(id) = self.element(host).and_then(Element::id) else {
                break;
            };
            if self
                .shadow_root_reference_target(outer)
                .flatten()
                .as_deref()
                != Some(id)
            {
                break;
            }
            root = outer;
        }
    }

    pub fn set_shadow_root_reference_target_effects(
        &mut self,
        root: DomHandle,
        target: Option<String>,
    ) -> DomMutationEffects {
        let mut effects = DomMutationEffects::changed();
        let active = !self.declarative_tool_forms.is_empty() && self.is_connected(root);
        if active {
            self.mark_reference_host(&mut effects.tool_forms, root);
        }
        if !self.set_shadow_root_reference_target(root, target) {
            return DomMutationEffects::default();
        }
        if active {
            self.mark_reference_host(&mut effects.tool_forms, root);
        }
        effects
    }

    fn mark_fieldset_controls(&self, changes: &mut Changes, fieldset: DomHandle) {
        // The fieldset is itself a listed control, potentially of another form.
        for handle in self.dom.light_subtree_handles(fieldset, true) {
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
            changes.push(DomToolFormChange::Form {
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
            "for" if self.is_html_element_named(handle, "label") => {
                changes.push(DomToolFormChange::Label(handle));
            }
            "id" => {
                if let Some(id) = self.element(handle).and_then(Element::id)
                    && let Some(root) = self.author_tree_scope(handle)
                {
                    self.mark_id_targets(changes, root, id);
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
                if name == "type" && self.is_html_element_named(handle, "input") {
                    // An input can gain or lose labelability without changing its ID.
                    self.tool_form_text_change(handle, changes);
                    if let Some(root) = self.containing_shadow_root(handle)
                        && let Some(host) = self.author_shadow_root_host(root)
                        && self.reference_target_forwarded_handle(host) == Some(Some(handle))
                    {
                        self.mark_reference_host(changes, root);
                    }
                } else if self.is_html_element_named(handle, "option") {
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
                    changes.push(DomToolFormChange::Label(handle));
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
        let mut ids = HashSet::new();
        let scope = self.author_tree_scope(parent);
        for &root in roots {
            for handle in self.shadow_including_subtree(root) {
                let Some(element) = self.element(handle) else {
                    continue;
                };
                if element.is_html_form()
                    && self.declarative_tool_forms.contains(&handle)
                    && let Some(document) = self.owner_document_handle(handle)
                {
                    changes.push(DomToolFormChange::Form {
                        document,
                        form: handle,
                        removed: removing,
                    });
                } else if element.is_html_label() {
                    changes.push(DomToolFormChange::Label(handle));
                } else if is_builtin_reassociateable_form_associated_element(element)
                    || element.custom_element_state() == CustomElementState::Custom
                {
                    self.mark_control_owner(changes, handle);
                }
                // Shadow trees move intact with their hosts. Only the outer
                // scope gains or loses ID bindings during this splice.
                if let Some(id) = element.id()
                    && !id.is_empty()
                    && self.author_tree_scope(handle) == scope
                {
                    ids.insert(id);
                }
            }
        }
        if let Some(scope) = scope {
            for id in ids {
                self.mark_id_targets(changes, scope, id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host_with_tool() -> (DomHost, DomHandle, DomHandle) {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            Url::parse("https://tools.test/").unwrap(),
        ));
        let document = host.document_handle();
        let root = host.create_element("section");
        let form = host.create_element("form");
        host.set_attribute(form, "toolname", "search");
        host.set_attribute(form, "tooldescription", "Search");
        host.append_child(document, root);
        host.append_child(root, form);
        (host, root, form)
    }

    #[test]
    fn edits_inside_a_label_report_one_label_instead_of_all_descendant_owners() {
        let (mut host, root, form) = host_with_tool();
        host.set_attribute(form, "id", "search");
        let label = host.create_element("label");
        for _ in 0..128 {
            let input = host.create_element("input");
            host.set_attribute(input, "form", "search");
            host.append_child(label, input);
        }
        host.append_child(root, label);
        let item = host.create_element("span");
        let effects = host.append_child_effects(label, item);
        assert_eq!(
            effects.tool_form_changes(),
            [DomToolFormChange::Label(label)]
        );
    }

    #[test]
    fn repeated_ids_in_one_splice_visit_matching_forms_once() {
        let (mut host, root, first) = host_with_tool();
        host.set_attribute(first, "id", "shared");
        let second = host.clone_node(first, false).unwrap();
        host.append_child(root, second);
        let subtree = host.create_element("div");
        for _ in 0..128 {
            let item = host.create_element("span");
            host.set_attribute(item, "id", "shared");
            host.append_child(subtree, item);
        }
        for effects in [
            host.insert_before_effects(root, subtree, Some(first)),
            host.remove_child_effects(root, subtree),
        ] {
            let changes = effects.tool_form_changes();
            assert_eq!(changes.len(), 2);
            for form in [first, second] {
                assert!(changes.contains(&DomToolFormChange::Form {
                    document: host.document_handle(),
                    form,
                    removed: false
                }));
            }
        }
    }

    #[test]
    fn intact_shadow_scopes_and_detached_tools_skip_id_lookups() {
        let (mut host, root, form) = host_with_tool();
        let subtree = host.create_element("div");
        for _ in 0..32 {
            let component = host.create_element("section");
            let shadow = host.attach_shadow_root(component, "closed").unwrap();
            let item = host.create_element("span");
            host.set_attribute(item, "id", "shared");
            host.append_child(shadow, item);
            host.append_child(subtree, component);
        }
        assert!(
            host.append_child_effects(root, subtree)
                .tool_form_changes()
                .is_empty()
        );
        assert!(host.id_index.borrow().is_none());
        let detached = host.create_element("div");
        host.append_child(detached, form);
        assert!(host.declarative_tool_forms.is_empty());
        let item = host.create_element("span");
        host.set_attribute(item, "id", "shared");
        host.append_child(root, item);
        assert!(host.id_index.borrow().is_none());
        assert_eq!(
            host.append_child_effects(root, detached)
                .tool_form_changes()
                .len(),
            1
        );
        assert!(host.is_connected_declarative_tool_form(form));
    }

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
        let change = |removed| DomToolFormChange::Form {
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
