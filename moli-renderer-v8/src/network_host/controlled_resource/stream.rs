use moli_fetch::{FetchCancelHandle, ResponseHead};

use crate::{
    page_task_queue::RendererResourceCompletionSender,
    types::{
        AsyncSubresourceFetchEvent, AsyncSubresourceStreamingStarted, NetworkBodySourceId,
        PendingSubresourceFetchInfo,
    },
};

pub(crate) enum ControlledResourceCompletion {
    Buffered(Box<super::ResourceLoadResult>),
    Streamed {
        internal_id: u64,
        body_source_id: NetworkBodySourceId,
        result: Result<(), String>,
    },
}

/// The transport sends native networking tasks; only their ordinary owner
/// delivery can enter XHR callbacks. Body capture uses the existing disk pool.
pub(crate) struct DocumentResourceStream {
    completion: RendererResourceCompletionSender,
    pub(super) body_source_id: Option<NetworkBodySourceId>,
}

impl DocumentResourceStream {
    pub(crate) fn new(completion: RendererResourceCompletionSender) -> Self {
        Self {
            completion,
            body_source_id: None,
        }
    }
    pub(crate) fn start(
        &mut self,
        info: &PendingSubresourceFetchInfo,
        head: ResponseHead,
        network_request_headers: Option<Vec<(String, String)>>,
        body: crate::network::ResourceInterceptionBody,
        response_filter: Option<crate::types::AsyncSubresourceFetchResponseFilter>,
        skip_fetch_security_validation: bool,
    ) -> Result<(), String> {
        let body_source_id = crate::network_host::new_network_body_source_id();
        let started = AsyncSubresourceStreamingStarted {
            capture: None,
            skip_fetch_security_validation,
            response_filter,
            internal_id: info.internal_id,
            request_url: info.url.clone(),
            request_method: info.method.clone(),
            request_headers: info.request_headers.clone(),
            request_body: info.request_body.clone(),
            body_source_id,
            head,
            network_request_headers,
        };
        self.completion
            .send_async_subresource_event(
                AsyncSubresourceFetchEvent::InterceptedXhrStreamingStarted {
                    info: Box::new(info.clone()),
                    started: Box::new(started),
                    body,
                },
            )
            .map_err(|_| "XHR stream delivery owner is closed".to_owned())?;
        self.body_source_id = Some(body_source_id);
        Ok(())
    }
    pub(super) async fn deliver_body(
        &self,
        body: &crate::network::ResourceInterceptionBody,
        cancel: &FetchCancelHandle,
    ) -> Result<(), String> {
        super::super::async_fetch::deliver_document_body(
            &self.completion,
            self.body_source_id
                .expect("stream must start before chunks"),
            body,
            Some(cancel),
        )
        .await
    }
}

pub(crate) enum ControlledResourceStream {
    Document(DocumentResourceStream),
    WorkerFetch(Box<super::fetch::ControlledFetchStream>),
}

impl ControlledResourceStream {
    /// Fetch delivery may need the full body for opaque-response checks.
    /// Other resource consumers do not inherit Fetch API filtering semantics.
    pub(super) fn requires_buffered_response(
        &self,
        request: &moli_fetch::Request,
        head: &ResponseHead,
        web_security_disabled: bool,
    ) -> bool {
        matches!(self, Self::WorkerFetch(_))
            && super::super::network_response_filter(
                request
                    .browser_origin()
                    .expect("native Fetch has a requesting origin"),
                head,
                request.request_mode,
                web_security_disabled,
            )
            .is_some()
    }

    pub(super) fn policy_violations(
        &self,
        violations: Vec<crate::content_security_policy::ContentSecurityPolicyUrlViolation>,
    ) {
        if let Self::WorkerFetch(stream) = self {
            stream.policy_violations(violations);
        }
    }

    pub(crate) fn new(completion: RendererResourceCompletionSender) -> Self {
        Self::Document(DocumentResourceStream::new(completion))
    }
    pub(super) fn body_source_id(&self) -> Option<NetworkBodySourceId> {
        match self {
            Self::Document(stream) => stream.body_source_id,
            Self::WorkerFetch(stream) => stream.body_source_id,
        }
    }
    pub(super) fn start(
        &mut self,
        info: &PendingSubresourceFetchInfo,
        head: ResponseHead,
        headers: Option<Vec<(String, String)>>,
        body: crate::network::ResourceInterceptionBody,
        filter: Option<crate::types::AsyncSubresourceFetchResponseFilter>,
        skip_security: bool,
    ) -> Result<(), String> {
        match self {
            Self::Document(stream) => {
                stream.start(info, head, headers, body, filter, skip_security)
            }
            Self::WorkerFetch(stream) => {
                stream.set_response_filter(filter);
                stream.start(info, head, headers, body)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        page_task_queue::RendererPageNetworkingSource, runtime::RendererDocumentToken,
        types::SubresourceResponseBody,
    };

    #[tokio::test]
    async fn intercepted_xhr_bounds_unconsumed_body_and_cancels_when_full() {
        let mut queue = RendererPageNetworkingSource::new_for_test();
        let root = RendererDocumentToken::new_for_testing(crate::PageId::new_for_testing(1), 1);
        let stream = DocumentResourceStream {
            completion: RendererResourceCompletionSender::for_page_resource_test(
                queue.sender(),
                root,
            ),
            body_source_id: Some(crate::network_host::new_network_body_source_id()),
        };
        let body = crate::network::ResourceInterceptionBody::from_complete(
            SubresourceResponseBody::from_bytes(vec![b'x'; 1024 * 1024]),
        );
        let cancel = FetchCancelHandle::new();
        let delivery = stream.deliver_body(&body, &cancel);
        tokio::pin!(delivery);
        tokio::select! {
            biased;
            result = &mut delivery => panic!("stream completed while Page was paused: {result:?}"),
            () = std::future::ready(()) => {}
        }

        assert!(queue.has_ready_completion());
        cancel.cancel();
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(2), delivery)
                .await
                .expect("cancellation must wake delivery without a consumer"),
            Err(crate::network_host::ABORTED_ERROR_TEXT.to_owned())
        );
        assert_eq!(std::iter::from_fn(|| queue.pop_front()).count(), 8);
    }
}
