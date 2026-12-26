// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Freeze typed used values for one SVG viewport. Geometry and paint
// project the same immutable input without sampling the source again.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet},
    hash::Hash,
    ops::Range,
    sync::Arc,
};

use crate::{
    DocumentLayoutServices, InlineSvgEmbeddedLayout, InlineSvgReuse, LayoutRect, LayoutSize,
    LayoutTransform2D, PaintBlendMode, PaintColor, PaintFillRule, SvgDomMetrics, SvgLayoutResult,
    SvgReferenceDependencies,
    svg::{
        SvgBrush, SvgClip, SvgEffects, SvgEmbeddedClip, SvgEmbeddedContent, SvgHitTarget,
        SvgMarker, SvgMask, SvgMaskScene, SvgMaskSource, SvgPattern, SvgSceneChildren,
        SvgSceneInput, SvgSceneNode, SvgShapeGeometry, SvgShapeInput, SvgShapeMarkers,
        SvgShapeStroke, SvgTextSpanGeometry, SvgViewport, resolve_svg_image_transform,
        resolve_svg_stroke, resolve_svg_transform, svg_blend_mode, svg_children_bounds,
        svg_css_filter, svg_positioning_rect,
    },
};
use moli_svg::{
    SvgCapabilities, SvgElementKind, SvgGeometryBox, SvgGeometryElement, SvgMarkerVertexKind,
    marker_vertices,
};
use style::properties::{ComputedValues, LonghandId};
use style::values::{
    computed::{
        Image, SVGPaint, SVGPaintKind, VectorEffect, basic_shape::ClipPath as ComputedClipPath,
    },
    generics::svg::SVGPaintFallback,
};

use super::{
    SvgElement, SvgLayoutSource, SvgUseInstance,
    clip::svg_clip,
    filter::svg_filter,
    geometry::{
        shape_geometry, svg_geometry_for_viewport, svg_nested_viewport, svg_use_placement,
        svg_viewport_mapping,
    },
    gradient::{computed_svg_color, computed_svg_url_target, gradient_brush},
    image::{svg_image_node, svg_image_positioning_rect},
    marker::svg_marker_layout,
    mask::{MaskLayout, simple_svg_mask, svg_mask_layout},
    pattern::{svg_pattern_layout, svg_pattern_range},
    text::{SvgTextIntent, prepare_svg_text_geometry, shape_inline_svg_text},
};

const MAX_SVG_SCENE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SvgBoundsKind {
    Object,
    TransformReference,
}

/// Evaluate a subtree in its local SVG user space. An object bound includes
/// the x/y placement of a use instance. Its transform reference box is
/// measured before that placement.
pub fn svg_element_bounds<S: SvgLayoutSource>(
    source: &S,
    element: S::NodeId,
    computed: &ComputedValues,
    viewport: SvgViewport,
    kind: SvgBoundsKind,
    text_services: Option<&RefCell<&mut DocumentLayoutServices>>,
) -> Option<SvgGeometryBox> {
    use SvgElementKind::*;

    if computed.clone_display().is_none() {
        return None;
    }
    let descriptor = source.descriptor(element)?;
    if descriptor.capabilities.contains(SvgCapabilities::GEOMETRY) {
        return moli_svg::bounding_box_for_element(&svg_geometry_for_viewport(
            source,
            element,
            Some(computed),
            viewport,
        )?);
    }
    if matches!(descriptor.kind, Text | Tspan | TextPath | A)
        && let Some(services) = text_services
        && let Some(text) =
            prepare_svg_text_geometry(source, element, viewport, &mut services.borrow_mut())
    {
        return Some(rect_bounds(text.bounds));
    }
    let mut collector = SvgCollector::new(source, element, text_services, SvgPurpose::Geometry);
    match descriptor.kind {
        Svg | G | A | Switch | Symbol => {
            svg_children_bounds(&collector.children(element, viewport, 1, None, 0)?)
        }
        Use => {
            let instance = collector.use_content(element, computed, viewport, 1)?;
            let placement = match kind {
                SvgBoundsKind::Object => instance.translation,
                SvgBoundsKind::TransformReference => LayoutTransform2D::IDENTITY,
            };
            super::super::svg_transformed_children_bounds(&instance.children, placement)
        }
        Image | ForeignObject => {
            let rect = embedded_rect(source, element, computed, viewport)?;
            match kind {
                SvgBoundsKind::Object => embedded_object_bounds(rect),
                SvgBoundsKind::TransformReference => Some(rect_bounds(rect)),
            }
        }
        _ => None,
    }
}

fn rect_bounds(rect: LayoutRect) -> SvgGeometryBox {
    SvgGeometryBox {
        x: rect.x.into(),
        y: rect.y.into(),
        width: rect.width.into(),
        height: rect.height.into(),
    }
}

// A zero-sized viewport has no object geometry. Keep the positioning
// rectangle for transform resolution, including its nonzero origin.
fn embedded_object_bounds(rect: LayoutRect) -> Option<SvgGeometryBox> {
    (rect.width > 0.0 && rect.height > 0.0).then(|| rect_bounds(rect))
}

fn embedded_rect<S: SvgLayoutSource>(
    source: &S,
    element: S::NodeId,
    computed: &ComputedValues,
    viewport: SvgViewport,
) -> Option<LayoutRect> {
    if source.descriptor(element)?.kind == SvgElementKind::Image {
        let (width, height) = source.image_intrinsic_size(element).unwrap_or_default();
        svg_image_positioning_rect(computed, viewport, width, height)
    } else {
        svg_positioning_rect(computed, viewport)
    }
}

pub fn collect_svg_input<S: SvgLayoutSource>(
    reads: &S,
    root: S::NodeId,
    computed: &ComputedValues,
    viewport: LayoutSize,
    text_services: Option<&RefCell<&mut DocumentLayoutServices>>,
) -> Option<SvgLayoutResult<S::NodeId>> {
    collect_svg_input_reusing(reads, root, computed, viewport, text_services, None)
}

pub fn collect_svg_input_reusing<S: SvgLayoutSource>(
    reads: &S,
    root: S::NodeId,
    computed: &ComputedValues,
    viewport: LayoutSize,
    text_services: Option<&RefCell<&mut DocumentLayoutServices>>,
    reuse: Option<InlineSvgReuse<'_, S::NodeId>>,
) -> Option<SvgLayoutResult<S::NodeId>> {
    let (input, dependencies) = reads.observe_references(|| {
        collect_svg_root(
            reads,
            root,
            computed,
            viewport,
            text_services,
            SvgPurpose::Inline,
            reuse,
        )
    });
    let mut input = input?;
    if let Some(dependencies) = dependencies {
        input
            .reference_dependencies
            .insert(0, (0, Arc::new(dependencies)));
    }
    Some(input)
}

pub fn collect_svg_image_scene<S: SvgLayoutSource>(
    reads: &S,
    root: S::NodeId,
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
            SvgPurpose::Image,
            None,
        )?
        .scene,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SvgPurpose {
    Inline,
    Image,
    Resource,
    Geometry,
}

fn image_root_background(
    computed: &ComputedValues,
    size: LayoutSize,
    mapping: LayoutTransform2D,
) -> Option<SvgSceneNode> {
    use style::properties::generated::longhands::visibility::computed_value::T as Visibility;

    let color = computed_svg_color(computed, computed.clone_background_color(), 1.0);
    if color.alpha <= 0.0 || computed.clone_visibility() != Visibility::Visible {
        return None;
    }

    // The background fills the image viewport, including any viewBox letterboxing.
    // Cancel only the viewBox mapping so root transforms and effects still apply.
    let rect = SvgGeometryElement::Rect {
        x: 0.0,
        y: 0.0,
        width: size.width.into(),
        height: size.height.into(),
        rx: 0.0,
        ry: 0.0,
    };
    Some(SvgSceneNode::Shape(SvgShapeInput {
        fill: SvgBrush::Solid(color),
        ..SvgShapeInput::geometry_only(0, SvgShapeGeometry::new(rect, None), mapping.inverse()?)
    }))
}

fn collect_svg_root<S: SvgLayoutSource>(
    reads: &S,
    root: S::NodeId,
    computed: &ComputedValues,
    size: LayoutSize,
    text_services: Option<&RefCell<&mut DocumentLayoutServices>>,
    kind: SvgPurpose,
    reuse: Option<InlineSvgReuse<'_, S::NodeId>>,
) -> Option<SvgLayoutResult<S::NodeId>> {
    if size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    reads.descriptor(root)?;
    let image = kind == SvgPurpose::Image;
    if image && computed.clone_display().is_none() {
        return Some(SvgLayoutResult {
            elements: vec![root],
            embedded: Vec::new(),
            hit_targets: Box::default(),
            dom_metrics: Box::default(),
            reference_dependencies: Vec::new(),
            reused_node_count: 0,
            scene: SvgSceneInput {
                transform: LayoutTransform2D::IDENTITY,
                clips_overflow: true,
                root_mask: None,
                children: Vec::new(),
            },
        });
    }
    let (viewport, mapping) = svg_viewport_mapping(
        reads,
        root,
        SvgViewport::new(size.width.into(), size.height.into()),
    )?;
    let mut collector = SvgCollector::new(reads, root, text_services, kind);
    collector.reuse = reuse
        .filter(|reuse| reuse.previous.elements.first() == Some(&root))
        .map(|reuse| SvgReusableBranches::new(reads, reuse));
    let previous = collector
        .reuse
        .as_ref()
        .map(SvgReusableBranches::root_children);
    let mut children = collector.children(root, viewport, 1, previous, 0)?;
    if image && let Some(background) = image_root_background(computed, size, mapping) {
        children.insert(0, background);
    }
    let bounds = OnceCell::new();
    let bounds = || *bounds.get_or_init(|| svg_children_bounds(&children));
    let root_mask = if let [Image::Url(reference)] = computed.get_svg().mask_image.0.as_slice()
        && {
            let target =
                computed_svg_url_target(reads, root, computed, reference, LonghandId::MaskImage);
            target
                .and_then(|target| reads.descriptor(target))
                .is_some_and(|tag| tag.kind == SvgElementKind::Mask)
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
            children: children.into(),
        }];
    }
    let transform = if image {
        resolve_svg_image_transform(computed, size)
            .unwrap_or(LayoutTransform2D::IDENTITY)
            .concatenate(mapping)
    } else {
        mapping
    };
    if kind == SvgPurpose::Inline {
        collector.record_dom_metrics(
            0,
            SvgDomMetrics {
                object_bounds: if collector.incomplete_bounds == 0 {
                    svg_children_bounds(&children)
                } else {
                    None
                },
                local_transform: Some(mapping),
                ..Default::default()
            },
        );
    }
    let hit_targets = collector.hit_targets();
    collector
        .dom_metrics
        .sort_unstable_by_key(|&(slot, _)| slot);
    collector
        .reference_dependencies
        .sort_unstable_by_key(|(slot, _)| *slot);
    let scene = SvgSceneInput {
        transform,
        clips_overflow: image || clips_svg_overflow(computed),
        root_mask,
        children,
    };
    if !collector.embedded.is_empty() {
        scene.try_for_each_embedded_placement(|index, transform, clips| {
            if let Ok(index) = collector
                .embedded
                .binary_search_by_key(&index, InlineSvgEmbeddedLayout::element_index)
            {
                collector.retained_bytes =
                    collector.retained_bytes.saturating_add(size_of_val(clips));
                if collector.retained_bytes > MAX_SVG_SCENE_BYTES {
                    return None;
                }
                collector.embedded[index].to_svg_viewport = transform;
                collector.embedded[index].svg_ancestor_clips = clips.into();
            }
            Some(())
        })?;
    }
    Some(SvgLayoutResult {
        elements: collector.elements,
        embedded: collector.embedded,
        hit_targets,
        dom_metrics: collector.dom_metrics.into_boxed_slice(),
        reference_dependencies: collector.reference_dependencies,
        reused_node_count: collector
            .reused_ranges
            .iter()
            .map(|(range, _)| range.len())
            .sum(),
        scene,
    })
}

struct SvgCollector<'a, 'services, S: SvgLayoutSource> {
    reads: &'a S,
    text_services: Option<&'a RefCell<&'services mut DocumentLayoutServices>>,
    elements: Vec<S::NodeId>,
    embedded: Vec<InlineSvgEmbeddedLayout<S::NodeId>>,
    purpose: SvgPurpose,
    dom_metrics: Vec<(usize, SvgDomMetrics)>,
    reference_dependencies: Vec<(usize, Arc<SvgReferenceDependencies<S::NodeId>>)>,
    in_use_instance: bool,
    incomplete_bounds: usize,
    reuse: Option<SvgReusableBranches<'a, S::NodeId>>,
    reused_ranges: Vec<(Range<usize>, usize)>,
    retained_bytes: usize,
    resources: &'a [S::NodeId],
    /// What the clip paths, masks, patterns and markers of the whole scene may
    /// still take. They are solved again for every element that uses them, so a
    /// few nested ones can multiply to work that never ends.
    resource_bytes: Cell<usize>,
    context_paint: Option<[PaintColor; 2]>,
}

struct ShapePaintContext<'a, N> {
    element: N,
    computed: &'a ComputedValues,
    viewport: SvgViewport,
    geometry: &'a SvgGeometryElement,
    depth: usize,
}

struct SvgUseContent {
    children: Vec<SvgSceneNode>,
    translation: LayoutTransform2D,
    clip: Option<LayoutRect>,
}

struct SvgReusableBranches<'a, N> {
    previous: &'a SvgLayoutResult<N>,
    changed: HashSet<N>,
    dirty_ancestors: HashSet<N>,
    styles_only: bool,
}

#[derive(Clone, Copy)]
struct SvgPreviousChildren<'a> {
    nodes: &'a [SvgSceneNode],
    offset: isize,
    end: usize,
    resample: bool,
}

#[derive(Clone, Copy)]
struct SvgPreviousBranch<'a> {
    node: &'a SvgSceneNode,
    offset: isize,
    start: usize,
    end: usize,
    resample: bool,
}

impl<'a> SvgPreviousBranch<'a> {
    fn children(self) -> Option<SvgPreviousChildren<'a>> {
        let SvgSceneNode::Container { children, .. } = self.node else {
            return None;
        };
        Some(SvgPreviousChildren {
            nodes: children.nodes(),
            offset: self.offset + children.index_offset,
            end: self.end,
            resample: self.resample,
        })
    }
}

impl<'a, N: Copy + Eq + Hash> SvgReusableBranches<'a, N> {
    fn new(reads: &impl SvgLayoutSource<NodeId = N>, reuse: InlineSvgReuse<'a, N>) -> Self {
        let changed: HashSet<_> = reuse.changes.iter().map(|change| change.node()).collect();
        let dirty_ancestors = changed
            .iter()
            .chain(reuse.reference_changes)
            .copied()
            .flat_map(|node| {
                std::iter::successors(Some(node), |&node| reads.invalidation_parent(node))
                    .take(reads.max_tree_depth())
            })
            .collect();
        Self {
            previous: reuse.previous,
            changed,
            dirty_ancestors,
            styles_only: reuse
                .changes
                .iter()
                .all(|change| matches!(change, crate::LayoutSourceChange::ElementStyle(_))),
        }
    }

    fn root_children(&self) -> SvgPreviousChildren<'a> {
        let nodes = self.previous.scene.children.as_slice();
        let end = self.previous.elements.len();
        let resample = self.changed.contains(&self.previous.elements[0]);
        // A root effect can wrap the whole list replayed for inline paint.
        if let [
            SvgSceneNode::Container {
                element_index: 0,
                children,
                ..
            },
        ] = nodes
        {
            return SvgPreviousChildren {
                nodes: children.nodes(),
                offset: children.index_offset,
                end,
                resample,
            };
        }
        SvgPreviousChildren {
            nodes,
            offset: 0,
            end,
            resample,
        }
    }

    fn branches(&self, children: SvgPreviousChildren<'a>) -> HashMap<N, SvgPreviousBranch<'a>> {
        let index =
            |node: &SvgSceneNode| node.element_index().saturating_add_signed(children.offset);
        children
            .nodes
            .iter()
            .enumerate()
            .map(|(sibling, node)| {
                let start = index(node);
                let end = children.nodes.get(sibling + 1).map_or(children.end, index);
                (
                    self.previous.elements[start],
                    SvgPreviousBranch {
                        node,
                        offset: children.offset,
                        start,
                        end,
                        resample: children.resample
                            || self.changed.contains(&self.previous.elements[start]),
                    },
                )
            })
            .collect()
    }
}

impl<'a, 'services, S: SvgLayoutSource> SvgCollector<'a, 'services, S> {
    fn new(
        reads: &'a S,
        root: S::NodeId,
        text_services: Option<&'a RefCell<&'services mut DocumentLayoutServices>>,
        purpose: SvgPurpose,
    ) -> Self {
        Self {
            reads,
            text_services,
            elements: vec![root],
            embedded: Vec::new(),
            purpose,
            dom_metrics: Vec::new(),
            reference_dependencies: Vec::new(),
            in_use_instance: false,
            incomplete_bounds: 0,
            reuse: None,
            reused_ranges: Vec::new(),
            retained_bytes: 0,
            resources: &[],
            resource_bytes: Cell::new(MAX_SVG_SCENE_BYTES),
            context_paint: None,
        }
    }

    fn record_dom_metrics(&mut self, slot: usize, metrics: SvgDomMetrics) {
        if self.purpose == SvgPurpose::Inline {
            self.retained_bytes = self
                .retained_bytes
                .saturating_add(size_of::<(usize, SvgDomMetrics)>());
            self.dom_metrics.push((slot, metrics));
        }
    }

    fn hit_targets(&self) -> Box<[Option<SvgHitTarget<S::NodeId>>]> {
        if self.purpose == SvgPurpose::Image {
            return Box::default();
        }
        let target = |&element| {
            self.reads.descriptor(element)?;
            let style = self.reads.svg_computed_values(element)?;
            Some(SvgHitTarget::from_style(
                self.reads.hit_target(element)?,
                &style,
            ))
        };
        let mut targets = Vec::with_capacity(self.elements.len());
        if let Some(reuse) = &self.reuse {
            for (range, previous_start) in &self.reused_ranges {
                targets.extend(self.elements[targets.len()..range.start].iter().map(target));
                targets.extend_from_slice(
                    &reuse.previous.hit_targets[*previous_start..*previous_start + range.len()],
                );
            }
        }
        targets.extend(self.elements[targets.len()..].iter().map(target));
        targets.into_boxed_slice()
    }

    fn children(
        &mut self,
        parent: S::NodeId,
        viewport: SvgViewport,
        depth: usize,
        previous: Option<SvgPreviousChildren<'a>>,
        parent_index: usize,
    ) -> Option<Vec<SvgSceneNode>> {
        if depth >= self.reads.max_tree_depth() {
            return None;
        }
        let reads = self.reads;
        let mut children = Vec::new();
        let switch = reads
            .descriptor(parent)
            .filter(|tag| tag.kind == SvgElementKind::Switch)
            .map(|_| svg_switch_child(reads, parent));
        let previous = previous
            .zip(self.reuse.as_ref())
            .map(|(children, reuse)| reuse.branches(children));
        let is_resource = self.purpose == SvgPurpose::Resource;
        for child in reads.children(parent) {
            if is_resource {
                self.spend_on_resources(size_of::<S::NodeId>())?;
            }
            if switch.is_some_and(|selected| selected != Some(child)) {
                continue;
            }
            let previous_branch = previous
                .as_ref()
                .and_then(|nodes| nodes.get(&child))
                .copied();
            if let Some(branch) = previous_branch
                && !branch.resample
                && self
                    .reuse
                    .as_ref()
                    .is_some_and(|reuse| !reuse.dirty_ancestors.contains(&child))
            {
                children.push(self.reuse_branch(branch));
                if self.retained_bytes > MAX_SVG_SCENE_BYTES {
                    return None;
                }
                continue;
            }
            let Some(element) = SvgElement::new(reads, child) else {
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
                self.incomplete_bounds += 1;
                continue;
            };
            if computed.clone_display().is_none() {
                continue;
            }
            let element_index = self.elements.len();
            let before = self.retained_bytes;
            let resource_bytes_before = self.resource_bytes.get();
            let metrics_before = self.dom_metrics.len();
            let dependencies_before = self.reference_dependencies.len();
            let reuse_before = self.reused_ranges.len();
            self.retained_bytes = self
                .retained_bytes
                .saturating_add(size_of::<S::NodeId>() + size_of::<SvgSceneNode>());
            self.elements.push(child);
            let observe = self.purpose == SvgPurpose::Inline && !self.in_use_instance;
            let solve = || {
                self.child(
                    element,
                    &computed,
                    viewport,
                    depth,
                    element_index,
                    previous_branch,
                )
            };
            let (node, dependencies) = if observe {
                reads.observe_references(solve)
            } else {
                (solve(), None)
            };
            if let Some(dependencies) = dependencies {
                self.reference_dependencies
                    .push((element_index, Arc::new(dependencies)));
            }
            if is_resource {
                // The resources that this element uses have already paid.
                let paid = resource_bytes_before.saturating_sub(self.resource_bytes.get());
                let bytes = self.retained_bytes.saturating_sub(before);
                self.spend_on_resources(bytes.saturating_sub(paid))?;
            }
            let Some(node) = node else {
                // A node without a usable scene must not suppress independent
                // graphics in the same viewport or leave source-index holes.
                self.elements.truncate(element_index);
                self.dom_metrics.truncate(metrics_before);
                // An unavailable resource can keep a child out of the scene.
                // Recheck it when the containing branch's dependencies change.
                for (slot, _) in &mut self.reference_dependencies[dependencies_before..] {
                    *slot = parent_index;
                }
                self.reused_ranges.truncate(reuse_before);
                self.incomplete_bounds += 1;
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
        element: SvgElement<'_, S>,
        computed: &style::servo_arc::Arc<ComputedValues>,
        viewport: SvgViewport,
        depth: usize,
        element_index: usize,
        previous: Option<SvgPreviousBranch<'a>>,
    ) -> Option<SvgSceneNode> {
        use SvgElementKind::*;
        let child = element.handle();
        let descriptor = element.descriptor();
        let is_geometry = descriptor.capabilities.contains(SvgCapabilities::GEOMETRY);
        let node = if is_geometry {
            let geometry = previous.and_then(|branch| match branch.node {
                SvgSceneNode::Shape(shape) => Some(&shape.geometry),
                _ => None,
            });
            let shape = self.shape(element, computed, viewport, element_index, depth, geometry)?;
            if self.purpose == SvgPurpose::Inline {
                self.record_dom_metrics(
                    element_index,
                    SvgDomMetrics {
                        object_bounds: shape.geometry.bounds,
                        local_transform: Some(shape.transform),
                        ..Default::default()
                    },
                );
            }
            self.retained_bytes = self.retained_bytes.saturating_add(shape.retained_bytes());
            SvgSceneNode::Shape(shape)
        } else if matches!(descriptor.kind, Image | ForeignObject)
            && self.purpose == SvgPurpose::Geometry
        {
            let rect = embedded_rect(self.reads, child, computed, viewport)?;
            let transform = resolve_svg_transform(computed, viewport, || Some(rect_bounds(rect)))?;
            SvgSceneNode::Shape(SvgShapeInput::geometry_only(
                element_index,
                SvgShapeGeometry::new(
                    SvgGeometryElement::Rect {
                        x: rect.x.into(),
                        y: rect.y.into(),
                        width: rect.width.into(),
                        height: rect.height.into(),
                        rx: 0.0,
                        ry: 0.0,
                    },
                    None,
                ),
                transform,
            ))
        } else if descriptor.kind == ForeignObject {
            self.foreign_object(child, computed, viewport, element_index)?
        } else if descriptor.kind == Image {
            let (node, bounds, local) =
                svg_image_node(self.reads, child, computed, viewport, element_index)?;
            self.record_dom_metrics(
                element_index,
                SvgDomMetrics {
                    object_bounds: embedded_object_bounds(bounds),
                    local_transform: Some(local),
                    ..Default::default()
                },
            );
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
                match self.purpose {
                    SvgPurpose::Inline => SvgTextIntent::InlinePaint,
                    SvgPurpose::Geometry => SvgTextIntent::Geometry,
                    SvgPurpose::Image | SvgPurpose::Resource => SvgTextIntent::Paint,
                },
            )?;
            if !text.metrics_complete {
                self.incomplete_bounds += 1;
            }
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
                if let Some((bounds, advance)) = text.layout.metrics_for_range(range.clone()) {
                    let index = self.elements.len();
                    self.elements.push(handle);
                    spans.push(SvgTextSpanGeometry {
                        element_index: index,
                        range,
                        bounds,
                        advance,
                    });
                    if text.metrics_complete {
                        let transform = self.reads.svg_computed_values(handle).and_then(|style| {
                            resolve_svg_transform(&style, viewport, || Some(rect_bounds(bounds)))
                        });
                        self.record_dom_metrics(
                            index,
                            SvgDomMetrics {
                                object_bounds: Some(rect_bounds(bounds)),
                                text_advance: Some(advance),
                                local_transform: transform,
                            },
                        );
                    }
                }
            }
            self.retained_bytes = self
                .retained_bytes
                .saturating_add(text.layout.retained_bytes())
                .saturating_add(
                    spans.len() * (size_of::<S::NodeId>() + size_of::<SvgTextSpanGeometry>()),
                );
            let effects = self.effects(child, computed, viewport, depth, || {
                let bounds = text.layout.bounds();
                Some(moli_svg::SvgGeometryBox {
                    x: bounds.x.into(),
                    y: bounds.y.into(),
                    width: bounds.width.into(),
                    height: bounds.height.into(),
                })
            })?;
            self.record_dom_metrics(
                element_index,
                SvgDomMetrics {
                    object_bounds: text
                        .metrics_complete
                        .then(|| rect_bounds(text.layout.bounds())),
                    local_transform: Some(transform),
                    text_advance: text.metrics_complete.then(|| text.layout.advance()),
                },
            );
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
                    svg_nested_viewport(self.reads, child, viewport)?;
                (
                    child_viewport,
                    mapping,
                    clips_svg_overflow(computed).then_some(rect),
                )
            } else {
                (viewport, LayoutTransform2D::IDENTITY, None)
            };
            let incomplete = self.incomplete_bounds;
            // Inherited styles require fresh brushes throughout a changed
            // branch, but the prior geometry is still a valid candidate.
            let previous = previous.and_then(SvgPreviousBranch::children);
            let children = SvgSceneChildren::from(self.children(
                child,
                child_viewport,
                depth + 1,
                previous,
                element_index,
            )?);
            let bounds = || children.bounds();
            let local = resolve_svg_transform(computed, viewport, bounds)?;
            let effects = self.effects(child, computed, child_viewport, depth, bounds)?;
            let transform = local.concatenate(mapping);
            if self.purpose == SvgPurpose::Inline {
                self.record_dom_metrics(
                    element_index,
                    SvgDomMetrics {
                        object_bounds: (incomplete == self.incomplete_bounds)
                            .then(bounds)
                            .flatten(),
                        local_transform: Some(transform),
                        ..Default::default()
                    },
                );
            }
            self.retained_bytes = self
                .retained_bytes
                .saturating_add(effects.as_deref().map_or(0, SvgEffects::retained_bytes));
            SvgSceneNode::Container {
                element_index,
                transform,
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

    fn reuse_branch(&mut self, branch: SvgPreviousBranch<'_>) -> SvgSceneNode {
        let previous = self.reuse.as_ref().expect("previous SVG").previous;
        let start = self.elements.len();
        self.elements
            .extend_from_slice(&previous.elements[branch.start..branch.end]);
        let shift = start as isize - branch.start as isize;
        let index_offset = branch.offset + shift;
        let node = match branch.node {
            SvgSceneNode::Shape(shape) => {
                let mut shape = shape.clone();
                shape.element_index = start;
                SvgSceneNode::Shape(shape)
            }
            SvgSceneNode::Text {
                transform,
                text,
                brushes,
                spans,
                opacity,
                blend,
                effects,
                ..
            } => {
                let spans = spans
                    .iter()
                    .map(|span| {
                        let mut span = span.clone();
                        span.element_index = span.element_index.saturating_add_signed(index_offset);
                        span
                    })
                    .collect();
                SvgSceneNode::Text {
                    element_index: start,
                    transform: *transform,
                    text: text.clone(),
                    brushes: brushes.clone(),
                    spans,
                    opacity: *opacity,
                    blend: *blend,
                    effects: effects.clone(),
                }
            }
            SvgSceneNode::Embedded {
                transform, content, ..
            } => SvgSceneNode::Embedded {
                element_index: start,
                transform: *transform,
                content: content.clone(),
            },
            SvgSceneNode::Container {
                transform,
                clip,
                opacity,
                blend,
                effects,
                children,
                ..
            } => {
                let mut children = children.clone();
                children.index_offset += index_offset;
                SvgSceneNode::Container {
                    element_index: start,
                    transform: *transform,
                    clip: *clip,
                    opacity: *opacity,
                    blend: *blend,
                    effects: effects.clone(),
                    children,
                }
            }
        };
        self.retained_bytes = self
            .retained_bytes
            .saturating_add((branch.end - branch.start) * size_of::<S::NodeId>())
            .saturating_add(size_of::<SvgSceneNode>())
            .saturating_add(node.retained_payload_bytes());
        let first = previous
            .dom_metrics
            .partition_point(|&(slot, _)| slot < branch.start);
        for &(slot, metrics) in &previous.dom_metrics[first..] {
            if slot >= branch.end {
                break;
            }
            self.record_dom_metrics(slot.saturating_add_signed(shift), metrics);
        }
        let dependencies = &previous.reference_dependencies;
        let first = dependencies.partition_point(|(slot, _)| *slot < branch.start);
        let last = dependencies.partition_point(|(slot, _)| *slot < branch.end);
        self.reference_dependencies.extend(
            dependencies[first..last]
                .iter()
                .map(|(slot, deps)| (slot.saturating_add_signed(shift), Arc::clone(deps))),
        );
        if previous
            .dom_metrics(branch.start)
            .is_none_or(|metrics| metrics.object_bounds.is_none())
        {
            self.incomplete_bounds += 1;
        }
        let first = previous
            .embedded
            .partition_point(|layout| layout.element_index < branch.start);
        for layout in &previous.embedded[first..] {
            if layout.element_index >= branch.end {
                break;
            }
            let mut layout = layout.clone();
            layout.element_index = layout.element_index.saturating_add_signed(shift);
            layout.descendants = layout.descendants.start.saturating_add_signed(shift)
                ..layout.descendants.end.saturating_add_signed(shift);
            self.retained_bytes = self
                .retained_bytes
                .saturating_add(layout.retention_metrics().estimated_geometry_bytes);
            self.embedded.push(layout);
        }
        self.reused_ranges
            .push((start..self.elements.len(), branch.start));
        node
    }

    fn foreign_object(
        &mut self,
        element: S::NodeId,
        computed: &ComputedValues,
        viewport: SvgViewport,
        element_index: usize,
    ) -> Option<SvgSceneNode> {
        let services = self.text_services?;
        let region = svg_positioning_rect(computed, viewport)?;
        let object_bounds = rect_bounds(region);
        let local = resolve_svg_transform(computed, viewport, || Some(object_bounds))?;
        let zoom = computed.effective_zoom.value();
        let size = LayoutSize::new(region.width * zoom, region.height * zoom);
        let bounds = LayoutRect::new(0.0, 0.0, size.width, size.height);
        let unzoom = 1.0 / f64::from(zoom);
        let placement =
            LayoutTransform2D::new([unzoom, 0.0, 0.0, unzoom, region.x.into(), region.y.into()]);
        let transform = local.concatenate(placement);
        self.record_dom_metrics(
            element_index,
            SvgDomMetrics {
                object_bounds: embedded_object_bounds(region),
                local_transform: Some(local),
                ..Default::default()
            },
        );
        if size.width <= 0.0 || size.height <= 0.0 {
            return Some(SvgSceneNode::Container {
                element_index,
                transform,
                clip: None,
                effects: None,
                blend: PaintBlendMode::Normal,
                opacity: 1.0,
                children: SvgSceneChildren::default(),
            });
        }
        if !transform.is_finite() || !size.width.is_finite() || !size.height.is_finite() {
            return None;
        }
        let clips_overflow = clips_svg_overflow(computed);
        let layout =
            self.reads
                .foreign_object(element, size, clips_overflow, &mut services.borrow_mut())?;
        let first = self.elements.len();
        self.elements.extend(layout.descendants);
        let embedded =
            InlineSvgEmbeddedLayout::new(element_index, first..self.elements.len(), layout.tree);
        self.retained_bytes = self
            .retained_bytes
            .saturating_add(embedded.retention_metrics().estimated_geometry_bytes);
        self.embedded.push(embedded);
        let content = SvgEmbeddedContent {
            bounds,
            clips_overflow,
            clip: self
                .clip_path(element, computed, viewport, object_bounds)
                .and_then(|clip| {
                    Some(Arc::new(SvgEmbeddedClip {
                        clip,
                        to_content: placement.inverse()?,
                    }))
                }),
            snapshot: Some(layout.snapshot),
            opacity: computed.clone_opacity(),
            blend: svg_blend_mode(computed),
        };
        self.retained_bytes = self.retained_bytes.saturating_add(content.retained_bytes());
        Some(SvgSceneNode::Embedded {
            element_index,
            transform,
            content: Box::new(content),
        })
    }

    fn use_content(
        &mut self,
        element: S::NodeId,
        style: &ComputedValues,
        viewport: SvgViewport,
        depth: usize,
    ) -> Option<SvgUseContent> {
        let Some(SvgUseInstance { root, target }) = self.reads.use_instance(element) else {
            return Some(SvgUseContent {
                children: Vec::new(),
                translation: LayoutTransform2D::IDENTITY,
                clip: None,
            });
        };
        let placement = svg_use_placement(self.reads, target, style, viewport)?;
        let (children, clip) = if let Some(rect) = placement.clip {
            let style = self.reads.svg_computed_values(target)?;
            if style.clone_display().is_none() {
                (Vec::new(), None)
            } else {
                let children = self.children(target, placement.viewport, depth, None, 0)?;
                let clip = clips_svg_overflow(&style).then_some(rect);
                let effects = self.effects(target, &style, placement.viewport, depth, || {
                    svg_children_bounds(&children)
                })?;
                let target_index = self.elements.len();
                self.elements.push(target);
                self.retained_bytes = self
                    .retained_bytes
                    .saturating_add(size_of::<S::NodeId>() + size_of::<SvgSceneNode>())
                    .saturating_add(effects.as_deref().map_or(0, SvgEffects::retained_bytes));
                (
                    vec![SvgSceneNode::Container {
                        element_index: target_index,
                        transform: placement.view_box,
                        clip: None,
                        opacity: style.clone_opacity(),
                        blend: svg_blend_mode(&style),
                        effects,
                        children: children.into(),
                    }],
                    clip,
                )
            }
        } else {
            (
                self.children(root, placement.viewport, depth, None, 0)?,
                None,
            )
        };
        Some(SvgUseContent {
            children,
            translation: placement.translation,
            clip,
        })
    }

    fn use_instance(
        &mut self,
        element: S::NodeId,
        style: &ComputedValues,
        viewport: SvgViewport,
        depth: usize,
        element_index: usize,
    ) -> Option<SvgSceneNode> {
        let incomplete = self.incomplete_bounds;
        // Instance nodes are rebuilt as part of their owning <use> branch.
        let in_use_instance = std::mem::replace(&mut self.in_use_instance, true);
        let content = self.use_content(element, style, viewport, depth);
        self.in_use_instance = in_use_instance;
        let SvgUseContent {
            children,
            translation,
            clip,
        } = content?;
        let bounds = OnceCell::new();
        let bounds = || *bounds.get_or_init(|| svg_children_bounds(&children));
        let local = resolve_svg_transform(style, viewport, bounds)?;
        let transform = local.concatenate(translation);
        // The use element's x/y establish its effects' user space. A
        // referenced viewport's viewBox maps only the instance content.
        let effects = self.effects(element, style, viewport, depth, bounds)?;
        if self.purpose == SvgPurpose::Inline {
            let object_bounds = (incomplete == self.incomplete_bounds)
                .then(bounds)
                .flatten()
                .map(|mut bounds| {
                    bounds.x += translation.coefficients[4];
                    bounds.y += translation.coefficients[5];
                    bounds
                });
            self.record_dom_metrics(
                element_index,
                SvgDomMetrics {
                    object_bounds,
                    local_transform: Some(local),
                    ..Default::default()
                },
            );
        }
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
            children: children.into(),
        })
    }

    fn shape(
        &self,
        element: SvgElement<'_, S>,
        computed: &ComputedValues,
        viewport: SvgViewport,
        element_index: usize,
        depth: usize,
        previous: Option<&Arc<SvgShapeGeometry>>,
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
        let geometry = shape_geometry(
            self.reads,
            &element,
            computed,
            viewport,
            previous,
            self.reuse.as_ref().is_some_and(|reuse| reuse.styles_only),
        )?;
        let transform = resolve_svg_transform(computed, viewport, || geometry.bounds)?;
        if self.purpose == SvgPurpose::Geometry {
            return Some(SvgShapeInput::geometry_only(
                element_index,
                geometry,
                transform,
            ));
        }
        let resolve_opacity = |component| match component {
            SVGOpacity::Opacity(component) => Some(if visible { component } else { 0.0 }),
            _ => None,
        };
        let paint_context = ShapePaintContext {
            element: element.handle(),
            computed,
            viewport,
            geometry: &geometry.element,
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
        let stroke = if stroke_opacity > 0.0
            && !matches!(stroke_paint.kind, SVGPaintKind::None)
            && let Some(style) =
                resolve_svg_stroke(computed, viewport, &geometry.element, element.path_length())
        {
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
            geometry.bounds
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
        let hit_stroke = if self.purpose == SvgPurpose::Inline
            && stroke.is_none()
            && SvgHitTarget::from_style(element.handle(), computed).can_hit_stroke()
        {
            resolve_svg_stroke(computed, viewport, &geometry.element, element.path_length())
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
        context: &ShapePaintContext<'_, S::NodeId>,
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

    fn has_svg_effects(&self, element: S::NodeId, computed: &ComputedValues) -> bool {
        !matches!(computed.clone_clip_path(), ComputedClipPath::None)
            || has_mask(computed)
            || !computed.clone_filter().0.is_empty()
            || svg_filter_attribute(self.reads, element, computed).is_some()
    }

    fn effects(
        &self,
        element: S::NodeId,
        computed: &ComputedValues,
        viewport: SvgViewport,
        depth: usize,
        bounds: impl FnOnce() -> Option<moli_svg::SvgGeometryBox>,
    ) -> Option<Option<Box<SvgEffects>>> {
        if self.purpose == SvgPurpose::Geometry || !self.has_svg_effects(element, computed) {
            return Some(None);
        }
        let Some(bounds) = bounds() else {
            return Some(None);
        };
        let mut effects = self.clip_and_filter(element, computed, viewport, bounds, true);
        // CSS image masks and layer lists have no SVG mask projection here.
        // Keep the source geometry and its independently resolved effects.
        if let [Image::Url(reference)] = computed.get_svg().mask_image.0.as_slice() {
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
        element: S::NodeId,
        computed: &ComputedValues,
        viewport: SvgViewport,
        bounds: moli_svg::SvgGeometryBox,
        apply_css_filter: bool,
    ) -> SvgEffects {
        let clip = self.clip_path(element, computed, viewport, bounds);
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

    fn clip_path(
        &self,
        element: S::NodeId,
        computed: &ComputedValues,
        viewport: SvgViewport,
        bounds: moli_svg::SvgGeometryBox,
    ) -> Option<SvgClip> {
        let ComputedClipPath::Url(reference) = computed.clone_clip_path() else {
            return None;
        };
        svg_clip(
            self.reads,
            element,
            &reference,
            viewport,
            bounds,
            self.text_services,
            &self.resource_bytes,
        )
    }

    fn shape_brush(
        &self,
        context: &ShapePaintContext<'_, S::NodeId>,
        paint: SVGPaint,
        property: LonghandId,
        opacity: f32,
        coverage_outset: f32,
    ) -> Option<SvgBrush> {
        if opacity <= 0.0 || matches!(paint.kind, SVGPaintKind::None) {
            return Some(SvgBrush::Solid(PaintColor::TRANSPARENT));
        }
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
                if let Some(target) = target.and_then(|target| SvgElement::new(self.reads, target))
                {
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

    fn shape_mask(&self, layout: &MaskLayout<S::NodeId>, depth: usize) -> Option<SvgMask> {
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
        target: S::NodeId,
        context: &ShapePaintContext<'_, S::NodeId>,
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
        target: S::NodeId,
        viewport: SvgViewport,
        depth: usize,
    ) -> Option<Vec<SvgSceneNode>> {
        self.resource_children_with_paint(target, viewport, depth, self.context_paint)
    }

    fn resource_children_with_paint(
        &self,
        target: S::NodeId,
        viewport: SvgViewport,
        depth: usize,
        context_paint: Option<[PaintColor; 2]>,
    ) -> Option<Vec<SvgSceneNode>> {
        if self.resources.contains(&target) || self.resources.len() >= 16 {
            return None;
        }
        let mut resources = self.resources.to_vec();
        resources.push(target);
        let mut content = SvgCollector {
            reads: self.reads,
            text_services: self.text_services,
            elements: Vec::new(),
            embedded: Vec::new(),
            purpose: SvgPurpose::Resource,
            dom_metrics: Vec::new(),
            reference_dependencies: Vec::new(),
            in_use_instance: false,
            incomplete_bounds: 0,
            reuse: None,
            reused_ranges: Vec::new(),
            retained_bytes: 0,
            resources: &resources,
            resource_bytes: self.resource_bytes.clone(),
            context_paint,
        };
        let children = content.children(target, viewport, depth + 1, None, 0);
        self.resource_bytes.set(content.resource_bytes.get());
        children
    }

    fn spend_on_resources(&self, bytes: usize) -> Option<()> {
        let remaining = self.resource_bytes.get().checked_sub(bytes);
        self.resource_bytes.set(remaining.unwrap_or(0));
        remaining.map(|_| ())
    }
}

impl SvgShapeInput {
    fn geometry_only(
        element_index: usize,
        geometry: Arc<SvgShapeGeometry>,
        transform: LayoutTransform2D,
    ) -> Self {
        Self {
            element_index,
            geometry,
            transform,
            fill: SvgBrush::Solid(PaintColor::TRANSPARENT),
            fill_rule: PaintFillRule::NonZero,
            hit_stroke: None,
            opacity: 1.0,
            blend: PaintBlendMode::Normal,
            crisp_edges: false,
            effects: None,
            stroke: None,
            markers: None,
        }
    }
}

pub fn clips_svg_overflow(style: &ComputedValues) -> bool {
    use style::properties::generated::longhands::overflow_x::computed_value::T as Overflow;
    style.clone_overflow_x() != Overflow::Visible || style.clone_overflow_y() != Overflow::Visible
}

pub(super) fn svg_filter_attribute<'a, S: SvgLayoutSource>(
    reads: &'a S,
    handle: S::NodeId,
    computed: &ComputedValues,
) -> Option<&'a str> {
    reads
        .attribute(handle, "", "filter")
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

pub fn svg_switch_child<S: SvgLayoutSource>(reads: &S, parent: S::NodeId) -> Option<S::NodeId> {
    let languages = reads.languages(parent);
    reads.children(parent).find(|&node| {
        SvgElement::new(reads, node).is_some_and(|element| svg_switch_accepts(&element, &languages))
    })
}

fn svg_switch_accepts(
    element: &SvgElement<'_, impl SvgLayoutSource>,
    languages: &[String],
) -> bool {
    if ["requiredFeatures", "requiredExtensions"]
        .into_iter()
        .any(|name| {
            element
                .attribute(name)
                .is_some_and(|value| !value.trim().is_empty())
        })
    {
        return false;
    }
    element.attribute("systemLanguage").is_none_or(|value| {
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
