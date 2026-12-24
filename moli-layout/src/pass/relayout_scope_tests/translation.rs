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
    assert!(pass.boxes.translation().is_some());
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
        assert!(pass.boxes.translation().is_some());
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
