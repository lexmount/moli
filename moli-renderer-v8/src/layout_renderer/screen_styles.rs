use std::collections::HashMap;

use anyhow::bail;
use style::{
    invalidation::element::restyle_hints::RestyleHint, servo::restyle_damage::ServoRestyleDamage,
};

use crate::{
    document_runtime::DomHandle, native_bridge::PageScriptHost,
    style_engine::StyleInvalidationScope,
};

use super::style_resolver::layout_style_read_scope;

/// Settle outstanding selector work while the current screen layout may still
/// be reused. Resolve explicit SVG targets here too, but leave whole
/// viewports reached from outside to the lazy SVG solver.
pub(crate) fn screen_targets_allow_layout_reuse(
    runtime: &PageScriptHost,
    document: DomHandle,
    targets: Vec<(DomHandle, StyleInvalidationScope)>,
    after: u64,
    supported_damage: ServoRestyleDamage,
) -> anyhow::Result<Vec<DomHandle>> {
    let host = runtime.dom_host();
    // Embedded HTML in SVG still needs the retained layout pass.
    if targets.iter().any(|&(root, _)| {
        !host.is_connected(root)
            || host.owner_document_handle(root) != Some(document)
            || (host.svg_element(root).is_none()
                && std::iter::successors(host.parent_node(root), |&node| host.parent_node(node))
                    .any(|node| host.svg_element(node).is_some()))
    }) {
        bail!("unsupported_style_tree");
    }
    let viewport = runtime.layout_viewport_for_document(document);
    let mut observation = layout_style_read_scope(runtime, document, viewport, None);
    let mut visited = HashMap::new();
    let resolved = observation.with_resolution_pass(document, |pass| {
        let mut remaining = targets;
        let mut svg_roots = Vec::new();
        while let Some((handle, scope)) = remaining.pop() {
            if visited.get(&handle).is_some_and(|&seen| seen >= scope) {
                continue;
            }
            visited.insert(handle, scope);
            // An ordinary branch inside a shadow tree has the same DOM and
            // inheritance children. Fall back at every distribution boundary
            // before following child_handles, including slots reached through
            // a subtree restyle.
            if host.shadow_root_handle(handle).is_some()
                || host.assigned_slot_for_node(handle).is_some()
                || (host.is_html_element_named(handle, "slot")
                    && host.containing_shadow_root(handle).is_some())
            {
                bail!("unsupported_style_tree");
            }
            // A whole SVG can be hidden or outside the paint region. Do
            // not materialize styles for its descendants just to validate
            // the CSS box. Internal targets still follow Stylo's hints.
            if host.svg_element(handle).is_some()
                && host
                    .parent_node(handle)
                    .is_none_or(|parent| host.svg_element(parent).is_none())
            {
                if supported_damage.is_empty() {
                    bail!("unsupported_style_tree");
                }
                svg_roots.push(handle);
                continue;
            }
            let child_hint =
                pass.resolve_screen_target_for_reuse(handle, after, supported_damage)?;
            let subtree =
                scope == StyleInvalidationScope::Subtree || child_hint.will_recascade_subtree();
            if subtree || !child_hint.is_empty() {
                let child_scope = if subtree {
                    StyleInvalidationScope::Subtree
                } else {
                    StyleInvalidationScope::Element
                };
                let only_reset = !subtree
                    && child_hint.contains(RestyleHint::RECASCADE_SELF_IF_INHERIT_RESET_STYLE);
                remaining.extend(host.child_handles(handle).filter_map(|child| {
                    (host.node(child).is_some_and(|node| node.is_element())
                        && (!only_reset || pass.may_inherit_reset_style(child)))
                    .then_some((child, child_scope))
                }));
            }
        }
        Ok(svg_roots)
    });
    if moli_trace::cpu_profile_enabled() {
        tracing::info!(
            target: "moli_cpu_profile",
            stage = "screen_style_validation",
            document = document.index_u32(),
            visited_nodes = visited.len(),
            resolved = resolved.is_ok(),
        );
    }
    resolved
}
