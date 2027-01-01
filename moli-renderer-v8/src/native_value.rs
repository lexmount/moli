//! Native payloads owned and traced through the Web API wrapper binding.
use crate::{context_bootstrap::IntrinsicInterface, web_api_interfaces as api};
use moli_webapi_declare::{WebApiInstance, WebApiInterfaceDescriptor};
use moli_xpath::Expression;
use std::{cell::OnceCell, rc::Rc, sync};
use style::moli_declaration_block::{OpaqueValue, TypedColor};
use style::servo_arc::Arc;
use style::typed_om::ImageValue;
use style_traits::ToCss;
use v8::cppgc;

pub(crate) enum StyleSnapshot {
    Opaque {
        property: style::Atom,
        value: Arc<OpaqueValue>,
    },
    Image(Arc<ImageValue>),
}

enum NativeValue {
    Color(&'static WebApiInterfaceDescriptor, Arc<TypedColor>),
    XPath(sync::Arc<Expression>),
}

// A CSS snapshot stays immutable for the lifetime of its wrapper.
// Keep any serialized text on their private binding, outside the allocation
// used for mutable colors, XPath expressions and shared DOM identities.
struct BoundStyle {
    snapshot: StyleSnapshot,
    text: sync::OnceLock<Option<String>>,
}

// SAFETY: Both the immutable snapshot and its text contain only native data.
unsafe impl cppgc::GarbageCollected for BoundStyle {
    fn trace(&self, _: &mut cppgc::Visitor) {}

    fn get_name(&self) -> &'static std::ffi::CStr {
        match self.snapshot {
            StyleSnapshot::Opaque { .. } => c"CSSStyleValue",
            StyleSnapshot::Image(_) => c"CSSImageValue",
        }
    }
}

impl StyleSnapshot {
    pub(crate) fn bind<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let factories = PayloadFactories::current(scope);
        let factory = match self {
            Self::Opaque { .. } => &factories.style,
            Self::Image(_) => &factories.image,
        };
        factory.bind(
            scope,
            BoundStyle {
                snapshot: self,
                text: sync::OnceLock::new(),
            },
        )
    }

    fn with_binding<'s, R>(
        scope: &v8::PinScope<'s, '_>,
        instance: WebApiInstance<'s>,
        read: impl FnOnce(&BoundStyle) -> R,
    ) -> Option<R> {
        let name = instance.ty().name();
        if name != api::CSSStyleValue::DESCRIPTOR.name()
            && name != api::CSSImageValue::DESCRIPTOR.name()
        {
            return None;
        }
        instance.with_native_payload(scope, read)
    }

    pub(crate) fn with<'s, R>(
        scope: &v8::PinScope<'s, '_>,
        instance: WebApiInstance<'s>,
        read: impl FnOnce(&Self) -> R,
    ) -> Option<R> {
        Self::with_binding(scope, instance, |binding| read(&binding.snapshot))
    }

    pub(crate) fn with_text<'s, R>(
        scope: &v8::PinScope<'s, '_>,
        instance: WebApiInstance<'s>,
        read: impl FnOnce(Option<&str>) -> R,
    ) -> Option<R> {
        Self::with_binding(scope, instance, |binding| {
            let text = binding.text.get_or_init(|| match &binding.snapshot {
                Self::Opaque { value, .. } => value.css_text(),
                Self::Image(image) => Some(image.to_css_string()),
            });
            read(text.as_deref())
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
struct PayloadTemplate {
    interface: IntrinsicInterface,
    objects: moli_webapi_declare::WebApiObjectTemplate,
}

// The isolate owns the template and its allocation proof. Only the current
// realm can supply the prototype, and only the current wrapper owns the value.
struct PayloadFactory {
    descriptor: WebApiInterfaceDescriptor,
    template: OnceCell<PayloadTemplate>,
}

impl PayloadFactory {
    fn new(descriptor: WebApiInterfaceDescriptor) -> Self {
        Self {
            descriptor,
            template: OnceCell::new(),
        }
    }

    fn bind<'s, T: cppgc::GarbageCollected + 'static>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        value: T,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let template = match self.template.get() {
            Some(template) => template,
            None => {
                let Ok((object, interface)) =
                    IntrinsicInterface::template(scope, self.descriptor.name())
                else {
                    // Standalone embedders may only provide an intrinsic resolver.
                    return self.descriptor.new_instance_with_payload(scope, value).ok();
                };
                self.template.get_or_init(|| PayloadTemplate {
                    interface,
                    objects: moli_webapi_declare::WebApiObjectTemplate::new(
                        v8::Global::new(scope, object),
                        self.descriptor,
                    ),
                })
            }
        };
        template.interface.ensure_ready(scope).ok()?;
        template
            .objects
            .new_instance_with_payload(scope, value)
            .ok()
    }
}

struct PayloadFactories {
    style: PayloadFactory,
    image: PayloadFactory,
    expression: PayloadFactory,
}

impl PayloadFactories {
    fn current(scope: &mut v8::PinScope<'_, '_>) -> Rc<Self> {
        if let Some(factories) = scope.get_slot::<Rc<Self>>() {
            return factories.clone();
        }
        let factories = Rc::new(Self {
            style: PayloadFactory::new(api::CSSStyleValue::DESCRIPTOR),
            image: PayloadFactory::new(api::CSSImageValue::DESCRIPTOR),
            expression: PayloadFactory::new(api::XPathExpression::DESCRIPTOR),
        });
        scope.set_slot(factories.clone());
        factories
    }
}

pub(crate) fn new_xpath_expression<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    expression: Expression,
) -> Option<v8::Local<'s, v8::Object>> {
    let value = NativeValue::XPath(sync::Arc::new(expression));
    PayloadFactories::current(scope)
        .expression
        .bind(scope, value)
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
            Self::Color(..) => c"CSSColorValue",
            Self::XPath(_) => c"XPathExpression",
        }
    }
}

impl NativeValue {
    fn interface(&self) -> WebApiInterfaceDescriptor {
        match self {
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
