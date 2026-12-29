use super::{DomHandle, DomMutationEffects};
use thin_vec::ThinVec;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DomTreeMutationEffects {
    pub(super) connected_roots: Vec<DomHandle>,
    inserted_meta_elements: ThinVec<DomHandle>,
    style_free: Option<crate::native::StyleFreeInsertion>,
    pub(super) disconnected_roots: Vec<DomHandle>,
    pub(super) removed_open_popovers: Vec<DomHandle>,
}

impl DomTreeMutationEffects {
    pub fn connected_roots(&self) -> &[DomHandle] {
        &self.connected_roots
    }

    /// Like connected_roots, this includes insertions into detached containers.
    /// Roots retain insertion order and siblings within each root are visited
    /// last to first. Template contents and nested shadow trees are excluded.
    pub fn inserted_meta_elements(&self) -> &[DomHandle] {
        &self.inserted_meta_elements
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
        self.inserted_meta_elements
            .extend(other.inserted_meta_elements);
        self.disconnected_roots.extend(other.disconnected_roots);
        for popover in other.removed_open_popovers {
            self.mark_removed_open_popover(popover);
        }
    }
}

impl DomMutationEffects {
    pub(in crate::native::host) fn record_inserted_meta(&mut self, handle: DomHandle) {
        self.tree.inserted_meta_elements.push(handle);
    }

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

#[cfg(test)]
mod tests {
    use crate::native::{DomHost, NativeDom};

    #[test]
    fn inserted_meta_is_reported_without_named_indexes_or_shadow_roots() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            "https://example.test/".parse().unwrap(),
        ));
        let head = host.create_element("head");
        let meta = host.create_element("meta");
        let style = host.create_element("style");
        assert!(host.append_child(head, style));
        let effects = host.append_child_effects(head, meta);
        assert_eq!(effects.tree().inserted_meta_elements(), [meta]);
        // Earlier siblings can already have ruled out a style-free insertion.
        let effects = host.append_child_effects(host.document_handle(), head);
        assert_eq!(effects.tree().inserted_meta_elements(), [meta]);
    }

    #[test]
    fn inserted_meta_keeps_root_order_and_skips_shadow_and_template_contents() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            "https://example.test/".parse().unwrap(),
        ));
        let root = host.create_element("div");
        let first = host.create_element("meta");
        let second = host.create_element("meta");
        let shadow = host.attach_shadow_root(root, "open").unwrap();
        let template = host.create_element("template");
        let contents = host.parser_template_contents_handle(template).unwrap();
        for parent in [shadow, contents] {
            let meta = host.create_element("meta");
            assert!(host.append_child(parent, meta));
        }
        for child in [first, template, second] {
            assert!(host.append_child(root, child));
        }
        let document = host.document_handle();
        let mut effects = host.append_child_effects(document, root);
        let next = host.create_element("meta");
        effects.merge(host.append_child_effects(root, next));
        assert_eq!(
            effects.tree().inserted_meta_elements(),
            [second, first, next]
        );
    }
}
