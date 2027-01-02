use crate::document_runtime::DocumentOrigin;
use url::Url;

use crate::native_bridge::WindowDocumentOwner;

/// Captured security authority plus the live base used only for URL resolution.
#[derive(Clone, Debug)]
pub(crate) struct SubresourceRequestEnvironment {
    pub(crate) document_url: Url,
    pub(crate) base_url: Url,
    pub(crate) request_origin: moli_url::WebOrigin,
    pub(crate) frame_id: Option<String>,
}

/// Request settings captured for one exact committed Document.
#[derive(Clone, Debug)]
pub(crate) struct DocumentFetchContext {
    owner: WindowDocumentOwner,
    document_url: Url,
    base_url: Url,
    origin: DocumentOrigin,
}

impl DocumentFetchContext {
    pub(crate) fn committed(
        owner: WindowDocumentOwner,
        document_url: Url,
        base_url: Url,
        origin: DocumentOrigin,
    ) -> Self {
        Self {
            owner,
            document_url,
            base_url,
            origin,
        }
    }

    #[cfg(test)]
    pub(crate) fn new(
        owner: WindowDocumentOwner,
        document_url: Url,
        base_url: Url,
        origin: impl AsRef<str>,
    ) -> Self {
        Self::committed(
            owner,
            document_url,
            base_url,
            DocumentOrigin::resolve(Default::default(), origin.as_ref()),
        )
    }

    /// document.open() replaces the Document, retaining the Window's origin.
    pub(crate) fn for_document_open(
        self,
        owner: WindowDocumentOwner,
        document_url: Url,
        base_url: Url,
    ) -> Self {
        Self {
            owner,
            document_url,
            base_url,
            ..self
        }
    }

    pub(super) fn set_committed_origin(&mut self, origin: DocumentOrigin) {
        self.origin = origin;
    }

    pub(super) fn has_sandboxed_origin(&self) -> bool {
        matches!(self.origin, DocumentOrigin::Sandboxed)
    }

    pub(crate) fn owner(&self) -> WindowDocumentOwner {
        self.owner
    }

    pub(crate) fn document_url(&self) -> &Url {
        &self.document_url
    }

    pub(crate) fn base_url(&self) -> &Url {
        &self.base_url
    }

    pub(crate) fn origin(&self) -> &str {
        self.origin.serialized()
    }

    pub(crate) fn request_origin(&self) -> moli_url::WebOrigin {
        self.origin.web_origin().clone()
    }

    pub(crate) fn subresource_environment(
        &self,
        base_url: Url,
        frame_id: Option<String>,
    ) -> SubresourceRequestEnvironment {
        SubresourceRequestEnvironment {
            document_url: self.document_url.clone(),
            base_url,
            request_origin: self.request_origin(),
            frame_id,
        }
    }
}
