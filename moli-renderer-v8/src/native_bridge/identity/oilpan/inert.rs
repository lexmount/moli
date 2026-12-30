//! A detached-document facade is a JS identity for a native node. Install
//! its reverse edge to the public wrapper only when this host has already
//! published a traced wrapper in this realm for the same ID.
use super::{
    BridgeContextWrapperCache, BridgeIdentityStore, DomHandle, PageScriptHost, RefCell, private_key,
};
use crate::{
    custom_elements::AdoptionCallbackTarget,
    dom_parser::DOM_PARSER_FOREIGN_NODE_SLOT,
    native_bridge::{document::DETACHED_STATE_SLOT, node::node_backing_object},
    util::{get_private_object, v8str},
};

const INERT_SOURCE: &str = "moli.dom.inertSource";

impl PageScriptHost {
    fn traces_factory_documents(&self, context: v8::Local<'_, v8::Context>) -> bool {
        let identity = &self.bridge.identity;
        identity.traces_dom_nodes()
            && ((self.is_page_default_context(context)
                && !crate::util::page_context_is_detached_document(context))
                || context
                    .get_slot::<RefCell<BridgeContextWrapperCache>>()
                    .is_some_and(|cache| identity.is_active_secondary_cache(context, &cache)))
    }

    /// Native adoption already moved the traced owner edge. Synchronize the
    /// fallback field on existing, doubly linked facades in the same world.
    /// Never make a wrapper here or write through an application property.
    pub(crate) fn refresh_inert_owner_documents(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        targets: &[AdoptionCallbackTarget],
    ) {
        let identity = &self.bridge.identity;
        if targets.is_empty()
            || identity.inert_html_documents.is_empty()
            || !self.traces_factory_documents(scope.get_current_context())
        {
            return;
        }
        // Template contents can switch document pairs within a subtree.
        for batch in targets
            .chunk_by(|a, b| a.old_document == b.old_document && a.new_document == b.new_document)
        {
            v8::scope!(let scope, scope);
            let Some(previous) = self.bound_owner_document(scope, batch[0].old_document) else {
                continue;
            };
            let Some(next) = self.bound_owner_document(scope, batch[0].new_document) else {
                continue;
            };
            let key = v8str(scope, "ownerDocument");
            for target in batch {
                v8::scope!(let scope, scope);
                let Some((_, backing)) = identity.bound_inert_facade(scope, target.handle) else {
                    continue;
                };
                let Some(state) = get_private_object(scope, backing, DETACHED_STATE_SLOT) else {
                    continue;
                };
                // A nested adoption may already have changed the owner.
                // This null-prototype state only contains private data.
                if self.dom_host().owner_document_handle(target.handle) == Some(target.new_document)
                    && state
                        .get(scope, key.into())
                        .is_some_and(|value| value.strict_equals(previous.into()))
                {
                    let _ = state.create_data_property(scope, key.into(), next.into());
                }
            }
        }
    }

    pub(in crate::native_bridge) fn register_inert_html_document(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        document: DomHandle,
    ) {
        // Only the script factory enrolls its new windowless document.
        // Neither an owner change nor a detached browsing context can opt in.
        if self.traces_factory_documents(scope.get_current_context()) {
            self.bridge.identity.inert_html_documents.insert(document);
        }
    }

    pub(in crate::native_bridge) fn can_trace_inert_facade(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
    ) -> bool {
        !self.bridge.identity.inert_html_documents.is_empty()
            && self.traces_factory_documents(scope.get_current_context())
            && self
                .dom_host()
                .owner_document_handle(handle)
                .is_some_and(|document| self.bridge.identity.is_inert_html_document(document))
    }

    fn bound_owner_document<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        document: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let identity = &self.bridge.identity;
        if document == self.dom_host().document_handle() || self.is_traced_child_document(document)
        {
            let wrapper = identity.traced_wrapper(scope, document)?;
            return (wrapper.get_creation_context(scope) == Some(scope.get_current_context()))
                .then_some(wrapper);
        }
        if !identity.is_inert_html_document(document) {
            return None;
        }
        Some(identity.bound_inert_facade(scope, document)?.0)
    }
}

impl BridgeIdentityStore {
    pub(in crate::native_bridge) fn is_inert_html_document(&self, document: DomHandle) -> bool {
        self.inert_html_documents.contains(&document)
    }

    fn bound_inert_facade<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
    ) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>)> {
        let wrapper = self.traced_wrapper(scope, handle)?;
        let facade = get_private_object(scope, wrapper, DOM_PARSER_FOREIGN_NODE_SLOT)?;
        let backing = node_backing_object(facade)?;
        if backing.get_creation_context(scope) != Some(scope.get_current_context())
            || get_private_object(scope, backing, INERT_SOURCE) != Some(wrapper)
        {
            return None;
        }
        Some((facade, backing))
    }

    fn traced_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        id: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let graph = self.oilpan.as_ref()?;
        let context = scope.get_current_context();
        if context
            .get_slot::<crate::util::MainDefaultWindowContext>()
            .is_none()
        {
            return self.traced_realm_wrapper(scope, context, id);
        }
        let node = graph.arena.borrow_mut().resolve(id)?;
        // SAFETY: resolve protects the record until publication. Only
        // open a Local under the edge lock. No callback, JS allocation
        // or DOM edit runs until the lock and node borrow have ended.
        unsafe { node.as_ref() }.edges.lock().wrapper.get(scope)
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
        if self.traced_wrapper(scope, id) != Some(wrapper) {
            return false;
        }
        let Some(key) = private_key(scope, INERT_SOURCE) else {
            return false;
        };
        backing.set_private(scope, key, wrapper.into()) == Some(true)
    }
}
