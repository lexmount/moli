//! Immutable native data owned by a JS wrapper. Use a single Rust type
//! and tag even on builds where V8 does not check pointer tags.
use crate::{document_runtime::DomHandle, web_api_interfaces as api};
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
    NodeList(sync::Arc<[DomHandle]>),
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
            NativeValue::XPath(_) | NativeValue::NodeList(_) => None,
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
        NativeValue::Style(_) | NativeValue::NodeList(_) => None,
    })
}

/// The indexed NodeList template supplies the Web IDL brand and interceptors.
/// The payload contains only native IDs. A future native node sweep must
/// account for live snapshots even before JS first reads an index.
pub(crate) fn new_node_list_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    template: &v8::ObjectTemplate,
    handles: Option<sync::Arc<[DomHandle]>>,
) -> v8::Local<'s, v8::Object> {
    let wrapper = template
        .new_instance(scope)
        .expect("failed to instantiate handle-backed static NodeList wrapper");
    // Mutation records have two distinct lists even when both are empty.
    // Only multi-node snapshots need a backing allocation.
    if let Some(handles) = handles {
        NativeValue::NodeList(handles).attach(scope, wrapper);
    }
    wrapper
}

/// Indexed interceptors receive the actual holder of our template, even for
/// inherited access. Other entry points must resolve the Web IDL receiver.
#[derive(Clone, Copy)]
pub(crate) struct NodeListReceiver<'s> {
    object: v8::Local<'s, v8::Object>,
    indexed_holder: bool,
}

impl<'s> From<v8::Local<'s, v8::Object>> for NodeListReceiver<'s> {
    fn from(object: v8::Local<'s, v8::Object>) -> Self {
        Self {
            object,
            indexed_holder: false,
        }
    }
}

impl<'s> NodeListReceiver<'s> {
    /// # Safety
    /// Only the indexed NodeList template's interceptors may use this.
    pub(crate) unsafe fn indexed(args: &v8::PropertyCallbackArguments<'s>) -> Self {
        Self {
            object: args.holder(),
            indexed_holder: true,
        }
    }

    pub(crate) fn object(self) -> v8::Local<'s, v8::Object> {
        self.object
    }

    pub(crate) fn with_snapshot<R>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        read: impl FnOnce(&sync::Arc<[DomHandle]>) -> R,
    ) -> Option<R> {
        let read = |value: &NativeValue| match value {
            NativeValue::NodeList(handles) => Some(read(handles)),
            NativeValue::Style(_) | NativeValue::XPath(_) => None,
        };
        if self.indexed_holder {
            let name = api::NodeList::DESCRIPTOR.name();
            debug_assert_eq!(
                WebApiInstance::from_object(scope, self.object).map(|i| i.ty().name()),
                Some(name)
            );
            NativeValue::with_branded(scope, self.object, name, read)
        } else {
            let instance = WebApiInstance::from_object(scope, self.object)?;
            NativeValue::with(scope, instance, read)
        }
    }
}

// SAFETY: All variants own only native data. No V8 or cppgc edges to trace.
unsafe impl cppgc::GarbageCollected for NativeValue {
    fn trace(&self, _: &mut cppgc::Visitor) {}

    fn get_name(&self) -> &'static std::ffi::CStr {
        match self {
            Self::Style(StyleSnapshot::Opaque { .. }) => c"CSSStyleValue",
            Self::Style(StyleSnapshot::Image(_)) => c"CSSImageValue",
            Self::XPath(_) => c"XPathExpression",
            Self::NodeList(_) => c"NodeList",
        }
    }
}

impl NativeValue {
    fn interface(&self) -> WebApiInterfaceDescriptor {
        match self {
            Self::Style(StyleSnapshot::Opaque { .. }) => api::CSSStyleValue::DESCRIPTOR,
            Self::Style(StyleSnapshot::Image(_)) => api::CSSImageValue::DESCRIPTOR,
            Self::XPath(_) => api::XPathExpression::DESCRIPTOR,
            Self::NodeList(_) => api::NodeList::DESCRIPTOR,
        }
    }

    fn bind<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
        let object = self.interface().new_instance(scope).ok()?;
        self.attach(scope, object);
        Some(object)
    }

    fn attach<'s>(self, scope: &mut v8::PinScope<'s, '_>, object: v8::Local<'s, v8::Object>) {
        assert!(object.is_api_wrapper());
        // SAFETY: Attach to a fresh wrapper in this isolate before the pointer
        // leaves the stack. Only NativeValue uses this tag.
        unsafe {
            let value = cppgc::make_garbage_collected(scope.get_cpp_heap().unwrap(), self);
            v8::Object::wrap::<NATIVE_VALUE_TAG, Self>(scope, object, &value);
        }
    }

    /// Read only native data here. Finish the borrow before reentering JS.
    fn with<'s, R>(
        scope: &mut v8::PinScope<'s, '_>,
        instance: WebApiInstance<'s>,
        read: impl FnOnce(&Self) -> Option<R>,
    ) -> Option<R> {
        let object = instance.target();
        let name = instance.ty().name();
        Self::with_branded(scope, object, name, read)
    }

    fn with_branded<'s, R>(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
        name: &str,
        read: impl FnOnce(&Self) -> Option<R>,
    ) -> Option<R> {
        if (name != api::CSSStyleValue::DESCRIPTOR.name()
            && name != api::CSSImageValue::DESCRIPTOR.name()
            && name != api::XPathExpression::DESCRIPTOR.name()
            && name != api::NodeList::DESCRIPTOR.name())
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
