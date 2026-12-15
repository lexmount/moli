use std::{
    collections::BTreeSet,
    ffi::c_long,
    fmt,
    io::{Cursor, Read, Seek, SeekFrom},
    marker::PhantomData,
    num::{NonZeroU32, NonZeroUsize},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use crossbeam_channel::{Receiver, Sender};
use curl::easy::{Easy2, Handler, InfoType, ReadError, SeekResult, WriteError};
use moli_cookie_jar::{
    NetworkCookieRequestContext, SharedBrowserCookieStore, StoredCookieQueryReport,
    advance_cookie_request_context,
};
use moli_curl::{
    CurlHttpSender, CurlMultiCompletion, CurlMultiJob, CurlMultiRuntime, CurlMultiRuntimeConfig,
    CurlOriginKey, CurlTransferId,
};
use moli_url_policy::ensure_http_network_transport_url;
use parking_lot::{Mutex, RwLock};
use tokio::sync::{mpsc, oneshot};
use url::Url;

use crate::{
    FetchCancelHandle, FetchConfig, NegotiatedHttpVersion, NetworkFetchFailureContext,
    NetworkFetchFailureRequestContext, NetworkRequestExtraInfo, NetworkResponseExtraInfo,
    RawResponse, RedirectInfo, Request, Response, ResponseHead, StreamingHtmlResponse,
    StreamingRawResponse,
    blocking::{
        CachedStreamingResponseLookup, RawStreamingResponseCollector, RequestHttpVersion,
        RequestTransferMetrics, ResponseCollector, StreamingCachePlan, StreamingHtmlResponseStart,
        StreamingResponseCollector, cached_streaming_response_body_exceeds_response_limit,
        cached_streaming_response_needs_validation, configure_http_easy,
        cookie_access_report_for_request, cookie_header_from_report, finalized_request_headers,
        finish_streaming_cached_response, load_cached_streaming_response_lookup,
        log_request_completion, merge_cached_not_modified_streaming_response_lookup,
        next_followed_redirect_url_from_parts, outgoing_request_headers_for_url,
        remove_cached_response, request_cache_policy_for_url, request_sends_body,
        response_headers_forbid_cache_storage, transfer_metrics_from_easy,
        validation_headers_for_cached_streaming_response_lookup,
    },
    cancellation::ResponseProgress,
    clear_site_data::ClearSiteDataHandler,
    client_hints::{
        ClientHintResponseAction, ClientHintResponsePolicy, SharedClientHintPreferences,
        SharedNavigationClientHintRestarts, prepare_client_hint_request,
    },
    dns::resolve_http_connection,
    network_fetch_result::NetworkObservationRecorder,
    proxy_connect::{ProxyConnectResponse, ProxyConnectResponseRecorder},
    response_effects::apply_http_response_effects,
};

mod network_observation;
use network_observation::NetworkObservationHandle;

const DEFAULT_RUNTIME_TRANSFERS: usize = 256;
const MAX_EVENTS_PER_BATCH: usize = 64;
const RUNTIME_POLL_INTERVAL: Duration = Duration::from_millis(50);
// curl-sys does not currently expose CURLINFO_HTTP_VERSION. This value is
// CURLINFO_LONG + 46 in curl's public curl.h ABI.
const CURLINFO_HTTP_VERSION: curl_sys::CURLINFO = curl_sys::CURLINFO_LONG + 46;
static NEXT_FETCH_RUNTIME_ID: AtomicU64 = AtomicU64::new(0);

fn curl_runtime_deadline(
    request: &Request,
    config: &FetchConfig,
    started_at: Instant,
) -> Option<Instant> {
    let timeout = request.effective_request_timeout(config);
    if timeout.is_zero() {
        None
    } else {
        started_at.checked_add(timeout)
    }
}

/// Cloneable request-side access to the fetch semantic owner.
///
/// This handle deliberately does not own the semantic thread's `JoinHandle`.
/// It is therefore safe for completion callbacks running on that thread to
/// capture and release the last request-side handle.
#[derive(Clone, Debug)]
pub(crate) struct FetchRuntimeHandle {
    inner: Arc<FetchRuntimeInner>,
}

#[derive(Debug)]
struct FetchRuntimeInner {
    curl_waker: curl::multi::MultiWaker,
    websocket_connector: crate::CurlWebSocketConnector,
    webtransport_connector: crate::WebTransportConnector,
    // A read guard covers the send. Taking the only sender stops admission and
    // wakes an idle owner, even while other request handles are still alive.
    request_tx: RwLock<Option<Sender<RuntimeCommand>>>,
    clear_site_data_handler: ClearSiteDataHandler,
    #[cfg(test)]
    owner_started: std::sync::atomic::AtomicBool,
}

/// Unique structured-concurrency owner of one fetch semantic thread.
///
/// Request-side code receives only [`FetchRuntimeHandle`]. The owner remains
/// at the browser/network-runtime lifetime boundary and is the only value that
/// can join the semantic thread.
#[derive(Debug)]
pub(crate) struct FetchRuntimeOwner {
    handle: FetchRuntimeHandle,
    owner_thread: Option<thread::JoinHandle<()>>,
    identity: FetchRuntimeIdentity,
    join_report: Option<FetchRuntimeJoinReport>,
    _thread_affine: PhantomData<Rc<()>>,
}

/// Stable identity of the semantic runtime whose owner was joined.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FetchRuntimeIdentity {
    runtime_id: u64,
    thread_name: String,
    thread_id: String,
}

impl FetchRuntimeIdentity {
    pub fn runtime_id(&self) -> u64 {
        self.runtime_id
    }

    pub fn thread_name(&self) -> &str {
        &self.thread_name
    }

    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FetchRuntimeJoinStatus {
    Clean,
}

/// Identity and status of a successfully joined fetch semantic runtime.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FetchRuntimeJoinReport {
    identity: FetchRuntimeIdentity,
    status: FetchRuntimeJoinStatus,
}

impl FetchRuntimeJoinReport {
    pub fn identity(&self) -> &FetchRuntimeIdentity {
        &self.identity
    }

    pub fn status(&self) -> &FetchRuntimeJoinStatus {
        &self.status
    }

    pub fn is_clean(&self) -> bool {
        matches!(self.status, FetchRuntimeJoinStatus::Clean)
    }
}

enum RuntimeCommand {
    Request(RuntimeJob),
    StreamingHtmlRequest(StreamingRuntimeJob),
    StreamingRawRequest(StreamingRawRuntimeJob),
}

type RuntimeTextResponseTx = oneshot::Sender<Result<Response>>;
pub(crate) type RuntimeTextResponseCallback = Box<dyn FnOnce(Result<Response>) + Send + 'static>;
type RuntimeRawResponseTx = oneshot::Sender<Result<RawResponse>>;
type RuntimeStreamingCompletionTx = oneshot::Sender<Result<()>>;
type RuntimeCurlCompletion = CurlMultiCompletion<FetchTransferHandler, ActiveTransferContext>;

enum RuntimeResponseTx {
    Text(RuntimeTextResponseTx),
    TextCallback(RuntimeTextResponseCallback),
    Raw(RuntimeRawResponseTx),
}

impl fmt::Debug for RuntimeResponseTx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(_) => f.write_str("RuntimeResponseTx::Text"),
            Self::TextCallback(_) => f.write_str("RuntimeResponseTx::TextCallback"),
            Self::Raw(_) => f.write_str("RuntimeResponseTx::Raw"),
        }
    }
}

impl RuntimeResponseTx {
    fn send(self, response: Result<CompletedBufferedResponse>) {
        match self {
            Self::Text(tx) => {
                let _ = tx.send(response.map(CompletedBufferedResponse::into_text_response));
            }
            Self::TextCallback(callback) => {
                callback(response.map(CompletedBufferedResponse::into_text_response));
            }
            Self::Raw(tx) => {
                let _ = tx
                    .send(response.map(CompletedBufferedResponse::into_materialized_raw_response));
            }
        }
    }
}

pub(crate) struct PendingStreamingHtmlResponse {
    started_rx: oneshot::Receiver<Result<StreamingHtmlResponseStart>>,
    body_rx: mpsc::UnboundedReceiver<String>,
    cancel_handle: FetchCancelHandle,
    completion_rx: oneshot::Receiver<Result<()>>,
}

impl PendingStreamingHtmlResponse {
    pub(crate) async fn into_response(self) -> Result<StreamingHtmlResponse> {
        let started = self
            .started_rx
            .await
            .map_err(|_| anyhow!("streaming html start channel closed"))??;
        let network_request_extra_info = started.network_request_extra_info.clone();
        Ok(StreamingHtmlResponse::new_with_head(
            started.into_head(),
            self.body_rx,
            self.cancel_handle,
            self.completion_rx,
        )
        .with_network_request_extra_info(network_request_extra_info))
    }
}

pub struct PendingStreamingRawResponse {
    started_rx: oneshot::Receiver<Result<StreamingHtmlResponseStart>>,
    body_rx: mpsc::Receiver<Vec<u8>>,
    body_waker: curl::multi::MultiWaker,
    cancel_handle: FetchCancelHandle,
    completion_rx: oneshot::Receiver<Result<()>>,
}

impl PendingStreamingRawResponse {
    pub async fn into_response(self) -> Result<StreamingRawResponse> {
        let mut started = self
            .started_rx
            .await
            .map_err(|_| anyhow!("streaming raw start channel closed"))??;
        let body_backing = started.body_backing.take();
        let navigation_cache_body = started.navigation_cache_body.take();
        let network_request_extra_info = started.network_request_extra_info.take();
        let mut response = StreamingRawResponse::new_with_head(
            started.into_head(),
            self.body_rx,
            self.cancel_handle,
            self.completion_rx,
        )
        .with_body_backing(body_backing)
        .with_body_waker(self.body_waker)
        .with_network_request_extra_info(network_request_extra_info);
        response.navigation_cache_body = navigation_cache_body;
        Ok(response)
    }
}

impl FetchRuntimeOwner {
    #[cfg(test)]
    pub(crate) fn new(config: &FetchConfig, cookie_store: SharedBrowserCookieStore) -> Self {
        Self::try_new_with_network_state(
            config,
            cookie_store,
            Arc::new(Mutex::new(
                crate::client_hints::ClientHintPreferences::default(),
            )),
            Arc::default(),
            Arc::default(),
        )
        .expect("initialize test fetch runtime")
    }

    pub(crate) fn try_new_with_network_state(
        config: &FetchConfig,
        cookie_store: SharedBrowserCookieStore,
        client_hint_preferences: SharedClientHintPreferences,
        dictionaries: crate::compression_dictionary::SharedDictionaryStore,
        http_authentication: crate::http_authentication::SharedHttpAuthenticationCache,
    ) -> Result<Self> {
        let runtime_id = NEXT_FETCH_RUNTIME_ID
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let (owner, handle) = Self::prepare_runtime(
            config,
            cookie_store,
            client_hint_preferences,
            dictionaries,
            http_authentication,
        )?;
        let owner_thread = thread::Builder::new()
            .name("lm-fetch-semantics".to_owned())
            .spawn(move || owner.run())
            .context("failed to spawn fetch runtime semantic owner thread")?;
        let thread = owner_thread.thread();
        let identity = FetchRuntimeIdentity {
            runtime_id,
            thread_name: thread.name().unwrap_or("unnamed-fetch-runtime").to_owned(),
            thread_id: format!("{:?}", thread.id()),
        };

        Ok(Self {
            handle,
            owner_thread: Some(owner_thread),
            identity,
            join_report: None,
            _thread_affine: PhantomData,
        })
    }

    fn prepare_runtime(
        config: &FetchConfig,
        cookie_store: SharedBrowserCookieStore,
        client_hint_preferences: SharedClientHintPreferences,
        dictionaries: crate::compression_dictionary::SharedDictionaryStore,
        http_authentication: crate::http_authentication::SharedHttpAuthenticationCache,
    ) -> Result<(RuntimeOwner, FetchRuntimeHandle)> {
        let (request_tx, request_rx) = crossbeam_channel::unbounded();
        let clear_site_data_handler = ClearSiteDataHandler::new(config);
        let (curl_runtime, curl_completion_rx) = CurlMultiRuntime::new_with_http_handler_poll(
            curl_runtime_config(config),
            Some(|handler: &mut FetchTransferHandler| {
                handler
                    .raw_streaming_mut()
                    .is_some_and(RawStreamingResponseCollector::resume_write_if_ready)
            }),
            FetchTransferHandler::poll_upload_progress,
        )
        .context("failed to start fetch curl multi runtime")?;
        let websocket_connector = curl_runtime
            .websocket_connector()
            .with_network_address_policy(config.network_address_policy())
            .with_dns_over_https(config.dns_over_https().cloned())
            .with_host_resolve_config(config.host_resolve_config().clone());
        let connect_timeout_ms = config
            .http_connect_timeout_ms()
            .unwrap_or(config.request_timeout_ms());
        let webtransport_owner = moli_webtransport::Owner::new(moli_webtransport::Config {
            tls: config.tls_config().clone(),
            address_policy: config.network_address_policy(),
            host_resolve: config.http_host_resolve().to_vec(),
            proxy: config.http_proxy().map(str::to_owned),
            no_proxy: config.http_no_proxy().map(str::to_owned),
            connect_timeout: (connect_timeout_ms != 0)
                .then_some(Duration::from_millis(connect_timeout_ms)),
            ..Default::default()
        });
        let webtransport_connector = webtransport_owner.connector();
        let handle = FetchRuntimeHandle {
            inner: Arc::new(FetchRuntimeInner {
                websocket_connector,
                webtransport_connector,
                clear_site_data_handler: clear_site_data_handler.clone(),
                curl_waker: curl_runtime.waker(),
                request_tx: RwLock::new(Some(request_tx)),
                #[cfg(test)]
                owner_started: Default::default(),
            }),
        };
        let owner = RuntimeOwner {
            _webtransport_owner: webtransport_owner,
            config: Arc::new(config.clone()),
            cookie_store,
            clear_site_data_handler,
            client_hint_preferences,
            dictionaries,
            http_authentication,
            request_rx,
            curl_http: curl_runtime.http_sender(),
            curl_runtime,
            curl_completion_rx,
            handle: handle.clone(),
        };
        Ok((owner, handle))
    }

    pub(crate) fn handle(&self) -> FetchRuntimeHandle {
        self.handle.clone()
    }

    #[cfg(test)]
    pub(crate) fn shutdown(mut self) -> FetchRuntimeJoinReport {
        self.request_shutdown();
        self.join()
    }

    pub(crate) fn request_shutdown(&self) {
        self.handle.request_shutdown();
    }

    pub(crate) fn join(&mut self) -> FetchRuntimeJoinReport {
        if let Some(owner_thread) = self.take_owner_thread_for_shutdown() {
            owner_thread
                .join()
                .expect("fetch runtime semantic owner should join cleanly");
            self.join_report = Some(FetchRuntimeJoinReport {
                identity: self.identity.clone(),
                status: FetchRuntimeJoinStatus::Clean,
            });
        }
        self.join_report
            .clone()
            .expect("a successful fetch runtime join must retain its report")
    }

    fn take_owner_thread_for_shutdown(&mut self) -> Option<thread::JoinHandle<()>> {
        self.request_shutdown();
        self.owner_thread.take()
    }
}

impl std::ops::Deref for FetchRuntimeOwner {
    type Target = FetchRuntimeHandle;

    fn deref(&self) -> &Self::Target {
        &self.handle
    }
}

impl Drop for FetchRuntimeOwner {
    fn drop(&mut self) {
        if let Some(owner_thread) = self.take_owner_thread_for_shutdown() {
            let _ = owner_thread.join();
        }
    }
}

impl FetchRuntimeHandle {
    pub(crate) fn bind_clear_site_memory_cache(
        &self,
        handler: impl Fn(&moli_storage_key::MoliStorageKey) + Send + Sync + 'static,
    ) {
        self.inner
            .clear_site_data_handler
            .bind_memory_cache(handler);
    }

    pub(crate) fn bind_clear_site_storage(
        &self,
        handler: impl Fn(&moli_storage_key::MoliStorageKey) + Send + Sync + 'static,
    ) {
        self.inner.clear_site_data_handler.bind_storage(handler);
    }

    pub(crate) fn websocket_connector(&self) -> crate::CurlWebSocketConnector {
        self.inner.websocket_connector.clone()
    }

    pub(crate) fn webtransport_connector(&self) -> crate::WebTransportConnector {
        self.inner.webtransport_connector.clone()
    }

    #[cfg(test)]
    pub(crate) fn submit(&self, request: Request) -> Result<oneshot::Receiver<Result<Response>>> {
        self.submit_with_cancel(request, FetchCancelHandle::new())
    }

    pub(crate) fn submit_auth_raw(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<oneshot::Receiver<Result<RawResponse>>> {
        debug_assert!(
            request.auth_requires_buffered_transport(),
            "buffered raw fetch is reserved for auth credential replay"
        );
        let (response_tx, response_rx) = oneshot::channel();
        self.enqueue(RuntimeCommand::Request(RuntimeJob::new(
            request,
            RuntimeResponseTx::Raw(response_tx),
            cancel_handle,
        )))?;
        Ok(response_rx)
    }

    pub(crate) fn submit_with_cancel(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<oneshot::Receiver<Result<Response>>> {
        let (response_tx, response_rx) = oneshot::channel();
        self.enqueue(RuntimeCommand::Request(RuntimeJob::new(
            request,
            RuntimeResponseTx::Text(response_tx),
            cancel_handle,
        )))?;
        Ok(response_rx)
    }

    pub(crate) fn submit_with_cancel_callback(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
        callback: RuntimeTextResponseCallback,
    ) -> std::result::Result<(), (RuntimeTextResponseCallback, anyhow::Error)> {
        self.try_enqueue(RuntimeCommand::Request(RuntimeJob::new(
            request,
            RuntimeResponseTx::TextCallback(callback),
            cancel_handle,
        )))
        .map_err(|(command, error)| {
            let RuntimeCommand::Request(RuntimeJob {
                response_tx: RuntimeResponseTx::TextCallback(callback),
                ..
            }) = *command
            else {
                unreachable!("only a callback request was submitted");
            };
            (callback, error)
        })
    }

    #[cfg(test)]
    pub(crate) fn submit_html_stream(
        &self,
        request: Request,
    ) -> Result<PendingStreamingHtmlResponse> {
        self.submit_html_stream_with_cancel(request, FetchCancelHandle::new())
    }

    pub(crate) fn submit_html_stream_with_cancel(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<PendingStreamingHtmlResponse> {
        let (started_tx, started_rx) = oneshot::channel();
        let (body_tx, body_rx) = mpsc::unbounded_channel();
        let (completion_tx, completion_rx) = oneshot::channel();
        let job = StreamingRuntimeJob::new(
            request,
            started_tx,
            body_tx,
            completion_tx,
            cancel_handle.clone(),
        );
        self.enqueue(RuntimeCommand::StreamingHtmlRequest(job))?;
        Ok(PendingStreamingHtmlResponse {
            started_rx,
            body_rx,
            cancel_handle,
            completion_rx,
        })
    }

    pub(crate) fn submit_raw_stream(
        &self,
        request: Request,
        cancel_handle: FetchCancelHandle,
    ) -> Result<PendingStreamingRawResponse> {
        let (started_tx, started_rx) = oneshot::channel();
        let (body_tx, body_rx) = mpsc::channel(32);
        let (completion_tx, completion_rx) = oneshot::channel();
        let job = StreamingRawRuntimeJob::new(
            request,
            started_tx,
            body_tx,
            completion_tx,
            cancel_handle.clone(),
        );
        self.enqueue(RuntimeCommand::StreamingRawRequest(job))?;
        Ok(PendingStreamingRawResponse {
            started_rx,
            body_rx,
            body_waker: self.inner.curl_waker.clone(),
            cancel_handle,
            completion_rx,
        })
    }

    fn enqueue(&self, command: RuntimeCommand) -> Result<()> {
        self.try_enqueue(command).map_err(|(_, error)| error)
    }

    fn try_enqueue(
        &self,
        command: RuntimeCommand,
    ) -> std::result::Result<(), (Box<RuntimeCommand>, anyhow::Error)> {
        let url = match &command {
            RuntimeCommand::Request(job) => &job.current_url,
            RuntimeCommand::StreamingHtmlRequest(job) => &job.current_url,
            RuntimeCommand::StreamingRawRequest(job) => &job.current_url,
        };
        if let Err(error) = ensure_http_network_transport_url(url) {
            return Err((Box::new(command), error.into()));
        }
        let sender = self.inner.request_tx.read();
        let Some(sender) = sender.as_ref() else {
            return Err((Box::new(command), anyhow!("fetch runtime is shutting down")));
        };
        sender
            .send(command)
            .map_err(|error| (Box::new(error.0), anyhow!("fetch runtime is shutting down")))
    }

    #[cfg(test)]
    pub(crate) fn owner_count_for_testing(&self) -> usize {
        usize::from(self.inner.owner_started.load(Ordering::SeqCst))
    }

    pub(crate) fn request_shutdown(&self) {
        self.inner.webtransport_connector.request_shutdown();
        self.inner.request_tx.write().take();
    }

    fn is_closed(&self) -> bool {
        self.inner.request_tx.read().is_none()
    }
}

struct RuntimeOwner {
    // Dropping the semantic owner, including unwinding, retires QUIC work even
    // when cloneable request capabilities remain resident in renderer contexts.
    _webtransport_owner: moli_webtransport::Owner,
    config: Arc<FetchConfig>,
    cookie_store: SharedBrowserCookieStore,
    clear_site_data_handler: ClearSiteDataHandler,
    client_hint_preferences: SharedClientHintPreferences,
    dictionaries: crate::compression_dictionary::SharedDictionaryStore,
    http_authentication: crate::http_authentication::SharedHttpAuthenticationCache,
    request_rx: Receiver<RuntimeCommand>,
    curl_runtime: CurlMultiRuntime<FetchTransferHandler, ActiveTransferContext>,
    curl_http: CurlHttpSender<FetchTransferHandler, ActiveTransferContext>,
    curl_completion_rx: Receiver<RuntimeCurlCompletion>,
    handle: FetchRuntimeHandle,
}

// A full batch on either input must still give the other input a turn.
// Return false on disconnect so a permanently ready channel cannot spin.
fn dispatch_batch<T>(receiver: &Receiver<T>, mut dispatch: impl FnMut(T)) -> bool {
    for _ in 0..MAX_EVENTS_PER_BATCH {
        match receiver.try_recv() {
            Ok(event) => dispatch(event),
            Err(crossbeam_channel::TryRecvError::Empty) => break,
            Err(crossbeam_channel::TryRecvError::Disconnected) => return false,
        }
    }
    true
}

impl RuntimeOwner {
    fn bind_upload_read_wake(&self, body: Option<crate::UploadBody>, id: CurlTransferId) {
        if let Some(body) = body {
            let sender = self.curl_http.clone();
            body.bind_read_wake(move || {
                sender.resume_read(id);
            });
        }
    }

    fn prepare_request(
        &self,
        restarts: &SharedNavigationClientHintRestarts,
        request: &Request,
        url: &Url,
    ) -> crate::client_hints::PreparedClientHintRequest {
        let mut prepared = prepare_client_hint_request(
            &self.client_hint_preferences,
            restarts,
            &self.config,
            request,
            url,
        );
        prepared.request = crate::http_authentication::HttpAuthenticationCache::prepare_owned(
            &self.http_authentication,
            &self.config,
            prepared.request,
            url,
        );
        prepared.request = crate::compression_dictionary::DictionaryStore::prepare_owned(
            &self.dictionaries,
            &self.config,
            prepared.request,
            url,
        );
        prepared
    }
    fn run(self) {
        #[cfg(test)]
        self.handle
            .inner
            .owner_started
            .store(true, Ordering::SeqCst);

        let mut inputs = crossbeam_channel::Select::new();
        inputs.recv(&self.request_rx);
        inputs.recv(&self.curl_completion_rx);
        while !self.handle.is_closed() {
            // Wait without consuming an extra event outside the batch budgets.
            inputs.ready();
            if !dispatch_batch(&self.request_rx, |command| self.handle_command(command))
                || !dispatch_batch(&self.curl_completion_rx, |done| {
                    self.finish_active_transfer(done)
                })
            {
                break;
            }
        }

        // Closing admission waits for racing sends. Shutting down curl joins
        // its only completion producer. Both queues are now finite.
        self.handle.request_shutdown();
        self.curl_runtime.shutdown();
        for command in self.request_rx.try_iter() {
            self.handle_command(command);
        }
        for completion in self.curl_completion_rx.try_iter() {
            self.finish_active_transfer(completion);
        }
    }

    fn handle_command(&self, command: RuntimeCommand) {
        if self.handle.is_closed() {
            let error = anyhow!("fetch runtime is shutting down");
            match command {
                RuntimeCommand::Request(job) => send_response(job.response_tx, Err(error)),
                RuntimeCommand::StreamingHtmlRequest(job) => fail_streaming_job(job, error),
                RuntimeCommand::StreamingRawRequest(job) => fail_raw_streaming_job(job, error),
            }
            return;
        }
        match command {
            RuntimeCommand::Request(job) => {
                self.config.bind_additional_cookie_scope(&job.request);
                self.handle_buffered_outcome(self.start_job_attempt(job))
            }
            RuntimeCommand::StreamingHtmlRequest(job) => {
                self.config.bind_additional_cookie_scope(&job.request);
                self.start_streaming_job_or_reply(job)
            }
            RuntimeCommand::StreamingRawRequest(job) => {
                self.config.bind_additional_cookie_scope(&job.request);
                self.start_raw_streaming_job_or_reply(job)
            }
        }
    }

    fn handle_buffered_outcome(&self, mut outcome: BufferedJobResult) {
        loop {
            match outcome {
                Ok(JobOutcome::Submitted) => return,
                Ok(JobOutcome::Complete(response_tx, response)) => {
                    return send_response(response_tx, Ok(*response));
                }
                Ok(JobOutcome::Retry(job)) => outcome = self.start_job_attempt(*job),
                Err((response_tx, error)) => return send_response(response_tx, Err(error)),
            }
        }
    }

    fn start_job_attempt(&self, mut job: RuntimeJob) -> BufferedJobResult {
        job.request.prepare_accept_header(&self.config);
        job.response_progress = job.cancel_handle.begin_response_progress();
        job.response_progress
            .mark_fetch_started(job.hop.first_started_at, job.hop.started_at(&job.request));
        if job.cancel_handle.is_cancelled() {
            return Err((
                job.response_tx,
                anyhow::Error::new(crate::FetchCancelled)
                    .context("fetch runtime request cancelled"),
            ));
        }
        if let Err(error) = job.request.admit_request_url_with_web_security(
            &job.current_url,
            self.config.web_security_disabled(),
        ) {
            return Err((job.response_tx, error));
        }

        let request_cookie_report = if job.request.allows_credentials_for_url(&job.current_url) {
            match cookie_access_report_for_request(
                &self.cookie_store,
                &job.current_url,
                job.current_cookie_context.clone(),
            ) {
                Ok(report) => report,
                Err(error) => return Err((job.response_tx, error)),
            }
        } else {
            None
        };
        let cookie_header = cookie_header_from_report(request_cookie_report.as_ref());
        let prepared_request = self.prepare_request(
            &job.client_hint_navigation_restarts,
            &job.request,
            &job.current_url,
        );
        match load_cached_streaming_response_lookup(
            &self.config,
            &prepared_request.request,
            &job.current_url,
            cookie_header.as_deref(),
        ) {
            Ok(Some(cached)) if !cached_streaming_response_needs_validation(&cached) => {
                if prepared_request
                    .response_policy
                    .observe_response(&job.current_url, &cached.headers)
                    == ClientHintResponseAction::RestartNavigation
                {
                    return Ok(JobOutcome::Retry(Box::new(job)));
                }
                job.response_progress.mark_response_started();
                attach_cached_redirect_request(
                    &mut job.request.redirect_chain,
                    &self.config,
                    &prepared_request.request,
                    &job.current_url,
                    cookie_header.as_deref(),
                );
                let mut response = match materialize_cached_response(cached, request_cookie_report)
                {
                    Ok(response) => response,
                    Err(error) => return Err((job.response_tx, error)),
                };
                response.request_include_credentials =
                    job.request.allows_credentials_for_url(&response.final_url);
                return self.finish_buffered_response(job, response, None);
            }
            Ok(Some(_)) | Ok(None) => {}
            Err(error) => return Err((job.response_tx, error)),
        }
        if job.request.effective_cache_mode() == crate::RequestCacheMode::OnlyIfCached {
            return Err((job.response_tx, anyhow::Error::new(crate::FetchCacheMiss)));
        }
        if request_cache_policy_for_url(&self.config, &job.request, &job.current_url).only_if_cached
        {
            let head = cache_only_miss_start(&job.request, &job.current_url).into_head();
            job.response_progress.commit();
            return Ok(JobOutcome::Complete(
                job.response_tx,
                Box::new(CompletedBufferedResponse::Raw(
                    RawResponse::from_head_and_body(head, Vec::new()),
                )),
            ));
        }
        let mut easy = Easy2::new(FetchTransferHandler::new_buffered(ResponseCollector::new(
            Some(job.cancel_handle.clone()),
        )));
        easy.get_mut()
            .buffered_mut()
            .expect("buffered request should use buffered collector")
            .begin_request(
                self.config.http_max_response_size(),
                job.request.redirect_handling() == crate::RequestRedirectHandling::FollowByCaller
                    && matches!(&job.response_tx, RuntimeResponseTx::Raw(_)),
            );
        let connection = match resolve_http_connection(&self.config, &job.current_url) {
            Ok(route) => route,
            Err(error) => return Err((job.response_tx, error)),
        };
        let outgoing_headers = match configure_http_easy(
            &mut easy,
            &self.config,
            &connection,
            &prepared_request.request,
            &job.current_url,
            cookie_header.as_deref(),
            job.http_version,
            // Buffered auth/compatibility transfers can reuse cache entries,
            // but validation and cache writes stay on the streaming paths.
            None,
        )
        .with_context(|| anyhow!("failed to configure curl request for {}", job.current_url))
        {
            Ok(headers) => headers,
            Err(error) => return Err((job.response_tx, error)),
        };
        if let Err(error) = easy.get_mut().prepare_upload(&prepared_request.request) {
            return Err((job.response_tx, error));
        }
        let request_extra_info = prepare_network_request_info(
            &self.config,
            &mut job.request.redirect_chain,
            &prepared_request.request,
            outgoing_headers,
            request_cookie_report.as_ref(),
        );
        if let Err(error) = configure_network_observation(
            &mut easy,
            &job.request,
            &job.current_url,
            request_cookie_report.as_ref(),
            connection.route.is_proxy() && job.current_url.scheme() == "https",
        ) {
            return Err((job.response_tx, error));
        }

        let label = job.current_url.to_string();
        let context = ActiveBufferedTransferContext {
            job,
            request_cookie_report,
            request_extra_info,
            response_policy: prepared_request.response_policy,
        };
        let upload_body = context.job.request.upload_body.clone();
        let curl_job = CurlMultiJob {
            easy,
            origin: context.job.origin_key.clone(),
            deadline: curl_runtime_deadline(
                &context.job.request,
                &self.config,
                context.job.hop.started_at,
            ),
            dns_resolution: connection.endpoint.dns_resolution,
            priority: request_fetch_priority_rank(&context.job.request),
            label,
            context: ActiveTransferContext::Buffered(Box::new(context)),
        };
        match self.curl_http.submit(curl_job) {
            Ok(id) => {
                self.bind_upload_read_wake(upload_body, id);
                Ok(JobOutcome::Submitted)
            }
            Err(error) => Err((
                error
                    .job
                    .context
                    .into_buffered()
                    .expect("buffered submit should return buffered context")
                    .job
                    .response_tx,
                anyhow!("failed to submit curl runtime job: {}", error.error),
            )),
        }
    }

    fn start_streaming_job_or_reply(&self, job: StreamingRuntimeJob) {
        if let Err((job, easy, error)) = self.start_streaming_job_attempt(job) {
            fail_streaming_job_with_easy(*job, easy, error);
        }
    }

    fn start_streaming_job_attempt(
        &self,
        mut job: StreamingRuntimeJob,
    ) -> std::result::Result<
        (),
        (
            Box<StreamingRuntimeJob>,
            Option<Easy2<FetchTransferHandler>>,
            anyhow::Error,
        ),
    > {
        job.request.prepare_accept_header(&self.config);
        job.response_progress = job.cancel_handle.begin_response_progress();
        job.response_progress
            .mark_fetch_started(job.hop.first_started_at, job.hop.started_at(&job.request));
        if job.cancel_handle.is_cancelled() {
            let easy = job.easy.take();
            return Err((
                Box::new(job),
                easy,
                anyhow::Error::new(crate::FetchCancelled)
                    .context("fetch runtime request cancelled"),
            ));
        }
        if let Err(error) = job.request.admit_request_url_with_web_security(
            &job.current_url,
            self.config.web_security_disabled(),
        ) {
            return Err((Box::new(job), None, error));
        }
        let credentials_allowed = job.request.allows_credentials_for_url(&job.current_url);
        let request_cookie_report = if credentials_allowed {
            match cookie_access_report_for_request(
                &self.cookie_store,
                &job.current_url,
                job.current_cookie_context.clone(),
            ) {
                Ok(report) => report,
                Err(error) => return Err((Box::new(job), None, error)),
            }
        } else {
            None
        };
        let cookie_header = cookie_header_from_report(request_cookie_report.as_ref());
        let prepared_request = self.prepare_request(
            &job.client_hint_navigation_restarts,
            &job.request,
            &job.current_url,
        );
        match load_cached_streaming_response_lookup(
            &self.config,
            &prepared_request.request,
            &job.current_url,
            cookie_header.as_deref(),
        ) {
            Ok(Some(cached_lookup))
                if !cached_streaming_response_needs_validation(&cached_lookup) =>
            {
                if prepared_request
                    .response_policy
                    .observe_response(&job.current_url, &cached_lookup.headers)
                    == ClientHintResponseAction::RestartNavigation
                {
                    self.start_streaming_job_or_reply(job);
                    return Ok(());
                }
                attach_cached_redirect_request(
                    &mut job.request.redirect_chain,
                    &self.config,
                    &prepared_request.request,
                    &job.current_url,
                    cookie_header.as_deref(),
                );
                self.complete_cached_streaming_html_redirect_or_response(
                    job,
                    cached_lookup,
                    request_cookie_report,
                )
                .map_err(|(job, error)| (job, None, error))?;
                return Ok(());
            }
            Ok(Some(_)) | Ok(None) => {}
            Err(error) => return Err((Box::new(job), None, error)),
        }

        if job.request.effective_cache_mode() == crate::RequestCacheMode::OnlyIfCached {
            return Err((
                Box::new(job),
                None,
                anyhow::Error::new(crate::FetchCacheMiss),
            ));
        }
        if request_cache_policy_for_url(&self.config, &prepared_request.request, &job.current_url)
            .only_if_cached
        {
            complete_cache_only_html_miss(job);
            return Ok(());
        }

        let mut easy = job.easy.take().unwrap_or_else(|| {
            Easy2::new(FetchTransferHandler::new_streaming(
                StreamingResponseCollector::new(
                    Arc::clone(&self.cookie_store),
                    job.started_tx
                        .take()
                        .expect("initial streaming job should have start sender"),
                    job.body_tx
                        .take()
                        .expect("initial streaming job should have body sender"),
                    job.cancel_handle.clone(),
                ),
            ))
        });
        easy.reset();
        let effective_request = Arc::new(prepared_request.request);
        let cache_plan = StreamingCachePlan::for_request(
            &self.config,
            &effective_request,
            &job.current_url,
            cookie_header.as_deref(),
        );

        let connection = match resolve_http_connection(&self.config, &job.current_url) {
            Ok(route) => route,
            Err(error) => return Err((Box::new(job), Some(easy), error)),
        };
        let outgoing_headers = match configure_http_easy(
            &mut easy,
            &self.config,
            &connection,
            &effective_request,
            &job.current_url,
            cookie_header.as_deref(),
            job.http_version,
            None,
        )
        .with_context(|| anyhow!("failed to configure curl request for {}", job.current_url))
        {
            Ok(headers) => headers,
            Err(error) => return Err((Box::new(job), Some(easy), error)),
        };
        if let Err(error) = easy.get_mut().prepare_upload(&effective_request) {
            return Err((Box::new(job), Some(easy), error));
        }
        let request_extra_info = prepare_network_request_info(
            &self.config,
            &mut job.request.redirect_chain,
            &effective_request,
            outgoing_headers,
            request_cookie_report.as_ref(),
        );
        if let Err(error) = configure_network_observation(
            &mut easy,
            &job.request,
            &job.current_url,
            request_cookie_report.as_ref(),
            connection.route.is_proxy() && job.current_url.scheme() == "https",
        ) {
            return Err((Box::new(job), Some(easy), error));
        }
        let collector = easy
            .get_mut()
            .streaming_mut()
            .expect("streaming request should use streaming collector");
        collector.begin_request_with_cache_plan(
            self.config.http_max_response_size(),
            job.current_url.clone(),
            job.current_cookie_context.clone(),
            request_cookie_report.clone(),
            credentials_allowed,
            job.request.redirect_chain.clone(),
            request_extra_info.clone(),
            cache_plan,
            job.response_progress.clone(),
        );
        collector.set_corp_origin(job.request.cross_origin_resource_policy_origin());
        collector.set_network_response_policy(
            prepared_request.response_policy,
            self.clear_site_data_handler.clone(),
        );

        let label = job.current_url.to_string();
        let context = ActiveStreamingTransferContext {
            job,
            request_cookie_report,
            request_extra_info,
            request_cookie_header: cookie_header,
            effective_request,
        };
        let upload_body = context.job.request.upload_body.clone();
        let curl_job = CurlMultiJob {
            easy,
            origin: context.job.origin_key.clone(),
            deadline: curl_runtime_deadline(
                &context.job.request,
                &self.config,
                context.job.hop.started_at,
            ),
            dns_resolution: connection.endpoint.dns_resolution,
            priority: request_fetch_priority_rank(&context.job.request),
            label,
            context: ActiveTransferContext::Streaming(Box::new(context)),
        };
        match self.curl_http.submit(curl_job) {
            Ok(id) => {
                self.bind_upload_read_wake(upload_body, id);
                Ok(())
            }
            Err(error) => {
                let context = error
                    .job
                    .context
                    .into_streaming()
                    .expect("streaming submit should return streaming context");
                Err((
                    Box::new(context.job),
                    Some(error.job.easy),
                    anyhow!("failed to submit curl runtime job: {}", error.error),
                ))
            }
        }
    }

    fn start_raw_streaming_job_or_reply(&self, job: StreamingRawRuntimeJob) {
        if let Err((job, easy, error)) = self.start_raw_streaming_job_attempt(job) {
            fail_raw_streaming_job_with_easy(*job, easy, error);
        }
    }

    fn start_raw_streaming_job_attempt(
        &self,
        mut job: StreamingRawRuntimeJob,
    ) -> std::result::Result<
        (),
        (
            Box<StreamingRawRuntimeJob>,
            Option<Easy2<FetchTransferHandler>>,
            anyhow::Error,
        ),
    > {
        job.request.prepare_accept_header(&self.config);
        job.response_progress = job.cancel_handle.begin_response_progress();
        job.response_progress
            .mark_fetch_started(job.hop.first_started_at, job.hop.started_at(&job.request));
        if job.cancel_handle.is_cancelled() {
            let easy = job.easy.take();
            return Err((
                Box::new(job),
                easy,
                anyhow::Error::new(crate::FetchCancelled)
                    .context("fetch runtime request cancelled"),
            ));
        }
        if let Err(error) = job.request.admit_request_url_with_web_security(
            &job.current_url,
            self.config.web_security_disabled(),
        ) {
            return Err((Box::new(job), None, error));
        }
        let credentials_allowed = job.request.allows_credentials_for_url(&job.current_url);
        let request_cookie_report = if credentials_allowed {
            match cookie_access_report_for_request(
                &self.cookie_store,
                &job.current_url,
                job.current_cookie_context.clone(),
            ) {
                Ok(report) => report,
                Err(error) => return Err((Box::new(job), None, error)),
            }
        } else {
            None
        };
        let cookie_header = cookie_header_from_report(request_cookie_report.as_ref());
        let prepared_request = self.prepare_request(
            &job.client_hint_navigation_restarts,
            &job.request,
            &job.current_url,
        );
        let mut stale_cached_lookup = None;
        match load_cached_streaming_response_lookup(
            &self.config,
            &prepared_request.request,
            &job.current_url,
            cookie_header.as_deref(),
        ) {
            Ok(Some(cached_lookup))
                if !cached_streaming_response_needs_validation(&cached_lookup) =>
            {
                if prepared_request
                    .response_policy
                    .observe_response(&job.current_url, &cached_lookup.headers)
                    == ClientHintResponseAction::RestartNavigation
                {
                    self.start_raw_streaming_job_or_reply(job);
                    return Ok(());
                }
                attach_cached_redirect_request(
                    &mut job.request.redirect_chain,
                    &self.config,
                    &prepared_request.request,
                    &job.current_url,
                    cookie_header.as_deref(),
                );
                self.complete_cached_streaming_raw_redirect_or_response(
                    job,
                    cached_lookup,
                    request_cookie_report,
                    Default::default(),
                )
                .map_err(|(job, error)| (job, None, error))?;
                return Ok(());
            }
            Ok(Some(cached_lookup)) => {
                stale_cached_lookup = Some(cached_lookup);
            }
            Ok(None) => {}
            Err(error) => return Err((Box::new(job), None, error)),
        }

        if job.request.effective_cache_mode() == crate::RequestCacheMode::OnlyIfCached {
            return Err((
                Box::new(job),
                None,
                anyhow::Error::new(crate::FetchCacheMiss),
            ));
        }
        if request_cache_policy_for_url(&self.config, &prepared_request.request, &job.current_url)
            .only_if_cached
        {
            complete_cache_only_raw_miss(job);
            return Ok(());
        }

        let mut easy = job.easy.take().unwrap_or_else(|| {
            Easy2::new(FetchTransferHandler::new_raw_streaming(
                RawStreamingResponseCollector::new(
                    Arc::clone(&self.cookie_store),
                    job.started_tx
                        .take()
                        .expect("initial raw streaming job should have start sender"),
                    job.body_tx
                        .take()
                        .expect("initial raw streaming job should have body sender"),
                    job.cancel_handle.clone(),
                ),
            ))
        });
        easy.reset();
        let effective_request = Arc::new(prepared_request.request);
        let cache_plan = StreamingCachePlan::for_request(
            &self.config,
            &effective_request,
            &job.current_url,
            cookie_header.as_deref(),
        );
        let connection = match resolve_http_connection(&self.config, &job.current_url) {
            Ok(route) => route,
            Err(error) => return Err((Box::new(job), Some(easy), error)),
        };
        let outgoing_headers = match configure_http_easy(
            &mut easy,
            &self.config,
            &connection,
            &effective_request,
            &job.current_url,
            cookie_header.as_deref(),
            job.http_version,
            stale_cached_lookup
                .as_ref()
                .map(validation_headers_for_cached_streaming_response_lookup),
        )
        .with_context(|| anyhow!("failed to configure curl request for {}", job.current_url))
        {
            Ok(headers) => headers,
            Err(error) => return Err((Box::new(job), Some(easy), error)),
        };
        if let Err(error) = easy.get_mut().prepare_upload(&effective_request) {
            return Err((Box::new(job), Some(easy), error));
        }
        let request_extra_info = prepare_network_request_info(
            &self.config,
            &mut job.request.redirect_chain,
            &effective_request,
            outgoing_headers,
            request_cookie_report.as_ref(),
        );
        if let Err(error) = configure_network_observation(
            &mut easy,
            &job.request,
            &job.current_url,
            request_cookie_report.as_ref(),
            connection.route.is_proxy() && job.current_url.scheme() == "https",
        ) {
            return Err((Box::new(job), Some(easy), error));
        }
        let collector = easy
            .get_mut()
            .raw_streaming_mut()
            .expect("raw streaming request should use raw streaming collector");
        collector.begin_request_with_cache_plan(
            self.config.http_max_response_size(),
            job.current_url.clone(),
            job.current_cookie_context.clone(),
            request_cookie_report.clone(),
            credentials_allowed,
            job.request.redirect_chain.clone(),
            request_extra_info.clone(),
            cache_plan,
            stale_cached_lookup.is_some(),
            job.response_progress.clone(),
            job.request.redirect_handling(),
        );
        collector.set_streaming_upload(job.request.upload_body.is_some());
        collector.set_corp_origin(job.request.cross_origin_resource_policy_origin());
        collector.set_network_response_policy(
            prepared_request.response_policy,
            self.clear_site_data_handler.clone(),
        );

        let label = job.current_url.to_string();
        let context = ActiveRawStreamingTransferContext {
            job,
            request_cookie_report,
            request_extra_info,
            request_cookie_header: cookie_header,
            stale_cached_lookup,
            effective_request,
        };
        let upload_body = context.job.request.upload_body.clone();
        let curl_job = CurlMultiJob {
            easy,
            origin: context.job.origin_key.clone(),
            deadline: curl_runtime_deadline(
                &context.job.request,
                &self.config,
                context.job.hop.started_at,
            ),
            dns_resolution: connection.endpoint.dns_resolution,
            priority: request_fetch_priority_rank(&context.job.request),
            label,
            context: ActiveTransferContext::StreamingRaw(Box::new(context)),
        };
        match self.curl_http.submit(curl_job) {
            Ok(id) => {
                self.bind_upload_read_wake(upload_body, id);
                Ok(())
            }
            Err(error) => {
                let context = error
                    .job
                    .context
                    .into_streaming_raw()
                    .expect("raw streaming submit should return raw streaming context");
                Err((
                    Box::new(context.job),
                    Some(error.job.easy),
                    anyhow!("failed to submit curl runtime job: {}", error.error),
                ))
            }
        }
    }

    fn finish_active_transfer(&self, mut completion: RuntimeCurlCompletion) {
        if let Some(upload) = completion
            .easy
            .as_ref()
            .and_then(|easy| easy.get_ref().upload_body.as_ref())
        {
            upload.complete_transport(completion.result.is_ok());
        }
        if let Some(observer) = completion
            .easy
            .as_ref()
            .and_then(|easy| easy.get_ref().upload_observer.as_ref())
        {
            observer.finish_reporting();
        }
        completion
            .context
            .response_progress()
            .record_connection_timing(
                completion.dns_timing,
                completion
                    .easy
                    .as_ref()
                    .map(crate::FetchCurlTiming::from_easy),
                completion
                    .easy
                    .as_ref()
                    .and_then(moli_curl::CurlConnectionTiming::from_easy),
            );
        if !self.handle.is_closed()
            && !completion.context.is_cancelled()
            && completion.easy.as_ref().is_some_and(|easy| {
                matches!(
                    easy.get_ref().misdirected_response,
                    MisdirectedResponse::Restart
                )
            })
        {
            // The first 421 was intercepted before any response channel was
            // committed. Reuse the logical request, cancellation and hop clock;
            // only the connection changes. A second 421 is a final response.
            match completion.context {
                ActiveTransferContext::Buffered(mut context) => {
                    context.job.request.new_connection_fetch = true;
                    self.handle_buffered_outcome(self.start_job_attempt(context.job));
                }
                ActiveTransferContext::Streaming(mut context) => {
                    context.job.request.new_connection_fetch = true;
                    context.job.easy = completion.easy;
                    self.start_streaming_job_or_reply(context.job);
                }
                ActiveTransferContext::StreamingRaw(mut context) => {
                    context.job.request.new_connection_fetch = true;
                    context.job.easy = completion.easy;
                    self.start_raw_streaming_job_or_reply(context.job);
                }
            }
            return;
        }
        let authentication_retry = if !self.handle.is_closed() && !completion.context.is_cancelled()
        {
            completion
                .easy
                .as_mut()
                .and_then(|easy| easy.get_mut().http_authentication.as_mut()?.take_retry())
        } else {
            None
        };
        if let Some(retry) = authentication_retry {
            let (request, url, cookie_context) = completion.context.request_context();
            let restart = if request.allows_credentials_for_url(url) {
                apply_http_response_effects(
                    &self.cookie_store,
                    url,
                    &retry.headers,
                    Some(cookie_context),
                    None,
                    Some(&self.clear_site_data_handler),
                )
                .map(|effects| effects.cookie_set_reports)
            } else {
                Ok(Vec::new())
            }
            .and_then(|cookies| {
                anyhow::ensure!(
                    !request.body_source_is_null(),
                    crate::http_authentication::NON_REPLAYABLE_AUTHENTICATION_ERROR
                );
                Ok(cookies)
            });
            match restart {
                Ok(_) => {
                    // No collector received this private 401. Keep the same
                    // logical request, body, cancellation and uncommitted stream
                    // channels; this is an authentication retry, not a redirect.
                    match completion.context {
                        ActiveTransferContext::Buffered(mut context) => {
                            context.job.request.http_authentication = Some(retry.prepared);
                            self.handle_buffered_outcome(self.start_job_attempt(context.job));
                        }
                        ActiveTransferContext::Streaming(mut context) => {
                            context.job.request.http_authentication = Some(retry.prepared);
                            context.job.easy = completion.easy;
                            self.start_streaming_job_or_reply(context.job);
                        }
                        ActiveTransferContext::StreamingRaw(mut context) => {
                            context.job.request.http_authentication = Some(retry.prepared);
                            context.job.easy = completion.easy;
                            self.start_raw_streaming_job_or_reply(context.job);
                        }
                    }
                    return;
                }
                Err(error) => completion.result = Err(error),
            }
        }
        if completion.context.is_cancelled() {
            completion.result = Err(anyhow::Error::new(crate::FetchCancelled)
                .context("fetch runtime request cancelled"));
        } else if let Some(easy) = completion.easy.as_mut() {
            if let Some(error) = easy.get_mut().content_decoding_error.take() {
                completion.result = Err(anyhow!(error));
            } else if completion.result.is_ok()
                && !self.handle.is_closed()
                && !completion.context.is_cancelled()
            {
                completion.result = easy.get_mut().finish_dictionary_response();
            }
        }
        match completion.context {
            ActiveTransferContext::Buffered(context) => {
                self.handle_buffered_outcome(self.finish_buffered_transfer_inner(
                    completion.easy,
                    completion.result,
                    *context,
                ));
            }
            ActiveTransferContext::Streaming(context) => {
                self.finish_streaming_transfer(completion.easy, completion.result, *context);
            }
            ActiveTransferContext::StreamingRaw(context) => {
                self.finish_raw_streaming_transfer(completion.easy, completion.result, *context)
            }
        }
    }

    fn finish_buffered_transfer_inner(
        &self,
        mut easy: Option<Easy2<FetchTransferHandler>>,
        result: Result<()>,
        context: ActiveBufferedTransferContext,
    ) -> BufferedJobResult {
        let ActiveBufferedTransferContext {
            mut job,
            request_cookie_report,
            request_extra_info,
            response_policy,
        } = context;
        if self.handle.is_closed() {
            return Err((
                job.response_tx,
                anyhow::Error::new(crate::FetchCancelled)
                    .context("fetch runtime request cancelled during shutdown"),
            ));
        }
        let header_terminated = easy
            .as_ref()
            .and_then(|easy| easy.get_ref().buffered())
            .is_some_and(ResponseCollector::header_terminated);
        if let Err(error) = result
            && (!header_terminated || job.cancel_handle.is_cancelled())
        {
            if job.cancel_handle.is_cancelled() {
                return Err((
                    job.response_tx,
                    anyhow::Error::new(crate::FetchCancelled)
                        .context("fetch runtime request cancelled"),
                ));
            }
            if let Some(response) = easy.as_mut().and_then(take_failed_proxy_connect_response) {
                let response = proxy_connect_raw_response(
                    &job.current_url,
                    &job.request.redirect_chain,
                    job.request.allows_credentials_for_url(&job.current_url),
                    request_cookie_report,
                    response,
                );
                job.response_progress.commit();
                return Ok(JobOutcome::Complete(
                    job.response_tx,
                    Box::new(CompletedBufferedResponse::Raw(response)),
                ));
            }
            if let Some(retry) = http_retry(&job.request, job.http_version, easy.as_ref(), &error) {
                job.http_version = retry;
                return Ok(JobOutcome::Retry(Box::new(job)));
            }
            let error = network_fetch_failure_for_request(&job.request, &job.current_url, error);
            return Err((job.response_tx, error));
        }
        let Some(mut easy) = easy else {
            return Err((
                job.response_tx,
                anyhow!(
                    "curl runtime completed {} without returning an easy handle",
                    job.current_url
                ),
            ));
        };

        let (mut response, transfer_metrics) =
            match collect_buffered_response(&mut easy, &job.current_url) {
                Ok(response) => response,
                Err(error) => return Err((job.response_tx, error)),
            };
        log_request_completion(
            &job.request.method,
            &job.current_url,
            &response.final_url,
            response.status,
            &transfer_metrics,
        );
        let effects = match apply_http_response_effects(
            &self.cookie_store,
            &response.final_url,
            &response.headers,
            job.request
                .allows_credentials_for_url(&response.final_url)
                .then_some(&job.current_cookie_context),
            Some(&response_policy),
            Some(&self.clear_site_data_handler),
        ) {
            Ok(effects) => effects,
            Err(error) => return Err((job.response_tx, error)),
        };
        let cookie_set_reports = effects.cookie_set_reports;
        if effects.client_hint_action == ClientHintResponseAction::RestartNavigation {
            tracing::debug!(
                url = %job.current_url,
                "restarting navigation before response commit for missing Critical-CH headers"
            );
            job.request
                .record_redirect(critical_client_hint_restart_redirect_info(
                    response.final_url.clone(),
                    request_extra_info.map(|info| {
                        network_response_extra_info(
                            info,
                            response.status,
                            response.headers.clone(),
                            cookie_set_reports,
                        )
                    }),
                ));
            return Ok(JobOutcome::Retry(Box::new(job)));
        }

        response.request_cookie_report = request_cookie_report;
        response.request_include_credentials =
            job.request.allows_credentials_for_url(&response.final_url);
        response.cookie_set_reports = cookie_set_reports;
        response = response.with_network_request_extra_info(request_extra_info.clone());

        self.finish_buffered_response(job, response, request_extra_info)
    }

    fn finish_buffered_response(
        &self,
        mut job: RuntimeJob,
        mut response: RawResponse,
        request_extra_info: Option<NetworkRequestExtraInfo>,
    ) -> BufferedJobResult {
        let next_url = match next_followed_redirect_url_from_parts(
            &job.request,
            &response.final_url,
            response.status,
            &response.headers,
            job.redirect_count,
            self.config.web_security_disabled(),
        ) {
            Ok(next_url) => next_url,
            Err(error) => return Err((job.response_tx, error)),
        };
        if let Some(next_url) = next_url
            && job.request.transport_follows_redirects()
        {
            let redirect_has_extra_info = request_extra_info.is_some() && !response.from_cache;
            job.current_cookie_context = commit_redirect_hop(
                &mut job.request,
                job.current_cookie_context,
                &mut job.current_url,
                &mut job.origin_key,
                &mut job.redirect_count,
                RedirectInfo {
                    source: crate::RedirectSource::Network,
                    from_url: response.final_url.clone(),
                    to_url: next_url,
                    status: response.status,
                    headers: response.headers.clone(),
                    network_extra_info_available: redirect_has_extra_info,
                    request_extra_info: None,
                    dispatched_request: None,
                    response_extra_info: request_extra_info.map(|request_extra_info| {
                        network_response_extra_info(
                            request_extra_info,
                            response.status,
                            response.headers.clone(),
                            response.cookie_set_reports.clone(),
                        )
                    }),
                    redirect_has_extra_info,
                    request_cookie_report: None,
                    cookie_set_reports: response.cookie_set_reports.clone(),
                    from_cache: response.from_cache,
                    network_metadata: response.network_metadata,
                },
            );
            job.http_version = RequestHttpVersion::PreferHttp2;
            return Ok(JobOutcome::Retry(Box::new(job)));
        }

        response.redirected = !job.request.redirect_chain.is_empty();
        response.redirect_chain = job.request.redirect_chain;
        // Only the selected final response commits this buffered job. Redirect
        // and auth retries must leave consumer cancellation available.
        job.response_progress.commit();
        Ok(JobOutcome::Complete(
            job.response_tx,
            Box::new(CompletedBufferedResponse::Raw(response)),
        ))
    }

    fn finish_streaming_transfer(
        &self,
        easy: Option<Easy2<FetchTransferHandler>>,
        result: Result<()>,
        context: ActiveStreamingTransferContext,
    ) {
        let ActiveStreamingTransferContext {
            mut job,
            request_cookie_report,
            request_extra_info,
            request_cookie_header,
            effective_request,
        } = context;

        let Some(mut easy) = easy else {
            fail_streaming_job(
                job,
                anyhow!(
                    "curl runtime completed streaming request without returning an easy handle"
                ),
            );
            return;
        };

        if easy.get_ref().streaming().is_none() {
            fail_streaming_job(
                job,
                anyhow!("curl runtime returned non-streaming easy for streaming request"),
            );
            return;
        }

        if self.handle.is_closed() {
            fail_streaming_job_with_easy(
                job,
                Some(easy),
                anyhow::Error::new(crate::FetchCancelled)
                    .context("fetch runtime streaming request cancelled during shutdown"),
            );
            return;
        }

        let result = result.and_then(|()| {
            easy.get_mut()
                .streaming_mut()
                .expect("streaming request should use streaming collector")
                .finish_headers_at_eof()
        });

        if !job.cancel_handle.is_cancelled()
            && easy
                .get_ref()
                .streaming()
                .is_some_and(StreamingResponseCollector::client_hint_restart_requested)
        {
            tracing::debug!(
                url = %job.current_url,
                "restarting streaming navigation before response commit for missing Critical-CH headers"
            );
            let (status, headers, cookie_set_reports) = {
                let collector = easy
                    .get_mut()
                    .streaming_mut()
                    .expect("streaming request should use streaming collector");
                (
                    collector.status(),
                    collector.headers().to_vec(),
                    collector.take_cookie_set_reports(),
                )
            };
            job.request
                .record_redirect(critical_client_hint_restart_redirect_info(
                    job.current_url.clone(),
                    request_extra_info.map(|info| {
                        network_response_extra_info(info, status, headers, cookie_set_reports)
                    }),
                ));
            job.http_version = RequestHttpVersion::PreferHttp2;
            job.easy = Some(easy);
            self.start_streaming_job_or_reply(job);
            return;
        }

        if let Some(limit) = easy
            .get_ref()
            .streaming()
            .and_then(StreamingResponseCollector::response_too_large_limit)
        {
            let current_url = job.current_url.clone();
            fail_streaming_job_with_easy(
                job,
                Some(easy),
                anyhow!(
                    "response exceeded configured limit of {limit} bytes for {}",
                    current_url
                ),
            );
            return;
        }

        if let Err(error) = result {
            let response_started = easy
                .get_ref()
                .streaming()
                .is_some_and(StreamingResponseCollector::started);
            if !response_started
                && !job.cancel_handle.is_cancelled()
                && let Some(response) = take_failed_proxy_connect_response(&mut easy)
            {
                complete_streaming_proxy_connect_response(
                    job,
                    easy,
                    request_cookie_report,
                    response,
                );
                return;
            }
            if !response_started
                && !job.cancel_handle.is_cancelled()
                && let Some(retry) = http_retry(&job.request, job.http_version, Some(&easy), &error)
            {
                job.http_version = retry;
                job.easy = Some(easy);
                self.start_streaming_job_or_reply(job);
                return;
            }
            let header_terminated = easy
                .get_ref()
                .streaming()
                .is_some_and(StreamingResponseCollector::header_terminated);
            if !header_terminated {
                let error = easy
                    .get_mut()
                    .streaming_mut()
                    .and_then(StreamingResponseCollector::take_callback_error)
                    .map(anyhow::Error::msg)
                    .unwrap_or(error);
                fail_streaming_job_with_easy(job, Some(easy), error);
                return;
            }
        }

        let final_url = job.current_url.clone();
        let negotiated_http_version = negotiated_http_version_from_easy(&easy);
        let (status, status_text, headers, cookie_set_reports, mut network_metadata) = {
            let streaming = easy
                .get_mut()
                .streaming_mut()
                .expect("streaming request should use streaming collector");
            (
                streaming.status(),
                streaming.status_text().map(str::to_owned),
                streaming.headers().to_vec(),
                streaming.take_cookie_set_reports(),
                std::mem::take(&mut streaming.network_metadata),
            )
        };
        network_metadata.negotiated_http_version =
            negotiated_http_version.or(network_metadata.negotiated_http_version);
        let transfer_metrics =
            transfer_metrics_from_easy(&easy, &headers, easy.get_ref().curl_timing());
        log_request_completion(
            &job.request.method,
            &job.current_url,
            &final_url,
            status,
            &transfer_metrics,
        );

        let next_url = match next_followed_redirect_url_from_parts(
            &job.request,
            &final_url,
            status,
            &headers,
            job.redirect_count,
            self.config.web_security_disabled(),
        ) {
            Ok(next_url) => next_url,
            Err(error) => {
                fail_streaming_job_with_easy(job, Some(easy), error);
                return;
            }
        };
        if let Some(next_url) = next_url
            && job.request.transport_follows_redirects()
        {
            let cache_body_writer = easy
                .get_mut()
                .streaming_mut()
                .expect("streaming request should use streaming collector")
                .take_cache_body_writer();
            if let Some(cache_body_writer) = cache_body_writer
                && let Err(error) = finish_streaming_cached_response(
                    &self.config,
                    &effective_request,
                    &job.current_url,
                    request_cookie_header.as_deref(),
                    &final_url,
                    status,
                    status_text.as_deref(),
                    &headers,
                    false,
                    job.response_progress.timing().body_sizes(),
                    cache_body_writer,
                )
            {
                tracing::debug!(url = %job.current_url, "failed to store streaming redirect response in disk cache: {error}");
            }
            let redirect_has_extra_info = request_extra_info.is_some();
            job.current_cookie_context = commit_redirect_hop(
                &mut job.request,
                job.current_cookie_context,
                &mut job.current_url,
                &mut job.origin_key,
                &mut job.redirect_count,
                RedirectInfo {
                    source: crate::RedirectSource::Network,
                    from_url: final_url,
                    to_url: next_url,
                    status,
                    headers: headers.clone(),
                    network_extra_info_available: redirect_has_extra_info,
                    request_extra_info: None,
                    dispatched_request: None,
                    response_extra_info: request_extra_info.map(|request_extra_info| {
                        network_response_extra_info(
                            request_extra_info,
                            status,
                            headers,
                            cookie_set_reports.clone(),
                        )
                    }),
                    redirect_has_extra_info,
                    request_cookie_report,
                    cookie_set_reports,
                    from_cache: false,
                    network_metadata,
                },
            );
            job.http_version = RequestHttpVersion::PreferHttp2;
            job.easy = Some(easy);
            self.start_streaming_job_or_reply(job);
            return;
        }

        job.response_progress.commit();
        let cache_body_writer = {
            let streaming = easy
                .get_mut()
                .streaming_mut()
                .expect("streaming request should use streaming collector");
            streaming.finish_streaming_body();
            streaming.take_cache_body_writer()
        };

        if let Some(cache_body_writer) = cache_body_writer
            && let Err(error) = finish_streaming_cached_response(
                &self.config,
                &effective_request,
                &job.current_url,
                request_cookie_header.as_deref(),
                &final_url,
                status,
                status_text.as_deref(),
                &headers,
                false,
                job.response_progress.timing().body_sizes(),
                cache_body_writer,
            )
        {
            tracing::debug!(url = %job.current_url, "failed to store streaming response in disk cache: {error}");
        }
        let _ = job.completion_tx.send(Ok(()));
    }

    fn finish_raw_streaming_transfer(
        &self,
        easy: Option<Easy2<FetchTransferHandler>>,
        result: Result<()>,
        context: ActiveRawStreamingTransferContext,
    ) {
        let ActiveRawStreamingTransferContext {
            mut job,
            request_cookie_report,
            request_extra_info,
            request_cookie_header,
            stale_cached_lookup,
            effective_request,
        } = context;

        let Some(mut easy) = easy else {
            fail_raw_streaming_job(
                job,
                anyhow!(
                    "curl runtime completed raw streaming request without returning an easy handle"
                ),
            );
            return;
        };

        if easy.get_ref().raw_streaming().is_none() {
            fail_raw_streaming_job(
                job,
                anyhow!("curl runtime returned non-raw-streaming easy for raw streaming request"),
            );
            return;
        }

        if self.handle.is_closed() {
            fail_raw_streaming_job_with_easy(
                job,
                Some(easy),
                anyhow::Error::new(crate::FetchCancelled)
                    .context("fetch runtime raw streaming request cancelled during shutdown"),
            );
            return;
        }

        let result = result.and_then(|()| {
            easy.get_mut()
                .raw_streaming_mut()
                .expect("raw streaming request should use raw streaming collector")
                .finish_headers_at_eof()
        });

        if !job.cancel_handle.is_cancelled()
            && easy
                .get_ref()
                .raw_streaming()
                .is_some_and(RawStreamingResponseCollector::client_hint_restart_requested)
        {
            tracing::debug!(
                url = %job.current_url,
                "restarting raw navigation before response commit for missing Critical-CH headers"
            );
            let (status, headers, cookie_set_reports) = {
                let collector = easy
                    .get_mut()
                    .raw_streaming_mut()
                    .expect("raw streaming request should use raw streaming collector");
                (
                    collector.status(),
                    collector.headers().to_vec(),
                    collector.take_cookie_set_reports(),
                )
            };
            job.request
                .record_redirect(critical_client_hint_restart_redirect_info(
                    job.current_url.clone(),
                    request_extra_info.map(|info| {
                        network_response_extra_info(info, status, headers, cookie_set_reports)
                    }),
                ));
            job.http_version = RequestHttpVersion::PreferHttp2;
            job.easy = Some(easy);
            self.start_raw_streaming_job_or_reply(job);
            return;
        }

        if let Some(limit) = easy
            .get_ref()
            .raw_streaming()
            .and_then(RawStreamingResponseCollector::response_too_large_limit)
        {
            let current_url = job.current_url.clone();
            fail_raw_streaming_job_with_easy(
                job,
                Some(easy),
                anyhow!(
                    "response exceeded configured limit of {limit} bytes for {}",
                    current_url
                ),
            );
            return;
        }

        if let Err(error) = result {
            let response_started = easy
                .get_ref()
                .raw_streaming()
                .is_some_and(RawStreamingResponseCollector::started);
            if !response_started
                && !job.cancel_handle.is_cancelled()
                && let Some(response) = take_failed_proxy_connect_response(&mut easy)
            {
                complete_raw_streaming_proxy_connect_response(
                    job,
                    easy,
                    request_cookie_report,
                    response,
                );
                return;
            }
            if !response_started
                && !job.cancel_handle.is_cancelled()
                && let Some(retry) = http_retry(&job.request, job.http_version, Some(&easy), &error)
            {
                job.http_version = retry;
                job.easy = Some(easy);
                self.start_raw_streaming_job_or_reply(job);
                return;
            }
            let header_terminated = easy
                .get_ref()
                .raw_streaming()
                .is_some_and(RawStreamingResponseCollector::header_terminated);
            if !header_terminated {
                let error = easy
                    .get_mut()
                    .raw_streaming_mut()
                    .and_then(RawStreamingResponseCollector::take_callback_error)
                    .map(anyhow::Error::msg)
                    .unwrap_or(error);
                fail_raw_streaming_job_with_easy(job, Some(easy), error);
                return;
            }
        }

        let final_url = job.current_url.clone();
        let negotiated_http_version = negotiated_http_version_from_easy(&easy);
        let (status, status_text, headers, cookie_set_reports, mut network_metadata) = {
            let streaming = easy
                .get_mut()
                .raw_streaming_mut()
                .expect("raw streaming request should use raw streaming collector");
            (
                streaming.status(),
                streaming.status_text().map(str::to_owned),
                streaming.headers().to_vec(),
                streaming.take_cookie_set_reports(),
                std::mem::take(&mut streaming.network_metadata),
            )
        };
        network_metadata.negotiated_http_version =
            negotiated_http_version.or(network_metadata.negotiated_http_version);
        let transfer_metrics =
            transfer_metrics_from_easy(&easy, &headers, easy.get_ref().curl_timing());
        log_request_completion(
            &job.request.method,
            &job.current_url,
            &final_url,
            status,
            &transfer_metrics,
        );

        if status == 304
            && let Some(cached_lookup) = stale_cached_lookup
        {
            if cached_streaming_response_body_exceeds_response_limit(&self.config, &cached_lookup) {
                if let Err(error) = remove_cached_response(
                    &self.config,
                    &effective_request,
                    &job.current_url,
                    request_cookie_header.as_deref(),
                ) {
                    tracing::debug!(url = %job.current_url, "failed to remove oversized revalidated disk cache entry: {error}");
                }
                job.easy = Some(easy);
                self.start_raw_streaming_job_or_reply(job);
                return;
            }
            // A 304 can update cache-control metadata without a response body.
            // Keep serving the old cached body for this request, but remove the
            // entry afterward if the revalidation response forbids storage.
            let should_remove_cache_entry = response_headers_forbid_cache_storage(&headers);
            let cached_lookup = match merge_cached_not_modified_streaming_response_lookup(
                &self.config,
                &effective_request,
                &job.current_url,
                request_cookie_header.as_deref(),
                cached_lookup,
                &headers,
            ) {
                Ok(cached_lookup) => cached_lookup,
                Err(error) => {
                    tracing::debug!(url = %job.current_url, "failed to merge streaming disk cache revalidation: {error}");
                    if let Err(error) = remove_cached_response(
                        &self.config,
                        &effective_request,
                        &job.current_url,
                        request_cookie_header.as_deref(),
                    ) {
                        tracing::debug!(url = %job.current_url, "failed to remove unreadable revalidated disk cache entry: {error}");
                    }
                    job.easy = Some(easy);
                    self.start_raw_streaming_job_or_reply(job);
                    return;
                }
            };
            if should_remove_cache_entry
                && let Err(error) = remove_cached_response(
                    &self.config,
                    &effective_request,
                    &job.current_url,
                    request_cookie_header.as_deref(),
                )
            {
                tracing::debug!(url = %job.current_url, "failed to remove no-store revalidated disk cache entry: {error}");
            }
            let (started_tx, body_tx) = easy
                .get_mut()
                .raw_streaming_mut()
                .expect("raw streaming request should use raw streaming collector")
                .take_response_channels();
            job.started_tx = started_tx;
            job.body_tx = body_tx;
            if let Err((job, error)) = self.complete_cached_streaming_raw_redirect_or_response(
                job,
                cached_lookup,
                request_cookie_report,
                network_metadata,
            ) {
                fail_raw_streaming_job(*job, error);
            }
            return;
        }

        let next_url = match next_followed_redirect_url_from_parts(
            &job.request,
            &final_url,
            status,
            &headers,
            job.redirect_count,
            self.config.web_security_disabled(),
        ) {
            Ok(next_url) => next_url,
            Err(error) => {
                fail_raw_streaming_job_with_easy(job, Some(easy), error);
                return;
            }
        };
        if let Some(next_url) = next_url {
            if job.request.transport_follows_redirects() {
                let cache_body_writer = easy
                    .get_mut()
                    .raw_streaming_mut()
                    .expect("raw streaming request should use raw streaming collector")
                    .take_cache_body_writer();
                if let Some(cache_body_writer) = cache_body_writer
                    && let Err(error) = finish_streaming_cached_response(
                        &self.config,
                        &effective_request,
                        &job.current_url,
                        request_cookie_header.as_deref(),
                        &final_url,
                        status,
                        status_text.as_deref(),
                        &headers,
                        false,
                        job.response_progress.timing().body_sizes(),
                        cache_body_writer,
                    )
                {
                    tracing::debug!(url = %job.current_url, "failed to store raw streaming redirect response in disk cache: {error}");
                }
                let redirect_has_extra_info = request_extra_info.is_some();
                job.current_cookie_context = commit_redirect_hop(
                    &mut job.request,
                    job.current_cookie_context,
                    &mut job.current_url,
                    &mut job.origin_key,
                    &mut job.redirect_count,
                    RedirectInfo {
                        source: crate::RedirectSource::Network,
                        from_url: final_url,
                        to_url: next_url,
                        status,
                        headers: headers.clone(),
                        network_extra_info_available: redirect_has_extra_info,
                        request_extra_info: None,
                        dispatched_request: None,
                        response_extra_info: request_extra_info.map(|request_extra_info| {
                            network_response_extra_info(
                                request_extra_info,
                                status,
                                headers,
                                cookie_set_reports.clone(),
                            )
                        }),
                        redirect_has_extra_info,
                        request_cookie_report,
                        cookie_set_reports,
                        from_cache: false,
                        network_metadata,
                    },
                );
                job.http_version = RequestHttpVersion::PreferHttp2;
                job.easy = Some(easy);
                self.start_raw_streaming_job_or_reply(job);
                return;
            }

            job.response_progress.commit();
            let (started_tx, cache_body_writer) = {
                let streaming = easy
                    .get_mut()
                    .raw_streaming_mut()
                    .expect("raw streaming request should use raw streaming collector");
                streaming.finish_streaming_body();
                let (started_tx, _) = streaming.take_response_channels();
                (started_tx, streaming.take_cache_body_writer())
            };
            if let Some(cache_body_writer) = cache_body_writer
                && let Err(error) = finish_streaming_cached_response(
                    &self.config,
                    &effective_request,
                    &job.current_url,
                    request_cookie_header.as_deref(),
                    &final_url,
                    status,
                    status_text.as_deref(),
                    &headers,
                    false,
                    job.response_progress.timing().body_sizes(),
                    cache_body_writer,
                )
            {
                tracing::debug!(url = %job.current_url, "failed to store raw streaming manual redirect response in disk cache: {error}");
            }
            if let Some(started_tx) = started_tx {
                let request_include_credentials =
                    job.request.allows_credentials_for_url(&final_url);
                let _ = started_tx.send(Ok(StreamingHtmlResponseStart {
                    navigation_cache_body: None,
                    body_backing: None,
                    status_text: status_text.clone(),
                    final_url,
                    status,
                    headers,
                    request_cookie_report,
                    request_include_credentials,
                    cookie_set_reports,
                    redirected: !job.request.redirect_chain.is_empty(),
                    redirect_chain: job.request.redirect_chain,
                    from_cache: false,
                    cache_state: Default::default(),
                    preload_state: Default::default(),
                    network_metadata,
                    network_request_extra_info: request_extra_info,
                }));
            }
            let _ = job.completion_tx.send(Ok(()));
            return;
        }

        job.response_progress.commit();
        let cache_body_writer = {
            let streaming = easy
                .get_mut()
                .raw_streaming_mut()
                .expect("raw streaming request should use raw streaming collector");
            streaming.finish_streaming_body();
            streaming.take_cache_body_writer()
        };

        if let Some(cache_body_writer) = cache_body_writer
            && let Err(error) = finish_streaming_cached_response(
                &self.config,
                &effective_request,
                &job.current_url,
                request_cookie_header.as_deref(),
                &final_url,
                status,
                status_text.as_deref(),
                &headers,
                false,
                job.response_progress.timing().body_sizes(),
                cache_body_writer,
            )
        {
            tracing::debug!(url = %job.current_url, "failed to store raw streaming response in disk cache: {error}");
        }
        let _ = job.completion_tx.send(Ok(()));
    }

    fn complete_cached_streaming_html_redirect_or_response(
        &self,
        mut job: StreamingRuntimeJob,
        cached: CachedStreamingResponseLookup,
        request_cookie_report: Option<StoredCookieQueryReport>,
    ) -> std::result::Result<(), (Box<StreamingRuntimeJob>, anyhow::Error)> {
        let final_url = match Url::parse(&cached.final_url) {
            Ok(final_url) => final_url,
            Err(error) => {
                return Err((
                    Box::new(job),
                    anyhow!("failed to parse cached response final url: {error}"),
                ));
            }
        };
        let next_url = match next_followed_redirect_url_from_parts(
            &job.request,
            &final_url,
            cached.status,
            &cached.headers,
            job.redirect_count,
            self.config.web_security_disabled(),
        ) {
            Ok(next_url) => next_url,
            Err(error) => return Err((Box::new(job), error)),
        };
        if let Some(next_url) = next_url
            && job.request.transport_follows_redirects()
        {
            job.current_cookie_context = commit_redirect_hop(
                &mut job.request,
                job.current_cookie_context,
                &mut job.current_url,
                &mut job.origin_key,
                &mut job.redirect_count,
                RedirectInfo {
                    source: crate::RedirectSource::Network,
                    from_url: final_url,
                    to_url: next_url,
                    status: cached.status,
                    headers: cached.headers,
                    network_extra_info_available: false,
                    request_extra_info: None,
                    dispatched_request: None,
                    response_extra_info: None,
                    redirect_has_extra_info: false,
                    request_cookie_report,
                    cookie_set_reports: Vec::new(),
                    from_cache: true,
                    network_metadata: Default::default(),
                },
            );
            job.http_version = RequestHttpVersion::PreferHttp2;
            self.start_streaming_job_or_reply(job);
            return Ok(());
        }

        job.request.compression_dictionary_store = Some(Arc::clone(&self.dictionaries));
        complete_cached_streaming_html_job(job, cached, request_cookie_report);
        Ok(())
    }

    fn complete_cached_streaming_raw_redirect_or_response(
        &self,
        mut job: StreamingRawRuntimeJob,
        cached: CachedStreamingResponseLookup,
        request_cookie_report: Option<StoredCookieQueryReport>,
        network_metadata: crate::NetworkResponseMetadata,
    ) -> std::result::Result<(), (Box<StreamingRawRuntimeJob>, anyhow::Error)> {
        let final_url = match Url::parse(&cached.final_url) {
            Ok(final_url) => final_url,
            Err(error) => {
                return Err((
                    Box::new(job),
                    anyhow!("failed to parse cached raw response final url: {error}"),
                ));
            }
        };
        let next_url = match next_followed_redirect_url_from_parts(
            &job.request,
            &final_url,
            cached.status,
            &cached.headers,
            job.redirect_count,
            self.config.web_security_disabled(),
        ) {
            Ok(next_url) => next_url,
            Err(error) => return Err((Box::new(job), error)),
        };
        if let Some(next_url) = next_url
            && job.request.transport_follows_redirects()
        {
            job.current_cookie_context = commit_redirect_hop(
                &mut job.request,
                job.current_cookie_context,
                &mut job.current_url,
                &mut job.origin_key,
                &mut job.redirect_count,
                RedirectInfo {
                    source: crate::RedirectSource::Network,
                    from_url: final_url,
                    to_url: next_url,
                    status: cached.status,
                    headers: cached.headers,
                    network_extra_info_available: false,
                    request_extra_info: None,
                    dispatched_request: None,
                    response_extra_info: None,
                    redirect_has_extra_info: false,
                    request_cookie_report,
                    cookie_set_reports: Vec::new(),
                    from_cache: true,
                    network_metadata,
                },
            );
            job.http_version = RequestHttpVersion::PreferHttp2;
            self.start_raw_streaming_job_or_reply(job);
            return Ok(());
        }

        job.request.compression_dictionary_store = Some(Arc::clone(&self.dictionaries));
        let navigation_cache_body = self
            .config
            .http_cache_store()
            .filter(|_| job.request.is_top_level_navigation_request())
            .and_then(|store| store.body_reference(&cached.key, &cached.metadata));
        complete_cached_streaming_raw_job(
            job,
            cached,
            request_cookie_report,
            network_metadata,
            navigation_cache_body,
        );
        Ok(())
    }
}

/// Commit the shared HTTP-hop state while retaining Request.url as the initial URL.
/// Body collection, cache storage and transport retries remain with their owners.
fn commit_redirect_hop(
    request: &mut Request,
    cookie_context: NetworkCookieRequestContext,
    current_url: &mut Url,
    origin_key: &mut Option<CurlOriginKey>,
    redirect_count: &mut usize,
    redirect: RedirectInfo,
) -> NetworkCookieRequestContext {
    if !redirect.source.is_internal() {
        request.update_referrer_for_redirect(&redirect.from_url, &redirect.headers);
        *redirect_count += 1;
    }
    request.apply_redirect_status(redirect.status);
    let next_url = redirect.to_url.clone();
    let context =
        advance_cookie_request_context(cookie_context, &request.url, &next_url, &request.method);
    request.record_redirect(redirect);
    *current_url = next_url;
    *origin_key = origin_key_for_url(current_url);
    context
}

#[derive(Debug)]
struct FetchHopClock {
    redirects: usize,
    first_started_at: Option<Instant>,
    started_at: Instant,
}

impl FetchHopClock {
    fn redirect_count(request: &Request) -> usize {
        request
            .redirect_chain
            .iter()
            .filter(|redirect| !redirect.source.is_internal())
            .count()
    }

    fn new(request: &Request, cancel: &FetchCancelHandle) -> Self {
        let redirects = Self::redirect_count(request);
        let started_at = cancel.fetch_hop_started_at().unwrap_or_else(Instant::now);
        Self {
            redirects,
            first_started_at: (redirects == 0).then_some(started_at),
            started_at,
        }
    }

    fn started_at(&mut self, request: &Request) -> Instant {
        let redirects = Self::redirect_count(request);
        if self.redirects != redirects {
            self.redirects = redirects;
            self.started_at = Instant::now();
        }
        self.started_at
    }
}

#[derive(Debug)]
struct RuntimeJob {
    hop: FetchHopClock,
    request: Request,
    current_url: Url,
    current_cookie_context: NetworkCookieRequestContext,
    redirect_count: usize,
    origin_key: Option<CurlOriginKey>,
    response_tx: RuntimeResponseTx,
    cancel_handle: FetchCancelHandle,
    response_progress: ResponseProgress,
    http_version: RequestHttpVersion,
    client_hint_navigation_restarts: SharedNavigationClientHintRestarts,
}

impl RuntimeJob {
    fn new(
        request: Request,
        response_tx: RuntimeResponseTx,
        cancel_handle: FetchCancelHandle,
    ) -> Self {
        let origin_key = origin_key(&request);
        let response_progress = cancel_handle.response_progress();
        Self {
            hop: FetchHopClock::new(&request, &cancel_handle),
            current_url: request.url.clone(),
            current_cookie_context: request.network_cookie_context(),
            redirect_count: request.redirect_count(),
            request,
            origin_key,
            response_tx,
            cancel_handle,
            response_progress,
            http_version: RequestHttpVersion::PreferHttp2,
            client_hint_navigation_restarts: Arc::new(Mutex::new(BTreeSet::new())),
        }
    }
}

struct StreamingRuntimeJob {
    hop: FetchHopClock,
    request: Request,
    current_url: Url,
    current_cookie_context: NetworkCookieRequestContext,
    redirect_count: usize,
    origin_key: Option<CurlOriginKey>,
    started_tx: Option<oneshot::Sender<Result<StreamingHtmlResponseStart>>>,
    body_tx: Option<mpsc::UnboundedSender<String>>,
    completion_tx: RuntimeStreamingCompletionTx,
    cancel_handle: FetchCancelHandle,
    response_progress: ResponseProgress,
    easy: Option<Easy2<FetchTransferHandler>>,
    http_version: RequestHttpVersion,
    client_hint_navigation_restarts: SharedNavigationClientHintRestarts,
}

impl StreamingRuntimeJob {
    fn new(
        request: Request,
        started_tx: oneshot::Sender<Result<StreamingHtmlResponseStart>>,
        body_tx: mpsc::UnboundedSender<String>,
        completion_tx: RuntimeStreamingCompletionTx,
        cancel_handle: FetchCancelHandle,
    ) -> Self {
        let origin_key = origin_key(&request);
        let response_progress = cancel_handle.response_progress();
        Self {
            hop: FetchHopClock::new(&request, &cancel_handle),
            current_url: request.url.clone(),
            current_cookie_context: request.network_cookie_context(),
            redirect_count: request.redirect_count(),
            request,
            origin_key,
            started_tx: Some(started_tx),
            body_tx: Some(body_tx),
            completion_tx,
            cancel_handle,
            response_progress,
            easy: None,
            http_version: RequestHttpVersion::PreferHttp2,
            client_hint_navigation_restarts: Arc::new(Mutex::new(BTreeSet::new())),
        }
    }
}

struct StreamingRawRuntimeJob {
    hop: FetchHopClock,
    request: Request,
    current_url: Url,
    current_cookie_context: NetworkCookieRequestContext,
    redirect_count: usize,
    origin_key: Option<CurlOriginKey>,
    started_tx: Option<oneshot::Sender<Result<StreamingHtmlResponseStart>>>,
    body_tx: Option<mpsc::Sender<Vec<u8>>>,
    completion_tx: RuntimeStreamingCompletionTx,
    cancel_handle: FetchCancelHandle,
    response_progress: ResponseProgress,
    easy: Option<Easy2<FetchTransferHandler>>,
    http_version: RequestHttpVersion,
    client_hint_navigation_restarts: SharedNavigationClientHintRestarts,
}

impl StreamingRawRuntimeJob {
    fn new(
        request: Request,
        started_tx: oneshot::Sender<Result<StreamingHtmlResponseStart>>,
        body_tx: mpsc::Sender<Vec<u8>>,
        completion_tx: RuntimeStreamingCompletionTx,
        cancel_handle: FetchCancelHandle,
    ) -> Self {
        let origin_key = origin_key(&request);
        let response_progress = cancel_handle.response_progress();
        Self {
            hop: FetchHopClock::new(&request, &cancel_handle),
            current_url: request.url.clone(),
            current_cookie_context: request.network_cookie_context(),
            redirect_count: request.redirect_count(),
            request,
            origin_key,
            started_tx: Some(started_tx),
            body_tx: Some(body_tx),
            completion_tx,
            cancel_handle,
            response_progress,
            easy: None,
            http_version: RequestHttpVersion::PreferHttp2,
            client_hint_navigation_restarts: Arc::new(Mutex::new(BTreeSet::new())),
        }
    }
}

enum ActiveTransferContext {
    Buffered(Box<ActiveBufferedTransferContext>),
    Streaming(Box<ActiveStreamingTransferContext>),
    StreamingRaw(Box<ActiveRawStreamingTransferContext>),
}

impl ActiveTransferContext {
    fn request_context(&self) -> (&Request, &Url, &NetworkCookieRequestContext) {
        match self {
            Self::Buffered(context) => (
                &context.job.request,
                &context.job.current_url,
                &context.job.current_cookie_context,
            ),
            Self::Streaming(context) => (
                &context.job.request,
                &context.job.current_url,
                &context.job.current_cookie_context,
            ),
            Self::StreamingRaw(context) => (
                &context.job.request,
                &context.job.current_url,
                &context.job.current_cookie_context,
            ),
        }
    }

    fn response_progress(&self) -> &ResponseProgress {
        match self {
            Self::Buffered(context) => &context.job.response_progress,
            Self::Streaming(context) => &context.job.response_progress,
            Self::StreamingRaw(context) => &context.job.response_progress,
        }
    }

    fn is_cancelled(&self) -> bool {
        match self {
            Self::Buffered(context) => context.job.cancel_handle.is_cancelled(),
            Self::Streaming(context) => context.job.cancel_handle.is_cancelled(),
            Self::StreamingRaw(context) => context.job.cancel_handle.is_cancelled(),
        }
    }

    fn into_buffered(self) -> Option<ActiveBufferedTransferContext> {
        match self {
            Self::Buffered(context) => Some(*context),
            Self::Streaming(_) | Self::StreamingRaw(_) => None,
        }
    }

    fn into_streaming(self) -> Option<ActiveStreamingTransferContext> {
        match self {
            Self::Streaming(context) => Some(*context),
            Self::Buffered(_) => None,
            Self::StreamingRaw(_) => None,
        }
    }

    fn into_streaming_raw(self) -> Option<ActiveRawStreamingTransferContext> {
        match self {
            Self::StreamingRaw(context) => Some(*context),
            Self::Buffered(_) | Self::Streaming(_) => None,
        }
    }
}

struct ActiveBufferedTransferContext {
    job: RuntimeJob,
    request_cookie_report: Option<StoredCookieQueryReport>,
    request_extra_info: Option<NetworkRequestExtraInfo>,
    response_policy: ClientHintResponsePolicy,
}

struct ActiveStreamingTransferContext {
    job: StreamingRuntimeJob,
    request_cookie_report: Option<StoredCookieQueryReport>,
    request_extra_info: Option<NetworkRequestExtraInfo>,
    request_cookie_header: Option<String>,
    effective_request: Arc<Request>,
}

struct ActiveRawStreamingTransferContext {
    job: StreamingRawRuntimeJob,
    request_cookie_report: Option<StoredCookieQueryReport>,
    request_extra_info: Option<NetworkRequestExtraInfo>,
    request_cookie_header: Option<String>,
    stale_cached_lookup: Option<CachedStreamingResponseLookup>,
    effective_request: Arc<Request>,
}

#[derive(Clone, Copy)]
struct CallbackEasyHandle(std::ptr::NonNull<curl_sys::CURL>);

// SAFETY: this private non-owning pointer travels only inside the Handler of
// that same owning Easy2. Moving the Easy2 across threads preserves libcurl's
// allocation. It is read only synchronously in that handle's prereq callback;
// neither destruction nor callback execution races with another thread.
unsafe impl Send for CallbackEasyHandle {}

#[derive(Default)]
enum MisdirectedResponse {
    #[default]
    Disabled,
    Eligible,
    Headers,
    Restart,
}

impl MisdirectedResponse {
    fn header(&mut self, status: Option<u16>, end: bool) -> Option<bool> {
        if let Some(status) = status
            && matches!(self, Self::Eligible | Self::Headers)
        {
            *self = if status == 421 {
                Self::Headers
            } else {
                Self::Eligible
            };
        }
        if matches!(self, Self::Headers) {
            if end {
                *self = Self::Restart;
            }
            // Defer headers until the block is complete, then abort the first
            // transfer without exposing its headers or waiting for its body.
            return Some(!end);
        }
        None
    }
}

pub(crate) struct FetchTransferHandler {
    observation: Option<NetworkObservationHandle>,
    upload: Cursor<bytes::Bytes>,
    callback_easy: Option<CallbackEasyHandle>,
    response: FetchResponseCollector,
    response_body_observed: bool,
    network_observation_recorder: Option<NetworkObservationRecorder>,
    upload_observer: Option<crate::UploadObserver>,
    upload_body: Option<Box<crate::upload_body::UploadBodyReader>>,
    upload_response_status: Option<u16>,
    upload_request_is_connect: bool,
    proxy_connect_response_recorder: ProxyConnectResponseRecorder,
    dictionary_response: Option<crate::compression_dictionary::DictionaryResponse>,
    http_authentication: Option<crate::http_authentication::HttpAuthenticationResponse>,
    misdirected_response: MisdirectedResponse,
    content_decoding: Option<crate::content_decoding::ContentDecoding>,
    content_decoding_error: Option<String>,
}

enum FetchResponseCollector {
    Buffered(ResponseCollector),
    Streaming(StreamingResponseCollector),
    StreamingRaw(RawStreamingResponseCollector),
}

impl FetchResponseCollector {
    fn network_metadata_mut(&mut self) -> &mut crate::NetworkResponseMetadata {
        match self {
            Self::Buffered(collector) => &mut collector.network_metadata,
            Self::Streaming(collector) => &mut collector.network_metadata,
            Self::StreamingRaw(collector) => &mut collector.network_metadata,
        }
    }
}

impl FetchTransferHandler {
    fn prepare_upload(&mut self, request: &Request) -> Result<()> {
        let body = if request_sends_body(request) {
            request
                .body
                .as_ref()
                .map(|body| body.bytes().clone())
                .unwrap_or_default()
        } else {
            bytes::Bytes::new()
        };
        self.upload = Cursor::new(body);
        self.upload_body = request
            .upload_body
            .as_ref()
            .map(crate::UploadBody::claim_reader)
            .transpose()?
            .map(Box::new);
        Ok(())
    }

    fn curl_timing(&self) -> Option<crate::FetchCurlTiming> {
        self.response_progress()
            .and_then(ResponseProgress::curl_timing)
    }

    fn mark_response_body_received(&mut self) {
        if !self.response_body_observed
            && let Some(timing) = self.response_progress()
        {
            timing.mark_response_body_received();
            self.response_body_observed = true;
        }
    }

    fn response_progress(&self) -> Option<&crate::cancellation::ResponseProgress> {
        match &self.response {
            FetchResponseCollector::Buffered(collector) => collector.response_progress(),
            FetchResponseCollector::Streaming(collector) => Some(collector.response_progress()),
            FetchResponseCollector::StreamingRaw(collector) => Some(collector.response_progress()),
        }
    }

    fn new_buffered(collector: ResponseCollector) -> Self {
        Self::new(FetchResponseCollector::Buffered(collector))
    }

    fn new_streaming(collector: StreamingResponseCollector) -> Self {
        Self::new(FetchResponseCollector::Streaming(collector))
    }

    fn new_raw_streaming(collector: RawStreamingResponseCollector) -> Self {
        Self::new(FetchResponseCollector::StreamingRaw(collector))
    }

    fn new(response: FetchResponseCollector) -> Self {
        Self {
            observation: None,
            upload: Cursor::default(),
            callback_easy: None,
            response,
            response_body_observed: false,
            network_observation_recorder: None,
            upload_observer: None,
            upload_body: None,
            upload_response_status: None,
            upload_request_is_connect: false,
            proxy_connect_response_recorder: ProxyConnectResponseRecorder::default(),
            dictionary_response: None,
            http_authentication: None,
            misdirected_response: MisdirectedResponse::Disabled,
            content_decoding: None,
            content_decoding_error: None,
        }
    }

    fn buffered(&self) -> Option<&ResponseCollector> {
        match &self.response {
            FetchResponseCollector::Buffered(collector) => Some(collector),
            FetchResponseCollector::Streaming(_) | FetchResponseCollector::StreamingRaw(_) => None,
        }
    }

    fn buffered_mut(&mut self) -> Option<&mut ResponseCollector> {
        match &mut self.response {
            FetchResponseCollector::Buffered(collector) => Some(collector),
            FetchResponseCollector::Streaming(_) | FetchResponseCollector::StreamingRaw(_) => None,
        }
    }

    fn streaming_mut(&mut self) -> Option<&mut StreamingResponseCollector> {
        match &mut self.response {
            FetchResponseCollector::Streaming(collector) => Some(collector),
            FetchResponseCollector::Buffered(_) | FetchResponseCollector::StreamingRaw(_) => None,
        }
    }

    fn streaming(&self) -> Option<&StreamingResponseCollector> {
        match &self.response {
            FetchResponseCollector::Streaming(collector) => Some(collector),
            FetchResponseCollector::Buffered(_) | FetchResponseCollector::StreamingRaw(_) => None,
        }
    }

    fn raw_streaming_mut(&mut self) -> Option<&mut RawStreamingResponseCollector> {
        match &mut self.response {
            FetchResponseCollector::StreamingRaw(collector) => Some(collector),
            FetchResponseCollector::Buffered(_) | FetchResponseCollector::Streaming(_) => None,
        }
    }

    fn raw_streaming(&self) -> Option<&RawStreamingResponseCollector> {
        match &self.response {
            FetchResponseCollector::StreamingRaw(collector) => Some(collector),
            FetchResponseCollector::Buffered(_) | FetchResponseCollector::Streaming(_) => None,
        }
    }

    fn begin_transfer(
        &mut self,
        network_observation_recorder: Option<NetworkObservationRecorder>,
        capture_proxy_connect_response: bool,
        upload_observer: Option<crate::UploadObserver>,
    ) {
        self.response_body_observed = false;
        self.upload_observer = upload_observer;
        self.upload_response_status = None;
        self.upload_request_is_connect = false;
        if let Some(observer) = &self.upload_observer {
            observer.begin_transfer();
        }
        self.network_observation_recorder = network_observation_recorder;
        self.proxy_connect_response_recorder
            .begin_transfer(capture_proxy_connect_response);
    }

    fn poll_upload_progress(&mut self) {
        if let Some(observer) = &self.upload_observer {
            observer.report_if_due();
        }
    }

    pub(crate) fn begin_dictionary_response(&mut self, request: &Request, url: &Url) {
        self.misdirected_response = if request.can_retry_misdirected_request() {
            MisdirectedResponse::Eligible
        } else {
            MisdirectedResponse::Disabled
        };
        self.http_authentication =
            crate::http_authentication::HttpAuthenticationResponse::new(request);
        self.dictionary_response = request.compression_dictionary_store.as_ref().map(|store| {
            crate::compression_dictionary::DictionaryResponse::new(
                Arc::clone(store),
                request,
                url.clone(),
            )
        });
        self.content_decoding = Some(crate::content_decoding::ContentDecoding::new(request));
        self.content_decoding_error = None;
    }

    fn forward_response_header(&mut self, data: &[u8]) -> bool {
        if crate::response::parse_http_response_status_line(data)
            .is_some_and(|line| line.status >= 200)
        {
            self.content_decoding_error = None;
        }
        if let Some(response) = self.dictionary_response.as_mut() {
            response.header(data);
        }
        if let Some(decoding) = self.content_decoding.as_mut() {
            if let Err(error) = decoding.header(data) {
                self.content_decoding_error = Some(error.to_string());
            } else if decoding.needs_readable_dictionary_response()
                && self
                    .dictionary_response
                    .as_ref()
                    .is_none_or(|response| !response.readable())
            {
                self.content_decoding_error =
                    Some("dictionary response failed its CORS readability check".to_owned());
            }
        }
        if crate::response::parse_http_response_status_line(data)
            .is_some_and(|line| line.status >= 200)
            && let Some(timing) = self.response_progress()
        {
            timing.reset_response_body_sizes();
        }
        match &mut self.response {
            FetchResponseCollector::Buffered(collector) => collector.header(data),
            FetchResponseCollector::Streaming(collector) => collector.header(data),
            FetchResponseCollector::StreamingRaw(collector) => collector.header(data),
        }
    }

    fn finish_dictionary_response(&mut self) -> Result<()> {
        if let Some(decoding) = self.content_decoding.as_mut() {
            decoding.finish()?;
        }
        if let Some(response) = self.dictionary_response.as_mut() {
            response.finish();
        }
        Ok(())
    }

    fn take_failed_proxy_connect_response(
        &mut self,
        connect_status: u32,
    ) -> Option<ProxyConnectResponse> {
        let response = self
            .proxy_connect_response_recorder
            .take_failed_response(connect_status);
        if response.is_some()
            && let Some(recorder) = self.network_observation_recorder.as_ref()
        {
            recorder.record_failed_proxy_connect_terminal();
        }
        response
    }
}

impl Handler for FetchTransferHandler {
    fn read(&mut self, output: &mut [u8]) -> std::result::Result<usize, ReadError> {
        if let Some(upload) = self.upload_body.as_mut() {
            return upload.read(output);
        }
        self.upload.read(output).map_err(|_| ReadError::Abort)
    }

    fn seek(&mut self, offset: SeekFrom) -> SeekResult {
        if self.upload_body.is_some() {
            return SeekResult::CantSeek;
        }
        match self.upload.seek(offset) {
            Ok(_) => SeekResult::Ok,
            Err(_) => SeekResult::Fail,
        }
    }

    fn ssl_ctx(&mut self, context: *mut std::ffi::c_void) -> Result<(), curl::Error> {
        if let Some(timing) = self.response_progress() {
            timing.mark_tls_context_started();
        }
        // Preserve curl-rust's platform certificate-store initialization.
        match &mut self.response {
            FetchResponseCollector::Buffered(collector) => collector.ssl_ctx(context),
            FetchResponseCollector::Streaming(collector) => collector.ssl_ctx(context),
            FetchResponseCollector::StreamingRaw(collector) => collector.ssl_ctx(context),
        }
    }

    fn prereq(
        &mut self,
        primary_ip: &str,
        _local_ip: &str,
        primary_port: u16,
        _local_port: u16,
    ) -> bool {
        if let Some(observation) = &self.observation {
            self.response.network_metadata_mut().connection =
                Some(Arc::new(observation.connection(primary_ip, primary_port)));
        }
        let connection = match self.callback_easy {
            // SAFETY: configure_network_observation binds this pointer to the
            // exact Easy2 owning this Handler, before callback registration.
            Some(handle) => unsafe {
                moli_curl::CurlConnectionTiming::from_raw_handle(handle.0.as_ptr())
            },
            None => None,
        };
        if let Some(timing) = self.response_progress() {
            timing.mark_request_started(connection);
        }
        true
    }

    fn write(&mut self, data: &[u8]) -> std::result::Result<usize, WriteError> {
        if !data.is_empty() {
            if let FetchResponseCollector::StreamingRaw(collector) = &mut self.response
                && !collector.prepare_body_chunk()?
            {
                return Ok(0);
            }
            self.mark_response_body_received();
        }
        if self.content_decoding.is_none() {
            if let Some(timing) = self.response_progress() {
                timing.record_decoded_response_body_size(data.len());
            }
            let result = match &mut self.response {
                FetchResponseCollector::Buffered(collector) => collector.write(data),
                FetchResponseCollector::Streaming(collector) => collector.write(data),
                FetchResponseCollector::StreamingRaw(collector) => collector.write(data),
            };
            if result
                .as_ref()
                .is_ok_and(|accepted| *accepted == data.len())
                && let Some(policy) = self.dictionary_response.as_mut()
            {
                policy.decoded(data);
            }
            return result;
        }
        let timing = self.response_progress().cloned();
        // A decoding failure can abort write before curl reports progress.
        // Count the wire bytes at this boundary when we own content decoding.
        if let Some(timing) = &timing {
            timing.record_encoded_response_body_chunk(data.len());
        }
        if self.content_decoding_error.is_some() {
            return Ok(0);
        }
        let policy = &mut self.dictionary_response;
        let response = &mut self.response;
        // A single transport callback can emit several decoded chunks. Commit
        // them together so the bounded raw body channel needs one slot per write.
        let mut decoded_body = Vec::new();
        let mut output = |bytes: &[u8]| -> Result<()> {
            if let Some(timing) = &timing {
                timing.record_decoded_response_body_size(bytes.len());
            }
            let accepted = match response {
                FetchResponseCollector::Buffered(collector) => collector.write(bytes),
                FetchResponseCollector::Streaming(collector) => collector.write(bytes),
                FetchResponseCollector::StreamingRaw(collector) => {
                    return collector.buffer_decoded_body_chunk(&mut decoded_body, bytes);
                }
            }
            .map_err(|_| anyhow!("response collector rejected decoded bytes"))?;
            anyhow::ensure!(
                accepted == bytes.len(),
                "response collector rejected decoded bytes"
            );
            if let Some(policy) = policy.as_mut() {
                policy.decoded(bytes);
            }
            Ok(())
        };
        let result = self
            .content_decoding
            .as_mut()
            .expect("native content decoding selected")
            .push(data, &mut output)
            .and_then(|()| {
                if let FetchResponseCollector::StreamingRaw(collector) = response
                    && !decoded_body.is_empty()
                {
                    let accepted = collector
                        .write(&decoded_body)
                        .map_err(|_| anyhow!("response collector rejected decoded bytes"))?;
                    anyhow::ensure!(
                        accepted == decoded_body.len(),
                        "response collector rejected decoded bytes"
                    );
                    if let Some(policy) = policy.as_mut() {
                        policy.decoded(&decoded_body);
                    }
                }
                Ok(())
            });
        match result {
            Ok(()) => Ok(data.len()),
            Err(error) => {
                self.content_decoding_error = Some(error.to_string());
                Ok(0)
            }
        }
    }

    fn header(&mut self, data: &[u8]) -> bool {
        let status = crate::response::parse_http_response_status_line(data);
        if let Some(status) = status.as_ref() {
            self.upload_response_status = Some(status.status);
        } else if data.iter().all(|byte| matches!(*byte, b'\r' | b'\n'))
            && self
                .upload_response_status
                .take()
                .is_some_and(|status| status >= 200)
            && !self.upload_request_is_connect
            && let Some(observer) = &self.upload_observer
        {
            observer.finish_reporting();
        }
        let connection = &mut self.response.network_metadata_mut().connection;
        // The collector owns this hop until the final header block closes.
        // Publish the same immutable snapshot to the journal and the response.
        if let Some(observation) = &self.observation
            && (data.starts_with(b"HTTP/") || matches!(data, b"\r\n" | b"\n"))
            && let Some(info) = connection.as_mut().and_then(Arc::get_mut)
        {
            if let Some(timing) = &mut info.timing {
                timing.headers_end_us = timing.request_start.elapsed().as_micros() as u64;
            } else {
                info.timing = observation.timing();
            }
        }
        if let Some(recorder) = self.network_observation_recorder.as_ref() {
            recorder.record_response_header_line(data, connection.as_ref());
        }
        if !self.upload_request_is_connect
            && let Some(keep_reading) = self.misdirected_response.header(
                status.map(|line| line.status),
                data == b"\r\n" || data == b"\n",
            )
        {
            return keep_reading;
        }
        use crate::http_authentication::AuthenticationHeaderAction;
        match self
            .http_authentication
            .as_mut()
            .map(|response| response.header(data))
        {
            Some(AuthenticationHeaderAction::Defer) => true,
            Some(AuthenticationHeaderAction::Retry) => false,
            Some(AuthenticationHeaderAction::Replay(lines)) => {
                lines.iter().all(|line| self.forward_response_header(line))
            }
            Some(AuthenticationHeaderAction::Forward) | None => self.forward_response_header(data),
        }
    }

    fn progress(&mut self, dltotal: f64, dlnow: f64, ultotal: f64, ulnow: f64) -> bool {
        if dlnow > 0.0 {
            self.mark_response_body_received();
        }
        if self.content_decoding.is_none()
            && dlnow > 0.0
            && let Some(timing) = self.response_progress()
        {
            timing.record_encoded_response_body_size(dlnow as u64);
        }
        let keep_going = match &mut self.response {
            FetchResponseCollector::Buffered(collector) => {
                collector.progress(dltotal, dlnow, ultotal, ulnow)
            }
            FetchResponseCollector::Streaming(collector) => {
                collector.progress(dltotal, dlnow, ultotal, ulnow)
            }
            FetchResponseCollector::StreamingRaw(collector) => {
                collector.progress(dltotal, dlnow, ultotal, ulnow)
            }
        };
        if keep_going && let Some(observer) = &self.upload_observer {
            observer.bytes_sent(ulnow as u64);
        }
        if keep_going && let Some(upload) = &mut self.upload_body {
            upload.observe_progress(ulnow as u64);
        }
        keep_going
    }

    fn debug(&mut self, kind: InfoType, data: &[u8]) {
        match kind {
            InfoType::HeaderOut => {
                let is_proxy_connect = self
                    .proxy_connect_response_recorder
                    .record_outgoing_header_block(data);
                self.upload_request_is_connect = is_proxy_connect;
                if !is_proxy_connect && let Some(observer) = &self.upload_observer {
                    observer.request_headers_sent();
                }
                if !is_proxy_connect
                    && let Some(recorder) = self.network_observation_recorder.as_ref()
                {
                    recorder.record_request_header_block(data);
                }
            }
            InfoType::HeaderIn => self
                .proxy_connect_response_recorder
                .record_incoming_header_line(data),
            _ => {}
        }
    }
}

fn configure_network_observation(
    easy: &mut Easy2<FetchTransferHandler>,
    request: &Request,
    current_url: &Url,
    request_cookie_report: Option<&StoredCookieQueryReport>,
    capture_proxy_connect_response: bool,
) -> Result<()> {
    let callback_easy = std::ptr::NonNull::new(easy.raw()).expect("live easy handle");
    easy.get_mut().callback_easy = Some(CallbackEasyHandle(callback_easy));
    let recorder = request.network_observation_recorder().cloned();
    let capture_connection = request.network_observation == crate::NetworkObservationMode::Full
        && matches!(current_url.scheme(), "http" | "https");
    let upload_observer = request
        .body
        .as_ref()
        .and(request.upload_observer())
        .cloned();
    let verbose = recorder.is_some() || capture_proxy_connect_response || upload_observer.is_some();
    if let Some(recorder) = recorder.as_ref() {
        recorder.begin_request(request, request_cookie_report.cloned());
    }
    easy.get_mut().observation = capture_connection.then(|| NetworkObservationHandle {
        easy: NonZeroUsize::new(easy.raw() as usize).expect("live curl easy handle"),
        #[cfg(feature = "tls-observation")]
        tls_include_chain: (current_url.scheme() == "https")
            .then(|| recorder.is_some() && request.is_top_level_navigation_request()),
    });
    easy.get_mut()
        .begin_transfer(recorder, capture_proxy_connect_response, upload_observer);
    easy.prereq(true)
        .context("failed to configure curl pre-request callback")?;
    easy.verbose(verbose)
        .context("failed to configure curl network observation")
}

type BufferedJobResult = std::result::Result<JobOutcome, (RuntimeResponseTx, anyhow::Error)>;

enum JobOutcome {
    Submitted,
    Complete(RuntimeResponseTx, Box<CompletedBufferedResponse>),
    Retry(Box<RuntimeJob>),
}

enum CompletedBufferedResponse {
    Raw(RawResponse),
}

impl CompletedBufferedResponse {
    fn into_text_response(self) -> Response {
        match self {
            Self::Raw(response) => response.into_lossy_materialized_text_response(),
        }
    }

    fn into_materialized_raw_response(self) -> RawResponse {
        match self {
            Self::Raw(response) => response,
        }
    }
}

#[cfg(test)]
fn complete_streaming_html_job(job: StreamingRuntimeJob, response: Response) {
    let network_request_extra_info = response.network_request_extra_info().cloned();
    let (head, body) = response.into_text_parts();
    if let Some(started_tx) = job.started_tx {
        let _ = started_tx.send(Ok(StreamingHtmlResponseStart {
            navigation_cache_body: None,
            body_backing: None,
            status_text: head.status_text,
            final_url: head.final_url,
            status: head.status,
            headers: head.headers,
            request_cookie_report: head.request_cookie_report,
            request_include_credentials: head.request_include_credentials,
            cookie_set_reports: head.cookie_set_reports,
            redirected: head.redirected,
            redirect_chain: head.redirect_chain,
            from_cache: head.from_cache,
            cache_state: head.cache_state,
            preload_state: head.preload_state.clone(),
            network_metadata: head.network_metadata,
            network_request_extra_info,
        }));
    }
    if let Some(body_tx) = job.body_tx
        && !body.is_empty()
    {
        let _ = body_tx.send(body);
    }
    let _ = job.completion_tx.send(Ok(()));
}

fn materialize_cached_response(
    cached: CachedStreamingResponseLookup,
    request_cookie_report: Option<StoredCookieQueryReport>,
) -> Result<RawResponse> {
    let CachedStreamingResponseLookup {
        metadata,
        cache_state,
        final_url,
        status,
        headers,
        mut body,
        ..
    } = cached;
    let mut bytes = Vec::new();
    body.read_to_end(&mut bytes)
        .context("failed to read cached buffered response body")?;
    Ok(RawResponse::from_head_and_body(
        ResponseHead {
            final_url: Url::parse(&final_url).context("invalid cached response final url")?,
            status,
            status_text: metadata.status_text,
            headers,
            request_cookie_report,
            request_include_credentials: false,
            cookie_set_reports: Vec::new(),
            redirected: false,
            redirect_chain: Vec::new(),
            from_cache: true,
            cache_state,
            preload_state: Default::default(),
            network_metadata: Default::default(),
        },
        bytes,
    ))
}

fn complete_cached_streaming_html_job(
    mut job: StreamingRuntimeJob,
    cached: CachedStreamingResponseLookup,
    request_cookie_report: Option<StoredCookieQueryReport>,
) {
    // Redirects and retries keep the response channels in the reused easy.
    // Return them to the job before publishing a final cache hit.
    if let Some(mut easy) = job.easy.take() {
        (job.started_tx, job.body_tx) = easy
            .get_mut()
            .streaming_mut()
            .expect("cached HTML response should use streaming collector")
            .take_response_channels();
    }
    let redirected = !job.request.redirect_chain.is_empty();
    let redirect_chain = job.request.redirect_chain.clone();
    let CachedStreamingResponseLookup {
        metadata,
        cache_state,
        body_sizes,
        final_url,
        status,
        headers,
        body,
        ..
    } = cached;
    let final_url = match Url::parse(&final_url) {
        Ok(final_url) => final_url,
        Err(error) => {
            job.response_progress.commit();
            if let Some(started_tx) = job.started_tx {
                let _ = started_tx.send(Err(anyhow!(
                    "failed to parse cached response final url: {error}"
                )));
            }
            let _ = job.completion_tx.send(Err(anyhow!(
                "failed to parse cached response final url: {error}"
            )));
            return;
        }
    };

    let capture = job
        .request
        .compression_dictionary_store
        .as_ref()
        .and_then(|store| {
            crate::compression_dictionary::DictionaryResponse::cached(
                Arc::clone(store),
                &job.request,
                &final_url,
                status,
                &headers,
                metadata.expires_at_unix_ms,
            )
        });
    let mut body = crate::compression_dictionary::DictionaryCachedReader::new(
        body,
        capture,
        job.cancel_handle.clone(),
    );
    let response_timing = job
        .response_progress
        .mark_cached_response_available(body_sizes);

    let request_include_credentials = job.request.allows_credentials_for_url(&final_url);
    if let Some(started_tx) = job.started_tx {
        let _ = started_tx.send(Ok(StreamingHtmlResponseStart {
            navigation_cache_body: None,
            body_backing: None,
            status_text: metadata.status_text,
            final_url,
            status,
            headers,
            request_cookie_report,
            request_include_credentials,
            cookie_set_reports: Vec::new(),
            redirected,
            redirect_chain,
            from_cache: true,
            cache_state,
            preload_state: Default::default(),
            network_metadata: Default::default(),
            network_request_extra_info: None,
        }));
    }

    let completion = if let Some(body_tx) = job.body_tx {
        send_cached_html_body_chunks(&mut body, &body_tx)
    } else {
        Ok(())
    };
    response_timing.finish();
    let _ = job.completion_tx.send(completion);
}

fn send_cached_html_body_chunks(
    body: &mut impl Read,
    body_tx: &mpsc::UnboundedSender<String>,
) -> Result<()> {
    let mut buffer = [0u8; 16 * 1024];
    let mut utf8_pending = Vec::new();
    loop {
        let read = body
            .read(&mut buffer)
            .context("failed to read cached streaming response body")?;
        if read == 0 {
            break;
        }
        utf8_pending.extend_from_slice(&buffer[..read]);
        if !drain_cached_utf8_chunks(&mut utf8_pending, body_tx) {
            return Ok(());
        }
    }
    if !utf8_pending.is_empty() {
        let tail = std::mem::take(&mut utf8_pending);
        let _ = body_tx.send(String::from_utf8_lossy(&tail).into_owned());
    }
    Ok(())
}

fn drain_cached_utf8_chunks(
    utf8_pending: &mut Vec<u8>,
    body_tx: &mpsc::UnboundedSender<String>,
) -> bool {
    loop {
        match std::str::from_utf8(utf8_pending) {
            Ok(valid) => {
                if !valid.is_empty() && body_tx.send(valid.to_owned()).is_err() {
                    return false;
                }
                utf8_pending.clear();
                return true;
            }
            Err(error) => {
                let valid_up_to = error.valid_up_to();
                if valid_up_to > 0 {
                    let valid = String::from_utf8_lossy(&utf8_pending[..valid_up_to]).into_owned();
                    if body_tx.send(valid).is_err() {
                        return false;
                    }
                }
                match error.error_len() {
                    Some(error_len) => {
                        let invalid_end = valid_up_to + error_len;
                        let invalid =
                            String::from_utf8_lossy(&utf8_pending[valid_up_to..invalid_end])
                                .into_owned();
                        if body_tx.send(invalid).is_err() {
                            return false;
                        }
                        utf8_pending.drain(..invalid_end);
                    }
                    None => {
                        utf8_pending.drain(..valid_up_to);
                        return true;
                    }
                }
            }
        }
    }
}

fn complete_cached_streaming_raw_job(
    job: StreamingRawRuntimeJob,
    cached: CachedStreamingResponseLookup,
    request_cookie_report: Option<StoredCookieQueryReport>,
    network_metadata: crate::NetworkResponseMetadata,
    navigation_cache_body: Option<moli_http_cache::HttpCacheBodyRef>,
) {
    let redirected = !job.request.redirect_chain.is_empty();
    let redirect_chain = job.request.redirect_chain.clone();
    let CachedStreamingResponseLookup {
        metadata,
        cache_state,
        body_sizes,
        final_url,
        status,
        headers,
        body,
        ..
    } = cached;
    let final_url = match Url::parse(&final_url) {
        Ok(final_url) => final_url,
        Err(error) => {
            job.response_progress.commit();
            if let Some(started_tx) = job.started_tx {
                let _ = started_tx.send(Err(anyhow!(
                    "failed to parse cached raw response final url: {error}"
                )));
            }
            let _ = job.completion_tx.send(Err(anyhow!(
                "failed to parse cached raw response final url: {error}"
            )));
            return;
        }
    };

    let capture = job
        .request
        .compression_dictionary_store
        .as_ref()
        .and_then(|store| {
            crate::compression_dictionary::DictionaryResponse::cached(
                Arc::clone(store),
                &job.request,
                &final_url,
                status,
                &headers,
                metadata.expires_at_unix_ms,
            )
        });
    let body = match moli_file_api::body_data::BodyData::from_file(body.into_inner()) {
        Ok(body) => body,
        Err(error) => {
            fail_raw_streaming_job(job, anyhow!(error).context("open cached response body"));
            return;
        }
    };
    let response_timing = job
        .response_progress
        .mark_cached_response_available(body_sizes);

    let request_include_credentials = job.request.allows_credentials_for_url(&final_url);
    if let Some(started_tx) = job.started_tx {
        let _ = started_tx.send(Ok(StreamingHtmlResponseStart {
            navigation_cache_body,
            body_backing: capture.is_none().then(|| body.clone()),
            status_text: metadata.status_text,
            final_url,
            status,
            headers,
            request_cookie_report,
            request_include_credentials,
            cookie_set_reports: Vec::new(),
            redirected,
            redirect_chain,
            from_cache: true,
            cache_state,
            preload_state: Default::default(),
            network_metadata,
            network_request_extra_info: None,
        }));
    }

    if let Some(body_tx) = job.body_tx {
        let completion_tx = job.completion_tx;
        let cancel = job.cancel_handle;
        // Keep cached raw-stream hits reader-backed past the cache boundary
        // instead of rebuilding a full RawResponse body in memory.
        moli_file_api::body_data::spawn_body_read_task(async move {
            let completion = send_cached_raw_body_chunks(body, &body_tx, &cancel, capture).await;
            drop(body_tx);
            response_timing.finish();
            let _ = completion_tx.send(completion);
        });
    } else {
        response_timing.finish();
        let _ = job.completion_tx.send(Ok(()));
    }
}

const CACHED_BODY_READ_BYTES: usize = 64 * 1024;

const CACHED_BODY_QUEUE_BYTES: usize = 512 * 1024;

async fn send_cached_raw_body_chunks(
    body: moli_file_api::body_data::BodyData,
    body_tx: &mpsc::Sender<Vec<u8>>,
    cancel: &FetchCancelHandle,
    mut capture: Option<crate::compression_dictionary::DictionaryResponse>,
) -> Result<()> {
    // Cache hits use the transport channel but read larger blocks. Keep
    // spare slots out of circulation for this producer's lifetime so an
    // unread response still queues at most 512 KiB.
    let spare = body_tx
        .max_capacity()
        .saturating_sub(CACHED_BODY_QUEUE_BYTES / CACHED_BODY_READ_BYTES);
    let _spare_slots = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(crate::FetchCancelled.into()),
        slots = body_tx.reserve_many(spare) => match slots {
            Ok(slots) => slots,
            Err(_) => return Ok(()),
        },
    };
    let mut offset = 0;
    while offset < body.len() {
        let permit = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(crate::FetchCancelled.into()),
            permit = body_tx.reserve() => match permit {
                Ok(permit) => permit,
                Err(_) => return Ok(()),
            },
        };
        let backing = body.clone();
        let (read_tx, read_rx) = oneshot::channel();
        moli_file_api::body_data::read_body_on_worker(move || {
            if !read_tx.is_closed() {
                let _ = read_tx.send(backing.read_range(offset, CACHED_BODY_READ_BYTES));
            }
        });
        let bytes = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(crate::FetchCancelled.into()),
            () = body_tx.closed() => return Ok(()),
            result = read_rx => result
                .context("cached raw response reader closed")?
                .context("failed to read cached raw streaming response body")?,
        };
        offset += bytes.len();
        if let Some(capture) = capture.as_mut() {
            capture.decoded(&bytes);
        }
        permit.send(bytes);
    }
    if let Some(mut capture) = capture
        && !cancel.is_cancelled()
    {
        capture.finish();
    }
    Ok(())
}

pub(crate) fn request_fetch_load_priority(request: &Request) -> crate::ResourceLoadPriority {
    let fetch_priority_hint = request.priority_hints.fetch_priority;
    let base_resource_priority = request_base_resource_priority(request);
    if request.subresource_request_metadata().is_none() {
        let priority = match request.browser_request_metadata() {
            Some(
                crate::BrowserRequestMetadata::AudioWorklet
                | crate::BrowserRequestMetadata::EventSource
                | crate::BrowserRequestMetadata::Fetch
                | crate::BrowserRequestMetadata::JsonModule
                | crate::BrowserRequestMetadata::TextModule
                | crate::BrowserRequestMetadata::Manifest
                | crate::BrowserRequestMetadata::StyleModule
                | crate::BrowserRequestMetadata::Xhr,
            ) => crate::RequestResourceType::Raw.default_load_priority(),
            Some(
                crate::BrowserRequestMetadata::Audio
                | crate::BrowserRequestMetadata::Beacon
                | crate::BrowserRequestMetadata::Dictionary
                | crate::BrowserRequestMetadata::Font
                | crate::BrowserRequestMetadata::Image
                | crate::BrowserRequestMetadata::Ping
                | crate::BrowserRequestMetadata::Script
                | crate::BrowserRequestMetadata::SharedWorker
                | crate::BrowserRequestMetadata::ServiceWorker
                | crate::BrowserRequestMetadata::Worker
                | crate::BrowserRequestMetadata::Style
                | crate::BrowserRequestMetadata::TextTrack
                | crate::BrowserRequestMetadata::Video,
            )
            | None => base_resource_priority,
        };
        let author_priority =
            apply_fetch_priority_hint(priority, request.resource_type, fetch_priority_hint);
        let image_priority = apply_in_document_image_priority_boost(
            author_priority,
            request.resource_type,
            fetch_priority_hint,
            request.priority_hints.in_document_image_priority_boost,
        );
        return apply_subframe_priority_adjustment(
            image_priority,
            request.priority_hints.subframe_context,
        );
    }

    let author_priority = apply_fetch_priority_hint(
        base_resource_priority,
        request.resource_type,
        fetch_priority_hint,
    );
    let scheduler_priority = request
        .script_scheduler_priority()
        .map(script_fetch_scheduler_priority_rank)
        .unwrap_or(author_priority);
    let image_priority = apply_in_document_image_priority_boost(
        author_priority.max(scheduler_priority),
        request.resource_type,
        fetch_priority_hint,
        request.priority_hints.in_document_image_priority_boost,
    );
    apply_subframe_priority_adjustment(image_priority, request.priority_hints.subframe_context)
}

fn request_base_resource_priority(request: &Request) -> crate::ResourceLoadPriority {
    if request.priority_hints.link_preload
        && matches!(request.resource_type, crate::RequestResourceType::Font)
    {
        return crate::ResourceLoadPriority::High;
    }
    request.resource_type.default_load_priority()
}

fn request_fetch_priority_rank(request: &Request) -> u8 {
    request_fetch_load_priority(request).scheduler_rank()
}

fn apply_fetch_priority_hint(
    priority: crate::ResourceLoadPriority,
    resource_type: crate::RequestResourceType,
    fetch_priority: Option<crate::FetchPriorityHint>,
) -> crate::ResourceLoadPriority {
    match fetch_priority {
        Some(crate::FetchPriorityHint::High) => priority.max(crate::ResourceLoadPriority::High),
        Some(crate::FetchPriorityHint::Low) => {
            if matches!(resource_type, crate::RequestResourceType::CssStyleSheet)
                && priority == crate::ResourceLoadPriority::VeryHigh
            {
                crate::ResourceLoadPriority::High
            } else {
                priority.min(crate::ResourceLoadPriority::Low)
            }
        }
        _ => priority,
    }
}

fn apply_in_document_image_priority_boost(
    priority: crate::ResourceLoadPriority,
    resource_type: crate::RequestResourceType,
    fetch_priority: Option<crate::FetchPriorityHint>,
    in_document_image_priority_boost: bool,
) -> crate::ResourceLoadPriority {
    // Chromium's first-N in-document image boost is applied after the author
    // fetchpriority hint. It only promotes auto-priority images to at least
    // Medium; an explicit `fetchpriority=low` must remain Low, and an explicit
    // high hint already outranks the boost. Layout-visible and LCP predictor
    // boosts are separate Chromium mechanisms and are not modeled by this flag.
    if !in_document_image_priority_boost
        || !matches!(resource_type, crate::RequestResourceType::Image)
        || fetch_priority.is_some_and(|priority| priority != crate::FetchPriorityHint::Auto)
    {
        return priority;
    }
    priority.max(crate::ResourceLoadPriority::Medium)
}

fn apply_subframe_priority_adjustment(
    priority: crate::ResourceLoadPriority,
    subframe_context: bool,
) -> crate::ResourceLoadPriority {
    if !subframe_context {
        return priority;
    }
    if priority >= crate::ResourceLoadPriority::High {
        crate::ResourceLoadPriority::Low
    } else {
        crate::ResourceLoadPriority::VeryLow
    }
}

fn script_fetch_scheduler_priority_rank(
    priority: crate::ScriptFetchSchedulerPriority,
) -> crate::ResourceLoadPriority {
    match priority {
        crate::ScriptFetchSchedulerPriority::Low => crate::ResourceLoadPriority::Low,
        crate::ScriptFetchSchedulerPriority::Auto => crate::ResourceLoadPriority::High,
        crate::ScriptFetchSchedulerPriority::High => crate::ResourceLoadPriority::High,
        crate::ScriptFetchSchedulerPriority::VeryHigh => crate::ResourceLoadPriority::VeryHigh,
    }
}

fn can_retry_http_request(request: &Request, http_version: RequestHttpVersion) -> bool {
    http_version == RequestHttpVersion::PreferHttp2
        && (request.method.eq_ignore_ascii_case("GET")
            || request.method.eq_ignore_ascii_case("HEAD"))
}

// All three collectors call this before publishing a response. A non-default
// transport choice also marks this hop as having consumed its one retry.
fn http_retry(
    request: &Request,
    http_version: RequestHttpVersion,
    easy: Option<&Easy2<FetchTransferHandler>>,
    error: &anyhow::Error,
) -> Option<RequestHttpVersion> {
    let used_http2 = easy.is_some_and(transfer_used_http2);
    let retry = if should_retry_http2_failure_over_http1(request, http_version, used_http2, error) {
        RequestHttpVersion::Http1Only
    } else {
        // A server can send more than Content-Length after curl has returned
        // the HTTP/1 socket to the pool. Late bytes then look like an invalid
        // status line on reuse. Never replay an upload or a partial response.
        let easy = easy?;
        if !can_retry_http_request(request, http_version)
            || used_http2
            || request.body.is_some()
            // curl-sys exposes CURLE_WEIRD_SERVER_REPLY under its old FTP name.
            || error.downcast_ref::<curl::Error>()?.code() != curl_sys::CURLE_FTP_WEIRD_SERVER_REPLY
            || easy.num_connects().ok()? != 0
            || easy.response_code().ok()? != 0
        {
            return None;
        }
        RequestHttpVersion::PreferHttp2Fresh
    };
    tracing::debug!(url = %request.url, %error, ?retry, "retrying safe HTTP request");
    Some(retry)
}

fn should_retry_http2_failure_over_http1(
    request: &Request,
    http_version: RequestHttpVersion,
    used_http2: bool,
    error: &anyhow::Error,
) -> bool {
    if !can_retry_http_request(request, http_version) {
        return false;
    }

    // RFC 9110 section 9.2.2 permits replaying an idempotent request after a
    // communication failure before a response is exposed. The caller enforces
    // that response boundary, while Http1Only makes this a single compatibility
    // retry. A negotiated-H2 CURLE_SEND_ERROR is admitted because libcurl can
    // surface a failure while emitting the RST_STREAM for a malformed response
    // under that generic code. Use CURLINFO_HTTP_VERSION rather than unstable
    // CURLOPT_ERRORBUFFER text to prove that the failed transfer used H2.
    //
    // CURLE_HTTP2_STREAM remains terminal: a stream-scoped failure alone does
    // not show that changing the connection protocol would avoid the failure.
    error.chain().any(|cause| {
        cause
            .downcast_ref::<curl::Error>()
            .is_some_and(|error| error.is_http2_error() || (used_http2 && error.is_send_error()))
    })
}

fn transfer_used_http2<H: Handler>(easy: &Easy2<H>) -> bool {
    negotiated_http_version_from_easy(easy) == Some(NegotiatedHttpVersion::Http2)
}

fn negotiated_http_version_from_easy<H: Handler>(easy: &Easy2<H>) -> Option<NegotiatedHttpVersion> {
    let mut version: c_long = 0;
    let result =
        unsafe { curl_sys::curl_easy_getinfo(easy.raw(), CURLINFO_HTTP_VERSION, &mut version) };
    if result != curl_sys::CURLE_OK {
        return None;
    }
    match version {
        value if value == c_long::from(curl_sys::CURL_HTTP_VERSION_1_0) => {
            Some(NegotiatedHttpVersion::Http10)
        }
        value if value == c_long::from(curl_sys::CURL_HTTP_VERSION_1_1) => {
            Some(NegotiatedHttpVersion::Http11)
        }
        value if value == c_long::from(curl_sys::CURL_HTTP_VERSION_2_0) => {
            Some(NegotiatedHttpVersion::Http2)
        }
        value if value == c_long::from(curl_sys::CURL_HTTP_VERSION_3) => {
            Some(NegotiatedHttpVersion::Http3)
        }
        _ => None,
    }
}

fn attach_cached_redirect_request(
    redirect_chain: &mut [RedirectInfo],
    config: &FetchConfig,
    request: &Request,
    request_url: &Url,
    cookie_header: Option<&str>,
) {
    if let Some(redirect) = redirect_chain.last_mut() {
        redirect.dispatched_request = Some(request.capture_dispatched_request(
            outgoing_request_headers_for_url(config, request, request_url, cookie_header),
        ));
    }
}

fn prepare_network_request_info(
    config: &FetchConfig,
    redirect_chain: &mut [RedirectInfo],
    request: &Request,
    outgoing_headers: crate::RequestHeaders,
    cookie_report: Option<&StoredCookieQueryReport>,
) -> Option<NetworkRequestExtraInfo> {
    let observe = matches!(
        request.network_observation,
        crate::NetworkObservationMode::Headers | crate::NetworkObservationMode::Full
    ) && matches!(request.url.scheme(), "http" | "https");
    if !observe && redirect_chain.is_empty() {
        return None;
    }
    let headers = finalized_request_headers(config, request, outgoing_headers);
    if let Some(previous) = redirect_chain.last_mut() {
        // Redirect handling needs the actual dispatched request independently
        // of whether the caller asked for an HTTP observation.
        if !observe {
            previous.dispatched_request = Some(request.capture_dispatched_request(headers));
            return None;
        }
        previous.dispatched_request = Some(request.capture_dispatched_request(headers.clone()));
    }
    let info = NetworkRequestExtraInfo {
        headers,
        cookie_report: cookie_report.cloned().unwrap_or_default(),
    };
    if let Some(previous) = redirect_chain.last_mut()
        && previous.source != crate::RedirectSource::ServiceWorker
    {
        previous.request_cookie_report = cookie_report.cloned();
        previous.request_extra_info = Some(info.clone());
    }
    Some(info)
}

fn network_response_extra_info(
    request_extra_info: NetworkRequestExtraInfo,
    status: u16,
    headers: Vec<(String, Vec<u8>)>,
    cookie_set_reports: Vec<moli_cookie_jar::StoredCookieSetReport>,
) -> NetworkResponseExtraInfo {
    NetworkResponseExtraInfo {
        request_extra_info,
        status,
        headers,
        cookie_set_reports,
    }
}

fn critical_client_hint_restart_redirect_info(
    url: Url,
    response_extra_info: Option<NetworkResponseExtraInfo>,
) -> RedirectInfo {
    RedirectInfo {
        source: crate::RedirectSource::Internal(
            crate::InternalRedirectKind::CriticalClientHintRestart,
        ),
        from_url: url.clone(),
        to_url: url.clone(),
        status: 307,
        headers: vec![("Location".to_owned(), url.to_string().into_bytes())],
        network_extra_info_available: false,
        request_extra_info: None,
        dispatched_request: None,
        response_extra_info,
        redirect_has_extra_info: false,
        request_cookie_report: None,
        cookie_set_reports: Vec::new(),
        from_cache: false,
        network_metadata: NegotiatedHttpVersion::Http11.into(),
    }
}

fn origin_key(request: &Request) -> Option<CurlOriginKey> {
    origin_key_for_url(&request.url)
}

fn origin_key_for_url(url: &Url) -> Option<CurlOriginKey> {
    Some(CurlOriginKey {
        scheme: url.scheme().to_owned(),
        host: url.host_str()?.to_owned(),
        port: url.port_or_known_default(),
    })
}

fn curl_runtime_config(config: &FetchConfig) -> CurlMultiRuntimeConfig {
    let max_active = NonZeroUsize::new(max_runtime_transfers(config))
        .expect("fetch runtime transfer count is non-zero");
    // Connection-pool limits are transport limits. They intentionally flow only
    // into curl's multi options, while `max_host_active` below remains an
    // optional scheduler cap for active transfers to one origin.
    let max_host_connections = config
        .effective_http_max_host_connections()
        .and_then(|value| NonZeroUsize::new(usize::from(value)));
    let max_host_active = config
        .http_max_host_open()
        .and_then(|value| NonZeroUsize::new(value.get() as usize));
    let max_total_connections = config
        .http_max_total_connections()
        .and_then(|value| NonZeroUsize::new(usize::from(value)));
    let max_concurrent_streams = config
        .http2_max_concurrent_streams()
        .and_then(|value| NonZeroUsize::new(usize::from(value)));
    CurlMultiRuntimeConfig {
        max_active,
        max_host_active,
        max_host_connections,
        max_total_connections,
        max_concurrent_streams,
        poll_interval: RUNTIME_POLL_INTERVAL,
        multiplex: true,
        thread_name: "lm-net-multi".to_owned(),
        ..CurlMultiRuntimeConfig::default()
    }
}

fn max_runtime_transfers(config: &FetchConfig) -> usize {
    config
        .http_max_concurrent()
        .map(NonZeroU32::get)
        .map(|count| count as usize)
        .unwrap_or_else(default_runtime_transfer_count)
}

fn default_runtime_transfer_count() -> usize {
    DEFAULT_RUNTIME_TRANSFERS
}

fn send_response(response_tx: RuntimeResponseTx, response: Result<CompletedBufferedResponse>) {
    response_tx.send(response);
}

fn take_failed_proxy_connect_response(
    easy: &mut Easy2<FetchTransferHandler>,
) -> Option<ProxyConnectResponse> {
    let connect_status = easy.http_connectcode().ok()?;
    easy.get_mut()
        .take_failed_proxy_connect_response(connect_status)
}

fn cache_only_miss_start(request: &Request, current_url: &Url) -> StreamingHtmlResponseStart {
    StreamingHtmlResponseStart {
        navigation_cache_body: None,
        body_backing: None,
        final_url: current_url.clone(),
        status: 504,
        status_text: Some("Gateway Timeout".to_owned()),
        headers: vec![
            ("content-length".to_owned(), b"0".to_vec()),
            ("cache-control".to_owned(), b"no-store".to_vec()),
        ],
        request_cookie_report: None,
        request_include_credentials: false,
        cookie_set_reports: Vec::new(),
        redirected: !request.redirect_chain.is_empty(),
        redirect_chain: request.redirect_chain.clone(),
        from_cache: false,
        // This is a local result, not a stored representation or a wire
        // response. Consumers must not invent transfer bytes or protocol data.
        cache_state: crate::ResponseCacheState::Local,
        preload_state: Default::default(),
        network_metadata: Default::default(),
        network_request_extra_info: None,
    }
}

fn complete_cache_only_html_miss(mut job: StreamingRuntimeJob) {
    let start = cache_only_miss_start(&job.request, &job.current_url);
    let (started_tx, body_tx) = if let Some(easy) = job.easy.as_mut() {
        easy.get_mut()
            .streaming_mut()
            .expect("HTML job requires an HTML collector")
            .take_response_channels()
    } else {
        (job.started_tx.take(), job.body_tx.take())
    };
    drop(body_tx);
    job.response_progress.commit();
    if let Some(started_tx) = started_tx {
        let _ = started_tx.send(Ok(start));
    }
    let _ = job.completion_tx.send(Ok(()));
}

fn complete_cache_only_raw_miss(mut job: StreamingRawRuntimeJob) {
    let start = cache_only_miss_start(&job.request, &job.current_url);
    let (started_tx, body_tx) = if let Some(easy) = job.easy.as_mut() {
        easy.get_mut()
            .raw_streaming_mut()
            .expect("raw job requires a raw collector")
            .take_response_channels()
    } else {
        (job.started_tx.take(), job.body_tx.take())
    };
    drop(body_tx);
    job.response_progress.commit();
    if let Some(started_tx) = started_tx {
        let _ = started_tx.send(Ok(start));
    }
    let _ = job.completion_tx.send(Ok(()));
}

fn proxy_connect_response_start(
    current_url: &Url,
    redirect_chain: &[RedirectInfo],
    request_include_credentials: bool,
    request_cookie_report: Option<StoredCookieQueryReport>,
    response: ProxyConnectResponse,
) -> StreamingHtmlResponseStart {
    StreamingHtmlResponseStart {
        navigation_cache_body: None,
        body_backing: None,
        final_url: current_url.clone(),
        status: response.status,
        status_text: Some(response.status_text),
        headers: response.headers,
        request_cookie_report,
        request_include_credentials,
        cookie_set_reports: Vec::new(),
        redirected: !redirect_chain.is_empty(),
        redirect_chain: redirect_chain.to_vec(),
        from_cache: false,
        cache_state: Default::default(),
        preload_state: Default::default(),
        network_metadata: Default::default(),
        network_request_extra_info: None,
    }
}

fn proxy_connect_raw_response(
    current_url: &Url,
    redirect_chain: &[RedirectInfo],
    request_include_credentials: bool,
    request_cookie_report: Option<StoredCookieQueryReport>,
    response: ProxyConnectResponse,
) -> RawResponse {
    RawResponse::from_head_and_body(
        proxy_connect_response_start(
            current_url,
            redirect_chain,
            request_include_credentials,
            request_cookie_report,
            response,
        )
        .into_head(),
        Vec::new(),
    )
}

fn complete_streaming_proxy_connect_response(
    job: StreamingRuntimeJob,
    mut easy: Easy2<FetchTransferHandler>,
    request_cookie_report: Option<StoredCookieQueryReport>,
    response: ProxyConnectResponse,
) {
    let start = proxy_connect_response_start(
        &job.current_url,
        &job.request.redirect_chain,
        job.request.allows_credentials_for_url(&job.current_url),
        request_cookie_report,
        response,
    );
    let (started_tx, body_tx) = easy
        .get_mut()
        .streaming_mut()
        .expect("proxy CONNECT streaming response should use streaming collector")
        .take_response_channels();
    drop(body_tx);
    job.response_progress.commit();
    if let Some(started_tx) = started_tx {
        let _ = started_tx.send(Ok(start));
    }
    let _ = job.completion_tx.send(Ok(()));
}

fn complete_raw_streaming_proxy_connect_response(
    job: StreamingRawRuntimeJob,
    mut easy: Easy2<FetchTransferHandler>,
    request_cookie_report: Option<StoredCookieQueryReport>,
    response: ProxyConnectResponse,
) {
    let start = proxy_connect_response_start(
        &job.current_url,
        &job.request.redirect_chain,
        job.request.allows_credentials_for_url(&job.current_url),
        request_cookie_report,
        response,
    );
    let (started_tx, body_tx) = easy
        .get_mut()
        .raw_streaming_mut()
        .expect("proxy CONNECT raw response should use raw streaming collector")
        .take_response_channels();
    drop(body_tx);
    job.response_progress.commit();
    if let Some(started_tx) = started_tx {
        let _ = started_tx.send(Ok(start));
    }
    let _ = job.completion_tx.send(Ok(()));
}

fn collect_buffered_response(
    easy: &mut Easy2<FetchTransferHandler>,
    request_url: &Url,
) -> Result<(RawResponse, RequestTransferMetrics)> {
    let status = easy
        .response_code()
        .context("failed to read curl response code")? as u16;
    let final_url_text = easy
        .effective_url()?
        .unwrap_or(request_url.as_str())
        .to_owned();
    let final_url = Url::parse(&final_url_text)
        .with_context(|| anyhow!("failed to parse final response url `{final_url_text}`"))?;
    let negotiated_http_version = negotiated_http_version_from_easy(easy);
    let collector = easy
        .get_ref()
        .buffered()
        .ok_or_else(|| anyhow!("curl runtime returned non-buffered easy for buffered request"))?;
    let status_text = collector.status_text().map(str::to_owned);
    let headers = collector.headers().to_vec();
    let body = collector.body().to_vec();
    let transfer_metrics = transfer_metrics_from_easy(easy, &headers, easy.get_ref().curl_timing());

    Ok((
        RawResponse::from_head_and_body(
            ResponseHead {
                status_text,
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
                network_metadata: crate::NetworkResponseMetadata {
                    negotiated_http_version,
                    connection: collector.network_metadata.connection.clone(),
                },
            },
            body,
        ),
        transfer_metrics,
    ))
}

fn fail_streaming_job(job: StreamingRuntimeJob, error: anyhow::Error) {
    fail_streaming_job_with_easy(job, None, error);
}

fn fail_streaming_job_with_easy(
    mut job: StreamingRuntimeJob,
    easy: Option<Easy2<FetchTransferHandler>>,
    error: anyhow::Error,
) {
    let mut easy = easy.or_else(|| job.easy.take());
    // Cancellation may stop curl by returning zero from a write callback,
    // which curl reports as a write error rather than an aborted callback.
    // Keep the explicit cancellation cause and the original transport error.
    let error = if job.cancel_handle.is_cancelled() {
        error.context(crate::FetchCancelled)
    } else {
        error
    };
    let error = network_fetch_failure_for_request(&job.request, &job.current_url, error);
    job.response_progress.commit();
    if let Some(easy) = easy.as_mut()
        && let Some(streaming) = easy.get_mut().streaming_mut()
    {
        if streaming.started() {
            streaming.abort_started_body();
        } else {
            streaming.fail(error);
            let _ = job.completion_tx.send(Err(anyhow!(
                "streaming html request failed before response start"
            )));
            return;
        }
    } else if let Some(started_tx) = job.started_tx {
        let _ = started_tx.send(Err(error));
        let _ = job.completion_tx.send(Err(anyhow!(
            "streaming html request failed before response start"
        )));
        return;
    }

    let _ = job.completion_tx.send(Err(error));
}

fn fail_raw_streaming_job(job: StreamingRawRuntimeJob, error: anyhow::Error) {
    fail_raw_streaming_job_with_easy(job, None, error);
}

fn fail_raw_streaming_job_with_easy(
    job: StreamingRawRuntimeJob,
    mut easy: Option<Easy2<FetchTransferHandler>>,
    error: anyhow::Error,
) {
    // Cancellation may stop curl by returning zero from a write callback,
    // which curl reports as a write error rather than an aborted callback.
    // Keep the explicit cancellation cause and the original transport error.
    let error = if job.cancel_handle.is_cancelled() {
        error.context(crate::FetchCancelled)
    } else {
        error
    };
    let error = network_fetch_failure_for_request(&job.request, &job.current_url, error);
    job.response_progress.commit();
    if let Some(easy) = easy.as_mut()
        && let Some(streaming) = easy.get_mut().raw_streaming_mut()
    {
        if streaming.started() {
            streaming.abort_started_body();
        } else {
            streaming.fail(error);
            let _ = job.completion_tx.send(Err(anyhow!(
                "streaming raw request failed before response start"
            )));
            return;
        }
    } else if let Some(started_tx) = job.started_tx {
        let _ = started_tx.send(Err(error));
        let _ = job.completion_tx.send(Err(anyhow!(
            "streaming raw request failed before response start"
        )));
        return;
    }

    let _ = job.completion_tx.send(Err(error));
}

fn network_fetch_failure_for_request(
    request: &Request,
    current_url: &Url,
    error: anyhow::Error,
) -> anyhow::Error {
    if error.is::<NetworkFetchFailureContext>() {
        return error;
    }
    let journal = match request.network_observation_recorder() {
        Some(recorder) => recorder.snapshot(),
        None if request.network_observation == crate::NetworkObservationMode::ErrorsOnly => {
            Default::default()
        }
        None => return error,
    };
    NetworkFetchFailureContext::attach_with_request_context(
        error,
        journal,
        NetworkFetchFailureRequestContext::new(
            current_url.clone(),
            request.method.clone(),
            request.body.clone(),
            request.request_headers.clone(),
            request.redirect_chain.clone(),
        ),
    )
}

#[cfg(test)]
mod response_timing_tests;

#[cfg(test)]
mod request_timing_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ScriptFetchRequestMetadata;
    use crate::client_hints::ClientHintResponsePolicy;
    use moli_cookie_jar::new_shared_browser_cookie_store;
    use moli_curl::CurlTransferId;

    fn ready_completion(
        owner: &RuntimeOwner,
        callback: impl FnOnce(Result<Response>) + Send + 'static,
    ) -> RuntimeCurlCompletion {
        let request = Request::get("http://monitor.test/completion").unwrap();
        let response_policy = ClientHintResponsePolicy::for_intercepted_response(
            &owner.client_hint_preferences,
            &request,
        );
        let job = RuntimeJob::new(
            request,
            RuntimeResponseTx::TextCallback(Box::new(callback)),
            FetchCancelHandle::new(),
        );
        CurlMultiCompletion {
            transfer_id: CurlTransferId::from_token(1).unwrap(),
            easy: None,
            dns_timing: None,
            context: ActiveTransferContext::Buffered(Box::new(ActiveBufferedTransferContext {
                job,
                request_cookie_report: None,
                request_extra_info: None,
                response_policy,
            })),
            result: Err(anyhow!("synthetic completion between command batches")),
        }
    }

    #[test]
    fn completions_are_processed_between_bounded_command_batches() {
        let (mut owner, handle) = FetchRuntimeOwner::prepare_runtime(
            &FetchConfig::default(),
            new_shared_browser_cookie_store(),
            Default::default(),
            Default::default(),
            Default::default(),
        )
        .unwrap();
        let (completion_tx, completion_rx) = crossbeam_channel::unbounded();
        owner.curl_completion_rx = completion_rx;
        let commands = owner.request_rx.clone();
        let (monitor_tx, mut monitor_rx) = oneshot::channel();
        let stop = handle.clone();
        completion_tx
            .send(ready_completion(&owner, move |result| {
                monitor_tx.send((commands.len(), result)).unwrap();
                stop.request_shutdown();
            }))
            .unwrap();

        // Pre-cancel so no transfer needs to finish on a timer.
        let request = Request::get("http://queued.test/").unwrap();
        for _ in 0..200 {
            let cancel = FetchCancelHandle::new();
            cancel.cancel();
            drop(handle.submit_with_cancel(request.clone(), cancel).unwrap());
        }
        owner.run();

        let (pending, result) = monitor_rx.try_recv().expect("ready completion delivered");
        assert!(
            (1..200).contains(&pending),
            "{pending} pending at completion"
        );
        assert_eq!(
            result.unwrap_err().to_string(),
            "synthetic completion between command batches"
        );
    }

    #[test]
    fn commands_are_processed_between_bounded_completion_batches() {
        let (mut owner, handle) = FetchRuntimeOwner::prepare_runtime(
            &FetchConfig::default(),
            new_shared_browser_cookie_store(),
            Default::default(),
            Default::default(),
            Default::default(),
        )
        .unwrap();
        let (completion_tx, completion_rx) = crossbeam_channel::unbounded();
        owner.curl_completion_rx = completion_rx;
        let completions = owner.curl_completion_rx.clone();
        let (monitor_tx, mut monitor_rx) = oneshot::channel();
        // Submit from the first completion. The request must run while other
        // completions are still ready, even if the native producer exits.
        completion_tx
            .send(ready_completion(&owner, move |_| {
                let cancel = FetchCancelHandle::new();
                cancel.cancel();
                handle
                    .submit_with_cancel_callback(
                        Request::get("http://queued.test/").unwrap(),
                        cancel,
                        Box::new(move |result| {
                            monitor_tx.send((completions.len(), result)).unwrap();
                        }),
                    )
                    .map_err(|(_, error)| error)
                    .unwrap();
            }))
            .unwrap();
        for _ in 1..200 {
            completion_tx
                .send(ready_completion(&owner, |_| {}))
                .unwrap();
        }
        drop(completion_tx);
        owner.run();

        let (pending, result) = monitor_rx.try_recv().expect("queued request processed");
        assert!(pending > 0, "completion backlog starved the request");
        assert!(result.unwrap_err().is::<crate::FetchCancelled>());
    }

    #[test]
    fn callbacks_racing_shutdown_receive_a_result_or_return_to_the_caller() {
        let owner =
            FetchRuntimeOwner::new(&FetchConfig::default(), new_shared_browser_cookie_store());
        let start = std::sync::Barrier::new(5);
        thread::scope(|scope| {
            let submitters: Vec<_> = (0..4)
                .map(|_| {
                    let handle = owner.handle();
                    let start = &start;
                    scope.spawn(move || {
                        let request = Request::get("http://queued.test/").unwrap();
                        let cancel = FetchCancelHandle::new();
                        cancel.cancel();
                        let (tx, rx) = oneshot::channel();
                        start.wait();
                        if let Err((callback, error)) = handle.submit_with_cancel_callback(
                            request,
                            cancel,
                            Box::new(move |result| tx.send(result).unwrap()),
                        ) {
                            // The caller retains the callback if admission lost the race.
                            callback(Err(error));
                        }
                        rx
                    })
                })
                .collect();
            start.wait();
            assert!(owner.shutdown().is_clean());
            for submitter in submitters {
                let mut rx = submitter.join().unwrap();
                let error = rx
                    .try_recv()
                    .expect("callback must be delivered")
                    .unwrap_err();
                assert!(
                    error.is::<crate::FetchCancelled>()
                        || error.to_string().contains("shutting down"),
                    "{error:#}"
                );
            }
        });
    }

    #[test]
    fn shutdown_replies_to_all_admitted_requests_beyond_the_batch_limit() {
        let (owner, handle) = FetchRuntimeOwner::prepare_runtime(
            &FetchConfig::default(),
            new_shared_browser_cookie_store(),
            Default::default(),
            Default::default(),
            Default::default(),
        )
        .unwrap();
        let request = Request::get("http://queued.test/").unwrap();
        let pending: Vec<_> = (0..200)
            .map(|_| handle.submit(request.clone()).unwrap())
            .collect();
        let html = handle.submit_html_stream(request.clone()).unwrap();
        let raw = handle
            .submit_raw_stream(request.clone(), FetchCancelHandle::new())
            .unwrap();

        handle.request_shutdown();
        assert!(handle.submit(request.clone()).is_err());
        assert!(handle.submit_html_stream(request.clone()).is_err());
        assert!(
            handle
                .submit_raw_stream(request, FetchCancelHandle::new())
                .is_err()
        );
        owner.run();

        for mut response in pending {
            let error = response
                .try_recv()
                .expect("every admitted request gets a reply")
                .unwrap_err();
            assert!(error.to_string().contains("shutting down"), "{error:#}");
        }
        for mut started in [html.started_rx, raw.started_rx] {
            let error = started
                .try_recv()
                .expect("stream receives a terminal result")
                .unwrap_err();
            assert!(error.to_string().contains("shutting down"), "{error:#}");
        }
        for mut completion in [html.completion_rx, raw.completion_rx] {
            assert!(completion.try_recv().expect("stream completed").is_err());
        }
    }

    #[tokio::test]
    async fn cached_raw_response_cancels_with_an_unread_full_queue() -> Result<()> {
        let path =
            std::env::temp_dir().join(format!("moli-full-cached-body-{}", std::process::id()));
        std::fs::write(&path, vec![b'x'; CACHED_BODY_QUEUE_BYTES + 1])?;
        let url = "https://example.test/cached";
        let cached = CachedStreamingResponseLookup {
            key: "cache-key".into(),
            metadata: moli_http_cache::HttpCacheEntryMetadata::new(
                url.into(),
                url.into(),
                200,
                Vec::new(),
                0,
                None,
                Vec::new(),
            ),
            final_url: url.into(),
            status: 200,
            headers: Vec::new(),
            body: std::io::BufReader::new(std::fs::File::open(&path)?),
            needs_validation: false,
            cache_state: crate::ResponseCacheState::Local,
            body_sizes: crate::FetchResponseBodySizes {
                encoded: 65_536,
                decoded: 65_536,
            },
        };
        let (started_tx, started_rx) = oneshot::channel();
        let (body_tx, body_rx) = mpsc::channel(32);
        let (completion_tx, completion_rx) = oneshot::channel();
        let cancel = FetchCancelHandle::new();
        let job = StreamingRawRuntimeJob::new(
            Request::get(url)?,
            started_tx,
            body_tx,
            completion_tx,
            cancel.clone(),
        );
        complete_cached_streaming_raw_job(job, cached, None, Default::default(), None);
        let started = started_rx.await??;
        assert!(started.from_cache);
        tokio::time::timeout(Duration::from_secs(2), async {
            while body_rx.len() < CACHED_BODY_QUEUE_BYTES / CACHED_BODY_READ_BYTES {
                tokio::task::yield_now().await;
            }
        })
        .await
        .context("the cached producer should fill the queue")?;

        cancel.cancel();
        let error = tokio::time::timeout(Duration::from_secs(2), completion_rx)
            .await
            .context("cancellation must end the producer without draining the queue")??
            .expect_err("the cached response was cancelled");
        assert!(error.is::<crate::FetchCancelled>());
        assert_eq!(
            body_rx.len() * CACHED_BODY_READ_BYTES,
            CACHED_BODY_QUEUE_BYTES
        );
        drop(started);
        std::fs::remove_file(path)?;
        Ok(())
    }

    fn request_with_priority(fetch_priority: Option<crate::FetchPriorityHint>) -> Request {
        let metadata = fetch_priority.map(|priority| ScriptFetchRequestMetadata {
            fetch_priority: Some(priority),
            ..ScriptFetchRequestMetadata::default()
        });
        let request = Request::new("GET", "https://example.test/script.js", None, Vec::new())
            .expect("test request should parse");
        match metadata {
            Some(metadata) => request.with_script_fetch_metadata(metadata),
            None => request,
        }
    }

    #[test]
    fn plaintext_http_ignores_missing_ca_file() {
        let missing_ca = std::env::temp_dir()
            .join(format!("moli-fetch-missing-ca-{}", std::process::id()))
            .join("missing.pem");
        assert!(!missing_ca.exists());
        let mut config = FetchConfig::default();
        config.set_tls_credentials(Some(missing_ca), None, None, None);
        let request = Request::get("http://example.test/").unwrap();
        let mut easy = Easy2::new(FetchTransferHandler::new_buffered(ResponseCollector::new(
            None,
        )));

        config.set_http_proxy(Some(String::new()));
        let connection = resolve_http_connection(&config, &request.url).unwrap();
        configure_http_easy(
            &mut easy,
            &config,
            &connection,
            &request,
            &request.url,
            None,
            RequestHttpVersion::Http1Only,
            None,
        )
        .expect("plain HTTP should ignore the TLS CA file");
    }

    #[test]
    fn http2_fallback_policy_only_replays_safe_initial_attempts() {
        let http2_error = anyhow::Error::new(curl::Error::new(curl_sys::CURLE_HTTP2))
            .context("curl request failed");
        let send_error = anyhow::Error::new(curl::Error::new(curl_sys::CURLE_SEND_ERROR));
        let get = Request::new("GET", "https://example.test/", None, Vec::new()).unwrap();
        let head = Request::new("head", "https://example.test/", None, Vec::new()).unwrap();
        let post = Request::new("POST", "https://example.test/", None, Vec::new()).unwrap();

        assert!(should_retry_http2_failure_over_http1(
            &get,
            RequestHttpVersion::PreferHttp2,
            false,
            &http2_error
        ));
        assert!(should_retry_http2_failure_over_http1(
            &head,
            RequestHttpVersion::PreferHttp2,
            false,
            &http2_error
        ));
        assert!(!should_retry_http2_failure_over_http1(
            &post,
            RequestHttpVersion::PreferHttp2,
            false,
            &http2_error
        ));
        assert!(!should_retry_http2_failure_over_http1(
            &get,
            RequestHttpVersion::Http1Only,
            false,
            &http2_error
        ));
        assert!(should_retry_http2_failure_over_http1(
            &get,
            RequestHttpVersion::PreferHttp2,
            true,
            &send_error
        ));
        assert!(!should_retry_http2_failure_over_http1(
            &post,
            RequestHttpVersion::PreferHttp2,
            true,
            &send_error
        ));
        assert!(!should_retry_http2_failure_over_http1(
            &get,
            RequestHttpVersion::PreferHttp2,
            false,
            &send_error
        ));

        let stream_error = anyhow::Error::new(curl::Error::new(curl_sys::CURLE_HTTP2_STREAM));
        assert!(!should_retry_http2_failure_over_http1(
            &get,
            RequestHttpVersion::PreferHttp2,
            true,
            &stream_error
        ));
    }

    #[test]
    fn empty_http_navigation_upgrade_policy_is_narrow() -> Result<()> {
        let empty_reply = anyhow::Error::new(curl::Error::new(curl_sys::CURLE_GOT_NOTHING))
            .context("curl request failed");
        let other_error = anyhow::Error::new(curl::Error::new(curl_sys::CURLE_RECV_ERROR));
        let get = Request::get("http://www.example.org/path")?;
        let head = Request::new("HEAD", "http://www.example.org/path", None, Vec::new())?
            .with_request_mode(crate::RequestMode::Navigate)
            .with_top_level_navigation_cookie_context();
        let post = Request::new("POST", "http://www.example.org/path", None, Vec::new())?
            .with_request_mode(crate::RequestMode::Navigate)
            .with_top_level_navigation_cookie_context();
        let subresource = Request::new("GET", "http://www.example.org/path", None, Vec::new())?;

        assert_eq!(
            get.https_upgrade_after_empty_response(&empty_reply)
                .as_ref()
                .map(|hop| hop.to_url.as_str()),
            Some("https://www.example.org/path")
        );
        assert!(
            head.https_upgrade_after_empty_response(&empty_reply)
                .is_some()
        );
        assert!(
            post.https_upgrade_after_empty_response(&empty_reply)
                .is_none()
        );
        assert!(
            subresource
                .https_upgrade_after_empty_response(&empty_reply)
                .is_none()
        );
        assert!(
            get.https_upgrade_after_empty_response(&other_error)
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn https_upgrade_uses_navigation_context_instead_of_cookie_scope() -> Result<()> {
        let initiator = Url::parse("https://www.example.org/login")?;
        let request = Request::new("GET", "http://www.example.org/home", None, Vec::new())?
            .with_initiator_url(&initiator)
            .with_top_level_navigation_cookie_context();
        assert!(request.same_host_https_upgrade().is_none());
        let navigation = request.with_request_mode(crate::RequestMode::Navigate);
        assert!(
            navigation
                .clone()
                .with_subframe_context(true)
                .same_host_https_upgrade()
                .is_none()
        );
        assert!(
            navigation
                .with_subframe_navigation_cookie_context()
                .same_host_https_upgrade()
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn empty_http_navigation_upgrade_rejects_non_public_hosts() {
        let empty_reply = anyhow::Error::new(curl::Error::new(curl_sys::CURLE_GOT_NOTHING));
        for url in [
            "http://localhost/path",
            "http://127.0.0.1/path",
            "http://host.test/path",
            "http://host.invalid/path",
            "http://host.example/path",
            "http://host.local/path",
            "http://app.internal/path",
            "http://intranet/path",
            "https://www.example.org/path",
        ] {
            let request = Request::get(url).unwrap();
            assert!(
                request
                    .https_upgrade_after_empty_response(&empty_reply)
                    .is_none(),
                "unexpected HTTPS upgrade for {url}"
            );
        }
    }

    #[test]
    fn same_host_login_return_keeps_the_secure_cookie_on_the_https_hop() -> Result<()> {
        let login = Url::parse("https://www.example.org/login")?;
        let mut request = Request::get("http://www.example.org/home")?.with_initiator_url(&login);
        let store = moli_cookie_jar::new_shared_browser_cookie_store();
        store.lock().unwrap().store_response_headers(
            &login,
            &[(
                "Set-Cookie".to_owned(),
                b"sid=authenticated; Secure; HttpOnly; SameSite=Lax; Path=/".to_vec(),
            )],
        );
        let report = cookie_access_report_for_request(
            &store,
            &request.url,
            request.network_cookie_context(),
        )?;
        assert!(cookie_header_from_report(report.as_ref()).is_none());

        let upgrade = request
            .same_host_https_upgrade()
            .expect("same-host upgrade");
        request.follow_redirect(upgrade)?;

        assert_eq!(request.url.as_str(), "https://www.example.org/home");
        let report = cookie_access_report_for_request(
            &store,
            &request.url,
            request.network_cookie_context(),
        )?;
        assert_eq!(
            cookie_header_from_report(report.as_ref()).as_deref(),
            Some("sid=authenticated")
        );
        let [hop] = request.redirect_chain() else {
            panic!("expected an internal HTTPS upgrade");
        };
        assert_eq!(
            hop.source,
            crate::RedirectSource::Internal(crate::InternalRedirectKind::HttpsUpgrade)
        );
        assert_eq!(hop.status, 307);
        assert_eq!(hop.from_url.as_str(), "http://www.example.org/home");
        assert_eq!(hop.to_url, request.url);
        Ok(())
    }

    #[test]
    fn https_login_redirect_upgrades_the_return_url_only_once() -> Result<()> {
        let login = Url::parse("https://www.example.org/login")?;
        let home = Url::parse("http://www.example.org/home")?;
        let mut request = Request::get(home.as_str())?.with_initiator_url(&login);
        let mut upgrade = request
            .same_host_https_upgrade()
            .expect("same-host upgrade");
        upgrade.headers.clear();
        request.follow_redirect(upgrade.clone())?;

        let mut repeated = upgrade;
        repeated.source = crate::RedirectSource::Network;
        repeated.status = 302;
        repeated.from_url = request.url.clone();
        repeated.to_url = home.clone();
        repeated.to_url.set_fragment(Some("fragment"));
        request.follow_redirect(repeated)?;

        let empty_reply = anyhow::Error::new(curl::Error::new(curl_sys::CURLE_GOT_NOTHING));
        assert_eq!(request.url.scheme(), "http");
        assert!(request.same_host_https_upgrade().is_none());
        assert!(
            request
                .https_upgrade_after_empty_response(&empty_reply)
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn https_upgrade_fallback_excludes_certificate_errors_and_explicit_https() -> Result<()> {
        let login = Url::parse("https://www.example.org/login")?;
        let home = Url::parse("http://www.example.org/home")?;
        let mut request = Request::get(home.as_str())?.with_initiator_url(&login);
        let upgrade = request
            .same_host_https_upgrade()
            .expect("same-host upgrade");
        request.follow_redirect(upgrade)?;

        let no_response = anyhow::Error::new(curl::Error::new(curl_sys::CURLE_GOT_NOTHING));
        let certificate_error =
            anyhow::Error::new(curl::Error::new(curl_sys::CURLE_PEER_FAILED_VERIFICATION));
        let timeout = anyhow::Error::new(curl::Error::new(curl_sys::CURLE_OPERATION_TIMEDOUT));
        assert!(
            request
                .https_upgrade_fallback(&home, &certificate_error)
                .is_none()
        );
        assert!(request.https_upgrade_fallback(&home, &timeout).is_none());
        let explicit = Request::get(request.url.as_str())?;
        assert!(
            explicit
                .https_upgrade_fallback(&home, &no_response)
                .is_none()
        );
        let fallback = request
            .https_upgrade_fallback(&home, &no_response)
            .expect("opportunistic upgrade can fall back");
        request.follow_redirect(fallback)?;
        assert_eq!(request.url, home);
        assert!(request.same_host_https_upgrade().is_none());
        assert!(
            request
                .https_upgrade_after_empty_response(&no_response)
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn script_fetch_priority_maps_to_scheduler_rank() {
        assert!(
            request_fetch_priority_rank(&request_with_priority(Some(
                crate::FetchPriorityHint::High
            ))) == request_fetch_priority_rank(&request_with_priority(None))
        );
        assert!(
            request_fetch_priority_rank(&request_with_priority(None))
                > request_fetch_priority_rank(&request_with_priority(Some(
                    crate::FetchPriorityHint::Low
                )))
        );
    }

    #[test]
    fn internal_script_scheduler_priority_can_promote_author_low_hint() {
        let request = Request::new("GET", "https://example.test/script.js", None, Vec::new())
            .expect("test request should parse")
            .with_script_fetch_metadata(ScriptFetchRequestMetadata {
                fetch_priority: Some(crate::FetchPriorityHint::Low),
                scheduler_priority: Some(crate::ScriptFetchSchedulerPriority::High),
                ..ScriptFetchRequestMetadata::default()
            });

        assert_eq!(
            request_fetch_load_priority(&request),
            crate::ResourceLoadPriority::High,
            "DCL-critical internal priority should not be lowered by an author hint"
        );
    }

    #[test]
    fn chromium_resource_types_map_to_load_priority() {
        let stylesheet = Request::new("GET", "https://example.test/app.css", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::CssStyleSheet)
            .with_browser_request_metadata(crate::BrowserRequestMetadata::Style);
        let font = Request::new("GET", "https://example.test/font.woff2", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::Font);
        let font_preload = Request::new("GET", "https://example.test/font.woff2", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::Font)
            .with_link_preload();
        let fetch = Request::new("GET", "https://example.test/data.json", None, Vec::new())
            .expect("test request should parse")
            .with_browser_request_metadata(crate::BrowserRequestMetadata::Fetch);
        let raw = Request::new("GET", "https://example.test/data.json", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::Raw);
        let script = Request::new("GET", "https://example.test/app.js", None, Vec::new())
            .expect("test request should parse")
            .with_script_fetch_metadata(ScriptFetchRequestMetadata::default());
        let async_script = Request::new("GET", "https://example.test/async.js", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::ClassicAsyncOrDeferScript);
        let late_preload_script =
            Request::new("GET", "https://example.test/late.js", None, Vec::new())
                .expect("test request should parse")
                .with_resource_type(crate::RequestResourceType::LatePreloadScript);
        let late_preload_stylesheet =
            Request::new("GET", "https://example.test/late.css", None, Vec::new())
                .expect("test request should parse")
                .with_resource_type(crate::RequestResourceType::LatePreloadCssStyleSheet);
        let beacon = Request::new("POST", "https://example.test/beacon", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::Beacon);
        let ping = Request::new("POST", "https://example.test/ping", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::Ping);
        let csp_report = Request::new("POST", "https://example.test/csp-report", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::CspReport);
        let link_prefetch = Request::new("GET", "https://example.test/next.html", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::LinkPrefetch);
        let dictionary = Request::new("GET", "https://example.test/dict.bin", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::Dictionary)
            .with_browser_request_metadata(crate::BrowserRequestMetadata::Dictionary);

        assert_eq!(
            request_fetch_load_priority(&stylesheet),
            crate::ResourceLoadPriority::VeryHigh
        );
        assert_eq!(
            request_fetch_load_priority(&font),
            crate::ResourceLoadPriority::VeryHigh
        );
        assert_eq!(
            request_fetch_load_priority(&font_preload),
            crate::ResourceLoadPriority::High,
            "Chromium lowers link-preloaded fonts below critical CSS/scripts"
        );
        assert_eq!(
            request_fetch_load_priority(&fetch),
            crate::ResourceLoadPriority::High
        );
        assert_eq!(
            request_fetch_load_priority(&raw),
            crate::ResourceLoadPriority::High
        );
        assert_eq!(
            request_fetch_load_priority(&script),
            crate::ResourceLoadPriority::High
        );
        assert_eq!(
            request_fetch_load_priority(&async_script),
            crate::ResourceLoadPriority::Low
        );
        assert_eq!(
            request_fetch_load_priority(&late_preload_script),
            crate::ResourceLoadPriority::Medium
        );
        assert_eq!(
            request_fetch_load_priority(&late_preload_stylesheet),
            crate::ResourceLoadPriority::Medium,
            "Chromium lowers late in-document preload-scanner stylesheets"
        );
        assert_eq!(
            request_fetch_load_priority(&beacon),
            crate::ResourceLoadPriority::VeryLow,
            "Chromium lowers beacon request contexts"
        );
        assert_eq!(
            request_fetch_load_priority(&ping),
            crate::ResourceLoadPriority::VeryLow,
            "Chromium lowers ping request contexts"
        );
        assert_eq!(
            request_fetch_load_priority(&csp_report),
            crate::ResourceLoadPriority::VeryLow,
            "Chromium lowers CSP report request contexts"
        );
        assert_eq!(
            request_fetch_load_priority(&link_prefetch),
            crate::ResourceLoadPriority::VeryLow,
            "Chromium lowers link prefetch requests"
        );
        assert_eq!(
            request_fetch_load_priority(&dictionary),
            crate::ResourceLoadPriority::VeryLow,
            "Chromium lowers compression dictionary requests"
        );
    }

    #[test]
    fn fetch_priority_hints_apply_to_non_script_resources() {
        let boosted_image = Request::new("GET", "https://example.test/image.png", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::Image)
            .with_fetch_priority_hint(Some(crate::FetchPriorityHint::High));
        let demoted_stylesheet =
            Request::new("GET", "https://example.test/app.css", None, Vec::new())
                .expect("test request should parse")
                .with_resource_type(crate::RequestResourceType::CssStyleSheet)
                .with_fetch_priority_hint(Some(crate::FetchPriorityHint::Low));

        assert_eq!(
            request_fetch_load_priority(&boosted_image),
            crate::ResourceLoadPriority::High,
            "Chromium treats fetchpriority as a generic ResourceRequest hint"
        );
        assert_eq!(
            request_fetch_load_priority(&demoted_stylesheet),
            crate::ResourceLoadPriority::High,
            "Chromium only lowers critical CSS from VeryHigh to High for low hints"
        );
    }

    #[test]
    fn in_document_image_boost_matches_chromium_first_n_auto_rule() {
        let auto_image = Request::new("GET", "https://example.test/hero.png", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::Image)
            .with_in_document_image_priority_boost(true);
        let explicit_auto_image =
            Request::new("GET", "https://example.test/auto.png", None, Vec::new())
                .expect("test request should parse")
                .with_resource_type(crate::RequestResourceType::Image)
                .with_fetch_priority_hint(Some(crate::FetchPriorityHint::Auto))
                .with_in_document_image_priority_boost(true);
        let low_image = Request::new("GET", "https://example.test/low.png", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::Image)
            .with_fetch_priority_hint(Some(crate::FetchPriorityHint::Low))
            .with_in_document_image_priority_boost(true);
        let high_image = Request::new("GET", "https://example.test/high.png", None, Vec::new())
            .expect("test request should parse")
            .with_resource_type(crate::RequestResourceType::Image)
            .with_fetch_priority_hint(Some(crate::FetchPriorityHint::High))
            .with_in_document_image_priority_boost(true);

        assert_eq!(
            request_fetch_load_priority(&auto_image),
            crate::ResourceLoadPriority::Medium,
            "Chromium boosts first-N in-document non-small auto-priority images"
        );
        assert_eq!(
            request_fetch_load_priority(&explicit_auto_image),
            crate::ResourceLoadPriority::Medium
        );
        assert_eq!(
            request_fetch_load_priority(&low_image),
            crate::ResourceLoadPriority::Low,
            "explicit low priority disables the first-N auto image boost"
        );
        assert_eq!(
            request_fetch_load_priority(&high_image),
            crate::ResourceLoadPriority::High,
            "explicit high priority already outranks the first-N image boost"
        );
    }

    #[test]
    fn subframe_context_deprioritizes_after_resource_and_author_priority() {
        let subframe_fetch =
            Request::new("GET", "https://example.test/data.json", None, Vec::new())
                .expect("test request should parse")
                .with_browser_request_metadata(crate::BrowserRequestMetadata::Fetch)
                .with_subframe_context(true);
        let subframe_boosted_image =
            Request::new("GET", "https://example.test/hero.png", None, Vec::new())
                .expect("test request should parse")
                .with_resource_type(crate::RequestResourceType::Image)
                .with_fetch_priority_hint(Some(crate::FetchPriorityHint::High))
                .with_subframe_context(true);
        let subframe_image =
            Request::new("GET", "https://example.test/thumb.png", None, Vec::new())
                .expect("test request should parse")
                .with_resource_type(crate::RequestResourceType::Image)
                .with_subframe_context(true);

        assert_eq!(
            request_fetch_load_priority(&subframe_fetch),
            crate::ResourceLoadPriority::Low,
            "Chromium lowers high-priority child-frame resources to low"
        );
        assert_eq!(
            request_fetch_load_priority(&subframe_boosted_image),
            crate::ResourceLoadPriority::Low,
            "subframe deprioritization runs after author priority hints"
        );
        assert_eq!(
            request_fetch_load_priority(&subframe_image),
            crate::ResourceLoadPriority::VeryLow,
            "delayable child-frame resources map to Moli's lowest priority"
        );
    }

    #[test]
    fn default_transfer_count_is_network_oriented_not_cpu_bound() {
        assert_eq!(default_runtime_transfer_count(), 256);
    }

    #[test]
    fn http_max_concurrent_only_sets_runtime_active_transfers() {
        let mut config = FetchConfig::default();
        config.set_connection_limits(NonZeroU32::new(8), None, None);

        let runtime_config = curl_runtime_config(&config);

        assert_eq!(runtime_config.max_active.get(), 8);
        assert_eq!(runtime_config.max_host_active, None);
        assert_eq!(
            runtime_config.max_host_connections.map(NonZeroUsize::get),
            Some(usize::from(FetchConfig::DEFAULT_HTTP_MAX_HOST_CONNECTIONS))
        );
        assert_eq!(runtime_config.max_total_connections, None);
        assert_eq!(runtime_config.max_concurrent_streams, None);
    }

    #[test]
    fn http_max_host_open_only_sets_host_active_cap() {
        let mut config = FetchConfig::default();
        config.set_connection_limits(None, NonZeroU32::new(3), None);

        let runtime_config = curl_runtime_config(&config);

        assert_eq!(
            runtime_config.max_host_active.map(NonZeroUsize::get),
            Some(3)
        );
        assert_eq!(
            runtime_config.max_host_connections.map(NonZeroUsize::get),
            Some(usize::from(FetchConfig::DEFAULT_HTTP_MAX_HOST_CONNECTIONS))
        );
    }

    #[test]
    fn explicit_transport_limits_configure_curl_connections_and_h2_streams() {
        let mut config = FetchConfig::default();
        config.set_connection_limits(NonZeroU32::new(8), None, None);
        config.set_transport_connection_limits(Some(3), Some(64), Some(100));

        let runtime_config = curl_runtime_config(&config);

        assert_eq!(runtime_config.max_active.get(), 8);
        assert_eq!(runtime_config.max_host_active, None);
        assert_eq!(
            runtime_config.max_host_connections.map(NonZeroUsize::get),
            Some(3)
        );
        assert_eq!(
            runtime_config.max_total_connections.map(NonZeroUsize::get),
            Some(64)
        );
        assert_eq!(
            runtime_config.max_concurrent_streams.map(NonZeroUsize::get),
            Some(100)
        );
    }

    #[tokio::test]
    async fn failing_started_streaming_job_closes_body_and_reports_completion_error() -> Result<()>
    {
        let (job_started_tx, _job_started_rx) = oneshot::channel();
        let (job_body_tx, _job_body_rx) = mpsc::unbounded_channel();
        let (completion_tx, completion_rx) = oneshot::channel();
        let cancel_handle = FetchCancelHandle::new();
        let job = StreamingRuntimeJob::new(
            Request::get("http://example.test/stream")?,
            job_started_tx,
            job_body_tx,
            completion_tx,
            cancel_handle.clone(),
        );
        let (start_tx, start_rx) = oneshot::channel();
        let (body_tx, mut body_rx) = mpsc::unbounded_channel();
        let mut collector = StreamingResponseCollector::new(
            new_shared_browser_cookie_store(),
            start_tx,
            body_tx,
            cancel_handle.clone(),
        );
        let final_url = Url::parse("http://example.test/stream")?;
        collector.begin_request(
            None,
            final_url.clone(),
            NetworkCookieRequestContext::top_level_navigation("GET"),
            None,
            true,
            vec![],
            None,
        );
        assert!(collector.header(b"HTTP/1.1 200 OK\r\n"));
        assert!(collector.header(b"Content-Type: text/html; charset=utf-8\r\n"));
        assert!(collector.header(b"\r\n"));
        assert!(collector.started());

        let easy = Easy2::new(FetchTransferHandler::new_streaming(collector));
        fail_streaming_job_with_easy(job, Some(easy), anyhow!("transfer failed after start"));

        let started = start_rx.await??;
        assert_eq!(started.status, 200);
        assert_eq!(started.final_url, final_url);
        assert!(body_rx.recv().await.is_none());
        assert!(completion_rx.await?.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn cached_streaming_html_completion_preserves_request_cookie_report() -> Result<()> {
        let (started_tx, started_rx) = oneshot::channel();
        let (body_tx, mut body_rx) = mpsc::unbounded_channel();
        let (completion_tx, completion_rx) = oneshot::channel();
        let job = StreamingRuntimeJob::new(
            Request::get("http://example.test/cache")?,
            started_tx,
            body_tx,
            completion_tx,
            FetchCancelHandle::new(),
        );
        let request_cookie_report = StoredCookieQueryReport::default();
        let final_url = Url::parse("http://example.test/cache")?;

        complete_streaming_html_job(
            job,
            Response::from_head_and_text_body(
                ResponseHead {
                    status_text: None,
                    final_url: final_url.clone(),
                    status: 200,
                    headers: vec![("content-type".to_owned(), b"text/html".to_vec())],
                    request_cookie_report: Some(request_cookie_report.clone()),
                    request_include_credentials: false,
                    cookie_set_reports: Vec::new(),
                    redirected: false,
                    redirect_chain: Vec::new(),
                    from_cache: false,
                    cache_state: Default::default(),
                    preload_state: Default::default(),
                    network_metadata: Default::default(),
                },
                "<!doctype html><html><body>cached</body></html>".to_owned(),
            ),
        );

        let started = started_rx.await??;
        assert_eq!(started.final_url, final_url);
        assert_eq!(started.request_cookie_report, Some(request_cookie_report));
        assert!(started.cookie_set_reports.is_empty());
        assert_eq!(
            body_rx.recv().await.as_deref(),
            Some("<!doctype html><html><body>cached</body></html>")
        );
        assert!(completion_rx.await?.is_ok());
        Ok(())
    }

    #[tokio::test]
    async fn cached_streaming_body_chunks_preserve_split_utf8() -> Result<()> {
        struct OneByteReader {
            bytes: Vec<u8>,
            offset: usize,
        }

        impl Read for OneByteReader {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if self.offset >= self.bytes.len() {
                    return Ok(0);
                }
                out[0] = self.bytes[self.offset];
                self.offset += 1;
                Ok(1)
            }
        }

        let (body_tx, mut body_rx) = mpsc::unbounded_channel();
        let mut body = OneByteReader {
            bytes: "a\u{20ac}b".as_bytes().to_vec(),
            offset: 0,
        };

        send_cached_html_body_chunks(&mut body, &body_tx)?;
        drop(body_tx);

        let mut joined = String::new();
        while let Some(chunk) = body_rx.recv().await {
            joined.push_str(&chunk);
        }
        assert_eq!(joined, "a\u{20ac}b");
        Ok(())
    }
    #[tokio::test]
    async fn pre_cancelled_html_cache_admission_preserves_cancellation() -> Result<()> {
        let owner =
            FetchRuntimeOwner::new(&FetchConfig::default(), new_shared_browser_cookie_store());
        let request = Request::get("http://127.0.0.1:9/cancelled")?
            .with_cache_mode(crate::RequestCacheMode::OnlyIfCached);
        let cancel = FetchCancelHandle::new();
        cancel.cancel();
        let pending = owner.submit_html_stream_with_cancel(request, cancel)?;
        let error = pending
            .started_rx
            .await?
            .expect_err("cancelled HTML request must fail");
        assert!(error.is::<crate::FetchCancelled>(), "{error:#}");
        assert!(pending.completion_rx.await?.is_err());
        assert!(owner.shutdown().is_clean());
        Ok(())
    }
}
