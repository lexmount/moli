use super::*;
use crate::taffy_tree::{compute_full_numeric_layout, prepare_world_layout};
use crate::{LayoutBoxId, PaintViewport};

#[derive(Clone, Copy, Debug)]
enum Case {
    Fixed,
    AutoHeight,
    PercentageHeight,
    PercentageMinWidth,
    PercentagePadding,
    SharedFloat,
}

fn cold(width: f32, height: f32, case: Case, larger_leaf: bool) -> LayoutWorld<u8> {
    let mut parent = Style::default();
    parent.size.width = Dimension::length(width);
    if matches!(case, Case::PercentageHeight) {
        parent.size.height = Dimension::length(height);
    }
    let mut world = LayoutWorld::new(synthetic_block_box(0, parent), false);
    world.inline_numeric_reuse = Some(Box::new(crate::inline::InlineNumericReuse::new()));
    let mut style = Style::default();
    style.size.width = Dimension::length(80.0);
    style.size.height = match case {
        Case::AutoHeight | Case::PercentageMinWidth => Dimension::auto(),
        Case::PercentageHeight => Dimension::percent(0.5),
        _ => Dimension::length(72.0),
    };
    style.margin.left = LengthPercentageAuto::auto();
    if matches!(case, Case::PercentageMinWidth) {
        style.min_size.width = LengthPercentageAuto::percent(0.5);
    }
    if matches!(case, Case::PercentagePadding) {
        style.padding.left = taffy::LengthPercentage::percent(0.1);
    }
    let block = world.allocate(synthetic_block_box(1, style));
    world.replace_children(world.root(), vec![block]).unwrap();
    let children = (2..102)
        .map(|source| {
            let mut style = Style::default();
            style.size.width = Dimension::percent(0.5);
            style.size.height = Dimension::length(1.0);
            if source == 2 && larger_leaf {
                style.size.width = Dimension::percent(0.75);
                style.size.height = Dimension::length(6.0);
            }
            if source == 2 && matches!(case, Case::SharedFloat) {
                style.float = taffy::Float::Left;
            }
            if source == 101 && matches!(case, Case::AutoHeight) {
                style.margin.bottom = LengthPercentageAuto::length(12.5);
            }
            world.allocate(synthetic_block_box(source, style))
        })
        .collect();
    world.replace_children(block, children).unwrap();
    solve(&mut world, &[]);
    world
}

fn solve(world: &mut LayoutWorld<u8>, dirty: &[LayoutBoxId]) {
    let viewport = PaintViewport::new(320, 180, 1.0);
    let prepared = prepare_world_layout(world, viewport, !dirty.is_empty()).unwrap();
    if !dirty.is_empty() {
        world.track_retained_cache_reads();
        prepared.invalidate_cached_layout_paths(world, dirty);
    }
    compute_full_numeric_layout(world, viewport);
}

#[test]
fn parent_width_reuses_one_block_instead_of_querying_descendants() {
    for case in [
        Case::Fixed,
        Case::AutoHeight,
        Case::PercentageHeight,
        Case::PercentageMinWidth,
        Case::PercentagePadding,
        Case::SharedFloat,
    ] {
        let mut world = cold(160.0, 120.0, case, false);
        let root = world.root();
        let block = world.boxes[root].children[0];
        let first = world.boxes[block].children[0];
        let mut larger_leaf = false;
        for (width, change_leaf) in [(240.0, false), (110.0, true), (190.125, false)] {
            larger_leaf |= change_leaf;
            let expected = cold(width, 120.0, case, larger_leaf);
            world.boxes[root].style = expected.boxes[root].style.clone();
            let mut dirty = vec![root];
            if change_leaf {
                world.boxes[first].style = expected.boxes[first].style.clone();
                dirty.push(first);
            }
            solve(&mut world, &dirty);
            let reused = matches!(
                case,
                Case::Fixed | Case::AutoHeight | Case::PercentageHeight
            ) && !change_leaf;
            assert_eq!(
                world.retained_final_layout_hit(block),
                reused,
                "{case:?} at {width}"
            );
            let hits = world.finish_retained_cache_reads();
            if reused {
                assert_eq!(hits, 1);
            }
            for (actual, cold) in world.boxes.values().zip(expected.boxes.values()) {
                assert_eq!(actual.unrounded_layout, cold.unrounded_layout);
                assert_eq!(actual.final_layout, cold.final_layout);
            }
        }
    }
}

#[test]
fn parent_height_still_resolves_percentage_height_on_a_fixed_width_block() {
    let mut world = cold(160.0, 120.0, Case::PercentageHeight, false);
    let root = world.root();
    let block = world.boxes[root].children[0];
    let expected = cold(240.0, 150.0, Case::PercentageHeight, false);
    world.boxes[root].style = expected.boxes[root].style.clone();
    solve(&mut world, &[root]);
    assert!(!world.retained_final_layout_hit(block));
    assert_eq!(world.boxes[block].unrounded_layout.size.height, 75.0);
    assert_eq!(
        world.boxes[block].final_layout,
        expected.boxes[block].final_layout
    );
}
