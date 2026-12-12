use crate::frame_owner_model::FrameDocumentTaskOwner;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct LightweightPopupDocumentId(u64);

impl LightweightPopupDocumentId {
    pub(crate) fn new(value: u64) -> Self {
        Self(value)
    }

    pub(crate) fn as_u64(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct LightweightPopupLocalWindowId(u64);

impl LightweightPopupLocalWindowId {
    pub(crate) fn new(value: u64) -> Self {
        Self(value)
    }

    pub(crate) fn as_u64(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct LightweightPopupDocumentOwner {
    popup_id: u64,
    document_id: LightweightPopupDocumentId,
}

impl LightweightPopupDocumentOwner {
    pub(crate) fn new(popup_id: u64, document_id: LightweightPopupDocumentId) -> Self {
        Self {
            popup_id,
            document_id,
        }
    }

    pub(crate) fn popup_id(self) -> u64 {
        self.popup_id
    }

    pub(crate) fn document_id(self) -> LightweightPopupDocumentId {
        self.document_id
    }
}

/// Exact task owner for one content generation in a Window. Frame tasks
/// that follow the Web Document across document.open() use DocumentIdentity.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum WindowDocumentOwner {
    Frame(FrameDocumentTaskOwner),
    LightweightPopup(LightweightPopupDocumentOwner),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum WindowIdentity {
    Frame(crate::frame_owner_model::LocalWindowId),
    LightweightPopup(LightweightPopupDocumentOwner),
}

impl WindowDocumentOwner {
    pub(crate) fn window_identity(self) -> WindowIdentity {
        match self {
            Self::Frame(owner) => WindowIdentity::Frame(owner.local_window_id),
            Self::LightweightPopup(owner) => WindowIdentity::LightweightPopup(owner),
        }
    }

    /// A frame can replace its Document while retaining its script Window.
    /// Popup tasks continue to use their exact Document owner.
    pub(crate) fn same_window(self, other: Self) -> bool {
        match (self.frame_document_owner(), other.frame_document_owner()) {
            (Some(left), Some(right)) => {
                left.local_window_id == right.local_window_id
                    && left.scheduler_lane_id == right.scheduler_lane_id
            }
            _ => self == other,
        }
    }

    pub(crate) fn frame_document_owner(self) -> Option<FrameDocumentTaskOwner> {
        match self {
            Self::Frame(owner) => Some(owner),
            Self::LightweightPopup(_) => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(identity: u64) -> Self {
        Self::Frame(FrameDocumentTaskOwner::new(
            crate::frame_owner_model::FrameSchedulerLaneId(identity),
            crate::frame_owner_model::LocalWindowId(identity),
            crate::frame_owner_model::DocumentId(identity),
        ))
    }
}
