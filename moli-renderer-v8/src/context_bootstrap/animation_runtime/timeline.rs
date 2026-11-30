use super::*;
use crate::document_runtime::DomHandle;
use crate::native_bridge::document::document_associated_window_for_handle;
use crate::native_bridge::{PageScriptHost, WindowEnvironmentSettings};
use moli_webidl as webidl;

const DOCUMENT_TIMELINE_SLOT: &str = "__moliDocumentTimeline";
const TIMELINE_DOCUMENT_SLOT: &str = "__moliDocumentTimelineDocument";
const TIMELINE_ORIGIN_TIME_SLOT: &str = "__moliDocumentTimelineOriginTime";

struct DocumentTimelineFrameSample {
    host: *mut PageScriptHost,
    document: DomHandle,
    time: f64,
}

pub(crate) fn with_document_timeline_frame_sample<R>(
    scope: &mut v8::PinScope<'_, '_>,
    host: *mut PageScriptHost,
    document: DomHandle,
    time: f64,
    invoke: impl FnOnce(&mut v8::PinScope<'_, '_>) -> R,
) -> R {
    let previous = scope.remove_slot::<DocumentTimelineFrameSample>();
    scope.set_slot(DocumentTimelineFrameSample {
        host,
        document,
        time,
    });
    let result = invoke(scope);
    if let Some(previous) = previous {
        scope.set_slot(previous);
    } else {
        scope.remove_slot::<DocumentTimelineFrameSample>();
    }
    result
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "DocumentTimelineOptions")]
struct DocumentTimelineOptions {
    #[webidl(name = "originTime", converter = "double", default = 0.0)]
    origin_time: f64,
}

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
    let options = match webidl::parse_dictionary::<DocumentTimelineOptions>(
        scope,
        args.get(0),
        webidl::Context::argument("DocumentTimeline", 1),
    ) {
        Ok(options) => options.unwrap_or_default(),
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    if let Some(document) = current_document(scope) {
        set_private_value(scope, args.this(), TIMELINE_DOCUMENT_SLOT, document.into());
    }
    let origin_time = v8::Number::new(scope, options.origin_time);
    set_private_value(
        scope,
        args.this(),
        TIMELINE_ORIGIN_TIME_SLOT,
        origin_time.into(),
    );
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
    let (host_ptr, handle) = node_runtime_and_handle_from_object(scope, element).ok()?;
    let document_handle = unsafe { &*host_ptr }
        .dom_host()
        .owner_document_handle(handle)?;
    let document = unsafe { &mut *host_ptr }
        .native_bridge_mut()
        .wrap_handle_for_receiver(scope, host_ptr, element, document_handle)?;
    document_timeline(scope, document)
}

pub(super) fn current_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    timeline: v8::Local<'s, v8::Object>,
) -> Option<f64> {
    let document = get_private_object(scope, timeline, TIMELINE_DOCUMENT_SLOT)?;
    let (host_ptr, handle) = node_runtime_and_handle_from_object(scope, document).ok()?;
    let host = unsafe { &*host_ptr };
    let dispatch_scope = host.owner_dispatch_scope_for_node(handle)?;
    if host.window_document_handle_for_dispatch_scope(dispatch_scope) != Some(handle) {
        return None;
    }
    let context = document_associated_window_for_handle(scope, host_ptr, handle)?
        .get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let offset = private_number(scope, timeline, TIMELINE_ORIGIN_TIME_SLOT).unwrap_or_default();
    let time = if let Some(sample) = scope.get_slot::<DocumentTimelineFrameSample>()
        && std::ptr::eq(sample.host, host_ptr)
        && sample.document == handle
    {
        sample.time
    } else {
        let origin = performance_runtime::current_window_performance_time_origin_seed(scope)?;
        dom_time_since_origin_millis(origin)
    };
    Some(time - offset)
}
