use std::sync::{Arc, OnceLock, Weak};

use crate::frame_owner_model::FrameDocumentTaskOwner;

/// A Document can have multiple consumers of one load, including a preload
/// and a later parser request. Only selection of the exact resource terminal
/// makes its value readable. The producer receives no write access to the slot.
#[derive(Clone, Debug)]
pub(crate) struct DocumentResource<T>(Arc<OnceLock<T>>);

#[derive(Debug)]
pub(crate) struct DocumentResourceCompletion<T> {
    pub(crate) owner: FrameDocumentTaskOwner,
    target: Weak<OnceLock<T>>,
    value: T,
}

impl<T> DocumentResource<T> {
    pub(crate) fn pending(
        owner: FrameDocumentTaskOwner,
    ) -> (Self, impl FnOnce(T) -> DocumentResourceCompletion<T>) {
        let resource = Self(Arc::new(OnceLock::new()));
        let target = Arc::downgrade(&resource.0);
        (resource, move |value| DocumentResourceCompletion {
            owner,
            target,
            value,
        })
    }

    pub(crate) fn get(&self) -> Option<&T> {
        self.0.get()
    }

    pub(crate) fn same_resource(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> DocumentResourceCompletion<T> {
    /// Called by the Page executor after validating the root and local
    /// Document. A discarded load must never wake its replacement.
    pub(crate) fn deliver(self) -> Option<DocumentResource<T>> {
        let target = self.target.upgrade()?;
        target.set(self.value).ok()?;
        Some(DocumentResource(target))
    }
}
