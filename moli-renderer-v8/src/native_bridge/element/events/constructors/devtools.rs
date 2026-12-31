use super::*;
#[cfg(feature = "devtools")]
use crate::native_bridge::node_owner_document_relevant_context;
use crate::runtime::RendererPointerEventProperties;
use moli_webapi::events::subclasses::{
    construct_native_drag_event, construct_native_mouse_event, construct_native_pointer_event,
    construct_native_wheel_event,
};

pub(crate) fn construct_mouse_event_with_detail_and_modifiers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    coordinates: InputEventCoordinates,
    detail: i32,
    button: i32,
    buttons: i32,
    modifiers: u8,
) -> Option<v8::Local<'s, v8::Object>> {
    construct_mouse_event_with_detail_and_related_target(
        scope,
        event_type,
        coordinates,
        detail,
        button,
        buttons,
        modifiers,
        None,
        Some(scope.get_current_context().global(scope)),
    )
}

#[cfg(feature = "devtools")]
pub(crate) fn construct_mouse_event_with_related_target_and_modifiers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    coordinates: InputEventCoordinates,
    button: i32,
    buttons: i32,
    related_target: Option<v8::Local<'s, v8::Value>>,
    modifiers: u8,
) -> Option<v8::Local<'s, v8::Object>> {
    construct_mouse_event_with_detail_and_related_target(
        scope,
        event_type,
        coordinates,
        0,
        button,
        buttons,
        modifiers,
        related_target,
        Some(scope.get_current_context().global(scope)),
    )
}

fn construct_mouse_event_with_detail_and_related_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    coordinates: InputEventCoordinates,
    detail: i32,
    button: i32,
    buttons: i32,
    modifiers: u8,
    related_target: Option<v8::Local<'s, v8::Value>>,
    view: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let init = mouse_event_init(
        scope,
        event_type,
        coordinates,
        detail,
        button,
        buttons,
        modifiers,
        related_target,
        view,
    )?;
    construct_native_mouse_event(scope, event_type, init)
}

pub(crate) fn construct_pointer_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    coordinates: InputEventCoordinates,
    button: i32,
    buttons: i32,
    pointer: &RendererPointerEventProperties,
    related_target: Option<v8::Local<'s, v8::Value>>,
    modifiers: u8,
    samples: impl Iterator<Item = (InputEventCoordinates, std::time::Instant)>,
) -> Option<v8::Local<'s, v8::Object>> {
    use moli_webapi::events::state::set_event_time_stamp;

    // Samples are trusted snapshots, never independently dispatched. Anchor
    // their monotonic host times to the same clock in the receiving realm.
    let mut samples = samples.peekable();
    let mut coalesced = Vec::with_capacity(samples.size_hint().0);
    let clock = if samples.peek().is_some() {
        moli_webapi::performance::clock::current(scope)
    } else {
        None
    };
    let mut last_time = None;
    for (point, sampled_at) in samples {
        let init = MouseEventInit::from_native(
            scope,
            EventInit::default(),
            point,
            0,
            button,
            buttons,
            modifiers,
            None,
            None,
        )?;
        let sample = construct_native_pointer_event(scope, event_type, init, pointer, Vec::new())?;
        if let Some(clock) = clock {
            let time = clock.relative_millis(moli_time::monotonic_epoch_millis_at(sampled_at));
            set_event_time_stamp(scope, sample, time);
            last_time = Some(time);
        }
        coalesced.push(sample);
    }
    let is_enter_or_leave = matches!(event_type, "pointerenter" | "pointerleave");
    let mouse = MouseEventInit::from_native(
        scope,
        EventInit {
            bubbles: !is_enter_or_leave,
            cancelable: !is_enter_or_leave
                && !matches!(
                    event_type,
                    "pointercancel"
                        | "pointerrawupdate"
                        | "gotpointercapture"
                        | "lostpointercapture"
                ),
            composed: !is_enter_or_leave,
        },
        coordinates,
        0,
        button,
        buttons,
        modifiers,
        related_target,
        None,
    )?;
    let event = construct_native_pointer_event(scope, event_type, mouse, pointer, coalesced)?;
    if let Some(time) = last_time {
        set_event_time_stamp(scope, event, time);
    }
    Some(event)
}

#[cfg(feature = "devtools")]
pub(crate) fn construct_pointer_event_with_related_target_for_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    event_type: &str,
    coordinates: InputEventCoordinates,
    button: i32,
    buttons: i32,
    pointer: &RendererPointerEventProperties,
    related_target: Option<v8::Local<'s, v8::Value>>,
    modifiers: u8,
) -> Option<v8::Local<'s, v8::Object>> {
    construct_sampled_pointer_event_for_target(
        scope,
        runtime_ptr,
        target,
        event_type,
        coordinates,
        button,
        buttons,
        pointer,
        related_target,
        modifiers,
        std::iter::empty(),
    )
}

#[cfg(feature = "devtools")]
pub(crate) fn construct_sampled_pointer_event_for_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    event_type: &str,
    coordinates: InputEventCoordinates,
    button: i32,
    buttons: i32,
    pointer: &RendererPointerEventProperties,
    related_target: Option<v8::Local<'s, v8::Value>>,
    modifiers: u8,
    samples: impl Iterator<Item = (InputEventCoordinates, std::time::Instant)>,
) -> Option<v8::Local<'s, v8::Object>> {
    let runtime = unsafe { &*runtime_ptr };
    let document = runtime.dom_host().owner_document_handle(target)?;
    runtime.input_owner_for_document(document)?;
    let context = node_owner_document_relevant_context(scope, runtime_ptr, target)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    if event_type == "pointerrawupdate" {
        let window = context.global(scope);
        if !crate::context_bootstrap::window_realm_secure_context_available(scope, window) {
            return None;
        }
    }
    construct_pointer_event(
        scope,
        event_type,
        coordinates,
        button,
        buttons,
        pointer,
        related_target,
        modifiers,
        samples,
    )
}

pub(crate) fn construct_drag_event_with_related_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    coordinates: InputEventCoordinates,
    data_transfer: v8::Local<'s, v8::Value>,
    related_target: Option<v8::Local<'s, v8::Value>>,
    modifiers: u8,
) -> Option<v8::Local<'s, v8::Object>> {
    let view = scope.get_current_context().global(scope);
    let buttons = i32::from(!matches!(event_type, "drop" | "dragend"));
    let mouse = MouseEventInit::from_native(
        scope,
        EventInit {
            bubbles: true,
            cancelable: !matches!(event_type, "dragleave" | "dragend"),
            composed: true,
        },
        coordinates,
        0,
        0,
        buttons,
        modifiers,
        related_target,
        Some(view),
    )?;
    construct_native_drag_event(scope, event_type, mouse, data_transfer)
}

pub(crate) fn construct_wheel_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    coordinates: InputEventCoordinates,
    delta_x: f64,
    delta_y: f64,
    button: i32,
    buttons: i32,
    modifiers: u8,
    cancelable: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let view = scope.get_current_context().global(scope);
    let mouse = MouseEventInit::from_native(
        scope,
        EventInit {
            bubbles: true,
            cancelable,
            composed: true,
        },
        coordinates,
        0,
        button,
        buttons,
        modifiers,
        None,
        Some(view),
    )?;
    construct_native_wheel_event(scope, event_type, mouse, delta_x, delta_y)
}

#[cfg(feature = "devtools")]
pub(crate) fn construct_transfer_input_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    input_type: TextEditInputType,
    data_transfer: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    construct_editing_input_event(
        scope,
        event_type,
        input_type.as_str(),
        None,
        Some(data_transfer),
    )
}

#[cfg(feature = "devtools")]
pub(crate) fn construct_mouse_event_with_related_target_for_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    event_type: &str,
    coordinates: InputEventCoordinates,
    button: i32,
    buttons: i32,
    related_target: Option<v8::Local<'s, v8::Value>>,
    modifiers: u8,
) -> Option<v8::Local<'s, v8::Object>> {
    let context =
        crate::native_bridge::node::node_target_relevant_context(scope, runtime_ptr, target)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    construct_mouse_event_with_related_target_and_modifiers(
        scope,
        event_type,
        coordinates,
        button,
        buttons,
        related_target,
        modifiers,
    )
}

#[cfg(feature = "devtools")]
pub(crate) fn construct_mouse_event_with_detail_for_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    event_type: &str,
    coordinates: InputEventCoordinates,
    detail: i32,
    button: i32,
    buttons: i32,
    modifiers: u8,
) -> Option<v8::Local<'s, v8::Object>> {
    let context =
        crate::native_bridge::node::node_target_relevant_context(scope, runtime_ptr, target)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    construct_mouse_event_with_detail_and_modifiers(
        scope,
        event_type,
        coordinates,
        detail,
        button,
        buttons,
        modifiers,
    )
}

#[cfg(feature = "devtools")]
pub(crate) fn construct_wheel_event_for_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    event_type: &str,
    coordinates: InputEventCoordinates,
    delta_x: f64,
    delta_y: f64,
    buttons: i32,
    modifiers: u8,
    cancelable: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let context =
        crate::native_bridge::node::node_target_relevant_context(scope, runtime_ptr, target)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    // Wheel input does not change a mouse button.
    construct_wheel_event(
        scope,
        event_type,
        coordinates,
        delta_x,
        delta_y,
        0,
        buttons,
        modifiers,
        cancelable,
    )
}
