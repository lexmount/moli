use super::super::geometry::read_bounding_client_rect;
use super::super::url_attributes::parsed_url_attribute_value;
use super::super::{
    canonical_cross_origin_getter, canonical_loading_value, canonical_preload_value,
    construct_simple_event, dispatch_public_event, has_reflected_attribute,
    html_element_getter_receiver, html_element_setter_receiver, html_media_element_getter_receiver,
    html_media_element_setter_receiver, property_dom_string_value, property_usv_string_value,
    remove_reflected_attribute, resolve_url_like_attribute, set_reflected_attribute,
    set_reflected_boolean_attribute, should_block_dangling_markup_subresource,
};
use crate::document_runtime::{DocumentSubresourceCspKind, DomHandle};
use crate::dom::native::{Element, Node};
use crate::native_bridge::{
    MediaLoadSequenceId, PageScriptHost, PendingMediaCanPlayFollowup,
    PendingMediaLoadTerminalFollowup, SelectedMediaSource,
};
use crate::util::v8_string;
use anyhow::Context;

pub(in crate::native_bridge::element) fn media_disable_remote_playback_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_boolean_attribute_getter(scope, args.this(), "disableremoteplayback", rv);
}

pub(in crate::native_bridge::element) fn media_disable_remote_playback_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_boolean_attribute_setter(scope, args, rv, "disableremoteplayback");
}

pub(in crate::native_bridge) fn media_autoplay_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_boolean_attribute_getter(scope, args.this(), "autoplay", rv);
}

pub(in crate::native_bridge) fn media_src_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = html_media_element_getter_receiver(scope, args.this(), "src")
    else {
        rv.set_null();
        return;
    };
    let value = resolve_url_like_attribute(unsafe { &*runtime_ptr }, handle, "src");
    let Some(value) = v8_string(scope, &value) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

pub(in crate::native_bridge) fn media_src_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = html_media_element_setter_receiver(scope, args.this(), "src")
    else {
        rv.set_undefined();
        return;
    };
    let Some(value) = property_usv_string_value(scope, args.get(0), "HTMLMediaElement", "src")
    else {
        return;
    };
    set_media_selection_attribute(scope, runtime_ptr, handle, "src", &value);
    rv.set_undefined();
}

fn set_media_selection_attribute(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    name: &str,
    value: &str,
) {
    let unchanged = unsafe { &*runtime_ptr }
        .dom_host()
        .dom()
        .element(handle)
        .and_then(|element| element.attribute(name))
        == Some(value);
    set_reflected_attribute(scope, runtime_ptr, handle, name, value);
    // Changed values already trigger selection through the attribute mutation hook.
    if unchanged {
        queue_media_load_if_source_or_loading_change(scope, runtime_ptr, handle, name);
    }
}

pub(in crate::native_bridge) fn media_current_src_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_media_element_getter_receiver(scope, args.this(), "currentSrc")
    else {
        return;
    };
    let value = unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .and_then(Node::as_element)
        .map(Element::media_current_src)
        .unwrap_or_default();
    if let Some(value) = v8_string(scope, value) {
        rv.set(value.into());
    }
}

pub(in crate::native_bridge) fn media_cross_origin_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_media_element_getter_receiver(scope, args.this(), "crossOrigin")
    else {
        rv.set_null();
        return;
    };
    canonical_cross_origin_getter(scope, unsafe { &*runtime_ptr }, handle, rv);
}

pub(in crate::native_bridge) fn media_cross_origin_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_media_element_setter_receiver(scope, args.this(), "crossOrigin")
    else {
        rv.set_undefined();
        return;
    };
    let value = args.get(0);
    if value.is_null() || value.is_undefined() {
        remove_reflected_attribute(scope, runtime_ptr, handle, "crossorigin");
        rv.set_undefined();
        return;
    }
    let Some(value) = property_dom_string_value(scope, value, "HTMLMediaElement", "crossOrigin")
    else {
        return;
    };
    set_reflected_attribute(scope, runtime_ptr, handle, "crossorigin", &value);
    rv.set_undefined();
}

fn media_loading_hint<'a>(
    runtime: &'a PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    name: &str,
) -> &'a str {
    runtime
        .dom_host()
        .dom()
        .element(handle)
        .and_then(|element| element.attribute(name))
        .unwrap_or_default()
}

pub(in crate::native_bridge) fn media_loading_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_media_element_getter_receiver(scope, args.this(), "loading")
    else {
        rv.set_null();
        return;
    };
    let value = media_loading_hint(unsafe { &*runtime_ptr }, handle, "loading");
    let Some(value) = v8_string(scope, canonical_loading_value(value)) else {
        rv.set_null();
        return;
    };
    rv.set(value.into());
}

pub(in crate::native_bridge) fn media_loading_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_media_element_setter_receiver(scope, args.this(), "loading")
    else {
        rv.set_undefined();
        return;
    };
    let Some(value) = property_dom_string_value(scope, args.get(0), "HTMLMediaElement", "loading")
    else {
        return;
    };
    set_media_selection_attribute(scope, runtime_ptr, handle, "loading", &value);
    rv.set_undefined();
}

pub(in crate::native_bridge) fn media_preload_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_media_element_getter_receiver(scope, args.this(), "preload")
    else {
        rv.set_empty_string();
        return;
    };
    let value = media_loading_hint(unsafe { &*runtime_ptr }, handle, "preload");
    if let Some(value) = v8_string(scope, canonical_preload_value(value)) {
        rv.set(value.into());
    } else {
        rv.set_empty_string();
    }
}

pub(in crate::native_bridge) fn media_preload_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) =
        html_media_element_setter_receiver(scope, args.this(), "preload")
    else {
        rv.set_undefined();
        return;
    };
    let Some(value) = property_dom_string_value(scope, args.get(0), "HTMLMediaElement", "preload")
    else {
        return;
    };
    set_reflected_attribute(scope, runtime_ptr, handle, "preload", &value);
    rv.set_undefined();
}

pub(crate) fn queue_media_load_if_needed(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) {
    schedule_media_selection(scope, runtime_ptr, handle, false);
}

pub(crate) fn queue_media_load_for_explicit_request(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) {
    schedule_media_selection(scope, runtime_ptr, handle, true);
}

fn schedule_media_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    explicit: bool,
) {
    unsafe { &mut *runtime_ptr }.reset_media_after_document_move(scope, handle);
    let runtime = unsafe { &mut *runtime_ptr };
    let Some(element) = runtime
        .dom_host()
        .node(handle)
        .and_then(crate::dom::native::Node::as_element)
    else {
        return;
    };
    if (!element.is_html_element("audio") && !element.is_html_element("video"))
        || element.media_ready_state() > 0
    {
        return;
    }
    if let Some(pending) = runtime.pending_media_load_sequence(handle) {
        if pending.preload_deferred()
            || pending.child_sources().is_some_and(|cursor| {
                cursor.can_continue
                    && next_media_source_node(runtime, handle, cursor.before).is_some()
            })
        {
            runtime.schedule_media_selection(scope, handle, explicit);
        }
        return;
    }
    if !explicit && !element.has_attribute_ns("", "src") && !has_media_source_child(runtime, handle)
    {
        return;
    }
    if !explicit
        && element
            .attribute("loading")
            .is_some_and(|value| value.eq_ignore_ascii_case("lazy"))
    {
        // Candidate discovery belongs to the mutation owner. Resource selection
        // still waits for stable state before observing the source or fetching.
        register_lazy_media_load_candidate_if_media(runtime, handle);
    }
    let _ = runtime.set_media_network_state(handle, 3);
    runtime.schedule_media_selection(scope, handle, explicit);
}

pub(crate) fn apply_media_resource_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    explicit: bool,
) {
    queue_media_load(
        scope,
        runtime_ptr,
        handle,
        if explicit {
            MediaLoadTrigger::Explicit
        } else {
            MediaLoadTrigger::Automatic
        },
    );
}

fn queue_media_load(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    trigger: MediaLoadTrigger,
) {
    unsafe { &mut *runtime_ptr }.reset_media_after_document_move(scope, handle);
    let runtime = unsafe { &mut *runtime_ptr };
    let current_owner_document = runtime
        .dom_host()
        .node(handle)
        .and_then(crate::dom::native::Node::owner_document);
    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    if runtime.reset_adopted_video(scope, handle) {
        runtime.dom_host_mut().set_media_current_src(handle, "");
        let _ = runtime.set_media_ready_state(handle, 0);
        let _ = runtime.set_media_network_state(handle, 0);
    }
    if runtime
        .pending_media_load_sequence(handle)
        .is_some_and(|pending| current_owner_document != Some(pending.owner_document_handle()))
    {
        // Chromium restarts media selection after DidMoveToNewDocument. Retire
        // the old document's exact delay before accepting the new owner below;
        // the queued callback remains harmless because the new sequence gets a
        // different id.
        let _ = runtime.cancel_pending_media_load_sequence(handle);
        runtime.dom_host_mut().set_media_current_src(handle, "");
        let _ = runtime.set_media_ready_state(handle, 0);
        let _ = runtime.set_media_network_state(handle, 0);
    }
    let Some(element) = runtime
        .dom_host()
        .node(handle)
        .and_then(crate::dom::native::Node::as_element)
    else {
        return;
    };
    if !element.is_html_element("audio") && !element.is_html_element("video") {
        return;
    }
    if element.media_ready_state() > 0 {
        return;
    }
    if let Some(pending) = runtime.pending_media_load_sequence(handle) {
        if !pending.preload_deferred() {
            continue_media_source_selection(scope, runtime_ptr, handle, pending.id(), trigger);
            return;
        }
        match media_load_deferral(runtime, handle, trigger) {
            Some(MediaLoadDeferral::Lazy) => runtime.register_lazy_media_load_candidate(handle),
            Some(MediaLoadDeferral::PreloadNone) => {}
            None => {
                if let Some((sequence, source)) =
                    runtime.resume_deferred_media_load(handle, pending.id())
                {
                    runtime.remove_lazy_media_load_candidate(handle);
                    let _ = runtime.set_media_network_state(handle, 2);
                    super::queue_media_selection_text_track_loads(
                        scope,
                        runtime_ptr,
                        handle,
                        sequence,
                    );
                    start_media_request(scope, runtime_ptr, handle, sequence, Some(source));
                }
            }
        }
        return;
    }
    let has_src = element.has_attribute_ns("", "src");
    let use_child_sources = !has_src && has_media_source_child(runtime, handle);
    if !has_src && !use_child_sources {
        let _ = runtime.set_media_network_state(handle, 0);
        return;
    }
    let deferral = media_load_deferral(runtime, handle, trigger);
    let selected_source = if !use_child_sources || deferral == Some(MediaLoadDeferral::Lazy) {
        selected_media_source(runtime, handle)
    } else {
        None
    };
    if let Some(selected_source) = &selected_source {
        runtime
            .dom_host_mut()
            .set_media_current_src(handle, selected_source.request_url.as_str());
    }
    if deferral == Some(MediaLoadDeferral::Lazy) && selected_source.is_some() {
        register_lazy_media_load_candidate_if_media(runtime, handle);
        let _ = runtime.set_media_ready_state(handle, 0);
        let _ = runtime.set_media_network_state(handle, 1);
        return;
    }
    let Some(sequence) = begin_media_load(scope, runtime_ptr, handle, use_child_sources) else {
        return;
    };
    if use_child_sources {
        continue_media_source_selection(scope, runtime_ptr, handle, sequence, trigger);
    } else {
        match (deferral, selected_source) {
            (Some(MediaLoadDeferral::PreloadNone), Some(source)) => {
                defer_media_request(scope, runtime_ptr, handle, sequence, source);
            }
            (_, source) => start_media_request(scope, runtime_ptr, handle, sequence, source),
        }
    }
}

pub(crate) fn queue_media_load_if_source_or_loading_change(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    attribute_name: &str,
) {
    if !attribute_name.eq_ignore_ascii_case("src")
        && !attribute_name.eq_ignore_ascii_case("loading")
        && !attribute_name.eq_ignore_ascii_case("preload")
        && !attribute_name.eq_ignore_ascii_case("autoplay")
    {
        return;
    }
    let runtime = unsafe { &mut *runtime_ptr };
    if !runtime.dom_host().is_html_element_named(handle, "audio")
        && !runtime.dom_host().is_html_element_named(handle, "video")
    {
        return;
    }
    if attribute_name.eq_ignore_ascii_case("src") {
        // An already scheduled selection observes the removal at stable state.
        if !has_reflected_attribute(runtime, handle, "src") {
            return;
        }
        runtime.reset_media_element_for_load(scope, handle);
    }
    queue_media_load_if_needed(scope, runtime_ptr, handle);
}

pub(crate) fn queue_revealed_lazy_media_loads(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
) {
    let candidates = unsafe { &*runtime_ptr }.lazy_media_load_candidates();
    let mut stale = Vec::new();
    let mut handles = Vec::new();
    {
        let runtime = unsafe { &*runtime_ptr };
        for handle in candidates {
            match lazy_media_load_candidate_state(runtime, handle) {
                LazyMediaLoadCandidateState::Stale => stale.push(handle),
                LazyMediaLoadCandidateState::Pending => {}
                LazyMediaLoadCandidateState::Revealed => handles.push(handle),
            }
        }
    }
    {
        let runtime = unsafe { &mut *runtime_ptr };
        for handle in stale.iter().chain(handles.iter()) {
            runtime.remove_lazy_media_load_candidate(*handle);
        }
    }
    for handle in handles {
        queue_media_load(scope, runtime_ptr, handle, MediaLoadTrigger::LazyReveal);
    }
}

pub(crate) fn register_lazy_media_load_candidate_if_media(
    runtime: &mut PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) {
    if runtime
        .dom_host()
        .node(handle)
        .and_then(crate::dom::native::Node::as_element)
        .is_some_and(|element| element.is_html_element("audio") || element.is_html_element("video"))
    {
        runtime.register_lazy_media_load_candidate(handle);
    }
}

enum LazyMediaLoadCandidateState {
    Stale,
    Pending,
    Revealed,
}

fn lazy_media_load_candidate_state(
    runtime: &PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> LazyMediaLoadCandidateState {
    let Some(node) = runtime.dom_host().node(handle) else {
        return LazyMediaLoadCandidateState::Stale;
    };
    if !node.is_connected() {
        return LazyMediaLoadCandidateState::Stale;
    }
    let Some(element) = node.as_element() else {
        return LazyMediaLoadCandidateState::Stale;
    };
    if !element.is_html_element("audio") && !element.is_html_element("video") {
        return LazyMediaLoadCandidateState::Stale;
    }
    if element.media_ready_state() > 0 {
        return LazyMediaLoadCandidateState::Stale;
    }
    if !element
        .attribute("loading")
        .is_some_and(|loading| loading.eq_ignore_ascii_case("lazy"))
        || element.attribute("controls").is_none()
        || (!runtime
            .pending_media_load_sequence(handle)
            .is_some_and(|pending| pending.preload_deferred())
            && selected_media_source(runtime, handle).is_none())
    {
        return LazyMediaLoadCandidateState::Pending;
    }
    if media_is_inside_initial_viewport(runtime, handle) {
        LazyMediaLoadCandidateState::Revealed
    } else {
        LazyMediaLoadCandidateState::Pending
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaLoadTrigger {
    Automatic,
    LazyReveal,
    Explicit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaLoadDeferral {
    Lazy,
    PreloadNone,
}

fn media_load_deferral(
    runtime: &PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    trigger: MediaLoadTrigger,
) -> Option<MediaLoadDeferral> {
    let element = runtime
        .dom_host()
        .node(handle)
        .and_then(crate::dom::native::Node::as_element)
        .filter(|element| element.is_html_element("audio") || element.is_html_element("video"))?;
    if trigger == MediaLoadTrigger::Automatic
        && element
            .attribute("loading")
            .is_some_and(|loading| loading.eq_ignore_ascii_case("lazy"))
    {
        return Some(MediaLoadDeferral::Lazy);
    }
    if trigger != MediaLoadTrigger::Explicit
        && element.attribute("autoplay").is_none()
        && element
            .attribute("preload")
            .is_some_and(|preload| preload.eq_ignore_ascii_case("none"))
    {
        return Some(MediaLoadDeferral::PreloadNone);
    }
    None
}

fn media_is_inside_initial_viewport(
    runtime: &PageScriptHost,
    handle: crate::document_runtime::DomHandle,
) -> bool {
    let Ok(rect) = read_bounding_client_rect(runtime, handle) else {
        return false;
    };
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return false;
    }
    let Some(document) = runtime.layout_document_for_source(handle) else {
        return false;
    };
    let viewport_height = f64::from(runtime.layout_viewport_for_document(document).css_height);
    rect.bottom > 0.0 && rect.top < viewport_height
}

fn begin_media_load(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    use_child_sources: bool,
) -> Option<MediaLoadSequenceId> {
    let runtime = unsafe { &mut *runtime_ptr };
    let pending = runtime.register_pending_media_load_sequence(scope, handle);
    runtime.remove_lazy_media_load_candidate(handle);
    let sequence = pending?.id();
    if use_child_sources {
        runtime.begin_media_source_cursor(handle, sequence);
    }
    super::queue_media_selection_text_track_loads(scope, runtime_ptr, handle, sequence);
    let runtime = unsafe { &mut *runtime_ptr };
    let _ = runtime.set_media_error_code(handle, None);
    let _ = runtime.set_media_ready_state(handle, 0);
    let _ = runtime.set_media_network_state(handle, 2);
    if !queue_media_load_event_phase(
        scope,
        runtime_ptr,
        handle,
        sequence,
        MediaLoadEventPhase::LoadStart,
    ) {
        let _ = unsafe { &mut *runtime_ptr }
            .cancel_pending_media_load_sequence_if_matches(handle, sequence);
        return None;
    }
    Some(sequence)
}

fn start_media_request(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    sequence: MediaLoadSequenceId,
    selected_source: Option<SelectedMediaSource>,
) {
    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    unsafe { &mut *runtime_ptr }.register_video_load(handle, sequence);
    let start = selected_source
        .context("media resource selection found no supported URL")
        .and_then(|selected_source| {
            let request_url = selected_source.request_url;
            if unsafe { &mut *runtime_ptr }
                .check_top_document_subresource_csp(
                    scope,
                    &request_url,
                    DocumentSubresourceCspKind::Media,
                )
                .blocks_request()
            {
                unsafe { &mut *runtime_ptr }.stop_media_source_selection(handle, sequence);
                return Ok(crate::network_host::MediaElementResourceFetchStart::Local {
                    successful: false,
                });
            }
            if should_block_dangling_markup_subresource(
                &request_url,
                &selected_source.original_input,
            ) {
                unsafe { &mut *runtime_ptr }.stop_media_source_selection(handle, sequence);
                return Ok(crate::network_host::MediaElementResourceFetchStart::Local {
                    successful: false,
                });
            }
            crate::network_host::start_media_element_resource_fetch(
                scope,
                unsafe { &mut *runtime_ptr },
                handle,
                sequence,
                request_url,
            )
        });
    match start {
        Ok(crate::network_host::MediaElementResourceFetchStart::Pending) => {}
        Ok(crate::network_host::MediaElementResourceFetchStart::PolicySkipped) => {
            #[cfg(all(
                feature = "media-ext",
                any(target_os = "linux", target_os = "macos"),
                target_pointer_width = "64"
            ))]
            unsafe { &mut *runtime_ptr }.reset_video_playback(scope, handle);
            let followup = unsafe { &mut *runtime_ptr }
                .skip_pending_media_load_local_resource_if_matches(handle, sequence);
            queue_media_load_terminal_followup_if_ready(
                scope,
                runtime_ptr,
                handle,
                sequence,
                followup,
            );
        }
        Ok(crate::network_host::MediaElementResourceFetchStart::Local { successful }) => {
            let followup = unsafe { &mut *runtime_ptr }
                .complete_pending_media_load_local_resource_if_matches(
                    handle, sequence, successful,
                );
            queue_media_load_terminal_followup_if_ready(
                scope,
                runtime_ptr,
                handle,
                sequence,
                followup,
            );
        }
        Err(error) => {
            tracing::debug!(
                media = handle.index(),
                sequence = sequence.get(),
                %error,
                "media resource selection failed"
            );
            let followup = unsafe { &mut *runtime_ptr }
                .complete_pending_media_load_local_resource_if_matches(handle, sequence, false);
            queue_media_load_terminal_followup_if_ready(
                scope,
                runtime_ptr,
                handle,
                sequence,
                followup,
            );
        }
    }
}

fn defer_media_request(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    sequence: MediaLoadSequenceId,
    source: SelectedMediaSource,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    if !runtime.defer_media_load(handle, sequence, source) {
        return;
    }
    let _ = runtime.set_media_network_state(handle, 1);
    if !queue_media_load_event_phase(
        scope,
        runtime_ptr,
        handle,
        sequence,
        MediaLoadEventPhase::Suspend,
    ) {
        let _ = unsafe { &mut *runtime_ptr }
            .cancel_pending_media_load_sequence_if_matches(handle, sequence);
    }
}

fn continue_media_source_selection(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    previous: MediaLoadSequenceId,
    trigger: MediaLoadTrigger,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    let Some(pending) = runtime
        .pending_media_load_sequence(handle)
        .filter(|pending| pending.id() == previous)
    else {
        return;
    };
    let Some(mut cursor) = pending.child_sources().filter(|cursor| cursor.can_continue) else {
        return;
    };
    if pending.waiting_for_source()
        && next_media_source_node(runtime, handle, cursor.before).is_none()
    {
        return;
    }
    let deferral = if pending.can_defer_fetch() {
        media_load_deferral(runtime, handle, trigger)
    } else {
        None
    };
    let Some(sequence) = runtime.prepare_media_source_attempt(handle, previous) else {
        return;
    };
    let _ = runtime.set_media_network_state(handle, 2);
    let waiting_for_lazy = loop {
        let Some(child) = next_media_source_node(unsafe { &*runtime_ptr }, handle, cursor.before)
        else {
            break false;
        };
        let before_child = cursor.before.replace(child);
        let runtime = unsafe { &mut *runtime_ptr };
        if !runtime.dom_host().is_html_element_named(child, "source") {
            continue;
        }
        if let Some(source) = media_child_source(runtime, child) {
            runtime
                .dom_host_mut()
                .set_media_current_src(handle, source.request_url.as_str());
            if deferral == Some(MediaLoadDeferral::Lazy) {
                cursor.before = before_child;
                break true;
            }
            runtime.remove_lazy_media_load_candidate(handle);
            cursor.candidate = Some(child);
            cursor.can_continue = false;
            if let Some(active_cursor) = runtime.media_source_cursor_mut(handle, sequence) {
                *active_cursor = cursor;
            }
            if sequence != previous {
                super::queue_media_selection_text_track_loads(scope, runtime_ptr, handle, sequence);
            }
            if deferral == Some(MediaLoadDeferral::PreloadNone) {
                defer_media_request(scope, runtime_ptr, handle, sequence, source);
            } else {
                start_media_request(scope, runtime_ptr, handle, sequence, Some(source));
            }
            return;
        }
        if !queue_media_load_event_phase(
            scope,
            runtime_ptr,
            handle,
            pending.selection_id(),
            MediaLoadEventPhase::SourceError(child),
        ) {
            let _ = unsafe { &mut *runtime_ptr }
                .cancel_pending_media_load_sequence_if_matches(handle, sequence);
            return;
        }
    };

    let runtime = unsafe { &mut *runtime_ptr };
    runtime.wait_for_media_source(handle, sequence, cursor.before);
    if waiting_for_lazy {
        runtime.register_lazy_media_load_candidate(handle);
    }
    let _ = runtime.set_media_network_state(handle, if waiting_for_lazy { 1 } else { 3 });
    if !queue_media_load_event_phase(
        scope,
        runtime_ptr,
        handle,
        sequence,
        MediaLoadEventPhase::SourceWait,
    ) {
        let _ = unsafe { &mut *runtime_ptr }
            .cancel_pending_media_load_sequence_if_matches(handle, sequence);
    }
}

fn next_media_source_node(
    runtime: &PageScriptHost,
    media: DomHandle,
    before: Option<DomHandle>,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    match before {
        Some(previous) => dom.next_sibling(previous),
        None => dom.first_child(media),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MediaLoadEventPhase {
    LoadStart,
    Suspend,
    DurationChange,
    Resize,
    LoadedMetadata,
    LoadedData,
    CanPlay,
    CanPlayThrough,
    Error,
    SourceError(DomHandle),
    SourceWait,
}

impl MediaLoadEventPhase {
    pub(crate) fn targets_selection(self) -> bool {
        matches!(self, Self::LoadStart | Self::SourceError(_))
    }

    fn event_type(self) -> &'static str {
        match self {
            Self::LoadStart => "loadstart",
            Self::Suspend => "suspend",
            Self::DurationChange => "durationchange",
            Self::Resize => "resize",
            Self::LoadedMetadata => "loadedmetadata",
            Self::LoadedData => "loadeddata",
            Self::CanPlay => "canplay",
            Self::CanPlayThrough => "canplaythrough",
            Self::Error | Self::SourceError(_) => "error",
            Self::SourceWait => unreachable!("waiting for a source does not dispatch an event"),
        }
    }

    fn next(self) -> Option<Self> {
        match self {
            Self::LoadedMetadata => Some(Self::LoadedData),
            Self::LoadedData => Some(Self::CanPlay),
            Self::CanPlay => Some(Self::CanPlayThrough),
            Self::LoadStart
            | Self::Suspend
            | Self::DurationChange
            | Self::Resize
            | Self::CanPlayThrough
            | Self::Error
            | Self::SourceError(_)
            | Self::SourceWait => None,
        }
    }
}

fn queue_media_load_event_phase(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    sequence: MediaLoadSequenceId,
    phase: MediaLoadEventPhase,
) -> bool {
    if unsafe { &*runtime_ptr }
        .current_media_load_event_sequence(handle, sequence, phase)
        .is_none()
    {
        return false;
    }
    unsafe { &mut *runtime_ptr }.queue_media_load_event_phase(scope, handle, sequence, phase)
}

pub(crate) fn dispatch_media_load_event_phase(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    sequence: MediaLoadSequenceId,
    phase: MediaLoadEventPhase,
) -> bool {
    let Some(pending) =
        unsafe { &*runtime_ptr }.current_media_load_event_sequence(handle, sequence, phase)
    else {
        unsafe { &mut *runtime_ptr }.cancel_media_load_event_sequence(handle, sequence, phase);
        return false;
    };
    if matches!(
        phase,
        MediaLoadEventPhase::LoadedMetadata | MediaLoadEventPhase::Error
    ) {
        unsafe { &mut *runtime_ptr }
            .mark_pending_media_load_followup_dispatched_if_matches(handle, sequence);
    }
    let play_failure = if phase == MediaLoadEventPhase::Error {
        unsafe { &mut *runtime_ptr }.capture_media_play_failure(handle)
    } else {
        None
    };
    match phase {
        MediaLoadEventPhase::SourceError(source) => {
            let Some(event) = construct_simple_event(scope, "error", false, false, false) else {
                return false;
            };
            let _ = dispatch_public_event(scope, runtime_ptr, source, event);
            return true;
        }
        MediaLoadEventPhase::SourceWait => {
            if pending.waiting_for_source() {
                let _ = unsafe { &mut *runtime_ptr }
                    .settle_pending_media_load_delay_if_matches(handle, pending.id());
            }
            return false;
        }
        MediaLoadEventPhase::LoadStart
        | MediaLoadEventPhase::Suspend
        | MediaLoadEventPhase::DurationChange
        | MediaLoadEventPhase::Resize
        | MediaLoadEventPhase::CanPlayThrough => {}
        MediaLoadEventPhase::LoadedMetadata => {
            let host = unsafe { &mut *runtime_ptr };
            let start = host
                .dom_host_mut()
                .take_media_default_start_position(handle)
                .filter(|position| *position > 0.0)
                .or_else(|| {
                    let media = host.dom_host().node(handle)?.as_element()?;
                    super::fragment::playback_start(media.media_current_src())
                });
            if let Some(start) = start {
                super::state::seek_media_to(scope, runtime_ptr, handle, start);
            }
        }
        MediaLoadEventPhase::LoadedData => {
            let runtime = unsafe { &mut *runtime_ptr };
            let _ = runtime.set_media_ready_state(handle, 2);
            runtime.queue_ready_video_frame_callbacks(scope, handle);
            super::state::finish_media_seek_after_loaded_data(scope, runtime_ptr, handle);
        }
        MediaLoadEventPhase::CanPlay => {
            let runtime = unsafe { &mut *runtime_ptr };
            let _ = runtime.set_media_ready_state(handle, 4);
            // A fetched resource still has its final progress and suspend tasks to run.
            if !pending.resource_fetched() {
                let _ = runtime.set_media_network_state(handle, 1);
            }
            if runtime
                .dom_host()
                .node(handle)
                .and_then(crate::dom::native::Node::as_element)
                .is_some_and(|element| !element.media_paused())
            {
                runtime.notify_media_playing(scope, handle);
            }
        }
        MediaLoadEventPhase::Error => {
            #[cfg(all(
                feature = "media-ext",
                any(target_os = "linux", target_os = "macos"),
                target_pointer_width = "64"
            ))]
            unsafe { &mut *runtime_ptr }.fail_video_load(handle);
            let _ = unsafe { &mut *runtime_ptr }.set_media_error_code(handle, Some(4));
            let _ = unsafe { &mut *runtime_ptr }.set_media_ready_state(handle, 0);
            let _ = unsafe { &mut *runtime_ptr }.set_media_network_state(handle, 3);
        }
    }
    let dispatched = if let Some(event) =
        construct_simple_event(scope, phase.event_type(), false, false, false)
    {
        let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
        true
    } else {
        false
    };
    if let Some(failure) = play_failure {
        failure.dispatch(scope, runtime_ptr);
    }
    if matches!(
        phase,
        MediaLoadEventPhase::LoadedData | MediaLoadEventPhase::Error | MediaLoadEventPhase::Suspend
    ) {
        let _ = unsafe { &mut *runtime_ptr }
            .settle_pending_media_load_delay_if_matches(handle, sequence);
    }
    let Some(pending) =
        unsafe { &*runtime_ptr }.current_media_load_event_sequence(handle, sequence, phase)
    else {
        unsafe { &mut *runtime_ptr }.cancel_media_load_event_sequence(handle, sequence, phase);
        return dispatched;
    };
    let sequence = pending.id();
    if phase == MediaLoadEventPhase::LoadStart {
        let followup = unsafe { &mut *runtime_ptr }
            .mark_pending_media_loadstart_dispatched_if_matches(handle, sequence);
        queue_media_load_terminal_followup_if_ready(scope, runtime_ptr, handle, sequence, followup);
        return dispatched;
    }
    if matches!(
        phase,
        MediaLoadEventPhase::DurationChange
            | MediaLoadEventPhase::Resize
            | MediaLoadEventPhase::Suspend
    ) {
        return dispatched;
    }
    if phase == MediaLoadEventPhase::LoadedData
        && unsafe { &mut *runtime_ptr }
            .defer_pending_media_canplay_for_text_tracks(handle, sequence)
    {
        return dispatched;
    }
    let Some(next) = phase.next() else {
        let runtime = unsafe { &mut *runtime_ptr };
        let _ = runtime.finish_pending_media_load_sequence_if_matches(handle, sequence);
        if phase == MediaLoadEventPhase::CanPlayThrough && pending.resource_fetched() {
            runtime.queue_media_download_complete(scope, handle);
        }
        return dispatched;
    };
    if !queue_media_load_event_phase(scope, runtime_ptr, handle, sequence, next) {
        let _ = unsafe { &mut *runtime_ptr }
            .cancel_pending_media_load_sequence_if_matches(handle, sequence);
    }
    if phase == MediaLoadEventPhase::CanPlay {
        crate::native_bridge::PageScriptHost::start_media_autoplay(scope, runtime_ptr, handle);
    }
    dispatched
}

pub(crate) fn queue_media_canplay_after_text_tracks(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    followup: Option<PendingMediaCanPlayFollowup>,
) {
    let Some(followup) = followup else {
        return;
    };
    if !queue_media_load_event_phase(
        scope,
        runtime_ptr,
        followup.media_handle(),
        followup.media_sequence(),
        MediaLoadEventPhase::CanPlay,
    ) {
        let _ = unsafe { &mut *runtime_ptr }.cancel_pending_media_load_sequence_if_matches(
            followup.media_handle(),
            followup.media_sequence(),
        );
    }
}

pub(crate) fn queue_media_load_network_terminal_followup(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    sequence: MediaLoadSequenceId,
    followup: Option<PendingMediaLoadTerminalFollowup>,
) {
    queue_media_load_terminal_followup_if_ready(scope, runtime_ptr, handle, sequence, followup);
}

fn queue_media_load_terminal_followup_if_ready(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: crate::document_runtime::DomHandle,
    sequence: MediaLoadSequenceId,
    followup: Option<PendingMediaLoadTerminalFollowup>,
) {
    let Some(followup) = followup else {
        return;
    };
    if !unsafe { &*runtime_ptr }.pending_media_load_sequence_is_current(handle, sequence) {
        return;
    }
    if matches!(followup, PendingMediaLoadTerminalFollowup::Failed) {
        if let Some(pending) = unsafe { &*runtime_ptr }.pending_media_load_sequence(handle)
            && let Some(cursor) = pending.child_sources()
        {
            if let Some(source) = cursor.candidate
                && !queue_media_load_event_phase(
                    scope,
                    runtime_ptr,
                    handle,
                    pending.selection_id(),
                    MediaLoadEventPhase::SourceError(source),
                )
            {
                let _ = unsafe { &mut *runtime_ptr }
                    .cancel_pending_media_load_sequence_if_matches(handle, sequence);
                return;
            }
            let runtime = unsafe { &mut *runtime_ptr };
            if let Some(cursor) = runtime.media_source_cursor_mut(handle, sequence) {
                cursor.candidate = None;
                cursor.can_continue = true;
                #[cfg(all(
                    feature = "media-ext",
                    any(target_os = "linux", target_os = "macos"),
                    target_pointer_width = "64"
                ))]
                runtime.reset_video_playback(scope, handle);
                runtime.schedule_media_selection(scope, handle, false);
            }
        } else if !queue_media_load_event_phase(
            scope,
            runtime_ptr,
            handle,
            sequence,
            MediaLoadEventPhase::Error,
        ) {
            let _ = unsafe { &mut *runtime_ptr }
                .cancel_pending_media_load_sequence_if_matches(handle, sequence);
        }
        return;
    }
    let is_video = unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .and_then(crate::dom::native::Node::as_element)
        .is_some_and(|element| element.is_html_element("video"));
    let _ = unsafe { &mut *runtime_ptr }.set_media_ready_state(handle, 1);
    for phase in [
        MediaLoadEventPhase::DurationChange,
        MediaLoadEventPhase::Resize,
        MediaLoadEventPhase::LoadedMetadata,
    ] {
        if phase == MediaLoadEventPhase::Resize && !is_video {
            continue;
        }
        if queue_media_load_event_phase(scope, runtime_ptr, handle, sequence, phase) {
            continue;
        }
        let _ = unsafe { &mut *runtime_ptr }
            .cancel_pending_media_load_sequence_if_matches(handle, sequence);
        return;
    }
}

fn matches_media_source_hints(runtime: &PageScriptHost, node: &Node, source: &Element) -> bool {
    if let Some(media) = source.attribute("media")
        && !media.trim().is_empty()
        && !node
            .owner_document()
            .is_some_and(|document| runtime.media_query_matches_for_document(document, media))
    {
        return false;
    }
    if let Some(media_type) = source.attribute_ns("", "type")
        && let Some(parsed) = moli_web_mime::parse_mime_type(media_type)
        && !(parsed.type_() == "application"
            && parsed.subtype() == "octet-stream"
            && parsed.parameters().is_empty())
        && moli_web_mime::media_mime_support(media_type)
            == moli_web_mime::MediaMimeSupport::Unsupported
    {
        return false;
    }
    true
}

fn has_media_source_child(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let dom = runtime.dom_host();
    dom.child_handles(handle)
        .any(|child| dom.is_html_element_named(child, "source"))
}

fn selected_media_source(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<SelectedMediaSource> {
    let element = runtime.dom_host().node(handle)?.as_element()?;
    if let Some(src) = element.attribute("src") {
        return media_source_url(runtime, handle, src);
    }
    runtime
        .dom_host()
        .child_handles(handle)
        .find_map(|child| media_child_source(runtime, child))
}

fn media_child_source(runtime: &PageScriptHost, handle: DomHandle) -> Option<SelectedMediaSource> {
    let node = runtime.dom_host().node(handle)?;
    let source = node
        .as_element()
        .filter(|source| source.is_html_element("source"))?;
    if !matches_media_source_hints(runtime, node, source) {
        return None;
    }
    media_source_url(runtime, handle, source.attribute("src")?)
}

fn media_source_url(
    runtime: &PageScriptHost,
    handle: DomHandle,
    src: &str,
) -> Option<SelectedMediaSource> {
    if src.is_empty() {
        return None;
    }
    Some(SelectedMediaSource {
        request_url: parsed_url_attribute_value(runtime, handle, src)?,
        original_input: src.to_owned(),
    })
}

pub(in crate::native_bridge) fn media_autoplay_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_boolean_attribute_setter(scope, args, rv, "autoplay");
}

pub(in crate::native_bridge) fn media_controls_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_boolean_attribute_getter(scope, args.this(), "controls", rv);
}

pub(in crate::native_bridge) fn media_controls_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_boolean_attribute_setter(scope, args, rv, "controls");
}

pub(in crate::native_bridge) fn media_default_muted_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_boolean_attribute_getter(scope, args.this(), "muted", rv);
}

pub(in crate::native_bridge) fn media_default_muted_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_boolean_attribute_setter(scope, args, rv, "muted");
}

pub(in crate::native_bridge) fn media_plays_inline_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = html_element_getter_receiver(
        scope,
        args.this(),
        "HTMLVideoElement",
        "playsInline",
        "video",
    ) else {
        rv.set_bool(false);
        return;
    };
    rv.set_bool(has_reflected_attribute(
        unsafe { &*runtime_ptr },
        handle,
        "playsinline",
    ));
}

pub(in crate::native_bridge) fn video_disable_picture_in_picture_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = html_element_getter_receiver(
        scope,
        args.this(),
        "HTMLVideoElement",
        "disablePictureInPicture",
        "video",
    ) else {
        rv.set_bool(false);
        return;
    };
    rv.set_bool(has_reflected_attribute(
        unsafe { &*runtime_ptr },
        handle,
        "disablepictureinpicture",
    ));
}

pub(in crate::native_bridge) fn media_plays_inline_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = html_element_setter_receiver(
        scope,
        args.this(),
        "HTMLVideoElement",
        "playsInline",
        "video",
    ) else {
        rv.set_undefined();
        return;
    };
    set_reflected_boolean_attribute(
        scope,
        runtime_ptr,
        handle,
        "playsinline",
        args.get(0).boolean_value(scope),
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn video_disable_picture_in_picture_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = html_element_setter_receiver(
        scope,
        args.this(),
        "HTMLVideoElement",
        "disablePictureInPicture",
        "video",
    ) else {
        rv.set_undefined();
        return;
    };
    set_reflected_boolean_attribute(
        scope,
        runtime_ptr,
        handle,
        "disablepictureinpicture",
        args.get(0).boolean_value(scope),
    );
    rv.set_undefined();
}

pub(in crate::native_bridge) fn media_loop_getter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_boolean_attribute_getter(scope, args.this(), "loop", rv);
}

pub(in crate::native_bridge) fn media_loop_setter_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    media_boolean_attribute_setter(scope, args, rv, "loop");
}

fn media_boolean_attribute_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    name: &'static str,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some((runtime_ptr, handle)) = html_media_element_getter_receiver(scope, object, name)
    else {
        rv.set_bool(false);
        return;
    };
    rv.set_bool(has_reflected_attribute(
        unsafe { &*runtime_ptr },
        handle,
        name,
    ));
}

fn media_boolean_attribute_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
    name: &'static str,
) {
    let Some((runtime_ptr, handle)) = html_media_element_setter_receiver(scope, args.this(), name)
    else {
        rv.set_undefined();
        return;
    };
    set_reflected_boolean_attribute(
        scope,
        runtime_ptr,
        handle,
        name,
        args.get(0).boolean_value(scope),
    );
    rv.set_undefined();
}
