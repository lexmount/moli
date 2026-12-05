use moli_layout::{
    LayoutRect, LayoutTransform2D, PaintBlendMode, PaintFilter, PaintShape,
    svg::{
        SvgBrush, SvgMask, SvgMaskShape, SvgMaskSource, SvgSceneNode, SvgViewport,
        paint_path_for_svg_geometry,
    },
};
use style::{
    computed_values::{color_interpolation, mask_mode, mask_type},
    properties::LonghandId,
    values::computed::{basic_shape::ClipPath, url::ComputedUrl},
};

use super::{
    filter::svg_effect_region, gradient::computed_svg_url_target, scene::svg_filter_attribute,
};
use crate::SvgLayoutSource;
use moli_dom::native::NativeNodeId;

pub(super) struct MaskLayout {
    pub source: NativeNodeId,
    pub region: LayoutRect,
    pub viewport: SvgViewport,
    pub transform: LayoutTransform2D,
    pub filter: Option<PaintFilter>,
}

pub(super) fn svg_mask_layout(
    reads: &dyn SvgLayoutSource<'_>,
    element: NativeNodeId,
    reference: &ComputedUrl,
    mode: mask_mode::single_value::T,
    viewport: SvgViewport,
    bounds: moli_svg::SvgGeometryBox,
) -> Option<MaskLayout> {
    let dom = reads.dom_host();
    let computed = reads.svg_computed_values(element)?;
    let mask = computed_svg_url_target(
        reads,
        element,
        &computed,
        reference,
        style::properties::LonghandId::MaskImage,
    )?;
    let tag = dom.element(mask).filter(|tag| tag.is_svg_element("mask"))?;
    let region = svg_effect_region(
        dom.svg_element(mask)?,
        tag.attribute_ns("", "maskUnits"),
        viewport,
        bounds,
    )?;
    let (space, mapping) = match tag.attribute_ns("", "maskContentUnits") {
        None | Some("userSpaceOnUse") => (viewport, LayoutTransform2D::IDENTITY),
        Some("objectBoundingBox") => (
            SvgViewport::new(1.0, 1.0),
            LayoutTransform2D::new([bounds.width, 0.0, 0.0, bounds.height, bounds.x, bounds.y]),
        ),
        Some(_) => return None,
    };
    let mask_style = reads.svg_computed_values(mask)?;
    if mask_style.clone_opacity() != 1.0
        || !mask_style.clone_filter().0.is_empty()
        || svg_filter_attribute(reads, mask, &mask_style).is_some()
        || !matches!(mask_style.clone_clip_path(), ClipPath::None)
    {
        return None;
    }
    let use_luminance = match mode {
        mask_mode::single_value::T::Luminance => true,
        mask_mode::single_value::T::Alpha => false,
        mask_mode::single_value::T::MatchSource => {
            let mode = mask_style.clone_mask_type();
            mode == mask_type::T::Luminance
                && (tag.attribute_ns("", "mask-type") != Some("alpha")
                    || reads.computed_style_overrides_presentation_attribute(
                        &mask_style,
                        LonghandId::MaskType,
                    ))
        }
    };
    let linear_rgb = mask_style.clone_color_interpolation() == color_interpolation::T::Linearrgb;
    let filter = use_luminance.then_some(PaintFilter::LuminanceToAlpha { linear_rgb });
    Some(MaskLayout {
        source: mask,
        region,
        viewport: space,
        transform: mapping,
        filter,
    })
}

pub(super) fn simple_svg_mask(layout: &MaskLayout, children: &[SvgSceneNode]) -> Option<SvgMask> {
    let [SvgSceneNode::Shape(shape)] = children else {
        return None;
    };
    if shape.stroke.is_some()
        || shape.effects.is_some()
        || shape.markers.is_some()
        || shape.crisp_edges
        || shape.blend != PaintBlendMode::Normal
    {
        return None;
    }
    let SvgBrush::Solid(color) = shape.fill else {
        return None;
    };
    let rgb = [color.red, color.green, color.blue];
    // Black and white have the same luminance in both SVG color spaces.
    let alpha = if layout.filter.is_none() || rgb == [1.0; 3] {
        color.alpha * shape.opacity
    } else if rgb == [0.0; 3] {
        0.0
    } else {
        return None;
    };
    let bounds = moli_svg::bounding_box_for_element(&shape.geometry)?;
    let path = moli_svg::geometry_path(&shape.geometry)?;
    let path = PaintShape::Path(paint_path_for_svg_geometry(
        &path,
        LayoutRect::new(
            bounds.x as f32,
            bounds.y as f32,
            bounds.width as f32,
            bounds.height as f32,
        ),
    ));
    Some(SvgMask {
        region: layout.region,
        source: SvgMaskSource::Geometry(
            [SvgMaskShape::Path {
                shape: path,
                transform: layout.transform.concatenate(shape.transform),
                alpha,
                fill_rule: shape.fill_rule,
            }]
            .into(),
        ),
    })
}
