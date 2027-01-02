use std::{convert::Infallible, fmt::Debug, hash::Hash, ops::ControlFlow};

use moli_svg::{SvgFillRule, SvgGeometryElement, SvgGeometryPoint, is_point_in_fill_with_rule};
use style::{
    computed_values::{pointer_events::T as PointerEvents, visibility},
    properties::ComputedValues,
    values::computed::{SVGPaintKind, VectorEffect},
};

use crate::{
    FrozenLayoutTree, LayoutHit, LayoutPoint, LayoutRect, LayoutSize, LayoutTransform2D,
    PaintCornerRadii, PaintFillRule, PaintPathElement, PaintShape, SvgLayoutResult,
};

use super::{SvgClip, SvgMaskShape, SvgMaskSource, SvgSceneNode, svg_stroke_contains};

/// Event targeting sampled alongside geometry and paint style.
#[derive(Clone, Copy, Debug)]
pub struct SvgHitTarget<N> {
    source: N,
    events: PointerEvents,
    visible: bool,
    fill_painted: bool,
    stroke_painted: bool,
    non_scaling_stroke: bool,
}

impl<N> SvgHitTarget<N> {
    pub fn from_style(source: N, computed: &ComputedValues) -> Self {
        Self {
            source,
            events: computed.clone_pointer_events(),
            visible: computed.clone_visibility() == visibility::T::Visible,
            fill_painted: !matches!(computed.clone_fill().kind, SVGPaintKind::None),
            stroke_painted: !matches!(computed.clone_stroke().kind, SVGPaintKind::None),
            non_scaling_stroke: computed
                .clone_vector_effect()
                .contains(VectorEffect::NON_SCALING_STROKE),
        }
    }

    pub fn can_hit_stroke(&self) -> bool {
        self.coverage(false).1
    }

    fn image_hit(&self, ignore_none: bool) -> bool {
        use PointerEvents::*;
        match self.events {
            None if !ignore_none => false,
            Auto | Visiblepainted | Visiblefill | Visiblestroke | Visible | None => self.visible,
            Painted | Fill | Stroke | All | BoundingBox => true,
        }
    }

    fn coverage(&self, ignore_none: bool) -> (bool, bool) {
        use PointerEvents::*;
        match self.events {
            None if !ignore_none => (false, false),
            Auto | Visiblepainted | None => (
                self.visible && self.fill_painted,
                self.visible && self.stroke_painted,
            ),
            Painted => (self.fill_painted, self.stroke_painted),
            Visiblefill => (self.visible, false),
            Visiblestroke => (false, self.visible),
            Visible => (self.visible, self.visible),
            Fill | BoundingBox => (true, false),
            Stroke => (false, true),
            All => (true, true),
        }
    }
}

impl<N: Copy + Debug + Eq + Hash> SvgLayoutResult<N> {
    pub(crate) fn first_hit_at(
        &self,
        viewport: LayoutSize,
        point: LayoutPoint,
        ignore_none: bool,
    ) -> Option<LayoutHit<N>> {
        self.visit_hits(viewport, point, ignore_none, &mut FirstSvgHit)
            .break_value()
    }

    pub(crate) fn append_hits_at(
        &self,
        viewport: LayoutSize,
        point: LayoutPoint,
        ignore_none: bool,
        hits: &mut Vec<LayoutHit<N>>,
    ) {
        let _ = self.visit_hits(viewport, point, ignore_none, hits);
    }

    fn visit_hits<V: SvgHitVisitor<N>>(
        &self,
        viewport: LayoutSize,
        point: LayoutPoint,
        ignore_none: bool,
        hits: &mut V,
    ) -> ControlFlow<V::Stop> {
        if !self.hit_targets.is_empty()
            && (!self.scene.clips_overflow
                || LayoutRect::new(0.0, 0.0, viewport.width, viewport.height).contains(point))
        {
            return self.hit_children(
                &self.scene.children,
                0,
                self.scene.transform,
                point,
                ignore_none,
                hits,
            );
        }
        ControlFlow::Continue(())
    }

    fn hit_children<V: SvgHitVisitor<N>>(
        &self,
        children: &[SvgSceneNode],
        index_offset: isize,
        parent: LayoutTransform2D,
        point: LayoutPoint,
        ignore_none: bool,
        hits: &mut V,
    ) -> ControlFlow<V::Stop> {
        for node in children.iter().rev() {
            let index = node.element_index().saturating_add_signed(index_offset);
            let transform = parent.concatenate(node.local_transform());
            let Some(inverse) = transform.inverse() else {
                continue;
            };
            let local = inverse.map_point(point);
            let clips = node.clips(parent, transform);
            let passes_viewport = clips.viewport.is_none_or(|(bounds, placement)| {
                placement
                    .inverse()
                    .is_some_and(|inverse| bounds.contains(inverse.map_point(point)))
            });
            let passes_path = clips.path.is_none_or(|path| {
                path.clip_to_viewport().inverse().is_some_and(|inverse| {
                    clip_contains(&path.instance.geometry, inverse.map_point(point))
                })
            });
            if !passes_viewport || !passes_path {
                continue;
            }
            let target = self.hit_targets.get(index).copied().flatten();
            match node {
                SvgSceneNode::Container { children, .. } => {
                    self.hit_children(
                        children.nodes(),
                        index_offset + children.index_offset,
                        transform,
                        point,
                        ignore_none,
                        hits,
                    )?;
                    if let Some(target) = target
                        && target.events == PointerEvents::BoundingBox
                        && children
                            .bounds()
                            .is_some_and(|bounds| bbox_contains(super::layout_rect(bounds), local))
                    {
                        hits.record(svg_hit(target.source, local))?;
                    }
                }
                SvgSceneNode::Embedded { content, .. } => {
                    let inside = content.bounds.contains(local);
                    if let Ok(index) = self
                        .embedded
                        .binary_search_by_key(&index, |subtree| subtree.element_index)
                    {
                        hits.record_embedded(&self.embedded[index].tree, local, ignore_none)?;
                    } else if let Some(target) = target
                        && inside
                        && target.image_hit(ignore_none)
                    {
                        hits.record(svg_hit(target.source, local))?;
                    }
                }
                SvgSceneNode::Shape(shape) => {
                    let Some(target) = target else { continue };
                    // The point is already in local user space and clips have
                    // been applied. Stroke and paint do not enlarge this box.
                    if target.events == PointerEvents::BoundingBox {
                        if shape
                            .geometry
                            .bounds
                            .is_some_and(|bounds| bbox_contains(super::layout_rect(bounds), local))
                        {
                            hits.record(svg_hit(target.source, local))?;
                        }
                        continue;
                    }
                    let (fill, stroke) = target.coverage(ignore_none);
                    let svg_point = SvgGeometryPoint::new(local.x.into(), local.y.into());
                    if (fill
                        && is_point_in_fill_with_rule(
                            &shape.geometry.element,
                            svg_point,
                            fill_rule(shape.fill_rule),
                        ))
                        || (stroke
                            && shape
                                .stroke
                                .as_ref()
                                .map(|stroke| &stroke.style)
                                .or(shape.hit_stroke.as_deref())
                                .is_some_and(|style| {
                                    svg_stroke_contains(
                                        &shape.geometry.element,
                                        style,
                                        svg_point,
                                        target.non_scaling_stroke.then_some(transform),
                                    )
                                }))
                    {
                        hits.record(svg_hit(target.source, local))?;
                    }
                }
                SvgSceneNode::Text { text, spans, .. } => {
                    let mut hit_text = false;
                    for range in text.hit_character_ranges(local) {
                        // Ranges are emitted in postorder, with inner spans before their parents.
                        let source_index = spans
                            .iter()
                            .find(|span| span.range.contains(&range.start))
                            .map_or(index, |span| {
                                span.element_index.saturating_add_signed(index_offset)
                            });
                        let Some(target) = self.hit_targets.get(source_index).copied().flatten()
                        else {
                            continue;
                        };
                        let (fill, stroke) = target.coverage(ignore_none);
                        if fill || stroke {
                            hit_text |= source_index == index;
                            hits.record(svg_hit(target.source, local))?;
                        }
                    }
                    // Preserve hit spans ahead of the enclosing text, including
                    // when the point falls between separately positioned runs.
                    if !hit_text
                        && let Some(target) = target
                        && target.events == PointerEvents::BoundingBox
                        && bbox_contains(text.bounds(), local)
                    {
                        hits.record(svg_hit(target.source, local))?;
                    }
                }
            }
        }
        ControlFlow::Continue(())
    }
}

// SVG object boxes include both edges, even for a horizontal or vertical line.
fn bbox_contains(bounds: LayoutRect, point: LayoutPoint) -> bool {
    (bounds.x..=bounds.right()).contains(&point.x)
        && (bounds.y..=bounds.bottom()).contains(&point.y)
}

trait SvgHitVisitor<N: Copy + Debug + Eq + Hash> {
    type Stop;

    fn record(&mut self, hit: LayoutHit<N>) -> ControlFlow<Self::Stop>;

    fn record_embedded(
        &mut self,
        tree: &FrozenLayoutTree<N>,
        point: LayoutPoint,
        ignore_none: bool,
    ) -> ControlFlow<Self::Stop>;
}

struct FirstSvgHit;

impl<N: Copy + Debug + Eq + Hash> SvgHitVisitor<N> for FirstSvgHit {
    type Stop = LayoutHit<N>;

    fn record(&mut self, hit: LayoutHit<N>) -> ControlFlow<Self::Stop> {
        ControlFlow::Break(hit)
    }

    fn record_embedded(
        &mut self,
        tree: &FrozenLayoutTree<N>,
        point: LayoutPoint,
        ignore_none: bool,
    ) -> ControlFlow<Self::Stop> {
        match tree.hit_test_in_subtree(point, ignore_none) {
            Some(hit) => self.record(embedded_hit(hit)),
            None => ControlFlow::Continue(()),
        }
    }
}

impl<N: Copy + Debug + Eq + Hash> SvgHitVisitor<N> for Vec<LayoutHit<N>> {
    type Stop = Infallible;

    fn record(&mut self, hit: LayoutHit<N>) -> ControlFlow<Self::Stop> {
        self.push(hit);
        ControlFlow::Continue(())
    }

    fn record_embedded(
        &mut self,
        tree: &FrozenLayoutTree<N>,
        point: LayoutPoint,
        ignore_none: bool,
    ) -> ControlFlow<Self::Stop> {
        self.extend(
            tree.hit_test_all_in_subtree(point, ignore_none)
                .into_iter()
                .map(embedded_hit),
        );
        ControlFlow::Continue(())
    }
}

fn embedded_hit<N>(hit: LayoutHit<N>) -> LayoutHit<N> {
    LayoutHit {
        fragment: None,
        ..hit
    }
}

fn svg_hit<N>(source: N, local_point: LayoutPoint) -> LayoutHit<N> {
    LayoutHit {
        source,
        fragment: None,
        paint_order: None,
        local_point,
        is_text: false,
    }
}

fn clip_contains(clip: &SvgClip, point: LayoutPoint) -> bool {
    match clip {
        SvgClip::Path { shape, transform } => transform.inverse().is_some_and(|inverse| {
            shape_contains(shape, inverse.map_point(point), PaintFillRule::NonZero)
        }),
        SvgClip::Mask(mask) => {
            mask.region.contains(point)
                && match &mask.source {
                    SvgMaskSource::Geometry(shapes) => {
                        shapes.iter().any(|shape| mask_shape_contains(shape, point))
                    }
                    SvgMaskSource::Scene(_) => true,
                }
        }
    }
}

fn mask_shape_contains(shape: &SvgMaskShape, point: LayoutPoint) -> bool {
    match shape {
        SvgMaskShape::Path {
            shape,
            transform,
            alpha,
            fill_rule,
        } => {
            *alpha > 0.0
                && transform.inverse().is_some_and(|inverse| {
                    shape_contains(shape, inverse.map_point(point), *fill_rule)
                })
        }
        SvgMaskShape::Text { text, transform } => transform
            .inverse()
            .is_some_and(|inverse| text.bounds().contains(inverse.map_point(point))),
        SvgMaskShape::Clipped {
            children,
            clip,
            transform,
        } => {
            transform
                .inverse()
                .is_some_and(|inverse| clip_contains(clip, inverse.map_point(point)))
                && children
                    .iter()
                    .any(|child| mask_shape_contains(child, point))
        }
    }
}

pub(crate) fn shape_contains(shape: &PaintShape, point: LayoutPoint, rule: PaintFillRule) -> bool {
    if !shape.bounds().contains(point) {
        return false;
    }
    let path = match shape {
        PaintShape::Rect(_) => return true,
        PaintShape::RoundedRect { rect, radii } => {
            return !is_in_cut_off_corner(*rect, *radii, point);
        }
        PaintShape::Path(path) => path,
    };
    let kurbo_point = |point: LayoutPoint| kurbo::Point::new(point.x.into(), point.y.into());
    let path = kurbo::BezPath::from_vec(
        path.elements
            .iter()
            .map(|element| match *element {
                PaintPathElement::MoveTo(p) => kurbo::PathEl::MoveTo(kurbo_point(p)),
                PaintPathElement::LineTo(p) => kurbo::PathEl::LineTo(kurbo_point(p)),
                PaintPathElement::QuadTo(a, b) => {
                    kurbo::PathEl::QuadTo(kurbo_point(a), kurbo_point(b))
                }
                PaintPathElement::CubicTo(a, b, c) => {
                    kurbo::PathEl::CurveTo(kurbo_point(a), kurbo_point(b), kurbo_point(c))
                }
                PaintPathElement::Close => kurbo::PathEl::ClosePath,
            })
            .collect(),
    );
    is_point_in_fill_with_rule(
        &SvgGeometryElement::Path { path },
        SvgGeometryPoint::new(point.x.into(), point.y.into()),
        fill_rule(rule),
    )
}

/// Whether a point of the rectangle lies outside of its rounded corners.
fn is_in_cut_off_corner(rect: LayoutRect, radii: PaintCornerRadii, point: LayoutPoint) -> bool {
    let PaintCornerRadii {
        top_left,
        top_right,
        bottom_right,
        bottom_left,
    } = radii;

    // Paint shrinks all radii together when two of them do not fit on a side.
    // `9999px` and larger radii are common, so their sum needs an `f64`.
    let fit = |side: f32, first: f32, second: f32| {
        f64::from(side) / (f64::from(first) + f64::from(second))
    };
    let shrink = [
        fit(rect.width, top_left.x, top_right.x),
        fit(rect.width, bottom_left.x, bottom_right.x),
        fit(rect.height, top_left.y, bottom_left.y),
        fit(rect.height, top_right.y, bottom_right.y),
    ]
    .into_iter()
    .fold(1.0, f64::min);

    let (left, right) = (point.x - rect.x, rect.right() - point.x);
    let (top, bottom) = (point.y - rect.y, rect.bottom() - point.y);
    [
        (top_left, left, top),
        (top_right, right, top),
        (bottom_right, right, bottom),
        (bottom_left, left, bottom),
    ]
    .into_iter()
    .any(|(radius, x, y)| {
        // The distances to the center of the corner's ellipse, in radii.
        let across = 1.0 - f64::from(x) / (f64::from(radius.x) * shrink);
        let down = 1.0 - f64::from(y) / (f64::from(radius.y) * shrink);
        across > 0.0 && down > 0.0 && across.hypot(down) > 1.0
    })
}

fn fill_rule(rule: PaintFillRule) -> SvgFillRule {
    match rule {
        PaintFillRule::NonZero => SvgFillRule::NonZero,
        PaintFillRule::EvenOdd => SvgFillRule::EvenOdd,
    }
}
