use moli_svg::{SvgAttributeState, SvgElementKind, SvgPropertyId, SvgValue};

use crate::{
    LayoutTransform2D,
    svg::{SvgViewport, resolve_svg_length, resolve_svg_transform},
};

use super::{SvgLayoutSource, svg_nested_viewport, svg_viewport_mapping};

#[derive(Clone, Copy)]
pub enum SvgQueryViewport {
    Geometry,
    AttributeLength,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SvgTransformSpace {
    NearestViewport,
    RootViewport,
    Screen,
}

/// The SVG portion of the query node's ancestry in root-to-leaf order.
pub struct SvgQueryPath<N> {
    nodes: Vec<(N, bool)>,
}

impl<N: Copy + Eq> SvgQueryPath<N> {
    pub fn new(
        source: &impl SvgLayoutSource<NodeId = N>,
        node: N,
        parent: impl Fn(N) -> Option<N>,
    ) -> Option<Self> {
        let mut nodes = Vec::new();
        let mut current = Some(node);
        while let Some(node) = current {
            let Some(descriptor) = source.descriptor(node) else {
                break;
            };
            crate::error::check_layout_depth(nodes.len()).ok()?;
            nodes.push((node, descriptor.kind == SvgElementKind::Svg));
            current = parent(node);
        }
        nodes.reverse();
        nodes.first().filter(|(_, viewport)| *viewport)?;
        Some(Self { nodes })
    }

    pub fn root(&self) -> N {
        self.nodes[0].0
    }

    pub fn viewport(
        &self,
        source: &impl SvgLayoutSource<NodeId = N>,
        usage: SvgQueryViewport,
        outer: impl FnOnce() -> Option<SvgViewport>,
        fallback: SvgViewport,
    ) -> Option<SvgViewport> {
        let outer = || outer().unwrap_or_else(|| self.intrinsic_viewport(source, fallback));
        let mut nodes = self.nodes.as_slice();
        if matches!(usage, SvgQueryViewport::AttributeLength) && nodes.last()?.1 {
            // The outer SVG's attributes use its CSS content size. A nested
            // SVG's attributes use its enclosing user space.
            if nodes.len() == 1 {
                return Some(outer());
            }
            nodes = &nodes[..nodes.len() - 1];
        }
        let view_box = |node| match source.property(node, SvgPropertyId::ViewBox) {
            Some(SvgAttributeState::Valid(SvgValue::ViewBox(view_box))) => {
                SvgViewport::from_view_box(view_box)
            }
            _ => None,
        };
        let nearest_view_box =
            nodes
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, &(node, viewport))| {
                    viewport
                        .then(|| view_box(node))
                        .flatten()
                        .map(|view_box| (index, view_box))
                });
        let (start, mut viewport) = nearest_view_box.unwrap_or_else(|| (0, outer()));
        for &(node, establishes_viewport) in &nodes[start + 1..] {
            if establishes_viewport {
                viewport = svg_nested_viewport(source, node, viewport)?.0;
            }
        }
        Some(viewport)
    }

    /// The attribute viewport used when the host cannot provide a CSS box.
    fn intrinsic_viewport(
        &self,
        source: &impl SvgLayoutSource<NodeId = N>,
        fallback: SvgViewport,
    ) -> SvgViewport {
        let root = self.root();
        let axis = |property: SvgPropertyId, default| {
            let Some(SvgAttributeState::Valid(SvgValue::Length(length))) =
                source.property(root, property)
            else {
                return default;
            };
            resolve_svg_length(
                length.value,
                length.unit,
                default,
                source.length_context(root, length.unit),
            )
            .unwrap_or(default)
        };
        SvgViewport::new(
            axis(SvgPropertyId::Width, fallback.width),
            axis(SvgPropertyId::Height, fallback.height),
        )
    }

    /// Compose layout results using the viewport boundary of the requested API.
    /// The local provider is also used for live queries before a result exists.
    pub fn compose_transform(
        &self,
        space: SvgTransformSpace,
        root_placement: LayoutTransform2D,
        mut local: impl FnMut(N, bool) -> Option<LayoutTransform2D>,
    ) -> Option<LayoutTransform2D> {
        let mut transform = if space == SvgTransformSpace::Screen {
            root_placement
        } else {
            LayoutTransform2D::IDENTITY
        };
        let last = self.nodes.len() - 1;
        for (index, &(node, establishes_viewport)) in self.nodes.iter().enumerate() {
            if space == SvgTransformSpace::NearestViewport
                && establishes_viewport
                && index > 0
                && index < last
            {
                transform = LayoutTransform2D::IDENTITY;
            }
            transform = transform.concatenate(local(node, establishes_viewport)?);
        }
        transform.is_finite().then_some(transform)
    }

    pub fn live_transform(
        &self,
        source: &impl SvgLayoutSource<NodeId = N>,
        space: SvgTransformSpace,
        outer: SvgViewport,
        root_placement: LayoutTransform2D,
        mut bounds: impl FnMut(
            N,
            &style::properties::ComputedValues,
            SvgViewport,
        ) -> Option<moli_svg::SvgGeometryBox>,
    ) -> Option<LayoutTransform2D> {
        let root = self.root();
        let mut viewport = outer;
        self.compose_transform(space, root_placement, |node, establishes_viewport| {
            if node == root {
                let (content, mapping) = svg_viewport_mapping(source, node, outer)?;
                viewport = content;
                return Some(mapping);
            }
            let style = source.svg_computed_values(node)?;
            if style.clone_display().is_none() {
                return None;
            }
            let (content, mapping) = if establishes_viewport {
                let (content, mapping, _) = svg_nested_viewport(source, node, viewport)?;
                (content, mapping)
            } else {
                (viewport, LayoutTransform2D::IDENTITY)
            };
            let local = resolve_svg_transform(&style, viewport, || bounds(node, &style, content))?;
            viewport = content;
            Some(local.concatenate(mapping))
        })
    }
}
