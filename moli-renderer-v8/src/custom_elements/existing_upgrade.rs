use super::super::{document_runtime::DomHandle, native_bridge::PageScriptHost};
use super::construction_failure::ConstructionFailure;
use super::construction_result::FailedExistingConstructionPrototype;
use super::existing_upgrade_candidate::custom_element_wrapper_for_existing_upgrade;
use super::existing_upgrade_failure::fail_existing_custom_element_construction;
use super::existing_upgrade_invocation::upgrade_existing_custom_element_with_constructor;
use super::upgrade_eligibility::{
    UpgradeDefinition, can_upgrade_handle, upgrade_definition_for_handle,
};
use super::{
    dispatch_form_association_callback_if_needed, dispatch_form_disabled_callback_if_needed,
};

pub(super) fn upgrade_handle_if_defined(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> bool {
    let Some(definition) = upgrade_definition_for_handle(host_ptr, handle) else {
        return true;
    };
    upgrade_handle_with_definition(scope, host_ptr, handle, &definition)
}

pub(super) fn upgrade_handle_with_definition(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
    definition: &UpgradeDefinition,
) -> bool {
    let Some(constructor) = existing_upgrade_constructor(scope, host_ptr, handle, definition)
    else {
        return true;
    };
    let Some(wrapper) = custom_element_wrapper_for_existing_upgrade(scope, host_ptr, handle) else {
        return false;
    };
    upgrade_existing_custom_element_with_constructor(
        scope,
        host_ptr,
        handle,
        wrapper,
        constructor,
        definition,
        FailedExistingConstructionPrototype::PreserveCurrent,
    )
}

pub(crate) fn upgrade_handle_with_immediate_form_lifecycle_if_defined(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> bool {
    let was_upgraded = unsafe { &*host_ptr }
        .custom_elements_for_node_handle(handle)
        .is_some_and(|store| store.is_upgraded_handle(handle));
    let upgraded = upgrade_handle_if_defined(scope, host_ptr, handle);
    if upgraded
        && !was_upgraded
        && unsafe { &*host_ptr }
            .custom_elements_for_node_handle(handle)
            .is_some_and(|store| store.is_upgraded_handle(handle))
    {
        dispatch_form_association_callback_if_needed(scope, host_ptr, handle);
        dispatch_form_disabled_callback_if_needed(scope, host_ptr, handle);
    }
    upgraded
}

pub(crate) fn upgrade_element_with_wrapper_if_defined<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    wrapper: v8::Local<'s, v8::Object>,
    handle: DomHandle,
) -> bool {
    let Some(definition) = upgrade_definition_for_handle(host_ptr, handle) else {
        return true;
    };
    let Some(constructor) = existing_upgrade_constructor(scope, host_ptr, handle, &definition)
    else {
        return true;
    };
    let upgraded = upgrade_existing_custom_element_with_constructor(
        scope,
        host_ptr,
        handle,
        wrapper,
        constructor,
        &definition,
        FailedExistingConstructionPrototype::PreserveCurrent,
    );
    if upgraded {
        dispatch_form_association_callback_if_needed(scope, host_ptr, handle);
        dispatch_form_disabled_callback_if_needed(scope, host_ptr, handle);
    }
    upgraded
}

fn existing_upgrade_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
    definition: &UpgradeDefinition,
) -> Option<v8::Local<'s, v8::Function>> {
    if !can_upgrade_handle(host_ptr, handle) {
        return None;
    }
    let host = unsafe { &*host_ptr };
    let registered = host
        .custom_elements_for_registry_key(definition.registry_key)?
        .registry
        .definition(&definition.name)?;
    // A child frame's slot can be reused after a document commit.
    if !Rc::ptr_eq(&registered, &definition.definition) {
        return None;
    }
    let definition = &definition.definition;
    let constructor = definition.constructor.to_local(scope)?;
    if definition.disables_shadow && host.dom_host().shadow_root_handle(handle).is_some() {
        fail_existing_custom_element_construction(
            scope,
            host_ptr,
            handle,
            constructor,
            ConstructionFailure::NotSupported(
                "Custom element definition disabled shadow on an element with a shadow root",
            ),
            FailedExistingConstructionPrototype::PreserveCurrent,
        );
        return None;
    }
    Some(constructor)
}
use std::rc::Rc;
