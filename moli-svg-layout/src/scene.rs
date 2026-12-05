// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Freeze typed used values for one NativeDom SVG viewport. Geometry and paint
// project the same immutable input without consulting the live DOM again.

use std::{
    cell::{OnceCell, RefCell},
    sync::Arc,
};

use moli_layout::{
    DocumentLayoutServices, InlineSvgEmbeddedLayout, InlineSvgInput, LayoutRect, LayoutSize,
    LayoutTransform2D, PaintBlendMode, PaintColor, PaintFillRule,
    svg::{
        SvgBrush, SvgEffects, SvgHitTarget, SvgMarker, SvgMask, SvgMaskScene, SvgMaskSource,
        SvgPattern, SvgSceneInput, SvgSceneNode, SvgShapeInput, SvgShapeMarkers, SvgShapeStroke,
        SvgViewport, resolve_svg_image_transform, resolve_svg_stroke, resolve_svg_transform,
        svg_blend_mode, svg_children_bounds, svg_css_filter,
    },
};
use moli_svg::{
    SvgCapabilities, SvgElementKind, SvgGeometryElement, SvgMarkerVertexKind, marker_vertices,
};
use style::properties::{ComputedValues, LonghandId};
use style::values::{
    computed::{
        Image, SVGPaint, SVGPaintKind, VectorEffect, basic_shape::ClipPath as ComputedClipPath,
    },
    generics::svg::SVGPaintFallback,
};

use moli_dom::native::{Element, NativeNodeId, SvgElementRef};

use crate::{
    SvgLayoutSource,
    clip::svg_clip,
    filter::svg_filter,
    geometry::{
        svg_geometry_for_viewport, svg_nested_viewport, svg_use_instance_for_native_layout,
        svg_use_placement, svg_viewport_mapping,
    },
    gradient::{computed_svg_color, computed_svg_url_target, gradient_brush},
    image::svg_image_node,
    marker::svg_marker_layout,
    mask::{MaskLayout, simple_svg_mask, svg_mask_layout},
    pattern::{svg_pattern_layout, svg_pattern_range},
    text::{SvgTextIntent, shape_inline_svg_text},
};

const MAX_SVG_SCENE_BYTES: usize = 16 * 1024 * 1024;

pub fn collect_svg_input(
    reads: &dyn SvgLayoutSource<'_>,
    root: NativeNodeId,
    computed: &ComputedValues,
    viewport: LayoutSize,
    text_services: Option<&RefCell<&mut DocumentLayoutServices>>,
) -> Option<InlineSvgInput<NativeNodeId>> {
    collect_svg_root(
        reads,
        root,
        computed,
        viewport,
        text_services,
        RootSvg::Inline,
    )
}

pub(crate) fn collect_svg_image_scene(
    reads: &dyn SvgLayoutSource<'_>,
    root: NativeNodeId,
    computed: &ComputedValues,
    viewport: LayoutSize,
    text_services: Option<&RefCell<&mut DocumentLayoutServices>>,
) -> Option<SvgSceneInput> {
    Some(
        collect_svg_root(
            reads,
            root,
            computed,
            viewport,
            text_services,
            RootSvg::Image,
        )?
        .scene,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RootSvg {
    Inline,
    Image,
}

fn collect_svg_root(
    reads: &dyn SvgLayoutSource<'_>,
    root: NativeNodeId,
    computed: &ComputedValues,
    size: LayoutSize,
    text_services: Option<&RefCell<&mut DocumentLayoutServices>>,
    kind: RootSvg,
) -> Option<InlineSvgInput<NativeNodeId>> {
    if size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    let dom = reads.dom_host();
    let root_element = dom.svg_element(root)?;
    let image = kind == RootSvg::Image;
    if image && computed.clone_display().is_none() {
        return Some(InlineSvgInput {
            elements: vec![root],
            embedded: Vec::new(),
            hit_targets: Box::default(),
            depends_on_document: false,
            scene: SvgSceneInput {
                transform: LayoutTransform2D::IDENTITY,
                clips_overflow: true,
                root_mask: None,
                children: Vec::new(),
            },
        });
    }
    let (viewport, mapping) = svg_viewport_mapping(
        root_element,
        SvgViewport::new(size.width.into(), size.height.into()),
    )?;
    let mut collector = NativeSvgCollector {
        reads,
        text_services,
        elements: vec![root],
        embedded: Vec::new(),
        collect_hit_targets: !image,
        retained_bytes: 0,
        resources: &[],
        context_paint: None,
    };
    let mut children = collector.children(root, viewport, 1)?;
    let bounds = OnceCell::new();
    let bounds = || *bounds.get_or_init(|| svg_children_bounds(&children));
    let root_mask = if let [Image::Url(reference)] = computed.get_svg().mask_image.0.as_slice()
        && {
            let target =
                computed_svg_url_target(reads, root, computed, reference, LonghandId::MaskImage);
            target
                .and_then(|target| dom.element(target))
                .is_some_and(|tag| tag.is_svg_element("mask"))
        } {
        let bounds = bounds().unwrap_or(moli_svg::SvgGeometryBox {
            x: 0.0,
            y: 0.0,
            width: viewport.width,
            height: viewport.height,
        });
        let mode = *computed.get_svg().mask_mode.0.first()?;
        let layout = svg_mask_layout(reads, root, reference, mode, viewport, bounds)?;
        Some(collector.shape_mask(&layout, 1)?)
    } else {
        None
    };
    // The inline SVG box applies CSS filters, opacity and transforms.
    // An image viewport owns those effects along with its SVG references.
    let effects = if matches!(computed.clone_clip_path(), ComputedClipPath::Url(_))
        || svg_filter_attribute(reads, root, computed).is_some()
        || (image && !computed.clone_filter().0.is_empty())
    {
        let effects = collector.clip_and_filter(root, computed, viewport, bounds()?, image);
        (effects.clip.is_some() || effects.filter.is_some()).then(|| Box::new(effects))
    } else {
        None
    };
    let opacity = if image { computed.clone_opacity() } else { 1.0 };
    if effects.is_some() || opacity < 1.0 {
        children = vec![SvgSceneNode::Container {
            element_index: 0,
            transform: LayoutTransform2D::IDENTITY,
            clip: None,
            opacity,
            blend: PaintBlendMode::Normal,
            effects,
            children,
        }];
    }
    let transform = if image {
        resolve_svg_image_transform(computed, size)
            .unwrap_or(LayoutTransform2D::IDENTITY)
            .concatenate(mapping)
    } else {
        mapping
    };
    let hit_targets = if image {
        Box::default()
    } else {
        collector
            .elements
            .iter()
            .map(|&element| {
                dom.svg_element(element)?;
                let style = reads.svg_computed_values(element)?;
                let mut source = element;
                while dom.svg_use_source_for_node(source).is_some() {
                    source = dom.shadow_root_host(dom.containing_shadow_root(source)?)?;
                }
                Some(SvgHitTarget::from_style(source, &style))
            })
            .collect()
    };
    Some(InlineSvgInput {
        elements: collector.elements,
        embedded: collector.embedded,
        hit_targets,
        depends_on_document: false,
        scene: SvgSceneInput {
            transform,
            clips_overflow: image || clips_svg_overflow(computed),
            root_mask,
            children,
        },
    })
}

struct NativeSvgCollector<'a, 'dom, 'services> {
    reads: &'a dyn SvgLayoutSource<'dom>,
    text_services: Option<&'a RefCell<&'services mut DocumentLayoutServices>>,
    elements: Vec<NativeNodeId>,
    embedded: Vec<InlineSvgEmbeddedLayout<NativeNodeId>>,
    collect_hit_targets: bool,
    retained_bytes: usize,
    resources: &'a [NativeNodeId],
    context_paint: Option<[PaintColor; 2]>,
}

struct ShapePaintContext<'a> {
    element: NativeNodeId,
    computed: &'a ComputedValues,
    viewport: SvgViewport,
    geometry: &'a SvgGeometryElement,
    depth: usize,
}

impl NativeSvgCollector<'_, '_, '_> {
    fn children(
        &mut self,
        parent: NativeNodeId,
        viewport: SvgViewport,
        depth: usize,
    ) -> Option<Vec<SvgSceneNode>> {
        if depth >= self.reads.max_tree_depth() {
            return None;
        }
        let dom = self.reads.dom_host();
        let mut children = Vec::new();
        let switch = dom
            .element(parent)
            .filter(|tag| tag.is_svg_element("switch"))
            .map(|_| svg_switch_child(self.reads, parent));
        for child in dom.child_handles(parent) {
            if switch.is_some_and(|selected| selected != Some(child)) {
                continue;
            }
            if !dom.node(child)?.is_element() {
                continue;
            }
            let Some(element) = dom.svg_element(child) else {
                continue;
            };
            let descriptor = element.descriptor();
            use SvgElementKind::*;
            if !descriptor.capabilities.contains(SvgCapabilities::GRAPHICS)
                || matches!(descriptor.kind, Defs | Symbol | Tspan | TextPath)
            {
                continue;
            }
            let Some(computed) = self.reads.svg_computed_values(child) else {
                continue;
            };
            if computed.clone_display().is_none() {
                continue;
            }
            let element_index = self.elements.len();
            let before = self.retained_bytes;
            self.retained_bytes = self
                .retained_bytes
                .saturating_add(size_of::<NativeNodeId>() + size_of::<SvgSceneNode>());
            self.elements.push(child);
            let Some(node) = self.child(element, &computed, viewport, depth, element_index) else {
                // A node without a usable scene must not suppress independent
                // graphics in the same viewport or leave source-index holes.
                self.elements.truncate(element_index);
                while self
                    .embedded
                    .last()
                    .is_some_and(|layout| layout.element_index() >= element_index)
                {
                    self.embedded.pop();
                }
                self.retained_bytes = before;
                continue;
            };
            if self.retained_bytes > MAX_SVG_SCENE_BYTES {
                return None;
            }
            children.push(node);
        }
        Some(children)
    }

    fn child(
        &mut self,
        element: SvgElementRef<'_>,
        computed: &style::servo_arc::Arc<ComputedValues>,
        viewport: SvgViewport,
        depth: usize,
        element_index: usize,
    ) -> Option<SvgSceneNode> {
        use SvgElementKind::*;
        let child = element.handle();
        let descriptor = element.descriptor();
        let is_geometry = descriptor.capabilities.contains(SvgCapabilities::GEOMETRY);
        let node = if is_geometry {
            let shape = self.shape(element, computed, viewport, element_index, depth)?;
            self.retained_bytes = self.retained_bytes.saturating_add(shape.retained_bytes());
            SvgSceneNode::Shape(shape)
        } else if descriptor.kind == ForeignObject {
            let first_descendant = self.elements.len();
            let layout = self.reads.foreign_object(
                child,
                computed,
                viewport,
                &mut self.text_services?.borrow_mut(),
                element_index,
                &mut self.elements,
            )?;
            let node = layout.node;
            if let Some(tree) = layout.subtree {
                let embedded = InlineSvgEmbeddedLayout::new(
                    element_index,
                    first_descendant..self.elements.len(),
                    tree,
                );
                self.retained_bytes = self
                    .retained_bytes
                    .saturating_add(embedded.retention_metrics().estimated_geometry_bytes);
                self.embedded.push(embedded);
            }
            if let SvgSceneNode::Embedded { content, .. } = &node {
                self.retained_bytes = self.retained_bytes.saturating_add(content.retained_bytes());
            }
            node
        } else if descriptor.kind == Image {
            let node = svg_image_node(self.reads, child, computed, viewport, element_index)?;
            if let SvgSceneNode::Embedded { content, .. } = &node {
                self.retained_bytes = self.retained_bytes.saturating_add(content.retained_bytes());
            }
            node
        } else if descriptor.kind == Text {
            let text = shape_inline_svg_text(
                self.reads,
                child,
                computed,
                viewport,
                &mut self.text_services?.borrow_mut(),
                SvgTextIntent::Paint,
            )?;
            let transform = resolve_svg_transform(computed, viewport, || {
                let bounds = text.layout.bounds();
                Some(moli_svg::SvgGeometryBox {
                    x: bounds.x.into(),
                    y: bounds.y.into(),
                    width: bounds.width.into(),
                    height: bounds.height.into(),
                })
            })?;
            let stroke_outset = text.layout.stroke_outset();
            let brushes: Arc<[_]> = text
                .paint_servers
                .into_iter()
                .map(|server| {
                    let Some(style) = self.reads.svg_computed_values(server.owner) else {
                        return SvgBrush::Solid(PaintColor::TRANSPARENT);
                    };
                    let bounds = if server.owner == child {
                        text.layout.bounds()
                    } else {
                        text.layout
                            .metrics_for_range(server.range)
                            .map_or_else(LayoutRect::default, |(bounds, _)| bounds)
                    };
                    let geometry = SvgGeometryElement::Rect {
                        x: bounds.x.into(),
                        y: bounds.y.into(),
                        width: bounds.width.into(),
                        height: bounds.height.into(),
                        rx: 0.0,
                        ry: 0.0,
                    };
                    let context = ShapePaintContext {
                        element: server.owner,
                        computed: &style,
                        viewport,
                        geometry: &geometry,
                        depth,
                    };
                    self.shape_brush(&context, server.paint, server.property, 1.0, stroke_outset)
                        .unwrap_or(SvgBrush::Solid(PaintColor::TRANSPARENT))
                })
                .collect();
            let mut spans = Vec::new();
            for (handle, range) in text.ranges {
                if let Some((bounds, _)) = text.layout.metrics_for_range(range) {
                    let index = self.elements.len();
                    self.elements.push(handle);
                    spans.push((index, bounds));
                }
            }
            self.retained_bytes = self
                .retained_bytes
                .saturating_add(text.layout.retained_bytes())
                .saturating_add(spans.len() * size_of::<(NativeNodeId, usize, LayoutRect)>());
            let effects = self.effects(child, computed, viewport, depth, || {
                let bounds = text.layout.bounds();
                Some(moli_svg::SvgGeometryBox {
                    x: bounds.x.into(),
                    y: bounds.y.into(),
                    width: bounds.width.into(),
                    height: bounds.height.into(),
                })
            })?;
            self.retained_bytes = self
                .retained_bytes
                .saturating_add(effects.as_deref().map_or(0, SvgEffects::retained_bytes));
            SvgSceneNode::Text {
                element_index,
                transform,
                text: text.layout,
                brushes,
                spans: spans.into_boxed_slice(),
                opacity: computed.clone_opacity(),
                blend: svg_blend_mode(computed),
                effects,
            }
        } else if descriptor.kind == Use {
            self.use_instance(child, computed, viewport, depth + 1, element_index)?
        } else if matches!(descriptor.kind, Svg | G | A | Switch) {
            let (child_viewport, mapping, clip) = if descriptor.kind == Svg {
                let (child_viewport, mapping, rect) =
                    svg_nested_viewport(element, viewport, |unit| {
                        self.reads.length_context(child, unit)
                    })?;
                (
                    child_viewport,
                    mapping,
                    clips_svg_overflow(computed).then_some(rect),
                )
            } else {
                (viewport, LayoutTransform2D::IDENTITY, None)
            };
            let children = self.children(child, child_viewport, depth + 1)?;
            let bounds = OnceCell::new();
            let bounds = || *bounds.get_or_init(|| svg_children_bounds(&children));
            let local = resolve_svg_transform(computed, viewport, bounds)?;
            let effects = self.effects(child, computed, child_viewport, depth, bounds)?;
            self.retained_bytes = self
                .retained_bytes
                .saturating_add(effects.as_deref().map_or(0, SvgEffects::retained_bytes));
            SvgSceneNode::Container {
                element_index,
                transform: local.concatenate(mapping),
                clip: clip.map(|rect| (rect, local)),
                opacity: computed.clone_opacity(),
                blend: svg_blend_mode(computed),
                effects,
                children,
            }
        } else {
            return None;
        };
        Some(node)
    }

    fn use_instance(
        &mut self,
        element: NativeNodeId,
        style: &ComputedValues,
        viewport: SvgViewport,
        depth: usize,
        element_index: usize,
    ) -> Option<SvgSceneNode> {
        let dom = self.reads.dom_host();
        if dom.svg_use_instance(element).is_none() {
            return Some(SvgSceneNode::Container {
                element_index,
                transform: resolve_svg_transform(style, viewport, || None)?,
                clip: None,
                opacity: style.clone_opacity(),
                blend: svg_blend_mode(style),
                effects: None,
                children: Vec::new(),
            });
        }
        let (root, target) = svg_use_instance_for_native_layout(dom, element)?;
        let target_element = dom.svg_element(target)?;
        let placement = svg_use_placement(style, target_element, viewport)?;
        let (children, clip) = if let Some(rect) = placement.clip {
            let style = self.reads.svg_computed_values(target)?;
            if style.clone_display().is_none() {
                (Vec::new(), None)
            } else {
                let children = self.children(target, placement.viewport, depth)?;
                let clip = clips_svg_overflow(&style).then_some(rect);
                let effects = self.effects(target, &style, placement.viewport, depth, || {
                    svg_children_bounds(&children)
                })?;
                let target_index = self.elements.len();
                self.elements.push(target);
                self.retained_bytes = self
                    .retained_bytes
                    .saturating_add(size_of::<NativeNodeId>() + size_of::<SvgSceneNode>())
                    .saturating_add(effects.as_deref().map_or(0, SvgEffects::retained_bytes));
                (
                    vec![SvgSceneNode::Container {
                        element_index: target_index,
                        transform: placement.view_box,
                        clip: None,
                        opacity: style.clone_opacity(),
                        blend: svg_blend_mode(&style),
                        effects,
                        children,
                    }],
                    clip,
                )
            }
        } else {
            (self.children(root, placement.viewport, depth)?, None)
        };
        let bounds = OnceCell::new();
        let bounds = || *bounds.get_or_init(|| svg_children_bounds(&children));
        let local = resolve_svg_transform(style, viewport, bounds)?;
        let transform = local.concatenate(placement.translation);
        // The use element's x/y establish its effects' user space. A
        // referenced viewport's viewBox maps only the instance content.
        let effects = self.effects(element, style, viewport, depth, bounds)?;
        self.retained_bytes = self
            .retained_bytes
            .saturating_add(effects.as_deref().map_or(0, SvgEffects::retained_bytes));
        Some(SvgSceneNode::Container {
            element_index,
            transform,
            clip: clip.map(|rect| (rect, transform)),
            opacity: style.clone_opacity(),
            blend: svg_blend_mode(style),
            effects,
            children,
        })
    }

    fn shape(
        &self,
        element: SvgElementRef<'_>,
        computed: &ComputedValues,
        viewport: SvgViewport,
        element_index: usize,
        depth: usize,
    ) -> Option<SvgShapeInput> {
        use style::properties::generated::longhands::visibility::computed_value::T as Visibility;
        use style::values::{
            computed::{FillRule, SVGOpacity},
            specified::svg::PaintOrder,
        };

        let visible = computed.clone_visibility() == Visibility::Visible;
        let opacity = computed.clone_opacity();
        let fill_rule = match computed.clone_fill_rule() {
            FillRule::Nonzero => PaintFillRule::NonZero,
            FillRule::Evenodd => PaintFillRule::EvenOdd,
        };
        let geometry = svg_geometry_for_viewport(element, Some(computed), viewport, |unit| {
            self.reads.length_context(element.handle(), unit)
        })?;
        if matches!(&geometry, moli_svg::SvgGeometryElement::Polyline { points, .. } if points.is_empty())
            && element
                .raw_attribute(moli_svg::SvgPropertyId::Points)
                .is_some_and(|value| !value.trim().is_empty())
        {
            return None;
        }
        let resolve_opacity = |component| match component {
            SVGOpacity::Opacity(component) => Some(if visible { component } else { 0.0 }),
            _ => None,
        };
        let paint_context = ShapePaintContext {
            element: element.handle(),
            computed,
            viewport,
            geometry: &geometry,
            depth,
        };
        let fill = self.shape_brush(
            &paint_context,
            computed.clone_fill(),
            LonghandId::Fill,
            resolve_opacity(computed.clone_fill_opacity())?,
            0.0,
        )?;
        let non_scaling = computed
            .clone_vector_effect()
            .contains(VectorEffect::NON_SCALING_STROKE);
        let stroke_paint = computed.clone_stroke();
        let stroke_opacity = resolve_opacity(computed.clone_stroke_opacity())?;
        let transform = resolve_svg_transform(computed, viewport, || {
            moli_svg::bounding_box_for_element(&geometry)
        })?;
        let stroke = if stroke_opacity > 0.0
            && !matches!(stroke_paint.kind, SVGPaintKind::None)
            && let Some(style) = resolve_svg_stroke(
                computed,
                viewport,
                &geometry,
                element.as_geometry()?.path_length(),
            ) {
            let coverage_outset = (style.width * 0.5 * style.miter_limit.max(1.5)) as f32;
            let brush = self.shape_brush(
                &paint_context,
                stroke_paint,
                LonghandId::Stroke,
                stroke_opacity,
                coverage_outset,
            )?;
            if non_scaling && matches!(brush, SvgBrush::Pattern(_)) {
                return None;
            }
            let paint_order = computed.clone_paint_order();
            let paint_first = (0..3)
                .map(|index| paint_order.order_at(index))
                .find(|part| matches!(part, PaintOrder::Fill | PaintOrder::Stroke))
                == Some(PaintOrder::Stroke);
            brush.is_visible().then(|| {
                Box::new(SvgShapeStroke {
                    style,
                    brush,
                    paint_first,
                    non_scaling,
                })
            })
        } else {
            None
        };
        let effects = self.effects(element.handle(), computed, viewport, depth, || {
            moli_svg::bounding_box_for_element(&geometry)
        })?;
        let markers = if visible && has_markers(computed) {
            let context_paint = [Some(&fill), stroke.as_deref().map(|stroke| &stroke.brush)].map(
                |brush| match brush {
                    Some(SvgBrush::Solid(color)) => *color,
                    _ => PaintColor::TRANSPARENT,
                },
            );
            self.markers(&paint_context, context_paint)?
        } else {
            None
        };
        let hit_stroke = if self.collect_hit_targets
            && stroke.is_none()
            && SvgHitTarget::from_style(element.handle(), computed).can_hit_stroke()
        {
            resolve_svg_stroke(
                computed,
                viewport,
                &geometry,
                element.as_geometry()?.path_length(),
            )
            .map(Box::new)
        } else {
            None
        };
        Some(SvgShapeInput {
            element_index,
            effects,
            geometry,
            transform,
            fill,
            fill_rule,
            hit_stroke,
            opacity,
            blend: svg_blend_mode(computed),
            crisp_edges: computed.clone_shape_rendering()
                == style::computed_values::shape_rendering::T::Crispedges,
            stroke,
            markers,
        })
    }

    fn markers(
        &self,
        context: &ShapePaintContext<'_>,
        context_paint: [PaintColor; 2],
    ) -> Option<Option<Arc<SvgShapeMarkers>>> {
        use style::values::generics::url::UrlOrNone;
        let path = moli_svg::geometry_path(context.geometry)?;
        let vertices = marker_vertices(&path);
        let mut definitions = Vec::new();
        for (reference, property, kind) in [
            (
                context.computed.clone_marker_start(),
                LonghandId::MarkerStart,
                SvgMarkerVertexKind::Start,
            ),
            (
                context.computed.clone_marker_mid(),
                LonghandId::MarkerMid,
                SvgMarkerVertexKind::Mid,
            ),
            (
                context.computed.clone_marker_end(),
                LonghandId::MarkerEnd,
                SvgMarkerVertexKind::End,
            ),
        ] {
            let UrlOrNone::Url(reference) = reference else {
                continue;
            };
            let reads = self.reads;
            let Some(target) = computed_svg_url_target(
                reads,
                context.element,
                context.computed,
                &reference,
                property,
            ) else {
                continue;
            };
            let Some(layout) = svg_marker_layout(reads, target, context.viewport, context.computed)
            else {
                continue;
            };
            let placements = vertices
                .iter()
                .filter(|vertex| vertex.kind == kind)
                .map(|vertex| layout.placement(vertex))
                .collect::<Vec<_>>();
            if placements.is_empty() {
                continue;
            }
            let children = self.resource_children_with_paint(
                target,
                layout.viewport,
                context.depth,
                Some(context_paint),
            )?;
            let scene = SvgSceneInput {
                transform: layout.mapping,
                clips_overflow: layout.clip,
                root_mask: None,
                children,
            };
            definitions.push(SvgMarker::from_input(scene, layout.size, placements)?);
        }
        let order = context.computed.clone_paint_order();
        use style::values::specified::svg::PaintOrder;
        let order = if order.order_at(0) == PaintOrder::Normal {
            [PaintOrder::Fill, PaintOrder::Stroke, PaintOrder::Markers]
        } else {
            [order.order_at(0), order.order_at(1), order.order_at(2)]
        };
        Some((!definitions.is_empty()).then(|| Arc::new(SvgShapeMarkers { definitions, order })))
    }

    fn has_svg_effects(&self, element: NativeNodeId, computed: &ComputedValues) -> bool {
        !matches!(computed.clone_clip_path(), ComputedClipPath::None)
            || has_mask(computed)
            || !computed.clone_filter().0.is_empty()
            || svg_filter_attribute(self.reads, element, computed).is_some()
    }

    fn effects(
        &self,
        element: NativeNodeId,
        computed: &ComputedValues,
        viewport: SvgViewport,
        depth: usize,
        bounds: impl FnOnce() -> Option<moli_svg::SvgGeometryBox>,
    ) -> Option<Option<Box<SvgEffects>>> {
        if !self.has_svg_effects(element, computed) {
            return Some(None);
        }
        let Some(bounds) = bounds() else {
            return Some(None);
        };
        let mut effects = self.clip_and_filter(element, computed, viewport, bounds, true);
        if has_mask(computed) {
            let [Image::Url(reference)] = computed.get_svg().mask_image.0.as_slice() else {
                return None;
            };
            let mode = computed.get_svg().mask_mode.0.first()?;
            let layout = svg_mask_layout(self.reads, element, reference, *mode, viewport, bounds)?;
            effects.mask = Some(self.shape_mask(&layout, depth)?);
        }
        Some(
            (effects.clip.is_some() || effects.filter.is_some() || effects.mask.is_some())
                .then(|| Box::new(effects)),
        )
    }

    fn clip_and_filter(
        &self,
        element: NativeNodeId,
        computed: &ComputedValues,
        viewport: SvgViewport,
        bounds: moli_svg::SvgGeometryBox,
        apply_css_filter: bool,
    ) -> SvgEffects {
        let clip = match computed.clone_clip_path() {
            ComputedClipPath::Url(reference) => svg_clip(
                self.reads,
                element,
                &reference,
                viewport,
                bounds,
                self.text_services,
            ),
            _ => None,
        };
        // Presentation attributes can reference an SVG filter even though
        // Stylo currently only accepts filter functions in the CSS property.
        let filter = match svg_filter_attribute(self.reads, element, computed) {
            Some(reference) => svg_filter(self.reads, element, reference, viewport, bounds),
            None if apply_css_filter => svg_css_filter(computed, viewport, bounds),
            None => None,
        };
        SvgEffects {
            clip,
            filter,
            mask: None,
        }
    }

    fn shape_brush(
        &self,
        context: &ShapePaintContext<'_>,
        paint: SVGPaint,
        property: LonghandId,
        opacity: f32,
        coverage_outset: f32,
    ) -> Option<SvgBrush> {
        if opacity <= 0.0 || matches!(paint.kind, SVGPaintKind::None) {
            return Some(SvgBrush::Solid(PaintColor::TRANSPARENT));
        }
        let dom = self.reads.dom_host();
        let paint_kind = paint.kind;
        match paint_kind {
            SVGPaintKind::Color(color) => Some(SvgBrush::Solid(computed_svg_color(
                context.computed,
                color,
                opacity,
            ))),
            SVGPaintKind::PaintServer(reference) => {
                let target = computed_svg_url_target(
                    self.reads,
                    context.element,
                    context.computed,
                    &reference,
                    property,
                );
                if let Some(target) = target.and_then(|target| dom.svg_element(target)) {
                    match target.descriptor().kind {
                        SvgElementKind::Pattern => {
                            return self.pattern_brush(
                                target.handle(),
                                context,
                                opacity,
                                coverage_outset,
                            );
                        }
                        SvgElementKind::LinearGradient | SvgElementKind::RadialGradient => {
                            return gradient_brush(
                                self.reads,
                                target.handle(),
                                context.viewport,
                                context.geometry,
                                opacity,
                            )
                            .map(SvgBrush::from_gradient);
                        }
                        _ => {}
                    }
                }
                let fallback = match paint.fallback {
                    SVGPaintFallback::Color(color) => {
                        computed_svg_color(context.computed, color, opacity)
                    }
                    SVGPaintFallback::None | SVGPaintFallback::Unset => PaintColor::TRANSPARENT,
                };
                Some(SvgBrush::Solid(fallback))
            }
            SVGPaintKind::ContextFill | SVGPaintKind::ContextStroke => {
                let mut color = self.context_paint.map_or(PaintColor::TRANSPARENT, |paint| {
                    paint[usize::from(matches!(paint_kind, SVGPaintKind::ContextStroke))]
                });
                color.alpha *= opacity;
                Some(SvgBrush::Solid(color))
            }
            SVGPaintKind::None => Some(SvgBrush::Solid(PaintColor::TRANSPARENT)),
        }
    }

    fn shape_mask(&self, layout: &MaskLayout, depth: usize) -> Option<SvgMask> {
        let children = self.resource_children(layout.source, layout.viewport, depth)?;
        if let Some(mask) = simple_svg_mask(layout, &children) {
            return Some(mask);
        }
        let scene = SvgSceneInput {
            transform: layout.transform,
            clips_overflow: false,
            root_mask: None,
            children,
        };
        let scene = SvgMaskScene::from_input(
            scene,
            LayoutSize::new(layout.region.width, layout.region.height),
            layout.filter.clone(),
        )?;
        Some(SvgMask {
            region: layout.region,
            source: SvgMaskSource::Scene(Arc::new(scene)),
        })
    }

    fn pattern_brush(
        &self,
        target: NativeNodeId,
        context: &ShapePaintContext<'_>,
        opacity: f32,
        coverage_outset: f32,
    ) -> Option<SvgBrush> {
        let bounds = moli_svg::bounding_box_for_element(context.geometry)?;
        let pattern = svg_pattern_layout(self.reads, target, context.viewport, bounds)?;
        let coverage = LayoutRect::new(
            bounds.x as f32 - coverage_outset,
            bounds.y as f32 - coverage_outset,
            bounds.width as f32 + 2.0 * coverage_outset,
            bounds.height as f32 + 2.0 * coverage_outset,
        );
        let (origin, tile_counts) = svg_pattern_range(&pattern, coverage)?;
        let children =
            self.resource_children(pattern.source, pattern.content_viewport, context.depth)?;
        let tile = SvgSceneInput {
            transform: pattern.content_to_tile,
            clips_overflow: true,
            root_mask: None,
            children,
        };
        let pattern = SvgPattern::new(
            tile,
            pattern.tile_size,
            pattern.grid_to_user_space,
            origin,
            tile_counts,
            opacity,
        )?;
        Some(SvgBrush::Pattern(Arc::new(pattern)))
    }

    fn resource_children(
        &self,
        target: NativeNodeId,
        viewport: SvgViewport,
        depth: usize,
    ) -> Option<Vec<SvgSceneNode>> {
        self.resource_children_with_paint(target, viewport, depth, self.context_paint)
    }

    fn resource_children_with_paint(
        &self,
        target: NativeNodeId,
        viewport: SvgViewport,
        depth: usize,
        context_paint: Option<[PaintColor; 2]>,
    ) -> Option<Vec<SvgSceneNode>> {
        if self.resources.contains(&target) || self.resources.len() >= 16 {
            return None;
        }
        let mut resources = self.resources.to_vec();
        resources.push(target);
        let mut content = NativeSvgCollector {
            reads: self.reads,
            text_services: self.text_services,
            elements: Vec::new(),
            embedded: Vec::new(),
            collect_hit_targets: false,
            retained_bytes: 0,
            resources: &resources,
            context_paint,
        };
        content.children(target, viewport, depth + 1)
    }
}

pub fn clips_svg_overflow(style: &ComputedValues) -> bool {
    use style::properties::generated::longhands::overflow_x::computed_value::T as Overflow;
    style.clone_overflow_x() != Overflow::Visible || style.clone_overflow_y() != Overflow::Visible
}

pub(super) fn svg_filter_attribute<'dom>(
    reads: &dyn SvgLayoutSource<'dom>,
    handle: NativeNodeId,
    computed: &ComputedValues,
) -> Option<&'dom str> {
    reads
        .dom_host()
        .element(handle)?
        .attribute_ns("", "filter")
        .filter(|value| !value.trim().eq_ignore_ascii_case("none"))
        .filter(|_| {
            !reads.computed_style_overrides_presentation_attribute(computed, LonghandId::Filter)
        })
}

pub(super) fn has_mask(style: &ComputedValues) -> bool {
    style
        .get_svg()
        .mask_image
        .0
        .iter()
        .any(|image| !matches!(image, Image::None))
}

fn has_markers(style: &ComputedValues) -> bool {
    !style.clone_marker_start().is_none()
        || !style.clone_marker_mid().is_none()
        || !style.clone_marker_end().is_none()
}

pub fn svg_switch_child(
    reads: &dyn SvgLayoutSource<'_>,
    parent: NativeNodeId,
) -> Option<NativeNodeId> {
    let dom = reads.dom_host();
    let languages = reads.languages(parent);
    dom.child_handles(parent).find(|&node| {
        dom.element(node)
            .is_some_and(|tag| svg_switch_accepts(tag, &languages))
    })
}

fn svg_switch_accepts(element: &Element, languages: &[String]) -> bool {
    if element.namespace() != "http://www.w3.org/2000/svg" {
        return false;
    }
    if ["requiredFeatures", "requiredExtensions"]
        .into_iter()
        .any(|name| {
            element
                .attribute_ns("", name)
                .is_some_and(|value| !value.trim().is_empty())
        })
    {
        return false;
    }
    element
        .attribute_ns("", "systemLanguage")
        .is_none_or(|value| {
            value.split(',').map(str::trim).any(|range| {
                !range.is_empty()
                    && languages.iter().any(|language| {
                        language.eq_ignore_ascii_case(range)
                            || language.get(..range.len()).is_some_and(|prefix| {
                                prefix.eq_ignore_ascii_case(range)
                                    && language.as_bytes().get(range.len()) == Some(&b'-')
                            })
                    })
            })
        })
}
