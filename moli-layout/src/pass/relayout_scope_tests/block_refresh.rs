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
        assert!(prepared.world.ordinary_blocks);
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
        assert!(!prepared.world.ordinary_blocks);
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
