use super::*;

#[cfg(any(test, feature = "devtools"))]
mod interception;

fn with_subresource_request_metadata(
    request: moli_fetch::Request,
    resource_type: SubresourceResourceType,
) -> moli_fetch::Request {
    use moli_fetch::BrowserRequestMetadata;

    match resource_type {
        SubresourceResourceType::Image => {
            request.with_browser_request_metadata(BrowserRequestMetadata::Image)
        }
        SubresourceResourceType::Font => {
            request.with_browser_request_metadata(BrowserRequestMetadata::Font)
        }
        SubresourceResourceType::Audio => {
            request.with_browser_request_metadata(BrowserRequestMetadata::Audio)
        }
        SubresourceResourceType::Video => {
            request.with_browser_request_metadata(BrowserRequestMetadata::Video)
        }
        SubresourceResourceType::TextTrack => {
            request.with_browser_request_metadata(BrowserRequestMetadata::TextTrack)
        }
        _ => request,
    }
}

pub(super) fn request_for_pending_subresource(
    pending: &PendingSubresourceFetchState,
    request_url: &Url,
    request_method: &str,
    request_headers: moli_fetch::RequestHeaders,
    request_body_bytes: Option<bytes::Bytes>,
) -> moli_fetch::Request {
    if let Some(request) = pending.captured_request() {
        let mut request = request.clone();
        request.url = request_url.clone();
        request.method = request_method.to_owned();
        request.cookie_context.set_request_method(request_method);
        request.cookie_context = request
            .cookie_context
            .recompute_site_context_for_request(request_url);
        request.set_body(
            request_body_bytes,
            pending
                .info
                .request_body
                .as_deref()
                .map(std::sync::Arc::from),
        );
        request.request_headers = request_headers;
        return request.with_redirect_headers(pending.redirect_headers.clone());
    }

    let request = moli_fetch::Request::new_browser(
        request_method,
        request_url.clone(),
        request_body_bytes,
        request_headers,
        pending.request_origin.clone(),
    )
    .with_body_text(
        pending
            .info
            .request_body
            .as_deref()
            .map(std::sync::Arc::from),
    )
    .with_redirect_headers(pending.redirect_headers.clone())
    .with_initiator_url(&pending.info.document_url)
    .with_request_mode(pending.request_mode)
    .with_use_cors_preflight(pending.continuation.use_cors_preflight())
    .with_credentials_mode(pending.credentials_mode)
    .with_network_partition_key(pending.network_partition_key.clone())
    .with_subframe_context(pending.info.frame_id.is_some());
    let request = match pending.info.resource_type {
        SubresourceResourceType::Script
        | SubresourceResourceType::Stylesheet
        | SubresourceResourceType::Image
        | SubresourceResourceType::Font
        | SubresourceResourceType::Audio
        | SubresourceResourceType::Video
        | SubresourceResourceType::Media
        | SubresourceResourceType::TextTrack
        | SubresourceResourceType::Ping
        | SubresourceResourceType::CspReport
        | SubresourceResourceType::Dictionary => {
            match crate::network::request_resource_type_for_subresource(pending.info.resource_type)
            {
                Some(resource_type) => request.with_resource_type(resource_type),
                None => request,
            }
        }
        SubresourceResourceType::Fetch => request
            .with_browser_request_metadata(moli_fetch::BrowserRequestMetadata::Fetch)
            .with_redirect_mode(
                pending
                    .continuation
                    .window_fetch()
                    .map_or(moli_fetch::RequestRedirectMode::Follow, |fetch| {
                        fetch.redirect_mode()
                    }),
            )
            .with_cache_mode(
                pending
                    .continuation
                    .window_fetch()
                    .map_or(moli_fetch::RequestCacheMode::Default, |fetch| {
                        fetch.cache_mode()
                    }),
            ),
        SubresourceResourceType::Manifest => request
            .with_resource_type(moli_fetch::RequestResourceType::Manifest)
            .with_browser_request_metadata(moli_fetch::BrowserRequestMetadata::Manifest),
        SubresourceResourceType::EventSource => request
            .with_browser_request_metadata(moli_fetch::BrowserRequestMetadata::EventSource)
            .with_cache_mode(moli_fetch::RequestCacheMode::NoStore)
            .without_request_timeout(),
        SubresourceResourceType::Xhr => {
            request.with_browser_request_metadata(moli_fetch::BrowserRequestMetadata::Xhr)
        }
        SubresourceResourceType::WebSocket | SubresourceResourceType::Document => request,
    };
    with_subresource_request_metadata(request, pending.info.resource_type)
}

#[cfg(any(test, feature = "devtools"))]
pub(super) fn apply_pending_response_effects(
    pending: &PendingSubresourceFetchState,
    response_url: &Url,
    status: u16,
    headers: &[(String, Vec<u8>)],
    redirect_chain: &[crate::protocol_types::NavigationRedirect],
    kind: moli_fetch::InterceptedResponseKind<'_>,
) -> Result<Vec<moli_cookie_jar::StoredCookieSetReport>, String> {
    pending
        .load
        .request_client()
        .apply_intercepted_response_effects(
            || {
                request_for_pending_subresource(
                    pending,
                    &pending.info.url,
                    &pending.info.method,
                    pending.info.request_headers.clone(),
                    pending.info.request_body_bytes.clone(),
                )
                .with_response_redirect_chain(redirect_chain.iter().cloned())
            },
            response_url,
            status,
            headers,
            kind,
        )
        .map_err(|error| error.to_string())
}

impl PendingSubresourceFetchState {
    fn captured_request(&self) -> Option<&moli_fetch::Request> {
        self.dispatch
            .as_ref()
            .map(|dispatch| &dispatch.request)
            .or_else(|| match &self.continuation {
                PendingSubresourceContinuation::ChildDocument(fetch) => fetch.request(),
                PendingSubresourceContinuation::Fetch(fetch) => {
                    fetch.intercepted_request.as_deref()
                }
                _ => None,
            })
    }

    /// Keep protocol display fields and the continuation's request together.
    /// Cookie observations belong to each dispatch/redirect decision.
    pub(super) fn update_request_snapshot(&mut self, request: moli_fetch::Request) {
        self.info.url = request.url.clone();
        self.info.method = request.method.clone();
        self.info.request_headers = request.request_headers.clone();
        self.info.request_body_bytes = request.body.clone();
        self.info.request_body = request.body_text().map(|text| text.into_owned());
        self.info.load_metadata = Some(request.load_metadata());
        self.redirect_headers = request.redirect_headers().cloned();
        match &mut self.continuation {
            PendingSubresourceContinuation::Fetch(fetch) => {
                fetch.intercepted_request = Some(Box::new(request));
            }
            PendingSubresourceContinuation::ChildDocument(fetch) => {
                fetch.update_intercepted_request(request, &self.info);
            }
            _ => {}
        }
    }
}

impl ScriptVm {
    #[cfg(test)]
    pub(in crate::script_vm) fn eval_in_isolated_context(
        &mut self,
        execution_context_id: i64,
        source: &str,
    ) -> Result<String> {
        let (context_ptr, sync_child_records): (*const v8::Global<v8::Context>, bool) = {
            let world = self
                .page_isolated_world_contexts
                .context(execution_context_id)
                .ok_or_else(|| {
                    anyhow!("unknown isolated execution context `{execution_context_id}`")
                })?;
            (&world.context as *const _, world.child_handle.is_some())
        };
        self.eval_string_in_context_ptr_runtime_turn(context_ptr, source, sync_child_records)
    }
    pub(in crate::script_vm) fn exec_in_isolated_context(
        &mut self,
        execution_context_id: i64,
        source: &str,
    ) -> Result<()> {
        let (context_ptr, sync_child_records): (*const v8::Global<v8::Context>, bool) = {
            let world = self
                .page_isolated_world_contexts
                .context(execution_context_id)
                .ok_or_else(|| {
                    anyhow!("unknown isolated execution context `{execution_context_id}`")
                })?;
            (&world.context as *const _, world.child_handle.is_some())
        };
        self.exec_in_context_ptr_runtime_turn(
            context_ptr,
            source,
            None,
            0,
            true,
            sync_child_records,
        )
    }
}

#[cfg(all(test, feature = "devtools"))]
mod tests {
    use super::*;
    use crate::script_vm::tests::new_storage_test_vm;

    #[test]
    fn intercepted_window_fetch_reconstruction_keeps_redirect_mode() {
        let mut vm = new_storage_test_vm("https://pending-redirect.test/");
        vm.set_fetch_subresource_interception(
            crate::types::SubresourceInterceptionClasses::for_resource_type(
                SubresourceResourceType::Fetch,
            ),
        );
        for (redirect, expected) in [
            ("follow", moli_fetch::RequestRedirectMode::Follow),
            ("manual", moli_fetch::RequestRedirectMode::Manual),
            ("error", moli_fetch::RequestRedirectMode::Error),
        ] {
            vm.eval(&format!(
                "void fetch('/redirect', {{redirect: '{redirect}'}}).catch(() => undefined)"
            ))
            .unwrap();
            let requests = vm.take_pending_subresource_fetch_infos();
            assert_eq!(requests.len(), 1);
            let info = &requests[0];
            vm.with_default_context_scope_for_test(|_, host_ptr| {
                let host = unsafe { &mut *host_ptr };
                let mut pending = host
                    .take_pending_subresource_fetch(info.internal_id)
                    .unwrap();
                // Reconstruct from the installed Fetch continuation when the
                // original network request is unavailable.
                let PendingSubresourceContinuation::Fetch(fetch) = &mut pending.continuation else {
                    panic!("the paused request should hold a Window Fetch continuation");
                };
                assert!(fetch.intercepted_request.take().is_some());
                let request = request_for_pending_subresource(
                    &pending,
                    &info.url,
                    &info.method,
                    info.request_headers.clone(),
                    None,
                );
                assert_eq!(request.redirect_mode(), expected);
                Ok(())
            })
            .unwrap();
        }
    }
}
