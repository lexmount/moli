use std::sync::Arc;

use super::*;
use crate::{document_runtime::DomHandle, runtime::RendererNavigationInitiator};

type FetchImage = dyn Fn(
        FetchCancelHandle,
    )
        -> futures_util::future::BoxFuture<'static, anyhow::Result<moli_fetch::StreamingRawResponse>>
    + Send
    + Sync;

/// Keeps the image's document cache and request context available to a desktop
/// download even if the user switches tabs or navigates away.
#[derive(Clone)]
pub struct RendererImageDownload(Arc<FetchImage>);

impl RendererImageDownload {
    pub(crate) fn capture(
        host: &PageScriptHost,
        handle: DomHandle,
        url: &url::Url,
        initiator: &RendererNavigationInitiator,
    ) -> Option<Self> {
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let owner = host.owner_dispatch_scope_for_node(handle)?;
        let loader = host.document_resource_loader_for_dispatch_scope(owner)?;
        if !loader
            .request_client()
            .optional_resource_fetch_enabled(SubresourceResourceType::Image)
        {
            return None;
        }
        let (mode, credentials) =
            image_cross_origin_request_modes(host.dom_host().element(handle)?);
        let request = Request::new_browser(
            "GET",
            url.clone(),
            None,
            merge_subresource_request_headers(host.extra_http_headers(), &[]),
            initiator.origin(),
        )
        .with_initiator_url(initiator.url())
        .with_subresource_request_metadata(initiator.request_metadata())
        .with_network_partition_key(active_subresource_network_partition_key(host, owner))
        .with_subframe_context(owner.child_window().is_some());
        let client = loader.frozen_request_client();
        let request = image_request(request, mode, credentials);
        Some(Self(Arc::new(move |cancel| {
            let client = client.clone();
            let request = request.clone();
            Box::pin(async move { client.fetch_raw_stream_with_cancel(request, cancel).await })
        })))
    }

    pub async fn fetch(
        &self,
        cancel: FetchCancelHandle,
    ) -> anyhow::Result<moli_fetch::StreamingRawResponse> {
        (self.0)(cancel).await
    }
}

impl std::fmt::Debug for RendererImageDownload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RendererImageDownload")
    }
}

impl PartialEq for RendererImageDownload {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for RendererImageDownload {}
