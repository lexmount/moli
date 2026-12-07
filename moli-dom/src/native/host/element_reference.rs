use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use super::{DomHost, NativeDom, NativeNodeId};

/// A weak element identity that survives adoption between native DOM arenas.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ElementReference(u64);

impl ElementReference {
    pub(in crate::native) fn new() -> Self {
        static NEXT_REFERENCE: AtomicU64 = AtomicU64::new(0);
        Self(NEXT_REFERENCE.fetch_add(1, Ordering::Relaxed))
    }
}

impl NativeDom {
    pub(in crate::native) fn index_element_reference(
        &mut self,
        reference: ElementReference,
        handle: NativeNodeId,
    ) {
        Arc::make_mut(
            self.element_reference_handles
                .get_or_insert_with(Default::default),
        )
        .insert(reference, handle);
    }

    pub(in crate::native) fn element_for_reference(
        &self,
        reference: ElementReference,
    ) -> Option<NativeNodeId> {
        self.element_reference_handles
            .as_deref()?
            .get(&reference)
            .copied()
    }
}

impl DomHost {
    pub fn reference_element(&mut self, handle: NativeNodeId) -> Option<ElementReference> {
        if let Some(reference) = self.element(handle)?.reference() {
            return Some(reference);
        }
        let reference = self
            .node_mut(handle)?
            .data_mut()
            .as_element_mut()?
            .ensure_reference();
        self.dom.index_element_reference(reference, handle);
        Some(reference)
    }

    pub fn element_reference_is_in_valid_scope(
        &self,
        owner: NativeNodeId,
        candidate: NativeNodeId,
    ) -> bool {
        if self.element(candidate).is_none() {
            return false;
        }
        let Some(candidate_root) = self.root_node_handle(candidate) else {
            return false;
        };
        let Some(mut owner_root) = self.root_node_handle(owner) else {
            return false;
        };
        loop {
            if candidate_root == owner_root {
                return true;
            }
            let Some(outer_root) = self
                .shadow_root_host(owner_root)
                .and_then(|host| self.root_node_handle(host))
            else {
                return false;
            };
            owner_root = outer_root;
        }
    }

    /// ElementInternals can refer to an element with the same shadow-including
    /// root as its target element. See WHATWG HTML PR #8932.
    pub fn internals_element_reference_handles(
        &self,
        owner: NativeNodeId,
        attribute: &str,
    ) -> Option<Vec<NativeNodeId>> {
        let references = self
            .element(owner)?
            .internals_element_references(attribute)?;
        let root = self.shadow_including_root_handle(owner)?;
        Some(
            references
                .iter()
                .filter_map(|&reference| self.dom.element_for_reference(reference))
                .filter(|&candidate| self.shadow_including_root_handle(candidate) == Some(root))
                .collect(),
        )
    }

    pub fn set_internals_element_references(
        &mut self,
        owner: NativeNodeId,
        attribute: &str,
        references: Option<Vec<ElementReference>>,
    ) {
        if let Some(element) = self
            .node_mut(owner)
            .and_then(|node| node.data_mut().as_element_mut())
        {
            element.set_internals_element_references(attribute, references);
        }
    }
}
