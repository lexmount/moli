use moli_core::page::{
    Page, RendererMainDocumentCommit, RendererPageCreationArtifacts,
    RendererPendingDownloadActivation, RendererRuntimeRealmInfo,
};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use url::Url;

use crate::automation::FrontendProtocol;
use crate::conn::{CdpConnection, CdpSessionRoute, CommandOwnerScope, ResponseCommitReady};
use crate::domains::network::{
    CompletedDocumentProgressTransfer, CompletedDownloadProgressTransfer,
    CompletedMainDocumentNetworkEvents,
};

use super::browser_context::BrowserContext;

pub(crate) const NETWORK_ERROR_PAGE_URL: &str = "chrome-error://chromewebdata/";

#[derive(Clone, Debug)]
pub(crate) struct NetworkErrorPageNavigation {
    error_text: String,
    unreachable_url: Url,
}

impl NetworkErrorPageNavigation {
    pub(crate) fn new(error_text: String, unreachable_url: Url) -> Self {
        Self {
            error_text,
            unreachable_url,
        }
    }

    pub(crate) fn error_text(&self) -> &str {
        &self.error_text
    }

    pub(crate) fn unreachable_url(&self) -> &Url {
        &self.unreachable_url
    }
}

/// Security state inherited only by URLs such as `about:blank`.
///
/// Ordinary final URLs compute their own origin after redirects. Keeping this
/// source-Document fact separate avoids duplicating the navigation's frame,
/// loader, and timestamp inside `NavigationDispatchState`.
#[derive(Clone, Debug)]
pub(crate) struct NavigationSourceDocumentSecurityContext {
    security_origin: String,
    secure_context_type: String,
}

impl NavigationSourceDocumentSecurityContext {
    pub(crate) fn new(security_origin: String, secure_context_type: String) -> Self {
        Self {
            security_origin,
            secure_context_type,
        }
    }
}

impl Default for NavigationSourceDocumentSecurityContext {
    fn default() -> Self {
        Self::new("null".to_owned(), "Secure".to_owned())
    }
}

/// Main-frame protocol identity frozen when a cross-document navigation starts.
///
/// The final URL is intentionally resolved later, after redirects. Everything
/// else belongs to the navigation transaction and must not be rediscovered
/// from mutable target state after Fetch interception or background loading.
#[derive(Clone, Debug)]
pub(crate) struct RendererMainDocumentCommitSeed {
    frame_id: String,
    loader_id: String,
    timestamp: f64,
    inherited_security_origin: String,
    inherited_secure_context_type: String,
    browsing_context_group: Option<super::navigation::NavigationBrowsingContextGroup>,
    navigation_initiator: Option<moli_core::page::RendererNavigationInitiator>,
}

impl RendererMainDocumentCommitSeed {
    pub(crate) fn from_navigation(navigation: &NavigationDispatchState) -> Self {
        Self {
            frame_id: navigation.frame_id.clone(),
            loader_id: navigation.loader_id.clone(),
            timestamp: navigation.timestamp,
            browsing_context_group: None,
            navigation_initiator: navigation.navigation_initiator.clone(),
            inherited_security_origin: navigation
                .initial_document_environment
                .as_ref()
                .map(|environment| environment.origin().to_owned())
                .unwrap_or_else(|| navigation.source_document_security.security_origin.clone()),
            inherited_secure_context_type: navigation
                .initial_document_environment
                .as_ref()
                .map(|environment| environment.secure_context_type().to_owned())
                .unwrap_or_else(|| {
                    navigation
                        .source_document_security
                        .secure_context_type
                        .clone()
                }),
        }
    }

    /// Freezes the same renderer commit identity for a test navigation that
    /// starts from an already-installed target without creating a synthetic
    /// `NavigationDispatchState` or mutating the target's request counters.
    #[cfg(test)]
    pub(crate) fn from_navigation_fixture(
        frame_id: String,
        loader_id: String,
        timestamp: f64,
    ) -> Self {
        let source_document_security = NavigationSourceDocumentSecurityContext::default();
        Self {
            frame_id,
            loader_id,
            timestamp,
            inherited_security_origin: source_document_security.security_origin,
            inherited_secure_context_type: source_document_security.secure_context_type,
            browsing_context_group: None,
            navigation_initiator: None,
        }
    }

    pub(crate) fn with_browsing_context_group(
        mut self,
        group: Option<super::navigation::NavigationBrowsingContextGroup>,
    ) -> Self {
        self.browsing_context_group = group;
        self
    }

    pub(crate) fn resolve(
        &self,
        final_url: &Url,
        network_error_page: Option<&NetworkErrorPageNavigation>,
    ) -> RendererMainDocumentCommit {
        let inherits_initial_origin = moli_url::is_about_blank(final_url);
        let security_origin = if network_error_page.is_some() {
            "://".to_owned()
        } else if inherits_initial_origin {
            self.inherited_security_origin.clone()
        } else {
            moli_url::origin_ascii_serialization(final_url)
        };
        let secure_context_type = if network_error_page.is_some() {
            "InsecureScheme".to_owned()
        } else if inherits_initial_origin {
            self.inherited_secure_context_type.clone()
        } else if moli_url::is_potentially_trustworthy_url(final_url) {
            "Secure".to_owned()
        } else {
            "InsecureScheme".to_owned()
        };
        RendererMainDocumentCommit {
            frame_id: self.frame_id.clone(),
            loader_id: self.loader_id.clone(),
            url: final_url.as_str().to_owned(),
            unreachable_url: network_error_page
                .map(|error_page| error_page.unreachable_url().as_str().to_owned()),
            security_origin,
            secure_context_type,
            document_referrer: self
                .navigation_initiator
                .as_ref()
                .map(|initiator| initiator.document_referrer(final_url)),
            navigation_policy: self
                .navigation_initiator
                .as_ref()
                .and_then(|initiator| initiator.document_policy(final_url)),
            timestamp: self.timestamp,
            session_history_position: None,
            browsing_context_group: self
                .browsing_context_group
                .as_ref()
                .map(|group| group.resolve(final_url)),
        }
    }
}

pub(crate) use moli_core::download::DownloadBody as CompletedDownloadBody;

#[derive(Debug)]
pub(crate) struct CompletedDownloadBodyArtifact {
    body: CompletedDownloadBody,
    response_headers: Vec<(String, Vec<u8>)>,
}

impl CompletedDownloadBodyArtifact {
    pub(crate) fn from_body(
        body: CompletedDownloadBody,
        response_headers: Vec<(String, Vec<u8>)>,
    ) -> Self {
        Self {
            body,
            response_headers,
        }
    }

    pub(crate) fn into_parts(self) -> (CompletedDownloadBody, Vec<(String, Vec<u8>)>) {
        (self.body, self.response_headers)
    }
}

#[derive(Debug)]
pub struct LoadedNavigation<PageValue = Page> {
    pub page: PageValue,
    pub pending_download: Option<RendererPendingDownloadActivation>,
    pub page_creation_artifacts: RendererPageCreationArtifacts,
    pub requested_url: Url,
    pub final_url: Url,
    pub request_method: String,
    pub request_headers: moli_fetch::RequestHeaders,
    pub response_status: u16,
    pub response_headers: Vec<(String, Vec<u8>)>,
    pub response_from_cache: bool,
    pub initial_runtime_realms: Vec<RendererRuntimeRealmInfo>,
    pub renderer_output_predecessor: Option<moli_core::RendererOutputFence>,
    pub(crate) main_document_commit: Option<Arc<RendererMainDocumentCommit>>,
    pub(crate) document_progress_transfer: CompletedDocumentProgressTransfer,
    pub(crate) network_error_page: Option<NetworkErrorPageNavigation>,
}

impl LoadedNavigation {
    #[cfg(test)]
    pub(crate) fn response_body(&self) -> String {
        self.document_progress_transfer
            .body()
            .materialize_lossy_string()
            .expect("test navigation body should be readable")
    }

    #[cfg(test)]
    pub(crate) fn completed_body_network_events(
        &self,
    ) -> &crate::domains::network::CompletedMainDocumentNetworkEvents {
        self.document_progress_transfer
            .completed_body_network_events()
            .expect("navigation uses streaming body network events")
    }
}

#[derive(Debug)]
pub struct DownloadNavigation {
    pub final_url: Url,
    pub(crate) progress_transfer: CompletedDownloadProgressTransfer,
}

#[derive(Debug)]
/// A 204/205 response retains the current Document and aborts the navigation.
pub struct NoContentNavigation {
    pub(crate) final_url: Url,
    pub(crate) network_events: CompletedMainDocumentNetworkEvents,
}

#[derive(Debug)]
pub enum NavigationLoadOutcome {
    ResponseCommitReady(Box<ResponseCommitReady>),
    Download(Box<DownloadNavigation>),
    NoContent(Box<NoContentNavigation>),
    NetworkFailure(String),
}

impl NavigationLoadOutcome {
    pub(crate) fn response_commit_ready(navigation: ResponseCommitReady) -> Self {
        Self::ResponseCommitReady(Box::new(navigation))
    }

    pub(crate) fn download(navigation: DownloadNavigation) -> Self {
        Self::Download(Box::new(navigation))
    }

    pub(crate) fn network_failure(error_text: String) -> Self {
        Self::NetworkFailure(error_text)
    }
}

#[derive(Debug, Clone)]
pub(crate) enum NavigationResultProjection {
    Cdp(Value),
    WebDriverClassic(Value),
    WebDriverBidi(Value),
    Automation {
        protocol: FrontendProtocol,
        payload: Value,
        result: crate::domains::page::AutomationNavigationResult,
    },
}

impl NavigationResultProjection {
    pub(crate) fn automation_result(
        &self,
    ) -> Option<&crate::domains::page::AutomationNavigationResult> {
        match self {
            Self::Automation { result, .. } => Some(result),
            _ => None,
        }
    }

    pub(crate) fn with_payload(mut self, payload: Value) -> Self {
        *self.payload_mut() = payload;
        self
    }

    pub(crate) fn new(protocol: FrontendProtocol, payload: Value) -> Self {
        match protocol {
            FrontendProtocol::Cdp => Self::Cdp(payload),
            FrontendProtocol::WebDriverClassic => Self::WebDriverClassic(payload),
            FrontendProtocol::WebDriverBidi => Self::WebDriverBidi(payload),
        }
    }

    pub(crate) fn protocol(&self) -> FrontendProtocol {
        match self {
            Self::Cdp(_) => FrontendProtocol::Cdp,
            Self::WebDriverClassic(_) => FrontendProtocol::WebDriverClassic,
            Self::WebDriverBidi(_) => FrontendProtocol::WebDriverBidi,
            Self::Automation { protocol, .. } => *protocol,
        }
    }

    pub(crate) fn payload(&self) -> &Value {
        match self {
            Self::Cdp(payload)
            | Self::WebDriverClassic(payload)
            | Self::WebDriverBidi(payload)
            | Self::Automation { payload, .. } => payload,
        }
    }

    pub(crate) fn payload_mut(&mut self) -> &mut Value {
        match self {
            Self::Cdp(payload)
            | Self::WebDriverClassic(payload)
            | Self::WebDriverBidi(payload)
            | Self::Automation { payload, .. } => payload,
        }
    }

    pub(crate) fn into_payload(self) -> Value {
        match self {
            Self::Cdp(payload)
            | Self::WebDriverClassic(payload)
            | Self::WebDriverBidi(payload)
            | Self::Automation { payload, .. } => payload,
        }
    }
}

/// The explicit Page target admitted to load and commit the navigation.
#[derive(Debug, Clone)]
pub(crate) struct NavigationTargetOwner(CommandOwnerScope);

impl NavigationTargetOwner {
    pub(crate) fn for_target(
        browser_context_id: impl Into<String>,
        target_id: impl Into<String>,
    ) -> Self {
        Self(CommandOwnerScope::for_route(CdpSessionRoute::PageTarget {
            browser_context_id: browser_context_id.into(),
            target_id: target_id.into(),
            session_key: moli_page_types::DevToolsSessionKey::Primary,
        }))
    }

    pub(crate) fn capture(conn: &CdpConnection, source: &CommandOwnerScope) -> Option<Self> {
        let (browser_context_id, target_id) = conn.target_owner_identity_for_owner(source)?;
        Some(Self::for_target(browser_context_id, target_id?))
    }

    pub(crate) fn scope(&self) -> &CommandOwnerScope {
        &self.0
    }
}

#[derive(Debug, Clone)]
pub(crate) struct NavigationReplyTarget {
    pub(crate) command_id: u64,
    pub(crate) session_id: Option<String>,
}

impl NavigationReplyTarget {
    pub(crate) fn new(command_id: u64, session_id: Option<&str>) -> Self {
        Self {
            command_id,
            session_id: session_id.map(str::to_owned),
        }
    }
}

#[derive(Debug, Clone)]
pub struct NavigationDispatchState {
    pub(crate) blob_resource: Option<moli_core::page::RendererBlobUrlResource>,
    pub(crate) web_mcp_invocation: Option<moli_page_types::RendererWebMcpNavigation>,
    pub(crate) navigation_initiator: Option<moli_core::page::RendererNavigationInitiator>,
    pub(crate) initial_document_environment:
        Option<moli_core::page::RendererCapturedDocumentEnvironment>,
    pub(crate) auxiliary_document_response:
        Option<moli_core::page::RendererAuxiliaryDocumentResponse>,
    pub(crate) redirect_chain: Vec<moli_fetch::RedirectInfo>,
    pub(crate) redirect_headers: Option<moli_fetch::RequestHeaders>,
    pub(crate) reply_to: Option<NavigationReplyTarget>,
    pub(crate) target_owner: NavigationTargetOwner,
    pub(crate) result_projection: NavigationResultProjection,
    pub frame_id: String,
    pub request_id: Option<String>,
    pub loader_id: String,
    pub request_announced: bool,
    /// Completed hops with ExtraInfo and the next request already published.
    pub(crate) announced_redirects: usize,
    pub requested_url: Url,
    pub request_method: String,
    /// Text projection used by CDP request events and Fetch interception.
    pub request_body: Option<String>,
    /// Authoritative bytes used for transport. This differs from the text
    /// projection for multipart form data containing binary file payloads.
    pub request_body_bytes: Option<bytes::Bytes>,
    pub request_headers: moli_fetch::RequestHeaders,
    pub request_load_policy: NavigationRequestLoadPolicy,
    pub(crate) navigation_history: Option<moli_core::RendererNavigationHistoryRequest>,
    pub timestamp: f64,
    pub(crate) source_document_security: NavigationSourceDocumentSecurityContext,
}

impl NavigationDispatchState {
    pub(crate) fn owner(&self) -> &CommandOwnerScope {
        self.target_owner.scope()
    }

    pub(crate) fn reply_command_id(&self) -> Option<u64> {
        self.reply_to.as_ref().map(|reply| reply.command_id)
    }

    pub(crate) fn reply_session_id(&self) -> Option<&str> {
        self.reply_to.as_ref()?.session_id.as_deref()
    }

    pub(crate) fn update_request_snapshot(&mut self, request: &moli_fetch::Request) {
        self.requested_url.clone_from(&request.url);
        self.request_method.clone_from(&request.method);
        self.request_headers.clone_from(&request.request_headers);
        self.request_body_bytes = request.body.clone();
        self.request_body = request.body_text().map(|text| text.into_owned());
        self.redirect_headers = request.redirect_headers().cloned();
    }

    pub(crate) fn clone_request_body_bytes(&self) -> Option<bytes::Bytes> {
        self.request_body_bytes
            .clone()
            .or_else(|| self.request_body.clone().map(bytes::Bytes::from))
    }

    pub(crate) fn set_request_body_bytes(&mut self, body: bytes::Bytes) {
        self.request_body = Some(String::from_utf8_lossy(&body).into_owned());
        self.request_body_bytes = Some(body);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NavigationRequestLoadPolicy {
    #[default]
    DocumentInitiated,
    BrowserInitiated,
    Reload,
    DocumentInitiatedReload,
}

impl NavigationRequestLoadPolicy {
    pub(crate) fn local_file_access(
        self,
        policy: moli_fetch::LocalFilePolicy,
        initiator: Option<&moli_core::page::RendererNavigationInitiator>,
    ) -> moli_fetch::LocalFileNavigationAccess {
        use moli_fetch::LocalFileNavigationAccess;
        if !policy.blocks_host_file_access()
            && (matches!(self, Self::BrowserInitiated | Self::Reload)
                || initiator.is_some_and(|source| source.allows_local_file_navigation()))
        {
            LocalFileNavigationAccess::BrowserGranted
        } else {
            LocalFileNavigationAccess::Denied
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetInfo<'a> {
    pub target_id: &'a str,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub title: String,
    pub url: &'a str,
    pub attached: bool,
    pub can_access_opener: bool,
    pub browser_context_id: &'a str,
}

impl<'a> TargetInfo<'a> {
    pub fn from_bc(bc: &'a BrowserContext, target_id: &'a str, attached: bool) -> Self {
        Self {
            target_id,
            kind: "page",
            title: bc
                .active_page_target()
                .document
                .title()
                .map(str::to_owned)
                .or_else(|| {
                    bc.active_page_target()
                        .runtime_slot
                        .loaded_page()
                        .map(|page| page.document_title())
                })
                .unwrap_or_default(),
            url: bc.active_page_target().visible_url(),
            attached,
            can_access_opener: false,
            browser_context_id: &bc.id,
        }
    }
}
