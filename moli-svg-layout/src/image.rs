use std::sync::Arc;

use moli_layout::{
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

use crate::SvgLayoutSource;
use moli_dom::native::NativeNodeId;

pub(super) fn svg_image_node(
    reads: &dyn SvgLayoutSource<'_>,
    handle: NativeNodeId,
    style: &ComputedValues,
    viewport: SvgViewport,
    element_index: usize,
) -> Option<SvgSceneNode> {
    let source = reads.dom_host().svg_element(handle)?;
    let image = reads.image(handle)?;
    let rect = svg_image_positioning_rect(
        style,
        viewport,
        image.intrinsic_width,
        image.intrinsic_height,
    )?;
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
        return Some(SvgSceneNode::Container {
            element_index,
            transform,
            clip: None,
            effects: None,
            blend: moli_layout::PaintBlendMode::Normal,
            opacity: 1.0,
            children: Vec::new(),
        });
    }
    let preserve_aspect_ratio = match source.base_value(SvgPropertyId::PreserveAspectRatio) {
        Some(SvgAttributeState::Valid(SvgValue::PreserveAspectRatio(value))) => value,
        _ => Default::default(),
    };
    let mapping = SvgViewport::new(bounds.width.into(), bounds.height.into()).view_box_transform(
        SvgViewBox([0.0, 0.0, image.intrinsic_width, image.intrinsic_height]),
        preserve_aspect_ratio,
    )?;
    let destination = mapping
        .map_rect(LayoutRect::new(
            0.0,
            0.0,
            image.intrinsic_width,
            image.intrinsic_height,
        ))
        .bounding_rect();
    let mut snapshot = PaintSnapshot::new(
        PaintViewport::new(
            bounds.width.ceil().max(1.0) as u32,
            bounds.height.ceil().max(1.0) as u32,
            1.0,
        ),
        PaintColor::TRANSPARENT,
    );
    if style.clone_visibility() == visibility::T::Visible {
        if let LayoutImageContent::SvgSource(svg) = image.content {
            if let Some(scene) = svg.layout(moli_layout::LayoutSize::new(
                destination.width,
                destination.height,
            )) {
                let image = snapshot.add_svg_image(scene);
                snapshot.push_fragment(PaintFragment::SvgImage(PaintSvgImage {
                    image,
                    destination,
                    transform: LayoutTransform2D::IDENTITY,
                }));
            }
        } else if let LayoutImageContent::Raster(pixels) = image.content {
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
        }
    }
    let content = SvgEmbeddedContent {
        bounds,
        clips_overflow: true,
        snapshot: Arc::new(snapshot),
        geometry: Vec::new(),
        blend: moli_layout::svg::svg_blend_mode(style),
        opacity: style.clone_opacity(),
    };
    Some(SvgSceneNode::Embedded {
        element_index,
        transform,
        content: Box::new(content),
    })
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
    let ratio =
        (natural_width > 0.0 && natural_height > 0.0).then(|| natural_width / natural_height);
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
