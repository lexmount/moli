//! Main-frame execution after the loader has selected an outcome. Only the
//! transport knows how to replay or spool bytes. The reservation, service
//! worker client, parser settings and commit all have one owner.

use super::*;

pub(super) type PreparedAction =
    NavigationAction<(RendererDocumentPreparationTarget, DocumentInput)>;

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

pub(super) struct DocumentResponse {
    head: ResponseHead,
    body: NavigationBody,
    progress: MainDocumentBodyNetworkProgress,
    network_error_page: Option<NetworkErrorPageNavigation>,
    // An image wrapper replaces only parser input, not the network resource.
    image: Option<(ResponseHead, CapturedBody)>,
}

impl DocumentResponse {
    pub(super) fn error_page(
        unreachable_url: Url,
        error: NavigationError,
        document: RawResponse,
        original: Option<MainDocumentBodyNetworkProgress>,
    ) -> Self {
        let mut page = NetworkErrorPageNavigation::new(error, unreachable_url);
        if let Some(progress) = original {
            page = page.with_response_progress(progress);
        }
        let (head, body) = captured_document_parts(document);
        let progress = MainDocumentBodyProgressSource::default()
            .body_network_progress_for_response_head(&head, NetworkObservationJournal::default());
        Self {
            head,
            body: NavigationBody::Captured {
                body,
                synthetic: true,
            },
            progress,
            network_error_page: Some(page),
            image: None,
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
        let action = NavigationPlan::captured(&mut head, body.len())
            .map_document(|input| (reservation, input));
        self.execute(
            engine,
            action,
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
        action: PreparedAction,
        head: ResponseHead,
        body: NavigationBody,
        journal: NetworkObservationJournal,
        started: Option<MainDocumentBodyNetworkProgress>,
    ) -> Result<NavigationLoadOutcome> {
        let (reservation, input) = match action {
            NavigationAction::Document(document) => document,
            NavigationAction::Retain(_) => {
                let (final_url, network_events) = self.without_document(head, journal);
                return Ok(NavigationLoadOutcome::NoContent(Box::new(
                    NoContentNavigation {
                        final_url,
                        network_events,
                    },
                )));
            }
            NavigationAction::Download(action) => {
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
        let progress = started.unwrap_or_else(|| {
            self.body_progress_source
                .body_network_progress_for_response_head(&head, journal)
        });
        let document = match input {
            DocumentInput::Generated {
                response,
                error: Some(error),
            } => {
                drop(body);
                DocumentResponse::error_page(head.final_url, error, *response, Some(progress))
            }
            input => {
                let image = match input {
                    DocumentInput::Response => None,
                    DocumentInput::Generated { response, .. } => {
                        Some(captured_document_parts(*response))
                    }
                };
                DocumentResponse {
                    head,
                    body,
                    progress,
                    network_error_page: None,
                    image,
                }
            }
        };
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
            head,
            body,
            progress,
            network_error_page,
            image,
        } = document;
        let load_inputs = self.load_inputs;
        let auxiliary_document_response = load_inputs
            .auxiliary_document_response
            .as_ref()
            .map(|producer| (producer.clone(), head.clone()));
        if let Some(page) = network_error_page.as_ref() {
            // Generated pages have no redirect chain of their own. The
            // renderer uses the last failed URL as its visible address.
            self.requested_url = page.unreachable_url().clone();
            self.body_progress_source = MainDocumentBodyProgressSource::default();
            self.reserved_service_worker_client = None;
        }
        let redirected = head.was_redirected();
        let response_headers =
            moli_fetch::DocumentHeaders::new(head.headers, &head.network_metadata.document_mime);
        let final_url = head.final_url;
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
        } = body.start(load_inputs, response_headers.clone(), image);
        let options = moli_core::runtime::DocumentPageLoadOptions {
            window_identity: load_inputs.window_identity.clone(),
            requested_url: self.requested_url.clone(),
            final_url: final_url.clone(),
            navigation_initiator_url: load_inputs.navigation_initiator_url.clone(),
            redirected,
            redirect_count: head.redirect_chain.len(),
            response_status: head.status,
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
                capture.abort();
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
            body_capture: Some(capture),
            body_completion_sink,
            body_progress_source: self.body_progress_source,
            body_network_progress_state: Some(progress),
            synthetic_body,
            requested_url: self.requested_url,
            final_url,
            request_method: self.request_method,
            request_headers: self.request_headers,
            response_status: head.status,
            response_headers,
            response_from_cache: head.from_cache,
            timing_started,
            main_document_commit,
            network_error_page,
        })
    }
}

struct ParserBody {
    capture: ResponseCommitBodyCapture,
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
        image: Option<(ResponseHead, CapturedBody)>,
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
                ParserBody {
                    capture: ResponseCommitBodyCapture {
                        task,
                        captured_body: None,
                        streaming_body: Some(streaming_body),
                    },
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
                    Some((image, bytes)) => (image.headers.into(), bytes),
                    None => (headers, body.clone()),
                };
                let task = spawn_captured_body_replay(parser_body, body_tx, completion_tx);
                ParserBody {
                    capture: ResponseCommitBodyCapture {
                        task,
                        captured_body: Some(body),
                        streaming_body: None,
                    },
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
