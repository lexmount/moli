use moli_layout::{
    LayoutRect, LayoutTransform2D, PaintFillRule, PaintFilter, PaintShape,
    svg::{
        SvgMask, SvgMaskShape, SvgMaskSource, SvgViewport, paint_path_for_svg_geometry,
        resolve_svg_transform,
    },
};
use style::{
    color::ColorSpace,
    computed_values::{color_interpolation, mask_mode, mask_type, visibility},
    properties::LonghandId,
    values::computed::{
        FillRule, SVGOpacity, SVGPaintKind, basic_shape::ClipPath, url::ComputedUrl,
    },
};

use super::{
    inline_svg::{has_mask, svg_filter_attribute},
    inline_svg_filter::svg_effect_region,
    inline_svg_gradient::computed_svg_url_target,
};
use crate::{
    context_bootstrap::svg_runtime::svg_geometry_for_viewport, document_runtime::DomHandle,
    native_bridge::element::StyleObservation,
};

pub(super) struct MaskLayout {
    pub source: DomHandle,
    pub region: LayoutRect,
    pub viewport: SvgViewport,
    pub transform: LayoutTransform2D,
    pub filter: Option<PaintFilter>,
}

pub(super) fn svg_mask_layout(
    reads: &mut StyleObservation<'_>,
    element: DomHandle,
    reference: &ComputedUrl,
    mode: mask_mode::single_value::T,
    viewport: SvgViewport,
    bounds: moli_svg::SvgGeometryBox,
) -> Option<MaskLayout> {
    let runtime = reads.runtime();
    let dom = runtime.dom_host();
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
        || svg_filter_attribute(runtime, mask, &mask_style).is_some()
        || has_mask(&mask_style)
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
                    || runtime.computed_style_overrides_presentation_attribute(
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

pub(super) fn simple_svg_mask(
    reads: &mut StyleObservation<'_>,
    layout: &MaskLayout,
) -> Option<SvgMask> {
    let runtime = reads.runtime();
    let dom = runtime.dom_host();
    let mut children = dom.child_handles(layout.source).filter(|&node| {
        dom.element(node)
            .is_some_and(|tag| !tag.is_svg_element("title") && !tag.is_svg_element("desc"))
    });
    let child = children.next()?;
    if children.next().is_some() {
        return None;
    }
    let style = reads.svg_computed_values(child)?;
    if !matches!(style.clone_stroke().kind, SVGPaintKind::None)
        || !matches!(style.clone_clip_path(), ClipPath::None)
        || !style.clone_filter().0.is_empty()
        || svg_filter_attribute(runtime, child, &style).is_some()
        || has_mask(&style)
    {
        return None;
    }
    let alpha =
        if style.clone_display().is_none() || style.clone_visibility() != visibility::T::Visible {
            0.0
        } else {
            match (style.clone_fill().kind, style.clone_fill_opacity()) {
                (SVGPaintKind::None, _) => 0.0,
                (SVGPaintKind::Color(fill), SVGOpacity::Opacity(opacity)) => {
                    let space = if matches!(
                        layout.filter,
                        Some(PaintFilter::LuminanceToAlpha { linear_rgb: true })
                    ) {
                        ColorSpace::SrgbLinear
                    } else {
                        ColorSpace::Srgb
                    };
                    let color = fill
                        .resolve_to_absolute(&style.clone_color())
                        .to_color_space(space);
                    let [r, g, b, alpha] = *color.raw_components();
                    let alpha = alpha * opacity * style.clone_opacity();
                    if layout.filter.is_some() {
                        alpha * (0.2126 * r + 0.7152 * g + 0.0722 * b)
                    } else {
                        alpha
                    }
                }
                _ => return None,
            }
        };
    let geometry = svg_geometry_for_viewport(runtime, child, Some(&style), layout.viewport)?;
    let transform = resolve_svg_transform(&style, layout.viewport, || {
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
    Some(SvgMask {
        region: layout.region,
        source: SvgMaskSource::Geometry(
            [SvgMaskShape::Path {
                shape,
                transform: layout.transform.concatenate(transform),
                alpha,
                fill_rule: if style.clone_fill_rule() == FillRule::Evenodd {
                    PaintFillRule::EvenOdd
                } else {
                    PaintFillRule::NonZero
                },
            }]
            .into(),
        ),
    })
}
