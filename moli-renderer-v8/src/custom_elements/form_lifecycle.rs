use super::element_state::is_form_associated_custom_element_handle;
use super::reaction_types::FormStateRestoreMode;
use super::reactions::{
    CustomElementReaction, enqueue_custom_element_reaction, with_custom_element_reaction_scope,
};

use super::super::{
    document_runtime::DomHandle,
    native_bridge::{
        PageScriptHost,
        element::{form_associated_form_owner, form_control_is_effectively_disabled},
    },
};

pub(crate) fn enqueue_form_association_callback_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> bool {
    if !unsafe { &*host_ptr }
        .custom_elements_for_node_handle(handle)
        .is_some_and(|store| store.is_upgraded_handle(handle))
    {
        return false;
    }
    if !is_form_associated_custom_element_handle(unsafe { &*host_ptr }, handle) {
        return false;
    }

    let current_form = form_associated_form_owner(unsafe { &*host_ptr }, handle);
    update_form_owner(scope, host_ptr, handle, current_form)
}

fn update_form_owner(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
    current_form: Option<DomHandle>,
) -> bool {
    let previous_form = unsafe { &*host_ptr }
        .custom_elements_for_node_handle(handle)
        .and_then(|store| store.form_association_state(handle));
    if previous_form.is_none() && current_form.is_none() {
        return false;
    }
    if previous_form == Some(current_form) {
        return false;
    }

    unsafe { &mut *host_ptr }
        .custom_elements_mut_for_node_handle(handle)
        .set_form_association_state(handle, current_form);
    // Association changes affect the schema even without a JS callback.
    for form in previous_form.flatten().into_iter().chain(current_form) {
        crate::context_bootstrap::web_mcp::note_form_owner(unsafe { &mut *host_ptr }, form);
    }
    if unsafe { &*host_ptr }
        .custom_elements_for_node_handle(handle)
        .and_then(|store| store.form_associated_callback_for_handle(scope, host_ptr, handle))
        .is_none()
    {
        return false;
    }
    enqueue_custom_element_reaction(
        scope,
        host_ptr,
        handle,
        CustomElementReaction::FormAssociated { form: current_form },
    );
    true
}

pub(super) fn enqueue_form_disabled_callback_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> bool {
    if !unsafe { &*host_ptr }
        .custom_elements_for_node_handle(handle)
        .is_some_and(|store| store.is_upgraded_handle(handle))
    {
        return false;
    }
    if !is_form_associated_custom_element_handle(unsafe { &*host_ptr }, handle) {
        return false;
    }

    let disabled = form_control_is_effectively_disabled(unsafe { &*host_ptr }, handle);
    update_form_disabled(scope, host_ptr, handle, disabled)
}

fn update_form_disabled(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
    disabled: bool,
) -> bool {
    let previous_disabled = unsafe { &*host_ptr }
        .custom_elements_for_node_handle(handle)
        .and_then(|store| store.form_disabled_state(handle));
    if previous_disabled.is_none() && !disabled {
        return false;
    }
    if previous_disabled == Some(disabled) {
        return false;
    }

    unsafe { &mut *host_ptr }
        .custom_elements_mut_for_node_handle(handle)
        .set_form_disabled_state(handle, disabled);
    if unsafe { &*host_ptr }
        .custom_elements_for_node_handle(handle)
        .and_then(|store| store.form_disabled_callback_for_handle(scope, host_ptr, handle))
        .is_none()
    {
        return false;
    }
    enqueue_custom_element_reaction(
        scope,
        host_ptr,
        handle,
        CustomElementReaction::FormDisabled { disabled },
    );
    true
}

/// A normal insertion commits both structural changes before processing its
/// reaction queue. Reconstruct the state between removal and insertion from
/// the last delivered state and the ancestors that travelled with the node.
pub(crate) fn enqueue_form_callbacks_during_removal(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    root: DomHandle,
    handle: DomHandle,
) {
    let host = unsafe { &*host_ptr };
    let Some(store) = host.custom_elements_for_node_handle(handle) else {
        return;
    };
    let previous_owner = store.form_association_state(handle).flatten();
    let was_disabled = store.form_disabled_state(handle) == Some(true);
    if previous_owner.is_none() && !was_disabled {
        return;
    }
    let dom = host.dom_host().dom();
    // A nested shadow tree keeps its own form owners and fieldsets.
    if !dom.contains(root, handle) {
        return;
    }
    let lose_owner = previous_owner.is_some_and(|form| !dom.contains(root, form));
    let lose_disabled = was_disabled
        && !dom
            .node(handle)
            .and_then(crate::dom::native::Node::as_element)
            .is_some_and(|element| element.has_attribute("disabled"))
        && !dom
            .disabled_fieldset_ancestor(handle)
            .is_some_and(|fieldset| dom.contains(root, fieldset));
    if lose_owner {
        update_form_owner(scope, host_ptr, handle, None);
    }
    if lose_disabled {
        update_form_disabled(scope, host_ptr, handle, false);
    }
}

pub(crate) fn dispatch_form_association_callback_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    with_custom_element_reaction_scope(scope, host_ptr, |scope| {
        enqueue_form_association_callback_if_needed(scope, host_ptr, handle);
    });
}

pub(crate) fn dispatch_form_disabled_callback_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    with_custom_element_reaction_scope(scope, host_ptr, |scope| {
        enqueue_form_disabled_callback_if_needed(scope, host_ptr, handle);
    });
}

// The session-history/autofill owner calls this once restoration is implemented.
// Keep the reaction path here so callback invocation cannot bypass CE ordering.
#[allow(dead_code)]
pub(crate) fn dispatch_form_state_restore_callback(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
    value: String,
    mode: FormStateRestoreMode,
) {
    with_custom_element_reaction_scope(scope, host_ptr, |scope| {
        enqueue_custom_element_reaction(
            scope,
            host_ptr,
            handle,
            CustomElementReaction::FormStateRestore { value, mode },
        );
    });
}
