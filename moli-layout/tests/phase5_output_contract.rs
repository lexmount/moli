use std::collections::HashMap;

use moli_layout::{
    DocumentLayoutServices, LayoutClipKind, LayoutDisplay, LayoutElementCategory,
    LayoutElementSemantics, LayoutEnvironment, LayoutError, LayoutFlushReason, LayoutFragmentKind,
    LayoutNamespace, LayoutPaintedSurfaceHit, LayoutPassRequest, LayoutPassResult, LayoutPoint,
    LayoutPosition, LayoutQuery, LayoutQueryAnswer, LayoutQueryBatch, LayoutRect,
    LayoutScrollbarColors, LayoutScrollbarPart, LayoutScrollbarWidth, LayoutSource,
    LayoutSourceKind, LayoutStyleResolver, LayoutTransform2D, LayoutViewport, PaintBrush,
    PaintCaptureRequest, PaintColor, PaintFragment, PaintShape, ResolvedLayoutElementStyles,
    ResolvedLayoutStyle, build_layout_pass,
};
use style::Atom;
use taffy::{
    BoxSizing, Dimension, LengthPercentageAuto, Overflow, Point, Position, Rect, Size, Style,
    style_helpers::{length, percent},
};

#[derive(Clone)]
struct Node {
    label: &'static str,
    local_name: &'static str,
    kind: LayoutSourceKind,
    text: Option<&'static str>,
    children: Vec<usize>,
    scroll: LayoutPoint,
}

impl Node {
    fn element(label: &'static str, children: Vec<usize>) -> Self {
        Self {
            label,
            local_name: "div",
            kind: LayoutSourceKind::Element,
            text: None,
            children,
            scroll: LayoutPoint::ZERO,
        }
    }

    fn html_element(label: &'static str, local_name: &'static str, children: Vec<usize>) -> Self {
        Self {
            label,
            local_name,
            kind: LayoutSourceKind::Element,
            text: None,
            children,
            scroll: LayoutPoint::ZERO,
        }
    }

    fn text(label: &'static str, text: &'static str) -> Self {
        Self {
            label,
            local_name: "#text",
            kind: LayoutSourceKind::Text,
            text: Some(text),
            children: Vec::new(),
            scroll: LayoutPoint::ZERO,
        }
    }
}

struct Source(Vec<Node>);

impl LayoutSource for Source {
    type NodeId = usize;
    type ChildIter<'a> = std::iter::Copied<std::slice::Iter<'a, usize>>;

    fn root(&self) -> Self::NodeId {
        0
    }

    fn flat_parent(&self, node: Self::NodeId) -> Option<Self::NodeId> {
        self.0
            .iter()
            .position(|candidate| candidate.children.contains(&node))
    }

    fn flat_children(&self, node: Self::NodeId) -> Self::ChildIter<'_> {
        self.0[node].children.iter().copied()
    }

    fn node_kind(&self, node: Self::NodeId) -> LayoutSourceKind {
        self.0[node].kind
    }

    fn element_semantics(&self, node: Self::NodeId) -> Option<LayoutElementSemantics> {
        (self.0[node].kind == LayoutSourceKind::Element).then(|| {
            LayoutElementSemantics::new(
                LayoutNamespace::Html,
                self.0[node].local_name,
                LayoutElementCategory::Generic,
                None,
            )
        })
    }

    fn text(&self, node: Self::NodeId) -> Option<&str> {
        self.0[node].text
    }

    fn label(&self, node: Self::NodeId) -> String {
        self.0[node].label.to_owned()
    }

    fn hyperlink(&self, node: usize) -> Option<moli_layout::LayoutHyperlink<usize>> {
        (self.0[node].local_name == "a").then(|| moli_layout::LayoutHyperlink {
            url: self.0[node].label.into(),
            destination: None,
        })
    }

    fn scroll_offset(&self, node: Self::NodeId) -> LayoutPoint {
        self.0[node].scroll
    }
}

#[derive(Default)]
struct Styles(HashMap<usize, ResolvedLayoutStyle>);

impl LayoutStyleResolver<usize> for Styles {
    fn element_styles(
        &mut self,
        node: usize,
    ) -> Result<Option<ResolvedLayoutElementStyles>, LayoutError> {
        Ok(self
            .0
            .get(&node)
            .cloned()
            .map(ResolvedLayoutElementStyles::from_primary))
    }
}

fn resolved(display: LayoutDisplay, taffy: Style<Atom>) -> ResolvedLayoutStyle {
    ResolvedLayoutStyle::synthetic(display, taffy, PaintColor::TRANSPARENT)
}

fn fixed_size(display: LayoutDisplay, width: f32, height: f32) -> ResolvedLayoutStyle {
    resolved(
        display,
        Style {
            size: Size {
                width: Dimension::length(width),
                height: Dimension::length(height),
            },
            ..Style::default()
        },
    )
}

fn build(source: &Source, styles: &mut Styles) -> LayoutPassResult<usize> {
    build_with_request(
        source,
        styles,
        LayoutPassRequest::new(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test),
    )
}

#[test]
fn layout_at_the_depth_limit_fits_a_bounded_stack() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            let depth = 512;
            let source = Source(
                (0..depth)
                    .map(|id| Node::element("nested", (id + 1..depth).take(1).collect()))
                    .collect(),
            );
            for (display, numeric_display) in [
                (LayoutDisplay::Block, taffy::Display::Block),
                (LayoutDisplay::Flex, taffy::Display::Flex),
                (LayoutDisplay::Grid, taffy::Display::Grid),
            ] {
                let mut styles = Styles(
                    (0..depth)
                        .map(|id| {
                            (
                                id,
                                resolved(
                                    display,
                                    Style {
                                        display: numeric_display,
                                        size: Size {
                                            width: length(32.0),
                                            height: length(16.0),
                                        },
                                        ..Style::default()
                                    },
                                ),
                            )
                        })
                        .collect(),
                );
                let output = build_with_request(
                    &source,
                    &mut styles,
                    LayoutPassRequest::with_paint(
                        LayoutViewport::new(320, 240, 1.0),
                        LayoutFlushReason::Test,
                    ),
                );
                assert_eq!(output.metrics.box_count, depth, "{display:?}");
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn owned_links_are_collected_only_for_printing_and_do_not_change_paint() {
    let (raster, print) = {
        let source = Source(vec![
            Node::element("root", vec![1]),
            Node::html_element("https://example.com/link", "a", vec![2]),
            Node::element("child", vec![]),
        ]);
        let mut styles = Styles(HashMap::from([
            (0, fixed_size(LayoutDisplay::Block, 320.0, 240.0)),
            (1, fixed_size(LayoutDisplay::Block, 100.0, 40.0)),
            (2, fixed_size(LayoutDisplay::Block, 30.0, 20.0)),
        ]));
        let viewport = LayoutViewport::new(320, 240, 1.0);
        let raster = build_with_request(
            &source,
            &mut styles,
            LayoutPassRequest::with_paint(viewport, LayoutFlushReason::Test),
        )
        .into_paint_snapshot()
        .unwrap();
        let print = build_with_request(
            &source,
            &mut styles,
            LayoutPassRequest::with_paint(viewport, LayoutFlushReason::Print),
        )
        .into_paint_snapshot()
        .unwrap();
        (raster, print)
    };
    assert!(raster.links.is_empty());
    assert_eq!(raster.fragments, print.fragments);
    assert_eq!(print.links.len(), 2, "anchor and inherited child regions");
    assert!(
        print
            .links
            .iter()
            .all(|link| link.target.url.as_ref() == "https://example.com/link")
    );
    assert_eq!(print.links[0].rect.width, 100.0);
}

fn build_with_request(
    source: &Source,
    styles: &mut Styles,
    request: LayoutPassRequest,
) -> LayoutPassResult<usize> {
    build_layout_pass(source, styles, &mut DocumentLayoutServices::new(), request).unwrap()
}

fn assert_fragment_batches_match_direct_queries(
    output: &LayoutPassResult<usize>,
    sources: std::ops::Range<usize>,
) {
    let queries = LayoutQueryBatch::new(
        sources
            .flat_map(|source| {
                [
                    LayoutQuery::BoxModel { source },
                    LayoutQuery::ClientRects { source },
                    LayoutQuery::ContentQuads { source },
                    LayoutQuery::TextRangeRects {
                        source,
                        utf16_range: 0..2,
                    },
                    LayoutQuery::TextRangeRects {
                        source,
                        utf16_range: 1..1,
                    },
                    LayoutQuery::TextRangeRects {
                        source,
                        utf16_range: 2..usize::MAX,
                    },
                ]
            })
            .collect(),
    );
    let expected = queries
        .queries
        .iter()
        .map(|query| output.answer_query(query))
        .collect::<Vec<_>>();
    let answers = output.answer_queries(&queries);
    assert_eq!(answers.answers, expected);
    assert_eq!(answers.metrics, output.metrics);
}

fn assert_close(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() <= 0.05,
        "expected {expected}, got {actual}"
    );
}

fn assert_rect(actual: LayoutRect, expected: LayoutRect) {
    assert_close(actual.x, expected.x);
    assert_close(actual.y, expected.y);
    assert_close(actual.width, expected.width);
    assert_close(actual.height, expected.height);
}

fn assert_balanced_paint_stack(fragments: &[PaintFragment]) {
    let mut depth = 0usize;
    for (index, fragment) in fragments.iter().enumerate() {
        match fragment {
            PaintFragment::PushLayer { .. } | PaintFragment::PushClip { .. } => depth += 1,
            PaintFragment::PopLayer => {
                assert!(depth > 0, "paint stack underflow at fragment {index}");
                depth -= 1;
            }
            _ => {}
        }
    }
    assert_eq!(depth, 0, "paint stream left layers or clips open");
}

fn solid_fill_index(fragments: &[PaintFragment], expected: PaintColor) -> usize {
    fragments
        .iter()
        .position(|fragment| {
            fragment
                .solid_fill()
                .is_some_and(|(_, color, _)| color == expected)
        })
        .unwrap_or_else(|| panic!("missing solid fill {expected:?}"))
}

fn matching_paint_stack_pop(fragments: &[PaintFragment], push_index: usize) -> usize {
    assert!(matches!(
        fragments.get(push_index),
        Some(PaintFragment::PushLayer { .. } | PaintFragment::PushClip { .. })
    ));
    let mut depth = 0usize;
    for (index, fragment) in fragments.iter().enumerate().skip(push_index) {
        match fragment {
            PaintFragment::PushLayer { .. } | PaintFragment::PushClip { .. } => depth += 1,
            PaintFragment::PopLayer => {
                depth -= 1;
                if depth == 0 {
                    return index;
                }
            }
            _ => {}
        }
    }
    panic!("push at fragment {push_index} has no matching pop")
}

fn innermost_active_clip_at(
    fragments: &[PaintFragment],
    fragment_index: usize,
) -> (PaintShape, LayoutTransform2D) {
    let mut stack = Vec::new();
    for fragment in &fragments[..=fragment_index] {
        match fragment {
            PaintFragment::PushLayer { .. } => stack.push(None),
            PaintFragment::PushClip { shape, transform } => {
                stack.push(Some((shape.clone(), *transform)));
            }
            PaintFragment::PopLayer => {
                stack.pop().expect("paint stack must remain balanced");
            }
            _ => {}
        }
    }
    stack
        .into_iter()
        .rev()
        .flatten()
        .next()
        .expect("painted fragment must have an active clip")
}

#[test]
fn overlay_scrollbars_share_layout_paint_and_hit_test_geometry() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("scroller", vec![2]),
        Node::element("oversized-content", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    let scroller = Style {
        size: Size {
            width: length(200.0),
            height: length(100.0),
        },
        overflow: Point {
            x: Overflow::Scroll,
            y: Overflow::Scroll,
        },
        ..Style::default()
    };
    let mut scroller = resolved(LayoutDisplay::Block, scroller);
    let thumb = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let track = PaintColor::new(0.0, 0.0, 1.0, 1.0);
    scroller.set_scrollbar_style(
        LayoutScrollbarWidth::Auto,
        Some(LayoutScrollbarColors::new(thumb, track)),
    );
    styles.0.insert(1, scroller);
    styles
        .0
        .insert(2, fixed_size(LayoutDisplay::Block, 400.0, 300.0));

    let output = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_paint(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test),
    );
    let metrics = output.element_metrics_for_source(1).unwrap();
    assert_eq!(
        metrics.client_size,
        moli_layout::LayoutSize::new(200.0, 100.0)
    );
    assert_eq!(
        metrics.scroll_size,
        moli_layout::LayoutSize::new(400.0, 300.0)
    );
    assert_eq!(
        metrics.maximum_scroll_offset,
        LayoutPoint::new(200.0, 200.0)
    );

    let box_id = output.source_output(1).unwrap().principal_box.unwrap();
    let controls = output.scrollbar_controls(box_id).unwrap();
    let horizontal = controls.horizontal_scrollbar.expect("horizontal control");
    let vertical = controls.vertical_scrollbar.expect("vertical control");
    assert_rect(horizontal.frame, LayoutRect::new(0.0, 92.0, 192.0, 8.0));
    assert_rect(vertical.frame, LayoutRect::new(192.0, 0.0, 8.0, 92.0));
    assert_rect(horizontal.thumb, LayoutRect::new(0.0, 92.0, 96.0, 8.0));
    assert_rect(vertical.thumb, LayoutRect::new(192.0, 0.0, 8.0, 92.0 / 3.0));
    let hit = output
        .scrollbar_hit_test(LayoutPoint::new(196.0, 20.0))
        .expect("thumb should use the frozen paint geometry");
    assert_eq!(hit.source, 1);
    assert_eq!(hit.part, LayoutScrollbarPart::Thumb);
    assert!(
        output
            .scrollbar_hit_test(LayoutPoint::new(196.0, 96.0))
            .is_none()
    );

    let snapshot = output.paint_snapshot().expect("paint request");
    assert_eq!(
        snapshot
            .fragments
            .iter()
            .filter(|fragment| matches!(
                fragment,
                PaintFragment::Fill {
                    shape: PaintShape::RoundedRect { .. },
                    brush: PaintBrush::Solid(color),
                    ..
                } if *color == thumb
            ))
            .count(),
        2
    );
    assert!(snapshot.fragments.iter().any(|fragment| matches!(
        fragment,
        PaintFragment::Fill {
            brush: PaintBrush::Solid(color),
            ..
        } if *color == track
    )));
}

#[test]
fn painted_surface_order_keeps_an_overlay_above_a_scrollbar() {
    let source = Source(vec![
        Node::element("root", vec![1, 3]),
        Node::element("scroller", vec![2]),
        Node::element("oversized-content", Vec::new()),
        Node::element("overlay", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    let positioned = |left, top, width, height| Style {
        position: Position::Absolute,
        inset: Rect {
            left: length(left),
            right: LengthPercentageAuto::auto(),
            top: length(top),
            bottom: LengthPercentageAuto::auto(),
        },
        size: Size {
            width: length(width),
            height: length(height),
        },
        ..Style::default()
    };
    let mut scroller = resolved(
        LayoutDisplay::Block,
        Style {
            overflow: Point {
                x: Overflow::Scroll,
                y: Overflow::Scroll,
            },
            ..positioned(20.0, 20.0, 200.0, 100.0)
        },
    )
    .with_position(moli_layout::LayoutPosition::Absolute);
    scroller.set_scrollbar_style(LayoutScrollbarWidth::Auto, None);
    styles.0.insert(1, scroller);
    styles
        .0
        .insert(2, fixed_size(LayoutDisplay::Block, 400.0, 300.0));
    styles.0.insert(
        3,
        resolved(LayoutDisplay::Block, positioned(200.0, 20.0, 40.0, 100.0))
            .with_position(moli_layout::LayoutPosition::Absolute)
            .with_z_index(10),
    );

    let output = build(&source, &mut styles);
    let point = LayoutPoint::new(216.0, 30.0);
    assert!(matches!(
        output.scrollbar_hit_test(point),
        Some(hit) if hit.source == 1
    ));
    let surfaces = output.painted_surface_hits(point, false);
    assert!(matches!(
        surfaces.first(),
        Some(LayoutPaintedSurfaceHit::Dom(hit)) if hit.source == 3
    ));
    let overlay_order = surfaces[0].paint_order();
    let scrollbar_order = surfaces
        .iter()
        .copied()
        .find_map(|surface| match surface {
            LayoutPaintedSurfaceHit::Control(hit) if hit.source == 1 => Some(hit.paint_order),
            _ => None,
        })
        .expect("covered scrollbar remains in the sampled paint stack");
    assert!(overlay_order > scrollbar_order);
}

#[test]
fn non_viewport_captures_omit_only_the_root_scrollbars() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("oversized-content", Vec::new()),
    ]);
    let mut styles = Styles::default();
    let mut root = fixed_size(LayoutDisplay::Block, 320.0, 240.0);
    let thumb = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let track = PaintColor::new(0.0, 0.0, 1.0, 1.0);
    root.set_scrollbar_style(
        LayoutScrollbarWidth::Auto,
        Some(LayoutScrollbarColors::new(thumb, track)),
    );
    styles.0.insert(0, root);
    styles
        .0
        .insert(1, fixed_size(LayoutDisplay::Block, 640.0, 480.0));

    let scrollbar_fill_count = |snapshot: &moli_layout::PaintSnapshot| {
        snapshot
            .fragments
            .iter()
            .filter(|fragment| {
                matches!(
                    fragment,
                    PaintFragment::Fill {
                        brush: PaintBrush::Solid(color),
                        ..
                    } if *color == thumb || *color == track
                )
            })
            .count()
    };
    let viewport = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_paint(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test),
    );
    assert!(
        scrollbar_fill_count(viewport.paint_snapshot().expect("viewport paint")) >= 4,
        "the viewport capture includes both root controls"
    );

    for capture in [
        PaintCaptureRequest::full_document(),
        PaintCaptureRequest::page_clip(LayoutRect::new(0.0, 0.0, 320.0, 240.0), 1.0),
    ] {
        let output = build_with_request(
            &source,
            &mut styles,
            LayoutPassRequest::with_capture(
                LayoutViewport::new(320, 240, 1.0),
                LayoutFlushReason::Test,
                capture,
            ),
        );
        assert_eq!(
            scrollbar_fill_count(output.paint_snapshot().expect("non-viewport paint")),
            0,
            "full-document and page-clip captures omit root viewport controls"
        );
    }
}

#[test]
fn viewport_paint_culls_offscreen_events_without_losing_transformed_or_fixed_content() {
    let source = Source(vec![
        Node::element("root", vec![1, 2, 3, 4, 5]),
        Node::element("visible", Vec::new()),
        Node::element("deep", Vec::new()),
        Node::element("transformed-into-view", Vec::new()),
        Node::element("viewport-fixed", Vec::new()),
        Node::element("offscreen-context", vec![6]),
        Node::element("offscreen-context-child", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles.0.insert(
        0,
        fixed_size(LayoutDisplay::Block, 120.0, 800.0).with_position(LayoutPosition::Relative),
    );
    let absolute = |top: f32, color: PaintColor| {
        ResolvedLayoutStyle::synthetic(
            LayoutDisplay::Block,
            Style {
                position: Position::Absolute,
                inset: Rect {
                    left: length(10.0),
                    right: LengthPercentageAuto::auto(),
                    top: length(top),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: length(30.0),
                    height: length(20.0),
                },
                ..Style::default()
            },
            color,
        )
        .with_position(LayoutPosition::Absolute)
    };
    let red = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let blue = PaintColor::new(0.0, 0.0, 1.0, 1.0);
    let green = PaintColor::new(0.0, 1.0, 0.0, 1.0);
    let magenta = PaintColor::new(1.0, 0.0, 1.0, 1.0);
    let yellow = PaintColor::new(1.0, 1.0, 0.0, 1.0);
    styles.0.insert(1, absolute(10.0, red));
    styles.0.insert(2, absolute(500.0, blue));
    styles.0.insert(
        3,
        absolute(500.0, green).with_2d_transform(LayoutTransform2D::translation(0.0, -480.0)),
    );
    styles.0.insert(
        4,
        ResolvedLayoutStyle::synthetic(
            LayoutDisplay::Block,
            Style {
                position: Position::Absolute,
                inset: Rect {
                    left: length(60.0),
                    right: LengthPercentageAuto::auto(),
                    top: length(30.0),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: length(30.0),
                    height: length(20.0),
                },
                ..Style::default()
            },
            magenta,
        )
        .with_position(LayoutPosition::Fixed),
    );
    styles.0.insert(
        5,
        absolute(700.0, PaintColor::TRANSPARENT).with_opacity(0.5),
    );
    styles.0.insert(
        6,
        ResolvedLayoutStyle::synthetic(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(30.0),
                    height: length(20.0),
                },
                ..Style::default()
            },
            yellow,
        ),
    );

    let viewport = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_paint(LayoutViewport::new(120, 100, 1.0), LayoutFlushReason::Test),
    );
    let colors = viewport
        .paint_snapshot()
        .expect("viewport paint")
        .fragments
        .iter()
        .filter_map(PaintFragment::solid_fill)
        .map(|(_, color, _)| color)
        .collect::<Vec<_>>();
    assert!(colors.contains(&red));
    assert!(
        colors.contains(&green),
        "the CSS transform moves this box into view"
    );
    assert!(
        colors.contains(&magenta),
        "fixed content is tested in viewport space"
    );
    assert!(!colors.contains(&blue));
    assert!(!colors.contains(&yellow));
    assert!(viewport.metrics.paint_event_count > 0);
    assert!(viewport.metrics.paint_culled_event_count > 0);
    assert!(
        viewport.metrics.paint_culled_event_count < viewport.metrics.paint_event_count,
        "visible paint must remain after culling"
    );
    assert_balanced_paint_stack(&viewport.paint_snapshot().expect("viewport paint").fragments);

    let full_document = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_capture(
            LayoutViewport::new(120, 100, 1.0),
            LayoutFlushReason::Test,
            PaintCaptureRequest::full_document(),
        ),
    );
    let full_colors = full_document
        .paint_snapshot()
        .expect("full-document paint")
        .fragments
        .iter()
        .filter_map(PaintFragment::solid_fill)
        .map(|(_, color, _)| color)
        .collect::<Vec<_>>();
    assert!(full_colors.contains(&blue));
    assert!(full_colors.contains(&yellow));
    assert!(
        full_document.metrics.paint_culled_event_count < viewport.metrics.paint_culled_event_count,
        "the larger capture should discard fewer paint events"
    );

    let deep_clip = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_capture(
            LayoutViewport::new(120, 100, 1.0),
            LayoutFlushReason::Test,
            PaintCaptureRequest::page_clip(LayoutRect::new(0.0, 490.0, 120.0, 40.0), 1.0),
        ),
    );
    let clip_colors = deep_clip
        .paint_snapshot()
        .expect("page clip paint")
        .fragments
        .iter()
        .filter_map(PaintFragment::solid_fill)
        .map(|(_, color, _)| color)
        .collect::<Vec<_>>();
    assert!(clip_colors.contains(&blue));
    assert!(!clip_colors.contains(&red));
    assert!(!clip_colors.contains(&green));
}

#[test]
fn viewport_paint_skips_final_inline_lines_outside_the_capture() {
    const LONG_TEXT: &str = "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty";
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::text("long-text", LONG_TEXT),
    ]);
    let mut styles = Styles::default();
    styles.0.insert(
        0,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(80.0),
                    height: Dimension::auto(),
                },
                ..Style::default()
            },
        ),
    );

    let output = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_paint(LayoutViewport::new(100, 50, 1.0), LayoutFlushReason::Test),
    );
    assert!(output.metrics.paint_text_line_count > 10);
    assert!(output.metrics.paint_culled_text_line_count > 0);
    assert!(
        output.metrics.paint_culled_text_line_count < output.metrics.paint_text_line_count,
        "the first viewport lines must still paint"
    );
    assert!(output.paint_snapshot().is_some());
}

#[test]
fn auto_overlay_scrollbar_does_not_create_perpendicular_overflow() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("scroller", vec![2]),
        Node::element("content", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    // Synthetic Taffy `Scroll` maps to CSS `auto` at this adapter boundary.
    let scroller = Style {
        size: Size {
            width: length(200.0),
            height: length(100.0),
        },
        overflow: Point {
            x: Overflow::Scroll,
            y: Overflow::Scroll,
        },
        ..Style::default()
    };
    styles.0.insert(1, resolved(LayoutDisplay::Block, scroller));
    styles
        .0
        .insert(2, fixed_size(LayoutDisplay::Block, 200.0, 200.0));

    let output = build(&source, &mut styles);
    assert_eq!(output.metrics.numeric_layout_pass_count, 1);
    let metrics = output.element_metrics_for_source(1).unwrap();
    assert_eq!(
        metrics.client_size,
        moli_layout::LayoutSize::new(200.0, 100.0)
    );
    assert_eq!(
        metrics.scroll_size,
        moli_layout::LayoutSize::new(200.0, 200.0)
    );
    let box_id = output.source_output(1).unwrap().principal_box.unwrap();
    let controls = output.scrollbar_controls(box_id).unwrap();
    assert!(controls.horizontal_scrollbar.is_none());
    assert!(controls.vertical_scrollbar.is_some());
}

#[test]
fn hidden_overlay_controls_preserve_geometry_and_scroll_ranges() {
    struct NoFrames;
    impl moli_layout::EmbeddedFrameRenderer<usize> for NoFrames {
        fn render_embedded_frame(
            &mut self,
            _: usize,
            _: LayoutViewport,
            _: Option<moli_layout::EmbeddedFramePaintRequest>,
        ) -> Result<Option<moli_layout::EmbeddedFrameSnapshot<usize>>, LayoutError> {
            Ok(None)
        }
    }

    struct StableStyles(Styles);
    impl LayoutStyleResolver<usize> for StableStyles {
        fn element_styles(
            &mut self,
            node: usize,
        ) -> Result<Option<ResolvedLayoutElementStyles>, LayoutError> {
            self.0.element_styles(node)
        }

        fn can_reuse_element_style(&mut self, _: usize, _: &ResolvedLayoutStyle) -> bool {
            true
        }
    }

    let mut source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("scroller", vec![2]),
        Node::element("content", Vec::new()),
    ]);
    source.0[1].scroll = LayoutPoint::new(0.0, 60.0);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(200.0),
                    height: length(100.0),
                },
                overflow: Point {
                    x: Overflow::Scroll,
                    y: Overflow::Scroll,
                },
                ..Style::default()
            },
        ),
    );
    styles
        .0
        .insert(2, fixed_size(LayoutDisplay::Block, 200.0, 200.0));

    let mut styles = StableStyles(styles);
    let request =
        LayoutPassRequest::with_paint(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test)
            .with_retained_layout_world();
    let mut services = DocumentLayoutServices::default();
    let mut output = build_layout_pass(&source, &mut styles, &mut services, request).unwrap();
    assert_eq!(output.metrics.numeric_layout_pass_count, 1);
    let box_id = output.source_output(1).unwrap().principal_box.unwrap();
    assert!(output.scrollbar_controls(box_id).is_some());
    let shown = output.element_metrics_for_source(1).unwrap();
    assert_eq!(
        shown.client_size,
        moli_layout::LayoutSize::new(200.0, 100.0)
    );
    assert_eq!(
        shown.scroll_size,
        moli_layout::LayoutSize::new(200.0, 200.0)
    );
    assert_eq!(shown.scroll_offset, LayoutPoint::new(0.0, 60.0));
    assert_eq!(shown.maximum_scroll_offset, LayoutPoint::new(0.0, 100.0));
    assert!(shown.allows_user_scroll_y);

    for scrollbars_hidden in [true, false] {
        let prepared = moli_layout::prepare_layout_pass_reusing(
            &source,
            &mut styles,
            request.with_environment(LayoutEnvironment { scrollbars_hidden }),
            Some(output.take_retained_layout().unwrap()),
            Some(&[]),
        )
        .unwrap();
        output = moli_layout::finish_prepared_layout_pass(
            prepared,
            &source,
            &mut services,
            &mut NoFrames,
        )
        .unwrap();
        assert_eq!(output.metrics.numeric_layout_pass_count, 1);
        assert!(output.metrics.retained_box_count > 0);
        assert!(output.metrics.retained_numeric_tree);
        assert_eq!(output.element_metrics_for_source(1).unwrap(), shown);
        let box_id = output.source_output(1).unwrap().principal_box.unwrap();
        assert_eq!(
            output.scrollbar_controls(box_id).is_some(),
            !scrollbars_hidden
        );
    }
}

fn fixed_inline_font() -> (ResolvedLayoutStyle, DocumentLayoutServices) {
    use style::values::computed::font::{
        FamilyName, FontFamily, FontFamilyList, FontFamilyNameSyntax, SingleFontFamily,
    };
    let mut font = style::properties::style_structs::Font::initial_values();
    font.set_font_family(FontFamily {
        families: FontFamilyList {
            list: style::ArcSlice::from_iter(std::iter::once(SingleFontFamily::FamilyName(
                FamilyName {
                    name: Atom::from("Moli Ahem"),
                    syntax: FontFamilyNameSyntax::Quoted,
                },
            ))),
        },
        is_system_font: false,
        is_initial: false,
    });
    let style = ResolvedLayoutStyle::from_stylo(
        style::properties::ComputedValues::initial_values_with_font_override(font),
    );
    let mut services =
        DocumentLayoutServices::with_system_font_policy(moli_layout::SystemFontPolicy::Disabled);
    services
        .register_web_font(moli_layout::WebFontRegistration::new(
            "fixed",
            moli_layout::WebFontFace::new("Moli Ahem"),
            include_bytes!("fixtures/moli-ahem.ttf").to_vec(),
        ))
        .unwrap();
    (style, services)
}

#[test]
fn overlay_scrollbars_preserve_inline_wrapping_when_hidden() {
    const TEXT: &str = concat!(
        "alpha beta gamma delta epsilon zeta eta theta iota kappa ",
        "supercalifragilisticexpialidocious",
    );
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("scroller", vec![2]),
        Node::element("fixed-font", vec![3]),
        Node::text("text", TEXT),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(100.0),
                    height: length(40.0),
                },
                overflow: Point {
                    x: Overflow::Hidden,
                    y: Overflow::Scroll,
                },
                ..Style::default()
            },
        ),
    );

    // The old system-font fixture happened to fit on macOS but exposed
    // hanging-space overflow on Linux. Bind shaping to the same test face.
    let (font_style, mut fixed_services) = fixed_inline_font();
    styles.0.insert(2, font_style);
    let shown = build_layout_pass(
        &source,
        &mut styles,
        &mut fixed_services,
        LayoutPassRequest::new(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test),
    )
    .unwrap();
    assert_eq!(shown.metrics.numeric_layout_pass_count, 1);
    assert_eq!(
        shown.element_metrics_for_source(1).unwrap().client_size,
        moli_layout::LayoutSize::new(100.0, 40.0),
    );
    let scroller_box = shown.source_output(1).unwrap().principal_box.unwrap();
    let controls = shown.scrollbar_controls(scroller_box).unwrap();
    assert!(controls.vertical_scrollbar.is_some());
    assert!(controls.horizontal_scrollbar.is_none());
    assert!(
        !shown
            .scroll_extent(scroller_box)
            .unwrap()
            .allows_user_scroll_x
    );
    let shown_text = shown.text_range_rects(3, 0..TEXT.encode_utf16().count());
    assert!(
        !shown_text.is_empty(),
        "compare real text fragments, not element-only client rects"
    );

    let hidden = build_layout_pass(
        &source,
        &mut styles,
        &mut fixed_services,
        LayoutPassRequest::new(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test)
            .with_environment(LayoutEnvironment {
                scrollbars_hidden: true,
            }),
    )
    .unwrap();
    assert_eq!(
        shown_text,
        hidden.text_range_rects(3, 0..TEXT.encode_utf16().count())
    );
    assert!(
        shown_text
            .iter()
            .any(|quad| quad.points.iter().any(|point| point.x > 100.0)),
        "the unbreakable final word should retain horizontal overflow"
    );
}

#[test]
fn overlay_scrollbars_prepare_static_position_placeholders_once() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("scroller", vec![2, 3]),
        Node::element("content", Vec::new()),
        Node::element("absolute", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(200.0),
                    height: length(100.0),
                },
                overflow: Point {
                    x: Overflow::Scroll,
                    y: Overflow::Scroll,
                },
                ..Style::default()
            },
        ),
    );
    styles
        .0
        .insert(2, fixed_size(LayoutDisplay::Block, 200.0, 200.0));
    styles.0.insert(
        3,
        resolved(
            LayoutDisplay::Block,
            Style {
                position: Position::Absolute,
                size: Size {
                    width: length(20.0),
                    height: length(20.0),
                },
                ..Style::default()
            },
        ),
    );

    let output = build(&source, &mut styles);
    assert_eq!(output.metrics.numeric_layout_pass_count, 1);
    assert_eq!(
        output.metrics.box_count, 5,
        "four source boxes plus one stable static-position placeholder"
    );
    assert!(output.source_output(3).is_some());
}

#[test]
fn nested_overlay_scrollbars_keep_full_scrollports_in_one_pass() {
    for depth in [8usize, 64] {
        let leaf = depth + 1;
        let mut nodes = Vec::with_capacity(leaf + 1);
        nodes.push(Node::element("root", vec![1]));
        for index in 1..=depth {
            nodes.push(Node::element(
                "nested-scroller",
                vec![if index == depth { leaf } else { index + 1 }],
            ));
        }
        nodes.push(Node::element("oversized-leaf", Vec::new()));
        let source = Source(nodes);
        let mut styles = Styles::default();
        styles
            .0
            .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
        for index in 1..=depth {
            styles.0.insert(
                index,
                resolved(
                    LayoutDisplay::Block,
                    Style {
                        size: Size {
                            width: length(200.0),
                            height: length(100.0),
                        },
                        overflow: Point {
                            x: Overflow::Scroll,
                            y: Overflow::Scroll,
                        },
                        ..Style::default()
                    },
                ),
            );
        }
        styles
            .0
            .insert(leaf, fixed_size(LayoutDisplay::Block, 200.0, 200.0));

        let output = build(&source, &mut styles);
        assert_eq!(output.metrics.numeric_layout_pass_count, 1);
        assert_eq!(output.metrics.box_count, depth + 2);
        for index in 1..=depth {
            assert_eq!(
                output
                    .element_metrics_for_source(index)
                    .unwrap()
                    .client_size,
                moli_layout::LayoutSize::new(200.0, 100.0),
            );
        }
        let inner = output.source_output(depth).unwrap().principal_box.unwrap();
        let controls = output.scrollbar_controls(inner).unwrap();
        assert!(controls.vertical_scrollbar.is_some());
        assert!(controls.horizontal_scrollbar.is_none());
    }
}

#[test]
fn overlay_width_changes_controls_and_preserves_client_geometry() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("scroller", vec![2]),
        Node::element("content", Vec::new()),
    ]);
    for (width, thickness) in [
        (LayoutScrollbarWidth::Auto, 8.0),
        (LayoutScrollbarWidth::Thin, 4.0),
        (LayoutScrollbarWidth::None, 0.0),
    ] {
        let mut styles = Styles::default();
        styles
            .0
            .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
        let style = Style {
            size: Size {
                width: length(200.0),
                height: length(100.0),
            },
            overflow: Point {
                x: Overflow::Scroll,
                y: Overflow::Scroll,
            },
            ..Style::default()
        };
        let mut style = resolved(LayoutDisplay::Block, style);
        let colors = LayoutScrollbarColors::new(
            PaintColor::new(1.0, 0.0, 0.0, 1.0),
            PaintColor::new(0.0, 0.0, 1.0, 1.0),
        );
        style.set_scrollbar_style(width, Some(colors));
        styles.0.insert(1, style);
        styles
            .0
            .insert(2, fixed_size(LayoutDisplay::Block, 400.0, 300.0));

        let output = build(&source, &mut styles);
        let metrics = output.element_metrics_for_source(1).unwrap();
        assert_eq!(
            metrics.client_size,
            moli_layout::LayoutSize::new(200.0, 100.0)
        );
        let box_id = output.source_output(1).unwrap().principal_box.unwrap();
        let controls = output.scrollbar_controls(box_id);
        assert_eq!(controls.is_some(), thickness > 0.0);
        if let Some(controls) = controls {
            assert_eq!(
                controls.horizontal_scrollbar.unwrap().frame.height,
                thickness
            );
            assert_eq!(controls.vertical_scrollbar.unwrap().frame.width, thickness);
            assert_eq!(controls.scrollbar_colors, colors);
        } else {
            styles
                .0
                .get_mut(&1)
                .unwrap()
                .set_scrollbar_style(width, None);
            let default_colors = build(&source, &mut styles);
            assert_eq!(
                output.retention_metrics().estimated_geometry_bytes,
                default_colors.retention_metrics().estimated_geometry_bytes,
                "a custom color alone must not retain any control geometry",
            );
        }
    }
}

#[test]
fn overlay_scrollbars_preserve_percentage_sizes_in_block_flex_and_grid() {
    for display in [
        LayoutDisplay::Block,
        LayoutDisplay::Flex,
        LayoutDisplay::Grid,
    ] {
        let source = Source(vec![
            Node::element("root", vec![1]),
            Node::element("scroller", vec![2]),
            Node::element("percentage-child", Vec::new()),
        ]);
        let mut styles = Styles::default();
        styles
            .0
            .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
        let mut scroller = resolved(
            display,
            Style {
                display: match display {
                    LayoutDisplay::Flex => taffy::Display::Flex,
                    LayoutDisplay::Grid => taffy::Display::Grid,
                    LayoutDisplay::Block => taffy::Display::Block,
                    _ => unreachable!(),
                },
                size: Size {
                    width: length(200.0),
                    height: length(100.0),
                },
                overflow: Point {
                    x: Overflow::Scroll,
                    y: Overflow::Scroll,
                },
                ..Style::default()
            },
        );
        scroller.set_scrollbar_style(LayoutScrollbarWidth::Auto, None);
        styles.0.insert(1, scroller);
        styles.0.insert(
            2,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(400.0),
                        height: percent(1.0),
                    },
                    min_size: Size {
                        width: length(400.0),
                        height: Dimension::auto().into(),
                    },
                    ..Style::default()
                },
            ),
        );

        let output = build(&source, &mut styles);
        let scroller_metrics = output.element_metrics_for_source(1).unwrap();
        assert_eq!(
            scroller_metrics.client_size,
            moli_layout::LayoutSize::new(200.0, 100.0),
            "{display:?} scrollport"
        );
        let child_id = output.source_output(2).unwrap().principal_box.unwrap();
        let child = output.box_geometry(child_id).unwrap();
        assert_eq!(child.border_box.height, 100.0, "{display:?} child height");
        assert_eq!(child.layout_origin_in_document.x, 0.0);
    }
}

#[test]
fn html_body_overflow_is_propagated_to_the_viewport_only() {
    for (body_overflow, user_scrolls, has_scrollbar) in [
        (Overflow::Hidden, false, false),
        // Synthetic Taffy `Scroll` maps to CSS `auto` at this adapter seam.
        (Overflow::Scroll, true, true),
        // Viewport `clip` maps to hidden: script scrolling remains possible,
        // while direct user scrolling and scrollbar UI stay disabled.
        (Overflow::Clip, false, false),
    ] {
        let source = Source(vec![
            Node::html_element("html", "html", vec![1]),
            Node::html_element("body", "body", vec![2]),
            Node::element("tall", Vec::new()),
        ]);
        let mut styles = Styles::default();
        styles.0.insert(
            0,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: Dimension::auto(),
                        height: length(100.0),
                    },
                    overflow: Point {
                        x: Overflow::Visible,
                        y: Overflow::Visible,
                    },
                    ..Style::default()
                },
            ),
        );
        styles.0.insert(
            1,
            resolved(
                LayoutDisplay::Block,
                Style {
                    overflow: Point {
                        x: body_overflow,
                        y: body_overflow,
                    },
                    ..Style::default()
                },
            ),
        );
        styles
            .0
            .insert(2, fixed_size(LayoutDisplay::Block, 320.0, 480.0));

        let output = build(&source, &mut styles);
        let root_id = output.source_output(0).unwrap().principal_box.unwrap();
        let root_extent = output.scroll_extent(root_id).unwrap();
        assert!(root_extent.is_scroll_container);
        assert_eq!(root_extent.allows_user_scroll_y, user_scrolls);
        assert_eq!(
            output
                .scrollbar_controls(root_id)
                .is_some_and(|controls| controls.vertical_scrollbar.is_some()),
            has_scrollbar
        );
        assert!(root_extent.maximum_offset.y > 0.0);

        let body_id = output.source_output(1).unwrap().principal_box.unwrap();
        let body_extent = output.scroll_extent(body_id).unwrap();
        assert!(!body_extent.is_scroll_container);
        assert!(!body_extent.clips_overflow);
    }
}

#[test]
fn display_contents_body_cannot_define_viewport_overflow() {
    // Mirrors css/css-overflow/overflow-body-propagation-003.html: a body
    // without a principal box cannot transfer its overflow to the viewport.
    for (display, expected_user_scroll, expected_scrollbar) in [
        (LayoutDisplay::Contents, true, true),
        (LayoutDisplay::Block, false, false),
    ] {
        let source = Source(vec![
            Node::html_element("html", "html", vec![1]),
            Node::html_element("body", "body", vec![2]),
            Node::element("tall", Vec::new()),
        ]);
        let mut styles = Styles::default();
        styles
            .0
            .insert(0, resolved(LayoutDisplay::Block, Style::default()));
        styles.0.insert(
            1,
            resolved(
                display,
                Style {
                    overflow: Point {
                        x: Overflow::Clip,
                        y: Overflow::Clip,
                    },
                    ..Style::default()
                },
            ),
        );
        styles
            .0
            .insert(2, fixed_size(LayoutDisplay::Block, 320.0, 480.0));

        let output = build(&source, &mut styles);
        let root_id = output.source_output(0).unwrap().principal_box.unwrap();
        let root_extent = output.scroll_extent(root_id).unwrap();
        assert_eq!(
            root_extent.allows_user_scroll_y, expected_user_scroll,
            "{display:?} body viewport user-scroll policy"
        );
        assert_eq!(
            output
                .scrollbar_controls(root_id)
                .is_some_and(|controls| controls.vertical_scrollbar.is_some()),
            expected_scrollbar,
            "{display:?} body viewport scrollbar policy"
        );
        if display == LayoutDisplay::Block {
            let body_id = output.source_output(1).unwrap().principal_box.unwrap();
            let body_extent = output.scroll_extent(body_id).unwrap();
            assert!(!body_extent.is_scroll_container);
            assert!(!body_extent.clips_overflow);
        }
    }
}

#[test]
fn viewport_overlay_preserves_initial_containing_block_and_client_size() {
    for content_height in [20.0, 480.0] {
        let source = Source(vec![
            Node::element("root", vec![1]),
            Node::element("auto-width-child", Vec::new()),
        ]);
        let mut styles = Styles::default();
        let mut root = Style {
            overflow: Point {
                x: Overflow::Visible,
                // Synthetic Taffy `Scroll` maps to CSS `auto` at this adapter boundary.
                y: Overflow::Scroll,
            },
            ..Style::default()
        };
        root.size.height = length(240.0);
        let mut root = resolved(LayoutDisplay::Block, root);
        root.set_scrollbar_style(LayoutScrollbarWidth::Auto, None);
        styles.0.insert(0, root);
        let mut child = Style::default();
        child.size.height = length(content_height);
        styles.0.insert(1, resolved(LayoutDisplay::Block, child));

        let output = build(&source, &mut styles);
        let root_metrics = output.element_metrics_for_source(0).unwrap();
        assert_eq!(root_metrics.client_size.width, 320.0);
        assert_eq!(root_metrics.scroll_size.width, 320.0);
        let root_id = output.source_output(0).unwrap().principal_box.unwrap();
        assert_eq!(
            output.scrollbar_controls(root_id).is_some(),
            content_height > 240.0
        );
        let root_geometry = output.box_geometry(root_id).unwrap();
        assert_rect(
            root_geometry.border_box,
            LayoutRect::new(0.0, 0.0, 320.0, 240.0),
        );
        assert_eq!(root_geometry.layout_origin_in_document.x, 0.0);
        let child_id = output.source_output(1).unwrap().principal_box.unwrap();
        let child_geometry = output.box_geometry(child_id).unwrap();
        assert_eq!(child_geometry.border_box.width, 320.0);
        assert_eq!(child_geometry.layout_origin_in_document.x, 0.0);
    }
}

#[test]
fn scrollbar_hit_test_honors_the_same_ancestor_clip_as_paint() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("clipper", vec![2]),
        Node::element("scroller", vec![3]),
        Node::element("oversized-content", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    let clipper = Style {
        size: Size {
            width: length(50.0),
            height: length(50.0),
        },
        overflow: Point {
            x: Overflow::Hidden,
            y: Overflow::Hidden,
        },
        ..Style::default()
    };
    styles.0.insert(1, resolved(LayoutDisplay::Block, clipper));
    let scroller = Style {
        size: Size {
            width: length(200.0),
            height: length(100.0),
        },
        overflow: Point {
            x: Overflow::Scroll,
            y: Overflow::Scroll,
        },
        ..Style::default()
    };
    styles.0.insert(2, resolved(LayoutDisplay::Block, scroller));
    styles
        .0
        .insert(3, fixed_size(LayoutDisplay::Block, 400.0, 300.0));

    let output = build(&source, &mut styles);
    let scroller_id = output.source_output(2).unwrap().principal_box.unwrap();
    assert!(
        output
            .scrollbar_controls(scroller_id)
            .is_some_and(|controls| controls.vertical_scrollbar.is_some())
    );
    assert_eq!(
        output.scrollbar_hit_test(LayoutPoint::new(196.0, 20.0)),
        None,
        "a control clipped out of paint must not intercept input"
    );
}

#[test]
fn fractional_overflow_clip_matches_its_background_paint_edges() {
    for display in [LayoutDisplay::Block, LayoutDisplay::Grid] {
        let source = Source(vec![
            Node::element("root", vec![1]),
            Node::element("clipper", vec![2]),
            Node::element("content", Vec::new()),
        ]);
        let mut styles = Styles::default();
        styles
            .0
            .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
        let background = PaintColor::new(0.0, 1.0, 1.0, 1.0);
        styles.0.insert(
            1,
            ResolvedLayoutStyle::synthetic(
                display,
                Style {
                    size: Size {
                        width: length(200.4),
                        height: length(100.4),
                    },
                    margin: Rect {
                        top: length(0.25),
                        left: length(0.25),
                        ..Rect::zero()
                    },
                    overflow: Point {
                        x: Overflow::Hidden,
                        y: Overflow::Hidden,
                    },
                    ..Style::default()
                },
                background,
            ),
        );
        styles.0.insert(
            2,
            ResolvedLayoutStyle::synthetic(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(300.0),
                        height: length(200.0),
                    },
                    ..Style::default()
                },
                PaintColor::new(1.0, 0.0, 0.0, 1.0),
            ),
        );
        let output = build_with_request(
            &source,
            &mut styles,
            LayoutPassRequest::with_paint(
                LayoutViewport::new(320, 240, 1.0),
                LayoutFlushReason::Test,
            ),
        );
        let snapshot = output.paint_snapshot().unwrap();
        let (background_rect, _, background_transform) = snapshot
            .fragments
            .iter()
            .filter_map(PaintFragment::solid_fill)
            .find(|(_, color, _)| *color == background)
            .unwrap();
        let clips = snapshot
            .fragments
            .iter()
            .filter_map(|fragment| match fragment {
                PaintFragment::PushClip { shape, transform } if shape.bounds().width < 320.0 => {
                    Some((shape.bounds(), *transform))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(!clips.is_empty());
        assert!(clips.iter().all(|(rect, transform)| {
            *rect == background_rect && *transform == background_transform
        }));
    }
}

#[test]
fn adjacent_paint_units_share_their_common_overflow_clip_chain() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("clipper", vec![2, 3]),
        Node::element("first", Vec::new()),
        Node::element("second", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(200.0),
                    height: length(100.0),
                },
                overflow: Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                },
                ..Style::default()
            },
        ),
    );
    for (node, color) in [
        (2, PaintColor::new(1.0, 0.0, 0.0, 1.0)),
        (3, PaintColor::new(0.0, 0.0, 1.0, 1.0)),
    ] {
        styles.0.insert(
            node,
            ResolvedLayoutStyle::synthetic(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(200.0),
                        height: length(40.0),
                    },
                    ..Style::default()
                },
                color,
            ),
        );
    }

    let output = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_paint(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test),
    );
    let snapshot = output.paint_snapshot().expect("paint snapshot");
    let push_clip_count = snapshot
        .fragments
        .iter()
        .filter(|fragment| matches!(fragment, PaintFragment::PushClip { .. }))
        .count();
    let pop_count = snapshot
        .fragments
        .iter()
        .filter(|fragment| matches!(fragment, PaintFragment::PopLayer))
        .count();

    assert_eq!(push_clip_count, 2);
    assert_eq!(pop_count, 2);
    assert_eq!(
        snapshot
            .fragments
            .iter()
            .filter_map(PaintFragment::solid_fill)
            .map(|(_, color, _)| color)
            .collect::<Vec<_>>(),
        vec![
            PaintColor::new(1.0, 0.0, 0.0, 1.0),
            PaintColor::new(0.0, 0.0, 1.0, 1.0),
        ]
    );
}

#[test]
fn equal_sibling_clips_replace_only_the_divergent_stack_suffix() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("outer-clip", vec![2, 4]),
        Node::element("first-clip", vec![3]),
        Node::element("red-content", Vec::new()),
        Node::element("second-clip", vec![5]),
        Node::element("blue-content", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(200.0),
                    height: length(120.0),
                },
                overflow: Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                },
                ..Style::default()
            },
        )
        .with_position(LayoutPosition::Relative),
    );
    let overlapping_clip = || {
        resolved(
            LayoutDisplay::Block,
            Style {
                position: Position::Absolute,
                inset: Rect {
                    left: length(20.0),
                    right: LengthPercentageAuto::auto(),
                    top: length(20.0),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: length(80.0),
                    height: length(60.0),
                },
                overflow: Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                },
                ..Style::default()
            },
        )
        .with_position(LayoutPosition::Absolute)
    };
    styles.0.insert(2, overlapping_clip());
    styles.0.insert(4, overlapping_clip());
    let red = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let blue = PaintColor::new(0.0, 0.0, 1.0, 1.0);
    for (node, color) in [(3, red), (5, blue)] {
        styles.0.insert(
            node,
            ResolvedLayoutStyle::synthetic(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(140.0),
                        height: length(90.0),
                    },
                    ..Style::default()
                },
                color,
            ),
        );
    }

    let output = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_paint(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test),
    );
    let snapshot = output.paint_snapshot().expect("paint snapshot");
    assert_balanced_paint_stack(&snapshot.fragments);
    let red = solid_fill_index(&snapshot.fragments, red);
    let blue = solid_fill_index(&snapshot.fragments, blue);
    assert!(red < blue, "DOM-order siblings must retain paint order");

    let mut clip_depth = snapshot.fragments[..=red]
        .iter()
        .fold(0usize, |depth, fragment| match fragment {
            PaintFragment::PushClip { .. } => depth + 1,
            PaintFragment::PopLayer => depth - 1,
            _ => depth,
        });
    assert_eq!(clip_depth, 2, "red uses the outer and first sibling clips");
    let mut minimum_depth = clip_depth;
    let mut replacement_pushes = 0usize;
    for fragment in &snapshot.fragments[red + 1..blue] {
        match fragment {
            PaintFragment::PushClip { .. } => {
                clip_depth += 1;
                replacement_pushes += 1;
            }
            PaintFragment::PopLayer => {
                clip_depth -= 1;
                minimum_depth = minimum_depth.min(clip_depth);
            }
            _ => {}
        }
    }
    assert_eq!(minimum_depth, 1, "the common outer clip must stay active");
    assert_eq!(replacement_pushes, 1, "only the sibling clip is replaced");
    assert_eq!(
        clip_depth, 2,
        "blue uses the outer and second sibling clips"
    );
}

#[test]
fn stacking_context_effects_bracket_the_active_overflow_clip_stack() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("clipper", vec![2, 3, 4, 5]),
        Node::element("negative-blue", Vec::new()),
        Node::element("red", Vec::new()),
        Node::element("green", Vec::new()),
        Node::element("positive-yellow", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(200.0),
                    height: length(120.0),
                },
                overflow: Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                },
                ..Style::default()
            },
        )
        .with_position(LayoutPosition::Relative),
    );
    let red = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let blue = PaintColor::new(0.0, 0.0, 1.0, 1.0);
    let green = PaintColor::new(0.0, 1.0, 0.0, 1.0);
    let yellow = PaintColor::new(1.0, 1.0, 0.0, 1.0);
    for (node, color) in [(2, blue), (3, red), (4, green), (5, yellow)] {
        let style = ResolvedLayoutStyle::synthetic(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(200.0),
                    height: length(40.0),
                },
                ..Style::default()
            },
            color,
        );
        let style = match node {
            2 => style
                .with_position(LayoutPosition::Absolute)
                .with_z_index(-1)
                .with_opacity(0.4),
            5 => style
                .with_position(LayoutPosition::Absolute)
                .with_z_index(1)
                .with_opacity(0.6),
            _ => style,
        };
        styles.0.insert(node, style);
    }

    let output = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_paint(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test),
    );
    let snapshot = output.paint_snapshot().expect("paint snapshot");
    assert_balanced_paint_stack(&snapshot.fragments);
    let red = solid_fill_index(&snapshot.fragments, red);
    let blue = solid_fill_index(&snapshot.fragments, blue);
    let green = solid_fill_index(&snapshot.fragments, green);
    let yellow = solid_fill_index(&snapshot.fragments, yellow);
    let negative_effect_push = snapshot
        .fragments
        .iter()
        .position(|fragment| {
            matches!(
                fragment,
                PaintFragment::PushLayer { opacity, .. }
                    if (*opacity - 0.4).abs() < f32::EPSILON
            )
        })
        .expect("negative opacity stacking-context layer");
    let negative_effect_pop = matching_paint_stack_pop(&snapshot.fragments, negative_effect_push);
    let positive_effect_push = snapshot
        .fragments
        .iter()
        .position(|fragment| {
            matches!(
                fragment,
                PaintFragment::PushLayer { opacity, .. }
                    if (*opacity - 0.6).abs() < f32::EPSILON
            )
        })
        .expect("positive opacity stacking-context layer");
    let positive_effect_pop = matching_paint_stack_pop(&snapshot.fragments, positive_effect_push);

    assert!(
        negative_effect_push < blue
            && blue < negative_effect_pop
            && negative_effect_pop < red
            && red < green
            && green < positive_effect_push
            && positive_effect_push < yellow
            && yellow < positive_effect_pop,
        "negative, in-flow, and positive stacking levels must retain CSS paint order"
    );
    assert!(
        snapshot.fragments[negative_effect_push + 1..blue]
            .iter()
            .any(|fragment| matches!(fragment, PaintFragment::PushClip { .. })),
        "the overflow clip must open inside the negative effect layer"
    );
    assert!(
        snapshot.fragments[negative_effect_pop + 1..red]
            .iter()
            .any(|fragment| matches!(fragment, PaintFragment::PushClip { .. })),
        "the overflow clip must reopen after the negative effect layer"
    );
    assert!(
        snapshot.fragments[green + 1..positive_effect_push]
            .iter()
            .any(|fragment| matches!(fragment, PaintFragment::PopLayer)),
        "the overflow clip must close before the positive effect layer"
    );
    assert!(
        snapshot.fragments[positive_effect_push + 1..yellow]
            .iter()
            .any(|fragment| matches!(fragment, PaintFragment::PushClip { .. })),
        "the overflow clip must reopen inside the positive effect layer"
    );
}

#[test]
fn equal_local_clips_in_distinct_transform_spaces_are_not_reused() {
    let source = Source(vec![
        Node::element("root", vec![1, 3]),
        Node::element("first-transformed-clip", vec![2]),
        Node::element("red", Vec::new()),
        Node::element("second-transformed-clip", vec![4]),
        Node::element("blue", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles.0.insert(
        0,
        fixed_size(LayoutDisplay::Block, 320.0, 240.0).with_position(LayoutPosition::Relative),
    );
    let transformed_clip = |transform| {
        resolved(
            LayoutDisplay::Block,
            Style {
                position: Position::Absolute,
                inset: Rect {
                    left: length(20.0),
                    right: LengthPercentageAuto::auto(),
                    top: length(20.0),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: length(80.0),
                    height: length(60.0),
                },
                overflow: Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                },
                ..Style::default()
            },
        )
        .with_position(LayoutPosition::Absolute)
        .with_2d_transform(transform)
    };
    styles.0.insert(
        1,
        transformed_clip(LayoutTransform2D::translation(10.0, 5.0)),
    );
    styles.0.insert(
        3,
        transformed_clip(LayoutTransform2D::translation(70.0, 15.0)),
    );
    let red = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let blue = PaintColor::new(0.0, 0.0, 1.0, 1.0);
    for (node, color) in [(2, red), (4, blue)] {
        styles.0.insert(
            node,
            ResolvedLayoutStyle::synthetic(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(140.0),
                        height: length(90.0),
                    },
                    ..Style::default()
                },
                color,
            ),
        );
    }

    let output = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_paint(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test),
    );
    let snapshot = output.paint_snapshot().expect("paint snapshot");
    assert_balanced_paint_stack(&snapshot.fragments);
    let red_clip = innermost_active_clip_at(
        &snapshot.fragments,
        solid_fill_index(&snapshot.fragments, red),
    );
    let blue_clip = innermost_active_clip_at(
        &snapshot.fragments,
        solid_fill_index(&snapshot.fragments, blue),
    );

    assert_eq!(
        red_clip.0, blue_clip.0,
        "the fixture deliberately gives both clips identical local geometry"
    );
    assert_ne!(
        red_clip.1, blue_clip.1,
        "equal local shapes in different coordinate spaces need distinct clip commands"
    );
    assert_ne!(
        red_clip.1.map_rect(red_clip.0.bounds()).bounding_rect(),
        blue_clip.1.map_rect(blue_clip.0.bounds()).bounding_rect(),
        "the two clips must land at their own transformed surface positions"
    );
}

#[test]
fn non_invertible_descendant_does_not_hide_a_valid_root_scrollbar_hit() {
    let source = Source(vec![
        Node::element("root", vec![1, 3]),
        Node::element("singular-scroller", vec![2]),
        Node::element("nested-content", Vec::new()),
        Node::element("root-overflow", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    let scroller = Style {
        size: Size {
            width: length(200.0),
            height: length(100.0),
        },
        overflow: Point {
            x: Overflow::Scroll,
            y: Overflow::Scroll,
        },
        ..Style::default()
    };
    styles.0.insert(
        1,
        resolved(LayoutDisplay::Block, scroller)
            .with_2d_transform(LayoutTransform2D::scale(0.0, 0.0)),
    );
    styles
        .0
        .insert(2, fixed_size(LayoutDisplay::Block, 400.0, 300.0));
    styles
        .0
        .insert(3, fixed_size(LayoutDisplay::Block, 500.0, 500.0));

    let output = build(&source, &mut styles);
    let hit = output
        .scrollbar_hit_test(LayoutPoint::new(316.0, 60.0))
        .expect("root scrollbar remains hittable past a singular candidate");
    assert_eq!(hit.source, 0);
}

#[test]
fn display_none_root_uses_an_unmapped_internal_carrier() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("suppressed-child", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, resolved(LayoutDisplay::None, Style::default()));
    styles
        .0
        .insert(1, fixed_size(LayoutDisplay::Block, 100.0, 20.0));

    let output = build(&source, &mut styles);
    assert!(output.source_output(0).is_none());
    assert!(output.client_rects_for_source(0).is_empty());
    assert!(output.box_model_for_source(0).is_none());
    assert!(output.source_output(1).is_none());
}

#[test]
fn frozen_used_insets_retain_the_static_position_after_previous_flow_content() {
    let source = Source(vec![
        Node::element("root", vec![1, 2]),
        Node::element("previous", Vec::new()),
        Node::element("positioned", Vec::new()),
    ]);
    let mut styles = Styles(HashMap::from([
        (
            0,
            fixed_size(LayoutDisplay::Block, 240.0, 100.0).with_position(LayoutPosition::Relative),
        ),
        (1, fixed_size(LayoutDisplay::Block, 40.0, 17.0)),
        (
            2,
            fixed_size(LayoutDisplay::Block, 40.0, 20.0).with_position(LayoutPosition::Absolute),
        ),
    ]));
    let output = build(&source, &mut styles);
    drop(styles);
    drop(source);
    assert_eq!(output.used_insets_for_source(1), None);
    assert_eq!(
        output.used_insets_for_source(2),
        Some(moli_layout::LayoutUsedInsets {
            left: 0.0,
            top: 17.0,
            right: 200.0,
            bottom: 63.0
        })
    );
}

#[test]
fn frozen_used_size_keeps_its_sizing_basis_after_style_inputs_are_discarded() {
    for box_sizing in [BoxSizing::ContentBox, BoxSizing::BorderBox] {
        let source = Source(vec![
            Node::element("root", vec![1]),
            Node::element("sized", Vec::new()),
        ]);
        let mut styles = Styles::default();
        styles
            .0
            .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
        styles.0.insert(
            1,
            resolved(
                LayoutDisplay::Block,
                Style {
                    box_sizing,
                    size: Size {
                        width: length(100.25),
                        height: length(50.5),
                    },
                    padding: Rect {
                        left: length(10.0),
                        right: length(10.0),
                        top: length(10.0),
                        bottom: length(10.0),
                    },
                    border: Rect {
                        left: length(5.0),
                        right: length(5.0),
                        top: length(5.0),
                        bottom: length(5.0),
                    },
                    ..Style::default()
                },
            ),
        );
        let output = build(&source, &mut styles);
        drop(styles);
        drop(source);
        assert_eq!(
            output.used_size_for_source(1),
            Some(moli_layout::LayoutUsedSize {
                width: 100.25,
                height: 50.5,
                inline_size: 100.25,
                block_size: 50.5
            })
        );
        let retention = output.retention_metrics();
        let used_sizes = output.used_sizes().collect::<HashMap<_, _>>();
        assert_eq!(used_sizes.len(), 2);
        assert_eq!(used_sizes.get(&1).copied(), output.used_size_for_source(1));
        assert_eq!(
            output.retention_metrics(),
            retention,
            "the batch lookup must stay outside the frozen tree"
        );
        let model = output.box_model_for_source(1).expect("sized box");
        let expected_border_width = if box_sizing == BoxSizing::ContentBox {
            130.25
        } else {
            100.25
        };
        assert_close(model.border.bounding_rect().width, expected_border_width);
        assert!(output.paint_snapshot().is_none());
    }
}

#[test]
fn frozen_used_size_excludes_non_replaced_inlines_and_suppressed_boxes() {
    let source = Source(vec![
        Node::element("root", vec![1, 2, 3]),
        Node::element("inline", Vec::new()),
        Node::element("none", Vec::new()),
        Node::element("contents", vec![4]),
        Node::element("child", Vec::new()),
    ]);
    let mut styles = Styles::default();
    for (index, display) in [
        LayoutDisplay::Block,
        LayoutDisplay::Inline,
        LayoutDisplay::None,
        LayoutDisplay::Contents,
        LayoutDisplay::Block,
    ]
    .into_iter()
    .enumerate()
    {
        styles.0.insert(index, fixed_size(display, 60.0, 25.0));
    }
    let output = build(&source, &mut styles);
    let used_sizes = output.used_sizes().collect::<HashMap<_, _>>();
    assert_eq!(
        used_sizes.len(),
        2,
        "only the root and the displayed child have sizing boxes"
    );
    for source in [1, 2, 3, usize::MAX] {
        assert!(!used_sizes.contains_key(&source));
        assert_eq!(
            output.used_size_for_source(source),
            None,
            "source {source} must not have a CSS sizing box"
        );
    }
    assert_eq!(
        output.used_size_for_source(4),
        Some(moli_layout::LayoutUsedSize {
            width: 60.0,
            height: 25.0,
            inline_size: 60.0,
            block_size: 25.0
        })
    );
    assert_eq!(used_sizes.get(&4).copied(), output.used_size_for_source(4));
}

#[test]
fn pass_result_owns_complete_box_models_and_answers_a_batch_from_one_pass() {
    let source = Source(vec![Node::element("root", Vec::new())]);
    let mut styles = Styles::default();
    styles.0.insert(
        0,
        resolved(
            LayoutDisplay::Block,
            Style {
                box_sizing: BoxSizing::ContentBox,
                size: Size {
                    width: length(100.0),
                    height: length(60.0),
                },
                margin: Rect {
                    left: length(3.0),
                    right: length(3.0),
                    top: length(3.0),
                    bottom: length(3.0),
                },
                padding: Rect {
                    left: length(5.0),
                    right: length(5.0),
                    top: length(5.0),
                    bottom: length(5.0),
                },
                border: Rect {
                    left: length(2.0),
                    right: length(2.0),
                    top: length(2.0),
                    bottom: length(2.0),
                },
                ..Style::default()
            },
        ),
    );

    let output = build(&source, &mut styles);
    assert!(output.paint_snapshot().is_none());
    assert_eq!(output.metrics.paint_operation_count, 0);
    let model = output.box_model_for_source(0).unwrap();
    assert_rect(
        model.content.bounding_rect(),
        LayoutRect::new(10.0, 10.0, 100.0, 60.0),
    );
    assert_rect(
        model.padding.bounding_rect(),
        LayoutRect::new(5.0, 5.0, 110.0, 70.0),
    );
    assert_rect(
        model.border.bounding_rect(),
        LayoutRect::new(3.0, 3.0, 114.0, 74.0),
    );
    assert_rect(
        model.margin.bounding_rect(),
        LayoutRect::new(0.0, 0.0, 120.0, 80.0),
    );
    let quads = output.content_quads_for_source(0);
    assert_eq!(quads.len(), 1);
    assert_rect(
        quads[0].bounding_rect(),
        LayoutRect::new(3.0, 3.0, 114.0, 74.0),
    );

    let queries = LayoutQueryBatch::new(vec![
        LayoutQuery::DocumentMetrics,
        LayoutQuery::BoxModel { source: 0 },
        LayoutQuery::ClientRects { source: 0 },
        LayoutQuery::ElementMetrics { source: 0 },
        LayoutQuery::ElementMetrics { source: usize::MAX },
    ]);
    let answers = output.answer_queries(&queries);
    assert_eq!(answers.answers.len(), 5);
    for (query, answer) in queries.queries.iter().zip(&answers.answers) {
        assert_eq!(&output.tree.answer_query(query), answer);
    }
    assert_eq!(answers.metrics.reason, LayoutFlushReason::Test);
    assert_eq!(answers.metrics.box_count, output.boxes.len());
    assert!(matches!(
        answers.answers[0],
        LayoutQueryAnswer::DocumentMetrics(_)
    ));
    assert!(matches!(
        answers.answers[1],
        LayoutQueryAnswer::BoxModel(Some(_))
    ));
    assert!(matches!(
        &answers.answers[2],
        LayoutQueryAnswer::ClientRects(rects) if rects.len() == 1
    ));
    assert!(matches!(
        answers.answers[3],
        LayoutQueryAnswer::ElementMetrics(Some(_))
    ));
    assert_eq!(answers.answers[4], LayoutQueryAnswer::ElementMetrics(None));
}

#[test]
fn own_border_is_visual_geometry_not_scrollable_content() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("bordered-child", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                box_sizing: BoxSizing::ContentBox,
                size: Size {
                    width: length(100.0),
                    height: length(60.0),
                },
                border: Rect {
                    left: length(7.0),
                    right: length(11.0),
                    top: length(5.0),
                    bottom: length(13.0),
                },
                ..Style::default()
            },
        ),
    );

    let output = build(&source, &mut styles);
    let metrics = output.element_metrics_for_source(1).unwrap();
    assert_eq!(
        metrics.client_size,
        moli_layout::LayoutSize::new(100.0, 60.0)
    );
    assert_eq!(metrics.scroll_size, metrics.client_size);
    assert_eq!(metrics.client_border, LayoutPoint::new(7.0, 5.0));
}

#[test]
fn pass_output_freezes_into_the_sole_queryable_retained_tree() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("target", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 200.0, 100.0));
    styles
        .0
        .insert(1, fixed_size(LayoutDisplay::Block, 80.0, 30.0));

    let output = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_paint(LayoutViewport::new(200, 100, 1.0), LayoutFlushReason::Test),
    );
    assert!(output.paint_snapshot().is_some());
    let metrics = output.metrics;
    let tree = output.into_tree();

    assert!(tree.source_output(1).is_some());
    assert_eq!(
        tree.hit_test(LayoutPoint::new(10.0, 10.0), false)
            .expect("the frozen tree derives a hit-test view")
            .source,
        1
    );
    let answers = tree.answer_queries(
        &LayoutQueryBatch::new(vec![LayoutQuery::BoxModel { source: 1 }]),
        metrics,
    );
    assert!(matches!(
        answers.answers.as_slice(),
        [LayoutQueryAnswer::BoxModel(Some(_))]
    ));
}

#[test]
fn document_content_size_includes_visible_descendant_end_margin() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("overflowing-child", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(100.0),
                    height: length(250.0),
                },
                margin: Rect {
                    left: length(0.0),
                    right: length(0.0),
                    top: length(0.0),
                    bottom: length(30.0),
                },
                ..Style::default()
            },
        ),
    );

    let output = build(&source, &mut styles);
    assert_eq!(
        output.content_size,
        moli_layout::LayoutSize::new(320.0, 280.0)
    );
}

#[test]
fn initial_containing_block_absolute_box_expands_root_scrollable_overflow() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("viewport-absolute", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                position: Position::Absolute,
                inset: Rect {
                    left: length(500.0),
                    right: LengthPercentageAuto::auto(),
                    top: length(400.0),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: length(50.0),
                    height: length(50.0),
                },
                ..Style::default()
            },
        ),
    );

    let output = build(&source, &mut styles);
    assert_eq!(
        output.content_size,
        moli_layout::LayoutSize::new(550.0, 450.0)
    );
    let root_metrics = output.element_metrics_for_source(0).unwrap();
    assert_eq!(root_metrics.scroll_size.width, 550.0);
    assert_eq!(root_metrics.scroll_size.height, 450.0);
    assert_rect(
        root_metrics.scrollport.bounding_rect(),
        LayoutRect::new(0.0, 0.0, 320.0, 240.0),
    );
    assert_eq!(
        root_metrics.maximum_scroll_offset,
        LayoutPoint::new(230.0, 210.0)
    );
}

#[test]
fn inline_output_preserves_line_text_and_utf16_source_fragments() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("inline", vec![2]),
        Node::text("text", "ab😀cd"),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 200.0, 80.0));
    styles
        .0
        .insert(1, resolved(LayoutDisplay::Inline, Style::default()));
    styles
        .0
        .insert(2, resolved(LayoutDisplay::Inline, Style::default()));

    let output = build(&source, &mut styles);
    assert!(output.fragments.iter().any(|fragment| matches!(
        fragment.kind,
        LayoutFragmentKind::Line {
            owner: _,
            line_index: 0,
            ..
        }
    )));
    let text_fragments = output
        .source_output(2)
        .unwrap()
        .fragments
        .iter()
        .filter_map(|id| output.fragment(*id))
        .filter_map(|fragment| match &fragment.kind {
            LayoutFragmentKind::Text {
                source_utf16_range, ..
            } => Some(source_utf16_range.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(!text_fragments.is_empty());
    assert_eq!(text_fragments.first().unwrap().start, 0);
    assert_eq!(text_fragments.last().unwrap().end, 6);

    let inline_model = output.box_model_for_source(1).unwrap();
    assert!(inline_model.border.bounding_rect().width > 0.0);
    assert_eq!(output.client_rects_for_source(1).len(), 1);
    let range_rects = output.text_range_rects(2, 2..4);
    assert!(!range_rects.is_empty());
    assert!(
        range_rects
            .iter()
            .all(|quad| quad.bounding_rect().width > 0.0)
    );
    assert_eq!(
        output.text_range_rects(2, 0..6).len(),
        1,
        "adjacent Parley clusters on one directional line are one CSSOM Range rect"
    );
    let scroll_geometry = output
        .scroll_into_view_geometry_for_source(2)
        .expect("rendered text fragments should provide scroll target geometry");
    assert!(!scroll_geometry.target_rects.is_empty());
    assert_eq!(scroll_geometry.scroll_containers.len(), 1);
}

#[test]
fn inline_offset_metrics_use_fragment_bounds_and_keep_empty_sibling_anchors() {
    let source = Source(vec![
        Node::element("root", vec![1, 3]),
        Node::element("reference", vec![2]),
        Node::text("reference-text", "ref"),
        Node::element("empty-target", vec![4]),
        Node::text("collapsed-trailing-space", " "),
    ]);
    let mut styles = Styles::default();
    styles.0.insert(
        0,
        fixed_size(LayoutDisplay::Block, 80.0, 80.0).with_text_metrics(10.0, 10.0),
    );
    for node in 1..=4 {
        styles.0.insert(
            node,
            resolved(LayoutDisplay::Inline, Style::default()).with_text_metrics(10.0, 10.0),
        );
    }

    let output = build(&source, &mut styles);
    let reference = output
        .element_metrics_for_source(1)
        .expect("reference inline metrics");
    let target = output
        .element_metrics_for_source(3)
        .expect("empty target inline metrics");

    assert!(reference.offset_size.width > 0.0);
    assert_close(
        target.offset_position.x,
        reference.offset_position.x + reference.offset_size.width,
    );
    assert_close(target.offset_position.y, reference.offset_position.y);
}

#[test]
fn multiline_inline_offset_size_is_the_nonempty_fragment_union() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("multiline-inline", vec![2]),
        Node::text("wrapped-text", "ref ref ref"),
    ]);
    let mut styles = Styles::default();
    styles.0.insert(
        0,
        fixed_size(LayoutDisplay::Block, 14.0, 100.0).with_text_metrics(10.0, 10.0),
    );
    for node in 1..=2 {
        styles.0.insert(
            node,
            resolved(LayoutDisplay::Inline, Style::default()).with_text_metrics(10.0, 10.0),
        );
    }

    let output = build(&source, &mut styles);
    let fragments = output
        .client_rects_for_source(1)
        .into_iter()
        .map(|quad| quad.bounding_rect())
        .filter(|rect| rect.width > 0.0 && rect.height > 0.0)
        .collect::<Vec<_>>();
    assert!(
        fragments.len() > 1,
        "the fixture must generate multiple inline fragments: {fragments:?}"
    );
    let union = fragments[1..]
        .iter()
        .copied()
        .fold(fragments[0], LayoutRect::union);
    let metrics = output
        .element_metrics_for_source(1)
        .expect("multiline inline metrics");

    assert_close(metrics.offset_position.x, fragments[0].x);
    assert_close(metrics.offset_position.y, fragments[0].y);
    assert_close(metrics.offset_size.width, union.width);
    assert_close(metrics.offset_size.height, union.height);
}

#[test]
fn inline_and_range_rects_use_font_bounds_instead_of_the_css_line_height() {
    const CJK_TEXT: &str = "台风白海豚在浙江玉环沿海登陆";
    const LATIN_TEXT: &str = "Title text";
    let source = Source(vec![
        Node::element("root", vec![1, 3]),
        Node::element("inline", vec![2]),
        Node::text("cjk-text", CJK_TEXT),
        Node::element("latin-inline", vec![4]),
        Node::text("latin-text", LATIN_TEXT),
    ]);
    let mut styles = Styles::default();
    styles.0.insert(
        0,
        fixed_size(LayoutDisplay::Block, 320.0, 80.0).with_text_metrics(14.0, 36.0),
    );
    for node in 1..=4 {
        styles.0.insert(
            node,
            resolved(LayoutDisplay::Inline, Style::default()).with_text_metrics(16.0, 36.0),
        );
    }

    let output = build(&source, &mut styles);
    let line_rect = output
        .fragments
        .iter()
        .find_map(|fragment| {
            matches!(fragment.kind, LayoutFragmentKind::Line { .. }).then_some(fragment.rect)
        })
        .expect("one line fragment");
    let cjk_inline_rect = output.client_rects_for_source(1)[0].bounding_rect();
    let cjk_range_rect =
        output.text_range_rects(2, 0..CJK_TEXT.encode_utf16().count())[0].bounding_rect();
    let latin_range_rect =
        output.text_range_rects(4, 0..LATIN_TEXT.encode_utf16().count())[0].bounding_rect();

    assert!(
        line_rect.height >= 36.0,
        "the requested CSS line height remains the line-box floor: {line_rect:?}"
    );
    assert!(
        cjk_inline_rect.height < line_rect.height,
        "inline geometry must use the font box, not the CSS line box: {cjk_inline_rect:?}"
    );
    assert_rect(cjk_range_rect, cjk_inline_rect);
    assert_close(cjk_range_rect.y, latin_range_rect.y);
    assert_close(cjk_range_rect.height, latin_range_rect.height);
    assert!(cjk_inline_rect.y > line_rect.y);
    assert!(cjk_inline_rect.bottom() < line_rect.bottom());
}

#[test]
fn display_contents_has_no_css_box_but_can_scroll_its_rendered_contents_into_view() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("contents", vec![2]),
        Node::text("text", "rendered contents"),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 200.0, 80.0));
    styles
        .0
        .insert(1, resolved(LayoutDisplay::Contents, Style::default()));
    styles
        .0
        .insert(2, resolved(LayoutDisplay::Inline, Style::default()));

    let output = build(&source, &mut styles);
    assert_fragment_batches_match_direct_queries(&output, 0..5);
    let contents = output.source_output(1).expect("display: contents source");
    assert!(contents.principal_box.is_none());
    assert!(contents.fragments.is_empty());
    assert!(output.box_model_for_source(1).is_none());
    assert!(output.client_rects_for_source(1).is_empty());

    let scroll_geometry = output
        .scroll_into_view_geometry_for_source(1)
        .expect("rendered descendants should provide a scroll target");
    assert!(!scroll_geometry.target_rects.is_empty());
    assert_eq!(scroll_geometry.scroll_containers.len(), 1);
}

#[test]
fn event_offset_uses_the_shared_ifc_space_for_inline_targets() {
    let source = Source(vec![
        Node::element("root", vec![1, 2]),
        Node::text("prefix", "prefix"),
        Node::element("inline", vec![3]),
        Node::text("target", "target"),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 200.0, 80.0));
    for node in 1..=3 {
        styles
            .0
            .insert(node, resolved(LayoutDisplay::Inline, Style::default()));
    }

    let output = build(&source, &mut styles);
    let inline_rect = output.client_rects_for_source(2)[0].bounding_rect();
    assert!(
        inline_rect.x > 0.0,
        "the prefix must move the inline target"
    );
    let metrics = output
        .element_metrics_for_source(2)
        .expect("the inline target has CSSOM metrics");
    assert_close(metrics.offset_position.x, inline_rect.x);
    assert_close(metrics.offset_position.y, inline_rect.y);
    let point = LayoutPoint::new(inline_rect.x + 1.0, inline_rect.y + 2.0);
    let offset = output
        .event_relative_position(2, &[], point, LayoutPoint::ZERO)
        .offset;
    assert_close(offset.x, point.x);
    assert_close(offset.y, point.y);
    assert_close(point.x - inline_rect.x, 1.0);
}

#[test]
fn caret_query_uses_parley_cluster_sides_and_inline_direction() {
    fn assert_cluster_sides(text: &'static str, expected_rtl: bool) {
        let source = Source(vec![
            Node::element("root", vec![1]),
            Node::text("text", text),
        ]);
        let mut styles = Styles::default();
        styles
            .0
            .insert(0, fixed_size(LayoutDisplay::Block, 200.0, 80.0));
        styles
            .0
            .insert(1, resolved(LayoutDisplay::Inline, Style::default()));

        let output = build(&source, &mut styles);
        let fragment = output
            .source_output(1)
            .into_iter()
            .flat_map(|source| source.fragments)
            .filter_map(|id| output.fragment(id))
            .find(|fragment| {
                matches!(
                    fragment.kind,
                    LayoutFragmentKind::Text {
                        source_utf16_range: ref range,
                        ..
                    } if *range == (0..1)
                )
            })
            .expect("one UTF-16 code-unit text fragment");
        let LayoutFragmentKind::Text { rtl, .. } = &fragment.kind else {
            unreachable!();
        };
        assert_eq!(*rtl, expected_rtl);
        assert!(fragment.rect.width > 0.0);

        let left = output
            .caret_position(LayoutPoint::new(
                fragment.rect.x + fragment.rect.width * 0.25,
                fragment.rect.y + fragment.rect.height * 0.5,
            ))
            .expect("left cluster half should resolve a caret");
        let right = output
            .caret_position(LayoutPoint::new(
                fragment.rect.x + fragment.rect.width * 0.75,
                fragment.rect.y + fragment.rect.height * 0.5,
            ))
            .expect("right cluster half should resolve a caret");
        assert_eq!(left.source, 1);
        assert_eq!(right.source, 1);
        assert_ne!(left.at_source_start, expected_rtl);
        assert_eq!(right.at_source_start, expected_rtl);
        if expected_rtl {
            assert_eq!(left.utf16_offset, Some(1));
            assert_eq!(right.utf16_offset, Some(0));
            assert_close(left.rect.bounding_rect().x, fragment.rect.x);
            assert_close(right.rect.bounding_rect().x, fragment.rect.right());
        } else {
            assert_eq!(left.utf16_offset, Some(0));
            assert_eq!(right.utf16_offset, Some(1));
            assert_close(left.rect.bounding_rect().x, fragment.rect.x);
            assert_close(right.rect.bounding_rect().x, fragment.rect.right());
        }
        assert!(
            left.ancestor_boxes.iter().any(|(source, _)| *source == 0),
            "caret retargeting must receive ancestor box models from the same pass"
        );
    }

    assert_cluster_sides("a", false);
    assert_cluster_sides("א", true);
}

#[test]
fn split_inline_continuations_remain_mapped_to_the_originating_element() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("split-inline", vec![2, 3, 4]),
        Node::text("before", "AA"),
        Node::element("block", Vec::new()),
        Node::text("after", "BB"),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 200.0, 120.0));
    styles
        .0
        .insert(1, resolved(LayoutDisplay::Inline, Style::default()));
    styles
        .0
        .insert(2, resolved(LayoutDisplay::Inline, Style::default()));
    styles
        .0
        .insert(3, fixed_size(LayoutDisplay::Block, 50.0, 20.0));
    styles
        .0
        .insert(4, resolved(LayoutDisplay::Inline, Style::default()));

    let output = build(&source, &mut styles);
    assert_fragment_batches_match_direct_queries(&output, 0..7);
    let rects = output.client_rects_for_source(1);
    assert_eq!(rects.len(), 3, "{rects:?}");
    let first = rects[0].bounding_rect();
    let block_rect = output.client_rects_for_source(3)[0].bounding_rect();
    let wrapper = rects[1].bounding_rect();
    assert_eq!(
        (wrapper.x, wrapper.y, wrapper.width, wrapper.height),
        (0.0, block_rect.y, 200.0, block_rect.height)
    );
    assert_eq!(
        output.content_quads_for_source(1)[1],
        output.content_quads_for_source(3)[0]
    );
    let second = rects[2].bounding_rect();
    assert!(first.width > 0.0 && second.width > 0.0);
    assert!(second.y > first.y, "{rects:?}");
    let union = output
        .box_model_for_source(1)
        .expect("split inline box model")
        .border
        .bounding_rect();
    assert!(union.height >= second.bottom() - first.y);

    // A continuation contributes geometry and hit targets to the original
    // inline without replacing its principal box when paint is requested.
    let painted = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_paint(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test)
            .with_screen_paint(true),
    );
    assert_eq!(painted.client_rects_for_source(1), rects);
    assert_eq!(
        painted.source_output(1).unwrap().principal_box,
        output.source_output(1).unwrap().principal_box
    );
    for rect in [first, second] {
        let point = LayoutPoint::new(rect.x + 1.0, rect.y + 1.0);
        let source = output.hit_test(point, false).unwrap().source;
        assert_eq!(painted.hit_test(point, false).unwrap().source, source);
    }
}

#[test]
fn block_in_inline_offset_parent_uses_the_structural_inline_ancestor() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("positioned-inline", vec![2]),
        Node::element("promoted-block", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 200.0, 120.0));
    styles.0.insert(
        1,
        resolved(LayoutDisplay::Inline, Style::default()).with_position(LayoutPosition::Relative),
    );
    styles
        .0
        .insert(2, fixed_size(LayoutDisplay::Block, 50.0, 20.0));

    let output = build(&source, &mut styles);
    let metrics = output
        .element_metrics_for_source(2)
        .expect("promoted block metrics");
    assert_eq!(metrics.offset_parent, Some(1));
}

#[test]
fn sticky_tracks_viewport_scroll_and_stops_at_its_containing_block() {
    let mut source = Source(vec![
        Node::html_element("root", "html", vec![1]),
        Node::html_element("body", "body", vec![2, 5]),
        Node::element("wrapper", vec![3]),
        Node::element("sticky", vec![4]),
        Node::element("sticky-child", vec![]),
        Node::element("tail", vec![]),
    ]);
    let red = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let mut styles = Styles(HashMap::from([
        (0, resolved(LayoutDisplay::Block, Style::default())),
        (
            1,
            resolved(
                LayoutDisplay::Block,
                Style {
                    overflow: Point {
                        x: Overflow::Hidden,
                        y: Overflow::Scroll,
                    },
                    ..Style::default()
                },
            ),
        ),
        (
            2,
            resolved(
                LayoutDisplay::Flex,
                Style {
                    size: Size {
                        width: length(320.0),
                        height: length(600.0),
                    },
                    ..Style::default()
                },
            ),
        ),
        (
            3,
            ResolvedLayoutStyle::synthetic(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(50.0),
                        height: length(40.0),
                    },
                    margin: Rect {
                        top: length(84.0),
                        ..Rect::zero()
                    },
                    inset: Rect {
                        top: length(60.0),
                        ..Rect::auto()
                    },
                    ..Style::default()
                },
                red,
            )
            .with_position(LayoutPosition::Sticky),
        ),
        (4, fixed_size(LayoutDisplay::Block, 10.0, 10.0)),
        (5, fixed_size(LayoutDisplay::Block, 320.0, 600.0)),
    ]));
    for (requested, applied, expected_y) in [
        (0.0, 0.0, 84.0),
        (100.0, 100.0, 60.0),
        (550.0, 550.0, 10.0),
        (10_000.0, 960.0, -400.0),
        (0.0, 0.0, 84.0),
    ] {
        source.0[0].scroll.y = requested;
        let output = build_with_request(
            &source,
            &mut styles,
            LayoutPassRequest::with_paint(
                LayoutViewport::new(320, 240, 1.0),
                LayoutFlushReason::Test,
            )
            .with_environment(LayoutEnvironment {
                scrollbars_hidden: true,
            }),
        );
        assert_close(output.viewport_scroll.y, applied);
        for node in [3, 4] {
            assert_close(
                output.client_rects_for_source(node)[0].bounding_rect().y,
                expected_y,
            );
        }
        assert_close(
            output
                .element_metrics_for_source(3)
                .unwrap()
                .offset_position
                .y,
            applied + expected_y,
        );
        let fragments = &output.paint_snapshot().unwrap().fragments;
        if expected_y >= 0.0 {
            assert_eq!(
                output
                    .hit_test(LayoutPoint::new(20.0, expected_y + 5.0), false)
                    .unwrap()
                    .source,
                3
            );
            let (rect, _, transform) = fragments[solid_fill_index(fragments, red)]
                .solid_fill()
                .unwrap();
            assert_close(transform.map_rect(rect).bounding_rect().y, expected_y);
        } else {
            assert!(!fragments.iter().any(|fragment| {
                fragment
                    .solid_fill()
                    .is_some_and(|(_, color, _)| color == red)
            }));
        }
    }
}

#[test]
fn sticky_uses_the_nearest_scrollers_applied_offset() {
    let mut source = Source(vec![
        Node::element("root", vec![1, 2, 6]),
        Node::element("spacer", vec![]),
        Node::element("scroller", vec![3]),
        Node::element("content", vec![4, 5]),
        Node::element("sticky", vec![]),
        Node::element("filler", vec![]),
        Node::element("tail", vec![]),
    ]);
    source.0[0].scroll.y = 50.0;
    let mut styles = Styles(HashMap::from([
        (0, fixed_size(LayoutDisplay::Block, 320.0, 1000.0)),
        (1, fixed_size(LayoutDisplay::Block, 200.0, 80.0)),
        (
            2,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(200.0),
                        height: length(120.0),
                    },
                    overflow: Point {
                        x: Overflow::Hidden,
                        y: Overflow::Hidden,
                    },
                    ..Style::default()
                },
            ),
        ),
        (3, fixed_size(LayoutDisplay::Block, 200.0, 600.0)),
        (
            4,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(50.0),
                        height: length(30.0),
                    },
                    inset: Rect {
                        top: length(10.0),
                        ..Rect::auto()
                    },
                    ..Style::default()
                },
            )
            .with_position(LayoutPosition::Sticky),
        ),
        (5, fixed_size(LayoutDisplay::Block, 200.0, 570.0)),
        (6, fixed_size(LayoutDisplay::Block, 200.0, 800.0)),
    ]));
    for direct_child in [false, true] {
        if direct_child {
            source.0[2].children = vec![4, 5];
            source.0[3].children.clear();
        }
        for (requested, applied) in [(0.0, 0.0), (120.0, 120.0), (10_000.0, 480.0)] {
            source.0[2].scroll.y = requested;
            let output = build(&source, &mut styles);
            assert_close(
                output
                    .element_metrics_for_source(2)
                    .unwrap()
                    .scroll_offset
                    .y,
                applied,
            );
            assert_close(output.client_rects_for_source(4)[0].bounding_rect().y, 40.0);
            assert_close(
                output
                    .element_metrics_for_source(4)
                    .unwrap()
                    .offset_position
                    .y,
                90.0 + applied,
            );
        }
    }
}

#[test]
fn scroll_is_sampled_per_pass_and_updates_geometry_clip_and_hit_testing() {
    let mut source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("scroller", vec![2]),
        Node::element("wide-child", Vec::new()),
    ]);
    source.0[1].scroll = LayoutPoint::new(40.0, 30.0);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(100.0),
                    height: length(80.0),
                },
                overflow: Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                },
                ..Style::default()
            },
        ),
    );
    styles
        .0
        .insert(2, fixed_size(LayoutDisplay::Block, 300.0, 200.0));

    let first = build(&source, &mut styles);
    let scroll_box = first.source_output(1).unwrap().principal_box.unwrap();
    let scroll_extent = first.scroll_extent(scroll_box).unwrap();
    assert_eq!(scroll_extent.applied_offset, LayoutPoint::new(40.0, 30.0));
    assert_eq!(scroll_extent.minimum_offset, LayoutPoint::ZERO);
    assert_eq!(scroll_extent.maximum_offset, LayoutPoint::new(200.0, 120.0));
    assert_close(
        first
            .box_model_for_source(2)
            .unwrap()
            .border
            .bounding_rect()
            .x,
        -40.0,
    );
    let first_child_metrics = first
        .element_metrics_for_source(2)
        .expect("the scrolled child has element metrics");
    assert_eq!(
        first_child_metrics.border_origin_in_viewport_ignoring_css_transforms,
        LayoutPoint::new(-40.0, -30.0)
    );
    assert_eq!(
        first
            .hit_test(LayoutPoint::new(10.0, 10.0), false)
            .unwrap()
            .source,
        2
    );
    assert_eq!(
        first
            .hit_test(LayoutPoint::new(150.0, 10.0), false)
            .unwrap()
            .source,
        0
    );

    source.0[1].scroll = LayoutPoint::new(10.0, 0.0);
    let second = build(&source, &mut styles);
    assert_eq!(first.viewport_scroll, LayoutPoint::ZERO);
    assert_eq!(second.viewport_scroll, LayoutPoint::ZERO);
    assert_close(
        second
            .box_model_for_source(2)
            .unwrap()
            .border
            .bounding_rect()
            .x,
        -10.0,
    );
}

#[test]
fn positioned_auto_descendants_paint_after_ordinary_siblings() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("positioned-row", vec![2]),
        Node::element("view", vec![3, 4]),
        Node::element("overlay", Vec::new()),
        Node::element("label", Vec::new()),
    ]);
    let red = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let blue = PaintColor::new(0.0, 0.0, 1.0, 1.0);
    for row_z_index in [None, Some(0)] {
        for opacity in [0.0, 0.5, 1.0] {
            for label_position in [LayoutPosition::Static, LayoutPosition::Relative] {
                let mut styles = Styles::default();
                styles
                    .0
                    .insert(0, fixed_size(LayoutDisplay::Block, 100.0, 80.0));
                let mut row = fixed_size(LayoutDisplay::Block, 80.0, 40.0)
                    .with_position(LayoutPosition::Relative);
                if let Some(z_index) = row_z_index {
                    row = row.with_z_index(z_index);
                }
                styles.0.insert(1, row);
                styles
                    .0
                    .insert(2, fixed_size(LayoutDisplay::Block, 80.0, 40.0));
                styles.0.insert(
                    3,
                    ResolvedLayoutStyle::synthetic(
                        LayoutDisplay::Block,
                        Style {
                            position: Position::Absolute,
                            inset: Rect {
                                left: length(0.0),
                                top: length(0.0),
                                right: LengthPercentageAuto::auto(),
                                bottom: LengthPercentageAuto::auto(),
                            },
                            size: Size {
                                width: length(40.0),
                                height: length(40.0),
                            },
                            ..Style::default()
                        },
                        red,
                    )
                    .with_position(LayoutPosition::Absolute)
                    .with_opacity(opacity),
                );
                styles.0.insert(
                    4,
                    ResolvedLayoutStyle::synthetic(
                        LayoutDisplay::Block,
                        Style {
                            size: Size {
                                width: length(80.0),
                                height: length(40.0),
                            },
                            ..Style::default()
                        },
                        blue,
                    )
                    .with_position(label_position),
                );
                for paint in [false, true] {
                    let viewport = LayoutViewport::new(100, 80, 1.0);
                    let request = if paint {
                        LayoutPassRequest::with_paint(viewport, LayoutFlushReason::Test)
                    } else {
                        LayoutPassRequest::new(viewport, LayoutFlushReason::Test)
                    };
                    let output = build_with_request(&source, &mut styles, request);
                    let overlay_on_top = label_position == LayoutPosition::Static;
                    assert_eq!(
                        output
                            .hit_test(LayoutPoint::new(20.0, 20.0), false)
                            .unwrap()
                            .source,
                        if overlay_on_top { 3 } else { 4 },
                        "row z-index={row_z_index:?}, opacity={opacity}, label={label_position:?}, paint={paint}"
                    );
                    if let Some(snapshot) = output.paint_snapshot() {
                        let fills = snapshot
                            .fragments
                            .iter()
                            .filter_map(|fragment| fragment.solid_fill().map(|(_, color, _)| color))
                            .filter(|color| *color == red || *color == blue)
                            .collect::<Vec<_>>();
                        let expected = if overlay_on_top {
                            vec![blue, red]
                        } else {
                            vec![red, blue]
                        };
                        assert_eq!(fills, expected);
                        // Paint commands remain inside an opacity-zero layer;
                        // the compositor suppresses pixels, not hit geometry.
                        if opacity < 1.0 {
                            assert!(snapshot.fragments.iter().any(|fragment| matches!(
                                fragment,
                                PaintFragment::PushLayer { opacity: layer_opacity, .. }
                                    if *layer_opacity == opacity
                            )));
                        }
                        assert_balanced_paint_stack(&snapshot.fragments);
                    }
                }
            }
        }
    }
}

#[test]
fn ordinary_atomic_inlines_share_paint_and_hit_order_with_their_block_descendants() {
    let red = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let blue = PaintColor::new(0.0, 0.0, 1.0, 1.0);
    let green = PaintColor::new(0.0, 1.0, 0.0, 1.0);
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::html_element("label", "label", vec![2]),
        Node::html_element("atomic", "span", vec![3]),
        Node::html_element("block-child", "span", vec![]),
    ]);
    for display in [
        LayoutDisplay::InlineBlock,
        LayoutDisplay::InlineFlex,
        LayoutDisplay::InlineGrid,
    ] {
        let mut styles = Styles(HashMap::from([
            (0, fixed_size(LayoutDisplay::Block, 320.0, 240.0)),
            (
                1,
                ResolvedLayoutStyle::synthetic(LayoutDisplay::Inline, Style::default(), red),
            ),
            (
                2,
                ResolvedLayoutStyle::synthetic(
                    display,
                    Style {
                        size: Size {
                            width: length(100.0),
                            height: length(60.0),
                        },
                        ..Style::default()
                    },
                    blue,
                ),
            ),
            (
                3,
                ResolvedLayoutStyle::synthetic(
                    LayoutDisplay::Block,
                    Style {
                        size: Size {
                            width: length(40.0),
                            height: length(20.0),
                        },
                        ..Style::default()
                    },
                    green,
                ),
            ),
        ]));
        for paint in [false, true] {
            let viewport = LayoutViewport::new(320, 240, 1.0);
            let request = if paint {
                LayoutPassRequest::with_paint(viewport, LayoutFlushReason::Test)
            } else {
                LayoutPassRequest::new(viewport, LayoutFlushReason::Test)
            };
            let output = build_with_request(&source, &mut styles, request);
            let child = output
                .box_model_for_source(3)
                .unwrap()
                .border
                .bounding_rect();
            let point = LayoutPoint::new(child.x + child.width / 2.0, child.y + child.height / 2.0);
            assert_eq!(
                output.hit_test(point, false).unwrap().source,
                3,
                "{display:?}, paint={paint}"
            );
            if let Some(snapshot) = output.paint_snapshot() {
                let red = solid_fill_index(&snapshot.fragments, red);
                let blue = solid_fill_index(&snapshot.fragments, blue);
                let green = solid_fill_index(&snapshot.fragments, green);
                assert!(
                    red < blue && blue < green,
                    "label, atomic background, then ordinary child: {display:?}"
                );
                assert_balanced_paint_stack(&snapshot.fragments);
            }
        }
    }
}

#[test]
fn ordinary_atomic_inline_keeps_ordinary_descendants_local_and_hoists_positioned_ones() {
    let red = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let blue = PaintColor::new(0.0, 0.0, 1.0, 1.0);
    let green = PaintColor::new(0.0, 1.0, 0.0, 1.0);
    for display in [
        LayoutDisplay::InlineBlock,
        LayoutDisplay::InlineFlex,
        LayoutDisplay::InlineGrid,
    ] {
        for (position, z_index, floated, expected) in [
            (LayoutPosition::Static, None, false, 4),
            (LayoutPosition::Static, None, true, 4),
            (LayoutPosition::Relative, None, false, 3),
            (LayoutPosition::Absolute, None, false, 3),
            (LayoutPosition::Relative, Some(-1), false, 4),
            (LayoutPosition::Relative, Some(0), false, 3),
            (LayoutPosition::Relative, Some(1), false, 3),
        ] {
            // Floats apply to block children, but not to flex/grid items.
            if floated && display != LayoutDisplay::InlineBlock {
                continue;
            }
            // Give the absolute child an explicit, non-stacking positioning
            // ancestor with normal-flow content.
            let absolute = position == LayoutPosition::Absolute;
            let source = Source(vec![
                Node::element("root", vec![1]),
                Node::html_element("label", "label", vec![2, 4]),
                Node::html_element("first-atomic", "span", vec![if absolute { 5 } else { 3 }]),
                Node::html_element("descendant", "span", vec![]),
                Node::html_element("overlapping-atomic", "span", vec![]),
                Node::html_element(
                    "positioning-anchor",
                    "span",
                    if absolute { vec![3, 6] } else { vec![] },
                ),
                Node::html_element("anchor-content", "span", vec![]),
            ]);
            let mut child = ResolvedLayoutStyle::synthetic(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(80.0),
                        height: length(40.0),
                    },
                    inset: Rect {
                        left: length(0.0),
                        top: length(0.0),
                        right: LengthPercentageAuto::auto(),
                        bottom: LengthPercentageAuto::auto(),
                    },
                    ..Style::default()
                },
                green,
            )
            .with_position(position);
            if let Some(z_index) = z_index {
                child = child.with_z_index(z_index);
            }
            if floated {
                child = child.with_float(taffy::Float::Left, taffy::Clear::None);
            }
            let mut styles = Styles(HashMap::from([
                (
                    0,
                    fixed_size(LayoutDisplay::Block, 320.0, 240.0)
                        .with_position(LayoutPosition::Relative),
                ),
                (1, resolved(LayoutDisplay::Inline, Style::default())),
                (
                    2,
                    ResolvedLayoutStyle::synthetic(
                        display,
                        Style {
                            size: Size {
                                width: length(80.0),
                                height: length(40.0),
                            },
                            ..Style::default()
                        },
                        blue,
                    ),
                ),
                (3, child),
                (
                    5,
                    fixed_size(LayoutDisplay::Block, 80.0, 40.0)
                        .with_position(LayoutPosition::Relative),
                ),
                (6, fixed_size(LayoutDisplay::Block, 80.0, 40.0)),
                (
                    4,
                    ResolvedLayoutStyle::synthetic(
                        LayoutDisplay::InlineBlock,
                        Style {
                            size: Size {
                                width: length(80.0),
                                height: length(40.0),
                            },
                            margin: Rect {
                                left: length(-80.0),
                                ..Style::<Atom>::default().margin
                            },
                            ..Style::default()
                        },
                        red,
                    ),
                ),
            ]));
            for paint in [false, true] {
                let viewport = LayoutViewport::new(320, 240, 1.0);
                let request = if paint {
                    LayoutPassRequest::with_paint(viewport, LayoutFlushReason::Test)
                } else {
                    LayoutPassRequest::new(viewport, LayoutFlushReason::Test)
                };
                let output = build_with_request(&source, &mut styles, request);
                let first = output
                    .box_model_for_source(2)
                    .unwrap()
                    .border
                    .bounding_rect();
                let over = output
                    .box_model_for_source(4)
                    .unwrap()
                    .border
                    .bounding_rect();
                assert_rect(first, over);
                let point = LayoutPoint::new(over.x + over.width / 2.0, over.y + over.height / 2.0);
                let descendant = output
                    .box_model_for_source(3)
                    .unwrap()
                    .border
                    .bounding_rect();
                assert!(
                    descendant.contains(point),
                    "{display:?}, {position:?}, z={z_index:?}, float={floated}: child={descendant:?}, atomic={over:?}, point={point:?}"
                );
                assert_eq!(
                    output.hit_test(point, false).unwrap().source,
                    expected,
                    "{display:?}, {position:?}, z={z_index:?}, float={floated}, paint={paint}"
                );
                if let Some(snapshot) = output.paint_snapshot() {
                    let top = snapshot
                        .fragments
                        .iter()
                        .filter_map(PaintFragment::solid_fill)
                        .map(|(_, color, _)| color)
                        .rfind(|color| *color == red || *color == blue || *color == green);
                    assert_eq!(
                        top,
                        Some(if expected == 3 { green } else { red }),
                        "{display:?}, {position:?}, z={z_index:?}, float={floated}"
                    );
                    assert_balanced_paint_stack(&snapshot.fragments);
                }
            }
        }
    }
}

#[test]
fn atomic_inline_local_float_paints_above_later_block_background() {
    let blue = PaintColor::new(0.0, 0.0, 1.0, 1.0);
    let green = PaintColor::new(0.0, 1.0, 0.0, 1.0);
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("atomic", vec![2, 3]),
        Node::element("floating", vec![]),
        Node::element("block", vec![]),
    ]);
    let mut styles = Styles(HashMap::from([
        (0, fixed_size(LayoutDisplay::Block, 320.0, 240.0)),
        (1, fixed_size(LayoutDisplay::InlineBlock, 120.0, 80.0)),
        (
            2,
            ResolvedLayoutStyle::synthetic(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(80.0),
                        height: length(40.0),
                    },
                    ..Style::default()
                },
                green,
            )
            .with_float(taffy::Float::Left, taffy::Clear::None),
        ),
        (
            3,
            ResolvedLayoutStyle::synthetic(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: Dimension::auto(),
                        height: length(80.0),
                    },
                    ..Style::default()
                },
                blue,
            ),
        ),
    ]));
    for paint in [false, true] {
        let viewport = LayoutViewport::new(320, 240, 1.0);
        let request = if paint {
            LayoutPassRequest::with_paint(viewport, LayoutFlushReason::Test)
        } else {
            LayoutPassRequest::new(viewport, LayoutFlushReason::Test)
        };
        let output = build_with_request(&source, &mut styles, request);
        let floating = output
            .box_model_for_source(2)
            .unwrap()
            .border
            .bounding_rect();
        let point = LayoutPoint::new(floating.x + 10.0, floating.y + 10.0);
        assert!(
            output
                .box_model_for_source(3)
                .unwrap()
                .border
                .bounding_rect()
                .contains(point)
        );
        assert_eq!(
            output.hit_test(point, false).unwrap().source,
            2,
            "paint={paint}"
        );
        if let Some(snapshot) = output.paint_snapshot() {
            assert!(
                solid_fill_index(&snapshot.fragments, blue)
                    < solid_fill_index(&snapshot.fragments, green)
            );
            assert_balanced_paint_stack(&snapshot.fragments);
        }
    }
}

#[test]
fn atomic_inline_interleaves_with_overlapping_inline_background_and_text() {
    let blue = PaintColor::new(0.0, 0.0, 1.0, 1.0);
    let green = PaintColor::new(0.0, 1.0, 0.0, 1.0);
    for reverse in [false, true] {
        let source = Source(vec![
            Node::element("root", if reverse { vec![2, 1] } else { vec![1, 2] }),
            Node::html_element("atomic", "span", vec![]),
            Node::html_element("inline", "span", vec![3]),
            Node::text("text", "XXXXX"),
        ]);
        let mut styles = Styles(HashMap::from([
            (
                0,
                fixed_size(LayoutDisplay::Block, 320.0, 240.0).with_text_metrics(40.0, 40.0),
            ),
            (
                1,
                ResolvedLayoutStyle::synthetic(
                    LayoutDisplay::InlineBlock,
                    Style {
                        size: Size {
                            width: length(120.0),
                            height: length(40.0),
                        },
                        margin: Rect {
                            left: length(if reverse { -120.0 } else { 0.0 }),
                            right: length(if reverse { 0.0 } else { -120.0 }),
                            ..Style::<Atom>::default().margin
                        },
                        ..Style::default()
                    },
                    blue,
                ),
            ),
            (
                2,
                ResolvedLayoutStyle::synthetic(LayoutDisplay::Inline, Style::default(), green)
                    .with_text_metrics(40.0, 40.0),
            ),
        ]));
        for paint in [false, true] {
            let viewport = LayoutViewport::new(320, 240, 1.0);
            let request = if paint {
                LayoutPassRequest::with_paint(viewport, LayoutFlushReason::Test)
            } else {
                LayoutPassRequest::new(viewport, LayoutFlushReason::Test)
            };
            let output = build_with_request(&source, &mut styles, request);
            let inline = output
                .box_model_for_source(2)
                .unwrap()
                .border
                .bounding_rect();
            let atomic = output
                .box_model_for_source(1)
                .unwrap()
                .border
                .bounding_rect();
            let point =
                LayoutPoint::new(inline.x.max(atomic.x) + 10.0, inline.y.max(atomic.y) + 5.0);
            assert!(
                inline.contains(point) && atomic.contains(point),
                "inline={inline:?}, atomic={atomic:?}"
            );
            let hit = output.hit_test(point, false).unwrap().source;
            assert!(
                if reverse {
                    hit == 1
                } else {
                    hit == 2 || hit == 3
                },
                "reverse={reverse}, paint={paint}, hit={hit}"
            );
            if let Some(snapshot) = output.paint_snapshot() {
                let blue = solid_fill_index(&snapshot.fragments, blue);
                let green = solid_fill_index(&snapshot.fragments, green);
                let glyphs = snapshot
                    .fragments
                    .iter()
                    .position(|fragment| matches!(fragment, PaintFragment::GlyphRun(_)))
                    .unwrap();
                assert!(
                    green < glyphs,
                    "the inline background must precede its text"
                );
                assert_eq!(blue < green, !reverse);
                assert_eq!(blue < glyphs, !reverse);
                assert_balanced_paint_stack(&snapshot.fragments);
            }
        }
    }
}

#[test]
fn atomic_inline_interleaves_shaped_text_runs_from_the_same_parent() {
    let blue = PaintColor::new(0.0, 0.0, 1.0, 1.0);
    let source = Source(vec![
        Node::element("root", vec![1, 2, 3]),
        Node::text("before", "before"),
        Node::element("atomic", vec![]),
        Node::text("after", "after"),
    ]);
    for width in [120.0, 480.0] {
        let mut styles = Styles(HashMap::from([
            (
                0,
                fixed_size(LayoutDisplay::Block, width, 240.0).with_text_metrics(40.0, 40.0),
            ),
            (
                2,
                ResolvedLayoutStyle::synthetic(
                    LayoutDisplay::InlineBlock,
                    Style {
                        size: Size {
                            width: length(120.0),
                            height: length(40.0),
                        },
                        margin: Rect {
                            right: length(-120.0),
                            ..Style::<Atom>::default().margin
                        },
                        ..Style::default()
                    },
                    blue,
                ),
            ),
        ]));
        let output = build_with_request(
            &source,
            &mut styles,
            LayoutPassRequest::with_paint(
                LayoutViewport::new(480, 240, 1.0),
                LayoutFlushReason::Test,
            ),
        );
        let snapshot = output.paint_snapshot().unwrap();
        let blue = solid_fill_index(&snapshot.fragments, blue);
        let mut glyphs = snapshot
            .fragments
            .iter()
            .enumerate()
            .filter(|(_, fragment)| matches!(fragment, PaintFragment::GlyphRun(_)))
            .map(|(index, _)| index);
        let first = glyphs.next().unwrap();
        let last = glyphs.next_back().unwrap();
        assert!(first < blue && blue < last, "width={width}");
        for source in [1, 3] {
            for id in &output.source_output(source).unwrap().fragments {
                let fragment = output.fragment(*id).unwrap();
                assert!(
                    fragment.paint_order.is_some(),
                    "every text hit fragment must be published"
                );
            }
        }
        assert_balanced_paint_stack(&snapshot.fragments);
    }
}

#[test]
fn transforms_and_semantic_paint_order_share_the_hit_test_projection() {
    let source = Source(vec![
        Node::element("root", vec![1, 2]),
        Node::element("under", Vec::new()),
        Node::element("over", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles.0.insert(
        0,
        fixed_size(LayoutDisplay::Block, 240.0, 180.0)
            .with_position(moli_layout::LayoutPosition::Relative),
    );
    let overlay = |transform| {
        resolved(
            LayoutDisplay::Block,
            Style {
                position: Position::Absolute,
                inset: Rect {
                    left: length(20.0),
                    right: LengthPercentageAuto::auto(),
                    top: length(20.0),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: length(80.0),
                    height: length(80.0),
                },
                ..Style::default()
            },
        )
        .with_2d_transform(transform)
    };
    styles.0.insert(1, overlay(LayoutTransform2D::IDENTITY));
    styles
        .0
        .insert(2, overlay(LayoutTransform2D::translation(10.0, 5.0)));

    let mut output = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_paint(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test),
    );
    assert!(output.paint_snapshot().is_some());
    let geometry_only = build(&source, &mut styles);
    assert!(geometry_only.paint_snapshot().is_none());
    assert_eq!(geometry_only.boxes, output.boxes);
    assert_eq!(geometry_only.fragments, output.fragments);
    assert_rect(
        output
            .box_model_for_source(2)
            .unwrap()
            .border
            .bounding_rect(),
        LayoutRect::new(30.0, 25.0, 80.0, 80.0),
    );
    assert_eq!(
        output
            .element_metrics_for_source(2)
            .expect("the transformed box has element metrics")
            .border_origin_in_viewport_ignoring_css_transforms,
        LayoutPoint::new(20.0, 20.0),
        "the untransformed mapping must retain layout placement while skipping CSS transforms"
    );
    assert_eq!(
        output
            .hit_test(LayoutPoint::new(40.0, 40.0), false)
            .unwrap()
            .source,
        2
    );
    assert!(
        output
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic.code != "transform-paint-deferred")
    );
    let retention = output.retention_metrics();
    assert_eq!(retention.box_count, output.boxes.len());
    assert_eq!(retention.fragment_count, output.fragments.len());
    assert!(retention.estimated_geometry_bytes > 0);
    let _paint = output
        .take_paint_snapshot()
        .expect("a paint request should expose one movable paint snapshot");
    assert!(output.paint_snapshot().is_none());
    assert_eq!(output.retention_metrics(), retention);
    assert_eq!(
        output
            .hit_test(LayoutPoint::new(40.0, 40.0), false)
            .unwrap()
            .source,
        2,
        "taking paint resources must leave geometry queries intact"
    );
}

#[test]
fn atomic_inlines_paint_and_hit_test_above_their_wrapping_inline_box() {
    let red = PaintColor::new(1.0, 0.0, 0.0, 1.0);
    let blue = PaintColor::new(0.0, 0.0, 1.0, 1.0);
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("inline", vec![2, 3, 4]),
        Node::text("before", "before"),
        Node::element("atomic", Vec::new()),
        Node::text("after", "after"),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 300.0, 100.0));
    styles.0.insert(
        1,
        ResolvedLayoutStyle::synthetic(LayoutDisplay::Inline, Style::default(), red)
            .with_text_metrics(20.0, 20.0),
    );
    styles.0.insert(
        3,
        ResolvedLayoutStyle::synthetic(
            LayoutDisplay::InlineBlock,
            Style {
                size: Size {
                    width: length(40.0),
                    height: length(10.0),
                },
                ..Style::default()
            },
            blue,
        ),
    );

    let output = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_paint(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test),
    );
    let fragments = &output.paint_snapshot().unwrap().fragments;
    let (inline_index, atomic_index) = (
        solid_fill_index(fragments, red),
        solid_fill_index(fragments, blue),
    );
    let (inline_rect, _, _) = fragments[inline_index].solid_fill().unwrap();
    let (atomic_rect, _, _) = fragments[atomic_index].solid_fill().unwrap();
    let center_y = atomic_rect.y + atomic_rect.height / 2.0;
    assert!(
        (inline_rect.y..inline_rect.y + inline_rect.height).contains(&center_y),
        "the atomic box must overlap the inline box: {inline_rect:?} {atomic_rect:?}"
    );
    assert!(
        inline_index < atomic_index,
        "the inline background must paint behind its atomic child"
    );
    assert!(
        fragments
            .iter()
            .rposition(|fragment| matches!(fragment, PaintFragment::GlyphRun(..)))
            .unwrap()
            > atomic_index,
        "the text of the line must paint over the atomic background"
    );

    let center = LayoutPoint::new(atomic_rect.x + atomic_rect.width / 2.0, center_y);
    let hit = output.into_tree().hit_test(center, false).unwrap();
    assert_eq!(hit.source, 3);
}

#[test]
fn point_hits_select_paint_order_before_deduplicating_sources() {
    let source = Source(vec![
        Node::element("root", vec![2, 1, 3]),
        Node::element("foremost", Vec::new()),
        Node::element("back", Vec::new()),
        Node::element("middle", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 200.0, 150.0));
    for (source, z_index) in [(1, 3), (2, 1), (3, 2)] {
        styles.0.insert(
            source,
            resolved(
                LayoutDisplay::Block,
                Style {
                    position: Position::Absolute,
                    inset: Rect {
                        left: length(20.0),
                        top: length(20.0),
                        right: LengthPercentageAuto::auto(),
                        bottom: LengthPercentageAuto::auto(),
                    },
                    size: Size {
                        width: length(80.0),
                        height: length(80.0),
                    },
                    ..Style::default()
                },
            )
            .with_position(LayoutPosition::Absolute)
            .with_z_index(z_index),
        );
    }
    let mut output = build(&source, &mut styles);
    let point = LayoutPoint::new(30.0, 30.0);
    let hit = output.hit_test(point, false).unwrap();
    assert_eq!(hit.source, 1, "the last stored box is not foremost");

    // Generated boxes can retarget to the same DOM source. The lower box is
    // stored first, but deduplication must retain the foremost fragment.
    output
        .tree
        .boxes
        .iter_mut()
        .find(|layout_box| layout_box.hit_source == Some(2))
        .unwrap()
        .hit_source = Some(1);
    let hits = output.hit_test_all(point, false);
    assert_eq!(
        hits.iter().map(|hit| hit.source).collect::<Vec<_>>(),
        [1, 3, 0]
    );
    assert_eq!(hits[0].fragment, hit.fragment);
    assert_eq!(output.hit_test(point, false), Some(hits[0]));
    let surfaces = output.painted_surface_hits(point, false);
    assert!(
        surfaces
            .windows(2)
            .all(|pair| pair[0].paint_order() >= pair[1].paint_order())
    );

    for layout_box in &mut output.tree.boxes {
        if layout_box.hit_source == Some(1) {
            layout_box.geometry.pointer_events = false;
        }
    }
    assert_eq!(output.hit_test(point, false).unwrap().source, 3);
    assert_eq!(output.hit_test(point, true).unwrap().source, 1);
    assert_eq!(
        output
            .hit_test_all(point, false)
            .iter()
            .map(|hit| hit.source)
            .collect::<Vec<_>>(),
        [3, 0]
    );
    assert!(
        output
            .hit_test(LayoutPoint::new(-1.0, -1.0), false)
            .is_none()
    );
}

#[test]
fn transformed_frame_hit_uses_the_content_origin_in_both_directions() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("embedded-content", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles.0.insert(
        0,
        fixed_size(LayoutDisplay::Block, 320.0, 240.0)
            .with_position(moli_layout::LayoutPosition::Relative),
    );
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                box_sizing: BoxSizing::ContentBox,
                position: Position::Absolute,
                inset: Rect {
                    left: length(20.0),
                    right: LengthPercentageAuto::auto(),
                    top: length(30.0),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: length(100.0),
                    height: length(60.0),
                },
                padding: Rect {
                    left: length(5.0),
                    right: length(5.0),
                    top: length(5.0),
                    bottom: length(5.0),
                },
                border: Rect {
                    left: length(2.0),
                    right: length(2.0),
                    top: length(2.0),
                    bottom: length(2.0),
                },
                ..Style::default()
            },
        )
        .with_2d_transform(LayoutTransform2D::scale(0.5, 0.5)),
    );

    let output = build(&source, &mut styles);
    let viewport_point = LayoutPoint::new(35.0, 45.0);
    let hit = output
        .hit_test(viewport_point, false)
        .expect("scaled embedded content should be hit");
    assert_eq!(hit.source, 1);
    let local_content = output.local_content_box_for_source(hit.source).unwrap();
    assert_rect(local_content, LayoutRect::new(7.0, 7.0, 100.0, 60.0));
    let placement = output.frame_placement_for_hit(hit.source, hit).unwrap();
    let child_point = placement
        .parent_to_child()
        .unwrap()
        .map_point(viewport_point);
    assert_close(child_point.x, hit.local_point.x - local_content.x);
    assert_close(child_point.y, hit.local_point.y - local_content.y);
    let round_trip = placement.child_to_parent().map_point(child_point);
    assert_close(round_trip.x, viewport_point.x);
    assert_close(round_trip.y, viewport_point.y);

    let projected_content = output
        .box_model_for_source(hit.source)
        .expect("the hit source should have a projected protocol model")
        .content
        .bounding_rect();
    let origin = placement.child_to_parent().map_point(LayoutPoint::ZERO);
    assert_close(origin.x, projected_content.x);
    assert_close(origin.y, projected_content.y);
    assert_close(projected_content.width, 50.0);
    assert_close(projected_content.height, 30.0);
    let padding_point = LayoutPoint::new(origin.x - 1.0, origin.y);
    let hit = output.hit_test(padding_point, false).unwrap();
    assert_eq!(hit.source, 1);
    assert!(output.frame_placement_for_hit(hit.source, hit).is_none());
}

#[test]
fn viewport_fixed_geometry_does_not_move_with_root_scroll() {
    let mut source = Source(vec![
        Node::element("root", vec![1, 2]),
        Node::element("document-flow", Vec::new()),
        Node::element("fixed", Vec::new()),
    ]);
    source.0[0].scroll = LayoutPoint::new(0.0, 50.0);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 200.0, 120.0));
    styles
        .0
        .insert(1, fixed_size(LayoutDisplay::Block, 200.0, 400.0));
    styles.0.insert(
        2,
        resolved(
            LayoutDisplay::Block,
            Style {
                position: Position::Absolute,
                inset: Rect {
                    left: length(10.0),
                    right: LengthPercentageAuto::auto(),
                    top: length(15.0),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: length(40.0),
                    height: length(30.0),
                },
                ..Style::default()
            },
        )
        .with_position(moli_layout::LayoutPosition::Fixed),
    );

    let output = build(&source, &mut styles);
    let fixed = output
        .box_model_for_source(2)
        .unwrap()
        .border
        .bounding_rect();
    assert_close(fixed.x, 10.0);
    assert_close(fixed.y, 15.0);
    assert_eq!(
        output
            .element_metrics_for_source(2)
            .expect("the fixed box has element metrics")
            .border_origin_in_viewport_ignoring_css_transforms,
        LayoutPoint::new(10.0, 15.0),
        "the transform-free viewport mapping must preserve fixed positioning"
    );
    assert_close(
        output
            .box_model_for_source(1)
            .unwrap()
            .border
            .bounding_rect()
            .y,
        -50.0,
    );
}

#[test]
fn viewport_fixed_box_escapes_intermediate_overflow_clip_for_paint_and_hit_test() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("overflow-ancestor", vec![2]),
        Node::element("viewport-fixed", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(80.0),
                    height: length(40.0),
                },
                overflow: Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                },
                ..Style::default()
            },
        ),
    );
    styles.0.insert(
        2,
        resolved(
            LayoutDisplay::Block,
            Style {
                position: Position::Absolute,
                inset: Rect {
                    left: length(120.0),
                    right: LengthPercentageAuto::auto(),
                    top: length(80.0),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: length(60.0),
                    height: length(40.0),
                },
                ..Style::default()
            },
        )
        .with_position(moli_layout::LayoutPosition::Fixed),
    );

    let output = build_with_request(
        &source,
        &mut styles,
        LayoutPassRequest::with_paint(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test),
    );
    let fixed_box = output
        .source_output(2)
        .and_then(|source| source.principal_box)
        .expect("fixed principal box");
    let fixed_clip = output.boxes[fixed_box.index()]
        .clip_chain
        .expect("viewport clip");
    assert_eq!(
        output.clip_chain[fixed_clip.index()].kind,
        LayoutClipKind::Viewport
    );
    assert_rect(
        output
            .box_model_for_source(2)
            .unwrap()
            .border
            .bounding_rect(),
        LayoutRect::new(120.0, 80.0, 60.0, 40.0),
    );
    assert_eq!(
        output
            .hit_test(LayoutPoint::new(130.0, 90.0), false)
            .expect("fixed box outside the intermediate overflow clip remains hittable")
            .source,
        2
    );
}

#[test]
fn absolute_box_escapes_overflow_clip_between_it_and_its_containing_block() {
    let source = Source(vec![
        Node::element("positioned-root", vec![1]),
        Node::element("overflow-ancestor", vec![2]),
        Node::element("absolute", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles.0.insert(
        0,
        fixed_size(LayoutDisplay::Block, 320.0, 240.0)
            .with_position(moli_layout::LayoutPosition::Relative),
    );
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(80.0),
                    height: length(40.0),
                },
                overflow: Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                },
                ..Style::default()
            },
        ),
    );
    styles.0.insert(
        2,
        resolved(
            LayoutDisplay::Block,
            Style {
                position: Position::Absolute,
                inset: Rect {
                    left: length(120.0),
                    right: LengthPercentageAuto::auto(),
                    top: length(80.0),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: length(60.0),
                    height: length(40.0),
                },
                ..Style::default()
            },
        ),
    );

    let output = build(&source, &mut styles);
    let absolute_box = output
        .source_output(2)
        .and_then(|source| source.principal_box)
        .expect("absolute principal box");
    let absolute_clip = output.boxes[absolute_box.index()]
        .clip_chain
        .expect("root clip");
    assert_eq!(
        output.clip_chain[absolute_clip.index()].kind,
        LayoutClipKind::Viewport
    );
    assert_eq!(
        output
            .hit_test(LayoutPoint::new(130.0, 90.0), false)
            .expect("absolute box outside the intermediate overflow clip remains hittable")
            .source,
        2
    );
}

#[test]
fn transformed_fixed_containing_block_still_clips_its_fixed_descendant() {
    let source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("transformed-overflow-containing-block", vec![2]),
        Node::element("contained-fixed", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
    styles.0.insert(
        1,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(100.0),
                    height: length(60.0),
                },
                overflow: Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                },
                ..Style::default()
            },
        )
        .with_transform_containing_block(),
    );
    styles.0.insert(
        2,
        resolved(
            LayoutDisplay::Block,
            Style {
                position: Position::Absolute,
                inset: Rect {
                    left: length(80.0),
                    right: LengthPercentageAuto::auto(),
                    top: length(10.0),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: length(50.0),
                    height: length(30.0),
                },
                ..Style::default()
            },
        )
        .with_position(moli_layout::LayoutPosition::Fixed),
    );

    let output = build(&source, &mut styles);
    let containing_block = output
        .source_output(1)
        .and_then(|source| source.principal_box)
        .expect("fixed containing block");
    let fixed_box = output
        .source_output(2)
        .and_then(|source| source.principal_box)
        .expect("fixed principal box");
    assert_eq!(
        output.clip_chain[output.boxes[fixed_box.index()].clip_chain.unwrap().index()].kind,
        LayoutClipKind::Overflow(containing_block)
    );
    assert_eq!(
        output
            .hit_test(LayoutPoint::new(90.0, 20.0), false)
            .expect("the visible part of the fixed box remains hittable")
            .source,
        2
    );
    assert_ne!(
        output
            .hit_test(LayoutPoint::new(110.0, 20.0), false)
            .expect("the root remains underneath the clipped fixed box")
            .source,
        2,
        "the fixed containing block's overflow clip must still apply"
    );
}

#[test]
fn wrapped_trailing_spaces_do_not_expand_scrollable_overflow() {
    for (text, overflows) in [("aa aa aa aa", false), ("aaaaaa", true)] {
        let source = Source(vec![
            Node::element("root", vec![1]),
            Node::element("scroller", vec![2]),
            Node::html_element("fixed-font", "span", vec![3]),
            Node::text("text", text),
        ]);
        let mut styles = Styles::default();
        styles
            .0
            .insert(0, fixed_size(LayoutDisplay::Block, 320.0, 240.0));
        styles
            .0
            .insert(1, fixed_size(LayoutDisplay::Block, 25.0, 120.0));
        let (mut font_style, mut services) = fixed_inline_font();
        font_style.force_layout_display(LayoutDisplay::Inline);
        styles.0.insert(2, font_style);
        let pass = build_layout_pass(
            &source,
            &mut styles,
            &mut services,
            LayoutPassRequest::new(LayoutViewport::new(320, 240, 1.0), LayoutFlushReason::Test),
        )
        .unwrap();
        let metrics = pass.element_metrics_for_source(1).unwrap();
        if overflows {
            assert!(metrics.scroll_size.width > metrics.client_size.width);
        } else {
            assert_eq!(metrics.scroll_size.width, metrics.client_size.width);
            assert!(
                pass.client_rects_for_source(2)
                    .iter()
                    .any(|quad| quad.bounding_rect().width > metrics.client_size.width),
                "hanging spaces must remain part of inline CSSOM geometry"
            );
        }
    }
}

#[test]
fn nested_sticky_projection_roundtrips_clamps_and_preserves_frozen_queries() {
    let mut source = Source(vec![
        Node::element("root", vec![1]),
        Node::element("scroller", vec![2]),
        Node::element("content", vec![3, 5]),
        Node::element("parent-sticky", vec![4]),
        Node::element("child-sticky", vec![]),
        Node::element("normal-sibling", vec![]),
    ]);
    let mut styles = Styles(HashMap::from([
        (0, fixed_size(LayoutDisplay::Block, 320.0, 240.0)),
        (
            1,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(200.0),
                        height: length(120.0),
                    },
                    overflow: Point {
                        x: Overflow::Hidden,
                        y: Overflow::Scroll,
                    },
                    ..Style::default()
                },
            ),
        ),
        (
            2,
            resolved(
                LayoutDisplay::Flex,
                Style {
                    size: Size {
                        width: length(200.0),
                        height: length(600.0),
                    },
                    flex_direction: taffy::FlexDirection::Column,
                    ..Style::default()
                },
            ),
        ),
        (
            3,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(100.0),
                        height: length(300.0),
                    },
                    margin: Rect {
                        top: length(84.0),
                        ..Rect::zero()
                    },
                    inset: Rect {
                        top: length(10.0),
                        ..Rect::auto()
                    },
                    ..Style::default()
                },
            )
            .with_position(LayoutPosition::Sticky),
        ),
        (
            4,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(30.0),
                        height: length(30.0),
                    },
                    inset: Rect {
                        top: length(30.0),
                        ..Rect::auto()
                    },
                    ..Style::default()
                },
            )
            .with_position(LayoutPosition::Sticky),
        ),
        (5, fixed_size(LayoutDisplay::Block, 200.0, 100.0)),
    ]));
    let initial = build(&source, &mut styles);
    let initial_parent = initial.client_rects_for_source(3);
    let initial_child = initial.client_rects_for_source(4);
    let sibling_offset = initial
        .element_metrics_for_source(5)
        .unwrap()
        .offset_position;
    let mut clamped = None;
    for (requested, parent_y, child_y) in [
        (0.0, 84.0, 84.0),
        (100.0, 10.0, 30.0),
        (10_000.0, -180.0, 30.0),
        (480.0, -180.0, 30.0),
        (100.0, 10.0, 30.0),
        (0.0, 84.0, 84.0),
    ] {
        source.0[1].scroll.y = requested;
        let output = build(&source, &mut styles);
        assert_close(
            output.client_rects_for_source(3)[0].bounding_rect().y,
            parent_y,
        );
        assert_close(
            output.client_rects_for_source(4)[0].bounding_rect().y,
            child_y,
        );
        assert_eq!(
            output
                .element_metrics_for_source(5)
                .unwrap()
                .offset_position,
            sibling_offset
        );
        assert!(
            output.paint_snapshot().is_none(),
            "query-only projection must stay paint-free"
        );
        let hit = output
            .hit_test(LayoutPoint::new(5.0, child_y + 5.0), false)
            .unwrap();
        assert_eq!(hit.source, 4);
        if requested == 10_000.0 {
            clamped = Some(output.client_rects_for_source(4));
        } else if requested == 480.0 {
            assert_eq!(Some(output.client_rects_for_source(4)), clamped);
        }
        // Publishing a new pass cannot mutate an older retained tree.
        assert_eq!(initial.client_rects_for_source(3), initial_parent);
        assert_eq!(initial.client_rects_for_source(4), initial_child);
        if requested == 0.0 {
            assert_eq!(output.client_rects_for_source(3), initial_parent);
            assert_eq!(output.client_rects_for_source(4), initial_child);
        }
    }
}

#[test]
fn split_inline_link_exposes_promoted_children_without_absorbing_descendants() {
    let source = Source(vec![
        Node::element("root", vec![1, 6]),
        Node::element("link", vec![2]),
        Node::element("wrapper", vec![3, 4]),
        Node::element("flex", vec![5]),
        Node::element("block", Vec::new()),
        Node::element("overflowing-child", Vec::new()),
        Node::element("sibling", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 300.0, 200.0));
    for id in [1, 2] {
        styles
            .0
            .insert(id, resolved(LayoutDisplay::Inline, Style::default()));
    }
    styles
        .0
        .insert(3, fixed_size(LayoutDisplay::Flex, 120.0, 20.0));
    styles
        .0
        .insert(4, fixed_size(LayoutDisplay::Block, 90.0, 30.0));
    styles
        .0
        .insert(5, fixed_size(LayoutDisplay::Block, 180.0, 40.0));
    styles
        .0
        .insert(6, fixed_size(LayoutDisplay::Block, 240.0, 50.0));
    let tree = build(&source, &mut styles);
    assert_fragment_batches_match_direct_queries(&tree, 0..7);
    for id in [1, 2] {
        let client_sizes = tree
            .client_rects_for_source(id)
            .into_iter()
            .map(|q| q.bounding_rect())
            .filter(|r| r.width > 0.0 && r.height > 0.0)
            .map(|r| (r.width, r.height))
            .collect::<Vec<_>>();
        assert_eq!(client_sizes, [(300.0, 50.0)]);

        let content_sizes = tree
            .content_quads_for_source(id)
            .into_iter()
            .map(|q| q.bounding_rect())
            .map(|r| (r.width, r.height))
            .collect::<Vec<_>>();
        assert_eq!(content_sizes, [(120.0, 20.0), (90.0, 30.0)]);

        let metrics = tree
            .element_metrics_for_source(id)
            .expect("split inline metrics");
        assert_eq!(
            (metrics.offset_size.width, metrics.offset_size.height),
            (300.0, 50.0)
        );
    }
}

#[test]
fn split_inline_geometry_matches_containing_block_wrapper_and_omits_empty_edge_content_quads() {
    let source = Source(vec![
        Node::element("root", vec![1, 4, 7, 11, 13, 18]),
        // #a1: inline containing a single narrow block (120x20) in an 800px container.
        Node::html_element("a1", "a", vec![2]),
        Node::element("d1", vec![3]),
        Node::text("d1-text", "Block child"),
        // #a2: inline containing a single narrow flex block (120x20).
        Node::html_element("a2", "a", vec![5]),
        Node::element("d2", vec![6]),
        Node::text("d2-text", "x"),
        // #a3: mixed text + block + text.
        Node::html_element("a3", "a", vec![8, 9, 10]),
        Node::text("a3-before", "before"),
        Node::element("d3", Vec::new()),
        Node::text("a3-after", "after"),
        // #empty: non-split empty inline negative control.
        Node::html_element("empty", "a", Vec::new()),
        // #padded: narrow 300px container with 20px left padding containing:
        //   - #c1 (120x20 block with 30px left margin)
        //   - #c2 (400x20 overflowing block)
        //   - #c3 (two consecutive blocks 120x20 + 90x30)
        //   - #c4 (block 120x20 + text "mid" + block 90x30)
        Node::element("unused", Vec::new()),
        Node::element("padded", vec![14, 16, 19, 22]),
        Node::html_element("c1", "a", vec![15]),
        Node::element("c1-block", Vec::new()),
        Node::html_element("c2", "a", vec![17]),
        Node::element("c2-block", Vec::new()),
        Node::element("tail", Vec::new()),
        Node::html_element("c3", "a", vec![20, 21]),
        Node::element("c3-b1", Vec::new()),
        Node::element("c3-b2", Vec::new()),
        Node::html_element("c4", "a", vec![23, 24, 25]),
        Node::element("c4-b1", Vec::new()),
        Node::text("c4-mid", "mid"),
        Node::element("c4-b2", Vec::new()),
    ]);
    let mut styles = Styles::default();
    styles
        .0
        .insert(0, fixed_size(LayoutDisplay::Block, 800.0, 600.0));
    for id in [1, 3, 4, 6, 7, 8, 10, 11, 14, 16, 19, 22, 24] {
        styles
            .0
            .insert(id, resolved(LayoutDisplay::Inline, Style::default()));
    }
    styles
        .0
        .insert(2, fixed_size(LayoutDisplay::Block, 120.0, 20.0));
    styles
        .0
        .insert(5, fixed_size(LayoutDisplay::Flex, 120.0, 20.0));
    styles
        .0
        .insert(9, fixed_size(LayoutDisplay::Block, 100.0, 20.0));
    styles
        .0
        .insert(12, fixed_size(LayoutDisplay::Block, 0.0, 0.0));
    styles.0.insert(
        13,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(300.0),
                    height: Dimension::auto(),
                },
                padding: Rect {
                    left: length(20.0),
                    right: length(0.0),
                    top: length(0.0),
                    bottom: length(0.0),
                },
                box_sizing: BoxSizing::ContentBox,
                ..Style::default()
            },
        ),
    );
    styles.0.insert(
        15,
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(120.0),
                    height: length(20.0),
                },
                margin: Rect {
                    left: LengthPercentageAuto::length(30.0),
                    right: LengthPercentageAuto::length(0.0),
                    top: LengthPercentageAuto::length(0.0),
                    bottom: LengthPercentageAuto::length(0.0),
                },
                ..Style::default()
            },
        ),
    );
    styles
        .0
        .insert(17, fixed_size(LayoutDisplay::Block, 400.0, 20.0));
    styles
        .0
        .insert(18, fixed_size(LayoutDisplay::Block, 10.0, 10.0));
    styles
        .0
        .insert(20, fixed_size(LayoutDisplay::Block, 120.0, 20.0));
    styles
        .0
        .insert(21, fixed_size(LayoutDisplay::Block, 90.0, 30.0));
    styles
        .0
        .insert(23, fixed_size(LayoutDisplay::Block, 120.0, 20.0));
    styles
        .0
        .insert(25, fixed_size(LayoutDisplay::Block, 90.0, 30.0));

    let tree = build(&source, &mut styles);
    assert_fragment_batches_match_direct_queries(&tree, 0..26);

    // #a1 and #a2: containing-block-wide CSSOM wrapper (800px), non-zero offsetWidth,
    // and content_quads without empty edge quads.
    for (id, expected_y) in [(1, 0.0), (4, 20.0)] {
        let client_non_empty = tree
            .client_rects_for_source(id)
            .into_iter()
            .map(|q| q.bounding_rect())
            .filter(|r| r.width > 0.0 && r.height > 0.0)
            .collect::<Vec<_>>();
        assert_eq!(
            client_non_empty,
            vec![LayoutRect::new(0.0, expected_y, 800.0, 20.0)],
            "split inline {id} client_rects should report the 800px anonymous block wrapper"
        );

        let metrics = tree
            .element_metrics_for_source(id)
            .expect("split inline metrics");
        assert_eq!(metrics.offset_size.width, 800.0, "offsetWidth for {id}");
        assert!(
            metrics.offset_size.height >= 20.0,
            "offsetHeight for {id}: {:?}",
            metrics.offset_size
        );
        assert_eq!(
            tree.answer_query(&LayoutQuery::OffsetSize { source: id }),
            LayoutQueryAnswer::OffsetSize(Some(metrics.offset_size)),
            "LayoutQuery::OffsetSize must match ElementMetrics for {id}"
        );

        let content_quads = tree
            .content_quads_for_source(id)
            .into_iter()
            .map(|q| q.bounding_rect())
            .collect::<Vec<_>>();
        assert_eq!(
            content_quads,
            vec![LayoutRect::new(0.0, expected_y, 120.0, 20.0)],
            "CDP content quads for {id} must omit empty edge quads and keep child width"
        );

        let border = tree
            .box_model_for_source(id)
            .expect("split inline box model")
            .border
            .bounding_rect();
        assert_eq!(border.width, 800.0, "box model width for {id}");
    }

    // #a3 (mixed text + block + text): keeps all 3 non-empty quads, and CSSOM wrapper is 800px wide.
    let a3_client = tree
        .client_rects_for_source(7)
        .into_iter()
        .map(|q| q.bounding_rect())
        .collect::<Vec<_>>();
    assert_eq!(a3_client.len(), 3, "{a3_client:?}");
    assert!(a3_client[0].width > 0.0 && a3_client[2].width > 0.0);
    assert_eq!(a3_client[1].width, 800.0);
    assert_eq!(a3_client[1].height, 20.0);
    let a3_quads = tree
        .content_quads_for_source(7)
        .into_iter()
        .map(|q| q.bounding_rect())
        .collect::<Vec<_>>();
    assert_eq!(a3_quads.len(), 3, "{a3_quads:?}");
    assert_eq!(a3_quads[1].width, 100.0);
    assert_eq!(a3_quads[1].height, 20.0);
    let a3_metrics = tree.element_metrics_for_source(7).expect("a3 metrics");
    assert_eq!(a3_metrics.offset_size.width, 800.0);
    assert!(a3_metrics.offset_size.height >= a3_client[2].bottom() - a3_client[0].y);

    // Negative control: empty non-split inline keeps its inline fragment in both queries.
    assert_eq!(tree.client_rects_for_source(11).len(), 1);
    assert_eq!(tree.content_quads_for_source(11).len(), 1);

    // #c1 (300px padded container + child with margin-left: 30px):
    // CSSOM wrapper starts at container content edge x=20 with width=300;
    // content quad starts at child border edge x=50 with width=120.
    let c1_client = tree
        .client_rects_for_source(14)
        .into_iter()
        .map(|q| q.bounding_rect())
        .filter(|r| r.width > 0.0 && r.height > 0.0)
        .collect::<Vec<_>>();
    assert_eq!(c1_client.len(), 1, "{c1_client:?}");
    assert_eq!(
        (c1_client[0].x, c1_client[0].width, c1_client[0].height),
        (20.0, 300.0, 20.0)
    );
    let c1_quads = tree
        .content_quads_for_source(14)
        .into_iter()
        .map(|q| q.bounding_rect())
        .collect::<Vec<_>>();
    assert_eq!(c1_quads.len(), 1, "{c1_quads:?}");
    assert_eq!(
        (c1_quads[0].x, c1_quads[0].width, c1_quads[0].height),
        (50.0, 120.0, 20.0)
    );

    // #c2 (overflowing 400px block inside 300px container):
    // CSSOM wrapper stays 300px; content quad keeps child's own 400px width.
    let c2_client = tree
        .client_rects_for_source(16)
        .into_iter()
        .map(|q| q.bounding_rect())
        .filter(|r| r.width > 0.0 && r.height > 0.0)
        .collect::<Vec<_>>();
    assert_eq!(c2_client.len(), 1, "{c2_client:?}");
    assert_eq!(
        (c2_client[0].x, c2_client[0].width, c2_client[0].height),
        (20.0, 300.0, 20.0)
    );
    let c2_quads = tree
        .content_quads_for_source(16)
        .into_iter()
        .map(|q| q.bounding_rect())
        .collect::<Vec<_>>();
    assert_eq!(c2_quads.len(), 1, "{c2_quads:?}");
    assert_eq!(
        (c2_quads[0].x, c2_quads[0].width, c2_quads[0].height),
        (20.0, 400.0, 20.0)
    );

    // #c3 (two consecutive blocks 120x20 + 90x30): merged into one 300x50 wrapper in CSSOM,
    // kept as two child quads (120x20, 90x30) in content_quads.
    let c3_client = tree
        .client_rects_for_source(19)
        .into_iter()
        .map(|q| q.bounding_rect())
        .filter(|r| r.width > 0.0 && r.height > 0.0)
        .collect::<Vec<_>>();
    assert_eq!(c3_client.len(), 1, "{c3_client:?}");
    assert_eq!(
        (c3_client[0].x, c3_client[0].width, c3_client[0].height),
        (20.0, 300.0, 50.0)
    );
    let c3_quads = tree
        .content_quads_for_source(19)
        .into_iter()
        .map(|q| q.bounding_rect())
        .map(|r| (r.width, r.height))
        .collect::<Vec<_>>();
    assert_eq!(c3_quads, vec![(120.0, 20.0), (90.0, 30.0)]);

    // #c4 (block 120x20 + text "mid" + block 90x30): two separate 300px wrappers around "mid",
    // and three non-empty content quads.
    let c4_client = tree
        .client_rects_for_source(22)
        .into_iter()
        .map(|q| q.bounding_rect())
        .filter(|r| r.width > 0.0 && r.height > 0.0)
        .collect::<Vec<_>>();
    assert_eq!(c4_client.len(), 3, "{c4_client:?}");
    assert_eq!((c4_client[0].width, c4_client[0].height), (300.0, 20.0));
    assert!(c4_client[1].width > 0.0 && c4_client[1].width < 300.0);
    assert_eq!((c4_client[2].width, c4_client[2].height), (300.0, 30.0));
    let c4_quads = tree
        .content_quads_for_source(22)
        .into_iter()
        .map(|q| q.bounding_rect())
        .collect::<Vec<_>>();
    assert_eq!(c4_quads.len(), 3, "{c4_quads:?}");
    assert_eq!((c4_quads[0].width, c4_quads[0].height), (120.0, 20.0));
    assert!(c4_quads[1].width > 0.0 && c4_quads[1].width < 300.0);
    assert_eq!((c4_quads[2].width, c4_quads[2].height), (90.0, 30.0));
}

#[test]
fn split_inline_wrapper_ignores_relative_and_sticky_child_offsets() {
    let mut source = Source(vec![
        Node::html_element("root", "html", vec![1]),
        Node::html_element("body", "body", vec![2, 11]),
        // 2: 300px block containing two relative-child split inlines
        Node::element("wrap", vec![3, 7]),
        // 3: <a>before<div style="position:relative;top:50px;left:25px">relb</div>after</a>
        Node::element("rel-pos-a", vec![4, 5, 6]),
        Node::text("before-pos", "before"),
        Node::element("rel-pos-div", vec![]),
        Node::text("after-pos", "after"),
        // 7: <a>before<div style="position:relative;top:-30px">reln</div>after</a>
        Node::element("rel-neg-a", vec![8, 9, 10]),
        Node::text("before-neg", "before"),
        Node::element("rel-neg-div", vec![]),
        Node::text("after-neg", "after"),
        // 11: 300x60 overflow:auto scroller with 30px spacer, sticky split-inline, 200px tail
        Node::element("scroller", vec![12, 13, 15]),
        Node::element("spacer", vec![]),
        Node::element("sticky-a", vec![14]),
        Node::element("sticky-div", vec![]),
        Node::element("tail", vec![]),
    ]);
    source.0[11].scroll.y = 50.0;

    let mut styles = Styles(HashMap::from([
        (
            0,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(800.0),
                        height: Dimension::auto(),
                    },
                    ..Style::default()
                },
            ),
        ),
        (
            1,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(800.0),
                        height: Dimension::auto(),
                    },
                    ..Style::default()
                },
            ),
        ),
        (
            2,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(300.0),
                        height: Dimension::auto(),
                    },
                    ..Style::default()
                },
            ),
        ),
        (3, resolved(LayoutDisplay::Inline, Style::default())),
        (
            5,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(120.0),
                        height: length(20.0),
                    },
                    inset: Rect {
                        top: length(50.0),
                        left: length(25.0),
                        ..Rect::auto()
                    },
                    ..Style::default()
                },
            )
            .with_position(LayoutPosition::Relative),
        ),
        (7, resolved(LayoutDisplay::Inline, Style::default())),
        (
            9,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(120.0),
                        height: length(20.0),
                    },
                    inset: Rect {
                        top: length(-30.0),
                        ..Rect::auto()
                    },
                    ..Style::default()
                },
            )
            .with_position(LayoutPosition::Relative),
        ),
        (
            11,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(300.0),
                        height: length(60.0),
                    },
                    overflow: taffy::Point {
                        x: taffy::Overflow::Scroll,
                        y: taffy::Overflow::Scroll,
                    },
                    ..Style::default()
                },
            ),
        ),
        (12, fixed_size(LayoutDisplay::Block, 300.0, 30.0)),
        (13, resolved(LayoutDisplay::Inline, Style::default())),
        (
            14,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(120.0),
                        height: length(20.0),
                    },
                    inset: Rect {
                        top: length(5.0),
                        ..Rect::auto()
                    },
                    ..Style::default()
                },
            )
            .with_position(LayoutPosition::Sticky),
        ),
        (15, fixed_size(LayoutDisplay::Block, 300.0, 200.0)),
    ]));

    let tree = build(&source, &mut styles);

    // Relative positive offset (top: 50px, left: 25px): wrapper stays between "before" and "after"
    // in flow order, while content_quads preserves the visually shifted child quad.
    let rel_pos_rects: Vec<_> = tree
        .client_rects_for_source(3)
        .into_iter()
        .map(|q| q.bounding_rect())
        .filter(|r| r.width > 0.0 && r.height > 0.0)
        .collect();
    assert_eq!(rel_pos_rects.len(), 3, "{rel_pos_rects:?}");
    assert_close(rel_pos_rects[1].width, 300.0);
    assert_close(rel_pos_rects[1].height, 20.0);
    assert!(
        rel_pos_rects[0].y < rel_pos_rects[1].y && rel_pos_rects[1].y < rel_pos_rects[2].y,
        "wrapper must stay in normal flow order between before/after: {rel_pos_rects:?}"
    );
    let rel_pos_quads: Vec<_> = tree
        .content_quads_for_source(3)
        .into_iter()
        .map(|q| q.bounding_rect())
        .collect();
    assert_eq!(rel_pos_quads.len(), 3, "{rel_pos_quads:?}");
    assert_close(rel_pos_quads[1].x, 25.0);
    assert_close(rel_pos_quads[1].y, rel_pos_rects[1].y + 50.0);
    let rel_pos_metrics = tree.element_metrics_for_source(3).expect("rel-pos metrics");
    let expected_span = rel_pos_rects[2].bottom() - rel_pos_rects[0].y;
    assert_close(rel_pos_metrics.offset_size.height, expected_span);

    // Relative negative offset (top: -30px): wrapper stays between "before" and "after".
    let rel_neg_rects: Vec<_> = tree
        .client_rects_for_source(7)
        .into_iter()
        .map(|q| q.bounding_rect())
        .filter(|r| r.width > 0.0 && r.height > 0.0)
        .collect();
    assert_eq!(rel_neg_rects.len(), 3, "{rel_neg_rects:?}");
    assert!(
        rel_neg_rects[0].y < rel_neg_rects[1].y && rel_neg_rects[1].y < rel_neg_rects[2].y,
        "negative relative offset must not pull wrapper above leading text: {rel_neg_rects:?}"
    );
    let rel_neg_quads: Vec<_> = tree
        .content_quads_for_source(7)
        .into_iter()
        .map(|q| q.bounding_rect())
        .collect();
    assert_close(rel_neg_quads[1].y, rel_neg_rects[1].y - 30.0);

    // Sticky child inside scrolled container (scrollTop = 50, spacer = 30, sticky top = 5):
    // wrapper stays at scrolled normal-flow position (scroller.y + 30 - 50 = scroller.y - 20),
    // while content_quads reflects the stuck child at scroller.y + 5.
    let scroller_y = tree.client_rects_for_source(11)[0].bounding_rect().y;
    let sticky_rects: Vec<_> = tree
        .client_rects_for_source(13)
        .into_iter()
        .map(|q| q.bounding_rect())
        .filter(|r| r.width > 0.0 && r.height > 0.0)
        .collect();
    assert_eq!(sticky_rects.len(), 1, "{sticky_rects:?}");
    assert_close(sticky_rects[0].x, 0.0);
    assert_close(sticky_rects[0].y, scroller_y - 20.0);
    assert_close(sticky_rects[0].width, 300.0);
    assert_close(sticky_rects[0].height, 20.0);

    let sticky_box = tree
        .box_model_for_source(13)
        .expect("sticky split inline box model")
        .border
        .bounding_rect();
    assert_close(sticky_box.y, scroller_y - 20.0);
    assert_close(sticky_box.width, 300.0);
    assert_close(sticky_box.height, 20.0);

    let sticky_quads: Vec<_> = tree
        .content_quads_for_source(13)
        .into_iter()
        .map(|q| q.bounding_rect())
        .collect();
    assert_eq!(sticky_quads.len(), 1, "{sticky_quads:?}");
    assert_close(sticky_quads[0].y, scroller_y + 5.0);
    assert_close(sticky_quads[0].width, 120.0);
    assert_close(sticky_quads[0].height, 20.0);
}

#[test]
fn split_inline_wrapper_preserves_resolved_height_definiteness_for_relative_percentage_offsets() {
    let source = Source(vec![
        Node::html_element("root", "html", vec![1]),
        Node::html_element("body", "body", vec![2, 13, 19, 26, 32]),
        // 2: row flex container (height: 200px, default align-items: stretch)
        //    with two stretched auto-height flex items (top: 50% and bottom: 50%)
        Node::element("flex-stretch", vec![3, 8]),
        Node::element("flex-item-top", vec![4]),
        Node::html_element("flex-top-a", "a", vec![5, 6, 7]),
        Node::text("flex-top-before", "before"),
        Node::element("flex-top-div", vec![]),
        Node::text("flex-top-after", "after"),
        Node::element("flex-item-bottom", vec![9]),
        Node::html_element("flex-bottom-a", "a", vec![10, 11, 12]),
        Node::text("flex-bottom-before", "before"),
        Node::element("flex-bottom-div", vec![]),
        Node::text("flex-bottom-after", "after"),
        // 13: grid container (grid-template-rows: 200px) with stretched auto-height grid item
        Node::element("grid-stretch", vec![14]),
        Node::element("grid-item", vec![15]),
        Node::html_element("grid-a", "a", vec![16, 17, 18]),
        Node::text("grid-before", "before"),
        Node::element("grid-div", vec![]),
        Node::text("grid-after", "after"),
        // 19: row flex container (height: 200px) -> stretched auto-height flex item
        //     -> nested height: 100% block -> split inline with top: 50%
        Node::element("flex-nested", vec![20]),
        Node::element("flex-nested-item", vec![21]),
        Node::element("flex-nested-pct", vec![22]),
        Node::html_element("flex-nested-a", "a", vec![23, 24, 25]),
        Node::text("flex-nested-before", "before"),
        Node::element("flex-nested-div", vec![]),
        Node::text("flex-nested-after", "after"),
        // 26: negative control #1 — unstretched auto-height flex item (align-items: flex-start)
        Node::element("flex-unstretched", vec![27]),
        Node::element("flex-unstretched-item", vec![28]),
        Node::html_element("flex-unstretched-a", "a", vec![29, 30, 31]),
        Node::text("flex-unstretched-before", "before"),
        Node::element("flex-unstretched-div", vec![]),
        Node::text("flex-unstretched-after", "after"),
        // 32: negative control #2 — ordinary auto-height block with top: 50%
        Node::element("auto-block", vec![33]),
        Node::html_element("auto-block-a", "a", vec![34, 35, 36]),
        Node::text("auto-block-before", "before"),
        Node::element("auto-block-div", vec![]),
        Node::text("auto-block-after", "after"),
    ]);

    let rel_top_50 = || {
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(120.0),
                    height: length(20.0),
                },
                inset: Rect {
                    top: percent(0.5),
                    ..Rect::auto()
                },
                ..Style::default()
            },
        )
        .with_position(LayoutPosition::Relative)
    };
    let rel_bottom_50 = || {
        resolved(
            LayoutDisplay::Block,
            Style {
                size: Size {
                    width: length(120.0),
                    height: length(20.0),
                },
                inset: Rect {
                    bottom: percent(0.5),
                    ..Rect::auto()
                },
                ..Style::default()
            },
        )
        .with_position(LayoutPosition::Relative)
    };

    let mut styles = Styles(HashMap::from([
        (
            0,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(800.0),
                        height: Dimension::auto(),
                    },
                    ..Style::default()
                },
            ),
        ),
        (
            1,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(800.0),
                        height: Dimension::auto(),
                    },
                    ..Style::default()
                },
            ),
        ),
        (
            2,
            resolved(
                LayoutDisplay::Flex,
                Style {
                    size: Size {
                        width: length(600.0),
                        height: length(200.0),
                    },
                    ..Style::default()
                },
            ),
        ),
        (
            3,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(300.0),
                        height: Dimension::auto(),
                    },
                    ..Style::default()
                },
            ),
        ),
        (4, resolved(LayoutDisplay::Inline, Style::default())),
        (6, rel_top_50()),
        (
            8,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(300.0),
                        height: Dimension::auto(),
                    },
                    ..Style::default()
                },
            ),
        ),
        (9, resolved(LayoutDisplay::Inline, Style::default())),
        (11, rel_bottom_50()),
        (
            13,
            resolved(
                LayoutDisplay::Grid,
                Style {
                    size: Size {
                        width: length(300.0),
                        height: Dimension::auto(),
                    },
                    grid_template_columns: vec![length(300.0)],
                    grid_template_rows: vec![length(200.0)],
                    ..Style::default()
                },
            ),
        ),
        (
            14,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(300.0),
                        height: Dimension::auto(),
                    },
                    ..Style::default()
                },
            ),
        ),
        (15, resolved(LayoutDisplay::Inline, Style::default())),
        (17, rel_top_50()),
        (
            19,
            resolved(
                LayoutDisplay::Flex,
                Style {
                    size: Size {
                        width: length(300.0),
                        height: length(200.0),
                    },
                    ..Style::default()
                },
            ),
        ),
        (
            20,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(300.0),
                        height: Dimension::auto(),
                    },
                    ..Style::default()
                },
            ),
        ),
        (
            21,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(300.0),
                        height: percent(1.0),
                    },
                    ..Style::default()
                },
            ),
        ),
        (22, resolved(LayoutDisplay::Inline, Style::default())),
        (24, rel_top_50()),
        (
            26,
            resolved(
                LayoutDisplay::Flex,
                Style {
                    size: Size {
                        width: length(300.0),
                        height: length(200.0),
                    },
                    align_items: taffy::AlignItems::FLEX_START,
                    ..Style::default()
                },
            ),
        ),
        (
            27,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(300.0),
                        height: Dimension::auto(),
                    },
                    ..Style::default()
                },
            ),
        ),
        (28, resolved(LayoutDisplay::Inline, Style::default())),
        (30, rel_top_50()),
        (
            32,
            resolved(
                LayoutDisplay::Block,
                Style {
                    size: Size {
                        width: length(300.0),
                        height: Dimension::auto(),
                    },
                    ..Style::default()
                },
            ),
        ),
        (33, resolved(LayoutDisplay::Inline, Style::default())),
        (35, rel_top_50()),
    ]));

    let tree = build(&source, &mut styles);

    let assert_split_inline_percentage_case =
        |label: &str, inline_source: usize, expected_visual_dy: f32| {
            let rects: Vec<_> = tree
                .client_rects_for_source(inline_source)
                .into_iter()
                .map(|q| q.bounding_rect())
                .filter(|r| r.width > 0.0 && r.height > 0.0)
                .collect();
            assert_eq!(rects.len(), 3, "{label}: {rects:?}");
            assert_close(rects[1].width, 300.0);
            assert_close(rects[1].height, 20.0);
            assert!(
                rects[0].y < rects[1].y && rects[1].y < rects[2].y,
                "{label}: anonymous wrapper must stay at normal-flow y between before/after: {rects:?}"
            );
            let quads: Vec<_> = tree
                .content_quads_for_source(inline_source)
                .into_iter()
                .map(|q| q.bounding_rect())
                .collect();
            assert_eq!(quads.len(), 3, "{label}: {quads:?}");
            assert_close(quads[1].y, rects[1].y + expected_visual_dy);

            let box_model = tree
                .box_model_for_source(inline_source)
                .expect("split inline box model")
                .border
                .bounding_rect();
            assert_close(box_model.y, rects[0].y);
            assert_close(box_model.bottom(), rects[2].bottom());
        };

    // Sanity check that stretched items actually resolved to 200px height while
    // the unstretched flex item stayed content-sized (< 200px).
    assert_close(
        tree.client_rects_for_source(3)[0].bounding_rect().height,
        200.0,
    );
    assert_close(
        tree.client_rects_for_source(8)[0].bounding_rect().height,
        200.0,
    );
    assert_close(
        tree.client_rects_for_source(14)[0].bounding_rect().height,
        200.0,
    );
    assert_close(
        tree.client_rects_for_source(21)[0].bounding_rect().height,
        200.0,
    );
    assert!(tree.client_rects_for_source(27)[0].bounding_rect().height < 200.0);

    assert_split_inline_percentage_case("flex-stretch top:50%", 4, 100.0);
    assert_split_inline_percentage_case("flex-stretch bottom:50%", 9, -100.0);
    assert_split_inline_percentage_case("grid-stretch top:50%", 15, 100.0);
    assert_split_inline_percentage_case("flex-stretch nested height:100% top:50%", 22, 100.0);
    assert_split_inline_percentage_case("flex-unstretched top:50%", 28, 0.0);
    assert_split_inline_percentage_case("auto-block top:50%", 33, 0.0);
}

#[test]
fn split_inline_wrapper_updates_relative_height_definiteness_across_retained_relayout() {
    struct NoFrames;
    impl moli_layout::EmbeddedFrameRenderer<usize> for NoFrames {
        fn render_embedded_frame(
            &mut self,
            _: usize,
            _: LayoutViewport,
            _: Option<moli_layout::EmbeddedFramePaintRequest>,
        ) -> Result<Option<moli_layout::EmbeddedFrameSnapshot<usize>>, LayoutError> {
            Ok(None)
        }
    }

    struct ToggleableStyles {
        styles: Styles,
        dirty: Option<usize>,
    }

    impl LayoutStyleResolver<usize> for ToggleableStyles {
        fn element_styles(
            &mut self,
            node: usize,
        ) -> Result<Option<ResolvedLayoutElementStyles>, LayoutError> {
            self.styles.element_styles(node)
        }

        fn can_reuse_element_style(&mut self, node: usize, _: &ResolvedLayoutStyle) -> bool {
            self.dirty != Some(node)
        }
    }

    let source = Source(vec![
        Node::html_element("root", "html", vec![1]),
        Node::html_element("body", "body", vec![2, 8]),
        Node::element("flex", vec![3]),
        Node::element("flex-item", vec![4]),
        Node::html_element("split-a", "a", vec![5, 6, 7]),
        Node::text("before", "before"),
        Node::element("rel-div", vec![]),
        Node::text("after", "after"),
        Node::element("sibling", vec![]),
    ]);

    let make_flex = |align_items| {
        resolved(
            LayoutDisplay::Flex,
            Style {
                size: Size {
                    width: length(300.0),
                    height: length(200.0),
                },
                align_items,
                ..Style::default()
            },
        )
    };

    let mut resolver = ToggleableStyles {
        styles: Styles(HashMap::from([
            (
                0,
                resolved(
                    LayoutDisplay::Block,
                    Style {
                        size: Size {
                            width: length(800.0),
                            height: Dimension::auto(),
                        },
                        ..Style::default()
                    },
                ),
            ),
            (
                1,
                resolved(
                    LayoutDisplay::Block,
                    Style {
                        size: Size {
                            width: length(800.0),
                            height: Dimension::auto(),
                        },
                        ..Style::default()
                    },
                ),
            ),
            (2, make_flex(taffy::AlignItems::NORMAL)),
            (
                3,
                resolved(
                    LayoutDisplay::Block,
                    Style {
                        size: Size {
                            width: length(300.0),
                            height: Dimension::auto(),
                        },
                        ..Style::default()
                    },
                ),
            ),
            (4, resolved(LayoutDisplay::Inline, Style::default())),
            (
                6,
                resolved(
                    LayoutDisplay::Block,
                    Style {
                        size: Size {
                            width: length(120.0),
                            height: length(20.0),
                        },
                        inset: Rect {
                            top: percent(0.5),
                            ..Rect::auto()
                        },
                        ..Style::default()
                    },
                )
                .with_position(LayoutPosition::Relative),
            ),
            (8, fixed_size(LayoutDisplay::Block, 300.0, 20.0)),
        ])),
        dirty: None,
    };

    let assert_state = |label: &str, tree: &moli_layout::FrozenLayoutTree<usize>, expected_dy| {
        let rects: Vec<_> = tree
            .client_rects_for_source(4)
            .into_iter()
            .map(|q| q.bounding_rect())
            .filter(|r| r.width > 0.0 && r.height > 0.0)
            .collect();
        assert_eq!(rects.len(), 3, "{label}: {rects:?}");
        assert!(
            rects[0].y < rects[1].y && rects[1].y < rects[2].y,
            "{label}: wrapper must stay in normal flow: {rects:?}"
        );
        let quads: Vec<_> = tree
            .content_quads_for_source(4)
            .into_iter()
            .map(|q| q.bounding_rect())
            .collect();
        assert_eq!(quads.len(), 3, "{label}: {quads:?}");
        assert_close(quads[1].y, rects[1].y + expected_dy);
    };

    let request =
        LayoutPassRequest::new(LayoutViewport::new(800, 600, 1.0), LayoutFlushReason::Test)
            .with_retained_layout_world();
    let mut services = DocumentLayoutServices::default();
    let mut output = build_layout_pass(&source, &mut resolver, &mut services, request).unwrap();
    assert_state("initial stretched", &output.tree, 100.0);

    // Unrelated sibling style change: flex item stays cached and must retain
    // its resolved vertical definiteness.
    resolver
        .styles
        .0
        .insert(8, fixed_size(LayoutDisplay::Block, 300.0, 40.0));
    resolver.dirty = Some(8);
    let prepared = moli_layout::prepare_layout_pass_reusing(
        &source,
        &mut resolver,
        request,
        Some(output.take_retained_layout().unwrap()),
        Some(&[moli_layout::LayoutSourceChange::ElementStyle(8)]),
    )
    .unwrap();
    output =
        moli_layout::finish_prepared_layout_pass(prepared, &source, &mut services, &mut NoFrames)
            .unwrap();
    assert!(output.metrics.retained_box_count > 0);
    assert!(output.metrics.retained_numeric_layout_hits > 0);
    assert_state(
        "retained sibling edit (cached stretched)",
        &output.tree,
        100.0,
    );

    // Toggle align-items to flex-start: flex item becomes unstretched/indefinite.
    resolver
        .styles
        .0
        .insert(2, make_flex(taffy::AlignItems::FLEX_START));
    resolver.dirty = Some(2);
    let prepared = moli_layout::prepare_layout_pass_reusing(
        &source,
        &mut resolver,
        request,
        Some(output.take_retained_layout().unwrap()),
        Some(&[moli_layout::LayoutSourceChange::ElementStyle(2)]),
    )
    .unwrap();
    output =
        moli_layout::finish_prepared_layout_pass(prepared, &source, &mut services, &mut NoFrames)
            .unwrap();
    assert!(output.metrics.retained_box_count > 0);
    assert_state("retained toggle to flex-start", &output.tree, 0.0);

    // Toggle align-items back to stretch: flex item becomes definite again.
    resolver
        .styles
        .0
        .insert(2, make_flex(taffy::AlignItems::NORMAL));
    resolver.dirty = Some(2);
    let prepared = moli_layout::prepare_layout_pass_reusing(
        &source,
        &mut resolver,
        request,
        Some(output.take_retained_layout().unwrap()),
        Some(&[moli_layout::LayoutSourceChange::ElementStyle(2)]),
    )
    .unwrap();
    output =
        moli_layout::finish_prepared_layout_pass(prepared, &source, &mut services, &mut NoFrames)
            .unwrap();
    assert!(output.metrics.retained_box_count > 0);
    assert_state("retained toggle back to stretch", &output.tree, 100.0);
}

#[test]
fn split_inline_content_quads_preserve_padded_and_bordered_edge_fragments() {
    let source = Source(vec![
        Node::element("root", vec![1, 3, 5]),
        // #padded: split inline with horizontal padding around a promoted block.
        Node::html_element("padded", "a", vec![2]),
        Node::element("padded-card", Vec::new()),
        // #bordered: split inline with border around a promoted block.
        Node::html_element("bordered", "a", vec![4]),
        Node::element("bordered-card", Vec::new()),
        // #plain: undecorated split inline still omits empty edge continuations.
        Node::html_element("plain", "a", vec![6]),
        Node::element("plain-card", Vec::new()),
    ]);
    let mut styles = Styles(HashMap::from([
        (0, fixed_size(LayoutDisplay::Block, 300.0, 400.0)),
        (
            1,
            resolved(
                LayoutDisplay::Inline,
                Style {
                    padding: Rect {
                        left: length(10.0),
                        right: length(10.0),
                        top: length(10.0),
                        bottom: length(10.0),
                    },
                    ..Style::default()
                },
            ),
        ),
        (2, fixed_size(LayoutDisplay::Block, 120.0, 20.0)),
        (
            3,
            resolved(
                LayoutDisplay::Inline,
                Style {
                    border: Rect {
                        left: length(2.0),
                        right: length(2.0),
                        top: length(2.0),
                        bottom: length(2.0),
                    },
                    ..Style::default()
                },
            ),
        ),
        (4, fixed_size(LayoutDisplay::Block, 120.0, 20.0)),
        (5, resolved(LayoutDisplay::Inline, Style::default())),
        (6, fixed_size(LayoutDisplay::Block, 120.0, 20.0)),
    ]));

    let tree = build(&source, &mut styles);

    let padded_client_rects: Vec<_> = tree
        .client_rects_for_source(1)
        .into_iter()
        .map(|q| q.bounding_rect())
        .collect();
    let padded_quads: Vec<_> = tree
        .content_quads_for_source(1)
        .into_iter()
        .map(|q| q.bounding_rect())
        .collect();
    assert_eq!(
        padded_quads.len(),
        3,
        "padded split inline: {padded_quads:?}"
    );
    assert_eq!(padded_quads[0], padded_client_rects[0]);
    assert_close(padded_quads[0].width, 20.0);
    assert!(padded_quads[0].height > 0.0, "{padded_quads:?}");
    assert_close(padded_quads[1].width, 120.0);
    assert_close(padded_quads[1].height, 20.0);
    assert_eq!(padded_quads[2], padded_client_rects[2]);
    assert_close(padded_quads[2].width, 20.0);
    assert!(padded_quads[2].height > 0.0, "{padded_quads:?}");

    let bordered_client_rects: Vec<_> = tree
        .client_rects_for_source(3)
        .into_iter()
        .map(|q| q.bounding_rect())
        .collect();
    let bordered_quads: Vec<_> = tree
        .content_quads_for_source(3)
        .into_iter()
        .map(|q| q.bounding_rect())
        .collect();
    assert_eq!(
        bordered_quads.len(),
        3,
        "bordered split inline: {bordered_quads:?}"
    );
    assert_eq!(bordered_quads[0], bordered_client_rects[0]);
    assert_close(bordered_quads[0].width, 4.0);
    assert!(bordered_quads[0].height > 0.0, "{bordered_quads:?}");
    assert_close(bordered_quads[1].width, 120.0);
    assert_close(bordered_quads[1].height, 20.0);
    assert_eq!(bordered_quads[2], bordered_client_rects[2]);
    assert_close(bordered_quads[2].width, 4.0);
    assert!(bordered_quads[2].height > 0.0, "{bordered_quads:?}");

    let plain_quads: Vec<_> = tree
        .content_quads_for_source(5)
        .into_iter()
        .map(|q| q.bounding_rect())
        .collect();
    assert_eq!(plain_quads.len(), 1, "plain split inline: {plain_quads:?}");
    assert_close(plain_quads[0].width, 120.0);
    assert_close(plain_quads[0].height, 20.0);
}
