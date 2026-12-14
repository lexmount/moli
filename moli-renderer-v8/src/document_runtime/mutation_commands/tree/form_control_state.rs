use super::insertion_plan::TreeInsertionPlan;
use crate::{
    document_runtime::{DocumentRuntime, DomHandle},
    dom::native::Node,
    native_bridge::PageScriptHost,
};

pub(super) struct CrossSelectMoveSelection {
    destination: DomHandle,
    previous_destination_selection: Option<DomHandle>,
    incoming: Vec<(DomHandle, Option<DomHandle>, bool)>,
}

impl DocumentRuntime {
    pub(super) fn cross_select_move_selection(
        &self,
        parent: DomHandle,
        plan: &TreeInsertionPlan<'_>,
    ) -> Option<CrossSelectMoveSelection> {
        let options = plan.option_selectedness_before_insert.as_deref()?;
        if options.is_empty() {
            return None;
        }
        let destination =
            std::iter::successors(Some(parent), |&node| self.dom_host.parent_node(node))
                .find(|&node| self.dom_host.is_html_element_named(node, "select"))?;
        if self
            .dom_host
            .has_attribute_ns(destination, None, "multiple")
        {
            return None;
        }
        let incoming = options
            .iter()
            .filter_map(|&(option, selected)| {
                let previous_owner = self.dom_host.option_nearest_ancestor_select(option);
                (previous_owner != Some(destination)).then_some((option, previous_owner, selected))
            })
            .collect::<Vec<_>>();
        if incoming.is_empty() {
            return None;
        }
        Some(CrossSelectMoveSelection {
            destination,
            previous_destination_selection: self
                .dom_host
                .select_selected_option_elements(destination)
                .first()
                .copied(),
            incoming,
        })
    }

    pub(super) fn restore_cross_select_move_selection(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        selection: CrossSelectMoveSelection,
    ) {
        let CrossSelectMoveSelection {
            destination,
            previous_destination_selection,
            mut incoming,
        } = selection;
        incoming.retain(|&(option, _, _)| {
            self.dom_host.option_nearest_ancestor_select(option) == Some(destination)
        });
        if incoming.is_empty() {
            return;
        }

        let options = self.dom_host.select_option_elements(destination);
        let incoming_selection = options.iter().rev().copied().find(|option| {
            incoming
                .iter()
                .any(|&(moved, _, selected)| selected && *option == moved)
        });
        if let Some(selected) = incoming_selection.or(previous_destination_selection) {
            for option in options {
                let Some(element) = self.dom_host.node(option).and_then(Node::as_element) else {
                    continue;
                };
                let dirty = element.selected_dirty();
                let _ = self.set_selected_state_with_dirty(
                    scope,
                    host_ptr,
                    option,
                    option == selected,
                    dirty,
                );
            }
            let _ = self.set_select_explicit_none(scope, host_ptr, destination, false);
        }

        // The source's next fallback also needs to invalidate a cached :checked
        // style when the selected option moved away.
        for (_, source, selected) in incoming {
            let Some(source) = source.filter(|&source| {
                selected && !self.dom_host.has_attribute_ns(source, None, "multiple")
            }) else {
                continue;
            };
            let Some(&next) = self
                .dom_host
                .select_selected_option_elements(source)
                .first()
            else {
                continue;
            };
            if let Some(element) = self.dom_host.node(next).and_then(Node::as_element)
                && !element.selected()
            {
                let dirty = element.selected_dirty();
                let _ = self.set_selected_state_with_dirty(scope, host_ptr, next, true, dirty);
            }
        }
    }

    pub(super) fn option_selectedness_before_insert(
        &self,
        roots: &[DomHandle],
    ) -> Vec<(DomHandle, bool)> {
        let mut selectedness = Vec::new();
        let mut stack = roots.to_vec();
        while let Some(handle) = stack.pop() {
            if self.dom_host.is_html_element_named(handle, "option") {
                selectedness.push((handle, self.effective_option_selected(handle)));
            }
            self.push_child_handles(&mut stack, handle);
        }
        selectedness
    }

    fn effective_option_selected(&self, handle: DomHandle) -> bool {
        let Some(element) = self.dom_host.node(handle).and_then(Node::as_element) else {
            return false;
        };
        if !element.is_html_option() {
            return false;
        }
        if let Some(select) = self.dom_host.option_nearest_ancestor_select(handle) {
            return self
                .dom_host
                .select_selected_option_elements(select)
                .contains(&handle);
        }
        element.selected()
    }

    fn preserve_selectedness_for_options_removed_from_select(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        selectedness: &[(DomHandle, bool)],
    ) {
        for &(option, was_selected) in selectedness {
            if was_selected
                && self
                    .dom_host
                    .option_nearest_ancestor_select(option)
                    .is_none()
            {
                let _ = self.set_selected_state_with_dirty(scope, host_ptr, option, true, false);
            }
        }
    }

    pub(super) fn preserve_selectedness_for_insertion_plan(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        insertion_plan: &TreeInsertionPlan<'_>,
    ) {
        if let Some(selectedness) = insertion_plan.option_selectedness_before_insert.as_deref() {
            self.preserve_selectedness_for_options_removed_from_select(
                scope,
                host_ptr,
                selectedness,
            );
        }
    }
}
