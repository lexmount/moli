use crate::{
    document_runtime::{DocumentRuntime, DomHandle},
    native_bridge::PageScriptHost,
};

#[derive(Default)]
pub(super) struct TreeFocusRemovalPlan {
    document_area: Option<(DomHandle, DomHandle)>,
    active_element: Option<DomHandle>,
}

impl DocumentRuntime {
    fn focus_is_in_changing_subtrees(
        &self,
        host: &PageScriptHost,
        roots: &[DomHandle],
        active: DomHandle,
        document: DomHandle,
    ) -> bool {
        let mut current = Some(active);
        while let Some(handle) = current {
            if roots.contains(&handle) {
                return true;
            }
            if handle == document || handle == self.document_handle() {
                break;
            }
            current = self
                .dom_host
                .parent_node(handle)
                .or_else(|| self.dom_host.shadow_root_host(handle))
                .or_else(|| host.child_browsing_context_host_for_document_handle(handle));
        }
        false
    }

    pub(super) fn tree_focus_removal_plan(
        &self,
        host_ptr: *mut PageScriptHost,
        roots: &[DomHandle],
    ) -> TreeFocusRemovalPlan {
        if !roots.iter().any(|root| self.dom_host.is_connected(*root)) {
            return TreeFocusRemovalPlan::default();
        }
        let host = unsafe { &*host_ptr };
        // All roots of one insertion share a node document (including fragment
        // children). Only that document's removing steps change its focused area;
        // retiring child navigables owns their separate document lifecycle.
        let Some(document) = roots
            .first()
            .and_then(|root| self.dom_host.owner_document_handle(*root))
        else {
            return TreeFocusRemovalPlan::default();
        };
        let document_area = host
            .document_focused_area(document)
            .filter(|area| self.focus_is_in_changing_subtrees(host, roots, *area, document))
            .map(|area| (document, area));
        let active_element = document_area.and_then(|_| {
            let handle = self.active_element_handle()?;
            self.focus_is_in_changing_subtrees(host, roots, handle, document)
                .then_some(handle)
        });
        TreeFocusRemovalPlan {
            document_area,
            active_element,
        }
    }

    pub(super) fn apply_tree_focus_removal_plan(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        plan: &TreeFocusRemovalPlan,
    ) {
        let Some((document, area)) = plan.document_area else {
            return;
        };
        let host = unsafe { &mut *host_ptr };
        host.clear_document_focused_area_for_fixup(document, area);
        if let Some(active) = plan.active_element
            && self.dom_host.active_element_raw() == Some(active)
        {
            // Removing steps designate the viewport without running the focus
            // update steps or dispatching change, blur, or focusout events.
            host.clear_element_focus(None);
            host.set_focused_viewport_document(Some(document));
            let _ = host.take_text_control_change_commit(active);
        }
        if host.document_has_focus(document) {
            crate::observer_runtime::queue_focus_reset(scope, host_ptr, document);
        }
    }
}
