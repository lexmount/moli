//! A group owns a single coordinate baseline. Its direct leaves keep the
//! records from that publication until their local placement changes.
use super::*;
use crate::layout_tree::{BranchTranslation, Translations};

fn ordinary_leaf<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    index: usize,
    record: &FrozenLayoutBox<N>,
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
}

impl<N: Copy + Debug + Eq + Hash> OutputProjection<'_, N> {
    pub(super) fn stage_translations(
        &self,
        previous: &FrozenLayoutTree<N>,
        overflow: &LayoutResults,
        prefix: usize,
        affected: &HashSet<usize>,
        moved: &mut Vec<usize>,
        placement: impl Fn(usize) -> BoxPlacement,
        stats: &mut PublicationProfile,
    ) -> Option<Translations> {
        let active = previous.boxes.translations();
        if moved.is_empty() && active.is_empty() {
            return Some(active.clone());
        }
        let world = self.world;
        let scroll = previous.scroll_projection.as_deref()?;
        if prefix != world.len()
            || prefix != previous.boxes.len()
            || previous.has_svg_viewports()
            || previous.embedded_frames().next().is_some()
            || scroll
                .scroll_sources
                .iter()
                .any(|&(id, _)| id != scroll.root)
            || !scroll.sticky.is_empty()
            || !scroll.fixed.is_empty()
        {
            stats.reason = "translation_dependency";
            return active.is_empty().then(|| active.clone());
        }
        let records = previous.boxes.local();
        let mut removed = HashSet::new();
        if !active.is_empty() {
            for &child in affected {
                let old = scroll.placements[child];
                if let Some(parent) = old.parent
                    && active.get(parent).is_some()
                    && placement(child) != old
                    && removed.insert(parent.index())
                {
                    // Rebuild just this group, including untouched leaves whose
                    // stored origins still refer to the retired baseline.
                    moved.push(parent.index());
                }
            }
        }
        let mut added = Vec::new();
        moved.retain(|&i| {
            let old = &records[i];
            let node = &world.boxes[i];
            let next = placement(i);
            if removed.contains(&i) || old.id == scroll.root {
                return true;
            }
            let known = active.get(old.id).is_some();
            let children = overflow.children_of(world.boxes.id_at(i));
            let eligible = children.len() >= 2
                && children.len() == node.layout_children.len()
                && node.kind == crate::LayoutBoxKind::PrincipalBlock
                && !node.style.is_floated()
                && !node.is_replaced()
                && old.position == crate::LayoutPosition::Static
                && !old.is_in_top_layer
                && !old.scroll_extent.is_scroll_container
                && next.parent == scroll.placements[i].parent
                && next.transform == ResolvedLayoutTransform::IDENTITY
                && scroll.placements[i].transform == ResolvedLayoutTransform::IDENTITY;
            if !eligible {
                if known {
                    removed.insert(i);
                }
                return true;
            }
            if known {
                return false;
            }
            let Some(group) = BranchTranslation::new(old) else {
                return true;
            };
            // Verify once on the first move. Unmoved subtrees need no index.
            for &child in children {
                let j = world.boxes.index_of(child);
                let base = scroll.placements[j];
                if affected.contains(&j)
                    || base.parent != Some(old.id)
                    || !ordinary_leaf(world, j, &records[j], base)
                    || group.offset(&records[j]) != base.location
                {
                    return true;
                }
            }
            added.push(group);
            true
        });
        if added.is_empty() {
            return Some(active.updated(added, &removed));
        }
        let groups = active.updated(added, &removed);
        let count = records.len();
        let bytes = previous.box_allocations();
        if previous
            .retention_metrics()
            .estimated_geometry_bytes
            .saturating_sub(active.reservation::<N>(count, bytes))
            .saturating_add(groups.reservation::<N>(count, bytes))
            > crate::MAX_RETAINED_LAYOUT_TREE_BYTES
        {
            // Sharing is optional. A small move may still fit the ordinary
            // staging budget even when the legacy borrow cache would not.
            return Some(active.updated(Vec::new(), &removed));
        }
        moved.retain(|&i| groups.get(records[i].id).is_none());
        Some(groups)
    }
}

// An unchanged leaf placement can receive a new size or paint style. Keep
// its stored coordinates in the original basis, exactly like its siblings.
// Validate the resolved parent as well: an ancestor can acquire a transform.
pub(super) fn retain_placement<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    previous: &FrozenLayoutTree<N>,
    record: &mut FrozenLayoutBox<N>,
    translations: &Translations,
    placement: BoxPlacement,
    original: BoxPlacement,
) -> bool {
    if translations.get(record.id).is_some() {
        return BranchTranslation::new(record).is_some();
    }
    if record
        .layout_parent
        .is_some_and(|p| translations.get(p).is_some())
    {
        let i = record.id.index();
        if placement != original || !ordinary_leaf(world, i, record, placement) {
            return false;
        }
        let old = &previous.boxes.local()[i];
        record.geometry.layout_origin_in_document = old.layout_origin_in_document;
        record.coordinate_space = old.coordinate_space;
    }
    true
}
