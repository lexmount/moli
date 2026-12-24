use std::sync::Arc;

use crate::{
    LayoutImageContent, LayoutRect, LayoutTransform2D, PaintColor, PaintFragment, PaintImage,
    PaintImageSampling, PaintSnapshot, PaintSvgImage, PaintViewport,
    svg::{
        SvgEmbeddedContent, SvgSceneNode, SvgUsedLength, SvgViewport, resolve_svg_geometry_length,
        resolve_svg_transform,
    },
};
use moli_svg::{SvgAttributeState, SvgPropertyId, SvgValue, SvgViewBox};
use style::{
    computed_values::{image_rendering, visibility},
    properties::ComputedValues,
};

use super::SvgLayoutSource;

pub(super) fn svg_image_node<S: SvgLayoutSource>(
    reads: &S,
    handle: S::NodeId,
    style: &ComputedValues,
    viewport: SvgViewport,
    element_index: usize,
) -> Option<(SvgSceneNode, LayoutRect, LayoutTransform2D)> {
    let image = reads.image(handle);
    let (width, height) = image
        .as_ref()
        .map(|image| (image.intrinsic_width, image.intrinsic_height))
        .or_else(|| reads.image_intrinsic_size(handle))
        .unwrap_or_default();
    let rect = svg_image_positioning_rect(style, viewport, width, height)?;
    let outer = resolve_svg_transform(style, viewport, || {
        Some(moli_svg::SvgGeometryBox {
            x: rect.x.into(),
            y: rect.y.into(),
            width: rect.width.into(),
            height: rect.height.into(),
        })
    })?;
    let transform = outer.concatenate(LayoutTransform2D::translation(rect.x, rect.y));
    let bounds = LayoutRect::new(0.0, 0.0, rect.width, rect.height);
    if bounds.width <= 0.0 || bounds.height <= 0.0 {
        return Some((
            SvgSceneNode::Container {
                element_index,
                transform,
                clip: None,
                effects: None,
                blend: crate::PaintBlendMode::Normal,
                opacity: 1.0,
                children: Default::default(),
            },
            rect,
            outer,
        ));
    }
    let mut snapshot = PaintSnapshot::new(
        PaintViewport::new(
            bounds.width.ceil().max(1.0) as u32,
            bounds.height.ceil().max(1.0) as u32,
            1.0,
        ),
        PaintColor::TRANSPARENT,
    );
    if let Some(image) = image
        && style.clone_visibility() == visibility::T::Visible
    {
        let preserve_aspect_ratio = match reads.property(handle, SvgPropertyId::PreserveAspectRatio)
        {
            Some(SvgAttributeState::Valid(SvgValue::PreserveAspectRatio(value))) => value,
            _ => Default::default(),
        };
        let mapping = SvgViewport::new(bounds.width.into(), bounds.height.into())
            .view_box_transform(SvgViewBox([0.0, 0.0, width, height]), preserve_aspect_ratio)?;
        let destination = mapping
            .map_rect(LayoutRect::new(0.0, 0.0, width, height))
            .bounding_rect();
        let scene = match image.content {
            LayoutImageContent::SvgSource(svg) => svg.layout(crate::LayoutSize::new(
                destination.width,
                destination.height,
            )),
            LayoutImageContent::SvgScene(scene) => Some(scene),
            LayoutImageContent::Raster(pixels) => {
                let image = snapshot.add_image(pixels);
                let sampling = match style.clone_image_rendering() {
                    image_rendering::T::CrispEdges | image_rendering::T::Pixelated => {
                        PaintImageSampling::Nearest
                    }
                    _ => PaintImageSampling::Linear,
                };
                snapshot.push_fragment(PaintFragment::Image(PaintImage {
                    image,
                    destination,
                    sampling,
                    transform: LayoutTransform2D::IDENTITY,
                }));
                None
            }
        };
        if let Some(scene) = scene {
            let image = snapshot.add_svg_image(scene);
            snapshot.push_fragment(PaintFragment::SvgImage(PaintSvgImage {
                image,
                destination,
                transform: LayoutTransform2D::IDENTITY,
            }));
        }
    }
    let content = SvgEmbeddedContent {
        bounds,
        clips_overflow: true,
        clip: None,
        snapshot: Some(Arc::new(snapshot)),
        blend: crate::svg::svg_blend_mode(style),
        opacity: style.clone_opacity(),
    };
    Some((
        SvgSceneNode::Embedded {
            element_index,
            transform,
            content: Box::new(content),
        },
        rect,
        outer,
    ))
}

pub fn svg_image_positioning_rect(
    style: &ComputedValues,
    viewport: SvgViewport,
    natural_width: f32,
    natural_height: f32,
) -> Option<LayoutRect> {
    let position = |property| match resolve_svg_geometry_length(style, viewport, property)? {
        SvgUsedLength::Length(value) => Some(value as f32),
        SvgUsedLength::Auto => Some(0.0),
    };
    let width = resolve_svg_geometry_length(style, viewport, SvgPropertyId::Width)?;
    let height = resolve_svg_geometry_length(style, viewport, SvgPropertyId::Height)?;
    use SvgUsedLength::{Auto, Length};
    let ratio = if natural_width > 0.0 && natural_height > 0.0 {
        Some(natural_width / natural_height)
    } else {
        None
    };
    let (width, height) = match (width, height) {
        (Auto, Auto) => (natural_width, natural_height),
        (Length(width), Auto) => (
            width as f32,
            ratio.map_or(0.0, |ratio| width as f32 / ratio),
        ),
        (Auto, Length(height)) => (
            ratio.map_or(0.0, |ratio| height as f32 * ratio),
            height as f32,
        ),
        (Length(width), Length(height)) => (width as f32, height as f32),
    };
    let x = position(SvgPropertyId::X)?;
    let y = position(SvgPropertyId::Y)?;
    [x, y, width, height]
        .into_iter()
        .all(f32::is_finite)
        .then_some(LayoutRect::new(x, y, width.max(0.0), height.max(0.0)))
}
