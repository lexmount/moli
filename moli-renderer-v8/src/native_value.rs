//! Immutable native data owned by a JS wrapper. Use a single Rust type
//! and tag even on builds where V8 does not check pointer tags.
use crate::web_api_interfaces as api;
use moli_webapi_declare::{WebApiInstance, WebApiInterfaceDescriptor};
use moli_xpath::Expression;
use std::sync;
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

enum NativeValue {
    Style(StyleSnapshot),
    XPath(sync::Arc<Expression>),
}

impl StyleSnapshot {
    pub(crate) fn bind<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        NativeValue::Style(self).bind(scope)
    }

    pub(crate) fn with<'s, R>(
        scope: &mut v8::PinScope<'s, '_>,
        instance: WebApiInstance<'s>,
        read: impl FnOnce(&Self) -> R,
    ) -> Option<R> {
        NativeValue::with(scope, instance, |value| match value {
            NativeValue::Style(style) => Some(read(style)),
            NativeValue::XPath(_) => None,
        })
    }
}

pub(crate) fn new_xpath_expression<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    expression: Expression,
) -> Option<v8::Local<'s, v8::Object>> {
    NativeValue::XPath(sync::Arc::new(expression)).bind(scope)
}

// Evaluation can reenter JS. Keep the AST alive independently of the
// wrapper so that no cppgc borrow spans that call.
pub(crate) fn xpath_expression<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<sync::Arc<Expression>> {
    NativeValue::with(scope, instance, |value| match value {
        NativeValue::XPath(expression) => Some(expression.clone()),
        NativeValue::Style(_) => None,
    })
}

// SAFETY: All variants own only native data. No V8 or cppgc edges to trace.
unsafe impl cppgc::GarbageCollected for NativeValue {
    fn trace(&self, _: &mut cppgc::Visitor) {}

    fn get_name(&self) -> &'static std::ffi::CStr {
        match self {
            Self::Style(StyleSnapshot::Opaque { .. }) => c"CSSStyleValue",
            Self::Style(StyleSnapshot::Image(_)) => c"CSSImageValue",
            Self::XPath(_) => c"XPathExpression",
        }
    }
}

impl NativeValue {
    fn interface(&self) -> WebApiInterfaceDescriptor {
        match self {
            Self::Style(StyleSnapshot::Opaque { .. }) => api::CSSStyleValue::DESCRIPTOR,
            Self::Style(StyleSnapshot::Image(_)) => api::CSSImageValue::DESCRIPTOR,
            Self::XPath(_) => api::XPathExpression::DESCRIPTOR,
        }
    }

    fn bind<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
        let object = self.interface().new_instance(scope).ok()?;
        assert!(object.is_api_wrapper());
        // SAFETY: Attach to a fresh wrapper in this isolate before the pointer
        // leaves the stack. Only NativeValue uses this tag.
        unsafe {
            let value = cppgc::make_garbage_collected(scope.get_cpp_heap().unwrap(), self);
            v8::Object::wrap::<NATIVE_VALUE_TAG, Self>(scope, object, &value);
        }
        Some(object)
    }

    /// Read only native data here. Finish the borrow before reentering JS.
    fn with<'s, R>(
        scope: &mut v8::PinScope<'s, '_>,
        instance: WebApiInstance<'s>,
        read: impl FnOnce(&Self) -> Option<R>,
    ) -> Option<R> {
        let object = instance.target();
        let name = instance.ty().name();
        if (name != api::CSSStyleValue::DESCRIPTOR.name()
            && name != api::CSSImageValue::DESCRIPTOR.name()
            && name != api::XPathExpression::DESCRIPTOR.name())
            || !object.is_api_wrapper()
        {
            return None;
        }
        // SAFETY: Only these exact native interfaces can carry this payload.
        // Its Local roots it throughout the call. Neither pointer nor borrow escapes.
        let value = unsafe { v8::Object::unwrap::<NATIVE_VALUE_TAG, Self>(scope, object)? };
        let value = unsafe { value.as_ref() };
        if value.interface().name() != name {
            return None;
        }
        read(value)
    }
}

#[cfg(test)]
mod tests;
