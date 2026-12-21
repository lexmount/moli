use indexmap::IndexMap;

use super::super::FocusTarget;
use super::{DomHandle, DomHost, DomMutationEffects, MutationScope};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum ElementFocus {
    #[default]
    None,
    Focused {
        target: FocusTarget,
        focus_visible: Option<bool>,
    },
    Blurring(DomHandle),
    PendingBlur(DomHandle),
}

impl ElementFocus {
    pub(super) fn anchor(self) -> Option<DomHandle> {
        match self {
            Self::None => None,
            Self::Focused { target, .. } => Some(target.anchor()),
            Self::Blurring(handle) | Self::PendingBlur(handle) => Some(handle),
        }
    }
}

/// Previous values of the focus selector states that changed on an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomFocusStateChange {
    pub element: DomHandle,
    pub was_focused: Option<bool>,
    pub was_focus_visible: Option<bool>,
    pub was_focus_within: Option<bool>,
}

#[derive(Default, PartialEq, Eq)]
pub(super) struct FocusSnapshot {
    focused: Vec<DomHandle>,
    visible: Option<DomHandle>,
    within: Vec<DomHandle>,
}

fn append_focus_visible_changes(
    changes: &mut Vec<DomFocusStateChange>,
    before: Option<DomHandle>,
    after: Option<DomHandle>,
) {
    if before == after {
        return;
    }
    for (element, previous) in before
        .into_iter()
        .map(|element| (element, true))
        .chain(after.into_iter().map(|element| (element, false)))
    {
        if let Some(change) = changes.iter_mut().find(|change| change.element == element) {
            change.was_focus_visible = Some(previous);
        } else {
            changes.push(DomFocusStateChange {
                element,
                was_focused: None,
                was_focus_visible: Some(previous),
                was_focus_within: None,
            });
        }
    }
}

impl DomHost {
    /// The last focused handle can remain available until a pending blur is dispatched.
    pub fn active_element_raw(&self) -> Option<DomHandle> {
        match self.element_focus.get() {
            ElementFocus::Focused { target, .. } => Some(target.anchor()),
            ElementFocus::PendingBlur(handle) => Some(handle),
            ElementFocus::None | ElementFocus::Blurring(_) => None,
        }
    }

    pub fn active_element_handle(&self) -> Option<DomHandle> {
        self.active_focus_target().map(FocusTarget::anchor)
    }

    pub fn active_focus_target(&self) -> Option<FocusTarget> {
        let ElementFocus::Focused { target, .. } = self.element_focus.get() else {
            return None;
        };
        let handle = target.anchor();
        (self.element(handle).is_some() && self.is_connected(handle)).then_some(target)
    }

    pub fn default_summary_is_focused(&self, details: DomHandle) -> bool {
        self.active_focus_target() == Some(FocusTarget::DetailsSummary(details))
            && self.dom().has_default_summary(details)
    }

    pub fn set_active_element_handle(&self, handle: Option<DomHandle>) {
        self.set_focus(
            handle.map_or(ElementFocus::None, |handle| ElementFocus::Focused {
                target: FocusTarget::Element(handle),
                focus_visible: None,
            }),
        );
    }

    pub fn element_matches_focus_visible(&self, handle: DomHandle) -> bool {
        let ElementFocus::Focused {
            target: FocusTarget::Element(_),
            focus_visible,
        } = self.element_focus.get()
        else {
            return false;
        };
        self.active_element_handle() == Some(handle)
            && focus_visible
                .unwrap_or_else(|| !self.pointer_focus.get() || self.accepts_keyboard_input(handle))
    }

    fn accepts_keyboard_input(&self, handle: DomHandle) -> bool {
        let dom = self.dom();
        dom.element(handle).is_some_and(|element| {
            element.is_html_textarea()
                || (element.is_html_input() && element.input_type().supports_readonly())
                || dom.is_content_editable(handle)
        })
    }

    // Scripted focus inherits the last input method, even across blur. A
    // pointer-focused editor still shows its own indicator.
    pub fn set_pointer_focus(&self, pointer: bool) -> Vec<DomFocusStateChange> {
        // A new input action restores the heuristic even if the input method
        // did not change, e.g. typing after focus({focusVisible: false}).
        let explicit = matches!(
            self.element_focus.get(),
            ElementFocus::Focused {
                focus_visible: Some(_),
                ..
            }
        );
        if self.pointer_focus.get() == pointer && !explicit {
            return Vec::new();
        }
        let target = self.active_focus_target();
        let active = target.map(FocusTarget::anchor);
        let before = active.filter(|&handle| self.element_matches_focus_visible(handle));
        self.pointer_focus.set(pointer);
        if explicit && let Some(target) = target {
            self.element_focus.set(ElementFocus::Focused {
                target,
                focus_visible: None,
            });
        }
        let after = active.filter(|&handle| self.element_matches_focus_visible(handle));
        let mut changes = Vec::new();
        if before != after {
            self.record_mutation(MutationScope::QueryState, []);
            append_focus_visible_changes(&mut changes, before, after);
        }
        changes
    }

    pub fn focus_element(&self, handle: DomHandle) -> Vec<DomFocusStateChange> {
        self.focus_element_with_visibility(handle, None)
    }

    pub fn focus_element_with_visibility(
        &self,
        handle: DomHandle,
        focus_visible: Option<bool>,
    ) -> Vec<DomFocusStateChange> {
        self.focus_target(FocusTarget::Element(handle), focus_visible)
    }

    pub fn focus_target(
        &self,
        target: FocusTarget,
        focus_visible: Option<bool>,
    ) -> Vec<DomFocusStateChange> {
        let before = self.focus_snapshot();
        self.set_focus(ElementFocus::Focused {
            target,
            focus_visible,
        });
        self.focus_changes_since(before)
    }

    /// Keep the common path matching :focus-within during the blur callbacks.
    pub fn blur_element(&self, next: Option<DomHandle>) -> Vec<DomFocusStateChange> {
        let before = self.focus_snapshot();
        let next_path: Vec<_> = self.focus_within_ancestors(next).collect();
        let common = before
            .within
            .iter()
            .rev()
            .zip(next_path.iter().rev())
            .take_while(|(old, new)| old == new)
            .last()
            .map(|(&handle, _)| handle);
        self.set_focus(common.map_or(ElementFocus::None, ElementFocus::Blurring));
        self.focus_changes_since(before)
    }

    fn set_focus(&self, focus: ElementFocus) {
        let previous = self.element_focus.replace(focus);
        if previous != focus {
            // Focus changes selector state. Style damage determines whether
            // the affected boxes need new geometry.
            self.record_mutation(MutationScope::QueryState, []);
        }
    }

    fn focus_targets(&self) -> impl Iterator<Item = DomHandle> {
        let target = self.active_focus_target();
        std::iter::successors(target.map(FocusTarget::anchor), |&handle| {
            self.containing_shadow_root(handle)
                .and_then(|root| self.shadow_root_host(root))
        })
        // The default summary is inside the UA shadow tree. Its anchor
        // participates in :focus-within but does not itself match :focus.
        .skip(usize::from(matches!(
            target,
            Some(FocusTarget::DetailsSummary(_))
        )))
    }

    pub fn element_matches_focus(&self, handle: DomHandle) -> bool {
        self.focus_targets().any(|target| target == handle)
    }

    pub fn element_matches_focus_within(&self, handle: DomHandle) -> bool {
        self.focus_within_ancestors(self.focus_within_root())
            .any(|ancestor| ancestor == handle)
    }

    fn focus_within_root(&self) -> Option<DomHandle> {
        let focus = self.element_focus.get();
        match focus {
            ElementFocus::Focused { .. } | ElementFocus::Blurring(_) => {
                focus.anchor().filter(|&handle| self.is_connected(handle))
            }
            ElementFocus::None | ElementFocus::PendingBlur(_) => None,
        }
    }

    fn focus_snapshot(&self) -> FocusSnapshot {
        FocusSnapshot {
            focused: self.focus_targets().collect(),
            visible: self
                .active_element_handle()
                .filter(|&handle| self.element_matches_focus_visible(handle)),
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
        let may_change_indicator = self.pointer_focus.get()
            && self.active_element_handle().is_some_and(|active| {
                (name.eq_ignore_ascii_case("type") && active == handle)
                    || (name.eq_ignore_ascii_case("contenteditable")
                        && self.dom().contains(handle, active))
            });
        (may_reassign_slots || may_leave_top_layer || may_change_indicator)
            .then(|| self.focus_snapshot())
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
        preserve_blurring_focus: bool,
        effects: &mut DomMutationEffects,
    ) {
        let Some(before) = before else { return };
        if !preserve_state {
            match self.element_focus.get() {
                ElementFocus::Focused { target, .. }
                    if !before.within.is_empty() && !self.is_connected(target.anchor()) =>
                {
                    self.set_focus(ElementFocus::PendingBlur(target.anchor()))
                }
                ElementFocus::Blurring(handle)
                    if !preserve_blurring_focus
                        && !before.within.is_empty()
                        && !self.is_connected(handle) =>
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
        let previous_visible = before.visible;
        let next_visible = after.visible;
        let mut states = IndexMap::<DomHandle, [(bool, bool); 2]>::new();
        for (index, snapshot) in [before, after].into_iter().enumerate() {
            for handle in snapshot.focused {
                states.entry(handle).or_default()[index].0 = true;
            }
            for handle in snapshot.within {
                states.entry(handle).or_default()[index].1 = true;
            }
        }
        let mut changes = states
            .into_iter()
            .filter_map(
                |(element, [(was_focused, was_within), (focused, within)])| {
                    (was_focused != focused || was_within != within).then_some(
                        DomFocusStateChange {
                            element,
                            was_focused: (was_focused != focused).then_some(was_focused),
                            was_focus_visible: None,
                            was_focus_within: (was_within != within).then_some(was_within),
                        },
                    )
                },
            )
            .collect();
        append_focus_visible_changes(&mut changes, previous_visible, next_visible);
        changes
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
                was_focus_visible: Some(true),
                was_focus_within: Some(true),
            }]
        );
        assert!(host.element_matches_focus_within(container));
        assert_eq!(
            host.focus_element(second),
            [DomFocusStateChange {
                element: second,
                was_focused: Some(false),
                was_focus_visible: Some(false),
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
