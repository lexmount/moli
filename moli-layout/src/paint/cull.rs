//! Capture-aware conservative paint culling.
//!
//! Blink maps a cull rect through its paint property trees and falls back to
//! an infinite rect below effects that can move pixels. Moli has a linear
//! paint-order stream instead of retained paint chunks, so this module builds
//! the equivalent one-shot sidecar: exact event ink bounds, balanced stacking
//! context ranges, blend isolation, and boundaries where descendant culling must stop.

use std::{fmt::Debug, hash::Hash};

use super::{
    PaintSpace,
    border::border_image_area,
    effects::ContextEffects,
    filters::expanded_filter_clip,
    geometry::BoxAreas,
    inline_boxes::InlineBorderImages,
    text::{caret_rect, range_selection_rects},
};
use crate::{
    LayoutBoxId, LayoutFragmentKind, LayoutPoint, LayoutRect, LayoutReplacedKind,
    LayoutTransform2D, PaintBlendMode, PaintEdgeSizes, PaintFilter, PaintFragment, PaintPixelGrid,
    inline::InlinePaintBounds, projection::PaintProjection, stacking::PaintOrderEvent,
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum PaintCullBounds {
    Empty,
    Bounded(LayoutRect),
    Unbounded,
}

impl PaintCullBounds {
    fn include(&mut self, other: Self) {
        *self = match (*self, other) {
            (Self::Unbounded, _) | (_, Self::Unbounded) => Self::Unbounded,
            (Self::Empty, other) => other,
            (current, Self::Empty) => current,
            (Self::Bounded(current), Self::Bounded(other)) => Self::Bounded(current.union(other)),
        };
    }

    fn misses(self, region: PaintCullRegion) -> bool {
        match (self, region) {
            (Self::Empty, _) | (_, PaintCullRegion::Empty) => true,
            (Self::Unbounded, _) | (_, PaintCullRegion::Infinite) => false,
            (Self::Bounded(bounds), PaintCullRegion::Bounded(cull)) => {
                !rects_intersect(bounds, cull)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum PaintCullRegion {
    Empty,
    Bounded(LayoutRect),
    Infinite,
}

impl PaintCullRegion {
    pub(super) fn for_capture(rect: LayoutRect, grid: PaintPixelGrid) -> Self {
        Self::Bounded(include_antialias_fringe(rect, grid))
    }

    pub(super) fn intersect(self, rect: LayoutRect) -> Self {
        if !rect_is_finite(rect) {
            return self;
        }
        match self {
            Self::Empty => Self::Empty,
            Self::Infinite => Self::Bounded(rect),
            Self::Bounded(current) => {
                let left = current.x.max(rect.x);
                let top = current.y.max(rect.y);
                let right = current.right().min(rect.right());
                let bottom = current.bottom().min(rect.bottom());
                if right < left || bottom < top {
                    Self::Empty
                } else {
                    Self::Bounded(LayoutRect::new(left, top, right - left, bottom - top))
                }
            }
        }
    }

    pub(super) fn local_rect(self, local_to_viewport: LayoutTransform2D) -> Option<LayoutRect> {
        let Self::Bounded(rect) = self else {
            return None;
        };
        let inverse = local_to_viewport.inverse()?;
        let mapped = inverse.map_rect(rect).bounding_rect();
        rect_is_finite(mapped).then_some(mapped)
    }
}

#[derive(Clone, Copy, Debug)]
struct PaintCullPlanEntry {
    bounds: PaintCullBounds,
    // Only read for PushStackingContext.
    context: usize,
}

impl Default for PaintCullPlanEntry {
    fn default() -> Self {
        Self {
            bounds: PaintCullBounds::Unbounded,
            context: 0,
        }
    }
}

#[derive(Debug)]
struct ContextAccumulator {
    push_index: usize,
    id: LayoutBoxId,
    bounds: PaintCullBounds,
    has_blending_child: bool,
    has_reader: bool,
}

pub(super) struct ContextPlan {
    pub(super) matching_pop: usize,
    pub(super) disables_descendant_culling: bool,
    effects: ContextEffects,
}

pub(super) struct PaintCullPlan {
    entries: Vec<PaintCullPlanEntry>,
    plans: Vec<ContextPlan>,
    reads: Vec<(usize, LayoutRect)>,
}

impl PaintCullPlan {
    pub(super) fn build<N>(
        projection: &PaintProjection<'_, N>,
        inline_images: &InlineBorderImages,
    ) -> Self
    where
        N: Copy + Debug + Eq + Hash,
    {
        let mut entries = vec![PaintCullPlanEntry::default(); projection.metadata.event_count()];
        let mut contexts = Vec::<ContextAccumulator>::new();
        let mut plans = Vec::new();
        let mut reads = Vec::new();

        for (index, event) in projection.metadata.ordered_events().enumerate() {
            match event {
                PaintOrderEvent::PushStackingContext(id) => {
                    contexts.push(ContextAccumulator {
                        push_index: index,
                        id,
                        bounds: PaintCullBounds::Empty,
                        has_blending_child: false,
                        has_reader: false,
                    });
                }
                PaintOrderEvent::PopStackingContext(id) => {
                    let Some(context) = contexts.pop() else {
                        continue;
                    };
                    debug_assert_eq!(context.id, id);
                    let effects = ContextEffects::plan(
                        &projection.world.boxes[id].style,
                        id != projection.world.root && context.has_blending_child,
                        context.has_reader,
                    );
                    let mut source_bounds = context.bounds;
                    let reads_backdrop = !effects.filters.backdrop.is_empty();
                    if reads_backdrop {
                        let rect = projection
                            .geometry(projection.world.boxes.index_of(id))
                            .border_box;
                        let panel = map_snapped_box_rect(projection, id, rect);
                        source_bounds.include(panel);
                        if effects.filters.backdrop.iter().any(filter_moves_pixels)
                            && let PaintCullBounds::Bounded(bounds) = panel
                        {
                            reads.push((context.push_index, bounds));
                        }
                    }
                    let (bounds, disables_descendant_culling) = context_output_bounds(
                        projection,
                        id,
                        source_bounds,
                        &effects.filters.effects,
                    );
                    let push = &mut entries[context.push_index];
                    push.bounds = bounds;
                    push.context = plans.len();
                    plans.push(ContextPlan {
                        matching_pop: index,
                        disables_descendant_culling,
                        effects,
                    });
                    entries[index].bounds = bounds;
                    if let Some(parent) = contexts.last_mut() {
                        parent.bounds.include(bounds);
                        parent.has_reader |= reads_backdrop || context.has_reader;
                        // Only the enclosing stacking context supplies this child's
                        // backdrop. Blending inside the child stays local to it.
                        if projection.world.boxes[id].style.blend_mode() != PaintBlendMode::Normal {
                            parent.has_blending_child = true;
                        }
                    }
                }
                _ => {
                    let bounds = event_ink_bounds(projection, inline_images, event);
                    entries[index].bounds = bounds;
                    if let Some(context) = contexts.last_mut() {
                        context.bounds.include(bounds);
                    }
                }
            }
        }

        debug_assert!(contexts.is_empty(), "paint-order contexts must be balanced");
        reads.sort_unstable_by_key(|&(push, _)| std::cmp::Reverse(push));
        Self {
            entries,
            plans,
            reads,
        }
    }

    // Work back from the requested output. An earlier backdrop can feed a
    // later one. Keep each intersecting panel whole so mirror extension and
    // blur downsampling use the same boundary and phase as a full capture.
    pub(super) fn expand_capture(
        &self,
        capture: &mut crate::capture::ResolvedPaintCapture,
    ) -> Result<(), crate::LayoutError> {
        let Some(limit) = capture.clip_source_bounds else {
            return Ok(());
        };
        if self.reads.is_empty() {
            return Ok(());
        }
        let mut required = capture.viewport_rect;
        for &(_, panel) in &self.reads {
            if rects_intersect(required, panel) {
                required = required.union(panel);
            }
        }
        let PaintCullRegion::Bounded(bounds) = PaintCullRegion::Bounded(required).intersect(limit)
        else {
            return Ok(());
        };
        capture.outset_filter_raster(bounds, bounds.width.max(bounds.height))
    }

    pub(super) fn event_misses(&self, index: usize, region: PaintCullRegion) -> bool {
        self.entries[index].bounds.misses(region)
    }

    /// A zero-sized context can still have visible descendants. Use the same
    /// conservative ink union as subtree culling, with one device pixel for AA.
    /// Unknown bounds keep the complete capture region.
    pub(super) fn effect_viewport(
        &self,
        index: usize,
        viewport: LayoutRect,
        grid: PaintPixelGrid,
    ) -> LayoutRect {
        let PaintCullBounds::Bounded(ink) = self.entries[index].bounds else {
            return viewport;
        };
        let expanded = include_antialias_fringe(ink, grid);
        match PaintCullRegion::Bounded(viewport).intersect(expanded) {
            PaintCullRegion::Bounded(rect) => rect,
            _ => viewport,
        }
    }

    pub(super) fn context(&self, index: usize) -> &ContextPlan {
        &self.plans[self.entries[index].context]
    }

    pub(super) fn effects_mut(&mut self, index: usize) -> &mut ContextEffects {
        &mut self.plans[self.entries[index].context].effects
    }
}

fn event_ink_bounds<N>(
    projection: &PaintProjection<'_, N>,
    inline_images: &InlineBorderImages,
    event: PaintOrderEvent,
) -> PaintCullBounds
where
    N: Copy + Debug + Eq + Hash,
{
    match event {
        PaintOrderEvent::BoxOutsetShadow(id) => outset_shadow_bounds(projection, id),
        PaintOrderEvent::BoxBackground(id) => box_background_bounds(projection, id),
        PaintOrderEvent::TableCollapsedBorders(id) => table_border_bounds(projection, id),
        PaintOrderEvent::BoxContents(id) | PaintOrderEvent::BoxText(id) => {
            box_contents_bounds(projection, id)
        }
        PaintOrderEvent::InlineContents(id) => {
            let mut bounds = box_contents_bounds(projection, id);
            for fragment in projection
                .inline_fragments(id)
                .iter()
                .take_while(|fragment| {
                    matches!(fragment.kind, LayoutFragmentKind::InlineBox { .. })
                })
            {
                if let Some(image) = inline_images.get(&fragment.id) {
                    bounds.include(map_snapped_line_rect(projection, id, image.ink_bounds()));
                }
            }
            bounds
        }
        PaintOrderEvent::BoxCaret(id) => caret_rect(&projection.world.boxes[id])
            .map_or(PaintCullBounds::Empty, |rect| {
                map_line_rect(projection, id, rect)
            }),
        PaintOrderEvent::InlineSelection {
            owner, start, end, ..
        } => {
            let mut bounds = PaintCullBounds::Empty;
            range_selection_rects(
                &projection.world.boxes[owner],
                Some(&(start..end)),
                |rect| {
                    bounds.include(map_line_rect(projection, owner, rect));
                },
            );
            bounds
        }
        PaintOrderEvent::InlineBox { owner, fragment } => {
            let fragment = &projection.inline_fragments(owner)[fragment];
            let rect = inline_images
                .get(&fragment.id)
                .map_or(fragment.rect, |image| image.ink_bounds());
            map_snapped_line_rect(projection, owner, rect)
        }
        PaintOrderEvent::InlineText { owner, line, .. } => {
            let layout_box = &projection.world.boxes[owner];
            let context = layout_box.inline_layout.as_ref().unwrap();
            match context.fragments.lines[line].paint_bounds {
                InlinePaintBounds::Empty => PaintCullBounds::Empty,
                InlinePaintBounds::Unbounded => PaintCullBounds::Unbounded,
                InlinePaintBounds::Bounded(bounds) => {
                    let layout = layout_box.final_layout;
                    let origin = LayoutPoint::new(
                        layout.border.left + layout.padding.left,
                        layout.border.top + layout.padding.top,
                    );
                    map_line_rect(projection, owner, offset_rect(bounds, origin))
                }
            }
        }
        PaintOrderEvent::BoxOutline(id) | PaintOrderEvent::EndBoxGroup(id) => {
            box_outline_bounds(projection, id)
        }
        PaintOrderEvent::Scrollbar(id) => scrollbar_bounds(projection, id),
        PaintOrderEvent::PushStackingContext(_) | PaintOrderEvent::PopStackingContext(_) => {
            PaintCullBounds::Empty
        }
    }
}

fn box_background_bounds<N>(projection: &PaintProjection<'_, N>, id: LayoutBoxId) -> PaintCullBounds
where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    if layout_box.inline_flattened || !layout_box.style.is_visible() {
        return PaintCullBounds::Empty;
    }
    let rect = projection
        .geometry(projection.world.boxes.index_of(id))
        .border_box;
    let border = layout_box.final_layout.border;
    let widths = PaintEdgeSizes::new(border.top, border.right, border.bottom, border.left);
    let ink = border_image_area(&layout_box.style, rect, widths).unwrap_or(rect);
    let mut bounds = map_snapped_box_rect(projection, id, ink);
    if ink != rect {
        bounds.include(map_snapped_box_rect(projection, id, rect));
    }
    if matches!(bounds, PaintCullBounds::Empty) && layout_box.is_replaced() {
        // Replaced-content projection can publish a fallback diagnostic even
        // when its used box has no ink. Do not make diagnostics depend on the
        // capture cull rect.
        PaintCullBounds::Unbounded
    } else {
        bounds
    }
}

fn box_contents_bounds<N>(projection: &PaintProjection<'_, N>, id: LayoutBoxId) -> PaintCullBounds
where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    if !layout_box.style.is_visible() {
        return PaintCullBounds::Empty;
    }
    match layout_box
        .element_semantics()
        .and_then(|element| element.replaced)
    {
        Some(LayoutReplacedKind::Svg) if !layout_box.style.clips_overflow() => {
            // The scene can contribute beyond its CSS content box.
            return PaintCullBounds::Unbounded;
        }
        Some(LayoutReplacedKind::Svg | LayoutReplacedKind::Frame) => {
            return map_snapped_box_rect(
                projection,
                id,
                BoxAreas::for_box(projection, id).content_rect,
            );
        }
        _ => {}
    }
    let border_box = projection
        .geometry(projection.world.boxes.index_of(id))
        .border_box;
    let mut bounds = map_box_rect(projection, id, border_box);
    if let Some(context) = layout_box.inline_layout.as_ref() {
        let layout = layout_box.final_layout;
        let origin = LayoutPoint::new(
            layout.border.left + layout.padding.left,
            layout.border.top + layout.padding.top,
        );
        let mut lines = None::<LayoutRect>;
        for line in &context.fragments.lines {
            match line.paint_bounds {
                InlinePaintBounds::Empty => {}
                InlinePaintBounds::Bounded(bounds) => {
                    let line = offset_rect(bounds, origin);
                    lines = Some(lines.map_or(line, |lines| lines.union(line)));
                }
                InlinePaintBounds::Unbounded => return PaintCullBounds::Unbounded,
            }
        }
        if let Some(lines) = lines {
            bounds.include(map_line_rect(projection, id, lines));
        }
    }
    if layout_box.is_replaced() {
        bounds.include(map_snapped_box_rect(
            projection,
            id,
            BoxAreas::for_box(projection, id).content_rect,
        ));
    }
    if matches!(bounds, PaintCullBounds::Empty) && layout_box.is_replaced() {
        PaintCullBounds::Unbounded
    } else {
        bounds
    }
}

fn table_border_bounds<N>(projection: &PaintProjection<'_, N>, id: LayoutBoxId) -> PaintCullBounds
where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    if !layout_box.style.is_visible() {
        return PaintCullBounds::Empty;
    }
    let Some(borders) = projection.world.collapsed_table_borders.get(&id) else {
        return PaintCullBounds::Empty;
    };
    let mut bounds = PaintCullBounds::Empty;
    for segment in borders.segments() {
        bounds.include(map_snapped_box_rect(projection, id, segment.rect));
    }
    bounds
}

fn outset_shadow_bounds<N>(projection: &PaintProjection<'_, N>, id: LayoutBoxId) -> PaintCullBounds
where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    if layout_box.inline_flattened || !layout_box.style.is_visible() {
        return PaintCullBounds::Empty;
    }
    let geometry = projection.geometry(projection.world.boxes.index_of(id));
    let paint_space = projection.paint_spaces[geometry.coordinate_space.index()];
    let areas = BoxAreas::for_box(projection, id);
    let mut bounds = PaintCullBounds::Empty;
    for shadow in layout_box
        .style
        .box_shadows(
            paint_space.pre_transform_rect(areas.border_rect),
            areas.border_radii,
            paint_space.property_transform(),
        )
        .into_iter()
        .filter(|shadow| !shadow.inset && shadow.color.alpha > 0.0)
    {
        if !shadow.blur_radius.is_finite()
            || !shadow.spread_radius.is_finite()
            || !shadow.offset.x.is_finite()
            || !shadow.offset.y.is_finite()
        {
            return PaintCullBounds::Unbounded;
        }
        // Match the software rasterizer's deliberately conservative shadow
        // clip. Keeping the same four-sigma blur guard makes the culler unable
        // to discard any pixels the backend could still touch.
        let spread = shadow.spread_radius.max(0.0);
        let blur = shadow.blur_radius.max(0.0);
        let extent = spread + blur * 4.0 + shadow.offset.x.hypot(shadow.offset.y) + 1.0;
        let shifted = LayoutRect::new(
            shadow.rect.x + shadow.offset.x,
            shadow.rect.y + shadow.offset.y,
            shadow.rect.width,
            shadow.rect.height,
        );
        bounds.include(map_rect(
            shadow.transform,
            outset_rect(shifted, extent, extent, extent, extent),
        ));
    }
    bounds
}

fn box_outline_bounds<N>(projection: &PaintProjection<'_, N>, id: LayoutBoxId) -> PaintCullBounds
where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &projection.world.boxes[id];
    if layout_box.inline_flattened || !layout_box.style.is_visible() {
        return PaintCullBounds::Empty;
    }
    let geometry = projection.geometry(projection.world.boxes.index_of(id));
    let paint_space = projection.paint_spaces[geometry.coordinate_space.index()];
    let mut bounds = PaintCullBounds::Empty;
    let pixel_grid = PaintPixelGrid::new(projection.viewport.device_pixel_ratio);
    let radii = layout_box
        .style
        .border_radii(geometry.border_box.width, geometry.border_box.height);
    if let Some(PaintFragment::Border {
        rect, transform, ..
    }) = layout_box.style.outline_fragment(
        paint_space.pre_transform_rect(geometry.border_box),
        radii,
        paint_space.property_transform(),
    ) {
        bounds.include(map_snapped_rect(transform, rect, pixel_grid));
    }

    bounds
}

fn scrollbar_bounds<N>(projection: &PaintProjection<'_, N>, id: LayoutBoxId) -> PaintCullBounds
where
    N: Copy + Debug + Eq + Hash,
{
    let index = projection.world.boxes.index_of(id);
    let Some(controls) = projection.scrollbar_controls(index) else {
        return PaintCullBounds::Empty;
    };
    let geometry = projection.geometry(index);
    let scrollbar_space = if id == projection.world.root {
        PaintSpace::ROOT
    } else {
        projection.paint_spaces[geometry.coordinate_space.index()]
    };
    let pixel_grid = PaintPixelGrid::new(projection.viewport.device_pixel_ratio);
    let mut bounds = PaintCullBounds::Empty;
    for bar in controls
        .horizontal_scrollbar
        .iter()
        .chain(controls.vertical_scrollbar.as_ref())
    {
        let rect = if controls.scrollbar_colors.track.alpha > 0.0 {
            bar.frame
        } else if controls.scrollbar_colors.thumb.alpha > 0.0 {
            bar.thumb
        } else {
            continue;
        };
        bounds.include(map_snapped_rect(
            scrollbar_space.property_transform(),
            scrollbar_space.pre_transform_rect(rect),
            pixel_grid,
        ));
    }
    bounds
}

fn context_output_bounds<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    source_bounds: PaintCullBounds,
    filters: &[PaintFilter],
) -> (PaintCullBounds, bool)
where
    N: Copy + Debug + Eq + Hash,
{
    let moves_pixels = filters.iter().any(filter_moves_pixels);
    let unsupported_transform = projection.resolved_transform_has_unsupported_3d(id);
    if unsupported_transform {
        return (PaintCullBounds::Unbounded, true);
    }
    let PaintCullBounds::Bounded(viewport_bounds) = source_bounds else {
        return (source_bounds, moves_pixels);
    };
    if !moves_pixels {
        return (source_bounds, false);
    }

    let geometry = projection.geometry(projection.world.boxes.index_of(id));
    let transform = projection.paint_spaces[geometry.coordinate_space.index()].local_transform();
    let Some(inverse) = transform.inverse() else {
        return (PaintCullBounds::Unbounded, true);
    };
    let local_bounds = inverse.map_rect(viewport_bounds).bounding_rect();
    if !rect_is_finite(local_bounds) {
        return (PaintCullBounds::Unbounded, true);
    }
    (
        map_rect(transform, expanded_filter_clip(local_bounds, filters)),
        true,
    )
}

fn filter_moves_pixels(filter: &PaintFilter) -> bool {
    matches!(
        filter,
        PaintFilter::Blur(_) | PaintFilter::DropShadow { .. }
    )
}

fn map_box_rect<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    rect: LayoutRect,
) -> PaintCullBounds
where
    N: Copy + Debug + Eq + Hash,
{
    let geometry = projection.geometry(projection.world.boxes.index_of(id));
    let transform = projection.paint_spaces[geometry.coordinate_space.index()].local_transform();
    map_rect(transform, rect)
}

fn map_snapped_box_rect<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    rect: LayoutRect,
) -> PaintCullBounds
where
    N: Copy + Debug + Eq + Hash,
{
    let geometry = projection.geometry(projection.world.boxes.index_of(id));
    let paint_space = projection.paint_spaces[geometry.coordinate_space.index()];
    map_snapped_rect(
        paint_space.property_transform(),
        paint_space.pre_transform_rect(rect),
        PaintPixelGrid::new(projection.viewport.device_pixel_ratio),
    )
}

/// Like `map_box_rect`, for a part of the lines in the box.
fn map_line_rect<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    rect: LayoutRect,
) -> PaintCullBounds
where
    N: Copy + Debug + Eq + Hash,
{
    let transform = projection.paint_space_of_lines(id).local_transform();
    map_rect(transform, rect)
}

fn map_snapped_line_rect<N>(
    projection: &PaintProjection<'_, N>,
    id: LayoutBoxId,
    rect: LayoutRect,
) -> PaintCullBounds
where
    N: Copy + Debug + Eq + Hash,
{
    let paint_space = projection.paint_space_of_lines(id);
    map_snapped_rect(
        paint_space.property_transform(),
        paint_space.pre_transform_rect(rect),
        PaintPixelGrid::new(projection.viewport.device_pixel_ratio),
    )
}

fn map_snapped_rect(
    transform: LayoutTransform2D,
    rect: LayoutRect,
    grid: PaintPixelGrid,
) -> PaintCullBounds {
    map_rect(transform, grid.snap_rect(rect).unwrap_or(rect))
}

fn include_antialias_fringe(rect: LayoutRect, grid: PaintPixelGrid) -> LayoutRect {
    let margin = grid.pixel_size() as f32;
    outset_rect(rect, margin, margin, margin, margin)
}

pub(super) fn clip_cull_region(
    region: PaintCullRegion,
    transform: LayoutTransform2D,
    rect: LayoutRect,
    grid: PaintPixelGrid,
) -> PaintCullRegion {
    match map_rect(transform, rect) {
        PaintCullBounds::Bounded(mapped) => {
            region.intersect(include_antialias_fringe(mapped, grid))
        }
        PaintCullBounds::Empty => PaintCullRegion::Empty,
        PaintCullBounds::Unbounded => region,
    }
}

fn map_rect(transform: LayoutTransform2D, rect: LayoutRect) -> PaintCullBounds {
    if !transform.is_finite() || !rect_is_finite(rect) {
        return PaintCullBounds::Unbounded;
    }
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return PaintCullBounds::Empty;
    }
    let mapped = transform.map_rect(rect).bounding_rect();
    if !rect_is_finite(mapped) {
        PaintCullBounds::Unbounded
    } else if mapped.width <= 0.0 || mapped.height <= 0.0 {
        PaintCullBounds::Empty
    } else {
        PaintCullBounds::Bounded(mapped)
    }
}

pub(super) fn rects_intersect(left: LayoutRect, right: LayoutRect) -> bool {
    rect_is_finite(left)
        && rect_is_finite(right)
        && left.width >= 0.0
        && left.height >= 0.0
        && right.width >= 0.0
        && right.height >= 0.0
        && left.x <= right.right()
        && left.right() >= right.x
        && left.y <= right.bottom()
        && left.bottom() >= right.y
}

fn rect_is_finite(rect: LayoutRect) -> bool {
    [rect.x, rect.y, rect.width, rect.height]
        .into_iter()
        .all(f32::is_finite)
}

fn offset_rect(rect: LayoutRect, offset: LayoutPoint) -> LayoutRect {
    LayoutRect::new(
        rect.x + offset.x,
        rect.y + offset.y,
        rect.width,
        rect.height,
    )
}

use crate::overflow::outset_rect;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touching_and_partially_overlapping_rects_are_kept() {
        let capture = LayoutRect::new(0.0, 0.0, 100.0, 100.0);
        assert!(rects_intersect(
            capture,
            LayoutRect::new(100.0, 20.0, 10.0, 10.0)
        ));
        assert!(rects_intersect(
            capture,
            LayoutRect::new(99.0, 99.0, 10.0, 10.0)
        ));
        assert!(!rects_intersect(
            capture,
            LayoutRect::new(101.0, 20.0, 10.0, 10.0)
        ));
    }

    #[test]
    fn singular_or_non_finite_mappings_disable_culling() {
        assert_eq!(
            PaintCullRegion::Bounded(LayoutRect::new(0.0, 0.0, 10.0, 10.0))
                .local_rect(LayoutTransform2D::scale(0.0, 0.0)),
            None
        );
        assert_eq!(
            map_rect(
                LayoutTransform2D::new([f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0]),
                LayoutRect::new(0.0, 0.0, 10.0, 10.0),
            ),
            PaintCullBounds::Unbounded
        );
    }

    #[test]
    fn capture_cull_rect_keeps_an_antialias_guard_band() {
        assert_eq!(
            PaintCullRegion::for_capture(
                LayoutRect::new(10.0, 20.0, 30.0, 40.0),
                PaintPixelGrid::new(2.0),
            ),
            PaintCullRegion::Bounded(LayoutRect::new(9.5, 19.5, 31.0, 41.0))
        );
    }
}
