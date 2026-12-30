use super::*;

mod block_refresh;
mod document_output;

use std::collections::BTreeMap;

use crate::{
    LayoutDisplay, LayoutElementCategory, LayoutElementSemantics, LayoutNamespace, LayoutPoint,
    LayoutSourceKind, PaintColor, ResolvedLayoutElementStyles, ResolvedLayoutStyle,
};
use taffy::{Dimension, LengthPercentageAuto, Overflow, Position, Rect, Size, Style};

#[derive(Clone, Default)]
struct Fixture {
    children: BTreeMap<u8, Vec<u8>>,
    styles: BTreeMap<u8, (LayoutDisplay, Style<style::Atom>)>,
    replaced: BTreeMap<u8, crate::LayoutReplacedKind>,
    text: BTreeMap<u8, &'static str>,
    pseudos: BTreeMap<u8, &'static str>,
    scroll: BTreeMap<u8, LayoutPoint>,
}

fn size(width: f32, height: f32) -> Size<Dimension> {
    Size {
        width: Dimension::length(width),
        height: Dimension::length(height),
    }
}

fn absolute(width: f32, height: f32) -> Style<style::Atom> {
    Style {
        position: Position::Absolute,
        inset: Rect {
            left: LengthPercentageAuto::length(-0.009),
            top: LengthPercentageAuto::length(0.013),
            right: LengthPercentageAuto::auto(),
            bottom: LengthPercentageAuto::auto(),
        },
        size: size(width, height),
        ..Style::default()
    }
}

impl Fixture {
    fn panel(positioned: bool) -> Self {
        let mut fixture = Self {
            children: BTreeMap::from([(0, vec![1, 2]), (1, vec![3]), (2, vec![7]), (3, vec![4])]),
            ..Self::default()
        };
        fixture.styles.insert(
            1,
            (
                LayoutDisplay::Block,
                Style {
                    position: Position::Relative,
                    size: size(190.0, 100.0),
                    margin: Rect {
                        left: LengthPercentageAuto::length(0.013),
                        ..Style::<style::Atom>::default().margin
                    },
                    ..Style::default()
                },
            ),
        );
        fixture.styles.insert(
            2,
            (
                LayoutDisplay::Grid,
                Style {
                    size: size(160.0, 40.0),
                    grid_template_columns: vec![
                        taffy::style_helpers::fr(1.0),
                        taffy::style_helpers::fr(2.0),
                    ],
                    grid_template_column_names: vec![Vec::new(); 3],
                    ..Style::default()
                },
            ),
        );
        fixture.styles.insert(
            4,
            (
                LayoutDisplay::Block,
                Style {
                    size: size(20.0, 20.0),
                    ..Style::default()
                },
            ),
        );
        let panel = if positioned {
            (LayoutDisplay::Block, absolute(160.0, 80.0))
        } else {
            (
                LayoutDisplay::FlowRoot,
                Style {
                    size: size(160.0, 80.0),
                    overflow: taffy::Point {
                        x: Overflow::Hidden,
                        y: Overflow::Hidden,
                    },
                    ..Style::default()
                },
            )
        };
        fixture.styles.insert(3, panel);
        fixture
    }

    fn in_flow_panel(display: LayoutDisplay) -> Self {
        let mut fixture = Self::panel(false);
        let (panel_display, style) = fixture.styles.get_mut(&3).unwrap();
        *panel_display = display;
        if matches!(display, LayoutDisplay::Flex | LayoutDisplay::Grid) {
            style.overflow = taffy::Point {
                x: Overflow::Visible,
                y: Overflow::Visible,
            };
        }
        fixture
    }

    fn set_size(&mut self, node: u8, width: f32, height: f32) {
        self.styles
            .entry(node)
            .or_insert_with(|| (LayoutDisplay::Block, Style::default()))
            .1
            .size = size(width, height);
    }

    fn cold(
        &self,
        services: &mut DocumentLayoutServices,
        request: LayoutPassRequest,
    ) -> LayoutPassResult<u8> {
        build_layout_pass(self, &mut self.styles_since(self), services, request).unwrap()
    }

    fn styles_since<'a>(&'a self, previous: &'a Self) -> FixtureStyles<'a> {
        FixtureStyles {
            previous,
            current: self,
        }
    }
}

impl LayoutSource for Fixture {
    type NodeId = u8;
    type ChildIter<'a> = std::iter::Copied<std::slice::Iter<'a, u8>>;

    fn root(&self) -> u8 {
        0
    }

    fn flat_parent(&self, node: u8) -> Option<u8> {
        self.children
            .iter()
            .find_map(|(&parent, children)| children.contains(&node).then_some(parent))
    }

    fn flat_children(&self, node: u8) -> Self::ChildIter<'_> {
        self.children
            .get(&node)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .copied()
    }

    fn node_kind(&self, node: u8) -> LayoutSourceKind {
        if self.text.contains_key(&node) {
            LayoutSourceKind::Text
        } else {
            LayoutSourceKind::Element
        }
    }

    fn element_semantics(&self, node: u8) -> Option<LayoutElementSemantics> {
        (self.node_kind(node) == LayoutSourceKind::Element).then(|| {
            let replaced = self.replaced.get(&node).copied();
            let (namespace, name) = match replaced {
                Some(crate::LayoutReplacedKind::Svg) => (LayoutNamespace::Svg, "svg"),
                Some(crate::LayoutReplacedKind::Frame) => (LayoutNamespace::Html, "iframe"),
                _ => (LayoutNamespace::Html, "div"),
            };
            LayoutElementSemantics::new(namespace, name, LayoutElementCategory::Generic, replaced)
        })
    }

    fn text(&self, node: u8) -> Option<&str> {
        self.text.get(&node).copied()
    }

    fn label(&self, node: u8) -> String {
        format!("node-{node}")
    }

    fn scroll_offset(&self, node: u8) -> LayoutPoint {
        self.scroll.get(&node).copied().unwrap_or_default()
    }
}

struct FixtureStyles<'a> {
    previous: &'a Fixture,
    current: &'a Fixture,
}

impl LayoutStyleResolver<u8> for FixtureStyles<'_> {
    fn element_styles(
        &mut self,
        node: u8,
    ) -> Result<Option<ResolvedLayoutElementStyles>, LayoutError> {
        let (display, style) = self
            .current
            .styles
            .get(&node)
            .cloned()
            .unwrap_or((LayoutDisplay::Block, Style::default()));
        let pseudo = self.current.pseudos.get(&node).map(|&text| {
            ResolvedLayoutStyle::synthetic(
                LayoutDisplay::Inline,
                Style::default(),
                PaintColor::TRANSPARENT,
            )
            .with_generated_text(text)
        });
        Ok(Some(ResolvedLayoutElementStyles::new(
            ResolvedLayoutStyle::synthetic(display, style, PaintColor::TRANSPARENT),
            pseudo,
            None,
        )))
    }

    fn can_reuse_element_style(&mut self, node: u8, _: &ResolvedLayoutStyle) -> bool {
        !self.current.pseudos.contains_key(&node)
            && self.previous.styles.get(&node) == self.current.styles.get(&node)
    }
}

fn request(scrollbars_hidden: bool) -> LayoutPassRequest {
    LayoutPassRequest::new(LayoutViewport::new(320, 200, 1.0), LayoutFlushReason::Test)
        .with_retained_layout_world()
        .with_environment(crate::LayoutEnvironment { scrollbars_hidden })
}

#[test]
fn identical_paragraphs_share_lines_but_keep_their_own_sources() {
    let mut fixture = Fixture {
        children: BTreeMap::from([(0, vec![1, 4, 7, 10, 13])]),
        ..Fixture::default()
    };
    for row in [1, 4, 7, 10, 13] {
        fixture.children.insert(row, vec![row + 1]);
        fixture.children.insert(row + 1, vec![row + 2]);
        fixture
            .styles
            .insert(row + 1, (LayoutDisplay::Inline, Style::default()));
        fixture.text.insert(row + 2, "alpha beta gamma");
    }
    // The first row has different line constraints. The next two must
    // still find each other within the same group of shaped paragraphs.
    fixture.set_size(1, 60.0, 40.0);
    fixture.styles.get_mut(&11).unwrap().1.padding.left = taffy::LengthPercentage::length(5.0);
    fixture.text.insert(15, "other text");
    let mut services = DocumentLayoutServices::default();
    let request = request(true).with_published_paint(true);
    let mut pass = fixture.cold(&mut services, request);
    let retained = pass.take_retained_layout().unwrap();
    let world = &retained.world;
    let context = |row| {
        world.boxes[world.source_box(row).unwrap()]
            .inline_layout
            .as_ref()
            .unwrap()
    };
    let lines = |row| &**context(row).laid_out.as_ref().unwrap();
    assert!(std::ptr::eq(lines(7), lines(4)));
    assert_ne!(context(7).style_parents, context(4).style_parents);
    assert_eq!(
        context(4).source_map[0].box_id,
        world.source_box(6).unwrap()
    );
    for row in [1, 10, 13] {
        assert!(!std::ptr::eq(lines(7), lines(row)), "row {row}");
    }

    // A subsequent measurement must not overwrite either accepted layout.
    let width = lines(4).width();
    let mut probe = context(7).laid_out.clone().unwrap();
    probe.begin_probe().1.break_all_lines(Some(5.0));
    assert!(!std::ptr::eq(&*probe, lines(7)));
    assert_eq!(lines(4).width(), width);
}

#[test]
fn published_paint_keeps_inline_text_independently_of_numeric_reuse() {
    let atomic = (
        LayoutDisplay::InlineBlock,
        Style {
            size: size(30.0, 10.0),
            ..Style::default()
        },
    );
    let fixture = Fixture {
        children: BTreeMap::from([(0, vec![1, 2]), (1, vec![3, 4]), (2, vec![5])]),
        styles: BTreeMap::from([(3, atomic.clone()), (5, atomic)]),
        text: BTreeMap::from([(4, "Mixed inline content")]),
        ..Fixture::default()
    };
    let mut services =
        DocumentLayoutServices::with_system_font_policy(crate::SystemFontPolicy::Disabled);
    let mut retained = fixture
        .cold(&mut services, request(true).with_published_paint(true))
        .take_retained_layout()
        .expect("reusable layout");
    let mixed = retained.world.source_box(1).unwrap();
    let atomic_only = retained.world.source_box(2).unwrap();
    let numeric = retained.world.inline_numeric_reuse.as_ref().unwrap();
    assert!(!numeric.contains(mixed));
    assert!(!numeric.contains(atomic_only));
    assert!(retained.has_paint());

    let accepted_lines = |retained: &RetainedLayoutWorld<u8>, id: crate::LayoutBoxId| {
        retained.world.boxes[id]
            .inline_layout
            .as_ref()
            .unwrap()
            .laid_out
            .is_some()
    };
    assert!(accepted_lines(&retained, mixed));
    assert!(!accepted_lines(&retained, atomic_only));

    retained.discard_paint();
    assert!(!accepted_lines(&retained, mixed));
}

#[derive(Clone, Copy)]
enum ExpectedLayout {
    Document,
    Subtree(u8),
    SubtreeFallback(u8),
}

#[track_caller]
fn relayout(
    before: &Fixture,
    after: &Fixture,
    previous: &mut LayoutPassResult<u8>,
    changes: &[LayoutSourceChange<u8>],
    request: LayoutPassRequest,
    services: &mut DocumentLayoutServices,
    expected: ExpectedLayout,
) -> LayoutPassResult<u8> {
    let prepared = prepare_layout_pass_reusing(
        after,
        &mut after.styles_since(before),
        request,
        Some(previous.take_retained_layout().unwrap()),
        Some(changes),
    )
    .unwrap();
    let planned_root = match &prepared.numeric_plan {
        NumericLayoutPlan::Document(_) => None,
        NumericLayoutPlan::Scoped(scopes, _) => match scopes.as_slice() {
            [BoxScope::Inline(_)] => None,
            [scope] => Some(scope.root()),
            _ => panic!("expected a single root"),
        },
    };
    match expected {
        ExpectedLayout::Document => assert_eq!(planned_root, None),
        ExpectedLayout::Subtree(node) | ExpectedLayout::SubtreeFallback(node) => assert_eq!(
            planned_root,
            prepared.world.source_box(node),
            "selected root for node {node}"
        ),
    }
    let measured = measure_prepared_layout_pass(prepared, services).unwrap();
    let actual_root = measured.numeric_metrics.relayout_roots.first().map(|&id| {
        assert_eq!(measured.numeric_metrics.pass_count, 1);
        measured.prepared.world.boxes[id].source.unwrap()
    });
    let expected_root = match expected {
        ExpectedLayout::Subtree(node) => Some(node),
        ExpectedLayout::Document | ExpectedLayout::SubtreeFallback(_) => None,
    };
    assert_eq!(actual_root, expected_root);
    finish_and_compare(measured, after, request, services)
}

#[track_caller]
fn finish_and_compare(
    measured: MeasuredLayoutPass<u8>,
    source: &Fixture,
    request: LayoutPassRequest,
    services: &mut DocumentLayoutServices,
) -> LayoutPassResult<u8> {
    let retained = finish_measured_layout_pass(
        measured,
        source,
        &mut NoEmbeddedFrames,
        crate::InlineSvgConsumers::default(),
    )
    .unwrap();
    let exact = source.cold(services, request);
    assert_eq!(
        retained.answer_query(&crate::LayoutQuery::DocumentMetrics),
        exact.answer_query(&crate::LayoutQuery::DocumentMetrics),
    );
    for node in 0..=17 {
        assert_eq!(
            retained.box_model_for_source(node),
            exact.box_model_for_source(node),
            "box model for {node}"
        );
        assert_eq!(
            retained.client_rects_for_source(node),
            exact.client_rects_for_source(node),
            "client rects for {node}"
        );
        assert_eq!(
            retained.element_metrics_for_source(node),
            exact.element_metrics_for_source(node),
            "element metrics for {node}"
        );
        assert_eq!(
            retained.used_grid_tracks_for_source(node),
            exact.used_grid_tracks_for_source(node),
            "Grid tracks for {node}"
        );
    }
    retained
}

#[test]
fn separate_boundaries_replay_once_each_and_fall_back_as_a_batch() {
    let request = request(true).with_published_paint(true);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(false);
    before.children.get_mut(&1).unwrap().push(5);
    before.children.insert(5, vec![6]);
    before
        .styles
        .insert(5, (LayoutDisplay::Block, absolute(70.0, 40.0)));
    before.set_size(6, 42.0, 20.0);
    let mut pass = before.cold(&mut services, request);
    for (width, change_owner) in [(50., false), (200., false), (23., true)] {
        let mut after = before.clone();
        after.set_size(4, width, 16.);
        after.set_size(6, width + 10., 25.);
        if change_owner {
            // The second root loses its accepted positioning inputs.
            after.styles.get_mut(&5).unwrap().1.position = Position::Static;
        }
        let changes = [
            LayoutSourceChange::Node(4),
            LayoutSourceChange::Node(5),
            LayoutSourceChange::ElementStyle(6),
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
        let roots: Vec<_> = measured
            .numeric_metrics
            .relayout_roots
            .iter()
            .map(|&id| measured.prepared.world.boxes[id].source.unwrap())
            .collect();
        if change_owner {
            assert!(roots.is_empty());
        } else {
            assert_eq!(roots, [3, 5]);
        }
        pass = finish_and_compare(measured, &after, request, &mut services);
        assert_eq!(pass.metrics.subtree_layout_root_count, roots.len());
        before = after;
    }
}

#[test]
fn accepted_inline_static_position_survives_measurement_and_retained_layout() {
    let request =
        LayoutPassRequest::with_paint(LayoutViewport::new(320, 200, 1.0), LayoutFlushReason::Test)
            .with_retained_layout_world();
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture {
        children: BTreeMap::from([(0, vec![6, 5]), (6, vec![1]), (1, vec![2, 3]), (3, vec![4])]),
        styles: BTreeMap::from([
            (2, (LayoutDisplay::InlineBlock, Style::default())),
            (
                3,
                (
                    LayoutDisplay::InlineBlock,
                    Style {
                        position: Position::Absolute,
                        ..Style::default()
                    },
                ),
            ),
            (
                6,
                (
                    LayoutDisplay::Flex,
                    Style {
                        position: Position::Relative,
                        size: size(200.0, 60.0),
                        ..Style::default()
                    },
                ),
            ),
        ]),
        text: BTreeMap::from([(4, "Positioned text")]),
        ..Fixture::default()
    };
    before.set_size(1, 200.0, 60.0);
    before.set_size(2, 80.0, 20.0);
    before.set_size(5, 80.0, 20.0);

    let mut initial = before.cold(&mut services, request);
    let mut reused = relayout(
        &before,
        &before,
        &mut initial,
        &[],
        request,
        &mut services,
        ExpectedLayout::Document,
    );
    let mut retained = reused.take_retained_layout().unwrap();
    let world = &mut retained.world;
    let producer = world.source_box(1).unwrap();
    let child = world.source_box(3).unwrap();
    let owner = world.source_box(6).unwrap();
    let static_position = world.inline_static_positions[&child];
    let accepted_geometry = world.boxes[child].unrounded_layout;
    assert_eq!(static_position.owner, producer);
    assert_eq!(world.boxes[child].layout_parent, Some(owner));

    // On the same prepared tree, force the owner to solve the positioned
    // child again while leaving its independent IFC producer cacheable.
    let prepared = prepare_world_layout(world, request.viewport, true).unwrap();
    prepared.invalidate_cached_layout_paths(world, &[owner]);
    world.boxes[child].unrounded_layout.location.x = -100.0;
    world.track_retained_cache_reads();
    compute_full_numeric_layout(world, request.viewport);
    assert!(world.retained_final_layout_hit(producer));
    world.finish_retained_cache_reads();
    assert_eq!(world.inline_static_positions[&child], static_position);
    assert_eq!(world.boxes[child].unrounded_layout, accepted_geometry);

    let probe = taffy::LayoutInput {
        run_mode: taffy::RunMode::ComputeSize,
        sizing_mode: taffy::SizingMode::ContentSize,
        parent_size: Size {
            width: Some(50.0),
            height: None,
        },
        available_space: Size {
            width: taffy::AvailableSpace::Definite(50.0),
            height: taffy::AvailableSpace::MaxContent,
        },
        ..taffy::LayoutInput::HIDDEN
    };
    world.measure_complete_layout(producer.to_taffy(), probe, None);
    assert_eq!(world.inline_static_positions[&child], static_position);
    assert_eq!(world.boxes[child].unrounded_layout, accepted_geometry);

    let mut after = before.clone();
    after.set_size(2, 40.0, 20.0);
    let prepared = prepare_layout_pass_reusing(
        &after,
        &mut after.styles_since(&before),
        request,
        Some(retained),
        Some(&[LayoutSourceChange::ElementStyle(2)]),
    )
    .unwrap();
    let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
    let updated = finish_and_compare(measured, &after, request, &mut services);
    let bounds = updated
        .box_model_for_source(3)
        .unwrap()
        .border
        .bounding_rect();
    assert_eq!(bounds.x, 40.0);
    let point = LayoutPoint::new(bounds.x + 1.0, bounds.y + 1.0);
    assert_eq!(updated.hit_test(point, true).unwrap().source, 4);
    assert_eq!(
        updated.paint_snapshot().unwrap().fragments,
        after
            .cold(&mut services, request)
            .paint_snapshot()
            .unwrap()
            .fragments
    );
}

#[test]
fn relayout_scope_retains_outside_geometry_across_child_insertion() {
    let mut before = Fixture::panel(true);
    let wrapper = &mut before.styles.get_mut(&1).unwrap().1;
    wrapper.size = size(200.0, 90.0);
    wrapper.margin.left = LengthPercentageAuto::length(0.012);
    wrapper.inset.top = LengthPercentageAuto::length(0.009);
    before.set_size(2, 180.0, 40.0);
    let zero = LengthPercentageAuto::length(0.0);
    before.styles.insert(
        3,
        (
            LayoutDisplay::Flex,
            Style {
                position: Position::Absolute,
                inset: Rect {
                    left: LengthPercentageAuto::length(0.006),
                    right: zero,
                    top: zero,
                    bottom: zero,
                },
                ..Style::default()
            },
        ),
    );
    before.styles.insert(
        4,
        (
            LayoutDisplay::Flex,
            Style {
                size: size(100.0, 40.0),
                ..Style::default()
            },
        ),
    );
    before.children.insert(4, vec![5]);
    before.set_size(5, 20.007, 20.011);
    before.set_size(7, 20.007, 20.011);
    let mut after = before.clone();
    // Whitespace between flex items is built and then discarded during
    // normalization. A later refresh must not pick up its retired box.
    after.children.get_mut(&4).unwrap().extend([8, 6]);
    after.text.insert(8, " ");
    after.set_size(6, 20.007, 20.011);

    for retain_paint in [false, true] {
        let request = request(true)
            .with_scroll_projection(true)
            .with_screen_paint(retain_paint);
        let mut services =
            DocumentLayoutServices::with_system_font_policy(crate::SystemFontPolicy::Disabled);
        let prior = before
            .cold(&mut services, request)
            .take_retained_layout()
            .unwrap();
        // A geometry-only first layout does not preallocate the index.
        assert_eq!(prior.output.is_some(), retain_paint);
        // Asking for a screenshot later cannot restore missing paint inputs
        // outside the edited subtree.
        let request = request.with_published_paint(true);
        let outside = prior.world.source_box(2).unwrap();
        let root = prior.world.source_box(3).unwrap();
        let prepared = prepare_layout_pass_reusing(
            &after,
            &mut after.styles_since(&before),
            request,
            Some(prior),
            Some(&[LayoutSourceChange::Node(4)]),
        )
        .unwrap();
        assert!(
            matches!(&prepared.numeric_plan, NumericLayoutPlan::Scoped(scopes, _) if matches!(scopes.as_slice(), [BoxScope::Boundary(scope)] if scope.root == root))
        );
        assert_eq!(prepared.world.source_box(2), Some(outside));
        assert_eq!(prepared.world.source_box(8), None);
        let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
        assert_eq!(measured.numeric_metrics.relayout_roots, [root]);
        assert_eq!(measured.numeric_metrics.pass_count, 1);
        let measured = measured.with_publication_request(request).unwrap();
        let mut retained = finish_and_compare(measured, &after, request, &mut services);
        assert!(retained.used_grid_tracks_for_source(2).is_some());
        let work = retained.take_retained_layout().unwrap();
        assert!(
            work.output
                .as_deref()
                .is_some_and(RetainedOutput::has_index)
        );
        assert_eq!(work.has_paint(), retain_paint);
        assert_eq!(work.has_full_paint(), retain_paint);
    }
}

/// Carry one publication through the edits and compare every step to cold layout.
#[track_caller]
fn check_edits<'a>(
    mut before: &'a Fixture,
    edits: &[(&'a Fixture, &[LayoutSourceChange<u8>], ExpectedLayout)],
) -> LayoutPassResult<u8> {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let mut result = before.cold(&mut services, request);
    for &(after, changes, expected) in edits {
        result = relayout(
            before,
            after,
            &mut result,
            changes,
            request,
            &mut services,
            expected,
        );
        before = after;
    }
    result
}

#[test]
fn first_positioned_child_uses_the_current_containing_block_without_a_prior_boundary() {
    for position in [Position::Relative, Position::Static] {
        let mut hidden = Fixture::panel(true);
        hidden.children.insert(0, vec![1]);
        hidden.children.insert(1, vec![6, 8]);
        hidden.children.insert(6, vec![3, 5]);
        hidden.set_size(5, 40., 35.);
        let owner = &mut hidden.styles.get_mut(&1).unwrap().1;
        owner.position = position;
        owner.border = Rect::length(3.5);
        let (display, style) = hidden.styles.get_mut(&3).unwrap();
        *display = LayoutDisplay::None;
        style.inset.left = LengthPercentageAuto::percent(0.5);
        style.inset.top = LengthPercentageAuto::percent(0.25);
        let mut open = hidden.clone();
        open.styles.get_mut(&3).unwrap().0 = LayoutDisplay::Block;
        let mut resized = hidden.clone();
        resized.set_size(1, 287., 163.);
        let mut reopened = resized.clone();
        reopened.styles.get_mut(&3).unwrap().0 = LayoutDisplay::Block;

        let toggle = &[LayoutSourceChange::Node(3)];
        let resize = &[LayoutSourceChange::ElementStyle(1)];
        check_edits(
            &hidden,
            &[
                (&open, toggle, ExpectedLayout::Subtree(3)),
                (&hidden, toggle, ExpectedLayout::Subtree(6)),
                (&resized, resize, ExpectedLayout::Document),
                (&reopened, toggle, ExpectedLayout::Subtree(3)),
            ],
        );
    }
}

#[test]
fn positioned_switch_can_change_containing_blocks() {
    let mut before = Fixture::panel(true);
    before.children.insert(0, vec![1, 6, 2]);
    before.children.insert(6, vec![5, 8]);
    before.styles.insert(
        6,
        (
            LayoutDisplay::Block,
            Style {
                position: Position::Relative,
                size: size(265., 120.),
                ..Style::default()
            },
        ),
    );
    let mut next = absolute(80., 16.);
    next.inset.left = LengthPercentageAuto::percent(0.4);
    before.styles.insert(5, (LayoutDisplay::None, next));
    let mut after = before.clone();
    after.styles.get_mut(&3).unwrap().0 = LayoutDisplay::None;
    after.styles.get_mut(&5).unwrap().0 = LayoutDisplay::Block;
    let changes = [
        LayoutSourceChange::Subtree(3),
        LayoutSourceChange::Subtree(5),
    ];
    check_edits(
        &before,
        &[
            (&after, &changes, ExpectedLayout::Subtree(5)),
            (&before, &changes, ExpectedLayout::Subtree(3)),
        ],
    );
}

#[test]
fn positioned_insertions_with_static_anchors_or_unrelated_changes_use_document_layout() {
    let mut hidden = Fixture::panel(true);
    hidden.styles.get_mut(&3).unwrap().0 = LayoutDisplay::None;
    let mut open = hidden.clone();
    open.styles.get_mut(&3).unwrap().0 = LayoutDisplay::Block;
    open.styles.get_mut(&3).unwrap().1.inset.top = LengthPercentageAuto::auto();
    let toggle = LayoutSourceChange::Node(3);
    check_edits(&hidden, &[(&open, &[toggle], ExpectedLayout::Document)]);

    open.styles.get_mut(&3).unwrap().1.inset.top = LengthPercentageAuto::length(4.);
    open.set_size(7, 85., 32.);
    let both = [toggle, LayoutSourceChange::Node(7)];
    check_edits(&hidden, &[(&open, &both, ExpectedLayout::Document)]);
}

#[test]
fn positioned_edits_follow_current_order_across_rendered_siblings() {
    for middle in [
        LayoutDisplay::None,
        LayoutDisplay::Block,
        LayoutDisplay::Contents,
    ] {
        let mut before = Fixture::panel(true);
        before.children.insert(1, vec![3, 6, 5]);
        before.children.insert(6, vec![8]);
        before.children.insert(5, vec![9]);
        before.styles.insert(6, (middle, Style::default()));
        before
            .styles
            .insert(5, (LayoutDisplay::None, absolute(95., 40.)));
        let mut after = before.clone();
        after.styles.get_mut(&3).unwrap().0 = LayoutDisplay::None;
        after.styles.get_mut(&5).unwrap().0 = LayoutDisplay::Block;
        let changes = [
            LayoutSourceChange::Subtree(5),
            LayoutSourceChange::Subtree(3),
        ];
        let mut updated = check_edits(&before, &[(&after, &changes, ExpectedLayout::Subtree(5))]);
        assert!(updated.source_output(3).is_none());
        assert!(updated.source_output(4).is_none());
        assert!(updated.source_output(5).is_some());
        assert!(updated.source_output(9).is_some());
        assert!(updated.metrics.retained_numeric_tree);
        let retained = updated.take_retained_layout().unwrap();
        let world = &retained.world;
        let parent = &world.boxes[world.source_box(1).unwrap()];
        let new = world.source_box(5).unwrap();
        let order = match middle {
            LayoutDisplay::Block => vec![world.source_box(6).unwrap(), new],
            LayoutDisplay::Contents => vec![world.source_box(8).unwrap(), new],
            _ => vec![new],
        };
        assert_eq!(parent.children, order);
        assert_eq!(parent.layout_children, order);
    }
}

#[test]
fn closing_then_reopening_a_positioned_boundary_recomputes_overflow() {
    for position in [Position::Relative, Position::Static] {
        check_positioned_boundary_overflow(position);
    }
}

fn check_positioned_boundary_overflow(position: Position) {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let mut open = Fixture::panel(true);
    open.styles.get_mut(&1).unwrap().1.position = position;
    open.children.insert(1, vec![3, 5, 6]);
    open.children.insert(5, vec![9]);
    open.styles
        .insert(5, (LayoutDisplay::None, absolute(210., 40.)));
    open.set_size(3, 355., 50.);
    let mut initial = open.cold(&mut services, request);
    let mut closed = open.clone();
    closed.styles.get_mut(&3).unwrap().0 = LayoutDisplay::None;
    let mut hidden = relayout(
        &open,
        &closed,
        &mut initial,
        &[LayoutSourceChange::Node(3)],
        request,
        &mut services,
        ExpectedLayout::Subtree(1),
    );
    assert!(hidden.source_output(3).is_none());
    let mut reopened = closed.clone();
    reopened.styles.get_mut(&5).unwrap().0 = LayoutDisplay::Block;
    let visible = relayout(
        &closed,
        &reopened,
        &mut hidden,
        &[LayoutSourceChange::Node(5)],
        request,
        &mut services,
        ExpectedLayout::Subtree(5),
    );
    assert!(visible.source_output(3).is_none());
    assert!(visible.source_output(5).is_some());
}

#[test]
fn root_child_insertion_and_removal_replay_the_absolute_boundary() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let before = Fixture::panel(true);
    let mut initial = before.cold(&mut services, request);
    let mut after = before.clone();
    after.children.get_mut(&3).unwrap().push(5);
    after.set_size(5, 15.0, 25.0);
    let mut inserted = relayout(
        &before,
        &after,
        &mut initial,
        &[LayoutSourceChange::Node(3)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
    assert!(inserted.used_size_for_source(5).is_some());
    let removed = relayout(
        &after,
        &before,
        &mut inserted,
        &[LayoutSourceChange::Node(3)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
    assert!(removed.source_output(5).is_none());
}

#[test]
fn fixed_size_scrolling_block_replays_descendant_and_child_list_edits() {
    check_fixed_size_in_flow_edits(LayoutDisplay::Block);
}

#[test]
fn fixed_size_flex_replays_descendant_and_child_list_edits() {
    check_fixed_size_in_flow_edits(LayoutDisplay::Flex);
}

#[test]
fn fixed_size_grid_replays_descendant_and_child_list_edits() {
    check_fixed_size_in_flow_edits(LayoutDisplay::Grid);
}

fn check_fixed_size_in_flow_edits(display: LayoutDisplay) {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::in_flow_panel(display);
    if display == LayoutDisplay::Grid {
        before.styles.get_mut(&3).unwrap().1.grid_template_columns =
            vec![taffy::style_helpers::length(48.0); 2];
    }
    let mut initial = before.cold(&mut services, request);
    let outside = initial.box_model_for_source(2).unwrap();
    let panel = initial.box_model_for_source(3).unwrap();

    let mut wider = before.clone();
    wider.set_size(4, 32.0, 20.0);
    let mut retained = relayout(
        &before,
        &wider,
        &mut initial,
        &[LayoutSourceChange::ElementStyle(4)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
    assert!(retained.metrics.retained_numeric_tree);
    assert!(retained.metrics.reused_overflow_projection);
    assert_eq!(
        retained
            .element_metrics_for_source(4)
            .unwrap()
            .offset_size
            .width,
        32.0
    );

    let mut inserted = wider.clone();
    inserted.children.get_mut(&3).unwrap().push(5);
    inserted.set_size(5, 28.0, 20.0);
    for (from, to, has_inserted_child) in [(&wider, &inserted, true), (&inserted, &wider, false)] {
        retained = relayout(
            from,
            to,
            &mut retained,
            &[LayoutSourceChange::Node(3)],
            request,
            &mut services,
            ExpectedLayout::Subtree(3),
        );
        assert!(retained.metrics.retained_numeric_tree);
        assert_eq!(retained.source_output(5).is_some(), has_inserted_child);
        assert_eq!(retained.box_model_for_source(2), Some(outside));
        assert_eq!(retained.box_model_for_source(3), Some(panel));
    }
}

#[test]
fn ordinary_block_requires_an_independent_formatting_context() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    for overflow in [Overflow::Visible, Overflow::Clip] {
        let mut before = Fixture::in_flow_panel(LayoutDisplay::Block);
        before.styles.get_mut(&3).unwrap().1.overflow = taffy::Point {
            x: overflow,
            y: overflow,
        };
        let mut initial = before.cold(&mut services, request);
        let mut after = before.clone();
        after.set_size(4, 32.0, 20.0);
        relayout(
            &before,
            &after,
            &mut initial,
            &[LayoutSourceChange::ElementStyle(4)],
            request,
            &mut services,
            ExpectedLayout::Document,
        );
    }
}

#[test]
fn in_flow_scrollbar_boundaries_keep_document_reuse() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    for display in [
        LayoutDisplay::Block,
        LayoutDisplay::Flex,
        LayoutDisplay::Grid,
    ] {
        let mut before = Fixture::in_flow_panel(display);
        before.styles.get_mut(&3).unwrap().1.overflow.y = Overflow::Scroll;
        let mut initial = before.cold(&mut services, request);
        let mut after = before.clone();
        after.children.get_mut(&3).unwrap().push(5);
        after.set_size(5, 28.0, 20.0);
        relayout(
            &before,
            &after,
            &mut initial,
            &[LayoutSourceChange::Node(3)],
            request,
            &mut services,
            ExpectedLayout::Document,
        );
    }
}

#[test]
fn in_flow_boundaries_replay_resolved_block_sizes() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let fixed = size(160.0, 80.0);
    for display in [
        LayoutDisplay::Block,
        LayoutDisplay::FlowRoot,
        LayoutDisplay::Flex,
        LayoutDisplay::Grid,
    ] {
        for panel_size in [
            Size {
                width: Dimension::auto(),
                ..fixed
            },
            Size {
                height: Dimension::auto(),
                ..fixed
            },
            Size {
                width: Dimension::percent(0.5),
                ..fixed
            },
            Size::auto(),
        ] {
            let mut before = Fixture::in_flow_panel(display);
            before.styles.get_mut(&3).unwrap().1.size = panel_size;
            let mut initial = before.cold(&mut services, request);
            let mut after = before.clone();
            after.set_size(4, 32.0, 20.0);
            relayout(
                &before,
                &after,
                &mut initial,
                &[LayoutSourceChange::ElementStyle(4)],
                request,
                &mut services,
                ExpectedLayout::Subtree(3),
            );
        }
    }
}

#[test]
fn inner_auto_height_growth_stays_inside_an_existing_fixed_boundary() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::in_flow_panel(LayoutDisplay::FlowRoot);
    before.children.insert(3, vec![5]);
    before.children.insert(5, vec![4]);
    before
        .styles
        .insert(5, (LayoutDisplay::FlowRoot, Style::default()));
    let mut retained = before.cold(&mut services, request);
    let mut after = before.clone();
    after.set_size(4, 35.0, 40.0);
    relayout(
        &before,
        &after,
        &mut retained,
        &[LayoutSourceChange::ElementStyle(4)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
}

#[test]
fn intrinsic_width_dependencies_still_require_the_parent_solve() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    for node in [1, 3] {
        let mut before = Fixture::in_flow_panel(LayoutDisplay::Flex);
        before.styles.get_mut(&3).unwrap().1.size = Size::auto();
        before.styles.get_mut(&node).unwrap().1.size.width = Dimension::min_content();
        let mut initial = before.cold(&mut services, request);
        let mut after = before.clone();
        after.set_size(4, 32.0, 20.0);
        relayout(
            &before,
            &after,
            &mut initial,
            &[LayoutSourceChange::ElementStyle(4)],
            request,
            &mut services,
            ExpectedLayout::Document,
        );
    }
}

#[test]
fn changing_an_auto_height_reflows_siblings_then_resumes_local_layout() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::in_flow_panel(LayoutDisplay::Grid);
    before.styles.get_mut(&3).unwrap().1.size = Size::auto();
    before.children.get_mut(&1).unwrap().push(5);
    before.set_size(5, 24.0, 14.0);
    let mut retained = before.cold(&mut services, request);
    for (width, height, expected) in [
        (32.0, 20.0, ExpectedLayout::Subtree(3)),
        (32.0, 42.0, ExpectedLayout::SubtreeFallback(3)),
        (45.0, 42.0, ExpectedLayout::Subtree(3)),
        (45.0, 20.0, ExpectedLayout::SubtreeFallback(3)),
    ] {
        let mut after = before.clone();
        after.set_size(4, width, height);
        retained = relayout(
            &before,
            &after,
            &mut retained,
            &[LayoutSourceChange::ElementStyle(4)],
            request,
            &mut services,
            expected,
        );
        before = after;
    }
}

#[test]
fn document_refresh_rebuilds_mixed_flow_when_absolute_box_enters_flow() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(true);
    before.children.insert(1, vec![8, 3, 9]);
    before.text.extend([(8, "before"), (9, "after")]);
    let retained = before
        .cold(&mut services, request)
        .take_retained_layout()
        .unwrap();
    let parent = retained.world.source_box(1).unwrap();
    assert!(retained.world.boxes[parent].inline_formatting_context);

    let mut after = before.clone();
    after.styles.get_mut(&3).unwrap().1.position = Position::Static;
    let prepared = prepare_layout_pass_reusing(
        &after,
        &mut after.styles_since(&before),
        request,
        Some(retained),
        Some(&[LayoutSourceChange::ElementStyle(3)]),
    )
    .unwrap();
    assert_eq!(prepared.world.source_box(1), Some(parent));
    assert!(!prepared.world.boxes[parent].inline_formatting_context);
}

#[test]
fn document_refresh_reuses_nested_absolute_boxes_and_updates_their_owner() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(true);
    // Include document-root damage below to exercise the document refresh path.
    before.styles.get_mut(&2).unwrap().1.size.height = Dimension::auto();
    before.styles.get_mut(&3).unwrap().1.size.width = Dimension::auto();
    before.children.insert(4, vec![5]);
    before.children.insert(5, vec![6]);
    let mut nested_style = absolute(30.0, 20.0);
    nested_style.size.width = Dimension::auto();
    before
        .styles
        .insert(5, (LayoutDisplay::Block, nested_style));
    before.set_size(6, 23.0, 12.0);
    let mut initial = before.cold(&mut services, request);
    let mut retained = initial.take_retained_layout().unwrap();
    let ids = [3, 4, 5, 6].map(|node| retained.world.source_box(node).unwrap());
    let [panel, wrapper, nested, _] = ids;
    assert_eq!(retained.world.boxes[nested].layout_parent, Some(panel));

    let mut outside_edit = before.clone();
    outside_edit.set_size(7, 45.0, 22.0);
    let mut resized = outside_edit.clone();
    resized.styles.get_mut(&5).unwrap().1.size.width = Dimension::length(42.0);
    let mut new_owner = resized.clone();
    new_owner.styles.get_mut(&4).unwrap().1.position = Position::Relative;

    for (after, changed, owner, expected_width) in [
        (outside_edit, 7, panel, None),
        (resized, 5, panel, Some(42.0)),
        (new_owner, 4, wrapper, Some(42.0)),
    ] {
        let prepared = prepare_layout_pass_reusing(
            &after,
            &mut after.styles_since(&before),
            request,
            Some(retained),
            Some(&[
                LayoutSourceChange::ElementStyle(changed),
                LayoutSourceChange::Node(0),
            ]),
        )
        .unwrap();
        assert!(matches!(
            prepared.numeric_plan,
            NumericLayoutPlan::Document(_)
        ));
        assert_eq!(
            [3, 4, 5, 6].map(|node| prepared.world.source_box(node).unwrap()),
            ids
        );
        let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
        let item = &measured.prepared.world.boxes[nested];
        assert_eq!(item.structural_parent, Some(wrapper));
        assert_eq!(item.positioned_containing_block, Some(owner));
        assert_eq!(item.layout_parent, Some(owner));
        assert_eq!(measured.numeric_metrics.reused_tree, owner == panel);
        let mut result = finish_and_compare(measured, &after, request, &mut services);
        if let Some(width) = expected_width {
            assert_eq!(
                result
                    .element_metrics_for_source(5)
                    .unwrap()
                    .offset_size
                    .width,
                width
            );
        }
        retained = result.take_retained_layout().unwrap();
        before = after;
    }
}

#[track_caller]
fn replay_roots(
    before: &Fixture,
    after: &Fixture,
    previous: &mut LayoutPassResult<u8>,
    changed: &[u8],
    expected: &[u8],
    services: &mut DocumentLayoutServices,
) -> LayoutPassResult<u8> {
    let changes = changed
        .iter()
        .copied()
        .map(LayoutSourceChange::ElementStyle)
        .collect::<Vec<_>>();
    let request = request(true);
    let prepared = prepare_layout_pass_reusing(
        after,
        &mut after.styles_since(before),
        request,
        previous.take_retained_layout(),
        Some(&changes),
    )
    .unwrap();
    let measured = measure_prepared_layout_pass(prepared, services).unwrap();
    let roots = measured
        .numeric_metrics
        .relayout_roots
        .iter()
        .map(|&id| measured.prepared.world.boxes[id].source.unwrap())
        .collect::<Vec<_>>();
    assert_eq!(roots, expected, "changes {changed:?}");
    finish_and_compare(measured, after, request, services)
}

#[test]
fn nested_damage_stops_at_independent_owners_and_coalesces_overlaps() {
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(false);
    before.children.insert(3, vec![4, 5, 9]);
    for (id, child) in [(4, 6), (5, 8)] {
        before.styles.insert(id, before.styles[&3].clone());
        before.children.insert(id, vec![child]);
        before.set_size(child, 10., 10.);
    }
    before.set_size(9, 10., 10.);
    let mut result = before.cold(&mut services, request(true));
    for (i, (changes, panel_height, roots)) in [
        (&[6, 8][..], 80., &[4, 5][..]),
        (&[8, 6, 8], 80., &[5, 4]),
        (&[6, 9, 8], 80., &[3]),
        (&[8, 6, 4], 80., &[3]),
        // A different block size changes the baseline seen by the parent.
        (&[4, 8, 6], 10., &[]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut after = before.clone();
        for &node in changes {
            let height = if node == 4 { panel_height } else { 10. };
            after.set_size(node, 20. + i as f32, height);
        }
        result = replay_roots(&before, &after, &mut result, changes, roots, &mut services);
        before = after;
    }
}

#[test]
fn positioned_siblings_replay_below_a_shared_containing_block() {
    let request = request(true);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(true);
    before.children.insert(3, vec![4, 5]);
    before.children.insert(4, vec![6]);
    before.children.insert(5, vec![8]);
    before
        .styles
        .insert(4, (LayoutDisplay::Block, absolute(40.0, 40.0)));
    let mut second_style = absolute(40.0, 40.0);
    second_style.inset.left = LengthPercentageAuto::length(55.0);
    before
        .styles
        .insert(5, (LayoutDisplay::Block, second_style));
    before.set_size(6, 10.0, 10.0);
    before.set_size(8, 10.0, 10.0);

    let mut initial = before.cold(&mut services, request);
    let mut after = before.clone();
    after.set_size(6, 20.0, 10.0);
    after.set_size(8, 20.0, 10.0);
    let mut retained = replay_roots(
        &before,
        &after,
        &mut initial,
        &[6, 8],
        &[4, 5],
        &mut services,
    );
    let mut wider = after.clone();
    wider.set_size(4, 50.0, 40.0);
    let mut retained = relayout(
        &after,
        &wider,
        &mut retained,
        &[LayoutSourceChange::Node(4)],
        request,
        &mut services,
        ExpectedLayout::Subtree(4),
    );
    let mut moved = wider.clone();
    moved.children.insert(1, vec![3, 4]);
    moved.children.insert(3, vec![5]);
    let mut retained = relayout(
        &wider,
        &moved,
        &mut retained,
        &[
            LayoutSourceChange::Node(4),
            LayoutSourceChange::Node(3),
            LayoutSourceChange::Node(1),
        ],
        request,
        &mut services,
        ExpectedLayout::Document,
    );
    let mut removed = moved.clone();
    removed.children.insert(1, vec![4]);
    removed.children.remove(&3);
    removed.children.remove(&5);
    let retained = relayout(
        &moved,
        &removed,
        &mut retained,
        &[LayoutSourceChange::Node(3)],
        request,
        &mut services,
        ExpectedLayout::Document,
    );
    assert!(retained.source_output(3).is_none());
}

#[test]
fn replays_auto_positioned_sizes_with_a_static_block_anchor() {
    let request = request(true);
    let mut services = DocumentLayoutServices::default();
    for nested in [false, true] {
        let mut before = Fixture::panel(true);
        if nested {
            before.children.insert(1, vec![10, 11]);
            before.children.insert(11, vec![3]);
            before.set_size(10, 25.0, 17.375);
        }
        let positioned = &mut before.styles.get_mut(&3).unwrap().1;
        positioned.size = Size {
            width: Dimension::auto(),
            height: Dimension::auto(),
        };
        positioned.inset.top = LengthPercentageAuto::auto();
        positioned.inset.left = LengthPercentageAuto::percent(0.129);
        let mut previous = before.cold(&mut services, request);
        let before_width = previous
            .element_metrics_for_source(3)
            .unwrap()
            .offset_size
            .width;

        let mut wider = before.clone();
        wider.set_size(4, 97.375, 22.625);
        let mut updated = relayout(
            &before,
            &wider,
            &mut previous,
            &[LayoutSourceChange::ElementStyle(4)],
            request,
            &mut services,
            ExpectedLayout::Subtree(3),
        );
        assert!(
            updated
                .element_metrics_for_source(3)
                .unwrap()
                .offset_size
                .width
                > before_width
        );
        let _ = relayout(
            &wider,
            &before,
            &mut updated,
            &[LayoutSourceChange::ElementStyle(4)],
            request,
            &mut services,
            ExpectedLayout::Subtree(3),
        );
    }
}

#[test]
fn handles_transparent_children_and_pseudos_without_retaining_old_mappings() {
    let request = request(true);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(true);
    before.children.insert(3, vec![4, 8]);
    before.children.insert(8, vec![9]);
    before
        .styles
        .insert(8, (LayoutDisplay::Contents, Style::default()));
    before.set_size(9, 15.0, 15.0);
    before.pseudos.insert(8, "before");
    let mut initial = before.cold(&mut services, request);
    assert!(
        !initial
            .source_output(8)
            .unwrap()
            .scroll_proxy_boxes
            .is_empty()
    );

    let mut after = before.clone();
    after.pseudos.remove(&8);
    after
        .styles
        .insert(8, (LayoutDisplay::None, Style::default()));
    let mut retained = relayout(
        &before,
        &after,
        &mut initial,
        &[LayoutSourceChange::Subtree(8)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
    assert!(retained.source_output(9).is_none());
    assert!(
        retained
            .source_output(8)
            .is_none_or(|output| output.scroll_proxy_boxes.is_empty())
    );
    let mut pseudo = after.clone();
    pseudo.pseudos.insert(3, "new boundary pseudo");
    let mut retained = relayout(
        &after,
        &pseudo,
        &mut retained,
        &[LayoutSourceChange::ElementStyle(3)],
        request,
        &mut services,
        ExpectedLayout::Document,
    );
    let retained = relayout(
        &pseudo,
        &after,
        &mut retained,
        &[LayoutSourceChange::ElementStyle(3)],
        request,
        &mut services,
        ExpectedLayout::Document,
    );
    assert!(retained.source_output(3).is_some());
}

#[test]
fn parent_width_change_reuses_fixed_blocks_but_repositions_auto_margins() {
    let request = request(true);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture {
        children: BTreeMap::from([(0, vec![1]), (1, vec![2, 3, 4, 5, 6, 7])]),
        ..Fixture::default()
    };
    before.set_size(1, 160.0, 140.0);
    for node in 2..=7 {
        before.set_size(node, 64.0, 16.0);
    }
    before.styles.get_mut(&3).unwrap().1.margin.left = LengthPercentageAuto::auto();
    before.styles.get_mut(&4).unwrap().1.size.width = Dimension::percent(0.5);
    // Fixed border boxes still consume the inline basis for their edges.
    before.styles.get_mut(&5).unwrap().1.padding.left = taffy::LengthPercentage::percent(0.1);
    before.styles.get_mut(&6).unwrap().1.margin.top = LengthPercentageAuto::percent(0.05);
    before.styles.get_mut(&7).unwrap().1.min_size.width = LengthPercentageAuto::percent(0.4);
    let mut pass = before.cold(&mut services, request);
    for (width, resize_leaf) in [(240.0, false), (120.0, true), (200.0, false)] {
        let mut after = before.clone();
        after.set_size(1, width, 140.0);
        let mut changes = vec![LayoutSourceChange::ElementStyle(1)];
        if resize_leaf {
            after.set_size(2, 56.0, 16.0);
            changes.push(LayoutSourceChange::ElementStyle(2));
        }
        pass = relayout(
            &before,
            &after,
            &mut pass,
            &changes,
            request,
            &mut services,
            ExpectedLayout::Document,
        );
        assert_eq!(
            pass.metrics.retained_numeric_layout_hits,
            if resize_leaf { 1 } else { 2 }
        );
        assert_eq!(
            pass.element_metrics_for_source(3)
                .unwrap()
                .offset_position
                .x,
            width - 64.0
        );
        before = after;
    }
}

#[test]
fn parent_width_change_reuses_independent_formatting_contexts() {
    let request = request(true);
    let mut services = DocumentLayoutServices::default();
    for display in [
        LayoutDisplay::Block,
        LayoutDisplay::FlowRoot,
        LayoutDisplay::Flex,
        LayoutDisplay::Grid,
    ] {
        let mut before = Fixture::in_flow_panel(display);
        before.children.insert(0, vec![1]);
        before.children.insert(3, vec![4, 5]);
        before.set_size(5, 20.0, 20.0);
        let panel = &mut before.styles.get_mut(&3).unwrap().1;
        panel.size.height = Dimension::auto();
        panel.margin.left = LengthPercentageAuto::auto();
        let mut pass = before.cold(&mut services, request);
        for width in [240.0, 181.25] {
            let mut after = before.clone();
            after.set_size(1, width, 100.0);
            pass = relayout(
                &before,
                &after,
                &mut pass,
                &[LayoutSourceChange::ElementStyle(1)],
                request,
                &mut services,
                ExpectedLayout::Document,
            );
            // One hit on the panel skips both children. Descending into
            // the panel would produce two separate child hits.
            assert_eq!(pass.metrics.retained_numeric_layout_hits, 1, "{display:?}");
            before = after;
        }

        // Replaying a descendant edit must still have the panel's actual
        // layout inputs after the parent repositioned it.
        let mut after = before.clone();
        after.set_size(4, 24.0, 20.0);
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
}

#[test]
fn document_relayout_keeps_clean_grid_tracks_and_replaces_changed_ones() {
    let request = request(true);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(false);
    before.styles.get_mut(&2).unwrap().1.position = Position::Relative;
    before.children.insert(2, vec![7, 9]);
    before.styles.insert(
        9,
        (
            LayoutDisplay::Block,
            Style {
                position: Position::Absolute,
                grid_column: taffy::Line {
                    start: taffy::style_helpers::line(2),
                    end: taffy::style_helpers::line(3),
                },
                size: size(7.0, 7.0),
                ..Style::default()
            },
        ),
    );
    let mut pass = before.cold(&mut services, request);
    // Change only the first sibling, then both, then only the first again.
    for (width, grid_width) in [(170.0, None), (180.0, Some(210.0)), (160.0, None)] {
        let mut after = before.clone();
        after.set_size(1, width, 100.0);
        let mut changes = vec![LayoutSourceChange::ElementStyle(1)];
        if let Some(grid_width) = grid_width {
            after.set_size(2, grid_width, 40.0);
            changes.push(LayoutSourceChange::ElementStyle(2));
        }
        let retained = pass.take_retained_layout().unwrap();
        let grid = retained.world.source_box(2).unwrap();
        let tracks = retained.world.grid_layout_outputs[&grid]
            .resolved_tracks
            .clone()
            .unwrap();
        let prepared = prepare_layout_pass_reusing(
            &after,
            &mut after.styles_since(&before),
            request,
            Some(retained),
            Some(&changes),
        )
        .unwrap();
        assert!(matches!(
            prepared.numeric_plan,
            NumericLayoutPlan::Document(DocumentLayoutMode::Retained { .. })
        ));
        let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
        assert!(measured.numeric_metrics.reused_tree);
        let world = &measured.prepared.world;
        let current = world.grid_layout_outputs[&grid]
            .resolved_tracks
            .as_ref()
            .unwrap();
        assert_eq!(
            std::sync::Arc::ptr_eq(&tracks, current),
            grid_width.is_none()
        );
        assert_eq!(
            world.native_grid_details.contains_key(&grid),
            grid_width.is_some()
        );
        pass = finish_and_compare(measured, &after, request, &mut services);
        before = after;
    }
}

#[test]
fn ordinary_grid_rebuilds_tracks_and_out_of_flow_geometry_across_passes() {
    let request = request(true);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(true);
    before.children.insert(4, vec![5, 6, 9]);
    before.children.insert(5, vec![10]);
    before.text.insert(10, "x");
    before.styles.insert(
        4,
        (
            LayoutDisplay::Grid,
            Style {
                position: Position::Relative,
                size: size(150.0, 70.0),
                grid_template_columns: vec![
                    taffy::style_helpers::length(20.0),
                    taffy::style_helpers::auto(),
                    taffy::style_helpers::fr(1.0),
                ],
                grid_template_column_names: vec![Vec::new(); 4],
                ..Style::default()
            },
        ),
    );
    before.styles.insert(
        5,
        (
            LayoutDisplay::Block,
            Style {
                grid_column: taffy::Line {
                    start: taffy::style_helpers::line(2),
                    end: taffy::style_helpers::line(3),
                },
                ..Style::default()
            },
        ),
    );
    before.styles.insert(
        6,
        (
            LayoutDisplay::Block,
            Style {
                grid_column: taffy::Line {
                    start: taffy::style_helpers::line(3),
                    end: taffy::style_helpers::line(4),
                },
                ..Style::default()
            },
        ),
    );
    before.styles.insert(
        9,
        (
            LayoutDisplay::Block,
            Style {
                position: Position::Absolute,
                grid_column: taffy::Line {
                    start: taffy::style_helpers::line(3),
                    end: taffy::style_helpers::line(4),
                },
                size: size(7.0, 7.0),
                ..Style::default()
            },
        ),
    );

    let mut initial = before.cold(&mut services, request);
    let outside = initial.used_grid_tracks_for_source(2).unwrap();
    let original_tracks = initial.used_grid_tracks_for_source(4).unwrap();
    let original_position = initial.box_model_for_source(9).unwrap();
    let mut longer = before.clone();
    longer.text.insert(10, "a longer word");
    let mut retained = relayout(
        &before,
        &longer,
        &mut initial,
        &[LayoutSourceChange::Node(10)],
        request,
        &mut services,
        ExpectedLayout::Subtree(4),
    );
    assert_ne!(
        retained.used_grid_tracks_for_source(4),
        Some(original_tracks)
    );
    assert_ne!(retained.box_model_for_source(9), Some(original_position));
    assert_eq!(
        retained.used_grid_tracks_for_source(2),
        Some(outside.clone())
    );

    let mut inserted = longer.clone();
    inserted.children.get_mut(&4).unwrap().push(11);
    inserted.set_size(11, 12.0, 12.0);
    // Adding and removing the implicit row changes the Grid's last baseline.
    let mut retained = relayout(
        &longer,
        &inserted,
        &mut retained,
        &[LayoutSourceChange::Node(4)],
        request,
        &mut services,
        ExpectedLayout::SubtreeFallback(4),
    );
    let mut retained = relayout(
        &inserted,
        &longer,
        &mut retained,
        &[LayoutSourceChange::Node(4)],
        request,
        &mut services,
        ExpectedLayout::SubtreeFallback(4),
    );
    assert!(retained.source_output(11).is_none());

    let mut block = longer.clone();
    block.children.get_mut(&4).unwrap().retain(|&id| id != 9);
    block.styles.insert(
        4,
        (
            LayoutDisplay::Block,
            Style {
                size: size(150.0, 70.0),
                ..Style::default()
            },
        ),
    );
    let mut retained = relayout(
        &longer,
        &block,
        &mut retained,
        &[LayoutSourceChange::Node(4)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
    assert!(retained.used_grid_tracks_for_source(4).is_none());

    let mut deleted = longer.clone();
    deleted.children.insert(3, vec![]);
    let mut restored = relayout(
        &block,
        &longer,
        &mut retained,
        &[LayoutSourceChange::Node(4)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
    let retained = relayout(
        &longer,
        &deleted,
        &mut restored,
        &[LayoutSourceChange::Node(3)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
    assert!(retained.used_grid_tracks_for_source(4).is_none());
    assert_eq!(retained.used_grid_tracks_for_source(2), Some(outside));
}

#[test]
fn clipped_flow_root_republishes_its_scroll_extent_and_keeps_parent_geometry() {
    check_clipped_block_scroll_extent(LayoutDisplay::FlowRoot);
}

#[test]
fn clipped_block_bfc_republishes_its_scroll_extent_and_keeps_parent_geometry() {
    check_clipped_block_scroll_extent(LayoutDisplay::Block);
}

fn check_clipped_block_scroll_extent(display: LayoutDisplay) {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let before = Fixture::in_flow_panel(display);
    let mut initial = before.cold(&mut services, request);
    let original_panel = initial.box_model_for_source(3).unwrap();
    let original_parent = initial.element_metrics_for_source(1).unwrap();
    let mut after = before.clone();
    after.set_size(4, 170.0, 125.0);
    after.scroll.insert(3, LayoutPoint::new(4.0, 17.0));
    let mut retained = relayout(
        &before,
        &after,
        &mut initial,
        &[
            LayoutSourceChange::ElementStyle(4),
            LayoutSourceChange::Scroll(3),
        ],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
    assert_eq!(retained.box_model_for_source(3), Some(original_panel));
    assert_eq!(
        retained.element_metrics_for_source(1),
        Some(original_parent)
    );
    let panel = retained.element_metrics_for_source(3).unwrap();
    assert_eq!(panel.scroll_size, crate::LayoutSize::new(170.0, 125.0));
    assert_eq!(panel.scroll_offset, LayoutPoint::new(4.0, 17.0));

    let mut appended = after.clone();
    appended.children.get_mut(&3).unwrap().push(8);
    appended.set_size(8, 40.0, 20.0);
    let retained = relayout(
        &after,
        &appended,
        &mut retained,
        &[LayoutSourceChange::Node(3)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
    assert_eq!(
        retained
            .element_metrics_for_source(3)
            .unwrap()
            .scroll_size
            .height,
        145.0
    );
}

#[test]
fn fixed_size_flex_and_grid_retry_when_visible_overflow_changes() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    for display in [LayoutDisplay::Flex, LayoutDisplay::Grid] {
        for overflow in [
            taffy::Point {
                x: Overflow::Visible,
                y: Overflow::Visible,
            },
            taffy::Point {
                x: Overflow::Visible,
                y: Overflow::Clip,
            },
            taffy::Point {
                x: Overflow::Clip,
                y: Overflow::Clip,
            },
        ] {
            let mut before = Fixture::in_flow_panel(display);
            before.styles.get_mut(&3).unwrap().1.overflow = overflow;
            before.styles.get_mut(&4).unwrap().1.flex_shrink = 0.0;
            let mut initial = before.cold(&mut services, request);
            let parent = initial.element_metrics_for_source(1).unwrap();
            let mut after = before.clone();
            after.set_size(4, 240.0, 20.0);
            let retained = relayout(
                &before,
                &after,
                &mut initial,
                &[LayoutSourceChange::ElementStyle(4)],
                request,
                &mut services,
                if overflow.x == Overflow::Clip {
                    ExpectedLayout::Subtree(3)
                } else {
                    ExpectedLayout::SubtreeFallback(3)
                },
            );
            let updated_parent = retained.element_metrics_for_source(1).unwrap();
            if overflow.x == Overflow::Clip {
                assert_eq!(updated_parent, parent);
            } else {
                assert!(updated_parent.scroll_size.width > parent.scroll_size.width);
            }
        }
    }
}

#[test]
fn shrinks_and_grows_overflow_across_a_wide_retained_containing_block() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let mut previous = Fixture::panel(true);
    previous.styles.get_mut(&1).unwrap().1.overflow = taffy::Point {
        x: Overflow::Hidden,
        y: Overflow::Hidden,
    };
    let sample = &mut previous.styles.get_mut(&3).unwrap().1;
    sample.size = Size::auto();
    sample.inset.left = LengthPercentageAuto::length(0.0);
    previous.children.get_mut(&1).unwrap().extend(8..88);
    for sibling in 8..88 {
        previous.set_size(sibling, if sibling == 8 { 260.0 } else { 40.0 }, 1.0);
    }
    let mut pass = previous.cold(&mut services, request);
    for (width, expected) in [
        (440.0, 440.0),
        (72.0, 260.0),
        (310.0, 310.0),
        (180.0, 260.0),
    ] {
        let mut next = previous.clone();
        next.set_size(4, width, 20.0);
        pass = relayout(
            &previous,
            &next,
            &mut pass,
            &[LayoutSourceChange::ElementStyle(4)],
            request,
            &mut services,
            ExpectedLayout::Subtree(3),
        );
        assert_eq!(
            pass.element_metrics_for_source(1)
                .unwrap()
                .scroll_size
                .width,
            expected
        );
        previous = next;
    }
}

#[test]
fn verifies_flow_root_baselines_before_accepting_a_numeric_trial() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let before = Fixture::panel(false);
    let mut initial = before.cold(&mut services, request);
    let mut after = before.clone();
    after.children.insert(4, vec![12]);
    after.text.insert(12, "first line");
    let mut retained = relayout(
        &before,
        &after,
        &mut initial,
        &[LayoutSourceChange::Node(4)],
        request,
        &mut services,
        ExpectedLayout::SubtreeFallback(3),
    );
    assert!(!retained.metrics.reused_overflow_projection);
    assert_eq!(retained.metrics.retained_numeric_layout_hits, 0);
    let mut unchanged = relayout(
        &after,
        &after,
        &mut retained,
        &[],
        request,
        &mut services,
        ExpectedLayout::Document,
    );
    let mut appended = after.clone();
    appended.children.get_mut(&3).unwrap().push(5);
    appended.set_size(5, 40.0, 20.0);
    let _ = relayout(
        &after,
        &appended,
        &mut unchanged,
        &[LayoutSourceChange::Node(3)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
}

#[test]
fn fixed_size_flex_and_grid_retry_when_child_baselines_change() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    for display in [LayoutDisplay::Flex, LayoutDisplay::Grid] {
        let before = Fixture::in_flow_panel(display);
        let mut initial = before.cold(&mut services, request);
        let mut after = before.clone();
        after.children.insert(4, vec![12]);
        after.text.insert(12, "first line");
        relayout(
            &before,
            &after,
            &mut initial,
            &[LayoutSourceChange::Node(4)],
            request,
            &mut services,
            ExpectedLayout::SubtreeFallback(3),
        );
    }
}

#[test]
fn rejected_trial_with_unchanged_topology_keeps_outside_caches() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(false);
    before.children.insert(4, vec![12]);
    before.text.insert(12, "first line");
    before.set_size(4, 100.0, 20.0);
    before.children.insert(7, vec![13]);
    before.text.insert(13, "an unchanged outside paragraph");
    before.children.get_mut(&0).unwrap().push(14);
    before.set_size(14, 50.0, 50.0);

    let mut initial = before.cold(&mut services, request);
    let mut after = before.clone();
    after.styles.get_mut(&4).unwrap().1.margin.top = LengthPercentageAuto::length(12.0);
    let mut retained = relayout(
        &before,
        &after,
        &mut initial,
        &[LayoutSourceChange::ElementStyle(4)],
        request,
        &mut services,
        ExpectedLayout::SubtreeFallback(3),
    );
    assert!(retained.metrics.reused_overflow_projection);
    assert!(retained.metrics.retained_numeric_layout_hits > 0);

    let mut appended = after.clone();
    appended.children.get_mut(&3).unwrap().push(5);
    appended.set_size(5, 40.0, 20.0);
    let _ = relayout(
        &after,
        &appended,
        &mut retained,
        &[LayoutSourceChange::Node(3)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
}

#[test]
fn outside_block_static_positions_survive_subtree_relayout() {
    check_outside_static_positions(LayoutDisplay::Block);
}

#[test]
fn outside_flex_static_positions_survive_subtree_relayout() {
    check_outside_static_positions(LayoutDisplay::Flex);
}

fn check_outside_static_positions(display: LayoutDisplay) {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(false);
    before.children.get_mut(&0).unwrap().push(14);
    before.children.insert(14, vec![15]);
    before.children.insert(15, vec![17, 16]);
    before.set_size(14, 100.0, 60.0);
    before.styles.get_mut(&14).unwrap().1.position = Position::Relative;
    before.set_size(15, 100.0, 60.0);
    before.styles.get_mut(&15).unwrap().0 = display;
    before.set_size(17, 100.0, 15.5);
    before.set_size(16, 20.0, 10.0);
    before.styles.get_mut(&16).unwrap().1.position = Position::Absolute;

    let mut initial = before.cold(&mut services, request);
    let outside = initial.box_model_for_source(16).unwrap();
    let mut resized = before.clone();
    resized.set_size(4, 40.0, 20.0);
    let mut updated = relayout(
        &before,
        &resized,
        &mut initial,
        &[LayoutSourceChange::ElementStyle(4)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
    assert!(updated.metrics.retained_numeric_tree);
    assert_eq!(updated.box_model_for_source(16), Some(outside));

    let mut added = resized.clone();
    added.children.get_mut(&3).unwrap().push(5);
    added.set_size(5, 40.0, 20.0);
    for (from, to) in [(&resized, &added), (&added, &resized)] {
        updated = relayout(
            from,
            to,
            &mut updated,
            &[LayoutSourceChange::Node(3)],
            request,
            &mut services,
            ExpectedLayout::Subtree(3),
        );
        assert!(updated.metrics.retained_numeric_tree);
        assert!(updated.metrics.reused_overflow_projection);
        assert_eq!(updated.box_model_for_source(16), Some(outside));
    }

    let retained = updated.take_retained_layout().unwrap();
    let world = &retained.world;
    let mut placeholders = world
        .numeric_tree
        .as_ref()
        .unwrap()
        .positioned_static_placeholders();
    if display == LayoutDisplay::Block {
        let probe = &world.boxes[placeholders.next().unwrap()];
        assert_eq!(probe.unrounded_layout.location.y, 15.5);
        assert_eq!(probe.final_layout.location.y, 15.5);
    }
    assert!(placeholders.next().is_none());
}

#[test]
fn flow_root_checks_parent_viewport_fonts_and_overlay_scrollbars() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(false);
    before.styles.get_mut(&4).unwrap().1.overflow.y = Overflow::Scroll;
    before.children.insert(4, vec![8]);
    before.set_size(8, 24.0, 130.0);
    let mut initial = before.cold(&mut services, request);
    let mut parent_style = before.clone();
    parent_style.set_size(1, 150.0, 100.0);
    parent_style.set_size(4, 30.0, 20.0);
    let mut retained = relayout(
        &before,
        &parent_style,
        &mut initial,
        &[
            LayoutSourceChange::ElementStyle(1),
            LayoutSourceChange::ElementStyle(4),
        ],
        request,
        &mut services,
        ExpectedLayout::Document,
    );

    let mut after = parent_style.clone();
    after.set_size(4, 35.0, 20.0);
    let resized =
        LayoutPassRequest::new(LayoutViewport::new(340, 200, 1.0), LayoutFlushReason::Test)
            .with_retained_layout_world();
    let mut retained = relayout(
        &parent_style,
        &after,
        &mut retained,
        &[LayoutSourceChange::ElementStyle(4)],
        resized,
        &mut services,
        ExpectedLayout::Document,
    );
    let hidden = resized.with_environment(crate::LayoutEnvironment {
        scrollbars_hidden: true,
    });
    let mut retained = relayout(
        &after,
        &after,
        &mut retained,
        &[LayoutSourceChange::Node(4)],
        hidden,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
    let scroller = retained.source_output(4).unwrap().principal_box.unwrap();
    assert!(retained.scrollbar_controls(scroller).is_none());

    let mut services =
        DocumentLayoutServices::with_system_font_policy(crate::SystemFontPolicy::Disabled);
    let mut retained = relayout(
        &after,
        &after,
        &mut retained,
        &[LayoutSourceChange::Node(4)],
        hidden,
        &mut services,
        ExpectedLayout::SubtreeFallback(3),
    );
    let shown = relayout(
        &after,
        &after,
        &mut retained,
        &[LayoutSourceChange::Node(4)],
        resized,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
    let scroller = shown.source_output(4).unwrap().principal_box.unwrap();
    assert!(shown.scrollbar_controls(scroller).is_some());
}

#[test]
fn in_flow_boundaries_do_not_replay_as_flex_grid_or_inline_items() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    for display in [
        LayoutDisplay::Block,
        LayoutDisplay::FlowRoot,
        LayoutDisplay::Flex,
        LayoutDisplay::Grid,
    ] {
        for parent_display in [
            LayoutDisplay::Flex,
            LayoutDisplay::Grid,
            LayoutDisplay::Inline,
        ] {
            let mut before = Fixture::in_flow_panel(display);
            let (display, style) = before.styles.get_mut(&1).unwrap();
            *display = parent_display;
            style.size.height = Dimension::auto();
            let mut initial = before.cold(&mut services, request);
            let mut after = before.clone();
            after.set_size(4, 50.0, 20.0);
            relayout(
                &before,
                &after,
                &mut initial,
                &[LayoutSourceChange::ElementStyle(4)],
                request,
                &mut services,
                // A flex or grid item cannot replay its own constraints,
                // but the containing formatting context can be closed.
                if parent_display == LayoutDisplay::Inline {
                    ExpectedLayout::Document
                } else {
                    ExpectedLayout::Subtree(1)
                },
            );
        }
    }
}

#[test]
fn a_new_positioned_descendant_with_an_outside_containing_block_forces_full_layout() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    for display in [
        LayoutDisplay::Block,
        LayoutDisplay::FlowRoot,
        LayoutDisplay::Flex,
        LayoutDisplay::Grid,
    ] {
        let before = Fixture::in_flow_panel(display);
        let mut initial = before.cold(&mut services, request);
        let mut after = before.clone();
        after.children.get_mut(&3).unwrap().push(5);
        after
            .styles
            .insert(5, (LayoutDisplay::Block, absolute(40.0, 40.0)));

        let retained = relayout(
            &before,
            &after,
            &mut initial,
            &[LayoutSourceChange::Node(3)],
            request,
            &mut services,
            ExpectedLayout::SubtreeFallback(3),
        );
        assert!(retained.used_size_for_source(5).is_some());
    }
}

#[test]
fn replacing_a_line_run_validates_the_original_publication() {
    let request = request(false).with_screen_paint(true);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(false);
    before.children.insert(4, vec![12]);
    before.text.insert(12, "one two three four five six");
    before.set_size(4, 150., 65.);
    before.set_size(2, 160., 500.);
    for scrolled in [true, false] {
        let mut initial = before.cold(&mut services, request);
        let mut after = before.clone();
        after.set_size(4, 60., 65.);
        let prepared = prepare_layout_pass_reusing(
            &after,
            &mut after.styles_since(&before),
            request,
            Some(initial.take_retained_layout().unwrap()),
            Some(&[LayoutSourceChange::ElementStyle(4)]),
        )
        .unwrap();
        let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
        assert!(!measured.numeric_metrics.relayout_roots.is_empty());
        let mut tree = initial.into_tree();
        let pass = finish_measured_screen_layout_pass(
            measured,
            &after,
            &mut NoEmbeddedFrames,
            crate::InlineSvgConsumers::default(),
            |visit| visit(&tree),
        )
        .unwrap();
        let Err(patch) = pass.into_update() else {
            panic!("expected local update")
        };
        assert!(patch.retention_metrics(&tree).is_some());
        if scrolled {
            assert_eq!(
                tree.refresh_scroll_projection(|_| LayoutPoint::new(0.0, 20.0))
                    .unwrap(),
                crate::ScrollProjectionRefresh::Changed
            );
            let offset = tree.viewport_scroll;
            let previous = tree.fragments.clone();
            assert!(patch.retention_metrics(&tree).is_none());
            assert!(patch.commit(&mut tree).is_none());
            assert_eq!(tree.viewport_scroll, offset);
            assert_eq!(tree.fragments, previous);
            continue;
        }
        let mut other = before.cold(&mut services, request).into_tree();
        let previous = other.fragments.clone();
        assert!(patch.retention_metrics(&other).is_none());
        assert!(patch.commit(&mut other).is_none());
        assert_eq!(other.fragments, previous);
        assert_eq!(tree.fragments, previous);
    }
}

#[test]
fn float_damage_stays_in_its_flow_root_across_resize_and_removal() {
    let request =
        LayoutPassRequest::with_paint(LayoutViewport::new(320, 200, 1.0), LayoutFlushReason::Test)
            .with_retained_layout_world();
    for isolated in [true, false] {
        let mut services = DocumentLayoutServices::default();
        let mut before = Fixture {
            children: BTreeMap::from([
                (0, vec![1, 2]),
                (1, vec![3, 4]),
                (2, vec![5]),
                (3, vec![6]),
                (4, vec![7]),
            ]),
            text: BTreeMap::from([(7, "text that wraps next to the float")]),
            ..Fixture::default()
        };
        if isolated {
            before
                .styles
                .insert(1, (LayoutDisplay::FlowRoot, Style::default()));
        }
        before.set_size(5, 80., 16.);
        before.set_size(6, 40., 48.);
        before.styles.get_mut(&6).unwrap().1.float = taffy::Float::Left;
        let mut current = before.cold(&mut services, request);
        for width in [Some(190.), None, Some(90.)] {
            let mut after = before.clone();
            if let Some(width) = width {
                after.children.insert(3, vec![6]);
                after.set_size(6, width, 48.);
            } else {
                after.children.insert(3, vec![]);
            }
            let next = relayout(
                &before,
                &after,
                &mut current,
                &[LayoutSourceChange::Subtree(3)],
                request,
                &mut services,
                ExpectedLayout::Document,
            );
            assert_eq!(
                next.metrics.retained_numeric_layout_hits > 0,
                isolated,
                "isolation={isolated} width={width:?}"
            );
            current = next;
            before = after;
        }
    }
}

#[test]
fn local_svg_resize_reuses_slots_and_only_reports_affected_frame_placements() {
    for (move_frame, resize_frame) in [(false, false), (true, false), (true, true)] {
        let request = request(false).with_screen_paint(true);
        let mut services = DocumentLayoutServices::default();
        let mut before = Fixture::panel(false);
        before.replaced.insert(4, crate::LayoutReplacedKind::Svg);
        before.styles.get_mut(&4).unwrap().1.overflow = taffy::Point {
            x: Overflow::Hidden,
            y: Overflow::Hidden,
        };
        before.replaced.insert(7, crate::LayoutReplacedKind::Frame);
        before.set_size(7, 40., 16.);
        if move_frame {
            before.children.get_mut(&2).unwrap().clear();
            before.text.insert(6, "\n  ");
            before.children.get_mut(&3).unwrap().push(6);
            before.children.get_mut(&3).unwrap().push(7);
        }
        for node in 8..108 {
            before.children.get_mut(&2).unwrap().push(node);
            before.replaced.insert(node, crate::LayoutReplacedKind::Svg);
            before.set_size(node, 12., 1.);
        }
        let mut initial = before.cold(&mut services, request);
        let mut after = before.clone();
        after.set_size(4, 80., 28.);
        let mut changes = vec![LayoutSourceChange::ElementStyle(4)];
        if resize_frame {
            after.set_size(7, 64., 16.);
            changes.push(LayoutSourceChange::ElementStyle(7));
        }
        let prepared = prepare_layout_pass_reusing(
            &after,
            &mut after.styles_since(&before),
            request,
            initial.take_retained_layout(),
            Some(&changes),
        )
        .unwrap();
        let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
        let world = &measured.prepared.world;
        assert!(!world.svg_roots.rebind);
        assert_eq!(world.svg_roots.changed.len(), 1);
        assert!(
            world
                .svg_roots
                .changed
                .contains(&world.source_box(4).unwrap())
        );
        let mut tree = initial.into_tree();
        let slots = tree
            .published_svg_layouts
            .as_ref()
            .unwrap()
            .layouts
            .as_ptr();
        assert_eq!(tree.pending_svg_viewports().count(), 101);
        let original_clips = tree.clip_chain.clone();
        let pass = finish_measured_screen_layout_pass(
            measured,
            &after,
            &mut NoEmbeddedFrames,
            crate::InlineSvgConsumers::default(),
            |visit| visit(&tree),
        )
        .unwrap();
        let Err(patch) = pass.into_update() else {
            panic!("expected a local update")
        };
        assert_eq!(patch.frame_placements_changed(), move_frame);
        let frame = tree.embedded_frames().next().unwrap();
        assert_eq!(frame.viewport.css_width, 40);
        assert_eq!(
            patch.frame_viewport(frame).css_width,
            if resize_frame { 64 } else { 40 }
        );
        assert_eq!(tree.clip_chain, original_clips);
        assert_eq!(tree.pending_svg_viewport(4).unwrap().width, 20.);
        let budget = patch.retention_metrics(&tree).unwrap();
        let tree = patch.commit(&mut tree).unwrap().into_tree();
        assert_eq!(tree.retention_metrics(), budget);
        assert_eq!(
            tree.published_svg_layouts
                .as_ref()
                .unwrap()
                .layouts
                .as_ptr(),
            slots
        );
        assert_eq!(tree.pending_svg_viewport(4).unwrap().width, 80.);
        let cold = after.cold(&mut services, request).into_tree();
        assert!(
            tree.pending_svg_viewports()
                .eq(cold.pending_svg_viewports())
        );
        assert_ne!(tree.clip_chain, original_clips);
        assert_eq!(tree.clip_chain, cold.clip_chain);
        assert_eq!(tree.embedded_frames().count(), 1);
        let frame = tree.embedded_frames().next().unwrap();
        let expected = cold.embedded_frames().next().unwrap();
        assert_eq!(frame.viewport, expected.viewport);
        assert_eq!(
            tree.frame_placement(frame.parent_box()),
            cold.frame_placement(expected.parent_box())
        );
    }
}

#[test]
fn a_resumed_measurement_rechecks_frame_coverage_and_eager_svg_demand() {
    let request = request(false).with_screen_paint(true);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(false);
    before.replaced.insert(7, crate::LayoutReplacedKind::Frame);
    before.set_size(7, 0., 16.);
    before.children.get_mut(&2).unwrap().push(8);
    before.replaced.insert(8, crate::LayoutReplacedKind::Svg);
    before.set_size(8, 30., 20.);
    let mut after = before.clone();
    after.set_size(4, 80., 20.);
    for require_frame in [true, false] {
        let mut initial = before.cold(&mut services, request);
        let prepared = prepare_layout_pass_reusing(
            &after,
            &mut after.styles_since(&before),
            request,
            initial.take_retained_layout(),
            Some(&[LayoutSourceChange::ElementStyle(4)]),
        )
        .unwrap();
        let tree = initial.into_tree();
        assert_eq!(tree.embedded_frames().count(), 0);
        let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
        assert!(!measured.numeric_metrics.relayout_roots.is_empty());
        let mut eager = std::collections::HashSet::new();
        let publication = if require_frame {
            request.with_frame_coverage(LayoutFrameCoverage::AllLayoutBoxes)
        } else {
            eager.insert(8);
            request
        };
        let calls = std::cell::Cell::new(0);
        let pass = finish_measured_screen_layout_pass(
            measured.with_publication_request(publication).unwrap(),
            &after,
            &mut NoEmbeddedFrames,
            crate::InlineSvgConsumers {
                freeze: crate::InlineSvgDemand::Roots(&eager),
                solve: Some(&|_, _, node, _, size, _| {
                    assert_eq!(node, 8);
                    assert_eq!(size.width, 30.);
                    calls.set(calls.get() + 1);
                    None
                }),
                paint: None,
            },
            |visit| visit(&tree),
        )
        .unwrap();
        let complete = pass.into_complete().unwrap().into_tree();
        assert_eq!(calls.get(), usize::from(!require_frame));
        assert_eq!(
            complete.embedded_frames().count(),
            usize::from(require_frame)
        );
    }
}
