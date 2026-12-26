use super::*;
use crate::native_bridge::{OwnerDispatchScope, WindowDocumentTaskTarget};
use moli_layout::{LayoutError, LayoutScrollInput};
use std::{cell::Cell, rc::Rc};

pub(crate) fn perform_scrollbar_scroll_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    source: DomHandle,
    axis: moli_layout::LayoutScrollbarAxis,
    target: f64,
) -> bool {
    let (current_x, current_y) = node_scroll_position(unsafe { &*runtime_ptr }, source);
    let (target_x, target_y) = match axis {
        moli_layout::LayoutScrollbarAxis::Horizontal => (target, current_y),
        moli_layout::LayoutScrollbarAxis::Vertical => (current_x, target),
    };
    let document = unsafe { &*runtime_ptr }
        .dom_host()
        .owner_document_handle(source);
    let is_document_scroller = document.is_some_and(|document| {
        unsafe { &*runtime_ptr }
            .dom_host()
            .dom()
            .document_element_handle_for_document(document)
            == Some(source)
    });
    if is_document_scroller {
        apply_observable_window_scroll(
            scope,
            runtime_ptr,
            source,
            target_x,
            target_y,
            current_x,
            current_y,
        )
    } else {
        set_node_scroll_position(scope, runtime_ptr, source, target_x, target_y, true)
    }
}

/// Raw wheel events use the same scroll target selection as platform gestures.
pub(crate) fn perform_wheel_scroll_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    delta_x: f64,
    delta_y: f64,
) -> Result<bool, LayoutError> {
    let delta = wheel_delta(delta_x, delta_y);
    let target = select_wheel_scroll_input(unsafe { &*runtime_ptr }, handle, delta)?;
    Ok(target.is_some_and(|target| scroll_wheel_target(scope, runtime_ptr, target, delta)))
}

/// How far one key press scrolls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyboardScrollStep {
    Line,
    Page,
    Document,
}

/// The scroll of one key press.
#[derive(Clone, Copy, Debug)]
pub(crate) struct KeyboardScroll {
    pub(crate) step: KeyboardScrollStep,
    pub(crate) is_horizontal: bool,
    pub(crate) is_forward: bool,
    /// Space is typed text, which a frame doesn't hand on to its parent.
    pub(crate) is_space: bool,
}

/// Keys use the scroll chain of a wheel turned in their direction. The box
/// that takes the key then determines the distance.
pub(crate) fn perform_keyboard_scroll_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    start: DomHandle,
    scroll: KeyboardScroll,
) -> Result<bool, LayoutError> {
    let runtime = unsafe { &*runtime_ptr };
    let along_axis = |distance: f64| {
        let delta = if scroll.is_forward {
            distance
        } else {
            -distance
        };
        if scroll.is_horizontal {
            (delta, 0.0)
        } else {
            (0.0, delta)
        }
    };
    let Some(node) = select_wheel_scroll_input(runtime, start, along_axis(1.0))? else {
        return Ok(false);
    };

    let dom = runtime.dom_host();
    let leaves_frame = dom.owner_document_handle(node.source) != dom.owner_document_handle(start);
    if scroll.is_space && leaves_frame {
        return Ok(false);
    }

    let distance = keyboard_scroll_distance(node, scroll.step);
    Ok(scroll_wheel_target(
        scope,
        runtime_ptr,
        node,
        along_axis(distance),
    ))
}

/// The steps of Blink's `cc::ScrollUtils`. Pages and documents are vertical.
fn keyboard_scroll_distance(node: LayoutScrollInput<DomHandle>, step: KeyboardScrollStep) -> f64 {
    const PIXELS_PER_LINE: f64 = 40.0;
    const VISIBLE_FRACTION_PER_PAGE: f64 = 0.875;

    match step {
        KeyboardScrollStep::Line => PIXELS_PER_LINE,
        KeyboardScrollStep::Page => {
            let visible_height = f64::from(node.scrollport_size.height).round();
            (visible_height * VISIBLE_FRACTION_PER_PAGE)
                .floor()
                .max(1.0)
        }
        KeyboardScrollStep::Document => {
            f64::from(node.maximum_offset.y) - f64::from(node.minimum_offset.y)
        }
    }
}

fn wheel_delta(x: f64, y: f64) -> (f64, f64) {
    let finite = |delta: f64| if delta.is_finite() { delta } else { 0.0 };
    (finite(x), finite(y))
}

fn wheel_scroll_position(
    runtime: &PageScriptHost,
    node: LayoutScrollInput<DomHandle>,
) -> (f64, f64) {
    node.clamp_offset(node_scroll_position(runtime, node.source))
}

fn select_wheel_scroll_input(
    runtime: &PageScriptHost,
    mut handle: DomHandle,
    (delta_x, delta_y): (f64, f64),
) -> Result<Option<LayoutScrollInput<DomHandle>>, LayoutError> {
    if (delta_x, delta_y) == (0.0, 0.0) || !runtime.layout_policy().uses_real_layout() {
        return Ok(None);
    }
    runtime.ensure_observable_layout()?;
    let can_scroll = |current, minimum: f32, maximum: f32, delta| {
        delta > 0.0 && current < f64::from(maximum) || delta < 0.0 && current > f64::from(minimum)
    };
    let mut viewport = None;
    while runtime.dom_host().is_connected(handle) {
        let Some(document) = runtime.layout_document_for_source(handle) else {
            break;
        };
        let chain = runtime
            .with_latest_layout_tree_for_document(document, |tree| {
                tree.wheel_scroll_chain_for_source(handle)
            })
            .unwrap_or_default();
        for node in chain {
            let (x, y) = wheel_scroll_position(runtime, node);
            let can_scroll_x = node.allows_user_scroll[0]
                && can_scroll(x, node.minimum_offset.x, node.maximum_offset.x, delta_x);
            let can_scroll_y = node.allows_user_scroll[1]
                && can_scroll(y, node.minimum_offset.y, node.maximum_offset.y, delta_y);
            // Hold the boundary node if chaining is blocked. A reversal can
            // then move it without retargeting the gesture to another box.
            let stops_chain = (delta_x != 0.0 && !node.allows_scroll_chaining[0])
                || (delta_y != 0.0 && !node.allows_scroll_chaining[1]);
            if can_scroll_x || can_scroll_y || stops_chain {
                return Ok(Some(node));
            }
            if node.is_viewport {
                viewport = Some(node);
            }
        }
        // Continue from the active frame's element in its parent document.
        let Some(owner) = runtime.input_owner_for_document(document) else {
            break;
        };
        let OwnerDispatchScope::Child(frame) = owner.dispatch_scope() else {
            break;
        };
        handle = frame;
    }
    Ok(viewport)
}

fn scroll_wheel_target(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    node: LayoutScrollInput<DomHandle>,
    (delta_x, delta_y): (f64, f64),
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    let (x, y) = wheel_scroll_position(runtime, node);
    // Let nested scroll boxes and subframes consume their own gestures. At
    // the root, pan the visual viewport first and scroll only the remainder.
    #[cfg(feature = "molio")]
    let (delta_x, delta_y, panned) =
        if node.is_viewport && runtime.dom_host().document_element_handle() == Some(node.source) {
            let rest = runtime.pan_visual_viewport((delta_x, delta_y));
            (rest.0, rest.1, rest != (delta_x, delta_y))
        } else {
            (delta_x, delta_y, false)
        };
    #[cfg(not(feature = "molio"))]
    let panned = false;
    let apply = |current: f64, delta: f64, minimum: f32, maximum: f32, allowed| {
        if allowed {
            (current + delta).clamp(f64::from(minimum), f64::from(maximum))
        } else {
            current
        }
    };
    let target_x = apply(
        x,
        delta_x,
        node.minimum_offset.x,
        node.maximum_offset.x,
        node.allows_user_scroll[0],
    );
    let target_y = apply(
        y,
        delta_y,
        node.minimum_offset.y,
        node.maximum_offset.y,
        node.allows_user_scroll[1],
    );
    if target_x == x && target_y == y {
        return panned;
    }
    if node.is_viewport {
        apply_observable_window_scroll(scope, runtime_ptr, node.source, target_x, target_y, x, y)
    } else {
        set_node_scroll_position(scope, runtime_ptr, node.source, target_x, target_y, true)
    }
}

/// The scroller selected for both axes of one wheel transaction.
/// Keep this selection at a boundary and after the scroller is removed.
#[derive(Clone, Debug)]
pub(crate) enum WheelScrollTarget {
    Scroll(Option<LatchedScrollBox>),
    #[cfg(feature = "molio")]
    Pinch {
        position: (f64, f64),
        scale_delta: f64,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct LatchedScrollBox {
    source: DomHandle,
    document: DomHandle,
    owner: WindowDocumentTaskTarget,
    alive: Rc<Cell<bool>>,
}

pub(crate) fn select_wheel_scroll_target(
    runtime: &PageScriptHost,
    handle: DomHandle,
    delta_x: f64,
    delta_y: f64,
) -> Result<WheelScrollTarget, LayoutError> {
    let target = select_wheel_scroll_input(runtime, handle, wheel_delta(delta_x, delta_y))?;
    Ok(WheelScrollTarget::Scroll(target.and_then(|node| {
        let source = node.source;
        let document = runtime.dom_host().owner_document_handle(source)?;
        let owner = runtime.input_owner_for_document(document)?;
        Some(LatchedScrollBox {
            source,
            document,
            owner,
            alive: runtime.watch_wheel_scroll_target(document, owner, source)?,
        })
    })))
}

pub(crate) fn perform_latched_wheel_scroll_default_action(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: &WheelScrollTarget,
    delta_x: f64,
    delta_y: f64,
) -> Result<bool, LayoutError> {
    let target = match target {
        WheelScrollTarget::Scroll(Some(target)) => target,
        WheelScrollTarget::Scroll(None) => return Ok(false),
        #[cfg(feature = "molio")]
        WheelScrollTarget::Pinch {
            position,
            scale_delta,
        } => {
            let runtime = unsafe { &*runtime_ptr };
            let old = runtime.pinch_zoom();
            let rest = runtime.magnify_viewport(*position, *scale_delta);
            if rest != (0., 0.)
                && let Some(root) = runtime.dom_host().document_element_handle()
            {
                perform_wheel_scroll_default_action(scope, runtime_ptr, root, rest.0, rest.1)?;
            }
            return Ok(old != unsafe { &*runtime_ptr }.pinch_zoom());
        }
    };
    if !target.alive.get() {
        return Ok(false);
    }
    let source = target.source;
    let runtime = unsafe { &*runtime_ptr };
    if runtime.input_document_for_owner(target.owner) != Some(target.document)
        || !runtime.dom_host().is_connected(source)
        || runtime.dom_host().owner_document_handle(source) != Some(target.document)
    {
        target.alive.set(false);
        return Ok(false);
    }
    // Publishing layout can retire the latched box before its range is read.
    runtime.ensure_observable_layout()?;
    let input = runtime
        .with_latest_layout_tree_for_document(target.document, |tree| {
            tree.scroll_input_for_source(source)
        })
        .flatten();
    let Some(input) = input.filter(|_| target.alive.get()) else {
        target.alive.set(false);
        return Ok(false);
    };
    Ok(scroll_wheel_target(
        scope,
        runtime_ptr,
        input,
        wheel_delta(delta_x, delta_y),
    ))
}
