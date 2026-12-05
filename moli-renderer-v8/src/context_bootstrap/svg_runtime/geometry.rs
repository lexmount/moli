use moli_layout::{
    LayoutTransform2D,
    svg::{
        SvgViewport, resolve_svg_transform,
        solver::{SvgBoundsKind, SvgLayoutSource},
    },
};
use moli_svg::{SvgCapabilities, SvgElementKind, SvgGeometryBox};
use style::properties::ComputedValues;

use crate::{document_runtime::DomHandle, layout_renderer::PageSvgLayoutSource};

pub(super) fn graphics_bounds(
    reads: &PageSvgLayoutSource<'_, '_>,
    handle: DomHandle,
    viewport: impl FnOnce() -> SvgViewport,
) -> Option<SvgGeometryBox> {
    let dom = reads.dom_host();
    if !dom.is_connected(handle) {
        return None;
    }
    let descriptor = dom.svg_element(handle)?.descriptor();
    let prepare_scene = !descriptor.capabilities.contains(SvgCapabilities::GEOMETRY)
        && !matches!(
            descriptor.kind,
            SvgElementKind::Image | SvgElementKind::ForeignObject
        );
    if let Some(bounds) = reads
        .retained_metrics(handle, prepare_scene)
        .and_then(|metrics| metrics.object_bounds)
    {
        return Some(bounds);
    }
    let mut current = Some(handle);
    let style = reads.svg_computed_values(handle)?;
    while let Some(candidate) = current {
        let non_rendered = dom.svg_element(candidate).is_some_and(|element| {
            matches!(
                element.descriptor().kind,
                SvgElementKind::Symbol
                    | SvgElementKind::Defs
                    | SvgElementKind::ClipPath
                    | SvgElementKind::Mask
                    | SvgElementKind::Marker
                    | SvgElementKind::Pattern
            )
        });
        let display_none = if candidate == handle {
            style.clone_display().is_none()
        } else {
            reads
                .svg_computed_values(candidate)
                .is_some_and(|style| style.clone_display().is_none())
        };
        if non_rendered || display_none {
            return None;
        }
        current = dom
            .parent_node(candidate)
            .map(|parent| dom.shadow_root_host(parent).unwrap_or(parent));
    }
    reads.element_bounds(handle, &style, viewport(), SvgBoundsKind::Object)
}

pub(super) fn local_transform(
    reads: &PageSvgLayoutSource<'_, '_>,
    handle: DomHandle,
    style: &ComputedValues,
    viewport: SvgViewport,
    content_viewport: SvgViewport,
) -> Option<LayoutTransform2D> {
    resolve_svg_transform(style, viewport, || {
        reads.element_bounds(
            handle,
            style,
            content_viewport,
            SvgBoundsKind::TransformReference,
        )
    })
}
