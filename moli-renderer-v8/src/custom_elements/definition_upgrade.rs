use super::CustomElementRegistryKey;
use super::reactions::{CustomElementReaction, enqueue_custom_element_reaction};
use super::registry_roots::is_shadow_including_rooted_in_browsing_context_document;
use super::traversal::shadow_including_subtree_handles;
use super::upgrade_eligibility::{UpgradeDefinition, upgrade_definition_for_handle};
use super::with_custom_element_reaction_scope;
use crate::{document_runtime::DomHandle, native_bridge::PageScriptHost};

pub(crate) fn upgrade_existing_definition_for_child(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    child_handle: Option<DomHandle>,
    definition_name: &str,
) {
    let owner = unsafe { &*host_ptr }.custom_element_registry_owner_id();
    let (document_handle, registry_key) = match child_handle {
        Some(handle) => {
            let Some(document_handle) =
                unsafe { &*host_ptr }.child_browsing_context_document_handle(handle)
            else {
                return;
            };
            (
                document_handle,
                CustomElementRegistryKey::child(owner, handle),
            )
        }
        None => (
            unsafe { &*host_ptr }.dom_host().document_handle(),
            CustomElementRegistryKey::global(owner),
        ),
    };
    let candidates =
        matching_definition_candidates(host_ptr, document_handle, registry_key, definition_name);
    enqueue_definition_upgrades(scope, host_ptr, candidates);
}

pub(crate) fn upgrade_existing_definition_for_registry(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    registry_key: CustomElementRegistryKey,
    definition_name: &str,
) {
    let host = unsafe { &*host_ptr };
    let Some(data) = host
        .custom_elements_for_registry_key(registry_key)
        .map(|store| store.registry_data())
    else {
        return;
    };
    let bindings = host.custom_element_registry_bindings.clone();
    let mut candidates = Vec::new();
    for associated in data.associated_documents() {
        let Some(owner) = bindings
            .as_ref()
            .and_then(|bindings| bindings.host(associated.owner))
        else {
            continue;
        };
        let target = owner.as_ptr();
        let target_host = unsafe { &*target };
        if target_host.browsing_context_is_closed()
            || target_host.context_host_lifecycle_handle().get()
                != crate::util::ContextHostLifecycle::Active
            || !is_shadow_including_rooted_in_browsing_context_document(
                target_host,
                associated.document,
            )
        {
            continue;
        }
        let handles = matching_definition_candidates(
            target,
            associated.document,
            registry_key,
            definition_name,
        );
        candidates.push((owner, handles));
    }
    // Keep native owners pinned for this reaction turn. Their local handles
    // never enter another owner's store or reaction queue.
    for (owner, handles) in candidates {
        let target = owner.as_ptr();
        if unsafe { &*target }.browsing_context_is_closed() {
            continue;
        }
        enqueue_definition_upgrades(scope, target, handles);
    }
}

fn matching_definition_candidates(
    host_ptr: *mut PageScriptHost,
    root: DomHandle,
    registry_key: CustomElementRegistryKey,
    definition_name: &str,
) -> Vec<(DomHandle, UpgradeDefinition)> {
    shadow_including_subtree_handles(host_ptr, root)
        .into_iter()
        .filter_map(|handle| {
            let definition = upgrade_definition_for_handle(host_ptr, handle)?;
            (definition.registry_key == registry_key && definition.name == definition_name)
                .then_some((handle, definition))
        })
        .collect()
}

fn enqueue_definition_upgrades(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    candidates: Vec<(DomHandle, UpgradeDefinition)>,
) {
    with_custom_element_reaction_scope(scope, host_ptr, |scope| {
        for (handle, definition) in candidates {
            enqueue_custom_element_reaction(
                scope,
                host_ptr,
                handle,
                CustomElementReaction::Upgrade(definition),
            );
        }
    });
}
