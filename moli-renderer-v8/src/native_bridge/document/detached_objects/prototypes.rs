use crate::web_api_interfaces;
use moli_webapi_declare::WebApiObject;

#[derive(WebApiObject)]
#[webapi(plain)]
struct DetachedBridgePrototypeDeclaration<'scope> {
    #[webapi(prototype)]
    prototype: v8::Local<'scope, v8::Object>,
}

// The interface prototype supplies @@toStringTag. Copying the tag to the
// instance hides prototype changes and adds a spurious own symbol.
pub(in crate::native_bridge::document) fn new_detached_object_with_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    prototype: v8::Local<'s, v8::Object>,
    interface: &'static str,
) -> Option<v8::Local<'s, v8::Object>> {
    let object = match interface {
        // Reuse the ordinary named or indexed handlers. The reflector slot
        // stays empty until this wrapper has a native identity.
        "HTMLDocument" | "HTMLFormElement" | "HTMLSelectElement" => {
            let runtime_ptr = crate::util::context_host_ptr_from_global_bridge(scope)?;
            unsafe { &mut *runtime_ptr }
                .native_bridge_mut()
                .node_wrapper_template(scope, interface)?
                .new_instance(scope)?
        }
        _ => moli_webapi_declare::web_api_object(scope),
    };
    DetachedBridgePrototypeDeclaration::new(prototype)
        .bind_into(scope, object)
        .ok()?;
    web_api_interfaces::initialize(scope, object, interface).ok()?;
    Some(object)
}

pub(in crate::native_bridge::document) fn new_detached_node_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    interface: &'static str,
) -> Option<v8::Local<'s, v8::Object>> {
    let prototype = crate::util::global_constructor_prototype(scope, interface)?;
    new_detached_object_with_prototype(scope, prototype, interface)
}
