use super::*;

fn hit_after_callbacks(
    host: &crate::native_bridge::PageScriptHost,
    x: f64,
    y: f64,
) -> Result<Option<crate::native_bridge::element::InputHit>> {
    // Coordinate input shares the published tree. Only a cold start may
    // build layout; callbacks do not change the snapshot's refresh lifecycle.
    Ok(observable_input_hit_test(
        host,
        host.document_handle(),
        moli_layout::LayoutPoint::new(x as f32, y as f32),
    )?)
}

fn coordinates(
    hit: crate::native_bridge::element::InputHit,
    x: f64,
    y: f64,
) -> InputEventCoordinates {
    InputPosition::headless(x, y).coordinates(Some(hit.root_to_frame))
}

fn transition(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    previous: Option<crate::native_bridge::element::InputHit>,
    current: Option<crate::native_bridge::element::InputHit>,
    x: f64,
    y: f64,
    mouse_hover: &mut Option<HoverTarget>,
) {
    let captured = current
        .map(|hit| HoverTarget::capture(unsafe { &*runtime_ptr }, hit.handle, hit.root_to_frame));
    unsafe { &mut *runtime_ptr }.set_hovered_element_for_input(current.map(|hit| hit.handle));
    dispatch_mouse_boundary_events(
        scope,
        runtime_ptr,
        previous.map(|hit| hit.handle),
        current.map(|hit| hit.handle),
        previous.map_or(InputEventCoordinates::from_root(x, y), |hit| {
            coordinates(hit, x, y)
        }),
        current.map_or(InputEventCoordinates::from_root(x, y), |hit| {
            coordinates(hit, x, y)
        }),
        0,
        0,
        0,
    );
    *mouse_hover = captured;
}

fn tap_event_coordinates(
    host: &PageScriptHost,
    position: InputPosition,
    hit: crate::native_bridge::element::InputHit,
) -> Result<Option<InputEventCoordinates>> {
    if !host.layout_policy().is_realtime() {
        return Ok(Some(position.coordinates(Some(hit.root_to_frame))));
    }
    let dom = host.dom_host();
    let Some(document) = dom
        .owner_document_handle(hit.handle)
        .filter(|_| dom.is_connected(hit.handle))
    else {
        return Ok(None);
    };
    if document != host.document_handle() {
        // A listener can publish its own layout while leaving a nested frame's
        // viewport unresolved. Settle the event's frame path before sampling it.
        host.ensure_observable_document_layout(document)?;
    }
    Ok(host
        .input_frame_transform(document, None)
        .map(|transform| position.coordinates(Some(transform))))
}

pub(super) fn dispatch_touch_tap_activation(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    tap: PendingTouchTap,
    x: f64,
    y: f64,
    mouse_hover: &mut Option<HoverTarget>,
) -> Result<(RendererInputDispatchOutcome, Option<DomHandle>)> {
    let position = InputPosition::headless(x, y);
    let coordinates = |hit| tap_event_coordinates(unsafe { &*runtime_ptr }, position, hit);
    let clear_hover = |mouse_hover: &mut Option<HoverTarget>| {
        unsafe { &mut *runtime_ptr }.set_hovered_element_for_input(None);
        *mouse_hover = None;
        Ok((input_dispatch_outcome(true), None))
    };
    let mut hover = mouse_hover
        .as_ref()
        .filter(|target| {
            unsafe { &*runtime_ptr }
                .dom_host()
                .is_connected(target.handle)
        })
        .map(|target| crate::native_bridge::element::InputHit {
            handle: target.handle,
            root_to_frame: target.root_to_frame,
        });
    if !touch_tap_is_live(unsafe { &*runtime_ptr }, tap) {
        return Ok((input_dispatch_outcome(true), hover.map(|hit| hit.handle)));
    }
    let initial = hit_after_callbacks(unsafe { &*runtime_ptr }, x, y)?;
    transition(scope, runtime_ptr, hover, initial, x, y, mouse_hover);
    hover = initial;
    let Some(mut hit) = initial else {
        return Ok((input_dispatch_outcome(true), None));
    };
    if is_disabled_form_control(unsafe { &*runtime_ptr }, hit.handle) {
        return Ok((input_dispatch_outcome(true), Some(hit.handle)));
    }
    let pressed;
    if !tap.suppress_mouse {
        if !touch_tap_is_live(unsafe { &*runtime_ptr }, tap) {
            return Ok((input_dispatch_outcome(true), Some(hit.handle)));
        }
        let Some(event_coordinates) = coordinates(hit)? else {
            return clear_hover(mouse_hover);
        };
        if let Some(event) = construct_mouse_event_with_detail_for_target(
            scope,
            runtime_ptr,
            hit.handle,
            "mousemove",
            event_coordinates,
            0,
            0,
            0,
            0,
        ) {
            let _ = dispatch_public_event(scope, runtime_ptr, hit.handle, event);
        }
        if !touch_tap_is_live(unsafe { &*runtime_ptr }, tap) {
            return Ok((input_dispatch_outcome(true), None));
        }
        let next = hit_after_callbacks(unsafe { &*runtime_ptr }, x, y)?;
        transition(scope, runtime_ptr, hover, next, x, y, mouse_hover);
        hover = next;
        let Some(next) = next else {
            return Ok((input_dispatch_outcome(true), None));
        };
        hit = next;
        if !touch_tap_is_live(unsafe { &*runtime_ptr }, tap)
            || is_disabled_form_control(unsafe { &*runtime_ptr }, hit.handle)
        {
            return Ok((input_dispatch_outcome(true), Some(hit.handle)));
        }
        pressed = hit.handle;
        let Some(event_coordinates) = coordinates(hit)? else {
            return clear_hover(mouse_hover);
        };
        if let Some(event) = construct_mouse_event_with_detail_for_target(
            scope,
            runtime_ptr,
            hit.handle,
            "mousedown",
            event_coordinates,
            1,
            0,
            1,
            0,
        ) && dispatch_public_event(scope, runtime_ptr, hit.handle, event).allows_default()
        {
            if !touch_tap_is_live(unsafe { &*runtime_ptr }, tap) {
                return Ok((input_dispatch_outcome(true), None));
            }
            perform_mouse_focus_default_action(scope, runtime_ptr, hit.handle);
        }
        if !touch_tap_is_live(unsafe { &*runtime_ptr }, tap) {
            return Ok((input_dispatch_outcome(true), None));
        }
        let next = hit_after_callbacks(unsafe { &*runtime_ptr }, x, y)?;
        transition(scope, runtime_ptr, hover, next, x, y, mouse_hover);
        hover = next;
        let Some(next) = next else {
            return Ok((input_dispatch_outcome(true), None));
        };
        hit = next;
        if !touch_tap_is_live(unsafe { &*runtime_ptr }, tap) {
            return Ok((input_dispatch_outcome(true), Some(hit.handle)));
        }
        let Some(event_coordinates) = coordinates(hit)? else {
            return clear_hover(mouse_hover);
        };
        if let Some(event) = construct_mouse_event_with_detail_for_target(
            scope,
            runtime_ptr,
            hit.handle,
            "mouseup",
            event_coordinates,
            1,
            0,
            0,
            0,
        ) {
            let _ = dispatch_public_event(scope, runtime_ptr, hit.handle, event);
        }
    } else {
        pressed = hit.handle;
    }
    let host = unsafe { &*runtime_ptr };
    if !touch_tap_is_live(host, tap)
        || !host.dom_host().is_connected(pressed)
        || host.dom_host().owner_document_handle(pressed) != Some(tap.document)
        || host.dom_host().owner_document_handle(hit.handle) != Some(tap.document)
    {
        return Ok((input_dispatch_outcome(true), hover.map(|hit| hit.handle)));
    }
    let Some(target) =
        crate::native_bridge::common_flat_tree_ancestor(host.dom_host(), pressed, hit.handle)
    else {
        return Ok((input_dispatch_outcome(true), hover.map(|hit| hit.handle)));
    };
    let Some(event_coordinates) = coordinates(hit)? else {
        return clear_hover(mouse_hover);
    };
    let outcome = activate_handle_after_touch_release(
        scope,
        runtime_ptr,
        target,
        event_coordinates,
        touch_pointer_id(tap.id),
    );
    Ok((outcome, hover.map(|hit| hit.handle)))
}
