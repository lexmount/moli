use super::*;
use std::time::{Duration, Instant};

// Raw touch contacts arrive without the click count supplied by mouse input.
const MULTI_TAP_INTERVAL: Duration = Duration::from_millis(400);
const MULTI_TAP_DISTANCE: f64 = 20.0;

impl PendingTouchTap {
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

fn update_tap_hover(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    position: InputPosition,
) -> Result<(Option<DomHandle>, Option<Rc<PublishedFrameGeometry>>), moli_layout::LayoutError> {
    let (current, fallback_sample) = {
        let host = unsafe { &*runtime_ptr };
        let hit = observable_input_hit_test(host, host.document_handle(), position.layout_point())?;
        // Keep the projection available if a boundary listener clears the publication.
        (hit, host.published_frame_geometry())
    };
    unsafe { &mut *runtime_ptr }.set_hovered_element_for_input(current);
    update_mouse_boundary(
        scope,
        runtime_ptr,
        current,
        position,
        fallback_sample.as_deref(),
        0,
        0,
        0,
    );
    Ok((current, fallback_sample))
}

fn tap_event_coordinates(
    host: &PageScriptHost,
    position: InputPosition,
    target: DomHandle,
    fallback_sample: Option<&PublishedFrameGeometry>,
) -> Result<Option<InputEventCoordinates>> {
    if !host.layout_policy().is_realtime() {
        return Ok(Some(position.for_target(host, target, fallback_sample)));
    }
    let dom = host.dom_host();
    let Some(document) = dom
        .owner_document_handle(target)
        .filter(|_| dom.is_connected(target))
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
    completed_tap: &mut Option<TouchTapState>,
) -> Result<RendererInputDispatchOutcome> {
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
        return Ok(input_dispatch_outcome(true));
    }
    unsafe { &mut *runtime_ptr }.set_hover_sample(None);
    let position = release.position;
    let (x, y) = position.root;
    let coordinates = |target, sample: Option<&PublishedFrameGeometry>| {
        tap_event_coordinates(unsafe { &*runtime_ptr }, position, target, sample)
    };
    let clear_hover = || {
        let host = unsafe { &mut *runtime_ptr };
        host.set_hovered_element_for_input(None);
        host.move_mouse_boundary(None);
        Ok(input_dispatch_outcome(true))
    };
    let (mut hover, mut fallback_sample) = update_tap_hover(scope, runtime_ptr, position)?;
    let Some(mut hit) = hover else {
        return Ok(input_dispatch_outcome(true));
    };
    if is_disabled_form_control(unsafe { &*runtime_ptr }, hit) {
        return Ok(input_dispatch_outcome(true));
    }
    let pressed;
    if !tap.suppress_mouse {
        if !can_send_mouse(unsafe { &*runtime_ptr }) {
            return Ok(input_dispatch_outcome(true));
        }
        let Some(event_coordinates) = coordinates(hit, fallback_sample.as_deref())? else {
            return clear_hover();
        };
        if let Some(event) = construct_mouse_event_with_detail_for_target(
            scope,
            runtime_ptr,
            hit,
            "mousemove",
            event_coordinates,
            0,
            0,
            0,
            0,
        ) {
            let _ = dispatch_public_event(scope, runtime_ptr, hit, event);
        }
        if !can_send_mouse(unsafe { &*runtime_ptr }) {
            return Ok(input_dispatch_outcome(true));
        }
        (hover, fallback_sample) = update_tap_hover(scope, runtime_ptr, position)?;
        let Some(next) = hover else {
            return Ok(input_dispatch_outcome(true));
        };
        hit = next;
        if !can_send_mouse(unsafe { &*runtime_ptr })
            || is_disabled_form_control(unsafe { &*runtime_ptr }, hit)
        {
            return Ok(input_dispatch_outcome(true));
        }
        pressed = hit;
        let Some(press_document) = InputDocument::for_target(unsafe { &*runtime_ptr }, pressed)
        else {
            return Ok(input_dispatch_outcome(true));
        };
        let Some(event_coordinates) = coordinates(hit, fallback_sample.as_deref())? else {
            return clear_hover();
        };
        if let Some(event) = construct_mouse_event_with_detail_for_target(
            scope,
            runtime_ptr,
            hit,
            "mousedown",
            event_coordinates,
            tap.click_count_for(hit),
            0,
            1,
            0,
        ) && dispatch_public_event(scope, runtime_ptr, hit, event).allows_default()
            && touch_tap_is_live(unsafe { &*runtime_ptr }, tap)
            && press_document.contains(unsafe { &*runtime_ptr }, pressed)
        {
            perform_mouse_focus_default_action(scope, runtime_ptr, hit);
        }
        // Removing the pressed node cancels its click, but the live document
        // still gets a mouseup at the point now exposed under the finger.
        if !press_document.is_current(unsafe { &*runtime_ptr }) {
            return Ok(input_dispatch_outcome(true));
        }
        (hover, fallback_sample) = match update_tap_hover(scope, runtime_ptr, position) {
            // Replacing the document root can retire the entire snapshot.
            Err(moli_layout::LayoutError::NoLayoutSnapshot) => return clear_hover(),
            result => result?,
        };
        let Some(next) = hover else {
            return Ok(input_dispatch_outcome(true));
        };
        hit = next;
        if !press_document.contains(unsafe { &*runtime_ptr }, hit) {
            return Ok(input_dispatch_outcome(true));
        }
        let Some(event_coordinates) = coordinates(hit, fallback_sample.as_deref())? else {
            return clear_hover();
        };
        if let Some(event) = construct_mouse_event_with_detail_for_target(
            scope,
            runtime_ptr,
            hit,
            "mouseup",
            event_coordinates,
            tap.click_count_for(hit),
            0,
            0,
            0,
        ) {
            let _ = dispatch_public_event(scope, runtime_ptr, hit, event);
        }
    } else {
        pressed = hit;
    }
    let host = unsafe { &*runtime_ptr };
    if !touch_tap_document_is_live(host, tap)
        || !host.dom_host().is_connected(pressed)
        || host.dom_host().owner_document_handle(pressed) != Some(tap.document)
        || host.dom_host().owner_document_handle(hit) != Some(tap.document)
    {
        return Ok(input_dispatch_outcome(true));
    }
    let Some(target) = release.click_target(host, tap) else {
        return Ok(input_dispatch_outcome(true));
    };
    let Some(event_coordinates) = coordinates(hit, fallback_sample.as_deref())? else {
        return clear_hover();
    };
    if is_disabled_form_control(host, target) {
        return Ok(input_dispatch_outcome(true));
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
    *completed_tap = Some(TouchTapState::Clicked {
        target,
        document: tap.document,
        x,
        y,
        at,
        count,
    });
    Ok(outcome)
}
