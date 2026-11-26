//! Document resource admission shared by source consumers. The load lease owns
//! Network identity and completion; consumers own decoding and execution.

use anyhow::{Result, anyhow};
use moli_fetch::{FetchCancelHandle, Request, RequestMode, Response};

use super::{
    ResourceRequestClient,
    loads::{ResourceLoadDisposition, ResourceLoadLease},
};
use crate::types::{
    PendingSubresourceFetchInfo, SubresourceRequestInitiatorType, SubresourceResourceType,
};

pub(crate) struct ResourceLoadOutcome {
    pub(crate) response: Result<Response>,
    pub(crate) source: ResourceResponseSource,
    pub(crate) native_timing: Option<moli_fetch::FetchResponseTiming>,
    pub(crate) reused_in_document: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) enum ResourceResponseSource {
    #[default]
    Network,
    ServiceWorker {
        filter: Option<crate::types::AsyncSubresourceFetchResponseFilter>,
        response_url: Option<url::Url>,
    },
}

impl ResourceResponseSource {
    pub(crate) fn filter(&self) -> Option<&crate::types::AsyncSubresourceFetchResponseFilter> {
        match self {
            Self::Network => None,
            Self::ServiceWorker { filter, .. } => filter.as_ref(),
        }
    }

}

#[derive(Clone)]
pub(crate) struct ResourceServiceWorkerContext {
    pub(crate) browser_context_runtime: crate::runtime::RendererBrowserContextRuntime,
    pub(crate) client_id: crate::service_worker_runtime::ServiceWorkerClientId,
    pub(crate) document_url: url::Url,
    pub(crate) destination: Option<crate::service_worker_runtime::ServiceWorkerRequestDestination>,
}

impl ResourceRequestClient {
    pub(crate) fn fetch_resource_text_callback_with_load<F>(
        &self,
        request: Request,
        resource_type: SubresourceResourceType,
        request_initiator_type: SubresourceRequestInitiatorType,
        resource_load: ResourceLoadLease,
        callback: F,
    ) -> Result<()>
    where
        F: FnOnce(Result<Response>) + Send + 'static,
    {
        if resource_load.network_request_handle().is_none()
            && let Some(authority) = self.document_resource_loader()?
        {
            authority.begin_resource_load(
                &request,
                resource_type,
                request_initiator_type,
                Some(resource_load.clone()),
            )?;
        }
        let client = self.clone();
        resource_load.task_runner().spawn(async move {
            let outcome = client
                .fetch_resource_text(
                    request,
                    resource_type,
                    request_initiator_type,
                    Some(resource_load),
                )
                .await;
            callback(outcome.response);
        });
        Ok(())
    }

    pub(crate) async fn fetch_resource_text(
        &self,
        request: Request,
        resource_type: SubresourceResourceType,
        request_initiator_type: SubresourceRequestInitiatorType,
        resource_load: Option<ResourceLoadLease>,
    ) -> ResourceLoadOutcome {
        self.fetch_resource_text_with_service_worker(
            request,
            resource_type,
            request_initiator_type,
            resource_load,
            None,
        )
        .await
    }

    pub(crate) async fn fetch_resource_text_with_service_worker(
        &self,
        request: Request,
        resource_type: SubresourceResourceType,
        request_initiator_type: SubresourceRequestInitiatorType,
        resource_load: Option<ResourceLoadLease>,
        service_worker: Option<ResourceServiceWorkerContext>,
    ) -> ResourceLoadOutcome {
        self.fetch_resource_text_with_service_worker_and_cancel(
            request, resource_type, request_initiator_type, resource_load,
            service_worker, FetchCancelHandle::new(), false,
        ).await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn fetch_resource_text_with_service_worker_and_cancel(
        &self,
        request: Request,
        resource_type: SubresourceResourceType,
        request_initiator_type: SubresourceRequestInitiatorType,
        resource_load: Option<ResourceLoadLease>,
        service_worker: Option<ResourceServiceWorkerContext>,
        cancel: FetchCancelHandle,
        reuse_in_document: bool,
    ) -> ResourceLoadOutcome {
        let load = if resource_load
            .as_ref()
            .is_some_and(|load| load.network_request_handle().is_some())
        {
            // Admission captured the request's owner and output. A transferred
            // Window load may start polling after document.open() has already
            // dropped that Document authority; the live lease remains valid.
            resource_load
        } else {
            let admission = self
                .document_resource_loader()
                .and_then(|authority| match authority {
                    Some(authority) => authority
                        .begin_resource_load(
                            &request,
                            resource_type,
                            request_initiator_type,
                            resource_load,
                        )
                        .map(Some),
                    None => Ok(resource_load),
                });
            match admission {
                Ok(load) => load,
                Err(error) => {
                    return ResourceLoadOutcome {
                        response: Err(error),
                        source: ResourceResponseSource::Network,
                        native_timing: None,
                        reused_in_document: false,
                    };
                }
            }
        };
        let interception = load
            .as_ref()
            .and_then(ResourceLoadLease::interception_context);
        let (outcome, body) = self
            .fetch_resource_text_inner(
                request,
                resource_type,
                request_initiator_type,
                load.clone(),
                service_worker,
                interception,
                cancel,
                reuse_in_document,
            )
            .await;
        if let Some(load) = load {
            load.finish_network(
                outcome.response.as_ref().map_err(|error| error.to_string()),
                body,
            );
            load.finish();
        }
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch_resource_text_inner(
        &self,
        request: Request,
        resource_type: SubresourceResourceType,
        request_initiator_type: SubresourceRequestInitiatorType,
        resource_load: Option<ResourceLoadLease>,
        service_worker: Option<ResourceServiceWorkerContext>,
        interception: Option<(
            super::interception_output::ResourceInterceptionContext,
            Option<String>,
            url::Url,
        )>,
        cancel: FetchCancelHandle,
        reuse_in_document: bool,
    ) -> (
        ResourceLoadOutcome,
        Option<crate::types::SubresourceResponseBody>,
    ) {
        if self
            .page_network_policy()
            .should_intercept_subresource(resource_type)
            && matches!(request.url.scheme(), "http" | "https")
            && self.is_document_bound()
        {
            let Some((interception, frame_id, document_url)) = interception else {
                return (
                    ResourceLoadOutcome {
                        response: Err(anyhow!(
                            "resource interception has no Document output owner"
                        )),
                        source: ResourceResponseSource::Network,
                        native_timing: None,
                        reused_in_document: false,
                    },
                    None,
                );
            };
            let load = resource_load.expect("Document resource admission owns a lease");
            let Some(handle) = load.network_request_handle() else {
                return (
                    ResourceLoadOutcome {
                        response: Err(anyhow!("net::ERR_ABORTED")),
                        source: ResourceResponseSource::Network,
                        native_timing: None,
                        reused_in_document: false,
                    },
                    None,
                );
            };
            load.attach_cancel_handle(cancel.clone());
            let mut request = self.bind_browser_site_context(request);
            self.prepare_service_worker_request(&mut request);
            let (request_headers, request_cookie_report) =
                self.prepare_subresource_request_observation(request.clone());
            let info = PendingSubresourceFetchInfo {
                load_metadata: None,
                internal_id: super::interception_control::next_subresource_request_id(),
                network_request_handle: Some(handle),
                frame_id,
                document_url,
                url: request.url.clone(),
                websocket_socket_id: None,
                method: request.method.clone(),
                request_headers,
                request_body: request
                    .body
                    .as_ref()
                    .map(|body| String::from_utf8_lossy(body).into_owned()),
                request_body_bytes: request.body.clone(),
                resource_type,
                request_cookie_report,
            };
            let mut controlled =
                crate::network_host::controlled_resource::ControlledResourceLoad::new(
                    interception,
                    request,
                    info,
                    load,
                    cancel.clone(),
                    request_initiator_type,
                );
            if let Some(context) = service_worker
                && let Some(runtime) = context
                    .browser_context_runtime
                    .service_worker_runtime_if_initialized()
            {
                controlled = controlled
                    .with_service_worker_from_request(Some(runtime), Some(context.client_id), context.destination);
            }
            let (mut outcome, body) = controlled.run_document_resource().await;
            outcome.native_timing = Some(cancel.response_timing());
            return (outcome, body);
        }
        if let Some(context) = service_worker {
            let task_runner = resource_load.as_ref().map_or_else(
                || self.resource_task_runner(),
                ResourceLoadLease::task_runner,
            );
            let fetch = context.browser_context_runtime.fetch_service_worker_subresource_for_client_with_metadata(
                context.client_id, context.document_url, &request, self, task_runner,
                context.destination.or_else(|| crate::service_worker_runtime::ServiceWorkerRequestDestination::for_subresource_resource_type(resource_type))
                    .unwrap_or(crate::service_worker_runtime::ServiceWorkerRequestDestination::Empty),
                resource_type,
            );
            let response = if let Some(load) = resource_load.as_ref() {
                    load.attach_cancel_handle(cancel.clone());
                tokio::select! {
                    response = fetch => response,
                    () = cancel.cancelled() => Err(anyhow!("net::ERR_ABORTED")),
                }
            } else {
                fetch.await
            };
            match response {
                Ok(Some(response)) => {
                    return (
                        ResourceLoadOutcome {
                            response: Ok((*response.response).into()),
                            native_timing: None,
                            reused_in_document: false,
                            source: if response.from_network_fallback {
                                ResourceResponseSource::Network
                            } else {
                                ResourceResponseSource::ServiceWorker {
                                    filter: response.response_filter,
                                    response_url: response.response_url,
                                }
                            },
                        },
                        None,
                    );
                }
                Ok(None) => {}
                Err(error) => {
                    return (
                        ResourceLoadOutcome {
                            response: Err(error),
                            source: ResourceResponseSource::Network,
                            native_timing: None,
                            reused_in_document: false,
                        },
                        None,
                    );
                }
            }
        }
        if reuse_in_document {
            if let Some(load) = &resource_load {
                load.attach_cancel_handle(cancel.clone());
            }
            let result = if resource_type == SubresourceResourceType::Stylesheet {
                self.fetch_document_resource_text_stream(request, cancel.clone()).await
            } else {
                self.fetch_browser_resource_text(request, Some(cancel.clone())).await
            };
            let (response, reused_in_document) = match result {
                Ok((response, reused)) => (Ok(response), reused),
                Err(error) => (Err(error), false),
            };
            return (
                ResourceLoadOutcome {
                    response,
                    source: ResourceResponseSource::Network,
                    native_timing: Some(cancel.response_timing()),
                    reused_in_document,
                },
                None,
            );
        }
        let response = if resource_type == SubresourceResourceType::Script {
            // The shared script cache returns raw responses. Each consumer
            // applies its own CORS check before publishing the load result.
            let cors_origin = (request.request_mode == RequestMode::Cors
                && !self.web_security_disabled())
            .then(|| request.request_origin().cloned())
            .flatten();
            let credentials = request.credentials_mode;
            let response = match resource_load {
                Some(load) => {
                    self.fetch_cacheable_script_text_stream_with_load(request, load, cancel.clone())
                        .await
                }
                None => self.fetch_cacheable_script_text_stream_with_cancel(request, cancel.clone()).await,
            };
            response.and_then(|response| {
                if let Some(origin) = cors_origin {
                    crate::network_host::validate_cors_response_chain(
                        origin,
                        &response.head(),
                        credentials,
                        false,
                    )
                    .map_err(anyhow::Error::msg)?;
                }
                Ok(response)
            })
        } else {
            if let Some(load) = resource_load {
                load.attach_cancel_handle(cancel.clone());
            }
            self.fetch_browser_resource_text(request, Some(cancel.clone())).await.map(|(response, _)| response)
        };
        (
            ResourceLoadOutcome {
                response,
                source: ResourceResponseSource::Network,
                native_timing: Some(cancel.response_timing()),
                reused_in_document: false,
            },
            None,
        )
    }
}

impl super::context::DocumentResourceLoader {
    /// Request admission fixes identity and output independently of Fetch policy.
    /// It may run before the resource task is first polled.
    pub(crate) fn begin_resource_load(
        &self,
        request: &Request,
        resource_type: SubresourceResourceType,
        request_initiator_type: SubresourceRequestInitiatorType,
        resource_load: Option<ResourceLoadLease>,
    ) -> Result<ResourceLoadLease> {
        let load = resource_load
            .or_else(|| {
                self.register_load(
                    resource_type.into(),
                    ResourceLoadDisposition::Ordinary,
                    None,
                )
            })
            .ok_or_else(|| anyhow!("net::ERR_ABORTED"))?;
        let (_, frame_id) = self.interception_context();
        load.begin_network_request(
            self.network_output(),
            frame_id,
            self.fetch_context().document_url().clone(),
            request,
            resource_type,
            request_initiator_type,
        )
        .ok_or_else(|| anyhow!("net::ERR_ABORTED"))?;
        Ok(load)
    }
}
