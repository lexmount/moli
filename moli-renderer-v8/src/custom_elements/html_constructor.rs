use super::element_state::{
    create_element_with_owner_document, set_dom_custom_element_is_name,
    set_dom_custom_element_state,
};
use super::html_constructor_prototype::{
    receiver_prototype_chain_contains_constructor_prototype, set_wrapper_html_constructor_prototype,
};
use super::{CustomElementRegistryAssociation, CustomElementRegistryKey};
use crate::context_bootstrap::child_browsing_context_handle_for_current_realm_scope;
use crate::dom::{native::CustomElementState, native::html_element_interface_name};

use super::super::{
    document_runtime::DomHandle,
    native_bridge::PageScriptHost,
    util::{receiver_uses_new_target_realm_object_fallback, v8_string},
};

pub(crate) enum HtmlConstructorTarget {
    Pending,
    NewElement(RegisteredHtmlConstructor),
}

pub(crate) struct RegisteredHtmlConstructor {
    registry_key: CustomElementRegistryKey,
    owner_document: DomHandle,
    realm_registry_key: CustomElementRegistryKey,
    name: String,
    extends_local_name: Option<String>,
}

pub(crate) fn create_element_from_registered_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    constructor: v8::Local<'s, v8::Function>,
    active_constructor_name: &str,
    receiver: v8::Local<'s, v8::Object>,
    definition: RegisteredHtmlConstructor,
) -> Option<v8::Local<'s, v8::Object>> {
    let RegisteredHtmlConstructor {
        registry_key,
        owner_document,
        realm_registry_key,
        name: definition_name,
        extends_local_name,
    } = definition;
    let receiver_uses_object_fallback =
        receiver_uses_new_target_realm_object_fallback(scope, receiver, constructor.into());
    let receiver_inherits_active_interface =
        receiver_prototype_chain_contains_constructor_prototype(
            scope,
            host_ptr,
            realm_registry_key,
            receiver,
            active_constructor_name,
        );
    if !receiver_inherits_active_interface {
        if !receiver_uses_object_fallback
            && extends_local_name.is_none()
            && active_constructor_name == "HTMLElement"
        {
            // This fallback has the author's prototype but no native element.
            // Do not expose the provisional HTMLElement template to V8 signatures.
            let prototype = receiver.get_prototype(scope)?;
            return Some(v8::Object::with_prototype_and_properties(
                scope,
                prototype,
                &[],
                &[],
            ));
        }
        if !receiver_uses_object_fallback {
            return None;
        }
    }
    let local_name = extends_local_name
        .clone()
        .unwrap_or_else(|| definition_name.clone());
    let handle = create_element_with_owner_document(host_ptr, owner_document, &local_name)?;
    if registry_key != realm_registry_key {
        unsafe { &mut *host_ptr }.set_custom_element_registry_association(
            handle,
            CustomElementRegistryAssociation::Registry(registry_key),
        );
    }
    if definition_name != local_name {
        set_dom_custom_element_is_name(host_ptr, handle, &definition_name);
    }
    let wrapper = unsafe { &mut *host_ptr }
        .native_bridge_mut()
        .wrap_handle(scope, host_ptr, handle)?;
    set_wrapper_html_constructor_prototype(
        scope,
        wrapper,
        receiver,
        constructor,
        active_constructor_name,
    );
    unsafe { &mut *host_ptr }
        .custom_elements_mut_for_registry_key(registry_key)
        .mark_upgraded_handle(handle, &definition_name);
    set_dom_custom_element_state(host_ptr, handle, CustomElementState::Custom);
    Some(wrapper)
}

pub(crate) fn html_constructor_target(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    constructor: v8::Local<'_, v8::Function>,
    active_constructor_name: &str,
) -> Option<HtmlConstructorTarget> {
    let host = unsafe { &*host_ptr };
    let pending = host.pending_custom_element_html_constructor(scope, constructor);
    if pending.is_none()
        && is_active_builtin_constructor(scope, active_constructor_name, constructor)
    {
        return None;
    }
    let active_registry = pending.and_then(|pending| match pending.active_registry {
        CustomElementRegistryAssociation::Registry(key) => Some(key),
        CustomElementRegistryAssociation::Null => None,
    });
    if let (Some(pending), Some(active_registry)) = (pending, active_registry)
        && active_registry == pending.definition_registry
    {
        return (pending.interface == active_constructor_name)
            .then_some(HtmlConstructorTarget::Pending);
    }

    // Without an active registry, HTML constructors look in their own Window's
    // document. A pending upgrade can still use that definition after adoption
    // into a document whose registry is null.
    let owner_document = match child_browsing_context_handle_for_current_realm_scope(scope) {
        Some(child_handle) => host.child_browsing_context_document_handle(child_handle)?,
        None => host.dom_host().document_handle(),
    };
    let CustomElementRegistryAssociation::Registry(realm_registry_key) =
        host.effective_custom_element_registry_association(owner_document)
    else {
        return None;
    };
    let registry_key = active_registry.unwrap_or(realm_registry_key);
    if let Some(pending) = pending
        && registry_key == pending.definition_registry
    {
        return (pending.interface == active_constructor_name)
            .then_some(HtmlConstructorTarget::Pending);
    }

    // An adopted element can select a different definition for the same
    // constructor. Its own construction stack does not contain this element.
    let (name, extends_local_name) = match host.custom_elements_for_registry_key(registry_key) {
        Some(store) => store.definition_for_constructor(scope, constructor)?,
        None => host
            .custom_element_registry_bindings
            .as_ref()?
            .data(registry_key)?
            .definition_for_constructor(scope, constructor)?,
    };
    (registered_constructor_interface(extends_local_name.as_deref()) == active_constructor_name)
        .then_some(HtmlConstructorTarget::NewElement(
            RegisteredHtmlConstructor {
                registry_key,
                owner_document,
                realm_registry_key,
                name,
                extends_local_name,
            },
        ))
}

fn is_active_builtin_constructor(
    scope: &mut v8::PinScope<'_, '_>,
    active_constructor_name: &str,
    constructor: v8::Local<'_, v8::Function>,
) -> bool {
    let global = scope.get_current_context().global(scope);
    let Some(active_name) = v8_string(scope, active_constructor_name) else {
        return false;
    };
    global
        .get(scope, active_name.into())
        .is_some_and(|active| active.strict_equals(constructor.into()))
}

pub(super) fn registered_constructor_interface(extends_local_name: Option<&str>) -> &'static str {
    extends_local_name.map_or("HTMLElement", html_element_interface_name)
}
