//! Shared page and protocol value types for Moli.
//!
//! This crate holds renderer-neutral data structures such as navigation
//! responses, script execution reports, subresource records, and frame
//! snapshots that are shared by the facade, renderer, and CDP crates.

mod document_activity;
mod document_settings;
mod inspector_identity;
mod inspector_state;
mod layout;
mod navigation_history;
mod navigator_overrides;
mod renderer_transport_memory;
mod session_history;
mod web_mcp;

pub use session_history::{SessionHistoryCommit, SessionHistorySeed, SessionHistoryUpdate};
pub use web_mcp::{
    RendererWebMcpAnnotations, RendererWebMcpCommand, RendererWebMcpError, RendererWebMcpEvent,
    RendererWebMcpNavigation, RendererWebMcpObservation, RendererWebMcpResult, RendererWebMcpTool,
    RendererWebMcpToolId,
};

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
    sync::{Arc, OnceLock, Weak},
    time::Instant,
};

use moli_disk_pool::DiskPool;
use moli_file_api::{
    BlobData,
    body_data::{BodyData, BodyDataWriter},
};
use moli_parkable_image::ParkableImage;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use http_auth::parser::ChallengeParser;
use moli_cookie_jar::{StoredCookieQueryReport, StoredCookieSetReport};
use moli_dom::NodeId;
use moli_fetch::{
    MaterializedResponseBody, NegotiatedHttpVersion, NetworkRequestExtraInfo,
    NetworkResponseExtraInfo, NetworkResponseMetadata, RedirectInfo, RequestAuth,
    RequestAuthScheme, RequestAuthTarget, Response, ResponseBody, ResponseHead,
};
use moli_web_mime::{extract_response_mime_essence, is_json_mime};

const SUBRESOURCE_RESPONSE_BODY_MEMORY_LIMIT: usize = 1024 * 1024;

pub use document_activity::DocumentActivity;
pub use document_settings::DocumentSettings;
pub use inspector_identity::{
    DevToolsSessionKey, FrontendCommandId, RendererAgentAttachmentId, RendererCallId,
    RendererCallIdOutOfRange, RendererDevToolsAgentToken, RendererDevToolsCommandId,
    RendererInspectorProtocolRequest, RendererInspectorResponseDelivery,
    RendererWebDriverScriptBindings,
};
pub use layout::{DEFAULT_REALTIME_MAX_FPS, LayoutConfiguration, LayoutPolicy};
pub use navigator_overrides::{
    GeolocationPositionOverride, NavigatorEmulationSessions, NavigatorOverrides,
    NavigatorQueryOverrides,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentNodeAttributeSnapshot {
    pub local_name: String,
    pub value: String,
}

/// Snapshot-local DOM storage id used inside one captured document payload.
pub type DocumentSnapshotNodeId = NodeId;

/// Stable renderer identity for a node that exists only in the inspector
/// projection and therefore has no independent DOM storage handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DocumentNodeInspectorIdentity {
    MarkerPseudoElement,
    UserAgentShadowTreeNode {
        tree_kind: u16,
        ordinal: u16,
        state: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentNodeAssociatedSnapshot {
    TemplateContent(DocumentNodeSnapshot),
    ContentDocument(DocumentNodeSnapshot),
}

impl DocumentNodeAssociatedSnapshot {
    pub fn node(&self) -> &DocumentNodeSnapshot {
        match self {
            Self::TemplateContent(node) | Self::ContentDocument(node) => node,
        }
    }

    pub fn node_mut(&mut self) -> &mut DocumentNodeSnapshot {
        match self {
            Self::TemplateContent(node) | Self::ContentDocument(node) => node,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentNodeSnapshot {
    pub node_id: DocumentSnapshotNodeId,
    pub parent_id: Option<DocumentSnapshotNodeId>,
    pub inspector_identity: Option<DocumentNodeInspectorIdentity>,
    pub inspector_parent_identity: Option<DocumentNodeInspectorIdentity>,
    pub frontend_node_id: Option<u32>,
    pub parent_frontend_node_id: Option<u32>,
    pub backend_node_id: Option<u32>,
    pub frame_id: Option<String>,
    pub node_type: u8,
    pub node_name: String,
    pub local_name: String,
    pub node_value: String,
    pub child_count: usize,
    pub document_url: String,
    pub base_url: String,
    pub namespace_uri: Option<String>,
    pub attributes: Vec<DocumentNodeAttributeSnapshot>,
    pub document_type_name: Option<String>,
    pub public_id: Option<String>,
    pub system_id: Option<String>,
    pub is_element: bool,
    pub has_geometry: bool,
    pub shadow_root_type: Option<String>,
    pub shadow_roots: Vec<DocumentNodeSnapshot>,
    /// CDP pseudo-element type for an inspector-only node such as `marker`.
    /// The originating element remains the snapshot identity owner.
    pub pseudo_type: Option<String>,
    pub pseudo_elements: Vec<DocumentNodeSnapshot>,
    /// A non-child node associated with this DOM node. An HTML template owns a
    /// shallow template-content fragment; an iframe/frame owner can expose its
    /// current content document. Those host categories are mutually exclusive.
    pub associated: Option<Box<DocumentNodeAssociatedSnapshot>>,
    pub children: Vec<DocumentNodeSnapshot>,
}

impl DocumentNodeSnapshot {
    pub fn associated_node(&self) -> Option<&Self> {
        self.associated
            .as_deref()
            .map(|associated| associated.node())
    }

    pub fn associated_node_mut(&mut self) -> Option<&mut Self> {
        self.associated
            .as_deref_mut()
            .map(|associated| associated.node_mut())
    }

    pub fn template_content(&self) -> Option<&Self> {
        match self.associated.as_deref() {
            Some(DocumentNodeAssociatedSnapshot::TemplateContent(content)) => Some(content),
            _ => None,
        }
    }

    pub fn content_document(&self) -> Option<&Self> {
        match self.associated.as_deref() {
            Some(DocumentNodeAssociatedSnapshot::ContentDocument(document)) => Some(document),
            _ => None,
        }
    }
}

pub const RENDERER_BACKEND_NODE_ID_START: u32 = 2_000_000_000;
// Chromium's V8 inspector caps protocol value construction at
// kMaxProtocolDepth = 1000. Blink's DOM deep serialization keeps DOM node
// expansion as a separate maxNodeDepth concern. Keep the same split here:
// protocol/BiDi depth parameters retain their protocol meaning, while these
// implementation caps stop Rust output builders from recursing without bound.
pub const MAX_INSPECTOR_PROTOCOL_VALUE_DEPTH: usize = 1000;
pub const MAX_DOM_OUTPUT_TREE_DEPTH: usize = MAX_INSPECTOR_PROTOCOL_VALUE_DEPTH;
pub const MAX_JSON_OUTPUT_TREE_DEPTH: usize = MAX_INSPECTOR_PROTOCOL_VALUE_DEPTH;

pub const fn is_renderer_backend_node_id(id: u32) -> bool {
    id >= RENDERER_BACKEND_NODE_ID_START
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentNodeObjectSnapshot {
    pub frame_id: Option<String>,
    pub owner_node_id: Option<DocumentSnapshotNodeId>,
    pub node_path: Option<Vec<usize>>,
    pub snapshot: DocumentNodeSnapshot,
}

pub use inspector_state::{
    RendererDomDebuggerDomBreakpointType, RendererDomDebuggerEventListenerBreakpoint,
    RendererDomDebuggerXhrBreakpoint, RendererInspectorProtocolConfiguration,
    RendererInspectorProtocolConfigurationCommand, RendererInspectorSessionRestoreSnapshot,
    V8InspectorSessionAttach, V8InspectorSessionState,
    renderer_inspector_protocol_configuration_command_from_message,
    renderer_inspector_protocol_configuration_command_from_method,
};
pub use navigation_history::replace_navigation_entry_seed_for_javascript_url as apply_child_browsing_context_javascript_url_navigation_to_entry_seed;
pub use navigation_history::{
    NavigationActivationSeed, NavigationHistoryEntryId, NavigationHistoryEntrySeed,
    NavigationHistoryMutation, NavigationHistorySerializedEntry, NavigationSourceDocument,
    NavigationTraversalSeedCandidate, SessionHistoryUpdateKind,
    apply_child_browsing_context_navigation_to_entry_seed,
    child_browsing_context_single_entry_seed, cross_document_navigation_seed,
    initial_navigation_history_seed, reload_navigation_seed,
    replace_child_browsing_context_navigation_in_entry_seed,
    replace_navigation_entry_seed_for_javascript_url, traversal_navigation_seed_candidate,
};

/// A rectangle relative to a DOM node that should be exposed by a
/// scroll-into-view operation.
///
/// CDP's `DOM.scrollIntoViewIfNeeded` accepts this optional payload. Keeping
/// it in the shared page types lets the protocol pass the request to the
/// renderer without erasing it into JSON or reinterpreting it in the browser
/// process.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DomScrollIntoViewRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl DomScrollIntoViewRect {
    /// Creates a relative scroll rectangle when every component is a finite
    /// protocol number.
    ///
    /// Keeping the fields private makes this invariant shared by every command
    /// frontend and prevents non-finite coordinates from reaching renderer
    /// geometry.
    pub fn try_new(x: f64, y: f64, width: f64, height: f64) -> Option<Self> {
        [x, y, width, height]
            .into_iter()
            .all(f64::is_finite)
            .then_some(Self {
                x,
                y,
                width,
                height,
            })
    }

    pub fn x(self) -> f64 {
        self.x
    }

    pub fn y(self) -> f64 {
        self.y
    }

    pub fn width(self) -> f64 {
        self.width
    }

    pub fn height(self) -> f64 {
        self.height
    }
}

/// Document navigations retain the loader's per-hop metadata directly.
pub type NavigationRedirect = RedirectInfo;

#[derive(Clone, Debug)]
pub struct NavigationResponse {
    pub final_url: Url,
    pub status: u16,
    pub status_text: Option<String>,
    pub headers: Vec<(String, Vec<u8>)>,
    body: MaterializedResponseBody,
    pub request_cookie_report: Option<StoredCookieQueryReport>,
    pub request_include_credentials: bool,
    pub cookie_set_reports: Vec<StoredCookieSetReport>,
    pub redirected: bool,
    pub redirect_chain: Vec<NavigationRedirect>,
    pub from_cache: bool,
    pub cache_state: moli_fetch::ResponseCacheState,
    pub preload_state: moli_fetch::ResponsePreloadState,
    pub network_metadata: NetworkResponseMetadata,
    redirect_source: moli_fetch::RedirectSource,
    network_request_extra_info: Option<NetworkRequestExtraInfo>,
    network_response_extra_info: Option<Box<NetworkResponseExtraInfo>>,
}

impl NavigationResponse {
    pub fn body_text(&self) -> &str {
        self.body.text()
    }

    pub fn body_bytes(&self) -> &[u8] {
        self.body.as_ref()
    }

    pub fn shared_body(&self) -> &MaterializedResponseBody {
        &self.body
    }

    /// Clones the complete materialized byte payload for compatibility callers
    /// whose public contract requires an owned full-body buffer.
    pub fn clone_body_bytes(&self) -> Vec<u8> {
        self.body_bytes().to_vec()
    }

    /// Leaves the body empty and reuses the allocation when uniquely owned.
    pub fn take_body_bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.body).into_bytes()
    }

    pub fn materialized_body(&self) -> ResponseBody {
        self.body.clone().into()
    }

    pub fn head(&self) -> ResponseHead {
        ResponseHead {
            final_url: self.final_url.clone(),
            status: self.status,
            status_text: self.status_text.clone(),
            headers: self.headers.clone(),
            request_cookie_report: self.request_cookie_report.clone(),
            request_include_credentials: self.request_include_credentials,
            cookie_set_reports: self.cookie_set_reports.clone(),
            redirected: self.redirected,
            redirect_chain: self.redirect_chain.clone(),
            from_cache: self.from_cache,
            cache_state: self.cache_state,
            preload_state: self.preload_state.clone(),
            network_metadata: self.network_metadata.clone(),
        }
    }

    pub fn from_head_and_body(head: ResponseHead, body: String, body_bytes: Vec<u8>) -> Self {
        Self::from_head_and_materialized_body(
            head,
            ResponseBody::materialized_text(body, body_bytes),
        )
    }

    /// Headers configured on the HTTP transfer that produced this response.
    /// `None` distinguishes local, cached, and synthetic responses from a
    /// response observed at the network transport boundary.
    pub fn with_network_request_headers(
        self,
        network_request_headers: Option<Vec<(String, String)>>,
    ) -> Self {
        let report = self.request_cookie_report.clone().unwrap_or_default();
        self.with_network_request_extra_info(network_request_headers.map(|headers| {
            NetworkRequestExtraInfo {
                headers,
                cookie_report: report,
            }
        }))
    }

    pub fn with_network_request_extra_info(
        mut self,
        extra_info: Option<NetworkRequestExtraInfo>,
    ) -> Self {
        self.network_request_extra_info = extra_info;
        self
    }

    pub fn network_request_extra_info(&self) -> Option<&NetworkRequestExtraInfo> {
        self.network_request_extra_info.as_ref()
    }

    pub fn with_redirect_source(mut self, source: moli_fetch::RedirectSource) -> Self {
        self.redirect_source = source;
        self
    }

    pub fn redirect_source(&self) -> moli_fetch::RedirectSource {
        self.redirect_source
    }

    pub fn network_request_headers(&self) -> Option<&[(String, String)]> {
        self.network_request_extra_info
            .as_ref()
            .map(|info| info.headers.as_slice())
    }

    pub fn with_network_response_extra_info(
        mut self,
        extra_info: Option<NetworkResponseExtraInfo>,
    ) -> Self {
        self.network_response_extra_info = extra_info.map(Box::new);
        self
    }

    pub fn network_response_extra_info(&self) -> Option<&NetworkResponseExtraInfo> {
        self.network_response_extra_info.as_deref()
    }

    pub fn from_head_and_materialized_body(head: ResponseHead, body: ResponseBody) -> Self {
        let body = MaterializedResponseBody::try_from(body)
            .expect("NavigationResponse body should remain materialized text");
        Self::from_shared_body(head, body)
    }

    fn from_shared_body(head: ResponseHead, body: MaterializedResponseBody) -> Self {
        Self {
            final_url: head.final_url,
            status: head.status,
            status_text: head.status_text,
            headers: head.headers,
            body,
            request_cookie_report: head.request_cookie_report,
            request_include_credentials: head.request_include_credentials,
            cookie_set_reports: head.cookie_set_reports,
            redirected: head.redirected,
            redirect_chain: head.redirect_chain,
            from_cache: head.from_cache,
            cache_state: head.cache_state,
            preload_state: head.preload_state.clone(),
            network_metadata: head.network_metadata,
            redirect_source: moli_fetch::RedirectSource::Network,
            network_request_extra_info: None,
            network_response_extra_info: None,
        }
    }

    pub fn from_head_and_text_body(head: ResponseHead, body: String) -> Self {
        Self::from_head_and_body(head, body, Vec::new())
    }

    pub fn from_text_body(
        final_url: Url,
        status: u16,
        headers: Vec<(String, Vec<u8>)>,
        body: String,
    ) -> Self {
        Self::from_head_and_text_body(
            ResponseHead {
                status_text: None,
                final_url,
                status,
                headers,
                request_cookie_report: None,
                request_include_credentials: false,
                cookie_set_reports: Vec::new(),
                redirected: false,
                redirect_chain: Vec::new(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                network_metadata: Default::default(),
            },
            body,
        )
    }

    pub fn with_status_headers_from(
        source: &Self,
        status: u16,
        headers: Vec<(String, Vec<u8>)>,
    ) -> Self {
        let mut head = source.head();
        if head.status != status {
            head.status_text = None;
        }
        head.status = status;
        head.headers = headers;
        Self::from_head_and_materialized_body(head, source.materialized_body())
            .with_redirect_source(source.redirect_source)
            .with_network_request_extra_info(source.network_request_extra_info.clone())
            .with_network_response_extra_info(source.network_response_extra_info().cloned())
    }

    pub fn into_parts(self) -> (ResponseHead, String, Vec<u8>) {
        let (head, body) = self.into_body();
        let (text, bytes) = body
            .try_into_lossy_materialized_text()
            .expect("materialized response contains text");
        (head, text, bytes)
    }

    pub fn into_text_parts(self) -> (ResponseHead, String) {
        let (head, body) = self.into_shared_body();
        (head, body.into_text())
    }

    /// Reuses the exact byte allocation when uniquely owned.
    pub fn into_byte_parts(self) -> (ResponseHead, Vec<u8>) {
        let (head, body) = self.into_shared_body();
        (head, body.into_bytes())
    }

    pub fn into_body(self) -> (ResponseHead, ResponseBody) {
        let (head, body) = self.into_shared_body();
        (head, body.into())
    }

    fn into_shared_body(self) -> (ResponseHead, MaterializedResponseBody) {
        let head = ResponseHead {
            final_url: self.final_url,
            status: self.status,
            status_text: self.status_text,
            headers: self.headers,
            request_cookie_report: self.request_cookie_report,
            request_include_credentials: self.request_include_credentials,
            cookie_set_reports: self.cookie_set_reports,
            redirected: self.redirected,
            redirect_chain: self.redirect_chain,
            from_cache: self.from_cache,
            cache_state: self.cache_state,
            preload_state: self.preload_state.clone(),
            network_metadata: self.network_metadata,
        };
        (head, self.body)
    }
}

impl From<Response> for NavigationResponse {
    fn from(value: Response) -> Self {
        let extra_info = value.network_request_extra_info().cloned();
        let (head, body) = value.into_shared_body();
        Self::from_shared_body(head, body).with_network_request_extra_info(extra_info)
    }
}

impl From<NavigationResponse> for Response {
    fn from(value: NavigationResponse) -> Self {
        let extra_info = value.network_request_extra_info.clone();
        let (head, body) = value.into_shared_body();
        Self::from_shared_body(head, body).with_network_request_extra_info(extra_info)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScriptGlobalsSnapshotState {
    #[default]
    Uncaptured,
    Fresh,
    Dirty,
}

#[derive(Debug, Clone, Default)]
pub struct ScriptExecutionReport {
    pub runs: Vec<ScriptRun>,
    globals: Arc<BTreeMap<String, JsValueSnapshot>>,
    globals_snapshot_state: ScriptGlobalsSnapshotState,
    observable_output_items: Vec<ScriptObservableOutputItem>,
    console_messages: Vec<String>,
    lifecycle_errors: Vec<String>,
    inspector_issues: Vec<InspectorIssueSnapshot>,
    subresource_network_records: Vec<SubresourceNetworkRecord>,
    staged_subresource_lifecycle: Option<Box<StagedSubresourceReportState>>,
    websocket_network_events: Vec<WebSocketNetworkEvent>,
    websocket_lifecycle_events: Vec<WebSocketLifecycleEvent>,
}

#[derive(Debug, Clone, Default)]
struct StagedSubresourceReportState {
    requests: BTreeMap<u64, SubresourceRequestSnapshot>,
    responses: BTreeMap<u64, SubresourceResponseStarted>,
    bodies: BTreeMap<u64, SubresourceBodyFinished>,
    completed_handles: BTreeSet<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptNetworkOutput {
    items: Vec<ScriptNetworkOutputItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptNetworkOutputItem {
    SubresourceNetworkRecord(Box<SubresourceNetworkRecord>),
    SubresourceRequestStarted(Box<SubresourceRequestSnapshot>),
    SubresourceRequestUpdated(Box<SubresourceRequestSnapshot>),
    SubresourceRequestExtraInfo {
        handle: SubresourceNetworkRequestHandle,
        request: Option<Box<SubresourceRequestSnapshot>>,
        redirects: Vec<NavigationRedirect>,
        info: Box<NetworkRequestExtraInfo>,
    },
    SubresourceResponseStarted(Box<SubresourceResponseStarted>),
    SubresourceDataReceived(SubresourceDataReceived),
    SubresourceEventSourceMessageReceived(Box<SubresourceEventSourceMessageReceived>),
    SubresourceBodyFinished(Box<SubresourceBodyFinished>),
    WebSocketNetworkEvent(WebSocketNetworkEvent),
    WebSocketLifecycleEvent(WebSocketLifecycleEvent),
}

impl ScriptNetworkOutputItem {
    /// Release uploads from the page report after forwarding a full observation
    /// to the inspector. Redirects can retain earlier uploads even on a final GET.
    #[doc(hidden)]
    pub fn discard_report_uploads(&mut self) {
        fn has_upload(hop: &NavigationRedirect) -> bool {
            hop.dispatched_request
                .as_ref()
                .is_some_and(|request| request.body.is_some())
        }

        fn clear_redirect(hop: &mut NavigationRedirect) {
            if let Some(request) = &mut hop.dispatched_request
                && request.body.is_some()
            {
                Arc::make_mut(request).body = None;
            }
        }

        match self {
            Self::SubresourceNetworkRecord(record) => {
                // Request metadata and the terminal outcome have independent owners.
                // Dropping a direct upload must not copy an unrelated response body.
                if record.request_body().is_some() {
                    Arc::make_mut(&mut record.inner).request.body = None;
                }
                if matches!(record.outcome(), SubresourceNetworkOutcome::Success { redirect_chain, .. }
                    if redirect_chain.iter().any(has_upload))
                    && let SubresourceNetworkOutcome::Success { redirect_chain, .. } =
                        Arc::make_mut(&mut record.outcome)
                {
                    redirect_chain.iter_mut().for_each(clear_redirect);
                }
            }
            Self::SubresourceRequestStarted(request) | Self::SubresourceRequestUpdated(request) => {
                // A bodyless observation can keep sharing its immutable request.
                // Only detach the report's copy when there is an upload to drop.
                if request.request.body.is_some() {
                    Arc::make_mut(&mut request.request).body = None;
                }
                if let Some(hop) = &mut request.redirect {
                    clear_redirect(hop);
                }
            }
            Self::SubresourceResponseStarted(response) => {
                response.redirect_chain.iter_mut().for_each(clear_redirect);
            }
            _ => {}
        }
    }

    /// Only the optional diagnostic capture may move out of a queued network
    /// observation. Preserve the request, terminal result and streaming flags.
    #[doc(hidden)]
    pub fn observation_response_body_mut(&mut self) -> Option<&mut SubresourceResponseBody> {
        match self {
            Self::SubresourceNetworkRecord(record) => {
                let SubresourceNetworkOutcome::Success { response_body, .. } =
                    Arc::make_mut(&mut record.outcome)
                else {
                    return None;
                };
                Some(response_body)
            }
            Self::SubresourceBodyFinished(finished) => match &mut finished.result {
                SubresourceBodyFinishedResult::Ready(body) => Some(body),
                SubresourceBodyFinishedResult::FailedWithPartialBody { partial_body, .. } => {
                    Some(partial_body)
                }
                SubresourceBodyFinishedResult::Failed(_) => None,
            },
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptObservableOutput {
    items: Vec<ScriptObservableOutputItem>,
    console_messages: Vec<String>,
    lifecycle_errors: Vec<String>,
    inspector_issues: Vec<InspectorIssueSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptObservableOutputItem {
    ConsoleMessage(String),
    LifecycleError(String),
    InspectorIssue(Box<InspectorIssueSnapshot>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InspectorIssueSnapshot {
    QuirksMode(QuirksModeIssueSnapshot),
    ContentSecurityPolicy(ContentSecurityPolicyIssueSnapshot),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuirksModeIssueSnapshot {
    is_limited_quirks_mode: bool,
    document_node_id: u32,
    url: String,
}

impl QuirksModeIssueSnapshot {
    pub fn new(is_limited_quirks_mode: bool, document_node_id: u32, url: String) -> Self {
        Self {
            is_limited_quirks_mode,
            document_node_id,
            url,
        }
    }

    pub fn is_limited_quirks_mode(&self) -> bool {
        self.is_limited_quirks_mode
    }

    pub fn document_node_id(&self) -> u32 {
        self.document_node_id
    }

    pub fn url(&self) -> &str {
        &self.url
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentSecurityPolicyViolationType {
    Eval,
    WasmEval,
    Inline,
    TrustedTypesPolicy,
    TrustedTypesSink,
    Url,
    SubresourceIntegrity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectorSourceCodeLocationSnapshot {
    url: String,
    line_number: u32,
    column_number: u32,
}

impl InspectorSourceCodeLocationSnapshot {
    pub fn new(url: String, line_number: u32, column_number: u32) -> Self {
        Self {
            url,
            line_number,
            column_number,
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn line_number(&self) -> u32 {
        self.line_number
    }

    pub fn column_number(&self) -> u32 {
        self.column_number
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentSecurityPolicyIssueSnapshot {
    is_report_only: bool,
    violated_directive: String,
    violation_type: ContentSecurityPolicyViolationType,
    blocked_url: Option<String>,
    source_code_location: Option<InspectorSourceCodeLocationSnapshot>,
    violating_node_id: Option<u32>,
}

impl ContentSecurityPolicyIssueSnapshot {
    pub fn new(
        is_report_only: bool,
        violated_directive: String,
        violation_type: ContentSecurityPolicyViolationType,
    ) -> Self {
        Self {
            is_report_only,
            violated_directive,
            violation_type,
            blocked_url: None,
            source_code_location: None,
            violating_node_id: None,
        }
    }

    pub fn with_blocked_url(mut self, blocked_url: Option<String>) -> Self {
        self.blocked_url = blocked_url;
        self
    }

    pub fn with_source_code_location(
        mut self,
        source_code_location: Option<InspectorSourceCodeLocationSnapshot>,
    ) -> Self {
        self.source_code_location = source_code_location;
        self
    }

    pub fn with_violating_node_id(mut self, violating_node_id: Option<u32>) -> Self {
        self.violating_node_id = violating_node_id;
        self
    }

    pub fn is_report_only(&self) -> bool {
        self.is_report_only
    }

    pub fn violated_directive(&self) -> &str {
        &self.violated_directive
    }

    pub fn violation_type(&self) -> ContentSecurityPolicyViolationType {
        self.violation_type
    }

    pub fn blocked_url(&self) -> Option<&str> {
        self.blocked_url.as_deref()
    }

    pub fn source_code_location(&self) -> Option<&InspectorSourceCodeLocationSnapshot> {
        self.source_code_location.as_ref()
    }

    pub fn violating_node_id(&self) -> Option<u32> {
        self.violating_node_id
    }
}

impl ScriptNetworkOutput {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn from_items(items: impl IntoIterator<Item = ScriptNetworkOutputItem>) -> Self {
        let mut output = Self::default();
        for item in items {
            output.push_item(item);
        }
        output
    }

    pub fn into_items(self) -> impl Iterator<Item = ScriptNetworkOutputItem> {
        self.items.into_iter()
    }

    pub fn push_item(&mut self, item: ScriptNetworkOutputItem) {
        self.items.push(item);
    }
}

impl ScriptObservableOutput {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn from_items(items: impl IntoIterator<Item = ScriptObservableOutputItem>) -> Self {
        let mut output = Self::default();
        for item in items {
            output.push_item(item);
        }
        output
    }

    pub fn into_items(self) -> impl Iterator<Item = ScriptObservableOutputItem> {
        self.items.into_iter()
    }

    pub fn push_item(&mut self, item: ScriptObservableOutputItem) {
        self.items.push(item.clone());
        match item {
            ScriptObservableOutputItem::ConsoleMessage(message) => {
                self.console_messages.push(message);
            }
            ScriptObservableOutputItem::LifecycleError(error) => {
                self.lifecycle_errors.push(error);
            }
            ScriptObservableOutputItem::InspectorIssue(issue) => {
                self.inspector_issues.push(*issue);
            }
        }
    }
}

impl ScriptExecutionReport {
    pub fn runs(&self) -> &[ScriptRun] {
        &self.runs
    }

    pub fn globals(&self) -> &BTreeMap<String, JsValueSnapshot> {
        &self.globals
    }

    pub fn global(&self, name: &str) -> Option<&JsValueSnapshot> {
        self.globals.get(name)
    }

    /// Whether [`Self::globals`] reflects the current JavaScript realm.
    ///
    /// [`ScriptGlobalsSnapshotState::Uncaptured`] means the realm was created
    /// without the opt-in diagnostics needed to distinguish browser-provided
    /// globals from page-created globals. Protocol turns deliberately avoid
    /// refreshing an enabled snapshot. While this is
    /// [`ScriptGlobalsSnapshotState::Dirty`], `globals()` and `global()` expose
    /// the last complete snapshot for backward compatibility; callers that
    /// require current values must first request an asynchronous full
    /// page-state refresh.
    pub fn globals_snapshot_state(&self) -> ScriptGlobalsSnapshotState {
        self.globals_snapshot_state
    }

    pub fn globals_are_fresh(&self) -> bool {
        self.globals_snapshot_state == ScriptGlobalsSnapshotState::Fresh
    }

    pub fn fresh_globals(&self) -> Option<&BTreeMap<String, JsValueSnapshot>> {
        self.globals_are_fresh().then_some(self.globals())
    }

    pub fn mark_globals_snapshot_dirty(&mut self) -> bool {
        match self.globals_snapshot_state {
            ScriptGlobalsSnapshotState::Fresh => {
                self.globals_snapshot_state = ScriptGlobalsSnapshotState::Dirty;
                true
            }
            ScriptGlobalsSnapshotState::Uncaptured | ScriptGlobalsSnapshotState::Dirty => false,
        }
    }

    pub fn replace_globals_snapshot(&mut self, globals: BTreeMap<String, JsValueSnapshot>) -> bool {
        if self.globals_snapshot_state == ScriptGlobalsSnapshotState::Fresh
            && self.globals.as_ref() == &globals
        {
            return false;
        }
        self.globals = Arc::new(globals);
        self.globals_snapshot_state = ScriptGlobalsSnapshotState::Fresh;
        true
    }

    pub fn console_messages(&self) -> &[String] {
        &self.console_messages
    }

    pub fn lifecycle_errors(&self) -> &[String] {
        &self.lifecycle_errors
    }

    pub fn inspector_issues(&self) -> &[InspectorIssueSnapshot] {
        &self.inspector_issues
    }

    /// Incremental consumers can release completed captures while other loads remain in flight.
    pub fn take_subresource_network_records(&mut self) -> Vec<SubresourceNetworkRecord> {
        let records = std::mem::take(&mut self.subresource_network_records);
        if let Some(state) = self.staged_subresource_lifecycle.as_mut() {
            for handle in records.iter().filter_map(|record| record.request_handle()) {
                state.completed_handles.remove(&handle.get());
            }
        }
        records
    }

    pub fn subresource_network_records(&self) -> &[SubresourceNetworkRecord] {
        &self.subresource_network_records
    }

    pub fn websocket_network_events(&self) -> &[WebSocketNetworkEvent] {
        &self.websocket_network_events
    }

    pub fn websocket_lifecycle_events(&self) -> &[WebSocketLifecycleEvent] {
        &self.websocket_lifecycle_events
    }

    pub fn observable_output_items(&self) -> &[ScriptObservableOutputItem] {
        &self.observable_output_items
    }

    pub fn extend_observable_output(&mut self, output: ScriptObservableOutput) {
        for item in output.into_items() {
            self.push_observable_output_item(item);
        }
    }

    pub fn extend_network_output(&mut self, output: ScriptNetworkOutput) {
        for item in output.into_items() {
            self.push_network_output_item(item);
        }
    }

    fn push_observable_output_item(&mut self, item: ScriptObservableOutputItem) {
        self.observable_output_items.push(item.clone());
        match item {
            ScriptObservableOutputItem::ConsoleMessage(message) => {
                self.console_messages.push(message);
            }
            ScriptObservableOutputItem::LifecycleError(error) => {
                self.lifecycle_errors.push(error);
            }
            ScriptObservableOutputItem::InspectorIssue(issue) => {
                self.inspector_issues.push(*issue);
            }
        }
    }

    fn push_network_output_item(&mut self, item: ScriptNetworkOutputItem) {
        match item {
            ScriptNetworkOutputItem::SubresourceNetworkRecord(record) => {
                if let Some(handle) = record.request_handle() {
                    let handle = handle.get();
                    let state = self.staged_subresource_report_state_mut();
                    state.requests.remove(&handle);
                    state.responses.remove(&handle);
                    state.bodies.remove(&handle);
                    if !state.completed_handles.insert(handle) {
                        return;
                    }
                }
                self.subresource_network_records.push(*record);
            }
            ScriptNetworkOutputItem::SubresourceRequestStarted(request) => {
                let handle = request.handle().get();
                let state = self.staged_subresource_report_state_mut();
                if state.completed_handles.contains(&handle) {
                    return;
                }
                state.requests.insert(handle, *request);
                self.try_materialize_staged_subresource_record(handle);
            }
            ScriptNetworkOutputItem::SubresourceRequestUpdated(request) => {
                let handle = request.handle().get();
                let state = self.staged_subresource_report_state_mut();
                if let Some(current) = state.requests.get_mut(&handle) {
                    *current = *request;
                    self.try_materialize_staged_subresource_record(handle);
                }
            }
            ScriptNetworkOutputItem::SubresourceResponseStarted(response) => {
                let handle = response.handle().get();
                let state = self.staged_subresource_report_state_mut();
                if state.completed_handles.contains(&handle) {
                    return;
                }
                state.responses.insert(handle, *response);
                self.try_materialize_staged_subresource_record(handle);
            }
            ScriptNetworkOutputItem::SubresourceBodyFinished(body) => {
                let handle = body.handle().get();
                let state = self.staged_subresource_report_state_mut();
                if state.completed_handles.contains(&handle) {
                    return;
                }
                state.bodies.insert(handle, *body);
                self.try_materialize_staged_subresource_record(handle);
            }
            ScriptNetworkOutputItem::SubresourceRequestExtraInfo { .. }
            | ScriptNetworkOutputItem::SubresourceDataReceived(_)
            | ScriptNetworkOutputItem::SubresourceEventSourceMessageReceived(_) => {}
            ScriptNetworkOutputItem::WebSocketNetworkEvent(event) => {
                self.websocket_network_events.push(event);
            }
            ScriptNetworkOutputItem::WebSocketLifecycleEvent(event) => {
                self.websocket_lifecycle_events.push(event);
            }
        }
    }

    fn staged_subresource_report_state_mut(&mut self) -> &mut StagedSubresourceReportState {
        self.staged_subresource_lifecycle
            .get_or_insert_with(|| Box::new(StagedSubresourceReportState::default()))
    }

    fn try_materialize_staged_subresource_record(&mut self, handle: u64) {
        let record = {
            let Some(state) = self.staged_subresource_lifecycle.as_ref() else {
                return;
            };
            let Some(request) = state.requests.get(&handle) else {
                return;
            };
            let Some(body) = state.bodies.get(&handle) else {
                return;
            };
            let response = state.responses.get(&handle);
            let Some(record) =
                SubresourceNetworkRecord::from_staged_lifecycle(request, response, body)
            else {
                return;
            };
            record
        };

        let state = self
            .staged_subresource_lifecycle
            .as_mut()
            .expect("staged subresource state should remain allocated");
        state.requests.remove(&handle);
        state.responses.remove(&handle);
        state.bodies.remove(&handle);
        if state.completed_handles.insert(handle) {
            self.subresource_network_records.push(record);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BidiPreloadChannelHandoff {
    pub handoff_id: String,
    pub token: String,
    pub channel: String,
    pub ownership: Option<String>,
    pub serialization_options: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentStartScript {
    pub registry_key: Option<String>,
    /// DevTools session whose Page agent owns a named-world script.
    ///
    /// Blink keeps `InspectorPageAgent` state per DevTools session, so equal
    /// `worldName` values from two sessions must materialize different worlds.
    /// `None` is reserved for non-CDP registrations such as configured and
    /// WebDriver BiDi preloads.
    pub devtools_session: Option<DevToolsSessionKey>,
    pub source: String,
    pub world_name: Option<String>,
    pub has_bidi_channel_argument: bool,
    pub bidi_channel_handoffs: Vec<BidiPreloadChannelHandoff>,
}

impl DocumentStartScript {
    pub fn with_registry_key(&self, registry_key: impl Into<String>) -> Self {
        let mut script = self.clone();
        script.registry_key = Some(registry_key.into());
        script
    }

    pub fn with_devtools_session(&self, devtools_session: DevToolsSessionKey) -> Self {
        let mut script = self.clone();
        script.devtools_session = Some(devtools_session);
        script
    }
}

#[derive(Debug, Clone)]
pub struct SubresourceNetworkRecord {
    inner: Arc<SubresourceNetworkRecordInner>,
    // Restoring a queued response body changes only the outcome. The
    // consumer can keep sharing the Page's request and transport facts.
    outcome: Arc<SubresourceNetworkOutcome>,
}

#[derive(Debug, Clone)]
struct SubresourceNetworkRecordInner {
    frame_id: Option<String>,
    document_url: Url,
    request: SubresourceRequestData,
    request_handle: Option<SubresourceNetworkRequestHandle>,
    websocket_socket_id: Option<u64>,
    resource_type: SubresourceResourceType,
    request_initiator_type: SubresourceRequestInitiatorType,
    cookie_set_reports: Vec<StoredCookieSetReport>,
    from_cache: bool,
    network_request_headers: Option<Vec<(String, String)>>,
    network_metadata: NetworkResponseMetadata,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubresourceNetworkRequestHandle(u64);

impl SubresourceNetworkRequestHandle {
    pub fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn get(self) -> u64 {
        self.0
    }
}

/// Request data shared by subresource observation and interception stages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubresourceRequestData {
    pub url: Url,
    pub method: String,
    pub headers: moli_fetch::RequestHeaders,
    pub body: Option<moli_fetch::RequestBody>,
    pub load_metadata: Option<moli_fetch::RequestLoadMetadata>,
    pub cookie_report: Option<StoredCookieQueryReport>,
}

impl SubresourceRequestData {
    fn new(
        url: Url,
        method: String,
        headers: moli_fetch::RequestHeaders,
        body: Option<moli_fetch::RequestBody>,
        cookie_report: Option<StoredCookieQueryReport>,
    ) -> Self {
        Self {
            url,
            method,
            headers,
            body,
            load_metadata: None,
            cookie_report,
        }
    }
}

// Sample each staged event at the producer. Renderer publication and CDP
// replay can batch an entire load long after the transport has finished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubresourceRequestSnapshot {
    observed_at: Instant,
    redirect: Option<Box<NavigationRedirect>>,
    handle: SubresourceNetworkRequestHandle,
    frame_id: Option<String>,
    document_url: Url,
    // Page history and renderer transport both retain this observation.
    // Builders detach only if another reader has already taken a snapshot.
    request: Arc<SubresourceRequestData>,
    keepalive: bool,
    resource_type: SubresourceResourceType,
    request_initiator_type: SubresourceRequestInitiatorType,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubresourceResponseStarted {
    observed_at: Instant,
    handle: SubresourceNetworkRequestHandle,
    redirect_chain: Vec<NavigationRedirect>,
    final_url: Url,
    status: u16,
    status_text: Option<String>,
    // The header block is immutable after receipt, like request ExtraInfo.
    response_headers: Arc<[(String, Vec<u8>)]>,
    cookie_set_reports: Vec<StoredCookieSetReport>,
    from_cache: bool,
    // The Page log and the protocol stream retain the same transport
    // observation. Keep the headers and cookie report together.
    network_request_extra_info: Option<Arc<NetworkRequestExtraInfo>>,
    network_metadata: NetworkResponseMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubresourceDataReceived {
    observed_at: Instant,
    handle: SubresourceNetworkRequestHandle,
    data_length: usize,
    encoded_data_length: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubresourceEventSourceMessageReceived {
    observed_at: Instant,
    handle: SubresourceNetworkRequestHandle,
    event_name: String,
    event_id: String,
    data: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubresourceBodyFinished {
    observed_at: Instant,
    handle: SubresourceNetworkRequestHandle,
    result: SubresourceBodyFinishedResult,
    data_was_streamed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubresourceBodyFinishedResult {
    Ready(SubresourceResponseBody),
    Failed(String),
    FailedWithPartialBody {
        error_text: String,
        partial_body: SubresourceResponseBody,
    },
}

impl PartialEq for SubresourceNetworkRecord {
    fn eq(&self, other: &Self) -> bool {
        let left = self.inner.as_ref();
        let right = other.inner.as_ref();
        (Arc::ptr_eq(&self.inner, &other.inner)
            || (left.frame_id == right.frame_id
                && left.document_url == right.document_url
                && left.websocket_socket_id == right.websocket_socket_id
                && left.request == right.request
                && left.resource_type == right.resource_type
                && left.request_initiator_type == right.request_initiator_type
                && left.cookie_set_reports == right.cookie_set_reports
                && left.from_cache == right.from_cache
                && left.network_request_headers == right.network_request_headers
                && left.network_metadata == right.network_metadata))
            && self.outcome == other.outcome
    }
}

impl Eq for SubresourceNetworkRecord {}

impl SubresourceRequestSnapshot {
    pub fn new(
        handle: SubresourceNetworkRequestHandle,
        frame_id: Option<String>,
        document_url: Url,
        url: Url,
        method: String,
        request_headers: moli_fetch::RequestHeaders,
        request_body: Option<moli_fetch::RequestBody>,
        resource_type: SubresourceResourceType,
        request_initiator_type: SubresourceRequestInitiatorType,
        request_cookie_report: Option<StoredCookieQueryReport>,
    ) -> Self {
        Self {
            observed_at: Instant::now(),
            redirect: None,
            handle,
            frame_id,
            document_url,
            request: Arc::new(SubresourceRequestData::new(
                url,
                method,
                request_headers,
                request_body,
                request_cookie_report,
            )),
            keepalive: false,
            resource_type,
            request_initiator_type,
        }
    }

    pub fn with_redirect(mut self, redirect: Option<NavigationRedirect>) -> Self {
        self.redirect = redirect.map(Box::new);
        self
    }
    pub fn redirect(&self) -> Option<&NavigationRedirect> {
        self.redirect.as_deref()
    }

    pub fn handle(&self) -> SubresourceNetworkRequestHandle {
        self.handle
    }

    pub fn with_keepalive(mut self, keepalive: bool) -> Self {
        self.keepalive = keepalive;
        self
    }

    pub fn with_load_metadata(mut self, metadata: Option<moli_fetch::RequestLoadMetadata>) -> Self {
        Arc::make_mut(&mut self.request).load_metadata = metadata;
        self
    }

    pub fn load_metadata(&self) -> Option<moli_fetch::RequestLoadMetadata> {
        self.request.load_metadata
    }

    pub fn frame_id(&self) -> Option<&str> {
        self.frame_id.as_deref()
    }

    pub fn document_url(&self) -> &Url {
        &self.document_url
    }

    pub fn request(&self) -> &SubresourceRequestData {
        &self.request
    }

    pub fn url(&self) -> &Url {
        &self.request.url
    }

    pub fn method(&self) -> &str {
        &self.request.method
    }

    pub fn request_headers(&self) -> &moli_fetch::RequestHeaders {
        &self.request.headers
    }

    pub fn request_body(&self) -> Option<&moli_fetch::RequestBody> {
        self.request.body.as_ref()
    }

    pub fn request_body_bytes(&self) -> Option<&bytes::Bytes> {
        self.request
            .body
            .as_ref()
            .map(moli_fetch::RequestBody::bytes)
    }

    pub fn keepalive(&self) -> bool {
        self.keepalive
    }

    pub fn resource_type(&self) -> SubresourceResourceType {
        self.resource_type
    }

    pub fn request_initiator_type(&self) -> SubresourceRequestInitiatorType {
        self.request_initiator_type
    }

    pub fn request_cookie_report(&self) -> Option<&StoredCookieQueryReport> {
        self.request.cookie_report.as_ref()
    }
    pub fn observed_at(&self) -> Instant {
        self.observed_at
    }
}

impl SubresourceResponseStarted {
    pub fn new(
        handle: SubresourceNetworkRequestHandle,
        redirect_chain: Vec<NavigationRedirect>,
        final_url: Url,
        status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        cookie_set_reports: Vec<StoredCookieSetReport>,
    ) -> Self {
        Self {
            observed_at: Instant::now(),
            handle,
            redirect_chain,
            final_url,
            status,
            status_text: None,
            response_headers: response_headers.into(),
            cookie_set_reports,
            from_cache: false,
            network_request_extra_info: None,
            network_metadata: Default::default(),
        }
    }

    pub fn with_status_text(mut self, status_text: Option<String>) -> Self {
        self.status_text = status_text;
        self
    }

    pub fn with_from_cache(mut self, from_cache: bool) -> Self {
        self.from_cache = from_cache;
        self
    }

    pub fn with_network_request_extra_info(
        mut self,
        extra_info: Option<NetworkRequestExtraInfo>,
    ) -> Self {
        self.network_request_extra_info = extra_info.map(Arc::new);
        self
    }

    pub fn network_request_extra_info(&self) -> Option<&NetworkRequestExtraInfo> {
        self.network_request_extra_info.as_deref()
    }

    pub fn with_network_metadata(mut self, network_metadata: NetworkResponseMetadata) -> Self {
        self.network_metadata = network_metadata;
        self
    }

    pub fn handle(&self) -> SubresourceNetworkRequestHandle {
        self.handle
    }

    pub fn redirect_chain(&self) -> &[NavigationRedirect] {
        &self.redirect_chain
    }

    pub fn final_url(&self) -> &Url {
        &self.final_url
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn status_text(&self) -> Option<&str> {
        self.status_text.as_deref()
    }

    pub fn response_headers(&self) -> &[(String, Vec<u8>)] {
        &self.response_headers
    }

    pub fn cookie_set_reports(&self) -> &[StoredCookieSetReport] {
        &self.cookie_set_reports
    }

    pub fn from_cache(&self) -> bool {
        self.from_cache
    }

    pub fn network_request_headers(&self) -> Option<&[(String, String)]> {
        self.network_request_extra_info
            .as_ref()
            .map(|info| info.headers.as_slice())
    }

    pub fn network_metadata(&self) -> &NetworkResponseMetadata {
        &self.network_metadata
    }
    pub fn observed_at(&self) -> Instant {
        self.observed_at
    }
}

impl SubresourceDataReceived {
    pub fn new(
        handle: SubresourceNetworkRequestHandle,
        data_length: usize,
        encoded_data_length: usize,
    ) -> Self {
        Self {
            observed_at: Instant::now(),
            handle,
            data_length,
            encoded_data_length,
        }
    }

    pub fn handle(&self) -> SubresourceNetworkRequestHandle {
        self.handle
    }

    pub fn data_length(&self) -> usize {
        self.data_length
    }

    pub fn encoded_data_length(&self) -> usize {
        self.encoded_data_length
    }
    pub fn observed_at(&self) -> Instant {
        self.observed_at
    }
}

impl SubresourceEventSourceMessageReceived {
    pub fn new(
        handle: SubresourceNetworkRequestHandle,
        event_name: String,
        event_id: String,
        data: String,
    ) -> Self {
        Self {
            observed_at: Instant::now(),
            handle,
            event_name,
            event_id,
            data,
        }
    }

    pub fn handle(&self) -> SubresourceNetworkRequestHandle {
        self.handle
    }

    pub fn event_name(&self) -> &str {
        &self.event_name
    }

    pub fn event_id(&self) -> &str {
        &self.event_id
    }

    pub fn data(&self) -> &str {
        &self.data
    }
    pub fn observed_at(&self) -> Instant {
        self.observed_at
    }
}

impl SubresourceBodyFinished {
    pub fn ready(handle: SubresourceNetworkRequestHandle, body: SubresourceResponseBody) -> Self {
        Self {
            observed_at: Instant::now(),
            handle,
            result: SubresourceBodyFinishedResult::Ready(body),
            data_was_streamed: false,
        }
    }

    pub fn ready_after_streaming(
        handle: SubresourceNetworkRequestHandle,
        body: SubresourceResponseBody,
    ) -> Self {
        Self {
            observed_at: Instant::now(),
            handle,
            result: SubresourceBodyFinishedResult::Ready(body),
            data_was_streamed: true,
        }
    }

    pub fn failed(handle: SubresourceNetworkRequestHandle, error_text: String) -> Self {
        Self {
            observed_at: Instant::now(),
            handle,
            result: SubresourceBodyFinishedResult::Failed(error_text),
            data_was_streamed: false,
        }
    }

    pub fn failed_with_partial_body(
        handle: SubresourceNetworkRequestHandle,
        error_text: String,
        partial_body: SubresourceResponseBody,
    ) -> Self {
        Self {
            observed_at: Instant::now(),
            handle,
            result: SubresourceBodyFinishedResult::FailedWithPartialBody {
                error_text,
                partial_body,
            },
            data_was_streamed: false,
        }
    }

    pub fn handle(&self) -> SubresourceNetworkRequestHandle {
        self.handle
    }

    pub fn result(&self) -> &SubresourceBodyFinishedResult {
        &self.result
    }

    pub fn data_was_streamed(&self) -> bool {
        self.data_was_streamed
    }
    pub fn observed_at(&self) -> Instant {
        self.observed_at
    }
}

#[derive(Debug, Clone)]
pub struct SubresourceResponseBody {
    inner: Arc<SubresourceResponseBodyInner>,
    prefix_len: Option<usize>,
}

#[derive(Debug)]
enum SubresourceResponseBodyInner {
    Bytes(BodyData),
    ParkableImage(ParkableImage),
    // Transport accounting survives even when no consumer needs the bytes.
    Uncaptured(UncapturedBody),
}

#[derive(Debug)]
struct UncapturedBody {
    len: usize,
    // Page.getResourceContent may read the original while it is still cached.
    // The report itself and Network events never own the cache entry.
    page_source: OnceLock<Weak<SubresourceResponseBody>>,
}

impl PartialEq for SubresourceResponseBody {
    fn eq(&self, other: &Self) -> bool {
        if self.len() != other.len() {
            return false;
        }
        if Arc::ptr_eq(&self.inner, &other.inner) {
            return true;
        }
        match (self.inner.as_ref(), other.inner.as_ref()) {
            (
                SubresourceResponseBodyInner::Bytes(left),
                SubresourceResponseBodyInner::Bytes(right),
            ) => {
                left.same_storage(right)
                    || left
                        .bytes()
                        .zip(right.bytes())
                        .is_some_and(|(left, right)| left[..self.len()] == right[..other.len()])
            }
            (
                SubresourceResponseBodyInner::ParkableImage(left),
                SubresourceResponseBodyInner::ParkableImage(right),
            ) => left.shares_storage_with(right),
            (
                SubresourceResponseBodyInner::Uncaptured(_),
                SubresourceResponseBodyInner::Uncaptured(_),
            ) => true,
            _ => false,
        }
    }
}

impl Eq for SubresourceResponseBody {}

#[derive(Debug)]
pub struct SubresourceResponseBodyWriter {
    writer: Option<BodyDataWriter>,
    len: usize,
    capture_limit: usize,
}

fn uncaptured_body_error() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "response body was not retained")
}

impl Default for SubresourceResponseBodyWriter {
    fn default() -> Self {
        Self::new(SUBRESOURCE_RESPONSE_BODY_MEMORY_LIMIT)
    }
}

impl SubresourceResponseBodyWriter {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn read_chunk(&self, offset: usize, max_len: usize) -> io::Result<Vec<u8>> {
        self.writer
            .as_ref()
            .ok_or_else(uncaptured_body_error)?
            .read_range(offset, max_len)
    }

    pub fn new(memory_limit: usize) -> Self {
        Self::with_memory_limit_and_disk_pool(memory_limit, None)
    }

    pub fn with_disk_pool(disk_pool: Option<DiskPool>) -> Self {
        Self::with_memory_limit_and_disk_pool(SUBRESOURCE_RESPONSE_BODY_MEMORY_LIMIT, disk_pool)
    }

    pub fn with_memory_limit_and_disk_pool(
        memory_limit: usize,
        disk_pool: Option<DiskPool>,
    ) -> Self {
        Self {
            writer: Some(BodyDataWriter::new(memory_limit, disk_pool)),
            len: 0,
            capture_limit: usize::MAX,
        }
    }

    /// A higher limit can extend an intact capture. Once the prefix is
    /// discarded the writer stays absent, even if the limit rises again.
    pub fn limit_capture(&mut self, limit: usize) {
        self.capture_limit = limit;
        if self.len > self.capture_limit {
            self.writer = None;
        }
    }

    pub fn may_write_to_disk(&self, bytes: usize) -> bool {
        self.len.saturating_add(bytes) <= self.capture_limit
            && self
                .writer
                .as_ref()
                .is_some_and(|writer| writer.will_flush_chunk(bytes))
    }

    pub fn append(&mut self, bytes: &[u8]) {
        self.len = self.len.saturating_add(bytes.len());
        if self.len > self.capture_limit {
            self.writer = None;
        } else if let Some(writer) = &mut self.writer {
            writer.append_or_buffer(bytes);
        }
    }

    pub fn finish(self) -> SubresourceResponseBody {
        match self.writer {
            Some(writer) => SubresourceResponseBody::from_body_data(writer.finish()),
            None => SubresourceResponseBody::uncaptured(self.len),
        }
    }

    pub fn finish_with_buffered_tail(self) -> SubresourceResponseBody {
        match self.writer {
            Some(writer) => {
                SubresourceResponseBody::from_body_data(writer.finish_with_buffered_tail())
            }
            None => SubresourceResponseBody::uncaptured(self.len),
        }
    }
}

impl SubresourceResponseBody {
    pub fn uncaptured(len: usize) -> Self {
        Self {
            inner: Arc::new(SubresourceResponseBodyInner::Uncaptured(UncapturedBody {
                len,
                page_source: OnceLock::new(),
            })),
            prefix_len: None,
        }
    }

    /// The report and its pending Network observation share this marker.
    /// Only admission to the renderer journal publishes the Page reference.
    #[doc(hidden)]
    pub fn publish_page_resource(&self, source: &Arc<Self>) {
        let SubresourceResponseBodyInner::Uncaptured(marker) = self.inner.as_ref() else {
            unreachable!("only a response marker accepts a Page source");
        };
        debug_assert_eq!(marker.len, source.len());
        let _ = marker.page_source.set(Arc::downgrade(source));
    }

    /// Only Page resource queries may follow a source reference. The Network
    /// domain applies its own capture limits, independently of Page.enable.
    pub fn materialize_page_resource(&self) -> io::Result<Vec<u8>> {
        match self.inner.as_ref() {
            SubresourceResponseBodyInner::Uncaptured(body) => body
                .page_source
                .get()
                .and_then(Weak::upgrade)
                .ok_or_else(uncaptured_body_error)?
                .read_chunk(0, self.len()),
            _ => self.materialize_bytes(),
        }
    }

    pub fn is_captured(&self) -> bool {
        !matches!(
            self.inner.as_ref(),
            SubresourceResponseBodyInner::Uncaptured(_)
        )
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self::from_body_data(bytes.into())
    }

    pub fn from_shared_bytes(bytes: bytes::Bytes) -> Self {
        Self::from_body_data(bytes.into())
    }

    pub fn from_body_data(body: BodyData) -> Self {
        Self {
            inner: Arc::new(SubresourceResponseBodyInner::Bytes(body)),
            prefix_len: None,
        }
    }

    pub fn blob_data(&self) -> Option<BlobData> {
        match self.inner.as_ref() {
            SubresourceResponseBodyInner::Bytes(body) => Some(body.blob().slice(0..self.len())),
            SubresourceResponseBodyInner::ParkableImage(_)
            | SubresourceResponseBodyInner::Uncaptured(_) => None,
        }
    }

    /// Builds a response body that shares the encoded image backing.
    /// Cloning this body does not clone bytes.
    pub fn from_parkable_image(image: ParkableImage) -> Self {
        Self {
            inner: Arc::new(SubresourceResponseBodyInner::ParkableImage(image)),
            prefix_len: None,
        }
    }

    /// A bounded readable view of the same capture, without copying or
    /// re-spooling. The entire backing remains alive; bounded caches must
    /// charge `retained_size_bytes()`, not this view's `len()`.
    pub fn prefix(&self, len: usize) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            prefix_len: Some(len.min(self.len())),
        }
    }

    /// Shares the original Fetch allocation, including its budget charge.
    pub fn from_fetch_response(response: &Response) -> Self {
        Self::from_body_data(response.shared_body().shared_data())
    }

    /// Shares the original navigation allocation, including its budget charge.
    pub fn from_navigation_response(response: &NavigationResponse) -> Self {
        Self::from_body_data(response.shared_body().shared_data())
    }

    pub fn bytes(&self) -> Cow<'_, [u8]> {
        self.diagnostic_bytes()
    }

    /// Best-effort byte view for diagnostics and legacy tests. Production
    /// protocol paths should use `try_bytes`.
    pub fn diagnostic_bytes(&self) -> Cow<'_, [u8]> {
        self.try_bytes().unwrap_or_else(|_| Cow::Owned(Vec::new()))
    }

    pub fn try_bytes(&self) -> io::Result<Cow<'_, [u8]>> {
        match self.inner.as_ref() {
            SubresourceResponseBodyInner::Uncaptured(_) => Err(uncaptured_body_error()),
            SubresourceResponseBodyInner::Bytes(body) => match body.bytes() {
                Some(bytes) => Ok(Cow::Borrowed(&bytes[..self.len()])),
                None => self.materialize_bytes().map(Cow::Owned),
            },
            SubresourceResponseBodyInner::ParkableImage(image) => image
                .snapshot()
                .map(|snapshot| Cow::Owned(snapshot[..self.len()].to_vec())),
        }
    }

    /// Explicit byte-level equality for callers that intentionally accept
    /// source I/O while comparing bodies.
    pub fn try_byte_eq(&self, other: &Self) -> io::Result<bool> {
        if self.len() != other.len() {
            return Ok(false);
        }
        let left = self.try_bytes()?;
        let right = other.try_bytes()?;
        Ok(left == right)
    }

    /// Best-effort byte-level equality for diagnostics and legacy tests.
    pub fn diagnostic_byte_eq(&self, other: &Self) -> bool {
        self.try_byte_eq(other).unwrap_or(false)
    }

    pub fn clone_body_bytes(&self) -> Vec<u8> {
        self.diagnostic_clone_body_bytes()
    }

    /// Best-effort owned byte clone for diagnostics and legacy tests.
    /// Production protocol paths should use `materialize_bytes`.
    pub fn diagnostic_clone_body_bytes(&self) -> Vec<u8> {
        self.materialize_bytes().unwrap_or_default()
    }

    pub fn clone_body_bytes_from(&self, offset: usize) -> Vec<u8> {
        self.diagnostic_clone_body_bytes_from(offset)
    }

    /// Best-effort owned byte clone from an offset for diagnostics and legacy
    /// tests. Production protocol paths should use `materialize_bytes_from`.
    pub fn diagnostic_clone_body_bytes_from(&self, offset: usize) -> Vec<u8> {
        self.materialize_bytes_from(offset).unwrap_or_default()
    }

    pub fn materialize_bytes(&self) -> io::Result<Vec<u8>> {
        self.materialize_bytes_from(0)
    }

    pub fn materialize_bytes_from(&self, offset: usize) -> io::Result<Vec<u8>> {
        self.read_chunk(offset, self.len().saturating_sub(offset))
    }

    pub fn read_chunk(&self, offset: usize, max_len: usize) -> io::Result<Vec<u8>> {
        let max_len = max_len.min(self.len().saturating_sub(offset));
        if max_len == 0 && self.is_captured() {
            return Ok(Vec::new());
        }
        match self.inner.as_ref() {
            SubresourceResponseBodyInner::Uncaptured(_) => Err(uncaptured_body_error()),
            SubresourceResponseBodyInner::Bytes(body) => body.read_range(offset, max_len),
            SubresourceResponseBodyInner::ParkableImage(image) => image.read_range(offset, max_len),
        }
    }

    pub fn write_bytes_to<W: Write>(&self, writer: &mut W) -> io::Result<()> {
        if self.prefix_len.is_some() && self.is_captured() {
            let mut offset = 0;
            while offset < self.len() {
                let bytes = self.read_chunk(offset, 64 * 1024)?;
                writer.write_all(&bytes)?;
                offset += bytes.len();
            }
            return Ok(());
        }
        match self.inner.as_ref() {
            SubresourceResponseBodyInner::Uncaptured(_) => Err(uncaptured_body_error()),
            SubresourceResponseBodyInner::Bytes(body) => body.write_to(writer),
            SubresourceResponseBodyInner::ParkableImage(image) => {
                writer.write_all(&image.snapshot()?)
            }
        }
    }

    pub fn len(&self) -> usize {
        let len = match self.inner.as_ref() {
            SubresourceResponseBodyInner::Uncaptured(body) => body.len,
            SubresourceResponseBodyInner::Bytes(body) => body.len(),
            SubresourceResponseBodyInner::ParkableImage(image) => image.len(),
        };
        self.prefix_len.map_or(len, |prefix| prefix.min(len))
    }

    /// Storage byte charge for the whole backing retained by this view.
    /// Shared backings are conservatively charged in full for each entry.
    /// This does not read or materialize the body, and excludes object metadata.
    pub fn retained_size_bytes(&self) -> usize {
        match self.inner.as_ref() {
            SubresourceResponseBodyInner::Uncaptured(_) => 0,
            SubresourceResponseBodyInner::Bytes(body) => body.retained_size_bytes(),
            SubresourceResponseBodyInner::ParkableImage(image) => image.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Clone, Default)]
pub struct SubresourceResponseWaitCriteria {
    pub url_contains: Option<String>,
    pub url_regex: Option<Regex>,
    pub body_contains: Option<String>,
    pub body_regex: Option<Regex>,
    pub json_path_equals: Option<SubresourceJsonPathEquals>,
    pub json_path_regex: Option<SubresourceJsonPathRegex>,
}

impl SubresourceResponseWaitCriteria {
    pub fn is_empty(&self) -> bool {
        self.url_contains.is_none() && self.url_regex.is_none() && !self.requires_response_body()
    }

    /// Compatibility matcher for diagnostic surfaces that prefer best-effort
    /// matching over surfacing a response-body source read error.
    pub fn matches(&self, record: &SubresourceNetworkRecord) -> bool {
        self.diagnostic_matches(record)
    }

    /// Best-effort matcher for diagnostics such as trace summaries. Unreadable
    /// response bodies are treated as no match so diagnostics can still render.
    pub fn diagnostic_matches(&self, record: &SubresourceNetworkRecord) -> bool {
        self.try_matches(record).unwrap_or(false)
    }

    /// Fallible matcher for production wait paths. A body-backed criterion
    /// should not silently treat an unreadable response body as empty text.
    pub fn try_matches(&self, record: &SubresourceNetworkRecord) -> io::Result<bool> {
        if let Some(needle) = self.url_contains.as_deref()
            && !record.url().as_str().contains(needle)
            && !matches!(
                record.outcome(),
                SubresourceNetworkOutcome::Success { final_url, .. }
                    if final_url.as_str().contains(needle)
            )
        {
            return Ok(false);
        }

        if let Some(regex) = self.url_regex.as_ref()
            && !regex.is_match(record.url().as_str())
            && !matches!(
                record.outcome(),
                SubresourceNetworkOutcome::Success { final_url, .. }
                    if regex.is_match(final_url.as_str())
            )
        {
            return Ok(false);
        }

        let SubresourceNetworkOutcome::Success {
            response_headers,
            response_body,
            ..
        } = record.outcome()
        else {
            return Ok(!self.requires_response_body());
        };

        let response_body_bytes = if self.requires_response_body() {
            Some(response_body.try_bytes()?)
        } else {
            None
        };
        let response_body_text = response_body_bytes.as_deref().map(String::from_utf8_lossy);

        if let Some(needle) = self.body_contains.as_deref()
            && !response_body_text
                .as_deref()
                .unwrap_or_default()
                .contains(needle)
        {
            return Ok(false);
        }

        if let Some(regex) = self.body_regex.as_ref()
            && !regex.is_match(response_body_text.as_deref().unwrap_or_default())
        {
            return Ok(false);
        }

        if let Some(expectation) = self.json_path_equals.as_ref()
            && !json_path_equals(
                response_headers,
                response_body_text.as_deref().unwrap_or_default(),
                expectation,
            )
        {
            return Ok(false);
        }

        if let Some(expectation) = self.json_path_regex.as_ref()
            && !json_path_matches_regex(
                response_headers,
                response_body_text.as_deref().unwrap_or_default(),
                expectation,
            )
        {
            return Ok(false);
        }

        Ok(true)
    }

    pub fn requires_response_body(&self) -> bool {
        self.body_contains.is_some()
            || self.body_regex.is_some()
            || self.json_path_equals.is_some()
            || self.json_path_regex.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubresourceJsonPathEquals {
    pub path: Vec<String>,
    pub expected: String,
}

#[derive(Debug, Clone)]
pub struct SubresourceJsonPathRegex {
    pub path: Vec<String>,
    pub regex: Regex,
}

fn json_path_equals(
    headers: &[(String, Vec<u8>)],
    body: &str,
    expectation: &SubresourceJsonPathEquals,
) -> bool {
    json_path_satisfies(headers, body, &expectation.path, |value| {
        json_value_equals_string(value, &expectation.expected)
    })
}

fn json_path_matches_regex(
    headers: &[(String, Vec<u8>)],
    body: &str,
    expectation: &SubresourceJsonPathRegex,
) -> bool {
    json_path_satisfies(headers, body, &expectation.path, |value| {
        json_value_matches_regex(value, &expectation.regex)
    })
}

fn json_path_satisfies(
    headers: &[(String, Vec<u8>)],
    body: &str,
    path: &[String],
    predicate: impl FnOnce(&Value) -> bool,
) -> bool {
    let Some(content_type) = extract_response_mime_essence(headers) else {
        return false;
    };
    if !is_json_mime(&content_type) {
        return false;
    }

    let Ok(parsed) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    let Some(value) = json_path_value(&parsed, path) else {
        return false;
    };
    predicate(value)
}

fn json_path_value<'a>(mut value: &'a Value, path: &[String]) -> Option<&'a Value> {
    for segment in path {
        value = match value {
            Value::Object(object) => object.get(segment)?,
            Value::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(value)
}

fn json_value_equals_string(value: &Value, expected: &str) -> bool {
    match value {
        Value::String(actual) => actual == expected,
        Value::Bool(actual) => actual.to_string() == expected,
        Value::Number(actual) => actual.to_string() == expected,
        Value::Null => expected == "null",
        Value::Array(_) | Value::Object(_) => *value == expected,
    }
}

fn json_value_matches_regex(value: &Value, regex: &Regex) -> bool {
    match value {
        Value::String(actual) => regex.is_match(actual),
        Value::Bool(actual) => regex.is_match(if *actual { "true" } else { "false" }),
        Value::Number(actual) => regex.is_match(&actual.to_string()),
        Value::Null => regex.is_match("null"),
        Value::Array(_) | Value::Object(_) => false,
    }
}

impl SubresourceNetworkRecord {
    fn from_staged_lifecycle(
        request: &SubresourceRequestSnapshot,
        response: Option<&SubresourceResponseStarted>,
        body: &SubresourceBodyFinished,
    ) -> Option<Self> {
        if request.handle() != body.handle()
            || response.is_some_and(|response| response.handle() != request.handle())
        {
            return None;
        }

        let outcome = match body.result() {
            SubresourceBodyFinishedResult::Ready(response_body) => {
                let response = response?;
                SubresourceNetworkOutcome::Success {
                    redirect_chain: response.redirect_chain.clone(),
                    final_url: response.final_url.clone(),
                    status: response.status,
                    status_text: response.status_text.clone(),
                    response_headers: response.response_headers().to_vec(),
                    response_body: response_body.clone(),
                }
            }
            SubresourceBodyFinishedResult::Failed(error_text)
            | SubresourceBodyFinishedResult::FailedWithPartialBody { error_text, .. } => {
                SubresourceNetworkOutcome::Failure {
                    error_text: error_text.clone(),
                }
            }
        };
        let mut request_data = request.request().clone();
        if let Some(info) =
            response.and_then(SubresourceResponseStarted::network_request_extra_info)
        {
            request_data.cookie_report = Some(info.cookie_report.clone());
        }
        Some(Self {
            outcome: Arc::new(outcome),
            inner: Arc::new(SubresourceNetworkRecordInner {
                frame_id: request.frame_id.clone(),
                document_url: request.document_url.clone(),
                request: request_data,
                request_handle: Some(request.handle()),
                websocket_socket_id: None,
                resource_type: request.resource_type,
                request_initiator_type: request.request_initiator_type,
                cookie_set_reports: response
                    .map(|response| response.cookie_set_reports.clone())
                    .unwrap_or_default(),
                from_cache: response.is_some_and(|response| response.from_cache),
                network_request_headers: response
                    .and_then(SubresourceResponseStarted::network_request_headers)
                    .map(<[_]>::to_vec),
                network_metadata: response
                    .map(|response| response.network_metadata.clone())
                    .unwrap_or_default(),
            }),
        })
    }

    pub fn success(
        frame_id: Option<String>,
        document_url: Url,
        url: Url,
        method: String,
        request_headers: moli_fetch::RequestHeaders,
        request_body: Option<moli_fetch::RequestBody>,
        resource_type: SubresourceResourceType,
        request_cookie_report: Option<StoredCookieQueryReport>,
        redirect_chain: Vec<NavigationRedirect>,
        final_url: Url,
        status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        response_body: String,
        cookie_set_reports: Vec<StoredCookieSetReport>,
    ) -> Self {
        Self::success_with_body(
            frame_id,
            document_url,
            url,
            method,
            request_headers,
            request_body,
            resource_type,
            request_cookie_report,
            redirect_chain,
            final_url,
            status,
            response_headers,
            SubresourceResponseBody::from_bytes(response_body.into_bytes()),
            cookie_set_reports,
        )
    }

    pub fn success_with_body(
        frame_id: Option<String>,
        document_url: Url,
        url: Url,
        method: String,
        request_headers: moli_fetch::RequestHeaders,
        request_body: Option<moli_fetch::RequestBody>,
        resource_type: SubresourceResourceType,
        request_cookie_report: Option<StoredCookieQueryReport>,
        redirect_chain: Vec<NavigationRedirect>,
        final_url: Url,
        status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        response_body: SubresourceResponseBody,
        cookie_set_reports: Vec<StoredCookieSetReport>,
    ) -> Self {
        Self {
            outcome: Arc::new(SubresourceNetworkOutcome::Success {
                redirect_chain,
                final_url,
                status,
                status_text: None,
                response_headers,
                response_body,
            }),
            inner: Arc::new(SubresourceNetworkRecordInner {
                frame_id,
                document_url,
                request: SubresourceRequestData::new(
                    url,
                    method,
                    request_headers,
                    request_body,
                    request_cookie_report,
                ),
                request_handle: None,
                websocket_socket_id: None,
                resource_type,
                request_initiator_type: SubresourceRequestInitiatorType::Script,
                cookie_set_reports,
                from_cache: false,
                network_request_headers: None,
                network_metadata: Default::default(),
            }),
        }
    }

    pub fn failure(
        frame_id: Option<String>,
        document_url: Url,
        url: Url,
        method: String,
        request_headers: moli_fetch::RequestHeaders,
        request_body: Option<moli_fetch::RequestBody>,
        resource_type: SubresourceResourceType,
        error_text: String,
    ) -> Self {
        Self {
            outcome: Arc::new(SubresourceNetworkOutcome::Failure { error_text }),
            inner: Arc::new(SubresourceNetworkRecordInner {
                frame_id,
                document_url,
                request: SubresourceRequestData::new(
                    url,
                    method,
                    request_headers,
                    request_body,
                    None,
                ),
                request_handle: None,
                websocket_socket_id: None,
                resource_type,
                request_initiator_type: SubresourceRequestInitiatorType::Script,
                cookie_set_reports: Vec::new(),
                from_cache: false,
                network_request_headers: None,
                network_metadata: Default::default(),
            }),
        }
    }

    pub fn with_websocket_socket_id(mut self, socket_id: u64) -> Self {
        Arc::make_mut(&mut self.inner).websocket_socket_id = Some(socket_id);
        self
    }

    pub fn with_request_handle(mut self, handle: SubresourceNetworkRequestHandle) -> Self {
        Arc::make_mut(&mut self.inner).request_handle = Some(handle);
        self
    }

    pub fn with_load_metadata(mut self, metadata: Option<moli_fetch::RequestLoadMetadata>) -> Self {
        Arc::make_mut(&mut self.inner).request.load_metadata = metadata;
        self
    }

    pub fn with_request_initiator_type(
        mut self,
        request_initiator_type: SubresourceRequestInitiatorType,
    ) -> Self {
        Arc::make_mut(&mut self.inner).request_initiator_type = request_initiator_type;
        self
    }

    /// Projects a terminal after redirects were already reported separately.
    /// The diagnostic record can keep its original complete redirect chain.
    pub fn with_redirect_chain(mut self, redirects: Vec<NavigationRedirect>) -> Self {
        if let SubresourceNetworkOutcome::Success { redirect_chain, .. } =
            Arc::make_mut(&mut self.outcome)
        {
            *redirect_chain = redirects;
        }
        self
    }

    /// Keeps a consumer's detailed diagnostic without rebuilding the terminal.
    pub fn with_error_text(mut self, error: impl Into<String>) -> Self {
        if let SubresourceNetworkOutcome::Failure { error_text } = Arc::make_mut(&mut self.outcome)
        {
            *error_text = error.into();
        }
        self
    }

    pub fn with_response_status_text(mut self, status_text: impl Into<String>) -> Self {
        if let SubresourceNetworkOutcome::Success {
            status_text: current,
            ..
        } = Arc::make_mut(&mut self.outcome)
        {
            *current = Some(status_text.into());
        }
        self
    }

    pub fn with_from_cache(mut self, from_cache: bool) -> Self {
        Arc::make_mut(&mut self.inner).from_cache = from_cache;
        self
    }

    pub fn with_network_request_headers(
        mut self,
        network_request_headers: Option<Vec<(String, String)>>,
    ) -> Self {
        Arc::make_mut(&mut self.inner).network_request_headers = network_request_headers;
        self
    }

    pub fn with_network_metadata(mut self, network_metadata: NetworkResponseMetadata) -> Self {
        Arc::make_mut(&mut self.inner).network_metadata = network_metadata;
        self
    }

    pub fn request_handle(&self) -> Option<SubresourceNetworkRequestHandle> {
        self.inner.request_handle
    }

    pub fn websocket_socket_id(&self) -> Option<u64> {
        self.inner.websocket_socket_id
    }

    pub fn request(&self) -> &SubresourceRequestData {
        &self.inner.request
    }

    pub fn url(&self) -> &Url {
        &self.inner.request.url
    }

    pub fn frame_id(&self) -> Option<&str> {
        self.inner.frame_id.as_deref()
    }

    pub fn document_url(&self) -> &Url {
        &self.inner.document_url
    }

    pub fn method(&self) -> &str {
        &self.inner.request.method
    }

    pub fn request_headers(&self) -> &moli_fetch::RequestHeaders {
        &self.inner.request.headers
    }

    pub fn request_body(&self) -> Option<&moli_fetch::RequestBody> {
        self.inner.request.body.as_ref()
    }

    pub fn request_body_bytes(&self) -> Option<&bytes::Bytes> {
        self.inner
            .request
            .body
            .as_ref()
            .map(moli_fetch::RequestBody::bytes)
    }

    pub fn load_metadata(&self) -> Option<moli_fetch::RequestLoadMetadata> {
        self.inner.request.load_metadata
    }

    pub fn resource_type(&self) -> SubresourceResourceType {
        self.inner.resource_type
    }

    pub fn request_initiator_type(&self) -> SubresourceRequestInitiatorType {
        self.inner.request_initiator_type
    }

    pub fn request_cookie_report(&self) -> Option<&StoredCookieQueryReport> {
        self.inner.request.cookie_report.as_ref()
    }

    pub fn outcome(&self) -> &SubresourceNetworkOutcome {
        &self.outcome
    }

    pub fn try_response_body_byte_eq(&self, other: &Self) -> io::Result<bool> {
        match (self.outcome(), other.outcome()) {
            (
                SubresourceNetworkOutcome::Success {
                    response_body: left,
                    ..
                },
                SubresourceNetworkOutcome::Success {
                    response_body: right,
                    ..
                },
            ) => left.try_byte_eq(right),
            _ => Ok(false),
        }
    }

    pub fn diagnostic_response_body_byte_eq(&self, other: &Self) -> bool {
        self.try_response_body_byte_eq(other).unwrap_or(false)
    }

    pub fn cookie_set_reports(&self) -> &[StoredCookieSetReport] {
        &self.inner.cookie_set_reports
    }

    pub fn from_cache(&self) -> bool {
        self.inner.from_cache
    }

    pub fn network_request_headers(&self) -> Option<&[(String, String)]> {
        self.inner.network_request_headers.as_deref()
    }

    pub fn network_metadata(&self) -> &NetworkResponseMetadata {
        &self.inner.network_metadata
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSubresourceFetchInfo {
    pub internal_id: u64,
    pub network_request_handle: Option<SubresourceNetworkRequestHandle>,
    pub frame_id: Option<String>,
    pub document_url: Url,
    pub url: Url,
    pub websocket_socket_id: Option<u64>,
    pub method: String,
    pub request_headers: moli_fetch::RequestHeaders,
    pub request_body: Option<moli_fetch::RequestBody>,
    pub load_metadata: Option<moli_fetch::RequestLoadMetadata>,
    pub resource_type: SubresourceResourceType,
    pub request_cookie_report: Option<StoredCookieQueryReport>,
}

impl PendingSubresourceFetchInfo {
    pub fn request_data(&self) -> SubresourceRequestData {
        SubresourceRequestData {
            url: self.url.clone(),
            method: self.method.clone(),
            headers: self.request_headers.clone(),
            body: self.request_body.clone(),
            load_metadata: self.load_metadata,
            cookie_report: self.request_cookie_report.clone(),
        }
    }

    pub fn load_metadata_after_redirects(
        &self,
        redirects: &[NavigationRedirect],
    ) -> Option<moli_fetch::RequestLoadMetadata> {
        redirects
            .last()
            .and_then(|redirect| redirect.dispatched_request.as_ref()?.load_metadata)
            .or(self.load_metadata)
    }

    pub fn request_snapshot(
        &self,
        initiator_type: SubresourceRequestInitiatorType,
        keepalive: bool,
    ) -> Option<SubresourceRequestSnapshot> {
        self.request_snapshot_at(initiator_type, keepalive, Instant::now())
    }

    pub fn request_snapshot_at(
        &self,
        initiator_type: SubresourceRequestInitiatorType,
        keepalive: bool,
        observed_at: Instant,
    ) -> Option<SubresourceRequestSnapshot> {
        let handle = self.network_request_handle?;
        let request = self.request_data();
        Some(SubresourceRequestSnapshot {
            observed_at,
            redirect: None,
            handle,
            frame_id: self.frame_id.clone(),
            document_url: self.document_url.clone(),
            request: Arc::new(request),
            keepalive,
            resource_type: self.resource_type,
            request_initiator_type: initiator_type,
        })
    }
}

/// The navigation identity and previous response for one child Document hop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildDocumentFetchRequest {
    pub loader_id: String,
    pub redirect: Option<NavigationRedirect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSubresourceResponseInfo {
    pub internal_id: u64,
    pub request: SubresourceRequestData,
    pub final_url: Url,
    pub resource_type: SubresourceResourceType,
    pub request_include_credentials: bool,
    pub network_request_headers: Option<Vec<(String, String)>>,
    pub response_status: u16,
    pub response_headers: Vec<(String, Vec<u8>)>,
    /// Captured body for renderer-owned continuations. Native network pauses
    /// carry their pending body capability separately; this is empty there.
    pub response_body: SubresourceResponseBody,
    pub from_cache: bool,
    pub cache_state: moli_fetch::ResponseCacheState,
    pub preload_state: moli_fetch::ResponsePreloadState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSubresourceAuthInfo {
    pub internal_id: u64,
    pub request: SubresourceRequestData,
    pub resource_type: SubresourceResourceType,
    pub request_include_credentials: bool,
    pub network_request_headers: Option<Vec<(String, String)>>,
    pub challenge: SubresourceAuthChallenge,
    pub intercept_response: bool,
    pub response_final_url: Url,
    pub response_status: u16,
    pub response_headers: Vec<(String, Vec<u8>)>,
    /// Captured compatibility body; native network pauses retain the pending
    /// transfer in their native decision port instead of waiting for EOF.
    pub response_body: SubresourceResponseBody,
    pub response_from_cache: bool,
    pub response_cache_state: moli_fetch::ResponseCacheState,
    pub response_preload_state: moli_fetch::ResponsePreloadState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubresourceAuthChallenge {
    pub source: String,
    pub scheme: String,
    pub realm: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubresourceAuthTarget {
    Server,
    Proxy,
    ProxyHeader,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubresourceAuthScheme {
    Basic,
    Digest,
    Negotiate,
    Ntlm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubresourceAuthCredentials {
    pub target: SubresourceAuthTarget,
    pub scheme: SubresourceAuthScheme,
    pub username: String,
    pub password: String,
}

pub fn extract_subresource_auth_challenge(
    headers: &[(String, Vec<u8>)],
) -> Option<SubresourceAuthChallenge> {
    let mut first_challenge = None;
    for (source, value) in headers.iter().filter_map(|(name, value)| {
        if name.eq_ignore_ascii_case("www-authenticate") {
            Some(("Server", moli_fetch::decode_header_value(value)))
        } else if name.eq_ignore_ascii_case("proxy-authenticate") {
            Some(("Proxy", moli_fetch::decode_header_value(value)))
        } else {
            None
        }
    }) {
        for candidate in parse_auth_challenge_candidates(&value) {
            let challenge = SubresourceAuthChallenge {
                source: source.to_owned(),
                scheme: candidate.scheme,
                realm: candidate.realm,
            };
            if first_challenge.is_none() {
                first_challenge = Some(challenge.clone());
            }
            if subresource_auth_scheme_from_name(&challenge.scheme).is_some() {
                return Some(challenge);
            }
        }
    }
    first_challenge
}

pub fn subresource_auth_credentials_for_challenge(
    challenge: &SubresourceAuthChallenge,
    username: &str,
    password: &str,
) -> Option<SubresourceAuthCredentials> {
    let target = if challenge.source.eq_ignore_ascii_case("proxy") {
        if challenge.scheme.is_empty() || challenge.scheme.eq_ignore_ascii_case("basic") {
            SubresourceAuthTarget::ProxyHeader
        } else {
            SubresourceAuthTarget::Proxy
        }
    } else {
        SubresourceAuthTarget::Server
    };
    let scheme = subresource_auth_scheme_from_name(&challenge.scheme)?;
    Some(SubresourceAuthCredentials {
        target,
        scheme,
        username: username.to_owned(),
        password: password.to_owned(),
    })
}

fn subresource_auth_scheme_from_name(name: &str) -> Option<SubresourceAuthScheme> {
    match name.to_ascii_lowercase().as_str() {
        "" | "basic" => Some(SubresourceAuthScheme::Basic),
        "digest" => Some(SubresourceAuthScheme::Digest),
        "negotiate" => Some(SubresourceAuthScheme::Negotiate),
        "ntlm" => Some(SubresourceAuthScheme::Ntlm),
        _ => None,
    }
}

#[derive(Debug, Clone)]
struct ParsedAuthChallenge {
    scheme: String,
    realm: String,
}

fn parse_auth_challenge_candidates(value: &str) -> Vec<ParsedAuthChallenge> {
    ChallengeParser::new(value)
        .filter_map(Result::ok)
        .map(|challenge| ParsedAuthChallenge {
            scheme: challenge.scheme.to_ascii_lowercase(),
            realm: challenge
                .params
                .iter()
                .find_map(|(name, value)| {
                    name.eq_ignore_ascii_case("realm")
                        .then(|| value.to_unescaped())
                })
                .unwrap_or_default(),
        })
        .collect()
}

impl From<SubresourceAuthCredentials> for RequestAuth {
    fn from(value: SubresourceAuthCredentials) -> Self {
        Self {
            target: match value.target {
                SubresourceAuthTarget::Server => RequestAuthTarget::Server,
                SubresourceAuthTarget::Proxy => RequestAuthTarget::Proxy,
                SubresourceAuthTarget::ProxyHeader => RequestAuthTarget::ProxyHeader,
            },
            scheme: match value.scheme {
                SubresourceAuthScheme::Basic => RequestAuthScheme::Basic,
                SubresourceAuthScheme::Digest => RequestAuthScheme::Digest,
                SubresourceAuthScheme::Negotiate => RequestAuthScheme::Negotiate,
                SubresourceAuthScheme::Ntlm => RequestAuthScheme::Ntlm,
            },
            username: value.username,
            password: value.password,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingSubresourceContinueOutcome {
    Started,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingSubresourceContinueEvent {
    Completed { internal_id: u64 },
    ResponsePaused(PendingSubresourceResponseInfo),
    AuthRequired(PendingSubresourceAuthInfo),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubresourceResourceType {
    /// A child frame's navigation request. Only CDP Fetch interception uses
    /// this type; the request itself is issued by the child navigation.
    Document,
    Script,
    Stylesheet,
    Image,
    Font,
    Audio,
    Video,
    Media,
    TextTrack,
    Fetch,
    EventSource,
    Xhr,
    Ping,
    CspReport,
    Dictionary,
    Manifest,
    WebSocket,
}

bitflags::bitflags! {
    /// Browser-level opt-ins for resource families that the lightweight
    /// default does not fetch from the network.
    ///
    /// This mask deliberately contains only optional render/media resources.
    /// Script, stylesheet, Fetch/XHR, and other behaviorally required requests
    /// are outside this policy and remain enabled.
    #[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
    pub struct OptionalResourceFetchMask: u8 {
        const NONE = 0;
        const IMAGE = 1 << 0;
        const FONT = 1 << 1;
        const AUDIO = 1 << 2;
        const VIDEO = 1 << 3;
        const MEDIA = 1 << 4;
        const TEXT_TRACK = 1 << 5;
        const ALL = Self::IMAGE.bits()
            | Self::FONT.bits()
            | Self::AUDIO.bits()
            | Self::VIDEO.bits()
            | Self::MEDIA.bits()
            | Self::TEXT_TRACK.bits();
    }
}

impl OptionalResourceFetchMask {
    pub const fn for_resource_type(resource_type: SubresourceResourceType) -> Option<Self> {
        match resource_type {
            SubresourceResourceType::Image => Some(Self::IMAGE),
            SubresourceResourceType::Font => Some(Self::FONT),
            SubresourceResourceType::Audio => Some(Self::AUDIO),
            SubresourceResourceType::Video => Some(Self::VIDEO),
            SubresourceResourceType::Media => Some(Self::MEDIA),
            SubresourceResourceType::TextTrack => Some(Self::TEXT_TRACK),
            SubresourceResourceType::Document
            | SubresourceResourceType::Script
            | SubresourceResourceType::Stylesheet
            | SubresourceResourceType::Fetch
            | SubresourceResourceType::EventSource
            | SubresourceResourceType::Xhr
            | SubresourceResourceType::Ping
            | SubresourceResourceType::CspReport
            | SubresourceResourceType::Dictionary
            | SubresourceResourceType::Manifest
            | SubresourceResourceType::WebSocket => None,
        }
    }

    pub const fn allows(self, resource_type: SubresourceResourceType) -> bool {
        match Self::for_resource_type(resource_type) {
            Some(resource) => self.contains(resource),
            None => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubresourceRequestInitiatorType {
    Other,
    Parser,
    Script,
    Css,
}

impl SubresourceRequestInitiatorType {
    pub fn as_cdp_initiator_type(self) -> &'static str {
        match self {
            Self::Parser | Self::Css => "parser",
            Self::Script => "script",
            Self::Other => "other",
        }
    }

    pub fn as_bidi_request_initiator_type(self) -> Option<&'static str> {
        match self {
            Self::Script => Some("script"),
            Self::Css => Some("css"),
            Self::Other | Self::Parser => None,
        }
    }
}

impl SubresourceResourceType {
    pub fn as_cdp_type(self) -> &'static str {
        match self {
            Self::Document => "Document",
            Self::Script => "Script",
            Self::Stylesheet => "Stylesheet",
            Self::Image => "Image",
            Self::Font => "Font",
            Self::Audio | Self::Video => "Media",
            Self::Media => "Media",
            Self::TextTrack => "TextTrack",
            Self::Fetch => "Fetch",
            Self::EventSource => "EventSource",
            Self::Xhr => "XHR",
            Self::Ping => "Ping",
            Self::CspReport => "CSPViolationReport",
            Self::Dictionary => "Other",
            Self::Manifest => "Manifest",
            Self::WebSocket => "WebSocket",
        }
    }

    /// Returns the resource type exposed by the CDP Fetch interception domain.
    ///
    /// Chromium's loader interception receives Fetch, EventSource, and XHR as
    /// Blink's shared `kXhr` resource type, and text tracks as `kMedia`. The
    /// Network domain still reports their higher-level types through `as_cdp_type`.
    pub fn as_cdp_fetch_interception_type(self) -> &'static str {
        match self {
            Self::Fetch | Self::EventSource | Self::Xhr => "XHR",
            Self::TextTrack => "Media",
            _ => self.as_cdp_type(),
        }
    }

    pub fn has_same_cdp_fetch_interception_type(self, other: Self) -> bool {
        self.as_cdp_fetch_interception_type() == other.as_cdp_fetch_interception_type()
    }
}

bitflags::bitflags! {
    /// The set of CDP Fetch interception classes that the renderer routes
    /// through the protocol.
    ///
    /// Interception classes mirror the distinct tokens of
    /// [`SubresourceResourceType::as_cdp_fetch_interception_type`]: Chromium's
    /// loader collapses Blink's Fetch, EventSource, and XHR into the shared
    /// "XHR" class and text tracks into "Media", so several resource types
    /// share one class bit. Fetch.enable patterns with heterogeneous resource
    /// types used to collapse the renderer channel to "intercept every
    /// class"; a class set keeps them scoped to exactly the classes the
    /// patterns name. An empty set routes nothing through the protocol, while
    /// [`Self::ALL`] routes every class and preserves type-less pattern,
    /// auth, and response-stage admission.
    #[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
    pub struct SubresourceInterceptionClasses: u16 {
        const NONE = 0;
        const DOCUMENT = 1 << 0;
        const SCRIPT = 1 << 1;
        const STYLESHEET = 1 << 2;
        const IMAGE = 1 << 3;
        const FONT = 1 << 4;
        const MEDIA = 1 << 5;
        const FETCH_LIKE = 1 << 6;
        const PING = 1 << 7;
        const CSP_VIOLATION_REPORT = 1 << 8;
        const MANIFEST = 1 << 9;
        const WEBSOCKET = 1 << 10;
        const OTHER = 1 << 11;
        const ALL = Self::DOCUMENT.bits()
            | Self::SCRIPT.bits()
            | Self::STYLESHEET.bits()
            | Self::IMAGE.bits()
            | Self::FONT.bits()
            | Self::MEDIA.bits()
            | Self::FETCH_LIKE.bits()
            | Self::PING.bits()
            | Self::CSP_VIOLATION_REPORT.bits()
            | Self::MANIFEST.bits()
            | Self::WEBSOCKET.bits()
            | Self::OTHER.bits();
    }
}

impl SubresourceInterceptionClasses {
    /// The set holding only `resource_type`'s CDP Fetch interception class.
    pub const fn for_resource_type(resource_type: SubresourceResourceType) -> Self {
        match resource_type {
            SubresourceResourceType::Document => Self::DOCUMENT,
            SubresourceResourceType::Script => Self::SCRIPT,
            SubresourceResourceType::Stylesheet => Self::STYLESHEET,
            SubresourceResourceType::Image => Self::IMAGE,
            SubresourceResourceType::Font => Self::FONT,
            SubresourceResourceType::Audio
            | SubresourceResourceType::Video
            | SubresourceResourceType::Media
            | SubresourceResourceType::TextTrack => Self::MEDIA,
            SubresourceResourceType::Fetch
            | SubresourceResourceType::EventSource
            | SubresourceResourceType::Xhr => Self::FETCH_LIKE,
            SubresourceResourceType::Ping => Self::PING,
            SubresourceResourceType::CspReport => Self::CSP_VIOLATION_REPORT,
            SubresourceResourceType::Dictionary => Self::OTHER,
            SubresourceResourceType::Manifest => Self::MANIFEST,
            SubresourceResourceType::WebSocket => Self::WEBSOCKET,
        }
    }

    /// Whether the set admits `resource_type`'s interception class.
    pub const fn intercepts(self, resource_type: SubresourceResourceType) -> bool {
        self.intersects(Self::for_resource_type(resource_type))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubresourceNetworkOutcome {
    Success {
        redirect_chain: Vec<NavigationRedirect>,
        final_url: Url,
        status: u16,
        status_text: Option<String>,
        response_headers: Vec<(String, Vec<u8>)>,
        response_body: SubresourceResponseBody,
    },
    Failure {
        error_text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSocketNetworkEvent {
    socket_id: u64,
    document_url: Url,
    url: Url,
    direction: WebSocketFrameDirection,
    opcode: WebSocketFrameOpcode,
    payload_length: usize,
}

impl WebSocketNetworkEvent {
    pub fn new(
        socket_id: u64,
        document_url: Url,
        url: Url,
        direction: WebSocketFrameDirection,
        opcode: WebSocketFrameOpcode,
        payload_length: usize,
    ) -> Self {
        Self {
            socket_id,
            document_url,
            url,
            direction,
            opcode,
            payload_length,
        }
    }

    pub fn socket_id(&self) -> u64 {
        self.socket_id
    }

    pub fn document_url(&self) -> &Url {
        &self.document_url
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn direction(&self) -> WebSocketFrameDirection {
        self.direction
    }

    pub fn opcode(&self) -> WebSocketFrameOpcode {
        self.opcode
    }

    pub fn payload_length(&self) -> usize {
        self.payload_length
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSocketLifecycleEvent {
    socket_id: u64,
    document_url: Url,
    url: Url,
    kind: WebSocketLifecycleKind,
    error_text: Option<String>,
    close_code: Option<u16>,
    close_reason: Option<String>,
    was_clean: Option<bool>,
}

impl WebSocketLifecycleEvent {
    pub fn open(socket_id: u64, document_url: Url, url: Url) -> Self {
        Self {
            socket_id,
            document_url,
            url,
            kind: WebSocketLifecycleKind::Open,
            error_text: None,
            close_code: None,
            close_reason: None,
            was_clean: None,
        }
    }

    pub fn error(socket_id: u64, document_url: Url, url: Url, error_text: String) -> Self {
        Self {
            socket_id,
            document_url,
            url,
            kind: WebSocketLifecycleKind::Error,
            error_text: Some(error_text),
            close_code: None,
            close_reason: None,
            was_clean: None,
        }
    }

    pub fn closing(socket_id: u64, document_url: Url, url: Url) -> Self {
        Self {
            socket_id,
            document_url,
            url,
            kind: WebSocketLifecycleKind::Closing,
            error_text: None,
            close_code: None,
            close_reason: None,
            was_clean: None,
        }
    }

    pub fn close(
        socket_id: u64,
        document_url: Url,
        url: Url,
        code: u16,
        reason: String,
        was_clean: bool,
    ) -> Self {
        Self {
            socket_id,
            document_url,
            url,
            kind: WebSocketLifecycleKind::Close,
            error_text: None,
            close_code: Some(code),
            close_reason: Some(reason),
            was_clean: Some(was_clean),
        }
    }

    pub fn socket_id(&self) -> u64 {
        self.socket_id
    }

    pub fn document_url(&self) -> &Url {
        &self.document_url
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn kind(&self) -> WebSocketLifecycleKind {
        self.kind
    }

    pub fn error_text(&self) -> Option<&str> {
        self.error_text.as_deref()
    }

    pub fn close_code(&self) -> Option<u16> {
        self.close_code
    }

    pub fn close_reason(&self) -> Option<&str> {
        self.close_reason.as_deref()
    }

    pub fn was_clean(&self) -> Option<bool> {
        self.was_clean
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebSocketLifecycleKind {
    Open,
    Error,
    Closing,
    Close,
}

impl WebSocketLifecycleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Error => "error",
            Self::Closing => "closing",
            Self::Close => "close",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebSocketFrameDirection {
    Sent,
    Received,
}

impl WebSocketFrameDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Received => "received",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebSocketFrameOpcode {
    Text,
    Binary,
}

impl WebSocketFrameOpcode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Binary => "binary",
        }
    }
}

/// Identifies the renderer realm that invoked one Runtime binding.
///
/// The realm generation is the renderer's opaque runtime-observable context
/// token, not a protocol execution-context id. It is only exact together with
/// the installed Page generation carried by the protocol prepared batch.
/// Keeping it on the call prevents a delayed consumer from reinterpreting the
/// call through whichever realm currently reuses the public context id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RuntimeBindingCallSourceIdentity {
    local_window_id: u64,
    realm_generation: u64,
}

impl RuntimeBindingCallSourceIdentity {
    pub const fn new(local_window_id: u64, realm_generation: u64) -> Self {
        Self {
            local_window_id,
            realm_generation,
        }
    }

    pub const fn local_window_id(self) -> u64 {
        self.local_window_id
    }

    pub const fn realm_generation(self) -> u64 {
        self.realm_generation
    }
}

/// One Runtime binding invocation frozen at the renderer callback boundary.
///
/// `execution_context_id` is the public compatibility id emitted to CDP.
/// `source` is the opaque renderer identity that proves which realm produced
/// it; consumers must not recompute either value from current Page state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRuntimeBindingCall {
    pub source: RuntimeBindingCallSourceIdentity,
    pub name: String,
    pub payload: String,
    pub execution_context_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeBindingRegistration {
    /// Renderer DevTools session that owns this binding when it is part of an
    /// aggregate Page snapshot. Session-local Inspector configuration leaves
    /// this as `None` because the containing session is already authoritative.
    pub devtools_session: Option<DevToolsSessionKey>,
    pub name: String,
    pub execution_context_name: Option<String>,
}

impl RuntimeBindingRegistration {
    pub fn with_devtools_session(&self, devtools_session: DevToolsSessionKey) -> Self {
        let mut binding = self.clone();
        binding.devtools_session = Some(devtools_session);
        binding
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RuntimeContextRestoreEvent {
    Created(RuntimeExecutionContextRestoreEvent),
    Destroyed(RuntimeExecutionContextRestoreEvent),
    Cleared(RuntimeExecutionContextsClearedRestoreEvent),
}

impl RuntimeContextRestoreEvent {
    pub fn from_v8_inspector_message(message: Value) -> Option<Self> {
        match message["method"].as_str()? {
            "Runtime.executionContextCreated" => Some(Self::Created(
                RuntimeExecutionContextRestoreEvent::created_from_v8_inspector_params(
                    message["params"].clone(),
                ),
            )),
            "Runtime.executionContextDestroyed" => Some(Self::Destroyed(
                RuntimeExecutionContextRestoreEvent::destroyed_from_v8_inspector_params(
                    message["params"].clone(),
                ),
            )),
            "Runtime.executionContextsCleared" => Some(Self::Cleared(
                RuntimeExecutionContextsClearedRestoreEvent {},
            )),
            _ => None,
        }
    }

    pub fn execution_context_created_id(&self) -> Option<i64> {
        match self {
            Self::Created(event) => event.context_id,
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeExecutionContextRestoreEvent {
    pub context_id: Option<i64>,
    pub realm_id: Option<String>,
    pub frame_id: Option<String>,
    pub origin: Option<String>,
    pub name: Option<String>,
    pub is_default: Option<bool>,
    pub context_type: Option<String>,
    pub grant_universal_access: Option<bool>,
}

impl RuntimeExecutionContextRestoreEvent {
    fn created_from_v8_inspector_params(params: Value) -> Self {
        let context = &params["context"];
        let aux_data = &context["auxData"];
        Self {
            context_id: context["id"].as_i64(),
            realm_id: context["uniqueId"].as_str().map(str::to_owned),
            frame_id: aux_data["frameId"].as_str().map(str::to_owned),
            origin: context["origin"].as_str().map(str::to_owned),
            name: context["name"].as_str().map(str::to_owned),
            is_default: aux_data["isDefault"].as_bool(),
            context_type: aux_data["type"].as_str().map(str::to_owned),
            grant_universal_access: aux_data["grantUniversalAccess"].as_bool(),
        }
    }

    fn destroyed_from_v8_inspector_params(params: Value) -> Self {
        Self {
            context_id: params["executionContextId"].as_i64(),
            realm_id: params["executionContextUniqueId"]
                .as_str()
                .map(str::to_owned),
            frame_id: None,
            origin: None,
            name: None,
            is_default: None,
            context_type: None,
            grant_universal_access: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeExecutionContextsClearedRestoreEvent {}

#[derive(Debug, Clone, PartialEq)]
pub struct PermissionOverrideRegistration {
    pub permission: Value,
    pub setting: String,
    pub origin: Option<String>,
    pub embedded_origin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeIsolatedWorldDefinition {
    pub name: String,
    pub grant_universal_access: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmulatedMediaOverrides {
    pub media: Option<String>,
    pub color_scheme: Option<String>,
    pub reduced_motion: Option<String>,
    pub reduced_transparency: Option<String>,
    pub forced_colors: Option<String>,
    pub inverted_colors: Option<String>,
    pub contrast: Option<String>,
    pub vision_deficiency: VisionDeficiency,
    /// Emulated OS text scale, snapped to a platform scale bucket in percent.
    pub os_text_scale_percent: Option<u16>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VisionDeficiency {
    #[default]
    None,
    BlurredVision,
    ReducedContrast,
    Achromatopsia,
    Deuteranopia,
    Protanopia,
    Tritanopia,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmulatedIdleOverride {
    pub is_user_active: bool,
    pub is_screen_unlocked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportSurface {
    /// Main frame dimensions exposed by Window geometry.
    pub inner_width: u32,
    pub inner_height: u32,
    pub outer_width: u32,
    pub outer_height: u32,
    pub device_pixel_ratio: f64,
    pub screen_width: u32,
    pub screen_height: u32,
    pub screen_avail_width: u32,
    pub screen_avail_height: u32,
    pub window_x: i32,
    pub window_y: i32,
    pub screen_orientation: ScreenOrientation,
    /// Presentation of the native widget, independent of the CSS layout size.
    pub emulated_view: Option<EmulatedView>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmulatedView {
    /// Visible widget dimensions after applying the viewport override.
    pub width: u32,
    pub height: u32,
    /// Emulated device dimensions before resolving the mobile page viewport.
    pub device_size: (u32, u32),
    /// CSS layout dimensions resolved for the current mobile document.
    pub css_layout_size: Option<(u32, u32)>,
    pub scale: f64,
    /// The compositor keeps its native DPR even when CSS reports an override.
    pub native_device_pixel_ratio: f64,
    pub viewport: Option<EmulatedViewport>,
    pub mobile_viewport: Option<MobileViewport>,
}

/// Visual viewport dimensions in CSS pixels after applying the mobile page scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MobileViewport {
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

/// Page-coordinate origin and scale of a forced compositor viewport. Its
/// requested extent is already accounted for in the native widget dimensions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmulatedViewport {
    pub x: f64,
    pub y: f64,
    pub scale: f64,
}

impl ViewportSurface {
    pub fn css_layout_size(self) -> (u32, u32) {
        self.emulated_view
            .and_then(|view| view.css_layout_size)
            .unwrap_or((self.inner_width, self.inner_height))
    }

    pub fn mobile_viewport(self) -> Option<MobileViewport> {
        self.emulated_view.and_then(|view| view.mobile_viewport)
    }

    pub fn visual_viewport_geometry(self) -> MobileViewport {
        self.mobile_viewport().unwrap_or(MobileViewport {
            width: f64::from(self.inner_width),
            height: f64::from(self.inner_height),
            scale: 1.0,
        })
    }

    pub fn visible_size(self) -> (u32, u32) {
        self.emulated_view
            .map_or((self.inner_width, self.inner_height), |view| {
                (view.width, view.height)
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenOrientation {
    pub kind: &'static str,
    pub angle: u16,
}

impl Default for ScreenOrientation {
    fn default() -> Self {
        let profile = moli_browser_profile::DEFAULT_WINDOW_SURFACE_PROFILE;
        Self {
            kind: profile.orientation_type,
            angle: profile.orientation_angle as u16,
        }
    }
}

impl Default for ViewportSurface {
    fn default() -> Self {
        let profile = moli_browser_profile::DEFAULT_WINDOW_SURFACE_PROFILE;
        Self {
            inner_width: profile.inner_width as u32,
            inner_height: profile.inner_height as u32,
            outer_width: profile.inner_width as u32,
            outer_height: profile.inner_height as u32,
            device_pixel_ratio: profile.device_pixel_ratio,
            screen_width: profile.screen_width as u32,
            screen_height: profile.screen_height as u32,
            screen_avail_width: profile.screen_avail_width as u32,
            screen_avail_height: profile.screen_avail_height as u32,
            window_x: 0,
            window_y: 0,
            screen_orientation: Default::default(),
            emulated_view: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ChildFrameTreeSnapshot {
    pub frame_id: String,
    #[serde(default)]
    pub loader_id: String,
    pub name: Option<String>,
    #[serde(default)]
    pub owner_element_id: Option<String>,
    pub url: String,
    #[serde(default = "default_frame_content_type")]
    pub content_type: String,
    #[serde(default)]
    pub storage_key: String,
    #[serde(default)]
    pub security_origin_inherited: bool,
    #[serde(default)]
    pub security_origin_opaque: bool,
    #[serde(default)]
    pub child_frames: Vec<ChildFrameTreeSnapshot>,
}

fn default_frame_content_type() -> String {
    "text/html".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ChildFrameAttachmentSnapshot {
    pub frame_id: String,
    #[serde(default)]
    pub parent_frame_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ChildFrameDocumentOpenedSnapshot {
    pub frame_id: String,
    #[serde(default)]
    pub parent_frame_id: Option<String>,
    #[serde(default)]
    pub loader_id: Option<String>,
    pub name: Option<String>,
    pub url: String,
    #[serde(default)]
    pub security_origin_inherited: bool,
    #[serde(default)]
    pub security_origin_opaque: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ChildFrameDetachmentSnapshot {
    pub frame_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub enum ChildFrameTreeEventSnapshot {
    Attached(ChildFrameAttachmentSnapshot),
    Detached(ChildFrameDetachmentSnapshot),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ChildFrameNavigationSnapshot {
    pub frame_id: String,
    #[serde(default)]
    pub parent_frame_id: Option<String>,
    #[serde(default)]
    pub loader_id: Option<String>,
    pub name: Option<String>,
    pub url: String,
    #[serde(default)]
    pub document_open_replacement: bool,
    #[serde(default)]
    pub security_origin_inherited: bool,
    #[serde(default)]
    pub security_origin_opaque: bool,
}

/// A buffered navigation has one snapshot. For a streaming navigation, the
/// commit carries the headers and a later activity carries the terminal result
/// under the same loader id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ChildFrameDocumentNetworkPhase {
    #[default]
    Complete,
    ResponseStarted,
    BodyFinished,
    BodyFailed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ChildFrameDocumentNetworkSnapshot {
    #[serde(skip)]
    pub phase: ChildFrameDocumentNetworkPhase,
    pub request_url: String,
    pub request_method: String,
    #[serde(default)]
    pub request_headers: Vec<(String, String)>,
    pub final_url: String,
    pub status: u16,
    #[serde(default)]
    pub response_headers: Vec<(String, Vec<u8>)>,
    #[serde(default)]
    pub encoded_data_length: usize,
    /// Exact in-process response body source for protocol consumers.
    ///
    /// Renderer/protocol transport shares this carrier without copying the
    /// complete payload. Serialized snapshots retain their historical wire
    /// shape and therefore deserialize without a body source.
    #[serde(skip)]
    pub response_body: Option<SubresourceResponseBody>,
    #[serde(default)]
    pub from_cache: bool,
    #[serde(default)]
    pub cache_state: moli_fetch::ResponseCacheState,
    #[serde(skip)]
    pub request_body: Option<moli_fetch::RequestBody>,
    #[serde(skip)]
    pub request_load_metadata: Option<moli_fetch::RequestLoadMetadata>,
    #[serde(skip)]
    pub redirect_chain: Vec<NavigationRedirect>,
    #[serde(skip)]
    pub network_response_extra_info: Option<Box<NetworkResponseExtraInfo>>,
    #[serde(skip)]
    pub network_metadata: NetworkResponseMetadata,
    #[serde(skip)]
    pub preload_state: moli_fetch::ResponsePreloadState,
    /// Body metadata visible to the initiating document, before redirect
    /// provenance is discarded. Protocol headers and bytes remain unfiltered.
    #[serde(skip)]
    pub resource_timing_body_visible: bool,
    /// In-process timing provenance, excluded from the protocol wire shape.
    #[serde(skip)]
    pub resource_timing_response: Option<Box<moli_fetch::FetchResponseTiming>>,
    #[serde(skip)]
    pub resource_timing_allowed: bool,
    #[serde(skip)]
    pub resource_timing_redirected: bool,
    #[serde(skip)]
    pub resource_timing_protocol: Option<NegotiatedHttpVersion>,
}

/// Network activity independent of a navigation commit, including a streamed
/// body's terminal result and requests whose navigation was superseded.
///
/// Keeping this separate from `ChildFrameNavigationSnapshot` prevents a stale
/// response from synthesizing a navigation commit or lifecycle terminal.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ChildFrameDocumentNetworkActivitySnapshot {
    pub frame_id: String,
    #[serde(default)]
    pub parent_frame_id: Option<String>,
    pub loader_id: String,
    pub snapshot: ChildFrameDocumentNetworkSnapshot,
}

#[derive(Debug, Clone)]
pub struct ScriptRun {
    node_id: NodeId,
    kind: ScriptKind,
    mode: ScriptMode,
    source_kind: ScriptSourceKind,
    url: Url,
    outcome: ScriptRunOutcome,
}

impl ScriptRun {
    pub fn executed(
        node_id: NodeId,
        kind: ScriptKind,
        mode: ScriptMode,
        source_kind: ScriptSourceKind,
        url: Url,
    ) -> Self {
        Self {
            node_id,
            kind,
            mode,
            source_kind,
            url,
            outcome: ScriptRunOutcome::Executed,
        }
    }

    pub fn skipped(
        node_id: NodeId,
        kind: ScriptKind,
        mode: ScriptMode,
        source_kind: ScriptSourceKind,
        url: Url,
        reason: ScriptSkipReason,
    ) -> Self {
        Self {
            node_id,
            kind,
            mode,
            source_kind,
            url,
            outcome: ScriptRunOutcome::Skipped(reason),
        }
    }

    pub fn failed(
        node_id: NodeId,
        kind: ScriptKind,
        mode: ScriptMode,
        source_kind: ScriptSourceKind,
        url: Url,
        message: String,
    ) -> Self {
        Self {
            node_id,
            kind,
            mode,
            source_kind,
            url,
            outcome: ScriptRunOutcome::Failed(message),
        }
    }

    pub fn node_id(&self) -> NodeId {
        self.node_id
    }

    pub fn kind(&self) -> ScriptKind {
        self.kind
    }

    pub fn mode(&self) -> ScriptMode {
        self.mode
    }

    pub fn source_kind(&self) -> ScriptSourceKind {
        self.source_kind
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn outcome(&self) -> &ScriptRunOutcome {
        &self.outcome
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum JsValueSnapshot {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Unsupported(String),
}

impl JsValueSnapshot {
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Self::Number(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) | Self::Unsupported(value) => Some(value),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ScriptRunOutcome {
    Executed,
    Skipped(ScriptSkipReason),
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptKind {
    Classic,
    Module,
    ImportMap,
    DataBlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptMode {
    Normal,
    Defer,
    ModuleDefer,
    InOrder,
    ImportMapInOrder,
    ModuleInOrder,
    Async,
}

impl ScriptMode {
    pub fn is_defer_like(self) -> bool {
        matches!(self, Self::Defer | Self::ModuleDefer)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptSourceKind {
    Inline,
    External,
}

impl ScriptSourceKind {
    pub fn from_script_src(src: &Option<String>) -> Self {
        if src.is_some() {
            Self::External
        } else {
            Self::Inline
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptSkipReason {
    NotInMainDocument,
    AlreadyStarted,
    ScriptExecutionDisabled,
    EmptyInlineScript,
    NoModule,
    ModuleNotSupported,
    ImportMapNotSupported,
    UnsupportedType(String),
}

pub use inspector_identity::allocate_nonzero_u64;

pub use renderer_transport_memory::transport_headers_charge_bytes;

#[cfg(test)]
mod tests {
    use super::*;

    fn test_url(path: &str) -> Url {
        Url::parse(&format!("https://example.test{path}")).expect("test URL should parse")
    }

    fn pooled_body_writer(memory_limit: usize, pool: &DiskPool) -> SubresourceResponseBodyWriter {
        SubresourceResponseBodyWriter::with_memory_limit_and_disk_pool(
            memory_limit,
            Some(pool.clone()),
        )
    }

    #[test]
    fn response_body_prefix_reads_survive_spilling_and_later_appends() {
        let pool = DiskPool::new(None).unwrap();
        let mut body = pooled_body_writer(4, &pool);
        body.append(b"abc");
        assert_eq!(body.read_chunk(1, 100).unwrap(), b"bc");
        body.append(b"defghi");
        assert_eq!(body.len(), 9);
        assert_eq!(body.read_chunk(2, 6).unwrap(), b"cdefgh");
        body.append(b"jkl");
        assert_eq!(body.read_chunk(7, 20).unwrap(), b"hijkl");
        assert!(body.read_chunk(20, 1).unwrap().is_empty());
        let finished = body.finish();
        assert_eq!(finished.materialize_bytes().unwrap(), b"abcdefghijkl");
    }

    #[test]
    fn navigation_status_message_survives_conversion_and_header_overrides() {
        for status_text in [None, Some("Original message"), Some("")] {
            let mut response = NavigationResponse::from_text_body(
                test_url("/response"),
                200,
                Vec::new(),
                "body".to_owned(),
            );
            response.status_text = status_text.map(str::to_owned);
            let headers = vec![("x-overridden".to_owned(), b"true".to_vec())];
            let overridden =
                NavigationResponse::with_status_headers_from(&response, 200, headers.clone());
            assert_eq!(overridden.headers, headers);
            assert_eq!(overridden.status_text, response.status_text);
            assert_eq!(
                overridden.clone().into_parts().0.status_text,
                response.status_text
            );
            let text = Response::from(overridden);
            assert_eq!(text.head().status_text, response.status_text);
            let round_trip = NavigationResponse::from(text);
            assert_eq!(round_trip.into_body().0.status_text, response.status_text);

            let changed = NavigationResponse::with_status_headers_from(&response, 201, Vec::new());
            assert_eq!(changed.head().status_text(), "Created");
            assert_eq!(changed.body_text(), "body");
        }
    }

    #[test]
    fn navigation_response_byte_parts_transfer_exact_storage() {
        let template =
            NavigationResponse::from_text_body(test_url("/module"), 200, Vec::new(), String::new());
        for bytes in [b"module source".to_vec(), vec![b'a', 0xff, b'b']] {
            let expected = bytes.clone();
            let storage = bytes.as_ptr();
            let response = NavigationResponse::from_head_and_materialized_body(
                template.head(),
                ResponseBody::lossy_text_from_bytes(bytes),
            );

            let (head, bytes) = response.into_byte_parts();

            assert_eq!(head.final_url, template.final_url);
            assert_eq!(bytes, expected);
            assert_eq!(bytes.as_ptr(), storage, "exact bytes must be transferred");
        }
    }

    #[test]
    fn script_execution_report_exposes_globals_snapshot_freshness() {
        let mut report = ScriptExecutionReport::default();
        assert_eq!(
            report.globals_snapshot_state(),
            ScriptGlobalsSnapshotState::Uncaptured
        );
        assert_eq!(report.fresh_globals(), None);
        assert!(!report.mark_globals_snapshot_dirty());

        let mut globals = BTreeMap::new();
        globals.insert("answer".to_owned(), JsValueSnapshot::Number(42.0));
        assert!(report.replace_globals_snapshot(globals));
        assert_eq!(
            report
                .fresh_globals()
                .and_then(|values| values.get("answer")),
            Some(&JsValueSnapshot::Number(42.0))
        );

        let cloned = report.clone();
        assert!(Arc::ptr_eq(&report.globals, &cloned.globals));

        assert!(report.mark_globals_snapshot_dirty());
        assert!(!report.mark_globals_snapshot_dirty());
        assert_eq!(
            report.globals_snapshot_state(),
            ScriptGlobalsSnapshotState::Dirty
        );
        assert!(report.fresh_globals().is_none());
        assert_eq!(
            report.global("answer"),
            Some(&JsValueSnapshot::Number(42.0)),
            "the compatibility accessor must retain the last complete snapshot"
        );

        assert!(report.replace_globals_snapshot(BTreeMap::new()));
        assert!(report.globals_are_fresh());
        assert!(report.globals().is_empty());
    }

    #[test]
    fn subresource_network_record_clones_share_until_modified() {
        let record = SubresourceNetworkRecord::failure(
            Some("FRAME".to_owned()),
            test_url("/"),
            test_url("/asset.js"),
            "GET".to_owned(),
            vec![("accept".to_owned(), "*/*".to_owned())].into(),
            None,
            SubresourceResourceType::Script,
            "network failed".to_owned(),
        );
        let cloned = record.clone();

        assert!(Arc::ptr_eq(&record.inner, &cloned.inner));

        let updated = cloned.clone().with_error_text("cancelled");
        assert!(Arc::ptr_eq(&record.inner, &updated.inner));
        assert_ne!(record, updated);
        assert_eq!(record, cloned);

        let modified = cloned.with_from_cache(true);
        assert!(!Arc::ptr_eq(&record.inner, &modified.inner));
        assert!(Arc::ptr_eq(&record.outcome, &modified.outcome));
        assert!(!record.from_cache());
        assert!(modified.from_cache());
    }

    #[test]
    fn scroll_into_view_rect_only_accepts_finite_protocol_numbers() {
        assert_eq!(
            DomScrollIntoViewRect::try_new(1.0, 2.0, -3.0, 4.0),
            Some(DomScrollIntoViewRect {
                x: 1.0,
                y: 2.0,
                width: -3.0,
                height: 4.0,
            })
        );

        for components in [
            [f64::NAN, 0.0, 0.0, 0.0],
            [0.0, f64::INFINITY, 0.0, 0.0],
            [0.0, 0.0, f64::NEG_INFINITY, 0.0],
            [0.0, 0.0, 0.0, f64::NAN],
        ] {
            assert!(
                DomScrollIntoViewRect::try_new(
                    components[0],
                    components[1],
                    components[2],
                    components[3],
                )
                .is_none()
            );
        }
    }

    #[test]
    fn optional_resource_fetch_mask_assigns_one_stable_bit_per_resource_family() {
        let resources = [
            (
                OptionalResourceFetchMask::IMAGE,
                1 << 0,
                SubresourceResourceType::Image,
            ),
            (
                OptionalResourceFetchMask::FONT,
                1 << 1,
                SubresourceResourceType::Font,
            ),
            (
                OptionalResourceFetchMask::AUDIO,
                1 << 2,
                SubresourceResourceType::Audio,
            ),
            (
                OptionalResourceFetchMask::VIDEO,
                1 << 3,
                SubresourceResourceType::Video,
            ),
            (
                OptionalResourceFetchMask::MEDIA,
                1 << 4,
                SubresourceResourceType::Media,
            ),
            (
                OptionalResourceFetchMask::TEXT_TRACK,
                1 << 5,
                SubresourceResourceType::TextTrack,
            ),
        ];

        assert_eq!(
            OptionalResourceFetchMask::default(),
            OptionalResourceFetchMask::NONE
        );
        assert!(OptionalResourceFetchMask::NONE.is_empty());
        assert_eq!(OptionalResourceFetchMask::ALL.bits(), 0b00_111111);

        for (index, (mask, expected_bit, resource_type)) in resources.iter().enumerate() {
            assert_eq!(mask.bits(), *expected_bit);
            assert_eq!(
                OptionalResourceFetchMask::for_resource_type(*resource_type),
                Some(*mask)
            );
            for (other_index, (other, _, _)) in resources.iter().enumerate() {
                assert_eq!(
                    mask.contains(*other),
                    index == other_index,
                    "{resource_type:?} unexpectedly shared a bit"
                );
            }
        }
    }

    #[test]
    fn cdp_fetch_interception_groups_fetch_event_source_and_xhr() {
        let fetch_like = [
            SubresourceResourceType::Fetch,
            SubresourceResourceType::EventSource,
            SubresourceResourceType::Xhr,
        ];

        for resource_type in fetch_like {
            assert_eq!(resource_type.as_cdp_fetch_interception_type(), "XHR");
            for other in fetch_like {
                assert!(resource_type.has_same_cdp_fetch_interception_type(other));
            }
            assert!(
                !resource_type
                    .has_same_cdp_fetch_interception_type(SubresourceResourceType::Script)
            );
        }

        assert_eq!(SubresourceResourceType::Fetch.as_cdp_type(), "Fetch");
        assert_eq!(
            SubresourceResourceType::EventSource.as_cdp_type(),
            "EventSource"
        );
        assert_eq!(SubresourceResourceType::Xhr.as_cdp_type(), "XHR");
    }

    #[test]
    fn cdp_fetch_interception_groups_audio_video_and_text_tracks() {
        let media = [
            SubresourceResourceType::Audio,
            SubresourceResourceType::Video,
            SubresourceResourceType::Media,
            SubresourceResourceType::TextTrack,
        ];
        for resource_type in media {
            assert_eq!(resource_type.as_cdp_fetch_interception_type(), "Media");
            for other in media {
                assert!(resource_type.has_same_cdp_fetch_interception_type(other));
            }
            assert!(
                !resource_type.has_same_cdp_fetch_interception_type(SubresourceResourceType::Font)
            );
        }
        assert_eq!(
            SubresourceResourceType::TextTrack.as_cdp_type(),
            "TextTrack"
        );
    }

    #[test]
    fn interception_classes_share_bits_with_cdp_fetch_interception_groups() {
        let grouped: &[(&[SubresourceResourceType], SubresourceInterceptionClasses)] = &[
            (
                &[SubresourceResourceType::Document],
                SubresourceInterceptionClasses::DOCUMENT,
            ),
            (
                &[SubresourceResourceType::Script],
                SubresourceInterceptionClasses::SCRIPT,
            ),
            (
                &[SubresourceResourceType::Stylesheet],
                SubresourceInterceptionClasses::STYLESHEET,
            ),
            (
                &[SubresourceResourceType::Image],
                SubresourceInterceptionClasses::IMAGE,
            ),
            (
                &[SubresourceResourceType::Font],
                SubresourceInterceptionClasses::FONT,
            ),
            (
                &[
                    SubresourceResourceType::Audio,
                    SubresourceResourceType::Video,
                    SubresourceResourceType::Media,
                    SubresourceResourceType::TextTrack,
                ],
                SubresourceInterceptionClasses::MEDIA,
            ),
            (
                &[
                    SubresourceResourceType::Fetch,
                    SubresourceResourceType::EventSource,
                    SubresourceResourceType::Xhr,
                ],
                SubresourceInterceptionClasses::FETCH_LIKE,
            ),
            (
                &[SubresourceResourceType::Ping],
                SubresourceInterceptionClasses::PING,
            ),
            (
                &[SubresourceResourceType::CspReport],
                SubresourceInterceptionClasses::CSP_VIOLATION_REPORT,
            ),
            (
                &[SubresourceResourceType::Dictionary],
                SubresourceInterceptionClasses::OTHER,
            ),
            (
                &[SubresourceResourceType::Manifest],
                SubresourceInterceptionClasses::MANIFEST,
            ),
            (
                &[SubresourceResourceType::WebSocket],
                SubresourceInterceptionClasses::WEBSOCKET,
            ),
        ];

        let all: Vec<SubresourceResourceType> = grouped
            .iter()
            .flat_map(|(types, _)| types.iter().copied())
            .collect();
        assert_eq!(all.len(), 17);
        for (types, class) in grouped {
            for resource_type in *types {
                assert_eq!(
                    SubresourceInterceptionClasses::for_resource_type(*resource_type),
                    *class
                );
                assert!(class.intercepts(*resource_type));
                assert!(SubresourceInterceptionClasses::ALL.intercepts(*resource_type));
                let others = SubresourceInterceptionClasses::ALL.difference(*class);
                assert!(!others.intercepts(*resource_type));
            }
        }
        let union = grouped
            .iter()
            .fold(SubresourceInterceptionClasses::NONE, |set, (_, class)| {
                set.union(*class)
            });
        assert_eq!(union, SubresourceInterceptionClasses::ALL);
        assert!(
            !SubresourceInterceptionClasses::NONE.intersects(SubresourceInterceptionClasses::ALL)
        );
    }

    #[test]
    fn optional_resource_fetch_mask_round_trips_valid_bits_and_rejects_unknown_bits() {
        for bits in 0..=OptionalResourceFetchMask::ALL.bits() {
            assert_eq!(
                OptionalResourceFetchMask::from_bits(bits).map(|mask| mask.bits()),
                Some(bits)
            );
        }
        for bits in [
            1 << 6,
            1 << 7,
            OptionalResourceFetchMask::ALL.bits() | (1 << 6),
            u8::MAX,
        ] {
            assert_eq!(OptionalResourceFetchMask::from_bits(bits), None);
        }
    }

    #[test]
    fn optional_resource_fetch_mask_allows_only_enabled_optional_families() {
        let optional = [
            (
                SubresourceResourceType::Image,
                OptionalResourceFetchMask::IMAGE,
            ),
            (
                SubresourceResourceType::Font,
                OptionalResourceFetchMask::FONT,
            ),
            (
                SubresourceResourceType::Audio,
                OptionalResourceFetchMask::AUDIO,
            ),
            (
                SubresourceResourceType::Video,
                OptionalResourceFetchMask::VIDEO,
            ),
            (
                SubresourceResourceType::Media,
                OptionalResourceFetchMask::MEDIA,
            ),
            (
                SubresourceResourceType::TextTrack,
                OptionalResourceFetchMask::TEXT_TRACK,
            ),
        ];
        let required = [
            SubresourceResourceType::Script,
            SubresourceResourceType::Stylesheet,
            SubresourceResourceType::Fetch,
            SubresourceResourceType::EventSource,
            SubresourceResourceType::Xhr,
            SubresourceResourceType::Ping,
            SubresourceResourceType::CspReport,
            SubresourceResourceType::Dictionary,
            SubresourceResourceType::WebSocket,
        ];

        for resource_type in required {
            assert!(OptionalResourceFetchMask::NONE.allows(resource_type));
        }
        for (resource_type, bit) in optional {
            assert!(!OptionalResourceFetchMask::NONE.allows(resource_type));
            assert!(bit.allows(resource_type));
            assert!(OptionalResourceFetchMask::ALL.allows(resource_type));
        }
    }

    #[test]
    fn optional_resource_fetch_mask_combines_and_removes_independent_bits() {
        let mut mask = OptionalResourceFetchMask::IMAGE | OptionalResourceFetchMask::AUDIO;
        mask |= OptionalResourceFetchMask::TEXT_TRACK;
        assert_eq!(
            mask.bits(),
            OptionalResourceFetchMask::IMAGE.bits()
                | OptionalResourceFetchMask::AUDIO.bits()
                | OptionalResourceFetchMask::TEXT_TRACK.bits()
        );

        mask.set(OptionalResourceFetchMask::AUDIO, false);
        mask.set(OptionalResourceFetchMask::FONT, true);
        assert!(mask.contains(OptionalResourceFetchMask::IMAGE));
        assert!(mask.contains(OptionalResourceFetchMask::FONT));
        assert!(!mask.contains(OptionalResourceFetchMask::AUDIO));
        assert!(mask.contains(OptionalResourceFetchMask::TEXT_TRACK));
        assert_eq!(
            mask & OptionalResourceFetchMask::ALL,
            mask,
            "intersection with ALL should preserve every enabled bit"
        );
    }

    #[test]
    fn script_execution_report_extends_network_output_as_one_batch() {
        let document_url = test_url("/");
        let record = SubresourceNetworkRecord::failure(
            Some("FRAME".to_owned()),
            document_url.clone(),
            test_url("/api"),
            "GET".to_owned(),
            Vec::new().into(),
            None,
            SubresourceResourceType::Fetch,
            "network failed".to_owned(),
        );
        let websocket_event = WebSocketNetworkEvent::new(
            7,
            document_url.clone(),
            test_url("/socket"),
            WebSocketFrameDirection::Received,
            WebSocketFrameOpcode::Text,
            5,
        );
        let lifecycle_event =
            WebSocketLifecycleEvent::open(7, document_url.clone(), test_url("/socket"));
        let output = ScriptNetworkOutput::from_items([
            ScriptNetworkOutputItem::SubresourceNetworkRecord(Box::new(record.clone())),
            ScriptNetworkOutputItem::WebSocketNetworkEvent(websocket_event.clone()),
            ScriptNetworkOutputItem::WebSocketLifecycleEvent(lifecycle_event.clone()),
        ]);
        assert!(!output.is_empty());

        let mut report = ScriptExecutionReport::default();
        report.extend_network_output(output);

        assert_eq!(
            report.subresource_network_records(),
            std::slice::from_ref(&record)
        );
        assert_eq!(
            report.websocket_network_events(),
            std::slice::from_ref(&websocket_event)
        );
        assert_eq!(
            report.websocket_lifecycle_events(),
            std::slice::from_ref(&lifecycle_event)
        );
    }

    #[test]
    fn child_navigation_transport_charge_includes_observed_redirect_and_response() {
        let extra = NetworkResponseExtraInfo {
            request_extra_info: NetworkRequestExtraInfo {
                headers: vec![("User-Agent".into(), "a".repeat(4096))],
                cookie_report: Default::default(),
            },
            status: 302,
            headers: vec![("x-wire".into(), vec![b'b'; 4096])],
            cookie_set_reports: Vec::new(),
        };
        let response =
            NavigationResponse::from_text_body(test_url("/first"), 302, Vec::new(), String::new());
        let redirect: NavigationRedirect = response.head().into_redirect(
            test_url("/child"),
            moli_fetch::RedirectSource::Network,
            true,
        );
        let mut request = ChildDocumentFetchRequest {
            loader_id: "child".into(),
            redirect: Some(redirect),
        };
        let before = request.renderer_transport_charge_bytes();
        request.redirect.as_mut().unwrap().response_extra_info = Some(extra.clone());
        assert!(request.renderer_transport_charge_bytes() >= before + 8192);

        let mut snapshot = ChildFrameDocumentNetworkSnapshot {
            phase: Default::default(),
            request_url: test_url("/first").to_string(),
            request_method: "GET".into(),
            request_headers: Vec::new(),
            final_url: test_url("/child").to_string(),
            status: 200,
            response_headers: Vec::new(),
            encoded_data_length: 0,
            response_body: None,
            from_cache: false,
            cache_state: Default::default(),
            preload_state: Default::default(),
            request_body: None,
            request_load_metadata: None,
            redirect_chain: Vec::new(),
            network_response_extra_info: None,
            network_metadata: Default::default(),
            resource_timing_body_visible: false,
            resource_timing_response: None,
            resource_timing_allowed: false,
            resource_timing_redirected: false,
            resource_timing_protocol: None,
        };
        let before = snapshot.renderer_transport_charge_bytes();
        snapshot.redirect_chain.push(request.redirect.unwrap());
        snapshot.network_response_extra_info = Some(Box::new(extra));
        assert!(snapshot.renderer_transport_charge_bytes() >= before + 16384);
    }

    #[test]
    fn publishing_a_response_keeps_the_observed_request_independent_of_replacements() {
        let url = test_url("/resource");
        let report = moli_cookie_jar::BrowserCookieStore::default()
            .cookie_access_report_for_request(
                &url,
                moli_cookie_jar::NetworkCookieRequestContext::subresource("GET")
                    .with_initiator_url(&url, &url),
            );
        let response = SubresourceResponseStarted::new(
            SubresourceNetworkRequestHandle::new(17),
            Vec::new(),
            url,
            200,
            Vec::new(),
            Vec::new(),
        )
        .with_network_request_extra_info(Some(NetworkRequestExtraInfo {
            headers: vec![("Accept".into(), "*/*".into())],
            cookie_report: report,
        }));
        let published = response.clone();
        let cleared = response.with_network_request_extra_info(None);
        assert!(cleared.network_request_headers().is_none());
        assert_eq!(
            published.network_request_headers().unwrap(),
            [("Accept".to_owned(), "*/*".to_owned())]
        );
    }

    #[test]
    fn navigation_response_round_trip_preserves_transport_cookie_report() {
        let url = test_url("/script.js");
        let mut jar = moli_cookie_jar::BrowserCookieStore::default();
        jar.set_document_cookie(&url, "transport=observed; Path=/");
        let report = jar.cookie_access_report_for_request(
            &url,
            moli_cookie_jar::NetworkCookieRequestContext::subresource("GET")
                .with_initiator_url(&url, &url),
        );
        assert_eq!(report.included_cookies.len(), 1);
        let extra = NetworkRequestExtraInfo {
            headers: vec![("Cookie".into(), "transport=observed".into())],
            cookie_report: report,
        };
        let navigation = NavigationResponse::from_text_body(url, 200, Vec::new(), "source".into())
            .with_network_request_extra_info(Some(extra.clone()));
        assert!(navigation.request_cookie_report.is_none());
        let response: Response = navigation.into();
        assert_eq!(response.network_request_extra_info(), Some(&extra));
        let restored: NavigationResponse = response.into();
        assert_eq!(restored.network_request_extra_info(), Some(&extra));
    }

    #[test]
    fn cloned_observations_share_storage_but_isolate_later_request_changes() {
        let handle = SubresourceNetworkRequestHandle::new(42);
        let request = SubresourceRequestSnapshot::new(
            handle,
            None,
            test_url("/"),
            test_url("/submit"),
            "POST".into(),
            Default::default(),
            Some("initial".into()),
            SubresourceResourceType::Fetch,
            SubresourceRequestInitiatorType::Script,
            None,
        );
        let published = request.clone();
        assert!(std::ptr::eq(request.request(), published.request()));
        let metadata =
            moli_fetch::RequestLoadMetadata::new(moli_fetch::ResourceLoadPriority::High, "origin");
        let changed = request.with_load_metadata(Some(metadata));
        assert_eq!(published.load_metadata(), None);
        assert_eq!(changed.load_metadata(), Some(metadata));
        assert_eq!(published.request_body_bytes().unwrap().as_ref(), b"initial");
        assert_eq!(changed.request_body(), published.request_body());

        let mut report =
            ScriptNetworkOutputItem::SubresourceRequestStarted(Box::new(published.clone()));
        report.discard_report_uploads();
        let ScriptNetworkOutputItem::SubresourceRequestStarted(cleaned) = &report else {
            unreachable!()
        };
        assert!(cleaned.request_body().is_none());
        assert_eq!(published.request_body_bytes().unwrap().as_ref(), b"initial");
        let shared = cleaned.clone();
        report.discard_report_uploads();
        let ScriptNetworkOutputItem::SubresourceRequestStarted(reused) = &report else {
            unreachable!()
        };
        assert!(std::ptr::eq(reused.request(), shared.request()));

        let response = SubresourceResponseStarted::new(
            handle,
            vec![],
            test_url("/submit"),
            200,
            vec![("x-reply".into(), vec![0, 255])],
            vec![],
        );
        let other = response.clone().with_from_cache(true);
        assert!(std::ptr::eq(
            response.response_headers(),
            other.response_headers()
        ));
        assert!(!response.from_cache());
        drop(response);
        assert_eq!(other.response_headers()[0].1, [0, 255]);
    }

    #[test]
    fn report_detaches_only_the_record_parts_that_contain_uploads() {
        for direct in [false, true] {
            for redirected in [false, true] {
                let mut hop = NavigationResponse::from_text_body(
                    test_url("/first"),
                    307,
                    vec![],
                    String::new(),
                )
                .head()
                .into_redirect(
                    test_url("/upload"),
                    moli_fetch::RedirectSource::Network,
                    true,
                );
                hop.dispatched_request = Some(Arc::new(moli_fetch::DispatchedRequest {
                    method: "POST".into(),
                    headers: vec![],
                    load_metadata: None,
                    body: redirected.then(|| "redirect".into()),
                }));
                let record = SubresourceNetworkRecord::success(
                    None,
                    test_url("/"),
                    test_url("/first"),
                    "POST".into(),
                    Default::default(),
                    direct.then(|| "request".into()),
                    SubresourceResourceType::Fetch,
                    None,
                    vec![hop],
                    test_url("/upload"),
                    200,
                    vec![],
                    "response".into(),
                    vec![],
                );
                let mut item =
                    ScriptNetworkOutputItem::SubresourceNetworkRecord(Box::new(record.clone()));
                item.discard_report_uploads();
                let ScriptNetworkOutputItem::SubresourceNetworkRecord(clean) = item else {
                    unreachable!()
                };
                assert_eq!(Arc::ptr_eq(&clean.inner, &record.inner), !direct);
                assert_eq!(Arc::ptr_eq(&clean.outcome, &record.outcome), !redirected);
                assert_eq!(record.request_body().is_some(), direct);
                assert!(clean.request_body().is_none());
                for (result, present) in [(record.outcome(), redirected), (clean.outcome(), false)]
                {
                    let SubresourceNetworkOutcome::Success { redirect_chain, .. } = result else {
                        unreachable!()
                    };
                    let sent = redirect_chain[0].dispatched_request.as_ref().unwrap();
                    assert_eq!(sent.body.is_some(), present);
                    assert_eq!(sent.method, "POST");
                }
            }
        }
    }

    #[test]
    fn report_releases_staged_and_redirect_uploads_without_changing_protocol_snapshots() {
        let handle = SubresourceNetworkRequestHandle::new(42);
        let bytes = bytes::Bytes::from(vec![1, 2, 3]);
        let mut hop =
            NavigationResponse::from_text_body(test_url("/first"), 307, vec![], String::new())
                .head()
                .into_redirect(
                    test_url("/upload"),
                    moli_fetch::RedirectSource::Network,
                    true,
                );
        hop.dispatched_request = Some(Arc::new(moli_fetch::DispatchedRequest {
            method: "POST".into(),
            headers: vec![],
            load_metadata: None,
            body: Some(bytes.clone().into()),
        }));
        let request = SubresourceRequestSnapshot::new(
            handle,
            None,
            test_url("/"),
            test_url("/upload"),
            "POST".into(),
            Default::default(),
            Some(bytes.clone().into()),
            SubresourceResourceType::Fetch,
            SubresourceRequestInitiatorType::Script,
            None,
        )
        .with_redirect(Some(hop.clone()));
        let mut items = [
            ScriptNetworkOutputItem::SubresourceRequestStarted(Box::new(request.clone())),
            ScriptNetworkOutputItem::SubresourceRequestUpdated(Box::new(request)),
            ScriptNetworkOutputItem::SubresourceResponseStarted(Box::new(
                SubresourceResponseStarted::new(
                    handle,
                    vec![hop],
                    test_url("/upload"),
                    200,
                    vec![],
                    vec![],
                ),
            )),
        ];
        let observations = items.clone();
        for item in &mut items {
            item.discard_report_uploads();
        }
        assert!(!bytes.is_unique());
        drop(observations);
        assert!(bytes.is_unique());
        let ScriptNetworkOutputItem::SubresourceResponseStarted(response) = &items[2] else {
            unreachable!()
        };
        let dispatched = response.redirect_chain()[0]
            .dispatched_request
            .as_ref()
            .unwrap();
        assert_eq!(dispatched.method, "POST");
        assert!(dispatched.body.is_none());
    }

    #[test]
    fn staged_request_updates_change_final_report_without_rewriting_history() {
        let handle = SubresourceNetworkRequestHandle::new(43);
        let snapshot = |body: &str| {
            SubresourceRequestSnapshot::new(
                handle,
                None,
                test_url("/"),
                test_url("/upload"),
                "POST".into(),
                Default::default(),
                Some(body.to_owned().into()),
                SubresourceResourceType::Fetch,
                SubresourceRequestInitiatorType::Script,
                None,
            )
        };
        let initial = snapshot("before");
        let mut report = ScriptExecutionReport::default();
        report.extend_network_output(ScriptNetworkOutput::from_items([
            ScriptNetworkOutputItem::SubresourceRequestUpdated(Box::new(snapshot("orphan"))),
            ScriptNetworkOutputItem::SubresourceRequestStarted(Box::new(initial.clone())),
            ScriptNetworkOutputItem::SubresourceRequestUpdated(Box::new(snapshot("after"))),
            ScriptNetworkOutputItem::SubresourceResponseStarted(Box::new(
                SubresourceResponseStarted::new(
                    handle,
                    Vec::new(),
                    test_url("/upload"),
                    200,
                    Vec::new(),
                    Vec::new(),
                ),
            )),
            ScriptNetworkOutputItem::SubresourceBodyFinished(Box::new(
                SubresourceBodyFinished::ready(
                    handle,
                    SubresourceResponseBody::from_bytes(Vec::new()),
                ),
            )),
        ]));
        assert_eq!(
            initial.request_body().map(|body| body.text()).as_deref(),
            Some("before")
        );
        let [record] = report.subresource_network_records() else {
            panic!("one request must produce one report record")
        };
        assert_eq!(
            record.request_body_bytes().map(|bytes| bytes.as_ref()),
            Some(b"after".as_slice())
        );
        report.extend_network_output(ScriptNetworkOutput::from_items([
            ScriptNetworkOutputItem::SubresourceRequestUpdated(Box::new(snapshot("late"))),
        ]));
        let [record] = report.subresource_network_records() else {
            panic!("late update must not create a record")
        };
        assert_eq!(
            record.request_body_bytes().map(|bytes| bytes.as_ref()),
            Some(b"after".as_slice())
        );
    }

    #[test]
    fn staged_subresource_network_output_materializes_settled_report_record() {
        let handle = SubresourceNetworkRequestHandle::new(42);
        let document_url = test_url("/");
        let load_metadata = Some(moli_fetch::RequestLoadMetadata::new(
            moli_fetch::ResourceLoadPriority::High,
            "origin",
        ));
        let request = SubresourceRequestSnapshot::new(
            handle,
            Some("FRAME".to_owned()),
            document_url,
            test_url("/image.png"),
            "POST".to_owned(),
            Vec::new().into(),
            Some(
                moli_fetch::RequestBody::from(bytes::Bytes::from_static(&[0, 0xff]))
                    .with_text(Some("upload preview".into())),
            ),
            SubresourceResourceType::Image,
            SubresourceRequestInitiatorType::Parser,
            None,
        )
        .with_load_metadata(load_metadata);
        let response = SubresourceResponseStarted::new(
            handle,
            Vec::new(),
            test_url("/image.png"),
            200,
            vec![("content-type".to_owned(), b"image/png".to_vec())],
            Vec::new(),
        );
        let body = SubresourceBodyFinished::ready(
            handle,
            SubresourceResponseBody::from_bytes(vec![1, 2, 3]),
        );
        let mut report = ScriptExecutionReport::default();
        report.extend_network_output(ScriptNetworkOutput::from_items([
            ScriptNetworkOutputItem::SubresourceRequestStarted(Box::new(request.clone())),
        ]));
        report.extend_network_output(ScriptNetworkOutput::from_items([
            ScriptNetworkOutputItem::SubresourceResponseStarted(Box::new(response.clone())),
        ]));
        assert!(report.subresource_network_records().is_empty());
        report.extend_network_output(ScriptNetworkOutput::from_items([
            ScriptNetworkOutputItem::SubresourceBodyFinished(Box::new(body.clone())),
        ]));

        let [record] = report.subresource_network_records() else {
            panic!("settled staged lifecycle should materialize one report record")
        };
        assert_eq!(record.request_handle(), Some(handle));
        assert_eq!(record.request(), request.request());

        let mut delivered =
            ScriptNetworkOutputItem::SubresourceNetworkRecord(Box::new(record.clone()));
        *delivered.observation_response_body_mut().unwrap() =
            SubresourceResponseBody::uncaptured(3);
        let ScriptNetworkOutputItem::SubresourceNetworkRecord(delivered) = delivered else {
            unreachable!()
        };
        assert!(Arc::ptr_eq(&record.inner, &delivered.inner));
        assert!(!Arc::ptr_eq(&record.outcome, &delivered.outcome));
        assert!(
            matches!(delivered.outcome(), SubresourceNetworkOutcome::Success { response_body, .. } if !response_body.is_captured())
        );
        assert_eq!(
            record.request_initiator_type(),
            SubresourceRequestInitiatorType::Parser
        );
        let SubresourceNetworkOutcome::Success {
            status,
            response_body,
            ..
        } = record.outcome()
        else {
            panic!("settled staged response should remain successful")
        };
        assert_eq!(*status, 200);
        assert_eq!(response_body.try_bytes().unwrap().as_ref(), &[1, 2, 3]);

        let failed = SubresourceNetworkRecord::from_staged_lifecycle(
            &request,
            None,
            &SubresourceBodyFinished::failed(handle, "load failed".to_owned()),
        )
        .expect("failed staged lifecycle should retain the request");
        assert_eq!(failed.request(), request.request());
    }

    #[test]
    fn script_network_output_items_preserve_explicit_append_order() {
        let document_url = test_url("/");
        let record = SubresourceNetworkRecord::failure(
            Some("FRAME".to_owned()),
            document_url.clone(),
            test_url("/api"),
            "GET".to_owned(),
            Vec::new().into(),
            None,
            SubresourceResourceType::Fetch,
            "network failed".to_owned(),
        );
        let websocket_event = WebSocketNetworkEvent::new(
            7,
            document_url.clone(),
            test_url("/socket"),
            WebSocketFrameDirection::Received,
            WebSocketFrameOpcode::Text,
            5,
        );
        let lifecycle_event =
            WebSocketLifecycleEvent::open(7, document_url.clone(), test_url("/socket"));
        let output = ScriptNetworkOutput::from_items([
            ScriptNetworkOutputItem::WebSocketLifecycleEvent(lifecycle_event.clone()),
            ScriptNetworkOutputItem::SubresourceNetworkRecord(Box::new(record.clone())),
            ScriptNetworkOutputItem::WebSocketNetworkEvent(websocket_event.clone()),
        ]);

        let items: Vec<_> = output.into_items().collect();

        assert_eq!(
            items,
            vec![
                ScriptNetworkOutputItem::WebSocketLifecycleEvent(lifecycle_event),
                ScriptNetworkOutputItem::SubresourceNetworkRecord(Box::new(record)),
                ScriptNetworkOutputItem::WebSocketNetworkEvent(websocket_event),
            ],
            "script network output iteration should preserve explicit producer append order"
        );
    }

    #[test]
    fn script_observable_output_items_preserve_batch_append_order() {
        let output = ScriptObservableOutput::from_items([
            ScriptObservableOutputItem::LifecycleError("warn-a".to_owned()),
            ScriptObservableOutputItem::ConsoleMessage("console-a".to_owned()),
            ScriptObservableOutputItem::LifecycleError("warn-b".to_owned()),
        ]);

        let mut report = ScriptExecutionReport::default();
        report.extend_observable_output(output);

        assert_eq!(report.console_messages(), &["console-a".to_owned()]);
        assert_eq!(
            report.lifecycle_errors(),
            &["warn-a".to_owned(), "warn-b".to_owned()]
        );
        assert_eq!(
            report.observable_output_items(),
            &[
                ScriptObservableOutputItem::LifecycleError("warn-a".to_owned()),
                ScriptObservableOutputItem::ConsoleMessage("console-a".to_owned()),
                ScriptObservableOutputItem::LifecycleError("warn-b".to_owned()),
            ],
            "report should keep observable producer item order for later core/CDP queues"
        );
    }

    #[test]
    fn subresource_response_body_stores_only_exact_response_bytes() {
        let response = Response::from_head_and_body(
            ResponseHead {
                status_text: None,
                final_url: test_url("/utf8.txt"),
                status: 200,
                headers: Vec::new(),
                request_cookie_report: None,
                request_include_credentials: false,
                cookie_set_reports: Vec::new(),
                redirected: false,
                redirect_chain: Vec::new(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                network_metadata: Default::default(),
            },
            "hello".to_owned(),
            b"hello".to_vec(),
        );
        let body = SubresourceResponseBody::from_fetch_response(&response);
        let SubresourceResponseBodyInner::Bytes(data) = body.inner.as_ref() else {
            panic!("fetch response should use in-memory byte storage");
        };

        assert_eq!(data.bytes().unwrap().as_ref(), b"hello");
        assert_eq!(body.try_bytes().unwrap().as_ref(), b"hello");
    }

    #[test]
    fn synthetic_subresource_body_keeps_shared_bytes() {
        let shared = bytes::Bytes::from(vec![0, 0xff, 1]);
        let body = SubresourceResponseBody::from_shared_bytes(shared.clone());
        assert_eq!(body.try_bytes().unwrap().as_ptr(), shared.as_ptr());
        assert_eq!(body.retained_size_bytes(), shared.len());
    }

    #[test]
    fn subresource_response_body_preserves_non_utf8_response_bytes() {
        let response = Response::from_head_and_body(
            ResponseHead {
                status_text: None,
                final_url: test_url("/legacy.txt"),
                status: 200,
                headers: Vec::new(),
                request_cookie_report: None,
                request_include_credentials: false,
                cookie_set_reports: Vec::new(),
                redirected: false,
                redirect_chain: Vec::new(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                network_metadata: Default::default(),
            },
            "é".to_owned(),
            vec![0xe9],
        );
        let body = SubresourceResponseBody::from_fetch_response(&response);

        assert_eq!(body.try_bytes().unwrap().as_ref(), &[0xe9]);
        assert_eq!(String::from_utf8_lossy(&body.try_bytes().unwrap()), "�");
    }

    #[test]
    fn response_body_limit_can_increase_while_the_prefix_is_intact() {
        let mut writer = SubresourceResponseBodyWriter::default();
        writer.limit_capture(8);
        writer.append(b"abcdef");
        writer.limit_capture(32);
        writer.append(b"ghijkl");
        assert_eq!(
            writer.finish().materialize_bytes().unwrap(),
            b"abcdefghijkl"
        );
    }

    #[test]
    fn response_body_over_budget_drops_spilled_bytes_but_keeps_counting() {
        let pool = DiskPool::new(None).unwrap();
        let mut writer = pooled_body_writer(2, &pool);
        writer.limit_capture(4);
        writer.append(b"abcd");
        let before = pool.diagnostics();
        assert!(before.disk_footprint_bytes > 0);
        writer.append(b"e");
        writer.limit_capture(32);
        writer.append(b"fghijkl");
        let after = pool.diagnostics();
        assert_eq!(after.disk_footprint_bytes, before.disk_footprint_bytes);
        assert_eq!(after.disk_footprint_bytes, after.free_bytes as u64);
        let body = writer.finish();
        assert_eq!(body.len(), 12);
        assert_eq!(body.retained_size_bytes(), 0);
        assert!(body.blob_data().is_none());
        assert!(body.try_bytes().is_err());
        assert!(body.write_bytes_to(&mut Vec::new()).is_err());
        let prefix = body.prefix(3);
        assert_eq!(prefix.len(), 3);
        assert!(!prefix.is_captured());
        assert!(prefix.materialize_bytes().is_err());
        assert!(prefix.read_chunk(0, 1).is_err());
    }

    #[test]
    fn subresource_response_body_writer_keeps_small_body_in_memory() {
        let pool = DiskPool::new(None).unwrap();
        let mut writer = pooled_body_writer(16, &pool);
        writer.append(b"hello");
        writer.append(b" world");
        let body = writer.finish();

        assert_eq!(body.len(), 11);
        assert_eq!(body.try_bytes().unwrap().as_ref(), b"hello world");
        assert_eq!(body.clone_body_bytes(), b"hello world");
        assert_eq!(pool.diagnostics().disk_footprint_bytes, 0);
    }

    #[test]
    fn fetch_navigation_and_observers_share_exact_bytes_and_charge_the_backing() {
        let head =
            NavigationResponse::from_text_body(test_url("/script.js"), 200, vec![], String::new())
                .head();
        for raw in [&b"let x = 1;"[..], &[0xff, 0x00, b'a']] {
            let mut payload = Vec::with_capacity(4096);
            payload.extend_from_slice(raw);
            let original = payload.as_ptr();
            let capacity = payload.capacity();
            let response = Response::from_head_and_lossy_body_bytes(head.clone(), payload);
            let fetch_capture = SubresourceResponseBody::from_fetch_response(&response);
            let navigation = NavigationResponse::from(response);
            let page_capture = SubresourceResponseBody::from_navigation_response(&navigation);
            let clone = Response::from(navigation.clone());
            assert_eq!(clone.body_bytes().as_ptr(), original);
            assert_eq!(clone.body_text(), String::from_utf8_lossy(raw));
            let mut owned = navigation.into_byte_parts().1;
            owned[0] ^= 1;
            drop(clone);
            for capture in [fetch_capture, page_capture] {
                let bytes = capture.try_bytes().unwrap();
                assert_eq!(bytes.as_ptr(), original);
                assert_eq!(bytes.as_ref(), raw);
                assert_eq!(capture.prefix(1).retained_size_bytes(), capacity);
            }
        }
    }

    #[test]
    fn navigation_response_body_can_move_into_an_external_backing_without_cloning() {
        let mut response = NavigationResponse::from_head_and_body(
            ResponseHead {
                final_url: test_url("/image.png"),
                status: 200,
                status_text: None,
                headers: vec![("Content-Type".to_owned(), b"image/png".to_vec())],
                request_cookie_report: None,
                request_include_credentials: false,
                cookie_set_reports: Vec::new(),
                redirected: false,
                redirect_chain: Vec::new(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                network_metadata: Default::default(),
            },
            String::new(),
            b"encoded-image".to_vec(),
        );

        assert_eq!(response.take_body_bytes(), b"encoded-image");
        assert!(response.body_bytes().is_empty());
        assert_eq!(response.status, 200);
        assert_eq!(response.final_url, test_url("/image.png"));
    }

    #[test]
    fn subresource_response_body_writer_pools_large_body_and_materializes_on_demand() {
        let pool = DiskPool::new(None).unwrap();
        let mut writer = pooled_body_writer(4, &pool);
        writer.append(b"hello");
        writer.append(b" world");
        let body = writer.finish();

        assert_eq!(body.len(), 11);
        assert_eq!(pool.diagnostics().disk_footprint_bytes, 11);
        assert_eq!(body.try_bytes().unwrap().as_ref(), b"hello world");

        let mut copied = Vec::new();
        body.write_bytes_to(&mut copied)
            .expect("pooled body should stream-copy into writer");
        assert_eq!(copied, b"hello world");
    }

    #[test]
    fn response_body_prefix_shares_storage_and_bounds_all_read_paths() {
        let pool = DiskPool::new(None).unwrap();
        let mut writer = pooled_body_writer(4, &pool);
        writer.append(b"hello world");
        let pooled = writer.finish();
        for body in [
            SubresourceResponseBody::from_bytes(b"hello world".to_vec()),
            pooled,
        ] {
            let prefix = body.prefix(5);
            assert!(Arc::ptr_eq(&body.inner, &prefix.inner));
            assert_eq!(prefix.len(), 5);
            assert_ne!(body, prefix);
            assert_eq!(prefix.try_bytes().unwrap().as_ref(), b"hello");
            assert_eq!(prefix.materialize_bytes_from(3).unwrap(), b"lo");
            assert_eq!(prefix.read_chunk(3, usize::MAX).unwrap(), b"lo");
            assert!(prefix.read_chunk(5, usize::MAX).unwrap().is_empty());
            let mut copied = Vec::new();
            prefix.write_bytes_to(&mut copied).unwrap();
            assert_eq!(copied, b"hello");
            assert_eq!(prefix.prefix(usize::MAX), prefix);
            assert!(prefix.prefix(0).is_empty());
            assert_eq!(body.materialize_bytes().unwrap(), b"hello world");
        }
        assert_eq!(pool.diagnostics().disk_footprint_bytes, 11);
    }

    #[test]
    fn response_body_prefix_retains_full_memory_allocation_after_other_owners_drop() {
        for visible in [0, 2] {
            let mut bytes = Vec::with_capacity(64);
            bytes.extend_from_slice(b"abcdef");
            let capacity = bytes.capacity();
            let full = SubresourceResponseBody::from_bytes(bytes);
            let backing = Arc::downgrade(&full.inner);
            let reader = full.clone();
            let prefix = full.prefix(visible);
            drop(full);
            drop(reader);

            assert_eq!(backing.strong_count(), 1);
            assert_eq!(prefix.len(), visible);
            assert_eq!(prefix.retained_size_bytes(), capacity);
            assert_eq!(prefix.materialize_bytes().unwrap(), &b"abcdef"[..visible]);
            drop(prefix);
            assert!(backing.upgrade().is_none());
        }
    }

    #[test]
    fn response_body_prefix_retains_full_disk_capture_until_last_owner_drops() {
        let pool = DiskPool::new(None).unwrap();
        for visible in [0, 2] {
            let mut writer = pooled_body_writer(4, &pool);
            writer.append(b"abcdefghijkl");
            let full = writer.finish();
            let reader = full.clone();
            let prefix = full.prefix(visible);
            drop(full);
            drop(reader);

            let retained = pool.diagnostics();
            assert_eq!(
                retained.disk_footprint_bytes - retained.free_bytes as u64,
                12
            );
            assert_eq!(prefix.len(), visible);
            assert_eq!(prefix.retained_size_bytes(), 12);
            assert_eq!(
                prefix.materialize_bytes().unwrap(),
                &b"abcdefghijkl"[..visible]
            );
            drop(prefix);
            let released = pool.diagnostics();
            assert_eq!(released.disk_footprint_bytes, released.free_bytes as u64);
        }
    }

    #[test]
    fn pooled_response_body_releases_the_empty_staging_allocation() {
        let memory_limit = 1024 * 1024;
        let bytes = vec![7; memory_limit + 1];
        let pool = DiskPool::new(None).unwrap();
        let mut writer = pooled_body_writer(memory_limit, &pool);
        writer.append(&bytes);
        let body = writer.finish();

        assert_eq!(body.len(), bytes.len());
        assert_eq!(body.materialize_bytes().unwrap(), bytes);
        assert!(
            body.renderer_transport_retained_memory_bytes() < memory_limit,
            "a disk-backed body must not retain its full staging allocation"
        );
    }

    #[test]
    fn subresource_response_body_reads_memory_and_pooled_chunks_by_offset() {
        let memory = SubresourceResponseBody::from_bytes(b"hello world".to_vec());
        assert_eq!(memory.read_chunk(6, 3).unwrap(), b"wor");
        assert_eq!(memory.materialize_bytes_from(6).unwrap(), b"world");
        assert_eq!(memory.diagnostic_clone_body_bytes_from(6), b"world");

        let pool = DiskPool::new(None).unwrap();
        let mut writer = pooled_body_writer(4, &pool);
        writer.append(b"hello");
        writer.append(b" world");
        let pooled = writer.finish();
        assert_eq!(pooled.read_chunk(3, 5).unwrap(), b"lo wo");
        assert_eq!(pooled.read_chunk(6, 3).unwrap(), b"wor");
        assert_eq!(pooled.materialize_bytes_from(6).unwrap(), b"world");
        assert_eq!(pooled.diagnostic_clone_body_bytes_from(6), b"world");
    }

    #[test]
    fn subresource_response_bodies_share_pool_and_release_extents_on_last_drop() {
        let pool = DiskPool::new(None).unwrap();
        let mut first_writer = pooled_body_writer(4, &pool);
        first_writer.append(b"abcdefgh");
        let first = first_writer.finish();
        let mut second_writer = pooled_body_writer(4, &pool);
        second_writer.append(b"ijklmnop");
        let second = second_writer.finish();

        assert_eq!(pool.diagnostics().disk_footprint_bytes, 16);
        assert_eq!(pool.diagnostics().free_bytes, 0);
        let first_clone = first.clone();
        drop(first);
        assert_eq!(
            pool.diagnostics().free_bytes,
            0,
            "the body Arc should own its pooled extents"
        );
        drop(first_clone);
        assert_eq!(pool.diagnostics().free_bytes, 8);
        drop(second);
        assert_eq!(pool.diagnostics().free_bytes, 16);
        assert_eq!(pool.diagnostics().free_chunk_count, 1);
    }

    #[test]
    fn parkable_image_body_shares_one_extent_and_unparks_on_demand() {
        let pool = DiskPool::new(None).unwrap();
        let manager = moli_parkable_image::ParkableImageManager::new(
            Some(pool.clone()),
            moli_parkable_image::ParkableImagePolicy {
                min_size_to_park: 1,
                parking_delay: std::time::Duration::ZERO,
                reader_release_delay: std::time::Duration::ZERO,
            },
        );
        let encoded = manager.from_frozen_bytes(b"encoded image".to_vec());
        let body = SubresourceResponseBody::from_parkable_image(encoded.clone());

        manager.force_park_images();
        assert_eq!(manager.diagnostics().parked_count, 1);
        assert_eq!(pool.diagnostics().disk_footprint_bytes, 13);
        assert_eq!(body.read_chunk(8, 5).unwrap(), b"image");
        assert_eq!(body.materialize_bytes().unwrap(), b"encoded image");
        assert_eq!(pool.diagnostics().disk_footprint_bytes, 13);

        drop(encoded);
        assert_eq!(pool.diagnostics().free_bytes, 0);
        drop(body);
        assert_eq!(pool.diagnostics().free_bytes, 13);
    }

    #[test]
    fn subresource_response_body_keeps_order_when_pool_reaches_capacity() {
        let pool = DiskPool::new(Some(4)).unwrap();
        let mut writer = pooled_body_writer(4, &pool);
        writer.append(b"hello world");
        let body = writer.finish();

        assert_eq!(pool.diagnostics().disk_footprint_bytes, 4);
        assert_eq!(body.materialize_bytes().unwrap(), b"hello world");
        assert_eq!(body.read_chunk(3, 6).unwrap(), b"lo wor");
    }

    #[test]
    fn subresource_response_body_fallible_materialize_reports_pool_corruption() {
        let pool = DiskPool::new(None).unwrap();
        let mut writer = pooled_body_writer(2, &pool);
        writer.append(b"hello");
        let body = writer.finish();
        pool.truncate_file_for_test(0).unwrap();

        assert!(body.materialize_bytes().is_err());
        assert!(body.materialize_bytes_from(2).is_err());
        assert!(body.try_bytes().is_err());
        assert_eq!(body.diagnostic_clone_body_bytes(), Vec::<u8>::new());
        assert_eq!(body.diagnostic_bytes().as_ref(), &[] as &[u8]);

        let record = SubresourceNetworkRecord::success_with_body(
            None,
            Url::parse("https://example.test/page").unwrap(),
            Url::parse("https://example.test/api").unwrap(),
            "GET".to_owned(),
            Vec::new().into(),
            None,
            SubresourceResourceType::Fetch,
            None,
            Vec::new(),
            Url::parse("https://example.test/api").unwrap(),
            200,
            vec![("content-type".to_owned(), b"text/plain".to_vec())],
            body,
            Vec::new(),
        );
        let criteria = SubresourceResponseWaitCriteria {
            body_regex: Some(Regex::new("missing").unwrap()),
            ..SubresourceResponseWaitCriteria::default()
        };
        assert!(
            criteria.try_matches(&record).is_err(),
            "production wait criteria should surface body source read errors"
        );
        assert!(
            !criteria.diagnostic_matches(&record),
            "diagnostic compatibility matcher should degrade unreadable body to no match"
        );
    }

    #[test]
    fn url_wait_criteria_matches_original_and_final_urls_as_regex() {
        let record = SubresourceNetworkRecord::success(
            None,
            Url::parse("https://example.test/page").unwrap(),
            Url::parse("https://api.example.test/v1/orders/42").unwrap(),
            "GET".to_owned(),
            Vec::new().into(),
            None,
            SubresourceResourceType::Fetch,
            None,
            Vec::new(),
            Url::parse("https://api.example.test/v2/orders/42").unwrap(),
            200,
            Vec::new(),
            String::new(),
            Vec::new(),
        );

        for regex in [r"/v1/orders/\d+$", r"/v2/orders/\d+$"] {
            let criteria = SubresourceResponseWaitCriteria {
                url_regex: Some(Regex::new(regex).unwrap()),
                ..SubresourceResponseWaitCriteria::default()
            };
            assert!(criteria.try_matches(&record).is_ok_and(|matches| matches));
        }

        let non_matching = SubresourceResponseWaitCriteria {
            url_regex: Some(Regex::new(r"/v3/orders/\d+$").unwrap()),
            ..SubresourceResponseWaitCriteria::default()
        };
        assert!(
            non_matching
                .try_matches(&record)
                .is_ok_and(|matches| !matches)
        );
    }

    #[test]
    fn body_wait_criteria_supports_literal_and_regex_matching() {
        let record = SubresourceNetworkRecord::success_with_body(
            None,
            Url::parse("https://example.test/page").unwrap(),
            Url::parse("https://example.test/api").unwrap(),
            "GET".to_owned(),
            Vec::new().into(),
            None,
            SubresourceResourceType::Fetch,
            None,
            Vec::new(),
            Url::parse("https://example.test/api").unwrap(),
            200,
            vec![("content-type".to_owned(), b"text/plain".to_vec())],
            SubresourceResponseBody::from_bytes(b"order #42 ready".to_vec()),
            Vec::new(),
        );

        let literal = SubresourceResponseWaitCriteria {
            body_contains: Some("order #42 ready".to_owned()),
            ..SubresourceResponseWaitCriteria::default()
        };
        assert!(literal.try_matches(&record).is_ok_and(|matches| matches));

        let regex_syntax_is_literal = SubresourceResponseWaitCriteria {
            body_contains: Some(r"order #\d+ ready".to_owned()),
            ..SubresourceResponseWaitCriteria::default()
        };
        assert!(
            regex_syntax_is_literal
                .try_matches(&record)
                .is_ok_and(|matches| !matches)
        );

        let criteria = SubresourceResponseWaitCriteria {
            body_regex: Some(Regex::new(r"order #\d+ ready").unwrap()),
            ..SubresourceResponseWaitCriteria::default()
        };
        assert!(criteria.try_matches(&record).is_ok_and(|matches| matches));

        let non_matching = SubresourceResponseWaitCriteria {
            body_regex: Some(Regex::new(r"^order #\d{3} ready$").unwrap()),
            ..SubresourceResponseWaitCriteria::default()
        };
        assert!(
            non_matching
                .try_matches(&record)
                .is_ok_and(|matches| !matches)
        );
    }

    #[test]
    fn json_path_wait_criteria_supports_equals_and_regex_with_shared_mime_parser() {
        let expectation = SubresourceJsonPathEquals {
            path: vec!["ok".to_owned()],
            expected: "true".to_owned(),
        };
        assert!(json_path_equals(
            &[(
                "content-type".to_owned(),
                b"application/manifest+json;charset=utf-8".to_vec(),
            )],
            r#"{"ok":true}"#,
            &expectation,
        ));
        assert!(json_path_equals(
            &[(
                "content-type".to_owned(),
                b"application/json; charset = utf-8".to_vec(),
            )],
            r#"{"ok":true}"#,
            &expectation,
        ));
        assert!(json_path_equals(
            &[("content-type".to_owned(), b"text/json".to_vec())],
            r#"{"ok":true}"#,
            &expectation,
        ));
        assert!(!json_path_equals(
            &[("content-type".to_owned(), b"text/plain".to_vec())],
            r#"{"ok":true}"#,
            &expectation,
        ));
        for (values, matches) in [
            (vec!["text/plain", "text/json"], true),
            (vec!["text/plain, text/json"], true),
            (vec!["text/json", "invalid", "*/*"], true),
            (vec!["text/json", "text/plain"], false),
        ] {
            let headers: Vec<_> = values
                .iter()
                .map(|value| ("Content-Type".to_owned(), value.as_bytes().to_vec()))
                .collect();
            assert_eq!(
                json_path_equals(&headers, r#"{"ok":true}"#, &expectation),
                matches,
                "{values:?}"
            );
        }

        let regex_expectation = SubresourceJsonPathRegex {
            path: vec!["data".to_owned(), "url".to_owned()],
            regex: Regex::new(r"^/item/\d+$").unwrap(),
        };
        assert!(json_path_matches_regex(
            &[(
                "content-type".to_owned(),
                b"application/json; charset=utf-8".to_vec(),
            )],
            r#"{"data":{"url":"/item/42"}}"#,
            &regex_expectation,
        ));
        assert!(json_path_matches_regex(
            &[(
                "content-type".to_owned(),
                b"Text/JSON; charset=utf-8".to_vec(),
            )],
            r#"{"data":{"url":"/item/42"}}"#,
            &regex_expectation,
        ));
        assert!(!json_path_matches_regex(
            &[("content-type".to_owned(), b"application/json".to_vec())],
            r#"{"data":{"url":"/orders/42"}}"#,
            &regex_expectation,
        ));
    }

    #[test]
    fn subresource_response_body_partial_eq_does_not_treat_unreadable_sources_as_empty() {
        let pool = DiskPool::new(None).unwrap();
        let mut writer_a = pooled_body_writer(2, &pool);
        writer_a.append(b"first");
        let body_a = writer_a.finish();
        let mut writer_b = pooled_body_writer(2, &pool);
        writer_b.append(b"other");
        let body_b = writer_b.finish();
        pool.truncate_file_for_test(0).unwrap();

        assert_eq!(body_a, body_a.clone());
        assert_ne!(body_a, body_b);
        assert!(!body_a.diagnostic_byte_eq(&body_b));
    }

    #[test]
    fn subresource_response_body_partial_eq_keeps_disk_backed_equality_io_free() {
        let pool = DiskPool::new(None).unwrap();
        let mut left_writer = pooled_body_writer(2, &pool);
        left_writer.append(b"same");
        let left = left_writer.finish();

        let mut right_writer = pooled_body_writer(2, &pool);
        right_writer.append(b"same");
        let right = right_writer.finish();

        assert_ne!(
            left, right,
            "ordinary equality should not read separate disk-backed sources"
        );
        assert!(
            left.try_byte_eq(&right)
                .expect("explicit byte equality should read pooled bodies"),
            "callers that need content equality must opt in to source I/O"
        );
    }

    #[test]
    fn subresource_network_record_response_body_byte_equality_is_explicit() {
        let pool = DiskPool::new(None).unwrap();
        let mut left_writer = pooled_body_writer(2, &pool);
        left_writer.append(b"same");
        let left_body = left_writer.finish();

        let mut right_writer = pooled_body_writer(2, &pool);
        right_writer.append(b"same");
        let right_body = right_writer.finish();

        let left_record = SubresourceNetworkRecord::success_with_body(
            None,
            Url::parse("https://example.test/page").unwrap(),
            Url::parse("https://example.test/api").unwrap(),
            "GET".to_owned(),
            Vec::new().into(),
            None,
            SubresourceResourceType::Fetch,
            None,
            Vec::new(),
            Url::parse("https://example.test/api").unwrap(),
            200,
            Vec::new(),
            left_body,
            Vec::new(),
        );
        let right_record = SubresourceNetworkRecord::success_with_body(
            None,
            Url::parse("https://example.test/page").unwrap(),
            Url::parse("https://example.test/api").unwrap(),
            "GET".to_owned(),
            Vec::new().into(),
            None,
            SubresourceResourceType::Fetch,
            None,
            Vec::new(),
            Url::parse("https://example.test/api").unwrap(),
            200,
            Vec::new(),
            right_body,
            Vec::new(),
        );

        assert_ne!(
            left_record, right_record,
            "ordinary record equality should not read independent body sources"
        );
        assert!(
            left_record
                .try_response_body_byte_eq(&right_record)
                .expect("explicit record body equality should read pooled bodies"),
            "callers that need record body content equality must opt in"
        );
    }

    #[test]
    fn subresource_response_body_preserves_invalid_bytes_when_pooled() {
        let pool = DiskPool::new(None).unwrap();
        let mut writer = pooled_body_writer(2, &pool);
        writer.append(b"hi ");
        writer.append(&[0xff, b'!']);
        let body = writer.finish();

        assert_eq!(
            body.materialize_bytes().unwrap(),
            &[b'h', b'i', b' ', 0xff, b'!']
        );
    }

    #[test]
    fn auth_challenge_parser_prefers_supported_scheme_from_later_header() {
        let challenge = extract_subresource_auth_challenge(&[
            (
                "www-authenticate".to_owned(),
                b"Bearer realm=\"token-area\"".to_vec(),
            ),
            (
                "www-authenticate".to_owned(),
                b"Basic realm=\"basic-area\"".to_vec(),
            ),
        ])
        .expect("auth challenge");

        assert_eq!(challenge.source, "Server");
        assert_eq!(challenge.scheme, "basic");
        assert_eq!(challenge.realm, "basic-area");
    }

    #[test]
    fn auth_challenge_parser_prefers_supported_scheme_from_combined_header() {
        let challenge = extract_subresource_auth_challenge(&[(
            "www-authenticate".to_owned(),
            b"Bearer realm=\"token-area\", Basic realm=\"basic-area\"".to_vec(),
        )])
        .expect("auth challenge");

        assert_eq!(challenge.source, "Server");
        assert_eq!(challenge.scheme, "basic");
        assert_eq!(challenge.realm, "basic-area");
    }

    #[test]
    fn auth_challenge_parser_preserves_quoted_commas_and_escaped_quotes() {
        let challenge = extract_subresource_auth_challenge(&[(
            "www-authenticate".to_owned(),
            br#"Digest realm="area, with \"quote\"", nonce="deadbeef", qop="auth""#.to_vec(),
        )])
        .expect("auth challenge");

        assert_eq!(challenge.source, "Server");
        assert_eq!(challenge.scheme, "digest");
        assert_eq!(challenge.realm, "area, with \"quote\"");
    }

    #[test]
    fn auth_challenge_parser_recognizes_proxy_and_falls_back_to_unsupported() {
        let challenge = extract_subresource_auth_challenge(&[(
            "proxy-authenticate".to_owned(),
            b"Bearer realm=\"proxy-token\"".to_vec(),
        )])
        .expect("proxy auth challenge");

        assert_eq!(challenge.source, "Proxy");
        assert_eq!(challenge.scheme, "bearer");
        assert_eq!(challenge.realm, "proxy-token");
    }

    #[test]
    fn auth_credentials_map_proxy_basic_to_proxy_header_and_digest_to_proxy_auth() {
        let basic = subresource_auth_credentials_for_challenge(
            &SubresourceAuthChallenge {
                source: "Proxy".to_owned(),
                scheme: "Basic".to_owned(),
                realm: "proxy".to_owned(),
            },
            "user",
            "pass",
        )
        .expect("basic credentials");
        assert_eq!(basic.target, SubresourceAuthTarget::ProxyHeader);
        assert_eq!(basic.scheme, SubresourceAuthScheme::Basic);

        let digest = subresource_auth_credentials_for_challenge(
            &SubresourceAuthChallenge {
                source: "Proxy".to_owned(),
                scheme: "digest".to_owned(),
                realm: "proxy".to_owned(),
            },
            "user",
            "pass",
        )
        .expect("digest credentials");
        assert_eq!(digest.target, SubresourceAuthTarget::Proxy);
        assert_eq!(digest.scheme, SubresourceAuthScheme::Digest);
    }
}
