use super::*;

pub(crate) const WINDOW_EVENT_SLOT: &str = "__moliWindowEvent";
pub(crate) use crate::context_bootstrap::EVENT_STOP_IMMEDIATE_PROPAGATION_SLOT as EVENT_STOP_IMMEDIATE_SLOT;
pub(crate) use crate::context_bootstrap::{
    EVENT_DISPATCHING_SLOT, EVENT_PASSIVE_SLOT, EVENT_STOP_PROPAGATION_SLOT,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ChildWindowEventTarget {
    child_handle: NativeNodeId,
    owner: crate::frame_owner_model::FrameDocumentTaskOwner,
}

impl ChildWindowEventTarget {
    pub(crate) fn new(
        child_handle: NativeNodeId,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    ) -> Self {
        Self {
            child_handle,
            owner,
        }
    }

    pub(crate) fn child_handle(self) -> NativeNodeId {
        self.child_handle
    }

    pub(crate) fn owner(self) -> crate::frame_owner_model::FrameDocumentTaskOwner {
        self.owner
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct PopupWindowEventTarget {
    pub(crate) document_owner: crate::window_document_identity::LightweightPopupDocumentOwner,
    pub(crate) local_window_id: crate::window_document_identity::LightweightPopupLocalWindowId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum EventTargetHandle {
    Window,
    ChildWindow(ChildWindowEventTarget),
    PopupWindow(PopupWindowEventTarget),
    Node(NativeNodeId),
}

impl EventTargetHandle {
    pub(crate) fn is_window(self) -> bool {
        matches!(
            self,
            Self::Window | Self::ChildWindow(_) | Self::PopupWindow(_)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SelectorDebugSnapshot {
    pub(crate) query_selector: u32,
    pub(crate) query_selector_all: u32,
    pub(crate) matches: u32,
    pub(crate) closest: u32,
}

#[derive(Debug, Default)]
pub(crate) struct SelectorDebugCounters {
    query_selector: Cell<u32>,
    query_selector_all: Cell<u32>,
    matches: Cell<u32>,
    closest: Cell<u32>,
}

impl SelectorDebugCounters {
    pub(crate) fn record_query_selector(&self) {
        self.query_selector.set(self.query_selector.get() + 1);
    }

    pub(crate) fn record_query_selector_all(&self) {
        self.query_selector_all
            .set(self.query_selector_all.get() + 1);
    }

    pub(crate) fn record_matches(&self) {
        self.matches.set(self.matches.get() + 1);
    }

    pub(crate) fn record_closest(&self) {
        self.closest.set(self.closest.get() + 1);
    }

    pub(crate) fn snapshot(&self) -> SelectorDebugSnapshot {
        SelectorDebugSnapshot {
            query_selector: self.query_selector.get(),
            query_selector_all: self.query_selector_all.get(),
            matches: self.matches.get(),
            closest: self.closest.get(),
        }
    }
}
