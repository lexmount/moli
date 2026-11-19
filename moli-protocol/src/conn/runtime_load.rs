use anyhow::Result;

use anyhow::Context;
use data_url::DataUrl;
use moli_core::{
    RendererOutputFence,
    page::{
        RendererMainDocumentCommit, RendererPageCreationArtifacts, RendererPageCreationDiagnostics,
        RendererPageReplacementError, RendererPendingDownloadActivation, RendererRuntimeRealmInfo,
    },
    runtime::{
        CommittedDocumentResourceSource, PageVmInitStage, PreparedDocumentPage,
        PreparedDocumentPageCommitConfiguration, PreparedDocumentPageCommitPermit,
        RendererDocumentPreparationTarget, RendererPageReplacementTarget,
        RendererPageReservationToken, RendererReplyBoundary,
    },
};
use moli_fetch::{
    BrowserNavigationRequestKind, FetchCancelHandle, FetchConfig, InterceptedResponseKind,
    NetworkFetchFailureContext, NetworkFetchResult, NetworkObservationJournal, RawResponse,
    Request, ResponseHead, StreamingRawResponse, url_pattern_matches,
};
use serde_json::Value;
use std::ops::ControlFlow;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};
use url::Url;

use super::*;
use crate::conn::state::{
    InitialDocumentPageBuildWaiter, RendererPageResidenceIdentity, TargetPageAbsenceReason,
};
use crate::domains::network::{
    CompletedDocumentProgressTransfer, CompletedDownloadProgressTransfer,
    CompletedMainDocumentNetworkEvents, MainDocumentBodyNetworkProgress,
    MainDocumentBodyProgressSource, MainDocumentProgressGate, StreamingMainDocumentCapture,
};

mod captured_response;
pub(crate) use captured_response::{
    PreparedCapturedNavigationResponse, PreparedNavigationLoadError,
};

const HTTP_RESPONSE_CODE_FAILURE_ERROR_TEXT: &str = "net::ERR_HTTP_RESPONSE_CODE_FAILURE";
const CAPTURED_RAW_REPLAY_CHUNK_SIZE: usize = 64 * 1024;

fn response_status_has_no_content(status: u16) -> bool {
    matches!(status, 204 | 205)
}

fn apply_navigation_request_load_policy(
    load_inputs: TargetNavigationLoadInputs,
    policy: NavigationRequestLoadPolicy,
) -> TargetNavigationLoadInputs {
    match policy {
        NavigationRequestLoadPolicy::DocumentInitiated => load_inputs,
        NavigationRequestLoadPolicy::BrowserInitiated => load_inputs.without_inferred_referrer(),
        NavigationRequestLoadPolicy::Reload
        | NavigationRequestLoadPolicy::DocumentInitiatedReload => {
            load_inputs.with_browser_navigation_kind(BrowserNavigationRequestKind::Reload)
        }
    }
}
fn document_replacement_for_navigation(
    target: RendererPageReplacementTarget,
    policy: NavigationRequestLoadPolicy,
    environment: Option<moli_core::page::RendererCapturedDocumentEnvironment>,
) -> RendererPageReplacementTarget {
    let target = target.with_initial_document_environment(environment);
    match policy {
        NavigationRequestLoadPolicy::Reload => target.with_document_reload(true),
        NavigationRequestLoadPolicy::DocumentInitiatedReload => target.with_document_reload(false),
        _ => target,
    }
}

const EXTERNAL_RAW_BODY_CHANNEL_CAPACITY: usize = 8;
const ABOUT_BLANK_DOCUMENT_HTML: &str = "<!doctype html><html><head></head><body></body></html>";

fn escape_error_page_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    v_htmlescape::escape_string(value, &mut escaped);
    escaped
}

fn network_error_page_html(unreachable_url: &Url, error_text: &str) -> String {
    let title = unreachable_url
        .host_str()
        .unwrap_or(unreachable_url.as_str());
    let title = escape_error_page_html(title);
    let url = escape_error_page_html(unreachable_url.as_str());
    let error_text = escape_error_page_html(error_text);
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><main><h1>This site can’t be reached</h1><p>The webpage at <strong>{url}</strong> could not be loaded.</p><div>{error_text}</div></main></body></html>"
    )
}

fn http_error_page_html(unreachable_url: &Url, status: u16) -> String {
    let title = unreachable_url
        .host_str()
        .unwrap_or(unreachable_url.as_str());
    let title = escape_error_page_html(title);
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><main><h1>This page isn't working</h1><p>If the problem continues, contact the site owner.</p><p>HTTP ERROR {status}</p></main></body></html>"
    )
}

fn response_status_may_use_http_error_page(status: u16) -> bool {
    (400..600).contains(&status)
}

fn no_content_navigation_from_response(
    head: ResponseHead,
    network_observation_journal: NetworkObservationJournal,
    body_progress_source: &MainDocumentBodyProgressSource,
) -> NavigationLoadOutcome {
    let network_extra_info_available = network_observation_journal
        .has_response_observation_for_redirect_hop(head.redirect_chain.len());
    let network_events = CompletedMainDocumentNetworkEvents::new(
        head.request_cookie_report,
        head.status,
        head.headers,
        head.cookie_set_reports,
        head.redirect_chain,
        network_extra_info_available,
        head.from_cache,
    )
    .with_negotiated_http_version(head.negotiated_http_version)
    .with_network_observation_journal(network_observation_journal);
    NavigationLoadOutcome::NoContent(Box::new(NoContentNavigation {
        final_url: head.final_url,
        network_events: body_progress_source.completed_body_network_events(network_events),
    }))
}

#[allow(clippy::too_many_arguments)]
async fn prepare_browser_owned_error_page_navigation_with_engine_async(
    engine: &mut NavigationEngine,
    page_reservation: RendererDocumentPreparationTarget,
    load_inputs: &TargetNavigationLoadInputs,
    unreachable_url: Url,
    request_method: String,
    request_headers: moli_fetch::RequestHeaders,
    error_text: String,
    body: CapturedBody,
    reply_boundary: RendererReplyBoundary,
) -> Result<ResponseCommitReady> {
    let error_page_url = Url::parse(NETWORK_ERROR_PAGE_URL)
        .expect("the browser-owned network error page URL must be valid");
    let error_page = NetworkErrorPageNavigation::new(error_text, unreachable_url.clone());
    let head = ResponseHead {
        status_text: None,
        final_url: error_page_url,
        status: 200,
        headers: vec![(
            "content-type".to_owned(),
            b"text/html; charset=utf-8".to_vec(),
        )],
        request_cookie_report: None,
        request_include_credentials: false,
        cookie_set_reports: Vec::new(),
        redirected: false,
        redirect_chain: Vec::new(),
        from_cache: false,
        cache_state: Default::default(),
        preload_state: Default::default(),
        negotiated_http_version: None,
    };
    prepare_captured_document_response_with_engine_async(
        engine,
        page_reservation,
        load_inputs,
        unreachable_url.clone(),
        request_method,
        request_headers,
        head,
        body,
        MainDocumentBodyProgressSource::default(),
        NetworkObservationJournal::default(),
        Some(error_page),
        true,
        reply_boundary,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn prepare_network_error_page_navigation_with_engine_async(
    engine: &mut NavigationEngine,
    page_reservation: RendererDocumentPreparationTarget,
    load_inputs: &TargetNavigationLoadInputs,
    unreachable_url: Url,
    request_method: String,
    request_headers: moli_fetch::RequestHeaders,
    error_text: String,
    reply_boundary: RendererReplyBoundary,
) -> Result<NavigationLoadOutcome> {
    let body = CapturedBody::from_string(network_error_page_html(&unreachable_url, &error_text));
    prepare_browser_owned_error_page_navigation_with_engine_async(
        engine,
        page_reservation,
        load_inputs,
        unreachable_url,
        request_method,
        request_headers,
        error_text,
        body,
        reply_boundary,
    )
    .await
    .map(NavigationLoadOutcome::response_commit_ready)
}

#[derive(Clone, Debug)]
pub(crate) struct InitialDocumentPageOwner {
    pub(crate) page_owner: Option<TargetPageResidenceIdentity>,
    pub(crate) browser_context_id: String,
    pub(crate) target_id: String,
}

pub(crate) struct PendingInitialDocumentPageBuild {
    kind: PendingInitialDocumentPageBuildKind,
}

#[derive(Debug, thiserror::Error)]
enum InitialDocumentBuildError {
    #[error("InitialDocumentPageBuildInProgressWithoutWaiter")]
    MissingWaiter,
    #[error("TargetNotLoaded")]
    TargetNotLoaded,
    #[error("initial document Page reservation no longer matches its target build")]
    ReservationMismatch,
    #[error("initial document Page reservation lost its target owner")]
    ReservationOwnerLost,
}

enum PendingInitialDocumentPageBuildKind {
    Build {
        owner: InitialDocumentPageOwner,
        load_inputs: Box<TargetNavigationLoadInputs>,
        override_mode: NavigationLoadInputOverrideMode,
        pending: moli_core::runtime::PendingBuiltDocumentPage,
        auxiliary_page: Option<moli_core::page::RendererPendingAuxiliaryPage>,
    },
    Join {
        waiter: InitialDocumentPageBuildWaiter,
    },
}

pub(crate) enum CompletedInitialDocumentPageBuild {
    Built {
        owner: InitialDocumentPageOwner,
        load_inputs: Box<TargetNavigationLoadInputs>,
        override_mode: NavigationLoadInputOverrideMode,
        built: Box<moli_core::runtime::BuiltDocumentPage>,
    },
    Joined,
}

impl CompletedInitialDocumentPageBuild {
    pub(crate) async fn install_using(
        self,
        driver: &mut ProtocolWorkflowDriver,
    ) -> Result<LoadedPageCreationDiagnosticsParts> {
        let Self::Built {
            owner,
            load_inputs,
            override_mode,
            built,
        } = self
        else {
            return Ok(LoadedPageCreationDiagnosticsParts::default());
        };
        let diagnostics = loaded_page_creation_diagnostics_parts(built.page_creation_diagnostics);
        let mut artifacts = built.page_creation_artifacts;
        let mut page = built.page;
        let check = owner.clone();
        if !driver.with_state(move |state| state.initial_document_page_can_install(check))? {
            let _ = page.close_async().await;
            driver.with_state(move |state| state.complete_initial_document_page_build(owner))?;
            return Ok(LoadedPageCreationDiagnosticsParts::default());
        }
        let mut settings_result =
            apply_navigation_load_input_overrides_async(&mut page, &load_inputs, override_mode)
                .await;
        let mut applied_media = load_inputs.emulated_media;
        let (result, retired) = loop {
            if let Err(error) = settings_result {
                let message = format!("{error:#}");
                driver.with_state(move |state| {
                    state.fail_initial_document_page_build(owner, message)
                })?;
                let _ = page.close_async().await;
                return Err(error);
            }
            let install_owner = owner.clone();
            // Commands can update the target while the Page is being built
            // or while a renderer reply is pending. Compare and publish in
            // the same protocol turn so later commands reach the loaded Page.
            let step = driver.with_state(move |state| {
                if let Some(media) = state.initial_document_page_emulated_media(&install_owner)
                    && media != applied_media
                {
                    return ControlFlow::Continue((page, artifacts, media));
                }
                ControlFlow::Break(state.install_initial_document_page(
                    install_owner,
                    page,
                    artifacts,
                ))
            })?;
            match step {
                ControlFlow::Break(installed) => break installed,
                ControlFlow::Continue((candidate, candidate_artifacts, media)) => {
                    page = candidate;
                    artifacts = candidate_artifacts;
                    settings_result = page
                        .set_emulated_media_async(&media)
                        .await
                        .context("failed to apply current emulated media to the initial Page");
                    applied_media = media;
                }
            }
        };
        if let Some(retired) = retired {
            let _ = retired.close_async().await;
        }
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                let message = format!("{error:#}");
                driver.with_state(move |state| {
                    state.fail_initial_document_page_build(owner, message)
                })?;
                return Err(error);
            }
        };
        driver.with_state(move |state| state.complete_initial_document_page_build(owner))?;
        Ok(if result == InitialDocumentPageInstallResult::Installed {
            diagnostics
        } else {
            LoadedPageCreationDiagnosticsParts::default()
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InitialDocumentPageInstallResult {
    Installed,
    Stale,
}

#[derive(Debug)]
pub(crate) enum FailedInitialDocumentPageBuild {
    Build {
        owner: Box<InitialDocumentPageOwner>,
        message: String,
    },
    Joined {
        message: String,
    },
}

impl FailedInitialDocumentPageBuild {
    fn message(&self) -> &str {
        match self {
            Self::Build { message, .. } | Self::Joined { message } => message,
        }
    }

    fn into_message(self) -> String {
        match self {
            Self::Build { message, .. } | Self::Joined { message } => message,
        }
    }

    fn build_owner(&self) -> Option<&InitialDocumentPageOwner> {
        match self {
            Self::Build { owner, .. } => Some(owner),
            Self::Joined { .. } => None,
        }
    }
}

impl std::fmt::Display for FailedInitialDocumentPageBuild {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl PendingInitialDocumentPageBuild {
    pub async fn wait(
        self,
    ) -> Result<CompletedInitialDocumentPageBuild, FailedInitialDocumentPageBuild> {
        match self.kind {
            PendingInitialDocumentPageBuildKind::Build {
                owner,
                load_inputs,
                override_mode,
                pending,
                auxiliary_page,
            } => {
                let built = match pending.await_ready().await {
                    Ok(built) => built,
                    Err(error) => {
                        return Err(FailedInitialDocumentPageBuild::Build {
                            owner: Box::new(owner),
                            message: format!("initial document page build failed: {error:#}"),
                        });
                    }
                };
                drop(auxiliary_page);
                Ok(CompletedInitialDocumentPageBuild::Built {
                    owner,
                    load_inputs,
                    override_mode,
                    built: Box::new(built),
                })
            }
            PendingInitialDocumentPageBuildKind::Join { waiter } => match waiter.wait().await {
                Ok(()) => Ok(CompletedInitialDocumentPageBuild::Joined),
                Err(message) => Err(FailedInitialDocumentPageBuild::Joined { message }),
            },
        }
    }
}

#[derive(Default)]
pub(crate) struct LoadedPageCreationDiagnosticsParts {
    pub(crate) initial_runtime_realms: Vec<RendererRuntimeRealmInfo>,
    pub(crate) renderer_output_predecessor: Option<RendererOutputFence>,
}

fn loaded_page_creation_diagnostics_parts(
    diagnostics: RendererPageCreationDiagnostics,
) -> LoadedPageCreationDiagnosticsParts {
    LoadedPageCreationDiagnosticsParts {
        initial_runtime_realms: diagnostics.initial_runtime_realms,
        renderer_output_predecessor: diagnostics.renderer_output_predecessor,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StablePageNavigationCommitTarget {
    pub(crate) target_page: TargetPageResidenceIdentity,
    pub(crate) renderer_page: RendererPageResidenceIdentity,
}

#[derive(Clone)]
pub(crate) struct CapturedPageReplacement {
    pub(crate) target: RendererPageReplacementTarget,
    pub(crate) identity: StablePageNavigationCommitTarget,
}

pub(crate) enum CommittedNavigationPage {
    Created(Box<Page>),
    Replaced(StablePageNavigationCommitTarget),
}

impl From<Page> for CommittedNavigationPage {
    fn from(page: Page) -> Self {
        Self::Created(Box::new(page))
    }
}

impl From<StablePageNavigationCommitTarget> for CommittedNavigationPage {
    fn from(target: StablePageNavigationCommitTarget) -> Self {
        Self::Replaced(target)
    }
}

pub struct ResponseCommitReady {
    stable_page_target: Option<StablePageNavigationCommitTarget>,
    auxiliary_document_response: Option<(
        moli_core::page::RendererAuxiliaryDocumentResponse,
        ResponseHead,
    )>,
    prepared_page: Option<PreparedDocumentPage>,
    body_capture: Option<ResponseCommitBodyCapture>,
    body_completion_sink: Option<BackgroundNavigationBodyCompletionSink>,
    body_progress_source: MainDocumentBodyProgressSource,
    body_network_progress_state: Option<MainDocumentBodyNetworkProgress>,
    synthetic_body: bool,
    requested_url: Url,
    final_url: Url,
    request_method: String,
    request_headers: moli_fetch::RequestHeaders,
    response_status: u16,
    response_headers: Vec<(String, Vec<u8>)>,
    response_from_cache: bool,
    timing_started: Option<std::time::Instant>,
    main_document_commit: Option<Arc<RendererMainDocumentCommit>>,
    network_error_page: Option<NetworkErrorPageNavigation>,
}

struct ResponseCommitBodyCapture {
    task: tokio::task::JoinHandle<Result<CapturedBody>>,
    // Replaying an already captured response may block on the bounded parser
    // channel. Its bytes are already available to the browser; waiting for
    // that replay before releasing the commit reply would deadlock the parser.
    captured_body: Option<CapturedBody>,
    streaming_body: Option<StreamingMainDocumentCapture>,
}

impl ResponseCommitBodyCapture {
    fn abort(self) {
        self.task.abort();
    }

    async fn resolve(self) -> Result<CapturedBody> {
        if let Some(body) = self.captured_body {
            // The renderer owns the receiving channel and completion signal.
            // Keep feeding it after this browser-side capture has resolved.
            drop(self.task);
            return Ok(body);
        }
        self.task
            .await
            .context("main document body capture task failed")?
    }
}

impl std::fmt::Debug for ResponseCommitReady {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ResponseCommitReady")
            .field("requested_url", &self.requested_url)
            .field("final_url", &self.final_url)
            .field(
                "renderer_devtools_agent_token",
                &self
                    .prepared_page
                    .as_ref()
                    .map(PreparedDocumentPage::renderer_devtools_agent_token),
            )
            .finish_non_exhaustive()
    }
}

impl ResponseCommitReady {
    pub(crate) fn stable_page_target(&self) -> Option<&StablePageNavigationCommitTarget> {
        self.stable_page_target.as_ref()
    }

    pub(crate) fn final_url(&self) -> &Url {
        &self.final_url
    }

    pub(crate) fn main_document_commit(&self) -> Option<Arc<RendererMainDocumentCommit>> {
        self.main_document_commit.clone()
    }

    pub(crate) fn prepare_main_document_network_progress(
        &mut self,
        conn: &mut CdpConnection,
        state: &NavigationDispatchState,
    ) -> Option<MainDocumentProgressGate> {
        if self.network_error_page.is_some() {
            return None;
        }
        let body = self.body_capture.as_ref()?;
        let progress = self.body_network_progress_state.take()?;
        let gate = match (&body.captured_body, progress) {
            (Some(body), progress @ MainDocumentBodyNetworkProgress::CompletedBody(_)) => {
                CompletedDocumentProgressTransfer::new_captured(
                    body.clone(),
                    self.synthetic_body,
                    progress,
                )
                .into_progress_gate(conn, state, &self.final_url)
            }
            (captured, progress) => {
                let capture = body
                    .streaming_body
                    .clone()
                    .unwrap_or_else(|| Arc::new(parking_lot::Mutex::new(captured.clone())));
                self.body_progress_source.prepare_streaming_progress(
                    conn,
                    state,
                    self.final_url.clone(),
                    self.response_headers.clone(),
                    self.response_from_cache,
                    self.synthetic_body,
                    capture,
                    progress,
                )
            }
        };
        self.body_network_progress_state =
            Some(MainDocumentBodyNetworkProgress::Prepared(gate.clone()));
        Some(gate)
    }

    pub(crate) fn renderer_devtools_agent_token(
        &self,
    ) -> moli_core::page::RendererDevToolsAgentToken {
        self.prepared_page
            .as_ref()
            .expect("response commit-ready value must retain its prepared Page")
            .renderer_devtools_agent_token()
    }

    pub(crate) fn renderer_page_residence_identity(&self) -> RendererPageResidenceIdentity {
        let prepared_page = self
            .prepared_page
            .as_ref()
            .expect("response commit-ready value must retain its prepared Page");
        RendererPageResidenceIdentity::from_parts(
            prepared_page.renderer_owner_local_host_id(),
            prepared_page.renderer_page_id(),
        )
    }

    pub(crate) fn inspector_endpoint(&self) -> moli_core::page::RendererPageInspectorEndpoint {
        self.prepared_page
            .as_ref()
            .expect("response commit-ready value retains its prepared Page")
            .inspector_endpoint()
    }

    pub(crate) fn issue_commit_permit(&self) -> PreparedDocumentPageCommitPermit {
        self.prepared_page
            .as_ref()
            .expect("response commit-ready value must retain its prepared Page")
            .issue_commit_permit()
    }

    pub(crate) async fn commit(
        mut self,
        permit: PreparedDocumentPageCommitPermit,
        configuration: PreparedDocumentPageCommitConfiguration,
    ) -> Result<LoadedNavigation> {
        anyhow::ensure!(
            self.stable_page_target.is_none(),
            "replacement requires an existing Page commit"
        );
        let prepared_page = self
            .prepared_page
            .take()
            .expect("response commit-ready value must retain its prepared Page");
        let built = match prepared_page.start_commit(permit, Some(configuration)) {
            Ok(pending) => pending.await,
            Err(error) => Err(error),
        };
        let built = match built {
            Ok(built) => built,
            Err(error) => {
                if let Some(body_capture) = self.body_capture.take() {
                    body_capture.abort();
                }
                return Err(error.context(format!(
                    "failed to execute scripts for page `{}`",
                    self.requested_url
                )));
            }
        };
        self.finish_committed_document(
            built.page,
            built.pending_download,
            built.page_creation_diagnostics,
            built.page_creation_artifacts,
        )
        .await
    }

    pub(crate) fn start_page_replacement(
        &mut self,
        permit: PreparedDocumentPageCommitPermit,
        page: &Page,
        configuration: PreparedDocumentPageCommitConfiguration,
    ) -> Result<moli_core::runtime::PendingDocumentPageReplacement, RendererPageReplacementError>
    {
        let target = self.stable_page_target.as_ref().ok_or_else(|| {
            RendererPageReplacementError::document_preserved(anyhow::anyhow!(
                "prepared Document has no existing Page target"
            ))
        })?;
        if target.renderer_page != RendererPageResidenceIdentity::from_page(page) {
            return Err(RendererPageReplacementError::document_preserved(
                anyhow::anyhow!("prepared Document belongs to a different Page"),
            ));
        }
        self.prepared_page
            .take()
            .expect("prepared response retains its Document")
            .start_commit_page_replacement(permit, page, Some(configuration))
    }

    pub(crate) fn start_new_document_commit(
        &mut self,
        permit: PreparedDocumentPageCommitPermit,
        configuration: PreparedDocumentPageCommitConfiguration,
    ) -> Result<
        impl std::future::Future<Output = Result<moli_core::runtime::BuiltDocumentPage>>
        + 'static
        + use<>,
    > {
        anyhow::ensure!(
            self.stable_page_target.is_none(),
            "replacement requires an existing Page commit"
        );
        self.prepared_page
            .take()
            .expect("prepared response retains its Document")
            .start_commit(permit, Some(configuration))
    }

    pub(crate) async fn finish_committed_document<PageValue>(
        mut self,
        page: PageValue,
        pending_download: Option<RendererPendingDownloadActivation>,
        diagnostics: RendererPageCreationDiagnostics,
        page_creation_artifacts: RendererPageCreationArtifacts,
    ) -> Result<LoadedNavigation<PageValue>> {
        let body_capture = self
            .body_capture
            .take()
            .expect("response commit-ready value must retain its body capture");
        let body_network_progress_state = self
            .body_network_progress_state
            .take()
            .expect("response commit-ready value must retain body network progress");
        let auxiliary_document_response = self.auxiliary_document_response.take();
        let prepared_progress = match &body_network_progress_state {
            MainDocumentBodyNetworkProgress::Prepared(gate) => Some(gate.clone()),
            _ => None,
        };
        let document_progress_transfer = if let Some(sink) = self.body_completion_sink.take() {
            let timing_started = self.timing_started;
            let timing_enabled = timing_started.is_some();
            let body_timing_url = self.requested_url.to_string();
            let body_progress_source = self.body_progress_source.clone();
            let final_url = self.final_url.clone();
            let response_headers = self.response_headers.clone();
            let response_from_cache = self.response_from_cache;
            tokio::task::spawn_local(async move {
                let body = complete_auxiliary_document_response(
                    auxiliary_document_response,
                    body_capture.resolve().await,
                )
                .await;
                if timing_enabled {
                    tracing::info!(
                        target: "moli_cdp_nav_timing",
                        url = %body_timing_url,
                        stage = "body_capture_ready",
                        elapsed_ms = timing_started
                            .map(|started| started.elapsed().as_millis())
                            .unwrap_or_default(),
                    );
                }
                sink.send(
                    body,
                    body_progress_source,
                    prepared_progress,
                    final_url,
                    response_headers,
                    response_from_cache,
                );
            });
            CompletedDocumentProgressTransfer::new_pending_body(body_network_progress_state)
        } else {
            let body = complete_auxiliary_document_response(
                auxiliary_document_response,
                body_capture.resolve().await,
            )
            .await;
            let captured_body = body.with_context(|| {
                format!(
                    "failed to execute scripts for page `{}`",
                    self.requested_url
                )
            })?;
            if prepared_progress.is_none() {
                self.body_progress_source
                    .emit_body_finished(captured_body.len());
            }
            CompletedDocumentProgressTransfer::new_captured(
                captured_body,
                self.synthetic_body,
                body_network_progress_state,
            )
        };
        let diagnostics = loaded_page_creation_diagnostics_parts(diagnostics);
        Ok(LoadedNavigation {
            page,
            pending_download,
            page_creation_artifacts,
            requested_url: self.requested_url.clone(),
            final_url: self.final_url.clone(),
            request_method: self.request_method.clone(),
            request_headers: std::mem::take(&mut self.request_headers),
            response_status: self.response_status,
            response_headers: std::mem::take(&mut self.response_headers),
            response_from_cache: self.response_from_cache,
            initial_runtime_realms: diagnostics.initial_runtime_realms,
            renderer_output_predecessor: diagnostics.renderer_output_predecessor,
            main_document_commit: self.main_document_commit.take(),
            document_progress_transfer,
            network_error_page: self.network_error_page.take(),
        })
    }
}

impl Drop for ResponseCommitReady {
    fn drop(&mut self) {
        if let Some((response, _)) = self.auxiliary_document_response.take() {
            response.complete(Err(anyhow::Error::new(moli_fetch::FetchCancelled)
                .context("auxiliary navigation was cancelled before commit")));
        }
        if let Some(body_capture) = self.body_capture.take() {
            body_capture.abort();
        }
    }
}

async fn complete_auxiliary_document_response(
    response: Option<(
        moli_core::page::RendererAuxiliaryDocumentResponse,
        ResponseHead,
    )>,
    body: Result<CapturedBody>,
) -> Result<CapturedBody> {
    let Some((producer, head)) = response else {
        return body;
    };
    match body {
        Ok(body) => {
            let bytes = body
                .clone()
                .process_in_worker(|body| body.materialize_bytes())
                .await;
            producer.complete(bytes.map(|bytes| RawResponse::from_head_and_body(head, bytes)));
            Ok(body)
        }
        Err(error) => {
            let error = error
                .downcast::<SharedBodyCaptureError>()
                .unwrap_or_else(|error| {
                    SharedBodyCaptureError(Arc::from(error.into_boxed_dyn_error()))
                });
            producer.complete(Err(error.clone().into()));
            Err(error.into())
        }
    }
}

fn complete_auxiliary_download_response(
    load_inputs: &TargetNavigationLoadInputs,
    head: ResponseHead,
) {
    if let Some(producer) = &load_inputs.auxiliary_document_response {
        // The local reference only needs the disposition to retain its old
        // document. The browser's download owns consumption of the body.
        producer.complete(Ok(RawResponse::from_head_and_body(head, Vec::new())));
    }
}

async fn first_nonempty_response_body_chunk(
    response: &mut StreamingRawResponse,
) -> Result<Option<Vec<u8>>> {
    loop {
        match response.next_chunk().await {
            Some(chunk) if chunk.is_empty() => continue,
            Some(chunk) => return Ok(Some(chunk)),
            None => {
                response
                    .finish()
                    .await
                    .context("failed to read page body from stream")?;
                return Ok(None);
            }
        }
    }
}

fn spawn_streaming_body_capture(
    mut response: StreamingRawResponse,
    initial_chunk: Option<Vec<u8>>,
    body_tx: mpsc::Sender<Vec<u8>>,
    completion_tx: oneshot::Sender<Result<()>>,
    captured: StreamingMainDocumentCapture,
) -> tokio::task::JoinHandle<Result<CapturedBody>> {
    tokio::spawn(async move {
        // Publish completion before closing the parser's body channel, as the
        // transport-backed capture did before sharing errors with both owners.
        let mut renderer_body_tx = Some(body_tx);
        let result = async {
            let mut body = CapturedBodyWriter::default();
            if let Some(chunk) = initial_chunk {
                let chunk = body
                    .append_async(chunk)
                    .await
                    .context("failed to capture page body")?;
                if let Some(body_tx) = renderer_body_tx.as_ref()
                    && body_tx.send(chunk).await.is_err()
                {
                    renderer_body_tx = None;
                }
            }
            while let Some(chunk) = response.next_chunk().await {
                let chunk = body
                    .append_async(chunk)
                    .await
                    .context("failed to capture page body")?;
                if let Some(body_tx) = renderer_body_tx.as_ref()
                    && body_tx.send(chunk).await.is_err()
                {
                    renderer_body_tx = None;
                }
            }
            response
                .finish()
                .await
                .context("failed to read page body from stream")?;
            body.finish_in_place_async()
                .await
                .context("failed to finish captured page body")
        }
        .await;
        if let Ok(body) = &result {
            *captured.lock() = Some(body.clone());
        }
        complete_body_capture(result, completion_tx)
    })
}

fn spawn_captured_body_replay(
    body: CapturedBody,
    body_tx: mpsc::Sender<Vec<u8>>,
    completion_tx: oneshot::Sender<Result<()>>,
) -> tokio::task::JoinHandle<Result<CapturedBody>> {
    tokio::spawn(async move {
        let replay_result = async {
            let mut reader = body
                .clone()
                .process_in_worker(|body| body.chunk_reader(CAPTURED_RAW_REPLAY_CHUNK_SIZE))
                .await
                .context("failed to open captured page body")?;
            let mut renderer_body_tx = Some(body_tx);
            loop {
                let (returned, chunk) = run_body_storage_work(move || {
                    let chunk = reader.next_chunk();
                    Ok((reader, chunk))
                })
                .await?;
                reader = returned;
                let Some(chunk) = chunk.context("failed to replay captured page body")? else {
                    break;
                };
                if let Some(body_tx) = renderer_body_tx.as_ref()
                    && body_tx.send(chunk).await.is_err()
                {
                    renderer_body_tx = None;
                }
            }
            Ok(body)
        }
        .await;
        complete_body_capture(replay_result, completion_tx)
    })
}

/// Both the renderer and the navigation task must observe the same failure.
/// Keep its source chain alive instead of cloning a formatted diagnostic.
#[derive(Clone, Debug, thiserror::Error)]
#[error("main document body transfer failed")]
struct SharedBodyCaptureError(#[source] Arc<dyn std::error::Error + Send + Sync>);

fn complete_body_capture(
    result: Result<CapturedBody>,
    completion_tx: oneshot::Sender<Result<()>>,
) -> Result<CapturedBody> {
    match result {
        Ok(body) => {
            let _ = completion_tx.send(Ok(()));
            Ok(body)
        }
        Err(error) => {
            let error = SharedBodyCaptureError(Arc::from(error.into_boxed_dyn_error()));
            let _ = completion_tx.send(Err(error.clone().into()));
            Err(error.into())
        }
    }
}

/// Inputs captured by the same synchronous transition that claims completion.
/// The target-owned request retains the claim until completion or supersession.
struct BackgroundNavigationClaim {
    load_inputs: TargetNavigationLoadInputs,
    cancellation: FetchCancelHandle,
}

pub(crate) struct BackgroundNavigationLoadJob {
    engine: NavigationEngine,
    page_reservation: RendererDocumentPreparationTarget,
    cancellation: FetchCancelHandle,
    early_result: Option<BackgroundNavigationEarlyResult>,
    load_inputs: TargetNavigationLoadInputs,
    method: String,
    raw_url: String,
    body: Option<bytes::Bytes>,
    body_text: Option<Arc<str>>,
    request_headers: moli_fetch::RequestHeaders,
    body_progress_source: MainDocumentBodyProgressSource,
    /// Browser-context transport/cache state shared with the resident engine.
    ///
    /// The detached job's NavigationEngine handle shares the resident target's
    /// Page policy while retaining this exact browser-resource runtime for the
    /// captured navigation.
    shared_resource_runtime: Option<moli_core::network::BrowserResourceRuntime>,
}

pub(crate) struct PreparedStreamingNavigationResponse {
    reserved_service_worker_client: Option<moli_core::runtime::RendererReservedServiceWorkerClient>,
    body_completion_sink: Option<BackgroundNavigationBodyCompletionSink>,
    engine: NavigationEngine,
    page_reservation: RendererDocumentPreparationTarget,
    load_inputs: TargetNavigationLoadInputs,
    requested_url: Url,
    request_method: String,
    request_headers: moli_fetch::RequestHeaders,
    response: StreamingRawResponse,
    network_observation_journal: NetworkObservationJournal,
    response_code: Option<u16>,
    response_headers_override: Vec<(String, Vec<u8>)>,
    body_progress_source: MainDocumentBodyProgressSource,
    shared_resource_runtime: Option<moli_core::network::BrowserResourceRuntime>,
    reply_boundary: RendererReplyBoundary,
}

pub(crate) struct BackgroundNavigationEarlyResult {
    sender: BackgroundEventSender,
    reply_to: NavigationReplyTarget,
    result_payload: Value,
}

pub(crate) struct BackgroundNavigationBodyCompletionSink {
    sender:
        tokio::sync::mpsc::UnboundedSender<crate::domains::page::BackgroundNavigationCompletion>,
    token: DocumentNavigationToken,
    state: NavigationDispatchState,
}

impl BackgroundNavigationBodyCompletionSink {
    pub(crate) fn new(
        sender: tokio::sync::mpsc::UnboundedSender<
            crate::domains::page::BackgroundNavigationCompletion,
        >,
        token: DocumentNavigationToken,
        state: NavigationDispatchState,
    ) -> Self {
        Self {
            sender,
            token,
            state,
        }
    }

    fn send(
        self,
        body: Result<CapturedBody>,
        body_progress_source: MainDocumentBodyProgressSource,
        prepared_progress: Option<MainDocumentProgressGate>,
        final_url: Url,
        response_headers: Vec<(String, Vec<u8>)>,
        response_from_cache: bool,
    ) {
        let _ = self.sender.send(
            crate::domains::page::BackgroundNavigationCompletion::main_document_body(
                self.token,
                self.state,
                body,
                false,
                body_progress_source,
                prepared_progress,
                final_url,
                response_headers,
                response_from_cache,
            ),
        );
    }
}

impl BackgroundNavigationEarlyResult {
    pub(crate) fn new(
        sender: BackgroundEventSender,
        reply_to: NavigationReplyTarget,
        result_payload: Value,
    ) -> Self {
        Self {
            sender,
            reply_to,
            result_payload,
        }
    }

    fn emit(self) -> bool {
        self.sender
            .send(BackgroundProtocolEvent::command_success(
                Some(self.reply_to.command_id),
                self.reply_to.session_id.as_deref(),
                self.result_payload,
            ))
            .is_ok()
    }
}

impl BackgroundNavigationLoadJob {
    fn emit_early_result_for_successful_document(
        early_result: &mut Option<BackgroundNavigationEarlyResult>,
        navigation: &Result<NavigationLoadOutcome>,
    ) -> bool {
        let is_successful_document = match navigation {
            Ok(NavigationLoadOutcome::ResponseCommitReady(navigation)) => {
                navigation.network_error_page.is_none()
            }
            _ => false,
        };
        if !is_successful_document {
            return false;
        }
        early_result
            .take()
            .is_some_and(BackgroundNavigationEarlyResult::emit)
    }

    pub(crate) async fn run(
        self,
        body_completion_sink: Option<BackgroundNavigationBodyCompletionSink>,
    ) -> (Result<NavigationLoadOutcome>, bool) {
        self.run_at_boundary(body_completion_sink, RendererReplyBoundary::DocumentCommit)
            .await
    }

    pub(crate) async fn run_at_boundary(
        mut self,
        body_completion_sink: Option<BackgroundNavigationBodyCompletionSink>,
        reply_boundary: RendererReplyBoundary,
    ) -> (Result<NavigationLoadOutcome>, bool) {
        let timing_started = moli_trace::cdp_nav_timing_enabled().then(std::time::Instant::now);
        let timing_url = self.raw_url.clone();
        let mut engine = self.engine;
        let mut early_result = self.early_result.take();
        if let Some(resource_runtime) = self.shared_resource_runtime.take()
            && let Err(error) = engine.adopt_registered_resource_runtime(resource_runtime)
        {
            return (Err(error), false);
        }
        let mut early_result_sent = false;
        // Retained command workflows poll this job on the caller's stack.
        // Keep the large navigation state machine on the heap.
        let navigation = Box::pin(async {
            if let Some(navigation) = load_inline_html_navigation_with_engine_async(
                &mut engine,
                self.page_reservation.clone(),
                &self.load_inputs,
                &self.method,
                &self.raw_url,
                self.request_headers.clone(),
                reply_boundary,
            )
            .await
            {
                early_result_sent =
                    Self::emit_early_result_for_successful_document(&mut early_result, &navigation);
                return navigation;
            }

            if let Some(navigation) = load_data_url_navigation_with_engine_async(
                &mut engine,
                self.page_reservation.clone(),
                &self.load_inputs,
                &self.method,
                &self.raw_url,
                self.request_headers.clone(),
                reply_boundary,
            )
            .await
            {
                early_result_sent =
                    Self::emit_early_result_for_successful_document(&mut early_result, &navigation);
                return navigation;
            }

            ensure_url_not_blocked_for_load_inputs(&self.load_inputs, &self.raw_url)?;
            if let Some(resource) = &self.load_inputs.blob_resource {
                let url = Url::parse(&self.raw_url)?;
                if let Some(response) = resource
                    .response(&url, &self.method, &self.request_headers.to_byte_strings())
                    .await
                {
                    let (head, bytes) = response?.into_byte_parts();
                    let body = CapturedBody::from_bytes(bytes);
                    let navigation = prepare_navigation_from_captured_raw_response_with_engine_async(
                        &mut engine,
                        self.page_reservation.clone(),
                        &self.load_inputs,
                        url,
                        self.method.clone(),
                        self.request_headers.clone(),
                        head,
                        body,
                        self.body_progress_source.clone(),
                        NetworkObservationJournal::default(),
                        None,
                        false,
                        reply_boundary,
                    )
                    .await
                    .map(NavigationLoadOutcome::response_commit_ready);
                    early_result_sent =
                        Self::emit_early_result_for_successful_document(&mut early_result, &navigation);
                    return navigation;
                }
            }
            if self.load_inputs.network_offline {
                // Emulated offline is a network failure, not a protocol error.
                // Report it like any other transport failure: commit a
                // browser-owned error page so Page.navigate resolves with an
                // `errorText` and the target stays responsive (Chromium
                // reports net::ERR_INTERNET_DISCONNECTED here).
                let requested_url = Url::parse(&self.raw_url)
                    .with_context(|| format!("failed to parse request url `{}`", self.raw_url))?;
                tracing::debug!(
                    url = %self.raw_url,
                    network_error_text = NavigationNetworkErrorKind::InternetDisconnected.error_text(),
                    "main document blocked by emulated offline conditions"
                );
                return prepare_network_error_page_navigation_with_engine_async(
                    &mut engine,
                    self.page_reservation,
                    &self.load_inputs,
                    requested_url,
                    self.method,
                    self.request_headers,
                    NavigationNetworkErrorKind::InternetDisconnected.error_text().to_owned(),
                    reply_boundary,
                )
                .await;
            }

            let requested_url = Url::parse(&self.raw_url)
                .with_context(|| format!("failed to parse request url `{}`", self.raw_url))?;
            let resource_storage = self.load_inputs.resource_storage_handles();
            let navigation_response = engine
                .fetch_navigation_streaming_raw_response_bytes_with_storage_async(
                    resource_storage.into_navigation_storage(),
                    self.load_inputs.navigation_initiator_url.as_ref(),
                    self.load_inputs.browser_navigation_kind,
                    self.load_inputs.infer_navigation_referrer,
                    self.load_inputs.navigation_request_metadata.clone(),
                    self.load_inputs.navigation_request_origin.clone(),
                    self.load_inputs.local_file_access,
                    &self.method,
                    &self.raw_url,
                    self.body,
                    self.body_text,
                    self.request_headers.clone(),
                    None,
                    self.cancellation.clone(),
                )
                .await;
            let navigation_response = match navigation_response {
                Ok(response) => response,
                Err(error) => {
                    if let Some(failure) = error.downcast_ref::<NetworkFetchFailureContext>() {
                        let unreachable_url = failure
                            .request_context()
                            .map(|request_context| request_context.current_url().clone())
                            .unwrap_or_else(|| requested_url.clone());
                        if let Some(request_context) = failure.request_context() {
                            self.body_progress_source.emit_failed_request_progress(
                                request_context.redirect_chain(),
                                failure.observation_journal(),
                            );
                        } else {
                            self.body_progress_source
                                .emit_failed_initial_request_extra_info(
                                    failure.observation_journal(),
                                );
                        }
                        if moli_fetch::is_fetch_cancelled(&error) {
                            return Err(error);
                        }
                        tracing::debug!(
                            url = %self.raw_url,
                            error = ?error,
                            network_error_text = failure.network_error_text(),
                            "main document transport failed before response metadata"
                        );
                        return prepare_network_error_page_navigation_with_engine_async(
                            &mut engine,
                            self.page_reservation,
                            &self.load_inputs,
                            unreachable_url,
                            self.method,
                            self.request_headers,
                            failure.network_error_text().to_owned(),
                            reply_boundary,
                        )
                        .await;
                    }
                    return Err(error.context(format!("failed to fetch page `{}`", self.raw_url)));
                }
            };
            let (response, network_observation_journal) = navigation_response
                .fetch_result
                .into_parts_with_observation_journal();
            let reserved_service_worker_client = navigation_response.reserved_service_worker_client;
            let document_fetch_context_seed = navigation_response.document_fetch_context_seed;
            let defer_early_result_until_document_decision =
                response_status_may_use_http_error_page(response.status)
                    || moli_web_mime::NavigationMimeSniffer::new(
                        response.final_url.scheme(),
                        &response.headers,
                    )
                    .mime_type()
                    .is_none_or(|mime| !moli_web_mime::is_supported_document_mime_type(mime));
            if !super::downloads::response_headers_indicate_download(&response.headers)
                && !response_status_has_no_content(response.status)
                && !defer_early_result_until_document_decision
                && let Some(early_result) = early_result.take()
            {
                early_result_sent = early_result.emit();
            }
            let navigation = build_navigation_from_streaming_raw_response_with_engine_async(
                &mut engine,
                self.page_reservation,
                &self.load_inputs,
                requested_url,
                self.method,
                self.request_headers,
                response,
                network_observation_journal,
                None,
                Vec::new(),
                self.body_progress_source,
                body_completion_sink,
                reserved_service_worker_client,
                CommittedDocumentResourceSource::Navigation(Box::new(document_fetch_context_seed)),
                reply_boundary,
            )
            .await;
            if defer_early_result_until_document_decision {
                early_result_sent =
                    Self::emit_early_result_for_successful_document(&mut early_result, &navigation);
            }
            navigation
        })
        .await;
        if let Some(started) = timing_started {
            tracing::info!(
                target: "moli_cdp_nav_timing",
                url = %timing_url,
                stage = "background_navigation_job_done",
                elapsed_ms = started.elapsed().as_millis(),
            );
        }
        (navigation, early_result_sent)
    }
}

impl PreparedStreamingNavigationResponse {
    pub(crate) fn with_service_worker_client(
        mut self,
        client: Option<moli_core::runtime::RendererReservedServiceWorkerClient>,
    ) -> Self {
        self.reserved_service_worker_client = client;
        self
    }

    pub(crate) fn with_body_completion_sink(
        mut self,
        sink: BackgroundNavigationBodyCompletionSink,
    ) -> Self {
        self.body_completion_sink = Some(sink);
        self
    }

    pub(crate) async fn run(mut self) -> Result<NavigationLoadOutcome> {
        let mut engine = self.engine;
        if let Some(resource_runtime) = self.shared_resource_runtime.take()
            && let Err(error) = engine.adopt_registered_resource_runtime(resource_runtime)
        {
            return Err(error);
        }
        build_navigation_from_streaming_raw_response_with_engine_async(
            &mut engine,
            self.page_reservation,
            &self.load_inputs,
            self.requested_url,
            self.request_method,
            self.request_headers,
            self.response,
            self.network_observation_journal,
            self.response_code,
            self.response_headers_override,
            self.body_progress_source,
            self.body_completion_sink,
            self.reserved_service_worker_client,
            CommittedDocumentResourceSource::Synthetic,
            self.reply_boundary,
        )
        .await
    }
}

#[cfg(test)]
pub(crate) fn decode_data_url_body(raw_url: &str) -> Option<Result<Vec<u8>>> {
    decode_data_url_response(raw_url).map(|result| result.map(|response| response.body))
}

pub(crate) struct DecodedDataUrlResponse {
    pub content_type: String,
    pub body: Vec<u8>,
}

struct DecodedDataUrlNavigationResponse {
    requested_url: Url,
    response: RawResponse,
}

struct InlineHtmlNavigationSource {
    document_url: Url,
    html: String,
    response_headers: Vec<(String, Vec<u8>)>,
}

pub(crate) fn decode_data_url_response(raw_url: &str) -> Option<Result<DecodedDataUrlResponse>> {
    let data_url = DataUrl::process(raw_url).ok()?;
    let content_type = data_url.mime_type().to_string();
    Some(
        data_url
            .decode_to_vec()
            .map(|(body, _fragment)| DecodedDataUrlResponse { content_type, body })
            .context("failed to decode data url body"),
    )
}

fn decoded_data_url_navigation_response(
    raw_url: &str,
) -> Option<Result<DecodedDataUrlNavigationResponse>> {
    let decoded = decode_data_url_response(raw_url)?;
    Some(decoded.and_then(|decoded| {
        let requested_url = Url::parse(raw_url).context("failed to parse data url")?;
        let response = RawResponse::from_head_and_body(
            ResponseHead {
                status_text: None,
                final_url: requested_url.clone(),
                status: 200,
                headers: vec![(
                    "Content-Type".to_owned(),
                    moli_fetch::header_value_from_byte_string(&decoded.content_type)
                        .expect("serialized MIME types contain ByteStrings"),
                )],
                request_cookie_report: None,
                request_include_credentials: false,
                cookie_set_reports: Vec::new(),
                redirected: false,
                redirect_chain: Vec::new(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                negotiated_http_version: None,
            },
            decoded.body,
        );
        Ok(DecodedDataUrlNavigationResponse {
            requested_url,
            response,
        })
    }))
}

pub(crate) fn decode_text_html_data_url(raw_url: &str) -> Option<Result<String>> {
    if let Some(payload) = raw_url.strip_prefix("data:text/html,")
        && payload.contains('#')
    {
        // CDP/Page tests and callers historically pass raw inline HTML here.
        // Preserve unescaped fragment markers inside that legacy HTML payload.
        return Some(Ok(payload.to_owned()));
    }

    let data_url = DataUrl::process(raw_url).ok()?;
    if !data_url.mime_type().matches("text", "html") {
        return None;
    }
    Some(
        data_url
            .decode_to_vec()
            .context("failed to decode text/html data url body")
            .and_then(|(body, _fragment)| {
                String::from_utf8(body).context("failed to decode text/html data url text")
            }),
    )
}

fn inline_html_navigation_source(raw_url: &str) -> Option<Result<InlineHtmlNavigationSource>> {
    if Url::parse(raw_url).is_ok_and(|url| moli_url::is_about_blank(&url)) {
        return Some(
            Url::parse(raw_url)
                .map(|document_url| InlineHtmlNavigationSource {
                    document_url,
                    html: ABOUT_BLANK_DOCUMENT_HTML.to_owned(),
                    response_headers: vec![("content-type".into(), "text/html".into())],
                })
                .context("failed to parse about:blank url"),
        );
    }

    let html = decode_text_html_data_url(raw_url)?;
    Some(html.and_then(|html| {
        let content_type = DataUrl::process(raw_url)
            .ok()
            .map(|data_url| data_url.mime_type().to_string())
            .unwrap_or_else(|| "text/html".to_owned());
        Url::parse(raw_url)
            .map(|document_url| InlineHtmlNavigationSource {
                document_url,
                html,
                response_headers: vec![(
                    "Content-Type".into(),
                    moli_fetch::header_value_from_byte_string(&content_type)
                        .expect("serialized MIME types contain ByteStrings"),
                )],
            })
            .context("failed to parse data url")
    }))
}

async fn load_inline_html_navigation_with_engine_async(
    engine: &mut NavigationEngine,
    page_reservation: RendererDocumentPreparationTarget,
    load_inputs: &TargetNavigationLoadInputs,
    method: &str,
    raw_url: &str,
    request_headers: moli_fetch::RequestHeaders,
    reply_boundary: RendererReplyBoundary,
) -> Option<Result<NavigationLoadOutcome>> {
    let source = inline_html_navigation_source(raw_url)?;
    Some(
        async {
            let InlineHtmlNavigationSource {
                document_url,
                html,
                response_headers,
            } = source?;
            let head = ResponseHead {
                status_text: None,
                final_url: document_url.clone(),
                status: 200,
                headers: response_headers,
                request_cookie_report: None,
                request_include_credentials: false,
                cookie_set_reports: Vec::new(),
                redirected: false,
                redirect_chain: Vec::new(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                negotiated_http_version: None,
            };
            prepare_navigation_from_captured_raw_response_with_engine_async(
                engine,
                page_reservation,
                load_inputs,
                document_url,
                method.to_owned(),
                request_headers,
                head,
                CapturedBody::from_string(html),
                MainDocumentBodyProgressSource::default(),
                NetworkObservationJournal::default(),
                None,
                true,
                reply_boundary,
            )
            .await
            .map(NavigationLoadOutcome::response_commit_ready)
        }
        .await,
    )
}

async fn load_data_url_navigation_with_engine_async(
    engine: &mut NavigationEngine,
    page_reservation: RendererDocumentPreparationTarget,
    load_inputs: &TargetNavigationLoadInputs,
    method: &str,
    raw_url: &str,
    request_headers: moli_fetch::RequestHeaders,
    reply_boundary: RendererReplyBoundary,
) -> Option<Result<NavigationLoadOutcome>> {
    let source = decoded_data_url_navigation_response(raw_url)?;
    Some(
        async {
            let DecodedDataUrlNavigationResponse {
                requested_url,
                response,
            } = source?;
            let head = response.head();
            let body = CapturedBody::from_bytes(response.clone_body_bytes());
            prepare_navigation_from_captured_raw_response_with_engine_async(
                engine,
                page_reservation,
                load_inputs,
                requested_url,
                method.to_owned(),
                request_headers,
                head,
                body,
                MainDocumentBodyProgressSource::default(),
                NetworkObservationJournal::default(),
                None,
                false,
                reply_boundary,
            )
            .await
            .map(NavigationLoadOutcome::response_commit_ready)
        }
        .await,
    )
}

async fn build_navigation_from_streaming_raw_response_with_engine_async(
    engine: &mut NavigationEngine,
    page_reservation: RendererDocumentPreparationTarget,
    load_inputs: &TargetNavigationLoadInputs,
    requested_url: Url,
    request_method: String,
    request_headers: moli_fetch::RequestHeaders,
    mut response: StreamingRawResponse,
    network_observation_journal: NetworkObservationJournal,
    response_code: Option<u16>,
    response_headers_override: Vec<(String, Vec<u8>)>,
    body_progress_source: MainDocumentBodyProgressSource,
    body_completion_sink: Option<BackgroundNavigationBodyCompletionSink>,
    reserved_service_worker_client: Option<moli_core::runtime::RendererReservedServiceWorkerClient>,
    resource_source: CommittedDocumentResourceSource,
    reply_boundary: RendererReplyBoundary,
) -> Result<NavigationLoadOutcome> {
    let timing_enabled = moli_trace::cdp_nav_timing_enabled();
    let timing_started = std::time::Instant::now();
    let network_extra_info_available = network_observation_journal
        .has_response_observation_for_redirect_hop(response.redirect_chain.len());
    let response_status = response_code.unwrap_or(response.status);
    let has_header_override = !response_headers_override.is_empty();
    let response_headers = if has_header_override {
        response_headers_override
    } else {
        response.headers.clone()
    };
    let mut response_cookie_reports = response.cookie_set_reports.clone();
    if has_header_override {
        engine.ensure_resource_runtime_ready_for_navigation_storage(
            load_inputs
                .resource_storage_handles()
                .into_navigation_storage(),
        )?;
        response_cookie_reports.extend(apply_intercepted_navigation_response_effects(
            &engine
                .resource_request_client()
                .context("resource request client unavailable")?,
            load_inputs,
            &requested_url,
            &request_method,
            &response.final_url,
            response_status,
            &response_headers,
            &response.redirect_chain,
            InterceptedResponseKind::Continue {
                previous_headers: &response.headers,
            },
        )?);
    }
    if response_status_has_no_content(response_status) {
        // Ignore the response before preparing a renderer or consuming its body.
        // In particular, Fetch.continueResponse can turn an open 200 stream into
        // a 204/205; dropping that stream cancels it without waiting for EOF.
        let mut head = response.head();
        head.status = response_status;
        head.headers = response_headers;
        head.cookie_set_reports = response_cookie_reports;
        return Ok(no_content_navigation_from_response(
            head,
            network_observation_journal,
            &body_progress_source,
        ));
    }
    let initial_request_cookie_report = response.request_cookie_report.clone();
    let response_from_cache = response.from_cache;
    let negotiated_http_version = response.negotiated_http_version;
    let final_url = response.final_url.clone();
    let redirect_chain = response.redirect_chain.clone();
    let navigation_mime_type = response
        .sniff_navigation_mime_type(&response_headers)
        .await?;
    let body_progress_source =
        body_progress_source.with_response_mime_type(navigation_mime_type.clone());
    let network_events = CompletedMainDocumentNetworkEvents::new(
        initial_request_cookie_report.clone(),
        response_status,
        response_headers.clone(),
        response_cookie_reports.clone(),
        redirect_chain.clone(),
        network_extra_info_available,
        response_from_cache,
    )
    .with_response_mime_type(navigation_mime_type.clone())
    .with_negotiated_http_version(negotiated_http_version)
    .with_network_observation_journal(network_observation_journal.clone());

    if super::downloads::response_headers_indicate_download(&response_headers)
        || !moli_web_mime::is_supported_document_mime_type(&navigation_mime_type)
    {
        let mut head = response.head();
        head.status = response_status;
        head.headers = response_headers;
        head.cookie_set_reports = response_cookie_reports;
        complete_auxiliary_download_response(load_inputs, head);
        return Ok(NavigationLoadOutcome::download(DownloadNavigation {
            final_url,
            progress_transfer: CompletedDownloadProgressTransfer::new_streaming(
                response,
                body_progress_source.completed_body_network_events(network_events),
            ),
        }));
    }
    let fetch_subresource_interception_classes = load_inputs.fetch_subresource_interception;
    body_progress_source.emit_response_metadata(
        initial_request_cookie_report.as_ref(),
        &response.redirect_chain,
        &final_url,
        response_status,
        &response_headers,
        &response_cookie_reports,
        &network_observation_journal,
        network_extra_info_available,
        response_from_cache,
        negotiated_http_version,
    );
    if timing_enabled {
        tracing::info!(
            target: "moli_cdp_nav_timing",
            url = %requested_url,
            stage = "response_metadata_ready",
            elapsed_ms = timing_started.elapsed().as_millis(),
        );
    }
    let body_network_progress_state =
        body_progress_source.body_network_progress_for_completed_events(network_events);
    let body_progress_source_for_body_finish = body_progress_source.clone();
    let initial_body_chunk = if response_status_may_use_http_error_page(response_status) {
        match first_nonempty_response_body_chunk(&mut response).await? {
            Some(chunk) => Some(chunk),
            None => {
                let body =
                    CapturedBody::from_string(http_error_page_html(&final_url, response_status));
                return prepare_browser_owned_error_page_navigation_with_engine_async(
                    engine,
                    page_reservation,
                    load_inputs,
                    final_url,
                    request_method,
                    request_headers,
                    HTTP_RESPONSE_CODE_FAILURE_ERROR_TEXT.to_owned(),
                    body,
                    reply_boundary,
                )
                .await
                .map(NavigationLoadOutcome::response_commit_ready);
            }
        }
    } else {
        None
    };

    // Preserve response bytes until the renderer selects the document encoding,
    // including XML charsets and BOMs.
    let (body_tx, body_rx) = mpsc::channel(EXTERNAL_RAW_BODY_CHANNEL_CAPACITY);
    let (completion_tx, completion_rx) = oneshot::channel();
    let raw_body = moli_core::runtime::ExternalRawDocumentBodyStream::new(body_rx, completion_rx)
        .with_navigation_mime_type(navigation_mime_type);
    let page_storage = load_inputs.page_storage_handles();
    let main_document_commit = load_inputs
        .main_document_commit_for_final_url(&final_url, None)
        .map(Arc::new);
    let prepared_future = engine
        .prepare_streaming_raw_page_from_external_body_with_storage_and_inspector_session_restores_async(
            page_reservation,
            load_inputs.window_identity.clone(),
            page_storage.into_navigation_storage(),
            requested_url.clone(),
            final_url.clone(),
            load_inputs.navigation_initiator_url.clone(),
            response.redirected,
            redirect_chain,
            response_status,
            response_headers.clone(),
            raw_body,
            load_inputs.document_start_scripts.clone(),
            load_inputs.runtime_bindings.clone(),
            load_inputs
                .runtime_inspector_session_restore_snapshots
                .clone(),
            load_inputs.extra_http_headers.clone(),
            load_inputs.script_execution_disabled,
            load_inputs.bypass_content_security_policy,
            load_inputs.emulated_media.clone(),
            load_inputs.viewport_surface,
            load_inputs.network_offline,
            load_inputs.blocked_url_patterns.clone(),
            fetch_subresource_interception_classes,
            PageVmInitStage::DomContentLoaded,
            reply_boundary,
            load_inputs.root_frame_id.clone(),
            resource_source,
            reserved_service_worker_client,
            main_document_commit.as_deref().cloned(),
            load_inputs.navigation_history.clone(),
        );
    let prepared_future = async {
        prepared_future
            .await
            .context("failed to prepare streaming raw page")
    };
    let auxiliary_document_response =
        load_inputs
            .auxiliary_document_response
            .as_ref()
            .map(|producer| {
                let mut head = response.head();
                head.status = response_status;
                head.headers = response_headers.clone();
                head.cookie_set_reports = response_cookie_reports.clone();
                (producer.clone(), head)
            });
    let streaming_body = StreamingMainDocumentCapture::default();
    let body_capture_task = spawn_streaming_body_capture(
        response,
        initial_body_chunk,
        body_tx,
        completion_tx,
        streaming_body.clone(),
    );
    let prepare_await_started = std::time::Instant::now();
    let prepared_page = match prepared_future.await {
        Ok(prepared_page) => prepared_page,
        Err(error) => {
            body_capture_task.abort();
            return Err(error.context(format!("failed to prepare page `{}`", requested_url)));
        }
    };
    if timing_enabled {
        tracing::info!(
            target: "moli_cdp_nav_timing",
            url = %requested_url,
            stage = "response_commit_ready",
            phase_ms = prepare_await_started.elapsed().as_millis(),
            elapsed_ms = timing_started.elapsed().as_millis(),
        );
    }
    Ok(NavigationLoadOutcome::response_commit_ready(
        ResponseCommitReady {
            stable_page_target: load_inputs
                .document_replacement
                .as_ref()
                .map(|replacement| replacement.identity.clone()),
            auxiliary_document_response,
            prepared_page: Some(prepared_page),
            body_capture: Some(ResponseCommitBodyCapture {
                task: body_capture_task,
                captured_body: None,
                streaming_body: Some(streaming_body),
            }),
            body_completion_sink,
            body_progress_source: body_progress_source_for_body_finish,
            body_network_progress_state: Some(body_network_progress_state),
            synthetic_body: false,
            requested_url,
            final_url,
            request_method,
            request_headers,
            response_status,
            response_headers,
            response_from_cache,
            timing_started: timing_enabled.then_some(timing_started),
            main_document_commit,
            network_error_page: None,
        },
    ))
}

impl CdpConnection {
    fn claim_background_navigation(
        &mut self,
        token: &DocumentNavigationToken,
        navigation: &NavigationDispatchState,
        additional_cancellation: Option<FetchCancelHandle>,
    ) -> Result<BackgroundNavigationClaim, BackgroundNavigationClaimError> {
        if token.target_id != navigation.frame_id || token.loader_id != navigation.loader_id {
            return Err(BackgroundNavigationClaimError::Stale);
        }
        let (browser_context_id, _) = self
            .target_owner_identity_for_owner(navigation.owner())
            .filter(|(_, target_id)| target_id.as_deref() == Some(token.target_id.as_str()))
            .ok_or(BackgroundNavigationClaimError::Stale)?;
        let target_page = self.target_page_residence_identity_for_owner(navigation.owner());
        let slot = &mut self
            .browser_context_by_id_mut(&browser_context_id)
            .and_then(|context| context.page_target_mut(&token.target_id))
            .ok_or(BackgroundNavigationClaimError::Stale)?
            .runtime_slot;
        // This is the only pending-request lookup. Capture replacement authority
        // from its returned cancellation handle, never from an ambient request.
        let cancellation =
            slot.claim_background_navigation_completion(token, additional_cancellation)?;
        let document_replacement =
            slot.loaded_page()
                .zip(target_page)
                .map(|(page, target_page)| CapturedPageReplacement {
                    target: document_replacement_for_navigation(
                        page.document_replacement_target(cancellation.clone()),
                        navigation.request_load_policy,
                        navigation.initial_document_environment.clone(),
                    ),
                    identity: StablePageNavigationCommitTarget {
                        target_page,
                        renderer_page: RendererPageResidenceIdentity::from_page(page),
                    },
                });
        let mut load_inputs = self.navigation_request_load_inputs(navigation);
        load_inputs.document_replacement = document_replacement;
        Ok(BackgroundNavigationClaim {
            load_inputs,
            cancellation,
        })
    }

    fn navigation_load_inputs_for_navigation(
        &self,
        token: Option<&DocumentNavigationToken>,
        navigation: &NavigationDispatchState,
    ) -> Result<TargetNavigationLoadInputs> {
        let token = token
            .filter(|token| {
                token.target_id == navigation.frame_id
                    && token.loader_id == navigation.loader_id
                    && self.accepts_pending_document_navigation_for_owner(navigation.owner(), token)
            })
            .ok_or(moli_fetch::FetchCancelled)?;
        let mut inputs = self.navigation_request_load_inputs(navigation);
        inputs.document_replacement = self
            .runtime_session_owner_slot_for_owner(navigation.owner())
            .and_then(|slot| {
                let page_slot = slot.page_slot();
                let cancellation = page_slot.document_navigation_cancellation_handle(token)?;
                let page = page_slot.loaded_page()?;
                Some(CapturedPageReplacement {
                    target: document_replacement_for_navigation(
                        page.document_replacement_target(cancellation),
                        navigation.request_load_policy,
                        navigation.initial_document_environment.clone(),
                    ),
                    identity: StablePageNavigationCommitTarget {
                        target_page: self
                            .target_page_residence_identity_for_owner(navigation.owner())?,
                        renderer_page: RendererPageResidenceIdentity::from_page(page),
                    },
                })
            });
        Ok(inputs)
    }

    fn navigation_request_load_inputs(
        &self,
        navigation: &NavigationDispatchState,
    ) -> TargetNavigationLoadInputs {
        let group = self.navigation_browsing_context_group_for_owner(
            navigation.owner(),
            navigation.request_load_policy == NavigationRequestLoadPolicy::BrowserInitiated,
        );
        let mut inputs = apply_navigation_request_load_policy(
            self.navigation_load_inputs_for_owner(navigation.owner()),
            navigation.request_load_policy,
        )
        .with_main_document_commit_seed(
            RendererMainDocumentCommitSeed::from_navigation(navigation)
                .with_browsing_context_group(group),
        )
        .with_navigation_history(navigation.navigation_history.clone());
        inputs.local_file_access = navigation.request_load_policy.local_file_access(
            self.local_file_policy(),
            navigation.navigation_initiator.as_ref(),
        );
        inputs.auxiliary_document_response = navigation.auxiliary_document_response.clone();
        inputs.blob_resource = navigation.blob_resource.clone();
        if let Some(initiator) = navigation.navigation_initiator.as_ref() {
            inputs.navigation_initiator_url = Some(initiator.url().clone());
            inputs.navigation_request_metadata = Some(initiator.request_metadata());
            inputs.navigation_request_origin = Some(initiator.origin());
        }
        inputs.redirect_headers = navigation.redirect_headers.clone();
        inputs.redirect_chain = navigation.redirect_chain.clone();
        inputs
    }

    pub(crate) fn prepared_document_commit_configuration_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        final_url: &Url,
    ) -> Result<PreparedDocumentPageCommitConfiguration> {
        let idle_override = self.idle_override_for_navigation(owner, final_url);
        let load_inputs = self.navigation_load_inputs_for_owner(owner);
        let debugger_enabled = self
            .page_navigation_engine_for_load_inputs(&load_inputs)
            .map(NavigationEngine::debugger_enabled)
            .unwrap_or_else(|| {
                self.standalone_navigation_engine
                    .runtime_config()
                    .debugger_enabled()
            });
        let document_settings =
            load_inputs.document_settings_snapshot(idle_override, debugger_enabled);
        // The renderer runtime is shared by the BrowserContext, but each Page
        // target owns its NavigationEngine and may have a different transport
        // identity. Resolve through that target's engine at the commit
        // boundary instead of copying whichever runtime another target most
        // recently registered on the shared renderer context.
        let browser_resource_runtime = self
            .ensure_resource_request_client_for_navigation_load_inputs(&load_inputs)?
            .browser_resource_runtime();
        let navigator_identity = load_inputs
            .navigator_identity_override
            .clone()
            .or_else(|| self.global_browser_identity_override.clone())
            .unwrap_or_else(|| self.base_browser_identity.clone());
        Ok(PreparedDocumentPageCommitConfiguration {
            web_mcp_invocation: None,
            document_start_scripts: load_inputs.document_start_scripts,
            runtime_bindings: load_inputs.runtime_bindings,
            runtime_inspector_session_restore_snapshots: load_inputs
                .runtime_inspector_session_restore_snapshots,
            // `Page.createIsolatedWorld` is Document-scoped. Only renderer
            // inspector restore snapshots recreate persistent utility worlds;
            // bare worlds must not cross a navigation.
            runtime_isolated_worlds: Vec::new(),
            permission_overrides: load_inputs.permission_overrides,
            extra_http_headers: load_inputs.extra_http_headers,
            document_settings,
            browser_resource_runtime,
            navigator_identity,
            network_offline: load_inputs.network_offline,
            bypass_service_worker: load_inputs.bypass_service_worker,
            cache_disabled: load_inputs.cache_disabled,
            blocked_url_patterns: load_inputs.blocked_url_patterns,
            fetch_subresource_interception: load_inputs.fetch_subresource_interception,
        })
    }

    fn idle_override_for_navigation(
        &mut self,
        owner: &CommandOwnerScope,
        final_url: &Url,
    ) -> Option<moli_core::page::EmulatedIdleOverride> {
        // Chromium stores this override on RenderFrameHostImpl's IdleManager,
        // not on the DevTools target. Preserve it only while a same-site
        // navigation can retain that frame-host state; a cross-site renderer
        // replacement must start with the actual idle state.
        let page = self
            .runtime_session_owner_slot_for_owner(owner)?
            .loaded_page()?;
        moli_site::same_site_urls(page.final_url(), final_url, true)
            .then(|| page.idle_override())
            .flatten()
    }

    pub(crate) fn start_initial_document_page_ensure_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
    ) -> Result<Option<PendingInitialDocumentPageBuild>> {
        let Some(runtime_slot) = self.runtime_session_owner_slot_for_owner(owner) else {
            return Ok(None);
        };
        if runtime_slot.has_loaded_page() {
            return Ok(None);
        }
        if !self.runtime_session_owner_target_is_initial_about_blank_for_owner(owner) {
            return Ok(None);
        }
        // Session attachment is a target operation, not a Document command.
        // Chromium's Target.attachToTarget binds to the existing
        // DevToolsAgentHost even while its frame is navigating. If the target
        // already has a replacement navigation, that navigation owns the next
        // Page installation; starting an initial about:blank build would race
        // it, while rejecting the ensure would incorrectly reject attachment.
        // Treat this as an already-satisfied ensure and let the exact
        // target-owned navigation install the replacement Document.
        if self.has_pending_document_navigation_for_owner(owner) {
            return Ok(None);
        }

        self.start_initial_empty_document_page_build_for_owner(owner)
    }

    fn runtime_session_owner_target_is_initial_about_blank_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> bool {
        self.runtime_session_owner_record_is_on_initial_empty_document_for_owner(owner)
            == Some(true)
    }

    /// Returns whether the materialized initial `about:blank` still needs to
    /// be replaced by the target URL.
    ///
    /// This is a structural lifecycle query.  It deliberately does not look
    /// at `waitForDebuggerOnStart`: the explicit debugger-resume path uses it
    /// after the paused session has been released.
    pub(crate) fn runtime_session_owner_needs_initial_document_navigation_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> bool {
        self.runtime_session_owner_pending_initial_navigation_url_for_owner(owner)
            .is_some()
            && !self.has_pending_document_navigation_for_owner(owner)
    }

    /// Returns whether an ordinary Page/Target command may opportunistically
    /// start the initial target-URL navigation.
    ///
    /// A target created with `waitForDebuggerOnStart` must remain on its
    /// initial document until `Runtime.runIfWaitingForDebugger` has published
    /// its terminal response.  Keeping that admission rule here prevents
    /// commands such as `Page.enable` and `Page.createIsolatedWorld` from
    /// racing each other into replacing the paused renderer attachment.
    pub(crate) fn runtime_session_owner_can_start_initial_document_navigation_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> bool {
        !self.owner_target_has_waiting_for_debugger_session(owner)
            && self.runtime_session_owner_needs_initial_document_navigation_for_owner(owner)
    }

    pub(crate) fn runtime_session_owner_initial_empty_document_has_replacement_url(
        &self,
        session_id: Option<&str>,
    ) -> bool {
        let owner = CommandOwnerScope::capture(self, session_id);
        self.runtime_session_owner_initial_empty_document_has_replacement_url_for_owner(&owner)
    }

    pub(crate) fn runtime_session_owner_initial_empty_document_has_replacement_url_for_owner(
        &self,
        owner: &CommandOwnerScope,
    ) -> bool {
        if !self.runtime_session_owner_target_is_initial_about_blank_for_owner(owner) {
            return false;
        }
        self.runtime_session_owner_pending_initial_navigation_url_for_owner(owner)
            .is_some()
            || self.has_pending_document_navigation_for_owner(owner)
    }

    fn start_initial_empty_document_page_build_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
    ) -> Result<Option<PendingInitialDocumentPageBuild>> {
        let Some(runtime_slot) = self.runtime_session_owner_slot_for_owner(owner) else {
            return Ok(None);
        };
        if runtime_slot.has_loaded_page() {
            return Ok(None);
        }
        if runtime_slot.has_initial_document_page_build_in_progress() {
            let waiter = runtime_slot
                .initial_document_page_build_waiter()
                .ok_or(InitialDocumentBuildError::MissingWaiter)?;
            return Ok(Some(PendingInitialDocumentPageBuild {
                kind: PendingInitialDocumentPageBuildKind::Join { waiter },
            }));
        }

        let page_owner = self
            .initial_document_page_owner_for_owner(owner)
            .ok_or(InitialDocumentBuildError::TargetNotLoaded)?;
        let load_inputs = self.navigation_load_inputs_for_owner(owner);
        let requested_url = self
            .runtime_session_owner_initial_empty_document_url_for_owner(owner)
            .filter(|url| moli_url::is_about_blank(url))
            .cloned()
            .unwrap_or_else(|| Url::parse("about:blank").expect("about:blank should be valid"));
        let fetch_subresource_interception_classes = load_inputs.fetch_subresource_interception;
        let mut engine = self.navigation_engine_handle_for_load_inputs(&load_inputs);
        let page_storage = load_inputs.page_storage_handles();
        let top_level_storage_key =
            self.runtime_session_owner_initial_empty_document_storage_key_for_owner(owner);
        self.runtime_session_owner_slot_mut_for_owner(owner)
            .context(NoDocumentLoaded)?
            .start_initial_document_page_build();
        let pending_auxiliary_page = self
            .runtime_session_owner_slot_mut_for_owner(owner)
            .context(NoDocumentLoaded)?
            .take_auxiliary_page();
        let page_reservation = pending_auxiliary_page
            .as_ref()
            .map(|page| page.page_reservation())
            .unwrap_or_else(|| engine.reserve_page_for_creation());
        let renderer_page = RendererPageResidenceIdentity::from_parts(
            page_reservation.local_host_id(),
            page_reservation.page_id(),
        );
        if !self
            .runtime_session_owner_slot_mut_for_owner(owner)
            .context(NoDocumentLoaded)?
            .bind_initial_document_page_build_renderer_page(renderer_page)
        {
            let error = InitialDocumentBuildError::ReservationMismatch;
            let message = error.to_string();
            let _ = self
                .runtime_session_owner_slot_mut_for_owner(owner)
                .map(|slot| {
                    slot.fail_initial_document_page_build(message.clone());
                    slot.mark_loaded_page_absent(
                        TargetPageAbsenceReason::InitialDocumentPageBuildPending,
                    );
                });
            return Err(error.into());
        }
        // The renderer command below can open the Page output stream and
        // publish bootstrap observations before this protocol turn regains
        // control. Bind the reserved Page to its target before enqueueing that
        // command; binding after `start_*` would leave a real cross-thread race
        // where the concrete FIFO receives its first publication ownerless.
        let renderer_page_owner = self
            .pending_target_page_residence_identity_for_owner(owner)
            .ok_or(InitialDocumentBuildError::ReservationOwnerLost)?;
        self.bind_renderer_page_output_owner(renderer_page, renderer_page_owner.clone());
        if let Some(auxiliary_page) = pending_auxiliary_page.as_ref() {
            auxiliary_page.bind_protocol_output();
        }
        let page_owner = InitialDocumentPageOwner {
            page_owner: Some(renderer_page_owner),
            ..page_owner
        };
        let pending = engine
            .start_build_html_page_from_response_with_storage_and_inspector_session_restores(
                page_reservation,
                load_inputs.window_identity.clone(),
                page_storage.into_navigation_storage(),
                requested_url.clone(),
                requested_url,
                load_inputs.navigation_initiator_url.clone(),
                false,
                0,
                200,
                vec![("content-type".into(), "text/html".into())],
                ABOUT_BLANK_DOCUMENT_HTML.into(),
                load_inputs.document_start_scripts.clone(),
                load_inputs.runtime_bindings.clone(),
                load_inputs
                    .runtime_inspector_session_restore_snapshots
                    .clone(),
                load_inputs.extra_http_headers.clone(),
                load_inputs.script_execution_disabled,
                load_inputs.bypass_content_security_policy,
                load_inputs.emulated_media.clone(),
                load_inputs.viewport_surface,
                load_inputs.network_offline,
                load_inputs.blocked_url_patterns.clone(),
                fetch_subresource_interception_classes,
                load_inputs.root_frame_id.clone(),
                top_level_storage_key,
                None,
                None,
            )
            .map_err(|error| {
                let error = error.context("failed to start initial document page build");
                let message = format!("{error:#}");
                let _ = self
                    .runtime_session_owner_slot_mut_for_owner(owner)
                    .map(|slot| {
                        slot.fail_initial_document_page_build(message.clone());
                        slot.mark_loaded_page_absent(
                            TargetPageAbsenceReason::InitialDocumentPageBuildPending,
                        );
                    });
                error
            })?;
        Ok(Some(PendingInitialDocumentPageBuild {
            kind: PendingInitialDocumentPageBuildKind::Build {
                owner: page_owner,
                load_inputs: Box::new(load_inputs),
                override_mode: NavigationLoadInputOverrideMode::FreshlyBuiltPage,
                pending,
                // The owner may yield before it takes the staged Page. Keep
                // the cancellation lease until adoption actually finishes.
                auxiliary_page: pending_auxiliary_page,
            },
        }))
    }

    pub(crate) fn reset_failed_initial_document_page_build_for_owner(
        &mut self,
        failed: FailedInitialDocumentPageBuild,
    ) -> String {
        if failed
            .build_owner()
            .is_some_and(|owner| !self.initial_document_page_build_owner_is_current(owner))
        {
            return failed.into_message();
        }
        let message = failed.message().to_owned();
        if let Some(owner) = failed.build_owner()
            && let Some(browser_context) = self.browser_context_by_id_mut(&owner.browser_context_id)
        {
            if browser_context.active_target_id() == Some(owner.target_id.as_str()) {
                if browser_context
                    .active_page_target()
                    .runtime_slot
                    .has_initial_document_page_build_in_progress()
                {
                    browser_context
                        .active_page_target_mut()
                        .runtime_slot
                        .fail_initial_document_page_build(message.clone());
                    browser_context
                        .active_page_target_mut()
                        .runtime_slot
                        .mark_loaded_page_absent(
                            TargetPageAbsenceReason::InitialDocumentPageBuildPending,
                        );
                }
            } else if let Some(target) = browser_context.background_target_mut(&owner.target_id)
                && target
                    .runtime_slot
                    .has_initial_document_page_build_in_progress()
            {
                target
                    .runtime_slot
                    .fail_initial_document_page_build(message.clone());
                target.runtime_slot.mark_loaded_page_absent(
                    TargetPageAbsenceReason::InitialDocumentPageBuildPending,
                );
            }
        }
        failed.into_message()
    }

    pub(crate) fn complete_initial_document_page_build_for_page_owner(
        &mut self,
        owner: &InitialDocumentPageOwner,
    ) {
        if !self.initial_document_page_build_owner_is_current(owner) {
            return;
        }
        if let Some(browser_context) = self.browser_context_by_id_mut(&owner.browser_context_id) {
            if browser_context.active_target_id() == Some(owner.target_id.as_str()) {
                browser_context
                    .active_page_target_mut()
                    .runtime_slot
                    .complete_initial_document_page_build();
            } else if let Some(target) = browser_context.background_target_mut(&owner.target_id) {
                target.runtime_slot.complete_initial_document_page_build();
            }
        }
    }

    pub(crate) fn initial_document_page_build_owner_is_current(
        &self,
        owner: &InitialDocumentPageOwner,
    ) -> bool {
        owner.page_owner.as_ref().is_none_or(|expected| {
            self.browser_context_by_id(&owner.browser_context_id)
                .and_then(|context| context.page_target(&owner.target_id))
                .is_some_and(|target| {
                    target.runtime_slot.pending_page_attachment_id()
                        == Some(expected.page_attachment_id())
                        || target.runtime_slot.page_attachment_id()
                            == Some(expected.page_attachment_id())
                })
        })
    }

    pub(crate) fn initial_document_page_owner_can_install_current_page(
        &self,
        owner: &InitialDocumentPageOwner,
    ) -> bool {
        self.initial_document_page_build_owner_is_current(owner)
            && self
                .browser_context_by_id(&owner.browser_context_id)
                .is_some_and(|browser_context| {
                    browser_context
                        .can_install_current_initial_empty_document_page(&owner.target_id)
                })
    }

    pub(crate) fn fail_initial_document_page_build_for_owner(
        &mut self,
        owner: &InitialDocumentPageOwner,
        message: String,
    ) {
        if !self.initial_document_page_build_owner_is_current(owner) {
            return;
        }
        if let Some(browser_context) = self.browser_context_by_id_mut(&owner.browser_context_id) {
            if browser_context.active_target_id() == Some(owner.target_id.as_str()) {
                let runtime_slot = &mut browser_context.active_page_target_mut().runtime_slot;
                if runtime_slot.has_initial_document_page_build_in_progress() {
                    runtime_slot.fail_initial_document_page_build(message);
                    runtime_slot.mark_loaded_page_absent(
                        TargetPageAbsenceReason::InitialDocumentPageBuildPending,
                    );
                }
            } else if let Some(target) = browser_context.background_target_mut(&owner.target_id) {
                let runtime_slot = &mut target.runtime_slot;
                if runtime_slot.has_initial_document_page_build_in_progress() {
                    runtime_slot.fail_initial_document_page_build(message);
                    runtime_slot.mark_loaded_page_absent(
                        TargetPageAbsenceReason::InitialDocumentPageBuildPending,
                    );
                }
            }
        }
    }

    pub async fn load_navigation_via_runtime_async(
        &mut self,
        raw_url: &str,
    ) -> Result<LoadedNavigation> {
        let owner = CommandOwnerScope::capture(self, None);
        let load_inputs = self.navigation_load_inputs_for_owner(&owner);
        self.load_navigation_via_runtime_with_load_inputs_async(&owner, raw_url, load_inputs)
            .await
    }

    #[cfg(test)]
    pub(crate) fn prepare_navigation_fixture_load(
        &mut self,
        session_id: Option<&str>,
        raw_url: &str,
    ) -> Result<BackgroundNavigationLoadJob> {
        let owner = CommandOwnerScope::capture(self, session_id);
        let load_inputs = self.navigation_fixture_load_inputs_for_session_owner(session_id)?;
        Ok(self.prepare_fixture_load_for_owner(&owner, load_inputs, raw_url))
    }

    #[cfg(test)]
    pub(crate) fn prepare_page_fixture_load(
        &mut self,
        raw_url: &str,
    ) -> BackgroundNavigationLoadJob {
        let owner = CommandOwnerScope::capture(self, None);
        let load_inputs = self.navigation_load_inputs_for_owner(&owner);
        self.prepare_fixture_load_for_owner(&owner, load_inputs, raw_url)
    }

    #[cfg(test)]
    fn prepare_fixture_load_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        load_inputs: TargetNavigationLoadInputs,
        raw_url: &str,
    ) -> BackgroundNavigationLoadJob {
        let shared_resource_runtime =
            self.shared_resource_runtime_for_navigation_load_inputs(&load_inputs);
        let engine = self.navigation_engine_handle_for_load_inputs(&load_inputs);
        let page_reservation = self.reserve_renderer_page_for_owner(owner, &load_inputs, &engine);
        BackgroundNavigationLoadJob {
            engine,
            page_reservation,
            cancellation: FetchCancelHandle::default(),
            early_result: None,
            request_headers: load_inputs.extra_http_headers.clone(),
            load_inputs,
            method: "GET".to_owned(),
            raw_url: raw_url.to_owned(),
            body: None,
            body_text: None,
            body_progress_source: MainDocumentBodyProgressSource::default(),
            shared_resource_runtime,
        }
    }

    #[cfg(test)]
    pub(crate) fn prepare_buffered_navigation_fixture(
        &mut self,
        session_id: Option<&str>,
        requested_url: Url,
        response_body: String,
    ) -> Result<PreparedCapturedNavigationResponse> {
        let owner = CommandOwnerScope::capture(self, session_id);
        let load_inputs = self.navigation_fixture_load_inputs_for_session_owner(session_id)?;
        let request_cookie_report =
            load_inputs.request_cookie_report_for_navigation(&requested_url, "GET", true)?;
        let head = ResponseHead {
            final_url: requested_url.clone(),
            status: 200,
            status_text: None,
            headers: Vec::new(),
            redirected: false,
            redirect_chain: Vec::new(),
            request_cookie_report,
            request_include_credentials: false,
            cookie_set_reports: Vec::new(),
            from_cache: false,
            cache_state: moli_fetch::ResponseCacheState::None,
            preload_state: moli_fetch::ResponsePreloadState::None,
            negotiated_http_version: None,
        };
        Ok(self.prepare_captured_navigation_response_with_load_inputs(
            &owner,
            load_inputs,
            requested_url,
            "GET".to_owned(),
            Vec::new().into(),
            head,
            CapturedBody::from_string(response_body),
            NetworkObservationJournal::default(),
            MainDocumentBodyProgressSource::default(),
        ))
    }

    async fn load_navigation_via_runtime_with_load_inputs_async(
        &mut self,
        owner: &CommandOwnerScope,
        raw_url: &str,
        load_inputs: TargetNavigationLoadInputs,
    ) -> Result<LoadedNavigation> {
        let request_headers = load_inputs.extra_http_headers.clone();
        let navigation = Box::pin(
            self.load_navigation_request_via_runtime_with_network_events_and_load_inputs_async(
                owner,
                load_inputs,
                "GET",
                raw_url,
                None,
                request_headers,
                MainDocumentBodyProgressSource::default(),
            ),
        )
        .await?;
        self.commit_navigation_load_outcome_for_owner_async(owner, navigation)
            .await
    }

    async fn commit_navigation_load_outcome_for_owner_async(
        &mut self,
        owner: &CommandOwnerScope,
        navigation: NavigationLoadOutcome,
    ) -> Result<LoadedNavigation> {
        match navigation {
            NavigationLoadOutcome::ResponseCommitReady(navigation) => {
                let navigation = *navigation;
                let configuration = self.prepared_document_commit_configuration_for_owner(
                    owner,
                    navigation.final_url(),
                )?;
                let permit = navigation.issue_commit_permit();
                navigation.commit(permit, configuration).await
            }
            NavigationLoadOutcome::Download(_) => {
                Err(anyhow::anyhow!("navigation resolved to a download"))
            }
            NavigationLoadOutcome::NoContent(_) => {
                Err(anyhow::Error::msg(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT))
            }
            NavigationLoadOutcome::NetworkFailure(error_text) => {
                Err(anyhow::Error::msg(error_text))
            }
        }
    }

    pub async fn load_navigation_request_via_runtime_async(
        &mut self,
        method: &str,
        raw_url: &str,
        body: Option<String>,
        request_headers: moli_fetch::RequestHeaders,
    ) -> Result<NavigationLoadOutcome> {
        self.load_navigation_request_via_runtime_with_network_events_async(
            None,
            method,
            raw_url,
            body,
            request_headers,
            MainDocumentBodyProgressSource::default(),
            NavigationRequestLoadPolicy::DocumentInitiated,
        )
        .await
    }

    pub(crate) async fn load_navigation_request_via_runtime_with_network_events_async(
        &mut self,
        session_id: Option<&str>,
        method: &str,
        raw_url: &str,
        body: Option<String>,
        request_headers: moli_fetch::RequestHeaders,
        body_progress_source: MainDocumentBodyProgressSource,
        request_load_policy: NavigationRequestLoadPolicy,
    ) -> Result<NavigationLoadOutcome> {
        let owner = CommandOwnerScope::capture(self, session_id);
        let load_inputs = apply_navigation_request_load_policy(
            self.navigation_load_inputs_for_owner(&owner),
            request_load_policy,
        );
        self.load_navigation_request_via_runtime_with_network_events_and_load_inputs_async(
            &owner,
            load_inputs,
            method,
            raw_url,
            body.map(bytes::Bytes::from),
            request_headers,
            body_progress_source,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn load_navigation_request_via_runtime_with_network_events_and_load_inputs_async(
        &mut self,
        owner: &CommandOwnerScope,
        load_inputs: TargetNavigationLoadInputs,
        method: &str,
        raw_url: &str,
        body: Option<bytes::Bytes>,
        request_headers: moli_fetch::RequestHeaders,
        body_progress_source: MainDocumentBodyProgressSource,
    ) -> Result<NavigationLoadOutcome> {
        if load_inputs.browser_context_id.is_none() {
            let page_reservation = self
                .standalone_navigation_engine
                .ensure()
                .reserve_page_for_creation();
            if let Some(navigation) = self
                .load_inline_html_navigation_async(
                    page_reservation.into(),
                    &load_inputs,
                    method,
                    raw_url,
                    request_headers.clone(),
                )
                .await
            {
                return navigation;
            }
            if let Some(navigation) = load_data_url_navigation_with_engine_async(
                self.standalone_navigation_engine.ensure_mut(),
                page_reservation.into(),
                &load_inputs,
                method,
                raw_url,
                request_headers.clone(),
                RendererReplyBoundary::Stage,
            )
            .await
            {
                return navigation;
            }
        } else {
            let mut inline_engine = self.navigation_engine_handle_for_load_inputs(&load_inputs);
            let page_reservation =
                self.reserve_renderer_page_for_owner(owner, &load_inputs, &inline_engine);
            if let Some(navigation) = self
                .load_inline_html_navigation_with_engine_async(
                    &mut inline_engine,
                    page_reservation.clone(),
                    &load_inputs,
                    method,
                    raw_url,
                    request_headers.clone(),
                    RendererReplyBoundary::Stage,
                )
                .await
            {
                return navigation;
            }
            if let Some(navigation) = load_data_url_navigation_with_engine_async(
                &mut inline_engine,
                page_reservation,
                &load_inputs,
                method,
                raw_url,
                request_headers.clone(),
                RendererReplyBoundary::Stage,
            )
            .await
            {
                return navigation;
            }
        }

        validate_navigation_network_request(&load_inputs, method, raw_url, &request_headers)?;
        let requested_url = Url::parse(raw_url)
            .with_context(|| format!("failed to parse request url `{raw_url}`"))?;
        let response = self
            .fetch_navigation_streaming_raw_response_with_load_inputs_async(
                &load_inputs,
                method,
                raw_url,
                body,
                request_headers.clone(),
                None,
            )
            .await?;
        self.build_navigation_from_streaming_raw_response_with_load_inputs_async(
            owner,
            &load_inputs,
            requested_url,
            method.to_owned(),
            request_headers,
            response,
            None,
            Vec::new(),
            body_progress_source,
        )
        .await
    }

    pub(crate) fn navigation_load_job_for_navigation(
        &mut self,
        token: &DocumentNavigationToken,
        navigation: &NavigationDispatchState,
        body_progress_source: MainDocumentBodyProgressSource,
        early_result: Option<BackgroundNavigationEarlyResult>,
    ) -> Option<BackgroundNavigationLoadJob> {
        let cancellation = self.document_navigation_cancellation_handle(token)?;
        let load_inputs = self
            .navigation_load_inputs_for_navigation(Some(token), navigation)
            .ok()?;
        Some(self.navigation_load_job_with_inputs(
            navigation,
            load_inputs,
            cancellation,
            body_progress_source,
            early_result,
        ))
    }

    fn navigation_load_job_with_inputs(
        &mut self,
        navigation: &NavigationDispatchState,
        load_inputs: TargetNavigationLoadInputs,
        cancellation: FetchCancelHandle,
        body_progress_source: MainDocumentBodyProgressSource,
        early_result: Option<BackgroundNavigationEarlyResult>,
    ) -> BackgroundNavigationLoadJob {
        // Ensure the target's resident browser resource runtime exists before
        // cloning its engine handle. The job shares the target Page policy and
        // retains this exact transport/cache owner for the captured navigation.
        let shared_resource_runtime =
            self.shared_resource_runtime_for_navigation_load_inputs(&load_inputs);
        let engine = self.navigation_engine_handle_for_load_inputs(&load_inputs);
        let page_reservation =
            self.reserve_renderer_page_for_owner(navigation.owner(), &load_inputs, &engine);
        BackgroundNavigationLoadJob {
            engine,
            page_reservation,
            cancellation,
            early_result,
            load_inputs,
            method: navigation.request_method.clone(),
            raw_url: navigation.requested_url.as_str().to_owned(),
            body: navigation.clone_request_body_bytes(),
            body_text: navigation.request_body.as_deref().map(Arc::from),
            request_headers: navigation.request_headers.clone(),
            body_progress_source,
            shared_resource_runtime,
        }
    }

    pub(crate) fn background_navigation_load_job_for_navigation(
        &mut self,
        token: &DocumentNavigationToken,
        navigation: &NavigationDispatchState,
        body_progress_source: MainDocumentBodyProgressSource,
        early_result: Option<BackgroundNavigationEarlyResult>,
    ) -> Result<BackgroundNavigationLoadJob, BackgroundNavigationClaimError> {
        let BackgroundNavigationClaim {
            load_inputs,
            cancellation,
        } = self.claim_background_navigation(token, navigation, None)?;
        Ok(self.navigation_load_job_with_inputs(
            navigation,
            load_inputs,
            cancellation,
            body_progress_source,
            early_result,
        ))
    }

    pub(crate) fn prepare_streaming_navigation_response(
        &mut self,
        token: Option<&DocumentNavigationToken>,
        navigation: &NavigationDispatchState,
        response: NetworkFetchResult<StreamingRawResponse>,
        body_progress_source: MainDocumentBodyProgressSource,
        response_code: Option<u16>,
        response_headers_override: Vec<(String, Vec<u8>)>,
    ) -> Result<PreparedStreamingNavigationResponse> {
        let load_inputs = self.navigation_load_inputs_for_navigation(token, navigation)?;
        let engine = self.navigation_engine_handle_for_load_inputs(&load_inputs);
        let page_reservation =
            self.reserve_renderer_page_for_owner(navigation.owner(), &load_inputs, &engine);
        let (response, network_observation_journal) =
            response.into_parts_with_observation_journal();
        Ok(PreparedStreamingNavigationResponse {
            reserved_service_worker_client: None,
            body_completion_sink: None,
            engine,
            page_reservation,
            load_inputs,
            requested_url: navigation.requested_url.clone(),
            request_method: navigation.request_method.clone(),
            request_headers: navigation.request_headers.clone(),
            response,
            network_observation_journal,
            response_code,
            response_headers_override,
            body_progress_source,
            shared_resource_runtime: None,
            reply_boundary: RendererReplyBoundary::Stage,
        })
    }

    pub(crate) fn background_streaming_response_navigation_load_job_for_navigation(
        &mut self,
        token: &DocumentNavigationToken,
        navigation: &NavigationDispatchState,
        response: StreamingRawResponse,
        network_observation_journal: NetworkObservationJournal,
        response_code: Option<u16>,
        response_headers_override: Vec<(String, Vec<u8>)>,
        body_progress_source: MainDocumentBodyProgressSource,
    ) -> Result<PreparedStreamingNavigationResponse, BackgroundNavigationClaimError> {
        // Reject stale or duplicate work before reserving a renderer Page.
        // Dropping the rejected response cancels only its own transport.
        let BackgroundNavigationClaim { load_inputs, .. } = self.claim_background_navigation(
            token,
            navigation,
            Some(response.cancellation_handle()),
        )?;
        let shared_resource_runtime =
            self.shared_resource_runtime_for_navigation_load_inputs(&load_inputs);
        let engine = self.navigation_engine_handle_for_load_inputs(&load_inputs);
        let page_reservation =
            self.reserve_renderer_page_for_owner(navigation.owner(), &load_inputs, &engine);
        Ok(PreparedStreamingNavigationResponse {
            reserved_service_worker_client: None,
            body_completion_sink: None,
            engine,
            page_reservation,
            load_inputs,
            requested_url: navigation.requested_url.clone(),
            request_method: navigation.request_method.clone(),
            request_headers: navigation.request_headers.clone(),
            response,
            network_observation_journal,
            response_code,
            response_headers_override,
            body_progress_source,
            shared_resource_runtime,
            reply_boundary: RendererReplyBoundary::DocumentCommit,
        })
    }

    /// Reserves and binds the exact future Page before detached navigation work
    /// can enqueue a renderer prepare command.
    ///
    /// A prepared document may open its concrete output stream while the
    /// navigation future is still running. The protocol target therefore must
    /// own the reservation at job construction time rather than trying to infer
    /// it from `ResponseCommitReady` after the future completes.
    fn reserve_renderer_page_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        load_inputs: &TargetNavigationLoadInputs,
        engine: &NavigationEngine,
    ) -> RendererDocumentPreparationTarget {
        if let Some(replacement) = &load_inputs.document_replacement {
            return replacement.target.clone().into();
        }
        let page_reservation = engine.reserve_page_for_creation();
        self.bind_renderer_page_reservation_for_owner(owner, load_inputs, page_reservation);
        page_reservation.into()
    }

    fn bind_renderer_page_reservation_for_owner(
        &mut self,
        owner: &CommandOwnerScope,
        load_inputs: &TargetNavigationLoadInputs,
        page_reservation: RendererPageReservationToken,
    ) {
        if load_inputs.browser_context_id.is_none() {
            return;
        }
        // A browser-context fixture without a concrete target is not yet a
        // Page owner. Its eventual target installation must bind the
        // reservation; recording `target_id: None` here would conflict with
        // that exact owner when the stream-open control is later consumed.
        if let Some((browser_context_id, Some(_target_id))) =
            self.target_owner_identity_for_owner(owner)
        {
            assert_eq!(
                load_inputs.browser_context_id.as_deref(),
                Some(browser_context_id.as_str()),
                "navigation Page reservation must bind inside its captured browser context"
            );
            let renderer_page = RendererPageResidenceIdentity::from_parts(
                page_reservation.local_host_id(),
                page_reservation.page_id(),
            );
            let page_owner = self
                .reserve_target_page_residence_identity_for_owner(owner, renderer_page)
                .expect("navigation Page reservation must retain its target owner");
            self.bind_renderer_page_output_owner(renderer_page, page_owner);
        }
    }

    /// Returns a task-local handle to the NavigationEngine retained by the
    /// target owner. `NavigationEngine::clone` shares the target's Page policy
    /// and renderer owner, so a background load never has to return or replace
    /// the resident engine when it completes.
    pub(super) fn navigation_engine_handle_for_load_inputs(
        &mut self,
        load_inputs: &TargetNavigationLoadInputs,
    ) -> NavigationEngine {
        let mut engine = self
            .configured_navigation_engine_for_load_inputs_mut(load_inputs)
            .expect("navigation load target must retain its resident NavigationEngine")
            .clone();
        engine.set_document_activity(load_inputs.document_activity);
        // The handle may publish lifecycle or resource activity before the
        // DCL-bound navigation result is committed into a target slot.
        self.apply_scheduler_senders_to_navigation_engine(&engine);
        engine
    }

    fn page_navigation_engine_for_load_inputs(
        &self,
        load_inputs: &TargetNavigationLoadInputs,
    ) -> Option<&NavigationEngine> {
        let browser_context_id = load_inputs.browser_context_id.as_deref()?;
        let target_id = load_inputs.root_frame_id.as_deref()?;
        self.browser_context_by_id(browser_context_id)?
            .page_navigation_engine(target_id)
    }

    fn shared_resource_runtime_for_navigation_load_inputs(
        &mut self,
        load_inputs: &TargetNavigationLoadInputs,
    ) -> Option<moli_core::network::BrowserResourceRuntime> {
        if !self.page_resource_runtime_matches_navigation_load_inputs(load_inputs) {
            return None;
        }
        let resource_storage = load_inputs.resource_storage_handles();
        let browser_context_id = load_inputs.browser_context_id.as_deref()?;
        let target_id = load_inputs.root_frame_id.as_deref()?;
        let engine = self
            .browser_context_by_id_mut(browser_context_id)?
            .page_navigation_engine_mut(target_id)?;
        engine
            .ensure_resource_runtime_ready_for_navigation_storage(
                resource_storage.into_navigation_storage(),
            )
            .ok()?;
        engine
            .resource_request_client()
            .map(|client| client.browser_resource_runtime())
    }

    fn page_resource_runtime_matches_navigation_load_inputs(
        &self,
        load_inputs: &TargetNavigationLoadInputs,
    ) -> bool {
        let Some(engine) = self.page_navigation_engine_for_load_inputs(load_inputs) else {
            return false;
        };
        if !engine
            .browser_context_runtime()
            .shares_state_with(&load_inputs.renderer_runtime.runtime())
        {
            return false;
        }
        let fetch_config = self.fetch_config_for_load_inputs(load_inputs);
        fetch_config.browser_identity() == engine.fetch_config().browser_identity()
            && fetch_config.http_proxy() == engine.fetch_config().http_proxy()
            && fetch_config.http_no_proxy() == engine.fetch_config().http_no_proxy()
            && fetch_config.tls_verify_host() == engine.fetch_config().tls_verify_host()
    }

    fn fetch_config_for_load_inputs(
        &self,
        load_inputs: &TargetNavigationLoadInputs,
    ) -> FetchConfig {
        let mut fetch_config = self.fetch_config().clone();
        fetch_config.set_browser_identity(
            load_inputs
                .browser_identity_override
                .clone()
                .or_else(|| self.global_browser_identity_override.clone())
                .unwrap_or_else(|| self.base_browser_identity.clone()),
        );
        fetch_config.set_http_proxy(
            load_inputs
                .http_proxy_override
                .clone()
                .or_else(|| self.base_http_proxy.clone()),
        );
        fetch_config.set_http_no_proxy(
            load_inputs
                .http_no_proxy_override
                .clone()
                .or_else(|| self.base_http_no_proxy.clone()),
        );
        fetch_config.set_tls_verify_host(
            load_inputs
                .tls_verify_host_override
                .unwrap_or(self.base_tls_verify_host),
        );
        fetch_config
    }

    pub async fn load_page_via_runtime_async(&mut self, raw_url: &str) -> Result<Page> {
        let navigation = self.load_navigation_via_runtime_async(raw_url).await?;
        Ok(navigation.page)
    }

    async fn load_inline_html_navigation_async(
        &mut self,
        page_reservation: RendererDocumentPreparationTarget,
        load_inputs: &TargetNavigationLoadInputs,
        method: &str,
        raw_url: &str,
        request_headers: moli_fetch::RequestHeaders,
    ) -> Option<Result<NavigationLoadOutcome>> {
        load_inline_html_navigation_with_engine_async(
            self.standalone_navigation_engine.ensure_mut(),
            page_reservation,
            load_inputs,
            method,
            raw_url,
            request_headers,
            RendererReplyBoundary::Stage,
        )
        .await
    }

    async fn load_inline_html_navigation_with_engine_async(
        &mut self,
        engine: &mut NavigationEngine,
        page_reservation: RendererDocumentPreparationTarget,
        load_inputs: &TargetNavigationLoadInputs,
        method: &str,
        raw_url: &str,
        request_headers: moli_fetch::RequestHeaders,
        reply_boundary: RendererReplyBoundary,
    ) -> Option<Result<NavigationLoadOutcome>> {
        load_inline_html_navigation_with_engine_async(
            engine,
            page_reservation,
            load_inputs,
            method,
            raw_url,
            request_headers,
            reply_boundary,
        )
        .await
    }

    /// Builds a loaded document from an already-buffered text response.
    ///
    /// This path is for synthetic or in-memory document sources, including
    /// initial document page build and test/setup helpers. It still uses the
    /// phase-one HTML parser; it is not the old NativeDom static builder and
    /// should not be used for real network document streaming.
    pub async fn build_loaded_navigation_from_buffered_response_async(
        &mut self,
        requested_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        response_status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        response_body: String,
    ) -> Result<LoadedNavigation> {
        let load_inputs = self.navigation_load_inputs_for_session_owner(None);
        let initial_request_cookie_report = load_inputs.request_cookie_report_for_navigation(
            &requested_url,
            &request_method,
            true,
        )?;
        self.build_loaded_navigation_from_buffered_response_with_request_cookie_report_async(
            &load_inputs,
            requested_url,
            request_method,
            request_headers,
            response_status,
            response_headers,
            response_body,
            None,
            initial_request_cookie_report,
        )
        .await
    }

    #[cfg(test)]
    fn navigation_fixture_load_inputs_for_session_owner(
        &self,
        session_id: Option<&str>,
    ) -> Result<TargetNavigationLoadInputs> {
        let load_inputs = self.navigation_load_inputs_for_session_owner(session_id);
        let frame_id = load_inputs
            .root_frame_id
            .clone()
            .context("navigation fixture requires an installed target root frame")?;
        Ok(load_inputs.with_main_document_commit_seed(
            RendererMainDocumentCommitSeed::from_navigation_fixture(
                frame_id,
                DEFAULT_LOADER_ID.to_owned(),
                monotonic_timestamp_seconds(),
            ),
        ))
    }

    /// Replays an already-buffered document response into the phase-one parser
    /// while preserving the request-cookie report captured before a CDP pause.
    ///
    /// This is for synthetic/buffered inputs such as `Fetch.fulfillRequest`,
    /// `Fetch.getResponseBody` materialization, or data URL response-stage
    /// replay. Real network document navigation should prefer the streaming
    /// raw response builders below.
    #[cfg(test)]
    pub(crate) async fn build_loaded_navigation_from_buffered_response_preserving_request_cookie_report_async(
        &mut self,
        requested_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        response_status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        response_body: String,
        initial_request_cookie_report: Option<StoredCookieQueryReport>,
    ) -> Result<LoadedNavigation> {
        let load_inputs = self.navigation_load_inputs_for_session_owner(None);
        self.build_loaded_navigation_from_buffered_response_with_request_cookie_report_async(
            &load_inputs,
            requested_url,
            request_method,
            request_headers,
            response_status,
            response_headers,
            response_body,
            None,
            initial_request_cookie_report,
        )
        .await
    }

    async fn build_loaded_navigation_from_buffered_response_with_request_cookie_report_async(
        &mut self,
        load_inputs: &TargetNavigationLoadInputs,
        requested_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        response_status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        response_body: String,
        captured_response_body: Option<CapturedBody>,
        initial_request_cookie_report: Option<StoredCookieQueryReport>,
    ) -> Result<LoadedNavigation> {
        let client = self.ensure_resource_request_client_for_navigation_load_inputs(load_inputs)?;
        let response_cookie_reports = apply_intercepted_navigation_response_effects(
            &client,
            load_inputs,
            &requested_url,
            &request_method,
            &requested_url,
            response_status,
            &response_headers,
            &[],
            InterceptedResponseKind::Fulfill,
        )?;
        let fetch_subresource_interception_classes = load_inputs.fetch_subresource_interception;
        let page_storage = load_inputs.page_storage_handles();
        let main_document_commit = load_inputs
            .main_document_commit_for_final_url(&requested_url, None)
            .map(Arc::new);
        let built = self
            .navigation_engine_for_load_inputs_mut(load_inputs)
            .context("navigation Page engine unavailable")?
            .build_html_page_from_response_with_storage_and_inspector_session_restores_async(
                load_inputs.window_identity.clone(),
                page_storage.into_navigation_storage(),
                requested_url.clone(),
                requested_url.clone(),
                load_inputs.navigation_initiator_url.clone(),
                false,
                0,
                response_status,
                response_headers.clone(),
                response_body.clone(),
                load_inputs.document_start_scripts.clone(),
                load_inputs.runtime_bindings.clone(),
                load_inputs
                    .runtime_inspector_session_restore_snapshots
                    .clone(),
                load_inputs.extra_http_headers.clone(),
                load_inputs.script_execution_disabled,
                load_inputs.bypass_content_security_policy,
                load_inputs.emulated_media.clone(),
                load_inputs.viewport_surface,
                load_inputs.network_offline,
                load_inputs.blocked_url_patterns.clone(),
                fetch_subresource_interception_classes,
                load_inputs.root_frame_id.clone(),
                main_document_commit.as_deref().cloned(),
                load_inputs.navigation_history.clone(),
            )
            .await
            .with_context(|| {
                format!(
                    "failed to execute scripts for synthetic response `{}`",
                    requested_url
                )
            })?;
        let diagnostics = loaded_page_creation_diagnostics_parts(built.page_creation_diagnostics);
        let mut page = built.page;
        apply_navigation_load_input_overrides_async(
            &mut page,
            load_inputs,
            NavigationLoadInputOverrideMode::FreshlyBuiltPage,
        )
        .await?;
        let redirect_chain = Vec::new();
        let network_progress = MainDocumentBodyNetworkProgress::CompletedBody(Box::new(
            CompletedMainDocumentNetworkEvents::new(
                initial_request_cookie_report.clone(),
                response_status,
                response_headers.clone(),
                response_cookie_reports.clone(),
                redirect_chain.clone(),
                false,
                false,
            ),
        ));

        Ok(LoadedNavigation {
            page,
            pending_download: built.pending_download,
            page_creation_artifacts: built.page_creation_artifacts,
            requested_url: requested_url.clone(),
            final_url: requested_url,
            request_method,
            request_headers,
            response_status,
            response_headers,
            response_from_cache: false,
            initial_runtime_realms: diagnostics.initial_runtime_realms,
            renderer_output_predecessor: diagnostics.renderer_output_predecessor,
            main_document_commit,
            document_progress_transfer: CompletedDocumentProgressTransfer::new_captured(
                captured_response_body.unwrap_or_else(|| CapturedBody::from_string(response_body)),
                false,
                network_progress,
            ),
            network_error_page: None,
        })
    }

    pub async fn fetch_navigation_response_async(
        &mut self,
        method: &str,
        raw_url: &str,
        body: Option<String>,
        request_headers: moli_fetch::RequestHeaders,
        auth: Option<SubresourceAuthCredentials>,
    ) -> Result<NetworkFetchResult<NavigationResponse>> {
        let load_inputs = self.navigation_load_inputs_for_session_owner(None);
        validate_navigation_network_request(&load_inputs, method, raw_url, &request_headers)?;
        let resource_storage = load_inputs.resource_storage_handles();
        let engine = self
            .navigation_engine_for_load_inputs_mut(&load_inputs)
            .context("navigation Page engine unavailable")?;
        engine.set_bypass_service_worker(load_inputs.bypass_service_worker);
        engine.set_cache_disabled(load_inputs.cache_disabled);
        engine
            .fetch_navigation_response_with_storage_async(
                resource_storage.into_navigation_storage(),
                load_inputs.navigation_initiator_url.as_ref(),
                load_inputs.browser_navigation_kind,
                load_inputs.infer_navigation_referrer,
                load_inputs.navigation_request_metadata.clone(),
                load_inputs.navigation_request_origin.clone(),
                method,
                raw_url,
                body,
                request_headers,
                auth,
            )
            .await
            .with_context(|| format!("failed to fetch page `{raw_url}`"))
    }

    pub async fn fetch_navigation_streaming_raw_response_async(
        &mut self,
        method: &str,
        raw_url: &str,
        body: Option<String>,
        request_headers: moli_fetch::RequestHeaders,
        auth: Option<SubresourceAuthCredentials>,
    ) -> Result<NetworkFetchResult<StreamingRawResponse>> {
        let load_inputs = self.navigation_load_inputs_for_session_owner(None);
        self.fetch_navigation_streaming_raw_response_with_load_inputs_async(
            &load_inputs,
            method,
            raw_url,
            body.map(bytes::Bytes::from),
            request_headers,
            auth,
        )
        .await
    }

    pub(crate) fn prepare_navigation_request(
        &mut self,
        token: &DocumentNavigationToken,
        navigation: &NavigationDispatchState,
        auth: Option<SubresourceAuthCredentials>,
    ) -> Result<moli_core::network::NavigationInterception> {
        let load_inputs = self.navigation_load_inputs_for_navigation(Some(token), navigation)?;
        let cancellation = self
            .runtime_session_owner_slot_for_owner(navigation.owner())
            .and_then(|slot| slot.document_navigation_cancellation_handle(token))
            .ok_or(moli_fetch::FetchCancelled)?
            .child_for_subrequest();
        ensure_url_not_blocked_for_load_inputs(&load_inputs, navigation.requested_url.as_str())?;
        let mut request = navigation_request(
            &load_inputs,
            &navigation.request_method,
            navigation.requested_url.clone(),
            navigation.clone_request_body_bytes(),
            navigation.request_headers.clone(),
        )
        .with_body_text(navigation.request_body.as_deref().map(Arc::from));
        request.set_auth(auth.map(Into::into));
        let client = self
            .ensure_resource_request_client_for_navigation_load_inputs(&load_inputs)?
            .frozen_request_client();
        let loader = moli_core::network::NavigationResourceLoader::new_with_cancel_handle(
            client,
            request.url.clone(),
            moli_core::network::RendererResourceTaskRunner::from_current_tokio()?,
            cancellation,
        );
        Ok(moli_core::network::NavigationInterception::new(
            loader, request,
        ))
    }

    async fn fetch_navigation_streaming_raw_response_with_load_inputs_async(
        &mut self,
        load_inputs: &TargetNavigationLoadInputs,
        method: &str,
        raw_url: &str,
        body: Option<bytes::Bytes>,
        request_headers: moli_fetch::RequestHeaders,
        auth: Option<SubresourceAuthCredentials>,
    ) -> Result<NetworkFetchResult<StreamingRawResponse>> {
        let request = build_navigation_network_request(
            load_inputs,
            method,
            raw_url,
            body,
            request_headers,
            auth,
        )?;

        let loader = self
            .ensure_resource_request_client_for_navigation_load_inputs(load_inputs)?
            .clone();
        let navigation = moli_core::network::NavigationResourceLoader::new(
            loader,
            request.url.clone(),
            moli_core::network::RendererResourceTaskRunner::from_current_tokio()?,
        );
        moli_core::network::NavigationInterception::new(navigation, request)
            .fetch_raw_stream()
            .await
            .with_context(|| format!("failed to fetch page `{raw_url}`"))
    }

    pub async fn build_navigation_from_network_response_async(
        &mut self,
        requested_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        response: NetworkFetchResult<NavigationResponse>,
    ) -> Result<LoadedNavigation> {
        self.build_navigation_from_network_response_for_session_owner_async(
            None,
            requested_url,
            request_method,
            request_headers,
            response,
        )
        .await
    }

    pub(crate) async fn build_navigation_from_network_response_for_session_owner_async(
        &mut self,
        session_id: Option<&str>,
        requested_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        response: NetworkFetchResult<NavigationResponse>,
    ) -> Result<LoadedNavigation> {
        let load_inputs = self.navigation_load_inputs_for_session_owner(session_id);
        let (response, network_observation_journal) =
            response.into_parts_with_observation_journal();
        let fetch_subresource_interception_classes = load_inputs.fetch_subresource_interception;
        let (response_head, response_body, response_body_bytes) = response.into_parts();
        let network_extra_info_available = network_observation_journal
            .has_response_observation_for_redirect_hop(response_head.redirect_chain.len());
        let final_url = response_head.final_url.clone();
        let response_status = response_head.status;
        let response_headers = response_head.headers.clone();
        let captured_response_body = CapturedBody::from_bytes(response_body_bytes);
        let initial_request_cookie_report = response_head.request_cookie_report.clone();
        let response_cookie_reports = response_head.cookie_set_reports.clone();
        let response_from_cache = response_head.from_cache;
        let negotiated_http_version = response_head.negotiated_http_version;
        let redirected = response_head.redirected;
        let redirect_chain = response_head.redirect_chain;
        let page_storage = load_inputs.page_storage_handles();
        let main_document_commit = load_inputs
            .main_document_commit_for_final_url(&final_url, None)
            .map(Arc::new);
        let built = self
            .navigation_engine_for_load_inputs_mut(&load_inputs)
            .context("navigation Page engine unavailable")?
            .build_html_page_from_response_with_storage_and_inspector_session_restores_async(
                load_inputs.window_identity.clone(),
                page_storage.into_navigation_storage(),
                requested_url.clone(),
                final_url.clone(),
                load_inputs.navigation_initiator_url.clone(),
                redirected,
                redirect_chain.len(),
                response_status,
                response_headers.clone(),
                response_body,
                load_inputs.document_start_scripts.clone(),
                load_inputs.runtime_bindings.clone(),
                load_inputs
                    .runtime_inspector_session_restore_snapshots
                    .clone(),
                load_inputs.extra_http_headers.clone(),
                load_inputs.script_execution_disabled,
                load_inputs.bypass_content_security_policy,
                load_inputs.emulated_media.clone(),
                load_inputs.viewport_surface,
                load_inputs.network_offline,
                load_inputs.blocked_url_patterns.clone(),
                fetch_subresource_interception_classes,
                load_inputs.root_frame_id.clone(),
                main_document_commit.as_deref().cloned(),
                load_inputs.navigation_history.clone(),
            )
            .await
            .with_context(|| format!("failed to execute scripts for page `{}`", requested_url))?;
        let diagnostics = loaded_page_creation_diagnostics_parts(built.page_creation_diagnostics);
        let mut page = built.page;
        apply_navigation_load_input_overrides_async(
            &mut page,
            &load_inputs,
            NavigationLoadInputOverrideMode::FreshlyBuiltPage,
        )
        .await?;
        let network_progress = MainDocumentBodyNetworkProgress::CompletedBody(Box::new(
            CompletedMainDocumentNetworkEvents::new(
                initial_request_cookie_report.clone(),
                response_status,
                response_headers.clone(),
                response_cookie_reports.clone(),
                redirect_chain.clone(),
                network_extra_info_available,
                response_from_cache,
            )
            .with_negotiated_http_version(negotiated_http_version)
            .with_network_observation_journal(network_observation_journal),
        ));

        Ok(LoadedNavigation {
            page,
            pending_download: built.pending_download,
            page_creation_artifacts: built.page_creation_artifacts,
            requested_url,
            final_url,
            request_method,
            request_headers,
            response_status,
            response_headers,
            response_from_cache,
            initial_runtime_realms: diagnostics.initial_runtime_realms,
            renderer_output_predecessor: diagnostics.renderer_output_predecessor,
            main_document_commit,
            document_progress_transfer: CompletedDocumentProgressTransfer::new_captured(
                captured_response_body,
                false,
                network_progress,
            ),
            network_error_page: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn build_navigation_from_streaming_raw_response_with_load_inputs_async(
        &mut self,
        owner: &CommandOwnerScope,
        load_inputs: &TargetNavigationLoadInputs,
        requested_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        response: NetworkFetchResult<StreamingRawResponse>,
        response_code: Option<u16>,
        response_headers_override: Vec<(String, Vec<u8>)>,
        body_progress_source: MainDocumentBodyProgressSource,
    ) -> Result<NavigationLoadOutcome> {
        let (response, network_observation_journal) =
            response.into_parts_with_observation_journal();
        if load_inputs.browser_context_id.is_none() {
            let page_reservation = self
                .standalone_navigation_engine
                .ensure()
                .reserve_page_for_creation();
            return build_navigation_from_streaming_raw_response_with_engine_async(
                self.standalone_navigation_engine.ensure_mut(),
                page_reservation.into(),
                load_inputs,
                requested_url,
                request_method,
                request_headers,
                response,
                network_observation_journal,
                response_code,
                response_headers_override,
                body_progress_source,
                None,
                None,
                CommittedDocumentResourceSource::Synthetic,
                RendererReplyBoundary::Stage,
            )
            .await;
        }

        let mut engine = self.navigation_engine_handle_for_load_inputs(load_inputs);
        let page_reservation = self.reserve_renderer_page_for_owner(owner, load_inputs, &engine);
        let navigation = build_navigation_from_streaming_raw_response_with_engine_async(
            &mut engine,
            page_reservation,
            load_inputs,
            requested_url,
            request_method,
            request_headers,
            response,
            network_observation_journal,
            response_code,
            response_headers_override,
            body_progress_source,
            None,
            None,
            CommittedDocumentResourceSource::Synthetic,
            RendererReplyBoundary::Stage,
        )
        .await?;
        Ok(navigation)
    }

    fn build_download_from_raw_response(
        response: RawResponse,
        network_observation_journal: NetworkObservationJournal,
        body_progress_source: &MainDocumentBodyProgressSource,
    ) -> DownloadNavigation {
        let (head, body) = response.into_body();
        let network_extra_info_available = network_observation_journal
            .has_response_observation_for_redirect_hop(head.redirect_chain.len());
        let body = body
            .try_into_materialized_bytes()
            .expect("RawResponse body should remain materialized at the download boundary");
        let response_from_cache = head.from_cache;
        let negotiated_http_version = head.negotiated_http_version;
        let final_url = head.final_url;
        let network_events = CompletedMainDocumentNetworkEvents::new(
            head.request_cookie_report,
            head.status,
            head.headers,
            head.cookie_set_reports,
            head.redirect_chain,
            network_extra_info_available,
            response_from_cache,
        )
        .with_negotiated_http_version(negotiated_http_version)
        .with_network_observation_journal(network_observation_journal);
        DownloadNavigation {
            final_url,
            progress_transfer: CompletedDownloadProgressTransfer::new(
                body,
                body_progress_source.completed_body_network_events(network_events),
            ),
        }
    }

    #[cfg(test)]
    pub(crate) fn current_navigation_initiator_url(&self) -> Option<Url> {
        self.navigation_initiator_url_for_owner(&CommandOwnerScope::capture(self, None))
    }
}

fn captured_navigation_mime_type(
    head: &ResponseHead,
    body: &CapturedBody,
) -> anyhow::Result<String> {
    let mut sniffer =
        moli_web_mime::NavigationMimeSniffer::new(head.final_url.scheme(), &head.headers);
    if let Some(mime) = sniffer.mime_type() {
        return Ok(mime.to_owned());
    }
    let mut reader = body.chunk_reader(moli_web_mime::NAVIGATION_MIME_PREFIX_LIMIT)?;
    loop {
        match reader.next_chunk()? {
            Some(chunk) => sniffer.push(&chunk),
            None => return Ok(sniffer.finish().to_owned()),
        }
        if let Some(mime) = sniffer.mime_type() {
            return Ok(mime.to_owned());
        }
    }
}

async fn prepare_navigation_from_captured_raw_response_with_engine_async(
    engine: &mut NavigationEngine,
    page_reservation: RendererDocumentPreparationTarget,
    load_inputs: &TargetNavigationLoadInputs,
    requested_url: Url,
    request_method: String,
    request_headers: moli_fetch::RequestHeaders,
    head: ResponseHead,
    body: CapturedBody,
    body_progress_source: MainDocumentBodyProgressSource,
    network_observation_journal: NetworkObservationJournal,
    network_error_page: Option<NetworkErrorPageNavigation>,
    synthetic_body: bool,
    reply_boundary: RendererReplyBoundary,
) -> Result<ResponseCommitReady> {
    let network_extra_info_available = network_observation_journal
        .has_response_observation_for_redirect_hop(head.redirect_chain.len());
    if network_error_page.is_none()
        && response_status_may_use_http_error_page(head.status)
        && body.len() == 0
    {
        body_progress_source.emit_response_metadata(
            head.request_cookie_report.as_ref(),
            &head.redirect_chain,
            &head.final_url,
            head.status,
            &head.headers,
            &head.cookie_set_reports,
            &network_observation_journal,
            network_extra_info_available,
            head.from_cache,
            head.negotiated_http_version,
        );
        let status = head.status;
        let unreachable_url = head.final_url;
        let body = CapturedBody::from_string(http_error_page_html(&unreachable_url, status));
        return prepare_browser_owned_error_page_navigation_with_engine_async(
            engine,
            page_reservation,
            load_inputs,
            unreachable_url,
            request_method,
            request_headers,
            HTTP_RESPONSE_CODE_FAILURE_ERROR_TEXT.to_owned(),
            body,
            reply_boundary,
        )
        .await;
    }
    prepare_captured_document_response_with_engine_async(
        engine,
        page_reservation,
        load_inputs,
        requested_url,
        request_method,
        request_headers,
        head,
        body,
        body_progress_source,
        network_observation_journal,
        network_error_page,
        synthetic_body,
        reply_boundary,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn prepare_captured_document_response_with_engine_async(
    engine: &mut NavigationEngine,
    page_reservation: RendererDocumentPreparationTarget,
    load_inputs: &TargetNavigationLoadInputs,
    requested_url: Url,
    request_method: String,
    request_headers: moli_fetch::RequestHeaders,
    head: ResponseHead,
    body: CapturedBody,
    body_progress_source: MainDocumentBodyProgressSource,
    network_observation_journal: NetworkObservationJournal,
    network_error_page: Option<NetworkErrorPageNavigation>,
    synthetic_body: bool,
    reply_boundary: RendererReplyBoundary,
) -> Result<ResponseCommitReady> {
    let navigation_mime_type = captured_navigation_mime_type(&head, &body)?;
    let body_progress_source =
        body_progress_source.with_response_mime_type(navigation_mime_type.clone());
    let auxiliary_document_response = load_inputs
        .auxiliary_document_response
        .as_ref()
        .map(|producer| (producer.clone(), head.clone()));
    let body_network_progress_state = body_progress_source
        .body_network_progress_for_response_head(&head, network_observation_journal);
    let fetch_subresource_interception_classes = load_inputs.fetch_subresource_interception;
    let response_from_cache = head.from_cache;
    let final_url = head.final_url;
    let response_status = head.status;
    let response_headers = head.headers;
    let redirected = head.redirected;
    let redirect_chain = head.redirect_chain.into_iter().map(Into::into).collect();
    let (body_tx, body_rx) = mpsc::channel(EXTERNAL_RAW_BODY_CHANNEL_CAPACITY);
    let (completion_tx, completion_rx) = oneshot::channel();
    let raw_body = moli_core::runtime::ExternalRawDocumentBodyStream::new(body_rx, completion_rx)
        .with_navigation_mime_type(navigation_mime_type);
    let page_storage = load_inputs.page_storage_handles();
    let main_document_commit = load_inputs
        .main_document_commit_for_final_url(&final_url, network_error_page.as_ref())
        .map(Arc::new);
    let prepared_future = engine
        .prepare_streaming_raw_page_from_external_body_with_storage_and_inspector_session_restores_async(
            page_reservation,
            load_inputs.window_identity.clone(),
            page_storage.into_navigation_storage(),
            requested_url.clone(),
            final_url.clone(),
            load_inputs.navigation_initiator_url.clone(),
            redirected,
            redirect_chain,
            response_status,
            response_headers.clone(),
            raw_body,
            load_inputs.document_start_scripts.clone(),
            load_inputs.runtime_bindings.clone(),
            load_inputs
                .runtime_inspector_session_restore_snapshots
                .clone(),
            load_inputs.extra_http_headers.clone(),
            load_inputs.script_execution_disabled,
            load_inputs.bypass_content_security_policy,
            load_inputs.emulated_media.clone(),
            load_inputs.viewport_surface,
            load_inputs.network_offline,
            load_inputs.blocked_url_patterns.clone(),
            fetch_subresource_interception_classes,
            PageVmInitStage::DomContentLoaded,
            reply_boundary,
            load_inputs.root_frame_id.clone(),
            CommittedDocumentResourceSource::Synthetic,
            None,
            main_document_commit.as_deref().cloned(),
            load_inputs.navigation_history.clone(),
        );
    let captured_body = body.clone();
    let body_capture_task = spawn_captured_body_replay(body, body_tx, completion_tx);
    let prepared_page = match prepared_future.await {
        Ok(prepared_page) => prepared_page,
        Err(error) => {
            body_capture_task.abort();
            return Err(error.context(format!(
                "failed to prepare captured page `{}`",
                requested_url
            )));
        }
    };

    Ok(ResponseCommitReady {
        stable_page_target: load_inputs
            .document_replacement
            .as_ref()
            .map(|replacement| replacement.identity.clone()),
        auxiliary_document_response,
        prepared_page: Some(prepared_page),
        body_capture: Some(ResponseCommitBodyCapture {
            task: body_capture_task,
            captured_body: Some(captured_body),
            streaming_body: None,
        }),
        body_completion_sink: None,
        body_progress_source,
        body_network_progress_state: Some(body_network_progress_state),
        synthetic_body,
        requested_url,
        final_url,
        request_method,
        request_headers,
        response_status,
        response_headers,
        response_from_cache,
        timing_started: None,
        main_document_commit,
        network_error_page,
    })
}

fn build_navigation_network_request(
    load_inputs: &TargetNavigationLoadInputs,
    method: &str,
    raw_url: &str,
    body: Option<bytes::Bytes>,
    request_headers: moli_fetch::RequestHeaders,
    auth: Option<SubresourceAuthCredentials>,
) -> Result<Request> {
    validate_navigation_network_request(load_inputs, method, raw_url, &request_headers)?;
    let url =
        Url::parse(raw_url).with_context(|| format!("failed to build request for `{raw_url}`"))?;
    let mut request = navigation_request(load_inputs, method, url, body, request_headers);
    request.set_auth(auth.map(Into::into));
    Ok(request)
}

fn navigation_request(
    load_inputs: &TargetNavigationLoadInputs,
    method: &str,
    url: Url,
    body: Option<bytes::Bytes>,
    request_headers: moli_fetch::RequestHeaders,
) -> Request {
    let mut request = Request::new_browser(
        method,
        url,
        body,
        request_headers,
        load_inputs
            .navigation_request_origin
            .clone()
            .unwrap_or_else(|| {
                load_inputs
                    .navigation_initiator_url
                    .as_ref()
                    .map_or(moli_url::WebOrigin::Opaque, moli_url::WebOrigin::from_url)
            }),
    )
    .with_redirect_headers(load_inputs.redirect_headers.clone())
    .with_redirect_chain(load_inputs.redirect_chain.clone())
    .with_top_level_navigation_cookie_context()
    .with_page_network_policy()
    .with_browser_navigation_kind(load_inputs.browser_navigation_kind);
    if request.url.scheme() == "file" {
        request = request.with_local_file_navigation_access(load_inputs.local_file_access);
    }
    if !load_inputs.infer_navigation_referrer {
        request = request.without_inferred_referrer();
    }
    if let Some(metadata) = load_inputs.navigation_request_metadata.as_ref() {
        request = request.with_subresource_request_metadata(metadata.clone());
    }
    if let Some(initiator_url) = load_inputs.navigation_initiator_url.as_ref() {
        request = request.with_initiator_url(initiator_url);
    }
    request
}

pub(super) fn apply_intercepted_navigation_response_effects(
    client: &moli_core::network::ResourceRequestClient,
    load_inputs: &TargetNavigationLoadInputs,
    requested_url: &Url,
    request_method: &str,
    response_url: &Url,
    status: u16,
    headers: &[(String, Vec<u8>)],
    redirect_chain: &[moli_fetch::RedirectInfo],
    kind: InterceptedResponseKind<'_>,
) -> Result<Vec<moli_cookie_jar::StoredCookieSetReport>> {
    client.apply_intercepted_response_effects(
        || {
            navigation_request(
                load_inputs,
                request_method,
                requested_url.clone(),
                None,
                Default::default(),
            )
            .with_response_redirect_chain(redirect_chain.iter().cloned())
        },
        response_url,
        status,
        headers,
        kind,
    )
}

fn validate_navigation_network_request(
    load_inputs: &TargetNavigationLoadInputs,
    method: &str,
    raw_url: &str,
    request_headers: &moli_fetch::RequestHeaders,
) -> Result<()> {
    ensure_url_not_blocked_for_load_inputs(load_inputs, raw_url)?;
    if load_inputs.network_offline {
        let requested_url = Url::parse(raw_url)
            .with_context(|| format!("failed to parse request url `{raw_url}`"))?;
        return Err(NavigationNetworkError {
            kind: NavigationNetworkErrorKind::InternetDisconnected,
            unreachable_url: requested_url,
            request_method: method.to_owned(),
            request_headers: request_headers.clone(),
        }
        .into());
    }
    Ok(())
}

fn ensure_url_not_blocked_for_load_inputs(
    load_inputs: &TargetNavigationLoadInputs,
    raw_url: &str,
) -> Result<()> {
    if load_inputs
        .blocked_url_patterns
        .iter()
        .any(|pattern| url_pattern_matches(pattern, raw_url))
    {
        Err(NavigationRequestBlocked.into())
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavigationLoadInputOverrideMode {
    FreshlyBuiltPage,
    ExistingPage,
}

async fn apply_navigation_load_input_overrides_async(
    page: &mut moli_core::page::Page,
    load_inputs: &TargetNavigationLoadInputs,
    mode: NavigationLoadInputOverrideMode,
) -> Result<()> {
    if !load_inputs.permission_overrides.is_empty()
        || mode == NavigationLoadInputOverrideMode::ExistingPage
    {
        page.set_permission_overrides_async(&load_inputs.permission_overrides)
            .await
            .context("failed to apply page permission overrides")?;
    }
    page.set_scrollbars_hidden_async(load_inputs.scrollbars_hidden)
        .await
        .context("failed to apply page scrollbar emulation")?;
    if mode == NavigationLoadInputOverrideMode::FreshlyBuiltPage {
        return Ok(());
    }
    // Locale/timezone claims belong to the protocol configuration owner, not
    // the new Document. Native isolates inherit the process default at entry.
    page.set_script_execution_disabled_async(load_inputs.script_execution_disabled)
        .await
        .context("failed to apply page script execution override")?;
    page.set_bypass_content_security_policy_async(load_inputs.bypass_content_security_policy)
        .await
        .context("failed to apply page CSP bypass override")?;
    page.set_emulated_media_async(&load_inputs.emulated_media)
        .await
        .context("failed to apply page emulated media")?;
    page.set_viewport_surface_async(load_inputs.viewport_surface)
        .await
        .context("failed to apply page viewport surface")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use anyhow::Result;

    use super::{
        BackgroundNavigationEarlyResult, decode_data_url_body, decode_data_url_response,
        decode_text_html_data_url, decoded_data_url_navigation_response,
        inline_html_navigation_source,
    };
    use serde_json::json;

    #[test]
    fn network_error_page_escapes_url_and_error_markup() {
        let url = url::Url::parse("https://error.test/path?first=1&second=2").unwrap();
        let html = super::network_error_page_html(&url, "café <script>alert(\"'&\");</script>");
        assert!(html.contains(
            "<strong>https:&#x2f;&#x2f;error.test&#x2f;path?first=1&amp;second=2</strong>"
        ));
        assert!(html.contains(
            "<div>café &lt;script&gt;alert(&quot;&#x27;&amp;&quot;);&lt;&#x2f;script&gt;</div>"
        ));
        assert!(!html.contains("<script>"));
    }

    #[tokio::test]
    async fn shared_body_cancellation_keeps_a_typed_cause_for_both_consumers() {
        let (completion_tx, completion_rx) = tokio::sync::oneshot::channel();
        let error = anyhow::Error::new(moli_fetch::FetchCancelled)
            .context("failed to read page body from stream");
        let navigation_error = super::complete_body_capture(Err(error), completion_tx)
            .expect_err("cancelled body capture must fail navigation");
        let renderer_error = completion_rx.await.unwrap().unwrap_err();
        for error in [navigation_error, renderer_error] {
            let error = error.context("consumer context");
            assert!(moli_fetch::is_fetch_cancelled(&error));
            assert!(error.root_cause().is::<moli_fetch::FetchCancelled>());
        }
    }

    #[tokio::test]
    async fn streaming_body_failure_preserves_source_for_renderer_and_navigation() {
        for error_kind in [
            std::io::ErrorKind::ConnectionReset,
            std::io::ErrorKind::UnexpectedEof,
        ] {
            let (chunks_tx, chunks_rx) = tokio::sync::mpsc::unbounded_channel();
            chunks_tx.send(b"partial body".to_vec()).unwrap();
            drop(chunks_tx);
            let (finish_tx, finish_rx) = tokio::sync::oneshot::channel();
            finish_tx
                .send(Err(anyhow::Error::new(std::io::Error::new(
                    error_kind,
                    "typed body transport failure",
                ))
                .context("transport completion failed")))
                .unwrap();
            let response = moli_fetch::StreamingRawResponse::new(
                url::Url::parse("https://example.test/document").unwrap(),
                200,
                Vec::new(),
                None,
                Vec::new(),
                false,
                Vec::new(),
                chunks_rx,
                moli_fetch::FetchCancelHandle::new(),
                finish_rx,
            );
            let (body_tx, mut body_rx) = tokio::sync::mpsc::channel(1);
            let (completion_tx, completion_rx) = tokio::sync::oneshot::channel();
            let streaming_body = super::StreamingMainDocumentCapture::default();
            let task = super::spawn_streaming_body_capture(
                response,
                None,
                body_tx,
                completion_tx,
                streaming_body.clone(),
            );
            assert_eq!(body_rx.recv().await.unwrap(), b"partial body");
            assert!(body_rx.recv().await.is_none());
            let navigation_error = super::ResponseCommitBodyCapture {
                task,
                captured_body: None,
                streaming_body: None,
            }
            .resolve()
            .await
            .expect_err("partial response must fail navigation capture");
            let renderer_error = completion_rx
                .await
                .unwrap()
                .expect_err("renderer must receive the transport failure");
            assert!(
                streaming_body.lock().is_none(),
                "truncated input never publishes a completed body"
            );
            for error in [&navigation_error, &renderer_error] {
                let cause = error
                    .root_cause()
                    .downcast_ref::<std::io::Error>()
                    .expect("shared body failure must retain the typed I/O cause");
                assert_eq!(cause.kind(), error_kind);
                assert!(format!("{error:#}").contains("transport completion failed"));
                assert!(format!("{error:#}").contains("failed to read page body from stream"));
            }
            assert!(std::ptr::eq(
                navigation_error.root_cause(),
                renderer_error.root_cause()
            ));
        }
    }

    #[tokio::test]
    async fn cancelled_body_capture_retains_join_error() {
        let task = tokio::spawn(std::future::pending::<Result<super::CapturedBody>>());
        task.abort();
        let error = super::ResponseCommitBodyCapture {
            task,
            captured_body: None,
            streaming_body: None,
        }
        .resolve()
        .await
        .expect_err("cancelled capture must fail");
        assert!(
            error
                .downcast_ref::<tokio::task::JoinError>()
                .expect("capture must preserve the task failure type")
                .is_cancelled()
        );
        assert!(format!("{error:#}").contains("main document body capture task failed"));
    }

    #[test]
    fn decode_text_html_data_url_uses_data_url_processor() {
        assert_eq!(
            decode_text_html_data_url("data:text/html,%3Cmain%3Edecoded%3C/main%3E")
                .expect("text/html data url")
                .expect("decoded body"),
            "<main>decoded</main>"
        );
        assert_eq!(
            decode_text_html_data_url(
                "data:text/html;charset=utf-8;base64,PHRpdGxlPmI2NDwvdGl0bGU+"
            )
            .expect("text/html data url")
            .expect("decoded body"),
            "<title>b64</title>"
        );
        assert_eq!(
            decode_text_html_data_url("data:text/html,<style>#x{display:flex}</style>")
                .expect("legacy raw text/html data url")
                .expect("decoded body"),
            "<style>#x{display:flex}</style>"
        );
        assert!(decode_text_html_data_url("data:text/plain,plain").is_none());
    }

    #[test]
    fn inline_html_data_url_navigation_response_reports_content_type() {
        let source = inline_html_navigation_source("data:text/html,<main>hello</main>")
            .expect("inline html data url")
            .expect("navigation source");

        assert_eq!(source.html, "<main>hello</main>");
        assert_eq!(
            source.response_headers,
            vec![("Content-Type".to_owned(), b"text/html".to_vec())]
        );
    }

    #[test]
    fn decode_data_url_body_handles_plain_and_base64_payloads() {
        assert_eq!(
            decode_data_url_body("data:,hello%20world#fragment")
                .expect("data url")
                .expect("decoded body"),
            b"hello world"
        );
        assert_eq!(
            decode_data_url_body("data:application/octet-stream;base64,AP9h")
                .expect("data url")
                .expect("decoded body"),
            vec![0, 255, b'a']
        );
    }

    #[test]
    fn decode_data_url_response_reports_mime_type() {
        let plain = decode_data_url_response("data:,hello%20world")
            .expect("data url")
            .expect("decoded body");
        assert_eq!(plain.content_type, "text/plain;charset=US-ASCII");
        assert_eq!(plain.body, b"hello world");

        let binary = decode_data_url_response("data:application/octet-stream;base64,AP9h")
            .expect("data url")
            .expect("decoded body");
        assert_eq!(binary.content_type, "application/octet-stream");
        assert_eq!(binary.body, vec![0, 255, b'a']);
    }

    #[test]
    fn decoded_data_url_navigation_response_builds_synthetic_raw_response() {
        let navigation_response =
            decoded_data_url_navigation_response("data:image/png;base64,AP9h")
                .expect("data url")
                .expect("navigation response");

        assert_eq!(
            navigation_response.requested_url.as_str(),
            "data:image/png;base64,AP9h"
        );
        assert_eq!(navigation_response.response.status, 200);
        assert_eq!(
            navigation_response.response.headers,
            vec![("Content-Type".to_owned(), b"image/png".to_vec())]
        );
        assert_eq!(navigation_response.response.body_bytes(), &[0, 255, b'a']);
        assert!(navigation_response.response.request_cookie_report.is_none());
        assert!(navigation_response.response.cookie_set_reports.is_empty());
        assert!(!navigation_response.response.redirected);
        assert!(navigation_response.response.redirect_chain.is_empty());
    }

    #[test]
    fn background_navigation_early_result_emits_typed_command_response() {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let early_result = BackgroundNavigationEarlyResult::new(
            sender,
            crate::conn::NavigationReplyTarget::new(42, Some("SID-nav")),
            json!({ "frameId": "FRAME-1", "loaderId": "LOADER-1" }),
        );

        assert!(early_result.emit());
        let event = receiver
            .try_recv()
            .expect("early navigation result should be sent");

        assert_eq!(event.protocol_message_id(), Some(42));
        assert!(
            event.protocol_message().is_none(),
            "early Page.navigate result should stay as a typed command response until wire projection"
        );
        assert_eq!(
            event.into_protocol_message(),
            json!({
                "id": 42,
                "result": { "frameId": "FRAME-1", "loaderId": "LOADER-1" },
                "sessionId": "SID-nav",
            })
        );
    }
}
