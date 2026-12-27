//! Sampled lazy-image request admission.
//!
//! Lazy loading is a resource decision, not observable geometry. It must not
//! force layout or retain a layout world. The renderer instead inspects its
//! one latest owned [`FrozenLayoutTree`] and combines that sampled geometry
//! with live scroll offsets. A later fresh screenshot or screencast frame
//! naturally replaces the sample.

use moli_layout::{FrozenLayoutTree, LayoutPosition, LayoutRect};

use crate::{document_runtime::DomHandle, dom::native::Node, native_bridge::PageScriptHost};

use super::src::image_selected_request_key;

// Chromium's fast-network defaults are 1250 CSS px vertically. Its lazy-load
// IntersectionObserver uses half that distance horizontally. Moli has
// no effective-connection-type model, so the smallest Chromium default keeps
// request admission bounded while preserving browser-shaped preloading.
const LAZY_IMAGE_VERTICAL_MARGIN_PX: f32 = 1_250.0;
const LAZY_IMAGE_HORIZONTAL_MARGIN_PX: f32 = LAZY_IMAGE_VERTICAL_MARGIN_PX / 2.0;

pub(super) fn is_lazy_loading_attribute(value: Option<&str>) -> bool {
    value.is_some_and(|value| value.eq_ignore_ascii_case("lazy"))
}

pub(super) fn image_uses_lazy_loading(runtime: &PageScriptHost, node: &Node) -> bool {
    node.as_element().is_some_and(|element| {
        element.is_html_element("img") && is_lazy_loading_attribute(element.attribute("loading"))
    }) && node
        .owner_document()
        .is_some_and(|document| runtime.document_scripting_enabled(document))
}

pub(super) fn image_load_is_deferred(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let Some(node) = runtime.dom_host().node(handle) else {
        return false;
    };
    if !image_uses_lazy_loading(runtime, node) {
        return false;
    }
    if !node.is_connected() {
        return true;
    }

    // A pending exact request proves that this source was already admitted.
    // Keep terminal error events deliverable as well as successful decodes;
    // readiness alone cannot represent a failed admitted request.
    if runtime.pending_image_load_event(handle).is_some() {
        return false;
    }
    if let Some(document) = runtime.dom_host().owner_document_handle(handle)
        && image_selected_request_key(runtime, handle)
            .is_some_and(|request_key| runtime.has_ready_image_request(document, &request_key))
    {
        return false;
    }
    true
}

pub(super) fn revealed_lazy_image_handles(
    runtime: &PageScriptHost,
    document: DomHandle,
    output: &FrozenLayoutTree<DomHandle>,
) -> Vec<DomHandle> {
    let mut candidates = runtime
        .dom_host()
        .html_elements_by_local_name_in_shadow_including_subtree(document, "img");
    candidates.retain(|&handle| {
        lazy_image_admission(runtime, document, handle).is_some()
            && image_is_near_live_viewport(runtime, document, output, handle)
    });
    // The tag index is unordered. Keep the arena order used for request admission.
    candidates.sort_unstable_by_key(|handle| handle.index());
    candidates
}

pub(super) fn lazy_image_is_revealed(
    runtime: &PageScriptHost,
    document: DomHandle,
    handle: DomHandle,
) -> bool {
    lazy_image_admission(runtime, document, handle).is_some()
        && runtime
            .with_latest_layout_tree_for_document(document, |tree| {
                image_is_near_live_viewport(runtime, document, tree, handle)
            })
            .unwrap_or(false)
}

pub(super) enum LazyImageAdmission {
    Start,
    Reload,
    Density(f64),
}

pub(super) fn lazy_image_admission(
    runtime: &PageScriptHost,
    document: DomHandle,
    handle: DomHandle,
) -> Option<LazyImageAdmission> {
    let dom = runtime.dom_host();
    let node = dom.node(handle)?;
    if !node.is_connected()
        || dom.owner_document_handle(handle) != Some(document)
        || !image_uses_lazy_loading(runtime, node)
        || dom.is_svg_use_instance_member(handle)
    {
        return None;
    }
    if !node.as_element()?.image_load_dispatched()
        && runtime.pending_image_load_event(handle).is_none()
    {
        return Some(LazyImageAdmission::Start);
    }
    super::src::auto_source_change(runtime, document, handle)
}

fn image_is_near_live_viewport(
    runtime: &PageScriptHost,
    document: DomHandle,
    output: &FrozenLayoutTree<DomHandle>,
    handle: DomHandle,
) -> bool {
    let Some(geometry) = output.intersection_geometry(handle, None) else {
        return false;
    };
    // Visibility affects painting. A hidden box still intersects the load margin.
    if !geometry.target_has_layout {
        return false;
    }

    let target_is_fixed =
        output
            .principal_box_for_source(handle)
            .is_some_and(|(owner, layout_box)| {
                std::ptr::eq(owner, output) && layout_box.position == LayoutPosition::Fixed
            });
    let (translate_x, translate_y) = if target_is_fixed {
        (0.0, 0.0)
    } else {
        live_scroll_translation(runtime, output, handle)
    };
    let viewport = runtime.layout_viewport_for_document(document);
    let admission_rect = LayoutRect::new(
        -LAZY_IMAGE_HORIZONTAL_MARGIN_PX,
        -LAZY_IMAGE_VERTICAL_MARGIN_PX,
        viewport.css_width as f32 + 2.0 * LAZY_IMAGE_HORIZONTAL_MARGIN_PX,
        viewport.css_height as f32 + 2.0 * LAZY_IMAGE_VERTICAL_MARGIN_PX,
    );
    geometry.target_rects.into_iter().any(|quad| {
        let mut rect = quad.bounding_rect();
        rect.x += translate_x;
        rect.y += translate_y;
        rects_intersect_or_touch(rect, admission_rect)
    })
}

fn live_scroll_translation(
    runtime: &PageScriptHost,
    output: &FrozenLayoutTree<DomHandle>,
    handle: DomHandle,
) -> (f32, f32) {
    let Some(geometry) = output.scroll_into_view_geometry_for_source(handle) else {
        return (0.0, 0.0);
    };
    geometry
        .scroll_containers
        .iter()
        .map(|container| {
            let live = runtime.layout_scroll_offset(container.source);
            (
                container.metrics.scroll_offset.x - live.x,
                container.metrics.scroll_offset.y - live.y,
            )
        })
        .fold((0.0, 0.0), |(x, y), (dx, dy)| (x + dx, y + dy))
}

fn rects_intersect_or_touch(left: LayoutRect, right: LayoutRect) -> bool {
    left.width >= 0.0
        && left.height >= 0.0
        && right.width >= 0.0
        && right.height >= 0.0
        && left.x <= right.right()
        && left.right() >= right.x
        && left.y <= right.bottom()
        && left.bottom() >= right.y
}

#[cfg(test)]
mod tests {
    use super::rects_intersect_or_touch;
    use moli_layout::LayoutRect;

    #[test]
    fn lazy_admission_rect_includes_touching_edges_but_rejects_separation() {
        let viewport = LayoutRect::new(0.0, 0.0, 800.0, 600.0);
        assert!(rects_intersect_or_touch(
            LayoutRect::new(800.0, 100.0, 20.0, 20.0),
            viewport,
        ));
        assert!(!rects_intersect_or_touch(
            LayoutRect::new(800.5, 100.0, 20.0, 20.0),
            viewport,
        ));
    }
}
