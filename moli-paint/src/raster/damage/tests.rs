use super::*;
use crate::{
    RasterPixelFormat, raster_buffer_layout, raster_snapshot_into, raster_snapshot_rows_into,
};
use moli_layout::{
    PaintBlendMode, PaintBoxShadow, PaintBrush, PaintColor, PaintCompositeMode, PaintCornerRadii,
    PaintCornerRadius, PaintFilter, PaintImage, PaintImageSampling, PaintPoint, PaintRect,
    PaintShape, PaintTextDecoration, PaintTextDecorationStyle, PaintTransform2D, PaintViewport,
};
use std::sync::Arc;

const RED: PaintColor = PaintColor::new(1., 0., 0., 0.7);
const BLUE: PaintColor = PaintColor::new(0., 0., 1., 0.5);

fn frame() -> PaintSnapshot {
    PaintSnapshot::new(PaintViewport::new(64, 256, 1.), PaintColor::WHITE)
}

fn fill(y: f32, color: PaintColor) -> PaintFragment {
    PaintFragment::solid_rect(PaintRect::new(4., y, 32., 12.), color)
}

fn assert_repaint(old: &PaintSnapshot, new: &PaintSnapshot) -> Vec<Range<u32>> {
    let surface = new.surface;
    let layout =
        raster_buffer_layout(surface.css_width, surface.css_height, surface.device_scale).unwrap();
    let rows = repaint_ranges(old, new, layout);
    let mut actual = vec![0; layout.byte_len];
    let mut expected = actual.clone();
    let format = RasterPixelFormat::Bgra8;
    raster_snapshot_into(old, &mut actual, format).unwrap();
    raster_snapshot_into(new, &mut expected, format).unwrap();
    assert!(actual != expected, "the fixture must change visible pixels");
    crate::ViewportPlan::new(Some(old), new)
        .unwrap()
        .render_into(
            &mut crate::RasterCache::default(),
            &mut actual,
            format,
            None,
            std::iter::empty(),
        )
        .unwrap();
    let mismatch = actual
        .as_chunks::<4>()
        .0
        .iter()
        .zip(expected.as_chunks::<4>().0)
        .position(|(a, b)| a != b);
    assert_eq!(
        mismatch, None,
        "first mismatched BGRA pixel, damage {rows:?}"
    );
    rows
}

#[test]
fn moving_a_transformed_fill_repaints_both_extents_under_clips_and_occlusion() {
    let mut old = frame();
    old.viewport.device_pixel_ratio = 1.25;
    old.surface.device_scale = 1.5;
    old.push_fragment(PaintFragment::PushClip {
        shape: PaintShape::Rect(PaintRect::new(8., 0., 44., 256.)),
        transform: PaintTransform2D::IDENTITY,
    });
    old.push_fragment(PaintFragment::solid_rounded_rect(
        PaintRect::new(0., 0., 20., 12.),
        PaintCornerRadii::all(PaintCornerRadius::new(4., 4.)),
        RED,
        PaintTransform2D::new([1., 0.25, 0., 1., 4., 12.]),
    ));
    old.push_fragment(PaintFragment::solid_rect(
        PaintRect::new(12., 0., 6., 256.),
        PaintColor::BLACK,
    ));
    old.push_fragment(PaintFragment::PopLayer);
    let mut new = old.clone();
    new.fragments[1] = PaintFragment::solid_rect(PaintRect::new(4., 200., 26., 14.), BLUE);
    assert_eq!(assert_repaint(&old, &new), [16..46, 298..323]);
    assert_eq!(assert_repaint(&new, &old), [16..46, 298..323]);
}

#[test]
fn moving_shadows_repaint_the_old_and_new_masks() {
    for (inset, blur, spread) in [(false, 5.5, 2.), (true, 4., 3.), (false, 0., -1.)] {
        let mut old = PaintSnapshot::new(PaintViewport::new(64, 256, 1.25), PaintColor::WHITE);
        let shadow = |y| {
            PaintFragment::BoxShadow(PaintBoxShadow {
                rect: PaintRect::new(6., 2., 35., 17.),
                radii: PaintCornerRadii::all(PaintCornerRadius::new(5., 5.)),
                color: RED,
                offset: PaintPoint::new(3.5, -4.25),
                blur_radius: blur,
                spread_radius: spread,
                inset,
                transform: PaintTransform2D::new([1., 0.3, -0.1, 1., 5., y]),
            })
        };
        old.push_fragment(shadow(23.25));
        old.push_fragment(fill(121., BLUE));
        let mut new = old.clone();
        new.fragments[0] = shadow(201.75);
        let rows = assert_repaint(&old, &new);
        assert_eq!(rows.len(), 2);
        assert!(rows[0].end < 120 && rows[1].start > 200);
        assert_eq!(assert_repaint(&new, &old), rows);
        new.fragments.remove(0);
        assert_eq!(assert_repaint(&old, &new), rows[..1]);
        assert_eq!(assert_repaint(&new, &old), rows[..1]);
    }
}

#[test]
fn decoration_damage_includes_caps_and_thin_waves_after_scaling() {
    use PaintTextDecorationStyle::*;
    for (style, thickness) in [
        (Solid, 2.),
        (Double, 3.),
        (Dotted, 3.),
        (Dashed, 2.),
        (Wavy, 0.2),
        (Wavy, 4.),
    ] {
        let mut old = PaintSnapshot::new(PaintViewport::new(64, 256, 2.), PaintColor::WHITE);
        old.push_fragment(fill(150., BLUE));
        let mut new = old.clone();
        new.fragments.insert(
            0,
            PaintFragment::TextDecoration(PaintTextDecoration {
                x: 6.,
                y: 0.,
                width: 40.5,
                thickness,
                color: RED,
                style,
                transform: PaintTransform2D::new([1., -0.25, 0., 2., 0., 70.25]),
            }),
        );
        let rows = assert_repaint(&old, &new);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].start > 0 && rows[0].end < 220);
        assert_eq!(assert_repaint(&new, &old), rows);
    }
}

#[test]
fn empty_shadow_masks_and_invisible_decorations_do_not_dirty_the_viewport() {
    let old = frame();
    let mut new = old.clone();
    new.push_fragment(PaintFragment::BoxShadow(PaintBoxShadow {
        rect: PaintRect::new(10., 120., 0., 0.),
        radii: PaintCornerRadii::ZERO,
        color: RED,
        offset: PaintPoint::ZERO,
        blur_radius: 4.,
        spread_radius: 0.,
        inset: false,
        transform: PaintTransform2D::IDENTITY,
    }));
    new.push_fragment(PaintFragment::TextDecoration(PaintTextDecoration {
        x: 4.,
        y: 64.,
        width: 40.,
        thickness: 0.,
        color: BLUE,
        style: PaintTextDecorationStyle::Wavy,
        transform: PaintTransform2D::IDENTITY,
    }));
    for (before, after) in [(&old, &new), (&new, &old)] {
        let plan = crate::ViewportPlan::new(Some(before), after).unwrap();
        assert!(plan.repaint_rows().is_empty(), "{:?}", plan.repaint_rows());
    }
    assert_eq!(
        crate::raster_snapshot(&old).unwrap().rgba,
        crate::raster_snapshot(&new).unwrap().rgba
    );
}

#[test]
fn inserting_and_removing_fills_keeps_the_unchanged_suffix() {
    let mut old = frame();
    old.push_fragment(fill(116., BLUE));
    old.push_fragment(fill(184., RED));
    let mut new = old.clone();
    new.fragments.insert(0, fill(9., BLUE));
    new.fragments.insert(0, fill(-2., RED));
    assert_eq!(assert_repaint(&old, &new), vec_range(0..23));
    assert_eq!(assert_repaint(&new, &old), vec_range(0..23));
}

#[test]
fn nearby_and_repeated_edits_merge_without_filling_unaffected_gaps() {
    let old = frame();
    let mut new = frame();
    let layout = raster_buffer_layout(64., 256., 1.).unwrap();
    for _ in 0..256 {
        for y in [190., 82., 50., 81.] {
            new.push_fragment(fill(y, BLUE));
        }
    }
    assert_eq!(
        repaint_ranges(&old, &new, layout),
        [48..64, 79..96, 188..204],
    );
    new.push_fragment(fill(66., RED));
    assert_eq!(repaint_ranges(&old, &new, layout), [48..96, 188..204]);
}

#[test]
fn image_resource_changes_and_fill_colors_share_one_sorted_damage_set() {
    let mut old = frame();
    let pixel =
        |rgba: [u8; 4]| Arc::new(moli_image::RgbaImage::try_new(1, 1, rgba.to_vec()).unwrap());
    let image = old.add_image(pixel([255, 0, 0, 255]));
    old.push_fragment(fill(245., RED));
    old.push_fragment(fill(185., BLUE));
    old.push_fragment(fill(8., BLUE));
    old.push_fragment(PaintFragment::Image(PaintImage {
        image,
        destination: PaintRect::new(2., 84., 12., 26.),
        sampling: PaintImageSampling::Linear,
        transform: PaintTransform2D::IDENTITY,
    }));
    let mut new = old.clone();
    new.images[image.index()] = pixel([0, 255, 0, 255]).into();
    new.fragments[0] = fill(245., BLUE);
    new.fragments[2] = fill(8., RED);
    let layout = raster_buffer_layout(64., 256., 1.).unwrap();
    assert!(repaint_ranges(&old, &old, layout).is_empty());
    assert_eq!(assert_repaint(&old, &new), [6..22, 82..112, 243..256]);
    assert_eq!(raster_damage_rows(&old, &new, layout), 6..256);
}

#[test]
fn clip_changes_and_offscreen_inputs_to_filters_invalidate_the_whole_viewport() {
    let clip = PaintShape::Rect(PaintRect::new(0., 0., 64., 256.));
    let transform = PaintTransform2D::IDENTITY;
    let layout = raster_buffer_layout(64., 256., 1.).unwrap();
    let mut old = frame();
    old.push_fragment(PaintFragment::PushClip {
        shape: clip.clone(),
        transform,
    });
    old.push_fragment(fill(18., RED));
    old.push_fragment(PaintFragment::PopLayer);
    let mut new = old.clone();
    new.fragments[0] = PaintFragment::PushClip {
        shape: PaintShape::Rect(PaintRect::new(0., 0., 16., 256.)),
        transform,
    };
    assert_eq!(assert_repaint(&old, &new), vec_range(0..256));

    old.fragments[0] = PaintFragment::PushLayer {
        opacity: 1.,
        blend_mode: PaintBlendMode::Normal,
        composite: PaintCompositeMode::SrcOver,
        clip,
        transform,
        filters: Box::new([PaintFilter::Blur(8.)]),
    };
    old.fragments[1] = fill(-16., RED);
    new = old.clone();
    new.fragments[1] = fill(-16., BLUE);
    assert!(repaint_ranges(&old, &old, layout).is_empty());
    assert_eq!(raster_damage_rows(&old, &new, layout), 0..256);
}

fn vec_range(rows: Range<u32>) -> Vec<Range<u32>> {
    std::iter::once(rows).collect()
}

#[test]
fn many_separated_fills_bound_replays_and_leave_large_gaps_alone() {
    let old = PaintSnapshot::new(PaintViewport::new(64, 1024, 1.), PaintColor::WHITE);
    let mut new = old.clone();
    for i in (0..32).rev() {
        let y = i * 20 + if i >= 16 { 350 } else { 0 };
        new.push_fragment(fill(y as f32, RED));
    }
    let ranges = assert_repaint(&old, &new);
    assert_eq!(ranges.len(), MAX_RUNS);
    assert!(ranges.iter().all(|rows| !rows.contains(&500)));
}

#[test]
fn sheared_edges_use_the_same_device_coordinates_as_full_rendering() {
    let old = PaintSnapshot::new(PaintViewport::new(96, 600, 1.), PaintColor::WHITE);
    let mut new = old.clone();
    new.push_fragment(PaintFragment::Fill {
        shape: PaintShape::Rect(PaintRect::new(0., 0., 17.33, 23.)),
        brush: PaintBrush::Solid(PaintColor::BLACK),
        fill_rule: moli_layout::PaintFillRule::NonZero,
        transform: PaintTransform2D::new([1., 1., 0., 1., 4., 300.]),
    });
    let damage = assert_repaint(&old, &new);
    assert_eq!(damage.len(), 1);
    assert_eq!(damage[0], 298..343);
    let layout = raster_buffer_layout(96., 600., 1.).unwrap();
    let mut expected = vec![0; layout.byte_len];
    let mut actual = vec![0; layout.byte_len];
    raster_snapshot_into(&old, &mut actual, RasterPixelFormat::Bgra8).unwrap();
    raster_snapshot_into(&new, &mut expected, RasterPixelFormat::Bgra8).unwrap();
    raster_snapshot_rows_into(&new, &mut actual, RasterPixelFormat::Bgra8, 256..512).unwrap();
    assert!(actual == expected);
}

fn group(opacity: f32) -> PaintFragment {
    PaintFragment::PushLayer {
        opacity,
        blend_mode: PaintBlendMode::Normal,
        composite: PaintCompositeMode::SrcOver,
        clip: PaintShape::Rect(PaintRect::new(0., 0., 64., 256.)),
        transform: PaintTransform2D::IDENTITY,
        filters: Box::default(),
    }
}

#[test]
fn opacity_covers_shadow_ink_beyond_the_element_and_wavy_underlines() {
    let mut old = frame();
    old.push_fragment(group(0.2));
    old.push_fragment(PaintFragment::BoxShadow(moli_layout::PaintBoxShadow {
        rect: PaintRect::new(8., 46., 24., 20.),
        radii: PaintCornerRadii::ZERO,
        color: RED,
        offset: moli_layout::PaintPoint::new(2., 3.),
        blur_radius: 8.,
        spread_radius: 2.,
        inset: false,
        transform: PaintTransform2D::IDENTITY,
    }));
    old.push_fragment(PaintFragment::TextDecoration(
        moli_layout::PaintTextDecoration {
            x: 12.,
            y: 180.,
            width: 32.,
            thickness: 1.5,
            color: BLUE,
            style: moli_layout::PaintTextDecorationStyle::Wavy,
            transform: PaintTransform2D::IDENTITY,
        },
    ));
    old.push_fragment(PaintFragment::PopLayer);
    let mut new = old.clone();
    new.fragments[0] = group(0.8);
    let ranges = assert_repaint(&old, &new);
    assert_eq!(ranges.len(), 2);
    assert!(ranges[0].start < 46 && ranges[0].end > 66);
    assert!(ranges[1].contains(&180));
}

#[test]
fn shared_glyph_positions_do_not_hide_brush_edits_or_writes_inside_a_clip() {
    let mut old = frame();
    let run = crate::raster::tests::ahem_run(&mut old, None, 0.);
    old.push_fragment(PaintFragment::push_clip(PaintRect::new(1., 16., 59., 21.)));
    old.push_fragment(PaintFragment::GlyphRun(run));
    old.push_fragment(PaintFragment::PopLayer);
    let mut new = old.clone();
    let PaintFragment::GlyphRun(changed) = &mut new.fragments[1] else {
        unreachable!()
    };
    changed.color = RED;
    assert_eq!(assert_repaint(&old, &new), vec_range(14..39));
    let PaintFragment::GlyphRun(changed) = &mut new.fragments[1] else {
        unreachable!()
    };
    changed.color = PaintColor::BLACK;
    changed.glyphs[0].x -= 10.;
    assert_eq!(assert_repaint(&old, &new), vec_range(14..39));
    for frame in [&mut old, &mut new] {
        frame.fragments.remove(0);
        frame.fragments.pop();
    }
    assert_eq!(assert_repaint(&old, &new), vec_range(0..256));
}

#[test]
fn moving_a_border_and_an_image_tracks_both_snapped_extents() {
    let mut old = frame();
    old.surface.device_scale = 1.5;
    old.viewport.device_pixel_ratio = 1.25;
    let border = |y| {
        PaintFragment::border(
            PaintRect::new(4., y, 36., 8.),
            moli_layout::PaintEdgeSizes::new(2., 2., 2., 2.),
            moli_layout::PaintBorderColors::all(RED),
        )
    };
    let image = old.add_image(Arc::new(
        moli_image::RgbaImage::try_new(1, 1, vec![0, 0, 255, 255]).unwrap(),
    ));
    let draw = |y| {
        PaintFragment::Image(PaintImage {
            image,
            destination: PaintRect::new(3., y, 12., 16.),
            sampling: PaintImageSampling::Linear,
            transform: PaintTransform2D::IDENTITY,
        })
    };
    old.push_fragment(border(8.1));
    old.push_fragment(draw(84.1));
    let mut new = old.clone();
    new.fragments[0] = border(156.1);
    new.fragments[1] = draw(228.1);
    let ranges = assert_repaint(&old, &new);
    assert_eq!(ranges.len(), 4);
    assert_eq!(assert_repaint(&new, &old), ranges);
}

#[test]
fn edits_on_both_sides_of_unchanged_text_keep_the_text_out_of_damage() {
    let mut old = frame();
    let run = crate::raster::tests::ahem_run(&mut old, None, 0.);
    old.push_fragment(fill(160., BLUE));
    old.push_fragment(PaintFragment::GlyphRun(run));
    old.push_fragment(fill(204., BLUE));
    let mut new = old.clone();
    new.fragments.insert(0, fill(12., RED));
    new.fragments[3] = fill(204., RED);
    for _ in 0..2 {
        assert_eq!(assert_repaint(&old, &new), [10..26, 202..218]);
        assert_eq!(assert_repaint(&new, &old), [10..26, 202..218]);
        new.fragments.pop();
    }
}

#[test]
fn nested_opacity_groups_move_behind_later_siblings_without_painting_the_gap() {
    for scale in [1., 1.25, 2.] {
        let scene = |opacity, y| {
            let mut s = PaintSnapshot::new(PaintViewport::new(64, 256, scale), BLUE);
            s.push_fragment(fill(14., BLUE));
            s.push_fragment(group(opacity));
            s.push_fragment(PaintFragment::push_clip(PaintRect::new(1., 9., 40., 50.)));
            s.push_fragment(group(0.7));
            s.push_fragment(fill(y, RED));
            s.push_fragment(fill(25.25, BLUE));
            s.push_fragment(PaintFragment::PopLayer);
            s.push_fragment(PaintFragment::PopLayer);
            s.push_fragment(PaintFragment::PopLayer);
            s.push_fragment(fill(17., RED));
            s.push_fragment(fill(125., BLUE));
            s.push_fragment(group(1. - opacity));
            s.push_fragment(fill(222., RED));
            s.push_fragment(PaintFragment::PopLayer);
            s.push_fragment(fill(228., BLUE));
            s
        };
        let old = scene(0.25, 14.5);
        let new = scene(0.92, 29.5);
        for rows in [assert_repaint(&old, &new), assert_repaint(&new, &old)] {
            assert_eq!(rows.len(), 2);
            assert!(rows[0].end < (60. * scale) as u32);
            assert!(rows[1].start > (200. * scale) as u32);
        }
    }
}

#[test]
fn a_moved_group_repairs_both_positions_and_coincident_image_changes() {
    let scene = |y, color: [u8; 4]| {
        let mut s = frame();
        let id = s.add_image(Arc::new(
            moli_image::RgbaImage::try_new(1, 1, color.to_vec()).unwrap(),
        ));
        s.push_fragment(group(0.75));
        s.push_fragment(PaintFragment::solid_rounded_rect(
            PaintRect::new(0., 0., 32., 12.),
            PaintCornerRadii::all(PaintCornerRadius::new(4., 4.)),
            RED,
            PaintTransform2D::translation(4., y),
        ));
        s.push_fragment(PaintFragment::PopLayer);
        s.push_fragment(PaintFragment::Image(PaintImage {
            image: id,
            destination: PaintRect::new(10., 116., 30., 20.),
            sampling: PaintImageSampling::Nearest,
            transform: PaintTransform2D::IDENTITY,
        }));
        s.push_fragment(fill(232., BLUE));
        s
    };
    let old = scene(12., [0, 30, 170, 255]);
    let new = scene(220., [220, 120, 0, 128]);
    assert_eq!(assert_repaint(&old, &new), [10..26, 114..138, 218..234]);
}

#[test]
fn changed_mask_and_unbalanced_scopes_do_not_return_partial_plans() {
    let mut old = frame();
    old.push_fragment(group(0.25));
    old.push_fragment(fill(16., BLUE));
    old.push_fragment(PaintFragment::PopLayer);
    let mut new = old.clone();
    let PaintFragment::PushLayer { composite, .. } = &mut new.fragments[0] else {
        unreachable!()
    };
    *composite = PaintCompositeMode::DestIn;
    let plan = crate::ViewportPlan::new(Some(&old), &new).unwrap();
    assert_eq!(plan.repaint_rows(), vec_range(0..256));
    new.fragments.pop();
    assert!(crate::ViewportPlan::new(Some(&old), &new).is_err());
}

#[test]
fn stale_bands_only_copy_rows_outside_the_aligned_repaint() {
    let old = frame();
    let mut new = old.clone();
    new.push_fragment(fill(14.5, RED));
    new.push_fragment(fill(198., RED));
    let plan = crate::ViewportPlan::new(Some(&old), &new).unwrap();
    assert_eq!(plan.repaint_rows(), &[12..32, 196..212]);
    let layout = plan.layout();
    let mut output = vec![0; layout.byte_len];
    let source = vec![0x5a; layout.byte_len];
    let format = RasterPixelFormat::Bgra8;
    let mut expected = vec![0; layout.byte_len];
    raster_snapshot_into(&new, &mut expected, format).unwrap();
    let (rendered, copied) = plan
        .render_into(
            &mut crate::RasterCache::default(),
            &mut output,
            format,
            Some(&source),
            [0..40, 200..220].into_iter(),
        )
        .unwrap();
    assert_eq!((rendered, copied), (36, 28));
    for (y, row) in output.chunks_exact(layout.width as usize * 4).enumerate() {
        if matches!(y, 12..32 | 196..212) {
            let offset = y * row.len();
            assert_eq!(row, &expected[offset..offset + row.len()]);
        } else {
            let keep = matches!(y, 0..12 | 32..40 | 212..220);
            assert!(row.iter().all(|&v| v == if keep { 0x5a } else { 0 }));
        }
    }
}

#[test]
fn a_retained_buffer_accumulates_only_missed_device_rows() {
    let mut previous = frame();
    let format = RasterPixelFormat::Bgra8;
    let layout = crate::ViewportPlan::new(None, &previous).unwrap().layout();
    let mut missing = Damage::full(layout);
    let mut pinned = vec![0; layout.byte_len];
    raster_snapshot_into(&previous, &mut pinned, format).unwrap();
    missing.clear();
    // All edits are within one texture band. Let this buffer fall behind
    // far enough that its bounded union has to cover some clean gaps.
    for y in [14., 198., 164., 86., 128., 48.] {
        let mut next = previous.clone();
        next.push_fragment(fill(y, RED));
        let plan = crate::ViewportPlan::new(Some(&previous), &next).unwrap();
        missing.accumulate(&plan);
        assert!(missing.rows.len() <= MAX_RUNS);
        if y == 14. {
            assert_eq!(plan.repair_cost(&missing), 0);
        } else if y == 198. {
            assert_eq!(missing.rows, [12..28, 196..212]);
        }
        previous = next;
    }
    let mut next = previous.clone();
    next.push_fragment(fill(198., BLUE));
    let plan = crate::ViewportPlan::new(Some(&previous), &next).unwrap();
    let mut source = vec![0; layout.byte_len];
    let mut expected = source.clone();
    raster_snapshot_into(&previous, &mut source, format).unwrap();
    raster_snapshot_into(&next, &mut expected, format).unwrap();
    let (drawn, copied) = plan
        .render_into(
            &mut crate::RasterCache::default(),
            &mut pinned,
            format,
            Some(&source),
            missing.rows(),
        )
        .unwrap();
    assert_eq!(copied, plan.repair_cost(&missing));
    assert!(copied > 0 && copied + drawn < layout.height);
    assert!(pinned == expected);
}
