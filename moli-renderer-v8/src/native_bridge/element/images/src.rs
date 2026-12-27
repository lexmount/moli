use crate::document_runtime::{DocumentSubresourceCspKind, DomHandle};
use crate::dom::native::Node;
use crate::native_bridge::{
    ImageLoadEventId, OwnerDispatchScope, PageScriptHost, WindowDocumentTaskTarget,
    document::XLINK_NS,
};
use crate::page_task_queue::{
    PageImageLoadEventTargetEffect, RendererPageImageLoadEventKind,
    RendererPageImageLoadEventTaskId,
};
use crate::types::{ImageRequestCorsMode, ImageRequestKey, SubresourceRequestInitiatorType};
use crate::util::{context_host_ptr_from_global_bridge, v8_string};
use moli_browser_profile::DEFAULT_WINDOW_SURFACE_PROFILE;

use super::super::super::node::node_runtime_and_handle_from_object_or_detached;
use super::super::lazy_loading::{
    LazyImageAdmission, image_uses_lazy_loading, is_lazy_loading_attribute, lazy_image_admission,
    lazy_image_is_revealed, revealed_lazy_image_handles,
};
use super::super::{
    canonical_referrer_policy_value, construct_simple_event, dispatch_public_event,
    resolve_url_like_attribute,
};
use crate::style_engine::{StyleViewport, StyloStyleEnvironment, media_list::DocumentMedia};
use std::rc::Rc;
use style::context::QuirksMode;

const IMAGE_UPDATE_HANDLE_INDEX: u32 = 0;
const IMAGE_UPDATE_ID_INDEX: u32 = 1;
const IMAGE_UPDATE_TRIGGER_INDEX: u32 = 2;

#[derive(Clone, Copy, Eq, PartialEq)]
#[repr(u32)]
enum ImageLoadQueueTrigger {
    SourceOrInsertion,
    LazyReveal,
    Environment,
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

pub(crate) fn queue_responsive_image_updates(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    if !runtime.document_is_fully_active(document) {
        return;
    }
    let images = runtime
        .responsive_images_for_document(document)
        .filter(|&image| {
            // In-flight requests own selection until their resource settles.
            !runtime
                .pending_image_load_event(image)
                .is_some_and(|pending| {
                    runtime.pending_image_load_event_is_current(image, &pending)
                        && pending.terminal_source().is_none()
                })
                && select_image_request_key(runtime, image)
                    .is_some_and(|selected| runtime.current_image_request(image) != Some(&selected))
        })
        .collect::<Vec<_>>();
    for image in images {
        // Selection has superseded any queued event for the previous request.
        let _ = unsafe { &mut *runtime_ptr }.cancel_pending_image_load_event(image);
        queue_image_load_event(
            scope,
            runtime_ptr,
            image,
            ImageLoadQueueTrigger::Environment,
            SubresourceRequestInitiatorType::Other,
        );
    }
}

pub(crate) fn queue_revealed_lazy_image_loads(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
) {
    let handles = revealed_lazy_image_load_candidates(unsafe { &*runtime_ptr }, document);
    for handle in handles {
        queue_revealed_lazy_image_load(scope, runtime_ptr, document, handle);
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
    document: DomHandle,
    handle: DomHandle,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    // A previous candidate can dispatch script. Recheck its Document and
    // current request before replacing it or adjusting the existing pixels.
    if !lazy_image_is_revealed(runtime, document, handle) {
        return;
    }
    match lazy_image_admission(runtime, document, handle) {
        Some(LazyImageAdmission::Start) => {}
        Some(LazyImageAdmission::Reload) => reset_image_load_dispatch(runtime, handle),
        Some(LazyImageAdmission::Density(density)) => {
            runtime.update_image_density(handle, density);
            return;
        }
        None => return,
    }
    queue_image_load_event(
        scope,
        runtime_ptr,
        handle,
        ImageLoadQueueTrigger::LazyReveal,
        SubresourceRequestInitiatorType::Other,
    );
}

pub(crate) fn queue_image_load_event_for_loading_change(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) {
    if image_uses_lazy_loading(unsafe { &*runtime_ptr }, handle) {
        return;
    }
    queue_image_load_event(
        scope,
        runtime_ptr,
        handle,
        ImageLoadQueueTrigger::LazyReveal,
        SubresourceRequestInitiatorType::Script,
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
    if let Some((url, _)) = runtime.embedded_image_resource(handle)
        && !matches!(url.scheme(), "data" | "blob")
        && !runtime.embedded_image_network_enabled(handle)
    {
        let _ = runtime.cancel_pending_image_load_event(handle);
        return;
    }
    if matches!(
        request_initiator_type,
        SubresourceRequestInitiatorType::Parser
    ) && runtime
        .dom_host()
        .node(handle)
        .is_some_and(|node| !node.is_connected() && node.parent_node().is_some())
    {
        return;
    }
    let responsive = runtime.dom_host().node(handle).is_some_and(|node| {
        node.as_element().is_some_and(|element| {
            element.is_html_element("img")
                && (element.has_attribute_ns("", "srcset")
                    || node.parent_node().is_some_and(|parent| {
                        runtime.dom_host().is_html_element_named(parent, "picture")
                    }))
        })
    });
    runtime.track_responsive_image(handle, responsive);
    let pending_before_registration = runtime.pending_image_load_event(handle);
    if let Some(pending) = pending_before_registration.as_ref()
        && runtime.pending_image_load_event_is_current(handle, pending)
    {
        let resume = if pending.is_deferred() {
            trigger == ImageLoadQueueTrigger::LazyReveal
                || can_use_available_lazy_image(runtime, handle, pending.request_key())
        } else {
            trigger == ImageLoadQueueTrigger::LazyReveal
                && pending.awaits_source_selection()
                && image_uses_lazy_loading(runtime, handle)
        };
        if resume {
            run_image_update(
                scope,
                runtime_ptr,
                handle,
                pending.id(),
                ImageLoadQueueTrigger::LazyReveal,
            );
            return;
        }
    }
    let target = runtime.window_document_task_target_for_node(scope, handle);
    // A picture's only source may start matching once the parent has sized
    // the frame. Let the image update decide whether it has a candidate.
    let defer_selection = target
        .and_then(|target| runtime.realtime_responsive_image_frame(handle, target))
        .is_some();
    if !defer_selection
        && image_source_for_load(runtime, handle).is_empty()
        && !connected_empty_src_without_srcset(runtime, handle)
    {
        let _ = runtime.cancel_pending_image_load_event(handle);
        let _ = runtime.process_image_decode_requests_for_element(scope, handle);
        return;
    }
    let environment_update = trigger == ImageLoadQueueTrigger::Environment;
    if !environment_update
        && runtime
            .dom_host()
            .node(handle)
            .and_then(Node::as_element)
            .is_some_and(|element| element.image_load_dispatched())
    {
        let _ = runtime.process_image_decode_requests_for_element(scope, handle);
        return;
    }
    let Some(target) = target else {
        let _ = runtime.process_image_decode_requests_for_element(scope, handle);
        return;
    };
    let document_url = runtime
        .dom_host()
        .owner_document_handle(handle)
        .map(|document| runtime.document_url_for_handle(document));
    let parser_document = matches!(
        request_initiator_type,
        SubresourceRequestInitiatorType::Parser
    )
    .then_some(document_url.as_ref())
    .flatten();
    let initiator = crate::context_bootstrap::ResourceTimingInitiator::capture_window(
        scope,
        runtime,
        parser_document,
    );
    let delays_load = !environment_update && !image_uses_lazy_loading(runtime, handle);
    let Some(pending) = runtime.register_pending_image_load_event_with_initiator(
        handle,
        target,
        request_initiator_type,
        initiator,
        delays_load,
        environment_update,
    ) else {
        if let Some(pending) = runtime
            .pending_image_load_event(handle)
            .or(pending_before_registration)
            .filter(|pending| runtime.pending_image_load_event_is_current(handle, pending))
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
    if trigger == ImageLoadQueueTrigger::LazyReveal {
        run_image_update(scope, runtime_ptr, handle, pending.id(), trigger);
        return;
    }
    if (!image_uses_lazy_loading(runtime, handle) || runtime.dom_host().is_connected(handle))
        && let Some(request_key) = synchronous_available_image_request(runtime, handle)
            .filter(|key| !runtime.has_scanned_image_preload_for_pending_request(&pending, key))
    {
        let request_allowed = url::Url::parse(request_key.url())
            .is_ok_and(|url| image_request_is_allowed(scope, runtime, handle, &url));
        if runtime.prepare_pending_image_load_request_if_matches(handle, pending.id(), request_key)
        {
            let followup = if request_allowed {
                runtime.complete_pending_image_load_reused_resource_if_matches(handle, pending.id())
            } else {
                runtime
                    .complete_pending_image_load_local_result_if_matches(handle, pending.id(), None)
                    .followup()
            };
            queue_image_load_terminal_followup_if_ready(
                runtime_ptr,
                handle,
                pending.id(),
                followup,
            );
            let _ = runtime.process_image_decode_requests_for_element(scope, handle);
            return;
        }
    }
    queue_image_update_microtask(scope, runtime_ptr, handle, pending.id(), trigger);
}

fn synchronous_available_image_request(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<ImageRequestKey> {
    let element = runtime.dom_host().node(handle)?.as_element()?;
    // The synchronous available-image path precedes responsive source selection.
    if !element.is_html_element("img")
        || element.attribute("srcset").is_some()
        || runtime
            .dom_host()
            .parent_node(handle)
            .is_some_and(|parent| runtime.dom_host().is_html_element_named(parent, "picture"))
    {
        return None;
    }
    let request = image_selected_request_key(runtime, handle)?;
    runtime
        .has_ready_image_request(handle, &request)
        .then_some(request)
}

fn can_use_available_lazy_image(
    runtime: &PageScriptHost,
    handle: DomHandle,
    request: Option<&ImageRequestKey>,
) -> bool {
    runtime.dom_host().is_connected(handle)
        && request.is_some_and(|key| runtime.has_ready_image_request(handle, key))
}

fn image_request_is_allowed(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: &mut PageScriptHost,
    handle: DomHandle,
    request_url: &url::Url,
) -> bool {
    if runtime.embedded_image_resource(handle).is_some() {
        return runtime.embedded_image_resource_csp_allowed(scope, handle, request_url);
    }
    !runtime
        .check_element_subresource_csp(
            scope,
            handle,
            request_url,
            DocumentSubresourceCspKind::Image,
        )
        .blocks_request()
}

fn queue_image_update_microtask(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    sequence: ImageLoadEventId,
    trigger: ImageLoadQueueTrigger,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    let Some(pending) = runtime
        .pending_image_load_event(handle)
        .filter(|pending| pending.id() == sequence)
    else {
        return;
    };
    let dispatch_scope = pending.target().dispatch_scope();
    // Child Documents share the Page's microtask checkpoints. They may still
    // be bootstrapping when this update is queued. The pending request keeps
    // its Document identity and run_image_update validates it before fetching.
    let context = if matches!(dispatch_scope, OwnerDispatchScope::Child(_))
        && context_host_ptr_from_global_bridge(scope) == Some(runtime_ptr)
    {
        scope.get_current_context()
    } else {
        let Some((_, context)) = runtime
            .current_window_execution_context_owner(dispatch_scope)
            .and_then(|owner| runtime.window_execution_context(scope, owner, dispatch_scope))
        else {
            let _ = runtime.cancel_pending_image_load_event_if_matches(handle, sequence);
            return;
        };
        context
    };
    let scope = &mut v8::ContextScope::new(scope, context);
    let data = v8::Array::new(scope, 3);
    let _ = data.set_index(
        scope,
        IMAGE_UPDATE_HANDLE_INDEX,
        v8::BigInt::new_from_u64(scope, handle.index() as u64).into(),
    );
    let _ = data.set_index(
        scope,
        IMAGE_UPDATE_ID_INDEX,
        v8::BigInt::new_from_u64(scope, sequence.get()).into(),
    );
    let _ = data.set_index(
        scope,
        IMAGE_UPDATE_TRIGGER_INDEX,
        v8::Integer::new_from_unsigned(scope, trigger as u32).into(),
    );
    let Some(callback) = v8::Function::builder(queued_image_update_microtask_callback)
        .data(data.into())
        .build(scope)
    else {
        let _ = unsafe { &mut *runtime_ptr }
            .cancel_pending_image_load_event_if_matches(handle, sequence);
        return;
    };
    scope.enqueue_microtask(callback);
}

fn queued_image_update_microtask_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(runtime_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let Some((handle, sequence, trigger)) =
        image_update_target_from_callback_data(scope, args.data())
    else {
        return;
    };
    run_image_update(scope, runtime_ptr, handle, sequence, trigger);
}

fn run_image_update(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    sequence: ImageLoadEventId,
    trigger: ImageLoadQueueTrigger,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    let Some(pending) = runtime
        .pending_image_load_event(handle)
        .filter(|pending| pending.id() == sequence)
    else {
        return;
    };
    if !runtime.pending_image_load_event_is_current(handle, &pending)
        || (pending.is_environment_update()
            && !runtime.document_is_fully_active(pending.owner_document_handle()))
    {
        let _ = runtime.cancel_pending_image_load_event_if_matches(handle, sequence);
        return;
    }
    let selecting_source = pending.awaits_source_selection();
    let request_key = if selecting_source {
        // Read the frame size at selection time, after synchronous mutations.
        // A hidden frame keeps its zero viewport. If the parent cannot be
        // refreshed, use the last published size for this update.
        if let Some(frame) = runtime.realtime_responsive_image_frame(handle, pending.target())
            && let Some(parent) = runtime.layout_document_for_source(frame)
        {
            let _ = runtime.ensure_observable_document_layout(parent);
        }
        select_image_request_key(runtime, handle)
    } else if pending.is_deferred() && trigger == ImageLoadQueueTrigger::LazyReveal {
        let deferred = runtime.resume_deferred_image_load(handle, sequence);
        // The first published box can change a sizes=auto candidate. Other
        // deferred URLs stay resolved against the base at source selection.
        published_auto_source(runtime, pending.owner_document_handle(), handle)
            .map(|selected| request_key_for_source(runtime, handle, selected))
            .or(deferred)
    } else {
        return;
    };

    // A missing source completes the update before lazy loading can defer a fetch.
    let Some(request_key) = request_key else {
        if !pending.is_environment_update() && connected_empty_src_without_srcset(runtime, handle) {
            let followup = runtime
                .complete_pending_image_load_local_result_if_matches(handle, sequence, None)
                .followup();
            queue_image_load_terminal_followup_if_ready(runtime_ptr, handle, sequence, followup);
        } else {
            let _ = runtime.cancel_pending_image_load_event_if_matches(handle, sequence);
        }
        let _ = runtime.process_image_decode_requests_for_element(scope, handle);
        return;
    };
    let request_url = url::Url::parse(request_key.url()).map_err(|error| error.to_string());
    if pending.is_environment_update()
        && (request_url.is_err() || runtime.current_image_request(handle) == Some(&request_key))
    {
        let _ = runtime.cancel_pending_image_load_event_if_matches(handle, sequence);
        return;
    }
    if selecting_source {
        if image_uses_lazy_loading(runtime, handle) {
            if trigger != ImageLoadQueueTrigger::LazyReveal
                && !can_use_available_lazy_image(runtime, handle, Some(&request_key))
            {
                runtime.defer_pending_image_load(handle, sequence, request_key);
                let _ = runtime.process_image_decode_requests_for_element(scope, handle);
                return;
            }
        } else if trigger != ImageLoadQueueTrigger::Environment {
            runtime.ensure_pending_image_load_delay(handle, sequence);
        }
    }
    if !runtime.prepare_pending_image_load_request_if_matches(handle, sequence, request_key.clone())
    {
        return;
    }
    // Cached pixels must pass the requesting element's current Document policy
    // before they can satisfy its load or decode work.
    let blocked_by_csp = request_url
        .as_ref()
        .is_ok_and(|request_url| !image_request_is_allowed(scope, runtime, handle, request_url));
    let terminated = moli_v8_util::js::is_stopping(scope);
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

    if request_key.navigation_destination().is_none()
        && runtime.image_resource_is_ready(handle)
        && !runtime.has_scanned_image_preload_for_element(handle)
    {
        let followup =
            runtime.complete_pending_image_load_reused_resource_if_matches(handle, sequence);
        queue_image_load_terminal_followup_if_ready(runtime_ptr, handle, sequence, followup);
        let _ = runtime.process_image_decode_requests_for_element(scope, handle);
        return;
    }

    let start = request_url.and_then(|request_url| {
        crate::network_host::start_image_element_resource_fetch(
            scope,
            runtime,
            handle,
            sequence,
            request_url,
        )
    });
    match start {
        Ok(crate::network_host::ImageElementResourceFetchStart::Pending) => {}
        Ok(crate::network_host::ImageElementResourceFetchStart::PolicySkipped) => {
            if request_key.navigation_destination().is_some() {
                let _ = runtime.cancel_pending_image_load_event_if_matches(handle, sequence);
                return;
            }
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
            queue_image_load_terminal_followup_if_ready(
                runtime_ptr,
                handle,
                sequence,
                completion.followup(),
            );
        }
        Err(error) => {
            tracing::debug!(
                image = handle.index(),
                sequence = sequence.get(),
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

fn image_update_target_from_callback_data(
    scope: &mut v8::PinScope<'_, '_>,
    data: v8::Local<'_, v8::Value>,
) -> Option<(DomHandle, ImageLoadEventId, ImageLoadQueueTrigger)> {
    let data = v8::Local::<v8::Array>::try_from(data).ok()?;
    let handle = data.get_index(scope, IMAGE_UPDATE_HANDLE_INDEX)?;
    let handle = v8::Local::<v8::BigInt>::try_from(handle).ok()?;
    let (handle, handle_lossless) = handle.u64_value();
    let sequence = data.get_index(scope, IMAGE_UPDATE_ID_INDEX)?;
    let sequence = v8::Local::<v8::BigInt>::try_from(sequence).ok()?;
    let (sequence, sequence_lossless) = sequence.u64_value();
    let trigger = data
        .get_index(scope, IMAGE_UPDATE_TRIGGER_INDEX)?
        .uint32_value(scope)
        .and_then(|value| match value {
            0 => Some(ImageLoadQueueTrigger::SourceOrInsertion),
            1 => Some(ImageLoadQueueTrigger::LazyReveal),
            2 => Some(ImageLoadQueueTrigger::Environment),
            _ => None,
        })?;
    (handle_lossless && sequence_lossless).then(|| {
        (
            DomHandle::new(handle as usize),
            ImageLoadEventId::new(sequence),
            trigger,
        )
    })
}

#[cfg(any(test, feature = "devtools"))]
pub(crate) fn image_selected_source(runtime: &PageScriptHost, handle: DomHandle) -> Option<String> {
    image_selected_source_candidate(runtime, handle).map(|candidate| candidate.url)
}

#[derive(Clone, Debug, PartialEq)]
struct SelectedImageSource {
    auto_sized: bool,
    url: String,
    density: f64,
}

// Layout can ask whether an image has a source while Stylo is resolving the
// tree. Collect candidates here, but defer reading sizes and style until the
// loader actually needs a URL and density.
enum ImageSources<'a> {
    Single(String),
    Responsive {
        candidates: Vec<SrcsetCandidate>,
        sizes: Option<&'a str>,
    },
}

fn image_sources(runtime: &PageScriptHost, handle: DomHandle) -> Option<ImageSources<'_>> {
    let element = runtime.dom_host().element(handle)?;
    if element.is_svg_element("image") {
        return element
            .svg_href()
            .map(str::trim)
            .filter(|href| image_source_is_fetchable(href))
            .map(|href| ImageSources::Single(href.to_owned()));
    }
    if let Some((url, _)) = runtime.embedded_image_resource(handle) {
        return Some(ImageSources::Single(url.to_string()));
    }
    if !element.is_html_element("img") {
        return None;
    }
    if let Some(sources) = picture_sources(runtime, handle) {
        return Some(sources);
    }
    let src = element
        .attribute("src")
        .map(str::trim)
        .filter(|src| image_source_is_fetchable(src));
    if let Some(srcset) = element.attribute("srcset") {
        let candidates = srcset_candidates(srcset, src);
        if !candidates.is_empty() {
            return Some(ImageSources::Responsive {
                candidates,
                sizes: element.attribute("sizes"),
            });
        }
    }
    src.map(|src| ImageSources::Single(src.to_owned()))
}

fn picture_sources(runtime: &PageScriptHost, handle: DomHandle) -> Option<ImageSources<'_>> {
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
            // An empty HTML hint leaves the format unconstrained. Nonempty
            // hints use the same MIME parser and codec capabilities as preload.
            && !type_hint.chars().all(|ch| matches!(ch, '\t' | '\n' | '\x0c' | '\r' | ' '))
            && !moli_web_mime::mime_essence(type_hint)
                .is_some_and(|essence| moli_image::supports_image_mime_essence(&essence))
        {
            continue;
        }
        if let Some(srcset) = source.attribute("srcset") {
            let candidates = srcset_candidates(srcset, None);
            if !candidates.is_empty() {
                return Some(ImageSources::Responsive {
                    candidates,
                    sizes: source
                        .attribute("sizes")
                        .or_else(|| image_element.attribute("sizes")),
                });
            }
        }
    }
    None
}

fn image_selected_source_candidate(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<SelectedImageSource> {
    match image_sources(runtime, handle)? {
        ImageSources::Single(url) => Some(SelectedImageSource {
            url,
            density: 1.0,
            auto_sized: false,
        }),
        ImageSources::Responsive { candidates, sizes } => {
            let base = std::cell::LazyCell::new(|| image_source_base_url(runtime, handle));
            let preload_context = std::cell::LazyCell::new(|| {
                let owner = runtime.owner_dispatch_scope_for_node(handle)?;
                let loader = runtime.document_resource_loader_for_dispatch_scope(owner)?;
                let element = runtime.dom_host().element(handle)?;
                let (mode, credentials) = crate::network_host::cross_origin_request_modes(element);
                Some((loader, mode, credentials))
            });
            select_candidate(
                candidates,
                sizes,
                || runtime.image_auto_source_size(handle),
                image_allows_auto_sizes(runtime, handle),
                image_selection_viewport(runtime, handle),
                |candidate| {
                    let Ok(url) = base.join(&candidate.url) else {
                        return false;
                    };
                    if url.scheme() == "data"
                        || preload_context
                            .as_ref()
                            .is_some_and(|(loader, mode, credentials)| {
                                loader.has_ready_image_preload(&url, *mode, *credentials)
                            })
                    {
                        return true;
                    }
                    let source = SelectedImageSource {
                        url: url.into(),
                        ..*candidate
                    };
                    let key = request_key_for_source(runtime, handle, source);
                    runtime.has_ready_image_request(handle, &key)
                },
            )
        }
    }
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
    selected.url = image_source_base_url(runtime, handle)
        .join(&source)
        .map(|url| url.to_string())
        .unwrap_or(source);
    Some(selected)
}

fn image_source_base_url(runtime: &PageScriptHost, handle: DomHandle) -> url::Url {
    runtime
        .dom_host()
        .owner_document_handle(handle)
        .map(|document| runtime.document_base_url_for_handle(document))
        .unwrap_or_else(|| runtime.document_url().clone())
}

enum ImageSelection {
    Complete(Option<ImageRequestKey>),
    Pending,
}

fn image_selection(runtime: &PageScriptHost, handle: DomHandle) -> ImageSelection {
    if let Some(pending) = runtime.pending_image_load_event(handle)
        && runtime.pending_image_load_event_is_current(handle, &pending)
        && (pending.is_deferred() || pending.request_key().is_some())
    {
        return ImageSelection::Complete(pending.request_key().cloned());
    }
    if runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| element.is_html_element("img") && element.image_load_dispatched())
    {
        return ImageSelection::Complete(runtime.current_image_request(handle).cloned());
    }
    ImageSelection::Pending
}

pub(crate) fn image_has_request_source(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    match image_selection(runtime, handle) {
        ImageSelection::Complete(request) => request.is_some(),
        ImageSelection::Pending => image_sources(runtime, handle).is_some(),
    }
}

pub(crate) fn image_selected_request_key(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<ImageRequestKey> {
    match image_selection(runtime, handle) {
        ImageSelection::Complete(request) => request,
        ImageSelection::Pending => select_image_request_key(runtime, handle),
    }
}

fn select_image_request_key(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<ImageRequestKey> {
    let selected = image_selected_resource(runtime, handle)?;
    Some(request_key_for_source(runtime, handle, selected))
}

fn request_key_for_source(
    runtime: &PageScriptHost,
    handle: DomHandle,
    selected: SelectedImageSource,
) -> ImageRequestKey {
    let navigation_destination = runtime
        .embedded_image_resource(handle)
        .map(|(_, kind)| kind);
    let cors_mode = if navigation_destination.is_some() {
        ImageRequestCorsMode::NoCors
    } else {
        ImageRequestCorsMode::from_cross_origin_attribute(
            runtime
                .dom_host()
                .node(handle)
                .and_then(Node::as_element)
                .and_then(|element| element.attribute_ns("", "crossorigin")),
        )
    };
    let key = ImageRequestKey::with_density(selected.url, cors_mode, selected.density);
    match navigation_destination {
        Some(kind) => key.with_navigation_destination(kind),
        None => key,
    }
}

#[derive(Default)]
pub(crate) enum ImageAttributeMutationPlan {
    #[default]
    None,
    Reload(Vec<DomHandle>),
    LoadingBecameEager(DomHandle),
    InputImage {
        element: DomHandle,
        source_was_set: bool,
    },
}

pub(crate) fn plan_image_attribute_mutation(
    runtime: &PageScriptHost,
    handle: DomHandle,
    name: &str,
    next_value: Option<&str>,
) -> ImageAttributeMutationPlan {
    let Some(element) = runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .filter(|element| {
            element.is_html_element("img")
                || element.is_svg_element("image")
                || element.is_html_element("source")
                || element.is_html_input()
        })
    else {
        return ImageAttributeMutationPlan::default();
    };
    let Some(name) = runtime.dom_host().normalized_attribute_name(handle, name) else {
        return ImageAttributeMutationPlan::default();
    };
    let attribute = element
        .attributes()
        .iter()
        .find(|attribute| attribute.name_matches(&name));
    let (namespace, local_name) = match attribute {
        Some(attribute) => (
            Some(attribute.namespace()).filter(|namespace| !namespace.is_empty()),
            attribute.local_name(),
        ),
        None => (None, name.as_str()),
    };
    plan_image_attribute_ns_mutation(runtime, handle, namespace, local_name, next_value)
}

pub(crate) fn plan_image_attribute_ns_mutation(
    runtime: &PageScriptHost,
    handle: DomHandle,
    namespace: Option<&str>,
    local_name: &str,
    next_value: Option<&str>,
) -> ImageAttributeMutationPlan {
    let Some(node) = runtime.dom_host().node(handle) else {
        return ImageAttributeMutationPlan::default();
    };
    let Some(element) = node.as_element() else {
        return ImageAttributeMutationPlan::default();
    };
    let namespace = namespace.unwrap_or_default();
    let changes_cross_origin = namespace.is_empty()
        && local_name == "crossorigin"
        && ImageRequestCorsMode::from_cross_origin_attribute(
            element.attribute_ns("", "crossorigin"),
        ) != ImageRequestCorsMode::from_cross_origin_attribute(next_value);
    if element.is_svg_element("image") {
        let changes_href = local_name == "href" && (namespace.is_empty() || namespace == XLINK_NS);
        return ImageAttributeMutationPlan::Reload(
            (changes_href || changes_cross_origin)
                .then_some(handle)
                .into_iter()
                .collect(),
        );
    }
    if !namespace.is_empty() {
        return ImageAttributeMutationPlan::default();
    }
    if element.is_html_input() && matches!(local_name, "src" | "type") {
        return ImageAttributeMutationPlan::InputImage {
            element: handle,
            source_was_set: local_name == "src",
        };
    }
    if element.is_html_element("img") {
        if local_name == "loading"
            && !is_lazy_loading_attribute(next_value)
            && image_uses_lazy_loading(runtime, handle)
        {
            return ImageAttributeMutationPlan::LoadingBecameEager(handle);
        }
        let changes_referrer_policy = local_name == "referrerpolicy"
            && canonical_referrer_policy_value(
                element
                    .attribute_ns("", "referrerpolicy")
                    .unwrap_or_default(),
            ) != canonical_referrer_policy_value(next_value.unwrap_or_default());
        let reloads_image = matches!(local_name, "src" | "srcset" | "sizes")
            || ((changes_cross_origin || changes_referrer_policy)
                && runtime.image_source_selection_started(handle));
        return ImageAttributeMutationPlan::Reload(
            reloads_image.then_some(handle).into_iter().collect(),
        );
    }
    if !element.is_html_element("source")
        || !matches!(
            local_name,
            "srcset" | "sizes" | "media" | "type" | "width" | "height"
        )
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
            queue_image_load_event_for_loading_change(scope, runtime_ptr, handle);
            return;
        }
        ImageAttributeMutationPlan::InputImage {
            element,
            source_was_set,
        } => {
            crate::network_host::update_input_image(
                scope,
                runtime_ptr,
                element,
                source_was_set,
                SubresourceRequestInitiatorType::Script,
            );
            return;
        }
    };
    apply_image_relevant_mutations(
        scope,
        runtime_ptr,
        &targets,
        SubresourceRequestInitiatorType::Script,
    );
}

pub(crate) fn apply_image_relevant_mutations(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    targets: &[DomHandle],
    request_initiator_type: SubresourceRequestInitiatorType,
) {
    {
        let runtime = unsafe { &mut *runtime_ptr };
        for &target in targets {
            let selected_request = select_image_request_key(runtime, target);
            let keeps_pending_request =
                runtime.pending_image_request_matches_selection(target, selected_request.as_ref());
            if !keeps_pending_request {
                reset_image_load_dispatch(runtime, target);
            }
        }
    }
    for &target in targets {
        queue_image_load_event_if_needed_with_initiator(
            scope,
            runtime_ptr,
            target,
            request_initiator_type,
        );
    }
}

pub(crate) fn reset_image_load_dispatch(runtime: &mut PageScriptHost, handle: DomHandle) {
    let _ = runtime.cancel_pending_image_load_event(handle);
    runtime.reset_image_resource(handle, select_image_request_key(runtime, handle).is_some());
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

fn record_image_resource_performance_entry_for_pending(
    scope: &mut v8::PinScope<'_, '_>,
    pending: &crate::native_bridge::PendingImageLoadEvent,
) {
    let Some(request_key) = pending.request_key() else {
        return;
    };
    crate::context_bootstrap::record_resource_performance_entry(
        scope,
        crate::context_bootstrap::ResourcePerformanceEntry::without_network_result(
            request_key.url(),
            pending.resource_timing_initiator_type(),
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
    if image_uses_lazy_loading(runtime, handle) && !runtime.dom_host().is_connected(handle) {
        let pending =
            runtime.take_pending_image_load_event_task_for_exact_target(task_id, target, kind)?;
        let _ = runtime.process_pending_image_decode_requests(scope);
        let _ = runtime.settle_pending_image_load_event(pending, true);
        return Some(PageImageLoadEventTargetEffect::SettledCurrentOwnerWithoutEvent);
    }
    let pending =
        runtime.take_pending_image_load_event_task_for_exact_target(task_id, target, kind)?;
    let dispatched = dispatch_queued_image_load_event(scope, runtime_ptr, handle, &pending, kind);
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
    pending: &crate::native_bridge::PendingImageLoadEvent,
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
        record_image_resource_performance_entry_for_pending(scope, pending);
    }
    let _ = runtime.process_pending_image_decode_requests(scope);
    let already_dispatched = runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .is_some_and(|element| element.image_load_dispatched());
    if already_dispatched && !pending.is_environment_update() {
        return false;
    }
    mark_image_load_dispatched(runtime, handle);
    // Like Chromium, expose the selected URL even when the environment
    // replacement failed, while keeping that failure silent.
    if pending.is_environment_update() && kind == RendererPageImageLoadEventKind::Error {
        return false;
    }
    if pending
        .request_key()
        .is_some_and(|key| key.navigation_destination().is_some())
    {
        runtime.sync_child_browsing_context_subtree(scope, handle);
    }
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

fn srcset_candidates(srcset: &str, default_src: Option<&str>) -> Vec<SrcsetCandidate> {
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

    candidates
}

fn select_candidate(
    candidates: Vec<SrcsetCandidate>,
    sizes: Option<&str>,
    auto_source_size: impl FnOnce() -> Option<f64>,
    allows_auto_sizes: bool,
    viewport: ImageSelectionViewport,
    available: impl Fn(&SelectedImageSource) -> bool,
) -> Option<SelectedImageSource> {
    let has_width = candidates
        .iter()
        .any(|candidate| candidate.descriptor.width.is_some());
    let mut auto_sized = false;
    let source_size = if has_width {
        source_size_for_sizes_attribute(
            sizes,
            || {
                auto_sized = true;
                auto_source_size()
            },
            allows_auto_sizes,
            &viewport,
        )
    } else {
        0.0
    };
    let mut sources: Vec<_> = candidates
        .into_iter()
        .map(|candidate| {
            let density = match (candidate.descriptor.density, candidate.descriptor.width) {
                (Some(density), _) => density.abs(),
                // Both signs of CSS zero give positive infinite density.
                (None, Some(_)) if source_size == 0.0 => f64::INFINITY,
                (None, Some(width)) => f64::from(width) / source_size,
                (None, None) => 1.0,
            };
            SelectedImageSource {
                url: candidate.url,
                density,
                auto_sized,
            }
        })
        .collect();

    // Keep the first source at each density, including when a later duplicate
    // is already available. Prefer the nearest higher density only if doing
    // so avoids fetching the ordinary DPR match.
    sources.sort_by(|a, b| a.density.total_cmp(&b.density));
    sources.dedup_by(|a, b| a.density == b.density);
    let dpr = viewport
        .size
        .device_pixel_ratio
        .unwrap_or(DEFAULT_WINDOW_SURFACE_PROFILE.device_pixel_ratio);
    let Some(index) = sources.iter().position(|source| source.density >= dpr) else {
        return sources.pop();
    };
    let mut choices = sources.into_iter().skip(index);
    let selected = choices.next()?;
    if choices.len() > 0
        && !available(&selected)
        && let Some(higher) = choices.find(available)
    {
        return Some(higher);
    }
    Some(selected)
}

fn image_source_is_fetchable(source: &str) -> bool {
    !source.is_empty() && source != "undefined"
}

#[derive(Clone)]
struct ImageSelectionViewport {
    media: Rc<DocumentMedia>,
    size: StyleViewport,
    environment: StyloStyleEnvironment,
    quirks_mode: QuirksMode,
}

fn image_selection_viewport(runtime: &PageScriptHost, handle: DomHandle) -> ImageSelectionViewport {
    let document = runtime
        .dom_host()
        .owner_document_handle(handle)
        .unwrap_or_else(|| runtime.document_handle());
    let mut size = crate::native_bridge::element::style_viewport_for_document(runtime, document);
    // Fill only missing dimensions. An inferred child viewport can already carry
    // the parent screen dimensions and DPR even when one axis isn't known yet.
    size.width
        .get_or_insert(DEFAULT_WINDOW_SURFACE_PROFILE.inner_width);
    size.height
        .get_or_insert(DEFAULT_WINDOW_SURFACE_PROFILE.inner_height);
    if size.device_pixel_ratio.is_none() && document != runtime.document_handle() {
        size.device_pixel_ratio = runtime.style_viewport().device_pixel_ratio;
    }
    ImageSelectionViewport {
        media: runtime.document_media(document),
        size,
        environment: runtime.style_environment_for_document(document),
        quirks_mode: runtime
            .dom_host()
            .node(document)
            .and_then(Node::as_document)
            .map_or(QuirksMode::NoQuirks, |node| node.quirks_mode()),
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
    viewport: &ImageSelectionViewport,
) -> f64 {
    let Some(sizes) = sizes else {
        return viewport
            .size
            .width
            .unwrap_or(DEFAULT_WINDOW_SURFACE_PROFILE.inner_width);
    };
    let sizes = viewport.media.source_sizes(sizes, viewport.quirks_mode);
    if allows_auto_sizes && sizes.leading_auto {
        // Measuring the parent can reenter style resolution.
        return auto_source_size().unwrap_or(300.0);
    }
    let device = viewport
        .media
        .device(viewport.size, viewport.environment, viewport.quirks_mode);
    sizes.evaluate(&device)
}

pub(in crate::native_bridge::element) fn auto_source_change(
    runtime: &PageScriptHost,
    document: DomHandle,
    handle: DomHandle,
) -> Option<LazyImageAdmission> {
    let (request, density) = runtime.image_selection(handle)?;
    let selected = published_auto_source(runtime, document, handle)?;
    if selected.url != request.url() {
        return Some(LazyImageAdmission::Reload);
    }
    (selected.density != density).then_some(LazyImageAdmission::Density(selected.density))
}

fn published_auto_source(
    runtime: &PageScriptHost,
    document: DomHandle,
    handle: DomHandle,
) -> Option<SelectedImageSource> {
    let dom = runtime.dom_host();
    let element = dom.element(handle)?;
    // A <picture> can supply its own sizes or inherit it from the <img>.
    // Avoid parsing srcset at each scroll for ordinary lazy images.
    if !dom
        .parent_node(handle)
        .is_some_and(|parent| dom.is_html_element_named(parent, "picture"))
    {
        element.attribute("srcset")?;
        let sizes = element.attribute("sizes")?;
        let mode = dom.node(document)?.as_document()?.quirks_mode();
        if !runtime
            .document_media(document)
            .source_sizes(sizes, mode)
            .leading_auto
        {
            return None;
        }
    }
    runtime.published_image_width(handle)?;
    image_selected_resource(runtime, handle).filter(|source| source.auto_sized)
}

fn image_allows_auto_sizes(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .and_then(|element| element.attribute("loading"))
        .is_some_and(|loading| loading.eq_ignore_ascii_case("lazy"))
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
    runtime
        .current_image_request_url(handle)
        .unwrap_or_default()
        .to_owned()
}

#[cfg(test)]
mod tests {
    fn selected_srcset_candidate(
        srcset: &str,
        default_src: Option<&str>,
        sizes: Option<&str>,
        auto_source_size: impl FnOnce() -> Option<f64>,
        allows_auto_sizes: bool,
        viewport: ImageSelectionViewport,
    ) -> Option<SelectedImageSource> {
        select_candidate(
            srcset_candidates(srcset, default_src),
            sizes,
            auto_source_size,
            allows_auto_sizes,
            viewport,
            |_| false,
        )
    }

    use super::*;

    fn test_viewport(dpr: f64) -> ImageSelectionViewport {
        ImageSelectionViewport {
            media: Rc::default(),
            size: StyleViewport::new(Some(1280.0), Some(720.0)).with_device_pixel_ratio(Some(dpr)),
            environment: StyloStyleEnvironment::default(),
            quirks_mode: QuirksMode::NoQuirks,
        }
    }

    fn select(srcset: &str, sizes: Option<&str>) -> Option<String> {
        selected_srcset_candidate(srcset, None, sizes, || None, false, test_viewport(1.0))
            .map(|candidate| candidate.url)
    }

    #[test]
    fn srcset_invalid_source_lengths_fall_back_to_the_next_size() {
        for sizes in ["5, 10px", "0garbage, 10px"] {
            assert_eq!(
                source_size_for_sizes_attribute(Some(sizes), || None, false, &test_viewport(1.0)),
                10.0,
                "{sizes}"
            );
        }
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
        let high_dpr = test_viewport(2.0);
        for (srcset, viewport, url, density) in [
            ("large.png 99x", test_viewport(1.0), "default.png", 1.0),
            ("large.png 2x", high_dpr, "large.png", 2.0),
            ("normal.png 1x", test_viewport(1.0), "normal.png", 1.0),
            ("normal.png", test_viewport(1.0), "normal.png", 1.0),
            ("small.png 500w", test_viewport(1.0), "small.png", 0.5),
            ("broken.png 0w", test_viewport(1.0), "default.png", 1.0),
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
                test_viewport(1.0),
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
                test_viewport(1.0),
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
                test_viewport(1.0),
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
                test_viewport(1.0),
            )
            .map(|candidate| candidate.url)
            .as_deref(),
            Some("large.png")
        );
    }

    #[test]
    fn srcset_selection_uses_the_live_device_pixel_ratio() {
        let high_dpr = test_viewport(2.0);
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
    fn srcset_sizes_reselects_for_live_viewport_density_and_auto_eligibility() {
        let mut viewport = test_viewport(1.0);
        let text = "auto, (width < 500px) 100px, 50vw";
        let pick = |view: &ImageSelectionViewport, sizes, auto| {
            selected_srcset_candidate(
                "small 200w, large 800w",
                None,
                Some(sizes),
                || {
                    // Auto can trigger another sizes evaluation during layout.
                    assert_eq!(
                        source_size_for_sizes_attribute(Some("25px"), || None, false, view),
                        25.0
                    );
                    Some(100.0)
                },
                auto,
                view.clone(),
            )
            .unwrap()
            .url
        };
        assert_eq!(pick(&viewport, text, false), "large");
        assert_eq!(pick(&viewport, text, true), "small");
        assert_eq!(pick(&viewport, "150px", false), "small");
        let syntax = viewport.media.source_sizes(text, viewport.quirks_mode);
        viewport.size.width = Some(400.0);
        assert_eq!(pick(&viewport, text, false), "small");
        viewport.size.device_pixel_ratio = Some(3.0);
        assert_eq!(pick(&viewport, text, false), "large");
        assert!(Rc::ptr_eq(
            &syntax,
            &viewport.media.source_sizes(text, viewport.quirks_mode)
        ));
    }

    #[test]
    fn srcset_sizes_evaluate_media_conditions_nested_functions_and_invalid_entries() {
        let size = |text, dpr| {
            source_size_for_sizes_attribute(
                Some(text),
                || panic!("unexpected auto measurement"),
                false,
                &test_viewport(dpr),
            )
        };
        assert_eq!(
            size("(max-width: 1300px) min(120px, 10vw), 25vw", 1.0),
            120.0
        );
        assert_eq!(
            size("(min-width: 1400px) 10px, calc(50vw - 2em)", 1.0),
            608.0
        );
        assert_eq!(size("(resolution >= 2dppx) 20vh, 40vw", 2.0), 144.0);
        assert_eq!(size("bad, -12px, 1in", 1.0), 96.0);
        for invalid in ["5", "0garbage", "5%", "20 px"] {
            assert_eq!(size(invalid, 1.0), 1280.0, "{invalid}");
        }
    }

    #[test]
    fn srcset_zero_lengths_keep_positive_density_and_valid_request_keys() {
        for sizes in ["0", "-0", "+0", "-0px", "-0e-0px", "-0vw", "-0vh"] {
            let selected = selected_srcset_candidate(
                "image.png 256w",
                None,
                Some(sizes),
                || None,
                false,
                test_viewport(1.0),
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
    fn srcset_auto_size_requires_the_whole_leading_css_identifier() {
        for sizes in ["autofoo, 1px", "auto 1px, 1px", "auto() 1px, 1px"] {
            assert_eq!(
                source_size_for_sizes_attribute(
                    Some(sizes),
                    || Some(100.0),
                    true,
                    &test_viewport(1.0),
                ),
                1.0,
                "{sizes}"
            );
        }
        assert_eq!(
            source_size_for_sizes_attribute(
                Some("/**/ AUTO /**/, 1px"),
                || Some(100.0),
                true,
                &test_viewport(1.0),
            ),
            100.0
        );
    }

    #[test]
    fn srcset_zero_source_size_produces_infinite_density() {
        let selected = selected_srcset_candidate(
            "image.png 256w",
            None,
            Some("0px"),
            || None,
            false,
            test_viewport(1.0),
        )
        .expect("a responsive image candidate");

        assert_eq!(selected.url, "image.png");
        assert!(selected.density.is_infinite());
    }
}
