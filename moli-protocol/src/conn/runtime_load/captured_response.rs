use anyhow::Result;

use super::*;

/// A captured response's parser inputs and exact renderer reservation. Taking
/// this value ends protocol state access; preparation owns all of its waits.
pub(crate) struct PreparedCapturedNavigationResponse {
    reserved_service_worker_client: Option<moli_core::runtime::RendererReservedServiceWorkerClient>,
    engine: NavigationEngine,
    page_reservation: Option<RendererDocumentPreparationTarget>,
    load_inputs: TargetNavigationLoadInputs,
    requested_url: Url,
    request_method: String,
    request_headers: moli_fetch::RequestHeaders,
    head: ResponseHead,
    body: CapturedBody,
    network_observation_journal: NetworkObservationJournal,
    body_progress_source: MainDocumentBodyProgressSource,
}

pub(crate) struct PreparedNavigationLoadError {
    engine: NavigationEngine,
    page_reservation: RendererDocumentPreparationTarget,
    load_inputs: TargetNavigationLoadInputs,
    unreachable_url: Url,
    request_method: String,
    request_headers: moli_fetch::RequestHeaders,
    error_text: String,
}

impl PreparedNavigationLoadError {
    pub(crate) async fn run(mut self) -> Result<NavigationLoadOutcome> {
        prepare_network_error_page_navigation_with_engine_async(
            &mut self.engine,
            self.page_reservation,
            &self.load_inputs,
            self.unreachable_url,
            self.request_method,
            self.request_headers,
            self.error_text,
            RendererReplyBoundary::Stage,
        )
        .await
        .context("failed to prepare network error document")
    }
}

impl PreparedCapturedNavigationResponse {
    pub(crate) fn with_service_worker_client(
        mut self,
        client: Option<moli_core::runtime::RendererReservedServiceWorkerClient>,
    ) -> Self {
        self.reserved_service_worker_client = client;
        self
    }

    pub(crate) async fn run(mut self) -> Result<NavigationLoadOutcome> {
        if super::super::downloads::response_headers_indicate_download(&self.head.headers) {
            complete_auxiliary_download_response(&self.load_inputs, self.head.clone());
            let body = self
                .body
                .process_in_worker(|body| body.materialize_bytes())
                .await
                .context("failed to materialize captured download body")?;
            return Ok(NavigationLoadOutcome::download(
                CdpConnection::build_download_from_raw_response(
                    RawResponse::from_head_and_body(self.head, body),
                    self.network_observation_journal,
                    &self.body_progress_source,
                ),
            ));
        }
        if response_status_has_no_content(self.head.status) {
            return Ok(no_content_navigation_from_response(
                self.head,
                self.network_observation_journal,
                &self.body_progress_source,
            ));
        }
        if let Some(client) = self.reserved_service_worker_client.take() {
            let body = self
                .body
                .process_in_worker(|body| body.materialize_bytes())
                .await?;
            let response = moli_core::runtime::streaming_raw_response_from_raw_response(
                RawResponse::from_head_and_body(self.head, body),
            )?;
            return build_navigation_from_streaming_raw_response_with_engine_async(
                &mut self.engine,
                self.page_reservation
                    .expect("a Document response must reserve its renderer Page"),
                &self.load_inputs,
                self.requested_url,
                self.request_method,
                self.request_headers,
                response,
                self.network_observation_journal,
                None,
                Vec::new(),
                self.body_progress_source,
                None,
                Some(client),
                CommittedDocumentResourceSource::Synthetic,
                RendererReplyBoundary::Stage,
            )
            .await;
        }
        prepare_navigation_from_captured_raw_response_with_engine_async(
            &mut self.engine,
            self.page_reservation
                .expect("a Document response must reserve its renderer Page"),
            &self.load_inputs,
            self.requested_url,
            self.request_method,
            self.request_headers,
            self.head,
            self.body,
            self.body_progress_source,
            self.network_observation_journal,
            None,
            false,
            RendererReplyBoundary::Stage,
        )
        .await
        .map(NavigationLoadOutcome::response_commit_ready)
    }
}

impl CdpConnection {
    pub(crate) fn prepare_navigation_load_error(
        &mut self,
        token: Option<&DocumentNavigationToken>,
        navigation: &NavigationDispatchState,
        error: anyhow::Error,
    ) -> Result<PreparedNavigationLoadError> {
        let (unreachable_url, request_method, request_headers, error_text) =
            if let Some(network_error) = error.downcast_ref::<NavigationNetworkError>() {
                (
                    network_error.unreachable_url.clone(),
                    network_error.request_method.clone(),
                    network_error.request_headers.clone(),
                    network_error.kind.error_text().to_owned(),
                )
            } else if let Some(crate::automation::DevToolsRequestFailure::Failed(error_text)) =
                error.downcast_ref::<crate::automation::DevToolsRequestFailure>()
            {
                // Simulating a request failure commits the same browser-owned
                // error Document as a transport failure. Aborted remains a
                // cancellation and never reaches this preparation path.
                (
                    navigation.requested_url.clone(),
                    navigation.request_method.clone(),
                    navigation.request_headers.clone(),
                    error_text.clone(),
                )
            } else if !moli_fetch::is_fetch_cancelled(&error)
                && let Some(failure) = error.downcast_ref::<NetworkFetchFailureContext>()
            {
                match failure.request_context() {
                    Some(request) => (
                        request.current_url().clone(),
                        request.request_method().to_owned(),
                        request.request_headers().clone(),
                        failure.network_error_text().to_owned(),
                    ),
                    None => (
                        navigation.requested_url.clone(),
                        navigation.request_method.clone(),
                        navigation.request_headers.clone(),
                        failure.network_error_text().to_owned(),
                    ),
                }
            } else {
                return Err(error);
            };
        let load_inputs = self.navigation_load_inputs_for_navigation(token, navigation)?;
        let engine = self.navigation_engine_handle_for_load_inputs(&load_inputs);
        let page_reservation =
            self.reserve_renderer_page_for_owner(&navigation.owner, &load_inputs, &engine);
        Ok(PreparedNavigationLoadError {
            engine,
            page_reservation,
            load_inputs,
            unreachable_url,
            request_method,
            request_headers,
            error_text,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_captured_navigation_response(
        &mut self,
        token: Option<&DocumentNavigationToken>,
        navigation: &NavigationDispatchState,
        mut head: ResponseHead,
        body: CapturedBody,
        network_observation_journal: NetworkObservationJournal,
        body_progress_source: MainDocumentBodyProgressSource,
        interception: Option<InterceptedResponseKind<'_>>,
    ) -> Result<PreparedCapturedNavigationResponse> {
        let load_inputs =
            self.prepare_navigation_response_head(token, navigation, &mut head, interception)?;
        Ok(self.prepare_captured_navigation_response_with_load_inputs(
            &navigation.owner,
            load_inputs,
            navigation.requested_url.clone(),
            navigation.request_method.clone(),
            navigation.request_headers.clone(),
            head,
            body,
            network_observation_journal,
            body_progress_source,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_synthetic_navigation_response(
        &mut self,
        token: Option<&DocumentNavigationToken>,
        navigation: &NavigationDispatchState,
        final_url: Url,
        response_status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        response_body: CapturedBody,
        initial_request_cookie_report: Option<StoredCookieQueryReport>,
        network_observation_journal: NetworkObservationJournal,
        body_progress_source: MainDocumentBodyProgressSource,
    ) -> Result<PreparedCapturedNavigationResponse> {
        let (load_inputs, head) = self.prepare_synthetic_navigation_head(
            token,
            navigation,
            final_url,
            response_status,
            response_headers,
            initial_request_cookie_report,
        )?;
        Ok(self.prepare_captured_navigation_response_with_load_inputs(
            &navigation.owner,
            load_inputs,
            navigation.requested_url.clone(),
            navigation.request_method.clone(),
            navigation.request_headers.clone(),
            head,
            response_body,
            network_observation_journal,
            body_progress_source,
        ))
    }

    pub(crate) fn prepare_synthetic_navigation_head(
        &mut self,
        token: Option<&DocumentNavigationToken>,
        navigation: &NavigationDispatchState,
        final_url: Url,
        response_status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        request_cookie_report: Option<StoredCookieQueryReport>,
    ) -> Result<(TargetNavigationLoadInputs, ResponseHead)> {
        let mut head = ResponseHead {
            status_text: None,
            cookie_set_reports: Vec::new(),
            final_url,
            status: response_status,
            headers: response_headers,
            request_cookie_report,
            redirected: !navigation.redirect_chain.is_empty(),
            redirect_chain: navigation.redirect_chain.clone(),
            from_cache: false,
            cache_state: Default::default(),
            negotiated_http_version: None,
        };
        let load_inputs = self.prepare_navigation_response_head(
            token,
            navigation,
            &mut head,
            Some(InterceptedResponseKind::Fulfill),
        )?;
        Ok((load_inputs, head))
    }

    fn prepare_navigation_response_head(
        &mut self,
        token: Option<&DocumentNavigationToken>,
        navigation: &NavigationDispatchState,
        head: &mut ResponseHead,
        interception: Option<InterceptedResponseKind<'_>>,
    ) -> Result<TargetNavigationLoadInputs> {
        let load_inputs = self.navigation_load_inputs_for_navigation(token, navigation)?;
        if let Some(kind) = interception {
            let client =
                self.ensure_resource_request_client_for_navigation_load_inputs(&load_inputs)?;
            let reports = apply_intercepted_navigation_response_effects(
                &client,
                &load_inputs,
                &navigation.requested_url,
                &navigation.request_method,
                &head.final_url,
                head.status,
                &head.headers,
                &head.redirect_chain,
                kind,
            )?;
            head.cookie_set_reports.extend(reports);
        }
        Ok(load_inputs)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_captured_navigation_response_with_load_inputs(
        &mut self,
        owner: &CommandOwnerScope,
        load_inputs: TargetNavigationLoadInputs,
        requested_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        head: ResponseHead,
        body: CapturedBody,
        network_observation_journal: NetworkObservationJournal,
        body_progress_source: MainDocumentBodyProgressSource,
    ) -> PreparedCapturedNavigationResponse {
        let engine = self.navigation_engine_handle_for_load_inputs(&load_inputs);
        let page_reservation =
            (!super::super::downloads::response_headers_indicate_download(&head.headers)
                && !response_status_has_no_content(head.status))
            .then(|| self.reserve_renderer_page_for_owner(owner, &load_inputs, &engine));
        PreparedCapturedNavigationResponse {
            reserved_service_worker_client: None,
            engine,
            page_reservation,
            load_inputs,
            requested_url,
            request_method,
            request_headers,
            head,
            body,
            network_observation_journal,
            body_progress_source,
        }
    }
}
