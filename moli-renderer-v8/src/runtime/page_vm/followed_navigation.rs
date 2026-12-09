use std::{future::Future, pin::Pin, time::Instant};

use anyhow::{Result, anyhow, ensure};
use moli_fetch::{BrowserNavigationRequestKind, FetchCancelHandle, Request};
use tokio::sync::oneshot;
use tracing::debug;
use url::Url;

use crate::local_executor::{JsLocalExecutor, is_on_named_owner_execution_lane_for};
use crate::native_bridge::{PendingLocationNavigation, PendingLocationNavigationKind};
use crate::network::{
    ResourceRequestClient,
    navigation::{
        DocumentFetchContextSeed, NavigationInterception, NavigationMainResource,
        NavigationResourceLoader,
    },
};
use crate::runtime::page::PageVmNavigationResponse;
use crate::runtime::phase_one::{
    ConcurrentParseTimeRuntime, ParseTimePageVmCreationOutcome,
    StreamingNavigationPageCreationResult, response_headers_indicate_download,
};
use crate::runtime::{
    ExternalRawDocumentBodyStream, PageId, PageVmFollowNavigationTurnOutcome,
    PageVmFollowedNavigationBuildOutcome, PageVmFollowedNavigationMetadata, PageVmInitStage,
    PageVmPendingPhaseOneNavigation, PendingDocumentLifecycleTurn, RendererBrowserContextRuntime,
    RendererCapturedDocumentEnvironment, RendererLifecycleStartReason, RendererNavigationInitiator,
    RendererPendingDownloadActivation, RendererPendingDownloadResponse,
};

use super::{PageVm, PageVmEnvConfig, PageVmRuntimeHooks};

pub(in crate::runtime) enum LoadedFollowedLocationNavigation {
    NoDocument,
    Download(RendererPendingDownloadActivation),
    StreamingDocument {
        requested_url: Url,
        resource: Box<NavigationMainResource>,
        file_seed: Option<Box<DocumentFetchContextSeed>>,
        document_referrer: String,
    },
    ExternalDocument {
        requested_url: Url,
        final_url: Url,
        response_status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        raw_body: ExternalRawDocumentBodyStream,
        document_referrer: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FollowedLocationNavigationBootstrapBoundary {
    #[cfg(test)]
    ContinuePhaseOne,
    DocumentCommit,
}

impl LoadedFollowedLocationNavigation {
    fn page_swap_navigation(
        &self,
        env: &PageVmEnvConfig,
        seed: Option<&crate::native_bridge::NavigationHistoryEntrySeed>,
    ) -> crate::context_bootstrap::PageSwapNavigation {
        let (final_url, headers, cross_origin_redirect) = match self {
            Self::StreamingDocument { resource, .. } => {
                let response = resource.fetch_result.response();
                (
                    &response.final_url,
                    &response.headers,
                    response.redirect_chain.iter().any(|redirect| {
                        !moli_url::same_origin(&redirect.from_url, &redirect.to_url)
                    }),
                )
            }
            Self::ExternalDocument {
                final_url,
                response_headers,
                ..
            } => (final_url, response_headers, false),
            _ => unreachable!("only a Document response reaches navigation commit"),
        };
        let about_document = env.about_document_state.as_ref();
        let policy = crate::document_runtime::DocumentPolicyContainer::for_navigation_response(
            headers,
            final_url,
            about_document.map(crate::runtime::RendererAboutDocumentState::policy_container),
            env.history_policy_container.as_ref(),
            None,
        )
        .with_content_security_policy_bypass(env.document_settings.bypass_content_security_policy);
        let destination_origin = (!cross_origin_redirect && !policy.sandbox.forces_opaque_origin)
            .then(|| {
                about_document
                    .map(|state| state.origin().serialized_origin())
                    .unwrap_or_else(|| moli_url::origin_ascii_serialization(final_url))
            });
        crate::context_bootstrap::PageSwapNavigation::for_document(
            seed.and_then(|seed| seed.activation.as_ref()),
            final_url,
            destination_origin,
        )
    }

    fn document_referrer(&self) -> &str {
        match self {
            Self::NoDocument | Self::Download(_) => "",
            Self::StreamingDocument {
                document_referrer, ..
            }
            | Self::ExternalDocument {
                document_referrer, ..
            } => document_referrer,
        }
    }

    fn document_response(&self) -> Option<(&Url, &[(String, Vec<u8>)])> {
        match self {
            Self::NoDocument | Self::Download(_) => None,
            Self::StreamingDocument { resource, .. } => {
                let response = resource.fetch_result.response();
                Some((&response.final_url, &response.headers))
            }
            Self::ExternalDocument {
                final_url,
                response_headers,
                ..
            } => Some((final_url, response_headers)),
        }
    }

    #[cfg(test)]
    fn has_header_for_test(&self, expected_name: &str) -> bool {
        self.document_response().is_some_and(|(_, headers)| {
            headers
                .iter()
                .any(|(name, value)| name.eq_ignore_ascii_case(expected_name) && value == b"1")
        })
    }
}

pub(super) async fn load_followed_location_navigation(
    loader: &ResourceRequestClient,
    runtime: &RendererBrowserContextRuntime,
    initiator_url: Option<Url>,
    url: Url,
    request_method: String,
    request_body: Option<bytes::Bytes>,
    request_headers: Vec<(String, String)>,
    browser_navigation_kind: BrowserNavigationRequestKind,
    initiator: Option<&RendererNavigationInitiator>,
    stream_downloads: bool,
    blob_resource: Option<&crate::network_host::CapturedBlobResource>,
    cancel: FetchCancelHandle,
) -> Result<LoadedFollowedLocationNavigation> {
    debug!(%url, "starting pre-commit location navigation fetch");
    let local_response = match blob_resource {
        Some(resource) => {
            resource
                .response(&url, &request_method, &request_headers)
                .await
        }
        None => None,
    }
    .or_else(|| about_blank_navigation_response(&url).map(Ok))
    .or_else(|| {
        crate::network_host::local_url_response_result(&url, &request_method, &request_headers)
            .map(|response| response.map_err(Into::into))
    });
    if let Some(response) = local_response {
        let response = response?;
        if matches!(response.status, 204 | 205) {
            return Ok(LoadedFollowedLocationNavigation::NoDocument);
        }
        if response_headers_indicate_download(&response.headers) {
            let (head, body) = response.into_body();
            let body = body
                .try_into_materialized_bytes()
                .map_err(|_| anyhow!("local navigation download body was not materialized"))?;
            return Ok(LoadedFollowedLocationNavigation::Download(
                RendererPendingDownloadActivation::new(
                    head.final_url.as_str().to_owned(),
                    None,
                    None,
                    Some(RendererPendingDownloadResponse {
                        final_url: head.final_url.as_str().to_owned(),
                        status: head.status,
                        headers: head.headers,
                        body: body.into(),
                    }),
                ),
            ));
        }
        let (final_url, response_status, response_headers, raw_body) =
            external_raw_document_body_from_materialized_response(response)?;
        let document_referrer = initiator
            .map(|source| source.document_referrer(&final_url))
            .unwrap_or_default();
        return Ok(LoadedFollowedLocationNavigation::ExternalDocument {
            requested_url: url,
            final_url,
            response_status,
            response_headers,
            raw_body,
            document_referrer,
        });
    }
    let request = build_followed_location_navigation_request(
        initiator_url.as_ref(),
        &url,
        &request_method,
        request_body,
        request_headers,
        browser_navigation_kind,
        initiator,
    )
    .map_err(|error| anyhow!("failed to build location navigation request: {error}"))?;
    let referrer_request = initiator.map(|source| (source, request.clone()));
    let file_navigation = (url.scheme() == "file").then(|| {
        NavigationResourceLoader::new(loader.clone(), url.clone(), loader.resource_task_runner())
    });
    let mut resource = match &file_navigation {
        Some(navigation) => NavigationMainResource {
            fetch_result: navigation
                .fetch_raw_stream_with_network_metadata(request)
                .await?,
            reserved_service_worker_client: None,
        },
        None => {
            // The navigation request carries its own cookie context. The
            // current Document may still be an opaque initial about:blank.
            let navigation_client =
                ResourceRequestClient::from_browser_resource_runtime_with_page_network_policy(
                    loader.browser_resource_runtime(),
                    loader.page_network_policy(),
                );
            let navigation = NavigationResourceLoader::new_with_cancel_handle(
                navigation_client,
                url.clone(),
                loader.resource_task_runner(),
                cancel,
            );
            NavigationInterception::new(navigation, request)
                .fetch_main_resource(runtime)
                .await?
        }
    };
    let response = resource.fetch_result.response();
    if matches!(response.status, 204 | 205) {
        let mut response = resource.fetch_result.into_response();
        while response.next_chunk().await.is_some() {}
        response.finish().await?;
        return Ok(LoadedFollowedLocationNavigation::NoDocument);
    }
    let mut download = response_headers_indicate_download(&response.headers);
    if !download {
        let headers = response.headers.clone();
        let mime_type = resource
            .fetch_result
            .response_mut()
            .sniff_navigation_mime_type(&headers)
            .await?;
        download = !moli_web_mime::is_supported_document_mime_type(&mime_type);
    }
    if download {
        let response = resource.fetch_result.into_response();
        let final_url = response.final_url.as_str().to_owned();
        let status = response.status;
        let (headers, body) = if stream_downloads {
            (
                response.headers.clone(),
                crate::runtime::RendererDownloadBody::Network(
                    crate::network::ResourceInterceptionBody::new(response, None),
                ),
            )
        } else {
            let mut response = response;
            let mut body = Vec::new();
            while let Some(chunk) = response.next_chunk().await {
                body.extend_from_slice(&chunk);
            }
            response.finish().await?;
            (std::mem::take(&mut response.headers), body.into())
        };
        return Ok(LoadedFollowedLocationNavigation::Download(
            RendererPendingDownloadActivation::new(
                final_url.clone(),
                None,
                None,
                Some(RendererPendingDownloadResponse {
                    final_url,
                    status,
                    headers,
                    body,
                }),
            ),
        ));
    }
    let response = resource.fetch_result.response();
    let document_referrer = referrer_request
        .map(|(source, mut request)| {
            if response.redirect_chain.is_empty() {
                return source.document_referrer(&response.final_url);
            }
            for redirect in &response.redirect_chain {
                if !redirect.source.is_internal() {
                    request.update_referrer_for_redirect(&redirect.from_url, &redirect.headers);
                }
            }
            request
                .referrer_header_value(&response.final_url)
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let file_seed = file_navigation
        .map(|navigation| navigation.commit(response.final_url.clone()).map(Box::new))
        .transpose()?;
    Ok(LoadedFollowedLocationNavigation::StreamingDocument {
        requested_url: url,
        resource: Box::new(resource),
        file_seed,
        document_referrer,
    })
}

pub(super) async fn bootstrap_committed_followed_location_navigation(
    page_id: PageId,
    local_executor: JsLocalExecutor,
    loader: ResourceRequestClient,
    env: PageVmEnvConfig,
    runtime_hooks: PageVmRuntimeHooks,
    mut navigation_bootstrap_entry: Option<crate::native_bridge::NavigationHistoryEntrySeed>,
    reserved_service_worker_client_id: Option<crate::service_worker_runtime::ServiceWorkerClientId>,
    stage: PageVmInitStage,
    loaded: LoadedFollowedLocationNavigation,
    boundary: FollowedLocationNavigationBootstrapBoundary,
) -> Result<PageVmFollowedNavigationBuildOutcome> {
    debug_assert!(
        is_on_named_owner_execution_lane_for(&local_executor),
        "committed location-navigation bootstrap must execute on the matching named owner lane"
    );
    #[cfg(test)]
    if loaded.has_header_for_test("x-moli-test-panic-after-navigation-commit") {
        panic!("injected panic after main navigation commit for testing");
    }
    #[cfg(test)]
    if loaded.has_header_for_test("x-moli-test-fail-after-navigation-commit") {
        return Err(anyhow!(
            "injected failure after main navigation commit for testing"
        ));
    }
    if let LoadedFollowedLocationNavigation::StreamingDocument { resource, .. } = &loaded
        && let Some(seed) = &mut navigation_bootstrap_entry
    {
        let response = resource.fetch_result.response();
        if response.redirected {
            update_history_entry_after_redirect(seed, &response.final_url);
        }
    }
    let mut env_for_bootstrap = page_vm_env_for_navigation_bootstrap(
        env,
        navigation_bootstrap_entry,
        reserved_service_worker_client_id,
    );
    env_for_bootstrap
        .document_policy_container
        .document_referrer = loaded.document_referrer().to_owned();
    let local_executor_clone = local_executor.clone();
    let (
        requested_url,
        navigation_redirected,
        navigation_redirect_chain,
        closed_message,
        bootstrap,
    ): (
        _,
        _,
        _,
        _,
        Pin<
            Box<
                dyn Future<
                    Output = Result<(
                        PageVmFollowedNavigationBuildOutcome,
                        u16,
                        Vec<(String, Vec<u8>)>,
                    )>,
                >,
            >,
        >,
    ) = match loaded {
        LoadedFollowedLocationNavigation::NoDocument
        | LoadedFollowedLocationNavigation::Download(_) => {
            unreachable!("no-Document response must be returned before navigation commit")
        }
        LoadedFollowedLocationNavigation::StreamingDocument {
            requested_url,
            resource,
            file_seed,
            ..
        } => {
            let response = Box::new(resource.fetch_result.into_response());
            let loader_for_bootstrap = match file_seed.as_deref() {
                Some(seed) => ResourceRequestClient::for_committed_navigation(seed),
                None => {
                    ResourceRequestClient::from_browser_resource_runtime_with_page_network_policy(
                        loader.browser_resource_runtime(),
                        loader.page_network_policy(),
                    )
                }
            };
            let navigation_redirected = response.redirected;
            let navigation_redirect_chain = response.redirect_chain.clone();
            let bootstrap = Box::pin(async move {
                let started = Instant::now();
                let result = match boundary {
                    #[cfg(test)]
                    FollowedLocationNavigationBootstrapBoundary::ContinuePhaseOne => {
                        ConcurrentParseTimeRuntime::finish_creation_from_committed_streaming_navigation_response(
                            page_id,
                            local_executor,
                            &loader_for_bootstrap,
                            &env_for_bootstrap,
                            runtime_hooks,
                            stage,
                            started,
                            response,
                        )
                        .await?
                    }
                    FollowedLocationNavigationBootstrapBoundary::DocumentCommit => {
                        ConcurrentParseTimeRuntime::prepare_document_from_committed_streaming_navigation_response(
                            page_id,
                            local_executor,
                            &loader_for_bootstrap,
                            &env_for_bootstrap,
                            runtime_hooks,
                            stage,
                            started,
                            response,
                        )
                        .await?
                    }
                };
                streaming_navigation_result_to_turn_outcome(result).await
            });
            (
                requested_url,
                navigation_redirected,
                navigation_redirect_chain,
                "committed location-navigation bootstrap local task channel closed",
                bootstrap,
            )
        }
        LoadedFollowedLocationNavigation::ExternalDocument {
            requested_url,
            final_url,
            response_status,
            response_headers,
            raw_body,
            ..
        } => {
            let bootstrap = Box::pin(async move {
                let started = Instant::now();
                let result = match boundary {
                    #[cfg(test)]
                    FollowedLocationNavigationBootstrapBoundary::ContinuePhaseOne => {
                        ConcurrentParseTimeRuntime::finish_creation_from_committed_external_raw_document_response(
                            page_id,
                            local_executor,
                            &loader,
                            &env_for_bootstrap,
                            runtime_hooks,
                            stage,
                            started,
                            final_url,
                            response_status,
                            response_headers,
                            raw_body,
                        )
                        .await?
                    }
                    FollowedLocationNavigationBootstrapBoundary::DocumentCommit => {
                        ConcurrentParseTimeRuntime::prepare_document_from_committed_external_raw_document_response(
                            page_id,
                            local_executor,
                            &loader,
                            &env_for_bootstrap,
                            runtime_hooks,
                            stage,
                            started,
                            final_url,
                            response_status,
                            response_headers,
                            raw_body,
                        )
                        .await?
                    }
                };
                streaming_navigation_result_to_turn_outcome(result).await
            });
            (
                requested_url,
                false,
                Vec::new(),
                "committed local-response navigation bootstrap local task channel closed",
                bootstrap,
            )
        }
    };
    let (mut page_vm_outcome, response_status, response_headers) =
        PageVm::run_bootstrap_future_on_fresh_local_task(
            local_executor_clone,
            closed_message,
            bootstrap,
        )
        .await?;
    attach_followed_navigation_response(
        &mut page_vm_outcome,
        PageVmNavigationResponse {
            requested_url,
            redirected: navigation_redirected,
            redirect_count: navigation_redirect_chain.len(),
            redirect_chain: navigation_redirect_chain,
            status: response_status,
            headers: response_headers,
        },
    );
    Ok(page_vm_outcome)
}

fn update_history_entry_after_redirect(
    seed: &mut crate::native_bridge::NavigationHistoryEntrySeed,
    final_url: &Url,
) {
    let Some(entry) = seed
        .entries
        .iter_mut()
        .find(|entry| entry.history_index == seed.current_index)
    else {
        return;
    };
    if entry.url == final_url.as_str() {
        return;
    }
    if !Url::parse(&entry.url).is_ok_and(|url| moli_url::same_origin(&url, final_url)) {
        entry.inherited_origin = None;
        entry.history_state = None;
        entry.navigation_state = None;
    }
    entry.url = final_url.to_string();
    if let Some(activation) = &mut seed.activation {
        activation.entry = entry.clone();
    }
}

fn page_vm_env_for_navigation_bootstrap(
    mut env: PageVmEnvConfig,
    navigation_bootstrap_entry: Option<crate::native_bridge::NavigationHistoryEntrySeed>,
    reserved_service_worker_client_id: Option<crate::service_worker_runtime::ServiceWorkerClientId>,
) -> PageVmEnvConfig {
    env.document_policy_container
        .response_content_security_policies
        .clear();
    env.document_policy_container
        .response_content_security_report_only_policies
        .clear();
    env.document_policy_container.referrer_policy = None;
    env.document_last_modified = None;
    env.document_policy_container
        .content_security_reporting_endpoints =
        crate::content_security_policy::ContentSecurityPolicyReportingEndpoints::default();
    env.document_policy_container.cross_origin_embedder_policy = Default::default();
    env.document_policy_container.cross_origin_isolated = false;
    env.document_policy_container.coop_coep_isolation = false;
    env.document_policy_container.sandbox = Default::default();
    env.top_level_storage_key = None;
    env.navigation_bootstrap_entry = navigation_bootstrap_entry;
    env.reserved_service_worker_client_id = reserved_service_worker_client_id;
    env
}

async fn streaming_navigation_result_to_turn_outcome(
    result: StreamingNavigationPageCreationResult,
) -> Result<(
    PageVmFollowedNavigationBuildOutcome,
    u16,
    Vec<(String, Vec<u8>)>,
)> {
    match result {
        StreamingNavigationPageCreationResult::Download(download) => Ok((
            PageVmFollowedNavigationBuildOutcome::Download(download),
            0,
            Vec::new(),
        )),
        StreamingNavigationPageCreationResult::Html(result) => {
            let result = *result;
            let response_status = result.response_status;
            let response_headers = result.response_headers;
            match result.outcome {
                ParseTimePageVmCreationOutcome::PendingPhaseOne(residence) => Ok((
                    PageVmFollowedNavigationBuildOutcome::PendingPhaseOne(
                        PageVmPendingPhaseOneNavigation::new(residence, Default::default()),
                    ),
                    response_status,
                    response_headers,
                )),
                ParseTimePageVmCreationOutcome::TriggeredNavigation { page_vm, stage } => Ok((
                    PageVmFollowedNavigationBuildOutcome::TriggeredNavigation { page_vm, stage },
                    response_status,
                    response_headers,
                )),
                ParseTimePageVmCreationOutcome::ContinuePhaseTwo {
                    page_vm,
                    page_tasks,
                    stage,
                    started,
                } => Ok((
                    PageVmFollowedNavigationBuildOutcome::ContinuePostParseLifecycle {
                        page_vm,
                        page_tasks,
                        stage,
                        started,
                    },
                    response_status,
                    response_headers,
                )),
            }
        }
    }
}

pub(in crate::runtime) fn attach_navigation_response_to_page_vm(
    page_vm: &mut PageVm,
    response: PageVmNavigationResponse,
) {
    page_vm.navigation_response = Some(response);
}

fn attach_followed_navigation_response(
    page_vm_outcome: &mut PageVmFollowedNavigationBuildOutcome,
    response: PageVmNavigationResponse,
) {
    match page_vm_outcome {
        PageVmFollowedNavigationBuildOutcome::ContinuePostParseLifecycle { page_vm, .. }
        | PageVmFollowedNavigationBuildOutcome::TriggeredNavigation { page_vm, .. } => {
            attach_navigation_response_to_page_vm(page_vm, response);
        }
        PageVmFollowedNavigationBuildOutcome::PendingPhaseOne(pending) => {
            pending.metadata.committed_navigation_response = Some(response);
        }
        PageVmFollowedNavigationBuildOutcome::Download(_) => {}
    }
}

fn external_raw_document_body_from_materialized_response(
    response: moli_fetch::Response,
) -> Result<(
    Url,
    u16,
    Vec<(String, Vec<u8>)>,
    ExternalRawDocumentBodyStream,
)> {
    let (head, body) = response.into_body();
    let body = body
        .try_into_materialized_bytes()
        .map_err(|_| anyhow!("local navigation response body was not materialized"))?;
    let (completion_tx, completion_rx) = oneshot::channel();
    let (body_tx, body_stream) = ExternalRawDocumentBodyStream::channel(completion_rx);
    let _ = body_tx.try_send(body);
    drop(body_tx);
    let _ = completion_tx.send(Ok(()));
    Ok((head.final_url, head.status, head.headers, body_stream))
}

fn build_followed_location_navigation_request(
    initiator_url: Option<&Url>,
    url: &Url,
    request_method: &str,
    request_body: Option<bytes::Bytes>,
    request_headers: Vec<(String, String)>,
    browser_navigation_kind: BrowserNavigationRequestKind,
    initiator: Option<&RendererNavigationInitiator>,
) -> Result<Request> {
    Request::new_bytes(request_method, url.as_str(), request_body, request_headers).map(|request| {
        let request = request
            .with_request_mode(moli_fetch::RequestMode::Navigate)
            .with_top_level_navigation_cookie_context()
            .with_browser_navigation_kind(browser_navigation_kind);
        if let Some(initiator) = initiator {
            initiator
                .authorize_file_navigation(request)
                .with_initiator_url(initiator.url())
                .with_request_origin(initiator.origin())
                .with_subresource_request_metadata(initiator.request_metadata())
        } else if let Some(initiator_url) = initiator_url {
            request
                .with_initiator_url(initiator_url)
                .with_request_origin(moli_url::WebOrigin::from_url(initiator_url))
        } else {
            request
                .with_request_origin(moli_url::WebOrigin::Opaque)
                .without_inferred_referrer()
                .with_cookie_context(
                    moli_cookie_jar::NetworkCookieRequestContext::browser_ui_navigation(
                        request_method,
                    ),
                )
        }
    })
}

fn about_blank_navigation_response(url: &Url) -> Option<moli_fetch::Response> {
    if url.scheme() != "about" || url.path() != "blank" {
        return None;
    }
    Some(moli_fetch::Response::from_head_and_lossy_body_bytes(
        moli_fetch::ResponseHead {
            status_text: None,
            final_url: url.clone(),
            status: 200,
            headers: vec![(
                "Content-Type".to_owned(),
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
        },
        Vec::new(),
    ))
}

fn mark_followed_navigation_document_commit(
    outcome: &mut PageVmFollowedNavigationBuildOutcome,
    handoff: crate::page_task_queue::RendererTopLevelNavigationHandoff,
) -> Result<()> {
    match outcome {
        PageVmFollowedNavigationBuildOutcome::ContinuePostParseLifecycle { page_vm, .. }
        | PageVmFollowedNavigationBuildOutcome::TriggeredNavigation { page_vm, .. } => {
            page_vm.prepare_replacement_document_commit(handoff)
        }
        PageVmFollowedNavigationBuildOutcome::PendingPhaseOne(pending) => pending
            .page_vm_mut()
            .prepare_replacement_document_commit(handoff),
        PageVmFollowedNavigationBuildOutcome::Download(_) => Ok(()),
    }
}

pub(in crate::runtime) enum PageVmDocumentCommitPreparation {
    Uncommitted(Box<PageVmFollowNavigationTurnOutcome>),
    Prepared(Box<PageVmPreparedFollowedNavigationCommit>),
}

/// The pre-commit request and history seed. It owns no PageVm or V8 scope.
pub(in crate::runtime) struct PageVmFollowedNavigationRequest {
    pending: PendingLocationNavigation,
    initiator_url: Url,
    stage: PageVmInitStage,
    stream_downloads: bool,
}

impl PageVmFollowedNavigationRequest {
    pub(in crate::runtime) fn handoff(
        &self,
    ) -> crate::page_task_queue::RendererTopLevelNavigationHandoff {
        self.pending.handoff
    }

    pub(in crate::runtime) fn fetch(
        &self,
        loader: ResourceRequestClient,
        runtime: RendererBrowserContextRuntime,
        cancel: FetchCancelHandle,
    ) -> impl Future<Output = Result<LoadedFollowedLocationNavigation>> + use<> {
        let initiator_url = (!self.pending.from_address_bar).then(|| self.initiator_url.clone());
        let url = self.pending.url.clone();
        let method = self.pending.request_method.clone();
        let body = self.pending.request_body.clone();
        let headers = self.pending.request_headers.clone();
        let kind = self.pending.browser_navigation_kind;
        let initiator = self.pending.navigation_initiator.clone();
        let stream_downloads = self.stream_downloads;
        let blob_resource = self.pending.blob_resource.clone();
        async move {
            load_followed_location_navigation(
                &loader,
                &runtime,
                initiator_url,
                url,
                method,
                body,
                headers,
                kind,
                initiator.as_ref(),
                stream_downloads,
                blob_resource.as_ref(),
                cancel,
            )
            .await
        }
    }
}

pub(in crate::runtime) struct PageVmPreparedFollowedNavigationCommit {
    initiator_url: Url,
    navigation_handoff: crate::page_task_queue::RendererTopLevelNavigationHandoff,
    loaded: LoadedFollowedLocationNavigation,
    initial_document_environment: Option<RendererCapturedDocumentEnvironment>,
    navigation_bootstrap_entry: Option<crate::native_bridge::NavigationHistoryEntrySeed>,
    about_document_state: Option<crate::runtime::RendererAboutDocumentState>,
    history_policy_container: Option<crate::runtime::RendererNavigationPolicy>,
    reserved_service_worker_client_id: Option<crate::service_worker_runtime::ServiceWorkerClientId>,
    service_worker_client_navigate: Option<crate::types::ServiceWorkerClientNavigateContinuation>,
    web_mcp_invocation: Option<moli_page_types::RendererWebMcpNavigation>,
    stage: PageVmInitStage,
}

/// All fallible checks and bootstrap allocations complete while the source
/// Page remains live. Consuming this value does not itself detach or retire it.
pub(in crate::runtime) struct PageVmValidatedFollowedNavigationCommit {
    source_commit: PageVmSourceDocumentCommit,
    navigation: Box<PageVmCommittedNavigationBootstrap>,
}

impl PageVmValidatedFollowedNavigationCommit {
    pub(in crate::runtime) fn into_parts(
        self,
    ) -> (
        PageVmSourceDocumentCommit,
        Box<PageVmCommittedNavigationBootstrap>,
    ) {
        (self.source_commit, self.navigation)
    }
}

pub(in crate::runtime) enum PageVmSourceDocumentCommit {
    ReplaceWindow(crate::script_vm::MainWindowProxyNavigationCommit),
    ReuseInitialWindow(std::rc::Rc<std::cell::RefCell<Option<crate::script_vm::ScriptVm>>>),
}

struct FollowedNavigationBootstrapPayload {
    page_id: PageId,
    local_executor: JsLocalExecutor,
    request_client: ResourceRequestClient,
    env: PageVmEnvConfig,
    runtime_hooks: PageVmRuntimeHooks,
    navigation_bootstrap_entry: Option<crate::native_bridge::NavigationHistoryEntrySeed>,
    loaded: LoadedFollowedLocationNavigation,
    stage: PageVmInitStage,
}

enum PageVmCommittedNavigationBootstrapPayload {
    Followed(Box<FollowedNavigationBootstrapPayload>),
    PreparedResponse(Box<PreparedResponseBootstrapPayload>),
}

struct PreparedResponseBootstrapPayload {
    page_id: PageId,
    local_executor: JsLocalExecutor,
    runtime_hooks: PageVmRuntimeHooks,
    request: crate::runtime::owner::RendererCreateStreamingRawPageRequest,
    navigation_bootstrap_entry: Option<crate::native_bridge::NavigationHistoryEntrySeed>,
    page_swap_origin: Option<String>,
}

/// Owns all continuation state after the source Document has committed away
/// and until a replacement `PageVm` has been produced.
///
/// Failure metadata intentionally remains outside the consumed bootstrap
/// payload. If the local task is cancelled while awaiting the replacement,
/// the checked-out committed entry can still reject the ServiceWorker follow
/// and retire the Page without consulting the dead source `ScriptVm`.
pub(in crate::runtime) struct PageVmCommittedNavigationBootstrap {
    payload: Option<PageVmCommittedNavigationBootstrapPayload>,
    browser_context_runtime: RendererBrowserContextRuntime,
    initiator_url: Option<Url>,
    navigation_handoff: crate::page_task_queue::RendererTopLevelNavigationHandoff,
    reserved_service_worker_client_id: Option<crate::service_worker_runtime::ServiceWorkerClientId>,
    service_worker_client_navigate: Option<crate::types::ServiceWorkerClientNavigateContinuation>,
}

impl PageVmCommittedNavigationBootstrap {
    pub(in crate::runtime) fn page_swap_navigation(
        &self,
    ) -> crate::context_bootstrap::PageSwapNavigation {
        match self
            .payload
            .as_ref()
            .expect("committed bootstrap retains its payload")
        {
            PageVmCommittedNavigationBootstrapPayload::Followed(payload) => payload
                .loaded
                .page_swap_navigation(&payload.env, payload.navigation_bootstrap_entry.as_ref()),
            PageVmCommittedNavigationBootstrapPayload::PreparedResponse(payload) => {
                crate::context_bootstrap::PageSwapNavigation::for_document(
                    payload
                        .navigation_bootstrap_entry
                        .as_ref()
                        .and_then(|seed| seed.activation.as_ref()),
                    &payload.request.final_url,
                    payload.page_swap_origin.clone(),
                )
            }
        }
    }

    pub(in crate::runtime) fn set_previous_document_unload(
        &mut self,
        timing: Option<crate::network::context::DocumentUnloadTiming>,
    ) {
        match self
            .payload
            .as_mut()
            .expect("committed bootstrap retains its payload")
        {
            PageVmCommittedNavigationBootstrapPayload::Followed(payload) => {
                payload
                    .request_client
                    .set_previous_document_unload_seed(timing);
            }
            PageVmCommittedNavigationBootstrapPayload::PreparedResponse(payload) => {
                payload
                    .request
                    .loader
                    .set_previous_document_unload_seed(timing);
            }
        }
    }

    #[cfg(test)]
    pub(in crate::runtime) fn inject_commit_panic_for_test(&self, injection_header: &str) {
        if self.payload.as_ref().is_some_and(|payload| match payload {
            PageVmCommittedNavigationBootstrapPayload::Followed(payload) => {
                payload.loaded.has_header_for_test(injection_header)
            }
            PageVmCommittedNavigationBootstrapPayload::PreparedResponse(payload) => payload
                .request
                .response_headers
                .iter()
                .any(|(name, value)| name.eq_ignore_ascii_case(injection_header) && value == b"1"),
        }) {
            panic!("injected navigation commit panic for testing: {injection_header}");
        }
    }

    pub(in crate::runtime) async fn bootstrap(
        &mut self,
    ) -> Result<PageVmFollowedNavigationBuildOutcome> {
        let payload = self.payload.take().ok_or_else(|| {
            anyhow!("committed location-navigation bootstrap was already consumed")
        })?;
        match payload {
            PageVmCommittedNavigationBootstrapPayload::Followed(payload) => {
                bootstrap_committed_followed_location_navigation(
                    payload.page_id,
                    payload.local_executor,
                    payload.request_client,
                    payload.env,
                    payload.runtime_hooks,
                    payload.navigation_bootstrap_entry,
                    self.reserved_service_worker_client_id,
                    payload.stage,
                    payload.loaded,
                    FollowedLocationNavigationBootstrapBoundary::DocumentCommit,
                )
                .await
            }
            PageVmCommittedNavigationBootstrapPayload::PreparedResponse(payload) => {
                let PreparedResponseBootstrapPayload {
                    page_id,
                    local_executor,
                    runtime_hooks,
                    request,
                    navigation_bootstrap_entry,
                    ..
                } = *payload;
                let mut response = PageVmNavigationResponse {
                    requested_url: request.requested_url.clone(),
                    redirected: request.navigation_redirected,
                    redirect_count: request.navigation_redirect_count,
                    redirect_chain: request.navigation_redirect_chain.clone(),
                    status: request.response_status,
                    headers: request.response_headers.clone(),
                };
                let result = request
                    .bootstrap_with_navigation_seed(
                        page_id,
                        local_executor,
                        runtime_hooks,
                        navigation_bootstrap_entry,
                    )
                    .await?;
                let (mut outcome, status, headers) =
                    streaming_navigation_result_to_turn_outcome(result).await?;
                response.status = status;
                response.headers = headers;
                attach_followed_navigation_response(&mut outcome, response);
                Ok(outcome)
            }
        }
    }

    pub(in crate::runtime) fn finalize_build_outcome(
        &mut self,
        mut outcome: PageVmFollowedNavigationBuildOutcome,
    ) -> Result<PageVmFollowedNavigationBuildOutcome> {
        mark_followed_navigation_document_commit(&mut outcome, self.navigation_handoff)?;
        match &mut outcome {
            PageVmFollowedNavigationBuildOutcome::ContinuePostParseLifecycle {
                page_vm, ..
            }
            | PageVmFollowedNavigationBuildOutcome::TriggeredNavigation { page_vm, .. } => {
                if let Some(continuation) = self.service_worker_client_navigate.take() {
                    page_vm
                        .vm_mut()
                        .complete_pending_service_worker_client_navigate_after_follow(continuation);
                }
                self.reserved_service_worker_client_id = None;
                self.initiator_url = None;
            }
            PageVmFollowedNavigationBuildOutcome::PendingPhaseOne(pending) => {
                pending.metadata.service_worker_client_navigate =
                    self.service_worker_client_navigate.take();
                pending.metadata.abort_reserved_service_worker_client_id =
                    self.reserved_service_worker_client_id.take();
                pending.metadata.abort_navigation_initiator_url = self.initiator_url.take();
            }
            PageVmFollowedNavigationBuildOutcome::Download(download) => {
                return Err(anyhow!(
                    "committed location-navigation bootstrap produced a download for {} without a replacement PageVm",
                    download.url
                ));
            }
        }
        Ok(outcome)
    }

    pub(in crate::runtime) fn reject(&mut self, failure: &str) {
        let mut metadata = PageVmFollowedNavigationMetadata {
            service_worker_client_navigate: self.service_worker_client_navigate.take(),
            abort_reserved_service_worker_client_id: self.reserved_service_worker_client_id.take(),
            ..PageVmFollowedNavigationMetadata::default()
        };
        metadata.reject(
            None,
            &self.browser_context_runtime,
            format!("Cannot navigate to URL: {failure}"),
        );
        self.initiator_url = None;
    }
}

impl PageVm {
    #[cfg(test)]
    pub(super) async fn follow_pending_location_navigation_one_turn_async(
        &mut self,
        pending_document_lifecycle_turn: &mut Option<PendingDocumentLifecycleTurn>,
        stage: PageVmInitStage,
    ) -> Result<PageVmFollowNavigationTurnOutcome> {
        let preparation = Box::pin(self.prepare_pending_location_navigation_one_turn_async(
            pending_document_lifecycle_turn,
            stage,
        ))
        .await?;
        match preparation {
            PageVmDocumentCommitPreparation::Uncommitted(outcome) => Ok(*outcome),
            PageVmDocumentCommitPreparation::Prepared(prepared) => {
                Box::pin(self.finish_prepared_followed_location_navigation_for_test(
                    pending_document_lifecycle_turn,
                    *prepared,
                ))
                .await
            }
        }
    }

    pub(in crate::runtime) async fn prepare_pending_location_navigation_document_commit_one_turn_async(
        &mut self,
        pending_document_lifecycle_turn: &mut Option<PendingDocumentLifecycleTurn>,
        stage: PageVmInitStage,
    ) -> Result<PageVmDocumentCommitPreparation> {
        self.prepare_pending_location_navigation_one_turn_async(
            pending_document_lifecycle_turn,
            stage,
        )
        .await
    }

    async fn prepare_pending_location_navigation_one_turn_async(
        &mut self,
        pending_document_lifecycle_turn: &mut Option<PendingDocumentLifecycleTurn>,
        stage: PageVmInitStage,
    ) -> Result<PageVmDocumentCommitPreparation> {
        let Some(pending) = self.vm_mut().take_pending_location_navigation_with_seed() else {
            return Ok(PageVmDocumentCommitPreparation::Uncommitted(Box::new(
                PageVmFollowNavigationTurnOutcome::Completed,
            )));
        };
        if pending.kind() == PendingLocationNavigationKind::Document {
            let request = self.prepare_followed_document_navigation(pending, stage)?;
            let loaded = request
                .fetch(
                    self.request_client.clone(),
                    self.runtime_hooks.browser_context_runtime.clone(),
                    FetchCancelHandle::new(),
                )
                .await;
            return self.finish_followed_document_navigation(request, loaded);
        }

        let initiator_url = self.vm().document_runtime.document_url().clone();
        let url = pending.url;
        let service_worker_client_navigate = pending.service_worker_client_navigate;
        let replacement_lifecycle_snapshot = self.document_replacement_lifecycle_action_snapshot();
        let source_document = self.document_lifecycle.identity();
        let outcome = self.follow_taken_javascript_location_navigation(initiator_url, url, stage);
        let reconciliation = self
            .reconcile_javascript_navigation_lifecycle_after_owner_action(
                replacement_lifecycle_snapshot,
                pending_document_lifecycle_turn,
                source_document,
            )
            .await;
        let outcome = match (outcome, reconciliation) {
            (Ok(PageVmFollowNavigationTurnOutcome::Completed), Ok(reconciliation)) => {
                Ok(reconciliation.into_follow_outcome_after_completed_javascript_url())
            }
            (Ok(outcome), Ok(_)) => Ok(outcome),
            (Err(navigation_error), Ok(_)) => Err(navigation_error),
            (Ok(_), Err(reconciliation_error)) => Err(reconciliation_error),
            (Err(navigation_error), Err(reconciliation_error)) => Err(anyhow!(
                "javascript: navigation failed ({navigation_error:#}) and its Document replacement lifecycle reconciliation also failed ({reconciliation_error:#})"
            )),
        };
        if let Some(continuation) = service_worker_client_navigate {
            match &outcome {
                Ok(PageVmFollowNavigationTurnOutcome::Download(_)) => self
                    .vm_mut()
                    .reject_pending_service_worker_client_navigate_after_follow(
                        continuation,
                        "Cannot navigate to URL.".to_owned(),
                    ),
                Ok(PageVmFollowNavigationTurnOutcome::Completed)
                | Ok(PageVmFollowNavigationTurnOutcome::PostParseLifecycle { .. })
                | Ok(PageVmFollowNavigationTurnOutcome::TriggeredNavigation { .. }) => self
                    .vm_mut()
                    .complete_pending_service_worker_client_navigate_after_follow(continuation),
                Err(error) => self
                    .vm_mut()
                    .reject_pending_service_worker_client_navigate_after_follow(
                        continuation,
                        format!("Cannot navigate to URL: {error}"),
                    ),
            }
        }
        outcome.map(|outcome| PageVmDocumentCommitPreparation::Uncommitted(Box::new(outcome)))
    }

    pub(in crate::runtime) fn prepare_background_followed_document_navigation(
        &mut self,
        stage: PageVmInitStage,
    ) -> Result<Option<PageVmFollowedNavigationRequest>> {
        let Some(pending) = self.vm_mut().take_background_document_location_navigation() else {
            return Ok(None);
        };
        self.prepare_followed_document_navigation(pending, stage)
            .map(Some)
    }

    fn prepare_followed_document_navigation(
        &mut self,
        mut pending: PendingLocationNavigation,
        stage: PageVmInitStage,
    ) -> Result<PageVmFollowedNavigationRequest> {
        if let (None, Some(mutation)) = (&pending.entry_seed, pending.history_mutation) {
            pending.entry_seed = self
                .vm_mut()
                .capture_top_level_navigation_history(&pending.url, mutation)?;
        }
        tracing::debug!(?stage, url = %pending.url, "following pending location navigation");
        Ok(PageVmFollowedNavigationRequest {
            pending,
            initiator_url: self.vm().document_runtime.document_url().clone(),
            stage,
            stream_downloads: self
                .runtime_hooks
                .browser_context_runtime
                .has_desktop_download_receiver(),
        })
    }

    pub(in crate::runtime) fn finish_followed_document_navigation(
        &mut self,
        request: PageVmFollowedNavigationRequest,
        mut loaded: Result<LoadedFollowedLocationNavigation>,
    ) -> Result<PageVmDocumentCommitPreparation> {
        let PageVmFollowedNavigationRequest {
            pending,
            initiator_url,
            stage,
            ..
        } = request;
        let navigation_history = pending.entry_seed.map(|seed| {
            self.vm()
                .top_level_navigation_history()
                .request(seed)
                .with_about_document_state(pending.about_document_state.clone())
        });
        let about_document_state = navigation_history.as_ref().map_or_else(
            || pending.about_document_state.clone(),
            |history| history.about_document_state(&pending.url),
        );
        let fetched_service_worker_client = match &mut loaded {
            Ok(LoadedFollowedLocationNavigation::StreamingDocument { resource, .. }) => {
                resource.reserved_service_worker_client.take()
            }
            _ => None,
        };
        let reserved_service_worker_client_id =
            fetched_service_worker_client.map(|reserved| reserved.release());
        let service_worker_client_navigate = pending.service_worker_client_navigate;
        let web_mcp_invocation = pending.web_mcp_invocation;
        let loaded = match loaded {
            Ok(loaded) => loaded,
            Err(error) => {
                if let Some(id) = web_mcp_invocation {
                    self.vm_mut().fail_web_mcp_navigation(id);
                }
                self.reject_failed_followed_location_navigation(
                    &initiator_url,
                    reserved_service_worker_client_id,
                    service_worker_client_navigate,
                    &error,
                );
                return Err(error);
            }
        };
        let loaded = match loaded {
            LoadedFollowedLocationNavigation::NoDocument => {
                if let Some(id) = web_mcp_invocation {
                    self.vm_mut().fail_web_mcp_navigation(id);
                }
                self.abort_followed_navigation_without_document(
                    &initiator_url,
                    reserved_service_worker_client_id,
                    service_worker_client_navigate,
                );
                return Ok(PageVmDocumentCommitPreparation::Uncommitted(Box::new(
                    PageVmFollowNavigationTurnOutcome::Completed,
                )));
            }
            LoadedFollowedLocationNavigation::Download(download) => {
                if let Some(id) = web_mcp_invocation {
                    self.vm_mut().fail_web_mcp_navigation(id);
                }
                self.abort_followed_navigation_without_document(
                    &initiator_url,
                    reserved_service_worker_client_id,
                    service_worker_client_navigate,
                );
                return Ok(PageVmDocumentCommitPreparation::Uncommitted(Box::new(
                    PageVmFollowNavigationTurnOutcome::Download(download),
                )));
            }
            loaded @ (LoadedFollowedLocationNavigation::StreamingDocument { .. }
            | LoadedFollowedLocationNavigation::ExternalDocument { .. }) => loaded,
        };

        let final_url = match &loaded {
            LoadedFollowedLocationNavigation::StreamingDocument { resource, .. } => {
                &resource.fetch_result.response().final_url
            }
            LoadedFollowedLocationNavigation::ExternalDocument { final_url, .. } => final_url,
            _ => unreachable!("only a Document response reaches navigation commit"),
        };
        // This path freezes the next Document's seed before retiring the old
        // realm. Publish its current policy at the same pre-unload boundary used
        // by browser-owned navigation commits.
        self.vm_mut().publish_main_document_navigation_history()?;
        let history_policy_container = navigation_history
            .as_ref()
            .and_then(|history| history.history_policy_container(final_url));
        let navigation_bootstrap_entry = navigation_history
            .as_ref()
            .map(|history| history.resolve(final_url))
            .transpose()?;
        Ok(PageVmDocumentCommitPreparation::Prepared(Box::new(
            PageVmPreparedFollowedNavigationCommit {
                initiator_url,
                navigation_handoff: pending.handoff,
                loaded,
                initial_document_environment: pending.initial_document_environment,
                navigation_bootstrap_entry,
                about_document_state,
                history_policy_container,
                reserved_service_worker_client_id,
                service_worker_client_navigate,
                web_mcp_invocation,
                stage,
            },
        )))
    }

    #[cfg(test)]
    async fn finish_prepared_followed_location_navigation_for_test(
        &mut self,
        pending_document_lifecycle_turn: &mut Option<PendingDocumentLifecycleTurn>,
        prepared: PageVmPreparedFollowedNavigationCommit,
    ) -> Result<PageVmFollowNavigationTurnOutcome> {
        let PageVmPreparedFollowedNavigationCommit {
            initiator_url,
            loaded,
            navigation_bootstrap_entry,
            about_document_state,
            history_policy_container,
            reserved_service_worker_client_id,
            service_worker_client_navigate,
            web_mcp_invocation,
            stage,
            ..
        } = prepared;
        let outcome = match self
            .bootstrap_followed_location_navigation(
                loaded,
                navigation_bootstrap_entry,
                about_document_state,
                history_policy_container,
                reserved_service_worker_client_id,
                web_mcp_invocation,
                stage,
                FollowedLocationNavigationBootstrapBoundary::ContinuePhaseOne,
            )
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                self.reject_failed_followed_location_navigation(
                    &initiator_url,
                    reserved_service_worker_client_id,
                    service_worker_client_navigate,
                    &error,
                );
                return Err(error);
            }
        };
        Ok(match outcome {
            PageVmFollowedNavigationBuildOutcome::ContinuePostParseLifecycle {
                page_vm,
                page_tasks,
                stage,
                started,
            } => {
                *self = page_vm;
                if let Some(continuation) = service_worker_client_navigate {
                    self.vm_mut()
                        .complete_pending_service_worker_client_navigate_after_follow(continuation);
                }
                let lifecycle = self
                    .begin_post_parse_lifecycle_on_named_owner_lane(
                        pending_document_lifecycle_turn,
                        page_tasks,
                        stage,
                        started,
                    )
                    .await?;
                PageVmFollowNavigationTurnOutcome::PostParseLifecycle {
                    target_stage: stage,
                    outcome: lifecycle,
                }
            }
            PageVmFollowedNavigationBuildOutcome::Download(download) => {
                if let Some(client_id) = reserved_service_worker_client_id {
                    self.vm_mut()
                        .unregister_reserved_service_worker_client_after_navigation_abort(
                            client_id,
                        );
                }
                self.vm_mut()
                    .restore_top_level_location_runtime_state(&initiator_url);
                if let Some(continuation) = service_worker_client_navigate {
                    self.vm_mut()
                        .reject_pending_service_worker_client_navigate_after_follow(
                            continuation,
                            "Cannot navigate to URL.".to_owned(),
                        );
                }
                PageVmFollowNavigationTurnOutcome::Download(download)
            }
            PageVmFollowedNavigationBuildOutcome::PendingPhaseOne(mut pending) => {
                pending.metadata.service_worker_client_navigate = service_worker_client_navigate;
                pending.metadata.abort_reserved_service_worker_client_id =
                    reserved_service_worker_client_id;
                pending.metadata.abort_navigation_initiator_url = Some(initiator_url);
                let error = anyhow!(
                    "standalone PageVm navigation cannot retain an owner-owned pending phase-one residence"
                );
                let browser_context_runtime = pending
                    .page_vm()
                    .runtime_hooks
                    .browser_context_runtime
                    .clone();
                pending.metadata.reject(
                    None,
                    &browser_context_runtime,
                    format!("Cannot navigate to URL: {error}"),
                );
                pending.page_vm_mut().close_for_context_teardown();
                return Err(error);
            }
            PageVmFollowedNavigationBuildOutcome::TriggeredNavigation { page_vm, stage } => {
                *self = page_vm;
                if let Some(continuation) = service_worker_client_navigate {
                    self.vm_mut()
                        .complete_pending_service_worker_client_navigate_after_follow(continuation);
                }
                PageVmFollowNavigationTurnOutcome::TriggeredNavigation { stage }
            }
        })
    }

    pub(in crate::runtime) fn validate_prepared_followed_location_navigation(
        &mut self,
        prepared: PageVmPreparedFollowedNavigationCommit,
    ) -> Result<PageVmValidatedFollowedNavigationCommit> {
        let PageVmPreparedFollowedNavigationCommit {
            initiator_url,
            navigation_handoff,
            loaded,
            initial_document_environment,
            navigation_bootstrap_entry,
            about_document_state,
            history_policy_container,
            reserved_service_worker_client_id,
            service_worker_client_navigate,
            web_mcp_invocation,
            stage,
        } = prepared;
        let mut env = self.followed_location_navigation_env();
        env.about_document_state = about_document_state;
        env.history_policy_container = history_policy_container;
        let mut runtime_hooks = self.runtime_hooks.clone().for_cross_document_commit();
        runtime_hooks.web_mcp_navigation = web_mcp_invocation.clone();
        #[cfg(test)]
        {
            if loaded.has_header_for_test("x-moli-test-missing-navigation-script-environment") {
                runtime_hooks.renderer_page_script_environment = None;
            }
        }
        let browser_context_runtime = runtime_hooks.browser_context_runtime.clone();
        let local_executor = self.local_executor.clone();
        let request_client = self.request_client.clone();
        let page_id = self.page_id;
        #[cfg(test)]
        let commit_page_id =
            if loaded.has_header_for_test("x-moli-test-mismatched-navigation-page-id") {
                PageId::new_for_testing(page_id.as_u64() + 1)
            } else {
                page_id
            };
        #[cfg(not(test))]
        let commit_page_id = page_id;
        let commit_result = (|| {
            let environment = runtime_hooks.renderer_page_script_environment.as_ref().ok_or_else(|| {
                anyhow!("owner-managed navigation commit requires a renderer Page script environment")
            })?;
            let (final_url, headers) = loaded
                .document_response()
                .expect("validated Document response");
            let bootstrap = if moli_url::is_about_blank(final_url)
                && let Some(inherited) = initial_document_environment
            {
                let mut bootstrap = environment.bootstrap_replacement_document_isolate()?;
                bootstrap.initial_document_environment =
                    Some(inherited.take(environment.isolate_identity_key())?);
                Some(bootstrap)
            } else {
                None
            };
            let (source_commit, _) = self.prepare_source_document_commit(
                &mut runtime_hooks,
                commit_page_id,
                final_url,
                headers,
                bootstrap
                    .as_ref()
                    .and_then(|bootstrap| bootstrap.initial_document_environment.as_ref()),
                env.history_policy_container.as_ref(),
                None,
                self.document_settings.bypass_content_security_policy,
            )?;
            if let Some(bootstrap) = bootstrap {
                runtime_hooks.prepared_renderer_document_isolate_bootstrap =
                    Some(std::rc::Rc::new(std::cell::RefCell::new(Some(bootstrap))));
            }
            Ok(source_commit)
        })();
        let source_commit = match commit_result {
            Ok(commit) => commit,
            Err(error) => {
                if let Some(id) = web_mcp_invocation {
                    self.vm_mut().fail_web_mcp_navigation(id);
                }
                self.reject_failed_followed_location_navigation(
                    &initiator_url,
                    reserved_service_worker_client_id,
                    service_worker_client_navigate,
                    &error,
                );
                return Err(error);
            }
        };
        let navigation = Box::new(PageVmCommittedNavigationBootstrap {
            payload: Some(PageVmCommittedNavigationBootstrapPayload::Followed(
                Box::new(FollowedNavigationBootstrapPayload {
                    page_id,
                    local_executor,
                    request_client,
                    env,
                    runtime_hooks,
                    navigation_bootstrap_entry,
                    loaded,
                    stage,
                }),
            )),
            browser_context_runtime,
            initiator_url: Some(initiator_url),
            navigation_handoff,
            reserved_service_worker_client_id,
            service_worker_client_navigate,
        });
        Ok(PageVmValidatedFollowedNavigationCommit {
            source_commit,
            navigation,
        })
    }

    pub(in crate::runtime) fn validate_prepared_document_response(
        &mut self,
        mut request: crate::runtime::owner::RendererCreateStreamingRawPageRequest,
        mut bootstrap: crate::script_vm::RendererDocumentIsolateBootstrap,
        reservation: crate::runtime::owner_local_store::RendererDocumentIsolateReservation,
    ) -> Result<PageVmValidatedFollowedNavigationCommit> {
        request.validate_bootstrap_configuration()?;
        self.vm_mut().publish_main_document_navigation_history()?;
        // Browser requests retain the destination identity while resolving the
        // latest source state at commit. A session-history position alone is
        // only a fallback for requests without that explicit history handle.
        let navigation_bootstrap_entry = if let Some(history) = request.navigation_history.as_ref()
        {
            Some(history.resolve(&request.final_url)?)
        } else if let Some(position) = request
            .main_document_commit
            .as_ref()
            .and_then(|commit| commit.session_history_position)
        {
            self.vm_mut()
                .capture_inherited_history_for_browser_commit(&request.final_url, position)?
        } else {
            None
        };
        if moli_url::is_about_blank(&request.final_url)
            && let Some(replacement) = request.document_replacement.as_ref()
        {
            if let Some(environment) = replacement.initial_document_environment.as_ref() {
                bootstrap.initial_document_environment = Some(
                    environment.take(
                        bootstrap
                            .clone_renderer_document_isolate_handle_for_owner_retention()
                            .identity_key(),
                    )?,
                );
            } else if let Some(preserve_referrer) = replacement.reload_preserves_navigation_referrer
            {
                bootstrap.initial_document_environment = Some(
                    self.vm_mut()
                        .capture_about_blank_reload_environment(preserve_referrer)?,
                );
            }
        }
        if let Some(state) = bootstrap
            .initial_document_environment
            .as_ref()
            .and_then(|environment| environment.about_document_state.clone())
            && let Some(history) = request.navigation_history.take()
        {
            request.navigation_history = Some(history.with_about_document_state(Some(state)));
        }
        ensure!(
            request.lifecycle_decider.is_none(),
            "a Page replacement cannot use a Page-creation lifecycle decider"
        );
        let environment = self
            .runtime_hooks
            .renderer_page_script_environment
            .as_ref()
            .ok_or_else(|| {
                anyhow!("prepared replacement requires the current Page script environment")
            })?;
        let navigation_handoff = environment
            .page_runtime_task_source()
            .next_top_level_navigation_handoff();
        let mut runtime_hooks = self.runtime_hooks.clone().for_cross_document_commit();
        let page_id = self.page_id;
        let (source_commit, destination_origin) = self.prepare_source_document_commit(
            &mut runtime_hooks,
            page_id,
            &request.final_url,
            &request.response_headers,
            bootstrap.initial_document_environment.as_ref(),
            request
                .navigation_history
                .as_ref()
                .and_then(|history| history.history_policy_container(&request.final_url))
                .as_ref(),
            request
                .main_document_commit
                .as_ref()
                .and_then(|commit| commit.navigation_policy.as_ref()),
            request.document_settings.bypass_content_security_policy,
        )?;
        let page_swap_origin = destination_origin.filter(|_| {
            !request
                .navigation_redirect_chain
                .iter()
                .any(|redirect| !moli_url::same_origin(&redirect.from_url, &redirect.to_url))
        });
        let runtime_hooks =
            runtime_hooks.with_prepared_renderer_document_isolate(bootstrap, reservation)?;
        let browser_context_runtime = runtime_hooks.browser_context_runtime.clone();
        let local_executor = self.local_executor.clone();
        let navigation = Box::new(PageVmCommittedNavigationBootstrap {
            payload: Some(PageVmCommittedNavigationBootstrapPayload::PreparedResponse(
                Box::new(PreparedResponseBootstrapPayload {
                    page_id,
                    local_executor,
                    runtime_hooks,
                    request,
                    navigation_bootstrap_entry,
                    page_swap_origin,
                }),
            )),
            browser_context_runtime,
            initiator_url: None,
            navigation_handoff,
            reserved_service_worker_client_id: None,
            service_worker_client_navigate: None,
        });
        Ok(PageVmValidatedFollowedNavigationCommit {
            source_commit,
            navigation,
        })
    }

    fn prepare_source_document_commit(
        &mut self,
        runtime_hooks: &mut PageVmRuntimeHooks,
        page_id: PageId,
        final_url: &Url,
        headers: &[(String, Vec<u8>)],
        inherited: Option<&crate::script_vm::ScriptVmInitialDocumentEnvironment>,
        history_policy: Option<&crate::runtime::RendererNavigationPolicy>,
        navigation_policy: Option<&crate::runtime::RendererNavigationPolicy>,
        bypass_content_security_policy: bool,
    ) -> Result<(PageVmSourceDocumentCommit, Option<String>)> {
        let policy = crate::document_runtime::DocumentPolicyContainer::for_navigation_response(
            headers,
            final_url,
            inherited.map(|environment| &environment.policy_container),
            history_policy,
            navigation_policy,
        )
        .with_content_security_policy_bypass(bypass_content_security_policy);
        let origin = inherited
            .map(|environment| environment.origin().to_owned())
            .unwrap_or_else(|| moli_url::origin_ascii_serialization(final_url));
        let transition = self
            .vm()
            .initial_window_transition_for_commit(&origin, &policy, inherited)?;
        // Prepare the ownership action while the source is live. The local-task
        // guard publishes Committed before detaching or transferring this Window.
        let commit = if page_id == self.page_id
            && transition == crate::frame_owner_model::FrameDocumentLocalWindowTransition::ReuseInitialEmptyLocalWindow
        {
            let window = std::rc::Rc::new(std::cell::RefCell::new(None));
            runtime_hooks.reused_initial_window = Some(window.clone());
            PageVmSourceDocumentCommit::ReuseInitialWindow(window)
        } else {
            PageVmSourceDocumentCommit::ReplaceWindow(
                self.prepare_main_window_proxy_navigation(page_id)?,
            )
        };
        Ok((
            commit,
            (!policy.sandbox.forces_opaque_origin).then_some(origin),
        ))
    }

    fn prepare_replacement_document_commit(
        &mut self,
        handoff: crate::page_task_queue::RendererTopLevelNavigationHandoff,
    ) -> Result<()> {
        ensure!(
            self.replacement_document_commit_handoff.is_none(),
            "replacement PageVm already owns a pending Document commit identity"
        );
        self.replacement_document_commit_handoff = Some(handoff);
        Ok(())
    }

    fn abort_followed_navigation_without_document(
        &mut self,
        initiator_url: &Url,
        reserved_service_worker_client_id: Option<
            crate::service_worker_runtime::ServiceWorkerClientId,
        >,
        service_worker_client_navigate: Option<
            crate::types::ServiceWorkerClientNavigateContinuation,
        >,
    ) {
        if let Some(client_id) = reserved_service_worker_client_id {
            self.vm_mut()
                .unregister_reserved_service_worker_client_after_navigation_abort(client_id);
        }
        self.vm_mut()
            .restore_top_level_location_runtime_state(initiator_url);
        if let Some(continuation) = service_worker_client_navigate {
            self.vm_mut()
                .reject_pending_service_worker_client_navigate_after_follow(
                    continuation,
                    "Cannot navigate to URL.".to_owned(),
                );
        }
    }

    fn reject_failed_followed_location_navigation(
        &mut self,
        initiator_url: &Url,
        reserved_service_worker_client_id: Option<
            crate::service_worker_runtime::ServiceWorkerClientId,
        >,
        service_worker_client_navigate: Option<
            crate::types::ServiceWorkerClientNavigateContinuation,
        >,
        error: &anyhow::Error,
    ) {
        let navigation_committed = !self.has_live_script_vm();
        if !navigation_committed {
            self.vm_mut()
                .restore_top_level_location_runtime_state(initiator_url);
        }
        if let Some(client_id) = reserved_service_worker_client_id {
            if navigation_committed {
                self.runtime_hooks
                    .browser_context_runtime
                    .unregister_service_worker_client(client_id);
            } else {
                self.vm_mut()
                    .unregister_reserved_service_worker_client_after_navigation_abort(client_id);
            }
        }
        let Some(continuation) = service_worker_client_navigate else {
            return;
        };
        let message = format!("Cannot navigate to URL: {error}");
        if navigation_committed {
            self.runtime_hooks
                .browser_context_runtime
                .service_worker_runtime()
                .enqueue_client_navigate_completed(
                    crate::types::ServiceWorkerClientNavigateCompletion {
                        request_id: continuation.request_id,
                        source_version_id: continuation.source_version_id,
                        source_run: continuation.source_run,
                        result: Err(
                            crate::service_worker_runtime::ServiceWorkerClientNavigateError::type_error(
                                message,
                            ),
                        ),
                    },
                );
        } else {
            self.vm_mut()
                .reject_pending_service_worker_client_navigate_after_follow(continuation, message);
        }
    }

    pub(in crate::runtime) fn replacement_document_commit_handoff(
        &self,
    ) -> Option<crate::page_task_queue::RendererTopLevelNavigationHandoff> {
        self.replacement_document_commit_handoff
    }

    pub(in crate::runtime) fn settle_replacement_document_commit(
        &mut self,
        handoff: crate::page_task_queue::RendererTopLevelNavigationHandoff,
    ) -> Result<()> {
        ensure!(
            self.replacement_document_commit_handoff == Some(handoff),
            "replacement Document commit identity changed before publication"
        );
        self.replacement_document_commit_handoff = None;
        Ok(())
    }

    pub(super) fn follow_pending_javascript_location_navigation_if_present(
        &mut self,
        stage: PageVmInitStage,
    ) -> Result<PageVmFollowNavigationTurnOutcome> {
        let Some(pending) = self.vm_mut().take_pending_location_navigation_of_kind(
            crate::native_bridge::PendingLocationNavigationKind::JavascriptUrl,
        ) else {
            return Ok(PageVmFollowNavigationTurnOutcome::Completed);
        };
        let initiator_url = self.vm().document_runtime.document_url().clone();
        let service_worker_client_navigate = pending.service_worker_client_navigate;
        let outcome =
            self.follow_taken_javascript_location_navigation(initiator_url, pending.url, stage);
        if let Some(continuation) = service_worker_client_navigate {
            match &outcome {
                Ok(PageVmFollowNavigationTurnOutcome::Download(_)) => self
                    .vm_mut()
                    .reject_pending_service_worker_client_navigate_after_follow(
                        continuation,
                        "Cannot navigate to URL.".to_owned(),
                    ),
                Ok(PageVmFollowNavigationTurnOutcome::Completed)
                | Ok(PageVmFollowNavigationTurnOutcome::PostParseLifecycle { .. })
                | Ok(PageVmFollowNavigationTurnOutcome::TriggeredNavigation { .. }) => self
                    .vm_mut()
                    .complete_pending_service_worker_client_navigate_after_follow(continuation),
                Err(error) => self
                    .vm_mut()
                    .reject_pending_service_worker_client_navigate_after_follow(
                        continuation,
                        format!("Cannot navigate to URL: {error}"),
                    ),
            }
        }
        outcome
    }

    fn follow_taken_javascript_location_navigation(
        &mut self,
        initiator_url: Url,
        url: Url,
        stage: PageVmInitStage,
    ) -> Result<PageVmFollowNavigationTurnOutcome> {
        let source = crate::javascript_url::decoded_source(&url);
        tracing::debug!(
            stage = ?stage,
            %url,
            source_len = source.len(),
            "executing pending javascript location navigation"
        );
        self.vm_mut()
            .restore_top_level_location_runtime_state(&initiator_url);
        if self.vm().script_execution_disabled() {
            return Ok(PageVmFollowNavigationTurnOutcome::Completed);
        }
        let replacement_html = self
            .vm_mut()
            .eval_javascript_url_runtime_turn(&source, &initiator_url)?;
        // Chromium suppresses a string completion when the script synchronously
        // starts a normal navigation or submits a form. That newer navigation
        // owns the target Document and must win over javascript: replacement.
        if self.vm().has_pending_location_navigation() {
            return Ok(PageVmFollowNavigationTurnOutcome::TriggeredNavigation { stage });
        }
        if self
            .vm()
            .has_planned_form_navigation_to(crate::native_bridge::OwnerDispatchScope::Top)
        {
            return Ok(PageVmFollowNavigationTurnOutcome::Completed);
        }
        if let Some(replacement_html) = replacement_html {
            self.document_lifecycle.set_next_document_open_start_reason(
                RendererLifecycleStartReason::JavascriptDocumentReplacement,
            );
            let replacement_html = serde_json::to_string(&replacement_html)?;
            let execution = self.vm_mut().exec_runtime_turn(
                &format!("document.open(); document.write({replacement_html}); document.close();"),
                Some(&url),
            );
            self.document_lifecycle.set_next_document_open_start_reason(
                RendererLifecycleStartReason::ExplicitDocumentOpen,
            );
            execution?;
        }
        if self.vm().has_pending_location_navigation() {
            Ok(PageVmFollowNavigationTurnOutcome::TriggeredNavigation { stage })
        } else {
            Ok(PageVmFollowNavigationTurnOutcome::Completed)
        }
    }

    fn followed_location_navigation_env(&self) -> PageVmEnvConfig {
        PageVmEnvConfig {
            window_identity: self.vm().page_window_identity(),
            main_document_commit: None,
            web_storage: self.vm().web_storage_handles(),
            document_start_scripts: self.document_start_scripts.clone(),
            runtime_bindings: self.runtime_bindings.clone(),
            runtime_inspector_session_restore_snapshots: self
                .runtime_inspector_session_restore_snapshots(),
            runtime_isolated_worlds: self.runtime_isolated_worlds.clone(),
            permission_overrides: self.permission_overrides.clone(),
            extra_http_headers: self.extra_http_headers.clone(),
            navigator_identity: self.navigator_identity.clone(),
            document_policy_container: crate::document_runtime::DocumentPolicyContainer {
                document_content_security_policies: self.vm().document_content_security_policies(),
                ..Default::default()
            },
            document_default_language: None,
            document_last_modified: None,
            document_response_status: None,
            document_settings: moli_page_types::DocumentSettings {
                script_execution_disabled: self.script_execution_disabled(),
                ..self.document_settings.clone()
            },
            network_offline: self.network_offline,
            blocked_url_patterns: self.blocked_url_patterns.clone(),
            indexed_db_manager: self.indexed_db_manager.clone(),
            storage_bucket_store: self.storage_bucket_store.clone(),
            fetch_subresource_interception_classes: self
                .request_client
                .page_network_policy()
                .subresource_interception_config(),
            layout_configuration: self.layout_configuration,
            wpt_extensions_enabled: self.wpt_extensions_enabled,
            root_frame_id: self.vm().root_frame_id().map(str::to_owned),
            top_level_storage_key: None,
            navigation_bootstrap_entry: None,
            about_document_state: None,
            history_policy_container: None,
            navigation_history_source: Some(self.vm().top_level_navigation_history()),
            reserved_service_worker_client_id: None,
        }
    }

    #[cfg(test)]
    async fn bootstrap_followed_location_navigation(
        &mut self,
        loaded: LoadedFollowedLocationNavigation,
        navigation_bootstrap_entry: Option<crate::native_bridge::NavigationHistoryEntrySeed>,
        about_document_state: Option<crate::runtime::RendererAboutDocumentState>,
        history_policy_container: Option<crate::runtime::RendererNavigationPolicy>,
        reserved_service_worker_client_id: Option<
            crate::service_worker_runtime::ServiceWorkerClientId,
        >,
        web_mcp_invocation: Option<moli_page_types::RendererWebMcpNavigation>,
        stage: PageVmInitStage,
        boundary: FollowedLocationNavigationBootstrapBoundary,
    ) -> Result<PageVmFollowedNavigationBuildOutcome> {
        debug_assert!(
            is_on_named_owner_execution_lane_for(&self.local_executor),
            "async followed location-navigation rebuild must execute on the matching named owner lane"
        );
        debug_assert!(matches!(
            &loaded,
            LoadedFollowedLocationNavigation::StreamingDocument { .. }
                | LoadedFollowedLocationNavigation::ExternalDocument { .. }
        ));
        let mut env = self.followed_location_navigation_env();
        env.about_document_state = about_document_state;
        env.history_policy_container = history_policy_container;
        let mut runtime_hooks = self.runtime_hooks.clone().for_cross_document_commit();
        runtime_hooks.web_mcp_navigation = web_mcp_invocation;
        let mut request_client = self.request_client.clone();
        if runtime_hooks.renderer_page_script_environment.is_some() {
            let previous_unload = self
                .prepare_main_window_proxy_navigation(self.page_id)?
                .unload_and_detach(
                    loaded.page_swap_navigation(&env, navigation_bootstrap_entry.as_ref()),
                );
            request_client.set_previous_document_unload_seed(previous_unload);
            self.record_main_navigation_commit();
            self.retire_committed_main_script_vm();
        } else {
            self.record_main_navigation_commit();
            // This low-level fixture deliberately rebuilds an isolate while
            // retaining the Page task sources. Retire the old registration
            // before rebinding that source; production Page replacements
            // retain their admitted isolate and take the branch above.
            self.vm()
                .unregister_document_isolate_platform_for_context_teardown();
        }
        bootstrap_committed_followed_location_navigation(
            self.page_id,
            self.local_executor.clone(),
            request_client,
            env,
            runtime_hooks,
            navigation_bootstrap_entry,
            reserved_service_worker_client_id,
            stage,
            loaded,
            boundary,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::{
        LoadedFollowedLocationNavigation, about_blank_navigation_response,
        build_followed_location_navigation_request, load_followed_location_navigation,
        update_history_entry_after_redirect,
    };
    use crate::network::ResourceRequestClient;
    use crate::runtime::RendererBrowserContextRuntime;
    use moli_fetch::{BrowserNavigationRequestKind, FetchCancelHandle, outgoing_request_headers};
    use url::Url;

    #[test]
    fn window_calls_do_not_wait_for_cold_service_worker_storage() {
        use std::{sync::mpsc, time::Duration};

        use crate::runtime::PageVmTaskExecutorTestHarness;

        let cases = [
            (
                "location",
                "location.href = 'http://127.0.0.1:1/next'; 'queued'",
            ),
            (
                "iframe",
                "const frame = document.createElement('iframe'); \
                 frame.src = 'http://127.0.0.1:1/child'; \
                 document.body.appendChild(frame); 'queued'",
            ),
            (
                "lookup",
                "navigator.serviceWorker.getRegistration(); navigator.serviceWorker.getRegistrations(); navigator.serviceWorker.ready; 'queued'",
            ),
            (
                "worker",
                "globalThis.worker = new Worker('/worker.js'); 'queued'",
            ),
            (
                "register",
                "globalThis.registrationState = 'pending'; globalThis.timerFired = false; \
                 navigator.serviceWorker.ready; \
                 navigator.serviceWorker.register('/sw.js').then(\
                   () => { registrationState = 'resolved'; }, \
                   () => { registrationState = 'rejected'; }\
                 ); setTimeout(() => { timerFired = true; }, 0); 'queued'",
            ),
        ];
        for (entry, script) in cases {
            let directory = tempfile::tempdir().unwrap();
            let database = directory.path().join("service-worker.sqlite");
            let fresh_partition = entry == "register";
            if !fresh_partition {
                std::fs::File::create(&database).unwrap();
            }
            let storage = moli_sqlite::Runtime::new().unwrap();
            let store = crate::ServiceWorkerResourceStore::deferred(
                database,
                storage.handle(),
                fresh_partition,
            );
            let (page_ready, ready) = mpsc::channel();
            let (start, go) = mpsc::channel();
            let (reply, replied) = mpsc::channel();
            let page = std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let _enter = runtime.enter();
                let owner = RendererBrowserContextRuntime::new_with_service_worker_resource_store(
                    store.into(),
                    false,
                );
                let loader = ResourceRequestClient::new(&Default::default()).unwrap();
                let document_url = if matches!(entry, "register" | "lookup" | "worker") {
                    "http://127.0.0.1:1/page.html"
                } else {
                    "about:blank"
                };
                let mut page = PageVmTaskExecutorTestHarness::new_with_browser_context_runtime(
                    Url::parse(document_url).unwrap(),
                    &loader,
                    owner.handle(),
                );
                page_ready.send(()).unwrap();
                if go.recv().is_ok() {
                    let result = page.eval(script);
                    if entry == "location" {
                        assert!(page.has_pending_location_navigation());
                    }
                    if fresh_partition {
                        assert_eq!(page.eval("registrationState").unwrap(), "pending");
                        runtime
                            .block_on(page.advance_timers_until_deadline_for_test(&loader))
                            .unwrap();
                        assert_eq!(
                            page.eval("`${timerFired}:${registrationState}`").unwrap(),
                            "true:pending"
                        );
                    }
                    let _ = reply.send(result);
                }
            });
            ready.recv_timeout(Duration::from_secs(5)).unwrap();

            let (held, holding) = mpsc::channel();
            let (release, released) = mpsc::channel::<()>();
            storage
                .handle()
                .spawn(async move {
                    held.send(()).unwrap();
                    // This gate keeps the SQLite runtime's only async worker
                    // occupied, including before it can enqueue a blocking query.
                    let _ = released.recv();
                })
                .unwrap();
            holding.recv_timeout(Duration::from_secs(5)).unwrap();
            start.send(()).unwrap();
            let result = replied.recv_timeout(Duration::from_secs(5));
            drop(release);
            page.join().unwrap();
            assert_eq!(result.expect(entry).unwrap(), "queued");
        }
    }

    #[test]
    fn redirected_history_preserves_entry_identity_and_source_snapshot() {
        use moli_page_types::{
            NavigationHistoryMutation, cross_document_navigation_seed,
            initial_navigation_history_seed,
        };

        let initial = initial_navigation_history_seed(true, "https://source.test/first");
        let requested = Url::parse("https://source.test/redirect").unwrap();
        let final_url = Url::parse("https://destination.test/second").unwrap();
        let mut seed = cross_document_navigation_seed(
            initial.entries,
            initial.current_index,
            0,
            &requested,
            NavigationHistoryMutation::Push,
            moli_page_types::NavigationSourceDocument::NonInitial,
        );
        let activation = seed.activation.as_ref().unwrap();
        let key = activation.entry.key.clone();
        let source = activation.from.clone().unwrap();

        update_history_entry_after_redirect(&mut seed, &final_url);

        let current = &seed.entries[seed.current_index as usize];
        assert_eq!(current.url, final_url.as_str());
        assert_eq!(current.key, key);
        let activation = seed.activation.unwrap();
        assert_eq!(&activation.entry, current);
        assert_eq!(activation.from, Some(source));
    }

    #[test]
    fn followed_location_navigation_request_uses_document_url_as_initiator() {
        let initiator_url =
            Url::parse("https://example.com/path/index.html?from=challenge").unwrap();
        let target_url = Url::parse("https://example.com/path/index.html?from=challenge").unwrap();

        let request = build_followed_location_navigation_request(
            Some(&initiator_url),
            &target_url,
            "GET",
            None,
            Vec::new(),
            BrowserNavigationRequestKind::Navigate,
            None,
        )
        .unwrap();
        let headers = outgoing_request_headers(&Default::default(), &request, None);

        assert_eq!(
            request.cookie_context.initiator_url.as_ref(),
            Some(&initiator_url)
        );
        assert_eq!(
            moli_fetch::Request::get(target_url.as_str())
                .unwrap()
                .cookie_context
                .initiator_url,
            None
        );
        assert_eq!(
            headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("referer"))
                .map(|(_, value)| value.as_str()),
            Some(initiator_url.as_str())
        );
        assert_eq!(
            headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("sec-fetch-site"))
                .map(|(_, value)| value.as_str()),
            Some("same-origin")
        );
    }

    #[test]
    fn followed_location_reload_preserves_request_kind_and_browser_headers() {
        let initiator_url = Url::parse("https://example.com/current").unwrap();
        let target_url = initiator_url.clone();

        let request = build_followed_location_navigation_request(
            Some(&initiator_url),
            &target_url,
            "GET",
            None,
            Vec::new(),
            BrowserNavigationRequestKind::Reload,
            None,
        )
        .unwrap();
        let headers = outgoing_request_headers(&Default::default(), &request, None);

        assert_eq!(
            request.browser_navigation_kind(),
            BrowserNavigationRequestKind::Reload
        );
        assert_eq!(
            headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("cache-control"))
                .map(|(_, value)| value.as_str()),
            Some("max-age=0")
        );
    }

    #[test]
    fn followed_location_navigation_preserves_post_request() {
        let initiator_url = Url::parse("https://example.com/form").unwrap();
        let target_url = Url::parse("https://example.com/submit").unwrap();
        let body = bytes::Bytes::from_static(b"answer=42");

        let request = build_followed_location_navigation_request(
            Some(&initiator_url),
            &target_url,
            "POST",
            Some(body.clone()),
            vec![(
                "Content-Type".to_owned(),
                "application/x-www-form-urlencoded".to_owned(),
            )],
            BrowserNavigationRequestKind::Navigate,
            None,
        )
        .unwrap();

        assert_eq!(request.method, "POST");
        assert_eq!(request.body, Some(body));
        assert_eq!(
            request.request_headers.to_byte_strings(),
            vec![(
                "Content-Type".to_owned(),
                "application/x-www-form-urlencoded".to_owned(),
            )]
        );
    }

    #[tokio::test]
    async fn local_navigation_fetch_preserves_the_request_method() {
        let loader = ResourceRequestClient::new(&Default::default()).unwrap();
        let runtime = RendererBrowserContextRuntime::new();
        let initiator = Url::parse("https://navigation.test/form").unwrap();
        for method in ["HEAD", "POST"] {
            let result = load_followed_location_navigation(
                &loader,
                &runtime.handle(),
                Some(initiator.clone()),
                Url::parse("blob:https://navigation.test/unregistered").unwrap(),
                method.to_owned(),
                None,
                Vec::new(),
                BrowserNavigationRequestKind::Navigate,
                None,
                false,
                None,
                FetchCancelHandle::new(),
            )
            .await;
            match result {
                Err(error) => assert_eq!(
                    error.to_string(),
                    format!("blob URL fetch requires GET, got `{method}`")
                ),
                Ok(_) => panic!("blob navigation must not substitute GET for {method}"),
            }
        }
        let data = load_followed_location_navigation(
            &loader,
            &runtime.handle(),
            Some(initiator),
            Url::parse("data:text/html,<p>payload</p>").unwrap(),
            "POST".to_owned(),
            Some(bytes::Bytes::from_static(b"upload")),
            Vec::new(),
            BrowserNavigationRequestKind::Navigate,
            None,
            false,
            None,
            FetchCancelHandle::new(),
        )
        .await
        .unwrap();
        assert!(matches!(
            data,
            LoadedFollowedLocationNavigation::ExternalDocument {
                response_status: 200,
                ..
            }
        ));
    }

    #[test]
    fn about_blank_followed_location_navigation_uses_synthetic_response() {
        let url = Url::parse("about:blank#fragment").unwrap();
        let response = about_blank_navigation_response(&url).unwrap();

        assert_eq!(response.head().final_url.as_str(), "about:blank#fragment");
        assert_eq!(response.head().status, 200);
        assert_eq!(
            response
                .head()
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map(|(_, value)| value.as_slice()),
            Some(b"text/html; charset=utf-8".as_slice())
        );
    }
}
