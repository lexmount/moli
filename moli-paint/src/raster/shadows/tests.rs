use super::*;
use anyrender::{Paint, Scene, recording::RenderCommand};
use moli_layout::{
    PaintBlendMode, PaintColor, PaintCompositeMode, PaintFilter, PaintFragment, PaintPoint,
    PaintRect, PaintShape, PaintSnapshot, PaintTransform2D, PaintViewport,
};

use crate::MAX_TRANSIENT_RASTER_BYTES;

fn shadow(rect: PaintRect, blur_radius: f32) -> PaintBoxShadow {
    PaintBoxShadow {
        rect,
        radii: PaintCornerRadii::all(PaintCornerRadius::new(13.0, 9.0)),
        color: PaintColor::new(0.17, 0.38, 0.63, 0.6),
        offset: PaintPoint::new(3.75, -2.25),
        blur_radius,
        spread_radius: 0.0,
        inset: false,
        transform: PaintTransform2D::IDENTITY,
    }
}

fn record_shadow(
    shadow: &PaintBoxShadow,
    scale: f64,
    output: Option<Rect>,
    resources: &mut RasterPaintResources,
) -> Result<Scene, PaintError> {
    let mut scene = Scene::new();
    let output = output.unwrap_or_else(|| {
        let geometry = ShadowGeometry::new(shadow, scale).unwrap();
        geometry.to_device.transform_rect_bbox(geometry.bounds())
    });
    paint_box_shadow(&mut scene, shadow, scale, output, resources)?;
    Ok(scene)
}

#[test]
fn wide_shadow_uses_tiles_when_its_halo_exceeds_the_backend_limit() {
    let mut frame = PaintSnapshot::new(PaintViewport::new(65_408, 4, 1.), PaintColor::TRANSPARENT);
    let mut ellipse = shadow(PaintRect::new(0., 1., 65_408., 2.), 0.5);
    ellipse.radii = PaintCornerRadii::all(PaintCornerRadius::new(32_704., 1.));
    ellipse.offset = PaintPoint::new(0., 0.);
    frame.push_fragment(PaintFragment::BoxShadow(ellipse));
    let image = crate::raster_snapshot(&frame).unwrap();
    assert!(
        image
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[3] != 0)
    );
}

#[test]
fn box_shadow_reuses_mask_across_sizes_colors_and_offsets() {
    let first = shadow(PaintRect::new(14.25, 16.5, 200.0, 160.0), 7.0);
    let mut second = first.clone();
    second.rect.width += 75.0;
    second.rect.height += 40.0;
    second.offset.x -= 8.0;
    second.offset.y += 14.0;
    second.color = PaintColor::new(0.83, 0.25, 0.1, 0.75);
    for shadow in [&first, &second] {
        record_shadow(shadow, 2.0, None, &mut RasterPaintResources::new(0)).unwrap();
    }
    SHADOWS.with_borrow(|cache| {
        assert_eq!(cache.entries.len(), 1);
        assert!(cache.bytes < 32 * 1024);
    });
    let first = ShadowGeometry::new(&first, 2.0).unwrap();
    let second = ShadowGeometry::new(&second, 2.0).unwrap();
    assert!(first.compact_key() == second.compact_key());
    assert_ne!(first.ink, second.ink);
}

#[test]
fn cold_shadow_masks_clear_reused_coverage_storage() {
    let shadow = shadow(PaintRect::new(14.25, 16.5, 200.0, 160.0), 7.0);
    let mut key = ShadowGeometry::new(&shadow, 2.0)
        .unwrap()
        .compact_key()
        .unwrap();
    let mut scratch = MaskScratch::new();
    ShadowMask::render(&key, &mut scratch);
    key.x.near_phase = 0.25;
    key.y.far_phase = 0.75;
    let reused = ShadowMask::render(&key, &mut scratch);
    let fresh = ShadowMask::render(&key, &mut MaskScratch::new());
    assert_eq!(reused.patches.len(), fresh.patches.len());
    for (a, b) in reused.patches.iter().zip(&fresh.patches) {
        assert_eq!((a.row, a.column), (b.row, b.column));
        assert_eq!(a.alpha, b.alpha);
    }
}

fn render_mask(geometry: &ShadowGeometry, color: PaintColor, compact: bool) -> Vec<u8> {
    let output_bounds = Rect::new(0.0, 0.0, 680.0, 470.0);
    let mut output = Vec::new();
    let mut scratch = MaskScratch::new();
    let color = to_backend_color(color);
    VelloCpuImageRenderer::new(680, 470).render_to_vec(
        |scene| {
            scene.push_clip_layer(peniko::Fill::NonZero, geometry.to_device, &geometry.clip());
            if compact {
                let key = geometry.compact_key().unwrap();
                assert_eq!((key.x.sections[1], key.y.sections[1]), (1, 1));
                let mask = ShadowMask::render(&key, &mut scratch);
                let mut resources = RasterPaintResources::new(0);
                mask.paint(scene, geometry, &key, color, output_bounds, &mut resources)
                    .unwrap();
            } else {
                let mask = rasterize_mask_region(geometry.mask, geometry.ink, &mut scratch);
                paint_mask_image(
                    scene,
                    mask,
                    Affine::translate(geometry.ink.origin().to_vec2()),
                    &tint_table(color),
                );
            }
            scene.pop_layer();
        },
        &mut output,
    );
    output
}

#[test]
fn box_shadow_patches_match_full_mask_at_fractional_edges() {
    let mut shadow = shadow(PaintRect::new(23.25, 19.5, 271.25, 174.75), 7.0);
    shadow.radii.top_right = PaintCornerRadius::new(24.25, 16.75);
    shadow.radii.bottom_left = PaintCornerRadius::new(16.5, 6.25);
    shadow.spread_radius = 2.0;
    for scale in [1.0, 1.25, 2.0] {
        let geometry = ShadowGeometry::new(&shadow, scale).unwrap();
        let compact = render_mask(&geometry, shadow.color, true);
        let full = render_mask(&geometry, shadow.color, false);
        let max_difference = compact
            .iter()
            .zip(full)
            .map(|(&a, b)| a.abs_diff(b))
            .max()
            .unwrap();
        assert!(
            max_difference <= 1,
            "scale={scale}, max difference={max_difference}"
        );
    }
}

#[test]
fn cached_box_shadow_matches_chromium_software_coverage() {
    let mut snapshot = PaintSnapshot::new(PaintViewport::new(260, 240, 2.0), PaintColor::WHITE);
    let mut shadow = shadow(PaintRect::new(56.0, 42.0, 143.0, 112.0), 14.0);
    shadow.radii = PaintCornerRadii::all(PaintCornerRadius::new(20.0, 20.0));
    shadow.color = PaintColor::new(0.0, 0.0, 0.0, 0.8);
    shadow.offset = PaintPoint::new(8.0, 6.0);
    snapshot.push_fragment(PaintFragment::BoxShadow(shadow));
    let image = crate::raster_snapshot(&snapshot).unwrap();
    SHADOWS.with_borrow(|cache| assert_eq!(cache.entries.len(), 1));

    // Sampled from Chrome 158 at DPR 2 with GPU rasterization disabled.
    for (x, y, expected) in [
        (250, 308, 92),
        (250, 313, 117),
        (250, 320, 156),
        (250, 331, 214),
        (250, 342, 246),
        (386, 306, 108),
        (397, 307, 146),
        (402, 320, 216),
        (424, 310, 243),
    ] {
        let actual = image.rgba[(y * image.width as usize + x) * 4];
        assert!(
            actual.abs_diff(expected) <= 3,
            "({x}, {y}): {actual} vs {expected}"
        );
    }
    assert_eq!(image.rgba[(180 * image.width as usize + 250) * 4], 255);
}

#[test]
fn transformed_box_shadows_match_composited_chromium_coverage() {
    let mut snapshot = PaintSnapshot::new(PaintViewport::new(1140, 550, 2.0), PaintColor::WHITE);
    let color = PaintColor::new(0.0, 0.0, 0.0, 0.8);
    let shadows = [
        PaintBoxShadow {
            rect: PaintRect::new(0.0, 0.0, 221.0, 139.0),
            radii: PaintCornerRadii {
                top_left: PaintCornerRadius::new(44.0, 17.0),
                top_right: PaintCornerRadius::new(25.0, 31.0),
                bottom_right: PaintCornerRadius::new(48.0, 13.0),
                bottom_left: PaintCornerRadius::new(19.0, 36.0),
            },
            color,
            offset: PaintPoint::new(14.0, 18.0),
            blur_radius: 34.0,
            spread_radius: -4.0,
            inset: false,
            transform: PaintTransform2D::new(
                (Affine::translate((426.0, 70.0))
                    * Affine::rotate(17.0_f64.to_radians())
                    * Affine::scale_non_uniform(1.13, 0.77))
                .as_coeffs(),
            ),
        },
        PaintBoxShadow {
            rect: PaintRect::new(0.0, 0.0, 150.0, 120.0),
            radii: PaintCornerRadii {
                top_left: PaintCornerRadius::new(20.0, 34.0),
                top_right: PaintCornerRadius::new(11.0, 22.0),
                bottom_right: PaintCornerRadius::new(26.0, 10.0),
                bottom_left: PaintCornerRadius::new(17.0, 24.0),
            },
            color,
            offset: PaintPoint::new(-7.0, 10.0),
            blur_radius: 22.0,
            spread_radius: 5.0,
            inset: true,
            transform: PaintTransform2D::new([1.03, -0.20, 0.38, 0.9, 817.0, 100.0]),
        },
        PaintBoxShadow {
            rect: PaintRect::new(0.0, 0.0, 209.0, 128.0),
            radii: PaintCornerRadii {
                top_left: PaintCornerRadius::new(32.0, 10.0),
                top_right: PaintCornerRadius::new(56.0, 24.0),
                bottom_right: PaintCornerRadius::new(10.0, 32.0),
                bottom_left: PaintCornerRadius::new(21.0, 41.0),
            },
            color,
            offset: PaintPoint::new(-9.0, 16.0),
            blur_radius: 27.0,
            spread_radius: 8.0,
            inset: false,
            transform: PaintTransform2D::new([1.22, 0.0, 0.0, 0.66, 60.0, 370.0]),
        },
    ];
    for shadow in shadows {
        snapshot.push_fragment(PaintFragment::BoxShadow(shadow));
    }
    let image = crate::raster_snapshot(&snapshot).unwrap();

    // Sampled from Chrome 158 at DPR 2 with will-change: transform. Check
    // the blur profiles away from the border's antialiased edge.
    for (x, y, expected) in [
        (1046, 433, 120),
        (1035, 468, 222),
        (1323, 400, 164),
        (1349, 408, 215),
        (1791, 175, 83),
        (1798, 193, 141),
        (1804, 206, 193),
        (1706, 322, 223),
        (340, 920, 79),
        (340, 960, 228),
        (103, 826, 97),
        (44, 826, 224),
    ] {
        let actual = image.rgba[(y * image.width as usize + x) * 4];
        assert!(
            actual.abs_diff(expected) <= 6,
            "({x}, {y}): {actual} vs {expected}"
        );
    }
}

#[cfg(feature = "molio")]
#[test]
fn compact_box_shadow_keeps_pixels_under_budget_and_row_repainting() {
    use super::super::{
        render_snapshot, render_snapshot_band, render_snapshot_with_resources,
        validated_snapshot_layout,
    };

    let mut snapshot =
        PaintSnapshot::new(PaintViewport::new(220, 192, 2.0), PaintColor::TRANSPARENT);
    let mut caster = shadow(PaintRect::new(23.25, 19.5, 151.25, 133.75), 12.0);
    caster.radii.top_right = PaintCornerRadius::new(28.25, 18.75);
    caster.radii.bottom_left = PaintCornerRadius::new(30.5, 6.25);
    snapshot.push_fragment(PaintFragment::BoxShadow(caster));

    let (layout, filter_depth) = validated_snapshot_layout(&snapshot).unwrap();
    let mut limited = vec![0; layout.byte_len];
    let mut cache = crate::RasterCache::default();
    let mut resources = cache.resources(layout.byte_len);
    resources.remaining_bytes = 1024 * 1024;
    render_snapshot_with_resources(
        &snapshot,
        layout,
        filter_depth,
        &mut limited,
        &mut resources,
    )
    .unwrap();
    let mut full = vec![0; layout.byte_len];
    render_snapshot(&snapshot, layout, filter_depth, &mut full).unwrap();
    assert!(
        full == limited,
        "a smaller budget changed the shadow pixels"
    );

    let row_bytes = layout.width as usize * 4;
    for (rows, limit) in [
        (16..100, 1024 * 1024),
        (304..352, MAX_TRANSIENT_RASTER_BYTES - layout.byte_len),
    ] {
        limited[rows.start as usize * row_bytes..rows.end as usize * row_bytes].fill(0x55);
        let mut cache = crate::RasterCache::default();
        let mut resources = cache.resources(layout.byte_len);
        resources.remaining_bytes = limit;
        let mut renderer =
            <anyrender_vello_cpu::VelloCpuImageRenderer as anyrender::ImageRenderer>::new(
                layout.width,
                layout.height,
            );
        render_snapshot_band(
            &mut renderer,
            &snapshot,
            layout,
            &mut limited,
            rows,
            super::super::RecordingWindow::Images(layout.bounds()),
            &mut resources,
        )
        .unwrap();
    }
    assert!(full == limited, "a band repaint changed the shadow pixels");
}

#[test]
fn offscreen_box_shadow_does_not_warm_the_cache() {
    let shadow = shadow(PaintRect::new(250.0, -800.0, 1800.0, 1800.0), 50.0);
    let output = Rect::new(0.0, 0.0, 100.0, 100.0);
    assert!(ShadowGeometry::new(&shadow, 1.0).is_some());
    let mut resources = RasterPaintResources::new(MAX_TRANSIENT_RASTER_BYTES);
    let scene = record_shadow(&shadow, 1.0, Some(output), &mut resources).unwrap();
    assert!(scene.commands.is_empty());
    assert_eq!(resources.remaining_bytes, 0);
    SHADOWS.with_borrow(|cache| assert!(cache.entries.is_empty()));
}

#[test]
fn box_shadow_charges_only_patches_in_the_output_band() {
    let shadow = shadow(PaintRect::new(40.0, 80.0, 512.0, 512.0), 12.0);
    let band = Rect::new(0.0, 320.0, 100.0, 340.0);
    let mut resources = RasterPaintResources::new(MAX_TRANSIENT_RASTER_BYTES);
    assert!(matches!(
        record_shadow(&shadow, 1.0, Some(band), &mut resources),
        Err(PaintError::TransientRasterBudgetExceeded { .. })
    ));
    SHADOWS.with_borrow(|cache| assert!(cache.entries.is_empty()));

    let mut full = RasterPaintResources::new(0);
    record_shadow(&shadow, 1.0, None, &mut full).unwrap();
    let mut partial = RasterPaintResources::new(0);
    record_shadow(&shadow, 1.0, Some(band), &mut partial).unwrap();
    assert!(partial.remaining_bytes > full.remaining_bytes);
    let band_bytes = MAX_TRANSIENT_RASTER_BYTES - partial.remaining_bytes;
    assert!(band_bytes > 0);

    resources.remaining_bytes = band_bytes - 1;
    let mut scene = Scene::new();
    assert!(matches!(
        paint_box_shadow(&mut scene, &shadow, 1.0, band, &mut resources),
        Err(PaintError::TransientRasterBudgetExceeded { .. })
    ));
    assert_eq!(resources.remaining_bytes, band_bytes - 1);
    assert!(
        scene
            .commands
            .iter()
            .all(|command| !matches!(command, RenderCommand::Fill(_)))
    );
}

#[test]
fn drop_shadow_filter_keeps_box_shadow_ink_outside_the_output() {
    let mut snapshot = PaintSnapshot::new(PaintViewport::new(100, 100, 1.0), PaintColor::WHITE);
    let mut shadow = shadow(PaintRect::new(140.0, 20.0, 30.0, 30.0), 12.0);
    shadow.color = PaintColor::BLACK;
    shadow.offset = PaintPoint::new(0.0, 0.0);
    let shadow = PaintFragment::BoxShadow(shadow);
    snapshot.push_fragment(shadow.clone());
    let offscreen = crate::raster_snapshot(&snapshot).unwrap();
    assert!(offscreen.rgba.iter().all(|&component| component == 255));

    let clip = PaintRect::new(0.0, 0.0, 200.0, 100.0);
    snapshot.fragments.clear();
    snapshot.push_fragment(PaintFragment::PushLayer {
        opacity: 1.0,
        blend_mode: PaintBlendMode::Normal,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(clip),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::new([PaintFilter::DropShadow {
            offset: PaintPoint::new(-90.0, 0.0),
            blur_radius: 2.0,
            color: PaintColor::BLACK,
        }]),
    });
    snapshot.push_fragment(shadow);
    snapshot.push_fragment(PaintFragment::PopLayer);
    let filtered = crate::raster_snapshot(&snapshot).unwrap();
    // The filter brings the left edge of the source shadow into view.
    assert!(filtered.rgba[(35 * 100 + 48) * 4] < 220);

    let (layout, filter_depth) = super::super::validated_snapshot_layout(&snapshot).unwrap();
    let mut limited = vec![0; layout.byte_len];
    let mut cache = crate::RasterCache::default();
    let mut resources = cache.resources(layout.byte_len);
    resources.remaining_bytes = 1024 * 1024;
    super::super::render_snapshot_with_resources(
        &snapshot,
        layout,
        filter_depth,
        &mut limited,
        &mut resources,
    )
    .unwrap();
    super::super::unpremultiply::<false>(&mut limited);
    assert!(
        filtered.rgba == limited,
        "a filtered shadow changed with a smaller image budget"
    );
}

#[test]
fn embedded_svg_tile_uses_the_parent_raster_budget() {
    use moli_layout::svg::{SvgEmbeddedContent, SvgSceneInput, SvgSceneNode};
    use moli_layout::{LayoutSize, PaintTileAxis, PaintTileGrid, PaintTileSource, PaintTiles};

    let bounds = PaintRect::new(0.0, 0.0, 100.0, 100.0);
    let size = LayoutSize::new(100.0, 100.0);
    let mut embedded =
        PaintSnapshot::new(PaintViewport::new(100, 100, 1.0), PaintColor::TRANSPARENT);
    embedded.push_fragment(PaintFragment::BoxShadow(shadow(
        PaintRect::new(22.0, 22.0, 56.0, 56.0),
        8.0,
    )));
    let svg = SvgSceneInput {
        transform: PaintTransform2D::IDENTITY,
        clips_overflow: true,
        root_mask: None,
        children: vec![SvgSceneNode::Embedded {
            element_index: 0,
            transform: PaintTransform2D::IDENTITY,
            content: Box::new(SvgEmbeddedContent {
                bounds,
                clips_overflow: true,
                clip: None,
                snapshot: Some(Arc::new(embedded)),
                opacity: 1.0,
                blend: PaintBlendMode::Normal,
            }),
        }],
    }
    .project(Some(size), false)
    .0
    .unwrap();
    assert!(!svg.requires_raster_tiles());

    let mut snapshot = PaintSnapshot::new(PaintViewport::new(100, 100, 1.0), PaintColor::WHITE);
    let image = snapshot.add_svg_image(Arc::new(svg));
    snapshot.push_fragment(PaintFragment::Tiles(Box::new(PaintTiles {
        source: PaintTileSource::Svg(image, size),
        source_rect: bounds,
        grid: PaintTileGrid {
            x: PaintTileAxis::new(0.0, 100.0, 0.0, 1),
            y: PaintTileAxis::new(0.0, 100.0, 0.0, 1),
            coverage: bounds,
            snap_tiles: false,
        },
        transform: PaintTransform2D::IDENTITY,
    })));
    let mut resources = RasterPaintResources::new(0);
    let before = resources.remaining_bytes;
    let mut scene = Scene::new();
    super::super::paint_snapshot_contents(
        &mut scene,
        &snapshot,
        Rect::new(0.0, 0.0, 100.0, 100.0),
        &mut resources,
    )
    .unwrap();
    assert!(
        resources.remaining_bytes < before,
        "embedded shadow images use the parent budget"
    );
    assert!(scene.commands.iter().any(|command| matches!(command,
        RenderCommand::Fill(fill) if matches!(fill.brush, Paint::Image(_)))));
    resources.remaining_bytes = 0;
    assert!(matches!(
        super::super::paint_snapshot_contents(
            &mut Scene::new(),
            &snapshot,
            Rect::new(0.0, 0.0, 100.0, 100.0),
            &mut resources,
        ),
        Err(PaintError::TransientRasterBudgetExceeded { .. })
    ));
}

#[test]
fn mask_region_preserves_convolution_across_a_crop() {
    let mut geometry = MaskGeometry {
        caster: Rect::new(8.25, 30.5, 772.75, 141.25),
        radii: PaintCornerRadii::all(PaintCornerRadius::new(160.0, 40.0)),
        blurs: (MaskBlur::new(32.0), MaskBlur::new(1.75)),
        inset: false,
    };
    let full = Rect::new(0.0, 0.0, 800.0, 190.0);
    let tile = Rect::new(120.0, 37.0, 571.0, 118.0);
    let mut scratch = MaskScratch::new();
    for inset in [false, true] {
        geometry.inset = inset;
        let all = rasterize_mask_region(geometry, full, &mut scratch)
            .pixels
            .to_vec();
        let piece = rasterize_mask_region(geometry, tile, &mut scratch);
        for (row, expected) in piece
            .pixels
            .as_chunks::<451>()
            .0
            .iter()
            .zip(&all.as_chunks::<800>().0[37..])
        {
            assert!(
                row == &expected[120..571],
                "tile lost coverage at its halo, inset={inset}"
            );
        }
    }
}

fn transformed_shadow(inset: bool) -> PaintBoxShadow {
    let mut shadow = shadow(PaintRect::new(42.25, 56.75, 745.5, 228.5), 14.0);
    shadow.inset = inset;
    shadow.spread_radius = if inset { 3.0 } else { -2.0 };
    shadow.radii.top_right = PaintCornerRadius::new(52.5, 14.5);
    shadow.radii.bottom_left = PaintCornerRadius::new(7.25, 28.5);
    shadow.transform = PaintTransform2D::new(
        (Affine::translate((110.25, 22.25))
            * Affine::rotate(0.47)
            * Affine::scale_non_uniform(1.1, 0.9))
        .as_coeffs(),
    );
    shadow
}

#[test]
fn rotated_tiles_match_a_single_sampled_mask() {
    let size = (960, 720);
    let output = Rect::new(0.0, 0.0, f64::from(size.0), f64::from(size.1));
    for inset in [false, true] {
        let shadow = transformed_shadow(inset);
        let geometry = ShadowGeometry::new(&shadow, 1.0).unwrap();
        let bounds = geometry.bounds().expand().inflate(1.0, 1.0);
        let mut scratch = MaskScratch::new();
        let mask = rasterize_mask_region(geometry.mask, bounds, &mut scratch);
        let tint = tint_table(to_backend_color(shadow.color));
        let mut renderer = VelloCpuImageRenderer::new(size.0, size.1);
        let mut full = Vec::new();
        renderer.render_to_vec(
            |scene| {
                scene.push_clip_layer(peniko::Fill::NonZero, geometry.to_device, &geometry.clip());
                paint_mask_image(
                    scene,
                    mask,
                    geometry.to_device * Affine::translate(bounds.origin().to_vec2()),
                    &tint,
                );
                scene.pop_layer();
            },
            &mut full,
        );
        renderer.reset();
        let mut tiles = Vec::new();
        renderer.render_to_vec(
            |scene| {
                scene.push_clip_layer(peniko::Fill::NonZero, geometry.to_device, &geometry.clip());
                region::paint_tiles(
                    scene,
                    &geometry,
                    &tint,
                    output,
                    &mut RasterPaintResources::new(0),
                    &mut scratch,
                )
                .unwrap();
                scene.pop_layer();
            },
            &mut tiles,
        );
        assert!(full.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 30));
        let max_difference = full
            .iter()
            .zip(tiles)
            .map(|(&a, b)| a.abs_diff(b))
            .max()
            .unwrap();
        assert!(
            max_difference == 0,
            "rotated inset={inset}: maximum difference {max_difference}"
        );
    }
}

#[test]
fn general_shadow_tiles_only_an_oversized_visible_region() {
    let mut shadow = shadow(PaintRect::new(14.0, 17.0, 2080.0, 1500.0), 14.0);
    shadow.inset = true;
    shadow.transform.coefficients[1] = 0.07;
    let image_count = |scene: Scene| {
        scene.commands.into_iter().filter(|command| {
            matches!(command, RenderCommand::Fill(fill) if matches!(fill.brush, Paint::Image(_)))
        }).count()
    };
    let mut resources = RasterPaintResources::new(0);
    let visible = Rect::new(0.0, 0.0, 160.0, 120.0);
    assert_eq!(
        image_count(record_shadow(&shadow, 1.0, Some(visible), &mut resources).unwrap()),
        1
    );
    assert!(image_count(record_shadow(&shadow, 1.0, None, &mut resources).unwrap()) > 1);

    resources.remaining_bytes = 4 * visible.area() as usize;
    assert!(matches!(
        record_shadow(&shadow, 1.0, Some(visible), &mut resources),
        Err(PaintError::TransientRasterBudgetExceeded { .. })
    ));
}

#[test]
fn wide_inset_shadow_charges_only_the_sampled_strip() {
    let mut shadow = shadow(PaintRect::new(-900.25, 30.5, 4000.0, 480.75), 190.0);
    shadow.inset = true;
    shadow.spread_radius = 8.0;
    let geometry = ShadowGeometry::new(&shadow, 1.0).unwrap();
    assert!(geometry.compact_key().is_none());

    let output = Rect::new(0.0, 0.0, 320.0, 180.0);
    let bounds = geometry.bounds().intersect(output).expand();
    let color = to_backend_color(shadow.color);
    let mut resources = RasterPaintResources::new(MAX_TRANSIENT_RASTER_BYTES - 8192);
    let mut renderer = VelloCpuImageRenderer::new(320, 180);
    let mut compressed = Vec::new();
    renderer.render_to_vec(
        |scene| paint_box_shadow(scene, &shadow, 1.0, output, &mut resources).unwrap(),
        &mut compressed,
    );
    assert_eq!(
        8192 - resources.remaining_bytes,
        bounds.height() as usize * 4
    );

    renderer.reset();
    let mut scratch = MaskScratch::new();
    let mask = rasterize_mask_region(geometry.mask, bounds, &mut scratch);
    let mut full = Vec::new();
    renderer.render_to_vec(
        |scene| {
            scene.push_clip_layer(peniko::Fill::NonZero, geometry.to_device, &geometry.clip());
            paint_mask_image(
                scene,
                mask,
                Affine::translate(bounds.origin().to_vec2()),
                &tint_table(color),
            );
            scene.pop_layer();
        },
        &mut full,
    );
    assert!(full.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 30));
    assert!(compressed == full, "stretching a strip changed the mask");
}

#[test]
fn zero_blur_shadow_draws_a_path_without_allocating_an_image() {
    let mut shadow = shadow(PaintRect::new(14.0, 17.0, 160.0, 120.0), 0.0);
    shadow.spread_radius = 6.0;
    for inset in [false, true] {
        shadow.inset = inset;
        let mut resources = RasterPaintResources::new(MAX_TRANSIENT_RASTER_BYTES);
        let scene = record_shadow(&shadow, 1.0, None, &mut resources).unwrap();
        assert!(scene.commands.iter().any(|command| matches!(command,
            RenderCommand::Fill(fill) if matches!(fill.brush, Paint::Solid(_)))));
        assert!(scene.commands.iter().all(|command| !matches!(command,
            RenderCommand::Fill(fill) if matches!(fill.brush, Paint::Image(_)))));
    }
    SHADOWS.with_borrow(|cache| assert!(cache.entries.is_empty()));
}

#[cfg(feature = "molio")]
#[test]
fn rotated_large_shadow_keeps_pixels_under_row_repainting() {
    use crate::{RasterPixelFormat, raster_snapshot_into, raster_snapshot_rows_into};

    let (width, height) = (2200, 1740);
    let mut snapshot =
        PaintSnapshot::new(PaintViewport::new(width, height, 1.0), PaintColor::WHITE);
    let mut shadow = transformed_shadow(true);
    shadow.rect.width = 1900.0;
    shadow.rect.height = 1510.0;
    snapshot.push_fragment(PaintFragment::BoxShadow(shadow));
    let mut full = vec![0; width as usize * height as usize * 4];
    raster_snapshot_into(&snapshot, &mut full, RasterPixelFormat::Bgra8).unwrap();
    let mut band = full.clone();
    band[400 * width as usize * 4..592 * width as usize * 4].fill(0x55);
    raster_snapshot_rows_into(&snapshot, &mut band, RasterPixelFormat::Bgra8, 400..592).unwrap();
    assert!(
        full == band,
        "tile boundaries changed after Molio's row repaint"
    );
}

#[test]
fn huge_blur_uses_the_same_bounded_kernel_for_the_visible_tiles() {
    let mut snapshot =
        PaintSnapshot::new(PaintViewport::new(160, 120, 1.0), PaintColor::TRANSPARENT);
    let mut shadow = shadow(PaintRect::new(-95000.0, 30.0, 95090.0, 70.0), 270.0);
    shadow.radii = PaintCornerRadii::default();
    snapshot.push_fragment(PaintFragment::BoxShadow(shadow.clone()));
    let capped = crate::raster_snapshot(&snapshot).unwrap();
    shadow.blur_radius = f32::MAX;
    snapshot.fragments[0] = PaintFragment::BoxShadow(shadow);
    let huge = crate::raster_snapshot(&snapshot).unwrap();
    assert!(
        capped
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[3] != 0)
    );
    assert!(
        huge.rgba == capped.rgba,
        "extreme sigma exceeded the bounded blur kernel"
    );
}
