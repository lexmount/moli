use std::{cell::RefCell, rc::Rc, sync::Arc};

use super::super::{LiveCollectionDescriptor, identity::StaticHandleCollectionStore};
use super::NativeDomBridge;

impl NativeDomBridge {
    pub(in crate::native_bridge) fn register_live_collection<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        descriptor: LiveCollectionDescriptor,
        wrapper: v8::Local<'_, v8::Object>,
        cached: bool,
        main_realm: bool,
    ) -> v8::Local<'s, v8::Data> {
        self.identity
            .register_live_collection(scope, descriptor, wrapper, cached, main_realm)
    }

    pub(in crate::native_bridge) fn live_collection_descriptor(
        &self,
        collection_id: u32,
    ) -> Option<&Arc<LiveCollectionDescriptor>> {
        self.identity.live_collection_descriptor(collection_id)
    }

    pub(in crate::native_bridge) fn cached_live_collection_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        descriptor: &LiveCollectionDescriptor,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.identity
            .cached_live_collection_wrapper(scope, descriptor)
    }

    pub(in crate::native_bridge) fn static_handle_collection_store(
        &self,
    ) -> Rc<RefCell<StaticHandleCollectionStore>> {
        self.identity.static_handle_collection_store()
    }
}
