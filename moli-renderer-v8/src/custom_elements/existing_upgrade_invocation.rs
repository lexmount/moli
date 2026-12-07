use super::super::{document_runtime::DomHandle, native_bridge::PageScriptHost};
use super::construction::CustomElementConstructionId;
use super::construction_failure::ConstructionFailure;
use super::construction_invocation::{
    CustomElementConstructorInvocation, call_custom_element_constructor,
    checkpoint_after_custom_element_constructor,
};
use super::construction_result::{
    FailedExistingConstructionPrototype, synchronize_custom_element_prototype_for_handle,
};
use super::existing_upgrade_completion::{
    complete_existing_custom_element_upgrade, enqueue_existing_upgrade_callbacks,
    observed_attributes_with_current_values,
};
use super::existing_upgrade_failure::fail_existing_custom_element_construction;
use super::existing_upgrade_reentry::already_constructed_reentry_consumed_pending_handle;
use super::reactions::enter_upgrade_dynamic_markup_insertion;
use super::upgrade_eligibility::UpgradeDefinition;

pub(super) fn upgrade_existing_custom_element_with_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
    wrapper: v8::Local<'s, v8::Object>,
    constructor: v8::Local<'s, v8::Function>,
    definition: &UpgradeDefinition,
    failure_prototype: FailedExistingConstructionPrototype,
) -> bool {
    let initial_attributes = observed_attributes_with_current_values(host_ptr, handle, definition);
    enqueue_existing_upgrade_callbacks(scope, host_ptr, handle, initial_attributes);
    let host = unsafe { &*host_ptr };
    let id = CustomElementConstructionId {
        owner: host.custom_element_registry_owner_id(),
        handle,
    };
    let active_registry = host.effective_custom_element_registry_association(handle);
    unsafe { &mut *host_ptr }
        .custom_elements_mut_for_registry_key(definition.registry_key)
        .begin_construction(scope, id, constructor, wrapper, definition, active_registry);
    let dynamic_markup = enter_upgrade_dynamic_markup_insertion(host_ptr, handle);
    let result = match call_custom_element_constructor(scope, host_ptr, constructor) {
        CustomElementConstructorInvocation::Created(created) => {
            let created = v8::Local::new(scope, &created);
            synchronize_custom_element_prototype_for_handle(scope, host_ptr, handle, wrapper);
            if !validate_existing_custom_element_upgrade_result(wrapper, created) {
                fail_existing_custom_element_construction(
                    scope,
                    host_ptr,
                    handle,
                    constructor,
                    ConstructionFailure::TypeError(
                        "Custom element constructor returned a different element during upgrade",
                    ),
                    failure_prototype,
                );
            } else {
                complete_existing_custom_element_upgrade(scope, host_ptr, handle, &definition.name);
            }
            true
        }
        CustomElementConstructorInvocation::Exception(exception) => {
            synchronize_custom_element_prototype_for_handle(scope, host_ptr, handle, wrapper);
            let exception = v8::Local::new(scope, &exception);
            if already_constructed_reentry_consumed_pending_handle(
                scope,
                host_ptr,
                handle,
                exception,
                constructor,
                &definition.name,
            ) {
                complete_existing_custom_element_upgrade(scope, host_ptr, handle, &definition.name);
            } else {
                fail_existing_custom_element_construction(
                    scope,
                    host_ptr,
                    handle,
                    constructor,
                    ConstructionFailure::Exception(exception),
                    failure_prototype,
                );
            }
            true
        }
        CustomElementConstructorInvocation::Empty => {
            unsafe { &mut *host_ptr }
                .custom_elements_mut_for_node_handle(handle)
                .discard_pending_construction(handle);
            unsafe { &mut *host_ptr }
                .custom_element_reactions_mut()
                .clear_reactions(handle);
            false
        }
    };
    drop(dynamic_markup);
    // The same element can be waiting in the backup queue. Publish the
    // upgrade before a checkpoint can deliver its attribute and connection
    // reactions through that queue.
    checkpoint_after_custom_element_constructor(scope);
    result
}

fn validate_existing_custom_element_upgrade_result<'s>(
    expected_wrapper: v8::Local<'s, v8::Object>,
    created: v8::Local<'s, v8::Object>,
) -> bool {
    created.strict_equals(expected_wrapper.into())
}
