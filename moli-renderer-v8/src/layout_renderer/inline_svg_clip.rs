use std::cell::RefCell;

use moli_layout::{
    DocumentLayoutServices, LayoutRect, LayoutTransform2D, PaintFillRule, PaintShape,
    svg::{
        SvgClip, SvgMask, SvgMaskShape, SvgMaskSource, SvgViewport, paint_path_for_svg_geometry,
        resolve_svg_transform,
    },
};
use style::{
    computed_values::visibility,
    values::computed::{FillRule, basic_shape::ClipPath, url::ComputedUrl},
};

use crate::{
    context_bootstrap::svg_runtime::{
        svg_geometry_for_viewport, svg_use_instance_for_native_layout, svg_use_viewport,
    },
    document_runtime::DomHandle,
    native_bridge::element::StyleObservation,
};

use super::{
    inline_svg_gradient::{computed_svg_url_target, svg_href_target},
    inline_svg_text::{SvgTextPaintIntent, shape_inline_svg_text},
};

pub(super) fn svg_clip(
    reads: &mut StyleObservation<'_>,
    element: DomHandle,
    reference: &ComputedUrl,
    viewport: SvgViewport,
    bounds: moli_svg::SvgGeometryBox,
    services: Option<&RefCell<&mut DocumentLayoutServices>>,
) -> Option<SvgClip> {
    let runtime = reads.runtime();
    let dom = runtime.dom_host();
    let computed = reads.svg_computed_values(element)?;
    let clip = computed_svg_url_target(
        reads,
        element,
        &computed,
        reference,
        style::properties::LonghandId::ClipPath,
    )?;
    let tag = dom
        .element(clip)
        .filter(|tag| tag.is_svg_element("clipPath"))?;
    let (space, mapping) = match tag.attribute_ns("", "clipPathUnits") {
        None | Some("userSpaceOnUse") => (viewport, LayoutTransform2D::IDENTITY),
        Some("objectBoundingBox") => (
            SvgViewport::new(1.0, 1.0),
            LayoutTransform2D::new([bounds.width, 0.0, 0.0, bounds.height, bounds.x, bounds.y]),
        ),
        Some(_) => return None,
    };
    let clip_style = reads.svg_computed_values(clip)?;
    if !matches!(clip_style.clone_clip_path(), ClipPath::None) {
        return None;
    }
    let mapping = mapping.concatenate(resolve_svg_transform(&clip_style, space, || None)?);
    let mut paths = Vec::new();
    let mut region = None;
    let mut retained_path_elements = 0usize;
    for child in dom.child_handles(clip) {
        let Some(tag) = dom.element(child) else {
            continue;
        };
        if tag.is_svg_element("title")
            || tag.is_svg_element("desc")
            || tag.is_svg_element("metadata")
        {
            continue;
        }
        let style = reads.svg_computed_values(child)?;
        if style.clone_display().is_none() || style.clone_visibility() != visibility::T::Visible {
            continue;
        }
        if !matches!(style.clone_clip_path(), ClipPath::None) {
            return None;
        }
        let mut target = child;
        let mut clip_geometry_space = space;
        let mut transform = mapping;
        let mut style = style;
        if tag.is_svg_element("use") {
            let referenced = svg_use_instance_for_native_layout(runtime, child)
                .map(|(_, target)| target)
                .or_else(|| {
                    tag.svg_href()
                        .and_then(|href| svg_href_target(dom, child, href))
                });
            let Some(referenced) = referenced.and_then(|target| dom.svg_element(target)) else {
                continue;
            };
            let (viewport, translation, _) = svg_use_viewport(&style, referenced, space)?;
            target = referenced.handle();
            transform = transform
                .concatenate(resolve_svg_transform(&style, space, || None)?)
                .concatenate(translation);
            clip_geometry_space = viewport;
            style = reads.svg_computed_values(target)?;
            if style.clone_display().is_none() || style.clone_visibility() != visibility::T::Visible
            {
                continue;
            }
        }
        if dom
            .element(target)
            .is_some_and(|tag| tag.is_svg_element("text"))
        {
            let text = shape_inline_svg_text(
                reads,
                target,
                &style,
                clip_geometry_space,
                &mut services?.borrow_mut(),
                SvgTextPaintIntent::Clip,
            )?;
            let bounds = text.layout.bounds();
            let local = resolve_svg_transform(&style, clip_geometry_space, || {
                Some(moli_svg::SvgGeometryBox {
                    x: bounds.x.into(),
                    y: bounds.y.into(),
                    width: bounds.width.into(),
                    height: bounds.height.into(),
                })
            })?;
            let transform = transform.concatenate(local);
            let corners = transform.map_rect(bounds).bounding_rect();
            region = Some(region.map_or(corners, |region: LayoutRect| region.union(corners)));
            paths.push(SvgMaskShape::Text {
                text: text.layout,
                transform,
            });
            continue;
        }
        let geometry =
            svg_geometry_for_viewport(runtime, target, Some(&style), clip_geometry_space)?;
        let local = resolve_svg_transform(&style, clip_geometry_space, || {
            moli_svg::bounding_box_for_element(&geometry)
        })?;
        let transform = transform.concatenate(local);
        let bounds = moli_svg::bounding_box_for_element(&geometry)?;
        let path = moli_svg::geometry_path(&geometry)?;
        retained_path_elements = retained_path_elements.saturating_add(path.elements().len());
        if retained_path_elements
            > moli_image::MAX_ENCODED_SVG_BYTES / size_of::<moli_layout::PaintPathElement>()
        {
            return None;
        }
        let bounds = LayoutRect::new(
            bounds.x as f32,
            bounds.y as f32,
            bounds.width as f32,
            bounds.height as f32,
        );
        let corners = transform.map_rect(bounds).bounding_rect();
        region = Some(region.map_or(corners, |region: LayoutRect| region.union(corners)));
        paths.push(SvgMaskShape::Path {
            shape: PaintShape::Path(paint_path_for_svg_geometry(&path, bounds)),
            transform,
            alpha: 1.0,
            fill_rule: if style.clone_clip_rule() == FillRule::Evenodd {
                PaintFillRule::EvenOdd
            } else {
                PaintFillRule::NonZero
            },
        });
    }
    if paths.is_empty() {
        Some(SvgClip::Path {
            shape: PaintShape::rect(LayoutRect::ZERO),
            transform: LayoutTransform2D::IDENTITY,
        })
    } else if let [
        SvgMaskShape::Path {
            shape,
            transform,
            fill_rule: PaintFillRule::NonZero,
            ..
        },
    ] = paths.as_slice()
    {
        Some(SvgClip::Path {
            shape: shape.clone(),
            transform: *transform,
        })
    } else {
        Some(SvgClip::Mask(SvgMask {
            region: region?,
            source: SvgMaskSource::Geometry(paths.into()),
        }))
    }
}
