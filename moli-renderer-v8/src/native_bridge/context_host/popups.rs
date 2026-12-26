use crate::SharedWebStorageStore;
mod renderer_owned;

use super::child_documents::LocalChildDocumentPreparation;
use super::{NavigationHistoryEntrySeed, PageScriptHost};
use crate::content_security_policy::ContentSecurityPolicy;
use crate::event_type::EventTypeKey;
use crate::navigation_document::{
    decode_navigation_document_response, navigation_response_content_type,
};
use crate::{
    content_security_policy::content_security_policy_forces_opaque_origin,
    context_bootstrap::{
        WINDOW_NAME_SLOT, apply_local_window_location_navigation,
        capture_navigation_entry_seed_for_holder, construct_original_event,
        construct_original_page_transition_event,
        dispatch_simple_event_target_event_with_original_target,
        finish_cross_document_navigation_for_window, history_entry_seed_for_location_kind,
        initialize_simple_event_target, install_navigation_bootstrap_entry_for_holder,
        install_simple_window_event_handlers, install_storage_aliases_for_window,
        navigation_unload_event_active, scoped_indexed_db_factory,
        sync_window_location_history_navigation_runtime_surface,
        sync_window_location_runtime_state, web_storage_area_key_for_storage_key,
    },
    document_runtime::create_content_security_policy_violation_event,
    document_runtime::{DocumentPolicyContainer, DocumentSandboxPolicy, DomHandle},
    host::{DispatchStatus, HostTimerOwner, PopupWindowEventTarget, event_dispatch_status},
    native_bridge::{
        NavigationHistorySerializedEntry, OwnerDispatchScope, WindowTaskTarget,
        document::set_document_associated_window,
        element::SpecialBrowsingContextTarget,
        helpers::{
            child_script_declared_global_names, object_has_own_named_property, set_object_slot,
            set_object_value,
        },
    },
    network::navigation::{NavigationInterception, NavigationMainResource},
    runtime::RendererPendingPopupActivation,
    types::{
        LoadedChildDocument, LoadedChildScriptSource, PopupClassicScriptLoadCompletion,
        PopupDocumentLoadCompletion, PopupDocumentLoadOutcome,
    },
    util::{
        context_host_ptr_from_global_bridge, get_private_value, set_private_value,
        throw_type_error, v8_string, v8str,
    },
    window_document_identity::{
        LightweightPopupDocumentId, LightweightPopupDocumentOwner, LightweightPopupLocalWindowId,
    },
};
use anyhow::Result;
use moli_fetch::{NetworkFetchResult, Request};
use moli_page_types::{NavigationSourceDocument, replace_navigation_entry_seed_for_javascript_url};
use moli_storage_key::{MoliStorageKey, StoragePartitionRelation, site_for_url};
use moli_webapi::events::fallback::{PlainEventDeclaration, PlainPopStateEventDeclaration};
use moli_webapi_declare::{ObjectLiteralDeclaration, WebApiObject};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};
use url::Url;

mod document_stream;
mod event_handlers;
mod lifecycle;
pub(super) mod realm;
use document_stream::{PopupDocumentStream, PopupStreamScriptMode};
use event_handlers::{
    PopupWindowContentEventHandlers, clear_lightweight_popup_window_document_event_state,
};
const LIGHTWEIGHT_POPUP_ID_SLOT: &str = "__lmLightweightPopupId";
const LIGHTWEIGHT_POPUP_OPENER_SLOT: &str = "__lmLightweightPopupOpener";
const ACTIVE_LIGHTWEIGHT_POPUP_ID_SLOT: &str = "__lmActiveLightweightPopupId";
const LIGHTWEIGHT_POPUP_JAVASCRIPT_POPUP_ID_SLOT: &str = "__lmLightweightPopupJavascriptPopupId";
const LIGHTWEIGHT_POPUP_JAVASCRIPT_DOCUMENT_ID_SLOT: &str =
    "__lmLightweightPopupJavascriptDocumentId";
const LIGHTWEIGHT_POPUP_JAVASCRIPT_NAVIGATION_ID_SLOT: &str =
    "__lmLightweightPopupJavascriptNavigationId";
const LIGHTWEIGHT_POPUP_JAVASCRIPT_SOURCE_SLOT: &str = "__lmLightweightPopupJavascriptSource";

/// Whether applying a popup response entered author code or an event-dispatch
/// algorithm before returning to the enclosing Page resource task.
///
/// This is an execution-produced fact, not scheduler metadata. The caller uses
/// it only to choose the already-selected task's completion boundary.
#[must_use = "popup body activity determines the enclosing task completion"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PopupDocumentLoadBodyActivity {
    NoPageCodeOrEventDispatch,
    PageCodeOrEventDispatchAttempted,
}

/// Result of consuming one exact popup-document response terminal.
///
/// `NotApplied` means the inner popup target disappeared after the outer Page
/// owner had authorized the task. `Applied` remains distinct even if author
/// code replaced the popup while the body was running: any code already
/// entered still owns the surrounding task-end checkpoint.
#[must_use = "popup application determines the enclosing task completion"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PopupDocumentLoadApplication {
    NotApplied,
    Applied {
        body_activity: PopupDocumentLoadBodyActivity,
        parser_completion: Option<PopupDocumentParserCompletion>,
    },
}

#[must_use = "popup script application determines the enclosing task completion"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PopupClassicScriptLoadApplication {
    NotApplied,
    Applied {
        body_activity: PopupDocumentLoadBodyActivity,
        parser_completion: Option<PopupDocumentParserCompletion>,
    },
}

/// Execution-produced parser completion, resumed only after its producing
/// resource or javascript-URL task has completed the script checkpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PopupDocumentParserCompletion {
    pub(crate) window: PopupWindowEventTarget,
    pub(crate) task: LightweightPopupNavigationTaskToken,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PopupDomContentLoadedState {
    NotRequired,
    Parsing,
    AwaitingInteractive,
    AwaitingDomContentLoaded,
    Queued,
    Dispatching,
    Dispatched,
}

#[derive(Default, WebApiObject)]
#[webapi(plain)]
struct LightweightPopupWindowMethodsDeclaration {
    #[webapi(method, length = 0, callback = lightweight_popup_close_callback)]
    close: (),
}

#[derive(Default, WebApiObject)]
#[webapi(fragment)]
struct LightweightPopupWindowNameDeclaration {
    #[webapi(
        accessor_property,
        enumerable,
        getter = lightweight_popup_window_name_getter,
        setter = lightweight_popup_window_name_setter, access_policy = crate::context_bootstrap::require_same_origin_window_receiver)]
    name: (),
}

#[derive(Default, WebApiObject)]
#[webapi(fragment)]
struct LightweightPopupWindowOriginDeclaration {
    #[webapi(
        accessor_property,
        enumerable,
        getter = lightweight_popup_window_origin_getter,
        setter = lightweight_popup_window_origin_setter, access_policy = crate::context_bootstrap::require_same_origin_window_receiver)]
    origin: (),
}

#[derive(WebApiObject)]
#[webapi(fragment)]
struct LightweightPopupWindowOpenerDeclaration<'scope> {
    popup_id: v8::Local<'scope, v8::BigInt>,
    #[webapi(
        accessor_property,
        enumerable,
        getter = lightweight_popup_window_opener_getter,
        setter = lightweight_popup_window_opener_setter,
        data = self.popup_id,
        setter_data = self.popup_id, setter_access_policy = crate::context_bootstrap::require_same_origin_window_receiver)]
    opener: (),
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct LightweightPopupComputedStyleMethodDeclaration {
    #[webapi(method, length = 1, callback = crate::window_host::window_get_computed_style_callback, access_policy = crate::context_bootstrap::require_same_origin_window_receiver)]
    get_computed_style: (),
}

#[derive(Debug, Clone)]
pub(super) struct PendingLightweightPopupDocumentLoad {
    navigation_start: std::time::Instant,
    pub(super) target_url: Url,
    pub(super) previous_url: Url,
    pub(super) target: LightweightPopupDocumentFetchTarget,
    pub(super) document_state: LightweightPopupDocumentState,
    history: PendingLightweightPopupHistory,
    pub(super) resource_loader: Option<crate::network::navigation::NavigationResourceLoader>,
}

#[derive(Debug, Clone)]
enum PendingLightweightPopupHistory {
    Initial,
    Navigation(NavigationHistoryEntrySeed),
    Traversal(NavigationHistoryEntrySeed),
}

impl PendingLightweightPopupHistory {
    fn page_swap_navigation(
        &self,
        final_url: &Url,
        destination_origin: Option<String>,
    ) -> crate::context_bootstrap::PageSwapNavigation {
        crate::context_bootstrap::PageSwapNavigation::for_document(
            self.entry_seed().and_then(|seed| seed.activation.as_ref()),
            final_url,
            destination_origin,
        )
    }

    fn entry_seed(&self) -> Option<&NavigationHistoryEntrySeed> {
        match self {
            Self::Initial => None,
            Self::Navigation(seed) | Self::Traversal(seed) => Some(seed),
        }
    }

    fn install<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        window: v8::Local<'s, v8::Object>,
        final_url: &Url,
    ) {
        let Some(context) = window.get_creation_context(scope) else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let mut seed = match self.entry_seed() {
            Some(seed) => seed.clone(),
            None => {
                let Some(seed) = history_entry_seed_for_location_kind(
                    scope,
                    window,
                    final_url,
                    crate::context_bootstrap::LocationNavigationKind::Replace,
                ) else {
                    return;
                };
                seed
            }
        };
        if let Some(entry) = seed
            .entries
            .iter_mut()
            .find(|entry| entry.history_index == seed.current_index)
        {
            entry.url = final_url.as_str().to_owned();
        }
        if let Some(activation) = seed.activation.as_mut() {
            activation.entry.url = final_url.as_str().to_owned();
        }
        install_navigation_bootstrap_entry_for_holder(scope, window, &seed);
    }
}

#[derive(Clone, Copy)]
enum LightweightPopupParserStep {
    Script(DomHandle),
    WindowEventHandlers(DomHandle),
}

struct LightweightPopupClassicScriptContinuation {
    task: LightweightPopupNavigationTaskToken,
    document_handle: DomHandle,
    document_url: Url,
    stream_script: Option<(PopupStreamScriptMode, crate::parser::PreparedScript)>,
    parser_steps: Vec<LightweightPopupParserStep>,
    next_step_index: usize,
    response_content_security_policies: Vec<ContentSecurityPolicy>,
    response_content_security_report_only_policies: Vec<ContentSecurityPolicy>,
    response_content_security_reporting_endpoints:
        crate::content_security_policy::ContentSecurityPolicyReportingEndpoints,
}

enum LightweightPopupClassicScriptAdvance {
    Completed(PopupDocumentLoadBodyActivity),
    Pending(PopupDocumentLoadBodyActivity),
}

struct LightweightPopupDocumentProjectionSource<'a> {
    response_status: Option<u16>,
    response_links: &'a crate::response_links::DocumentResponseLinks,
    task: LightweightPopupNavigationTaskToken,
    document_url: &'a Url,
    markup: &'a str,
    content_type: Option<&'a str>,
    character_set: Option<&'a str>,
    policy_container: &'a DocumentPolicyContainer,
}

struct LightweightPopupDocumentProjectionApplication {
    document_handle: Option<DomHandle>,
    body_activity: PopupDocumentLoadBodyActivity,
    classic_script_load_pending: bool,
}

pub(super) struct PendingLightweightPopupClassicScriptLoad {
    target: LightweightPopupClassicScriptFetchTarget,
    script_handle: DomHandle,
    request_url: Url,
    continuation: LightweightPopupClassicScriptContinuation,
    cancel_handle: moli_fetch::FetchCancelHandle,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct LightweightPopupNavigationId(u64);

impl LightweightPopupNavigationId {
    fn new(value: u64) -> Self {
        Self(value)
    }

    fn as_u64(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy)]
enum LightweightPopupNavigationDocumentTarget {
    CurrentDocument,
    NewDocument,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct LightweightPopupNavigationTaskToken {
    document_owner: LightweightPopupDocumentOwner,
    navigation_id: LightweightPopupNavigationId,
}

impl LightweightPopupNavigationTaskToken {
    #[cfg(test)]
    pub(crate) fn for_test(
        document_owner: LightweightPopupDocumentOwner,
        navigation_id: u64,
    ) -> Self {
        Self {
            document_owner,
            navigation_id: LightweightPopupNavigationId::new(navigation_id),
        }
    }

    fn from_parts(
        document_owner: LightweightPopupDocumentOwner,
        navigation_id: LightweightPopupNavigationId,
    ) -> Self {
        Self {
            document_owner,
            navigation_id,
        }
    }

    pub(crate) fn document_owner(self) -> LightweightPopupDocumentOwner {
        self.document_owner
    }

    pub(crate) fn popup_id(self) -> u64 {
        self.document_owner.popup_id()
    }

    pub(crate) fn navigation_id(self) -> u64 {
        self.navigation_id.as_u64()
    }
}

/// Exact PageVm-local authorization target for one popup navigation fetch.
///
/// The navigation task binds the stable popup browsing context, the Document
/// owner that the response may commit, and the navigation generation. The
/// load id distinguishes the concrete in-flight request within that
/// navigation. A stable Page queue adds the producing root Document token to
/// namespace these PageVm-local counters across replacement.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct LightweightPopupDocumentFetchTarget {
    load_id: u64,
    task: LightweightPopupNavigationTaskToken,
}

impl LightweightPopupDocumentFetchTarget {
    fn new(load_id: u64, task: LightweightPopupNavigationTaskToken) -> Self {
        Self { load_id, task }
    }

    #[cfg(test)]
    pub(crate) fn for_test(load_id: u64, task: LightweightPopupNavigationTaskToken) -> Self {
        Self::new(load_id, task)
    }

    pub(crate) fn load_id(self) -> u64 {
        self.load_id
    }

    pub(crate) fn task(self) -> LightweightPopupNavigationTaskToken {
        self.task
    }
}

/// Exact owner of one parser-blocking classic script fetch in a lightweight
/// popup Document. The navigation token prevents a delayed response from
/// entering a replacement Document; `load_id` distinguishes successive
/// parser scripts in the same Document.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct LightweightPopupClassicScriptFetchTarget {
    load_id: u64,
    task: LightweightPopupNavigationTaskToken,
}

impl LightweightPopupClassicScriptFetchTarget {
    fn new(load_id: u64, task: LightweightPopupNavigationTaskToken) -> Self {
        Self { load_id, task }
    }

    pub(crate) fn load_id(self) -> u64 {
        self.load_id
    }

    pub(crate) fn task(self) -> LightweightPopupNavigationTaskToken {
        self.task
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LightweightPopupStorageScope {
    origin: String,
    area_key: String,
    storage_key: MoliStorageKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LightweightPopupDocumentState {
    pub(super) base_url: Url,
    // Initial about:blank inherits its creator's native secure-context state.
    // Unlike the base URL, this is not changed by author markup or document.open().
    pub(super) secure_context_available: bool,
    pub(super) policy_container: DocumentPolicyContainer,
    pub(super) document_domain_override: Option<String>,
}

struct LightweightPopupDocumentRecord {
    timeline_origin: std::time::Instant,
    owner: LightweightPopupDocumentOwner,
    started_at: std::time::Instant,
    // A popup is an independent top-level Document, not an embedded member of
    // the opener's frozen tree. Replacement and close drop this exact snapshot.
    layout: RefCell<super::layout_snapshot::LatestLayoutTreeCache>,
    local_window_id: LightweightPopupLocalWindowId,
    is_initial_empty_document: bool,
    // document.open() preserves whether navigation initialized Navigation entries.
    has_committed_navigation: bool,
    url: Url,
    access_origin: Rc<RefCell<super::window_security_tokens::PopupWindowSecurityOrigin>>,
    secure_context: bool,
    state: LightweightPopupDocumentState,
    storage_scope: LightweightPopupStorageScope,
    wrapper: Option<v8::Global<v8::Object>>,
    handle: Option<DomHandle>,
    script_globals: HashMap<String, v8::Global<v8::Value>>,
    stream: Option<PopupDocumentStream>,
    content_event_handlers: PopupWindowContentEventHandlers,
    incomplete_child_frame_loads: HashSet<DomHandle>,
    dom_content_loaded: PopupDomContentLoadedState,
    pending_load_event: Option<LightweightPopupNavigationTaskToken>,
    queued_load_event: Option<LightweightPopupNavigationTaskToken>,
    load_event_dispatched: bool,
    unload_events_dispatched: bool,
    // Location replacement remains in effect while load callbacks run, and
    // document.open() does not make a previously loaded Document incomplete.
    completely_loaded: bool,
}

struct LightweightPopupDocumentCommit {
    navigation_start: std::time::Instant,
    owner: LightweightPopupDocumentOwner,
    location_url: Url,
    origin: LightweightPopupDocumentCommitOrigin,
    state: LightweightPopupDocumentState,
    storage_scope: LightweightPopupStorageScope,
    navigation_loader: Option<crate::network::navigation::NavigationResourceLoader>,
}

enum LightweightPopupDocumentCommitOrigin {
    RetainCurrent,
    InheritExact(super::window_security_tokens::WindowAccessOrigin),
    FromNavigationResponse(String),
}

#[derive(Debug)]
struct LightweightPopupDocumentTransition {
    retired_owner: Option<LightweightPopupDocumentOwner>,
    retired_local_window_id: Option<LightweightPopupLocalWindowId>,
    retired_document_handle: Option<DomHandle>,
    current_local_window_id: LightweightPopupLocalWindowId,
}

#[derive(Debug)]
struct LightweightPopupCloseTransition {
    retired_owner: LightweightPopupDocumentOwner,
    retired_local_window_id: LightweightPopupLocalWindowId,
    retired_document_handle: Option<DomHandle>,
}

struct LightweightPopupOpenState {
    document: LightweightPopupDocumentRecord,
    session_storage_store: SharedWebStorageStore,
}

enum LightweightPopupLifecycle {
    Open(Box<LightweightPopupOpenState>),
    // A retained Window can still expose its last committed isolation capability.
    Closed { cross_origin_isolated: bool },
}

pub(super) struct LightweightPopupBrowsingContextRecord {
    pub(in crate::native_bridge::context_host) name: crate::runtime::RendererBrowsingContextName,
    auxiliary_window: crate::runtime::RendererAuxiliaryWindow,
    name_lookup_allowed: bool,
    window_proxy: v8::Global<v8::Object>,
    facade_context: Option<v8::Global<v8::Context>>,
    opener: Option<super::PendingWindowMessageEndpoint>,
    opener_window: Option<v8::Global<v8::Object>>,
    location_url: Url,
    opener_sandbox_policy: Option<DocumentSandboxPolicy>,
    lifecycle: LightweightPopupLifecycle,
    closed_origin: Option<super::WindowSecurityOrigin>,
    navigation_id: LightweightPopupNavigationId,
}

impl LightweightPopupBrowsingContextRecord {
    fn is_live(&self) -> bool {
        matches!(self.lifecycle, LightweightPopupLifecycle::Open(_))
    }

    pub(in crate::native_bridge::context_host) fn is_open(&self) -> bool {
        self.is_live() && self.auxiliary_window.is_open()
    }
}

pub(crate) struct OpenedLightweightPopup<'scope> {
    pub(crate) window: v8::Local<'scope, v8::Object>,
    pub(crate) popup_id: u64,
    pub(crate) created_new_browsing_context: bool,
    pub(crate) document_response: Option<crate::runtime::RendererAuxiliaryDocumentResponse>,
}

impl<'scope> OpenedLightweightPopup<'scope> {
    pub(crate) fn allows_navigation_activation(
        &self,
        scope: &mut v8::PinScope<'scope, '_>,
        host: &PageScriptHost,
    ) -> bool {
        // An ignored native navigation must not escape through the separate
        // browser/CDP target activation route with its rejected URL.
        host.lightweight_popup_is_open(self.popup_id)
            && !navigation_unload_event_active(scope, self.window)
    }
}

fn inherit_lightweight_popup_opener_sandbox(
    target: &mut DocumentSandboxPolicy,
    opener: Option<DocumentSandboxPolicy>,
) {
    let Some(opener) = opener else {
        return;
    };
    target.forces_opaque_origin |= opener.forces_opaque_origin;
    target.allows_scripts &= opener.allows_scripts;
    target.allows_modals &= opener.allows_modals;
    target.allows_popups_to_escape &= opener.allows_popups_to_escape;
    target.sandboxes_document_domain |= opener.sandboxes_document_domain;
}

impl LightweightPopupDocumentState {
    fn new(
        base_url: Url,
        policy_container: DocumentPolicyContainer,
        secure_context_available: bool,
    ) -> Self {
        Self {
            base_url,
            secure_context_available,
            policy_container,
            document_domain_override: None,
        }
    }

    fn reset_for_empty_document(&mut self, base_url: Url) {
        self.base_url = base_url;
        self.document_domain_override = None;
    }

    fn apply_navigation_response(
        mut self,
        base_url: Url,
        response: DocumentPolicyContainer,
    ) -> Self {
        self.secure_context_available = moli_url::is_potentially_trustworthy_url(&base_url);
        self.base_url = base_url;
        self.document_domain_override = None;
        self.policy_container.referrer_policy = response.referrer_policy;
        self.policy_container.cross_origin_embedder_policy = response.cross_origin_embedder_policy;
        self.policy_container.document_isolation_policy = response.document_isolation_policy;
        self.policy_container.cross_origin_isolated = response.cross_origin_isolated;
        self.policy_container.coop_coep_isolation = response.coop_coep_isolation;
        self.policy_container.document_content_security_policies =
            response.document_content_security_policies;
        self.policy_container.response_content_security_policies =
            response.response_content_security_policies;
        self.policy_container
            .response_content_security_report_only_policies =
            response.response_content_security_report_only_policies;
        self.policy_container.content_security_reporting_endpoints =
            response.content_security_reporting_endpoints;
        self.policy_container.sandbox = response.sandbox;
        self.policy_container.permissions_policy = response.permissions_policy;
        self
    }
}

impl LightweightPopupStorageScope {
    fn new(origin: String, area_key: String, storage_key: MoliStorageKey) -> Self {
        Self {
            origin,
            area_key,
            storage_key,
        }
    }

    fn from_web_storage_scope(scope: super::child_frames::WebStorageScope) -> Self {
        let (origin, area_key, storage_key) = scope.into_parts();
        Self {
            origin,
            area_key,
            storage_key,
        }
    }

    pub(super) fn origin(&self) -> &str {
        &self.origin
    }

    pub(super) fn area_key(&self) -> &str {
        &self.area_key
    }

    pub(super) fn storage_key(&self) -> &MoliStorageKey {
        &self.storage_key
    }
}

impl PageScriptHost {
    pub(in crate::native_bridge::context_host) fn lightweight_popup_record(
        &self,
        popup_id: u64,
    ) -> Option<&LightweightPopupBrowsingContextRecord> {
        self.lightweight_popup_browsing_contexts.get(&popup_id)
    }

    fn lightweight_popup_record_mut(
        &mut self,
        popup_id: u64,
    ) -> Option<&mut LightweightPopupBrowsingContextRecord> {
        self.lightweight_popup_browsing_contexts.get_mut(&popup_id)
    }

    fn lightweight_popup_document_record(
        &self,
        popup_id: u64,
    ) -> Option<&LightweightPopupDocumentRecord> {
        match &self.lightweight_popup_record(popup_id)?.lifecycle {
            LightweightPopupLifecycle::Open(open) => Some(&open.document),
            LightweightPopupLifecycle::Closed { .. } => None,
        }
    }

    pub(super) fn lightweight_popup_document_started_at(
        &self,
        popup_id: u64,
    ) -> Option<std::time::Instant> {
        Some(self.lightweight_popup_document_record(popup_id)?.started_at)
    }

    fn lightweight_popup_document_record_mut(
        &mut self,
        popup_id: u64,
    ) -> Option<&mut LightweightPopupDocumentRecord> {
        match &mut self.lightweight_popup_record_mut(popup_id)?.lifecycle {
            LightweightPopupLifecycle::Open(open) => Some(&mut open.document),
            LightweightPopupLifecycle::Closed { .. } => None,
        }
    }

    fn lightweight_popup_has_document_projection(&self, popup_id: u64) -> bool {
        self.lightweight_popup_document_record(popup_id)
            .is_some_and(|document| document.wrapper.is_some())
    }

    fn lightweight_popup_document_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.lightweight_popup_document_record(popup_id)?
            .wrapper
            .as_ref()
            .map(|document| v8::Local::new(scope, document))
    }

    fn set_lightweight_popup_document_wrapper(
        &mut self,
        popup_id: u64,
        wrapper: v8::Global<v8::Object>,
    ) -> bool {
        let Some(document) = self.lightweight_popup_document_record_mut(popup_id) else {
            return false;
        };
        document.wrapper = Some(wrapper);
        true
    }

    fn clear_lightweight_popup_document_projection(&mut self, popup_id: u64) {
        self.forget_lightweight_popup_document_handle(popup_id);
        if let Some(document) = self.lightweight_popup_document_record_mut(popup_id) {
            document.wrapper = None;
        }
    }

    fn lightweight_popup_navigation_id(
        &self,
        popup_id: u64,
    ) -> Option<LightweightPopupNavigationId> {
        self.lightweight_popup_record(popup_id)
            .map(|record| record.navigation_id)
    }

    fn take_lightweight_popup_close_transition(
        &mut self,
        popup_id: u64,
    ) -> Option<LightweightPopupCloseTransition> {
        let record = self.lightweight_popup_record_mut(popup_id)?;
        if !record.auxiliary_window.is_closing() {
            return None;
        }
        let LightweightPopupLifecycle::Open(open) = &record.lifecycle else {
            return None;
        };
        record.closed_origin = Some(super::WindowSecurityOrigin::for_popup(
            open.document.access_origin.clone(),
        ));
        let transition = LightweightPopupCloseTransition {
            retired_owner: open.document.owner,
            retired_local_window_id: open.document.local_window_id,
            retired_document_handle: open.document.handle,
        };
        record.lifecycle = LightweightPopupLifecycle::Closed {
            cross_origin_isolated: open.document.state.policy_container.cross_origin_isolated,
        };
        record.navigation_id = LightweightPopupNavigationId::new(
            record
                .navigation_id
                .as_u64()
                .checked_add(1)
                .expect("lightweight popup navigation id space exhausted"),
        );
        record.opener = None;
        record.opener_window = None;
        self.clear_focused_window(
            super::PendingWindowMessageEndpoint::LightweightPopup(popup_id),
            None,
        );
        Some(transition)
    }

    /// Definitely close a lightweight top-level browsing context after its
    /// queued DOM-manipulation close task reaches the head of the source.
    pub(crate) fn definitely_close_lightweight_popup_browsing_context<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
    ) -> bool {
        let Some(transition) = self.take_lightweight_popup_close_transition(popup_id) else {
            return false;
        };
        let window_handle = self
            .lightweight_popup_record(popup_id)
            .expect("closed popup record retained")
            .auxiliary_window
            .clone();
        self.request_auxiliary_window_close(window_handle);
        self.popup_nested_histories
            .remove(&OwnerDispatchScope::LightweightPopup(popup_id));
        self.history_update_limits
            .remove(OwnerDispatchScope::LightweightPopup(popup_id));
        let window = self.lightweight_popup_window(scope, popup_id);
        self.unregister_service_worker_popup_client(popup_id);
        self.cancel_lightweight_popup_document_loads(popup_id);
        self.cancel_lightweight_popup_classic_script_loads(popup_id);
        if let Some(window) = window
            && let Some(context) = window.get_creation_context(scope)
        {
            let scope = &mut v8::ContextScope::new(scope, context);
            clear_lightweight_popup_window_document_event_state(scope, window);
            with_lightweight_popup_scope(scope, popup_id, |scope| {
                for property in ["__moliWindowParent", "__moliWindowTop", "parent"] {
                    set_object_slot(scope, window, property, v8::null(scope).into());
                }
            });
        }
        if let Some(document_handle) = transition.retired_document_handle {
            self.retire_lightweight_popup_document_handle(popup_id, document_handle);
            self.clear_custom_element_registry_associations_for_document(document_handle);
        }
        self.retire_lightweight_popup_document_owner(scope, transition.retired_owner);
        self.retire_lightweight_popup_local_window(
            scope,
            popup_id,
            transition.retired_local_window_id,
        );
        true
    }

    pub(crate) fn set_lightweight_popup_same_document_url(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
        url: Url,
    ) -> bool {
        let document_handle = {
            let Some(record) = self.lightweight_popup_record_mut(popup_id) else {
                return false;
            };
            let LightweightPopupLifecycle::Open(open) = &mut record.lifecycle else {
                return false;
            };
            record.location_url = url.clone();
            open.document.url = url.clone();
            open.document.handle
        };
        if let Some(document_handle) = document_handle {
            let _ = self.set_dom_document_url_for_handle(document_handle, url.clone());
        }
        let base_url = document_handle
            .map(|document| self.document_base_url_for_handle(document))
            .or_else(|| self.lightweight_popup_base_url(scope, popup_id))
            .unwrap_or_else(|| url.clone());
        if let Some(record) = self.lightweight_popup_document_record_mut(popup_id) {
            record.state.base_url = base_url.clone();
        }
        if let Some(owner) = self.current_lightweight_popup_document_owner(popup_id)
            && let Some(loader) = self.document_resource_loader_for_window_owner(
                super::WindowDocumentOwner::LightweightPopup(owner),
            )
        {
            loader.update_document_urls(url.clone(), base_url.clone());
        }
        if let Some(document) = self.lightweight_popup_document_wrapper(scope, popup_id) {
            // Keep the Document's exposed URL slots in sync before history
            // events run, without reinstalling its author-visible methods.
            if let Some(href) = v8_string(scope, url.as_str()) {
                set_object_slot(scope, document, "URL", href.into());
                set_object_slot(scope, document, "documentURI", href.into());
            }
        }
        true
    }

    fn set_lightweight_popup_window_name(&mut self, popup_id: u64, next: &str) {
        let Some(record) = self
            .lightweight_popup_record(popup_id)
            .filter(|record| record.is_open())
        else {
            return;
        };
        record.name.set(next.to_owned());
    }

    fn auxiliary_document_response_channel(
        &self,
        href: &str,
    ) -> (
        Option<crate::runtime::RendererAuxiliaryDocumentResponse>,
        Option<crate::runtime::AuxiliaryDocumentResponseReceiver>,
    ) {
        if self.browser_context_runtime().auxiliary_navigation_owner()
            == Some(crate::runtime::AuxiliaryNavigationOwner::Browser)
            && Url::parse(href).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
        {
            let (producer, receiver) = crate::runtime::RendererAuxiliaryDocumentResponse::channel();
            (Some(producer), Some(receiver))
        } else {
            (None, None)
        }
    }

    pub(crate) fn named_lightweight_popup_id(&self, target_name: &str) -> Option<u64> {
        let name = trackable_lightweight_popup_window_name(target_name)?;
        self.lightweight_popup_browsing_contexts
            .iter()
            .find_map(|(id, record)| {
                (record.is_open() && record.name_lookup_allowed && record.name.get() == name)
                    .then_some(*id)
            })
    }

    pub(crate) fn window_viewport_surface(
        &self,
        window: OwnerDispatchScope,
    ) -> Option<moli_page_types::ViewportSurface> {
        if let OwnerDispatchScope::LightweightPopup(id) = window
            && let Some(surface) = self
                .lightweight_popup_record(id)
                .and_then(|record| record.auxiliary_window.initial_viewport())
        {
            return Some(surface);
        }
        self.viewport_surface()
    }

    pub(crate) fn update_popup_viewport(
        &mut self,
        owner: OwnerDispatchScope,
        update: impl FnOnce(moli_page_types::ViewportSurface) -> moli_page_types::ViewportSurface,
    ) {
        // Only script-created popup windows have an independently movable
        // surface. A frame or a tab must not resize its enclosing browser.
        let window = match owner {
            OwnerDispatchScope::Top => self.auxiliary_window(),
            OwnerDispatchScope::Child(_) => None,
            OwnerDispatchScope::LightweightPopup(id) => self
                .lightweight_popup_record(id)
                .filter(|record| record.is_open())
                .map(|record| record.auxiliary_window.clone()),
        };
        let Some(window) = window.filter(|window| window.is_open() && window.is_popup()) else {
            return;
        };
        let previous = self.window_viewport_surface(owner).unwrap_or_default();
        let current = update(previous);
        if previous == current {
            return;
        }
        window.stage_viewport(current);
        if owner == OwnerDispatchScope::Top {
            self.set_viewport_surface(Some(current));
        } else if let Some(target) = self.sample_window_resize(owner, previous, current) {
            self.sample_media_queries(Some(target));
        }
    }

    pub(crate) fn open_lightweight_popup_window<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        opener: Option<v8::Local<'s, v8::Object>>,
        opener_child_handle: Option<DomHandle>,
        source_scope: Option<OwnerDispatchScope>,
        target_name: &str,
        href: Option<&str>,
        creator_base_url: Url,
        creator_policy_container: DocumentPolicyContainer,
        update_existing_opener: bool,
        initial_viewport: Option<moli_page_types::ViewportSurface>,
    ) -> Option<OpenedLightweightPopup<'s>> {
        let creator_scope =
            source_scope.unwrap_or_else(|| self.entered_owner_dispatch_scope(scope));
        if let Some(popup_id) = self.named_lightweight_popup_id(target_name)
            && let Some(opened) = self.reuse_lightweight_popup_window(
                scope,
                popup_id,
                opener,
                opener_child_handle,
                creator_scope,
                href,
                creator_base_url.clone(),
                creator_policy_container.clone(),
                update_existing_opener,
            )
        {
            return Some(opened);
        }
        let href = href.unwrap_or("about:blank");
        let (document_response, receiver) = self.auxiliary_document_response_channel(href);
        let creator_is_secure_context = self.popup_creator_is_secure_context(scope, creator_scope);
        let (window, popup_id) = self.create_lightweight_popup_window(
            scope,
            opener,
            opener_child_handle,
            target_name,
            href,
            source_scope.and_then(|scope| self.popup_sandbox_policy_for_source(scope)),
            creator_base_url,
            creator_policy_container,
            creator_is_secure_context,
            receiver,
            initial_viewport,
        )?;
        Some(OpenedLightweightPopup {
            window,
            popup_id,
            created_new_browsing_context: true,
            document_response,
        })
    }

    pub(in crate::native_bridge::context_host) fn popup_sandbox_policy_for_source(
        &self,
        source_scope: OwnerDispatchScope,
    ) -> Option<DocumentSandboxPolicy> {
        let policy = match source_scope {
            OwnerDispatchScope::Top => self.document_policy_container().sandbox,
            OwnerDispatchScope::Child(handle) => self
                .child_browsing_contexts
                .get(&handle)?
                .document_sandbox_policy(),
            OwnerDispatchScope::LightweightPopup(popup_id) => {
                self.lightweight_popup_policy_container(popup_id)?.sandbox
            }
        };
        (policy.sandboxes_document_domain && !policy.allows_popups_to_escape).then_some(policy)
    }

    fn popup_creator_is_secure_context(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        creator: OwnerDispatchScope,
    ) -> bool {
        if let OwnerDispatchScope::LightweightPopup(id) = creator {
            return self
                .lightweight_popup_document_record(id)
                .is_some_and(|document| document.state.secure_context_available);
        }
        let Some(owner) = self.current_window_execution_context_owner(creator) else {
            return false;
        };
        let Some((_, context)) = self.window_execution_context(scope, owner, creator) else {
            return false;
        };
        let window = context.global(scope);
        crate::context_bootstrap::window_realm_secure_context_available(scope, window)
    }

    pub(crate) fn reuse_lightweight_popup_window<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        opener: Option<v8::Local<'s, v8::Object>>,
        opener_child_handle: Option<DomHandle>,
        creator_scope: OwnerDispatchScope,
        href: Option<&str>,
        creator_base_url: Url,
        creator_policy_container: DocumentPolicyContainer,
        update_existing_opener: bool,
    ) -> Option<OpenedLightweightPopup<'s>> {
        if !self.lightweight_popup_is_open(popup_id) {
            return None;
        }
        let creator_is_secure_context = self.popup_creator_is_secure_context(scope, creator_scope);
        let window = self.lightweight_popup_window(scope, popup_id)?;
        if update_existing_opener && let Some(opener) = opener {
            set_private_value(scope, window, LIGHTWEIGHT_POPUP_OPENER_SLOT, opener.into());
            let endpoint =
                lightweight_popup_initiator_endpoint(scope, Some(opener), opener_child_handle);
            if let Some(record) = self.lightweight_popup_record_mut(popup_id) {
                record.opener = endpoint;
                record.opener_window = Some(v8::Global::new(scope, opener));
            }
        }
        let Some(href) = href else {
            return Some(OpenedLightweightPopup {
                window,
                popup_id,
                created_new_browsing_context: false,
                document_response: None,
            });
        };
        let (document_response, receiver) = self.auxiliary_document_response_channel(href);
        let window = self.reopen_lightweight_popup_window(
            scope,
            popup_id,
            opener,
            opener_child_handle,
            href,
            creator_base_url.clone(),
            creator_policy_container.clone(),
            creator_is_secure_context,
            receiver,
        )?;
        Some(OpenedLightweightPopup {
            window,
            popup_id,
            created_new_browsing_context: false,
            document_response,
        })
    }

    pub(crate) fn create_lightweight_popup_window<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        opener: Option<v8::Local<'s, v8::Object>>,
        opener_child_handle: Option<DomHandle>,
        target_name: &str,
        href: &str,
        opener_sandbox_policy: Option<DocumentSandboxPolicy>,
        creator_base_url: Url,
        creator_policy_container: DocumentPolicyContainer,
        creator_is_secure_context: bool,
        response: Option<crate::runtime::AuxiliaryDocumentResponseReceiver>,
        initial_viewport: Option<moli_page_types::ViewportSurface>,
    ) -> Option<(v8::Local<'s, v8::Object>, u64)> {
        let parsed_url = Url::parse(href).ok()?;
        // A pending navigation starts with an about:blank Document that
        // inherits the creator's origin. Explicit about:blank URLs complete
        // synchronously, including their query and fragment.
        let initial_url = if moli_url::is_about_blank(&parsed_url) {
            parsed_url.clone()
        } else {
            about_blank_url()
        };
        let initial_base_url = lightweight_popup_initial_base_url(&initial_url, creator_base_url);
        let initial_referrer = creator_policy_container.document_referrer.clone();
        let mut initial_policy_container = creator_policy_container;
        // Local popup documents inherit the creator's CSP. iframe sandboxing
        // flags reach the popup only when it does not escape the sandbox.
        initial_policy_container.sandbox =
            DocumentSandboxPolicy::from_response_content_security_policies(
                &initial_policy_container.document_content_security_policies,
            );
        inherit_lightweight_popup_opener_sandbox(
            &mut initial_policy_container.sandbox,
            opener_sandbox_policy,
        );
        let initial_forces_opaque_origin = initial_policy_container.sandbox.forces_opaque_origin;
        let opener_endpoint =
            lightweight_popup_initiator_endpoint(scope, opener, opener_child_handle);
        let creator_resource_authority = self
            .document_resource_loader_for_dispatch_scope(self.entered_owner_dispatch_scope(scope))
            .expect("new popup Document requires its creator's exact resource authority")
            .clone();
        let storage_scope = self.lightweight_popup_storage_scope_for_initiated_navigation(
            scope,
            opener,
            opener_child_handle,
            &initial_url,
            initial_forces_opaque_origin,
        );
        // Named reuse was resolved before creating this Window: browser-owned
        // Pages use named_related_window; standalone popups use the local map.
        let browsing_context_name = if let Some(opener) = opener_endpoint {
            crate::runtime::RendererBrowsingContextName::new_auxiliary(
                self.window_browsing_context_name(opener.dispatch_scope())?,
            )
        } else {
            crate::runtime::RendererBrowsingContextName::default()
        };
        browsing_context_name
            .set(trackable_lightweight_popup_window_name(target_name).unwrap_or_default());
        let auxiliary_window = self
            .browser_context_runtime
            .new_auxiliary_window_with_sandbox(initial_policy_container.sandbox, initial_viewport);
        let popup_id = auxiliary_window.id();
        let (window, facade_context) = self.bridge.bindings.instantiate_window_proxy_shell(scope);
        let initial_document_owner = self.allocate_lightweight_popup_document_owner(popup_id);
        let initial_local_window_id = self.allocate_lightweight_popup_local_window_id();
        let initial_execution_context_owner =
            super::WindowExecutionContextOwner::LightweightPopup {
                popup_id,
                local_window_id: initial_local_window_id,
            };
        let initial_origin = if initial_forces_opaque_origin {
            super::window_security_tokens::WindowAccessOrigin::opaque(
                initial_execution_context_owner,
            )
        } else if moli_url::is_about_blank(&initial_url)
            && let Some(inherited) = opener_endpoint.and_then(|endpoint| {
                self.window_access_origin_for_dispatch_scope(endpoint.dispatch_scope())
            })
        {
            inherited
        } else if storage_scope.origin() == "null" {
            super::window_security_tokens::WindowAccessOrigin::opaque(
                initial_execution_context_owner,
            )
        } else {
            super::window_security_tokens::WindowAccessOrigin::from_serialized_origin(
                storage_scope.origin().to_owned(),
                None,
            )?
        };
        let secure_context = if moli_url::is_about_blank(&initial_url) {
            creator_is_secure_context
        } else {
            moli_url::is_potentially_trustworthy_url(&initial_url)
        };
        let initial_document_state = LightweightPopupDocumentState::new(
            initial_base_url.clone(),
            initial_policy_container,
            secure_context,
        );
        let initial_client_policy = crate::types::SubresourcePolicyContext::from_document_policy(
            &initial_document_state.policy_container,
        );
        let initial_resource_origin = initial_origin.serialized_origin();
        let initial_domain = if !initial_forces_opaque_origin
            && moli_url::is_about_blank(&initial_url)
        {
            opener_endpoint
                .and_then(|endpoint| self.window_document_domain_state(endpoint.dispatch_scope()))
        } else {
            None
        }
        .unwrap_or_default();
        let initial_agent_cluster = self.window_agent_cluster_for_policy(
            OwnerDispatchScope::LightweightPopup(popup_id),
            &initial_document_state.policy_container,
            initial_origin.serialized_origin(),
        );
        let session_storage_store = match opener {
            Some(opener) => self.cloned_lightweight_popup_session_storage_store(
                scope,
                opener,
                opener_child_handle,
                &storage_scope,
            ),
            None => self.session_storage_store.create_session_namespace(),
        };
        self.browser_context_runtime.track_web_storage(
            &session_storage_store,
            moli_web_storage::WebStorageAreaKind::Session,
        );
        self.lightweight_popup_browsing_contexts.insert(
            popup_id,
            LightweightPopupBrowsingContextRecord {
                auxiliary_window,
                name_lookup_allowed: opener.is_some(),
                name: browsing_context_name,
                window_proxy: v8::Global::new(scope, window),
                facade_context: Some(facade_context),
                opener: opener_endpoint,
                opener_window: opener.map(|opener| v8::Global::new(scope, opener)),
                location_url: initial_url.clone(),
                opener_sandbox_policy,
                lifecycle: LightweightPopupLifecycle::Open(Box::new(LightweightPopupOpenState {
                    document: LightweightPopupDocumentRecord {
                        timeline_origin: std::time::Instant::now(),
                        owner: initial_document_owner,
                        started_at: std::time::Instant::now(),
                        layout: RefCell::default(),
                        local_window_id: initial_local_window_id,
                        is_initial_empty_document: true,
                        has_committed_navigation: false,
                        url: initial_url.clone(),
                        access_origin: Rc::new(RefCell::new(
                            super::window_security_tokens::PopupWindowSecurityOrigin {
                                origin: initial_origin,
                                domain: initial_domain,
                                agent_cluster: initial_agent_cluster,
                            },
                        )),
                        secure_context,
                        state: initial_document_state.clone(),
                        storage_scope,
                        wrapper: None,
                        handle: None,
                        script_globals: HashMap::new(),
                        stream: None,
                        content_event_handlers: PopupWindowContentEventHandlers::default(),
                        incomplete_child_frame_loads: HashSet::new(),
                        dom_content_loaded: PopupDomContentLoadedState::NotRequired,
                        pending_load_event: None,
                        queued_load_event: None,
                        load_event_dispatched: false,
                        unload_events_dispatched: false,
                        completely_loaded: true,
                    },
                    session_storage_store,
                })),
                closed_origin: None,
                navigation_id: LightweightPopupNavigationId::new(1),
            },
        );
        self.register_committed_document_resource_loader(
            crate::network::context::DocumentFetchContext::new(
                super::WindowDocumentOwner::LightweightPopup(initial_document_owner),
                initial_url.clone(),
                initial_base_url.clone(),
                initial_resource_origin,
            ),
            crate::network::context::DocumentResourceAuthoritySource::Inherited(
                creator_resource_authority,
            ),
            initial_client_policy,
        );
        let context = match self.ensure_popup_default_context(scope, popup_id) {
            Ok(context) => context,
            Err(error) => {
                tracing::error!(%error, popup_id, "failed to initialize popup realm");
                return None;
            }
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        self.refresh_lightweight_popup_navigator(scope, popup_id, window);
        self.refresh_lightweight_popup_indexed_db_factory(scope, popup_id, window);
        if matches!(initial_url.scheme(), "http" | "https") {
            let _ = self.register_or_update_service_worker_popup_client(
                initial_document_owner,
                initial_url.clone(),
                None,
            );
        }
        if moli_url::is_about_blank(&initial_url)
            && let Some(document) =
                crate::dom_parser::parse_browsing_context_document_projection_from_source(
                    scope,
                    initial_url.clone(),
                    "<html><head></head><body></body></html>",
                    Some("text/html"),
                    None,
                    crate::parser::HtmlParser::with_scripting_enabled(
                        self.lightweight_popup_scripting_enabled(popup_id),
                    ),
                    &initial_document_state
                        .policy_container
                        .inherited_meta_content_security_policies,
                )
        {
            if let Some(document_handle) =
                self.remember_lightweight_popup_document_handle(scope, popup_id, document)
            {
                let _ = crate::context_bootstrap::install_css_runtime_state_for_document(
                    scope,
                    window,
                    Some(document_handle),
                );
                install_lightweight_popup_get_computed_style(scope, window);
            }
            sync_lightweight_popup_document_window_slots(
                scope,
                document,
                window,
                &initial_referrer,
            );
            let _ = self
                .set_lightweight_popup_document_wrapper(popup_id, v8::Global::new(scope, document));
        }
        let navigation_id = self
            .lightweight_popup_navigation_id(popup_id)
            .expect("newly inserted popup record must have a navigation id");
        let mut navigation_task =
            LightweightPopupNavigationTaskToken::from_parts(initial_document_owner, navigation_id);
        let queue_synthetic_load = if parsed_url.scheme() == "javascript" {
            let source = crate::javascript_url::decoded_source(&parsed_url);
            self.queue_lightweight_popup_javascript_url_task(scope, navigation_task, source);
            true
        } else if moli_url::is_about_blank(&parsed_url) {
            false
        } else {
            navigation_task = self.start_lightweight_popup_navigation_attempt(
                popup_id,
                parsed_url.clone(),
                LightweightPopupNavigationDocumentTarget::NewDocument,
            )?;
            let request =
                self.popup_file_navigation_request(scope, Request::get_with_url(parsed_url));
            self.start_lightweight_popup_document_load(
                navigation_task,
                request,
                about_blank_url(),
                initial_document_state,
                response,
                PendingLightweightPopupHistory::Initial,
            )
            .is_none()
        };
        if queue_synthetic_load {
            self.queue_lightweight_popup_load_event(navigation_task);
        }
        super::child_frame_runtime::mark_popup_window_access_check_initialized(scope, window);
        Some((window, popup_id))
    }

    fn reopen_lightweight_popup_window<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        opener: Option<v8::Local<'s, v8::Object>>,
        opener_child_handle: Option<DomHandle>,
        href: &str,
        creator_base_url: Url,
        creator_policy_container: DocumentPolicyContainer,
        creator_is_secure_context: bool,
        response: Option<crate::runtime::AuxiliaryDocumentResponseReceiver>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let parsed_url = Url::parse(href).ok()?;
        let initial_base_url = lightweight_popup_initial_base_url(&parsed_url, creator_base_url);
        let window = self.lightweight_popup_window(scope, popup_id)?;
        if navigation_unload_event_active(scope, window) {
            return Some(window);
        }
        let mut navigation_state = LightweightPopupDocumentState::new(
            initial_base_url,
            creator_policy_container,
            creator_is_secure_context,
        );
        navigation_state.policy_container.sandbox =
            DocumentSandboxPolicy::from_response_content_security_policies(
                &navigation_state
                    .policy_container
                    .document_content_security_policies,
            );
        let opener_sandbox_policy = self
            .lightweight_popup_record(popup_id)
            .and_then(|record| record.opener_sandbox_policy);
        inherit_lightweight_popup_opener_sandbox(
            &mut navigation_state.policy_container.sandbox,
            opener_sandbox_policy,
        );
        let navigation_forces_opaque_origin = navigation_state
            .policy_container
            .sandbox
            .forces_opaque_origin;
        let initiator_endpoint =
            lightweight_popup_initiator_endpoint(scope, opener, opener_child_handle);
        let previous_url =
            lightweight_popup_location_href(scope, window).unwrap_or_else(about_blank_url);
        let target_url = parsed_url;
        let document_target = if target_url.scheme() == "javascript" {
            LightweightPopupNavigationDocumentTarget::CurrentDocument
        } else {
            LightweightPopupNavigationDocumentTarget::NewDocument
        };
        let navigation_task = self.start_lightweight_popup_navigation_attempt(
            popup_id,
            target_url.clone(),
            document_target,
        )?;
        if target_url.scheme() == "javascript" {
            let source = crate::javascript_url::decoded_source(&target_url);
            self.queue_lightweight_popup_javascript_url_task(scope, navigation_task, source);
            return Some(window);
        }
        if !self.check_lightweight_popup_navigation_beforeunload(scope, navigation_task) {
            return Some(window);
        }
        let document_owner = navigation_task.document_owner();
        let history = history_entry_seed_for_location_kind(
            scope,
            window,
            &target_url,
            crate::context_bootstrap::LocationNavigationKind::Assign,
        )
        .map(PendingLightweightPopupHistory::Navigation)
        .unwrap_or(PendingLightweightPopupHistory::Initial);
        let queue_synthetic_load = if moli_url::is_about_blank(&target_url) {
            let storage_scope = self.lightweight_popup_storage_scope_for_initiated_navigation(
                scope,
                opener,
                opener_child_handle,
                &target_url,
                navigation_forces_opaque_origin,
            );
            let page_swap =
                history.page_swap_navigation(&target_url, Some(storage_scope.origin().to_owned()));
            let navigation_start = std::time::Instant::now();
            self.dispatch_lightweight_popup_document_unload(scope, popup_id, Some(&page_swap));
            if !self.lightweight_popup_navigation_attempt_is_current(navigation_task) {
                return Some(window);
            }
            navigation_state.reset_for_empty_document(target_url.clone());
            if !self.commit_lightweight_popup_document(
                scope,
                window,
                LightweightPopupDocumentCommit {
                    navigation_start,
                    owner: document_owner,
                    location_url: target_url.clone(),
                    origin: if navigation_forces_opaque_origin {
                        LightweightPopupDocumentCommitOrigin::FromNavigationResponse(
                            "null".to_owned(),
                        )
                    } else if let Some(inherited) = initiator_endpoint.and_then(|endpoint| {
                        self.window_access_origin_for_dispatch_scope(endpoint.dispatch_scope())
                    }) {
                        LightweightPopupDocumentCommitOrigin::InheritExact(inherited)
                    } else {
                        LightweightPopupDocumentCommitOrigin::FromNavigationResponse(
                            storage_scope.origin().to_owned(),
                        )
                    },
                    state: navigation_state,
                    storage_scope,
                    navigation_loader: None,
                },
            ) {
                return None;
            }
            if !self.lightweight_popup_committed_navigation_task_is_current(navigation_task) {
                return Some(window);
            }
            self.unregister_service_worker_popup_client(popup_id);
            history.install(scope, window, &target_url);
            self.install_lightweight_popup_empty_document(scope, popup_id, window, target_url);
            true
        } else {
            let request =
                self.popup_file_navigation_request(scope, Request::get_with_url(target_url));
            self.start_lightweight_popup_document_load(
                navigation_task,
                request,
                previous_url,
                navigation_state,
                response,
                history,
            )
            .is_none()
        };
        if queue_synthetic_load {
            if !self.lightweight_popup_committed_navigation_task_is_current(navigation_task) {
                return Some(window);
            }
            self.queue_lightweight_popup_load_event(navigation_task);
        }
        Some(window)
    }

    pub(crate) fn lightweight_popup_window<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.lightweight_popup_browsing_contexts
            .get(&popup_id)
            .map(|record| v8::Local::new(scope, &record.window_proxy))
    }

    pub(in crate::native_bridge::context_host) fn lightweight_popup_opener_endpoint(
        &self,
        popup_id: u64,
    ) -> Option<super::PendingWindowMessageEndpoint> {
        self.lightweight_popup_browsing_contexts
            .get(&popup_id)
            .and_then(|record| record.opener)
    }

    pub(crate) fn lightweight_popup_opener_window<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let (endpoint, opener) = {
            let record = self.lightweight_popup_browsing_contexts.get(&popup_id)?;
            if !record.is_live() {
                return None;
            }
            let endpoint = record.opener?;
            let opener = v8::Local::new(scope, record.opener_window.as_ref()?);
            (endpoint, opener)
        };
        self.window_opener_endpoint_is_live(scope, endpoint, opener)
            .then_some(opener)
    }

    pub(crate) fn clear_lightweight_popup_opener(&mut self, popup_id: u64) {
        let Some(record) = self.lightweight_popup_browsing_contexts.get_mut(&popup_id) else {
            return;
        };
        record.opener = None;
        record.opener_window = None;
    }

    pub(crate) fn set_lightweight_popup_opener(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
        endpoint: super::PendingWindowMessageEndpoint,
        opener: v8::Local<'_, v8::Object>,
    ) {
        if let Some(record) = self.lightweight_popup_browsing_contexts.get_mut(&popup_id)
            && record.is_open()
        {
            record.opener = Some(endpoint);
            record.opener_window = Some(v8::Global::new(scope, opener));
        }
    }

    pub(crate) fn lightweight_popup_origin(&self, popup_id: u64) -> Option<String> {
        self.lightweight_popup_access_origin(popup_id)
            .map(|origin| origin.serialized_origin())
    }

    pub(in crate::native_bridge::context_host) fn lightweight_popup_access_origin(
        &self,
        popup_id: u64,
    ) -> Option<super::window_security_tokens::WindowAccessOrigin> {
        self.lightweight_popup_document_record(popup_id)
            .map(|document| document.access_origin.borrow().current_origin())
    }

    pub(crate) fn lightweight_popup_security_origin(
        &self,
        popup_id: u64,
    ) -> Option<super::window_security_tokens::WindowSecurityOrigin> {
        self.lightweight_popup_document_record(popup_id)
            .map(|document| {
                super::window_security_tokens::WindowSecurityOrigin::for_popup(
                    document.access_origin.clone(),
                )
            })
            .or_else(|| {
                self.lightweight_popup_record(popup_id)?
                    .closed_origin
                    .clone()
            })
    }

    pub(crate) fn lightweight_popup_bound_web_storage_scope(
        &self,
        popup_id: u64,
    ) -> Option<super::child_frames::WebStorageScope> {
        self.lightweight_popup_document_record(popup_id)
            .map(|document| {
                let scope = &document.storage_scope;
                super::child_frames::WebStorageScope::from_parts(
                    scope.origin().to_owned(),
                    scope.area_key().to_owned(),
                    scope.storage_key().clone(),
                )
            })
    }

    fn lightweight_popup_location_url(&self, popup_id: u64) -> Option<Url> {
        self.lightweight_popup_browsing_contexts
            .get(&popup_id)
            .map(|record| record.location_url.clone())
    }

    pub(in crate::native_bridge::context_host) fn lightweight_popup_secure_context(
        &self,
        popup_id: u64,
    ) -> Option<bool> {
        self.lightweight_popup_document_record(popup_id)
            .map(|document| document.secure_context)
    }

    pub(crate) fn lightweight_popup_document_url(&self, popup_id: u64) -> Option<Url> {
        self.lightweight_popup_document_record(popup_id)
            .map(|document| document.url.clone())
    }

    pub(crate) fn lightweight_popup_current_document_is_initial_empty(
        &self,
        popup_id: u64,
    ) -> bool {
        self.lightweight_popup_document_record(popup_id)
            .is_some_and(|document| document.is_initial_empty_document)
    }

    pub(crate) fn lightweight_popup_has_committed_navigation(&self, popup_id: u64) -> bool {
        self.lightweight_popup_document_record(popup_id)
            .is_some_and(|document| document.has_committed_navigation)
    }

    pub(in crate::native_bridge::context_host) fn lightweight_popup_document_is_completely_loaded(
        &self,
        popup_id: u64,
    ) -> Option<bool> {
        self.lightweight_popup_document_record(popup_id)
            .map(|document| document.completely_loaded)
    }

    pub(crate) fn lightweight_popup_session_storage_store(
        &self,
        popup_id: u64,
    ) -> Option<SharedWebStorageStore> {
        match &self.lightweight_popup_record(popup_id)?.lifecycle {
            LightweightPopupLifecycle::Open(open) => Some(open.session_storage_store.clone()),
            LightweightPopupLifecycle::Closed { .. } => None,
        }
    }

    pub(crate) fn lightweight_popup_initial_empty_document_storage_key(
        &self,
        popup_id: u64,
    ) -> Option<MoliStorageKey> {
        let document = self.lightweight_popup_document_record(popup_id)?;
        moli_url::is_about_blank(&document.url)
            .then(|| document.storage_scope.storage_key().clone())
    }

    fn cloned_lightweight_popup_session_storage_store<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        opener: v8::Local<'s, v8::Object>,
        opener_child_handle: Option<DomHandle>,
        target_scope: &LightweightPopupStorageScope,
    ) -> SharedWebStorageStore {
        let opener_popup_id = lightweight_popup_id_from_window(scope, opener);
        let source_store = if let Some(popup_id) = opener_popup_id {
            let Some(store) = self.lightweight_popup_session_storage_store(popup_id) else {
                return self.session_storage_store.create_session_namespace();
            };
            store
        } else {
            self.session_storage_store.clone()
        };
        let source_scope =
            self.lightweight_popup_opener_storage_scope(scope, Some(opener), opener_child_handle);
        let alias = source_scope.as_ref().and_then(|source| {
            (source.origin() == target_scope.origin())
                .then(|| (source.area_key(), target_scope.area_key()))
        });
        source_store.snapshot_session_namespace(alias)
    }

    fn lightweight_popup_storage_scope_for_initiated_navigation<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        opener: Option<v8::Local<'s, v8::Object>>,
        opener_child_handle: Option<DomHandle>,
        target_url: &Url,
        sandbox_forces_opaque_origin: bool,
    ) -> LightweightPopupStorageScope {
        if sandbox_forces_opaque_origin {
            return self.lightweight_popup_opaque_storage_scope(target_url);
        }
        if moli_url::is_about_blank(target_url)
            && let Some(opener_scope) =
                self.lightweight_popup_opener_storage_scope(scope, opener, opener_child_handle)
        {
            if opener_scope.origin() == "null" {
                return opener_scope;
            }
            if opener_child_handle.is_none() {
                return opener_scope;
            }
            let storage_key = popup_first_party_storage_key(&opener_scope);
            let area_key = web_storage_area_key_for_storage_key(&storage_key);
            return LightweightPopupStorageScope::new(
                opener_scope.origin().to_owned(),
                area_key,
                storage_key,
            );
        }
        LightweightPopupStorageScope::from_web_storage_scope(
            self.web_storage_scope_for_url_as_first_party(target_url),
        )
    }

    fn lightweight_popup_response_storage_scope(
        &mut self,
        final_url: &Url,
        response_content_security_policies: &[ContentSecurityPolicy],
        sandbox_forces_opaque_origin: bool,
    ) -> LightweightPopupStorageScope {
        if sandbox_forces_opaque_origin
            || content_security_policy_forces_opaque_origin(response_content_security_policies)
        {
            return self.lightweight_popup_opaque_storage_scope(final_url);
        }
        LightweightPopupStorageScope::from_web_storage_scope(
            self.web_storage_scope_for_url_as_first_party(final_url),
        )
    }

    fn lightweight_popup_opaque_storage_scope(
        &mut self,
        url: &Url,
    ) -> LightweightPopupStorageScope {
        let top_level_site = self.top_level_storage_site();
        let relation = StoragePartitionRelation::from_sites(&site_for_url(url), &top_level_site);
        let storage_key = MoliStorageKey::new(
            "null".to_owned(),
            top_level_site,
            Some(
                self.browser_context_runtime
                    .next_web_storage_opaque_context_nonce(),
            ),
            relation,
        );
        LightweightPopupStorageScope::new(
            "null".to_owned(),
            web_storage_area_key_for_storage_key(&storage_key),
            storage_key,
        )
    }

    fn lightweight_popup_opener_storage_scope<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        opener: Option<v8::Local<'s, v8::Object>>,
        opener_child_handle: Option<DomHandle>,
    ) -> Option<LightweightPopupStorageScope> {
        if let Some(opener) = opener
            && let Some(popup_id) = lightweight_popup_id_from_window(scope, opener)
        {
            return self
                .lightweight_popup_bound_web_storage_scope(popup_id)
                .map(LightweightPopupStorageScope::from_web_storage_scope);
        }
        if let Some(handle) = opener_child_handle {
            let top_origin = self.main_document_origin();
            return self
                .child_browsing_context_web_storage_scope(handle, &top_origin)
                .map(LightweightPopupStorageScope::from_web_storage_scope);
        }
        Some(LightweightPopupStorageScope::from_web_storage_scope(
            self.top_web_storage_scope(),
        ))
    }

    pub(crate) fn active_lightweight_popup_base_url(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<Url> {
        active_lightweight_popup_id(scope)
            .and_then(|popup_id| self.lightweight_popup_base_url(scope, popup_id))
    }

    pub(crate) fn lightweight_popup_request_base_url(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
    ) -> Option<Url> {
        self.lightweight_popup_base_url(scope, popup_id)
    }

    pub(crate) fn active_lightweight_popup_content_security_policies(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<&[ContentSecurityPolicy]> {
        let popup_id = active_lightweight_popup_id(scope)?;
        Some(
            self.lightweight_popup_document_record(popup_id)?
                .state
                .policy_container
                .document_content_security_policies
                .as_slice(),
        )
    }

    pub(crate) fn active_lightweight_popup_policy_container(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<&DocumentPolicyContainer> {
        let popup_id = active_lightweight_popup_id(scope)?;
        self.lightweight_popup_document_record(popup_id)
            .map(|document| &document.state.policy_container)
    }

    pub(crate) fn lightweight_popup_policy_container(
        &self,
        popup_id: u64,
    ) -> Option<&DocumentPolicyContainer> {
        self.lightweight_popup_document_record(popup_id)
            .map(|document| &document.state.policy_container)
    }

    pub(crate) fn active_lightweight_popup_referrer_policy(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<&str> {
        self.active_lightweight_popup_policy_container(scope)
            .and_then(|policy| policy.referrer_policy.as_deref())
    }

    pub(crate) fn lightweight_popup_cross_origin_embedder_policy(
        &self,
        popup_id: u64,
    ) -> crate::cross_origin_isolation::CrossOriginEmbedderPolicy {
        self.lightweight_popup_document_record(popup_id)
            .map(|document| document.state.policy_container.cross_origin_embedder_policy)
            .unwrap_or_default()
    }

    pub(crate) fn lightweight_popup_document_isolation_policy(
        &self,
        popup_id: u64,
    ) -> crate::cross_origin_isolation::DocumentIsolationPolicy {
        self.lightweight_popup_document_record(popup_id)
            .map(|document| document.state.policy_container.document_isolation_policy)
            .unwrap_or_default()
    }

    pub(crate) fn lightweight_popup_cross_origin_isolated(&self, popup_id: u64) -> bool {
        self.window_cross_origin_isolated(super::OwnerDispatchScope::LightweightPopup(popup_id))
    }

    pub(crate) fn lightweight_popup_window_cross_origin_isolated(&self, popup_id: u64) -> bool {
        self.lightweight_popup_record(popup_id)
            .is_some_and(|record| match &record.lifecycle {
                LightweightPopupLifecycle::Open(open) => {
                    open.document.state.policy_container.cross_origin_isolated
                }
                LightweightPopupLifecycle::Closed {
                    cross_origin_isolated,
                } => *cross_origin_isolated,
            })
    }

    pub(super) fn window_browsing_context_name(
        &self,
        dispatch: OwnerDispatchScope,
    ) -> Option<&crate::runtime::RendererBrowsingContextName> {
        let popup_id = match dispatch {
            OwnerDispatchScope::Top => None,
            OwnerDispatchScope::Child(handle) => self.child_window_top_level_popup_id(handle),
            OwnerDispatchScope::LightweightPopup(popup_id) => Some(popup_id),
        };
        match popup_id {
            Some(popup_id) => self
                .lightweight_popup_record(popup_id)
                .map(|record| &record.name),
            None => Some(self.browsing_context_name()),
        }
    }

    fn lightweight_popup_base_url(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
    ) -> Option<Url> {
        self.lightweight_popup_document_record(popup_id)
            .map(|document| {
                document
                    .handle
                    .map(|handle| self.document_base_url_for_handle(handle))
                    .unwrap_or_else(|| document.state.base_url.clone())
            })
            .or_else(|| {
                self.lightweight_popup_window(scope, popup_id)
                    .and_then(|window| lightweight_popup_location_href(scope, window))
            })
            .or_else(|| self.lightweight_popup_location_url(popup_id))
    }

    fn apply_lightweight_popup_location_navigation<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        window: v8::Local<'s, v8::Object>,
        target_url: &Url,
        kind: crate::context_bootstrap::LocationNavigationKind,
        destination: Option<&NavigationHistorySerializedEntry>,
    ) {
        let document_referrer = self
            .lightweight_popup_document_record(popup_id)
            .map(|document| document.state.policy_container.document_referrer.clone())
            .unwrap_or_default();
        sync_lightweight_popup_window_location(
            scope,
            window,
            target_url.as_str(),
            &document_referrer,
        );
        if let Some(destination) = destination {
            apply_local_window_location_navigation(scope, window, target_url, kind, destination);
        }
        sync_window_location_history_navigation_runtime_surface(scope, window);
    }

    pub(crate) fn has_pending_lightweight_popup_document_loads(&self) -> bool {
        !self.pending_lightweight_popup_document_loads.is_empty()
    }

    pub(crate) fn has_pending_lightweight_popup_resource_loads(&self) -> bool {
        self.has_pending_lightweight_popup_document_loads()
            || self.has_pending_popup_object_resource_selections()
            || !self
                .pending_lightweight_popup_classic_script_loads
                .is_empty()
    }

    pub(crate) fn lightweight_popup_has_pending_document_load(&self, popup_id: u64) -> bool {
        self.pending_lightweight_popup_document_loads
            .values()
            .any(|pending| pending.target.task().popup_id() == popup_id)
    }

    pub(crate) fn lightweight_popup_has_pending_history_traversal(&self, popup_id: u64) -> bool {
        self.pending_lightweight_popup_document_loads
            .values()
            .any(|pending| {
                pending.target.task().popup_id() == popup_id
                    && matches!(
                        pending.history,
                        PendingLightweightPopupHistory::Traversal(_)
                    )
            })
    }

    pub(crate) fn set_lightweight_popup_is_popup(&self, popup_id: u64, is_popup: bool) {
        if let Some(record) = self.lightweight_popup_record(popup_id) {
            record.auxiliary_window.set_is_popup(is_popup);
        }
    }

    pub(crate) fn lightweight_popup_bar_props_visible(&self, popup_id: u64) -> bool {
        self.lightweight_popup_record(popup_id)
            .is_some_and(|record| record.is_live() && !record.auxiliary_window.is_popup())
    }

    pub(crate) fn cancel_pending_lightweight_popup_navigation(&mut self, popup_id: u64) {
        if let Some(record) = self.lightweight_popup_record(popup_id) {
            record.auxiliary_window.cancel_pending_navigation();
        }
        if !self.lightweight_popup_has_pending_document_load(popup_id) {
            return;
        }
        self.cancel_lightweight_popup_document_loads(popup_id);
        if let Some(record) = self.lightweight_popup_record_mut(popup_id) {
            record.navigation_id = LightweightPopupNavigationId::new(
                record
                    .navigation_id
                    .as_u64()
                    .checked_add(1)
                    .expect("lightweight popup navigation id space exhausted"),
            );
            if let LightweightPopupLifecycle::Open(open) = &record.lifecycle {
                record.location_url = open.document.url.clone();
            }
        }
    }

    pub(crate) fn lightweight_popup_is_open(&self, popup_id: u64) -> bool {
        self.lightweight_popup_record(popup_id)
            .is_some_and(LightweightPopupBrowsingContextRecord::is_open)
    }

    pub(crate) fn lightweight_popup_is_closing(&self, popup_id: u64) -> bool {
        self.lightweight_popup_record(popup_id)
            .is_some_and(|record| record.is_live() && record.auxiliary_window.is_closing())
    }

    pub(crate) fn lightweight_popup_is_closed(&self, popup_id: u64) -> bool {
        self.lightweight_popup_record(popup_id)
            .is_none_or(|record| !record.is_live() || record.auxiliary_window.is_closed())
    }

    pub(crate) fn open_lightweight_popup_ids(&self) -> Vec<u64> {
        let mut popup_ids = self
            .lightweight_popup_browsing_contexts
            .iter()
            .filter_map(|(popup_id, record)| record.is_open().then_some(*popup_id))
            .collect::<Vec<_>>();
        popup_ids.sort_unstable();
        popup_ids
    }

    pub(crate) fn navigate_lightweight_popup_window_to_url(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
        target_url: Url,
        kind: crate::context_bootstrap::LocationNavigationKind,
    ) -> bool {
        if !self.lightweight_popup_is_open(popup_id)
            || self.lightweight_popup_window(scope, popup_id).is_none()
        {
            return false;
        }
        let Some(initiator) =
            self.navigation_initiator_for_owner(self.entered_owner_dispatch_scope(scope))
        else {
            return false;
        };
        let (document_response, response) =
            self.auxiliary_document_response_channel(target_url.as_str());
        if target_url.scheme() != "javascript" {
            let window = self
                .lightweight_popup_record(popup_id)
                .unwrap()
                .auxiliary_window
                .clone();
            let kind = match kind {
                crate::context_bootstrap::LocationNavigationKind::Assign => {
                    crate::runtime::RendererAuxiliaryNavigationKind::Assign
                }
                crate::context_bootstrap::LocationNavigationKind::Replace => {
                    crate::runtime::RendererAuxiliaryNavigationKind::Replace
                }
                crate::context_bootstrap::LocationNavigationKind::Reload => {
                    crate::runtime::RendererAuxiliaryNavigationKind::Reload
                }
            };
            // Freeze the addressed window before any same-document event can
            // run script and request a second navigation. Protocol applies the
            // requests in this order, independently of the current active tab.
            self.append_live_turn_items(vec![crate::runtime::RendererOutputItem::OwnerAction(
                crate::runtime::RendererOwnerAction::NavigateAuxiliaryWindow {
                    window,
                    url: target_url.as_str().to_owned(),
                    kind,
                    document_response,
                },
            )]);
        }
        self.navigate_lightweight_popup_window_with_response(
            scope,
            popup_id,
            initiator
                .authorize_file_navigation(Request::get_with_url(target_url))
                .with_request_origin(initiator.origin())
                .with_initiator_url(initiator.url())
                .with_subresource_request_metadata(initiator.request_metadata()),
            kind,
            response,
        )
    }

    pub(crate) fn navigate_lightweight_popup_window_with_request(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
        request: super::ChildBrowsingContextNavigationRequest,
        kind: crate::context_bootstrap::LocationNavigationKind,
    ) -> bool {
        let initiator = request.initiator;
        let Ok(request) = Request::new_bytes(
            &request.method,
            request.url.as_str(),
            request.body,
            request.request_headers,
        ) else {
            return false;
        };
        let request = initiator
            .authorize_file_navigation(request)
            .with_request_origin(initiator.origin())
            .with_initiator_url(initiator.url())
            .with_subresource_request_metadata(initiator.request_metadata());
        self.navigate_lightweight_popup_window_with_response(scope, popup_id, request, kind, None)
    }

    fn navigate_lightweight_popup_window_with_response(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
        request: Request,
        kind: crate::context_bootstrap::LocationNavigationKind,
        response: Option<crate::runtime::AuxiliaryDocumentResponseReceiver>,
    ) -> bool {
        let target_url = request.url.clone();
        if !self.lightweight_popup_is_open(popup_id) {
            return false;
        }
        let Some(window) = self.lightweight_popup_window(scope, popup_id) else {
            return false;
        };
        if navigation_unload_event_active(scope, window) {
            return true;
        }
        let kind = lightweight_popup_effective_navigation_kind(
            self.lightweight_popup_current_document_is_initial_empty(popup_id),
            kind,
        );
        let current_url = lightweight_popup_location_href(scope, window)
            .or_else(|| self.lightweight_popup_location_url(popup_id));
        let allows_fragment_navigation = request.method == "GET"
            && target_url.fragment().is_some()
            && !matches!(
                kind,
                crate::context_bootstrap::LocationNavigationKind::Reload
            );
        if allows_fragment_navigation
            && let Some(previous_url) =
                self.pending_lightweight_popup_same_document_previous_url(popup_id, &target_url)
        {
            let document_referrer = self
                .lightweight_popup_document_record(popup_id)
                .map(|document| document.state.policy_container.document_referrer.clone())
                .unwrap_or_default();
            if let Some(record) = self.lightweight_popup_record_mut(popup_id) {
                record.location_url = target_url.clone();
            }
            self.update_pending_lightweight_popup_previous_urls(popup_id, target_url.clone());
            sync_lightweight_popup_window_location(
                scope,
                window,
                target_url.as_str(),
                &document_referrer,
            );
            self.dispatch_lightweight_popup_same_document_navigation_events(
                scope,
                popup_id,
                window,
                previous_url.as_str(),
                target_url.as_str(),
            );
            return true;
        }

        let previous_url = current_url.clone().unwrap_or_else(about_blank_url);
        if target_url.scheme() == "javascript" {
            let owner = self.entered_owner_dispatch_scope(scope);
            let csp_source = crate::javascript_url::csp_source(&target_url);
            if !self.allows_inline_javascript_navigation_by_csp(scope, owner, &csp_source) {
                return true;
            }
            let Some(navigation_task) = self.start_lightweight_popup_navigation_attempt(
                popup_id,
                target_url.clone(),
                LightweightPopupNavigationDocumentTarget::CurrentDocument,
            ) else {
                return false;
            };
            let source = crate::javascript_url::decoded_source(&target_url);
            self.queue_lightweight_popup_javascript_url_task(scope, navigation_task, source);
            return true;
        }
        let Some((mut navigation_state, storage_scope)) =
            self.lightweight_popup_document_commit_seed(popup_id)
        else {
            return false;
        };
        let creator_scope = self.entered_owner_dispatch_scope(scope);
        let creator_is_secure_context = self.popup_creator_is_secure_context(scope, creator_scope);
        let Some(navigation_task) = self.start_lightweight_popup_navigation_attempt(
            popup_id,
            target_url.clone(),
            LightweightPopupNavigationDocumentTarget::NewDocument,
        ) else {
            return false;
        };
        if !self.check_lightweight_popup_navigation_beforeunload(scope, navigation_task) {
            return false;
        }
        let document_owner = navigation_task.document_owner();
        let history = history_entry_seed_for_location_kind(scope, window, &target_url, kind)
            .map(PendingLightweightPopupHistory::Navigation)
            .unwrap_or(PendingLightweightPopupHistory::Initial);
        if moli_url::is_about_blank(&target_url) {
            let inherited_origin = self.window_access_origin_for_dispatch_scope(creator_scope);
            let page_swap = history.page_swap_navigation(
                &target_url,
                inherited_origin
                    .as_ref()
                    .map(|origin| origin.serialized_origin()),
            );
            let navigation_start = std::time::Instant::now();
            self.dispatch_lightweight_popup_document_unload(scope, popup_id, Some(&page_swap));
            if !self.lightweight_popup_navigation_attempt_is_current(navigation_task) {
                return false;
            }
            navigation_state.reset_for_empty_document(target_url.clone());
            navigation_state.secure_context_available = creator_is_secure_context;
            if !self.commit_lightweight_popup_document(
                scope,
                window,
                LightweightPopupDocumentCommit {
                    navigation_start,
                    owner: document_owner,
                    location_url: target_url.clone(),
                    origin: inherited_origin.map_or(
                        LightweightPopupDocumentCommitOrigin::RetainCurrent,
                        LightweightPopupDocumentCommitOrigin::InheritExact,
                    ),
                    state: navigation_state,
                    storage_scope,
                    navigation_loader: None,
                },
            ) {
                return false;
            }
            if !self.lightweight_popup_committed_navigation_task_is_current(navigation_task) {
                return true;
            }
            self.unregister_service_worker_popup_client(popup_id);
            self.apply_lightweight_popup_location_navigation(
                scope,
                popup_id,
                window,
                &target_url,
                kind,
                history
                    .entry_seed()
                    .and_then(|seed| seed.activation.as_ref())
                    .map(|activation| &activation.entry),
            );
            self.install_lightweight_popup_empty_document(scope, popup_id, window, target_url);
            self.queue_lightweight_popup_load_event(navigation_task);
            return true;
        }

        if self
            .start_lightweight_popup_document_load(
                navigation_task,
                request,
                previous_url,
                navigation_state,
                response,
                history,
            )
            .is_none()
        {
            self.queue_lightweight_popup_load_event(navigation_task);
        }
        true
    }

    pub(crate) fn queue_lightweight_popup_cross_document_traversal(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
        target_url: &str,
        entry_seed: NavigationHistoryEntrySeed,
    ) -> bool {
        self.queue_lightweight_popup_entry_navigation(
            scope,
            popup_id,
            target_url,
            PendingLightweightPopupHistory::Traversal(entry_seed),
        )
    }

    pub(crate) fn queue_lightweight_popup_cross_document_navigation(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
        target_url: &str,
        entry_seed: NavigationHistoryEntrySeed,
    ) -> bool {
        self.queue_lightweight_popup_entry_navigation(
            scope,
            popup_id,
            target_url,
            PendingLightweightPopupHistory::Navigation(entry_seed),
        )
    }

    fn queue_lightweight_popup_entry_navigation(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
        target_url: &str,
        history: PendingLightweightPopupHistory,
    ) -> bool {
        if !self.lightweight_popup_is_open(popup_id) {
            return false;
        }
        let Some(window) = self.lightweight_popup_window(scope, popup_id) else {
            return false;
        };
        let Some(target_url) = Url::parse(target_url).ok() else {
            return false;
        };
        let previous_url = lightweight_popup_location_href(scope, window)
            .or_else(|| self.lightweight_popup_location_url(popup_id))
            .unwrap_or_else(about_blank_url);
        let Some((mut navigation_state, storage_scope)) =
            self.lightweight_popup_document_commit_seed(popup_id)
        else {
            return false;
        };
        let Some(navigation_task) = self.start_lightweight_popup_navigation_attempt(
            popup_id,
            target_url.clone(),
            LightweightPopupNavigationDocumentTarget::NewDocument,
        ) else {
            return false;
        };
        if !matches!(history, PendingLightweightPopupHistory::Traversal(_))
            && !self.check_lightweight_popup_navigation_beforeunload(scope, navigation_task)
        {
            return false;
        }
        let document_owner = navigation_task.document_owner();
        let document_referrer = navigation_state.policy_container.document_referrer.clone();
        if moli_url::is_about_blank(&target_url) {
            if matches!(history, PendingLightweightPopupHistory::Traversal(_)) {
                finish_cross_document_navigation_for_window(scope, window, target_url.as_str());
            }
            let page_swap = history.page_swap_navigation(
                &target_url,
                self.window_document_origin(super::OwnerDispatchScope::LightweightPopup(popup_id)),
            );
            let navigation_start = std::time::Instant::now();
            self.dispatch_lightweight_popup_document_unload(scope, popup_id, Some(&page_swap));
            if !self.lightweight_popup_navigation_attempt_is_current(navigation_task) {
                return false;
            }
            navigation_state.reset_for_empty_document(target_url.clone());
            if !self.commit_lightweight_popup_document(
                scope,
                window,
                LightweightPopupDocumentCommit {
                    navigation_start,
                    owner: document_owner,
                    location_url: target_url.clone(),
                    // Traversal history does not yet persist an exact origin
                    // snapshot for lightweight popups. Keep the current exact
                    // origin instead of reconstructing one from about:blank.
                    origin: LightweightPopupDocumentCommitOrigin::RetainCurrent,
                    state: navigation_state,
                    storage_scope,
                    navigation_loader: None,
                },
            ) {
                return false;
            }
            if !self.lightweight_popup_committed_navigation_task_is_current(navigation_task) {
                return true;
            }
            finish_cross_document_navigation_for_window(scope, window, target_url.as_str());
            history.install(scope, window, &target_url);
            sync_lightweight_popup_window_location(
                scope,
                window,
                target_url.as_str(),
                &document_referrer,
            );
            self.unregister_service_worker_popup_client(popup_id);
            self.install_lightweight_popup_empty_document(scope, popup_id, window, target_url);
            self.queue_lightweight_popup_load_event(navigation_task);
            return true;
        }
        let request = self.popup_file_navigation_request(scope, Request::get_with_url(target_url));
        if self
            .start_lightweight_popup_document_load(
                navigation_task,
                request,
                previous_url,
                navigation_state,
                None,
                history,
            )
            .is_none()
        {
            self.queue_lightweight_popup_load_event(navigation_task);
        }
        true
    }

    pub(crate) fn popup_document_animation_origin(
        &self,
        document: DomHandle,
    ) -> Option<std::time::Instant> {
        let popup = self.lightweight_popup_id_for_document_handle(document)?;
        Some(
            self.lightweight_popup_document_record(popup)?
                .timeline_origin,
        )
    }

    pub(crate) fn lightweight_popup_document_is_open(
        &self,
        document_handle: crate::document_runtime::DomHandle,
    ) -> bool {
        self.lightweight_popup_id_for_document_handle(document_handle)
            .is_some_and(|popup_id| self.lightweight_popup_is_open(popup_id))
    }

    pub(crate) fn current_lightweight_popup_document_owner(
        &self,
        popup_id: u64,
    ) -> Option<LightweightPopupDocumentOwner> {
        if !self
            .lightweight_popup_record(popup_id)
            .is_some_and(|record| record.is_live())
        {
            return None;
        }
        self.lightweight_popup_document_record(popup_id)
            .map(|document| document.owner)
    }

    pub(crate) fn lightweight_popup_document_owner_is_current(
        &self,
        owner: LightweightPopupDocumentOwner,
    ) -> bool {
        self.current_lightweight_popup_document_owner(owner.popup_id()) == Some(owner)
    }

    fn lightweight_popup_navigation_attempt_is_current(
        &self,
        task: LightweightPopupNavigationTaskToken,
    ) -> bool {
        self.lightweight_popup_is_open(task.popup_id())
            && self.lightweight_popup_navigation_id(task.popup_id()) == Some(task.navigation_id)
    }

    pub(crate) fn lightweight_popup_committed_navigation_task_is_current(
        &self,
        task: LightweightPopupNavigationTaskToken,
    ) -> bool {
        self.lightweight_popup_navigation_attempt_is_current(task)
            && self.lightweight_popup_document_owner_is_current(task.document_owner)
    }

    pub(crate) fn current_lightweight_popup_local_window_id(
        &self,
        popup_id: u64,
    ) -> Option<LightweightPopupLocalWindowId> {
        self.lightweight_popup_document_record(popup_id)
            .map(|document| document.local_window_id)
    }

    fn allocate_lightweight_popup_local_window_id(&mut self) -> LightweightPopupLocalWindowId {
        let id = LightweightPopupLocalWindowId::new(self.next_lightweight_popup_local_window_id);
        self.next_lightweight_popup_local_window_id = self
            .next_lightweight_popup_local_window_id
            .checked_add(1)
            .expect("lightweight popup LocalWindow id overflow");
        id
    }

    fn allocate_lightweight_popup_document_owner(
        &mut self,
        popup_id: u64,
    ) -> LightweightPopupDocumentOwner {
        let document_id = LightweightPopupDocumentId::new(self.next_lightweight_popup_document_id);
        self.next_lightweight_popup_document_id = self
            .next_lightweight_popup_document_id
            .wrapping_add(1)
            .max(1);
        LightweightPopupDocumentOwner::new(popup_id, document_id)
    }

    fn lightweight_popup_document_commit_seed(
        &self,
        popup_id: u64,
    ) -> Option<(LightweightPopupDocumentState, LightweightPopupStorageScope)> {
        let document = self.lightweight_popup_document_record(popup_id)?;
        Some((document.state.clone(), document.storage_scope.clone()))
    }

    fn commit_lightweight_popup_document<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        window: v8::Local<'s, v8::Object>,
        commit: LightweightPopupDocumentCommit,
    ) -> bool {
        with_lightweight_popup_scope(scope, commit.owner.popup_id(), |scope| {
            self.commit_lightweight_popup_document_in_owner(scope, window, commit)
        })
    }

    fn commit_lightweight_popup_document_in_owner<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        window: v8::Local<'s, v8::Object>,
        commit: LightweightPopupDocumentCommit,
    ) -> bool {
        let popup_id = commit.owner.popup_id();
        let committed_document_url = commit.location_url.clone();
        let committed_base_url = commit.state.base_url.clone();
        let initiator_scope = self.entered_owner_dispatch_scope(scope);
        let initiator_secure_context = self
            .window_is_secure_context(scope, initiator_scope)
            .unwrap_or(false);
        let Some(current_document) = self.lightweight_popup_document_record(popup_id) else {
            return false;
        };
        let changed_document = current_document.owner != commit.owner;
        let timeline_origin = if changed_document {
            std::time::Instant::now()
        } else {
            current_document.timeline_origin
        };
        let was_initial_empty = current_document.is_initial_empty_document;
        let previous_unload = (changed_document && !was_initial_empty)
            .then(|| {
                self.document_resource_loader_for_window_owner(
                    super::WindowDocumentOwner::LightweightPopup(current_document.owner),
                )
            })
            .flatten()
            .and_then(|loader| loader.document_unload_timing());
        let previous_local_window_id = current_document.local_window_id;
        let document_domain_was_set = current_document
            .access_origin
            .borrow()
            .domain
            .get()
            .is_some();
        let inherited_resource_authority = (changed_document && commit.navigation_loader.is_none())
            .then(|| {
                self.document_resource_loader_for_window_owner(
                    super::WindowDocumentOwner::LightweightPopup(current_document.owner),
                )
                .expect("synthetic popup Document requires its previous exact authority")
                .clone()
            });
        let secure_context = match &commit.origin {
            LightweightPopupDocumentCommitOrigin::RetainCurrent => current_document.secure_context,
            LightweightPopupDocumentCommitOrigin::InheritExact(_) => initiator_secure_context,
            LightweightPopupDocumentCommitOrigin::FromNavigationResponse(_)
                if moli_url::is_about_blank(&committed_document_url) =>
            {
                initiator_secure_context
            }
            LightweightPopupDocumentCommitOrigin::FromNavigationResponse(_) => {
                moli_url::is_potentially_trustworthy_url(&committed_document_url)
            }
        };
        let retained_access_origin = current_document.access_origin.borrow().current_origin();
        let retained_origin_state = current_document.access_origin.clone();
        let retained_agent_cluster = current_document
            .access_origin
            .borrow()
            .agent_cluster
            .clone();
        let domain = if matches!(
            commit.origin,
            LightweightPopupDocumentCommitOrigin::RetainCurrent
        ) {
            current_document.access_origin.borrow().domain.clone()
        } else {
            let domain = super::DocumentDomainState::default();
            if let Some(value) = commit.state.document_domain_override.clone() {
                domain.set(value);
            }
            domain
        };
        let mut current_local_window_id = if changed_document {
            self.allocate_lightweight_popup_local_window_id()
        } else {
            current_document.local_window_id
        };
        let execution_context_owner = super::WindowExecutionContextOwner::LightweightPopup {
            popup_id,
            local_window_id: current_local_window_id,
        };
        let access_origin = match commit.origin {
            LightweightPopupDocumentCommitOrigin::RetainCurrent => retained_access_origin.clone(),
            LightweightPopupDocumentCommitOrigin::InheritExact(origin) => origin,
            LightweightPopupDocumentCommitOrigin::FromNavigationResponse(serialized_origin) => {
                if serialized_origin == "null" {
                    super::window_security_tokens::WindowAccessOrigin::opaque(
                        execution_context_owner,
                    )
                } else {
                    let Some(access_origin) =
                        super::window_security_tokens::WindowAccessOrigin::from_serialized_origin(
                            serialized_origin,
                            commit.state.document_domain_override.clone(),
                        )
                    else {
                        return false;
                    };
                    access_origin
                }
            }
        };
        let agent_cluster = self.window_agent_cluster_for_policy(
            OwnerDispatchScope::LightweightPopup(popup_id),
            &commit.state.policy_container,
            access_origin.serialized_origin(),
        );
        // The first same-origin navigation can reuse the initial Window even
        // though it commits a new Document and its own resource authority.
        let reuse_initial_window = changed_document
            && was_initial_empty
            && !document_domain_was_set
            && retained_agent_cluster == agent_cluster
            && retained_access_origin.can_access(&access_origin);
        if reuse_initial_window {
            current_local_window_id = previous_local_window_id;
        }
        let changed_window = current_local_window_id != previous_local_window_id;
        let resource_context_origin = access_origin.serialized_origin();
        if let super::window_security_tokens::WindowAccessOrigin::Tuple {
            document_domain: Some(value),
            ..
        } = &access_origin
        {
            domain.set(value.clone());
        }
        let access_origin = super::window_security_tokens::PopupWindowSecurityOrigin {
            origin: access_origin,
            domain,
            agent_cluster,
        };
        let access_origin = if changed_window {
            Rc::new(RefCell::new(access_origin))
        } else {
            *retained_origin_state.borrow_mut() = access_origin;
            retained_origin_state
        };
        let transition = {
            let Some(record) = self.lightweight_popup_record_mut(popup_id) else {
                return false;
            };
            let LightweightPopupLifecycle::Open(open) = &mut record.lifecycle else {
                return false;
            };
            let retired_document = std::mem::replace(
                &mut open.document,
                LightweightPopupDocumentRecord {
                    timeline_origin,
                    owner: commit.owner,
                    started_at: commit.navigation_start,
                    layout: RefCell::default(),
                    local_window_id: current_local_window_id,
                    is_initial_empty_document: false,
                    has_committed_navigation: true,
                    url: commit.location_url.clone(),
                    access_origin,
                    secure_context,
                    state: commit.state,
                    storage_scope: commit.storage_scope,
                    wrapper: None,
                    handle: None,
                    script_globals: HashMap::new(),
                    stream: None,
                    content_event_handlers: PopupWindowContentEventHandlers::default(),
                    incomplete_child_frame_loads: HashSet::new(),
                    dom_content_loaded: PopupDomContentLoadedState::NotRequired,
                    pending_load_event: None,
                    queued_load_event: None,
                    load_event_dispatched: false,
                    unload_events_dispatched: false,
                    completely_loaded: false,
                },
            );
            record.location_url = commit.location_url;
            LightweightPopupDocumentTransition {
                retired_owner: changed_document.then_some(retired_document.owner),
                retired_local_window_id: changed_window.then_some(retired_document.local_window_id),
                retired_document_handle: retired_document.handle,
                current_local_window_id,
            }
        };
        if let Some(retired_document_handle) = transition.retired_document_handle {
            self.retire_lightweight_popup_document_handle(popup_id, retired_document_handle);
            self.clear_custom_element_registry_associations_for_document(retired_document_handle);
        }
        if let Some(retired_owner) = transition.retired_owner {
            self.retire_lightweight_popup_document_owner(scope, retired_owner);
        }
        if changed_document {
            let resource_authority = match commit.navigation_loader {
                Some(loader) => {
                    let seed = loader.commit(committed_document_url.clone()).expect(
                        "successful popup navigation must commit its exact resource loader",
                    );
                    crate::network::context::DocumentResourceAuthoritySource::Navigation(seed)
                }
                None => crate::network::context::DocumentResourceAuthoritySource::Inherited(
                    inherited_resource_authority
                        .expect("synthetic popup Document must capture its previous authority"),
                ),
            };
            let client_policy = crate::types::SubresourcePolicyContext::from_document_policy(
                self.lightweight_popup_policy_container(popup_id)
                    .expect("committed popup Document must retain its policy"),
            );
            self.register_committed_document_resource_loader(
                crate::network::context::DocumentFetchContext::new(
                    super::WindowDocumentOwner::LightweightPopup(commit.owner),
                    committed_document_url.clone(),
                    committed_base_url,
                    resource_context_origin,
                ),
                resource_authority,
                client_policy,
            )
            .set_previous_document_unload_timing(previous_unload);
        }
        if let Some(retired_local_window_id) = transition.retired_local_window_id {
            self.retire_lightweight_popup_local_window(scope, popup_id, retired_local_window_id);
        }
        let context = match self.ensure_popup_default_context(scope, popup_id) {
            Ok(context) => context,
            Err(error) => {
                tracing::error!(%error, popup_id, "failed to replace popup realm");
                return false;
            }
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        self.install_window_context_security_origin(
            scope,
            context,
            OwnerDispatchScope::LightweightPopup(popup_id),
            super::WindowExecutionContextAccessPolicy::EnforceWebOrigin,
        );
        super::window_security_tokens::set_window_security_token(
            scope,
            context,
            self.popup_default_world_security_token_key(popup_id)
                .as_deref(),
        );
        if changed_document {
            let timing = crate::document_runtime::DocumentTiming::from_navigation_start(
                commit.navigation_start,
            );
            let global = context.global(scope);
            if let Err(error) = crate::context_bootstrap::bind_document_performance(
                scope,
                global,
                timing.snapshot(),
            ) {
                tracing::error!(%error, popup_id, "failed to bind popup navigation timing");
                return false;
            }
        }
        self.refresh_lightweight_popup_indexed_db_factory(scope, popup_id, window);
        // Every committed LocalWindow needs its own Location, including
        // history restores and blank navigations that bypass parser bootstrap.
        let location_result = if let Some(context) = window.get_creation_context(scope) {
            let target_scope = &mut v8::ContextScope::new(scope, context);
            crate::context_bootstrap::reset_window_location_runtime_state(
                target_scope,
                window,
                committed_document_url.as_str(),
            )
        } else {
            return false;
        };
        if let Err(error) = location_result {
            tracing::warn!(%error, "failed to initialize committed popup Location");
            return false;
        }
        tracing::debug!(
            retired_owner = ?transition.retired_owner,
            owner = ?commit.owner,
            retired_local_window_id = ?transition.retired_local_window_id,
            current_local_window_id = ?transition.current_local_window_id,
            "committed lightweight popup document and LocalWindow owner"
        );
        true
    }

    fn retire_lightweight_popup_document_owner(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        owner: LightweightPopupDocumentOwner,
    ) {
        #[cfg(feature = "devtools")]
        self.retire_wheel_scroll_targets(super::WindowDocumentOwner::LightweightPopup(owner));
        self.retire_rendering_document(super::WindowDocumentOwner::LightweightPopup(owner));
        let _ = self
            .retire_document_resource_loader(super::WindowDocumentOwner::LightweightPopup(owner));
        self.finish_service_worker_clients_open_window_popup_with_null_for_owner(owner);
        self.clear_service_worker_controllers_for_window(
            scope,
            super::WindowDocumentOwner::LightweightPopup(owner),
        );
        self.retire_service_worker_window_document_owner(
            super::WindowDocumentOwner::LightweightPopup(owner),
        );
    }

    fn retire_lightweight_popup_local_window(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
        local_window_id: LightweightPopupLocalWindowId,
    ) {
        let execution_context_owner = super::WindowExecutionContextOwner::LightweightPopup {
            popup_id,
            local_window_id,
        };
        Self::retire_window_xhr_instances_for_owner(scope, self, execution_context_owner);
        self.pending_history_traversal_admissions
            .retire_owner(execution_context_owner);
        let retired_timer_count = unsafe { &mut *self.document_runtime }
            .cancel_window_execution_context_timers(execution_context_owner);
        let retired_bitmap_count =
            self.retire_bitmap_execution_context_owner(execution_context_owner);
        let retired_canvas_blob_count =
            self.retire_canvas_blob_execution_context_owner(execution_context_owner);
        let retired_webcrypto_count =
            self.retire_webcrypto_execution_context_owner(execution_context_owner);
        self.retire_webtransport_execution_context_owner(execution_context_owner);
        self.retire_storage_tasks_for_window_owner(execution_context_owner);
        let retired_worker_count =
            self.retire_workers_for_execution_context_owner(execution_context_owner);
        let retired_shared_worker_count = self
            .disconnect_shared_worker_clients_for_execution_context_owner(execution_context_owner);
        let retired_xhr_count =
            self.retire_window_xhrs_for_execution_context_owner(execution_context_owner);
        let retired_fetch_count =
            self.retire_window_fetches_for_execution_context_owner(execution_context_owner);
        self.retire_window_event_sources_for_execution_context_owner(execution_context_owner);
        let retired_window_message_count =
            self.retire_window_messages_for_execution_context_owner(execution_context_owner);
        let retired_window_execution_context =
            self.retire_window_execution_context(execution_context_owner);
        let retired_broadcast_channel_count =
            self.close_broadcast_channels_for_execution_context_owner(execution_context_owner);
        let retired_websocket_count =
            self.retire_websockets_for_execution_context_owner(execution_context_owner);
        let retired_image_decode_count =
            self.retire_image_decode_requests_for_execution_context_owner(execution_context_owner);
        let retired_message_port_count =
            self.retire_message_ports_for_execution_context_owner(execution_context_owner);
        tracing::debug!(
            ?execution_context_owner,
            retired_timer_count,
            retired_bitmap_count,
            retired_canvas_blob_count,
            retired_webcrypto_count,
            retired_worker_count,
            retired_shared_worker_count,
            retired_xhr_count,
            aborted_fetch_count = retired_fetch_count.0,
            detached_keepalive_fetch_count = retired_fetch_count.1,
            retired_window_execution_context,
            retired_broadcast_channel_count,
            retired_websocket_count,
            retired_image_decode_count,
            retired_message_port_count,
            retired_window_message_count,
            "retired lightweight popup runtime objects with LocalWindow"
        );
    }

    fn refresh_lightweight_popup_navigator<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        window: v8::Local<'s, v8::Object>,
    ) {
        if let Ok(navigator) =
            crate::context_bootstrap::build_lightweight_popup_window_navigator_object(
                scope, popup_id,
            )
        {
            set_object_slot(scope, window, "navigator", navigator.into());
            if let Err(error) = crate::context_bootstrap::install_lightweight_popup_legacy_objects(
                scope, window, navigator,
            ) {
                tracing::warn!(%error, "failed to initialize popup legacy Window objects");
            }
        }
    }

    fn refresh_lightweight_popup_indexed_db_factory<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        window: v8::Local<'s, v8::Object>,
    ) {
        let dispatch_scope = super::OwnerDispatchScope::LightweightPopup(popup_id);
        let storage_scope = self
            .lightweight_popup_document_record(popup_id)
            .map(|document| document.storage_scope.clone());
        let execution_context = self
            .ensure_lightweight_popup_execution_context(scope, popup_id)
            .then(|| self.current_registered_window_execution_context_identity(dispatch_scope))
            .flatten();
        let (Some(storage_scope), Some(execution_context)) = (storage_scope, execution_context)
        else {
            // Never retain a factory stamped for the popup's retired LocalWindow.
            set_object_slot(scope, window, "indexedDB", v8::undefined(scope).into());
            tracing::warn!(
                popup_id,
                "failed to bind popup IndexedDB to its exact LocalWindow"
            );
            return;
        };
        if !install_lightweight_popup_indexed_db_factory(
            scope,
            window,
            &storage_scope,
            execution_context,
        ) {
            set_object_slot(scope, window, "indexedDB", v8::undefined(scope).into());
            tracing::warn!(popup_id, "failed to install popup IndexedDB factory");
        }
    }

    fn start_lightweight_popup_navigation_attempt(
        &mut self,
        popup_id: u64,
        target_url: Url,
        document_target: LightweightPopupNavigationDocumentTarget,
    ) -> Option<LightweightPopupNavigationTaskToken> {
        self.cancel_planned_form_navigation_for_url(
            super::OwnerDispatchScope::LightweightPopup(popup_id),
            Some(&target_url),
        );
        let current_owner = self.current_lightweight_popup_document_owner(popup_id)?;
        let document_owner = match document_target {
            LightweightPopupNavigationDocumentTarget::CurrentDocument => current_owner,
            LightweightPopupNavigationDocumentTarget::NewDocument => {
                self.allocate_lightweight_popup_document_owner(popup_id)
            }
        };
        self.finish_service_worker_clients_open_window_popup_with_null_for_owner(current_owner);
        self.cancel_lightweight_popup_document_loads(popup_id);
        self.cancel_lightweight_popup_classic_script_loads(popup_id);
        let record = self
            .lightweight_popup_record_mut(popup_id)
            .expect("current popup document owner must belong to an open browsing context");
        record.navigation_id = LightweightPopupNavigationId::new(
            record
                .navigation_id
                .as_u64()
                .checked_add(1)
                .expect("lightweight popup navigation id space exhausted"),
        );
        record.location_url = target_url;
        Some(LightweightPopupNavigationTaskToken::from_parts(
            document_owner,
            record.navigation_id,
        ))
    }

    fn cancel_lightweight_popup_document_loads(&mut self, popup_id: u64) {
        let canceled_loads = self
            .pending_lightweight_popup_document_loads
            .iter()
            .filter_map(|(load_id, pending)| {
                (pending.target.task().popup_id() == popup_id).then_some(*load_id)
            })
            .collect::<Vec<_>>();
        for load_id in canceled_loads {
            if let Some(pending) = self
                .pending_lightweight_popup_document_loads
                .remove(&load_id)
                && let Some(loader) = pending.resource_loader
            {
                loader.cancel();
            }
        }
    }

    fn cancel_lightweight_popup_classic_script_loads(&mut self, popup_id: u64) {
        let canceled_loads = self
            .pending_lightweight_popup_classic_script_loads
            .iter()
            .filter_map(|(load_id, pending)| {
                (pending.target.task().popup_id() == popup_id).then_some(*load_id)
            })
            .collect::<Vec<_>>();
        for load_id in canceled_loads {
            if let Some(pending) = self
                .pending_lightweight_popup_classic_script_loads
                .remove(&load_id)
            {
                pending.cancel_handle.cancel();
            }
        }
    }

    fn pending_lightweight_popup_same_document_previous_url(
        &self,
        popup_id: u64,
        target_url: &Url,
    ) -> Option<Url> {
        self.pending_lightweight_popup_document_loads
            .values()
            .find_map(|pending| {
                (pending.target.task().popup_id() == popup_id
                    && urls_refer_to_same_document_except_fragment(
                        Some(&pending.previous_url),
                        target_url,
                    ))
                .then(|| pending.previous_url.clone())
            })
    }

    fn update_pending_lightweight_popup_previous_urls(&mut self, popup_id: u64, target_url: Url) {
        for pending in self.pending_lightweight_popup_document_loads.values_mut() {
            if pending.target.task().popup_id() == popup_id {
                pending.previous_url = target_url.clone();
            }
        }
    }

    fn install_lightweight_popup_empty_document<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        window: v8::Local<'s, v8::Object>,
        document_url: Url,
    ) {
        let Ok(context) = self.ensure_popup_default_context(scope, popup_id) else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        with_lightweight_popup_scope(scope, popup_id, |scope| {
            self.install_lightweight_popup_empty_document_in_owner(
                scope,
                popup_id,
                window,
                document_url,
            )
        })
    }

    fn install_lightweight_popup_empty_document_in_owner<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        window: v8::Local<'s, v8::Object>,
        document_url: Url,
    ) {
        clear_lightweight_popup_window_document_event_state(scope, window);
        self.clear_lightweight_popup_document_projection(popup_id);
        // Blank navigations bypass the fetched-response path. Publish their
        // committed Location before linking the new Document to that object.
        sync_window_location_runtime_state(scope, window, document_url.as_str());
        let base_url = self
            .lightweight_popup_base_url(scope, popup_id)
            .unwrap_or_else(|| document_url.clone());
        let document_referrer =
            if let Some(document) = self.lightweight_popup_document_record_mut(popup_id) {
                document.state.base_url = base_url.clone();
                document.state.policy_container.document_referrer.clone()
            } else {
                String::new()
            };
        let Some(document) =
            crate::dom_parser::parse_browsing_context_document_projection_from_source(
                scope,
                document_url,
                "<html><head></head><body></body></html>",
                Some("text/html"),
                None,
                crate::parser::HtmlParser::with_scripting_enabled(
                    self.lightweight_popup_scripting_enabled(popup_id),
                ),
                self.lightweight_popup_policy_container(popup_id)
                    .map(|policy| policy.inherited_meta_content_security_policies.as_slice())
                    .unwrap_or(&[]),
            )
        else {
            return;
        };
        if let Some(document_handle) =
            self.remember_lightweight_popup_document_handle(scope, popup_id, document)
        {
            let _ = crate::context_bootstrap::install_css_runtime_state_for_document(
                scope,
                window,
                Some(document_handle),
            );
            install_lightweight_popup_get_computed_style(scope, window);
        }
        sync_lightweight_popup_document_window_slots(scope, document, window, &document_referrer);
        let _ =
            self.set_lightweight_popup_document_wrapper(popup_id, v8::Global::new(scope, document));
    }

    fn popup_file_navigation_request(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        request: Request,
    ) -> Request {
        if request.url.scheme() == "file"
            && self
                .document_resource_loader_for_dispatch_scope(
                    self.entered_owner_dispatch_scope(scope),
                )
                .is_some_and(|loader| loader.request_client().has_document_file_access())
        {
            request.with_local_file_navigation_access(
                moli_fetch::LocalFileNavigationAccess::BrowserGranted,
            )
        } else {
            request
        }
    }

    fn start_lightweight_popup_document_load(
        &mut self,
        task: LightweightPopupNavigationTaskToken,
        request: Request,
        previous_url: Url,
        document_state: LightweightPopupDocumentState,
        response: Option<crate::runtime::AuxiliaryDocumentResponseReceiver>,
        history: PendingLightweightPopupHistory,
    ) -> Option<u64> {
        let target_url = request.url.clone();
        let popup_id = task.popup_id();
        let request = if request.request_origin().is_none() {
            let initiator = self.navigation_initiator_for_owner(
                super::OwnerDispatchScope::LightweightPopup(popup_id),
            )?;
            request
                .with_request_origin(initiator.origin())
                .with_initiator_url(initiator.url())
                .with_subresource_request_metadata(initiator.request_metadata())
        } else {
            request
        };
        if !self.lightweight_popup_navigation_attempt_is_current(task) {
            return None;
        }
        let load_id = self.next_lightweight_popup_document_load_id;
        self.next_lightweight_popup_document_load_id =
            self.next_lightweight_popup_document_load_id.wrapping_add(1);
        let target = LightweightPopupDocumentFetchTarget::new(load_id, task);
        let navigation_start = std::time::Instant::now();
        let local_preparation = if request.method == "GET" {
            self.materialize_local_child_snapshot_for_url(&target_url, None)
        } else {
            LocalChildDocumentPreparation::Unavailable
        };
        let (resource_loader, request_origin) = if matches!(
            local_preparation,
            LocalChildDocumentPreparation::Unavailable
                | LocalChildDocumentPreparation::ErrorDocument(_)
        ) {
            let source_owner = self.current_lightweight_popup_document_owner(popup_id)?;
            let initiating_loader = self.document_resource_loader_for_window_owner(
                super::WindowDocumentOwner::LightweightPopup(source_owner),
            )?;
            let origin =
                moli_url::WebOrigin::from_serialized(initiating_loader.fetch_context().origin());
            (
                Some(crate::network::navigation::NavigationResourceLoader::new(
                    initiating_loader.request_client().clone(),
                    target_url.clone(),
                    initiating_loader.task_runner(),
                )),
                origin,
            )
        } else {
            (None, moli_url::WebOrigin::Opaque)
        };
        self.pending_lightweight_popup_document_loads.insert(
            load_id,
            PendingLightweightPopupDocumentLoad {
                navigation_start: resource_loader
                    .as_ref()
                    .map_or(navigation_start, |loader| loader.navigation_started_at()),
                target_url: target_url.clone(),
                previous_url,
                target,
                document_state: document_state.clone(),
                history,
                resource_loader: resource_loader.clone(),
            },
        );
        let local_outcome = match local_preparation {
            LocalChildDocumentPreparation::Ready(snapshot)
            | LocalChildDocumentPreparation::Historical(snapshot) => {
                let snapshot = *snapshot;
                let mut policy_container = snapshot.policy_container.clone();
                if policy_container
                    .document_content_security_policies
                    .is_empty()
                {
                    policy_container.document_content_security_policies =
                        policy_container.response_content_security_policies.clone();
                }
                let loaded = LoadedChildDocument {
                    cross_origin_redirect: false,
                    response_status: snapshot.response_status,
                    response_links: Default::default(),
                    final_url: snapshot.url,
                    policy_container,
                    content_type: snapshot.content_type,
                    character_set: snapshot.character_set,
                    content: snapshot.content,
                    document_network: None,
                };
                Some(PopupDocumentLoadOutcome::Loaded(Box::new(
                    NavigationMainResource::without_request_observation(loaded),
                )))
            }
            LocalChildDocumentPreparation::IgnoredNavigation => {
                Some(PopupDocumentLoadOutcome::IgnoredNavigation)
            }
            LocalChildDocumentPreparation::Unavailable
            | LocalChildDocumentPreparation::ErrorDocument(_) => None,
        };
        if let Some(outcome) = local_outcome {
            let completion = PopupDocumentLoadCompletion::new(target, Ok(outcome));
            if self
                .resource_completion_tx
                .send_popup_document(completion)
                .is_ok()
            {
                return Some(load_id);
            }
            self.pending_lightweight_popup_document_loads
                .remove(&load_id);
            return None;
        }
        let resource_loader =
            resource_loader.expect("remote popup navigation requires its captured loader");
        let completion_tx = self.resource_completion_tx.clone();
        let task_resource_loader = resource_loader.clone();
        let browser_context_runtime = self.browser_context_runtime.clone();
        resource_loader.spawn_resource_task(async move {
            use anyhow::Context as _;

            let result: Result<PopupDocumentLoadOutcome> = async {
                let (response, observation_journal, reserved_service_worker_client) = match response
                {
                    Some(receiver) => {
                        let response = receiver
                            .await
                            .context("auxiliary navigation was cancelled")??;
                        task_resource_loader.note_external_response_ready()?;
                        (response, Default::default(), None)
                    }
                    None => {
                        let resource = NavigationInterception::new(
                            task_resource_loader.clone(),
                            request
                                .with_request_origin(request_origin)
                                .with_request_mode(moli_fetch::RequestMode::Navigate)
                                .with_top_level_navigation_cookie_context(),
                        )
                        .fetch_main_resource(&browser_context_runtime)
                        .await?;
                        let (response, observation_journal) =
                            resource.fetch_result.into_parts_with_observation_journal();
                        (
                            response.into_materialized_raw_response().await?,
                            observation_journal,
                            resource.reserved_service_worker_client,
                        )
                    }
                };
                let head = response.head();
                if popup_document_response_should_ignore_navigation(response.status, &head.headers)
                {
                    return Ok(PopupDocumentLoadOutcome::IgnoredNavigation);
                }
                moli_fetch::ensure_http_status_success(
                    response.final_url.as_str(),
                    response.status,
                    false,
                )?;
                let mime = navigation_response_content_type(
                    &head.final_url,
                    &head.headers,
                    response.body_bytes(),
                );
                if !moli_web_mime::is_supported_document_mime_type(&mime) {
                    return Ok(PopupDocumentLoadOutcome::IgnoredNavigation);
                }
                let content_type = Some(mime);
                // A top-level popup has no container Document encoding to inherit.
                let (content, character_set) = decode_navigation_document_response(
                    response.body_bytes(),
                    &head.headers,
                    content_type.as_deref(),
                    &head.final_url,
                    None,
                );
                let policy_container = DocumentPolicyContainer::from_navigation_response_headers(
                    &head.headers,
                    &head.final_url,
                );
                let loaded = LoadedChildDocument {
                    cross_origin_redirect: !moli_url::same_origin(&target_url, &head.final_url)
                        || head.redirect_chain.iter().any(|redirect| {
                            !moli_url::same_origin(&redirect.from_url, &redirect.to_url)
                        }),
                    response_status: Some(head.status),
                    response_links: crate::response_links::DocumentResponseLinks::parse(
                        &head.final_url,
                        &head.headers,
                    ),
                    final_url: head.final_url,
                    policy_container,
                    content_type,
                    character_set: character_set.to_owned(),
                    content,
                    document_network: None,
                };
                Ok(PopupDocumentLoadOutcome::Loaded(Box::new(
                    NavigationMainResource {
                        fetch_result: NetworkFetchResult::with_observation_journal(
                            loaded,
                            observation_journal,
                        ),
                        reserved_service_worker_client,
                    },
                )))
            }
            .await;
            let _ =
                completion_tx.send_popup_document(PopupDocumentLoadCompletion::new(target, result));
        });
        Some(load_id)
    }

    pub(crate) fn current_lightweight_popup_document_fetch_target(
        &self,
        load_id: u64,
    ) -> Option<LightweightPopupDocumentFetchTarget> {
        let target = self
            .pending_lightweight_popup_document_loads
            .get(&load_id)?
            .target;
        self.lightweight_popup_navigation_attempt_is_current(target.task())
            .then_some(target)
    }

    pub(crate) fn current_lightweight_popup_classic_script_fetch_target(
        &self,
        load_id: u64,
    ) -> Option<LightweightPopupClassicScriptFetchTarget> {
        let target = self
            .pending_lightweight_popup_classic_script_loads
            .get(&load_id)?
            .target;
        self.lightweight_popup_committed_navigation_task_is_current(target.task())
            .then_some(target)
    }

    pub(crate) fn discard_stale_lightweight_popup_classic_script_completion(
        &mut self,
        target: LightweightPopupClassicScriptFetchTarget,
    ) {
        let should_remove = self
            .pending_lightweight_popup_classic_script_loads
            .get(&target.load_id())
            .is_some_and(|pending| pending.target == target);
        if should_remove
            && let Some(pending) = self
                .pending_lightweight_popup_classic_script_loads
                .remove(&target.load_id())
        {
            pending.cancel_handle.cancel();
        }
    }

    pub(crate) fn apply_lightweight_popup_document_load_completion(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        completion: PopupDocumentLoadCompletion,
    ) -> PopupDocumentLoadApplication {
        let target = completion.target();
        let Some(pending) = self
            .pending_lightweight_popup_document_loads
            .get(&target.load_id())
        else {
            return PopupDocumentLoadApplication::NotApplied;
        };
        let task = pending.target.task();
        if pending.target != target || !self.lightweight_popup_navigation_attempt_is_current(task) {
            return PopupDocumentLoadApplication::NotApplied;
        }
        if let Some(swap) =
            self.deferred_page_swap(OwnerDispatchScope::LightweightPopup(task.popup_id()))
        {
            swap.commit = Some(super::page_swap::DeferredCommit::Popup(Box::new(
                completion,
            )));
            return PopupDocumentLoadApplication::NotApplied;
        }
        let pending = self
            .pending_lightweight_popup_document_loads
            .remove(&target.load_id())
            .expect("authorized popup terminal must retain its exact pending load");
        let popup_id = task.popup_id();
        with_lightweight_popup_scope(scope, popup_id, |scope| {
            self.apply_lightweight_popup_document_load_completion_in_owner(
                scope, completion, pending,
            )
        })
    }

    fn apply_lightweight_popup_document_load_completion_in_owner(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        completion: PopupDocumentLoadCompletion,
        pending: PendingLightweightPopupDocumentLoad,
    ) -> PopupDocumentLoadApplication {
        let task = pending.target.task();
        let popup_id = task.popup_id();
        let document_owner = task.document_owner();
        let Some(window) = self.lightweight_popup_window(scope, popup_id) else {
            return PopupDocumentLoadApplication::NotApplied;
        };
        let mut body_activity = PopupDocumentLoadBodyActivity::NoPageCodeOrEventDispatch;
        let mut classic_script_load_pending = false;
        match completion.result {
            Ok(PopupDocumentLoadOutcome::IgnoredNavigation) => {
                crate::context_bootstrap::finish_joint_history_without_document_commit(
                    scope,
                    self,
                    super::OwnerDispatchScope::LightweightPopup(popup_id),
                );
                // Same-document navigation can update the active Document
                // while this request is pending. A 204 must preserve that URL.
                let retained_url = self
                    .lightweight_popup_document_record(popup_id)
                    .map(|document| document.url.clone())
                    .unwrap_or(pending.previous_url);
                if let Some(record) = self.lightweight_popup_record_mut(popup_id) {
                    record.location_url = retained_url.clone();
                }
                self.update_service_worker_popup_client_if_registered(
                    popup_id,
                    retained_url.clone(),
                );
                let document_referrer = self
                    .lightweight_popup_document_record(popup_id)
                    .map(|document| document.state.policy_container.document_referrer.clone())
                    .unwrap_or_default();
                sync_lightweight_popup_window_location(
                    scope,
                    window,
                    retained_url.as_str(),
                    &document_referrer,
                );
                if !self.lightweight_popup_has_document_projection(popup_id)
                    && moli_url::is_about_blank(&retained_url)
                {
                    self.install_lightweight_popup_empty_document(
                        scope,
                        popup_id,
                        window,
                        retained_url,
                    );
                }
                self.finish_service_worker_clients_open_window_popup(document_owner);
                return PopupDocumentLoadApplication::Applied {
                    body_activity,
                    parser_completion: None,
                };
            }
            Ok(PopupDocumentLoadOutcome::Loaded(resource)) => {
                if matches!(
                    pending.history,
                    PendingLightweightPopupHistory::Traversal(_)
                ) {
                    finish_cross_document_navigation_for_window(
                        scope,
                        window,
                        pending.target_url.as_str(),
                    );
                }
                let mut loaded = resource.fetch_result.into_response();
                let opener_sandbox = self
                    .lightweight_popup_record(popup_id)
                    .and_then(|record| record.opener_sandbox_policy);
                inherit_lightweight_popup_opener_sandbox(
                    &mut loaded.policy_container.sandbox,
                    opener_sandbox,
                );
                let final_url = popup_document_final_url_with_request_fragment(
                    loaded.final_url.clone(),
                    &pending.target_url,
                );
                let storage_scope = self.lightweight_popup_response_storage_scope(
                    &final_url,
                    &loaded.policy_container.response_content_security_policies,
                    loaded.policy_container.sandbox.forces_opaque_origin,
                );
                let page_swap = pending.history.page_swap_navigation(
                    &final_url,
                    (!loaded.cross_origin_redirect).then(|| storage_scope.origin().to_owned()),
                );
                if self.dispatch_lightweight_popup_document_unload(
                    scope,
                    popup_id,
                    Some(&page_swap),
                ) {
                    body_activity = PopupDocumentLoadBodyActivity::PageCodeOrEventDispatchAttempted;
                }
                if !self.lightweight_popup_navigation_attempt_is_current(task) {
                    return PopupDocumentLoadApplication::Applied {
                        body_activity,
                        parser_completion: None,
                    };
                }
                let committed_state = pending
                    .document_state
                    .clone()
                    .apply_navigation_response(final_url.clone(), loaded.policy_container.clone());
                if !self.commit_lightweight_popup_document(
                    scope,
                    window,
                    LightweightPopupDocumentCommit {
                        navigation_start: pending.navigation_start,
                        owner: document_owner,
                        location_url: final_url.clone(),
                        origin: LightweightPopupDocumentCommitOrigin::FromNavigationResponse(
                            storage_scope.origin().to_owned(),
                        ),
                        state: committed_state,
                        storage_scope,
                        navigation_loader: pending.resource_loader.clone(),
                    },
                ) {
                    return PopupDocumentLoadApplication::NotApplied;
                }
                if !self.lightweight_popup_committed_navigation_task_is_current(task) {
                    return PopupDocumentLoadApplication::Applied {
                        body_activity,
                        parser_completion: None,
                    };
                }
                let Ok(context) = self.ensure_popup_default_context(scope, popup_id) else {
                    return PopupDocumentLoadApplication::NotApplied;
                };
                let scope = &mut v8::ContextScope::new(scope, context);
                finish_cross_document_navigation_for_window(
                    scope,
                    window,
                    pending.target_url.as_str(),
                );
                pending.history.install(scope, window, &final_url);
                if matches!(final_url.scheme(), "http" | "https") {
                    let _ = self.register_or_update_service_worker_popup_client(
                        document_owner,
                        final_url.clone(),
                        resource.reserved_service_worker_client,
                    );
                } else {
                    self.unregister_service_worker_popup_client(popup_id);
                }
                let document_referrer = self
                    .lightweight_popup_document_record(popup_id)
                    .map(|document| document.state.policy_container.document_referrer.clone())
                    .unwrap_or_default();
                sync_lightweight_popup_window_location(
                    scope,
                    window,
                    final_url.as_str(),
                    &document_referrer,
                );
                if let Some(application) = self.install_lightweight_popup_document_projection(
                    scope,
                    window,
                    LightweightPopupDocumentProjectionSource {
                        response_status: loaded.response_status,
                        response_links: &loaded.response_links,
                        task,
                        document_url: &final_url,
                        markup: &loaded.content.snapshot_markup(&final_url),
                        content_type: loaded.content_type.as_deref(),
                        character_set: Some(&loaded.character_set),
                        policy_container: &loaded.policy_container,
                    },
                ) {
                    body_activity = application.body_activity;
                    classic_script_load_pending = application.classic_script_load_pending;
                    if !self.lightweight_popup_committed_navigation_task_is_current(task) {
                        return PopupDocumentLoadApplication::Applied {
                            body_activity,
                            parser_completion: None,
                        };
                    }
                    if !classic_script_load_pending
                        && let Some(document_handle) = application.document_handle
                    {
                        self.sync_child_browsing_context_subtree(scope, document_handle);
                    }
                    if !self.lightweight_popup_committed_navigation_task_is_current(task) {
                        return PopupDocumentLoadApplication::Applied {
                            body_activity,
                            parser_completion: None,
                        };
                    }
                }
            }
            Err(error) => {
                self.finish_service_worker_clients_open_window_popup_with_null_for_owner(
                    document_owner,
                );
                self.unregister_service_worker_popup_client(popup_id);
                tracing::debug!(
                    popup_id,
                    navigation_id = task.navigation_id(),
                    url = %pending.target_url,
                    error = %error,
                    "lightweight popup document load failed"
                );
                crate::context_bootstrap::finish_joint_history_without_document_commit(
                    scope,
                    self,
                    super::OwnerDispatchScope::LightweightPopup(popup_id),
                );
                // The failed response did not create a Document. In particular,
                // the initial about:blank Document must not receive lifecycle
                // events belonging to this unsuccessful navigation.
                return PopupDocumentLoadApplication::Applied {
                    body_activity,
                    parser_completion: None,
                };
            }
        }
        if classic_script_load_pending {
            return PopupDocumentLoadApplication::Applied {
                body_activity,
                parser_completion: None,
            };
        }
        let parser_completion = self.prepare_lightweight_popup_parser_completion(task);
        if parser_completion.is_none() {
            self.queue_lightweight_popup_load_event(task);
        }
        self.finish_service_worker_clients_open_window_popup(document_owner);
        PopupDocumentLoadApplication::Applied {
            body_activity,
            parser_completion,
        }
    }

    pub(crate) fn lightweight_popup_id_for_document_handle(
        &self,
        document_handle: DomHandle,
    ) -> Option<u64> {
        let popup_id = self
            .lightweight_popup_document_handles
            .get(&document_handle)
            .copied()?;
        (self.lightweight_popup_document_handle(popup_id) == Some(document_handle))
            .then_some(popup_id)
    }

    pub(crate) fn lightweight_popup_document_handle(&self, popup_id: u64) -> Option<DomHandle> {
        self.lightweight_popup_document_record(popup_id)
            .and_then(|document| document.handle)
    }

    pub(super) fn lightweight_popup_layout_cache(
        &self,
        document: DomHandle,
    ) -> Option<&RefCell<super::layout_snapshot::LatestLayoutTreeCache>> {
        let popup_id = self.lightweight_popup_id_for_document_handle(document)?;
        Some(&self.lightweight_popup_document_record(popup_id)?.layout)
    }

    pub(super) fn live_lightweight_popup_documents(&self) -> Vec<DomHandle> {
        self.lightweight_popup_browsing_contexts
            .keys()
            .filter_map(|id| self.lightweight_popup_document_handle(*id))
            .collect()
    }

    pub(crate) fn lightweight_popup_referrer_for_document_handle(
        &self,
        document_handle: DomHandle,
    ) -> Option<&str> {
        self.lightweight_popup_id_for_document_handle(document_handle)
            .and_then(|popup_id| self.lightweight_popup_document_record(popup_id))
            .map(|document| document.state.policy_container.document_referrer.as_str())
    }

    pub(crate) fn lightweight_popup_referrer_policy_for_document_handle(
        &self,
        document_handle: DomHandle,
    ) -> Option<&str> {
        self.lightweight_popup_id_for_document_handle(document_handle)
            .and_then(|popup_id| self.lightweight_popup_document_record(popup_id))
            .and_then(|document| document.state.policy_container.referrer_policy.as_deref())
    }

    pub(crate) fn lightweight_popup_document_domain_override(
        &self,
        popup_id: u64,
    ) -> Option<String> {
        self.lightweight_popup_document_domain_state(popup_id)?
            .get()
    }

    pub(super) fn lightweight_popup_document_domain_state(
        &self,
        popup_id: u64,
    ) -> Option<super::DocumentDomainState> {
        self.lightweight_popup_document_record(popup_id)
            .map(|document| document.access_origin.borrow().domain.clone())
    }

    pub(crate) fn lightweight_popup_document_domain_is_sandboxed(&self, popup_id: u64) -> bool {
        self.lightweight_popup_document_record(popup_id)
            .is_some_and(|document| {
                document
                    .state
                    .policy_container
                    .sandbox
                    .sandboxes_document_domain
            })
    }

    pub(crate) fn set_lightweight_popup_document_domain_override(
        &mut self,
        popup_id: u64,
        domain: String,
    ) -> bool {
        let Some(serialized_origin) = self
            .lightweight_popup_document_record(popup_id)
            .map(|document| document.access_origin.borrow().origin.serialized_origin())
        else {
            return false;
        };
        let Some(access_origin) =
            super::window_security_tokens::WindowAccessOrigin::from_serialized_origin(
                serialized_origin,
                Some(domain.clone()),
            )
        else {
            return false;
        };
        let Some(document) = self.lightweight_popup_document_record_mut(popup_id) else {
            return false;
        };
        document.access_origin.borrow().domain.set(domain.clone());
        document.state.document_domain_override = Some(domain);
        document.access_origin.borrow_mut().origin = access_origin;
        true
    }

    pub(crate) fn lightweight_popup_id_for_node_owner_document(
        &self,
        handle: DomHandle,
    ) -> Option<u64> {
        self.dom_host()
            .node(handle)
            .and_then(|node| node.owner_document())
            .and_then(|document_handle| {
                self.lightweight_popup_id_for_document_handle(document_handle)
            })
    }

    fn remember_lightweight_popup_document_handle<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        document: v8::Local<'s, v8::Object>,
    ) -> Option<DomHandle> {
        if let Ok((_runtime_ptr, document_handle)) =
            crate::native_bridge::node::node_runtime_and_handle_from_object_or_detached(
                scope, document,
            )
        {
            // This projection now represents a framed Window Document. Its
            // lifetime follows the popup owner, rather than its parser's
            // former inert-document association with the opener.
            self.forget_inert_document_execution_context(document_handle);
            let is_new_document =
                self.lightweight_popup_document_handle(popup_id) != Some(document_handle);
            if is_new_document {
                self.forget_lightweight_popup_document_handle(popup_id);
            }
            let inherited_base_url = self
                .lightweight_popup_document_record(popup_id)
                .filter(|document| moli_url::is_about_blank(&document.url))
                .and_then(|document| {
                    self.document_resource_loader_for_window_owner(
                        super::WindowDocumentOwner::LightweightPopup(document.owner),
                    )
                })
                .map(|loader| loader.fetch_context().base_url().clone());
            if let Some(base_url) = inherited_base_url {
                // Native URL resolution needs the inherited fallback too;
                // the Document's live <base> element can still override it.
                self.dom_host_mut()
                    .set_document_fallback_base_url_for_handle(document_handle, Some(base_url));
            }
            self.initialize_style_element_sources_for_document(document_handle);
            self.dom_host_mut()
                .mark_subtree_connected_preserving_owner_document(document_handle);
            self.lightweight_popup_document_handles
                .insert(document_handle, popup_id);
            if let Some(origin) = self.lightweight_popup_access_origin(popup_id) {
                self.lightweight_popup_document_origins
                    .insert(document_handle, origin);
            }
            if let Some(current_document) = self.lightweight_popup_document_record_mut(popup_id) {
                current_document.handle = Some(document_handle);
            }
            if is_new_document {
                self.register_autofocus_document(document_handle);
                if self.document_allows_autofocus(document_handle) {
                    self.queue_autofocus_candidates_in_subtree(document_handle, document_handle);
                }
            }
            return Some(document_handle);
        }
        None
    }

    fn forget_lightweight_popup_document_handle(&mut self, popup_id: u64) {
        let document_handle = self
            .lightweight_popup_document_record_mut(popup_id)
            .and_then(|document| document.handle.take());
        if let Some(document_handle) = document_handle {
            self.retire_lightweight_popup_document_handle(popup_id, document_handle);
        }
    }

    fn retire_lightweight_popup_document_handle(
        &mut self,
        popup_id: u64,
        document_handle: DomHandle,
    ) {
        self.clear_document_render_blockers(document_handle);
        self.clear_document_expect_links(document_handle);
        self.claimed_child_histories.remove(&document_handle);
        self.retire_autofocus_document(document_handle);
        if self
            .lightweight_popup_document_handles
            .get(&document_handle)
            == Some(&popup_id)
        {
            self.lightweight_popup_document_handles
                .remove(&document_handle);
        }
        self.note_style_subtree_context_change(document_handle);
        self.retire_document_popovers(document_handle);
        self.dom_host_mut()
            .mark_subtree_disconnected_preserving_owner_document(document_handle);
        self.style_engine
            .retire_document_style_world(document_handle);
    }

    pub(crate) fn current_popup_window_event_target(
        &self,
        popup_id: u64,
    ) -> Option<PopupWindowEventTarget> {
        let document = self.lightweight_popup_document_record(popup_id)?;
        Some(PopupWindowEventTarget {
            document_owner: document.owner,
            local_window_id: document.local_window_id,
        })
    }

    pub(crate) fn popup_window_event_target_is_current(
        &self,
        target: PopupWindowEventTarget,
    ) -> bool {
        self.lightweight_popup_is_open(target.document_owner.popup_id())
            && self.current_popup_window_event_target(target.document_owner.popup_id())
                == Some(target)
    }

    pub(crate) fn popup_window_event_target_wrapper<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        target: PopupWindowEventTarget,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.popup_window_event_target_is_current(target)
            .then(|| self.lightweight_popup_window(scope, target.document_owner.popup_id()))
            .flatten()
    }

    pub(crate) fn call_popup_window_event_path_listeners<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: PopupWindowEventTarget,
        event_type: &(impl EventTypeKey + ?Sized),
        event: v8::Local<'s, v8::Object>,
        filter: crate::host::ListenerFilter,
    ) -> DispatchStatus {
        let Some(window) = self.popup_window_event_target_wrapper(scope, target) else {
            return DispatchStatus::StopPropagation;
        };
        let Some(context) = window.get_creation_context(scope) else {
            return DispatchStatus::StopPropagation;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let popup_id = target.document_owner.popup_id();
        if !self.ensure_lightweight_popup_execution_context(scope, popup_id) {
            return DispatchStatus::StopPropagation;
        }
        let previous = enter_lightweight_popup_event_dispatch(scope, popup_id);
        let previous_message_source = self.enter_window_message_source_scope(
            super::PendingWindowMessageEndpoint::LightweightPopup(popup_id),
        );
        let error_arguments = (event_type.is_type("error"))
            .then(|| crate::context_bootstrap::error_event_handler_arguments(scope, event))
            .flatten();
        let ordinary_arguments = [event.into()];
        let handler_arguments = error_arguments
            .as_ref()
            .map_or(ordinary_arguments.as_slice(), |values| values.as_slice());
        let handler_type = if error_arguments.is_some() {
            crate::context_bootstrap::EventHandlerType::OnErrorEventHandler
        } else {
            crate::context_bootstrap::EventHandlerType::EventHandler
        };
        // The DOM dispatcher owns target, phase, path and cleanup. Invoke only
        // this Window's listener phase without starting a second dispatch.
        crate::context_bootstrap::invoke_simple_event_target_listeners(
            scope,
            window,
            event_type,
            event,
            filter,
            handler_arguments,
            handler_type,
            None,
        );
        self.restore_window_message_source_scope(previous_message_source);
        restore_lightweight_popup_event_dispatch(scope, previous);
        if self.popup_window_event_target_is_current(target) {
            event_dispatch_status(scope, event)
        } else {
            DispatchStatus::StopPropagation
        }
    }

    pub(crate) fn dispatch_lightweight_popup_window_event<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        event_type: &str,
        event: v8::Local<'s, v8::Object>,
    ) -> bool {
        self.dispatch_lightweight_popup_window_event_with_original_target(
            scope, popup_id, event_type, event, None,
        )
    }

    fn dispatch_lightweight_popup_window_event_with_original_target<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        event_type: &str,
        event: v8::Local<'s, v8::Object>,
        original_target: Option<v8::Local<'s, v8::Object>>,
    ) -> bool {
        let Some(window) = self.lightweight_popup_window(scope, popup_id) else {
            return true;
        };
        let Some(context) = window.get_creation_context(scope) else {
            return true;
        };
        let context = v8::Global::new(scope, context);
        let original_target = v8::Global::new(scope, original_target.unwrap_or(window));
        let window = v8::Global::new(scope, window);
        let event = v8::Global::new(scope, event);
        let context = v8::Local::new(scope, &context);
        let popup_scope = &mut v8::ContextScope::new(scope, context);
        let window = v8::Local::new(popup_scope, &window);
        let original_target = v8::Local::new(popup_scope, &original_target);
        let event = v8::Local::new(popup_scope, &event);
        if !self.ensure_lightweight_popup_execution_context(popup_scope, popup_id) {
            return true;
        }
        let previous = enter_lightweight_popup_event_dispatch(popup_scope, popup_id);
        let previous_message_source = self.enter_window_message_source_scope(
            super::PendingWindowMessageEndpoint::LightweightPopup(popup_id),
        );
        let allows_default = dispatch_simple_event_target_event_with_original_target(
            popup_scope,
            window,
            original_target,
            event_type,
            event,
        );
        self.restore_window_message_source_scope(previous_message_source);
        restore_lightweight_popup_event_dispatch(popup_scope, previous);
        allows_default
    }

    pub(crate) fn dispatch_lightweight_popup_content_security_policy_violation_event_best_effort<
        's,
    >(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        violation: &crate::document_runtime::DocumentContentSecurityPolicyViolation,
    ) {
        self.dispatch_lightweight_popup_content_security_policy_violation_event_with_reporting(
            scope, popup_id, violation, true,
        );
    }

    pub(crate) fn dispatch_lightweight_popup_content_security_policy_violation_event_without_report_best_effort<
        's,
    >(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        violation: &crate::document_runtime::DocumentContentSecurityPolicyViolation,
    ) {
        self.dispatch_lightweight_popup_content_security_policy_violation_event_with_reporting(
            scope, popup_id, violation, false,
        );
    }

    fn dispatch_lightweight_popup_content_security_policy_violation_event_with_reporting<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        violation: &crate::document_runtime::DocumentContentSecurityPolicyViolation,
        send_report: bool,
    ) {
        let Some(window) = self.lightweight_popup_window(scope, popup_id) else {
            return;
        };
        let metadata = self
            .document_csp_violation_metadata_for_owner(super::OwnerDispatchScope::LightweightPopup(
                popup_id,
            ))
            .unwrap_or_default();
        let fields = metadata.event_fields(violation);
        if send_report {
            let Some(document_owner) = self.current_lightweight_popup_document_owner(popup_id)
            else {
                tracing::debug!(popup_id, "discarded CSP report for retired popup document");
                return;
            };
            crate::network_host::send_content_security_policy_reports_for_lightweight_popup(
                scope,
                self,
                popup_id,
                document_owner,
                &fields,
                &violation.report_uri_endpoints,
                &violation.report_to_endpoints,
            );
        }
        match create_content_security_policy_violation_event(
            scope,
            window.into(),
            window.into(),
            &fields,
        ) {
            Ok(event) => {
                self.dispatch_lightweight_popup_window_event(
                    scope,
                    popup_id,
                    "securitypolicyviolation",
                    event,
                );
            }
            Err(error) => {
                tracing::error!(
                    popup_id,
                    blocked_uri = violation.blocked_uri.as_str(),
                    message = error.to_string().as_str(),
                    "lightweight popup securitypolicyviolation dispatch failed"
                );
            }
        }
    }

    pub(crate) fn dispatch_lightweight_popup_load_event(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
    ) -> bool {
        let window = self
            .lightweight_popup_window(scope, popup_id)
            .expect("authorized popup load event must retain its WindowProxy");
        let Some(document) = self.lightweight_popup_document_wrapper(scope, popup_id) else {
            // A failed initial network navigation can settle before this
            // lightweight popup has materialized a Document. There is no
            // Document to load; the inherited getter may expose the opener's.
            return false;
        };
        if !self.dispatch_svg_document_load_events(
            scope,
            super::OwnerDispatchScope::LightweightPopup(popup_id),
        ) {
            return false;
        }
        let context = window
            .get_creation_context(scope)
            .unwrap_or_else(|| scope.get_current_context());
        let scope = &mut v8::ContextScope::new(scope, context);
        let event = construct_original_event(scope, "load")
            .expect("authorized popup load event must materialize its Event");
        self.dispatch_lightweight_popup_window_event_with_original_target(
            scope,
            popup_id,
            "load",
            event,
            Some(document),
        );
        true
    }

    pub(crate) fn dispatch_lightweight_popup_pageshow_event(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
    ) {
        let Some(window) = self.lightweight_popup_window(scope, popup_id) else {
            return;
        };
        let Some(document) = self.lightweight_popup_document_wrapper(scope, popup_id) else {
            return;
        };
        let context = window
            .get_creation_context(scope)
            .unwrap_or_else(|| scope.get_current_context());
        let scope = &mut v8::ContextScope::new(scope, context);
        if let Some(event) = construct_original_page_transition_event(scope, "pageshow", false) {
            self.dispatch_lightweight_popup_window_event_with_original_target(
                scope,
                popup_id,
                "pageshow",
                event,
                Some(document),
            );
        }
    }

    fn install_lightweight_popup_document_projection<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        window: v8::Local<'s, v8::Object>,
        source: LightweightPopupDocumentProjectionSource<'_>,
    ) -> Option<LightweightPopupDocumentProjectionApplication> {
        let context = self
            .ensure_popup_default_context(scope, source.task.popup_id())
            .ok()?;
        let scope = &mut v8::ContextScope::new(scope, context);
        with_lightweight_popup_scope(scope, source.task.popup_id(), |scope| {
            self.install_lightweight_popup_document_projection_in_owner(scope, window, source)
        })
    }

    fn install_lightweight_popup_document_projection_in_owner<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        window: v8::Local<'s, v8::Object>,
        source: LightweightPopupDocumentProjectionSource<'_>,
    ) -> Option<LightweightPopupDocumentProjectionApplication> {
        let popup_id = source.task.popup_id();
        let use_live_parser = !crate::dom_parser::browsing_context_document_uses_xml_parser(
            source.document_url,
            source.content_type,
        ) && !source
            .content_type
            .is_some_and(moli_web_mime::is_text_document_mime);
        let document = if use_live_parser {
            let scripting_enabled = self.lightweight_popup_scripting_enabled(popup_id);
            let handle = self
                .dom_host_mut()
                .create_detached_html_document_with_url_and_scripting(
                    source.document_url.clone(),
                    scripting_enabled,
                );
            self.dom_host_mut()
                .set_document_allow_declarative_shadow_roots_for_handle(handle, true);
            if let Some(content_type) = source.content_type {
                self.set_dom_document_content_type_for_handle(handle, content_type);
            }
            if let Some(character_set) = source.character_set {
                self.dom_host_mut()
                    .set_document_character_set_for_handle(handle, character_set);
            }
            unsafe { &*self.document_runtime }.initialize_inherited_meta_content_security_policies(
                handle,
                &source
                    .policy_container
                    .inherited_meta_content_security_policies,
            );
            crate::util::node_wrapper_from_handle(scope, handle)?
        } else {
            crate::dom_parser::parse_browsing_context_document_projection_from_source(
                scope,
                source.document_url.clone(),
                source.markup,
                source.content_type,
                source.character_set,
                crate::parser::HtmlParser::with_scripting_enabled(
                    self.lightweight_popup_scripting_enabled(popup_id),
                ),
                &source
                    .policy_container
                    .inherited_meta_content_security_policies,
            )?
        };
        let host_ptr = self as *mut PageScriptHost;
        let document_base_url = lightweight_popup_parsed_document_base_url(
            host_ptr,
            scope,
            document,
            source.document_url,
        );
        if let Some(document_record) = self.lightweight_popup_document_record_mut(popup_id) {
            document_record.state.base_url = document_base_url.clone();
        }
        // The committed record owns the navigation-derived referrer. The
        // response policy container only carries response-derived policy and
        // can still have an empty referrer here.
        let document_referrer = self
            .lightweight_popup_document_record(popup_id)
            .map(|document| document.state.policy_container.document_referrer.clone())
            .unwrap_or_default();
        sync_lightweight_popup_document_window_slots(scope, document, window, &document_referrer);
        self.forget_lightweight_popup_document_handle(popup_id);
        let document_handle =
            self.remember_lightweight_popup_document_handle(scope, popup_id, document);
        if let Some(document_handle) = document_handle {
            self.dom_host_mut()
                .set_document_source_response_status_for_handle(
                    document_handle,
                    source.response_status,
                );
            let _ = crate::context_bootstrap::install_css_runtime_state_for_document(
                scope,
                window,
                Some(document_handle),
            );
            install_lightweight_popup_get_computed_style(scope, window);
        }
        let _ =
            self.set_lightweight_popup_document_wrapper(popup_id, v8::Global::new(scope, document));
        if let Some(document_handle) = document_handle {
            self.set_dom_document_ready_state_for_handle(
                document_handle,
                crate::dom::native::DocumentReadyState::Loading,
            );
            self.lightweight_popup_document_record_mut(popup_id)
                .expect("installed popup parser must retain its Document")
                .dom_content_loaded = PopupDomContentLoadedState::Parsing;
        }
        crate::network_host::start_document_response_links(
            scope,
            self,
            super::WindowDocumentTaskTarget::new(
                super::WindowDocumentOwner::LightweightPopup(source.task.document_owner()),
                super::OwnerDispatchScope::LightweightPopup(popup_id),
            ),
            source.response_links,
        );
        if !self.lightweight_popup_committed_navigation_task_is_current(source.task) {
            return None;
        }
        let script_advance = if use_live_parser {
            self.start_lightweight_popup_document_parser(
                scope,
                source.task,
                document_handle?,
                source.markup,
            )
        } else {
            self.execute_lightweight_popup_document_scripts(
                scope,
                source.task,
                document_handle,
                source.policy_container.sandbox.allows_scripts,
                &source.policy_container.response_content_security_policies,
                &source
                    .policy_container
                    .response_content_security_report_only_policies,
                &source.policy_container.content_security_reporting_endpoints,
            )
        };
        let (body_activity, classic_script_load_pending) = match script_advance {
            LightweightPopupClassicScriptAdvance::Completed(activity) => (activity, false),
            LightweightPopupClassicScriptAdvance::Pending(activity) => (activity, true),
        };
        Some(LightweightPopupDocumentProjectionApplication {
            document_handle,
            body_activity,
            classic_script_load_pending,
        })
    }

    pub(super) fn execute_lightweight_popup_dynamic_inline_classic_script_on_current_stack(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
        owner_document_handle: DomHandle,
        script: DomHandle,
        source: String,
        fetch_metadata: crate::planning::ScriptFetchMetadata,
    ) -> Result<()> {
        let Some(owner) = self.current_lightweight_popup_document_owner(popup_id) else {
            return Ok(());
        };
        if self.lightweight_popup_document_handle(popup_id) != Some(owner_document_handle)
            || self.dom_host().owner_document_handle(script) != Some(owner_document_handle)
        {
            return Ok(());
        }
        // Preparation is synchronous even before the initial empty popup's
        // load task. Commit before CSP/Trusted Types or author code can reenter.
        self.mark_child_document_native_script_already_started(script);
        let Some(source) = crate::native_bridge::element::inline_script_source_for_execution(
            scope,
            self as *mut PageScriptHost,
            script,
            &source,
            crate::content_security_policy::ContentSecurityPolicyScriptElementRequest {
                nonce: fetch_metadata.nonce.as_deref(),
                integrity: fetch_metadata.integrity.as_deref(),
                parser_inserted: false,
            },
        ) else {
            return Ok(());
        };
        if !self.lightweight_popup_document_owner_is_current(owner)
            || self.dom_host().owner_document_handle(script) != Some(owner_document_handle)
        {
            return Ok(());
        }
        let Some(window) = self.lightweight_popup_window(scope, popup_id) else {
            return Ok(());
        };
        let Some(document) = self
            .lightweight_popup_document_record(popup_id)
            .and_then(|record| record.wrapper.as_ref())
            .map(|wrapper| v8::Local::new(scope, wrapper))
        else {
            return Ok(());
        };
        let current_script = crate::native_bridge::document::detached_native_object_for_handle(
            scope,
            self as *mut PageScriptHost,
            script,
        );
        self.execute_lightweight_popup_window_script_source(
            scope,
            popup_id,
            owner,
            window,
            document,
            current_script,
            &source,
        )
    }

    fn execute_lightweight_popup_document_scripts(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        task: LightweightPopupNavigationTaskToken,
        document_handle: Option<DomHandle>,
        scripting_enabled: bool,
        response_content_security_policies: &[ContentSecurityPolicy],
        response_content_security_report_only_policies: &[ContentSecurityPolicy],
        response_content_security_reporting_endpoints:
            &crate::content_security_policy::ContentSecurityPolicyReportingEndpoints,
    ) -> LightweightPopupClassicScriptAdvance {
        let Some(document_handle) = document_handle else {
            return LightweightPopupClassicScriptAdvance::Completed(
                PopupDocumentLoadBodyActivity::NoPageCodeOrEventDispatch,
            );
        };
        let Some(document) = self.lightweight_popup_document_record(task.popup_id()) else {
            return LightweightPopupClassicScriptAdvance::Completed(
                PopupDocumentLoadBodyActivity::NoPageCodeOrEventDispatch,
            );
        };
        // Register body/frameset handlers when execution reaches the element,
        // after head scripts and before scripts within its subtree. Keeping
        // these steps in the continuation also preserves listener order across
        // a parser-blocking external script load.
        let mut parser_steps = Vec::new();
        let mut stack = vec![document_handle];
        while let Some(handle) = stack.pop() {
            let Some(node) = self.dom_host().node(handle) else {
                continue;
            };
            if node.is_script_element() && scripting_enabled {
                parser_steps.push(LightweightPopupParserStep::Script(handle));
            } else if node.is_html_element_named("body") || node.is_html_element_named("frameset") {
                parser_steps.push(LightweightPopupParserStep::WindowEventHandlers(handle));
            }
            stack.extend(self.dom_host().child_handles_reversed(handle));
            if let Some(shadow_root) = self.dom_host().shadow_root_handle(handle) {
                stack.push(shadow_root);
            }
        }
        let continuation = LightweightPopupClassicScriptContinuation {
            task,
            document_handle,
            document_url: document.url.clone(),
            stream_script: None,
            parser_steps,
            next_step_index: 0,
            response_content_security_policies: response_content_security_policies.to_vec(),
            response_content_security_report_only_policies:
                response_content_security_report_only_policies.to_vec(),
            response_content_security_reporting_endpoints:
                response_content_security_reporting_endpoints.clone(),
        };
        self.advance_lightweight_popup_classic_scripts(
            scope,
            continuation,
            PopupDocumentLoadBodyActivity::NoPageCodeOrEventDispatch,
        )
    }

    fn advance_lightweight_popup_classic_scripts(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        mut continuation: LightweightPopupClassicScriptContinuation,
        mut body_activity: PopupDocumentLoadBodyActivity,
    ) -> LightweightPopupClassicScriptAdvance {
        let task = continuation.task;
        let popup_id = task.popup_id();
        while let Some(&step) = continuation.parser_steps.get(continuation.next_step_index) {
            continuation.next_step_index += 1;
            if !self.lightweight_popup_committed_navigation_task_is_current(task) {
                return LightweightPopupClassicScriptAdvance::Completed(body_activity);
            }
            let script = match step {
                LightweightPopupParserStep::Script(script) => script,
                LightweightPopupParserStep::WindowEventHandlers(handle) => {
                    crate::native_bridge::element::initialize_parser_inserted_event_handlers(
                        scope,
                        self as *mut PageScriptHost,
                        handle,
                    );
                    continue;
                }
            };
            if continuation.stream_script.is_none()
                && self
                    .dom_host()
                    .node(script)
                    .and_then(crate::dom::native::Node::as_element)
                    .is_some_and(|element| element.script_already_started())
            {
                continue;
            }
            let script_type = self
                .child_document_native_script_attribute(script, "type")
                .unwrap_or_default();
            if continuation.stream_script.is_none()
                && !script_type.is_empty()
                && !script_type.eq_ignore_ascii_case("text/javascript")
                && !script_type.eq_ignore_ascii_case("application/javascript")
            {
                continue;
            }

            let script_src = match continuation
                .stream_script
                .as_ref()
                .map(|(_, prepared)| prepared)
            {
                Some(prepared) => {
                    matches!(prepared.source, crate::planning::ScriptSource::External)
                        .then(|| prepared.url.to_string())
                }
                None => self.child_document_native_script_attribute(script, "src"),
            };
            let source = if let Some(src) = script_src.as_deref() {
                if src.is_empty() {
                    continue;
                }
                let base_url = self
                    .lightweight_popup_document_record(popup_id)
                    .map(|document| &document.state.base_url)
                    .unwrap_or(&continuation.document_url);
                let Some(script_url) = continuation
                    .stream_script
                    .as_ref()
                    .map(|(_, script)| script.url.clone())
                    .or_else(|| Url::options().base_url(Some(base_url)).parse(src).ok())
                else {
                    continue;
                };
                if let Some(violation) = unsafe { &*self.document_runtime }
                    .script_element_request_csp_report_only_violation_for_document(
                        &continuation.document_url,
                        &continuation.response_content_security_report_only_policies,
                        &continuation.response_content_security_reporting_endpoints,
                        &script_url,
                    )
                {
                    body_activity = PopupDocumentLoadBodyActivity::PageCodeOrEventDispatchAttempted;
                    self.dispatch_lightweight_popup_content_security_policy_violation_event_best_effort(
                        scope, popup_id, &violation,
                    );
                    if !self.lightweight_popup_committed_navigation_task_is_current(task) {
                        return LightweightPopupClassicScriptAdvance::Completed(body_activity);
                    }
                }
                if let Some(violation) = unsafe { &*self.document_runtime }
                    .script_element_request_csp_violation_for_document(
                        Some(continuation.document_handle),
                        &continuation.document_url,
                        &continuation.response_content_security_policies,
                        &continuation.response_content_security_reporting_endpoints,
                        &script_url,
                    )
                {
                    tracing::debug!(
                        popup_id,
                        url = %continuation.document_url,
                        blocked_uri = violation.blocked_uri.as_str(),
                        policy = violation.original_policy.as_str(),
                        "lightweight popup external script blocked by CSP"
                    );
                    continue;
                }
                self.mark_child_document_native_script_already_started(script);
                if continuation.stream_script.is_none()
                    && let Some(source) =
                        self.materialize_local_lightweight_popup_script_source(&script_url)
                {
                    source
                } else {
                    let Some((loader, request)) = self
                        .prepare_lightweight_popup_classic_script_load(&continuation, &script_url)
                    else {
                        continue;
                    };
                    self.start_lightweight_popup_classic_script_load(
                        continuation,
                        script,
                        script_url,
                        loader,
                        request,
                    );
                    return LightweightPopupClassicScriptAdvance::Pending(body_activity);
                }
            } else if let Some((_, prepared)) = &continuation.stream_script {
                let crate::planning::ScriptSource::Inline(source) = &prepared.source else {
                    continue;
                };
                let Some(source) =
                    crate::native_bridge::element::inline_script_source_for_execution(
                        scope,
                        self as *mut PageScriptHost,
                        script,
                        source,
                        crate::content_security_policy::ContentSecurityPolicyScriptElementRequest {
                            nonce: prepared.fetch_metadata.nonce.as_deref(),
                            integrity: prepared.fetch_metadata.integrity.as_deref(),
                            parser_inserted: true,
                        },
                    )
                else {
                    continue;
                };
                source
            } else {
                self.child_document_native_script_text_content(script)
            };

            if source.trim().is_empty() {
                continue;
            }
            if script_src.is_none()
                && continuation.stream_script.is_none()
                && let Some(violation) = unsafe { &*self.document_runtime }
                    .inline_script_csp_report_only_violation_for_document(
                        &continuation.document_url,
                        &continuation.response_content_security_report_only_policies,
                        &continuation.response_content_security_reporting_endpoints,
                    )
            {
                body_activity = PopupDocumentLoadBodyActivity::PageCodeOrEventDispatchAttempted;
                self.dispatch_lightweight_popup_content_security_policy_violation_event_best_effort(
                    scope, popup_id, &violation,
                );
                if !self.lightweight_popup_committed_navigation_task_is_current(task) {
                    return LightweightPopupClassicScriptAdvance::Completed(body_activity);
                }
            }
            if script_src.is_none()
                && continuation.stream_script.is_none()
                && let Some(violation) = unsafe { &*self.document_runtime }
                    .inline_script_csp_violation_for_document(
                        Some(continuation.document_handle),
                        &continuation.document_url,
                        &continuation.response_content_security_policies,
                        &continuation.response_content_security_reporting_endpoints,
                    )
            {
                tracing::debug!(
                    popup_id,
                    url = %continuation.document_url,
                    blocked_uri = violation.blocked_uri.as_str(),
                    policy = violation.original_policy.as_str(),
                    "lightweight popup inline script blocked by CSP"
                );
                continue;
            }
            if !self.lightweight_popup_committed_navigation_task_is_current(task) {
                return LightweightPopupClassicScriptAdvance::Completed(body_activity);
            }
            self.mark_child_document_native_script_already_started(script);
            body_activity = PopupDocumentLoadBodyActivity::PageCodeOrEventDispatchAttempted;
            self.execute_lightweight_popup_classic_script_source(
                scope,
                task,
                script,
                &continuation.document_url,
                &source,
                continuation.stream_script.as_ref().map(|(mode, _)| *mode),
            );
        }
        LightweightPopupClassicScriptAdvance::Completed(body_activity)
    }

    fn execute_lightweight_popup_classic_script_source(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        task: LightweightPopupNavigationTaskToken,
        script: DomHandle,
        document_url: &Url,
        source: &str,
        stream_mode: Option<PopupStreamScriptMode>,
    ) {
        let popup_id = task.popup_id();
        let insertion = (stream_mode == Some(PopupStreamScriptMode::Blocking))
            .then(|| self.popup_document_stream_insertion(popup_id))
            .flatten();
        let _nesting = insertion
            .as_ref()
            .map(|insertion| insertion.control_handle().enter_parser_script_nesting());
        let _input = insertion
            .as_ref()
            .map(|insertion| insertion.enter_script_input_context());
        let _ignore_writes = stream_mode
            .filter(|mode| *mode != PopupStreamScriptMode::Blocking)
            .and_then(|_| self.lightweight_popup_document_handle(popup_id))
            .map(|document| self.enter_ignore_destructive_writes(document));
        let Some(window) = self.lightweight_popup_window(scope, popup_id) else {
            return;
        };
        let Some(document) = self
            .lightweight_popup_document_record(popup_id)
            .and_then(|record| record.wrapper.as_ref())
            .map(|wrapper| v8::Local::new(scope, wrapper))
        else {
            return;
        };
        let current_script = crate::native_bridge::document::detached_native_object_for_handle(
            scope,
            self as *mut PageScriptHost,
            script,
        );
        if let Err(error) = self.execute_lightweight_popup_window_script_source(
            scope,
            popup_id,
            task.document_owner(),
            window,
            document,
            current_script,
            source,
        ) {
            tracing::debug!(
                popup_id,
                url = %document_url,
                error = %error,
                "lightweight popup script execution failed"
            );
        }
    }

    fn child_document_native_script_attribute(
        &self,
        script: DomHandle,
        name: &str,
    ) -> Option<String> {
        self.dom_host()
            .node(script)
            .and_then(crate::dom::native::Node::as_element)
            .and_then(|element| {
                let normalized_name = element.normalized_attribute_name(name);
                element.attribute(&normalized_name).map(str::to_owned)
            })
    }

    fn child_document_native_script_text_content(&self, script: DomHandle) -> String {
        self.dom_host().text_content(script).unwrap_or_default()
    }

    fn mark_child_document_native_script_already_started(&mut self, script: DomHandle) {
        let _ = self.dom_host_mut().set_script_already_started(script, true);
    }

    fn materialize_local_lightweight_popup_script_source(&self, url: &Url) -> Option<String> {
        match url.scheme() {
            "http" | "https" => None,
            "blob" => {
                let (body, _) = crate::blob::object_url_body_and_type(url.as_str())?;
                Some(body)
            }
            _ => None,
        }
    }

    fn prepare_lightweight_popup_classic_script_load(
        &self,
        continuation: &LightweightPopupClassicScriptContinuation,
        script_url: &Url,
    ) -> Option<(crate::network::context::DocumentResourceLoader, Request)> {
        let task = continuation.task;
        if !self.lightweight_popup_committed_navigation_task_is_current(task) {
            return None;
        }
        let loader = self.document_resource_loader_for_window_owner(
            super::WindowDocumentOwner::LightweightPopup(task.document_owner()),
        )?;
        let request = Request::new("GET", script_url.as_str(), None, vec![])
            .ok()?
            .with_page_network_policy()
            .with_initiator_url(&continuation.document_url)
            .with_request_origin(moli_url::WebOrigin::from_url(&continuation.document_url))
            .with_script_fetch_metadata(Default::default());
        Some((loader, request))
    }

    fn start_lightweight_popup_classic_script_load(
        &mut self,
        continuation: LightweightPopupClassicScriptContinuation,
        script_handle: DomHandle,
        script_url: Url,
        loader: crate::network::context::DocumentResourceLoader,
        request: Request,
    ) {
        let task = continuation.task;
        let local_source = continuation
            .stream_script
            .as_ref()
            .and_then(|_| self.materialize_local_lightweight_popup_script_source(&script_url));
        let load_id = self.next_lightweight_popup_classic_script_load_id;
        self.next_lightweight_popup_classic_script_load_id = self
            .next_lightweight_popup_classic_script_load_id
            .wrapping_add(1);
        let target = LightweightPopupClassicScriptFetchTarget::new(load_id, task);
        let cancel_handle = moli_fetch::FetchCancelHandle::new();
        self.pending_lightweight_popup_classic_script_loads.insert(
            load_id,
            PendingLightweightPopupClassicScriptLoad {
                target,
                script_handle,
                request_url: script_url.clone(),
                continuation,
                cancel_handle: cancel_handle.clone(),
            },
        );

        let request_client = loader.request_client().clone();
        let completion_tx = self.resource_completion_tx.clone();
        loader.spawn_resource_task(async move {
            let result = async {
                if let Some(source) = local_source {
                    return Ok(LoadedChildScriptSource {
                        final_url: script_url.clone(),
                        redirected: false,
                        source,
                    });
                }
                let response = request_client
                    .fetch_text_stream_with_cancel(request, cancel_handle)
                    .await
                    .map_err(|error| {
                        format!("failed to fetch popup script `{script_url}`: {error}")
                    })?;
                moli_fetch::ensure_http_status_success(
                    response.final_url.as_str(),
                    response.status,
                    false,
                )
                .map_err(|error| error.to_string())?;
                let (head, source) = response.into_text_parts();
                Ok(LoadedChildScriptSource {
                    final_url: head.final_url,
                    redirected: head.redirected,
                    source,
                })
            }
            .await;
            let _ = completion_tx
                .send_popup_classic_script(PopupClassicScriptLoadCompletion::new(target, result));
        });
    }

    pub(crate) fn apply_lightweight_popup_classic_script_load_completion(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        completion: PopupClassicScriptLoadCompletion,
    ) -> PopupClassicScriptLoadApplication {
        let target = completion.target();
        let Some(pending) = self
            .pending_lightweight_popup_classic_script_loads
            .get(&target.load_id())
        else {
            return PopupClassicScriptLoadApplication::NotApplied;
        };
        if pending.target != target
            || !self.lightweight_popup_committed_navigation_task_is_current(target.task())
        {
            return PopupClassicScriptLoadApplication::NotApplied;
        }
        let pending = self
            .pending_lightweight_popup_classic_script_loads
            .remove(&target.load_id())
            .expect("authorized popup script terminal must retain its exact pending load");
        let mut body_activity = PopupDocumentLoadBodyActivity::NoPageCodeOrEventDispatch;
        let task = pending.continuation.task;
        let popup_id = task.popup_id();
        let stream_mode = pending
            .continuation
            .stream_script
            .as_ref()
            .map(|(mode, _)| *mode);
        if let Some(mode) = stream_mode
            && !self.prepare_popup_document_stream_script_resume(task, mode)
        {
            return PopupClassicScriptLoadApplication::NotApplied;
        }

        match completion.result {
            Ok(fetched_source) => {
                let (blocked, csp_event_attempted) = self
                    .lightweight_popup_script_redirect_final_url_blocked_by_csp(
                        scope,
                        popup_id,
                        Some(pending.continuation.document_handle),
                        &pending.continuation.document_url,
                        &pending.continuation.response_content_security_policies,
                        &pending
                            .continuation
                            .response_content_security_report_only_policies,
                        &pending
                            .continuation
                            .response_content_security_reporting_endpoints,
                        &fetched_source,
                    );
                if csp_event_attempted {
                    body_activity = PopupDocumentLoadBodyActivity::PageCodeOrEventDispatchAttempted;
                }
                if !blocked
                    && !fetched_source.source.trim().is_empty()
                    && self.lightweight_popup_committed_navigation_task_is_current(task)
                {
                    body_activity = PopupDocumentLoadBodyActivity::PageCodeOrEventDispatchAttempted;
                    self.execute_lightweight_popup_classic_script_source(
                        scope,
                        task,
                        pending.script_handle,
                        &pending.continuation.document_url,
                        &fetched_source.source,
                        stream_mode,
                    );
                }
            }
            Err(error) => {
                tracing::debug!(
                    popup_id,
                    url = %pending.request_url,
                    error,
                    "lightweight popup external script load failed"
                );
            }
        }

        if let Some(mode) = stream_mode {
            let activity = self.resume_popup_document_stream_script(scope, task, mode);
            if activity == PopupDocumentLoadBodyActivity::PageCodeOrEventDispatchAttempted {
                body_activity = activity;
            }
            let parser_completion = self.complete_lightweight_popup_document_parser(scope, task);
            if parser_completion.is_some() {
                self.finish_service_worker_clients_open_window_popup(task.document_owner());
            }
            return PopupClassicScriptLoadApplication::Applied {
                body_activity,
                parser_completion,
            };
        }
        if !self.lightweight_popup_committed_navigation_task_is_current(task) {
            return PopupClassicScriptLoadApplication::Applied {
                body_activity,
                parser_completion: None,
            };
        }
        match self.advance_lightweight_popup_classic_scripts(
            scope,
            pending.continuation,
            body_activity,
        ) {
            LightweightPopupClassicScriptAdvance::Pending(activity) => {
                PopupClassicScriptLoadApplication::Applied {
                    body_activity: activity,
                    parser_completion: None,
                }
            }
            LightweightPopupClassicScriptAdvance::Completed(activity) => {
                let mut parser_completion = None;
                if self.lightweight_popup_committed_navigation_task_is_current(task) {
                    if let Some(document_handle) = self.lightweight_popup_document_handle(popup_id)
                    {
                        self.sync_child_browsing_context_subtree(scope, document_handle);
                    }
                    if self.lightweight_popup_committed_navigation_task_is_current(task) {
                        parser_completion = self.prepare_lightweight_popup_parser_completion(task);
                        if parser_completion.is_none() {
                            self.queue_lightweight_popup_load_event(task);
                        }
                        self.finish_service_worker_clients_open_window_popup(task.document_owner());
                    }
                }
                PopupClassicScriptLoadApplication::Applied {
                    body_activity: activity,
                    parser_completion,
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lightweight_popup_script_redirect_final_url_blocked_by_csp(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
        document_handle: Option<crate::document_runtime::DomHandle>,
        document_url: &Url,
        response_content_security_policies: &[ContentSecurityPolicy],
        response_content_security_report_only_policies: &[ContentSecurityPolicy],
        response_content_security_reporting_endpoints:
            &crate::content_security_policy::ContentSecurityPolicyReportingEndpoints,
        fetched_source: &LoadedChildScriptSource,
    ) -> (bool, bool) {
        if !fetched_source.redirected {
            return (false, false);
        }
        let mut event_dispatch_attempted = false;
        let redirect_status =
            crate::content_security_policy::ContentSecurityPolicyRedirectStatus::FollowedRedirect;
        if let Some(violation) = unsafe { &*self.document_runtime }
            .script_element_request_csp_report_only_violation_for_document_with_redirect_status(
                document_url,
                response_content_security_report_only_policies,
                response_content_security_reporting_endpoints,
                &fetched_source.final_url,
                redirect_status,
                None,
            )
        {
            event_dispatch_attempted = true;
            self.dispatch_lightweight_popup_content_security_policy_violation_event_best_effort(
                scope, popup_id, &violation,
            );
        }
        if let Some(violation) = unsafe { &*self.document_runtime }
            .script_element_request_csp_violation_for_document_with_redirect_status(
                document_handle,
                document_url,
                response_content_security_policies,
                response_content_security_reporting_endpoints,
                &fetched_source.final_url,
                redirect_status,
                None,
            )
        {
            event_dispatch_attempted = true;
            tracing::debug!(
                popup_id,
                url = %document_url,
                blocked_uri = violation.blocked_uri.as_str(),
                policy = violation.original_policy.as_str(),
                "lightweight popup external script redirect final URL blocked by CSP"
            );
            self.dispatch_lightweight_popup_content_security_policy_violation_event_best_effort(
                scope, popup_id, &violation,
            );
            return (true, event_dispatch_attempted);
        }
        (false, event_dispatch_attempted)
    }

    fn execute_lightweight_popup_window_script_source<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        script_document_owner: LightweightPopupDocumentOwner,
        window: v8::Local<'s, v8::Object>,
        document: v8::Local<'s, v8::Object>,
        current_script: Option<v8::Local<'s, v8::Object>>,
        source: &str,
    ) -> Result<()> {
        let Some(context) = window.get_creation_context(scope) else {
            anyhow::bail!("popup window has no creation context");
        };
        let context = v8::Global::new(scope, context);
        let window = v8::Global::new(scope, window);
        let document = v8::Global::new(scope, document);
        let current_script = current_script.map(|script| v8::Global::new(scope, script));
        let context = v8::Local::new(scope, &context);
        let popup_scope = &mut v8::ContextScope::new(scope, context);
        let window = v8::Local::new(popup_scope, &window);
        let document = v8::Local::new(popup_scope, &document);
        let current_script = current_script
            .as_ref()
            .map(|script| v8::Local::new(popup_scope, script));
        if !self.ensure_lightweight_popup_execution_context(popup_scope, popup_id) {
            anyhow::bail!("popup execution context owner is not current");
        }
        self.execute_lightweight_popup_window_script_source_in_context(
            popup_scope,
            popup_id,
            script_document_owner,
            window,
            document,
            current_script,
            source,
        )
    }

    fn execute_lightweight_popup_window_script_source_in_context<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        script_document_owner: LightweightPopupDocumentOwner,
        window: v8::Local<'s, v8::Object>,
        document: v8::Local<'s, v8::Object>,
        current_script: Option<v8::Local<'s, v8::Object>>,
        source: &str,
    ) -> Result<()> {
        with_lightweight_popup_scope(scope, popup_id, |scope| {
            self.execute_lightweight_popup_window_script_source_in_context_in_owner(
                scope,
                popup_id,
                script_document_owner,
                window,
                document,
                current_script,
                source,
            )
        })
    }

    fn execute_lightweight_popup_window_script_source_in_context_in_owner<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        script_document_owner: LightweightPopupDocumentOwner,
        window: v8::Local<'s, v8::Object>,
        document: v8::Local<'s, v8::Object>,
        current_script: Option<v8::Local<'s, v8::Object>>,
        source: &str,
    ) -> Result<()> {
        if !self.lightweight_popup_document_owner_is_current(script_document_owner) {
            anyhow::bail!("popup script document owner is no longer current");
        }
        let current_script = current_script
            .map(|script| script.into())
            .unwrap_or_else(|| v8::null(scope).into());
        let scope_bindings = ObjectLiteralDeclaration::bind(scope).into_object();
        if let Some(document) = self
            .lightweight_popup_document_record(popup_id)
            .filter(|document| document.owner == script_document_owner)
        {
            for (name, value) in &document.script_globals {
                set_object_value(scope, scope_bindings, name, v8::Local::new(scope, value));
            }
        }
        let exported_global_names = child_script_declared_global_names(source);
        let exported_global_names_for_persist = exported_global_names.clone();
        let predeclared_globals = exported_global_names
            .iter()
            .map(|name| format!("var {name};"))
            .collect::<Vec<_>>()
            .join("");
        let exported_globals = exported_global_names
        .into_iter()
        .map(|name| {
            format!(
                "{{\
                    let __moliExportedValue = typeof {name} !== 'undefined' ? {name} : window[{name:?}];\
                    if (typeof __moliExportedValue !== 'undefined') {{ {name} = __moliExportedValue; __scope[{name:?}] = __moliExportedValue; window[{name:?}] = __moliExportedValue; }}\
                }}"
            )
        })
        .collect::<Vec<_>>()
        .join("");
        let wrapped_source = format!(
            "(function(__scope, window, document, currentScript, __moliNativeEnterActivePopup, __moliNativeRestoreActivePopup) {{\
            const __prevCurrentScript = document.currentScript ?? null;\
            const __previousActivePopupForScript = __moliNativeEnterActivePopup();\
            try {{\
                Object.defineProperty(document, 'currentScript', {{ configurable: true, enumerable: false, writable: true, value: currentScript }});\
                if (!('onload' in window)) {{ window.onload = null; }}\
                with (__scope) {{\
                    with (window) {{\
                        {predeclared_globals}\ntry {{\n{source}\n{exported_globals}\n}} finally {{\n{exported_globals}\n}}\
                    }}\
                }}\
            }} finally {{\
                __moliNativeRestoreActivePopup(__previousActivePopupForScript);\
                Object.defineProperty(document, 'currentScript', {{ configurable: true, enumerable: false, writable: true, value: __prevCurrentScript }});\
            }}\
        }})"
        );
        let Some(source) = v8_string(scope, &wrapped_source) else {
            anyhow::bail!("failed to allocate popup script wrapper source");
        };
        let Some(function) = v8::Script::compile(scope, source, None)
            .and_then(|script| crate::script_execution::execute_compiled_script(scope, script))
            .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
        else {
            anyhow::bail!("v8 failed to materialize popup script wrapper");
        };
        let popup_id_value = v8::BigInt::new_from_u64(scope, popup_id);
        let Some(enter_active_popup) =
            v8::Function::builder(enter_active_lightweight_popup_callback)
                .data(popup_id_value.into())
                .build(scope)
        else {
            anyhow::bail!("v8 failed to materialize popup active-window enter callback");
        };
        let Some(restore_active_popup) =
            v8::Function::builder(restore_active_lightweight_popup_callback).build(scope)
        else {
            anyhow::bail!("v8 failed to materialize popup active-window restore callback");
        };
        let previous_message_source = self.enter_window_message_source_scope(
            super::PendingWindowMessageEndpoint::LightweightPopup(popup_id),
        );
        let run_succeeded = crate::util::call_script_visible_function(
            scope,
            function,
            window.into(),
            &[
                scope_bindings.into(),
                window.into(),
                document.into(),
                current_script,
                enter_active_popup.into(),
                restore_active_popup.into(),
            ],
            "popup classic script",
        )
        .is_some();
        self.restore_window_message_source_scope(previous_message_source);

        if !self.lightweight_popup_document_owner_is_current(script_document_owner) {
            if !run_succeeded {
                anyhow::bail!("v8 failed to execute popup script");
            }
            return Ok(());
        }
        let mut popup_bindings = {
            let Some(document) = self
                .lightweight_popup_document_record_mut(popup_id)
                .filter(|document| document.owner == script_document_owner)
            else {
                if !run_succeeded {
                    anyhow::bail!("v8 failed to execute popup script");
                }
                return Ok(());
            };
            std::mem::take(&mut document.script_globals)
        };
        let mut persisted_names = popup_bindings
            .keys()
            .cloned()
            .collect::<std::collections::HashSet<_>>();
        persisted_names.extend(exported_global_names_for_persist.iter().cloned());
        let mut document_remained_current = true;
        for name in persisted_names {
            if !self.lightweight_popup_document_owner_is_current(script_document_owner) {
                document_remained_current = false;
                break;
            }
            if !object_has_own_named_property(scope, scope_bindings, &name) {
                popup_bindings.remove(&name);
                if let Some(key) = v8_string(scope, &name) {
                    let _ = window.delete(scope, key.into());
                }
                if !self.lightweight_popup_document_owner_is_current(script_document_owner) {
                    document_remained_current = false;
                    break;
                }
                continue;
            }
            let Some(key) = v8_string(scope, &name) else {
                continue;
            };
            if let Some(value) = scope_bindings.get(scope, key.into()) {
                if !self.lightweight_popup_document_owner_is_current(script_document_owner) {
                    document_remained_current = false;
                    break;
                }
                set_lightweight_popup_persisted_script_global(scope, window, &name, value);
                if !self.lightweight_popup_document_owner_is_current(script_document_owner) {
                    document_remained_current = false;
                    break;
                }
                popup_bindings.insert(name, v8::Global::new(scope, value));
            }
        }
        if document_remained_current {
            for name in exported_global_names_for_persist {
                if !self.lightweight_popup_document_owner_is_current(script_document_owner) {
                    document_remained_current = false;
                    break;
                }
                let Some(key) = v8_string(scope, &name) else {
                    continue;
                };
                let Some(value) = window.get(scope, key.into()) else {
                    continue;
                };
                if !self.lightweight_popup_document_owner_is_current(script_document_owner) {
                    document_remained_current = false;
                    break;
                }
                if value.is_undefined() {
                    continue;
                }
                set_lightweight_popup_persisted_script_global(scope, window, &name, value);
                if !self.lightweight_popup_document_owner_is_current(script_document_owner) {
                    document_remained_current = false;
                    break;
                }
                popup_bindings.insert(name, v8::Global::new(scope, value));
            }
        }
        if document_remained_current
            && let Some(document) = self
                .lightweight_popup_document_record_mut(popup_id)
                .filter(|document| document.owner == script_document_owner)
        {
            document.script_globals = popup_bindings;
        }
        if !run_succeeded {
            anyhow::bail!("v8 failed to execute popup script");
        }
        Ok(())
    }

    fn execute_lightweight_popup_window_javascript_url_source(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        task: LightweightPopupNavigationTaskToken,
        source: &str,
    ) -> Result<()> {
        let popup_id = task.popup_id();
        let Some(window) = self.lightweight_popup_window(scope, popup_id) else {
            anyhow::bail!("popup javascript URL has no window");
        };
        let Some(context) = window.get_creation_context(scope) else {
            anyhow::bail!("popup window has no creation context");
        };
        let context = v8::Global::new(scope, context);
        let window = v8::Global::new(scope, window);
        let context = v8::Local::new(scope, &context);
        let popup_scope = &mut v8::ContextScope::new(scope, context);
        let window = v8::Local::new(popup_scope, &window);
        if !self.ensure_lightweight_popup_execution_context(popup_scope, popup_id) {
            anyhow::bail!("popup execution context owner is not current");
        }
        self.execute_lightweight_popup_window_javascript_url_source_in_context(
            popup_scope,
            task,
            window,
            source,
        )
    }

    fn execute_lightweight_popup_window_javascript_url_source_in_context<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        task: LightweightPopupNavigationTaskToken,
        window: v8::Local<'s, v8::Object>,
        source: &str,
    ) -> Result<()> {
        let popup_id = task.popup_id();
        let owner = OwnerDispatchScope::LightweightPopup(popup_id);
        let Some(source) = self.prepare_javascript_url_source_for_execution(scope, owner, source)
        else {
            return Ok(());
        };
        let Some(source_value) = v8_string(scope, &source) else {
            anyhow::bail!("failed to allocate popup javascript URL source");
        };
        let Some(script) = v8::Script::compile(scope, source_value, None) else {
            anyhow::bail!("v8 failed to compile popup javascript URL");
        };
        let previous_popup = enter_active_lightweight_popup_scope(scope, popup_id);
        let previous_message_source = self.enter_window_message_source_scope(
            super::PendingWindowMessageEndpoint::LightweightPopup(popup_id),
        );
        let completion = crate::script_execution::execute_compiled_script(scope, script);
        self.restore_window_message_source_scope(previous_message_source);
        restore_active_lightweight_popup_scope(scope, previous_popup);
        let Some(completion) = completion else {
            anyhow::bail!("v8 failed to execute popup javascript URL");
        };
        if completion.is_string()
            && self.lightweight_popup_committed_navigation_task_is_current(task)
            && !self.has_planned_form_navigation_to(super::OwnerDispatchScope::LightweightPopup(
                popup_id,
            ))
        {
            let markup = completion
                .to_string(scope)
                .map(|value| value.to_rust_string_lossy(scope))
                .unwrap_or_default();
            self.commit_lightweight_popup_javascript_url_string_completion(
                scope, task, window, markup,
            );
        }
        Ok(())
    }

    fn commit_lightweight_popup_javascript_url_string_completion<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        task: LightweightPopupNavigationTaskToken,
        window: v8::Local<'s, v8::Object>,
        markup: String,
    ) -> bool {
        if !self.lightweight_popup_committed_navigation_task_is_current(task) {
            return false;
        }
        let popup_id = task.popup_id();
        let Some(document_url) = self
            .lightweight_popup_document_record(popup_id)
            .map(|document| document.url.clone())
        else {
            return false;
        };
        let Some((document_state, storage_scope)) =
            self.lightweight_popup_document_commit_seed(popup_id)
        else {
            return false;
        };
        let Some(mut history) = capture_navigation_entry_seed_for_holder(scope, window) else {
            return false;
        };
        let source = NavigationSourceDocument::from_initial_empty(
            self.lightweight_popup_current_document_is_initial_empty(popup_id),
        );
        replace_navigation_entry_seed_for_javascript_url(&mut history, source);
        let policy_container = document_state.policy_container.clone();
        if !self.commit_lightweight_popup_document(
            scope,
            window,
            LightweightPopupDocumentCommit {
                navigation_start: std::time::Instant::now(),
                owner: task.document_owner(),
                location_url: document_url.clone(),
                origin: LightweightPopupDocumentCommitOrigin::RetainCurrent,
                state: document_state,
                storage_scope,
                navigation_loader: None,
            },
        ) || !self.lightweight_popup_committed_navigation_task_is_current(task)
        {
            return false;
        }
        PendingLightweightPopupHistory::Navigation(history).install(scope, window, &document_url);
        sync_lightweight_popup_window_location(
            scope,
            window,
            document_url.as_str(),
            &policy_container.document_referrer,
        );
        let Some(application) = self.install_lightweight_popup_document_projection(
            scope,
            window,
            LightweightPopupDocumentProjectionSource {
                response_status: None,
                response_links: &Default::default(),
                task,
                document_url: &document_url,
                markup: &markup,
                content_type: Some("text/html"),
                character_set: Some("UTF-8"),
                policy_container: &policy_container,
            },
        ) else {
            return false;
        };
        if !self.lightweight_popup_committed_navigation_task_is_current(task) {
            return true;
        }
        if !application.classic_script_load_pending {
            if let Some(document_handle) = application.document_handle {
                self.sync_child_browsing_context_subtree(scope, document_handle);
            }
            if self.lightweight_popup_committed_navigation_task_is_current(task) {
                if let Some(completion) = self.prepare_lightweight_popup_parser_completion(task) {
                    self.completed_popup_javascript_url_parsers.push(completion);
                } else {
                    self.queue_lightweight_popup_load_event(task);
                }
            }
        }
        true
    }

    fn prepare_lightweight_popup_parser_completion(
        &mut self,
        task: LightweightPopupNavigationTaskToken,
    ) -> Option<PopupDocumentParserCompletion> {
        if !self.lightweight_popup_committed_navigation_task_is_current(task) {
            return None;
        }
        let window = self.current_popup_window_event_target(task.popup_id())?;
        let document = self.lightweight_popup_document_record_mut(task.popup_id())?;
        if document.dom_content_loaded != PopupDomContentLoadedState::Parsing {
            return None;
        }
        document.dom_content_loaded = PopupDomContentLoadedState::AwaitingInteractive;
        document.pending_load_event = Some(task);
        Some(PopupDocumentParserCompletion { window, task })
    }

    pub(crate) fn take_completed_popup_javascript_url_parsers(
        &mut self,
    ) -> Vec<PopupDocumentParserCompletion> {
        std::mem::take(&mut self.completed_popup_javascript_url_parsers)
    }

    pub(crate) fn begin_lightweight_popup_interactive(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        completion: PopupDocumentParserCompletion,
    ) -> bool {
        if !self.popup_window_event_target_is_current(completion.window)
            || !self.lightweight_popup_committed_navigation_task_is_current(completion.task)
        {
            return false;
        }
        let document = self
            .lightweight_popup_document_record_mut(completion.task.popup_id())
            .expect("current parser completion must retain its Document");
        if document.dom_content_loaded != PopupDomContentLoadedState::AwaitingInteractive {
            return false;
        }
        document.dom_content_loaded = PopupDomContentLoadedState::AwaitingDomContentLoaded;
        self.dispatch_lightweight_popup_document_readiness(
            scope,
            completion.window,
            crate::dom::native::DocumentReadyState::Interactive,
        );
        true
    }

    pub(crate) fn dispatch_lightweight_popup_document_readiness(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        window: PopupWindowEventTarget,
        state: crate::dom::native::DocumentReadyState,
    ) {
        if !self.popup_window_event_target_is_current(window) {
            return;
        }
        let popup_id = window.document_owner.popup_id();
        let Some(handle) = self.lightweight_popup_document_handle(popup_id) else {
            return;
        };
        if self.set_dom_document_ready_state_for_handle(handle, state) {
            self.sync_document_readiness_promises(scope, handle);
            self.dispatch_lightweight_popup_document_event(scope, popup_id, "readystatechange");
        }
    }

    fn dispatch_lightweight_popup_document_event(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup_id: u64,
        event_type: &str,
    ) {
        let Some(handle) = self.lightweight_popup_document_handle(popup_id) else {
            return;
        };
        let Some(document) = self.lightweight_popup_document_wrapper(scope, popup_id) else {
            return;
        };
        let Some(window) = self.lightweight_popup_window(scope, popup_id) else {
            return;
        };
        let Some(context) = window.get_creation_context(scope) else {
            return;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let (bubbles, cancelable) = crate::host::host_event_defaults(event_type);
        let Ok(event) = crate::host::create_host_event(
            scope,
            event_type,
            document.into(),
            document.into(),
            bubbles,
            cancelable,
        ) else {
            return;
        };
        crate::native_bridge::element::dispatch_public_event(
            scope,
            self as *mut PageScriptHost,
            handle,
            event,
        );
    }

    pub(crate) fn finish_lightweight_popup_interactive(
        &mut self,
        completion: PopupDocumentParserCompletion,
    ) {
        if !self.popup_window_event_target_is_current(completion.window)
            || !self.lightweight_popup_committed_navigation_task_is_current(completion.task)
        {
            return;
        }
        let document = self
            .lightweight_popup_document_record_mut(completion.task.popup_id())
            .expect("current interactive completion must retain its Document");
        if document.dom_content_loaded != PopupDomContentLoadedState::AwaitingDomContentLoaded {
            return;
        }
        document.dom_content_loaded = PopupDomContentLoadedState::Queued;
        if self
            .page_popup_document_lifecycle_sender()
            .send(
                completion.task,
                crate::page_task_queue::PopupDocumentLifecycleEvent::DomContentLoaded,
            )
            .is_err()
        {
            self.lightweight_popup_document_record_mut(completion.task.popup_id())
                .expect("rejected DOMContentLoaded must retain its Document")
                .dom_content_loaded = PopupDomContentLoadedState::AwaitingDomContentLoaded;
        }
    }

    pub(crate) fn current_lightweight_popup_dom_content_loaded_task(
        &self,
        expected: LightweightPopupNavigationTaskToken,
    ) -> Option<LightweightPopupNavigationTaskToken> {
        self.lightweight_popup_committed_navigation_task_is_current(expected)
            .then(|| self.lightweight_popup_document_record(expected.popup_id()))
            .flatten()
            .filter(|document| {
                document.dom_content_loaded == PopupDomContentLoadedState::Queued
                    && document.pending_load_event == Some(expected)
            })
            .map(|_| expected)
    }

    pub(crate) fn dispatch_lightweight_popup_dom_content_loaded(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        task: LightweightPopupNavigationTaskToken,
    ) {
        assert_eq!(
            self.current_lightweight_popup_dom_content_loaded_task(task),
            Some(task),
            "authorized DOMContentLoaded must retain its queued parser completion"
        );
        self.lightweight_popup_document_record_mut(task.popup_id())
            .expect("authorized DOMContentLoaded must retain its Document")
            .dom_content_loaded = PopupDomContentLoadedState::Dispatching;
        if let Some(document) = self.lightweight_popup_document_handle(task.popup_id()) {
            self.note_dom_content_loaded_for_document(document);
            self.sync_document_readiness_promises(scope, document);
        }
        self.dispatch_lightweight_popup_document_event(scope, task.popup_id(), "DOMContentLoaded");
    }

    pub(crate) fn finish_lightweight_popup_dom_content_loaded(
        &mut self,
        window: PopupWindowEventTarget,
    ) {
        if !self.popup_window_event_target_is_current(window) {
            return;
        }
        let popup_id = window.document_owner.popup_id();
        let document = self
            .lightweight_popup_document_record_mut(popup_id)
            .expect("current DOMContentLoaded must retain its Document");
        if document.dom_content_loaded != PopupDomContentLoadedState::Dispatching {
            return;
        }
        document.dom_content_loaded = PopupDomContentLoadedState::Dispatched;
        self.enable_service_worker_client_message_queue_for_document(
            OwnerDispatchScope::LightweightPopup(popup_id),
            crate::native_bridge::WindowDocumentOwner::LightweightPopup(window.document_owner),
        );
        self.queue_lightweight_popup_post_parse_autofocus(popup_id);
        self.queue_document_reveal_for_dispatch_scope(super::OwnerDispatchScope::LightweightPopup(
            popup_id,
        ));
        self.publish_lightweight_popup_load_event_if_ready(popup_id);
    }

    pub(crate) fn queue_lightweight_popup_post_parse_autofocus(&mut self, popup_id: u64) {
        let Some(document) = self.lightweight_popup_document_record(popup_id) else {
            return;
        };
        if !matches!(
            document.dom_content_loaded,
            PopupDomContentLoadedState::NotRequired | PopupDomContentLoadedState::Dispatched
        ) {
            return;
        }
        let Some(handle) = document.handle else {
            return;
        };
        let Some(target) = self.current_window_document_task_target_for_dispatch_scope(
            super::OwnerDispatchScope::LightweightPopup(popup_id),
        ) else {
            return;
        };
        let _ = self.queue_document_post_parse_autofocus(target, handle);
    }

    fn queue_lightweight_popup_load_event(&mut self, task: LightweightPopupNavigationTaskToken) {
        if !self.lightweight_popup_committed_navigation_task_is_current(task) {
            return;
        }
        let document = self
            .lightweight_popup_document_record_mut(task.popup_id())
            .expect("current popup navigation must retain its Document record");
        if document.load_event_dispatched {
            return;
        }
        document.pending_load_event = Some(task);
        self.publish_lightweight_popup_load_event_if_ready(task.popup_id());
    }

    pub(super) fn publish_lightweight_popup_load_event_if_ready(&mut self, popup_id: u64) {
        let Some(task) = self
            .lightweight_popup_document_record(popup_id)
            .filter(|document| {
                !document.load_event_dispatched
                    && matches!(
                        document.dom_content_loaded,
                        PopupDomContentLoadedState::NotRequired
                            | PopupDomContentLoadedState::Dispatched
                    )
                    && document.queued_load_event.is_none()
                    && document.incomplete_child_frame_loads.is_empty()
                    && !self.object_resource_selection_delays_popup_load(popup_id)
                    && document
                        .stream
                        .as_ref()
                        .is_none_or(|stream| stream.async_loads_finished())
                    && !self
                        .pending_lightweight_popup_classic_script_loads
                        .values()
                        .any(|pending| pending.target.task().popup_id() == popup_id)
            })
            .and_then(|document| document.pending_load_event)
        else {
            return;
        };
        if !self.lightweight_popup_committed_navigation_task_is_current(task) {
            return;
        }
        self.lightweight_popup_document_record_mut(popup_id)
            .expect("ready popup load event must retain its Document record")
            .queued_load_event = Some(task);
        if self
            .page_popup_document_lifecycle_sender()
            .send(
                task,
                crate::page_task_queue::PopupDocumentLifecycleEvent::Load,
            )
            .is_err()
        {
            let document = self
                .lightweight_popup_document_record_mut(popup_id)
                .expect("rejected popup load event must retain its Document record");
            if document.queued_load_event == Some(task) {
                document.queued_load_event = None;
            }
            tracing::debug!(
                popup_id,
                navigation_id = task.navigation_id(),
                "retired Page DOM-manipulation route rejected popup load delivery"
            );
        }
    }

    pub(in crate::native_bridge::context_host) fn note_lightweight_popup_child_frame_load_started(
        &mut self,
        child_handle: DomHandle,
    ) {
        if !self
            .frame_owner_store
            .current_child_frame_load_is_pending(child_handle)
        {
            return;
        }
        let Some(popup_id) = self.lightweight_popup_id_for_node_owner_document(child_handle) else {
            return;
        };
        let document = self
            .lightweight_popup_document_record_mut(popup_id)
            .expect("a current popup-owned frame must retain its Document record");
        if !document.load_event_dispatched {
            document.incomplete_child_frame_loads.insert(child_handle);
        }
    }

    pub(in crate::native_bridge::context_host) fn note_lightweight_popup_child_frame_load_finished(
        &mut self,
        child_handle: DomHandle,
    ) {
        let Some(popup_id) = self.lightweight_popup_id_for_node_owner_document(child_handle) else {
            return;
        };
        let removed = self
            .lightweight_popup_document_record_mut(popup_id)
            .expect("a current popup-owned frame must retain its Document record")
            .incomplete_child_frame_loads
            .remove(&child_handle);
        if removed {
            self.publish_lightweight_popup_load_event_if_ready(popup_id);
        }
    }

    pub(crate) fn current_lightweight_popup_load_event_task(
        &self,
        expected: LightweightPopupNavigationTaskToken,
    ) -> Option<LightweightPopupNavigationTaskToken> {
        self.lightweight_popup_committed_navigation_task_is_current(expected)
            .then(|| self.lightweight_popup_document_record(expected.popup_id()))
            .flatten()
            .filter(|document| {
                !document.load_event_dispatched
                    && document.incomplete_child_frame_loads.is_empty()
                    && document.pending_load_event == Some(expected)
                    && document.queued_load_event == Some(expected)
            })
            .map(|_| expected)
    }

    pub(crate) fn take_current_lightweight_popup_load_event_task(
        &mut self,
        expected: LightweightPopupNavigationTaskToken,
    ) {
        assert_eq!(
            self.current_lightweight_popup_load_event_task(expected),
            Some(expected),
            "authorized popup load event must retain its exact pending payload"
        );
        let document = self
            .lightweight_popup_document_record_mut(expected.popup_id())
            .expect("authorized popup load event must retain its Document record");
        document.pending_load_event = None;
        document.queued_load_event = None;
        document.load_event_dispatched = true;
    }

    pub(crate) fn note_lightweight_popup_load_event_finished(
        &mut self,
        owner: LightweightPopupDocumentOwner,
    ) {
        if !self.lightweight_popup_document_owner_is_current(owner) {
            return;
        }
        self.lightweight_popup_document_record_mut(owner.popup_id())
            .expect("current popup load delivery must retain its Document record")
            .completely_loaded = true;
    }

    pub(crate) fn discard_stale_lightweight_popup_load_event_task(
        &mut self,
        stale: LightweightPopupNavigationTaskToken,
    ) -> bool {
        let Some(document) = self.lightweight_popup_document_record_mut(stale.popup_id()) else {
            return false;
        };
        if document.queued_load_event != Some(stale) {
            return false;
        }
        document.queued_load_event = None;
        self.publish_lightweight_popup_load_event_if_ready(stale.popup_id());
        true
    }

    pub(crate) fn dispatch_lightweight_popup_same_document_navigation_events<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        popup_id: u64,
        window: v8::Local<'s, v8::Object>,
        old_url: &str,
        new_url: &str,
    ) {
        if old_url == new_url {
            return;
        }
        let Some(document_owner) = self.current_lightweight_popup_document_owner(popup_id) else {
            return;
        };
        let Some(navigation_id) = self.lightweight_popup_navigation_id(popup_id) else {
            return;
        };
        let task = LightweightPopupNavigationTaskToken::from_parts(document_owner, navigation_id);
        if let Some(event) = lightweight_popup_event(scope, window, "popstate") {
            let state = v8::null(scope).into();
            let _ = PlainPopStateEventDeclaration::new(state).initialize(scope, event);
            self.dispatch_lightweight_popup_window_event(scope, popup_id, "popstate", event);
        }
        if !self.lightweight_popup_committed_navigation_task_is_current(task) {
            return;
        }
        if lightweight_popup_should_dispatch_hash_change(old_url, new_url) {
            self.queue_lightweight_popup_hash_change_event(
                popup_id,
                old_url.to_owned(),
                new_url.to_owned(),
            );
        }
    }

    fn queue_lightweight_popup_hash_change_event(
        &mut self,
        popup_id: u64,
        old_url: String,
        new_url: String,
    ) {
        let dispatch_scope = OwnerDispatchScope::LightweightPopup(popup_id);
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return;
        };
        let target = WindowTaskTarget::new(dispatch_scope, owner);
        let sender = self.page_hash_change_delivery_sender();
        if sender
            .send(
                target,
                crate::page_task_queue::RendererPageHashChangeData::new(old_url, new_url),
            )
            .is_err()
        {
            tracing::debug!(
                popup_id,
                "retired Page DOM-manipulation route rejected popup hashchange delivery"
            );
        }
    }

    fn queue_lightweight_popup_javascript_url_task(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        task: LightweightPopupNavigationTaskToken,
        source: String,
    ) -> bool {
        if !self.lightweight_popup_committed_navigation_task_is_current(task) {
            return false;
        }
        let popup_id = task.popup_id();
        let Some(window) = self.lightweight_popup_window(scope, popup_id) else {
            return false;
        };
        let data = ObjectLiteralDeclaration::bind(scope).into_object();
        let popup_id_value = v8::BigInt::new_from_u64(scope, popup_id);
        set_object_slot(
            scope,
            data,
            LIGHTWEIGHT_POPUP_JAVASCRIPT_POPUP_ID_SLOT,
            popup_id_value.into(),
        );
        set_object_slot(
            scope,
            data,
            LIGHTWEIGHT_POPUP_JAVASCRIPT_DOCUMENT_ID_SLOT,
            v8::BigInt::new_from_u64(scope, task.document_owner().document_id().as_u64()).into(),
        );
        let navigation_id_value = v8::BigInt::new_from_u64(scope, task.navigation_id());
        set_object_slot(
            scope,
            data,
            LIGHTWEIGHT_POPUP_JAVASCRIPT_NAVIGATION_ID_SLOT,
            navigation_id_value.into(),
        );
        let Some(source_value) = v8_string(scope, &source) else {
            return false;
        };
        set_object_slot(
            scope,
            data,
            LIGHTWEIGHT_POPUP_JAVASCRIPT_SOURCE_SLOT,
            source_value.into(),
        );
        let Some(callback) = v8::Function::builder(lightweight_popup_javascript_url_callback)
            .data(data.into())
            .build(scope)
        else {
            return false;
        };
        self.queue_timeout_with_receiver(
            scope,
            callback,
            window,
            0,
            HostTimerOwner::Window,
            Vec::new(),
        );
        true
    }

    pub(crate) fn record_pending_popup_activation(
        &mut self,
        activation: RendererPendingPopupActivation,
        window_open_event: Option<crate::RendererPendingWindowOpenEvent>,
    ) {
        let activation = match activation
            .popup_id()
            .and_then(|id| self.lightweight_popup_record(id))
        {
            Some(record) => activation
                .with_browsing_context_name(record.name.clone())
                .with_auxiliary_window(Some(record.auxiliary_window.clone())),
            None => activation,
        }
        .capture_navigation_cancellation();
        let mut items = Vec::with_capacity(1 + usize::from(window_open_event.is_some()));
        if let Some(event) = window_open_event {
            items.push(crate::runtime::RendererOutputItem::Observation(
                crate::runtime::RendererProtocolObservation::WindowOpen(event),
            ));
        }
        items.push(crate::runtime::RendererOutputItem::OwnerAction(
            crate::runtime::RendererOwnerAction::Popup(activation.clone()),
        ));
        let published = self.append_live_turn_items(items);
        if published {
            return;
        }
        #[cfg(test)]
        self.pending_popup_activations.push(activation);
        #[cfg(not(test))]
        {
            let _ = activation;
            panic!("a production popup must have a concrete renderer output sink");
        }
    }

    #[cfg(test)]
    pub(crate) fn take_pending_popup_activations(&mut self) -> Vec<RendererPendingPopupActivation> {
        std::mem::take(&mut self.pending_popup_activations)
    }

    pub(crate) fn pending_popup_activation_count(&self) -> usize {
        #[cfg(test)]
        {
            self.pending_popup_activations.len()
        }
        #[cfg(not(test))]
        {
            0
        }
    }
}

// Native Document installation and script bookkeeping belong to the popup's
// execution owner, including when navigation changed its origin.
fn with_lightweight_popup_scope<'s, 'i, R>(
    scope: &mut v8::PinScope<'s, 'i>,
    popup_id: u64,
    operation: impl FnOnce(&mut v8::PinScope<'s, 'i>) -> R,
) -> R {
    let owner = OwnerDispatchScope::LightweightPopup(popup_id);
    let previous = owner.enter(scope);
    let result = operation(scope);
    owner.restore(scope, previous);
    result
}

pub(crate) fn lightweight_popup_id_from_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Option<u64> {
    let value = get_private_value(scope, window, LIGHTWEIGHT_POPUP_ID_SLOT)?;
    lightweight_popup_id_from_value(scope, value)
}

pub(crate) fn active_lightweight_popup_id(scope: &mut v8::PinScope<'_, '_>) -> Option<u64> {
    active_lightweight_popup_id_for_context(scope, scope.get_current_context())
}

pub(super) fn active_lightweight_popup_id_for_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Context>,
) -> Option<u64> {
    // V8 restores continuation data separately for each reaction. A main
    // Window reaction must not inherit an ambient popup marker from whichever
    // native task happened to start this checkpoint.
    if context == scope.get_current_context()
        && context
            .get_microtask_queue()
            .is_some_and(v8::MicrotaskQueue::is_running_microtasks)
    {
        return crate::script_continuation::running_window(scope, context).and_then(|owner| {
            match owner.identity.dispatch_scope() {
                OwnerDispatchScope::LightweightPopup(popup_id) => Some(popup_id),
                _ => None,
            }
        });
    }
    let global = context.global(scope);
    let value = get_private_value(scope, global, ACTIVE_LIGHTWEIGHT_POPUP_ID_SLOT)?;
    lightweight_popup_id_from_value(scope, value)
}

pub(crate) fn enter_active_lightweight_popup_scope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    popup_id: u64,
) -> v8::Local<'s, v8::Value> {
    enter_lightweight_popup_event_dispatch(scope, popup_id)
}

pub(crate) fn restore_active_lightweight_popup_scope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    previous: v8::Local<'s, v8::Value>,
) {
    restore_lightweight_popup_event_dispatch(scope, previous);
}

pub(crate) fn enter_top_level_lightweight_popup_scope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Value> {
    let global = scope.get_current_context().global(scope);
    let previous = get_private_value(scope, global, ACTIVE_LIGHTWEIGHT_POPUP_ID_SLOT)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let continuation = crate::script_continuation::base_url_value(scope);
    let previous = enter_popup_continuation(scope, previous, continuation);
    set_private_value(
        scope,
        global,
        ACTIVE_LIGHTWEIGHT_POPUP_ID_SLOT,
        v8::undefined(scope).into(),
    );
    previous
}

pub(crate) fn defer_active_lightweight_popup_restore<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    previous: v8::Local<'s, v8::Value>,
) {
    // V8 captured the popup data on the jobs queued inside this scope. Restore
    // the caller's continuation immediately, even when the legacy native
    // dispatch marker stays active until the checkpoint ends.
    let previous = restore_popup_continuation(scope, previous);
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        restore_lightweight_popup_event_dispatch(scope, previous);
        return;
    };
    let previous = lightweight_popup_id_from_value(scope, previous);
    unsafe { &mut *host_ptr }.defer_active_lightweight_popup_restore_after_microtasks(previous);
}

pub(crate) fn restore_deferred_active_lightweight_popup_scope_if_present(
    scope: &mut v8::PinScope<'_, '_>,
    host: &mut PageScriptHost,
) -> bool {
    let Some(previous) = host.take_deferred_active_lightweight_popup_restore() else {
        return false;
    };
    let previous = previous
        .map(|id| v8::BigInt::new_from_u64(scope, id).into())
        .unwrap_or_else(|| v8::undefined(scope).into());
    restore_lightweight_popup_event_dispatch(scope, previous);
    true
}

const POPUP_SCOPE_PREVIOUS_MARKER: &str = "moli.popupScopePreviousMarker";
const POPUP_SCOPE_PREVIOUS_CONTINUATION: &str = "moli.popupScopePreviousContinuation";

fn enter_popup_continuation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    previous_marker: v8::Local<'s, v8::Value>,
    continuation: v8::Local<'s, v8::Value>,
) -> v8::Local<'s, v8::Value> {
    let previous_continuation = scope.get_continuation_preserved_embedder_data();
    if continuation.strict_equals(previous_continuation) {
        return previous_marker;
    }
    let previous = v8::Object::new(scope);
    set_private_value(
        scope,
        previous,
        POPUP_SCOPE_PREVIOUS_MARKER,
        previous_marker,
    );
    set_private_value(
        scope,
        previous,
        POPUP_SCOPE_PREVIOUS_CONTINUATION,
        previous_continuation,
    );
    scope.set_continuation_preserved_embedder_data(continuation);
    previous.into()
}

fn enter_lightweight_popup_event_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    popup_id: u64,
) -> v8::Local<'s, v8::Value> {
    let global = scope.get_current_context().global(scope);
    let previous = get_private_value(scope, global, ACTIVE_LIGHTWEIGHT_POPUP_ID_SLOT)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let owner = context_host_ptr_from_global_bridge(scope).and_then(|host_ptr| {
        let host = unsafe { &*host_ptr };
        Some(crate::script_continuation::WindowContinuation {
            identity: host.current_runtime_window_execution_context_identity_for_dispatch_scope(
                scope,
                OwnerDispatchScope::LightweightPopup(popup_id),
            )?,
            origin: host.lightweight_popup_security_origin(popup_id)?,
        })
    });
    let previous = if let Some(owner) = owner {
        let continuation = crate::script_continuation::with_window(scope, owner);
        enter_popup_continuation(scope, previous, continuation)
    } else {
        previous
    };
    let value = v8::BigInt::new_from_u64(scope, popup_id);
    set_private_value(
        scope,
        global,
        ACTIVE_LIGHTWEIGHT_POPUP_ID_SLOT,
        value.into(),
    );
    previous
}

fn restore_lightweight_popup_event_dispatch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    previous: v8::Local<'s, v8::Value>,
) {
    let previous = restore_popup_continuation(scope, previous);
    let global = scope.get_current_context().global(scope);
    set_private_value(scope, global, ACTIVE_LIGHTWEIGHT_POPUP_ID_SLOT, previous);
}

fn restore_popup_continuation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    previous: v8::Local<'s, v8::Value>,
) -> v8::Local<'s, v8::Value> {
    v8::Local::<v8::Object>::try_from(previous)
        .ok()
        .and_then(|snapshot| {
            // The ordinary helper treats undefined as a missing slot. Both
            // saved values can legitimately be undefined when entering from
            // the main Window, and must still be restored in that case.
            let marker_key = moli_v8_util::private_key(scope, POPUP_SCOPE_PREVIOUS_MARKER)?;
            if snapshot.has_private(scope, marker_key) != Some(true) {
                return None;
            }
            let marker = snapshot.get_private(scope, marker_key)?;
            let continuation_key =
                moli_v8_util::private_key(scope, POPUP_SCOPE_PREVIOUS_CONTINUATION)?;
            let continuation = snapshot.get_private(scope, continuation_key)?;
            scope.set_continuation_preserved_embedder_data(continuation);
            Some(marker)
        })
        .unwrap_or(previous)
}

fn install_lightweight_popup_indexed_db_factory<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    storage_scope: &LightweightPopupStorageScope,
    execution_context: super::WindowExecutionContextIdentity,
) -> bool {
    let storage_key = storage_scope.storage_key().serialized_storage_key();
    let Some(factory) = scoped_indexed_db_factory(scope, &storage_key) else {
        return false;
    };
    if !crate::context_bootstrap::bind_indexed_db_factory_to_window_execution_context(
        scope,
        factory,
        execution_context,
    ) {
        return false;
    }
    let factory_value: v8::Local<'s, v8::Value> = factory.into();
    set_object_slot(scope, window, "indexedDB", factory_value);
    true
}

fn lightweight_popup_window_name_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let window = args.this();
    if lightweight_popup_id_from_window(scope, window).is_none() {
        throw_type_error(scope, "Window.name getter called on incompatible receiver.");
        return;
    }
    rv.set(v8::String::empty(scope).into());
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope)
        && let Some(popup_id) = lightweight_popup_id_from_window(scope, window)
        && let Some(record) = unsafe { &*host_ptr }.lightweight_popup_record(popup_id)
        && record.is_open()
    {
        rv.set(v8::String::new(scope, &record.name.get()).unwrap().into());
    }
}

fn lightweight_popup_window_origin_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let window = args.this();
    let Some(popup_id) = lightweight_popup_id_from_window(scope, window) else {
        throw_type_error(
            scope,
            "Window.origin getter called on incompatible receiver.",
        );
        return;
    };
    let origin = context_host_ptr_from_global_bridge(scope)
        .and_then(|host_ptr| unsafe { &*host_ptr }.lightweight_popup_origin(popup_id))
        .unwrap_or_else(|| "null".to_owned());
    if let Some(value) = v8_string(scope, &origin) {
        rv.set(value.into());
    }
}

fn lightweight_popup_window_origin_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let window = args.this();
    if lightweight_popup_id_from_window(scope, window).is_none() {
        throw_type_error(
            scope,
            "Window.origin setter called on incompatible receiver.",
        );
        return;
    }
    crate::context_bootstrap::define_replaceable_window_property(
        scope,
        window,
        "origin",
        args.get(0),
    );
}

fn lightweight_popup_window_name_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let window = args.this();
    let Some(popup_id) = lightweight_popup_id_from_window(scope, window) else {
        throw_type_error(scope, "Window.name setter called on incompatible receiver.");
        return;
    };
    let Some(next) = args.get(0).to_string(scope) else {
        return;
    };
    let next_string = next.to_rust_string_lossy(scope);
    set_private_value(scope, window, WINDOW_NAME_SLOT, next.into());
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        unsafe { &mut *host_ptr }.set_lightweight_popup_window_name(popup_id, &next_string);
    }
}

fn lightweight_popup_window_opener_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(popup_id) = lightweight_popup_id_from_value(scope, args.data()) else {
        throw_type_error(
            scope,
            "Window.opener getter called with invalid popup data.",
        );
        return;
    };
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        rv.set_null();
        return;
    };
    match unsafe { &*host_ptr }.lightweight_popup_opener_window(scope, popup_id) {
        Some(opener) => rv.set(opener.into()),
        None => rv.set_null(),
    }
}

fn lightweight_popup_window_opener_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(popup_id) = lightweight_popup_id_from_value(scope, args.data()) else {
        throw_type_error(
            scope,
            "Window.opener setter called with invalid popup data.",
        );
        return;
    };
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let Some(window) = host.lightweight_popup_window(scope, popup_id) else {
        return;
    };
    let value = args.get(0);
    if value.is_null() {
        host.clear_lightweight_popup_opener(popup_id);
        return;
    }
    match window.define_own_property(
        scope,
        v8str(scope, "opener").into(),
        value,
        v8::PropertyAttribute::NONE,
    ) {
        Some(true) => {}
        Some(false) => throw_type_error(scope, "Failed to replace Window.opener property."),
        None => {}
    }
}

pub(super) fn lightweight_popup_close_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let window = args.this();
    let Some(popup_id) = lightweight_popup_id_from_window(scope, window) else {
        return;
    };
    let Some(host_ptr) = crate::util::context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let Some(record) = host
        .lightweight_popup_record(popup_id)
        .filter(|record| record.is_live())
    else {
        return;
    };
    let Some(close) = record.auxiliary_window.begin_close() else {
        return;
    };
    host.dispatch_lightweight_popup_tree_beforeunload(scope, popup_id);
    if close.finish() && host.page_popup_close_sender().send(popup_id).is_err() {
        tracing::debug!(
            popup_id,
            "retired Page DOM-manipulation route rejected popup close task"
        );
    }
}

fn lightweight_popup_initiator_endpoint<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    opener: Option<v8::Local<'s, v8::Object>>,
    opener_child_handle: Option<DomHandle>,
) -> Option<super::PendingWindowMessageEndpoint> {
    let opener = opener?;
    Some(
        opener_child_handle
            .map(super::PendingWindowMessageEndpoint::ChildWindow)
            .or_else(|| {
                lightweight_popup_id_from_window(scope, opener)
                    .map(super::PendingWindowMessageEndpoint::LightweightPopup)
            })
            .unwrap_or(super::PendingWindowMessageEndpoint::TopWindow),
    )
}

fn trackable_lightweight_popup_window_name(target_name: &str) -> Option<String> {
    if target_name.is_empty() || SpecialBrowsingContextTarget::parse(target_name).is_some() {
        return None;
    }
    Some(target_name.to_owned())
}

fn popup_first_party_storage_key(opener_scope: &LightweightPopupStorageScope) -> MoliStorageKey {
    // The popup is a new top-level context. Its inherited tuple origin becomes
    // its own site, without the iframe's embedding partition or ancestor bit.
    let origin =
        Url::parse(opener_scope.origin()).expect("a non-opaque popup creator has a URL origin");
    MoliStorageKey::first_party_from_url(&origin, None)
}

fn lightweight_popup_initial_base_url(target_url: &Url, creator_base_url: Url) -> Url {
    if moli_url::is_about_blank(target_url) {
        creator_base_url
    } else {
        target_url.clone()
    }
}

fn lightweight_popup_parsed_document_base_url<'s>(
    runtime_ptr: *mut PageScriptHost,
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    fallback: &Url,
) -> Url {
    crate::native_bridge::document::detached_native_handle_for_runtime(scope, runtime_ptr, document)
        .and_then(|document_handle| {
            let runtime = unsafe { &*runtime_ptr };
            runtime
                .dom_host()
                .node(document_handle)
                .and_then(|node| node.as_document())
                .map(|document| document.base_url().clone())
        })
        .unwrap_or_else(|| fallback.clone())
}

fn sync_lightweight_popup_document_window_slots<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    window: v8::Local<'s, v8::Object>,
    referrer: &str,
) {
    set_private_value(
        scope,
        window,
        crate::context_bootstrap::WINDOW_DOCUMENT_SLOT,
        document.into(),
    );
    if let Some(href) = crate::context_bootstrap::window_location_href(scope, window)
        .and_then(|href| v8_string(scope, &href))
    {
        set_object_slot(scope, document, "URL", href.into());
        set_object_slot(scope, document, "documentURI", href.into());
    }
    if let Some(referrer) = v8_string(scope, referrer) {
        set_object_slot(scope, document, "referrer", referrer.into());
    }
    set_document_associated_window(scope, document, window);
}

fn install_lightweight_popup_get_computed_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) {
    let _ = LightweightPopupComputedStyleMethodDeclaration::new().initialize(scope, window);
}

fn popup_document_final_url_with_request_fragment(mut final_url: Url, request_url: &Url) -> Url {
    if final_url.fragment().is_none()
        && let Some(fragment) = request_url.fragment()
    {
        final_url.set_fragment(Some(fragment));
    }
    final_url
}

fn enter_active_lightweight_popup_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(popup_id) = lightweight_popup_id_from_value(scope, args.data()) else {
        rv.set(v8::undefined(scope).into());
        return;
    };
    let previous = enter_lightweight_popup_event_dispatch(scope, popup_id);
    rv.set(previous);
}

fn restore_active_lightweight_popup_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    restore_lightweight_popup_event_dispatch(scope, args.get(0));
}

fn lightweight_popup_id_from_value(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<u64> {
    u64_from_value(scope, value).filter(|id| *id != 0)
}

fn u64_from_value(
    scope: &mut v8::PinScope<'_, '_>,
    value: v8::Local<'_, v8::Value>,
) -> Option<u64> {
    if let Ok(big) = v8::Local::<v8::BigInt>::try_from(value) {
        let (id, lossless) = big.u64_value();
        return lossless.then_some(id);
    }
    value
        .number_value(scope)
        .filter(|value| value.is_finite() && *value >= 0.0 && value.fract() == 0.0)
        .map(|value| value as u64)
}

fn about_blank_url() -> Url {
    Url::parse("about:blank").expect("about:blank should parse")
}

fn urls_refer_to_same_document_except_fragment(current: Option<&Url>, target: &Url) -> bool {
    let Some(current) = current else {
        return false;
    };
    let mut current_without_fragment = current.clone();
    current_without_fragment.set_fragment(None);
    let mut target_without_fragment = target.clone();
    target_without_fragment.set_fragment(None);
    current_without_fragment == target_without_fragment
}

fn lightweight_popup_should_dispatch_hash_change(old_url: &str, new_url: &str) -> bool {
    if old_url == new_url {
        return false;
    }
    let Ok(old) = Url::parse(old_url) else {
        return false;
    };
    let Ok(new) = Url::parse(new_url) else {
        return false;
    };
    urls_refer_to_same_document_except_fragment(Some(&old), &new)
        && old.fragment() != new.fragment()
}

fn sync_lightweight_popup_window_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    href: &str,
    referrer: &str,
) {
    sync_window_location_runtime_state(scope, window, href);
    // Before the popup has a Document projection, the inherited getter can
    // resolve to the opener's Document. Only synchronize this popup's wrapper.
    if let Some(popup_id) = lightweight_popup_id_from_window(scope, window)
        && let Some(host_ptr) = context_host_ptr_from_global_bridge(scope)
        && let Some(document) =
            unsafe { &*host_ptr }.lightweight_popup_document_wrapper(scope, popup_id)
    {
        sync_lightweight_popup_document_window_slots(scope, document, window, referrer);
    }
}

fn set_lightweight_popup_persisted_script_global<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
    name: &str,
    value: v8::Local<'s, v8::Value>,
) {
    if crate::context_bootstrap::is_window_event_handler_property(name) {
        // The wrapped popup script already assigned this value while its
        // exact popup owner scope was active. Do not invoke the setter again
        // from the surrounding top scope or replace its accessor.
        return;
    }
    set_object_slot(scope, window, name, value);
}

fn lightweight_popup_effective_navigation_kind(
    current_document_is_initial_empty: bool,
    kind: crate::context_bootstrap::LocationNavigationKind,
) -> crate::context_bootstrap::LocationNavigationKind {
    if matches!(
        kind,
        crate::context_bootstrap::LocationNavigationKind::Assign
    ) && current_document_is_initial_empty
    {
        return crate::context_bootstrap::LocationNavigationKind::Replace;
    }
    kind
}

fn lightweight_popup_location_href<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: v8::Local<'s, v8::Object>,
) -> Option<Url> {
    let href = crate::context_bootstrap::window_location_href(scope, window)?;
    Url::parse(&href).ok()
}

fn lightweight_popup_javascript_url_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(data) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(popup_id) = data
        .get(
            scope,
            v8str(scope, LIGHTWEIGHT_POPUP_JAVASCRIPT_POPUP_ID_SLOT).into(),
        )
        .and_then(|value| lightweight_popup_id_from_value(scope, value))
    else {
        return;
    };
    let Some(document_id) = data
        .get(
            scope,
            v8str(scope, LIGHTWEIGHT_POPUP_JAVASCRIPT_DOCUMENT_ID_SLOT).into(),
        )
        .and_then(|value| u64_from_value(scope, value))
        .map(LightweightPopupDocumentId::new)
    else {
        return;
    };
    let Some(navigation_id) = data
        .get(
            scope,
            v8str(scope, LIGHTWEIGHT_POPUP_JAVASCRIPT_NAVIGATION_ID_SLOT).into(),
        )
        .and_then(|value| u64_from_value(scope, value))
    else {
        return;
    };
    let Some(source) = data
        .get(
            scope,
            v8str(scope, LIGHTWEIGHT_POPUP_JAVASCRIPT_SOURCE_SLOT).into(),
        )
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
    else {
        return;
    };
    let Some(host_ptr) = crate::util::context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let task = LightweightPopupNavigationTaskToken::from_parts(
        LightweightPopupDocumentOwner::new(popup_id, document_id),
        LightweightPopupNavigationId::new(navigation_id),
    );
    if !host.lightweight_popup_committed_navigation_task_is_current(task) {
        return;
    }
    if let Err(error) =
        host.execute_lightweight_popup_window_javascript_url_source(scope, task, &source)
    {
        tracing::debug!(
            popup_id,
            navigation_id,
            error = %error,
            "lightweight popup javascript URL execution failed"
        );
    }
}

fn popup_document_response_should_ignore_navigation(
    status: u16,
    headers: &[(String, Vec<u8>)],
) -> bool {
    matches!(status, 204 | 205)
        || moli_web_mime::response_headers_indicate_attachment_download(headers)
}

fn lightweight_popup_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _window: v8::Local<'s, v8::Object>,
    event_type: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    PlainEventDeclaration::new(v8_string(scope, event_type)?)
        .bind(scope)
        .ok()
}
