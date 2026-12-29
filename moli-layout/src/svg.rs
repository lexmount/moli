use std::{
    f64::consts::SQRT_2,
    sync::{Arc, OnceLock},
};

mod filter;
mod hit;
pub mod solver;
mod text;
pub use filter::{
    SvgFilterColorTransform, SvgFilterComposite, SvgFilterGraph, SvgFilterInput, SvgFilterNode,
    SvgFilterOperation,
};
pub use hit::SvgHitTarget;
pub use text::{
    SvgTextLayout, SvgTextLengthSpan, SvgTextPath, SvgTextPathSpan, SvgTextPosition, SvgTextSpan,
};

use moli_css_parse::CssNumericContext;
use moli_svg::{
    SvgAlign, SvgAspectRatio, SvgFillRule, SvgGeometryElement, SvgGeometryPoint, SvgLengthUnit,
    SvgPropertyId, SvgViewBox,
};
use style::{
    properties::ComputedValues,
    values::{
        computed::{CSSPixelLength, LengthPercentage, SVGLength, SVGStrokeDashArray, SVGWidth},
        generics::length::{LengthPercentageOrAuto, Size},
    },
};

use crate::{
    LayoutPoint, LayoutQuad, LayoutRect, LayoutSize, LayoutTransform2D, PaintBlendMode, PaintBrush,
    PaintColor, PaintFillRule, PaintFilter, PaintFragment, PaintGlyphRun, PaintLineCap,
    PaintLineJoin, PaintPath, PaintPathElement, PaintShape, PaintSnapshot, PaintStroke,
};

const MAX_EXPANDED_FRAGMENT_BYTES: usize = 16 * 1024 * 1024;

/// Filled SVG paths in viewport-local coordinates. DOM provenance stays with
/// the layout pass, while the paint resource can be shared across snapshots.
#[derive(Debug)]
pub struct SvgPaintScene {
    size: LayoutSize,
    clips_overflow: bool,
    overflow_clip: bool,
    group_depth: usize,
    group_bounds: Option<LayoutRect>,
    root_mask: Option<(Arc<SvgMask>, LayoutTransform2D)>,
    requires_raster_tiles: bool,
    commands: Vec<SvgPaintCommand>,
}

#[derive(Debug)]
enum SvgPaintCommand {
    Shape(SvgPaintShape),
    Text {
        text: Arc<SvgTextLayout>,
        brushes: Arc<[SvgBrush]>,
        transform: LayoutTransform2D,
    },
    PushViewport {
        rect: LayoutRect,
        transform: LayoutTransform2D,
    },
    PushClip {
        clip: SvgClipInstance,
        transform: LayoutTransform2D,
    },
    PopClip,
    PushFilter {
        filter: SvgFilter,
        transform: LayoutTransform2D,
    },
    PopFilter,
    PushOpacity {
        bounds: LayoutRect,
        opacity: f32,
        blend: PaintBlendMode,
    },
    PopOpacity,
    Embedded {
        snapshot: Arc<PaintSnapshot>,
        transform: LayoutTransform2D,
        clip: Option<LayoutRect>,
        ink_bounds: LayoutRect,
        opacity: f32,
        blend: PaintBlendMode,
    },
    PushMask {
        region: LayoutRect,
        transform: LayoutTransform2D,
    },
    ApplyMask {
        mask: Arc<SvgMask>,
        to_content: LayoutTransform2D,
        transform: LayoutTransform2D,
    },
}

impl SvgPaintCommand {
    fn requires_raster_tiles(&self) -> bool {
        match self {
            Self::Shape(shape) => {
                shape.fill.requires_raster_tiles()
                    || shape
                        .stroke
                        .as_ref()
                        .is_some_and(|stroke| stroke.brush.requires_raster_tiles())
                    || shape.markers.as_ref().is_some_and(|markers| {
                        markers
                            .definitions
                            .iter()
                            .any(|marker| marker.content.scene.requires_raster_tiles())
                    })
            }
            Self::Text { brushes, .. } => brushes.iter().any(SvgBrush::requires_raster_tiles),
            Self::Embedded { snapshot, .. } => {
                !snapshot.svg_images.is_empty()
                    || snapshot.fragments.iter().any(|fragment| {
                        matches!(
                            fragment,
                            PaintFragment::PushLayer { filters, .. } if !filters.is_empty()
                        )
                    })
            }
            Self::PushFilter { filter, .. } => !filter.effects.is_empty(),
            Self::ApplyMask { mask, .. } => mask.requires_raster_tiles(),
            _ => false,
        }
    }
}

#[derive(Debug)]
struct SvgPaintShape {
    path: Arc<PaintPath>,
    transform: LayoutTransform2D,
    fill: SvgBrush,
    fill_rule: PaintFillRule,
    stroke: Option<Box<SvgShapeStroke>>,
    stroke_path: Option<Box<SvgStrokePaintPath>>,
    markers: Option<Arc<SvgShapeMarkers>>,
    crisp_edges: bool,
}

#[derive(Debug)]
enum SvgStrokePaintPath {
    Outline(PaintPath),
    Viewport(PaintPath),
}

/// Immutable local geometry. Color, hit testing, effects and placement can
/// change independently of the path, including during an inherited transition.
pub struct SvgShapeGeometry {
    pub element: SvgGeometryElement,
    bounds: Option<moli_svg::SvgGeometryBox>,
    d: Option<style::values::computed::DProperty>,
    paint_path: OnceLock<Option<Arc<PaintPath>>>,
}

impl SvgShapeGeometry {
    fn new(
        element: SvgGeometryElement,
        d: Option<style::values::computed::DProperty>,
    ) -> Arc<Self> {
        Arc::new(Self {
            bounds: moli_svg::bounding_box_for_element(&element),
            element,
            d,
            paint_path: OnceLock::new(),
        })
    }

    /// Bounds of the points of the transformed path, including the control
    /// points of its curves. Chromium estimates a non-scaling stroke from them.
    fn control_bounds(&self, transform: LayoutTransform2D) -> Option<LayoutRect> {
        let mut path = match &self.element {
            // In Chromium, the control points of these are the corners of the box.
            SvgGeometryElement::Circle { .. }
            | SvgGeometryElement::Ellipse { .. }
            | SvgGeometryElement::Rect { .. } => {
                let bounds = layout_rect(self.bounds?);
                return Some(transform.map_rect(bounds).bounding_rect());
            }
            element => moli_svg::geometry_path(element)?,
        };
        path.apply_affine(kurbo::Affine::new(transform.coefficients));

        let bounds = path.control_box();
        Some(LayoutRect::new(
            bounds.x0 as f32,
            bounds.y0 as f32,
            bounds.width() as f32,
            bounds.height() as f32,
        ))
    }

    fn paint_path(&self) -> Option<Arc<PaintPath>> {
        self.paint_path
            .get_or_init(|| {
                let bounds = layout_rect(self.bounds?);
                let path = match &self.element {
                    SvgGeometryElement::Path { path } => paint_path_for_svg_geometry(path, bounds),
                    element => {
                        paint_path_for_svg_geometry(&moli_svg::geometry_path(element)?, bounds)
                    }
                };
                Some(Arc::new(path))
            })
            .clone()
    }
}

#[derive(Clone)]
pub struct SvgShapeInput {
    pub element_index: usize,
    pub geometry: Arc<SvgShapeGeometry>,
    pub transform: LayoutTransform2D,
    pub fill: SvgBrush,
    pub fill_rule: PaintFillRule,
    /// A stroke that draws no ink but can receive events or widen the shape.
    pub invisible_stroke: Option<Box<SvgInvisibleStroke>>,
    pub opacity: f32,
    pub blend: PaintBlendMode,
    pub crisp_edges: bool,
    pub stroke: Option<Box<SvgShapeStroke>>,
    pub effects: Option<Box<SvgEffects>>,
    pub markers: Option<Arc<SvgShapeMarkers>>,
}

/// Paint in the resource's own viewport. Each consumer supplies its placements.
#[derive(Debug)]
struct SvgResourceScene {
    scene: SvgPaintScene,
    retained_bytes: usize,
    fragments: usize,
}

impl SvgResourceScene {
    fn project(input: SvgSceneInput, size: LayoutSize) -> Option<Arc<Self>> {
        let retained_bytes = size_of::<Self>().saturating_add(input.estimated_bytes());
        let paint = input.project(Some(size), false).0?;
        let fragments = paint.expanded_fragment_count();
        Some(Arc::new(Self {
            scene: paint,
            retained_bytes,
            fragments,
        }))
    }

    fn fragments_for(&self, placements: usize) -> Option<usize> {
        let count = placements.saturating_mul(self.fragments);
        (count.saturating_mul(size_of::<PaintFragment>()) <= MAX_EXPANDED_FRAGMENT_BYTES)
            .then_some(count)
    }
}

#[derive(Debug)]
pub struct SvgMarker {
    content: Arc<SvgResourceScene>,
    placements: Vec<LayoutTransform2D>,
    retained_bytes: usize,
    fragment_count: usize,
}

impl SvgMarker {
    pub fn from_input(
        scene: SvgSceneInput,
        size: LayoutSize,
        placements: Vec<LayoutTransform2D>,
    ) -> Option<Self> {
        Self::from_scene(SvgResourceScene::project(scene, size)?, placements)
    }

    fn from_scene(
        scene: Arc<SvgResourceScene>,
        placements: Vec<LayoutTransform2D>,
    ) -> Option<Self> {
        let retained_bytes = scene
            .retained_bytes
            .saturating_add(size_of_val(placements.as_slice()));
        let fragment_count = scene.fragments_for(placements.len())?;
        Some(Self {
            content: scene,
            placements,
            retained_bytes,
            fragment_count,
        })
    }
}

#[derive(Debug)]
pub struct SvgShapeMarkers {
    pub definitions: Vec<SvgMarker>,
    pub order: [style::values::specified::svg::PaintOrder; 3],
}

impl SvgShapeMarkers {
    fn retained_bytes(&self) -> usize {
        self.definitions
            .iter()
            .map(|marker| marker.retained_bytes)
            .sum()
    }

    fn fragment_count(&self) -> usize {
        self.definitions
            .iter()
            .map(|marker| marker.fragment_count)
            .sum()
    }

    fn paint(&self, snapshot: &mut PaintSnapshot, transform: LayoutTransform2D) {
        for marker in &self.definitions {
            for placement in &marker.placements {
                marker
                    .content
                    .scene
                    .paint(snapshot, transform.concatenate(*placement));
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct SvgEffects {
    pub clip: Option<SvgClipInstance>,
    pub filter: Option<SvgFilter>,
    pub mask: Option<Arc<SvgMask>>,
}

impl SvgEffects {
    pub fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + self.clip.as_ref().map_or(0, |clip| {
                size_of::<SvgClip>() + clip.geometry.retained_bytes()
            })
            + self.mask.as_deref().map_or(0, SvgMask::retained_bytes)
            + self.filter.as_ref().map_or(0, |filter| {
                size_of_val(filter.effects.as_ref())
                    + filter
                        .effects
                        .iter()
                        .map(|effect| match effect {
                            PaintFilter::SvgGraph(graph) => graph.estimated_bytes(),
                            _ => 0,
                        })
                        .sum::<usize>()
            })
    }
}

#[derive(Clone, Debug)]
pub enum SvgClip {
    Path {
        shape: PaintShape,
        transform: LayoutTransform2D,
    },
    Mask(Arc<SvgMask>),
}

impl SvgClip {
    /// Bounds of the resolved clip in the caller's coordinate space. A
    /// compound clip uses the region shared by its mask and paint commands.
    fn bounds_quad(&self, parent: LayoutTransform2D) -> LayoutQuad {
        match self {
            Self::Path { shape, transform } => {
                parent.concatenate(*transform).map_rect(shape.bounds())
            }
            Self::Mask(mask) => parent.map_rect(mask.region),
        }
    }

    fn retained_bytes(&self) -> usize {
        match self {
            Self::Path {
                shape: PaintShape::Path(path),
                ..
            } => size_of_val(path.elements.as_slice()),
            Self::Path { .. } => 0,
            Self::Mask(mask) => mask.retained_bytes(),
        }
    }

    fn fragment_count(&self) -> usize {
        match self {
            Self::Path { .. } => 2,
            Self::Mask(mask) => mask.fragment_count().saturating_add(4),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SvgMask {
    /// maskUnits selects the region independently of maskContentUnits.
    pub region: LayoutRect,
    pub content_transform: LayoutTransform2D,
    pub source: SvgMaskSource,
}

#[derive(Clone, Debug)]
pub enum SvgMaskSource {
    Geometry(Arc<[SvgMaskShape]>),
    Scene(Arc<SvgMaskScene>),
}

#[derive(Debug)]
pub struct SvgMaskScene {
    scene: SvgPaintScene,
    uses_target_space: bool,
    filter: Option<PaintFilter>,
    retained_bytes: usize,
}

impl SvgMaskScene {
    /// The root transform places mask content in the target. The enclosing
    /// SvgMask keeps that mapping for replay when projection can stay local.
    pub fn from_input(
        mut scene: SvgSceneInput,
        size: LayoutSize,
        filter: Option<PaintFilter>,
    ) -> Option<Self> {
        let retained_bytes = size_of::<Self>().saturating_add(scene.estimated_bytes());
        // Non-scaling strokes are outlined in viewport units during projection.
        // A change in the target mapping changes those outlines.
        let uses_target_space = scene
            .children
            .iter()
            .any(SvgSceneNode::has_non_scaling_stroke);
        if !uses_target_space {
            scene.transform = LayoutTransform2D::IDENTITY;
        }
        let scene = scene.project(Some(size), false).0?;
        Some(Self {
            scene,
            uses_target_space,
            filter,
            retained_bytes,
        })
    }
}

impl SvgMask {
    fn for_target(
        self: Arc<Self>,
        region: LayoutRect,
        content_transform: LayoutTransform2D,
    ) -> Option<Arc<Self>> {
        if self.content_transform == content_transform {
            if self.region == region {
                return Some(self);
            }
        } else if matches!(&self.source, SvgMaskSource::Scene(scene) if scene.uses_target_space) {
            return None;
        }
        Some(Arc::new(Self {
            region,
            content_transform,
            source: self.source.clone(),
        }))
    }

    fn requires_raster_tiles(&self) -> bool {
        match &self.source {
            SvgMaskSource::Geometry(shapes) => {
                shapes.iter().any(SvgMaskShape::requires_raster_tiles)
            }
            SvgMaskSource::Scene(scene) => {
                scene.filter.is_some() || scene.scene.requires_raster_tiles()
            }
        }
    }

    fn fragment_count(&self) -> usize {
        match &self.source {
            SvgMaskSource::Geometry(shapes) => {
                shapes.iter().map(SvgMaskShape::fragment_count).sum()
            }
            SvgMaskSource::Scene(scene) => scene.scene.expanded_fragment_count(),
        }
    }

    fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + match &self.source {
                SvgMaskSource::Geometry(shapes) => {
                    size_of_val(shapes.as_ref())
                        + shapes
                            .iter()
                            .map(SvgMaskShape::retained_bytes)
                            .sum::<usize>()
                }
                SvgMaskSource::Scene(scene) => scene.retained_bytes,
            }
    }

    fn filter(&self) -> Option<PaintFilter> {
        match &self.source {
            SvgMaskSource::Geometry(_) => None,
            SvgMaskSource::Scene(scene) => scene.filter.clone(),
        }
    }

    fn paint(&self, snapshot: &mut PaintSnapshot, transform: LayoutTransform2D) {
        match &self.source {
            SvgMaskSource::Geometry(shapes) => {
                let transform = transform.concatenate(self.content_transform);
                for shape in shapes.as_ref() {
                    shape.paint(snapshot, transform);
                }
            }
            SvgMaskSource::Scene(scene) => {
                let placement = if scene.uses_target_space {
                    transform
                } else {
                    transform.concatenate(self.content_transform)
                };
                scene.scene.paint(snapshot, placement);
            }
        }
    }

    fn paint_over(
        &self,
        snapshot: &mut PaintSnapshot,
        transform: LayoutTransform2D,
        content: impl FnOnce(&mut PaintSnapshot),
    ) {
        Self::begin(snapshot, self.region, transform);
        content(snapshot);
        self.apply(snapshot, transform, LayoutTransform2D::IDENTITY);
    }

    fn begin(snapshot: &mut PaintSnapshot, region: LayoutRect, transform: LayoutTransform2D) {
        snapshot.push_fragment(PaintFragment::PushLayer {
            opacity: 1.0,
            blend_mode: PaintBlendMode::Normal,
            composite: crate::PaintCompositeMode::SrcOver,
            clip: PaintShape::rect(region),
            transform,
            filters: Box::default(),
        });
    }

    // Keep the layer clip in the consumer's coordinate space. Moving the
    // bounding-box scale into the layer transform changes raster rounding.
    fn layer_region(&self, to_content: LayoutTransform2D) -> LayoutRect {
        if to_content == LayoutTransform2D::IDENTITY {
            self.region
        } else {
            to_content.map_rect(self.region).bounding_rect()
        }
    }

    fn apply(
        &self,
        snapshot: &mut PaintSnapshot,
        transform: LayoutTransform2D,
        to_content: LayoutTransform2D,
    ) {
        snapshot.push_fragment(PaintFragment::PushLayer {
            opacity: 1.0,
            blend_mode: PaintBlendMode::Normal,
            composite: crate::PaintCompositeMode::DestIn,
            clip: PaintShape::rect(self.layer_region(to_content)),
            transform,
            filters: self.filter().into_iter().collect(),
        });
        self.paint(snapshot, transform.concatenate(to_content));
        snapshot.push_fragment(PaintFragment::PopLayer);
        snapshot.push_fragment(PaintFragment::PopLayer);
    }
}

#[derive(Clone, Debug)]
pub enum SvgMaskShape {
    Path {
        shape: PaintShape,
        transform: LayoutTransform2D,
        alpha: f32,
        fill_rule: PaintFillRule,
    },
    Text {
        text: Arc<SvgTextLayout>,
        transform: LayoutTransform2D,
    },
    Clipped {
        children: Arc<[SvgMaskShape]>,
        clip: Box<SvgClip>,
        transform: LayoutTransform2D,
    },
}

impl SvgMaskShape {
    fn requires_raster_tiles(&self) -> bool {
        let Self::Clipped { children, clip, .. } = self else {
            return false;
        };
        matches!(clip.as_ref(), SvgClip::Mask(mask) if mask.requires_raster_tiles())
            || children.iter().any(Self::requires_raster_tiles)
    }

    fn retained_bytes(&self) -> usize {
        match self {
            Self::Path {
                shape: PaintShape::Path(path),
                ..
            } => size_of_val(path.elements.as_slice()),
            Self::Path { .. } => 0,
            Self::Text { text, .. } => text.retained_bytes(),
            Self::Clipped { children, clip, .. } => {
                size_of_val(children.as_ref())
                    + clip.retained_bytes()
                    + children.iter().map(Self::retained_bytes).sum::<usize>()
            }
        }
    }

    fn fragment_count(&self) -> usize {
        match self {
            Self::Path { .. } => 1,
            Self::Text { text, .. } => text.paint_fragment_count(&[]),
            Self::Clipped { children, clip, .. } => {
                clip.fragment_count() + children.iter().map(Self::fragment_count).sum::<usize>()
            }
        }
    }

    fn paint(&self, snapshot: &mut PaintSnapshot, transform: LayoutTransform2D) {
        match self {
            Self::Path {
                shape,
                transform: local,
                alpha,
                fill_rule,
            } => {
                snapshot.push_fragment(PaintFragment::Fill {
                    shape: shape.clone(),
                    brush: PaintBrush::Solid(PaintColor::new(1.0, 1.0, 1.0, *alpha)),
                    transform: transform.concatenate(*local),
                    fill_rule: *fill_rule,
                });
            }
            Self::Text {
                text,
                transform: local,
            } => text.paint(snapshot, transform.concatenate(*local), &[]),
            Self::Clipped {
                children,
                clip,
                transform: local,
            } => {
                let clip_to_surface = transform.concatenate(*local);
                let paint_children = |snapshot: &mut PaintSnapshot| {
                    for child in children.as_ref() {
                        child.paint(snapshot, transform);
                    }
                };
                match clip.as_ref() {
                    SvgClip::Path {
                        shape,
                        transform: nested,
                    } => {
                        snapshot.push_fragment(PaintFragment::PushClip {
                            shape: shape.clone(),
                            transform: clip_to_surface.concatenate(*nested),
                        });
                        paint_children(snapshot);
                        snapshot.push_fragment(PaintFragment::PopLayer);
                    }
                    SvgClip::Mask(mask) => {
                        mask.paint_over(snapshot, clip_to_surface, paint_children)
                    }
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct SvgFilter {
    pub region: LayoutRect,
    pub effects: Arc<[PaintFilter]>,
}

pub fn svg_css_filter(
    style: &ComputedValues,
    viewport: SvgViewport,
    bounds: moli_svg::SvgGeometryBox,
) -> Option<SvgFilter> {
    let filters = crate::paint::filters::project_computed_filters(Some(style));
    if filters.effects.is_empty() {
        return None;
    }
    let bounds = LayoutRect::new(
        bounds.x as f32,
        bounds.y as f32,
        bounds.width as f32,
        bounds.height as f32,
    );
    // CSS filter functions operate on the ink, including strokes on paths
    // whose object bounds have a zero dimension.
    let viewport = LayoutRect::new(0.0, 0.0, viewport.width as f32, viewport.height as f32);
    let region = filter_source_region(bounds.union(viewport), &filters.effects);
    Some(SvgFilter {
        region,
        effects: filters.effects.into(),
    })
}

fn filter_source_region(region: LayoutRect, effects: &[PaintFilter]) -> LayoutRect {
    let outset = effects.iter().fold(0.0, |outset, effect| {
        outset
            + match *effect {
                PaintFilter::Blur(radius) => radius * moli_image::GAUSSIAN_BLUR_OUTSET,
                PaintFilter::Offset(offset) => offset.x.abs().max(offset.y.abs()),
                PaintFilter::DropShadow {
                    offset,
                    blur_radius,
                    ..
                } => {
                    blur_radius * moli_image::GAUSSIAN_BLUR_OUTSET
                        + offset.x.abs().max(offset.y.abs())
                }
                PaintFilter::SvgGraph(ref graph) => graph.maximum_outset(),
                _ => 0.0,
            }
    });
    LayoutRect::new(
        region.x - outset,
        region.y - outset,
        region.width + outset * 2.0,
        region.height + outset * 2.0,
    )
}

/// Keep the common solid paint inline and allocate only for a paint server.
#[derive(Clone, Debug)]
pub enum SvgBrush {
    Solid(PaintColor),
    Gradient(Arc<PaintBrush>),
    Pattern(Arc<SvgPattern>),
}

impl SvgBrush {
    fn requires_raster_tiles(&self) -> bool {
        matches!(self, Self::Pattern(pattern) if pattern.tile.scene.requires_raster_tiles())
    }

    pub fn from_gradient(brush: PaintBrush) -> Self {
        match brush {
            PaintBrush::Solid(color) => Self::Solid(color),
            gradient => Self::Gradient(Arc::new(gradient)),
        }
    }

    pub fn is_visible(&self) -> bool {
        match self {
            Self::Solid(color) => color.alpha > 0.0,
            Self::Gradient(_) | Self::Pattern(_) => true,
        }
    }

    fn retained_bytes(&self) -> usize {
        match self {
            Self::Solid(_) => 0,
            Self::Pattern(pattern) => pattern.retained_bytes,
            Self::Gradient(gradient) => {
                size_of::<PaintBrush>()
                    + match gradient.as_ref() {
                        PaintBrush::Solid(_) => 0,
                        PaintBrush::LinearGradient(gradient) => {
                            size_of_val(gradient.stops.as_slice())
                        }
                        PaintBrush::RadialGradient(gradient) => {
                            size_of_val(gradient.stops.as_slice())
                        }
                        PaintBrush::ConicGradient(gradient) => {
                            size_of_val(gradient.stops.as_slice())
                        }
                    }
            }
        }
    }

    fn snapshot_brush(&self) -> PaintBrush {
        match self {
            Self::Solid(color) => PaintBrush::Solid(*color),
            Self::Gradient(gradient) => gradient.as_ref().clone(),
            Self::Pattern(_) => unreachable!("SVG patterns paint a vector tile scene"),
        }
    }
}

#[derive(Debug)]
pub struct SvgPattern {
    tile: Arc<SvgResourceScene>,
    transform: LayoutTransform2D,
    start: [f64; 2],
    counts: [u32; 2],
    opacity: f32,
    retained_bytes: usize,
    fragment_count: usize,
}

impl SvgPattern {
    pub fn new(
        tile: SvgSceneInput,
        size: LayoutSize,
        transform: LayoutTransform2D,
        start: [f64; 2],
        counts: [u32; 2],
        opacity: f32,
    ) -> Option<Self> {
        Self::from_tile(
            SvgResourceScene::project(tile, size)?,
            transform,
            start,
            counts,
            opacity,
        )
    }

    fn from_tile(
        tile: Arc<SvgResourceScene>,
        transform: LayoutTransform2D,
        start: [f64; 2],
        counts: [u32; 2],
        opacity: f32,
    ) -> Option<Self> {
        let retained_bytes = size_of::<Self>().saturating_add(tile.retained_bytes);
        let [columns, rows] = counts;
        let placements = (columns as usize).saturating_mul(rows as usize);
        let fragment_count = tile.fragments_for(placements)?;
        Some(Self {
            tile,
            transform,
            start,
            counts,
            opacity,
            retained_bytes,
            fragment_count: fragment_count.saturating_add(5),
        })
    }

    fn paint(
        &self,
        snapshot: &mut PaintSnapshot,
        path: &PaintPath,
        transform: LayoutTransform2D,
        fill_rule: PaintFillRule,
    ) {
        let stencil = PaintShape::Path(path.clone());
        let even_odd = fill_rule == PaintFillRule::EvenOdd;
        let inking_bounds = PaintShape::rect(path.bounds);
        if even_odd || self.opacity < 1.0 {
            snapshot.push_fragment(PaintFragment::PushLayer {
                opacity: self.opacity,
                blend_mode: crate::PaintBlendMode::Normal,
                composite: crate::PaintCompositeMode::SrcOver,
                clip: if even_odd {
                    inking_bounds.clone()
                } else {
                    stencil.clone()
                },
                transform,
                filters: Box::default(),
            });
        } else {
            snapshot.push_fragment(PaintFragment::PushClip {
                shape: stencil.clone(),
                transform,
            });
        }
        let grid = transform.concatenate(self.transform);
        let size = self.tile.scene.size();
        let [columns, rows] = self.counts;
        for row in 0..rows {
            let y = self.start[1] + f64::from(row) * f64::from(size.height);
            for column in 0..columns {
                let x = self.start[0] + f64::from(column) * f64::from(size.width);
                let translation = LayoutTransform2D::new([1.0, 0.0, 0.0, 1.0, x, y]);
                self.tile
                    .scene
                    .paint(snapshot, grid.concatenate(translation));
            }
        }
        if even_odd {
            snapshot.push_fragment(PaintFragment::PushLayer {
                opacity: 1.0,
                blend_mode: crate::PaintBlendMode::Normal,
                composite: crate::PaintCompositeMode::DestIn,
                clip: inking_bounds,
                transform,
                filters: Box::default(),
            });
            snapshot.push_fragment(PaintFragment::Fill {
                shape: stencil,
                brush: PaintBrush::Solid(PaintColor::new(1.0, 1.0, 1.0, 1.0)),
                transform,
                fill_rule,
            });
            snapshot.push_fragment(PaintFragment::PopLayer);
        }
        snapshot.push_fragment(PaintFragment::PopLayer);
    }
}

/// Immutable styled SVG subtree in local SVG coordinates.
pub struct SvgSceneInput {
    pub transform: LayoutTransform2D,
    pub clips_overflow: bool,
    pub root_mask: Option<Arc<SvgMask>>,
    pub children: Vec<SvgSceneNode>,
}

pub enum SvgSceneNode {
    Shape(SvgShapeInput),
    Text {
        element_index: usize,
        transform: LayoutTransform2D,
        text: Arc<SvgTextLayout>,
        brushes: Arc<[SvgBrush]>,
        spans: Box<[SvgTextSpanGeometry]>,
        opacity: f32,
        blend: PaintBlendMode,
        effects: Option<Box<SvgEffects>>,
        /// Width of the element's own stroke, whether or not it is visible.
        stroke_width: f32,
    },
    Embedded {
        element_index: usize,
        transform: LayoutTransform2D,
        content: Box<SvgEmbeddedContent>,
    },
    Container {
        element_index: usize,
        transform: LayoutTransform2D,
        clip: Option<(LayoutRect, LayoutTransform2D)>,
        opacity: f32,
        blend: PaintBlendMode,
        effects: Option<Box<SvgEffects>>,
        children: SvgSceneChildren,
    },
}

/// A group's immutable children can be placed at a different index when an
/// earlier sibling changes the number of source records in the scene.
#[derive(Clone, Default)]
pub struct SvgSceneChildren {
    contents: Option<Arc<SvgSceneChildList>>,
    pub(crate) index_offset: isize,
}

struct SvgSceneChildList {
    nodes: Vec<SvgSceneNode>,
    retained_bytes: usize,
    bounds: OnceLock<Option<moli_svg::SvgGeometryBox>>,
}

impl From<Vec<SvgSceneNode>> for SvgSceneChildren {
    fn from(nodes: Vec<SvgSceneNode>) -> Self {
        Self {
            contents: (!nodes.is_empty()).then(|| {
                Arc::new(SvgSceneChildList {
                    retained_bytes: size_of::<SvgSceneChildList>() + scene_children_bytes(&nodes),
                    nodes,
                    bounds: OnceLock::new(),
                })
            }),
            index_offset: 0,
        }
    }
}

impl SvgSceneChildren {
    pub(crate) fn nodes(&self) -> &[SvgSceneNode] {
        self.contents.as_ref().map_or(&[], |list| &list.nodes)
    }

    fn retained_bytes(&self) -> usize {
        self.contents.as_ref().map_or(0, |list| list.retained_bytes)
    }

    pub(crate) fn bounds(&self) -> Option<moli_svg::SvgGeometryBox> {
        let list = self.contents.as_ref()?;
        *list.bounds.get_or_init(|| svg_children_bounds(&list.nodes))
    }

    fn transformed_bounds(&self, parent: LayoutTransform2D) -> Option<moli_svg::SvgGeometryBox> {
        let [a, b, c, d, e, f] = parent.coefficients;
        if [b, c] == [0.0, 0.0] {
            let bounds = self.bounds()?;
            let left = a * bounds.x + e;
            let right = a * (bounds.x + bounds.width) + e;
            let top = d * bounds.y + f;
            let bottom = d * (bounds.y + bounds.height) + f;
            return Some(moli_svg::SvgGeometryBox {
                x: left.min(right),
                y: top.min(bottom),
                width: (right - left).abs(),
                height: (bottom - top).abs(),
            });
        }
        svg_transformed_children_bounds(self.nodes(), parent)
    }
}

impl SvgSceneNode {
    fn has_non_scaling_stroke(&self) -> bool {
        match self {
            Self::Shape(shape) => shape
                .stroke
                .as_ref()
                .is_some_and(|stroke| stroke.non_scaling),
            Self::Container { children, .. } => {
                children.nodes().iter().any(Self::has_non_scaling_stroke)
            }
            _ => false,
        }
    }

    pub(crate) fn element_index(&self) -> usize {
        match self {
            Self::Shape(shape) => shape.element_index,
            Self::Text { element_index, .. }
            | Self::Embedded { element_index, .. }
            | Self::Container { element_index, .. } => *element_index,
        }
    }

    fn local_transform(&self) -> LayoutTransform2D {
        match self {
            Self::Shape(shape) => shape.transform,
            Self::Text { transform, .. }
            | Self::Embedded { transform, .. }
            | Self::Container { transform, .. } => *transform,
        }
    }

    /// Bounds in the node's user space, with the strokes of its shapes.
    fn stroked_bounds(&self, to_viewport: LayoutTransform2D) -> Option<LayoutRect> {
        match self {
            Self::Shape(shape) => shape.stroked_bounds(to_viewport),
            Self::Text {
                text, stroke_width, ..
            } => {
                let bounds = text.bounds();
                if bounds.width <= 0.0 || bounds.height <= 0.0 {
                    return Some(bounds);
                }

                // Chromium adds the whole width of a text stroke, not half.
                let outset = *stroke_width;
                Some(crate::overflow::outset_rect(
                    bounds, outset, outset, outset, outset,
                ))
            }
            Self::Embedded { content, .. } => Some(content.bounds),
            Self::Container { children, .. } => children
                .nodes()
                .iter()
                .filter_map(|child| {
                    let local = child.local_transform();
                    let bounds = child.stroked_bounds(to_viewport.concatenate(local))?;
                    Some(local.map_rect(bounds).bounding_rect())
                })
                .filter(|bounds| bounds.width > 0.0 && bounds.height > 0.0)
                .reduce(LayoutRect::union),
        }
    }

    fn clips(&self, parent: LayoutTransform2D, to_viewport: LayoutTransform2D) -> SvgNodeClips<'_> {
        let (viewport, effects) = match self {
            Self::Shape(shape) => (None, shape.effects.as_deref()),
            Self::Text { effects, .. } => (None, effects.as_deref()),
            Self::Container { clip, effects, .. } => (
                clip.map(|(rect, placement)| (rect, parent.concatenate(placement))),
                effects.as_deref(),
            ),
            Self::Embedded { content, .. } => {
                return SvgNodeClips {
                    viewport: content
                        .clips_overflow
                        .then_some((content.bounds, to_viewport)),
                    path: content.clip.as_deref().map(|clip| clip.place(to_viewport)),
                };
            }
        };
        SvgNodeClips {
            viewport,
            path: effects
                .and_then(|effects| effects.clip.as_ref())
                .map(|clip| clip.place(to_viewport)),
        }
    }

    pub(crate) fn retained_payload_bytes(&self) -> usize {
        match self {
            Self::Shape(shape) => shape.retained_bytes(),
            Self::Text {
                text,
                brushes,
                spans,
                effects,
                ..
            } => {
                text.retained_bytes()
                    + size_of_val(spans.as_ref())
                    + brushes.iter().map(SvgBrush::retained_bytes).sum::<usize>()
                    + effects.as_deref().map_or(0, SvgEffects::retained_bytes)
            }
            Self::Embedded { content, .. } => content.retained_bytes(),
            Self::Container {
                children, effects, ..
            } => {
                children.retained_bytes() + effects.as_deref().map_or(0, SvgEffects::retained_bytes)
            }
        }
    }
}

#[derive(Clone)]
pub struct SvgTextSpanGeometry {
    pub element_index: usize,
    pub range: std::ops::Range<usize>,
    pub bounds: LayoutRect,
    pub advance: f32,
}

/// Paint and placement of content within an SVG viewport.
#[derive(Clone)]
pub struct SvgEmbeddedContent {
    pub bounds: LayoutRect,
    pub clips_overflow: bool,
    pub clip: Option<Arc<SvgClipInstance>>,
    /// A geometry-only publication may shed its paint under decode pressure.
    pub snapshot: Option<Arc<PaintSnapshot>>,
    pub opacity: f32,
    pub blend: PaintBlendMode,
}

/// Local clip geometry shared by the elements that reference it. Only the
/// mapping into the consuming element's coordinates belongs to this instance.
#[derive(Clone, Debug)]
pub struct SvgClipInstance {
    pub geometry: Arc<SvgClip>,
    pub to_content: LayoutTransform2D,
}

impl SvgClipInstance {
    fn place(&self, content_to_viewport: LayoutTransform2D) -> SvgClipPlacement<'_> {
        SvgClipPlacement {
            instance: self,
            content_to_viewport,
        }
    }
}

impl SvgEmbeddedContent {
    pub fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + self.snapshot.as_ref().map_or(0, |snapshot| {
                size_of::<PaintSnapshot>()
                    + snapshot.fragments.capacity() * size_of::<PaintFragment>()
                    + snapshot.fonts.capacity() * size_of::<crate::PaintFontResource>()
                    + snapshot.images.capacity() * size_of::<crate::PaintImageResource>()
                    + snapshot.svg_images.capacity() * size_of::<crate::PaintSvgImageResource>()
            })
            + self.clip.as_deref().map_or(0, |clip| {
                size_of::<SvgClipInstance>() + size_of::<SvgClip>() + clip.geometry.retained_bytes()
            })
    }
}

#[derive(Default)]
pub struct SvgSceneGeometry {
    pub(crate) objects: Vec<(usize, LayoutQuad)>,
}

#[derive(Clone, Copy)]
pub(crate) struct SvgAncestorClip {
    pub(crate) rect: LayoutQuad,
    pub(crate) is_svg_root: bool,
}

#[derive(Clone, Copy)]
struct SvgClipPlacement<'a> {
    instance: &'a SvgClipInstance,
    content_to_viewport: LayoutTransform2D,
}

impl SvgClipPlacement<'_> {
    fn clip_to_viewport(self) -> LayoutTransform2D {
        self.content_to_viewport
            .concatenate(self.instance.to_content)
    }
}

/// Paint and spatial queries read the same clip geometry and placement.
#[derive(Default)]
struct SvgNodeClips<'a> {
    viewport: Option<(LayoutRect, LayoutTransform2D)>,
    path: Option<SvgClipPlacement<'a>>,
}

impl SvgSceneInput {
    /// The quad of an element with its stroke, in the SVG's viewport. Returns
    /// `None` for elements without a node of their own, such as a text span.
    pub(crate) fn stroked_quad(&self, element_index: usize) -> Option<LayoutQuad> {
        let mut nodes = self.children.as_slice();
        let mut index_offset = 0;
        let mut transform = self.transform;
        loop {
            // Nodes are in tree order, so the last one that does not start
            // after the element is the element or contains it.
            let index_of =
                |node: &SvgSceneNode| node.element_index().saturating_add_signed(index_offset);
            let after = nodes.partition_point(|node| index_of(node) <= element_index);
            let node = nodes.get(after.checked_sub(1)?)?;

            transform = transform.concatenate(node.local_transform());
            if index_of(node) == element_index {
                return Some(transform.map_rect(node.stroked_bounds(transform)?));
            }

            let SvgSceneNode::Container { children, .. } = node else {
                return None;
            };
            nodes = children.nodes();
            index_offset += children.index_offset;
        }
    }

    pub(crate) fn discard_embedded_paint(&mut self) {
        fn discard(nodes: &mut [SvgSceneNode]) {
            for node in nodes {
                match node {
                    SvgSceneNode::Embedded { content, .. } => content.snapshot = None,
                    SvgSceneNode::Container { children, .. } => {
                        if let Some(list) = children.contents.as_mut().and_then(Arc::get_mut) {
                            discard(&mut list.nodes);
                        }
                    }
                    _ => {}
                }
            }
        }
        discard(&mut self.children);
    }

    pub fn estimated_bytes(&self) -> usize {
        size_of::<Self>()
            + scene_children_bytes(&self.children)
            + self.root_mask.as_deref().map_or(0, SvgMask::retained_bytes)
    }

    pub(crate) fn try_for_each_embedded_placement(
        &self,
        mut visit: impl FnMut(usize, LayoutTransform2D, &[SvgAncestorClip]) -> Option<()>,
    ) -> Option<()> {
        fn walk(
            nodes: &[SvgSceneNode],
            index_offset: isize,
            transform: LayoutTransform2D,
            clips: &mut Vec<SvgAncestorClip>,
            visit: &mut impl FnMut(usize, LayoutTransform2D, &[SvgAncestorClip]) -> Option<()>,
        ) -> Option<()> {
            for node in nodes {
                if matches!(node, SvgSceneNode::Shape(_) | SvgSceneNode::Text { .. }) {
                    continue;
                }
                let index = node.element_index().saturating_add_signed(index_offset);
                let is_svg_root = index == 0;
                let local_to_viewport = transform.concatenate(node.local_transform());
                let placed = node.clips(transform, local_to_viewport);
                let previous_clip_count = clips.len();
                if let Some(path) = placed.path {
                    clips.push(SvgAncestorClip {
                        rect: path.instance.geometry.bounds_quad(path.clip_to_viewport()),
                        is_svg_root,
                    });
                }
                if let Some((rect, placement)) = placed.viewport {
                    clips.push(SvgAncestorClip {
                        rect: placement.map_rect(rect),
                        is_svg_root,
                    });
                }
                if let SvgSceneNode::Container { children, .. } = node {
                    walk(
                        children.nodes(),
                        index_offset + children.index_offset,
                        local_to_viewport,
                        clips,
                        visit,
                    )?;
                } else {
                    visit(index, local_to_viewport, clips)?;
                }
                clips.truncate(previous_clip_count);
            }
            Some(())
        }
        walk(
            &self.children,
            0,
            self.transform,
            &mut Vec::new(),
            &mut visit,
        )
    }

    pub fn project(
        &self,
        viewport: Option<LayoutSize>,
        collect_geometry: bool,
    ) -> (Option<SvgPaintScene>, SvgSceneGeometry) {
        let mut projection = SvgProjection {
            paint: viewport.map(|size| SvgPaintScene {
                size,
                clips_overflow: self.clips_overflow,
                overflow_clip: false,
                group_depth: 0,
                group_bounds: None,
                root_mask: self.root_mask.clone().map(|mask| (mask, self.transform)),
                requires_raster_tiles: false,
                commands: Vec::new(),
            }),
            geometry: collect_geometry.then(SvgSceneGeometry::default),
        };
        projection.project_children(&self.children, 0, self.transform);
        if let Some(paint) = &mut projection.paint {
            paint.requires_raster_tiles = self
                .root_mask
                .as_deref()
                .is_some_and(SvgMask::requires_raster_tiles)
                || paint
                    .commands
                    .iter()
                    .any(SvgPaintCommand::requires_raster_tiles);
        }
        (projection.paint, projection.geometry.unwrap_or_default())
    }
}

fn scene_children_bytes(children: &Vec<SvgSceneNode>) -> usize {
    children.capacity() * size_of::<SvgSceneNode>()
        + children
            .iter()
            .map(SvgSceneNode::retained_payload_bytes)
            .sum::<usize>()
}

/// Object bounds before paint effects, in the container's user space.
pub fn svg_children_bounds(children: &[SvgSceneNode]) -> Option<moli_svg::SvgGeometryBox> {
    svg_transformed_children_bounds(children, LayoutTransform2D::IDENTITY)
}

fn svg_transformed_children_bounds(
    children: &[SvgSceneNode],
    parent: LayoutTransform2D,
) -> Option<moli_svg::SvgGeometryBox> {
    children
        .iter()
        .filter_map(|node| match node {
            SvgSceneNode::Shape(shape) => {
                let transform = parent.concatenate(shape.transform);
                if transform == LayoutTransform2D::IDENTITY {
                    return shape.geometry.bounds;
                }
                let [a, b, c, d, e, f] = transform.coefficients;
                moli_svg::bounding_box_for_transformed_element(
                    &shape.geometry.element,
                    moli_svg::SvgMatrixComponents { a, b, c, d, e, f },
                )
            }
            SvgSceneNode::Text {
                text, transform, ..
            } => Some(svg_transformed_rect_bounds(
                text.bounds(),
                parent.concatenate(*transform),
            )),
            SvgSceneNode::Embedded {
                content, transform, ..
            } => Some(svg_transformed_rect_bounds(
                content.bounds,
                parent.concatenate(*transform),
            )),
            SvgSceneNode::Container {
                children,
                transform,
                ..
            } => children.transformed_bounds(parent.concatenate(*transform)),
        })
        .reduce(moli_svg::SvgGeometryBox::union)
}

fn svg_transformed_rect_bounds(
    bounds: LayoutRect,
    transform: LayoutTransform2D,
) -> moli_svg::SvgGeometryBox {
    let bounds = transform.map_rect(bounds).bounding_rect();
    moli_svg::SvgGeometryBox {
        x: bounds.x.into(),
        y: bounds.y.into(),
        width: bounds.width.into(),
        height: bounds.height.into(),
    }
}

struct SvgProjection {
    paint: Option<SvgPaintScene>,
    geometry: Option<SvgSceneGeometry>,
}

impl SvgProjection {
    fn project_children(
        &mut self,
        children: &[SvgSceneNode],
        index_offset: isize,
        parent: LayoutTransform2D,
    ) -> Option<LayoutRect> {
        children
            .iter()
            .filter_map(|child| self.project_child(child, index_offset, parent))
            .reduce(LayoutRect::union)
    }

    fn project_child(
        &mut self,
        child: &SvgSceneNode,
        index_offset: isize,
        parent: LayoutTransform2D,
    ) -> Option<LayoutRect> {
        let local = child.local_transform();
        let to_viewport = parent.concatenate(local);
        let clips = self
            .paint
            .as_ref()
            .map_or_else(SvgNodeClips::default, |_| child.clips(parent, to_viewport));
        let bounds = match child {
            SvgSceneNode::Shape(shape) => {
                let bounds = layout_rect(shape.geometry.bounds?);
                if let Some(paint) = &mut self.paint {
                    let layer = paint.begin_opacity_group(shape.opacity, shape.blend);
                    if let Some(effects) = shape.effects.as_deref() {
                        paint.begin_effects(effects, to_viewport, clips.path);
                    }
                    paint.add_shape(shape, bounds, to_viewport);
                    if let Some(effects) = shape.effects.as_deref() {
                        paint.end_effects(effects, to_viewport, clips.path);
                    }
                    paint.end_opacity_group(layer);
                }
                bounds
            }
            SvgSceneNode::Text {
                text,
                brushes,
                spans,
                opacity,
                blend,
                effects,
                ..
            } => {
                if let Some(geometry) = &mut self.geometry {
                    for span in spans {
                        let quad = to_viewport.map_rect(span.bounds);
                        geometry
                            .objects
                            .push((span.element_index.saturating_add_signed(index_offset), quad));
                    }
                }
                if let Some(paint) = &mut self.paint {
                    let layer = paint.begin_opacity_group(*opacity, *blend);
                    if let Some(effects) = effects.as_deref() {
                        paint.begin_effects(effects, to_viewport, clips.path);
                    }
                    paint.note_paint_bounds(text.ink_bounds(), to_viewport);
                    paint.commands.push(SvgPaintCommand::Text {
                        text: text.clone(),
                        brushes: brushes.clone(),
                        transform: to_viewport,
                    });
                    if let Some(effects) = effects.as_deref() {
                        paint.end_effects(effects, to_viewport, clips.path);
                    }
                    paint.end_opacity_group(layer);
                }
                text.bounds()
            }
            SvgSceneNode::Embedded { content, .. } => {
                if let (Some(paint), Some(snapshot)) = (&mut self.paint, &content.snapshot) {
                    let clip = clips.viewport.map(|(rect, _)| rect);
                    let ink_bounds = clip.unwrap_or_else(|| {
                        let size = snapshot.content_size;
                        LayoutRect::new(
                            0.0,
                            0.0,
                            size.width.max(content.bounds.width),
                            size.height.max(content.bounds.height),
                        )
                    });
                    paint.note_paint_bounds(ink_bounds, to_viewport);
                    if let Some(path) = clips.path {
                        paint.begin_clip(path);
                    }
                    paint.commands.push(SvgPaintCommand::Embedded {
                        snapshot: snapshot.clone(),
                        transform: to_viewport,
                        clip,
                        ink_bounds,
                        opacity: content.opacity,
                        blend: content.blend,
                    });
                    if let Some(path) = clips.path {
                        paint.end_clip(path);
                    }
                }
                content.bounds
            }
            SvgSceneNode::Container {
                opacity,
                blend,
                effects,
                children,
                ..
            } => {
                let layer = self
                    .paint
                    .as_mut()
                    .and_then(|paint| paint.begin_opacity_group(*opacity, *blend));
                if let Some(paint) = &mut self.paint
                    && let Some(effects) = effects.as_deref()
                {
                    paint.begin_effects(effects, to_viewport, clips.path);
                }
                if let Some(paint) = &mut self.paint
                    && let Some((rect, transform)) = clips.viewport
                {
                    paint
                        .commands
                        .push(SvgPaintCommand::PushViewport { rect, transform });
                }
                let bounds = self.project_children(
                    children.nodes(),
                    index_offset + children.index_offset,
                    to_viewport,
                );
                if let Some(paint) = &mut self.paint
                    && clips.viewport.is_some()
                {
                    paint.commands.push(SvgPaintCommand::PopClip);
                }
                if let Some(paint) = &mut self.paint {
                    if let Some(effects) = effects.as_deref() {
                        paint.end_effects(effects, to_viewport, clips.path);
                    }
                    paint.end_opacity_group(layer);
                }
                bounds?
            }
        };
        if let Some(geometry) = &mut self.geometry {
            geometry.objects.push((
                child.element_index().saturating_add_signed(index_offset),
                to_viewport.map_rect(bounds),
            ));
        }
        Some(local.map_rect(bounds).bounding_rect())
    }
}

impl SvgShapeInput {
    /// Chromium's estimate for the bounds of a stroked shape. Every path but a
    /// single straight line gets room for the longest miter, and every path and
    /// line gets room for square caps. An invisible stroke counts too.
    fn stroked_bounds(&self, to_viewport: LayoutTransform2D) -> Option<LayoutRect> {
        let bounds = layout_rect(self.geometry.bounds?);
        let visible = self
            .stroke
            .as_deref()
            .map(|stroke| (&stroke.style, stroke.non_scaling));
        let Some((style, non_scaling)) = visible.or_else(|| {
            let stroke = self.invisible_stroke.as_deref()?;
            stroke
                .has_paint
                .then_some((&stroke.style, stroke.non_scaling))
        }) else {
            return Some(bounds);
        };

        let (has_caps, has_joins) = match &self.geometry.element {
            SvgGeometryElement::Path { path } => {
                let is_line = matches!(
                    path.elements(),
                    [kurbo::PathEl::MoveTo(_), kurbo::PathEl::LineTo(_)]
                );
                (true, !is_line)
            }
            SvgGeometryElement::Polyline { points, closed } => (true, *closed || points.len() != 2),
            SvgGeometryElement::Line { .. } => (true, false),
            SvgGeometryElement::Circle { .. }
            | SvgGeometryElement::Ellipse { .. }
            | SvgGeometryElement::Rect { .. } => (false, false),
        };
        let has_square_caps = has_caps && style.start_cap == kurbo::Cap::Square;
        let has_miters = has_joins && style.join == kurbo::Join::Miter;
        let reach = if has_square_caps && !(has_miters && style.miter_limit >= SQRT_2) {
            SQRT_2
        } else if has_miters {
            style.miter_limit.max(1.0)
        } else {
            1.0
        };
        let outset = (style.width * 0.5 * reach) as f32;
        let expand = |rect| crate::overflow::outset_rect(rect, outset, outset, outset, outset);
        if !non_scaling {
            return Some(expand(bounds));
        }

        // This stroke keeps its width in the viewport.
        let Some(from_viewport) = to_viewport.inverse() else {
            return Some(bounds);
        };
        let Some(path_bounds) = self.geometry.control_bounds(to_viewport) else {
            return Some(bounds);
        };
        let in_viewport = expand(path_bounds);
        Some(bounds.union(from_viewport.map_rect(in_viewport).bounding_rect()))
    }

    pub fn retained_bytes(&self) -> usize {
        let geometry_bytes = size_of::<SvgShapeGeometry>()
            + match &self.geometry.element {
                SvgGeometryElement::Path { path } => size_of_val(path.elements()),
                SvgGeometryElement::Polyline { points, .. } => size_of_val(points.as_ref()),
                _ => 0,
            };
        geometry_bytes
            + self.fill.retained_bytes()
            + self
                .markers
                .as_deref()
                .map_or(0, SvgShapeMarkers::retained_bytes)
            + self
                .effects
                .as_deref()
                .map_or(0, SvgEffects::retained_bytes)
            + self.stroke.as_ref().map_or(0, |stroke| {
                size_of::<SvgShapeStroke>()
                    + stroke.brush.retained_bytes()
                    + stroke.style.dash_pattern.capacity() * size_of::<f64>()
            })
            + self.invisible_stroke.as_deref().map_or(0, |stroke| {
                size_of::<SvgInvisibleStroke>()
                    + stroke.style.dash_pattern.capacity() * size_of::<f64>()
            })
    }
}

impl PartialEq for SvgPaintScene {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

struct OpacityGroup {
    index: usize,
    outer_bounds: Option<LayoutRect>,
}

/// Immutable SVG image input that can produce a scene for its actual viewport.
pub trait SvgImageSource: std::fmt::Debug + Send + Sync {
    fn metadata(&self) -> moli_image::SvgImageMetadata;
    fn layout(&self, viewport: LayoutSize) -> Option<Arc<SvgPaintScene>>;
}

impl PartialEq for dyn SvgImageSource {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::addr_eq(self, other)
    }
}

impl SvgPaintScene {
    /// Effects or nested SVG images that need the raster snapshot's tile path.
    pub fn requires_raster_tiles(&self) -> bool {
        self.requires_raster_tiles
    }

    pub fn size(&self) -> LayoutSize {
        self.size
    }

    pub fn clips_viewport(&self) -> bool {
        self.clips_overflow
    }

    /// Append the vector image as a self-contained paint fragment stream.
    /// The image viewport and root mask are isolated from the host's pixels.
    pub fn paint_image(&self, snapshot: &mut PaintSnapshot, transform: LayoutTransform2D) {
        let Some((mask, local)) = &self.root_mask else {
            self.paint(snapshot, transform);
            return;
        };
        mask.paint_over(snapshot, transform.concatenate(*local), |snapshot| {
            self.paint(snapshot, transform)
        });
    }

    pub(crate) fn paint_root_mask(
        &self,
        snapshot: &mut PaintSnapshot,
        transform: LayoutTransform2D,
    ) -> bool {
        let Some((mask, local)) = &self.root_mask else {
            return false;
        };
        let transform = transform.concatenate(*local);
        snapshot.push_fragment(PaintFragment::PushLayer {
            opacity: 1.0,
            blend_mode: crate::PaintBlendMode::Normal,
            composite: crate::PaintCompositeMode::SrcOver,
            clip: PaintShape::rect(mask.region),
            transform,
            filters: mask.filter().into_iter().collect(),
        });
        mask.paint(snapshot, transform);
        snapshot.push_fragment(PaintFragment::PopLayer);
        true
    }

    fn expanded_fragment_count(&self) -> usize {
        let brush_fragments = |brush: &SvgBrush| match brush {
            SvgBrush::Pattern(pattern) => pattern.fragment_count,
            _ => 1,
        };
        self.commands.iter().fold(2usize, |total, command| {
            let fragments = match command {
                SvgPaintCommand::Shape(shape) => shape
                    .markers
                    .as_deref()
                    .map_or(0, SvgShapeMarkers::fragment_count)
                    .saturating_add(brush_fragments(&shape.fill))
                    .saturating_add(
                        shape
                            .stroke
                            .as_ref()
                            .map_or(0, |stroke| brush_fragments(&stroke.brush)),
                    ),
                SvgPaintCommand::Text { text, brushes, .. } => text.paint_fragment_count(brushes),
                SvgPaintCommand::Embedded { snapshot, .. } => {
                    snapshot.fragments.len().saturating_add(4)
                }
                SvgPaintCommand::ApplyMask { mask, .. } => mask.fragment_count().saturating_add(3),
                SvgPaintCommand::PushFilter { .. } | SvgPaintCommand::PopFilter => 2,
                _ => 1,
            };
            total.saturating_add(fragments)
        })
    }

    fn add_shape(
        &mut self,
        input: &SvgShapeInput,
        bounds: LayoutRect,
        transform: LayoutTransform2D,
    ) {
        if input.fill.is_visible() || input.stroke.is_some() || input.markers.is_some() {
            let Some(path) = input.geometry.paint_path() else {
                return;
            };
            let stroke_path = input.stroke.as_ref().and_then(|stroke| {
                use kurbo::Shape;
                if !stroke.non_scaling && matches!(stroke.brush, SvgBrush::Solid(_)) {
                    return None;
                }
                let geometry_path = moli_svg::geometry_path(&input.geometry.element)?;
                let viewport_space = kurbo::Affine::new(transform.coefficients);
                if !matches!(stroke.brush, SvgBrush::Solid(_)) {
                    let outline = if stroke.non_scaling {
                        let inverse = transform.inverse()?;
                        kurbo::Affine::new(inverse.coefficients)
                            * svg_stroke_outline(viewport_space * geometry_path, &stroke.style)
                    } else {
                        svg_stroke_outline(geometry_path, &stroke.style)
                    };
                    let bounds = outline.bounding_box();
                    return Some(Box::new(SvgStrokePaintPath::Outline(
                        paint_path_for_svg_geometry(
                            &outline,
                            LayoutRect::new(
                                bounds.x0 as f32,
                                bounds.y0 as f32,
                                bounds.width() as f32,
                                bounds.height() as f32,
                            ),
                        ),
                    )));
                }
                if stroke.non_scaling {
                    let path = viewport_space * geometry_path;
                    let bounds = path.bounding_box();
                    Some(Box::new(SvgStrokePaintPath::Viewport(
                        paint_path_for_svg_geometry(
                            &path,
                            LayoutRect::new(
                                bounds.x0 as f32,
                                bounds.y0 as f32,
                                bounds.width() as f32,
                                bounds.height() as f32,
                            ),
                        ),
                    )))
                } else {
                    None
                }
            });
            let outset = input.stroke.as_deref().map_or(0.0, stroke_outset);
            match stroke_path.as_deref() {
                Some(SvgStrokePaintPath::Viewport(stroked)) => {
                    self.note_paint_bounds(
                        expand_stroke_bounds(stroked.bounds, outset),
                        LayoutTransform2D::IDENTITY,
                    );
                    self.note_paint_bounds(bounds, transform);
                }
                Some(SvgStrokePaintPath::Outline(outline)) => {
                    self.note_paint_bounds(bounds.union(outline.bounds), transform);
                }
                None => self.note_paint_bounds(expand_stroke_bounds(bounds, outset), transform),
            }
            if let Some(markers) = &input.markers {
                for marker in &markers.definitions {
                    let size = marker.content.scene.size();
                    let bounds = LayoutRect::new(0.0, 0.0, size.width, size.height);
                    for placement in &marker.placements {
                        self.note_paint_bounds(bounds, transform.concatenate(*placement));
                    }
                }
            }
            self.commands.push(SvgPaintCommand::Shape(SvgPaintShape {
                path,
                transform,
                fill: input.fill.clone(),
                fill_rule: input.fill_rule,
                stroke: input.stroke.clone(),
                stroke_path,
                markers: input.markers.clone(),
                crisp_edges: input.crisp_edges
                    && matches!(
                        input.geometry.element,
                        SvgGeometryElement::Rect {
                            rx: 0.0,
                            ry: 0.0,
                            ..
                        }
                    ),
            }));
        }
    }

    fn begin_effects(
        &mut self,
        effects: &SvgEffects,
        transform: LayoutTransform2D,
        clip: Option<SvgClipPlacement<'_>>,
    ) {
        if let Some(mask) = &effects.mask {
            self.commands.push(SvgPaintCommand::PushMask {
                region: mask.region,
                transform,
            });
        }
        if let Some(clip) = clip {
            self.begin_clip(clip);
        }
        if let Some(filter) = &effects.filter {
            self.note_paint_bounds(filter.region, transform);
            self.commands.push(SvgPaintCommand::PushFilter {
                filter: filter.clone(),
                transform,
            });
        }
    }

    fn end_effects(
        &mut self,
        effects: &SvgEffects,
        transform: LayoutTransform2D,
        clip: Option<SvgClipPlacement<'_>>,
    ) {
        if effects.filter.is_some() {
            self.commands.push(SvgPaintCommand::PopFilter);
        }
        if let Some(clip) = clip {
            self.end_clip(clip);
        }
        if let Some(mask) = &effects.mask {
            self.commands.push(SvgPaintCommand::ApplyMask {
                mask: mask.clone(),
                to_content: LayoutTransform2D::IDENTITY,
                transform,
            });
        }
    }

    fn begin_clip(&mut self, clip: SvgClipPlacement<'_>) {
        self.commands.push(SvgPaintCommand::PushClip {
            clip: clip.instance.clone(),
            transform: clip.content_to_viewport,
        });
    }

    fn end_clip(&mut self, clip: SvgClipPlacement<'_>) {
        self.commands.push(match clip.instance.geometry.as_ref() {
            SvgClip::Path { .. } => SvgPaintCommand::PopClip,
            SvgClip::Mask(mask) => SvgPaintCommand::ApplyMask {
                mask: mask.clone(),
                transform: clip.content_to_viewport,
                to_content: clip.instance.to_content,
            },
        });
    }

    fn begin_opacity_group(&mut self, opacity: f32, blend: PaintBlendMode) -> Option<OpacityGroup> {
        (opacity < 1.0 || blend != PaintBlendMode::Normal).then(|| {
            let group = OpacityGroup {
                index: self.commands.len(),
                outer_bounds: self.group_bounds.take(),
            };
            self.group_depth += 1;
            self.commands.push(SvgPaintCommand::PushOpacity {
                bounds: LayoutRect::ZERO,
                opacity,
                blend,
            });
            group
        })
    }

    fn end_opacity_group(&mut self, group: Option<OpacityGroup>) {
        let Some(group) = group else {
            return;
        };
        let bounds = self.group_bounds.take();
        self.group_depth -= 1;
        self.group_bounds = match (group.outer_bounds, bounds, self.group_depth) {
            (Some(outer), Some(group), _) => Some(outer.union(group)),
            (None, Some(group), 1..) => Some(group),
            (outer, _, _) => outer,
        };
        if let Some(bounds) = bounds {
            let SvgPaintCommand::PushOpacity {
                bounds: group_bounds,
                ..
            } = &mut self.commands[group.index]
            else {
                unreachable!("opacity group records its push command");
            };
            *group_bounds = bounds;
            self.commands.push(SvgPaintCommand::PopOpacity);
        } else {
            self.commands.truncate(group.index);
        }
    }

    fn note_paint_bounds(&mut self, bounds: LayoutRect, transform: LayoutTransform2D) {
        let check_overflow = self.clips_overflow && !self.overflow_clip;
        if self.group_depth == 0 && !check_overflow {
            return;
        }
        let bounds = transform.map_rect(bounds).bounding_rect();
        if check_overflow {
            self.overflow_clip = bounds.x < 0.0
                || bounds.y < 0.0
                || bounds.right() > self.size.width
                || bounds.bottom() > self.size.height;
        }
        if self.group_depth != 0 {
            self.group_bounds = Some(
                self.group_bounds
                    .map_or(bounds, |group| group.union(bounds)),
            );
        }
    }

    pub(crate) fn paint(&self, snapshot: &mut PaintSnapshot, transform: LayoutTransform2D) {
        if self.overflow_clip {
            snapshot.push_fragment(PaintFragment::PushClip {
                shape: PaintShape::rect(LayoutRect::new(
                    0.0,
                    0.0,
                    self.size.width,
                    self.size.height,
                )),
                transform,
            });
        }
        for command in &self.commands {
            match command {
                SvgPaintCommand::Shape(shape) => shape.paint(snapshot, transform),
                SvgPaintCommand::Text {
                    text,
                    brushes,
                    transform: local,
                } => text.paint(snapshot, transform.concatenate(*local), brushes),
                SvgPaintCommand::PushViewport {
                    rect,
                    transform: local,
                } => {
                    snapshot.push_fragment(PaintFragment::PushClip {
                        shape: PaintShape::rect(*rect),
                        transform: transform.concatenate(*local),
                    });
                }
                SvgPaintCommand::PushClip {
                    clip,
                    transform: local,
                } => match clip.geometry.as_ref() {
                    SvgClip::Path {
                        shape,
                        transform: path,
                    } => {
                        snapshot.push_fragment(PaintFragment::PushClip {
                            shape: shape.clone(),
                            transform: transform
                                .concatenate(local.concatenate(clip.to_content).concatenate(*path)),
                        });
                    }
                    SvgClip::Mask(mask) => {
                        SvgMask::begin(
                            snapshot,
                            mask.layer_region(clip.to_content),
                            transform.concatenate(*local),
                        );
                    }
                },
                SvgPaintCommand::PopClip => snapshot.push_fragment(PaintFragment::PopLayer),
                SvgPaintCommand::PushFilter {
                    filter,
                    transform: local,
                } => {
                    let transform = transform.concatenate(*local);
                    snapshot.push_fragment(PaintFragment::PushClip {
                        shape: PaintShape::rect(filter.region),
                        transform,
                    });
                    let source_region = filter_source_region(filter.region, &filter.effects);
                    snapshot.push_fragment(PaintFragment::PushLayer {
                        opacity: 1.0,
                        blend_mode: crate::PaintBlendMode::Normal,
                        composite: crate::PaintCompositeMode::SrcOver,
                        clip: PaintShape::rect(source_region),
                        transform,
                        filters: Box::from(filter.effects.as_ref()),
                    });
                }
                SvgPaintCommand::PopFilter => {
                    snapshot.push_fragment(PaintFragment::PopLayer);
                    snapshot.push_fragment(PaintFragment::PopLayer);
                }
                SvgPaintCommand::PushOpacity {
                    bounds,
                    opacity,
                    blend,
                } => {
                    snapshot.push_fragment(PaintFragment::PushLayer {
                        opacity: *opacity,
                        blend_mode: *blend,
                        composite: crate::PaintCompositeMode::SrcOver,
                        clip: PaintShape::rect(*bounds),
                        transform,
                        filters: Box::default(),
                    });
                }
                SvgPaintCommand::PopOpacity => snapshot.push_fragment(PaintFragment::PopLayer),
                SvgPaintCommand::Embedded {
                    snapshot: content,
                    transform: local,
                    clip,
                    ink_bounds,
                    opacity,
                    blend,
                } => {
                    let transform = transform.concatenate(*local);
                    if *opacity < 1.0 || *blend != PaintBlendMode::Normal {
                        snapshot.push_fragment(PaintFragment::PushLayer {
                            opacity: *opacity,
                            blend_mode: *blend,
                            composite: crate::PaintCompositeMode::SrcOver,
                            clip: PaintShape::rect(*ink_bounds),
                            transform,
                            filters: Box::default(),
                        });
                    }
                    snapshot.append_subtree_snapshot(content.as_ref().clone(), *clip, transform);
                    if *opacity < 1.0 || *blend != PaintBlendMode::Normal {
                        snapshot.push_fragment(PaintFragment::PopLayer);
                    }
                }
                SvgPaintCommand::PushMask {
                    region,
                    transform: local,
                } => {
                    SvgMask::begin(snapshot, *region, transform.concatenate(*local));
                }
                SvgPaintCommand::ApplyMask {
                    mask,
                    transform: local,
                    to_content,
                } => {
                    mask.apply(snapshot, transform.concatenate(*local), *to_content);
                }
            }
        }
        if self.overflow_clip {
            snapshot.push_fragment(PaintFragment::PopLayer);
        }
    }
}

fn stroke_outset(stroke: &SvgShapeStroke) -> f32 {
    (stroke.style.width * 0.5 * stroke.style.miter_limit.max(1.5)) as f32
}

fn expand_stroke_bounds(bounds: LayoutRect, outset: f32) -> LayoutRect {
    LayoutRect::new(
        bounds.x - outset,
        bounds.y - outset,
        bounds.width + 2.0 * outset,
        bounds.height + 2.0 * outset,
    )
}

fn paint_text_with_brush(
    snapshot: &mut PaintSnapshot,
    mut run: PaintGlyphRun,
    fill: &SvgBrush,
    bounds: LayoutRect,
    transform: LayoutTransform2D,
) {
    snapshot.push_fragment(PaintFragment::PushLayer {
        opacity: 1.0,
        blend_mode: crate::PaintBlendMode::Normal,
        composite: crate::PaintCompositeMode::SrcOver,
        clip: PaintShape::rect(bounds),
        transform,
        filters: Box::default(),
    });
    if let SvgBrush::Pattern(pattern) = fill {
        let rect = kurbo::Rect::new(
            bounds.x.into(),
            bounds.y.into(),
            bounds.right().into(),
            bounds.bottom().into(),
        );
        use kurbo::Shape;
        let path = paint_path_for_svg_geometry(&rect.to_path(0.1), bounds);
        pattern.paint(snapshot, &path, transform, PaintFillRule::NonZero);
    } else {
        snapshot.push_fragment(PaintFragment::Fill {
            shape: PaintShape::rect(bounds),
            brush: fill.snapshot_brush(),
            transform,
            fill_rule: PaintFillRule::NonZero,
        });
    }
    // The mask must cover the whole source layer, including antialiased
    // edges of its clip. Reusing the source clip leaves a colored fringe.
    let mask_bounds = crate::overflow::outset_rect(
        transform.map_rect(bounds).bounding_rect(),
        2.0,
        2.0,
        2.0,
        2.0,
    );
    snapshot.push_fragment(PaintFragment::PushLayer {
        opacity: 1.0,
        blend_mode: crate::PaintBlendMode::Normal,
        composite: crate::PaintCompositeMode::DestIn,
        clip: PaintShape::rect(mask_bounds),
        transform: LayoutTransform2D::IDENTITY,
        filters: Box::default(),
    });
    // The mask glyphs supply alpha coverage for the paint server.
    run.text = None;
    snapshot.push_fragment(PaintFragment::GlyphRun(run));
    snapshot.push_fragment(PaintFragment::PopLayer);
    snapshot.push_fragment(PaintFragment::PopLayer);
}

impl SvgPaintShape {
    fn paint(&self, snapshot: &mut PaintSnapshot, viewport_to_surface: LayoutTransform2D) {
        let transform = viewport_to_surface.concatenate(self.transform);
        let stroke = |snapshot: &mut PaintSnapshot, stroke: &SvgShapeStroke| match self
            .stroke_path
            .as_deref()
        {
            Some(SvgStrokePaintPath::Outline(outline)) => {
                if let SvgBrush::Pattern(pattern) = &stroke.brush {
                    pattern.paint(snapshot, outline, transform, PaintFillRule::NonZero);
                } else {
                    snapshot.push_fragment(PaintFragment::Fill {
                        shape: PaintShape::Path(outline.clone()),
                        brush: stroke.brush.snapshot_brush(),
                        transform,
                        fill_rule: PaintFillRule::NonZero,
                    });
                }
            }
            Some(SvgStrokePaintPath::Viewport(path)) => {
                snapshot.push_fragment(stroke.paint_solid(path.clone(), viewport_to_surface));
            }
            None if matches!(stroke.brush, SvgBrush::Solid(_)) => {
                snapshot.push_fragment(stroke.paint_solid((*self.path).clone(), transform));
            }
            None => {}
        };
        let fill = |snapshot: &mut PaintSnapshot| {
            if let SvgBrush::Pattern(pattern) = &self.fill {
                pattern.paint(snapshot, &self.path, transform, self.fill_rule);
            } else if self.fill.is_visible() {
                let mut shape = PaintShape::Path((*self.path).clone());
                let mut placement = transform;
                if self.crisp_edges && matches!(self.fill, SvgBrush::Solid(_)) {
                    let [_, b, c, _, _, _] = transform.coefficients;
                    if b == 0.0
                        && c == 0.0
                        && let Some(rect) = snapshot
                            .pixel_grid()
                            .snap_rect(transform.map_rect(self.path.bounds).bounding_rect())
                    {
                        shape = PaintShape::rect(rect);
                        placement = LayoutTransform2D::IDENTITY;
                    }
                }
                snapshot.push_fragment(PaintFragment::Fill {
                    shape,
                    brush: self.fill.snapshot_brush(),
                    transform: placement,
                    fill_rule: self.fill_rule,
                });
            }
        };
        if let Some(markers) = &self.markers {
            use style::values::specified::svg::PaintOrder;
            for phase in markers.order {
                match phase {
                    PaintOrder::Fill => fill(snapshot),
                    PaintOrder::Stroke => {
                        if let Some(style) = &self.stroke {
                            stroke(snapshot, style);
                        }
                    }
                    PaintOrder::Markers => markers.paint(snapshot, transform),
                    PaintOrder::Normal => {
                        unreachable!("normal SVG paint order is expanded before projection")
                    }
                }
            }
        } else {
            if let Some(style) = &self.stroke
                && style.paint_first
            {
                stroke(snapshot, style);
            }
            fill(snapshot);
            if let Some(style) = &self.stroke
                && !style.paint_first
            {
                stroke(snapshot, style);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct SvgShapeStroke {
    pub style: kurbo::Stroke,
    pub brush: SvgBrush,
    pub paint_first: bool,
    pub non_scaling: bool,
}

#[derive(Clone, Debug)]
pub struct SvgInvisibleStroke {
    pub style: kurbo::Stroke,
    pub non_scaling: bool,
    /// False for `stroke: none`, which can receive events but has no extent.
    pub has_paint: bool,
}

impl SvgShapeStroke {
    fn paint_solid(&self, path: PaintPath, transform: LayoutTransform2D) -> PaintFragment {
        let SvgBrush::Solid(color) = self.brush else {
            unreachable!("gradient SVG strokes use the stroked outline");
        };
        let style = &self.style;
        let cap = |cap| match cap {
            kurbo::Cap::Butt => PaintLineCap::Butt,
            kurbo::Cap::Round => PaintLineCap::Round,
            kurbo::Cap::Square => PaintLineCap::Square,
        };
        PaintFragment::Stroke(PaintStroke {
            path,
            color,
            width: style.width as f32,
            join: match style.join {
                kurbo::Join::Miter => PaintLineJoin::Miter,
                kurbo::Join::Round => PaintLineJoin::Round,
                kurbo::Join::Bevel => PaintLineJoin::Bevel,
            },
            start_cap: cap(style.start_cap),
            end_cap: cap(style.end_cap),
            miter_limit: style.miter_limit as f32,
            dash_pattern: style
                .dash_pattern
                .iter()
                .map(|value| *value as f32)
                .collect(),
            dash_offset: style.dash_offset as f32,
            transform,
        })
    }
}

pub fn paint_path_for_svg_geometry(path: &kurbo::BezPath, bounds: LayoutRect) -> PaintPath {
    use kurbo::PathEl;
    let point = |p: kurbo::Point| LayoutPoint::new(p.x as f32, p.y as f32);
    let elements = path
        .elements()
        .iter()
        .map(|element| match *element {
            PathEl::MoveTo(p) => PaintPathElement::MoveTo(point(p)),
            PathEl::LineTo(p) => PaintPathElement::LineTo(point(p)),
            PathEl::QuadTo(p1, p) => PaintPathElement::QuadTo(point(p1), point(p)),
            PathEl::CurveTo(p1, p2, p) => PaintPathElement::CubicTo(point(p1), point(p2), point(p)),
            PathEl::ClosePath => PaintPathElement::Close,
        })
        .collect();
    PaintPath { elements, bounds }
}

fn svg_stroke_outline(path: kurbo::BezPath, style: &kurbo::Stroke) -> kurbo::BezPath {
    kurbo::stroke(path, style, &kurbo::StrokeOpts::default(), 0.1)
}

pub fn svg_blend_mode(style: &ComputedValues) -> PaintBlendMode {
    crate::style::stylo_blend_mode(style.clone_mix_blend_mode())
}

pub fn svg_stroke_width(style: &ComputedValues, viewport: SvgViewport) -> Option<f64> {
    let SVGWidth::LengthPercentage(width) = style.clone_stroke_width() else {
        return None;
    };
    let width = viewport.resolve_computed_length(style, "stroke-width", &width.0);
    (width.is_finite() && width > 0.0).then_some(width)
}

pub fn resolve_svg_stroke(
    style: &ComputedValues,
    viewport: SvgViewport,
    geometry: &SvgGeometryElement,
    path_length: Option<f64>,
) -> Option<kurbo::Stroke> {
    use kurbo::Shape;
    resolve_svg_stroke_style(style, viewport, || {
        path_length.map_or(1.0, |path_length| {
            let length = moli_svg::geometry_path(geometry).map_or(0.0, |path| path.perimeter(1e-6));
            if length == 0.0 {
                0.0
            } else {
                (length / path_length).min(f64::from(f32::MAX))
            }
        })
    })
}

pub fn resolve_svg_stroke_style(
    style: &ComputedValues,
    viewport: SvgViewport,
    dash_scale: impl FnOnce() -> f64,
) -> Option<kurbo::Stroke> {
    use style::properties::generated::longhands::{
        stroke_linecap::computed_value::T as LineCap,
        stroke_linejoin::computed_value::T as LineJoin,
    };

    let used_length = |value| viewport.resolve_computed_length(style, "stroke-width", value);
    let width = svg_stroke_width(style, viewport)?;
    let cap = match style.clone_stroke_linecap() {
        LineCap::Butt => kurbo::Cap::Butt,
        LineCap::Round => kurbo::Cap::Round,
        LineCap::Square => kurbo::Cap::Square,
    };
    let join = match style.clone_stroke_linejoin() {
        LineJoin::Miter => kurbo::Join::Miter,
        LineJoin::Round => kurbo::Join::Round,
        LineJoin::Bevel => kurbo::Join::Bevel,
    };
    let mut stroke = kurbo::Stroke::new(width)
        .with_caps(cap)
        .with_join(join)
        .with_miter_limit(f64::from(style.clone_stroke_miterlimit().0));
    let SVGStrokeDashArray::Values(dashes) = style.clone_stroke_dasharray() else {
        return None;
    };
    let SVGLength::LengthPercentage(offset) = style.clone_stroke_dashoffset() else {
        return None;
    };
    let dash_scale = if dashes.is_empty() { 1.0 } else { dash_scale() };
    let dash_length =
        |value| (used_length(value) * dash_scale).clamp(f64::from(f32::MIN), f64::from(f32::MAX));
    stroke
        .dash_pattern
        .extend(dashes.iter().map(|entry| dash_length(&entry.0)));
    if stroke.dash_pattern.iter().all(|length| *length == 0.0) {
        stroke.dash_pattern.clear();
    } else if !stroke.dash_pattern.len().is_multiple_of(2) {
        stroke
            .dash_pattern
            .extend(dashes.iter().map(|entry| dash_length(&entry.0)));
    }
    stroke.dash_offset = dash_length(&offset);
    stroke.is_finite().then_some(stroke)
}

pub fn svg_stroke_contains(
    geometry: &SvgGeometryElement,
    style: &kurbo::Stroke,
    point: SvgGeometryPoint,
    non_scaling_transform: Option<LayoutTransform2D>,
) -> bool {
    use kurbo::Shape;
    if !point.x.is_finite() || !point.y.is_finite() {
        return false;
    }
    let Some(mut path) = moli_svg::geometry_path(geometry) else {
        return false;
    };
    let mut point = kurbo::Point::new(point.x, point.y);
    if let Some(transform) = non_scaling_transform {
        let [a, b, c, d, _, _] = transform.coefficients;
        let transform = kurbo::Affine::new([a, b, c, d, 0.0, 0.0]);
        path.apply_affine(transform);
        point = transform * point;
    }
    if !style.dash_pattern.is_empty()
        && path.perimeter(0.1) / style.dash_pattern.iter().sum::<f64>() > 65_536.0
    {
        // A small dash interval on a long path can expand to millions of outlines.
        return false;
    }
    let outline = svg_stroke_outline(path, style);
    moli_svg::path_contains(&outline, point, SvgFillRule::NonZero)
}

fn layout_rect(bounds: moli_svg::SvgGeometryBox) -> LayoutRect {
    LayoutRect::new(
        bounds.x as f32,
        bounds.y as f32,
        bounds.width as f32,
        bounds.height as f32,
    )
}

/// Dimensions of the current SVG viewport in user units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgViewport {
    pub width: f64,
    pub height: f64,
    origin: [f32; 2],
}

impl SvgViewport {
    pub fn new(width: f64, height: f64) -> Self {
        Self {
            width,
            height,
            origin: [0.0, 0.0],
        }
    }

    pub fn from_view_box(view_box: SvgViewBox) -> Option<Self> {
        let [x, y, width, height] = view_box.0;
        (width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0).then_some(Self {
            width: width.into(),
            height: height.into(),
            origin: [x, y],
        })
    }

    /// Map viewBox user coordinates to this viewport's local coordinates.
    pub fn view_box_transform(
        self,
        view_box: SvgViewBox,
        aspect_ratio: SvgAspectRatio,
    ) -> Option<LayoutTransform2D> {
        let user_space = Self::from_view_box(view_box)?;
        let [x, y, _, _] = view_box.0.map(f64::from);
        let scale_x = self.width / user_space.width;
        let scale_y = self.height / user_space.height;
        let transform = if aspect_ratio.align == SvgAlign::None {
            LayoutTransform2D::new([scale_x, 0.0, 0.0, scale_y, -x * scale_x, -y * scale_y])
        } else {
            let scale = if aspect_ratio.slice {
                scale_x.max(scale_y)
            } else {
                scale_x.min(scale_y)
            };
            let spare_x = self.width - scale * user_space.width;
            let spare_y = self.height - scale * user_space.height;
            let (align_x, align_y) = match aspect_ratio.align {
                SvgAlign::XMinYMin => (0.0, 0.0),
                SvgAlign::XMidYMin => (0.5, 0.0),
                SvgAlign::XMaxYMin => (1.0, 0.0),
                SvgAlign::XMinYMid => (0.0, 0.5),
                SvgAlign::XMidYMid => (0.5, 0.5),
                SvgAlign::XMaxYMid => (1.0, 0.5),
                SvgAlign::XMinYMax => (0.0, 1.0),
                SvgAlign::XMidYMax => (0.5, 1.0),
                SvgAlign::XMaxYMax => (1.0, 1.0),
                SvgAlign::None => unreachable!(),
            };
            LayoutTransform2D::new([
                scale,
                0.0,
                0.0,
                scale,
                spare_x * align_x - x * scale,
                spare_y * align_y - y * scale,
            ])
        };
        (self.width > 0.0 && self.height > 0.0 && transform.is_finite()).then_some(transform)
    }

    pub fn percentage_basis(self, attribute: &str) -> f64 {
        match attribute {
            "x" | "x1" | "x2" | "cx" | "fx" | "rx" | "width" | "markerWidth" | "refX" => self.width,
            "y" | "y1" | "y2" | "cy" | "fy" | "ry" | "height" | "markerHeight" | "refY" => {
                self.height
            }
            _ => self.width.hypot(self.height) / std::f64::consts::SQRT_2,
        }
    }

    fn resolve_computed_length(
        self,
        style: &ComputedValues,
        attribute: &str,
        value: &LengthPercentage,
    ) -> f64 {
        let zoom = style.effective_zoom;
        let basis = zoom.zoom(self.percentage_basis(attribute) as f32);
        f64::from(zoom.unzoom(value.resolve(CSSPixelLength::new(basis)).px()))
    }
}

pub fn resolve_svg_transform(
    style: &ComputedValues,
    viewport: SvgViewport,
    bounds: impl FnOnce() -> Option<moli_svg::SvgGeometryBox>,
) -> Option<LayoutTransform2D> {
    use style::values::computed::{Perspective, Rotate, Scale, TransformBox, Translate};
    let box_style = style.get_box();
    if box_style.transform.0.is_empty()
        && matches!(box_style.translate, Translate::None)
        && matches!(box_style.rotate, Rotate::None)
        && matches!(box_style.scale, Scale::None)
        && matches!(box_style.perspective, Perspective::None)
    {
        return Some(LayoutTransform2D::IDENTITY);
    }
    let reference = match style.clone_transform_box() {
        TransformBox::ViewBox => LayoutRect::new(
            viewport.origin[0],
            viewport.origin[1],
            viewport.width as f32,
            viewport.height as f32,
        ),
        TransformBox::FillBox | TransformBox::ContentBox => layout_rect(bounds()?),
        TransformBox::StrokeBox | TransformBox::BorderBox => return None,
    };
    resolve_svg_transform_in_box(style, reference)
}

/// The outer SVG image has a viewport box even outside an HTML layout tree.
pub fn resolve_svg_image_transform(
    style: &ComputedValues,
    size: LayoutSize,
) -> Option<LayoutTransform2D> {
    resolve_svg_transform_in_box(style, LayoutRect::new(0.0, 0.0, size.width, size.height))
}

fn resolve_svg_transform_in_box(
    style: &ComputedValues,
    reference: LayoutRect,
) -> Option<LayoutTransform2D> {
    let zoom = style.effective_zoom;
    let resolved = crate::style::resolve_stylo_2d_transform(
        style.get_box(),
        LayoutRect::new(
            zoom.zoom(reference.x),
            zoom.zoom(reference.y),
            zoom.zoom(reference.width),
            zoom.zoom(reference.height),
        ),
    );
    if resolved.has_unsupported_3d {
        return None;
    }
    let mut transform = resolved.transform;
    let unzoom = f64::from(zoom.unzoom(1.0));
    transform.coefficients[4] *= unzoom;
    transform.coefficients[5] *= unzoom;
    Some(transform)
}

#[test]
fn svg_view_box_uses_the_same_origin_and_aspect_ratio_for_each_viewport_mapping() {
    let viewport = SvgViewport::new(100.0, 100.0);
    let view_box = SvgViewBox([10.0, 20.0, 100.0, 50.0]);
    for (aspect_ratio, expected) in [
        ("xMidYMid meet", [1.0, 0.0, 0.0, 1.0, -10.0, 5.0]),
        ("xMaxYMin slice", [2.0, 0.0, 0.0, 2.0, -120.0, -40.0]),
        ("none", [1.0, 0.0, 0.0, 2.0, -10.0, -40.0]),
    ] {
        let transform = viewport
            .view_box_transform(view_box, aspect_ratio.parse().unwrap())
            .unwrap();
        assert_eq!(transform.coefficients, expected);
    }
    assert!(
        viewport
            .view_box_transform(SvgViewBox([0.0, 0.0, 0.0, 1.0]), SvgAspectRatio::default())
            .is_none()
    );
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SvgUsedLength {
    Length(f64),
    Auto,
}

/// Returns the used CSS value for geometry properties supported by the
/// cascade. Lengths with their own SVG attribute semantics use the caller's
/// typed attribute input.
pub fn resolve_svg_geometry_length(
    style: &ComputedValues,
    viewport: SvgViewport,
    property: SvgPropertyId,
) -> Option<SvgUsedLength> {
    use SvgPropertyId::*;
    let value = match property {
        X => style.clone_x(),
        Y => style.clone_y(),
        Cx => style.clone_cx(),
        Cy => style.clone_cy(),
        R => style.clone_r().0,
        Rx | Ry => {
            let radius = if property == Rx {
                style.clone_rx()
            } else {
                style.clone_ry()
            };
            let LengthPercentageOrAuto::LengthPercentage(radius) = radius else {
                return Some(SvgUsedLength::Auto);
            };
            radius.0
        }
        Width | Height => {
            let size = if property == Width {
                style.clone_width()
            } else {
                style.clone_height()
            };
            let Size::LengthPercentage(length) = size else {
                return Some(SvgUsedLength::Auto);
            };
            length.0
        }
        _ => return None,
    };
    Some(SvgUsedLength::Length(viewport.resolve_computed_length(
        style,
        property.name().local_name,
        &value,
    )))
}

/// The used SVG positioning rectangle of embedded CSS content.
pub fn svg_positioning_rect(style: &ComputedValues, viewport: SvgViewport) -> Option<LayoutRect> {
    let used = |property| match resolve_svg_geometry_length(style, viewport, property)? {
        SvgUsedLength::Length(value) => Some(value as f32),
        SvgUsedLength::Auto => Some(0.0),
    };
    let [x, y, width, height] = [
        used(SvgPropertyId::X)?,
        used(SvgPropertyId::Y)?,
        used(SvgPropertyId::Width)?,
        used(SvgPropertyId::Height)?,
    ];
    [x, y, width, height]
        .into_iter()
        .all(f32::is_finite)
        .then_some(LayoutRect::new(x, y, width.max(0.0), height.max(0.0)))
}

pub fn resolve_absolute_svg_length(value: f64, unit: SvgLengthUnit) -> Option<f64> {
    let pixels = match unit {
        SvgLengthUnit::Number | SvgLengthUnit::Px => value,
        SvgLengthUnit::Cm => value * 96.0 / 2.54,
        SvgLengthUnit::Mm => value * 96.0 / 25.4,
        SvgLengthUnit::Q => value * 96.0 / 101.6,
        SvgLengthUnit::In => value * 96.0,
        SvgLengthUnit::Pt => value * 96.0 / 72.0,
        SvgLengthUnit::Pc => value * 16.0,
        _ => return None,
    };
    Some(pixels)
}

pub fn resolve_svg_length(
    value: f64,
    unit: SvgLengthUnit,
    basis: f64,
    context: CssNumericContext,
) -> Option<f64> {
    if let Some(value) = resolve_absolute_svg_length(value, unit) {
        return Some(value);
    }
    match unit {
        SvgLengthUnit::Percentage => Some(value * basis / 100.0),
        SvgLengthUnit::Ems | SvgLengthUnit::Ic => context.font_size_px.map(|basis| value * basis),
        SvgLengthUnit::Exs | SvgLengthUnit::Ch => {
            context.font_size_px.map(|basis| value * basis * 0.5)
        }
        SvgLengthUnit::Rem => context.root_font_size_px.map(|basis| value * basis),
        SvgLengthUnit::Lh | SvgLengthUnit::Rlh => context.line_height_px.map(|basis| value * basis),
        SvgLengthUnit::Cap => context.font_size_px.map(|basis| value * basis * 0.7),
        SvgLengthUnit::Vw => context.viewport_width_px.map(|basis| value * basis / 100.0),
        SvgLengthUnit::Vh => context
            .viewport_height_px
            .map(|basis| value * basis / 100.0),
        SvgLengthUnit::Vmin => {
            Some(value * context.viewport_width_px?.min(context.viewport_height_px?) / 100.0)
        }
        SvgLengthUnit::Vmax => {
            Some(value * context.viewport_width_px?.max(context.viewport_height_px?) / 100.0)
        }
        SvgLengthUnit::Number
        | SvgLengthUnit::Px
        | SvgLengthUnit::Cm
        | SvgLengthUnit::Mm
        | SvgLengthUnit::Q
        | SvgLengthUnit::In
        | SvgLengthUnit::Pt
        | SvgLengthUnit::Pc => unreachable!("absolute SVG length handled above"),
    }
}
