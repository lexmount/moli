use super::super::{BridgeHandle, ComputedStyleDescriptor, DomTokenListKind, PageScriptHost};
use super::NativeDomBridge;
use crate::document_runtime::DomHandle;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BridgeWrapperIdentity {
    Canonical,
    NewObject,
}

impl NativeDomBridge {
    pub(crate) fn install_default_world_wrapper_cache(&self, context: v8::Local<'_, v8::Context>) {
        self.identity.install_default_world_wrapper_cache(context);
    }

    pub(crate) fn install_isolated_world_wrapper_cache(
        &mut self,
        context: v8::Local<'_, v8::Context>,
    ) {
        self.identity.install_isolated_world_wrapper_cache(context);
    }

    pub(crate) fn prune_collected_isolated_world_wrapper_caches(&mut self) {
        self.identity
            .prune_collected_isolated_world_wrapper_caches();
    }

    #[cfg(test)]
    pub(crate) fn isolated_world_wrapper_cache_state_for_test(&self) -> Option<(usize, usize)> {
        self.identity.isolated_world_wrapper_cache_state_for_test()
    }

    pub(crate) fn wrap_handle<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.wrap_bridge_handle(scope, host_ptr, BridgeHandle::Node(handle))
    }

    pub(crate) fn cached_handle_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let reflector_id = self
            .identity
            .existing_reflector_id(&BridgeHandle::Node(handle))?;
        self.identity.cached_wrapper(scope, reflector_id)
    }

    pub(crate) fn cached_handle_wrappers_in_worlds<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
    ) -> Vec<v8::Local<'s, v8::Object>> {
        let Some(reflector_id) = self
            .identity
            .existing_reflector_id(&BridgeHandle::Node(handle))
        else {
            return Vec::new();
        };
        self.identity
            .cached_node_wrappers_in_worlds(scope, reflector_id)
    }

    pub(crate) fn retire_default_world_wrappers_for_realm(
        &self,
        realm_token: crate::native_bridge::RuntimeObservableContextToken,
    ) {
        self.identity
            .retire_default_world_wrappers_for_realm(realm_token);
    }

    pub(crate) fn wrap_window<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        host_ptr: *mut PageScriptHost,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.wrap_bridge_handle(scope, host_ptr, BridgeHandle::Window)
    }

    pub(super) fn wrap_bridge_handle<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        host_ptr: *mut PageScriptHost,
        handle: BridgeHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.materialize_bridge_wrapper(scope, host_ptr, handle, BridgeWrapperIdentity::Canonical)
    }

    fn materialize_bridge_wrapper<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        host_ptr: *mut PageScriptHost,
        handle: BridgeHandle,
        identity: BridgeWrapperIdentity,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let current_host =
            crate::util::context_host_ptr_from_context_slot(scope.get_current_context())?;
        let foreign_host = current_host != host_ptr;
        if identity == BridgeWrapperIdentity::Canonical && foreign_host {
            // Reflector IDs are local to a DOM bridge. Related Pages share
            // an isolate, but must never consult one another's wrapper cache.
            let host = unsafe { &*host_ptr };
            let dispatch_scope = crate::native_bridge::OwnerDispatchScope::Top;
            let owner = host.current_window_execution_context_owner(dispatch_scope)?;
            let context = host
                .window_execution_context(scope, owner, dispatch_scope)?
                .1;
            let scope = &mut v8::ContextScope::new(scope, context);
            return self.materialize_bridge_wrapper(scope, host_ptr, handle, identity);
        }
        let native_owner = if identity == BridgeWrapperIdentity::NewObject && foreign_host {
            let producer = unsafe { &*host_ptr }.page_default_context(scope)?;
            let scope = &mut v8::ContextScope::new(scope, producer);
            Some(v8::Global::new(scope, v8::Object::new(scope)))
        } else {
            None
        };
        // Inline Node wrappers already have a host-local registration on
        // the live heap. Only the numeric path needs a second entry.
        if identity == BridgeWrapperIdentity::Canonical
            && let BridgeHandle::Node(id) = handle
            && let Some(wrapper) = self
                .identity
                .inline_wrapper(scope, host_ptr, &self.bindings, id)
        {
            return Some(wrapper);
        }
        // A reflector describes the native read source. NewObject declarations
        // can share that descriptor while their JS objects remain independent.
        let (reflector_id, inserted) = self.identity.intern_reflector(&handle);
        // A new ID has no wrapper in any world. Window is stored separately
        // in a context slot and can be installed before it gets an ID.
        if identity == BridgeWrapperIdentity::Canonical
            && (!inserted || matches!(handle, BridgeHandle::Window))
            && let Some(wrapper) = self.identity.cached_wrapper(scope, reflector_id)
        {
            return Some(wrapper);
        }

        let main_realm = identity == BridgeWrapperIdentity::Canonical
            && Some(scope.get_current_context())
                == unsafe { &*host_ptr }.page_default_context(scope);
        let parser_node = match handle {
            BridgeHandle::Node(node)
                if inserted
                    && identity == BridgeWrapperIdentity::Canonical
                    && !self.identity.traces_dom_nodes() =>
            {
                Some(node)
            }
            _ => None,
        };
        let wrapper = self
            .bindings
            .instantiate_wrapper(scope, host_ptr, handle, reflector_id);
        if let Some(owner) = native_owner {
            // Computed styles carry the interface ID and the producer's reflector.
            debug_assert_eq!(wrapper.internal_field_count(), 2);
            let owner = v8::Local::new(scope, owner);
            crate::util::set_private_value(
                scope,
                wrapper,
                super::super::helpers::NATIVE_BRIDGE_OWNER_SLOT,
                owner.into(),
            );
        }
        if identity == BridgeWrapperIdentity::Canonical {
            // The default-world cache spans multiple realms. An Oilpan edge
            // from a retained child Document would outlive its retired realm.
            let host = unsafe { &*host_ptr };
            self.identity
                .cache_wrapper(scope, reflector_id, wrapper, main_realm);
            if let Some(node) = parser_node {
                let dom = host.dom_host();
                if dom.node(node).is_some_and(|n| {
                    n.flags().parser_created()
                        && (n.parent_node().is_some() || n.has_child_nodes())
                        && n.owner_document() == Some(dom.document_handle())
                }) && dom.is_plain_element_candidate(node)
                    && main_realm
                {
                    self.identity.track_candidate(reflector_id);
                }
            }
        }
        Some(wrapper)
    }

    pub(crate) fn wrap_handle_for_receiver<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        host_ptr: *mut PageScriptHost,
        receiver: v8::Local<'s, v8::Object>,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let creation_context = receiver.get_creation_context(scope)?;
        let bridge_handle = BridgeHandle::Node(handle);
        if creation_context == scope.get_current_context() {
            return self.wrap_bridge_handle(scope, host_ptr, bridge_handle);
        }

        let wrapper = {
            let target_scope = &mut v8::ContextScope::new(scope, creation_context);
            let wrapper = self.wrap_bridge_handle(target_scope, host_ptr, bridge_handle)?;
            v8::Global::new(target_scope, wrapper)
        };
        Some(v8::Local::new(scope, &wrapper))
    }

    pub(crate) fn wrap_class_list<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        runtime_ptr: *mut PageScriptHost,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.wrap_bridge_handle(
            scope,
            runtime_ptr,
            BridgeHandle::ClassList(handle, DomTokenListKind::Class),
        )
    }

    pub(crate) fn wrap_part_list<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        runtime_ptr: *mut PageScriptHost,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.wrap_bridge_handle(
            scope,
            runtime_ptr,
            BridgeHandle::ClassList(handle, DomTokenListKind::Part),
        )
    }

    pub(in crate::native_bridge) fn wrap_dom_token_list<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        runtime_ptr: *mut PageScriptHost,
        handle: DomHandle,
        kind: DomTokenListKind,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.wrap_bridge_handle(scope, runtime_ptr, BridgeHandle::ClassList(handle, kind))
    }

    pub(crate) fn wrap_dataset<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        runtime_ptr: *mut PageScriptHost,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.wrap_bridge_handle(scope, runtime_ptr, BridgeHandle::Dataset(handle))
    }

    pub(crate) fn wrap_style<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        runtime_ptr: *mut PageScriptHost,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.wrap_bridge_handle(scope, runtime_ptr, BridgeHandle::Style(handle))
    }

    pub(crate) fn create_computed_style<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        runtime_ptr: *mut PageScriptHost,
        handle: DomHandle,
        descriptor: ComputedStyleDescriptor,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let wrapper = self.materialize_bridge_wrapper(
            scope,
            runtime_ptr,
            BridgeHandle::ComputedStyle(handle, std::rc::Rc::new(descriptor)),
            BridgeWrapperIdentity::NewObject,
        )?;
        self.identity.bind_computed_style(scope, handle, wrapper);
        Some(wrapper)
    }
}
