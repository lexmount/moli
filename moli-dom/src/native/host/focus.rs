use indexmap::IndexMap;
use smallvec::SmallVec;

use super::{DomHandle, DomHost, DomMutationEffects, MutationScope};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum ElementFocus {
    #[default]
    None,
    Focused(DomHandle),
    Blurring(DomHandle),
    PendingBlur(DomHandle),
}

impl ElementFocus {
    fn anchor(self) -> Option<DomHandle> {
        match self {
            Self::None => None,
            Self::Focused(handle) | Self::Blurring(handle) | Self::PendingBlur(handle) => {
                Some(handle)
            }
        }
    }
}

/// Previous values of the focus selector states that changed on an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomFocusStateChange {
    pub element: DomHandle,
    pub was_focused: Option<bool>,
    pub was_focus_within: Option<bool>,
}

type FocusPath = SmallVec<[DomHandle; 8]>;

#[derive(Default, PartialEq, Eq)]
pub(super) struct FocusSnapshot {
    focused: FocusPath,
    within: FocusPath,
}

fn shared_suffix_len(previous: &[DomHandle], next: &[DomHandle]) -> usize {
    previous
        .iter()
        .rev()
        .zip(next.iter().rev())
        .take_while(|(old, new)| old == new)
        .count()
}

fn append_focus_branch_changes(
    changes: &mut Vec<DomFocusStateChange>,
    focused: &[DomHandle],
    within: &[DomHandle],
    previous: bool,
) {
    // Shadow hosts usually occur in the same order in both paths. A path
    // can end at a slot or top-layer boundary before reaching all hosts.
    let mut focused = focused.iter().copied().peekable();
    for &element in within {
        changes.push(DomFocusStateChange {
            element,
            was_focused: focused.next_if_eq(&element).map(|_| previous),
            was_focus_within: Some(previous),
        });
    }
    changes.extend(focused.map(|element| DomFocusStateChange {
        element,
        was_focused: Some(previous),
        was_focus_within: None,
    }));
}

impl DomHost {
    /// The last focused handle can remain available until a pending blur is dispatched.
    pub fn active_element_raw(&self) -> Option<DomHandle> {
        match self.element_focus.get() {
            ElementFocus::Focused(handle) | ElementFocus::PendingBlur(handle) => Some(handle),
            ElementFocus::None | ElementFocus::Blurring(_) => None,
        }
    }

    pub fn active_element_handle(&self) -> Option<DomHandle> {
        let ElementFocus::Focused(handle) = self.element_focus.get() else {
            return None;
        };
        (self.element(handle).is_some() && self.is_connected(handle)).then_some(handle)
    }

    pub fn set_active_element_handle(&self, handle: Option<DomHandle>) {
        self.set_focus(handle.map_or(ElementFocus::None, ElementFocus::Focused));
    }

    pub fn focus_element(&self, handle: DomHandle) -> Vec<DomFocusStateChange> {
        let before = self.focus_snapshot();
        self.set_active_element_handle(Some(handle));
        let after = self.focus_snapshot();
        let shared_focused = shared_suffix_len(&before.focused, &after.focused);
        let shared_within = shared_suffix_len(&before.within, &after.within);
        let mut changes = Vec::new();
        for (snapshot, previous) in [(before, true), (after, false)] {
            append_focus_branch_changes(
                &mut changes,
                &snapshot.focused[..snapshot.focused.len() - shared_focused],
                &snapshot.within[..snapshot.within.len() - shared_within],
                previous,
            );
        }
        changes
    }

    /// Keep the common path matching :focus-within during the blur callbacks.
    pub fn blur_element(&self, next: Option<DomHandle>) -> Vec<DomFocusStateChange> {
        let before = self.focus_snapshot();
        let next_path: FocusPath = self.focus_within_ancestors(next).collect();
        let changed_within = before.within.len() - shared_suffix_len(&before.within, &next_path);
        let common = before.within.get(changed_within).copied();
        self.set_focus(common.map_or(ElementFocus::None, ElementFocus::Blurring));
        let mut changes = Vec::new();
        append_focus_branch_changes(
            &mut changes,
            &before.focused,
            &before.within[..changed_within],
            true,
        );
        changes
    }

    fn set_focus(&self, focus: ElementFocus) {
        let previous = self.element_focus.replace(focus);
        if previous != focus {
            self.record_mutation(
                MutationScope::QueryState,
                [previous.anchor(), focus.anchor()].into_iter().flatten(),
            );
        }
    }

    fn focus_targets(&self) -> impl Iterator<Item = DomHandle> {
        std::iter::successors(self.active_element_handle(), |&handle| {
            self.containing_shadow_root(handle)
                .and_then(|root| self.shadow_root_host(root))
        })
    }

    pub fn element_matches_focus(&self, handle: DomHandle) -> bool {
        self.focus_targets().any(|target| target == handle)
    }

    pub fn element_matches_focus_within(&self, handle: DomHandle) -> bool {
        self.focus_within_ancestors(self.focus_within_root())
            .any(|ancestor| ancestor == handle)
    }

    fn focus_within_root(&self) -> Option<DomHandle> {
        match self.element_focus.get() {
            ElementFocus::Focused(handle) | ElementFocus::Blurring(handle) => {
                self.is_connected(handle).then_some(handle)
            }
            ElementFocus::None | ElementFocus::PendingBlur(_) => None,
        }
    }

    fn focus_snapshot(&self) -> FocusSnapshot {
        FocusSnapshot {
            focused: self.focus_targets().collect(),
            within: self
                .focus_within_ancestors(self.focus_within_root())
                .collect(),
        }
    }

    pub(super) fn focus_before_tree_change(
        &self,
        parent: DomHandle,
        roots: &[DomHandle],
    ) -> Option<FocusSnapshot> {
        let anchor = self.element_focus.get().anchor()?;
        let document = self.owner_document_handle(anchor);
        let mut parents =
            std::iter::once(parent).chain(roots.iter().filter_map(|&root| self.parent_node(root)));
        let may_reassign_slots = parents.any(|parent| {
            self.is_connected(parent)
                && self.owner_document_handle(parent) == document
                && (self.shadow_root_handle(parent).is_some()
                    || self.containing_shadow_root(parent).is_some())
        });
        if may_reassign_slots {
            return Some(self.focus_snapshot());
        }
        if self.is_connected(anchor) && !roots.iter().any(|&root| self.is_connected(root)) {
            return None;
        }
        let ancestors = std::iter::successors(Some(anchor), |&node| {
            self.parent_node(node)
                .or_else(|| self.shadow_root_host(node))
        });
        self.focus_within_ancestors(self.focus_within_root())
            .chain(ancestors)
            .any(|ancestor| roots.contains(&ancestor))
            .then(|| self.focus_snapshot())
    }

    pub(super) fn focus_before_attribute_change(
        &self,
        handle: DomHandle,
        namespace: Option<&str>,
        name: &str,
    ) -> Option<FocusSnapshot> {
        self.element_focus.get().anchor()?;
        if namespace.is_some_and(|namespace| !namespace.is_empty()) {
            return None;
        }
        let may_reassign_slots = (name.eq_ignore_ascii_case("slot")
            && self
                .parent_node(handle)
                .and_then(|parent| self.shadow_root_handle(parent))
                .is_some())
            || (name.eq_ignore_ascii_case("name")
                && self.is_html_element_named(handle, "slot")
                && self.containing_shadow_root(handle).is_some());
        let may_leave_top_layer = (name.eq_ignore_ascii_case("open")
            || name.eq_ignore_ascii_case("popover"))
            && self.is_in_top_layer(handle);
        (may_reassign_slots || may_leave_top_layer).then(|| self.focus_snapshot())
    }

    pub(super) fn focus_before_top_layer_change(&self, handle: DomHandle) -> Option<FocusSnapshot> {
        self.element_matches_focus_within(handle)
            .then(|| self.focus_snapshot())
    }

    pub(super) fn focus_before_slot_assignment(&self) -> Option<FocusSnapshot> {
        self.element_focus
            .get()
            .anchor()
            .map(|_| self.focus_snapshot())
    }

    pub(super) fn finish_focus_tree_change(
        &self,
        before: Option<FocusSnapshot>,
        preserve_state: bool,
        effects: &mut DomMutationEffects,
    ) {
        let Some(before) = before else { return };
        if !preserve_state {
            match self.element_focus.get() {
                ElementFocus::Focused(handle)
                    if !before.focused.is_empty() && !self.is_connected(handle) =>
                {
                    self.set_focus(ElementFocus::PendingBlur(handle))
                }
                ElementFocus::Blurring(handle)
                    if !before.within.is_empty() && !self.is_connected(handle) =>
                {
                    self.set_focus(ElementFocus::None)
                }
                _ => {}
            }
        }
        self.finish_focus_mutation(Some(before), effects);
    }

    pub(super) fn finish_focus_mutation(
        &self,
        before: Option<FocusSnapshot>,
        effects: &mut DomMutationEffects,
    ) {
        if let Some(before) = before {
            effects.extend_focus_state_changes(self.focus_changes_since(before));
        }
    }

    fn focus_changes_since(&self, before: FocusSnapshot) -> Vec<DomFocusStateChange> {
        let after = self.focus_snapshot();
        if before == after {
            return Vec::new();
        }
        // After a tree mutation a common node can also move along the path.
        let mut states = IndexMap::<DomHandle, [(bool, bool); 2]>::new();
        for (index, snapshot) in [before, after].into_iter().enumerate() {
            for handle in snapshot.focused {
                states.entry(handle).or_default()[index].0 = true;
            }
            for handle in snapshot.within {
                states.entry(handle).or_default()[index].1 = true;
            }
        }
        states
            .into_iter()
            .filter_map(
                |(element, [(was_focused, was_within), (focused, within)])| {
                    (was_focused != focused || was_within != within).then_some(
                        DomFocusStateChange {
                            element,
                            was_focused: (was_focused != focused).then_some(was_focused),
                            was_focus_within: (was_within != within).then_some(was_within),
                        },
                    )
                },
            )
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::NativeDom;

    #[test]
    fn unchanged_focus_ancestors_and_removed_active_handles() {
        let url = url::Url::parse("https://focus.test/").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(url));
        let document = host.document_handle();
        let container = host.create_element("div");
        let first = host.create_element("input");
        let second = host.create_element("input");
        assert!(host.append_child(document, container));
        assert!(host.append_child(container, first));
        assert!(host.append_child(container, second));

        host.focus_element(first);
        assert_eq!(
            host.blur_element(Some(second)),
            [DomFocusStateChange {
                element: first,
                was_focused: Some(true),
                was_focus_within: Some(true),
            }]
        );
        assert!(host.element_matches_focus_within(container));
        assert_eq!(
            host.focus_element(second),
            [DomFocusStateChange {
                element: second,
                was_focused: Some(false),
                was_focus_within: Some(false),
            }]
        );

        let effects = host.remove_child_effects(document, container);
        assert_eq!(effects.style().focus_state_changes().len(), 2);
        assert_eq!(host.active_element_raw(), Some(second));
        assert!(host.append_child(document, container));
        assert_eq!(host.active_element_handle(), None);
        assert!(!host.element_matches_focus_within(container));
    }
}
