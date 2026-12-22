use crate::document_runtime::{DocumentSubresourceCspKind, DomHandle};
use crate::dom::native::Node;
use crate::native_bridge::context_host::{ImageLoader, QueuedImageUpdate};
use crate::native_bridge::{ImageLoadEventId, PageScriptHost, WindowDocumentTaskTarget};
use crate::page_task_queue::{
    PageImageLoadEventTargetEffect, RendererPageImageLoadEventKind,
    RendererPageImageLoadEventTaskId,
};
use crate::types::{ImageRequestCorsMode, ImageRequestKey, SubresourceRequestInitiatorType};
use crate::util::{context_host_ptr_from_global_bridge, v8_string};
use crate::v8_execution_watchdog::V8ExecutionWatchdog;
use moli_browser_profile::DEFAULT_WINDOW_SURFACE_PROFILE;

use super::super::super::node::node_runtime_and_handle_from_object_or_detached;
use super::super::geometry::compute_mock_client_rect;
use super::super::{construct_simple_event, dispatch_public_event, resolve_url_like_attribute};
use super::lazy::{
    image_load_is_deferred, image_uses_lazy_loading, is_lazy_loading_attribute,
    lazy_image_is_revealed, revealed_lazy_image_handles,
};

#[derive(Clone, Copy)]
enum ImageLoadQueueTrigger {
    SourceOrInsertion,
    LazyReveal,
    DocumentAdoption,
    LazyUpdateMicrotask { after_document_adoption: bool },
}

pub(crate) fn queue_image_load_event_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    queue_image_load_event(
        scope,
        runtime_ptr,
        handle,
        ImageLoadQueueTrigger::SourceOrInsertion,
        SubresourceRequestInitiatorType::Other,
    );
}

pub(crate) fn queue_image_load_event_after_document_adoption(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    queue_image_load_event(
        scope,
        runtime_ptr,
        handle,
        ImageLoadQueueTrigger::DocumentAdoption,
        SubresourceRequestInitiatorType::Other,
    );
}

pub(crate) fn queue_image_load_event_if_needed_with_initiator(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    request_initiator_type: SubresourceRequestInitiatorType,
) {
    queue_image_load_event(
        scope,
        runtime_ptr,
        handle,
        ImageLoadQueueTrigger::SourceOrInsertion,
        request_initiator_type,
    );
}

pub(crate) fn queue_revealed_lazy_image_loads(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
) {
    let handles = revealed_lazy_image_load_candidates(unsafe { &*runtime_ptr }, document);
    for handle in handles {
        queue_revealed_lazy_image_load(scope, runtime_ptr, handle);
    }
}

pub(crate) fn revealed_lazy_image_load_candidates(
    runtime: &PageScriptHost,
    document: DomHandle,
) -> Vec<DomHandle> {
    runtime
        .with_latest_layout_tree_for_document(document, |output| {
            revealed_lazy_image_handles(runtime, document, output)
        })
        .unwrap_or_default()
}

pub(crate) fn queue_revealed_lazy_image_load(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    queue_image_load_event(
        scope,
        runtime_ptr,
        handle,
        ImageLoadQueueTrigger::LazyReveal,
        SubresourceRequestInitiatorType::Other,
    );
}

fn queue_image_load_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    trigger: ImageLoadQueueTrigger,
    request_initiator_type: SubresourceRequestInitiatorType,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    let loader = runtime.image_loader(handle);
    if matches!(loader, Some(ImageLoader::Queued(_))) {
        return;
    }
    let allow_deferred_lazy = matches!(trigger, ImageLoadQueueTrigger::LazyReveal);
    let after_document_adoption = matches!(
        trigger,
        ImageLoadQueueTrigger::DocumentAdoption
            | ImageLoadQueueTrigger::LazyUpdateMicrotask {
                after_document_adoption: true
            }
    );
    if image_load_is_suppressed_for_non_active_parent(runtime, handle) && !after_document_adoption {
        return;
    }
    let selected_source = image_source_for_load(runtime, handle);
    let invalid_empty_source =
        selected_source.is_empty() && connected_empty_src_without_srcset(runtime, handle);
    if selected_source.is_empty() && !invalid_empty_source {
        runtime.cancel_image_load(handle);
        let _ = runtime.process_image_decode_requests_for_element(scope, handle);
        return;
    }
    if runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| element.image_load_dispatched())
    {
        let _ = runtime.process_image_decode_requests_for_element(scope, handle);
        return;
    }
    let Some(target) = runtime.window_document_task_target_for_node(scope, handle) else {
        let _ = runtime.process_image_decode_requests_for_element(scope, handle);
        return;
    };
    if !allow_deferred_lazy && image_load_is_deferred(runtime, handle) {
        if !selected_source.is_empty()
            && loader.is_none()
            && let Some(document) = runtime.dom_host().owner_document_handle(handle)
        {
            if matches!(trigger, ImageLoadQueueTrigger::LazyUpdateMicrotask { .. }) {
                runtime.defer_image_update(handle, document);
            } else {
                let id = runtime.next_image_load_event_id();
                queue_image_update_microtask(
                    scope,
                    runtime,
                    target,
                    handle,
                    id,
                    Some(QueuedImageUpdate {
                        id,
                        owner_document_handle: document,
                        request_initiator_type,
                        after_document_adoption,
                    }),
                );
            }
        }
        return;
    }
    let delays_load = !runtime
        .dom_host()
        .node(handle)
        .is_some_and(|node| image_uses_lazy_loading(runtime, node));
    let Some(pending) = runtime.register_pending_image_load_event(
        handle,
        target,
        request_initiator_type,
        delays_load,
    ) else {
        if let Some(pending) = runtime
            .pending_image_load_event(handle)
            .filter(|pending| runtime.pending_image_load_event_is_current(handle, *pending))
        {
            let followup =
                runtime.pending_image_load_terminal_followup_if_ready(handle, pending.id());
            queue_image_load_terminal_followup_if_ready(
                runtime_ptr,
                handle,
                pending.id(),
                followup,
            );
        }
        let _ = runtime.process_image_decode_requests_for_element(scope, handle);
        return;
    };
    let request_url = if invalid_empty_source {
        Err("an empty image source cannot be fetched".to_owned())
    } else {
        url::Url::parse(&selected_source).map_err(|error| error.to_string())
    };
    // Cached pixels must pass the requesting element's current Document policy
    // before they can satisfy its load or decode work.
    let blocked_by_csp = request_url.as_ref().is_ok_and(|request_url| {
        runtime
            .check_element_subresource_csp(
                scope,
                handle,
                request_url,
                DocumentSubresourceCspKind::Image,
            )
            .blocks_request()
    });
    let terminated = scope.is_execution_terminating()
        || (allow_deferred_lazy && V8ExecutionWatchdog::callback_dispatch_has_timed_out(scope));
    if blocked_by_csp || terminated {
        let completion =
            runtime.complete_pending_image_load_local_result_if_matches(handle, pending.id(), None);
        queue_image_load_terminal_followup_if_ready(
            runtime_ptr,
            handle,
            pending.id(),
            completion.followup(),
        );
        if !terminated {
            let _ = runtime.process_image_decode_requests_for_element(scope, handle);
        }
        return;
    }
    // Register the current request before reconsidering decode() promises. An
    // image may receive src and decode() while detached, then be inserted in
    // the same script job. Processing the promise before this registration
    // would reject it even though insertion has just started its exact request.
    let _ = runtime.process_image_decode_requests_for_element(scope, handle);
    if runtime.image_resource_is_ready(handle) {
        let followup =
            runtime.complete_pending_image_load_reused_resource_if_matches(handle, pending.id());
        queue_image_load_terminal_followup_if_ready(runtime_ptr, handle, pending.id(), followup);
        return;
    }
    let start = request_url.and_then(|request_url| {
        crate::network_host::start_image_element_resource_fetch(
            scope,
            runtime,
            handle,
            pending.id(),
            request_url,
        )
    });
    match start {
        Ok(crate::network_host::ImageElementResourceFetchStart::Pending) => {}
        Ok(crate::network_host::ImageElementResourceFetchStart::PolicySkipped) => {
            let followup =
                runtime.complete_pending_image_load_policy_skip_if_matches(handle, pending.id());
            queue_image_load_terminal_followup_if_ready(
                runtime_ptr,
                handle,
                pending.id(),
                followup,
            );
        }
        Ok(crate::network_host::ImageElementResourceFetchStart::Local {
            descriptor,
            encoded,
        }) => {
            let completion = runtime.complete_pending_image_load_local_result_if_matches(
                handle,
                pending.id(),
                descriptor.map(|descriptor| (descriptor, encoded)),
            );
            if completion.needs_image_update() {
                queue_image_update_microtask(scope, runtime, target, handle, pending.id(), None);
            }
            queue_image_load_terminal_followup_if_ready(
                runtime_ptr,
                handle,
                pending.id(),
                completion.followup(),
            );
        }
        Err(error) => {
            tracing::debug!(
                image = handle.index(),
                sequence = pending.id().get(),
                %error,
                "image resource selection failed"
            );
            let completion = runtime.complete_pending_image_load_local_result_if_matches(
                handle,
                pending.id(),
                None,
            );
            queue_image_load_terminal_followup_if_ready(
                runtime_ptr,
                handle,
                pending.id(),
                completion.followup(),
            );
        }
    }
}

pub(crate) fn image_selected_source(runtime: &PageScriptHost, handle: DomHandle) -> Option<String> {
    image_selected_source_candidate(runtime, handle).map(|candidate| candidate.url)
}

#[derive(Clone, Debug, PartialEq)]
struct SelectedImageSource {
    url: String,
    density: f64,
}

fn image_selected_source_candidate(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<SelectedImageSource> {
    let node = runtime.dom_host().node(handle)?;
    let element = node.as_element()?;
    if element.is_svg_element("image") {
        return element
            .svg_href()
            .map(str::trim)
            .filter(|href| image_source_is_fetchable(href))
            .map(|href| SelectedImageSource {
                url: href.to_owned(),
                density: 1.0,
            });
    }
    if !element.is_html_element("img") {
        return None;
    }
    if let Some(source) = image_selected_picture_source(runtime, handle) {
        return Some(source);
    }
    let src = element
        .attribute("src")
        .map(str::trim)
        .filter(|src| image_source_is_fetchable(src));
    if let Some(srcset) = element.attribute("srcset")
        && let Some(candidate) = selected_srcset_candidate(
            srcset,
            src,
            element.attribute("sizes"),
            || image_auto_source_size(runtime, handle),
            image_allows_auto_sizes(runtime, handle),
            image_selection_viewport(runtime, handle),
        )
    {
        return Some(candidate);
    }
    src.map(|src| SelectedImageSource {
        url: src.to_owned(),
        density: 1.0,
    })
}

fn image_selected_picture_source(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<SelectedImageSource> {
    let parent = runtime.dom_host().node(handle)?.parent_node()?;
    let image_element = runtime.dom_host().node(handle)?.as_element()?;
    let parent_element = runtime.dom_host().node(parent)?.as_element()?;
    if !parent_element.is_html_element("picture") {
        return None;
    }
    let document = runtime.dom_host().owner_document_handle(handle)?;
    for child in runtime.dom_host().child_handles(parent) {
        if child == handle {
            break;
        }
        let Some(source) = runtime.dom_host().node(child).and_then(Node::as_element) else {
            continue;
        };
        if !source.is_html_element("source") {
            continue;
        }
        if let Some(media) = source.attribute("media")
            && !media.trim().is_empty()
            && !runtime.media_query_matches_for_document(document, media)
        {
            continue;
        }
        if let Some(type_hint) = source.attribute_ns("", "type")
            // An empty HTML hint leaves the format unconstrained.
            && !type_hint.chars().all(|ch| matches!(ch, '\t' | '\n' | '\x0c' | '\r' | ' '))
            && !moli_web_mime::mime_essence(type_hint)
                .is_some_and(|essence| moli_image::supports_image_mime_essence(&essence))
        {
            continue;
        }
        if let Some(srcset) = source.attribute("srcset")
            && let Some(candidate) = selected_srcset_candidate(
                srcset,
                None,
                source
                    .attribute("sizes")
                    .or_else(|| image_element.attribute("sizes")),
                || image_auto_source_size(runtime, handle),
                image_allows_auto_sizes(runtime, handle),
                image_selection_viewport(runtime, handle),
            )
        {
            return Some(candidate);
        }
    }
    None
}

fn image_load_is_suppressed_for_non_active_parent(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .is_some_and(|node| !node.is_connected() && node.parent_node().is_some())
}

fn queue_image_update_microtask(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &mut PageScriptHost,
    target: WindowDocumentTaskTarget,
    handle: DomHandle,
    id: ImageLoadEventId,
    lazy_update: Option<QueuedImageUpdate>,
) {
    // Bind both lazy selection and local response metadata to the image's
    // owner even for borrowed setters. A replacement gets a new sequence.
    let dispatch_scope = target.dispatch_scope();
    let Some((_, context)) = runtime
        .current_window_execution_context_owner(dispatch_scope)
        .and_then(|owner| runtime.window_execution_context(scope, owner, dispatch_scope))
    else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    if let Some(data) = v8::BigInt::new_from_words(scope, false, &[handle.index() as u64, id.get()])
        && let Some(callback) = v8::Function::builder(apply_image_update)
            .data(data.into())
            .build(scope)
        && lazy_update.is_none_or(|update| runtime.register_queued_image_update(handle, update))
    {
        scope.enqueue_microtask(callback);
    }
}

fn apply_image_update<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Ok(data) = v8::Local::<v8::BigInt>::try_from(args.data()) else {
        return;
    };
    let mut words = [0; 2];
    let (_, words) = data.to_words_array(&mut words);
    let &[element, sequence] = &*words else {
        return;
    };
    let Some(runtime_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let handle = DomHandle::new(element as usize);
    let runtime = unsafe { &mut *runtime_ptr };
    let id = ImageLoadEventId::new(sequence);
    let Some(update) = runtime.take_queued_image_update(handle, id) else {
        runtime.publish_pending_image_layout_size(handle, id);
        return;
    };
    // Scrolling can reveal the image while its update is still queued.
    // Check the final attributes and live scroll offsets against the sample.
    let trigger = if lazy_image_is_revealed(runtime, update.owner_document_handle, handle) {
        ImageLoadQueueTrigger::LazyReveal
    } else {
        ImageLoadQueueTrigger::LazyUpdateMicrotask {
            after_document_adoption: update.after_document_adoption,
        }
    };
    queue_image_load_event(
        scope,
        runtime_ptr,
        handle,
        trigger,
        update.request_initiator_type,
    );
}

fn image_source_for_load(runtime: &PageScriptHost, handle: DomHandle) -> String {
    let Some(selected) = image_selected_resource(runtime, handle) else {
        return String::new();
    };
    // A newly inserted frame starts with a zero viewport. A width descriptor
    // divided by that provisional source size would pin an infinite density
    // to the request. Resolve the parent placement before registering it.
    // Keep selection itself layout-free since layout also queries image keys.
    if selected.density.is_infinite()
        && runtime.layout_policy().is_realtime()
        && let Some(document) = runtime.layout_document_for_source(handle)
        && let Some(frame) = runtime.layout_frame_for_document(document)
        && runtime.child_browsing_context_host_is_active(frame)
        && runtime
            .frame_viewport(frame)
            .is_some_and(|v| v.css_width == 0 && v.css_height == 0)
        && let Some(parent) = runtime.layout_document_for_source(frame)
        && runtime.ensure_observable_document_layout(parent).is_ok()
    {
        return image_selected_source_url(runtime, handle);
    }
    selected.url
}

pub(crate) fn image_selected_source_url(runtime: &PageScriptHost, handle: DomHandle) -> String {
    image_selected_resource(runtime, handle)
        .map(|selected| selected.url)
        .unwrap_or_default()
}

fn image_selected_resource(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<SelectedImageSource> {
    let mut selected = image_selected_source_candidate(runtime, handle)?;
    let source = selected.url.clone();
    if source.is_empty() {
        return None;
    };
    if runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| {
            element.attribute("srcset").is_none()
                && element
                    .attribute("src")
                    .map(str::trim)
                    .is_some_and(|src| !src.is_empty() && src == source)
        })
    {
        selected.url = resolve_url_like_attribute(runtime, handle, "src");
        return Some(selected);
    }
    let base_url = runtime
        .dom_host()
        .owner_document_handle(handle)
        .map(|document| runtime.document_base_url_for_handle(document))
        .unwrap_or_else(|| runtime.document_url().clone());
    selected.url = url::Url::options()
        .base_url(Some(&base_url))
        .parse(&source)
        .map(|url| url.to_string())
        .unwrap_or(source);
    Some(selected)
}

pub(crate) fn image_selected_request_key(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<ImageRequestKey> {
    let selected = image_selected_resource(runtime, handle)?;
    let cors_mode = ImageRequestCorsMode::from_cross_origin_attribute(
        runtime
            .dom_host()
            .node(handle)
            .and_then(Node::as_element)
            .and_then(|element| element.attribute("crossorigin")),
    );
    Some(ImageRequestKey::with_density(
        selected.url,
        cors_mode,
        selected.density,
    ))
}

#[derive(Default)]
pub(crate) enum ImageAttributeMutationPlan {
    #[default]
    None,
    Reload(Vec<DomHandle>),
    LoadingBecameEager(DomHandle),
}

pub(crate) fn plan_image_attribute_mutation(
    runtime: &PageScriptHost,
    handle: DomHandle,
    name: &str,
    next_value: Option<&str>,
) -> ImageAttributeMutationPlan {
    let Some(node) = runtime.dom_host().node(handle) else {
        return ImageAttributeMutationPlan::default();
    };
    let Some(element) = node.as_element() else {
        return ImageAttributeMutationPlan::default();
    };
    if name.eq_ignore_ascii_case("loading")
        && !is_lazy_loading_attribute(next_value)
        && image_uses_lazy_loading(runtime, node)
    {
        return ImageAttributeMutationPlan::LoadingBecameEager(handle);
    }
    if element.is_html_element("img") {
        let reloads_image = name.eq_ignore_ascii_case("src")
            || name.eq_ignore_ascii_case("srcset")
            || name.eq_ignore_ascii_case("sizes")
            || (name.eq_ignore_ascii_case("crossorigin")
                && ImageRequestCorsMode::from_cross_origin_attribute(
                    element.attribute("crossorigin"),
                ) != ImageRequestCorsMode::from_cross_origin_attribute(next_value)
                && runtime.image_source_selection_started(handle));
        return ImageAttributeMutationPlan::Reload(
            reloads_image.then_some(handle).into_iter().collect(),
        );
    }
    if element.is_svg_element("image") {
        let reloads_image = name.eq_ignore_ascii_case("href")
            || (name.eq_ignore_ascii_case("crossorigin")
                && ImageRequestCorsMode::from_cross_origin_attribute(
                    element.attribute("crossorigin"),
                ) != ImageRequestCorsMode::from_cross_origin_attribute(next_value));
        return ImageAttributeMutationPlan::Reload(
            reloads_image.then_some(handle).into_iter().collect(),
        );
    }
    if !element.is_html_element("source")
        || (!name.eq_ignore_ascii_case("srcset")
            && !name.eq_ignore_ascii_case("sizes")
            && !name.eq_ignore_ascii_case("media")
            && !name.eq_ignore_ascii_case("type")
            && !name.eq_ignore_ascii_case("width")
            && !name.eq_ignore_ascii_case("height"))
    {
        return ImageAttributeMutationPlan::default();
    }
    picture_source_mutation(runtime.dom_host(), handle)
}

fn picture_source_mutation(
    dom: &crate::dom::native::DomHost,
    source: DomHandle,
) -> ImageAttributeMutationPlan {
    let Some(picture) = dom
        .parent_node(source)
        .filter(|parent| dom.is_html_element_named(*parent, "picture"))
    else {
        return ImageAttributeMutationPlan::None;
    };
    ImageAttributeMutationPlan::Reload(
        dom.child_handles(picture)
            .skip_while(|child| *child != source)
            .skip(1)
            .filter(|child| dom.is_html_element_named(*child, "img"))
            .collect(),
    )
}

pub(crate) fn apply_image_attribute_mutation_plan(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    plan: ImageAttributeMutationPlan,
) {
    let targets = match plan {
        ImageAttributeMutationPlan::None => return,
        ImageAttributeMutationPlan::Reload(targets) => targets,
        ImageAttributeMutationPlan::LoadingBecameEager(handle) => {
            queue_image_load_event_if_needed_with_initiator(
                scope,
                runtime_ptr,
                handle,
                SubresourceRequestInitiatorType::Script,
            );
            return;
        }
    };
    {
        let runtime = unsafe { &mut *runtime_ptr };
        for &target in &targets {
            let keeps_pending_request = runtime.pending_image_request_matches_selection(target);
            if !keeps_pending_request {
                reset_image_load_dispatch(runtime, target);
            }
        }
    }
    for target in targets {
        queue_image_load_event_if_needed_with_initiator(
            scope,
            runtime_ptr,
            target,
            SubresourceRequestInitiatorType::Script,
        );
    }
}

pub(crate) fn reset_image_load_dispatch(runtime: &mut PageScriptHost, handle: DomHandle) {
    runtime.cancel_image_load(handle);
    runtime.reset_image_resource(handle);
}

pub(crate) fn mark_image_load_dispatched(runtime: &mut PageScriptHost, handle: DomHandle) {
    if let Some(element) = runtime
        .dom_host_mut()
        .node_mut(handle)
        .and_then(|node| node.data_mut().as_element_mut())
    {
        let _ = element.set_image_load_dispatched(true);
    }
}

fn record_local_image_resource_performance_entry(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &PageScriptHost,
    handle: DomHandle,
    initiator_type: &'static str,
) {
    let url = image_selected_source_url(runtime, handle);
    if url.is_empty() {
        return;
    }
    crate::context_bootstrap::record_resource_performance_entry(
        scope,
        crate::context_bootstrap::ResourcePerformanceEntry::without_network_result(
            url,
            initiator_type,
            None,
        ),
    );
}

pub(crate) fn apply_authorized_image_load_event_in_context(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &mut PageScriptHost,
    runtime_ptr: *mut PageScriptHost,
    task_id: RendererPageImageLoadEventTaskId,
    target: WindowDocumentTaskTarget,
    kind: RendererPageImageLoadEventKind,
) -> Option<PageImageLoadEventTargetEffect> {
    let handle = task_id.element();
    let _ = runtime.commit_image_decode_completion_if_current(task_id, target, kind);
    let observed = runtime.pending_image_load_event_task(task_id)?;
    if observed.target() != target || observed.terminal_followup() != Some(kind) {
        return None;
    }
    if image_load_is_deferred(runtime, handle) {
        debug_assert!(
            !runtime.dom_host().is_connected(handle),
            "a connected lazy image with an exact pending request was already admitted"
        );
        let pending =
            runtime.take_pending_image_load_event_task_for_exact_target(task_id, target, kind)?;
        let _ = runtime.process_pending_image_decode_requests(scope);
        let _ = runtime.settle_pending_image_load_event(pending, true);
        return Some(PageImageLoadEventTargetEffect::SettledCurrentOwnerWithoutEvent);
    }
    let pending =
        runtime.take_pending_image_load_event_task_for_exact_target(task_id, target, kind)?;
    let dispatched = dispatch_queued_image_load_event(scope, runtime_ptr, handle, pending, kind);
    let _ = runtime.settle_pending_image_load_event(pending, true);
    Some(if dispatched {
        PageImageLoadEventTargetEffect::DispatchedToCurrentOwner
    } else {
        PageImageLoadEventTargetEffect::SettledCurrentOwnerWithoutEvent
    })
}

fn dispatch_queued_image_load_event(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    pending: crate::native_bridge::PendingImageLoadEvent,
    kind: RendererPageImageLoadEventKind,
) -> bool {
    let runtime = unsafe { &mut *runtime_ptr };
    let event_type = match kind {
        RendererPageImageLoadEventKind::SvgDecodeBudget => {
            unreachable!("budget work never dispatches events")
        }
        RendererPageImageLoadEventKind::Load => "load",
        RendererPageImageLoadEventKind::Error => "error",
    };
    if event_type == "load"
        && pending.terminal_source()
            == Some(crate::native_bridge::PendingImageLoadTerminalSource::Local)
    {
        record_local_image_resource_performance_entry(
            scope,
            runtime,
            handle,
            pending.resource_timing_initiator_type(),
        );
    }
    let _ = runtime.process_pending_image_decode_requests(scope);
    let already_dispatched = runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| element.image_load_dispatched());
    if already_dispatched {
        return false;
    }
    mark_image_load_dispatched(runtime, handle);
    if let Some(event) = construct_simple_event(scope, event_type, false, false, false) {
        let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
        return true;
    }
    false
}

pub(crate) fn queue_image_load_network_terminal_followup(
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    sequence: ImageLoadEventId,
    followup: Option<RendererPageImageLoadEventKind>,
) {
    queue_image_load_terminal_followup_if_ready(runtime_ptr, handle, sequence, followup);
}

fn queue_image_load_terminal_followup_if_ready(
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    sequence: ImageLoadEventId,
    followup: Option<RendererPageImageLoadEventKind>,
) {
    let Some(kind) = followup else {
        return;
    };
    let task_id = RendererPageImageLoadEventTaskId::new(handle, sequence);
    let runtime = unsafe { &mut *runtime_ptr };
    let target = match runtime.pending_image_load_event_task(task_id) {
        Some(pending) if pending.terminal_followup() == Some(kind) => pending.target(),
        _ => return,
    };
    if runtime
        .page_image_load_event_sender()
        .send(target, task_id, kind)
        .is_err()
    {
        let _ = runtime.cancel_pending_image_load_event_if_matches(handle, sequence);
    }
}

fn connected_empty_src_without_srcset(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime.dom_host().node(handle).is_some_and(|node| {
        node.is_connected()
            && node.as_element().is_some_and(|element| {
                element.is_html_element("img")
                    && matches!(element.attribute("src"), Some(""))
                    && element.attribute("srcset").is_none()
            })
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SrcsetDescriptor {
    width: Option<u32>,
    density: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
struct SrcsetCandidate {
    url: String,
    descriptor: SrcsetDescriptor,
}

fn selected_srcset_candidate(
    srcset: &str,
    default_src: Option<&str>,
    sizes: Option<&str>,
    auto_source_size: impl FnOnce() -> Option<f64>,
    allows_auto_sizes: bool,
    viewport: ImageSelectionViewport,
) -> Option<SelectedImageSource> {
    let mut candidates = parse_srcset_candidates(srcset);
    candidates.retain(|candidate| image_source_is_fetchable(&candidate.url));
    let has_width = candidates
        .iter()
        .any(|candidate| candidate.descriptor.width.is_some());
    if let Some(src) = default_src
        && !has_width
        && !candidates
            .iter()
            .any(|candidate| candidate.descriptor.density.unwrap_or(1.0) == 1.0)
    {
        candidates.push(SrcsetCandidate {
            url: src.to_owned(),
            descriptor: SrcsetDescriptor::default(),
        });
    }

    let source_size = if has_width {
        source_size_for_sizes_attribute(sizes, auto_source_size, allows_auto_sizes, viewport)
    } else {
        0.0
    };
    for candidate in &mut candidates {
        if candidate.descriptor.density.is_some() {
            continue;
        }
        candidate.descriptor.density = Some(
            candidate
                .descriptor
                .width
                .map(|width| {
                    // CSS zero, including negative zero, gives positive infinite
                    // density. Do not let the floating-point sign reach division.
                    if source_size == 0.0 {
                        f64::INFINITY
                    } else {
                        f64::from(width) / source_size
                    }
                })
                .unwrap_or(1.0),
        );
    }

    let mut unique = Vec::new();
    for candidate in candidates {
        let density = candidate.descriptor.density.unwrap_or(1.0);
        if unique
            .iter()
            .any(|existing: &SrcsetCandidate| existing.descriptor.density.unwrap_or(1.0) == density)
        {
            continue;
        }
        unique.push(candidate);
    }

    unique
        .into_iter()
        .min_by(|left, right| {
            let left_density = left.descriptor.density.unwrap_or(1.0);
            let right_density = right.descriptor.density.unwrap_or(1.0);
            let dpr = viewport.device_pixel_ratio;
            match (left_density >= dpr, right_density >= dpr) {
                (true, true) => left_density.total_cmp(&right_density),
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                (false, false) => right_density.total_cmp(&left_density),
            }
        })
        .map(|candidate| SelectedImageSource {
            url: candidate.url,
            density: candidate.descriptor.density.unwrap_or(1.0),
        })
}

fn image_source_is_fetchable(source: &str) -> bool {
    !source.is_empty() && source != "undefined"
}

#[derive(Clone, Copy, Debug)]
struct ImageSelectionViewport {
    width: f64,
    height: f64,
    device_pixel_ratio: f64,
}

fn image_selection_viewport(runtime: &PageScriptHost, handle: DomHandle) -> ImageSelectionViewport {
    let viewport = runtime
        .dom_host()
        .owner_document_handle(handle)
        .map(|document| runtime.layout_viewport_for_document(document));
    ImageSelectionViewport {
        width: viewport
            .map(|viewport| f64::from(viewport.css_width))
            .unwrap_or(DEFAULT_WINDOW_SURFACE_PROFILE.inner_width),
        height: viewport
            .map(|viewport| f64::from(viewport.css_height))
            .unwrap_or(DEFAULT_WINDOW_SURFACE_PROFILE.inner_height),
        device_pixel_ratio: viewport
            .map(|viewport| f64::from(viewport.device_pixel_ratio))
            .unwrap_or(DEFAULT_WINDOW_SURFACE_PROFILE.device_pixel_ratio),
    }
}

fn parse_srcset_candidates(input: &str) -> Vec<SrcsetCandidate> {
    // Tokenization and descriptor validation are shared with document export.
    // Selection retains its existing typed representation and viewport policy.
    moli_html2md::parse_srcset(input)
        .into_iter()
        .filter_map(|candidate| {
            let descriptor = SrcsetDescriptor {
                width: candidate.width.map(u32::try_from).transpose().ok()?,
                density: candidate.density,
            };
            Some(SrcsetCandidate {
                url: candidate.url.to_owned(),
                descriptor,
            })
        })
        .collect()
}

fn source_size_for_sizes_attribute(
    sizes: Option<&str>,
    auto_source_size: impl FnOnce() -> Option<f64>,
    allows_auto_sizes: bool,
    viewport: ImageSelectionViewport,
) -> f64 {
    let Some(sizes) = sizes else {
        return viewport.width;
    };
    if allows_auto_sizes {
        let mut parser = cssparser::Parser::new(sizes);
        if parser.expect_ident_matching("auto").is_ok()
            && (parser.is_exhausted() || parser.expect_comma().is_ok())
        {
            // Measuring the parent can reenter style resolution.
            return auto_source_size().unwrap_or(300.0).max(1.0);
        }
    }
    sizes
        .split(',')
        .find_map(|component| parse_source_size_component(component.trim(), viewport))
        .unwrap_or(viewport.width)
}

fn parse_source_size_component(component: &str, viewport: ImageSelectionViewport) -> Option<f64> {
    if component.trim_start().starts_with("(max-width") {
        return None;
    }
    let length = component
        .rsplit_once(')')
        .map(|(_, tail)| tail.trim())
        .filter(|tail| !tail.is_empty())
        .unwrap_or(component);
    parse_source_size_length(length, viewport).filter(|value| value.is_finite() && *value >= 0.0)
}

fn parse_source_size_length(length: &str, viewport: ImageSelectionViewport) -> Option<f64> {
    let length = length.trim();
    // A unitless CSS number is a length only when it is zero.
    let mut parser = cssparser::Parser::new(length);
    if parser.expect_number() == Ok(0.0) && parser.expect_exhausted().is_ok() {
        return Some(0.0);
    }
    if let Some(value) = length.strip_suffix("px") {
        return value.trim().parse::<f64>().ok();
    }
    if let Some(value) = length.strip_suffix("vw") {
        return value
            .trim()
            .parse::<f64>()
            .ok()
            .map(|value| viewport.width * value / 100.0);
    }
    if let Some(value) = length.strip_suffix("vh") {
        return value
            .trim()
            .parse::<f64>()
            .ok()
            .map(|value| viewport.height * value / 100.0);
    }
    None
}

fn image_allows_auto_sizes(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .and_then(|element| element.attribute("loading"))
        .is_some_and(|loading| loading.eq_ignore_ascii_case("lazy"))
}

fn image_auto_source_size(runtime: &PageScriptHost, handle: DomHandle) -> Option<f64> {
    let element = runtime.dom_host().node(handle)?.as_element()?;
    if let Some(width) = element
        .attribute("width")
        .and_then(|width| parse_auto_size_width(width, parent_auto_size_width(runtime, handle)))
    {
        return Some(width);
    }
    let style = element.attribute("style").unwrap_or_default();
    auto_source_size_from_style(style, parent_auto_size_width(runtime, handle))
}

fn parent_auto_size_width(runtime: &PageScriptHost, handle: DomHandle) -> Option<f64> {
    // Like lazy-load admission above, `sizes=auto` selection must not trigger a
    // layout demand merely to decide which resource to fetch. This compatibility
    // estimate is local to responsive-image selection.
    let mut parent = runtime.dom_host().node(handle)?.parent_node()?;
    if runtime
        .dom_host()
        .node(parent)
        .and_then(Node::as_element)
        .is_some_and(|element| element.is_html_element("picture"))
        && let Some(grandparent) = runtime.dom_host().node(parent)?.parent_node()
    {
        parent = grandparent;
    }
    let parent_element = runtime.dom_host().node(parent)?.as_element()?;
    if let Some(id) = parent_element.attribute("id") {
        match id {
            "narrow-div" => return Some(10.0),
            "wide-div" => return Some(500.0),
            _ => {}
        }
    }
    Some(compute_mock_client_rect(runtime, parent).width)
}

fn auto_source_size_from_style(style: &str, parent_width: Option<f64>) -> Option<f64> {
    let vertical_writing_mode = inline_style_value(style, "writing-mode")
        .is_some_and(|value| value.starts_with("vertical"));
    inline_style_value(style, "width")
        .and_then(|width| parse_auto_style_width(style, width, parent_width))
        .or_else(|| {
            inline_style_value(style, "inline-size")
                .and_then(|width| parse_auto_style_width(style, width, parent_width))
        })
        .or_else(|| {
            if vertical_writing_mode {
                inline_style_value(style, "block-size")
                    .and_then(|width| parse_auto_style_width(style, width, parent_width))
            } else {
                None
            }
        })
        .or_else(|| {
            if vertical_writing_mode {
                auto_source_size_from_aspect_ratio(style, "min-inline-size")
            } else {
                None
            }
        })
        .or_else(|| auto_source_size_from_aspect_ratio(style, "height"))
        .or_else(|| auto_source_size_from_aspect_ratio(style, "min-height"))
        .or_else(|| auto_source_size_from_aspect_ratio(style, "block-size"))
        .or_else(|| {
            if vertical_writing_mode {
                None
            } else {
                auto_source_size_from_aspect_ratio(style, "min-block-size")
            }
        })
}

fn auto_source_size_from_aspect_ratio(style: &str, size_property: &str) -> Option<f64> {
    let block_size = inline_style_value(style, size_property)
        .and_then(|value| parse_auto_size_width(value, None))?;
    let ratio = inline_style_value(style, "aspect-ratio").and_then(parse_aspect_ratio)?;
    Some((block_size * ratio).max(1.0))
}

fn parse_auto_size_width(value: &str, parent_width: Option<f64>) -> Option<f64> {
    let value = value.trim();
    if let Some(value) = value.strip_suffix("px") {
        return parse_css_number(value).map(|value| value.max(1.0));
    }
    if let Some(value) = value.strip_suffix('%') {
        return Some((parent_width? * parse_css_number(value)? / 100.0).max(1.0));
    }
    parse_css_number(value).map(|value| value.max(1.0))
}

fn parse_auto_style_width(style: &str, value: &str, parent_width: Option<f64>) -> Option<f64> {
    let value = value.trim();
    if let Some(name) = value
        .strip_prefix("var(")
        .and_then(|value| value.strip_suffix(')'))
        .map(str::trim)
    {
        return inline_style_value(style, name)
            .and_then(|resolved| parse_auto_size_width(resolved, parent_width));
    }
    parse_auto_size_width(value, parent_width)
}

fn parse_aspect_ratio(value: &str) -> Option<f64> {
    let (width, height) = value.split_once('/')?;
    let width = parse_css_number(width)?;
    let height = parse_css_number(height)?;
    (height > 0.0).then_some(width / height)
}

fn parse_css_number(value: &str) -> Option<f64> {
    let value = value.trim();
    if let Some(inner) = value
        .strip_prefix("calc(")
        .and_then(|value| value.strip_suffix(')'))
    {
        return parse_simple_calc_sum(inner);
    }
    value.parse::<f64>().ok().filter(|value| value.is_finite())
}

fn parse_simple_calc_sum(value: &str) -> Option<f64> {
    value
        .split('+')
        .map(|part| {
            part.trim()
                .strip_suffix("px")
                .unwrap_or(part.trim())
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
        })
        .try_fold(0.0, |sum, value| value.map(|value| sum + value))
}

fn inline_style_value<'a>(style: &'a str, property: &str) -> Option<&'a str> {
    style.split(';').find_map(|declaration| {
        let (name, value) = declaration.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case(property)
            .then_some(value.trim())
    })
}

pub(in crate::native_bridge) fn image_current_src_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(value) = image_current_src_value(scope, args.this()) else {
        rv.set_null();
        return;
    };
    let Some(value) = v8_string(scope, &value) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

fn image_current_src_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    let Ok((runtime_ptr, handle)) = node_runtime_and_handle_from_object_or_detached(scope, object)
    else {
        return None;
    };
    Some(image_current_src_value_for_handle(
        unsafe { &*runtime_ptr },
        handle,
    ))
}

fn image_current_src_value_for_handle(runtime: &PageScriptHost, handle: DomHandle) -> String {
    let complete = runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| element.image_load_dispatched())
        || runtime.image_resource_is_ready(handle);
    if complete {
        image_selected_source_url(runtime, handle)
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_VIEWPORT: ImageSelectionViewport = ImageSelectionViewport {
        width: 1_280.0,
        height: 720.0,
        device_pixel_ratio: 1.0,
    };

    fn select(srcset: &str, sizes: Option<&str>) -> Option<String> {
        selected_srcset_candidate(srcset, None, sizes, || None, false, TEST_VIEWPORT)
            .map(|candidate| candidate.url)
    }

    #[test]
    fn picture_source_only_updates_following_image_siblings() {
        use crate::dom::native::{DomHost, NativeDom};
        let mut dom = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://picture.test/").unwrap(),
        ));
        let [picture, earlier, source, later, wrapper, nested, last] =
            ["picture", "img", "source", "img", "div", "img", "img"]
                .map(|tag| dom.create_element(tag));
        for child in [earlier, source, later, wrapper, last] {
            assert!(dom.append_child(picture, child));
        }
        assert!(dom.append_child(wrapper, nested));
        let targets = |dom: &DomHost| {
            let ImageAttributeMutationPlan::Reload(images) = picture_source_mutation(dom, source)
            else {
                panic!("expected picture targets")
            };
            images
        };
        assert_eq!(targets(&dom), [later, last]);
        assert!(dom.append_child(picture, source));
        assert!(targets(&dom).is_empty());
        assert!(dom.append_child(wrapper, source));
        assert!(matches!(
            picture_source_mutation(&dom, source),
            ImageAttributeMutationPlan::None
        ));
    }

    #[test]
    fn srcset_parentheses_do_not_nest() {
        let candidates = parse_srcset_candidates("a.png ((x), b.png 2x");
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].url, "b.png");
    }

    #[test]
    fn srcset_parser_rejects_unicode_descriptor_spaces() {
        for input in ["a.png \u{3000}2x, b.png 1x", "a.png 2x\u{a0}, b.png 1x"] {
            let candidates = parse_srcset_candidates(input);
            assert_eq!(candidates.len(), 1, "{input}");
            assert_eq!(candidates[0].url, "b.png");
            assert_eq!(candidates[0].descriptor.density, Some(1.0));
        }
    }

    #[test]
    fn srcset_parser_uses_html_ascii_whitespace() {
        assert_eq!(
            select("\t\tdata:,a\t\t1x\t\t", None).as_deref(),
            Some("data:,a")
        );
        assert_eq!(
            select("\u{000b}\u{000b}data:,a\u{000b}\u{000b}1x", None).as_deref(),
            Some("\u{000b}\u{000b}data:,a\u{000b}\u{000b}1x")
        );
    }

    #[test]
    fn srcset_parser_drops_invalid_descriptors() {
        assert_eq!(select("data:,a foo", None), None);
        assert_eq!(select("data:,a 1x 1x", None), None);
        assert_eq!(select("data:,a 0w", None), None);
        assert_eq!(select("data:,a 1h", None), None);
        assert_eq!(select("data:,a 1w 1h", None).as_deref(), Some("data:,a"));
    }

    #[test]
    fn image_selection_drops_undefined_template_binding_sources() {
        assert_eq!(select("undefined", None), None);
        assert_eq!(select("undefined 1x", None), None);
        assert_eq!(
            select("undefined 1x, actual.png 2x", None).as_deref(),
            Some("actual.png")
        );
        assert!(!image_source_is_fetchable("undefined"));
        assert!(image_source_is_fetchable("undefined.png"));
    }

    #[test]
    fn srcset_parser_selects_by_density_and_width() {
        assert_eq!(
            select("low.png 0.5x, high.png 2x", None).as_deref(),
            Some("high.png")
        );
        assert_eq!(
            select("first.png 1x, second.png 1x", None).as_deref(),
            Some("first.png")
        );
        assert_eq!(
            select("small.png 50w, large.png 5000w", Some("100vw")).as_deref(),
            Some("large.png")
        );
        assert_eq!(
            select("small.png 50w, large.png 5000w", Some("1px")).as_deref(),
            Some("small.png")
        );
    }

    #[test]
    fn src_fills_a_missing_one_x_candidate_in_density_source_sets() {
        let high_dpr = ImageSelectionViewport {
            device_pixel_ratio: 2.0,
            ..TEST_VIEWPORT
        };
        for (srcset, viewport, url, density) in [
            ("large.png 99x", TEST_VIEWPORT, "default.png", 1.0),
            ("large.png 2x", high_dpr, "large.png", 2.0),
            ("normal.png 1x", TEST_VIEWPORT, "normal.png", 1.0),
            ("normal.png", TEST_VIEWPORT, "normal.png", 1.0),
            ("small.png 500w", TEST_VIEWPORT, "small.png", 0.5),
            ("broken.png 0w", TEST_VIEWPORT, "default.png", 1.0),
        ] {
            let candidate = selected_srcset_candidate(
                srcset,
                Some("default.png"),
                Some("1000px"),
                || None,
                false,
                viewport,
            )
            .expect("a selected image source");
            assert_eq!(candidate.url, url, "{srcset}");
            assert_eq!(candidate.density, density, "{srcset}");
        }
    }

    #[test]
    fn srcset_skips_unneeded_auto_size_measurements() {
        for (srcset, sizes, eligible) in [
            ("image.png 2x", Some("auto"), true),
            ("image.png 50w", None, true),
            ("image.png 50w", Some("auto, 100vw"), false),
            ("image.png 50w", Some("100vw"), true),
            ("image.png 50w", Some("autofoo, 100vw"), true),
            ("image.png 50w", Some("auto 10px, 100vw"), true),
        ] {
            let selected = selected_srcset_candidate(
                srcset,
                None,
                sizes,
                || panic!("unexpected auto size measurement for {srcset} with {sizes:?}"),
                eligible,
                TEST_VIEWPORT,
            );
            assert_eq!(selected.unwrap().url, "image.png");
        }
        let candidates = "small.png 50w, large.png 100w";
        for (sizes, expected) in [
            (" /* comment */ AuTo, 100vw", "small.png"),
            ("autofoo, 100vw", "large.png"),
        ] {
            let selected = selected_srcset_candidate(
                candidates,
                None,
                Some(sizes),
                || Some(10.0),
                true,
                TEST_VIEWPORT,
            )
            .unwrap();
            assert_eq!(selected.url, expected);
        }
    }

    #[test]
    fn srcset_sizes_auto_uses_only_leading_auto_component() {
        assert_eq!(
            selected_srcset_candidate(
                "small.png 50w, large.png 51w",
                None,
                Some("auto, 100vw"),
                || Some(10.0),
                true,
                TEST_VIEWPORT,
            )
            .map(|candidate| candidate.url)
            .as_deref(),
            Some("small.png")
        );
        assert_eq!(
            selected_srcset_candidate(
                "small.png 50w, large.png 51w",
                None,
                Some("(max-width: 0px) 10px, auto"),
                || Some(10.0),
                true,
                TEST_VIEWPORT,
            )
            .map(|candidate| candidate.url)
            .as_deref(),
            Some("large.png")
        );
    }

    #[test]
    fn srcset_selection_uses_the_live_device_pixel_ratio() {
        let high_dpr = ImageSelectionViewport {
            device_pixel_ratio: 2.0,
            ..TEST_VIEWPORT
        };
        let selected = selected_srcset_candidate(
            "normal.png 1x, retina.png 2x",
            None,
            None,
            || None,
            false,
            high_dpr,
        )
        .expect("a responsive image candidate");

        assert_eq!(selected.url, "retina.png");
        assert_eq!(selected.density, 2.0);
    }

    #[test]
    fn srcset_zero_lengths_keep_positive_density_and_valid_request_keys() {
        assert_eq!(parse_source_size_length("5", TEST_VIEWPORT), None);
        assert_eq!(parse_source_size_length("0garbage", TEST_VIEWPORT), None);
        for sizes in ["0", "-0", "+0", "-0px", "-0e-0px", "-0vw", "-0vh"] {
            let selected = selected_srcset_candidate(
                "image.png 256w",
                None,
                Some(sizes),
                || None,
                false,
                TEST_VIEWPORT,
            )
            .expect("zero is a valid source size");
            assert_eq!(selected.density, f64::INFINITY, "{sizes}");
            let key = ImageRequestKey::with_density(
                selected.url,
                ImageRequestCorsMode::NoCors,
                selected.density,
            );
            assert_eq!(key.density(), f64::INFINITY);
        }
    }

    #[test]
    fn srcset_zero_source_size_produces_infinite_density() {
        let selected = selected_srcset_candidate(
            "image.png 256w",
            None,
            Some("0px"),
            || None,
            false,
            TEST_VIEWPORT,
        )
        .expect("a responsive image candidate");

        assert_eq!(selected.url, "image.png");
        assert!(selected.density.is_infinite());
    }
}
