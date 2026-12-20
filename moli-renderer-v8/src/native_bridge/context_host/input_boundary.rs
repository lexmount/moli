use super::mouse_click::in_shadow_including_subtree;
use super::*;
use crate::dom::native::{DomHost, DomMutationEffects};
use crate::native_bridge::element::InputHit;

#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) enum BoundaryOrigin {
    #[default]
    None,
    Hit(InputHit),
    // The parent anchors the leave path. It must not get out, and a new
    // hit on it still needs over.
    RemovedChildOf(InputHit),
}

pub(crate) struct BoundaryTransition {
    pub(crate) from: BoundaryOrigin,
    pub(crate) to: Option<InputHit>,
}

impl BoundaryOrigin {
    pub(crate) fn hit(self) -> Option<InputHit> {
        match self {
            Self::None => None,
            Self::Hit(node) | Self::RemovedChildOf(node) => Some(node),
        }
    }

    pub(crate) fn target(self) -> Option<DomHandle> {
        self.hit().map(|hit| hit.handle)
    }

    // Commit before dispatch. Synchronous listeners can remove the new hit
    // and the resulting origin must survive the return from dispatch.
    fn transition(&mut self, to: Option<InputHit>) -> Option<BoundaryTransition> {
        let next = to.map_or(Self::None, Self::Hit);
        // Refresh the frame projection even when the hit element is unchanged.
        let from = std::mem::replace(self, next);
        match (from, next) {
            (Self::None, Self::None) => None,
            (Self::Hit(a), Self::Hit(b)) if a.handle == b.handle => None,
            _ => Some(BoundaryTransition { from, to }),
        }
    }

    fn after_removal(self, dom: &DomHost, root: DomHandle, parent: DomHandle) -> Self {
        let Some(hit) = self.hit() else {
            return self;
        };
        if !in_shadow_including_subtree(dom, root, hit.handle) {
            return self;
        }
        std::iter::successors(Some(parent), |node| {
            dom.parent_node(*node)
                .or_else(|| dom.shadow_root_host(*node))
        })
        .find(|node| dom.node(*node).is_some_and(|node| node.is_element()))
        .map_or(Self::None, |handle| {
            Self::RemovedChildOf(InputHit { handle, ..hit })
        })
    }
}

impl PageScriptHost {
    pub(crate) fn pointer_origin(&self, id: i32) -> BoundaryOrigin {
        self.pointers
            .get(&id)
            .map_or(BoundaryOrigin::None, |pointer| pointer.origin)
    }

    pub(crate) fn move_pointer_boundary(
        &mut self,
        id: i32,
        target: Option<InputHit>,
    ) -> Option<BoundaryTransition> {
        self.pointers.get_mut(&id)?.origin.transition(target)
    }

    pub(crate) fn mouse_origin(&self) -> BoundaryOrigin {
        self.mouse_input.origin
    }

    pub(crate) fn move_mouse_boundary(
        &mut self,
        target: Option<InputHit>,
    ) -> Option<BoundaryTransition> {
        self.mouse_input.origin.transition(target)
    }

    pub(crate) fn note_input_target_removals(
        &mut self,
        dom: &DomHost,
        effects: &DomMutationEffects,
    ) {
        if self.mouse_input.presses.is_empty()
            && self.mouse_origin() == BoundaryOrigin::None
            && self.pointers.is_empty()
        {
            return;
        }
        let primary_pressed = self.mouse_input.presses.contains_key(&0);
        // Observe removal even when the node is immediately reinserted.
        // Shadow-including ancestry excludes light children assigned to a removed slot.
        for mutation in effects.style().child_list_mutations() {
            for &root in mutation.removed_nodes() {
                self.mouse_input
                    .presses
                    .retain(|_, press| !in_shadow_including_subtree(dom, root, press.target));
                // Compatibility mouse events often share one pointer's hit.
                // Reuse that walk without coupling their subsequent transitions.
                let mouse = self.mouse_origin();
                let next_mouse = mouse.after_removal(dom, root, mutation.target());
                self.mouse_input.origin = next_mouse;
                for pointer in self.pointers.values_mut() {
                    pointer.origin = if pointer.origin == mouse {
                        next_mouse
                    } else {
                        pointer.origin.after_removal(dom, root, mutation.target())
                    };
                }
            }
        }
        if primary_pressed && !self.mouse_input.presses.contains_key(&0) {
            self.set_pointer_active_element_for_input(None);
        }
    }
}
