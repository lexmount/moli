use super::PageScriptHost;
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, DomSlotAssignmentChange, FocusTarget};
use crate::range_boundary::RangeBoundaryPoint;

#[derive(Clone, Copy)]
pub(crate) enum SequentialFocusStartingPoint {
    Target(FocusTarget),
    Position(RangeBoundaryPoint),
    // The gap in a slot's assignment list can differ from the DOM boundary
    // in the host, especially for manual assignments.
    SlotPosition {
        slot: DomHandle,
        previous: Option<DomHandle>,
    },
}

impl SequentialFocusStartingPoint {
    pub(crate) fn element(self) -> Option<DomHandle> {
        match self {
            Self::Target(target) => Some(target.anchor()),
            Self::Position(_) | Self::SlotPosition { .. } => None,
        }
    }

    pub(in crate::native_bridge) fn container(self) -> DomHandle {
        match self {
            Self::Target(target) => target.anchor(),
            Self::Position(point) => point.container(),
            Self::SlotPosition { slot, .. } => slot,
        }
    }
}

impl PageScriptHost {
    pub(crate) fn has_sequential_focus_starting_points(&self) -> bool {
        self.document_focus_changes
            .values()
            .any(|state| state.sequential_starting_point.is_some())
    }

    pub(crate) fn update_sequential_focus_starting_points_for_text_split(
        &mut self,
        original: DomHandle,
        new_text: DomHandle,
        offset: u32,
    ) {
        let dom = unsafe { &*self.document_runtime }.dom_host();
        for state in self.document_focus_changes.values_mut() {
            if let Some(SequentialFocusStartingPoint::Position(point)) =
                &mut state.sequential_starting_point
            {
                point.update_for_text_split(dom, original, new_text, offset);
            }
        }
    }

    pub(crate) fn update_sequential_focus_starting_points_for_text_merge(
        &mut self,
        target: DomHandle,
        removed_text: DomHandle,
        offset: u32,
    ) {
        let dom = unsafe { &*self.document_runtime }.dom_host();
        for state in self.document_focus_changes.values_mut() {
            if let Some(SequentialFocusStartingPoint::Position(point)) =
                &mut state.sequential_starting_point
            {
                point.update_for_text_merge(dom, target, removed_text, offset);
            }
        }
    }

    pub(crate) fn update_sequential_focus_for_slot_changes(
        &mut self,
        dom: &DomHost,
        changes: &[DomSlotAssignmentChange],
    ) {
        for change in changes {
            let slot = change.slot();
            let Some(start) = dom
                .owner_document_handle(slot)
                .and_then(|document| self.document_focus_changes.get_mut(&document))
                .and_then(|state| state.sequential_starting_point.as_mut())
            else {
                continue;
            };
            let before = change.previous_assigned_nodes();
            let after = change.assigned_nodes();
            let index = match *start {
                SequentialFocusStartingPoint::SlotPosition {
                    slot: current,
                    previous,
                } if current == slot => {
                    // The preceding assigned node can itself be removed.
                    previous
                        .filter(|node| !after.contains(node))
                        .and_then(|node| before.iter().position(|&old| old == node))
                }
                _ => {
                    let Some(host) = dom
                        .containing_shadow_root(slot)
                        .and_then(|root| dom.shadow_root_host(root))
                    else {
                        continue;
                    };
                    // Reassignment alone leaves the starting element in the
                    // host. Only a removal leaves a gap at its former slot.
                    before.iter().position(|&node| {
                        dom.parent_node(node) != Some(host)
                            && dom.shadow_including_contains(node, start.container())
                    })
                }
            };
            if let Some(index) = index {
                let previous = before[..index]
                    .iter()
                    .rev()
                    .copied()
                    .find(|node| after.contains(node));
                *start = SequentialFocusStartingPoint::SlotPosition { slot, previous };
            }
        }
    }

    pub(crate) fn update_sequential_focus_starting_points_for_child_removal(
        &mut self,
        parent: DomHandle,
        removed_child: DomHandle,
        previous_sibling: Option<DomHandle>,
    ) {
        let dom = unsafe { &*self.document_runtime }.dom_host();
        for state in self.document_focus_changes.values_mut() {
            let Some(start) = &mut state.sequential_starting_point else {
                continue;
            };
            if dom.shadow_including_contains(removed_child, start.container()) {
                // A removed element leaves a position, not the parent element:
                // backward navigation must include the previous sibling's last
                // descendant. This position never changes the DOM Selection.
                if let Some(mut point) = RangeBoundaryPoint::set_to_start_of_node(dom, parent) {
                    point.set_child_before_boundary(dom, previous_sibling);
                    *start = SequentialFocusStartingPoint::Position(point);
                }
            } else if let SequentialFocusStartingPoint::Position(point) = start
                && point.container() == parent
                && point.child_before() == Some(removed_child)
            {
                // The anchor can itself be removed or moved after focus was
                // cleared. Keep the gap in its original parent.
                point.set_child_before_boundary(dom, previous_sibling);
            }
        }
    }
}
