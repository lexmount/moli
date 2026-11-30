use std::{collections::HashMap, ops::Range};

use moli_layout::{
    PaintCompositeMode, PaintFilter, PaintFragment, PaintGlyphRun, PaintSnapshot, PaintTileSource,
    PaintTransform2D,
};
use peniko::kurbo::{Affine, Rect, Shape as _};

use super::{
    RasterBufferLayout, RasterDamage, RasterRegion,
    ink::{TextInk, TextInkBuilder},
};
use crate::geometry::{device_transform, finite_nonnegative, to_backend_path, to_backend_rect};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct ChunkKey {
    event: Option<u64>,
    occurrence: usize,
}

struct Chunk {
    key: ChunkKey,
    commands: Range<usize>,
    bounds: Bounds,
    children: Vec<Chunk>,
    moves_pixels: bool,
}

#[derive(Clone, Copy)]
enum Bounds {
    Empty,
    Region(RasterRegion),
    Unbounded,
}

impl Bounds {
    fn include(&mut self, next: Self) {
        *self = match (*self, next) {
            (Self::Unbounded, _) | (_, Self::Unbounded) => Self::Unbounded,
            (Self::Empty, next) => next,
            (current, Self::Empty) => current,
            (Self::Region(current), Self::Region(next)) => Self::Region(current.union(next)),
        };
    }

    fn clipped(self, clip: Self) -> Self {
        match (self, clip) {
            (Self::Empty, _) | (_, Self::Empty) => Self::Empty,
            (Self::Unbounded, bounds) | (bounds, Self::Unbounded) => bounds,
            (Self::Region(bounds), Self::Region(clip)) => {
                bounds.intersection(clip).map_or(Self::Empty, Self::Region)
            }
        }
    }

    fn intersects(self, region: RasterRegion) -> bool {
        match self {
            Self::Empty => false,
            Self::Region(bounds) => bounds.intersection(region).is_some(),
            Self::Unbounded => true,
        }
    }
}

struct Scope {
    opening: usize,
    content: Bounds,
    event: Option<u64>,
    children: Option<ChunkList>,
    moves_pixels: bool,
}

#[derive(Default)]
struct ChunkList {
    chunks: Vec<Chunk>,
    occurrences: HashMap<Option<u64>, usize>,
}

impl ChunkList {
    fn push(
        &mut self,
        event: Option<u64>,
        commands: Range<usize>,
        bounds: Bounds,
        children: Vec<Chunk>,
        moves_pixels: bool,
    ) {
        let occurrence = self.occurrences.entry(event).or_default();
        self.chunks.push(Chunk {
            key: ChunkKey {
                event,
                occurrence: *occurrence,
            },
            commands,
            bounds,
            children,
            moves_pixels,
        });
        *occurrence += 1;
    }
}

pub(super) struct DisplayChunks(Vec<Chunk>, Option<TextInk>);

#[derive(Debug)]
pub struct SceneDamageSample {
    pub reason: &'static str,
    pub kind: &'static str,
    pub event: Option<u64>,
    pub commands: usize,
    pub viewport_pixels: u64,
}

#[derive(Default)]
pub(super) struct ChunkChanges {
    pub(super) unchanged: usize,
    pub(super) invalidated: usize,
    pub(super) broad: bool,
    pub(super) refined_clips: usize,
    pub(super) samples: Vec<SceneDamageSample>,
    trace_viewport: Option<RasterRegion>,
}

impl DisplayChunks {
    /// Replay complete compositing groups with their original clip edges.
    pub(super) fn build_with_ink(
        snapshot: &PaintSnapshot,
        dimensions: RasterBufferLayout,
        measurer: &mut anyrender_vello_cpu::GlyphMeasurer,
        previous: Option<(&PaintSnapshot, &Self)>,
    ) -> Self {
        let previous = previous.and_then(|(snapshot, chunks)| Some((snapshot, chunks.1.as_ref()?)));
        Self::collect(
            snapshot,
            dimensions,
            Some(TextInkBuilder::new(measurer, previous)),
        )
    }

    pub(super) fn text_ink_counts(&self) -> (usize, usize) {
        self.1
            .as_ref()
            .map_or((0, 0), |ink| (ink.measured, ink.reused))
    }

    fn collect(
        snapshot: &PaintSnapshot,
        dimensions: RasterBufferLayout,
        mut text_ink: Option<TextInkBuilder<'_>>,
    ) -> Self {
        use PaintFragment::*;

        let spatial_damage = text_ink.is_some();
        let mut event_start = 0;
        let mut scopes: Vec<Scope> = Vec::new();
        let mut top = ChunkList::default();
        let mut anchors = snapshot.retained_chunk_anchors.iter().peekable();
        let mut event = None;
        let geometry = DeviceBounds {
            scale: f64::from(snapshot.surface.device_scale),
            dimensions,
        };
        for (index, fragment) in snapshot.fragments.iter().enumerate() {
            while let Some(&&(offset, identity)) = anchors.peek() {
                if offset > index {
                    break;
                }
                event = Some(identity);
                event_start = offset;
                anchors.next();
            }
            let (start, bounds, anchor, children_for_chunk, moves_pixels) = match fragment {
                PushLayer { .. } | PushClip { .. } => {
                    let preserve_children = scopes.len() < 32
                        && (matches!(fragment, PushClip { .. })
                            || spatial_damage && local_layer(fragment)
                            || pointwise_color_layer(fragment))
                        && scopes.last().is_none_or(|scope| scope.children.is_some());
                    scopes.push(Scope {
                        opening: index,
                        content: Bounds::Empty,
                        event,
                        children: preserve_children.then(ChunkList::default),
                        moves_pixels: nonlocal_command(fragment),
                    });
                    continue;
                }
                PopLayer => {
                    let Scope {
                        opening,
                        content,
                        event,
                        children,
                        moves_pixels,
                    } = scopes.pop().expect("validated paint scopes");
                    let bounds = geometry.scope(&snapshot.fragments[opening], content);
                    (
                        opening,
                        bounds,
                        event,
                        children.map_or_else(Vec::new, |list| list.chunks),
                        moves_pixels,
                    )
                }
                fragment => {
                    let ink = text_ink.as_mut().and_then(|ink| {
                        ink.bounds(
                            (event, index - event_start),
                            snapshot,
                            index,
                            geometry.scale,
                        )
                    });
                    let bounds = match ink {
                        Some(Ok(Some(device))) => geometry.rect(device, Affine::IDENTITY),
                        Some(Ok(None)) => Bounds::Empty,
                        Some(Err(())) => Bounds::Unbounded,
                        None => geometry.draw(snapshot, fragment),
                    };
                    (index, bounds, event, Vec::new(), nonlocal_command(fragment))
                }
            };
            if let Some(parent) = scopes.last_mut() {
                parent.content.include(bounds);
                parent.moves_pixels |= moves_pixels;
                if let Some(children) = &mut parent.children {
                    children.push(
                        anchor,
                        start..index + 1,
                        bounds,
                        children_for_chunk,
                        moves_pixels,
                    );
                }
            } else {
                top.push(
                    anchor,
                    start..index + 1,
                    bounds,
                    children_for_chunk,
                    moves_pixels,
                );
            }
        }
        Self(top.chunks, text_ink.map(TextInkBuilder::finish))
    }

    pub(super) fn diff(
        &self,
        old: &PaintSnapshot,
        next: &Self,
        new: &PaintSnapshot,
        dimensions: RasterBufferLayout,
        trace_viewport: Option<RasterRegion>,
    ) -> (RasterDamage, ChunkChanges) {
        let mut changes = ChunkChanges {
            trace_viewport,
            ..ChunkChanges::default()
        };
        if old.surface != new.surface || old.canvas_color != new.canvas_color {
            changes.broad = true;
            changes.sample(
                "whole-scene",
                if old.surface == new.surface {
                    "canvas"
                } else {
                    "surface"
                },
                None,
                0,
                Bounds::Unbounded,
            );
            return (RasterDamage::Full, changes);
        }

        let mut regions = Vec::new();
        let mut diff = ChunkDiff {
            old,
            new,
            geometry: DeviceBounds {
                scale: f64::from(new.surface.device_scale),
                dimensions,
            },
            changes: &mut changes,
            regions: &mut regions,
            spatial_damage: self.1.is_some() && next.1.is_some(),
        };
        diff.children(&self.0, &next.0, Bounds::Unbounded);
        let damage = if changes.broad {
            RasterDamage::Full
        } else {
            RasterDamage::Regions(regions)
        };
        (damage, changes)
    }

    /// Replay selected descendants in paint order, keeping their scope and
    /// compositing boundaries and the original offsets for filter identities.
    pub(super) fn visible_ranges(&self, regions: &[RasterRegion]) -> Vec<Range<usize>> {
        let mut ranges = Vec::new();
        select_visible_chunks(&self.0, regions, &mut ranges);
        ranges
    }
}

fn append_range(ranges: &mut Vec<Range<usize>>, commands: Range<usize>) {
    if let Some(previous) = ranges.last_mut()
        && previous.end == commands.start
    {
        previous.end = commands.end;
    } else {
        ranges.push(commands);
    }
}

fn select_visible_chunks(
    chunks: &[Chunk],
    regions: &[RasterRegion],
    ranges: &mut Vec<Range<usize>>,
) {
    for chunk in chunks {
        if !regions
            .iter()
            .any(|&region| chunk.bounds.intersects(region))
        {
            continue;
        }
        if !chunk.children.is_empty() {
            let commands = &chunk.commands;
            append_range(ranges, commands.start..commands.start + 1);
            select_visible_chunks(&chunk.children, regions, ranges);
            append_range(ranges, commands.end - 1..commands.end);
        } else {
            append_range(ranges, chunk.commands.clone());
        }
    }
}

fn pointwise_color_layer(fragment: &PaintFragment) -> bool {
    matches!(
        fragment,
        PaintFragment::PushLayer { filter: Some(filter), .. }
            if super::super::is_software_color_filter(filter)
    )
}

struct ChunkDiff<'a> {
    old: &'a PaintSnapshot,
    new: &'a PaintSnapshot,
    geometry: DeviceBounds,
    changes: &'a mut ChunkChanges,
    regions: &'a mut Vec<RasterRegion>,
    spatial_damage: bool,
}

impl ChunkDiff<'_> {
    fn children(&mut self, before: &[Chunk], after: &[Chunk], clip: Bounds) {
        let mut remaining: HashMap<_, _> = before
            .iter()
            .enumerate()
            .map(|(index, chunk)| (chunk.key, index))
            .collect();
        let mut next_order = 0;
        for chunk in after {
            let Some(index) = remaining.remove(&chunk.key) else {
                self.invalidate(self.new, chunk, "added", clip);
                continue;
            };
            let previous = &before[index];
            let same_order = index >= next_order;
            if same_order && self.commands_match(previous, chunk) {
                self.changes.unchanged += 1;
            } else if same_order && let Some(local_clip) = self.stable_scope_clip(previous, chunk) {
                self.changes.refined_clips += 1;
                self.children(
                    &previous.children,
                    &chunk.children,
                    clip.clipped(local_clip),
                );
            } else if same_order
                && self.spatial_damage
                && self.moved_rect_clip(previous, chunk, clip)
            {
                self.changes.refined_clips += 1;
            } else {
                let reason = if same_order { "changed" } else { "reordered" };
                self.invalidate(self.old, previous, reason, clip);
                self.invalidate(self.new, chunk, reason, clip);
            }
            next_order = next_order.max(index + 1);
        }
        for index in remaining.into_values() {
            self.invalidate(self.old, &before[index], "removed", clip);
        }
    }

    fn commands_match(&self, before: &Chunk, after: &Chunk) -> bool {
        before.commands.len() == after.commands.len()
            && before
                .commands
                .clone()
                .zip(after.commands.clone())
                .all(|(a, b)| {
                    same_paint_command(
                        self.old,
                        &self.old.fragments[a],
                        self.new,
                        &self.new.fragments[b],
                    )
                })
    }

    fn stable_scope_clip(&self, before: &Chunk, after: &Chunk) -> Option<Bounds> {
        if before.children.is_empty() || after.children.is_empty() {
            return None;
        }
        let opening = &self.new.fragments[after.commands.start];
        if &self.old.fragments[before.commands.start] != opening {
            return None;
        }
        match opening {
            PaintFragment::PushClip { shape, transform } => {
                Some(self.geometry.shape(shape, *transform))
            }
            PaintFragment::PushLayer {
                clip, transform, ..
            } if self.spatial_damage && local_layer(opening) => {
                Some(self.geometry.shape(clip, *transform))
            }
            _ => None,
        }
    }

    /// Both rectangle interiors have full clip coverage. Only their edges
    /// and child edits can change pixels when descendants use local sampling.
    fn moved_rect_clip(&mut self, before: &Chunk, after: &Chunk, clip: Bounds) -> bool {
        if before.children.is_empty()
            || after.children.is_empty()
            || before.moves_pixels
            || after.moves_pixels
        {
            return false;
        }
        let (Some(old_rect), Some(new_rect)) = (
            self.geometry
                .rect_clip(&self.old.fragments[before.commands.start]),
            self.geometry
                .rect_clip(&self.new.fragments[after.commands.start]),
        ) else {
            return false;
        };
        let interior = old_rect.intersect(new_rect);
        let Some(interior) = self.geometry.rect_region(
            interior.x0.ceil() + 2.0,
            interior.y0.ceil() + 2.0,
            interior.x1.floor() - 2.0,
            interior.y1.floor() - 2.0,
        ) else {
            return false;
        };
        for chunk in [before, after] {
            if let Bounds::Region(outer) = clip.clipped(chunk.bounds) {
                invalidate_outside(outer, interior, self.changes, self.regions);
            } else if matches!(clip.clipped(chunk.bounds), Bounds::Unbounded) {
                // A rectangle clip always bounds its content in device space.
                return false;
            }
        }
        self.children(
            &before.children,
            &after.children,
            clip.clipped(Bounds::Region(interior)),
        );
        true
    }

    fn invalidate(
        &mut self,
        snapshot: &PaintSnapshot,
        chunk: &Chunk,
        reason: &'static str,
        clip: Bounds,
    ) {
        let bounds = clip.clipped(chunk.bounds);
        if self.changes.trace_viewport.is_some() {
            self.changes.sample(
                reason,
                fragment_kind(&snapshot.fragments[chunk.commands.start]),
                chunk.key.event,
                chunk.commands.len(),
                bounds,
            );
        }
        self.changes.invalidate(bounds, self.regions);
    }
}

fn local_layer(fragment: &PaintFragment) -> bool {
    matches!(
        fragment,
        PaintFragment::PushLayer {
            composite: PaintCompositeMode::SrcOver,
            filter: None,
            ..
        }
    )
}

fn nonlocal_command(fragment: &PaintFragment) -> bool {
    match fragment {
        // The SVG backend can create its own filters, underneath this clip.
        PaintFragment::SvgImage(_) => true,
        PaintFragment::Tiles(tiles) => matches!(tiles.source, PaintTileSource::Svg(..)),
        PaintFragment::TextShadow(shadow) => crate::scene::text_shadow_blur(shadow) > 0.0,
        PaintFragment::PushLayer { filter, .. } => filter.is_some(),
        _ => false,
    }
}

fn invalidate_outside(
    outer: RasterRegion,
    interior: RasterRegion,
    changes: &mut ChunkChanges,
    regions: &mut Vec<RasterRegion>,
) {
    let Some(overlap) = outer.intersection(interior) else {
        changes.invalidate(Bounds::Region(outer), regions);
        return;
    };
    let right = outer.x + outer.width;
    let bottom = outer.y + outer.height;
    let common_right = overlap.x + overlap.width;
    let common_bottom = overlap.y + overlap.height;
    for (x, y, width, height) in [
        (outer.x, outer.y, outer.width, overlap.y - outer.y),
        (outer.x, common_bottom, outer.width, bottom - common_bottom),
        (outer.x, overlap.y, overlap.x - outer.x, overlap.height),
        (
            common_right,
            overlap.y,
            right - common_right,
            overlap.height,
        ),
    ] {
        if width != 0 && height != 0 {
            changes.invalidate(
                Bounds::Region(RasterRegion {
                    x,
                    y,
                    width,
                    height,
                }),
                regions,
            );
        }
    }
}

fn fragment_kind(fragment: &PaintFragment) -> &'static str {
    use PaintFragment::*;
    match fragment {
        PushClip { .. } => "clip",
        PushLayer {
            filter: Some(PaintFilter::Blur(_)),
            ..
        } => "blur",
        PushLayer {
            filter: Some(PaintFilter::DropShadow { .. }),
            ..
        } => "drop-shadow",
        PushLayer {
            filter: Some(_), ..
        } => "filter",
        PushLayer { .. } => "isolated-layer",
        Fill { .. } => "fill",
        Stroke(_) => "stroke",
        Border { .. } => "border",
        BoxShadow(_) => "box-shadow",
        Image(_) => "image",
        Tiles(_) => "tiles",
        SvgImage(_) => "svg",
        GlyphRun(_) => "glyphs",
        TextShadow(_) => "text-shadow",
        TextDecoration(_) => "text-decoration",
        PopLayer => "pop",
    }
}

impl ChunkChanges {
    fn sample(
        &mut self,
        reason: &'static str,
        kind: &'static str,
        event: Option<u64>,
        commands: usize,
        bounds: Bounds,
    ) {
        const MAX_SAMPLES: usize = 12;
        let Some(viewport) = self.trace_viewport else {
            return;
        };
        let Bounds::Region(overlap) = bounds.clipped(Bounds::Region(viewport)) else {
            return;
        };
        let viewport_pixels = u64::from(overlap.width) * u64::from(overlap.height);
        let index = self
            .samples
            .partition_point(|sample| sample.viewport_pixels >= viewport_pixels);
        if index < MAX_SAMPLES {
            if self.samples.len() == MAX_SAMPLES {
                self.samples.pop();
            }
            self.samples.insert(
                index,
                SceneDamageSample {
                    reason,
                    kind,
                    event,
                    commands,
                    viewport_pixels,
                },
            );
        }
    }

    fn invalidate(&mut self, bounds: Bounds, regions: &mut Vec<RasterRegion>) {
        self.invalidated += 1;
        match bounds {
            Bounds::Empty => {}
            Bounds::Region(region) if !self.broad => regions.push(region),
            Bounds::Region(_) => {}
            Bounds::Unbounded => {
                self.broad = true;
                regions.clear();
            }
        }
    }
}

struct DeviceBounds {
    scale: f64,
    dimensions: RasterBufferLayout,
}

impl DeviceBounds {
    fn rect(&self, local: Rect, transform: Affine) -> Bounds {
        let rect = transform.transform_rect_bbox(local);
        let device = [
            rect.x0.floor() - 2.0,
            rect.y0.floor() - 2.0,
            rect.x1.ceil() + 2.0,
            rect.y1.ceil() + 2.0,
        ];
        if !device.iter().all(|position| position.is_finite()) {
            return Bounds::Unbounded;
        }
        let [x0, y0, x1, y1] = device;
        self.rect_region(x0, y0, x1, y1)
            .map_or(Bounds::Empty, Bounds::Region)
    }

    fn rect_region(&self, x0: f64, y0: f64, x1: f64, y1: f64) -> Option<RasterRegion> {
        let width = f64::from(self.dimensions.width);
        let height = f64::from(self.dimensions.height);
        let x = x0.clamp(0.0, width) as u32;
        let y = y0.clamp(0.0, height) as u32;
        let right = x1.clamp(0.0, width) as u32;
        let bottom = y1.clamp(0.0, height) as u32;
        if x < right && y < bottom {
            Some(RasterRegion {
                x,
                y,
                width: right - x,
                height: bottom - y,
            })
        } else {
            None
        }
    }

    fn rect_clip(&self, fragment: &PaintFragment) -> Option<Rect> {
        let PaintFragment::PushClip {
            shape: moli_layout::PaintShape::Rect(rect),
            transform,
        } = fragment
        else {
            return None;
        };
        let transform = device_transform(*transform, self.scale);
        let [a, b, c, d, e, f] = transform.as_coeffs();
        if b != 0.0
            || c != 0.0
            || a == 0.0
            || d == 0.0
            || ![a, d, e, f].into_iter().all(f64::is_finite)
        {
            return None;
        }
        let rect = transform.transform_rect_bbox(to_backend_rect(*rect)?);
        rect.is_finite().then_some(rect)
    }

    fn local_rect(&self, local: Option<Rect>, transform: PaintTransform2D) -> Bounds {
        local.map_or(Bounds::Empty, |rect| {
            self.rect(rect, device_transform(transform, self.scale))
        })
    }

    fn shape(&self, shape: &moli_layout::PaintShape, transform: PaintTransform2D) -> Bounds {
        use moli_layout::PaintShape;
        let rect = match shape {
            PaintShape::Rect(rect) | PaintShape::RoundedRect { rect, .. } => to_backend_rect(*rect),
            PaintShape::Path(path) => Some(to_backend_path(path).bounding_box()),
        };
        self.local_rect(rect, transform)
    }

    fn scope(&self, opening: &PaintFragment, content: Bounds) -> Bounds {
        match opening {
            PaintFragment::PushClip { shape, transform } => {
                content.clipped(self.shape(shape, *transform))
            }
            PaintFragment::PushLayer {
                clip,
                transform,
                composite,
                filter,
                ..
            } => {
                let clip = self.shape(clip, *transform);
                match filter {
                    // Pixel-moving Vello filter output can expand beyond the
                    // unfiltered input. Unless an outer clip provides a
                    // bound, keep it eligible for the whole recording.
                    Some(PaintFilter::Blur(_) | PaintFilter::DropShadow { .. }) => {
                        Bounds::Unbounded
                    }
                    _ if *composite != PaintCompositeMode::SrcOver => clip,
                    _ => content.clipped(clip),
                }
            }
            _ => unreachable!("scope opening command"),
        }
    }

    fn draw(&self, snapshot: &PaintSnapshot, fragment: &PaintFragment) -> Bounds {
        use PaintFragment::*;
        match fragment {
            Fill {
                shape, transform, ..
            } => self.shape(shape, *transform),
            Stroke(stroke) => {
                // Bound caps, joins and dash endpoints in local space.
                let extra = f64::from(
                    finite_nonnegative(stroke.width)
                        * finite_nonnegative(stroke.miter_limit).max(2.0),
                );
                let bounds = to_backend_path(&stroke.path)
                    .bounding_box()
                    .inflate(extra, extra);
                self.local_rect(Some(bounds), stroke.transform)
            }
            Border {
                rect, transform, ..
            } => self.local_rect(
                snapshot
                    .pixel_grid()
                    .snap_rect(*rect)
                    .and_then(to_backend_rect),
                *transform,
            ),
            BoxShadow(shadow) => {
                let Some(rect) = to_backend_rect(shadow.rect) else {
                    return Bounds::Empty;
                };
                let extent = if shadow.inset {
                    0.0
                } else {
                    // The shadow painter clips to this same outer rectangle.
                    f64::from(finite_nonnegative(shadow.spread_radius))
                        + f64::from(finite_nonnegative(shadow.blur_radius)) * 4.0
                        + f64::from(shadow.offset.x).hypot(f64::from(shadow.offset.y))
                        + 1.0
                };
                self.local_rect(Some(rect.inflate(extent, extent)), shadow.transform)
            }
            Image(image) => self.local_rect(
                snapshot
                    .pixel_grid()
                    .snap_rect(image.destination)
                    .and_then(to_backend_rect),
                image.transform,
            ),
            Tiles(tiles) => self.local_rect(
                crate::scene::grid_coverage(tiles.grid, snapshot.pixel_grid()),
                tiles.transform,
            ),
            SvgImage(image) => {
                let Some(resource) = snapshot.svg_image(image.image) else {
                    return Bounds::Empty;
                };
                let Some(destination) = snapshot.pixel_grid().snap_rect(image.destination) else {
                    return Bounds::Empty;
                };
                let tree = resource.image.tree();
                let bounds = tree.root().abs_layer_bounding_box();
                let size = tree.size();
                let local = Affine::translate((f64::from(destination.x), f64::from(destination.y)))
                    * Affine::scale_non_uniform(
                        f64::from(destination.width) / f64::from(size.width()),
                        f64::from(destination.height) / f64::from(size.height()),
                    );
                self.rect(
                    Rect::new(
                        f64::from(bounds.left()),
                        f64::from(bounds.top()),
                        f64::from(bounds.right()),
                        f64::from(bounds.bottom()),
                    ),
                    device_transform(image.transform, self.scale) * local,
                )
            }
            // Font outlines can overhang declared text bounds. Keep them
            // eligible until the backend supplies exact ink bounds.
            GlyphRun(_) | TextShadow(_) | TextDecoration(_) => Bounds::Unbounded,
            PushLayer { .. } | PushClip { .. } | PopLayer => unreachable!("scope command"),
        }
    }
}

/// Compare the resource contents addressed by a command. Slot indices are
/// local to a publication and can move after insertion or culling.
pub(super) fn same_paint_command(
    old: &PaintSnapshot,
    a: &PaintFragment,
    new: &PaintSnapshot,
    b: &PaintFragment,
) -> bool {
    use PaintFragment::*;
    match (a, b) {
        (Image(a), Image(b)) => {
            a.destination == b.destination
                && a.sampling == b.sampling
                && a.transform == b.transform
                && old.image(a.image) == new.image(b.image)
        }
        (SvgImage(a), SvgImage(b)) => {
            a.destination == b.destination
                && a.transform == b.transform
                && old.svg_image(a.image) == new.svg_image(b.image)
        }
        (Tiles(a), Tiles(b)) => {
            let same_source = match (&a.source, &b.source) {
                (PaintTileSource::Image(a, aa), PaintTileSource::Image(b, ba)) => {
                    aa == ba && old.image(*a) == new.image(*b)
                }
                (PaintTileSource::Svg(a, aa), PaintTileSource::Svg(b, ba)) => {
                    aa == ba && old.svg_image(*a) == new.svg_image(*b)
                }
                (a, b) => a == b,
            };
            same_source
                && a.source_rect == b.source_rect
                && a.grid == b.grid
                && a.transform == b.transform
        }
        (GlyphRun(a), GlyphRun(b)) => same_glyph_run(old, a, new, b),
        (TextShadow(a), TextShadow(b)) => {
            a.offset == b.offset
                && a.color == b.color
                && a.blur_radius == b.blur_radius
                && same_glyph_run(old, &a.run, new, &b.run)
        }
        _ => a == b,
    }
}

fn same_glyph_run(
    old: &PaintSnapshot,
    a: &PaintGlyphRun,
    new: &PaintSnapshot,
    b: &PaintGlyphRun,
) -> bool {
    let PaintGlyphRun {
        font,
        font_size,
        normalized_coords,
        color,
        glyph_skew_radians,
        glyph_embolden,
        glyphs,
        text,
        transform,
        stroke,
    } = a;
    font_size == &b.font_size
        && normalized_coords == &b.normalized_coords
        && color == &b.color
        && glyph_skew_radians == &b.glyph_skew_radians
        && glyph_embolden == &b.glyph_embolden
        && glyphs == &b.glyphs
        && text == &b.text
        && transform == &b.transform
        && stroke == &b.stroke
        && old.font(*font) == new.font(b.font)
}
