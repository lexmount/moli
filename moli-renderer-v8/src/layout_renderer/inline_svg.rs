// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Freeze one NativeDom SVG root at a time for geometry and paint. Roots with
// constructs that still use the image bridge freeze bounded XML and styles
// matched against the original DOM. Basic shapes freeze typed used values.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::Arc,
};

use moli_layout::{
    DocumentLayoutServices, InlineSvgInput, InlineSvgScene, LayoutImageResource, LayoutQuad,
    LayoutRect, LayoutSize, LayoutTransform2D, PaintBlendMode, PaintColor, PaintFillRule,
    ReplacedMetrics, ResolvedLayoutStyle,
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
use style::color::ColorSpace;
use style::properties::{ComputedValues, LonghandId, PropertyId};
use style::values::{
    computed::{
        Image, SVGPaint, SVGPaintKind, VectorEffect, basic_shape::ClipPath as ComputedClipPath,
    },
    generics::svg::SVGPaintFallback,
};
use style_traits::ToCss;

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

const SVG_NAMESPACE_ATTRIBUTE: &str = " xmlns=\"http://www.w3.org/2000/svg\"";
const SERIALIZED_SOURCE_FIXED_INJECTION_RESERVE: usize = 512;
// The native scene projects nested containers recursively. Deeper trees keep
// using the separately bounded markup path during migration.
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
thread_local! { static PARSE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(test)]
thread_local! { static SCENE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
pub(crate) fn parse_count() -> usize {
    PARSE_COUNT.with(std::cell::Cell::get)
}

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
                    .map_or_else(Vec::new, |input| decode_geometry(node, &input, size));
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
    if let Some(input) =
        collect_native_input(runtime, root, root_style, viewport, reads, text_services)
    {
        return Some(input);
    }
    let host = runtime.dom_host();
    // Admit the original XML, before adding any embedding information.
    let source = host
        .dom()
        .outer_html_with_limit(
            root,
            moli_image::MAX_ENCODED_SVG_BYTES
                .saturating_sub(SERIALIZED_SOURCE_FIXED_INJECTION_RESERVE),
        )
        .ok()
        .flatten()?;
    let mut source = prepare_source(source)?;
    let mut elements = Vec::new();
    let mut pending = vec![(root, None, 0)];
    let mut referenced_ids = HashSet::new();
    let mut external_uses = HashMap::new();
    while let Some((node, parent, mut depth)) = pending.pop() {
        let parent = if let Some(element) = host.node(node).and_then(|node| node.as_element()) {
            depth += 1;
            if depth > moli_image::MAX_SVG_ELEMENT_DEPTH {
                return None;
            }
            if element.is_svg_element("use")
                && let Some(href) = element.svg_href()
            {
                if let Some(id) = href.strip_prefix('#') {
                    referenced_ids.insert(id);
                } else if let Some(reference) = runtime.legacy_svg_use_reference(node) {
                    external_uses.insert(elements.len(), reference);
                }
            }
            let index = elements.len();
            elements.push((node, parent));
            Some(index)
        } else {
            parent
        };
        pending.extend(
            host.dom()
                .html_serialization_child_ids_reversed(node)
                .map(|node| (node, parent, depth)),
        );
    }
    let mut profiles = HashMap::<String, moli_image::SvgElementStyle>::new();
    let mut styles = Vec::with_capacity(elements.len());
    let mut referenced_scope = vec![false; elements.len()];
    for (index, (node, parent)) in elements.iter().copied().enumerate() {
        let element = host
            .node(node)
            .and_then(|node| node.as_element())
            .expect("serialized SVG element");
        referenced_scope[index] = index != 0
            && (parent.is_some_and(|parent| referenced_scope[parent])
                || element.is_svg_element("defs")
                || element
                    .attribute("id")
                    .is_some_and(|id| referenced_ids.contains(id)));
        if referenced_scope[index] || element.namespace() != "http://www.w3.org/2000/svg" {
            styles.push(None);
            continue;
        }
        let mut declarations = if node == root {
            let mut declarations = computed_svg_declarations(root_style);
            // The outer CSS box already owns its transform and opacity.
            append_serialized_declaration(&mut declarations, "transform", "none");
            append_serialized_declaration(&mut declarations, "opacity", "1");
            for (name, value) in [("width", viewport.width), ("height", viewport.height)] {
                append_serialized_declaration(&mut declarations, name, &format!("{value}px"));
            }
            declarations
        } else {
            let Some(computed) = reads.borrow_mut().read(node).computed_values() else {
                styles.push(None);
                continue;
            };
            let style = ResolvedLayoutStyle::from_stylo(computed);
            let mut declarations = computed_svg_declarations(&style);
            let computed = style.stylo_computed_values().expect("resolved SVG style");
            for (name, value) in [
                ("display", computed.clone_display().to_css_string()),
                ("visibility", computed.clone_visibility().to_css_string()),
                ("opacity", computed.clone_opacity().to_css_string()),
                ("text-anchor", computed.clone_text_anchor().to_css_string()),
            ] {
                append_serialized_declaration(&mut declarations, name, &value);
            }
            declarations
        };
        if let Some(profile) = profiles.get(&declarations) {
            styles.push(Some(profile.clone()));
        } else {
            let properties =
                moli_css_parse::parse_declaration_list(&declarations, Default::default())
                    .into_iter()
                    .map(|property| {
                        moli_image::SvgStyleProperty::new(property.name, &property.value)
                    })
                    .collect::<Vec<_>>();
            let profile: moli_image::SvgElementStyle = Arc::from(properties);
            profiles.insert(std::mem::take(&mut declarations), profile.clone());
            styles.push(Some(profile));
        }
    }
    let style_bytes = profiles
        .iter()
        .map(|(declarations, properties)| {
            declarations.len() + std::mem::size_of_val(properties.as_ref())
        })
        .sum();
    if !external_uses.is_empty()
        && let Some((expanded, definitions)) =
            moli_image::expand_external_svg_uses(&source, &external_uses)
    {
        source = expanded;
        styles.resize(styles.len() + definitions, None);
    }
    Some(InlineSvgInput {
        elements: elements.into_iter().map(|(node, _)| node).collect(),
        scene: InlineSvgScene::Markup {
            xml: source,
            styles,
            style_bytes,
        },
    })
}

fn collect_native_input(
    runtime: &PageScriptHost,
    root: DomHandle,
    root_style: &ResolvedLayoutStyle,
    size: LayoutSize,
    reads: &RefCell<StyleObservation<'_>>,
    text_services: Option<&RefCell<&mut DocumentLayoutServices>>,
) -> Option<InlineSvgInput<DomHandle>> {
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
            Some(reference) => Some(svg_clip(
                &mut reads.borrow_mut(),
                root,
                &reference,
                viewport,
                bounds,
                text_services,
            )?),
            None => None,
        };
        let filter = match filter {
            Some(reference) => Some(svg_filter(
                &mut reads.borrow_mut(),
                root,
                reference,
                viewport,
                bounds,
            )?),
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
        scene: InlineSvgScene::Native(SvgSceneInput {
            transform,
            clips_overflow: clips_svg_overflow(computed),
            root_mask,
            children,
        }),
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
                dom.child_handles(parent)
                    .find(|&node| dom.element(node).is_some_and(svg_switch_accepts))
            });
        for child in dom.child_handles(parent) {
            if switch.is_some_and(|selected| selected != Some(child)) {
                continue;
            }
            if !dom.node(child)?.is_element() {
                continue;
            }
            let element = dom.svg_element(child)?;
            let descriptor = element.descriptor();
            use SvgElementKind::*;
            if !descriptor.capabilities.contains(SvgCapabilities::GRAPHICS)
                || matches!(descriptor.kind, Defs | Symbol | Tspan | TextPath)
            {
                continue;
            }
            let computed = self.reads.borrow_mut().svg_computed_values(child)?;
            if computed.clone_display().is_none() {
                continue;
            }
            let is_geometry = descriptor.capabilities.contains(SvgCapabilities::GEOMETRY);
            let can_add_effects = is_geometry || matches!(descriptor.kind, G | A | Switch);
            if !native_svg_paint_style(&computed)
                || (!can_add_effects && self.has_svg_effects(child, &computed))
            {
                return None;
            }
            self.retained_bytes = self
                .retained_bytes
                .saturating_add(size_of::<DomHandle>() + size_of::<SvgSceneNode>());
            let element_index = self.elements.len();
            self.elements.push(child);
            let node = if is_geometry {
                let shape = self.shape(element, &computed, viewport, element_index, depth)?;
                self.retained_bytes = self.retained_bytes.saturating_add(shape.retained_bytes());
                SvgSceneNode::Shape(shape)
            } else if descriptor.kind == ForeignObject {
                let node = layout_svg_foreign_object(
                    self.reads,
                    child,
                    &computed,
                    viewport,
                    &mut self.text_services?.borrow_mut(),
                    element_index,
                    &mut self.elements,
                )?;
                if let SvgSceneNode::Embedded { content, .. } = &node {
                    self.retained_bytes =
                        self.retained_bytes.saturating_add(content.retained_bytes());
                }
                node
            } else if descriptor.kind == Image {
                let node = svg_image_node(self.runtime, child, &computed, viewport, element_index)?;
                if let SvgSceneNode::Embedded { content, .. } = &node {
                    self.retained_bytes =
                        self.retained_bytes.saturating_add(content.retained_bytes());
                }
                node
            } else if descriptor.kind == Text {
                let text = shape_inline_svg_text(
                    &mut self.reads.borrow_mut(),
                    child,
                    &computed,
                    viewport,
                    &mut self.text_services?.borrow_mut(),
                    SvgTextPaintIntent::Paint,
                )?;
                let transform = resolve_svg_transform(&computed, viewport, || {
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
                        computed: &computed,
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
                SvgSceneNode::Text {
                    element_index,
                    transform,
                    text: text.layout,
                    fill,
                    spans: spans.into_boxed_slice(),
                    opacity: computed.clone_opacity(),
                    blend: svg_blend_mode(&computed),
                }
            } else if descriptor.kind == Use {
                self.use_instance(child, &computed, viewport, depth + 1, element_index)?
            } else if matches!(descriptor.kind, Svg | G | A | Switch) {
                let (child_viewport, mapping, clip) = if descriptor.kind == Svg {
                    let (child_viewport, mapping, rect) =
                        svg_nested_viewport(self.runtime, element, viewport)?;
                    (
                        child_viewport,
                        mapping,
                        clips_svg_overflow(&computed).then_some(rect),
                    )
                } else {
                    (viewport, LayoutTransform2D::IDENTITY, None)
                };
                let children = self.children(child, child_viewport, depth + 1)?;
                let local =
                    resolve_svg_transform(&computed, viewport, || svg_children_bounds(&children))?;
                let effects = self.effects(child, &computed, viewport, depth, || {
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
                    blend: svg_blend_mode(&computed),
                    effects,
                    children,
                }
            } else {
                return None;
            };
            if self.retained_bytes > moli_image::MAX_ENCODED_SVG_BYTES {
                return None;
            }
            children.push(node);
        }
        Some(children)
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
            if !native_svg_paint_style(&style)
                || !matches!(style.clone_clip_path(), ComputedClipPath::None)
                || !style.clone_filter().0.is_empty()
                || has_mask(&style)
                || svg_filter_attribute(self.runtime, target, &style).is_some()
                || style.clone_opacity() != 1.0
            {
                return None;
            }
            let children = self.children(target, viewport, depth)?;
            (
                children,
                clips_svg_overflow(&style).then_some((rect, local)),
            )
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
        let bounds = bounds()?;
        let clip = match computed.clone_clip_path() {
            ComputedClipPath::None => None,
            ComputedClipPath::Url(reference) => Some(svg_clip(
                &mut self.reads.borrow_mut(),
                element,
                &reference,
                viewport,
                bounds,
                self.text_services,
            )?),
            _ => return None,
        };
        // Stylo's Servo filter type currently excludes URLs. Presentation
        // attributes can still supply an SVG reference when CSS does not
        // provide the property.
        let filter = match svg_filter_attribute(self.runtime, element, computed) {
            Some(reference) => Some(svg_filter(
                &mut self.reads.borrow_mut(),
                element,
                reference,
                viewport,
                bounds,
            )?),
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
        Some(Some(Box::new(SvgEffects { clip, filter, mask })))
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

fn svg_switch_accepts(element: &Element) -> bool {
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
    static LANGUAGES: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        moli_browser_profile::parse_accept_language(moli_browser_profile::DEFAULT_ACCEPT_LANGUAGE)
    });
    element
        .attribute_ns("", "systemLanguage")
        .is_none_or(|value| {
            value.split(',').map(str::trim).any(|range| {
                !range.is_empty()
                    && LANGUAGES.iter().any(|language| {
                        language.eq_ignore_ascii_case(range)
                            || language.get(..range.len()).is_some_and(|prefix| {
                                prefix.eq_ignore_ascii_case(range)
                                    && language.as_bytes().get(range.len()) == Some(&b'-')
                            })
                    })
            })
        })
}

fn native_svg_paint_style(style: &ComputedValues) -> bool {
    (style.clone_vector_effect() - VectorEffect::NON_SCALING_STROKE).is_empty()
}

fn decode<T>(
    root: DomHandle,
    input: &InlineSvgInput<DomHandle>,
    viewport: LayoutSize,
    decode: impl FnOnce(
        &[u8],
        &[Option<moli_image::SvgElementStyle>],
        (f32, f32),
    ) -> Result<T, moli_image::SvgDecodeError>,
) -> Option<T> {
    let InlineSvgScene::Markup { xml, styles, .. } = &input.scene else {
        return None;
    };
    #[cfg(test)]
    PARSE_COUNT.with(|count| count.set(count.get() + 1));
    match decode(xml.as_bytes(), styles, (viewport.width, viewport.height)) {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::debug!(
                node = root.index(),
                ?error,
                "inline SVG scene decode failed"
            );
            None
        }
    }
}

pub(crate) fn decode_geometry(
    root: DomHandle,
    input: &InlineSvgInput<DomHandle>,
    viewport: LayoutSize,
) -> Vec<(DomHandle, LayoutQuad)> {
    #[cfg(test)]
    SCENE_COUNT.with(|count| count.set(count.get() + 1));
    if let InlineSvgScene::Native(scene) = &input.scene {
        return native_object_quads(input, scene.project(None, true).1);
    }
    let Some(scene) = decode(root, input, viewport, moli_image::decode_inline_svg_scene) else {
        return Vec::new();
    };
    object_quads(input, scene.objects)
}

fn native_object_quads(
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

fn object_quads(
    input: &InlineSvgInput<DomHandle>,
    objects: Vec<moli_image::SvgObjectGeometry>,
) -> Vec<(DomHandle, LayoutQuad)> {
    objects
        .into_iter()
        .filter_map(|geometry| {
            if geometry.element_index == 0 {
                return None;
            }
            let source = *input.elements.get(geometry.element_index)?;
            let [x, y, width, height] = geometry.bounds;
            let [a, b, c, d, e, f] = geometry.transform;
            let map = |x, y| moli_layout::LayoutPoint::new(a * x + c * y + e, b * x + d * y + f);
            Some((
                source,
                LayoutQuad {
                    points: [
                        map(x, y),
                        map(x + width, y),
                        map(x + width, y + height),
                        map(x, y + height),
                    ],
                },
            ))
        })
        .collect()
}

pub(super) fn decode_paint(
    root: DomHandle,
    input: &InlineSvgInput<DomHandle>,
    viewport: LayoutSize,
    collect_geometry: bool,
) -> Option<(LayoutImageResource, Vec<(DomHandle, LayoutQuad)>)> {
    #[cfg(test)]
    SCENE_COUNT.with(|count| count.set(count.get() + 1));
    if let InlineSvgScene::Native(scene) = &input.scene {
        let (paint, objects) = scene.project(Some(viewport), collect_geometry);
        return Some((
            LayoutImageResource {
                intrinsic_width: viewport.width,
                intrinsic_height: viewport.height,
                pixels: None,
                svg: None,
                svg_scene: Some(Arc::new(paint?)),
            },
            native_object_quads(input, objects),
        ));
    }
    let (image, objects) = if collect_geometry {
        let scene = decode(root, input, viewport, moli_image::decode_inline_svg_scene)?;
        (scene.image, object_quads(input, scene.objects))
    } else {
        (
            decode(root, input, viewport, moli_image::decode_inline_svg_image)?,
            Vec::new(),
        )
    };
    let size = image.tree().size();
    Some((
        LayoutImageResource {
            intrinsic_width: size.width(),
            intrinsic_height: size.height(),
            pixels: None,
            svg: Some(Arc::new(image)),
            svg_scene: None,
        },
        objects,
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
        decode_paint(node, &input, viewport, collect_geometry)
    })
}

fn prepare_source(mut source: String) -> Option<String> {
    if !source.starts_with("<svg")
        || !source
            .as_bytes()
            .get(4)
            .is_some_and(|byte| byte.is_ascii_whitespace() || *byte == b'>')
    {
        return None;
    }

    // NativeDom's HTML serializer intentionally omits implied namespaces.
    // usvg consumes XML, so mirror Blitz's bridge and make the SVG namespace
    // explicit on the serialized root only.
    let root_end = source.find('>')?;
    let needs_xlink = source.contains("xlink:") && !source[..root_end].contains(" xmlns:xlink=");
    if !source[..root_end].contains(" xmlns=\"") {
        source.insert_str(4, SVG_NAMESPACE_ATTRIBUTE);
    }
    if needs_xlink {
        source.insert_str(4, " xmlns:xlink=\"http://www.w3.org/1999/xlink\"");
    }

    // HTML serialization uses this named entity while XML has no predefined
    // `nbsp` entity. Numeric spelling preserves the character for usvg.
    if source.contains("&nbsp;") {
        source = source.replace("&nbsp;", "&#160;");
    }
    Some(source)
}

fn computed_svg_declarations(style: &ResolvedLayoutStyle) -> String {
    // Stylo stores CSS lengths after effective zoom. This scene uses SVG user
    // units; the outer viewport applies zoom when publishing quads and paint.
    // Graphics-local zoom also does not transform SVG coordinates.
    let font_size = style
        .stylo_computed_values()
        .map_or(style.font_size(), |computed| {
            computed.effective_zoom.unzoom(style.font_size())
        });
    let mut declarations = inherited_context_declarations(style.current_color(), font_size);
    let Some(computed) = style.stylo_computed_values() else {
        return declarations;
    };

    // Blink paints every SVG LayoutObject from its ComputedStyle. Moli's
    // bounded usvg bridge instead serializes the live subtree, so document
    // stylesheets are no longer present when usvg reparses it. Snapshot the
    // element's computed paint group into the isolated scene as final values,
    // without changing the XML that author selectors match.
    let current_color = computed.clone_color();
    append_svg_paint(
        &mut declarations,
        "fill",
        &computed.clone_fill(),
        &current_color,
    );
    append_svg_paint(
        &mut declarations,
        "stroke",
        &computed.clone_stroke(),
        &current_color,
    );
    // Share CSSOM's typed length resolution: remove effective zoom from
    // absolute lengths, while leaving percentages (including calc terms)
    // relative to the unzoomed SVG viewport.
    for property in [
        LonghandId::StrokeWidth,
        LonghandId::StrokeDasharray,
        LonghandId::StrokeDashoffset,
    ] {
        if let Some(value) = crate::style_engine::serialize_resolved_computed_property(
            computed,
            PropertyId::NonCustom(property.into()),
        ) {
            append_serialized_declaration(&mut declarations, property.name(), &value);
        }
    }
    for (name, value) in [
        (
            "fill-opacity",
            computed.clone_fill_opacity().to_css_string(),
        ),
        ("fill-rule", computed.clone_fill_rule().to_css_string()),
        (
            "stroke-opacity",
            computed.clone_stroke_opacity().to_css_string(),
        ),
        (
            "stroke-linecap",
            computed.clone_stroke_linecap().to_css_string(),
        ),
        (
            "stroke-linejoin",
            computed.clone_stroke_linejoin().to_css_string(),
        ),
        (
            "stroke-miterlimit",
            computed.clone_stroke_miterlimit().to_css_string(),
        ),
        ("clip-rule", computed.clone_clip_rule().to_css_string()),
        ("paint-order", computed.clone_paint_order().to_css_string()),
        (
            "shape-rendering",
            computed.clone_shape_rendering().to_css_string(),
        ),
    ] {
        append_serialized_declaration(&mut declarations, name, &value);
    }

    // Text paint happens inside usvg, which resolves `font-*` while parsing.
    // Document stylesheets are absent from the serialized document, so the
    // root's computed font must travel with it; otherwise usvg falls back to
    // its own default family and drops `text` nodes it cannot shape.
    append_serialized_declaration(
        &mut declarations,
        "font-family",
        // Kept out of XML attributes, including quoted family names.
        &computed.clone_font_family().to_css_string(),
    );
    append_serialized_declaration(
        &mut declarations,
        "font-weight",
        &computed.clone_font_weight().to_css_string(),
    );
    append_serialized_declaration(
        &mut declarations,
        "font-style",
        &computed.clone_font_style().to_css_string(),
    );
    // usvg only understands the keyword spellings of `font-stretch`; a
    // numeric percentage (e.g. `87.5%`) would parse as `normal`, so omit the
    // declaration unless the computed width maps onto a keyword.
    if let Some(keyword) = computed.clone_font_width().as_keyword() {
        append_serialized_declaration(&mut declarations, "font-stretch", &keyword.to_css_string());
    }
    declarations
}

fn inherited_context_declarations(color: PaintColor, font_size: f32) -> String {
    let font_size = if font_size.is_finite() {
        font_size.max(0.0)
    } else {
        16.0
    };
    format!(
        "color:{} !important;font-size:{font_size:.6}px !important;",
        rgba_css(color),
    )
}

fn append_svg_paint(
    declarations: &mut String,
    name: &str,
    paint: &SVGPaint,
    current_color: &style::color::AbsoluteColor,
) {
    // A computed external paint-server URL needs document URL/resource state
    // that the isolated usvg document does not own. Preserve the serialized
    // authored value until that resource bridge exists. Blink resolves a
    // color paint through VisitedDependentColor() immediately before drawing;
    // resolve currentColor at this equivalent paint-snapshot boundary.
    match &paint.kind {
        SVGPaintKind::Color(color) => {
            let absolute = color
                .resolve_to_absolute(current_color)
                .to_color_space(ColorSpace::Srgb);
            let [red, green, blue, alpha] = *absolute.raw_components();
            declarations.push_str(name);
            declarations.push(':');
            declarations.push_str(&rgba_css(PaintColor::new(red, green, blue, alpha)));
            declarations.push_str(" !important;");
        }
        SVGPaintKind::PaintServer(_) => {}
        SVGPaintKind::None | SVGPaintKind::ContextFill | SVGPaintKind::ContextStroke => {
            append_serialized_declaration(declarations, name, &paint.to_css_string());
        }
    }
}

fn append_serialized_declaration(declarations: &mut String, name: &str, value: &str) {
    declarations.push_str(name);
    declarations.push(':');
    declarations.push_str(value);
    declarations.push_str(" !important;");
}

fn rgba_css(color: PaintColor) -> String {
    let channel = |value: f32| {
        let value = if value.is_finite() { value } else { 0.0 };
        (value.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    let alpha = if color.alpha.is_finite() {
        color.alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };
    format!(
        "rgba({},{},{},{alpha:.6})",
        channel(color.red),
        channel(color.green),
        channel(color.blue),
    )
}
