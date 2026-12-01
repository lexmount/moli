use moli_cookie_jar::{
    BrowserCookieFacadeContext, BrowserCookieFacadeOverrides, CookieStoreError,
    SharedBrowserCookieStore,
};
use url::Url;

use super::DocumentRuntime;

impl DocumentRuntime {
    fn document_cookie_store(&self) -> Option<SharedBrowserCookieStore> {
        let binding = self.resource_loader_binding.as_ref()?;
        binding.registry.cookie_store(binding.owner)
    }

    pub(crate) fn cookie_for_url(&self, url: &Url) -> Result<String, CookieStoreError> {
        let store = self.document_cookie_store();
        self.cookie_facade.cookie_for_url(store.as_ref(), url)
    }

    pub(crate) fn set_cookie_for_url(
        &mut self,
        url: &Url,
        cookie: &str,
    ) -> Result<(), CookieStoreError> {
        let store = self.document_cookie_store();
        self.cookie_facade
            .set_cookie_for_url(store.as_ref(), url, cookie)
    }

    pub(crate) fn browser_cookie_enabled(&self) -> bool {
        self.cookie_facade
            .browser_cookie_enabled(self.document_cookie_store().is_some())
    }

    pub(crate) fn cookie_browser_context(&self) -> BrowserCookieFacadeContext {
        self.cookie_facade.cookie_browser_context()
    }

    pub(crate) fn invalidate_document_cookie_cache(&mut self) {
        self.cookie_facade.invalidate_cookie_cache();
    }

    pub(crate) fn apply_document_cookie_facade_overrides(
        &mut self,
        overrides: &BrowserCookieFacadeOverrides,
    ) {
        self.cookie_facade.apply_cookie_facade_overrides(overrides);
    }

    pub(crate) fn clear_document_cookie_facade_overrides(&mut self) {
        self.cookie_facade.clear_cookie_facade_overrides();
    }

    pub(crate) fn document_cookie_telemetry_snapshot(
        &self,
    ) -> crate::DocumentCookieFacadeTelemetrySnapshot {
        self.cookie_facade.document_cookie_telemetry_snapshot()
    }

    pub(crate) fn document_cookie_owner_snapshot(&self) -> crate::DocumentCookieOwnerSnapshot {
        let store = self.document_cookie_store();
        self.cookie_facade
            .document_cookie_owner_snapshot_for_url(store.as_ref(), self.document_url())
    }
}
