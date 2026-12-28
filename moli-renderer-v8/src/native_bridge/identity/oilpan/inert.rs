//! A detached-document facade is a JS identity for a native node. Install
//! its reverse edge to the public wrapper only when this host has already
//! published a traced main-world record for the same ID.
use super::{BridgeIdentityStore, DomHandle, PageScriptHost, private_key};

impl PageScriptHost {
    pub(in crate::native_bridge) fn register_inert_html_document(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        document: DomHandle,
    ) {
        // Only the script factory enrolls its new windowless document.
        // Neither an owner change nor a detached browsing context can opt in.
        if self.is_page_default_context(scope.get_current_context())
            && self.bridge.identity.traces_dom_nodes()
        {
            self.bridge.identity.inert_html_documents.insert(document);
        }
    }

    pub(in crate::native_bridge) fn can_trace_inert_facade(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
    ) -> bool {
        self.is_page_default_context(scope.get_current_context())
            && self.bridge.identity.traces_dom_nodes()
            && !self.bridge.identity.inert_html_documents.is_empty()
            && self
                .dom_host()
                .owner_document_handle(handle)
                .is_some_and(|document| self.bridge.identity.is_inert_html_document(document))
    }
}

impl BridgeIdentityStore {
    pub(in crate::native_bridge) fn is_inert_html_document(&self, document: DomHandle) -> bool {
        self.inert_html_documents.contains(&document)
    }

    pub(in crate::native_bridge) fn link_inert_facade(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        id: DomHandle,
        backing: v8::Local<'_, v8::Object>,
        wrapper: v8::Local<'_, v8::Object>,
    ) -> bool {
        // HTMLDocument uses a numeric reflector while ordinary elements can
        // use an inline one. Check the actual traced edge in this graph.
        // Neither a cache hit nor a weak handle proves the reverse edge.
        let bound = {
            let Some(graph) = &self.oilpan else {
                return false;
            };
            let Some(node) = graph.arena.borrow_mut().resolve(id) else {
                return false;
            };
            // SAFETY: resolve protects the record until publication. Only
            // open a Local under the edge lock. No callback, JS allocation
            // or DOM edit runs until the lock and node borrow have ended.
            unsafe { node.as_ref() }.edges.lock().wrapper.get(scope)
        };
        if bound != Some(wrapper) {
            return false;
        }
        let Some(key) = private_key(scope, "moli.dom.inertSource") else {
            return false;
        };
        backing.set_private(scope, key, wrapper.into()) == Some(true)
    }
}
