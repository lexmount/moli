use super::*;

/// Out/over bubble from the hit targets. Leave/enter are delivered separately
/// to the two branches below their common flat-tree ancestor.
fn dispatch_boundaries(
    runtime_ptr: *mut PageScriptHost,
    transition: BoundaryTransition,
    position: InputPosition,
    [out, leave, over, enter]: [&str; 4],
    mut dispatch: impl FnMut(&str, DomHandle, Option<DomHandle>, InputEventCoordinates),
) {
    let BoundaryTransition { from, to } = transition;
    // A retired frame can retain nodes connected to its former document.
    let previous = from
        .target()
        .filter(|&node| InputDocument::for_target(unsafe { &*runtime_ptr }, node).is_some());
    let current = to.map(|hit| hit.handle);
    let previous_coordinates = position.coordinates(from.hit().map(|hit| hit.root_to_frame));
    let coordinates = position.coordinates(to.map(|hit| hit.root_to_frame));
    let document = |target: DomHandle| {
        unsafe { &*runtime_ptr }
            .dom_host()
            .owner_document_handle(target)
    };
    let same_document = previous.and_then(document) == current.and_then(document);
    let related_out = current.filter(|_| same_document);
    let related_over = previous.filter(|_| same_document);
    let connected = |target| unsafe { &*runtime_ptr }.dom_host().is_connected(target);
    if let Some(previous) = previous
        && matches!(from, BoundaryOrigin::Hit(_))
        && connected(previous)
    {
        dispatch(out, previous, related_out, previous_coordinates);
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
        dispatch(leave, target, related_out, previous_coordinates);
    }
    if let Some(current) = current {
        dispatch(over, current, related_over, coordinates);
    }
    for target in entered.into_iter().rev() {
        dispatch(enter, target, related_over, coordinates);
    }
}

impl HoveringPointerInput<'_> {
    pub(super) fn update_boundary(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        runtime_ptr: *mut PageScriptHost,
        target: Option<InputHit>,
    ) {
        let Some(change) =
            unsafe { &mut *runtime_ptr }.move_pointer_boundary(self.pointer.pointer_id, target)
        else {
            return;
        };
        dispatch_boundaries(
            runtime_ptr,
            change,
            self.position,
            ["pointerout", "pointerleave", "pointerover", "pointerenter"],
            |name, target, related, coordinates| {
                let related = related_target_value(scope, related);
                if let Some(event) = construct_pointer_event_with_related_target_for_target(
                    scope,
                    runtime_ptr,
                    target,
                    name,
                    coordinates,
                    self.button,
                    self.buttons,
                    self.pointer,
                    related,
                    self.modifiers,
                ) {
                    let _ = dispatch_native_pointer_event(
                        scope,
                        runtime_ptr,
                        target,
                        name,
                        event,
                        self.pointer.pointer_id,
                    );
                }
            },
        );
    }
}

pub(super) fn update_mouse_boundary(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: Option<InputHit>,
    position: InputPosition,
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
            // Enter/leave already exclude the two hits' shared ancestors.
            // Canceling mouseover or mouseout does not cancel interest.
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
