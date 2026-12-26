//! Immutable native data owned by a JS wrapper. Use a single Rust type
//! and tag even on builds where V8 does not check pointer tags.
use crate::web_api_interfaces as api;
use moli_webapi_declare::{WebApiInstance, WebApiInterfaceDescriptor};
use style::moli_declaration_block::OpaqueValue;
use style::servo_arc::Arc;
use style::typed_om::ImageValue;
use v8::cppgc;

const NATIVE_VALUE_TAG: u16 = 1;

pub(crate) enum StyleSnapshot {
    Opaque {
        property: style::Atom,
        value: Arc<OpaqueValue>,
    },
    Image(Arc<ImageValue>),
}

// SAFETY: All variants own only native data. No V8 or cppgc edges to trace.
unsafe impl cppgc::GarbageCollected for StyleSnapshot {
    fn trace(&self, _: &mut cppgc::Visitor) {}

    fn get_name(&self) -> &'static std::ffi::CStr {
        match self {
            Self::Opaque { .. } => c"CSSStyleValue",
            Self::Image(_) => c"CSSImageValue",
        }
    }
}

impl StyleSnapshot {
    fn interface(&self) -> WebApiInterfaceDescriptor {
        match self {
            Self::Opaque { .. } => api::CSSStyleValue::DESCRIPTOR,
            Self::Image(_) => api::CSSImageValue::DESCRIPTOR,
        }
    }

    pub(crate) fn bind<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let object = self.interface().new_instance(scope).ok()?;
        assert!(object.is_api_wrapper());
        // SAFETY: Attach to a fresh wrapper in this isolate before the pointer
        // leaves the stack. Only StyleSnapshot uses this tag.
        unsafe {
            let value = cppgc::make_garbage_collected(scope.get_cpp_heap().unwrap(), self);
            v8::Object::wrap::<NATIVE_VALUE_TAG, Self>(scope, object, &value);
        }
        Some(object)
    }

    /// Read only native data here. Finish the borrow before reentering JS.
    pub(crate) fn with<'s, R>(
        scope: &mut v8::PinScope<'s, '_>,
        instance: WebApiInstance<'s>,
        read: impl FnOnce(&Self) -> R,
    ) -> Option<R> {
        let object = instance.target();
        let name = instance.ty().name();
        if (name != api::CSSStyleValue::DESCRIPTOR.name()
            && name != api::CSSImageValue::DESCRIPTOR.name())
            || !object.is_api_wrapper()
        {
            return None;
        }
        // SAFETY: Only these exact native interfaces can carry this payload.
        // Its Local roots it throughout the call. Neither pointer nor borrow escapes.
        let value = unsafe { v8::Object::unwrap::<NATIVE_VALUE_TAG, Self>(scope, object)? };
        let value = unsafe { value.as_ref() };
        (value.interface().name() == name).then(|| read(value))
    }
}

#[cfg(test)]
mod tests;
