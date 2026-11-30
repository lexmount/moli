use super::*;
use crate::document_runtime::DomHandle;
use crate::native_bridge::document::document_associated_window_for_handle;
use crate::native_bridge::{
    PageScriptHost, WindowEnvironmentSettings, node_runtime_and_handle_from_object_or_detached,
    wrapped_handle_value_for_receiver,
};
use std::rc::Rc;

const DOCUMENT_TIMELINE_SLOT: &str = "__moliDocumentTimeline";
const TIMELINE_DOCUMENT_SLOT: &str = "__moliDocumentTimelineDocument";
const TIMELINE_ORIGIN_TIME_SLOT: &str = "__moliDocumentTimelineOriginTime";

pub(in crate::context_bootstrap) fn document_timeline_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'DocumentTimeline': Please use the 'new' operator.",
        );
        return;
    }
    let origin = webidl::dictionary_arg(&args, 0, webidl::Context::argument("DocumentTimeline", 1))
        .and_then(|options| {
            options
                .map(|options| {
                    webidl::optional_member_or(
                        scope,
                        options,
                        "originTime",
                        webidl::Context::member("DocumentTimelineOptions", "originTime"),
                        webidl::Double(0.0),
                    )
                })
                .transpose()
        });
    let origin = match origin {
        Ok(origin) => origin.map_or(0.0, |origin| origin.0),
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    if let Some(document) = current_document(scope) {
        set_private_value(scope, args.this(), TIMELINE_DOCUMENT_SLOT, document.into());
    }
    let origin = v8::Number::new(scope, origin);
    set_private_value(scope, args.this(), TIMELINE_ORIGIN_TIME_SLOT, origin.into());
}

pub(super) fn timeline_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    timeline: v8::Local<'s, v8::Object>,
) -> Option<(*mut PageScriptHost, DomHandle)> {
    let document = get_private_object(scope, timeline, TIMELINE_DOCUMENT_SLOT)?;
    node_runtime_and_handle_from_object_or_detached(scope, document).ok()
}

struct DocumentTimelineSample {
    document: DomHandle,
    timestamp: f64,
}

pub(crate) fn publish_document_timeline_sample(
    scope: &mut v8::PinScope<'_, '_>,
    document: DomHandle,
    timestamp: f64,
) {
    scope
        .get_current_context()
        .set_slot(Rc::new(DocumentTimelineSample {
            document,
            timestamp,
        }));
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Document, enumerable)]
pub(super) struct DocumentTimelineAttributeDeclaration {
    #[webapi(accessor_property, getter = document_timeline_getter)]
    timeline: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::AnimationTimeline, enumerable)]
pub(super) struct AnimationTimelinePrototypeDeclaration {
    #[webapi(accessor_property, getter = timeline_current_time_getter)]
    current_time: (),
}

fn document_timeline_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(timeline) = document_timeline(scope, args.this()) {
        rv.set(timeline.into());
    }
}

fn timeline_current_time_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    match current_time(scope, args.this()) {
        Some(time) => rv.set_double(time),
        None => rv.set_null(),
    }
}

fn document_timeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = document.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    if let Some(timeline) = get_private_object(scope, document, DOCUMENT_TIMELINE_SLOT) {
        return Some(timeline);
    }
    let timeline = moli_v8_util::new_intrinsic_interface_instance(scope, "DocumentTimeline")?;
    web_api_interfaces::initialize(scope, timeline, "DocumentTimeline").ok()?;
    set_private_value(scope, timeline, TIMELINE_DOCUMENT_SLOT, document.into());
    set_private_value(scope, document, DOCUMENT_TIMELINE_SLOT, timeline.into());
    Some(timeline)
}

pub(super) fn current_document_timeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let document = current_document(scope)?;
    document_timeline(scope, document)
}

fn current_document<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let context = scope.get_current_context();
    let host_ptr = crate::util::context_host_ptr_from_context_slot(context)?;
    let host = unsafe { &*host_ptr };
    let document_handle = WindowEnvironmentSettings::for_current_realm(scope)
        .map(|settings| settings.document_handle())
        .or_else(|| {
            let identity = host.window_execution_context_identity_for_access_check(context)?;
            host.window_document_handle_for_dispatch_scope(identity.dispatch_scope())
        })?;
    unsafe { &mut *host_ptr }
        .native_bridge_mut()
        .wrap_handle(scope, host_ptr, document_handle)
}

pub(super) fn element_timeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    element: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let (host_ptr, handle) =
        node_runtime_and_handle_from_object_or_detached(scope, element).ok()?;
    let document_handle = unsafe { &*host_ptr }
        .dom_host()
        .owner_document_handle(handle)?;
    let document = wrapped_handle_value_for_receiver(scope, host_ptr, element, document_handle)?;
    let document = v8::Local::<v8::Object>::try_from(document).ok()?;
    document_timeline(scope, document)
}

pub(super) fn current_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    timeline: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    document_timeline_time(scope, timeline, None)
}

pub(super) fn sample_for_animation_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    timeline: v8::Local<'s, v8::Object>,
    frame_epoch_ms: f64,
) -> Option<f64> {
    document_timeline_time(scope, timeline, Some(frame_epoch_ms))
}

pub(super) fn origin_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    timeline: v8::Local<'s, v8::Object>,
) -> f64 {
    private_number(scope, timeline, TIMELINE_ORIGIN_TIME_SLOT).unwrap_or(0.0)
}

fn document_timeline_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    timeline: v8::Local<'s, v8::Object>,
    frame_epoch_ms: Option<f64>,
) -> Option<f64> {
    let offset = origin_time(scope, timeline);
    let (host_ptr, handle) = timeline_document(scope, timeline)?;
    let host = unsafe { &*host_ptr };
    let dispatch_scope = host.owner_dispatch_scope_for_node(handle)?;
    if host.window_document_handle_for_dispatch_scope(dispatch_scope) != Some(handle) {
        return None;
    }
    let context = document_associated_window_for_handle(scope, host_ptr, handle)?
        .get_creation_context(scope)?;
    // An animation may use another document's timeline. Sample that timeline
    // in its own time origin when it participates in a rendering update.
    if (frame_epoch_ms.is_none() || context == scope.get_current_context())
        && let Some(sample) = context.get_slot::<DocumentTimelineSample>()
        && sample.document == handle
    {
        return Some(sample.timestamp - offset);
    }
    let scope = &mut v8::ContextScope::new(scope, context);
    let origin = performance_runtime::current_window_performance_time_origin_seed(scope)?;
    let timestamp = frame_epoch_ms.map_or_else(
        || dom_time_since_origin_millis(origin),
        |epoch| moli_time::relative_dom_time_millis(epoch, origin),
    );
    publish_document_timeline_sample(scope, handle, timestamp);
    Some(timestamp - offset)
}
