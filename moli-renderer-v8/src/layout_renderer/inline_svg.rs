// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Freeze typed used values for one NativeDom SVG viewport. Geometry and paint
// project the same immutable input without consulting the live DOM again.

use std::{cell::RefCell, collections::HashSet, sync::Arc};

use moli_layout::{
    DocumentLayoutServices, InlineSvgInput, LayoutImageResource, LayoutQuad, LayoutRect,
    LayoutSize, LayoutTransform2D, PaintBlendMode, PaintColor, PaintFillRule, ReplacedMetrics,
    ResolvedLayoutStyle,
    svg::{
        SvgBrush, SvgEffects, SvgMarker, SvgMask, SvgMaskScene, SvgMaskSource, SvgPattern,
        SvgSceneInput, SvgSceneNode, SvgShapeInput, SvgShapeMarkers, SvgShapeStroke, SvgViewport,
        resolve_svg_stroke, resolve_svg_transform, svg_blend_mode, svg_children_bounds,
        svg_css_filter,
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

use crate::{
    context_bootstrap::svg_runtime::{
        svg_geometry_for_viewport, svg_nested_viewport, svg_use_instance_for_native_layout,
        svg_use_viewport, svg_viewport_mapping,
    },
    document_runtime::DomHandle,
    dom::native::{Element, SvgElementRef},
    native_bridge::{PageScriptHost, element::StyleObservation},
};

use super::{
    inline_svg_clip::svg_clip,
    inline_svg_filter::svg_filter,
    inline_svg_gradient::{computed_svg_color, computed_svg_url_target, gradient_brush},
    inline_svg_html::layout_svg_foreign_object,
    inline_svg_image::svg_image_node,
    inline_svg_marker::svg_marker_layout,
    inline_svg_mask::{MaskLayout, simple_svg_mask, svg_mask_layout},
    inline_svg_pattern::{svg_pattern_layout, svg_pattern_range},
    inline_svg_text::{SvgTextPaintIntent, shape_inline_svg_text},
};

// Bound the recursive scene projection and retained SVG inputs.
const MAX_NATIVE_SVG_TREE_DEPTH: usize = 128;

pub(super) fn replaced_metrics(element: &Element) -> ReplacedMetrics {
    let metadata = moli_image::svg_image_metadata_from_root_attributes(
        element.attribute("width").map(intrinsic_size_attribute),
        element.attribute("height").map(intrinsic_size_attribute),
        element.attribute("viewBox"),
    );
    ReplacedMetrics {
        intrinsic_width: metadata.intrinsic_width,
        intrinsic_height: metadata.intrinsic_height,
        attribute_width: None,
        attribute_height: None,
        intrinsic_ratio: metadata.intrinsic_ratio,
    }
}

fn intrinsic_size_attribute(value: &str) -> &str {
    // Negative intrinsic lengths are zero, not a missing natural dimension
    // that can fall back to 300x150. Keep this in natural sizing so author CSS
    // (including min-width/height) still determines the final scene viewport.
    // Percentages have no intrinsic length and retain their existing fallback.
    if moli_svg::parse_length(value).is_some_and(|length| {
        length.value.is_finite()
            && length.value < 0.0
            && length.unit != moli_svg::SvgLengthUnit::Percentage
    }) {
        "0"
    } else {
        value
    }
}

pub(crate) type SvgGeometry = Vec<(DomHandle, Vec<(DomHandle, LayoutQuad)>)>;

#[cfg(test)]
thread_local! { static SCENE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
pub(crate) fn scene_count() -> usize {
    SCENE_COUNT.with(std::cell::Cell::get)
}

pub(crate) fn pending_svg_geometry(
    runtime: &PageScriptHost,
    tree: &moli_layout::FrozenLayoutTree<DomHandle>,
    sources: impl Iterator<Item = DomHandle>,
) -> Vec<(DomHandle, LayoutSize)> {
    if !tree.has_svg_viewports() {
        return Vec::new();
    }
    let host = runtime.dom_host();
    let dom = host.dom();
    let mut seen = HashSet::new();
    sources
        .filter_map(|source| {
            // Object quads belong to elements. Nested SVGs use the nearest
            // ancestor that acquired a measured CSS viewport of its own.
            dom.element(source)?;
            let mut node = source;
            while let Some(parent) = dom.parent_node(node) {
                let parent = host.shadow_root_host(parent).unwrap_or(parent);
                if dom
                    .element(parent)
                    .is_some_and(|element| element.is_svg_element("svg"))
                    && let Some(size) = tree.pending_svg_viewport(parent)
                {
                    return Some((parent, size));
                }
                node = parent;
            }
            None
        })
        .filter(|(root, _)| seen.insert(*root))
        .collect()
}

pub(crate) fn prepare_svg_geometry(
    runtime: &PageScriptHost,
    document: DomHandle,
    viewport: moli_layout::LayoutViewport,
    pending: Vec<(DomHandle, LayoutSize)>,
) -> SvgGeometry {
    let reads = RefCell::new(super::style_resolver::layout_style_read_scope(
        runtime, document, viewport, None,
    ));
    runtime.with_inline_svg_text_services(document, |services| {
        let text_services = services.map(RefCell::new);
        pending
            .into_iter()
            .map(|(node, size)| {
                let computed = reads.borrow_mut().read(node).computed_values();
                let objects = computed
                    .and_then(|computed| {
                        let style = ResolvedLayoutStyle::from_stylo(computed);
                        collect_input(runtime, node, &style, size, &reads, text_services.as_ref())
                    })
                    .map_or_else(Vec::new, |input| project_geometry(&input));
                (node, objects)
            })
            .collect()
    })
}

pub(super) fn collect_input(
    runtime: &PageScriptHost,
    root: DomHandle,
    root_style: &ResolvedLayoutStyle,
    viewport: LayoutSize,
    reads: &RefCell<StyleObservation<'_>>,
    text_services: Option<&RefCell<&mut DocumentLayoutServices>>,
) -> Option<InlineSvgInput<DomHandle>> {
    if viewport.width <= 0.0 || viewport.height <= 0.0 {
        return None;
    }
    let size = viewport;
    let dom = runtime.dom_host();
    let root_element = dom.svg_element(root)?;
    let computed = root_style.stylo_computed_values()?;
    let (viewport, transform) = svg_viewport_mapping(
        root_element,
        SvgViewport::new(size.width.into(), size.height.into()),
    )?;
    let mut collector = NativeSvgCollector {
        runtime,
        reads,
        text_services,
        elements: vec![root],
        retained_bytes: 0,
        resources: &[],
        context_paint: None,
    };
    let mut children = collector.children(root, viewport, 1)?;
    let clip = match computed.clone_clip_path() {
        ComputedClipPath::Url(reference) => Some(reference),
        _ => None,
    };
    let filter = svg_filter_attribute(runtime, root, computed);
    let root_mask = if let [Image::Url(reference)] = computed.get_svg().mask_image.0.as_slice()
        && {
            let target = computed_svg_url_target(
                &mut reads.borrow_mut(),
                root,
                computed,
                reference,
                LonghandId::MaskImage,
            );
            target
                .and_then(|target| dom.element(target))
                .is_some_and(|tag| tag.is_svg_element("mask"))
        } {
        let bounds = svg_children_bounds(&children).unwrap_or(moli_svg::SvgGeometryBox {
            x: 0.0,
            y: 0.0,
            width: viewport.width,
            height: viewport.height,
        });
        let mode = *computed.get_svg().mask_mode.0.first()?;
        let layout = svg_mask_layout(
            &mut reads.borrow_mut(),
            root,
            reference,
            mode,
            viewport,
            bounds,
        )?;
        Some(collector.shape_mask(&layout, 1)?)
    } else {
        None
    };
    // CSS box effects run outside this viewport. Only SVG document references
    // need the root SVG user space used by the typed scene.
    if clip.is_some() || filter.is_some() {
        let bounds = svg_children_bounds(&children)?;
        let clip = match clip {
            Some(reference) => svg_clip(
                &mut reads.borrow_mut(),
                root,
                &reference,
                viewport,
                bounds,
                text_services,
            ),
            None => None,
        };
        let filter = match filter {
            Some(reference) => {
                svg_filter(&mut reads.borrow_mut(), root, reference, viewport, bounds)
            }
            None => None,
        };
        children = vec![SvgSceneNode::Container {
            element_index: 0,
            transform: LayoutTransform2D::IDENTITY,
            clip: None,
            opacity: 1.0,
            blend: PaintBlendMode::Normal,
            effects: Some(Box::new(SvgEffects {
                clip,
                filter,
                mask: None,
            })),
            children,
        }];
    }
    Some(InlineSvgInput {
        elements: collector.elements,
        scene: SvgSceneInput {
            transform,
            clips_overflow: clips_svg_overflow(computed),
            root_mask,
            children,
        },
    })
}

struct NativeSvgCollector<'a, 'style, 'services> {
    runtime: &'a PageScriptHost,
    reads: &'a RefCell<StyleObservation<'style>>,
    text_services: Option<&'a RefCell<&'services mut DocumentLayoutServices>>,
    elements: Vec<DomHandle>,
    retained_bytes: usize,
    resources: &'a [DomHandle],
    context_paint: Option<[PaintColor; 2]>,
}

struct ShapePaintContext<'a> {
    element: DomHandle,
    computed: &'a ComputedValues,
    viewport: SvgViewport,
    geometry: &'a SvgGeometryElement,
    depth: usize,
}

impl NativeSvgCollector<'_, '_, '_> {
    fn children(
        &mut self,
        parent: DomHandle,
        viewport: SvgViewport,
        depth: usize,
    ) -> Option<Vec<SvgSceneNode>> {
        if depth >= MAX_NATIVE_SVG_TREE_DEPTH {
            return None;
        }
        let dom = self.runtime.dom_host();
        let mut children = Vec::new();
        let switch = dom
            .element(parent)
            .filter(|tag| tag.is_svg_element("switch"))
            .map(|_| {
                let identity = self
                    .runtime
                    .owner_dispatch_scope_for_node(parent)
                    .and_then(|scope| {
                        self.runtime
                            .document_resource_loader_for_dispatch_scope(scope)
                    })
                    .map(|loader| loader.request_client().effective_browser_identity());
                static DEFAULT_LANGUAGES: std::sync::LazyLock<Vec<String>> =
                    std::sync::LazyLock::new(|| {
                        moli_browser_profile::parse_accept_language(
                            moli_browser_profile::DEFAULT_ACCEPT_LANGUAGE,
                        )
                    });
                let languages = identity
                    .as_ref()
                    .map_or(DEFAULT_LANGUAGES.as_slice(), |profile| profile.languages());
                dom.child_handles(parent).find(|&node| {
                    dom.element(node)
                        .is_some_and(|tag| svg_switch_accepts(tag, languages))
                })
            });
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
            let Some(computed) = self.reads.borrow_mut().svg_computed_values(child) else {
                continue;
            };
            if computed.clone_display().is_none() {
                continue;
            }
            let element_index = self.elements.len();
            let before = self.retained_bytes;
            self.retained_bytes = self
                .retained_bytes
                .saturating_add(size_of::<DomHandle>() + size_of::<SvgSceneNode>());
            self.elements.push(child);
            let Some(node) = self.child(element, &computed, viewport, depth, element_index) else {
                // A node without a usable scene must not suppress independent
                // graphics in the same viewport or leave source-index holes.
                self.elements.truncate(element_index);
                self.retained_bytes = before;
                continue;
            };
            if self.retained_bytes > moli_image::MAX_ENCODED_SVG_BYTES {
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
            let node = layout_svg_foreign_object(
                self.reads,
                child,
                computed,
                viewport,
                &mut self.text_services?.borrow_mut(),
                element_index,
                &mut self.elements,
            )?;
            if let SvgSceneNode::Embedded { content, .. } = &node {
                self.retained_bytes = self.retained_bytes.saturating_add(content.retained_bytes());
            }
            node
        } else if descriptor.kind == Image {
            let node = svg_image_node(self.runtime, child, computed, viewport, element_index)?;
            if let SvgSceneNode::Embedded { content, .. } = &node {
                self.retained_bytes = self.retained_bytes.saturating_add(content.retained_bytes());
            }
            node
        } else if descriptor.kind == Text {
            let text = shape_inline_svg_text(
                &mut self.reads.borrow_mut(),
                child,
                computed,
                viewport,
                &mut self.text_services?.borrow_mut(),
                SvgTextPaintIntent::Paint,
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
            let fill = if let Some(paint) = text.fill_server {
                let bounds = text.layout.bounds();
                let geometry = SvgGeometryElement::Rect {
                    x: bounds.x.into(),
                    y: bounds.y.into(),
                    width: bounds.width.into(),
                    height: bounds.height.into(),
                    rx: 0.0,
                    ry: 0.0,
                };
                let context = ShapePaintContext {
                    element: child,
                    computed,
                    viewport,
                    geometry: &geometry,
                    depth,
                };
                Some(self.shape_brush(&context, paint, LonghandId::Fill, 1.0, 0.0)?)
            } else {
                None
            };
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
                .saturating_add(spans.len() * size_of::<(DomHandle, usize, LayoutRect)>());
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
                fill,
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
                    svg_nested_viewport(self.runtime, element, viewport)?;
                (
                    child_viewport,
                    mapping,
                    clips_svg_overflow(computed).then_some(rect),
                )
            } else {
                (viewport, LayoutTransform2D::IDENTITY, None)
            };
            let children = self.children(child, child_viewport, depth + 1)?;
            let local =
                resolve_svg_transform(computed, viewport, || svg_children_bounds(&children))?;
            let effects = self.effects(child, computed, child_viewport, depth, || {
                svg_children_bounds(&children)
            })?;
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
        element: DomHandle,
        style: &ComputedValues,
        viewport: SvgViewport,
        depth: usize,
        element_index: usize,
    ) -> Option<SvgSceneNode> {
        let dom = self.runtime.dom_host();
        let local = resolve_svg_transform(style, viewport, || None)?;
        if dom.svg_use_instance(element).is_none() {
            return Some(SvgSceneNode::Container {
                element_index,
                transform: local,
                clip: None,
                opacity: style.clone_opacity(),
                blend: svg_blend_mode(style),
                effects: None,
                children: Vec::new(),
            });
        }
        let (root, target) = svg_use_instance_for_native_layout(self.runtime, element)?;
        let target_element = dom.svg_element(target)?;
        let (viewport, mapping, clip) = svg_use_viewport(style, target_element, viewport)?;
        let (children, clip) = if let Some(rect) = clip {
            let style = self.reads.borrow_mut().svg_computed_values(target)?;
            if style.clone_display().is_none() {
                (Vec::new(), None)
            } else {
                let mut children = self.children(target, viewport, depth)?;
                let clip = clips_svg_overflow(&style).then_some((rect, local));
                let effects = self.effects(target, &style, viewport, depth, || {
                    svg_children_bounds(&children)
                })?;
                let blend = svg_blend_mode(&style);
                let opacity = style.clone_opacity();
                if opacity != 1.0 || blend != PaintBlendMode::Normal || effects.is_some() {
                    let target_index = self.elements.len();
                    self.elements.push(target);
                    self.retained_bytes = self
                        .retained_bytes
                        .saturating_add(size_of::<DomHandle>() + size_of::<SvgSceneNode>())
                        .saturating_add(effects.as_deref().map_or(0, SvgEffects::retained_bytes));
                    children = vec![SvgSceneNode::Container {
                        element_index: target_index,
                        transform: LayoutTransform2D::IDENTITY,
                        clip: None,
                        opacity,
                        blend,
                        effects,
                        children,
                    }];
                }
                (children, clip)
            }
        } else {
            (self.children(root, viewport, depth)?, None)
        };
        Some(SvgSceneNode::Container {
            element_index,
            transform: local.concatenate(mapping),
            clip,
            opacity: style.clone_opacity(),
            blend: svg_blend_mode(style),
            effects: None,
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
        let geometry =
            svg_geometry_for_viewport(self.runtime, element.handle(), Some(computed), viewport)?;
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
        Some(SvgShapeInput {
            element_index,
            effects,
            geometry,
            transform,
            fill,
            fill_rule,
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
            let mut reads = self.reads.borrow_mut();
            let Some(target) = computed_svg_url_target(
                &mut reads,
                context.element,
                context.computed,
                &reference,
                property,
            ) else {
                continue;
            };
            let Some(layout) =
                svg_marker_layout(&mut reads, target, context.viewport, context.computed)
            else {
                continue;
            };
            drop(reads);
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

    fn has_svg_effects(&self, element: DomHandle, computed: &ComputedValues) -> bool {
        !matches!(computed.clone_clip_path(), ComputedClipPath::None)
            || has_mask(computed)
            || !computed.clone_filter().0.is_empty()
            || svg_filter_attribute(self.runtime, element, computed).is_some()
    }

    fn effects(
        &self,
        element: DomHandle,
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
        let clip = match computed.clone_clip_path() {
            ComputedClipPath::None => None,
            ComputedClipPath::Url(reference) => svg_clip(
                &mut self.reads.borrow_mut(),
                element,
                &reference,
                viewport,
                bounds,
                self.text_services,
            ),
            _ => None,
        };
        // Stylo's Servo filter type currently excludes URLs. Presentation
        // attributes can still supply an SVG reference when CSS does not
        // provide the property.
        let filter = match svg_filter_attribute(self.runtime, element, computed) {
            Some(reference) => svg_filter(
                &mut self.reads.borrow_mut(),
                element,
                reference,
                viewport,
                bounds,
            ),
            None => svg_css_filter(computed, viewport, bounds),
        };
        let mask = if has_mask(computed) {
            let [Image::Url(reference)] = computed.get_svg().mask_image.0.as_slice() else {
                return None;
            };
            let mode = computed.get_svg().mask_mode.0.first()?;
            let layout = svg_mask_layout(
                &mut self.reads.borrow_mut(),
                element,
                reference,
                *mode,
                viewport,
                bounds,
            )?;
            Some(self.shape_mask(&layout, depth)?)
        } else {
            None
        };
        Some(
            (clip.is_some() || filter.is_some() || mask.is_some())
                .then(|| Box::new(SvgEffects { clip, filter, mask })),
        )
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
        let dom = self.runtime.dom_host();
        let paint_kind = paint.kind;
        match paint_kind {
            SVGPaintKind::Color(color) => Some(SvgBrush::Solid(computed_svg_color(
                context.computed,
                color,
                opacity,
            ))),
            SVGPaintKind::PaintServer(reference) => {
                let target = computed_svg_url_target(
                    &mut self.reads.borrow_mut(),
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
                                &mut self.reads.borrow_mut(),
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
        if let Some(mask) = simple_svg_mask(&mut self.reads.borrow_mut(), layout) {
            return Some(mask);
        }
        let children = self.resource_children(layout.source, layout.viewport, depth)?;
        let scene = SvgSceneInput {
            transform: layout.transform,
            clips_overflow: false,
            root_mask: None,
            children,
        };
        let scene = SvgMaskScene::from_input(
            scene,
            LayoutSize::new(layout.region.width, layout.region.height),
            layout.filter,
        )?;
        Some(SvgMask {
            region: layout.region,
            source: SvgMaskSource::Scene(Arc::new(scene)),
        })
    }

    fn pattern_brush(
        &self,
        target: DomHandle,
        context: &ShapePaintContext<'_>,
        opacity: f32,
        coverage_outset: f32,
    ) -> Option<SvgBrush> {
        let bounds = moli_svg::bounding_box_for_element(context.geometry)?;
        let pattern = svg_pattern_layout(
            &mut self.reads.borrow_mut(),
            target,
            context.viewport,
            bounds,
        )?;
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
        target: DomHandle,
        viewport: SvgViewport,
        depth: usize,
    ) -> Option<Vec<SvgSceneNode>> {
        self.resource_children_with_paint(target, viewport, depth, self.context_paint)
    }

    fn resource_children_with_paint(
        &self,
        target: DomHandle,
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
            runtime: self.runtime,
            reads: self.reads,
            text_services: self.text_services,
            elements: Vec::new(),
            retained_bytes: 0,
            resources: &resources,
            context_paint,
        };
        content.children(target, viewport, depth + 1)
    }
}

pub(super) fn clips_svg_overflow(style: &ComputedValues) -> bool {
    use style::properties::generated::longhands::overflow_x::computed_value::T as Overflow;
    style.clone_overflow_x() != Overflow::Visible || style.clone_overflow_y() != Overflow::Visible
}

pub(super) fn svg_filter_attribute<'a>(
    runtime: &'a PageScriptHost,
    handle: DomHandle,
    computed: &ComputedValues,
) -> Option<&'a str> {
    runtime
        .dom_host()
        .element(handle)?
        .attribute_ns("", "filter")
        .filter(|value| !value.trim().eq_ignore_ascii_case("none"))
        .filter(|_| {
            !runtime.computed_style_overrides_presentation_attribute(computed, LonghandId::Filter)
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

pub(crate) fn project_geometry(input: &InlineSvgInput<DomHandle>) -> Vec<(DomHandle, LayoutQuad)> {
    #[cfg(test)]
    SCENE_COUNT.with(|count| count.set(count.get() + 1));
    object_quads(input, input.scene.project(None, true).1)
}

fn object_quads(
    input: &InlineSvgInput<DomHandle>,
    objects: Vec<(usize, LayoutQuad)>,
) -> Vec<(DomHandle, LayoutQuad)> {
    objects
        .into_iter()
        .filter_map(|(index, bounds)| {
            if index == 0 {
                return None;
            }
            Some((*input.elements.get(index)?, bounds))
        })
        .collect()
}

pub(super) fn project_paint(
    input: &InlineSvgInput<DomHandle>,
    viewport: LayoutSize,
    collect_geometry: bool,
) -> Option<(LayoutImageResource, Vec<(DomHandle, LayoutQuad)>)> {
    #[cfg(test)]
    SCENE_COUNT.with(|count| count.set(count.get() + 1));
    let (paint, objects) = input.scene.project(Some(viewport), collect_geometry);
    Some((
        LayoutImageResource {
            intrinsic_width: viewport.width,
            intrinsic_height: viewport.height,
            pixels: None,
            svg: None,
            svg_scene: Some(Arc::new(paint?)),
        },
        object_quads(input, objects),
    ))
}

#[cfg(feature = "devtools")]
pub(crate) fn prepare_svg_paint(
    runtime: &PageScriptHost,
    source_root: DomHandle,
    document_viewport: moli_layout::LayoutViewport,
    node: DomHandle,
    style: &ResolvedLayoutStyle,
    viewport: LayoutSize,
    collect_geometry: bool,
) -> Option<(LayoutImageResource, Vec<(DomHandle, LayoutQuad)>)> {
    let document = runtime.layout_document_for_source(source_root)?;
    let reads = RefCell::new(super::style_resolver::layout_style_read_scope(
        runtime,
        document,
        document_viewport,
        None,
    ));
    runtime.with_inline_svg_text_services(document, |services| {
        let text_services = services.map(RefCell::new);
        let input = collect_input(
            runtime,
            node,
            style,
            viewport,
            &reads,
            text_services.as_ref(),
        )?;
        project_paint(&input, viewport, collect_geometry)
    })
}
