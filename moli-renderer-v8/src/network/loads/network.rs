use moli_fetch::Response;

use crate::{
    network::ResourceNetworkOutput,
    types::{
        ScriptNetworkOutputItem, SubresourceBodyFinished, SubresourceNetworkRequestHandle,
        SubresourceRequestSnapshot, SubresourceResourceType, SubresourceResponseBody,
        SubresourceResponseStarted,
    },
};

/// A Document resource's Network producer. The lease keeps this value until
/// completion or cancellation takes it, so both paths share one terminal.
pub(super) struct ResourceLoadNetwork {
    output: ResourceNetworkOutput,
    handle: SubresourceNetworkRequestHandle,
    resource_type: SubresourceResourceType,
    frame_id: Option<String>,
    document_url: url::Url,
    #[cfg(test)]
    before_finish: Option<Box<dyn FnOnce() + Send>>,
}

impl ResourceLoadNetwork {
    pub(super) fn start(
        output: ResourceNetworkOutput,
        request: SubresourceRequestSnapshot,
    ) -> Self {
        let handle = request.handle();
        let resource_type = request.resource_type();
        let frame_id = request.frame_id().map(str::to_owned);
        let document_url = request.document_url().clone();
        output.publish(ScriptNetworkOutputItem::SubresourceRequestStarted(
            Box::new(request),
        ));
        Self {
            output,
            handle,
            resource_type,
            frame_id,
            document_url,
            #[cfg(test)]
            before_finish: None,
        }
    }

    pub(super) fn handle(&self) -> SubresourceNetworkRequestHandle {
        self.handle
    }

    #[cfg(test)]
    pub(super) fn before_finish_for_test(&mut self, hook: impl FnOnce() + Send + 'static) {
        self.before_finish = Some(Box::new(hook));
    }

    pub(super) fn interception_context(
        &self,
    ) -> Option<(
        crate::network::interception_output::ResourceInterceptionContext,
        Option<String>,
        url::Url,
    )> {
        Some((
            self.output.protocol()?,
            self.frame_id.clone(),
            self.document_url.clone(),
        ))
    }

    pub(super) fn publish(&self, item: ScriptNetworkOutputItem) -> bool {
        self.output.publish(item)
    }

    pub(super) fn finish(
        self,
        result: Result<&Response, String>,
        body: Option<SubresourceResponseBody>,
    ) {
        let handle = self.handle();
        #[cfg(test)]
        if let Some(hook) = self.before_finish {
            hook();
        }
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                let error = if crate::network_host::is_cors_policy_failure_message(&error) {
                    crate::network_host::FAILED_ERROR_TEXT.to_owned()
                } else {
                    error
                };
                self.output
                    .publish(ScriptNetworkOutputItem::SubresourceBodyFinished(Box::new(
                        SubresourceBodyFinished::failed(handle, error),
                    )));
                return;
            }
        };
        let start = SubresourceResponseStarted::new(
            handle,
            response.redirect_chain.clone(),
            response.final_url.clone(),
            response.status,
            response.headers.clone(),
            response.cookie_set_reports.clone(),
        )
        .with_status_text(response.status_text.clone())
        .with_from_cache(response.from_cache)
        .with_network_request_extra_info(response.network_request_extra_info().cloned())
        .with_network_metadata(response.network_metadata.clone());
        let end = if self.resource_type == SubresourceResourceType::Script && response.status >= 400
        {
            SubresourceBodyFinished::failed(
                handle,
                moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned(),
            )
        } else {
            SubresourceBodyFinished::ready(
                handle,
                body.unwrap_or_else(|| SubresourceResponseBody::from_fetch_response(response)),
            )
        };
        // A materialized response is one observation. Streaming responses
        // still publish headers and progress as they arrive.
        self.output.publish_batch([
            ScriptNetworkOutputItem::SubresourceResponseStarted(Box::new(start)),
            ScriptNetworkOutputItem::SubresourceBodyFinished(Box::new(end)),
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        network::{
            NetworkEventSubscription,
            interception_output::{InterceptionOutput, ResourceInterceptionContext},
        },
        page_resource_completion::RendererPageResourceTerminal,
        page_task_queue::{RendererPageNetworkingSource, RendererResourceCompletionSender},
        runtime::{
            RendererDocumentLifecycleIdentity, RendererDocumentToken, RendererFrameToken,
            RendererLifecycleEpoch, RendererOutputStreamIdentity, RendererTurnOutputJournal,
        },
    };

    #[test]
    fn materialized_response_publishes_headers_and_page_source_in_one_turn() {
        for (adopt, synchronous) in [(false, false), (true, false), (false, true), (true, true)] {
            let page_id = crate::PageId::new_for_testing(1);
            let source_document = RendererDocumentLifecycleIdentity {
                frame: RendererFrameToken { page_id },
                document: RendererDocumentToken::new_for_testing(page_id, 1),
                epoch: RendererLifecycleEpoch(1),
            };
            let journal = RendererTurnOutputJournal::new(
                RendererOutputStreamIdentity::new_page_for_protocol_test(page_id),
            );
            let mut queue = RendererPageNetworkingSource::new_for_test();
            let observers = NetworkEventSubscription::default();
            observers.set_page_resource_budget(1024);
            let port = InterceptionOutput::new(
                journal.clone(),
                RendererResourceCompletionSender::for_page_resource_test(
                    queue.sender(),
                    source_document.document,
                ),
                observers.clone(),
            );
            let mut document = ResourceNetworkOutput::default();
            document.set_protocol(Some(ResourceInterceptionContext::Document {
                source_document,
                output: port.clone(),
            }));
            let _wait = synchronous.then(|| port.enter_synchronous_wait());
            let output = if adopt {
                ResourceNetworkOutput::default()
            } else {
                document.clone()
            };
            let url = url::Url::parse("https://example.test/a.js").unwrap();
            let response = Response::from(moli_page_types::NavigationResponse::from_text_body(
                url.clone(),
                200,
                vec![],
                "source".into(),
            ));
            ResourceLoadNetwork {
                output: output.clone(),
                handle: SubresourceNetworkRequestHandle::new(1),
                resource_type: SubresourceResourceType::Script,
                frame_id: None,
                document_url: url,
                before_finish: None,
            }
            .finish(Ok(&response), None);
            if adopt {
                assert!(queue.pop_front().is_none());
                output.adopt_into(document.clone());
            }

            let mut items: Vec<_> = document.take().into_items().collect();
            let [ScriptNetworkOutputItem::SubresourceResponseStarted(_), end] =
                items.as_mut_slice()
            else {
                panic!("expected response and body in order")
            };
            let body = end.observation_response_body_mut().unwrap();
            assert!(!body.is_captured());
            if !synchronous {
                assert!(body.materialize_page_resource().is_err());
                assert_eq!(journal.pending_len(), 0);
                let (_, completion) = queue.pop_front().expect("renderer output task");
                let RendererPageResourceTerminal::ResourceOutput(wake) = completion.into_terminal()
                else {
                    panic!("expected a resource output task")
                };
                wake.deliver();
                assert_eq!(journal.pending_len(), 2);
                journal.publish_pending();
            }
            assert!(queue.pop_front().is_none());
            assert_eq!(journal.last_published_cursor().unwrap().sequence(), 1);
            assert_eq!(body.materialize_page_resource().unwrap(), b"source");
            observers.set_page_resource_budget(0);
            assert!(body.materialize_page_resource().is_err());
        }
    }
}
