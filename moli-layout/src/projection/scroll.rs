use std::{collections::HashMap, fmt::Debug, hash::Hash, mem::size_of, num::NonZeroU32};

use crate::{
    FrozenLayoutBox, LayoutError, LayoutOutputBoxId, LayoutPoint, LayoutScrollExtent,
    LayoutScrollbarGeometry, LayoutWorld, PaintPixelGrid, layout_tree::LayoutScrollbarControls,
    style::ResolvedLayoutTransform,
};

use super::{
    coordinates::{BoxPlacement, ResolvedCoordinates, resolve_coordinate_spaces},
    sticky::StickyConstraints,
};

/// Stable inputs for reprojecting a single frozen Document. Local box and
/// fragment geometry, clip chains and scroll ranges stay in the frozen tree.
pub(crate) struct ScrollProjection<N> {
    pub(crate) publication: Option<std::sync::Arc<()>>,
    // The paint inputs survive a scroll, a staged placement does not.
    pub(super) scroll_revision: u64,
    pub(super) root: LayoutOutputBoxId,
    // When a layout edit also scrolls the viewport, unchanged coordinates
    // are still relative to the reference used by the last full projection.
    pub(super) viewport_translation: Option<ScrollTranslation>,
    /// A single movement here would exceed the ordinary staging budget.
    /// Every direct numeric child was verified to be a static leaf.
    pub(super) ordinary_parent: Option<LayoutOutputBoxId>,
    pub(super) fixed: Vec<usize>,
    pub(super) placements: Vec<BoxPlacement>,
    pub(crate) allocation_bytes: std::sync::OnceLock<usize>,
    pub(super) layout_origins: Vec<LayoutPoint>,
    pub(super) sticky: HashMap<usize, StickyConstraints>,
    pub(crate) scroll_sources: Vec<(LayoutOutputBoxId, N)>,
    local: Option<LocalScrollSpaces>,
}

/// A local scroll moves a whole coordinate branch by the same viewport
/// translation. Box matrices stay at their published offsets.
struct LocalScrollSpaces {
    box_spaces: Vec<Option<NonZeroU32>>,
    spaces: Vec<LocalScrollSpace>,
    has_translation: bool,
}

struct LocalScrollSpace {
    box_id: LayoutOutputBoxId,
    parent: Option<NonZeroU32>,
    published_offset: LayoutPoint,
    translation: ScrollTranslation,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct ScrollTranslation {
    pub(crate) visual: [f64; 2],
    pub(crate) untransformed: [f64; 2],
}

impl LocalScrollSpaces {
    fn new(box_count: usize) -> Self {
        Self {
            box_spaces: vec![None; box_count],
            spaces: Vec::new(),
            has_translation: false,
        }
    }

    fn resolve_box(
        &mut self,
        index: usize,
        parent: Option<LayoutOutputBoxId>,
        own_offset: Option<LayoutPoint>,
    ) {
        // Coordinate resolution visits the parent before any of its children.
        let parent = self.inherited(parent);
        self.box_spaces[index] = if let Some(published_offset) = own_offset {
            self.spaces.push(LocalScrollSpace {
                box_id: LayoutOutputBoxId::from_index(index),
                parent,
                published_offset,
                translation: ScrollTranslation::default(),
            });
            let space = u32::try_from(self.spaces.len()).expect("scroll space fits box ID");
            Some(NonZeroU32::new(space).expect("one-based scroll space"))
        } else {
            parent
        };
    }

    // A scroll container translates its children, never itself.
    fn inherited(&self, parent: Option<LayoutOutputBoxId>) -> Option<NonZeroU32> {
        parent.and_then(|id| self.box_spaces[id.index()])
    }

    fn refresh<N>(
        &mut self,
        boxes: &[FrozenLayoutBox<N>],
        offsets: &HashMap<LayoutOutputBoxId, LayoutPoint>,
    ) {
        self.has_translation = false;
        for index in 0..self.spaces.len() {
            let space = &self.spaces[index];
            let mut translation = space.parent.map_or_else(ScrollTranslation::default, |id| {
                self.spaces[id.get() as usize - 1].translation
            });
            let layout_box = &boxes[space.box_id.index()];
            let offset = offsets
                .get(&space.box_id)
                .copied()
                .unwrap_or(layout_box.scroll_extent.applied_offset);
            let dx = f64::from(space.published_offset.x) - f64::from(offset.x);
            let dy = f64::from(space.published_offset.y) - f64::from(offset.y);
            if dx != 0.0 || dy != 0.0 {
                self.has_translation = true;
                let [a, b, c, d, _, _] = layout_box.coordinate_space.local_to_viewport.coefficients;
                translation.visual[0] += a * dx + c * dy;
                translation.visual[1] += b * dx + d * dy;
                translation.untransformed[0] += dx;
                translation.untransformed[1] += dy;
            }
            self.spaces[index].translation = translation;
        }
    }

    fn reset<N>(
        &mut self,
        boxes: &[FrozenLayoutBox<N>],
        offsets: &HashMap<LayoutOutputBoxId, LayoutPoint>,
    ) {
        self.has_translation = false;
        for space in &mut self.spaces {
            space.published_offset = offsets
                .get(&space.box_id)
                .copied()
                .unwrap_or(boxes[space.box_id.index()].scroll_extent.applied_offset);
            space.translation = ScrollTranslation::default();
        }
    }
}

fn requested_offset<N>(b: &FrozenLayoutBox<N>, css_offset: LayoutPoint) -> LayoutPoint {
    let zoom = b.geometry.effective_zoom;
    let extent = &b.scroll_extent;
    let requested = LayoutPoint::new(css_offset.x * zoom, css_offset.y * zoom);
    clamp_scroll_offset(requested, extent.minimum_offset, extent.maximum_offset)
}

pub(super) fn offset_changed<N>(b: &FrozenLayoutBox<N>, css_offset: LayoutPoint) -> bool {
    requested_offset(b, css_offset) != b.scroll_extent.applied_offset
}

fn ordinary_leaf<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    index: usize,
    record: &FrozenLayoutBox<N>,
    parent: &FrozenLayoutBox<N>,
    placement: BoxPlacement,
) -> bool {
    let item = &world.boxes[index];
    item.kind == crate::LayoutBoxKind::PrincipalBlock
        && item.children.is_empty()
        && item.layout_children.is_empty()
        && !item.inline_formatting_context
        && !item.is_replaced()
        && !item.style.is_floated()
        && record.position == crate::LayoutPosition::Static
        && record.layout_parent == placement.parent
        && record.parent == placement.parent
        && record.structural_parent == placement.parent
        && !record.is_in_top_layer
        && !record.scroll_extent.is_scroll_container
        && placement.transform == ResolvedLayoutTransform::IDENTITY
        && crate::layout_tree::BranchTranslation::relative(
            record.layout_origin_in_document,
            parent.layout_origin_in_document,
        ) == placement.location
}

impl<N: Copy + Debug + Eq + Hash> ScrollProjection<N> {
    pub(super) fn new(
        world: &LayoutWorld<N>,
        boxes: &[FrozenLayoutBox<N>],
        placement: impl Fn(usize) -> Result<(BoxPlacement, Option<StickyConstraints>), LayoutError>,
    ) -> Result<Self, LayoutError> {
        let mut projection = Self {
            publication: None,
            scroll_revision: 0,
            viewport_translation: None,
            ordinary_parent: None,
            fixed: Vec::new(),
            allocation_bytes: Default::default(),
            root: world.output_id(world.root),
            placements: Vec::with_capacity(boxes.len()),
            layout_origins: Vec::new(),
            sticky: HashMap::new(),
            scroll_sources: Vec::new(),
            local: None,
        };
        // At most one parent can have more than half the tree as its
        // direct children. Count validated leaves during the placement pass,
        // including boxes allocated earlier than their parent.
        let mut leaves = 0;
        let mut incompatible = false;
        for index in 0..boxes.len() {
            let (base, constraints) = placement(index)?;
            if !incompatible
                && let Some(parent) = boxes[index].layout_parent
                && parent != projection.root
                && world.boxes[parent.index()].layout_children.len() > boxes.len() / 2
            {
                projection.ordinary_parent = Some(parent);
                incompatible =
                    !ordinary_leaf(world, index, &boxes[index], &boxes[parent.index()], base);
                leaves += 1;
            }
            if base.fixed && base.parent.is_none() {
                projection.fixed.push(index);
            }
            projection.placements.push(base);
            if let Some(constraints) = constraints {
                projection.sticky.insert(index, constraints);
            }
            if boxes[index].scroll_extent.is_scroll_container
                && let Some(source) = world.boxes[index].source()
            {
                projection
                    .scroll_sources
                    .push((LayoutOutputBoxId::from_index(index), source));
            }
        }
        projection.ordinary_parent = projection.ordinary_parent.filter(|id| {
            !incompatible
                && leaves == world.boxes[id.index()].layout_children.len()
                && projection
                    .scroll_sources
                    .iter()
                    .all(|&(owner, _)| owner == projection.root)
                && projection.sticky.is_empty()
                && projection.fixed.is_empty()
        });
        if !projection.sticky.is_empty() {
            projection.layout_origins = boxes
                .iter()
                .map(|item| item.geometry.layout_origin_in_document)
                .collect();
        }
        Ok(projection)
    }

    pub(super) fn resolve_initial(
        &mut self,
        world: &LayoutWorld<N>,
        viewport_scroll: LayoutPoint,
        boxes: &[FrozenLayoutBox<N>],
        paint_grid: Option<PaintPixelGrid>,
    ) -> Result<ResolvedCoordinates, LayoutError> {
        let mut local = (self.sticky.is_empty()
            && self.scroll_sources.iter().any(|&(id, _)| id != self.root))
        .then(|| LocalScrollSpaces::new(self.placements.len()));
        let coordinates = resolve_coordinate_spaces(
            self.root,
            viewport_scroll,
            self.placements.len(),
            paint_grid,
            |index| Ok(self.placement(index)),
            |id| {
                let extent = &boxes[id.index()].scroll_extent;
                extent.is_scroll_container.then_some(extent.applied_offset)
            },
            |index, parent| {
                if let Some(local) = &mut local {
                    let extent = &boxes[index].scroll_extent;
                    let owns_space = index != self.root.index()
                        && extent.is_scroll_container
                        && world.boxes[index].source().is_some();
                    local.resolve_box(index, parent, owns_space.then_some(extent.applied_offset));
                }
            },
        )?;
        self.local = local;
        Ok(coordinates)
    }

    pub(super) fn placement(&self, index: usize) -> (BoxPlacement, Option<StickyConstraints>) {
        (self.placements[index], self.sticky.get(&index).copied())
    }

    pub(super) fn resolved_transform(&self, index: usize) -> ResolvedLayoutTransform {
        self.placements[index].transform
    }

    pub(super) fn has_local_translation(&self) -> bool {
        self.local
            .as_ref()
            .is_some_and(|local| local.has_translation)
    }

    pub(super) fn local_space_growth(&self, count: usize) -> usize {
        self.local.as_ref().map_or(0, |local| {
            count.saturating_sub(local.box_spaces.capacity()) * size_of::<Option<NonZeroU32>>()
        })
    }

    /// Scoped edits preserve every scroll owner. New records inherit the
    /// nearest retained ancestor's content space, including when a pseudo
    /// was allocated before its parent.
    pub(super) fn splice_local_spaces(&mut self, prefix: usize) {
        let Some(local) = &mut self.local else { return };
        local.box_spaces.truncate(prefix);
        local
            .box_spaces
            .reserve_exact(self.placements.len() - prefix);
        for b in &self.placements[prefix..] {
            let mut parent = b.parent;
            while let Some(p) = parent
                && p.index() >= prefix
            {
                parent = self.placements[p.index()].parent;
            }
            let inherited = local.inherited(parent);
            local.box_spaces.push(inherited);
        }
    }

    pub(crate) fn estimated_bytes(&self) -> usize {
        size_of::<Self>()
            + self.fixed.capacity() * size_of::<usize>()
            + self.placements.capacity() * size_of::<BoxPlacement>()
            + self.layout_origins.capacity() * size_of::<LayoutPoint>()
            + self.sticky.capacity() * size_of::<(usize, StickyConstraints)>()
            + self.scroll_sources.capacity() * size_of::<(LayoutOutputBoxId, N)>()
            + self.local.as_ref().map_or(0, |local| {
                local.box_spaces.capacity() * size_of::<Option<NonZeroU32>>()
                    + local.spaces.capacity() * size_of::<LocalScrollSpace>()
            })
    }

    #[inline]
    pub(crate) fn local_translation(&self, box_index: usize) -> Option<&ScrollTranslation> {
        if let Some(translation) = &self.viewport_translation {
            return Some(translation);
        }
        let local = self.local.as_ref()?;
        if !local.has_translation {
            return None;
        }
        let id = local.inherited(self.placements[box_index].parent)?;
        Some(&local.spaces[id.get() as usize - 1].translation)
    }

    pub(crate) fn refresh(
        &mut self,
        boxes: &mut [FrozenLayoutBox<N>],
        scrollbar_controls: &mut [LayoutScrollbarControls],
        viewport_scroll: &mut LayoutPoint,
        scroll_offset: &impl Fn(N) -> LayoutPoint,
    ) -> Result<bool, LayoutError> {
        let mut offsets = HashMap::new();
        for &(id, source) in &self.scroll_sources {
            let layout_box = &boxes[id.index()];
            let extent = &layout_box.scroll_extent;
            let applied = requested_offset(layout_box, scroll_offset(source));
            if applied != extent.applied_offset {
                offsets.insert(id, applied);
            }
        }
        if offsets.is_empty() {
            return Ok(false);
        }
        let new_viewport_scroll = offsets.get(&self.root).copied().unwrap_or(*viewport_scroll);
        if self.ordinary_parent.is_some()
            && self.sticky.is_empty()
            && self.fixed.is_empty()
            && self.local.is_none()
        {
            // Keep the same reference as staged placements. A viewport-only
            // scroll cannot change the document origin of any static box.
            let delta = self.viewport_translation.unwrap_or_default().visual;
            let shift = [
                (f64::from(viewport_scroll.x) + delta[0]) - f64::from(new_viewport_scroll.x),
                (f64::from(viewport_scroll.y) + delta[1]) - f64::from(new_viewport_scroll.y),
            ];
            self.viewport_translation = (shift != [0., 0.]).then_some(ScrollTranslation {
                visual: shift,
                untransformed: shift,
            });
        } else if let Some(local) = &mut self.local
            && self.viewport_translation.is_none()
            && *viewport_scroll == LayoutPoint::ZERO
            && new_viewport_scroll == LayoutPoint::ZERO
        {
            local.refresh(boxes, &offsets);
        } else {
            let coordinates = resolve_coordinate_spaces(
                self.root,
                new_viewport_scroll,
                boxes.len(),
                None,
                |index| Ok(self.placement(index)),
                |id| {
                    let extent = &boxes[id.index()].scroll_extent;
                    extent
                        .is_scroll_container
                        .then(|| offsets.get(&id).copied().unwrap_or(extent.applied_offset))
                },
                |_, _| {},
            )?;
            for (index, ((layout_box, coordinate), adjustment)) in boxes
                .iter_mut()
                .zip(coordinates.spaces)
                .zip(coordinates.position_adjustments)
                .enumerate()
            {
                layout_box.coordinate_space = coordinate
                    .in_viewport(LayoutOutputBoxId::from_index(index), new_viewport_scroll);
                if let Some(origin) = self.layout_origins.get(index) {
                    layout_box.geometry.layout_origin_in_document =
                        LayoutPoint::new(origin.x + adjustment.x, origin.y + adjustment.y);
                }
            }
            self.viewport_translation = None;
            if let Some(local) = &mut self.local {
                local.reset(boxes, &offsets);
            }
        }
        for (id, offset) in offsets {
            apply_scroll_offset(
                &mut boxes[id.index()].scroll_extent,
                scrollbar_controls,
                offset,
            );
        }
        *viewport_scroll = new_viewport_scroll;
        self.scroll_revision = self.scroll_revision.wrapping_add(1);
        Ok(true)
    }
}

pub(super) fn clamp_scroll_offset(
    requested: LayoutPoint,
    minimum: LayoutPoint,
    maximum: LayoutPoint,
) -> LayoutPoint {
    let clamp = |value: f32, min, max| {
        let finite = if value.is_finite() { value } else { 0.0 };
        finite.clamp(min, max)
    };
    LayoutPoint::new(
        clamp(requested.x, minimum.x, maximum.x),
        clamp(requested.y, minimum.y, maximum.y),
    )
}

fn apply_scroll_offset(
    extent: &mut LayoutScrollExtent,
    scrollbar_controls: &mut [LayoutScrollbarControls],
    offset: LayoutPoint,
) {
    extent.applied_offset = offset;
    let update = |bar: &mut LayoutScrollbarGeometry, value, visible, total| {
        *bar = LayoutScrollbarGeometry::new(
            bar.axis,
            bar.frame,
            bar.minimum_offset,
            bar.maximum_offset,
            value,
            visible,
            total,
        );
    };
    let Some(index) = extent.scrollbar_controls_index() else {
        return;
    };
    let controls = &mut scrollbar_controls[index];
    if let Some(bar) = &mut controls.horizontal_scrollbar {
        update(
            bar,
            offset.x,
            extent.scrollport.width,
            extent.scroll_size.width,
        );
    }
    if let Some(bar) = &mut controls.vertical_scrollbar {
        update(
            bar,
            offset.y,
            extent.scrollport.height,
            extent.scroll_size.height,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_local_scroll_spaces_follow_parents_with_later_indices() {
        let id = LayoutOutputBoxId::from_index;
        // The target is in the inner scroller. Neither scroller appears before
        // its descendants in storage.
        let parents = [None, Some(id(2)), Some(id(3)), Some(id(0))];
        let mut local = LocalScrollSpaces::new(parents.len());
        resolve_coordinate_spaces(
            id(0),
            LayoutPoint::ZERO,
            parents.len(),
            None,
            |index| {
                Ok((
                    BoxPlacement {
                        parent: parents[index],
                        location: LayoutPoint::ZERO,
                        transform: ResolvedLayoutTransform::IDENTITY,
                        fixed: false,
                    },
                    None,
                ))
            },
            |_| None,
            |index, parent| {
                let offset = (index >= 2).then_some(LayoutPoint::ZERO);
                local.resolve_box(index, parent, offset);
            },
        )
        .unwrap();

        assert_eq!(local.spaces[0].box_id, id(3));
        assert_eq!(local.spaces[1].box_id, id(2));
        assert_eq!(local.spaces[1].parent, NonZeroU32::new(1));
        assert_eq!(
            parents.map(|parent| local.inherited(parent)).to_vec(),
            vec![None, NonZeroU32::new(2), NonZeroU32::new(1), None]
        );
    }
}
