use super::registry::{
    AdoptionCallbackTarget, CustomElementAdoptionPlan, CustomElementRegistryAssociation,
    RegistryAssociationRetarget,
};
use crate::{
    document_runtime::DomHandle,
    dom::native::{DomAdoptionTarget, Node},
    native_bridge::PageScriptHost,
};

pub(crate) fn removal_may_need_registry_association_retargets(
    host: &PageScriptHost,
    roots: &[DomHandle],
) -> bool {
    // Insertion roots share a node document; removal does not adopt them.
    // Without root preservation, only explicit associations in these subtrees
    // can produce retargets. Unrelated clones must not force an adoption plan.
    if roots
        .iter()
        .any(|&root| should_preserve_same_document_registry_association(host, root))
    {
        return true;
    }
    host.has_explicit_custom_element_registry_associations()
        && roots.iter().any(|&root| {
            host.dom_host()
                .shadow_including_subtree(root)
                .any(|handle| host.custom_element_registry_association(handle).is_some())
        })
}

pub(crate) fn adoption_plan_before_adoption(
    host_ptr: *mut PageScriptHost,
    adoption_targets: &[DomAdoptionTarget],
) -> CustomElementAdoptionPlan {
    let host = unsafe { &*host_ptr };
    let mut plan = CustomElementAdoptionPlan::default();
    let mut descendant_retargets: Vec<Option<usize>> = Vec::with_capacity(adoption_targets.len());
    for target in adoption_targets {
        let DomAdoptionTarget {
            handle,
            old_document,
            new_document,
            parent,
        } = *target;
        let parent_retarget = parent.and_then(|parent| descendant_retargets[parent]);
        let preserve_same_document_inherited = parent.map_or_else(
            || should_preserve_same_document_registry_association(host, handle),
            |_| parent_retarget.is_some(),
        );
        let crosses_document = old_document != new_document;
        if crosses_document {
            plan.targets.push(AdoptionCallbackTarget {
                handle,
                old_document,
                new_document,
            });
        }
        let has_explicit_association = host.custom_element_registry_association(handle).is_some();
        let should_retarget =
            crosses_document || preserve_same_document_inherited || has_explicit_association;
        if !should_retarget {
            descendant_retargets.push(None);
            continue;
        }

        let current = host.effective_custom_element_registry_association(handle);
        let association = if crosses_document {
            let parent = parent.map(|parent| {
                let handle = adoption_targets[parent].handle;
                let registry = parent_retarget
                    .map(|index| plan.registry_retargets[index].association)
                    .unwrap_or_else(|| host.effective_custom_element_registry_association(handle));
                (handle, registry)
            });
            registry_after_cross_document_adoption(host, target, current, parent)
        } else if current.is_document_default_backed_registry() {
            host.default_custom_element_registry_association_for_document(new_document)
        } else {
            current
        };
        descendant_retargets.push(Some(plan.registry_retargets.len()));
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

fn registry_after_cross_document_adoption(
    host: &PageScriptHost,
    target: &DomAdoptionTarget,
    current: CustomElementRegistryAssociation,
    parent: Option<(DomHandle, CustomElementRegistryAssociation)>,
) -> CustomElementRegistryAssociation {
    if current.is_scoped_registry() {
        return current;
    }
    let dom = host.dom_host();
    if current == CustomElementRegistryAssociation::Null {
        if dom.node_keeps_custom_element_registry_null(target.handle) {
            return current;
        }
        // A null-registry element inside the adopted subtree uses its parent's
        // updated registry. A detached root, fragment child, or shadow root
        // uses the new document's registry.
        if dom.node(target.handle).is_some_and(Node::is_element)
            && let Some((parent, registry)) = parent
            && (dom.is_shadow_root(parent)
                || !dom.node(parent).is_some_and(Node::is_document_fragment))
        {
            return registry.effective_global_registry();
        }
    }
    host.effective_custom_element_registry_association(target.new_document)
        .effective_global_registry()
}

fn should_preserve_same_document_registry_association(
    runtime: &PageScriptHost,
    root: DomHandle,
) -> bool {
    let host = runtime.dom_host();
    if host
        .owner_document_handle(root)
        .is_some_and(|document| runtime.document_uses_scoped_custom_element_registries(document))
    {
        return true;
    }
    host.node(root)
        .and_then(Node::parent_node)
        .is_some_and(|parent| {
            host.is_shadow_root(parent)
                || !host.node(parent).is_some_and(Node::is_document_fragment)
        })
}
