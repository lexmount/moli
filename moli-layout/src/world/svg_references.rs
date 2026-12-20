use std::{
    collections::{HashMap, HashSet},
    fmt::Debug,
    hash::Hash,
    sync::Arc,
};

use crate::{LayoutSource, SvgLayoutResult, SvgReferenceDependencies};

use super::LayoutBoxId;

type Consumer<N> = (LayoutBoxId, N);
type LookupKey<N> = (N, Arc<str>);

#[derive(Debug)]
pub(super) struct SvgReferenceIndex<N> {
    targets: HashMap<N, HashSet<Consumer<N>>>,
    former_ancestors: HashMap<N, HashSet<Consumer<N>>>,
    lookups: HashMap<LookupKey<N>, HashSet<(Consumer<N>, Option<N>)>>,
    document_changes: HashSet<Consumer<N>>,
}

impl<N> Default for SvgReferenceIndex<N> {
    fn default() -> Self {
        Self {
            targets: HashMap::new(),
            former_ancestors: HashMap::new(),
            lookups: HashMap::new(),
            document_changes: HashSet::new(),
        }
    }
}

impl<N: Copy + Debug + Eq + Hash> SvgReferenceIndex<N> {
    pub(super) fn replace(
        &mut self,
        owner: LayoutBoxId,
        previous: Option<&SvgLayoutResult<N>>,
        next: Option<&SvgLayoutResult<N>>,
    ) {
        for (result, insert) in previous
            .into_iter()
            .map(|result| (result, false))
            .chain(next.into_iter().map(|result| (result, true)))
        {
            visit_dependencies(result, None, &mut |node, dependencies| {
                let consumer = (owner, node);
                if let Some(dependencies) = dependencies {
                    for &target in &dependencies.targets {
                        update(&mut self.targets, target, consumer, insert);
                    }
                    for &ancestor in &dependencies.ancestors {
                        update(&mut self.former_ancestors, ancestor, consumer, insert);
                    }
                    for lookup in &dependencies.id_lookups {
                        update(
                            &mut self.lookups,
                            (lookup.scope, lookup.id.clone()),
                            (consumer, lookup.target),
                            insert,
                        );
                    }
                    if !dependencies.recheck_on_document_change {
                        return;
                    }
                }
                if insert {
                    self.document_changes.insert(consumer);
                } else {
                    self.document_changes.remove(&consumer);
                }
            });
        }
    }

    pub(super) fn has_consumers(&self, root: N) -> bool {
        self.targets.contains_key(&root)
            || self.former_ancestors.contains_key(&root)
            || !self.document_changes.is_empty()
    }

    pub(super) fn dirty_consumers(
        &self,
        source: &impl LayoutSource<NodeId = N>,
        changes: &HashSet<N>,
        branches: &HashSet<N>,
    ) -> HashMap<LayoutBoxId, Vec<N>> {
        let mut dirty = self.document_changes.clone();
        for consumers in changes
            .iter()
            .filter_map(|node| self.former_ancestors.get(node))
            .chain(branches.iter().filter_map(|node| self.targets.get(node)))
        {
            dirty.extend(consumers);
        }
        let mut validate = |scope, id: &str, consumers: &HashSet<_>| {
            let current = source.svg_id_target(scope, id);
            dirty.extend(
                consumers
                    .iter()
                    .filter_map(|&(consumer, previous)| (current != previous).then_some(consumer)),
            );
        };
        if !self.lookups.is_empty() {
            if let Some(bindings) = source.changed_svg_id_bindings() {
                for key in bindings {
                    if let Some(consumers) = self.lookups.get(&key) {
                        validate(key.0, &key.1, consumers);
                    }
                }
            } else {
                for ((scope, id), consumers) in &self.lookups {
                    validate(*scope, id, consumers);
                }
            }
        }
        let mut owners = HashMap::<_, Vec<_>>::new();
        for (owner, consumer) in dirty {
            owners.entry(owner).or_default().push(consumer);
        }
        owners
    }
}

fn update<K: Eq + Hash, V: Eq + Hash>(
    index: &mut HashMap<K, HashSet<V>>,
    key: K,
    value: V,
    insert: bool,
) {
    if insert {
        index.entry(key).or_default().insert(value);
    } else if let std::collections::hash_map::Entry::Occupied(mut entry) = index.entry(key) {
        entry.get_mut().remove(&value);
        if entry.get().is_empty() {
            entry.remove();
        }
    }
}

fn visit_dependencies<N: Copy + Debug + Eq + Hash>(
    result: &SvgLayoutResult<N>,
    embedded_owner: Option<N>,
    visit: &mut impl FnMut(N, Option<&SvgReferenceDependencies<N>>),
) {
    for (slot, deps) in &result.reference_dependencies {
        visit(embedded_owner.unwrap_or(result.elements[*slot]), Some(deps));
    }
    for embedded in &result.embedded {
        // A descendant SVG reached through embedded CSS contributes to
        // the foreignObject that retains the CSS layout and its paint.
        let consumer = embedded_owner.unwrap_or(result.elements[embedded.element_index]);
        for (root, _) in embedded.tree.svg_viewports() {
            if let Some(svg) = embedded.tree.svg_layout_result(root) {
                visit_dependencies(svg, Some(consumer), visit);
            } else {
                visit(consumer, None);
            }
        }
    }
}
