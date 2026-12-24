use super::*;
use crate::{RasterCache, RasterPixelFormat, raster_buffer_layout, raster_snapshot_into};
use moli_layout::{PaintCornerRadii, PaintCornerRadius, PaintRect, PaintViewport};

const INK: PaintColor = PaintColor::new(0.5, 0.1, 0.2, 1.);

fn list(y: f32, dpr: f32) -> PaintSnapshot {
    let mut frame = PaintSnapshot::new(PaintViewport::new(92, 260, dpr), PaintColor::WHITE);
    frame.viewport_scroll.y = y;
    for i in 0..40 {
        let top = 20. * i as f32 - y;
        // Simulate projection culling at each viewport. The visible command
        // count need not agree and the last row can be only partly exposed.
        if top + 24. > 0. && top < 260. {
            let color = if i % 2 == 0 { INK } else { PaintColor::BLACK };
            frame.push_fragment(PaintFragment::solid_rect(
                PaintRect::new(4., top, 80., 24.),
                color,
            ));
        }
    }
    frame
}

fn assert_scroll(old: &PaintSnapshot, new: &PaintSnapshot) -> RasterScroll {
    let surface = new.surface;
    let layout =
        raster_buffer_layout(surface.css_width, surface.css_height, surface.device_scale).unwrap();
    let plan = raster_scroll(old, new, layout).unwrap();
    let mut actual = vec![0; layout.byte_len];
    let mut expected = actual.clone();
    let format = RasterPixelFormat::Bgra8;
    raster_snapshot_into(old, &mut actual, format).unwrap();
    raster_snapshot_into(new, &mut expected, format).unwrap();
    assert!(actual != expected);
    let stride = layout.width as usize * 4;
    actual.copy_within(
        plan.source.start as usize * stride..plan.source.end as usize * stride,
        plan.destination as usize * stride,
    );
    let (_, rendered) = RasterCache::default()
        .raster_ranges_into(new, &mut actual, format, &plan.damage)
        .unwrap();
    assert!(rendered < layout.height);
    let diff = actual.iter().zip(&expected).position(|(a, b)| a != b);
    assert_eq!(diff, None, "{plan:?}");
    plan
}

#[test]
fn both_scroll_directions_replay_only_the_new_strip_after_culling() {
    for (dpr, delta) in [(1., 1.), (1., 23.), (1.25, 12.), (2., 17.5)] {
        let old = list(0., dpr);
        let new = list(delta, dpr);
        let height = (260. * dpr) as u32;
        let exposed = (delta * dpr) as u32;
        let down = assert_scroll(&old, &new);
        assert_eq!(down.source, exposed..height);
        assert_eq!(down.destination, 0);
        assert_eq!(down.damage.len(), 1);
        assert_eq!(down.damage[0], height - exposed..height);
        let up = assert_scroll(&new, &old);
        assert_eq!(up.source, 0..height - exposed);
        assert_eq!(up.destination, exposed);
        assert_eq!(up.damage.len(), 1);
        assert_eq!(up.damage[0], 0..exposed);
    }
}

#[test]
fn stationary_header_overlay_and_moving_thumb_repaint_copied_and_current_rows() {
    let mut old = list(0., 1.);
    let mut new = list(7., 1.);
    for (frame, top) in [(&mut old, 37.), (&mut new, 55.)] {
        frame.push_fragment(PaintFragment::solid_rect(
            PaintRect::new(0., 0., 92., 14.),
            INK,
        ));
        frame.push_fragment(PaintFragment::solid_rect(
            PaintRect::new(80., 0., 12., 260.),
            INK,
        ));
        frame.push_fragment(PaintFragment::solid_rounded_rect(
            PaintRect::new(81., top, 8., 24.),
            PaintCornerRadii::all(PaintCornerRadius::new(4., 4.)),
            PaintColor::BLACK,
            PaintTransform2D::IDENTITY,
        ));
    }
    let down = assert_scroll(&old, &new);
    assert_eq!(down.damage, [0..16, 28..81, 253..260]);
    assert_scroll(&new, &old);
}

#[test]
fn fixed_overlay_can_leave_the_copied_overlap_in_either_direction() {
    let mut old = list(0., 1.);
    let mut new = list(32., 1.);
    for frame in [&mut old, &mut new] {
        for y in [4., 16.] {
            frame.push_fragment(PaintFragment::solid_rect(
                PaintRect::new(2., y, 16., 8.),
                PaintColor::BLACK,
            ));
        }
    }
    // The copied rows have no overlay on the way down. On the way up,
    // remove both copied imprints below the newly exposed strip.
    assert_eq!(assert_scroll(&old, &new).damage, [2..26, 228..260]);
    assert_eq!(assert_scroll(&new, &old).damage, [0..32, 34..58]);
}

#[test]
fn fractional_scroll_and_nonlocal_or_unverified_commands_do_not_reuse_pixels() {
    let layout = raster_buffer_layout(92., 260., 1.).unwrap();
    let old = list(0., 1.);
    for y in [0., 0.5, 220., 260., 300.] {
        assert!(raster_scroll(&old, &list(y, 1.), layout).is_none());
    }
    let mut new = list(5., 1.);
    new.viewport_scroll.x = 1.;
    assert!(raster_scroll(&old, &new, layout).is_none());
    for fragment in [
        PaintFragment::push_clip(PaintRect::new(0., 0., 30., 128.)),
        PaintFragment::Backdrop {
            filters: Box::new([moli_layout::PaintFilter::Blur(3.)]),
            clip: PaintShape::Rect(PaintRect::new(0., 0., 20., 20.)),
            transform: PaintTransform2D::IDENTITY,
            ancestor_layers: 0,
        },
        PaintFragment::solid_rect(PaintRect::new(0., 0.5, 10., 12.), INK),
        PaintFragment::solid_rounded_rect(
            PaintRect::new(0., 0., 10., 12.),
            PaintCornerRadii::ZERO,
            INK,
            PaintTransform2D::scale(2., 2.),
        ),
    ] {
        let mut unsafe_frame = list(5., 1.);
        unsafe_frame.push_fragment(fragment);
        assert!(raster_scroll(&old, &unsafe_frame, layout).is_none());
        assert!(raster_scroll(&unsafe_frame, &old, layout).is_none());
    }
}

#[test]
fn translucent_rectangles_replay_despite_integer_scroll_across_tile_edges() {
    let frame = |y| {
        let mut frame = PaintSnapshot::new(
            PaintViewport::new(92, 260, 1.),
            PaintColor::new(135. / 255., 176. / 255., 221. / 255., 1.),
        );
        frame.viewport_scroll.y = y;
        frame.push_fragment(PaintFragment::solid_rounded_rect(
            PaintRect::new(-27., 245., 72., 54.),
            PaintCornerRadii::ZERO,
            PaintColor::new(247. / 255., 157. / 255., 39. / 255., 116. / 255.),
            PaintTransform2D::translation(10., -y),
        ));
        frame
    };
    let old = frame(0.);
    let new = frame(3.);
    for plan in [assert_scroll(&old, &new), assert_scroll(&new, &old)] {
        assert!(plan.damage.iter().any(|rows| rows.contains(&247)));
    }
}
