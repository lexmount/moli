//! All worlds in a bridge share the descriptor for a view. A JS wrapper
//! keeps its source node alive, so only retirement of that node can free
//! the descriptor. The Window has no source node and lives with the bridge.
use super::{BridgeHandle, DomHandle, ReflectorId};
use indexmap::{IndexMap, map::Entry};
use moli_dom::native::oilpan::RetiredNodes;
use std::{collections::HashMap, num::NonZeroU32};

impl ReflectorId {
    // V8 stores these IDs as exact Numbers. Skip the Node range and
    // permanently retire a slot before its generation would lose precision.
    fn next_generation(self) -> Option<Self> {
        let raw = self.0 + 2 * Self::NODE_BASE;
        (raw < 1 << 53).then_some(Self(raw))
    }

    fn slot(self) -> Option<NonZeroU32> {
        NonZeroU32::new(self.0 as u32)
    }
}

#[derive(Debug, Default)]
struct Slot {
    position: u32,
    next: Option<NonZeroU32>,
}

// A wrapper stores a stable slot and generation. The descriptor itself
// can move when another owner dies. Only its slot needs the new position.
#[derive(Debug, Default)]
pub(super) struct ViewReflectors {
    handles: IndexMap<BridgeHandle, ReflectorId>,
    slots: Vec<Slot>,
    available: Vec<ReflectorId>,
    heads: HashMap<DomHandle, NonZeroU32>,
}

fn index(slot: NonZeroU32) -> usize {
    (slot.get() - 1) as usize
}

impl ViewReflectors {
    pub(super) fn intern(&mut self, handle: &BridgeHandle) -> (ReflectorId, bool) {
        let entry = match self.handles.entry(handle.clone()) {
            Entry::Occupied(entry) => return (*entry.get(), false),
            Entry::Vacant(entry) => entry,
        };
        let id = self.available.pop().unwrap_or_else(|| {
            let slot = u32::try_from(self.slots.len() + 1).expect("reflector id overflow");
            self.slots.push(Slot::default());
            ReflectorId(u64::from(slot))
        });
        let slot = id.slot().expect("one-based view slot");
        let next = match *handle {
            BridgeHandle::ClassList(owner, _)
            | BridgeHandle::Dataset(owner)
            | BridgeHandle::Style(owner)
            | BridgeHandle::ComputedStyle(owner, _) => self.heads.insert(owner, slot),
            BridgeHandle::Window => None,
            BridgeHandle::Node(_) => unreachable!("nodes have their own reflector range"),
        };
        self.slots[index(slot)] = Slot {
            position: entry.index() as u32,
            next,
        };
        entry.insert(id);
        (id, true)
    }

    pub(super) fn id(&self, handle: &BridgeHandle) -> Option<ReflectorId> {
        self.handles.get(handle).copied()
    }

    pub(super) fn handle(&self, id: ReflectorId) -> Option<BridgeHandle> {
        let slot = self.slots.get(index(id.slot()?))?;
        let (handle, current) = self.handles.get_index(slot.position as usize)?;
        // A free slot can still name a position. Check the complete ID
        // both before and after that slot is assigned to another owner.
        (*current == id).then(|| handle.clone())
    }

    pub(super) fn retire(&mut self, dead: &RetiredNodes) {
        if self.heads.is_empty() {
            return;
        }
        let first_free = self.available.len();
        for owner in dead.ids() {
            let mut cursor = self.heads.remove(&owner);
            while let Some(slot) = cursor {
                let Slot { position, next } = self.slots[index(slot)];
                cursor = next;
                let (_, id) = self
                    .handles
                    .swap_remove_index(position as usize)
                    .expect("owner chain contains only registered views");
                debug_assert_eq!(id.slot(), Some(slot));
                if let Some((_, moved)) = self.handles.get_index(position as usize) {
                    self.slots[index(moved.slot().expect("registered view"))].position = position;
                }
                if let Some(free) = id.next_generation() {
                    self.available.push(free);
                }
            }
        }
        // Hand out recycled slots in owner order so a new batch still
        // benefits from the dense realm-local wrapper cache.
        self.available[first_free..].reverse();
        if self.handles.capacity() > 1024 && self.handles.len() < self.handles.capacity() / 4 {
            self.handles.shrink_to_fit();
        }
        if self.heads.capacity() > 1024 && self.heads.len() < self.heads.capacity() / 4 {
            self.heads.shrink_to_fit();
        }
    }
}

#[cfg(test)]
impl super::PageScriptHost {
    pub(crate) fn view_reflector_count_for_test(&self) -> usize {
        let views = &self.bridge.identity.view_reflectors.handles;
        views.len() - usize::from(views.contains_key(&BridgeHandle::Window))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ComputedStyleDescriptor, ComputedStyleTargetKey};
    use super::*;
    use moli_selector::GetComputedStylePseudoElement;
    use std::rc::Rc;

    #[test]
    fn retiring_views_moves_descriptors_without_reassigning_their_ids() {
        let mut views = ViewReflectors::default();
        let (window, _) = views.intern(&BridgeHandle::Window);
        let owner = DomHandle::new(1);
        let (dataset, _) = views.intern(&BridgeHandle::Dataset(owner));
        let descriptor = Rc::new(ComputedStyleDescriptor::new(
            GetComputedStylePseudoElement::OriginatingElement,
            ComputedStyleTargetKey::Dynamic,
        ));
        let weak = Rc::downgrade(&descriptor);
        let (style, _) = views.intern(&BridgeHandle::ComputedStyle(owner, descriptor));
        let live = BridgeHandle::Style(DomHandle::new(4096));
        let (stable, _) = views.intern(&live);
        assert!(weak.upgrade().is_some());
        views.retire(&RetiredNodes::from_ids(&[owner]));
        assert!(weak.upgrade().is_none());
        assert_eq!(views.handle(dataset), None);
        assert_eq!(views.handle(style), None);
        for index in 2..50 {
            let owner = DomHandle::new(index);
            for view in [BridgeHandle::Dataset(owner), BridgeHandle::Style(owner)] {
                let (id, new) = views.intern(&view);
                assert!(new && !id.is_node());
                assert_eq!(views.handle(id), Some(view));
            }
            assert_eq!(views.handle(dataset), None);
            assert_eq!(views.handle(style), None);
            assert_eq!(views.intern(&live), (stable, false));
            assert_eq!(views.handle(stable).as_ref(), Some(&live));
            views.retire(&RetiredNodes::from_ids(&[owner]));
        }
        assert_eq!(views.slots.len(), 4);
        views.retire(&RetiredNodes::from_ids(&[DomHandle::new(4096)]));
        assert!(views.heads.is_empty());
        assert_eq!(views.handles.len(), 1);
        assert_eq!(views.handle(window), Some(BridgeHandle::Window));
    }

    #[test]
    fn view_generation_exhaustion_never_wraps_or_rounds_the_id() {
        let last = ReflectorId((1u64 << 53) - ReflectorId::NODE_BASE - 1);
        let previous = ReflectorId(last.raw() - 2 * ReflectorId::NODE_BASE);
        assert_eq!(previous.next_generation(), Some(last));
        assert_eq!(last.raw() as f64 as u64, last.raw());
        assert_eq!(last.next_generation(), None);
    }
}
