use super::*;
use crate::{LayoutBox, LayoutBoxKind, LayoutScrollbarAxis, PaintColor, ResolvedLayoutStyle};

const VIEWPORT: LayoutViewport = LayoutViewport::new(100, 100, 1.25);

fn block(parent: Option<LayoutBoxId>, width: f32, height: f32) -> LayoutBox<u32> {
    let mut item = LayoutWorld::new_box(
        None,
        None,
        None,
        String::new(),
        None,
        None,
        None,
        LayoutBoxKind::PrincipalBlock,
        ResolvedLayoutStyle::synthetic(
            LayoutDisplay::Block,
            taffy::Style::default(),
            PaintColor::TRANSPARENT,
        ),
        None,
    );
    item.layout_parent = parent;
    item.final_layout.size = taffy::Size { width, height };
    item
}

fn world() -> LayoutWorld<u32> {
    LayoutWorld::new(block(None, 100., 100.), false)
}

fn check_cold(world: &LayoutWorld<u32>, results: &LayoutResults) {
    let cold = LayoutResults::new(world, VIEWPORT);
    assert_eq!(cold.len(), results.len());
    for (id, expected) in &cold.boxes {
        let actual = &results.boxes[id];
        assert_eq!(actual.parent, expected.parent);
        assert_eq!(
            actual.scrollable_overflow, expected.scrollable_overflow,
            "{id:?}"
        );
        if let Some(parent) = actual.parent {
            assert!(results.boxes[parent].rank > actual.rank);
            assert_eq!(actual.contribution, expected.contribution);
        }
        for reversed in [true, false] {
            let axes = taffy::Point {
                x: reversed,
                y: !reversed,
            };
            assert_eq!(results.scroll_size(id, axes), cold.scroll_size(id, axes));
        }
    }
}

#[test]
fn equal_contributions_stop_before_walking_the_ancestor_chain() {
    let mut world = world();
    let mut parent = world.root();
    for _ in 0..100 {
        parent = world.allocate(block(Some(parent), 90., 90.));
    }
    let leaf = world.allocate(block(Some(parent), 10., 10.));
    let mut results = LayoutResults::new(&world, VIEWPORT);

    results.invalidate(leaf);
    assert_eq!(results.refresh(&world, VIEWPORT, &[leaf, leaf]), [leaf]);
    assert_eq!(results.metrics.resolved_boxes, 1);
    assert_eq!(results.metrics.parent_edges, 1);
    assert_eq!(results.metrics.stopped_edges, 1);

    // The child's parent-space bounds change, but fit inside the parent's scrollport.
    world.boxes[leaf].final_layout.location.x = 12.25;
    assert_eq!(results.refresh(&world, VIEWPORT, &[leaf]), [leaf]);
    assert_eq!(results.metrics.resolved_boxes, 2);
    assert_eq!(results.metrics.parent_edges, 2);
    assert_eq!(results.metrics.stopped_edges, 1);
    check_cold(&world, &results);

    // A second invalidation must survive the first branch's early stop.
    let root = world.root();
    world.boxes[root].final_layout.size.width = 125.;
    let changed = results.refresh(&world, VIEWPORT, &[leaf, root]);
    assert!(changed.contains(&root));
    assert!(changed.contains(&leaf));
    assert_eq!(results.metrics.resolved_boxes, 2);
    check_cold(&world, &results);
}

#[test]
fn single_axis_clip_and_scrollbar_changes_keep_local_overflow_current() {
    use LayoutOverflowMode::{Auto, Clip, Visible};
    let mut world = world();
    let root = world.root();
    let panel = world.allocate(block(Some(root), 80., 70.));
    let child = world.allocate(block(Some(panel), 40., 10.));
    world.boxes[panel]
        .style
        .prepare_element_overflow([Clip, Visible]);
    let mut results = LayoutResults::new(&world, VIEWPORT);

    world.boxes[child].final_layout.size.width = 280.;
    let changed = results.refresh(&world, VIEWPORT, &[child]);
    assert_eq!(changed, [child, panel]);
    assert_eq!(results.metrics.stopped_edges, 1);
    assert_eq!(results.boxes[panel].scrollable_overflow.width, 280.);
    check_cold(&world, &results);

    world.boxes[child].final_layout.size.height = 200.;
    assert!(results.refresh(&world, VIEWPORT, &[child]).contains(&root));
    assert_eq!(results.boxes[root].scrollable_overflow.height, 200.);
    check_cold(&world, &results);

    world.boxes[panel]
        .style
        .prepare_element_overflow([Auto, Auto]);
    world.boxes[panel].final_layout.padding.right = 5.;
    results.refresh(&world, VIEWPORT, &[panel]);
    assert!(world.establishes_scroll_container(panel));
    assert_eq!(results.boxes[panel].scrollable_overflow.width, 285.);
    check_cold(&world, &results);
    for (width, expected_bar) in [(60., false), (120., true), (74., false)] {
        world.boxes[child].final_layout.size.width = width;
        results.refresh(&world, VIEWPORT, &[child]);
        let (geometry, _) = results.geometry_and_overflow(panel);
        let overflow = results.scroll_size(panel, taffy::Point { x: false, y: false });
        assert_eq!(
            world.boxes[panel].style.has_scrollbar(
                LayoutScrollbarAxis::Horizontal,
                overflow.width > geometry.local_scrollport.width
            ),
            expected_bar
        );
        assert_eq!(results.metrics.stopped_edges, 1);
        check_cold(&world, &results);
    }
}

#[test]
fn wide_parent_batches_shrinking_extrema_and_reuses_the_other_children() {
    for count in [64, 65, 129] {
        let mut world = world();
        let panel = world.allocate(block(Some(world.root()), 80., 72.));
        let ids: Vec<_> = (0..count)
            .map(|i| world.allocate(block(Some(panel), 100. + i as f32, 1.)))
            .collect();
        let mut results = LayoutResults::new(&world, VIEWPORT);
        results.refresh(&world, VIEWPORT, &[panel]);
        assert_eq!(results.metrics.wide_child_visits, count);
        let first = ids[count - 1];
        let second = ids[count - 2];
        let third = ids[count - 3];
        results.refresh(&world, VIEWPORT, &[first]);
        assert_eq!(results.metrics.wide_child_visits, 1);
        assert_eq!(results.metrics.resolved_boxes, 1);

        world.boxes[first].final_layout.size.width = 10.;
        world.boxes[second].final_layout.size.width = 15.;
        results.refresh(&world, VIEWPORT, &[second, first, second]);
        // In a non-power-of-two tree the shallow leaf can be the
        // sibling of the final pair. Each update reads at most two peers.
        let visits_per_edge = if count == 64 { 2 } else { 3 };
        // The smaller of the two changed extrema is processed first.
        // Its sibling still owns the maximum, so its first union is stable.
        assert_eq!(results.metrics.wide_child_visits, 2 + visits_per_edge);
        assert_eq!(results.metrics.resolved_boxes, 4);
        assert_eq!(
            results.boxes[panel].scrollable_overflow.width,
            world.boxes[third].final_layout.size.width
        );
        check_cold(&world, &results);

        world.boxes[panel].final_layout.location.x = 34.375;
        results.refresh(&world, VIEWPORT, &[panel]);
        assert_eq!(results.metrics.wide_child_visits, 0);
        check_cold(&world, &results);

        world.boxes[first].style = world.boxes[first]
            .style
            .clone()
            .with_2d_transform(LayoutTransform2D::translation(431., -14.25));
        results.refresh(&world, VIEWPORT, &[first]);
        assert_eq!(results.metrics.wide_child_visits, visits_per_edge);
        check_cold(&world, &results);

        world.boxes[panel].style = ResolvedLayoutStyle::synthetic(
            LayoutDisplay::Grid,
            taffy::Style::default(),
            PaintColor::TRANSPARENT,
        );
        world.boxes[third].final_layout.location.x = 392.;
        results.refresh(&world, VIEWPORT, &[third, panel]);
        assert_eq!(results.metrics.wide_child_visits, count);
        check_cold(&world, &results);
    }
}

#[test]
fn dense_growth_bounds_tree_repairs_and_preserves_early_and_late_extrema() {
    let mut world = world();
    let panel = world.allocate(block(Some(world.root()), 80., 72.));
    let count = 129;
    let ids: Vec<_> = (0..count)
        .map(|_| world.allocate(block(Some(panel), 10., 1.)))
        .collect();
    let mut results = LayoutResults::new(&world, VIEWPORT);
    results.refresh(&world, VIEWPORT, &[panel]);
    for (direct, base) in [(false, 200.), (true, 400.)] {
        // Each new maximum would otherwise need a full leaf-to-root walk.
        // The first child owns the opposite extreme before the budget trips.
        for (i, &id) in ids.iter().enumerate() {
            world.boxes[id].final_layout.size.width = base + i as f32;
        }
        world.boxes[ids[0]].final_layout.location.x = -base;
        if direct {
            results.invalidate(panel);
        }
        results.refresh(&world, VIEWPORT, &ids);
        assert_eq!(results.metrics.wide_rebuilds, 1);
        assert_eq!(results.metrics.wide_merges, count);
        assert!(results.metrics.wide_child_visits <= 3 * count);
        check_cold(&world, &results);
        results.refresh(&world, VIEWPORT, &[ids[0]]);
        assert_eq!(results.metrics.wide_child_visits, 1);
        assert_eq!(results.metrics.wide_rebuilds, 0);
    }
}

#[test]
fn a_batch_of_relinks_bounds_rank_repairs_even_when_the_chain_grows_top_down() {
    let mut world = world();
    let root = world.root();
    for _ in 0..128 {
        world.allocate(block(Some(root), 80., 10.));
    }
    let mut results = LayoutResults::new(&world, VIEWPORT);
    results
        .dirty
        .extend(world.boxes.keys().filter(|&id| id != root));
    // Arrange the new edges in the actual repair order. Without a budget,
    // every additional child raises every ancestor of the growing chain.
    let mut parent = root;
    for &id in &results.dirty {
        world.boxes[id].layout_parent = Some(parent);
        parent = id;
    }
    world.boxes[parent].final_layout.size.width = 350.;
    results.refresh(&world, VIEWPORT, &[]);
    assert_eq!(results.metrics.rank_rebuilds, 1);
    assert!(results.metrics.rank_checks <= 2 * world.len());
    assert_eq!(results.metrics.resolved_boxes, world.len());
    check_cold(&world, &results);
    results.refresh(&world, VIEWPORT, &[parent]);
    assert_eq!(results.metrics.rank_checks, 0);
    assert_eq!(results.metrics.resolved_boxes, 1);
}

#[test]
fn reparenting_checks_both_sides_and_replacement_uses_the_new_generation() {
    let mut world = world();
    let root = world.root();
    let left = world.allocate(block(Some(root), 50., 80.));
    let right = world.allocate(block(Some(root), 60., 80.));
    let group = world.allocate(block(Some(left), 40., 10.));
    let leaf = world.allocate(block(Some(group), 160., 10.));
    world.boxes[right].final_layout.location.x = 300.;
    let mut results = LayoutResults::new(&world, VIEWPORT);

    world.boxes[group].layout_parent = Some(right);
    results.observe_parent(group, Some(right));
    world.boxes[leaf].final_layout.size.width = 210.;
    let changed = results.refresh(&world, VIEWPORT, &[leaf]);
    for id in [left, right, group, leaf, root] {
        assert!(changed.contains(&id));
    }
    check_cold(&world, &results);

    results.retire(leaf);
    world.retire_scoped_box(leaf);
    let replacement = world.allocate(block(Some(left), 420.25, 30.));
    assert_ne!(replacement, leaf);
    results.observe_parent(replacement, Some(left));
    results.refresh(&world, VIEWPORT, &[]);
    assert!(!results.boxes.contains_key(leaf));
    check_cold(&world, &results);
}

#[test]
fn a_relative_child_keeps_its_parent_size_dependency_even_when_the_current_edge_is_equal() {
    let mut world = world();
    let panel = world.allocate(block(Some(world.root()), 100., 70.));
    let mut child = panel;
    for _ in 0..WIDE_PARENT_CHILDREN {
        child = world.allocate(block(Some(panel), 10., 10.));
    }
    let mut results = LayoutResults::new(&world, VIEWPORT);
    results.refresh(&world, VIEWPORT, &[panel]);
    world.boxes[panel].final_layout.size.width = 160.;
    results.refresh(&world, VIEWPORT, &[panel]);
    assert_eq!(results.metrics.wide_child_visits, 0);

    // At 160px the percentage resolves to exactly the previous displacement.
    world.boxes[child].final_layout.margin.left = 80.;
    results.refresh(&world, VIEWPORT, &[child]);
    let mut style = taffy::Style {
        position: taffy::Position::Relative,
        ..Default::default()
    };
    style.inset.left = taffy::LengthPercentageAuto::percent(0.5);
    world.boxes[child].style =
        ResolvedLayoutStyle::synthetic(LayoutDisplay::Block, style, PaintColor::TRANSPARENT);
    world.boxes[child].final_layout.margin.left = 0.;
    results.refresh(&world, VIEWPORT, &[child]);
    assert_eq!(results.metrics.stopped_edges, 1);
    check_cold(&world, &results);

    world.boxes[panel].final_layout.size.width = 200.;
    results.refresh(&world, VIEWPORT, &[panel]);
    assert_eq!(results.metrics.wide_child_visits, WIDE_PARENT_CHILDREN);
    assert_eq!(results.boxes[panel].scrollable_overflow.x, -100.);
    check_cold(&world, &results);
}
