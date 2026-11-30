use crate::document_runtime::{DomHandle, EventTargetHandle};
use crate::native_bridge::PageScriptHost;

use super::css_animation_start_applies;
use super::events::dispatch_public_event;
use super::styles::StyleObservation;

pub(crate) fn animation_targets_in_tree(
    runtime: &PageScriptHost,
    root: DomHandle,
) -> Vec<(DomHandle, Vec<crate::style_engine::CssAnimationMetadata>)> {
    let mut targets = Vec::new();
    let mut stack = vec![root];
    let mut observation = StyleObservation::new(runtime);
    while let Some(handle) = stack.pop() {
        let Some(node) = runtime.dom_host().node(handle) else {
            continue;
        };
        if node.as_element().is_some() {
            let animations = if node.is_connected() {
                observation.read(handle).active_css_animations()
            } else {
                Vec::new()
            };
            targets.push((handle, animations));
        }
        // getAnimations() follows descendants of this root in its own tree.
        stack.extend(runtime.dom_host().child_handles_reversed(handle));
    }
    targets
}

fn active_animation_handles(
    runtime: &PageScriptHost,
    document_handle: DomHandle,
) -> Vec<DomHandle> {
    let mut out = Vec::new();
    let mut stack = vec![document_handle];
    // The traversal has no script callbacks. Share its style observation, then
    // revalidate each candidate separately when dispatching reentrant listeners.
    let mut observation = StyleObservation::new(runtime);
    while let Some(handle) = stack.pop() {
        let Some(node) = runtime.dom_host().node(handle) else {
            continue;
        };
        if node.is_connected()
            && node.as_element().is_some()
            && observation.read(handle).css_animation_start_applies()
        {
            out.push(handle);
        }
        let mut children = runtime.dom_host().child_handles(handle).collect::<Vec<_>>();
        if node.as_element().is_some()
            && let Some(shadow_root) = runtime.dom_host().shadow_root_handle(handle)
        {
            let mut shadow_children = runtime
                .dom_host()
                .child_handles(shadow_root)
                .collect::<Vec<_>>();
            shadow_children.append(&mut children);
            children = shadow_children;
        }
        stack.extend(children.into_iter().rev());
    }
    out
}

/// Run one lightweight compatibility scan inside the exact Document context
/// authorized by the Page rendering-update arbiter.
pub(crate) fn dispatch_animation_start_scan(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document_handle: DomHandle,
    target: EventTargetHandle,
) -> bool {
    match target {
        EventTargetHandle::Window => {
            let runtime = unsafe { &*runtime_ptr };
            let handles = active_animation_handles(runtime, document_handle);
            let mut dispatched = false;
            for handle in handles {
                dispatched |= dispatch_animation_start_if_applies(scope, runtime_ptr, handle);
            }
            dispatched
        }
        EventTargetHandle::Node(handle) => {
            dispatch_animation_start_if_applies(scope, runtime_ptr, handle)
        }
        EventTargetHandle::ChildWindow(_) | EventTargetHandle::PopupWindow(_) => false,
    }
}

fn dispatch_animation_start_if_applies(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
) -> bool {
    let runtime = unsafe { &*runtime_ptr };
    // Revalidate at dispatch time so listener removal, DOM removal, or style
    // changes between registration and the queued task do not produce stale events.
    if !css_animation_start_applies(runtime, handle) {
        return false;
    }
    let Some(target) = crate::util::node_wrapper_from_handle(scope, handle) else {
        return false;
    };
    let events = crate::context_bootstrap::css_animation_start_events_for_element(scope, target);
    let dispatched = !events.is_empty();
    for event in events {
        let _ = dispatch_public_event(scope, runtime_ptr, handle, event);
    }
    dispatched
}
