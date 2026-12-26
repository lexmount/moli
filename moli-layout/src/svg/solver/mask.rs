use std::sync::Arc;

use crate::{
    LayoutRect, LayoutSize, LayoutTransform2D, PaintBlendMode, PaintFilter, PaintShape,
    svg::{
        SvgBrush, SvgMask, SvgMaskScene, SvgMaskShape, SvgMaskSource, SvgSceneInput, SvgSceneNode,
        SvgViewport,
    },
};
use style::{
    computed_values::{color_interpolation, mask_mode, mask_type},
    properties::LonghandId,
    values::computed::{basic_shape::ClipPath, url::ComputedUrl},
};

use super::{
    SvgElement, SvgLayoutSource, filter::svg_effect_region, gradient::computed_svg_url_target,
    scene::svg_filter_attribute,
};

pub(super) struct MaskLayout<N> {
    pub source: N,
    pub region: LayoutRect,
    pub viewport: SvgViewport,
    pub transform: LayoutTransform2D,
    pub filter: Option<PaintFilter>,
}

pub(super) fn svg_mask_layout<S: SvgLayoutSource>(
    reads: &S,
    element: S::NodeId,
    reference: &ComputedUrl,
    mode: mask_mode::single_value::T,
    viewport: SvgViewport,
    bounds: moli_svg::SvgGeometryBox,
) -> Option<MaskLayout<S::NodeId>> {
    let computed = reads.svg_computed_values(element)?;
    let mask = computed_svg_url_target(
        reads,
        element,
        &computed,
        reference,
        style::properties::LonghandId::MaskImage,
    )?;
    let tag = SvgElement::new(reads, mask)
        .filter(|tag| tag.descriptor().kind == moli_svg::SvgElementKind::Mask)?;
    let region = svg_effect_region(&tag, tag.attribute("maskUnits"), viewport, bounds)?;
    let (space, mapping) =
        super::geometry::resource_space(tag.attribute("maskContentUnits"), viewport, bounds)?;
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
                && (tag.attribute("mask-type") != Some("alpha")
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

impl<N> MaskLayout<N> {
    pub(super) fn build(&self, children: Vec<SvgSceneNode>) -> Option<Arc<SvgMask>> {
        let source = if let Some(source) = simple_svg_mask(self.filter.as_ref(), &children) {
            source
        } else {
            let scene = SvgSceneInput {
                transform: self.transform,
                clips_overflow: false,
                root_mask: None,
                children,
            };
            let size = LayoutSize::new(self.viewport.width as f32, self.viewport.height as f32);
            SvgMaskSource::Scene(Arc::new(SvgMaskScene::from_input(
                scene,
                size,
                self.filter.clone(),
            )?))
        };
        Some(Arc::new(SvgMask {
            region: self.region,
            content_transform: self.transform,
            source,
        }))
    }
}

fn simple_svg_mask(
    filter: Option<&PaintFilter>,
    children: &[SvgSceneNode],
) -> Option<SvgMaskSource> {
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
    let alpha = if filter.is_none() || rgb == [1.0; 3] {
        color.alpha * shape.opacity
    } else if rgb == [0.0; 3] {
        0.0
    } else {
        return None;
    };
    let path = PaintShape::Path((*shape.geometry.paint_path()?).clone());
    Some(SvgMaskSource::Geometry(
        [SvgMaskShape::Path {
            shape: path,
            transform: shape.transform,
            alpha,
            fill_rule: shape.fill_rule,
        }]
        .into(),
    ))
}
