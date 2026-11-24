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
        scope: &mut v8::PinScope<'_, '_>,
        context: v8::Local<'_, v8::Context>,
    ) {
        self.identity
            .install_isolated_world_wrapper_cache(scope, context);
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

    pub(crate) fn synchronize_node_references(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
    ) {
        self.identity
            .synchronize_registry_references(scope, host_ptr);
        self.identity
            .synchronize_node_creation_references(scope, host_ptr);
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
        let result = self.materialize_bridge_wrapper(
            scope,
            host_ptr,
            handle,
            BridgeWrapperIdentity::Canonical,
        );
        self.synchronize_node_references(scope, host_ptr);
        result
    }

    fn materialize_bridge_wrapper<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        host_ptr: *mut PageScriptHost,
        handle: BridgeHandle,
        identity: BridgeWrapperIdentity,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let current = scope.get_current_context();
        let current_host = crate::util::context_host_ptr_from_context_slot(current)?;
        let foreign_host = current_host != host_ptr;
        let creation_realm = if identity == BridgeWrapperIdentity::Canonical
            && let BridgeHandle::Node(node) = handle
        {
            if let Some(wrapper) = self.cached_handle_wrapper(scope, node) {
                return Some(wrapper);
            }
            self.identity
                .node_creation_realm(scope, unsafe { &*host_ptr }, node)
                .filter(|realm| {
                    crate::util::context_host_ptr_from_context_slot(*realm).is_some()
                        && super::super::identity::contexts_share_wrapper_world(current, *realm)
                })
        } else {
            None
        };
        let producer = if handle.node_handle().is_some() {
            self.identity.node_owner_context(scope, host_ptr)
        } else {
            unsafe { &*host_ptr }.page_default_context(scope)
        };
        let realm = creation_realm.or_else(|| {
            (identity == BridgeWrapperIdentity::Canonical && foreign_host)
                .then_some(producer)
                .flatten()
                .filter(|realm| {
                    super::super::identity::contexts_share_wrapper_world(current, *realm)
                })
        });
        if let Some(realm) = realm
            && realm != current
        {
            let scope = &mut v8::ContextScope::new(scope, realm);
            return self
                .materialize_bridge_wrapper_in_realm(scope, host_ptr, handle, identity, producer);
        }
        self.materialize_bridge_wrapper_in_realm(scope, host_ptr, handle, identity, producer)
    }

    fn materialize_bridge_wrapper_in_realm<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        host_ptr: *mut PageScriptHost,
        handle: BridgeHandle,
        identity: BridgeWrapperIdentity,
        producer: Option<v8::Local<'s, v8::Context>>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let current_host =
            crate::util::context_host_ptr_from_context_slot(scope.get_current_context())?;
        let foreign_host = current_host != host_ptr;
        // Reflector IDs refer to the native owner independently of the realm
        // supplying the JS prototype.
        let native_owner = if foreign_host
            && (identity == BridgeWrapperIdentity::NewObject || handle.node_handle().is_some())
        {
            let producer = producer?;
            let scope = &mut v8::ContextScope::new(scope, producer);
            Some(v8::Global::new(scope, v8::Object::new(scope)))
        } else {
            None
        };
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

        let wrapper =
            self.bindings
                .instantiate_wrapper(scope, host_ptr, handle.clone(), reflector_id);
        if let Some(node) = handle.node_handle() {
            self.identity
                .node_ownership(scope, host_ptr, node)
                .bind(scope, wrapper);
        }
        if let BridgeHandle::Node(node) = handle
            && unsafe { &*host_ptr }
                .dom_host()
                .node(node)
                .is_some_and(moli_dom::native::Node::is_document)
        {
            self.identity.remember_document_creation_realm(
                scope,
                unsafe { &*host_ptr }.dom_host().dom(),
                node,
            );
        }
        if let Some(owner) = native_owner {
            let owner = v8::Local::new(scope, owner);
            crate::util::set_private_value(
                scope,
                wrapper,
                super::super::helpers::NATIVE_BRIDGE_OWNER_SLOT,
                owner.into(),
            );
        }
        if identity == BridgeWrapperIdentity::Canonical {
            self.identity.cache_wrapper(scope, reflector_id, wrapper);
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
        self.wrap_dom_token_list(scope, runtime_ptr, handle, DomTokenListKind::Class)
    }

    pub(crate) fn wrap_part_list<'s, 'i>(
        &mut self,
        scope: &mut v8::PinScope<'s, 'i>,
        runtime_ptr: *mut PageScriptHost,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.wrap_dom_token_list(scope, runtime_ptr, handle, DomTokenListKind::Part)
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
        self.materialize_bridge_wrapper(
            scope,
            runtime_ptr,
            BridgeHandle::ComputedStyle(handle, std::rc::Rc::new(descriptor)),
            BridgeWrapperIdentity::NewObject,
        )
    }
}
