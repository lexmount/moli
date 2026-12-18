//! Stage changed formatting contexts and any relocated construction slots.
//! The live tree remains readable until the renderer accepts the entire update.
use std::sync::Arc;

use super::*;
use crate::{
    LayoutCssImageReference, LayoutFragments, LayoutTreeRetentionMetrics,
    layout_tree::OwnerFragments,
};

pub(crate) struct ScopedOutput {
    order: crate::stacking::OrderEdit,
    prior: Box<RetainedOutput>,
    pub(crate) prefix: usize,
    pub(crate) affected: Vec<LayoutBoxId>,
}

impl ScopedOutput {
    pub(crate) fn new<N: Copy + Debug + Eq + Hash>(
        mut prior: Box<RetainedOutput>,
        world: &LayoutWorld<N>,
        root: LayoutBoxId,
    ) -> Self {
        let order = crate::stacking::OrderEdit::new(world, root);
        let meta = &mut prior.paint_metadata;
        if let Some(index) = &mut meta.index
            && let Some(slot) =
                order.separate_contexts(world, &mut index.order, &mut meta.events, index.last_clip)
        {
            index
                .hits
                .truncate(index.hits.partition_point(|(e, _)| (*e as usize) < slot));
        }
        Self {
            order,
            prior,
            prefix: world.len(),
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
    pub(super) publication: Arc<()>,
    pub(super) hits: Vec<(u32, Option<LayoutFragmentId>)>,
}

pub(super) struct FragmentPatch {
    prior: Arc<()>,
    scroll_revision: u64,
    boxes: usize,
    fragments: usize,
    owners: Vec<OwnerFragments>,
    registrations: HashMap<usize, Vec<LayoutFragmentId>>,
    models: usize,
    geometry: local::PlacementEdit,
    rects: Vec<(LayoutFragmentId, LayoutRect)>,
}

impl FragmentPatch {
    pub(super) fn retained_fragments(&self) -> usize {
        self.owners
            .iter()
            .fold(self.fragments, |n, r| n - r.original.len() + r.items.len())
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
            hits: Vec::new(),
        }));
    }

    pub(super) fn update_screen(
        world: &'a LayoutWorld<N>,
        viewport: LayoutViewport,
        overflow: &LayoutResults,
        offset: impl Fn(N) -> LayoutPoint,
        previous: &FrozenLayoutTree<N>,
        output: &mut ScopedOutput,
    ) -> Option<(Self, FragmentPatch)> {
        let old = &mut output.prior.paint_metadata;
        let prefix = output.prefix;
        let index = old.index.as_deref_mut()?;
        let prior = publication(previous)?;
        if !Arc::ptr_eq(prior, &index.publication)
            || previous.embedded_frames().next().is_some()
            || old.boxes.len() != previous.boxes.len()
            || prefix > world.len().min(previous.boxes.len())
        {
            return None;
        }
        let prefix = output
            .order
            .change(world, &mut index.order, &old.events, prefix)?;
        if index.last_clip.is_some_and(|i| i >= prefix) {
            return None;
        }
        // Every owner emits a contiguous range in dense box order. A reference
        // crossing the cut requires rebuilding both sides of the registration.
        let fragments = previous
            .fragments
            .base
            .partition_point(|f| f.coordinate_space.index() <= prefix);
        let tail = &previous.fragments.base[fragments..];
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
        let geometry = projection.stage_records(
            previous,
            overflow,
            offset,
            &output.prior,
            prefix,
            &output.affected,
        )?;
        let mut patch = FragmentPatch {
            prior: prior.clone(),
            scroll_revision: previous.scroll_projection.as_ref()?.scroll_revision,
            boxes: prefix,
            fragments,
            owners: previous
                .fragments
                .owners
                .iter()
                .filter(|r| r.original.end <= fragments)
                .cloned()
                .collect(),
            registrations: HashMap::new(),
            models,
            geometry,
            rects: Vec::new(),
        };
        let meta = &mut output.prior.paint_metadata.boxes;
        meta.truncate(prefix);
        meta.reserve_exact(world.len() - prefix);
        meta.resize_with(world.len(), Default::default);
        projection.stage_clips(previous, meta)?;
        projection.paint_metadata = std::mem::take(&mut output.prior.paint_metadata);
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
            .map(|&id| world.boxes.index_of(id))
            .filter(|&i| i < prefix)
        {
            let mut metadata = std::mem::take(&mut projection.paint_metadata.boxes[i]);
            projection.paint_metadata.boxes[i].content_clip = metadata.content_clip;
            if !projection.matches_owner(previous, &mut metadata, i, &mut patch) {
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
        if prefix < world.len() {
            // Ranks in the stable stream are spaced apart. Reassign only
            // dynamic groups, in paint order, sharing each available gap.
            let mut retained = projection.paint_metadata.index.take()?;
            for group in &mut retained.order.insertions {
                if group.events.iter().any(|event| {
                    matches!(
                        event,
                        PaintOrderEvent::InlineBox { .. } | PaintOrderEvent::InlineText { .. }
                    )
                }) {
                    return None;
                }
                let start = retained
                    .hits
                    .partition_point(|(e, _)| (*e as usize) < group.slot);
                let rank = start.checked_mul(STRIDE as usize)?;
                projection.paint_order_count =
                    projection.paint_order_count.max(rank + STRIDE as usize / 2);
                std::mem::swap(&mut projection.paint_metadata.events, &mut group.events);
                projection.assign_orders(0..projection.paint_metadata.events.len());
                std::mem::swap(&mut projection.paint_metadata.events, &mut group.events);
                if projection.paint_order_count > rank + STRIDE as usize
                    || projection.paint_order_count > u32::MAX as usize
                {
                    return None;
                }
            }
            projection.paint_metadata.index = Some(retained);
        }
        if !patch.owners.is_empty()
            && projection.fragments.len() + patch.fragments > crate::MAX_RETAINED_LAYOUT_FRAGMENTS
        {
            return None;
        }
        projection.offset_tail(&patch);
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
                if previous.fragments[id.index()].rect != rect {
                    patch.rects.push((id, rect));
                }
            }
            return true;
        }
        let local = self.fragments.len();
        self.build_box_fragments(i);
        let (original, old) = previous.fragments.owner(i);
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
            || old.first().is_some_and(|f| f.id.index() != original.start)
        {
            return self
                .replace_owner(previous, metadata, i, patch, original, local)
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

    /// A plain text IFC owns its line boxes and the registrations of its
    /// flattened text children. A mixed IFC also owns interleaved paint
    /// events, which must be rebuilt together with the stacking context.
    fn replace_owner(
        &self,
        previous: &FrozenLayoutTree<N>,
        metadata: &mut BoxPaintMetadata,
        i: usize,
        patch: &mut FragmentPatch,
        original: std::ops::Range<usize>,
        local: usize,
    ) -> Option<()> {
        let id = self.world.boxes.id_at(i);
        let context = self.world.boxes[id].inline_layout.as_ref()?;
        let visible = context.visible_lines(context.fragments.lines.len());
        let index = self.paint_metadata.index.as_ref()?;
        if index.mixed_events.contains_key(&id)
            || original.is_empty()
            || i >= index.order.base_len()
        {
            return None;
        }
        let base = &previous.fragments.base[original.clone()];
        let direct = base.first()?;
        let mut text = base.iter().filter_map(|f| match f.kind {
            LayoutFragmentKind::Text { .. } => f.paint_order,
            _ => None,
        });
        let mut rank = text.next()?;
        let end = text.next_back().unwrap_or(rank).checked_add(STRIDE / 2)?;
        let target = |f: &LayoutFragment| match f.kind {
            LayoutFragmentKind::Box { box_id } | LayoutFragmentKind::Text { box_id, .. } => {
                Some(box_id.index())
            }
            LayoutFragmentKind::Line { owner, .. } => Some(owner.index()),
            LayoutFragmentKind::InlineBox { .. } => None,
        };
        let mut registrations = HashMap::<usize, Vec<LayoutFragmentId>>::new();
        for old in previous.fragments.owner(i).1 {
            registrations.entry(target(old)?).or_default();
        }
        let mut items = self.fragments[local..].to_vec();
        let start = LayoutFragments::next_start(&patch.owners, items.len())?;
        for (offset, fragment) in items.iter_mut().enumerate() {
            fragment.id = LayoutFragmentId::from_index(start + offset);
            registrations
                .entry(target(fragment)?)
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
                LayoutFragmentKind::Text { line_index, .. } => {
                    fragment.clip_chain = metadata.content_clip;
                    if line_index < visible {
                        if rank >= end {
                            return None;
                        }
                        fragment.paint_order = Some(rank);
                        rank += 1;
                    }
                }
                _ => return None,
            }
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
            let old = &previous.boxes[slot].fragments;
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
        let run = OwnerFragments {
            original,
            items: items.into(),
        };
        match patch
            .owners
            .binary_search_by_key(&run.original.start, |r| r.original.start)
        {
            Ok(at) => patch.owners[at] = run,
            Err(at) => patch.owners.insert(at, run),
        }
        Some(())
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
        result.fragment_count += self.patch.retained_fragments();
        result.estimated_geometry_bytes = result
            .estimated_geometry_bytes
            .saturating_add(self.patch.geometry.retained_bytes)
            .saturating_add(LayoutFragments::run_bytes(&self.patch.owners))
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
                &tree.fragments.base,
                self.patch.fragments,
                &suffix.fragments.base,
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
        tree.clip_chain = std::mem::take(&mut previous.clip_chain);
        tree.image_sources = std::mem::take(&mut previous.image_sources);
        if let Some(old) = previous.published_svg_layouts.take() {
            for s in &old.layouts {
                previous.boxes[s.viewport.owner.index()].svg_layout = None;
            }
        }
        for mut b in tree.boxes.drain(..count) {
            let old = &mut previous.boxes[b.id.index()];
            b.geometry.fragments = patch
                .registrations
                .remove(&b.id.index())
                .unwrap_or_else(|| std::mem::take(&mut old.geometry.fragments));
            *old = b;
        }
        replace_tail(&mut previous.boxes, patch.boxes, &mut tree.boxes);
        let svg = tree.published_svg_layouts.take();
        tree.install_svg_layouts(svg);
        replace_tail(
            &mut previous.fragments.base,
            patch.fragments,
            &mut tree.fragments.base,
        );
        replace_tail(
            &mut previous.inline_box_models,
            patch.models,
            &mut tree.inline_box_models,
        );
        tree.fragments.owners = patch.owners;
        for (id, rect) in patch.rects {
            tree.fragments.base[id.index()].rect = rect;
        }
        #[cfg(debug_assertions)]
        debug_assert_eq!(expected, Some(tree.retention_metrics()));
        Some(pass)
    }
}
