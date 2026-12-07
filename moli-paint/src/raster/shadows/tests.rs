use super::*;
use anyrender::Scene;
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
        let mut scene = Scene::new();
        let mut budget = MAX_RASTER_SHADOW_IMAGE_BYTES;
        assert!(paint_cached_shadow(
            &mut scene,
            shadow,
            2.0,
            None,
            &mut budget
        ));
    }
    SHADOWS.with_borrow(|cache| {
        assert_eq!(cache.entries.len(), 1);
        assert!(cache.bytes < 32 * 1024);
    });
    let first = ShadowGeometry::new(&first, 2.0).unwrap();
    let second = ShadowGeometry::new(&second, 2.0).unwrap();
    assert!(first.key == second.key);
    assert_ne!(first.ink, second.ink);
}

fn render_mask(geometry: &ShadowGeometry, color: PaintColor) -> Vec<u8> {
    let mask = ShadowMask::render(&geometry.key);
    let mut output = Vec::new();
    VelloCpuImageRenderer::new(680, 470).render_to_vec(
        |scene| {
            let mut budget = MAX_RASTER_SHADOW_IMAGE_BYTES;
            assert!(mask.paint(scene, geometry, to_backend_color(color), None, &mut budget));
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
        let mut geometry = ShadowGeometry::new(&shadow, scale).unwrap();
        assert_eq!(geometry.key.x.sections[1], 1);
        assert_eq!(geometry.key.y.sections[1], 1);
        let compact = render_mask(&geometry, shadow.color);
        geometry.key.x.sections = [0, geometry.ink.width() as usize, 0];
        geometry.key.y.sections = [0, geometry.ink.height() as usize, 0];
        let full = render_mask(&geometry, shadow.color);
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
fn offscreen_box_shadow_does_not_warm_the_cache() {
    let shadow = shadow(PaintRect::new(250.0, -800.0, 1800.0, 1800.0), 50.0);
    let mut scene = Scene::new();
    let output = Rect::new(0.0, 0.0, 100.0, 100.0);
    assert!(ShadowGeometry::new(&shadow, 1.0).is_some());
    let mut budget = MAX_RASTER_SHADOW_IMAGE_BYTES;
    assert!(paint_cached_shadow(
        &mut scene,
        &shadow,
        1.0,
        Some(output),
        &mut budget
    ));
    assert!(scene.commands.is_empty());
    assert_eq!(budget, MAX_RASTER_SHADOW_IMAGE_BYTES);
    SHADOWS.with_borrow(|cache| assert!(cache.entries.is_empty()));
}

#[test]
fn box_shadow_charges_only_patches_in_the_output_band() {
    let shadow = shadow(PaintRect::new(40.0, 80.0, 512.0, 512.0), 12.0);
    let mut scene = Scene::new();
    let mut full_budget = MAX_RASTER_SHADOW_IMAGE_BYTES;
    assert!(paint_cached_shadow(
        &mut scene,
        &shadow,
        1.0,
        None,
        &mut full_budget
    ));

    let mut band_budget = MAX_RASTER_SHADOW_IMAGE_BYTES;
    let band = Rect::new(0.0, 320.0, 100.0, 340.0);
    assert!(paint_cached_shadow(
        &mut Scene::new(),
        &shadow,
        1.0,
        Some(band),
        &mut band_budget
    ));
    assert!(band_budget > full_budget);
    assert!(band_budget < MAX_RASTER_SHADOW_IMAGE_BYTES);
    let mut budget = MAX_RASTER_SHADOW_IMAGE_BYTES - band_budget - 1;
    let before = budget;
    let mut fallback = Scene::new();
    assert!(!paint_cached_shadow(
        &mut fallback,
        &shadow,
        1.0,
        Some(band),
        &mut budget
    ));
    assert!(fallback.commands.is_empty());
    assert_eq!(budget, before);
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
}

#[test]
fn inset_and_rotated_box_shadows_use_the_general_path() {
    let mut shadow = shadow(PaintRect::new(14.0, 17.0, 150.0, 100.0), 12.0);
    shadow.inset = true;
    assert!(ShadowGeometry::new(&shadow, 1.0).is_none());
    shadow.inset = false;
    shadow.transform.coefficients[1] = 0.25;
    assert!(ShadowGeometry::new(&shadow, 1.0).is_none());
}
