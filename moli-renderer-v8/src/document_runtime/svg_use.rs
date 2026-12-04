use indexmap::IndexSet;

use super::{DocumentRuntime, DomHandle};
use crate::dom::native::{DomHost, DomMutationEffects, Node};

// A shallow sprite can still multiply the number of instances exponentially.
const MAX_USE_INSTANCE_DEPTH: usize = 128;
const MAX_USE_INSTANCE_NODES: usize = 65_536;

struct SvgUseReconciliation<'a> {
    source_changes: Option<&'a [DomHandle]>,
    sources: Vec<DomHandle>,
    remaining_nodes: usize,
    invalidated: &'a mut Vec<DomHandle>,
}

impl<'a> SvgUseReconciliation<'a> {
    fn new(source_changes: Option<&'a [DomHandle]>, invalidated: &'a mut Vec<DomHandle>) -> Self {
        Self {
            source_changes,
            sources: Vec::new(),
            remaining_nodes: MAX_USE_INSTANCE_NODES,
            invalidated,
        }
    }

    fn source_changed(&self, dom: &DomHost, source: DomHandle) -> bool {
        self.source_changes.is_none_or(|changes| {
            changes
                .iter()
                .any(|&node| dom.is_host_including_inclusive_ancestor(source, node))
        })
    }
}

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
        let mut reconciliation = SvgUseReconciliation::new(source_changes, invalidated);
        self.reconcile_svg_use_instance(element, target, &mut reconciliation);
    }

    pub(crate) fn materialize_svg_use_reference(
        &mut self,
        element: DomHandle,
        target: DomHandle,
    ) -> Vec<DomHandle> {
        let mut invalidated = Vec::new();
        let mut reconciliation = SvgUseReconciliation::new(None, &mut invalidated);
        self.reconcile_svg_use_instance(element, Some(target), &mut reconciliation);
        invalidated
    }

    fn reconcile_svg_use_instance(
        &mut self,
        element: DomHandle,
        target: Option<DomHandle>,
        reconciliation: &mut SvgUseReconciliation<'_>,
    ) {
        let target = target.filter(|source| {
            reconciliation.sources.len() < MAX_USE_INSTANCE_DEPTH
                && !reconciliation.sources.contains(source)
        });
        if let Some((_, instance)) = self.dom_host.svg_use_instance(element) {
            let source = instance.source_root();
            let reuse = Some(source) == target
                && instance.node_count() <= reconciliation.remaining_nodes
                && (!reconciliation.source_changed(&self.dom_host, source)
                    || self
                        .dom_host
                        .synchronize_svg_use_instance(element)
                        .is_some_and(|changed| {
                            reconciliation.invalidated.extend(changed);
                            true
                        }));
            if !reuse {
                reconciliation
                    .invalidated
                    .extend(self.dom_host.retire_svg_use_instance_root(element));
            }
        }
        let Some(target) = target else {
            return;
        };
        if self
            .dom_host
            .create_svg_use_instance_root(element, target, reconciliation.remaining_nodes)
            .is_none()
        {
            return;
        }
        let (_, instance) = self
            .dom_host
            .svg_use_instance(element)
            .expect("a materialized SVG binding");
        reconciliation.remaining_nodes = reconciliation
            .remaining_nodes
            .saturating_sub(instance.node_count());
        if instance.nested_uses().is_empty() {
            return;
        }
        reconciliation.sources.push(target);
        for &(host, source) in instance.nested_uses() {
            let target = local_reference_target(&self.dom_host, source);
            self.reconcile_svg_use_instance(host, target, reconciliation);
        }
        reconciliation.sources.pop();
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

fn local_reference_target(dom: &DomHost, element: DomHandle) -> Option<DomHandle> {
    let node = dom.node(element)?;
    let document = node.owner_document()?;
    let resource = dom.is_svg_use_resource_document(document);
    if (!node.is_connected() && !resource) || !node.as_element()?.is_svg_element("use") {
        return None;
    }
    let href = node.as_element()?.svg_href()?.trim();
    let fragment = if let Some(fragment) = href.strip_prefix('#') {
        fragment.to_owned()
    } else {
        let document = dom.node(document)?.as_document()?;
        let mut url = document.base_url().join(href).ok()?;
        let fragment = url.fragment()?.to_owned();
        url.set_fragment(None);
        let mut document_url = document.url().clone();
        document_url.set_fragment(None);
        if url != document_url {
            return None;
        }
        fragment
    };
    let fragment = percent_encoding::percent_decode_str(&fragment)
        .decode_utf8()
        .ok()?;
    if fragment.is_empty() {
        return None;
    }
    let scope = match dom.containing_shadow_root(element) {
        Some(root) if dom.author_shadow_root_host(root).is_some() => root,
        Some(_) => return None,
        None => document,
    };
    let source = if resource {
        dom.svg_use_resource_target(document, &fragment)
    } else if document == dom.document_handle() && scope == document {
        dom.element_handle_by_id(&fragment)
    } else {
        dom.element_handle_by_id_in_subtree(scope, &fragment)
    }?;
    // Targets that contain the same <use> would recursively instantiate it.
    let mut current = Some(element);
    while let Some(handle) = current {
        if handle == source {
            return None;
        }
        current = dom.node(handle).and_then(Node::parent_node);
    }
    dom.svg_element(source)?;
    Some(source)
}
