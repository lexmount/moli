//! A registration owns its position and world. Its callback may be replaced
//! or compiled in place. Only the callback registry owns V8 references.
use super::{DomHandle, EventTargetHandle, IsolatedWindowWorldId};
use crate::event_listener_args::{EventType, ListenerName};
use crate::{frame_owner_model::LocalWindowId, native_bridge::EventCallbackId};
use indexmap::{Equivalent, IndexMap};
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;

// A navigation can replace the initial Document while retaining its Window.
// Dispatch checks the full task owner, but registrations follow LocalWindow.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum ListenerTarget {
    Window,
    ChildWindow(DomHandle, LocalWindowId),
    PopupWindow(crate::native_bridge::LightweightPopupDocumentOwner),
    Node(DomHandle),
}

impl From<EventTargetHandle> for ListenerTarget {
    fn from(target: EventTargetHandle) -> Self {
        match target {
            EventTargetHandle::Window => Self::Window,
            EventTargetHandle::PopupWindow(owner) => Self::PopupWindow(owner),
            EventTargetHandle::Node(node) => Self::Node(node),
            EventTargetHandle::ChildWindow(child) => {
                Self::ChildWindow(child.child_handle(), child.owner().local_window_id)
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum HandlerValue {
    // The live attribute holds the source. Mutating it resets this state.
    Uncompiled(DomHandle),
    // A reentrant getter and a failed compilation both expose null. An
    // explicit null assignment removes the registration altogether.
    Null,
    Compiled(EventCallbackId),
}

#[derive(Clone, Copy, Debug)]
pub(super) enum ListenerKind {
    Listener(EventCallbackId),
    Handler(HandlerValue),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Registration {
    pub id: u64,
    pub world: Option<IsolatedWindowWorldId>,
    pub(super) kind: ListenerKind,
    pub capture: bool,
    pub once: bool,
    pub passive: bool,
}

impl Registration {
    pub(crate) fn callback_id(&self) -> Option<EventCallbackId> {
        match self.kind {
            ListenerKind::Listener(id) | ListenerKind::Handler(HandlerValue::Compiled(id)) => {
                Some(id)
            }
            _ => None,
        }
    }

    fn is_handler(&self, world: Option<IsolatedWindowWorldId>) -> bool {
        matches!(self.kind, ListenerKind::Handler(_)) && self.world == world
    }
}

#[derive(Debug, Default)]
pub(crate) struct TargetListeners {
    // Removing the last listener drops the type, so re-adding it appends it.
    types: IndexMap<EventType, SmallVec<[Registration; 1]>>,
    // Even an empty list is authoritative after e.g. onclick = null. The HTML
    // attribute can still exist and must not be imported a second time.
    has_inline_source: bool,
}

impl TargetListeners {
    pub(crate) fn move_callbacks(
        &mut self,
        mut transfer: impl FnMut(EventCallbackId) -> EventCallbackId,
    ) {
        for entry in self.types.values_mut().flatten() {
            if let ListenerKind::Handler(HandlerValue::Compiled(id)) | ListenerKind::Listener(id) =
                &mut entry.kind
            {
                *id = transfer(*id);
            }
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct HostEventTargetRegistry {
    targets: HashMap<ListenerTarget, TargetListeners>,
    next_id: u64,
}

impl HostEventTargetRegistry {
    pub(crate) fn contains_target(&self, target: EventTargetHandle) -> bool {
        self.targets.contains_key(&target.into())
    }

    pub(crate) fn entries(
        &self,
        target: EventTargetHandle,
        event_type: &(impl Hash + Equivalent<EventType> + ?Sized),
    ) -> &[Registration] {
        self.targets
            .get(&target.into())
            .and_then(|listeners| listeners.types.get(event_type))
            .map_or(&[], SmallVec::as_slice)
    }

    pub(crate) fn registration(
        &self,
        target: EventTargetHandle,
        event_type: &(impl Hash + Equivalent<EventType> + ?Sized),
        id: u64,
    ) -> Option<Registration> {
        let entries = self.entries(target, event_type);
        entries
            .binary_search_by_key(&id, |entry| entry.id)
            .ok()
            .map(|index| entries[index])
    }

    pub(crate) fn has_listener(
        &self,
        target: EventTargetHandle,
        event_type: &(impl Hash + Equivalent<EventType> + ?Sized),
    ) -> bool {
        !self.entries(target, event_type).is_empty()
    }

    pub(crate) fn has_listener_in_dispatch_path(
        &self,
        target: EventTargetHandle,
        event_type: &str,
        include_bubbling: bool,
    ) -> bool {
        self.entries(target, event_type)
            .iter()
            .any(|entry| include_bubbling || entry.capture)
    }

    pub(crate) fn take_node_from(
        &mut self,
        source: &mut Self,
        node: DomHandle,
    ) -> Option<TargetListeners> {
        // IDs are compared only within one target. Carry the high-water mark
        // even if JS just removed every registration in an active snapshot.
        self.next_id = self.next_id.max(source.next_id);
        source.targets.remove(&ListenerTarget::Node(node))
    }

    // Only the native handle changed. Preserve ordering, including a cleared
    // handler whose content attribute was copied onto the fresh handle.
    pub(crate) fn install_adopted_node(&mut self, node: DomHandle, mut listeners: TargetListeners) {
        for entry in listeners.types.values_mut().flatten() {
            if let ListenerKind::Handler(HandlerValue::Uncompiled(_)) = entry.kind {
                entry.kind = ListenerKind::Handler(HandlerValue::Uncompiled(node));
            }
        }
        let previous = self.targets.insert(ListenerTarget::Node(node), listeners);
        debug_assert!(previous.is_none_or(|old| {
            old.types
                .values()
                .flatten()
                .all(|entry| entry.callback_id().is_none())
        }));
    }

    fn allocate_id(&mut self) -> u64 {
        self.next_id = self
            .next_id
            .checked_add(1)
            .expect("event registration id overflow");
        self.next_id
    }

    fn append(
        &mut self,
        target: EventTargetHandle,
        event_type: EventType,
        new_entry: impl FnOnce(u64) -> Registration,
    ) -> u64 {
        let id = self.allocate_id();
        let listeners = self.targets.entry(target.into()).or_default();
        listeners
            .types
            .entry(event_type)
            .or_default()
            .push(new_entry(id));
        id
    }

    pub(crate) fn listener_callback_ids(
        &self,
        target: EventTargetHandle,
        event_type: &ListenerName<'_>,
        capture: bool,
    ) -> impl Iterator<Item = EventCallbackId> {
        self.entries(target, event_type)
            .iter()
            .filter_map(move |entry| match entry.kind {
                ListenerKind::Listener(id) if entry.capture == capture => Some(id),
                _ => None,
            })
    }

    pub(crate) fn insert_listener(
        &mut self,
        target: EventTargetHandle,
        event_type: &ListenerName<'_>,
        callback_id: EventCallbackId,
        world: Option<IsolatedWindowWorldId>,
        capture: bool,
        once: bool,
        passive: bool,
    ) -> u64 {
        self.append(target, event_type.to_event_type(), |id| Registration {
            id,
            world,
            kind: ListenerKind::Listener(callback_id),
            capture,
            once,
            passive,
        })
    }

    fn remove(
        &mut self,
        target: EventTargetHandle,
        event_type: &(impl Hash + Equivalent<EventType> + ?Sized),
        matches: impl FnMut(&Registration) -> bool,
    ) -> Option<Registration> {
        let key = target.into();
        let listeners = self.targets.get_mut(&key)?;
        let (type_index, _, entries) = listeners.types.get_full_mut(event_type)?;
        let index = entries.iter().position(matches)?;
        let removed = entries.remove(index);
        if entries.is_empty() {
            listeners.types.shift_remove_index(type_index);
        }
        if listeners.types.is_empty() && !listeners.has_inline_source {
            self.targets.remove(&key);
        }
        Some(removed)
    }

    pub(crate) fn remove_listener_by_id(
        &mut self,
        target: EventTargetHandle,
        event_type: &(impl Hash + Equivalent<EventType> + ?Sized),
        id: EventCallbackId,
        capture: bool,
    ) -> bool {
        self.remove_listener_where(target, event_type, capture, |cb| cb == id)
            .is_some()
    }

    // Match and remove from the same bucket. Handlers retain their own
    // registration, even when they hold the same JS callback.
    pub(crate) fn remove_listener_where(
        &mut self,
        target: EventTargetHandle,
        event_type: &(impl Hash + Equivalent<EventType> + ?Sized),
        capture: bool,
        mut matches: impl FnMut(EventCallbackId) -> bool,
    ) -> Option<EventCallbackId> {
        self.remove(target, event_type, |entry| {
            entry.capture == capture
                && matches!(entry.kind, ListenerKind::Listener(cb) if matches(cb))
        })?
        .callback_id()
    }

    pub(super) fn remove_registration(
        &mut self,
        target: EventTargetHandle,
        event_type: &ListenerName<'_>,
        id: u64,
    ) {
        self.remove(target, event_type, |entry| entry.id == id);
    }

    pub(crate) fn handler(
        &self,
        target: EventTargetHandle,
        event_type: &str,
        world: Option<IsolatedWindowWorldId>,
    ) -> Option<HandlerValue> {
        self.entries(target, event_type)
            .iter()
            .find_map(|entry| match entry.kind {
                ListenerKind::Handler(value) if entry.world == world => Some(value),
                _ => None,
            })
    }

    pub(crate) fn set_handler(
        &mut self,
        target: EventTargetHandle,
        event_type: &str,
        world: Option<IsolatedWindowWorldId>,
        value: Option<HandlerValue>,
    ) -> Option<EventCallbackId> {
        let Some(value) = value else {
            return self
                .remove(target, event_type, |entry| entry.is_handler(world))?
                .callback_id();
        };
        let listeners = self.targets.entry(target.into()).or_default();
        listeners.has_inline_source |= matches!(value, HandlerValue::Uncompiled(_));
        if let Some(entry) = listeners
            .types
            .get_mut(event_type)
            .and_then(|entries| entries.iter_mut().find(|entry| entry.is_handler(world)))
        {
            let previous = entry.callback_id();
            entry.kind = ListenerKind::Handler(value);
            return previous;
        }
        self.append(target, EventType::Scalar(event_type.to_owned()), |id| {
            Registration {
                id,
                world,
                kind: ListenerKind::Handler(value),
                capture: false,
                once: false,
                passive: false,
            }
        });
        None
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn uncompiled_handlers(&self, target: EventTargetHandle) -> Vec<String> {
        self.targets
            .get(&target.into())
            .into_iter()
            .flat_map(|listeners| &listeners.types)
            .filter(|(_, entries)| {
                entries.iter().any(|entry| {
                    matches!(
                        entry.kind,
                        ListenerKind::Handler(HandlerValue::Uncompiled(_))
                    )
                })
            })
            .map(|(name, _)| name.as_str_lossy().to_owned())
            .collect()
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn inspector_listener_ids(
        &self,
        target: EventTargetHandle,
    ) -> Vec<(EventType, u64)> {
        let mut ids = Vec::new();
        if let Some(listeners) = self.targets.get(&target.into()) {
            for (event_type, entries) in &listeners.types {
                ids.extend(entries.iter().map(|entry| (event_type.clone(), entry.id)));
            }
        }
        ids
    }

    #[cfg(test)]
    pub(crate) fn callback_ids(
        &self,
        target: EventTargetHandle,
        event_type: &str,
    ) -> impl Iterator<Item = EventCallbackId> {
        self.entries(target, event_type)
            .iter()
            .filter_map(Registration::callback_id)
    }

    pub(crate) fn clear_targets_matching(
        &mut self,
        mut should_clear: impl FnMut(ListenerTarget) -> bool,
    ) -> HashSet<EventCallbackId> {
        let mut retired = HashSet::new();
        self.targets.retain(|target, listeners| {
            if !should_clear(*target) {
                return true;
            }
            retired.extend(
                listeners
                    .types
                    .values()
                    .flatten()
                    .filter_map(Registration::callback_id),
            );
            listeners.types.clear();
            listeners.has_inline_source && matches!(target, ListenerTarget::Node(_))
        });
        retired
    }

    pub(crate) fn remove_callback_registrations(&mut self, retired: &HashSet<EventCallbackId>) {
        self.targets.retain(|_, listeners| {
            listeners.types.retain(|_, entries| {
                entries
                    .retain(|entry| !entry.callback_id().is_some_and(|id| retired.contains(&id)));
                !entries.is_empty()
            });
            listeners.has_inline_source || !listeners.types.is_empty()
        });
    }
}
