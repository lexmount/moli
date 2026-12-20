//! Prepare a compact set of output records without mutating the publication
//! used by synchronous geometry readers. Numeric and formatting ancestry are
//! distinct. Expand changed placements down the numeric tree, then close the
//! scratch coordinate system over its parent and sticky dependencies.
use super::*;
use std::sync::Arc;

pub(super) struct PlacementEdit {
    pub(super) publication: Arc<()>,
    pub(super) placements: Vec<BoxPlacement>,
    pub(super) origins: Vec<LayoutPoint>,
    pub(super) viewport_translation: Option<ScrollTranslation>,
    pub(super) retained_bytes: usize,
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
    ) -> Option<PlacementEdit> {
        let world = self.world;
        let scroll = previous.scroll_projection.as_deref()?;
        let root = world.output_id(world.root);
        // Changes to scroll ownership, embedded documents and split inline
        // membership require rebuilding their document-wide indexes.
        if root != previous.root_box
            || root.index() >= prefix
            || scroll.has_local_translation()
            || scroll
                .scroll_sources
                .iter()
                .any(|(id, _)| id.index() >= prefix)
            || scroll.sticky.keys().any(|&i| i >= prefix)
            || !previous.split_inline_boxes.is_empty()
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
        let mut ids = HashSet::new();
        ids.insert(root.index());
        ids.extend(affected.iter().map(|&id| world.boxes.index_of(id)));
        ids.extend(prefix..world.len());
        // Preserve the published scrollbar slots. Most scroll containers
        // have no controls and require only an offset check.
        ids.extend(previous.scrollbar_controls.iter().map(|c| c.owner.index()));
        for &(id, source) in &scroll.scroll_sources {
            if id != root && scroll::offset_changed(&previous.boxes[id.index()], offset(source)) {
                return None;
            }
        }
        ids.extend(scroll.sticky.values().map(|s| s.scroll_container.index()));
        ids.extend(scroll.sticky.keys().copied());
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
        let mut visited = HashSet::new();
        while let Some(i) = descendants.pop() {
            if visited.insert(i) {
                ids.insert(i);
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
        let mut work: Vec<_> = ids.iter().copied().collect();
        while let Some(i) = work.pop() {
            if let Some(parent) = placement(i).0.parent
                && ids.insert(parent.index())
            {
                work.push(parent.index());
            }
        }
        let mut ids: Vec<_> = ids.into_iter().collect();
        ids.sort_unstable();
        let slot = |i: usize| ids.binary_search(&i).expect("closed numeric dependencies");
        let remap = |id: LayoutOutputBoxId| LayoutOutputBoxId::from_index(slot(id.index()));
        let mut edit = PlacementEdit {
            publication: Arc::new(()),
            placements: Vec::with_capacity(ids.len()),
            origins: Vec::with_capacity(ids.len()),
            retained_bytes: previous.box_allocations(),
            viewport_translation: (shift != [0., 0.]).then_some(ScrollTranslation {
                visual: shift,
                untransformed: shift,
            }),
        };
        for old in &previous.boxes[prefix..] {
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
            self.build_record(i, LayoutPoint::ZERO, overflow, &offset);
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
            let old = &previous.boxes[i];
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
                .map_or_else(|_| &previous.boxes[i], |j| &self.boxes[j])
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
                let saved = previous.boxes[i].clip_chain?;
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
                let old = &previous.boxes[i];
                if old.clip_chain != clip
                    || (meta[i].content_clip != clip) != clips
                    || (id == world.root || clips)
                        && old.scroll_extent.scrollport != b.scroll_extent.scrollport
                {
                    return None;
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
    /// Update the paired publication in place when only visual placement
    /// changed. Numeric results, fragment ownership and paint order survive.
    pub fn refresh_screen_styles(
        &mut self,
        tree: &mut FrozenLayoutTree<N>,
        styles: Vec<(N, style::servo_arc::Arc<style::properties::ComputedValues>)>,
        offset: impl Fn(N) -> LayoutPoint,
    ) -> bool {
        if self.try_update_placement(tree, &styles, &offset).is_some() {
            return true;
        }
        let Some(next) = self.project_screen_styles(tree, styles, offset) else {
            return false;
        };
        *tree = next;
        true
    }

    fn try_update_placement(
        &mut self,
        tree: &mut FrozenLayoutTree<N>,
        styles: &[(N, style::servo_arc::Arc<style::properties::ComputedValues>)],
        offset: &impl Fn(N) -> LayoutPoint,
    ) -> Option<()> {
        let paint = self.output.as_deref_mut()?;
        let index = paint.paint_metadata.index.as_ref()?;
        let prior = tree.scroll_projection.as_ref()?.publication.as_ref()?;
        if !Arc::ptr_eq(prior, &index.publication)
            || tree.published_svg_layouts.is_some()
            || tree.embedded_frames().next().is_some()
            || self.viewport != tree.viewport
            || self.world.len() != tree.boxes.len()
        {
            return None;
        }
        let role = |world: &LayoutWorld<N>, id| {
            (
                crate::stacking::role(world, id),
                world.boxes[id].style.order(),
            )
        };
        let owners = styles
            .iter()
            .map(|(node, _)| self.world.source_box(*node))
            .collect::<Option<Vec<_>>>()?;
        let before: Vec<_> = owners.iter().map(|&id| role(&self.world, id)).collect();
        let mut results = self.world.layout_results.take()?;
        let applied = Self::update_published_styles(
            &mut self.world,
            &mut self.repaint_dependencies,
            styles.iter().cloned(),
            None,
            |world| {
                if owners
                    .iter()
                    .zip(before)
                    .any(|(&id, old)| role(world, id) != old)
                {
                    return None;
                }
                let changed = results.refresh(world, tree.viewport, &owners);
                let mut projection = OutputProjection::allocate(world, tree.viewport, true);
                let edit = projection.stage_records(
                    tree,
                    &results,
                    offset,
                    paint,
                    world.len(),
                    &changed,
                )?;
                // No boxes were inserted. Validate the existing clip chains
                // against the candidate styles without changing their ownership.
                projection.stage_clips(tree, &mut paint.paint_metadata.boxes)?;
                let scroll = tree.scroll_projection.as_mut()?;
                let index = paint.paint_metadata.index.as_mut()?;
                tree.content_size = projection.document_content_size();
                tree.viewport_scroll = projection.viewport_scroll;
                scroll.viewport_translation = edit.viewport_translation;
                scroll.publication = Some(edit.publication.clone());
                index.publication = edit.publication;
                for ((b, placement), origin) in projection
                    .boxes
                    .into_iter()
                    .zip(edit.placements)
                    .zip(edit.origins)
                {
                    let i = b.id.index();
                    let old = &mut tree.boxes[i];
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
            },
        );
        // A failed attempt rolled back the styles. Recompute the same
        // owners in that case, before a later solve can consume them.
        if applied.is_none() {
            for id in owners {
                results.invalidate(id);
            }
        }
        self.world.layout_results = Some(results);
        applied
    }
}
