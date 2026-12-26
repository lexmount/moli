//! An immutable snapshot owned by a base CSSStyleValue wrapper.
use crate::web_api_interfaces;
use moli_webapi_declare::WebApiInstance;
use style::moli_declaration_block::OpaqueValue;
use style::servo_arc::Arc;
use v8::cppgc;

// Reserved for Snapshot on Moli's V8 heap.
const SNAPSHOT_TAG: u16 = 1;

pub(super) struct Snapshot {
    pub property: style::Atom,
    pub value: Arc<OpaqueValue>,
}

// SAFETY: Only native Stylo data. There are no V8 or cppgc edges to trace.
unsafe impl cppgc::GarbageCollected for Snapshot {
    fn trace(&self, _: &mut cppgc::Visitor) {}

    fn get_name(&self) -> &'static std::ffi::CStr {
        c"CSSStyleValue"
    }
}

pub(super) fn bind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: &str,
    value: OpaqueValue,
) -> v8::Local<'s, v8::Object> {
    let object = moli_webapi::css_values::new_style_value(scope);
    assert!(object.is_api_wrapper());
    let snapshot = Snapshot {
        property: property.into(),
        value: Arc::new(value),
    };
    // SAFETY: Keep the pointer on the stack until attached to the fresh
    // wrapper. Both objects belong to this isolate, and this tag is unique.
    unsafe {
        let value = cppgc::make_garbage_collected(scope.get_cpp_heap().unwrap(), snapshot);
        v8::Object::wrap::<SNAPSHOT_TAG, Snapshot>(scope, object, &value);
    }
    object
}

pub(super) fn with_snapshot<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    read: impl FnOnce(&Snapshot) -> R,
) -> Option<R> {
    // Some V8 builds do not check pointer tags. Only the exact native
    // interface above can own this payload, never a subclass or a JS fake.
    let object = instance.target();
    if instance.ty().name() != web_api_interfaces::CSSStyleValue::DESCRIPTOR.name()
        || !object.is_api_wrapper()
    {
        return None;
    }
    // SAFETY: The wrapper is rooted by its Local throughout the call. The
    // pointer stays on the stack and the borrow cannot escape the callback.
    let snapshot = unsafe { v8::Object::unwrap::<SNAPSHOT_TAG, Snapshot>(scope, object)? };
    Some(read(unsafe { snapshot.as_ref() }))
}
