use std::{
    collections::{HashMap, VecDeque},
    fmt::Debug,
    hash::Hash,
};

use crate::{
    LayoutBoxId, LayoutDisplay, LayoutOutputBoxId, LayoutPoint, LayoutRect, LayoutSize,
    LayoutTransform2D, LayoutViewport, LayoutWorld,
    inline::InlineLineFragment,
    style::{LayoutOverflowMode, ResolvedLayoutTransform},
};
use taffy::CoreStyle;

/// Local geometry used to resolve scrollable overflow.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OverflowBoxGeometry {
    pub(crate) border_box: LayoutRect,
    pub(crate) padding_box: LayoutRect,
    pub(crate) content_box: LayoutRect,
    pub(crate) margin_box: LayoutRect,
    pub(crate) resolved_transform: ResolvedLayoutTransform,
    pub(crate) local_scrollport: LayoutRect,
    local_overflow: LayoutRect,
}

/// Scrollable overflow with local geometry and an incremental dependency walk.
///
/// The initial build visits each numeric box and overflow edge once. Retained
/// layouts refresh only the touched boxes and their overflow ancestors.
/// The arrays use dense box indices. A scoped rebuild may transfer only a
/// prefix whose box identities and overflow edges still match.
#[derive(Debug)]
pub(crate) struct OverflowProjection {
    geometries: Vec<OverflowBoxGeometry>,
    scrollable_overflow: Vec<LayoutRect>,
    parents: Vec<Option<LayoutOutputBoxId>>,
    children: Vec<Vec<LayoutOutputBoxId>>,
    // Wide parents keep a binary union of their child contributions after
    // their first retained refresh. Replacing an extreme can then shrink
    // overflow without visiting the other siblings.
    child_bounds: HashMap<usize, Vec<OverflowBounds>>,
    affected: Vec<bool>,
    remaining_affected_children: Vec<usize>,
}

/// Temporary ownership across a scoped rebuild of the numeric links.
/// The builder verifies dense identities, then the new graph verifies edges.
pub(crate) struct InlineOverflow {
    pub(crate) projection: Box<OverflowProjection>,
    pub(crate) prefix: usize,
    pub(crate) dirty: std::collections::HashSet<LayoutBoxId>,
}

impl InlineOverflow {
    pub(crate) fn attach<N>(
        self,
        world: &LayoutWorld<N>,
        viewport: LayoutViewport,
        tree: &mut crate::taffy_tree::NumericTree,
    ) where
        N: Copy + Debug + Eq + Hash,
    {
        let Self {
            mut projection,
            prefix,
            dirty,
        } = self;
        let parent_of = |id| overflow_parent(world, id).map(|p| world.output_id(p));
        if world.boxes.keys().take(prefix).enumerate().any(|(i, id)| {
            let parent = projection.parents[i];
            parent.is_some_and(|p| p.index() >= prefix) || parent != parent_of(id)
        }) {
            return;
        }

        // Remove the old suffix before reusing its slots. In particular a
        // deleted last child can have been the parent's furthest extent.
        for parent in projection.parents.drain(prefix..).flatten() {
            if parent.index() < prefix {
                let children = &mut projection.children[parent.index()];
                children.truncate(children.partition_point(|c| c.index() < prefix));
                tree.overflow_dirty
                    .insert(world.boxes.id_at(parent.index()));
            }
        }
        projection.child_bounds.retain(|&i, _| i < prefix);
        projection.geometries.truncate(prefix);
        projection.scrollable_overflow.truncate(prefix);
        projection.children.truncate(prefix);
        projection.children.resize_with(world.len(), Vec::new);
        projection.affected.resize(world.len(), false);
        projection
            .remaining_affected_children
            .resize(world.len(), 0);
        for id in world.boxes.keys().skip(prefix) {
            let parent = parent_of(id);
            if let Some(parent) = parent {
                projection.children[parent.index()].push(world.output_id(id));
                tree.overflow_dirty
                    .insert(world.boxes.id_at(parent.index()));
            }
            projection.parents.push(parent);
            let geometry = project_box(world, viewport, id);
            projection.geometries.push(geometry);
            projection.scrollable_overflow.push(geometry.local_overflow);
            tree.overflow_dirty.insert(id);
        }
        // A style invalidation can precede this edit. Generation-checked
        // handles distinguish any retired box from its replacement.
        tree.overflow_dirty.extend(
            dirty
                .into_iter()
                .filter(|&id| world.boxes.get(id).is_some()),
        );
        tree.overflow = Some(projection);
    }
}

#[derive(Clone, Copy, Debug)]
struct OverflowBounds {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl OverflowBounds {
    const EMPTY: Self = Self {
        left: f32::INFINITY,
        top: f32::INFINITY,
        right: f32::NEG_INFINITY,
        bottom: f32::NEG_INFINITY,
    };

    fn from_rect(rect: LayoutRect) -> Self {
        Self {
            left: rect.x,
            top: rect.y,
            right: rect.right(),
            bottom: rect.bottom(),
        }
    }

    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    fn rect(self) -> LayoutRect {
        LayoutRect::new(
            self.left,
            self.top,
            (self.right - self.left).max(0.0),
            (self.bottom - self.top).max(0.0),
        )
    }
}

impl OverflowProjection {
    pub(crate) fn new<N>(world: &LayoutWorld<N>, viewport: LayoutViewport) -> Self
    where
        N: Copy + Debug + Eq + Hash,
    {
        let count = world.boxes.len();
        let geometries = world
            .boxes
            .keys()
            .map(|id| project_box(world, viewport, id))
            .collect::<Vec<_>>();
        let parents = world
            .boxes
            .keys()
            .map(|id| overflow_parent(world, id).map(|parent| world.output_id(parent)))
            .collect::<Vec<_>>();
        let mut children = vec![Vec::new(); count];
        for (index, parent) in parents.iter().copied().enumerate() {
            if let Some(parent) = parent {
                children[parent.index()].push(LayoutOutputBoxId::from_index(index));
            }
        }
        let mut projection = Self {
            scrollable_overflow: geometries
                .iter()
                .map(|geometry| geometry.local_overflow)
                .collect(),
            geometries,
            parents,
            children,
            child_bounds: HashMap::new(),
            affected: vec![false; count],
            remaining_affected_children: vec![0; count],
        };
        projection.resolve_all(world);
        projection
    }

    pub(crate) fn len(&self) -> usize {
        self.geometries.len()
    }

    pub(crate) fn children_of(&self, index: usize) -> &[LayoutOutputBoxId] {
        &self.children[index]
    }

    pub(crate) fn geometry_and_overflow(&self, index: usize) -> (OverflowBoxGeometry, LayoutRect) {
        (self.geometries[index], self.scrollable_overflow[index])
    }

    pub(crate) fn scroll_size(&self, index: usize, reversed: taffy::Point<bool>) -> LayoutSize {
        let (geometry, overflow) = self.geometry_and_overflow(index);
        let scrollport = geometry.local_scrollport;
        let width = if reversed.x {
            scrollport.right() - overflow.x
        } else {
            overflow.right() - scrollport.x
        };
        let height = if reversed.y {
            scrollport.bottom() - overflow.y
        } else {
            overflow.bottom() - scrollport.y
        };
        LayoutSize::new(scrollport.width.max(width), scrollport.height.max(height))
    }

    pub(crate) fn refresh<N>(
        &mut self,
        world: &LayoutWorld<N>,
        viewport: LayoutViewport,
        touched: &[LayoutBoxId],
    ) -> Vec<LayoutOutputBoxId>
    where
        N: Copy + Debug + Eq + Hash,
    {
        assert_eq!(self.geometries.len(), world.boxes.len());
        let mut affected = Vec::new();
        for touched in touched.iter().copied() {
            let id = world.output_id(touched);
            // A parent's own padding, direction or clipping can change
            // contributions from children that were never laid out again.
            self.child_bounds.remove(&id.index());
            let mut current = Some(id);
            while let Some(id) = current {
                let index = id.index();
                if std::mem::replace(&mut self.affected[index], true) {
                    break;
                }
                affected.push(id);
                current = self.parents[index];
            }
        }
        if affected.is_empty() {
            return affected;
        }

        for id in affected.iter().copied() {
            let index = id.index();
            let geometry = project_box(world, viewport, world.boxes.id_at(index));
            self.geometries[index] = geometry;
            self.scrollable_overflow[index] = geometry.local_overflow;
            if let Some(parent) = self.parents[index] {
                self.remaining_affected_children[parent.index()] += 1;
            }
        }

        let mut ready = affected
            .iter()
            .copied()
            .filter(|id| self.remaining_affected_children[id.index()] == 0)
            .collect::<VecDeque<_>>();
        let mut resolved = 0usize;
        while let Some(id) = ready.pop_front() {
            let index = id.index();
            self.resolve_one(world, index, true);
            resolved = resolved.saturating_add(1);
            if let Some(parent) = self.parents[index] {
                let parent_index = parent.index();
                self.update_child_bounds(world, parent_index, id);
                let remaining = &mut self.remaining_affected_children[parent_index];
                *remaining = remaining
                    .checked_sub(1)
                    .expect("overflow worklist child count underflowed");
                if *remaining == 0 {
                    ready.push_back(parent);
                }
            }
        }
        assert_eq!(
            resolved,
            affected.len(),
            "overflow dependencies must form an acyclic forest"
        );
        for id in affected.iter().copied() {
            let index = id.index();
            self.affected[index] = false;
            self.remaining_affected_children[index] = 0;
        }
        affected
    }

    fn resolve_all<N>(&mut self, world: &LayoutWorld<N>)
    where
        N: Copy + Debug + Eq + Hash,
    {
        let mut remaining_children = self.children.iter().map(Vec::len).collect::<Vec<_>>();
        let mut ready = remaining_children
            .iter()
            .enumerate()
            .filter(|(_, remaining)| **remaining == 0)
            .map(|(index, _)| LayoutOutputBoxId::from_index(index))
            .collect::<VecDeque<_>>();
        let mut resolved = 0usize;
        while let Some(id) = ready.pop_front() {
            let index = id.index();
            self.resolve_one(world, index, false);
            resolved = resolved.saturating_add(1);
            if let Some(parent) = self.parents[index] {
                let remaining = &mut remaining_children[parent.index()];
                *remaining = remaining
                    .checked_sub(1)
                    .expect("overflow child count underflowed");
                if *remaining == 0 {
                    ready.push_back(parent);
                }
            }
        }
        assert_eq!(
            resolved,
            self.geometries.len(),
            "overflow dependencies must form an acyclic forest"
        );
    }

    fn resolve_one<N>(&mut self, world: &LayoutWorld<N>, index: usize, retain_child_bounds: bool)
    where
        N: Copy + Debug + Eq + Hash,
    {
        const WIDE_PARENT_CHILDREN: usize = 64;

        let children = &self.children[index];
        let descendent_bounds = if let Some(bounds) = self.child_bounds.get(&index) {
            bounds[1]
        } else if retain_child_bounds && children.len() >= WIDE_PARENT_CHILDREN {
            let count = children.len();
            let mut bounds = vec![OverflowBounds::EMPTY; 2 * count];
            for (bound, &child) in bounds[count..].iter_mut().zip(children) {
                *bound = self.child_bounds_for(world, index, child);
            }
            for node in (1..count).rev() {
                bounds[node] = bounds[node * 2].union(bounds[node * 2 + 1]);
            }
            let union = bounds[1];
            self.child_bounds.insert(index, bounds);
            union
        } else {
            children
                .iter()
                .fold(OverflowBounds::EMPTY, |bounds, &child| {
                    bounds.union(self.child_bounds_for(world, index, child))
                })
        };
        let local = OverflowBounds::from_rect(self.geometries[index].local_overflow);
        self.scrollable_overflow[index] = local.union(descendent_bounds).rect();
    }

    fn update_child_bounds<N>(
        &mut self,
        world: &LayoutWorld<N>,
        index: usize,
        child: LayoutOutputBoxId,
    ) where
        N: Copy + Debug + Eq + Hash,
    {
        if !self.child_bounds.contains_key(&index) {
            return;
        }
        let children = &self.children[index];
        let position = children
            .binary_search_by_key(&child.index(), |id| id.index())
            .expect("overflow parent owns the child");
        let updated = self.child_bounds_for(world, index, child);
        let bounds = self
            .child_bounds
            .get_mut(&index)
            .expect("retained child bounds");
        let mut node = children.len() + position;
        bounds[node] = updated;
        while node > 1 {
            node /= 2;
            let union = bounds[node * 2].union(bounds[node * 2 + 1]);
            bounds[node] = union;
        }
    }

    fn child_bounds_for<N>(
        &self,
        world: &LayoutWorld<N>,
        parent: usize,
        child: LayoutOutputBoxId,
    ) -> OverflowBounds
    where
        N: Copy + Debug + Eq + Hash,
    {
        self.child_contribution(world, parent, child.index())
            .map_or(OverflowBounds::EMPTY, OverflowBounds::from_rect)
    }

    fn child_contribution<N>(
        &self,
        world: &LayoutWorld<N>,
        parent_index: usize,
        child_index: usize,
    ) -> Option<LayoutRect>
    where
        N: Copy + Debug + Eq + Hash,
    {
        let (geometry, mut visual_overflow) = self.geometry_and_overflow(child_index);
        let child_box = &world.boxes[child_index];
        let child = world.boxes.id_at(child_index);
        if clips_overflow(world, child) {
            let modes = child_box.style.overflow_modes();
            // Clip/visible does not establish a scroll container. Clip just
            // that physical axis and keep overflow on the other axis. Native
            // controls and scrolling mechanisms still clip both axes.
            let independent_clip = !world.establishes_scroll_container(child)
                && modes.contains(&LayoutOverflowMode::Clip);
            if !independent_clip || modes[0] == LayoutOverflowMode::Clip {
                visual_overflow.x = geometry.border_box.x;
                visual_overflow.width = geometry.border_box.width;
            }
            if !independent_clip || modes[1] == LayoutOverflowMode::Clip {
                visual_overflow.y = geometry.border_box.y;
                visual_overflow.height = geometry.border_box.height;
            }
        }
        let location = child_box.final_layout.location;
        let layout_translation = LayoutTransform2D::translation(location.x, location.y);
        let local_to_parent = layout_translation.concatenate(geometry.resolved_transform.transform);
        let visual_bounds = local_to_parent
            .map_rect(visual_overflow.union(geometry.border_box))
            .bounding_rect();
        let contribution = has_area(visual_bounds).then_some(visual_bounds);
        // Absolute and fixed boxes contribute their transformed overflow.
        // Floats also contribute their untransformed margin bounds.
        if child_box.style.is_absolute_positioned() || child_box.style.is_fixed_positioned() {
            return contribution;
        }

        let parent_box = &world.boxes[parent_index];
        let parent_is_grid = matches!(
            parent_box.style.display(),
            LayoutDisplay::Grid | LayoutDisplay::InlineGrid
        );
        let scrolls_in_flow_bounds =
            !parent_is_grid && world.establishes_scroll_container(world.boxes.id_at(parent_index));
        let margin_bounds = if parent_is_grid {
            // Grid tracks already supply the untransformed area. Keep the
            // item's margin bounds in the same space as its transformed box.
            local_to_parent
                .map_rect(geometry.margin_box)
                .bounding_rect()
        } else {
            let relative = if child_box.style.position() == crate::LayoutPosition::Relative {
                let relative_height_is_definite = child_box
                    .inline_context_owner
                    .filter(|&owner| owner == world.boxes.id_at(parent_index))
                    .and(parent_box.inline_layout.as_ref())
                    .is_none_or(|context| context.relative_height_is_definite);
                let content_box = self.geometries[parent_index].content_box;
                crate::inline::relative_atomic_inset_offset(
                    child_box.style.numeric().inset(),
                    taffy::Size {
                        width: Some(content_box.width),
                        height: relative_height_is_definite.then_some(content_box.height),
                    },
                    parent_box.style.direction(),
                )
            } else {
                taffy::Point::ZERO
            };
            let margin_box = if scrolls_in_flow_bounds {
                extend_end_padding(
                    geometry.margin_box,
                    parent_box.final_layout.padding,
                    parent_box.style.reversed_scroll_axes(),
                )
            } else {
                geometry.margin_box
            };
            LayoutTransform2D::translation(location.x - relative.x, location.y - relative.y)
                .map_rect(margin_box)
                .bounding_rect()
        };
        // A scroller includes the layout bounds of its direct in-flow and
        // floated children, even when those bounds have zero area.
        if scrolls_in_flow_bounds || has_area(margin_bounds) {
            return Some(contribution.map_or(margin_bounds, |bounds| bounds.union(margin_bounds)));
        }
        contribution
    }
}

fn has_area(rect: LayoutRect) -> bool {
    rect.width > 0.0 && rect.height > 0.0
}

fn overflow_parent<N>(world: &LayoutWorld<N>, id: LayoutBoxId) -> Option<LayoutBoxId>
where
    N: Copy + Debug + Eq + Hash,
{
    if id == world.root || world.boxes[id].style.is_fixed_positioned() {
        return None;
    }
    world.boxes[id].layout_parent.or(Some(world.root))
}

fn local_box_rects(layout: taffy::Layout) -> (LayoutRect, LayoutRect, LayoutRect) {
    let border_box = LayoutRect::new(
        0.0,
        0.0,
        layout.size.width.max(0.0),
        layout.size.height.max(0.0),
    );
    let padding_box = inset_rect(
        border_box,
        layout.border.top,
        layout.border.right,
        layout.border.bottom,
        layout.border.left,
    );
    let content_box = inset_rect(
        padding_box,
        layout.padding.top,
        layout.padding.right,
        layout.padding.bottom,
        layout.padding.left,
    );
    (border_box, padding_box, content_box)
}

pub(crate) fn query_content_box_size<N>(world: &LayoutWorld<N>, id: LayoutBoxId) -> LayoutSize
where
    N: Copy + Debug + Eq + Hash,
{
    let (_, _, content_box) = local_box_rects(world.boxes[id].final_layout);
    LayoutSize::new(content_box.width, content_box.height)
}

pub(crate) fn project_box<N>(
    world: &LayoutWorld<N>,
    viewport: LayoutViewport,
    id: LayoutBoxId,
) -> OverflowBoxGeometry
where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &world.boxes[id];
    let layout = layout_box.final_layout;
    let is_root = id == world.root;
    let (border_box, padding_box, content_box) = local_box_rects(layout);
    let margin_box = outset_rect(
        border_box,
        layout.margin.top,
        layout.margin.right,
        layout.margin.bottom,
        layout.margin.left,
    );
    let resolved_transform = layout_box
        .style
        .resolved_2d_transform(border_box.width, border_box.height);
    let local_scrollport = if is_root {
        LayoutRect::new(
            0.0,
            0.0,
            viewport.css_width as f32,
            viewport.css_height as f32,
        )
    } else {
        padding_box
    };
    // Taffy's scrollable_overflow_rect is relative to a logical scroll origin,
    // not the physical top-left. It also already aggregates descendants.
    // Reusing its right/bottom here both mirrors mixed-direction overflow and
    // double counts it when resolve_one adds the physical descendants below.
    // Start with this box's scrollport and own inline fragments; aggregate
    // descendant bounds exactly once in the physical coordinate system.
    let mut local_overflow = local_scrollport;
    if is_root {
        local_overflow = local_overflow.union(padding_box);
    }
    if let Some(grid) = world.grid_layout_outputs.get(&id) {
        // Track bounds already include physical border/padding/gaps and
        // alignment. Empty or undersized items must not erase a large grid
        // area, and overflowing items must not enlarge that untransformed area.
        let reversed = layout_box.style.reversed_scroll_axes();
        let padding = if world.establishes_scroll_container(id) {
            layout.padding
        } else {
            taffy::Rect::ZERO
        };
        let (left, right) = grid_track_overflow_axis(
            grid.track_bounds.horizontal_components(),
            local_overflow.x,
            local_overflow.right(),
            if reversed.x {
                padding.left
            } else {
                padding.right
            },
            reversed.x,
        );
        let (top, bottom) = grid_track_overflow_axis(
            grid.track_bounds.vertical_components(),
            local_overflow.y,
            local_overflow.bottom(),
            if reversed.y {
                padding.top
            } else {
                padding.bottom
            },
            reversed.y,
        );
        local_overflow = LayoutRect::new(left, top, right - left, bottom - top);
    }
    if let Some(context) = layout_box.inline_layout.as_ref() {
        let origin = world.inline_content_origin(id);
        let inline_bounds = |rect| {
            let rect = offset_rect(rect, origin);
            if world.establishes_scroll_container(id) {
                extend_end_padding(
                    rect,
                    layout.padding,
                    layout_box.style.reversed_scroll_axes(),
                )
            } else {
                rect
            }
        };
        let rtl = context
            .laid_out
            .as_ref()
            .is_some_and(|layout| layout.is_rtl());
        for line in &context.fragments.lines {
            local_overflow = local_overflow.union(inline_bounds(line.scrollable_rect(rtl)));
        }
        for fragment in context.fragments.text.iter(&context.source_map) {
            let line = &context.fragments.lines[fragment.line_index];
            let rect = inline_scrollable_rect(fragment.rect, line, rtl);
            local_overflow = local_overflow.union(inline_bounds(rect));
        }
        // These are structural inline boxes. Atomic boxes and their descendants
        // contribute their own overflow through child_contribution instead.
        for fragment in &context.fragments.boxes {
            let line = &context.fragments.lines[fragment.line_index];
            let rect = inline_scrollable_rect(fragment.rect, line, rtl);
            local_overflow = local_overflow.union(inline_bounds(rect));
        }
    }
    OverflowBoxGeometry {
        border_box,
        padding_box,
        content_box,
        margin_box,
        resolved_transform,
        local_scrollport,
        local_overflow,
    }
}

fn inline_scrollable_rect(
    mut rect: LayoutRect,
    line: &InlineLineFragment,
    rtl: bool,
) -> LayoutRect {
    let scrollable = line.scrollable_rect(rtl);
    if scrollable != line.rect {
        let left = rect.x.max(scrollable.x);
        let right = rect.right().min(scrollable.right());
        rect.x = left.min(right);
        rect.width = (right - left).max(0.0);
    }
    rect
}

fn grid_track_overflow_axis(
    bounds: taffy::Line<f32>,
    start: f32,
    end: f32,
    end_padding: f32,
    reversed: bool,
) -> (f32, f32) {
    (
        start.min(bounds.start - if reversed { end_padding } else { 0.0 }),
        end.max(bounds.end + if reversed { 0.0 } else { end_padding }),
    )
}

fn extend_end_padding(
    mut rect: LayoutRect,
    padding: taffy::Rect<f32>,
    reversed: taffy::Point<bool>,
) -> LayoutRect {
    let x = if reversed.x {
        padding.left
    } else {
        padding.right
    };
    let y = if reversed.y {
        padding.top
    } else {
        padding.bottom
    };
    if reversed.x {
        rect.x -= x;
    }
    if reversed.y {
        rect.y -= y;
    }
    rect.width += x;
    rect.height += y;
    rect
}

fn clips_overflow<N>(world: &LayoutWorld<N>, id: LayoutBoxId) -> bool
where
    N: Copy + Debug + Eq + Hash,
{
    if id == world.root {
        world.viewport_scroll_policy.clips_overflow()
    } else if world.is_viewport_defining_body(id) {
        false
    } else {
        world.boxes[id].style.clips_overflow()
    }
}

pub(crate) fn inset_rect(
    rect: LayoutRect,
    top: f32,
    right: f32,
    bottom: f32,
    left: f32,
) -> LayoutRect {
    let top = top.max(0.0);
    let right = right.max(0.0);
    let bottom = bottom.max(0.0);
    let left = left.max(0.0);
    LayoutRect::new(
        rect.x + left,
        rect.y + top,
        (rect.width - left - right).max(0.0),
        (rect.height - top - bottom).max(0.0),
    )
}

pub(crate) fn outset_rect(
    rect: LayoutRect,
    top: f32,
    right: f32,
    bottom: f32,
    left: f32,
) -> LayoutRect {
    LayoutRect::new(
        rect.x - left,
        rect.y - top,
        (rect.width + left + right).max(0.0),
        (rect.height + top + bottom).max(0.0),
    )
}

pub(crate) fn offset_rect(rect: LayoutRect, offset: LayoutPoint) -> LayoutRect {
    LayoutRect::new(
        rect.x + offset.x,
        rect.y + offset.y,
        rect.width,
        rect.height,
    )
}
