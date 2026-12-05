use indexmap::IndexSet;

use super::{DocumentRuntime, DomHandle};
use crate::dom::native::{DomHost, DomMutationEffects};
use moli_svg_layout::{local_reference_target, reconcile_svg_use_reference};

#[derive(Default)]
pub(super) struct SvgUseMutations {
    scopes: Vec<DomHandle>,
    source_changes: Vec<DomHandle>,
}

impl DocumentRuntime {
    /// Resolve local references in the affected author tree scopes. Resource
    /// Document references use the same instance binding after admission.
    pub(super) fn reconcile_svg_use_mutations(
        &mut self,
        mutations: SvgUseMutations,
    ) -> Vec<DomHandle> {
        self.reconcile_local_svg_uses(&mutations.scopes, Some(&mutations.source_changes))
    }

    pub(crate) fn reconcile_local_svg_uses(
        &mut self,
        scopes: &[DomHandle],
        source_changes: Option<&[DomHandle]>,
    ) -> Vec<DomHandle> {
        if scopes.is_empty() {
            return Vec::new();
        }
        let mut invalidated = Vec::new();
        for element in self.dom_host.svg_use_candidate_handles() {
            let document = self.dom_host.owner_document_handle(element);
            if scopes.iter().any(|&scope| {
                document == Some(scope)
                    || self
                        .dom_host
                        .is_host_including_inclusive_ancestor(scope, element)
            }) {
                self.reconcile_local_svg_use(element, source_changes, &mut invalidated);
            }
        }
        invalidated
    }

    fn reconcile_local_svg_use(
        &mut self,
        element: DomHandle,
        source_changes: Option<&[DomHandle]>,
        invalidated: &mut Vec<DomHandle>,
    ) {
        let target = local_reference_target(&self.dom_host, element);
        if target.is_none()
            && self
                .dom_host
                .svg_use_instance(element)
                .is_some_and(|(_, instance)| {
                    self.dom_host
                        .is_svg_use_resource_document(instance.source_document())
                })
        {
            return;
        }
        reconcile_svg_use_reference(
            &mut self.dom_host,
            element,
            target,
            source_changes,
            invalidated,
        );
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
    let mut scopes = IndexSet::new();
    let mut source_changes = IndexSet::new();
    let mut include_source_change = |node| {
        scopes.extend(dom.owner_document_handle(node));
        source_changes.insert(node);
    };
    let style = effects.style();
    for attribute in style.attribute_mutations() {
        if dom.svg_element(attribute.target()).is_some() {
            include_source_change(attribute.target());
        }
    }
    for &node in style.character_data_mutations() {
        if dom
            .parent_node(node)
            .is_some_and(|parent| dom.svg_element(parent).is_some())
        {
            include_source_change(node);
        }
    }
    let contains_svg = |root| {
        dom.shadow_including_subtree(root)
            .any(|node| dom.svg_element(node).is_some())
    };
    for mutation in style.child_list_mutations() {
        if dom.svg_element(mutation.target()).is_some()
            || mutation
                .added_nodes()
                .iter()
                .chain(mutation.removed_nodes())
                .copied()
                .any(contains_svg)
        {
            include_source_change(mutation.target());
        }
    }
    scopes.extend(
        effects
            .tree()
            .disconnected_roots()
            .iter()
            .copied()
            .filter(|&root| contains_svg(root)),
    );
    SvgUseMutations {
        scopes: scopes.into_iter().collect(),
        source_changes: source_changes.into_iter().collect(),
    }
}
