use std::rc::Rc;

use super::super::{document_runtime::DomHandle, native_bridge::PageScriptHost};
use super::definition::CustomElementDefinition;
use super::{
    CustomElementRegistryAssociation, CustomElementRegistryKey, definition_name_for_handle,
};

pub(super) struct UpgradeDefinition {
    pub(super) registry_key: CustomElementRegistryKey,
    pub(super) name: String,
    pub(super) definition: Rc<CustomElementDefinition>,
}

impl UpgradeDefinition {
    pub(super) fn for_registry(
        host: &PageScriptHost,
        registry_key: CustomElementRegistryKey,
        name: String,
    ) -> Option<Self> {
        let definition = host
            .custom_elements_for_registry_key(registry_key)?
            .registry
            .definition(&name)?;
        Some(Self {
            registry_key,
            name,
            definition,
        })
    }
}

pub(super) fn can_upgrade_handle(host_ptr: *mut PageScriptHost, handle: DomHandle) -> bool {
    // A pending reaction does not change the element's state. A nested reaction
    // scope must be able to enqueue it again and perform the upgrade immediately.
    !unsafe { &*host_ptr }
        .custom_elements_for_node_handle(handle)
        .is_some_and(|store| {
            store.is_upgraded_handle(handle)
                || store.is_pending_construction_handle(handle)
                || store.is_failed_construction_handle(handle)
        })
}

pub(super) fn upgrade_definition_for_handle(
    host_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> Option<UpgradeDefinition> {
    if !can_upgrade_handle(host_ptr, handle) {
        return None;
    }
    let host = unsafe { &*host_ptr };
    let CustomElementRegistryAssociation::Registry(registry_key) =
        host.effective_custom_element_registry_association(handle)
    else {
        return None;
    };
    let name = definition_name_for_handle(host_ptr, handle)?;
    UpgradeDefinition::for_registry(host, registry_key, name)
}
