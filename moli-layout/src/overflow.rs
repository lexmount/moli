use std::{
    collections::{HashSet, VecDeque},
    fmt::Debug,
    hash::Hash,
};

use crate::{
    LayoutAnonymousReason, LayoutBoxId, LayoutDisplay, LayoutPoint, LayoutRect, LayoutSize,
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

/// The local result belongs to a box, independent of its position in a
/// published snapshot. These are overflow edges, including flattened boxes
/// and detached markers that need not be numeric children of their owner.
#[derive(Debug)]
struct BoxLayoutResult {
    geometry: OverflowBoxGeometry,
    scrollable_overflow: LayoutRect,
    parent: Option<LayoutBoxId>,
    children: Vec<LayoutBoxId>,
    // The union is order independent. A removal can move the last sibling.
    sibling: usize,
    // Built only for wide parents on the first retained update.
    child_bounds: Option<Box<[OverflowBounds]>>,
    affected: bool,
    remaining: usize,
}

impl BoxLayoutResult {
    fn new(geometry: OverflowBoxGeometry) -> Self {
        Self {
            geometry,
            scrollable_overflow: geometry.local_overflow,
            parent: None,
            children: Vec::new(),
            sibling: 0,
            child_bounds: None,
            affected: false,
            remaining: 0,
        }
    }
}

/// One generation-checked result per live box. A scoped numeric tree rebuild
/// can replace links without transferring ranges from the old publication.
#[derive(Debug)]
pub(crate) struct LayoutResults {
    boxes: slotmap::SecondaryMap<LayoutBoxId, BoxLayoutResult>,
    dirty: HashSet<LayoutBoxId>,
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

impl LayoutResults {
    pub(crate) fn new<N>(world: &LayoutWorld<N>, viewport: LayoutViewport) -> Self
    where
        N: Copy + Debug + Eq + Hash,
    {
        let mut results = Self {
            // Match the owner's allocation so the first insertion does not
            // have to move every existing result.
            boxes: slotmap::SecondaryMap::with_capacity(world.boxes.capacity()),
            dirty: HashSet::new(),
        };
        for id in world.boxes.keys() {
            results
                .boxes
                .insert(id, BoxLayoutResult::new(project_box(world, viewport, id)));
        }
        let mut ready = VecDeque::new();
        for id in world.boxes.keys() {
            if let Some(parent) = overflow_parent(world, id) {
                results.link(id, parent);
            }
        }
        for (id, result) in &mut results.boxes {
            result.remaining = result.children.len();
            if result.remaining == 0 {
                ready.push_back(id);
            }
        }
        results.resolve(world, ready, world.len(), false);
        results
    }

    fn link(&mut self, id: LayoutBoxId, parent: LayoutBoxId) {
        let children = &mut self.boxes[parent].children;
        let sibling = children.len();
        children.push(id);
        let child = &mut self.boxes[id];
        child.parent = Some(parent);
        child.sibling = sibling;
    }

    fn unlink(&mut self, id: LayoutBoxId) {
        let child = &mut self.boxes[id];
        let sibling = child.sibling;
        if let Some(parent) = child.parent.take()
            && let Some(owner) = self.boxes.get_mut(parent)
        {
            let removed = owner.children.swap_remove(sibling);
            debug_assert_eq!(removed, id);
            if let Some(&moved) = owner.children.get(sibling) {
                self.boxes[moved].sibling = sibling;
            }
            self.dirty.insert(parent);
        }
    }

    pub(crate) fn retire(&mut self, id: LayoutBoxId) {
        self.dirty.remove(&id);
        if self.boxes.contains_key(id) {
            self.unlink(id);
            self.boxes.remove(id);
        }
    }

    pub(crate) fn invalidate(&mut self, id: LayoutBoxId) {
        self.dirty.insert(id);
    }

    /// Called as numeric parents are finalized, including static probes.
    pub(crate) fn observe_parent(&mut self, id: LayoutBoxId, parent: Option<LayoutBoxId>) {
        if self.boxes.get(id).is_none_or(|b| b.parent != parent) {
            self.dirty.insert(id);
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.boxes.len()
    }

    pub(crate) fn children_of(&self, id: LayoutBoxId) -> &[LayoutBoxId] {
        &self.boxes[id].children
    }

    pub(crate) fn geometry_and_overflow(
        &self,
        id: LayoutBoxId,
    ) -> (OverflowBoxGeometry, LayoutRect) {
        let result = &self.boxes[id];
        (result.geometry, result.scrollable_overflow)
    }

    pub(crate) fn scroll_size(&self, id: LayoutBoxId, reversed: taffy::Point<bool>) -> LayoutSize {
        let (geometry, overflow) = self.geometry_and_overflow(id);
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
    ) -> Vec<LayoutBoxId>
    where
        N: Copy + Debug + Eq + Hash,
    {
        // A new child can precede its parent in storage. Install all new
        // owners before reconnecting either end of a changed edge.
        let mut dirty = std::mem::take(&mut self.dirty);
        for &id in &dirty {
            if !self.boxes.contains_key(id) {
                self.boxes
                    .insert(id, BoxLayoutResult::new(project_box(world, viewport, id)));
            }
        }
        for &id in &dirty {
            let parent = overflow_parent(world, id);
            if parent != self.boxes[id].parent {
                self.unlink(id);
                if let Some(parent) = parent {
                    self.link(id, parent);
                    self.dirty.insert(parent);
                }
            }
        }
        debug_assert_eq!(self.boxes.len(), world.len());
        dirty.extend(self.dirty.drain());
        let mut affected = Vec::new();
        for &id in dirty.iter().chain(touched) {
            // New child membership, padding, clipping or direction can
            // change even unvisited children's contributions.
            self.boxes[id].child_bounds = None;
            let mut current = Some(id);
            while let Some(id) = current {
                let result = &mut self.boxes[id];
                if std::mem::replace(&mut result.affected, true) {
                    break;
                }
                affected.push(id);
                current = result.parent;
            }
        }
        dirty.clear();
        self.dirty = dirty;
        for &id in &affected {
            let result = &mut self.boxes[id];
            result.geometry = project_box(world, viewport, id);
            if let Some(parent) = result.parent {
                self.boxes[parent].remaining += 1;
            }
        }
        let ready = affected
            .iter()
            .copied()
            .filter(|&id| self.boxes[id].remaining == 0)
            .collect();
        self.resolve(world, ready, affected.len(), true);
        affected
    }

    fn resolve<N>(
        &mut self,
        world: &LayoutWorld<N>,
        mut ready: VecDeque<LayoutBoxId>,
        count: usize,
        retained: bool,
    ) where
        N: Copy + Debug + Eq + Hash,
    {
        let mut resolved = 0;
        while let Some(id) = ready.pop_front() {
            self.resolve_one(world, id, retained);
            resolved += 1;
            let result = &mut self.boxes[id];
            result.affected = false;
            if let Some(parent) = result.parent {
                if retained && self.boxes[parent].child_bounds.is_some() {
                    self.update_child_bounds(world, parent, id);
                }
                let remaining = &mut self.boxes[parent].remaining;
                *remaining = remaining
                    .checked_sub(1)
                    .expect("overflow child count underflowed");
                if *remaining == 0 {
                    ready.push_back(parent);
                }
            }
        }
        assert_eq!(
            resolved, count,
            "overflow dependencies must form an acyclic forest"
        );
    }

    fn resolve_one<N>(
        &mut self,
        world: &LayoutWorld<N>,
        index: LayoutBoxId,
        retain_child_bounds: bool,
    ) where
        N: Copy + Debug + Eq + Hash,
    {
        const WIDE_PARENT_CHILDREN: usize = 64;

        let children = &self.boxes[index].children;
        let descendent_bounds = if let Some(bounds) = &self.boxes[index].child_bounds {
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
            self.boxes[index].child_bounds = Some(bounds.into_boxed_slice());
            union
        } else {
            children
                .iter()
                .fold(OverflowBounds::EMPTY, |bounds, &child| {
                    bounds.union(self.child_bounds_for(world, index, child))
                })
        };
        let local = OverflowBounds::from_rect(self.boxes[index].geometry.local_overflow);
        self.boxes[index].scrollable_overflow = local.union(descendent_bounds).rect();
    }

    fn update_child_bounds<N>(
        &mut self,
        world: &LayoutWorld<N>,
        index: LayoutBoxId,
        child: LayoutBoxId,
    ) where
        N: Copy + Debug + Eq + Hash,
    {
        let position = self.boxes[child].sibling;
        let updated = self.child_bounds_for(world, index, child);
        let owner = &mut self.boxes[index];
        let bounds = owner.child_bounds.as_mut().expect("retained child bounds");
        let mut node = owner.children.len() + position;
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
        parent: LayoutBoxId,
        child: LayoutBoxId,
    ) -> OverflowBounds
    where
        N: Copy + Debug + Eq + Hash,
    {
        self.child_contribution(world, parent, child)
            .map_or(OverflowBounds::EMPTY, OverflowBounds::from_rect)
    }

    fn child_contribution<N>(
        &self,
        world: &LayoutWorld<N>,
        parent: LayoutBoxId,
        child: LayoutBoxId,
    ) -> Option<LayoutRect>
    where
        N: Copy + Debug + Eq + Hash,
    {
        let (geometry, mut visual_overflow) = self.geometry_and_overflow(child);
        let child_box = &world.boxes[child];
        // The editor is a single line in local coordinates. Count overflow
        // on both ends (including negative text-indent), then add only the
        // extra inline extent to the field's scrollport, which includes padding.
        match child_box.anonymous_reason {
            Some(LayoutAnonymousReason::TextFieldPlaceholder) => return None,
            Some(LayoutAnonymousReason::TextFieldEditor) => {
                let extra = visual_overflow.width - geometry.local_scrollport.width;
                let mut rect = self.boxes[parent].geometry.local_scrollport;
                let reversed = world.boxes[parent].style.reversed_scroll_axes();
                if child_box.is_vertical_text_field_content() {
                    rect.height += extra;
                    if reversed.y {
                        rect.y -= extra;
                    }
                } else {
                    rect.width += extra;
                    if reversed.x {
                        rect.x -= extra;
                    }
                }
                return Some(rect);
            }
            _ => {}
        }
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

        let parent_box = &world.boxes[parent];
        let parent_is_grid = matches!(
            parent_box.style.display(),
            LayoutDisplay::Grid | LayoutDisplay::InlineGrid
        );
        let scrolls_in_flow_bounds = !parent_is_grid && world.establishes_scroll_container(parent);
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
                    .filter(|&owner| owner == parent)
                    .and(parent_box.inline_layout.as_ref())
                    .is_none_or(|context| context.relative_height_is_definite);
                let content_box = self.boxes[parent].geometry.content_box;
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

pub(crate) fn overflow_parent<N>(world: &LayoutWorld<N>, id: LayoutBoxId) -> Option<LayoutBoxId>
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
    let resolved_transform = if layout_box.is_vertical_text_field_content() {
        // Project the editor, including selection and clipping, as one unit.
        ResolvedLayoutTransform {
            transform: LayoutTransform2D::new([0.0, 1.0, -1.0, 0.0, 0.0, 0.0]),
            establishes_property_space: true,
            ..ResolvedLayoutTransform::IDENTITY
        }
    } else {
        layout_box
            .style
            .resolved_2d_transform(border_box.width, border_box.height)
    };
    let local_scrollport = if is_root {
        LayoutRect::new(
            0.0,
            0.0,
            viewport.css_width as f32,
            viewport.css_height as f32,
        )
    } else if layout_box.is_text_field_content()
        && let Some(control) = layout_box.layout_parent
    {
        // Clip the line at the inline padding. In the block direction ink
        // can extend beyond the line box up to the field's own clip.
        let field = world.boxes[control].final_layout;
        let (start, extent) = if layout_box.is_vertical_text_field_content() {
            (layout.location.x - field.size.width, field.size.width)
        } else {
            (-layout.location.y, field.size.height)
        };
        LayoutRect::new(0.0, start, border_box.width, extent)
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
        let vertical = context.fragments.vertical.is_some();
        for line in &context.fragments.lines {
            local_overflow =
                local_overflow.union(inline_bounds(line.scrollable_rect(rtl, vertical)));
        }
        for fragment in context.fragments.text.iter(&context.source_map) {
            let line = &context.fragments.lines[fragment.line_index];
            let rect = inline_scrollable_rect(fragment.rect, line, rtl, vertical);
            local_overflow = local_overflow.union(inline_bounds(rect));
        }
        // These are structural inline boxes. Atomic boxes and their descendants
        // contribute their own overflow through child_contribution instead.
        for fragment in &context.fragments.boxes {
            let line = &context.fragments.lines[fragment.line_index];
            let rect = inline_scrollable_rect(fragment.rect, line, rtl, vertical);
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
    vertical: bool,
) -> LayoutRect {
    let scrollable = line.scrollable_rect(rtl, vertical);
    if scrollable != line.rect {
        if vertical {
            let top = rect.y.max(scrollable.y);
            let bottom = rect.bottom().min(scrollable.bottom());
            rect.y = top.min(bottom);
            rect.height = (bottom - top).max(0.0);
        } else {
            let left = rect.x.max(scrollable.x);
            let right = rect.right().min(scrollable.right());
            rect.x = left.min(right);
            rect.width = (right - left).max(0.0);
        }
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
