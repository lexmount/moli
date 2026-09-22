use super::OwnerDispatchScope;
use moli_session_history::{JointSessionHistory, SessionHistoryContextId};
use std::collections::HashMap;

/// Keep the traversable with the context. Once a frame is disconnected, its
/// owner Document no longer reliably identifies the original popup.
#[derive(Clone, Copy)]
pub(crate) struct HistoryBinding {
    pub(crate) popup: Option<u64>,
    pub(crate) context: SessionHistoryContextId,
}

/// Each traversable owns one history. Lightweight popup Windows share a V8
/// host with their opener, but have independent traversables.
#[derive(Default)]
pub(crate) struct RendererSessionHistories {
    main: JointSessionHistory,
    popups: HashMap<u64, JointSessionHistory>,
    contexts: HashMap<OwnerDispatchScope, HistoryBinding>,
}

impl RendererSessionHistories {
    #[cfg(feature = "molio")]
    pub(crate) fn main_position(&self) -> moli_session_history::SessionHistoryPosition {
        self.main.position()
    }

    pub(crate) fn entry_is_current(
        &self,
        owner: OwnerDispatchScope,
        entry: &moli_session_history::SessionHistoryEntry,
    ) -> bool {
        let Some(binding) = self.contexts.get(&owner) else {
            return false;
        };
        let history = match binding.popup {
            None => Some(&self.main),
            Some(id) => self.popups.get(&id),
        };
        history.and_then(|history| history.entry(binding.context)) == Some(entry)
    }

    pub(crate) fn unbind(&mut self, owner: OwnerDispatchScope) -> Option<HistoryBinding> {
        self.contexts.remove(&owner)
    }

    pub(crate) fn get_mut(&mut self, popup: Option<u64>) -> &mut JointSessionHistory {
        match popup {
            None => &mut self.main,
            Some(id) => self.popups.entry(id).or_default(),
        }
    }

    pub(crate) fn bind_context(
        &mut self,
        owner: OwnerDispatchScope,
        popup: Option<u64>,
        context: SessionHistoryContextId,
    ) {
        let binding = HistoryBinding { popup, context };
        if let Some(previous) = self.contexts.insert(owner, binding)
            && (previous.context != context || previous.popup != popup)
        {
            self.get_mut(previous.popup).detach(previous.context);
        }
    }

    pub(crate) fn binding(
        &mut self,
        owner: OwnerDispatchScope,
        popup: Option<u64>,
    ) -> HistoryBinding {
        match owner {
            OwnerDispatchScope::Top | OwnerDispatchScope::LightweightPopup(_) => HistoryBinding {
                popup,
                context: SessionHistoryContextId::ROOT,
            },
            OwnerDispatchScope::Child(_) => {
                *self
                    .contexts
                    .entry(owner)
                    .or_insert_with(|| HistoryBinding {
                        popup,
                        context: SessionHistoryContextId::allocate(),
                    })
            }
        }
    }

    pub(crate) fn owner(
        &self,
        context: SessionHistoryContextId,
        popup: Option<u64>,
    ) -> Option<OwnerDispatchScope> {
        if context == SessionHistoryContextId::ROOT {
            return Some(popup.map_or(
                OwnerDispatchScope::Top,
                OwnerDispatchScope::LightweightPopup,
            ));
        }
        self.contexts.iter().find_map(|(owner, binding)| {
            (binding.context == context && binding.popup == popup).then_some(*owner)
        })
    }
}
