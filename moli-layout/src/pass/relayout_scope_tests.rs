use super::*;

struct Branch {
    insert_child: bool,
}

impl LayoutSource for Branch {
    type NodeId = u8;
    type ChildIter<'a> = std::iter::Copied<std::slice::Iter<'a, u8>>;

    fn root(&self) -> u8 {
        0
    }

    fn flat_parent(&self, node: u8) -> Option<u8> {
        match node {
            1 | 2 => Some(0),
            3 => Some(1),
            4 => Some(3),
            5 => Some(4),
            7 => Some(2),
            6 if self.insert_child => Some(4),
            _ => None,
        }
    }

    fn flat_children(&self, node: u8) -> Self::ChildIter<'_> {
        let children: &[u8] = match node {
            0 => &[1, 2],
            1 => &[3],
            2 => &[7],
            3 => &[4],
            4 if self.insert_child => &[5, 6],
            4 => &[5],
            _ => &[],
        };
        children.iter().copied()
    }

    fn node_kind(&self, _: u8) -> crate::LayoutSourceKind {
        crate::LayoutSourceKind::Element
    }

    fn element_semantics(&self, _: u8) -> Option<crate::LayoutElementSemantics> {
        Some(crate::LayoutElementSemantics::new(
            crate::LayoutNamespace::Html,
            "div",
            crate::LayoutElementCategory::Generic,
            None,
        ))
    }

    fn text(&self, _: u8) -> Option<&str> {
        None
    }

    fn label(&self, node: u8) -> String {
        format!("branch-{node}")
    }
}

struct BranchStyles;

impl LayoutStyleResolver<u8> for BranchStyles {
    fn element_styles(
        &mut self,
        node: u8,
    ) -> Result<Option<crate::ResolvedLayoutElementStyles>, LayoutError> {
        use taffy::{Dimension, Position, Rect, Size, Style};

        let size = |width, height| Size {
            width: Dimension::length(width),
            height: Dimension::length(height),
        };
        let mut style = Style::default();
        let display = match node {
            1 => {
                style.position = Position::Relative;
                style.size = size(200.0, 90.0);
                style.margin.left = taffy::LengthPercentageAuto::length(0.012);
                style.inset.top = taffy::LengthPercentageAuto::length(0.009);
                crate::LayoutDisplay::Block
            }
            2 => {
                style.size = size(180.0, 40.0);
                style.grid_template_columns =
                    vec![taffy::style_helpers::fr(1.0), taffy::style_helpers::fr(2.0)];
                style.grid_template_column_names = vec![Vec::new(); 3];
                crate::LayoutDisplay::Grid
            }
            3 => {
                style.position = Position::Absolute;
                let zero = taffy::LengthPercentageAuto::length(0.0);
                style.inset = Rect {
                    left: taffy::LengthPercentageAuto::length(0.006),
                    right: zero,
                    top: zero,
                    bottom: zero,
                };
                crate::LayoutDisplay::Flex
            }
            4 => {
                style.size = size(100.0, 40.0);
                crate::LayoutDisplay::Flex
            }
            0 => crate::LayoutDisplay::Block,
            _ => {
                style.size = size(20.007, 20.011);
                crate::LayoutDisplay::Block
            }
        };
        Ok(Some(crate::ResolvedLayoutElementStyles::from_primary(
            crate::ResolvedLayoutStyle::synthetic(display, style, crate::PaintColor::TRANSPARENT),
        )))
    }

    fn can_reuse_element_style(&mut self, _: u8, _: &crate::ResolvedLayoutStyle) -> bool {
        true
    }
}

#[test]
fn relayout_scope_retains_outside_geometry_across_child_insertion() {
    for retain_paint in [false, true] {
        check_relayout_scope(retain_paint);
    }
}

fn assert_same_source_geometry(
    retained: &crate::FrozenLayoutTree<u8>,
    fresh: &crate::FrozenLayoutTree<u8>,
    source: u8,
) {
    // Compare the geometry through the source node. Output indices belong to
    // each frozen tree and can change when boxes are inserted or removed.
    assert_eq!(
        retained.box_model_for_source(source).unwrap(),
        fresh.box_model_for_source(source).unwrap(),
        "box model of {source}"
    );
    assert_eq!(
        retained.client_rects_for_source(source),
        fresh.client_rects_for_source(source),
        "client rects of {source}"
    );
}

fn check_relayout_scope(retain_paint: bool) {
    let request =
        LayoutPassRequest::new(LayoutViewport::new(320, 200, 1.0), LayoutFlushReason::Test)
            .with_retained_layout_world()
            .with_screen_paint(retain_paint)
            .with_environment(crate::LayoutEnvironment {
                scrollbars_hidden: true,
            });
    let mut styles = BranchStyles;
    let mut services =
        DocumentLayoutServices::with_system_font_policy(crate::SystemFontPolicy::Disabled);
    let before = Branch {
        insert_child: false,
    };
    let mut first = build_layout_pass(&before, &mut styles, &mut services, request).unwrap();
    let prior = first.take_retained_layout().unwrap();
    let outside = prior.world.source_box(2).unwrap();
    let after = Branch { insert_child: true };
    let prepared = prepare_layout_pass_reusing(
        &after,
        &mut styles,
        request,
        Some(prior),
        Some(&[LayoutSourceChange::Node(4)]),
    )
    .unwrap();
    let root = prepared.world.source_box(3).unwrap();
    assert!(
        matches!(&prepared.numeric_plan, NumericLayoutPlan::Subtree(scope) if scope.root == root)
    );
    assert_eq!(prepared.world.source_box(2), Some(outside));

    let measured = measure_prepared_layout_pass(prepared, &mut services).unwrap();
    assert_eq!(measured.numeric_metrics.relayout_root, Some(root));
    assert_eq!(measured.numeric_metrics.pass_count, 1);
    let retained = finish_measured_layout_pass(
        measured,
        &after,
        &mut NoEmbeddedFrames,
        crate::InlineSvgConsumers::default(),
    )
    .unwrap();
    let exact = build_layout_pass(&after, &mut styles, &mut services, request).unwrap();
    assert!(exact.used_grid_tracks_for_source(2).is_some());
    assert_eq!(
        retained.used_grid_tracks_for_source(2),
        exact.used_grid_tracks_for_source(2)
    );
    for node in 0..=7 {
        assert_same_source_geometry(&retained, &exact, node);
    }
}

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
            LayoutElementSemantics::new(
                LayoutNamespace::Html,
                "div",
                LayoutElementCategory::Generic,
                None,
            )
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
        NumericLayoutPlan::Subtree(scope) => Some(scope.root),
        NumericLayoutPlan::Document(_) => None,
    };
    if let ExpectedLayout::Subtree(node) | ExpectedLayout::SubtreeFallback(node) = expected {
        assert_eq!(
            planned_root,
            prepared.world.source_box(node),
            "selected root for node {node}"
        );
    }
    let measured = measure_prepared_layout_pass(prepared, services).unwrap();
    let actual_root = measured.numeric_metrics.relayout_root.map(|id| {
        assert_eq!(measured.numeric_metrics.pass_count, 1);
        measured.prepared.world.boxes[id].source.unwrap()
    });
    let expected_root = match expected {
        ExpectedLayout::Subtree(node) => Some(node),
        ExpectedLayout::Document | ExpectedLayout::SubtreeFallback(_) => None,
    };
    assert_eq!(actual_root, expected_root);
    let retained = finish_measured_layout_pass(
        measured,
        after,
        &mut NoEmbeddedFrames,
        crate::InlineSvgConsumers::default(),
    )
    .unwrap();
    let exact = after.cold(services, request);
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
fn document_refresh_reuses_nested_absolute_boxes_and_updates_their_owner() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let mut before = Fixture::panel(true);
    // Keep the containing block dependent on its formatting children so these
    // edits exercise the document refresh path.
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
            Some(&[LayoutSourceChange::ElementStyle(changed)]),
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
        let mut result = finish_measured_layout_pass(
            measured,
            &after,
            &mut NoEmbeddedFrames,
            crate::InlineSvgConsumers::default(),
        )
        .unwrap();
        let exact = after.cold(&mut services, request);
        for node in 0..=7 {
            assert_same_source_geometry(&result, &exact, node);
        }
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

#[test]
fn chooses_a_common_outer_boundary_and_rejects_changed_root_inputs() {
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
    let mut retained = relayout(
        &before,
        &after,
        &mut initial,
        &[
            LayoutSourceChange::ElementStyle(6),
            LayoutSourceChange::ElementStyle(8),
        ],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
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
        ExpectedLayout::Subtree(3),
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
        ExpectedLayout::Subtree(3),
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
    let mut retained = relayout(
        &longer,
        &inserted,
        &mut retained,
        &[LayoutSourceChange::Node(4)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
    );
    let mut retained = relayout(
        &inserted,
        &longer,
        &mut retained,
        &[LayoutSourceChange::Node(4)],
        request,
        &mut services,
        ExpectedLayout::Subtree(3),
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
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let before = Fixture::panel(false);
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
        ExpectedLayout::Document,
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
fn flow_root_does_not_replay_as_a_flex_or_grid_item() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    for display in [
        LayoutDisplay::Flex,
        LayoutDisplay::Grid,
        LayoutDisplay::Inline,
    ] {
        let mut before = Fixture::panel(false);
        before.styles.get_mut(&1).unwrap().0 = display;
        let mut initial = before.cold(&mut services, request);
        let mut after = before.clone();
        after.set_size(4, 50.0, 20.0);
        let _ = relayout(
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
fn a_new_positioned_descendant_with_an_outside_containing_block_forces_full_layout() {
    let request = request(false);
    let mut services = DocumentLayoutServices::default();
    let before = Fixture::panel(false);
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
