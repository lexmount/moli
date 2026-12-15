use anyhow::Result;

use anyhow::Context;
use std::collections::{HashMap, VecDeque};
use std::str::FromStr;
use std::sync::Arc;
use url::Url;

use super::{
    CapturedBody, CapturedBodyWriter, CdpConnection, DocumentNavigationToken,
    NavigationDispatchState,
};
use crate::automation::{DevToolsNetworkInterceptId, DevToolsNetworkResourceType};
use crate::domains::fetch::PreparedFetchNavigationResponse;
use crate::domains::network::MainDocumentBodyProgressSource;
use moli_cookie_jar::StoredCookieQueryReport;
use moli_core::network::NavigationMainResource;
use moli_core::page::{
    SubresourceInterceptionClasses, SubresourceNetworkRequestHandle, SubresourceResourceType,
};
use moli_fetch::{
    InterceptedResponseKind, NetworkFetchResult, NetworkObservationJournal, RawResponse,
    RedirectSource, RequestHeaderOverride, RequestOverrides, ResponseHead, StreamingRawResponse,
    url_pattern_matches,
};
use moli_page_types::SubresourceRequestData;

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::EnumString, strum::IntoStaticStr)]
pub enum FetchRequestStage {
    Request,
    Response,
}

impl FetchRequestStage {
    pub fn parse(value: &str) -> Option<Self> {
        Self::from_str(value).ok()
    }

    pub fn label(self) -> &'static str {
        self.into()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchInterceptionPattern {
    pub url_pattern: String,
    pub resource_type_filter: Option<FetchResourceTypeFilter>,
    pub request_stage: FetchRequestStage,
}

impl FetchInterceptionPattern {
    pub fn matches_request(&self, resource_type: DevToolsNetworkResourceType, url: &Url) -> bool {
        resource_type != DevToolsNetworkResourceType::WebSocket
            && self
                .resource_type_filter
                .is_none_or(|filter| filter.matches_resource_type(resource_type))
            && url_pattern_matches(&self.url_pattern, url.as_str())
    }
}

#[cfg(test)]
pub fn matching_fetch_pattern<'a>(
    patterns: &'a [FetchInterceptionPattern],
    resource_type: DevToolsNetworkResourceType,
    url: &Url,
) -> Option<&'a FetchInterceptionPattern> {
    patterns
        .iter()
        .find(|pattern| pattern.matches_request(resource_type, url))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::EnumString, strum::IntoStaticStr)]
pub enum FetchResourceTypeFilter {
    Document,
    Script,
    Stylesheet,
    Image,
    Media,
    Font,
    TextTrack,
    Fetch,
    EventSource,
    #[strum(serialize = "XHR")]
    Xhr,
    Ping,
    #[strum(serialize = "CSPViolationReport")]
    CspViolationReport,
    WebSocket,
    Other,
}

impl FetchResourceTypeFilter {
    pub fn parse(value: &str) -> Option<Self> {
        Self::from_str(value).ok()
    }

    pub fn label(self) -> &'static str {
        self.into()
    }

    pub fn matches_resource_type(self, resource_type: DevToolsNetworkResourceType) -> bool {
        match self {
            Self::Fetch | Self::EventSource | Self::Xhr => {
                matches!(
                    resource_type,
                    DevToolsNetworkResourceType::Fetch
                        | DevToolsNetworkResourceType::EventSource
                        | DevToolsNetworkResourceType::Xhr
                )
            }
            Self::Document => resource_type == DevToolsNetworkResourceType::Document,
            Self::Script => resource_type == DevToolsNetworkResourceType::Script,
            Self::Stylesheet => resource_type == DevToolsNetworkResourceType::Stylesheet,
            Self::Image => resource_type == DevToolsNetworkResourceType::Image,
            Self::Media => matches!(
                resource_type,
                DevToolsNetworkResourceType::Media | DevToolsNetworkResourceType::TextTrack
            ),
            Self::Font => resource_type == DevToolsNetworkResourceType::Font,
            Self::TextTrack => resource_type == DevToolsNetworkResourceType::TextTrack,
            Self::Ping => resource_type == DevToolsNetworkResourceType::Ping,
            Self::CspViolationReport => {
                resource_type == DevToolsNetworkResourceType::CspViolationReport
            }
            Self::WebSocket => resource_type == DevToolsNetworkResourceType::WebSocket,
            Self::Other => resource_type == DevToolsNetworkResourceType::Other,
        }
    }

    /// Renderer classes routed by this filter. An empty set marks filters
    /// whose Fetch.enable interception path is not implemented yet.
    pub const fn interception_classes(self) -> SubresourceInterceptionClasses {
        match self {
            Self::Stylesheet => SubresourceInterceptionClasses::STYLESHEET,
            Self::TextTrack => SubresourceInterceptionClasses::NONE,
            Self::Media => SubresourceInterceptionClasses::MEDIA,
            Self::Font => SubresourceInterceptionClasses::FONT,
            // Top-level navigations pause in the protocol; child frame
            // navigations pause in the renderer like subresources.
            Self::Document => SubresourceInterceptionClasses::DOCUMENT,
            Self::Script => SubresourceInterceptionClasses::SCRIPT,
            Self::Image => SubresourceInterceptionClasses::IMAGE,
            Self::Fetch | Self::EventSource | Self::Xhr => {
                SubresourceInterceptionClasses::FETCH_LIKE
            }
            Self::Ping => SubresourceInterceptionClasses::PING,
            Self::CspViolationReport => SubresourceInterceptionClasses::CSP_VIOLATION_REPORT,
            Self::WebSocket => SubresourceInterceptionClasses::NONE,
            Self::Other => SubresourceInterceptionClasses::OTHER,
        }
    }
}

pub fn fetch_subresource_interception_config_for_patterns(
    fetch_enabled: bool,
    patterns: &[FetchInterceptionPattern],
) -> SubresourceInterceptionClasses {
    if !fetch_enabled {
        return SubresourceInterceptionClasses::NONE;
    }
    if patterns.is_empty() {
        // WebSocket handshakes use Network.webSocket* events and are not
        // intercepted by Fetch, including an unfiltered Fetch.enable.
        return SubresourceInterceptionClasses::ALL
            .difference(SubresourceInterceptionClasses::WEBSOCKET);
    }

    // Type-less patterns route HTTP classes; typed patterns contribute only
    // their supported classes. URL and stage matching stay in the protocol.
    patterns
        .iter()
        .map(|pattern| {
            pattern.resource_type_filter.map_or(
                SubresourceInterceptionClasses::ALL
                    .difference(SubresourceInterceptionClasses::WEBSOCKET),
                FetchResourceTypeFilter::interception_classes,
            )
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingSubresourceFetchOwnerKind {
    Fetch,
    NetworkOrBidi,
}

impl PendingSubresourceFetchOwnerKind {
    pub(crate) fn drains_on_fetch_disable(self) -> bool {
        matches!(self, Self::Fetch)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FetchResponseStageRegistration {
    Fetch {
        session_id: Option<String>,
        lifetime: super::CommandWaitLifetime,
    },
    NetworkOrBidi {
        session_id: Option<String>,
        intercepts: Vec<DevToolsNetworkInterceptId>,
    },
}

impl FetchResponseStageRegistration {
    pub(crate) fn session_id(&self) -> Option<&str> {
        match self {
            Self::Fetch { session_id, .. } | Self::NetworkOrBidi { session_id, .. } => {
                session_id.as_deref()
            }
        }
    }

    pub(crate) fn owner_kind(&self) -> PendingSubresourceFetchOwnerKind {
        match self {
            Self::Fetch { .. } => PendingSubresourceFetchOwnerKind::Fetch,
            Self::NetworkOrBidi { .. } => PendingSubresourceFetchOwnerKind::NetworkOrBidi,
        }
    }

    pub(crate) fn blocked_intercepts(&self) -> &[DevToolsNetworkInterceptId] {
        match self {
            Self::Fetch { .. } => &[],
            Self::NetworkOrBidi { intercepts, .. } => intercepts,
        }
    }

    pub(crate) fn retain_active(
        &mut self,
        snapshot: &super::TargetFetchSubresourceInterceptionSnapshot,
    ) -> bool {
        match self {
            Self::Fetch { lifetime, .. } => lifetime.is_active(),
            Self::NetworkOrBidi {
                session_id,
                intercepts,
            } => {
                intercepts.retain(|id| {
                    snapshot.network_intercept_is_registered(id, session_id.as_deref())
                });
                !intercepts.is_empty()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FetchResponseHandler {
    pub(crate) registration: FetchResponseStageRegistration,
    pub(crate) request_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FetchResponseDecision {
    pub(crate) handler: FetchResponseHandler,
    pub(crate) intercept_response: Option<bool>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct FetchResponseChain {
    pub(crate) remaining: VecDeque<FetchResponseHandler>,
    pub(crate) status: Option<u16>,
    pub(crate) headers: Option<Vec<(String, Vec<u8>)>>,
    // Reading the stream to EOF does not restore permission to continue the original body.
    pub(crate) body_taken_as_stream: bool,
    pub(crate) replacement: Option<CapturedBody>,
}

impl FetchResponseChain {
    pub(crate) fn retain_active(
        &mut self,
        snapshot: &super::TargetFetchSubresourceInterceptionSnapshot,
    ) {
        self.remaining
            .retain_mut(|handler| handler.registration.retain_active(snapshot));
    }

    pub(crate) fn next_handler(
        &mut self,
        snapshot: &super::TargetFetchSubresourceInterceptionSnapshot,
    ) -> Option<FetchResponseHandler> {
        self.retain_active(snapshot);
        self.remaining.pop_front()
    }

    pub(crate) fn override_head(
        &mut self,
        status: Option<u16>,
        headers: Option<Vec<(String, Vec<u8>)>>,
    ) {
        self.status = status.or(self.status);
        if headers.is_some() {
            self.headers = headers;
        }
    }

    fn fulfill(
        &mut self,
        status: u16,
        headers: Vec<(String, Vec<u8>)>,
        body: Option<CapturedBody>,
    ) {
        if let Some(body) = body {
            self.body_taken_as_stream = false;
            self.replacement = Some(body);
        }
        self.override_head(Some(status), Some(headers));
    }
}

#[derive(Debug)]
pub struct PendingFetchNavigation {
    pub(crate) reserved_service_worker_client:
        Option<moli_core::runtime::RendererReservedServiceWorkerClient>,
    pub(crate) interception: Option<moli_core::network::NavigationInterception>,
    pub(crate) remaining_request_stages: Vec<PendingSubresourceFetchRequestStage>,
    pub(crate) redirected_request_id: Option<String>,
    pub(crate) url_overridden: bool,
    /// Authentication restart budget for this logical navigation, independent of pause IDs.
    pub(crate) auth_retry_budget: moli_fetch::AuthRetryBudget,
    pub fetch_request_id: String,
    pub interception_session_id: Option<String>,
    pub(crate) document_navigation_token: Option<DocumentNavigationToken>,
    pub navigation: NavigationDispatchState,
    pub(crate) request_cookie_report: Option<StoredCookieQueryReport>,
    pub(crate) response_stage_decisions: Vec<FetchResponseDecision>,
}

impl PendingFetchNavigation {
    pub(crate) fn apply_request_overrides(
        &mut self,
        url: Option<Url>,
        method: Option<String>,
        body: Option<bytes::Bytes>,
        headers: Option<moli_fetch::RequestHeaders>,
        temporary_headers: bool,
    ) {
        if url.is_none() && method.is_none() && body.is_none() && headers.is_none() {
            return;
        }
        self.url_overridden |= url.is_some();
        if let Some(executor) = self.interception.as_mut() {
            let request = executor.request_mut();
            let headers = headers.map(|headers| {
                if temporary_headers {
                    RequestHeaderOverride::CurrentRequest {
                        headers,
                        redirect_headers: request.redirect_headers().cloned(),
                    }
                } else {
                    RequestHeaderOverride::RedirectChain(headers)
                }
            });
            RequestOverrides {
                url,
                method,
                body: body.map(Some),
                headers,
            }
            .apply(request);
            self.navigation.update_request_snapshot(request);
            if let Some(hop) = self.navigation.redirect_chain.last_mut() {
                // A later handler can fulfill this hop without reaching the network.
                // Keep the synthetic response and the live request on the same
                // dispatch snapshot, using the referrer state of this redirect.
                hop.dispatched_request = Some(
                    request.capture_dispatched_request(request.request_headers.to_byte_strings()),
                );
                request.observe_redirect_requests(&self.navigation.redirect_chain);
            }
            return;
        }

        let navigation = &mut self.navigation;
        if let Some(url) = url {
            navigation.requested_url = url;
        }
        if let Some(method) = method {
            navigation.request_method = method;
        }
        if let Some(body) = body {
            navigation.set_request_body_bytes(body);
        }
        if let Some(headers) = headers {
            let previous = std::mem::replace(&mut navigation.request_headers, headers);
            if temporary_headers {
                navigation.redirect_headers.get_or_insert(previous);
            } else {
                navigation.redirect_headers = None;
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct PendingFetchAuthNavigation {
    pub(crate) auth_retry_budget: moli_fetch::AuthRetryBudget,
    pub owner_session_id: Option<String>,
    // Auth can chain across CDP and BiDi sessions. Keep the current auth action
    // identity separate from the original Fetch response-stage identity.
    pub action_session_id: Option<String>,
    pub interception_session_id: Option<String>,
    pub owner_kind: PendingSubresourceFetchOwnerKind,
    // The public auth request id advances with each chained pause; the
    // response stage must retain the id announced by the original request.
    pub fetch_request_id: String,
    pub response_stage_request_id: String,
    pub(crate) document_navigation_token: Option<DocumentNavigationToken>,
    pub navigation: NavigationDispatchState,
    pub request_cookie_report: Option<StoredCookieQueryReport>,
    pub auth_response: Arc<NetworkFetchResult<RawResponse>>,
    pub challenge: FetchAuthChallenge,
    pub(crate) response_stage_decisions: Vec<FetchResponseDecision>,
    pub auth_stage_chain: Option<Box<PendingSubresourceFetchAuthStageChain>>,
}

impl PendingFetchAuthNavigation {
    #[cfg(test)]
    pub(crate) fn test_auth_response(url: Url) -> Arc<NetworkFetchResult<RawResponse>> {
        Arc::new(NetworkFetchResult::without_request_observation(
            RawResponse::from_head_and_body(
                ResponseHead {
                    status_text: None,
                    final_url: url,
                    status: 401,
                    headers: vec![(
                        "WWW-Authenticate".to_owned(),
                        b"Basic realm=\"test\"".to_vec(),
                    )],
                    request_cookie_report: None,
                    cookie_set_reports: Vec::new(),
                    redirected: false,
                    redirect_chain: Vec::new(),
                    from_cache: false,
                    cache_state: Default::default(),
                    network_metadata: Default::default(),
                },
                b"auth required".to_vec(),
            ),
        ))
    }

    pub fn pop_next_auth_required_pause(&mut self) -> Option<PendingSubresourceFetchAuthStage> {
        let chain = self.auth_stage_chain.as_mut()?;
        let next = chain.remaining_sessions.first().cloned()?;
        chain.remaining_sessions.remove(0);
        Some(next)
    }

    pub fn auth_stage_pause_state(&self) -> Option<&PendingSubresourceFetchAuthStageChain> {
        self.auth_stage_chain.as_deref()
    }
}

/// Protocol keeps navigation ownership even while a task exclusively reads the body.
#[derive(Debug)]
pub struct PausedDocumentTransfer {
    pending: PendingFetchNavigation,
    response_source: Option<RedirectSource>,
    interception_owner_kind: PendingSubresourceFetchOwnerKind,
    pub(crate) response_chain: FetchResponseChain,
    state: PausedDocumentTransferState,
}

#[derive(Debug)]
enum PausedDocumentTransferState {
    Available(PausedDocumentBody),
    Reading(InFlightDocumentBodyRead),
}

#[derive(Debug)]
enum PausedDocumentBody {
    Pending(Box<DocumentBodySource>),
    ActiveBodyStream {
        handle: String,
        stream: Box<ActiveDocumentBodyStreamState>,
    },
}

/// Dropping a request must also cancel a body that is temporarily owned by a task.
#[derive(Debug)]
struct InFlightDocumentBodyRead {
    id: u64,
    handle: Option<String>,
    cancellation: Option<moli_fetch::FetchCancelHandle>,
    resume_after_read: bool,
}

impl Drop for InFlightDocumentBodyRead {
    fn drop(&mut self) {
        if let Some(cancellation) = &self.cancellation {
            cancellation.cancel();
        }
    }
}

#[derive(Debug)]
struct ActiveDocumentBodyStreamState {
    requested_url: Url,
    request_method: String,
    request_headers: moli_fetch::RequestHeaders,
    response: StreamingRawResponse,
    network_observation_journal: NetworkObservationJournal,
    body_progress_source: MainDocumentBodyProgressSource,
    captured_body: CapturedBodyWriter,
    unread_body: Vec<u8>,
    offset: usize,
    finished: bool,
}

#[derive(Debug, Default)]
pub struct PausedDocumentTransfers {
    transfers: HashMap<String, PausedDocumentTransfer>,
    body_stream_handles: HashMap<String, String>,
    next_read_id: u64,
}

#[derive(Debug, thiserror::Error)]
#[error("failed to materialize captured response body")]
struct CapturedResponseBodyMaterializationFailed;

#[derive(Debug, thiserror::Error)]
#[error("failed to capture streaming document body")]
struct StreamingDocumentBodyCaptureFailed;

/// Carries only response data, never a navigation or its terminal reply.
#[derive(Debug)]
pub(crate) struct PendingDocumentBodyRead {
    request_id: String,
    id: u64,
    body: PausedDocumentBody,
}

#[derive(Debug)]
pub(crate) struct CompletedDocumentBodyRead<T> {
    request_id: String,
    id: u64,
    body: PausedDocumentBody,
    result: Result<T>,
}

pub(crate) struct FinishedDocumentBodyRead<T> {
    pub(crate) result: Result<T>,
    pub(crate) released: Option<PausedDocumentTransfer>,
}

impl<T: Send + 'static> CompletedDocumentBodyRead<T> {
    pub(crate) async fn map_result_in_worker<U: Send + 'static>(
        self,
        operation: impl FnOnce(T) -> Result<U> + Send + 'static,
    ) -> CompletedDocumentBodyRead<U> {
        let result = match self.result {
            Ok(value) => super::run_body_storage_work(move || operation(value)).await,
            Err(error) => Err(error),
        };
        CompletedDocumentBodyRead {
            request_id: self.request_id,
            id: self.id,
            body: self.body,
            result,
        }
    }
}

#[cfg(test)]
impl<T> CompletedDocumentBodyRead<T> {
    pub(crate) fn result(&self) -> &Result<T> {
        &self.result
    }
}

impl PausedDocumentTransfers {
    pub(crate) fn is_empty(&self) -> bool {
        self.transfers.is_empty() && self.body_stream_handles.is_empty()
    }

    pub(crate) fn contains_request(&self, request_id: &str) -> bool {
        self.transfers.contains_key(request_id)
    }

    pub(crate) fn matches_action_session(
        &self,
        request_id: &str,
        session_id: Option<&str>,
    ) -> bool {
        self.transfers
            .get(request_id)
            .is_some_and(|transfer| transfer.matches_action_session(session_id))
    }

    pub(crate) fn get(&self, request_id: &str) -> Option<&PausedDocumentTransfer> {
        self.transfers.get(request_id)
    }

    #[cfg(test)]
    pub(crate) fn active_body_stream_request_id(&self, handle: &str) -> Option<&str> {
        self.body_stream_handles.get(handle).map(String::as_str)
    }

    pub(crate) fn clear(&mut self) {
        self.transfers.clear();
        self.body_stream_handles.clear();
    }

    pub(crate) fn drain_pending_transfers(&mut self) -> Vec<PausedDocumentTransfer> {
        self.body_stream_handles.clear();
        std::mem::take(&mut self.transfers).into_values().collect()
    }

    pub(crate) fn drain_superseded(
        &mut self,
        current: &DocumentNavigationToken,
    ) -> Vec<PausedDocumentTransfer> {
        let request_ids = self
            .transfers
            .iter()
            .filter(|(_, transfer)| transfer.navigation_token() != Some(current))
            .map(|(request_id, _)| request_id.clone())
            .collect::<Vec<_>>();
        request_ids
            .into_iter()
            .filter_map(|id| self.take(&id))
            .collect()
    }

    pub(crate) fn drain_pending_transfers_for_session(
        &mut self,
        session_id: Option<&str>,
    ) -> Vec<PausedDocumentTransfer> {
        let request_ids = self
            .transfers
            .iter_mut()
            .filter_map(|(request_id, transfer)| {
                if transfer.interception_owner_kind.drains_on_fetch_disable()
                    && transfer.matches_action_session(session_id)
                    && !transfer.release_handler_during_body_read()
                {
                    Some(request_id.clone())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        request_ids
            .into_iter()
            .filter_map(|id| self.take(&id))
            .collect()
    }

    pub(crate) fn drop_active_body_streams(&mut self) -> Vec<String> {
        let mut dropped_request_ids = Vec::new();
        self.transfers.retain(|request_id, transfer| {
            let keep = !matches!(
                transfer.state,
                PausedDocumentTransferState::Available(PausedDocumentBody::ActiveBodyStream { .. })
            );
            if !keep {
                dropped_request_ids.push(request_id.clone());
            }
            keep
        });
        self.body_stream_handles
            .retain(|_, request_id| self.transfers.contains_key(request_id));
        dropped_request_ids
    }

    pub(crate) fn take(&mut self, request_id: &str) -> Option<PausedDocumentTransfer> {
        let transfer = self.transfers.remove(request_id)?;
        self.clear_body_stream_handle_owner(request_id);
        Some(transfer)
    }

    /// Continuing, opening, or replacing a response requires its body to be available.
    pub(crate) fn take_available(&mut self, request_id: &str) -> Option<PausedDocumentTransfer> {
        if matches!(
            self.transfers.get(request_id)?.state,
            PausedDocumentTransferState::Reading(_)
        ) {
            return None;
        }
        self.take(request_id)
    }

    pub(crate) fn register(&mut self, request_id: String, transfer: PausedDocumentTransfer) {
        self.clear_body_stream_handle_owner(&request_id);
        if let Some(handle) = transfer.active_body_stream_handle() {
            self.body_stream_handles
                .insert(handle.to_owned(), request_id.clone());
        }
        self.transfers.insert(request_id, transfer);
    }

    #[cfg(test)]
    pub(crate) fn register_pending_navigation(
        &mut self,
        request_id: String,
        document_navigation_token: Option<DocumentNavigationToken>,
        navigation: NavigationDispatchState,
        interception_session_id: Option<String>,
        body: DocumentBodySource,
    ) {
        self.register(
            request_id.clone(),
            PausedDocumentTransfer::pending_for_test(
                request_id,
                document_navigation_token,
                navigation,
                interception_session_id,
                body,
            ),
        );
    }

    pub(crate) fn take_body_stream_by_handle(
        &mut self,
        handle: &str,
    ) -> Option<(String, PausedDocumentTransfer)> {
        let request_id = self.body_stream_handles.get(handle)?.clone();
        self.take_available(&request_id)
            .map(|transfer| (request_id, transfer))
    }

    pub(crate) fn start_body_materialization(
        &mut self,
        request_id: &str,
    ) -> Option<PendingDocumentBodyRead> {
        if self
            .transfers
            .get(request_id)?
            .response_chain
            .body_taken_as_stream
        {
            return None;
        }
        self.start_body_read(request_id)
    }

    fn start_body_read(&mut self, request_id: &str) -> Option<PendingDocumentBodyRead> {
        let transfer = self.transfers.get_mut(request_id)?;
        let PausedDocumentTransferState::Available(body) = &transfer.state else {
            return None;
        };
        let cancellation = match body {
            PausedDocumentBody::Pending(body) => match body.as_ref() {
                DocumentBodySource::StreamingRaw { response, .. } => {
                    Some(response.cancellation_handle())
                }
                _ => None,
            },
            PausedDocumentBody::ActiveBodyStream { stream, .. } => {
                Some(stream.response.cancellation_handle())
            }
        };
        let id = self.next_read_id;
        self.next_read_id = id.checked_add(1).expect("body read id exhausted");
        let reading = InFlightDocumentBodyRead {
            id,
            handle: transfer.active_body_stream_handle().map(str::to_owned),
            cancellation,
            resume_after_read: false,
        };
        let PausedDocumentTransferState::Available(body) = std::mem::replace(
            &mut transfer.state,
            PausedDocumentTransferState::Reading(reading),
        ) else {
            unreachable!("the response body was checked before starting its read")
        };
        Some(PendingDocumentBodyRead {
            request_id: request_id.to_owned(),
            id,
            body,
        })
    }

    /// A completion can update only the exact read that still owns this record.
    /// Removal, cancellation, or replacement of the record is final.
    pub(crate) fn finish_body_read<T>(
        &mut self,
        completed: CompletedDocumentBodyRead<T>,
    ) -> Option<FinishedDocumentBodyRead<T>> {
        let CompletedDocumentBodyRead {
            request_id,
            id,
            body,
            result,
        } = completed;
        let transfer = self.transfers.get_mut(&request_id)?;
        let PausedDocumentTransferState::Reading(reading) = &mut transfer.state else {
            return None;
        };
        if reading.id != id {
            return None;
        }
        // The body is returning to its owner, not being cancelled.
        reading.cancellation = None;
        let resume_after_read = reading.resume_after_read;
        transfer.state = PausedDocumentTransferState::Available(body);
        if resume_after_read {
            return Some(FinishedDocumentBodyRead {
                result,
                released: self.take(&request_id),
            });
        }
        let handle = transfer.active_body_stream_handle().map(str::to_owned);
        self.clear_body_stream_handle_owner(&request_id);
        if let Some(handle) = handle {
            self.body_stream_handles.insert(handle, request_id);
        }
        Some(FinishedDocumentBodyRead {
            result,
            released: None,
        })
    }

    pub(crate) fn start_body_stream_read(
        &mut self,
        handle: &str,
        offset: Option<usize>,
        size: Option<usize>,
    ) -> PendingFetchResponseBodyStreamReadStart {
        let Some(request_id) = self.body_stream_handles.get(handle).cloned() else {
            return PendingFetchResponseBodyStreamReadStart::NotFound;
        };
        let Some(transfer) = self.transfers.get(&request_id) else {
            return PendingFetchResponseBodyStreamReadStart::NotFound;
        };
        let PausedDocumentTransferState::Available(PausedDocumentBody::ActiveBodyStream {
            stream,
            ..
        }) = &transfer.state
        else {
            return PendingFetchResponseBodyStreamReadStart::NotFound;
        };
        if offset.is_some_and(|offset| offset != stream.offset) {
            return PendingFetchResponseBodyStreamReadStart::OffsetNotSupported;
        }
        let read = self
            .start_body_read(&request_id)
            .expect("available stream body");
        PendingFetchResponseBodyStreamReadStart::Pending(Box::new(
            PendingFetchResponseBodyStreamReadDispatch {
                handle: handle.to_owned(),
                read,
                size,
            },
        ))
    }

    fn clear_body_stream_handle_owner(&mut self, request_id: &str) {
        self.body_stream_handles
            .retain(|_, owner| owner != request_id);
    }
}

#[derive(Debug)]
pub struct PendingFetchResponseOpenedBodyStream {
    pub handle: String,
    pub buffered_body: Option<CapturedBody>,
    pub transfer: PausedDocumentTransfer,
}

#[derive(Debug)]
pub(crate) enum PendingFetchResponseBodyStreamRead {
    NotFound,
    Read { bytes: Vec<u8>, eof: bool },
    Failed(anyhow::Error),
}

#[derive(Debug)]
pub(crate) enum PendingFetchResponseBodyStreamReadStart {
    NotFound,
    OffsetNotSupported,
    Pending(Box<PendingFetchResponseBodyStreamReadDispatch>),
}

#[derive(Debug)]
pub(crate) struct PendingFetchResponseBodyStreamReadDispatch {
    handle: String,
    read: PendingDocumentBodyRead,
    size: Option<usize>,
}

#[derive(Debug)]
pub(crate) struct CompletedFetchResponseBodyStreamReadDispatch {
    pub(crate) handle: String,
    pub(crate) completed: CompletedDocumentBodyRead<(Vec<u8>, bool)>,
}

impl PendingFetchResponseBodyStreamReadDispatch {
    pub(crate) async fn wait(self) -> CompletedFetchResponseBodyStreamReadDispatch {
        CompletedFetchResponseBodyStreamReadDispatch {
            handle: self.handle,
            completed: self.read.read_stream(self.size).await,
        }
    }
}

impl PendingDocumentBodyRead {
    pub(crate) async fn materialize(self, limit: usize) -> CompletedDocumentBodyRead<Vec<u8>> {
        let PausedDocumentBody::Pending(body) = self.body else {
            unreachable!("a taken body has its own stream reader");
        };
        let (body, result) = match body.materialize_body_limited_async(limit).await {
            Ok((bytes, body)) => (body, Ok(bytes)),
            Err((error, body)) => (body, Err(error)),
        };
        CompletedDocumentBodyRead {
            request_id: self.request_id,
            id: self.id,
            body: PausedDocumentBody::Pending(Box::new(body)),
            result,
        }
    }

    async fn read_stream(self, size: Option<usize>) -> CompletedDocumentBodyRead<(Vec<u8>, bool)> {
        let mut body = self.body;
        let result = match &mut body {
            PausedDocumentBody::ActiveBodyStream { stream, .. } => {
                match stream.read_async(size).await {
                    Ok((bytes, true)) => match stream.finish_pending_body_source().await {
                        Ok(source) => {
                            body = PausedDocumentBody::Pending(Box::new(source));
                            Ok((bytes, true))
                        }
                        Err(error) => Err(error),
                    },
                    result => result,
                }
            }
            PausedDocumentBody::Pending(_) => Err(anyhow::anyhow!("StreamHandleNotFound")),
        };
        CompletedDocumentBodyRead {
            request_id: self.request_id,
            id: self.id,
            body,
            result,
        }
    }
}

impl PausedDocumentTransfer {
    pub(crate) fn with_response_handlers(
        mut self,
        remaining: VecDeque<FetchResponseHandler>,
        replacement: Option<CapturedBody>,
    ) -> Self {
        self.response_chain.remaining = remaining;
        self.response_chain.replacement = replacement;
        self
    }

    pub(crate) fn set_response_handler(&mut self, handler: FetchResponseHandler) {
        self.pending.fetch_request_id = handler.request_id;
        self.pending.interception_session_id = handler.registration.session_id().map(str::to_owned);
        self.interception_owner_kind = handler.registration.owner_kind();
    }

    pub(crate) fn response_head_for_pause(&self) -> ResponseHead {
        let PausedDocumentTransferState::Available(PausedDocumentBody::Pending(body)) = &self.state
        else {
            unreachable!("response pause requires an available body");
        };
        let mut head = body.response_head();
        if let Some(status) = self.response_chain.status {
            head.status = status;
            head.status_text = None;
        }
        if let Some(headers) = &self.response_chain.headers {
            head.headers.clone_from(headers);
        }
        head
    }

    fn matches_action_session(&self, session_id: Option<&str>) -> bool {
        self.pending.interception_session_id.as_deref() == session_id
            && !matches!(&self.state, PausedDocumentTransferState::Reading(read) if read.resume_after_read)
    }

    fn release_handler_during_body_read(&mut self) -> bool {
        if self.response_chain.body_taken_as_stream
            || self.pending.document_navigation_token.is_none()
        {
            return false;
        }
        let PausedDocumentTransferState::Reading(read) = &mut self.state else {
            return false;
        };
        read.resume_after_read = true;
        true
    }

    pub(crate) fn cancellation_handle(&self) -> Option<moli_fetch::FetchCancelHandle> {
        match &self.state {
            PausedDocumentTransferState::Available(PausedDocumentBody::Pending(body)) => {
                match body.as_ref() {
                    DocumentBodySource::StreamingRaw { response, .. } => {
                        Some(response.cancellation_handle())
                    }
                    _ => None,
                }
            }
            PausedDocumentTransferState::Available(PausedDocumentBody::ActiveBodyStream {
                stream,
                ..
            }) => Some(stream.response.cancellation_handle()),
            PausedDocumentTransferState::Reading(reading) => reading.cancellation.clone(),
        }
    }

    pub(crate) fn navigation_token(&self) -> Option<&DocumentNavigationToken> {
        self.pending.document_navigation_token.as_ref()
    }

    pub(crate) fn navigation(&self) -> &NavigationDispatchState {
        &self.pending.navigation
    }

    pub(crate) fn navigation_parts_mut(
        &mut self,
    ) -> (
        Option<&DocumentNavigationToken>,
        &mut NavigationDispatchState,
    ) {
        (
            self.pending.document_navigation_token.as_ref(),
            &mut self.pending.navigation,
        )
    }

    pub(crate) fn can_resume_original_response(&self) -> bool {
        !self.response_chain.body_taken_as_stream
            && matches!(
                self.state,
                PausedDocumentTransferState::Available(PausedDocumentBody::Pending(_))
            )
    }

    pub(crate) fn original_response_failure(&self) -> Option<&anyhow::Error> {
        let PausedDocumentTransferState::Available(PausedDocumentBody::Pending(body)) = &self.state
        else {
            return None;
        };
        match body.as_ref() {
            DocumentBodySource::Failed { error, .. } => Some(error),
            _ => None,
        }
    }

    pub(crate) fn prepare_response(
        mut self,
        conn: &mut CdpConnection,
    ) -> crate::domains::fetch::NavigationResponseHop {
        use crate::domains::fetch::{
            NavigationResponseHop::Ready, follow_response_redirect, prepare_navigation_redirect,
        };
        use PreparedFetchNavigationResponse as Prepared;
        debug_assert!(self.can_resume_original_response());
        let PausedDocumentTransferState::Available(PausedDocumentBody::Pending(body)) = self.state
        else {
            unreachable!("response continuation requires an available body");
        };
        let body = match *body {
            DocumentBodySource::Failed { error, .. } => return Ready(Prepared::Result(Err(error))),
            body => body,
        };
        let mut head = body.response_head();
        if let Some(status) = self.response_chain.status {
            head.status = status;
            head.status_text = None;
        }
        let previous_headers = self
            .response_chain
            .headers
            .as_ref()
            .map(|headers| std::mem::replace(&mut head.headers, headers.clone()));
        let replacement = self.response_chain.replacement.is_some();
        let interception = if replacement {
            Some(InterceptedResponseKind::Fulfill)
        } else {
            previous_headers
                .as_deref()
                .map(|previous_headers| InterceptedResponseKind::Continue { previous_headers })
        };
        let source = self.response_source.map(|source| {
            if replacement {
                RedirectSource::SyntheticResponse
            } else {
                source
            }
        });
        let extra_info = !head.from_cache
            && body.observation_journal().is_some_and(|journal| {
                journal.has_response_observation_for_redirect_hop(head.redirect_chain.len())
            });
        match follow_response_redirect(
            conn,
            &mut self.pending,
            &mut head,
            source,
            extra_info,
            interception,
        ) {
            // The hop's extra info was already published with the response pause.
            Ok(true) => return prepare_navigation_redirect(conn, self.pending, None),
            Err(error) => return Ready(Prepared::Result(Err(error))),
            Ok(false) => {}
        }
        let (body, journal, progress) = match body {
            DocumentBodySource::Failed { .. } => {
                unreachable!("failed body is settled before following or committing")
            }
            DocumentBodySource::BufferedRaw {
                response,
                network_observation_journal,
                ..
            } => {
                let (_, body) = response.into_body();
                let body = body
                    .try_into_materialized_bytes()
                    .expect("RawResponse body is materialized at continuation");
                (
                    CapturedBody::from_bytes(body),
                    network_observation_journal,
                    MainDocumentBodyProgressSource::default(),
                )
            }
            DocumentBodySource::CapturedRaw {
                body,
                network_observation_journal,
                body_progress_source,
                ..
            } => (body, network_observation_journal, body_progress_source),
            DocumentBodySource::StreamingRaw {
                response,
                network_observation_journal,
                body_progress_source,
                ..
            } => {
                return Ready(Prepared::prepare_streaming(
                    conn,
                    self.pending.document_navigation_token.as_ref(),
                    &self.pending.navigation,
                    NavigationMainResource {
                        fetch_result: NetworkFetchResult::with_observation_journal(
                            response,
                            network_observation_journal,
                        ),
                        reserved_service_worker_client: self.pending.reserved_service_worker_client,
                    },
                    body_progress_source,
                    self.response_chain.status,
                    self.response_chain.headers,
                ));
            }
        };
        let response = conn.prepare_captured_navigation_response(
            self.pending.document_navigation_token.as_ref(),
            &self.pending.navigation,
            NavigationMainResource {
                fetch_result: NetworkFetchResult::with_observation_journal((head, body), journal),
                reserved_service_worker_client: self.pending.reserved_service_worker_client,
            },
            progress,
            interception,
        );
        Ready(Prepared::Captured(response.map(Box::new)))
    }

    pub(crate) fn replace_with_synthetic_response(
        &mut self,
        response_code: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        synthetic_body: Option<bytes::Bytes>,
    ) -> Result<()> {
        let Some(synthetic_body) = synthetic_body else {
            self.response_chain
                .fulfill(response_code, response_headers, None);
            return Ok(());
        };
        let synthetic_body = CapturedBody::from_bytes(synthetic_body);
        let (mut head, journal, body_progress_source) = match &self.state {
            PausedDocumentTransferState::Available(PausedDocumentBody::Pending(body)) => (
                body.response_head(),
                body.observation_journal().cloned().unwrap_or_default(),
                body.body_progress_source(),
            ),
            PausedDocumentTransferState::Available(PausedDocumentBody::ActiveBodyStream {
                stream,
                ..
            }) => (
                stream.response.head(),
                stream.network_observation_journal.clone(),
                stream.body_progress_source.clone(),
            ),
            PausedDocumentTransferState::Reading(_) => {
                anyhow::bail!("ResponseBodyReadInProgress");
            }
        };
        head.cookie_set_reports.clear();
        head.from_cache = false;
        head.cache_state = Default::default();
        head.network_metadata = Default::default();
        let body = DocumentBodySource::CapturedRaw {
            requested_url: self.pending.navigation.requested_url.clone(),
            request_method: self.pending.navigation.request_method.clone(),
            request_headers: self.pending.navigation.request_headers.clone(),
            head,
            body: synthetic_body.clone(),
            network_observation_journal: journal,
            body_progress_source,
        };
        self.state =
            PausedDocumentTransferState::Available(PausedDocumentBody::Pending(Box::new(body)));
        self.response_chain
            .fulfill(response_code, response_headers, Some(synthetic_body));
        Ok(())
    }

    pub(crate) fn into_navigation(
        self,
    ) -> (Option<DocumentNavigationToken>, NavigationDispatchState) {
        // The available body or in-flight read registration cancels its transport on drop.
        (
            self.pending.document_navigation_token,
            self.pending.navigation,
        )
    }

    pub(crate) fn pending(
        pending: PendingFetchNavigation,
        body: DocumentBodySource,
        response_source: Option<RedirectSource>,
    ) -> Self {
        Self {
            pending,
            response_source,
            interception_owner_kind: PendingSubresourceFetchOwnerKind::Fetch,
            response_chain: FetchResponseChain::default(),
            state: PausedDocumentTransferState::Available(PausedDocumentBody::Pending(Box::new(
                body,
            ))),
        }
    }

    #[cfg(test)]
    pub(crate) fn pending_for_test(
        fetch_request_id: String,
        document_navigation_token: Option<DocumentNavigationToken>,
        navigation: NavigationDispatchState,
        interception_session_id: Option<String>,
        body: DocumentBodySource,
    ) -> Self {
        Self::pending(
            PendingFetchNavigation {
                reserved_service_worker_client: None,
                interception: None,
                remaining_request_stages: Vec::new(),
                redirected_request_id: None,
                url_overridden: false,
                auth_retry_budget: Default::default(),
                fetch_request_id,
                interception_session_id,
                document_navigation_token,
                navigation,
                request_cookie_report: None,
                response_stage_decisions: Vec::new(),
            },
            body,
            None,
        )
    }

    pub(crate) fn fetch_request_id(&self) -> &str {
        &self.pending.fetch_request_id
    }

    pub(crate) fn is_pending(&self) -> bool {
        matches!(
            self.state,
            PausedDocumentTransferState::Available(PausedDocumentBody::Pending(_))
        )
    }

    fn active_body_stream_handle(&self) -> Option<&str> {
        match &self.state {
            PausedDocumentTransferState::Available(PausedDocumentBody::ActiveBodyStream {
                handle,
                ..
            }) => Some(handle),
            PausedDocumentTransferState::Reading(reading) => reading.handle.as_deref(),
            PausedDocumentTransferState::Available(PausedDocumentBody::Pending(_)) => None,
        }
    }

    pub(crate) fn open_body_stream(
        mut self,
        handle: String,
    ) -> Result<PendingFetchResponseOpenedBodyStream, Box<Self>> {
        if !self.can_resume_original_response() || self.original_response_failure().is_some() {
            return Err(Box::new(self));
        }
        let PausedDocumentTransferState::Available(PausedDocumentBody::Pending(body)) = self.state
        else {
            unreachable!("opening a stream requires an available body");
        };
        let (body, buffered_body) = match *body {
            DocumentBodySource::StreamingRaw {
                requested_url,
                request_method,
                request_headers,
                response,
                network_observation_journal,
                body_progress_source,
            } => (
                PausedDocumentBody::ActiveBodyStream {
                    handle: handle.clone(),
                    stream: Box::new(ActiveDocumentBodyStreamState {
                        requested_url,
                        request_method,
                        request_headers,
                        response,
                        network_observation_journal,
                        body_progress_source,
                        captured_body: CapturedBodyWriter::default(),
                        unread_body: Vec::new(),
                        offset: 0,
                        finished: false,
                    }),
                },
                None,
            ),
            body => {
                let (body, source) = body.into_shared_buffered_body();
                (PausedDocumentBody::Pending(Box::new(body)), Some(source))
            }
        };
        self.state = PausedDocumentTransferState::Available(body);
        self.response_chain.body_taken_as_stream = true;
        Ok(PendingFetchResponseOpenedBodyStream {
            handle,
            buffered_body,
            transfer: self,
        })
    }
}

impl ActiveDocumentBodyStreamState {
    async fn read_async(&mut self, size: Option<usize>) -> Result<(Vec<u8>, bool)> {
        read_active_body_stream_async(
            &mut self.response,
            &mut self.captured_body,
            &mut self.unread_body,
            &mut self.offset,
            &mut self.finished,
            size,
        )
        .await
    }

    async fn finish_pending_body_source(&mut self) -> Result<DocumentBodySource> {
        let head = self.response.head();
        let body = self
            .captured_body
            .finish_in_place_async()
            .await
            .context("failed to finish captured response body")?;
        Ok(DocumentBodySource::CapturedRaw {
            requested_url: self.requested_url.clone(),
            request_method: self.request_method.clone(),
            request_headers: self.request_headers.clone(),
            head,
            body,
            network_observation_journal: self.network_observation_journal.clone(),
            body_progress_source: self.body_progress_source.clone(),
        })
    }
}

#[derive(Debug)]
pub enum DocumentBodySource {
    Failed {
        head: ResponseHead,
        body_progress_source: MainDocumentBodyProgressSource,
        error: anyhow::Error,
    },
    BufferedRaw {
        requested_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        response: RawResponse,
        network_observation_journal: NetworkObservationJournal,
    },
    StreamingRaw {
        requested_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        response: StreamingRawResponse,
        network_observation_journal: NetworkObservationJournal,
        body_progress_source: MainDocumentBodyProgressSource,
    },
    CapturedRaw {
        requested_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        head: ResponseHead,
        body: CapturedBody,
        network_observation_journal: NetworkObservationJournal,
        body_progress_source: MainDocumentBodyProgressSource,
    },
}

async fn read_active_body_stream_async(
    response: &mut StreamingRawResponse,
    captured_body: &mut CapturedBodyWriter,
    unread_body: &mut Vec<u8>,
    offset: &mut usize,
    finished: &mut bool,
    size: Option<usize>,
) -> Result<(Vec<u8>, bool)> {
    let mut bytes = Vec::new();
    match size {
        Some(limit) => {
            while bytes.len() < limit {
                if unread_body.is_empty() && !*finished {
                    read_next_active_body_stream_chunk_async(
                        response,
                        captured_body,
                        unread_body,
                        finished,
                    )
                    .await?;
                }
                if unread_body.is_empty() {
                    break;
                }
                let remaining = limit.saturating_sub(bytes.len());
                drain_unread_active_body_stream_bytes(unread_body, &mut bytes, remaining);
            }
        }
        None => {
            while !unread_body.is_empty() || !*finished {
                if unread_body.is_empty() {
                    read_next_active_body_stream_chunk_async(
                        response,
                        captured_body,
                        unread_body,
                        finished,
                    )
                    .await?;
                }
                let remaining = unread_body.len();
                drain_unread_active_body_stream_bytes(unread_body, &mut bytes, remaining);
            }
        }
    }
    *offset = offset.saturating_add(bytes.len());

    let eof = *finished && unread_body.is_empty();
    Ok((bytes, eof))
}

fn drain_unread_active_body_stream_bytes(
    unread_body: &mut Vec<u8>,
    bytes: &mut Vec<u8>,
    limit: usize,
) {
    let take = limit.min(unread_body.len());
    bytes.extend(unread_body.drain(..take));
}

async fn read_next_active_body_stream_chunk_async(
    response: &mut StreamingRawResponse,
    captured_body: &mut CapturedBodyWriter,
    unread_body: &mut Vec<u8>,
    finished: &mut bool,
) -> Result<()> {
    if *finished {
        return Ok(());
    }
    if let Some(chunk) = response.next_chunk().await {
        let chunk = captured_body
            .append_async(chunk)
            .await
            .context("failed to capture response body stream")?;
        unread_body.extend(chunk);
        return Ok(());
    }
    response
        .finish()
        .await
        .context("failed to read page body from stream")?;
    *finished = true;
    Ok(())
}

impl DocumentBodySource {
    fn observation_journal(&self) -> Option<&NetworkObservationJournal> {
        match self {
            Self::BufferedRaw {
                network_observation_journal,
                ..
            }
            | Self::StreamingRaw {
                network_observation_journal,
                ..
            }
            | Self::CapturedRaw {
                network_observation_journal,
                ..
            } => Some(network_observation_journal),
            Self::Failed { .. } => None,
        }
    }

    fn into_shared_buffered_body(self) -> (Self, CapturedBody) {
        let source = match self {
            Self::BufferedRaw {
                requested_url,
                request_method,
                request_headers,
                response,
                network_observation_journal,
            } => {
                let (head, body) = response.into_parts();
                let body = body
                    .try_into_materialized_bytes()
                    .expect("RawResponse retains a materialized body while paused");
                Self::CapturedRaw {
                    requested_url,
                    request_method,
                    request_headers,
                    head,
                    body: CapturedBody::from_bytes(body),
                    network_observation_journal,
                    body_progress_source: MainDocumentBodyProgressSource::default(),
                }
            }
            source @ Self::CapturedRaw { .. } => source,
            Self::StreamingRaw { .. } => unreachable!("live streams retain their transport"),
            Self::Failed { .. } => unreachable!("a failed response has no body to share"),
        };
        let Self::CapturedRaw { body, .. } = &source else {
            unreachable!()
        };
        let body = body.clone();
        (source, body)
    }

    fn response_head(&self) -> ResponseHead {
        match self {
            Self::BufferedRaw { response, .. } => response.head(),
            Self::StreamingRaw { response, .. } => response.head(),
            Self::CapturedRaw { head, .. } | Self::Failed { head, .. } => head.clone(),
        }
    }

    fn body_progress_source(&self) -> MainDocumentBodyProgressSource {
        match self {
            Self::StreamingRaw {
                body_progress_source,
                ..
            }
            | Self::CapturedRaw {
                body_progress_source,
                ..
            }
            | Self::Failed {
                body_progress_source,
                ..
            } => body_progress_source.clone(),
            Self::BufferedRaw { .. } => MainDocumentBodyProgressSource::default(),
        }
    }

    // Preserve the body source on failure without allocating a boxed copy.
    #[allow(clippy::result_large_err)]
    pub(crate) async fn materialize_body_limited_async(
        self,
        limit: usize,
    ) -> Result<(Vec<u8>, Self), (anyhow::Error, Self)> {
        match self {
            Self::Failed {
                head,
                body_progress_source,
                error,
            } => {
                let message = anyhow::Error::msg(format!("{error:#}"));
                Err((
                    message,
                    Self::Failed {
                        head,
                        body_progress_source,
                        error,
                    },
                ))
            }
            source @ Self::BufferedRaw { .. } => {
                let (source, body) = source.into_shared_buffered_body();
                match body
                    .process_in_worker(move |body| body.materialize_bytes_limited(limit))
                    .await
                {
                    Ok(bytes) => Ok((bytes, source)),
                    Err(error) => Err((error, source)),
                }
            }
            Self::StreamingRaw {
                requested_url,
                request_method,
                request_headers,
                response,
                network_observation_journal,
                body_progress_source,
            } => {
                let preserved_head = response.head();
                let (head, body) = match capture_streaming_raw_response(response).await {
                    Ok(captured) => captured,
                    Err(error) => {
                        let error = error.context(StreamingDocumentBodyCaptureFailed);
                        return Err((
                            anyhow::Error::msg(format!("{error:#}")),
                            Self::Failed {
                                head: preserved_head,
                                body_progress_source,
                                error,
                            },
                        ));
                    }
                };
                let result = body
                    .clone()
                    .process_in_worker(move |body| body.materialize_bytes_limited(limit))
                    .await
                    .context(CapturedResponseBodyMaterializationFailed);
                let source = Self::CapturedRaw {
                    requested_url,
                    request_method,
                    request_headers,
                    head,
                    body,
                    network_observation_journal,
                    body_progress_source,
                };
                match result {
                    Ok(bytes) => Ok((bytes, source)),
                    Err(message) => Err((message, source)),
                }
            }
            Self::CapturedRaw {
                requested_url,
                request_method,
                request_headers,
                head,
                body,
                network_observation_journal,
                body_progress_source,
            } => {
                let result = body
                    .clone()
                    .process_in_worker(move |body| body.materialize_bytes_limited(limit))
                    .await
                    .context(CapturedResponseBodyMaterializationFailed);
                let source = Self::CapturedRaw {
                    requested_url,
                    request_method,
                    request_headers,
                    head,
                    body,
                    network_observation_journal,
                    body_progress_source,
                };
                match result {
                    Ok(bytes) => Ok((bytes, source)),
                    Err(message) => Err((message, source)),
                }
            }
        }
    }
}

async fn capture_streaming_raw_response(
    mut response: StreamingRawResponse,
) -> Result<(ResponseHead, CapturedBody)> {
    let head = response.head();
    let mut body = CapturedBodyWriter::default();
    while let Some(chunk) = response.next_chunk().await {
        body.append_async(chunk)
            .await
            .context("failed to capture response body stream")?;
    }
    response
        .finish()
        .await
        .context("failed to read page body from stream")?;
    let body = body
        .finish_in_place_async()
        .await
        .context("failed to finish captured response body")?;
    Ok((head, body))
}

/// Residence that owns a request-stage subresource Fetch pause.
///
/// Runtime requests retain the target-local Native Page residence, including
/// a committed Document whose protocol adoption is still pending. Parser
/// scripts may instead own a one-shot continuation while the Page is built.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PendingSubresourceFetchResidence {
    Worker {
        browser_context_id: String,
        target_id: String,
        pause: moli_core::network::ResourceInterceptionPause,
        body: Option<moli_core::network::ResourceInterceptionBody>,
    },
    Page(super::state::TargetPageResidenceIdentity),
    Document {
        page_owner: super::state::TargetPageResidenceIdentity,
        command_target: moli_core::page::PageDocumentCommandTarget,
    },
    NativeDocument {
        owner: super::CommandOwnerScope,
        source_document: moli_core::RendererDocumentLifecycleIdentity,
        pause: moli_core::network::ResourceInterceptionPause,
        body: Option<moli_core::network::ResourceInterceptionBody>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingSubresourceFetchRequest {
    pub(crate) residence: PendingSubresourceFetchResidence,
    pub owner_session_id: Option<String>,
    pub action_session_id: Option<String>,
    pub owner_kind: PendingSubresourceFetchOwnerKind,
    pub internal_id: u64,
    pub network_request_id: String,
    pub network_request_handle: Option<SubresourceNetworkRequestHandle>,
    pub frame_id: String,
    pub document_url: Url,
    pub resource_type: SubresourceResourceType,
    pub websocket_socket_id: Option<u64>,
    pub(crate) is_http_redirect: bool,
    pub(crate) request_stage_intercepts: Vec<DevToolsNetworkInterceptId>,
    pub(crate) response_stage_decisions: Vec<FetchResponseDecision>,
    pub request_stage_chain: Option<Box<PendingSubresourceFetchRequestStageChain>>,
}

impl PendingSubresourceFetchRequest {
    pub(crate) fn bind_response_body(
        &mut self,
        body: moli_core::network::ResourceInterceptionBody,
    ) {
        self.residence.bind_response_body(body);
    }
    pub(crate) fn bind_native_network_pause(
        &mut self,
        pause: moli_core::network::ResourceInterceptionPause,
    ) {
        self.residence.bind_native_network_pause(pause);
    }
    pub(crate) fn page_owner(&self) -> Option<&super::state::TargetPageResidenceIdentity> {
        self.residence.page_owner()
    }
    pub(crate) fn document_command_target(
        &self,
    ) -> Option<&moli_core::page::PageDocumentCommandTarget> {
        self.residence.document_command_target()
    }
    pub(crate) fn source_document(&self) -> Option<moli_core::RendererDocumentLifecycleIdentity> {
        self.residence.source_document()
    }
}

impl PendingSubresourceFetchResidence {
    pub(crate) fn update_native_interception_policy(
        &self,
        classes: moli_core::page::SubresourceInterceptionClasses,
    ) -> bool {
        if let Some(pause) = self.native_pause() {
            pause.set_target_interception(classes);
            return true;
        }
        self.document_command_target()
            .is_some_and(|target| target.update_native_interception_policy(classes))
    }

    pub(crate) fn matches_continue_source(
        &self,
        page_owner: Option<&super::TargetPageResidenceIdentity>,
        source_document: Option<moli_core::RendererDocumentLifecycleIdentity>,
    ) -> bool {
        if let Self::NativeDocument {
            source_document: actual,
            ..
        } = self
        {
            return source_document == Some(*actual);
        }
        self.page_owner() == page_owner
            && source_document
                .zip(self.source_document())
                .is_none_or(|(expected, actual)| expected == actual)
    }

    pub(crate) fn native_pause(&self) -> Option<&moli_core::network::ResourceInterceptionPause> {
        match self {
            Self::Worker { pause, .. } | Self::NativeDocument { pause, .. } => Some(pause),
            _ => None,
        }
    }
    pub(crate) fn native_response_body(
        &self,
    ) -> Option<&moli_core::network::ResourceInterceptionBody> {
        match self {
            Self::Worker { body, pause, .. } | Self::NativeDocument { body, pause, .. } => {
                body.as_ref().or_else(|| pause.response_body())
            }
            _ => self.document_command_target()?.native_response_body(),
        }
    }
    pub(crate) fn has_native_network_pause(&self) -> bool {
        self.native_pause().is_some()
            || self
                .document_command_target()
                .is_some_and(|target| target.has_native_network_pause())
    }
    pub(crate) fn start_resource_command(
        &self,
        command: moli_core::RendererPageCommand,
    ) -> anyhow::Result<moli_core::page::PendingResourceCommand> {
        match self {
            Self::Worker { pause, .. } | Self::NativeDocument { pause, .. } => Ok(
                moli_core::page::PendingResourceCommand::Network(pause.dispatch(command)),
            ),
            Self::Document { command_target, .. } => command_target.start_resource_command(command),
            _ => anyhow::bail!("RequestNotFound"),
        }
    }
    pub(crate) fn bind_response_body(
        &mut self,
        body: moli_core::network::ResourceInterceptionBody,
    ) {
        match self {
            Self::Document { command_target, .. } => {
                *command_target = command_target.clone().with_response_body(body)
            }
            Self::Worker { body: slot, .. } | Self::NativeDocument { body: slot, .. } => {
                *slot = Some(body)
            }
            _ => {}
        }
    }

    pub(crate) fn bind_native_network_pause(
        &mut self,
        pause: moli_core::network::ResourceInterceptionPause,
    ) {
        match self {
            Self::Document { command_target, .. } => {
                *command_target = command_target.clone().with_network_pause(pause)
            }
            Self::Worker { pause: slot, .. } | Self::NativeDocument { pause: slot, .. } => {
                *slot = pause
            }
            _ => {}
        }
    }

    pub(crate) fn page_owner(&self) -> Option<&super::state::TargetPageResidenceIdentity> {
        match self {
            PendingSubresourceFetchResidence::Page(owner)
            | PendingSubresourceFetchResidence::Document {
                page_owner: owner, ..
            } => Some(owner),
            PendingSubresourceFetchResidence::NativeDocument { .. }
            | PendingSubresourceFetchResidence::Worker { .. } => None,
        }
    }

    pub(crate) fn document_command_target(
        &self,
    ) -> Option<&moli_core::page::PageDocumentCommandTarget> {
        match self {
            PendingSubresourceFetchResidence::Document { command_target, .. } => {
                Some(command_target)
            }
            _ => None,
        }
    }

    pub(crate) fn source_document(&self) -> Option<moli_core::RendererDocumentLifecycleIdentity> {
        match self {
            PendingSubresourceFetchResidence::Document { command_target, .. } => {
                Some(command_target.document())
            }
            Self::NativeDocument {
                source_document, ..
            } => Some(*source_document),
            _ => None,
        }
    }
}

impl PendingSubresourceFetchRequest {
    pub fn apply_request_stage_continue_modifications(
        &mut self,
        url: Option<Url>,
        method: Option<String>,
        body: Option<bytes::Bytes>,
        headers: Option<moli_fetch::RequestHeaderOverride>,
    ) {
        let Some(chain) = self.request_stage_chain.as_mut() else {
            return;
        };
        if let Some(url) = url {
            chain.request.url = url;
            chain.url_overridden = true;
        }
        if let Some(method) = method {
            chain.request.method = method;
            chain.method_overridden = true;
        }
        if let Some(body) = body {
            chain.request.body = Some(String::from_utf8_lossy(&body).into_owned());
            chain.request.body_bytes = Some(body.clone());
            chain.body_override = Some(body);
        }
        if let Some(headers) = headers {
            chain.request.headers = headers.headers().clone();
            chain.header_override = Some(headers);
            chain.request.cookie_report = None;
        }
    }

    pub fn accumulated_request_stage_continue_modifications(
        &self,
    ) -> (
        Option<Url>,
        Option<String>,
        Option<Option<bytes::Bytes>>,
        Option<moli_fetch::RequestHeaderOverride>,
    ) {
        let Some(chain) = self.request_stage_chain.as_ref() else {
            return (None, None, None, None);
        };
        (
            chain.url_overridden.then(|| chain.request.url.clone()),
            chain
                .method_overridden
                .then(|| chain.request.method.clone()),
            chain.body_override.clone().map(Some),
            chain.header_override.clone(),
        )
    }

    pub fn pop_next_request_stage_pause(&mut self) -> Option<PendingSubresourceFetchRequestStage> {
        let chain = self.request_stage_chain.as_mut()?;
        let next = chain.remaining_sessions.first().cloned()?;
        chain.remaining_sessions.remove(0);
        Some(next)
    }

    pub fn request_stage_pause_state(&self) -> Option<&PendingSubresourceFetchRequestStageChain> {
        self.request_stage_chain.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingSubresourceFetchRequestStageChain {
    pub request: SubresourceRequestData,
    pub header_override: Option<moli_fetch::RequestHeaderOverride>,
    pub(crate) url_overridden: bool,
    pub(crate) method_overridden: bool,
    /// None preserves the renderer's upload; Some(empty) explicitly clears it.
    pub body_override: Option<bytes::Bytes>,
    pub remaining_sessions: Vec<PendingSubresourceFetchRequestStage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSubresourceFetchRequestStage {
    pub session_id: Option<String>,
    pub owner_kind: PendingSubresourceFetchOwnerKind,
    pub request_id: String,
    pub redirected_request_id: Option<String>,
    pub blocked_intercepts: Vec<DevToolsNetworkInterceptId>,
}

#[derive(Debug, Clone)]
pub struct InFlightSubresourceFetchRequest {
    /// Correlation retained by the target until the native load reaches its next stage.
    pub request_id: Option<String>,
    pub pending: PendingSubresourceFetchRequest,
}

/// Exact protocol-side request state claimed together with one renderer
/// subresource continuation output.
///
/// A terminal completion can race with request-stage pause publication, so it
/// may settle either an already in-flight request or the still-pending pause.
/// Response/auth continuations are only valid for an in-flight request. The
/// fetch owner performs this distinction atomically; output routing must not
/// independently probe both registries by raw `internal_id`.
#[derive(Debug)]
pub(crate) enum ClaimedSubresourceContinueRequest {
    InFlight(InFlightSubresourceFetchRequest),
    PendingCompletion(PendingSubresourceFetchRequest),
}

#[derive(Debug, Clone)]
pub struct PendingSubresourceFetchAuthRequest {
    /// Page residence that owns the paused renderer authentication request.
    pub(crate) residence: PendingSubresourceFetchResidence,
    pub owner_session_id: Option<String>,
    pub action_session_id: Option<String>,
    pub owner_kind: PendingSubresourceFetchOwnerKind,
    pub internal_id: u64,
    pub network_request_id: String,
    pub network_request_handle: Option<SubresourceNetworkRequestHandle>,
    pub frame_id: String,
    pub document_url: Url,
    pub resource_type: SubresourceResourceType,
    pub websocket_socket_id: Option<u64>,
    pub request: SubresourceRequestData,
    pub challenge: FetchAuthChallenge,
    pub intercept_response: bool,
    pub(crate) response_stage_decisions: Vec<FetchResponseDecision>,
    pub auth_stage_chain: Option<Box<PendingSubresourceFetchAuthStageChain>>,
}

impl PendingSubresourceFetchAuthRequest {
    pub fn pop_next_auth_required_pause(&mut self) -> Option<PendingSubresourceFetchAuthStage> {
        let chain = self.auth_stage_chain.as_mut()?;
        let next = chain.remaining_sessions.first().cloned()?;
        chain.remaining_sessions.remove(0);
        Some(next)
    }

    pub fn auth_stage_pause_state(&self) -> Option<&PendingSubresourceFetchAuthStageChain> {
        self.auth_stage_chain.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSubresourceFetchAuthStageChain {
    pub remaining_sessions: Vec<PendingSubresourceFetchAuthStage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSubresourceFetchAuthStage {
    pub session_id: Option<String>,
    pub owner_kind: PendingSubresourceFetchOwnerKind,
    pub request_id: String,
    pub blocked_intercepts: Vec<DevToolsNetworkInterceptId>,
}

#[derive(Debug, Clone)]
pub struct PendingSubresourceFetchResponseRequest {
    /// Page residence that owns the paused renderer response request.
    pub(crate) residence: PendingSubresourceFetchResidence,
    pub owner_session_id: Option<String>,
    pub action_session_id: Option<String>,
    pub owner_kind: PendingSubresourceFetchOwnerKind,
    pub internal_id: u64,
    pub network_request_id: String,
    pub network_request_handle: Option<SubresourceNetworkRequestHandle>,
    pub frame_id: String,
    pub document_url: Url,
    pub resource_type: SubresourceResourceType,
    pub websocket_socket_id: Option<u64>,
    pub request: SubresourceRequestData,
    pub response_status: u16,
    pub response_headers: Vec<(String, Vec<u8>)>,
    /// Exact paused response body for `Fetch.getResponseBody` and IO streams.
    pub response_body: CapturedBody,
    pub(crate) response_chain: FetchResponseChain,
    /// The loader can still be paused at request stage while Fetch inspects a synthetic response.
    pub(crate) fulfilled_request: Option<FulfilledSubresourceRequest>,
}

#[derive(Debug, Clone)]
pub(crate) struct FulfilledSubresourceRequest {
    pub(crate) overrides: Option<Box<moli_fetch::RequestOverrides>>,
}

impl PendingSubresourceFetchResponseRequest {
    pub(crate) fn fulfill_response(
        &mut self,
        status: u16,
        headers: Vec<(String, Vec<u8>)>,
        body: Option<bytes::Bytes>,
    ) {
        let body = body.map(|body| {
            self.response_body = CapturedBody::from_bytes(body);
            self.response_body.clone()
        });
        self.response_chain.fulfill(status, headers, body);
    }
}

#[derive(Debug, Clone)]
pub struct FetchAuthChallenge {
    pub origin: String,
    pub source: String,
    pub scheme: String,
    pub realm: String,
}

#[cfg(test)]
mod tests {
    use super::{
        FetchInterceptionPattern, FetchRequestStage, FetchResourceTypeFilter,
        fetch_subresource_interception_config_for_patterns, matching_fetch_pattern,
    };
    use crate::automation::DevToolsNetworkResourceType;
    use moli_core::page::{SubresourceInterceptionClasses, SubresourceResourceType};
    use url::Url;

    #[test]
    fn fetch_request_stage_parses_cdp_tokens() {
        for (raw, expected) in [
            ("Request", FetchRequestStage::Request),
            ("Response", FetchRequestStage::Response),
        ] {
            let parsed =
                FetchRequestStage::parse(raw).expect("CDP Fetch requestStage token should parse");
            assert_eq!(parsed, expected);
            assert_eq!(parsed.label(), raw);
        }
        assert!(FetchRequestStage::parse("request").is_none());
        assert!(FetchRequestStage::parse("Both").is_none());
    }

    #[test]
    fn fetch_resource_type_filter_parses_cdp_tokens() {
        for (raw, expected) in [
            ("Document", FetchResourceTypeFilter::Document),
            ("Script", FetchResourceTypeFilter::Script),
            ("Stylesheet", FetchResourceTypeFilter::Stylesheet),
            ("Image", FetchResourceTypeFilter::Image),
            ("Media", FetchResourceTypeFilter::Media),
            ("Font", FetchResourceTypeFilter::Font),
            ("TextTrack", FetchResourceTypeFilter::TextTrack),
            ("Fetch", FetchResourceTypeFilter::Fetch),
            ("EventSource", FetchResourceTypeFilter::EventSource),
            ("XHR", FetchResourceTypeFilter::Xhr),
            ("Ping", FetchResourceTypeFilter::Ping),
            (
                "CSPViolationReport",
                FetchResourceTypeFilter::CspViolationReport,
            ),
            ("WebSocket", FetchResourceTypeFilter::WebSocket),
            ("Other", FetchResourceTypeFilter::Other),
        ] {
            let parsed = FetchResourceTypeFilter::parse(raw)
                .expect("CDP Fetch resourceType token should parse");
            assert_eq!(parsed, expected);
            assert_eq!(parsed.label(), raw);
            assert!(
                parsed.matches_resource_type(
                    DevToolsNetworkResourceType::from_cdp_type(raw)
                        .expect("supported Fetch filter should be a CDP network resource type"),
                )
            );
        }
        assert!(FetchResourceTypeFilter::parse("xhr").is_none());
    }

    #[test]
    fn matching_fetch_pattern_filters_by_resource_type_and_url() {
        let patterns = vec![
            FetchInterceptionPattern {
                url_pattern: "*://example.test/script.js".to_owned(),
                resource_type_filter: Some(FetchResourceTypeFilter::Script),
                request_stage: FetchRequestStage::Request,
            },
            FetchInterceptionPattern {
                url_pattern: "*://example.test/api".to_owned(),
                resource_type_filter: Some(FetchResourceTypeFilter::Fetch),
                request_stage: FetchRequestStage::Response,
            },
        ];
        let url = Url::parse("https://example.test/api").unwrap();

        let matched =
            matching_fetch_pattern(&patterns, DevToolsNetworkResourceType::Fetch, &url).unwrap();
        assert_eq!(matched.request_stage, FetchRequestStage::Response);
        assert!(
            matching_fetch_pattern(&patterns, DevToolsNetworkResourceType::Image, &url).is_none()
        );
        let script_url = Url::parse("https://example.test/script.js").unwrap();
        assert!(
            matching_fetch_pattern(&patterns, DevToolsNetworkResourceType::Script, &script_url,)
                .is_some()
        );
    }

    #[test]
    fn fetch_like_filters_match_chromiums_shared_xhr_interception_type() {
        for filter in [
            FetchResourceTypeFilter::Fetch,
            FetchResourceTypeFilter::EventSource,
            FetchResourceTypeFilter::Xhr,
        ] {
            for resource_type in [
                DevToolsNetworkResourceType::Fetch,
                DevToolsNetworkResourceType::EventSource,
                DevToolsNetworkResourceType::Xhr,
            ] {
                assert!(filter.matches_resource_type(resource_type), "{filter:?}");
            }
            assert!(
                !filter.matches_resource_type(DevToolsNetworkResourceType::Script),
                "{filter:?}"
            );
        }
    }

    #[test]
    fn matching_fetch_pattern_accepts_unfiltered_default_pattern() {
        let patterns = vec![FetchInterceptionPattern {
            url_pattern: "*".to_owned(),
            resource_type_filter: None,
            request_stage: FetchRequestStage::Request,
        }];
        let url = Url::parse("https://example.test/style.css").unwrap();

        assert!(
            matching_fetch_pattern(&patterns, DevToolsNetworkResourceType::Stylesheet, &url)
                .is_some()
        );
    }

    #[test]
    fn supported_filters_route_exactly_the_resource_types_the_protocol_matches() {
        let resource_types = [
            SubresourceResourceType::Document,
            SubresourceResourceType::Script,
            SubresourceResourceType::Stylesheet,
            SubresourceResourceType::Image,
            SubresourceResourceType::Font,
            SubresourceResourceType::Audio,
            SubresourceResourceType::Video,
            SubresourceResourceType::Media,
            SubresourceResourceType::TextTrack,
            SubresourceResourceType::Fetch,
            SubresourceResourceType::EventSource,
            SubresourceResourceType::Xhr,
            SubresourceResourceType::Ping,
            SubresourceResourceType::CspReport,
            SubresourceResourceType::Dictionary,
            SubresourceResourceType::Manifest,
            SubresourceResourceType::WebSocket,
        ];
        for filter in [
            FetchResourceTypeFilter::Document,
            FetchResourceTypeFilter::Script,
            FetchResourceTypeFilter::Image,
            FetchResourceTypeFilter::Media,
            FetchResourceTypeFilter::Font,
            FetchResourceTypeFilter::Fetch,
            FetchResourceTypeFilter::EventSource,
            FetchResourceTypeFilter::Xhr,
            FetchResourceTypeFilter::Ping,
            FetchResourceTypeFilter::CspViolationReport,
            FetchResourceTypeFilter::Other,
        ] {
            let patterns = [FetchInterceptionPattern {
                url_pattern: "*".to_owned(),
                resource_type_filter: Some(filter),
                request_stage: FetchRequestStage::Request,
            }];
            let classes = fetch_subresource_interception_config_for_patterns(true, &patterns);
            assert!(!classes.is_empty(), "{filter:?}");
            for resource_type in resource_types {
                assert_eq!(
                    classes.intercepts(resource_type),
                    filter.matches_resource_type(resource_type.into()),
                    "{filter:?} / {resource_type:?}"
                );
            }
        }
    }

    #[test]
    fn media_filter_matches_text_tracks_and_configures_the_shared_renderer_type() {
        let patterns = vec![FetchInterceptionPattern {
            url_pattern: "*".to_owned(),
            resource_type_filter: Some(FetchResourceTypeFilter::Media),
            request_stage: FetchRequestStage::Request,
        }];
        let url = Url::parse("https://example.test/captions.vtt").unwrap();
        for resource_type in [
            DevToolsNetworkResourceType::Media,
            DevToolsNetworkResourceType::TextTrack,
        ] {
            assert!(matching_fetch_pattern(&patterns, resource_type, &url).is_some());
        }
        assert!(
            matching_fetch_pattern(&patterns, DevToolsNetworkResourceType::Font, &url).is_none()
        );
        assert_eq!(
            fetch_subresource_interception_config_for_patterns(true, &patterns),
            SubresourceInterceptionClasses::MEDIA
        );
    }

    #[test]
    fn csp_violation_report_filter_maps_to_csp_report_subresource_type() {
        let patterns = vec![FetchInterceptionPattern {
            url_pattern: "*".to_owned(),
            resource_type_filter: Some(FetchResourceTypeFilter::CspViolationReport),
            request_stage: FetchRequestStage::Request,
        }];

        assert_eq!(
            fetch_subresource_interception_config_for_patterns(true, &patterns),
            SubresourceInterceptionClasses::CSP_VIOLATION_REPORT
        );
    }

    #[test]
    fn other_filter_maps_to_dictionary_subresource_type() {
        let patterns = vec![FetchInterceptionPattern {
            url_pattern: "*".to_owned(),
            resource_type_filter: Some(FetchResourceTypeFilter::Other),
            request_stage: FetchRequestStage::Request,
        }];

        assert_eq!(
            fetch_subresource_interception_config_for_patterns(true, &patterns),
            SubresourceInterceptionClasses::OTHER
        );
    }

    #[test]
    fn image_filter_maps_to_image_subresource_type() {
        let patterns = vec![FetchInterceptionPattern {
            url_pattern: "*".to_owned(),
            resource_type_filter: Some(FetchResourceTypeFilter::Image),
            request_stage: FetchRequestStage::Request,
        }];

        assert_eq!(
            fetch_subresource_interception_config_for_patterns(true, &patterns),
            SubresourceInterceptionClasses::IMAGE
        );
    }

    #[test]
    fn fetch_like_patterns_share_one_renderer_interception_class() {
        let patterns = [
            FetchInterceptionPattern {
                url_pattern: "*/fetch".to_owned(),
                resource_type_filter: Some(FetchResourceTypeFilter::Fetch),
                request_stage: FetchRequestStage::Request,
            },
            FetchInterceptionPattern {
                url_pattern: "*/xhr".to_owned(),
                resource_type_filter: Some(FetchResourceTypeFilter::Xhr),
                request_stage: FetchRequestStage::Response,
            },
            FetchInterceptionPattern {
                url_pattern: "*/events".to_owned(),
                resource_type_filter: Some(FetchResourceTypeFilter::EventSource),
                request_stage: FetchRequestStage::Request,
            },
        ];

        assert_eq!(
            fetch_subresource_interception_config_for_patterns(true, &patterns),
            SubresourceInterceptionClasses::FETCH_LIKE
        );
    }

    #[test]
    fn heterogeneous_pattern_types_keep_their_class_set_instead_of_intercepting_everything() {
        let patterns = [
            FetchInterceptionPattern {
                url_pattern: "*".to_owned(),
                resource_type_filter: Some(FetchResourceTypeFilter::Image),
                request_stage: FetchRequestStage::Request,
            },
            FetchInterceptionPattern {
                url_pattern: "*".to_owned(),
                resource_type_filter: Some(FetchResourceTypeFilter::Media),
                request_stage: FetchRequestStage::Request,
            },
            FetchInterceptionPattern {
                url_pattern: "*".to_owned(),
                resource_type_filter: Some(FetchResourceTypeFilter::Font),
                request_stage: FetchRequestStage::Request,
            },
        ];

        assert_eq!(
            fetch_subresource_interception_config_for_patterns(true, &patterns),
            SubresourceInterceptionClasses::IMAGE
                | SubresourceInterceptionClasses::MEDIA
                | SubresourceInterceptionClasses::FONT
        );
        // The XHR class stays outside the scope, so synchronous XHR must keep
        // its ordinary network path without creating a native interception.
        let classes = fetch_subresource_interception_config_for_patterns(true, &patterns);
        assert!(!classes.intersects(SubresourceInterceptionClasses::FETCH_LIKE));
    }

    #[test]
    fn request_and_response_stage_patterns_union_their_classes() {
        let patterns = [
            FetchInterceptionPattern {
                url_pattern: "*/image".to_owned(),
                resource_type_filter: Some(FetchResourceTypeFilter::Image),
                request_stage: FetchRequestStage::Request,
            },
            FetchInterceptionPattern {
                url_pattern: "*/xhr".to_owned(),
                resource_type_filter: Some(FetchResourceTypeFilter::Xhr),
                request_stage: FetchRequestStage::Response,
            },
        ];

        assert_eq!(
            fetch_subresource_interception_config_for_patterns(true, &patterns),
            SubresourceInterceptionClasses::IMAGE | SubresourceInterceptionClasses::FETCH_LIKE
        );
    }

    #[test]
    fn type_less_and_missing_patterns_intercept_http_classes() {
        let type_less = vec![FetchInterceptionPattern {
            url_pattern: "*://example.test/*".to_owned(),
            resource_type_filter: None,
            request_stage: FetchRequestStage::Request,
        }];
        assert_eq!(
            fetch_subresource_interception_config_for_patterns(true, &type_less),
            SubresourceInterceptionClasses::ALL
                .difference(SubresourceInterceptionClasses::WEBSOCKET)
        );
        // A typed pattern next to a type-less one still routes everything.
        let mixed = vec![
            type_less[0].clone(),
            FetchInterceptionPattern {
                url_pattern: "*".to_owned(),
                resource_type_filter: Some(FetchResourceTypeFilter::Image),
                request_stage: FetchRequestStage::Request,
            },
        ];
        assert_eq!(
            fetch_subresource_interception_config_for_patterns(true, &mixed),
            SubresourceInterceptionClasses::ALL
                .difference(SubresourceInterceptionClasses::WEBSOCKET)
        );
        assert_eq!(
            fetch_subresource_interception_config_for_patterns(true, &[]),
            SubresourceInterceptionClasses::ALL
                .difference(SubresourceInterceptionClasses::WEBSOCKET)
        );
    }

    #[test]
    fn disabled_fetch_and_unroutable_pattern_types_stay_disabled() {
        assert_eq!(
            fetch_subresource_interception_config_for_patterns(false, &[]),
            SubresourceInterceptionClasses::NONE
        );
        // TextTrack still has no native interception consumer.
        let filter = FetchResourceTypeFilter::TextTrack;
        let patterns = vec![FetchInterceptionPattern {
            url_pattern: "*".to_owned(),
            resource_type_filter: Some(filter),
            request_stage: FetchRequestStage::Request,
        }];
        assert_eq!(
            fetch_subresource_interception_config_for_patterns(true, &patterns),
            SubresourceInterceptionClasses::NONE,
            "{filter:?}"
        );
    }
}
