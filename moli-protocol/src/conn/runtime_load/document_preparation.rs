//! Main-frame execution after the loader has selected an outcome. Only the
//! transport knows how to replay or spool bytes. The reservation, service
//! worker client, parser settings and commit all have one owner.

use super::*;

pub(super) struct NavigationPreparation<'a> {
    pub load_inputs: &'a TargetNavigationLoadInputs,
    pub requested_url: Url,
    pub request_method: String,
    pub request_headers: moli_fetch::RequestHeaders,
    pub reserved_service_worker_client:
        Option<moli_core::runtime::RendererReservedServiceWorkerClient>,
    pub body_progress_source: MainDocumentBodyProgressSource,
    pub reply_boundary: RendererReplyBoundary,
}

pub(super) struct StreamingBody {
    pub response: StreamingRawResponse,
    pub body_completion_sink: Option<BackgroundNavigationBodyCompletionSink>,
    pub resource_source: CommittedDocumentResourceSource,
    pub timing_started: Option<std::time::Instant>,
}

pub(super) enum NavigationBody {
    Streaming(Box<StreamingBody>),
    Captured { body: CapturedBody, synthetic: bool },
}

/// The renderer gets parser input. Only a real response owns a capture and
/// network progress, including when a data image uses a generated wrapper.
pub(super) struct DocumentResponse {
    final_url: Url,
    redirected: bool,
    redirect_count: usize,
    status: u16,
    headers: moli_fetch::DocumentHeaders,
    from_cache: bool,
    auxiliary_head: Option<ResponseHead>,
    parser: ParserBody,
    progress: Option<MainDocumentBodyNetworkProgress>,
    network_error_page: Option<NetworkErrorPageNavigation>,
}

impl DocumentResponse {
    pub(super) fn error_page(
        unreachable_url: Url,
        error: NavigationError,
        original: Option<(ResponseHead, MainDocumentBodyNetworkProgress)>,
    ) -> Self {
        let document = GeneratedDocument::error(&unreachable_url, &error);
        let mut page = NetworkErrorPageNavigation::new(error, unreachable_url);
        let (status, headers, from_cache) = if let Some((head, progress)) = original {
            page = page.with_response_progress(progress);
            (
                head.status,
                moli_fetch::DocumentHeaders::new(
                    head.headers,
                    &head.network_metadata.document_mime,
                ),
                head.from_cache,
            )
        } else {
            // The renderer uses zero when the request had no HTTP response.
            (0, moli_fetch::DocumentHeaders::default(), false)
        };
        let parser_headers = document.parser_headers();
        Self {
            final_url: document.url,
            redirected: false,
            redirect_count: 0,
            status,
            headers,
            from_cache,
            auxiliary_head: None,
            parser: ParserBody {
                capture: None,
                resource_source: CommittedDocumentResourceSource::Synthetic,
                body_completion_sink: None,
                timing_started: None,
                synthetic_body: true,
                headers: parser_headers,
                stream: moli_core::runtime::ExternalRawDocumentBodyStream::from_bytes(
                    document.markup.into_bytes(),
                ),
            },
            progress: None,
            network_error_page: Some(page),
        }
    }
}

impl<'a> NavigationPreparation<'a> {
    pub(super) fn local(
        load_inputs: &'a TargetNavigationLoadInputs,
        requested_url: Url,
        method: &str,
        request_headers: moli_fetch::RequestHeaders,
        reply_boundary: RendererReplyBoundary,
    ) -> Self {
        Self {
            load_inputs,
            requested_url,
            request_method: method.to_owned(),
            request_headers,
            reserved_service_worker_client: None,
            body_progress_source: MainDocumentBodyProgressSource::default(),
            reply_boundary,
        }
    }

    pub(super) async fn load_local(
        self,
        engine: &mut NavigationEngine,
        reservation: RendererDocumentPreparationTarget,
        mut head: ResponseHead,
        body: CapturedBody,
        synthetic: bool,
    ) -> Result<NavigationLoadOutcome> {
        let outcome = NavigationPlan::captured(&mut head, body.len());
        self.execute(
            engine,
            outcome,
            Some(reservation),
            head,
            NavigationBody::Captured { body, synthetic },
            NetworkObservationJournal::default(),
            None,
        )
        .await
    }

    pub(super) async fn execute(
        self,
        engine: &mut NavigationEngine,
        outcome: NavigationOutcome,
        reservation: Option<RendererDocumentPreparationTarget>,
        head: ResponseHead,
        body: NavigationBody,
        journal: NetworkObservationJournal,
        started: Option<MainDocumentBodyNetworkProgress>,
    ) -> Result<NavigationLoadOutcome> {
        let progress = |head: &ResponseHead, journal| {
            started.unwrap_or_else(|| {
                self.body_progress_source
                    .body_network_progress_for_response_head(head, journal)
            })
        };
        let document = match outcome {
            NavigationOutcome::Commit(source) => {
                let progress = progress(&head, journal);
                let auxiliary_head = self
                    .load_inputs
                    .auxiliary_document_response
                    .as_ref()
                    .map(|_| head.clone());
                let redirected = head.was_redirected();
                let headers = moli_fetch::DocumentHeaders::new(
                    head.headers,
                    &head.network_metadata.document_mime,
                );
                let image = (source == DocumentSource::Image)
                    .then(|| GeneratedDocument::image(&head.final_url));
                let parser = body.start(self.load_inputs, headers.clone(), image);
                DocumentResponse {
                    final_url: head.final_url,
                    redirected,
                    redirect_count: head.redirect_chain.len(),
                    status: head.status,
                    headers,
                    from_cache: head.from_cache,
                    auxiliary_head,
                    parser,
                    progress: Some(progress),
                    network_error_page: None,
                }
            }
            NavigationOutcome::ErrorPage(error) => {
                let progress = progress(&head, journal);
                drop(body);
                DocumentResponse::error_page(head.final_url.clone(), error, Some((head, progress)))
            }
            NavigationOutcome::Retain(_) => {
                let (final_url, network_events) = self.without_document(head, journal);
                return Ok(NavigationLoadOutcome::NoContent(Box::new(
                    NoContentNavigation {
                        final_url,
                        network_events,
                    },
                )));
            }
            NavigationOutcome::Download(action) => {
                let (final_url, events) = self.without_document(head, journal);
                let progress_transfer = match (action, body) {
                    (DownloadAction::Cancel, _) => {
                        CompletedDownloadProgressTransfer::new(Vec::new(), events)
                    }
                    (DownloadAction::Transfer, NavigationBody::Streaming(stream)) => {
                        CompletedDownloadProgressTransfer::new_streaming(stream.response, events)
                    }
                    (DownloadAction::Transfer, NavigationBody::Captured { body, .. }) => {
                        let bytes = body
                            .process_in_worker(|body| body.materialize_bytes())
                            .await
                            .context("failed to materialize captured download body")?;
                        CompletedDownloadProgressTransfer::new(bytes, events)
                    }
                };
                return Ok(NavigationLoadOutcome::download(DownloadNavigation {
                    final_url,
                    progress_transfer,
                }));
            }
        };
        let reservation = reservation.expect("document navigation reserves a renderer");
        self.prepare_document(engine, reservation, document)
            .await
            .map(NavigationLoadOutcome::response_commit_ready)
    }

    fn without_document(
        &self,
        head: ResponseHead,
        journal: NetworkObservationJournal,
    ) -> (Url, CompletedMainDocumentNetworkEvents) {
        complete_auxiliary_without_body(self.load_inputs, || head.clone());
        let extra = journal.has_response_observation_for_redirect_hop(head.redirect_chain.len());
        let events = CompletedMainDocumentNetworkEvents::new(
            head.request_cookie_report,
            head.status,
            head.headers,
            head.cookie_set_reports,
            head.redirect_chain,
            extra,
            head.from_cache,
        )
        .with_network_metadata(head.network_metadata)
        .with_network_observation_journal(journal);
        (
            head.final_url,
            self.body_progress_source
                .completed_body_network_events(events),
        )
    }

    pub(super) async fn prepare_document(
        mut self,
        engine: &mut NavigationEngine,
        reservation: RendererDocumentPreparationTarget,
        document: DocumentResponse,
    ) -> Result<ResponseCommitReady> {
        let DocumentResponse {
            final_url,
            redirected,
            redirect_count,
            status,
            headers: response_headers,
            from_cache,
            auxiliary_head,
            parser,
            progress,
            network_error_page,
        } = document;
        let load_inputs = self.load_inputs;
        let auxiliary_document_response = load_inputs
            .auxiliary_document_response
            .clone()
            .map(|producer| (producer, auxiliary_head));
        if let Some(page) = network_error_page.as_ref() {
            self.requested_url = page.unreachable_url().clone();
            self.reserved_service_worker_client = None;
        }
        let main_document_commit = load_inputs
            .main_document_commit_for_final_url(&final_url, redirected, network_error_page.as_ref())
            .map(Arc::new);
        let ParserBody {
            capture,
            resource_source,
            body_completion_sink,
            timing_started,
            synthetic_body,
            headers,
            stream,
        } = parser;
        let options = moli_core::runtime::DocumentPageLoadOptions {
            window_identity: load_inputs.window_identity.clone(),
            requested_url: self.requested_url.clone(),
            final_url: final_url.clone(),
            navigation_initiator_url: load_inputs.navigation_initiator_url.clone(),
            redirected,
            redirect_count,
            response_status: status,
            response_headers: headers,
            response_body: stream,
            document_start_scripts: load_inputs.document_start_scripts.clone(),
            runtime_bindings: load_inputs.runtime_bindings.clone(),
            runtime_inspector_session_restore_snapshots: load_inputs
                .runtime_inspector_session_restore_snapshots
                .clone(),
            extra_http_headers: load_inputs.extra_http_headers.clone(),
            script_execution_disabled: load_inputs.script_execution_disabled,
            bypass_content_security_policy: load_inputs.bypass_content_security_policy,
            emulated_media: load_inputs.emulated_media.clone(),
            viewport_surface: load_inputs.viewport_surface,
            network_offline: load_inputs.network_offline,
            blocked_url_patterns: load_inputs.blocked_url_patterns.clone(),
            fetch_subresource_interception_classes: load_inputs.fetch_subresource_interception,
            root_frame_id: load_inputs.root_frame_id.clone(),
            resource_source,
            main_document_commit: main_document_commit.as_deref().cloned(),
        };
        let started = std::time::Instant::now();
        let prepared_page = engine
            .prepare_streaming_document(
                reservation,
                load_inputs.page_storage_handles().into_navigation_storage(),
                options,
                self.reserved_service_worker_client,
                PageVmInitStage::DomContentLoaded,
                self.reply_boundary,
            )
            .await;
        let prepared_page = match prepared_page {
            Ok(page) => page,
            Err(error) => {
                if let Some(capture) = capture {
                    capture.abort();
                }
                return Err(
                    error.context(format!("failed to prepare page `{}`", self.requested_url))
                );
            }
        };
        if let Some(timing) = timing_started {
            tracing::info!(target: "moli_cdp_nav_timing", url = %self.requested_url, stage = "response_commit_ready",
                phase_ms = started.elapsed().as_millis(), elapsed_ms = timing.elapsed().as_millis());
        }
        Ok(ResponseCommitReady {
            stable_page_target: load_inputs
                .document_replacement
                .as_ref()
                .map(|replacement| replacement.identity.clone()),
            auxiliary_document_response,
            prepared_page: Some(prepared_page),
            body_capture: capture,
            body_completion_sink,
            body_progress_source: self.body_progress_source,
            body_network_progress_state: progress,
            synthetic_body,
            requested_url: self.requested_url,
            final_url,
            request_method: self.request_method,
            request_headers: self.request_headers,
            response_status: status,
            response_headers,
            response_from_cache: from_cache,
            timing_started,
            main_document_commit,
            network_error_page,
        })
    }
}

struct ParserBody {
    capture: Option<ResponseCommitBodyCapture>,
    resource_source: CommittedDocumentResourceSource,
    body_completion_sink: Option<BackgroundNavigationBodyCompletionSink>,
    timing_started: Option<std::time::Instant>,
    synthetic_body: bool,
    headers: moli_fetch::DocumentHeaders,
    stream: moli_core::runtime::ExternalRawDocumentBodyStream,
}

impl NavigationBody {
    fn start(
        self,
        load_inputs: &TargetNavigationLoadInputs,
        headers: moli_fetch::DocumentHeaders,
        image: Option<GeneratedDocument>,
    ) -> ParserBody {
        let (completion_tx, completion_rx) = oneshot::channel();
        let (body_tx, stream) =
            moli_core::runtime::ExternalRawDocumentBodyStream::channel(completion_rx);
        match self {
            Self::Streaming(transfer) => {
                let streaming_body = StreamingMainDocumentCapture::default();
                let pool = load_inputs
                    .renderer_runtime
                    .current_browser_resource_runtime()
                    .ok()
                    .and_then(|runtime| runtime.disk_pool());
                let task = spawn_streaming_body_capture(
                    transfer.response,
                    CapturedBodyWriter::with_disk_pool(pool),
                    body_tx,
                    completion_tx,
                    streaming_body.clone(),
                );
                let (headers, stream) = match image {
                    Some(image) => (
                        image.parser_headers(),
                        moli_core::runtime::ExternalRawDocumentBodyStream::from_bytes(
                            image.markup.into_bytes(),
                        ),
                    ),
                    None => (headers, stream),
                };
                ParserBody {
                    capture: Some(ResponseCommitBodyCapture {
                        task,
                        captured_body: None,
                        streaming_body: Some(streaming_body),
                    }),
                    resource_source: transfer.resource_source,
                    body_completion_sink: transfer.body_completion_sink,
                    timing_started: transfer.timing_started,
                    synthetic_body: false,
                    headers,
                    stream,
                }
            }
            Self::Captured { body, synthetic } => {
                let (headers, parser_body) = match image {
                    Some(image) => (
                        image.parser_headers(),
                        CapturedBody::from_bytes(image.markup.into_bytes()),
                    ),
                    None => (headers, body.clone()),
                };
                let task = spawn_captured_body_replay(parser_body, body_tx, completion_tx);
                ParserBody {
                    capture: Some(ResponseCommitBodyCapture {
                        task,
                        captured_body: Some(body),
                        streaming_body: None,
                    }),
                    resource_source: CommittedDocumentResourceSource::Synthetic,
                    body_completion_sink: None,
                    timing_started: None,
                    synthetic_body: synthetic,
                    headers,
                    stream,
                }
            }
        }
    }
}
