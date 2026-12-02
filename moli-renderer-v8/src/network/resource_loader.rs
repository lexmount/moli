//! Document resource admission shared by source consumers. Interception owns
//! transport and its Network terminal; consumers own decoding and execution.

use anyhow::{Result, anyhow};
use moli_fetch::{FetchCancelHandle, Request, Response};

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
    pub(crate) network_observed: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) enum ResourceResponseSource {
    #[default]
    Network,
    ServiceWorker(Option<crate::types::AsyncSubresourceFetchResponseFilter>),
}

impl ResourceResponseSource {
    pub(crate) fn filter(&self) -> Option<&crate::types::AsyncSubresourceFetchResponseFilter> {
        match self {
            Self::Network => None,
            Self::ServiceWorker(filter) => filter.as_ref(),
        }
    }

    pub(crate) fn take_filter(
        &mut self,
    ) -> Option<crate::types::AsyncSubresourceFetchResponseFilter> {
        match self {
            Self::Network => None,
            Self::ServiceWorker(filter) => filter.take(),
        }
    }
}

pub(crate) struct ResourceServiceWorkerContext {
    pub(crate) browser_context_runtime: crate::runtime::RendererBrowserContextRuntime,
    pub(crate) client_id: crate::service_worker_runtime::ServiceWorkerClientId,
    pub(crate) document_url: url::Url,
    pub(crate) task_runner: super::RendererResourceTaskRunner,
}

impl ResourceRequestClient {
    pub(crate) fn uses_native_resource_loading(
        &self,
        resource_type: SubresourceResourceType,
        url: &url::Url,
    ) -> bool {
        matches!(url.scheme(), "http" | "https")
            && self
                .page_network_policy()
                .should_intercept_subresource(resource_type)
            && self
                .document_resource_loader()
                .ok()
                .flatten()
                .is_some_and(|loader| loader.interception_context().0.is_some())
    }

    pub(crate) fn fetch_resource_text_callback_with_load<F>(
        &self,
        request: Request,
        resource_type: SubresourceResourceType,
        request_initiator_type: SubresourceRequestInitiatorType,
        resource_load: ResourceLoadLease,
        callback: F,
    ) -> Result<()>
    where
        F: FnOnce(Result<Response>, bool) + Send + 'static,
    {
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
            callback(outcome.response, outcome.network_observed);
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
        let authority = match self.document_resource_loader() {
            Ok(authority) => authority,
            Err(error) => {
                return ResourceLoadOutcome {
                    response: Err(error),
                    source: ResourceResponseSource::Network,
                    network_observed: false,
                };
            }
        };
        if self
            .page_network_policy()
            .should_intercept_subresource(resource_type)
            && matches!(request.url.scheme(), "http" | "https")
            && let Some(authority) = authority
        {
            let (interception, frame_id) = authority.interception_context();
            let Some(interception) = interception else {
                return ResourceLoadOutcome {
                    response: Err(anyhow!(
                        "resource interception has no Document output owner"
                    )),
                    source: ResourceResponseSource::Network,
                    network_observed: false,
                };
            };
            let cancel = FetchCancelHandle::new();
            let load = resource_load.or_else(|| {
                authority.register_load(
                    resource_type.into(),
                    ResourceLoadDisposition::Ordinary,
                    Some(cancel.clone()),
                )
            });
            let Some(load) = load else {
                return ResourceLoadOutcome {
                    response: Err(anyhow!("net::ERR_ABORTED")),
                    source: ResourceResponseSource::Network,
                    network_observed: false,
                };
            };
            load.attach_cancel_handle(cancel.clone());
            let mut request = self.bind_browser_site_context(request);
            self.prepare_service_worker_request(&mut request);
            let (request_headers, request_cookie_report) =
                self.prepare_subresource_request_observation(request.clone());
            let info = PendingSubresourceFetchInfo {
                internal_id: super::interception_control::next_subresource_request_id(),
                network_request_handle: Some(
                    super::interception_control::next_subresource_network_handle(),
                ),
                frame_id,
                document_url: authority.fetch_context().document_url().clone(),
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
            // A request owns its lease, not the Document's lifetime root.
            drop(authority);
            let mut controlled =
                crate::network_host::controlled_resource::ControlledResourceLoad::new(
                    interception,
                    request,
                    info,
                    load,
                    cancel,
                    request_initiator_type,
                )
                .with_request_observation();
            if let Some(context) = service_worker
                && let Some(runtime) = context
                    .browser_context_runtime
                    .service_worker_runtime_if_initialized()
            {
                controlled = controlled
                    .with_fetch_policy(Default::default())
                    .with_service_worker_from_request(Some(runtime), Some(context.client_id));
            }
            let result = controlled.run().await;
            return ResourceLoadOutcome {
                response: result.result.map_err(anyhow::Error::msg),
                source: result.response_source,
                network_observed: true,
            };
        }
        // The request retains its lease and a weak authority binding; it must
        // not extend the owning Document's lifetime while awaiting transport.
        drop(authority);
        if let Some(context) = service_worker {
            let fetch = context.browser_context_runtime.fetch_service_worker_subresource_for_client_with_metadata(
                context.client_id, context.document_url, &request, self, context.task_runner,
                crate::service_worker_runtime::ServiceWorkerRequestDestination::for_subresource_resource_type(resource_type)
                    .unwrap_or(crate::service_worker_runtime::ServiceWorkerRequestDestination::Empty),
                resource_type,
            );
            let response = if let Some(load) = resource_load.as_ref() {
                let cancel = FetchCancelHandle::new();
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
                    return ResourceLoadOutcome {
                        response: Ok((*response.response).into()),
                        source: ResourceResponseSource::ServiceWorker(response.response_filter),
                        network_observed: false,
                    };
                }
                Ok(None) => {}
                Err(error) => {
                    return ResourceLoadOutcome {
                        response: Err(error),
                        source: ResourceResponseSource::Network,
                        network_observed: false,
                    };
                }
            }
        }
        let response = match resource_load {
            Some(load) if resource_type == SubresourceResourceType::Script => {
                self.fetch_cacheable_script_text_stream_with_load(request, load)
                    .await
            }
            Some(load) => {
                let cancel = FetchCancelHandle::new();
                load.attach_cancel_handle(cancel.clone());
                let response = self.fetch_text_stream_with_cancel(request, cancel).await;
                load.finish();
                response
            }
            None if resource_type == SubresourceResourceType::Script => {
                self.fetch_cacheable_script_text_stream(request).await
            }
            None => self.fetch_text_stream(request).await,
        };
        ResourceLoadOutcome {
            response,
            source: ResourceResponseSource::Network,
            network_observed: false,
        }
    }
}
