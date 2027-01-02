use std::collections::HashMap;
use std::sync::{Arc, Weak};

use indexmap::IndexMap;
use moli_core::network::SharedWebStorageStore;
use moli_core::runtime::NavigationEngine;

use super::{
    devtools_session::DevToolsSessionRegistry,
    document::{
        TargetDocumentSecurityContext, TargetDocumentState, TargetInitialEmptyDocumentCreator,
    },
    emulation::EffectiveTargetEmulationState,
    fetch::TargetFetchOwner,
    javascript_dialog::TargetJavaScriptDialogState,
    navigation::{PageNavigationHistoryEntry, TargetNavigationHistoryState},
    page_resource::TargetPageResourceStore,
    page_slot::PendingInitialNavigation,
    page_slot::TargetPageSlot,
    runtime_slot::TargetRuntimeSlot,
    session::TargetNetworkPolicyState,
    target_state::{
        TargetCrashState, TargetDocumentStartScripts, TargetWindowSurfaceGeometry,
        TargetWindowSurfaceState,
    },
};
use crate::conn::cookie_manager_surface::BrowserContextCookieManagerSurface;

/// Identifies a target host across Document replacements without retaining it.
#[derive(Clone, Debug)]
pub(crate) struct PageTargetHostIdentity(Weak<()>);

impl PartialEq for PageTargetHostIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.matches(other)
    }
}
impl Eq for PageTargetHostIdentity {}

impl PageTargetHostIdentity {
    pub(crate) fn matches(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

/// The stable owner of all state that belongs to one page target.
///
/// Selecting another page never replaces or reconstructs this object. The
/// browser context registry keeps every page host alive and records foreground
/// selection separately.
#[derive(Debug)]
pub struct PageTargetHost {
    target_id: String,
    window_identity: moli_core::page::RendererPageWindowIdentity,
    lifetime: Arc<()>,
    pub(crate) closing: bool,
    /// Complete publication that announces this host. This is a delivery
    /// predecessor, never partial completion or initialization ownership.
    pub(crate) creation_output_predecessor: Option<moli_core::RendererOutputCursor>,
    pub(crate) window_id: u32,
    navigation_engine: Option<NavigationEngine>,
    pub(crate) devtools_sessions: DevToolsSessionRegistry,
    pub(crate) javascript_dialog_state: TargetJavaScriptDialogState,
    pub(crate) network_policy: TargetNetworkPolicyState,
    pub(crate) http_proxy_override: Option<String>,
    pub(crate) http_no_proxy_override: Option<String>,
    pub(crate) tls_verify_host_override: Option<bool>,
    pub(crate) environment_owner: moli_core::ProcessEnvironmentOwner,
    pub(crate) effective_emulation_state: EffectiveTargetEmulationState,
    pub(crate) css_enabled: bool,
    pub(crate) document_cookie_manager_surface: BrowserContextCookieManagerSurface,
    pub(crate) runtime_slot: TargetRuntimeSlot,
    pub(crate) fetch_owner: TargetFetchOwner,
    pub(crate) document: TargetDocumentState,
    pub(crate) navigation_history: TargetNavigationHistoryState,
    pub(crate) preload_scripts: TargetDocumentStartScripts,
    pub(crate) page_resource_store: TargetPageResourceStore,
    pub(crate) target_crash_state: TargetCrashState,
    pub(crate) window_surface_state: TargetWindowSurfaceState,
    pub(crate) window_surface_geometry: TargetWindowSurfaceGeometry,
    session_storage_store: SharedWebStorageStore,
}

impl PageTargetHost {
    fn from_parts(
        target_id: String,
        primary_session_id: Option<String>,
        security: TargetDocumentSecurityContext,
        window_identity: moli_core::page::RendererPageWindowIdentity,
        runtime_slot: TargetRuntimeSlot,
        session_storage_store: SharedWebStorageStore,
    ) -> Self {
        let mut devtools_sessions = DevToolsSessionRegistry::default();
        if let Some(session_id) = primary_session_id {
            devtools_sessions.attach_primary(session_id);
        }
        Self {
            target_id,
            window_identity,
            lifetime: Arc::new(()),
            closing: false,
            creation_output_predecessor: None,
            window_id: 0,
            navigation_engine: None,
            devtools_sessions,
            javascript_dialog_state: TargetJavaScriptDialogState::default(),
            network_policy: TargetNetworkPolicyState::default(),
            http_proxy_override: None,
            http_no_proxy_override: None,
            tls_verify_host_override: None,
            environment_owner: Default::default(),
            effective_emulation_state: EffectiveTargetEmulationState::default(),
            css_enabled: false,
            document_cookie_manager_surface: BrowserContextCookieManagerSurface::default(),
            runtime_slot,
            fetch_owner: TargetFetchOwner::default(),
            document: TargetDocumentState::with_security(security),
            navigation_history: TargetNavigationHistoryState::default(),
            preload_scripts: TargetDocumentStartScripts::default(),
            page_resource_store: TargetPageResourceStore::default(),
            target_crash_state: TargetCrashState::default(),
            window_surface_state: TargetWindowSurfaceState::default(),
            window_surface_geometry: TargetWindowSurfaceGeometry::default(),
            session_storage_store,
        }
    }

    pub(crate) fn empty(target_id: String, session_storage_store: SharedWebStorageStore) -> Self {
        let mut host = Self::from_parts(
            target_id,
            None,
            TargetDocumentSecurityContext::new_tab(),
            Default::default(),
            TargetRuntimeSlot::default(),
            session_storage_store,
        );
        host.document.commit_url(
            url::Url::parse("about:blank").expect("valid initial URL"),
            false,
        );
        host
    }

    #[cfg(test)]
    pub(crate) fn empty_for_test(target_id: String) -> Self {
        Self::empty(target_id, moli_web_storage::new_test_web_storage_store())
    }

    #[cfg(test)]
    pub(crate) fn new(
        target_id: String,
        primary_session_id: Option<String>,
        committed_url: String,
        security: TargetDocumentSecurityContext,
        target_page_slot: TargetPageSlot,
    ) -> Self {
        let mut host = Self::from_parts(
            target_id,
            primary_session_id,
            security,
            Default::default(),
            TargetRuntimeSlot::from_page_slot(target_page_slot),
            moli_web_storage::new_test_web_storage_store(),
        );
        host.set_committed_url_for_test(committed_url);
        host
    }

    #[cfg(test)]
    pub(crate) fn with_url(
        target_id: String,
        primary_session_id: Option<String>,
        url: String,
    ) -> Self {
        let mut host = Self::from_parts(
            target_id,
            primary_session_id,
            TargetDocumentSecurityContext::default(),
            Default::default(),
            TargetRuntimeSlot::from_page_slot(TargetPageSlot::empty_for_test_fixture()),
            moli_web_storage::new_test_web_storage_store(),
        );
        let url = url::Url::parse(&url).expect("valid fixture document URL");
        host.document.security = TargetDocumentSecurityContext::for_document_url(&url);
        host.document.commit_url(url, false);
        host
    }

    pub(crate) fn with_document_security(
        target_id: String,
        primary_session_id: Option<String>,
        security: TargetDocumentSecurityContext,
        window_identity: moli_core::page::RendererPageWindowIdentity,
        session_storage_store: SharedWebStorageStore,
    ) -> Self {
        Self::from_parts(
            target_id,
            primary_session_id,
            security,
            window_identity,
            TargetRuntimeSlot::from_page_slot(
                TargetPageSlot::empty_for_initial_document_page_build(),
            ),
            session_storage_store,
        )
    }

    pub(crate) fn begin_initial_empty_document(
        &mut self,
        initial_url: String,
        creator: Option<TargetInitialEmptyDocumentCreator>,
        storage_key: Option<moli_storage_key::MoliStorageKey>,
    ) {
        let Some(url) = url::Url::parse(&initial_url)
            .ok()
            .filter(moli_url::is_about_blank)
        else {
            self.document.initial_empty_document = None;
            return;
        };
        self.document.commit_url(url, false);
        if self.navigation_history.is_empty() {
            let entry = PageNavigationHistoryEntry {
                id: self.navigation_history.allocate_entry_id(),
                url: initial_url.clone(),
                user_typed_url: initial_url.clone(),
                title: String::new(),
                transition_type: "auto_toplevel".to_owned(),
                step: None,
                document_id: moli_session_history::NavigationHistoryDocumentId::allocate(),
                browsing_context_group: None,
            };
            self.navigation_history.seed_entry(entry);
        }
        self.document
            .begin_initial_empty_document(self.target_id.clone(), creator, storage_key);
    }

    pub(crate) fn pending_initial_navigation(&self) -> Option<&PendingInitialNavigation> {
        self.runtime_slot
            .page_slot()
            .pending_initial_navigation
            .as_ref()
    }

    pub(crate) fn set_pending_initial_navigation(
        &mut self,
        pending: Option<PendingInitialNavigation>,
    ) {
        self.runtime_slot.page_slot_mut().pending_initial_navigation = pending;
    }

    pub(crate) fn pending_initial_navigation_url(&self) -> Option<&str> {
        if self.document.is_on_initial_empty_document() != Some(true) {
            return None;
        }
        self.pending_initial_navigation()
            .map(|navigation| navigation.url.as_str())
    }

    pub(crate) fn mark_initial_empty_document_exited(&mut self) {
        self.set_pending_initial_navigation(None);
        self.document.mark_initial_empty_document_exited();
    }

    pub(crate) fn commit_document_title(&mut self, title: String) -> bool {
        self.navigation_history
            .refresh_current_entry_title(title.clone());
        self.document.commit_title(title)
    }

    pub(crate) fn document_and_target_diagnostics(&self) -> serde_json::Value {
        let initial_empty_document = self.document.initial_empty_document_state().map(|state| {
            let creator = state.creator().map(|creator| {
                serde_json::json!({
                    "targetId": creator.target_id(),
                    "securityOrigin": creator.security_origin(),
                    "secureContextType": creator.secure_context_type(),
                })
            });
            serde_json::json!({
                "targetId": state.target_id(),
                "initialUrl": self.document.initial_empty_document_url_if_current().map(url::Url::as_str),
                "creator": creator,
                "materialized": state.materialized(),
                "exited": state.exited(),
                "pendingCrossDocumentNavigation": !state.exited() && self.runtime_slot.has_pending_document_navigation(),
                "isOnInitialEmptyDocument": state.is_on_initial_empty_document(),
            })
        });
        serde_json::json!({
            "initialEmptyDocument": initial_empty_document,
            "documentStartScriptCount": self.preload_scripts.entries.len(),
            "sessionOwnedDocumentStartScriptCount": self
                .preload_scripts.entries
                .iter()
                .filter(|(_, script)| script.devtools_session.is_some())
                .count(),
            "retainedPageResourceBodyBytes": self.page_resource_store.retained_body_bytes(),
            "windowSurfaceState": self.window_surface_state.label(),
            "attachedChildFrameIdCount": self.document.frame_index.len(),
            "targetCrashed": self.target_crash_state.is_crashed(),
            "isDefault": self.has_default_document_and_target_state(),
        })
    }

    pub(in crate::conn) fn has_default_document_and_target_state(&self) -> bool {
        self.document.is_default()
            && self.preload_scripts.next_id == 0
            && self.preload_scripts.entries.is_empty()
            && self.navigation_history == TargetNavigationHistoryState::default()
            && self.page_resource_store.is_empty()
            && !self.target_crash_state.is_crashed()
            && self.window_surface_state == TargetWindowSurfaceState::default()
            && self.window_surface_geometry == TargetWindowSurfaceGeometry::default()
    }

    pub(crate) fn navigation_history_entry_url(
        &mut self,
        page_snapshot: Option<(String, String)>,
        entry_id: i32,
    ) -> Option<String> {
        self.navigation_history
            .reconcile_page_snapshot(page_snapshot, self.document.title());
        self.navigation_history.entry_url(entry_id)
    }

    pub(crate) fn navigation_history_snapshot(
        &mut self,
        page_snapshot: Option<(String, String)>,
    ) -> (usize, Vec<PageNavigationHistoryEntry>) {
        self.navigation_history
            .reconcile_page_snapshot(page_snapshot, self.document.title());
        self.navigation_history.snapshot()
    }

    pub(crate) fn can_reset_navigation_history(
        &mut self,
        page_snapshot: Option<(String, String)>,
    ) -> bool {
        self.navigation_history
            .reconcile_page_snapshot(page_snapshot, self.document.title());
        self.navigation_history.can_prune_all_but_current()
    }

    #[cfg(test)]
    pub(crate) fn record_loaded_page_navigation_history(
        &mut self,
        page_snapshot: (String, String),
    ) {
        self.record_loaded_page_navigation_history_with_group(page_snapshot, None, None);
    }

    pub(crate) fn record_loaded_page_navigation_history_with_group(
        &mut self,
        page_snapshot: (String, String),
        group: Option<moli_core::page::RendererBrowsingContextGroup>,
        committed: Option<&moli_page_types::CommittedHistoryEntry>,
    ) {
        let mut entry = self
            .navigation_history
            .entry_for_page_snapshot(page_snapshot);
        entry.browsing_context_group = group;
        if !self.navigation_history.is_pending_reload() {
            self.document.clear_display_title();
        }
        self.navigation_history
            .record_loaded_entry(entry, committed);
    }

    pub(crate) fn record_session_history_update(
        &mut self,
        page_snapshot: Option<(String, String)>,
        url: &url::Url,
        mut title: String,
        history: &moli_page_types::SessionHistoryUpdate,
    ) {
        self.navigation_history
            .reconcile_page_snapshot(page_snapshot, self.document.title());
        if let Some(committed_title) = self.document.title() {
            title = committed_title.to_owned();
        }
        let changes_document_url = matches!(
            history.update,
            moli_core::page::SessionHistoryUpdateKind::Push
                | moli_core::page::SessionHistoryUpdateKind::Replace
                | moli_core::page::SessionHistoryUpdateKind::Traverse { .. }
        );
        if self.navigation_history.apply_session_history_update(
            url.to_string(),
            title,
            history.update.clone(),
            history.context,
            Some(history.step),
        ) && changes_document_url
        {
            self.document.record_same_document_url(url);
        }
    }

    pub(crate) fn set_window_surface_state(&mut self, state: TargetWindowSurfaceState) {
        self.window_surface_state = state;
    }

    pub(crate) fn set_window_surface_geometry(
        &mut self,
        width: Option<u32>,
        height: Option<u32>,
        x: Option<i32>,
        y: Option<i32>,
    ) {
        if let Some(width) = width {
            self.window_surface_geometry.width = width;
        }
        if let Some(height) = height {
            self.window_surface_geometry.height = height;
        }
        if let Some(x) = x {
            self.window_surface_geometry.x = x;
        }
        if let Some(y) = y {
            self.window_surface_geometry.y = y;
        }
    }

    pub(crate) fn window_document_hidden(&self) -> bool {
        self.window_surface_state.document_hidden()
    }

    pub(crate) fn window_identity(&self) -> &moli_core::page::RendererPageWindowIdentity {
        &self.window_identity
    }

    #[cfg(feature = "molio")]
    pub(crate) fn bind_viewport_window(
        &mut self,
        identity: moli_core::page::RendererPageWindowIdentity,
    ) {
        self.window_identity = identity;
    }

    pub(crate) fn target_id(&self) -> &str {
        &self.target_id
    }

    pub(crate) fn host_identity(&self) -> PageTargetHostIdentity {
        PageTargetHostIdentity(Arc::downgrade(&self.lifetime))
    }

    fn replace_target_id(&mut self, target_id: String) {
        self.target_id = target_id;
    }

    pub(crate) fn is_target(&self, target_id: &str) -> bool {
        self.target_id() == target_id
    }

    pub(crate) fn session_id(&self) -> Option<&str> {
        self.devtools_sessions.primary_session_id()
    }

    pub(crate) fn has_session(&self) -> bool {
        self.session_id().is_some()
    }

    pub(crate) fn is_session(&self, session_id: &str) -> bool {
        self.session_id() == Some(session_id)
    }

    pub(crate) fn attach_session(&mut self, session_id: String) {
        self.devtools_sessions.attach_primary(session_id);
    }

    #[cfg(test)]
    pub(crate) fn detach_session(&mut self) -> Option<String> {
        self.devtools_sessions.detach_primary()
    }

    pub(crate) fn session_storage_store(&self) -> &SharedWebStorageStore {
        &self.session_storage_store
    }

    pub(crate) fn navigation_engine(&self) -> Option<&NavigationEngine> {
        self.navigation_engine.as_ref()
    }

    pub(crate) fn resource_parts_mut(
        &mut self,
    ) -> (
        &str,
        &mut TargetFetchOwner,
        &mut TargetRuntimeSlot,
        Option<&NavigationEngine>,
    ) {
        (
            &self.target_id,
            &mut self.fetch_owner,
            &mut self.runtime_slot,
            self.navigation_engine.as_ref(),
        )
    }

    pub(crate) fn navigation_engine_mut(&mut self) -> Option<&mut NavigationEngine> {
        self.navigation_engine.as_mut()
    }

    pub(crate) fn install_navigation_engine(&mut self, mut engine: NavigationEngine) {
        assert!(
            self.navigation_engine.is_none(),
            "PageTargetHost must retain its first installed NavigationEngine"
        );
        let policy = self.effective_policy();
        engine.set_bypass_service_worker(policy.bypass_service_worker());
        engine.set_cache_disabled(policy.cache_disabled());
        self.runtime_slot
            .bind_network_subscription(engine.network_event_subscription());
        self.navigation_engine = Some(engine);
        self.sync_page_resource_capture();
    }

    pub(crate) fn sync_page_resource_capture(&self) {
        if let Some(engine) = self.navigation_engine() {
            let bytes = if self.has_page_domain_enabled_session() {
                crate::domains::network::PAGE_RESOURCE_BUDGET
            } else {
                0
            };
            engine
                .network_event_subscription()
                .set_page_resource_budget(bytes);
        }
    }

    pub(crate) fn set_base_cache_disabled(&mut self, disabled: bool) {
        self.network_policy.set_base_cache_disabled(disabled);
        let effective = self.effective_policy().cache_disabled();
        if let Some(engine) = self.navigation_engine.as_mut() {
            engine.set_cache_disabled(effective);
        }
    }

    pub(crate) fn navigation_engine_and_runtime_slot_mut(
        &mut self,
    ) -> Option<(&mut NavigationEngine, &mut TargetRuntimeSlot)> {
        let engine = self.navigation_engine.as_mut()?;
        Some((engine, &mut self.runtime_slot))
    }

    pub(crate) fn has_page_domain_enabled_session(&self) -> bool {
        self.devtools_sessions
            .states()
            .any(|session| session.page_session_state.page_domain_enabled)
    }

    pub(crate) fn has_pending_inspector_awaits(&self) -> bool {
        self.devtools_sessions.has_pending_inspector_awaits()
    }

    pub(crate) fn pending_inspector_await_count(&self) -> usize {
        self.devtools_sessions.pending_inspector_await_count()
    }
}

/// All page hosts in one browser context plus the foreground selector.
///
/// Insertion order is retained for Chromium-compatible fallback selection
/// when the foreground page closes.
#[derive(Debug, Default)]
pub(crate) struct PageTargetRegistry {
    active_target_id: Option<String>,
    hosts: IndexMap<String, PageTargetHost>,
    selected_tabs: HashMap<u32, String>,
    next_window_id: u32,
}

impl PageTargetRegistry {
    pub(crate) fn is_empty(&self) -> bool {
        self.hosts.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.hosts.len()
    }

    pub(crate) fn active_target_id(&self) -> Option<&str> {
        self.active_target_id.as_deref()
    }

    pub(crate) fn active(&self) -> Option<&PageTargetHost> {
        self.get(self.active_target_id()?)
    }

    pub(crate) fn active_mut(&mut self) -> Option<&mut PageTargetHost> {
        let target_id = self.active_target_id.clone()?;
        self.get_mut(&target_id)
    }

    pub(crate) fn get(&self, target_id: &str) -> Option<&PageTargetHost> {
        self.hosts.get(target_id)
    }

    pub(crate) fn get_mut(&mut self, target_id: &str) -> Option<&mut PageTargetHost> {
        self.hosts.get_mut(target_id)
    }

    pub(crate) fn insert(&mut self, mut host: PageTargetHost, window_id: u32) -> bool {
        let target_id = host.target_id().to_owned();
        if self.hosts.contains_key(&target_id) {
            return false;
        }
        host.window_id = window_id;
        self.hosts.insert(target_id, host);
        true
    }

    pub(crate) fn remove(&mut self, target_id: &str) -> Option<PageTargetHost> {
        let window_id = self.get(target_id)?.window_id;
        if self.is_selected_tab(target_id) {
            let neighbor = self.adjacent_tab_id(target_id).map(str::to_owned);
            self.selected_tabs.remove(&window_id);
            if let Some(neighbor) = neighbor {
                self.selected_tabs.insert(window_id, neighbor);
            }
        }
        if self.active_target_id() == Some(target_id) {
            self.active_target_id = None;
        }
        self.hosts.shift_remove(target_id)
    }

    /// Preserve tab-strip order when an active target closes: prefer its right
    /// neighbor, then the left neighbor at the end of the strip. Compute this
    /// before removal, while the closing target still identifies its position.
    pub(crate) fn adjacent_target_id(&self, target_id: &str) -> Option<&str> {
        self.adjacent_tab_id(target_id).or_else(|| {
            self.hosts
                .values()
                .rev()
                .find(|host| {
                    host.target_id() != target_id && self.is_selected_tab(host.target_id())
                })
                .map(PageTargetHost::target_id)
        })
    }

    fn adjacent_tab_id(&self, target_id: &str) -> Option<&str> {
        let index = self.hosts.get_index_of(target_id)?;
        let window_id = self.get(target_id)?.window_id;
        self.hosts
            .values()
            .skip(index + 1)
            .find(|host| host.window_id == window_id)
            .or_else(|| {
                self.hosts
                    .values()
                    .take(index)
                    .rev()
                    .find(|host| host.window_id == window_id)
            })
            .map(PageTargetHost::target_id)
    }

    pub(crate) fn is_selected_tab(&self, target_id: &str) -> bool {
        self.get(target_id).is_some_and(|host| {
            self.selected_tabs
                .get(&host.window_id)
                .is_some_and(|selected| selected == target_id)
        })
    }

    pub(crate) fn default_window_id(&mut self) -> u32 {
        self.active()
            .or_else(|| self.hosts.values().next())
            .map(|host| host.window_id)
            .unwrap_or_else(|| self.allocate_window_id())
    }

    pub(crate) fn allocate_window_id(&mut self) -> u32 {
        let id = self.next_window_id;
        self.next_window_id = id.checked_add(1).expect("window id space exhausted");
        id
    }

    pub(crate) fn select_tab(&mut self, target_id: &str) -> bool {
        let Some(host) = self.get(target_id) else {
            return false;
        };
        self.selected_tabs
            .insert(host.window_id, target_id.to_owned());
        true
    }

    pub(crate) fn select(&mut self, target_id: &str) -> bool {
        if !self.select_tab(target_id) {
            return false;
        }
        self.active_target_id = Some(target_id.to_owned());
        true
    }

    pub(crate) fn rekey_active(&mut self, target_id: String, window_id: u32) -> bool {
        if self.hosts.contains_key(&target_id) {
            return false;
        }
        let Some(previous_target_id) = self.active_target_id.clone() else {
            return false;
        };
        let Some((index, _previous_target_id, mut active)) =
            self.hosts.shift_remove_full(&previous_target_id)
        else {
            return false;
        };
        self.selected_tabs.remove(&active.window_id);
        active.window_id = window_id;
        active.replace_target_id(target_id.clone());
        self.selected_tabs
            .insert(active.window_id, target_id.clone());
        self.hosts.shift_insert(index, target_id.clone(), active);
        self.active_target_id = Some(target_id);
        true
    }

    pub(crate) fn iter(&self) -> impl DoubleEndedIterator<Item = &PageTargetHost> {
        self.hosts.values()
    }

    pub(crate) fn iter_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut PageTargetHost> {
        self.hosts.values_mut()
    }

    pub(crate) fn background(&self) -> impl DoubleEndedIterator<Item = &PageTargetHost> {
        let active_target_id = self.active_target_id();
        self.iter()
            .filter(move |host| Some(host.target_id()) != active_target_id)
    }

    pub(crate) fn background_mut(
        &mut self,
    ) -> impl DoubleEndedIterator<Item = &mut PageTargetHost> {
        let active_target_id = self.active_target_id.clone();
        self.iter_mut()
            .filter(move |host| Some(host.target_id()) != active_target_id.as_deref())
    }

    pub(crate) fn background_len(&self) -> usize {
        self.background().count()
    }

    pub(crate) fn background_is_empty(&self) -> bool {
        self.background().next().is_none()
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    #[test]
    fn reopening_after_the_last_tab_closes_uses_a_new_window_identity() {
        let mut targets = PageTargetRegistry::default();
        let window_id = targets.default_window_id();
        targets.insert(PageTargetHost::empty_for_test("first".into()), window_id);
        targets.select("first");
        let first_window = targets.remove("first").unwrap().window_id;
        let window_id = targets.default_window_id();
        targets.insert(PageTargetHost::empty_for_test("second".into()), window_id);
        targets.select("second");
        assert_ne!(targets.get("second").unwrap().window_id, first_window);
        assert!(targets.is_selected_tab("second"));
    }
}
