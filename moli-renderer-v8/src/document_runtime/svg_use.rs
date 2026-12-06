use indexmap::IndexSet;

use super::{DocumentRuntime, DomHandle};
use crate::dom::native::{DomHost, DomMutationEffects};
use moli_svg::XLINK_NAMESPACE;
use moli_svg_dom::{SvgUseResolver, reconcile_svg_use_reference};

#[cfg(test)]
thread_local! {
    static RECONCILED_USE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Default)]
pub(super) struct SvgUseMutations {
    binding_scopes: Vec<DomHandle>,
    href_changes: Vec<DomHandle>,
    source_changes: Vec<DomHandle>,
}

impl DocumentRuntime {
    /// Resolve local references in the affected author tree scopes. Resource
    /// Document references use the same instance binding after admission.
    pub(super) fn reconcile_svg_use_mutations(
        &mut self,
        mutations: SvgUseMutations,
    ) -> Vec<DomHandle> {
        let mut candidates: IndexSet<_> = self
            .svg_uses_in_scopes(&mutations.binding_scopes)
            .into_iter()
            .collect();
        candidates.extend(mutations.href_changes);
        candidates.extend(
            self.dom_host
                .svg_use_hosts_affected_by_sources(&mutations.source_changes),
        );
        self.reconcile_svg_use_candidates(candidates, Some(&mutations.source_changes))
    }

    pub(crate) fn reconcile_local_svg_uses(
        &mut self,
        scopes: &[DomHandle],
        source_changes: Option<&[DomHandle]>,
    ) -> Vec<DomHandle> {
        self.reconcile_svg_use_candidates(self.svg_uses_in_scopes(scopes), source_changes)
    }

    fn svg_uses_in_scopes(&self, scopes: &[DomHandle]) -> Vec<DomHandle> {
        if scopes.is_empty() {
            return Vec::new();
        }
        self.dom_host
            .svg_use_candidate_handles()
            .into_iter()
            .filter(|&element| {
                let document = self.dom_host.owner_document_handle(element);
                scopes.iter().any(|&scope| {
                    document == Some(scope)
                        || self
                            .dom_host
                            .is_host_including_inclusive_ancestor(scope, element)
                })
            })
            .collect()
    }

    fn reconcile_svg_use_candidates(
        &mut self,
        candidates: impl IntoIterator<Item = DomHandle>,
        source_changes: Option<&[DomHandle]>,
    ) -> Vec<DomHandle> {
        let mut invalidated = Vec::new();
        let mut resolver = SvgUseResolver::default();
        for element in candidates {
            #[cfg(test)]
            RECONCILED_USE_COUNT.with(|count| count.set(count.get() + 1));
            let target = resolver.local_target(&self.dom_host, element);
            if target.is_none()
                && self
                    .dom_host
                    .svg_use_instance(element)
                    .is_some_and(|(_, instance)| {
                        self.dom_host
                            .is_svg_use_resource_document(instance.source_document())
                    })
            {
                continue;
            }
            resolver.reconcile(
                &mut self.dom_host,
                element,
                target,
                source_changes,
                &mut invalidated,
            );
        }
        invalidated
    }

    #[cfg(test)]
    pub(crate) fn take_reconciled_svg_use_count_for_test(&self) -> usize {
        RECONCILED_USE_COUNT.replace(0)
    }

    pub(crate) fn materialize_svg_use_reference(
        &mut self,
        element: DomHandle,
        target: DomHandle,
    ) -> Vec<DomHandle> {
        let mut invalidated = Vec::new();
        reconcile_svg_use_reference(
            &mut self.dom_host,
            element,
            Some(target),
            None,
            &mut invalidated,
        );
        invalidated
    }
}

pub(super) fn svg_use_mutations(dom: &DomHost, effects: &DomMutationEffects) -> SvgUseMutations {
    if !dom.has_svg_use_candidates() {
        return SvgUseMutations::default();
    }
    let mut binding_scopes = IndexSet::new();
    let mut href_changes = IndexSet::new();
    let mut source_changes = IndexSet::new();
    let style = effects.style();
    for attribute in style.attribute_mutations() {
        let node = attribute.target();
        source_changes.insert(node);
        match (attribute.namespace(), attribute.local_name()) {
            (None | Some(""), "id") => {
                binding_scopes.extend(dom.owner_document_handle(node));
            }
            (None | Some("" | XLINK_NAMESPACE), "href")
                if dom
                    .element(node)
                    .is_some_and(|tag| tag.is_svg_element("use")) =>
            {
                href_changes.insert(node);
            }
            _ => {}
        }
    }
    source_changes.extend(style.character_data_mutations().iter().copied());
    let affects_binding = |root| {
        dom.shadow_including_subtree(root).any(|node| {
            dom.element(node)
                .is_some_and(|tag| tag.id().is_some() || tag.is_svg_element("use"))
        })
    };
    for mutation in style.child_list_mutations() {
        // The parent records content removals even after the removed child
        // has lost its source ancestry.
        source_changes.insert(mutation.target());
        if mutation
            .added_nodes()
            .iter()
            .chain(mutation.removed_nodes())
            .copied()
            .any(affects_binding)
        {
            binding_scopes.extend(dom.owner_document_handle(mutation.target()));
        }
    }
    binding_scopes.extend(
        effects
            .tree()
            .disconnected_roots()
            .iter()
            .copied()
            .filter(|&root| affects_binding(root)),
    );
    SvgUseMutations {
        binding_scopes: binding_scopes.into_iter().collect(),
        href_changes: href_changes.into_iter().collect(),
        source_changes: source_changes.into_iter().collect(),
    }
}
