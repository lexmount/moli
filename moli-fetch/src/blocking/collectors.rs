use std::{num::NonZeroUsize, str, sync::Arc, time::Duration};

use anyhow::{Error, Result};
use curl::easy::{Easy2, Handler, WriteError};
use moli_cookie_jar::{
    NetworkCookieRequestContext, SharedBrowserCookieStore, StoredCookieQueryReport,
    StoredCookieSetReport,
};
use moli_http_cache::HttpCacheBodyWriter;
use moli_url::WebOrigin;
use tokio::sync::{mpsc, oneshot};
use tracing::debug;
use url::Url;

use crate::{
    CrossOriginResourcePolicy, FetchCancelHandle, FetchConfig, NetworkRequestExtraInfo, Request,
    RequestRedirectHandling,
    cancellation::ResponseProgress,
    clear_site_data::ClearSiteDataHandler,
    client_hints::{ClientHintResponseAction, ClientHintResponsePolicy},
    headers::{decode_http_header_bytes, parse_http_response_header_line},
    response::parse_http_response_status_line,
    response_effects::apply_http_response_effects,
};

use crate::RedirectInfo;

use super::{
    StreamingHtmlResponseStart, create_streaming_cache_body_writer_for_response_parts,
    next_redirect_url_from_parts,
};

fn is_interim_response_status(status: u16) -> bool {
    (100..200).contains(&status) && status != 101
}

// A stray line break can reach the header callback before curl reports a
// malformed status line. It cannot complete a header block or start a body.
fn has_final_status(status: u16) -> bool {
    status != 0 && !is_interim_response_status(status)
}

fn response_body_ends_at_headers(status: u16) -> bool {
    // These statuses do not expose a Fetch body. 101 switches the connection
    // out of ordinary HTTP response-body framing, while 204/205 terminate the
    // response at headers even if a test server sends bytes afterward.
    matches!(status, 101 | 204 | 205)
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RequestTransferMetrics {
    content_encoding: Option<String>,
    content_length: Option<u64>,
    transfer_size: Option<u64>,
    namelookup_ms: Option<u64>,
    connect_ms: Option<u64>,
    appconnect_ms: Option<u64>,
    pretransfer_ms: Option<u64>,
    starttransfer_ms: Option<u64>,
    total_ms: Option<u64>,
}

pub(crate) fn transfer_metrics_from_easy<H: Handler>(
    easy: &Easy2<H>,
    headers: &[(String, Vec<u8>)],
    timing: Option<crate::FetchCurlTiming>,
) -> RequestTransferMetrics {
    let content_encoding =
        response_header_value(headers, "content-encoding").map(std::borrow::Cow::into_owned);
    let content_length = response_header_value(headers, "content-length")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0);
    let transfer_size = easy
        .download_size()
        .ok()
        .map(|size| size.max(0.0) as u64)
        .zip(easy.header_size().ok())
        .map(|(download_size, header_size)| download_size.saturating_add(header_size));
    let timing = timing.unwrap_or_default();
    let namelookup_ms = timing.name_lookup.map(duration_to_ms);
    let connect_ms = timing.connect.map(duration_to_ms);
    let appconnect_ms = timing.app_connect.map(duration_to_ms);
    let pretransfer_ms = timing.pretransfer.map(duration_to_ms);
    let starttransfer_ms = easy.starttransfer_time().ok().map(duration_to_ms);
    let total_ms = timing.total.map(duration_to_ms);

    RequestTransferMetrics {
        content_encoding,
        content_length,
        transfer_size,
        namelookup_ms,
        connect_ms,
        appconnect_ms,
        pretransfer_ms,
        starttransfer_ms,
        total_ms,
    }
}

fn duration_to_ms(duration: Duration) -> u64 {
    duration.as_millis().try_into().unwrap_or(u64::MAX)
}

fn response_header_value<'a>(
    headers: &'a [(String, Vec<u8>)],
    name: &str,
) -> Option<std::borrow::Cow<'a, str>> {
    headers
        .iter()
        .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
        .map(|(_, value)| crate::decode_header_value(value))
}

pub(crate) fn log_request_completion(
    method: &str,
    request_url: &Url,
    final_url: &Url,
    status: u16,
    transfer_metrics: &RequestTransferMetrics,
) {
    debug!(
        method = %method,
        url = %request_url,
        final_url = %final_url,
        status,
        content_encoding = transfer_metrics.content_encoding.as_deref().unwrap_or("identity"),
        content_length = transfer_metrics.content_length,
        transfer_size = transfer_metrics.transfer_size,
        namelookup_ms = transfer_metrics.namelookup_ms,
        connect_ms = transfer_metrics.connect_ms,
        appconnect_ms = transfer_metrics.appconnect_ms,
        pretransfer_ms = transfer_metrics.pretransfer_ms,
        starttransfer_ms = transfer_metrics.starttransfer_ms,
        total_ms = transfer_metrics.total_ms,
        "fetch request complete"
    );
}

#[derive(Debug, Default)]
pub(crate) struct ResponseCollector {
    pub(crate) network_metadata: crate::NetworkResponseMetadata,
    body: Vec<u8>,
    headers: Vec<(String, Vec<u8>)>,
    status: u16,
    status_text: Option<String>,
    stop_at_redirect: bool,
    header_terminated: bool,
    max_response_size: Option<usize>,
    response_too_large: bool,
    cancel_handle: Option<FetchCancelHandle>,
    response_progress: Option<ResponseProgress>,
}

impl ResponseCollector {
    pub(crate) fn response_progress(&self) -> Option<&ResponseProgress> {
        self.response_progress.as_ref()
    }

    pub(crate) fn new(cancel_handle: Option<FetchCancelHandle>) -> Self {
        Self {
            response_progress: cancel_handle
                .as_ref()
                .map(FetchCancelHandle::response_progress),
            cancel_handle,
            ..Self::default()
        }
    }

    pub(crate) fn begin_request(
        &mut self,
        max_response_size: Option<usize>,
        stop_at_redirect: bool,
    ) {
        if let Some(cancel) = &self.cancel_handle {
            self.response_progress = Some(cancel.response_progress());
        }
        self.network_metadata = Default::default();
        self.body.clear();
        self.headers.clear();
        self.status = 0;
        self.status_text = None;
        self.stop_at_redirect = stop_at_redirect;
        self.header_terminated = false;
        self.max_response_size = max_response_size;
        self.response_too_large = false;
    }

    pub(crate) fn status_text(&self) -> Option<&str> {
        self.status_text.as_deref()
    }

    pub(crate) fn headers(&self) -> &[(String, Vec<u8>)] {
        &self.headers
    }

    pub(crate) fn body(&self) -> &[u8] {
        &self.body
    }

    pub(crate) fn header_terminated(&self) -> bool {
        self.header_terminated
    }
}

#[derive(Debug)]
pub struct StreamingResponseCollector {
    cookie_store: SharedBrowserCookieStore,
    corp_origin: Option<WebOrigin>,
    headers: Vec<(String, Vec<u8>)>,
    status_text: Option<String>,
    current_url: Option<Url>,
    response_cookie_context: Option<NetworkCookieRequestContext>,
    status: u16,
    max_response_size: Option<usize>,
    response_too_large: bool,
    response_bytes_received: usize,
    declared_identity_body_length: Option<NonZeroUsize>,
    cache_body_writer: Option<HttpCacheBodyWriter>,
    cache_plan: Option<StreamingCachePlan>,
    started: bool,
    headers_finalized: bool,
    header_terminated: bool,
    start_tx: Option<oneshot::Sender<Result<StreamingHtmlResponseStart>>>,
    body_tx: Option<mpsc::UnboundedSender<String>>,
    request_cookie_report: Option<StoredCookieQueryReport>,
    redirect_chain: Vec<RedirectInfo>,
    cookie_set_reports: Vec<StoredCookieSetReport>,
    callback_error: Option<String>,
    client_hint_response_policy: Option<ClientHintResponsePolicy>,
    clear_site_data_handler: Option<ClearSiteDataHandler>,
    client_hint_restart_requested: bool,
    cancel_handle: FetchCancelHandle,
    response_progress: ResponseProgress,
    utf8_pending: Vec<u8>,
    pub(crate) network_metadata: crate::NetworkResponseMetadata,
    network_request_extra_info: Option<NetworkRequestExtraInfo>,
}

#[derive(Debug, Clone)]
pub struct StreamingCachePlan {
    // The transfer owner and the body writer use the same effective
    // request for this hop. A redirect prepares a new request and takes
    // its own cache generation before handing off to the curl thread.
    config: Arc<FetchConfig>,
    generation: u64,
    request: Arc<Request>,
    request_url: Url,
    cookie_header: Option<String>,
}

impl StreamingCachePlan {
    pub(crate) fn for_request(
        config: &Arc<FetchConfig>,
        request: &Arc<Request>,
        request_url: &Url,
        cookie_header: Option<&str>,
    ) -> Option<Self> {
        let generation = config.http_cache_store()?.write_generation();
        Some(Self {
            config: Arc::clone(config),
            generation,
            request: Arc::clone(request),
            request_url: request_url.clone(),
            cookie_header: cookie_header.map(str::to_owned),
        })
    }

    fn create_body_writer(
        &self,
        status: u16,
        headers: &[(String, Vec<u8>)],
    ) -> Result<Option<HttpCacheBodyWriter>> {
        create_streaming_cache_body_writer_for_response_parts(
            &self.config,
            self.generation,
            &self.request,
            &self.request_url,
            self.cookie_header.as_deref(),
            status,
            headers,
        )
    }
}

#[derive(Debug)]
pub struct RawStreamingResponseCollector {
    cookie_store: SharedBrowserCookieStore,
    corp_origin: Option<WebOrigin>,
    headers: Vec<(String, Vec<u8>)>,
    status_text: Option<String>,
    current_url: Option<Url>,
    response_cookie_context: Option<NetworkCookieRequestContext>,
    status: u16,
    max_response_size: Option<usize>,
    response_too_large: bool,
    response_bytes_received: usize,
    declared_identity_body_length: Option<NonZeroUsize>,
    cache_body_writer: Option<HttpCacheBodyWriter>,
    cache_plan: Option<StreamingCachePlan>,
    started: bool,
    headers_finalized: bool,
    header_terminated: bool,
    streaming_upload: bool,
    start_tx: Option<oneshot::Sender<Result<StreamingHtmlResponseStart>>>,
    body_tx: Option<mpsc::Sender<Vec<u8>>>,
    write_paused: bool,
    request_cookie_report: Option<StoredCookieQueryReport>,
    redirect_chain: Vec<RedirectInfo>,
    cookie_set_reports: Vec<StoredCookieSetReport>,
    defer_not_modified_start: bool,
    callback_error: Option<String>,
    client_hint_response_policy: Option<ClientHintResponsePolicy>,
    clear_site_data_handler: Option<ClearSiteDataHandler>,
    client_hint_restart_requested: bool,
    cancel_handle: FetchCancelHandle,
    response_progress: ResponseProgress,
    redirect_handling: RequestRedirectHandling,
    pub(crate) network_metadata: crate::NetworkResponseMetadata,
    network_request_extra_info: Option<NetworkRequestExtraInfo>,
}

impl StreamingResponseCollector {
    pub(crate) fn set_corp_origin(&mut self, origin: Option<&WebOrigin>) {
        self.corp_origin = origin.cloned();
    }

    pub(crate) fn response_progress(&self) -> &ResponseProgress {
        &self.response_progress
    }

    pub fn new(
        cookie_store: SharedBrowserCookieStore,
        start_tx: oneshot::Sender<Result<StreamingHtmlResponseStart>>,
        body_tx: mpsc::UnboundedSender<String>,
        cancel_handle: FetchCancelHandle,
    ) -> Self {
        Self {
            cookie_store,
            corp_origin: None,
            headers: Vec::new(),
            current_url: None,
            response_cookie_context: None,
            status: 0,
            status_text: None,
            max_response_size: None,
            response_too_large: false,
            response_bytes_received: 0,
            declared_identity_body_length: None,
            cache_body_writer: None,
            cache_plan: None,
            started: false,
            headers_finalized: false,
            header_terminated: false,
            start_tx: Some(start_tx),
            body_tx: Some(body_tx),
            request_cookie_report: None,
            redirect_chain: Vec::new(),
            cookie_set_reports: Vec::new(),
            callback_error: None,
            client_hint_response_policy: None,
            clear_site_data_handler: None,
            client_hint_restart_requested: false,
            response_progress: cancel_handle.response_progress(),
            cancel_handle,
            utf8_pending: Vec::new(),
            network_metadata: Default::default(),
            network_request_extra_info: None,
        }
    }

    pub fn begin_request(
        &mut self,
        max_response_size: Option<usize>,
        current_url: Url,
        current_cookie_context: NetworkCookieRequestContext,
        request_cookie_report: Option<StoredCookieQueryReport>,
        response_credentials_allowed: bool,
        redirect_chain: Vec<RedirectInfo>,
        cache_body_writer: Option<HttpCacheBodyWriter>,
    ) {
        self.response_progress = self.cancel_handle.response_progress();
        self.headers.clear();
        self.status_text = None;
        self.current_url = Some(current_url);
        self.corp_origin = None;
        self.response_cookie_context =
            response_credentials_allowed.then_some(current_cookie_context);
        self.status = 0;
        self.max_response_size = max_response_size;
        self.response_too_large = false;
        self.response_bytes_received = 0;
        self.declared_identity_body_length = None;
        self.cache_body_writer = cache_body_writer;
        self.cache_plan = None;
        self.started = false;
        self.headers_finalized = false;
        self.header_terminated = false;
        self.request_cookie_report = request_cookie_report;
        self.redirect_chain = redirect_chain;
        self.network_request_extra_info = None;
        self.cookie_set_reports.clear();
        self.callback_error = None;
        self.client_hint_response_policy = None;
        self.client_hint_restart_requested = false;
        self.utf8_pending.clear();
        self.network_metadata = Default::default();
    }

    pub(crate) fn begin_request_with_cache_plan(
        &mut self,
        max_response_size: Option<usize>,
        current_url: Url,
        current_cookie_context: NetworkCookieRequestContext,
        request_cookie_report: Option<StoredCookieQueryReport>,
        response_credentials_allowed: bool,
        redirect_chain: Vec<RedirectInfo>,
        network_request_extra_info: Option<NetworkRequestExtraInfo>,
        cache_plan: Option<StreamingCachePlan>,
        response_progress: ResponseProgress,
    ) {
        self.begin_request(
            max_response_size,
            current_url,
            current_cookie_context,
            request_cookie_report,
            response_credentials_allowed,
            redirect_chain,
            None,
        );
        self.response_progress = response_progress;
        self.network_request_extra_info = network_request_extra_info;
        self.cache_plan = cache_plan;
    }

    pub(crate) fn status_text(&self) -> Option<&str> {
        self.status_text.as_deref()
    }

    pub fn headers(&self) -> &[(String, Vec<u8>)] {
        &self.headers
    }

    pub fn take_cache_body_writer(&mut self) -> Option<HttpCacheBodyWriter> {
        self.cache_body_writer.take()
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn response_too_large_limit(&self) -> Option<usize> {
        if self.response_too_large {
            self.max_response_size
        } else {
            None
        }
    }

    pub fn started(&self) -> bool {
        self.started
    }

    pub fn header_terminated(&self) -> bool {
        self.header_terminated
    }

    pub fn take_cookie_set_reports(&mut self) -> Vec<StoredCookieSetReport> {
        std::mem::take(&mut self.cookie_set_reports)
    }

    pub fn take_callback_error(&mut self) -> Option<String> {
        self.callback_error.take()
    }

    pub(crate) fn set_network_response_policy(
        &mut self,
        policy: ClientHintResponsePolicy,
        clear_site_data_handler: ClearSiteDataHandler,
    ) {
        self.client_hint_response_policy = Some(policy);
        self.clear_site_data_handler = Some(clear_site_data_handler);
    }

    pub(crate) fn client_hint_restart_requested(&self) -> bool {
        self.client_hint_restart_requested
    }

    pub(crate) fn finish_headers_at_eof(&mut self) -> Result<()> {
        if self.headers_finalized || self.cancel_handle.is_cancelled() {
            return Ok(());
        }
        anyhow::ensure!(
            has_final_status(self.status),
            "response ended without final HTTP headers"
        );
        // Curl may accept EOF after complete header lines without delivering
        // the empty separator. Run the usual cookie/cache/client-hint policy
        // before the owner decides whether to publish or retry this response.
        self.finalize_headers();
        if let Some(error) = &self.callback_error {
            return Err(Error::msg(error.clone()));
        }
        Ok(())
    }

    fn finalize_headers(&mut self) -> bool {
        if self.response_too_large {
            return false;
        }

        if !has_final_status(self.status) {
            return true;
        }

        let Some(current_url) = self.current_url.clone() else {
            return true;
        };

        self.headers_finalized = true;
        let effects = match apply_http_response_effects(
            &self.cookie_store,
            &current_url,
            &self.headers,
            self.response_cookie_context.as_ref(),
            self.client_hint_response_policy.as_ref(),
            self.clear_site_data_handler.as_ref(),
        ) {
            Ok(effects) => effects,
            Err(error) => {
                self.callback_error = Some(error.to_string());
                return false;
            }
        };
        self.cookie_set_reports = effects.cookie_set_reports;
        if effects.client_hint_action == ClientHintResponseAction::RestartNavigation {
            self.client_hint_restart_requested = true;
            return false;
        }
        if let Some(origin) = &self.corp_origin
            && let Some(policy) = CrossOriginResourcePolicy::from_headers(&self.headers)
            && let Err(error) = policy.check(origin, &current_url)
        {
            self.callback_error = Some(error);
            return false;
        }
        let declared_body_length = crate::identity_encoded_content_length(&self.headers)
            .and_then(|length| usize::try_from(length).ok());
        self.declared_identity_body_length = declared_body_length.and_then(NonZeroUsize::new);
        // Create the cache writer only after final response headers prove the
        // response is cacheable.
        self.maybe_create_cache_body_writer();
        self.maybe_emit_start(declared_body_length == Some(0));
        if response_body_ends_at_headers(self.status) && self.started {
            self.finish_streaming_body();
            self.header_terminated = true;
            return false;
        }
        true
    }

    fn maybe_create_cache_body_writer(&mut self) {
        if self.cache_body_writer.is_some() {
            self.cache_plan.take();
            return;
        }
        let Some(cache_plan) = self.cache_plan.take() else {
            return;
        };
        match cache_plan.create_body_writer(self.status, &self.headers) {
            Ok(Some(writer)) => {
                self.cache_body_writer = Some(writer);
            }
            Ok(None) => {}
            Err(error) => {
                debug!("failed to create streaming cache body writer: {error}");
            }
        }
    }

    fn maybe_emit_start(&mut self, body_is_empty: bool) {
        if self.started || self.response_too_large {
            return;
        }
        let Some(current_url) = self.current_url.clone() else {
            return;
        };
        if next_redirect_url_from_parts(&current_url, self.status, &self.headers, 0)
            .ok()
            .flatten()
            .is_some()
        {
            return;
        }
        if body_is_empty || response_body_ends_at_headers(self.status) {
            self.response_progress.commit();
        }
        self.started = true;
        if let Some(start_tx) = self.start_tx.take() {
            let _ = start_tx.send(Ok(StreamingHtmlResponseStart {
                navigation_cache_body: None,
                body_backing: None,
                final_url: current_url,
                status: self.status,
                status_text: self.status_text.clone(),
                headers: self.headers.clone(),
                request_cookie_report: self.request_cookie_report.clone(),
                request_include_credentials: self.response_cookie_context.is_some(),
                cookie_set_reports: self.cookie_set_reports.clone(),
                redirected: !self.redirect_chain.is_empty(),
                redirect_chain: self.redirect_chain.clone(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                network_metadata: self.network_metadata.clone(),
                network_request_extra_info: self.network_request_extra_info.clone(),
            }));
        }
    }

    fn send_lossy_chunk(&mut self, chunk: &[u8]) {
        // Ignore bytes for interim/redirect responses until the final response
        // has been announced to the streaming consumer.
        if chunk.is_empty() || !self.started {
            return;
        }
        // Chunk events are high-cardinality on large documents. Keep them
        // behind the explicit nav-timing switch instead of relying only on the
        // subscriber's INFO filter, otherwise ordinary INFO logging becomes a
        // per-chunk hot path.
        if moli_trace::cdp_nav_timing_enabled() {
            tracing::info!(
                target: "moli_cdp_nav_timing",
                url = %self.current_url.as_ref().map(Url::as_str).unwrap_or(""),
                chunk_bytes = chunk.len(),
                response_bytes_received = self.response_bytes_received,
                stage = "streaming_html_chunk_send",
            );
        }
        let chunk = String::from_utf8_lossy(chunk).into_owned();
        if let Some(body_tx) = &self.body_tx {
            let send_failed = body_tx.send(chunk).is_err();
            if send_failed {
                self.cancel_handle.cancel();
                self.body_tx.take();
            }
        }
    }

    fn write_cache_body_bytes(&mut self, data: &[u8]) {
        if data.is_empty() || !self.started {
            return;
        }
        if let Some(cache_body_writer) = self.cache_body_writer.as_mut()
            && let Err(error) = cache_body_writer.write_all(data)
        {
            // Cache writes are best-effort. Like Chromium, a cache write failure
            // should not break delivery of the network response to the consumer.
            debug!("failed to append streaming response body to cache: {error}");
            self.cache_body_writer.take();
        }
    }

    fn stream_body_bytes(&mut self, data: &[u8]) {
        self.utf8_pending.extend_from_slice(data);
        loop {
            match str::from_utf8(&self.utf8_pending) {
                Ok(valid) => {
                    let valid = valid.as_bytes().to_vec();
                    self.send_lossy_chunk(&valid);
                    self.utf8_pending.clear();
                    break;
                }
                Err(error) => {
                    let valid_up_to = error.valid_up_to();
                    if valid_up_to > 0 {
                        let valid = self.utf8_pending[..valid_up_to].to_vec();
                        self.send_lossy_chunk(&valid);
                    }
                    match error.error_len() {
                        Some(error_len) => {
                            let invalid_end = valid_up_to + error_len;
                            let invalid = self.utf8_pending[valid_up_to..invalid_end].to_vec();
                            self.send_lossy_chunk(&invalid);
                            self.utf8_pending.drain(..invalid_end);
                        }
                        None => {
                            self.utf8_pending.drain(..valid_up_to);
                            break;
                        }
                    }
                }
            }
        }
    }

    pub fn finish_streaming_body(&mut self) {
        if !self.utf8_pending.is_empty() {
            let tail = std::mem::take(&mut self.utf8_pending);
            self.send_lossy_chunk(&tail);
        }
        self.body_tx.take();
    }

    pub(crate) fn take_response_channels(
        &mut self,
    ) -> (
        Option<oneshot::Sender<Result<StreamingHtmlResponseStart>>>,
        Option<mpsc::UnboundedSender<String>>,
    ) {
        (self.start_tx.take(), self.body_tx.take())
    }

    pub fn abort_started_body(&mut self) {
        self.body_tx.take();
    }

    pub fn fail(&mut self, error: Error) {
        if let Some(start_tx) = self.start_tx.take() {
            let _ = start_tx.send(Err(error));
        }
        self.body_tx.take();
    }
}

impl RawStreamingResponseCollector {
    pub(crate) fn set_corp_origin(&mut self, origin: Option<&WebOrigin>) {
        self.corp_origin = origin.cloned();
    }

    pub(crate) fn response_progress(&self) -> &ResponseProgress {
        &self.response_progress
    }

    pub fn new(
        cookie_store: SharedBrowserCookieStore,
        start_tx: oneshot::Sender<Result<StreamingHtmlResponseStart>>,
        body_tx: mpsc::Sender<Vec<u8>>,
        cancel_handle: FetchCancelHandle,
    ) -> Self {
        let response_progress = cancel_handle.response_progress();
        Self {
            cookie_store,
            corp_origin: None,
            headers: Vec::new(),
            current_url: None,
            response_cookie_context: None,
            status: 0,
            status_text: None,
            max_response_size: None,
            response_too_large: false,
            response_bytes_received: 0,
            declared_identity_body_length: None,
            cache_body_writer: None,
            cache_plan: None,
            started: false,
            headers_finalized: false,
            header_terminated: false,
            start_tx: Some(start_tx),
            body_tx: Some(body_tx),
            write_paused: false,
            request_cookie_report: None,
            redirect_chain: Vec::new(),
            cookie_set_reports: Vec::new(),
            defer_not_modified_start: false,
            callback_error: None,
            client_hint_response_policy: None,
            clear_site_data_handler: None,
            client_hint_restart_requested: false,
            cancel_handle,
            response_progress,
            redirect_handling: RequestRedirectHandling::Follow,
            streaming_upload: false,
            network_metadata: Default::default(),
            network_request_extra_info: None,
        }
    }

    fn begin_request(
        &mut self,
        max_response_size: Option<usize>,
        current_url: Url,
        current_cookie_context: NetworkCookieRequestContext,
        request_cookie_report: Option<StoredCookieQueryReport>,
        response_credentials_allowed: bool,
        redirect_chain: Vec<RedirectInfo>,
        response_progress: ResponseProgress,
    ) {
        self.headers.clear();
        self.status_text = None;
        self.current_url = Some(current_url);
        self.corp_origin = None;
        self.response_cookie_context =
            response_credentials_allowed.then_some(current_cookie_context);
        self.status = 0;
        self.max_response_size = max_response_size;
        self.response_too_large = false;
        self.response_bytes_received = 0;
        self.declared_identity_body_length = None;
        self.response_progress = response_progress;
        self.redirect_handling = RequestRedirectHandling::Follow;
        self.streaming_upload = false;
        self.cache_body_writer = None;
        self.cache_plan = None;
        self.started = false;
        self.headers_finalized = false;
        self.header_terminated = false;
        self.request_cookie_report = request_cookie_report;
        self.redirect_chain = redirect_chain;
        self.network_request_extra_info = None;
        self.cookie_set_reports.clear();
        self.defer_not_modified_start = false;
        self.callback_error = None;
        self.client_hint_response_policy = None;
        self.client_hint_restart_requested = false;
        self.network_metadata = Default::default();
    }

    pub(crate) fn begin_request_with_cache_plan(
        &mut self,
        max_response_size: Option<usize>,
        current_url: Url,
        current_cookie_context: NetworkCookieRequestContext,
        request_cookie_report: Option<StoredCookieQueryReport>,
        response_credentials_allowed: bool,
        redirect_chain: Vec<RedirectInfo>,
        network_request_extra_info: Option<NetworkRequestExtraInfo>,
        cache_plan: Option<StreamingCachePlan>,
        defer_not_modified_start: bool,
        response_progress: ResponseProgress,
        redirect_handling: RequestRedirectHandling,
    ) {
        self.begin_request(
            max_response_size,
            current_url,
            current_cookie_context,
            request_cookie_report,
            response_credentials_allowed,
            redirect_chain,
            response_progress,
        );
        self.network_request_extra_info = network_request_extra_info;
        self.cache_plan = cache_plan;
        self.defer_not_modified_start = defer_not_modified_start;
        self.redirect_handling = redirect_handling;
    }

    pub(crate) fn set_streaming_upload(&mut self, streaming_upload: bool) {
        self.streaming_upload = streaming_upload;
    }

    pub(crate) fn status_text(&self) -> Option<&str> {
        self.status_text.as_deref()
    }

    pub fn headers(&self) -> &[(String, Vec<u8>)] {
        &self.headers
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn response_too_large_limit(&self) -> Option<usize> {
        if self.response_too_large {
            self.max_response_size
        } else {
            None
        }
    }

    pub fn started(&self) -> bool {
        self.started
    }

    pub fn header_terminated(&self) -> bool {
        self.header_terminated
    }

    pub fn take_cookie_set_reports(&mut self) -> Vec<StoredCookieSetReport> {
        std::mem::take(&mut self.cookie_set_reports)
    }

    pub fn take_cache_body_writer(&mut self) -> Option<HttpCacheBodyWriter> {
        self.cache_body_writer.take()
    }

    pub fn take_callback_error(&mut self) -> Option<String> {
        self.callback_error.take()
    }

    pub(crate) fn set_network_response_policy(
        &mut self,
        policy: ClientHintResponsePolicy,
        clear_site_data_handler: ClearSiteDataHandler,
    ) {
        self.client_hint_response_policy = Some(policy);
        self.clear_site_data_handler = Some(clear_site_data_handler);
    }

    pub(crate) fn client_hint_restart_requested(&self) -> bool {
        self.client_hint_restart_requested
    }

    pub(crate) fn finish_headers_at_eof(&mut self) -> Result<()> {
        if self.headers_finalized || self.cancel_handle.is_cancelled() {
            return Ok(());
        }
        anyhow::ensure!(
            has_final_status(self.status),
            "response ended without final HTTP headers"
        );
        // A deferred redirect or 304 has not started either, so track header
        // finalization separately to avoid applying its response policy twice.
        self.finalize_headers();
        if let Some(error) = &self.callback_error {
            return Err(Error::msg(error.clone()));
        }
        Ok(())
    }

    fn finalize_headers(&mut self) -> bool {
        if self.response_too_large {
            return false;
        }

        if !has_final_status(self.status) {
            return true;
        }

        let Some(current_url) = self.current_url.clone() else {
            return true;
        };

        self.headers_finalized = true;
        let effects = match apply_http_response_effects(
            &self.cookie_store,
            &current_url,
            &self.headers,
            self.response_cookie_context.as_ref(),
            self.client_hint_response_policy.as_ref(),
            self.clear_site_data_handler.as_ref(),
        ) {
            Ok(effects) => effects,
            Err(error) => {
                self.callback_error = Some(error.to_string());
                return false;
            }
        };
        self.cookie_set_reports = effects.cookie_set_reports;
        if effects.client_hint_action == ClientHintResponseAction::RestartNavigation {
            self.client_hint_restart_requested = true;
            return false;
        }
        // A 304 is checked against the merged cached response before delivery.
        if !(self.status == 304 && self.defer_not_modified_start)
            && let Some(origin) = &self.corp_origin
            && let Some(policy) = CrossOriginResourcePolicy::from_headers(&self.headers)
            && let Err(error) = policy.check(origin, &current_url)
        {
            self.callback_error = Some(error);
            return false;
        }
        let declared_body_length = crate::identity_encoded_content_length(&self.headers)
            .and_then(|length| usize::try_from(length).ok());
        self.declared_identity_body_length = declared_body_length.and_then(NonZeroUsize::new);
        // 204/304 have no wire body, independently of a representation length
        // carried by 304. A zero-length redirect can also complete normally.
        let body_complete_at_headers =
            declared_body_length == Some(0) || matches!(self.status, 204 | 304);
        if body_complete_at_headers {
            self.response_progress.commit();
        }
        let navigation = self
            .cache_plan
            .as_ref()
            .is_some_and(|plan| plan.request.is_top_level_navigation_request());
        self.maybe_create_cache_body_writer();
        let is_redirect_response =
            next_redirect_url_from_parts(&current_url, self.status, &self.headers, 0)
                .ok()
                .flatten()
                .is_some();
        self.maybe_emit_start(is_redirect_response, navigation);
        if self.started && (response_body_ends_at_headers(self.status) || is_redirect_response) {
            self.finish_streaming_body();
            // Keep a single-use upload alive after early redirect headers.
            // Its owner retires the unused response after transmission ends.
            if (!body_complete_at_headers && !self.streaming_upload) || self.status == 101 {
                self.header_terminated = true;
                return false;
            }
        }
        true
    }

    fn maybe_create_cache_body_writer(&mut self) {
        if self.cache_body_writer.is_some() {
            self.cache_plan.take();
            return;
        }
        let Some(cache_plan) = self.cache_plan.take() else {
            return;
        };
        match cache_plan.create_body_writer(self.status, &self.headers) {
            Ok(Some(writer)) => {
                self.cache_body_writer = Some(writer);
            }
            Ok(None) => {}
            Err(error) => {
                debug!("failed to create raw streaming cache body writer: {error}");
            }
        }
    }

    fn maybe_emit_start(&mut self, is_redirect_response: bool, navigation: bool) {
        if self.started || self.response_too_large {
            return;
        }
        let Some(current_url) = self.current_url.clone() else {
            return;
        };
        if self.redirect_handling.transport_follows_redirects() && is_redirect_response {
            return;
        }
        if self.defer_not_modified_start && self.status == 304 {
            return;
        }
        self.started = true;
        if let Some(start_tx) = self.start_tx.take() {
            let _ = start_tx.send(Ok(StreamingHtmlResponseStart {
                navigation_cache_body: self
                    .cache_body_writer
                    .as_ref()
                    .filter(|_| navigation && !is_redirect_response)
                    .map(HttpCacheBodyWriter::body_reference),
                body_backing: None,
                final_url: current_url,
                status: self.status,
                status_text: self.status_text.clone(),
                headers: self.headers.clone(),
                request_cookie_report: self.request_cookie_report.clone(),
                request_include_credentials: self.response_cookie_context.is_some(),
                cookie_set_reports: self.cookie_set_reports.clone(),
                redirected: !self.redirect_chain.is_empty(),
                redirect_chain: self.redirect_chain.clone(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                network_metadata: self.network_metadata.clone(),
                network_request_extra_info: self.network_request_extra_info.clone(),
            }));
        }
    }

    fn send_chunk(&mut self, chunk: &[u8]) {
        // Ignore bytes for interim/redirect responses until the final response
        // has been announced to the streaming consumer.
        if chunk.is_empty() || !self.started {
            return;
        }
        // Raw streaming uses the same high-cardinality path as decoded HTML
        // streaming, so keep this aligned with the HTML collector gate above.
        if moli_trace::cdp_nav_timing_enabled() {
            tracing::info!(
                target: "moli_cdp_nav_timing",
                url = %self.current_url.as_ref().map(Url::as_str).unwrap_or(""),
                chunk_bytes = chunk.len(),
                response_bytes_received = self.response_bytes_received,
                stage = "streaming_raw_chunk_send",
            );
        }
        if let Some(body_tx) = &self.body_tx {
            let send_failed = body_tx.try_send(chunk.to_vec()).is_err();
            if send_failed {
                self.cancel_handle.cancel();
                self.body_tx.take();
            }
        }
    }

    fn write_cache_body_bytes(&mut self, data: &[u8]) {
        if data.is_empty() || !self.started {
            return;
        }
        if let Some(cache_body_writer) = self.cache_body_writer.as_mut()
            && let Err(error) = cache_body_writer.write_all(data)
        {
            debug!("failed to append raw streaming response body to cache: {error}");
            self.cache_body_writer.take();
        }
    }

    pub(crate) fn prepare_body_chunk(&mut self) -> std::result::Result<bool, WriteError> {
        if self.cancel_handle.is_cancelled() {
            return Ok(false);
        }
        if self.started
            && let Some(sender) = &self.body_tx
        {
            if sender.is_closed() {
                self.cancel_handle.cancel();
                return Ok(false);
            }
            // Curl will replay the input after unpause. Reserve room before
            // consuming any encoded bytes or committing response progress.
            if sender.capacity() == 0 {
                self.write_paused = true;
                return Err(WriteError::Pause);
            }
        }
        Ok(true)
    }

    pub(crate) fn buffer_decoded_body_chunk(
        &mut self,
        decoded: &mut Vec<u8>,
        chunk: &[u8],
    ) -> Result<()> {
        if let Some(limit) = self.max_response_size
            && self
                .response_bytes_received
                .saturating_add(decoded.len())
                .saturating_add(chunk.len())
                > limit
        {
            self.response_too_large = true;
            return Err(anyhow::anyhow!(
                "decoded response body exceeds the configured limit"
            ));
        }
        decoded.try_reserve(chunk.len())?;
        decoded.extend_from_slice(chunk);
        Ok(())
    }

    pub(crate) fn resume_write_if_ready(&mut self) -> bool {
        if self.write_paused
            && self
                .body_tx
                .as_ref()
                .is_none_or(|sender| sender.capacity() != 0 || sender.is_closed())
        {
            self.write_paused = false;
            return true;
        }
        false
    }

    pub fn finish_streaming_body(&mut self) {
        self.body_tx.take();
    }

    pub fn take_response_channels(
        &mut self,
    ) -> (
        Option<oneshot::Sender<Result<StreamingHtmlResponseStart>>>,
        Option<mpsc::Sender<Vec<u8>>>,
    ) {
        (self.start_tx.take(), self.body_tx.take())
    }

    pub fn abort_started_body(&mut self) {
        self.body_tx.take();
    }

    pub fn fail(&mut self, error: Error) {
        if let Some(start_tx) = self.start_tx.take() {
            let _ = start_tx.send(Err(error));
        }
        self.body_tx.take();
    }
}

impl Handler for ResponseCollector {
    fn write(&mut self, data: &[u8]) -> std::result::Result<usize, WriteError> {
        if let Some(limit) = self.max_response_size
            && self.body.len() + data.len() > limit
        {
            self.response_too_large = true;
            return Ok(0);
        }

        self.body.extend_from_slice(data);
        Ok(data.len())
    }

    fn progress(&mut self, _: f64, _: f64, _: f64, _: f64) -> bool {
        !self
            .cancel_handle
            .as_ref()
            .is_some_and(FetchCancelHandle::is_cancelled)
    }

    fn header(&mut self, data: &[u8]) -> bool {
        let line = decode_http_header_bytes(data);
        let line = line.trim_end_matches(['\r', '\n']);

        if line.is_empty() {
            if self.stop_at_redirect
                && matches!(self.status, 301 | 302 | 303 | 307 | 308)
                && self.headers.iter().any(|(name, _)| name == "location")
            {
                // The caller owns the next hop. Its unused body must not
                // delay redirects, including libcurl's buffered auth path.
                self.header_terminated = true;
                return false;
            }
            return !self.response_too_large;
        }

        if let Some(parsed) = parse_http_response_status_line(data) {
            self.headers.clear();
            self.status = parsed.status;
            self.status_text = Some(parsed.status_text);
            self.body.clear();
            if let Some(progress) = &self.response_progress {
                if is_interim_response_status(parsed.status) {
                    progress.mark_interim_response_started();
                } else {
                    progress.mark_response_started();
                }
            }
            return true;
        }

        let Some((mut name, value)) = parse_http_response_header_line(data) else {
            return true;
        };
        name.make_ascii_lowercase();

        if name == "content-length"
            && self
                .max_response_size
                .zip(
                    std::str::from_utf8(&value)
                        .ok()
                        .and_then(|value| value.parse::<usize>().ok()),
                )
                .is_some_and(|(limit, content_length)| content_length > limit)
        {
            self.response_too_large = true;
            return false;
        }

        self.headers.push((name, value));
        true
    }
}

impl Handler for StreamingResponseCollector {
    fn write(&mut self, data: &[u8]) -> std::result::Result<usize, WriteError> {
        if self.cancel_handle.is_cancelled() {
            return Ok(0);
        }

        if let Some(limit) = self.max_response_size
            && self.response_bytes_received + data.len() > limit
        {
            self.response_too_large = true;
            return Ok(0);
        }

        self.response_bytes_received += data.len();
        if self.started
            && self
                .declared_identity_body_length
                .is_some_and(|length| length.get() == self.response_bytes_received)
        {
            self.response_progress.commit();
        }
        self.write_cache_body_bytes(data);
        self.stream_body_bytes(data);
        if self.cancel_handle.is_cancelled() {
            return Ok(0);
        }
        Ok(data.len())
    }

    fn header(&mut self, data: &[u8]) -> bool {
        let line = decode_http_header_bytes(data);
        let line = line.trim_end_matches(['\r', '\n']);

        if line.is_empty() {
            return self.finalize_headers();
        }

        if let Some(parsed) = parse_http_response_status_line(data) {
            self.headers.clear();
            self.headers_finalized = false;
            self.status = parsed.status;
            self.status_text = Some(parsed.status_text);
            self.network_metadata.negotiated_http_version = parsed.version;
            self.response_bytes_received = 0;
            self.declared_identity_body_length = None;
            self.response_too_large = false;
            self.cookie_set_reports.clear();
            if is_interim_response_status(self.status) {
                self.response_progress.mark_interim_response_started();
            } else {
                self.response_progress.mark_response_started();
            }
            return true;
        }

        let Some((mut name, value)) = parse_http_response_header_line(data) else {
            return true;
        };
        name.make_ascii_lowercase();

        if name == "content-length"
            && self
                .max_response_size
                .zip(
                    std::str::from_utf8(&value)
                        .ok()
                        .and_then(|value| value.parse::<usize>().ok()),
                )
                .is_some_and(|(limit, content_length)| content_length > limit)
        {
            self.response_too_large = true;
            return false;
        }

        self.headers.push((name, value));
        true
    }

    fn progress(&mut self, _: f64, _: f64, _: f64, _: f64) -> bool {
        !self.cancel_handle.is_cancelled()
    }
}

impl Handler for RawStreamingResponseCollector {
    fn write(&mut self, data: &[u8]) -> std::result::Result<usize, WriteError> {
        if self.cancel_handle.is_cancelled() {
            return Ok(0);
        }

        if let Some(limit) = self.max_response_size
            && self.response_bytes_received + data.len() > limit
        {
            self.response_too_large = true;
            return Ok(0);
        }

        if !data.is_empty() && !self.prepare_body_chunk()? {
            return Ok(0);
        }

        self.response_bytes_received += data.len();
        if self
            .declared_identity_body_length
            .is_some_and(|length| length.get() == self.response_bytes_received)
        {
            self.response_progress.commit();
        }
        self.write_cache_body_bytes(data);
        self.send_chunk(data);
        if self.cancel_handle.is_cancelled() {
            return Ok(0);
        }
        Ok(data.len())
    }

    fn header(&mut self, data: &[u8]) -> bool {
        let line = decode_http_header_bytes(data);
        let line = line.trim_end_matches(['\r', '\n']);

        if line.is_empty() {
            return self.finalize_headers();
        }

        if let Some(parsed) = parse_http_response_status_line(data) {
            self.headers.clear();
            self.headers_finalized = false;
            self.status = parsed.status;
            self.status_text = Some(parsed.status_text);
            self.network_metadata.negotiated_http_version = parsed.version;
            self.response_bytes_received = 0;
            self.response_too_large = false;
            self.cookie_set_reports.clear();
            if is_interim_response_status(self.status) {
                self.response_progress.mark_interim_response_started();
            } else {
                self.response_progress.mark_response_started();
            }
            return true;
        }

        let Some((mut name, value)) = parse_http_response_header_line(data) else {
            return true;
        };
        name.make_ascii_lowercase();

        if name == "content-length"
            && self
                .max_response_size
                .zip(
                    std::str::from_utf8(&value)
                        .ok()
                        .and_then(|value| value.parse::<usize>().ok()),
                )
                .is_some_and(|(limit, content_length)| content_length > limit)
        {
            self.response_too_large = true;
            return false;
        }

        self.headers.push((name, value));
        true
    }

    fn progress(&mut self, _: f64, _: f64, _: f64, _: f64) -> bool {
        !self.cancel_handle.is_cancelled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moli_cookie_jar::new_shared_browser_cookie_store;

    #[test]
    fn streaming_cache_plan_keeps_its_hop_while_sharing_immutable_inputs() {
        let url = Url::parse("https://example.test/final").unwrap();
        let request = Arc::new(Request::get("https://example.test/start").unwrap());
        let mut cfg = FetchConfig::default();
        assert!(
            StreamingCachePlan::for_request(&Arc::new(cfg.clone()), &request, &url, None).is_none()
        );
        // No writer or file is created by preparing the plan.
        let store = moli_http_cache::HttpCacheStore::new(
            std::env::temp_dir().join("moli-streaming-cache-plan"),
        );
        cfg.bind_http_cache_store(store);
        let cfg = Arc::new(cfg);
        let plan = StreamingCachePlan::for_request(&cfg, &request, &url, Some("test=1")).unwrap();
        assert_eq!(
            plan.generation,
            cfg.http_cache_store().unwrap().write_generation()
        );
        assert_eq!(plan.request_url, url);
        assert_eq!(plan.cookie_header.as_deref(), Some("test=1"));
        assert!(Arc::ptr_eq(&plan.config, &cfg));
        assert!(Arc::ptr_eq(&plan.request, &request));
    }

    #[test]
    fn buffered_status_message_tracks_final_response_and_resets_between_requests() {
        let mut collector = ResponseCollector::new(None);
        collector.begin_request(None, false);
        assert!(collector.header(b"HTTP/1.1 103 Early Hints\r\n"));
        assert!(collector.header(b"Link: </early.css>; rel=preload\r\n"));
        assert!(collector.header(b"\r\n"));
        assert!(collector.header(b"HTTP/1.1 200 \xa0caf\xe9\xff\r\n"));
        assert!(collector.header(b"\r\n"));
        assert_eq!(collector.status_text(), Some("\u{a0}caf\u{e9}\u{ff}"));
        assert!(collector.headers().is_empty());

        collector.begin_request(None, false);
        assert_eq!(collector.status_text(), None);
        assert!(collector.header(b"HTTP/1.1 200 \r\n"));
        assert_eq!(collector.status_text(), Some(""));
    }

    #[test]
    fn buffered_single_hop_stops_at_redirect_headers_but_preserves_auth_and_final_bodies() {
        let mut collector = ResponseCollector::new(None);
        collector.begin_request(None, true);
        assert!(collector.header(b"HTTP/1.1 401 Unauthorized\r\n"));
        assert!(collector.header(b"WWW-Authenticate: Digest realm=\"test\"\r\n"));
        assert!(collector.header(b"\r\n"));
        assert_eq!(collector.write(b"challenge").unwrap(), 9);
        assert!(!collector.header_terminated());
        assert!(collector.header(b"HTTP/1.1 302 Found\r\n"));
        assert!(collector.header(b"Location: /next\r\n"));
        assert!(!collector.header(b"\r\n"));
        assert!(collector.header_terminated());
        assert!(collector.body().is_empty());

        collector.begin_request(None, true);
        assert!(collector.header(b"HTTP/1.1 200 OK\r\n"));
        assert!(collector.header(b"\r\n"));
        assert_eq!(collector.write(b"final").unwrap(), 5);
        assert!(!collector.header_terminated());
        assert_eq!(collector.body(), b"final");

        collector.begin_request(None, false);
        assert!(collector.header(b"HTTP/1.1 302 Found\r\n"));
        assert!(collector.header(b"Location: /next\r\n"));
        assert!(collector.header(b"\r\n"));
        assert_eq!(collector.write(b"redirect body").unwrap(), 13);
        assert!(!collector.header_terminated());

        collector.begin_request(None, true);
        assert!(collector.header(b"HTTP/1.1 302 Found\r\n"));
        assert!(collector.header(b"\r\n"));
        assert_eq!(collector.write(b"no Location").unwrap(), 11);
        assert!(!collector.header_terminated());
    }

    fn raw_streaming_collector_with_headers(
        cancel_handle: FetchCancelHandle,
        headers: &[&str],
    ) -> (RawStreamingResponseCollector, mpsc::Receiver<Vec<u8>>) {
        let (start_tx, _start_rx) = oneshot::channel();
        let (body_tx, body_rx) = mpsc::channel(32);
        let response_progress = cancel_handle.begin_response_progress();
        let mut collector = RawStreamingResponseCollector::new(
            new_shared_browser_cookie_store(),
            start_tx,
            body_tx,
            cancel_handle,
        );
        collector.begin_request(
            None,
            Url::parse("https://example.test/events").unwrap(),
            NetworkCookieRequestContext::top_level_navigation("GET"),
            None,
            true,
            Vec::new(),
            response_progress,
        );
        assert!(collector.header(b"HTTP/1.1 200 OK\r\n"));
        for header in headers {
            assert!(collector.header(format!("{header}\r\n").as_bytes()));
        }
        assert!(collector.header(b"\r\n"));
        (collector, body_rx)
    }

    #[test]
    fn response_easy_with_cancel_observes_shutdown_token() {
        let cancel_handle = FetchCancelHandle::new();
        let mut easy = Easy2::new(ResponseCollector::new(Some(cancel_handle.clone())));

        assert!(easy.get_mut().progress(0.0, 0.0, 0.0, 0.0));

        cancel_handle.cancel();

        assert!(!easy.get_mut().progress(0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn html_zero_length_commits_only_for_an_accepted_response() {
        for (status, headers, committed) in [
            ("HTTP/1.1 200 OK", vec!["Content-Length: 0"], true),
            ("HTTP/1.1 200 OK", vec![], false),
            (
                "HTTP/1.1 302 Found",
                vec!["Location: /next", "Content-Length: 0"],
                false,
            ),
        ] {
            let cancel = FetchCancelHandle::new();
            let (start_tx, _start_rx) = oneshot::channel();
            let (body_tx, _body_rx) = mpsc::unbounded_channel();
            let mut collector = StreamingResponseCollector::new(
                new_shared_browser_cookie_store(),
                start_tx,
                body_tx,
                cancel.clone(),
            );
            collector.begin_request(
                None,
                Url::parse("https://example.test/body").unwrap(),
                NetworkCookieRequestContext::top_level_navigation("GET"),
                None,
                true,
                Vec::new(),
                None,
            );
            assert!(collector.header(format!("{status}\r\n").as_bytes()));
            for header in headers {
                assert!(collector.header(format!("{header}\r\n").as_bytes()));
            }
            assert!(collector.header(b"\r\n"));
            assert_eq!(cancel.response_completion_is_committed(), committed);
            assert_eq!(
                cancel.response_timing().response_end_at().is_some(),
                committed
            );
            assert_eq!(cancel.cancel_if_response_pending(), !committed);
        }
    }

    #[test]
    fn raw_streaming_exact_identity_content_length_commits_response_completion() {
        let cancel_handle = FetchCancelHandle::new();
        let (mut collector, _body_rx) =
            raw_streaming_collector_with_headers(cancel_handle.clone(), &["Content-Length: 4"]);

        assert_eq!(collector.write(b"abc").unwrap(), 3);
        assert!(!cancel_handle.response_completion_is_committed());
        assert_eq!(collector.write(b"d").unwrap(), 1);
        assert!(cancel_handle.response_completion_is_committed());
    }

    #[test]
    fn raw_streaming_late_callback_cannot_commit_a_reused_handle() {
        let cancel_handle = FetchCancelHandle::new();
        let (mut old, _old_body) =
            raw_streaming_collector_with_headers(cancel_handle.clone(), &["Content-Length: 4"]);
        let (mut current, _current_body) =
            raw_streaming_collector_with_headers(cancel_handle.clone(), &["Content-Length: 4"]);

        assert_eq!(old.write(b"late").unwrap(), 4);
        assert!(!cancel_handle.response_completion_is_committed());
        assert_eq!(current.write(b"body").unwrap(), 4);
        assert!(cancel_handle.response_completion_is_committed());
    }

    #[test]
    fn raw_streaming_framed_or_encoded_body_waits_for_transport_terminal() {
        for headers in [
            ["Content-Length: 4", "Transfer-Encoding: chunked"],
            ["Content-Length: 4", "Content-Encoding: gzip"],
        ] {
            let cancel_handle = FetchCancelHandle::new();
            let (mut collector, _body_rx) =
                raw_streaming_collector_with_headers(cancel_handle.clone(), &headers);

            assert_eq!(collector.write(b"body").unwrap(), 4);
            assert!(!cancel_handle.response_completion_is_committed());
        }
    }
    #[test]
    fn raw_streaming_timing_starts_at_final_status_before_headers_finish() {
        let handle = FetchCancelHandle::new();
        let (mut collector, _body) = raw_streaming_collector_with_headers(handle.clone(), &[]);
        collector.begin_request(
            None,
            Url::parse("https://example.test/empty").unwrap(),
            NetworkCookieRequestContext::top_level_navigation("GET"),
            None,
            true,
            Vec::new(),
            handle.begin_response_progress(),
        );
        assert!(handle.response_timing().response_started_at().is_none());
        assert!(collector.header(b"\n"));
        assert!(!collector.started());
        assert!(collector.header(b"HTTP/1.1 103 Early Hints\r\n"));
        assert!(collector.header(b"\r\n"));
        assert!(handle.response_timing().response_started_at().is_none());
        let first = handle
            .response_timing()
            .first_interim_response_started_at()
            .unwrap();
        assert!(collector.header(b"HTTP/1.1 200 OK\r\n"));
        let started = handle.response_timing().response_started_at().unwrap();
        assert!(handle.response_timing().response_end_at().is_none());
        assert!(collector.header(b"Content-Length: 0\r\n"));
        assert!(collector.header(b"\r\n"));
        let complete = handle.response_timing();
        assert_eq!(complete.first_interim_response_started_at(), Some(first));
        assert_eq!(complete.response_started_at(), Some(started));
        assert!(started >= first);
        assert!(complete.response_end_at().unwrap() >= started);
    }
}
