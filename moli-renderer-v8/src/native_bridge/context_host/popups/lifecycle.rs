use super::{LightweightPopupNavigationTaskToken, PageScriptHost};
use crate::context_bootstrap::{
    PageSwapNavigation, dispatch_beforeunload_for_runtime_owner,
    dispatch_pagehide_for_runtime_owner, dispatch_pageswap_for_runtime_owner,
    navigation_unload_event_active, replace_navigation_unload_event_active,
};

impl PageScriptHost {
    pub(crate) fn dispatch_lightweight_popup_tree_beforeunload(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
    ) -> bool {
        let Some(owner) = self.current_lightweight_popup_document_owner(popup_id) else {
            return false;
        };
        let navigation_id = self.lightweight_popup_navigation_id(popup_id);
        let closing = self.lightweight_popup_is_closing(popup_id);
        let is_current = |host: &Self| {
            host.lightweight_popup_document_owner_is_current(owner)
                && host.lightweight_popup_navigation_id(popup_id) == navigation_id
                && host.lightweight_popup_is_closing(popup_id) == closing
        };
        let Some(window) = self.lightweight_popup_window(scope, popup_id) else {
            return false;
        };
        let Some(context) = window.get_creation_context(scope) else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        // close() owns a distinct beforeunload check, including when called
        // from pagehide. The native close claim prevents close reentry.
        if !closing && navigation_unload_event_active(scope, window) {
            return false;
        }
        let Some(document) = self.lightweight_popup_document_handle(popup_id) else {
            return false;
        };
        let descendants = self.child_document_descendants_unload_snapshot(document);
        // Descendants must not erase the navigation target with open/write.
        // Intermediate documents retain only their own callback's counter.
        let _unload = self.enter_document_unload(document);
        let previous = replace_navigation_unload_event_active(scope, window, true);
        dispatch_beforeunload_for_runtime_owner(scope, window);
        self.dispatch_child_documents_beforeunload(scope, descendants, None, is_current);
        replace_navigation_unload_event_active(scope, window, previous);
        is_current(self)
    }

    pub(super) fn check_lightweight_popup_navigation_beforeunload(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        task: LightweightPopupNavigationTaskToken,
    ) -> bool {
        self.dispatch_lightweight_popup_tree_beforeunload(scope, task.popup_id())
            && self.lightweight_popup_navigation_attempt_is_current(task)
    }

    pub(crate) fn dispatch_lightweight_popup_document_unload(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
        page_swap: Option<&PageSwapNavigation>,
    ) -> bool {
        let Some(document) = self.lightweight_popup_document_record_mut(popup_id) else {
            return false;
        };
        if document.unload_events_dispatched {
            return false;
        }
        let Some(handle) = document.handle else {
            return false;
        };
        // Claim this exact document before callbacks can close the popup.
        document.unload_events_dispatched = true;
        let owner = document.owner;
        let descendants = self.child_document_descendants_unload_snapshot(handle);
        let Some(window) = self.lightweight_popup_window(scope, popup_id) else {
            return false;
        };
        let Some(context) = window.get_creation_context(scope) else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        // Descendant unload handlers must not erase or navigate the ancestor
        // document while its replacement is being committed.
        let _unload = self.enter_document_unload(handle);
        if let Some(page_swap) = page_swap {
            if let Some(inputs) =
                self.history_inputs(handle, || self.lightweight_popup_origin(popup_id))
                && let Some(id) =
                    crate::context_bootstrap::history_document_id_for_holder(scope, window)
                && let Some(record) = self.lightweight_popup_record_mut(popup_id)
                && let super::LightweightPopupLifecycle::Open(open) = &mut record.lifecycle
            {
                open.input_history.remember(id, inputs);
            }
            dispatch_pageswap_for_runtime_owner(scope, window, page_swap);
        }
        if !self.lightweight_popup_document_owner_is_current(owner) {
            self.retire_document_in_current_realm(scope, Some(handle));
            return true;
        }
        dispatch_pagehide_for_runtime_owner(scope, window);
        if self.lightweight_popup_document_owner_is_current(owner)
            && self
                .dom_host_mut()
                .set_document_visibility_hidden_for_handle(handle, true)
        {
            self.dispatch_lightweight_popup_document_event(scope, popup_id, "visibilitychange");
        }
        if self.lightweight_popup_document_owner_is_current(owner) {
            self.record_document_unload_timing(
                crate::native_bridge::WindowDocumentOwner::LightweightPopup(owner),
            );
            Self::dispatch_child_documents_unload_without_beforeunload(
                scope,
                self,
                descendants,
                false,
            );
        }
        self.retire_document_in_current_realm(scope, Some(handle));
        true
    }
}
