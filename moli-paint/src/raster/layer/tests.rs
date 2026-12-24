use super::*;
use moli_layout::{PaintColor, PaintRect, PaintTransform2D, PaintViewport};

fn scene(alpha: f32, scale: f32) -> Arc<PaintSnapshot> {
    let mut s = PaintSnapshot::new(
        PaintViewport::new(64, 48, scale),
        PaintColor::new(0.42, 0.57, 0.28, 1.),
    );
    s.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(1., 3., 48., 20.),
        PaintColor::new(0.91, 0.15, 0.66, 0.51),
    ));
    s.push_fragment(PaintFragment::PushLayer {
        opacity: alpha,
        blend_mode: PaintBlendMode::Normal,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(PaintRect::new(0., 0., 64., 48.)),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::default(),
    });
    s.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(5.25, 8.5, 23., 16.),
        PaintColor::new(0.94, 0.12, 0.05, 0.47),
    ));
    s.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(9., 14., 31., 18.),
        PaintColor::new(0.13, 0.88, 0.4, 0.79),
    ));
    s.push_fragment(PaintFragment::PopLayer);
    Arc::new(s)
}

fn check(layer: &ViewportLayer, s: &PaintSnapshot) {
    let mut actual = vec![0xbc; layer.background.len()];
    let mut expected = actual.clone();
    layer.compose_bgra(&mut actual);
    raster_snapshot_into(s, &mut expected, RasterPixelFormat::Bgra8).unwrap();
    if let Some(i) = expected.iter().zip(&actual).position(|(a, b)| a != b) {
        panic!(
            "opacity {} at {} expected {} got {}",
            layer.opacity, i, expected[i], actual[i]
        );
    }
}

#[test]
fn opacity_reuses_the_two_original_planes_and_matches_cold_bgra() {
    for scale in [1., 1.25, 2.] {
        let mut current = scene(0.57, scale);
        let layout = validate_dimensions(current.surface).unwrap();
        let mut layer = ViewportLayer::capture(&scene(0.2, scale), &current, layout).unwrap();
        let pixels = layer.foreground.image.data.data().as_ptr();
        check(&layer, &current);
        for i in 0..=255 {
            let next = scene(i as f32 / 256., scale);
            assert!(layer.update(&next));
            assert_eq!(layer.foreground.image.data.data().as_ptr(), pixels);
            check(&layer, &next);
            current = next;
        }
        drop(current);
        assert!(!layer.update(&scene(0.17, scale)));
    }
}

#[test]
fn changed_inputs_and_nonlocal_effects_do_not_reuse_pixels() {
    let old = scene(0.2, 1.);
    let current = scene(0.5, 1.);
    let layout = validate_dimensions(current.surface).unwrap();
    let mut layer = ViewportLayer::capture(&old, &current, layout).unwrap();
    for index in [0, 2, 3] {
        let mut next = scene(0.4, 1.);
        Arc::make_mut(&mut next).fragments[index] =
            PaintFragment::solid_rect(PaintRect::new(0., 0., 2., 2.), PaintColor::BLACK);
        assert!(!layer.update(&next));
    }
    for i in 0..3 {
        let mut next = scene(0.63, 1.);
        let PaintFragment::PushLayer {
            filters,
            clip,
            blend_mode,
            ..
        } = &mut Arc::make_mut(&mut next).fragments[1]
        else {
            panic!()
        };
        match i {
            0 => *filters = Box::new([moli_layout::PaintFilter::Opacity(0.8)]),
            1 => *clip = PaintShape::Rect(PaintRect::new(0., 0., 12., 12.)),
            _ => *blend_mode = PaintBlendMode::Multiply,
        }
        assert!(!layer.update(&next));
    }
    assert!(!layer.update(&scene(0.5, 1.25)));
    assert!(!layer.update(&scene(1.0, 1.0)));
    assert!(
        ViewportLayer::capture(
            &old,
            &current,
            RasterBufferLayout {
                byte_len: MAX_PLANE_BYTES + 1,
                ..layout
            }
        )
        .is_none()
    );
}
#[test]
fn half_byte_rounding() {
    for opacity in [0.1, 0.3, 0.5, 0.7, 0.9, 0.02, 0.06] {
        let mut s = scene(opacity, 1.);
        Arc::make_mut(&mut s).canvas_color =
            PaintColor::new(210. / 255., 180. / 255., 140. / 255., 1.);
        Arc::make_mut(&mut s).fragments[2] = PaintFragment::solid_rect(
            PaintRect::new(2., 2., 40., 20.),
            PaintColor::new(0., 128. / 255., 128. / 255., 1.),
        );
        let mut old = (*s).clone();
        if let PaintFragment::PushLayer { opacity, .. } = &mut old.fragments[1] {
            *opacity = 0.25;
        }
        let layer =
            ViewportLayer::capture(&old, &s, validate_dimensions(s.surface).unwrap()).unwrap();
        check(&layer, &s);
    }
}

#[test]
fn fractional_backdrop_edges_keep_the_original_shape_coverage() {
    let mut s = PaintSnapshot::new(
        PaintViewport::new(127, 95, 1.),
        PaintColor::new(178. / 255., 137. / 255., 110. / 255., 1.),
    );
    for (x, y, w, h, r, g, b, a) in [
        (23., 82., 41.7, 10.4, 225., 38., 198., 34.),
        (23., 64., 42.7, 34.4, 92., 251., 131., 8.),
        (16., 65., 60.7, 34.4, 168., 96., 139., 179.),
    ] {
        s.push_fragment(PaintFragment::solid_rect(
            PaintRect::new(x, y, w, h),
            PaintColor::new(r / 255., g / 255., b / 255., a / 255.),
        ));
    }
    let frame = |a| {
        let mut snapshot = s.clone();
        snapshot
            .fragments
            .extend_from_slice(&scene(a, 1.).fragments[1..]);
        Arc::new(snapshot)
    };
    let current = frame(0.3);
    let layer = ViewportLayer::capture(
        &frame(0.6),
        &current,
        validate_dimensions(current.surface).unwrap(),
    )
    .unwrap();
    check(&layer, &current);
}

fn moving(x: f32, y: f32, scale: f32, alpha: Option<f32>) -> Arc<PaintSnapshot> {
    let mut s = scene(alpha.unwrap_or(1.), scale);
    let fragments = &mut Arc::make_mut(&mut s).fragments;
    fragments.truncate(if alpha.is_some() { 2 } else { 1 });
    for (left, top, red) in [(4., 4., 0.3), (12., 12., 0.8)] {
        let mut f = PaintFragment::solid_rect(
            PaintRect::new(left, top, 20., 16.),
            PaintColor::new(red, 0.2, 0.7, 1.),
        );
        let PaintFragment::Fill { transform, .. } = &mut f else {
            unreachable!()
        };
        *transform = PaintTransform2D::translation(x, y);
        fragments.push(f);
    }
    if alpha.is_some() {
        fragments.push(PaintFragment::PopLayer);
    }
    s
}

#[test]
fn integer_translations_reuse_the_same_foreground_at_multiple_scales() {
    for scale in [1., 1.25, 1.5, 2.] {
        for alpha in [None, Some(0.7)] {
            let mut current = moving(4., 8., scale, alpha);
            let layout = validate_dimensions(current.surface).unwrap();
            let mut layer =
                ViewportLayer::capture(&moving(0., 0., scale, alpha), &current, layout).unwrap();
            check(&layer, &current);
            let pixels = layer.foreground.image.data.data().as_ptr();
            for (x, y, a) in [
                (28., 20., 0.12),
                (-4., -4., 0.41),
                (0., 4., 0.54),
                (0., 0., 0.88),
            ] {
                let next = moving(x, y, scale, alpha.map(|_| a));
                assert!(layer.update(&next));
                assert_eq!(pixels, layer.foreground.image.data.data().as_ptr());
                check(&layer, &next);
                current = next;
            }
            for (x, y) in [(-8., 0.), (0., -8.), (36., 0.), (0., 24.), (0.1, 0.)] {
                assert!(!layer.update(&moving(x, y, scale, alpha)));
            }
            check(&layer, &current);
        }
    }
}

#[test]
fn moving_just_one_of_the_promoted_rectangles_invalidates_the_layer() {
    for alpha in [None, Some(0.5)] {
        let current = moving(4., 4., 1., alpha);
        let layout = validate_dimensions(current.surface).unwrap();
        let mut layer =
            ViewportLayer::capture(&moving(0., 0., 1., alpha), &current, layout).unwrap();
        let mut next = moving(8., 4., 1., alpha);
        let index = if alpha.is_some() { 2 } else { 1 };
        Arc::make_mut(&mut next).fragments[index] = current.fragments[index].clone();
        assert!(!layer.update(&next));
        check(&layer, &current);
    }
}
