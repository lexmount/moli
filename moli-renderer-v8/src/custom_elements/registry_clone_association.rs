use super::registry::{CustomElementRegistryAssociation, CustomElementRegistryKey};
use crate::{document_runtime::DomHandle, native_bridge::PageScriptHost};

pub(super) fn registry_association_for_clone_source(
    host: &PageScriptHost,
    source: DomHandle,
    target_document: DomHandle,
) -> CustomElementRegistryAssociation {
    match host.effective_custom_element_registry_association(source) {
        CustomElementRegistryAssociation::Registry(CustomElementRegistryKey::Scoped(scoped_id)) => {
            CustomElementRegistryAssociation::Registry(CustomElementRegistryKey::Scoped(scoped_id))
        }
        CustomElementRegistryAssociation::Null => CustomElementRegistryAssociation::Null,
        CustomElementRegistryAssociation::Registry(
            CustomElementRegistryKey::Global | CustomElementRegistryKey::Child(_),
        ) => host.default_custom_element_registry_association_for_document(target_document),
    }
}

pub(super) fn registry_association_for_import_clone_source(
    host: &PageScriptHost,
    source: DomHandle,
    target_document: DomHandle,
    fallback_registry: Option<CustomElementRegistryAssociation>,
) -> CustomElementRegistryAssociation {
    let target_default =
        host.default_custom_element_registry_association_for_document(target_document);
    match host.effective_custom_element_registry_association(source) {
        CustomElementRegistryAssociation::Registry(CustomElementRegistryKey::Scoped(scoped_id)) => {
            CustomElementRegistryAssociation::Registry(CustomElementRegistryKey::Scoped(scoped_id))
        }
        CustomElementRegistryAssociation::Null => fallback_registry
            .unwrap_or_else(|| host.effective_custom_element_registry_association(target_document)),
        CustomElementRegistryAssociation::Registry(
            CustomElementRegistryKey::Global | CustomElementRegistryKey::Child(_),
        ) => target_default,
    }
}
