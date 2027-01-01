use super::*;
use crate::native_bridge::element::disabled_control_blocks_click;
use std::time::{Duration, Instant};

// Raw touch contacts arrive without the click count supplied by mouse input.
const MULTI_TAP_INTERVAL: Duration = Duration::from_millis(400);
const MULTI_TAP_DISTANCE: f64 = 20.0;
const LONG_PRESS_DELAY_MS: u64 = 500;

impl PageScriptHost {
    pub(in crate::script_vm) fn clear_touch_tap(&mut self) {
        if let Some(TouchTapState::Pending(tap)) = self.touch_tap.take()
            && let Some((timer, _)) = tap.long_press
        {
            self.cancel_timer(timer.get());
        }
    }
}

fn long_press<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let Some(host_ptr) = crate::util::context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let host = unsafe { &mut *host_ptr };
    let Some(TouchTapState::Pending(tap)) = &mut host.touch_tap else {
        return;
    };
    let Some((_, source)) = tap.long_press.take() else {
        return;
    };
    let tap = *tap;
    if !touch_tap_is_live(host, tap) {
        host.clear_touch_tap();
        return;
    }
    let point = LayoutPoint::new(tap.start_x as f32, tap.start_y as f32);
    if let Err(error) = document_selection::long_press(scope, host_ptr, tap.target, source, point) {
        tracing::debug!(%error, "could not resolve long press selection");
    }
}

impl PendingTouchTap {
    pub(super) fn schedule_long_press(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host: &mut PageScriptHost,
        source: DomHandle,
    ) {
        self.long_press = v8::Function::new(scope, long_press).and_then(|callback| {
            host.queue_internal_task_after(scope, callback, LONG_PRESS_DELAY_MS)
                .map(|timer| (timer, source))
        });
    }

    fn click_count_for(self, target: DomHandle) -> i32 {
        if self.target == target {
            self.click_count
        } else {
            1
        }
    }
}

pub(super) fn next_click_count(
    previous: Option<TouchTapState>,
    target: DomHandle,
    document: DomHandle,
    x: f64,
    y: f64,
) -> i32 {
    if let Some(TouchTapState::Clicked {
        target: last_target,
        document: last_document,
        x: last_x,
        y: last_y,
        at,
        count,
    }) = previous
        && target == last_target
        && document == last_document
        && at.elapsed() <= MULTI_TAP_INTERVAL
        && (x - last_x).powi(2) + (y - last_y).powi(2) <= MULTI_TAP_DISTANCE.powi(2)
    {
        // Chromium starts a fresh sequence after a triple tap.
        count % 3 + 1
    } else {
        1
    }
}

fn hit_after_callbacks(
    host: &crate::native_bridge::PageScriptHost,
    x: f64,
    y: f64,
) -> Result<Option<InputHit>, moli_layout::LayoutError> {
    // Coordinate input shares the published tree. Only a cold start may
    // build layout; callbacks do not change the snapshot's refresh lifecycle.
    observable_input_hit_test(
        host,
        host.document_handle(),
        moli_layout::LayoutPoint::new(x as f32, y as f32),
    )
}

fn transition(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    current: Option<InputHit>,
    position: InputPosition,
) {
    unsafe { &mut *runtime_ptr }.set_hovered_element_for_input(current.map(|hit| hit.handle));
    update_mouse_boundary(scope, runtime_ptr, current, position, 0, 0, 0);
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

impl TouchTapRelease {
    fn click_target(&self, host: &PageScriptHost, tap: PendingTouchTap) -> Option<DomHandle> {
        let dom = host.dom_host();
        if !dom.is_connected(self.target)
            || dom.owner_document_handle(self.target) != Some(tap.document)
        {
            return None;
        }
        // A listener may have detached the contact or moved it to another
        // subtree. Only use its former parent if pointerup reached that parent.
        if tap.removed_from == Some(self.target) {
            return Some(self.target);
        }
        if !dom.is_connected(tap.target) {
            return None;
        }
        // Use the pointer targets and the tree at click time. Compatibility
        // mousedown and mouseup are hit-tested separately and may be suppressed.
        if self.captured {
            Some(self.target)
        } else {
            crate::native_bridge::common_flat_tree_ancestor(dom, tap.target, self.target)
        }
    }
}

pub(super) fn dispatch_touch_tap_activation(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    tap: PendingTouchTap,
    release: TouchTapRelease,
) -> Result<(RendererInputDispatchOutcome, Option<TouchTapState>)> {
    // A compatibility mouse sequence supersedes the stationary sample.
    unsafe { &mut *runtime_ptr }.set_hover_sample(None);
    let position = release.position;
    let (x, y) = position.root;
    let coordinates = move |hit| tap_event_coordinates(unsafe { &*runtime_ptr }, position, hit);
    let clear_hover = move || {
        unsafe { &mut *runtime_ptr }.set_hovered_element_for_input(None);
        let _ = unsafe { &mut *runtime_ptr }.move_mouse_boundary(None);
        Ok((input_dispatch_outcome(true), None))
    };
    // Compatibility mouse events can still reach a live release target
    // even when the original touch target no longer qualifies for a click.
    let can_send_mouse = |host: &PageScriptHost| {
        let dom = host.dom_host();
        touch_tap_document_is_live(host, tap)
            && (dom.is_connected(tap.target)
                || (dom.is_connected(release.target)
                    && dom.owner_document_handle(release.target) == Some(tap.document)))
    };
    if !can_send_mouse(unsafe { &*runtime_ptr }) {
        return Ok((input_dispatch_outcome(true), None));
    }
    let initial = hit_after_callbacks(unsafe { &*runtime_ptr }, x, y)?;
    transition(scope, runtime_ptr, initial, position);
    let Some(mut hit) = initial else {
        return Ok((input_dispatch_outcome(true), None));
    };
    if disabled_control_blocks_click(unsafe { &*runtime_ptr }, hit.handle) {
        return Ok((input_dispatch_outcome(true), None));
    }
    let pressed;
    if !tap.suppress_mouse {
        if !can_send_mouse(unsafe { &*runtime_ptr }) {
            return Ok((input_dispatch_outcome(true), None));
        }
        let Some(event_coordinates) = coordinates(hit)? else {
            return clear_hover();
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
        if !can_send_mouse(unsafe { &*runtime_ptr }) {
            return Ok((input_dispatch_outcome(true), None));
        }
        let next = hit_after_callbacks(unsafe { &*runtime_ptr }, x, y)?;
        transition(scope, runtime_ptr, next, position);
        let Some(next) = next else {
            return Ok((input_dispatch_outcome(true), None));
        };
        hit = next;
        if !can_send_mouse(unsafe { &*runtime_ptr })
            || disabled_control_blocks_click(unsafe { &*runtime_ptr }, hit.handle)
        {
            return Ok((input_dispatch_outcome(true), None));
        }
        pressed = hit.handle;
        let Some(press_document) = InputDocument::for_target(unsafe { &*runtime_ptr }, pressed)
        else {
            return Ok((input_dispatch_outcome(true), None));
        };
        let Some(event_coordinates) = coordinates(hit)? else {
            return clear_hover();
        };
        if let Some(event) = construct_mouse_event_with_detail_for_target(
            scope,
            runtime_ptr,
            hit.handle,
            "mousedown",
            event_coordinates,
            tap.click_count_for(hit.handle),
            0,
            1,
            0,
        ) && dispatch_public_event(scope, runtime_ptr, hit.handle, event).allows_default()
            && touch_tap_is_live(unsafe { &*runtime_ptr }, tap)
            && press_document.contains(unsafe { &*runtime_ptr }, pressed)
        {
            focus_on_primary_press(scope, runtime_ptr, hit.handle);
        }
        // Removing the pressed node cancels its click, but the live document
        // still gets a mouseup at the current hit.
        if !press_document.is_current(unsafe { &*runtime_ptr }) {
            return Ok((input_dispatch_outcome(true), None));
        }
        let next = match hit_after_callbacks(unsafe { &*runtime_ptr }, x, y) {
            Err(moli_layout::LayoutError::NoLayoutSnapshot) => return clear_hover(),
            result => result?,
        };
        transition(scope, runtime_ptr, next, position);
        let Some(next) = next else {
            return Ok((input_dispatch_outcome(true), None));
        };
        hit = next;
        if !press_document.contains(unsafe { &*runtime_ptr }, hit.handle) {
            return Ok((input_dispatch_outcome(true), None));
        }
        let Some(event_coordinates) = coordinates(hit)? else {
            return clear_hover();
        };
        if let Some(event) = construct_mouse_event_with_detail_for_target(
            scope,
            runtime_ptr,
            hit.handle,
            "mouseup",
            event_coordinates,
            tap.click_count_for(hit.handle),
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
    if !touch_tap_document_is_live(host, tap)
        || !host.dom_host().is_connected(pressed)
        || host.dom_host().owner_document_handle(pressed) != Some(tap.document)
        || host.dom_host().owner_document_handle(hit.handle) != Some(tap.document)
    {
        return Ok((input_dispatch_outcome(true), None));
    }
    let Some(target) = release.click_target(host, tap) else {
        return Ok((input_dispatch_outcome(true), None));
    };
    let Some(event_coordinates) = coordinates(hit)? else {
        return clear_hover();
    };
    if disabled_control_blocks_click(host, target) {
        return Ok((input_dispatch_outcome(false), None));
    }
    let count = tap.click_count_for(target);
    let at = Instant::now();
    let outcome = activate_handle_after_touch_release(
        scope,
        runtime_ptr,
        target,
        event_coordinates,
        touch_pointer_id(tap.id),
        count,
    );
    // click and dblclick still fire when pointerdown suppresses compatibility mouse events.
    if count == 2 {
        dispatch_double_click(
            scope,
            runtime_ptr,
            target,
            event_coordinates,
            count,
            0,
            0,
            0,
        );
    }
    Ok((
        outcome,
        Some(TouchTapState::Clicked {
            target,
            document: tap.document,
            x,
            y,
            at,
            count,
        }),
    ))
}
