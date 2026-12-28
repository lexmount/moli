use std::{borrow::Cow, collections::HashMap, sync::Arc};

use dom::ElementState as StyloElementState;
use indexmap::IndexSet;
use moli_selector::{CssDirection, html_auto_directionality_root, html_directionality};
use smallvec::SmallVec;
use style::{
    LocalName, invalidation::element::restyle_hints::RestyleHint,
    stylesheets::container_rule::ContainerAttributeDependencyKind,
};

#[cfg(test)]
use crate::protocol_types::EmulatedMediaOverrides;
use crate::{
    document_runtime::DomHandle,
    dom::native::{DomFocusStateChange, DomHost},
};

use super::{
    MoliStyleEngine, StyleMutationEffect, cause::PendingStyleInvalidationCause,
    document_world::DocumentStyleWorld, snapshot::snapshot_state_change,
};

type StyleMutationGroups<'a> = SmallVec<[(DomHandle, Cow<'a, [StyleMutationEffect]>); 1]>;

impl MoliStyleEngine {
    pub(crate) fn document_has_style_state(&self, document: DomHandle) -> bool {
        let Some(world) = self.document_worlds.active_world(document) else {
            return false;
        };
        world_has_style_state(self, &world)
    }

    #[cfg(test)]
    pub(crate) fn invalidate_for_mutations(
        &mut self,
        host: &DomHost,
        effects: &[StyleMutationEffect],
        _emulated_media: &EmulatedMediaOverrides,
    ) {
        self.invalidate_dom_mutations(host, effects);
    }

    pub(crate) fn invalidate_dom_mutations(
        &mut self,
        host: &DomHost,
        effects: &[StyleMutationEffect],
    ) {
        for (document, effects) in style_mutation_effects_by_owner_document(host, effects) {
            let world = self.world_for_document(document);
            world
                .document_state
                .note_screen_style_attribute_changes(effects.iter().filter_map(|effect| {
                    let StyleMutationEffect::Attribute { element, .. } = effect else {
                        return None;
                    };
                    (!effect.affects_native_layout(host) && host.is_connected(*element))
                        .then_some(*element)
                }));
            if !world_has_style_state(self, &world) {
                world.document_state.note_full_screen_style_invalidation();
                world.document_state.note_style_input_change();
                continue;
            }
            // New content has no old Stylo style to invalidate. Include it
            // even if the insertion did not affect any existing selector.
            let mark_subtree = |&root: &DomHandle| {
                world
                    .document_state
                    .animation_restyles
                    .note(root, super::StyleInvalidationScope::Subtree);
            };
            for effect in effects.iter() {
                match effect {
                    StyleMutationEffect::ConnectedSubtrees { roots } => {
                        roots.iter().for_each(mark_subtree)
                    }
                    StyleMutationEffect::ChildList { added_nodes, .. } => {
                        added_nodes.iter().for_each(mark_subtree)
                    }
                    StyleMutationEffect::SlotAssignment {
                        previous_assigned_nodes,
                        assigned_nodes,
                        ..
                    } => {
                        previous_assigned_nodes
                            .iter()
                            .chain(assigned_nodes)
                            .flatten()
                            .for_each(mark_subtree);
                    }
                    _ => {}
                }
            }
            world.document_state.note_style_input_change();
            self.invalidate_mutation_dependent_subtrees(&world, host, &effects);
            let defer_cleanup = should_defer_structural_cleanup(&effects);
            if !defer_cleanup {
                let detached_roots = effects
                    .iter()
                    .flat_map(StyleMutationEffect::detached_roots)
                    .copied()
                    .collect::<IndexSet<_>>();
                self.invalidate_detached_style_subtrees(host, detached_roots);
            }
            world.pending_invalidations.borrow_mut().record_mutations(
                self,
                &world,
                host,
                &effects,
                defer_cleanup,
            );
        }
    }

    fn invalidate_mutation_dependent_subtrees(
        &self,
        world: &DocumentStyleWorld,
        host: &DomHost,
        effects: &[StyleMutationEffect],
    ) {
        let mut roots = html_auto_directionality_roots_for_mutations(host, effects);
        let direction_bits = StyloElementState::LTR | StyloElementState::RTL;
        for &element in &roots {
            // Mutation effects do not carry the previous direction. Invalidate
            // both sides of :dir() dependencies by supplying the opposite state.
            let old_state = self
                .retained_current_element_state(host, element)
                .map(synthetic_opposite_directionality_state);
            if let Some(old_state) = old_state {
                self.queue_state_snapshot(
                    world,
                    host,
                    PendingStyleInvalidationCause::StateChange {
                        element,
                        state: direction_bits,
                        old_state: Some(old_state),
                    },
                );
            }
        }

        roots.extend(effects.iter().filter_map(|effect| {
            let StyleMutationEffect::Attribute { element, name, .. } = effect else {
                return None;
            };
            let invalidates_subtree = world
                .document_state
                .try_with_retained_style_system(|retained| {
                    let mut names = SmallVec::<[LocalName; 4]>::new();
                    for candidate in [
                        Some(name.as_str()),
                        name.rsplit_once(':').map(|(_, local)| local),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        names.push(LocalName::from(candidate));
                        if candidate.bytes().any(|byte| byte.is_ascii_uppercase()) {
                            names.push(LocalName::from(candidate.to_ascii_lowercase().as_str()));
                        }
                    }
                    let references_attribute = |data: &style::stylist::CascadeData| {
                        names.iter().any(|name| {
                            data.might_have_attribute_dependency_in_container(name)
                                != ContainerAttributeDependencyKind::None
                        })
                    };
                    retained
                        .stylist
                        .iter_origins()
                        .any(|(data, _)| references_attribute(data))
                        || retained
                            .shadow_cascade_data
                            .iter()
                            .any(|(_, data)| references_attribute(data))
                })
                .unwrap_or(false);
            invalidates_subtree.then_some(*element)
        }));
        if !roots.is_empty() {
            self.invalidation_cleanup_for_world(world)
                .invalidate_subtrees(host, roots);
        }
    }

    pub(super) fn retained_style_references_attribute(
        &self,
        world: &DocumentStyleWorld,
        host: &DomHost,
        element: DomHandle,
        name: &str,
    ) -> bool {
        self.dom_adapter
            .element_styles_reference_attribute(host, element, name)
            || world
                .pseudo_style_cache
                .references_attribute(host, element, name)
    }

    pub(super) fn invalidate_detached_style_subtrees(
        &self,
        host: &DomHost,
        roots: impl IntoIterator<Item = DomHandle>,
    ) {
        let mut roots_by_document = HashMap::<DomHandle, Vec<DomHandle>>::new();
        for root in roots {
            let Some(document) = owner_document_for_handle(host, root) else {
                continue;
            };
            roots_by_document.entry(document).or_default().push(root);
        }
        for (document, roots) in roots_by_document {
            let world = self.world_for_document(document);
            self.invalidation_cleanup_for_world(&world)
                .invalidate_detached_subtrees(host, roots);
        }
    }

    pub(crate) fn invalidate_focus_state_changes(
        &mut self,
        host: &DomHost,
        changes: &[DomFocusStateChange],
    ) {
        for &DomFocusStateChange {
            element,
            was_focused,
            was_focus_visible,
            was_focus_within,
        } in changes
        {
            let Some(document) = owner_document_for_handle(host, element) else {
                continue;
            };
            let mut changed = StyloElementState::empty();
            let mut old_state = StyloElementState::empty();
            if let Some(focused) = was_focused {
                changed.insert(StyloElementState::FOCUS);
                old_state.set(StyloElementState::FOCUS, focused);
            }
            if let Some(visible) = was_focus_visible {
                changed.insert(StyloElementState::FOCUSRING);
                old_state.set(StyloElementState::FOCUSRING, visible);
            }
            if let Some(within) = was_focus_within {
                changed.insert(StyloElementState::FOCUS_WITHIN);
                old_state.set(StyloElementState::FOCUS_WITHIN, within);
            }
            let world = self.world_for_document(document);
            world.document_state.note_screen_state_change();
            world.document_state.note_style_input_change();
            if world_has_style_state(self, &world) {
                world
                    .pending_invalidations
                    .borrow_mut()
                    .record_state_bits(host, element, changed, old_state);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn invalidate_for_element_state_change_with_old_state(
        &mut self,
        host: &DomHost,
        element: DomHandle,
        state: StyloElementState,
        old_state: Option<StyloElementState>,
        _emulated_media: &EmulatedMediaOverrides,
    ) {
        self.invalidate_element_state_change(host, element, state, old_state);
    }

    pub(crate) fn invalidate_element_state_change(
        &mut self,
        host: &DomHost,
        element: DomHandle,
        state: StyloElementState,
        old_state: Option<StyloElementState>,
    ) {
        let Some(document) = owner_document_for_handle(host, element) else {
            return;
        };
        let world = self.world_for_document(document);
        if state.intersects(StyloElementState::HOVER | StyloElementState::ACTIVE)
            && host.is_connected(element)
        {
            world.document_state.note_screen_state_change();
        }
        if state.intersects(StyloElementState::LTR | StyloElementState::RTL)
            && html_auto_directionality_root(host, element) == Some(element)
            && old_state.is_none_or(|old| {
                let is_rtl = html_directionality(host, element) == CssDirection::Rtl;
                old.contains(StyloElementState::RTL) != is_rtl
            })
        {
            self.invalidation_cleanup_for_world(&world)
                .invalidate_subtrees(host, [element]);
        }
        // The snapshot matcher tests PAUSED positively for :playing.
        // Recheck these state changes with the native invalidation walk.
        let old_state = old_state.filter(|_| !state.contains(StyloElementState::PAUSED));
        self.queue_state_snapshot(
            &world,
            host,
            PendingStyleInvalidationCause::StateChange {
                element,
                state,
                old_state,
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn invalidate_for_custom_state_change(
        &mut self,
        host: &DomHost,
        element: DomHandle,
        state_names: Vec<String>,
        old_custom_states: Vec<String>,
        _emulated_media: &EmulatedMediaOverrides,
    ) {
        self.invalidate_custom_state_change(host, element, state_names, old_custom_states);
    }

    pub(crate) fn invalidate_custom_state_change(
        &mut self,
        host: &DomHost,
        element: DomHandle,
        state_names: Vec<String>,
        old_custom_states: Vec<String>,
    ) {
        let Some(document) = owner_document_for_handle(host, element) else {
            return;
        };
        if state_names.is_empty() {
            return;
        }
        let world = self.world_for_document(document);
        self.queue_state_snapshot(
            &world,
            host,
            PendingStyleInvalidationCause::CustomStateChange {
                element,
                old_custom_states,
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn invalidate_for_target_change(
        &mut self,
        host: &DomHost,
        previous: Option<DomHandle>,
        next: Option<DomHandle>,
        _emulated_media: &EmulatedMediaOverrides,
    ) {
        self.invalidate_target_change(host, previous, next);
    }

    pub(crate) fn invalidate_target_change(
        &mut self,
        host: &DomHost,
        previous: Option<DomHandle>,
        next: Option<DomHandle>,
    ) {
        let document_scopes = target_change_document_scopes(host, previous, next);
        for scope in document_scopes {
            let world = self.world_for_document(scope.document);
            self.queue_state_snapshot(
                &world,
                host,
                PendingStyleInvalidationCause::TargetChange {
                    previous: scope.previous,
                    next: scope.next,
                },
            );
        }
    }

    pub(crate) fn invalidate_inline_style_subtree(&mut self, host: &DomHost, root: DomHandle) {
        let Some(world) = self.active_owner_document_world(host, root) else {
            return;
        };
        // Attribute snapshots carry any selector dependencies. A retained
        // attr(style) value can also change when the inline declaration does.
        let hint = if self.retained_style_references_attribute(&world, host, root, "style") {
            RestyleHint::RESTYLE_SELF
        } else {
            RestyleHint::RESTYLE_STYLE_ATTRIBUTE
        };
        world.document_state.note_visual_input_change();
        self.invalidation_cleanup_for_world(&world)
            .invalidate_inline_style(host, root, hint);
    }

    pub(crate) fn invalidate_style_subtree(&mut self, host: &DomHost, root: DomHandle) {
        let Some(world) = self.owner_document_world(host, root) else {
            return;
        };
        world.document_state.note_visual_input_change();
        self.invalidation_cleanup_for_world(&world)
            .invalidate_subtrees_and_shadow_cascade_data(host, [root]);
    }

    fn queue_state_snapshot(
        &self,
        world: &DocumentStyleWorld,
        host: &DomHost,
        cause: PendingStyleInvalidationCause,
    ) {
        world.document_state.note_style_input_change();
        if !world_has_style_state(self, world) {
            return;
        }
        let mut pending = world.pending_invalidations.borrow_mut();
        if let PendingStyleInvalidationCause::StateChange {
            element,
            state,
            old_state,
        } = cause
            && state.contains(StyloElementState::CHECKED)
            && host.radio_group_key(element).is_some()
            && super::native_invalidation::has_state_dependency(
                world,
                StyloElementState::INDETERMINATE,
            )
        {
            // Changing checkedness alone preserves membership. All peers had
            // the same :indeterminate bit as the radio before the change.
            for peer in host.radio_group_members(element) {
                if peer == element {
                    continue;
                }
                if let Some(old) = old_state {
                    pending.record_state_bits(host, peer, StyloElementState::INDETERMINATE, old);
                } else {
                    pending.record_state_without_snapshot(
                        host,
                        peer,
                        StyloElementState::INDETERMINATE,
                    );
                }
            }
        }
        if let PendingStyleInvalidationCause::StateChange {
            element,
            state,
            old_state: None,
        } = cause
        {
            // Some host state changes report what could have changed without
            // the old bits. Invalidate their scope only if such selectors exist.
            if world
                .document_state
                .try_with_retained_style_system(|retained| {
                    host.has_shadow_roots()
                        || retained
                            .stylist
                            .iter_origins()
                            .any(|(data, _)| data.has_state_dependency(state))
                })
                != Some(false)
            {
                pending.record_state_without_snapshot(host, element, state);
            }
            return;
        }
        let mut snapshots = moli_selector::StyleMutationSnapshots::default();
        snapshot_state_change(host, &self.dom_adapter, &mut snapshots, cause);
        pending.extend_snapshots(host, snapshots);
    }

    #[cfg(test)]
    pub(super) fn invalidate_style_subtrees(
        &self,
        host: &DomHost,
        roots: impl IntoIterator<Item = DomHandle>,
    ) -> bool {
        let mut roots_by_document = HashMap::<DomHandle, Vec<DomHandle>>::new();
        for root in roots {
            let Some(document) = host.owner_document_handle(root) else {
                continue;
            };
            roots_by_document.entry(document).or_default().push(root);
        }
        let mut cleared = false;
        for (document, roots) in roots_by_document {
            let world = self.world_for_document(document);
            cleared |= self
                .invalidation_cleanup_for_world(&world)
                .invalidate_subtrees(host, roots);
        }
        cleared
    }
}

fn world_has_style_state(engine: &MoliStyleEngine, world: &DocumentStyleWorld) -> bool {
    world
        .document_state
        .try_with_retained_style_system(|_| ())
        .is_some()
        || engine
            .dom_adapter
            .has_element_styles_for_document(world.document)
        || !world.pseudo_style_cache.is_empty()
}

/// Pure child-list batches can wait for the final tree. Other effects can need
/// to retire detached style data or resolve attribute dependencies immediately.
fn should_defer_structural_cleanup(effects: &[StyleMutationEffect]) -> bool {
    effects
        .iter()
        .any(|effect| matches!(effect, StyleMutationEffect::ChildList { .. }))
        && effects.iter().all(|effect| {
            matches!(
                effect,
                StyleMutationEffect::ChildList { .. }
                    | StyleMutationEffect::ConnectedSubtrees { .. }
                    | StyleMutationEffect::DisconnectedSubtrees { .. }
                    | StyleMutationEffect::SlotAssignment { .. }
            )
        })
}

#[inline]
fn style_mutation_effects_by_owner_document<'a>(
    host: &DomHost,
    effects: &'a [StyleMutationEffect],
) -> StyleMutationGroups<'a> {
    // A single-node effect already belongs to one document. Subtree effects
    // have no single owner here and continue through the batch grouping path.
    if let [effect] = effects
        && let Some(document) = owner_document_for_mutation_effect(host, effect)
    {
        // Borrowing also avoids the inner effect buffer and effect clones;
        // the outer SmallVec only avoids the document-group allocation.
        // A/B on fixed local WeChat HTML (2026-10-06, release, JS/CSS/subframes
        // disabled, 200 balanced randomized pairs, identical outer SmallVec):
        // owned Vec -> borrowed: 161.87 -> 156.24 ms; owned inner SmallVec ->
        // borrowed: 159.61 -> 157.12 ms. Paired-saving 95% bootstrap CIs were
        // [3.15, 6.58] and [0.19, 3.14] ms, respectively, for this workload.
        return SmallVec::from_buf([(document, Cow::Borrowed(effects))]);
    }
    group_batched_style_mutation_effects_by_owner_document(host, effects)
}

fn group_batched_style_mutation_effects_by_owner_document<'a>(
    host: &DomHost,
    effects: &'a [StyleMutationEffect],
) -> StyleMutationGroups<'a> {
    let mut groups = SmallVec::new();
    for effect in effects {
        match effect {
            StyleMutationEffect::ConnectedSubtrees { roots } => {
                push_subtree_effects_by_owner_document(host, &mut groups, roots, |roots| {
                    StyleMutationEffect::ConnectedSubtrees { roots }
                });
                continue;
            }
            StyleMutationEffect::DisconnectedSubtrees { roots } => {
                push_subtree_effects_by_owner_document(host, &mut groups, roots, |roots| {
                    StyleMutationEffect::DisconnectedSubtrees { roots }
                });
                continue;
            }
            _ => {}
        }
        let Some(document) = owner_document_for_mutation_effect(host, effect) else {
            continue;
        };
        push_document_effect(&mut groups, document, effect.clone());
    }
    groups
}

fn push_subtree_effects_by_owner_document(
    host: &DomHost,
    groups: &mut StyleMutationGroups<'_>,
    roots: &Arc<[DomHandle]>,
    make_effect: impl Fn(Arc<[DomHandle]>) -> StyleMutationEffect,
) {
    let Some((&first_root, remaining_roots)) = roots.split_first() else {
        return;
    };
    if let Some(document) = owner_document_for_handle(host, first_root)
        && remaining_roots
            .iter()
            .all(|root| owner_document_for_handle(host, *root) == Some(document))
    {
        push_document_effect(groups, document, make_effect(Arc::clone(roots)));
        return;
    }

    let mut document_roots = Vec::<(DomHandle, Vec<DomHandle>)>::new();
    for &root in roots.iter() {
        let Some(document) = owner_document_for_handle(host, root) else {
            continue;
        };
        if let Some((_, roots)) = document_roots
            .iter_mut()
            .find(|(candidate, _)| *candidate == document)
        {
            roots.push(root);
        } else {
            document_roots.push((document, vec![root]));
        }
    }
    for (document, roots) in document_roots {
        push_document_effect(groups, document, make_effect(roots.into()));
    }
}

fn push_document_effect(
    groups: &mut StyleMutationGroups<'_>,
    document: DomHandle,
    effect: StyleMutationEffect,
) {
    if let Some((_, group_effects)) = groups
        .iter_mut()
        .find(|(group_document, _)| *group_document == document)
    {
        group_effects.to_mut().push(effect);
    } else {
        groups.push((document, Cow::Owned(vec![effect])));
    }
}

fn owner_document_for_mutation_effect(
    host: &DomHost,
    effect: &StyleMutationEffect,
) -> Option<DomHandle> {
    match effect {
        StyleMutationEffect::Attribute { element, .. } => owner_document_for_handle(host, *element),
        StyleMutationEffect::CharacterData { node } => owner_document_for_handle(host, *node),
        StyleMutationEffect::SlotAssignment { slot, .. } => owner_document_for_handle(host, *slot),
        StyleMutationEffect::ChildList { parent, .. } => owner_document_for_handle(host, *parent),
        StyleMutationEffect::ConnectedSubtrees { .. }
        | StyleMutationEffect::DisconnectedSubtrees { .. } => None,
    }
}

fn html_auto_directionality_roots_for_mutations(
    host: &DomHost,
    effects: &[StyleMutationEffect],
) -> IndexSet<DomHandle> {
    let mut roots = IndexSet::new();
    let mut record_root = |start| {
        if let Some(root) = html_auto_directionality_root(host, start) {
            roots.insert(root);
        }
    };
    for effect in effects {
        match effect {
            StyleMutationEffect::ChildList { parent, .. } => record_root(*parent),
            StyleMutationEffect::CharacterData { node } => {
                if let Some(parent) = host
                    .node(*node)
                    .filter(|node| node.is_text())
                    .and_then(|node| node.parent_node())
                {
                    record_root(parent);
                }
            }
            StyleMutationEffect::SlotAssignment { slot, .. } => record_root(*slot),
            StyleMutationEffect::Attribute {
                element,
                namespace: None,
                name,
                ..
            } if name == "dir" => {
                record_root(*element);
                if let Some(parent) = host.parent_node(*element) {
                    record_root(parent);
                }
            }
            StyleMutationEffect::Attribute { .. }
            | StyleMutationEffect::ConnectedSubtrees { .. }
            | StyleMutationEffect::DisconnectedSubtrees { .. } => {}
        }
    }
    roots
}

fn synthetic_opposite_directionality_state(mut state: StyloElementState) -> StyloElementState {
    let opposite = if state.contains(StyloElementState::RTL) {
        StyloElementState::LTR
    } else {
        StyloElementState::RTL
    };
    state.remove(StyloElementState::LTR | StyloElementState::RTL);
    state.insert(opposite);
    state
}

fn owner_document_for_handle(host: &DomHost, handle: DomHandle) -> Option<DomHandle> {
    host.owner_document_handle(handle)
}

struct TargetChangeDocumentScope {
    document: DomHandle,
    previous: Option<DomHandle>,
    next: Option<DomHandle>,
}

fn target_change_document_scopes(
    host: &DomHost,
    previous: Option<DomHandle>,
    next: Option<DomHandle>,
) -> Vec<TargetChangeDocumentScope> {
    let mut scopes = Vec::new();
    if let Some(previous) = previous {
        let Some(document) = owner_document_for_handle(host, previous) else {
            return scopes;
        };
        let scope = target_change_scope_for_document(&mut scopes, document);
        scope.previous = Some(previous);
    }
    if let Some(next) = next {
        let Some(document) = owner_document_for_handle(host, next) else {
            return scopes;
        };
        let scope = target_change_scope_for_document(&mut scopes, document);
        scope.next = Some(next);
    }
    scopes
}

fn target_change_scope_for_document(
    scopes: &mut Vec<TargetChangeDocumentScope>,
    document: DomHandle,
) -> &mut TargetChangeDocumentScope {
    if let Some(index) = scopes.iter().position(|scope| scope.document == document) {
        return &mut scopes[index];
    }
    scopes.push(TargetChangeDocumentScope {
        document,
        previous: None,
        next: None,
    });
    scopes
        .last_mut()
        .expect("scope was just pushed and must be present")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::native::NativeDom;

    #[test]
    fn batched_subtrees_are_split_by_owner_document() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/").expect("valid test url"),
        ));
        let document = host.document_handle();
        let detached_document = host.create_detached_html_document();
        let active_root = host.create_element("main");
        let detached_root = host.create_element("aside");
        assert!(host.append_child(document, active_root));
        assert!(host.append_child(detached_document, detached_root));
        let effects = [StyleMutationEffect::ConnectedSubtrees {
            roots: vec![active_root, detached_root].into(),
        }];

        let groups = style_mutation_effects_by_owner_document(&host, &effects);
        assert_eq!(groups.len(), 2);
        for (expected_document, expected_root) in
            [(document, active_root), (detached_document, detached_root)]
        {
            let (_, effects) = groups
                .iter()
                .find(|(candidate, _)| *candidate == expected_document)
                .expect("each owner document should have a mutation group");
            assert!(matches!(
                effects.as_ref(),
                [StyleMutationEffect::ConnectedSubtrees { roots }]
                    if roots.as_ref() == [expected_root]
            ));
        }
    }
}
