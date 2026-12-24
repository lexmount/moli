use super::{PageScriptHost, StyleObservation, dispatch_text_control_event, geometry};
use crate::{
    document_runtime::DomHandle,
    dom::forms::{InputType, range_value_from_user_input},
    native_bridge::node_owner_document_relevant_context,
};

pub(crate) fn drag_to(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    target: DomHandle,
    x: f64,
    y: f64,
) {
    let host = unsafe { &*host_ptr };
    let dom = host.dom_host();
    let Some(input) = dom.element(target) else {
        return;
    };
    if !dom.is_connected(target) || dom.dom().is_disabled_form_control(target) {
        return;
    }
    let Ok(rect) = geometry::read_bounding_client_rect(host, target) else {
        return;
    };
    let mode = {
        let mut styles = StyleObservation::new(host);
        let Some(style) = styles.read(target).computed_values() else {
            return;
        };
        style.writing_mode
    };
    let (offset, length, forward) = if mode.is_vertical() {
        (y - rect.top, rect.height, mode.is_inline_tb())
    } else {
        (x - rect.left, rect.width, mode.is_bidi_ltr())
    };
    if length <= 0.0 {
        return;
    }
    let position = offset / length;
    let fraction = if forward { position } else { 1.0 - position };
    let Some(value) = range_value_from_user_input(input.input_step_state(), fraction) else {
        return;
    };
    let old = input.input_value_str();
    if value == old {
        return;
    }
    let replaced = 0..old.len() as u32;
    let host = unsafe { &mut *host_ptr };
    if !host.set_input_value_from_user_edit(target, value, replaced) {
        return;
    }
    // The press owns the edit until release. Blur must not independently
    // commit a moved slider or dispatch a second change.
    host.take_text_control_change_commit(target);
    send_event(scope, host_ptr, target, "input");
}

pub(crate) fn recheck_drag(scope: &mut v8::PinScope<'_, '_>, host_ptr: *mut PageScriptHost) {
    let host = unsafe { &*host_ptr };
    let Some(target) = host.range_drag_target() else {
        return;
    };
    if host
        .dom_host()
        .element(target)
        .is_none_or(|element| element.input_type() != InputType::Range)
    {
        unsafe { &mut *host_ptr }.take_range_drag();
    } else if host.dom_host().dom().is_disabled_form_control(target) {
        finish_drag(scope, host_ptr);
    }
}

pub(crate) fn finish_drag(scope: &mut v8::PinScope<'_, '_>, host_ptr: *mut PageScriptHost) {
    let host = unsafe { &mut *host_ptr };
    let Some((target, start)) = host.take_range_drag() else {
        return;
    };
    if host
        .dom_host()
        .element(target)
        .is_some_and(|input| input.input_value_str() != start)
    {
        host.set_user_validity(target, true);
        send_event(scope, host_ptr, target, "change");
    }
}

fn send_event(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    target: DomHandle,
    name: &str,
) {
    if let Some(context) = node_owner_document_relevant_context(scope, host_ptr, target) {
        let scope = &mut v8::ContextScope::new(scope, context);
        dispatch_text_control_event(scope, host_ptr, target, name);
    }
}
