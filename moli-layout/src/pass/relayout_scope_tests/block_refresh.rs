use super::*;

fn panel(width: f32) -> Fixture {
    let mut fixture = Fixture {
        children: BTreeMap::from([(0, vec![1]), (1, vec![2]), (2, (3..103).collect())]),
        ..Fixture::default()
    };
    fixture.set_size(1, width, 72.);
    fixture.set_size(2, 80., 72.);
    fixture.styles.get_mut(&2).unwrap().1.margin.left = LengthPercentageAuto::auto();
    for node in 3..103 {
        fixture.set_size(node, 0., 1.);
        fixture.styles.get_mut(&node).unwrap().1.size.width = Dimension::percent(0.5);
    }
    fixture
}

fn prepare(
    before: &Fixture,
    after: &Fixture,
    pass: &mut LayoutPassResult<u8>,
    changes: &[LayoutSourceChange<u8>],
    scope: LayoutSourceUpdate,
) -> PreparedLayoutPass<u8> {
    prepare_layout_pass_reusing_with_updates(
        after,
        &mut after.styles_since(before),
        request(true).with_screen_paint(true),
        pass.take_retained_layout(),
        Some(changes),
        Some(&|node| {
            if changes.iter().any(|c| c.node() == node) {
                Some(scope)
            } else {
                changes
                    .iter()
                    .any(|c| {
                        std::iter::successors(after.flat_parent(c.node()), |&p| {
                            after.flat_parent(p)
                        })
                        .any(|p| p == node)
                    })
                    .then_some(LayoutSourceUpdate::Descendants)
            }
        }),
    )
    .unwrap()
}

#[test]
fn settled_block_styles_keep_source_ownership_across_panel_moves() {
    let mut services = DocumentLayoutServices::default();
    let request = request(true).with_screen_paint(true);
    let mut before = panel(155.);
    let mut pass = before.cold(&mut services, request);
    for width in [180., 212.25, 155.] {
        let after = panel(width);
        let prepared = prepare(
            &before,
            &after,
            &mut pass,
            &[LayoutSourceChange::ElementStyle(1)],
            LayoutSourceUpdate::Node,
        );
        assert!(prepared.world.can_refresh_block_paths);
        assert_eq!(prepared.retained_box_count, 102);
        assert_eq!(prepared.pruned_source_count, 101);
        pass = finish_prepared_layout_pass(prepared, &after, &mut services, &mut NoEmbeddedFrames)
            .unwrap();
        let cold = after.cold(&mut services, request);
        assert_eq!(pass.boxes, cold.boxes);
        assert_eq!(pass.fragments, cold.fragments);
        assert_eq!(
            pass.element_metrics_for_source(102),
            cold.element_metrics_for_source(102)
        );
        before = after;
    }
}

#[test]
fn block_refresh_rejects_incomplete_coverage_native_edits_and_new_pseudos() {
    let mut services = DocumentLayoutServices::default();
    let request = request(true).with_screen_paint(true);
    let before = panel(155.);
    for (change, scope, pseudo) in [
        (
            LayoutSourceChange::ElementStyle(1),
            LayoutSourceUpdate::Subtree,
            false,
        ),
        (LayoutSourceChange::Node(1), LayoutSourceUpdate::Node, false),
        (
            LayoutSourceChange::ElementStyle(1),
            LayoutSourceUpdate::Node,
            true,
        ),
    ] {
        let mut pass = before.cold(&mut services, request);
        let mut after = panel(195.);
        if pseudo {
            after.pseudos.insert(1, "marker");
        }
        let prepared = prepare(&before, &after, &mut pass, &[change], scope);
        assert!(!prepared.world.can_refresh_block_paths);
        let pass =
            finish_prepared_layout_pass(prepared, &after, &mut services, &mut NoEmbeddedFrames)
                .unwrap();
        let cold = after.cold(&mut services, request);
        // Inserting generated content changes local slot allocation order.
        assert_eq!(pass.fragments.len(), cold.fragments.len());
        assert_eq!(pass.boxes.len(), cold.boxes.len());
        for id in 0..103 {
            assert_eq!(
                pass.client_rects_for_source(id),
                cold.client_rects_for_source(id)
            );
            assert_eq!(
                pass.element_metrics_for_source(id),
                cold.element_metrics_for_source(id)
            );
        }
    }
}

#[test]
fn numeric_preparation_only_visits_replaced_block_styles() {
    use taffy::CoreStyle;

    let mut services = DocumentLayoutServices::default();
    let request = request(true).with_screen_paint(true);
    let mut before = panel(155.);
    let mut pass = before.cold(&mut services, request);
    for (width, overflow) in [(199., Overflow::Hidden), (176., Overflow::Visible)] {
        let mut after = panel(width);
        after.styles.get_mut(&2).unwrap().1.overflow.x = overflow;
        let prepared = prepare(
            &before,
            &after,
            &mut pass,
            &[
                LayoutSourceChange::ElementStyle(1),
                LayoutSourceChange::ElementStyle(2),
                LayoutSourceChange::ElementStyle(2),
            ],
            LayoutSourceUpdate::Node,
        );
        assert!(prepared.world.can_refresh_block_paths);
        let NumericLayoutPlan::Document(DocumentLayoutMode::Retained { invalidated }) =
            &prepared.numeric_plan
        else {
            panic!("expected a retained numeric pass");
        };
        assert_eq!(invalidated.len(), 2);
        for source in [1, 2] {
            assert!(invalidated.contains(&prepared.world.source_box(source).unwrap()));
        }
        let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
        let world = &measured.prepared.world;
        assert_eq!(
            world.boxes[world.root].style.numeric().overflow().x,
            Overflow::Hidden
        );
        assert_eq!(
            world.boxes[world.source_box(2).unwrap()]
                .style
                .numeric()
                .overflow()
                .x,
            overflow
        );
        assert!(measured.numeric_metrics.reused_tree);
        pass = finish_measured_layout_pass(
            measured,
            &after,
            &mut NoEmbeddedFrames,
            crate::InlineSvgConsumers::default(),
        )
        .unwrap();
        let cold = after.cold(&mut services, request);
        assert_eq!(pass.boxes, cold.boxes);
        assert_eq!(pass.fragments, cold.fragments);
        before = after;
    }
}

#[test]
fn retained_rounding_skips_stationary_children_but_follows_the_unrounded_origin() {
    let mut services = DocumentLayoutServices::default();
    let request = request(true).with_screen_paint(true);
    let fixture = |width, x| {
        let mut f = panel(width);
        f.set_size(2, 80.006, 72.);
        f.styles.get_mut(&2).unwrap().1.margin.left = LengthPercentageAuto::length(x);
        f
    };
    let mut before = fixture(155., 0.006);
    let mut pass = before.cold(&mut services, request);
    // Moving to zero does not change the panel's rounded left edge. Its
    // children's right edges do cross a subpixel boundary.
    for (width, x, target, moved) in [
        (180., 0.006, 1, false),
        (180., 0., 2, true),
        (190., 0., 1, false),
        (190., 0.006, 2, true),
    ] {
        let after = fixture(width, x);
        let prepared = prepare(
            &before,
            &after,
            &mut pass,
            &[LayoutSourceChange::ElementStyle(target)],
            LayoutSourceUpdate::Node,
        );
        let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
        assert!(measured.numeric_metrics.reused_tree);
        let world = &measured.prepared.world;
        let leaves = world
            .rounded_boxes
            .iter()
            .filter(|&&id| world.boxes[id].source.unwrap() >= 3)
            .count();
        assert_eq!(leaves, if moved { 100 } else { 0 });
        let cold = after.cold(&mut services, request);
        assert_eq!(
            pass.client_rects_for_source(102) != cold.client_rects_for_source(102),
            moved
        );
        pass = finish_measured_layout_pass(
            measured,
            &after,
            &mut NoEmbeddedFrames,
            crate::InlineSvgConsumers::default(),
        )
        .unwrap();
        assert_eq!(pass.boxes, cold.boxes);
        assert_eq!(pass.fragments, cold.fragments);
        before = after;
    }
}

#[test]
fn only_the_outermost_moving_branch_rounds_its_cached_descendants() {
    let mut services = DocumentLayoutServices::default();
    let request = request(true).with_screen_paint(true);
    let mut before = panel(155.);
    before.children.insert(0, vec![1, 103]);
    before.children.insert(103, (104..204).collect());
    before.set_size(103, 80., 72.);
    for node in 104..204 {
        before.set_size(node, 10., 1.);
    }
    let mut pass = before.cold(&mut services, request);
    let mut after = before.clone();
    after.set_size(1, 184.012, 72.);
    after.styles.get_mut(&3).unwrap().1.margin.left = LengthPercentageAuto::length(0.007);
    after.set_size(104, 12.2, 1.);
    let prepared = prepare(
        &before,
        &after,
        &mut pass,
        &[1, 3, 104].map(LayoutSourceChange::ElementStyle),
        LayoutSourceUpdate::Node,
    );
    let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
    let world = &measured.prepared.world;
    let mut rounded: Vec<_> = world
        .rounded_boxes
        .iter()
        .map(|&id| world.boxes[id].source.unwrap())
        .filter(|&node| node >= 3 && node != 103)
        .collect();
    rounded.sort_unstable();
    // Child 3 is already covered by the panel's move. The stationary
    // sibling contributes just its independently resized leaf.
    assert_eq!(rounded, (3..103).chain([104]).collect::<Vec<_>>());
    let actual = finish_measured_layout_pass(
        measured,
        &after,
        &mut NoEmbeddedFrames,
        crate::InlineSvgConsumers::default(),
    )
    .unwrap();
    let cold = after.cold(&mut services, request);
    assert_eq!(actual.boxes, cold.boxes);
    assert_eq!(actual.fragments, cold.fragments);
}

#[test]
fn clean_formatting_contexts_keep_their_boxes_but_follow_parent_constraints() {
    let mut services = DocumentLayoutServices::default();
    let request = request(true).with_screen_paint(true);
    for display in [
        LayoutDisplay::FlowRoot,
        LayoutDisplay::Flex,
        LayoutDisplay::Grid,
    ] {
        for dependent in [false, true] {
            let mut before = panel(155.);
            let (kind, style) = before.styles.get_mut(&2).unwrap();
            *kind = display;
            if dependent {
                style.size.width = Dimension::percent(0.65);
            }
            if display == LayoutDisplay::Grid {
                style.grid_template_columns = vec![taffy::style_helpers::fr(1.0); 4];
                style.grid_template_column_names = vec![vec![]; 5];
            }
            let mut pass = before.cold(&mut services, request);
            for width in [192.25, 155.] {
                let mut after = before.clone();
                after.set_size(1, width, 72.);
                let prepared = prepare(
                    &before,
                    &after,
                    &mut pass,
                    &[LayoutSourceChange::ElementStyle(1)],
                    LayoutSourceUpdate::Node,
                );
                assert!(prepared.world.can_refresh_block_paths, "{display:?}");
                assert_eq!(prepared.retained_box_count, 102);
                let cold = after.cold(&mut services, request);
                assert_eq!(
                    pass.used_size_for_source(2) != cold.used_size_for_source(2),
                    dependent
                );
                pass = finish_prepared_layout_pass(
                    prepared,
                    &after,
                    &mut services,
                    &mut NoEmbeddedFrames,
                )
                .unwrap();
                assert_eq!(pass.boxes, cold.boxes);
                assert_eq!(pass.fragments, cold.fragments);
                assert_eq!(
                    pass.used_grid_tracks_for_source(2),
                    cold.used_grid_tracks_for_source(2)
                );
                before = after;
            }
        }
    }
}

#[test]
fn restyling_a_formatting_context_or_its_items_rebuilds_the_whole_batch() {
    let mut services = DocumentLayoutServices::default();
    let request = request(true).with_screen_paint(true);
    for display in [
        LayoutDisplay::FlowRoot,
        LayoutDisplay::Flex,
        LayoutDisplay::Grid,
    ] {
        let mut before = panel(155.);
        before.styles.get_mut(&2).unwrap().0 = display;
        for changed in [2, 3] {
            let mut pass = before.cold(&mut services, request);
            let mut after = before.clone();
            after.set_size(1, 172., 72.);
            after.set_size(changed, 45., 17.);
            let prepared = prepare(
                &before,
                &after,
                &mut pass,
                &[1, changed].map(LayoutSourceChange::ElementStyle),
                LayoutSourceUpdate::Node,
            );
            assert!(!prepared.world.can_refresh_block_paths);
            let pass =
                finish_prepared_layout_pass(prepared, &after, &mut services, &mut NoEmbeddedFrames)
                    .unwrap();
            let cold = after.cold(&mut services, request);
            assert_eq!(pass.boxes, cold.boxes);
            assert_eq!(pass.fragments, cold.fragments);
        }
    }
}
