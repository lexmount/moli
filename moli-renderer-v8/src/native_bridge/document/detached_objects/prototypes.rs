use super::*;
use crate::web_api_interfaces;
use moli_webapi_declare::WebApiObject;

#[derive(WebApiObject)]
#[webapi(plain)]
struct DetachedBridgePrototypeDeclaration<'scope> {
    #[webapi(prototype)]
    prototype: v8::Local<'scope, v8::Object>,
}

#[derive(WebApiObject)]
#[webapi(plain, scope_lifetime = 'scope)]
struct DetachedObjectWithPrototypeDeclaration<'scope, 'tag> {
    #[webapi(prototype)]
    prototype: v8::Local<'scope, v8::Object>,

    #[webapi(to_string_tag)]
    to_string_tag: Option<&'tag str>,
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct DetachedObjectTagDeclaration {
    #[webapi(to_string_tag)]
    to_string_tag: String,
}

pub(in crate::native_bridge::document) use crate::util::global_constructor_prototype;

#[derive(Clone, Copy)]
pub(in crate::native_bridge::document) enum DetachedPrototype {
    Element,
    DocumentType,
    ShadowRoot,
}

impl DetachedPrototype {
    pub(in crate::native_bridge::document) fn get<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let (interface, slot) = match self {
            Self::Element => ("Element", "__detachedElementPrototype"),
            Self::DocumentType => ("DocumentType", "__detachedDocumentTypePrototype"),
            Self::ShadowRoot => ("ShadowRoot", "__detachedShadowRootPrototype"),
        };
        // Cache on the current realm's bridge. Author code may have changed
        // global bindings or Object.prototype before the first detached node.
        let bridge = global_bridge_object(scope)?;
        if let Some(prototype) = moli_v8_util::get_private_object(scope, bridge, slot) {
            return Some(prototype);
        }
        let parent =
            crate::context_bootstrap::ensure_intrinsic_interface_prototype(scope, interface)
                .ok()?;
        let prototype = DetachedBridgePrototypeDeclaration::new(parent)
            .bind(scope)
            .ok()?;
        crate::native_bridge::document::detached_install::install_detached_node_methods(
            scope, prototype, self,
        );
        set_private_value(scope, bridge, slot, prototype.into());
        Some(prototype)
    }
}

pub(in crate::native_bridge::document) fn set_string_tag<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    tag: &str,
) {
    let _ = DetachedObjectTagDeclaration::new(tag.to_owned()).initialize(scope, object);
}

pub(in crate::native_bridge::document) fn new_detached_object_with_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: DetachedPrototype,
    to_string_tag: Option<&'static str>,
) -> Option<v8::Local<'s, v8::Object>> {
    let prototype = prototype.get(scope)?;
    let object = moli_webapi_declare::web_api_object(scope);
    DetachedObjectWithPrototypeDeclaration::new(prototype, to_string_tag)
        .bind_into(scope, object)
        .ok()?;
    if let Some(interface) = to_string_tag {
        web_api_interfaces::initialize(scope, object, interface).ok()?;
    }
    Some(object)
}

pub(in crate::native_bridge::document) fn new_detached_node_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    interface: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let prototype = global_constructor_prototype(scope, interface)?;
    let object = moli_webapi_declare::web_api_object(scope);
    DetachedBridgePrototypeDeclaration::new(prototype)
        .bind_into(scope, object)
        .ok()?;
    web_api_interfaces::initialize(scope, object, interface).ok()?;
    Some(object)
}
