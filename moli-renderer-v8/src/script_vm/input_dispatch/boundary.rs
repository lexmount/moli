use super::*;

/// Out/over bubble from the hit targets. Leave/enter are delivered separately
/// to the two branches below their common flat-tree ancestor.
fn dispatch_boundaries(
    runtime_ptr: *mut PageScriptHost,
    transition: BoundaryTransition,
    position: InputPosition,
    sampled: Option<&PublishedFrameGeometry>,
    [out, leave, over, enter]: [&str; 4],
    mut dispatch: impl FnMut(&str, DomHandle, Option<DomHandle>, InputEventCoordinates),
) {
    let BoundaryTransition { from, to: current } = transition;
    // Nodes in a retired frame can still be connected to their old Document.
    // Do not dispatch into that realm or expose it as the new relatedTarget.
    let previous = from
        .target()
        .filter(|&node| InputDocument::for_target(unsafe { &*runtime_ptr }, node).is_some());
    let coordinates_for = |target| position.for_target(unsafe { &*runtime_ptr }, target, sampled);
    let previous_coordinates = previous.map(coordinates_for).unwrap_or_default();
    let coordinates = current.map(coordinates_for).unwrap_or_default();
    let connected = |target| unsafe { &*runtime_ptr }.dom_host().is_connected(target);
    if let Some(previous) = previous
        && matches!(from, BoundaryOrigin::Hit(_))
        && connected(previous)
    {
        dispatch(out, previous, current, previous_coordinates);
    }

    // An out listener can change the tree. Freeze both paths before invoking
    // any leave/enter listeners, without borrowing the DOM across callbacks.
    let chain = |target: Option<DomHandle>| {
        let dom = unsafe { &*runtime_ptr }.dom_host();
        std::iter::successors(target.filter(|&node| connected(node)), |node| {
            dom.flat_tree_parent(*node)
        })
        .collect::<Vec<_>>()
    };
    let mut exited = chain(previous);
    let mut entered = chain(current);
    while !exited.is_empty() && exited.last() == entered.last() {
        exited.pop();
        entered.pop();
    }
    for target in exited {
        dispatch(leave, target, current, previous_coordinates);
    }
    if let Some(current) = current {
        dispatch(over, current, previous, coordinates);
    }
    for target in entered.into_iter().rev() {
        dispatch(enter, target, previous, coordinates);
    }
}

impl PreparedPointerEvent<'_> {
    pub(super) fn update_boundary(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        target: Option<DomHandle>,
        position: InputPosition,
        sampled: Option<&PublishedFrameGeometry>,
    ) {
        let Some(change) =
            unsafe { &mut *runtime_ptr }.move_pointer_boundary(self.pointer.pointer_id, target)
        else {
            return;
        };
        dispatch_boundaries(
            runtime_ptr,
            change,
            position,
            sampled,
            ["pointerout", "pointerleave", "pointerover", "pointerenter"],
            |name, target, related, coordinates| {
                let related = related_target_value(scope, related);
                let boundary = Self {
                    coordinates,
                    ..self
                };
                if let Some(event) = boundary.construct_with_related_target(scope, name, related) {
                    let _ = dispatch_public_event(scope, runtime_ptr, target, event);
                }
            },
        );
    }
}

pub(super) fn update_mouse_boundary(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: Option<DomHandle>,
    position: InputPosition,
    sampled: Option<&PublishedFrameGeometry>,
    button: i32,
    buttons: i32,
    modifiers: u8,
) {
    let Some(change) = unsafe { &mut *runtime_ptr }.move_mouse_boundary(target) else {
        return;
    };
    dispatch_boundaries(
        runtime_ptr,
        change,
        position,
        sampled,
        ["mouseout", "mouseleave", "mouseover", "mouseenter"],
        |name, target, related, coordinates| {
            let related_value = related_target_value(scope, related);
            if let Some(event) = construct_mouse_event_with_related_target_for_target(
                scope,
                runtime_ptr,
                target,
                name,
                coordinates,
                button,
                buttons,
                related_value,
                modifiers,
            ) {
                let _ = dispatch_public_event(scope, runtime_ptr, target, event);
            }
            // Shared ancestors are excluded by the boundary walk. Canceling
            // mouseover or mouseout does not cancel the interest event.
            crate::native_bridge::element::update_hover_interest(
                scope,
                runtime_ptr,
                name,
                target,
                related,
            );
        },
    );
}
