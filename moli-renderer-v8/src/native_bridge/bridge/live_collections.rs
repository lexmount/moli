use std::{cell::RefCell, rc::Rc};

use super::super::{LiveCollectionDescriptor, identity::StaticHandleCollectionStore};
use super::NativeDomBridge;

impl NativeDomBridge {
    pub(in crate::native_bridge) fn register_live_collection(
        &mut self,
        descriptor: LiveCollectionDescriptor,
    ) -> u32 {
        self.identity.register_live_collection(descriptor)
    }

    pub(in crate::native_bridge) fn live_collection_descriptor(
        &self,
        collection_id: u32,
    ) -> Option<&LiveCollectionDescriptor> {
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

    pub(in crate::native_bridge) fn cache_live_collection_wrapper(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        descriptor: LiveCollectionDescriptor,
        wrapper: v8::Local<'_, v8::Object>,
    ) {
        self.identity
            .cache_live_collection_wrapper(scope, descriptor, wrapper);
    }

    pub(in crate::native_bridge) fn static_handle_collection_store(
        &self,
    ) -> Rc<RefCell<StaticHandleCollectionStore>> {
        self.identity.static_handle_collection_store()
    }
}
