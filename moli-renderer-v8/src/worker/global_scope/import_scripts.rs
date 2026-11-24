use super::*;
use crate::content_security_policy::{
    ContentSecurityPolicyDisposition, ContentSecurityPolicyRedirectStatus,
    ContentSecurityPolicyResourceKind, ContentSecurityPolicySourceLocation,
    InheritedContentSecurityPolicy,
    content_security_policy_url_violation_for_checked_url_with_redirect_status_disposition_and_reporting_endpoints,
};
use moli_url::WebOrigin;

pub(super) struct WorkerImportScriptSource {
    pub(super) final_url: Url,
    pub(super) source: Arc<str>,
    pub(super) muted_errors: bool,
    resource: Option<crate::worker::WorkerScriptResource>,
}

fn resolve_import_script_url(
    state: Rc<RefCell<WorkerGlobalState>>,
    input: &str,
) -> Result<Url, WorkerImportScriptError> {
    let base_url = state.borrow().current_script_url.clone();
    let url = Url::parse(input)
        .or_else(|_| {
            base_url
                .as_ref()
                .ok_or(url::ParseError::RelativeUrlWithoutBase)
                .and_then(|base| base.join(input))
        })
        .map_err(|_| {
            WorkerImportScriptError::syntax(format!(
                "Failed to execute 'importScripts': invalid URL `{input}`."
            ))
        })?;
    match url.scheme() {
        "http" | "https" | "data" | "blob" => {}
        scheme => {
            return Err(WorkerImportScriptError::network(format!(
                "Failed to execute 'importScripts': URL scheme `{scheme}` is not allowed."
            )));
        }
    }
    Ok(url)
}

fn materialize_worker_import_source(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    script_url: &Url,
    blob_entry: Option<(String, String)>,
) -> Result<WorkerImportScriptSource, WorkerImportScriptError> {
    let csp = WorkerImportScriptCsp::capture(scope, state, script_url).map(Arc::new);
    if let Some(csp) = &csp {
        csp.check_url(script_url, ContentSecurityPolicyRedirectStatus::NoRedirect)
            .map_err(WorkerImportScriptError::network)?;
    }
    let service = {
        let state = state.borrow();
        match state.global_kind {
            WorkerGlobalKind::Service { version_id, .. } => state
                .service_worker_runtime
                .clone()
                .map(|runtime| (runtime, version_id)),
            _ => None,
        }
    };
    let timing_origin = worker_global_origin(scope).unwrap_or(WebOrigin::Opaque);
    let timing = crate::context_bootstrap::FetchResourceTiming::capture_for_initiator_type(
        scope,
        &timing_origin,
        "other",
    );
    let (service_worker, cached, updated, can_import_new) = {
        let state = state.borrow();
        (
            matches!(
                state.global_kind,
                super::super::thread::WorkerGlobalKind::Service { .. }
            ),
            state
                .service_worker_script_resources
                .get(script_url)
                .cloned(),
            state
                .service_worker_updated_script_resources
                .get(script_url)
                .cloned(),
            state.service_worker_can_import_new_scripts,
        )
    };
    if service_worker {
        let from_update_check = cached.is_none() && updated.is_some();
        let cached = match cached.clone() {
            Some(resource) => Some(resource),
            None => updated
                .transpose()
                .map_err(WorkerImportScriptError::network)?,
        };
        if let Some(resource) = &cached
            && let Some(script) = &resource.classic_script
        {
            if let Some(csp) = &csp {
                for url in &script.redirect_urls {
                    csp.check_url(url, ContentSecurityPolicyRedirectStatus::FollowedRedirect)
                        .map_err(WorkerImportScriptError::network)?;
                }
            }
            if from_update_check {
                state
                    .borrow_mut()
                    .service_worker_script_resources
                    .insert(script_url.clone(), resource.clone());
                report_service_worker_imported_script_loaded(state, resource.clone());
            }
            return Ok(WorkerImportScriptSource {
                final_url: resource.metadata.final_url.clone(),
                source: script.source.clone(),
                muted_errors: script.muted_errors,
                resource: Some(resource.clone()),
            });
        }
        if let Some((runtime, version)) = &service
            && let Some((mut resource, bytes)) = runtime
                .load_installed_script_for_run(*version, script_url)
                .map_err(WorkerImportScriptError::network)?
        {
            let final_url = resource.metadata.final_url.clone();
            let (_, source) = resource
                .clone()
                .into_installed_response(bytes)
                .into_text_parts();
            resource.retain_classic_script(source.into());
            let script = resource.classic_script.as_ref().unwrap();
            if let Some(csp) = &csp {
                for url in &script.redirect_urls {
                    csp.check_url(url, ContentSecurityPolicyRedirectStatus::FollowedRedirect)
                        .map_err(WorkerImportScriptError::network)?;
                }
            }
            return Ok(WorkerImportScriptSource {
                final_url,
                source: script.source.clone(),
                muted_errors: script.muted_errors,
                resource: None,
            });
        }
        if !can_import_new && cached.is_none() {
            return Err(WorkerImportScriptError::network(format!(
                "Failed to execute 'importScripts': `{script_url}` was not imported during installation."
            )));
        }
    }
    // The resource map uses the complete request URL. Fragments are excluded
    // only when obtaining the response body from the network or a local URL.
    let mut fetch_url = script_url.clone();
    fetch_url.set_fragment(None);
    let mut source = match fetch_url.scheme() {
        "data" => {
            let source =
                decode_data_url_script_source(&fetch_url, "Failed to execute 'importScripts'")
                    .map_err(WorkerImportScriptError::network)?;
            let mime_type =
                moli_web_mime::data_url_mime_type(fetch_url.as_str()).ok_or_else(|| {
                    WorkerImportScriptError::network(format!(
                        "Failed to execute 'importScripts': invalid data URL `{script_url}`."
                    ))
                })?;
            local_import_script(&fetch_url, source, mime_type, service_worker)?
        }
        "blob" => {
            let (body, mime_type) = blob_entry.ok_or_else(|| {
                WorkerImportScriptError::network(format!(
                    "Failed to execute 'importScripts': blob URL `{}` is unavailable.",
                    script_url
                ))
            })?;
            local_import_script(&fetch_url, body, mime_type, service_worker)?
        }
        "http" | "https" => {
            let (
                loader,
                initiator_url,
                request_origin,
                referrer_policy,
                network_partition_key,
                policy_context,
                controller,
            ) = {
                let state = state.borrow();
                (
                    state.loader.clone(),
                    state.current_script_url.clone(),
                    state.request_origin(),
                    state.referrer_policy.clone(),
                    state.network_partition_key.clone(),
                    state.policy_context,
                    (!service_worker)
                        .then(|| super::fetch::worker_service_worker_controller(&state, script_url))
                        .flatten(),
                )
            };
            let fetched = fetch_worker_import_source_blocking(
                loader,
                WorkerImportScriptRequest {
                    script_url: script_url.clone(),
                    initiator_url,
                    origin: request_origin,
                    referrer_policy,
                    network_partition_key,
                    policy_context,
                    controller,
                    response_csp: csp.clone(),
                    timing,
                    retain_install_source: service_worker,
                    redirect_check: csp.map(|csp| {
                        moli_fetch::RequestRedirectCheck::new(move |checked_url| {
                            csp.check_url(
                                checked_url,
                                ContentSecurityPolicyRedirectStatus::FollowedRedirect,
                            )
                        })
                    }),
                },
            )
            .map_err(WorkerImportScriptError::network)?;
            // Publish before evaluating the source, and before propagating
            // HTTP/MIME/network errors to the caller of importScripts().
            crate::context_bootstrap::record_resource_performance_entry(scope, fetched.timing);
            fetched.script.map_err(WorkerImportScriptError::network)?
        }
        scheme => {
            return Err(WorkerImportScriptError::network(format!(
                "Failed to execute 'importScripts': URL scheme `{scheme}` is not allowed."
            )));
        }
    };
    if service_worker && let Some(resource) = &mut source.resource {
        resource.metadata.request_url = script_url.clone();
        // Older profiles stored only hashes. Recover their content only when
        // the server still returns the installed bytes, never a new version.
        if cached.as_ref().is_some_and(|cached| {
            cached.metadata.body_sha256 != resource.metadata.body_sha256
                || cached.metadata.final_url != resource.metadata.final_url
        }) {
            return Err(WorkerImportScriptError::network(format!(
                "Failed to execute 'importScripts': the installed script `{script_url}` is unavailable."
            )));
        }
        state
            .borrow_mut()
            .service_worker_script_resources
            .insert(script_url.clone(), resource.clone());
        report_service_worker_imported_script_loaded(state, resource.clone());
    }
    Ok(source)
}

// Redirect checks run on the network thread. Keep the caller's location and
// an owned policy snapshot, and send violations back to the Worker's task queue.
struct WorkerImportScriptCsp {
    policy: InheritedContentSecurityPolicy,
    protected_url: Url,
    request_url: Url,
    location: ContentSecurityPolicySourceLocation,
    wake_tx: tokio::sync::mpsc::UnboundedSender<WorkerMessage>,
}

impl WorkerImportScriptCsp {
    fn capture(
        scope: &mut v8::PinScope<'_, '_>,
        state: &Rc<RefCell<WorkerGlobalState>>,
        request_url: &Url,
    ) -> Option<Self> {
        let (policy, protected_url, wake_tx) = {
            let state = state.borrow();
            (
                content_security_policy::worker_policy_snapshot(&state),
                state.current_script_url.clone()?,
                state.worker_wake_tx.clone(),
            )
        };
        if policy.header_policies.is_empty()
            && policy.meta_policies.is_empty()
            && policy.report_only_policies.is_empty()
        {
            return None;
        }
        Some(Self {
            policy,
            protected_url,
            request_url: request_url.clone(),
            location: ContentSecurityPolicySourceLocation::capture(scope),
            wake_tx,
        })
    }

    fn check_url(
        &self,
        checked_url: &Url,
        redirect_status: ContentSecurityPolicyRedirectStatus,
    ) -> Result<(), String> {
        let mut failure = None;
        for disposition in [
            ContentSecurityPolicyDisposition::Report,
            ContentSecurityPolicyDisposition::Enforce,
        ] {
            for (policy, report_uri_enabled) in self.policy.policies(disposition) {
                let Some(violation) = content_security_policy_url_violation_for_checked_url_with_redirect_status_disposition_and_reporting_endpoints(
                    std::slice::from_ref(policy),
                    self.policy.self_url.as_ref().unwrap_or(&self.protected_url),
                    checked_url,
                    &self.request_url,
                    ContentSecurityPolicyResourceKind::WorkerScript,
                    redirect_status,
                    disposition,
                    &self.policy.reporting_endpoints,
                ) else {
                    continue;
                };
                let mut violation = content_security_policy::worker_policy_violation(
                    &self.protected_url,
                    report_uri_enabled,
                    violation,
                );
                self.location.apply_to(&mut violation);
                if disposition == ContentSecurityPolicyDisposition::Enforce {
                    failure.get_or_insert_with(|| {
                        worker_content_security_policy_error_message(&violation, "importScripts")
                    });
                }
                let _ = self
                    .wake_tx
                    .send(WorkerMessage::DispatchContentSecurityPolicyViolation {
                        violation: Box::new(violation),
                        report: true,
                    });
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

fn local_import_script(
    script_url: &Url,
    source: String,
    mime_type: String,
    retain_install_source: bool,
) -> Result<WorkerImportScriptSource, WorkerImportScriptError> {
    let body = source.as_bytes();
    let headers = vec![(
        "Content-Type".to_owned(),
        moli_fetch::header_value_from_byte_string(&mime_type)
            .expect("serialized MIME types contain ByteStrings"),
    )];
    crate::worker::ensure_worker_script_mime_acceptable(script_url, &headers, body)
        .map_err(WorkerImportScriptError::network)?;
    let resource = retain_install_source.then(|| {
        let mut resource =
            crate::worker::WorkerScriptResource::new(crate::worker::WorkerScriptMetadata {
                request_url: script_url.clone(),
                final_url: script_url.clone(),
                kind: crate::worker::WorkerScriptResourceKind::JavaScript,
                status: 200,
                headers,
                body_len: body.len(),
                body_sha256: moli_crypto::sha256_hex(body),
                response_time_ms: 0,
                mime_type: Some(mime_type),
                classic_context: None,
            });
        resource.retain_classic_script(source.as_str().into());
        resource.stage_body(bytes::Bytes::copy_from_slice(body));
        resource
    });
    Ok(WorkerImportScriptSource {
        final_url: script_url.clone(),
        source: source.into(),
        muted_errors: false,
        resource,
    })
}

struct WorkerImportScriptRequest {
    script_url: Url,
    initiator_url: Option<Url>,
    origin: WebOrigin,
    referrer_policy: Option<String>,
    network_partition_key: Option<String>,
    policy_context: crate::types::SubresourcePolicyContext,
    retain_install_source: bool,
    controller: Option<(
        crate::service_worker_runtime::ServiceWorkerRuntimeService,
        crate::service_worker_runtime::ServiceWorkerClientId,
    )>,
    response_csp: Option<Arc<WorkerImportScriptCsp>>,
    redirect_check: Option<moli_fetch::RequestRedirectCheck>,
    timing: crate::context_bootstrap::FetchResourceTiming,
}

struct WorkerImportScriptFetch {
    script: Result<WorkerImportScriptSource, String>,
    timing: crate::context_bootstrap::ResourcePerformanceEntry,
}

fn fetch_worker_import_source_blocking(
    loader: crate::network::context::WorkerResourceLoader,
    request: WorkerImportScriptRequest,
) -> Result<WorkerImportScriptFetch, String> {
    let WorkerImportScriptRequest {
        script_url,
        initiator_url,
        origin,
        referrer_policy,
        network_partition_key,
        policy_context,
        retain_install_source,
        controller,
        response_csp,
        redirect_check,
        timing,
    } = request;
    let request_url = script_url.clone();
    let mut fetch_url = script_url.clone();
    fetch_url.set_fragment(None);
    let mut request = moli_fetch::Request::new("GET", fetch_url.as_str(), None, vec![])
        .map_err(|error| error.to_string())?
        .with_page_network_policy()
        .with_request_mode(RequestMode::NoCors)
        .with_credentials_mode(RequestCredentialsMode::SameOrigin)
        .with_script_fetch_metadata(moli_fetch::ScriptFetchRequestMetadata {
            document_referrer_policy: referrer_policy,
            ..moli_fetch::ScriptFetchRequestMetadata::default()
        })
        .with_network_partition_key(network_partition_key);
    if let Some(redirect_check) = redirect_check {
        request = request.with_redirect_check(redirect_check);
    }
    request = request.with_request_origin(origin.clone());
    if let Some(ref initiator_url) = initiator_url {
        request = request.with_initiator_url(initiator_url);
    }
    let response_started_at = Instant::now();
    let cancel = FetchCancelHandle::new();
    let load = loader
        .register_load(
            ResourceLoadKind::Script,
            ResourceLoadDisposition::Ordinary,
            Some(cancel.clone()),
        )
        .ok_or_else(|| "worker is shutting down".to_owned())?;
    let timing = Arc::new(parking_lot::Mutex::new(timing));
    let header_timing = timing.clone();
    let response = (|| {
        if moli_fetch::should_request_be_blocked_due_to_bad_port(&request.url) {
            return Err(format!(
                "worker import blocked by bad port: {}",
                request.url
            ));
        }
        if load
            .request_client()
            .page_network_policy()
            .snapshot()
            .blocks_url(&request.url)
        {
            return Err(crate::network_host::BLOCKED_BY_CLIENT_ERROR_TEXT.to_owned());
        }
        if let Some((service, client_id)) = controller {
            let client = load.request_client();
            let document_url = initiator_url
                .clone()
                .ok_or_else(|| "Worker settings are unavailable".to_owned())?;
            let runner = load.task_runner();
            let controlled_request = request.clone();
            let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
            runner.clone().spawn(async move {
                let fetch = service.fetch_subresource_for_client(
                    client_id,
                    document_url,
                    &controlled_request,
                    &client,
                    runner,
                    crate::service_worker_runtime::ServiceWorkerRequestDestination::Script,
                    SubresourceResourceType::Script,
                    policy_context,
                    Vec::new(),
                    cancel.clone(),
                );
                // Only native Service Worker replies can advance this
                // synchronous boundary; the importing realm stays paused.
                let result = service.await_synchronous_fetch(fetch, cancel).await;
                let _ = response_tx.send(result);
            });
            let response = {
                let _native_wait =
                    crate::v8_execution_watchdog::V8ExecutionWatchdog::pause_for_native_wait();
                response_rx.recv().map_err(|_| {
                    "worker import service worker response channel closed".to_owned()
                })??
            };
            if let Some(response) = response {
                timing.lock().response_started();
                return Ok((
                    Response::from(*response.response),
                    response.response_filter,
                    !response.from_network_fallback,
                ));
            }
        }
        loader
            .request_client()
            .fetch_cacheable_script_text_for_worker_blocking_boundary_with_load(
                request,
                load.clone(),
                move || header_timing.lock().response_started(),
            )
            .map(|response| (response, None, false))
            .map_err(|error| format!("failed to fetch worker import `{script_url}`: {error}"))
    })();
    load.finish();
    let (response, response_filter, from_service_worker) = match response {
        Ok(response) => response,
        Err(error) => {
            return Ok(WorkerImportScriptFetch {
                script: Err(error),
                timing: timing.lock().failed(&request_url),
            });
        }
    };
    let response_time_ms = response_started_at
        .elapsed()
        .as_millis()
        .min(u64::MAX as u128) as u64;
    let head = response.head();
    let web_security_disabled = loader.request_client().web_security_disabled();
    let metadata = crate::network_host::fetch_response_metadata(
        &origin,
        &head,
        RequestMode::NoCors,
        response_filter.as_ref(),
        web_security_disabled,
    );
    let muted_errors = !metadata.response_type.is_readable();
    let security_result = if from_service_worker {
        response_csp.as_ref().map_or(Ok(()), |csp| {
            csp.check_url(
                &head.final_url,
                if head.redirect_chain.is_empty() {
                    ContentSecurityPolicyRedirectStatus::NoRedirect
                } else {
                    ContentSecurityPolicyRedirectStatus::FollowedRedirect
                },
            )
        })
    } else {
        crate::network_host::validate_fetch_response_security_policy_with_body(
            &origin,
            &head,
            response.body_bytes(),
            RequestMode::NoCors,
            RequestCredentialsMode::SameOrigin,
            policy_context,
            web_security_disabled,
        )
    };
    let performance_entry = if security_result.is_ok() {
        if from_service_worker {
            timing.lock().clear_initiator();
        }
        timing.lock().completed(
            &request_url,
            &head,
            response.body_bytes().len(),
            &metadata,
            response_filter.as_ref(),
        )
    } else {
        timing.lock().failed(&request_url)
    };
    let response_validation = security_result.and_then(|()| {
        moli_fetch::ensure_http_status_success(response.final_url.as_str(), response.status, false)
            .map_err(|error| error.to_string())?;
        crate::worker::ensure_worker_script_mime_acceptable(
            &response.final_url,
            &response.headers,
            response.body_bytes(),
        )
    });
    if let Err(error) = response_validation {
        let error = if muted_errors {
            format!(
                "Failed to execute 'importScripts': The script at '{script_url}' failed to load."
            )
        } else {
            error
        };
        return Ok(WorkerImportScriptFetch {
            script: Err(error),
            timing: performance_entry,
        });
    }
    let (head, body, body_bytes) = response.into_parts();
    let mut resource = crate::worker::WorkerScriptResource::from_response_parts(
        request_url,
        &head,
        &body_bytes,
        response_time_ms,
    );
    let source: Arc<str> = body.into();
    if retain_install_source {
        resource.metadata.classic_context = Some(crate::worker::WorkerClassicScriptContext {
            muted_errors,
            redirect_urls: head
                .redirect_chain
                .iter()
                .map(|hop| hop.to_url.clone())
                .collect(),
        });
        resource.retain_classic_script(source.clone());
        resource.stage_body(body_bytes.into());
    }
    Ok(WorkerImportScriptFetch {
        script: Ok(WorkerImportScriptSource {
            final_url: head.final_url,
            source,
            muted_errors,
            resource: Some(resource),
        }),
        timing: performance_entry,
    })
}

use crate::worker::script_loading::report_service_worker_script_resource as report_service_worker_imported_script_loaded;

fn evaluate_worker_script(
    scope: &mut v8::PinScope<'_, '_>,
    request_url: &Url,
    script_url: &Url,
    script_source: &str,
    muted_errors: bool,
) -> Result<(), WorkerImportScriptError> {
    let source = v8::String::new(scope, script_source).ok_or_else(|| {
        WorkerImportScriptError::error(
            scope,
            format!("failed to allocate worker source for `{script_url}`"),
        )
    })?;
    let name = v8::String::new(scope, script_url.as_str()).expect("worker script origin");
    let sanitized_base = Url::parse("about:blank").expect("valid sanitized script base");
    let base_url = if muted_errors {
        &sanitized_base
    } else {
        script_url
    };
    let host_defined_options = crate::util::script_host_defined_options_with_fetch_metadata(
        scope,
        base_url,
        &crate::module_runtime::ModuleFetchMetadata::default(),
        muted_errors,
        Some(request_url),
    );
    let origin = v8::ScriptOrigin::new(
        scope,
        name.into(),
        0,
        0,
        false,
        -1,
        None,
        muted_errors,
        false,
        false,
        host_defined_options,
    );
    let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
    let mut scope = try_catch.init();
    let Some(script) = v8::Script::compile(&scope, source, Some(&origin)) else {
        if moli_v8_util::js::propagate_termination(&mut scope) {
            return Err(WorkerImportScriptError::Terminated);
        }
        if muted_errors {
            return Err(WorkerImportScriptError::network(
                "Failed to execute 'importScripts': A cross-origin script failed to execute."
                    .to_owned(),
            ));
        }
        let error = scope
            .exception()
            .map(|value| {
                let message = scope.message();
                annotate_worker_exception_location(&mut scope, value, message);
                WorkerImportScriptError::Exception(v8::Global::new(&scope, value))
            })
            .unwrap_or_else(|| {
                WorkerImportScriptError::error(
                    &mut scope,
                    format!("failed to compile `{script_url}`"),
                )
            });
        return Err(error);
    };
    let result = crate::script_execution::execute_compiled_script(&mut scope, script);
    if moli_v8_util::js::propagate_termination(&mut scope) {
        return Err(WorkerImportScriptError::Terminated);
    }
    if result.is_err() || scope.has_caught() {
        if muted_errors {
            return Err(WorkerImportScriptError::network(
                "Failed to execute 'importScripts': A cross-origin script failed to execute."
                    .to_owned(),
            ));
        }
        let error = scope
            .exception()
            .map(|value| {
                let message = scope.message();
                annotate_worker_exception_location(&mut scope, value, message);
                WorkerImportScriptError::Exception(v8::Global::new(&scope, value))
            })
            .unwrap_or_else(|| {
                WorkerImportScriptError::error(
                    &mut scope,
                    format!("failed to execute `{script_url}`"),
                )
            });
        return Err(error);
    }
    {
        let _checkpoint_scope = crate::script_cleanup::MicrotaskCheckpointScope::enter(&mut scope);
        moli_v8_util::js::pending::checkpoint(&mut scope)
            .map_err(|_| WorkerImportScriptError::Terminated)?;
        crate::context_bootstrap::run_end_of_microtask_checkpoint_tasks(&mut scope);
    }
    Ok(())
}

// ─── console ────────────────────────────────────────────────────────────────

pub(in crate::worker) const WORKER_EXCEPTION_SOURCE_SLOT: &str = "__moliWorkerExceptionSource";

pub(in crate::worker) const WORKER_EXCEPTION_LINE_SLOT: &str = "__moliWorkerExceptionLine";

pub(in crate::worker) const WORKER_EXCEPTION_COLUMN_SLOT: &str = "__moliWorkerExceptionColumn";

enum WorkerImportScriptError {
    Terminated,
    DomException { name: &'static str, message: String },
    Exception(v8::Global<v8::Value>),
}

impl WorkerImportScriptError {
    fn syntax(message: impl Into<String>) -> Self {
        Self::DomException {
            name: "SyntaxError",
            message: message.into(),
        }
    }

    fn network(message: impl Into<String>) -> Self {
        Self::DomException {
            name: "NetworkError",
            message: message.into(),
        }
    }

    fn error<'s>(scope: &mut v8::PinScope<'s, '_>, message: impl Into<String>) -> Self {
        let message = message.into();
        let value = v8_string(scope, &message)
            .map(|value| v8::Exception::error(scope, value))
            .unwrap_or_else(|| v8::Exception::error(scope, v8::String::empty(scope)));
        Self::Exception(v8::Global::new(scope, value))
    }

    fn throw(self, scope: &mut v8::PinScope<'_, '_>) {
        match self {
            Self::Terminated => {}
            Self::DomException { name, message } => {
                let exception = worker_dom_exception_value(scope, &message, name);
                scope.throw_exception(exception);
            }
            Self::Exception(value) => {
                let value = v8::Local::new(scope, value);
                scope.throw_exception(value);
            }
        }
    }
}

fn annotate_worker_exception_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    exception: v8::Local<'s, v8::Value>,
    message: Option<v8::Local<'s, v8::Message>>,
) {
    let Ok(object) = v8::Local::<v8::Object>::try_from(exception) else {
        return;
    };
    let source = message
        .and_then(|message| message.get_script_resource_name(scope))
        .and_then(|value| value.to_string(scope))
        .map(|value| value.to_rust_string_lossy(scope))
        .filter(|value| !value.is_empty());
    if let Some(source) = source
        && let Some(value) = v8_string(scope, &source)
    {
        set_worker_exception_location_if_missing(
            scope,
            object,
            WORKER_EXCEPTION_SOURCE_SLOT,
            value.into(),
        );
    }
    if let Some(line) = message.and_then(|message| message.get_line_number(scope)) {
        let value = v8::Number::new(scope, line as f64);
        set_worker_exception_location_if_missing(
            scope,
            object,
            WORKER_EXCEPTION_LINE_SLOT,
            value.into(),
        );
    }
    if let Some(column) = message.and_then(|message| message.get_start_column().checked_add(1)) {
        let value = v8::Number::new(scope, column as f64);
        set_worker_exception_location_if_missing(
            scope,
            object,
            WORKER_EXCEPTION_COLUMN_SLOT,
            value.into(),
        );
    }
}

fn set_worker_exception_location_if_missing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
    value: v8::Local<'s, v8::Value>,
) {
    if get_private_value(scope, object, slot).is_none() {
        set_private_value(scope, object, slot, value);
    }
}

pub(super) fn worker_import_scripts_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(state) = get_worker_state(scope) else {
        return;
    };
    if state.borrow().script_kind == crate::worker::thread::WorkerScriptKind::Module {
        throw_type_error(scope, "Module scripts don't support importScripts().");
        return;
    }
    let requirements = worker_trusted_types_for_script_requirements(scope).unwrap_or_default();
    let mut prepared = Vec::with_capacity(args.length() as usize);
    for i in 0..args.length() {
        let Some(specifier) = crate::context_bootstrap::trusted_script_url_string_or_throw(
            scope,
            args.get(i),
            requirements,
            "WorkerGlobalScope importScripts",
            "importScripts",
        ) else {
            return;
        };
        let resolved_url = match resolve_import_script_url(state.clone(), &specifier) {
            Ok(url) => url,
            Err(error) => {
                error.throw(scope);
                return;
            }
        };
        // Parsing a blob URL captures its entry before any imported script
        // can revoke it. Fetch validation still runs in execution order.
        let blob_entry = if resolved_url.scheme() == "blob" {
            let mut blob_url = resolved_url.clone();
            blob_url.set_fragment(None);
            crate::blob::object_url_body_and_type(blob_url.as_str())
        } else {
            None
        };
        prepared.push((resolved_url, blob_entry));
    }
    for (request_url, blob_entry) in prepared {
        let script = match materialize_worker_import_source(scope, &state, &request_url, blob_entry)
        {
            Ok(result) => result,
            Err(error) => {
                error.throw(scope);
                return;
            }
        };
        if let Err(error) = evaluate_worker_script(
            scope,
            &request_url,
            &script.final_url,
            &script.source,
            script.muted_errors,
        ) {
            error.throw(scope);
            return;
        }
    }
}
