use super::PageScriptHost;
use crate::document_runtime::DomHandle;
use crate::dom::native::{
    HtmlEmbeddedDocument, HtmlEmbeddedDocumentProvider, HtmlSerializationError,
    HtmlSerializationPolicy,
};
use std::borrow::Cow;

impl HtmlEmbeddedDocumentProvider for PageScriptHost {
    fn sole_owner(&self) -> Option<DomHandle> {
        if self.child_browsing_context_document_handles.len() != 1 {
            return None;
        }
        self.child_browsing_context_document_handles
            .keys()
            .next()
            .copied()
    }

    fn embedded_document(&self, owner: DomHandle) -> Option<HtmlEmbeddedDocument<'_>> {
        if !self.is_child_browsing_context_host_handle(owner) {
            return None;
        }
        let document = self.child_browsing_context_document_handle(owner)?;
        if !self.child_browsing_context_host_is_active(owner) {
            return None;
        }
        let (current_document, url) = self.frame_owner_store.current_child_document(owner)?;
        if document != current_document
            || !self
                .dom_host()
                .node(current_document)
                .is_some_and(crate::dom::native::Node::is_document)
        {
            return None;
        }
        Some(HtmlEmbeddedDocument {
            document: current_document,
            url: Cow::Borrowed(url.as_str()),
        })
    }
}

impl PageScriptHost {
    /// Multi-pass exports can validate the registered owners once, before
    /// traversing the DOM. Keep the same live-document check as the HTML writer.
    pub(crate) fn embedded_document_handles_for_export(
        &self,
    ) -> std::collections::HashMap<DomHandle, DomHandle> {
        self.child_browsing_context_document_handles
            .keys()
            .filter_map(|&owner| Some((owner, self.embedded_document(owner)?.document)))
            .collect()
    }

    pub(crate) fn document_markup_for_export(
        &self,
        document: DomHandle,
        policy: Option<&dyn HtmlSerializationPolicy>,
        with_frames: bool,
        max_bytes: Option<usize>,
    ) -> Result<String, HtmlSerializationError> {
        let scripting = |node| self.node_document_scripting_enabled(node);
        self.dom_host().get_html_for_export(
            document,
            &scripting,
            policy,
            (with_frames && !self.child_browsing_context_document_handles.is_empty())
                .then_some(self as &dyn HtmlEmbeddedDocumentProvider),
            max_bytes,
        )
    }
}
