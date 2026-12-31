use super::*;

fn siblings() -> Fixture {
    let mut layout = Fixture {
        children: BTreeMap::from([(0, vec![1, 2]), (2, (3..103).collect())]),
        ..Fixture::default()
    };
    layout.set_size(1, 40., 20.);
    for node in 3..103 {
        layout.set_size(node, 80., 3.);
    }
    layout
}

#[test]
fn sparse_insert_and_remove_publish_the_current_principals_and_budget() {
    let request = request(true)
        .with_scroll_projection(true)
        .with_screen_paint(true);
    let mut services = DocumentLayoutServices::default();
    // Exercise crossing the small-tree limit, reusing spare slots and growing
    // a full index. The extra siblings are outside the edited boundary.
    for extra in [2, 4, 8] {
        let mut before = Fixture::panel(false);
        before.children.get_mut(&2).unwrap().extend(8..8 + extra);
        let mut inserted = before.clone();
        inserted.children.get_mut(&3).unwrap().push(5);
        inserted.set_size(5, 28., 20.);
        let mut previous = before.cold(&mut services, request);
        for (from, to, present) in [(&before, &inserted, true), (&inserted, &before, false)] {
            let prepared = prepare_layout_pass_reusing(
                to,
                &mut to.styles_since(from),
                request,
                previous.take_retained_layout(),
                Some(&[LayoutSourceChange::Node(3)]),
            )
            .unwrap();
            let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
            let mut tree = previous.into_tree();
            let pass = finish_measured_screen_layout_pass(
                measured,
                to,
                &mut NoEmbeddedFrames,
                crate::InlineSvgConsumers::default(),
                |visit| visit(&tree),
            )
            .unwrap();
            let Err(patch) = pass.into_update() else {
                panic!("expected a sparse publication for extra={extra}, present={present}");
            };
            let budget = patch.retention_metrics(&tree).unwrap();
            let principal_index_bytes = patch.principal_index_bytes();
            assert_eq!(tree.principal_box_for_source(5).is_some(), !present);
            previous = patch.commit(&mut tree).unwrap();
            assert_eq!(previous.retention_metrics(), budget);
            assert_eq!(
                previous.principal_boxes.allocation_size(),
                principal_index_bytes
            );
            assert_eq!(previous.principal_box_for_source(5).is_some(), present);
            for b in &previous.boxes {
                if let Some(source) = b.principal_source {
                    assert_eq!(
                        previous.principal_box_for_source(source).unwrap().1.id,
                        b.id
                    );
                }
            }
        }
    }
}

#[test]
fn document_resize_patches_geometry_without_a_numeric_boundary() {
    let mut services = DocumentLayoutServices::default();
    // Geometry-only requests start without an index and seed it on the
    // first sparse publication. A paint client already has one.
    for (paint, paragraph) in [
        (false, None),
        (true, None),
        (true, Some(3)),
        (true, Some(1)),
    ] {
        let request = request(true)
            .with_scroll_projection(true)
            .with_screen_paint(paint);
        let mut before = siblings();
        if let Some(parent) = paragraph {
            before.children.insert(parent, vec![104]);
            before.text.insert(104, "a b c d e f g h i j k l m n");
        }
        let mut previous = before.cold(&mut services, request);
        // Each arm owns its own numeric caches, overflow and publication.
        // Omitting the previous tree forces projection, but keeps the same
        // retained index policy and the same incremental numeric inputs.
        let mut full = before.cold(&mut services, request);
        let initial_fragments = previous.fragments.len();
        let mut rewrapped = false;
        for (index, (width, height)) in [(75., 20.), (105., 20.), (30., 25.), (45., 25.)]
            .into_iter()
            .enumerate()
        {
            let mut after = before.clone();
            after.set_size(1, width, height);
            let prepared = prepare_layout_pass_reusing(
                &after,
                &mut after.styles_since(&before),
                request,
                previous.take_retained_layout(),
                Some(&[LayoutSourceChange::ElementStyle(1)]),
            )
            .unwrap();
            assert!(matches!(
                prepared.numeric_plan,
                NumericLayoutPlan::Document(_)
            ));
            let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
            assert!(measured.numeric_metrics.relayout_roots.is_empty());
            assert!(measured.numeric_metrics.reused_tree);
            assert!(measured.numeric_metrics.affected_count <= 5);
            let full_prepared = prepare_layout_pass_reusing(
                &after,
                &mut after.styles_since(&before),
                request,
                full.take_retained_layout(),
                Some(&[LayoutSourceChange::ElementStyle(1)]),
            )
            .unwrap();
            let full_measured = measure_prepared_layout_pass(full_prepared, &mut services).unwrap();
            assert_eq!(
                measured.numeric_metrics.affected_count,
                full_measured.numeric_metrics.affected_count
            );
            full = finish_measured_layout_pass(
                full_measured,
                &after,
                &mut NoEmbeddedFrames,
                crate::InlineSvgConsumers::default(),
            )
            .unwrap();
            let mut tree = previous.into_tree();
            let pass = finish_measured_screen_layout_pass(
                measured,
                &after,
                &mut NoEmbeddedFrames,
                crate::InlineSvgConsumers::default(),
                |visit| visit(&tree),
            )
            .unwrap();
            previous = match pass.into_update() {
                // Changing the first sibling's height relocates the entire
                // 100-item branch even though very few sizes were computed.
                Ok(pass) if (!paint && index == 0) || index == 2 => pass,
                Ok(_) => panic!("expected a sparse geometry publication"),
                Err(patch) => {
                    assert_ne!(index, 2);
                    assert!(patch.projected_boxes() <= 5);
                    patch.commit(&mut tree).unwrap()
                }
            };
            let cold = after.cold(&mut services, request);
            assert_eq!(full.boxes, cold.boxes);
            assert!(full.fragments.iter().eq(cold.fragments.iter()));
            assert_eq!(full.clip_chain, cold.clip_chain);
            assert_eq!(full.scrollbar_controls, cold.scrollbar_controls);
            rewrapped |= cold.fragments.len() != initial_fragments;
            // Rewrapping allocates a new fragment run. Compare all fields
            // and registrations under the cold tree's local identifiers.
            assert_eq!(previous.fragments.len(), cold.fragments.len());
            let mut ids = HashMap::new();
            for (mut actual, expected) in previous
                .fragments
                .iter()
                .cloned()
                .zip(cold.fragments.iter())
            {
                assert!(ids.insert(actual.id, expected.id).is_none());
                actual.id = expected.id;
                assert_eq!(&actual, expected);
            }
            assert_eq!(previous.boxes.len(), cold.boxes.len());
            for (mut actual, expected) in previous.boxes.iter().cloned().zip(&cold.boxes) {
                for id in &mut actual.geometry.fragments {
                    *id = ids[id];
                }
                assert_eq!(&actual, expected);
            }
            assert_eq!(previous.clip_chain, cold.clip_chain);
            assert_eq!(previous.content_size, cold.content_size);
            for x in [3., 35., 72.] {
                for y in [5., 21., 43., 180.] {
                    let point = LayoutPoint::new(x, y);
                    let mut hit = previous.hit_test(point, true);
                    if let Some(hit) = &mut hit {
                        hit.fragment = hit.fragment.map(|id| ids[&id]);
                    }
                    assert_eq!(hit, cold.hit_test(point, true));
                }
            }
            before = after;
        }
        assert_eq!(rewrapped, paragraph == Some(1));
    }
}

#[test]
fn stacking_context_change_rebuilds_events_even_when_the_numeric_tree_survives() {
    struct Translucent<'a>(FixtureStyles<'a>);
    impl LayoutStyleResolver<u8> for Translucent<'_> {
        fn can_reuse_element_style(&mut self, node: u8, old: &ResolvedLayoutStyle) -> bool {
            node != 1 && self.0.can_reuse_element_style(node, old)
        }

        fn element_styles(
            &mut self,
            node: u8,
        ) -> Result<Option<ResolvedLayoutElementStyles>, LayoutError> {
            let styles = self.0.element_styles(node)?;
            if node != 1 {
                return Ok(styles);
            }
            let style = styles.unwrap().into_parts().0.with_opacity(0.5);
            Ok(Some(ResolvedLayoutElementStyles::from_primary(style)))
        }
    }
    let mut services = DocumentLayoutServices::default();
    let request = request(true).with_screen_paint(true);
    let before = siblings();
    let mut previous = before.cold(&mut services, request);
    let mut after = before.clone();
    after.set_size(1, 74., 20.);
    let prepared = prepare_layout_pass_reusing(
        &after,
        &mut Translucent(after.styles_since(&before)),
        request,
        previous.take_retained_layout(),
        Some(&[LayoutSourceChange::ElementStyle(1)]),
    )
    .unwrap();
    let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
    assert!(measured.numeric_metrics.reused_tree);
    assert!(measured.numeric_metrics.affected_count <= 3);
    let complete = finish_measured_screen_layout_pass(
        measured,
        &after,
        &mut NoEmbeddedFrames,
        crate::InlineSvgConsumers::default(),
        |visit| visit(&previous.tree),
    )
    .unwrap()
    .into_complete()
    .unwrap();
    let cold = build_layout_pass(
        &after,
        &mut Translucent(after.styles_since(&after)),
        &mut services,
        request,
    )
    .unwrap();
    assert_eq!(complete.boxes, cold.boxes);
    assert_eq!(complete.fragments, cold.fragments);
}
