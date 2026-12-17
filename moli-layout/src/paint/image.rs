// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Object-fit sizing and image placement are narrowly adapted from
// DioxusLabs/blitz commit d788124ab881f9bb537cb452ec1d837604a374a8,
// packages/blitz-paint/src/{sizing,render}.rs.

use std::{fmt::Debug, hash::Hash};

use style::{
    properties::generated::longhands::object_fit::computed_value::T as ObjectFit,
    values::{computed::CSSPixelLength, specified::image::ImageRendering},
};

use super::{
    PaintSpace,
    geometry::{BoxAreas, BoxModelBox},
};
use crate::{
    LayoutBoxId, LayoutImageContent, LayoutPoint, LayoutRect, LayoutReplacedKind, LayoutSize,
    PaintBorderColors, PaintBorderStyle, PaintBorderStyles, PaintColor, PaintCornerRadii,
    PaintDiagnostic, PaintDiagnosticSeverity, PaintEdgeSizes, PaintFragment, PaintImage,
    PaintImageSampling, PaintSnapshot, PaintSvgImage, projection::PaintProjection,
};

impl From<ImageRendering> for PaintImageSampling {
    fn from(rendering: ImageRendering) -> Self {
        match rendering {
            // The raster backend has a single smoothing filter.
            ImageRendering::Auto | ImageRendering::Smooth | ImageRendering::HighQuality => {
                Self::Linear
            }
            ImageRendering::CrispEdges | ImageRendering::Pixelated => Self::Nearest,
        }
    }
}

pub(super) fn project_replaced_image<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    paint_space: PaintSpace,
    include_placeholder: bool,
    snapshot: &mut PaintSnapshot,
) where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    let Some(semantics) = layout_box.element_semantics() else {
        return;
    };
    let Some(kind) = semantics.replaced else {
        return;
    };
    if !matches!(
        kind,
        LayoutReplacedKind::Image
            | LayoutReplacedKind::Svg
            | LayoutReplacedKind::Canvas
            | LayoutReplacedKind::Media
    ) {
        return;
    }
    let Some(resource) = projection.replaced_image(id) else {
        match kind {
            LayoutReplacedKind::Image if !semantics.metadata.image_has_request => {
                project_unavailable_image(projection, id, paint_space, snapshot)
            }
            LayoutReplacedKind::Svg if include_placeholder => {
                super::project_replaced_placeholder(projection, id, paint_space, snapshot)
            }
            _ => {}
        }
        return;
    };
    let areas = BoxAreas::for_box(projection, id);
    let container = LayoutSize::new(
        areas.content_rect.width.max(0.0),
        areas.content_rect.height.max(0.0),
    );
    let object = LayoutSize::new(
        resource.intrinsic_width.max(0.0),
        resource.intrinsic_height.max(0.0),
    );
    if container.width <= 0.0
        || container.height <= 0.0
        || object.width <= 0.0
        || object.height <= 0.0
        || matches!(&resource.content, LayoutImageContent::Raster(pixels) if matches!(pixels.dimensions(), (0, _) | (_, 0)))
    {
        return;
    }

    let computed = layout_box.style.stylo_computed_values();
    // Blitz treats an inline SVG root as one atomic vector resource fitted
    // into its outer CSS box. External SVG loaded through HTMLImageElement is
    // still an ordinary image and obeys the computed `object-fit` value.
    let fit = if kind == LayoutReplacedKind::Svg {
        ObjectFit::Contain
    } else {
        computed.map_or(ObjectFit::Fill, |style| style.clone_object_fit())
    };
    let painted = compute_object_fit(container, object, fit);
    let free = LayoutSize::new(
        container.width - painted.width,
        container.height - painted.height,
    );
    let offset = computed.map_or(
        LayoutPoint::new(free.width * 0.5, free.height * 0.5),
        |style| {
            let position = style.clone_object_position();
            LayoutPoint::new(
                position
                    .horizontal
                    .resolve(CSSPixelLength::new(free.width))
                    .px(),
                position
                    .vertical
                    .resolve(CSSPixelLength::new(free.height))
                    .px(),
            )
        },
    );
    let destination = LayoutRect::new(
        areas.content_rect.x + offset.x,
        areas.content_rect.y + offset.y,
        painted.width,
        painted.height,
    );
    let sampling = computed
        .map(|style| style.clone_image_rendering().into())
        .unwrap_or_default();
    // A clip identical to the image destination applies edge coverage twice
    // in the raster backend: once while drawing the image quad and once while
    // compositing the clip. That makes an opaque solid image observably
    // lighter than a CSS background painted into the same fractional rect.
    // Keep the content clip only when it has actual work to do: rounded
    // corners or an object-fit/object-position result that escapes the box.
    let content_clip_needed = replaced_content_clip_needed(areas, destination);
    if content_clip_needed {
        snapshot.push_fragment(PaintFragment::PushClip {
            shape: paint_space
                .pixel_snapped_box_clip(areas.shape(BoxModelBox::Content), snapshot.pixel_grid()),
            transform: paint_space.property_transform(),
        });
    }
    let destination = paint_space.pre_transform_rect(destination);
    let image_transform = paint_space.property_transform();
    match &resource.content {
        LayoutImageContent::Raster(pixels) => {
            let image = snapshot.add_image(pixels.clone());
            snapshot.push_fragment(PaintFragment::Image(PaintImage {
                image,
                destination,
                sampling,
                transform: image_transform,
            }));
        }
        LayoutImageContent::SvgSource(svg) => {
            if let Some(scene) = svg.layout(painted) {
                let image = snapshot.add_svg_image(scene);
                snapshot.push_fragment(PaintFragment::SvgImage(PaintSvgImage {
                    image,
                    destination,
                    transform: image_transform,
                }));
            }
        }
        LayoutImageContent::SvgScene(scene) => {
            let transform = image_transform
                .concatenate(crate::LayoutTransform2D::translation(
                    destination.x,
                    destination.y,
                ))
                .concatenate(crate::LayoutTransform2D::scale(
                    f64::from(destination.width) / f64::from(object.width),
                    f64::from(destination.height) / f64::from(object.height),
                ));
            scene.paint(snapshot, transform);
        }
    }
    if content_clip_needed {
        snapshot.push_fragment(PaintFragment::PopLayer);
    }
}

fn replaced_content_clip_needed(areas: BoxAreas, destination: LayoutRect) -> bool {
    !areas.content_radii.is_zero()
        || destination.x < areas.content_rect.x
        || destination.y < areas.content_rect.y
        || destination.right() > areas.content_rect.right()
        || destination.bottom() > areas.content_rect.bottom()
}

fn project_unavailable_image<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    paint_space: PaintSpace,
    snapshot: &mut PaintSnapshot,
) where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    snapshot.push_diagnostic(PaintDiagnostic::new(
        "replaced-content-placeholder",
        format!(
            "{} uses an image content-box outline because pixels are unavailable",
            layout_box.source_label
        ),
        PaintDiagnosticSeverity::Warning,
    ));

    let content_rect = BoxAreas::for_box(projection, id).content_rect;
    // Match Blink's unavailable-image paint guard and 1px light-gray outline.
    // Keeping this separate from background projection preserves the author's
    // CSS background instead of turning the entire image box into a gray slab.
    if content_rect.width <= 2.0 || content_rect.height <= 2.0 {
        return;
    }
    let light_gray = PaintColor::new(211.0 / 255.0, 211.0 / 255.0, 211.0 / 255.0, 1.0);
    snapshot.push_fragment(PaintFragment::Border {
        fallback_for: None,
        rect: paint_space.pre_transform_rect(content_rect),
        widths: PaintEdgeSizes::new(1.0, 1.0, 1.0, 1.0),
        colors: PaintBorderColors::all(light_gray),
        styles: PaintBorderStyles::all(PaintBorderStyle::Solid),
        radii: PaintCornerRadii::ZERO,
        transform: paint_space.property_transform(),
    });
}

fn compute_object_fit(container: LayoutSize, object: LayoutSize, fit: ObjectFit) -> LayoutSize {
    match fit {
        ObjectFit::None => object,
        ObjectFit::Fill => container,
        ObjectFit::Contain => scale_to_ratio(container, object, f32::min),
        ObjectFit::Cover => scale_to_ratio(container, object, f32::max),
        ObjectFit::ScaleDown => {
            let contain = scale_to_ratio(container, object, f32::min);
            if object.width <= contain.width && object.height <= contain.height {
                object
            } else {
                contain
            }
        }
    }
}

fn scale_to_ratio(
    container: LayoutSize,
    object: LayoutSize,
    select: fn(f32, f32) -> f32,
) -> LayoutSize {
    let ratio = select(
        container.width / object.width,
        container.height / object.height,
    );
    LayoutSize::new(object.width * ratio, object.height * ratio)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_rendering_selects_the_raster_filter() {
        use ImageRendering::{Auto, CrispEdges, HighQuality, Pixelated, Smooth};
        for value in [Auto, Smooth, HighQuality] {
            assert_eq!(PaintImageSampling::from(value), PaintImageSampling::Linear);
        }
        for value in [CrispEdges, Pixelated] {
            assert_eq!(PaintImageSampling::from(value), PaintImageSampling::Nearest);
        }
    }

    #[test]
    fn object_fit_preserves_the_blitz_contain_and_cover_contract() {
        let container = LayoutSize::new(100.0, 100.0);
        let object = LayoutSize::new(200.0, 100.0);
        assert_eq!(
            compute_object_fit(container, object, ObjectFit::Contain),
            LayoutSize::new(100.0, 50.0)
        );
        assert_eq!(
            compute_object_fit(container, object, ObjectFit::Cover),
            LayoutSize::new(200.0, 100.0)
        );
        assert_eq!(
            compute_object_fit(container, object, ObjectFit::None),
            object
        );
    }

    #[test]
    fn contained_rectangular_replaced_content_does_not_double_clip_its_edges() {
        let content = LayoutRect::new(10.375, 20.0, 15.0, 15.0);
        let areas = BoxAreas::for_rect(content);

        assert!(!replaced_content_clip_needed(areas, content));
        assert!(!replaced_content_clip_needed(
            areas,
            LayoutRect::new(11.0, 21.0, 10.0, 10.0),
        ));
        assert!(replaced_content_clip_needed(
            areas,
            LayoutRect::new(9.0, 20.0, 17.0, 15.0),
        ));

        let mut rounded = areas;
        rounded.content_radii = PaintCornerRadii::all(crate::PaintCornerRadius::new(2.0, 2.0));
        assert!(replaced_content_clip_needed(rounded, content));
    }
}
