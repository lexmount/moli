use super::{
    ImageDecodeRequestId, ImageDecodeRetirementOutcome, ImageDecodeSource, OwnerDispatchScope,
    PageScriptHost, PendingImageDecodeRequest, PendingImageDecodeRequestState,
    RuntimeObservableContextToken, image_resources::ImageDecodeTarget,
};
use crate::{
    document_runtime::DomHandle,
    frame_owner_model::FrameDocumentTaskOwner,
    native_bridge::element::{image_intrinsic_dimensions, image_selected_request_key},
    util::context_host_ptr_from_global_bridge,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ImageDecodeCompletion {
    Resolve,
    Reject,
}

fn process_image_decode_microtask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(id) = v8::Local::<v8::BigInt>::try_from(args.data()) else {
        return;
    };
    let (id, lossless) = id.u64_value();
    if lossless && let Some(host) = context_host_ptr_from_global_bridge(scope) {
        unsafe { &mut *host }.process_image_decode_request(scope, ImageDecodeRequestId::new(id));
    }
}

pub(in crate::native_bridge) fn reject_image_decode(
    scope: &mut v8::PinScope<'_, '_>,
    resolver: v8::Local<'_, v8::PromiseResolver>,
) -> bool {
    let exception = crate::context_bootstrap::new_dom_exception_value(
        scope,
        "The source image cannot be decoded.",
        "EncodingError",
    );
    moli_v8_util::js::pending::reject(scope, resolver, exception) == Ok(true)
}

impl PendingImageDecodeRequest {
    fn current_source(&self, host: &PageScriptHost) -> Option<&ImageDecodeSource> {
        let source = self.source.as_ref()?;
        (host
            .frame_owner_store
            .document_task_owner_is_current(source.element_owner)
            && host.dom_host().owner_document_handle(source.element)
                == Some(source.owner_document_handle)
            && host.document_is_fully_active(source.owner_document_handle)
            && host.image_decode_request_key(source.element).as_ref() == Some(&source.request_key))
        .then_some(source)
    }
}

impl PageScriptHost {
    pub(in crate::native_bridge) fn queue_image_decode_request(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        element: Option<DomHandle>,
        resolver: v8::Local<'_, v8::PromiseResolver>,
    ) -> Option<()> {
        let dispatch_scope = active_window_dispatch_scope(scope);
        let relevant_context =
            self.current_window_execution_context_binding(scope, dispatch_scope)?;
        let id = ImageDecodeRequestId::new(self.next_image_decode_id);
        let data = v8::BigInt::new_from_u64(scope, id.get());
        let callback = v8::Function::builder(process_image_decode_microtask)
            .data(data.into())
            .build(scope)?;
        let source = element.and_then(|element| self.image_decode_source(element));
        self.next_image_decode_id = id
            .get()
            .checked_add(1)
            .expect("image decode request id overflow");
        tracing::debug!(
            request = id.get(),
            image = ?element.map(|element| element.index()),
            element_owner = ?source.as_ref().map(|source| source.element_owner),
            relevant_context_owner = ?relevant_context.owner(),
            relevant_context_token = ?relevant_context.realm_token(),
            "queued image decode request"
        );
        let previous = self.pending_image_decode_requests.insert(
            id,
            PendingImageDecodeRequest {
                id,
                relevant_context,
                resolver: v8::Global::new(scope, resolver),
                source,
                state: PendingImageDecodeRequestState::PendingMicrotask,
            },
        );
        debug_assert!(previous.is_none());
        scope.enqueue_microtask(callback);
        Some(())
    }

    fn image_decode_request_key(
        &self,
        element: DomHandle,
    ) -> Option<crate::types::ImageRequestKey> {
        // A src mutation queues selection before it retires the old response.
        // Capture the new candidate in that interval. Once admitted, the
        // request stays stable across density-only changes and offscreen resizes.
        if self
            .pending_image_load_events
            .get(&element)
            .is_some_and(|pending| {
                pending.awaits_source_selection()
                    && !pending.is_environment_update()
                    && self.pending_image_load_event_is_current(element, pending)
            })
        {
            return image_selected_request_key(self, element);
        }
        self.image_selection(element)
            .map(|(request, _)| request.clone())
            .or_else(|| image_selected_request_key(self, element))
    }

    fn image_decode_source(&self, element: DomHandle) -> Option<ImageDecodeSource> {
        let owner_document_handle = self.dom_host().owner_document_handle(element)?;
        Some(ImageDecodeSource {
            element,
            owner_document_handle,
            element_owner: self.current_image_decode_element_owner(owner_document_handle)?,
            request_key: self.image_decode_request_key(element)?,
        })
    }

    fn process_image_decode_request(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        id: ImageDecodeRequestId,
    ) {
        let Some(mut request) = self.pending_image_decode_requests.remove(&id) else {
            return;
        };
        let Some(source) = request.current_source(self) else {
            self.finish_image_decode_request(scope, request, ImageDecodeCompletion::Reject);
            return;
        };
        let element = source.element;
        let previous_state = request.state;
        let pending_load = self
            .pending_image_load_events
            .get(&element)
            .filter(|pending| self.pending_image_load_event_is_current(element, pending));
        if !pending_load.is_some_and(|pending| pending.is_deferred())
            && image_source_can_decode(self, element, source.request_key.url())
        {
            let result = match self.image_decode_target(element) {
                None => ImageDecodeCompletion::Reject,
                Some(ImageDecodeTarget::Vector) => ImageDecodeCompletion::Resolve,
                Some(ImageDecodeTarget::Raster(sequence, raster)) => match raster.cached_result() {
                    Some(true) => ImageDecodeCompletion::Resolve,
                    None if self.submit_decode_promise(source.element_owner, id, raster) => {
                        request.state = PendingImageDecodeRequestState::Decoding(sequence);
                        self.pending_image_decode_requests.insert(id, request);
                        return;
                    }
                    _ => ImageDecodeCompletion::Reject,
                },
            };
            self.finish_image_decode_request(scope, request, result);
            return;
        }
        let waits_for_current_load = match pending_load {
            Some(pending) if !pending.is_failed() => {
                match pending.request_key() {
                    Some(key) => key == &source.request_key,
                    // Source selection can still reuse an in-flight image.
                    None => self
                        .pending_image_load_events
                        .iter()
                        .any(|(element, candidate)| {
                            self.pending_image_load_event_is_current(*element, candidate)
                                && candidate.request_key() == Some(&source.request_key)
                                && !candidate.is_failed()
                        }),
                }
            }
            _ => false,
        };
        if waits_for_current_load {
            request.state = PendingImageDecodeRequestState::PendingLoad;
            self.pending_image_decode_requests.insert(id, request);
            tracing::debug!(
                request = id.get(),
                ?previous_state,
                "image decode request is waiting for the current image load"
            );
            return;
        }
        self.finish_image_decode_request(scope, request, ImageDecodeCompletion::Reject);
    }

    fn finish_image_decode_request(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        mut request: PendingImageDecodeRequest,
        completion: ImageDecodeCompletion,
    ) {
        // HTML's decode() algorithm rejects a broken or inactive image in
        // the initial microtask. Once waiting in parallel, even a cached
        // image or a vector with no pixels to decode settles in a DOM task.
        let initial_rejection = request.state == PendingImageDecodeRequestState::PendingMicrotask
            && completion == ImageDecodeCompletion::Reject;
        if !initial_rejection
            && let Some(sender) = self.page_dom_manipulation_sender()
            && sender
                .send_image_decode_ready(request.id, completion == ImageDecodeCompletion::Resolve)
                .is_ok()
        {
            request.state = PendingImageDecodeRequestState::SettlementQueued;
            self.pending_image_decode_requests
                .insert(request.id, request);
            return;
        }
        self.settle_image_decode_request(scope, request, completion);
    }

    pub(crate) fn complete_image_decode(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        id: ImageDecodeRequestId,
        ready: bool,
    ) -> bool {
        let Some(request) = self.pending_image_decode_requests.remove(&id) else {
            return false;
        };
        let current = ready
            && request
                .current_source(self)
                .is_some_and(|source| match request.state {
                    PendingImageDecodeRequestState::SettlementQueued => true,
                    PendingImageDecodeRequestState::Decoding(sequence) => self
                        .image_decode_target(source.element)
                        .is_some_and(|target| matches!(target, ImageDecodeTarget::Raster(current, _) if current == sequence)),
                    PendingImageDecodeRequestState::PendingMicrotask
                    | PendingImageDecodeRequestState::PendingLoad => false,
                });
        let result = if current {
            ImageDecodeCompletion::Resolve
        } else {
            ImageDecodeCompletion::Reject
        };
        self.settle_image_decode_request(scope, request, result)
    }

    pub(crate) fn process_image_decode_requests_for_element(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        element: DomHandle,
    ) -> usize {
        let ids = self
            .pending_image_decode_requests
            .iter()
            .filter_map(|(id, request)| {
                (request.source.as_ref()?.element == element
                    && request.state == PendingImageDecodeRequestState::PendingLoad)
                    .then_some(*id)
            })
            .collect::<Vec<_>>();
        for id in &ids {
            self.process_image_decode_request(scope, *id);
        }
        ids.len()
    }

    pub(crate) fn process_pending_image_decode_requests(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> usize {
        let ids = self
            .pending_image_decode_requests
            .iter()
            .filter_map(|(id, request)| {
                (request.state == PendingImageDecodeRequestState::PendingLoad).then_some(*id)
            })
            .collect::<Vec<_>>();
        for id in &ids {
            self.process_image_decode_request(scope, *id);
        }
        ids.len()
    }

    pub(crate) fn retire_image_decode_requests_for_document_owner(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        owner: FrameDocumentTaskOwner,
    ) -> ImageDecodeRetirementOutcome {
        let mut ids = self
            .pending_image_decode_requests
            .iter()
            .filter_map(|(id, request)| {
                (request.source.as_ref()?.element_owner == owner).then_some(*id)
            })
            .collect::<Vec<_>>();
        ids.sort_unstable_by_key(|id| id.get());
        let mut outcome = ImageDecodeRetirementOutcome::default();
        for id in ids {
            let request = self
                .pending_image_decode_requests
                .remove(&id)
                .expect("collected image decode request must remain registered");
            if self
                .page_dom_manipulation_sender()
                .is_some_and(|sender| sender.send_image_decode_rejection(id).is_ok())
            {
                self.retired_image_decode_requests.insert(id, request);
                outcome.queued_count += 1;
            } else if self.settle_image_decode_request(
                scope,
                request,
                ImageDecodeCompletion::Reject,
            ) {
                outcome.rejected_count += 1;
            } else {
                outcome.dropped_context_count += 1;
            }
        }
        outcome
    }

    pub(crate) fn reject_retired_image_decode_request(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        id: ImageDecodeRequestId,
    ) -> bool {
        let Some(request) = self.retired_image_decode_requests.remove(&id) else {
            return false;
        };
        self.settle_image_decode_request(scope, request, ImageDecodeCompletion::Reject)
    }

    pub(crate) fn retire_image_decode_requests_for_context_token(
        &mut self,
        context_token: RuntimeObservableContextToken,
    ) -> usize {
        let ids = self
            .pending_image_decode_requests
            .iter()
            .filter_map(|(id, request)| {
                (request.relevant_context.realm_token() == context_token).then_some(*id)
            })
            .collect::<Vec<_>>();
        let retired_count = ids.len();
        for id in ids {
            self.pending_image_decode_requests.remove(&id);
        }
        retired_count
    }

    pub(crate) fn retire_image_decode_requests_for_execution_context_owner(
        &mut self,
        owner: super::WindowExecutionContextOwner,
    ) -> usize {
        let ids = self
            .pending_image_decode_requests
            .iter()
            .filter_map(|(id, request)| (request.relevant_context.owner() == owner).then_some(*id))
            .collect::<Vec<_>>();
        let retired_count = ids.len();
        for id in ids {
            self.pending_image_decode_requests.remove(&id);
        }
        retired_count
    }

    #[cfg(test)]
    pub(crate) fn has_image_decode_completion_pending(&self) -> bool {
        self.pending_image_decode_requests.values().any(|request| {
            matches!(
                request.state,
                PendingImageDecodeRequestState::Decoding(_)
                    | PendingImageDecodeRequestState::SettlementQueued
            )
        })
    }

    #[cfg(test)]
    pub(crate) fn pending_image_decode_request_owners_for_test(
        &self,
    ) -> Vec<(FrameDocumentTaskOwner, super::WindowExecutionContextOwner)> {
        self.pending_image_decode_requests
            .values()
            .filter_map(|request| {
                Some((
                    request.source.as_ref()?.element_owner,
                    request.relevant_context.owner(),
                ))
            })
            .collect()
    }

    fn current_image_decode_element_owner(
        &self,
        owner_document_handle: DomHandle,
    ) -> Option<FrameDocumentTaskOwner> {
        if owner_document_handle == self.document_handle() {
            return self.current_main_document_task_owner();
        }
        let child_handle =
            self.child_browsing_context_host_for_document_handle(owner_document_handle)?;
        let snapshot = self.frame_owner_current_child_snapshot(child_handle)?;
        if snapshot.document_handle != owner_document_handle {
            return None;
        }
        Some(FrameDocumentTaskOwner::new(
            snapshot.scheduler_lane_id,
            snapshot.local_window_id,
            snapshot.document_id,
        ))
    }

    fn settle_image_decode_request(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        request: PendingImageDecodeRequest,
        completion: ImageDecodeCompletion,
    ) -> bool {
        let image = request.source.as_ref().map(|source| source.element.index());
        let relevant_owner = request.relevant_context.owner();
        let dispatch_scope = request.relevant_context.dispatch_scope();
        let context_is_current =
            self.window_execution_context_owner_is_current(relevant_owner, dispatch_scope);
        if !context_is_current && completion == ImageDecodeCompletion::Resolve {
            tracing::debug!(
                request = request.id.get(),
                ?image,
                ?relevant_owner,
                ?dispatch_scope,
                "dropped image decode settlement for retired relevant context"
            );
            return false;
        }
        let realm_token = request.relevant_context.realm_token();
        let context = request.relevant_context.context(scope);
        let scope = &mut v8::ContextScope::new(scope, context);
        if super::current_runtime_observable_context_token(scope) != Some(realm_token) {
            tracing::debug!(
                request = request.id.get(),
                ?image,
                ?realm_token,
                "dropped image decode settlement for mismatched relevant realm"
            );
            return false;
        }
        // A retained Promise can still be observed by a live realm after its
        // iframe is removed. Reject it in its own realm without entering the
        // retired window's task dispatch scope.
        let previous_dispatch_scope = context_is_current.then(|| dispatch_scope.enter(scope));
        let resolver = v8::Local::new(scope, &request.resolver);
        let settled = match completion {
            ImageDecodeCompletion::Resolve => {
                moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into())
                    == Ok(true)
            }
            ImageDecodeCompletion::Reject => reject_image_decode(scope, resolver),
        };
        if let Some(previous_dispatch_scope) = previous_dispatch_scope {
            if settled {
                dispatch_scope.defer_restore(scope, previous_dispatch_scope);
            } else {
                dispatch_scope.restore(scope, previous_dispatch_scope);
            }
        }
        tracing::debug!(
            request = request.id.get(),
            ?image,
            ?completion,
            settled,
            "settled image decode request in relevant realm"
        );
        settled
    }
}

fn active_window_dispatch_scope(scope: &mut v8::PinScope<'_, '_>) -> OwnerDispatchScope {
    if let Some(child_handle) = crate::native_bridge::active_child_window_handle(scope) {
        return OwnerDispatchScope::Child(child_handle);
    }
    if let Some(popup_id) = crate::native_bridge::active_lightweight_popup_id(scope) {
        return OwnerDispatchScope::LightweightPopup(popup_id);
    }
    OwnerDispatchScope::Top
}

fn image_source_can_decode(runtime: &PageScriptHost, handle: DomHandle, source: &str) -> bool {
    if source.is_empty() {
        return false;
    }
    if source.trim_start().starts_with("data:")
        && !moli_web_mime::data_url_mime_type(source.trim_start())
            .is_some_and(|mime| moli_web_mime::is_image_mime(&mime))
    {
        return false;
    }
    runtime.image_resource_is_ready(handle) && image_intrinsic_dimensions(runtime, handle).is_some()
}
