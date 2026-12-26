use super::*;

fn in_flow() -> Fixture {
    let mut fixture = Fixture::in_flow_panel(LayoutDisplay::Block);
    fixture.styles.get_mut(&3).unwrap().1 = Style::default();
    fixture.children.get_mut(&1).unwrap().push(5);
    fixture.set_size(5, 24., 14.);
    fixture
}

#[test]
fn parent_replays_only_while_auto_size_collapsed_margins_and_overflow_stay_local() {
    let request = request(true);
    let mut services = DocumentLayoutServices::default();
    let mut before = in_flow();
    let mut pass = before.cold(&mut services, request);
    for (width, height, top, expected) in [
        (31., 20., 0., ExpectedLayout::Subtree(3)),
        (31., 42., 0., ExpectedLayout::SubtreeFallback(3)),
        (54., 42., 0., ExpectedLayout::Subtree(3)),
        (54., 42., 4.5, ExpectedLayout::SubtreeFallback(3)),
        (31., 42., 4.5, ExpectedLayout::Subtree(3)),
        (211., 42., 4.5, ExpectedLayout::SubtreeFallback(3)),
        (27., 42., 4.5, ExpectedLayout::SubtreeFallback(3)),
    ] {
        let mut after = before.clone();
        after.set_size(4, width, height);
        after.styles.get_mut(&4).unwrap().1.margin.top = LengthPercentageAuto::length(top);
        pass = relayout(
            &before,
            &after,
            &mut pass,
            &[LayoutSourceChange::ElementStyle(4)],
            request,
            &mut services,
            expected,
        );
        before = after;
    }
}

#[test]
fn zero_height_flow_trial_uses_the_original_margin_collapse_context() {
    let request = request(true);
    let mut services = DocumentLayoutServices::default();
    let mut before = in_flow();
    before.set_size(4, 10., 0.);
    let margin = &mut before.styles.get_mut(&4).unwrap().1.margin;
    margin.top = LengthPercentageAuto::length(5.25);
    margin.bottom = LengthPercentageAuto::length(-3.5);
    let mut pass = before.cold(&mut services, request);
    let mut after = before.clone();
    after.set_size(4, 35., 0.);
    relayout(
        &before,
        &after,
        &mut pass,
        &[LayoutSourceChange::ElementStyle(4)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
}

#[test]
fn intrinsic_or_shared_float_inputs_and_wide_branches_do_not_speculate() {
    let request = request(true);
    let mut services = DocumentLayoutServices::default();
    let mut intrinsic = in_flow();
    intrinsic.styles.get_mut(&1).unwrap().1.size.width = Dimension::min_content();
    let mut floated = in_flow();
    floated.styles.get_mut(&5).unwrap().1.float = taffy::Float::Left;
    let mut wide = in_flow();
    for node in 10..110 {
        wide.children.get_mut(&3).unwrap().push(node);
        wide.set_size(node, 10., 1.);
    }
    for before in [intrinsic, floated, wide] {
        let mut pass = before.cold(&mut services, request);
        let mut after = before.clone();
        after.set_size(4, 32., 20.);
        relayout(
            &before,
            &after,
            &mut pass,
            &[LayoutSourceChange::ElementStyle(4)],
            request,
            &mut services,
            ExpectedLayout::Document,
        );
    }
}

#[test]
fn shrink_to_fit_ancestor_still_consumes_intrinsic_width() {
    let request = request(true);
    let mut services = DocumentLayoutServices::default();
    for inherited in [false, true] {
        let mut before = in_flow();
        before.set_size(4, 92., 20.);
        before.styles.get_mut(&1).unwrap().1.size.width = Dimension::auto();
        if inherited {
            before
                .styles
                .entry(0)
                .or_insert_with(|| (LayoutDisplay::Block, Style::default()))
                .1
                .justify_items = taffy::AlignItems::CENTER;
        } else {
            before.styles.get_mut(&1).unwrap().1.justify_self = Some(taffy::AlignSelf::CENTER);
        }
        let mut pass = before.cold(&mut services, request);
        let mut after = before.clone();
        after.set_size(4, 40., 20.);
        let prepared = prepare_layout_pass_reusing(
            &after,
            &mut after.styles_since(&before),
            request,
            pass.take_retained_layout(),
            Some(&[LayoutSourceChange::ElementStyle(4)]),
        )
        .unwrap();
        let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
        let count = measured.numeric_metrics.relayout_roots.len();
        finish_and_compare(measured, &after, request, &mut services);
        assert_eq!(count, 0);
    }
}

#[test]
fn disjoint_flow_trials_commit_or_retry_all_edits_together() {
    let request = request(true);
    let mut services = DocumentLayoutServices::default();
    let mut before = in_flow();
    before.children.get_mut(&1).unwrap().push(6);
    before.children.insert(6, vec![8]);
    before.set_size(8, 32., 20.);
    let mut pass = before.cold(&mut services, request);
    for (width, height, accepted) in [(36., 20., 2), (52., 35., 0), (75., 35., 2)] {
        let mut after = before.clone();
        after.set_size(4, width, 20.);
        after.set_size(8, width + 1., height);
        let changes = [
            LayoutSourceChange::ElementStyle(4),
            LayoutSourceChange::ElementStyle(8),
        ];
        let prepared = prepare_layout_pass_reusing(
            &after,
            &mut after.styles_since(&before),
            request,
            pass.take_retained_layout(),
            Some(&changes),
        )
        .unwrap();
        let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
        assert_eq!(measured.numeric_metrics.relayout_roots.len(), accepted);
        pass = finish_and_compare(measured, &after, request, &mut services);
        before = after;
    }
}

#[test]
fn accepted_flow_trial_invalidates_old_intrinsic_queries_but_preserves_sibling_caches() {
    use taffy::{CacheTree, LayoutInput, LayoutOutput, RunMode, SizingPurpose};
    let request = request(true);
    let mut services = DocumentLayoutServices::default();
    let mut before = in_flow();
    before.styles.get_mut(&1).unwrap().1.size = Size::auto();
    before.set_size(4, 92., 20.);
    let mut pass = before.cold(&mut services, request);
    let mut retained = pass.take_retained_layout().unwrap();
    let owner = retained.world.source_box(1).unwrap();
    let sibling = retained.world.source_box(5).unwrap();
    let input = LayoutInput {
        run_mode: RunMode::ComputeSize,
        sizing_purpose: SizingPurpose::IntrinsicContribution,
        ..LayoutInput::HIDDEN
    };
    for (id, width) in [(owner, 92.), (sibling, 24.)] {
        let size = Size { width, height: 20. };
        retained
            .world
            .cache_store(id.to_taffy(), &input, LayoutOutput::from_sizes(size, size));
        assert!(retained.world.cache_get(id.to_taffy(), &input).is_some());
    }
    let mut after = before.clone();
    after.set_size(4, 40., 20.);
    let prepared = prepare_layout_pass_reusing(
        &after,
        &mut after.styles_since(&before),
        request,
        Some(retained),
        Some(&[LayoutSourceChange::ElementStyle(4)]),
    )
    .unwrap();
    let mut measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
    assert_eq!(measured.numeric_metrics.relayout_roots.len(), 1);
    let world = &mut measured.prepared.world;
    assert!(world.cache_get(owner.to_taffy(), &input).is_none());
    assert!(world.cache_get(sibling.to_taffy(), &input).is_some());
    let mut pass = finish_and_compare(measured, &after, request, &mut services);

    let mut intrinsic = after.clone();
    intrinsic.styles.get_mut(&1).unwrap().1.size.width = Dimension::min_content();
    relayout(
        &after,
        &intrinsic,
        &mut pass,
        &[LayoutSourceChange::ElementStyle(1)],
        request,
        &mut services,
        ExpectedLayout::Document,
    );
}
