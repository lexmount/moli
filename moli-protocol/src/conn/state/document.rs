use crate::domains::{
    audits_output_state::TargetAuditsStorageState, console_output_state::TargetConsoleOutputState,
    log_output_state::TargetLogStorageState, observable_output::TargetRuntimeObservableState,
};

use super::identity::URL_BASE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TargetInitialEmptyDocumentCreator {
    target_id: String,
    security_origin: String,
    secure_context_type: String,
}

impl TargetInitialEmptyDocumentCreator {
    pub(crate) fn new(
        target_id: String,
        security_origin: String,
        secure_context_type: String,
    ) -> Self {
        Self {
            target_id,
            security_origin,
            secure_context_type,
        }
    }

    pub(crate) fn target_id(&self) -> &str {
        &self.target_id
    }

    pub(crate) fn security_origin(&self) -> &str {
        &self.security_origin
    }

    pub(crate) fn secure_context_type(&self) -> &str {
        &self.secure_context_type
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TargetInitialEmptyDocumentState {
    target_id: String,
    loader_id: String,
    creator: Option<TargetInitialEmptyDocumentCreator>,
    storage_key: Option<moli_storage_key::MoliStorageKey>,
    materialized: bool,
    exited: bool,
}

impl TargetInitialEmptyDocumentState {
    fn new(
        target_id: String,
        creator: Option<TargetInitialEmptyDocumentCreator>,
        storage_key: Option<moli_storage_key::MoliStorageKey>,
    ) -> Self {
        let loader_id = format!("LID-INITIAL-{target_id}");
        Self {
            target_id,
            loader_id,
            creator,
            storage_key,
            materialized: false,
            exited: false,
        }
    }

    pub(crate) fn target_id(&self) -> &str {
        &self.target_id
    }

    pub(crate) fn loader_id(&self) -> &str {
        &self.loader_id
    }

    pub(crate) fn creator(&self) -> Option<&TargetInitialEmptyDocumentCreator> {
        self.creator.as_ref()
    }

    pub(crate) fn storage_key(&self) -> Option<&moli_storage_key::MoliStorageKey> {
        self.storage_key.as_ref()
    }

    pub(crate) fn materialized(&self) -> bool {
        self.materialized
    }

    pub(crate) fn exited(&self) -> bool {
        self.exited
    }

    pub(crate) fn is_on_initial_empty_document(&self) -> bool {
        !self.exited
    }

    fn mark_materialized(&mut self) {
        if !self.exited {
            self.materialized = true;
        }
    }

    fn mark_exited(&mut self) {
        self.exited = true;
    }
}

/// Browser-side address of the current root Document. A network error
/// Document keeps the unreachable navigation URL here and its own URL in
/// the Renderer.
#[derive(Debug, Clone)]
struct TargetCommittedDocumentAddress {
    url: url::Url,
    is_error_document: bool,
}

/// Browser-side state associated with the current root Document.
#[derive(Debug, Default)]
pub(crate) struct TargetDocumentState {
    pub(crate) initial_empty_document: Option<TargetInitialEmptyDocumentState>,
    address: Option<TargetCommittedDocumentAddress>,
    pub(crate) title: Option<String>,
    pub(crate) security: TargetDocumentSecurityContext,
    empty_display_title: std::sync::OnceLock<String>,
    pub(crate) runtime_observable_state: TargetRuntimeObservableState,
    pub(crate) console_output_state: TargetConsoleOutputState,
    pub(crate) audits_storage_state: TargetAuditsStorageState,
    pub(crate) log_storage_state: TargetLogStorageState,
    pub(crate) frame_index: crate::frame_index::FrameIndex,
    // Provenance of the index, including child output that precedes Page adoption.
    frame_index_document: Option<moli_core::RendererDocumentLifecycleIdentity>,
}

impl TargetDocumentState {
    pub(super) fn with_security(security: TargetDocumentSecurityContext) -> Self {
        Self {
            security,
            ..Self::default()
        }
    }

    pub(crate) fn commit_url(&mut self, url: url::Url, is_error_document: bool) {
        self.address = Some(TargetCommittedDocumentAddress {
            url,
            is_error_document,
        });
    }

    pub(crate) fn committed_url(&self) -> Option<&url::Url> {
        self.address.as_ref().map(|address| &address.url)
    }

    pub(crate) fn fragment_source_url(&self) -> Option<&url::Url> {
        let address = self.address.as_ref()?;
        (!address.is_error_document).then_some(&address.url)
    }

    pub(super) fn record_same_document_url(&mut self, url: &url::Url) {
        if let Some(address) = self
            .address
            .as_mut()
            .filter(|address| !address.is_error_document)
        {
            address.url.clone_from(url);
        }
    }

    pub(crate) fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub(crate) fn display_title(&self, title: String, url: &str) -> String {
        if !title.is_empty()
            || !url::Url::parse(url).is_ok_and(|url| moli_url::is_about_blank(&url))
        {
            return title;
        }
        // Chromium's NavigationEntry caches its URL fallback separately from
        // document.title. Same-document URL changes preserve that label until
        // a title change or a new document invalidates it.
        self.empty_display_title
            .get_or_init(|| url.to_owned())
            .clone()
    }

    pub(crate) fn commit_title(&mut self, title: String) -> bool {
        let changed = self.title.as_deref().unwrap_or_default() != title;
        if changed {
            self.empty_display_title.take();
        }
        self.title = Some(title);
        changed
    }

    pub(crate) fn begin_initial_empty_document(
        &mut self,
        target_id: String,
        creator: Option<TargetInitialEmptyDocumentCreator>,
        storage_key: Option<moli_storage_key::MoliStorageKey>,
    ) {
        self.initial_empty_document = Some(TargetInitialEmptyDocumentState::new(
            target_id,
            creator,
            storage_key,
        ));
    }

    pub(in crate::conn) fn clear_display_title(&mut self) {
        self.empty_display_title.take();
    }

    pub(crate) fn mark_initial_empty_document_materialized(&mut self) {
        if let Some(state) = self.initial_empty_document.as_mut() {
            state.mark_materialized();
        }
    }

    pub(crate) fn mark_initial_empty_document_exited(&mut self) {
        if let Some(state) = self.initial_empty_document.as_mut() {
            state.mark_exited();
        }
    }

    pub(crate) fn initial_empty_document_state(&self) -> Option<&TargetInitialEmptyDocumentState> {
        self.initial_empty_document.as_ref()
    }

    pub(crate) fn initial_empty_document_url_if_current(&self) -> Option<&url::Url> {
        self.initial_empty_document_state()
            .filter(|state| state.is_on_initial_empty_document())
            .and(self.address.as_ref())
            .map(|document| &document.url)
    }

    pub(crate) fn initial_empty_document_loader_id_if_current(&self) -> Option<&str> {
        self.initial_empty_document_state()
            .filter(|state| state.is_on_initial_empty_document())
            .map(TargetInitialEmptyDocumentState::loader_id)
    }

    pub(crate) fn initial_empty_document_storage_key_if_current(
        &self,
    ) -> Option<&moli_storage_key::MoliStorageKey> {
        self.initial_empty_document_state()
            .filter(|state| state.is_on_initial_empty_document())
            .and_then(TargetInitialEmptyDocumentState::storage_key)
    }

    pub(crate) fn is_on_initial_empty_document(&self) -> Option<bool> {
        self.initial_empty_document_state()
            .map(TargetInitialEmptyDocumentState::is_on_initial_empty_document)
    }

    pub(crate) fn can_install_current_initial_empty_document_page(&self) -> bool {
        self.initial_empty_document_state()
            .is_none_or(TargetInitialEmptyDocumentState::is_on_initial_empty_document)
    }

    pub(crate) fn has_materialized_current_initial_empty_document(&self) -> bool {
        self.initial_empty_document_state()
            .is_some_and(|state| state.is_on_initial_empty_document() && state.materialized())
    }

    pub(crate) fn reset_for_document(
        &mut self,
        document: Option<moli_core::RendererDocumentLifecycleIdentity>,
    ) {
        self.title = None;
        self.clear_observable_output_state();
        if document.is_none() || document != self.frame_index_document {
            self.clear_attached_child_frame_ids();
        }
    }

    pub(crate) fn clear_observable_output_state(&mut self) {
        self.runtime_observable_state.clear();
        self.console_output_state.clear();
        self.audits_storage_state.reset_for_new_document();
        self.log_storage_state.reset_for_new_document();
    }

    pub(in crate::conn) fn is_default(&self) -> bool {
        self.initial_empty_document.is_none()
            && self.title.is_none()
            && self.runtime_observable_state == TargetRuntimeObservableState::default()
            && self.console_output_state == TargetConsoleOutputState::default()
            && self.log_storage_state.is_empty()
            && self.frame_index.is_empty()
    }

    pub(crate) fn has_attached_child_frame_id(&self, frame_id: &str) -> bool {
        self.frame_index.get(frame_id).is_some()
    }

    pub(crate) fn clear_attached_child_frame_ids(&mut self) {
        self.frame_index.clear();
        self.frame_index_document = None;
    }

    pub(crate) fn observe_frame_index_document(
        &mut self,
        document: moli_core::RendererDocumentLifecycleIdentity,
    ) {
        if self.frame_index_document.is_some_and(|old| old != document) {
            self.frame_index.clear();
        }
        self.frame_index_document = Some(document);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TargetDocumentSecurityContext {
    security_origin: String,
    secure_context_type: String,
}

impl TargetDocumentSecurityContext {
    pub(crate) fn new(security_origin: String, secure_context_type: String) -> Self {
        Self {
            security_origin,
            secure_context_type,
        }
    }

    pub(crate) fn new_tab() -> Self {
        Self::new(URL_BASE.into(), "Secure".into())
    }

    pub(crate) fn for_document_url(url: &url::Url) -> Self {
        if moli_url::is_about_blank(url) || url.as_str() == URL_BASE {
            return Self::new_tab();
        }
        let security_origin = moli_url::origin_ascii_serialization(url);
        let secure_context_type = if moli_url::is_potentially_trustworthy_url(url) {
            "Secure"
        } else {
            "InsecureScheme"
        };
        Self::new(security_origin, secure_context_type.into())
    }

    pub(crate) fn security_origin(&self) -> &str {
        &self.security_origin
    }

    pub(crate) fn secure_context_type(&self) -> &str {
        &self.secure_context_type
    }

    #[cfg(test)]
    pub(crate) fn set_security_origin(&mut self, security_origin: String) {
        self.security_origin = security_origin;
    }

    #[cfg(test)]
    pub(crate) fn set_secure_context_type(&mut self, secure_context_type: String) {
        self.secure_context_type = secure_context_type;
    }
}

impl Default for TargetDocumentSecurityContext {
    fn default() -> Self {
        Self::new_tab()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_security_for_url_derives_origin_for_real_urls() {
        let identity = TargetDocumentSecurityContext::for_document_url(
            &url::Url::parse("http://example.test/path").unwrap(),
        );
        assert_eq!(identity.security_origin(), "http://example.test");
        assert_eq!(identity.secure_context_type(), "InsecureScheme");
    }

    #[test]
    fn document_security_for_url_keeps_initial_origin_for_about_blank() {
        let identity = TargetDocumentSecurityContext::for_document_url(
            &url::Url::parse("about:blank").unwrap(),
        );
        assert_eq!(identity.security_origin(), URL_BASE);
        assert_eq!(identity.secure_context_type(), "Secure");
    }
}
