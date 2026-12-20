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

    pub(crate) fn move_mouse_boundary(
        &mut self,
        target: Option<DomHandle>,
    ) -> Option<BoundaryTransition> {
        self.mouse_input.removed_over_target = None;
        self.mouse_input.origin.transition(target)
    }

    /// A stationary sample can coalesce a temporary removal. Real movement
    /// and a changed parent both require normal boundary transitions.
    pub(crate) fn restore_stationary_mouse_target(&mut self, hit: DomHandle) {
        if self.mouse_input.removed_over_target == Some(hit)
            && let BoundaryOrigin::RemovedChildOf(parent) = self.mouse_origin()
            && self.dom_host().flat_tree_parent(hit) == Some(parent)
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
            && dom.owner_document_handle(target) == dom.owner_document_handle(parent))
        .then_some(target)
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
        let hovering = self.mouse_input.presses.is_empty();
        // Observe removal even when the node is immediately reinserted.
        // Shadow-including ancestry excludes light children assigned to a removed slot.
        for mutation in effects.style().child_list_mutations() {
            for &root in mutation.removed_nodes() {
                self.mouse_input
                    .presses
                    .retain(|_, target| !in_shadow_including_subtree(dom, root, *target));
                // Compatibility mouse events often share one pointer's hit.
                // Reuse that walk without coupling their subsequent transitions.
                let mouse = self.mouse_origin();
                let next_mouse = mouse.after_removal(dom, root, mutation.target());
                if hovering
                    && let BoundaryOrigin::Hit(hit) = mouse
                    && matches!(next_mouse, BoundaryOrigin::RemovedChildOf(_))
                {
                    self.mouse_input.removed_over_target = Some(hit);
                }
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
