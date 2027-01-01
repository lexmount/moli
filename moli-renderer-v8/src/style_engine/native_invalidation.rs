use dom::ElementState;
use indexmap::{IndexMap, IndexSet};
use moli_selector::{
    StyleMutationSnapshots, StyloDomHostBinding, StyloElement,
    attribute_affects_presentational_hints, html_auto_directionality_root,
};
use selectors::{Element, matching::ElementSelectorFlags};
use style::{
    LocalName,
    data::ElementData,
    dom::{TElement, TNode},
    invalidation::element::{
        invalidator::SiblingTraversalMap,
        relative_selector::{DomMutationOperation, RelativeSelectorInvalidator},
        restyle_hints::RestyleHint,
        state_and_attributes::invalidate_snapshot_dependencies,
    },
};

use crate::{
    document_runtime::DomHandle,
    dom::native::{DomHost, Node},
};

use super::{
    MoliStyleEngine, StyleMutationEffect, computed::with_resolution_context_and_snapshots,
    document_world::DocumentStyleWorld, mutation_effect::retain_live_structural_mutation_effects,
};

mod radio;

#[derive(Default)]
pub(super) struct PendingNativeInvalidation {
    pub(super) snapshots: StyleMutationSnapshots,
    original_parents: IndexSet<DomHandle>,
    structures: Vec<StyleMutationEffect>,
    connected_roots: IndexSet<DomHandle>,
    detached_roots: IndexSet<DomHandle>,
    deferred_child_list_parents: IndexSet<DomHandle>,
    #[cfg(test)]
    structural_effect_count: usize,
    attribute_hints: IndexMap<DomHandle, RestyleHint>,
    subtrees: IndexSet<DomHandle>,
    states_without_snapshots: IndexMap<DomHandle, ElementState>,
}

impl PendingNativeInvalidation {
    pub(super) fn extend_snapshots(&mut self, host: &DomHost, snapshots: StyleMutationSnapshots) {
        self.original_parents.extend(
            snapshots
                .handles()
                .map(|handle| host.parent_node(handle).unwrap_or(handle)),
        );
        self.snapshots.merge(snapshots);
    }

    pub(super) fn record_state_bits(
        &mut self,
        host: &DomHost,
        element: DomHandle,
        changed: ElementState,
        old_state: ElementState,
    ) {
        self.original_parents
            .insert(host.parent_node(element).unwrap_or(element));
        self.snapshots
            .record_state_bits(element, changed, old_state);
    }

    pub(super) fn record_mutations(
        &mut self,
        engine: &MoliStyleEngine,
        world: &DocumentStyleWorld,
        host: &DomHost,
        effects: &[StyleMutationEffect],
        defer_structural_cleanup: bool,
    ) {
        // A control can change the default of another form, even when
        // that form is outside the subtree being edited.
        if effects.iter().any(may_reassociate_submit_buttons)
            && has_state_dependency(world, ElementState::DEFAULT)
        {
            for button in reassociated_submit_buttons(host, world.document, effects) {
                self.record_state_without_snapshot(host, button, ElementState::DEFAULT);
            }
        }
        if effects.iter().any(may_change_radio_groups)
            && has_state_dependency(world, ElementState::INDETERMINATE)
        {
            self.record_radio_mutations(host, world.document, effects);
        }
        let mut snapshots = StyleMutationSnapshots::default();
        for effect in effects {
            if defer_structural_cleanup {
                self.detached_roots
                    .extend(effect.detached_roots().iter().copied());
                if let StyleMutationEffect::ChildList { parent, .. } = effect {
                    self.deferred_child_list_parents.insert(*parent);
                }
            }
            #[cfg(test)]
            if !matches!(
                effect,
                StyleMutationEffect::Attribute { .. } | StyleMutationEffect::CharacterData { .. }
            ) {
                self.structural_effect_count += 1;
            }
            match effect {
                StyleMutationEffect::Attribute {
                    element,
                    namespace,
                    name,
                    old_value,
                    new_value,
                } => {
                    if old_value == new_value {
                        continue;
                    }
                    let namespace = namespace.as_deref();
                    let mut hint = host_attribute_restyle_hint(host, *element, namespace, name);
                    if engine.retained_style_references_attribute(world, host, *element, name) {
                        hint |= RestyleHint::RESTYLE_SELF;
                    }
                    if !hint.is_empty() {
                        *self.attribute_hints.entry(*element).or_default() |= hint;
                    }
                    if namespace.is_none()
                        && name == "exportparts"
                        && let Some(root) = host.shadow_root_handle(*element)
                    {
                        *self.attribute_hints.entry(root).or_default() |=
                            RestyleHint::restyle_subtree();
                    }
                    if !hint.is_empty()
                        || matches!(name.as_str(), "class" | "id" | "href")
                        || host.has_shadow_roots()
                        || attribute_may_match_selectors(world, name)
                    {
                        snapshots.record_attribute(*element, namespace, name, old_value.clone());
                    }
                }
                StyleMutationEffect::ConnectedSubtrees { roots } => {
                    self.connected_roots.extend(roots.iter().copied());
                }
                StyleMutationEffect::DisconnectedSubtrees { .. } => {}
                effect => {
                    // Changing the leading item/list pair can change :open
                    // without a popover transition, including on removal.
                    if let StyleMutationEffect::ChildList { parent, .. } = effect
                        && host.is_html_element_named(*parent, "submenu")
                        && has_state_dependency(world, ElementState::OPEN)
                    {
                        for item in host.child_handles(*parent) {
                            if host.is_html_element_named(item, "menuitem") {
                                self.record_state_without_snapshot(host, item, ElementState::OPEN);
                            }
                        }
                    }
                    self.structures.push(effect.clone());
                }
            }
        }
        self.extend_snapshots(host, snapshots);
    }

    pub(super) fn record_state_without_snapshot(
        &mut self,
        host: &DomHost,
        element: DomHandle,
        state: ElementState,
    ) {
        self.subtrees
            .insert(host.parent_node(element).unwrap_or(element));
        self.states_without_snapshots
            .entry(element)
            .or_insert(ElementState::empty())
            .insert(state);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.snapshots.is_empty()
            && self.structures.is_empty()
            && self.connected_roots.is_empty()
            && self.detached_roots.is_empty()
            && self.attribute_hints.is_empty()
            && self.subtrees.is_empty()
    }

    #[cfg(test)]
    pub(super) fn structural_effect_count_for_test(&self) -> usize {
        self.structural_effect_count
    }

    pub(super) fn drain(
        mut self,
        engine: &MoliStyleEngine,
        world: &DocumentStyleWorld,
        host: &DomHost,
    ) {
        if self.is_empty() {
            return;
        }

        // Retire removed roots before dropping history for consumed fragments.
        engine.invalidate_detached_style_subtrees(host, self.detached_roots.drain(..));
        let cleanup = engine.invalidation_cleanup_for_world(world);
        cleanup.invalidate_subtrees(
            host,
            self.deferred_child_list_parents
                .drain(..)
                .filter_map(|parent| html_auto_directionality_root(host, parent)),
        );
        retain_live_structural_mutation_effects(host, &mut self.structures);

        let dom_adapter = &engine.dom_adapter;
        let mut targets = self
            .attribute_hints
            .drain(..)
            .filter(|&(handle, _)| host.owner_document_handle(handle) == Some(world.document))
            .collect::<Vec<_>>();
        for &(handle, hint) in &targets {
            dom_adapter.mark_element_style_dirty(handle, hint);
        }
        let has_relative_selectors =
            |data: &style::stylist::CascadeData| data.relative_invalidation_map_attributes().used;
        let has_slot_state = |data: &style::stylist::CascadeData| {
            data.has_state_dependency(ElementState::HAS_SLOTTED)
        };
        let Some((relative_selectors, extra_snapshot_dependencies, slot_state_dependencies)) =
            world
                .document_state
                .try_with_retained_style_system(|retained| {
                    let relative = retained
                        .stylist
                        .iter_origins()
                        .any(|(data, _)| has_relative_selectors(data))
                        || retained
                            .shadow_cascade_data
                            .iter()
                            .any(|(_, data)| has_relative_selectors(data));
                    let snapshots = relative
                        || !retained.shadow_cascade_data.is_empty()
                        || retained
                            .stylist
                            .iter_origins()
                            .any(|(data, _)| data.has_nth_of_dependencies());
                    let slot_state = host.has_shadow_roots()
                        && (retained
                            .stylist
                            .iter_origins()
                            .any(|(data, _)| has_slot_state(data))
                            || retained
                                .shadow_cascade_data
                                .iter()
                                .any(|(_, data)| has_slot_state(data)));
                    (relative, snapshots, slot_state)
                })
        else {
            let mut subtrees = self.subtrees;
            subtrees.extend(self.original_parents);
            subtrees.extend(self.structures.iter().filter_map(mutation_root));
            cleanup.invalidate_subtrees(host, subtrees);
            cleanup.retain_native_invalidation_targets(host, targets);
            return;
        };

        if slot_state_dependencies {
            for slot in slots_with_changed_flattened_assignments(host, &self.structures) {
                self.record_state_without_snapshot(host, slot, ElementState::HAS_SLOTTED);
            }
        }
        let mut subtrees = self.subtrees;

        let replay_removal = self.snapshots.is_empty()
            && self
                .structures
                .iter()
                .filter(|effect| matches!(effect, StyleMutationEffect::ChildList { .. }))
                .take(2)
                .count()
                == 1;

        let splice_fallbacks = if relative_selectors {
            relative_splice_fallback_parents(host, &self.structures)
        } else {
            IndexSet::new()
        };

        let native_targets = dom_adapter.with_bound_host(host, |adapter| {
            adapter.with_mutation_snapshots(host, &self.snapshots, |map, handles| {
                with_resolution_context_and_snapshots(world, adapter, map, |mut resolution| {
                    resolution.with_stylo(|context| {
                        let stylist = context.shared.stylist;
                        for &handle in handles {
                            if host.owner_document_handle(handle) != Some(world.document) {
                                continue;
                            }
                            let Some(element) = adapter.element(host, handle) else {
                                continue;
                            };
                            if extra_snapshot_dependencies {
                                invalidate_snapshot_dependencies(stylist, map, element);
                                if relative_selectors
                                    && relative_snapshot_needs_shadow_host_recheck(element)
                                {
                                    invalidate_relative_boundaries(
                                        host,
                                        adapter,
                                        handle,
                                        &mut subtrees,
                                    );
                                }
                            }
                            // An unstyled source can still affect a retained sibling.
                            let mut scratch = ElementData::default();
                            let mut data = element.mutate_data();
                            data.as_deref_mut()
                                .unwrap_or(&mut scratch)
                                .invalidate_style_if_needed(
                                    element,
                                    context.shared,
                                    Some(&context.thread_local.stack_limit_checker),
                                    &mut context.thread_local.selector_caches,
                                );
                        }

                        if relative_selectors {
                            for (handle, state) in self.states_without_snapshots {
                                if host.owner_document_handle(handle) == Some(world.document)
                                    && let Some(element) = adapter.element(host, handle)
                                {
                                    invalidate_relative_state(stylist, element, state);
                                }
                            }
                        }

                        let insertions =
                            net_insertions(host, adapter, &splice_fallbacks, &self.structures);
                        for &parent in &splice_fallbacks {
                            if let Some(nodes) = insertions.get(&parent) {
                                for &node in nodes {
                                    if host.parent_node(node) == Some(parent)
                                        && let Some(element) = adapter.element(host, node)
                                    {
                                        invalidate_relative_splice(
                                            stylist,
                                            element,
                                            DomMutationOperation::Insert,
                                        );
                                    }
                                }
                            } else {
                                subtrees.insert(parent);
                                invalidate_relative_boundaries(
                                    host,
                                    adapter,
                                    parent,
                                    &mut subtrees,
                                );
                            }
                        }
                        for mutation in &self.structures {
                            let replay_relative = relative_selectors
                                && !mutation_root(mutation)
                                    .is_some_and(|root| splice_fallbacks.contains(&root));
                            invalidate_structure(
                                host,
                                adapter,
                                replay_relative.then_some(stylist),
                                replay_removal,
                                mutation,
                                &mut subtrees,
                            );
                        }
                    });
                });
            })
        });
        targets.extend(native_targets);
        cleanup.retain_native_invalidation_targets(host, targets);
        subtrees.extend(self.connected_roots);
        cleanup.invalidate_subtrees(host, subtrees);
    }
}

pub(super) fn has_state_dependency(world: &DocumentStyleWorld, state: ElementState) -> bool {
    world
        .document_state
        .try_with_retained_style_system(|retained| {
            retained
                .stylist
                .iter_origins()
                .any(|(data, _)| data.has_state_dependency(state))
                || retained
                    .shadow_cascade_data
                    .iter()
                    .any(|(_, data)| data.has_state_dependency(state))
        })
        == Some(true)
}

fn may_change_radio_groups(effect: &StyleMutationEffect) -> bool {
    match effect {
        StyleMutationEffect::Attribute {
            namespace: None,
            name,
            ..
        } => matches!(name.as_str(), "name" | "form" | "id" | "type"),
        StyleMutationEffect::ChildList { .. } => true,
        _ => false,
    }
}

fn may_reassociate_submit_buttons(effect: &StyleMutationEffect) -> bool {
    match effect {
        StyleMutationEffect::Attribute {
            namespace: None,
            name,
            ..
        } => matches!(name.as_str(), "form" | "id"),
        StyleMutationEffect::ChildList { .. } => true,
        _ => false,
    }
}

fn reassociated_submit_buttons(
    host: &DomHost,
    document: DomHandle,
    effects: &[StyleMutationEffect],
) -> IndexSet<DomHandle> {
    let mut changed = IndexSet::new();
    let mut owners = IndexSet::new();
    let mut form_ids = IndexSet::new();
    for effect in effects {
        match effect {
            StyleMutationEffect::Attribute {
                element,
                namespace: None,
                name,
                old_value,
                ..
            } if name == "form" && host.is_submit_button(*element) => {
                if let Some(parent) = host.parent_node(*element) {
                    owners.extend(host.form_owner_at(parent, old_value.as_deref()));
                }
                owners.extend(host.form_control_owner(*element));
                changed.insert(*element);
            }
            StyleMutationEffect::Attribute {
                element,
                namespace: None,
                name,
                old_value,
                new_value,
            } if name == "id" && host.is_html_element_named(*element, "form") => {
                form_ids.extend(old_value.as_deref());
                form_ids.extend(new_value.as_deref());
                owners.insert(*element);
            }
            StyleMutationEffect::ChildList {
                parent,
                added_nodes,
                removed_nodes,
                ..
            } => {
                let removed = removed_nodes.iter().map(|root| (root, false));
                let added = added_nodes.iter().map(|root| (root, true));
                for (&root, added) in removed.chain(added) {
                    for node in host.shadow_including_subtree(root) {
                        let Some(element) = host.element(node) else {
                            continue;
                        };
                        if element.is_html_element("form") {
                            form_ids.extend(element.id());
                        } else if added {
                            if host.is_submit_button(node) {
                                owners.extend(host.form_control_owner(node));
                                changed.insert(node);
                            }
                        } else if element.is_html_button() || host.is_submit_button(node) {
                            // A removed Auto button may already be inside a select.
                            owners.extend(
                                host.form_owner_at(*parent, element.attribute_ns("", "form")),
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }
    // A renamed or moved form can gain or lose controls outside its subtree.
    if !form_ids.is_empty() {
        for tag in ["button", "input"] {
            for node in host.html_elements_by_local_name_in_shadow_including_subtree(document, tag)
            {
                if let Some(id) = host.element(node).and_then(|e| e.attribute_ns("", "form"))
                    && !id.is_empty()
                    && form_ids.contains(id)
                    && host.is_submit_button(node)
                {
                    changed.insert(node);
                    owners.extend(host.form_control_owner(node));
                }
            }
        }
    }
    // Only the first unaffected submitter in each old or new form can
    // gain or lose :default when these controls move.
    for form in owners {
        let peer = host
            .form_submit_buttons(form)
            .find(|node| !changed.contains(node));
        changed.extend(peer);
    }
    changed
}

fn slots_with_changed_flattened_assignments(
    host: &DomHost,
    mutations: &[StyleMutationEffect],
) -> IndexSet<DomHandle> {
    let is_slot = |handle| {
        host.node(handle)
            .is_some_and(|node| node.is_html_element_named("slot"))
    };
    let mut slots = IndexSet::new();
    for mutation in mutations {
        let mut current = match mutation {
            StyleMutationEffect::SlotAssignment { slot, .. } => Some(*slot),
            StyleMutationEffect::ChildList { parent, .. } => Some(*parent),
            _ => None,
        };
        while let Some(slot) = current {
            if !is_slot(slot) || host.containing_shadow_root(slot).is_none() || !slots.insert(slot)
            {
                break;
            }
            // A nested slot contributes its flattened nodes through assignment
            // or as a direct fallback child of an empty slot.
            current = host.assigned_slot_for_node(slot).or_else(|| {
                host.parent_node(slot).filter(|&parent| {
                    is_slot(parent)
                        && host
                            .assigned_nodes_for_slot_with_options(parent, false)
                            .is_empty()
                })
            });
        }
    }
    slots
}

/// A series of splices can hide an original adjacent pair from the single-node
/// replay. Recheck the affected parent once when its history includes more
/// than one splice and at least one is a removal or an insertion in the middle.
fn relative_splice_fallback_parents(
    host: &DomHost,
    structures: &[StyleMutationEffect],
) -> IndexSet<DomHandle> {
    let mut parents = IndexMap::new();
    for effect in structures {
        if let StyleMutationEffect::ChildList {
            parent,
            added_nodes,
            removed_nodes,
            next_sibling,
            ..
        } = effect
            && added_nodes
                .iter()
                .chain(removed_nodes)
                .any(|&node| host.node(node).is_some_and(Node::is_element))
        {
            let append = next_sibling.is_none() && removed_nodes.is_empty();
            parents
                .entry(*parent)
                .and_modify(|(single, append_only)| {
                    *single = false;
                    *append_only &= append;
                })
                .or_insert((true, append));
        }
    }
    parents
        .into_iter()
        .filter_map(|(parent, (single, append_only))| (!single && !append_only).then_some(parent))
        .collect()
}

/// A renderer can insert a new child, remove it and insert it elsewhere
/// before the next style flush. If no selector inspected child positions and
/// every old child survives in order, only the final additions can supply a
/// new relative match. Keep the full fallback for any original removal.
fn net_insertions(
    host: &DomHost,
    adapter: &StyloDomHostBinding<'_>,
    parents: &IndexSet<DomHandle>,
    structures: &[StyleMutationEffect],
) -> IndexMap<DomHandle, IndexSet<DomHandle>> {
    let mut inserted: IndexMap<_, _> = parents
        .iter()
        .copied()
        .filter(|&parent| adapter.selector_flags(host, parent).for_parent().is_empty())
        .map(|parent| (parent, IndexSet::new()))
        .collect();
    if inserted.is_empty() {
        return inserted;
    }
    for effect in structures {
        let StyleMutationEffect::ChildList {
            parent,
            added_nodes,
            removed_nodes,
            ..
        } = effect
        else {
            continue;
        };
        let Some(nodes) = inserted.get_mut(parent) else {
            continue;
        };
        if removed_nodes.iter().any(|node| !nodes.swap_remove(node)) {
            inserted.swap_remove(parent);
        } else {
            nodes.extend(added_nodes.iter().copied());
        }
    }
    inserted
}

fn mutation_root(effect: &StyleMutationEffect) -> Option<DomHandle> {
    match effect {
        StyleMutationEffect::ChildList { parent, .. } => Some(*parent),
        StyleMutationEffect::SlotAssignment { slot, .. } => Some(*slot),
        _ => None,
    }
}

fn host_attribute_restyle_hint(
    host: &DomHost,
    element: DomHandle,
    namespace: Option<&str>,
    name: &str,
) -> RestyleHint {
    let descendants_depend_on_attribute = match (namespace, name) {
        (None, "style") => return RestyleHint::RESTYLE_STYLE_ATTRIBUTE,
        (None, "dir") => true,
        (_, "lang") => host
            .node(element)
            .and_then(Node::as_element)
            .is_some_and(|element| element.supports_language_attribute(namespace)),
        // Table-cell hints read cellpadding from their ancestor table.
        (None, "cellpadding") => host.is_html_element_named(element, "table"),
        (None, "part") if host.containing_shadow_root(element).is_some() => {
            // Pseudo styles are stored on the originating element.
            return RestyleHint::RESTYLE_SELF;
        }
        // Display size changes which option can act as a select's placeholder.
        (None, "size") => host.is_html_element_named(element, "select"),
        // Input type can change direction hints and submit controls' :default
        // state depends on type without using an attribute selector.
        (None, "type") => {
            host.is_html_element_named(element, "input")
                || host.is_html_element_named(element, "button")
        }
        _ => false,
    };
    if descendants_depend_on_attribute {
        RestyleHint::restyle_subtree()
    } else if attribute_affects_presentational_hints(host, element, namespace, name) {
        RestyleHint::RESTYLE_SELF
    } else {
        RestyleHint::empty()
    }
}

fn attribute_may_match_selectors(world: &DocumentStyleWorld, name: &str) -> bool {
    world
        .document_state
        .source_dirty_scope_snapshot()
        .requires_retained_style_update()
        || world
            .document_state
            .try_with_retained_style_system(|retained| {
                let name = LocalName::from(name);
                retained
                    .stylist
                    .iter_origins()
                    .any(|(data, _)| data.might_have_attribute_dependency(&name))
            })
            != Some(false)
}

fn invalidate_structure(
    host: &DomHost,
    adapter: &StyloDomHostBinding<'_>,
    stylist: Option<&style::stylist::Stylist>,
    replay_removal: bool,
    mutation: &StyleMutationEffect,
    subtrees: &mut IndexSet<DomHandle>,
) {
    use ElementSelectorFlags as Flags;

    match mutation {
        StyleMutationEffect::ChildList {
            parent,
            added_nodes,
            removed_nodes,
            previous_sibling,
            next_sibling,
        } => {
            let flags = adapter.selector_flags(host, *parent);
            if flags.contains(Flags::HAS_EMPTY_SELECTOR) {
                subtrees.insert(*parent);
                subtrees.extend(following_sibling_subtrees(host, *parent));
                invalidate_relative_boundaries(host, adapter, *parent, subtrees);
            }
            if added_nodes
                .iter()
                .chain(removed_nodes)
                .any(|&node| host.node(node).is_some_and(Node::is_element))
            {
                invalidate_child_positions(
                    host,
                    *parent,
                    flags,
                    *previous_sibling,
                    *next_sibling,
                    subtrees,
                );
                if stylist.is_some()
                    && flags.intersects(
                        Flags::HAS_EDGE_CHILD_SELECTOR
                            | Flags::HAS_SLOW_SELECTOR
                            | Flags::HAS_SLOW_SELECTOR_NTH
                            | Flags::HAS_SLOW_SELECTOR_NTH_OF,
                    )
                {
                    // An existing child can enter or leave a positional
                    // match even when the spliced nodes match no dependency.
                    invalidate_relative_boundaries(host, adapter, *parent, subtrees);
                }
            }
            let Some(stylist) = stylist else {
                return;
            };
            if next_sibling.is_some()
                && added_nodes
                    .iter()
                    .filter(|&&node| host.node(node).is_some_and(Node::is_element))
                    .nth(1)
                    .is_some()
            {
                // A fragment can break the old adjacency across the entire
                // splice. No individual inserted node can replay that pair.
                subtrees.insert(*parent);
                invalidate_relative_boundaries(host, adapter, *parent, subtrees);
                return;
            }
            for &node in added_nodes {
                if host.parent_node(node) == Some(*parent)
                    && let Some(element) = adapter.element(host, node)
                {
                    let operation = if next_sibling.is_none() {
                        DomMutationOperation::Append
                    } else {
                        DomMutationOperation::Insert
                    };
                    invalidate_relative_splice(stylist, element, operation);
                }
            }

            // Text replacement can change :empty (handled above), but cannot
            // change element adjacency. Replaying a text node as a removed
            // element would fall back to invalidating every relative anchor.
            if removed_nodes
                .iter()
                .any(|&node| host.node(node).is_none_or(Node::is_element))
            {
                let previous = adjacent_element(host, *previous_sibling, |host, node| {
                    host.node(node).and_then(Node::prev_sibling)
                });
                let next = adjacent_element(host, *next_sibling, DomHost::next_sibling);
                // A single detached node still carries the old subtree and
                // the splice supplies its former DOM position.
                let replayed_removal = if replay_removal
                    && let [removed] = removed_nodes.as_slice()
                    && added_nodes.is_empty()
                    && previous.map_or_else(
                        || {
                            host.node(*parent)
                                .and_then(Node::first_child)
                                .and_then(|child| {
                                    adjacent_element(host, Some(child), DomHost::next_sibling)
                                })
                        },
                        |previous| {
                            adjacent_element(
                                host,
                                host.next_sibling(previous),
                                DomHost::next_sibling,
                            )
                        },
                    ) == next
                {
                    adapter
                        .with_removed_element_position(
                            host,
                            *removed,
                            *parent,
                            previous,
                            next,
                            |element| {
                                invalidate_relative_splice(
                                    stylist,
                                    element,
                                    DomMutationOperation::Remove,
                                );
                            },
                        )
                        .is_some()
                } else {
                    false
                };
                if !replayed_removal {
                    // A coalesced replacement can omit the old intermediate
                    // adjacency. Cover its affected siblings and
                    // any observed relative anchors outside the splice.
                    subtrees.insert(*parent);
                    invalidate_relative_boundaries(host, adapter, *parent, subtrees);
                }
            }
        }
        StyleMutationEffect::CharacterData { node } => {
            let Some(parent) = host.parent_node(*node) else {
                return;
            };
            if adapter
                .element(host, parent)
                .is_some_and(|element| element.has_selector_flags(Flags::HAS_EMPTY_SELECTOR))
            {
                subtrees.insert(parent);
                subtrees.extend(following_sibling_subtrees(host, parent));
                invalidate_relative_boundaries(host, adapter, parent, subtrees);
            }
        }
        StyleMutationEffect::SlotAssignment {
            slot,
            previous_assigned_nodes,
            assigned_nodes,
        } => {
            if let (Some(previous), Some(current)) = (previous_assigned_nodes, assigned_nodes) {
                if previous != current {
                    subtrees.extend(previous.iter().chain(current).copied());
                    subtrees.insert(*slot);
                }
            } else if let Some(host_element) = host
                .containing_shadow_root(*slot)
                .and_then(|root| host.shadow_root_host(root))
            {
                subtrees.insert(host_element);
            }
        }
        _ => {}
    }
}

fn invalidate_child_positions(
    host: &DomHost,
    parent: DomHandle,
    flags: ElementSelectorFlags,
    previous: Option<DomHandle>,
    next: Option<DomHandle>,
    subtrees: &mut IndexSet<DomHandle>,
) {
    use ElementSelectorFlags as Flags;
    if flags.for_parent().is_empty() {
        return;
    }
    if [previous, next]
        .into_iter()
        .flatten()
        .any(|sibling| host.parent_node(sibling) != Some(parent))
    {
        // Deferred splices may also remove an earlier splice's neighbor.
        // Revalidate this parent when that boundary can no longer be read.
        subtrees.insert(parent);
        return;
    }
    let previous = adjacent_element(host, previous, |host, node| {
        host.node(node).and_then(Node::prev_sibling)
    });
    let next = adjacent_element(host, next, DomHost::next_sibling);
    if flags.intersects(Flags::HAS_SLOW_SELECTOR | Flags::MAY_HAVE_TREE_COUNTING_FUNCTION) {
        // nth-last-child and sibling-count() can reach earlier children.
        subtrees.insert(parent);
        subtrees.extend(previous);
        subtrees.extend(next);
    } else if flags.intersects(Flags::HAS_SLOW_SELECTOR_NTH | Flags::HAS_SLOW_SELECTOR_NTH_OF) {
        if let Some(next) = next {
            subtrees.insert(next);
            subtrees.extend(following_sibling_subtrees(host, next));
        }
    } else if flags.contains(Flags::HAS_SLOW_SELECTOR_LATER_SIBLINGS) {
        // Always dirty the immediate splice boundary. A sibling chain can
        // also affect later targets, so cover the rest lazily.
        if let Some(next) = next {
            subtrees.insert(next);
        }
        if next.is_some_and(|next| host.next_sibling(next).is_some()) {
            subtrees.insert(parent);
        }
    }

    if flags.contains(Flags::HAS_EDGE_CHILD_SELECTOR) {
        if previous.is_none() {
            subtrees.extend(next);
        }
        if next.is_none() {
            subtrees.extend(previous);
        }
    }
}

fn adjacent_element(
    host: &DomHost,
    start: Option<DomHandle>,
    step: impl Fn(&DomHost, DomHandle) -> Option<DomHandle>,
) -> Option<DomHandle> {
    std::iter::successors(start, |&handle| step(host, handle))
        .find(|&node| host.node(node).is_some_and(Node::is_element))
}

fn invalidate_relative_state(
    stylist: &style::stylist::Stylist,
    element: StyloElement<'_>,
    state: ElementState,
) {
    RelativeSelectorInvalidator {
        element,
        quirks_mode: stylist.quirks_mode(),
        snapshot_table: None,
        invalidated: |_, _| {},
        affected: None,
        sibling_traversal_map: SiblingTraversalMap::default(),
        _marker: std::marker::PhantomData,
    }
    .invalidate_relative_selectors_for_this(
        stylist,
        |element, host, data, quirks, collector| {
            // Aggregate states can change during a splice before the host can
            // observe their old bits. Consider every matching state dependency.
            data.relative_selector_invalidation_map()
                .state_affecting_selectors
                .lookup_with_additional(*element, quirks, None, &[], state, |dependency| {
                    if dependency.state.intersects(state) {
                        collector.add_dependency(&dependency.dep, *element, host);
                    }
                    true
                });
        },
    );
}

fn invalidate_relative_splice(
    stylist: &style::stylist::Stylist,
    element: StyloElement<'_>,
    operation: DomMutationOperation,
) {
    let inherited = inherited_search_direction(element);
    if inherited.is_empty() {
        return;
    }
    let previous = element.prev_sibling_element();
    let next = element.next_sibling_element();
    let invalidate = |element, subtree, operation, sibling_traversal_map| {
        RelativeSelectorInvalidator {
            element,
            quirks_mode: stylist.quirks_mode(),
            snapshot_table: None,
            invalidated: |_, _| {},
            affected: None,
            sibling_traversal_map,
            _marker: std::marker::PhantomData,
        }
        .invalidate_relative_selectors_for_dom_mutation(subtree, stylist, inherited, operation);
    };

    // The adjacent pair can gain or lose a match independently of the
    // inserted/removed element. Compare it with the splice node absent.
    if !matches!(operation, DomMutationOperation::Append)
        && let (Some(previous), Some(next)) = (previous, next)
    {
        invalidate(
            previous,
            false,
            DomMutationOperation::SideEffectPrevSibling,
            SiblingTraversalMap::new(previous, previous.prev_sibling_element(), Some(next)),
        );
        invalidate(
            next,
            false,
            DomMutationOperation::SideEffectNextSibling,
            SiblingTraversalMap::new(next, Some(previous), next.next_sibling_element()),
        );
    }
    invalidate(element, true, operation, SiblingTraversalMap::default());
}

fn inherited_search_direction(element: StyloElement<'_>) -> ElementSelectorFlags {
    use ElementSelectorFlags as Flags;
    let mut direction = Flags::empty();
    let mut parent = element.as_node().parent_element_or_host();
    while let Some(ancestor) = parent {
        if has_any_flags(
            ancestor,
            Flags::ANCHORS_RELATIVE_SELECTOR | Flags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT,
        ) {
            direction.insert(Flags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR);
        }
        direction |= ancestor.relative_selector_search_direction();
        if !direction.is_empty() {
            break;
        }
        parent = ancestor.as_node().parent_element_or_host();
    }
    if let Some(previous) = element.prev_sibling_element() {
        if has_any_flags(
            previous,
            Flags::ANCHORS_RELATIVE_SELECTOR | Flags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT,
        ) {
            direction.insert(Flags::RELATIVE_SELECTOR_SEARCH_DIRECTION_SIBLING);
        }
        direction |= previous.relative_selector_search_direction()
            & Flags::RELATIVE_SELECTOR_SEARCH_DIRECTION_SIBLING;
    }
    direction
}

fn relative_snapshot_needs_shadow_host_recheck(element: StyloElement<'_>) -> bool {
    use ElementSelectorFlags as Flags;
    let anchors = Flags::ANCHORS_RELATIVE_SELECTOR | Flags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT;
    let ancestor_direction = Flags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR;
    if !element
        .relative_selector_search_direction()
        .intersects(ancestor_direction)
    {
        return false;
    }
    // An inner dependency of :host:has() can lose its host scope
    // during the native invalidation walk.
    element
        .containing_shadow_host()
        .is_some_and(|host| has_any_flags(host, anchors))
}

fn invalidate_relative_boundaries(
    host: &DomHost,
    adapter: &StyloDomHostBinding<'_>,
    parent: DomHandle,
    subtrees: &mut IndexSet<DomHandle>,
) {
    use ElementSelectorFlags as Flags;

    let mut current = Some(parent);
    while let Some(handle) = current {
        if let Some(element) = adapter.element(host, handle) {
            let reaches_other_subjects =
                element.has_selector_flags(Flags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT);
            if reaches_other_subjects {
                subtrees.insert(handle);
            } else if element.has_selector_flags(Flags::ANCHORS_RELATIVE_SELECTOR) {
                // The relative selector changes this subject's match. Its
                // new computed style drives any inheritance to descendants.
                let hint = RestyleHint::RESTYLE_SELF;
                if let Some(mut data) = element.mutate_data() {
                    data.hint.insert(hint);
                }
                element.note_style_invalidation(hint);
            }
            if reaches_other_subjects
                && host.parent_node(handle).is_some_and(|parent| {
                    adapter
                        .selector_flags(host, parent)
                        .contains(Flags::HAS_SLOW_SELECTOR_LATER_SIBLINGS)
                })
            {
                subtrees.extend(following_sibling_subtrees(host, handle));
            }
            if element
                .relative_selector_search_direction()
                .contains(Flags::RELATIVE_SELECTOR_SEARCH_DIRECTION_SIBLING)
                && let Some(parent) = host.parent_node(handle)
            {
                subtrees.insert(parent);
            }
        }
        current = host
            .parent_node(handle)
            .or_else(|| host.shadow_root_host(handle));
    }
}

fn following_sibling_subtrees(
    host: &DomHost,
    element: DomHandle,
) -> impl Iterator<Item = DomHandle> + '_ {
    std::iter::successors(host.next_sibling(element), |&node| host.next_sibling(node))
        .filter(|&node| host.node(node).is_some_and(Node::is_element))
}

pub(super) fn style_attribute_in_selector(stylist: &style::stylist::Stylist) -> bool {
    let style = LocalName::from("style");
    stylist
        .iter_origins()
        .any(|(data, _)| data.might_have_attribute_dependency(&style))
}

fn has_any_flags(element: StyloElement<'_>, flags: ElementSelectorFlags) -> bool {
    flags.iter().any(|flag| element.has_selector_flags(flag))
}
