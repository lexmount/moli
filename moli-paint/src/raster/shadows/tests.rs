use super::*;
use anyrender::{ImageRenderer, Scene, recording::RenderCommand};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use moli_layout::{
    PaintBlendMode, PaintColor, PaintCompositeMode, PaintFilter, PaintFragment, PaintPoint,
    PaintRect, PaintShape, PaintSnapshot, PaintTransform2D, PaintViewport,
};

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

fn record_shadow(shadow: &PaintBoxShadow, scale: f64, output: Option<Rect>) -> (Scene, usize) {
    let mut scene = Scene::new();
    let mut resources = RasterPaintResources::new(0);
    let before = resources.remaining_bytes;
    let output = output.unwrap_or_else(|| {
        let geometry = ShadowGeometry::new(shadow, scale).unwrap();
        geometry.to_device.transform_rect_bbox(geometry.bounds())
    });
    paint_box_shadow(&mut scene, shadow, scale, output, &mut resources).unwrap();
    (scene, before - resources.remaining_bytes)
}

fn set_cache_capacity(capacity: usize) {
    SHADOWS.with_borrow_mut(|cache| {
        cache.entries.clear();
        cache.bytes = 0;
        cache.capacity = capacity;
    });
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
    let (a, _) = record_shadow(&first, 2.0, None);
    let (b, _) = record_shadow(&second, 2.0, None);
    for (a, b) in a.commands.iter().zip(&b.commands) {
        if let (RenderCommand::AlphaMask(a), RenderCommand::AlphaMask(b)) = (a, b) {
            assert_eq!(a.mask.pixels().id(), b.mask.pixels().id());
        }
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
    let mut scratch = MaskRasterizer::default();
    ShadowMask::render(&key, &mut scratch);
    key.x.near_phase = 0.25;
    key.y.far_phase = 0.75;
    let reused = ShadowMask::render(&key, &mut scratch);
    let fresh = ShadowMask::render(&key, &mut MaskRasterizer::default());
    assert_eq!(reused.patches.len(), fresh.patches.len());
    for (a, b) in reused.patches.iter().zip(&fresh.patches) {
        assert_eq!((a.row, a.column), (b.row, b.column));
        assert_eq!(a.mask, b.mask);
    }
}

fn render_mask(geometry: &ShadowGeometry, key: &MaskKey, color: PaintColor) -> Vec<u8> {
    let mask = ShadowMask::render(key, &mut MaskRasterizer::default());
    let mut output = Vec::new();
    VelloCpuImageRenderer::new(680, 470).render_to_vec(
        |scene| {
            let mut resources = RasterPaintResources::new(0);
            scene.push_clip_layer(geometry.to_device, &geometry.clip());
            mask.paint(
                scene,
                geometry,
                key,
                to_backend_color(color),
                None,
                &mut resources,
            )
            .unwrap();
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
        let mut key = geometry.compact_key().unwrap();
        assert_eq!(key.x.sections[1], 1);
        assert_eq!(key.y.sections[1], 1);
        let compact = render_mask(&geometry, &key, shadow.color);
        key.x.sections = [0, geometry.ink.width() as usize, 0];
        key.y.sections = [0, geometry.ink.height() as usize, 0];
        let full = render_mask(&geometry, &key, shadow.color);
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

#[cfg(feature = "molio")]
#[test]
fn box_shadow_cache_does_not_change_full_or_band_pixels() {
    use super::super::{
        RasterPaintResources, render_snapshot, render_snapshot_band,
        render_snapshot_with_resources, validated_snapshot_layout,
    };

    let mut snapshot =
        PaintSnapshot::new(PaintViewport::new(220, 192, 2.0), PaintColor::TRANSPARENT);
    let mut caster = shadow(PaintRect::new(23.25, 19.5, 151.25, 133.75), 12.0);
    caster.radii.top_right = PaintCornerRadius::new(28.25, 18.75);
    caster.radii.bottom_left = PaintCornerRadius::new(30.5, 6.25);
    snapshot.push_fragment(PaintFragment::BoxShadow(caster));

    let (layout, _) = validated_snapshot_layout(&snapshot).unwrap();
    let mut full = vec![0; layout.byte_len];
    render_snapshot(&snapshot, layout, &mut full).unwrap();
    set_cache_capacity(0);
    let mut limited = vec![0; layout.byte_len];
    let mut resources = RasterPaintResources::for_raster(layout.byte_len);
    render_snapshot_with_resources(&snapshot, layout, &mut limited, &mut resources).unwrap();
    SHADOWS.with_borrow(|cache| assert!(cache.entries.is_empty()));
    let changed = full
        .as_chunks::<4>()
        .0
        .iter()
        .zip(limited.as_chunks::<4>().0)
        .filter(|(before, after)| before != after)
        .count();
    assert_eq!(
        changed, 0,
        "{changed} pixels changed with cache capacity set to zero"
    );

    let row_bytes = layout.width as usize * 4;
    for (rows, limit) in [(16..100, 0), (304..352, MAX_CACHE_BYTES)] {
        limited[rows.start as usize * row_bytes..rows.end as usize * row_bytes].fill(0x55);
        let mut resources = RasterPaintResources::for_raster(layout.byte_len);
        set_cache_capacity(limit);
        render_snapshot_band(&snapshot, layout, &mut limited, rows, &mut resources).unwrap();
    }
    assert!(full == limited, "a band repaint changed the shadow pixels");
}

#[test]
fn offscreen_box_shadow_does_not_warm_the_cache() {
    let shadow = shadow(PaintRect::new(250.0, -800.0, 1800.0, 1800.0), 50.0);
    let output = Rect::new(0.0, 0.0, 100.0, 100.0);
    assert!(ShadowGeometry::new(&shadow, 1.0).is_some());
    let (scene, bytes) = record_shadow(&shadow, 1.0, Some(output));
    assert!(scene.commands.is_empty());
    assert_eq!(bytes, 0);
    SHADOWS.with_borrow(|cache| assert!(cache.entries.is_empty()));
}

#[test]
fn box_shadow_charges_only_patches_in_the_output_band() {
    let shadow = shadow(PaintRect::new(40.0, 80.0, 512.0, 512.0), 12.0);
    let (_, full_bytes) = record_shadow(&shadow, 1.0, None);
    let band = Rect::new(0.0, 320.0, 100.0, 340.0);
    let (scene, band_bytes) = record_shadow(&shadow, 1.0, Some(band));
    assert!(band_bytes > 0 && band_bytes < full_bytes);
    let command_bytes: usize = scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::AlphaMask(command) => Some(command.mask.pixels().len()),
            _ => None,
        })
        .sum();
    assert_eq!(command_bytes, band_bytes);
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
        filter: Some(PaintFilter::DropShadow {
            offset: PaintPoint::new(-90.0, 0.0),
            blur_radius: 2.0,
            color: PaintColor::BLACK,
        }),
    });
    snapshot.push_fragment(shadow);
    snapshot.push_fragment(PaintFragment::PopLayer);
    let filtered = crate::raster_snapshot(&snapshot).unwrap();
    // The filter brings the left edge of the source shadow into view.
    assert!(filtered.rgba[(35 * 100 + 48) * 4] < 220);

    let (layout, _) = super::super::validated_snapshot_layout(&snapshot).unwrap();
    let mut limited = vec![0; layout.byte_len];
    let mut resources = RasterPaintResources::for_raster(layout.byte_len);
    set_cache_capacity(0);
    super::super::render_snapshot_with_resources(&snapshot, layout, &mut limited, &mut resources)
        .unwrap();
    super::super::unpremultiply::<false>(&mut limited);
    assert!(
        filtered.rgba == limited,
        "a filtered shadow changed with the cache disabled"
    );
}

#[test]
fn inset_signed_spread_and_zero_blur_use_a8_masks() {
    let mut shadow = shadow(PaintRect::new(14.0, 17.0, 150.0, 100.0), 12.0);
    shadow.inset = true;
    shadow.spread_radius = 4.0;
    let inset = ShadowGeometry::new(&shadow, 1.0).unwrap();
    assert!(inset.inset);
    assert!(record_shadow(&shadow, 1.0, None).1 > 0);
    shadow.inset = false;
    shadow.spread_radius = -4.0;
    shadow.blur_radius = 0.0;
    shadow.transform.coefficients[0] = 1.5;
    assert!(record_shadow(&shadow, 1.0, None).1 > 0);
}

#[test]
fn blurred_tile_keeps_full_convolution_at_its_boundaries() {
    let caster = Rect::new(8.25, 30.5, 772.75, 141.25);
    let radii = PaintCornerRadii::all(PaintCornerRadius::new(160.0, 40.0));
    let full = Rect::new(0.0, 0.0, 800.0, 190.0);
    let part = Rect::new(120.0, 37.0, 571.0, 118.0);
    let blurs = (MaskBlur::new(32.0), MaskBlur::new(1.75));
    let mut scratch = MaskRasterizer::default();
    let all = tile::rasterize_region(caster, radii, blurs, full, false, &mut scratch);
    let piece = tile::rasterize_region(caster, radii, blurs, part, false, &mut scratch);
    for (row, expected) in piece
        .as_chunks::<451>()
        .0
        .iter()
        .zip(&all.as_chunks::<800>().0[37..])
    {
        assert!(row == &expected[120..571], "tile lost coverage at its halo");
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
        let pixels = tile::rasterize_region(
            geometry.caster,
            geometry.radii,
            geometry.blurs,
            bounds,
            inset,
            &mut MaskRasterizer::default(),
        );
        let mask =
            AlphaMask::new(bounds.width() as u16, bounds.height() as u16, pixels.into()).unwrap();
        let mut renderer = VelloCpuImageRenderer::new(size.0, size.1);
        let mut full = Vec::new();
        renderer.render_to_vec(
            |scene| {
                scene.push_clip_layer(geometry.to_device, &geometry.clip());
                scene.draw_alpha_mask(
                    &mask,
                    to_backend_color(shadow.color),
                    geometry.to_device * Affine::translate(bounds.origin().to_vec2()),
                );
                scene.pop_layer();
            },
            &mut full,
        );
        renderer.reset();
        let mut tiles = Vec::new();
        renderer.render_to_vec(
            |scene| {
                paint_box_shadow(
                    scene,
                    &shadow,
                    1.0,
                    output,
                    &mut RasterPaintResources::new(0),
                )
                .unwrap();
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

#[cfg(feature = "molio")]
#[test]
fn rotated_large_shadow_keeps_pixels_under_row_repainting() {
    use crate::{RasterPixelFormat, raster_snapshot_into, raster_snapshot_rows_into};

    let mut snapshot = PaintSnapshot::new(PaintViewport::new(960, 720, 1.0), PaintColor::WHITE);
    snapshot.push_fragment(PaintFragment::BoxShadow(transformed_shadow(false)));
    let mut full = vec![0; 960 * 720 * 4];
    raster_snapshot_into(&snapshot, &mut full, RasterPixelFormat::Bgra8).unwrap();
    let mut band = full.clone();
    band[400 * 960 * 4..592 * 960 * 4].fill(0x55);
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

#[test]
fn rotated_inset_border_applies_edge_coverage_once() {
    let mut shadow = transformed_shadow(true);
    shadow.blur_radius = 0.0;
    shadow.offset.x = 1500.0;
    shadow.radii = PaintCornerRadii::default();
    let geometry = ShadowGeometry::new(&shadow, 1.0).unwrap();
    let color = to_backend_color(shadow.color);
    let mut renderer = VelloCpuImageRenderer::new(960, 720);
    let mut actual = Vec::new();
    let mut expected = Vec::new();
    renderer.render_to_vec(
        |scene| {
            paint_box_shadow(
                scene,
                &shadow,
                1.0,
                Rect::new(0.0, 0.0, 960.0, 720.0),
                &mut RasterPaintResources::new(0),
            )
            .unwrap();
        },
        &mut actual,
    );
    renderer.reset();
    renderer.render_to_vec(
        |scene| {
            scene.fill(
                Fill::NonZero,
                geometry.to_device,
                color,
                None,
                &geometry.clip(),
            );
        },
        &mut expected,
    );
    assert!(
        actual == expected,
        "the sampled quad attenuated the rounded border clip"
    );
}
