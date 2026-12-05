use crate::types::AsyncSubresourceFetchResponseFilter;
use std::sync::Arc;

use moli_fetch::{Request, RequestRedirectCheck};
use parking_lot::Mutex;
use url::Url;

use crate::{
    content_security_policy::ContentSecurityPolicySourceLocation,
    context_bootstrap::{FetchResourceTiming, ResourcePerformanceEntry},
    document_runtime::{
        DocumentContentSecurityPolicyViolation, DocumentRequestPolicySnapshot,
        document_content_security_policy_error_message,
    },
    native_bridge::{OwnerDispatchScope, PageScriptHost},
    network::{ResourceServiceWorkerContext, loads::ResourceLoadLease},
    network_host::{FetchCspRedirectState, WindowCspReportRequestContext},
    page_task_queue::RendererResourceCompletionSender,
    protocol_types::NavigationResponse,
    service_worker_runtime::ServiceWorkerRequestDestination,
    types::SubresourceResourceType,
};

use super::{ModuleFetchMetadata, ModuleKind};

/// Native settings of the Document that starts one module fetch. Neither
/// caller realms nor element wrappers are retained by asynchronous transport.
pub(crate) struct NativeModuleFetchContext {
    policy: DocumentRequestPolicySnapshot,
    report_context: WindowCspReportRequestContext,
    redirects: FetchCspRedirectState,
    completion_tx: RendererResourceCompletionSender,
    source_location: Option<ContentSecurityPolicySourceLocation>,
    service_worker: ResourceServiceWorkerContext,
    request_origin: moli_url::WebOrigin,
    web_security_disabled: bool,
    destination: ServiceWorkerRequestDestination,
    resource_type: SubresourceResourceType,
    timing: Mutex<FetchResourceTiming>,
    entry: Mutex<Option<ResourcePerformanceEntry>>,
}

impl std::fmt::Debug for NativeModuleFetchContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeModuleFetchContext")
            .field("identity", &self.report_context.identity())
            .finish_non_exhaustive()
    }
}

impl NativeModuleFetchContext {
    pub(crate) fn capture(
        scope: &mut v8::PinScope<'_, '_>,
        host: &PageScriptHost,
        owner: OwnerDispatchScope,
        kind: ModuleKind,
        metadata: &ModuleFetchMetadata,
        source_location: Option<ContentSecurityPolicySourceLocation>,
    ) -> Option<Arc<Self>> {
        let loader = host.document_resource_loader_for_dispatch_scope(owner)?;
        let policy = host.document_connect_policy_snapshot_for_owner(owner)?;
        let policy = match kind {
            ModuleKind::Css => policy.for_style_request(metadata.nonce().map(str::to_owned)),
            ModuleKind::Json | ModuleKind::Text => policy,
            _ => policy.for_script_request(crate::planning::ScriptFetchMetadata {
                nonce: metadata.nonce().map(str::to_owned),
                integrity: metadata.integrity().map(str::to_owned),
                parser_inserted: metadata.parser_inserted,
                ..Default::default()
            }),
        };
        let report_context =
            crate::network_host::capture_window_csp_report_request_context(scope, host, owner)?;
        let redirects = FetchCspRedirectState::new(&policy);
        Some(Arc::new(Self {
            policy,
            report_context,
            redirects,
            completion_tx: host.resource_completion_sender(),
            source_location,
            service_worker: loader.service_worker_context(
                host.browser_context_runtime(),
                host.service_worker_client_id_for_subresource_owner(owner),
            ),
            request_origin: loader.fetch_context().request_origin(),
            web_security_disabled: loader.request_client().web_security_disabled(),
            destination: match kind {
                ModuleKind::Css => ServiceWorkerRequestDestination::Style,
                ModuleKind::Json => ServiceWorkerRequestDestination::Json,
                ModuleKind::Text => ServiceWorkerRequestDestination::Text,
                ModuleKind::JavaScript | ModuleKind::WebAssembly => {
                    ServiceWorkerRequestDestination::Script
                }
            },
            resource_type: if kind == ModuleKind::Css {
                SubresourceResourceType::Stylesheet
            } else {
                SubresourceResourceType::Script
            },
            // All these requests use the single-module script fetch algorithm,
            // including its script initiator, regardless of its DOM source.
            timing: Mutex::new(FetchResourceTiming::from_captured_initiator(
                "script",
                loader.fetch_context().document_url().as_str().to_owned(),
            )),
            entry: Mutex::default(),
        }))
    }

    pub(crate) fn route_native_csp(
        &self,
        context: crate::content_security_policy::ModuleFetchCspContext,
        location: Option<ContentSecurityPolicySourceLocation>,
    ) -> crate::content_security_policy::ModuleFetchCspContext {
        let completion_tx = self.completion_tx.clone();
        let report_context = self.report_context.clone();
        context
            .with_source_location(location)
            .with_violation_reporter(move |violation| {
                queue_module_csp_violation(&completion_tx, &report_context, violation);
            })
    }

    pub(crate) fn check_initial(&self, url: &Url) -> Result<(), String> {
        self.check_url(
            url,
            url,
            crate::content_security_policy::ContentSecurityPolicyRedirectStatus::NoRedirect,
        )
    }

    fn check_url(
        &self,
        url: &Url,
        request_url: &Url,
        redirect: crate::content_security_policy::ContentSecurityPolicyRedirectStatus,
    ) -> Result<(), String> {
        let (mut reports, mut enforced) = self
            .policy
            .check_url(&self.service_worker.document_url, url, redirect)
            .into_violations();
        for violation in reports.iter_mut().chain(&mut enforced) {
            if matches!(redirect, crate::content_security_policy::ContentSecurityPolicyRedirectStatus::FollowedRedirect) {
                violation.blocked_uri = crate::content_security_policy::csp_url_for_report(request_url);
                ContentSecurityPolicySourceLocation::default().apply_to(violation);
            } else if let Some(location) = &self.source_location {
                location.apply_to(violation);
            }
        }
        let error = enforced
            .first()
            .map(|v| document_content_security_policy_error_message(v, "module"));
        for violation in reports.into_iter().chain(enforced) {
            queue_module_csp_violation(&self.completion_tx, &self.report_context, violation);
        }
        error.map_or(Ok(()), Err)
    }

    pub(crate) fn redirect_check(
        self: &Arc<Self>,
        request_url: &Url,
    ) -> Option<RequestRedirectCheck> {
        // A Service Worker can retain a redirect guard after its client
        // cancels. Keep only report data, not the Document/browser runtime.
        let report_context = self.report_context.clone();
        let completion_tx = self.completion_tx.clone();
        self.redirects.redirect_check(
            self.policy.clone(),
            self.service_worker.document_url.clone(),
            request_url.clone(),
            move |violation| queue_module_csp_violation(&completion_tx, &report_context, violation),
        )
    }

    pub(crate) fn check_response_url(
        &self,
        request_url: &Url,
        response: &NavigationResponse,
    ) -> Result<(), String> {
        if response.redirected && !self.redirects.was_checked(&response.final_url) {
            self.check_url(&response.final_url, request_url, crate::content_security_policy::ContentSecurityPolicyRedirectStatus::FollowedRedirect)
        } else {
            Ok(())
        }
    }

    pub(crate) fn record_response(
        &self,
        request: &Request,
        response: &NavigationResponse,
        filter: Option<&AsyncSubresourceFetchResponseFilter>,
        native: Option<moli_fetch::FetchResponseTiming>,
        initiator: &crate::context_bootstrap::ResourceTimingInitiator,
        from_service_worker: bool,
    ) {
        let timing = self.timing.lock();
        if let Some(native) = native {
            timing.observe_native_timing(native);
        }
        let filter = filter.cloned().unwrap_or_else(|| {
            crate::network_host::FetchResponseRequest {
                method: "GET",
                mode: request.request_mode,
                redirect_mode: request.redirect_mode(),
            }
            .network_response_filter(
                &self.request_origin,
                &response.head(),
                request.credentials_mode,
                self.web_security_disabled,
            )
        });
        let head = response.head();
        let mut entry = timing.completed_for_request(
            &request.url,
            &self.request_origin,
            request.request_mode,
            &head,
            response.body_bytes().len(),
            Some(&filter),
            self.web_security_disabled,
        );
        if request.render_blocking() {
            entry.mark_render_blocking();
        }
        if !from_service_worker {
            initiator.apply(&mut entry, &head, filter.is_readable());
        }
        *self.entry.lock() = Some(entry);
    }

    pub(crate) fn record_failure(&self, request: &Request) {
        let mut entry = self.timing.lock().failed(&request.url);
        if request.render_blocking() {
            entry.mark_render_blocking();
        }
        *self.entry.lock() = Some(entry);
    }

    pub(crate) fn take_performance_entry(&self) -> Option<ResourcePerformanceEntry> {
        self.entry.lock().take()
    }

    pub(crate) fn fetch(
        self: Arc<Self>,
        load: ResourceLoadLease,
        request: Request,
        request_initiator_type: crate::types::SubresourceRequestInitiatorType,
        blob_resource: Option<crate::network_host::CapturedBlobResource>,
        callback: impl FnOnce(
            anyhow::Result<(
                NavigationResponse,
                Option<AsyncSubresourceFetchResponseFilter>,
                bool,
            )>,
            Option<moli_fetch::FetchResponseTiming>,
        ) + Send
        + 'static,
    ) -> anyhow::Result<()> {
        let request_client = load.request_client();
        if blob_resource.is_none() {
            request_client.admit_document_resource_load(
                &request,
                self.resource_type,
                request_initiator_type,
                Some(load.clone()),
            )?;
        }
        load.task_runner().spawn(Box::pin(async move {
            if let Some(resource) = blob_resource
                && let Some(response) = resource.response(&request.url, "GET", &[]).await
            {
                let native = load.response_timing();
                load.finish();
                callback(
                    response.map(|response| (response.into(), None, false)),
                    native,
                );
                return;
            }
            let service_worker = crate::network::ResourceServiceWorkerContext {
                browser_context_runtime: self.service_worker.browser_context_runtime.clone(),
                client_id: self.service_worker.client_id,
                document_url: self.service_worker.document_url.clone(),
                destination: Some(self.destination),
            };
            let outcome = request_client
                .fetch_resource_text_with_service_worker(
                    request,
                    self.resource_type,
                    request_initiator_type,
                    Some(load.clone()),
                    Some(service_worker),
                )
                .await;
            let native = outcome.native_timing.or_else(|| load.response_timing());
            let from_service_worker = matches!(
                &outcome.source,
                crate::network::ResourceResponseSource::ServiceWorker { .. },
            );
            let filter = outcome.source.filter().cloned();
            let result = outcome.response.map(|response| {
                (
                    NavigationResponse::from(response),
                    filter,
                    from_service_worker,
                )
            });
            callback(result, native);
        }));
        Ok(())
    }
}

fn queue_module_csp_violation(
    completion_tx: &RendererResourceCompletionSender,
    report_context: &WindowCspReportRequestContext,
    violation: DocumentContentSecurityPolicyViolation,
) {
    // CSP events and module terminals share the HTML networking source. Each
    // violation gets its own task even while the module response is pending.
    let _ = completion_tx.send_async_subresource_event(
        crate::types::AsyncSubresourceFetchEvent::ContentSecurityPolicyViolation {
            report_context: Box::new(report_context.clone()),
            violation: Box::new(violation),
        },
    );
}
