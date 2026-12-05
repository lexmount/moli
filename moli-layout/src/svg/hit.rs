use std::{fmt::Debug, hash::Hash};

use moli_svg::{SvgFillRule, SvgGeometryElement, SvgGeometryPoint, is_point_in_fill_with_rule};
use style::{
    computed_values::{pointer_events::T as PointerEvents, visibility},
    properties::ComputedValues,
    values::computed::{SVGPaintKind, VectorEffect},
};

use crate::{
    InlineSvgInput, LayoutHit, LayoutPoint, LayoutRect, LayoutSize, LayoutTransform2D,
    PaintFillRule, PaintPathElement, PaintShape,
};

use super::{SvgClip, SvgEffects, SvgMaskShape, SvgMaskSource, SvgSceneNode, svg_stroke_contains};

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
            Painted | Fill | Stroke | All => true,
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
            Fill => (true, false),
            Stroke => (false, true),
            All => (true, true),
        }
    }
}

impl<N: Copy + Debug + Eq + Hash> InlineSvgInput<N> {
    pub(crate) fn hits_at(
        &self,
        viewport: LayoutSize,
        point: LayoutPoint,
        ignore_none: bool,
    ) -> Vec<LayoutHit<N>> {
        let mut hits = Vec::new();
        if !self.hit_targets.is_empty()
            && (!self.scene.clips_overflow
                || LayoutRect::new(0.0, 0.0, viewport.width, viewport.height).contains(point))
        {
            self.hit_children(
                &self.scene.children,
                0,
                self.scene.transform,
                point,
                ignore_none,
                &mut hits,
            );
        }
        hits
    }

    fn hit_children(
        &self,
        children: &[SvgSceneNode],
        index_offset: isize,
        parent: LayoutTransform2D,
        point: LayoutPoint,
        ignore_none: bool,
        hits: &mut Vec<LayoutHit<N>>,
    ) {
        for node in children.iter().rev() {
            let (index, transform, effects) = match node {
                SvgSceneNode::Shape(shape) => (
                    shape.element_index,
                    shape.transform,
                    shape.effects.as_deref(),
                ),
                SvgSceneNode::Text {
                    element_index,
                    transform,
                    effects,
                    ..
                }
                | SvgSceneNode::Container {
                    element_index,
                    transform,
                    effects,
                    ..
                } => (*element_index, *transform, effects.as_deref()),
                SvgSceneNode::Embedded {
                    element_index,
                    transform,
                    ..
                } => (*element_index, *transform, None),
            };
            let index = index.saturating_add_signed(index_offset);
            let transform = parent.concatenate(transform);
            let Some(inverse) = transform.inverse() else {
                continue;
            };
            let local = inverse.map_point(point);
            if !effects_allow(effects, local) {
                continue;
            }
            let target = self.hit_targets.get(index).copied().flatten();
            match node {
                SvgSceneNode::Container { clip, children, .. } => {
                    if clip.is_some_and(|(bounds, placement)| {
                        !parent
                            .concatenate(placement)
                            .inverse()
                            .is_some_and(|inverse| bounds.contains(inverse.map_point(point)))
                    }) {
                        continue;
                    }
                    self.hit_children(
                        children.nodes(),
                        index_offset + children.index_offset,
                        transform,
                        point,
                        ignore_none,
                        hits,
                    );
                }
                SvgSceneNode::Embedded { content, .. } => {
                    let inside = content.bounds.contains(local);
                    if content.clips_overflow && !inside {
                        continue;
                    }
                    if let Ok(index) = self
                        .embedded
                        .binary_search_by_key(&index, |subtree| subtree.element_index)
                    {
                        let subtree = &self.embedded[index].tree;
                        hits.extend(
                            subtree
                                .hit_test_all_in_subtree(local, ignore_none)
                                .into_iter()
                                .map(|hit| LayoutHit {
                                    fragment: None,
                                    ..hit
                                }),
                        );
                    } else if let Some(target) = target
                        && inside
                        && target.image_hit(ignore_none)
                    {
                        hits.push(svg_hit(target.source, local));
                    }
                }
                SvgSceneNode::Shape(shape) => {
                    let Some(target) = target else { continue };
                    let (fill, stroke) = target.coverage(ignore_none);
                    let svg_point = SvgGeometryPoint::new(local.x.into(), local.y.into());
                    if (fill
                        && is_point_in_fill_with_rule(
                            &shape.geometry,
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
                                        &shape.geometry,
                                        style,
                                        svg_point,
                                        target.non_scaling_stroke.then_some(transform),
                                    )
                                }))
                    {
                        hits.push(svg_hit(target.source, local));
                    }
                }
                SvgSceneNode::Text { text, spans, .. } => {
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
                            hits.push(svg_hit(target.source, local));
                        }
                    }
                }
            }
        }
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

fn effects_allow(effects: Option<&SvgEffects>, point: LayoutPoint) -> bool {
    effects
        .and_then(|effects| effects.clip.as_ref())
        .is_none_or(|clip| clip_contains(clip, point))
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

fn shape_contains(shape: &PaintShape, point: LayoutPoint, rule: PaintFillRule) -> bool {
    if !shape.bounds().contains(point) {
        return false;
    }
    let PaintShape::Path(path) = shape else {
        return true;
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

fn fill_rule(rule: PaintFillRule) -> SvgFillRule {
    match rule {
        PaintFillRule::NonZero => SvgFillRule::NonZero,
        PaintFillRule::EvenOdd => SvgFillRule::EvenOdd,
    }
}
