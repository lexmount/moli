use crate::service_worker_request_ids::{
    ServiceWorkerClientFocusRequestId, ServiceWorkerClientNavigateRequestId,
    ServiceWorkerClientsOpenWindowRequestId, ServiceWorkerReadyRequestId,
    ServiceWorkerRegistrationRequestId, ServiceWorkerUnregisterRequestId,
};
use crate::service_worker_runtime::{
    ServiceWorkerObjectInfo, ServiceWorkerObjectObservation, ServiceWorkerRegistrationObjectInfo,
    ServiceWorkerVersionId, ServiceWorkerVersionLifecycleState,
};
use std::sync::{Arc, Weak};

use anyhow::Result;
use url::Url;

use crate::document_runtime::DocumentPolicyContainer;
use crate::dom::native::NativeNodeId;

pub(crate) type MessagePortId = moli_message_port::MessagePortId;
pub(crate) type BroadcastChannelId = moli_broadcast_channel::BroadcastChannelId;
pub(crate) type NetworkBodySourceId = u64;
pub(crate) type SharedNavigationResponseResult =
    std::sync::Arc<std::result::Result<NavigationResponse, String>>;

#[derive(Clone)]
pub(crate) enum SubresourceFetchRegistration {
    Intercepted,
    Direct {
        cancel_handle: moli_fetch::FetchCancelHandle,
        queued_at: std::time::Instant,
    },
}

impl SubresourceFetchRegistration {
    pub(crate) fn cancel_handle(&self) -> Option<moli_fetch::FetchCancelHandle> {
        match self {
            Self::Intercepted => None,
            Self::Direct { cancel_handle, .. } => Some(cancel_handle.clone()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct DedicatedWorkerId(u64);

impl DedicatedWorkerId {
    pub(crate) fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub(crate) fn as_u64(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for DedicatedWorkerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScriptErrorConstructorKind {
    Error,
    SyntaxError,
    TypeError,
    WebAssemblyCompileError,
    WebAssemblyLinkError,
}

/// The value carried by script-failure reporting tasks. Constructor metadata
/// remains a fallback for failures originating in the host; a JavaScript
/// exception must instead retain its original value in the reporting realm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScriptErrorValue {
    Constructor(ScriptErrorConstructorKind),
    Retained(moli_module_script_tree::ModuleExceptionId),
}

impl From<ScriptErrorConstructorKind> for ScriptErrorValue {
    fn from(constructor: ScriptErrorConstructorKind) -> Self {
        Self::Constructor(constructor)
    }
}

pub use moli_script::{
    ScriptElementClassificationInput, ScriptPreparationClassificationInput,
    classify_script_preparation,
};
#[cfg(test)]
pub use moli_script::{ScriptSchedulingInput, classify_script_mode};

#[allow(unused_imports)]
pub use crate::protocol_types::{
    ContentSecurityPolicyIssueSnapshot, ContentSecurityPolicyViolationType, DocumentStartScript,
    InspectorIssueSnapshot, InspectorSourceCodeLocationSnapshot, JsValueSnapshot,
    NavigationRedirect, NavigationResponse, PendingSubresourceAuthInfo,
    PendingSubresourceContinueEvent, PendingSubresourceContinueOutcome,
    PendingSubresourceFetchInfo, PendingSubresourceResponseInfo, QuirksModeIssueSnapshot,
    ScriptExecutionReport, ScriptGlobalsSnapshotState, ScriptKind, ScriptMode, ScriptNetworkOutput,
    ScriptNetworkOutputItem, ScriptObservableOutput, ScriptObservableOutputItem, ScriptRun,
    ScriptRunOutcome, ScriptSkipReason, ScriptSourceKind, SubresourceAuthChallenge,
    SubresourceAuthCredentials, SubresourceAuthScheme, SubresourceAuthTarget,
    SubresourceBodyFinished, SubresourceBodyFinishedResult, SubresourceDataReceived,
    SubresourceEventSourceMessageReceived, SubresourceInterceptionClasses,
    SubresourceJsonPathEquals, SubresourceJsonPathRegex, SubresourceNetworkOutcome,
    SubresourceNetworkRecord, SubresourceNetworkRequestHandle, SubresourceRequestInitiatorType,
    SubresourceRequestSnapshot, SubresourceResourceType, SubresourceResponseBody,
    SubresourceResponseBodyWriter, SubresourceResponseStarted, SubresourceResponseWaitCriteria,
    WebSocketFrameDirection, WebSocketFrameOpcode, WebSocketLifecycleEvent, WebSocketLifecycleKind,
    WebSocketNetworkEvent,
};

pub(super) struct PendingFontFaceFetch {
    pub(super) face: v8::Global<v8::Object>,
    pub(super) policy: crate::document_runtime::DocumentRequestPolicySnapshot,
    pub(super) redirect_state: crate::network_host::FetchCspRedirectState,
    pub(super) report_context: crate::network_host::WindowCspReportRequestContext,
}

pub(super) struct PendingInputImageFetch {
    pub(super) element: crate::document_runtime::DomHandle,
    pub(super) id: crate::native_bridge::InputImageRequestId,
    pub(super) target: crate::native_bridge::WindowDocumentTaskTarget,
    pub(super) timing: crate::context_bootstrap::FetchResourceTiming,
    pub(super) policy: crate::document_runtime::DocumentRequestPolicySnapshot,
    pub(super) redirect_state: crate::network_host::FetchCspRedirectState,
    pub(super) report_context: crate::network_host::WindowCspReportRequestContext,
    pub(super) request_initiator_type: SubresourceRequestInitiatorType,
}

pub(super) enum PendingSubresourceContinuation {
    Beacon(Box<PendingBeacon>),
    Dictionary(Box<PendingDictionaryFetch>),
    ResponsePreload(Box<PendingResponsePreload>),
    CspReport {
        #[cfg(any(test, feature = "devtools"))]
        client_id: crate::service_worker_runtime::ServiceWorkerClientId,
    },
    EventSource(Box<PendingEventSourceRequest>),
    Fetch(Box<PendingWindowFetchContinuation>),
    FontFace(Box<PendingFontFaceFetch>),
    InputImage(Box<PendingInputImageFetch>),
    Image {
        image_handle: crate::document_runtime::DomHandle,
        sequence: crate::native_bridge::ImageLoadEventId,
        request_initiator_type: SubresourceRequestInitiatorType,
        request_metadata: moli_fetch::SubresourceRequestMetadata,
        embedded: Option<EmbeddedImageRequest>,
    },
    Media {
        media_handle: crate::document_runtime::DomHandle,
        sequence: crate::native_bridge::MediaLoadSequenceId,
    },
    TextTrack {
        track_handle: crate::document_runtime::DomHandle,
        sequence: crate::native_bridge::TextTrackLoadSequenceId,
    },
    SvgUse {
        load: crate::native_bridge::SvgUseLoad,
        request_initiator_type: SubresourceRequestInitiatorType,
        timing: Box<crate::context_bootstrap::FetchResourceTiming>,
    },
    StylesheetSubresource {
        binding: crate::frame_owner_model::StylesheetSubresourceLoadDelayBinding,
        target: crate::css_resource_urls::StylesheetSubresourceTarget,
        timing: Option<Box<crate::context_bootstrap::FetchResourceTiming>>,
    },
    Xhr {
        xhr: v8::Global<v8::Object>,
        use_cors_preflight: bool,
        csp: Box<crate::network_host::WindowCspRequestContext>,
        // A null body completes at headers, before the transport's final task.
        // Taking its clock prevents that later task from reporting twice.
        timing: Option<crate::context_bootstrap::FetchResourceTiming>,
    },
    WebSocket(#[cfg(any(test, feature = "devtools"))] Box<PendingWebSocketConnection>),
    /// A child frame navigation held before its request leaves the renderer.
    ChildDocument(Box<crate::native_bridge::ChildDocumentFetch>),
}

pub(super) struct PendingEventSourceRequest {
    pub(super) event_source: v8::Global<v8::Object>,
    pub(super) csp: crate::network_host::WindowCspRequestContext,
    pub(super) timing: crate::context_bootstrap::FetchResourceTiming,
}

/// Fire-and-forget HTTP requests retain native policy, not a script realm.
/// Upload bytes in this snapshot share their immutable backing with the lease.
pub(super) struct PendingBeacon {
    pub(super) request: moli_fetch::Request,
    pub(super) policy_context: SubresourcePolicyContext,
    pub(super) policy: crate::document_runtime::DocumentConnectPolicySnapshot,
    pub(super) redirect_state: crate::network_host::FetchCspRedirectState,
    pub(super) report_context: crate::network_host::WindowCspReportRequestContext,
    pub(super) timing: Option<crate::context_bootstrap::FetchResourceTiming>,
}

pub(super) struct PendingDictionaryFetch {
    pub(super) policy: crate::document_runtime::DocumentConnectPolicySnapshot,
    pub(super) redirect_state: crate::network_host::FetchCspRedirectState,
    pub(super) report_context: crate::network_host::WindowCspReportRequestContext,
}

pub(super) struct PendingResponsePreload {
    pub(super) options: crate::response_links::ResponsePreloadOptions,
    pub(super) document_referrer_policy: Option<String>,
    pub(super) policy: crate::document_runtime::DocumentRequestPolicySnapshot,
    pub(super) redirect_state: crate::network_host::FetchCspRedirectState,
    pub(super) report_context: crate::network_host::WindowCspReportRequestContext,
    pub(super) producer: Option<crate::network::preloads::DocumentPreloadProducer>,
    pub(super) timing: crate::context_bootstrap::FetchResourceTiming,
}

pub(super) struct PendingWindowRequestAbort {
    pub(super) binding: crate::native_bridge::WindowExecutionContextBinding,
    pub(super) continuation: WindowRequestAbortContinuation,
}

pub(super) enum WindowRequestAbortContinuation {
    Fetch {
        resolver: Option<v8::Global<v8::PromiseResolver>>,
        body_source: Option<NetworkBodySourceId>,
    },
    Xhr(v8::Global<v8::Object>),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum ImageRequestCorsMode {
    NoCors,
    Anonymous,
    UseCredentials,
}

impl ImageRequestCorsMode {
    pub(super) fn from_cross_origin_attribute(value: Option<&str>) -> Self {
        match value {
            None => Self::NoCors,
            Some(value) if value.trim().eq_ignore_ascii_case("use-credentials") => {
                Self::UseCredentials
            }
            Some(_) => Self::Anonymous,
        }
    }
}

impl PendingSubresourceContinuation {
    pub(super) fn csp_redirect_was_blocked(&self) -> bool {
        self.csp_request_policy()
            .is_some_and(|(_, state, _)| state.was_blocked())
    }

    pub(super) fn csp_request_policy(
        &self,
    ) -> Option<(
        &crate::document_runtime::DocumentRequestPolicySnapshot,
        &crate::network_host::FetchCspRedirectState,
        &crate::network_host::WindowCspReportRequestContext,
    )> {
        match self {
            Self::EventSource(request) => Some((
                &request.csp.policy,
                &request.csp.redirect_state,
                &request.csp.report_context,
            )),
            Self::Xhr { csp, .. } => Some((&csp.policy, &csp.redirect_state, &csp.report_context)),
            Self::Beacon(beacon) => Some((
                &beacon.policy,
                &beacon.redirect_state,
                &beacon.report_context,
            )),
            Self::Fetch(fetch) => Some((
                fetch.connect_policy(),
                fetch.redirect_csp_state(),
                fetch.csp_report_context(),
            )),
            Self::FontFace(font) => {
                Some((&font.policy, &font.redirect_state, &font.report_context))
            }
            Self::InputImage(input) => {
                Some((&input.policy, &input.redirect_state, &input.report_context))
            }
            Self::Dictionary(dictionary) => Some((
                &dictionary.policy,
                &dictionary.redirect_state,
                &dictionary.report_context,
            )),
            Self::ResponsePreload(preload) => Some((
                &preload.policy,
                &preload.redirect_state,
                &preload.report_context,
            )),
            _ => None,
        }
    }

    pub(super) fn new_window_xhr(
        xhr: v8::Global<v8::Object>,
        use_cors_preflight: bool,
        initiator_url: String,
        csp: crate::network_host::WindowCspRequestContext,
    ) -> Self {
        Self::Xhr {
            xhr,
            use_cors_preflight,
            csp: Box::new(csp),
            timing: Some(
                crate::context_bootstrap::FetchResourceTiming::from_captured_initiator(
                    "xmlhttprequest",
                    initiator_url,
                ),
            ),
        }
    }

    pub(super) fn request_initiator_type(&self) -> SubresourceRequestInitiatorType {
        match self {
            Self::InputImage(input) => input.request_initiator_type,
            Self::Image {
                request_initiator_type,
                ..
            }
            | Self::SvgUse {
                request_initiator_type,
                ..
            } => *request_initiator_type,
            Self::Media { .. }
            | Self::TextTrack { .. }
            | Self::Dictionary(_)
            | Self::ResponsePreload(_) => SubresourceRequestInitiatorType::Other,
            Self::StylesheetSubresource { .. } | Self::FontFace(_) => {
                SubresourceRequestInitiatorType::Css
            }
            _ => SubresourceRequestInitiatorType::Script,
        }
    }

    #[cfg(test)]
    pub(super) fn delays_document_load_event(&self) -> bool {
        matches!(
            self,
            Self::Image { .. }
                | Self::InputImage(_)
                | Self::Media { .. }
                | Self::TextTrack { .. }
                | Self::StylesheetSubresource { .. }
                | Self::SvgUse { .. }
        )
    }

    pub(super) fn document_visual_subresource_owner(
        &self,
    ) -> Option<crate::frame_owner_model::FrameDocumentTaskOwner> {
        match self {
            Self::StylesheetSubresource { binding, .. } => Some(binding.owner()),
            Self::SvgUse { load, .. } => Some(load.owner()),
            _ => None,
        }
    }

    pub(super) fn is_window_xhr(&self) -> bool {
        matches!(self, Self::Xhr { .. })
    }

    pub(super) fn use_cors_preflight(&self) -> bool {
        matches!(
            self,
            Self::Xhr {
                use_cors_preflight: true,
                ..
            }
        )
    }

    pub(super) fn is_window_fetch(&self) -> bool {
        matches!(self, Self::Fetch(_))
    }

    pub(super) fn is_window_event_source(&self) -> bool {
        matches!(self, Self::EventSource(_))
    }

    pub(super) fn window_fetch_keepalive(&self) -> bool {
        match self {
            Self::Fetch(fetch) => fetch.keepalive(),
            _ => false,
        }
    }

    pub(super) fn is_detached_window_fetch(&self) -> bool {
        match self {
            Self::Fetch(fetch) => fetch.is_detached(),
            _ => false,
        }
    }

    pub(super) fn window_fetch(&self) -> Option<&PendingWindowFetchContinuation> {
        match self {
            Self::Fetch(fetch) => Some(fetch),
            _ => None,
        }
    }

    pub(super) fn window_resource_timing_mut(
        &mut self,
    ) -> Option<&mut crate::context_bootstrap::FetchResourceTiming> {
        match self {
            Self::Fetch(fetch) => Some(&mut fetch.resource_timing),
            Self::InputImage(input) => Some(&mut input.timing),
            Self::SvgUse { timing, .. } => Some(timing),
            Self::Xhr { timing, .. } => timing.as_mut(),
            Self::EventSource(request) => Some(&mut request.timing),
            _ => None,
        }
    }
}

pub(super) struct PendingWindowFetchContinuation {
    pub(crate) upload: Option<crate::network_host::RequestUpload>,
    pub(super) intercepted_request: Option<Box<moli_fetch::Request>>,
    pub(super) response_metadata: Option<moli_fetch_types::FetchResponseMetadata>,
    initial_request_url: Url,
    promise: PendingWindowFetchPromise,
    resource_timing: crate::context_bootstrap::FetchResourceTiming,
    keepalive: bool,
    cache_mode: moli_fetch::RequestCacheMode,
    connect_policy: crate::document_runtime::DocumentConnectPolicySnapshot,
    csp_report_context: crate::network_host::WindowCspReportRequestContext,
    redirect_csp_state: crate::network_host::FetchCspRedirectState,
    redirect_mode: moli_fetch::RequestRedirectMode,
    integrity: String,
}

enum PendingWindowFetchPromise {
    Active(v8::Global<v8::PromiseResolver>),
    DetachedKeepalive,
}

impl PendingWindowFetchContinuation {
    pub(super) fn new(
        resolver: v8::Global<v8::PromiseResolver>,
        resource_timing: crate::context_bootstrap::FetchResourceTiming,
        initial_request_url: Url,
        keepalive: bool,
        cache_mode: moli_fetch::RequestCacheMode,
        connect_policy: crate::document_runtime::DocumentConnectPolicySnapshot,
        csp_report_context: crate::network_host::WindowCspReportRequestContext,
        redirect_mode: moli_fetch::RequestRedirectMode,
        integrity: String,
    ) -> Box<Self> {
        // Window Fetch ran the original URL's CSP check before registering
        // this continuation. Interception can subsequently replace that URL.
        let redirect_csp_state = crate::network_host::FetchCspRedirectState::new(&connect_policy);
        redirect_csp_state.record_checked_url(&initial_request_url, false);
        Box::new(Self {
            intercepted_request: None,
            response_metadata: None,
            initial_request_url,
            promise: PendingWindowFetchPromise::Active(resolver),
            resource_timing,
            upload: None,
            keepalive,
            cache_mode,
            redirect_csp_state,
            connect_policy,
            csp_report_context,
            redirect_mode,
            integrity,
        })
    }

    pub(super) fn with_intercepted_request(
        mut self: Box<Self>,
        request: moli_fetch::Request,
    ) -> Box<Self> {
        self.intercepted_request = Some(Box::new(request));
        self
    }

    pub(super) fn initial_request_url(&self) -> &Url {
        &self.initial_request_url
    }

    pub(super) fn cache_mode(&self) -> moli_fetch::RequestCacheMode {
        self.cache_mode
    }

    pub(super) fn resource_timing(&self) -> &crate::context_bootstrap::FetchResourceTiming {
        &self.resource_timing
    }

    pub(super) fn keepalive(&self) -> bool {
        self.keepalive
    }

    pub(super) fn is_detached(&self) -> bool {
        matches!(self.promise, PendingWindowFetchPromise::DetachedKeepalive)
    }

    pub(super) fn detach(&mut self) -> bool {
        if !self.keepalive || self.is_detached() {
            return false;
        }
        self.promise = PendingWindowFetchPromise::DetachedKeepalive;
        true
    }

    pub(super) fn into_resolver(self) -> Option<v8::Global<v8::PromiseResolver>> {
        match self.promise {
            PendingWindowFetchPromise::Active(resolver) => Some(resolver),
            PendingWindowFetchPromise::DetachedKeepalive => None,
        }
    }

    pub(super) fn resolver(&self) -> Option<&v8::Global<v8::PromiseResolver>> {
        match &self.promise {
            PendingWindowFetchPromise::Active(resolver) => Some(resolver),
            PendingWindowFetchPromise::DetachedKeepalive => None,
        }
    }

    pub(super) fn connect_policy(&self) -> &crate::document_runtime::DocumentConnectPolicySnapshot {
        &self.connect_policy
    }

    pub(super) fn csp_report_context(&self) -> &crate::network_host::WindowCspReportRequestContext {
        &self.csp_report_context
    }

    pub(super) fn redirect_csp_state(&self) -> &crate::network_host::FetchCspRedirectState {
        &self.redirect_csp_state
    }

    pub(super) fn redirect_mode(&self) -> moli_fetch::RequestRedirectMode {
        self.redirect_mode
    }

    pub(super) fn integrity(&self) -> &str {
        &self.integrity
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct ImageRequestKey {
    fetch: ImageFetchKey,
    density_bits: u64,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct ImageFetchKey {
    url: String,
    cors_mode: ImageRequestCorsMode,
    navigation_destination: Option<moli_fetch::NavigationRequestDestination>,
}

impl ImageRequestKey {
    pub(super) fn with_density(url: String, cors_mode: ImageRequestCorsMode, density: f64) -> Self {
        let density = if density == 0.0 { 0.0 } else { density };
        // A width descriptor divided by a zero source size has positive
        // infinite density. Preserve it so the image's natural dimensions
        // become zero instead of incorrectly falling back to 1x.
        debug_assert!(!density.is_nan() && density >= 0.0);
        Self {
            fetch: ImageFetchKey {
                url,
                cors_mode,
                navigation_destination: None,
            },
            density_bits: density.to_bits(),
        }
    }

    pub(super) fn with_navigation_destination(
        mut self,
        destination: moli_fetch::NavigationRequestDestination,
    ) -> Self {
        self.fetch.navigation_destination = Some(destination);
        self
    }

    pub(super) fn navigation_destination(
        &self,
    ) -> Option<moli_fetch::NavigationRequestDestination> {
        self.fetch.navigation_destination
    }

    pub(super) fn url(&self) -> &str {
        &self.fetch.url
    }

    pub(super) fn fetch_key(&self) -> &ImageFetchKey {
        &self.fetch
    }

    pub(super) fn matches_at_density(&self, selected: &Self, density: f64) -> bool {
        self.fetch == selected.fetch && density == selected.density()
    }

    pub(super) fn density(&self) -> f64 {
        f64::from_bits(self.density_bits)
    }
}

/// Native policy captured for the bitmap representation of an object/embed.
#[derive(Clone, Debug)]
pub(super) struct EmbeddedImageRequest {
    pub(super) destination: moli_fetch::NavigationRequestDestination,
    pub(super) redirect_check: Option<moli_fetch::RequestRedirectCheck>,
}

impl EmbeddedImageRequest {
    pub(super) fn apply(&self, request: moli_fetch::Request) -> moli_fetch::Request {
        let request = request
            .with_subframe_navigation_cookie_context()
            .with_navigation_destination(self.destination);
        match &self.redirect_check {
            Some(check) => request.with_redirect_check(check.clone()),
            None => request,
        }
    }
}
pub(super) struct PendingWebSocketConnection {
    #[cfg(any(test, feature = "devtools"))]
    pub(super) connector: Option<moli_fetch::CurlWebSocketConnector>,
    #[cfg(any(test, feature = "devtools"))]
    pub(super) socket_id: u64,
    #[cfg(any(test, feature = "devtools"))]
    pub(super) protocols: Vec<String>,
    #[cfg(any(test, feature = "devtools"))]
    pub(super) connect_options: moli_websocket::ConnectOptions,
}

pub(super) struct PendingWebSocketResponseState {
    pub(super) internal_id: u64,
    pub(super) socket_id: u64,
}

pub(super) enum PendingSubresourceExecutionContext {
    Window(crate::native_bridge::WindowExecutionContextBinding),
    WindowFetch(crate::native_bridge::WindowFetchContext),
    WindowNetworkOnly(crate::native_bridge::WindowExecutionContextIdentity),
    WindowDocumentNetworkOnly(crate::native_bridge::WindowDocumentNetworkRequestIdentity),
    DetachedWindowFetch(crate::native_bridge::DetachedWindowFetchContext),
    Adapter {
        dispatch_scope: crate::native_bridge::OwnerDispatchScope,
        context: v8::Global<v8::Context>,
    },
}

impl PendingSubresourceExecutionContext {
    pub(super) fn window(binding: crate::native_bridge::WindowExecutionContextBinding) -> Self {
        Self::Window(binding)
    }

    pub(super) fn window_fetch(context: crate::native_bridge::WindowFetchContext) -> Self {
        Self::WindowFetch(context)
    }

    pub(super) fn window_network_only(
        identity: crate::native_bridge::WindowExecutionContextIdentity,
    ) -> Self {
        Self::WindowNetworkOnly(identity)
    }

    pub(super) fn window_document_network_only(
        identity: crate::native_bridge::WindowDocumentNetworkRequestIdentity,
    ) -> Self {
        Self::WindowDocumentNetworkOnly(identity)
    }

    pub(super) fn adapter(
        dispatch_scope: crate::native_bridge::OwnerDispatchScope,
        context: v8::Global<v8::Context>,
    ) -> Self {
        Self::Adapter {
            dispatch_scope,
            context,
        }
    }

    /// Window whose request policy and host-side continuation scope apply.
    ///
    /// `WindowFetch` derives both this scope and its script realm from one
    /// authorized receiver. They remain separate fields because a keepalive
    /// request may outlive JS delivery, not because callers may pair unrelated
    /// realms and Windows.
    pub(super) fn dispatch_scope(&self) -> crate::native_bridge::OwnerDispatchScope {
        match self {
            Self::Window(binding) => binding.dispatch_scope(),
            Self::WindowFetch(context) => context.request_target().dispatch_scope(),
            Self::WindowNetworkOnly(identity) => identity.dispatch_scope(),
            Self::WindowDocumentNetworkOnly(identity) => identity.dispatch_scope(),
            Self::DetachedWindowFetch(context) => context.request_target().dispatch_scope(),
            Self::Adapter { dispatch_scope, .. } => *dispatch_scope,
        }
    }

    pub(super) fn context_global(&self) -> Option<&v8::Global<v8::Context>> {
        match self {
            Self::Window(binding) => Some(binding.context_global()),
            Self::WindowFetch(context) => Some(context.script_realm().context_global()),
            Self::WindowNetworkOnly(_)
            | Self::WindowDocumentNetworkOnly(_)
            | Self::DetachedWindowFetch(_) => None,
            Self::Adapter { context, .. } => Some(context),
        }
    }

    pub(super) fn window_realm_binding(
        &self,
    ) -> Option<&crate::native_bridge::WindowExecutionContextBinding> {
        match self {
            Self::Window(binding) => Some(binding),
            Self::WindowFetch(context) => Some(context.script_realm()),
            Self::WindowNetworkOnly(_)
            | Self::WindowDocumentNetworkOnly(_)
            | Self::DetachedWindowFetch(_)
            | Self::Adapter { .. } => None,
        }
    }

    #[cfg(test)]
    pub(super) fn active_window_fetch_context(
        &self,
    ) -> Option<&crate::native_bridge::WindowFetchContext> {
        match self {
            Self::WindowFetch(context) => Some(context),
            _ => None,
        }
    }

    pub(super) fn window_request_target(&self) -> Option<crate::native_bridge::WindowTaskTarget> {
        match self {
            Self::Window(binding) => Some(crate::native_bridge::WindowTaskTarget::new(
                binding.dispatch_scope(),
                binding.owner(),
            )),
            Self::WindowFetch(context) => Some(context.request_target()),
            Self::WindowNetworkOnly(identity) => Some(crate::native_bridge::WindowTaskTarget::new(
                identity.dispatch_scope(),
                identity.owner(),
            )),
            Self::WindowDocumentNetworkOnly(_)
            | Self::DetachedWindowFetch(_)
            | Self::Adapter { .. } => None,
        }
    }

    pub(super) fn window_realm_owner(
        &self,
    ) -> Option<crate::native_bridge::WindowExecutionContextOwner> {
        match self {
            Self::Window(binding) => Some(binding.owner()),
            Self::WindowFetch(context) => Some(context.script_realm().owner()),
            Self::WindowNetworkOnly(identity) => Some(identity.owner()),
            Self::WindowDocumentNetworkOnly(_)
            | Self::DetachedWindowFetch(_)
            | Self::Adapter { .. } => None,
        }
    }

    pub(super) fn realm_token(
        &self,
    ) -> Option<crate::native_bridge::RuntimeObservableContextToken> {
        match self {
            Self::Window(binding) => Some(binding.realm_token()),
            Self::WindowFetch(context) => Some(context.script_realm().realm_token()),
            Self::WindowNetworkOnly(identity) => Some(identity.realm_token()),
            Self::WindowDocumentNetworkOnly(_)
            | Self::DetachedWindowFetch(_)
            | Self::Adapter { .. } => None,
        }
    }

    pub(super) fn is_window_network_only(&self) -> bool {
        matches!(
            self,
            Self::WindowNetworkOnly(_) | Self::WindowDocumentNetworkOnly(_)
        )
    }

    pub(super) fn window_network_only_identity(
        &self,
    ) -> Option<crate::native_bridge::WindowExecutionContextIdentity> {
        match self {
            Self::WindowNetworkOnly(identity) => Some(*identity),
            _ => None,
        }
    }

    pub(super) fn window_document_network_only_identity(
        &self,
    ) -> Option<crate::native_bridge::WindowDocumentNetworkRequestIdentity> {
        match self {
            Self::WindowDocumentNetworkOnly(identity) => Some(*identity),
            _ => None,
        }
    }

    pub(super) fn detached_window_fetch_context(
        &self,
    ) -> Option<crate::native_bridge::DetachedWindowFetchContext> {
        match self {
            Self::DetachedWindowFetch(context) => Some(*context),
            _ => None,
        }
    }

    pub(super) fn detached_window_fetch_identity(
        &self,
    ) -> Option<(
        crate::native_bridge::WindowExecutionContextOwner,
        crate::native_bridge::RuntimeObservableContextToken,
    )> {
        let context = self.detached_window_fetch_context()?;
        Some((
            context.request_target().owner(),
            context.script_realm_token(),
        ))
    }
}

pub(super) struct PendingSubresourceFetchState {
    // Element and CSS loads retain the original request and SW client across
    // interception; resuming must not reconstruct them from the current Page.
    pub(super) dispatch: Option<Box<crate::network_host::SubresourceRequestDispatch>>,
    pub(super) redirect_headers: Option<moli_fetch::RequestHeaders>,
    pub(super) request_origin: moli_url::WebOrigin,
    pub(super) info: PendingSubresourceFetchInfo,
    pub(super) load: crate::network::loads::ResourceLoadLease,
    pub(super) execution_context: PendingSubresourceExecutionContext,
    pub(super) credentials_mode: moli_fetch::RequestCredentialsMode,
    pub(super) request_mode: moli_fetch::RequestMode,
    pub(super) network_partition_key: Option<String>,
    pub(super) policy_context: SubresourcePolicyContext,
    pub(super) continuation: PendingSubresourceContinuation,
    // Window fetches that need CORS preflight emit the actual request-start
    // after the preflight record, not when the pending fetch is registered.
    pub(super) deferred_request_started: bool,
    pub(super) blob_url_entry: Option<crate::network_host::CapturedBlobUrl>,
}

impl PendingSubresourceFetchState {
    pub(super) fn network_credentials_mode(&self) -> moli_fetch::RequestCredentialsMode {
        self.policy_context
            .network_credentials_mode(self.request_mode, self.credentials_mode)
    }

    pub(super) fn detach_keepalive_window_fetch(&mut self) -> bool {
        let PendingSubresourceExecutionContext::WindowFetch(context) = &self.execution_context
        else {
            return false;
        };
        if !self.continuation.window_fetch_keepalive() {
            return false;
        }
        // Detaching a keepalive request intentionally drops the V8 Global but
        // preserves both logical addresses: the request target remains useful
        // for network/CSP observation, while the promise realm locator is kept
        // only for diagnostics and must never be used for JS delivery.
        let detached_context = context.detached();
        let PendingSubresourceContinuation::Fetch(fetch) = &mut self.continuation else {
            return false;
        };
        if !fetch.detach() {
            return false;
        }
        self.execution_context =
            PendingSubresourceExecutionContext::DetachedWindowFetch(detached_context);
        true
    }
}

pub(super) struct PendingSubresourceResponseState {
    pub(super) body_is_null: Option<bool>,
    pub(super) pending: PendingSubresourceFetchState,
    pub(super) request_url: Url,
    pub(super) request_method: String,
    pub(super) request_headers: moli_fetch::RequestHeaders,
    pub(super) request_body: Option<moli_fetch::RequestBody>,
    pub(super) response: NavigationResponse,
    #[cfg(any(test, feature = "devtools"))]
    pub(super) details: PendingSubresourceResponseDetails,
}

pub(super) struct PendingSubresourceAuthState {
    pub(super) body_is_null: Option<bool>,
    pub(super) consumed_preload: bool,
    pub(super) pending: PendingSubresourceFetchState,
    #[cfg(any(test, feature = "devtools"))]
    pub(super) response: PendingSubresourceAuthResponse,
}

#[cfg(any(test, feature = "devtools"))]
pub(super) struct PendingSubresourceAuthResponse {
    pub(super) request_url: Url,
    pub(super) request_method: String,
    pub(super) request_headers: moli_fetch::RequestHeaders,
    pub(super) request_body: Option<moli_fetch::RequestBody>,
    pub(super) intercept_response: bool,
    pub(super) initial_network_request_headers: Option<Vec<(String, String)>>,
    pub(super) response: NavigationResponse,
    pub(super) encoded: Option<crate::resource::EncodedImage>,
    pub(super) response_status_text: Option<String>,
    pub(super) skip_fetch_security_validation: bool,
    pub(super) response_filter: Option<AsyncSubresourceFetchResponseFilter>,
}

#[cfg(any(test, feature = "devtools"))]
pub(super) struct PendingSubresourceResponseDetails {
    pub(super) encoded: Option<crate::resource::EncodedImage>,
    pub(super) response_status_text: Option<String>,
    pub(super) skip_fetch_security_validation: bool,
    pub(super) response_filter: Option<AsyncSubresourceFetchResponseFilter>,
}

pub(super) struct RunningSubresourceFetchState {
    pub(super) pending: PendingSubresourceFetchState,
    pub(super) request_url: Url,
    pub(super) request_method: String,
    pub(super) request_headers: moli_fetch::RequestHeaders,
    pub(super) request_body: Option<moli_fetch::RequestBody>,
    pub(super) intercept_response: bool,
    pub(super) handle_auth_requests: bool,
    pub(super) initial_auth_network_request_headers: Option<Vec<(String, String)>>,
}

#[derive(Debug)]
pub(super) struct AsyncSubresourceFetchCompletion {
    pub(super) body_is_null: Option<bool>,
    pub(super) internal_id: u64,
    pub(super) request_url: Url,
    pub(super) request_method: String,
    pub(super) request_headers: moli_fetch::RequestHeaders,
    pub(super) request_body: Option<moli_fetch::RequestBody>,
    pub(super) response_status_text: Option<String>,
    /// Successful SW responses are already validated; network fallback keeps this false.
    pub(super) skip_fetch_security_validation: bool,
    pub(super) response_filter: Option<AsyncSubresourceFetchResponseFilter>,
    pub(super) network_error_text: Option<String>,
    pub(super) result: AsyncSubresourceFetchResult,
}

#[derive(Debug)]
pub(super) enum AsyncSubresourceFetchResult {
    Response(NavigationResponse),
    ChildDocumentResponse {
        response: NavigationResponse,
        body: Option<crate::network::ResourceInterceptionBody>,
        reserved_client: Option<crate::runtime::RendererReservedServiceWorkerClient>,
    },
    Image {
        response: NavigationResponse,
        encoded: crate::resource::EncodedImage,
    },
    Failure(String),
    /// The preload producer already reported this failed fetch.
    PreloadFailure(String),
}

impl AsyncSubresourceFetchResult {
    pub(super) fn bind_child_response(
        self,
        continuation: &mut PendingSubresourceContinuation,
    ) -> Self {
        if let Self::ChildDocumentResponse {
            response,
            body,
            reserved_client,
        } = self
        {
            let PendingSubresourceContinuation::ChildDocument(fetch) = continuation else {
                unreachable!("child response must retain its navigation owner")
            };
            fetch.bind_response_resources(body, reserved_client);
            Self::Response(response)
        } else {
            self
        }
    }

    pub(super) fn from_image_result(
        result: std::result::Result<(NavigationResponse, crate::resource::EncodedImage), String>,
    ) -> Self {
        match result {
            Ok((response, encoded)) => Self::Image { response, encoded },
            Err(error) => Self::Failure(error),
        }
    }

    pub(super) fn from_image_parts(
        result: std::result::Result<NavigationResponse, String>,
        encoded: Option<crate::resource::EncodedImage>,
    ) -> Self {
        match (result, encoded) {
            (Ok(response), Some(encoded)) => Self::Image { response, encoded },
            (Ok(response), None) => Self::Response(response),
            (Err(error), _) => Self::Failure(error),
        }
    }

    #[cfg(test)]
    pub(super) fn into_result(self) -> std::result::Result<NavigationResponse, String> {
        match self {
            Self::Response(response)
            | Self::Image { response, .. }
            | Self::ChildDocumentResponse { response, .. } => Ok(response),
            Self::Failure(error) | Self::PreloadFailure(error) => Err(error),
        }
    }

    #[cfg(test)]
    pub(super) fn as_ref(&self) -> std::result::Result<&NavigationResponse, &String> {
        match self {
            Self::Response(response)
            | Self::Image { response, .. }
            | Self::ChildDocumentResponse { response, .. } => Ok(response),
            Self::Failure(error) | Self::PreloadFailure(error) => Err(error),
        }
    }

    #[cfg(test)]
    pub(super) fn encoded(&self) -> Option<&moli_parkable_image::ParkableImage> {
        match self {
            Self::Image { encoded, .. } => Some(&encoded.payload),
            Self::Response(_)
            | Self::ChildDocumentResponse { .. }
            | Self::Failure(_)
            | Self::PreloadFailure(_) => None,
        }
    }

    #[cfg(test)]
    pub(super) fn is_ok(&self) -> bool {
        !matches!(self, Self::Failure(_) | Self::PreloadFailure(_))
    }

    #[cfg(test)]
    pub(super) fn err(self) -> Option<String> {
        match self {
            Self::Failure(error) | Self::PreloadFailure(error) => Some(error),
            Self::Response(_) | Self::Image { .. } | Self::ChildDocumentResponse { .. } => None,
        }
    }

    #[cfg(test)]
    pub(super) fn expect(self, message: &str) -> NavigationResponse {
        match self {
            Self::Response(response)
            | Self::Image { response, .. }
            | Self::ChildDocumentResponse { response, .. } => response,
            Self::Failure(error) | Self::PreloadFailure(error) => panic!("{message}: {error:?}"),
        }
    }

    #[cfg(test)]
    pub(super) fn expect_err(self, message: &str) -> String {
        match self {
            Self::Failure(error) | Self::PreloadFailure(error) => error,
            Self::Response(response)
            | Self::Image { response, .. }
            | Self::ChildDocumentResponse { response, .. } => {
                panic!("{message}: {response:?}")
            }
        }
    }
}

impl From<std::result::Result<NavigationResponse, String>> for AsyncSubresourceFetchResult {
    fn from(result: std::result::Result<NavigationResponse, String>) -> Self {
        match result {
            Ok(response) => Self::Response(response),
            Err(error) => Self::Failure(error),
        }
    }
}

pub(super) use moli_fetch_types::FetchResponseType;

/// Fetch delivery is separate from the Response's intrinsic metadata. In
/// particular, forwarding a network Response through a Service Worker changes
/// transfer accounting, but must preserve its filtering and timing permission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum AsyncSubresourceFetchResponseFilter {
    Network(FetchResponseType),
    ServiceWorker(std::sync::Arc<moli_fetch_types::FetchResponseMetadata>),
}

impl From<FetchResponseType> for AsyncSubresourceFetchResponseFilter {
    fn from(response_type: FetchResponseType) -> Self {
        Self::Network(response_type)
    }
}

impl AsyncSubresourceFetchResponseFilter {
    pub(super) fn service_worker(metadata: moli_fetch_types::FetchResponseMetadata) -> Self {
        Self::ServiceWorker(std::sync::Arc::new(metadata))
    }

    pub(super) fn response_type(&self) -> FetchResponseType {
        match self {
            Self::Network(kind) => *kind,
            Self::ServiceWorker(metadata) => match metadata.response_type {
                FetchResponseType::Default => FetchResponseType::Basic,
                kind => kind,
            },
        }
    }

    pub(super) fn service_worker_metadata(
        &self,
    ) -> Option<&moli_fetch_types::FetchResponseMetadata> {
        match self {
            Self::Network(_) => None,
            Self::ServiceWorker(metadata) => Some(metadata),
        }
    }

    pub(super) fn is_readable(&self) -> bool {
        self.response_type().is_readable()
    }
}

impl From<AsyncSubresourceFetchResponseFilter> for moli_fetch::PreloadResponseFilter {
    fn from(filter: AsyncSubresourceFetchResponseFilter) -> Self {
        match filter {
            AsyncSubresourceFetchResponseFilter::Network(kind) => Self::Network(kind),
            AsyncSubresourceFetchResponseFilter::ServiceWorker(metadata) => {
                Self::ServiceWorker((*metadata).clone())
            }
        }
    }
}

impl From<moli_fetch::PreloadResponseFilter> for AsyncSubresourceFetchResponseFilter {
    fn from(filter: moli_fetch::PreloadResponseFilter) -> Self {
        match filter {
            moli_fetch::PreloadResponseFilter::Network(kind) => Self::Network(kind),
            moli_fetch::PreloadResponseFilter::ServiceWorker(metadata) => {
                Self::service_worker(metadata)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct SubresourcePolicyContext {
    /// HTTPS state of the settings object; HTTP localhost is not HTTPS.
    pub(super) https_state: bool,
    pub(super) mixed_content_policy: moli_fetch::RequestMixedContentPolicy,
    pub(super) cross_origin_embedder_policy:
        crate::cross_origin_isolation::CrossOriginEmbedderPolicy,
    pub(super) cross_origin_embedder_policy_report_only:
        crate::cross_origin_isolation::CrossOriginEmbedderPolicy,
    pub(super) document_isolation_policy: crate::cross_origin_isolation::DocumentIsolationPolicy,
    pub(super) cross_origin_isolated: bool,
}

impl SubresourcePolicyContext {
    pub(super) fn mixed_content_policy(self) -> moli_fetch::RequestMixedContentPolicy {
        self.mixed_content_policy
    }

    pub(super) fn from_document_policy(policy: &DocumentPolicyContainer) -> Self {
        Self {
            https_state: false,
            mixed_content_policy: Default::default(),
            cross_origin_embedder_policy: policy.cross_origin_embedder_policy,
            cross_origin_embedder_policy_report_only: policy
                .cross_origin_embedder_policy_report_only,
            document_isolation_policy: policy.document_isolation_policy,
            cross_origin_isolated: policy.cross_origin_isolated
                && policy.allows_cross_origin_isolation(),
        }
    }

    /// Select network credentials without changing the author-visible Request.
    /// SameOrigin reuses Fetch's per-hop credential gate, including its sticky
    /// omission after a redirect leaves the client origin. Neither policy is
    /// conditional on the agent cluster's crossOriginIsolated capability.
    pub(super) fn network_credentials_mode(
        self,
        mode: moli_fetch::RequestMode,
        credentials: moli_fetch::RequestCredentialsMode,
    ) -> moli_fetch::RequestCredentialsMode {
        if mode == moli_fetch::RequestMode::NoCors
            && credentials == moli_fetch::RequestCredentialsMode::Include
            && (self.cross_origin_embedder_policy
                == crate::cross_origin_isolation::CrossOriginEmbedderPolicy::Credentialless
                || self.document_isolation_policy
                    == crate::cross_origin_isolation::DocumentIsolationPolicy::IsolateAndCredentialless)
        {
            moli_fetch::RequestCredentialsMode::SameOrigin
        } else {
            credentials
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct AsyncSubresourceNetworkContext {
    pub(super) request_origin: moli_url::WebOrigin,
    pub(super) frame_id: Option<String>,
    pub(super) document_url: Url,
    pub(super) resource_type: SubresourceResourceType,
    pub(super) policy_context: SubresourcePolicyContext,
}

#[derive(Debug)]
pub(super) struct AsyncSubresourceStreamingStarted {
    pub(super) capture: Option<crate::network::ResourceInterceptionBody>,
    pub(super) skip_fetch_security_validation: bool,
    pub(super) response_filter: Option<AsyncSubresourceFetchResponseFilter>,
    pub(super) internal_id: u64,
    pub(super) request_url: Url,
    pub(super) request_method: String,
    pub(super) request_headers: moli_fetch::RequestHeaders,
    pub(super) request_body: Option<moli_fetch::RequestBody>,
    pub(super) body_source_id: NetworkBodySourceId,
    pub(super) head: moli_fetch::ResponseHead,
    pub(super) network_request_headers: Option<Vec<(String, String)>>,
}

#[derive(Debug)]
pub(super) struct AsyncSubresourceStreamingChunk {
    pub(super) capacity: Option<tokio::sync::OwnedSemaphorePermit>,
    pub(super) body_source_id: NetworkBodySourceId,
    pub(super) bytes: Vec<u8>,
}

#[derive(Debug)]
pub(super) struct AsyncSubresourceStreamingFinished {
    pub(super) internal_id: u64,
    pub(super) body_source_id: NetworkBodySourceId,
    pub(super) result: std::result::Result<(), String>,
}

/// PageVm-local identity needed to authorize one async-subresource networking
/// event before it can touch request or body-stream state.
///
/// The stable Page envelope adds the root renderer Document token. Keeping the
/// phase in this target prevents a completion, stream start, chunk, or finish
/// from being accepted merely because one of their numeric ids was reused by
/// another kind of resident.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AsyncSubresourceFetchEventTarget {
    RequestUpload {
        internal_id: u64,
    },
    RedirectAdmission {
        internal_id: u64,
    },
    DocumentAbort {
        internal_id: u64,
    },
    /// The violation carries its source Document's reporting authority and
    /// remains reportable after the originating fetch has settled or aborted.
    ContentSecurityPolicyViolation,
    ResourceTiming {
        target: crate::native_bridge::WindowExecutionContextIdentity,
    },
    ResponseLinks {
        owner: crate::native_bridge::WindowDocumentOwner,
        loader: crate::network::context::DocumentResourceLoaderIdentity,
    },
    Upload {
        internal_id: u64,
    },
    Completion {
        internal_id: u64,
    },
    StreamingStart {
        internal_id: u64,
        body_source_id: NetworkBodySourceId,
    },
    StreamingChunk {
        body_source_id: NetworkBodySourceId,
    },
    StreamingFinish {
        internal_id: u64,
        body_source_id: NetworkBodySourceId,
    },
    /// A producer-captured network fact has no live JS request owner. It is
    /// still namespaced by the root Document in the Page task envelope.
    ObservedNetworkRecord,
}

#[derive(Debug)]
pub(super) enum AsyncSubresourceFetchEvent {
    RequestBodyProducer {
        internal_id: u64,
        producer: crate::context_bootstrap::RequestBodyProducer,
    },
    RequestUploadReady {
        internal_id: u64,
        result: Result<(), moli_fetch::UploadBodyError>,
    },
    RedirectAdmission {
        internal_id: u64,
        admission: crate::network_host::RedirectAdmission,
    },
    InterceptedXhrCompleted(Box<crate::network_host::controlled_resource::ResourceLoadResult>),
    InterceptedXhrStreamingStarted {
        info: Box<PendingSubresourceFetchInfo>,
        started: Box<AsyncSubresourceStreamingStarted>,
        body: crate::network::ResourceInterceptionBody,
    },
    DocumentAbort {
        internal_id: u64,
    },
    ContentSecurityPolicyViolation {
        report_context: Box<crate::network_host::WindowCspReportRequestContext>,
        violation: Box<crate::content_security_policy::ContentSecurityPolicyUrlViolation>,
    },
    Upload {
        internal_id: u64,
        report: moli_fetch::UploadReport,
    },
    Completion(Box<AsyncSubresourceFetchCompletion>),
    ObservedNetworkRecord(Box<SubresourceNetworkRecord>),
    RequestExtraInfo {
        internal_id: u64,
        redirects: Vec<NavigationRedirect>,
        info: Box<moli_fetch::NetworkRequestExtraInfo>,
    },
    ResourceTiming {
        target: crate::native_bridge::WindowExecutionContextIdentity,
        entry: Box<crate::context_bootstrap::ResourcePerformanceEntry>,
    },
    ResponseLinks(Box<crate::response_links::SubresourceResponseLinks>),
    StreamingStarted(Box<AsyncSubresourceStreamingStarted>),
    StreamingChunk(AsyncSubresourceStreamingChunk),
    StreamingFinished(AsyncSubresourceStreamingFinished),
}

impl AsyncSubresourceFetchEvent {
    pub(crate) fn target(&self) -> AsyncSubresourceFetchEventTarget {
        match self {
            Self::ResourceTiming { target, .. } => {
                AsyncSubresourceFetchEventTarget::ResourceTiming { target: *target }
            }
            Self::RequestBodyProducer { internal_id, .. } => {
                AsyncSubresourceFetchEventTarget::RequestUpload {
                    internal_id: *internal_id,
                }
            }
            Self::RequestUploadReady { internal_id, .. } => {
                AsyncSubresourceFetchEventTarget::RequestUpload {
                    internal_id: *internal_id,
                }
            }
            Self::RedirectAdmission { internal_id, .. } => {
                AsyncSubresourceFetchEventTarget::RedirectAdmission {
                    internal_id: *internal_id,
                }
            }
            Self::InterceptedXhrCompleted(completed) => {
                AsyncSubresourceFetchEventTarget::Completion {
                    internal_id: completed.info.internal_id,
                }
            }
            Self::DocumentAbort { internal_id } => {
                AsyncSubresourceFetchEventTarget::DocumentAbort {
                    internal_id: *internal_id,
                }
            }
            Self::ContentSecurityPolicyViolation { .. } => {
                AsyncSubresourceFetchEventTarget::ContentSecurityPolicyViolation
            }
            Self::Upload { internal_id, .. } => AsyncSubresourceFetchEventTarget::Upload {
                internal_id: *internal_id,
            },
            Self::Completion(completion) => AsyncSubresourceFetchEventTarget::Completion {
                internal_id: completion.internal_id,
            },
            Self::RequestExtraInfo { internal_id, .. } => {
                AsyncSubresourceFetchEventTarget::Completion {
                    internal_id: *internal_id,
                }
            }
            Self::ObservedNetworkRecord(_) => {
                AsyncSubresourceFetchEventTarget::ObservedNetworkRecord
            }
            Self::InterceptedXhrStreamingStarted { started, .. } => {
                AsyncSubresourceFetchEventTarget::StreamingStart {
                    internal_id: started.internal_id,
                    body_source_id: started.body_source_id,
                }
            }
            Self::ResponseLinks(links) => AsyncSubresourceFetchEventTarget::ResponseLinks {
                owner: links.owner,
                loader: links.loader,
            },
            Self::StreamingStarted(started) => AsyncSubresourceFetchEventTarget::StreamingStart {
                internal_id: started.internal_id,
                body_source_id: started.body_source_id,
            },
            Self::StreamingChunk(chunk) => AsyncSubresourceFetchEventTarget::StreamingChunk {
                body_source_id: chunk.body_source_id,
            },
            Self::StreamingFinished(finished) => {
                AsyncSubresourceFetchEventTarget::StreamingFinish {
                    internal_id: finished.internal_id,
                    body_source_id: finished.body_source_id,
                }
            }
        }
    }
}

#[derive(Debug)]
pub(super) enum ServiceWorkerRegistrationResult {
    LookupFailed,
    Register(
        std::result::Result<
            ServiceWorkerRegistrationObjectInfo,
            crate::service_worker_runtime::ServiceWorkerRegistrationError,
        >,
    ),
    Matching(Option<ServiceWorkerRegistrationObjectInfo>),
    All(Vec<ServiceWorkerRegistrationObjectInfo>),
}

#[derive(Debug)]
pub(super) struct ServiceWorkerRegistrationCompletion {
    pub(super) request_id: ServiceWorkerRegistrationRequestId,
    pub(super) document_owner: crate::window_document_identity::WindowDocumentOwner,
    pub(super) result: ServiceWorkerRegistrationResult,
}

/// Registration identities captured by a ServiceWorkerContainer lookup.
#[derive(Debug)]
pub(crate) enum ServiceWorkerRegistrationQueryResult {
    One(Option<Box<crate::service_worker_runtime::ServiceWorkerRegistrationSnapshot>>),
    All(Vec<crate::service_worker_runtime::ServiceWorkerRegistrationSnapshot>),
}

#[derive(Debug)]
pub(super) struct ServiceWorkerReadyCompletion {
    pub(super) request_id: ServiceWorkerReadyRequestId,
    pub(super) document_owner: crate::window_document_identity::WindowDocumentOwner,
    pub(super) registration: ServiceWorkerRegistrationObjectInfo,
}

#[derive(Debug)]
pub(super) struct ServiceWorkerUnregisterCompletion {
    pub(super) request_id: ServiceWorkerUnregisterRequestId,
    pub(super) document_owner: crate::window_document_identity::WindowDocumentOwner,
    pub(super) result: Result<bool, crate::service_worker_runtime::ServiceWorkerRegistrationError>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ServiceWorkerWindowClientTarget {
    pub(super) client_id: crate::service_worker_runtime::ServiceWorkerClientId,
    pub(super) document_owner: crate::window_document_identity::WindowDocumentOwner,
}

#[derive(Debug)]
pub(super) struct ServiceWorkerClientMessageCompletion {
    pub(super) target: ServiceWorkerWindowClientTarget,
    pub(super) source_version_id: crate::service_worker_runtime::ServiceWorkerVersionId,
    pub(super) source_script_url: url::Url,
    pub(super) published_source:
        Option<std::sync::Arc<crate::context_bootstrap::PublishedServiceWorker>>,
    pub(super) payload: crate::structured_clone::V8StructuredClonePayload,
}

#[derive(Debug)]
pub(super) struct ServiceWorkerClientMessagePublication {
    pub(super) target: ServiceWorkerWindowClientTarget,
    pub(super) source: ServiceWorkerObjectInfo,
    pub(super) payload: crate::structured_clone::V8StructuredClonePayload,
}

/// Message data for a Worker client destination.
#[derive(Debug)]
pub(super) struct ServiceWorkerClientMessageData {
    pub(super) source_version_id: crate::service_worker_runtime::ServiceWorkerVersionId,
    pub(super) source_script_url: url::Url,
    pub(super) source_state: &'static str,
    pub(super) payload: crate::structured_clone::V8StructuredClonePayload,
}

#[derive(Debug)]
pub(super) struct ServiceWorkerClientNavigateRequestCompletion {
    pub(super) target: ServiceWorkerWindowClientTarget,
    pub(super) request_id: ServiceWorkerClientNavigateRequestId,
    pub(super) source_version_id: crate::service_worker_runtime::ServiceWorkerVersionId,
    pub(super) source_run: crate::runtime::RendererServiceWorkerRunIdentity,
    pub(super) url: url::Url,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ServiceWorkerClientNavigateContinuation {
    pub(super) request_id: ServiceWorkerClientNavigateRequestId,
    pub(super) source_version_id: crate::service_worker_runtime::ServiceWorkerVersionId,
    pub(super) source_run: crate::runtime::RendererServiceWorkerRunIdentity,
}

#[derive(Debug)]
pub(super) struct ServiceWorkerClientNavigateCompletion {
    pub(super) request_id: ServiceWorkerClientNavigateRequestId,
    pub(super) source_version_id: crate::service_worker_runtime::ServiceWorkerVersionId,
    pub(super) source_run: crate::runtime::RendererServiceWorkerRunIdentity,
    pub(super) result: std::result::Result<
        Option<crate::service_worker_runtime::ServiceWorkerClientSnapshot>,
        crate::service_worker_runtime::ServiceWorkerClientNavigateError,
    >,
}

#[derive(Debug)]
pub(super) struct ServiceWorkerWindowClientStateRequest {
    pub(super) target: ServiceWorkerWindowClientTarget,
    pub(super) reply: crate::service_worker_runtime::ServiceWorkerWindowClientStateReply,
}

#[derive(Debug)]
pub(super) struct ServiceWorkerClientFocusRequestCompletion {
    pub(super) target: ServiceWorkerWindowClientTarget,
    pub(super) request_id: ServiceWorkerClientFocusRequestId,
    pub(super) source_version_id: crate::service_worker_runtime::ServiceWorkerVersionId,
    pub(super) source_run: crate::runtime::RendererServiceWorkerRunIdentity,
}

#[derive(Debug)]
pub(super) struct ServiceWorkerClientFocusCompletion {
    pub(super) request_id: ServiceWorkerClientFocusRequestId,
    pub(super) source_version_id: crate::service_worker_runtime::ServiceWorkerVersionId,
    pub(super) source_run: crate::runtime::RendererServiceWorkerRunIdentity,
    pub(super) result: std::result::Result<
        crate::service_worker_runtime::ServiceWorkerClientSnapshot,
        crate::service_worker_runtime::ServiceWorkerClientFocusError,
    >,
}

#[derive(Debug)]
pub(super) struct ServiceWorkerClientsOpenWindowRequestCompletion {
    pub(super) host: ServiceWorkerWindowClientTarget,
    pub(super) request_id: ServiceWorkerClientsOpenWindowRequestId,
    pub(super) source_version_id: crate::service_worker_runtime::ServiceWorkerVersionId,
    pub(super) source_run: crate::runtime::RendererServiceWorkerRunIdentity,
    pub(super) url: url::Url,
}

#[derive(Debug)]
pub(super) struct ServiceWorkerClientsOpenWindowCompletion {
    pub(super) request_id: ServiceWorkerClientsOpenWindowRequestId,
    pub(super) source_version_id: crate::service_worker_runtime::ServiceWorkerVersionId,
    pub(super) source_run: crate::runtime::RendererServiceWorkerRunIdentity,
    pub(super) result: std::result::Result<
        Option<crate::service_worker_runtime::ServiceWorkerClientSnapshot>,
        crate::service_worker_runtime::ServiceWorkerClientsOpenWindowError,
    >,
}

#[derive(Debug)]
pub(super) struct ServiceWorkerNotificationActionNavigateRequestCompletion {
    pub(super) host: ServiceWorkerWindowClientTarget,
    pub(super) url: url::Url,
}

#[derive(Debug, Clone)]
pub(super) enum ServiceWorkerLifecycleClientEvent {
    UpdateFound,
    WorkerStateChanged(Arc<ServiceWorkerObjectStateChange>),
}

#[derive(Debug)]
pub(super) struct ServiceWorkerObjectStateChange {
    pub(super) version_id: ServiceWorkerVersionId,
    pub(super) state: ServiceWorkerVersionLifecycleState,
    pub(super) observers: Vec<Weak<ServiceWorkerObjectObservation>>,
}

impl ServiceWorkerObjectStateChange {
    pub(super) fn observes(&self, observation: &Arc<ServiceWorkerObjectObservation>) -> bool {
        self.observers
            .iter()
            .any(|candidate| std::ptr::eq(candidate.as_ptr(), Arc::as_ptr(observation)))
    }
}

#[derive(Debug)]
pub(crate) struct ServiceWorkerWindowSubscription {
    pub(crate) receiver: Arc<ServiceWorkerWindowReceiver>,
    pub(crate) sender: crate::page_task_queue::RendererPageServiceWorkerTaskSender,
}

#[derive(Debug)]
pub(crate) struct ServiceWorkerWindowReceiver {
    pub(crate) window: crate::window_document_identity::WindowIdentity,
    pub(crate) storage_key: String,
    pending_controller: parking_lot::Mutex<Option<ServiceWorkerObjectInfo>>,
}

impl ServiceWorkerWindowSubscription {
    pub(crate) fn new(
        window: crate::window_document_identity::WindowIdentity,
        storage_key: String,
        sender: crate::page_task_queue::RendererPageServiceWorkerTaskSender,
    ) -> Self {
        Self {
            receiver: Arc::new(ServiceWorkerWindowReceiver {
                window,
                storage_key,
                pending_controller: Default::default(),
            }),
            sender,
        }
    }
}

impl ServiceWorkerWindowReceiver {
    pub(crate) fn set_pending_controller(&self, controller: Option<ServiceWorkerObjectInfo>) {
        *self.pending_controller.lock() = controller;
    }

    pub(crate) fn take_pending_controller(&self) -> Option<ServiceWorkerObjectInfo> {
        self.pending_controller.lock().take()
    }

    #[cfg(test)]
    pub(crate) fn pending_controller_state_for_test(
        &self,
    ) -> Option<ServiceWorkerVersionLifecycleState> {
        self.pending_controller
            .lock()
            .as_ref()
            .map(|info| info.snapshot.lifecycle_state())
    }

    pub(super) fn update_pending_controller(
        &self,
        storage_key: &str,
        changes: &[Arc<ServiceWorkerObjectStateChange>],
    ) -> bool {
        if self.storage_key != storage_key || changes.is_empty() {
            return false;
        }
        let mut pending = self.pending_controller.lock();
        let Some(info) = pending.as_mut() else {
            return false;
        };
        let Some(change) = changes.iter().find(|change| {
            change.version_id == info.snapshot.version_id() && change.observes(&info.observation)
        }) else {
            return false;
        };
        info.snapshot.set_lifecycle_state(change.state);
        true
    }
}

#[derive(Debug)]
pub(super) struct ServiceWorkerLifecycleNotification {
    pub(super) window: Weak<ServiceWorkerWindowReceiver>,
    pub(super) storage_key: String,
    pub(super) change: ServiceWorkerRegistrationChange,
}

#[derive(Debug)]
pub(super) struct ServiceWorkerRegistrationChange {
    pub(super) registration_id: crate::service_worker_runtime::ServiceWorkerRegistrationId,
    pub(super) attributes: Option<ServiceWorkerRegistrationObjectInfo>,
    pub(super) cleared: bool,
    pub(super) worker_states: Vec<Arc<ServiceWorkerObjectStateChange>>,
    pub(super) events: Vec<ServiceWorkerLifecycleClientEvent>,
}

#[derive(Debug)]
pub(super) struct ServiceWorkerControllerChangeCompletion {
    pub(super) target: ServiceWorkerWindowClientTarget,
    pub(super) controller: Option<ServiceWorkerObjectInfo>,
}

/// Native streams share the transport capture. Delivery length is independent
/// of how many bytes remain available to a response body reader.
pub(super) enum StreamingSubresourceBody {
    Local(SubresourceResponseBodyWriter),
    Native {
        body: crate::network::ResourceInterceptionBody,
        delivered: usize,
        capture_limit: usize,
    },
}

impl StreamingSubresourceBody {
    pub(super) fn new(
        disk_pool: Option<moli_disk_pool::DiskPool>,
        native: Option<crate::network::ResourceInterceptionBody>,
    ) -> Self {
        match native {
            Some(body) => Self::Native {
                body,
                delivered: 0,
                capture_limit: usize::MAX,
            },
            None => Self::Local(SubresourceResponseBodyWriter::with_disk_pool(disk_pool)),
        }
    }

    fn limit_xhr_capture(&mut self, observers: &crate::network::NetworkEventSubscription) {
        let limit = observers.response_body_limit();
        match self {
            Self::Local(writer) => writer.limit_capture(limit),
            Self::Native {
                body,
                capture_limit,
                delivered,
            } => {
                if *delivered == 0 {
                    body.bind_xhr_capture(observers);
                }
                *capture_limit = limit;
            }
        }
    }

    pub(super) fn append(&mut self, bytes: &[u8]) {
        match self {
            Self::Local(writer) => writer.append(bytes),
            Self::Native { delivered, .. } => *delivered = delivered.saturating_add(bytes.len()),
        }
    }

    pub(super) fn finish(self) -> SubresourceResponseBody {
        match self {
            Self::Local(writer) => writer.finish(),
            Self::Native {
                body,
                delivered,
                capture_limit,
            } => {
                // A cache hit or an independent interception reader may have
                // completed the capture before the Page processed its first task.
                if delivered > capture_limit {
                    body.cancel();
                    SubresourceResponseBody::uncaptured(delivered)
                } else {
                    body.finish_capture(delivered)
                }
            }
        }
    }
}

pub(super) struct StreamingSubresourceFetchState {
    pub(super) skip_fetch_security_validation: bool,
    pub(super) response_filter: Option<AsyncSubresourceFetchResponseFilter>,
    pub(super) pending: PendingSubresourceFetchState,
    pub(super) request_url: Url,
    pub(super) request_method: String,
    pub(super) request_headers: moli_fetch::RequestHeaders,
    pub(super) request_body: Option<moli_fetch::RequestBody>,
    pub(super) body_source_id: NetworkBodySourceId,
    pub(super) head: moli_fetch::ResponseHead,
    pub(super) network_request_headers: Option<Vec<(String, String)>>,
    pub(super) body_capture: StreamingSubresourceBody,
    pub(super) event_source_parser: Option<crate::network_host::EventSourceParser>,
    pub(super) xhr_response: Option<XhrStreamingResponseState>,
}

impl StreamingSubresourceFetchState {
    pub(super) fn needs_orb_body_validation(&self) -> bool {
        !self.skip_fetch_security_validation
            && !self.pending.load.request_client().web_security_disabled()
            && crate::network_host::fetch_response_needs_orb_body_validation(
                &self.pending.info.document_url,
                &self.head.final_url,
                &self.head.headers,
                self.pending.request_mode,
            )
    }
}

pub(super) struct EventSourceStreamingChunkDelivery<'s> {
    pub(super) context: v8::Local<'s, v8::Context>,
    pub(super) event_source: v8::Local<'s, v8::Object>,
    pub(super) request_handle: Option<SubresourceNetworkRequestHandle>,
    pub(super) messages: Vec<crate::network_host::EventSourceMessage>,
}

pub(super) struct XhrTextDecoder {
    pub(super) inner: moli_encoding::XhrResponseDecoder,
    // Only HTML and XML responses eligible for document parsing need a MIME.
    pub(super) document_mime: Option<String>,
}

pub(super) struct XhrDocumentMetadata {
    pub(super) mime: String,
    pub(super) character_set: &'static str,
}

fn append_xhr_text_chunk(text: &mut String, chunk: String) {
    // HTML sniffing can defer the entire response until finish().
    if text.is_empty() {
        *text = chunk;
    } else {
        text.push_str(&chunk);
    }
}

impl XhrTextDecoder {
    pub(super) fn finish(mut self, mut text: String) -> (String, Option<XhrDocumentMetadata>) {
        append_xhr_text_chunk(&mut text, self.inner.finish());
        let document = self.document_mime.map(|mime| XhrDocumentMetadata {
            mime,
            character_set: self.inner.encoding_name(),
        });
        (text, document)
    }
}

pub(super) enum XhrStreamingDecoder {
    Bytes,
    Text(XhrTextDecoder),
    Document {
        decoder: XhrTextDecoder,
        source: String,
    },
    NullDocument,
}

pub(super) struct XhrStreamingResponseState {
    decoder: XhrStreamingDecoder,
    observers: crate::network::NetworkEventSubscription,
    loaded: usize,
    total: Option<usize>,
}

impl XhrStreamingResponseState {
    pub(super) fn retain_for_page(&self) -> bool {
        self.observers.retain_xhr_response_bodies
    }

    pub(super) fn new(
        headers: &[(String, Vec<u8>)],
        observers: crate::network::NetworkEventSubscription,
    ) -> Self {
        let total = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, value)| {
                moli_fetch::decode_header_value(value)
                    .trim()
                    .parse::<usize>()
                    .ok()
            });
        Self {
            decoder: XhrStreamingDecoder::Bytes,
            observers,
            loaded: 0,
            total,
        }
    }

    pub(super) fn append(
        &mut self,
        bytes: &[u8],
        capture: &mut StreamingSubresourceBody,
        create_decoder: impl FnOnce() -> XhrStreamingDecoder,
    ) -> (String, usize, Option<usize>) {
        // responseType and overrideMimeType can still change after the
        // HEADERS_RECEIVED callback, until the first body chunk starts LOADING.
        if self.loaded == 0 {
            self.decoder = create_decoder();
        }
        if !matches!(self.decoder, XhrStreamingDecoder::Bytes) {
            capture.limit_xhr_capture(&self.observers);
        }
        capture.append(bytes);
        self.loaded = self.loaded.saturating_add(bytes.len());
        let decoded = match &mut self.decoder {
            XhrStreamingDecoder::Text(decoder) => decoder.inner.push(bytes),
            XhrStreamingDecoder::Document { decoder, source } => {
                // Only the parser consumes a document response, at EOF.
                append_xhr_text_chunk(source, decoder.inner.push(bytes));
                String::new()
            }
            XhrStreamingDecoder::Bytes | XhrStreamingDecoder::NullDocument => String::new(),
        };
        (decoded, self.loaded, self.total)
    }

    pub(super) fn finish_text(
        self,
        body_len: usize,
    ) -> Option<crate::network_host::XhrStreamingBody> {
        use crate::network_host::XhrStreamingBody;

        // Only reuse a decoder that saw every delivered byte. Empty responses
        // and byte-oriented response types have no streaming decoder.
        if self.loaded != body_len {
            return None;
        }
        let loaded = self.loaded;
        Some(match self.decoder {
            XhrStreamingDecoder::Bytes => return None,
            XhrStreamingDecoder::Text(decoder) => {
                let (tail, document) = decoder.finish(String::new());
                XhrStreamingBody::DecodedText {
                    tail,
                    document,
                    loaded,
                }
            }
            XhrStreamingDecoder::Document { decoder, source } => {
                let (source, document) = decoder.finish(source);
                XhrStreamingBody::Document {
                    source: document.map(|metadata| (source, metadata)),
                    loaded,
                }
            }
            XhrStreamingDecoder::NullDocument => XhrStreamingBody::Document {
                source: None,
                loaded,
            },
        })
    }
}

pub(super) struct XhrStreamingChunkTarget<'s> {
    pub(super) context: v8::Local<'s, v8::Context>,
    pub(super) xhr: v8::Local<'s, v8::Object>,
    pub(super) dispatch_scope: crate::native_bridge::OwnerDispatchScope,
    pub(super) realm_token: Option<crate::native_bridge::RuntimeObservableContextToken>,
    pub(super) internal_id: u64,
    pub(super) request_handle: Option<SubresourceNetworkRequestHandle>,
}

/// Exact PageVm-local identity of one parser-blocking external script created
/// by `document.write()`.
///
/// The main Document owner changes on `document.open()`, while `load_id`
/// distinguishes consecutive loads within the same Document. A stable Page
/// queue adds the root renderer Document token at its envelope boundary, so
/// this target remains exact across both same-PageVm and cross-PageVm
/// replacement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DocumentWriteExternalScriptFetchTarget {
    task_owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    load_id: u64,
}

impl DocumentWriteExternalScriptFetchTarget {
    pub(crate) fn new(
        task_owner: crate::frame_owner_model::FrameDocumentTaskOwner,
        load_id: u64,
    ) -> Self {
        Self {
            task_owner,
            load_id,
        }
    }

    pub(crate) fn task_owner(self) -> crate::frame_owner_model::FrameDocumentTaskOwner {
        self.task_owner
    }

    #[cfg(test)]
    pub(crate) fn load_id(self) -> u64 {
        self.load_id
    }
}

/// Producer-captured Network attribution for a `document.write()` script.
///
/// This describes protocol output only. It must never participate in
/// executable-owner authorization.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DocumentWriteExternalScriptNetworkAttribution {
    document_url: Url,
    request_url: Url,
}

impl DocumentWriteExternalScriptNetworkAttribution {
    pub(crate) fn new(document_url: Url, request_url: Url) -> Self {
        Self {
            document_url,
            request_url,
        }
    }

    pub(crate) fn document_url(&self) -> &Url {
        &self.document_url
    }

    pub(crate) fn request_url(&self) -> &Url {
        &self.request_url
    }
}

#[derive(Debug)]
pub(super) struct DocumentWriteExternalScriptLoadCompletion {
    target: DocumentWriteExternalScriptFetchTarget,
    result: std::result::Result<String, String>,
    network_result: Option<SharedNavigationResponseResult>,
    network_attribution: DocumentWriteExternalScriptNetworkAttribution,
    script: Option<Box<crate::planning::PreparedScript>>,
}

impl DocumentWriteExternalScriptLoadCompletion {
    pub(crate) fn new(
        target: DocumentWriteExternalScriptFetchTarget,
        result: std::result::Result<String, String>,
        network_result: Option<SharedNavigationResponseResult>,
        network_attribution: DocumentWriteExternalScriptNetworkAttribution,
    ) -> Self {
        Self {
            target,
            result,
            network_result,
            network_attribution,
            script: None,
        }
    }

    pub(crate) fn with_script(mut self, script: crate::planning::PreparedScript) -> Self {
        self.script = Some(Box::new(script));
        self
    }

    pub(crate) fn script(&self) -> Option<&crate::planning::PreparedScript> {
        self.script.as_deref()
    }

    pub(crate) fn target(&self) -> DocumentWriteExternalScriptFetchTarget {
        self.target
    }

    pub(crate) fn network_result(&self) -> Option<&SharedNavigationResponseResult> {
        self.network_result.as_ref()
    }

    pub(crate) fn network_attribution(&self) -> &DocumentWriteExternalScriptNetworkAttribution {
        &self.network_attribution
    }

    pub(crate) fn into_result(self) -> std::result::Result<String, String> {
        self.result
    }

    #[cfg(test)]
    pub(crate) fn load_id(&self) -> u64 {
        self.target.load_id()
    }

    #[cfg(test)]
    pub(crate) fn for_test(load_id: u64) -> Self {
        let task_owner = crate::frame_owner_model::FrameDocumentTaskOwner::new(
            crate::frame_owner_model::FrameSchedulerLaneId(71),
            crate::frame_owner_model::LocalWindowId(73),
            crate::frame_owner_model::DocumentId(79),
        );
        Self::new(
            DocumentWriteExternalScriptFetchTarget::new(task_owner, load_id),
            Ok("window.documentWriteExternalScriptLoaded = true".to_owned()),
            None,
            DocumentWriteExternalScriptNetworkAttribution::new(
                Url::parse("https://document-write.test/document").unwrap(),
                Url::parse(&format!("https://document-write.test/script-{load_id}.js")).unwrap(),
            ),
        )
    }
}

#[derive(Debug)]
pub(super) struct ChildClassicScriptLoadCompletion {
    pub(super) owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    pub(super) load_id: u64,
    pub(super) handle: NativeNodeId,
    pub(super) script_handle: NativeNodeId,
    pub(super) outcome: crate::planning::PreparedScriptSourceLoadOutcome,
    pub(super) resource_timing: Option<Box<crate::context_bootstrap::ResourcePerformanceEntry>>,
}

#[derive(Debug)]
pub(super) struct ChildParserModuleRootFetchCompletion {
    target: crate::frame_owner_model::ChildDocumentModuleFetchTarget,
    request_id: crate::frame_owner_model::FrameRequestId,
    request_key: crate::module_runtime::ModuleMapKey,
    result: std::result::Result<crate::module_runtime::ModuleGraphFetchedSource, String>,
    csp_context: Option<crate::content_security_policy::ModuleFetchCspContext>,
    performance_entry: Option<crate::context_bootstrap::ResourcePerformanceEntry>,
}

impl ChildParserModuleRootFetchCompletion {
    pub(super) fn new(
        target: crate::frame_owner_model::ChildDocumentModuleFetchTarget,
        request_id: crate::frame_owner_model::FrameRequestId,
        request_key: crate::module_runtime::ModuleMapKey,
        result: std::result::Result<crate::module_runtime::ModuleGraphFetchedSource, String>,
    ) -> Self {
        Self {
            target,
            request_id,
            request_key,
            result,
            csp_context: None,
            performance_entry: None,
        }
    }

    pub(super) fn with_csp_context(
        mut self,
        context: Option<crate::content_security_policy::ModuleFetchCspContext>,
    ) -> Self {
        self.csp_context = context;
        self
    }

    pub(super) fn csp_context(
        &self,
    ) -> Option<&crate::content_security_policy::ModuleFetchCspContext> {
        self.csp_context.as_ref()
    }

    pub(super) fn with_performance_entry(
        mut self,
        entry: Option<crate::context_bootstrap::ResourcePerformanceEntry>,
    ) -> Self {
        self.performance_entry = entry;
        self
    }

    pub(super) fn take_performance_entry(
        &mut self,
    ) -> Option<crate::context_bootstrap::ResourcePerformanceEntry> {
        self.performance_entry.take()
    }

    pub(super) fn target(&self) -> crate::frame_owner_model::ChildDocumentModuleFetchTarget {
        self.target
    }

    pub(super) fn request_id(&self) -> crate::frame_owner_model::FrameRequestId {
        self.request_id
    }

    pub(super) fn into_module_terminal_parts(
        self,
    ) -> (
        crate::frame_owner_model::ChildDocumentModuleFetchTarget,
        crate::module_runtime::ModuleMapKey,
        std::result::Result<crate::module_runtime::ModuleGraphFetchedSource, String>,
    ) {
        (self.target, self.request_key, self.result)
    }
}

#[derive(Debug)]
pub(super) struct ChildModuleDependencyFetchCompletion {
    target: crate::frame_owner_model::ChildDocumentModuleFetchTarget,
    request_id: crate::frame_owner_model::FrameRequestId,
    task: crate::frame_owner_model::FrameDocumentModuleDependencyFetchTask,
    result: std::result::Result<crate::module_runtime::ModuleGraphFetchedSource, String>,
    performance_entry: Option<crate::context_bootstrap::ResourcePerformanceEntry>,
}

impl ChildModuleDependencyFetchCompletion {
    pub(super) fn new(
        child_handle: crate::dom::native::NativeNodeId,
        request_id: crate::frame_owner_model::FrameRequestId,
        task: crate::frame_owner_model::FrameDocumentModuleDependencyFetchTask,
        result: std::result::Result<crate::module_runtime::ModuleGraphFetchedSource, String>,
    ) -> Self {
        let target = crate::frame_owner_model::ChildDocumentModuleFetchTarget::new(
            child_handle,
            task.owner(),
            task.realm_id(),
        );
        Self {
            target,
            request_id,
            task,
            result,
            performance_entry: None,
        }
    }

    pub(super) fn with_performance_entry(
        mut self,
        entry: Option<crate::context_bootstrap::ResourcePerformanceEntry>,
    ) -> Self {
        self.performance_entry = entry;
        self
    }

    pub(super) fn take_performance_entry(
        &mut self,
    ) -> Option<crate::context_bootstrap::ResourcePerformanceEntry> {
        self.performance_entry.take()
    }

    pub(super) fn target(&self) -> crate::frame_owner_model::ChildDocumentModuleFetchTarget {
        self.target
    }

    pub(super) fn request_id(&self) -> crate::frame_owner_model::FrameRequestId {
        self.request_id
    }

    pub(super) fn into_module_terminal_parts(
        self,
    ) -> (
        crate::frame_owner_model::FrameDocumentModuleDependencyFetchTask,
        std::result::Result<crate::module_runtime::ModuleGraphFetchedSource, String>,
    ) {
        (self.task, self.result)
    }
}

/// Completion of one child-document dynamic-import fetch.
///
/// The executable target and protocol attribution are captured independently
/// before the native fetch starts. The stable Page queue adds the root
/// `RendererDocumentToken`; this payload supplies the exact PageVm-local
/// child/document/realm target.
#[derive(Debug)]
pub(super) struct ChildDynamicImportFetchCompletion {
    target: crate::frame_owner_model::ChildDocumentModuleFetchTarget,
    load_id: u64,
    result: std::result::Result<crate::module_runtime::ModuleGraphFetchedSource, String>,
    fetch_context: Option<std::sync::Arc<crate::module_runtime::NativeModuleFetchContext>>,
}

impl ChildDynamicImportFetchCompletion {
    pub(super) fn new(
        target: crate::frame_owner_model::ChildDocumentModuleFetchTarget,
        load_id: u64,
        result: std::result::Result<crate::module_runtime::ModuleGraphFetchedSource, String>,
    ) -> Self {
        Self {
            target,
            load_id,
            result,
            fetch_context: None,
        }
    }

    pub(super) fn with_fetch_context(
        mut self,
        context: Option<std::sync::Arc<crate::module_runtime::NativeModuleFetchContext>>,
    ) -> Self {
        self.fetch_context = context;
        self
    }

    pub(super) fn fetch_context(
        &self,
    ) -> Option<&std::sync::Arc<crate::module_runtime::NativeModuleFetchContext>> {
        self.fetch_context.as_ref()
    }

    pub(super) fn target(&self) -> crate::frame_owner_model::ChildDocumentModuleFetchTarget {
        self.target
    }

    pub(super) fn into_terminal_parts(
        self,
    ) -> (
        crate::frame_owner_model::ChildDocumentModuleFetchTarget,
        u64,
        std::result::Result<crate::module_runtime::ModuleGraphFetchedSource, String>,
    ) {
        (self.target, self.load_id, self.result)
    }
}

/// Completion of one child-document `modulepreload` fetch.
///
/// The executable target and protocol attribution are captured independently
/// before the native fetch starts. The stable Page queue adds the root
/// `RendererDocumentToken`; this payload supplies the exact PageVm-local
/// child/document/realm target.
#[derive(Debug)]
pub(super) struct ChildModulepreloadFetchCompletion {
    target: crate::frame_owner_model::ChildDocumentModuleFetchTarget,
    load_id: u64,
    result: std::result::Result<crate::module_runtime::ModuleGraphFetchedSource, String>,
    fetch_context: Option<std::sync::Arc<crate::module_runtime::NativeModuleFetchContext>>,
}

impl ChildModulepreloadFetchCompletion {
    pub(super) fn new(
        target: crate::frame_owner_model::ChildDocumentModuleFetchTarget,
        load_id: u64,
        result: std::result::Result<crate::module_runtime::ModuleGraphFetchedSource, String>,
    ) -> Self {
        Self {
            target,
            load_id,
            result,
            fetch_context: None,
        }
    }

    pub(crate) fn with_fetch_context(
        mut self,
        context: Option<std::sync::Arc<crate::module_runtime::NativeModuleFetchContext>>,
    ) -> Self {
        self.fetch_context = context;
        self
    }

    pub(crate) fn fetch_context(
        &self,
    ) -> Option<&std::sync::Arc<crate::module_runtime::NativeModuleFetchContext>> {
        self.fetch_context.as_ref()
    }

    pub(super) fn target(&self) -> crate::frame_owner_model::ChildDocumentModuleFetchTarget {
        self.target
    }

    pub(super) fn into_module_terminal_parts(
        self,
    ) -> (
        crate::frame_owner_model::ChildDocumentModuleFetchTarget,
        u64,
        std::result::Result<crate::module_runtime::ModuleGraphFetchedSource, String>,
    ) {
        (self.target, self.load_id, self.result)
    }
}

/// Transfer only bytes and the inherited fallback across the resource task
/// boundary. The HTML encoding prescanner belongs to the parser thread.
#[derive(Debug)]
pub(super) struct ChildDocumentBodyStream {
    pub(super) body: crate::network::ResourceInterceptionBody,
    pub(super) prefix: Vec<u8>,
    pub(super) fallback: Option<String>,
}

impl Drop for ChildDocumentBodyStream {
    fn drop(&mut self) {
        self.body.cancel_unfinished();
    }
}

#[derive(Debug)]
pub(super) struct LoadedChildDocument {
    pub(super) body_stream: Option<Box<ChildDocumentBodyStream>>,
    pub(super) response_status: Option<u16>,
    pub(super) cross_origin_redirect: bool,
    pub(super) response_links: crate::response_links::DocumentResponseLinks,
    pub(super) final_url: Url,
    pub(super) policy_container: DocumentPolicyContainer,
    pub(super) content_type: Option<String>,
    pub(super) character_set: String,
    pub(super) content: crate::navigation_document::NavigationDocumentContent,
    pub(super) document_network: Option<crate::protocol_types::ChildFrameDocumentNetworkSnapshot>,
}

#[derive(Debug)]
pub(super) struct ChildDocumentDownload {
    pub(super) network: crate::protocol_types::ChildFrameDocumentNetworkSnapshot,
    pub(super) response: crate::runtime::RendererPendingDownloadResponse,
}

#[derive(Debug)]
pub(super) enum ChildDocumentLoadOutcome {
    Loaded(Box<LoadedChildDocument>),
    /// Preserve the physical response, but commit only an inert error Document.
    BlockedResponse(Box<LoadedChildDocument>),
    /// The response completed without replacing the active Document. Its
    /// network facts still belong to the original navigation request.
    IgnoredNavigation {
        network: Box<crate::protocol_types::ChildFrameDocumentNetworkSnapshot>,
        resource_timing_status: Option<u16>,
    },
    Download(Box<ChildDocumentDownload>),
    Redirect(Box<crate::native_bridge::ChildDocumentFetch>),
}

impl ChildDocumentLoadOutcome {
    pub(super) fn blocked_response(
        final_url: Url,
        document_network: Option<crate::protocol_types::ChildFrameDocumentNetworkSnapshot>,
        required_content_security_policy: Option<
            crate::content_security_policy::IframeCspAttribute,
        >,
    ) -> Self {
        Self::BlockedResponse(Box::new(LoadedChildDocument {
            body_stream: None,
            cross_origin_redirect: false,
            response_status: None,
            final_url,
            policy_container: DocumentPolicyContainer {
                required_content_security_policy,
                ..Default::default()
            },
            content_type: Some("text/html".to_owned()),
            character_set: "UTF-8".to_owned(),
            content: "<!DOCTYPE html><html><head></head><body></body></html>"
                .to_owned()
                .into(),
            response_links: Default::default(),
            document_network,
        }))
    }

    pub(super) fn from_prepared_document(
        document: LoadedChildDocument,
        creation_kind: crate::frame_owner_model::DocumentCreationKind,
    ) -> Self {
        if creation_kind == crate::frame_owner_model::DocumentCreationKind::Error {
            Self::BlockedResponse(Box::new(document))
        } else {
            Self::Loaded(Box::new(document))
        }
    }
}

/// Immutable frame/protocol attribution captured before a child-document
/// navigation fetch starts.
///
/// This record is intentionally separate from the executable navigation
/// target. It remains valid when the initiating Document is replaced, but none
/// of its fields may authorize a commit into the then-current PageVm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ChildDocumentLoadNetworkAttribution {
    frame_id: String,
    parent_frame_id: Option<String>,
    loader_id: String,
}

impl ChildDocumentLoadNetworkAttribution {
    pub(super) fn new(
        frame_id: String,
        parent_frame_id: Option<String>,
        loader_id: String,
    ) -> Self {
        Self {
            frame_id,
            parent_frame_id,
            loader_id,
        }
    }

    pub(super) fn frame_id(&self) -> &str {
        &self.frame_id
    }

    pub(super) fn parent_frame_id(&self) -> Option<&str> {
        self.parent_frame_id.as_deref()
    }

    pub(super) fn loader_id(&self) -> &str {
        &self.loader_id
    }
}

#[derive(Debug)]
pub(super) struct ChildDocumentLoadCompletion {
    target: crate::frame_owner_model::ChildDocumentNavigationFetchTarget,
    network_attribution: ChildDocumentLoadNetworkAttribution,
    result: std::result::Result<ChildDocumentLoadOutcome, String>,
    network_failure: Option<SubresourceNetworkRecord>,
    reserved_client: Option<crate::runtime::RendererReservedServiceWorkerClient>,
}

impl ChildDocumentLoadCompletion {
    pub(super) fn new(
        target: crate::frame_owner_model::ChildDocumentNavigationFetchTarget,
        network_attribution: ChildDocumentLoadNetworkAttribution,
        result: std::result::Result<ChildDocumentLoadOutcome, String>,
    ) -> Self {
        Self {
            target,
            network_attribution,
            result,
            network_failure: None,
            reserved_client: None,
        }
    }

    pub(super) fn with_network_failure(mut self, record: Option<SubresourceNetworkRecord>) -> Self {
        self.network_failure = record;
        self
    }

    pub(super) fn with_reserved_client(
        mut self,
        client: Option<crate::runtime::RendererReservedServiceWorkerClient>,
    ) -> Self {
        self.reserved_client = client;
        self
    }

    pub(super) fn network_failure(&self) -> Option<&SubresourceNetworkRecord> {
        self.network_failure.as_ref()
    }

    pub(super) fn redirected_fetch(&self) -> Option<&crate::native_bridge::ChildDocumentFetch> {
        match &self.result {
            Ok(ChildDocumentLoadOutcome::Redirect(fetch)) => Some(fetch),
            _ => None,
        }
    }

    pub(super) fn target(&self) -> crate::frame_owner_model::ChildDocumentNavigationFetchTarget {
        self.target
    }

    #[cfg(test)]
    pub(super) fn load_id(&self) -> u64 {
        self.target.load_id()
    }

    pub(super) fn network_attribution(&self) -> &ChildDocumentLoadNetworkAttribution {
        &self.network_attribution
    }

    pub(super) fn document_network(
        &self,
    ) -> Option<&crate::protocol_types::ChildFrameDocumentNetworkSnapshot> {
        match &self.result {
            Ok(
                ChildDocumentLoadOutcome::Loaded(loaded)
                | ChildDocumentLoadOutcome::BlockedResponse(loaded),
            ) => loaded.document_network.as_ref(),
            Ok(ChildDocumentLoadOutcome::IgnoredNavigation { network, .. }) => Some(network),
            Ok(ChildDocumentLoadOutcome::Download(download)) => Some(&download.network),
            Ok(ChildDocumentLoadOutcome::Redirect(_)) | Err(_) => None,
        }
    }

    pub(super) fn into_application_parts(
        self,
    ) -> (
        crate::frame_owner_model::ChildDocumentNavigationFetchTarget,
        ChildDocumentLoadNetworkAttribution,
        std::result::Result<ChildDocumentLoadOutcome, String>,
        Option<crate::runtime::RendererReservedServiceWorkerClient>,
    ) {
        (
            self.target,
            self.network_attribution,
            self.result,
            self.reserved_client,
        )
    }

    #[cfg(test)]
    pub(super) fn for_test(
        load_id: u64,
        child_handle: NativeNodeId,
        result: std::result::Result<ChildDocumentLoadOutcome, String>,
    ) -> Self {
        use crate::frame_owner_model::{
            ChildDocumentNavigationFetchTarget, DocumentId, FrameDocumentTaskOwner, FrameRequestId,
            FrameSchedulerLaneId, LocalWindowId,
        };

        let target = ChildDocumentNavigationFetchTarget::for_test(
            child_handle,
            FrameDocumentTaskOwner::new(
                FrameSchedulerLaneId(load_id),
                LocalWindowId(load_id),
                DocumentId(load_id),
            ),
            load_id,
            FrameRequestId(load_id),
        );
        Self::new(
            target,
            ChildDocumentLoadNetworkAttribution::new(
                format!("TEST-CHILD-FRAME-{load_id}"),
                None,
                format!("TEST-CHILD-LOADER-{load_id}"),
            ),
            result,
        )
    }
}

#[derive(Debug)]
pub(super) struct PopupDocumentLoadCompletion {
    target: crate::native_bridge::LightweightPopupDocumentFetchTarget,
    pub(super) result: Result<PopupDocumentLoadOutcome>,
}

impl PopupDocumentLoadCompletion {
    pub(crate) fn new(
        target: crate::native_bridge::LightweightPopupDocumentFetchTarget,
        result: Result<PopupDocumentLoadOutcome>,
    ) -> Self {
        Self { target, result }
    }

    pub(crate) fn target(&self) -> crate::native_bridge::LightweightPopupDocumentFetchTarget {
        self.target
    }
}

#[derive(Debug)]
pub(super) struct PopupClassicScriptLoadCompletion {
    target: crate::native_bridge::LightweightPopupClassicScriptFetchTarget,
    pub(super) result: std::result::Result<LoadedChildScriptSource, String>,
}

impl PopupClassicScriptLoadCompletion {
    pub(crate) fn new(
        target: crate::native_bridge::LightweightPopupClassicScriptFetchTarget,
        result: std::result::Result<LoadedChildScriptSource, String>,
    ) -> Self {
        Self { target, result }
    }

    pub(crate) fn target(&self) -> crate::native_bridge::LightweightPopupClassicScriptFetchTarget {
        self.target
    }
}

#[derive(Debug)]
pub(super) enum PopupDocumentLoadOutcome {
    Loaded(Box<crate::network::navigation::NavigationMainResource<LoadedChildDocument>>),
    IgnoredNavigation,
}

#[derive(Debug, Clone)]
pub(super) struct LoadedChildScriptSource {
    pub(super) final_url: Url,
    pub(super) redirected: bool,
    pub(super) source: String,
}

#[cfg(test)]
#[derive(Debug)]
pub(super) struct ModuleGraphFetchCompletion {
    pub(super) load_id: u64,
    pub(super) requester: ModuleGraphFetchRequester,
    pub(super) ordering: ModuleGraphFetchOrdering,
    pub(super) request_url: Url,
    pub(super) result: std::result::Result<crate::module_runtime::ModuleGraphFetchedSource, String>,
    pub(super) network_result: Option<SharedNavigationResponseResult>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModuleGraphFetchRequester {
    ParserOwnedModuleScript,
    RuntimeOwnedModuleScript,
    DynamicImport,
    ModulePreload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModuleGraphFetchOrdering {
    DclCritical,
    Runtime,
    BackgroundPreload,
}

#[cfg(test)]
mod tests {
    use super::{
        ImageRequestCorsMode, ImageRequestKey, PendingSubresourceContinuation,
        append_xhr_text_chunk,
    };

    #[test]
    fn xhr_document_adopts_the_first_nonempty_decoder_buffer() {
        use moli_encoding::{XhrResponseDecoder, XhrResponseTextKind};

        let mut decoder = XhrResponseDecoder::new(XhrResponseTextKind::Html, None);
        let html = vec![b' '; 1024 * 1024];
        let mut source = decoder.push(&html);
        assert!(source.is_empty());
        let output = decoder.finish();
        assert_eq!(output.len(), html.len());
        let buffer = output.as_ptr();
        append_xhr_text_chunk(&mut source, output);
        assert_eq!(source.as_ptr(), buffer);
        append_xhr_text_chunk(&mut source, "</html>".to_owned());
        assert!(source.ends_with(" </html>"));
    }

    #[test]
    fn image_request_identity_canonicalizes_cross_origin_state() {
        assert_eq!(
            ImageRequestCorsMode::from_cross_origin_attribute(None),
            ImageRequestCorsMode::NoCors
        );
        assert_eq!(
            ImageRequestCorsMode::from_cross_origin_attribute(Some("invalid")),
            ImageRequestCorsMode::Anonymous
        );
        assert_eq!(
            ImageRequestCorsMode::from_cross_origin_attribute(Some(" USE-CREDENTIALS ")),
            ImageRequestCorsMode::UseCredentials
        );

        let url = "https://example.test/image.png".to_owned();
        assert_ne!(
            ImageRequestKey::with_density(url.clone(), ImageRequestCorsMode::NoCors, 1.0),
            ImageRequestKey::with_density(url.clone(), ImageRequestCorsMode::Anonymous, 1.0),
            "cache and in-flight identity must include the canonical CORS mode"
        );
        assert_ne!(
            ImageRequestKey::with_density(url.clone(), ImageRequestCorsMode::NoCors, 1.0),
            ImageRequestKey::with_density(url, ImageRequestCorsMode::NoCors, 2.0),
            "responsive-image identity must include the selected candidate density"
        );

        let infinite_density = ImageRequestKey::with_density(
            "https://example.test/zero-source-size.png".to_owned(),
            ImageRequestCorsMode::NoCors,
            f64::INFINITY,
        );
        assert!(infinite_density.density().is_infinite());
    }

    #[test]
    fn element_resource_continuations_identify_document_load_event_delays() {
        let image = PendingSubresourceContinuation::Image {
            image_handle: crate::document_runtime::DomHandle::new(1),
            sequence: crate::native_bridge::ImageLoadEventId::new(1),
            request_initiator_type: crate::types::SubresourceRequestInitiatorType::Parser,
            request_metadata: moli_fetch::SubresourceRequestMetadata::default(),
            embedded: None,
        };
        let media = PendingSubresourceContinuation::Media {
            media_handle: crate::document_runtime::DomHandle::new(2),
            sequence: crate::native_bridge::MediaLoadSequenceId::new(2),
        };
        let text_track = PendingSubresourceContinuation::TextTrack {
            track_handle: crate::document_runtime::DomHandle::new(3),
            sequence: crate::native_bridge::TextTrackLoadSequenceId::new(3),
        };
        let stylesheet_subresource = PendingSubresourceContinuation::StylesheetSubresource {
            timing: None,
            binding: crate::frame_owner_model::StylesheetSubresourceLoadDelayBinding::Main {
                owner: crate::frame_owner_model::FrameDocumentTaskOwner::new(
                    crate::frame_owner_model::FrameSchedulerLaneId(4),
                    crate::frame_owner_model::LocalWindowId(4),
                    crate::frame_owner_model::DocumentId(4),
                ),
                load_delay_token: None,
            },
            target: crate::css_resource_urls::StylesheetSubresourceTarget::Image(None),
        };

        assert!(image.delays_document_load_event());
        assert_eq!(
            image.request_initiator_type(),
            crate::types::SubresourceRequestInitiatorType::Parser
        );
        assert_eq!(
            media.request_initiator_type(),
            crate::types::SubresourceRequestInitiatorType::Other
        );
        assert_eq!(
            stylesheet_subresource.request_initiator_type(),
            crate::types::SubresourceRequestInitiatorType::Css
        );
        assert!(media.delays_document_load_event());
        assert!(text_track.delays_document_load_event());
        assert!(stylesheet_subresource.delays_document_load_event());
    }
}
