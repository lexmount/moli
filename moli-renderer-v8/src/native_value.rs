//! Immutable native data owned by a JS wrapper. Use a single Rust type
//! and tag even on builds where V8 does not check pointer tags.
use crate::{context_bootstrap::IntrinsicInterface, web_api_interfaces as api};
use moli_webapi_declare::{WebApiInstance, WebApiInterfaceDescriptor};
use moli_xpath::Expression;
use std::{rc::Rc, sync};
use style::moli_declaration_block::{OpaqueValue, TypedColor};
use style::servo_arc::Arc;
use style::typed_om::ImageValue;
use v8::cppgc;

pub(crate) enum StyleSnapshot {
    Opaque {
        property: style::Atom,
        value: Arc<OpaqueValue>,
    },
    Image(Arc<ImageValue>),
}

enum NativeValue {
    Style(StyleSnapshot),
    Color(&'static WebApiInterfaceDescriptor, Arc<TypedColor>),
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
        let name = instance.ty().name();
        if name != api::CSSStyleValue::DESCRIPTOR.name()
            && name != api::CSSImageValue::DESCRIPTOR.name()
        {
            return None;
        }
        NativeValue::with(scope, instance, |value| match value {
            NativeValue::Style(style) => Some(read(style)),
            _ => None,
        })
    }
}

/// An unobserved color can be written without allocating its CSSMathValue
/// objects. Once exposed, the JS components hold all subsequent edits.
pub(crate) fn new_parsed_color<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    interface: &'static WebApiInterfaceDescriptor,
    value: TypedColor,
) -> Option<v8::Local<'s, v8::Object>> {
    debug_assert_eq!(
        interface.parent_name(),
        Some(api::CSSColorValue::DESCRIPTOR.name())
    );
    NativeValue::Color(interface, Arc::new(value)).bind(scope)
}

pub(crate) fn parsed_color<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<Arc<TypedColor>> {
    if !instance.implements(scope, api::CSSColorValue::DESCRIPTOR) {
        return None;
    }
    NativeValue::with(scope, instance, |value| match value {
        NativeValue::Color(_, color) => Some(color.clone()),
        _ => None,
    })
}

/// The installer reports when all components have been installed. Failed
/// and partial reads leave the native source available for later channels.
pub(crate) fn materialize_parsed_color<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    install: impl FnOnce(&mut v8::PinScope<'s, '_>, &TypedColor) -> Option<(R, bool)>,
) -> Option<R> {
    let source = parsed_color(scope, instance)?;
    let (result, complete) = install(scope, &source)?;
    if !complete {
        return Some(result);
    }
    instance.clear_native_payload::<NativeValue>(scope)?;
    Some(result)
}

// Keep the allocation proof with the isolate's template. Every realm
// still installs its own prototype before an expression is created.
struct ExpressionFactory {
    interface: IntrinsicInterface,
    objects: moli_webapi_declare::WebApiObjectTemplate,
}

impl ExpressionFactory {
    fn current(scope: &mut v8::PinScope<'_, '_>) -> Option<Rc<Self>> {
        if let Some(factory) = scope.get_slot::<Rc<Self>>() {
            return Some(factory.clone());
        }
        let descriptor = api::XPathExpression::DESCRIPTOR;
        let (template, interface) = IntrinsicInterface::template(scope, descriptor.name()).ok()?;
        let factory = Rc::new(Self {
            interface,
            objects: moli_webapi_declare::WebApiObjectTemplate::new(
                v8::Global::new(scope, template),
                descriptor,
            ),
        });
        scope.set_slot(factory.clone());
        Some(factory)
    }
}

pub(crate) fn new_xpath_expression<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    expression: Expression,
) -> Option<v8::Local<'s, v8::Object>> {
    let value = NativeValue::XPath(sync::Arc::new(expression));
    let Some(factory) = ExpressionFactory::current(scope) else {
        // Standalone embedders may only provide an intrinsic resolver.
        return value.bind(scope);
    };
    factory.interface.ensure_ready(scope).ok()?;
    factory.objects.new_instance_with_payload(scope, value).ok()
}

// Evaluation can reenter JS. Keep the AST alive independently of the
// wrapper so that no cppgc borrow spans that call.
pub(crate) fn xpath_expression<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<sync::Arc<Expression>> {
    if instance.ty().name() != api::XPathExpression::DESCRIPTOR.name() {
        return None;
    }
    NativeValue::with(scope, instance, |value| match value {
        NativeValue::XPath(expression) => Some(expression.clone()),
        _ => None,
    })
}

// SAFETY: All variants own only native data. No V8 or cppgc edges to trace.
unsafe impl cppgc::GarbageCollected for NativeValue {
    fn trace(&self, _: &mut cppgc::Visitor) {}

    fn get_name(&self) -> &'static std::ffi::CStr {
        match self {
            Self::Style(StyleSnapshot::Opaque { .. }) => c"CSSStyleValue",
            Self::Style(StyleSnapshot::Image(_)) => c"CSSImageValue",
            Self::Color(..) => c"CSSColorValue",
            Self::XPath(_) => c"XPathExpression",
        }
    }
}

impl NativeValue {
    fn interface(&self) -> WebApiInterfaceDescriptor {
        match self {
            Self::Style(StyleSnapshot::Opaque { .. }) => api::CSSStyleValue::DESCRIPTOR,
            Self::Style(StyleSnapshot::Image(_)) => api::CSSImageValue::DESCRIPTOR,
            Self::Color(interface, _) => **interface,
            Self::XPath(_) => api::XPathExpression::DESCRIPTOR,
        }
    }

    fn bind<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
        self.interface().new_instance_with_payload(scope, self).ok()
    }

    /// Read only native data here. Finish the borrow before reentering JS.
    fn with<'s, R>(
        scope: &mut v8::PinScope<'s, '_>,
        instance: WebApiInstance<'s>,
        read: impl FnOnce(&Self) -> Option<R>,
    ) -> Option<R> {
        // Both factories commit the payload with its own descriptor.
        // The binding checks the current ID and hides any earlier payload
        // after refinement, including from a previously resolved instance.
        instance.with_native_payload(scope, |value: &Self| {
            debug_assert_eq!(value.interface().name(), instance.ty().name());
            read(value)
        })?
    }
}

#[cfg(test)]
mod tests;
