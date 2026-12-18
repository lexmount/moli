//! Prepare a replacement for the tail of a retained document's fragment array.
//! The live tree remains readable until the renderer accepts the entire update.
use crate::stacking::OrderChange;
use std::sync::Arc;

use super::*;
use crate::{LayoutCssImageReference, LayoutTreeRetentionMetrics};

pub(crate) struct InlineOutput {
    order: crate::stacking::OrderEdit,
    pub(super) paint: Box<RetainedPaintData>,
    pub(super) prefix: usize,
    pub(crate) affected: Vec<LayoutOutputBoxId>,
}

impl InlineOutput {
    pub(crate) fn new(
        paint: Box<RetainedPaintData>,
        overflow: Option<&crate::overflow::InlineOverflow>,
        order: crate::stacking::OrderEdit,
    ) -> Self {
        let prefix = overflow.map_or(paint.paint_metadata.boxes.len(), |o| o.prefix);
        Self {
            order,
            paint,
            prefix,
            affected: Vec::new(),
        }
    }
}

pub(super) const STRIDE: u32 = 256;

pub(super) struct PaintIndex {
    pub(super) order: crate::stacking::OrderIndex,
    pub(super) last_clip: Option<usize>,
    pub(super) diagnostic_owners: Vec<usize>,
    pub(super) mixed_events: HashMap<LayoutBoxId, Vec<usize>>,
    publication: Arc<()>,
    pub(super) hits: Vec<(u32, Option<LayoutFragmentId>)>,
}

pub(super) struct FragmentPatch {
    prior: Arc<()>,
    boxes: usize,
    pub(super) fragments: usize,
    models: usize,
    geometry: local::PlacementEdit,
    rects: Vec<(LayoutFragmentId, LayoutRect)>,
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
    pub(super) fn index_screen_paint(&mut self, scroll: &mut ScrollProjection<N>) {
        let publication = Arc::new(());
        scroll.publication = Some(publication.clone());
        self.paint_metadata.index = Some(Box::new(PaintIndex {
            order: Default::default(),
            mixed_events: Default::default(),
            last_clip: None,
            diagnostic_owners: std::mem::take(&mut self.diagnostic_owners),
            publication,
            hits: Vec::new(),
        }));
    }

    pub(super) fn update_screen(
        world: &'a LayoutWorld<N>,
        viewport: LayoutViewport,
        overflow: &OverflowProjection,
        offset: impl Fn(N) -> LayoutPoint,
        previous: &FrozenLayoutTree<N>,
        output: &mut InlineOutput,
    ) -> Option<(Self, FragmentPatch)> {
        let old = &output.paint.paint_metadata;
        let prefix = output.prefix;
        let index = old.index.as_deref()?;
        let prior = publication(previous)?;
        if !Arc::ptr_eq(prior, &index.publication)
            || previous.embedded_frames().next().is_some()
            || old.boxes.len() != previous.boxes.len()
            || prefix > world.len().min(previous.boxes.len())
            || index.last_clip.is_some_and(|i| i >= prefix)
        {
            return None;
        }
        let change = output.order.change(world, &index.order, prefix)?;
        // Every owner emits a contiguous range in dense box order. A reference
        // crossing the cut requires rebuilding both sides of the registration.
        let fragments = previous
            .fragments
            .partition_point(|f| f.coordinate_space.index() <= prefix);
        let tail = &previous.fragments[fragments..];
        if tail.iter().any(|f| !tail_target(f, prefix))
            || previous.boxes[prefix..]
                .iter()
                .any(|b| b.fragments.iter().any(|f| f.index() < fragments))
        {
            return None;
        }
        let models = previous.inline_box_models.len()
            - tail.iter().filter(|f| f.inline_box_model.is_some()).count();
        let mut projection = Self::allocate(world, viewport, true);
        let geometry = projection.stage_records(previous, overflow, offset, output)?;
        let mut patch = FragmentPatch {
            prior: prior.clone(),
            boxes: prefix,
            fragments,
            models,
            geometry,
            rects: Vec::new(),
        };
        projection.paint_metadata = std::mem::take(&mut output.paint.paint_metadata);
        projection.paint_metadata.boxes.truncate(prefix);
        projection
            .paint_metadata
            .boxes
            .reserve_exact(world.len() - prefix);
        projection
            .paint_metadata
            .boxes
            .resize_with(world.len(), Default::default);
        projection.stage_clips(previous)?;
        for (control, old) in projection
            .scrollbar_controls
            .iter_mut()
            .zip(&previous.scrollbar_controls)
        {
            control.paint_order = old.paint_order;
        }
        for i in output
            .affected
            .iter()
            .map(|id| id.index())
            .filter(|&i| i < prefix)
        {
            let metadata = std::mem::take(&mut projection.paint_metadata.boxes[i]);
            projection.paint_metadata.boxes[i].content_clip = metadata.content_clip;
            if !projection.matches_owner(previous, &metadata, i, &mut patch) {
                return None;
            }
            projection.paint_metadata.boxes[i] = metadata;
        }
        projection.fragments.clear();
        projection.inline_box_models.clear();
        for i in prefix..world.len() {
            projection.build_box_fragments(i);
        }
        if projection.fragments.iter().any(|f| !tail_target(f, prefix)) {
            return None;
        }
        let index = projection.paint_metadata.index.as_mut()?;
        index.publication = patch.geometry.publication.clone();
        match change {
            OrderChange::Keep => {}
            OrderChange::Remove => index.order.insertion = None,
            OrderChange::Insert(mut group) => {
                // The gap is bounded. An unusually large group or a mixed
                // formatting context is emitted using the normal full path.
                if group.events.iter().any(|event| {
                    matches!(
                        event,
                        PaintOrderEvent::InlineBox { .. } | PaintOrderEvent::InlineText { .. }
                    )
                }) {
                    return None;
                }
                let start = index
                    .hits
                    .partition_point(|(e, _)| (*e as usize) < group.slot);
                let rank = start.checked_mul(STRIDE as usize)?;
                projection.paint_order_count = rank + 1;
                let mut retained = projection.paint_metadata.index.take()?;
                std::mem::swap(&mut projection.paint_metadata.events, &mut group.events);
                projection.assign_orders(0..projection.paint_metadata.events.len());
                std::mem::swap(&mut projection.paint_metadata.events, &mut group.events);
                if projection.paint_order_count > rank + STRIDE as usize {
                    return None;
                }
                retained.order.insertion = Some(group);
                projection.paint_metadata.index = Some(retained);
            }
        }
        projection.offset_tail(&patch);
        Some((projection, patch))
    }

    fn matches_owner(
        &mut self,
        previous: &FrozenLayoutTree<N>,
        metadata: &BoxPaintMetadata,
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
                if previous.fragments[id.index()].rect != rect {
                    patch.rects.push((id, rect));
                }
            }
            return true;
        }
        let local = self.fragments.len();
        self.build_box_fragments(i);
        let start = previous
            .fragments
            .partition_point(|f| f.coordinate_space.index() <= i);
        let old = &previous.fragments[start..];
        let current = &self.fragments[local..];
        if old
            .get(current.len())
            .is_some_and(|f| f.coordinate_space.index() == i + 1)
            || old.len() < current.len()
            || self.paint_metadata.boxes[i].inline_fragments.len()
                != metadata.inline_fragments.len()
        {
            return false;
        }
        if !current.iter().zip(old).all(|(a, b)| {
            if a.rect != b.rect {
                patch.rects.push((b.id, a.rect));
            }
            a.coordinate_space == b.coordinate_space
                && a.kind == b.kind
                && a.inline_box_model
                    .map(|m| self.inline_box_models[m.get() as usize - 1])
                    == b.inline_box_model
                        .map(|m| previous.inline_box_models[m.get() as usize - 1])
        }) {
            return false;
        }
        let owner = self.world.boxes.id_at(i);
        let Some(context) = &self.world.boxes[i].inline_layout else {
            return true;
        };
        let index = self.paint_metadata.index.as_ref().unwrap();
        if let Some(events) = index.mixed_events.get(&owner) {
            let local = self.paint_metadata.boxes[i].inline_fragments.start;
            for e in events.clone() {
                let index = self.paint_metadata.index.as_ref().unwrap();
                let start = index.hits.partition_point(|(id, _)| (*id as usize) < e);
                let stored = index.hits.len();
                self.assign_orders(e..e + 1);
                let hits = &mut self.paint_metadata.index.as_mut().unwrap().hits;
                let count = hits.len() - stored;
                let matches = hits[start..stored]
                    .iter()
                    .take_while(|(id, _)| *id as usize == e)
                    .map(|&(_, f)| f.unwrap().index() - metadata.inline_fragments.start)
                    .eq(hits[stored..]
                        .iter()
                        .map(|&(_, f)| f.unwrap().index() - local));
                hits.truncate(stored);
                self.paint_order_count -= count;
                if !matches {
                    return false;
                }
            }
            return true;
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

    fn offset_tail(&mut self, patch: &FragmentPatch) {
        let offset = |id: &mut LayoutFragmentId| {
            *id = LayoutFragmentId::from_index(id.index() + patch.fragments)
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
                meta.inline_fragments.start += patch.fragments;
                meta.inline_fragments.end += patch.fragments;
            }
        }
    }
}

/// A screen solve can leave the unchanged fragment prefix in the current
/// publication. Keep the candidate private until all of its IDs are usable.
pub struct ScreenLayoutPass<N: Copy + Debug + Eq + Hash> {
    pass: LayoutPassResult<N>,
    pending: Option<FragmentPatch>,
}

pub struct ScreenLayoutUpdate<N: Copy + Debug + Eq + Hash> {
    pass: LayoutPassResult<N>,
    patch: FragmentPatch,
}

impl<N: Copy + Debug + Eq + Hash> ScreenLayoutPass<N> {
    pub(super) fn new(pass: LayoutPassResult<N>, pending: Option<FragmentPatch>) -> Self {
        Self { pass, pending }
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
    fn matches(&self, tree: &FrozenLayoutTree<N>) -> bool {
        publication(tree).is_some_and(|p| Arc::ptr_eq(p, &self.patch.prior))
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
        let mut result = self.pass.retention_metrics();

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
        result.fragment_count += self.patch.fragments;
        result.estimated_geometry_bytes = result
            .estimated_geometry_bytes
            .saturating_add(self.patch.geometry.retained_bytes)
            .saturating_add(tree.clip_chain.capacity() * size_of::<LayoutClipNode>())
            .saturating_add(tree.image_sources.capacity() * size_of::<N>())
            .saturating_add_signed(growth(
                &tree.boxes,
                self.patch.boxes - changed,
                &suffix.boxes,
            ))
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
                &tree.fragments,
                self.patch.fragments,
                &suffix.fragments,
            ))
            .saturating_add_signed(growth(
                &tree.inline_box_models,
                self.patch.models,
                &suffix.inline_box_models,
            ));
        Some(result)
    }

    /// The caller must replace the old tree in the same exclusive publication
    /// scope. A failed identity check leaves every previous array intact.
    pub fn commit(self, previous: &mut FrozenLayoutTree<N>) -> Option<LayoutPassResult<N>> {
        if !self.matches(previous) {
            return None;
        }
        #[cfg(debug_assertions)]
        let expected = self.retention_metrics(previous);
        let Self { mut pass, patch } = self;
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
        tree.clip_chain = std::mem::take(&mut previous.clip_chain);
        tree.image_sources = std::mem::take(&mut previous.image_sources);
        if let Some(old) = previous.published_svg_layouts.take() {
            for s in &old.layouts {
                previous.boxes[s.viewport.owner.index()].svg_layout = None;
            }
        }
        for mut b in tree.boxes.drain(..count) {
            let old = &mut previous.boxes[b.id.index()];
            b.geometry.fragments = std::mem::take(&mut old.geometry.fragments);
            *old = b;
        }
        replace_tail(&mut previous.boxes, patch.boxes, &mut tree.boxes);
        let svg = tree.published_svg_layouts.take();
        tree.install_svg_layouts(svg);
        replace_tail(
            &mut previous.fragments,
            patch.fragments,
            &mut tree.fragments,
        );
        replace_tail(
            &mut previous.inline_box_models,
            patch.models,
            &mut tree.inline_box_models,
        );
        for (id, rect) in patch.rects {
            tree.fragments[id.index()].rect = rect;
        }
        #[cfg(debug_assertions)]
        debug_assert_eq!(expected, Some(tree.retention_metrics()));
        Some(pass)
    }
}
