use std::cell::Cell;

use moli_svg::{SVG_NAMESPACE, SvgElementDescriptor, SvgGeometryElement};
use style::{
    properties::{ComputedValues, style_structs::Font},
    servo_arc::Arc,
    values::{
        computed::{Length, LengthPercentage, Size},
        generics::NonNegative,
    },
};

use crate::{
    InlineSvgReuse, LayoutImageContent, LayoutImageResource, LayoutPoint, LayoutRect, LayoutSize,
    LayoutTransform2D, PaintBrush, PaintColor, PaintFragment, PaintSnapshot, PaintViewport,
    svg::SvgViewport,
};

use super::{
    SvgBoundsKind, SvgLayoutSource, SvgReference, SvgResources, SvgUseInstance, clip::ClipLayout,
    collect_svg_image_scene, collect_svg_input, collect_svg_input_reusing,
    gradient::gradient_brush, svg_element_bounds, svg_text_character_count,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct TestId(usize);

struct TestNode {
    name: &'static str,
    attributes: Vec<(&'static str, &'static str)>,
    parent: Option<TestId>,
    children: Vec<TestId>,
    text: Option<&'static str>,
    style: Arc<ComputedValues>,
    style_reads: Cell<usize>,
    instance: Option<(TestId, TestId)>,
    hit_target: Option<TestId>,
    image: Option<LayoutImageResource>,
}

#[derive(Default)]
struct TestSource(Vec<TestNode>, Cell<Option<TestId>>);

impl TestSource {
    fn element(
        &mut self,
        parent: Option<TestId>,
        name: &'static str,
        attributes: &[(&'static str, &'static str)],
    ) -> TestId {
        let id = TestId(self.0.len());
        self.0.push(TestNode {
            name,
            attributes: attributes.to_vec(),
            parent,
            children: Vec::new(),
            text: None,
            style_reads: Cell::new(0),
            style: ComputedValues::initial_values_with_font_override(Font::initial_values()),
            instance: None,
            hit_target: None,
            image: None,
        });
        if let Some(parent) = parent {
            self.0[parent.0].children.push(id);
        }
        id
    }

    fn push_text(&mut self, parent: TestId, text: &'static str) {
        let node = self.element(Some(parent), "", &[]);
        self.0[node.0].text = Some(text);
    }
}

impl SvgLayoutSource for TestSource {
    type NodeId = TestId;

    fn descriptor(&self, node: TestId) -> Option<&'static SvgElementDescriptor> {
        let node = &self.0[node.0];
        if node.text.is_some() {
            return None;
        }
        moli_svg::svg_descriptor(SVG_NAMESPACE, node.name)
    }

    fn children(&self, node: TestId) -> impl Iterator<Item = TestId> + '_ {
        assert_ne!(self.1.get(), Some(node), "clean subtree traversed");
        self.0[node.0].children.iter().copied()
    }

    fn parent(&self, node: TestId) -> Option<TestId> {
        self.0[node.0].parent
    }

    fn text(&self, node: TestId) -> Option<&str> {
        self.0[node.0].text
    }

    fn attribute(&self, node: TestId, namespace: &str, name: &str) -> Option<&str> {
        if !namespace.is_empty() {
            return None;
        }
        self.0[node.0]
            .attributes
            .iter()
            .find_map(|&(key, value)| (key == name).then_some(value))
    }

    fn svg_computed_values(&self, node: TestId) -> Option<Arc<ComputedValues>> {
        assert_ne!(self.1.get(), Some(node), "clean subtree style read");
        self.descriptor(node)?;
        let reads = &self.0[node.0].style_reads;
        reads.set(reads.get() + 1);
        Some(self.0[node.0].style.clone())
    }

    fn resolve_reference(&self, _consumer: TestId, reference: SvgReference<'_>) -> Option<TestId> {
        let name = match reference {
            SvgReference::Href(href) => href.strip_prefix('#')?,
            SvgReference::Computed { url, .. } => url.url()?.fragment()?,
        };
        (0..self.0.len())
            .map(TestId)
            .find(|&node| self.attribute(node, "", "id") == Some(name))
    }

    fn use_instance(&self, node: TestId) -> Option<SvgUseInstance<TestId>> {
        let (root, target) = self.0[node.0].instance?;
        Some(SvgUseInstance { root, target })
    }

    fn hit_target(&self, node: TestId) -> Option<TestId> {
        Some(self.0[node.0].hit_target.unwrap_or(node))
    }

    fn image(&self, node: TestId) -> Option<LayoutImageResource> {
        self.0[node.0].image.clone()
    }
}

#[test]
fn marker_placement_uses_svg_orient_units_and_invalid_value_default() {
    use moli_svg::{SvgMarkerVertex, SvgMarkerVertexKind};

    let mut source = TestSource::default();
    let consumer = source.element(None, "path", &[]);
    for (orient, start, end) in [
        ("90", 1.0, 1.0),
        ("100grad", 1.0, 1.0),
        ("-0.25turn", -1.0, -1.0),
        ("auto", 1.0, 1.0),
        ("auto-start-reverse", -1.0, 1.0),
        (" auto ", 0.0, 0.0),
        ("90DEG", 0.0, 0.0),
        ("invalid", 0.0, 0.0),
    ] {
        let marker = source.element(
            None,
            "marker",
            &[("orient", orient), ("markerUnits", "userSpaceOnUse")],
        );
        let layout = super::marker::svg_marker_layout(
            &source,
            marker,
            SvgViewport::new(100.0, 100.0),
            &source.0[consumer.0].style,
        )
        .unwrap();
        for (kind, expected) in [
            (SvgMarkerVertexKind::Start, start),
            (SvgMarkerVertexKind::End, end),
        ] {
            let transform = layout.placement(&SvgMarkerVertex {
                point: kurbo::Point::ORIGIN,
                angle: std::f64::consts::FRAC_PI_2,
                kind,
            });
            let [cos, sin, ..] = transform.coefficients;
            assert!((sin - expected).abs() < 1e-6, "{orient}");
            if expected == 0.0 {
                assert!((cos - 1.0).abs() < 1e-6, "{orient}");
            }
        }
    }
}

#[test]
fn svg_solver_builds_each_shared_resource_once_per_scene() {
    use style::{
        url::CssUrl,
        values::{
            computed::{Image, SVGPaint, SVGPaintKind, basic_shape::ClipPath, url::ComputedUrl},
            generics::url::UrlOrNone,
        },
    };

    let mut source = TestSource::default();
    let root = source.element(None, "svg", &[]);
    let clip = source.element(None, "clipPath", &[("id", "clip")]);
    let mask = source.element(None, "mask", &[("id", "mask")]);
    let marker = source.element(None, "marker", &[("id", "marker")]);
    let pattern = source.element(
        None,
        "pattern",
        &[
            ("id", "tile"),
            ("width", "8"),
            ("height", "8"),
            ("patternUnits", "userSpaceOnUse"),
        ],
    );
    let points = &[("points", "0,0 8,0 8,8 0,8")];
    let contents =
        [clip, mask, marker, pattern].map(|parent| source.element(Some(parent), "polygon", points));
    let url = |id: &str| {
        let url = CssUrl::new_for_testing(&format!("https://example.test/#{id}"));
        ComputedUrl::Valid(url.url().unwrap().clone())
    };
    for _ in 0..16 {
        let shape = source.element(Some(root), "polygon", points);
        let style = Arc::make_mut(&mut source.0[shape.0].style);
        style.mutate_svg().set_clip_path(ClipPath::Url(url("clip")));
        style.mutate_svg().mask_image.0[0] = Image::Url(url("mask"));
        style
            .mutate_inherited_svg()
            .set_marker_start(UrlOrNone::Url(url("marker")));
        style.mutate_inherited_svg().set_fill(SVGPaint {
            kind: SVGPaintKind::PaintServer(url("tile")),
            ..Default::default()
        });
    }
    for pass in 1..=2 {
        let input = collect_svg_input(
            &source,
            root,
            &source.0[root.0].style,
            LayoutSize::new(20., 20.),
            None,
        )
        .unwrap();
        assert_eq!(input.scene.children.len(), 16);
        for content in contents {
            assert_eq!(source.0[content.0].style_reads.get(), pass, "{content:?}");
        }
    }
}

#[test]
fn object_box_resources_share_content_and_clip_each_target_separately() {
    use style::{
        url::CssUrl,
        values::computed::{Image, basic_shape::ClipPath, url::ComputedUrl},
    };

    let mut source = TestSource::default();
    let root = source.element(None, "svg", &[]);
    let clip = source.element(
        None,
        "clipPath",
        &[("id", "cut"), ("clipPathUnits", "objectBoundingBox")],
    );
    let left = source.element(Some(clip), "polygon", &[("points", "0,0 .5,0 .5,1 0,1")]);
    let mask = source.element(
        None,
        "mask",
        &[("id", "shade"), ("maskContentUnits", "objectBoundingBox")],
    );
    let top = source.element(Some(mask), "polygon", &[("points", "0,0 1,0 1,.5 0,.5")]);
    source.element(Some(mask), "polygon", &[("points", "0,.5 1,.5 1,1 0,1")]);
    let url = |id: &str| {
        let url = CssUrl::new_for_testing(&format!("https://example.test/#{id}"));
        ComputedUrl::Valid(url.url().unwrap().clone())
    };
    let [small, large] = ["2,2 10,2 10,6 2,6", "12,4 28,4 28,12 12,12"].map(|points| {
        let node = source.element(Some(root), "polygon", &[("points", points)]);
        let svg = Arc::make_mut(&mut source.0[node.0].style).mutate_svg();
        svg.set_clip_path(ClipPath::Url(url("cut")));
        svg.mask_image.0[0] = Image::Url(url("shade"));
        node
    });
    let size = LayoutSize::new(32., 16.);
    let result = collect_svg_input(&source, root, &source.0[root.0].style, size, None).unwrap();
    assert_eq!(source.0[left.0].style_reads.get(), 1);
    assert_eq!(source.0[top.0].style_reads.get(), 1);
    let hit = |x, y| {
        result
            .first_hit_at(size, LayoutPoint::new(x, y), false)
            .map(|hit| hit.source)
    };
    assert_eq!(hit(4., 4.), Some(small));
    assert_eq!(hit(8., 4.), None);
    assert_eq!(hit(18., 9.), Some(large));
    assert_eq!(hit(24., 9.), None);
}

#[test]
fn svg_solver_reuses_a_clean_subtree_when_earlier_siblings_change_its_indices() {
    let mut source = TestSource::default();
    let root = source.element(None, "svg", &[]);
    let dirty = source.element(Some(root), "g", &[]);
    source.element(Some(dirty), "polygon", &[("points", "0,0 6,0 6,6 0,6")]);
    let clean = source.element(Some(root), "g", &[]);
    let group = source.element(Some(clean), "g", &[]);
    let stable = source.element(Some(group), "polygon", &[("points", "20,2 28,2 28,8 20,8")]);
    let viewport = LayoutSize::new(40.0, 20.0);
    let mut input = collect_svg_input(&source, root, &source.0[root.0].style, viewport, None)
        .expect("initial scene");
    for insert in [true, false, true] {
        if insert {
            source.element(Some(dirty), "polygon", &[("points", "8,0 14,0 14,6 8,6")]);
        } else {
            source.0[dirty.0].children.pop();
        }
        source.1.set(Some(clean));
        input = collect_svg_input_reusing(
            &source,
            root,
            &source.0[root.0].style,
            viewport,
            None,
            Some(InlineSvgReuse {
                previous: &input,
                changes: &[crate::LayoutSourceChange::Subtree(dirty)],
                reference_changes: &[],
            }),
        )
        .expect("incremental scene");
        assert_eq!(input.reused_node_count, 3, "the entire clean branch");
        let (_, quads) = input.project(None, true);
        let bounds = quads
            .iter()
            .find(|(node, _)| *node == stable)
            .unwrap()
            .1
            .bounding_rect();
        assert_eq!(bounds, LayoutRect::new(20.0, 2.0, 8.0, 6.0));
        let mut hits = Vec::new();
        input.append_hits_at(viewport, LayoutPoint::new(24.0, 4.0), false, &mut hits);
        assert_eq!(hits[0].source, stable);
        let slot = input
            .elements
            .iter()
            .position(|node| *node == stable)
            .unwrap();
        assert_eq!(
            input
                .dom_metrics(slot)
                .unwrap()
                .object_bounds
                .unwrap()
                .width,
            8.0
        );
    }
}

#[test]
fn svg_solver_resamples_inherited_paint_without_rebuilding_local_paths() {
    use crate::{
        LayoutSourceChange,
        svg::{SvgBrush, SvgSceneNode, SvgShapeInput},
    };

    fn shape(input: &crate::SvgLayoutResult<TestId>, i: usize) -> &SvgShapeInput {
        let SvgSceneNode::Container { children, .. } = &input.scene.children[0] else {
            panic!("expected group");
        };
        let SvgSceneNode::Shape(shape) = &children.nodes()[i] else {
            panic!("expected shape");
        };
        shape
    }

    let mut source = TestSource::default();
    let root = source.element(None, "svg", &[]);
    let group = source.element(Some(root), "g", &[]);
    let polygon = source.element(Some(group), "polygon", &[("points", "0,0 8,0 8,8")]);
    let rect = source.element(Some(group), "rect", &[]);
    let length =
        |px| Size::LengthPercentage(NonNegative(LengthPercentage::new_length(Length::new(px))));
    let style = Arc::make_mut(&mut source.0[rect.0].style).mutate_position();
    style.set_width(length(6.0));
    style.set_height(length(8.0));
    let viewport = LayoutSize::new(40.0, 20.0);
    let initial =
        collect_svg_input(&source, root, &source.0[root.0].style, viewport, None).unwrap();
    initial.project(Some(viewport), false);
    let next = |source: &TestSource, previous, change| {
        collect_svg_input_reusing(
            source,
            root,
            &source.0[root.0].style,
            viewport,
            None,
            Some(InlineSvgReuse {
                previous,
                changes: &[change],
                reference_changes: &[],
            }),
        )
        .unwrap()
    };
    for node in [polygon, rect] {
        Arc::make_mut(&mut source.0[node.0].style)
            .mutate_inherited_svg()
            .set_fill_opacity(style::values::computed::SVGOpacity::Opacity(0.5));
    }
    let recolored = next(&source, &initial, LayoutSourceChange::ElementStyle(root));
    for i in 0..2 {
        let old = shape(&initial, i);
        let new = shape(&recolored, i);
        assert!(matches!(new.fill, SvgBrush::Solid(color) if color.alpha == 0.5));
        assert!(std::sync::Arc::ptr_eq(
            &old.geometry.paint_path().unwrap(),
            &new.geometry.paint_path().unwrap()
        ));
    }

    source.0[polygon.0].attributes[0].1 = "0,0 16,0 16,8";
    Arc::make_mut(&mut source.0[rect.0].style)
        .mutate_position()
        .set_width(length(12.0));
    let resized = next(&source, &recolored, LayoutSourceChange::Subtree(group));
    assert_eq!(shape(&resized, 0).geometry.bounds.unwrap().width, 16.0);
    assert_eq!(shape(&resized, 1).geometry.bounds.unwrap().width, 12.0);
}

#[test]
fn svg_solver_projects_the_same_use_instance_for_bounds_paint_and_hits() {
    let mut source = TestSource::default();
    let root = source.element(None, "svg", &[("viewBox", "0 0 20 10")]);
    let use_element = source.element(Some(root), "use", &[]);
    let instance = source.element(None, "g", &[]);
    let shape = source.element(Some(instance), "polygon", &[("points", "2,1 9,1 2,7")]);
    source.0[use_element.0].instance = Some((instance, shape));
    source.0[shape.0].hit_target = Some(use_element);
    Arc::make_mut(&mut source.0[use_element.0].style)
        .mutate_svg()
        .set_x(LengthPercentage::new_length(Length::new(3.0)));
    let viewport = LayoutSize::new(400.0, 100.0);
    let input = collect_svg_input(&source, root, &source.0[root.0].style, viewport, None)
        .expect("solve an SVG from independent test IDs");

    let (paint, quads) = input.project(Some(viewport), true);
    assert!(paint.is_some());
    let rect = LayoutRect::new(150.0, 10.0, 70.0, 60.0);
    for node in [shape, use_element] {
        assert!(
            quads
                .iter()
                .any(|&(id, quad)| id == node && quad.bounding_rect() == rect)
        );
    }
    let mut hits = Vec::new();
    input.append_hits_at(viewport, LayoutPoint::new(160.0, 20.0), false, &mut hits);
    assert_eq!(hits[0].source, use_element);
    hits.clear();
    input.append_hits_at(viewport, LayoutPoint::new(215.0, 65.0), false, &mut hits);
    assert!(hits.is_empty());
    for (kind, x) in [
        (SvgBoundsKind::Object, 5.0),
        (SvgBoundsKind::TransformReference, 2.0),
    ] {
        let bounds = svg_element_bounds(
            &source,
            use_element,
            &source.0[use_element.0].style,
            SvgViewport::new(20.0, 10.0),
            kind,
            None,
        )
        .expect("instance has object bounds");
        assert_eq!(
            [bounds.x, bounds.y, bounds.width, bounds.height],
            [x, 1.0, 7.0, 6.0]
        );
    }
}

#[test]
fn svg_solver_reads_gradient_inheritance_and_rejects_reference_cycles() {
    let mut source = TestSource::default();
    let base = source.element(None, "linearGradient", &[("id", "base")]);
    let alias = source.element(
        None,
        "linearGradient",
        &[("id", "alias"), ("href", "#base")],
    );
    let start = source.element(Some(base), "stop", &[("offset", "0")]);
    source.element(Some(base), "stop", &[("offset", "100%")]);
    Arc::make_mut(&mut source.0[start.0].style)
        .mutate_svg()
        .set_stop_opacity(0.0);

    let geometry = SvgGeometryElement::Rect {
        x: 10.0,
        y: 5.0,
        width: 15.0,
        height: 8.0,
        rx: 0.0,
        ry: 0.0,
    };
    let viewport = SvgViewport::new(40.0, 20.0);
    let Some(PaintBrush::LinearGradient(brush)) =
        gradient_brush(&source, alias, viewport, &geometry, 1.0)
    else {
        panic!("referenced stops should form a gradient");
    };
    assert_eq!(brush.start, LayoutPoint::new(10.0, 5.0));
    assert_eq!(brush.end, LayoutPoint::new(25.0, 5.0));
    assert_eq!(brush.stops[0].color.alpha, 0.0);
    assert_eq!(brush.stops[1].color.alpha, 1.0);

    source.0[base.0].attributes.push(("href", "#alias"));
    assert!(gradient_brush(&source, alias, viewport, &geometry, 1.0).is_none());
}

#[test]
fn svg_solver_counts_nested_resource_work_once_even_when_discarded() {
    let mut resources = SvgResources::<TestId>::new();
    let start = resources.remaining_bytes;
    resources.charge(30).unwrap();
    resources.charge_since(start, 50).unwrap();
    assert_eq!(resources.remaining_bytes, start - 50);

    // The outer node kept less than its children cost. No work is refunded.
    resources.charge_since(start, 10).unwrap();
    assert_eq!(resources.remaining_bytes, start - 50);
    resources.charge(start - 50).unwrap();
    assert_eq!(resources.remaining_bytes, 0);
    assert!(resources.charge(1).is_none());
}

#[test]
fn svg_solver_builds_a_clip_path_above_the_budget_only_once() {
    use style::{url::CssUrl, values::computed::url::ComputedUrl};

    let mut source = TestSource::default();
    let clip = source.element(None, "clipPath", &[("id", "clip")]);
    let polygon = source.element(
        Some(clip),
        "polygon",
        &[("points", "0,0 8,0 8,2 6,2 6,4 4,4 4,6 0,6")],
    );
    let clipped = source.element(None, "rect", &[]);
    let url = CssUrl::new_for_testing("https://example.test/#clip");
    let reference = ComputedUrl::Valid(url.url().unwrap().clone());

    let (layout, _) = ClipLayout::resolve(
        &source,
        clipped,
        &source.0[clipped.0].style,
        &reference,
        SvgViewport::new(40.0, 20.0),
        moli_svg::SvgGeometryBox {
            x: 0.0,
            y: 0.0,
            width: 8.0,
            height: 6.0,
        },
    )
    .unwrap();
    let solve = |resources: &mut SvgResources<TestId>| layout.build(&source, None, resources);

    let mut resources = SvgResources::new();
    let start = resources.remaining_bytes;
    assert!(solve(&mut resources).is_some());
    let bytes = start - resources.remaining_bytes;
    assert!(bytes > 0);

    // A second reference must also fit the shared allowance, down to the last byte.
    resources.remaining_bytes = bytes - 1;
    assert!(solve(&mut resources).is_none());
    assert_eq!(resources.remaining_bytes, 0);
    assert!(resources.clip_ancestors.is_empty());

    // The source panics if another reference tries to rebuild the polygon.
    source.1.set(Some(polygon));
    assert!(solve(&mut resources).is_none());
    source.1.set(None);
    assert!(solve(&mut SvgResources::new()).is_some());
}

#[test]
fn svg_solver_places_a_resolved_svg_image_from_a_custom_source() {
    let mut source = TestSource::default();
    let image_root = source.element(None, "svg", &[]);
    source.element(
        Some(image_root),
        "polygon",
        &[("points", "0,0 8,0 8,4 0,4")],
    );
    let image_size = LayoutSize::new(8.0, 4.0);
    let image_input = collect_svg_image_scene(
        &source,
        image_root,
        &source.0[image_root.0].style,
        image_size,
        None,
    )
    .unwrap();
    let image_scene = std::sync::Arc::new(image_input.project(Some(image_size), false).0.unwrap());

    let root = source.element(None, "svg", &[]);
    let image = source.element(Some(root), "image", &[]);
    let node = &mut source.0[image.0];
    let style = Arc::make_mut(&mut node.style);
    let length = |px| LengthPercentage::new_length(Length::new(px));
    style.mutate_svg().set_x(length(4.0));
    style.mutate_svg().set_y(length(3.0));
    style
        .mutate_position()
        .set_width(Size::LengthPercentage(NonNegative(length(30.0))));
    style
        .mutate_position()
        .set_height(Size::LengthPercentage(NonNegative(length(20.0))));
    node.image = Some(LayoutImageResource {
        intrinsic_width: 20.0,
        intrinsic_height: 10.0,
        content: LayoutImageContent::SvgScene(image_scene.clone()),
    });

    let viewport = LayoutSize::new(40.0, 30.0);
    let input = collect_svg_input(&source, root, &source.0[root.0].style, viewport, None).unwrap();
    let (paint, _) = input.project(Some(viewport), false);
    let mut snapshot = PaintSnapshot::new(PaintViewport::new(40, 30, 1.0), PaintColor::TRANSPARENT);
    paint
        .unwrap()
        .paint_image(&mut snapshot, LayoutTransform2D::IDENTITY);
    let fragment = snapshot
        .fragments
        .iter()
        .find_map(|fragment| match fragment {
            PaintFragment::SvgImage(image) => Some(image),
            _ => None,
        })
        .expect("image element should emit its resolved SVG resource");
    let resource = &snapshot.svg_image(fragment.image).unwrap().image;
    assert!(std::sync::Arc::ptr_eq(resource, &image_scene));
    assert_eq!(fragment.destination, LayoutRect::new(0.0, 2.5, 30.0, 15.0));
    assert_eq!(fragment.transform, LayoutTransform2D::translation(4.0, 3.0));
}

#[test]
fn svg_solver_counts_text_ranges_without_font_layout() {
    let mut source = TestSource::default();
    let root = source.element(None, "text", &[]);
    source.push_text(root, "A  ");
    let span = source.element(Some(root), "tspan", &[]);
    source.push_text(span, "🙂");
    source.push_text(root, "  B");
    assert_eq!(svg_text_character_count(&source, root), Some(6));
    assert_eq!(svg_text_character_count(&source, span), Some(2));
}

#[test]
fn filter_primitive_lengths_preserve_the_input_region_for_missing_axes() {
    let mut source = TestSource::default();
    let consumer = source.element(None, "rect", &[]);
    let filter = source.element(
        None,
        "filter",
        &[("id", "fx"), ("primitiveUnits", "objectBoundingBox")],
    );
    source.element(Some(filter), "feFlood", &[("x", "25%"), ("width", "0.5")]);
    source.element(Some(filter), "feOffset", &[("y", "10%")]);
    let filter = super::filter::svg_filter(
        &source,
        consumer,
        "url(#fx)",
        SvgViewport::new(300.0, 150.0),
        moli_svg::SvgGeometryBox {
            x: 10.0,
            y: 20.0,
            width: 100.0,
            height: 50.0,
        },
    )
    .unwrap();
    let [crate::PaintFilter::SvgGraph(graph)] = filter.effects.as_ref() else {
        panic!("expected an SVG filter graph");
    };
    assert_eq!(
        graph.nodes()[0].region,
        LayoutRect::new(35.0, 15.0, 50.0, 60.0)
    );
    assert_eq!(
        graph.nodes()[1].region,
        LayoutRect::new(35.0, 25.0, 50.0, 60.0)
    );
}
