use std::{cell::RefCell, collections::HashMap};

use crate::document_runtime::DomHandle;

/// URL resolution belongs to the document style world. CSP admission lives
/// on the attribute source so it survives adoption and style-world retirement.
#[derive(Debug, Default)]
pub(in crate::style_engine) struct InlineStyleMetadataStore {
    base_urls: RefCell<HashMap<DomHandle, url::Url>>,
}

impl InlineStyleMetadataStore {
    pub(in crate::style_engine) fn ensure_base_url(&self, handle: DomHandle, base_url: url::Url) {
        self.base_urls
            .borrow_mut()
            .entry(handle)
            .or_insert(base_url);
    }

    pub(in crate::style_engine) fn set_base_url(&self, handle: DomHandle, base_url: url::Url) {
        self.base_urls.borrow_mut().insert(handle, base_url);
    }

    pub(in crate::style_engine) fn base_url(&self, handle: DomHandle) -> Option<url::Url> {
        self.base_urls.borrow().get(&handle).cloned()
    }

    pub(in crate::style_engine) fn take(&self, handle: DomHandle) -> Option<url::Url> {
        self.base_urls.borrow_mut().remove(&handle)
    }

    pub(in crate::style_engine) fn clear_all(&self) {
        self.base_urls.borrow_mut().clear();
    }

    #[cfg(test)]
    pub(in crate::style_engine) fn len(&self) -> usize {
        self.base_urls.borrow().len()
    }
}
