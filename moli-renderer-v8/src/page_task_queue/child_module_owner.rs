use crate::{
    frame_owner_model::{FrameDocumentTaskOwner, FrameRealmId},
    runtime::RendererDocumentToken,
};

/// Exact child Document and realm captured with a module completion task.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RendererPageChildModuleOwner {
    root_document: RendererDocumentToken,
    document_owner: FrameDocumentTaskOwner,
    realm_id: FrameRealmId,
}

impl RendererPageChildModuleOwner {
    pub(crate) const fn new(
        root_document: RendererDocumentToken,
        document_owner: FrameDocumentTaskOwner,
        realm_id: FrameRealmId,
    ) -> Self {
        Self {
            root_document,
            document_owner,
            realm_id,
        }
    }

    pub(crate) const fn root_document(self) -> RendererDocumentToken {
        self.root_document
    }

    pub(crate) const fn document_owner(self) -> FrameDocumentTaskOwner {
        self.document_owner
    }

    pub(crate) const fn realm_id(self) -> FrameRealmId {
        self.realm_id
    }
}
