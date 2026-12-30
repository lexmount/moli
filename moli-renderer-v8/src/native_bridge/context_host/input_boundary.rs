use super::mouse_click::in_shadow_including_subtree;
use super::*;
use crate::dom::native::{DomHost, DomMutationEffects};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum BoundaryOrigin {
    #[default]
    None,
    Hit(DomHandle),
    // The parent anchors the leave path. It must not get out, and a new
    // hit on it still needs over.
    RemovedChildOf(DomHandle),
}

pub(crate) struct BoundaryTransition {
    pub(crate) from: BoundaryOrigin,
    pub(crate) to: Option<DomHandle>,
}

impl BoundaryOrigin {
    pub(crate) fn target(self) -> Option<DomHandle> {
        match self {
            Self::None => None,
            Self::Hit(node) | Self::RemovedChildOf(node) => Some(node),
        }
    }

    // Commit before dispatch. Synchronous listeners can remove the new hit
    // and the resulting origin must survive the return from dispatch.
    fn transition(&mut self, to: Option<DomHandle>) -> Option<BoundaryTransition> {
        let next = to.map_or(Self::None, Self::Hit);
        if *self == next {
            return None;
        }
        let from = std::mem::replace(self, next);
        Some(BoundaryTransition { from, to })
    }

    fn after_removal(self, dom: &DomHost, root: DomHandle, parent: DomHandle) -> Self {
        if !self
            .target()
            .is_some_and(|node| in_shadow_including_subtree(dom, root, node))
        {
            return self;
        }
        std::iter::successors(Some(parent), |node| {
            dom.parent_node(*node)
                .or_else(|| dom.shadow_root_host(*node))
        })
        .find(|node| dom.node(*node).is_some_and(|node| node.is_element()))
        .map_or(Self::None, Self::RemovedChildOf)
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
        target: Option<DomHandle>,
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
        target: Option<DomHandle>,
    ) -> Option<BoundaryTransition> {
        self.mouse_input.origin.transition(target)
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
        // Observe removal even when the node is immediately reinserted.
        // Shadow-including ancestry excludes light children assigned to a removed slot.
        for mutation in effects.style().child_list_mutations() {
            for &root in mutation.removed_nodes() {
                self.mouse_input
                    .presses
                    .retain(|_, target| !in_shadow_including_subtree(dom, root, *target));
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
    }
}
