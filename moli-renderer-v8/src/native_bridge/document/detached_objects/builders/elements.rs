use super::*;
use crate::util::{context_host_ptr_from_global_bridge, v8str};
use crate::{
    context_bootstrap::ensure_intrinsic_interface_prototype, custom_elements,
    dom::native::CustomElementState,
};

fn element_interface_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_document: v8::Local<'s, v8::Object>,
    constructor_name: Option<&str>,
    html_like: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(constructor_name) = constructor_name
        && let Some(prototype) =
            owner_document_constructor_prototype(scope, owner_document, constructor_name)
                .or_else(|| ensure_intrinsic_interface_prototype(scope, constructor_name).ok())
    {
        return Some(prototype);
    }
    if html_like {
        owner_document_constructor_prototype(scope, owner_document, "HTMLElement")
            .or_else(|| ensure_intrinsic_interface_prototype(scope, "HTMLElement").ok())
            .or_else(|| ensure_intrinsic_interface_prototype(scope, "Element").ok())
    } else {
        owner_document_constructor_prototype(scope, owner_document, "Element")
            .or_else(|| ensure_intrinsic_interface_prototype(scope, "Element").ok())
    }
}

fn owner_document_constructor_prototype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_document: v8::Local<'s, v8::Object>,
    constructor_name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let default_view = owner_document.get(scope, v8str(scope, "defaultView").into())?;
    if default_view.is_null_or_undefined() {
        return None;
    }
    let default_view = v8::Local::<v8::Object>::try_from(default_view).ok()?;
    let context = default_view.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    ensure_intrinsic_interface_prototype(scope, constructor_name).ok()
}

pub(in crate::native_bridge::document) fn build_detached_element_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_document: v8::Local<'s, v8::Object>,
    qualified_name: &str,
    namespace_uri: Option<String>,
    document_kind: &str,
    split_qualified_name: bool,
    is_name: Option<&str>,
    registry_association: Option<custom_elements::CustomElementRegistryAssociation>,
) -> Option<v8::Local<'s, v8::Object>> {
    let qualified = qualified_name.to_owned();
    let (prefix, local_name_raw) = if split_qualified_name {
        qualified_name_parts(&qualified)
    } else {
        (None, qualified.clone())
    };
    let namespace_uri = normalize_namespace(namespace_uri);
    let html_like = document_kind == "html" && namespace_uri.as_deref() == Some(XHTML_NS);
    let local_name = if html_like && !split_qualified_name {
        local_name_raw.to_ascii_lowercase()
    } else {
        local_name_raw
    };
    let html_interface_like = namespace_uri.as_deref() == Some(XHTML_NS);
    let prototype_name = match namespace_uri.as_deref() {
        Some(XHTML_NS) => Some(crate::dom::native::html_element_interface_name(&local_name)),
        Some(SVG_NS) => Some(crate::dom::native::svg_element_interface_name(&local_name)),
        Some(crate::native_bridge::document::MATHML_NS) => Some(
            crate::dom::native::mathml_element_interface_name(&local_name),
        ),
        _ => None,
    };
    let node_name = if html_like {
        qualified.to_ascii_uppercase()
    } else {
        qualified.clone()
    };
    let prototype =
        element_interface_prototype(scope, owner_document, prototype_name, html_interface_like)
            .or_else(|| DetachedPrototype::Element.get(scope))?;
    let object =
        new_detached_object_with_prototype(scope, prototype, prototype_name.unwrap_or("Element"))?;
    let state = new_detached_state_object(scope, "element", 1, &node_name)?;
    let _ = state.set(
        scope,
        v8str(scope, "ownerDocument").into(),
        owner_document.into(),
    );
    let _ = state.set(
        scope,
        v8str(scope, "localName").into(),
        v8_string(scope, &local_name)?.into(),
    );
    let namespace_value = match namespace_uri.as_deref() {
        Some(value) => v8_string(scope, value)?.into(),
        None => v8::null(scope).into(),
    };
    let _ = state.set(scope, v8str(scope, "namespaceURI").into(), namespace_value);
    let prefix_value = match prefix.as_deref() {
        Some(value) => v8_string(scope, value)?.into(),
        None => v8::null(scope).into(),
    };
    let _ = state.set(scope, v8str(scope, "prefix").into(), prefix_value);
    let _ = state.set(
        scope,
        v8str(scope, "qualifiedName").into(),
        v8_string(scope, &qualified)?.into(),
    );
    let _ = state.set(
        scope,
        v8str(scope, "documentKind").into(),
        v8_string(scope, document_kind)?.into(),
    );
    let attributes = new_map_object(scope);
    let _ = state.set(scope, v8str(scope, "attributes").into(), attributes.into());
    let namespace_attributes = new_map_object(scope);
    let _ = state.set(
        scope,
        v8str(scope, "namespaceAttributes").into(),
        namespace_attributes.into(),
    );
    define_detached_state(scope, object, state);
    let mut native_handle = None;
    if let Some(runtime_ptr) = context_host_ptr_from_global_bridge(scope)
        && let Some(owner_document_handle) = detached_native_handle(scope, owner_document)
    {
        let handle = if split_qualified_name {
            unsafe { &mut *runtime_ptr }.create_element_ns(namespace_uri.as_deref(), &qualified)?
        } else {
            unsafe { &mut *runtime_ptr }
                .dom_host_mut()
                .create_element_with_parts(namespace_uri.as_deref(), prefix.as_deref(), &local_name)
        };
        let _ = initialize_new_detached_native_node_owner_document(
            runtime_ptr,
            owner_document_handle,
            handle,
        );
        if let Some(is_name) = is_name {
            let runtime = unsafe { &mut *runtime_ptr };
            let _ = runtime
                .dom_host_mut()
                .set_custom_element_is_name(handle, Some(is_name.to_owned()));
            if namespace_uri.as_deref() == Some(XHTML_NS)
                && runtime
                    .dom_host_mut()
                    .set_custom_element_state(handle, CustomElementState::Undefined)
            {
                runtime.note_style_subtree_context_change(handle);
            }
        }
        let effective_registry_association = registry_association.unwrap_or_else(|| {
            unsafe { &*runtime_ptr }
                .effective_custom_element_registry_association(owner_document_handle)
        });
        unsafe { &mut *runtime_ptr }
            .set_custom_element_registry_association(handle, effective_registry_association);
        define_detached_native_handle(scope, object, handle);
        native_handle = Some((runtime_ptr, handle));
    }
    // Upgrade only after storing the detached state and handle. The HTML
    // constructor can access inherited DOM members on this wrapper immediately.
    if let Some((runtime_ptr, handle)) = native_handle {
        let _ = custom_elements::upgrade_element_with_wrapper_if_defined(
            scope,
            runtime_ptr,
            object,
            handle,
        );
    }

    Some(object)
}
