use anyhow::Result;

use super::*;
use crate::automation::{
    AutomationContext, DevToolsNetworkInterceptId, DevToolsNetworkResourceType,
};
use crate::conn::state::{
    BrowserContextPageStorageHandles, BrowserContextResourceStorageHandles, DevToolsSessionState,
    PageNavigationHistoryEntry, PageTargetHost, RendererMainDocumentCommitSeed, TargetFetchConfig,
    TargetNetworkPolicyState, TargetOwnerState, TargetPageAbsenceReason,
    TargetPageResidenceIdentity, TargetRuntimeSessionState, TargetRuntimeSlot,
};
use crate::conn::{
    BackgroundProtocolEvent, CommandOwnerScope, ConnectionNetworkRequestIdAllocator,
    DocumentNavigationToken, DocumentStartScript, EmulatedDeviceMetrics, FetchRequestStage,
    InitialDocumentPageInstallResult, InitialDocumentPageOwner, InstalledNavigationPage,
    LoadedNavigationPageCommit, LoadedNavigationRendererAttachmentCommit,
    NetworkErrorPageNavigation, PendingFetchNavigation, RuntimeBindingDefinition,
};
use moli_cookie_jar::{
    NetworkCookieRequestContext, StoredCookieQueryReport, StoredCookieSetReport,
};
#[cfg(test)]
use moli_core::page::RendererServiceWorkerVersionStatus;
use moli_core::page::{
    BidiPreloadChannelHandoff, Page, RendererInspectorSessionRestoreSnapshot,
    RendererMainDocumentCommit, RendererPageCreationArtifacts, SubresourceInterceptionClasses,
};
use moli_core::runtime::RendererBrowserContextRuntimeOwnerAccess;
use moli_fetch::BrowserNavigationRequestKind;
use moli_page_types::DevToolsSessionKey;
use url::Url;

pub(super) struct TargetSessionOwnerMut<'a> {
    pub(super) browser_context: &'a mut BrowserContext,
    pub(super) target_id: String,
    pub(super) session_key: DevToolsSessionKey,
}

pub(super) struct TargetSessionOwnerRef<'a> {
    pub(super) browser_context: &'a BrowserContext,
    pub(super) target_id: String,
    pub(super) session_key: DevToolsSessionKey,
}

pub(crate) struct PendingPageTargetClose {
    target: PageTargetHost,
    closed: ClosedPageTarget,
    collected_network_data_artifacts: Vec<crate::domains::network::CollectedNetworkDataArtifact>,
}

#[derive(Clone)]
pub(crate) struct CompletedPageTargetClose {
    closed: ClosedPageTarget,
    collected_network_data_artifacts: Vec<crate::domains::network::CollectedNetworkDataArtifact>,
}

impl PendingPageTargetClose {
    pub(crate) fn session_cleanup_plan(
        &self,
        reason: Option<&str>,
    ) -> crate::conn::TargetClosureCleanupPlan {
        self.closed.clone().into_detach_cleanup_plan(reason)
    }

    pub(crate) async fn wait(mut self) -> CompletedPageTargetClose {
        self.target.close_page_async().await;
        CompletedPageTargetClose {
            closed: self.closed,
            collected_network_data_artifacts: self.collected_network_data_artifacts,
        }
    }
}

impl CompletedPageTargetClose {
    pub(crate) fn finish(self, conn: &mut CdpConnection) -> ClosedPageTarget {
        conn.record_collected_network_data_artifacts(self.collected_network_data_artifacts);
        self.closed
    }
}

#[derive(Clone)]
pub(crate) struct ClosedPageTarget {
    pub(crate) target_id: String,
    pub(crate) primary_session_id: Option<String>,
    pub(crate) attached_session_ids: Vec<String>,
}

impl ClosedPageTarget {
    pub(crate) fn into_detach_cleanup_plan(
        self,
        reason: Option<&str>,
    ) -> crate::conn::TargetClosureCleanupPlan {
        crate::conn::TargetClosureCleanupPlan::from_primary_and_attached_sessions(
            self.target_id,
            reason,
            self.primary_session_id,
            self.attached_session_ids,
        )
    }
}

pub(super) struct TargetSessionStateMut<'a> {
    pub(super) devtools_session_state: &'a mut DevToolsSessionState,
    pub(super) network_policy: &'a mut TargetNetworkPolicyState,
    pub(super) tls_verify_host_override: &'a mut Option<bool>,
}

pub(crate) struct TargetNavigationRequestPreflight {
    pub(crate) frame_id: String,
    pub(crate) session_id: Option<String>,
    pub(crate) document_fetch_event_session_id: Option<String>,
    pub(crate) inherited_security_origin: String,
    pub(crate) inherited_secure_context_type: String,
    pub(crate) request_headers: moli_fetch::RequestHeaders,
    pub(crate) document_fetch_request_stage: Option<FetchRequestStage>,
    pub(crate) document_fetch_response_stage_candidate: bool,
    pub(crate) document_auth_required: bool,
    pub(crate) document_auth_required_blocked_intercepts: Vec<DevToolsNetworkInterceptId>,
    pub(crate) document_loader_id: String,
    pub(crate) document_request_id: Option<String>,
    pub(crate) fetch_navigation_request_id: Option<String>,
}

#[derive(Clone)]
pub(crate) struct TargetNavigationStorageHandles {
    page_handles: BrowserContextPageStorageHandles,
}

impl TargetNavigationStorageHandles {
    fn from_page_handles(page_handles: BrowserContextPageStorageHandles) -> Self {
        Self { page_handles }
    }

    fn resource_storage_handles(&self) -> BrowserContextResourceStorageHandles {
        BrowserContextResourceStorageHandles {
            cookie_store: self.page_handles.cookie_store.clone(),
            web_storage_store: self.page_handles.web_storage_store.clone(),
            session_storage_store: self.page_handles.session_storage_store.clone(),
        }
    }

    pub(crate) fn page_storage_handles(&self) -> BrowserContextPageStorageHandles {
        self.page_handles.clone()
    }
}

#[derive(Clone)]
pub(crate) struct TargetNavigationLoadInputs {
    pub(crate) window_identity: moli_core::page::RendererPageWindowIdentity,
    pub(crate) auxiliary_document_response:
        Option<moli_core::page::RendererAuxiliaryDocumentResponse>,
    pub(crate) redirect_chain: Vec<moli_fetch::RedirectInfo>,
    pub(crate) redirect_headers: Option<moli_fetch::RequestHeaders>,
    pub(crate) browser_context_id: Option<String>,
    storage_handles: TargetNavigationStorageHandles,
    pub(crate) root_frame_id: Option<String>,
    pub(crate) renderer_runtime: RendererBrowserContextRuntimeOwnerAccess,
    /// Browser-side identity used for navigation request headers.
    pub(crate) browser_identity_override: Option<moli_browser_profile::BrowserIdentityProfile>,
    /// Renderer-agent identity exposed through the committed Document's Navigator.
    pub(crate) navigator_identity_override: Option<moli_browser_profile::BrowserIdentityProfile>,
    pub(crate) http_proxy_override: Option<String>,
    pub(crate) http_no_proxy_override: Option<String>,
    pub(crate) tls_verify_host_override: Option<bool>,
    pub(crate) navigation_initiator_url: Option<Url>,
    pub(crate) navigation_request_metadata: Option<moli_fetch::SubresourceRequestMetadata>,
    pub(crate) navigation_request_origin: Option<moli_url::WebOrigin>,
    pub(crate) browser_navigation_kind: BrowserNavigationRequestKind,
    pub(crate) infer_navigation_referrer: bool,
    pub(crate) document_start_scripts: Vec<DocumentStartScript>,
    pub(crate) runtime_bindings: Vec<RuntimeBindingDefinition>,
    pub(crate) runtime_inspector_session_restore_snapshots:
        Vec<RendererInspectorSessionRestoreSnapshot>,
    pub(crate) extra_http_headers: moli_fetch::RequestHeaders,
    pub(crate) script_execution_disabled: bool,
    pub(crate) scrollbars_hidden: bool,
    pub(crate) bypass_content_security_policy: bool,
    pub(crate) emulated_media: moli_core::page::EmulatedMediaOverrides,
    pub(crate) viewport_surface: Option<moli_core::page::ViewportSurface>,
    pub(crate) document_activity: moli_page_types::DocumentActivity,
    pub(crate) network_offline: bool,
    pub(crate) navigator_overrides: moli_page_types::NavigatorOverrides,
    pub(crate) bypass_service_worker: bool,
    pub(crate) cache_disabled: bool,
    pub(crate) blocked_url_patterns: Vec<String>,
    pub(crate) fetch_subresource_interception: moli_core::page::SubresourceInterceptionClasses,
    pub(crate) permission_overrides: Vec<moli_core::page::PermissionOverrideRegistration>,
    main_document_commit_seed: Option<RendererMainDocumentCommitSeed>,
    session_history_position: Option<moli_session_history::SessionHistoryPosition>,
    pub(crate) document_replacement: Option<crate::conn::CapturedPageReplacement>,
}

impl TargetNavigationLoadInputs {
    pub(crate) fn document_settings_snapshot(
        &self,
        idle_override: Option<moli_page_types::EmulatedIdleOverride>,
        debugger_enabled: bool,
    ) -> moli_page_types::DocumentSettings {
        moli_page_types::DocumentSettings {
            script_execution_disabled: self.script_execution_disabled,
            debugger_enabled,
            scrollbars_hidden: self.scrollbars_hidden,
            bypass_content_security_policy: self.bypass_content_security_policy,
            emulated_media: self.emulated_media.clone(),
            idle_override,
            navigator_overrides: self.navigator_overrides.clone(),
            viewport_surface: self.viewport_surface,
            document_activity: self.document_activity,
        }
    }

    pub(crate) fn with_main_document_commit_seed(
        mut self,
        seed: RendererMainDocumentCommitSeed,
    ) -> Self {
        self.main_document_commit_seed = Some(seed);
        self
    }

    pub(crate) fn main_document_commit_for_final_url(
        &self,
        final_url: &Url,
        network_error_page: Option<&NetworkErrorPageNavigation>,
    ) -> Option<RendererMainDocumentCommit> {
        self.main_document_commit_seed.as_ref().map(|seed| {
            let mut commit = seed.resolve(final_url, network_error_page);
            commit.session_history_position = self.session_history_position;
            commit
        })
    }

    pub(crate) fn page_storage_handles(&self) -> BrowserContextPageStorageHandles {
        self.storage_handles.page_storage_handles()
    }

    pub(crate) fn resource_storage_handles(&self) -> BrowserContextResourceStorageHandles {
        self.storage_handles.resource_storage_handles()
    }

    pub(crate) fn store_response_cookie_reports(
        &self,
        response_url: &Url,
        response_headers: &[(String, Vec<u8>)],
    ) -> anyhow::Result<Vec<StoredCookieSetReport>> {
        if !response_headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        {
            return Ok(Vec::new());
        }
        let mut cookie_store = self.storage_handles.page_handles.cookie_store.lock()?;
        Ok(cookie_store.store_response_headers_with_reports(response_url, response_headers))
    }

    pub(crate) fn request_cookie_report_for_navigation(
        &self,
        requested_url: &Url,
        request_method: &str,
        update_access_time: bool,
    ) -> anyhow::Result<Option<StoredCookieQueryReport>> {
        if !matches!(requested_url.scheme(), "http" | "https") {
            return Ok(None);
        }
        let request_context = NetworkCookieRequestContext::top_level_navigation_for_request(
            requested_url,
            request_method,
            self.navigation_initiator_url.as_ref(),
        );
        let mut cookie_store = self.storage_handles.page_handles.cookie_store.lock()?;
        let report = if update_access_time {
            cookie_store.cookie_access_report_for_request(requested_url, request_context)
        } else {
            cookie_store.observe_cookie_access_report_for_request(requested_url, request_context)
        };
        Ok(
            (!report.included_cookies.is_empty() || !report.excluded_cookies.is_empty())
                .then_some(report),
        )
    }

    fn from_browser_context_target(browser_context: &BrowserContext, target_id: &str) -> Self {
        let target = browser_context
            .page_target(target_id)
            .expect("resolved Page target owner must remain live");
        let page_state = target;
        let mut document_start_scripts = Vec::new();
        document_start_scripts.extend(browser_context.context_document_start_script_descriptors());
        document_start_scripts.extend(
            target
                .owner_state
                .document_start_scripts
                .iter()
                .filter(|(_, script)| {
                    !script.devtools_session.as_ref().is_some_and(|key| {
                        target
                            .devtools_sessions
                            .session(key)
                            .is_some_and(|state| state.is_closing())
                    })
                })
                .map(|(identifier, script)| {
                    BrowserContext::target_document_start_script_descriptor(
                        Some(target_id),
                        identifier,
                        script,
                    )
                }),
        );

        let effective_network_conditions = page_state
            .effective_emulation_state
            .network_conditions
            .or(browser_context.default_network_conditions)
            .or(browser_context.global_network_conditions);
        let emulated_device_metrics = page_state
            .effective_emulation_state
            .emulated_device_metrics
            .clone()
            .or_else(|| browser_context.default_emulated_device_metrics.clone());
        let effective_policy = page_state.effective_policy();
        let document_activity = browser_context
            .document_activity_for_target(target_id)
            .expect("resolved Page target retains document activity");

        Self {
            auxiliary_document_response: None,
            redirect_chain: Vec::new(),
            redirect_headers: None,
            browser_context_id: Some(browser_context.id.clone()),
            window_identity: target.window_identity().clone(),
            storage_handles: TargetNavigationStorageHandles::from_page_handles(
                browser_context
                    .page_storage_handles_for_target(target_id)
                    .expect("resolved Page target must own session storage"),
            ),
            root_frame_id: Some(target_id.to_owned()),
            renderer_runtime: browser_context.renderer_runtime_owner_access(),
            browser_identity_override: effective_policy
                .browser_identity_override()
                .cloned()
                .or_else(|| browser_context.default_browser_identity_override_owned()),
            navigator_identity_override: page_state
                .effective_renderer_browser_identity_override_owned()
                .or_else(|| browser_context.default_browser_identity_override_owned()),
            http_proxy_override: page_state
                .http_proxy_override
                .clone()
                .or_else(|| browser_context.default_http_proxy_override.clone()),
            http_no_proxy_override: page_state
                .http_no_proxy_override
                .clone()
                .or_else(|| browser_context.default_http_no_proxy_override.clone()),
            tls_verify_host_override: page_state
                .tls_verify_host_override
                .or(browser_context.default_tls_verify_host_override),
            navigation_initiator_url: target_navigation_initiator_url(target),
            navigation_request_metadata: None,
            navigation_request_origin: None,
            browser_navigation_kind: BrowserNavigationRequestKind::Navigate,
            infer_navigation_referrer: true,
            document_start_scripts,
            runtime_bindings: page_state.devtools_sessions.runtime_bindings_for_renderer(),
            runtime_inspector_session_restore_snapshots: page_state
                .devtools_sessions
                .runtime_inspector_restore_snapshots(),
            extra_http_headers: browser_context
                .merged_extra_headers_for_target_policy(effective_policy.extra_headers()),
            script_execution_disabled: page_state
                .effective_emulation_state
                .script_execution_disabled,
            scrollbars_hidden: page_state.effective_emulation_state.scrollbars_hidden,
            bypass_content_security_policy: page_state.devtools_sessions.page_bypass_csp_enabled(),
            emulated_media: (&page_state.effective_emulation_state.emulated_media).into(),
            viewport_surface: emulated_device_metrics
                .as_ref()
                .map(|metrics| metrics.viewport_surface()),
            document_activity,
            network_offline: page_state.network_policy.network_offline()
                || effective_network_conditions
                    .is_some_and(|conditions| !conditions.navigator_online()),
            navigator_overrides: browser_context
                .navigator_overrides_for_target(target_id)
                .expect("resolved Page target retains its navigator state"),
            bypass_service_worker: effective_policy.bypass_service_worker(),
            cache_disabled: effective_policy.cache_disabled(),
            blocked_url_patterns: effective_policy.blocked_url_patterns().to_vec(),
            fetch_subresource_interception: page_state
                .fetch_owner
                .subresource_interception_config(),
            permission_overrides: Vec::new(),
            main_document_commit_seed: None,
            session_history_position: Some(
                target
                    .owner_state
                    .navigation_history_state
                    .position_after_navigation(),
            ),
            document_replacement: None,
        }
    }

    fn from_browser_context_fallback(browser_context: &BrowserContext) -> Self {
        let mut inputs = TargetNavigationLoadInputs::no_loaded_browser_context(
            browser_context.page_storage_handles(),
            browser_context.renderer_runtime_owner_access(),
        );
        inputs.browser_context_id = Some(browser_context.id.clone());
        inputs.browser_identity_override =
            browser_context.effective_active_browser_identity_override_owned();
        inputs.navigator_identity_override =
            browser_context.effective_active_renderer_browser_identity_override_owned();
        inputs.http_proxy_override = browser_context.effective_active_http_proxy_override_owned();
        inputs.http_no_proxy_override =
            browser_context.effective_active_http_no_proxy_override_owned();
        inputs.tls_verify_host_override =
            browser_context.effective_active_tls_verify_host_override();
        inputs.document_start_scripts = browser_context.context_document_start_script_descriptors();
        inputs.extra_http_headers = browser_context.effective_extra_headers();
        inputs.viewport_surface = browser_context
            .default_emulated_device_metrics
            .as_ref()
            .map(|metrics| metrics.viewport_surface());
        inputs.document_activity = browser_context.active_document_activity();
        inputs.network_offline = browser_context.effective_active_network_offline();
        inputs
    }

    fn no_loaded_browser_context(
        page_handles: BrowserContextPageStorageHandles,
        renderer_runtime: RendererBrowserContextRuntimeOwnerAccess,
    ) -> Self {
        Self {
            auxiliary_document_response: None,
            redirect_chain: Vec::new(),
            redirect_headers: None,
            browser_context_id: None,
            window_identity: Default::default(),
            storage_handles: TargetNavigationStorageHandles::from_page_handles(page_handles),
            root_frame_id: None,
            renderer_runtime,
            browser_identity_override: None,
            navigator_identity_override: None,
            http_proxy_override: None,
            http_no_proxy_override: None,
            tls_verify_host_override: None,
            navigation_initiator_url: None,
            navigation_request_metadata: None,
            navigation_request_origin: None,
            browser_navigation_kind: BrowserNavigationRequestKind::Navigate,
            infer_navigation_referrer: true,
            document_start_scripts: Vec::new(),
            runtime_bindings: Vec::new(),
            runtime_inspector_session_restore_snapshots: Vec::new(),
            extra_http_headers: Default::default(),
            script_execution_disabled: false,
            scrollbars_hidden: false,
            bypass_content_security_policy: false,
            emulated_media: Default::default(),
            viewport_surface: None,
            document_activity: Default::default(),
            network_offline: false,
            navigator_overrides: Default::default(),
            bypass_service_worker: false,
            cache_disabled: false,
            blocked_url_patterns: Vec::new(),
            fetch_subresource_interception: SubresourceInterceptionClasses::NONE,
            permission_overrides: Vec::new(),
            main_document_commit_seed: None,
            session_history_position: None,
            document_replacement: None,
        }
    }

    pub(crate) fn without_inferred_referrer(mut self) -> Self {
        self.infer_navigation_referrer = false;
        self
    }

    pub(crate) fn with_browser_navigation_kind(
        mut self,
        kind: BrowserNavigationRequestKind,
    ) -> Self {
        self.browser_navigation_kind = kind;
        self
    }
}

fn apply_referrer_header(headers: &mut moli_fetch::RequestHeaders, referrer: Option<&str>) {
    let Some(referrer) = referrer else {
        return;
    };
    headers.retain(|(name, _)| !name.eq_ignore_ascii_case("referer"));
    headers.push(("Referer".to_owned(), referrer.as_bytes().to_vec()));
}

fn apply_user_agent_header(headers: &mut moli_fetch::RequestHeaders, user_agent: &str) {
    if !headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("user-agent"))
    {
        headers.push(("User-Agent".to_owned(), user_agent.as_bytes().to_vec()));
    }
}

fn target_navigation_initiator_url(target: &PageTargetHost) -> Option<Url> {
    let url = Url::parse(target.document_url()?).ok()?;
    url.host_str().is_some().then_some(url)
}

fn clear_page_runtime_context_metadata(state: &mut crate::conn::state::PageTargetHost) {
    for session in state.devtools_sessions.states_mut() {
        session.clear_runtime_context_metadata();
    }
}

fn clear_page_loaded_document_session_state(state: &mut crate::conn::state::PageTargetHost) {
    clear_page_runtime_context_metadata(state);
    state.clear_loaded_document_context_state();
}

fn renderer_runtime_inspector_session_id(session_key: &DevToolsSessionKey) -> Option<String> {
    session_key.wire_session_id().map(str::to_owned)
}

impl<'a> TargetSessionOwnerRef<'a> {
    pub(super) fn navigation_browsing_context_group(
        &self,
        browser_initiated: bool,
    ) -> crate::conn::state::NavigationBrowsingContextGroup {
        let group = self.target().window_identity().name().group();
        let target = self.target();
        target
            .owner_state
            .navigation_history_state
            .browsing_context_group_for_navigation(group, target.committed_url(), browser_initiated)
    }

    fn target(&self) -> &'a crate::conn::PageTargetHost {
        self.browser_context
            .page_target(&self.target_id)
            .expect("resolved Page target owner must remain live")
    }

    fn navigation_initiator_url(&self) -> Option<Url> {
        target_navigation_initiator_url(self.target())
    }

    pub(super) fn devtools_session_state(&self) -> Option<&'a DevToolsSessionState> {
        self.target().devtools_sessions.session(&self.session_key)
    }

    pub(super) fn page_session_state(&self) -> Option<&'a TargetPageSessionState> {
        self.devtools_session_state()
            .map(|state| &state.page_session_state)
    }

    pub(super) fn effective_page_bypass_csp_enabled(&self) -> bool {
        self.target().devtools_sessions.page_bypass_csp_enabled()
    }

    pub(super) fn runtime_session_state(&self) -> Option<&'a TargetRuntimeSessionState> {
        self.devtools_session_state()
            .map(|state| &state.runtime_session_state)
    }

    pub(super) fn runtime_configuration(&self) -> Option<&'a TargetRuntimeSessionState> {
        self.target()
            .devtools_sessions
            .session_for_configuration(&self.session_key)
            .map(|state| &state.runtime_session_state)
    }

    pub(super) fn renderer_runtime_inspector_session_id(&self) -> Option<String> {
        renderer_runtime_inspector_session_id(&self.session_key)
    }

    pub(super) fn runtime_bindings_for_renderer(&self) -> Vec<RuntimeBindingDefinition> {
        self.target()
            .devtools_sessions
            .runtime_bindings_for_renderer()
    }

    pub(super) fn target_owner_state(&self) -> &'a TargetOwnerState {
        &self.target().owner_state
    }

    pub(super) fn initial_empty_document_storage_key_if_current(
        &self,
    ) -> Option<moli_storage_key::MoliStorageKey> {
        self.target_owner_state()
            .initial_empty_document_storage_key_if_current()
            .cloned()
    }

    pub(super) fn is_on_initial_empty_document(&self) -> Option<bool> {
        self.target_owner_state().is_on_initial_empty_document()
    }

    pub(super) fn runtime_slot(&self) -> &'a TargetRuntimeSlot {
        self.target().runtime_slot()
    }

    pub(super) fn owner_identity(&self) -> (String, Option<String>) {
        (
            self.browser_context.id.clone(),
            Some(self.target_id.clone()),
        )
    }

    pub(super) fn primary_session_id(&self) -> Option<String> {
        self.target().session_id().map(str::to_owned)
    }

    pub(super) fn frame_tree_identity(&self) -> (String, String, String, String) {
        let target = self.target();
        let document_url = target.document_url().unwrap_or("about:blank").to_owned();
        (
            target.target_id().to_owned(),
            document_url,
            target.target_identity().security_origin().to_owned(),
            target.target_identity().secure_context_type().to_owned(),
        )
    }

    pub(super) fn frame_tree_loader_id(&self) -> Option<String> {
        self.runtime_slot()
            .frame_tree_document_loader_id()
            .map(str::to_owned)
            .or_else(|| {
                self.target_owner_state()
                    .initial_empty_document_loader_id_if_current()
                    .map(str::to_owned)
            })
    }

    pub(super) fn emulated_device_metrics(&self) -> Option<EmulatedDeviceMetrics> {
        self.target()
            .effective_emulation_state
            .emulated_device_metrics
            .clone()
            .or_else(|| self.browser_context.default_emulated_device_metrics.clone())
    }

    pub(super) fn navigation_load_inputs(&self) -> TargetNavigationLoadInputs {
        TargetNavigationLoadInputs::from_browser_context_target(
            self.browser_context,
            &self.target_id,
        )
    }
}

impl TargetSessionStateMut<'_> {
    pub(super) fn devtools_session_state_mut(&mut self) -> &mut DevToolsSessionState {
        self.devtools_session_state
    }

    pub(super) fn page_session_state_mut(&mut self) -> &mut TargetPageSessionState {
        &mut self.devtools_session_state.page_session_state
    }

    pub(super) fn runtime_session_state_mut(&mut self) -> &mut TargetRuntimeSessionState {
        &mut self.devtools_session_state.runtime_session_state
    }

    pub(super) fn network_policy_mut(&mut self) -> &mut TargetNetworkPolicyState {
        self.network_policy
    }

    pub(super) fn tls_verify_host_override_mut(&mut self) -> &mut Option<bool> {
        self.tls_verify_host_override
    }
}

impl<'a> TargetSessionOwnerMut<'a> {
    fn target(&self) -> &crate::conn::PageTargetHost {
        self.browser_context
            .page_target(&self.target_id)
            .expect("resolved Page target owner must remain live")
    }

    pub(super) fn effective_policy(&self) -> crate::conn::state::EffectiveTargetPolicy {
        self.target().effective_policy()
    }

    fn target_mut(&mut self) -> &mut crate::conn::PageTargetHost {
        self.browser_context
            .page_target_mut(&self.target_id)
            .expect("resolved Page target owner must remain live")
    }

    fn page_snapshot(&self) -> Option<(String, String)> {
        let target = self.target();
        // Native history already describes the new Document. Until adoption,
        // the loaded Page's cached title still belongs to its predecessor.
        if target
            .runtime_slot()
            .page_slot()
            .prepared_document_output_binding()
            .is_some()
        {
            return None;
        }
        let committed_url = target.committed_url()?;
        let title = target.loaded_page()?.document_title();
        Some((committed_url.to_string(), title))
    }

    pub(super) fn runtime_slot_ref(&self) -> &TargetRuntimeSlot {
        self.target().runtime_slot()
    }

    pub(super) fn mutate_session_state_ref<T>(
        &mut self,
        f: impl FnOnce(TargetSessionStateMut<'_>) -> T,
    ) -> T {
        let target = self
            .browser_context
            .page_target_mut(&self.target_id)
            .expect("resolved Page target owner must remain live");
        let devtools_session_state = target.devtools_sessions.ensure_session(&self.session_key);
        f(TargetSessionStateMut {
            devtools_session_state,
            network_policy: &mut target.network_policy,
            tls_verify_host_override: &mut target.tls_verify_host_override,
        })
    }

    pub(super) fn mutate_page_state<T>(
        &mut self,
        f: impl FnOnce(&mut PageTargetHost, &DevToolsSessionKey) -> T,
    ) -> T {
        let session_key = self.session_key.clone();
        f(self.target_mut(), &session_key)
    }

    pub(super) fn mutate_session_state<T>(
        mut self,
        f: impl FnOnce(TargetSessionStateMut<'_>) -> T,
    ) -> T {
        self.mutate_session_state_ref(f)
    }

    pub(super) fn mutate_target_owner_state<T>(
        &mut self,
        f: impl FnOnce(&mut TargetOwnerState) -> T,
    ) -> T {
        f(&mut self.target_mut().owner_state)
    }

    fn take_crashed_page(&mut self) -> Option<Page> {
        let target = self.target_mut();
        target.owner_state.target_crash_state.mark_crashed();
        target.owner_state.navigation_history_state.clear();
        target.owner_state.navigation_history_document = None;
        target.owner_state.clear_loaded_document_context_state();
        clear_page_loaded_document_session_state(target);
        target.fetch_owner.clear_pending();
        target.runtime_slot.clear_document_navigation_state();
        let previous = target
            .runtime_slot
            .clear_loaded_page_with_reason(TargetPageAbsenceReason::TargetCrashed);
        target.runtime_slot.reset_subresource_cursor();
        target
            .runtime_slot
            .reset_all_target_scoped_network_artifacts();
        previous
    }

    fn take_loaded_page_after_failed_navigation(&mut self) -> Option<Page> {
        let target = self.target_mut();
        target.owner_state.mark_initial_empty_document_exited();
        target
            .owner_state
            .clear_committed_document_navigation_state();
        clear_page_loaded_document_session_state(target);
        target.runtime_slot.clear_document_navigation_state();
        let previous = target
            .runtime_slot
            .clear_loaded_page_with_reason(TargetPageAbsenceReason::NavigationFailed);
        target.runtime_slot.reset_subresource_cursor();
        target.runtime_slot.clear_websocket_artifacts();
        previous
    }

    pub(super) fn runtime_slot_mut(&mut self) -> &mut TargetRuntimeSlot {
        &mut self.target_mut().runtime_slot
    }

    pub(super) fn navigation_history_snapshot(
        &mut self,
    ) -> Option<(usize, Vec<PageNavigationHistoryEntry>)> {
        let page_snapshot = self.page_snapshot();
        Some(
            self.target_mut()
                .owner_state
                .navigation_history_snapshot(page_snapshot),
        )
    }

    pub(super) fn apply_renderer_document_title(&mut self, title: String) -> Option<bool> {
        Some(self.target_mut().owner_state.commit_document_title(title))
    }

    pub(super) fn navigation_history_entry_url(&mut self, entry_id: i32) -> Option<String> {
        let page_snapshot = self.page_snapshot();
        self.target_mut()
            .owner_state
            .navigation_history_entry_url(page_snapshot, entry_id)
    }

    pub(super) fn can_reset_navigation_history(&mut self) -> Option<bool> {
        let page_snapshot = self.page_snapshot();
        Some(
            self.target_mut()
                .owner_state
                .can_reset_navigation_history(page_snapshot),
        )
    }

    pub(super) fn mark_next_navigation_history_replace_current(&mut self) -> Option<()> {
        self.target_mut()
            .owner_state
            .mark_next_navigation_history_replace_current();
        Some(())
    }

    pub(super) fn mark_next_navigation_history_traverse_to_entry(
        &mut self,
        entry_id: i32,
    ) -> Option<()> {
        self.target_mut()
            .owner_state
            .mark_next_navigation_history_traverse_to_entry(entry_id);
        Some(())
    }

    pub(super) fn record_session_history_update(
        &mut self,
        url: &Url,
        history_update: moli_core::page::SessionHistoryUpdateKind,
    ) -> Option<String> {
        let page_snapshot = self.page_snapshot();
        let title = page_snapshot
            .as_ref()
            .map(|(_, title)| title.clone())
            .unwrap_or_default();
        let target = self.target_mut();
        target
            .owner_state
            .record_session_history_update(page_snapshot, url, title, history_update);
        Some(target.target_id().to_owned())
    }

    pub(super) fn effective_extra_headers_for_target_policy(
        &self,
        headers: moli_fetch::RequestHeaders,
    ) -> moli_fetch::RequestHeaders {
        self.browser_context
            .merged_extra_headers_for_target_policy(&headers)
    }

    pub(super) fn prepare_navigation_request(
        &mut self,
        requested_url: &Url,
        referrer: Option<&str>,
        is_data_url: bool,
        fallback_browser_identity: &moli_browser_profile::BrowserIdentityProfile,
        network_request_id_allocator: &mut ConnectionNetworkRequestIdAllocator,
    ) -> Option<TargetNavigationRequestPreflight> {
        {
            let target = self.target();
            let frame_id = self.target_id.clone();
            let target_session_id = target.session_id().map(str::to_owned);
            let inherited_security_origin = target.target_identity().security_origin().to_owned();
            let inherited_secure_context_type =
                target.target_identity().secure_context_type().to_owned();
            let target_has_network_event_listeners =
                target.runtime_slot().has_network_event_listeners();
            let effective_policy = target.effective_policy();
            let mut request_headers = self
                .browser_context
                .merged_extra_headers_for_target_policy(effective_policy.extra_headers());
            let user_agent = effective_policy
                .browser_identity_override()
                .or_else(|| self.browser_context.default_browser_identity_override())
                .unwrap_or(fallback_browser_identity)
                .user_agent();
            apply_user_agent_header(&mut request_headers, user_agent);
            apply_referrer_header(&mut request_headers, referrer);
            let fetch_config = target.fetch_owner.config_snapshot();
            let fetch_snapshot = fetch_config.subresource_interception_snapshot();
            let document_request_pause = (!is_data_url)
                .then(|| {
                    fetch_snapshot
                        .matching_request_stage_pause_sessions(
                            target_session_id.as_deref(),
                            DevToolsNetworkResourceType::Document,
                            requested_url,
                        )
                        .into_iter()
                        .next()
                })
                .flatten();
            let document_response_pause = (!is_data_url)
                .then(|| {
                    fetch_snapshot
                        .matching_response_stage_pause_sessions(
                            target_session_id.as_deref(),
                            DevToolsNetworkResourceType::Document,
                            requested_url,
                        )
                        .into_iter()
                        .next()
                })
                .flatten();
            let document_fetch_response_stage_candidate =
                !is_data_url && fetch_config.has_document_response_stage_candidate();
            let document_fetch_request_stage = document_request_pause
                .as_ref()
                .map(|_| FetchRequestStage::Request)
                .or_else(|| {
                    document_response_pause
                        .as_ref()
                        .map(|_| FetchRequestStage::Response)
                })
                .or_else(|| {
                    (document_fetch_response_stage_candidate
                        || (!is_data_url
                            && fetch_snapshot.has_request_stage_candidate(
                                DevToolsNetworkResourceType::Document,
                            )))
                    .then_some(FetchRequestStage::Response)
                });
            let document_fetch_event_session_id = document_request_pause
                .as_ref()
                .and_then(|pause| pause.session_id.clone())
                .or_else(|| {
                    document_response_pause
                        .as_ref()
                        .and_then(|pause| pause.session_id.clone())
                });
            let document_auth_required =
                !is_data_url && fetch_config.matches_auth_required(requested_url);
            let document_auth_required_blocked_intercepts = if document_auth_required {
                fetch_config.matching_auth_required_network_intercepts(requested_url)
            } else {
                Vec::new()
            };
            let observes_document_request = target_has_network_event_listeners
                || (!is_data_url && (fetch_config.is_enabled() || document_auth_required));
            let needs_fetch_navigation_request_id =
                document_fetch_request_stage.is_some() || document_auth_required;
            let (document_loader_id, document_request_id, fetch_navigation_request_id) = self
                .browser_context
                .page_target_mut(&self.target_id)
                .expect("resolved Page target owner must remain live")
                .prepare_document_navigation_request_ids(
                    network_request_id_allocator,
                    target_has_network_event_listeners,
                    observes_document_request,
                    needs_fetch_navigation_request_id,
                );
            Some(TargetNavigationRequestPreflight {
                frame_id,
                session_id: target_session_id,
                document_fetch_event_session_id,
                inherited_security_origin,
                inherited_secure_context_type,
                request_headers,
                document_fetch_request_stage,
                document_fetch_response_stage_candidate,
                document_auth_required,
                document_auth_required_blocked_intercepts,
                document_loader_id,
                document_request_id,
                fetch_navigation_request_id,
            })
        }
    }

    pub(super) fn commit_loaded_navigation_target_identity(
        &mut self,
        main_document_commit: &RendererMainDocumentCommit,
        target_url: &Url,
    ) -> Option<()> {
        let security_origin = main_document_commit.security_origin.clone();
        let secure_context_type = main_document_commit.secure_context_type.clone();
        let target = self.target_mut();
        let native_source = target
            .runtime_slot
            .page_slot()
            .prepared_document_output_binding()
            .map(|(page, binding)| (page, binding.renderer_document))
            .or_else(|| {
                Some((
                    crate::conn::RendererPageResidenceIdentity::from_page(
                        target.runtime_slot.loaded_page()?,
                    ),
                    target
                        .runtime_slot
                        .page_slot()
                        .renderer_document_lifecycle_binding()?
                        .renderer_document,
                ))
            });
        if native_source.is_none()
            || target.owner_state.navigation_history_document != native_source
        {
            target.owner_state.commit_document_url(
                target_url.clone(),
                main_document_commit.unreachable_url.is_some(),
            );
        }
        target.set_target_security_origin(security_origin);
        target.set_target_secure_context_type(secure_context_type);
        target.owner_state.mark_initial_empty_document_exited();
        Some(())
    }

    pub(super) fn record_native_navigation_history(
        &mut self,
        renderer_page: crate::conn::RendererPageResidenceIdentity,
        document: moli_core::RendererDocumentLifecycleIdentity,
        url: &Url,
    ) {
        let group = self.target().window_identity().name().group();
        let target = self.target_mut();
        if target.owner_state.navigation_history_document
            == Some((renderer_page, document.document))
        {
            return;
        }
        if let Some(previous_title) = target.owner_state.committed_document_title.take() {
            target
                .owner_state
                .refresh_current_navigation_history_title(previous_title);
        }
        target
            .owner_state
            .record_loaded_page_navigation_history_with_group(
                (url.to_string(), String::new()),
                Some(group),
            );
        target.owner_state.navigation_history_document = Some((renderer_page, document.document));
    }

    pub(super) fn clear_pending_navigation_history_update(&mut self) -> Option<()> {
        self.target_mut()
            .owner_state
            .clear_pending_navigation_history_update();
        Some(())
    }

    pub(super) fn install_loaded_navigation_page(
        &mut self,
        page: Page,
        renderer_attachment_commit: LoadedNavigationRendererAttachmentCommit,
        history_url: &Url,
        document: moli_core::RendererDocumentLifecycleIdentity,
    ) -> Option<Result<InstalledNavigationPage>> {
        let browser_context_id = self.browser_context.id.clone();
        let group = self.target().window_identity().name().group();
        Some(
            self.browser_context
                .page_target_mut(&self.target_id)
                .expect("resolved Page target owner must remain live")
                .install_loaded_navigation_page(
                    &browser_context_id,
                    page,
                    renderer_attachment_commit,
                    history_url,
                    document,
                    group,
                ),
        )
    }
}

impl CdpConnection {
    pub(crate) fn target_is_closing_for_owner(&self, owner: &CommandOwnerScope) -> bool {
        if owner
            .resolve_route(self)
            .as_ref()
            .and_then(crate::conn::CdpSessionRoute::browser_context_id)
            .and_then(|id| self.browser_context_by_id(id))
            .is_some_and(|context| context.closing)
        {
            return true;
        }
        if let Some(crate::conn::CdpSessionRoute::DedicatedWorkerTarget {
            browser_context_id,
            target_id,
        }) = owner.resolve_route(self)
        {
            return self
                .browser_context_by_id(&browser_context_id)
                .and_then(|context| context.dedicated_worker_target(&target_id))
                .is_some_and(|target| target.is_retiring());
        }
        self.target_session_owner_ref_for_owner(owner)
            .is_some_and(|owner| owner.target().closing)
    }

    pub(crate) fn page_target_is_closing(&self, target_id: &str) -> bool {
        self.target_session_route_for_target_id(target_id)
            .map(CommandOwnerScope::for_route)
            .is_some_and(|owner| self.target_is_closing_for_owner(&owner))
    }

    pub(crate) fn mark_page_target_closing(&mut self, owner: &CommandOwnerScope) {
        let Some((_, Some(target_id))) = self.target_owner_identity_for_owner(owner) else {
            return;
        };
        if let Some(mut owner) = self.target_session_owner_mut_for_owner(owner) {
            let target = owner.target_mut();
            target.closing = true;
            // Attachment may already be prepared but not yet committed to
            // the control plane. Its session state must close as well.
            for state in target.devtools_sessions.states_mut() {
                state.lifecycle.mark_closing();
            }
        }
        let mut sessions = self.attached_sessions_for_target(&target_id);
        if let Some(tab) = self.tab_target_id_for_page_target_id(&target_id) {
            sessions.extend(self.attached_sessions_for_target(tab));
        }
        for session in sessions {
            if let Some(route) = self.session_route(Some(&session))
                && let Some(plan) =
                    crate::conn::SessionDisposalPlan::for_session_route(&session, &route)
            {
                self.mark_session_closing(&plan);
            }
        }
    }

    pub(crate) fn page_target_host_identity_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<crate::conn::PageTargetHostIdentity> {
        Some(
            self.target_session_owner_ref_for_owner(owner)?
                .target()
                .host_identity(),
        )
    }

    pub(crate) fn navigation_browsing_context_group_for_owner(
        &self,
        owner: &CommandOwnerScope,
        browser_initiated: bool,
    ) -> Option<crate::conn::state::NavigationBrowsingContextGroup> {
        Some(
            self.target_session_owner_ref_for_owner(owner)?
                .navigation_browsing_context_group(browser_initiated),
        )
    }

    pub(crate) fn effective_page_bypass_csp_enabled_for_session_owner(
        &self,
        session_id: Option<&str>,
    ) -> Option<bool> {
        self.target_session_owner_ref(session_id)
            .map(|owner| owner.effective_page_bypass_csp_enabled())
    }

    pub(crate) fn navigation_load_inputs_for_session_owner(
        &self,
        session_id: Option<&str>,
    ) -> TargetNavigationLoadInputs {
        let owner = CommandOwnerScope::capture(self, session_id);
        self.navigation_load_inputs_for_owner(&owner)
    }

    pub(crate) fn navigation_load_inputs_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> TargetNavigationLoadInputs {
        let mut inputs = match self.target_session_owner_ref_for_owner(owner) {
            None => self
                .browser_context
                .as_ref()
                .map(TargetNavigationLoadInputs::from_browser_context_fallback)
                .unwrap_or_else(|| {
                    TargetNavigationLoadInputs::no_loaded_browser_context(
                        self.initial_storage_partition.page_storage_handles(),
                        self.standalone_navigation_engine
                            .ensure()
                            .browser_context_owner_access(),
                    )
                }),
            Some(owner) => owner.navigation_load_inputs(),
        };
        if let Some(browser_context_id) = inputs.browser_context_id.as_deref() {
            inputs.permission_overrides =
                self.effective_permission_overrides_for_browser_context_id(browser_context_id);
        }
        inputs
    }

    pub(crate) fn navigation_initiator_url_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<Url> {
        self.target_session_owner_ref_for_owner(owner)
            .and_then(|owner| owner.navigation_initiator_url())
    }

    pub(crate) fn prepare_navigation_request_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        requested_url: &Url,
        referrer: Option<&str>,
        is_data_url: bool,
    ) -> Option<TargetNavigationRequestPreflight> {
        let fallback_browser_identity = self
            .global_browser_identity_override
            .clone()
            .unwrap_or_else(|| self.base_browser_identity.clone());
        let mut network_request_id_allocator =
            std::mem::take(&mut self.network_request_id_allocator);
        let result = self
            .target_session_owner_mut_for_owner(owner)
            .and_then(|mut resolved| {
                resolved.prepare_navigation_request(
                    requested_url,
                    referrer,
                    is_data_url,
                    &fallback_browser_identity,
                    &mut network_request_id_allocator,
                )
            });
        self.network_request_id_allocator = network_request_id_allocator;
        result
    }

    pub(crate) fn register_pending_fetch_navigation_request_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        pending: PendingFetchNavigation,
    ) -> Option<()> {
        self.target_session_owner_mut_for_owner(owner)?
            .target_mut()
            .fetch_owner
            .register_pending_fetch_navigation_request(pending);
        Some(())
    }

    pub(crate) fn commit_loaded_navigation_target_identity_for_owner(
        &mut self,
        owner: &crate::conn::CommandOwnerScope,
        main_document_commit: &RendererMainDocumentCommit,
        target_url: &Url,
    ) -> Option<()> {
        let prepared_source = self
            .runtime_session_owner_slot_for_owner(owner)?
            .page_slot()
            .prepared_document_output_binding()
            .map(|(page, binding)| (page, binding.renderer_document_identity()));
        let mut target = self.target_session_owner_mut_for_owner(owner)?;
        target.commit_loaded_navigation_target_identity(main_document_commit, target_url)?;
        if let Some((page, document)) = prepared_source {
            target.record_native_navigation_history(page, document, target_url);
        }
        Some(())
    }

    pub(crate) fn install_loaded_navigation_page_for_owner(
        &mut self,
        owner: &crate::conn::CommandOwnerScope,
        page: Page,
        renderer_attachment_commit: LoadedNavigationRendererAttachmentCommit,
        history_url: &Url,
        document: moli_core::RendererDocumentLifecycleIdentity,
    ) -> Option<Result<InstalledNavigationPage>> {
        self.target_session_owner_mut_for_owner(owner)?
            .install_loaded_navigation_page(page, renderer_attachment_commit, history_url, document)
    }

    pub(crate) fn commit_existing_page_navigation_for_owner(
        &mut self,
        owner: &crate::conn::CommandOwnerScope,
        expected: &crate::conn::StablePageNavigationCommitTarget,
        transaction: crate::conn::CommittedRendererAgentAttachment,
        history_url: &Url,
        document: moli_core::RendererDocumentLifecycleIdentity,
    ) -> Option<Result<LoadedNavigationPageCommit>> {
        if self
            .target_page_residence_identity_for_owner(owner)
            .as_ref()
            != Some(&expected.target_page)
        {
            return None;
        }
        let mut resolved = self.target_session_owner_mut_for_owner(owner)?;
        let group = resolved.target().window_identity().name().group();
        Some(resolved.target_mut().commit_existing_page_navigation(
            expected,
            transaction,
            history_url,
            document,
            group,
        ))
    }

    pub(crate) fn initial_document_page_owner_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<InitialDocumentPageOwner> {
        let (browser_context_id, target_id) = self.target_owner_identity_for_owner(owner)?;
        Some(InitialDocumentPageOwner {
            browser_context_id,
            target_id: target_id?,
            page_owner: None,
        })
    }

    pub(crate) fn install_initial_loaded_page_for_page_owner(
        &mut self,
        owner: &InitialDocumentPageOwner,
        page: Page,
        page_creation_artifacts: RendererPageCreationArtifacts,
    ) -> (Result<InitialDocumentPageInstallResult>, Option<Page>) {
        let Some(browser_context) = self.browser_context_by_id_mut(&owner.browser_context_id)
        else {
            return (Ok(InitialDocumentPageInstallResult::Stale), Some(page));
        };
        if !browser_context.can_install_current_initial_empty_document_page(&owner.target_id)
            || owner.page_owner.as_ref().is_some_and(|expected| {
                browser_context
                    .page_target(&owner.target_id)
                    .and_then(|target| target.runtime_slot.pending_page_attachment_id())
                    != Some(expected.page_attachment_id())
            })
        {
            return (Ok(InitialDocumentPageInstallResult::Stale), Some(page));
        }
        let Some(target) = browser_context.page_target_mut(&owner.target_id) else {
            return (Err(crate::conn::NoDocumentLoaded.into()), Some(page));
        };
        let loader_id = target
            .owner_state
            .initial_empty_document_loader_id_if_current()
            .map(str::to_owned);
        target
            .owner_state
            .mark_initial_empty_document_materialized();
        target
            .owner_state
            .clear_committed_document_navigation_state();
        if target.owner_state.committed_document.is_none() {
            target
                .owner_state
                .commit_document_url(page.final_url().clone(), false);
        }
        clear_page_loaded_document_session_state(target);
        let previous = target.replace_loaded_page(Some(page));
        target.runtime_slot.reset_subresource_cursor();
        target.runtime_slot.clear_websocket_artifacts();
        if let Some(loader_id) = loader_id {
            let _ = target
                .runtime_slot
                .page_slot_mut()
                .bind_renderer_document_lifecycle(
                    page_creation_artifacts,
                    None,
                    owner.target_id.clone(),
                    loader_id,
                );
        }
        let result = browser_context
            .assert_target_materialized_initial_empty_document_has_page(&owner.target_id)
            .map(|()| InitialDocumentPageInstallResult::Installed)
            .map_err(Into::into);
        (result, previous)
    }

    pub(crate) fn clear_pending_navigation_history_update_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
    ) -> Option<()> {
        self.target_session_owner_mut_for_owner(owner)?
            .clear_pending_navigation_history_update()
    }

    pub(crate) fn take_crashed_page_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
    ) -> Option<Page> {
        self.target_session_owner_mut_for_owner(owner)?
            .take_crashed_page()
    }

    pub(crate) fn take_loaded_page_after_failed_navigation_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        token: &crate::conn::DocumentNavigationToken,
        expected: Option<&crate::conn::StablePageNavigationCommitTarget>,
    ) -> Option<Page> {
        // A session and even a renderer Page can survive multiple Documents.
        // Cleanup requires both the failed navigation and its captured Page.
        if !self.accepts_pending_document_navigation_for_owner(owner, token)
            || self
                .target_page_residence_identity_for_owner(owner)
                .as_ref()
                != expected.map(|expected| &expected.target_page)
            || self.renderer_page_residence_identity_for_owner(owner)
                != expected.map(|expected| expected.renderer_page)
        {
            return None;
        }
        self.target_session_owner_mut_for_owner(owner)?
            .take_loaded_page_after_failed_navigation()
    }

    pub(crate) fn start_page_target_close(
        &mut self,
        target_id: &str,
        out: &mut Vec<BackgroundProtocolEvent>,
        reason: &'static str,
    ) -> Option<PendingPageTargetClose> {
        let primary_route = self.target_session_route_for_target_id(target_id)?;
        let browser_context_id = primary_route.browser_context_id()?.to_owned();
        self.browser_context_by_id(&browser_context_id)?
            .page_target(target_id)?;
        let primary_owner = CommandOwnerScope::for_route(primary_route);
        out.extend(
            crate::domains::page::dismiss_javascript_dialogs_for_target_close(self, &primary_owner),
        );
        let session_owners = self
            .page_event_session_ids_for_owner(&primary_owner)
            .into_iter()
            .map(|session_id| {
                session_id
                    .as_deref()
                    .map(CommandOwnerScope::for_session)
                    .unwrap_or_else(|| primary_owner.clone())
            })
            .collect::<Vec<_>>();
        let mut claimed_await_events = Vec::new();
        for owner in &session_owners {
            self.fail_pending_inspector_awaits_for_owner_background_events_into(
                out,
                &mut claimed_await_events,
                owner,
                reason,
            );
        }
        out.extend(claimed_await_events);

        for session_id in self.attached_sessions_for_target(target_id) {
            if let Some(route) = self.session_route(Some(&session_id))
                && let Some(plan) =
                    crate::conn::SessionDisposalPlan::for_session_route(&session_id, &route)
            {
                self.mark_session_closing(&plan);
            }
        }

        let (target, primary_session_id, attached_session_ids, collected_network_data_artifacts) = {
            let browser_context = self.browser_context_by_id_mut(&browser_context_id)?;
            let mut target = browser_context.take_page_target_for_close(target_id)?;
            // Revoke installation and release modal waits in the finite close
            // commit, before any queued Native teardown can wait on that Page.
            target.javascript_dialog_state.clear();
            target.runtime_slot.retire_javascript_dialog_scope();
            if target
                .runtime_slot
                .has_initial_document_page_build_in_progress()
            {
                target
                    .runtime_slot
                    .fail_initial_document_page_build(reason.to_owned());
            }
            // Native teardown can be queued behind this request. Cancel it
            // while retiring the host, rather than waiting for the owned host
            // (and its request) to be dropped after teardown has completed.
            target.runtime_slot.clear_document_navigation_state();
            let collected_network_data_artifacts =
                target.runtime_slot.collected_network_data_artifacts();
            let attached_session_ids = target
                .devtools_sessions
                .attached_session_ids()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let primary_session_id = target.session_id().map(str::to_owned);
            (
                target,
                primary_session_id,
                attached_session_ids,
                collected_network_data_artifacts,
            )
        };
        Some(PendingPageTargetClose {
            target,
            closed: ClosedPageTarget {
                target_id: target_id.to_owned(),
                primary_session_id,
                attached_session_ids,
            },
            collected_network_data_artifacts,
        })
    }

    pub(crate) fn target_session_owner_aggregate_fetch_config_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<TargetFetchConfig> {
        Some(
            self.resource_target_state_for_owner(owner)?
                .fetch_owner
                .config_snapshot(),
        )
    }

    pub(crate) fn target_page_session_state_for_session(
        &self,
        session_id: Option<&str>,
    ) -> Option<&TargetPageSessionState> {
        self.target_session_owner_ref(session_id)?
            .page_session_state()
    }

    pub(crate) fn target_page_session_state_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<&TargetPageSessionState> {
        self.target_session_owner_ref_for_owner(owner)?
            .page_session_state()
    }

    pub(crate) fn owner_has_pending_javascript_dialog(&self, owner: &CommandOwnerScope) -> bool {
        self.target_session_owner_ref_for_owner(owner)
            .is_some_and(|owner| owner.target().has_pending_javascript_dialog())
    }

    /// Includes dialogs from the addressed Page's child frames and DevTools sessions.
    pub fn has_pending_javascript_dialog_for_devtools_context(
        &self,
        context: &AutomationContext,
    ) -> bool {
        self.command_owner_scope_for_devtools_context(context)
            .is_some_and(|owner| self.owner_has_pending_javascript_dialog(&owner))
    }

    pub(crate) fn target_devtools_session_state_for_session(
        &self,
        session_id: Option<&str>,
    ) -> Option<&DevToolsSessionState> {
        self.target_session_owner_ref(session_id)?
            .devtools_session_state()
    }

    pub(crate) fn target_devtools_session_state_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<&DevToolsSessionState> {
        self.target_session_owner_ref_for_owner(owner)?
            .devtools_session_state()
    }

    pub(crate) fn with_target_javascript_dialog_state_for_owner_mut<R>(
        &mut self,
        owner: &CommandOwnerScope,
        f: impl FnOnce(&mut crate::conn::TargetJavaScriptDialogState) -> R,
    ) -> Option<R> {
        let mut authoritative = self.target_session_owner_mut_for_owner(owner)?;
        Some(f(&mut authoritative.target_mut().javascript_dialog_state))
    }

    pub(crate) fn target_javascript_dialog_state_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<&crate::conn::TargetJavaScriptDialogState> {
        let authoritative = self.target_session_owner_ref_for_owner(owner)?;
        Some(&authoritative.target().javascript_dialog_state)
    }

    pub(crate) fn target_runtime_session_state_for_session(
        &self,
        session_id: Option<&str>,
    ) -> Option<&TargetRuntimeSessionState> {
        self.target_session_owner_ref(session_id)?
            .runtime_session_state()
    }

    pub(crate) fn target_runtime_session_state_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<&TargetRuntimeSessionState> {
        self.target_session_owner_ref_for_owner(owner)?
            .runtime_session_state()
    }

    pub(crate) fn target_runtime_configuration_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<&TargetRuntimeSessionState> {
        self.target_session_owner_ref_for_owner(owner)?
            .runtime_configuration()
    }

    pub(crate) fn target_runtime_bindings_for_renderer_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Vec<RuntimeBindingDefinition> {
        self.target_session_owner_ref_for_owner(owner)
            .map(|owner| owner.runtime_bindings_for_renderer())
            .unwrap_or_default()
    }

    pub(crate) fn target_runtime_bindings_for_current_inspector_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Vec<RuntimeBindingDefinition> {
        self.target_session_owner_ref_for_owner(owner)
            .and_then(|owner| owner.devtools_session_state())
            .map(|state| state.runtime_bindings.clone())
            .unwrap_or_default()
    }

    pub(crate) fn target_renderer_runtime_inspector_session_id_for_session(
        &self,
        session_id: Option<&str>,
    ) -> Option<String> {
        self.target_session_owner_ref(session_id)
            .and_then(|owner| owner.renderer_runtime_inspector_session_id())
    }

    pub(crate) fn target_renderer_runtime_inspector_session_id_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<String> {
        self.target_session_owner_ref_for_owner(owner)
            .and_then(|owner| owner.renderer_runtime_inspector_session_id())
    }

    pub(crate) fn target_owner_state_for_session(
        &self,
        session_id: Option<&str>,
    ) -> Option<&TargetOwnerState> {
        Some(
            self.target_session_owner_ref(session_id)?
                .target_owner_state(),
        )
    }

    pub(crate) fn target_owner_state_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<&TargetOwnerState> {
        Some(
            self.target_session_owner_ref_for_owner(owner)?
                .target_owner_state(),
        )
    }

    pub(crate) fn target_owner_has_bidi_channel_preload_script_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> bool {
        let target_owner_has_script = self
            .target_owner_state_for_owner(owner)
            .is_some_and(TargetOwnerState::has_bidi_channel_preload_script);
        if target_owner_has_script {
            return true;
        }
        self.target_owner_identity_for_owner(owner)
            .and_then(|(browser_context_id, _)| self.browser_context_by_id(&browser_context_id))
            .is_some_and(|browser_context| {
                browser_context.has_context_bidi_channel_preload_script()
            })
    }

    pub(crate) fn target_owner_bidi_channel_preload_handoffs_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Vec<BidiPreloadChannelHandoff> {
        let mut handoffs = Vec::new();
        if let Some(owner_state) = self.target_owner_state_for_owner(owner) {
            handoffs.extend(
                owner_state
                    .document_start_scripts
                    .iter()
                    .flat_map(|(_, script)| script.bidi_channel_handoffs.clone()),
            );
        }
        if let Some(browser_context) = self
            .target_owner_identity_for_owner(owner)
            .and_then(|(browser_context_id, _)| self.browser_context_by_id(&browser_context_id))
        {
            handoffs.extend(
                browser_context
                    .context_preload_scripts
                    .iter()
                    .flat_map(|(_, script)| script.bidi_channel_handoffs.clone()),
            );
        }
        handoffs
    }

    pub(crate) fn with_target_owner_state_for_session_mut<R>(
        &mut self,
        session_id: Option<&str>,
        f: impl FnOnce(&mut TargetOwnerState) -> R,
    ) -> Option<R> {
        let owner = CommandOwnerScope::capture(self, session_id);
        self.with_target_owner_state_for_owner_mut(&owner, f)
    }

    pub(crate) fn with_target_owner_state_for_owner_mut<R>(
        &mut self,
        owner: &CommandOwnerScope,
        f: impl FnOnce(&mut TargetOwnerState) -> R,
    ) -> Option<R> {
        Some(
            self.target_session_owner_mut_for_owner(owner)?
                .mutate_target_owner_state(f),
        )
    }

    pub(crate) fn with_target_devtools_session_state_for_session_mut<R>(
        &mut self,
        session_id: Option<&str>,
        f: impl FnOnce(&mut DevToolsSessionState) -> R,
    ) -> Option<R> {
        self.target_session_owner_mut(session_id)?
            .mutate_session_state(|mut state| Some(f(state.devtools_session_state_mut())))
    }

    pub(crate) fn with_target_devtools_session_state_for_owner_mut<R>(
        &mut self,
        owner: &CommandOwnerScope,
        f: impl FnOnce(&mut DevToolsSessionState) -> R,
    ) -> Option<R> {
        self.target_session_owner_mut_for_owner(owner)?
            .mutate_session_state(|mut state| Some(f(state.devtools_session_state_mut())))
    }

    pub(crate) fn target_owner_identity_for_session(
        &self,
        session_id: Option<&str>,
    ) -> Option<(String, Option<String>)> {
        Some(self.target_session_owner_ref(session_id)?.owner_identity())
    }

    pub(crate) fn target_owner_identity_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<(String, Option<String>)> {
        if owner.session_id().is_none()
            && let Some(CdpSessionRoute::BrowserContext { browser_context_id }) =
                owner.explicit_route()
        {
            return self
                .browser_context_by_id(browser_context_id)
                .map(|_| (browser_context_id.clone(), None));
        }
        Some(
            self.target_session_owner_ref_for_owner(owner)?
                .owner_identity(),
        )
    }

    /// Captures the exact target-local Page residence currently addressed by
    /// `session_id`.
    ///
    /// The connection actor is mutably borrowed while a renderer output is
    /// taken, so callers can capture this identity immediately before starting
    /// that Page command and attach it to the returned prepared payload. A
    /// target without an installed Page has no current Page residence.
    pub(crate) fn target_page_residence_identity_for_session(
        &self,
        session_id: Option<&str>,
    ) -> Option<TargetPageResidenceIdentity> {
        let owner = CommandOwnerScope::capture(self, session_id);
        self.target_page_residence_identity_for_owner(&owner)
    }

    pub(crate) fn target_page_residence_identity_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<TargetPageResidenceIdentity> {
        let (browser_context_id, routed_target_id) = self.target_owner_identity_for_owner(owner)?;
        // Context-scoped work may not carry a Page id. Freeze its concrete
        // active target before an async boundary so later foreground changes
        // cannot redirect output from the old Page.
        let target_id = routed_target_id.or_else(|| {
            self.browser_context_by_id(&browser_context_id)
                .and_then(|browser_context| browser_context.active_target_id())
                .map(str::to_owned)
        });
        let page_attachment_id = self
            .runtime_session_owner_slot_for_owner(owner)?
            .page_attachment_id()?;
        Some(TargetPageResidenceIdentity::new(
            browser_context_id,
            target_id,
            page_attachment_id,
        ))
    }

    pub(crate) fn synthetic_scroll_admissions_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<crate::conn::command_admission::CommandAdmissionQueue> {
        let slot = self.runtime_session_owner_slot_for_owner(owner)?;
        Some(slot.page_slot().synthetic_scroll_admissions.clone())
    }

    /// Captures the reserved residence of the Page currently being built for
    /// `session_id`.
    ///
    /// Renderer construction can open and publish into its output stream
    /// before protocol commits that Page into the target slot. The reservation
    /// therefore owns an explicit attachment id before renderer work starts;
    /// callers never predict that identity from mutable current-Page state.
    pub(crate) fn pending_target_page_residence_identity_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<TargetPageResidenceIdentity> {
        let (browser_context_id, routed_target_id) = self.target_owner_identity_for_owner(owner)?;
        let target_id = routed_target_id.or_else(|| {
            self.browser_context_by_id(&browser_context_id)
                .and_then(|browser_context| browser_context.active_target_id())
                .map(str::to_owned)
        });
        let page_attachment_id = self
            .runtime_session_owner_slot_for_owner(owner)?
            .pending_page_attachment_id()?;
        Some(TargetPageResidenceIdentity::new(
            browser_context_id,
            target_id,
            page_attachment_id,
        ))
    }

    pub(crate) fn reserve_target_page_residence_identity_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        renderer_page: crate::conn::RendererPageResidenceIdentity,
    ) -> Option<TargetPageResidenceIdentity> {
        let (browser_context_id, routed_target_id) = self.target_owner_identity_for_owner(owner)?;
        let target_id = routed_target_id.or_else(|| {
            self.browser_context_by_id(&browser_context_id)
                .and_then(|browser_context| browser_context.active_target_id())
                .map(str::to_owned)
        });
        let page_attachment_id = self
            .runtime_session_owner_slot_mut_for_owner(owner)?
            .reserve_renderer_page_attachment(renderer_page);
        Some(TargetPageResidenceIdentity::new(
            browser_context_id,
            target_id,
            page_attachment_id,
        ))
    }

    /// Checks that deferred Page-owned work still addresses the same target
    /// Page-slot residence from which it was captured.
    pub(crate) fn target_page_residence_identity_is_current(
        &self,
        expected: &TargetPageResidenceIdentity,
    ) -> bool {
        self.browser_context_by_id(expected.browser_context_id())
            .is_some_and(|browser_context| {
                browser_context.target_page_residence_is_current(expected)
            })
    }

    /// Output may belong to a Native commit before the Page handle is adopted.
    /// This grants no permission to execute Page commands during that handoff.
    pub(crate) fn target_page_output_residence_is_current(
        &self,
        expected: &TargetPageResidenceIdentity,
    ) -> bool {
        self.browser_context_by_id(expected.browser_context_id())
            .is_some_and(|context| context.target_page_output_residence_is_current(expected))
    }

    /// Captures a revocable native capability only after the publication's
    /// original Page identity has been admitted. Current Page access remains
    /// guarded separately while a navigation is awaiting adoption.
    pub(crate) fn capture_document_output_command_target(
        &mut self,
        owner: &CommandOwnerScope,
        page_owner: &crate::conn::TargetPageResidenceIdentity,
        renderer_page: crate::conn::RendererPageResidenceIdentity,
        document: moli_core::RendererDocumentLifecycleIdentity,
    ) -> Result<moli_core::page::PageDocumentCommandTarget> {
        if document.frame.page_id != renderer_page.page_id()
            || !self
                .runtime_session_owner_slot_for_owner(owner)
                .is_some_and(|slot| {
                    slot.routes_current_renderer_page_owner(
                        renderer_page,
                        page_owner.page_attachment_id(),
                    )
                })
        {
            return Err(crate::conn::NoDocumentLoaded.into());
        }
        if let Some(page) = self.loaded_page_mut_for_owner(owner)
            && crate::conn::RendererPageResidenceIdentity::from_page(page) == renderer_page
        {
            return page.document_command_target(document);
        }
        let inputs = self.navigation_load_inputs_for_owner(owner);
        self.navigation_engine_for_load_inputs_mut(&inputs)
            .ok_or(crate::conn::NoDocumentLoaded)?
            .document_command_target(renderer_page.owner_local_host_id(), document)
    }

    pub(crate) fn target_page_output_attachment_for_renderer_page(
        &self,
        owner: &CommandOwnerScope,
        renderer_page: crate::conn::RendererPageResidenceIdentity,
    ) -> Option<crate::conn::TargetPageProtocolAttachmentIdentity> {
        let slot = self.runtime_session_owner_slot_for_owner(owner)?;
        [
            self.target_page_residence_identity_for_owner(owner),
            self.pending_target_page_residence_identity_for_owner(owner),
        ]
        .into_iter()
        .flatten()
        .find(|page| {
            slot.routes_current_renderer_page_owner(renderer_page, page.page_attachment_id())
                && self.target_page_output_residence_is_current(page)
        })
        .map(|page| {
            crate::conn::TargetPageProtocolAttachmentIdentity::new(
                page,
                owner.session_id().map(str::to_owned),
            )
        })
    }

    pub(crate) fn target_page_output_attachment_is_current(
        &self,
        expected: &crate::conn::TargetPageProtocolAttachmentIdentity,
    ) -> bool {
        if self.target_page_protocol_attachment_identity_is_current(expected) {
            return true;
        }
        let owner = CommandOwnerScope::for_page_attachment(expected);
        self.pending_target_page_residence_identity_for_owner(&owner)
            .as_ref()
            == Some(expected.page_owner())
            && self.target_page_output_residence_is_current(expected.page_owner())
    }

    pub(crate) fn capture_target_page_residence_token_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
    ) -> Option<crate::conn::TargetPageResidenceToken> {
        self.runtime_session_owner_slot_mut_for_owner(owner)?
            .page_slot_mut()
            .page_residence_token()
    }

    /// Captures the exact protocol attachment currently addressing a Page.
    pub(crate) fn target_page_protocol_attachment_identity_for_session(
        &self,
        session_id: Option<&str>,
    ) -> Option<crate::conn::TargetPageProtocolAttachmentIdentity> {
        let owner = CommandOwnerScope::capture(self, session_id);
        self.target_page_protocol_attachment_identity_for_owner(&owner)
    }

    pub(crate) fn target_page_protocol_attachment_identity_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<crate::conn::TargetPageProtocolAttachmentIdentity> {
        Some(crate::conn::TargetPageProtocolAttachmentIdentity::new(
            self.target_page_residence_identity_for_owner(owner)
                .or_else(|| self.pending_target_page_residence_identity_for_owner(owner))?,
            owner.session_id().map(str::to_owned),
        ))
    }

    /// Captures the renderer-side identity of the Page currently addressed by
    /// `session_id`.
    ///
    /// The returned identity is self-contained and must not be reconstructed
    /// later from a session that may then address another Page.
    #[cfg(test)]
    pub(crate) fn renderer_page_residence_identity_for_session_owner(
        &self,
        session_id: Option<&str>,
    ) -> Option<crate::conn::RendererPageResidenceIdentity> {
        let owner = CommandOwnerScope::capture(self, session_id);
        self.renderer_page_residence_identity_for_owner(&owner)
    }

    pub(crate) fn renderer_page_residence_identity_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<crate::conn::RendererPageResidenceIdentity> {
        self.runtime_session_owner_slot_for_owner(owner)?
            .loaded_page()
            .map(crate::conn::RendererPageResidenceIdentity::from_page)
    }

    /// Resolves the exact protocol attachment named by one renderer inspector
    /// output route, while proving that it still belongs to the Page whose
    /// source snapshot is being captured.
    ///
    /// The renderer uses `None` for the target's primary inspector session and
    /// the concrete CDP session id for attached sessions. Deferred protocol
    /// output must translate that renderer-local convention once, at capture
    /// time. Looking it up again during drain could route an old Page's
    /// response or notification through a replacement Page or an unrelated
    /// contextual command session.
    pub(crate) fn renderer_inspector_protocol_owner_for_source(
        &self,
        source_owner: &crate::conn::CommandOwnerScope,
        renderer_inspector_session_id: Option<&str>,
    ) -> Option<CommandOwnerScope> {
        let source_target = self.target_owner_identity_for_owner(source_owner)?;
        let protocol_session_id = renderer_inspector_session_id
            .map(str::to_owned)
            .or_else(|| self.runtime_session_owner_primary_session_id_for_owner(source_owner));
        let protocol_owner = protocol_session_id
            .as_deref()
            .map(CommandOwnerScope::for_session)
            .unwrap_or_else(|| source_owner.clone());
        if self
            .target_owner_identity_for_owner(&protocol_owner)
            .as_ref()
            != Some(&source_target)
            || self
                .target_renderer_runtime_inspector_session_id_for_owner(&protocol_owner)
                .as_deref()
                != renderer_inspector_session_id
        {
            return None;
        }
        Some(protocol_owner)
    }

    /// Derives an installed Page capability for DOM output and owner actions.
    /// Runtime replies can settle without it; pending Document observations
    /// use their exact Native Page output authority instead.
    pub(crate) fn target_page_protocol_attachment_identity_for_renderer_inspector_owner(
        &self,
        source_owner: &CommandOwnerScope,
        renderer_inspector_session_id: Option<&str>,
    ) -> Option<crate::conn::TargetPageProtocolAttachmentIdentity> {
        let source = self.target_page_protocol_attachment_identity_for_owner(source_owner)?;
        let protocol_owner = self.renderer_inspector_protocol_owner_for_source(
            source_owner,
            renderer_inspector_session_id,
        )?;
        let attachment =
            self.target_page_protocol_attachment_identity_for_owner(&protocol_owner)?;
        (attachment.page_owner() == source.page_owner()).then_some(attachment)
    }

    /// Checks both the target Page residence and the session that originally
    /// captured an attachment-sensitive output.
    pub(crate) fn target_page_protocol_attachment_identity_is_current(
        &self,
        expected: &crate::conn::TargetPageProtocolAttachmentIdentity,
    ) -> bool {
        if let Some(session_id) = expected.session_id() {
            return self
                .target_page_protocol_attachment_identity_for_session(Some(session_id))
                .as_ref()
                == Some(expected);
        }
        self.target_page_residence_identity_is_current(expected.page_owner())
    }

    /// Binds renderer-produced child-frame activity to the Page attachment
    /// that captured it and to the exact root Document reported by the same
    /// renderer snapshot.
    pub(crate) fn target_root_document_protocol_attachment_identity_for_owner(
        &self,
        owner: &CommandOwnerScope,
        root_document: moli_core::RendererDocumentLifecycleIdentity,
    ) -> Option<crate::conn::TargetRootDocumentProtocolAttachmentIdentity> {
        let binding = crate::conn::TargetRootDocumentProtocolAttachmentIdentity::new(
            self.target_page_protocol_attachment_identity_for_owner(owner)?,
            root_document,
        );
        self.target_root_document_protocol_attachment_identity_is_current(&binding)
            .then_some(binding)
    }

    /// Captures the exact Native Document that owns concrete child output.
    /// It can already have committed while protocol adoption is still waiting;
    /// this route grants no authority to start work on that unbound Document.
    pub(crate) fn target_root_document_output_identity_for_owner(
        &self,
        owner: &CommandOwnerScope,
        root_document: moli_core::RendererDocumentLifecycleIdentity,
    ) -> Option<crate::conn::TargetRootDocumentProtocolAttachmentIdentity> {
        let prepared = self
            .runtime_session_owner_slot_for_owner(owner)?
            .page_slot()
            .prepared_document_output_binding();
        let Some((_, binding)) = prepared else {
            return self
                .target_root_document_protocol_attachment_identity_for_owner(owner, root_document);
        };
        if binding.renderer_document_identity() != root_document {
            return None;
        }
        let page_owner = self
            .pending_target_page_residence_identity_for_owner(owner)
            .filter(|page| page.page_attachment_id() == binding.page_attachment_id)
            .or_else(|| self.target_page_residence_identity_for_owner(owner))
            .filter(|page| page.page_attachment_id() == binding.page_attachment_id)?;
        Some(
            crate::conn::TargetRootDocumentProtocolAttachmentIdentity::new(
                crate::conn::TargetPageProtocolAttachmentIdentity::new(
                    page_owner,
                    owner.session_id().map(str::to_owned),
                ),
                root_document,
            ),
        )
    }

    pub(crate) fn target_root_document_output_identity_is_current(
        &self,
        expected: &crate::conn::TargetRootDocumentProtocolAttachmentIdentity,
    ) -> bool {
        let owner = CommandOwnerScope::for_page_attachment(expected.attachment());
        self.target_root_document_output_identity_for_owner(&owner, expected.root_document())
            .as_ref()
            == Some(expected)
    }

    pub(crate) fn accepts_same_document_navigation_for_owner(
        &self,
        owner: &CommandOwnerScope,
        residence: &TargetPageResidenceIdentity,
        source: moli_core::RendererDocumentLifecycleIdentity,
    ) -> bool {
        if !self.target_page_output_residence_is_current(residence) {
            return false;
        }
        let Some(slot) = self.runtime_session_owner_slot_for_owner(owner) else {
            return false;
        };
        let page_slot = slot.page_slot();
        let prepared = page_slot.prepared_document_output_binding();
        let binding = prepared
            .as_ref()
            .map(|(_, binding)| binding)
            .or_else(|| page_slot.renderer_document_lifecycle_binding());
        binding.is_some_and(|binding| {
            binding.page_attachment_id == residence.page_attachment_id()
                && binding.renderer_frame == source.frame
                && binding.renderer_document == source.document
        })
    }

    pub(crate) fn update_prepared_document_url_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        residence: &TargetPageResidenceIdentity,
        navigation: &moli_core::page::RendererDocumentSourcedSameDocumentNavigation,
    ) {
        if let Some(slot) = self.runtime_session_owner_slot_mut_for_owner(owner) {
            slot.page_slot_mut()
                .update_prepared_document_url(residence.page_attachment_id(), navigation);
        }
    }

    /// Authorizes deferred child-frame owner actions only while both the
    /// protocol attachment and the root renderer Document remain exact.
    pub(crate) fn target_root_document_protocol_attachment_identity_is_current(
        &self,
        expected: &crate::conn::TargetRootDocumentProtocolAttachmentIdentity,
    ) -> bool {
        if !self.target_page_protocol_attachment_identity_is_current(expected.attachment()) {
            return false;
        }
        // An implicit attachment may belong to an unattached background Page.
        // Its frozen residence, not the currently selected Page for session=None,
        // determines which renderer Document has authority over this output.
        let residence = expected.attachment().page_owner();
        let route = match residence.target_id() {
            Some(target_id) => CdpSessionRoute::PageTarget {
                browser_context_id: residence.browser_context_id().to_owned(),
                target_id: target_id.to_owned(),
                session_key: moli_page_types::DevToolsSessionKey::Primary,
            },
            None => CdpSessionRoute::BrowserContext {
                browser_context_id: residence.browser_context_id().to_owned(),
            },
        };
        self.runtime_session_owner_slot_for_owner(&CommandOwnerScope::for_route(route))
            .and_then(|slot| slot.page_slot().renderer_document_lifecycle_binding())
            .map(crate::conn::CommittedRendererDocumentBinding::renderer_document_identity)
            == Some(expected.root_document())
    }

    pub(crate) fn target_root_document_lifecycle_identity_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<moli_core::RendererDocumentLifecycleIdentity> {
        self.runtime_session_owner_slot_for_owner(owner)?
            .page_slot()
            .renderer_document_lifecycle_binding()
            .map(crate::conn::CommittedRendererDocumentBinding::renderer_document_identity)
    }

    /// Resolves one concrete Page attachment for a target-owned event.
    ///
    /// The primary Page session is preferred, followed by a stable attached
    /// session. The implicit `None` attachment is valid only for the currently
    /// active browser context and target; an unattached background target has
    /// no protocol destination.
    pub(crate) fn target_page_protocol_attachment_identity_for_target(
        &self,
        browser_context_id: &str,
        target_id: &str,
    ) -> Option<crate::conn::TargetPageProtocolAttachmentIdentity> {
        let owner = self.target_page_output_owner_for_target(browser_context_id, target_id)?;
        let attachment = self.target_page_protocol_attachment_identity_for_owner(&owner)?;
        (attachment.page_owner().browser_context_id() == browser_context_id
            && attachment.page_owner().target_id() == Some(target_id))
        .then_some(attachment)
    }

    /// Selects a frontend destination independently of Page-handle adoption.
    /// This resolves session configuration and output routing, not Page access.
    pub(crate) fn target_page_output_owner_for_target(
        &self,
        browser_context_id: &str,
        target_id: &str,
    ) -> Option<CommandOwnerScope> {
        let browser_context = self.browser_context_by_id(browser_context_id)?;
        let primary_session_id = if browser_context.is_active_target(target_id) {
            browser_context.active_session_id_owned()
        } else {
            browser_context
                .background_target(target_id)?
                .session_id()
                .map(str::to_owned)
        };
        let session_id = primary_session_id
            .or_else(|| {
                browser_context
                    .attached_session_ids_for_target(target_id)
                    .into_iter()
                    .next()
            })
            .map(Some)
            .or_else(|| {
                (browser_context.is_active_target(target_id)
                    && self
                        .browser_context
                        .as_ref()
                        .is_some_and(|active| active.id == browser_context_id))
                .then_some(None)
            })?;
        let owner = session_id
            .as_deref()
            .map(CommandOwnerScope::for_session)
            .unwrap_or_else(|| {
                CommandOwnerScope::for_route(CdpSessionRoute::PageTarget {
                    browser_context_id: browser_context_id.to_owned(),
                    target_id: target_id.to_owned(),
                    session_key: DevToolsSessionKey::Primary,
                })
            });
        self.target_owner_identity_for_owner(&owner)
            .is_some_and(|(context, target)| {
                context == browser_context_id && target.as_deref() == Some(target_id)
            })
            .then_some(owner)
    }

    pub(crate) fn runtime_context_owner_identity_for_session(
        &self,
        session_id: Option<&str>,
    ) -> Option<(String, Option<String>)> {
        if let Some(
            CdpSessionRoute::SharedWorkerTarget {
                browser_context_id,
                target_id,
            }
            | CdpSessionRoute::DedicatedWorkerTarget {
                browser_context_id,
                target_id,
            }
            | CdpSessionRoute::ServiceWorkerTarget {
                browser_context_id,
                target_id,
            },
        ) = self.session_route(session_id)
        {
            return Some((browser_context_id, Some(target_id)));
        }
        self.target_owner_identity_for_session(session_id)
    }

    pub(crate) fn runtime_session_owner_slot_mut(
        &mut self,
        session_id: Option<&str>,
    ) -> Option<&mut TargetRuntimeSlot> {
        let owner = CommandOwnerScope::capture(self, session_id);
        self.runtime_session_owner_slot_mut_for_owner(&owner)
    }

    pub(crate) fn runtime_session_owner_slot_mut_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
    ) -> Option<&mut TargetRuntimeSlot> {
        Some(
            self.resource_target_state_mut_for_owner(owner)?
                .into_runtime_slot_for_command(),
        )
    }

    pub(crate) fn runtime_session_owner_slot(
        &self,
        session_id: Option<&str>,
    ) -> Option<&TargetRuntimeSlot> {
        let owner = CommandOwnerScope::capture(self, session_id);
        self.runtime_session_owner_slot_for_owner(&owner)
    }

    pub(crate) fn runtime_session_owner_slot_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<&TargetRuntimeSlot> {
        Some(self.resource_target_state_for_owner(owner)?.runtime_slot)
    }

    pub(crate) fn runtime_session_owner_primary_session_id(
        &self,
        session_id: Option<&str>,
    ) -> Option<String> {
        let owner = CommandOwnerScope::capture(self, session_id);
        self.runtime_session_owner_primary_session_id_for_owner(&owner)
    }

    pub(crate) fn runtime_session_owner_primary_session_id_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<String> {
        self.target_session_owner_ref_for_owner(owner)?
            .primary_session_id()
    }

    pub(crate) fn page_event_session_ids_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Vec<Option<String>> {
        let Some((browser_context_id, target_id)) = self.target_owner_identity_for_owner(owner)
        else {
            return vec![owner.session_id().map(str::to_owned)];
        };
        let Some(browser_context) = self.browser_context_by_id(&browser_context_id) else {
            return vec![owner.session_id().map(str::to_owned)];
        };
        let Some(target_id) = target_id else {
            return vec![owner.session_id().map(str::to_owned)];
        };

        let mut session_ids = Vec::new();
        let primary_session_id = if browser_context.active_target_id() == Some(target_id.as_str()) {
            browser_context.active_session_id_owned()
        } else {
            browser_context
                .background_target(&target_id)
                .and_then(|target| target.session_id().map(str::to_owned))
        };
        let primary_event_session_id =
            primary_session_id.or_else(|| owner.session_id().map(str::to_owned));
        session_ids.push(primary_event_session_id.clone());
        for attached_session_id in browser_context.attached_session_ids_for_target(&target_id) {
            if primary_event_session_id.as_deref() != Some(attached_session_id.as_str()) {
                session_ids.push(Some(attached_session_id));
            }
        }
        session_ids
    }

    pub(crate) fn subscribed_page_event_session_ids_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Vec<Option<String>> {
        self.page_event_session_ids_for_owner(owner)
            .into_iter()
            .filter(|event_session_id| {
                let event_owner = event_session_id
                    .as_deref()
                    .map(CommandOwnerScope::for_session)
                    .unwrap_or_else(|| owner.clone());
                self.target_page_session_state_for_owner(&event_owner)
                    .is_some_and(|state| state.page_domain_enabled)
            })
            .collect()
    }

    /// Captures every exact Page attachment that should observe one Page
    /// event produced for `session_id`'s owner.
    ///
    /// The returned identities freeze both the capture-time session and the
    /// Page-slot residence. A deferred output may later authorize these
    /// identities, but must never call `page_event_session_ids_for_session_owner`
    /// again: doing so could route an old Page's historical event through a
    /// replacement Page or a newly active implicit attachment.
    pub(crate) fn page_event_protocol_attachments_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<Vec<crate::conn::TargetPageProtocolAttachmentIdentity>> {
        let source = self.target_page_protocol_attachment_identity_for_owner(owner)?;
        let attachments = self
            .subscribed_page_event_session_ids_for_owner(owner)
            .into_iter()
            .map(|event_session_id| {
                let event_owner = event_session_id
                    .as_deref()
                    .map(CommandOwnerScope::for_session)
                    .unwrap_or_else(|| owner.clone());
                self.target_page_protocol_attachment_identity_for_owner(&event_owner)
            })
            .collect::<Option<Vec<_>>>()?;
        (!attachments.is_empty()
            && attachments
                .iter()
                .all(|attachment| attachment.page_owner() == source.page_owner()))
        .then_some(attachments)
    }

    /// Captures every exact attachment that had enabled the CDP `Runtime`
    /// domain when one target-owned Runtime fact was ingested.
    ///
    /// The renderer publishes asynchronous exceptions once per target, not
    /// once per Inspector session. Freeze the audience at ingress so a later
    /// detach, target replacement, or `Runtime.enable` cannot retarget that
    /// historical fact.
    pub(crate) fn runtime_event_protocol_attachments_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<Vec<crate::conn::TargetPageProtocolAttachmentIdentity>> {
        let source = self.target_page_protocol_attachment_identity_for_owner(owner)?;
        let attachments = self
            .page_event_session_ids_for_owner(owner)
            .into_iter()
            .filter(|event_session_id| {
                let event_owner = event_session_id
                    .as_deref()
                    .map(CommandOwnerScope::for_session)
                    .unwrap_or_else(|| owner.clone());
                self.target_runtime_session_state_for_owner(&event_owner)
                    .is_some_and(|state| state.runtime_frontend_enabled)
            })
            .map(|event_session_id| {
                let event_owner = event_session_id
                    .as_deref()
                    .map(CommandOwnerScope::for_session)
                    .unwrap_or_else(|| owner.clone());
                self.target_page_protocol_attachment_identity_for_owner(&event_owner)
            })
            .collect::<Option<Vec<_>>>()?;
        attachments
            .iter()
            .all(|attachment| attachment.page_owner() == source.page_owner())
            .then_some(attachments)
    }

    pub(crate) fn runtime_session_owner_committed_url_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<&Url> {
        self.target_session_owner_ref_for_owner(owner)?
            .target()
            .committed_url()
    }

    pub(crate) fn runtime_session_owner_document_url_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<&str> {
        self.target_session_owner_ref_for_owner(owner)?
            .target()
            .document_url()
    }

    pub(crate) fn runtime_session_owner_reload_url_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<&str> {
        let target = self.target_session_owner_ref_for_owner(owner)?.target();
        target
            .initial_pending_url()
            .or_else(|| target.committed_url().map(Url::as_str))
    }

    pub(crate) fn runtime_session_owner_fragment_source_url_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<&Url> {
        let target = self.target_session_owner_ref_for_owner(owner)?.target();
        if target.owner_state.target_crash_state.is_crashed()
            || target
                .runtime_slot()
                .page_slot()
                .has_pending_cross_document_commit()
            || (!target.has_loaded_page()
                && target.owner_state.is_on_initial_empty_document() != Some(true))
        {
            return None;
        }
        let document = target.owner_state.committed_document.as_ref()?;
        (!document.is_error_document).then_some(&document.url)
    }

    pub(crate) fn runtime_session_owner_pending_initial_navigation_url_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<&str> {
        self.target_session_owner_ref_for_owner(owner)?
            .target_owner_state()
            .pending_initial_navigation_url()
    }

    /// Compare discovery's URL across one synchronous initial-navigation transition.
    pub(crate) fn with_initial_navigation_url_change<T>(
        &mut self,
        owner: &CommandOwnerScope,
        update: impl FnOnce(&mut Self) -> T,
    ) -> (T, crate::conn::TargetEventPlan) {
        let previous = self
            .target_session_owner_ref_for_owner(owner)
            .filter(|target| {
                target.target_owner_state().is_on_initial_empty_document() == Some(true)
            })
            .map(|target| target.target().visible_url().to_owned());
        let result = update(self);
        let events = if previous.is_some_and(|previous| {
            self.target_session_owner_ref_for_owner(owner)
                .is_some_and(|target| target.target().visible_url() != previous)
        }) {
            self.target_info_changed_event_plan_for_owner(owner)
        } else {
            crate::conn::TargetEventPlan::default()
        };
        (result, events)
    }

    /// A download retains the request until delivery settles, without a Document commit.
    pub(crate) fn resolve_navigation_as_download(
        &mut self,
        owner: &CommandOwnerScope,
        token: &DocumentNavigationToken,
    ) -> crate::conn::TargetEventPlan {
        self.with_initial_navigation_url_change(owner, |conn| {
            if let Some(slot) = conn.runtime_session_owner_slot_mut_for_owner(owner)
                && slot.accepts_pending_document_navigation_event(token)
            {
                slot.page_slot_mut().clear_pending_navigation_url();
            }
        })
        .1
    }

    pub(crate) fn stop_initial_navigation_preview_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
    ) -> crate::conn::TargetEventPlan {
        self.with_initial_navigation_url_change(owner, |conn| {
            if let Some(mut owner) = conn.target_session_owner_mut_for_owner(owner) {
                let target = owner.target_mut();
                target.owner_state.pending_initial_navigation = None;
                target
                    .runtime_slot
                    .page_slot_mut()
                    .clear_pending_navigation_url();
            }
        })
        .1
    }

    pub(crate) fn clear_staged_initial_navigation_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
    ) -> crate::conn::TargetEventPlan {
        if self
            .runtime_session_owner_pending_initial_navigation_url_for_owner(owner)
            .is_none()
        {
            return crate::conn::TargetEventPlan::default();
        }
        self.with_initial_navigation_url_change(owner, |conn| {
            let _ = conn.with_target_owner_state_for_owner_mut(owner, |state| {
                state.pending_initial_navigation = None;
            });
        })
        .1
    }

    pub(crate) fn runtime_session_owner_initial_empty_document_url_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<&Url> {
        self.target_session_owner_ref_for_owner(owner)?
            .target_owner_state()
            .initial_empty_document_url_if_current()
    }

    pub(crate) fn runtime_session_owner_initial_empty_document_storage_key(
        &self,
        session_id: Option<&str>,
    ) -> Option<moli_storage_key::MoliStorageKey> {
        self.target_session_owner_ref(session_id)?
            .initial_empty_document_storage_key_if_current()
    }

    pub(crate) fn runtime_session_owner_initial_empty_document_storage_key_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<moli_storage_key::MoliStorageKey> {
        self.target_session_owner_ref_for_owner(owner)?
            .initial_empty_document_storage_key_if_current()
    }

    pub(crate) fn unmaterialized_document_storage_key_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<moli_storage_key::MoliStorageKey> {
        let target_owner = self.target_session_owner_ref_for_owner(owner)?;
        if let Some(storage_key) = target_owner.initial_empty_document_storage_key_if_current() {
            return Some(storage_key);
        }
        let url = Url::parse(target_owner.target().document_url()?).ok()?;
        Some(moli_storage_key::MoliStorageKey::first_party_from_url(
            &url,
            moli_storage_key::url_needs_opaque_nonce(&url)
                .then_some(moli_storage_key::OpaqueOriginNonce::new(0)),
        ))
    }

    pub(crate) fn runtime_session_owner_record_is_on_initial_empty_document_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<bool> {
        self.target_session_owner_ref_for_owner(owner)?
            .is_on_initial_empty_document()
    }

    pub(crate) fn target_session_owner_frame_tree_identity(
        &self,
        session_id: Option<&str>,
    ) -> Option<(String, String, String, String)> {
        let owner = CommandOwnerScope::capture(self, session_id);
        self.target_session_owner_frame_tree_identity_for_owner(&owner)
    }

    pub(crate) fn target_session_owner_frame_tree_identity_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<(String, String, String, String)> {
        Some(
            self.target_session_owner_ref_for_owner(owner)?
                .frame_tree_identity(),
        )
    }

    pub(crate) fn target_session_owner_frame_tree_loader_id_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<String> {
        self.target_session_owner_ref_for_owner(owner)?
            .frame_tree_loader_id()
    }

    pub(crate) fn target_session_owner_emulated_device_metrics_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<crate::conn::EmulatedDeviceMetrics> {
        self.target_session_owner_ref_for_owner(owner)?
            .emulated_device_metrics()
    }

    pub(crate) fn target_session_owner_navigation_history_snapshot(
        &mut self,
        session_id: Option<&str>,
    ) -> Option<(usize, Vec<PageNavigationHistoryEntry>)> {
        let owner = CommandOwnerScope::capture(self, session_id);
        self.target_session_owner_navigation_history_snapshot_for_owner(&owner)
    }

    pub(crate) fn target_session_owner_navigation_history_snapshot_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
    ) -> Option<(usize, Vec<PageNavigationHistoryEntry>)> {
        self.target_session_owner_mut_for_owner(owner)?
            .navigation_history_snapshot()
    }

    pub(crate) fn apply_renderer_document_title_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        change: &moli_core::RendererDocumentTitleChanged,
    ) -> Option<bool> {
        self.target_root_document_output_identity_for_owner(owner, change.source_document)?;
        if let Some(slot) = self.runtime_session_owner_slot_mut_for_owner(owner) {
            slot.stage_prepared_document_title(change);
        }
        // Native commit already published this Document's history entry.
        // Update it before a subsequent pushState creates another entry;
        // adoption only transfers the Page handle and protocol binding.
        self.target_session_owner_mut_for_owner(owner)?
            .apply_renderer_document_title(change.title.clone())
    }

    pub(crate) fn target_session_owner_navigation_history_entry_url(
        &mut self,
        session_id: Option<&str>,
        entry_id: i32,
    ) -> Option<String> {
        self.target_session_owner_mut(session_id)?
            .navigation_history_entry_url(entry_id)
    }

    pub(crate) fn can_reset_navigation_history_for_session_owner(
        &mut self,
        session_id: Option<&str>,
    ) -> Option<bool> {
        self.target_session_owner_mut(session_id)?
            .can_reset_navigation_history()
    }

    pub(crate) fn mark_next_navigation_history_replace_current_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
    ) -> Option<()> {
        self.target_session_owner_mut_for_owner(owner)?
            .mark_next_navigation_history_replace_current()
    }

    pub(crate) fn mark_next_auxiliary_navigation_history_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        kind: moli_core::page::RendererAuxiliaryNavigationKind,
    ) -> Option<()> {
        let mut target = self.target_session_owner_mut_for_owner(owner)?;
        let state = &mut target.target_mut().owner_state;
        if kind == moli_core::page::RendererAuxiliaryNavigationKind::Assign
            && (state
                .initial_empty_document_state()
                .is_some_and(|document| document.is_on_initial_empty_document())
                || state
                    .navigation_history_state
                    .has_initial_auxiliary_document_entry())
        {
            state
                .navigation_history_state
                .mark_replace_initial_empty_document("link");
        } else {
            state
                .navigation_history_state
                .mark_auxiliary_navigation(kind);
        }
        Some(())
    }

    pub(crate) fn mark_next_browser_navigation_from_initial_document_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
    ) {
        let Some(mut target) = self.target_session_owner_mut_for_owner(owner) else {
            return;
        };
        let state = &mut target.target_mut().owner_state;
        if state
            .navigation_history_state
            .has_initial_auxiliary_document_entry()
        {
            // Fragment and History API changes leave the initial Document in
            // place. Its placeholder must still be replaced by the first real
            // navigation, including one initiated through DevTools.
            state
                .navigation_history_state
                .mark_replace_initial_empty_document("typed");
        }
    }

    pub(crate) fn mark_next_navigation_history_traverse_to_entry_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        entry_id: i32,
    ) -> Option<()> {
        self.target_session_owner_mut_for_owner(owner)?
            .mark_next_navigation_history_traverse_to_entry(entry_id)
    }

    pub(crate) fn record_session_history_update_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        update: &moli_page_types::SessionHistoryUpdate,
    ) {
        let Ok(url) = Url::parse(&update.root_url) else {
            return;
        };
        let Some(mut target_owner) = self.target_session_owner_mut_for_owner(owner) else {
            return;
        };
        // Only a committed traversal that changes the root entry supersedes
        // its buffered navigation. Joint steps sharing that entry merely
        // traverse children; fragment and pushState/replaceState are not
        // traversals at all. Queuing a native command is not a commit.
        if let moli_core::page::SessionHistoryUpdateKind::Traverse { delta } = update.update
            && delta != 0
            && let Ok(source_index) =
                usize::try_from(update.position.index() as i128 - i128::from(delta))
            && !update.root_entry_steps.contains(&source_index)
        {
            target_owner
                .runtime_slot_mut()
                .supersede_buffered_navigation();
        }
        target_owner.record_session_history_update(&url, update.update);
        target_owner
            .target_mut()
            .owner_state
            .navigation_history_state
            .synchronize_root_entry_url(&update.root_entry_steps, &update.root_url);
        let (index, entries) = target_owner
            .target_mut()
            .owner_state
            .navigation_history_state
            .snapshot();
        if (index, entries.len()) != (update.position.index(), update.position.length()) {
            tracing::error!(
                browser_index = index,
                browser_length = entries.len(),
                renderer_index = update.position.index(),
                renderer_length = update.position.length(),
                "browser and renderer joint history positions diverged"
            );
        }
        debug_assert_eq!(
            (index, entries.len()),
            (update.position.index(), update.position.length()),
            "browser and renderer joint history positions must agree"
        );
    }

    pub(super) fn target_session_owner_mut(
        &mut self,
        session_id: Option<&str>,
    ) -> Option<TargetSessionOwnerMut<'_>> {
        let owner = CommandOwnerScope::capture(self, session_id);
        self.target_session_owner_mut_for_owner(&owner)
    }

    pub(super) fn target_session_owner_mut_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
    ) -> Option<TargetSessionOwnerMut<'_>> {
        let resolved = self.target_session_owner_for_owner(owner)?;
        self.browser_context_by_id_mut(&resolved.browser_context_id)
            .map(|browser_context| TargetSessionOwnerMut {
                browser_context,
                target_id: resolved.target_id,
                session_key: resolved.session_key,
            })
    }

    pub(super) fn target_session_owner_ref(
        &self,
        session_id: Option<&str>,
    ) -> Option<TargetSessionOwnerRef<'_>> {
        let owner = CommandOwnerScope::capture(self, session_id);
        self.target_session_owner_ref_for_owner(&owner)
    }

    pub(super) fn target_session_owner_ref_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> Option<TargetSessionOwnerRef<'_>> {
        let resolved = self.target_session_owner_for_owner(owner)?;
        self.browser_context_by_id(&resolved.browser_context_id)
            .map(|browser_context| TargetSessionOwnerRef {
                browser_context,
                target_id: resolved.target_id,
                session_key: resolved.session_key,
            })
    }

    pub(super) fn with_target_session_owner_mut<R>(
        &mut self,
        session_id: Option<&str>,
        f: impl FnOnce(TargetSessionOwnerMut<'_>) -> R,
    ) -> Option<R> {
        self.target_session_owner_mut(session_id).map(f)
    }

    pub(super) fn with_target_session_owner_mut_for_owner<R>(
        &mut self,
        owner: &CommandOwnerScope,
        f: impl FnOnce(TargetSessionOwnerMut<'_>) -> R,
    ) -> Option<R> {
        self.target_session_owner_mut_for_owner(owner).map(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_browser_identity(user_agent: &str) -> moli_browser_profile::BrowserIdentityProfile {
        moli_browser_profile::BrowserIdentityProfile::new(
            user_agent,
            moli_browser_profile::DEFAULT_ACCEPT_LANGUAGE,
        )
    }
    use crate::conn::{
        FetchInterceptionPattern, FetchRequestStage, PendingSubresourceFetchOwnerKind,
        PendingSubresourceFetchRequest, ServiceWorkerTargetState,
    };
    use crate::testing::TestContext;
    use moli_core::page::SubresourceResourceType;
    use url::Url;

    #[test]
    fn initial_request_address_is_visible_without_replacing_the_document_address() {
        let mut conn = CdpConnection::new();
        let mut browser = BrowserContext::new("BID-preview".into());
        let target_id = "TID-preview";
        let staged_url = "https://example.test/staged";
        let request_url = "https://example.test/request";
        browser.stage_foreground_target(
            target_id.into(),
            Some("SID-preview".into()),
            staged_url.into(),
            Some("about:blank".into()),
        );
        conn.install_browser_context_fixture_for_test(browser);
        let owner = CommandOwnerScope::for_session("SID-preview");
        let visible = |conn: &CdpConnection| {
            conn.browser_context
                .as_ref()
                .unwrap()
                .devtools_target_info(target_id)
                .unwrap()
                .url
        };

        assert_eq!(visible(&conn), staged_url);
        assert_eq!(
            conn.runtime_session_owner_reload_url_for_owner(&owner),
            Some(staged_url)
        );
        assert_eq!(
            conn.runtime_session_owner_document_url_for_owner(&owner),
            Some("about:blank")
        );
        assert_eq!(
            conn.runtime_session_owner_fragment_source_url_for_owner(&owner)
                .map(Url::as_str),
            Some("about:blank")
        );

        let request = conn
            .start_document_navigation_for_owner(&owner, "LID-preview".into())
            .unwrap();
        conn.runtime_session_owner_slot_mut_for_owner(&owner)
            .unwrap()
            .page_slot_mut()
            .record_pending_navigation_url(&request, Url::parse(request_url).unwrap());

        assert_eq!(visible(&conn), request_url);
        assert_eq!(
            conn.runtime_session_owner_reload_url_for_owner(&owner),
            Some(request_url)
        );
        assert_eq!(
            conn.runtime_session_owner_document_url_for_owner(&owner),
            Some("about:blank")
        );
        conn.clear_pending_document_navigation_for_owner_if_loader_matches(
            &owner,
            &request.loader_id,
        );
        assert_eq!(
            conn.runtime_session_owner_reload_url_for_owner(&owner),
            Some("about:blank")
        );
        assert_eq!(visible(&conn), "about:blank");

        let committed = "https://example.test/committed";
        conn.with_target_owner_state_for_owner_mut(&owner, |state| {
            state.mark_initial_empty_document_exited();
            state.commit_document_url(Url::parse(committed).unwrap(), false);
        })
        .unwrap();
        let request = conn
            .start_document_navigation_for_owner(&owner, "LID-next".into())
            .unwrap();
        conn.runtime_session_owner_slot_mut_for_owner(&owner)
            .unwrap()
            .page_slot_mut()
            .record_pending_navigation_url(&request, Url::parse(request_url).unwrap());
        assert_eq!(
            conn.runtime_session_owner_reload_url_for_owner(&owner),
            Some(committed)
        );
        assert_eq!(visible(&conn), committed);
    }

    #[tokio::test]
    async fn fragment_source_remains_available_until_cross_document_commit_handoff() {
        let mut ctx = TestContext::new();
        let mut browser = BrowserContext::new("BID-fragment-handoff".into());
        browser.set_active_target_id("TID-fragment-handoff");
        browser.attach_active_session("SID-fragment-handoff");
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser));
        let current_url = "data:text/html,current";
        ctx.install_navigation_fixture_for_session_owner(current_url, Some("SID-fragment-handoff"))
            .await;
        ctx.with_fixture(|conn| {
            let owner = CommandOwnerScope::for_session("SID-fragment-handoff");
            let token = conn
                .start_document_navigation_for_owner(&owner, "LID-fragment-handoff".to_owned())
                .unwrap();
            assert_eq!(
                conn.runtime_session_owner_fragment_source_url_for_owner(&owner)
                    .map(Url::as_str),
                Some(current_url),
            );
            let commit = RendererMainDocumentCommit {
                frame_id: token.target_id.clone(),
                loader_id: token.loader_id.clone(),
                url: "https://example.test/replacement".to_owned(),
                unreachable_url: None,
                security_origin: "https://example.test".to_owned(),
                secure_context_type: "Secure".to_owned(),
                document_referrer: None,
                timestamp: 0.0,
                session_history_position: None,
                browsing_context_group: None,
            };
            let slot = conn
                .runtime_session_owner_slot_mut_for_owner(&owner)
                .unwrap();
            assert!(slot.register_renderer_document_commit(
                &token,
                moli_core::page::RendererAgentAttachmentId::allocate(),
                std::sync::Arc::new(commit),
                None,
            ));
            assert!(
                conn.runtime_session_owner_fragment_source_url_for_owner(&owner)
                    .is_none()
            );
            conn.clear_pending_document_navigation_for_owner_if_loader_matches(
                &owner,
                &token.loader_id,
            );
            assert_eq!(
                conn.runtime_session_owner_fragment_source_url_for_owner(&owner)
                    .map(Url::as_str),
                Some(current_url),
            );
        });
    }

    #[tokio::test]
    async fn native_commit_reusing_initial_document_keeps_navigation_history() {
        let mut ctx = TestContext::new();
        let mut browser = BrowserContext::new("BID-initial-history".into());
        browser.set_active_target_id("TID-initial-history");
        browser.attach_active_session("SID-initial-history");
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(browser));
        ctx.install_navigation_fixture_for_session_owner(
            "about:blank",
            Some("SID-initial-history"),
        )
        .await;
        ctx.with_fixture(|conn| {
            let owner = CommandOwnerScope::for_session("SID-initial-history");
            // An initial auxiliary Document seeds history without a navigation
            // commit. Preserve its real Page/Document, not a fake native id.
            conn.target_session_owner_mut_for_owner(&owner)
                .unwrap()
                .target_mut()
                .owner_state
                .navigation_history_document = None;
            let before = conn
                .target_session_owner_navigation_history_snapshot_for_owner(&owner)
                .unwrap();
            let page = conn
                .renderer_page_residence_identity_for_owner(&owner)
                .unwrap();
            let document = conn
                .target_root_document_lifecycle_identity_for_owner(&owner)
                .unwrap();
            conn.start_document_navigation_for_owner(&owner, "LID-reused-blank".into())
                .unwrap();
            // Force publication before protocol adopts a navigation result.
            conn.target_session_owner_mut_for_owner(&owner)
                .unwrap()
                .record_native_navigation_history(
                    page,
                    document,
                    &Url::parse("about:blank").unwrap(),
                );
            let after = conn
                .target_session_owner_navigation_history_snapshot_for_owner(&owner)
                .unwrap();
            assert_eq!(
                after, before,
                "reusing the initial native Document keeps its existing entry"
            );
        });
    }

    #[test]
    fn generated_session_id_skips_caller_supplied_live_session() {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new("BID-session-id".to_owned());
        browser_context.set_active_target_id("TID-session-id");
        browser_context.attach_active_session("SID-1".to_owned());
        conn.install_browser_context_fixture_for_test(browser_context);

        assert_eq!(conn.gen_session_id(), "SID-2");
        assert_eq!(
            conn.target_owner_identity_for_session(Some("SID-1"))
                .and_then(|(_, target_id)| target_id),
            Some("TID-session-id".to_owned())
        );
    }

    fn pending_subresource_fetch(internal_id: u64) -> PendingSubresourceFetchRequest {
        PendingSubresourceFetchRequest {
            residence: crate::conn::PendingSubresourceFetchResidence::Page(
                crate::conn::TargetPageResidenceIdentity::new_for_test(
                    "BID-target-session-owner".to_owned(),
                    Some("TID-frame".to_owned()),
                    1,
                ),
            ),
            owner_session_id: None,
            action_session_id: None,
            owner_kind: PendingSubresourceFetchOwnerKind::Fetch,
            internal_id,
            network_request_id: format!("REQ-{internal_id}"),
            network_request_handle: None,
            frame_id: "TID-frame".to_owned(),
            document_url: Url::parse("https://example.test/page").unwrap(),
            resource_type: SubresourceResourceType::Fetch,
            websocket_socket_id: None,
            request_stage_chain: None,
        }
    }

    fn background_target_context() -> BrowserContext {
        let mut context = BrowserContext::new("BID-background".to_owned());
        context.insert_page_target_host(crate::conn::PageTargetHost::with_url(
            "TID-background".to_owned(),
            None,
            "about:blank".to_owned(),
        ));
        context
    }

    #[test]
    fn target_session_owner_mut_mutates_active_and_background_owner_state() {
        let mut active = BrowserContext::new_with_page_for_test("BID-active", "TID-active");
        {
            let mut owner = TargetSessionOwnerMut {
                browser_context: &mut active,
                target_id: "TID-active".to_owned(),
                session_key: DevToolsSessionKey::Primary,
            };
            owner.mutate_target_owner_state(|owner_state| {
                owner_state.target_crash_state.mark_crashed();
            });
        }
        assert!(
            active
                .active_page_target()
                .owner_state
                .target_crash_state
                .is_crashed()
        );

        let mut background = background_target_context();
        {
            let mut owner = TargetSessionOwnerMut {
                browser_context: &mut background,
                target_id: "TID-background".to_owned(),
                session_key: DevToolsSessionKey::Primary,
            };
            owner.mutate_target_owner_state(|owner_state| {
                owner_state.target_crash_state.mark_crashed();
            });
        }
        assert!(
            background
                .background_target("TID-background")
                .expect("background target must exist")
                .owner_state
                .target_crash_state
                .is_crashed()
        );
    }

    #[test]
    fn renderer_runtime_inspector_session_id_tracks_owner_session_kind() {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new("BID-owner-key".to_owned());
        browser_context.set_active_target_id("TID-active".to_owned());
        browser_context.attach_active_session("SID-active-primary".to_owned());
        browser_context
            .active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(1);
        browser_context.insert_page_target_host(crate::conn::PageTargetHost::with_url(
            "TID-background".to_owned(),
            Some("SID-background-primary".to_owned()),
            "about:blank#background".to_owned(),
        ));
        browser_context
            .background_target_mut("TID-background")
            .expect("background target")
            .runtime_slot
            .set_page_attachment_id_for_test(2);
        assert!(
            browser_context
                .assign_attached_session_to_target("TID-active", "SID-active-attached".to_owned(),)
        );
        assert!(browser_context.assign_attached_session_to_target(
            "TID-background",
            "SID-background-attached".to_owned(),
        ));
        conn.install_browser_context_fixture_for_test(browser_context);

        assert_eq!(
            conn.target_renderer_runtime_inspector_session_id_for_session(None),
            None,
            "none-session active target commands use the default renderer inspector session"
        );
        assert_eq!(
            conn.target_renderer_runtime_inspector_session_id_for_session(Some(
                "SID-active-primary"
            )),
            None,
            "primary active-target session uses the target's default renderer inspector session"
        );
        assert_eq!(
            conn.target_renderer_runtime_inspector_session_id_for_session(Some(
                "SID-background-primary"
            )),
            None,
            "primary background-target session uses the target's default renderer inspector session"
        );
        assert_eq!(
            conn.target_renderer_runtime_inspector_session_id_for_session(Some(
                "SID-active-attached"
            )),
            Some("SID-active-attached".to_owned()),
            "attached active-target session owns a distinct renderer inspector session"
        );
        assert_eq!(
            conn.target_renderer_runtime_inspector_session_id_for_session(Some(
                "SID-background-attached"
            )),
            Some("SID-background-attached".to_owned()),
            "attached background-target session owns a distinct renderer inspector session"
        );

        let default_route = conn
            .target_page_protocol_attachment_identity_for_renderer_inspector_owner(
                &crate::conn::CommandOwnerScope::for_session("SID-active-attached"),
                None,
            )
            .expect("default inspector route should resolve through the target primary session");
        assert_eq!(default_route.session_id(), Some("SID-active-primary"));

        let attached_route = conn
            .target_page_protocol_attachment_identity_for_renderer_inspector_owner(
                &crate::conn::CommandOwnerScope::for_session("SID-active-primary"),
                Some("SID-active-attached"),
            )
            .expect("attached inspector route should retain its exact protocol attachment");
        assert_eq!(attached_route.session_id(), Some("SID-active-attached"));

        assert!(
            conn.target_page_protocol_attachment_identity_for_renderer_inspector_owner(
                &crate::conn::CommandOwnerScope::for_session("SID-active-primary"),
                Some("SID-background-attached"),
            )
            .is_none(),
            "a renderer batch must not borrow an inspector session attached to another target"
        );
    }

    #[test]
    fn resource_target_state_mut_mutates_active_and_background_fetch_state() {
        let mut active = BrowserContext::new_with_page_for_test("BID-active", "TID-active");
        {
            let mut owner = super::super::resource_target::ResourceTargetStateMut::for_page(
                &active.id,
                active.page_targets.get_mut("TID-active").unwrap(),
                DevToolsSessionKey::Primary,
            );
            assert!(owner.register_pending_subresource_fetch_request(
                "FETCH-active".to_owned(),
                pending_subresource_fetch(1),
            ));
        }
        assert!(
            active
                .active_page_target()
                .fetch_owner
                .has_pending_subresource_fetch_for_test("FETCH-active")
        );

        let mut background = background_target_context();
        {
            let mut owner = super::super::resource_target::ResourceTargetStateMut::for_page(
                &background.id,
                background.page_targets.get_mut("TID-background").unwrap(),
                DevToolsSessionKey::Primary,
            );
            assert!(owner.register_pending_subresource_fetch_request(
                "FETCH-background".to_owned(),
                pending_subresource_fetch(2),
            ));
        }
        assert!(
            background
                .background_target("TID-background")
                .expect("background target must exist")
                .fetch_owner
                .pending_state()
                .has_pending_subresource_fetch_for_test("FETCH-background")
        );
    }

    #[test]
    fn resource_target_state_mut_configures_and_resets_active_and_background_fetch_state() {
        let patterns = vec![FetchInterceptionPattern {
            url_pattern: "*".to_owned(),
            resource_type_filter: None,
            request_stage: FetchRequestStage::Request,
        }];

        let mut active = BrowserContext::new_with_page_for_test("BID-active", "TID-active");
        {
            let mut owner = super::super::resource_target::ResourceTargetStateMut::for_page(
                &active.id,
                active.page_targets.get_mut("TID-active").unwrap(),
                DevToolsSessionKey::Primary,
            );
            owner
                .fetch_owner
                .configure(Some("SID-active".to_owned()), true, patterns.clone());
            assert_eq!(
                owner.fetch_owner.subresource_interception_config(),
                SubresourceInterceptionClasses::ALL
                    .difference(SubresourceInterceptionClasses::WEBSOCKET)
            );
            assert!(owner.register_pending_subresource_fetch_request(
                "FETCH-active".to_owned(),
                pending_subresource_fetch(11),
            ));
            let (pending, subresource_config, page_update_required) =
                owner.reset_fetch_config_for_session_and_drain_pending_state(Some("SID-active"));
            assert_eq!(subresource_config, SubresourceInterceptionClasses::NONE);
            assert!(page_update_required);
            assert_eq!(pending.subresource_requests.len(), 1);
        }
        assert!(
            !active
                .active_page_target()
                .fetch_owner
                .config_snapshot()
                .is_enabled()
        );
        assert!(
            !active
                .active_page_target()
                .fetch_owner
                .has_pending_subresource_fetch_for_test("FETCH-active")
        );

        let mut background = background_target_context();
        {
            let mut owner = super::super::resource_target::ResourceTargetStateMut::for_page(
                &background.id,
                background.page_targets.get_mut("TID-background").unwrap(),
                DevToolsSessionKey::Primary,
            );
            owner
                .fetch_owner
                .configure(Some("SID-background".to_owned()), true, patterns);
            assert_eq!(
                owner.fetch_owner.subresource_interception_config(),
                SubresourceInterceptionClasses::ALL
                    .difference(SubresourceInterceptionClasses::WEBSOCKET)
            );
            assert!(owner.register_pending_subresource_fetch_request(
                "FETCH-background".to_owned(),
                pending_subresource_fetch(22),
            ));
            let (pending, subresource_config, page_update_required) = owner
                .reset_fetch_config_for_session_and_drain_pending_state(Some("SID-background"));
            assert_eq!(subresource_config, SubresourceInterceptionClasses::NONE);
            assert!(page_update_required);
            assert_eq!(pending.subresource_requests.len(), 1);
        }
        assert!(
            background
                .background_target("TID-background")
                .filter(|target| target.has_non_default_session_state())
                .is_none_or(|state| !state.fetch_owner.is_enabled())
        );
        assert!(
            background
                .background_target("TID-background")
                .expect("background target must exist")
                .fetch_owner
                .pending_state()
                .is_empty()
        );
    }

    #[test]
    fn target_session_owner_mut_snapshots_active_and_background_navigation_history() {
        let mut active = BrowserContext::new_with_page_for_test("BID-active", "TID-active");
        active
            .active_page_target_mut()
            .owner_state
            .record_loaded_page_navigation_history((
                "https://active.example/".to_owned(),
                "active".to_owned(),
            ));
        {
            let mut owner = TargetSessionOwnerMut {
                browser_context: &mut active,
                target_id: "TID-active".to_owned(),
                session_key: DevToolsSessionKey::Primary,
            };
            let (current_index, entries) = owner
                .navigation_history_snapshot()
                .expect("active history should snapshot");
            assert_eq!(current_index, 0);
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].url, "https://active.example/");
        }

        let mut background = background_target_context();
        background
            .background_target_mut("TID-background")
            .expect("background target must exist")
            .owner_state
            .record_loaded_page_navigation_history((
                "https://background.example/".to_owned(),
                "background".to_owned(),
            ));
        {
            let mut owner = TargetSessionOwnerMut {
                browser_context: &mut background,
                target_id: "TID-background".to_owned(),
                session_key: DevToolsSessionKey::Primary,
            };
            let (current_index, entries) = owner
                .navigation_history_snapshot()
                .expect("background history should snapshot");
            assert_eq!(current_index, 0);
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].url, "https://background.example/");
        }
    }

    #[test]
    fn target_session_owner_mut_prepares_active_navigation_request_preflight() {
        let mut active = BrowserContext::new_with_page_for_test("BID-active", "FRAME-0");
        active
            .active_page_target_mut()
            .runtime_slot
            .enable_primary_network_events();
        active.record_captured_response_body(
            "REQ-old".to_owned(),
            "old body".to_owned(),
            vec![None],
        );
        assert!(active.has_captured_response_body_for_test("REQ-old"));

        let mut owner = TargetSessionOwnerMut {
            browser_context: &mut active,
            target_id: "FRAME-0".to_owned(),
            session_key: DevToolsSessionKey::Primary,
        };
        owner.target_mut().fetch_owner.configure(
            Some("SID-active".to_owned()),
            false,
            vec![FetchInterceptionPattern {
                url_pattern: "*".to_owned(),
                resource_type_filter: None,
                request_stage: FetchRequestStage::Response,
            }],
        );
        let mut network_request_id_allocator = ConnectionNetworkRequestIdAllocator::default();
        let preflight = owner
            .prepare_navigation_request(
                &Url::parse("https://nav.example/doc").unwrap(),
                Some("https://referrer.example/"),
                false,
                &test_browser_identity("Moli/Test-UA"),
                &mut network_request_id_allocator,
            )
            .expect("active preflight should prepare");

        assert_eq!(preflight.frame_id, "FRAME-0");
        assert_eq!(
            preflight.document_fetch_request_stage,
            Some(FetchRequestStage::Response)
        );
        assert_eq!(
            preflight.document_request_id.as_deref(),
            Some("LID-0000000001")
        );
        assert_eq!(
            preflight.fetch_navigation_request_id.as_deref(),
            Some("INT-1")
        );
        assert!(
            preflight
                .request_headers
                .contains(&("User-Agent".to_owned(), b"Moli/Test-UA".to_vec()))
        );
        assert!(!active.has_captured_response_body_for_test("REQ-old"));
    }

    #[test]
    fn target_session_owner_mut_observes_active_data_url_navigation_with_network_listener() {
        let mut active = BrowserContext::new_with_page_for_test("BID-active", "FRAME-0");
        active
            .active_page_target_mut()
            .runtime_slot
            .enable_primary_network_events();
        let mut owner = TargetSessionOwnerMut {
            browser_context: &mut active,
            target_id: "FRAME-0".to_owned(),
            session_key: DevToolsSessionKey::Primary,
        };
        let mut network_request_id_allocator = ConnectionNetworkRequestIdAllocator::default();
        let preflight = owner
            .prepare_navigation_request(
                &Url::parse("data:image/png;base64,AP9h").unwrap(),
                None,
                true,
                &test_browser_identity("Moli/Test-UA"),
                &mut network_request_id_allocator,
            )
            .expect("active data URL preflight should prepare");

        assert_eq!(preflight.frame_id, "FRAME-0");
        assert_eq!(preflight.document_fetch_request_stage, None);
        assert_eq!(
            preflight.document_request_id.as_deref(),
            Some("LID-0000000001")
        );
        assert_eq!(preflight.fetch_navigation_request_id, None);
        assert!(!preflight.document_auth_required);
        assert!(
            preflight
                .document_auth_required_blocked_intercepts
                .is_empty()
        );
    }

    #[test]
    fn target_session_owner_mut_prepares_background_navigation_request_preflight() {
        let mut background = BrowserContext::new_with_page_for_test("BID-background", "TID-active");
        background
            .active_page_target_mut()
            .network_policy
            .set_browser_identity_override(test_browser_identity("Active-Only-UA"));
        background.replace_default_browser_identity_override_for_test(test_browser_identity(
            "Browser-Context-Default-UA",
        ));
        background.insert_page_target_host(crate::conn::PageTargetHost::with_url(
            "TID-background".to_owned(),
            Some("SID-background".to_owned()),
            "about:blank".to_owned(),
        ));
        {
            let state = background
                .background_target_mut("TID-background")
                .expect("background target must exist");
            state.runtime_slot.enable_primary_network_events();
            state
                .network_policy
                .push_extra_header(("X-Owner".to_owned(), "background".to_owned()));
            state.fetch_owner.configure(
                Some("SID-background".to_owned()),
                false,
                vec![FetchInterceptionPattern {
                    url_pattern: "*".to_owned(),
                    resource_type_filter: None,
                    request_stage: FetchRequestStage::Response,
                }],
            );
        }
        background
            .background_target_mut("TID-background")
            .expect("background target should exist")
            .runtime_slot
            .record_captured_response_body(
                "REQ-old".to_owned(),
                "old body".to_owned(),
                vec![Some("SID-background".to_owned())],
            );
        assert!(
            background
                .background_target("TID-background")
                .expect("background target should exist")
                .runtime_slot()
                .has_captured_response_body("REQ-old")
        );

        let mut owner = TargetSessionOwnerMut {
            browser_context: &mut background,
            target_id: "TID-background".to_owned(),
            session_key: DevToolsSessionKey::Primary,
        };
        let mut network_request_id_allocator = ConnectionNetworkRequestIdAllocator::default();
        let preflight = owner
            .prepare_navigation_request(
                &Url::parse("https://nav.example/doc").unwrap(),
                Some("https://referrer.example/"),
                false,
                &test_browser_identity("Moli/Test-UA"),
                &mut network_request_id_allocator,
            )
            .expect("background preflight should prepare");

        assert_eq!(preflight.frame_id, "TID-background");
        assert_eq!(preflight.session_id.as_deref(), Some("SID-background"));
        assert_eq!(
            preflight.document_fetch_request_stage,
            Some(FetchRequestStage::Response)
        );
        assert_eq!(
            preflight.document_request_id.as_deref(),
            Some("LID-0000000001")
        );
        assert_eq!(
            preflight.fetch_navigation_request_id.as_deref(),
            Some("INT-1")
        );
        assert!(
            !background
                .background_target("TID-background")
                .expect("background target should exist")
                .runtime_slot()
                .has_captured_response_body("REQ-old")
        );
        assert!(
            preflight
                .request_headers
                .contains(&("X-Owner".to_owned(), b"background".to_vec()))
        );
        assert!(
            preflight
                .request_headers
                .iter()
                .all(|(name, _)| !name.eq_ignore_ascii_case("accept-language"))
        );
        assert!(preflight.request_headers.contains(&(
            "User-Agent".to_owned(),
            b"Browser-Context-Default-UA".to_vec()
        )));
        assert!(
            !preflight
                .request_headers
                .iter()
                .any(|(name, value)| name.eq_ignore_ascii_case("user-agent")
                    && value == b"Active-Only-UA")
        );
        assert!(
            preflight
                .request_headers
                .contains(&("Referer".to_owned(), b"https://referrer.example/".to_vec()))
        );
    }

    #[test]
    fn target_session_owner_mut_observes_background_data_url_navigation_with_network_listener() {
        let mut background = BrowserContext::new("BID-background".to_owned());
        background.insert_page_target_host(crate::conn::PageTargetHost::with_url(
            "TID-background".to_owned(),
            Some("SID-background".to_owned()),
            "about:blank".to_owned(),
        ));
        background
            .background_target_mut("TID-background")
            .expect("background target must exist")
            .runtime_slot
            .enable_primary_network_events();

        let mut owner = TargetSessionOwnerMut {
            browser_context: &mut background,
            target_id: "TID-background".to_owned(),
            session_key: DevToolsSessionKey::Primary,
        };
        let mut network_request_id_allocator = ConnectionNetworkRequestIdAllocator::default();
        let preflight = owner
            .prepare_navigation_request(
                &Url::parse("data:image/png;base64,AP9h").unwrap(),
                None,
                true,
                &test_browser_identity("Moli/Test-UA"),
                &mut network_request_id_allocator,
            )
            .expect("background data URL preflight should prepare");

        assert_eq!(preflight.frame_id, "TID-background");
        assert_eq!(preflight.session_id.as_deref(), Some("SID-background"));
        assert_eq!(preflight.document_fetch_request_stage, None);
        assert_eq!(
            preflight.document_request_id.as_deref(),
            Some("LID-0000000001")
        );
        assert_eq!(preflight.fetch_navigation_request_id, None);
        assert!(!preflight.document_auth_required);
        assert!(
            preflight
                .document_auth_required_blocked_intercepts
                .is_empty()
        );
    }

    #[test]
    fn target_session_owner_ref_snapshots_background_navigation_load_inputs() {
        let mut background = BrowserContext::new_with_page_for_test("BID-background", "TID-active");
        background.insert_page_target_host(crate::conn::PageTargetHost::with_url(
            "TID-background".to_owned(),
            Some("SID-background".to_owned()),
            "https://background.example/start".to_owned(),
        ));
        {
            let state = background
                .background_target_mut("TID-background")
                .expect("background target must exist");
            state.http_proxy_override = Some("http://proxy.example:8080".to_owned());
            state.http_no_proxy_override = Some("localhost,127.0.0.1".to_owned());
            state.tls_verify_host_override = Some(false);
            state.effective_emulation_state.script_execution_disabled = true;
            state
                .network_policy
                .set_user_agent_override("OwnerUA/1.0".to_owned());
            state.network_policy.set_network_offline(true);
            let network = &mut state.devtools_sessions.primary_mut().network_session_state;
            network.network_enabled = true;
            network.blocked_url_patterns = vec!["*.blocked.test".to_owned()];
            state
                .network_policy
                .push_extra_header(("X-Owner".to_owned(), "background".to_owned()));
            state.effective_emulation_state.emulated_media.media = Some("print".to_owned());
            state.fetch_owner.configure(
                Some("SID-background".to_owned()),
                false,
                vec![FetchInterceptionPattern {
                    url_pattern: "*".to_owned(),
                    resource_type_filter: None,
                    request_stage: FetchRequestStage::Request,
                }],
            );
        }
        background
            .background_target_mut("TID-background")
            .expect("background target must exist")
            .owner_state
            .document_start_scripts
            .push((
                "1".to_owned(),
                DocumentStartScript {
                    registry_key: None,
                    devtools_session: None,
                    source: "globalThis.fromBackgroundPreload = true;".to_owned(),
                    world_name: Some("utility".to_owned()),
                    has_bidi_channel_argument: false,
                    bidi_channel_handoffs: Vec::new(),
                },
            ));
        background
            .background_target_mut("TID-background")
            .expect("background target must exist")
            .devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
            .upsert_runtime_binding_definition(
                "fromBackgroundBinding".to_owned(),
                Some("utility".to_owned()),
            );

        let owner = TargetSessionOwnerRef {
            browser_context: &background,
            target_id: "TID-background".to_owned(),
            session_key: DevToolsSessionKey::Primary,
        };
        let inputs = owner.navigation_load_inputs();

        assert_eq!(inputs.browser_context_id.as_deref(), Some("BID-background"));
        assert!(
            inputs
                .renderer_runtime
                .runtime()
                .shares_state_with(&background.renderer_runtime()),
            "background navigation must reuse the browser-context renderer runtime"
        );
        assert_eq!(
            inputs.navigation_initiator_url.as_ref().map(Url::as_str),
            Some("https://background.example/start")
        );
        assert!(
            inputs
                .document_start_scripts
                .iter()
                .any(|script| script.source == "globalThis.fromBackgroundPreload = true;")
        );
        assert_eq!(
            inputs.runtime_bindings,
            vec![RuntimeBindingDefinition {
                devtools_session: Some(moli_page_types::DevToolsSessionKey::Primary),
                name: "fromBackgroundBinding".to_owned(),
                execution_context_name: Some("utility".to_owned()),
            }]
        );
        assert!(
            inputs
                .extra_http_headers
                .contains(&("X-Owner".to_owned(), b"background".to_vec()))
        );
        assert!(
            inputs
                .extra_http_headers
                .iter()
                .all(|(name, _)| !name.eq_ignore_ascii_case("accept-language"))
        );
        assert_eq!(
            inputs
                .browser_identity_override
                .as_ref()
                .map(|identity| identity.user_agent()),
            Some("OwnerUA/1.0")
        );
        assert_eq!(
            inputs.http_proxy_override.as_deref(),
            Some("http://proxy.example:8080")
        );
        assert_eq!(
            inputs.http_no_proxy_override.as_deref(),
            Some("localhost,127.0.0.1")
        );
        assert_eq!(inputs.tls_verify_host_override, Some(false));
        assert!(inputs.script_execution_disabled);
        assert_eq!(inputs.emulated_media.media.as_deref(), Some("print"));
        assert!(inputs.network_offline);
        assert_eq!(inputs.blocked_url_patterns, vec!["*.blocked.test"]);
        assert_eq!(
            inputs.fetch_subresource_interception,
            SubresourceInterceptionClasses::ALL
                .difference(SubresourceInterceptionClasses::WEBSOCKET)
        );
    }

    #[test]
    fn target_session_owner_mut_prepares_background_navigation_commit_state() {
        let mut background = BrowserContext::new("BID-background".to_owned());
        background.insert_page_target_host(crate::conn::PageTargetHost::with_url(
            "TID-background".to_owned(),
            Some("SID-background".to_owned()),
            "about:blank".to_owned(),
        ));
        {
            let state = background
                .background_target_mut("TID-background")
                .expect("background target must exist");
            state.devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
                .page_session_state
                .page_lifecycle_events = true;
            state.devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
                .runtime_session_state
                .runtime_frontend_enabled = true;
            state.fetch_owner.configure(
                Some("SID-background".to_owned()),
                false,
                vec![FetchInterceptionPattern {
                    url_pattern: "*".to_owned(),
                    resource_type_filter: None,
                    request_stage: FetchRequestStage::Request,
                }],
            );
        }

        let inputs = TargetSessionOwnerRef {
            browser_context: &background,
            target_id: "TID-background".to_owned(),
            session_key: DevToolsSessionKey::Primary,
        }
        .navigation_load_inputs();
        assert_eq!(inputs.browser_context_id.as_deref(), Some("BID-background"));
        assert!(
            background
                .background_target("TID-background")
                .unwrap()
                .devtools_sessions[DevToolsSessionKey::Primary]
                .runtime_session_state
                .runtime_frontend_enabled
        );
        assert_eq!(
            background
                .background_target("TID-background")
                .expect("background target")
                .visible_url(),
            "about:blank",
            "preparing commit state should not mutate target identity"
        );
        let navigation_url = Url::parse("https://nav.example/path").unwrap();
        background
            .background_target_mut("TID-background")
            .expect("background target")
            .set_target_secure_context_type("InsecureScheme".to_owned());
        let main_document_commit = RendererMainDocumentCommit {
            frame_id: "TID-background".to_owned(),
            loader_id: "LOADER-nav".to_owned(),
            url: navigation_url.to_string(),
            unreachable_url: None,
            security_origin: "https://nav.example".to_owned(),
            secure_context_type: "Secure".to_owned(),
            document_referrer: None,
            timestamp: 0.0,
            session_history_position: None,
            browsing_context_group: None,
        };
        {
            let mut owner = TargetSessionOwnerMut {
                browser_context: &mut background,
                target_id: "TID-background".to_owned(),
                session_key: DevToolsSessionKey::Primary,
            };
            owner
                .commit_loaded_navigation_target_identity(&main_document_commit, &navigation_url)
                .expect("background navigation identity should commit")
        };
        assert_eq!(
            background
                .background_target("TID-background")
                .expect("background target")
                .visible_url(),
            "https://nav.example/path"
        );
        assert_eq!(
            background
                .background_target("TID-background")
                .expect("background target")
                .target_identity()
                .secure_context_type(),
            "Secure"
        );
        assert_eq!(
            inputs.fetch_subresource_interception,
            SubresourceInterceptionClasses::ALL
                .difference(SubresourceInterceptionClasses::WEBSOCKET)
        );
    }

    #[test]
    fn target_session_owner_mut_clears_background_navigation_history_update() {
        let mut background = BrowserContext::new("BID-background".to_owned());
        background.insert_page_target_host(crate::conn::PageTargetHost::with_url(
            "TID-background".to_owned(),
            Some("SID-background".to_owned()),
            "about:blank".to_owned(),
        ));
        {
            let owner_state = &mut background
                .background_target_mut("TID-background")
                .expect("background target must exist")
                .owner_state;
            owner_state.record_loaded_page_navigation_history((
                "https://old.example/".to_owned(),
                "old".to_owned(),
            ));
            owner_state.mark_next_navigation_history_replace_current();
        }
        {
            let mut owner = TargetSessionOwnerMut {
                browser_context: &mut background,
                target_id: "TID-background".to_owned(),
                session_key: DevToolsSessionKey::Primary,
            };
            owner
                .clear_pending_navigation_history_update()
                .expect("background history update should clear");
        }
        background
            .background_target_mut("TID-background")
            .expect("background target must exist")
            .owner_state
            .record_loaded_page_navigation_history((
                "https://new.example/".to_owned(),
                "new".to_owned(),
            ));
        let (_, entries) = background
            .background_target_mut("TID-background")
            .expect("background target must exist")
            .owner_state
            .navigation_history_snapshot(None);
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.url.as_str())
                .collect::<Vec<_>>(),
            vec!["https://old.example/", "https://new.example/"]
        );
    }

    #[tokio::test]
    async fn target_session_owner_mut_commits_loaded_page_to_background_owner() {
        let mut ctx = TestContext::new();
        let page = ctx
            .build_fixture_page_navigation("data:text/html,<title>background commit</title>")
            .await
            .expect("page should load");
        let page_url = page.final_url.clone();
        let mut background = BrowserContext::new("BID-background".to_owned());
        background.insert_page_target_host(crate::conn::PageTargetHost::with_url(
            "TID-background".to_owned(),
            Some("SID-background".to_owned()),
            "about:blank".to_owned(),
        ));
        let initial_attachment_id = background
            .background_target("TID-background")
            .expect("background target")
            .page_attachment_id();

        {
            let mut owner = TargetSessionOwnerMut {
                browser_context: &mut background,
                target_id: "TID-background".to_owned(),
                session_key: DevToolsSessionKey::Primary,
            };
            let installed = owner
                .install_loaded_navigation_page(
                    page.page,
                    LoadedNavigationRendererAttachmentCommit::Prepare(None),
                    &page_url,
                    moli_core::RendererDocumentLifecycleIdentity {
                        frame: page.page_creation_artifacts.lifecycle_snapshot.frame,
                        document: page.page_creation_artifacts.active_document,
                        epoch: page.page_creation_artifacts.active_epoch,
                    },
                )
                .expect("background page owner should exist")
                .expect("background page Inspector binding should activate");
            installed.close_previous().await;
        }

        let target = background
            .background_target("TID-background")
            .expect("background target");
        assert!(target.has_loaded_page());
        assert!(
            target.page_attachment_id().is_some()
                && target.page_attachment_id() != initial_attachment_id
        );
        let (_, entries) = background
            .background_target_mut("TID-background")
            .expect("background target must exist")
            .owner_state
            .navigation_history_snapshot(None);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "background commit");
    }

    #[test]
    fn target_page_residence_identity_rejects_context_target_and_attachment_collisions() {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new("BID-page-residence".to_owned());
        browser_context.set_active_target_id("TID-page-residence");
        browser_context.attach_active_session("SID-page-residence");
        conn.install_browser_context_fixture_for_test(browser_context);
        conn.runtime_session_owner_slot_mut(Some("SID-page-residence"))
            .expect("active target runtime slot")
            .set_page_attachment_id_for_test(41);

        let current = conn
            .target_page_residence_identity_for_session(Some("SID-page-residence"))
            .expect("active target should expose its Page residence identity");
        assert!(conn.target_page_residence_identity_is_current(&current));

        for stale in [
            TargetPageResidenceIdentity::new(
                "BID-other".to_owned(),
                Some("TID-page-residence".to_owned()),
                current.page_attachment_id(),
            ),
            TargetPageResidenceIdentity::new(
                "BID-page-residence".to_owned(),
                Some("TID-other".to_owned()),
                current.page_attachment_id(),
            ),
            TargetPageResidenceIdentity::new(
                "BID-page-residence".to_owned(),
                Some("TID-page-residence".to_owned()),
                crate::conn::TargetPageAttachmentId::allocate(),
            ),
        ] {
            assert!(
                !conn.target_page_residence_identity_is_current(&stale),
                "every Page residence identity component must participate in authorization"
            );
        }
    }

    #[test]
    fn target_without_page_has_only_a_pending_page_residence() {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new("BID-pending-residence".to_owned());
        browser_context.set_active_target_id("TID-pending-residence");
        browser_context.attach_active_session("SID-pending-residence".to_owned());
        conn.install_browser_context_fixture_for_test(browser_context);

        assert_eq!(
            conn.target_page_residence_identity_for_session(Some("SID-pending-residence")),
            None,
            "an empty target slot must not manufacture a current Page identity"
        );

        conn.runtime_session_owner_slot_mut(Some("SID-pending-residence"))
            .expect("active target runtime slot")
            .start_document_navigation(
                "TID-pending-residence".to_owned(),
                "LOADER-pending-residence".to_owned(),
            );

        assert_eq!(
            conn.target_page_residence_identity_for_session(Some("SID-pending-residence")),
            None,
            "a reservation must not masquerade as the current Page"
        );
        assert!(
            conn.pending_target_page_residence_identity_for_owner(
                &crate::conn::CommandOwnerScope::for_session("SID-pending-residence"),
            )
            .is_some(),
            "the future Page attachment should remain explicitly addressable"
        );
    }

    #[test]
    fn native_commit_authorizes_output_before_page_adoption_but_not_page_execution() {
        let mut conn = CdpConnection::new();
        let mut browser = BrowserContext::new("BID-native-output".into());
        browser.set_active_target_id("TID-native-output");
        browser.attach_active_session("SID-native-output");
        conn.install_browser_context_fixture_for_test(browser);
        let owner = CommandOwnerScope::for_session("SID-native-output");
        let renderer_page = crate::conn::RendererPageResidenceIdentity::new(
            moli_core::RendererOwnerLocalHostId::new_for_testing(81),
            moli_core::PageId::new_for_testing(3),
        );
        let slot = conn
            .runtime_session_owner_slot_mut_for_owner(&owner)
            .unwrap();
        let token =
            slot.start_document_navigation("TID-native-output".into(), "LID-native-output".into());
        let candidate = slot
            .prepare_renderer_agent_candidate_token(
                &token,
                moli_core::page::RendererDevToolsAgentToken::allocate(),
            )
            .unwrap();
        let transaction = slot
            .commit_renderer_agent_candidate_transaction(candidate, renderer_page)
            .unwrap();
        let fact = std::sync::Arc::new(RendererMainDocumentCommit {
            frame_id: token.target_id.clone(),
            loader_id: token.loader_id.clone(),
            url: "about:blank".into(),
            unreachable_url: None,
            security_origin: "null".into(),
            secure_context_type: "InsecureScheme".into(),
            document_referrer: None,
            timestamp: 1.0,
            session_history_position: None,
            browsing_context_group: None,
        });
        assert!(slot.register_renderer_document_commit(
            &token,
            transaction.current().id(),
            fact.clone(),
            None,
        ));
        let pending = conn
            .pending_target_page_residence_identity_for_owner(&owner)
            .unwrap();
        assert!(!conn.target_page_output_residence_is_current(&pending));
        let source = moli_core::RendererDocumentLifecycleIdentity {
            frame: moli_core::page::RendererFrameToken {
                page_id: renderer_page.page_id(),
            },
            document: moli_core::page::RendererDocumentToken::new_for_testing(
                renderer_page.page_id(),
                1,
            ),
            epoch: moli_core::page::RendererLifecycleEpoch(1),
        };
        assert_eq!(
            conn.runtime_session_owner_slot_mut_for_owner(&owner)
                .unwrap()
                .observe_prepared_renderer_document_commit(&fact, source),
            Some(true)
        );
        let attachment = conn
            .target_page_output_attachment_for_renderer_page(&owner, renderer_page)
            .unwrap();
        assert_eq!(attachment.page_owner(), &pending);
        assert!(conn.target_page_output_attachment_is_current(&attachment));
        assert!(conn.accepts_same_document_navigation_for_owner(&owner, &pending, source));
        let other_document = moli_core::RendererDocumentLifecycleIdentity {
            document: moli_core::page::RendererDocumentToken::new_for_testing(
                renderer_page.page_id(),
                2,
            ),
            ..source
        };
        assert!(
            !conn.accepts_same_document_navigation_for_owner(&owner, &pending, other_document,)
        );
        assert!(!conn.target_page_residence_identity_is_current(&pending));
        assert!(conn.loaded_page_mut_for_owner(&owner).is_none());
        assert!(
            conn.target_page_output_attachment_for_renderer_page(
                &owner,
                crate::conn::RendererPageResidenceIdentity::new(
                    moli_core::RendererOwnerLocalHostId::new_for_testing(81),
                    moli_core::PageId::new_for_testing(4),
                )
            )
            .is_none()
        );
        conn.runtime_session_owner_slot_mut_for_owner(&owner)
            .unwrap()
            .start_document_navigation("TID-native-output".into(), "LID-replacement".into());
        assert!(!conn.target_page_output_attachment_is_current(&attachment));
        assert!(!conn.target_page_output_residence_is_current(&pending));
    }

    #[test]
    fn implicit_active_route_freezes_the_concrete_target_in_page_residence() {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new("BID-implicit-page-residence".to_owned());
        browser_context.set_active_target_id("TID-original");
        conn.install_browser_context_fixture_for_test(browser_context);
        conn.runtime_session_owner_slot_mut(None)
            .expect("implicit active runtime slot")
            .set_page_attachment_id_for_test(1);

        let original = conn
            .target_page_residence_identity_for_session(None)
            .expect("implicit active route should expose its Page residence");
        assert_eq!(original.target_id(), Some("TID-original"));

        conn.browser_context
            .as_mut()
            .expect("browser context")
            .set_active_target_id("TID-replacement");
        assert!(
            conn.target_page_residence_identity_is_current(&original),
            "changing visibility must not retire the original stable Page residence"
        );
        assert_ne!(
            conn.target_page_residence_identity_for_session(None),
            Some(original),
            "a fresh implicit lookup must follow the new active target without mutating the old identity"
        );
    }

    #[test]
    fn connection_target_owner_reference_reads_and_mutates_active_and_background_state() {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new("BID-1".to_owned());
        browser_context.set_active_target_id("TID-active".to_owned());
        browser_context.attach_active_session("SID-active".to_owned());
        browser_context.insert_page_target_host(crate::conn::PageTargetHost::with_url(
            "TID-background".to_owned(),
            Some("SID-background".to_owned()),
            "about:blank".to_owned(),
        ));
        browser_context.active_page_target_mut().devtools_sessions
            [moli_page_types::DevToolsSessionKey::Primary]
            .runtime_session_state
            .runtime_frontend_enabled = true;
        browser_context
            .background_target_mut("TID-background")
            .expect("background target must exist")
            .devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
            .runtime_session_state
            .inspector_enabled = true;
        conn.install_browser_context_fixture_for_test(browser_context);

        conn.with_target_owner_state_for_session_mut(Some("SID-active"), |owner_state| {
            owner_state.target_crash_state.mark_crashed();
        })
        .expect("active target owner state should be mutable");
        conn.with_target_devtools_session_state_for_session_mut(Some("SID-background"), |state| {
            state.runtime_session_state.runtime_frontend_enabled = true;
        })
        .expect("background DevTools session state should be mutable");

        let active_runtime_state = conn
            .target_runtime_session_state_for_session(Some("SID-active"))
            .expect("active runtime state should be readable");
        assert!(active_runtime_state.runtime_frontend_enabled);
        let background_runtime_state = conn
            .target_runtime_session_state_for_session(Some("SID-background"))
            .expect("background runtime state should be readable");
        assert!(background_runtime_state.inspector_enabled);
        assert!(background_runtime_state.runtime_frontend_enabled);
        assert!(
            conn.target_owner_state_for_session(Some("SID-active"))
                .expect("active owner state should be readable")
                .target_crash_state
                .is_crashed()
        );

        assert!(
            conn.with_target_owner_state_for_session_mut(Some("SID-missing"), |_| ())
                .is_none()
        );
    }

    #[test]
    fn subscribed_page_event_sessions_require_page_domain_enable_per_session() {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new("BID-page-events".to_owned());
        browser_context.set_active_target_id("TID-page-events".to_owned());
        browser_context.attach_active_session("SID-primary".to_owned());
        assert!(
            browser_context.assign_attached_session_to_target(
                "TID-page-events",
                "SID-page-enabled".to_owned(),
            )
        );
        assert!(
            browser_context.assign_attached_session_to_target(
                "TID-page-events",
                "SID-lifecycle-only".to_owned(),
            )
        );
        conn.install_browser_context_fixture_for_test(browser_context);

        for session_id in ["SID-primary", "SID-lifecycle-only"] {
            conn.with_target_devtools_session_state_for_session_mut(Some(session_id), |state| {
                state.page_session_state.page_lifecycle_events = true
            })
            .expect("target session should be mutable");
        }
        assert!(
            conn.subscribed_page_event_session_ids_for_owner(&CommandOwnerScope::for_session(
                "SID-primary"
            ))
            .is_empty(),
            "Page.setLifecycleEventsEnabled must not subscribe a session to Page events"
        );

        conn.with_target_devtools_session_state_for_session_mut(
            Some("SID-page-enabled"),
            |state| state.page_session_state.page_domain_enabled = true,
        )
        .expect("Page-enabled attached session should be mutable");
        assert_eq!(
            conn.subscribed_page_event_session_ids_for_owner(&CommandOwnerScope::for_session(
                "SID-primary"
            )),
            vec![Some("SID-page-enabled".to_owned())]
        );

        conn.with_target_devtools_session_state_for_session_mut(Some("SID-primary"), |state| {
            state.page_session_state.page_domain_enabled = true
        })
        .expect("primary session should be mutable");
        assert_eq!(
            conn.subscribed_page_event_session_ids_for_owner(&CommandOwnerScope::for_session(
                "SID-page-enabled"
            )),
            vec![
                Some("SID-primary".to_owned()),
                Some("SID-page-enabled".to_owned()),
            ],
            "Page events should fan out only to Page-enabled sessions on the same target"
        );
    }

    #[test]
    fn runtime_event_attachments_include_every_enabled_session_on_the_exact_page() {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new("BID-runtime-events".to_owned());
        browser_context.set_active_target_id("TID-runtime-events".to_owned());
        browser_context.attach_active_session("SID-runtime-a".to_owned());
        assert!(
            browser_context.assign_attached_session_to_target(
                "TID-runtime-events",
                "SID-runtime-b".to_owned(),
            )
        );
        assert!(browser_context.assign_attached_session_to_target(
            "TID-runtime-events",
            "SID-runtime-disabled".to_owned(),
        ));
        browser_context
            .active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(41);
        conn.install_browser_context_fixture_for_test(browser_context);

        conn.with_target_devtools_session_state_for_session_mut(Some("SID-runtime-b"), |state| {
            state.runtime_session_state.runtime_frontend_enabled = true
        })
        .expect("Runtime-enabled attached session should be mutable");
        assert_eq!(
            conn.runtime_event_protocol_attachments_for_owner(
                &crate::conn::CommandOwnerScope::for_session("SID-runtime-a")
            )
            .expect("the current Page should expose its Runtime audience")
            .into_iter()
            .map(|attachment| attachment.session_id().map(str::to_owned))
            .collect::<Vec<_>>(),
            vec![Some("SID-runtime-b".to_owned())],
            "a disabled primary must not hide the enabled peer attachment"
        );

        conn.with_target_devtools_session_state_for_session_mut(Some("SID-runtime-a"), |state| {
            state.runtime_session_state.runtime_frontend_enabled = true
        })
        .expect("Runtime-enabled primary session should be mutable");
        assert_eq!(
            conn.runtime_event_protocol_attachments_for_owner(
                &crate::conn::CommandOwnerScope::for_session("SID-runtime-b")
            )
            .expect("the current Page should expose its Runtime audience")
            .into_iter()
            .map(|attachment| attachment.session_id().map(str::to_owned))
            .collect::<Vec<_>>(),
            vec![
                Some("SID-runtime-a".to_owned()),
                Some("SID-runtime-b".to_owned()),
            ],
            "one target-owned Runtime fact must freeze every enabled attachment"
        );
    }

    #[test]
    fn runtime_context_identity_includes_service_worker_without_page_owner_identity() {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new("BID-worker-context".to_owned());
        browser_context.insert_service_worker_target(ServiceWorkerTargetState::new(
            41,
            29,
            "TID-service-worker".to_owned(),
            "https://example.test/service-worker.js".to_owned(),
            "https://example.test/".to_owned(),
            RendererServiceWorkerVersionStatus::Activated,
            None,
        ));
        assert!(browser_context.assign_session_to_service_worker_target(
            "TID-service-worker",
            "SID-service-worker".to_owned(),
        ));
        conn.install_browser_context_fixture_for_test(browser_context);

        assert_eq!(
            conn.session_route(Some("SID-service-worker")),
            Some(CdpSessionRoute::ServiceWorkerTarget {
                browser_context_id: "BID-worker-context".to_owned(),
                target_id: "TID-service-worker".to_owned(),
            })
        );
        assert_eq!(
            conn.target_owner_identity_for_session(Some("SID-service-worker")),
            None,
            "Service Worker target sessions must not satisfy page/background target owner checks"
        );
        assert_eq!(
            conn.runtime_context_owner_identity_for_session(Some("SID-service-worker")),
            Some((
                "BID-worker-context".to_owned(),
                Some("TID-service-worker".to_owned())
            )),
            "Runtime context events still need the worker target id for realm qualification"
        );
        assert_eq!(
            conn.worker_target_id_for_session(Some("SID-service-worker")),
            Some("TID-service-worker".to_owned())
        );
    }

    #[test]
    fn connection_runtime_slot_reference_reads_and_mutates_active_background_and_attached_slots() {
        let mut conn = CdpConnection::default();
        let mut active = BrowserContext::new_with_page_for_test("BID-active", "TID-active");
        active.set_active_target_id("TID-active".to_owned());
        active.set_committed_url_for_test("https://active.example/".to_owned());
        active.attach_active_session("SID-active".to_owned());
        active.insert_page_target_host(crate::conn::PageTargetHost::with_url(
            "TID-background".to_owned(),
            Some("SID-background".to_owned()),
            "https://background.example/".to_owned(),
        ));
        active
            .background_target_mut("TID-background")
            .expect("background target must exist")
            .devtools_sessions[moli_page_types::DevToolsSessionKey::Primary]
            .page_session_state
            .log_enabled = true;
        assert!(active.assign_attached_session_to_target(
            "TID-background",
            "SID-attached-background".to_owned()
        ));

        let mut inactive = BrowserContext::new("BID-inactive".to_owned());
        inactive.set_active_target_id("TID-inactive".to_owned());
        inactive.set_committed_url_for_test("https://inactive.example/".to_owned());
        inactive
            .active_page_target_mut()
            .devtools_sessions
            .ensure_attached("SID-attached-inactive")
            .console_output_session_state
            .console_enabled = true;
        assert!(
            inactive.assign_attached_session_to_target(
                "TID-inactive",
                "SID-attached-inactive".to_owned()
            )
        );

        conn.install_browser_context_fixture_for_test(active);
        conn.push_inactive_browser_context_fixture_for_test(inactive);

        conn.runtime_session_owner_slot_mut(Some("SID-active"))
            .expect("active runtime slot should be mutable")
            .set_page_attachment_id_for_test(11);
        conn.runtime_session_owner_slot_mut(Some("SID-background"))
            .expect("background runtime slot should be mutable")
            .set_page_attachment_id_for_test(22);
        conn.runtime_session_owner_slot_mut(Some("SID-attached-inactive"))
            .expect("inactive attached runtime slot should be mutable")
            .set_page_attachment_id_for_test(33);

        assert_eq!(
            conn.runtime_session_owner_slot(Some("SID-active"))
                .expect("active runtime slot should be readable")
                .page_attachment_id()
                .map(crate::conn::TargetPageAttachmentId::get),
            Some(11)
        );
        assert_eq!(
            conn.runtime_session_owner_slot(Some("SID-background"))
                .expect("background runtime slot should be readable")
                .page_attachment_id()
                .map(crate::conn::TargetPageAttachmentId::get),
            Some(22)
        );
        assert_eq!(
            conn.runtime_session_owner_slot(Some("SID-attached-background"))
                .expect("background attached runtime slot should be readable")
                .page_attachment_id()
                .map(crate::conn::TargetPageAttachmentId::get),
            Some(22)
        );
        assert_eq!(
            conn.runtime_session_owner_slot(Some("SID-attached-inactive"))
                .expect("inactive attached runtime slot should be readable")
                .page_attachment_id()
                .map(crate::conn::TargetPageAttachmentId::get),
            Some(33)
        );
        assert_eq!(
            conn.runtime_session_owner_primary_session_id(Some("SID-active"))
                .as_deref(),
            Some("SID-active")
        );
        assert_eq!(
            conn.runtime_session_owner_primary_session_id(Some("SID-background"))
                .as_deref(),
            Some("SID-background")
        );
        assert_eq!(
            conn.runtime_session_owner_primary_session_id(Some("SID-attached-background"))
                .as_deref(),
            Some("SID-background")
        );
        assert_eq!(
            conn.runtime_session_owner_committed_url_for_owner(&CommandOwnerScope::capture(
                &conn,
                Some("SID-background"),
            ))
            .map(Url::as_str),
            Some("https://background.example/")
        );
        assert_eq!(
            conn.runtime_session_owner_committed_url_for_owner(&CommandOwnerScope::capture(
                &conn,
                Some("SID-attached-inactive"),
            ))
            .map(Url::as_str),
            Some("https://inactive.example/")
        );
        assert_eq!(
            conn.target_owner_identity_for_session(Some("SID-attached-background")),
            Some(("BID-active".to_owned(), Some("TID-background".to_owned())))
        );
        assert_eq!(
            conn.target_owner_identity_for_session(Some("SID-attached-inactive")),
            Some(("BID-inactive".to_owned(), Some("TID-inactive".to_owned())))
        );
        assert!(
            conn.target_page_session_state_for_session(Some("SID-background"))
                .expect("background page session state should be readable")
                .log_enabled
        );
        assert!(
            conn.target_devtools_session_state_for_session(Some("SID-attached-inactive"))
                .expect("inactive attached DevTools session state should be readable")
                .console_output_session_state
                .console_enabled
        );
        assert!(
            conn.runtime_session_owner_slot(Some("SID-missing"))
                .is_none()
        );
    }

    #[test]
    fn background_dialog_scope_survives_default_session_state_folding() {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new("BID-dialog-scope".to_owned());
        browser_context.set_active_target_id("TID-active".to_owned());
        browser_context.insert_page_target_host(crate::conn::PageTargetHost::with_url(
            "TID-background-dialog".to_owned(),
            Some("SID-background-dialog".to_owned()),
            "https://background.example/dialog".to_owned(),
        ));
        assert!(
            browser_context
                .background_target("TID-background-dialog")
                .filter(|target| target.has_non_default_session_state())
                .is_none(),
            "a background target with default protocol settings should not allocate background overrides"
        );
        conn.install_browser_context_fixture_for_test(browser_context);

        let observer = conn
            .runtime_session_owner_slot(Some("SID-background-dialog"))
            .expect("background target should own a stable runtime slot")
            .javascript_dialog_scope_observer();
        conn.with_target_javascript_dialog_state_for_owner_mut(
            &crate::conn::CommandOwnerScope::capture(&conn, Some("SID-background-dialog")),
            |state| state.clear(),
        )
        .expect("background session state mutation should be available");

        let browser_context = conn.browser_context.as_ref().expect("browser context");
        assert!(
            browser_context
                .background_target("TID-background-dialog")
                .filter(|target| target.has_non_default_session_state())
                .is_none(),
            "clearing an empty dialog list should fold the temporary session state"
        );
        assert!(
            conn.runtime_session_owner_slot(Some("SID-background-dialog"))
                .expect("background runtime slot")
                .observes_javascript_dialog_scope(&observer),
            "folding protocol settings must not retire Page-owned prepared output"
        );

        conn.runtime_session_owner_slot_mut(Some("SID-background-dialog"))
            .expect("background runtime slot")
            .retire_javascript_dialog_scope();
        assert!(
            !conn
                .runtime_session_owner_slot(Some("SID-background-dialog"))
                .expect("background runtime slot")
                .observes_javascript_dialog_scope(&observer)
        );
    }
}
