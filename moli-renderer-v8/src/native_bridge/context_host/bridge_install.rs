use super::*;
use crate::util::{NATIVE_BRIDGE_HOST_SLOT, NATIVE_BRIDGE_RC_SLOT};
use anyhow::Result;
use moli_webapi_declare::WebApiObject;
use std::{cell::RefCell, ffi::c_void, ptr::NonNull, rc::Rc};

// Window brand checks need the host before any DOM bridge method is used.
// Keep both values private and let the existing realm token own the Rc.
#[derive(WebApiObject)]
#[webapi(plain)]
struct NativeBridgeGlobalDeclaration<'scope> {
    #[webapi(slot = NATIVE_BRIDGE_HOST_SLOT)]
    host: v8::Local<'scope, v8::Value>,
    #[webapi(slot = NATIVE_BRIDGE_RC_SLOT)]
    rc: v8::Local<'scope, v8::Value>,
}

pub(crate) struct PageScriptHostBridgeRef {
    ptr: NonNull<RefCell<PageScriptHost>>,
    #[cfg(test)]
    bridge_ref_count: Rc<std::cell::Cell<usize>>,
}

impl PageScriptHostBridgeRef {
    #[cfg(not(test))]
    fn new(ptr: *const RefCell<PageScriptHost>) -> Self {
        Self {
            ptr: NonNull::new(ptr.cast_mut())
                .expect("V8 bridge PageScriptHost Rc pointer should not be null"),
        }
    }

    #[cfg(test)]
    fn new(
        ptr: *const RefCell<PageScriptHost>,
        bridge_ref_count: Rc<std::cell::Cell<usize>>,
    ) -> Self {
        bridge_ref_count.set(bridge_ref_count.get() + 1);
        Self {
            ptr: NonNull::new(ptr.cast_mut())
                .expect("V8 bridge PageScriptHost Rc pointer should not be null"),
            bridge_ref_count,
        }
    }

    fn as_external_ptr(&self) -> *mut c_void {
        self.ptr.as_ptr().cast::<c_void>()
    }
}

impl Drop for PageScriptHostBridgeRef {
    fn drop(&mut self) {
        // SAFETY: this token is created only from the matching Rc::into_raw in
        // `install_into_bridge`, is not Clone, and is dropped exactly once by
        // the owning ScriptVm context state.
        unsafe {
            drop(Rc::from_raw(self.ptr.as_ptr()));
        }
        #[cfg(test)]
        {
            let count = self.bridge_ref_count.get();
            self.bridge_ref_count.set(
                count
                    .checked_sub(1)
                    .expect("V8 bridge ref-count test counter should not underflow"),
            );
        }
    }
}

impl PageScriptHost {
    pub(crate) fn install_default_world_wrapper_cache_for_context(
        &self,
        context: v8::Local<'_, v8::Context>,
    ) {
        self.bridge.install_default_world_wrapper_cache(context);
    }

    pub(crate) fn install_isolated_world_wrapper_cache_for_context(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        context: v8::Local<'_, v8::Context>,
    ) {
        self.bridge
            .install_isolated_world_wrapper_cache(scope, context);
    }

    /// Register the realm's host and return its owner token. The private
    /// bridge object can be created later, when the realm needs a method.
    pub(crate) fn install_into_bridge<'s>(
        host_rc: &Rc<RefCell<PageScriptHost>>,
        scope: &mut v8::PinScope<'s, '_>,
        global: v8::Local<'s, v8::Object>,
    ) -> Result<PageScriptHostBridgeRef> {
        let host_ptr: *mut PageScriptHost = (*host_rc).as_ptr();
        let bindings = crate::custom_elements::CustomElementRegistryBindings::for_isolate(scope);
        bindings.register_host(
            unsafe { &*host_ptr }.custom_element_registry_owner_id(),
            host_rc,
        );
        unsafe { &mut *host_ptr }.custom_element_registry_bindings = Some(bindings);
        #[cfg(test)]
        let bridge_ref_count = unsafe { &*host_ptr }.bridge_ref_count.clone();
        #[cfg(not(test))]
        let bridge_ref = PageScriptHostBridgeRef::new(Rc::into_raw(host_rc.clone()));
        #[cfg(test)]
        let bridge_ref =
            PageScriptHostBridgeRef::new(Rc::into_raw(host_rc.clone()), bridge_ref_count);
        let host = v8::External::new(scope, host_ptr.cast());
        let rc = v8::External::new(scope, bridge_ref.as_external_ptr());
        NativeBridgeGlobalDeclaration::new(host.into(), rc.into()).initialize(scope, global)?;
        crate::util::install_context_host_pointer_slot(
            scope.get_current_context(),
            host_ptr,
            unsafe { &*host_ptr }.context_host_lifecycle_handle(),
        );
        Ok(bridge_ref)
    }
}
