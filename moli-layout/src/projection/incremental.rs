//! Stage changed formatting contexts and any relocated construction slots.
//! The live tree remains readable until the renderer accepts the entire update.
use std::sync::Arc;

use super::{changes::Changes, *};
use crate::{LayoutCssImageReference, LayoutTreeRetentionMetrics, layout_tree::FragmentEdit};

pub(crate) struct ScopedOutput {
    order: crate::stacking::OrderEdit,
    pub(crate) roots: Vec<LayoutBoxId>,
    prior: Box<RetainedOutput>,
    pub(crate) prefix: usize,
    pub(crate) affected: Vec<LayoutBoxId>,
    pub(crate) record_limit: usize,
}

impl ScopedOutput {
    pub(crate) fn new<N: Copy + Debug + Eq + Hash>(
        prior: Box<RetainedOutput>,
        world: &LayoutWorld<N>,
        previous_roots: impl Iterator<Item = LayoutBoxId>,
    ) -> Self {
        Self {
            order: crate::stacking::OrderEdit::new(world, previous_roots),
            roots: Vec::new(),
            prior,
            prefix: world.len(),
            affected: Vec::new(),
            record_limit: usize::MAX,
        }
    }
}

pub(super) struct PaintIndex {
    pub(super) order: crate::stacking::OrderIndex,
    pub(super) last_clip: Option<usize>,
    pub(super) diagnostic_owners: Vec<usize>,
    pub(super) mixed_events: HashMap<LayoutBoxId, Vec<usize>>,
    pub(super) publication: Arc<()>,
}

pub(super) struct FragmentPatch {
    prior: Arc<()>,
    pub(super) svg: Vec<crate::pass::InlineSvgViewport>,
    scroll_revision: u64,
    boxes: usize,
    fragments: FragmentEdit,
    registrations: HashMap<usize, Vec<LayoutFragmentId>>,
    models: usize,
    changed_models: Vec<(usize, LayoutFragmentBoxModel)>,
    pub(super) geometry: local::PlacementEdit,
    rects: Vec<(LayoutFragmentId, LayoutRect)>,
    clip_rects: Vec<(LayoutClipChainId, LayoutRect)>,
    // Parallel to the sorted, generation-validated candidate records.
    changes: Vec<Changes>,
}

impl FragmentPatch {
    pub(super) fn writes(&self) -> (usize, usize) {
        (
            self.fragments.replacement_len() + self.rects.len(),
            self.clip_rects.len(),
        )
    }

    pub(super) fn retained_fragments(&self) -> usize {
        self.fragments.retained
    }
}

fn publication<N>(tree: &FrozenLayoutTree<N>) -> Option<&Arc<()>> {
    tree.scroll_projection.as_ref()?.publication.as_ref()
}

fn tail_target(fragment: &LayoutFragment, prefix: usize) -> bool {
    match fragment.kind {
        LayoutFragmentKind::Line { owner, .. } => owner.index() >= prefix,
        LayoutFragmentKind::Box { box_id }
        | LayoutFragmentKind::InlineBox { box_id, .. }
        | LayoutFragmentKind::Text { box_id, .. } => box_id.index() >= prefix,
    }
}

impl<'a, N: Copy + Debug + Eq + Hash> OutputProjection<'a, N> {
    pub(super) fn index_screen_output(&mut self, scroll: &mut ScrollProjection<N>) {
        let publication = Arc::new(());
        scroll.publication = Some(publication.clone());
        self.paint_metadata.index = Some(Box::new(PaintIndex {
            order: Default::default(),
            mixed_events: Default::default(),
            last_clip: None,
            diagnostic_owners: std::mem::take(&mut self.diagnostic_owners),
            publication,
        }));
    }

    pub(super) fn update_screen(
        world: &'a LayoutWorld<N>,
        viewport: LayoutViewport,
        overflow: &LayoutResults,
        offset: impl Fn(N) -> LayoutPoint,
        previous: &FrozenLayoutTree<N>,
        output: &mut ScopedOutput,
        svg_demand: crate::InlineSvgDemand<'_, N>,
        stats: &mut PublicationProfile,
    ) -> Option<(Self, FragmentPatch)> {
        stats.reason = "identity";
        let old = &mut output.prior.paint_metadata;
        let prefix = output.prefix;
        let index = old.index.as_deref_mut()?;
        let prior = publication(previous)?;
        if !Arc::ptr_eq(prior, &index.publication)
            || (previous.embedded_frames().next().is_some() && world.frame_owners.is_empty())
            || old.boxes.len() != previous.boxes.len()
            || prefix > world.len().min(previous.boxes.len())
        {
            return None;
        }
        stats.reason = "paint_order";
        let prefix =
            output
                .order
                .change(world, &output.roots, &mut index.order, &old.events, prefix)?;
        if (previous.has_svg_viewports() || !world.frame_owners.is_empty())
            && (prefix != world.len() || prefix != previous.boxes.len())
        {
            return None;
        }
        stats.reason = "viewports";
        let svg = world.stage_svg_viewports(previous, svg_demand)?;
        stats.reason = "ownership";
        if index.last_clip.is_some_and(|i| i >= prefix) {
            return None;
        }
        // Every owner emits a contiguous range in dense box order. A reference
        // crossing the cut requires rebuilding both sides of the registration.
        let (fragments, tail) = previous.fragments.edit(prefix)?;
        let mut models = previous.inline_box_models.len();
        for f in tail.iter().flat_map(|run| run.items.iter()) {
            if !tail_target(f, prefix) {
                return None;
            }
            models -= usize::from(f.inline_box_model.is_some());
        }
        if previous.boxes.local()[prefix..].iter().any(|b| {
            b.fragments.iter().any(|&id| {
                previous
                    .fragment(id)
                    .is_none_or(|f| f.coordinate_space.index() <= prefix)
            })
        }) {
            return None;
        }
        // A rewrap can add or remove inline decorations. Their model slots
        // must match before staging geometry for all the siblings that moved.
        let changed_owners = output
            .affected
            .iter()
            .map(|&id| world.boxes.index_of(id))
            .filter(|&i| i < prefix);
        for i in changed_owners.clone() {
            let Some(context) = &world.boxes[i].inline_layout else {
                continue;
            };
            // build_box_fragments emits inline boxes before text runs.
            let inline = previous
                .fragments
                .slice(old.boxes[i].inline_fragments.clone());
            if inline.partition_point(|f| f.inline_box_model.is_some())
                != context.fragments.boxes.len()
            {
                return None;
            }
        }
        stats.reason = "placements";
        let mut projection = Self::allocate(world, viewport, true);
        let geometry = projection.stage_records(
            previous,
            overflow,
            offset,
            &output.prior,
            prefix,
            &output.affected,
            output.record_limit,
            stats,
        )?;
        let mut patch = FragmentPatch {
            prior: prior.clone(),
            svg,
            scroll_revision: previous.scroll_projection.as_ref()?.scroll_revision,
            boxes: prefix,
            fragments,
            registrations: HashMap::new(),
            models,
            changed_models: Vec::new(),
            geometry,
            rects: Vec::new(),
            clip_rects: Vec::new(),
            changes: Vec::new(),
        };
        let meta = &mut output.prior.paint_metadata.boxes;
        meta.truncate(prefix);
        meta.reserve_exact(world.len() - prefix);
        meta.resize_with(world.len(), Default::default);
        stats.reason = "clips";
        let clips = projection.stage_clips(previous, meta, Some(&mut patch.clip_rects));
        stats.staged_clips = patch.clip_rects.len();
        clips?;
        stats.reason = "fragments";
        projection.paint_metadata = std::mem::take(&mut output.prior.paint_metadata);
        for (control, old) in projection
            .scrollbar_controls
            .iter_mut()
            .zip(&previous.scrollbar_controls)
        {
            control.paint_order = old.paint_order;
        }
        let scroll = previous.scroll_projection.as_deref()?;
        if stats.enabled || cfg!(test) {
            patch.changes = projection
                .boxes
                .iter()
                .enumerate()
                .map(|(slot, b)| {
                    let i = b.id.index();
                    if i >= prefix {
                        let mut delta = Changes::default();
                        delta.add(Changes::STRUCTURE | Changes::FRAGMENTS);
                        return delta;
                    }
                    let moved = scroll.placements[i] != patch.geometry.placements[slot]
                        || scroll
                            .layout_origins
                            .get(i)
                            .is_some_and(|&origin| origin != patch.geometry.origins[slot]);
                    Changes::between(&previous.boxes.local()[i], b, moved)
                })
                .collect();
        }
        for i in changed_owners {
            let mut metadata = std::mem::take(&mut projection.paint_metadata.boxes[i]);
            projection.paint_metadata.boxes[i].content_clip = metadata.content_clip;
            let rects = patch.rects.len();
            let matches = projection.matches_owner(previous, &mut metadata, i, &mut patch);
            stats.staged_fragments = projection.fragments.len();
            stats.staged_rects = patch.rects.len();
            if !matches {
                return None;
            }
            if !patch.changes.is_empty()
                && (patch.rects.len() != rects || patch.registrations.contains_key(&i))
            {
                patch.changes[projection.record_slot(i)].add(Changes::FRAGMENTS);
            }
            projection.paint_metadata.boxes[i] = metadata;
        }
        projection.fragments.clear();
        projection.inline_box_models.clear();
        for i in prefix..world.len() {
            projection.build_box_fragments(i);
        }
        stats.staged_fragments += projection.fragments.len();
        if projection.fragments.iter().any(|f| !tail_target(f, prefix)) {
            return None;
        }
        let index = projection.paint_metadata.index.as_mut()?;
        index.publication = patch.geometry.publication.clone();
        if prefix < world.len() {
            projection.assign_group_orders();
        }
        if projection.fragments.len() + patch.fragments.first_tail_id
            > crate::MAX_RETAINED_LAYOUT_FRAGMENTS
        {
            return None;
        }
        projection.offset_tail(&patch);
        // Retiring a shared placement changes the meaning of the stored
        // origins, even if the parent returns exactly to its initial position.
        let prior_groups = previous.boxes.translations();
        let groups = &patch.geometry.translations;
        if !prior_groups.is_empty() && !groups.unchanged(prior_groups) {
            for (item, delta) in projection.boxes.iter().zip(&mut patch.changes) {
                if let Some(parent) = item.layout_parent
                    && prior_groups.get(parent).is_some()
                    && groups.get(parent).is_none()
                {
                    delta.add(Changes::PLACEMENT);
                }
            }
        }
        if stats.enabled {
            let count = |flag| patch.changes.iter().filter(|c| c.has(flag)).count();
            tracing::info!(target: "moli_cpu_profile", stage = "layout_changes",
                candidates = patch.changes.len(), model = count(Changes::MODEL),
                placement = count(Changes::PLACEMENT), scroll = count(Changes::SCROLL),
                hit = count(Changes::HIT), structure = count(Changes::STRUCTURE),
                fragments = count(Changes::FRAGMENTS), unchanged = patch.changes.len() - count(u8::MAX));
        }
        stats.reason = "accepted";
        Some((projection, patch))
    }

    fn matches_owner(
        &mut self,
        previous: &FrozenLayoutTree<N>,
        metadata: &mut BoxPaintMetadata,
        i: usize,
        patch: &mut FragmentPatch,
    ) -> bool {
        let b = &self.world.boxes[i];
        if b.inline_flattened == metadata.direct_fragment.is_some() {
            return false;
        }
        if b.inline_layout.is_none() && metadata.inline_fragments == (0..0) {
            if let Some(id) = metadata.direct_fragment {
                let rect = self.boxes[self.record_slot(i)].geometry.border_box;
                let Some(old) = previous.fragment(id) else {
                    return false;
                };
                if old.rect != rect {
                    patch.rects.push((id, rect));
                }
            }
            return true;
        }
        let local = self.fragments.len();
        self.build_box_fragments(i);
        let (slot, old) = previous.fragments.owner(i);
        let current = &self.fragments[local..];
        if old.len() != current.len()
            || self.paint_metadata.boxes[i].inline_fragments.len()
                != metadata.inline_fragments.len()
            || current.iter().zip(old).any(|(a, b)| {
                a.coordinate_space != b.coordinate_space
                    || a.kind != b.kind
                    || a.inline_box_model
                        .map(|m| self.inline_box_models[m.get() as usize - 1])
                        != b.inline_box_model
                            .map(|m| previous.inline_box_models[m.get() as usize - 1])
            })
        {
            return self
                .replace_owner(previous, metadata, i, patch, slot, local)
                .is_some();
        }
        for (a, b) in current.iter().zip(old) {
            if a.rect != b.rect {
                patch.rects.push((b.id, a.rect));
            }
        }
        let owner = self.world.boxes.id_at(i);
        let Some(context) = &self.world.boxes[i].inline_layout else {
            return true;
        };
        let index = self.paint_metadata.index.as_ref().unwrap();
        if let Some(events) = index.mixed_events.get(&owner) {
            for e in events.clone() {
                self.assign_orders(e..e + 1, None);
            }
            // The order is local to each event. Replaying a mixed run must
            // give its exact previous order for every surviving hit.
            let range = self.paint_metadata.boxes[i].inline_fragments.clone();
            return self.fragments[range]
                .iter()
                .map(|f| f.paint_order)
                .eq(previous
                    .fragments
                    .slice(metadata.inline_fragments.clone())
                    .iter()
                    .map(|f| f.paint_order));
        }
        let visible = context.visible_lines(context.fragments.lines.len());
        old.iter().take(current.len()).all(|f| match f.kind {
            LayoutFragmentKind::Text { line_index, .. }
            | LayoutFragmentKind::InlineBox { line_index, .. } => {
                (line_index < visible) == f.paint_order.is_some()
            }
            _ => true,
        })
    }

    /// A paragraph owns its lines and the registrations of its flattened
    /// text and inline children. A mixed IFC also owns interleaved paint
    /// events, which must be rebuilt together with the stacking context.
    fn replace_owner(
        &self,
        previous: &FrozenLayoutTree<N>,
        metadata: &mut BoxPaintMetadata,
        i: usize,
        patch: &mut FragmentPatch,
        slot: usize,
        local: usize,
    ) -> Option<()> {
        let id = self.world.boxes.id_at(i);
        let context = self.world.boxes[id].inline_layout.as_ref()?;
        let visible = context.visible_lines(context.fragments.lines.len());
        let index = self.paint_metadata.index.as_ref()?;
        if index.mixed_events.contains_key(&id) || i >= index.order.base_len() {
            return None;
        }
        let base = previous.fragments.owner(i).1;
        let direct = base.first()?;
        let mut text = base.iter().filter_map(|f| match f.kind {
            LayoutFragmentKind::Text { .. } => f.paint_order,
            _ => None,
        });
        let mut rank = text.next()?.get();
        let target = |f: &LayoutFragment| match f.kind {
            LayoutFragmentKind::Box { box_id }
            | LayoutFragmentKind::Text { box_id, .. }
            | LayoutFragmentKind::InlineBox { box_id, .. } => box_id.index(),
            LayoutFragmentKind::Line { owner, .. } => owner.index(),
        };
        let mut edges = base.iter().filter(|f| f.inline_box_model.is_some());
        let mut registrations = HashMap::<usize, Vec<LayoutFragmentId>>::new();
        for old in base {
            registrations.entry(target(old)).or_default();
        }
        let mut items = self.fragments[local..].to_vec();
        let start = patch.fragments.allocate(items.len())?;
        for (offset, fragment) in items.iter_mut().enumerate() {
            fragment.id = LayoutFragmentId::from_index(start + offset);
            registrations
                .entry(target(fragment))
                .or_default()
                .push(fragment.id);
            match fragment.kind {
                LayoutFragmentKind::Box { box_id }
                    if offset == 0 && box_id.index() == i && fragment.kind == direct.kind =>
                {
                    fragment.paint_order = direct.paint_order;
                    fragment.clip_chain = direct.clip_chain;
                }
                LayoutFragmentKind::Line { .. } => {}
                LayoutFragmentKind::InlineBox { line_index, .. } => {
                    // The glyph count can change independently of inline
                    // decorations. Reuse a model slot only for the same
                    // visible edge, line and owner in the same order.
                    let old = edges.next()?;
                    if old.kind != fragment.kind
                        || old.coordinate_space != fragment.coordinate_space
                        || old.paint_order.is_some() != (line_index < visible)
                    {
                        return None;
                    }
                    let model =
                        self.inline_box_models[fragment.inline_box_model?.get() as usize - 1];
                    patch
                        .changed_models
                        .push((old.inline_box_model?.get() as usize - 1, model));
                    fragment.inline_box_model = old.inline_box_model;
                    fragment.paint_order = old.paint_order;
                    fragment.clip_chain = old.clip_chain;
                }
                LayoutFragmentKind::Text { line_index, .. } => {
                    fragment.clip_chain = metadata.content_clip;
                    if line_index < visible {
                        fragment.paint_order = std::num::NonZeroU64::new(rank);
                        rank += 1;
                    }
                }
                _ => return None,
            }
        }
        if edges.next().is_some() {
            return None;
        }
        for (slot, refs) in registrations {
            if slot >= patch.boxes
                || self
                    .boxes
                    .binary_search_by_key(&slot, |b| b.id.index())
                    .is_err()
            {
                return None;
            }
            let old = &previous.boxes.local()[slot].fragments;
            if old.iter().any(|&f| {
                previous
                    .fragment(f)
                    .is_none_or(|f| f.coordinate_space.index() != i + 1)
            }) {
                return None;
            }
            patch.geometry.retained_bytes = patch.geometry.retained_bytes
                - old.capacity() * size_of::<LayoutFragmentId>()
                + refs.capacity() * size_of::<LayoutFragmentId>();
            if patch.registrations.insert(slot, refs).is_some() {
                return None;
            }
        }
        metadata.direct_fragment = Some(items.first()?.id);
        let inline = &self.paint_metadata.boxes[i].inline_fragments;
        metadata.inline_fragments = start + (inline.start - local)..start + (inline.end - local);
        patch.fragments.replace(slot, base.len(), items);
        Some(())
    }

    fn offset_tail(&mut self, patch: &FragmentPatch) {
        let offset = |id: &mut LayoutFragmentId| {
            *id = LayoutFragmentId::from_index(id.index() + patch.fragments.first_tail_id)
        };
        for f in &mut self.fragments {
            offset(&mut f.id);
            if let Some(model) = f.inline_box_model {
                f.inline_box_model = NonZeroU32::new(model.get() + patch.models as u32);
            }
        }
        for b in self
            .boxes
            .iter_mut()
            .filter(|b| b.id.index() >= patch.boxes)
        {
            b.geometry.fragments.iter_mut().for_each(offset);
        }
        for meta in &mut self.paint_metadata.boxes[patch.boxes..] {
            if let Some(id) = &mut meta.direct_fragment {
                offset(id);
            }
            if meta.inline_fragments != (0..0) {
                meta.inline_fragments.start += patch.fragments.first_tail_id;
                meta.inline_fragments.end += patch.fragments.first_tail_id;
            }
        }
    }
}

/// A screen solve can leave the unchanged fragment prefix in the current
/// publication. Keep the candidate private until all of its IDs are usable.
pub struct ScreenLayoutPass<N: Copy + Debug + Eq + Hash> {
    measurement: u64,
    pass: LayoutPassResult<N>,
    pending: Option<FragmentPatch>,
}

pub struct ScreenLayoutUpdate<N: Copy + Debug + Eq + Hash> {
    pass: LayoutPassResult<N>,
    patch: FragmentPatch,
}

impl<N: Copy + Debug + Eq + Hash> ScreenLayoutPass<N> {
    pub(super) fn new(
        pass: LayoutPassResult<N>,
        pending: Option<FragmentPatch>,
        measurement: u64,
    ) -> Self {
        Self {
            pass,
            pending,
            measurement,
        }
    }
    pub fn measurement_id(&self) -> u64 {
        self.measurement
    }
    pub fn metrics(&self) -> LayoutPassMetrics {
        self.pass.metrics
    }
    pub fn retained_inline_layout_hits(&self) -> usize {
        self.pass.retained_inline_layout_hits()
    }
    pub fn has_reusable_layout_work(&self) -> bool {
        self.pass.has_reusable_layout_work()
    }
    pub fn record_svg_geometry(
        &mut self,
        scenes: Vec<crate::SvgLayoutUpdate<N>>,
    ) -> Result<(), LayoutError> {
        self.pass.record_svg_geometry(scenes)
    }
    pub fn take_css_image_references(&mut self) -> Vec<LayoutCssImageReference<N>> {
        self.pass.take_css_image_references()
    }
    pub fn into_complete(self) -> Result<LayoutPassResult<N>, LayoutError> {
        self.into_update()
            .map_err(|_| LayoutError::NoLayoutSnapshot)
    }
    /// Return a complete pass immediately or an update requiring its original publication.
    pub fn into_update(self) -> Result<LayoutPassResult<N>, Box<ScreenLayoutUpdate<N>>> {
        match self.pending {
            None => Ok(self.pass),
            Some(patch) => Err(Box::new(ScreenLayoutUpdate {
                pass: self.pass,
                patch,
            })),
        }
    }
}

impl<N: Copy + Debug + Eq + Hash> ScreenLayoutUpdate<N> {
    #[cfg(test)]
    pub(crate) fn projected_boxes(&self) -> usize {
        self.pass.tree.boxes.len()
    }

    /// Test oracle for an unchanged topology. Full traversal is deliberately
    /// confined to tests. Local IDs in replaced paragraph runs can differ.
    #[cfg(test)]
    pub(crate) fn check_coverage(&self, old: &FrozenLayoutTree<N>, full: &FrozenLayoutTree<N>) {
        assert_eq!(old.boxes.len(), full.boxes.len());
        // Compare runs once per owner, including model values rather than
        // publication-local slots. A full scan per owner would be quadratic.
        let runs = |tree: &FrozenLayoutTree<N>| {
            let mut grouped = vec![Vec::new(); tree.boxes.len() + 1];
            for f in tree.fragments.iter() {
                let model = f
                    .inline_box_model
                    .map(|slot| tree.inline_box_models[slot.get() as usize - 1]);
                grouped[f.coordinate_space.index()].push((
                    f.kind.clone(),
                    f.rect,
                    f.paint_order,
                    f.clip_chain,
                    model,
                ));
            }
            grouped
        };
        let before_runs = runs(old);
        let after_runs = runs(full);
        for (i, (before, after)) in old.boxes.iter().zip(&full.boxes).enumerate() {
            let found = self
                .pass
                .boxes
                .binary_search_by_key(&i, |b| b.id.index())
                .ok()
                .map_or_else(Changes::default, |slot| self.patch.changes[slot]);
            let mut expected = after.clone();
            expected.geometry.fragments.clear();
            expected.svg_layout = None;
            // Compare the semantics of grid allocations and the resolved
            // scroll mapping. A fresh tree can store an equivalent mapping
            // without the previous publication's lazy scroll adjustment.
            if before.resolved_grid_tracks == expected.resolved_grid_tracks {
                expected.resolved_grid_tracks = before.resolved_grid_tracks.clone();
            }
            if old.coordinate_space(before.geometry.coordinate_space)
                == full.coordinate_space(after.geometry.coordinate_space)
            {
                expected.coordinate_space = before.coordinate_space;
            }
            let delta = Changes::between(before, &expected, false);
            assert!(
                found.has(Changes::MODEL) == delta.has(Changes::MODEL)
                    || (found.has(Changes::MODEL) && before.resolved_grid_tracks.is_some()),
                "model {i}"
            );
            assert_eq!(
                found.has(Changes::SCROLL),
                delta.has(Changes::SCROLL),
                "scroll {i}"
            );
            assert_eq!(found.has(Changes::HIT), delta.has(Changes::HIT), "hit {i}");
            assert_eq!(
                found.has(Changes::STRUCTURE),
                delta.has(Changes::STRUCTURE),
                "structure {i}"
            );
            assert!(
                !delta.has(Changes::PLACEMENT)
                    || found.has(Changes::PLACEMENT)
                    || before.layout_parent.is_some_and(|p| self
                        .patch
                        .geometry
                        .translations
                        .get(p)
                        .is_some()),
                "placement {i}"
            );
            if before_runs[i + 1] != after_runs[i + 1] {
                assert!(found.has(Changes::FRAGMENTS), "missing fragment owner {i}");
            }
        }
    }

    /// Child layout precedes the atomic commit of all affected Documents.
    pub fn frame_viewport(&self, frame: &crate::FrozenEmbeddedFrame<N>) -> LayoutViewport {
        self.patch
            .geometry
            .resized_frames
            .get(&frame.parent_box())
            .map_or(frame.viewport, |&(_, viewport)| viewport)
    }

    /// Affected frame owners need their placements republished.
    pub fn frame_placements_changed(&self) -> bool {
        self.patch.geometry.frame_placements_changed
    }

    fn matches(&self, tree: &FrozenLayoutTree<N>) -> bool {
        !tree.boxes.materialized()
            && publication(tree).is_some_and(|p| Arc::ptr_eq(p, &self.patch.prior))
            && tree
                .scroll_projection
                .as_ref()
                .is_some_and(|s| s.scroll_revision == self.patch.scroll_revision)
    }

    /// Account for reused allocations before committing. Growing either array
    /// uses reserve_exact so the checked capacity covers the published tree.
    pub fn retention_metrics(
        &self,
        tree: &FrozenLayoutTree<N>,
    ) -> Option<LayoutTreeRetentionMetrics> {
        if !self.matches(tree) {
            return None;
        }
        let mut result = self
            .pass
            .retention_metrics()
            .combined(tree.embedded_retention());

        fn growth<T>(old: &Vec<T>, prefix: usize, tail: &Vec<T>) -> isize {
            let final_capacity = old.capacity().max(prefix + tail.len());
            (final_capacity as isize - tail.capacity() as isize) * size_of::<T>() as isize
        }
        let suffix = &self.pass.tree;
        let changed = suffix
            .boxes
            .partition_point(|b| b.id.index() < self.patch.boxes);
        let total = self.patch.boxes - changed + suffix.boxes.len();
        let scroll = tree.scroll_projection.as_deref()?;
        result.box_count += self.patch.boxes - changed;
        result.fragment_count += self.patch.retained_fragments();
        result.estimated_geometry_bytes = result
            .estimated_geometry_bytes
            .saturating_add(self.patch.geometry.retained_bytes)
            .saturating_add_signed(
                self.patch
                    .fragments
                    .growth(&tree.fragments, &suffix.fragments),
            )
            .saturating_add(tree.clip_chain.capacity() * size_of::<LayoutClipNode>())
            .saturating_add(tree.image_sources.capacity() * size_of::<N>())
            .saturating_add_signed(growth(
                tree.boxes.local(),
                self.patch.boxes - changed,
                suffix.boxes.local(),
            ))
            .saturating_add(tree.split_inline_allocations())
            .saturating_add(scroll.estimated_bytes())
            .saturating_add(scroll.local_space_growth(total))
            .saturating_add(
                total.saturating_sub(scroll.placements.capacity()) * size_of::<BoxPlacement>(),
            )
            .saturating_add(if scroll.sticky.is_empty() {
                0
            } else {
                total.saturating_sub(scroll.layout_origins.capacity()) * size_of::<LayoutPoint>()
            })
            .saturating_add_signed(growth(
                &tree.inline_box_models,
                self.patch.models,
                &suffix.inline_box_models,
            ));
        result.estimated_geometry_bytes = result.estimated_geometry_bytes.saturating_add(
            self.patch.geometry.translations.reservation::<N>(
                total,
                self.patch
                    .geometry
                    .retained_bytes
                    .saturating_add(suffix.box_allocations()),
            ),
        );
        Some(result)
    }

    /// The caller must replace the old tree in the same exclusive publication
    /// scope. A failed identity check leaves every previous array intact.
    pub fn commit(self, previous: &mut FrozenLayoutTree<N>) -> Option<LayoutPassResult<N>> {
        if !self.matches(previous) {
            return None;
        }
        // Admission above conservatively counts the old SVG payload. Only
        // after validating the snapshot may we drop invalid object quads.
        previous.invalidate_svg_layouts(self.patch.svg.iter().map(|viewport| viewport.owner));
        #[cfg(debug_assertions)]
        let expected = self.retention_metrics(previous);
        let Self {
            mut pass,
            mut patch,
        } = self;
        fn replace_tail<T>(old: &mut Vec<T>, prefix: usize, tail: &mut Vec<T>) {
            old.truncate(prefix);
            old.reserve_exact(tail.len());
            old.append(tail);
            *tail = std::mem::take(old);
        }
        let tree = &mut pass.tree;
        let mut scroll = previous
            .scroll_projection
            .take()
            .expect("matching publication");
        scroll.publication = Some(patch.geometry.publication);
        scroll.viewport_translation = patch.geometry.viewport_translation;
        let count = tree.boxes.partition_point(|b| b.id.index() < patch.boxes);
        let appended = tree.boxes.len() - count;
        scroll.placements.truncate(patch.boxes);
        scroll.placements.reserve_exact(appended);
        let sticky = !scroll.sticky.is_empty();
        if sticky {
            scroll.layout_origins.truncate(patch.boxes);
            scroll.layout_origins.reserve_exact(appended);
        }
        let allocation = patch.geometry.retained_bytes + tree.box_allocations();
        scroll.allocation_bytes = std::sync::OnceLock::from(allocation);
        for ((new, base), origin) in tree
            .boxes
            .iter()
            .zip(patch.geometry.placements)
            .zip(patch.geometry.origins)
        {
            let i = new.id.index();
            if i >= patch.boxes {
                scroll.placements.push(base);
                if sticky {
                    scroll.layout_origins.push(origin);
                }
            } else {
                scroll.placements[i] = base;
                if sticky {
                    scroll.layout_origins[i] = origin;
                }
            }
        }
        scroll.splice_local_spaces(patch.boxes);
        tree.scroll_projection = Some(scroll);
        let hits = previous
            .boxes
            .take_hit_index(&patch.geometry.translations, tree.boxes.local());
        tree.clip_chain = std::mem::take(&mut previous.clip_chain);
        for (id, rect) in patch.clip_rects {
            tree.clip_chain[id.index()].rect = rect;
        }
        tree.image_sources = std::mem::take(&mut previous.image_sources);
        tree.split_inline_boxes = std::mem::take(&mut previous.split_inline_boxes);
        for mut b in tree.boxes.drain(..count) {
            let old = &mut previous.boxes.local_mut()[b.id.index()];
            b.geometry.fragments = patch
                .registrations
                .remove(&b.id.index())
                .unwrap_or_else(|| std::mem::take(&mut old.geometry.fragments));
            b.svg_layout = old.svg_layout;
            *old = b;
        }
        replace_tail(
            previous.boxes.local_mut(),
            patch.boxes,
            tree.boxes.local_mut(),
        );
        tree.boxes
            .commit_translations(patch.geometry.translations, hits);
        tree.adopt_viewports(previous, patch.svg, patch.geometry.resized_frames);
        patch
            .fragments
            .commit(&mut previous.fragments, &mut tree.fragments);
        replace_tail(
            &mut previous.inline_box_models,
            patch.models,
            &mut tree.inline_box_models,
        );
        for (index, model) in patch.changed_models {
            tree.inline_box_models[index] = model;
        }
        tree.fragments.set_rects(&patch.rects);
        #[cfg(debug_assertions)]
        debug_assert_eq!(expected, Some(tree.retention_metrics()));
        Some(pass)
    }
}
