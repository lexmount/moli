use std::collections::HashMap;

use super::{
    registry::{CustomElementRegistryAssociation, RegistryAssociationRetarget},
    registry_clone_association::{
        registry_association_for_clone_source, registry_association_for_import_clone_source,
    },
    registry_retarget::should_record_import_clone_registry_association,
};
use crate::{
    document_runtime::DomHandle,
    dom::native::{Element, Node},
    native_bridge::PageScriptHost,
};

pub(crate) fn registry_association_retargets_for_import_clone(
    host_ptr: *mut PageScriptHost,
    clone_root: DomHandle,
    sources: &HashMap<DomHandle, DomHandle>,
    target_document: DomHandle,
    fallback_registry: Option<CustomElementRegistryAssociation>,
) -> Vec<RegistryAssociationRetarget> {
    let host = unsafe { &*host_ptr };
    let dom = host.dom_host();
    let mut retargets = Vec::new();
    let mut stack = vec![clone_root];
    while let Some(clone) = stack.pop() {
        if let Some(&source) = sources.get(&clone)
            && should_record_import_clone_registry_association(dom, clone)
        {
            retargets.push(RegistryAssociationRetarget {
                handle: clone,
                association: registry_association_for_import_clone_source(
                    host,
                    source,
                    target_document,
                    fallback_registry,
                ),
            });
        }
        stack.extend(dom.child_handles_reversed(clone));
        // The copied null registry flag covers the entire shadow subtree.
        stack.extend(dom.shadow_root_handle(clone).filter(|&shadow| {
            !dom.shadow_root_uses_null_custom_element_registry(shadow)
                .unwrap_or(false)
        }));
    }
    retargets
}

pub(crate) fn registry_association_retargets_for_clone(
    host_ptr: *mut PageScriptHost,
    clone_root: DomHandle,
    sources: &HashMap<DomHandle, DomHandle>,
) -> Vec<RegistryAssociationRetarget> {
    let host = unsafe { &*host_ptr };
    let target_document = host
        .dom_host()
        .node(clone_root)
        .filter(|node| node.is_document())
        .map(|_| clone_root)
        .or_else(|| {
            host.dom_host()
                .node(clone_root)
                .and_then(Node::owner_document)
        })
        .unwrap_or_else(|| host.dom_host().document_handle());
    let dom = host.dom_host();
    let mut retargets = Vec::new();
    let mut stack = vec![clone_root];
    while let Some(clone) = stack.pop() {
        if let Some(&source) = sources.get(&clone)
            && should_record_import_clone_registry_association(dom, clone)
        {
            retargets.push(RegistryAssociationRetarget {
                handle: clone,
                association: registry_association_for_clone_source(host, source, target_document),
            });
        }
        stack.extend(dom.child_handles_reversed(clone));
        stack.extend(
            dom.node(clone)
                .and_then(Node::as_element)
                .and_then(Element::template_contents),
        );
        stack.extend(dom.shadow_root_handle(clone));
    }
    retargets
}
