use crate::document_runtime::DomHandle;
use crate::native_bridge::PageScriptHost;
use style::{properties::ComputedValues, servo_arc::Arc};

use super::styles::StyleObservation;

pub(crate) struct AnimationTarget {
    pub handle: DomHandle,
    pub animations: Vec<crate::style_engine::CssAnimationMetadata>,
    pub transition_style: Option<Arc<ComputedValues>>,
}

pub(crate) fn animation_targets_in_tree(
    runtime: &PageScriptHost,
    root: DomHandle,
) -> Vec<AnimationTarget> {
    let mut targets = Vec::new();
    let mut stack = vec![root];
    let mut observation = StyleObservation::new(runtime);
    while let Some(handle) = stack.pop() {
        let Some(node) = runtime.dom_host().node(handle) else {
            continue;
        };
        if node.as_element().is_some() {
            let (animations, transition_style) = if node.is_connected() {
                let read = observation.read(handle);
                (read.active_css_animations(), read.transition_style())
            } else {
                (Vec::new(), None)
            };
            targets.push(AnimationTarget {
                handle,
                animations,
                transition_style,
            });
        }
        // getAnimations() follows descendants of this root in its own tree.
        stack.extend(runtime.dom_host().child_handles_reversed(handle));
    }
    targets
}

pub(crate) fn animation_targets_in_document(
    runtime: &PageScriptHost,
    document_handle: DomHandle,
) -> Vec<(DomHandle, Vec<crate::style_engine::CssAnimationMetadata>)> {
    let mut observation = StyleObservation::new(runtime);
    runtime
        .dom_host()
        .shadow_including_subtree(document_handle)
        .filter(|&handle| {
            runtime
                .dom_host()
                .node(handle)
                .is_some_and(|node| node.is_connected() && node.as_element().is_some())
        })
        .filter_map(|handle| {
            let animations = observation.read(handle).active_css_animations();
            (!animations.is_empty()).then_some((handle, animations))
        })
        .collect()
}
