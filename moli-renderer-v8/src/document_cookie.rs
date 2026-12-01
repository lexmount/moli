use std::cell::{Cell, RefCell};

use moli_cookie_jar::{
    BrowserCookieFacadeContext, BrowserCookieFacadeContextOverrides, BrowserCookieFacadeOverrides,
    BrowserCookieStorageAccessStatus, SharedBrowserCookieStore,
    StoredCookieBrowserContextValueSource, StoredCookieExclusionReason, StoredCookieFacadeStatus,
    StoredCookieSetRejectionReason, StoredCookieSetReport, StoredCookieSetStatus,
};
use url::Url;

use crate::DocumentCookieBrowserContextSnapshot;

#[derive(Debug, Clone, PartialEq, Eq)]
struct DocumentCookieCacheEntry {
    url: Url,
    cookie_string: String,
    generation: u64,
    facade_generation: u64,
}

/// The document-local policy, cache, and diagnostics for the browser's cookie store.
#[derive(Debug)]
pub(super) struct DocumentCookieFacade {
    cache: RefCell<Option<DocumentCookieCacheEntry>>,
    view_generation: u64,
    cookies_enabled: bool,
    browser_context: DocumentCookieBrowserContextState,
    telemetry: DocumentCookieFacadeTelemetry,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct DocumentCookieFacadeTelemetry {
    first_operation: Cell<Option<DocumentCookieFirstOperation>>,
    last_cache_lookup_result: Cell<Option<DocumentCookieCacheLookupResult>>,
    last_cookie_access_was_set: Cell<Option<bool>>,
    cache_hits: Cell<u64>,
    store_reads: Cell<u64>,
    blocked_reads: Cell<u64>,
    unavailable_reads: Cell<u64>,
    applied_writes: Cell<u64>,
    rejected_writes: Cell<u64>,
    facade_blocked_writes: Cell<u64>,
}

impl DocumentCookieFacadeTelemetry {
    fn snapshot(&self) -> DocumentCookieFacadeTelemetrySnapshot {
        DocumentCookieFacadeTelemetrySnapshot {
            first_operation: self.first_operation.get(),
            last_cache_lookup_result: self.last_cache_lookup_result.get(),
            last_operation_was_set: self.last_cookie_access_was_set.get(),
            cache_hits: self.cache_hits.get(),
            store_reads: self.store_reads.get(),
            blocked_reads: self.blocked_reads.get(),
            unavailable_reads: self.unavailable_reads.get(),
            applied_writes: self.applied_writes.get(),
            rejected_writes: self.rejected_writes.get(),
            facade_blocked_writes: self.facade_blocked_writes.get(),
        }
    }

    fn bump(cell: &Cell<u64>) {
        cell.set(cell.get().wrapping_add(1));
    }

    fn record_first_operation(&self, operation: DocumentCookieFirstOperation) {
        if self.first_operation.get().is_none() {
            self.first_operation.set(Some(operation));
        }
    }

    fn record_cookie_enabled_probe(&self) {
        self.record_first_operation(DocumentCookieFirstOperation::CookiesEnabled);
    }

    fn record_cache_lookup(&self, was_hit: bool) {
        self.record_first_operation(DocumentCookieFirstOperation::Get);
        let result = match (was_hit, self.last_cookie_access_was_set.get()) {
            (false, None) => DocumentCookieCacheLookupResult::CacheMissFirstAccess,
            (false, Some(false)) => DocumentCookieCacheLookupResult::CacheMissAfterGet,
            (false, Some(true)) => DocumentCookieCacheLookupResult::CacheMissAfterSet,
            (true, Some(false) | None) => DocumentCookieCacheLookupResult::CacheHitAfterGet,
            (true, Some(true)) => DocumentCookieCacheLookupResult::CacheHitAfterSet,
        };
        self.last_cache_lookup_result.set(Some(result));
        self.last_cookie_access_was_set.set(Some(false));
    }

    fn record_cache_hit(&self) {
        self.record_cache_lookup(true);
        Self::bump(&self.cache_hits);
    }

    fn record_store_read(&self) {
        self.record_cache_lookup(false);
        Self::bump(&self.store_reads);
    }

    fn record_blocked_read(&self) {
        self.record_first_operation(DocumentCookieFirstOperation::Get);
        self.last_cookie_access_was_set.set(Some(false));
        Self::bump(&self.blocked_reads);
    }

    fn record_unavailable_read(&self) {
        self.record_first_operation(DocumentCookieFirstOperation::Get);
        self.last_cookie_access_was_set.set(Some(false));
        Self::bump(&self.unavailable_reads);
    }

    fn record_applied_write(&self) {
        self.record_first_operation(DocumentCookieFirstOperation::Set);
        self.last_cookie_access_was_set.set(Some(true));
        Self::bump(&self.applied_writes);
    }

    fn record_rejected_write(&self) {
        self.record_first_operation(DocumentCookieFirstOperation::Set);
        self.last_cookie_access_was_set.set(Some(true));
        Self::bump(&self.rejected_writes);
    }

    fn record_facade_blocked_write(&self) {
        Self::bump(&self.facade_blocked_writes);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DocumentCookieBrowserContextState {
    default_url: Url,
    site_for_cookies_override: Option<Url>,
    top_frame_origin_override: Option<Url>,
    storage_access_override: Option<BrowserCookieStorageAccessStatus>,
}

impl DocumentCookieBrowserContextState {
    fn new(default_url: Url) -> Self {
        Self {
            default_url,
            site_for_cookies_override: None,
            top_frame_origin_override: None,
            storage_access_override: None,
        }
    }

    fn effective_context(&self) -> BrowserCookieFacadeContext {
        BrowserCookieFacadeContext::default()
            .with_site_for_cookies_url(
                self.site_for_cookies_override
                    .as_ref()
                    .unwrap_or(&self.default_url),
            )
            .with_top_frame_origin_url(
                self.top_frame_origin_override
                    .as_ref()
                    .unwrap_or(&self.default_url),
            )
            .with_storage_access_status(
                self.storage_access_override
                    .unwrap_or(BrowserCookieStorageAccessStatus::None),
            )
    }

    fn site_for_cookies_source(&self) -> StoredCookieBrowserContextValueSource {
        if self.site_for_cookies_override.is_some() {
            StoredCookieBrowserContextValueSource::FacadeOverride
        } else {
            StoredCookieBrowserContextValueSource::FacadeDefault
        }
    }

    fn top_frame_origin_source(&self) -> StoredCookieBrowserContextValueSource {
        if self.top_frame_origin_override.is_some() {
            StoredCookieBrowserContextValueSource::FacadeOverride
        } else {
            StoredCookieBrowserContextValueSource::FacadeDefault
        }
    }

    fn storage_access_source(&self) -> StoredCookieBrowserContextValueSource {
        if self.storage_access_override.is_some() {
            StoredCookieBrowserContextValueSource::FacadeOverride
        } else {
            StoredCookieBrowserContextValueSource::FacadeDefault
        }
    }

    fn clear_overrides(&mut self) -> bool {
        let changed = self.site_for_cookies_override.is_some()
            || self.top_frame_origin_override.is_some()
            || self.storage_access_override.is_some();
        if changed {
            self.site_for_cookies_override = None;
            self.top_frame_origin_override = None;
            self.storage_access_override = None;
        }
        changed
    }

    fn apply_overrides(&mut self, overrides: &BrowserCookieFacadeContextOverrides) -> bool {
        let previous = (
            self.site_for_cookies_override.clone(),
            self.top_frame_origin_override.clone(),
            self.storage_access_override,
        );
        self.site_for_cookies_override = overrides.site_for_cookies_url.clone();
        self.top_frame_origin_override = overrides.top_frame_origin_url.clone();
        self.storage_access_override = overrides.storage_access_status;
        previous
            != (
                self.site_for_cookies_override.clone(),
                self.top_frame_origin_override.clone(),
                self.storage_access_override,
            )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DocumentCookieReadSource {
    Disabled,
    StoreUnavailable,
    Store,
    Cache,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DocumentCookieReadResult {
    pub(super) value: String,
    pub(super) source: DocumentCookieReadSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DocumentCookieSetOutcome {
    Disabled,
    StoreUnavailable,
    Applied,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DocumentCookieSetResult {
    pub(super) outcome: DocumentCookieSetOutcome,
    pub(super) report: Option<StoredCookieSetReport>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentCookieCapabilitySnapshot {
    pub cookies_enabled_preference: bool,
    pub facade_status: StoredCookieFacadeStatus,
    pub view_generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentCookieCacheStatus {
    NoEntry,
    Reusable,
    PolicyBlocked,
    StoreUnavailable,
    UrlMismatch,
    StoreGenerationMismatch,
    FacadeGenerationMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentCookieCacheSnapshot {
    pub status: DocumentCookieCacheStatus,
    pub cached_url: Option<Url>,
    pub cached_store_generation: Option<u64>,
    pub current_store_generation: Option<u64>,
    pub cached_facade_generation: Option<u64>,
    pub current_facade_generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentCookieFirstOperation {
    Get,
    Set,
    CookiesEnabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentCookieCacheLookupResult {
    CacheMissFirstAccess,
    CacheHitAfterGet,
    CacheHitAfterSet,
    CacheMissAfterGet,
    CacheMissAfterSet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentCookieFacadeTelemetrySnapshot {
    pub first_operation: Option<DocumentCookieFirstOperation>,
    pub last_cache_lookup_result: Option<DocumentCookieCacheLookupResult>,
    pub last_operation_was_set: Option<bool>,
    pub cache_hits: u64,
    pub store_reads: u64,
    pub blocked_reads: u64,
    pub unavailable_reads: u64,
    pub applied_writes: u64,
    pub rejected_writes: u64,
    pub facade_blocked_writes: u64,
}

impl DocumentCookieFacade {
    pub(super) fn new(document_url: Url) -> Self {
        Self {
            cache: RefCell::new(None),
            view_generation: 0,
            cookies_enabled: true,
            browser_context: DocumentCookieBrowserContextState::new(document_url),
            telemetry: DocumentCookieFacadeTelemetry::default(),
        }
    }

    pub(super) fn cookie_for_url(
        &self,
        store: Option<&SharedBrowserCookieStore>,
        url: &Url,
    ) -> Result<String, moli_cookie_jar::CookieStoreError> {
        Ok(self.cookie_read_result_for_url(store, url)?.value)
    }

    fn cookie_read_result_for_url(
        &self,
        store: Option<&SharedBrowserCookieStore>,
        url: &Url,
    ) -> Result<DocumentCookieReadResult, moli_cookie_jar::CookieStoreError> {
        if !self.cookies_enabled {
            self.telemetry.record_blocked_read();
            return Ok(DocumentCookieReadResult {
                value: String::new(),
                source: DocumentCookieReadSource::Disabled,
            });
        }
        let Some(cookie_store) = store else {
            self.telemetry.record_unavailable_read();
            return Ok(DocumentCookieReadResult {
                value: String::new(),
                source: DocumentCookieReadSource::StoreUnavailable,
            });
        };
        let mut cookie_store = cookie_store.lock()?;
        cookie_store.purge_expired();
        let generation = cookie_store.document_cookie_generation();
        if let Some(cache) = self.cache.borrow().as_ref()
            && cache.url == *url
            && cache.generation == generation
            && cache.facade_generation == self.view_generation
        {
            self.telemetry.record_cache_hit();
            return Ok(DocumentCookieReadResult {
                value: cache.cookie_string.clone(),
                source: DocumentCookieReadSource::Cache,
            });
        }
        let cookie_string =
            cookie_store.document_cookie_with_context(url, &self.cookie_browser_context());
        *self.cache.borrow_mut() = Some(DocumentCookieCacheEntry {
            url: url.clone(),
            cookie_string: cookie_string.clone(),
            generation,
            facade_generation: self.view_generation,
        });
        self.telemetry.record_store_read();
        Ok(DocumentCookieReadResult {
            value: cookie_string,
            source: DocumentCookieReadSource::Store,
        })
    }

    pub(super) fn browser_cookie_enabled(&self, store_available: bool) -> bool {
        self.telemetry.record_cookie_enabled_probe();
        self.document_cookie_capability_snapshot(store_available)
            .facade_status
            .cookie_access_enabled
    }

    pub(super) fn set_cookie_for_url(
        &mut self,
        store: Option<&SharedBrowserCookieStore>,
        url: &Url,
        cookie: &str,
    ) -> Result<(), moli_cookie_jar::CookieStoreError> {
        self.set_cookie_with_result_for_url(store, url, cookie)?;
        Ok(())
    }

    fn set_cookie_with_result_for_url(
        &mut self,
        store: Option<&SharedBrowserCookieStore>,
        url: &Url,
        cookie: &str,
    ) -> Result<DocumentCookieSetResult, moli_cookie_jar::CookieStoreError> {
        let owner = self.document_cookie_owner_snapshot_for_url(store, url);
        if let Some(rejection_reason) = owner.write_capability.primary_rejection_reason {
            self.telemetry.record_rejected_write();
            self.telemetry.record_facade_blocked_write();
            return Ok(DocumentCookieSetResult {
                outcome: match rejection_reason {
                    StoredCookieSetRejectionReason::CookiesDisabled => {
                        DocumentCookieSetOutcome::Disabled
                    }
                    StoredCookieSetRejectionReason::StoreUnavailable => {
                        DocumentCookieSetOutcome::StoreUnavailable
                    }
                    _ => DocumentCookieSetOutcome::Rejected,
                },
                report: Some(rejected_document_cookie_set_report(rejection_reason)),
            });
        }
        let Some(cookie_store) = store else {
            unreachable!(
                "document cookie owner contract marked write enabled but no backend store was attached"
            );
        };
        let report = {
            let mut cookie_store = cookie_store.lock()?;
            cookie_store.set_document_cookie_with_context_report(
                url,
                cookie,
                &self.cookie_browser_context(),
            )
        };
        if report.is_accepted() {
            self.telemetry.record_applied_write();
            self.invalidate_cookie_cache();
        } else {
            self.telemetry.record_rejected_write();
        }
        Ok(DocumentCookieSetResult {
            outcome: if report.is_accepted() {
                DocumentCookieSetOutcome::Applied
            } else {
                DocumentCookieSetOutcome::Rejected
            },
            report: Some(report),
        })
    }

    pub(super) fn document_cookie_capability_snapshot(
        &self,
        store_available: bool,
    ) -> DocumentCookieCapabilitySnapshot {
        DocumentCookieCapabilitySnapshot {
            cookies_enabled_preference: self.cookies_enabled,
            facade_status: self.document_cookie_facade_status(store_available),
            view_generation: self.view_generation,
        }
    }

    pub(super) fn document_cookie_telemetry_snapshot(
        &self,
    ) -> DocumentCookieFacadeTelemetrySnapshot {
        self.telemetry.snapshot()
    }

    pub(super) fn document_cookie_browser_context_snapshot(
        &self,
    ) -> DocumentCookieBrowserContextSnapshot {
        let browser_context = self.cookie_browser_context();
        let sources = &self.browser_context;
        DocumentCookieBrowserContextSnapshot {
            site_for_cookies_url: browser_context.site_for_cookies_url,
            site_for_cookies_source: sources.site_for_cookies_source(),
            top_frame_origin_url: browser_context.top_frame_origin_url,
            top_frame_origin_source: sources.top_frame_origin_source(),
            storage_access_status: browser_context.storage_access_status,
            storage_access_source: sources.storage_access_source(),
        }
    }

    pub(super) fn document_cookie_cache_snapshot_for_url(
        &self,
        store: Option<&SharedBrowserCookieStore>,
        url: &Url,
    ) -> DocumentCookieCacheSnapshot {
        let current_facade_generation = self.view_generation;
        let cache = self.cache.borrow();
        let cached_url = cache.as_ref().map(|entry| entry.url.clone());
        let cached_store_generation = cache.as_ref().map(|entry| entry.generation);
        let cached_facade_generation = cache.as_ref().map(|entry| entry.facade_generation);

        if !self.cookies_enabled {
            return DocumentCookieCacheSnapshot {
                status: DocumentCookieCacheStatus::PolicyBlocked,
                cached_url,
                cached_store_generation,
                current_store_generation: store
                    .and_then(|store| store.lock_if_initialized())
                    .and_then(Result::ok)
                    .map(|store| store.document_cookie_generation()),
                cached_facade_generation,
                current_facade_generation,
            };
        }

        let Some(cookie_store) = store else {
            return DocumentCookieCacheSnapshot {
                status: DocumentCookieCacheStatus::StoreUnavailable,
                cached_url,
                cached_store_generation,
                current_store_generation: None,
                cached_facade_generation,
                current_facade_generation,
            };
        };
        let initialized = cookie_store.lock_if_initialized();
        let missing_status = if initialized.is_none() {
            DocumentCookieCacheStatus::NoEntry
        } else {
            DocumentCookieCacheStatus::StoreUnavailable
        };
        let Some(Ok(mut cookie_store)) = initialized else {
            return DocumentCookieCacheSnapshot {
                status: missing_status,
                cached_url,
                cached_store_generation,
                current_store_generation: None,
                cached_facade_generation,
                current_facade_generation,
            };
        };
        cookie_store.purge_expired();
        let current_store_generation = Some(cookie_store.document_cookie_generation());

        let Some(cache) = cache.as_ref() else {
            return DocumentCookieCacheSnapshot {
                status: DocumentCookieCacheStatus::NoEntry,
                cached_url: None,
                cached_store_generation: None,
                current_store_generation,
                cached_facade_generation: None,
                current_facade_generation,
            };
        };
        let current_store_generation_value = cookie_store.document_cookie_generation();

        let status = if cache.url != *url {
            DocumentCookieCacheStatus::UrlMismatch
        } else if cache.generation != current_store_generation_value {
            DocumentCookieCacheStatus::StoreGenerationMismatch
        } else if cache.facade_generation != current_facade_generation {
            DocumentCookieCacheStatus::FacadeGenerationMismatch
        } else {
            DocumentCookieCacheStatus::Reusable
        };

        DocumentCookieCacheSnapshot {
            status,
            cached_url: Some(cache.url.clone()),
            cached_store_generation: Some(cache.generation),
            current_store_generation,
            cached_facade_generation: Some(cache.facade_generation),
            current_facade_generation,
        }
    }

    pub(super) fn apply_cookie_facade_overrides(
        &mut self,
        overrides: &BrowserCookieFacadeOverrides,
    ) {
        let mut changed = self
            .browser_context
            .apply_overrides(&overrides.browser_context_overrides());
        if let Some(enabled) = overrides.cookies_enabled
            && self.cookies_enabled != enabled
        {
            self.cookies_enabled = enabled;
            changed = true;
        }
        if changed {
            self.invalidate_cookie_cache();
        }
    }

    pub(super) fn clear_cookie_facade_overrides(&mut self) {
        let changed = self.browser_context.clear_overrides() || !self.cookies_enabled;
        self.cookies_enabled = true;
        if changed {
            self.invalidate_cookie_cache();
        }
    }

    pub(super) fn invalidate_cookie_cache(&mut self) {
        // Policy and backend changes have their own cache generation.
        self.view_generation = self.view_generation.wrapping_add(1);
        *self.cache.get_mut() = None;
    }

    fn document_cookie_facade_status(&self, store_available: bool) -> StoredCookieFacadeStatus {
        let mut blocked_reasons = Vec::new();
        if !store_available {
            blocked_reasons.push(StoredCookieExclusionReason::StoreUnavailable);
        }
        if !self.cookies_enabled {
            blocked_reasons.push(StoredCookieExclusionReason::CookiesDisabled);
        }

        StoredCookieFacadeStatus {
            cookie_access_enabled: store_available && blocked_reasons.is_empty(),
            store_available,
            blocked_reasons,
        }
    }

    pub(super) fn cookie_browser_context(&self) -> BrowserCookieFacadeContext {
        self.browser_context.effective_context()
    }
}

fn rejected_document_cookie_set_report(
    rejection_reason: StoredCookieSetRejectionReason,
) -> StoredCookieSetReport {
    StoredCookieSetReport {
        status: StoredCookieSetStatus::Rejected(rejection_reason),
        rejection_reasons: vec![rejection_reason],
        warning_reasons: Vec::new(),
        effective_same_site: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_cookie_context_controls_visibility_without_blocking_the_facade() {
        let top = Url::parse("https://top.test/").unwrap();
        let child = Url::parse("https://child.test/").unwrap();
        let store = moli_cookie_jar::new_shared_browser_cookie_store();
        for url in [&top, &child] {
            store.lock().unwrap().store_response_headers(
                url,
                &[
                    (
                        "Set-Cookie".into(),
                        b"strict=1; Secure; SameSite=Strict; Path=/".to_vec(),
                    ),
                    (
                        "Set-Cookie".into(),
                        b"lax=1; Secure; SameSite=Lax; Path=/".to_vec(),
                    ),
                    (
                        "Set-Cookie".into(),
                        b"none=1; Secure; SameSite=None; Path=/".to_vec(),
                    ),
                    (
                        "Set-Cookie".into(),
                        b"secret=1; Secure; SameSite=None; HttpOnly; Path=/".to_vec(),
                    ),
                ],
            );
        }
        let mut facade = DocumentCookieFacade::new(top.clone());
        let backend = Some(&store);

        assert_eq!(
            facade.cookie_for_url(backend, &top).unwrap(),
            "strict=1; lax=1; none=1"
        );
        assert_eq!(facade.cookie_for_url(backend, &child).unwrap(), "none=1");
        assert!(
            facade
                .document_cookie_capability_snapshot(backend.is_some())
                .facade_status
                .cookie_access_enabled
        );
        assert_eq!(
            facade
                .document_cookie_cache_snapshot_for_url(backend, &child)
                .status,
            DocumentCookieCacheStatus::Reusable
        );
        assert_eq!(facade.cookie_for_url(backend, &child).unwrap(), "none=1");

        facade.apply_cookie_facade_overrides(&BrowserCookieFacadeOverrides {
            cookies_enabled: Some(false),
            ..Default::default()
        });
        assert_eq!(facade.cookie_for_url(backend, &child).unwrap(), "");
        assert_eq!(
            facade
                .document_cookie_cache_snapshot_for_url(backend, &child)
                .status,
            DocumentCookieCacheStatus::PolicyBlocked
        );
        let generation = store.lock().unwrap().document_cookie_generation();
        assert_eq!(
            facade
                .set_cookie_with_result_for_url(
                    backend,
                    &child,
                    "none=blocked; Secure; SameSite=None; Path=/"
                )
                .unwrap()
                .outcome,
            DocumentCookieSetOutcome::Disabled
        );
        assert_eq!(
            store.lock().unwrap().document_cookie_generation(),
            generation
        );

        store.lock().unwrap().store_response_headers(
            &child,
            &[(
                "Set-Cookie".into(),
                b"none=updated; Secure; SameSite=None; Path=/".to_vec(),
            )],
        );
        facade.clear_cookie_facade_overrides();
        assert_eq!(
            facade.cookie_for_url(backend, &child).unwrap(),
            "none=updated"
        );
        assert_eq!(
            facade.cookie_for_url(backend, &top).unwrap(),
            "strict=1; lax=1; none=1"
        );
    }
}
