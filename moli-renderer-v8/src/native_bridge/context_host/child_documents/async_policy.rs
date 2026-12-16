use super::super::{ChildBrowsingContextBootstrap, PageScriptHost};
use crate::document_runtime::DomHandle;
use url::Url;

impl PageScriptHost {
    pub(crate) fn child_navigation_url_is_handled(&self, url: &Url) -> bool {
        self.child_document_url_requires_async_load(url)
            || matches!(url.scheme(), "blob" | "data" | "javascript")
            || moli_url::is_about_blank(url)
            || moli_url::is_about_srcdoc(url)
    }

    pub(in crate::native_bridge::context_host::child_documents) fn child_document_url_requires_async_load(
        &self,
        url: &Url,
    ) -> bool {
        matches!(url.scheme(), "http" | "https" | "file")
    }

    pub(in crate::native_bridge::context_host::child_documents) fn child_document_bootstrap_requires_async_load(
        &self,
        bootstrap: &ChildBrowsingContextBootstrap,
    ) -> bool {
        match bootstrap {
            ChildBrowsingContextBootstrap::Url(url)
                if self.child_document_url_requires_async_load(url) =>
            {
                true
            }
            ChildBrowsingContextBootstrap::Request(_) => true,
            _ => false,
        }
    }

    pub(crate) fn child_browsing_context_attribute_bootstrap_requires_async_load(
        &self,
        handle: DomHandle,
    ) -> bool {
        self.child_browsing_contexts
            .get(&handle)
            .is_some_and(|entry| {
                self.child_document_bootstrap_requires_async_load(entry.attribute_bootstrap())
            })
    }
}
