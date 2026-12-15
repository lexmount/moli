use super::*;
use crate::dom::native::{DomHost, DomMutationEffects};

#[derive(Default)]
pub(super) struct MouseInputState {
    presses: std::collections::BTreeMap<i32, DomHandle>,
    element_under_mouse: Option<DomHandle>,
    #[cfg(feature = "molio")]
    compat_press_owners: [Option<WindowDocumentTaskTarget>; 5],
}

pub(crate) enum MouseReleaseFollowUp {
    ActivateViaClick(DomHandle),
    DispatchEvent {
        name: &'static str,
        target: DomHandle,
    },
}

impl PageScriptHost {
    pub(crate) fn mouse_press_handle(&self) -> Option<DomHandle> {
        self.mouse_input.presses.values().next().copied()
    }

    pub(crate) fn mouse_press_button(&self) -> Option<i32> {
        let presses = &self.mouse_input.presses;
        (presses.len() == 1).then(|| *presses.first_key_value().unwrap().0)
    }

    pub(crate) fn begin_mouse_press(&mut self, handle: DomHandle, button: i32) {
        self.mouse_input.presses.insert(button, handle);
    }

    pub(crate) fn clear_mouse_button_press(&mut self, button: i32) {
        self.mouse_input.presses.remove(&button);
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn retain_mouse_presses(&mut self, held: impl Fn(i32) -> bool) {
        self.mouse_input.presses.retain(|button, _| held(*button));
    }

    pub(crate) fn clear_mouse_presses(&mut self) {
        self.mouse_input.presses.clear();
    }

    pub(crate) fn clear_mouse_input_state(&mut self) {
        self.mouse_input = MouseInputState::default();
    }

    #[cfg(feature = "molio")]
    pub(crate) fn set_compat_mouse_press_owner(
        &mut self,
        button: i32,
        owner: Option<WindowDocumentTaskTarget>,
    ) {
        if let Some(slot) = usize::try_from(button)
            .ok()
            .and_then(|index| self.mouse_input.compat_press_owners.get_mut(index))
        {
            *slot = owner;
        }
    }

    #[cfg(feature = "molio")]
    pub(crate) fn take_compat_mouse_press_owners(
        &mut self,
    ) -> [Option<WindowDocumentTaskTarget>; 5] {
        std::mem::take(&mut self.mouse_input.compat_press_owners)
    }

    pub(crate) fn set_mouse_event_target(&mut self, target: Option<DomHandle>) {
        self.mouse_input.element_under_mouse = target;
    }

    pub(crate) fn mouse_event_target(&self) -> Option<DomHandle> {
        self.mouse_input.element_under_mouse
    }

    pub(crate) fn note_mouse_input_target_removals(
        &mut self,
        dom: &DomHost,
        effects: &DomMutationEffects,
    ) {
        if self.mouse_input.presses.is_empty() && self.mouse_input.element_under_mouse.is_none() {
            return;
        }
        // These facts include removals followed by reinsertion, independently
        // of MutationObserver registration. Unlike click targeting, removal
        // uses shadow-including DOM ancestry: removing a slot does not remove
        // its assigned light children. A moved press is itself a removed root.
        for mutation in effects.style().child_list_mutations() {
            for &root in mutation.removed_nodes() {
                self.mouse_input
                    .presses
                    .retain(|_, target| !in_shadow_including_subtree(dom, root, *target));
                if self
                    .mouse_input
                    .element_under_mouse
                    .is_some_and(|target| in_shadow_including_subtree(dom, root, target))
                {
                    // Like Blink's HandleRemoveSubtree, retarget immediately
                    // to the old DOM parent, even if the target is reinserted.
                    self.mouse_input.element_under_mouse =
                        std::iter::successors(Some(mutation.target()), |node| {
                            dom.parent_node(*node)
                                .or_else(|| dom.shadow_root_host(*node))
                        })
                        .find(|node| dom.node(*node).is_some_and(|node| node.is_element()));
                }
            }
        }
    }

    pub(crate) fn mouse_release_follow_up(
        &mut self,
        released: DomHandle,
        button: i32,
        captured_click_target: Option<DomHandle>,
    ) -> Option<MouseReleaseFollowUp> {
        let pressed = self.mouse_input.presses.remove(&button)?;
        match button {
            0 | 1 => {
                let dom = self.dom_host();
                if !dom.is_connected(pressed) {
                    return None;
                }
                let target = if let Some(target) = captured_click_target {
                    target
                } else {
                    if dom.owner_document_handle(pressed) != dom.owner_document_handle(released) {
                        return None;
                    }
                    common_flat_tree_ancestor(dom, pressed, released)?
                };
                Some(if button == 0 {
                    MouseReleaseFollowUp::ActivateViaClick(target)
                } else {
                    MouseReleaseFollowUp::DispatchEvent {
                        name: "auxclick",
                        target,
                    }
                })
            }
            2 if pressed == released => Some(MouseReleaseFollowUp::DispatchEvent {
                name: "contextmenu",
                target: released,
            }),
            _ => None,
        }
    }
}

pub(crate) fn common_flat_tree_ancestor(
    dom: &DomHost,
    pressed: DomHandle,
    released: DomHandle,
) -> Option<DomHandle> {
    if pressed == released {
        return Some(pressed);
    }
    let pressed_ancestors =
        std::iter::successors(Some(pressed), |node| dom.flat_tree_parent(*node))
            .collect::<Vec<_>>();
    let released_ancestors =
        std::iter::successors(Some(released), |node| dom.flat_tree_parent(*node))
            .collect::<Vec<_>>();
    pressed_ancestors
        .iter()
        .rev()
        .zip(released_ancestors.iter().rev())
        .take_while(|(pressed, released)| pressed == released)
        .last()
        .map(|(ancestor, _)| *ancestor)
}

pub(super) fn in_shadow_including_subtree(
    dom: &DomHost,
    root: DomHandle,
    target: DomHandle,
) -> bool {
    std::iter::successors(Some(target), |node| {
        dom.parent_node(*node)
            .or_else(|| dom.shadow_root_host(*node))
    })
    .any(|ancestor| ancestor == root)
}
