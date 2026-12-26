use super::*;

fn panel(width: f32) -> Fixture {
    let mut layout = Fixture {
        children: BTreeMap::from([(0, vec![1]), (1, vec![2]), (2, (3..103).collect())]),
        ..Fixture::default()
    };
    layout.set_size(1, width, 72.);
    layout.set_size(2, 80., 72.);
    layout.styles.get_mut(&2).unwrap().1.margin.left = LengthPercentageAuto::auto();
    for node in 3..103 {
        layout.set_size(node, 0., 3.125);
        let style = &mut layout.styles.get_mut(&node).unwrap().1;
        style.size.width = Dimension::percent(0.5);
        style.margin.left = LengthPercentageAuto::length(1.125);
    }
    layout
}

struct Colored<'a>(FixtureStyles<'a>);
impl LayoutStyleResolver<u8> for Colored<'_> {
    fn can_reuse_element_style(&mut self, node: u8, old: &ResolvedLayoutStyle) -> bool {
        self.0.can_reuse_element_style(node, old)
    }

    fn element_styles(
        &mut self,
        node: u8,
    ) -> Result<Option<ResolvedLayoutElementStyles>, LayoutError> {
        if node < 3 {
            return self.0.element_styles(node);
        }
        let (display, style) = self.0.current.styles[&node].clone();
        Ok(Some(ResolvedLayoutElementStyles::from_primary(
            ResolvedLayoutStyle::synthetic(display, style, PaintColor::BLACK),
        )))
    }
}

fn cold(input: &Fixture) -> LayoutPassResult<u8> {
    build_layout_pass(
        input,
        &mut Colored(input.styles_since(input)),
        &mut DocumentLayoutServices::default(),
        request(true).with_screen_paint(true),
    )
    .unwrap()
}

fn stage(
    previous: &mut LayoutPassResult<u8>,
    before: &Fixture,
    after: &Fixture,
    edited: &[u8],
) -> crate::ScreenLayoutPass<u8> {
    let dirty = edited
        .iter()
        .copied()
        .map(LayoutSourceChange::ElementStyle)
        .collect::<Vec<_>>();
    let prepared = prepare_layout_pass_reusing(
        after,
        &mut Colored(after.styles_since(before)),
        request(true).with_screen_paint(true),
        previous.take_retained_layout(),
        Some(&dirty),
    )
    .unwrap();
    let measured =
        measure_prepared_layout_pass(prepared, &mut DocumentLayoutServices::default()).unwrap();
    finish_measured_screen_layout_pass(
        measured,
        after,
        &mut NoEmbeddedFrames,
        crate::InlineSvgConsumers::default(),
        |visit| visit(&previous.tree),
    )
    .unwrap()
}

fn moved(
    previous: &mut LayoutPassResult<u8>,
    before: &Fixture,
    after: &Fixture,
) -> LayoutPassResult<u8> {
    let Err(update) = stage(previous, before, after, &[1]).into_update() else {
        panic!("expected a shared placement");
    };
    assert!(update.projected_boxes() <= 4);
    let pass = update.commit(&mut previous.tree).unwrap();
    assert!(!pass.boxes.translations().is_empty());
    pass
}

fn check_queries(pass: &LayoutPassResult<u8>, exact: &LayoutPassResult<u8>) {
    assert_eq!(pass.viewport_scroll, exact.viewport_scroll);
    assert_eq!(pass.content_size, exact.content_size);
    assert_eq!(pass.clip_chain, exact.clip_chain);
    for node in [1, 2, 3, 13, 50, 102] {
        let id = pass.source_output(node).unwrap().principal_box.unwrap();
        let space = pass.boxes.local()[id.index()].geometry.coordinate_space;
        assert_eq!(pass.layout_origin(id), exact.layout_origin(id));
        assert_eq!(pass.coordinate_space(space), exact.coordinate_space(space));
        assert_eq!(
            pass.element_metrics_for_source(node),
            exact.element_metrics_for_source(node)
        );
        assert_eq!(
            pass.resize_observer_metrics_for_source(node),
            exact.resize_observer_metrics_for_source(node)
        );
        assert_eq!(
            pass.client_rects_for_source(node),
            exact.client_rects_for_source(node)
        );
        assert_eq!(
            pass.box_model_for_source(node),
            exact.box_model_for_source(node)
        );
    }
    for x in [62., 76., 95., 115., 138., 178., 218.] {
        let point = LayoutPoint::new(x, 10.);
        assert_eq!(pass.hit_test(point, true), exact.hit_test(point, true));
    }
}

fn paint(pass: &mut LayoutPassResult<u8>) -> PaintSnapshot {
    pass.take_retained_layout()
        .unwrap()
        .paint(
            &pass.tree,
            PaintCaptureRequest::viewport(),
            None,
            &|_, _| unreachable!(),
            &|_, _| unreachable!(),
            &|_, _, _, _, _, _| unreachable!(),
            &|_, _, _| unreachable!(),
            &mut |_, _, _| unreachable!(),
        )
        .unwrap()
}

#[test]
fn panel_translation_preserves_local_boxes_and_resolves_every_read() {
    let mut before = panel(155.125);
    let mut pass = cold(&before);
    let leaf = pass.source_output(102).unwrap().principal_box.unwrap();
    let baseline = pass.boxes.local()[leaf.index()].clone();
    for (step, width) in [180.25, 216.375, 155.125, 133.5625, 182.625]
        .into_iter()
        .enumerate()
    {
        let mut after = panel(width);
        after.scroll.clone_from(&before.scroll);
        pass = moved(&mut pass, &before, &after);
        if step == 1 {
            after.scroll.insert(0, LayoutPoint::new(0., 48.125));
            assert_eq!(
                pass.tree
                    .refresh_scroll_projection(|node| after.scroll_offset(node))
                    .unwrap(),
                crate::ScrollProjectionRefresh::Changed
            );
        }
        let exact = cold(&after);
        let bytes = pass.retention_metrics().estimated_geometry_bytes;
        check_queries(&pass, &exact);
        assert_eq!(pass.retention_metrics().estimated_geometry_bytes, bytes);
        assert_eq!(pass.boxes.local()[leaf.index()], baseline);
        assert_eq!(pass.boxes.cached_bytes(), 0);
        assert_eq!(pass.box_geometry(leaf), exact.box_geometry(leaf));
        // Stored matrices use the publication's scroll reference. The
        // coordinate query above includes the live viewport translation.
        if pass.viewport_scroll == LayoutPoint::ZERO {
            assert_eq!(pass.boxes[leaf.index()], exact.boxes[leaf.index()]);
        }
        let borrowed = pass.boxes.cached_bytes();
        assert!(borrowed > 0 && borrowed < 4096);
        assert_eq!(
            &pass.boxes[leaf.index()].geometry,
            &exact.boxes[leaf.index()].geometry
        );
        assert_eq!(
            &pass.principal_box_for_source(102).unwrap().1.geometry,
            &exact.boxes[leaf.index()].geometry
        );
        assert_eq!(pass.boxes.cached_bytes(), borrowed);
        assert_eq!(pass.retention_metrics().estimated_geometry_bytes, bytes);
        before = after;
    }
    let mut exact = cold(&before);
    let bytes = pass.boxes.cached_bytes();
    let snapshot = paint(&mut pass);
    assert!(!snapshot.fragments.is_empty());
    assert_eq!(snapshot.fragments, paint(&mut exact).fragments);
    assert_eq!(pass.boxes.cached_bytes(), bytes);
    for (actual, expected) in pass.boxes[..].iter().zip(&exact.boxes) {
        assert_eq!(actual.geometry, expected.geometry);
        assert_eq!(actual.scroll_extent, expected.scroll_extent);
    }
    assert!(
        pass.boxes.cached_bytes()
            <= crate::FrozenLayoutBoxes::<u8>::borrow_budget(
                pass.boxes.len(),
                pass.box_allocations()
            )
    );
}

#[test]
fn panel_translation_rejects_stale_scroll_and_materialized_inputs() {
    let before = panel(155.125);
    let current = panel(180.25);
    let after = panel(209.625);
    for scroll in [true, false] {
        let mut pass = moved(&mut cold(&before), &before, &current);
        let Err(update) = stage(&mut pass, &current, &after, &[1]).into_update() else {
            panic!("expected a staged translation");
        };
        let mut same = current.clone();
        if scroll {
            same.scroll.insert(0, LayoutPoint::new(0., 24.125));
            pass.tree
                .refresh_scroll_projection(|node| same.scroll_offset(node))
                .unwrap();
        } else {
            // Even an unmodified mutable slice replaces the coordinate
            // baseline the prepared patch planned to use.
            let _ = pass.tree.boxes.as_mut_slice();
        }
        assert!(update.retention_metrics(&pass.tree).is_none());
        assert!(update.commit(&mut pass.tree).is_none());
        check_queries(&pass, &cold(&same));
    }
}

#[test]
fn panel_translation_rebuilds_after_leaf_edits_or_materialization() {
    let before = panel(155.125);
    let current = panel(180.25);
    for edit_leaf in [true, false] {
        let mut pass = moved(&mut cold(&before), &before, &current);
        let mut after = panel(209.625);
        if edit_leaf {
            after.set_size(3, 45., 5.25);
        } else {
            let exact = cold(&current);
            assert!(
                pass.tree
                    .boxes
                    .iter_mut()
                    .all(|b| *b == exact.boxes[b.id.index()])
            );
            check_queries(&pass, &exact);
        }
        let complete = stage(
            &mut pass,
            &current,
            &after,
            if edit_leaf { &[1, 3] } else { &[1] },
        )
        .into_complete()
        .expect("incompatible placement requires a fresh baseline");
        let exact = cold(&after);
        check_queries(&complete, &exact);
        assert_eq!(complete.boxes, exact.boxes);
    }
}

fn panels(widths: [f32; 3]) -> Fixture {
    let mut f = Fixture::default();
    f.children.insert(0, vec![1, 3, 5]);
    for (i, width) in widths.into_iter().enumerate() {
        let owner = 1 + 2 * i as u8;
        let first = 10 + 64 * i as u8;
        f.children.insert(owner, vec![owner + 1]);
        f.children.insert(owner + 1, (first..first + 64).collect());
        f.set_size(owner, width, 62.5);
        f.set_size(owner + 1, 80., 62.5);
        f.styles.get_mut(&(owner + 1)).unwrap().1.margin.left = LengthPercentageAuto::auto();
        for leaf in first..first + 64 {
            f.set_size(leaf, 0., 2.125);
            let style = &mut f.styles.get_mut(&leaf).unwrap().1;
            style.size.width = Dimension::percent(0.5);
            style.margin.left = LengthPercentageAuto::length(1.125);
        }
    }
    f
}

fn compare_panels(pass: &LayoutPassResult<u8>, exact: &LayoutPassResult<u8>) {
    assert_eq!(pass.content_size, exact.content_size);
    assert_eq!(pass.viewport_scroll, exact.viewport_scroll);
    for b in exact.boxes.local() {
        assert_eq!(pass.layout_origin(b.id), exact.layout_origin(b.id));
        assert_eq!(
            pass.coordinate_space(b.geometry.coordinate_space),
            exact.coordinate_space(b.geometry.coordinate_space)
        );
    }
    for leaf in [10, 73, 74, 137, 138, 201] {
        assert_eq!(
            pass.client_rects_for_source(leaf),
            exact.client_rects_for_source(leaf)
        );
        assert_eq!(
            pass.element_metrics_for_source(leaf),
            exact.element_metrics_for_source(leaf)
        );
        assert_eq!(
            pass.resize_observer_metrics_for_source(leaf),
            exact.resize_observer_metrics_for_source(leaf)
        );
    }
    for x in [50., 80., 112., 140., 155., 175., 224.] {
        for y in [0., 51.5, 83., 120., 160., 192.] {
            let p = LayoutPoint::new(x, y);
            assert_eq!(pass.hit_test(p, true), exact.hit_test(p, true), "{p:?}");
        }
    }
    assert_eq!(pass.boxes.cached_bytes(), 0);
}

#[test]
fn viewport_scroll_keeps_the_reference_before_the_first_move() {
    let mut before = panels([150., 150., 150.]);
    let mut pass = cold(&before);
    let first = pass.boxes.local().clone();
    before.scroll.insert(0, LayoutPoint::new(0., 24.125));
    pass.tree
        .refresh_scroll_projection(|id| before.scroll_offset(id))
        .unwrap();
    assert_eq!(pass.viewport_scroll.y, 24.125);
    assert_eq!(pass.boxes.local()[1..], first[1..]);
    compare_panels(&pass, &cold(&before));
    let mut after = panels([180., 150., 170.25]);
    after.scroll.clone_from(&before.scroll);
    let Err(update) = stage(&mut pass, &before, &after, &[1, 5]).into_update() else {
        panic!("widened after viewport scroll")
    };
    assert!(update.projected_boxes() <= 5);
    let mut result = update.commit(&mut pass.tree).unwrap();
    let mut exact = cold(&after);
    compare_panels(&result, &exact);
    assert_eq!(paint(&mut result).fragments, paint(&mut exact).fragments);
}

#[test]
fn independent_groups_keep_their_first_origins_across_alternating_and_joint_moves() {
    let mut before = panels([150.125, 165.75, 191.5]);
    let mut pass = cold(&before);
    let first = pass.boxes.local().clone();
    for (n, (widths, dirty, groups)) in [
        ([190.25, 165.75, 191.5], vec![1], 1),
        ([190.25, 141.875, 191.5], vec![3], 2),
        ([161.5, 172.5, 204.375], vec![1, 3, 5], 3),
        ([150.125, 165.75, 191.5], vec![1, 3, 5], 3),
        ([232.625, 177.625, 191.5], vec![1, 3], 3),
    ]
    .into_iter()
    .enumerate()
    {
        let mut after = panels(widths);
        after.scroll.clone_from(&before.scroll);
        let Err(update) = stage(&mut pass, &before, &after, &dirty).into_update() else {
            panic!("step {n} widened")
        };
        assert!(
            update.projected_boxes() <= 7,
            "step {n} staged {}",
            update.projected_boxes()
        );
        let estimate = update.retention_metrics(&pass.tree).unwrap();
        pass = update.commit(&mut pass.tree).unwrap();
        assert!(
            pass.retention_metrics().estimated_geometry_bytes <= estimate.estimated_geometry_bytes
        );
        if n == 1 {
            after.scroll.insert(0, LayoutPoint::new(0., 19.125));
            pass.tree
                .refresh_scroll_projection(|id| after.scroll_offset(id))
                .unwrap();
        }
        let count = [2, 4, 6]
            .iter()
            .filter(|&&id| {
                let owner = pass.source_output(id).unwrap().principal_box.unwrap();
                pass.boxes.translations().get(owner).is_some()
            })
            .count();
        assert_eq!(count, groups);
        compare_panels(&pass, &cold(&after));
        for leaf in 10..202 {
            let idx = pass
                .source_output(leaf)
                .unwrap()
                .principal_box
                .unwrap()
                .index();
            assert_eq!(pass.boxes.local()[idx], first[idx]);
        }
        before = after;
    }
    let mut exact = cold(&before);
    assert_eq!(paint(&mut pass).fragments, paint(&mut exact).fragments);
    for (a, b) in pass.boxes.as_slice().iter().zip(&exact.boxes) {
        assert_eq!(a.geometry, b.geometry);
    }
}

#[test]
fn editing_one_group_keeps_another_groups_placement() {
    let before = panels([150., 150., 150.]);
    let current = panels([180., 200., 215.]);
    let mut pass = cold(&before);
    let Err(update) = stage(&mut pass, &before, &current, &[1, 3, 5]).into_update() else {
        panic!("expected local move")
    };
    pass = update.commit(&mut pass.tree).unwrap();
    let mut after = panels([180., 200., 173.75]);
    after.set_size(74, 21., 3.);
    let Err(update) = stage(&mut pass, &current, &after, &[3, 74, 5]).into_update() else {
        panic!("unrelated siblings should survive")
    };
    assert!(update.projected_boxes() <= 71);
    let mut result = update.commit(&mut pass.tree).unwrap();
    let mut exact = cold(&after);
    compare_panels(&result, &exact);
    for id in [2, 4, 6] {
        let owner = result.source_output(id).unwrap().principal_box.unwrap();
        assert_eq!(result.boxes.translations().get(owner).is_some(), id != 4);
    }
    assert_eq!(paint(&mut result).fragments, paint(&mut exact).fragments);
    assert_eq!(result.boxes, exact.boxes);
}

#[test]
fn resizing_a_leaf_without_moving_it_preserves_the_group_basis() {
    let mut before = panels([150., 150., 150.]);
    let mut pass = cold(&before);
    for (width, leaf_width, dirty) in [
        (180., None, vec![3]),
        (180., Some(66.25), vec![74]),
        (197.5, Some(66.25), vec![3]),
        (150., Some(18.25), vec![3, 74]),
    ] {
        let mut after = panels([150., width, 150.]);
        if let Some(size) = leaf_width {
            after.set_size(74, size, 2.125);
        }
        let Err(update) = stage(&mut pass, &before, &after, &dirty).into_update() else {
            panic!("expected local changes at {width}")
        };
        assert!(update.projected_boxes() <= 7);
        pass = update.commit(&mut pass.tree).unwrap();
        let owner = pass.source_output(4).unwrap().principal_box.unwrap();
        assert!(pass.boxes.translations().get(owner).is_some());
        compare_panels(&pass, &cold(&after));
        before = after;
    }
    let mut exact = cold(&before);
    assert_eq!(paint(&mut pass).fragments, paint(&mut exact).fragments);
}

#[test]
fn returning_to_the_initial_position_and_retiring_a_group_marks_its_leaves() {
    let before = panels([150., 150., 150.]);
    let current = panels([150., 200., 150.]);
    let mut pass = cold(&before);
    let Err(update) = stage(&mut pass, &before, &current, &[3]).into_update() else {
        panic!("expected local move")
    };
    pass = update.commit(&mut pass.tree).unwrap();
    let mut after = panels([150., 150., 150.]);
    after.styles.get_mut(&137).unwrap().1.margin.left = LengthPercentageAuto::length(6.25);
    let Err(update) = stage(&mut pass, &current, &after, &[3, 137]).into_update() else {
        panic!("expected a local rebuild")
    };
    let exact = cold(&after);
    update.check_coverage(&pass.tree, &exact.tree);
    let result = update.commit(&mut pass.tree).unwrap();
    assert!(result.boxes.translations().is_empty());
    compare_panels(&result, &exact);
    assert_eq!(result.boxes, exact.boxes);
}

#[test]
fn translated_hit_runs_match_cold_layout_on_both_sides_of_fractional_edges() {
    let before = panel(155.125);
    let mut after = panel(213.375);
    let mut pass = moved(&mut cold(&before), &before, &after);
    for scroll in [0., 17.375, 21.3125, 0.125] {
        after.scroll.insert(0, LayoutPoint::new(0., scroll));
        pass.tree
            .refresh_scroll_projection(|node| after.scroll_offset(node))
            .unwrap();
        let exact = cold(&after);
        assert!(!pass.boxes.translations().is_empty());
        for row in [0u8, 6, 12, 30, 65] {
            let id = exact.source_output(row + 3).unwrap().principal_box.unwrap();
            let item = &exact.boxes[id.index()];
            let transform = exact
                .coordinate_space(item.geometry.coordinate_space)
                .unwrap()
                .local_to_viewport;
            let origin = transform.map_point(LayoutPoint::ZERO);
            for edge_x in [origin.x, origin.x + item.border_box.width] {
                for edge_y in [origin.y, origin.y + item.border_box.height] {
                    for x in [edge_x.next_down(), edge_x, edge_x.next_up()] {
                        for y in [edge_y.next_down(), edge_y, edge_y.next_up()] {
                            let point = LayoutPoint::new(x, y);
                            assert_eq!(
                                pass.hit_test(point, true),
                                exact.hit_test(point, true),
                                "row {row}, scroll {scroll}, point {point:?}"
                            );
                        }
                    }
                }
            }
        }
        assert_eq!(pass.boxes.cached_bytes(), 0);
    }
}

#[test]
fn translated_hits_include_overflow_outside_the_parent() {
    let narrow = |width| {
        let mut f = panel(width);
        for leaf in 3..103 {
            f.set_size(leaf, 1.1, 3.125);
        }
        f
    };
    let before = narrow(155.);
    let after = narrow(80.);
    let result = moved(&mut cold(&before), &before, &after);
    let exact = cold(&after);
    // The leaf starts at y=100, below its 72px-tall parent.
    let edge = exact.client_rects_for_source(35)[0].points[1].x;
    let p = LayoutPoint::new(edge.next_down(), 101.);
    assert!(exact.hit_test_all(p, true).iter().any(|h| h.source == 35));
    for x in [edge.next_down(), edge, edge.next_up()] {
        let point = LayoutPoint::new(x, p.y);
        assert_eq!(
            result.hit_test_all(point, true),
            exact.hit_test_all(point, true)
        );
        assert_eq!(result.hit_test(point, true), exact.hit_test(point, true));
    }
}

#[test]
fn a_leaf_resize_invalidates_hits_built_before_or_during_staging() {
    for warm in [false, true] {
        let before = panels([150., 150., 150.]);
        let current = panels([180., 180., 180.]);
        let mut pass = cold(&before);
        let Err(update) = stage(&mut pass, &before, &current, &[1, 3, 5]).into_update() else {
            panic!("expected three groups")
        };
        pass = update.commit(&mut pass.tree).unwrap();
        let mut after = panels([180., 180., 180.]);
        after.set_size(74, 66.25, 2.125);
        let point = LayoutPoint::new(165., 63.5);
        if warm {
            assert!(
                !pass
                    .hit_test_all(point, true)
                    .iter()
                    .any(|h| h.source == 74)
            );
        }
        let Err(resize) = stage(&mut pass, &current, &after, &[74]).into_update() else {
            panic!("expected a local resize")
        };
        assert!(
            !pass
                .hit_test_all(point, true)
                .iter()
                .any(|h| h.source == 74)
        );
        let result = resize.commit(&mut pass.tree).unwrap();
        let exact = cold(&after);
        let expected = exact.hit_test_all(point, true);
        assert!(expected.iter().any(|h| h.source == 74));
        assert_eq!(result.hit_test_all(point, true), expected);
        assert_eq!(
            result.painted_surface_hits(point, true),
            exact.painted_surface_hits(point, true)
        );
    }
}

#[test]
fn editing_the_last_leaf_of_a_stationary_block_invalidates_its_bounds() {
    let before = panels([150., 150., 150.]);
    let mut current = panels([180., 150., 150.]);
    let mut pass = cold(&before);
    let Err(update) = stage(&mut pass, &before, &current, &[1]).into_update() else {
        panic!("expected shared first group")
    };
    pass = update.commit(&mut pass.tree).unwrap();
    let parent = pass.source_output(4).unwrap().principal_box.unwrap();
    assert!(pass.boxes.translations().get(parent).is_none());
    let point = LayoutPoint::new(130., 129.5);
    assert!(
        !pass
            .hit_test_all(point, true)
            .iter()
            .any(|h| h.source == 105)
    );
    current.scroll.insert(0, LayoutPoint::new(0., 17.25));
    pass.tree
        .refresh_scroll_projection(|id| current.scroll_offset(id))
        .unwrap();
    let point = LayoutPoint::new(point.x, point.y - 17.25);
    assert_eq!(
        pass.hit_test_all(point, true),
        cold(&current).hit_test_all(point, true)
    );
    let mut after = panels([180., 150., 150.]);
    after.scroll.clone_from(&current.scroll);
    after.set_size(105, 66.25, 2.125);
    let Err(resize) = stage(&mut pass, &current, &after, &[105]).into_update() else {
        panic!("expected local resize")
    };
    let result = resize.commit(&mut pass.tree).unwrap();
    let exact = cold(&after);
    let expected = exact.hit_test_all(point, true);
    assert!(expected.iter().any(|h| h.source == 105));
    assert_eq!(result.hit_test_all(point, true), expected);
    assert_eq!(
        result.painted_surface_hits(point, true),
        exact.painted_surface_hits(point, true)
    );
}
