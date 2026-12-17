//! Prepare a replacement for the tail of a retained document's fragment array.
//! The live tree remains readable until the renderer accepts the entire update.
use std::{ops::Range, sync::Arc};

use super::*;
use crate::{LayoutCssImageReference, LayoutTreeRetentionMetrics};

pub(crate) struct InlineOutput {
    order: crate::stacking::OrderEdit,
    paint: Box<RetainedPaintData>,
    pub(super) prefix: usize,
    pub(crate) affected: Vec<LayoutOutputBoxId>,
}

/// A matched publication can lend local geometry for the stable prefix.
/// Clear a bit if the box needs rebuilding, even when its size is unchanged.
pub(super) struct PriorBoxes<'a, N> {
    pub(super) tree: &'a FrozenLayoutTree<N>,
    pub(super) scroll: &'a ScrollProjection<N>,
    pub(super) reused: Vec<bool>,
}

impl InlineOutput {
    pub(super) fn previous<'a, N: Copy + Debug + Eq + Hash>(
        &self,
        tree: &'a FrozenLayoutTree<N>,
        count: usize,
    ) -> Option<PriorBoxes<'a, N>> {
        let old = &self.paint.paint_metadata;
        let scroll = tree.scroll_projection.as_deref()?;
        if !Arc::ptr_eq(
            scroll.publication.as_ref()?,
            &old.index.as_ref()?.publication,
        ) || tree.embedded_frames().next().is_some()
            || tree.boxes.len() != old.boxes.len()
            || self.prefix > old.boxes.len().min(count)
        {
            return None;
        }
        let mut reused = vec![true; self.prefix];
        for id in &self.affected {
            if let Some(bit) = reused.get_mut(id.index()) {
                *bit = false;
            }
        }
        Some(PriorBoxes {
            tree,
            scroll,
            reused,
        })
    }

    pub(super) fn previous_order(
        &self,
    ) -> Option<(
        &crate::stacking::OrderEdit,
        &crate::stacking::MixedOrder,
        &[PaintOrderEvent],
    )> {
        let old = &self.paint.paint_metadata;
        Some((&self.order, &old.index.as_ref()?.mixed, &old.events))
    }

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

/// Ordinals are dense, but a paint event can have zero, one or several hits.
/// A scrollbar consumes an ordinal without a fragment.
pub(super) struct PaintIndex {
    pub(super) mixed: crate::stacking::MixedOrder,
    publication: Arc<()>,
    pub(super) hits: Vec<(u32, Option<LayoutFragmentId>)>,
}

pub(super) struct FragmentPatch {
    prior: Arc<()>,
    boxes: usize,
    pub(super) fragments: usize,
    models: usize,
    order_changes: Vec<(LayoutFragmentId, u32)>,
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

fn differing_ranges<T: PartialEq>(old: &[T], new: &[T]) -> (Range<usize>, Range<usize>) {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (start..old.len() - suffix, start..new.len() - suffix)
}

impl<N: Copy + Debug + Eq + Hash> OutputProjection<'_, N> {
    pub(super) fn index_screen_paint(&mut self, scroll: &mut ScrollProjection<N>) {
        let publication = Arc::new(());
        scroll.publication = Some(publication.clone());
        self.paint_metadata.index = Some(Box::new(PaintIndex {
            mixed: Default::default(),
            publication,
            hits: Vec::new(),
        }));
    }

    pub(super) fn reuse_fragments(
        &mut self,
        previous: &FrozenLayoutTree<N>,
        output: &mut InlineOutput,
    ) -> Option<FragmentPatch> {
        let old = &mut output.paint.paint_metadata;
        let prefix = output.prefix;
        let prior = publication(previous)?;
        if self.paint_metadata.index.is_none()
            || self.clip_chain != previous.clip_chain
            || self.scrollbar_controls.len() != previous.scrollbar_controls.len()
            || self
                .scrollbar_controls
                .iter()
                .zip(&previous.scrollbar_controls)
                .any(|(a, b)| a.owner != b.owner || a.owner.index() >= prefix)
            || (0..prefix).any(|i| {
                self.boxes[i].geometry.clip_chain != previous.boxes[i].geometry.clip_chain
                    || self.paint_metadata.boxes[i].content_clip != old.boxes[i].content_clip
            })
        {
            return None;
        }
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
        let patch = FragmentPatch {
            prior: prior.clone(),
            boxes: prefix,
            fragments,
            models,
            order_changes: Vec::new(),
            rects: Vec::new(),
        };
        let result = self.prepare_suffix(previous, old, patch, &output.affected);
        if result.is_none() {
            // A rejected attempt can have registered temporary local IDs.
            self.clear_local_fragments();
        }
        result
    }

    fn clear_local_fragments(&mut self) {
        for (i, b) in self.boxes.iter_mut().enumerate() {
            b.geometry.fragments = Vec::new();
            let meta = &mut self.paint_metadata.boxes[i];
            meta.direct_fragment = None;
            meta.inline_fragments = 0..0;
        }
        self.fragments.clear();
        self.inline_box_models.clear();
        self.paint_order_count = 0;
        if let Some(index) = &mut self.paint_metadata.index {
            index.hits.clear();
        }
    }

    fn prepare_suffix(
        &mut self,
        previous: &FrozenLayoutTree<N>,
        old: &mut PaintMetadata,
        mut patch: FragmentPatch,
        affected: &[LayoutOutputBoxId],
    ) -> Option<FragmentPatch> {
        let prefix = patch.boxes;
        let (removed, inserted) = differing_ranges(&old.events, &self.paint_metadata.events);
        // Insertions can be in the middle of the stacking order. An edit
        // touching a surviving hit (including a scrollbar) requires a full sort.
        let index = old.index.as_mut()?;
        let start = index
            .hits
            .partition_point(|&(e, _)| (e as usize) < removed.start);
        let end = index
            .hits
            .partition_point(|&(e, _)| (e as usize) < removed.end);
        if index.hits[start..end]
            .iter()
            .any(|(_, f)| f.is_none_or(|id| id.index() < patch.fragments))
            || self.paint_metadata.events[inserted.clone()]
                .iter()
                .any(|e| match *e {
                    PaintOrderEvent::BoxBackground(owner)
                    | PaintOrderEvent::InlineContents(owner)
                    | PaintOrderEvent::BoxText(owner)
                    | PaintOrderEvent::InlineBox { owner, .. }
                    | PaintOrderEvent::InlineText { owner, .. } => {
                        self.world.boxes.index_of(owner) < prefix
                    }
                    PaintOrderEvent::Scrollbar(_) => true,
                    _ => false,
                })
        {
            return None;
        }

        // Re-evaluate only invalidated owners. Ancestor overflow can change
        // without changing their local line boxes or producing new fragments.
        for i in affected.iter().map(|id| id.index()).filter(|&i| i < prefix) {
            if !self.matches_owner(previous, &old.boxes[i], i, &mut patch) {
                return None;
            }
        }
        // The text runs hitting a fragment may change even if the rectangle
        // and the number of events stayed the same (bidi, clamping, ligatures).
        if !self.matches_inline_hits(old, &removed, &inserted) {
            return None;
        }
        let index = old.index.as_mut()?;
        self.clear_local_fragments();
        for i in prefix..self.boxes.len() {
            self.build_box_fragments(i);
        }
        if self.fragments.iter().any(|f| !tail_target(f, prefix)) {
            return None;
        }
        self.paint_order_count = start;
        self.assign_orders(inserted.clone());
        self.offset_tail(&patch);
        self.paint_metadata.boxes[..prefix].clone_from_slice(&old.boxes[..prefix]);
        let next = self.paint_metadata.index.as_mut()?;
        let new_end = start + next.hits.len();
        let mut hits = std::mem::take(&mut index.hits);
        hits.splice(start..end, next.hits.drain(..));
        if removed.len() != inserted.len() || new_end != end {
            for (offset, (event, fragment)) in hits[new_end..].iter_mut().enumerate() {
                *event = *event - removed.len() as u32 + inserted.len() as u32;
                if new_end != end
                    && let Some(id) = *fragment
                {
                    patch.order_changes.push((id, (new_end + offset) as u32));
                }
            }
        }
        next.hits = hits;
        for (new, old) in self
            .scrollbar_controls
            .iter_mut()
            .zip(&previous.scrollbar_controls)
        {
            new.paint_order = old.paint_order.map(|order| {
                if (order as usize) < start {
                    order
                } else {
                    order - end as u32 + new_end as u32
                }
            });
        }
        Some(patch)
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
                let rect = self.boxes[i].geometry.border_box;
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
        current.iter().zip(old).all(|(a, b)| {
            if a.rect != b.rect {
                patch.rects.push((b.id, a.rect));
            }
            a.coordinate_space == b.coordinate_space
                && a.kind == b.kind
                && a.inline_box_model
                    .map(|m| self.inline_box_models[m.get() as usize - 1])
                    == b.inline_box_model
                        .map(|m| previous.inline_box_models[m.get() as usize - 1])
        })
    }

    fn matches_inline_hits(
        &mut self,
        old: &PaintMetadata,
        removed: &Range<usize>,
        inserted: &Range<usize>,
    ) -> bool {
        if self.fragments.is_empty() {
            return true;
        }
        let previous = &old.index.as_ref().unwrap().hits;
        for e in 0..self.paint_metadata.events.len() {
            let owner = match self.paint_metadata.events[e] {
                PaintOrderEvent::InlineContents(owner)
                | PaintOrderEvent::BoxText(owner)
                | PaintOrderEvent::InlineBox { owner, .. }
                | PaintOrderEvent::InlineText { owner, .. } => self.world.boxes.index_of(owner),
                _ => continue,
            };
            let current = &self.paint_metadata.boxes[owner].inline_fragments;
            if current.is_empty() {
                continue;
            }
            let local = current.start;
            let stored = old.boxes[owner].inline_fragments.start;
            let old_event = if e < inserted.start {
                e
            } else {
                e - inserted.len() + removed.len()
            };
            let start = previous.partition_point(|(id, _)| (*id as usize) < old_event);
            let expected = previous[start..]
                .iter()
                .take_while(|(id, _)| *id as usize == old_event)
                .map(|(_, f)| f.unwrap().index() - stored);
            self.assign_orders(e..e + 1);
            let hits = &mut self.paint_metadata.index.as_mut().unwrap().hits;
            if !hits
                .drain(..)
                .map(|(_, f)| f.unwrap().index() - local)
                .eq(expected)
            {
                return false;
            }
        }
        true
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
        for b in &mut self.boxes[patch.boxes..] {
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
        for (_, fragment) in &mut self.paint_metadata.index.as_mut().unwrap().hits {
            if let Some(id) = fragment {
                offset(id);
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
        let refs: usize = tree.boxes[..self.patch.boxes]
            .iter()
            .map(|b| b.fragments.capacity())
            .sum();
        fn growth<T>(old: &Vec<T>, prefix: usize, tail: &Vec<T>) -> isize {
            let final_capacity = old.capacity().max(prefix + tail.len());
            (final_capacity as isize - tail.capacity() as isize) * size_of::<T>() as isize
        }
        let suffix = &self.pass.tree;
        result.fragment_count += self.patch.fragments;
        result.estimated_geometry_bytes = result
            .estimated_geometry_bytes
            .saturating_add(refs * size_of::<LayoutFragmentId>())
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
        for (new, old) in tree.boxes[..patch.boxes]
            .iter_mut()
            .zip(&mut previous.boxes)
        {
            new.geometry.fragments = std::mem::take(&mut old.geometry.fragments);
        }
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
        for (id, order) in patch.order_changes {
            tree.fragments[id.index()].paint_order = Some(order);
        }
        #[cfg(debug_assertions)]
        debug_assert_eq!(expected, Some(tree.retention_metrics()));
        Some(pass)
    }
}
