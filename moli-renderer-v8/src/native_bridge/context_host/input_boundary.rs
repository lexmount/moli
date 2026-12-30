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

pub(in crate::native_bridge) struct PopoverPress {
    target: DomHandle,
    pub document: DomHandle,
    // A press outside every popover has a valid target and no endpoint.
    pub endpoint: Option<DomHandle>,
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
    pub(in crate::native_bridge) fn record_popover_press(
        &mut self,
        id: i32,
        target: DomHandle,
        document: DomHandle,
        endpoint: Option<DomHandle>,
    ) {
        if let Some(pointer) = self.pointers.get_mut(&id) {
            pointer.popover_press = Some(PopoverPress {
                target,
                document,
                endpoint,
            });
        }
    }

    pub(in crate::native_bridge) fn take_popover_press(&mut self, id: i32) -> Option<PopoverPress> {
        self.pointers.get_mut(&id)?.popover_press.take()
    }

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

    pub(in crate::native_bridge) fn has_hover_interest(
        &self,
        source: DomHandle,
        target: DomHandle,
    ) -> bool {
        self.mouse_input.hover_interests.contains(&(source, target))
    }

    pub(in crate::native_bridge) fn record_hover_interest(
        &mut self,
        source: DomHandle,
        target: DomHandle,
    ) {
        self.mouse_input
            .hover_interests
            .retain(|&(invoker, _)| invoker != source);
        self.mouse_input.hover_interests.push((source, target));
    }

    pub(in crate::native_bridge) fn take_departed_hover_interests(
        &mut self,
        left: DomHandle,
        related: Option<DomHandle>,
    ) -> Vec<(DomHandle, DomHandle)> {
        let mut departed = Vec::new();
        for index in (0..self.mouse_input.hover_interests.len()).rev() {
            let (source, target) = self.mouse_input.hover_interests[index];
            if left != source && left != target {
                continue;
            }
            // Crossing from the invoker to its target (or back) keeps both
            // endpoints interested, even when they are in separate subtrees.
            if !std::iter::successors(related, |&node| self.dom_host().flat_tree_parent(node))
                .any(|node| node == source || node == target)
            {
                departed.push(self.mouse_input.hover_interests.remove(index));
            }
        }
        departed
    }

    pub(crate) fn move_mouse_boundary(
        &mut self,
        target: Option<InputHit>,
    ) -> Option<BoundaryTransition> {
        self.mouse_input.removed_over_target = None;
        self.mouse_input.origin.transition(target)
    }

    /// A stationary sample can coalesce a temporary removal. Real movement
    /// and a changed parent both require normal boundary transitions.
    pub(crate) fn restore_stationary_mouse_target(&mut self, hit: InputHit) {
        if self.mouse_input.removed_over_target == Some(hit.handle)
            && let BoundaryOrigin::RemovedChildOf(parent) = self.mouse_origin()
            && self.dom_host().flat_tree_parent(hit.handle) == Some(parent.handle)
        {
            self.mouse_input.origin = BoundaryOrigin::Hit(hit);
        }
    }

    pub(crate) fn compatibility_mouse_target(
        &mut self,
        reentered: Option<DomHandle>,
    ) -> Option<DomHandle> {
        if reentered.is_some() && self.reconnected_mouse_target() == reentered {
            return reentered;
        }
        // The compatibility event is going to the surviving ancestor. The
        // next hit on the old target must generate a new mouseover.
        self.mouse_input.removed_over_target = None;
        self.mouse_origin().target()
    }

    pub(crate) fn reconnected_mouse_target(&self) -> Option<DomHandle> {
        let target = self.mouse_input.removed_over_target?;
        let BoundaryOrigin::RemovedChildOf(parent) = self.mouse_origin() else {
            return None;
        };
        let dom = self.dom_host();
        (dom.is_connected(target)
            && dom.owner_document_handle(target) == dom.owner_document_handle(parent.handle))
        .then_some(target)
    }

    pub(crate) fn note_input_target_removals(
        &mut self,
        dom: &DomHost,
        effects: &DomMutationEffects,
    ) {
        if self.mouse_input.presses.is_empty()
            && self.mouse_input.hover_interests.is_empty()
            && self.mouse_origin() == BoundaryOrigin::None
            && self.pointers.is_empty()
        {
            return;
        }
        let hovering = self.mouse_input.presses.is_empty();
        let primary_pressed = self.mouse_input.presses.contains_key(&0);
        // Observe removal even when the node is immediately reinserted.
        // Shadow-including ancestry excludes light children assigned to a removed slot.
        for mutation in effects.style().child_list_mutations() {
            for &root in mutation.removed_nodes() {
                self.mouse_input
                    .presses
                    .retain(|_, press| !in_shadow_including_subtree(dom, root, press.target));
                self.mouse_input
                    .hover_interests
                    .retain(|&(source, target)| {
                        !in_shadow_including_subtree(dom, root, source)
                            && !in_shadow_including_subtree(dom, root, target)
                    });
                // Compatibility mouse events often share one pointer's hit.
                // Reuse that walk without coupling their subsequent transitions.
                let mouse = self.mouse_origin();
                let next_mouse = mouse.after_removal(dom, root, mutation.target());
                if hovering
                    && let BoundaryOrigin::Hit(hit) = mouse
                    && matches!(next_mouse, BoundaryOrigin::RemovedChildOf(_))
                {
                    self.mouse_input.removed_over_target = Some(hit.handle);
                }
                self.mouse_input.origin = next_mouse;
                for pointer in self.pointers.values_mut() {
                    if pointer
                        .popover_press
                        .as_ref()
                        .is_some_and(|press| in_shadow_including_subtree(dom, root, press.target))
                    {
                        pointer.popover_press = None;
                    }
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
