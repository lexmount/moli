use moli_layout::{
    LayoutRect, LayoutTransform2D, PaintShape,
    svg::{SvgClip, SvgViewport, paint_path_for_svg_geometry, resolve_svg_transform},
};
use style::values::computed::{FillRule, basic_shape::ClipPath, url::ComputedUrl};

use crate::{
    context_bootstrap::svg_runtime::svg_geometry_for_viewport, document_runtime::DomHandle,
    native_bridge::element::StyleObservation,
};

use super::inline_svg_gradient::svg_fragment_target;

pub(super) fn svg_shape_clip(
    reads: &mut StyleObservation<'_>,
    element: DomHandle,
    reference: &ComputedUrl,
    viewport: SvgViewport,
    geometry: &moli_svg::SvgGeometryElement,
) -> Option<SvgClip> {
    let runtime = reads.runtime();
    let dom = runtime.dom_host();
    let clip = svg_fragment_target(dom, element, reference.url()?)?;
    let tag = dom
        .element(clip)
        .filter(|tag| tag.is_svg_element("clipPath"))?;
    let (space, mapping) = match tag.attribute_ns("", "clipPathUnits") {
        None | Some("userSpaceOnUse") => (viewport, LayoutTransform2D::IDENTITY),
        Some("objectBoundingBox") => {
            let bounds = moli_svg::bounding_box_for_element(geometry)?;
            (
                SvgViewport::new(1.0, 1.0),
                LayoutTransform2D::new([bounds.width, 0.0, 0.0, bounds.height, bounds.x, bounds.y]),
            )
        }
        Some(_) => return None,
    };
    let clip_style = reads.svg_computed_values(clip)?;
    if !matches!(clip_style.clone_clip_path(), ClipPath::None) {
        return None;
    }
    let clip_transform = resolve_svg_transform(&clip_style, space, || None)?;
    let mut children = dom.child_handles(clip).filter(|&node| {
        dom.element(node).is_some_and(|tag| {
            !tag.is_svg_element("title")
                && !tag.is_svg_element("desc")
                && !tag.is_svg_element("metadata")
        })
    });
    let empty = || {
        Some(SvgClip {
            shape: PaintShape::rect(LayoutRect::ZERO),
            transform: LayoutTransform2D::IDENTITY,
        })
    };
    let Some(child) = children.next() else {
        return empty();
    };
    if children.next().is_some() {
        return None;
    }
    let style = reads.svg_computed_values(child)?;
    if style.clone_display().is_none() {
        return empty();
    }
    if style.clone_clip_rule() != FillRule::Nonzero
        || !matches!(style.clone_clip_path(), ClipPath::None)
    {
        return None;
    }
    let geometry = svg_geometry_for_viewport(runtime, child, Some(&style), space)?;
    let transform = resolve_svg_transform(&style, space, || {
        moli_svg::bounding_box_for_element(&geometry)
    })?;
    let bounds = moli_svg::bounding_box_for_element(&geometry)?;
    let path = moli_svg::geometry_path(&geometry)?;
    let shape = PaintShape::Path(paint_path_for_svg_geometry(
        &path,
        LayoutRect::new(
            bounds.x as f32,
            bounds.y as f32,
            bounds.width as f32,
            bounds.height as f32,
        ),
    ));
    Some(SvgClip {
        shape,
        transform: mapping.concatenate(clip_transform).concatenate(transform),
    })
}
