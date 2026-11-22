use super::super::script_preloads::{ServiceWorkerScriptPreloadContext, admit_pending_preloads};
#[cfg(test)]
use super::parser_blocking_pending::main_parser_blocking_classic_script_item;
use super::scaffold::continue_phase_one_until_streaming_boundary_on_execution_context;
use super::*;
use crate::document_response_decoder::{decode_document_response, new_document_response_decoder};
#[cfg(test)]
use crate::types::SubresourceInterceptionClasses;
use moli_encoding::DocumentStreamingDecoder;
use moli_web_mime::response_headers_indicate_navigation_download;
use std::collections::VecDeque;
use tokio::sync::{mpsc, oneshot};

pub(in crate::runtime) struct StreamingHtmlPageCreationResult {
    pub(in crate::runtime) response_status: u16,
    pub(in crate::runtime) response_headers: Vec<(String, Vec<u8>)>,
    pub(in crate::runtime) outcome: ParseTimePageVmCreationOutcome,
}

pub(in crate::runtime) enum StreamingNavigationPageCreationResult {
    Html(Box<StreamingHtmlPageCreationResult>),
    Download(RendererPendingDownloadActivation),
}

#[derive(Clone, Copy)]
enum CommittedNavigationBootstrapBoundary {
    ContinuePhaseOne,
    #[cfg(test)]
    StandaloneNetwork,
    DocumentCommit,
}

impl ConcurrentParseTimeRuntime {
    #[cfg(test)]
    pub(in crate::runtime) async fn finish_creation_from_committed_streaming_navigation_response(
        page_id: PageId,
        local_executor: JsLocalExecutor,
        loader: &ResourceRequestClient,
        env: &PageVmEnvConfig,
        runtime_hooks: PageVmRuntimeHooks,
        stage: PageVmInitStage,
        started: Instant,
        response: Box<StreamingRawResponse>,
    ) -> Result<StreamingNavigationPageCreationResult> {
        Self::create_from_committed_streaming_navigation_response(
            page_id,
            local_executor,
            loader,
            env,
            runtime_hooks,
            stage,
            started,
            response,
            CommittedNavigationBootstrapBoundary::StandaloneNetwork,
        )
        .await
    }

    pub(in crate::runtime) async fn prepare_document_from_committed_streaming_navigation_response(
        page_id: PageId,
        local_executor: JsLocalExecutor,
        loader: &ResourceRequestClient,
        env: &PageVmEnvConfig,
        runtime_hooks: PageVmRuntimeHooks,
        stage: PageVmInitStage,
        started: Instant,
        response: Box<StreamingRawResponse>,
    ) -> Result<StreamingNavigationPageCreationResult> {
        Self::create_from_committed_streaming_navigation_response(
            page_id,
            local_executor,
            loader,
            env,
            runtime_hooks,
            stage,
            started,
            response,
            CommittedNavigationBootstrapBoundary::DocumentCommit,
        )
        .await
    }

    async fn create_from_committed_streaming_navigation_response(
        page_id: PageId,
        local_executor: JsLocalExecutor,
        loader: &ResourceRequestClient,
        env: &PageVmEnvConfig,
        runtime_hooks: PageVmRuntimeHooks,
        stage: PageVmInitStage,
        started: Instant,
        response: Box<StreamingRawResponse>,
        boundary: CommittedNavigationBootstrapBoundary,
    ) -> Result<StreamingNavigationPageCreationResult> {
        let response_status = response.status;
        let response_headers = response.headers.clone();
        let final_url = response.final_url.clone();
        let content_type = response.navigation_mime_type().map(str::to_owned);
        Self::create_from_committed_raw_document_response(
            page_id,
            local_executor,
            loader,
            env,
            runtime_hooks,
            stage,
            started,
            final_url,
            response_status,
            response_headers,
            RawDocumentBodySource::fetch_response(response),
            content_type,
            boundary,
        )
        .await
    }

    pub(in crate::runtime) async fn create_external_raw_document_response_at_reply_boundary(
        page_id: PageId,
        local_executor: JsLocalExecutor,
        loader: &ResourceRequestClient,
        env: &PageVmEnvConfig,
        runtime_hooks: PageVmRuntimeHooks,
        stage: PageVmInitStage,
        started: Instant,
        final_url: Url,
        response_status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        raw_body: ExternalRawDocumentBodyStream,
        reply_boundary: crate::RendererReplyBoundary,
    ) -> Result<StreamingNavigationPageCreationResult> {
        if response_headers_indicate_navigation_download(&response_headers) {
            let mut body_source = RawDocumentBodySource::External(raw_body);
            let response_body = collect_streaming_raw_body(&mut body_source).await?;
            return Ok(StreamingNavigationPageCreationResult::Download(
                RendererPendingDownloadActivation::new(
                    final_url.as_str().to_owned(),
                    None,
                    None,
                    Some(RendererPendingDownloadResponse {
                        final_url: final_url.as_str().to_owned(),
                        status: response_status,
                        headers: response_headers,
                        body: response_body.into(),
                    }),
                ),
            ));
        }

        let bootstrap_boundary = if reply_boundary.waits_for_stage() {
            CommittedNavigationBootstrapBoundary::ContinuePhaseOne
        } else {
            CommittedNavigationBootstrapBoundary::DocumentCommit
        };
        Self::create_from_committed_external_raw_document_response(
            page_id,
            local_executor,
            loader,
            env,
            runtime_hooks,
            stage,
            started,
            final_url,
            response_status,
            response_headers,
            raw_body,
            bootstrap_boundary,
        )
        .await
    }

    #[cfg(test)]
    pub(in crate::runtime) async fn finish_creation_from_committed_external_raw_document_response(
        page_id: PageId,
        local_executor: JsLocalExecutor,
        loader: &ResourceRequestClient,
        env: &PageVmEnvConfig,
        runtime_hooks: PageVmRuntimeHooks,
        stage: PageVmInitStage,
        started: Instant,
        final_url: Url,
        response_status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        raw_body: ExternalRawDocumentBodyStream,
    ) -> Result<StreamingNavigationPageCreationResult> {
        Self::create_from_committed_external_raw_document_response(
            page_id,
            local_executor,
            loader,
            env,
            runtime_hooks,
            stage,
            started,
            final_url,
            response_status,
            response_headers,
            raw_body,
            CommittedNavigationBootstrapBoundary::ContinuePhaseOne,
        )
        .await
    }

    pub(in crate::runtime) async fn prepare_document_from_committed_external_raw_document_response(
        page_id: PageId,
        local_executor: JsLocalExecutor,
        loader: &ResourceRequestClient,
        env: &PageVmEnvConfig,
        runtime_hooks: PageVmRuntimeHooks,
        stage: PageVmInitStage,
        started: Instant,
        final_url: Url,
        response_status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        raw_body: ExternalRawDocumentBodyStream,
    ) -> Result<StreamingNavigationPageCreationResult> {
        Self::create_from_committed_external_raw_document_response(
            page_id,
            local_executor,
            loader,
            env,
            runtime_hooks,
            stage,
            started,
            final_url,
            response_status,
            response_headers,
            raw_body,
            CommittedNavigationBootstrapBoundary::DocumentCommit,
        )
        .await
    }

    async fn create_from_committed_external_raw_document_response(
        page_id: PageId,
        local_executor: JsLocalExecutor,
        loader: &ResourceRequestClient,
        env: &PageVmEnvConfig,
        runtime_hooks: PageVmRuntimeHooks,
        stage: PageVmInitStage,
        started: Instant,
        final_url: Url,
        response_status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        raw_body: ExternalRawDocumentBodyStream,
        boundary: CommittedNavigationBootstrapBoundary,
    ) -> Result<StreamingNavigationPageCreationResult> {
        let runtime_hooks = match raw_body.page_creation_progress() {
            Some(progress) => runtime_hooks.with_page_creation_progress(progress),
            None => runtime_hooks,
        };
        let content_type = raw_body.navigation_mime_type.clone();
        Self::create_from_committed_raw_document_response(
            page_id,
            local_executor,
            loader,
            env,
            runtime_hooks,
            stage,
            started,
            final_url,
            response_status,
            response_headers,
            RawDocumentBodySource::External(raw_body),
            content_type,
            boundary,
        )
        .await
    }

    async fn create_from_committed_raw_document_response(
        page_id: PageId,
        local_executor: JsLocalExecutor,
        loader: &ResourceRequestClient,
        env: &PageVmEnvConfig,
        runtime_hooks: PageVmRuntimeHooks,
        stage: PageVmInitStage,
        started: Instant,
        final_url: Url,
        response_status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        mut body_source: RawDocumentBodySource,
        content_type: Option<String>,
        boundary: CommittedNavigationBootstrapBoundary,
    ) -> Result<StreamingNavigationPageCreationResult> {
        let mut env = env.clone();
        env.apply_navigation_response_metadata(&final_url, response_status, &response_headers);
        runtime_hooks.apply_auxiliary_sandbox(&mut env);

        let content_type = content_type.or_else(|| {
            moli_web_mime::navigation_response_mime_type_from_headers(&response_headers)
        });
        if content_type
            .as_deref()
            .is_some_and(moli_web_mime::is_xml_document_mime)
        {
            anyhow::ensure!(
                !response_headers_indicate_navigation_download(&response_headers),
                "cannot parse a raw download as XML"
            );
            let body = collect_streaming_raw_body(&mut body_source).await?;
            let content_type = content_type.expect("checked XML MIME type");
            let (source, character_set) = decode_document_response(
                &body,
                &response_headers,
                Some(&content_type),
                &final_url,
                None,
            );
            let response_links =
                crate::response_links::DocumentResponseLinks::parse(&final_url, &response_headers);
            let outcome = Self::finish_creation_from_xml_bootstrap(
                page_id,
                local_executor,
                loader,
                &env,
                runtime_hooks,
                final_url,
                content_type,
                character_set,
                response_links,
                stage,
                source,
                started,
            )
            .await?;
            return Ok(StreamingNavigationPageCreationResult::Html(Box::new(
                StreamingHtmlPageCreationResult {
                    response_status,
                    response_headers,
                    outcome,
                },
            )));
        }
        let (mut state, mut decoder) = response_document_parser_with_mime(
            final_url,
            &response_headers,
            &env,
            content_type.as_deref(),
        )?;
        let service_worker_preload_context = state.bind_preload_runtime(&env, &runtime_hooks);
        // External raw bodies replay captured chunks. Pre-scan only what is already
        // buffered before bootstrap so the producer's backpressure boundary still
        // controls how far ahead the parser can get.
        let prebootstrap_chunks = prebootstrap_scan_ready_streaming_raw_chunks(
            &mut state,
            &mut body_source,
            &mut decoder,
            loader,
            service_worker_preload_context.as_ref(),
        );
        let bootstrap_outcome = Self::start_creation_from_streaming_html_bootstrap_with_state(
            page_id,
            local_executor,
            loader,
            &env,
            #[cfg(feature = "molio")]
            &mut body_source,
            runtime_hooks,
            state,
            stage,
            started,
        )
        .await?;
        let outcome = settle_streaming_raw_response_at_boundary(
            bootstrap_outcome,
            body_source,
            prebootstrap_chunks,
            decoder,
            service_worker_preload_context,
            started,
            boundary,
        )
        .await?;
        Ok(StreamingNavigationPageCreationResult::Html(Box::new(
            StreamingHtmlPageCreationResult {
                response_status,
                response_headers,
                outcome,
            },
        )))
    }

    async fn start_creation_from_streaming_html_bootstrap_with_state(
        page_id: PageId,
        local_executor: JsLocalExecutor,
        loader: &ResourceRequestClient,
        env: &PageVmEnvConfig,
        #[cfg(feature = "molio")] response: &mut RawDocumentBodySource,
        runtime_hooks: PageVmRuntimeHooks,
        state: ParseTimeDriverState,
        stage: PageVmInitStage,
        started: Instant,
    ) -> Result<ParseTimePageVmStreamingBootstrapOutcome> {
        let (state, page_vm, triggered_navigation) =
            Self::bootstrap_page_vm_from_state_on_fresh_local_task(
                page_id,
                local_executor.clone(),
                loader.clone(),
                env.clone(),
                runtime_hooks,
                state,
                started,
                "streaming html bootstrap local task channel closed",
            )
            .await?;
        if triggered_navigation {
            return Ok(
                ParseTimePageVmStreamingBootstrapOutcome::TriggeredNavigation {
                    page_vm: Box::new(page_vm),
                    stage,
                },
            );
        }
        let runtime = Self::new_parser_owner(loader.clone(), stage, state, page_vm);
        #[cfg(feature = "molio")]
        let runtime = runtime.with_viewport_source(env, response);
        Ok(ParseTimePageVmStreamingBootstrapOutcome::Runtime(Box::new(
            runtime,
        )))
    }

    #[cfg(feature = "molio")]
    fn with_viewport_source(
        mut self,
        env: &PageVmEnvConfig,
        response: &mut RawDocumentBodySource,
    ) -> Self {
        if env.main_document_commit.is_some()
            || !self
                .page_vm
                .runtime_hooks
                .browser_context_runtime
                .uses_interactive_viewport_navigation()
        {
            return self;
        }
        // The native host also owns an internal V8 session. Only an enabled
        // frontend observes the navigation and needs uncached parser input.
        let devtools = &mut self.page_vm.devtools;
        let inspected = devtools.has_runtime_frontend();
        let cache = match response {
            RawDocumentBodySource::FetchResponse(response) => response.navigation_cache_body.take(),
            RawDocumentBodySource::External(_) => None,
        };
        self.viewport_source = inspected.then(String::new);
        devtools.viewport_document_capture = inspected.then(Default::default);
        devtools.viewport_document_source = Some(crate::runtime::ViewportDocumentSource::new(
            self.state.final_url.clone(),
            cache,
            devtools.viewport_document_capture.as_ref(),
        ));
        self
    }

    pub(super) fn enqueue_streaming_html_chunk(&mut self, chunk: String) {
        self.enqueue_streaming_html_chunk_with_service_worker_context(chunk, None);
    }

    pub(super) fn enqueue_streaming_html_chunk_with_service_worker_context(
        &mut self,
        chunk: String,
        service_worker_context: Option<&ServiceWorkerScriptPreloadContext>,
    ) {
        if !self.state.is_text_document {
            self.state
                .buffered_document_preloads
                .append_to_main_document_scan_with_service_worker_context(
                    &self.state.final_url,
                    &chunk,
                    &self.loader,
                    service_worker_context,
                );
            admit_pending_preloads(
                &mut self.page_vm,
                &mut self.state.buffered_document_preloads,
                service_worker_context,
            );
        }
        self.queue_document_chunk(chunk);
    }

    fn queue_document_chunk(&mut self, chunk: String) {
        // Capture the decoded response once, before parser insertions or DOM
        // mutations. Discard an oversized capture instead of showing a prefix.
        #[cfg(feature = "molio")]
        if let Some(source) = &mut self.viewport_source {
            const MAX_VIEWPORT_SOURCE_BYTES: usize = 4 * 1024 * 1024;
            if self.page_vm.devtools.viewport_document_capture.is_some()
                && source.len().saturating_add(chunk.len()) <= MAX_VIEWPORT_SOURCE_BYTES
            {
                source.push_str(&chunk);
            } else {
                self.viewport_source = None;
            }
        }
        self.state.parser_session.queue_arrived_chunk(chunk);
    }

    pub(super) fn close_streaming_html_input(&mut self) {
        #[cfg(feature = "molio")]
        if !self.page_vm.document_loading_was_stopped()
            && let Some(capture) = &self.page_vm.devtools.viewport_document_capture
            && let Some(source) = self.viewport_source.take()
        {
            let _ = capture.set(source);
        }
        self.state.close_input();
    }

    pub(super) async fn continue_streaming_creation_on_execution_context(
        self,
        started: Instant,
    ) -> Result<ParseTimePageVmStreamingProgress> {
        continue_phase_one_until_streaming_boundary_on_execution_context(self, started).await
    }
}

const EXTERNAL_RAW_DOCUMENT_BODY_BUFFERED_CHUNKS: usize = 8;

pub struct ExternalRawDocumentBodyStream {
    body_chunks: mpsc::Receiver<Vec<u8>>,
    buffered_body_chunks: VecDeque<Vec<u8>>,
    navigation_mime_type: Option<String>,
    completion: Option<oneshot::Receiver<Result<()>>>,
    page_creation_progress: Option<crate::runtime::RendererPageCreationProgress>,
}

impl ExternalRawDocumentBodyStream {
    /// Creates a bounded external body stream.
    ///
    /// The producer may be a small fixed number of chunks ahead of the parser. This is
    /// the intended backpressure boundary for replaying captured/spooled raw
    /// bodies without relying on cooperative task yields.
    pub fn channel(completion: oneshot::Receiver<Result<()>>) -> (mpsc::Sender<Vec<u8>>, Self) {
        let (body_tx, body_chunks) = mpsc::channel(EXTERNAL_RAW_DOCUMENT_BODY_BUFFERED_CHUNKS);
        (body_tx, Self::new(body_chunks, completion))
    }

    /// Creates a bounded stream whose renderer progress remains observable by
    /// the browser-side navigation deadline.
    pub fn channel_with_page_creation_progress(
        completion: oneshot::Receiver<Result<()>>,
        page_creation_progress: crate::runtime::RendererPageCreationProgress,
    ) -> (mpsc::Sender<Vec<u8>>, Self) {
        let (body_tx, body_chunks) = mpsc::channel(EXTERNAL_RAW_DOCUMENT_BODY_BUFFERED_CHUNKS);
        (
            body_tx,
            Self {
                body_chunks,
                buffered_body_chunks: VecDeque::new(),
                navigation_mime_type: None,
                completion: Some(completion),
                page_creation_progress: Some(page_creation_progress),
            },
        )
    }

    pub fn new(
        body_chunks: mpsc::Receiver<Vec<u8>>,
        completion: oneshot::Receiver<Result<()>>,
    ) -> Self {
        Self {
            body_chunks,
            buffered_body_chunks: VecDeque::new(),
            navigation_mime_type: None,
            completion: Some(completion),
            page_creation_progress: None,
        }
    }

    pub fn from_bytes(body: Vec<u8>) -> Self {
        let (completion_tx, completion_rx) = oneshot::channel();
        let (body_tx, body_stream) = Self::channel(completion_rx);
        let _ = body_tx.try_send(body);
        drop(body_tx);
        let _ = completion_tx.send(Ok(()));
        body_stream
    }

    pub fn with_navigation_mime_type(mut self, mime_type: String) -> Self {
        self.navigation_mime_type = Some(mime_type);
        self
    }

    pub(crate) async fn resolve_navigation_mime_type(
        &mut self,
        final_url: &Url,
        headers: &[(String, Vec<u8>)],
    ) -> Result<()> {
        if self.navigation_mime_type.is_some() {
            return Ok(());
        }
        let mut sniffer = moli_web_mime::NavigationMimeSniffer::new(final_url.scheme(), headers);
        for chunk in &self.buffered_body_chunks {
            sniffer.push(chunk);
        }
        loop {
            if let Some(mime_type) = sniffer.mime_type() {
                self.navigation_mime_type = Some(mime_type.to_owned());
                return Ok(());
            }
            match self.body_chunks.recv().await {
                Some(chunk) => {
                    sniffer.push(&chunk);
                    if !chunk.is_empty() {
                        self.buffered_body_chunks.push_back(chunk);
                    }
                }
                None => {
                    self.finish_transfer().await?;
                    self.navigation_mime_type = Some(sniffer.finish().to_owned());
                    return Ok(());
                }
            }
        }
    }

    async fn next_chunk(&mut self) -> Option<Vec<u8>> {
        match self.buffered_body_chunks.pop_front() {
            Some(chunk) => Some(chunk),
            None => self.body_chunks.recv().await,
        }
    }

    fn try_next_chunk(&mut self) -> Option<Vec<u8>> {
        self.buffered_body_chunks
            .pop_front()
            .or_else(|| self.body_chunks.try_recv().ok())
    }

    async fn finish_transfer(&mut self) -> Result<()> {
        let Some(completion) = self.completion.as_mut() else {
            return Ok(());
        };
        let result = completion.await;
        self.completion = None;
        result.map_err(|_| anyhow!("external raw document body completion channel closed"))?
    }

    fn body_chunk_stream_is_exhausted(&self) -> bool {
        self.buffered_body_chunks.is_empty()
            && self.body_chunks.is_closed()
            && self.body_chunks.is_empty()
    }

    fn page_creation_progress(&self) -> Option<crate::runtime::RendererPageCreationProgress> {
        self.page_creation_progress.clone()
    }
}

pub(super) enum RawDocumentBodySource {
    FetchResponse(Box<StreamingRawResponse>),
    External(ExternalRawDocumentBodyStream),
}

impl RawDocumentBodySource {
    fn fetch_response(response: Box<StreamingRawResponse>) -> Self {
        Self::FetchResponse(response)
    }

    pub(super) async fn next_chunk(&mut self) -> Option<Vec<u8>> {
        match self {
            Self::FetchResponse(response) => response.next_chunk().await,
            Self::External(source) => source.next_chunk().await,
        }
    }

    pub(super) fn try_next_chunk(&mut self) -> Option<Vec<u8>> {
        // Nonblocking polls are used only to coalesce work that is already ready.
        // They must not wait, or the streaming backpressure boundary would move
        // from the response source into the parser loop.
        match self {
            Self::FetchResponse(response) => response.try_next_chunk(),
            Self::External(source) => source.try_next_chunk(),
        }
    }

    fn body_chunk_stream_is_exhausted(&self) -> bool {
        match self {
            Self::FetchResponse(response) => response.body_chunk_stream_is_exhausted(),
            Self::External(source) => source.body_chunk_stream_is_exhausted(),
        }
    }

    pub(super) async fn finish(&mut self) -> Result<()> {
        match self {
            Self::FetchResponse(response) => response.finish().await,
            Self::External(source) => source.finish_transfer().await,
        }
    }
}

fn scan_prebootstrap_html_chunk_into_state(
    state: &mut ParseTimeDriverState,
    loader: &ResourceRequestClient,
    chunk: &str,
    service_worker_context: Option<&ServiceWorkerScriptPreloadContext>,
) {
    if state.is_text_document || state.image_document.is_some() {
        return;
    }
    state
        .buffered_document_preloads
        .append_to_main_document_prebootstrap_scan_with_service_worker_context(
            &state.final_url,
            chunk,
            loader,
            service_worker_context,
        );
}

#[cfg(test)]
fn response_document_parser(
    final_url: Url,
    headers: &[(String, Vec<u8>)],
    env: &PageVmEnvConfig,
) -> Result<(ParseTimeDriverState, DocumentStreamingDecoder)> {
    let content_type = moli_web_mime::navigation_response_mime_type_from_headers(headers);
    response_document_parser_with_mime(final_url, headers, env, content_type.as_deref())
}

fn response_document_parser_with_mime(
    final_url: Url,
    headers: &[(String, Vec<u8>)],
    env: &PageVmEnvConfig,
    content_type: Option<&str>,
) -> Result<(ParseTimeDriverState, DocumentStreamingDecoder)> {
    anyhow::ensure!(
        !response_headers_indicate_navigation_download(headers),
        "cannot parse a raw download as a document"
    );
    let text_type = content_type.filter(|mime| moli_web_mime::is_text_document_mime(mime));
    let mut state = if let Some(mime) = text_type {
        ParseTimeDriverState::new_text(final_url, mime)
    } else if let Some(mime) =
        content_type.filter(|mime| crate::navigation_document::is_image_document_mime(mime))
    {
        ParseTimeDriverState::new_image(final_url, mime, headers)
    } else {
        ParseTimeDriverState::new_with_scripting_enabled(
            final_url,
            main_document_parser_scripting_enabled(env),
        )
    };
    let decoder = new_document_response_decoder(headers, content_type, &state.final_url, None);
    state.response_links =
        crate::response_links::DocumentResponseLinks::parse(&state.final_url, headers);
    state
        .buffered_document_preloads
        .set_response_script_preloads(&state.response_links.scripts);
    // Headers/defaults are observable even when no body chunk is ready yet.
    // A later BOM or decoder decision can still replace this tentative value.
    sync_state_document_character_set_from_decoder(&mut state, &decoder);
    Ok((state, decoder))
}

pub(super) fn enqueue_streaming_raw_chunk(
    runtime: &mut ConcurrentParseTimeRuntime,
    decoder: &mut DocumentStreamingDecoder,
    chunk: Vec<u8>,
    service_worker_context: Option<&ServiceWorkerScriptPreloadContext>,
) {
    if let Some(image) = runtime.state.image_document.as_mut() {
        if let Some(shell) = image.push(&chunk) {
            runtime.state.parser_session.queue_arrived_chunk(shell);
        }
        return;
    }
    let text_chunks = decoder.push(&chunk);
    sync_document_character_set_from_decoder(runtime, decoder);
    for text_chunk in text_chunks {
        runtime.enqueue_streaming_html_chunk_with_service_worker_context(
            text_chunk,
            service_worker_context,
        );
    }
}

fn scan_prebootstrap_raw_chunk_into_state(
    state: &mut ParseTimeDriverState,
    decoder: &mut DocumentStreamingDecoder,
    loader: &ResourceRequestClient,
    chunk: Vec<u8>,
    service_worker_context: Option<&ServiceWorkerScriptPreloadContext>,
) -> Vec<String> {
    if let Some(image) = state.image_document.as_mut() {
        return image.push(&chunk).into_iter().collect();
    }
    let mut text_chunks = Vec::new();
    let decoded_chunks = decoder.push(&chunk);
    sync_state_document_character_set_from_decoder(state, decoder);
    for text_chunk in decoded_chunks {
        scan_prebootstrap_html_chunk_into_state(state, loader, &text_chunk, service_worker_context);
        text_chunks.push(text_chunk);
    }
    text_chunks
}

fn preload_scan_ready_streaming_raw_chunks(
    runtime: &mut ConcurrentParseTimeRuntime,
    response: &mut RawDocumentBodySource,
    decoder: &mut DocumentStreamingDecoder,
    service_worker_context: Option<&ServiceWorkerScriptPreloadContext>,
) {
    // Chromium keeps parser-visible tree construction paused while allowing the
    // preload scanner to see input after a parser-blocking script. This helper
    // only decodes ready bytes, queues parser input, and feeds discovery; it
    // must not pump the tokenizer or execute script.
    while let Some(chunk) = response.try_next_chunk() {
        enqueue_streaming_raw_chunk(runtime, decoder, chunk, service_worker_context);
    }
}

fn prebootstrap_scan_ready_streaming_raw_chunks(
    state: &mut ParseTimeDriverState,
    response: &mut RawDocumentBodySource,
    decoder: &mut DocumentStreamingDecoder,
    loader: &ResourceRequestClient,
    service_worker_context: Option<&ServiceWorkerScriptPreloadContext>,
) -> Vec<String> {
    // Keep decoded text chunks paired with the decoder state so prebootstrap scan
    // does not change parser-visible bytes, even around split UTF-8 boundaries.
    let mut text_chunks = Vec::new();
    while let Some(chunk) = response.try_next_chunk() {
        text_chunks.extend(scan_prebootstrap_raw_chunk_into_state(
            state,
            decoder,
            loader,
            chunk,
            service_worker_context,
        ));
    }
    text_chunks
}

async fn collect_streaming_raw_body(response: &mut RawDocumentBodySource) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.next_chunk().await {
        body.extend_from_slice(&chunk);
    }
    response.finish().await?;
    Ok(body)
}

async fn settle_streaming_raw_response_at_boundary(
    bootstrap_outcome: ParseTimePageVmStreamingBootstrapOutcome,
    response: RawDocumentBodySource,
    prebootstrap_chunks: Vec<String>,
    decoder: DocumentStreamingDecoder,
    service_worker_context: Option<ServiceWorkerScriptPreloadContext>,
    started: Instant,
    boundary: CommittedNavigationBootstrapBoundary,
) -> Result<ParseTimePageVmCreationOutcome> {
    if matches!(
        boundary,
        CommittedNavigationBootstrapBoundary::DocumentCommit
    ) {
        return park_streaming_raw_response_at_document_commit(
            bootstrap_outcome,
            response,
            prebootstrap_chunks,
            decoder,
            service_worker_context,
            started,
        );
    }
    drive_streaming_raw_response_through_phase_one(
        bootstrap_outcome,
        response,
        prebootstrap_chunks,
        decoder,
        service_worker_context,
        started,
        #[cfg(test)]
        matches!(
            boundary,
            CommittedNavigationBootstrapBoundary::StandaloneNetwork
        ),
    )
    .await
}

fn park_streaming_raw_response_at_document_commit(
    bootstrap_outcome: ParseTimePageVmStreamingBootstrapOutcome,
    response: RawDocumentBodySource,
    prebootstrap_chunks: Vec<String>,
    decoder: DocumentStreamingDecoder,
    service_worker_context: Option<ServiceWorkerScriptPreloadContext>,
    started: Instant,
) -> Result<ParseTimePageVmCreationOutcome> {
    let mut runtime = match bootstrap_outcome {
        ParseTimePageVmStreamingBootstrapOutcome::TriggeredNavigation { page_vm, stage } => {
            return Ok(ParseTimePageVmCreationOutcome::TriggeredNavigation {
                page_vm: *page_vm,
                stage,
            });
        }
        ParseTimePageVmStreamingBootstrapOutcome::Runtime(runtime) => *runtime,
    };
    sync_document_character_set_from_decoder(&mut runtime, &decoder);
    let has_prebootstrap_input = !prebootstrap_chunks.is_empty();
    for chunk in prebootstrap_chunks {
        runtime.queue_document_chunk(chunk);
    }
    if has_prebootstrap_input
        && !runtime
            .page_vm()
            .vm()
            .document_runtime
            .request_main_parser_continuation_if_active()
    {
        return Err(anyhow!(
            "buffered prebootstrap input lost its active parser continuation"
        ));
    }
    let continuation = PendingStreamingPhaseOneContinuation::bridge(
        runtime,
        response,
        decoder,
        service_worker_context,
        started,
    )?;
    Ok(ParseTimePageVmCreationOutcome::PendingPhaseOne(
        PendingPhaseOneResidence::open_streaming(Box::new(continuation)),
    ))
}

async fn drive_streaming_raw_response_through_phase_one(
    bootstrap_outcome: ParseTimePageVmStreamingBootstrapOutcome,
    mut response: RawDocumentBodySource,
    prebootstrap_chunks: Vec<String>,
    mut decoder: DocumentStreamingDecoder,
    service_worker_context: Option<ServiceWorkerScriptPreloadContext>,
    started: Instant,
    #[cfg(test)] standalone: bool,
) -> Result<ParseTimePageVmCreationOutcome> {
    let mut runtime = match bootstrap_outcome {
        ParseTimePageVmStreamingBootstrapOutcome::TriggeredNavigation { page_vm, stage } => {
            return Ok(ParseTimePageVmCreationOutcome::TriggeredNavigation {
                page_vm: *page_vm,
                stage,
            });
        }
        ParseTimePageVmStreamingBootstrapOutcome::Runtime(runtime) => *runtime,
    };
    sync_document_character_set_from_decoder(&mut runtime, &decoder);
    // Prebootstrap scanning deliberately does not mutate parser input. Feed
    // the saved text only after the PageVm exists, then coalesce bytes that
    // are already buffered without waiting for the network producer.
    for chunk in prebootstrap_chunks {
        runtime.queue_document_chunk(chunk);
    }
    preload_scan_ready_streaming_raw_chunks(
        &mut runtime,
        &mut response,
        &mut decoder,
        service_worker_context.as_ref(),
    );
    // The standalone PageVm navigation fixture has no owner to resume a
    // partial network response. Only this fixture waits for EOF. External
    // body producers can depend on the parser returning control first.
    #[cfg(test)]
    if standalone {
        while let Some(chunk) = response.next_chunk().await {
            enqueue_streaming_raw_chunk(
                &mut runtime,
                &mut decoder,
                chunk,
                service_worker_context.as_ref(),
            );
        }
    }
    let input_finished = response.body_chunk_stream_is_exhausted();
    if input_finished {
        response.finish().await?;
        finish_streaming_raw_input(&mut runtime, &mut decoder);
        sync_document_character_set_from_decoder(&mut runtime, &decoder);
        runtime.close_streaming_html_input();
    }
    match runtime
        .continue_streaming_creation_on_execution_context(started)
        .await?
    {
        ParseTimePageVmStreamingProgress::NeedMoreInput(next_runtime) if !input_finished => {
            let continuation = PendingStreamingPhaseOneContinuation::bridge(
                *next_runtime,
                response,
                decoder,
                service_worker_context,
                started,
            )?;
            Ok(ParseTimePageVmCreationOutcome::PendingPhaseOne(
                PendingPhaseOneResidence::open_streaming(Box::new(continuation)),
            ))
        }
        ParseTimePageVmStreamingProgress::PendingPageTask(next_runtime) if !input_finished => {
            let continuation = PendingStreamingPhaseOneContinuation::bridge(
                *next_runtime,
                response,
                decoder,
                service_worker_context,
                started,
            )?;
            Ok(ParseTimePageVmCreationOutcome::PendingPhaseOne(
                PendingPhaseOneResidence::open_streaming(Box::new(continuation)),
            ))
        }
        ParseTimePageVmStreamingProgress::NeedMoreInput(next_runtime)
            if next_runtime.has_pending_parser_blocking_source_load() =>
        {
            Ok(ParseTimePageVmCreationOutcome::PendingPhaseOne(
                PendingPhaseOneResidence::parser_blocking_source_load(next_runtime, started),
            ))
        }
        ParseTimePageVmStreamingProgress::PendingPageTask(next_runtime) => {
            Ok(ParseTimePageVmCreationOutcome::PendingPhaseOne(
                PendingPhaseOneResidence::closed_input_page_work(next_runtime, started),
            ))
        }
        ParseTimePageVmStreamingProgress::NeedMoreInput(_) => Err(anyhow!(
            "closed streaming html input should not stall waiting for more input"
        )),
        ParseTimePageVmStreamingProgress::TriggeredNavigation { page_vm, stage } => {
            Ok(ParseTimePageVmCreationOutcome::TriggeredNavigation { page_vm, stage })
        }
        ParseTimePageVmStreamingProgress::ContinuePhaseTwo {
            page_vm,
            page_tasks,
            stage,
            started,
        } => Ok(ParseTimePageVmCreationOutcome::ContinuePhaseTwo {
            page_vm,
            page_tasks,
            stage,
            started,
        }),
    }
}

pub(super) fn sync_document_character_set_from_decoder(
    runtime: &mut ConcurrentParseTimeRuntime,
    decoder: &DocumentStreamingDecoder,
) {
    let encoding = if runtime.state.image_document.is_some() {
        "UTF-8"
    } else {
        decoder.document_encoding_name()
    };
    runtime.state.document_character_set = encoding.to_owned();
    runtime
        .state
        .buffered_document_preloads
        .set_document_character_set(encoding);
    runtime.page_vm.set_document_character_set(encoding);
}

fn sync_state_document_character_set_from_decoder(
    state: &mut ParseTimeDriverState,
    decoder: &DocumentStreamingDecoder,
) {
    let encoding = if state.image_document.is_some() {
        "UTF-8"
    } else {
        decoder.document_encoding_name()
    };
    state.document_character_set = encoding.to_owned();
    state
        .buffered_document_preloads
        .set_document_character_set(encoding);
}

pub(super) fn finish_streaming_raw_input(
    runtime: &mut ConcurrentParseTimeRuntime,
    decoder: &mut DocumentStreamingDecoder,
) {
    if runtime.state.image_document.is_none()
        && let Some(tail) = decoder.finish()
    {
        runtime.enqueue_streaming_html_chunk(tail);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::ScriptSource;
    use crate::planning::SharedScriptSourceLoad;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn image_response_bytes_never_reach_the_tokenizer_or_preload_scanner() {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let hooks = PageVmRuntimeHooks::standalone_without_owner_reservation_for_test();
        let headers = [(
            "Content-Type".to_owned(),
            b"image/png; charset=gbk".to_vec(),
        )];
        let (mut state, mut decoder) = response_document_parser(
            Url::parse("https://example.test/picture").unwrap(),
            &headers,
            &default_test_page_vm_env_config(),
        )
        .unwrap();
        state
            .buffered_document_preloads
            .bind_resource_runtime(hooks.owner_wake(), hooks.resource_task_runner());
        let chunks = scan_prebootstrap_raw_chunk_into_state(
            &mut state,
            &mut decoder,
            &loader,
            b"\xef\xbb\xbf<script src='/must-not-fetch.js'></script>".to_vec(),
            None,
        );
        assert_eq!(chunks, [crate::navigation_document::IMAGE_DOCUMENT_SHELL]);
        assert_eq!(state.document_character_set, "UTF-8");
        assert!(state.buffered_document_preloads.entries.is_empty());
        assert!(
            scan_prebootstrap_raw_chunk_into_state(
                &mut state,
                &mut decoder,
                &loader,
                b"<body>not HTML</body>".to_vec(),
                None,
            )
            .is_empty(),
            "later binary chunks must not append HTML input"
        );
        for chunk in chunks {
            state.parser_session.queue_arrived_chunk(chunk);
        }
        state.close_input();
        assert_eq!(
            state.parser_session.snapshot_pending_input(),
            crate::navigation_document::IMAGE_DOCUMENT_SHELL
        );
    }

    #[tokio::test]
    async fn image_document_mime_is_visible_before_streaming_body_arrives() {
        let _js_runtime_owner = crate::JsRuntime::initialize();
        tokio::task::LocalSet::new().run_until(async {
            let loader = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
            let mut env = default_test_page_vm_env_config();
            env.document_start_scripts.push(crate::DocumentStartScript {
                registry_key: None, devtools_session: None,
                source: "globalThis.documentStartImageMetadata = [document.contentType, document.characterSet, !!document.body].join('|')".to_owned(),
                world_name: None, has_bidi_channel_argument: false, bidi_channel_handoffs: Vec::new(),
            });
            let (state, _) = response_document_parser(
                Url::parse("https://example.test/image").unwrap(),
                &[("Content-Type".to_owned(), b"image/png; charset=gbk".to_vec())], &env,
            ).unwrap();
            let (_, mut page_vm, navigated) = ConcurrentParseTimeRuntime::bootstrap_page_vm_from_state_on_fresh_local_task(
                PageId::new_for_testing(1), JsLocalExecutor::new(), loader.handle(), env,
                PageVmRuntimeHooks::standalone_without_owner_reservation_for_test(), state,
                Instant::now(), "image MIME bootstrap closed",
            ).await.unwrap();
            assert!(!navigated);
            let metadata = super::super::access::run_named_owner_local_task(
                page_vm.local_executor.clone(),
                "image document-start observation closed",
                async move { page_vm.vm_mut().eval("globalThis.documentStartImageMetadata") },
            ).await.unwrap();
            assert_eq!(metadata, "image/png|UTF-8|false");
        }).await;
    }

    #[test]
    fn nosniff_without_valid_mime_parses_literal_text_without_executing_scripts() {
        super::super::tests::run_phase_one_large_stack_test("nosniff-literal-response", || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("current-thread runtime should build");
            runtime.block_on(async {
                let _js_runtime_owner = crate::JsRuntime::initialize();
                tokio::task::LocalSet::new()
                    .run_until(async {
                        let payload = "<!doctype html><script>globalThis.literalScriptExecuted = true</script><p>literal</p>";
                        for supplied in [None, Some("invalid")] {
                            let loader = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
                            let mut headers = vec![("X-Content-Type-Options".to_owned(), b"nosniff".to_vec())];
                            if let Some(mime) = supplied {
                                headers.push(("Content-Type".to_owned(), mime.as_bytes().to_vec()));
                            }
                            let executor = JsLocalExecutor::new();
                            let creation_executor = executor.clone();
                            let creation = super::super::access::run_named_owner_local_task(
                                executor,
                                "nosniff document bootstrap closed",
                                async move {
                                    ConcurrentParseTimeRuntime::finish_creation_from_committed_external_raw_document_response(
                                        PageId::new_for_testing(1),
                                        creation_executor,
                                        &loader,
                                        &default_test_page_vm_env_config(),
                                        PageVmRuntimeHooks::standalone_without_owner_reservation_for_test(),
                                        PageVmInitStage::Load,
                                        Instant::now(),
                                        Url::parse("https://example.test/literal.html").unwrap(),
                                        200,
                                        headers,
                                        ExternalRawDocumentBodyStream::from_bytes(payload.as_bytes().to_vec()),
                                    ).await
                                },
                            ).await.unwrap();
                            let StreamingNavigationPageCreationResult::Html(creation) = creation else {
                                panic!("a nosniff text document must not become a download");
                            };
                            let ParseTimePageVmCreationOutcome::ContinuePhaseTwo { mut page_vm, .. } = creation.outcome else {
                                panic!("the finite text response must finish parsing");
                            };
                            let observation = super::super::access::run_named_owner_local_task(
                                page_vm.local_executor.clone(),
                                "nosniff document observation closed",
                                async move {
                                    page_vm.vm_mut().eval("JSON.stringify([document.contentType, globalThis.literalScriptExecuted === true, document.scripts.length, document.body.firstElementChild.localName, document.body.textContent])")
                                },
                            ).await.unwrap();
                            assert_eq!(
                                serde_json::from_str::<serde_json::Value>(&observation).unwrap(),
                                serde_json::json!(["text/plain", false, 0, "pre", payload]),
                                "{supplied:?}"
                            );
                        }
                    })
                    .await;
            });
        });
    }

    #[tokio::test]
    async fn text_document_charset_is_visible_to_document_start_before_body_arrives() {
        let _js_runtime_owner = crate::JsRuntime::initialize();
        tokio::task::LocalSet::new().run_until(async {
            for (mime, chunk, expected) in [
                ("text/plain; charset=gbk", None, "GBK"),
                ("application/json", None, "UTF-8"),
                ("text/plain; charset=gbk", Some(b"\xef\xbb\xbfready".as_slice()), "UTF-8"),
            ] {
                let loader_owner = ResourceRequestClient::new(&FetchConfig::default()).unwrap();
                let loader = loader_owner.handle();
                let mut env = default_test_page_vm_env_config();
                env.document_start_scripts.push(crate::DocumentStartScript {
                    registry_key: None,
                    devtools_session: None,
                    source: "document.title = document.characterSet".to_owned(),
                    world_name: None,
                    has_bidi_channel_argument: false,
                    bidi_channel_handoffs: Vec::new(),
                });
                let (mut state, mut decoder) = response_document_parser(
                    Url::parse("https://example.test/data").unwrap(),
                    &[("Content-Type".to_owned(), mime.as_bytes().to_vec())], &env,
                ).unwrap();
                if let Some(chunk) = chunk {
                    let chunks = decoder.push(chunk);
                    sync_state_document_character_set_from_decoder(&mut state, &decoder);
                    for chunk in chunks {
                        state.parser_session.queue_arrived_chunk(chunk);
                    }
                }
                assert_eq!(state.document_character_set, expected);
                let (_, page_vm, navigated) = ConcurrentParseTimeRuntime::bootstrap_page_vm_from_state_on_fresh_local_task(
                    PageId::new_for_testing(1), JsLocalExecutor::new(), loader, env,
                    PageVmRuntimeHooks::standalone_without_owner_reservation_for_test(), state,
                    Instant::now(), "charset test bootstrap closed",
                ).await.unwrap();
                assert!(!navigated);
                assert_eq!(page_vm.vm().snapshot_live_document().document_title(), expected, "{mime}");
            }
        }).await;
    }

    #[test]
    fn response_document_dispatch_distinguishes_text_from_html_and_xml() {
        for (mime, text) in [
            ("application/json", true),
            ("application/problem+json", true),
            ("text/plain; charset=gbk", true),
            ("text/javascript", true),
            ("text/html", false),
            ("application/xhtml+xml", false),
            ("application/xml", false),
            ("text/xml", false),
        ] {
            let (state, _) = response_document_parser(
                Url::parse("https://example.test/data").unwrap(),
                &[("Content-Type".to_owned(), mime.as_bytes().to_vec())],
                &default_test_page_vm_env_config(),
            )
            .unwrap();
            assert_eq!(state.is_text_document, text, "{mime}");
        }
    }

    #[tokio::test]
    async fn text_document_does_not_preload_literal_script_tags() {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
            .expect("default loader");
        let runtime_hooks = PageVmRuntimeHooks::standalone_without_owner_reservation_for_test();
        for (mime, nosniff, expected_preload) in [
            (Some("text/plain"), false, false),
            (Some("application/json"), false, false),
            (Some("text/html"), false, true),
            (Some("text/html"), true, true),
            (None, true, false),
            (Some("invalid"), true, false),
        ] {
            let mut headers = Vec::new();
            if let Some(mime) = mime {
                headers.push(("Content-Type".to_owned(), mime.as_bytes().to_vec()));
            }
            if nosniff {
                headers.push(("X-Content-Type-Options".to_owned(), b"nosniff".to_vec()));
            }
            let (mut state, _) = response_document_parser(
                Url::parse("https://example.test/data").unwrap(),
                &headers,
                &default_test_page_vm_env_config(),
            )
            .unwrap();
            state.buffered_document_preloads.bind_resource_runtime(
                runtime_hooks.owner_wake(),
                runtime_hooks.resource_task_runner(),
            );
            scan_prebootstrap_html_chunk_into_state(
                &mut state,
                &loader,
                "<script defer src='/literal.js'></script>",
                None,
            );
            assert_eq!(
                state.buffered_document_preloads.entries.contains_key(
                    &classic_preload_key_for_streaming_test("https://example.test/literal.js")
                ),
                expected_preload,
                "{mime:?}, nosniff={nosniff}",
            );
        }
    }

    #[tokio::test]
    async fn external_raw_document_body_source_collects_chunks_and_completion() {
        let (completion_tx, completion_rx) = oneshot::channel();
        let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
        let producer = tokio::spawn(async move {
            body_tx.send(b"hel".to_vec()).await.unwrap();
            body_tx.send(b"lo".to_vec()).await.unwrap();
            drop(body_tx);
            completion_tx.send(Ok(())).unwrap();
        });

        let mut source = RawDocumentBodySource::External(raw_body);
        let body = collect_streaming_raw_body(&mut source)
            .await
            .expect("external body source should collect");
        producer.await.expect("producer should finish");

        assert_eq!(body, b"hello");
    }

    fn default_test_page_vm_env_config() -> PageVmEnvConfig {
        PageVmEnvConfig {
            window_identity: Default::default(),
            web_storage: crate::RendererWebStorageHandles::ephemeral(),
            root_frame_id: None,
            main_document_commit: None,
            top_level_storage_key: None,
            document_start_scripts: vec![],
            runtime_bindings: vec![],
            runtime_inspector_session_restore_snapshots: vec![],
            runtime_isolated_worlds: vec![],
            permission_overrides: vec![],
            extra_http_headers: Default::default(),
            navigator_identity: Default::default(),
            document_policy_container: Default::default(),
            document_default_language: None,
            document_last_modified: None,
            document_response_status: None,
            document_settings: Default::default(),
            network_offline: false,
            blocked_url_patterns: Vec::new(),
            indexed_db_manager: None,
            storage_bucket_store: None,
            fetch_subresource_interception_classes: SubresourceInterceptionClasses::NONE,
            layout_configuration: moli_page_types::LayoutConfiguration {
                policy: moli_page_types::LayoutPolicy::default(),
                scrollbars_hidden: false,
                ..Default::default()
            },
            wpt_extensions_enabled: false,
            navigation_bootstrap_entry: None,
            about_document_state: None,
            history_policy_container: None,
            navigation_history_source: None,
            reserved_service_worker_client_id: None,
        }
    }

    fn prepared_external_classic_for_streaming_test(url: &str) -> PreparedScript {
        let url = Url::parse(url).expect("test script url");
        PreparedScript {
            source_fetch_timing: None,
            resource_timing_initiator_url: None,
            document_referrer_policy: None,
            position: 0,
            node_id: NodeId::new(1),
            kind: crate::types::ScriptKind::Classic,
            mode: crate::types::ScriptMode::Normal,
            source_kind: crate::types::ScriptSourceKind::External,
            fetch_metadata: crate::planning::ScriptFetchMetadata::default(),
            source: ScriptSource::External,
            initiator_url: url.clone(),
            base_url: url.clone(),
            url,
            host_script_handle: None,
        }
    }

    fn classic_preload_key_for_streaming_test(url: &str) -> BufferedScriptPreloadKey {
        BufferedScriptPreloadKey::new(
            Url::parse(url).expect("test preload url"),
            crate::types::ScriptKind::Classic,
            &crate::planning::ScriptFetchMetadata::default(),
        )
        .expect("classic scripts are preloadable")
    }

    fn native_dom_has_element_id(dom: &moli_dom::native::NativeDom, id: &str) -> bool {
        dom.nodes()
            .iter()
            .filter_map(moli_dom::native::Node::as_element)
            .any(|element| element.attribute("id") == Some(id))
    }

    async fn read_http_request_head(stream: &mut tokio::net::TcpStream) -> std::io::Result<()> {
        let mut request = Vec::new();
        let mut byte = [0_u8; 1];
        loop {
            let read = stream.read(&mut byte).await?;
            if read == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "client closed before sending complete request",
                ));
            }
            request.push(byte[0]);
            if request.ends_with(b"\r\n\r\n") {
                return Ok(());
            }
        }
    }

    async fn spawn_single_script_server(body: &'static str) -> (Url, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test script server should bind");
        let addr = listener
            .local_addr()
            .expect("test script server should expose address");
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener
                .accept()
                .await
                .expect("test script server should accept one request");
            read_http_request_head(&mut stream)
                .await
                .expect("test script server should read request");
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream
                .write_all(response.as_bytes())
                .await
                .expect("test script server should write response");
        });
        (
            Url::parse(&format!("http://{addr}/later.js")).expect("test script url"),
            server,
        )
    }

    struct TestConcurrentParseTimeRuntime {
        runtime: ConcurrentParseTimeRuntime,
        _js_runtime_owner: crate::runtime::JsRuntimeOwner,
        _loader_owner: crate::network::ResourceRequestClientOwner,
    }

    impl std::ops::Deref for TestConcurrentParseTimeRuntime {
        type Target = ConcurrentParseTimeRuntime;

        fn deref(&self) -> &Self::Target {
            &self.runtime
        }
    }

    impl std::ops::DerefMut for TestConcurrentParseTimeRuntime {
        fn deref_mut(&mut self) -> &mut Self::Target {
            &mut self.runtime
        }
    }

    fn streaming_runtime_with_pending_parser_blocking_source_load(
        load: crate::planning::SharedScriptSourceLoad,
    ) -> TestConcurrentParseTimeRuntime {
        let js_runtime_owner = crate::JsRuntime::initialize();
        let final_url = Url::parse("https://example.test/").expect("test url");
        let loader_owner =
            ResourceRequestClient::new(&FetchConfig::default()).expect("default loader");
        let loader = loader_owner.handle();
        let mut state = ParseTimeDriverState::new_with_scripting_enabled_for_test(final_url);
        let parser_dom_host = state
            .parser_session
            .stream_handle()
            .borrow_mut()
            .take_parser_stream_dom_host();
        let local_executor = JsLocalExecutor::new();
        let runtime_hooks = PageVmRuntimeHooks::standalone_without_owner_reservation_for_test();
        state.buffered_document_preloads.bind_resource_runtime(
            runtime_hooks.owner_wake(),
            runtime_hooks.resource_task_runner(),
        );
        let mut page_vm = PageVm::new(
            PageId::new_for_testing(1),
            local_executor,
            &loader,
            &default_test_page_vm_env_config(),
            runtime_hooks,
            parser_dom_host,
            Instant::now(),
        )
        .expect("page vm");
        let script =
            prepared_external_classic_for_streaming_test("https://example.test/blocking.js");
        let parser_document_owner = page_vm
            .vm()
            .current_main_document_task_owner()
            .expect("main parser test owner");
        let load = page_vm.observe_main_parser_classic_source(&load);
        page_vm
            .vm_mut()
            .document_runtime
            .install_pending_main_parser_script(main_parser_blocking_classic_script_item(
                parser_document_owner,
                crate::parser_script::payload::ParserPreparedClassicScript::new(
                    crate::parser_script::payload::ParserClassicScriptMetadata::new(
                        script.node_id,
                        1,
                    ),
                    script,
                ),
                HashSet::new(),
                Some(PendingParserBlockingSourceLoad::ReusablePreload(load)),
            ));
        TestConcurrentParseTimeRuntime {
            runtime: ConcurrentParseTimeRuntime::new_parser_owner(
                loader,
                PageVmInitStage::Load,
                state,
                page_vm,
            ),
            _js_runtime_owner: js_runtime_owner,
            _loader_owner: loader_owner,
        }
    }

    #[tokio::test]
    async fn parser_moves_exclusive_source_and_preserves_a_shared_preload() {
        use crate::runtime::page_vm::PageSelectedTaskTestSelector::ResourceCompletion;
        use crate::runtime::phase_one::{
            parser_blocking_pending::PendingParsingBlockingClassicScriptRunner,
            parser_blocking_source::apply_pending_parser_blocking_source_load_if_ready,
        };
        tokio::task::LocalSet::new()
            .run_until(async {
                for shared in [false, true] {
                    let text = "window.loaded = true;".to_owned();
                    let original = text.as_ptr();
                    let load = SharedScriptSourceLoad::ready_ok(text);
                    let preload = shared.then(|| load.clone());
                    let mut fixture =
                        streaming_runtime_with_pending_parser_blocking_source_load(load);
                    let page = &mut fixture.runtime.page_vm;
                    let loader = page
                        .main_document_resource_loader()
                        .request_client()
                        .clone();
                    assert!(
                        page.run_exact_selected_page_task_for_test(ResourceCompletion, &loader)
                            .await
                            .unwrap()
                    );
                    let pending = page
                        .vm_mut()
                        .document_runtime
                        .take_pending_main_parser_script()
                        .unwrap();
                    let mut runner =
                        PendingParsingBlockingClassicScriptRunner::from_parser_blocking_script(
                            pending,
                        );
                    assert!(apply_pending_parser_blocking_source_load_if_ready(
                        page,
                        &mut runner
                    ));
                    let script = runner
                        .current_parser_blocking_script()
                        .unwrap()
                        .runner_script()
                        .unwrap();
                    let crate::planning::ScriptSource::Loaded(source) = &script.source else {
                        panic!("expected the delivered source");
                    };
                    assert_eq!(source, "window.loaded = true;");
                    if let Some(preload) = preload {
                        assert_eq!(
                            preload.try_outcome().unwrap().source_result.as_ref(),
                            Ok(source)
                        );
                    } else {
                        assert_eq!(source.as_ptr(), original);
                    }
                }
            })
            .await;
    }

    #[tokio::test]
    async fn earlier_parser_task_cannot_consume_a_later_script_completion() {
        use crate::page_task_queue::MainParserContinuationRequest;
        use crate::runtime::page_vm::PageSelectedTaskTestSelector::{
            MainParserContinuation, ResourceCompletion,
        };
        tokio::task::LocalSet::new()
            .run_until(async {
                let (finish, wait) = tokio::sync::oneshot::channel();
                let load = SharedScriptSourceLoad::spawn_for_test(async move {
                    wait.await.unwrap();
                    Ok("window.blocking = true;".into())
                });
                let mut fixture =
                    streaming_runtime_with_pending_parser_blocking_source_load(load.clone());
                let runtime = &mut fixture.runtime;
                let producer = runtime
                    .page_vm
                    .vm()
                    .document_runtime
                    .main_parser_continuation_producer()
                    .unwrap();
                let loader = runtime
                    .page_vm
                    .main_document_resource_loader()
                    .request_client()
                    .clone();
                assert_eq!(
                    producer.request().unwrap(),
                    MainParserContinuationRequest::Enqueued
                );
                // Another resource completes before our blocker. Neither an earlier
                // input task nor this unrelated terminal may release the blocker.
                let other = runtime
                    .page_vm
                    .observe_main_parser_classic_source(&SharedScriptSourceLoad::ready_ok("other"));
                finish.send(()).unwrap();
                load.wait_outcome().await;
                assert_eq!(
                    producer.request().unwrap(),
                    MainParserContinuationRequest::AlreadyQueued
                );
                assert!(
                    runtime
                        .page_vm
                        .run_exact_selected_page_task_for_test(MainParserContinuation, &loader)
                        .await
                        .unwrap()
                );
                assert!(runtime.has_unready_pending_parser_blocking_source_load());
                assert_eq!(
                    runtime.drive_owner_step().await.unwrap(),
                    OwnerStepProgress::BlockedOnParserScriptSourceLoad
                );

                assert!(
                    runtime
                        .page_vm
                        .run_exact_selected_page_task_for_test(ResourceCompletion, &loader)
                        .await
                        .unwrap()
                );
                assert!(other.get().is_some());
                assert!(runtime.has_unready_pending_parser_blocking_source_load());
                assert!(
                    !runtime
                        .page_vm
                        .vm()
                        .document_runtime
                        .has_main_parser_continuation_admission()
                );

                assert!(
                    runtime
                        .page_vm
                        .run_exact_selected_page_task_for_test(ResourceCompletion, &loader)
                        .await
                        .unwrap()
                );
                assert!(!runtime.has_unready_pending_parser_blocking_source_load());
                assert!(runtime.admit_selected_main_parser_continuation());
                assert!(!runtime.admit_selected_main_parser_continuation());
                assert!(!runtime.page_vm.has_ready_page_networking_task());
            })
            .await;
    }

    #[tokio::test]
    async fn document_open_discards_queued_parser_source() {
        use crate::runtime::page_vm::PageSelectedTaskTestSelector::ResourceCompletion;
        tokio::task::LocalSet::new()
            .run_until(async {
                let mut fixture = streaming_runtime_with_pending_parser_blocking_source_load(
                    SharedScriptSourceLoad::ready_ok("throw new Error('retired')"),
                );
                let old = fixture
                    .pending_parser_blocking_source_load()
                    .unwrap()
                    .clone();
                let loader = fixture
                    .page_vm
                    .main_document_resource_loader()
                    .request_client()
                    .clone();
                fixture.page_vm.vm_mut().eval("document.open()").unwrap();
                assert!(
                    fixture
                        .page_vm
                        .run_exact_selected_page_task_for_test(ResourceCompletion, &loader)
                        .await
                        .unwrap()
                );
                assert!(old.get().is_none());
                assert!(
                    !fixture
                        .page_vm
                        .vm()
                        .document_runtime
                        .has_main_parser_continuation_admission()
                );
            })
            .await;
    }

    #[tokio::test]
    async fn main_resource_failure_retires_the_document_owned_parser_script() {
        let load = crate::planning::SharedScriptSourceLoad::spawn_for_test(std::future::pending());
        let fixture = streaming_runtime_with_pending_parser_blocking_source_load(load);
        assert!(fixture.has_pending_parser_blocking_source_load());
        let page_vm = fixture.runtime.into_main_resource_load_failed_page_vm();
        assert!(
            page_vm
                .vm()
                .document_runtime
                .pending_main_parser_script()
                .is_none()
        );
        assert!(
            page_vm
                .vm()
                .document_runtime
                .main_parser_continuation_producer()
                .is_none()
        );
    }

    #[tokio::test]
    async fn parser_deferred_source_terminal_remains_retained_until_queue_observation() {
        let blocking_load =
            crate::planning::SharedScriptSourceLoad::spawn_for_test(std::future::pending());
        let mut runtime = streaming_runtime_with_pending_parser_blocking_source_load(blocking_load);
        let (later_ready_tx, later_ready_rx) = oneshot::channel();
        let later_load = crate::planning::SharedScriptSourceLoad::spawn_for_test(async move {
            later_ready_rx
                .await
                .expect("test should release the parser-deferred source");
            Ok("window.later = true;".to_owned())
        });
        let later_load_observer = later_load.clone();
        runtime
            .page_vm
            .page_task_queue
            .extend_post_parse_work([PostParsePageOwnedWork::document_script_work_with_blocking_signatures(
                crate::document_script_scheduler::PageOwnedDocumentScriptWork::script_waiting_for_source(
                    crate::document_script_scheduler::DocumentScriptExecutionLane::ClassicDefer,
                prepared_external_classic_for_streaming_test("https://example.test/later.js"),
                later_load,
                ),
                HashSet::new(),
            )]);

        assert!(
            runtime
                .page_vm
                .page_task_queue
                .post_parse_front()
                .is_some_and(PostParsePageOwnedWork::is_waiting_for_source_load),
            "parser-deferred work should remain source-blocked before its terminal arrives"
        );
        later_ready_tx
            .send(())
            .expect("parser-deferred source receiver should still be alive");
        let outcome = later_load_observer.wait_outcome().await;
        assert!(outcome.source_result.is_ok());
        assert!(
            runtime
                .page_vm
                .page_task_queue
                .complete_ready_source_loads()
        );
        assert!(
            !runtime
                .page_vm
                .page_task_queue
                .post_parse_front()
                .is_some_and(PostParsePageOwnedWork::is_waiting_for_source_load),
            "the retained terminal must be observable when the parser owner later inspects its queue"
        );
    }

    #[tokio::test]
    async fn parser_blocking_source_loaded_prescans_ready_chunks_without_parser_progress() {
        let load = crate::planning::SharedScriptSourceLoad::ready_ok("window.blocking = true;");
        let mut runtime = streaming_runtime_with_pending_parser_blocking_source_load(load);
        let (completion_tx, completion_rx) = oneshot::channel();
        let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
        body_tx
            .try_send(
                br#"<script defer src="/later.js"></script><body><div id="after-blocking">after</div>"#
                    .to_vec(),
            )
            .expect("ready body chunk should fit test channel");
        drop(body_tx);
        completion_tx.send(Ok(())).unwrap();
        let mut source = RawDocumentBodySource::External(raw_body);
        let headers: Vec<(String, Vec<u8>)> = vec![(
            "Content-Type".to_owned(),
            b"text/html; charset=utf-8".to_vec(),
        )];
        let mut decoder = DocumentStreamingDecoder::new(&headers);

        preload_scan_ready_streaming_raw_chunks(&mut runtime, &mut source, &mut decoder, None);

        assert!(
            runtime
                .state
                .buffered_document_preloads
                .entries
                .contains_key(&classic_preload_key_for_streaming_test(
                    "https://example.test/later.js"
                )),
            "ready chunks pre-scanned at source completion should feed the main-document preload scanner"
        );
        assert_eq!(
            runtime
                .state
                .parser_session
                .queued_chunk_count_for_testing(),
            1,
            "pre-scan should queue parser input instead of running the parser"
        );
        assert!(
            !native_dom_has_element_id(
                &runtime.page_vm.vm().snapshot_live_document(),
                "after-blocking"
            ),
            "pre-scanning ready chunks must not advance parser-visible DOM past the blocking script"
        );
    }

    #[tokio::test]
    async fn post_bootstrap_ready_chunk_preload_uses_service_worker_owner_wake() {
        let script_body = "window.later = true;";
        let (script_url, server) = spawn_single_script_server(script_body).await;
        let load = crate::planning::SharedScriptSourceLoad::ready_ok("window.blocking = true;");
        let mut runtime = streaming_runtime_with_pending_parser_blocking_source_load(load);
        let browser_context_owner = crate::runtime::RendererBrowserContextRuntime::new();
        let browser_context_runtime = browser_context_owner.handle();
        let document_url = Url::parse("https://example.test/").expect("test document url");
        let completion_queue = crate::page_task_queue::RendererPageServiceWorkerTestHarness::new();
        let client_id = browser_context_runtime.register_service_worker_client(
            document_url.clone().into(),
            moli_storage_key::MoliStorageKey::first_party_from_url(&document_url, None)
                .serialized_storage_key(),
            crate::service_worker_runtime::ServiceWorkerClientFrameType::TopLevel,
            Some(crate::native_bridge::WindowDocumentOwner::for_test(1)),
            completion_queue.sender(),
            None,
        );
        let (wake_tx, mut wake_rx) = tokio::sync::mpsc::unbounded_channel();
        let wake_page_id = PageId::new_for_testing(77);
        let owner_wake = crate::page_task_queue::RendererOwnerWakeSender::new(
            wake_tx,
            crate::runtime::RendererPageToken::new_for_testing(wake_page_id),
        );
        let service_worker_context = ServiceWorkerScriptPreloadContext::new(
            browser_context_runtime,
            client_id,
            document_url,
            Some(owner_wake),
        );
        let (completion_tx, completion_rx) = oneshot::channel();
        let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
        body_tx
            .try_send(
                format!(r#"<script defer src="{script_url}"></script><body>after"#).into_bytes(),
            )
            .expect("ready body chunk should fit test channel");
        drop(body_tx);
        completion_tx.send(Ok(())).unwrap();
        let mut source = RawDocumentBodySource::External(raw_body);
        let headers: Vec<(String, Vec<u8>)> = vec![(
            "Content-Type".to_owned(),
            b"text/html; charset=utf-8".to_vec(),
        )];
        let mut decoder = DocumentStreamingDecoder::new(&headers);

        preload_scan_ready_streaming_raw_chunks(
            &mut runtime,
            &mut source,
            &mut decoder,
            Some(&service_worker_context),
        );

        let preload = runtime
            .state
            .buffered_document_preloads
            .entries
            .load_for_key(&classic_preload_key_for_streaming_test(script_url.as_str()))
            .expect("ready chunk should create script preload");
        let outcome =
            tokio::time::timeout(std::time::Duration::from_secs(2), preload.wait_outcome())
                .await
                .expect("script preload should finish");
        assert_eq!(
            outcome
                .source_result
                .expect("script preload should load source"),
            script_body
        );
        let wake = tokio::time::timeout(std::time::Duration::from_secs(1), wake_rx.recv())
            .await
            .expect("service-worker-aware preload should signal owner wake")
            .expect("owner wake channel should remain open");
        assert_eq!(wake.page_id(), wake_page_id);
        assert!(matches!(
            wake,
            crate::page_task_queue::RendererOwnerWake::Page {
                source:
                    crate::page_task_queue::RendererOwnerWakeSource::ParseTimeDocumentScriptWork,
                ..
            }
        ));
        server.await.expect("test script server should finish");
        drop(completion_queue);
    }

    #[test]
    fn ready_raw_chunks_can_be_scanned_before_bootstrap_without_parser_input() {
        let (completion_tx, completion_rx) = oneshot::channel();
        let (body_tx, raw_body) = ExternalRawDocumentBodyStream::channel(completion_rx);
        body_tx.try_send(b"<html><body>".to_vec()).unwrap();
        body_tx.try_send(b"ready</body></html>".to_vec()).unwrap();
        drop(body_tx);
        completion_tx.send(Ok(())).unwrap();

        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
            .expect("test loader should construct");
        let mut source = RawDocumentBodySource::External(raw_body);
        let mut state = ParseTimeDriverState::new_with_scripting_enabled_for_test(
            Url::parse("https://example.test/").expect("test url"),
        );
        let headers: Vec<(String, Vec<u8>)> = vec![(
            "Content-Type".to_owned(),
            b"text/html; charset=utf-8".to_vec(),
        )];
        let mut decoder = DocumentStreamingDecoder::new(&headers);

        let chunks = prebootstrap_scan_ready_streaming_raw_chunks(
            &mut state,
            &mut source,
            &mut decoder,
            &loader,
            None,
        );

        assert_eq!(
            chunks,
            vec!["<html><body>".to_owned(), "ready</body></html>".to_owned()]
        );
        assert_eq!(state.parser_session.queued_chunk_count_for_testing(), 0);
    }

    #[test]
    fn response_document_parser_rejects_raw_downloads_before_html_bootstrap() {
        let url = Url::parse("https://example.test/file").unwrap();
        let env = default_test_page_vm_env_config();
        for (name, value) in [
            ("Content-Type", "application/octet-stream"),
            ("Content-Type", "Application/PDF; version=1.7"),
            ("Content-Disposition", "attachment; filename=report.html"),
        ] {
            let headers = [(name.to_owned(), value.as_bytes().to_vec())];
            assert!(
                response_document_parser(url.clone(), &headers, &env).is_err(),
                "{value}"
            );
        }
        let inline = [(
            "Content-Disposition".to_owned(),
            b"inline; filename=attachment.html".to_vec(),
        )];
        assert!(response_document_parser(url, &inline, &env).is_ok());
    }
}
