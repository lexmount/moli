use super::*;
use crate::css_resource_urls::StylesheetSubresourceTarget;

impl ScriptVm {
    pub(super) fn resolve_network_only_subresource_fetch(
        &mut self,
        mut pending: PendingSubresourceFetchState,
        request_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        request_body: Option<String>,
        response_status_text: Option<String>,
        skip_fetch_security_validation: bool,
        response_filter: Option<AsyncSubresourceFetchResponseFilter>,
        network_error_text: Option<String>,
        result: std::result::Result<crate::protocol_types::NavigationResponse, String>,
    ) -> Result<AsyncSubresourceFetchBodyActivity> {
        let detached_window_fetch = pending.continuation.is_detached_window_fetch();
        debug_assert!(
            detached_window_fetch || pending.execution_context.is_window_network_only(),
            "network-only completion must be an accepted fire-and-forget request or detached Fetch"
        );
        self._context_host
            .borrow_mut()
            .record_deferred_pending_subresource_request_started(&mut pending);

        let result = if detached_window_fetch
            || matches!(
                pending.continuation,
                PendingSubresourceContinuation::Dictionary(_)
                    | PendingSubresourceContinuation::ResponsePreload(_)
                    | PendingSubresourceContinuation::Beacon(_)
            ) {
            result.and_then(|response| {
                if let Some(message) = detached_window_fetch_csp_response_failure_message(
                    &self._context_host,
                    &pending,
                    &response.head(),
                    skip_fetch_security_validation,
                    response_filter.as_ref(),
                ) {
                    return Err(message);
                }
                if !skip_fetch_security_validation {
                    crate::network_host::validate_fetch_response_security_policy_with_body(
                        &pending.request_origin,
                        &response.head(),
                        response.body_bytes(),
                        pending.request_mode,
                        pending.network_credentials_mode(),
                        pending.policy_context,
                        pending.load.request_client().web_security_disabled(),
                    )?;
                }
                validate_pending_window_fetch_integrity(
                    &pending,
                    &request_method,
                    &response,
                    response_filter.as_ref(),
                )?;
                Ok(response)
            })
        } else {
            result
        };

        let activity = if matches!(
            pending.continuation,
            PendingSubresourceContinuation::Beacon(_)
        ) {
            let head = result.as_ref().ok().map(|response| response.head());
            let body_size = result
                .as_ref()
                .map_or(0, |response| response.body_bytes().len());
            self.complete_beacon_timing(
                &mut pending,
                head.as_ref(),
                response_filter.as_ref(),
                body_size,
            )?
        } else {
            self.complete_response_preload(
                &mut pending,
                response_filter.as_ref(),
                skip_fetch_security_validation,
                &result,
            )?
        };
        match result {
            Ok(response) => {
                let network_request_headers = response
                    .network_request_headers()
                    .map(|headers| headers.to_vec());
                let request_cookie_report = response
                    .request_cookie_report
                    .clone()
                    .or_else(|| pending.info.request_cookie_report.clone());
                let response_body = SubresourceResponseBody::from_navigation_response(&response);
                let mut network_record = crate::types::SubresourceNetworkRecord::success_with_body(
                    pending.info.frame_id.clone(),
                    pending.info.document_url.clone(),
                    request_url,
                    request_method,
                    request_headers,
                    request_body,
                    pending.info.resource_type,
                    request_cookie_report,
                    response.redirect_chain,
                    response.final_url,
                    response.status,
                    response.headers,
                    response_body,
                    response.cookie_set_reports,
                )
                .with_from_cache(response.from_cache)
                .with_network_metadata(response.network_metadata.clone())
                .with_network_request_headers(network_request_headers)
                .with_request_initiator_type(pending.continuation.request_initiator_type())
                .with_request_body_bytes(pending.info.request_body_bytes.clone())
                .with_load_metadata(pending.info.load_metadata);
                if let Some(status_text) = response_status_text.as_deref() {
                    network_record = network_record.with_response_status_text(status_text);
                }
                if let Some(handle) = pending.info.network_request_handle {
                    network_record = network_record.with_request_handle(handle);
                }
                self._context_host
                    .borrow_mut()
                    .record_subresource_network(network_record);
            }
            Err(error_text) => {
                let error_text = network_error_text.as_deref().unwrap_or(&error_text);
                let mut network_record = crate::types::SubresourceNetworkRecord::failure(
                    pending.info.frame_id.clone(),
                    pending.info.document_url.clone(),
                    request_url,
                    request_method,
                    request_headers,
                    request_body,
                    pending.info.resource_type,
                    error_text.to_owned(),
                )
                .with_request_initiator_type(pending.continuation.request_initiator_type())
                .with_request_body_bytes(pending.info.request_body_bytes.clone())
                .with_load_metadata(pending.info.load_metadata);
                if let Some(handle) = pending.info.network_request_handle {
                    network_record = network_record.with_request_handle(handle);
                }
                self._context_host
                    .borrow_mut()
                    .record_subresource_network(network_record);
            }
        }
        tracing::debug!(
            internal_id = pending.info.internal_id,
            detached_owner = ?pending.execution_context.detached_window_fetch_identity(),
            accepted_context = ?pending.execution_context.window_network_only_identity(),
            accepted_document = ?pending.execution_context.window_document_network_only_identity(),
            "completed network-only subresource"
        );
        Ok(activity)
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_pending_event_source_fetch(
        &mut self,
        mut pending: PendingSubresourceFetchState,
        request_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        request_body: Option<String>,
        response_status_text: Option<String>,
        skip_fetch_security_validation: bool,
        response_filter: Option<AsyncSubresourceFetchResponseFilter>,
        network_error_text: Option<String>,
        result: std::result::Result<crate::protocol_types::NavigationResponse, String>,
    ) -> Result<AsyncSubresourceFetchBodyActivity> {
        self._context_host
            .borrow_mut()
            .record_deferred_pending_subresource_request_started(&mut pending);
        let context_host = self._context_host.clone();
        self.renderer_document_isolate
            .with_entered_renderer_document_isolate(|isolate| {
                let scope = pin!(v8::HandleScope::new(isolate));
                let scope = &mut scope.init();
                let context = v8::Local::new(
                    scope,
                    pending
                        .execution_context
                        .context_global()
                        .expect("EventSource completion must retain its V8 context"),
                );
                let scope = &mut v8::ContextScope::new(scope, context);
                if !window_subresource_realm_is_current(&context_host, scope, &pending) {
                    return Ok(AsyncSubresourceFetchBodyActivity::NoWindowRealmEntered);
                }
                let owner_async_scope = enter_subresource_owner_async_scope(
                    &context_host,
                    scope,
                    pending.execution_context.dispatch_scope(),
                );
                let event_source = match &pending.continuation {
                    PendingSubresourceContinuation::EventSource(request) => {
                        v8::Local::new(scope, &request.event_source)
                    }
                    _ => unreachable!("EventSource completion requires EventSource continuation"),
                };
                let request_handle = pending.info.network_request_handle;
                if let Some(timing) = pending.continuation.window_resource_timing_mut() {
                    if skip_fetch_security_validation {
                        timing.clear_initiator();
                    }
                    timing.response_started();
                    if let Some(native) = pending.load.response_timing() {
                        timing.observe_native_timing(native);
                    }
                }

                match result {
                    Err(error_text) => {
                        let error_text = network_error_text.unwrap_or(error_text);
                        let mut record = crate::types::SubresourceNetworkRecord::failure(
                            pending.info.frame_id.clone(),
                            pending.info.document_url.clone(),
                            request_url,
                            request_method,
                            request_headers,
                            request_body,
                            SubresourceResourceType::EventSource,
                            error_text,
                        );
                        if let Some(handle) = request_handle {
                            record = record.with_request_handle(handle);
                        }
                        context_host
                            .borrow_mut()
                            .record_subresource_network(record);
                        if let Some(timing) = pending.continuation.window_resource_timing_mut() {
                            crate::context_bootstrap::record_resource_performance_entry(
                                scope, timing.failed(&pending.info.url),
                            );
                        }
                        crate::network_host::fail_event_source_connection(
                            scope,
                            event_source,
                            if pending.continuation.csp_redirect_was_blocked() {
                                crate::network_host::EventSourceTerminalMode::Close
                            } else {
                                crate::network_host::EventSourceTerminalMode::Reconnect
                            },
                        );
                    }
                    Ok(response) => {
                        let security_error = document_connect_csp_response_failure_message(
                                scope,
                                &context_host,
                                &pending,
                                &response.head(),
                                skip_fetch_security_validation,
                                response_filter.as_ref(),
                            )
                        .or_else(|| {
                            (!skip_fetch_security_validation)
                                .then(|| {
                                    crate::network_host::validate_fetch_response_security_policy_with_body(
                                        &pending.request_origin,
                                        &response.head(),
                                        response.body_bytes(),
                                        pending.request_mode,
                                        pending.network_credentials_mode(),
                                        pending.policy_context,
                                    pending.load.request_client().web_security_disabled(),)
                                    .err()
                                })
                                .flatten()
                        });
                        if let Some(error_text) = security_error {
                            let mut record = crate::types::SubresourceNetworkRecord::failure(
                                pending.info.frame_id.clone(),
                                pending.info.document_url.clone(),
                                request_url,
                                request_method,
                                request_headers,
                                request_body,
                                SubresourceResourceType::EventSource,
                                error_text,
                            );
                            if let Some(handle) = request_handle {
                                record = record.with_request_handle(handle);
                            }
                            context_host
                                .borrow_mut()
                                .record_subresource_network(record);
                            if let Some(timing) = pending.continuation.window_resource_timing_mut() {
                                crate::context_bootstrap::record_resource_performance_entry(
                                    scope, timing.failed(&pending.info.url),
                                );
                            }
                            crate::network_host::fail_event_source_connection(
                                scope,
                                event_source,
                                crate::network_host::EventSourceTerminalMode::Close,
                            );
                        } else {
                            let head = response.head();
                            if let Some(entry) = super::streaming::window_streaming_response_timing(
                                &mut pending, &head, &request_method, None, response.body_bytes().len(),
                            ) {
                                crate::context_bootstrap::record_resource_performance_entry(scope, entry);
                            }
                            if let Some(handle) = request_handle {
                                context_host
                                    .borrow_mut()
                                    .record_subresource_response_started(
                                        crate::types::SubresourceResponseStarted::new(
                                            handle,
                                            response.redirect_chain.clone(),
                                            response.final_url.clone(),
                                            response.status,
                                            response.headers.clone(),
                                            response.cookie_set_reports.clone(),
                                        )
                                        .with_status_text(response_status_text)
                                        .with_from_cache(response.from_cache)
                                        .with_network_metadata(
                                            response.network_metadata.clone(),
                                        )
                                        .with_network_request_extra_info(
                                            response.network_request_extra_info().cloned(),
                                        ),
                                    );
                            }
                            if let Some(error_text) =
                                crate::network_host::event_source_response_error(&head)
                            {
                                if let Some(handle) = request_handle {
                                    context_host
                                        .borrow_mut()
                                        .record_subresource_body_finished(
                                            crate::types::SubresourceBodyFinished::failed(
                                                handle, error_text,
                                            ),
                                        );
                                }
                                crate::network_host::fail_event_source_connection(
                                    scope,
                                    event_source,
                                    crate::network_host::EventSourceTerminalMode::Close,
                                );
                            } else {
                                crate::network_host::open_event_source_connection(
                                    scope,
                                    event_source,
                                    &response.final_url,
                                );
                                let bytes = response.body_bytes();
                                if let Some(handle) = request_handle
                                    && !bytes.is_empty()
                                {
                                    context_host.borrow_mut().record_subresource_data_received(
                                        crate::types::SubresourceDataReceived::new(
                                            handle,
                                            bytes.len(),
                                            bytes.len(),
                                        ),
                                    );
                                }
                                let mut parser = crate::network_host::EventSourceParser::new(
                                    crate::network_host::event_source_last_event_id(
                                        scope,
                                        event_source,
                                    ),
                                    crate::network_host::event_source_reconnect_delay_ms(
                                        scope,
                                        event_source,
                                    ),
                                );
                                if crate::network_host::event_source_ready_state(scope, event_source)
                                    != crate::network_host::EVENT_SOURCE_CLOSED
                                {
                                    let messages = parser.push(bytes);
                                    dispatch_streaming_event_source_messages(
                                        &context_host,
                                        scope,
                                        event_source,
                                        request_handle,
                                        &messages,
                                    );
                                }
                                if crate::network_host::event_source_ready_state(scope, event_source)
                                    != crate::network_host::EVENT_SOURCE_CLOSED
                                {
                                    crate::network_host::update_event_source_stream_state(
                                        scope,
                                        event_source,
                                        parser.last_event_id(),
                                        parser.reconnect_delay_ms(),
                                    );
                                }
                                if let Some(handle) = request_handle {
                                    context_host.borrow_mut().record_subresource_body_finished(
                                        crate::types::SubresourceBodyFinished::ready_after_streaming(
                                            handle,
                                            SubresourceResponseBody::from_navigation_response(
                                                &response,
                                            ),
                                        ),
                                    );
                                }
                                if crate::network_host::event_source_ready_state(scope, event_source)
                                    != crate::network_host::EVENT_SOURCE_CLOSED
                                {
                                    crate::network_host::fail_event_source_connection(
                                        scope,
                                        event_source,
                                        crate::network_host::EventSourceTerminalMode::Reconnect,
                                    );
                                }
                            }
                        }
                    }
                }
                defer_subresource_owner_async_scope(
                    &context_host,
                    scope,
                    pending.execution_context.dispatch_scope(),
                    owner_async_scope,
                );
                Ok(AsyncSubresourceFetchBodyActivity::WindowRealmEntered)
            })
    }
    pub(super) fn resolve_pending_subresource_fetch_body(
        &mut self,
        pending: PendingSubresourceFetchState,
        request_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        request_body: Option<String>,
        response_status_text: Option<String>,
        skip_fetch_security_validation: bool,
        response_filter: Option<AsyncSubresourceFetchResponseFilter>,
        network_error_text: Option<String>,
        result: std::result::Result<crate::protocol_types::NavigationResponse, String>,
    ) -> Result<AsyncSubresourceFetchBodyActivity> {
        self.resolve_pending_subresource_fetch_completion(
            pending,
            request_url,
            request_method,
            request_headers,
            request_body,
            response_status_text,
            skip_fetch_security_validation,
            response_filter,
            network_error_text,
            None,
            result.into(),
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_pending_subresource_fetch_completion(
        &mut self,
        pending: PendingSubresourceFetchState,
        request_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        request_body: Option<String>,
        response_status_text: Option<String>,
        skip_fetch_security_validation: bool,
        response_filter: Option<AsyncSubresourceFetchResponseFilter>,
        network_error_text: Option<String>,
        body_is_null: Option<bool>,
        completion_result: AsyncSubresourceFetchResult,
    ) -> Result<AsyncSubresourceFetchBodyActivity> {
        self.resolve_pending_subresource_fetch_completion_with_record(
            pending,
            request_url,
            request_method,
            request_headers,
            request_body,
            response_status_text,
            skip_fetch_security_validation,
            response_filter,
            network_error_text,
            body_is_null,
            completion_result,
            None,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_pending_subresource_fetch_completion_with_record(
        &mut self,
        mut pending: PendingSubresourceFetchState,
        request_url: Url,
        request_method: String,
        request_headers: moli_fetch::RequestHeaders,
        request_body: Option<String>,
        response_status_text: Option<String>,
        skip_fetch_security_validation: bool,
        response_filter: Option<AsyncSubresourceFetchResponseFilter>,
        network_error_text: Option<String>,
        body_is_null: Option<bool>,
        completion_result: AsyncSubresourceFetchResult,
        mut supplied_network_record: Option<crate::types::SubresourceNetworkRecord>,
    ) -> Result<AsyncSubresourceFetchBodyActivity> {
        let completion_result = completion_result.bind_child_response(&mut pending.continuation);
        if skip_fetch_security_validation
            && let Some(timing) = pending.continuation.window_resource_timing_mut()
        {
            timing.clear_initiator();
        }
        let consumed_preload = match &completion_result {
            AsyncSubresourceFetchResult::PreloadFailure(_) => true,
            AsyncSubresourceFetchResult::Response(response)
            | AsyncSubresourceFetchResult::Image { response, .. }
            | AsyncSubresourceFetchResult::ChildDocumentResponse { response, .. } => {
                response.preload_state.is_consumed()
            }
            AsyncSubresourceFetchResult::Failure(_) => false,
        };
        let (supplied_parkable_image, result) = match completion_result {
            AsyncSubresourceFetchResult::Response(response) => (None, Ok(response)),
            AsyncSubresourceFetchResult::Image { response, encoded } => {
                (Some(encoded), Ok(response))
            }
            AsyncSubresourceFetchResult::Failure(error)
            | AsyncSubresourceFetchResult::PreloadFailure(error) => (None, Err(error)),
            AsyncSubresourceFetchResult::ChildDocumentResponse { .. } => {
                unreachable!("child response bound above")
            }
        };
        let response_filter = response_filter.or_else(|| {
            let fetch = pending.continuation.window_fetch()?;
            let response = result.as_ref().ok()?;
            crate::network_host::network_response_filter(
                &pending.request_origin,
                &response.head(),
                pending.request_mode,
                fetch.redirect_mode(),
                pending.load.request_client().web_security_disabled(),
            )
        });
        // Only intercepted Window requests stop after each network hop. The
        // transport and fulfilled responses share redirect validation, policy,
        // and the next Fetch pause; ordinary fetch streaming stays unchanged.
        let result = if !skip_fetch_security_validation
            && pending
                .continuation
                .window_fetch()
                .is_some_and(|fetch| fetch.intercepted_request.is_some())
            && let Ok(response) = &result
        {
            let request = super::pending_fetch::request_for_pending_subresource(
                &pending,
                &pending.info.url,
                &pending.info.method,
                pending.info.request_headers.clone(),
                pending.info.request_body_bytes.clone(),
            );
            match super::intercepted_redirects::follow_intercepted_redirect(
                request,
                response,
                &pending.info.document_url,
                pending.load.request_client().web_security_disabled(),
            ) {
                Ok(Some((request, redirect))) => {
                    return self.continue_intercepted_window_redirect(pending, request, redirect);
                }
                Ok(None) => result,
                Err(error) => Err(error),
            }
        } else {
            result
        };
        let trace_started = moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
        let trace_fields = async_subresource_trace_fields_for_pending(
            "completion",
            pending.info.internal_id,
            &pending,
        );
        trace_async_subresource_stage(
            "async_subresource_resolve_pending_start",
            trace_fields,
            trace_started,
        );
        if matches!(
            &pending.continuation,
            PendingSubresourceContinuation::ChildDocument(_)
        ) {
            let PendingSubresourceContinuation::ChildDocument(fetch) = pending.continuation else {
                unreachable!();
            };
            fetch.complete_response(result);
            return Ok(AsyncSubresourceFetchBodyActivity::NoWindowRealmEntered);
        }
        if pending.continuation.is_detached_window_fetch()
            || pending.execution_context.is_window_network_only()
        {
            return self.resolve_network_only_subresource_fetch(
                pending,
                request_url,
                request_method,
                request_headers,
                request_body,
                response_status_text,
                skip_fetch_security_validation,
                response_filter,
                network_error_text,
                result,
            );
        }
        if !window_subresource_owner_is_current(&self._context_host, &pending) {
            tracing::debug!(
                internal_id = pending.info.internal_id,
                owner = ?pending.execution_context.window_request_target().map(crate::native_bridge::WindowTaskTarget::owner),
                "discarded subresource completion for retired Window execution context"
            );
            return Ok(AsyncSubresourceFetchBodyActivity::NoWindowRealmEntered);
        }
        if pending.continuation.is_window_event_source() {
            return self.resolve_pending_event_source_fetch(
                pending,
                request_url,
                request_method,
                request_headers,
                request_body,
                response_status_text,
                skip_fetch_security_validation,
                response_filter,
                network_error_text,
                result,
            );
        }
        self._context_host
            .borrow_mut()
            .record_deferred_pending_subresource_request_started(&mut pending);
        let context_host = self._context_host.clone();
        let mut completed_web_font = None;
        let result = self.renderer_document_isolate.with_entered_renderer_document_isolate(|isolate| {
            let scope = pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = v8::Local::new(
                scope,
                pending
                    .execution_context
                    .context_global()
                    .expect("active subresource completion must retain its V8 context"),
            );
            let scope = &mut v8::ContextScope::new(scope, context);
            if !window_subresource_realm_is_current(&context_host, scope, &pending) {
                tracing::debug!(
                    internal_id = pending.info.internal_id,
                    expected_realm = ?pending.execution_context.realm_token(),
                    "discarded subresource completion for retired V8 realm"
                );
                return Ok(AsyncSubresourceFetchBodyActivity::NoWindowRealmEntered);
            }
            trace_async_subresource_stage(
                "async_subresource_context_entered",
                trace_fields,
                trace_started,
            );
            let owner_async_scope =
                enter_subresource_owner_async_scope(
                    &context_host,
                    scope,
                    pending.execution_context.dispatch_scope(),
                );

            let security_started = moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
            let mut opaque_response_blocked = false;
            let result = result.and_then(|response| {
                if let PendingSubresourceContinuation::FontFace(font) = &pending.continuation
                    && response.final_url != pending.info.url
                    && !font.redirect_state.was_checked(&response.final_url) {
                    let redirect_status = if response.redirect_chain.is_empty() {
                        ContentSecurityPolicyRedirectStatus::NoRedirect
                    } else { ContentSecurityPolicyRedirectStatus::FollowedRedirect };
                    let (reports, enforced) = font.policy.check_url(&pending.info.document_url, &response.final_url, redirect_status).into_violations();
                    let error = enforced.first().map(|violation| crate::document_runtime::document_content_security_policy_error_message(violation, "FontFace"));
                    for mut violation in reports.into_iter().chain(enforced) {
                        report_window_csp_redirect_violation(scope, &context_host, &font.report_context, &pending.info.url, &mut violation);
                    }
                    if let Some(error) = error {
                        return Err(error);
                    }
                }

                if let Some(message) = document_connect_csp_response_failure_message(
                        scope,
                        &context_host,
                        &pending,
                        &response.head(),
                        skip_fetch_security_validation,
                                response_filter.as_ref(),
                    )
                {
                    return Err(message);
                }
                if !skip_fetch_security_validation
                    && matches!(
                    pending.info.resource_type,
                    SubresourceResourceType::Audio
                        | SubresourceResourceType::Fetch
                        | SubresourceResourceType::Font
                        | SubresourceResourceType::Image
                        | SubresourceResourceType::Media
                        | SubresourceResourceType::TextTrack
                        | SubresourceResourceType::Video
                        | SubresourceResourceType::Xhr
                ) {
                    let supplied_snapshot = supplied_parkable_image
                        .as_ref()
                        .map(|image| {
                            image.payload.snapshot().map_err(|error| {
                                format!("failed to read image response bytes: {error}")
                            })
                        })
                        .transpose()?;
                    let response_body = supplied_snapshot
                        .as_ref()
                        .map_or_else(|| response.body_bytes(), AsRef::as_ref);
                    let validation = crate::network_host::validate_fetch_response_security_policy_with_body_classified(
                        &pending.request_origin,
                        &response.head(),
                        response_body,
                        pending.request_mode,
                        pending.network_credentials_mode(),
                        pending.policy_context,
                    pending.load.request_client().web_security_disabled(),);
                    match validation {
                        Ok(()) => {}
                        Err(crate::network_host::FetchResponseSecurityViolation::OpaqueResponseBlocked(_))
                            if pending.continuation.is_window_fetch() =>
                        {
                            opaque_response_blocked = true;
                        }
                        Err(violation) => return Err(violation.into_message()),
                    }
                }
                validate_pending_window_fetch_integrity(
                    &pending, &request_method, &response, response_filter.as_ref(),
                )?;
                Ok(response)
            });
            trace_async_subresource_stage(
                "async_subresource_security_checked",
                trace_fields,
                security_started,
            );

            let request_initiator_type = pending.continuation.request_initiator_type();
            match result {
                Ok(mut response) => {
                    let response_status = response.status;
                    let response_request_method = request_method.clone();
                    let parkable_image = (!opaque_response_blocked
                        && pending.info.resource_type == SubresourceResourceType::Image)
                        .then(|| {
                            supplied_parkable_image.clone().unwrap_or_else(|| {
                                let runner = pending.load.task_runner();
                                let image = pending
                                    .load
                                    .request_client()
                                    .parkable_image_manager(&runner)
                                    .from_frozen_bytes(response.take_body_bytes());
                                crate::resource::EncodedImage::uncached(image)
                            })
                        });
                    let request_cookie_report = response
                        .request_cookie_report
                        .clone()
                        .or_else(|| pending.info.request_cookie_report.clone());
                    let record_started =
                        moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
                    let mut network_record = supplied_network_record.take().unwrap_or_else(|| if opaque_response_blocked {
                        crate::types::SubresourceNetworkRecord::failure(
                            pending.info.frame_id.clone(),
                            pending.info.document_url.clone(),
                            request_url.clone(),
                            request_method,
                            request_headers,
                            request_body,
                            pending.info.resource_type,
                            crate::network_host::ABORTED_ERROR_TEXT.to_owned(),
                        )
                        .with_request_initiator_type(request_initiator_type)
                        .with_request_body_bytes(pending.info.request_body_bytes.clone())
                        .with_load_metadata(pending.info.load_metadata)
                    } else {
                        crate::types::SubresourceNetworkRecord::success_with_body(
                            pending.info.frame_id.clone(),
                            pending.info.document_url.clone(),
                            request_url.clone(),
                            request_method,
                            request_headers,
                            request_body,
                            pending.info.resource_type,
                            request_cookie_report,
                            response.redirect_chain.clone().into_iter().collect(),
                            response.final_url.clone(),
                            response.status,
                            response.headers.clone(),
                            parkable_image.as_ref().map_or_else(
                                || SubresourceResponseBody::from_navigation_response(&response),
                                |image| {
                                    SubresourceResponseBody::from_parkable_image(image.payload.clone())
                                },
                            ),
                            response.cookie_set_reports.clone(),
                        )
                        .with_from_cache(response.from_cache)
                        .with_network_metadata(response.network_metadata.clone())
                        .with_network_request_headers(
                            response.network_request_headers().map(|headers| headers.to_vec()),
                        )
                        .with_request_initiator_type(request_initiator_type)
                        .with_request_body_bytes(pending.info.request_body_bytes.clone())
                        .with_load_metadata(pending.info.load_metadata)
                    });
                    if !opaque_response_blocked
                        && let Some(status_text) = response_status_text.as_deref()
                    {
                        network_record =
                            network_record.with_response_status_text(status_text);
                    }
                    if let Some(handle) = pending.info.network_request_handle {
                        network_record = network_record.with_request_handle(handle);
                    }
                    context_host
                        .borrow_mut()
                        .record_subresource_network(network_record);
                    trace_async_subresource_stage(
                        "async_subresource_network_recorded",
                        trace_fields,
                        record_started,
                    );
                    if let PendingSubresourceContinuation::Fetch(fetch) = &pending.continuation
                        && let Some(native) = pending.load.response_timing()
                    {
                        fetch.resource_timing().observe_native_timing(native);
                    }
                    let response_head = response.head();
                    let mut metadata = crate::network_host::fetch_response_metadata(
                        &pending.request_origin,
                        &response_head,
                        pending.request_mode,
                        response_filter.as_ref(),
                        pending.load.request_client().web_security_disabled(),
                    );
                    if opaque_response_blocked {
                        metadata.response_type = crate::types::FetchResponseType::Opaque;
                        metadata.timing_allow_passed = false;
                    }
                    if let PendingSubresourceContinuation::Fetch(fetch) = &pending.continuation {
                        let entry = if opaque_response_blocked {
                            fetch.resource_timing().failed(fetch.initial_request_url())
                        } else {
                            fetch.resource_timing().completed(
                                fetch.initial_request_url(),
                                &response_head,
                                response.body_bytes().len(),
                                &metadata,
                                response_filter.as_ref(),
                            )
                        };
                        crate::context_bootstrap::record_resource_performance_entry(scope, entry);
                    }
                    let mut observable_response = response;
                    let continuation_started =
                        moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
                    match pending.continuation {
                        PendingSubresourceContinuation::Fetch(fetch) => {
                            let upload = fetch.upload.clone();
                            let resolver = fetch
                                .into_resolver()
                                .expect("detached keepalive completion is handled before V8 entry");
                            let resolver = v8::Local::new(scope, &resolver);
                            let (mut head, body) = observable_response.into_body();
                            if let Some(status_text) = response_status_text {
                                head.status_text = Some(status_text);
                            }
                            let body = if opaque_response_blocked {
                                moli_fetch::ResponseBody::materialized_bytes(Vec::new())
                            } else {
                                body
                            };
                            // ORB discards the internal body; request policy
                            // still selects opaque versus opaqueredirect.
                            // Preserve explicit service-worker filter overrides.
                            let response_obj = if body_is_null == Some(true) {
                                crate::network_host::build_null_body_fetch_response_object_with_metadata(scope, head, &metadata)
                            } else {
                                crate::network_host::build_fetch_response_object_from_body_source_with_metadata(
                                    scope,
                                    &response_request_method,
                                    head,
                                    body,
                                    &metadata,
                                )
                            };
                            resolver.resolve(scope, response_obj.into());
                            if let Some(upload) = upload { upload.finish(scope); }
                        }
                        PendingSubresourceContinuation::Xhr { xhr, timing, .. } => {
                            let body_size = observable_response.body_bytes().len();
                            let (mut head, body) = observable_response.into_body();
                            let filter = response_filter.unwrap_or_else(|| {
                                crate::network_host::FetchResponseRequest {
                                    method: &response_request_method,
                                    mode: pending.request_mode,
                                    redirect_mode: moli_fetch::RequestRedirectMode::Follow,
                                }.network_response_filter(
    &pending.request_origin,
    &head,
    pending.credentials_mode,
    pending.load.request_client().web_security_disabled(),
)
                            });
                            if let Some(timing) = timing {
                                if let Some(native) = pending.load.response_timing() {
                                    timing.observe_native_timing(native);
                                }
                                crate::context_bootstrap::record_resource_performance_entry(
                                    scope,
                                    timing.completed(
                                        &pending.info.url, &head, body_size, &metadata, Some(&filter),
                                    ),
                                );
                            }
                            head.headers = crate::network_host::xhr_response_headers_for_filter(
                                &pending.request_origin, &head, &filter, pending.credentials_mode,
                                pending.load.request_client().web_security_disabled(),
                            );
                            let xhr = v8::Local::new(scope, &xhr);
                            crate::network_host::apply_xhr_response_body_source_with_status_text(
                                scope,
                                xhr,
                                head,
                                body,
                                response_status_text.as_deref(),
                            );
                        }
                        PendingSubresourceContinuation::InputImage(input) => {
                            if let Some(native) = pending.load.response_timing() {
                                input.timing.observe_native_timing(native);
                            }
                            let body_size = parkable_image.as_ref().map_or_else(
                                || observable_response.body_bytes().len(),
                                |encoded| encoded.payload.len(),
                            );
                            let successful = parkable_image.as_ref().is_some_and(|encoded| {
                                crate::network_host::image_response_descriptor_from_parkable(
                                    &observable_response, &encoded.payload, false,
                                ).is_some()
                            });
                            let response_request = crate::network_host::FetchResponseRequest {
                                method: &response_request_method,
                                mode: pending.request_mode,
                                redirect_mode: moli_fetch::RequestRedirectMode::Follow,
                            };
                            let filter = response_filter.unwrap_or_else(|| {
                                response_request.network_response_filter(
    &pending.request_origin,
    &observable_response.head(),
    pending.credentials_mode,
    pending.load.request_client().web_security_disabled(),
)
                            });
                            crate::context_bootstrap::record_resource_performance_entry(scope,
                                input.timing.completed_for_request(
    &pending.info.url,
    &pending.request_origin,
    pending.request_mode,
    &observable_response.head(),
    body_size,
    Some(&filter),
    pending.load.request_client().web_security_disabled(),
),
                            );
                            context_host.borrow_mut().finish_input_image_request(
                                input.element, input.id, input.target, successful,
                            );
                        }
                        PendingSubresourceContinuation::Image {
                            image_handle,
                            sequence,
                            ..
                        } => {
                            let encoded = parkable_image
                                .as_ref()
                                .expect("an accepted image response must be parkable");
                            let origin_clean = if pending.info.url.scheme() == "file" {
                                metadata.response_type.is_readable()
                                    && (pending.request_origin.same_origin_url(&pending.info.url)
                                        || pending.load.request_client().web_security_disabled())
                                    && observable_response.final_url == pending.info.url
                                    && observable_response.redirect_chain.is_empty()
                            } else {
                                crate::network_host::image_response_origin_clean(
                                    &observable_response,
                                    &pending.request_origin,
                                    pending.request_mode,
                                    pending.credentials_mode,
                                    response_filter.as_ref(),
                                    pending.load.request_client().web_security_disabled(),
                                )
                            };
                            let network_timing = pending.load.response_timing().filter(|_| {
                                metadata.timing_allow_passed
                                    && response_filter.as_ref().is_none_or(|filter| {
                                        filter.service_worker_metadata().is_none()
                                    })
                            });
                            apply_image_subresource_terminal(
                                scope,
                                &context_host,
                                image_handle,
                                sequence,
                                pending.info.internal_id,
                                &pending.info.url,
                                ImageSubresourceTerminal::Response {
                                    response: &observable_response,
                                    encoded,
                                    origin_clean,
                                    network_timing: network_timing.as_ref(),
                                },
                            )
                        }
                        PendingSubresourceContinuation::Media {
                            media_handle,
                            sequence,
                        } => apply_media_subresource_terminal(
                            scope,
                            &context_host,
                            media_handle,
                            sequence,
                            pending.info.internal_id,
                            MediaSubresourceTerminal::Response {
                                origin_clean: crate::network_host::image_response_origin_clean(
    &observable_response,
    &pending.request_origin,
    pending.request_mode,
    pending.credentials_mode,
    response_filter.as_ref(),
    pending.load.request_client().web_security_disabled(),
),
                                response: &mut observable_response,
                            },
                        ),
                        PendingSubresourceContinuation::TextTrack {
                            track_handle,
                            sequence,
                        } => apply_text_track_subresource_terminal(
                            scope,
                            &context_host,
                            track_handle,
                            sequence,
                            pending.info.internal_id,
                            crate::network_host::text_track_response_terminal(
                                response_status,
                                observable_response.body_bytes(),
                            ),
                        ),
                        PendingSubresourceContinuation::FontFace(face) => {
                            crate::context_bootstrap::record_resource_performance_entry(
                                scope,
                                crate::context_bootstrap::ResourcePerformanceEntry::from_network_response(
                                    pending.info.url.as_str(), "css", None, &observable_response,
                                ),
                            );
                            let face = v8::Local::new(scope, &face.face);
                            let bytes = ((200..300).contains(&response_status) && !opaque_response_blocked)
                                .then(|| observable_response.body_bytes());
                            crate::context_bootstrap::finish_font_face_url_load(scope, face, bytes);
                        }
                        PendingSubresourceContinuation::SvgUse { load, timing, .. } => {
                            if !consumed_preload {
                                if let Some(native) = pending.load.response_timing() {
                                    timing.observe_native_timing(native);
                                }
                                let body_size = parkable_image.as_ref().map_or_else(
                                    || observable_response.body_bytes().len(),
                                    |encoded| encoded.payload.len(),
                                );
                                let entry = timing.completed(
                                    &pending.info.url,
                                    &response_head,
                                    body_size,
                                    &metadata,
                                    response_filter.as_ref(),
                                );
                                crate::context_bootstrap::record_resource_performance_entry(scope, entry);
                            }
                            let svg = (200..300).contains(&response_status)
                                && metadata.response_type.is_readable()
                                && pending.request_origin.same_origin_url(&observable_response.final_url)
                                && moli_web_mime::extract_response_mime_essence(&observable_response.headers)
                                    .as_deref()
                                    .is_some_and(moli_web_mime::is_svg_image_mime_essence);
                            let bytes = parkable_image
                                .as_ref()
                                .filter(|encoded| svg && encoded.payload.len() <= moli_image::MAX_ENCODED_SVG_BYTES)
                                .and_then(|encoded| encoded.payload.snapshot().ok());
                            context_host.borrow_mut().finish_svg_use_load(
                                &load,
                                bytes.as_deref().map(|bytes| (&observable_response.final_url, bytes)),
                            );
                        }
                        PendingSubresourceContinuation::StylesheetSubresource {
                            binding,
                            target,
                            timing,
                        } => {
                            if !consumed_preload && let Some(mut timing) = timing {
                                if skip_fetch_security_validation {
                                    timing.clear_initiator();
                                }
                                if let Some(native) = pending.load.response_timing() {
                                    timing.observe_native_timing(native);
                                }
                                let filter = response_filter.clone().unwrap_or_else(|| {
                                    crate::network_host::FetchResponseRequest {
                                        method: &response_request_method,
                                        mode: pending.request_mode,
                                        redirect_mode: moli_fetch::RequestRedirectMode::Follow,
                                    }.network_response_filter(
    &pending.request_origin,
    &observable_response.head(),
    pending.credentials_mode,
    pending.load.request_client().web_security_disabled(),
)
                                });
                                let body_size = parkable_image.as_ref().map_or_else(
                                    || observable_response.body_bytes().len(),
                                    |image| image.payload.len(),
                                );
                                let entry = timing.completed_for_request(
                                    &pending.info.url,
                                    &pending.request_origin,
                                    pending.request_mode,
                                    &observable_response.head(),
                                    body_size,
                                    Some(&filter),
                                    pending.load.request_client().web_security_disabled(),
                                );
                                let target = crate::native_bridge::WindowDocumentTaskTarget::new(
                                    crate::native_bridge::WindowDocumentOwner::Frame(binding.owner()),
                                    binding.child_handle().map_or(
                                        crate::native_bridge::OwnerDispatchScope::Top,
                                        crate::native_bridge::OwnerDispatchScope::Child,
                                    ),
                                );
                                context_host.borrow_mut().record_document_resource_timing(scope, target, entry);
                            }
                            completed_web_font = match target {
                                StylesheetSubresourceTarget::Image(identity) => {
                                    let encoded = parkable_image
                                        .as_ref()
                                        .expect("a CSS image response must be parkable");
                                    if let Some(identity) = identity {
                                        let descriptor = crate::network_host::image_response_descriptor_from_parkable(
                                            &observable_response, &encoded.payload,
                                            crate::network_host::image_response_origin_clean(
    &observable_response,
    &pending.request_origin,
    pending.request_mode,
    pending.credentials_mode,
    response_filter.as_ref(),
    pending.load.request_client().web_security_disabled(),
),
                                        );
                                        let _ = context_host
                                            .borrow_mut()
                                            .complete_stylesheet_css_image_response(
                                                &identity, descriptor, encoded.clone(),
                                            );
                                    }
                                    None
                                }
                                StylesheetSubresourceTarget::Font(font) => {
                                    let terminal = if (200..=299).contains(&response_status)
                                        && !opaque_response_blocked
                                    {
                                        crate::css_resource_urls::CompletedStylesheetWebFont::response(
                                            font,
                                            observable_response.clone_body_bytes(),
                                        )
                                    } else {
                                        crate::css_resource_urls::CompletedStylesheetWebFont::failure(font)
                                    };
                                    Some((binding, terminal))
                                }
                            };
                            apply_stylesheet_subresource_terminal(&context_host, binding);
                        }
                        PendingSubresourceContinuation::Dictionary(_)
                        | PendingSubresourceContinuation::ResponsePreload(_)
                        | PendingSubresourceContinuation::Beacon(_)
                        | PendingSubresourceContinuation::CspReport { .. }
                        | PendingSubresourceContinuation::EventSource(_)
                        | PendingSubresourceContinuation::WebSocket(..)
                        | PendingSubresourceContinuation::ChildDocument(_) => {}
                    }
                    trace_async_subresource_stage(
                        "async_subresource_continuation_delivered",
                        trace_fields,
                        continuation_started,
                    );
                }
                Err(error_text) => {
                    let network_error_text = network_error_text
                        .as_deref()
                        .or_else(|| {
                            crate::network_host::is_cors_policy_failure_message(&error_text)
                                .then_some(crate::network_host::FAILED_ERROR_TEXT)
                        })
                        .unwrap_or(&error_text);
                    let record_started =
                        moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
                    let mut network_record = supplied_network_record.take()
                        .filter(|record| matches!(record.outcome(), crate::types::SubresourceNetworkOutcome::Failure { .. }))
                        .unwrap_or_else(|| crate::types::SubresourceNetworkRecord::failure(
                        pending.info.frame_id.clone(),
                        pending.info.document_url.clone(),
                        request_url,
                        request_method,
                        request_headers,
                        request_body,
                        pending.info.resource_type,
                        network_error_text.to_owned(),
                    )
                    .with_request_initiator_type(request_initiator_type));
                    if let Some(handle) = pending.info.network_request_handle {
                        network_record = network_record.with_request_handle(handle);
                    }
                    context_host
                        .borrow_mut()
                        .record_subresource_network(network_record);
                    trace_async_subresource_stage(
                        "async_subresource_network_recorded",
                        trace_fields,
                        record_started,
                    );
                    let continuation_started =
                        moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
                    if !consumed_preload
                        && let Some(timing) = pending.continuation.window_resource_timing_mut()
                    {
                        if let Some(native) = pending.load.response_timing() {
                            timing.observe_native_timing(native);
                        }
                        crate::context_bootstrap::record_resource_performance_entry(
                            scope, timing.failed(&pending.info.url),
                        );
                    }
                    match pending.continuation {
                        PendingSubresourceContinuation::Fetch(fetch) => {
                            let upload = fetch.upload.clone();
                            let resolver = fetch
                                .into_resolver()
                                .expect("detached keepalive failure is handled before V8 entry");
                            let resolver = v8::Local::new(scope, &resolver);
                            let exception = v8_string(scope, &error_text)
                                .map(|message| v8::Exception::type_error(scope, message))
                                .unwrap_or_else(|| v8::undefined(scope).into());
                            resolver.reject(scope, exception);
                            if let Some(upload) = upload { upload.stop(scope, exception); }
                        }
                        PendingSubresourceContinuation::Xhr { xhr, .. } => {
                            let xhr = v8::Local::new(scope, &xhr);
                            crate::network_host::apply_xhr_failure(scope, xhr);
                        }
                        PendingSubresourceContinuation::InputImage(input) => {
                            context_host.borrow_mut().finish_input_image_request(
                                input.element, input.id, input.target, false,
                            );
                        }
                        PendingSubresourceContinuation::Image {
                            image_handle,
                            sequence,
                            ..
                        } => apply_image_subresource_terminal(
                            scope,
                            &context_host,
                            image_handle,
                            sequence,
                            pending.info.internal_id,
                            &pending.info.url,
                            if consumed_preload { ImageSubresourceTerminal::PreloadFailure } else { ImageSubresourceTerminal::Failure },
                        ),
                        PendingSubresourceContinuation::Media {
                            media_handle,
                            sequence,
                        } => apply_media_subresource_terminal(
                            scope,
                            &context_host,
                            media_handle,
                            sequence,
                            pending.info.internal_id,
                            MediaSubresourceTerminal::Failure,
                        ),
                        PendingSubresourceContinuation::TextTrack {
                            track_handle,
                            sequence,
                        } => apply_text_track_subresource_terminal(
                            scope,
                            &context_host,
                            track_handle,
                            sequence,
                            pending.info.internal_id,
                            PendingTextTrackLoadTerminal::FetchFailed,
                        ),
                        PendingSubresourceContinuation::FontFace(face) => {
                            let face = v8::Local::new(scope, &face.face);
                            crate::context_bootstrap::finish_font_face_url_load(scope, face, None);
                        }
                        PendingSubresourceContinuation::SvgUse { load, .. } => {
                            context_host.borrow_mut().finish_svg_use_load(&load, None);
                        }
                        PendingSubresourceContinuation::StylesheetSubresource {
                            binding,
                            target,
                            timing,
                        } => {
                            if !consumed_preload && let Some(mut timing) = timing {
                                if skip_fetch_security_validation {
                                    timing.clear_initiator();
                                }
                                if let Some(native) = pending.load.response_timing() {
                                    timing.observe_native_timing(native);
                                }
                                let entry = timing.failed(&pending.info.url);
                                let document_target = crate::native_bridge::WindowDocumentTaskTarget::new(
                                    crate::native_bridge::WindowDocumentOwner::Frame(binding.owner()),
                                    binding.child_handle().map_or(
                                        crate::native_bridge::OwnerDispatchScope::Top,
                                        crate::native_bridge::OwnerDispatchScope::Child,
                                    ),
                                );
                                context_host.borrow_mut().record_document_resource_timing(scope, document_target, entry);
                            }
                            completed_web_font = match target {
                                StylesheetSubresourceTarget::Image(identity) => {
                                    if let Some(identity) = identity {
                                        let _ = context_host
                                            .borrow_mut()
                                            .fail_stylesheet_css_image(&identity);
                                    }
                                    None
                                }
                                StylesheetSubresourceTarget::Font(font) => Some((
                                    binding,
                                    crate::css_resource_urls::CompletedStylesheetWebFont::failure(font),
                                )),
                            };
                            apply_stylesheet_subresource_terminal(&context_host, binding);
                        }
                        PendingSubresourceContinuation::Dictionary(_)
                        | PendingSubresourceContinuation::ResponsePreload(_)
                        | PendingSubresourceContinuation::Beacon(_)
                        | PendingSubresourceContinuation::CspReport { .. }
                        | PendingSubresourceContinuation::EventSource(_)
                        | PendingSubresourceContinuation::WebSocket(..)
                        | PendingSubresourceContinuation::ChildDocument(_) => {}
                    }
                    trace_async_subresource_stage(
                        "async_subresource_continuation_delivered",
                        trace_fields,
                        continuation_started,
                    );
                }
            }

            defer_subresource_owner_async_scope(
                &context_host,
                scope,
                pending.execution_context.dispatch_scope(),
                owner_async_scope,
            );
            Ok(AsyncSubresourceFetchBodyActivity::WindowRealmEntered)
        });
        if let Some((binding, web_font)) = completed_web_font {
            self.complete_document_web_font(binding, web_font);
        }
        trace_async_subresource_stage(
            "async_subresource_resolve_pending_done",
            trace_fields,
            trace_started,
        );
        result
    }
}
