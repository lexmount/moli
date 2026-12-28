use super::{DomHandle, DomMutationEffects};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DomTreeMutationEffects {
    pub(super) connected_roots: Vec<DomHandle>,
    style_free: Option<crate::native::StyleFreeInsertion>,
    pub(super) disconnected_roots: Vec<DomHandle>,
    pub(super) removed_open_popovers: Vec<DomHandle>,
}

impl DomTreeMutationEffects {
    pub fn connected_roots(&self) -> &[DomHandle] {
        &self.connected_roots
    }

    /// Revalidate at the point of consumption, after any script or host work.
    pub fn style_free_insertion(&self) -> Option<crate::native::StyleFreeInsertion> {
        self.style_free
    }

    /// The same insertion check excludes inline styles, link and meta
    /// elements. Removed roots and attribute mutations remain independent.
    pub fn inserted_style_and_metadata_roots(&self, host: &crate::native::DomHost) -> &[DomHandle] {
        if self
            .style_free
            .is_some_and(|insertion| insertion.is_current(host))
        {
            &[]
        } else {
            self.connected_roots()
        }
    }

    pub fn disconnected_roots(&self) -> &[DomHandle] {
        &self.disconnected_roots
    }

    pub fn removed_open_popovers(&self) -> &[DomHandle] {
        &self.removed_open_popovers
    }

    fn mark_removed_open_popover(&mut self, handle: DomHandle) {
        if !self.removed_open_popovers.contains(&handle) {
            self.removed_open_popovers.push(handle);
        }
    }

    pub(super) fn merge(&mut self, other: Self) {
        // Only a single complete insertion can vouch for the whole batch.
        if !other.connected_roots.is_empty() {
            self.style_free = if self.connected_roots.is_empty() {
                other.style_free
            } else {
                None
            };
        }
        self.connected_roots.extend(other.connected_roots);
        self.disconnected_roots.extend(other.disconnected_roots);
        for popover in other.removed_open_popovers {
            self.mark_removed_open_popover(popover);
        }
    }
}

impl DomMutationEffects {
    pub(in crate::native::host::mutation) fn mark_connected_root(&mut self, handle: DomHandle) {
        self.changed = true;
        self.tree.style_free = None;
        self.tree.connected_roots.push(handle);
    }

    pub(in crate::native::host::mutation) fn mark_style_free_insertion(
        &mut self,
        dom: &mut crate::native::NativeDom,
    ) {
        self.tree.style_free = Some(crate::native::StyleFreeInsertion::capture(dom));
    }

    pub(in crate::native::host::mutation) fn mark_disconnected_root(&mut self, handle: DomHandle) {
        self.changed = true;
        self.tree.disconnected_roots.push(handle);
    }

    pub(in crate::native::host::mutation) fn mark_removed_open_popover(
        &mut self,
        handle: DomHandle,
    ) {
        self.changed = true;
        self.tree.mark_removed_open_popover(handle);
    }

    /// Removes low-level disconnect markers for roots that were detached only
    /// as an intermediate step of one public remove-and-reinsert operation.
    /// Higher-level insertion plans own the observable moved-node lifecycle.
    pub fn suppress_intermediate_disconnections(&mut self, roots: &[DomHandle]) {
        self.tree
            .disconnected_roots
            .retain(|root| !roots.contains(root));
    }
}
