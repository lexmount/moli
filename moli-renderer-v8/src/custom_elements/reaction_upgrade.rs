use super::existing_upgrade::upgrade_handle_with_definition;
use super::form_lifecycle::{
    enqueue_form_association_callback_if_needed, enqueue_form_disabled_callback_if_needed,
};
use super::upgrade_eligibility::UpgradeDefinition;
use crate::{document_runtime::DomHandle, native_bridge::PageScriptHost};

pub(super) fn invoke_upgrade_reaction(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
    definition: &UpgradeDefinition,
) {
    let was_upgraded = unsafe { &*host_ptr }
        .custom_elements_for_node_handle(handle)
        .is_some_and(|store| store.is_upgraded_handle(handle));
    let _ = upgrade_handle_with_definition(scope, host_ptr, handle, definition);
    let is_upgraded = unsafe { &*host_ptr }
        .custom_elements_for_node_handle(handle)
        .is_some_and(|store| store.is_upgraded_handle(handle));
    if !was_upgraded && is_upgraded {
        enqueue_form_association_callback_if_needed(scope, host_ptr, handle);
        enqueue_form_disabled_callback_if_needed(scope, host_ptr, handle);
    }
}
