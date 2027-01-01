use std::{
    error::Error,
    fmt,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};

use anyhow::{Result, anyhow};
use moli_fetch::{BrowserRequestMetadata, Request, RequestCacheMode, url_pattern_matches};
use parking_lot::Mutex;
use url::Url;

use crate::{
    protocol_types::OptionalResourceFetchMask,
    types::{SubresourceInterceptionClasses, SubresourceResourceType},
};

/// Network policy failures produced by the navigation request loaders.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NavigationNetworkErrorKind {
    InternetDisconnected,
}

impl NavigationNetworkErrorKind {
    pub fn error_text(self) -> &'static str {
        match self {
            Self::InternetDisconnected => "net::ERR_INTERNET_DISCONNECTED",
        }
    }
}

/// A navigation request rejected by emulated offline network policy.
///
/// Transport failures retain `moli_fetch::NetworkFetchFailureContext` and use
/// their existing handling paths; this cause currently represents offline
/// enforcement only.
///
/// This is an error cause rather than display context, so callers can recover
/// its request identity through `anyhow::Error::downcast_ref` after adding
/// diagnostic context along the navigation pipeline.
#[derive(Debug)]
pub struct NavigationNetworkError {
    pub kind: NavigationNetworkErrorKind,
    pub unreachable_url: Url,
    pub request_method: String,
    pub request_headers: moli_fetch::RequestHeaders,
}

impl fmt::Display for NavigationNetworkError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.kind.error_text())
    }
}

impl Error for NavigationNetworkError {}

const BLOCKED_BY_CLIENT_ERROR_TEXT: &str = "net::ERR_BLOCKED_BY_CLIENT";
static NEXT_MEMORY_CACHE_PARTITION_ID: AtomicU64 = AtomicU64::new(0);

fn next_memory_cache_partition_id() -> u64 {
    NEXT_MEMORY_CACHE_PARTITION_ID
        .fetch_add(1, Ordering::Relaxed)
        .checked_add(1)
        .expect("Page memory-cache partition id exhausted")
}

type SharedHeaderList = Arc<[(Box<str>, Box<[u8]>)]>;
type SharedPatternList = Arc<[Box<str>]>;

#[derive(Debug, Clone)]
struct PageNetworkPolicyState {
    revision: u64,
    memory_cache_partition_id: u64,
    extra_http_headers: SharedHeaderList,
    browser_identity: Option<Arc<moli_browser_profile::BrowserIdentityProfile>>,
    prefers_dark_color_scheme: bool,
    blocked_url_patterns: SharedPatternList,
    optional_resource_fetch_mask: OptionalResourceFetchMask,
    subframe_loading_enabled: bool,
    author_styles_disabled: bool,
    bypass_service_worker: bool,
    cache_disabled: bool,
}

impl PageNetworkPolicyState {
    fn advance_revision(&mut self) {
        self.revision = self
            .revision
            .checked_add(1)
            .expect("Page network policy revision exhausted");
    }
}

impl Default for PageNetworkPolicyState {
    fn default() -> Self {
        Self {
            revision: 0,
            memory_cache_partition_id: next_memory_cache_partition_id(),
            extra_http_headers: Arc::from([]),
            browser_identity: None,
            prefers_dark_color_scheme: false,
            blocked_url_patterns: Arc::from([]),
            optional_resource_fetch_mask: OptionalResourceFetchMask::NONE,
            subframe_loading_enabled: true,
            author_styles_disabled: false,
            bypass_service_worker: false,
            cache_disabled: false,
        }
    }
}

#[derive(Debug, Default)]
struct PageNetworkConditionsState {
    revision: u64,
    offline: bool,
}

impl PageNetworkConditionsState {
    fn advance_revision(&mut self) {
        self.revision = self
            .revision
            .checked_add(1)
            .expect("Page network conditions revision exhausted");
    }
}

/// Inspector demand is live across Documents and frozen loaders. Page reports
/// have a separate, fixed retention policy for the lifetime of the Page.
#[derive(Clone, Debug, Default)]
pub struct NetworkEventSubscription {
    inspector: Arc<NetworkObservation>,
    pub(crate) retain_xhr_response_bodies: bool,
}

#[derive(Debug, Default)]
struct NetworkObservation {
    events: AtomicBool,
    response_body_limit: AtomicUsize,
    page_resource_budget: AtomicUsize,
    pending: OnceLock<Arc<Mutex<super::pending_bodies::PendingBodies>>>,
}

impl NetworkEventSubscription {
    pub fn enabled(&self) -> bool {
        self.inspector.events.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.inspector.events.store(enabled, Ordering::Relaxed);
    }

    /// Only protocol targets bind a store. Standalone Browser page reports
    /// keep their own bodies for response matching and tracing.
    fn inspector_bodies(&self) -> &Arc<Mutex<super::pending_bodies::PendingBodies>> {
        self.inspector
            .pending
            .get_or_init(|| Arc::new(Mutex::new(super::pending_bodies::PendingBodies::new())))
    }

    pub fn set_inspector_capture_limits(&self, total: usize, entry: usize) {
        let limits = moli_bounded_buffer::ByteLimits::new(total, entry.min(total));
        self.inspector_bodies().lock().set_limits(limits);
        self.set_response_body_limit(limits.max_entry_bytes);
    }

    /// Page.enable can request original resources without enabling Network.
    pub fn set_page_resource_budget(&self, bytes: usize) {
        self.inspector_bodies()
            .lock()
            .set_page_resource_budget(bytes);
        self.inspector
            .page_resource_budget
            .store(bytes, Ordering::Relaxed);
    }

    pub(crate) fn stage_network_observation(
        &self,
        report: &mut moli_page_types::ScriptNetworkOutputItem,
    ) -> (
        moli_page_types::ScriptNetworkOutputItem,
        Option<super::PendingBody>,
    ) {
        let body = self.stage_response_body(report);
        let observation = report.clone();
        // The inspector owns upload retention for Network.getRequestPostData.
        // Standalone Browser reports have no inspector and keep their uploads.
        if self.inspector.pending.get().is_some() {
            report.discard_report_uploads();
        }
        (observation, body)
    }

    pub(crate) fn stage_response_body(
        &self,
        item: &mut moli_page_types::ScriptNetworkOutputItem,
    ) -> Option<super::PendingBody> {
        super::pending_bodies::PendingBodies::stage(self.inspector.pending.get()?, item)
    }

    pub(crate) fn needs_response_body(&self, bytes: usize) -> bool {
        self.inspector.pending.get().is_none()
            || bytes <= self.inspector.response_body_limit.load(Ordering::Relaxed)
            || bytes <= self.inspector.page_resource_budget.load(Ordering::Relaxed)
    }

    /// Maximum raw body needed by any inspector observing this target.
    pub fn set_response_body_limit(&self, bytes: usize) {
        self.inspector
            .response_body_limit
            .store(bytes, Ordering::Relaxed);
    }

    pub fn response_body_limit(&self) -> usize {
        if self.retain_xhr_response_bodies {
            usize::MAX
        } else {
            self.inspector.response_body_limit.load(Ordering::Relaxed)
        }
    }
}

impl PartialEq for NetworkEventSubscription {
    fn eq(&self, other: &Self) -> bool {
        self.retain_xhr_response_bodies == other.retain_xhr_response_bodies
            && Arc::ptr_eq(&self.inspector, &other.inspector)
    }
}
impl Eq for NetworkEventSubscription {}

/// Mutable network policy owned by one Page/target.
///
/// Clones intentionally share state. A committed Document and its child
/// Documents observe the same target policy, while a new target must call
/// [`Self::isolated_copy`] before it begins issuing requests.
///
/// Request configuration and network emulation conditions have different
/// capture boundaries. Headers, blocked URLs and loading policy are frozen
/// when a request begins. Offline emulation remains a live target condition,
/// matching Chromium's throttling-profile token: a request paused by DevTools
/// observes conditions in effect when it is actually resumed.
#[derive(Debug, Clone)]
pub struct PageNetworkPolicy {
    pub(crate) network_events: NetworkEventSubscription,
    state: Arc<Mutex<PageNetworkPolicyState>>,
    network_conditions: Arc<Mutex<PageNetworkConditionsState>>,
    // Unit-test fixtures also use native pauses to supply synthetic network responses.
    #[cfg(any(test, feature = "devtools"))]
    subresource_interception: Arc<Mutex<SubresourceInterceptionClasses>>,
}

impl Default for PageNetworkPolicy {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(PageNetworkPolicyState::default())),
            network_events: NetworkEventSubscription::default(),
            network_conditions: Arc::new(Mutex::new(PageNetworkConditionsState::default())),
            #[cfg(any(test, feature = "devtools"))]
            subresource_interception: Arc::default(),
        }
    }
}

impl PageNetworkPolicy {
    pub fn with_xhr_response_bodies(mut self, retain: bool) -> Self {
        self.network_events.retain_xhr_response_bodies = retain;
        self
    }

    pub fn network_event_subscription(&self) -> NetworkEventSubscription {
        self.network_events.clone()
    }

    pub fn new(
        optional_resource_fetch_mask: OptionalResourceFetchMask,
        subframe_loading_enabled: bool,
        author_styles_disabled: bool,
    ) -> Self {
        let state = PageNetworkPolicyState {
            optional_resource_fetch_mask,
            subframe_loading_enabled,
            author_styles_disabled,
            ..PageNetworkPolicyState::default()
        };
        Self {
            state: Arc::new(Mutex::new(state)),
            network_events: NetworkEventSubscription::default(),
            network_conditions: Arc::new(Mutex::new(PageNetworkConditionsState::default())),
            #[cfg(any(test, feature = "devtools"))]
            subresource_interception: Arc::default(),
        }
    }

    /// Copies request configuration and network conditions into a new target.
    /// Target-local protocol interception starts disabled; ordinary
    /// `clone()` keeps sharing the original target policy.
    pub fn isolated_copy(&self) -> Self {
        Self::from_snapshot(self.snapshot())
    }

    /// Returns a Document-owned mutable view within the same Page target.
    ///
    /// Renderer Documents need independent request-policy state, but resource
    /// reuse across top-level navigation and protocol interception remain
    /// owned by the stable Page.
    pub fn isolated_same_page_copy(&self) -> Self {
        Self {
            network_events: self.network_events.clone(),
            #[cfg(any(test, feature = "devtools"))]
            subresource_interception: Arc::clone(&self.subresource_interception),
            ..Self::from_snapshot_with_memory_cache_partition(
                self.snapshot(),
                self.memory_cache_partition_id(),
            )
        }
    }

    pub fn shares_memory_cache_partition_with(&self, other: &Self) -> bool {
        self.memory_cache_partition_id() == other.memory_cache_partition_id()
    }

    pub fn from_snapshot(snapshot: PageNetworkPolicySnapshot) -> Self {
        Self::from_snapshot_with_memory_cache_partition(snapshot, next_memory_cache_partition_id())
    }

    fn from_snapshot_with_memory_cache_partition(
        snapshot: PageNetworkPolicySnapshot,
        memory_cache_partition_id: u64,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(PageNetworkPolicyState {
                revision: snapshot.configuration_revision,
                memory_cache_partition_id,
                extra_http_headers: snapshot.extra_http_headers,
                browser_identity: snapshot.browser_identity,
                prefers_dark_color_scheme: snapshot.prefers_dark_color_scheme,
                blocked_url_patterns: snapshot.blocked_url_patterns,
                optional_resource_fetch_mask: snapshot.optional_resource_fetch_mask,
                subframe_loading_enabled: snapshot.subframe_loading_enabled,
                author_styles_disabled: snapshot.author_styles_disabled,
                bypass_service_worker: snapshot.bypass_service_worker,
                cache_disabled: snapshot.cache_disabled,
            })),
            network_events: NetworkEventSubscription::default(),
            network_conditions: Arc::new(Mutex::new(PageNetworkConditionsState {
                revision: snapshot.network_conditions_revision,
                offline: snapshot.network_offline,
            })),
            #[cfg(any(test, feature = "devtools"))]
            subresource_interception: Arc::default(),
        }
    }

    /// Freezes request configuration while retaining the target's live
    /// network-emulation conditions and interception rules.
    ///
    /// A resource lease uses this view to keep its original backend, headers
    /// and blocked-URL policy across re-entry. It deliberately continues to
    /// observe `Network.emulateNetworkConditions`, including while a DevTools
    /// request-stage interception is paused. Interception rules also stay live
    /// so existing Documents and workers observe subsequent enable/disable calls.
    pub(crate) fn frozen_request_view(&self) -> Self {
        let snapshot = self.snapshot();
        Self {
            state: Arc::new(Mutex::new(PageNetworkPolicyState {
                revision: snapshot.configuration_revision,
                memory_cache_partition_id: snapshot.memory_cache_partition_id,
                extra_http_headers: snapshot.extra_http_headers,
                browser_identity: snapshot.browser_identity,
                prefers_dark_color_scheme: snapshot.prefers_dark_color_scheme,
                blocked_url_patterns: snapshot.blocked_url_patterns,
                optional_resource_fetch_mask: snapshot.optional_resource_fetch_mask,
                subframe_loading_enabled: snapshot.subframe_loading_enabled,
                author_styles_disabled: snapshot.author_styles_disabled,
                bypass_service_worker: snapshot.bypass_service_worker,
                cache_disabled: snapshot.cache_disabled,
            })),
            network_conditions: Arc::clone(&self.network_conditions),
            network_events: self.network_events.clone(),
            #[cfg(any(test, feature = "devtools"))]
            subresource_interception: Arc::clone(&self.subresource_interception),
        }
    }

    pub(crate) fn memory_cache_partition_id(&self) -> u64 {
        self.state.lock().memory_cache_partition_id
    }

    pub fn shares_state_with(&self, other: &Self) -> bool {
        let shares_state = Arc::ptr_eq(&self.state, &other.state)
            && Arc::ptr_eq(&self.network_conditions, &other.network_conditions);
        #[cfg(any(test, feature = "devtools"))]
        let shares_state = shares_state
            && Arc::ptr_eq(
                &self.subresource_interception,
                &other.subresource_interception,
            );
        shares_state
    }

    /// Captures the current request configuration and network conditions.
    ///
    /// Protocol interception stays with its target and is not copied into
    /// snapshots. A normal request preparation retains this snapshot. A
    /// long-lived resource lease instead uses [`Self::frozen_request_view`] so
    /// that DevTools network conditions remain live while request
    /// configuration cannot drift across JavaScript/CDP re-entry.
    pub fn snapshot(&self) -> PageNetworkPolicySnapshot {
        let state = self.state.lock();
        let network_conditions = self.network_conditions.lock();
        PageNetworkPolicySnapshot {
            memory_cache_partition_id: state.memory_cache_partition_id,
            configuration_revision: state.revision,
            network_conditions_revision: network_conditions.revision,
            extra_http_headers: state.extra_http_headers.clone(),
            browser_identity: state.browser_identity.clone(),
            prefers_dark_color_scheme: state.prefers_dark_color_scheme,
            network_offline: network_conditions.offline,
            blocked_url_patterns: state.blocked_url_patterns.clone(),
            optional_resource_fetch_mask: state.optional_resource_fetch_mask,
            subframe_loading_enabled: state.subframe_loading_enabled,
            author_styles_disabled: state.author_styles_disabled,
            bypass_service_worker: state.bypass_service_worker,
            cache_disabled: state.cache_disabled,
        }
    }

    pub fn revision(&self) -> u64 {
        self.snapshot().revision()
    }

    pub fn set_extra_http_headers(&self, headers: &moli_fetch::RequestHeaders) {
        let headers = headers
            .iter()
            .map(|(name, value)| {
                (
                    name.clone().into_boxed_str(),
                    value.clone().into_boxed_slice(),
                )
            })
            .collect::<Vec<_>>();
        let headers: SharedHeaderList = Arc::from(headers);
        let mut state = self.state.lock();
        if state.extra_http_headers == headers {
            return;
        }
        state.extra_http_headers = headers;
        state.advance_revision();
    }

    #[cfg(any(test, feature = "devtools"))]
    pub(crate) fn set_browser_identity_override(
        &self,
        identity: Option<Arc<moli_browser_profile::BrowserIdentityProfile>>,
    ) {
        let mut state = self.state.lock();
        if state.browser_identity == identity {
            return;
        }
        state.browser_identity = identity;
        // Worker imports must not reuse renderer-cache responses prepared for
        // a different identity. The shared transport/cache budget is unchanged.
        state.memory_cache_partition_id = next_memory_cache_partition_id();
        state.advance_revision();
    }

    pub(crate) fn browser_identity_override(
        &self,
    ) -> Option<Arc<moli_browser_profile::BrowserIdentityProfile>> {
        self.state.lock().browser_identity.clone()
    }

    pub fn set_prefers_dark_color_scheme(&self, prefers_dark: bool) {
        let mut state = self.state.lock();
        if state.prefers_dark_color_scheme != prefers_dark {
            state.prefers_dark_color_scheme = prefers_dark;
            state.advance_revision();
        }
    }

    pub fn set_network_offline(&self, offline: bool) {
        let mut conditions = self.network_conditions.lock();
        if conditions.offline == offline {
            return;
        }
        conditions.offline = offline;
        conditions.advance_revision();
    }

    pub fn set_blocked_url_patterns(&self, patterns: &[String]) {
        let patterns = patterns
            .iter()
            .map(|pattern| pattern.clone().into_boxed_str())
            .collect::<Vec<_>>();
        let patterns: SharedPatternList = Arc::from(patterns);
        let mut state = self.state.lock();
        if state.blocked_url_patterns == patterns {
            return;
        }
        state.blocked_url_patterns = patterns;
        state.advance_revision();
    }

    /// Live target eligibility only. Protocol rules and session ordering stay
    /// with their canonical protocol owner, rather than being copied to XHR.
    #[cfg(any(test, feature = "devtools"))]
    pub fn set_subresource_interception(&self, classes: SubresourceInterceptionClasses) {
        *self.subresource_interception.lock() = classes;
    }

    pub(crate) fn subresource_interception_config(&self) -> SubresourceInterceptionClasses {
        #[cfg(any(test, feature = "devtools"))]
        {
            *self.subresource_interception.lock()
        }
        #[cfg(not(any(test, feature = "devtools")))]
        {
            SubresourceInterceptionClasses::NONE
        }
    }

    pub(crate) fn should_intercept_subresource(
        &self,
        resource_type: SubresourceResourceType,
    ) -> bool {
        self.subresource_interception_config()
            .intercepts(resource_type)
    }

    pub fn set_optional_resource_fetch_mask(&self, mask: OptionalResourceFetchMask) {
        let mut state = self.state.lock();
        if state.optional_resource_fetch_mask == mask {
            return;
        }
        state.optional_resource_fetch_mask = mask;
        state.advance_revision();
    }

    pub fn optional_resource_fetch_mask(&self) -> OptionalResourceFetchMask {
        self.state.lock().optional_resource_fetch_mask
    }

    pub fn set_optional_resource_fetch_enabled(
        &self,
        resource_type: SubresourceResourceType,
        enabled: bool,
    ) {
        let Some(resource) = OptionalResourceFetchMask::for_resource_type(resource_type) else {
            return;
        };
        let mut state = self.state.lock();
        let before = state.optional_resource_fetch_mask;
        state.optional_resource_fetch_mask.set(resource, enabled);
        if state.optional_resource_fetch_mask != before {
            state.advance_revision();
        }
    }

    pub fn optional_resource_fetch_enabled(&self, resource_type: SubresourceResourceType) -> bool {
        self.state
            .lock()
            .optional_resource_fetch_mask
            .allows(resource_type)
    }

    pub fn set_subframe_loading_enabled(&self, enabled: bool) {
        let mut state = self.state.lock();
        if state.subframe_loading_enabled == enabled {
            return;
        }
        state.subframe_loading_enabled = enabled;
        state.advance_revision();
    }

    pub fn subframe_loading_enabled(&self) -> bool {
        self.state.lock().subframe_loading_enabled
    }

    pub fn author_styles_disabled(&self) -> bool {
        self.state.lock().author_styles_disabled
    }

    pub fn set_bypass_service_worker(&self, bypass: bool) {
        let mut state = self.state.lock();
        if state.bypass_service_worker == bypass {
            return;
        }
        state.bypass_service_worker = bypass;
        state.advance_revision();
    }

    pub fn bypass_service_worker(&self) -> bool {
        self.state.lock().bypass_service_worker
    }

    pub fn set_cache_disabled(&self, disabled: bool) {
        let mut state = self.state.lock();
        if state.cache_disabled == disabled {
            return;
        }
        state.cache_disabled = disabled;
        state.advance_revision();
    }

    pub fn cache_disabled(&self) -> bool {
        self.state.lock().cache_disabled
    }
}

/// Immutable request-time view of one Page's network policy.
///
/// The `Arc`-backed lists make capture cheap while guaranteeing that a CDP
/// mutation cannot alter a request already being prepared.
#[derive(Debug, Clone)]
pub struct PageNetworkPolicySnapshot {
    memory_cache_partition_id: u64,
    configuration_revision: u64,
    network_conditions_revision: u64,
    extra_http_headers: SharedHeaderList,
    browser_identity: Option<Arc<moli_browser_profile::BrowserIdentityProfile>>,
    prefers_dark_color_scheme: bool,
    network_offline: bool,
    blocked_url_patterns: SharedPatternList,
    optional_resource_fetch_mask: OptionalResourceFetchMask,
    subframe_loading_enabled: bool,
    author_styles_disabled: bool,
    bypass_service_worker: bool,
    cache_disabled: bool,
}

impl PageNetworkPolicySnapshot {
    pub fn revision(&self) -> u64 {
        self.configuration_revision
            .saturating_add(self.network_conditions_revision)
    }

    pub fn network_offline(&self) -> bool {
        self.network_offline
    }

    pub fn optional_resource_fetch_mask(&self) -> OptionalResourceFetchMask {
        self.optional_resource_fetch_mask
    }

    pub fn subframe_loading_enabled(&self) -> bool {
        self.subframe_loading_enabled
    }

    pub fn author_styles_disabled(&self) -> bool {
        self.author_styles_disabled
    }

    pub fn bypass_service_worker(&self) -> bool {
        self.bypass_service_worker
    }

    pub fn cache_disabled(&self) -> bool {
        self.cache_disabled
    }

    pub(crate) fn blocks_url(&self, url: &url::Url) -> bool {
        self.blocked_url_patterns
            .iter()
            .any(|pattern| url_pattern_matches(pattern, url.as_str()))
    }

    /// Merge headers without enforcing network availability or resource policy.
    /// Existing request fields, including empty values, take precedence.
    pub(crate) fn apply_request_headers(&self, request: &mut Request) {
        if !self.extra_http_headers.is_empty() {
            let headers = moli_fetch::RequestHeaders::from_bytes(
                self.extra_http_headers
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.to_vec()))
                    .collect(),
            );
            request.apply_default_headers(&headers);
        }
    }

    pub(crate) fn apply_to_request(&self, mut request: Request) -> Result<Request> {
        request = request.with_color_scheme_preference(self.prefers_dark_color_scheme);
        // Worker fetch/XHR enforce their loading policy at the API boundary,
        // but still inherit the identity captured by their resource lease.
        if let Some(identity) = &self.browser_identity {
            request = request.with_browser_identity(identity.clone());
        }

        // Fetch and XHR can enforce loading policy at the API boundary, but
        // the HTTP cache still needs the target's DevTools bypass setting.
        if self.cache_disabled
            && (request.uses_page_network_policy()
                || matches!(
                    request.browser_request_metadata(),
                    Some(BrowserRequestMetadata::Fetch | BrowserRequestMetadata::Xhr)
                ))
        {
            match request.effective_cache_mode() {
                RequestCacheMode::OnlyIfCached => return Err(moli_fetch::FetchCacheMiss.into()),
                RequestCacheMode::NoStore => {}
                _ => request = request.with_cache_mode(RequestCacheMode::Bypass),
            }
        }

        if !request.uses_page_network_policy() {
            return Ok(request);
        }

        if self.network_offline {
            if request.network_cookie_context().is_top_level_navigation() {
                return Err(anyhow::Error::new(NavigationNetworkError {
                    kind: NavigationNetworkErrorKind::InternetDisconnected,
                    unreachable_url: request.url,
                    request_method: request.method,
                    request_headers: request.request_headers,
                })
                .context("Network emulation offline"));
            }
            return Err(anyhow!("Network emulation offline"));
        }
        if self.blocks_url(&request.url) {
            return Err(anyhow!(BLOCKED_BY_CLIENT_ERROR_TEXT));
        }
        if self.author_styles_disabled
            && matches!(
                request.resource_type,
                moli_fetch::RequestResourceType::CssStyleSheet
                    | moli_fetch::RequestResourceType::LatePreloadCssStyleSheet
            )
        {
            return Err(anyhow!(BLOCKED_BY_CLIENT_ERROR_TEXT));
        }

        self.apply_request_headers(&mut request);
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "devtools")]
    #[test]
    fn interception_eligibility_follows_same_target_views_only() {
        let page = PageNetworkPolicy::default();
        let document = page.isolated_same_page_copy();
        let worker = page.frozen_request_view();
        page.set_subresource_interception(SubresourceInterceptionClasses::FETCH_LIKE);
        let target = page.isolated_copy();
        for view in [&page, &document, &worker] {
            assert!(view.should_intercept_subresource(SubresourceResourceType::Xhr));
            assert!(!view.should_intercept_subresource(SubresourceResourceType::Image));
        }
        assert!(!target.should_intercept_subresource(SubresourceResourceType::Xhr));
        page.set_subresource_interception(SubresourceInterceptionClasses::NONE);
        for view in [&page, &document, &worker] {
            assert!(!view.should_intercept_subresource(SubresourceResourceType::Xhr));
        }
        assert!(!target.should_intercept_subresource(SubresourceResourceType::Xhr));
    }

    #[test]
    fn isolated_policy_copy_preserves_values_without_sharing_mutations() {
        let policy = PageNetworkPolicy::new(OptionalResourceFetchMask::IMAGE, false, true);
        policy.set_extra_http_headers(&vec![("x-owner".to_owned(), "first".to_owned())].into());
        let isolated = policy.isolated_copy();

        assert!(!policy.shares_state_with(&isolated));
        assert_eq!(
            isolated.optional_resource_fetch_mask(),
            OptionalResourceFetchMask::IMAGE
        );
        assert!(!isolated.subframe_loading_enabled());
        assert!(isolated.author_styles_disabled());

        isolated.set_network_offline(true);
        isolated.set_extra_http_headers(&vec![("x-owner".to_owned(), "second".to_owned())].into());

        assert!(!policy.snapshot().network_offline());
        let original = policy
            .snapshot()
            .apply_to_request(
                Request::get("https://example.test/unwrap")
                    .unwrap()
                    .with_page_network_policy(),
            )
            .unwrap();
        assert_eq!(
            original.request_headers.to_byte_strings(),
            vec![("x-owner".to_owned(), "first".to_owned())]
        );
    }

    #[test]
    fn author_style_policy_blocks_only_stylesheet_requests() {
        let policy = PageNetworkPolicy::new(OptionalResourceFetchMask::NONE, true, true);

        for resource_type in [
            moli_fetch::RequestResourceType::CssStyleSheet,
            moli_fetch::RequestResourceType::LatePreloadCssStyleSheet,
        ] {
            let error = policy
                .snapshot()
                .apply_to_request(
                    Request::get("https://example.test/page.css")
                        .unwrap()
                        .with_resource_type(resource_type)
                        .with_page_network_policy(),
                )
                .expect_err("disabled author styles must block CSS requests");
            assert_eq!(error.to_string(), BLOCKED_BY_CLIENT_ERROR_TEXT);
        }

        let script = policy
            .snapshot()
            .apply_to_request(
                Request::get("https://example.test/page.js")
                    .unwrap()
                    .with_resource_type(moli_fetch::RequestResourceType::Script)
                    .with_page_network_policy(),
            )
            .expect("disabling styles must not block scripts");
        assert_eq!(
            script.resource_type,
            moli_fetch::RequestResourceType::Script
        );
    }

    #[test]
    fn request_snapshot_does_not_observe_later_policy_mutation() {
        let policy = PageNetworkPolicy::default();
        policy.set_extra_http_headers(
            &vec![("x-policy-revision".to_owned(), "one".to_owned())].into(),
        );
        let snapshot = policy.snapshot();

        policy.set_extra_http_headers(
            &vec![("x-policy-revision".to_owned(), "two".to_owned())].into(),
        );
        policy.set_network_offline(true);

        let request = snapshot
            .apply_to_request(
                Request::get("https://example.test/snapshot")
                    .unwrap()
                    .with_page_network_policy(),
            )
            .unwrap();
        assert_eq!(
            request.request_headers.to_byte_strings(),
            vec![("x-policy-revision".to_owned(), "one".to_owned())]
        );
        assert!(policy.snapshot().network_offline());
        assert!(policy.revision() > snapshot.revision());
    }

    #[test]
    fn page_headers_survive_request_scoped_override_restoration_on_redirect() {
        let policy = PageNetworkPolicy::default();
        policy.set_extra_http_headers(&vec![("x-page".to_owned(), "page".to_owned())].into());
        let mut request = policy
            .snapshot()
            .apply_to_request(
                Request::new(
                    "GET",
                    "https://example.test/redirect",
                    None,
                    vec![("x-hop".to_owned(), "initial-only".to_owned())],
                )
                .unwrap()
                .with_page_network_policy()
                .with_redirect_headers(Some(Vec::new().into())),
            )
            .unwrap();
        assert_eq!(
            request.request_headers.to_byte_strings(),
            vec![("x-hop".to_owned(), "initial-only".to_owned())],
        );
        request.apply_redirect_status(302);
        assert_eq!(
            request.request_headers.to_byte_strings(),
            vec![("x-page".to_owned(), "page".to_owned())],
        );
    }

    #[test]
    fn cache_disabled_applies_to_page_fetch_and_xhr_without_relaxing_cache_constraints() {
        let policy = PageNetworkPolicy::default();
        let before = policy.revision();
        policy.set_cache_disabled(true);

        let snapshot = policy.snapshot();
        let base = Request::get("https://example.test/cache").unwrap();
        let unscoped = snapshot.apply_to_request(base.clone()).unwrap();
        assert_eq!(unscoped.cache_mode(), RequestCacheMode::Default);
        for request in [
            base.clone().with_page_network_policy(),
            base.clone()
                .with_browser_request_metadata(BrowserRequestMetadata::Fetch),
            base.with_browser_request_metadata(BrowserRequestMetadata::Xhr),
        ] {
            for (mode, expected) in [
                (RequestCacheMode::Default, RequestCacheMode::Bypass),
                (RequestCacheMode::Validate, RequestCacheMode::Bypass),
                (RequestCacheMode::Bypass, RequestCacheMode::Bypass),
                (RequestCacheMode::NoStore, RequestCacheMode::NoStore),
            ] {
                let applied = snapshot
                    .apply_to_request(request.clone().with_cache_mode(mode))
                    .unwrap();
                assert_eq!(applied.cache_mode(), expected, "initial mode: {mode:?}");
            }
            let miss = snapshot
                .apply_to_request(request.with_cache_mode(RequestCacheMode::OnlyIfCached))
                .unwrap_err();
            assert!(miss.is::<moli_fetch::FetchCacheMiss>());
        }
        assert!(policy.cache_disabled());
        assert!(policy.revision() > before);
    }

    #[test]
    fn frozen_request_view_keeps_configuration_but_observes_live_network_conditions() {
        let policy = PageNetworkPolicy::default();
        policy.set_extra_http_headers(
            &vec![("x-policy-revision".to_owned(), "one".to_owned())].into(),
        );
        let request_view = policy.frozen_request_view();

        policy.set_extra_http_headers(
            &vec![("x-policy-revision".to_owned(), "two".to_owned())].into(),
        );
        let request = request_view
            .snapshot()
            .apply_to_request(
                Request::get("https://example.test/frozen")
                    .unwrap()
                    .with_page_network_policy(),
            )
            .unwrap();
        assert_eq!(
            request.request_headers.to_byte_strings(),
            vec![("x-policy-revision".to_owned(), "one".to_owned())],
            "request configuration must remain the one captured at registration"
        );

        policy.set_network_offline(true);
        assert!(
            request_view.snapshot().network_offline(),
            "a paused request must observe live DevTools network conditions"
        );
        policy.set_network_offline(false);
        assert!(
            !request_view.snapshot().network_offline(),
            "resuming online must update the same network-condition handle"
        );
    }

    #[test]
    fn request_identity_is_frozen_before_later_worker_overrides() {
        let policy = PageNetworkPolicy::default();
        let config = moli_fetch::FetchConfig::default();
        let identity = |ua: &str, language: &str| {
            Arc::new(moli_browser_profile::BrowserIdentityProfile::new(
                ua, language,
            ))
        };
        policy.set_browser_identity_override(Some(identity("Worker/A", "fr-FR")));
        let request_view = policy.frozen_request_view();
        let partition = request_view.memory_cache_partition_id();
        policy.set_browser_identity_override(Some(identity("Worker/B", "de-DE")));
        assert_ne!(partition, policy.memory_cache_partition_id());
        let request = || {
            Request::get("https://example.test/worker-fetch")
                .unwrap()
                .with_browser_request_metadata(moli_fetch::BrowserRequestMetadata::Fetch)
        };
        let frozen = request_view.snapshot().apply_to_request(request()).unwrap();
        let current = policy.snapshot().apply_to_request(request()).unwrap();
        policy.set_browser_identity_override(None);
        for (request, ua, language) in [
            (frozen, "Worker/A", "fr-FR"),
            (current, "Worker/B", "de-DE"),
        ] {
            let headers = moli_fetch::outgoing_request_headers(&config, &request, None);
            assert!(
                headers
                    .iter()
                    .any(|(name, value)| name.eq_ignore_ascii_case("user-agent") && value == ua)
            );
            assert!(
                headers
                    .iter()
                    .any(|(name, value)| name.eq_ignore_ascii_case("accept-language")
                        && value == language)
            );
        }
        assert!(policy.browser_identity_override().is_none());
    }
}
