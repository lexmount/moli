use super::registry::{
    AdoptionCallbackTarget, CustomElementAdoptionPlan, CustomElementRegistryAssociation,
    CustomElementRegistryKey, RegistryAssociationRetarget,
};
use crate::{
    document_runtime::DomHandle,
    dom::native::{DomAdoptionTarget, Node},
    native_bridge::PageScriptHost,
};

pub(crate) fn adoption_plan_before_adoption(
    host_ptr: *mut PageScriptHost,
    adoption_targets: &[DomAdoptionTarget],
) -> CustomElementAdoptionPlan {
    let host = unsafe { &*host_ptr };
    let mut plan = CustomElementAdoptionPlan::default();
    let mut descendant_policies: Vec<(bool, bool)> = Vec::with_capacity(adoption_targets.len());
    let has_shadow_roots = host.dom_host().has_shadow_roots();
    for target in adoption_targets {
        let DomAdoptionTarget {
            handle,
            old_document,
            new_document,
            parent,
        } = *target;
        let (preserve_same_document_inherited, preserve_null_shadow_registry) = parent
            .map(|parent| descendant_policies[parent])
            .unwrap_or_else(|| {
                (
                    should_preserve_same_document_registry_association(host, handle),
                    false,
                )
            });
        let crosses_document = old_document != new_document;
        if crosses_document {
            plan.targets.push(AdoptionCallbackTarget {
                handle,
                old_document,
                new_document,
            });
        }
        let should_retarget = crosses_document
            || preserve_same_document_inherited
            || host.custom_element_registry_association(handle).is_some();
        let preserves_null_shadow_registry = preserve_null_shadow_registry
            || (has_shadow_roots
                && host
                    .dom_host()
                    .shadow_root_uses_null_custom_element_registry(handle)
                    .unwrap_or(false));
        // A descendant can start an explicit association even if this node
        // inherits from its destination. Keep the parent policy for every
        // target, but only walk ancestors when we will record a retarget.
        descendant_policies.push((should_retarget, preserves_null_shadow_registry));
        if !should_retarget {
            continue;
        }
        let current = host.effective_custom_element_registry_association(handle);
        let new_document_default =
            host.default_custom_element_registry_association_for_document(new_document);
        let association = match current {
            CustomElementRegistryAssociation::Registry(CustomElementRegistryKey::Scoped(_)) => {
                current
            }
            CustomElementRegistryAssociation::Null if preserves_null_shadow_registry => {
                CustomElementRegistryAssociation::Null
            }
            _ if crosses_document => new_document_default,
            CustomElementRegistryAssociation::Registry(
                CustomElementRegistryKey::Global | CustomElementRegistryKey::Child(_),
            ) if current != new_document_default => new_document_default,
            _ => current,
        };
        plan.registry_retargets.push(RegistryAssociationRetarget {
            handle,
            association,
        });
    }
    plan
}

impl CustomElementAdoptionPlan {
    pub(crate) fn preserve_same_document_registries_before_insertion(
        &mut self,
        host: &PageScriptHost,
        roots: &[DomHandle],
        parent: DomHandle,
        document: DomHandle,
    ) {
        if !host.has_explicit_custom_element_registry_associations() {
            return;
        }
        let parent_registry = host.effective_custom_element_registry_association(parent);
        if parent_registry == host.effective_custom_element_registry_association(document) {
            return;
        }
        for &root in roots {
            // The adoption plan already records explicit and inherited associations
            // for roots that need preservation while leaving their original parent.
            if !host.dom_host().node(root).is_some_and(Node::is_element)
                || host.custom_element_registry_association(root).is_some()
                || should_preserve_same_document_registry_association(host, root)
            {
                continue;
            }
            // A detached element can still be using its document registry.
            // Keep it at the root so descendants that inherit it also keep it.
            let association = host.effective_custom_element_registry_association(root);
            if association != parent_registry {
                self.registry_retargets.push(RegistryAssociationRetarget {
                    handle: root,
                    association,
                });
            }
        }
    }
}

fn should_preserve_same_document_registry_association(
    host: &PageScriptHost,
    root: DomHandle,
) -> bool {
    let host = host.dom_host();
    host.node(root)
        .and_then(Node::parent_node)
        .is_some_and(|parent| {
            host.is_shadow_root(parent)
                || !host.node(parent).is_some_and(Node::is_document_fragment)
        })
}
