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
        let terminal = match result {
            Ok(response) => {
                self.output
                    .publish(ScriptNetworkOutputItem::SubresourceResponseStarted(
                        Box::new(
                            SubresourceResponseStarted::new(
                                handle,
                                response
                                    .redirect_chain
                                    .iter()
                                    .cloned()
                                    .map(Into::into)
                                    .collect(),
                                response.final_url.clone(),
                                response.status,
                                response.headers.clone(),
                                response.cookie_set_reports.clone(),
                            )
                            .with_status_text(response.status_text.clone())
                            .with_from_cache(response.from_cache)
                            .with_network_request_extra_info(
                                response.network_request_extra_info().cloned(),
                            )
                            .with_negotiated_http_version(response.negotiated_http_version),
                        ),
                    ));
                if self.resource_type == SubresourceResourceType::Script && response.status >= 400 {
                    SubresourceBodyFinished::failed(
                        handle,
                        moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned(),
                    )
                } else {
                    SubresourceBodyFinished::ready(
                        handle,
                        body.unwrap_or_else(|| {
                            SubresourceResponseBody::from_fetch_response(response)
                        }),
                    )
                }
            }
            Err(error) => SubresourceBodyFinished::failed(
                handle,
                if crate::network_host::is_cors_policy_failure_message(&error) {
                    crate::network_host::FAILED_ERROR_TEXT.to_owned()
                } else {
                    error
                },
            ),
        };
        self.output
            .publish(ScriptNetworkOutputItem::SubresourceBodyFinished(Box::new(
                terminal,
            )));
    }
}
