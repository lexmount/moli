//! Streaming hit-test candidates and caret projections derived per query.

use std::{collections::HashSet, fmt::Debug, hash::Hash};

use unicode_segmentation::UnicodeSegmentation;

use super::{
    model::{
        FramePlacement, LayoutBoxModel, LayoutClipChainId, LayoutClipNode, LayoutCoordinateSpaceId,
        LayoutFragment, LayoutFragmentId, LayoutFragmentKind, LayoutOutputBoxId, LayoutPoint,
        LayoutQuad, LayoutRect, LayoutSize, LayoutTransform2D,
    },
    tree::{FrozenLayoutTree, InlineSvgLayoutId},
};

/// One point-resolved surface in the exact front-to-back paint stack.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LayoutPaintedSurfaceHit<N> {
    Dom(LayoutHit<N>),
    Control(crate::LayoutScrollbarHit<N>),
}

impl<N: Copy> LayoutPaintedSurfaceHit<N> {
    pub fn paint_order(self) -> u64 {
        match self {
            Self::Dom(hit) => hit.paint_order.unwrap_or(0),
            Self::Control(hit) => hit.paint_order,
        }
    }
}

/// One hit-test candidate in fragment storage order.
#[derive(Clone, Debug, PartialEq)]
struct LayoutHitTestEntry<N> {
    source: N,
    fragment: LayoutFragmentId,
    coordinate_space: LayoutCoordinateSpaceId,
    clip_chain: Option<LayoutClipChainId>,
    local_rect: LayoutRect,
    paint_order: u64,
    svg_layout: Option<InlineSvgLayoutId>,
    is_text: bool,
    visible: bool,
    pointer_events: bool,
}

/// Result of resolving a point against hit candidates derived from the tree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutHit<N> {
    pub source: N,
    /// The real provider identifies the exact fragment. Explicit mock
    /// providers can return a source-only hit without manufacturing a
    /// tree-local fragment identity.
    pub fragment: Option<LayoutFragmentId>,
    /// Exact paint ordinal for a real frozen-tree fragment. Explicit mock
    /// providers may return a source-only hit without one.
    pub paint_order: Option<u64>,
    pub local_point: LayoutPoint,
    pub is_text: bool,
}

/// Caret geometry resolved from the same text fragments and coordinate spaces
/// as Range geometry and hit testing.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutCaretPosition<N> {
    pub source: N,
    /// Present when `source` owns a rendered text fragment. The offset uses
    /// the source node's UTF-16 code-unit coordinate space.
    pub utf16_offset: Option<usize>,
    /// For text hits, whether the pointer chose the logical start of the fragment.
    /// This disambiguates interior offsets in fragments sharing one grapheme.
    pub at_source_start: bool,
    pub rect: LayoutQuad,
    /// Source boxes from the selected fragment towards the construction root.
    /// This lets tree-scope retargeting use the same pass without retaining
    /// output-local box identifiers or forcing a follow-up layout.
    pub ancestor_boxes: Vec<(N, LayoutBoxModel)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutTextControlCaret {
    /// The UTF-16 offset of the hit grapheme edge in the control value.
    pub offset: usize,
    /// The UTF-16 start of the hit grapheme, for selecting its word.
    pub source_start: usize,
}

struct TextFragmentCaret {
    offset: usize,
    source_start: usize,
    at_source_start: bool,
}

impl TextFragmentCaret {
    fn normalized(self, text: &str) -> Option<LayoutTextControlCaret> {
        let mut caret = LayoutTextControlCaret {
            offset: self.offset,
            source_start: self.source_start,
        };
        if self.offset == 0 || (text.is_ascii() && !text.contains("\r\n")) {
            return (self.offset <= text.len()).then_some(caret);
        }
        // Several source fragments can share a shaped grapheme rectangle.
        // Snap interior offsets to the edge on the fragment's hit side.
        let mut start = 0;
        for grapheme in text.graphemes(true) {
            let end = start + grapheme.encode_utf16().count();
            if start < caret.source_start && caret.source_start < end {
                caret.source_start = start;
            }
            if self.offset <= end {
                if start < self.offset && self.offset < end {
                    caret.offset = if self.at_source_start { start } else { end };
                }
                return Some(caret);
            }
            start = end;
        }
        None
    }
}

/// Snap an interior UTF-16 offset to the hit edge of its grapheme. For a
/// saved offset invalidated by an edit, advance to the next boundary.
pub fn text_caret_offset(text: &str, utf16_offset: usize, at_source_start: bool) -> Option<usize> {
    TextFragmentCaret {
        offset: utf16_offset,
        source_start: utf16_offset,
        at_source_start,
    }
    .normalized(text)
    .map(|caret| caret.offset)
}

impl<N> FrozenLayoutTree<N>
where
    N: Copy + Debug + Eq + Hash,
{
    pub fn pending_svg_hit_viewports(
        &self,
        point: LayoutPoint,
    ) -> impl Iterator<Item = (N, LayoutSize)> + '_ {
        self.svg_viewports().filter_map(move |(source, viewport)| {
            if !self.viewport.contains(point) || viewport.geometry_projected {
                return None;
            }
            let geometry = self.local_geometry(viewport.owner)?;
            let inverse = self
                .local_to_viewport(geometry.coordinate_space)?
                .inverse()?;
            if viewport.clips_overflow && !geometry.content_box.contains(inverse.map_point(point)) {
                return None;
            }
            self.point_passes_clip_chain(point, geometry.clip_chain)
                .then_some((source, viewport.size))
        })
    }

    /// Resolve the placement when the hit is inside the frame's content box.
    pub fn frame_placement_for_hit(&self, frame: N, hit: LayoutHit<N>) -> Option<FramePlacement> {
        let id = self.fragment_box_id(hit.fragment?)?;
        let layout_box = self.boxes.local().get(id.index())?;
        if layout_box.principal_source != Some(frame)
            || !layout_box.geometry.content_box.contains(hit.local_point)
        {
            return None;
        }
        self.frame_placement(id)
    }

    pub fn hit_test(
        &self,
        viewport_point: LayoutPoint,
        ignore_pointer_events_none: bool,
    ) -> Option<LayoutHit<N>> {
        if !self.viewport.contains(viewport_point) {
            return None;
        }
        self.hit_test_in_subtree(viewport_point, ignore_pointer_events_none)
    }

    /// The embedding node enforces its own overflow and clip policy.
    pub(crate) fn hit_test_in_subtree(
        &self,
        point: LayoutPoint,
        ignore_pointer_events_none: bool,
    ) -> Option<LayoutHit<N>> {
        #[cfg(feature = "projection-bench")]
        let _read = super::read_profile::Read::start(self.measurement, "hit");
        let mut clips = PointClipQuery::new(self, point);
        let mut foremost: Option<LayoutHit<N>> = None;
        for run in self.hit_test_runs(point) {
            for entry in run
                .iter()
                .filter_map(|fragment| self.hit_test_entry(fragment))
            {
                if foremost.is_some_and(|hit| hit.paint_order >= Some(entry.paint_order)) {
                    continue;
                }
                let svg_hit = entry.svg_layout.and_then(|id| {
                    let (layout, size, point) = self.svg_hit_context(id, &entry, &mut clips)?;
                    let mut hit = layout.first_hit_at(size, point, ignore_pointer_events_none)?;
                    hit.paint_order = Some(entry.paint_order);
                    Some(hit)
                });
                let hit = svg_hit
                    .or_else(|| self.hit_for_entry(&entry, ignore_pointer_events_none, &mut clips));
                if let Some(hit) = hit {
                    foremost = Some(hit);
                }
            }
        }
        foremost
    }

    pub fn hit_test_all(
        &self,
        viewport_point: LayoutPoint,
        ignore_pointer_events_none: bool,
    ) -> Vec<LayoutHit<N>> {
        if !self.viewport.contains(viewport_point) {
            return Vec::new();
        }
        self.hit_test_all_in_subtree(viewport_point, ignore_pointer_events_none)
    }

    /// The caller has already enforced the embedding viewport's clip policy.
    pub(crate) fn hit_test_all_in_subtree(
        &self,
        point: LayoutPoint,
        ignore_pointer_events_none: bool,
    ) -> Vec<LayoutHit<N>> {
        #[cfg(feature = "projection-bench")]
        let _read = super::read_profile::Read::start(self.measurement, "hits");
        let mut hits = self.collect_dom_hits(point, ignore_pointer_events_none);
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.paint_order));
        let mut seen = HashSet::new();
        hits.retain(|hit| seen.insert(hit.source));
        hits
    }

    fn collect_dom_hits(
        &self,
        point: LayoutPoint,
        ignore_pointer_events_none: bool,
    ) -> Vec<LayoutHit<N>> {
        let mut clips = PointClipQuery::new(self, point);
        let mut hits = Vec::new();
        for run in self.hit_test_runs(point) {
            for entry in run
                .iter()
                .filter_map(|fragment| self.hit_test_entry(fragment))
            {
                if let Some(id) = entry.svg_layout
                    && let Some((layout, size, point)) =
                        self.svg_hit_context(id, &entry, &mut clips)
                {
                    let start = hits.len();
                    layout.append_hits_at(size, point, ignore_pointer_events_none, &mut hits);
                    for hit in &mut hits[start..] {
                        hit.paint_order = Some(entry.paint_order);
                    }
                }
                if let Some(hit) =
                    self.hit_for_entry(&entry, ignore_pointer_events_none, &mut clips)
                {
                    hits.push(hit);
                }
            }
        }
        hits
    }

    /// Resolves every DOM or UA-control surface under one point in exact
    /// front-to-back paint order. Consumers can skip stale DOM sources without
    /// accidentally promoting a geometrically lower scrollbar over a live
    /// overlay.
    pub fn painted_surface_hits(
        &self,
        viewport_point: LayoutPoint,
        ignore_pointer_events_none: bool,
    ) -> Vec<LayoutPaintedSurfaceHit<N>> {
        if !self.viewport.contains(viewport_point) {
            return Vec::new();
        }
        let mut hits = self
            .collect_dom_hits(viewport_point, ignore_pointer_events_none)
            .into_iter()
            .map(LayoutPaintedSurfaceHit::Dom)
            .chain(
                self.control_surface_hits(viewport_point)
                    .into_iter()
                    .map(LayoutPaintedSurfaceHit::Control),
            )
            .collect::<Vec<_>>();
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.paint_order()));
        hits
    }

    /// Returns the topmost scrollbar among controls. Mouse dispatch uses
    /// [`Self::painted_surface_hits`] to account for occluding DOM fragments.
    pub fn scrollbar_hit_test(
        &self,
        viewport_point: LayoutPoint,
    ) -> Option<crate::LayoutScrollbarHit<N>> {
        self.control_surface_hits(viewport_point)
            .into_iter()
            .max_by_key(|hit| hit.paint_order)
    }

    fn control_surface_hits(
        &self,
        viewport_point: LayoutPoint,
    ) -> Vec<crate::LayoutScrollbarHit<N>> {
        let mut hits = Vec::new();
        for controls in &self.scrollbar_controls {
            let Some(paint_order) = controls.paint_order else {
                continue;
            };
            let layout_box = &self.boxes.local()[controls.owner.index()];
            if !layout_box.visible || !layout_box.pointer_events {
                continue;
            }
            let Some(source) = layout_box.geometry_source.or(layout_box.hit_source) else {
                continue;
            };
            let is_root = layout_box.id == self.root_box;
            if !self.point_passes_clip_chain(viewport_point, controls.clip_chain) {
                continue;
            }
            let local_to_viewport = if is_root {
                LayoutTransform2D::IDENTITY
            } else {
                let Some(transform) = self.local_to_viewport(layout_box.geometry.coordinate_space)
                else {
                    continue;
                };
                transform
            };
            let Some(viewport_to_local) = local_to_viewport.inverse() else {
                continue;
            };
            let local_point = viewport_to_local.map_point(viewport_point);
            for scrollbar in controls
                .vertical_scrollbar
                .iter()
                .chain(controls.horizontal_scrollbar.as_ref())
            {
                let Some(part) = scrollbar.part_at(local_point, controls.scrollbar_colors) else {
                    continue;
                };
                hits.push(crate::LayoutScrollbarHit {
                    source,
                    scrollbar: *scrollbar,
                    part,
                    local_point,
                    viewport_to_local,
                    paint_order: paint_order.get(),
                });
                break;
            }
        }
        hits
    }

    pub fn caret_position(&self, viewport_point: LayoutPoint) -> Option<LayoutCaretPosition<N>> {
        if !self.viewport.contains(viewport_point) {
            return None;
        }
        let mut clips = PointClipQuery::new(self, viewport_point);
        // Caret queries need distant candidates too. For equal distances
        // prefer the frontmost entry.
        let mut entries = self
            .fragments
            .iter()
            .filter_map(|fragment| self.hit_test_entry(fragment))
            .collect::<Vec<_>>();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.paint_order));
        let top_entry = entries
            .iter()
            .find(|entry| self.hit_for_entry(entry, true, &mut clips).is_some())?;
        let top_box = self.fragment_box_id(top_entry.fragment)?;
        let text_entry = entries
            .iter()
            .filter(|entry| entry.is_text)
            .filter(|entry| {
                self.fragment_box_id(entry.fragment)
                    .is_some_and(|box_id| self.box_is_construction_descendant_of(box_id, top_box))
            })
            .filter_map(|entry| {
                self.hit_entry_distance_to_point(entry, viewport_point)
                    .map(|distance| (entry, distance))
            })
            .min_by(|(_, left), (_, right)| left.total_cmp(right))
            .map(|(entry, _)| entry);
        if let Some(entry) = text_entry {
            return self.caret_position_for_text_entry(entry, viewport_point);
        }

        let fragment = self.fragment(top_entry.fragment)?;
        let local_to_viewport = self.local_to_viewport(top_entry.coordinate_space)?;
        let inverse = local_to_viewport.inverse()?;
        let local_point = inverse.map_point(viewport_point);
        let caret_x = if local_point.x <= fragment.rect.x + fragment.rect.width / 2.0 {
            fragment.rect.x
        } else {
            fragment.rect.right()
        };
        let rect = local_to_viewport.map_rect(LayoutRect::new(
            caret_x,
            fragment.rect.y,
            0.0,
            fragment.rect.height,
        ));
        Some(LayoutCaretPosition {
            source: top_entry.source,
            utf16_offset: None,
            at_source_start: false,
            rect,
            ancestor_boxes: self.ancestor_box_models(top_box),
        })
    }

    /// Finds the hit edge of the nearest text fragment in the editor, even
    /// when a selection gesture has left the control's border box.
    pub fn text_control_caret(
        &self,
        source: N,
        point: LayoutPoint,
        value: &str,
    ) -> Option<LayoutTextControlCaret> {
        let control = self
            .boxes
            .local()
            .iter()
            .find(|layout_box| layout_box.principal_source == Some(source))?;
        let (_, owner, line_index, line_start, local_point) = self
            .boxes
            .local()
            .iter()
            .filter(|layout_box| layout_box.parent == Some(control.id))
            .flat_map(|editor| &editor.fragments)
            .filter_map(|id| {
                let fragment = self.fragment(*id)?;
                let LayoutFragmentKind::Line {
                    owner,
                    line_index,
                    text_control_start: Some(start),
                } = fragment.kind
                else {
                    return None;
                };
                let local_point = self
                    .local_to_viewport(fragment.coordinate_space)?
                    .inverse()?
                    .map_point(point);
                Some((fragment.rect, owner, line_index, start, local_point))
            })
            .min_by(|(a, _, _, _, ap), (b, _, _, _, bp)| {
                distance_to_interval(ap.y, a.y, a.bottom()).total_cmp(&distance_to_interval(
                    bp.y,
                    b.y,
                    b.bottom(),
                ))
            })?;
        let nearest_fragment = self
            .boxes
            .local()
            .iter()
            .filter(|layout_box| layout_box.parent == Some(owner))
            .flat_map(|text| &text.fragments)
            .filter_map(|id| self.fragment(*id))
            .filter(|fragment| {
                fragment.rect.width > 0.0
                    && matches!(fragment.kind, LayoutFragmentKind::Text { line_index: index, .. }
                    if index == line_index)
            })
            .min_by(|a, b| {
                distance_to_interval(local_point.x, a.rect.x, a.rect.right()).total_cmp(
                    &distance_to_interval(local_point.x, b.rect.x, b.rect.right()),
                )
            });
        let caret = nearest_fragment
            .and_then(|fragment| text_fragment_caret(fragment, local_point.x))
            .map_or(
                TextFragmentCaret {
                    offset: line_start as usize,
                    source_start: line_start as usize,
                    at_source_start: true,
                },
                |(caret, _)| caret,
            );
        caret.normalized(value)
    }

    /// Revalidate a grapheme boundary after selectstart. Scrolling can clip
    /// a rendered fragment without invalidating its DOM insertion positions.
    pub fn is_caret_candidate(&self, source: N, utf16_offset: usize) -> bool {
        self.boxes.local().iter().any(|layout_box| {
            layout_box.visible
                && layout_box.hit_source == Some(source)
                && layout_box.fragments.iter().any(|id| {
                    matches!(
                        self.fragment(*id).map(|fragment| &fragment.kind),
                        Some(LayoutFragmentKind::Text { source_utf16_range, .. })
                            if utf16_offset == source_utf16_range.start
                                || utf16_offset == source_utf16_range.end
                    )
                })
        })
    }

    /// Keep the inner loop over a slice. A one-shot layout has a single
    /// dense slice. Retained layouts can skip entire runs before scanning.
    fn hit_test_runs(&self, point: LayoutPoint) -> impl Iterator<Item = &[LayoutFragment]> + '_ {
        // Test a formatting context in its own space before visiting its
        // fragments. Scroll and sticky offsets come from the same publication.
        // SVG can hit content outside the bounds of its fragments.
        let groups = self.boxes.translations();
        let records = self.boxes.local();
        let mut last_parent = None;
        let mut space = super::hit_index::HitSpace {
            group: None,
            base: [0., 0.],
            point,
            // Shared placements exclude local scroll sources, sticky and
            // viewport-fixed owners. Only viewport scroll can change here.
            shift: self
                .scroll_projection
                .as_ref()
                .and_then(|s| s.local_translation(self.root_box.index()))
                .map_or([0., 0.], |t| t.visual),
        };
        self.fragments.filtered_runs(move |runs| {
            #[cfg(feature = "projection-bench")]
            super::read_profile::Read::hit_run();
            let run = &runs[0];
            let id = run.items[0].coordinate_space;
            let owner = &records[id.index() - 1];
            if owner.svg_layout.is_some() {
                return 0;
            }
            if !groups.is_empty()
                && let Some(parent) = owner.layout_parent
            {
                if last_parent != Some(parent) {
                    last_parent = Some(parent);
                    space.group = groups.get(parent);
                    space.base = space.group.map_or([0., 0.], |_| {
                        #[cfg(feature = "projection-bench")]
                        super::read_profile::Read::coordinate();
                        let [_, _, _, _, x, y] = records[parent.index()]
                            .coordinate_space
                            .local_to_viewport
                            .coefficients;
                        [x, y]
                    });
                }
                if let Some(count) = self.boxes.hit_index.skip(runs, records, &space) {
                    return count;
                }
                if let Some(offset) = space.offset(owner) {
                    return usize::from(!run.bounds.contains(space.local(offset)));
                }
            }
            usize::from(
                !self
                    .local_to_viewport(id)
                    .and_then(LayoutTransform2D::inverse)
                    .is_some_and(|inverse| run.bounds.contains(inverse.map_point(point))),
            )
        })
    }

    /// Storage order can differ from paint order. Callers compare the
    /// published ordinals after resolving geometric hits.
    fn hit_test_entry(&self, fragment: &LayoutFragment) -> Option<LayoutHitTestEntry<N>> {
        #[cfg(feature = "projection-bench")]
        super::read_profile::Read::hit_fragment();
        let paint_order = fragment.paint_order?.get();
        let (box_id, is_text) = match fragment.kind {
            LayoutFragmentKind::Box { box_id } | LayoutFragmentKind::InlineBox { box_id, .. } => {
                (box_id, false)
            }
            LayoutFragmentKind::Text { box_id, .. } => (box_id, true),
            LayoutFragmentKind::Line { .. } => return None,
        };
        let layout_box = self.boxes.local().get(box_id.index())?;
        let source = layout_box.hit_source?;
        if !layout_box.visible && layout_box.svg_layout.is_none() {
            return None;
        }
        Some(LayoutHitTestEntry {
            source,
            fragment: fragment.id,
            coordinate_space: fragment.coordinate_space,
            clip_chain: fragment.clip_chain,
            local_rect: fragment.rect,
            paint_order,
            svg_layout: layout_box.svg_layout,
            is_text,
            visible: layout_box.visible,
            pointer_events: layout_box.pointer_events,
        })
    }

    fn caret_position_for_text_entry(
        &self,
        entry: &LayoutHitTestEntry<N>,
        viewport_point: LayoutPoint,
    ) -> Option<LayoutCaretPosition<N>> {
        let fragment = self.fragment(entry.fragment)?;
        let LayoutFragmentKind::Text { box_id, .. } = fragment.kind else {
            return None;
        };
        let local_to_viewport = self.local_to_viewport(entry.coordinate_space)?;
        let local_point = local_to_viewport.inverse()?.map_point(viewport_point);
        let (caret, caret_x) = text_fragment_caret(fragment, local_point.x)?;
        Some(LayoutCaretPosition {
            source: entry.source,
            utf16_offset: Some(caret.offset),
            at_source_start: caret.at_source_start,
            rect: local_to_viewport.map_rect(LayoutRect::new(
                caret_x,
                fragment.rect.y,
                0.0,
                fragment.rect.height,
            )),
            ancestor_boxes: self.ancestor_box_models(box_id),
        })
    }

    fn hit_entry_distance_to_point(
        &self,
        entry: &LayoutHitTestEntry<N>,
        viewport_point: LayoutPoint,
    ) -> Option<f64> {
        let local_to_viewport = self.local_to_viewport(entry.coordinate_space)?;
        let local_point = local_to_viewport.inverse()?.map_point(viewport_point);
        let nearest_local = LayoutPoint::new(
            local_point
                .x
                .clamp(entry.local_rect.x, entry.local_rect.right()),
            local_point
                .y
                .clamp(entry.local_rect.y, entry.local_rect.bottom()),
        );
        let nearest_viewport = local_to_viewport.map_point(nearest_local);
        if !self.point_passes_clip_chain(nearest_viewport, entry.clip_chain) {
            return None;
        }
        let dx = f64::from(nearest_viewport.x - viewport_point.x);
        let dy = f64::from(nearest_viewport.y - viewport_point.y);
        Some(dx * dx + dy * dy)
    }

    fn fragment_box_id(&self, fragment: LayoutFragmentId) -> Option<LayoutOutputBoxId> {
        match self.fragment(fragment)?.kind {
            LayoutFragmentKind::Box { box_id }
            | LayoutFragmentKind::InlineBox { box_id, .. }
            | LayoutFragmentKind::Text { box_id, .. } => Some(box_id),
            LayoutFragmentKind::Line { owner, .. } => Some(owner),
        }
    }

    /// The generated box's pseudo-element, whose style can differ from its hit source.
    pub fn fragment_pseudo(&self, fragment: LayoutFragmentId) -> Option<crate::LayoutPseudo> {
        self.boxes
            .local()
            .get(self.fragment_box_id(fragment)?.index())?
            .pseudo
    }

    fn box_is_construction_descendant_of(
        &self,
        mut candidate: LayoutOutputBoxId,
        ancestor: LayoutOutputBoxId,
    ) -> bool {
        loop {
            if candidate == ancestor {
                return true;
            }
            let Some(parent) = self.local_geometry(candidate).and_then(|box_| box_.parent) else {
                return false;
            };
            candidate = parent;
        }
    }

    fn ancestor_box_models(&self, mut box_id: LayoutOutputBoxId) -> Vec<(N, LayoutBoxModel)> {
        let mut seen = HashSet::new();
        let mut ancestors = Vec::new();
        loop {
            if let Some(source) = self
                .boxes
                .local()
                .get(box_id.index())
                .and_then(|layout_box| layout_box.geometry_source)
                && seen.insert(source)
                && let Some(model) = self.box_model_for_source(source)
            {
                ancestors.push((source, model));
            }
            let Some(parent) = self.local_geometry(box_id).and_then(|box_| box_.parent) else {
                break;
            };
            box_id = parent;
        }
        ancestors
    }

    fn hit_for_entry(
        &self,
        entry: &LayoutHitTestEntry<N>,
        ignore_pointer_events_none: bool,
        clips: &mut PointClipQuery<'_, N>,
    ) -> Option<LayoutHit<N>> {
        if !entry.visible || (!ignore_pointer_events_none && !entry.pointer_events) {
            return None;
        }
        let inverse = self.local_to_viewport(entry.coordinate_space)?.inverse()?;
        let local_point = inverse.map_point(clips.point);
        if !entry.local_rect.contains(local_point) {
            return None;
        }
        if !clips.passes(entry.clip_chain) {
            return None;
        }
        Some(LayoutHit {
            source: entry.source,
            fragment: Some(entry.fragment),
            paint_order: Some(entry.paint_order),
            local_point,
            is_text: entry.is_text,
        })
    }

    fn svg_hit_context(
        &self,
        id: InlineSvgLayoutId,
        entry: &LayoutHitTestEntry<N>,
        clips: &mut PointClipQuery<'_, N>,
    ) -> Option<(&crate::SvgLayoutResult<N>, LayoutSize, LayoutPoint)> {
        let svg = self.published_svg_layouts.as_ref()?.at(id);
        let input = svg.result.as_deref()?;
        let geometry = self.local_geometry(svg.viewport.owner)?;
        let inverse = self
            .local_to_viewport(geometry.coordinate_space)?
            .inverse()?;
        let local = inverse.map_point(clips.point);
        let point = LayoutPoint::new(
            (local.x - geometry.content_box.x) / geometry.effective_zoom,
            (local.y - geometry.content_box.y) / geometry.effective_zoom,
        );
        clips
            .passes(entry.clip_chain)
            .then_some((input, svg.viewport.size, point))
    }
}

impl<N> FrozenLayoutTree<N>
where
    N: Copy + Debug + Eq + Hash,
{
    fn point_passes_clip(&self, viewport_point: LayoutPoint, node: &LayoutClipNode) -> bool {
        self.local_to_viewport(node.coordinate_space)
            .and_then(LayoutTransform2D::inverse)
            .is_some_and(|inverse| node.rect.contains(inverse.map_point(viewport_point)))
    }

    fn point_passes_clip_chain(
        &self,
        viewport_point: LayoutPoint,
        mut clip: Option<LayoutClipChainId>,
    ) -> bool {
        while let Some(id) = clip {
            let Some(node) = self.clip_chain.get(id.index()) else {
                return false;
            };
            if !self.point_passes_clip(viewport_point, node) {
                return false;
            }
            clip = node.parent;
        }
        true
    }
}

fn distance_to_interval(value: f32, start: f32, end: f32) -> f32 {
    (value - value.clamp(start, end)).abs()
}

fn text_fragment_caret(fragment: &LayoutFragment, x: f32) -> Option<(TextFragmentCaret, f32)> {
    let LayoutFragmentKind::Text {
        source_utf16_range,
        rtl,
        ..
    } = &fragment.kind
    else {
        return None;
    };
    let on_left_half = x <= fragment.rect.x + fragment.rect.width * 0.5;
    let at_source_start = on_left_half != *rtl;
    let offset = if at_source_start {
        source_utf16_range.start
    } else {
        source_utf16_range.end
    };
    let caret_x = if on_left_half {
        fragment.rect.x
    } else {
        fragment.rect.right()
    };
    Some((
        TextFragmentCaret {
            offset,
            source_start: source_utf16_range.start,
            at_source_start,
        },
        caret_x,
    ))
}

/// Scratch for exactly one viewport point. Shared clip ancestors are checked
/// once, and nothing survives the query or changes the retained tree.
struct PointClipQuery<'a, N: Copy + Debug + Eq + Hash> {
    tree: &'a FrozenLayoutTree<N>,
    point: LayoutPoint,
    results: Vec<Option<bool>>,
}

impl<'a, N: Copy + Debug + Eq + Hash> PointClipQuery<'a, N> {
    fn new(tree: &'a FrozenLayoutTree<N>, point: LayoutPoint) -> Self {
        Self {
            tree,
            point,
            results: Vec::new(),
        }
    }

    fn passes(&mut self, clip: Option<LayoutClipChainId>) -> bool {
        if clip.is_none() {
            return true;
        }
        // Allocate only after a candidate's local rectangle contains the point.
        if self.results.is_empty() {
            self.results.resize(self.tree.clip_chain.len(), None);
        }
        let mut current = clip;
        let passed = loop {
            let Some(id) = current else {
                break true;
            };
            let Some(result) = self.results.get(id.index()) else {
                break false;
            };
            if let Some(result) = result {
                break *result;
            }
            let node = &self.tree.clip_chain[id.index()];
            if !self.tree.point_passes_clip(self.point, node) {
                self.results[id.index()] = Some(false);
                break false;
            }
            current = node.parent;
        };
        // Propagate the chain result along the visited prefix. Walking it
        // twice avoids recursion or a second allocation for deep clip chains.
        current = clip;
        while let Some(id) = current {
            let Some(result) = self.results.get_mut(id.index()) else {
                break;
            };
            if result.is_some() {
                break;
            }
            *result = Some(passed);
            current = self.tree.clip_chain[id.index()].parent;
        }
        passed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FrozenCoordinateSpace, LayoutClipKind, LayoutSize, LayoutViewport};

    #[test]
    fn text_caret_offsets_advance_to_the_next_grapheme_boundary() {
        let text = "a😀e\u{301}z";
        let offsets = (0..=7)
            .map(|offset| text_caret_offset(text, offset, false))
            .collect::<Vec<_>>();
        assert_eq!(
            offsets,
            [
                Some(0),
                Some(1),
                Some(3),
                Some(3),
                Some(5),
                Some(5),
                Some(6),
                None
            ]
        );
    }

    #[test]
    fn shared_clip_results_are_scoped_to_one_point() {
        let root = LayoutClipChainId::from_index(0);
        let broad = LayoutClipChainId::from_index(1);
        let narrow = LayoutClipChainId::from_index(2);
        let tree = FrozenLayoutTree::new(
            0_u8,
            LayoutViewport::new(100, 100, 1.0),
            LayoutPoint::ZERO,
            LayoutSize::new(100.0, 100.0),
            LayoutOutputBoxId::from_index(0),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            FrozenCoordinateSpace {
                owner: None,
                local_to_viewport: LayoutTransform2D::IDENTITY,
                local_to_viewport_ignoring_css_transforms: LayoutTransform2D::IDENTITY,
            },
            [(None, 100.0), (Some(root), 200.0), (Some(root), 40.0)]
                .into_iter()
                .map(|(parent, size)| LayoutClipNode {
                    parent,
                    kind: parent.map_or(LayoutClipKind::Viewport, |_| {
                        LayoutClipKind::CssRect(LayoutOutputBoxId::from_index(0))
                    }),
                    coordinate_space: LayoutCoordinateSpaceId::from_index(0),
                    rect: LayoutRect::new(0.0, 0.0, size, size),
                })
                .collect(),
            Vec::new(),
        );
        let mut query = PointClipQuery::new(&tree, LayoutPoint::new(25.0, 25.0));
        assert!(query.results.is_empty());
        assert!(query.passes(Some(broad)));
        assert_eq!(query.results, [Some(true), Some(true), None]);
        assert!(query.passes(Some(narrow)));
        assert_eq!(query.results, [Some(true), Some(true), Some(true)]);

        for point in [
            LayoutPoint::new(75.0, 25.0),
            LayoutPoint::new(150.0, 25.0),
            LayoutPoint::new(f32::NAN, 0.0),
        ] {
            let mut query = PointClipQuery::new(&tree, point);
            for clip in [Some(broad), Some(narrow), Some(root), None, Some(broad)] {
                assert_eq!(
                    query.passes(clip),
                    tree.point_passes_clip_chain(point, clip)
                );
            }
        }
    }
}
