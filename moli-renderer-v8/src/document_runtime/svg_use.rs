use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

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
    bindings: HashSet<SvgFragmentKey>,
    uses: IndexSet<DomHandle>,
    source_changes: Vec<DomHandle>,
}

type SvgFragmentKey = (DomHandle, Arc<str>);

#[derive(Debug, Default)]
pub(super) struct SvgUseSubscriptions {
    consumers: HashMap<SvgFragmentKey, IndexSet<DomHandle>>,
    lookups: HashMap<DomHandle, HashSet<SvgFragmentKey>>,
}

impl SvgUseSubscriptions {
    fn replace(&mut self, element: DomHandle, lookups: HashSet<SvgFragmentKey>) {
        if let Some(old) = self.lookups.remove(&element) {
            for key in old.difference(&lookups) {
                if let std::collections::hash_map::Entry::Occupied(mut entry) =
                    self.consumers.entry(key.clone())
                {
                    entry.get_mut().swap_remove(&element);
                    if entry.get().is_empty() {
                        entry.remove();
                    }
                }
            }
        }
        if lookups.is_empty() {
            return;
        }
        for key in &lookups {
            self.consumers
                .entry(key.clone())
                .or_default()
                .insert(element);
        }
        self.lookups.insert(element, lookups);
    }
}

impl DocumentRuntime {
    /// Resolve local references in the affected author tree scopes. Resource
    /// Document references use the same instance binding after admission.
    pub(super) fn reconcile_svg_use_mutations(
        &mut self,
        mutations: SvgUseMutations,
    ) -> Vec<DomHandle> {
        let mut candidates = mutations.uses;
        for binding in mutations.bindings {
            if let Some(consumers) = self.svg_use_subscriptions.consumers.get(&binding) {
                candidates.extend(consumers);
            }
        }
        candidates.extend(
            self.dom_host
                .svg_use_hosts_affected_by_sources(&mutations.source_changes),
        );
        self.reconcile_svg_use_candidates(candidates, Some(&mutations.source_changes))
    }

    pub(crate) fn prepare_document_svg_uses(
        &mut self,
        document: DomHandle,
    ) -> (Vec<DomHandle>, Vec<DomHandle>) {
        let elements = self
            .dom_host
            .svg_use_candidate_handles()
            .into_iter()
            .filter(|&element| {
                self.dom_host.owner_document_handle(element) == Some(document)
                    && self.dom_host.is_connected(element)
            })
            .collect::<Vec<_>>();
        let retired = self.reconcile_svg_use_candidates(elements.iter().copied(), None);
        (elements, retired)
    }

    pub(crate) fn retire_svg_use_subscriptions(&mut self, document: DomHandle) {
        let retired = self
            .svg_use_subscriptions
            .lookups
            .keys()
            .copied()
            .filter(|&node| {
                self.dom_host
                    .owner_document_handle(node)
                    .is_none_or(|owner| owner == document)
            })
            .collect::<Vec<_>>();
        for node in retired {
            self.svg_use_subscriptions.replace(node, HashSet::new());
        }
    }

    fn reconcile_svg_use_candidates(
        &mut self,
        candidates: impl IntoIterator<Item = DomHandle>,
        source_changes: Option<&[DomHandle]>,
    ) -> Vec<DomHandle> {
        let mut invalidated = Vec::new();
        let mut resolver = SvgUseResolver::tracking_lookups();
        for element in candidates {
            if self.dom_host.is_svg_use_instance_member(element) {
                continue;
            }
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
                self.svg_use_subscriptions
                    .replace(element, resolver.take_lookups());
                continue;
            }
            resolver.reconcile(
                &mut self.dom_host,
                element,
                target,
                source_changes,
                &mut invalidated,
            );
            self.svg_use_subscriptions
                .replace(element, resolver.take_lookups());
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
    let mut mutations = SvgUseMutations::default();
    let mut source_changes = IndexSet::new();
    let style = effects.style();
    for attribute in style.attribute_mutations() {
        let node = attribute.target();
        source_changes.insert(node);
        match (attribute.namespace(), attribute.local_name()) {
            (None | Some(""), "id")
                if dom.is_connected(node)
                    && let Some(scope) = dom.author_tree_scope(node) =>
            {
                for id in attribute
                    .old_value()
                    .into_iter()
                    .chain(attribute.new_value())
                {
                    mutations.bindings.insert((scope, Arc::from(id)));
                }
            }
            (None | Some("" | XLINK_NAMESPACE), "href")
                if dom
                    .element(node)
                    .is_some_and(|tag| tag.is_svg_element("use")) =>
            {
                mutations.uses.insert(node);
            }
            _ => {}
        }
    }
    source_changes.extend(style.character_data_mutations().iter().copied());
    let mut roots = IndexSet::new();
    for mutation in style.child_list_mutations() {
        // The parent records content removals even after the removed child
        // has lost its source ancestry.
        let parent = mutation.target();
        source_changes.insert(parent);
        let scope = dom.author_tree_scope(parent);
        for &root in mutation
            .added_nodes()
            .iter()
            .chain(mutation.removed_nodes())
        {
            roots.insert(root);
            if let Some(scope) = scope {
                dom.visit_subtree_id_bindings(root, scope, |scope, id| {
                    mutations.bindings.insert((scope, Arc::from(id)));
                });
            }
        }
    }
    roots.extend(effects.tree().disconnected_roots().iter().copied());
    roots.extend(effects.tree().connected_roots().iter().copied());
    mutations.uses.extend(roots.into_iter().flat_map(|root| {
        dom.shadow_including_subtree(root).filter(|&node| {
            dom.element(node)
                .is_some_and(|element| element.is_svg_element("use"))
        })
    }));
    mutations.source_changes = source_changes.into_iter().collect();
    mutations
}
