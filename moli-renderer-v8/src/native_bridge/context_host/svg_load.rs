use super::{OwnerDispatchScope, PageScriptHost};
use crate::{
    context_bootstrap::construct_original_event,
    document_runtime::{DomHandle, EventTargetHandle},
    dom::native::DomHost,
    native_bridge::document::SVG_NS,
};

fn is_outermost_svg(dom: &DomHost, handle: DomHandle) -> bool {
    let Some(node) = dom.node(handle) else {
        return false;
    };
    node.namespace() == Some(SVG_NS)
        && node.local_name() == Some("svg")
        && dom
            .parent_node(handle)
            .and_then(|parent| dom.node(parent))
            .is_none_or(|parent| {
                parent.namespace() != Some(SVG_NS) || parent.local_name() == Some("foreignObject")
            })
}

impl PageScriptHost {
    pub(crate) fn svg_document_load_roots(&self, document: DomHandle) -> Vec<DomHandle> {
        let dom = self.dom_host();
        let mut roots = dom.elements_by_tag_name_ns(document, Some(SVG_NS), "svg", false);
        roots.retain(|&element| is_outermost_svg(dom, element));
        roots
    }

    pub(super) fn dispatch_svg_document_load_events(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        dispatch_scope: OwnerDispatchScope,
    ) -> bool {
        let Some(document) = self.window_document_handle_for_dispatch_scope(dispatch_scope) else {
            return true;
        };
        let roots = self.svg_document_load_roots(document);
        self.dispatch_svg_document_load_roots(scope, dispatch_scope, document, &roots)
    }

    /// Fire `load` on the collected roots before Window load. Returns whether
    /// the Window still owns the Document after the callbacks.
    pub(crate) fn dispatch_svg_document_load_roots(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        dispatch_scope: OwnerDispatchScope,
        document: DomHandle,
        roots: &[DomHandle],
    ) -> bool {
        if roots.is_empty() {
            return true;
        }
        let Some(target) =
            self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)
        else {
            return true;
        };
        let Some(resolved) = self.resolve_authorized_window_document_task_context(scope, target)
        else {
            return self.window_document_owner_is_current_for_dispatch_scope(
                target.owner(),
                dispatch_scope,
            );
        };
        if resolved.document_handle != document {
            return false;
        }

        let scope = &mut v8::ContextScope::new(scope, resolved.context);
        let previous = dispatch_scope.enter(scope);
        let host_ptr = self as *mut PageScriptHost;
        let mut current = self
            .window_document_owner_is_current_for_dispatch_scope(target.owner(), dispatch_scope);
        for &root in roots {
            if !current || moli_v8_util::js::is_stopping(scope) {
                break;
            }
            let dom = self.dom_host();
            if dom.owner_document_handle(root) != Some(document)
                || !dom.is_connected_to_document(root)
                || !is_outermost_svg(dom, root)
            {
                continue;
            }
            let Some(event) = construct_original_event(scope, "load") else {
                break;
            };
            let runtime = unsafe { &mut *self.document_runtime };
            let _ = runtime.dispatch_public_event_best_effort(
                scope,
                host_ptr,
                EventTargetHandle::Node(root),
                event,
                "SVG load event",
            );
            current = self.window_document_owner_is_current_for_dispatch_scope(
                target.owner(),
                dispatch_scope,
            );
        }
        dispatch_scope.restore(scope, previous);
        current
    }
}
