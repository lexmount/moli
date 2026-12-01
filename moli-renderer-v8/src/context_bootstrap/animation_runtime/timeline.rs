use super::*;
use crate::common_runtime::CommonRuntimeState;
use std::time::Instant;

pub(super) const ANIMATION_TIMELINE_SLOT: &str = "__moliAnimationTimeline";
const TIMELINE_DOCUMENT_SLOT: &str = "__moliTimelineDocument";
const TIMELINE_ORIGIN_SLOT: &str = "__moliTimelineOrigin";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::DocumentTimeline)]
struct DocumentTimelineWrapper<'s> {
    #[webapi(slot = TIMELINE_DOCUMENT_SLOT)]
    document: v8::Local<'s, v8::Object>,
    #[webapi(slot = TIMELINE_ORIGIN_SLOT)]
    origin: f64,
}

fn animation_slot_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> v8::Local<'s, v8::Value> {
    get_private_value(scope, animation, slot).unwrap_or_else(|| v8::null(scope).into())
}

pub(super) fn animation_timeline_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    animation_timeline(scope, animation)
        .unwrap_or_else(|| animation_slot_value(scope, animation, ANIMATION_TIMELINE_SLOT))
}

pub(super) fn timeline_current_time_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !web_api_interfaces::AnimationTimeline::is_instance(scope, args.this()) {
        throw_type_error(scope, "Illegal AnimationTimeline receiver");
        return;
    }
    rv.set(v8::null(scope).into());
    let Some(document) = get_private_object(scope, args.this(), TIMELINE_DOCUMENT_SLOT) else {
        return;
    };
    let Ok((runtime, handle)) = node_runtime_and_handle_from_object(scope, document) else {
        return;
    };
    if !unsafe { &*runtime }.document_is_fully_active(handle) {
        return;
    }
    if let Some(origin) = timeline_origin(scope, args.this()) {
        rv.set_double(
            operations::animation_time(scope)
                .saturating_duration_since(origin)
                .as_secs_f64()
                * 1000.0,
        );
    }
}

pub(super) fn current_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let (_, crate::common_runtime::RuntimeExecutionContext::Window(host)) =
        crate::common_runtime::CommonRuntimeBinding::from_scope(scope)?
    else {
        return None;
    };
    let runtime = unsafe { &*host };
    let target = runtime.current_window_document_task_target(scope)?;
    let document = match target.dispatch_scope() {
        crate::native_bridge::OwnerDispatchScope::Top => runtime.document_handle(),
        crate::native_bridge::OwnerDispatchScope::Child(frame) => {
            runtime.child_browsing_context_document_handle(frame)?
        }
        crate::native_bridge::OwnerDispatchScope::LightweightPopup(id) => {
            runtime.lightweight_popup_document_handle(id)?
        }
    };
    crate::host::event_target_value(
        scope,
        host,
        crate::document_runtime::EventTargetHandle::Node(document),
    )
    .ok()
    .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

pub(super) fn timeline_for_element<'s>(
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
    timeline_for_document(scope, document)
}

pub(super) fn timeline_for_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    const SLOT: &str = "__moliDocumentTimeline";
    if let Some(timeline) = get_private_object(scope, document, SLOT) {
        return Some(timeline);
    }
    let context = document.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let fallback = CommonRuntimeState::from_context(context)?
        .animation_clock
        .origin;
    let origin = node_runtime_and_handle_from_object(scope, document)
        .ok()
        .and_then(|(runtime, handle)| {
            let runtime = unsafe { &*runtime };
            runtime.document_animation_origin(handle)
        })
        .unwrap_or(fallback);
    let timeline = DocumentTimelineWrapper::new(document, origin_offset(origin, fallback))
        .bind(scope)
        .ok()?;
    set_private_value(scope, document, SLOT, timeline.into());
    Some(timeline)
}

fn origin_offset(origin: Instant, base: Instant) -> f64 {
    if origin >= base {
        origin.duration_since(base).as_secs_f64()
    } else {
        -base.duration_since(origin).as_secs_f64()
    }
}

fn object_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &str,
) -> Option<Instant> {
    let base = object
        .get_creation_context(scope)
        .and_then(CommonRuntimeState::from_context)?
        .animation_clock
        .origin;
    let offset = get_private_value(scope, object, slot)
        .and_then(|v| v8::Local::<v8::Number>::try_from(v).ok())
        .map_or(0.0, |v| v.value());
    let duration = std::time::Duration::try_from_secs_f64(offset.abs()).ok()?;
    if offset < 0.0 {
        base.checked_sub(duration)
    } else {
        base.checked_add(duration)
    }
}

pub(super) fn timeline_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    timeline: v8::Local<'s, v8::Object>,
) -> Option<Instant> {
    object_origin(scope, timeline, TIMELINE_ORIGIN_SLOT)
}

pub(super) fn animation_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<Instant> {
    let instance = operations::observe_animation_for_script(scope, animation)?;
    let instance = instance.borrow();
    instance.timeline_origin.or_else(|| {
        animation
            .get_creation_context(scope)
            .and_then(CommonRuntimeState::from_context)
            .map(|common| common.animation_clock.origin)
    })
}

pub(super) fn timeline_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    timeline: v8::Local<'s, v8::Object>,
) -> Option<crate::document_runtime::DomHandle> {
    let document = get_private_object(scope, timeline, TIMELINE_DOCUMENT_SLOT)?;
    node_runtime_and_handle_from_object(scope, document)
        .ok()
        .map(|(_, handle)| handle)
}

pub(super) fn timeline_is_active<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    timeline: v8::Local<'s, v8::Object>,
) -> bool {
    get_private_object(scope, timeline, TIMELINE_DOCUMENT_SLOT)
        .and_then(|document| node_runtime_and_handle_from_object(scope, document).ok())
        .is_some_and(|(runtime, handle)| unsafe { &*runtime }.document_is_fully_active(handle))
}

pub(super) fn default_timeline<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    current_document(scope)
        .and_then(|document| timeline_for_document(scope, document))
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into())
}

pub(super) fn animation_timeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    animation: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let instance = operations::observe_animation_for_script(scope, animation)?;
    let realm = animation.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let (document, origin, css_controlled) = {
        let instance = instance.borrow();
        (
            instance.timeline_document,
            instance.timeline_origin,
            instance.uses_css_timeline_binding(),
        )
    };
    if !css_controlled
        && let Some(timeline) = get_private_object(scope, animation, ANIMATION_TIMELINE_SLOT)
        && timeline_document(scope, timeline) == document
        && timeline_origin(scope, timeline) == origin
    {
        return Some(timeline.into());
    }
    let value = if let Some(document) = document {
        let document = wrappers::node_wrapper(scope, document)?;
        let timeline = timeline_for_document(scope, document)?;
        if let Some(origin) = origin
            && timeline_origin(scope, timeline) != Some(origin)
        {
            let base = CommonRuntimeState::from_scope(scope)?
                .animation_clock
                .origin;
            DocumentTimelineWrapper::new(document, origin_offset(origin, base))
                .bind(scope)
                .ok()?
                .into()
        } else {
            timeline.into()
        }
    } else {
        v8::null(scope).into()
    };
    if !css_controlled {
        set_private_value(scope, animation, ANIMATION_TIMELINE_SLOT, value);
    }
    Some(value)
}

pub(super) fn validate_timeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> bool {
    if value.is_null_or_undefined() {
        return true;
    }
    if v8::Local::<v8::Object>::try_from(value)
        .ok()
        .is_some_and(|o| web_api_interfaces::AnimationTimeline::is_instance(scope, o))
    {
        return true;
    }
    throw_type_error(
        scope,
        "Animation.timeline must be an AnimationTimeline or null",
    );
    false
}
