// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Narrowly adapted from DioxusLabs/blitz commit
// d788124ab881f9bb537cb452ec1d837604a374a8:
// - examples/screenshot.rs
// - packages/blitz-paint/src/render.rs
// - crates/anyrender_svg (parsed SVG tree execution)
// The source project is licensed MIT OR Apache-2.0.

//! Raster output and resource-budget regressions.

use moli_layout::{
    PaintBlendMode, PaintBorderColors, PaintBorderStyle, PaintBorderStyles, PaintBoxShadow,
    PaintBrush, PaintCaptureSurface, PaintColor, PaintCompositeMode, PaintCornerRadii,
    PaintCornerRadius, PaintEdgeSizes, PaintFilter, PaintFragment, PaintImage, PaintImageSampling,
    PaintPoint, PaintRect, PaintShape, PaintSnapshot, PaintSvgImage, PaintTransform2D,
    PaintViewport,
};
use peniko::Blob;
use std::sync::Arc;

use super::*;

fn snapshot(width: u32, height: u32, scale: f32) -> PaintSnapshot {
    PaintSnapshot::new(PaintViewport::new(width, height, scale), PaintColor::WHITE)
}

#[test]
fn rasterizes_into_existing_bgra_storage_with_straight_alpha() {
    let snapshot = PaintSnapshot::new(
        PaintViewport::new(2, 1, 2.),
        PaintColor::new(0.75, 0.5, 0.25, 0.5),
    );
    let layout = raster_buffer_layout(2., 1., 2.).unwrap();
    let expected = raster_snapshot(&snapshot).unwrap();
    let mut bytes = vec![255; layout.byte_len];
    let supplied_address = bytes.as_ptr();

    assert!(matches!(
        raster_snapshot_into(&snapshot, &mut bytes[..4], RasterPixelFormat::Bgra8),
        Err(PaintError::UnexpectedBufferLength { .. })
    ));
    assert_eq!(
        raster_snapshot_into(&snapshot, &mut bytes, RasterPixelFormat::Bgra8).unwrap(),
        layout
    );
    assert_eq!(supplied_address, bytes.as_ptr());
    let expected_pixels = expected.rgba.as_chunks::<4>().0;
    let actual_pixels = bytes.as_chunks::<4>().0;
    for (rgba, bgra) in expected_pixels.iter().zip(actual_pixels) {
        assert_eq!(*bgra, [rgba[2], rgba[1], rgba[0], rgba[3]]);
    }
    assert!(bytes[3] < 255);
}

#[test]
fn transparent_canvas_clears_reused_storage_around_partial_draws() {
    let mut snapshot = PaintSnapshot::new(PaintViewport::new(8, 4, 1.), PaintColor::TRANSPARENT);
    let mut bytes = [255; 8 * 4 * 4];
    raster_snapshot_into(&snapshot, &mut bytes, RasterPixelFormat::Rgba8).unwrap();
    assert_eq!(bytes, [0; 8 * 4 * 4]);

    bytes.fill(255);
    snapshot.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(0., 0., 1., 1.),
        PaintColor::BLACK,
    ));
    raster_snapshot_into(&snapshot, &mut bytes, RasterPixelFormat::Rgba8).unwrap();
    assert_eq!(&bytes[..4], &[0, 0, 0, 255]);
    assert!(bytes[4..].iter().all(|byte| *byte == 0));
}

#[test]
fn scene_output_checks_the_actual_raster_tile_region() {
    use moli_layout::{PaintTileAxis, PaintTileGrid, PaintTileSource, PaintTiles};

    let mut snapshot = snapshot(10_000, 10_000, 1.0);
    let image = snapshot.add_image(Arc::new(
        moli_image::RgbaImage::try_new(1, 1, vec![255; 4]).unwrap(),
    ));
    let axis = PaintTileAxis {
        start: 0.0,
        size: 1.0,
        step: 1.0,
        count: 10_000,
    };
    snapshot.push_fragment(PaintFragment::Tiles(Box::new(PaintTiles {
        source: PaintTileSource::Image(image, PaintImageSampling::Nearest),
        source_rect: PaintRect::new(0.0, 0.0, 1.0, 1.0),
        grid: PaintTileGrid {
            x: axis,
            y: axis,
            coverage: PaintRect::new(0.0, 0.0, 10_000.0, 10_000.0),
            snap_tiles: true,
        },
        transform: PaintTransform2D::IDENTITY,
    })));
    let mut scene = anyrender::Scene::new();
    assert_eq!(
        append_snapshot_to_scene(&mut scene, &snapshot),
        Err(PaintError::TransientRasterBudgetExceeded {
            required_bytes: 400_000_000,
            max_bytes: MAX_TRANSIENT_RASTER_BYTES,
        })
    );
    assert!(scene.commands.is_empty());
}

#[test]
fn box_shadow_blur_matches_css_sigma_at_retina_scale() {
    let mut snapshot = snapshot(1200, 716, 2.0);
    snapshot.push_fragment(PaintFragment::BoxShadow(PaintBoxShadow {
        rect: PaintRect::new(156.0, 95.0, 888.0, 390.0),
        radii: PaintCornerRadii::all(PaintCornerRadius::new(10.0, 10.0)),
        color: PaintColor::new(0.0, 0.0, 0.0, 0.8),
        offset: PaintPoint::new(0.0, 0.0),
        blur_radius: 64.0,
        spread_radius: 0.0,
        inset: false,
        transform: PaintTransform2D::IDENTITY,
    }));
    let image = raster_snapshot(&snapshot).unwrap();

    // Reference darkness from Chromium's software raster path. Sample both
    // the bottom edge and bottom-left corner, allowing for blur approximation.
    for (x, y, expected) in [
        (1200, 986, 81),
        (1200, 1034, 31),
        (1200, 1098, 3),
        (296, 986, 32),
        (280, 1002, 19),
        (248, 1034, 5),
    ] {
        let darkness = 255 - pixel(&image, x, y)[0];
        assert!(darkness.abs_diff(expected) <= 4, "({x}, {y}): {darkness}");
    }
    assert_eq!(pixel(&image, 1200, 500), [255, 255, 255, 255]);
}

#[test]
fn negative_box_shadow_spread_shrinks_or_collapses_the_caster() {
    let shadow = PaintBoxShadow {
        rect: PaintRect::new(20.0, 20.0, 40.0, 40.0),
        radii: PaintCornerRadii::default(),
        color: PaintColor::BLACK,
        offset: PaintPoint::new(52.0, 0.0),
        blur_radius: 2.0,
        spread_radius: -8.0,
        inset: false,
        transform: PaintTransform2D::IDENTITY,
    };
    for (transform, y) in [
        (PaintTransform2D::IDENTITY, 40),
        (PaintTransform2D::scale(1.0, 1.25), 50),
    ] {
        let mut snapshot = snapshot(128, 80, 1.0);
        let mut shadow = shadow.clone();
        shadow.transform = transform;
        snapshot.push_fragment(PaintFragment::BoxShadow(shadow.clone()));
        let image = raster_snapshot(&snapshot).unwrap();
        assert_eq!(pixel(&image, 75, y), [255; 4]);
        assert_eq!(pixel(&image, 85, y), [0, 0, 0, 255]);

        shadow.spread_radius = -24.0;
        snapshot.fragments[0] = PaintFragment::BoxShadow(shadow);
        let image = raster_snapshot(&snapshot).unwrap();
        assert!(image.rgba.iter().all(|&channel| channel == 255));
    }
}

#[test]
fn positive_box_shadow_spread_can_expand_an_empty_border_box() {
    for (width, height) in [(0.0, 48.0), (48.0, 0.0), (0.0, 0.0)] {
        for blur_radius in [0.0, 22.0] {
            let mut snapshot = snapshot(140, 140, 1.0);
            snapshot.push_fragment(PaintFragment::BoxShadow(PaintBoxShadow {
                rect: PaintRect::new(54.0, 54.0, width, height),
                radii: PaintCornerRadii::default(),
                color: PaintColor::BLACK,
                offset: PaintPoint::ZERO,
                blur_radius,
                spread_radius: 18.0,
                inset: false,
                transform: PaintTransform2D::IDENTITY,
            }));
            let image = raster_snapshot(&snapshot).unwrap();
            let ink = pixel(&image, 54 + width as u32 / 2, 54 + height as u32 / 2);
            assert!(
                ink[0] < 96,
                "size={width}x{height}, blur={blur_radius}: {ink:?}"
            );
            assert_eq!(pixel(&image, 2, 2), [255; 4]);
        }
    }
}

#[test]
fn inset_box_shadow_spread_shrinks_the_opening() {
    let mut snapshot = snapshot(110, 110, 1.0);
    let mut shadow = PaintBoxShadow {
        rect: PaintRect::new(24.0, 24.0, 56.0, 56.0),
        radii: PaintCornerRadii::all(PaintCornerRadius::new(7.0, 7.0)),
        color: PaintColor::BLACK,
        offset: PaintPoint::ZERO,
        blur_radius: 4.0,
        spread_radius: 6.0,
        inset: true,
        transform: PaintTransform2D::IDENTITY,
    };
    snapshot.push_fragment(PaintFragment::BoxShadow(shadow.clone()));
    let image = raster_snapshot(&snapshot).unwrap();
    let edge = pixel(&image, 27, 52);
    assert!(edge[0] < 75 && edge[3] == 255, "inset edge: {edge:?}");
    assert_eq!(pixel(&image, 52, 52), [255; 4]);
    assert_eq!(pixel(&image, 20, 52), [255; 4]);

    shadow.spread_radius = 40.0;
    snapshot.fragments[0] = PaintFragment::BoxShadow(shadow);
    let image = raster_snapshot(&snapshot).unwrap();
    assert_eq!(pixel(&image, 52, 52), [0, 0, 0, 255]);
    assert_eq!(pixel(&image, 20, 52), [255; 4]);
}

#[test]
fn zero_blur_box_shadow_keeps_square_spread_corners() {
    let mut snapshot = snapshot(80, 80, 1.0);
    snapshot.push_fragment(PaintFragment::BoxShadow(PaintBoxShadow {
        rect: PaintRect::new(18.0, 18.0, 32.0, 32.0),
        radii: PaintCornerRadii::default(),
        color: PaintColor::BLACK,
        offset: PaintPoint::ZERO,
        blur_radius: 0.0,
        spread_radius: 8.0,
        inset: false,
        transform: PaintTransform2D::IDENTITY,
    }));
    let image = raster_snapshot(&snapshot).unwrap();
    assert_eq!(pixel(&image, 11, 11), [0, 0, 0, 255]);
    assert_eq!(pixel(&image, 25, 25), [255; 4]);
    assert_eq!(pixel(&image, 9, 11), [255; 4]);
}

#[test]
fn maximum_corner_radii_leave_pill_corners_unpainted() {
    let mut snapshot = snapshot(120, 40, 1.0);
    snapshot.push_fragment(PaintFragment::Fill {
        fill_rule: moli_layout::PaintFillRule::NonZero,
        shape: PaintShape::RoundedRect {
            rect: PaintRect::new(0.0, 0.0, 120.0, 40.0),
            radii: PaintCornerRadii::all(PaintCornerRadius::new(f32::MAX, f32::MAX)),
        },
        brush: PaintBrush::Solid(PaintColor::new(0.0, 0.0, 1.0, 1.0)),
        transform: PaintTransform2D::IDENTITY,
    });

    let image = raster_snapshot(&snapshot).expect("pill fill should rasterize");
    for (x, y) in [(0, 0), (119, 0), (0, 39), (119, 39)] {
        assert_eq!(pixel(&image, x, y), [255, 255, 255, 255]);
    }
    assert_eq!(pixel(&image, 60, 0), [0, 0, 255, 255]);
    assert_eq!(pixel(&image, 60, 20), [0, 0, 255, 255]);
}

#[test]
fn rounded_border_keeps_top_arcs_when_the_bottom_edge_is_transparent() {
    let radius = PaintCornerRadius::new(26.0, 26.0);
    for bottom_width in [0.0, 1.0] {
        let mut snapshot = snapshot(128, 60, 2.0);
        snapshot.push_fragment(PaintFragment::Border {
            fallback_for: None,
            rect: PaintRect::new(4.0, 4.0, 120.0, 52.0),
            widths: PaintEdgeSizes::new(1.0, 1.0, bottom_width, 1.0),
            colors: PaintBorderColors {
                bottom: PaintColor::TRANSPARENT,
                ..PaintBorderColors::all(PaintColor::new(0.0, 0.0, 0.0, 1.0))
            },
            styles: PaintBorderStyles::default(),
            radii: PaintCornerRadii {
                top_left: radius,
                top_right: radius,
                ..PaintCornerRadii::default()
            },
            transform: PaintTransform2D::IDENTITY,
        });
        let image = raster_snapshot(&snapshot).expect("rounded border should rasterize");
        for (x, y) in [(23, 23), (232, 23)] {
            assert!(
                pixel(&image, x, y)[0] < 100,
                "rounded join at ({x}, {y}) should be painted with bottom width {bottom_width}"
            );
        }
        assert_eq!(pixel(&image, 8, 8), [255; 4]);
        assert_eq!(pixel(&image, 128, 111), [255; 4]);
    }
}

#[test]
fn rounded_border_miter_preserves_adjacent_edge_colors() {
    let mut snapshot = snapshot(128, 60, 2.0);
    snapshot.push_fragment(PaintFragment::Border {
        fallback_for: None,
        rect: PaintRect::new(4.0, 4.0, 120.0, 52.0),
        widths: PaintEdgeSizes::new(1.0, 1.0, 1.0, 1.0),
        colors: PaintBorderColors {
            top: PaintColor::new(1.0, 0.0, 0.0, 1.0),
            left: PaintColor::new(0.0, 0.0, 1.0, 1.0),
            ..PaintBorderColors::all(PaintColor::TRANSPARENT)
        },
        styles: PaintBorderStyles::default(),
        radii: PaintCornerRadii {
            top_left: PaintCornerRadius::new(26.0, 26.0),
            ..PaintCornerRadii::default()
        },
        transform: PaintTransform2D::IDENTITY,
    });
    let image = raster_snapshot(&snapshot).expect("two-color rounded border should rasterize");
    let top_arc = pixel(&image, 34, 15);
    let left_arc = pixel(&image, 15, 34);
    assert!(top_arc[0] == 255 && top_arc[2] < 100, "{top_arc:?}");
    assert!(left_arc[2] == 255 && left_arc[0] < 100, "{left_arc:?}");
}

#[test]
fn rounded_border_miter_stays_clear_of_the_opposite_corner() {
    let mut snapshot = snapshot(100, 100, 1.0);
    let large_radius = PaintCornerRadius::new(90.0, 90.0);
    snapshot.push_fragment(PaintFragment::Border {
        fallback_for: None,
        rect: PaintRect::new(0.0, 0.0, 100.0, 100.0),
        widths: PaintEdgeSizes::new(5.0, 5.0, 5.0, 5.0),
        colors: PaintBorderColors {
            top: PaintColor::new(1.0, 0.0, 0.0, 1.0),
            ..PaintBorderColors::all(PaintColor::TRANSPARENT)
        },
        styles: PaintBorderStyles::default(),
        radii: PaintCornerRadii {
            top_left: large_radius,
            bottom_right: large_radius,
            ..PaintCornerRadii::default()
        },
        transform: PaintTransform2D::IDENTITY,
    });
    let image = raster_snapshot(&snapshot).expect("opposing rounded corners should rasterize");
    assert_eq!(pixel(&image, 85, 2), [255, 0, 0, 255]);
    assert_eq!(pixel(&image, 75, 68), [255; 4]);
}

#[test]
fn asymmetric_rounded_border_stays_inside_the_outer_contour() {
    for reflected in [false, true] {
        let mut snapshot = snapshot(100, 100, 1.0);
        let transform = if reflected {
            PaintTransform2D::new([-1.0, 0.0, 0.0, 1.0, 100.0, 0.0])
        } else {
            PaintTransform2D::IDENTITY
        };
        snapshot.push_fragment(PaintFragment::Border {
            fallback_for: None,
            rect: PaintRect::new(0.0, 0.0, 100.0, 100.0),
            widths: PaintEdgeSizes::new(1.0, 50.0, 1.0, 1.0),
            colors: PaintBorderColors::all(PaintColor::new(1.0, 0.0, 0.0, 1.0)),
            styles: PaintBorderStyles::default(),
            radii: PaintCornerRadii {
                top_left: PaintCornerRadius::new(100.0, 100.0),
                ..PaintCornerRadii::default()
            },
            transform,
        });
        let image = raster_snapshot(&snapshot).expect("asymmetric rounded border should rasterize");
        let sample = |x, y| pixel(&image, if reflected { 99 - x } else { x }, y);
        assert_eq!(sample(80, 35), [255, 0, 0, 255]);
        assert_eq!(sample(30, 20), [255; 4]);
        assert_eq!(sample(15, 50), [255; 4]);
    }
}

#[test]
fn rounded_border_patterns_stay_inside_the_outer_contour() {
    let red = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let transparent = PaintBorderColors::all(PaintColor::TRANSPARENT);
    for (style, widths, colors, outside_pixel) in [
        (
            PaintBorderStyle::Dashed,
            PaintEdgeSizes::new(12.0, 1.0, 1.0, 1.0),
            PaintBorderColors {
                top: red,
                ..transparent
            },
            (300, 58),
        ),
        (
            PaintBorderStyle::Dotted,
            PaintEdgeSizes::new(1.0, 1.0, 1.0, 12.0),
            PaintBorderColors {
                left: red,
                ..transparent
            },
            (64, 30),
        ),
    ] {
        let mut snapshot = snapshot(168, 116, 2.0);
        snapshot.push_fragment(PaintFragment::Border {
            fallback_for: None,
            rect: PaintRect::new(12.0, 12.0, 144.0, 92.0),
            widths,
            colors,
            styles: PaintBorderStyles::all(style),
            radii: PaintCornerRadii::all(PaintCornerRadius::new(48.0, 48.0)),
            transform: PaintTransform2D::IDENTITY,
        });
        let image = raster_snapshot(&snapshot).expect("rounded pattern should rasterize");
        assert!(
            image
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[1] < 100)
        );
        assert_eq!(pixel(&image, outside_pixel.0, outside_pixel.1), [255; 4]);
    }
}

#[test]
fn rejects_zero_dimensions_before_backend_creation() {
    assert_eq!(
        raster_snapshot(&snapshot(0, 2, 1.0)),
        Err(PaintError::InvalidCaptureSurfaceDimensions {
            width: 0.0,
            height: 2.0,
        })
    );
    assert_eq!(
        raster_snapshot(&snapshot(2, 0, 1.0)),
        Err(PaintError::InvalidCaptureSurfaceDimensions {
            width: 2.0,
            height: 0.0,
        })
    );
}

#[test]
fn rejects_dimensions_above_vello_cpu_limit() {
    for (width, height) in [(65_408, 1), (1, 65_532)] {
        assert!(raster_snapshot(&snapshot(width, height, 1.)).is_ok());
    }
    for (width, height, limit) in [(65_409, 1, 65_408), (1, 65_533, 65_532)] {
        assert!(matches!(
            raster_snapshot(&snapshot(width, height, 1.)),
            Err(PaintError::BackendDimensionLimit { max_dimension, .. }) if max_dimension == limit
        ));
    }
    assert!(matches!(
        raster_snapshot(&snapshot(u32::from(u16::MAX) + 1, 1, 1.0)),
        Err(PaintError::BackendDimensionLimit { .. })
    ));
    assert!(matches!(
        raster_snapshot(&snapshot(1, u32::from(u16::MAX) + 1, 1.0)),
        Err(PaintError::BackendDimensionLimit { .. })
    ));
    assert!(matches!(
        raster_snapshot(&snapshot(u32::from(u16::MAX), 1, 1.01)),
        Err(PaintError::BackendDimensionLimit { .. })
    ));
}

#[test]
fn rejects_invalid_capture_device_scale() {
    for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert!(matches!(
            raster_snapshot(&snapshot(1, 1, scale)),
            Err(PaintError::InvalidCaptureDeviceScale { .. })
        ));
    }
}

#[test]
fn resource_budget_is_byte_based_instead_of_using_a_pixel_count_limit() {
    let dimensions = validate_dimensions(PaintCaptureSurface::new(4_097.0, 4_096.0, 1.0))
        .expect("dimensions supported by the backend");
    assert!(
        u64::from(dimensions.width) * u64::from(dimensions.height) > 16 * 1024 * 1024,
        "test surface must exceed the removed 16M-pixel limit"
    );
    assert_eq!(validate_resource_budget(dimensions, 0), Ok(()));
}

#[test]
fn rejects_nested_filters_over_transient_surface_budget() {
    let mut snapshot = snapshot(4_096, 4_096, 1.0);
    for _ in 0..4 {
        snapshot.push_fragment(PaintFragment::PushLayer {
            opacity: 1.0,
            blend_mode: PaintBlendMode::Normal,
            composite: PaintCompositeMode::SrcOver,
            clip: PaintShape::Rect(PaintRect::new(0.0, 0.0, 4_096.0, 4_096.0)),
            transform: PaintTransform2D::IDENTITY,
            filters: Box::new([PaintFilter::Brightness(1.0)]),
        });
    }
    for _ in 0..4 {
        snapshot.push_fragment(PaintFragment::PopLayer);
    }

    assert!(matches!(
        raster_snapshot(&snapshot),
        Err(PaintError::TransientRasterBudgetExceeded {
            required_bytes: 335_544_320,
            max_bytes: MAX_TRANSIENT_RASTER_BYTES,
        })
    ));
}

#[test]
fn deep_balanced_clip_scopes_pass_snapshot_validation() {
    let mut snapshot = snapshot(1, 1, 1.0);
    for _ in 0..4_097 {
        snapshot.push_fragment(PaintFragment::push_clip(PaintRect::new(0.0, 0.0, 1.0, 1.0)));
    }
    for _ in 0..4_097 {
        snapshot.push_fragment(PaintFragment::PopLayer);
    }

    assert_eq!(validate_fragment_stream(&snapshot), Ok(0));
}

#[test]
fn device_pixel_ratio_scales_output_and_fragments() {
    let mut snapshot = snapshot(2, 1, 2.0);
    snapshot.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(1.0, 0.0, 1.0, 1.0),
        PaintColor::new(1.0, 0.0, 0.0, 1.0),
    ));

    let image = raster_snapshot(&snapshot).expect("rasterization should succeed");
    assert_eq!((image.width, image.height), (4, 2));
    assert_eq!(pixel(&image, 0, 0), [255, 255, 255, 255]);
    assert_eq!(pixel(&image, 3, 1), [255, 0, 0, 255]);
}

#[test]
fn synthetic_oblique_angles_preserve_css_direction_after_the_glyph_y_flip() {
    let right_leaning = raster_synthetic_oblique_box(14.0);
    let right_top = ink_centroid(&right_leaning, 15);
    let right_bottom = ink_centroid(&right_leaning, 45);
    assert!(
        right_top > right_bottom + 5.0,
        "positive oblique angle must move the glyph top right: top={right_top}, bottom={right_bottom}"
    );

    let left_leaning = raster_synthetic_oblique_box(-14.0);
    let left_top = ink_centroid(&left_leaning, 15);
    let left_bottom = ink_centroid(&left_leaning, 45);
    assert!(
        left_top + 5.0 < left_bottom,
        "negative oblique angle must move the glyph top left: top={left_top}, bottom={left_bottom}"
    );
}

#[test]
fn snapshot_image_resource_rasterizes_without_copying_the_owned_pixels() {
    let pixels = std::sync::Arc::new(
        moli_image::RgbaImage::try_new(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255]).unwrap(),
    );
    let mut snapshot = snapshot(4, 2, 1.0);
    let image = snapshot.add_image(pixels.clone());
    snapshot.push_fragment(PaintFragment::Image(PaintImage {
        image,
        destination: PaintRect::new(0.0, 0.0, 4.0, 2.0),
        sampling: PaintImageSampling::Nearest,
        transform: PaintTransform2D::IDENTITY,
    }));

    assert_eq!(std::sync::Arc::strong_count(&pixels), 2);
    let rendered = raster_snapshot(&snapshot).expect("image fragment should rasterize");
    assert_eq!(pixel(&rendered, 0, 0), [255, 0, 0, 255]);
    assert_eq!(pixel(&rendered, 1, 1), [255, 0, 0, 255]);
    assert_eq!(pixel(&rendered, 2, 0), [0, 255, 0, 255]);
    assert_eq!(pixel(&rendered, 3, 1), [0, 255, 0, 255]);
    drop(snapshot);
    assert_eq!(
        std::sync::Arc::strong_count(&pixels),
        1,
        "one-shot snapshot drop must release its shared image reference"
    );
}

#[test]
fn repeated_snapshot_image_preserves_fractional_period_and_finite_bounds() {
    let mut snapshot = snapshot(24, 8, 1.0);
    let image = snapshot.add_image(Arc::new(
        moli_image::RgbaImage::try_new(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255]).unwrap(),
    ));
    snapshot.push_fragment(PaintFragment::Tiles(Box::new(moli_layout::PaintTiles {
        source: moli_layout::PaintTileSource::Image(image, PaintImageSampling::Nearest),
        source_rect: PaintRect::new(0.0, 0.0, 2.0, 1.0),
        grid: moli_layout::PaintTileGrid {
            x: moli_layout::PaintTileAxis::new(-0.5, 3.5, 3.5, 7),
            y: moli_layout::PaintTileAxis::new(0.0, 2.0, 2.0, 3),
            coverage: PaintRect::new(0.0, 0.0, 21.0, 6.0),
            snap_tiles: false,
        },
        transform: PaintTransform2D::IDENTITY,
    })));
    let rendered = raster_snapshot(&snapshot).expect("fractional repeated image");
    for x in [0, 3, 7, 10, 14, 17] {
        assert_eq!(pixel(&rendered, x, 1), [255, 0, 0, 255], "red at {x}");
    }
    for x in [1, 2, 5, 8, 9, 12, 15, 16, 19] {
        assert_eq!(pixel(&rendered, x, 1), [0, 255, 0, 255], "green at {x}");
    }
    assert_eq!(pixel(&rendered, 21, 1), [255; 4]);
    assert_eq!(pixel(&rendered, 1, 6), [255; 4]);
    assert_eq!(snapshot.fragments.len(), 1);
}

#[test]
fn source_rectangle_clamps_linear_sampling_across_a_spaced_tile_grid() {
    use moli_layout::{PaintTileAxis, PaintTileGrid, PaintTileSource, PaintTiles};

    let mut snapshot = snapshot(28, 9, 1.0);
    let image = snapshot.add_image(Arc::new(
        moli_image::RgbaImage::try_new(
            4,
            1,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 0, 0, 255,
            ],
        )
        .unwrap(),
    ));
    snapshot.push_fragment(PaintFragment::Tiles(Box::new(PaintTiles {
        source: PaintTileSource::Image(image, PaintImageSampling::Linear),
        source_rect: PaintRect::new(1.25, 0.0, 1.5, 1.0),
        grid: PaintTileGrid {
            x: PaintTileAxis::new(0.0, 8.0, 11.0, 3),
            y: PaintTileAxis::new(2.0, 4.0, 0.0, 1),
            coverage: PaintRect::new(1.0, 1.0, 24.0, 7.0),
            snap_tiles: true,
        },
        transform: PaintTransform2D::translation(1.0, 1.0),
    })));
    let result = raster_snapshot(&snapshot).unwrap();
    assert_eq!(pixel(&result, 2, 3), [0, 247, 8, 255]);
    for x in [12, 23] {
        assert_eq!(pixel(&result, x, 3), [0, 255, 0, 255]);
    }
    for x in [8, 19] {
        assert_eq!(pixel(&result, x, 6), [0, 0, 255, 255]);
    }
    for (x, y) in [(1, 3), (9, 3), (11, 3), (20, 6), (26, 3), (3, 7)] {
        assert_eq!(pixel(&result, x, y), [255; 4], "gap or clip at ({x}, {y})");
    }
    for x in 2..=8 {
        assert_eq!(pixel(&result, x, 3)[0], 0, "neighbor texel at {x}");
    }
    assert_eq!(snapshot.images.len(), 1);
}

#[test]
fn spaced_image_tiles_share_the_fractional_device_grid() {
    use moli_layout::{PaintTileAxis, PaintTileGrid, PaintTileSource, PaintTiles};

    let mut snapshot = snapshot(32, 16, 1.25);
    let image = snapshot.add_image(Arc::new(
        moli_image::RgbaImage::try_new(1, 1, vec![0, 0, 255, 255]).unwrap(),
    ));
    snapshot.push_fragment(PaintFragment::Tiles(Box::new(PaintTiles {
        source: PaintTileSource::Image(image, PaintImageSampling::Nearest),
        source_rect: PaintRect::new(0.0, 0.0, 1.0, 1.0),
        grid: PaintTileGrid {
            x: PaintTileAxis::new(0.9375, 4.0, 5.625, 3),
            y: PaintTileAxis::new(3.25, 4.0, 0.0, 1),
            coverage: PaintRect::new(0.0, 0.0, 32.0, 16.0),
            snap_tiles: true,
        },
        transform: PaintTransform2D::IDENTITY,
    })));
    let rendered = raster_snapshot(&snapshot).unwrap();
    for y in 0..rendered.height {
        for x in 0..rendered.width {
            let expected = if (4..9).contains(&y)
                && ((1..6).contains(&x) || (8..13).contains(&x) || (15..20).contains(&x))
            {
                [0, 0, 255, 255]
            } else {
                [255; 4]
            };
            assert_eq!(
                pixel(&rendered, x, y),
                expected,
                "tile or gap at ({x}, {y})"
            );
        }
    }
}

pub(super) fn native_svg_scene(
    source: &[u8],
    width: f32,
    height: f32,
) -> Arc<moli_layout::svg::SvgPaintScene> {
    moli_svg_dom::SvgImageDocument::parse(source, url::Url::parse("about:blank").unwrap())
        .expect("fixture SVG should parse")
        .layout(moli_layout::LayoutSize::new(width, height))
        .expect("fixture SVG should lay out")
}

#[test]
fn snapshot_svg_resource_rasterizes_at_its_resolved_destination_size() {
    let svg = native_svg_scene(br##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1" viewBox="0 0 2 1"><rect width="1" height="1" fill="#ff0000"/><rect x="1" width="1" height="1" fill="#00ff00"/></svg>"##, 20.0, 10.0);
    let mut snapshot = snapshot(20, 10, 1.0);
    let image = snapshot.add_svg_image(svg.clone());
    snapshot.push_fragment(PaintFragment::SvgImage(PaintSvgImage {
        image,
        destination: PaintRect::new(0.0, 0.0, 20.0, 10.0),
        transform: PaintTransform2D::IDENTITY,
    }));

    assert_eq!(Arc::strong_count(&svg), 2);
    let rendered = raster_snapshot(&snapshot).expect("SVG fragment should rasterize");
    assert_eq!(pixel(&rendered, 2, 5), [255, 0, 0, 255]);
    assert_eq!(pixel(&rendered, 17, 5), [0, 255, 0, 255]);
    drop(snapshot);
    assert_eq!(Arc::strong_count(&svg), 1);
}

#[test]
fn repeated_device_aligned_svg_images_keep_the_same_pixels() {
    let source = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
        <linearGradient id="fill"><stop stop-color="red" stop-opacity=".2"/>
            <stop offset="1" stop-color="blue" stop-opacity=".7"/></linearGradient>
        <circle cx="10" cy="10" r="8.5" fill="url(#fill)"/>
    </svg>"##;
    let render = |reuse| {
        let mut snapshot = snapshot(40, 20, 2.0);
        let first = native_svg_scene(source, 20.0, 20.0);
        for column in 0..2 {
            let svg = if reuse || column == 0 {
                first.clone()
            } else {
                native_svg_scene(source, 20.0, 20.0)
            };
            let image = snapshot.add_svg_image(svg);
            snapshot.push_fragment(PaintFragment::SvgImage(PaintSvgImage {
                image,
                destination: PaintRect::new((column * 20) as f32, 0.0, 20.0, 20.0),
                transform: PaintTransform2D::IDENTITY,
            }));
        }
        raster_snapshot(&snapshot).unwrap()
    };
    let actual = render(true);
    let expected = render(false);
    assert!(actual.rgba == expected.rgba);
}

#[test]
fn svg_pattern_repeats_a_single_clipped_period_with_transparent_spacing() {
    use anyrender::{Paint, recording::RenderCommand};
    use moli_layout::{LayoutSize, PaintTileAxis, PaintTileGrid, PaintTileSource, PaintTiles};

    let svg = native_svg_scene(
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4">
            <rect width="2" height="4" fill="red"/><rect x="2" width="2" height="2" fill="blue"/>
            <circle cx="3" cy="3" r="0.875" fill="lime" fill-opacity="0.5"/>
        </svg>"##,
        4.0,
        4.0,
    );
    let full = PaintRect::new(0.0, 0.0, 4.0, 4.0);
    let aligned = PaintTileAxis::new(-1.0, 4.0, 4.0, 5);
    let shift = PaintTransform2D::translation(0.5, 0.0);
    let identity = PaintTransform2D::IDENTITY;
    let gaps = PaintTileAxis::new(-1.0, 4.0, 5.0, 4);
    let partial_gap = PaintTileAxis::new(-1.0, 4.0, 20.0, 2);
    let uneven = PaintTileAxis::new(-1.0, 3.5, 3.5, 5);
    let varying_gap = PaintTileAxis::new(-1.0, 4.0, 5.5, 4);
    let slice = PaintRect::new(1.0, 0.0, 2.0, 4.0);
    for (dpr, x, source_rect, transform, repeat) in [
        (1.0, aligned, full, identity, true),
        (2.0, aligned, full, shift, true),
        (1.0, aligned, full, shift, false),
        (1.0, uneven, full, identity, false),
        (1.0, varying_gap, full, identity, false),
        (1.0, gaps, full, identity, true),
        (1.0, partial_gap, full, identity, true),
        (1.0, aligned, slice, identity, true),
        (2.0, gaps, slice, shift, true),
    ] {
        let mut snapshot = snapshot(18, 12, dpr);
        let id = snapshot.add_svg_image(svg.clone());
        snapshot.push_fragment(PaintFragment::Tiles(Box::new(PaintTiles {
            source: PaintTileSource::Svg(id, LayoutSize::new(4.0, 4.0)),
            source_rect,
            grid: PaintTileGrid {
                x,
                y: PaintTileAxis::new(-2.0, 4.0, 4.0, 3),
                coverage: PaintRect::new(1.0, 1.0, 15.0, 10.0),
                snap_tiles: true,
            },
            transform,
        })));
        let (layout, filter_depth) = validated_snapshot_layout(&snapshot).unwrap();
        let mut scene = anyrender::Scene::new();
        paint_fragment_stream(
            &mut scene,
            &snapshot,
            &snapshot.fragments,
            dpr.into(),
            layout.bounds(),
            &mut RasterCache::default().resources(layout.byte_len),
        )
        .unwrap();
        let one_image = matches!(scene.commands.as_slice(),
            [RenderCommand::Fill(fill)] if matches!(fill.brush, Paint::Image(_)));
        assert_eq!(
            one_image, repeat,
            "{dpr}x {x:?} {source_rect:?} {transform:?}"
        );
        // A cached period must preserve coverage and premultiplied color exactly.
        snapshot.canvas_color = PaintColor::TRANSPARENT;
        let mut pixels = vec![0; layout.byte_len];
        render_snapshot(&snapshot, layout, filter_depth, &mut pixels).unwrap();
        assert_eq!(
            pixels,
            raster_with_vector_resources(&snapshot),
            "{dpr}x {x:?} {source_rect:?} {transform:?}"
        );

        // Vello rounds coverage before compositing a cached pixel and during
        // compositing a vector edge. Only translucent edges can differ by one.
        snapshot.canvas_color = PaintColor::WHITE;
        let mut over_white = vec![0; layout.byte_len];
        render_snapshot(&snapshot, layout, filter_depth, &mut over_white).unwrap();
        let vector = raster_with_vector_resources(&snapshot);
        for ((cached, direct), source) in over_white
            .as_chunks::<4>()
            .0
            .iter()
            .zip(vector.as_chunks::<4>().0)
            .zip(pixels.as_chunks::<4>().0)
        {
            let tolerance = u8::from((1..255).contains(&source[3]));
            assert_eq!(cached[3], direct[3]);
            assert!(
                cached[..3]
                    .iter()
                    .zip(&direct[..3])
                    .all(|(a, b)| a.abs_diff(*b) <= tolerance),
                "{dpr}x {x:?} {source_rect:?} {transform:?} {cached:?} vs {direct:?}"
            );
        }
    }
}

fn filtered_svg_pattern() -> PaintSnapshot {
    use moli_layout::{LayoutSize, PaintTileAxis, PaintTileGrid, PaintTileSource, PaintTiles};

    let svg = native_svg_scene(
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="1536" height="512">
            <filter id="offset" filterUnits="userSpaceOnUse" x="0" y="0" width="1536" height="512">
                <feOffset dx="1"/>
            </filter>
            <rect x="30" width="1" height="512" filter="url(#offset)"/>
            <circle cx="75" cy="50" r="20.5" fill="red" fill-opacity="0.5"/>
        </svg>"##,
        1536.0,
        512.0,
    );
    assert!(svg.requires_raster_tiles());
    let mut frame = snapshot(1920, 1080, 1.0);
    let id = frame.add_svg_image(svg);
    frame.push_fragment(PaintFragment::Tiles(Box::new(PaintTiles {
        source: PaintTileSource::Svg(id, LayoutSize::new(1536.0, 512.0)),
        source_rect: PaintRect::new(0.0, 0.0, 1536.0, 512.0),
        grid: PaintTileGrid {
            x: PaintTileAxis::new(0.0, 1536.0, 1536.0, 2),
            y: PaintTileAxis::new(0.0, 512.0, 512.0, 3),
            coverage: PaintRect::new(0.0, 0.0, 1920.0, 1080.0),
            snap_tiles: true,
        },
        transform: PaintTransform2D::IDENTITY,
    })));

    frame
}

#[cfg(feature = "molio")]
#[test]
fn svg_pattern_filtered_band_matches_full_paint_with_a_cold_or_warm_cache() {
    let mut frame = filtered_svg_pattern();
    let mut warm = RasterCache::default();
    let full = warm.raster_snapshot(&frame).unwrap();
    assert_eq!(pixel(&full, 31, 100), [0, 0, 0, 255]);
    for (state, cache) in [("warm", &mut warm), ("cold", &mut RasterCache::default())] {
        let mut pixels = full.rgba.clone();
        cache
            .raster_rows_into(&frame, &mut pixels, RasterPixelFormat::Rgba8, 0..256)
            .unwrap();
        assert!(
            pixels == full.rgba,
            "band changed pixels with a {state} cache"
        );
    }

    // A genuinely small capture can use the bounded fallback. A tile left
    // over from the larger surface must not change its sampling.
    frame.surface = PaintCaptureSurface::new(64.0, 64.0, 1.0);
    let small = raster_snapshot(&frame).unwrap();
    assert!(warm.raster_snapshot(&frame).unwrap().rgba == small.rgba);
}

fn filtered_svg_pattern_with_full_cache() -> PaintSnapshot {
    let mut frame = filtered_svg_pattern();
    let pattern = frame.fragments.pop().unwrap();
    // These images occupy the cache during a full paint but are culled
    // when painting just the top band.
    let image = frame.add_svg_image(native_svg_scene(
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><rect width="1" height="1"/></svg>"#,
        1.0,
        1.0,
    ));
    for width in 1..=svg_image::MAX_ENTRIES {
        frame.push_fragment(PaintFragment::SvgImage(PaintSvgImage {
            image,
            destination: PaintRect::new(0.0, 900.0, width as f32, 1.0),
            transform: PaintTransform2D::IDENTITY,
        }));
    }
    frame.push_fragment(pattern);
    frame
}

#[test]
fn svg_pattern_reports_exhausted_transient_budget_when_the_cache_is_full() {
    let frame = filtered_svg_pattern_with_full_cache();
    let (layout, _) = validated_snapshot_layout(&frame).unwrap();
    let mut cache = RasterCache::default();
    let mut resources = cache.resources(layout.byte_len);
    // Leave one byte less than the chosen period without allocating a full
    // frame's worth of temporary images in this test.
    let period_bytes = 1536 * 512 * 4;
    resources.remaining_bytes = period_bytes - 1;
    assert_eq!(
        paint_snapshot_contents(
            &mut anyrender::Scene::new(),
            &frame,
            layout.bounds(),
            &mut resources
        ),
        Err(PaintError::TransientRasterBudgetExceeded {
            required_bytes: MAX_TRANSIENT_RASTER_BYTES + 1,
            max_bytes: MAX_TRANSIENT_RASTER_BYTES,
        })
    );
    assert_eq!(resources.remaining_bytes, period_bytes - 1);
}

#[cfg(feature = "molio")]
#[test]
fn svg_pattern_band_matches_full_paint_when_earlier_images_fill_the_cache() {
    let frame = filtered_svg_pattern_with_full_cache();
    let mut cache = RasterCache::default();
    let full = cache.raster_snapshot(&frame).unwrap();
    assert_eq!(pixel(&full, 31, 100), [0, 0, 0, 255]);
    let mut pixels = full.rgba.clone();
    cache
        .raster_rows_into(&frame, &mut pixels, RasterPixelFormat::Rgba8, 0..256)
        .unwrap();
    assert!(pixels == full.rgba);
}

#[cfg(feature = "molio")]
#[test]
fn raster_cache_shares_multiple_patterns_across_frames_but_keys_crops_and_sizes() {
    use moli_layout::{LayoutSize, PaintTileAxis, PaintTileGrid, PaintTileSource, PaintTiles};

    let make_scene = || {
        native_svg_scene(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4">
                <rect width="2" height="4" fill="red"/>
            </svg>"#,
            4.0,
            4.0,
        )
    };
    let mut cache = RasterCache::default();
    let mut pixels = vec![0; 16 * 8 * 4];
    let mut paint = |svg, size, phase, crop| {
        let mut frame = snapshot(16, 8, 1.0);
        let id = frame.add_svg_image(svg);
        frame.push_fragment(PaintFragment::Tiles(Box::new(PaintTiles {
            source: PaintTileSource::Svg(id, LayoutSize::new(4.0, 4.0)),
            source_rect: PaintRect::new(crop, 0.0, 2.0, 4.0),
            grid: PaintTileGrid {
                x: PaintTileAxis::new(phase, size, size, 5),
                y: PaintTileAxis::new(0.0, 4.0, 4.0, 2),
                coverage: PaintRect::new(0.0, 0.0, 16.0, 8.0),
                snap_tiles: true,
            },
            transform: PaintTransform2D::IDENTITY,
        })));
        let full = cache.raster_snapshot(&frame).unwrap();
        let image = cache.last_image();
        cache
            .raster_rows_into(&frame, &mut pixels, RasterPixelFormat::Rgba8, 0..8)
            .unwrap();
        assert_eq!(pixels, full.rgba);
        assert!(image.ptr_eq(&cache.last_image()));
        assert_eq!(
            pixel(&full, 0, 0),
            if crop == 0.0 {
                [255, 0, 0, 255]
            } else {
                [255; 4]
            }
        );
        image
    };

    let a = make_scene();
    let b = make_scene();
    let first = paint(a.clone(), 4.0, 0.0, 0.0);
    let other = paint(b.clone(), 4.0, 0.0, 0.0);
    assert!(!first.ptr_eq(&other));
    assert!(first.ptr_eq(&paint(a.clone(), 4.0, -1.0, 0.0)));
    let crop = paint(a.clone(), 4.0, 0.0, 2.0);
    assert!(!first.ptr_eq(&crop));
    let resized = paint(a.clone(), 8.0, 0.0, 0.0);
    assert_eq!(resized.upgrade().unwrap().width, 8);
    let weak_scene = Arc::downgrade(&a);
    drop(a);
    assert!(weak_scene.upgrade().is_none());
    assert!(other.ptr_eq(&paint(b, 4.0, -2.0, 0.0)));
    for stale in [first, resized, crop] {
        assert!(stale.upgrade().is_none());
    }
    assert!(other.upgrade().is_some());
    drop(cache);
    assert!(other.upgrade().is_none());
}

#[test]
fn tiled_svg_image_applies_software_mask_before_repetition() {
    use moli_layout::{LayoutSize, PaintTileAxis, PaintTileGrid, PaintTileSource, PaintTiles};

    let svg = native_svg_scene(
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8">
            <mask id="m"><rect width="8" height="8" fill="black"/><rect x="4" width="4" height="8" fill="white"/></mask>
            <rect width="8" height="8" fill="red" mask="url(#m)"/>
        </svg>"##,
        8.0,
        8.0,
    );
    let mut snapshot = snapshot(16, 8, 1.0);
    let image = snapshot.add_svg_image(svg);
    snapshot.push_fragment(PaintFragment::Tiles(Box::new(PaintTiles {
        source: PaintTileSource::Svg(image, LayoutSize::new(8.0, 8.0)),
        source_rect: PaintRect::new(0.0, 0.0, 8.0, 8.0),
        grid: PaintTileGrid {
            x: PaintTileAxis::new(0.0, 8.0, 8.0, 2),
            y: PaintTileAxis::new(0.0, 8.0, 0.0, 1),
            coverage: PaintRect::new(0.0, 0.0, 16.0, 8.0),
            snap_tiles: false,
        },
        transform: PaintTransform2D::IDENTITY,
    })));
    let rendered = raster_snapshot(&snapshot).unwrap();
    for x in [2, 10] {
        assert_eq!(pixel(&rendered, x, 3), [255, 255, 255, 255]);
    }
    for x in [6, 14] {
        assert_eq!(pixel(&rendered, x, 3), [255, 0, 0, 255]);
    }
}

#[test]
fn transformed_svg_text_matches_equivalent_authored_coordinates() {
    let render = |content: &str| {
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="60" font-family="DejaVu Sans" font-size="18">{content}</svg>"#
        );
        let svg = native_svg_scene(source.as_bytes(), 100.0, 60.0);
        let mut snapshot = snapshot(100, 60, 1.0);
        let image = snapshot.add_svg_image(svg);
        snapshot.push_fragment(PaintFragment::SvgImage(PaintSvgImage {
            image,
            destination: PaintRect::new(0.0, 0.0, 100.0, 60.0),
            transform: PaintTransform2D::IDENTITY,
        }));
        raster_snapshot(&snapshot).unwrap()
    };
    let grouped = render(
        r#"<g transform="translate(10 8)"><g transform="translate(10 7)"><text x="5" y="20">SVG</text></g></g>"#,
    );
    let positioned = render(r#"<text x="25" y="35">SVG</text>"#);
    assert!(
        positioned
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[0] < 128)
            .count()
            > 20,
        "the reference must contain glyph pixels"
    );
    assert_eq!(
        grouped.rgba, positioned.rgba,
        "flattened glyphs must apply their absolute ancestor transform exactly once"
    );
}

#[test]
fn fractional_svg_image_rows_share_pixel_snapped_boundaries() {
    let svg = native_svg_scene(br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 12"><rect width="96" height="12" fill="#008000"/></svg>"##, 96.0, 12.0);
    let mut snapshot = PaintSnapshot::new(
        PaintViewport::new(100, 101, 1.0),
        PaintColor::new(1.0, 0.0, 0.0, 1.0),
    );
    let image = snapshot.add_svg_image(svg);
    for row in 0..8 {
        snapshot.push_fragment(PaintFragment::SvgImage(PaintSvgImage {
            image,
            destination: PaintRect::new(0.0, row as f32 * 12.5, 100.0, 12.5),
            transform: PaintTransform2D::IDENTITY,
        }));
    }

    let rendered = raster_snapshot(&snapshot).expect("SVG rows should rasterize");
    for y in 0..100 {
        for x in 0..100 {
            assert_eq!(
                pixel(&rendered, x, y),
                [0, 128, 0, 255],
                "unexpected image coverage at ({x}, {y})"
            );
        }
    }
    for x in 0..100 {
        assert_eq!(
            pixel(&rendered, x, 100),
            [255, 0, 0, 255],
            "SVG content escaped its snapped destination at ({x}, 100)"
        );
    }
}

#[test]
fn missing_snapshot_image_resource_is_rejected_before_backend_creation() {
    let mut snapshot = snapshot(1, 1, 1.0);
    snapshot.push_fragment(PaintFragment::Image(PaintImage {
        image: moli_layout::PaintImageId::from_index(0),
        destination: PaintRect::new(0.0, 0.0, 1.0, 1.0),
        sampling: PaintImageSampling::Linear,
        transform: PaintTransform2D::IDENTITY,
    }));

    assert_eq!(
        raster_snapshot(&snapshot),
        Err(PaintError::MissingImageResource { index: 0 })
    );
}

#[test]
fn missing_snapshot_svg_resource_is_rejected_before_backend_creation() {
    let mut snapshot = snapshot(1, 1, 1.0);
    snapshot.push_fragment(PaintFragment::SvgImage(PaintSvgImage {
        image: moli_layout::PaintSvgImageId::from_index(0),
        destination: PaintRect::new(0.0, 0.0, 1.0, 1.0),
        transform: PaintTransform2D::IDENTITY,
    }));

    assert_eq!(
        raster_snapshot(&snapshot),
        Err(PaintError::MissingSvgImageResource { index: 0 })
    );
}

#[test]
fn border_edges_are_rasterized_inside_the_border_box() {
    let red = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let mut snapshot = snapshot(8, 8, 1.0);
    snapshot.push_fragment(PaintFragment::border(
        PaintRect::new(1.0, 1.0, 6.0, 6.0),
        PaintEdgeSizes::new(1.0, 1.0, 1.0, 1.0),
        PaintBorderColors::all(red),
    ));

    let image = raster_snapshot(&snapshot).unwrap();
    assert_eq!(pixel(&image, 3, 1), [255, 0, 0, 255]);
    assert_eq!(pixel(&image, 1, 3), [255, 0, 0, 255]);
    assert_eq!(pixel(&image, 3, 3), [255, 255, 255, 255]);
}

#[test]
fn fractional_box_borders_snap_before_rasterization() {
    let green = PaintColor::new(0.0, 1.0, 0.0, 1.0);
    let gray = PaintColor::new(128.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0, 1.0);
    let rect = PaintRect::new(1.09375, 1.0, 6.0, 6.0);
    let mut snapshot = snapshot(8, 8, 1.0);
    snapshot.push_fragment(PaintFragment::solid_rect(rect, green));
    snapshot.push_fragment(PaintFragment::border(
        rect,
        PaintEdgeSizes::new(1.0, 1.0, 1.0, 1.0),
        PaintBorderColors::all(gray),
    ));

    let image = raster_snapshot(&snapshot).unwrap();
    for coordinate in 1..7 {
        assert_eq!(pixel(&image, 1, coordinate), [128, 128, 128, 255]);
        assert_eq!(pixel(&image, 6, coordinate), [128, 128, 128, 255]);
    }
}

#[test]
fn repeated_small_rounded_borders_match_strokes_with_scroll_and_clipping() {
    let radii = PaintCornerRadii::all(PaintCornerRadius::new(2.0, 2.0));
    let scroll = PaintTransform2D::translation(0.0, -6.0);
    let colors = [
        (
            PaintColor::new(0.94, 0.95, 0.96, 1.0),
            PaintColor::new(0.11, 0.15, 0.21, 0.06),
        ),
        (
            PaintColor::new(0.61, 0.91, 0.67, 1.0),
            PaintColor::new(0.85, 0.10, 0.25, 0.06),
        ),
        (
            PaintColor::new(0.25, 0.77, 0.39, 1.0),
            PaintColor::new(0.0, 0.35, 0.92, 0.06),
        ),
    ];
    let mut snapshot = snapshot(44, 20, 1.0);
    snapshot.push_fragment(PaintFragment::push_clip(PaintRect::new(
        5.0, 0.0, 34.0, 12.0,
    )));
    for (x, (background, border)) in [2.0, 15.0, 28.0].into_iter().zip(colors) {
        let rect = PaintRect::new(x, 8.0, 10.0, 10.0);
        snapshot.push_fragment(PaintFragment::solid_rounded_rect(
            rect, radii, background, scroll,
        ));
        snapshot.push_fragment(PaintFragment::Border {
            fallback_for: None,
            rect,
            widths: PaintEdgeSizes::new(1.0, 1.0, 1.0, 1.0),
            colors: PaintBorderColors::all(border),
            styles: PaintBorderStyles::all(PaintBorderStyle::Solid),
            radii,
            transform: scroll,
        });
    }
    snapshot.push_fragment(PaintFragment::PopLayer);

    assert_eq!(
        raster_snapshot(&snapshot).unwrap().rgba,
        raster_with_vector_resources(&snapshot),
    );
}

#[test]
fn clipped_large_rounded_borders_match_strokes() {
    let cases = [
        (
            PaintRect::new(-13_264.0, -503.0, 20_000.0, 20_000.0),
            10_000.0,
            1.0,
            PaintTransform2D::IDENTITY,
        ),
        (
            PaintRect::new(0.0, 0.0, 200.0, 200.0),
            100.0,
            80.0,
            PaintTransform2D::new([100.0, 0.0, 0.0, 100.0, -13_264.0, -503.0]),
        ),
    ];
    for (rect, radius, width, transform) in cases {
        let mut snapshot = snapshot(128, 128, 1.0);
        snapshot.push_fragment(PaintFragment::push_clip(PaintRect::new(
            16.0, 16.0, 96.0, 96.0,
        )));
        snapshot.push_fragment(PaintFragment::Border {
            fallback_for: None,
            rect,
            widths: PaintEdgeSizes::new(width, width, width, width),
            colors: PaintBorderColors::all(PaintColor::new(0.0, 0.0, 0.0, 1.0)),
            styles: PaintBorderStyles::all(PaintBorderStyle::Solid),
            radii: PaintCornerRadii::all(PaintCornerRadius::new(radius, radius)),
            transform,
        });
        snapshot.push_fragment(PaintFragment::PopLayer);

        let strokes = raster_with_vector_resources(&snapshot);
        assert!(
            strokes
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[0] < 255)
        );
        let image = raster_snapshot(&snapshot).unwrap();
        assert!(
            image.rgba == strokes,
            "border with radius {radius} and {transform:?}"
        );
    }
}

fn raster_with_vector_resources(snapshot: &PaintSnapshot) -> Vec<u8> {
    let (layout, filter_depth) = validated_snapshot_layout(snapshot).unwrap();
    let mut pixels = vec![0; layout.byte_len];
    render_snapshot_with_resources(
        snapshot,
        layout,
        filter_depth,
        &mut pixels,
        &mut RasterPaintResources::new(layout.byte_len),
    )
    .unwrap();
    pixels
}

#[test]
fn rectangular_clip_scopes_bound_following_fragments() {
    let mut snapshot = snapshot(4, 2, 1.0);
    snapshot.push_fragment(PaintFragment::push_clip(PaintRect::new(0.0, 0.0, 2.0, 2.0)));
    snapshot.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(0.0, 0.0, 4.0, 2.0),
        PaintColor::new(1.0, 0.0, 0.0, 1.0),
    ));
    snapshot.push_fragment(PaintFragment::PopLayer);

    let image = raster_snapshot(&snapshot).unwrap();
    assert_eq!(pixel(&image, 1, 1), [255, 0, 0, 255]);
    assert_eq!(pixel(&image, 3, 1), [255, 255, 255, 255]);
}

#[test]
fn color_filter_layers_apply_the_specified_matrix() {
    let mut snapshot = snapshot(2, 2, 1.0);
    snapshot.push_fragment(PaintFragment::PushLayer {
        opacity: 1.0,
        blend_mode: PaintBlendMode::Normal,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(PaintRect::new(0.0, 0.0, 2.0, 2.0)),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::new([PaintFilter::Brightness(0.0)]),
    });
    snapshot.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(0.0, 0.0, 2.0, 2.0),
        PaintColor::new(1.0, 0.0, 0.0, 1.0),
    ));
    snapshot.push_fragment(PaintFragment::PopLayer);

    let image = raster_snapshot(&snapshot).unwrap();
    let pixel = pixel(&image, 1, 1);
    assert!(pixel[0] <= 2 && pixel[1] <= 2 && pixel[2] <= 2);
    assert_eq!(pixel[3], 255);
}

#[test]
fn transparent_raster_and_filter_readbacks_preserve_straight_alpha() {
    for filter in [None, Some(PaintFilter::Invert(1.0))] {
        let filtered = filter.is_some();
        let mut snapshot = snapshot(2, 2, 1.0);
        snapshot.canvas_color = PaintColor::TRANSPARENT;
        snapshot.push_fragment(PaintFragment::PushLayer {
            opacity: 1.0,
            blend_mode: PaintBlendMode::Normal,
            composite: PaintCompositeMode::SrcOver,
            clip: PaintShape::Rect(PaintRect::new(0.0, 0.0, 2.0, 2.0)),
            transform: PaintTransform2D::IDENTITY,
            filters: filter.into_iter().collect(),
        });
        snapshot.push_fragment(PaintFragment::solid_rect(
            PaintRect::new(0.0, 0.0, 2.0, 2.0),
            PaintColor::new(1.0, 0.0, 0.0, 0.5),
        ));
        snapshot.push_fragment(PaintFragment::PopLayer);
        let image = raster_snapshot(&snapshot).unwrap();
        assert_eq!(
            pixel(&image, 0, 0),
            if filtered {
                [0, 255, 255, 128]
            } else {
                [255, 0, 0, 128]
            }
        );
    }
}

#[test]
fn backend_filter_handles_inner_clip_layers_without_panicking() {
    let mut snapshot = snapshot(100, 100, 1.0);
    snapshot.push_fragment(PaintFragment::PushLayer {
        opacity: 1.0,
        blend_mode: PaintBlendMode::Normal,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(PaintRect::new(25.0, 25.0, 50.0, 50.0)),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::new([PaintFilter::Blur(10.0)]),
    });
    snapshot.push_fragment(PaintFragment::push_clip(PaintRect::new(
        30.0, 30.0, 40.0, 40.0,
    )));
    snapshot.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(0.0, 0.0, 100.0, 100.0),
        PaintColor::new(1.0, 0.0, 0.0, 1.0),
    ));
    snapshot.push_fragment(PaintFragment::PopLayer);
    snapshot.push_fragment(PaintFragment::PopLayer);

    let image = raster_snapshot(&snapshot).expect("nested clipped filter must not panic");
    let center = pixel(&image, 50, 50);
    let blurred_edge = pixel(&image, 27, 50);
    assert_eq!(center[0], 255);
    assert!(center[1] < 128 && center[1] == center[2]);
    assert_eq!(center[3], 255);
    assert_eq!(blurred_edge[0], 255);
    assert!(blurred_edge[1] > 0 && blurred_edge[1] < 255);
    assert_eq!(blurred_edge[1], blurred_edge[2]);
    assert!(center[1] < blurred_edge[1]);
    assert_eq!(pixel(&image, 10, 10), [255, 255, 255, 255]);
}

#[test]
fn malformed_clip_and_font_references_are_structured_errors() {
    let mut pop = snapshot(2, 2, 1.0);
    pop.push_fragment(PaintFragment::PopLayer);
    assert_eq!(
        raster_snapshot(&pop),
        Err(PaintError::LayerStackUnderflow { fragment_index: 0 })
    );

    let mut push = snapshot(2, 2, 1.0);
    push.push_fragment(PaintFragment::push_clip(PaintRect::new(0.0, 0.0, 1.0, 1.0)));
    assert_eq!(
        raster_snapshot(&push),
        Err(PaintError::UnclosedLayerStack { depth: 1 })
    );

    let mut glyph = snapshot(2, 2, 1.0);
    glyph.push_fragment(PaintFragment::GlyphRun(moli_layout::PaintGlyphRun {
        text: None,
        font: moli_layout::PaintFontId::from_index(0),
        font_size: 12.0,
        normalized_coords: Vec::new(),
        color: PaintColor::BLACK,
        glyph_skew_radians: None,
        glyph_embolden: moli_layout::PaintPoint::ZERO,
        glyphs: vec![moli_layout::PaintGlyph {
            id: 1,
            x: 0.0,
            y: 1.0,
        }],
        transform: moli_layout::PaintTransform2D::IDENTITY,
        stroke: None,
    }));
    assert_eq!(
        raster_snapshot(&glyph),
        Err(PaintError::MissingFontResource { index: 0 })
    );
}

fn raster_synthetic_oblique_box(skew_degrees: f32) -> RasterImage {
    let mut snapshot = snapshot(80, 60, 1.0);
    let font = peniko::FontData::new(
        Blob::from(
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../moli-layout/tests/fixtures/moli-ahem.ttf"
            ))
            .to_vec(),
        ),
        0,
    );
    let font = snapshot.intern_font(&font);
    snapshot.push_fragment(PaintFragment::GlyphRun(moli_layout::PaintGlyphRun {
        text: None,
        font,
        font_size: 50.0,
        normalized_coords: Vec::new(),
        color: PaintColor::BLACK,
        glyph_skew_radians: Some(skew_degrees.to_radians()),
        glyph_embolden: moli_layout::PaintPoint::ZERO,
        // The fixture's .notdef glyph is a deterministic 600 x 800 box.
        glyphs: vec![moli_layout::PaintGlyph {
            id: 0,
            x: 20.0,
            y: 50.0,
        }],
        transform: moli_layout::PaintTransform2D::IDENTITY,
        stroke: None,
    }));
    raster_snapshot(&snapshot).expect("synthetic oblique fixture should rasterize")
}

fn ink_centroid(image: &RasterImage, y: u32) -> f32 {
    let (weighted_x, coverage) = (0..image.width).fold((0.0, 0.0), |acc, x| {
        let ink = f32::from(255 - pixel(image, x, y)[0]);
        (acc.0 + x as f32 * ink, acc.1 + ink)
    });
    assert!(coverage > 0.0, "fixture row {y} must contain glyph ink");
    weighted_x / coverage
}

fn pixel(image: &RasterImage, x: u32, y: u32) -> [u8; 4] {
    let offset = ((y * image.width + x) * 4) as usize;
    image.rgba[offset..offset + 4]
        .try_into()
        .expect("one RGBA pixel")
}

#[test]
fn nested_paths_preserve_nonzero_and_evenodd_fill_rules() {
    use moli_layout::{PaintFillRule, PaintPath, PaintPathElement as E, PaintPoint as P};
    let path = PaintPath {
        bounds: PaintRect::new(0., 0., 16., 16.),
        elements: vec![
            E::MoveTo(P::new(0., 0.)),
            E::LineTo(P::new(16., 0.)),
            E::LineTo(P::new(16., 16.)),
            E::LineTo(P::new(0., 16.)),
            E::Close,
            E::MoveTo(P::new(4., 4.)),
            E::LineTo(P::new(12., 4.)),
            E::LineTo(P::new(12., 12.)),
            E::LineTo(P::new(4., 12.)),
            E::Close,
        ],
    };
    for (rule, center) in [
        (PaintFillRule::NonZero, [0, 0, 0, 255]),
        (PaintFillRule::EvenOdd, [255, 255, 255, 255]),
    ] {
        let mut snapshot = snapshot(16, 16, 1.);
        snapshot.push_fragment(PaintFragment::Fill {
            shape: PaintShape::Path(path.clone()),
            brush: PaintBrush::Solid(PaintColor::BLACK),
            transform: PaintTransform2D::IDENTITY,
            fill_rule: rule,
        });
        let image = raster_snapshot(&snapshot).unwrap();
        assert_eq!(pixel(&image, 1, 1), [0, 0, 0, 255]);
        assert_eq!(pixel(&image, 8, 8), center);
    }
}

pub(super) fn ahem_run(
    snapshot: &mut PaintSnapshot,
    stroke: Option<moli_layout::PaintTextStroke>,
    embolden: f32,
) -> moli_layout::PaintGlyphRun {
    let font = peniko::FontData::new(
        Blob::from(
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../moli-layout/tests/fixtures/moli-ahem.ttf"
            ))
            .to_vec(),
        ),
        0,
    );
    moli_layout::PaintGlyphRun {
        text: None,
        font: snapshot.intern_font(&font),
        font_size: 50.0,
        normalized_coords: Vec::new(),
        color: PaintColor::BLACK,
        glyph_skew_radians: None,
        glyph_embolden: moli_layout::PaintPoint::new(embolden, embolden),
        // The fixture's .notdef glyph is a deterministic 600 x 800 box:
        // x 20..50, y 10..50 at 50px.
        glyphs: vec![moli_layout::PaintGlyph {
            id: 0,
            x: 20.0,
            y: 50.0,
        }],
        transform: moli_layout::PaintTransform2D::IDENTITY,
        stroke,
    }
}

fn raster_stroked_ahem_box(
    stroke: Option<moli_layout::PaintTextStroke>,
    embolden: f32,
) -> RasterImage {
    let mut snapshot = snapshot(80, 60, 1.0);
    let run = ahem_run(&mut snapshot, stroke, embolden);
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    raster_snapshot(&snapshot).expect("stroked glyph fixture should rasterize")
}

const RED: PaintColor = PaintColor::new(1.0, 0.0, 0.0, 1.0);

fn is_red(px: [u8; 4]) -> bool {
    px[0] > 200 && px[1] < 60 && px[2] < 60
}

fn is_black(px: [u8; 4]) -> bool {
    px[0] < 60 && px[1] < 60 && px[2] < 60
}

#[test]
fn text_stroke_is_centered_on_the_outline_and_painted_over_the_fill() {
    let plain = raster_stroked_ahem_box(None, 0.0);
    assert_eq!(pixel(&plain, 17, 30), [255, 255, 255, 255]);
    assert!(is_black(pixel(&plain, 21, 30)));

    let image = raster_stroked_ahem_box(
        Some(moli_layout::PaintTextStroke::css(8.0, RED, false)),
        0.0,
    );
    // Outer half (4px) outside the outline.
    assert!(is_red(pixel(&image, 17, 30)), "{:?}", pixel(&image, 17, 30));
    assert_eq!(pixel(&image, 14, 30), [255, 255, 255, 255]);
    // Inner half is painted over the fill with the default paint-order.
    assert!(is_red(pixel(&image, 21, 30)), "{:?}", pixel(&image, 21, 30));
    assert!(is_black(pixel(&image, 35, 30)));
}

#[test]
fn paint_order_stroke_fill_paints_the_stroke_beneath_the_fill() {
    let image =
        raster_stroked_ahem_box(Some(moli_layout::PaintTextStroke::css(8.0, RED, true)), 0.0);
    assert!(is_red(pixel(&image, 17, 30)), "{:?}", pixel(&image, 17, 30));
    // The fill covers the inner half of the stroke.
    assert!(
        is_black(pixel(&image, 21, 30)),
        "{:?}",
        pixel(&image, 21, 30)
    );
    assert!(is_black(pixel(&image, 35, 30)));
}

#[test]
fn text_stroke_uses_miter_joins_and_bevels_above_limit_four() {
    let mut snapshot = snapshot(240, 180, 1.0);
    let font = peniko::FontData::new(
        Blob::from(include_bytes!("../../tests/fixtures/moli-text-stroke.ttf").to_vec()),
        0,
    );
    let mut run = ahem_run(&mut snapshot, None, 0.0);
    run.font = snapshot.intern_font(&font);
    run.font_size = 100.0;
    run.color = PaintColor::TRANSPARENT;
    run.stroke = Some(moli_layout::PaintTextStroke::css(10.0, RED, false));
    run.glyphs = vec![
        moli_layout::PaintGlyph {
            id: 1,
            x: 50.0,
            y: 130.0,
        },
        moli_layout::PaintGlyph {
            id: 2,
            x: 150.0,
            y: 130.0,
        },
    ];
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    let image = raster_snapshot(&snapshot).unwrap();
    // A's miter ratio is 2.85: the pointed join reaches above a round join.
    assert!(is_red(pixel(&image, 80, 38)), "{:?}", pixel(&image, 80, 38));
    // B's ratio is 8.06: limit 4 bevels the tip instead of rounding it or
    // allowing the long spike produced by PDF's default limit of 10.
    assert_eq!(pixel(&image, 180, 43), [255, 255, 255, 255]);
    assert!(is_red(pixel(&image, 180, 52)));
}

#[test]
fn text_stroke_follows_synthetic_bold_outline_expansion() {
    let stroke = Some(moli_layout::PaintTextStroke::css(2.0, RED, true));
    // Embolden is expressed in local CSS pixels, independent of the font's
    // UPEM: 2px moves the fill edge to x=18 and the stroke to 17..19.
    let regular = raster_stroked_ahem_box(stroke.clone(), 0.0);
    let bold = raster_stroked_ahem_box(stroke, 2.0);
    let bold_fill = raster_stroked_ahem_box(None, 2.0);
    assert_eq!(pixel(&regular, 17, 30), [255, 255, 255, 255]);
    assert!(
        is_black(pixel(&bold_fill, 18, 30)),
        "{:?}",
        pixel(&bold_fill, 18, 30)
    );
    assert_eq!(pixel(&bold_fill, 17, 30), [255, 255, 255, 255]);
    assert!(is_red(pixel(&bold, 17, 30)), "{:?}", pixel(&bold, 17, 30));
    assert!(is_black(pixel(&bold, 18, 30)), "{:?}", pixel(&bold, 18, 30));
    assert_eq!(pixel(&bold, 16, 30), [255, 255, 255, 255]);
}

#[test]
fn synthetic_bold_fill_and_stroke_share_css_pixel_geometry_across_upem_and_sizes() {
    use moli_layout::{PaintFillRule, PaintPath, PaintPathElement as E, PaintPoint, PaintStroke};
    use skrifa::MetadataProvider;
    for bytes in [
        include_bytes!("../../tests/fixtures/moli-text-stroke.ttf").as_slice(),
        include_bytes!("../../tests/fixtures/moli-text-stroke-250.ttf").as_slice(),
    ] {
        let font = peniko::FontData::new(Blob::from(bytes.to_vec()), 0);
        let face = skrifa::FontRef::from_index(bytes, 0).unwrap();
        let id = face.charmap().map('R').unwrap().to_u32();
        for font_size in [20.0, 50.0, 80.0] {
            for order in [None, Some(false), Some(true)] {
                let mut actual = snapshot(140, 140, 1.0);
                let mut run = ahem_run(&mut actual, None, 0.3);
                run.font = actual.intern_font(&font);
                run.font_size = font_size;
                run.glyphs[0] = moli_layout::PaintGlyph {
                    id,
                    x: 40.0,
                    y: 100.0,
                };
                run.stroke = order
                    .map(|paint_first| moli_layout::PaintTextStroke::css(2.0, RED, paint_first));
                actual.push_fragment(PaintFragment::GlyphRun(run));

                // Ground truth is an ordinary rectangle expanded by 0.3px,
                // with a 2px stroke around that new contour. In particular the
                // inner stroke edge must not move another 0.6px into the fill.
                let (left, top, right, bottom) = (
                    39.7,
                    100.0 - font_size * 0.8 - 0.3,
                    40.0 + font_size * 0.6 + 0.3,
                    100.3,
                );
                let rect = PaintRect::new(left, top, right - left, bottom - top);
                let fill = PaintFragment::Fill {
                    fill_rule: PaintFillRule::NonZero,
                    shape: PaintShape::Rect(rect),
                    brush: PaintBrush::Solid(PaintColor::BLACK),
                    transform: PaintTransform2D::IDENTITY,
                };
                let stroke = PaintFragment::Stroke(PaintStroke {
                    path: PaintPath {
                        bounds: rect,
                        elements: vec![
                            E::MoveTo(PaintPoint::new(left, top)),
                            E::LineTo(PaintPoint::new(right, top)),
                            E::LineTo(PaintPoint::new(right, bottom)),
                            E::LineTo(PaintPoint::new(left, bottom)),
                            E::Close,
                        ],
                    },
                    width: 2.0,
                    color: RED,
                    join: moli_layout::PaintLineJoin::Miter,
                    start_cap: moli_layout::PaintLineCap::Butt,
                    end_cap: moli_layout::PaintLineCap::Butt,
                    miter_limit: 4.0,
                    dash_pattern: Vec::new(),
                    dash_offset: 0.0,
                    transform: PaintTransform2D::IDENTITY,
                });
                let mut reference = snapshot(140, 140, 1.0);
                if order == Some(true) {
                    reference.push_fragment(stroke.clone());
                }
                reference.push_fragment(fill);
                if order == Some(false) {
                    reference.push_fragment(stroke);
                }
                let actual = raster_snapshot(&actual).unwrap();
                let reference = raster_snapshot(&reference).unwrap();
                let difference = actual
                    .rgba
                    .iter()
                    .zip(&reference.rgba)
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap();
                assert!(
                    difference <= 1,
                    "size={font_size}, order={order:?}, difference={difference}"
                );
            }
        }
    }
}

#[test]
fn transparent_or_zero_width_text_stroke_paints_nothing() {
    let plain = raster_stroked_ahem_box(None, 0.0);
    for stroke in [
        moli_layout::PaintTextStroke::css(0.0, RED, false),
        moli_layout::PaintTextStroke::css(8.0, PaintColor::TRANSPARENT, false),
        moli_layout::PaintTextStroke::css(f32::NAN, RED, false),
    ] {
        assert_eq!(raster_stroked_ahem_box(Some(stroke), 0.0), plain);
    }
}

#[test]
fn html_text_shadow_uses_fill_ink_in_both_paint_orders() {
    // Chromium's GraphicsContext::DrawTextPasses clears the shadow looper on
    // the stroke pass when fill mode is present, in either paint order:
    // https://github.com/chromium/chromium/blob/main/third_party/blink/renderer/platform/graphics/graphics_context.cc
    // This contract is for ordinary HTML text; SVG has its own paint path.
    let mut reference = None;
    for stroke in [None, Some(false), Some(true)] {
        let mut snapshot = snapshot(140, 60, 1.0);
        let run = ahem_run(
            &mut snapshot,
            stroke.map(|paint_first| moli_layout::PaintTextStroke::css(8.0, RED, paint_first)),
            0.0,
        );
        snapshot.push_fragment(PaintFragment::TextShadow(moli_layout::PaintTextShadow {
            run: run.clone(),
            color: PaintColor::new(0.0, 1.0, 0.0, 1.0),
            offset: moli_layout::PaintPoint::new(80.0, 0.0),
            blur_radius: 0.0,
        }));
        snapshot.push_fragment(PaintFragment::GlyphRun(run));
        let image = raster_snapshot(&snapshot).expect("shadowed glyph should rasterize");
        assert_eq!(pixel(&image, 115, 30), [0, 255, 0, 255]);
        assert_eq!(pixel(&image, 98, 30), [255, 255, 255, 255]);
        let shadow_pixels: Vec<_> = (0..60)
            .flat_map(|y| (80..140).map(move |x| (x, y)))
            .map(|(x, y)| pixel(&image, x, y))
            .collect();
        if let Some(reference) = &reference {
            assert_eq!(
                &shadow_pixels, reference,
                "shadow must match unstroked text, stroke_first={stroke:?}"
            );
        } else {
            reference = Some(shadow_pixels);
        }
    }
}

#[cfg(feature = "molio")]
#[test]
fn raster_damage_repaints_changed_image_rows_with_exact_pixels() {
    use moli_layout::{PaintTileAxis, PaintTileGrid, PaintTileSource, PaintTiles};

    let mut first = snapshot(96, 120, 1.25);
    first.surface.device_scale = 2.0;
    first.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(0.0, 0.0, 96.0, 120.0),
        PaintColor::new(0.1, 0.3, 0.5, 1.0),
    ));
    let image = first.add_image(Arc::new(
        moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 170]).unwrap(),
    ));
    first.push_fragment(PaintFragment::Image(PaintImage {
        image,
        destination: PaintRect::new(3.0, 30.5, 80.0, 30.0),
        sampling: PaintImageSampling::Linear,
        transform: PaintTransform2D::IDENTITY,
    }));
    first.push_fragment(PaintFragment::Tiles(Box::new(PaintTiles {
        source: PaintTileSource::Image(image, PaintImageSampling::Linear),
        source_rect: PaintRect::new(0.0, 0.0, 1.0, 1.0),
        grid: PaintTileGrid {
            x: PaintTileAxis::new(5.25, 18.5, 25.0, 3),
            y: PaintTileAxis::new(81.5, 6.9375, 0.0, 1),
            coverage: PaintRect::new(0.0, 81.0, 96.0, 10.0),
            snap_tiles: true,
        },
        transform: PaintTransform2D::IDENTITY,
    })));
    first.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(7.0, 45.0, 6.5, 40.0),
        PaintColor::new(1.0, 1.0, 0.0, 0.3),
    ));
    let mut second = first.clone();
    second.images[image.index()] =
        Arc::new(moli_image::RgbaImage::try_new(1, 1, vec![0, 255, 0, 180]).unwrap()).into();
    let layout = raster_buffer_layout(96.0, 120.0, 2.0).unwrap();
    let mut different_dpr = first.clone();
    different_dpr.viewport.device_pixel_ratio = 2.0;
    assert_eq!(
        raster_damage_rows(&first, &different_dpr, layout),
        0..layout.height
    );
    let rows = raster_damage_rows(&first, &second, layout);
    assert_eq!(rows, 58..180);
    let mut actual = vec![0; layout.byte_len];
    raster_snapshot_into(&first, &mut actual, RasterPixelFormat::Bgra8).unwrap();
    let mut expected = vec![0; layout.byte_len];
    raster_snapshot_into(&second, &mut expected, RasterPixelFormat::Bgra8).unwrap();
    assert!(
        actual != expected,
        "the replacement image must change pixels"
    );
    raster_snapshot_rows_into(&second, &mut actual, RasterPixelFormat::Bgra8, rows).unwrap();
    let first_difference = actual
        .as_chunks::<4>()
        .0
        .iter()
        .zip(expected.as_chunks::<4>().0)
        .position(|(actual, expected)| actual != expected);
    assert_eq!(first_difference, None, "first mismatched BGRA pixel");
}

#[test]
fn raster_demand_tracks_device_scale_clips_and_filter_halos() {
    use moli_layout::{
        ImageUnavailable, PaintImageResource, PaintImageSource, PaintTileAxis, PaintTileGrid,
        PaintTileSource, PaintTiles,
    };

    #[derive(Debug)]
    struct Requests(std::sync::mpsc::Sender<f64>);
    impl PaintImageSource for Requests {
        fn dimensions(&self) -> (u32, u32) {
            (64, 64)
        }
        fn pixels_at_scale(
            &self,
            scale: f64,
        ) -> Result<Option<moli_image::PixelLease>, ImageUnavailable> {
            self.0.send(scale).unwrap();
            let edge = (64. * scale).ceil() as u32;
            Ok(Some(Arc::new(
                moli_image::RgbaImage::try_new(
                    edge,
                    edge,
                    [80, 70, 60, 255].repeat((edge * edge) as usize),
                )
                .unwrap(),
            )))
        }
    }

    let mut frame = snapshot(32, 32, 2.);
    let (sender, requests) = std::sync::mpsc::channel();
    let image = frame.add_image(PaintImageResource::Source(Arc::new(Requests(sender))));
    let draw = |x, sampling| {
        PaintFragment::Image(PaintImage {
            image,
            sampling,
            destination: PaintRect::new(x, 0., 16., 16.),
            transform: PaintTransform2D::IDENTITY,
        })
    };
    let linear = PaintImageSampling::Linear;
    frame.push_fragment(PaintFragment::push_clip(PaintRect::new(0., 0., 1., 1.)));
    frame.push_fragment(draw(4., linear)); // entirely clipped out
    // Reordering a clip around a blending group must preserve pixel demand.
    frame.push_fragment(PaintFragment::PushLayer {
        opacity: 1.,
        blend_mode: PaintBlendMode::PlusLighter,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(PaintRect::new(0., 0., 64., 64.)),
        filters: Box::default(),
        transform: PaintTransform2D::IDENTITY,
    });
    frame.push_fragment(draw(8., linear));
    frame.push_fragment(PaintFragment::PopLayer);
    frame.push_fragment(draw(0., linear)); // visible sliver still needs 32x32
    frame.push_fragment(PaintFragment::PopLayer);
    frame.push_fragment(draw(0., PaintImageSampling::Nearest));
    frame.push_fragment(PaintFragment::PushLayer {
        opacity: 1.,
        blend_mode: PaintBlendMode::Normal,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(PaintRect::new(0., 0., 64., 64.)),
        filters: Box::new([PaintFilter::Blur(3.)]),
        transform: PaintTransform2D::IDENTITY,
    });
    frame.push_fragment(draw(33., linear)); // outside output, inside blur input
    frame.push_fragment(PaintFragment::PopLayer);

    let axis = PaintTileAxis::new(0., 8., 8., 4);
    for extent in [64., 16.] {
        frame.push_fragment(PaintFragment::Tiles(Box::new(PaintTiles {
            source: PaintTileSource::Image(image, linear),
            source_rect: PaintRect::new(0., 0., extent, extent),
            grid: PaintTileGrid {
                x: axis,
                y: axis,
                coverage: PaintRect::new(0., 0., 32., 32.),
                snap_tiles: false,
            },
            transform: PaintTransform2D::IDENTITY,
        })));
    }
    let paint = raster_snapshot(&frame).unwrap();
    assert_eq!(
        requests.try_iter().collect::<Vec<_>>(),
        [0.5, 1., 0.5, 0.25, 1.]
    );
    assert!(
        paint
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px == [80, 70, 60, 255])
    );
}

#[test]
fn unavailable_input_is_never_retried_as_pixel_pressure() {
    use moli_layout::{ImageUnavailable, PaintImageResource, PaintImageSource};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct Missing(AtomicUsize);
    impl PaintImageSource for Missing {
        fn dimensions(&self) -> (u32, u32) {
            (16, 32)
        }
        fn pixels_at_scale(
            &self,
            _: f64,
        ) -> Result<Option<moli_image::PixelLease>, ImageUnavailable> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(ImageUnavailable::Input)
        }
    }

    let mut frame = snapshot(16, 32, 1.);
    let missing = Arc::new(Missing::default());
    let image = frame.add_image(PaintImageResource::Source(missing.clone()));
    frame.push_fragment(PaintFragment::Image(PaintImage {
        image,
        sampling: PaintImageSampling::Linear,
        destination: PaintRect::new(0., 0., 16., 32.),
        transform: PaintTransform2D::IDENTITY,
    }));
    assert!(matches!(
        raster_snapshot(&frame),
        Err(PaintError::ImageUnavailable)
    ));
    assert_eq!(missing.0.load(Ordering::SeqCst), 1);
}

#[test]
fn pixel_pressure_reuses_a_fitting_step_for_the_remaining_rows() {
    use moli_layout::{ImageUnavailable, PaintImageResource, PaintImageSource};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct Windows(AtomicUsize);
    impl PaintImageSource for Windows {
        fn dimensions(&self) -> (u32, u32) {
            (16, 64)
        }
        fn pixels_for_region(
            &self,
            region: moli_image::RasterRegion,
        ) -> Result<Option<moli_image::PixelLease>, ImageUnavailable> {
            // One 4-row tile and its sampling fringe fit at a time.
            if region.height <= 6 {
                return Ok(None);
            }
            self.pixels()
        }
        fn pixels_at_scale(
            &self,
            _: f64,
        ) -> Result<Option<moli_image::PixelLease>, ImageUnavailable> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(ImageUnavailable::PixelBudget)
        }
    }

    let mut frame = snapshot(16, 64, 1.);
    frame.viewport = PaintViewport::new(16, 8, 1.);
    let windows = Arc::new(Windows::default());
    // Two images and a small viewport must not pre-split the capture.
    for _ in 0..2 {
        let image = frame.add_image(PaintImageResource::Source(windows.clone()));
        frame.push_fragment(PaintFragment::Image(PaintImage {
            image,
            sampling: PaintImageSampling::Linear,
            destination: PaintRect::new(0., 0., 16., 64.),
            transform: PaintTransform2D::IDENTITY,
        }));
    }
    let output = raster_snapshot(&frame).unwrap();
    assert!(output.rgba.iter().all(|&value| value == 255));
    // Full height, then 32, 16 and 8 rows. All subsequent tiles fit.
    assert_eq!(windows.0.load(Ordering::SeqCst), 4);
}

#[test]
fn chained_shadows_can_move_offscreen_source_into_the_output_clip() {
    let mut scene = snapshot(16, 16, 1.0);
    let shadow = |color| PaintFilter::DropShadow {
        offset: PaintPoint::new(0., -24.),
        blur_radius: 0.,
        color,
    };
    scene.fragments = vec![
        PaintFragment::PushLayer {
            blend_mode: PaintBlendMode::Normal,
            composite: PaintCompositeMode::SrcOver,
            opacity: 1.0,
            transform: PaintTransform2D::IDENTITY,
            clip: PaintShape::Rect(PaintRect::new(0., 0., 16., 16.)),
            filters: Box::new([
                shadow(PaintColor::BLACK),
                shadow(PaintColor::new(1., 0., 1., 1.)),
            ]),
        },
        PaintFragment::Fill {
            shape: PaintShape::Rect(PaintRect::new(4., 52., 8., 8.)),
            brush: PaintBrush::Solid(PaintColor::BLACK),
            fill_rule: moli_layout::PaintFillRule::NonZero,
            transform: PaintTransform2D::IDENTITY,
        },
        PaintFragment::PopLayer,
    ];
    let image = raster_snapshot(&scene).unwrap();
    let offset = (8 * 16 + 8) * 4;
    assert_eq!(image.rgba[offset..offset + 4], [255, 0, 255, 255]);
}

#[test]
fn opaque_neutral_layer_isolates_blending_and_destination_masks() {
    let area = PaintShape::Rect(PaintRect::new(0.0, 0.0, 16.0, 8.0));
    let layer = |blend_mode, composite| PaintFragment::PushLayer {
        blend_mode,
        composite,
        opacity: 1.0,
        transform: PaintTransform2D::IDENTITY,
        clip: area.clone(),
        filters: Box::default(),
    };
    let fill = |width, color| PaintFragment::Fill {
        shape: PaintShape::Rect(PaintRect::new(0.0, 0.0, width, 8.0)),
        brush: PaintBrush::Solid(color),
        fill_rule: moli_layout::PaintFillRule::NonZero,
        transform: PaintTransform2D::IDENTITY,
    };
    let mut scene = snapshot(16, 8, 1.0);
    scene.fragments = vec![
        fill(16.0, PaintColor::new(1.0, 0.0, 0.0, 1.0)),
        layer(PaintBlendMode::Normal, PaintCompositeMode::SrcOver),
        layer(PaintBlendMode::PlusLighter, PaintCompositeMode::SrcOver),
        fill(16.0, PaintColor::new(0.0, 1.0, 0.0, 1.0)),
        PaintFragment::PopLayer,
        layer(PaintBlendMode::Normal, PaintCompositeMode::DestIn),
        fill(8.0, PaintColor::BLACK),
        PaintFragment::PopLayer,
        PaintFragment::PopLayer,
    ];
    let image = raster_snapshot(&scene).unwrap();
    assert_eq!(image.rgba[0..4], [0, 255, 0, 255]);
    assert_eq!(image.rgba[48..52], [255, 0, 0, 255]);
}

#[test]
fn clipping_preserves_the_parent_backdrop_and_still_clips_later_siblings() {
    let area = |x, w| PaintShape::Rect(PaintRect::new(x, 0.0, w, 8.0));
    let clip = |x, w| PaintFragment::PushClip {
        shape: area(x, w),
        transform: PaintTransform2D::IDENTITY,
    };
    let fill = |x, color| PaintFragment::Fill {
        shape: area(x, 24.0 - x),
        brush: PaintBrush::Solid(color),
        fill_rule: moli_layout::PaintFillRule::NonZero,
        transform: PaintTransform2D::IDENTITY,
    };
    let mut scene = snapshot(24, 8, 1.0);
    scene.fragments = vec![
        fill(0.0, PaintColor::new(1.0, 0.0, 0.0, 1.0)),
        clip(4.0, 20.0),
        clip(0.0, 16.0),
        PaintFragment::PushLayer {
            blend_mode: PaintBlendMode::PlusLighter,
            composite: PaintCompositeMode::SrcOver,
            opacity: 1.0,
            transform: PaintTransform2D::IDENTITY,
            clip: area(0.0, 24.0),
            filters: Box::default(),
        },
        fill(0.0, PaintColor::new(0.0, 1.0, 0.0, 1.0)),
        PaintFragment::PopLayer,
        fill(12.0, PaintColor::BLACK),
        PaintFragment::PopLayer,
        PaintFragment::PopLayer,
    ];
    for left in [4.0, 4.5] {
        scene.fragments[1] = clip(left, 24.0 - left);
        for fills in [1, 2] {
            if fills == 2 {
                scene.fragments.insert(4, scene.fragments[4].clone());
            }
            let image = raster_snapshot(&scene).unwrap();
            let pixel = |x: usize| &image.rgba[x * 4..x * 4 + 4];
            assert_eq!(pixel(2), [255, 0, 0, 255]);
            assert_eq!(pixel(4), [255, if left == 4.5 { 128 } else { 255 }, 0, 255]);
            assert_eq!(pixel(8), [255, 255, 0, 255]);
            assert_eq!(pixel(14), [0, 0, 0, 255]);
            assert_eq!(pixel(20), [255, 0, 0, 255]);
            if fills == 2 {
                scene.fragments.remove(4);
            }
        }
    }
}

#[test]
fn native_color_filters_match_the_straight_rgba_reference() {
    for filter in [
        PaintFilter::Brightness(1.4),
        PaintFilter::Contrast(0.7),
        PaintFilter::Invert(0.8),
        PaintFilter::Sepia(0.85),
        PaintFilter::Saturate(1.3),
        PaintFilter::HueRotate(0.9),
        PaintFilter::Grayscale(0.4),
        PaintFilter::Opacity(0.4),
    ] {
        assert!(
            crate::scene::backend_filter(
                std::slice::from_ref(&filter),
                peniko::kurbo::Rect::new(0., 0., 16., 16.)
            )
            .is_some()
        );
        for canvas in [
            PaintColor::WHITE,
            PaintColor::BLACK,
            PaintColor::TRANSPARENT,
        ] {
            for scale in [1.0, 1.5, 2.0] {
                let mut frame = snapshot(11, 6, scale);
                frame.canvas_color = canvas;
                frame.push_fragment(PaintFragment::PushLayer {
                    opacity: 1.0,
                    blend_mode: PaintBlendMode::Normal,
                    composite: PaintCompositeMode::SrcOver,
                    clip: PaintShape::Rect(PaintRect::new(-1.0, 0.0, 11.5, 5.5)),
                    transform: PaintTransform2D::IDENTITY,
                    filters: Box::new([filter.clone()]),
                });
                for (i, alpha) in [0., 1. / 255., 0.5, 1.].into_iter().enumerate() {
                    frame.push_fragment(PaintFragment::solid_rect(
                        PaintRect::new(i as f32 * 3. - 1., 0., 3., 6.),
                        PaintColor::new(0.27, 0.65, 0.83, alpha),
                    ));
                }
                frame.push_fragment(PaintFragment::PopLayer);
                let actual = raster_snapshot(&frame).unwrap();
                crate::scene::FORCE_SOFTWARE.set(true);
                let reference = raster_snapshot(&frame);
                crate::scene::FORCE_SOFTWARE.set(false);
                let reference = reference.unwrap();
                if let Some(i) = actual
                    .rgba
                    .iter()
                    .zip(&reference.rgba)
                    .position(|(a, b)| a != b)
                {
                    panic!(
                        "{filter:?} at {scale}x over {canvas:?}, byte {i}: native {} reference {}",
                        actual.rgba[i], reference.rgba[i]
                    );
                }
            }
        }
    }
}

#[test]
fn backdrop_budget_counts_sibling_surfaces_and_checks_the_read_boundary() {
    let mut scene = snapshot(1024, 1024, 1.);
    let mut read = PaintFragment::Backdrop {
        filters: Box::new([PaintFilter::Invert(1.)]),
        clip: PaintShape::Rect(PaintRect::new(0., 0., 1024., 1024.)),
        transform: PaintTransform2D::IDENTITY,
        ancestor_layers: 1,
    };
    scene.push_fragment(read.clone());
    assert!(matches!(
        raster_snapshot(&scene),
        Err(PaintError::LayerStackUnderflow { .. })
    ));
    if let PaintFragment::Backdrop {
        ancestor_layers, ..
    } = &mut read
    {
        *ancestor_layers = 0;
    }
    scene.fragments = vec![read; 65];
    assert!(matches!(
        raster_snapshot(&scene),
        Err(PaintError::TransientRasterBudgetExceeded { .. })
    ));
}

#[cfg(feature = "molio")]
#[test]
fn replacing_a_backdrop_input_repaints_the_filtered_bgra_viewport() {
    let mut first = snapshot(50, 60, 1.);
    let image = first.add_image(Arc::new(
        moli_image::RgbaImage::try_new(1, 1, vec![255, 0, 0, 255]).unwrap(),
    ));
    first.push_fragment(PaintFragment::Image(PaintImage {
        image,
        destination: PaintRect::new(0., 12., 50., 20.),
        sampling: PaintImageSampling::Linear,
        transform: PaintTransform2D::IDENTITY,
    }));
    first.push_fragment(PaintFragment::Backdrop {
        filters: Box::new([PaintFilter::Blur(3.), PaintFilter::Invert(1.)]),
        clip: PaintShape::Rect(PaintRect::new(0., 2., 50., 49.)),
        transform: PaintTransform2D::IDENTITY,
        ancestor_layers: 0,
    });
    let mut second = first.clone();
    second.images[image.index()] =
        Arc::new(moli_image::RgbaImage::try_new(1, 1, vec![0, 255, 0, 255]).unwrap()).into();
    let layout = raster_buffer_layout(50., 60., 1.).unwrap();
    let rows = raster_damage_rows(&first, &second, layout);
    assert_eq!(rows, 0..layout.height);
    let mut actual = vec![0; layout.byte_len];
    let mut expected = actual.clone();
    let format = RasterPixelFormat::Bgra8;
    let mut cache = RasterCache::default();
    cache
        .raster_rows_into(&first, &mut actual, format, 0..layout.height)
        .unwrap();
    raster_snapshot_into(&second, &mut expected, format).unwrap();
    let at = (10 * 50 + 25) * 4;
    assert_ne!(&actual[at..at + 4], &expected[at..at + 4]);
    cache
        .raster_rows_into(&second, &mut actual, format, rows)
        .unwrap();
    assert_eq!(actual, expected);
}

#[cfg(feature = "molio")]
#[test]
fn viewport_renderer_reuses_only_preparation_state_across_full_paints() {
    let mut cache = RasterCache::default();
    let mut text = snapshot(80, 60, 2.0);
    let run = ahem_run(&mut text, None, 0.0);
    text.push_fragment(PaintFragment::TextShadow(moli_layout::PaintTextShadow {
        run: run.clone(),
        color: RED,
        offset: PaintPoint::new(4.0, 2.0),
        blur_radius: 8.0,
    }));
    text.push_fragment(PaintFragment::GlyphRun(run));
    let mut clear = snapshot(80, 60, 2.0);
    clear.canvas_color = PaintColor::TRANSPARENT;
    let resized = snapshot(60, 80, 2.0);
    let mut pixels = vec![0; 160 * 120 * 4];
    let mut previous = None;
    for scene in [&text, &clear, &text, &resized, &text] {
        let expected = raster_snapshot(scene).unwrap();
        let layout = cache
            .raster_rows_into(
                scene,
                &mut pixels,
                RasterPixelFormat::Rgba8,
                0..expected.height,
            )
            .unwrap();
        assert!(pixels == expected.rgba);
        let viewport = cache.viewport.as_ref().unwrap();
        assert_eq!(viewport.layout, layout);
        let backend = std::ptr::from_ref(viewport.backend.as_ref());
        if let Some((last_layout, last_backend)) = previous
            && last_layout == layout
        {
            assert_eq!(last_backend, backend);
        }
        previous = Some((layout, backend));
    }
}

#[cfg(feature = "molio")]
#[test]
fn viewport_renderer_shares_preparation_between_full_and_sparse_repaints() {
    let mut cache = RasterCache::default();
    let frame = blurred_letters(84, 60, 1.25);
    let expected = raster_snapshot(&frame).unwrap();
    let mut pixels = vec![0; expected.rgba.len()];
    let format = RasterPixelFormat::Rgba8;
    let layout = cache
        .raster_rows_into(&frame, &mut pixels, format, 0..expected.height)
        .unwrap();
    let backend = std::ptr::from_ref(cache.viewport.as_ref().unwrap().backend.as_ref());
    for runs in [
        vec![0..8, 32..60],
        std::iter::once(0..expected.height).collect(),
    ] {
        for rows in &runs {
            pixels[layout.byte_range(rows)].fill(0x55);
        }
        ViewportPlan::from_rows(&frame, runs)
            .unwrap()
            .render_into(&mut cache, &mut pixels, format, None, std::iter::empty())
            .unwrap();
        assert!(pixels == expected.rgba);
        assert_eq!(
            std::ptr::from_ref(cache.viewport.as_ref().unwrap().backend.as_ref()),
            backend
        );
    }
}

#[cfg(feature = "molio")]
#[test]
fn viewport_renderer_releases_converted_canvas_sources_after_each_frame() {
    let mut cache = RasterCache::default();
    let mut pixels = [0; 4 * 4 * 4];
    for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
        let source = Arc::new(moli_image::RgbaImage::try_new(4, 4, color.repeat(16)).unwrap());
        let mut frame = snapshot(4, 4, 1.0);
        let image = frame.add_image(source.clone());
        frame.push_fragment(PaintFragment::Image(PaintImage {
            image,
            destination: PaintRect::new(0., 0., 4., 4.),
            sampling: PaintImageSampling::Nearest,
            transform: PaintTransform2D::IDENTITY,
        }));
        cache
            .raster_rows_into(&frame, &mut pixels, RasterPixelFormat::Rgba8, 0..4)
            .unwrap();
        assert_eq!(pixels.as_slice(), source.rgba);
        drop(frame);
        assert_eq!(Arc::strong_count(&source), 1);
        assert_eq!(Arc::weak_count(&source), 0);
    }
}

#[cfg(feature = "molio")]
#[test]
fn viewport_renderer_discards_failed_recordings() {
    let mut cache = RasterCache::default();
    let mut scene = snapshot(80, 60, 1.0);
    let mut pixels = vec![0; 80 * 60 * 4];
    let format = RasterPixelFormat::Rgba8;
    let layout = cache
        .raster_rows_into(&scene, &mut pixels, format, 0..60)
        .unwrap();
    assert!(cache.viewport.is_some());
    scene.push_fragment(backdrop(
        PaintRect::new(0., 0., 80., 60.),
        vec![PaintFilter::Blur(2.)],
    ));
    let mut resources = cache.resources(layout.byte_len);
    resources.remaining_bytes = 0;
    let result = render_runs(
        &scene,
        layout,
        1,
        &mut pixels,
        std::slice::from_ref(&(0..layout.height)),
        Some(format),
        &mut resources,
    );
    assert!(matches!(
        result,
        Err(PaintError::TransientRasterBudgetExceeded { .. })
    ));
    assert!(cache.viewport.is_none());
    cache
        .raster_rows_into(&scene, &mut pixels, format, 0..60)
        .unwrap();
    assert!(pixels == raster_snapshot(&scene).unwrap().rgba);
}

#[cfg(feature = "molio")]
fn blurred_letters(width: u32, height: u32, dpr: f32) -> PaintSnapshot {
    let mut frame = snapshot(width, height, dpr);
    let mut run = ahem_run(&mut frame, None, 0.);
    run.transform = PaintTransform2D::translation(-1.25, 2.5);
    let shadow = moli_layout::PaintTextShadow {
        run,
        color: PaintColor::new(0.33, 0.72, 0.85, 0.74),
        offset: PaintPoint::new(3.75, -1.125),
        blur_radius: 8.,
    };
    frame.push_fragment(PaintFragment::TextShadow(shadow));
    frame
}

#[cfg(feature = "molio")]
fn assert_viewport_shadow_matches(cache: &mut RasterCache, frame: &PaintSnapshot) {
    let expected = raster_snapshot(frame).unwrap();
    let mut pixels = vec![73; expected.rgba.len()];
    cache
        .raster_rows_into(
            frame,
            &mut pixels,
            RasterPixelFormat::Rgba8,
            0..expected.height,
        )
        .unwrap();
    if let Some(index) = pixels.iter().zip(&expected.rgba).position(|(a, b)| a != b) {
        panic!(
            "{}x{} shadow mismatch at ({}, {}), channel {}: {} vs {}",
            expected.width,
            expected.height,
            index / 4 % expected.width as usize,
            index / 4 / expected.width as usize,
            index % 4,
            pixels[index],
            expected.rgba[index]
        );
    }
}

#[cfg(feature = "molio")]
#[test]
fn coalesced_device_rows_keep_full_viewport_caches() {
    let mut cache = RasterCache::default();
    let frame = blurred_letters(84, 60, 1.25);
    let expected = raster_snapshot(&frame).unwrap();
    let mut pixels = vec![0; expected.rgba.len()];
    let mut previous = None;
    for _ in 0..5 {
        // Tile alignment joins both runs and covers the last partial tile.
        let plan = ViewportPlan::from_rows(&frame, vec![0..31, 32..expected.height]).unwrap();
        let (rendered, _) = plan
            .render_into(
                &mut cache,
                &mut pixels,
                RasterPixelFormat::Rgba8,
                None,
                std::iter::empty(),
            )
            .unwrap();
        assert_eq!(rendered, plan.layout().height);
        assert!(pixels == expected.rgba);
        let backend = std::ptr::from_ref(cache.viewport.as_ref().unwrap().backend.as_ref());
        if let Some(last) = previous.replace(backend) {
            assert_eq!(last, backend);
        }
    }
    assert!(cache.text_shadows.used_bitmap());
}

#[cfg(feature = "molio")]
#[test]
fn repeated_text_shadows_preserve_alpha_clipping_and_device_phase() {
    for scale in [1., 1.25, 2.] {
        let mut frame = blurred_letters(84, 60, scale);
        let mut cache = RasterCache::default();
        for i in 0..5 {
            frame.canvas_color = if i % 2 == 0 {
                PaintColor::TRANSPARENT
            } else {
                PaintColor::new(0.11, 0.18, 0.38, 0.94)
            };
            assert_viewport_shadow_matches(&mut cache, &frame);
        }
        assert!(cache.text_shadows.used_bitmap());
        // Change only the parent clip and opacity on an already warm entry.
        frame.fragments.insert(
            0,
            PaintFragment::push_clip(PaintRect::new(25.125, 4.5, 21.75, 37.)),
        );
        frame.push_fragment(PaintFragment::PopLayer);
        assert_viewport_shadow_matches(&mut cache, &frame);
        frame
            .fragments
            .insert(0, effect_layer(0.63, PaintBlendMode::Normal));
        frame.push_fragment(PaintFragment::PopLayer);
        assert_viewport_shadow_matches(&mut cache, &frame);
        assert!(cache.text_shadows.used_bitmap());

        let PaintFragment::PushLayer { filters, .. } = &mut frame.fragments[0] else {
            unreachable!()
        };
        *filters = Box::new([PaintFilter::Blur(1.5)]);
        assert_viewport_shadow_matches(&mut cache, &frame);
    }
}

#[cfg(feature = "molio")]
#[test]
fn repeated_text_shadows_track_glyphs_font_and_viewport_size() {
    let mut cache = RasterCache::default();
    let mut frame = blurred_letters(84, 60, 1.);
    for _ in 0..5 {
        assert_viewport_shadow_matches(&mut cache, &frame);
    }
    assert!(cache.text_shadows.used_bitmap());
    // Keep the same snapshot-local font index but swap the backing font.
    let bytes = include_bytes!("../../tests/fixtures/moli-text-stroke.ttf");
    frame.fonts[0].font = peniko::FontData::new(Blob::from(bytes.to_vec()), 0);
    for _ in 0..5 {
        assert_viewport_shadow_matches(&mut cache, &frame);
    }
    assert!(cache.text_shadows.used_bitmap());
    for i in 0..6 {
        let PaintFragment::TextShadow(s) = &mut frame.fragments[0] else {
            unreachable!()
        };
        s.offset.x += 0.75;
        s.color = if i % 2 == 0 { RED } else { PaintColor::BLACK };
        s.blur_radius += 1.;
        s.run.glyphs[0].x -= 3.;
        assert_viewport_shadow_matches(&mut cache, &frame);
    }
    assert!(!cache.text_shadows.used_bitmap());
    for _ in 0..5 {
        assert_viewport_shadow_matches(&mut cache, &frame);
    }
    assert!(cache.text_shadows.used_bitmap());
    frame.viewport = PaintViewport::new(60, 84, 1.);
    frame.surface = PaintCaptureSurface::for_viewport(frame.viewport);
    assert_viewport_shadow_matches(&mut cache, &frame);
    assert!(!cache.text_shadows.used_bitmap());
}

#[cfg(feature = "molio")]
#[test]
fn repeated_text_shadows_never_hold_paragraph_strings_or_promote_within_a_frame() {
    let mut cache = RasterCache::default();
    let mut frame = blurred_letters(84, 60, 1.);
    let text: Arc<str> = Arc::from("test");
    let PaintFragment::TextShadow(s) = &mut frame.fragments[0] else {
        unreachable!()
    };
    s.run.text = Some(moli_layout::PaintTextSemantics {
        text: text.clone(),
        clusters: std::iter::once(0..4).collect(),
    });
    s.run.stroke = Some(moli_layout::PaintTextStroke::css(2., RED, false));
    frame.fragments.resize(6, frame.fragments[0].clone());
    assert_viewport_shadow_matches(&mut cache, &frame);
    assert!(!cache.text_shadows.used_bitmap());
    for _ in 0..5 {
        assert_viewport_shadow_matches(&mut cache, &frame);
    }
    assert!(cache.text_shadows.used_bitmap());
    // Removing both kinds of metadata must reuse the same warmed bitmap.
    frame.fragments.truncate(1);
    let PaintFragment::TextShadow(s) = &mut frame.fragments[0] else {
        unreachable!()
    };
    s.run.text = None;
    s.run.stroke = None;
    assert_eq!(Arc::strong_count(&text), 1);
    assert_viewport_shadow_matches(&mut cache, &frame);
    assert!(cache.text_shadows.used_bitmap());
}

#[cfg(feature = "molio")]
#[test]
fn repeated_text_shadows_keep_a_bounded_cache_and_skip_transient_paints() {
    let mut cache = RasterCache::default();
    let mut frame = blurred_letters(100, 70, 1.);
    let mut other = frame.fragments[0].clone();
    let PaintFragment::TextShadow(shadow) = &mut other else {
        unreachable!()
    };
    shadow.offset.x += 18.;
    frame.push_fragment(other);
    for expected in [0, 0, 0, 1, 2] {
        assert_viewport_shadow_matches(&mut cache, &frame);
        assert_eq!(cache.text_shadows.bitmap_count(), expected);
    }
    let mut cropped = frame.clone();
    cropped.surface.css_width = 80.;
    for _ in 0..5 {
        assert_viewport_shadow_matches(&mut cache, &cropped);
    }
    assert_eq!(cache.text_shadows.bitmap_count(), 0);

    // Even identical glyphs are transient when only a damage band is painted.
    let mut pixels = raster_snapshot(&frame).unwrap().rgba;
    for _ in 0..5 {
        cache
            .raster_rows_into(&frame, &mut pixels, RasterPixelFormat::Rgba8, 4..28)
            .unwrap();
    }
    assert_eq!(cache.text_shadows.bitmap_count(), 0);
    assert!(pixels == raster_snapshot(&frame).unwrap().rgba);
}

fn backdrop(rect: PaintRect, filters: Vec<PaintFilter>) -> PaintFragment {
    PaintFragment::Backdrop {
        clip: PaintShape::Rect(rect),
        transform: PaintTransform2D::IDENTITY,
        filters: filters.into_boxed_slice(),
        ancestor_layers: 0,
    }
}

fn effect_layer(opacity: f32, blend_mode: PaintBlendMode) -> PaintFragment {
    PaintFragment::PushLayer {
        opacity,
        blend_mode,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(PaintRect::new(0.0, 0.0, 40.0, 40.0)),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::default(),
    }
}

fn assert_near(actual: [u8; 4], expected: [u8; 4], tolerance: u8) {
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, e)| a.abs_diff(e) <= tolerance),
        "expected {expected:?} +/- {tolerance}, got {actual:?}"
    );
}

#[test]
fn backdrop_inside_ancestor_opacity_applies_the_opacity_once() {
    // The ancestor supplies opaque blue. Only the group composite applies opacity.
    let rect = PaintRect::new(0.0, 0.0, 40.0, 40.0);
    let mut snapshot = snapshot(40, 40, 1.0);
    snapshot.push_fragment(effect_layer(0.5, PaintBlendMode::Normal));
    snapshot.push_fragment(PaintFragment::solid_rect(
        rect,
        PaintColor::new(0.0, 0.0, 1.0, 1.0),
    ));
    snapshot.push_fragment(backdrop(rect, vec![PaintFilter::Brightness(1.0)]));
    snapshot.push_fragment(PaintFragment::PopLayer);

    let image = raster_snapshot(&snapshot).expect("backdrop should rasterize");
    assert_near(pixel(&image, 20, 20), [128, 128, 255, 255], 2);
}

#[test]
fn backdrop_inside_ancestor_blend_applies_the_blend_once() {
    let rect = PaintRect::new(0.0, 0.0, 40.0, 40.0);
    let grey = PaintColor::new(128.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0, 1.0);
    let mut snapshot = snapshot(40, 40, 1.0);
    snapshot.push_fragment(PaintFragment::solid_rect(rect, grey));
    snapshot.push_fragment(effect_layer(1.0, PaintBlendMode::Multiply));
    snapshot.push_fragment(PaintFragment::solid_rect(rect, grey));
    snapshot.push_fragment(backdrop(rect, vec![PaintFilter::Brightness(1.0)]));
    snapshot.push_fragment(PaintFragment::PopLayer);

    let image = raster_snapshot(&snapshot).expect("backdrop should rasterize");
    // grey multiply grey = 64; a second multiply would give 32.
    assert_near(pixel(&image, 20, 20), [64, 64, 64, 255], 2);
}

fn rounded_backdrop(rect: PaintRect, radius: f32, filters: Vec<PaintFilter>) -> PaintFragment {
    PaintFragment::Backdrop {
        clip: PaintShape::RoundedRect {
            rect,
            radii: PaintCornerRadii::all(PaintCornerRadius::new(radius, radius)),
        },
        transform: PaintTransform2D::IDENTITY,
        filters: filters.into_boxed_slice(),
        ancestor_layers: 0,
    }
}

/// White canvas with 2px black stripes at even 2px columns: x % 4 in {0, 1}.
fn striped(width: u32, height: u32) -> PaintSnapshot {
    let mut snapshot = snapshot(width, height, 1.0);
    for x in (0..width).step_by(4) {
        snapshot.push_fragment(PaintFragment::solid_rect(
            PaintRect::new(x as f32, 0.0, 2.0, height as f32),
            PaintColor::BLACK,
        ));
    }
    snapshot
}

fn stripe_value(x: u32) -> [u8; 4] {
    if x % 4 < 2 {
        [0, 0, 0, 255]
    } else {
        [255, 255, 255, 255]
    }
}

#[test]
fn backdrop_blur_stays_inside_the_rounded_border_box_with_mirrored_edges() {
    let mut snapshot = striped(60, 60);
    snapshot.push_fragment(rounded_backdrop(
        PaintRect::new(10.0, 10.0, 40.0, 40.0),
        10.0,
        vec![PaintFilter::Blur(4.0)],
    ));
    let image = raster_snapshot(&snapshot).expect("backdrop blur should rasterize");

    // Inside: stripes average to mid grey.
    for (x, y) in [(29, 30), (30, 30), (31, 30), (32, 30)] {
        assert_near(pixel(&image, x, y), [128, 128, 128, 255], 24);
    }
    // Outside the border box: untouched.
    for (x, y) in [
        (5, 30),
        (6, 30),
        (55, 30),
        (30, 5),
        (31, 55),
        (30, 9),
        (50, 30),
    ] {
        assert_eq!(pixel(&image, x, y), stripe_value(x), "({x}, {y})");
    }
    // Inside the bounding box but outside the 10px corner radius: untouched.
    for (x, y) in [(10, 10), (11, 11), (49, 10), (48, 48), (10, 49)] {
        assert_eq!(pixel(&image, x, y), stripe_value(x), "corner ({x}, {y})");
    }
    // Edge rows/columns sample mirrored backdrop, not transparent black:
    // they stay mid grey over both black and white stripes.
    for (x, y) in [
        (30, 10),
        (31, 10),
        (32, 10),
        (33, 10),
        (10, 30),
        (49, 30),
        (30, 49),
    ] {
        assert_near(pixel(&image, x, y), [128, 128, 128, 255], 40);
    }
}

#[test]
fn backdrop_root_skips_the_elements_own_layers() {
    // Read through the panel's opacity layer, then fade the inverted blue once.
    let rect = PaintRect::new(0.0, 0.0, 40.0, 40.0);
    let mut snapshot = snapshot(40, 40, 1.0);
    snapshot.push_fragment(PaintFragment::solid_rect(
        rect,
        PaintColor::new(0.0, 0.0, 1.0, 1.0),
    ));
    snapshot.push_fragment(effect_layer(0.5, PaintBlendMode::Normal));
    snapshot.push_fragment(PaintFragment::Backdrop {
        clip: PaintShape::Rect(rect),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::new([PaintFilter::Invert(1.0)]),
        ancestor_layers: 1,
    });
    snapshot.push_fragment(PaintFragment::PopLayer);

    let image = raster_snapshot(&snapshot).expect("backdrop should rasterize");
    assert_near(pixel(&image, 20, 20), [128, 128, 128, 255], 2);
}

#[test]
fn backdrop_inside_a_color_filter_layer_reads_only_that_layer() {
    let mut snapshot = snapshot(40, 40, 1.0);
    snapshot.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(0.0, 0.0, 40.0, 40.0),
        PaintColor::new(1.0, 0.0, 0.0, 1.0),
    ));
    snapshot.push_fragment(PaintFragment::PushLayer {
        opacity: 1.0,
        blend_mode: PaintBlendMode::Normal,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(PaintRect::new(0.0, 0.0, 40.0, 40.0)),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::new([PaintFilter::Grayscale(1.0)]),
    });
    snapshot.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(0.0, 0.0, 20.0, 40.0),
        PaintColor::new(0.0, 0.0, 1.0, 1.0),
    ));
    snapshot.push_fragment(backdrop(
        PaintRect::new(0.0, 0.0, 40.0, 40.0),
        vec![PaintFilter::Invert(1.0)],
    ));
    snapshot.push_fragment(PaintFragment::PopLayer);

    let image = raster_snapshot(&snapshot).expect("backdrop should rasterize");
    // The red canvas fill is outside the Backdrop Root and stays visible.
    assert_eq!(pixel(&image, 30, 20), [255, 0, 0, 255]);
    // Blue inverted to yellow, then the root's grayscale applies once.
    let [r, g, b, a] = pixel(&image, 10, 20);
    assert!(
        r == g && g == b && r > 200 && a == 255,
        "{:?}",
        [r, g, b, a]
    );
}

#[test]
fn non_finite_backdrop_blur_is_ignored() {
    for radius in [f32::NAN, f32::INFINITY, -4.0] {
        let mut snapshot = striped(20, 20);
        snapshot.push_fragment(backdrop(
            PaintRect::new(0.0, 0.0, 20.0, 20.0),
            vec![PaintFilter::Blur(radius)],
        ));
        let image = raster_snapshot(&snapshot).expect("invalid blur should rasterize");
        for x in 0..20 {
            assert_eq!(pixel(&image, x, 10), stripe_value(x), "radius {radius}");
        }
    }
}

#[test]
fn backdrop_blur_reaches_the_chromium_limit_in_device_pixels() {
    for (width, dpr, limit) in [(2048, 1.0, 532.0), (1024, 2.0, 266.0)] {
        let render = |radius| {
            let mut scene = snapshot(width, 32, dpr);
            scene.push_fragment(PaintFragment::solid_rect(
                PaintRect::new(0.0, 0.0, width as f32 * 0.5, 32.0),
                PaintColor::BLACK,
            ));
            scene.push_fragment(backdrop(
                PaintRect::new(0.0, 0.0, width as f32, 32.0),
                vec![PaintFilter::Blur(radius)],
            ));
            raster_snapshot(&scene).unwrap()
        };
        let at_limit = render(limit);
        assert!(render(128.).rgba != at_limit.rgba, "early clamp at {dpr}x");
        assert!(
            render(1.0e9).rgba == at_limit.rgba,
            "missing clamp at {dpr}x"
        );
    }
}

#[test]
fn backdrop_shadow_preserves_uniform_alpha_at_panel_edges() {
    let mut scene = snapshot(128, 64, 1.);
    let rect = PaintRect::new(0., 0., 128., 64.);
    scene.push_fragment(PaintFragment::solid_rect(rect, PaintColor::BLACK));
    scene.push_fragment(backdrop(
        rect,
        vec![
            PaintFilter::Opacity(0.5),
            PaintFilter::DropShadow {
                offset: PaintPoint::new(0., 0.),
                blur_radius: 532.,
                color: PaintColor::new(1., 0., 0., 1.),
            },
        ],
    ));
    let image = raster_snapshot(&scene).unwrap();
    // The half-opaque black backdrop covers half of its half-opaque red shadow.
    for (x, y) in [(0, 0), (64, 32), (127, 63)] {
        assert_near(pixel(&image, x, y), [64, 0, 0, 255], 2);
    }
}

#[test]
fn backdrop_blur_and_shadow_respect_their_device_scales() {
    use anyrender::filters::FilterEffect;

    let graph = crate::scene::backdrop_filter(
        &[
            PaintFilter::Blur(256.),
            PaintFilter::DropShadow {
                offset: PaintPoint::new(0., 0.),
                blur_radius: 1e9,
                color: PaintColor::BLACK,
            },
        ],
        0,
        Rect::new(0., 0., 100., 100.),
        Affine::scale_non_uniform(1., 3.),
    )
    .unwrap();
    let FilterEffect::GaussianBlur(blur) = &graph.nodes()[0].effect else {
        unreachable!()
    };
    let FilterEffect::DropShadow(shadow) = &graph.nodes()[1].effect else {
        unreachable!()
    };
    // Only the vertical blur exceeds the limit. The 100px panel is smaller
    // than both radii. Vello uses the mean scale for a single shadow kernel.
    assert_eq!(
        (blur.std_deviation_x, blur.std_deviation_y),
        (256., 532. / 3.)
    );
    assert_eq!(
        (shadow.std_deviation_x, shadow.std_deviation_y),
        (266., 266.)
    );
}

#[test]
fn opaque_sparse_and_mixed_blocks_match_per_pixel_conversion() {
    // Exercise varying RGB channels, transparency on either side of a
    // block boundary, and a final partial block in both channel orders.
    let mut source: Vec<[u8; 4]> = (0..531)
        .map(|i| [i as u8, 47, (i * 29) as u8, 255])
        .collect();
    source[128..255].fill([0; 4]);
    source[255][3] = 0;
    source[256][3] = 64;
    source[512..528].fill([0; 4]);
    source[528][3] = 191;
    for bgra in [true, false] {
        let mut actual = source.clone();
        let mut expected = source.clone();
        if bgra {
            unpremultiply::<true>(actual.as_flattened_mut());
            convert_pixels::<true>(&mut expected);
        } else {
            unpremultiply::<false>(actual.as_flattened_mut());
            convert_pixels::<false>(&mut expected);
        }
        assert_eq!(actual, expected);
    }
}

#[cfg(feature = "molio")]
#[test]
fn disjoint_runs_share_one_recording_and_keep_unaffected_tiles() {
    use moli_layout::{ImageUnavailable, PaintImageResource, PaintImageSource};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct Reads(AtomicUsize);
    impl PaintImageSource for Reads {
        fn dimensions(&self) -> (u32, u32) {
            (1, 1)
        }
        fn pixels_at_scale(
            &self,
            _: f64,
        ) -> Result<Option<moli_image::PixelLease>, ImageUnavailable> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(Some(Arc::new(
                moli_image::RgbaImage::try_new(1, 1, vec![0, 128, 70, 194]).unwrap(),
            )))
        }
    }
    let mut frame = snapshot(24, 43, 1.);
    let reads = Arc::new(Reads::default());
    let image = frame.add_image(PaintImageResource::Source(reads.clone()));
    frame.push_fragment(PaintFragment::Image(PaintImage {
        image,
        destination: PaintRect::new(0., 0., 24., 43.),
        sampling: PaintImageSampling::Linear,
        transform: PaintTransform2D::IDENTITY,
    }));
    frame.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(1.25, 0.25, 18.75, 42.),
        PaintColor::new(0.8, 0.1, 0.25, 0.65),
    ));
    let layout = raster_buffer_layout(24., 43., 1.).unwrap();
    let mut expected = vec![0; layout.byte_len];
    raster_snapshot_into(&frame, &mut expected, RasterPixelFormat::Bgra8).unwrap();
    assert_eq!(reads.0.swap(0, Ordering::Relaxed), 1);
    let mut bytes = vec![89; layout.byte_len];
    let plan =
        ViewportPlan::from_rows(&frame, vec![1..2, 3..5, 10..10, 23..25, 42..90, 99..100]).unwrap();
    let (rendered, _) = plan
        .render_into(
            &mut RasterCache::default(),
            &mut bytes,
            RasterPixelFormat::Bgra8,
            None,
            std::iter::empty(),
        )
        .unwrap();
    assert_eq!(rendered, 8 + 8 + 3);
    assert_eq!(reads.0.load(Ordering::Relaxed), 1);
    let stride = layout.width as usize * 4;
    for row in 0..layout.height as usize {
        let span = row * stride..(row + 1) * stride;
        if matches!(row, 0..8 | 20..28 | 40..43) {
            assert_eq!(bytes[span.clone()], expected[span], "row {row}");
        } else {
            assert!(bytes[span].iter().all(|&b| b == 89), "row {row}");
        }
    }
}

#[cfg(feature = "molio")]
#[test]
fn partial_rows_keep_transformed_shadow_sampling_at_fractional_scale() {
    use moli_layout::{ImageUnavailable, PaintImageResource, PaintImageSource};
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Debug)]
    struct Windows(AtomicUsize);
    impl PaintImageSource for Windows {
        fn dimensions(&self) -> (u32, u32) {
            (100, 4000)
        }
        fn pixels_for_region(
            &self,
            r: moli_image::RasterRegion,
        ) -> Result<Option<moli_image::PixelLease>, ImageUnavailable> {
            if r.height > 85 {
                Err(ImageUnavailable::PixelBudget)
            } else {
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok(None)
            }
        }
        fn pixels_at_scale(
            &self,
            _: f64,
        ) -> Result<Option<moli_image::PixelLease>, ImageUnavailable> {
            Err(ImageUnavailable::PixelBudget)
        }
    }
    #[derive(Debug)]
    struct Missing;
    impl PaintImageSource for Missing {
        fn dimensions(&self) -> (u32, u32) {
            (4, 4)
        }
        fn pixels_at_scale(
            &self,
            _: f64,
        ) -> Result<Option<moli_image::PixelLease>, ImageUnavailable> {
            Ok(None)
        }
    }
    let mut frame = PaintSnapshot::new(PaintViewport::new(90, 600, 1.25), PaintColor::TRANSPARENT);
    frame.push_fragment(PaintFragment::BoxShadow(PaintBoxShadow {
        rect: PaintRect::new(7., -50., 70., 140.),
        radii: PaintCornerRadii::all(PaintCornerRadius::new(10., 10.)),
        color: PaintColor::BLACK,
        offset: PaintPoint::new(-4., 2.),
        blur_radius: 70.,
        spread_radius: 2.,
        inset: false,
        transform: PaintTransform2D::new([1., 0.1, 0.025, 1., 0., 290.]),
    }));
    let id = frame.add_image(PaintImageResource::Source(Arc::new(Missing)));
    frame.push_fragment(PaintFragment::Border {
        fallback_for: Some(id),
        rect: PaintRect::new(4., 10.79, 70., 5.),
        widths: PaintEdgeSizes::new(1., 1., 1., 1.),
        colors: PaintBorderColors::all(PaintColor::BLACK),
        styles: PaintBorderStyles::all(PaintBorderStyle::Solid),
        radii: PaintCornerRadii::default(),
        transform: PaintTransform2D::new([1., 0., 0., 100., 0., -800.]),
    });
    let layout = raster_buffer_layout(90., 600., 1.25).unwrap();
    let mut expected = vec![0; layout.byte_len];
    raster_snapshot_into(&frame, &mut expected, RasterPixelFormat::Bgra8).unwrap();
    // Even a change in decode pressure must leave stationary edges intact.
    let windows = Arc::new(Windows(AtomicUsize::new(0)));
    for pressure in [false, true] {
        if pressure {
            let image = frame.add_image(PaintImageResource::Source(windows.clone()));
            frame.push_fragment(PaintFragment::Image(PaintImage {
                image,
                destination: PaintRect::new(0., 0., 80., 3200.),
                sampling: PaintImageSampling::Linear,
                transform: PaintTransform2D::IDENTITY,
            }));
            let mut full = vec![0; layout.byte_len];
            raster_snapshot_into(&frame, &mut full, RasterPixelFormat::Bgra8).unwrap();
            assert!(full == expected);
        }
        for rows in [256..512, 300..356] {
            let mut actual = expected.clone();
            let stride = layout.width as usize * 4;
            actual[rows.start as usize * stride..rows.end as usize * stride].fill(0);
            raster_snapshot_rows_into(&frame, &mut actual, RasterPixelFormat::Bgra8, rows).unwrap();
            assert!(actual == expected);
        }
    }
    // A recording made with a restricted image window cannot supply another run.
    windows.0.store(0, Ordering::Relaxed);
    let mut actual = expected.clone();
    ViewportPlan::from_rows(&frame, vec![40..60, 316..332])
        .unwrap()
        .render_into(
            &mut RasterCache::default(),
            &mut actual,
            RasterPixelFormat::Bgra8,
            None,
            std::iter::empty(),
        )
        .unwrap();
    assert!(windows.0.load(Ordering::Relaxed) >= 2);
    assert!(actual == expected);
}
