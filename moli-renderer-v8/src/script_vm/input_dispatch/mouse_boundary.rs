use super::*;

#[derive(Clone, Copy)]
pub(super) enum BoundaryOrigin {
    Hit(Option<DomHandle>),
    // The parent anchors the leave path, but was never itself the hit target
    // for the bubbling out event.
    RemovedChildOf(DomHandle),
}

impl BoundaryOrigin {
    pub(super) fn target(self) -> Option<DomHandle> {
        match self {
            Self::Hit(target) => target,
            Self::RemovedChildOf(parent) => Some(parent),
        }
    }

    pub(super) fn with_target(self, target: Option<DomHandle>) -> Self {
        if self.target() == target {
            self
        } else {
            Self::Hit(target)
        }
    }
}

/// Out/over bubble from the hit targets. Leave/enter are delivered separately
/// to the two branches below their common flat-tree ancestor.
fn dispatch_boundaries(
    runtime_ptr: *mut PageScriptHost,
    origin: BoundaryOrigin,
    current: Option<DomHandle>,
    previous_coordinates: InputEventCoordinates,
    coordinates: InputEventCoordinates,
    [out, leave, over, enter]: [&str; 4],
    mut dispatch: impl FnMut(&str, DomHandle, Option<DomHandle>, InputEventCoordinates),
) {
    let previous = origin.target();
    if previous == current {
        return;
    }
    let connected = |target| unsafe { &*runtime_ptr }.dom_host().is_connected(target);
    if let BoundaryOrigin::Hit(Some(previous)) = origin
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

pub(super) fn dispatch_pointer_boundary_events(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    previous: BoundaryOrigin,
    current: Option<DomHandle>,
    data: PreparedPointerEvent<'_>,
    previous_coordinates: Option<InputEventCoordinates>,
) {
    dispatch_boundaries(
        runtime_ptr,
        previous,
        current,
        previous_coordinates.unwrap_or(data.coordinates),
        data.coordinates,
        ["pointerout", "pointerleave", "pointerover", "pointerenter"],
        |name, target, related, coordinates| {
            let related = related_target_value(scope, related);
            let boundary = PreparedPointerEvent {
                coordinates,
                ..data
            };
            if let Some(event) = boundary.construct_with_related_target(scope, name, related) {
                let _ = dispatch_public_event(scope, runtime_ptr, target, event);
            }
        },
    );
}

pub(super) fn dispatch_mouse_boundary_events(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut crate::native_bridge::PageScriptHost,
    previous: BoundaryOrigin,
    current: Option<DomHandle>,
    previous_coordinates: InputEventCoordinates,
    coordinates: InputEventCoordinates,
    button: i32,
    buttons: i32,
    modifiers: u8,
) {
    dispatch_boundaries(
        runtime_ptr,
        previous,
        current,
        previous_coordinates,
        coordinates,
        ["mouseout", "mouseleave", "mouseover", "mouseenter"],
        |name, target, related, coordinates| {
            let related = related_target_value(scope, related);
            if let Some(event) = construct_mouse_event_with_related_target_for_target(
                scope,
                runtime_ptr,
                target,
                name,
                coordinates,
                button,
                buttons,
                related,
                modifiers,
            ) {
                let _ = dispatch_public_event(scope, runtime_ptr, target, event);
            }
        },
    );
}
