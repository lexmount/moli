//! Prepare a compact set of output records without mutating the publication
//! used by synchronous geometry readers. Numeric and formatting ancestry are
//! distinct. Expand changed placements down the numeric tree, then close the
//! scratch coordinate system over its parent and sticky dependencies.
use super::*;
use crate::layout_tree::BranchTranslation;
use std::sync::Arc;

pub(super) struct PlacementEdit {
    pub(super) publication: Arc<()>,
    pub(super) placements: Vec<BoxPlacement>,
    pub(super) origins: Vec<LayoutPoint>,
    pub(super) ordinary_parent: Option<LayoutOutputBoxId>,
    pub(super) translation: Option<BranchTranslation>,
    pub(super) viewport_translation: Option<ScrollTranslation>,
    pub(super) retained_bytes: usize,
    pub(super) frame_placements_changed: bool,
    pub(super) resized_frames: HashMap<LayoutOutputBoxId, (usize, LayoutViewport)>,
}

impl<'a, N: Copy + Debug + Eq + Hash> OutputProjection<'a, N> {
    pub(super) fn stage_records(
        &mut self,
        previous: &FrozenLayoutTree<N>,
        overflow: &LayoutResults,
        offset: impl Fn(N) -> LayoutPoint,
        prior: &RetainedOutput,
        prefix: usize,
        affected: &[LayoutBoxId],
        record_limit: usize,
        stats: &mut PublicationProfile,
    ) -> Option<PlacementEdit> {
        let world = self.world;
        let scroll = previous.scroll_projection.as_deref()?;
        let root = world.output_id(world.root);
        // Changes to scroll ownership, embedded documents and split inline
        // membership require rebuilding their document-wide indexes.
        if previous.boxes.materialized() {
            stats.reason = "translation_materialized";
            return None;
        }
        if root != previous.root_box
            || root.index() >= prefix
            || scroll.has_local_translation()
            || scroll
                .scroll_sources
                .iter()
                .any(|(id, _)| id.index() >= prefix)
            || scroll.sticky.keys().any(|&i| i >= prefix)
            || scroll.fixed.iter().any(|&i| i >= prefix)
            || previous
                .scrollbar_controls
                .iter()
                .any(|c| c.owner.index() >= prefix)
            || previous.viewport != self.viewport
        {
            return None;
        }
        self.viewport_scroll = self
            .scroll_extent(overflow, &offset, root.index(), world.root)
            .applied_offset;
        self.scrollbar_controls.clear();
        let scroll_changed = previous.viewport_scroll != self.viewport_scroll;
        let reference = scroll
            .viewport_translation
            .map_or(previous.viewport_scroll, |t| {
                LayoutPoint::new(
                    (f64::from(previous.viewport_scroll.x) + t.visual[0]) as f32,
                    (f64::from(previous.viewport_scroll.y) + t.visual[1]) as f32,
                )
            });
        let shift = [
            f64::from(reference.x) - f64::from(self.viewport_scroll.x),
            f64::from(reference.y) - f64::from(self.viewport_scroll.y),
        ];
        let collecting = stats.start();
        let mut ids = HashSet::new();
        ids.insert(root.index());
        ids.extend(affected.iter().map(|&id| world.boxes.index_of(id)));
        ids.extend(prefix..world.len());
        stats.candidates = ids.len();
        // Preserve the published scrollbar slots. Most scroll containers
        // have no controls and require only an offset check.
        ids.extend(previous.scrollbar_controls.iter().map(|c| c.owner.index()));
        for &(id, source) in &scroll.scroll_sources {
            if id != root
                && scroll::offset_changed(&previous.boxes.local()[id.index()], offset(source))
            {
                return None;
            }
        }
        stats.scroll_added = ids.len() - stats.candidates;
        ids.extend(scroll.sticky.values().map(|s| s.scroll_container.index()));
        ids.extend(scroll.sticky.keys().copied());
        stats.sticky_added = ids.len() - stats.candidates - stats.scroll_added;
        let before_placement = ids.len();
        let placement = |i: usize| {
            box_placement(
                world,
                i,
                overflow
                    .geometry_and_overflow(world.boxes.id_at(i))
                    .0
                    .resolved_transform,
            )
        };
        let mut descendants = Vec::new();
        for &i in &ids {
            if i < prefix && placement(i).0 != scroll.placements[i] {
                descendants.push(i);
            }
        }
        if scroll_changed {
            descendants.extend(scroll.fixed.iter().copied());
            descendants.extend(scroll.sticky.keys().copied());
        }
        // A single ordinary block can carry its unchanged leaves with it.
        // A later edit of any leaf, a structural change, or another moving
        // root must rebuild from numeric placements instead of reading the
        // leaves' original coordinate records as current ones.
        let mut translation = previous.boxes.translation();
        let ordinary_parent = scroll.ordinary_parent.filter(|&parent| {
            let i = parent.index();
            prefix == world.len()
                && prefix == previous.boxes.len()
                && !previous.has_svg_viewports()
                && previous.embedded_frames().next().is_none()
                && descendants.iter().all(|&moved| moved == i)
                && !ids
                    .iter()
                    .any(|&index| scroll.placements[index].parent == Some(parent))
                && world.boxes[i].kind == crate::LayoutBoxKind::PrincipalBlock
                && !world.boxes[i].style.is_floated()
                && !world.boxes[i].is_replaced()
                && previous.boxes.local()[i].position == crate::LayoutPosition::Static
                && !previous.boxes.local()[i].is_in_top_layer
                && !previous.boxes.local()[i].scroll_extent.is_scroll_container
                && placement(i).0.parent == scroll.placements[i].parent
                && placement(i).0.transform == ResolvedLayoutTransform::IDENTITY
                && scroll.placements[i].transform == ResolvedLayoutTransform::IDENTITY
        });
        if let Some(parent) = ordinary_parent {
            if !descendants.is_empty() {
                if translation.is_none()
                    && previous
                        .retention_metrics()
                        .estimated_geometry_bytes
                        .saturating_add(crate::FrozenLayoutBoxes::<N>::borrow_budget(
                            previous.boxes.len(),
                            previous.box_allocations(),
                        ))
                        > crate::MAX_RETAINED_LAYOUT_TREE_BYTES
                {
                    stats.reason = "translation_budget";
                    stats.collect_us = PublicationProfile::micros(collecting);
                    return None;
                }
                translation = translation
                    .or_else(|| BranchTranslation::new(&previous.boxes.local()[parent.index()]));
                if translation.is_some() {
                    descendants.clear();
                }
            }
        } else if translation.is_some() {
            stats.reason = "translation_dependency";
            stats.collect_us = PublicationProfile::micros(collecting);
            return None;
        }
        let mut visited = HashSet::new();
        while let Some(i) = descendants.pop() {
            if visited.insert(i) {
                ids.insert(i);
                // One relocated sibling can move a whole subtree that never
                // needed numeric layout. Bound staging before sorting records.
                if ids.len() > record_limit {
                    stats.reason = "placement_budget";
                    stats.placement_added = ids.len() - before_placement;
                    stats.collect_us = PublicationProfile::micros(collecting);
                    return None;
                }
                // Rows and cells follow their sticky section even though
                // their overflow contributes directly to the table.
                if crate::table::is_table_structural(world.boxes[i].kind) {
                    descendants.extend(
                        world.boxes[i]
                            .children
                            .iter()
                            .map(|&id| world.boxes.index_of(id)),
                    );
                }
                // A fixed descendant of a transformed containing block
                // moves with it, even though it contributes no overflow.
                descendants.extend(
                    world.boxes[i]
                        .layout_children
                        .iter()
                        .filter(|&&id| world.boxes[id].style.is_fixed_positioned())
                        .map(|&id| world.boxes.index_of(id)),
                );
                descendants.extend(
                    overflow
                        .children_of(world.boxes.id_at(i))
                        .iter()
                        .map(|&child| world.boxes.index_of(child)),
                );
            }
        }
        stats.placement_added = ids.len() - before_placement;
        let before_ancestors = ids.len();
        let mut work: Vec<_> = ids.iter().copied().collect();
        while let Some(i) = work.pop() {
            if let Some(parent) = placement(i).0.parent
                && ids.insert(parent.index())
            {
                work.push(parent.index());
            }
        }
        stats.ancestors_added = ids.len() - before_ancestors;
        stats.collect_us = PublicationProfile::micros(collecting);
        if ids.len() > record_limit {
            stats.reason = "ancestor_budget";
            return None;
        }
        // Split inline geometry lists both continuations and promoted blocks
        // in construction order. Reuse it only for wholly untouched groups.
        let splits = &previous.split_inline_boxes;
        if !splits.is_empty()
            && (splits
                .values()
                .flatten()
                .any(|id| id.index() >= prefix || ids.contains(&id.index()))
                || ids.iter().any(|&i| {
                    // A new block may join an existing group through its
                    // structural parent without adding a continuation.
                    let item = &world.boxes[i];
                    item.source.is_some()
                        && item.is_block_in_flow()
                        && item
                            .structural_parent
                            .and_then(|id| world.boxes[id].source)
                            .is_some_and(|parent| splits.contains_key(&parent))
                }))
        {
            return None;
        }
        let sorting = stats.start();
        let mut ids: Vec<_> = ids.into_iter().collect();
        ids.sort_unstable();
        stats.sort_us = PublicationProfile::micros(sorting);
        let slot = |i: usize| ids.binary_search(&i).expect("closed numeric dependencies");
        let remap = |id: LayoutOutputBoxId| LayoutOutputBoxId::from_index(slot(id.index()));
        let mut edit = PlacementEdit {
            publication: Arc::new(()),
            ordinary_parent,
            translation,
            placements: Vec::with_capacity(ids.len()),
            origins: Vec::with_capacity(ids.len()),
            retained_bytes: previous.box_allocations(),
            frame_placements_changed: scroll_changed && previous.embedded_frames().next().is_some(),
            resized_frames: HashMap::new(),
            viewport_translation: (shift != [0., 0.]).then_some(ScrollTranslation {
                visual: shift,
                untransformed: shift,
            }),
        };
        for old in &previous.boxes.local()[prefix..] {
            edit.retained_bytes -= FrozenLayoutTree::box_bytes(old);
            if old
                .principal_source
                .is_some_and(|s| previous.image_sources.contains(&s))
            {
                return None;
            }
        }
        self.staging_cut = prefix;
        for &i in &ids {
            // The set already includes descendants of moved ancestors. A
            // parent can move a frame without resizing the child Document.
            if !world.frame_owners.is_empty() && world.frame_owners.contains(world.boxes.id_at(i)) {
                let owner = LayoutOutputBoxId::from_index(i);
                let (slot, old) = previous.frame_slot(owner)?;
                let (source, viewport) = world.frame_viewport(
                    world.boxes.id_at(i),
                    world.frame_owners.published?,
                    self.viewport.device_pixel_ratio,
                )?;
                if old.source != source {
                    return None;
                }
                if old.viewport != viewport {
                    edit.resized_frames.insert(owner, (slot, viewport));
                }
                edit.frame_placements_changed = true;
            }
            self.build_record(i, LayoutPoint::ZERO, overflow, &offset);
            stats.staged_boxes = self.boxes.len();
            edit.placements.push(placement(i).0);
            edit.origins.push(LayoutPoint::ZERO);
        }
        // A retained warning is part of the output too. Compare only
        // diagnostics owned by replaced records, including the retired tail.
        let diagnostics = prior
            .paint_metadata
            .index
            .as_ref()?
            .diagnostic_owners
            .iter()
            .zip(&prior.diagnostics)
            .filter(|&(&i, _)| i >= prefix || ids.binary_search(&i).is_ok());
        if !self.split_inline_boxes.is_empty()
            || !diagnostics.eq(self.diagnostic_owners.iter().zip(&self.diagnostics))
        {
            return None;
        }
        self.image_sources.clear();
        self.diagnostics.clone_from(&prior.diagnostics);
        for b in &self.boxes {
            let i = b.id.index();
            if i >= prefix {
                // Static probes inherit fixed and overflow styles. They
                // have a numeric parent but no scroll source or controls.
                if (b.position == crate::LayoutPosition::Fixed && b.layout_parent.is_none())
                    || (b.scroll_extent.is_scroll_container && world.boxes[i].source().is_some())
                    || b.scroll_extent.scrollbar_controls_index().is_some()
                    || b.position == crate::LayoutPosition::Sticky
                    || world.boxes[i]
                        .element_semantics()
                        .is_some_and(|s| s.is_html_element("img"))
                {
                    return None;
                }
                continue;
            }
            let old = &previous.boxes.local()[i];
            if b.layout_parent != old.layout_parent
                || b.parent != old.parent
                || b.structural_parent != old.structural_parent
                || (b.id != root
                    && b.scroll_extent.applied_offset != old.scroll_extent.applied_offset)
                || b.scroll_extent.is_scroll_container != old.scroll_extent.is_scroll_container
                || b.scroll_extent.scrollbar_controls_index()
                    != old.scroll_extent.scrollbar_controls_index()
                || b.position != old.position
                || b.geometry_source != old.geometry_source
                || b.principal_source != old.principal_source
            {
                return None;
            }
            // The prefix keeps its fragment reference arrays.
            let refs = old.fragments.capacity() * size_of::<LayoutFragmentId>();
            edit.retained_bytes = edit.retained_bytes + refs - FrozenLayoutTree::box_bytes(old);
        }
        let record = |i| {
            ids.binary_search(&i)
                .map_or_else(|_| &previous.boxes.local()[i], |j| &self.boxes[j])
        };
        for (&i, &old) in &scroll.sticky {
            let (_, parent_origin) = placement(i);
            if sticky::prepare_constraints(i, world, record, parent_origin).ok()?? != old {
                return None;
            }
        }
        let mut order = Vec::with_capacity(ids.len());
        let resolved = resolve_coordinate_spaces(
            remap(root),
            self.viewport_scroll,
            ids.len(),
            None,
            |j| {
                let mut base = edit.placements[j];
                base.parent = base.parent.map(remap);
                let mut sticky = scroll.sticky.get(&ids[j]).copied();
                if let Some(s) = &mut sticky {
                    s.scroll_container = remap(s.scroll_container);
                }
                Ok((base, sticky))
            },
            |id| {
                let extent = &self.boxes[id.index()].scroll_extent;
                extent.is_scroll_container.then_some(extent.applied_offset)
            },
            |j, parent| order.push((j, parent)),
        )
        .ok()?;
        for (j, parent) in order {
            let start = parent.map_or(LayoutPoint::ZERO, |p| edit.origins[p.index()]);
            let location = edit.placements[j].location;
            let origin = LayoutPoint::new(start.x + location.x, start.y + location.y);
            edit.origins[j] = origin;
            let b = &mut self.boxes[j];
            let delta = resolved.position_adjustments[j];
            b.geometry.layout_origin_in_document =
                LayoutPoint::new(origin.x + delta.x, origin.y + delta.y);
            b.coordinate_space = resolved.spaces[j].in_viewport(b.id, reference);
        }
        Some(edit)
    }

    pub(super) fn stage_clips(
        &mut self,
        previous: &FrozenLayoutTree<N>,
        meta: &mut [BoxPaintMetadata],
        mut changed_rects: Option<&mut Vec<(LayoutClipChainId, LayoutRect)>>,
    ) -> Option<()> {
        let world = self.world;
        let viewport = Some(LayoutClipChainId::from_index(0));
        for b in &mut self.boxes {
            let i = b.id.index();
            let id = world.boxes.id_at(i);
            let item = &world.boxes[i];
            if item.parent.is_none() && id != world.root {
                // Out-of-flow static-position probes never appear in the
                // formatting traversal and have no corresponding clip.
                continue;
            }
            // New descendants can precede their parent in storage.
            // No new clip owners are admitted, so follow the relevant
            // containing blocks back to an already published content clip.
            let inherited = |mut parent: Option<LayoutBoxId>| {
                while let Some(p) = parent {
                    let index = world.boxes.index_of(p);
                    if index < self.staging_cut {
                        return meta[index].content_clip;
                    }
                    let ancestor = &world.boxes[p];
                    parent = if ancestor.style.is_absolute_positioned()
                        || ancestor.style.is_fixed_positioned()
                    {
                        ancestor.positioned_containing_block
                    } else {
                        ancestor.parent
                    };
                }
                viewport
            };
            let candidate = inherited(item.positioned_containing_block);
            let inherited = inherited(item.parent);
            let positioned =
                item.style.is_absolute_positioned() || item.style.is_fixed_positioned();
            let clip = if positioned {
                if candidate != inherited {
                    let mut ancestor = inherited;
                    while let Some(c) = ancestor {
                        let node = &previous.clip_chain[c.index()];
                        if matches!(node.kind, LayoutClipKind::CssRect(_)) {
                            return None;
                        }
                        ancestor = node.parent;
                    }
                }
                candidate
            } else {
                inherited
            };
            let clip = if let Some(rect) = item.style.legacy_clip_rect(b.border_box) {
                if i >= self.staging_cut {
                    return None;
                }
                let saved = previous.boxes.local()[i].clip_chain?;
                let node = &previous.clip_chain[saved.index()];
                if node.kind != LayoutClipKind::CssRect(b.id)
                    || node.parent != clip
                    || node.coordinate_space != b.geometry.coordinate_space
                    || node.rect != rect
                {
                    return None;
                }
                Some(saved)
            } else {
                clip
            };
            let clips = id != world.root
                && !world.is_viewport_defining_body(id)
                && item.clips_descendant_paint();
            if i < self.staging_cut {
                let old = &previous.boxes.local()[i];
                if old.clip_chain != clip
                    || (meta[i].content_clip != clip) != clips
                    || (id == world.root
                        && old.scroll_extent.scrollport != b.scroll_extent.scrollport)
                {
                    return None;
                }
                // A resized viewport (including a clipped SVG) changes the
                // local rectangle. All clip users can keep their existing ID
                // if its owner, coordinate space and parent are unchanged.
                if clips && old.scroll_extent.scrollport != b.scroll_extent.scrollport {
                    let saved = meta[i].content_clip?;
                    let node = &previous.clip_chain[saved.index()];
                    if node.kind != LayoutClipKind::Overflow(b.id)
                        || node.parent != clip
                        || node.coordinate_space != b.geometry.coordinate_space
                    {
                        return None;
                    }
                    changed_rects
                        .as_mut()?
                        .push((saved, b.scroll_extent.scrollport));
                }
            } else if clips {
                return None;
            } else {
                meta[i].content_clip = clip;
            }
            b.geometry.clip_chain = clip;
            if let Some(slot) = b.scroll_extent.scrollbar_controls_index() {
                self.scrollbar_controls[slot].clip_chain = clip;
            }
        }
        Some(())
    }
}

impl<N: Copy + Debug + Eq + Hash> RetainedLayoutWorld<N> {
    /// The new styles are staged and the stacking roles are unchanged.
    /// Keep the existing fragments and update only affected coordinates.
    pub(super) fn try_update_placement(
        &mut self,
        tree: &mut FrozenLayoutTree<N>,
        owners: &[LayoutBoxId],
        offset: &impl Fn(N) -> LayoutPoint,
    ) -> Option<()> {
        let paint = self.output.as_deref_mut()?;
        let index = paint.paint_metadata.index.as_ref()?;
        let prior = tree.scroll_projection.as_ref()?.publication.as_ref()?;
        if !Arc::ptr_eq(prior, &index.publication)
            || tree.published_svg_layouts.is_some()
            || self.viewport != tree.viewport
            || self.world.len() != tree.boxes.len()
        {
            return None;
        }
        let mut results = self.world.layout_results.take()?;
        let world = &self.world;
        let applied = (|| {
            let changed = results.refresh(world, tree.viewport, owners);
            let mut projection = OutputProjection::allocate(world, tree.viewport, true);
            let edit = projection.stage_records(
                tree,
                &results,
                offset,
                paint,
                world.len(),
                &changed,
                usize::MAX,
                &mut PublicationProfile::default(),
            )?;
            // This style-only path cannot notify the frame coordinator.
            if edit.frame_placements_changed {
                return None;
            }
            // No boxes were inserted. Validate the existing clip chains
            // against the candidate styles without changing their ownership.
            projection.stage_clips(tree, &mut paint.paint_metadata.boxes, None)?;
            let scroll = tree.scroll_projection.as_mut()?;
            let index = paint.paint_metadata.index.as_mut()?;
            tree.content_size = projection.document_content_size();
            tree.viewport_scroll = projection.viewport_scroll;
            scroll.viewport_translation = edit.viewport_translation;
            scroll.ordinary_parent = edit.ordinary_parent;
            tree.boxes.commit_translation(edit.translation);
            scroll.publication = Some(edit.publication.clone());
            index.publication = edit.publication;
            for ((b, placement), origin) in projection
                .boxes
                .into_iter()
                .zip(edit.placements)
                .zip(edit.origins)
            {
                let i = b.id.index();
                let old = &mut tree.boxes.local_mut()[i];
                old.scroll_extent = b.scroll_extent;
                old.coordinate_space = b.coordinate_space;
                old.geometry.layout_origin_in_document = b.geometry.layout_origin_in_document;
                old.is_event_layer = b.is_event_layer;
                scroll.placements[i] = placement;
                if let Some(base) = scroll.layout_origins.get_mut(i) {
                    *base = origin;
                }
            }
            for (control, new) in tree
                .scrollbar_controls
                .iter_mut()
                .zip(projection.scrollbar_controls)
            {
                let order = control.paint_order;
                *control = new;
                control.paint_order = order;
            }
            Some(())
        })();
        // A failed attempt can still roll back the staged styles if a
        // full projection fails. Revalidate these results before reuse.
        if applied.is_none() {
            for &id in owners {
                results.invalidate(id);
            }
        }
        self.world.layout_results = Some(results);
        applied
    }
}
