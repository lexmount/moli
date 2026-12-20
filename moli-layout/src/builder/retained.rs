use super::*;
use crate::taffy_tree::{
    DocumentLayoutMode, NumericTree,
    relayout_scope::{
        RelayoutRejection, RelayoutScope, is_block_owner, scope_members, validate_scope_member,
    },
};
use crate::{
    LayoutCssImageReference, LayoutNamespace, LayoutSourceChange, LayoutSourceUpdate,
    LayoutSourceUpdates,
};

mod blocks;
#[cfg(test)]
mod tests;
pub(crate) use blocks::{ordinary_block, refresh_block_styles};

// Keeping a size container's box does not freeze its size. Document
// measurement still checks query feedback, and scoped layout rejects
// size containers in validate_scope_member.
fn can_refresh_style(style: &ResolvedLayoutStyle) -> bool {
    style.uses_horizontal_writing_mode()
        && (!style.is_out_of_flow() || style.is_absolute_positioned())
        && !style.is_floated()
}

/// Reusable boxes can be refreshed without reconstructing their own principal
/// box. Their child streams may still need to be normalized again.
pub(super) fn can_refresh_box<N>(layout_box: &crate::LayoutBox<N>) -> bool {
    if layout_box
        .element_semantics
        .as_ref()
        .is_some_and(|element| {
            element
                .replaced
                .is_some_and(crate::LayoutReplacedKind::is_viewport_owner)
                || (element.namespace == LayoutNamespace::Svg
                    && element.local_name.as_ref() == "foreignObject"
                    && layout_box.structural_parent().is_none())
        })
    {
        return can_refresh_style(&layout_box.style);
    }
    matches!(
        layout_box.kind,
        LayoutBoxKind::PrincipalBlock
            | LayoutBoxKind::PrincipalFlowRoot
            | LayoutBoxKind::PrincipalInline
            | LayoutBoxKind::PrincipalInlineBlock
            | LayoutBoxKind::PrincipalFlex
            | LayoutBoxKind::PrincipalInlineFlex
            | LayoutBoxKind::PrincipalGrid
            | LayoutBoxKind::PrincipalInlineGrid
            | LayoutBoxKind::ListItem
            | LayoutBoxKind::TableWrapper
            | LayoutBoxKind::InlineTableWrapper
            | LayoutBoxKind::TableCaption
            | LayoutBoxKind::TableRowGroup
            | LayoutBoxKind::TableHeaderGroup
            | LayoutBoxKind::TableFooterGroup
            | LayoutBoxKind::TableRow
            | LayoutBoxKind::TableCell
            | LayoutBoxKind::LineBreak
            | LayoutBoxKind::Text
            | LayoutBoxKind::FormControl
    ) && layout_box.element_semantics.as_ref().is_none_or(|element| {
        // Image fallback children are generated from resource and attribute
        // state and must be rebuilt with the image box.
        element.namespace == LayoutNamespace::Html
            && !element.is_html_element("img")
            && element.replaced.is_none()
            && matches!(
                element.category,
                LayoutElementCategory::Generic
                    | LayoutElementCategory::Table(_)
                    | LayoutElementCategory::List(_)
                    | LayoutElementCategory::LineBreak
                    // Buttons lay out their own children. Replaced controls
                    // synthesize content from native state on every pass.
                    | LayoutElementCategory::FormControl(LayoutFormControlKind::Button)
            )
    }) && can_refresh_style(&layout_box.style)
        && (!crate::table::is_table_root(layout_box.kind)
            || (!layout_box.style.uses_fixed_table_layout()
                && !layout_box.style.table_border_is_collapsed()))
}

pub(crate) fn can_retain_root<N: Copy + std::fmt::Debug + Eq + std::hash::Hash>(
    world: &LayoutWorld<N>,
) -> bool {
    let root = &world.boxes[world.root];
    root.source.is_some()
        && !root.style.is_out_of_flow()
        && !root.is_replaced()
        && !matches!(
            root.style.display(),
            LayoutDisplay::None | LayoutDisplay::Contents
        )
        && can_refresh_box(root)
}

fn construction_semantics_changed<S: LayoutSource>(
    source: &S,
    node: S::NodeId,
    layout_box: &crate::LayoutBox<S::NodeId>,
) -> bool {
    layout_box.element_semantics().is_some_and(|previous| {
        if let Some(kind) = previous.replaced.filter(|kind| kind.is_viewport_owner()) {
            return source.element_semantics(node).as_ref() != Some(previous)
                || Some(crate::replaced::ReplacedContext::for_element(
                    kind,
                    source.replaced_metrics(node),
                )) != layout_box.replaced_context;
        }
        matches!(
            previous.category,
            LayoutElementCategory::Table(_) | LayoutElementCategory::List(_)
        ) && source.element_semantics(node).as_ref() != Some(previous)
    })
}

fn has_independent_child_stream(display: LayoutDisplay) -> bool {
    matches!(
        display,
        LayoutDisplay::Block | LayoutDisplay::FlowRoot | LayoutDisplay::Flex | LayoutDisplay::Grid
    )
}

pub(super) struct RestyledChildren {
    pub(super) before: Option<ResolvedLayoutPseudoStyle>,
    pub(super) after: Option<ResolvedLayoutPseudoStyle>,
    pub(super) restore_item_styles: bool,
}

pub(super) struct RetainedBoxes<'a, N> {
    original_count: usize,
    pub(super) sources: HashMap<N, LayoutBoxId>,
    pub(super) split_inline_sources: HashSet<N>,
    pub(super) rebuilt_in_place: HashSet<LayoutBoxId>,
    pruned_sources: bool,
    unvisited_boxes: Option<Vec<bool>>,
    css_image_sources: HashSet<N>,
    hints: Option<TraversalHints<'a, N>>,
}

impl<N: Copy + Eq + std::hash::Hash> RetainedBoxes<'_, N> {
    pub(super) fn record_pruned_box(&mut self, index: usize) {
        self.pruned_sources = true;
        if let Some(boxes) = &mut self.unvisited_boxes {
            boxes[index] = true;
        }
    }

    pub(super) fn is_clean(&self, node: N) -> bool {
        self.hints.as_ref().is_some_and(|hints| {
            (hints.updates)(node).is_none() && !hints.forced_paths.contains(&node)
        })
    }

    pub(super) fn review_transparent_children(&self, node: N) -> bool {
        self.hints.as_ref().is_none_or(|hints| {
            matches!(
                (hints.updates)(node),
                Some(LayoutSourceUpdate::Node | LayoutSourceUpdate::Subtree)
            )
        })
    }
}

struct TraversalHints<'a, N> {
    updates: &'a LayoutSourceUpdates<'a, N>,
    forced_paths: HashSet<N>,
}

/// Controls, markers, replaced content, and special formatting streams
/// sample pass-local inputs even when their source nodes did not change.
fn forced_visit_paths<N: Copy + std::fmt::Debug + Eq + std::hash::Hash>(
    source: &impl LayoutSource<NodeId = N>,
    world: &LayoutWorld<N>,
    split_inline_sources: &HashSet<N>,
) -> Option<HashSet<N>> {
    let mut paths = HashSet::new();
    let root = source.root();
    let special_boxes = world.boxes.values().filter_map(|layout_box| {
        let node = layout_box.source?;
        (!can_refresh_box(layout_box)
            || layout_box.kind == LayoutBoxKind::FormControl
            || layout_box.text_selection.is_some()
            || layout_box.style.display().is_list_item())
        .then_some(node)
    });
    for mut node in special_boxes
        .chain(
            world
                .css_image_references
                .iter()
                .map(|reference| reference.source),
        )
        .chain(split_inline_sources.iter().copied())
    {
        while paths.insert(node) && node != root {
            node = source.flat_parent(node)?;
        }
    }
    Some(paths)
}

struct ScopeEdit<'a, N> {
    root: LayoutBoxId,
    old: &'a HashSet<LayoutBoxId>,
    new: &'a HashSet<LayoutBoxId>,
    sources: &'a HashSet<N>,
}

impl<'a, N: Copy + std::fmt::Debug + Eq + std::hash::Hash> RetainedBoxes<'a, N> {
    fn take(
        world: &mut LayoutWorld<N>,
        split_inline_sources: HashSet<N>,
        hints: Option<TraversalHints<'a, N>>,
    ) -> Self {
        let unvisited_boxes = (hints.is_some() && !world.display_contents_mapping.is_empty())
            .then(|| vec![false; world.boxes.len()]);
        Self {
            original_count: world.boxes.len(),
            sources: std::mem::take(&mut world.source_mapping),
            css_image_sources: world
                .css_image_references
                .iter()
                .map(|reference| reference.source)
                .collect(),
            split_inline_sources,
            rebuilt_in_place: HashSet::new(),
            pruned_sources: false,
            unvisited_boxes,
            hints,
        }
    }

    fn finish(
        mut self,
        world: &mut LayoutWorld<N>,
        mut images: Vec<LayoutCssImageReference<N>>,
        mut previous_contents: HashMap<N, Vec<LayoutBoxId>>,
        seen_sources: &HashMap<N, N>,
        scope: Option<ScopeEdit<N>>,
        mut output_prefix: Option<&mut usize>,
    ) -> Result<Option<(usize, usize, bool)>, LayoutError> {
        // Normalizing a block stream may discard newly built text between
        // siblings (e.g. the newline between an SVG and a frame). When the
        // same owners and numeric links survived, these temporary leaves
        // never occupied output slots. Remove them before testing topology.
        if world.boxes.len() > self.original_count
            && scope.as_ref().is_none_or(|edit| edit.old == edit.new)
            && world
                .numeric_tree
                .as_ref()
                .is_some_and(|tree| tree.covers(self.original_count))
            && world.display_contents_mapping.is_empty()
            && (self.original_count..world.boxes.len()).all(|i| {
                let leaf = &world.boxes[i];
                leaf.kind.is_text() && leaf.parent.is_none()
            })
        {
            while world.boxes.len() > self.original_count {
                world.retire_scoped_box(world.boxes.id_at(world.boxes.len() - 1));
            }
        } else if world.boxes.len() > self.original_count {
            crate::taffy_tree::NumericTree::invalidate(&mut world.numeric_tree);
        }
        let mut sources = std::mem::take(&mut world.source_mapping);
        let rebuilt_sources;
        if let Some(edit) = scope {
            let replaced_sources = edit.sources;
            for node in replaced_sources {
                self.sources.remove(node);
                previous_contents.remove(node);
            }
            if sources
                .keys()
                .chain(world.display_contents_mapping.keys())
                .any(|node| self.sources.contains_key(node) || previous_contents.contains_key(node))
            {
                return Ok(None);
            }
            let changed = edit.old != edit.new || world.boxes.len() != self.original_count;
            if changed {
                // Construction registers text before normalization discards
                // ignorable whitespace. Only publish handles that survive the
                // edit, including those contributed through display: contents.
                sources.retain(|_, id| edit.new.contains(id));
                world.display_contents_mapping.retain(|_, ids| {
                    ids.retain(|id| edit.new.contains(id));
                    !ids.is_empty()
                });
            }
            rebuilt_sources = sources.len();
            let pruned = self.sources.len();
            self.sources.extend(sources);
            sources = self.sources;
            previous_contents.extend(std::mem::take(&mut world.display_contents_mapping));
            world.display_contents_mapping = std::mem::take(&mut previous_contents);
            world
                .css_image_references
                .retain(|image| !replaced_sources.contains(&image.source));
            world.css_image_references.append(&mut images);
            let can_relink = world
                .numeric_tree
                .as_mut()
                .is_some_and(|tree| tree.finish_edit(changed));
            if let Some(tree) = &world.numeric_tree
                && tree.covers(world.boxes.len())
                && !changed
            {
                // Every change to the formatting links retires the numeric
                // tree. When it survives, the previously reachable boxes
                // and the numeric-only static position probes are still live.
                let count = world.boxes.len()
                    - tree.static_placeholder_count()
                    - self.rebuilt_in_place.len();
                world.source_mapping = sources;
                return Ok(Some((count, pruned, false)));
            }
            if can_relink
                && (edit.new.is_empty()
                    || world.boxes[edit.root].layout_parent.is_some()
                    || world.viewport_layout.children.contains(&edit.root))
                && edit.new.iter().all(|&id| {
                    let item = &world.boxes[id];
                    (edit.old.contains(&id) || world.boxes.index_of(id) >= self.original_count)
                        && item
                            .element_semantics()
                            .is_none_or(|e| e.replaced.is_none())
                        && (id == edit.root
                            || item
                                .structural_parent
                                .is_some_and(|p| edit.new.contains(&p)))
                })
            {
                // Appended construction boxes may include discarded wrappers.
                // Capture all removals before DenseSlotMap starts moving slots.
                let retired: Vec<_> = edit
                    .old
                    .difference(edit.new)
                    .copied()
                    .chain(
                        world
                            .boxes
                            .keys()
                            .skip(self.original_count)
                            .filter(|id| !edit.new.contains(id)),
                    )
                    .collect();
                let mut count = self.original_count
                    - self.rebuilt_in_place.len()
                    - world
                        .numeric_tree
                        .as_ref()
                        .unwrap()
                        .static_placeholder_count();
                for &id in &retired {
                    let i = world.boxes.index_of(id);
                    if i < self.original_count && !self.rebuilt_in_place.contains(&id) {
                        count -= 1;
                    }
                    if let Some(prefix) = output_prefix.as_deref_mut() {
                        *prefix = (*prefix).min(i);
                    }
                }
                world.source_mapping = sources;
                for id in retired {
                    world.numeric_tree.as_mut().unwrap().forget_owner(id);
                    world.retire_scoped_box(id);
                }
                if !edit.new.is_empty() {
                    world.validate_scope(edit.root, edit.new)?;
                }
                return Ok(Some((count, pruned, false)));
            }
            world.numeric_tree = None;
        } else {
            rebuilt_sources = sources.len();
            world.css_image_references = images;
        }

        let mut unvisited_boxes = self.unvisited_boxes.take().filter(|_| self.pruned_sources);
        if let Some(unvisited) = &mut unvisited_boxes {
            unvisited.resize(world.boxes.len(), false);
        }
        let mut live_count = 0;
        let mut retained_count = 0;
        let mut has_floats = false;
        for (id, layout_box, depth) in world.boxes_in_tree_order() {
            crate::error::check_layout_depth(depth)?;
            live_count += 1;
            retained_count += usize::from(
                world.boxes.index_of(id) < self.original_count
                    && !self.rebuilt_in_place.contains(&id),
            );
            has_floats = has_floats || layout_box.style.is_floated();
            if let Some(unvisited) = &mut unvisited_boxes
                && let Some(parent) = layout_box.parent
                && unvisited[world.boxes.index_of(parent)]
            {
                unvisited[world.boxes.index_of(id)] = true;
            }
            // Clean branches never return to the DOM or style resolver.
            if self.pruned_sources
                && let Some(node) = layout_box.source
            {
                sources.entry(node).or_insert(id);
            }
        }
        if let Some(unvisited) = unvisited_boxes {
            let boxes = &world.boxes;
            let is_unvisited = |id| boxes.get(id).is_some() && unvisited[boxes.index_of(id)];
            previous_contents.retain(|node, children| {
                // The stream's structural owner must also have been skipped.
                // A child can retain its box after its wrapper was unwrapped or
                // removed from a visited stream.
                !seen_sources.contains_key(node)
                    && !children.is_empty()
                    && children.iter().all(|&id| {
                        is_unvisited(id) && boxes[id].structural_parent.is_some_and(is_unvisited)
                    })
            });
            if !previous_contents.is_empty() {
                previous_contents.extend(std::mem::take(&mut world.display_contents_mapping));
                world.display_contents_mapping = previous_contents;
            }
        }
        let pruned_sources = sources.len() - rebuilt_sources;
        world.source_mapping = sources;
        if live_count != world.boxes.len() {
            let live = world
                .boxes_in_tree_order()
                .map(|(id, _, _)| (id, ()))
                .collect::<slotmap::SecondaryMap<_, _>>();
            if let Some(prefix) = output_prefix {
                // Dense removal can move a surviving sibling. Only slots
                // preceding the first removal are guaranteed unchanged.
                *prefix = world
                    .boxes
                    .keys()
                    .take(self.original_count)
                    .take_while(|&id| live.contains_key(id))
                    .count();
            }
            world.retain_reachable(&live);
        }
        Ok(Some((retained_count, pruned_sources, !has_floats)))
    }
}

fn layout_root_matches_source<S: LayoutSource>(source: &S, world: &LayoutWorld<S::NodeId>) -> bool {
    let root = source.root();
    let root_box = &world.boxes[world.root];
    root_box.source == Some(root)
        && source.flat_parent(root).is_none()
        && source.root_is_document_element() == world.root_is_document_element
        && source.quirks_mode() == world.quirks_mode
        && source.disables_viewport_user_scrolling()
            == world.viewport_scroll_policy.disables_user_scrolling()
        && !construction_semantics_changed(source, root, root_box)
}

/// Construction describes only the change in this update. An insertion
/// always builds a new principal box, even when another one disappears.
pub(crate) enum BoxEdit<N> {
    Boundary(Box<RelayoutScope<N>>),
    Inline(InlineScope),
    InsertPositioned {
        node: N,
        parent: LayoutBoxId,
        index: usize,
        remove: Option<Box<RelayoutScope<N>>>,
    },
}

impl<N> BoxEdit<N> {
    pub(crate) fn previous_root(&self) -> Option<LayoutBoxId> {
        match self {
            Self::Boundary(scope) => Some(scope.root),
            Self::Inline(scope) => Some(scope.root),
            Self::InsertPositioned { remove, .. } => remove.as_ref().map(|old| old.root),
        }
    }
}

#[cold]
#[inline(never)]
pub(crate) fn select_relayout_scopes<S, R>(
    source: &S,
    styles: &mut R,
    world: &LayoutWorld<S::NodeId>,
    changes: &[LayoutSourceChange<S::NodeId>],
) -> Option<Vec<BoxEdit<S::NodeId>>>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    if !layout_root_matches_source(source, world) {
        return None;
    }
    let layouts = world.relayout_boundaries.as_ref()?;
    let tree = RelayoutScope::validate_document(world)
        .inspect_err(|reason| reason.trace("selection", None))
        .ok()?;
    let changes = changes
        .iter()
        .copied()
        .filter(|c| !matches!(c, LayoutSourceChange::Scroll(_)));
    // A previously unboxed source can open a new boundary. Keep only the
    // outermost changed hosts during the same walk that finds existing ones.
    let mut hosts = HashSet::new();
    let nodes = changes.clone().map(|c| c.node());
    if nodes.clone().any(|node| world.source_box(node).is_none()) {
        hosts.extend(nodes.clone());
    } else if layouts.is_empty() {
        return None;
    }
    // Walk the retained numeric owners as well as the current flat paths.
    // A positioned child can skip its formatting parent. Only stop at a
    // stable owner that still contains the edit in the source tree.
    let mut paths = Vec::new();
    let mut stops = HashSet::new();
    let mut nested = false;
    let multiple = changes.clone().nth(1).is_some();
    for change in changes {
        let node = change.node();
        let mut candidates = Vec::new();
        let mut ancestor = node;
        // A native child-list mutation is reported on its parent. Include
        // that node as a candidate, then verify its own inputs below.
        for depth in 0.. {
            crate::error::check_layout_depth(depth).ok()?;
            if ancestor != node && !hosts.is_empty() && hosts.contains(&ancestor) {
                hosts.remove(&node);
            }
            if let Some(id) = world.source_box(ancestor)
                && layouts.get(id).is_some()
            {
                candidates.push(id);
            }
            if ancestor == source.root() {
                break;
            }
            ancestor = source.flat_parent(ancestor)?;
        }
        let outer = candidates.last().copied();
        // The resolver can report style damage from an intermediate
        // computation even when the current style matches the publication.
        if matches!(change, LayoutSourceChange::ElementStyle(_))
            && candidates.first().is_none_or(|id| !stops.contains(id))
            && world.source_box(node).is_some_and(|id| {
                styles.can_reuse_element_style(node, &world.boxes[id].style)
                    && !world
                        .boxes
                        .values()
                        .any(|item| item.owner == Some(node) && item.pseudo.is_some())
            })
        {
            continue;
        }
        if outer.is_none() && hosts.is_empty() {
            return None;
        }
        if let Some(outer) = outer.filter(|_| multiple) {
            let mut stop = outer;
            if candidates.len() > 1 {
                let mut owner = world.source_box(node);
                while let Some(id) = owner {
                    if id == outer {
                        break;
                    }
                    let item = &world.boxes[id];
                    if let Some(snapshot) = layouts.get(id)
                        && !snapshot.needs_block_constraints(item)
                        && candidates.contains(&id)
                    {
                        stop = id;
                        nested = true;
                        break;
                    }
                    owner = item.layout_parent;
                }
            }
            stops.insert(stop);
        }
        paths.push((node, candidates));
    }
    if !hosts.is_empty()
        && let Some(edit) = positioned_edit(source, styles, world, tree, hosts, nodes)
    {
        return Some(vec![edit]);
    }
    if paths.is_empty() {
        return None;
    }
    // A rejected inner root (for example one whose own width changed)
    // can still be absorbed by a common enclosing boundary.
    if nested
        && stops.len() > 1
        && let Some(edits) =
            prepare_boundary_groups(source, styles, world, tree, &paths, Some(&stops))
    {
        return Some(edits);
    }
    prepare_boundary_groups(source, styles, world, tree, &paths, None)
}

fn prepare_boundary_groups<S, R>(
    source: &S,
    styles: &mut R,
    world: &LayoutWorld<S::NodeId>,
    tree: &NumericTree,
    paths: &[(S::NodeId, Vec<LayoutBoxId>)],
    stops: Option<&HashSet<LayoutBoxId>>,
) -> Option<Vec<BoxEdit<S::NodeId>>>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    let layouts = world.relayout_boundaries.as_ref()?;
    let mut groups = Vec::<(Vec<LayoutBoxId>, Vec<S::NodeId>)>::new();
    let mut by_root = HashMap::<_, usize>::new();
    for (node, path) in paths {
        // The outermost dirty owner covers its descendants regardless of
        // input order. Keep the first change's order between disjoint roots.
        let end = path
            .iter()
            .rposition(|id| stops.is_none_or(|set| set.contains(id)))?;
        let candidates = &path[..=end];
        let index = *by_root.entry(path[end]).or_insert(groups.len());
        if let Some((common, damage)) = groups.get_mut(index) {
            common.retain(|root| candidates.contains(root));
            damage.push(*node);
        } else {
            groups.push((candidates.to_vec(), vec![*node]));
        }
    }
    let multiple = groups.len() > 1;
    let mut covered = HashSet::new();
    let mut edits = Vec::with_capacity(groups.len());
    for (common, damage) in groups {
        // Try boundaries that absorb changes in content size first. Preserve
        // path order within each group and stop at the first usable boundary.
        let candidates = |constrained| {
            common.iter().copied().filter(move |&id| {
                layouts
                    .get(id)
                    .is_some_and(|b| b.needs_block_constraints(&world.boxes[id]))
                    == constrained
            })
        };
        let mut rejection = None;
        let mut selected = None;
        for root in candidates(false).chain(candidates(true)) {
            match prepare_relayout_candidate(
                source,
                styles,
                world,
                tree,
                root,
                damage.iter().copied(),
            ) {
                Ok(scope) => {
                    selected = Some(scope);
                    break;
                }
                Err(reason) => {
                    rejection.get_or_insert(reason);
                }
            }
        }
        let Some(scope) = selected else {
            if stops.is_none() {
                rejection?.trace("selection", None);
            }
            return None;
        };
        // Flat paths can differ from the retained formatting tree after a
        // move. Never replay two edits that share a box.
        if multiple && scope.members.iter().any(|&id| !covered.insert(id)) {
            return None;
        }
        edits.push(BoxEdit::Boundary(Box::new(scope)));
    }
    Some(edits)
}

/// Match the retained stream before removing any old box. This also covers
/// display:contents wrappers. Anonymous runs require ordinary construction.
fn insertion_index<S: LayoutSource>(
    source: &S,
    world: &LayoutWorld<S::NodeId>,
    parent: LayoutBoxId,
    node: S::NodeId,
) -> Option<usize> {
    let container = &world.boxes[parent];
    if !is_block_owner(container)
        || container.inline_formatting_context
        || container.inline_context_owner.is_some()
    {
        return None;
    }
    let mut remaining = container.children.as_slice();
    let mut index = None;
    for sibling in source.flat_children(container.source?) {
        if sibling == node {
            index = Some(container.children.len() - remaining.len());
        } else {
            remaining = remaining.strip_prefix(world.source_boxes(sibling))?;
        }
    }
    index.filter(|_| remaining.is_empty())
}

/// A newly visible absolute child has no measured boundary. Check the
/// complete damage set before admitting it. Changes below a host (including
/// its shadow tree) are covered by that host's construction or retirement.
fn positioned_edit<S, R>(
    source: &S,
    styles: &mut R,
    world: &LayoutWorld<S::NodeId>,
    tree: &NumericTree,
    hosts: HashSet<S::NodeId>,
    mut damage: impl Iterator<Item = S::NodeId>,
) -> Option<BoxEdit<S::NodeId>>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    let mut added = None;
    let mut existing = None;
    for node in hosts {
        if let Some(id) = world.source_box(node) {
            if existing.is_some() || !world.boxes[id].style.is_absolute_positioned() {
                return None;
            }
            existing = Some(id);
            continue;
        }
        if world.display_contents_mapping.contains_key(&node)
            || source.node_kind(node) != LayoutSourceKind::Element
        {
            return None;
        }
        let resolved = styles.element_styles(node).ok()??;
        let style = resolved.primary();
        if style.display() == LayoutDisplay::None {
            // A trailing animation sample on a still suppressed host.
            continue;
        }
        if !style.is_absolute_positioned()
            || style.has_auto_inset_axis()
            || !has_independent_child_stream(style.display())
            || added.is_some()
        {
            return None;
        }
        added = Some(node);
    }
    let scope = if let Some(root) = existing {
        let scope = prepare_relayout_candidate(source, styles, world, tree, root, damage).ok()?;
        if added.is_none() {
            return Some(BoxEdit::Boundary(Box::new(scope)));
        }
        let old = world.boxes[root].source?;
        if styles.element_styles(old).ok()??.primary().display() != LayoutDisplay::None {
            return None;
        }
        Some(scope)
    } else {
        if damage.any(|node| !world.source_boxes(node).is_empty()) {
            return None;
        }
        None
    };
    let node = added?;
    let parent = world.source_box(source.flat_parent(node)?)?;
    if scope
        .as_ref()
        .is_some_and(|old| old.members.contains(&parent))
    {
        return None;
    }
    let index = insertion_index(source, world, parent, node)?;
    Some(BoxEdit::InsertPositioned {
        node,
        parent,
        index,
        remove: scope.map(Box::new),
    })
}

/// Generated text has static positioning even under an absolute pseudo.
/// Check its own pseudo box since display:contents can put the text
/// directly in the host's flow.
fn root_pseudo_allows_relayout<N: Copy + std::fmt::Debug + Eq + std::hash::Hash>(
    world: &LayoutWorld<N>,
    id: LayoutBoxId,
    node: N,
    positioned_root: bool,
) -> bool {
    let item = &world.boxes[id];
    if item.owner != Some(node) || item.pseudo.is_none() {
        return true;
    }
    if !positioned_root {
        return false;
    }
    item.style.is_absolute_positioned()
        || (item.kind == LayoutBoxKind::Text
            && item.structural_parent.is_some_and(|parent| {
                let parent = &world.boxes[parent];
                parent.owner == item.owner
                    && parent.pseudo == item.pseudo
                    && parent.style.is_absolute_positioned()
            }))
}

fn prepare_relayout_candidate<S, R>(
    source: &S,
    styles: &mut R,
    world: &LayoutWorld<S::NodeId>,
    tree: &NumericTree,
    root: LayoutBoxId,
    mut damage: impl Iterator<Item = S::NodeId>,
) -> Result<RelayoutScope<S::NodeId>, RelayoutRejection>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    let snapshot = world
        .relayout_boundaries
        .as_ref()
        .and_then(|b| b.get(root))
        .ok_or(RelayoutRejection::ExternalInputsChanged)?;
    let item = &world.boxes[root];
    let node = item.source.expect("boundary has a source");
    if snapshot.source_parent.is_none()
        || source.flat_parent(node) != snapshot.source_parent
        || source.element_semantics(node).as_ref() != item.element_semantics()
        || (!snapshot.permits_root_style_change()
            && !styles.can_reuse_element_style(node, &item.style))
    {
        return Err(RelayoutRejection::ExternalInputsChanged);
    }
    let needs_block_constraints = snapshot.needs_block_constraints(item);
    let members = scope_members(world, root);
    // Moves can leave an old contribution elsewhere in the formatting
    // tree even if all the current paths meet at this boundary.
    if members.iter().any(|&id| {
        !root_pseudo_allows_relayout(world, id, node, snapshot.permits_root_style_change())
    }) || damage.any(|node| {
        let previous = world.source_boxes(node);
        // Prefer the existing containing-block or inline update for an
        // opening or retiring out-of-flow box. Its owner can be outside
        // an otherwise replayable, content-sized ancestor.
        (needs_block_constraints
            && previous.is_empty()
            && source.node_kind(node) != LayoutSourceKind::Text)
            || previous.iter().any(|id| {
                !members.contains(id)
                    || (needs_block_constraints && world.boxes[*id].style.is_out_of_flow())
            })
    }) {
        return Err(RelayoutRejection::ExternalInputsChanged);
    }
    RelayoutScope::prepare(world, tree, root, snapshot, members)
}

pub(crate) struct InlineScope {
    pub(crate) root: LayoutBoxId,
    pub(crate) members: HashSet<LayoutBoxId>,
}

/// Refresh a single inline formatting context, including animated children
/// and out-of-flow placeholders. Replay a closed block under its accepted
/// constraints when possible, otherwise validate from the viewport.
pub(crate) fn inline_update_scope<S, R>(
    source: &S,
    styles: &mut R,
    world: &mut LayoutWorld<S::NodeId>,
    changes: &[LayoutSourceChange<S::NodeId>],
) -> Option<BoxEdit<S::NodeId>>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    let target = changes
        .iter()
        .find_map(|change| match change {
            LayoutSourceChange::Node(node) | LayoutSourceChange::Subtree(node) => Some(*node),
            _ => None,
        })
        .or_else(|| {
            changes.iter().find_map(|change| match change {
                LayoutSourceChange::ElementStyle(node) => Some(*node),
                _ => None,
            })
        })?;
    // A child-list edit (including textContent) reports the paragraph
    // itself. Character data changes report its text node.
    let owner = if world.source_box(target).is_some_and(|id| {
        let item = &world.boxes[id];
        item.kind == LayoutBoxKind::PrincipalBlock
            && item.inline_formatting_context
            && item.inline_context_owner.is_none()
            && !item.style.is_out_of_flow()
    }) {
        target
    } else {
        source.flat_parent(target)?
    };
    let root = world.source_box(owner)?;
    let item = &world.boxes[root];
    if !item.inline_formatting_context
        || item.inline_context_owner.is_some()
        || item.inline_flattened
        || !matches!(
            item.kind,
            LayoutBoxKind::PrincipalBlock | LayoutBoxKind::ListItem
        )
        || item.parent != item.structural_parent
        || source.flat_parent(owner) != world.boxes[item.parent?].source
        || source.element_semantics(owner).as_ref() != item.element_semantics()
        || item.parent != item.layout_parent
        || item.style.is_out_of_flow()
        || !can_refresh_box(item)
        || world.is_viewport_defining_body(root)
        || !layout_root_matches_source(source, world)
        || !world.numeric_tree.as_ref()?.covers(world.len())
        || !styles.can_reuse_element_style(owner, &item.style)
    {
        return None;
    }
    let members = scope_members(world, root);
    for &change in changes {
        let node = match change {
            LayoutSourceChange::Scroll(node) if node == source.root() => continue,
            LayoutSourceChange::ElementStyle(node)
            | LayoutSourceChange::Node(node)
            | LayoutSourceChange::Subtree(node) => node,
            _ => return None,
        };
        if (node != owner && source.flat_parent(node) != Some(owner))
            || world
                .source_box(node)
                .is_some_and(|id| !members.contains(&id))
            || world.display_contents_mapping.contains_key(&node)
        {
            return None;
        }
    }
    if members.iter().any(|&id| {
        let b = &world.boxes[id];
        (b.owner == Some(owner) && b.pseudo.is_some())
            || (id != root
                && (validate_scope_member(b).is_err()
                    || b.layout_parent
                        .is_some_and(|parent| !members.contains(&parent))))
    }) || !world.numeric_tree.as_ref()?.allows_inline_edit(world, root)
    {
        return None;
    }
    Some(match RelayoutScope::for_inline(world, root, &members) {
        Some(scope) => BoxEdit::Boundary(Box::new(scope)),
        None => BoxEdit::Inline(InlineScope { root, members }),
    })
}

/// A removal has no numeric subtree to replay. Only the surviving
/// parent's overflow and the publication need to be updated.
pub(crate) enum BoxScope<N> {
    Boundary(Box<RelayoutScope<N>>),
    Inline(InlineScope),
    RemovedPositioned(LayoutBoxId),
}

impl<N> BoxScope<N> {
    pub(crate) fn root(&self) -> LayoutBoxId {
        match self {
            Self::Boundary(scope) => scope.root,
            Self::Inline(scope) => scope.root,
            Self::RemovedPositioned(parent) => *parent,
        }
    }
}

/// A batch shares the accepted numeric graph. Topology changes still use
/// the single-root path or ordinary construction with the source in hand.
pub(crate) fn refresh_box_scopes<S, R>(
    source: &S,
    styles: &mut R,
    world: &mut LayoutWorld<S::NodeId>,
    edits: Vec<BoxEdit<S::NodeId>>,
    mut prefix: Option<&mut usize>,
) -> Result<Option<(Vec<BoxScope<S::NodeId>>, usize, usize)>, LayoutError>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    let multiple = edits.len() > 1;
    let mut scopes = Vec::with_capacity(edits.len());
    let (mut retained, mut pruned) = (0, 0);
    for edit in edits {
        let boxes = world.len()
            - world
                .numeric_tree
                .as_ref()
                .map_or(0, NumericTree::static_placeholder_count);
        let sources = world.source_mapping.len();
        let Some((scope, count, skipped)) =
            refresh_box_scope(source, styles, world, edit, prefix.as_deref_mut())?
        else {
            return Ok(None);
        };
        if multiple
            && (!matches!(scope, BoxScope::Boundary(_))
                || !world
                    .numeric_tree
                    .as_ref()
                    .is_some_and(|tree| tree.covers(world.len())))
        {
            return Ok(None);
        }
        // Each refresh reports reuse for the entire world. Subtract the
        // boxes and sources already visited by earlier, disjoint edits.
        if scopes.is_empty() {
            (retained, pruned) = (count, skipped);
        } else {
            retained = count.saturating_sub(boxes.saturating_sub(retained));
            pruned = skipped.saturating_sub(sources.saturating_sub(pruned));
        }
        scopes.push(scope);
    }
    Ok(Some((scopes, retained, pruned)))
}

#[cold]
#[inline(never)]
fn refresh_box_scope<S, R>(
    source: &S,
    styles: &mut R,
    world: &mut LayoutWorld<S::NodeId>,
    mut edit: BoxEdit<S::NodeId>,
    output_prefix: Option<&mut usize>,
) -> Result<Option<(BoxScope<S::NodeId>, usize, usize)>, LayoutError>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    let (root, previous) = match &mut edit {
        BoxEdit::Boundary(s) => (s.root, std::mem::take(&mut s.members)),
        BoxEdit::Inline(s) => (s.root, std::mem::take(&mut s.members)),
        BoxEdit::InsertPositioned { parent, remove, .. } => remove.as_mut().map_or_else(
            || (*parent, HashSet::new()),
            |s| (s.root, std::mem::take(&mut s.members)),
        ),
    };
    let (parent, node, reuse) = match &edit {
        BoxEdit::InsertPositioned { node, parent, .. } => (*parent, *node, None),
        _ => {
            let item = &world.boxes[root];
            (
                item.parent.expect("boundary parent"),
                item.source.expect("boundary source"),
                Some(root),
            )
        }
    };
    let previous_members = &previous;
    let mut builder = BoxBuilder::new(source, styles);
    builder.source_root = Some(source.root());
    let mut cursor = source.flat_parent(node);
    while let Some(parent) = cursor {
        builder.enter_source(parent)?;
        cursor = source.flat_parent(parent);
    }
    let mut previous_sources: HashSet<_> = previous_members
        .iter()
        .filter_map(|&id| world.boxes[id].source)
        .collect();
    if !world.grid_layout_outputs.is_empty() {
        for id in previous_members {
            world.grid_layout_outputs.remove(id);
        }
    }
    previous_sources.extend(world.display_contents_mapping.iter().filter_map(
        |(&node, children)| {
            children
                .iter()
                .any(|id| *id != root && previous_members.contains(id))
                .then_some(node)
        },
    ));
    let split_inline_sources = previous_members
        .iter()
        .filter_map(|&id| {
            let item = &world.boxes[id];
            (item.kind == LayoutBoxKind::InlineContinuation)
                .then_some(item.owner)
                .flatten()
        })
        .collect();
    crate::taffy_tree::NumericTree::begin_edit(world, root, previous_members);
    let retained = RetainedBoxes::take(world, split_inline_sources, None);
    let previous_contents = std::mem::take(&mut world.display_contents_mapping);
    builder.retained = Some(retained);
    builder.enter_source(node)?;
    let mut children = ChildBoxes::default();
    if matches!(edit, BoxEdit::Inline(_)) {
        builder.refresh_container(world, root, node, None, false, &mut children)?;
    } else {
        builder.build_element(
            world,
            node,
            ChildStream::principal(parent),
            reuse,
            reuse,
            &mut children,
        )?;
    }
    builder.active_sources.remove(&node);
    let mut scope = match (edit, children.boxes.as_slice()) {
        (BoxEdit::Inline(s), &[id]) if id == root => BoxScope::Inline(s),
        (BoxEdit::Boundary(s), &[id]) if id == root => BoxScope::Boundary(s),
        (BoxEdit::Boundary(s), [])
            if builder
                .styles
                .element_styles(node)?
                .is_some_and(|s| s.primary().display() == LayoutDisplay::None)
                && s.detach_positioned(world).is_some() =>
        {
            BoxScope::RemovedPositioned(parent)
        }
        (BoxEdit::InsertPositioned { index, remove, .. }, &[id])
            if world.boxes[id].source == Some(node) =>
        {
            let Some(scope) =
                RelayoutScope::attach_positioned(world, parent, id, index, remove.as_deref())
            else {
                return Ok(None);
            };
            BoxScope::Boundary(Box::new(scope))
        }
        _ => {
            RelayoutRejection::IncompatibleStructure.trace("refresh", None);
            return Ok(None);
        }
    };
    let root = scope.root();
    let members = if matches!(scope, BoxScope::RemovedPositioned(_)) {
        HashSet::new()
    } else {
        scope_members(world, root)
    };
    for &id in &members {
        if !root_pseudo_allows_relayout(
            world,
            id,
            node,
            world.boxes[root].style.is_absolute_positioned(),
        ) {
            RelayoutRejection::IncompatibleStructure.trace("refresh", None);
            return Ok(None);
        }
        if matches!(scope, BoxScope::Inline(_)) && id == root {
            if !world.boxes[root].inline_formatting_context {
                return Ok(None);
            }
            continue;
        }
        if let Err(reason) = validate_scope_member(&world.boxes[id]) {
            reason.trace("refresh", None);
            return Ok(None);
        }
    }
    if let BoxScope::Boundary(scope) = &mut scope {
        scope.capture_static_placeholders_if_topology_changed(world);
    }
    let retained = builder.retained.take().expect("scoped retained update");
    let Some((count, pruned, _)) = retained.finish(
        world,
        std::mem::take(&mut builder.css_image_references),
        previous_contents,
        &builder.seen_sources,
        Some(ScopeEdit {
            root,
            old: previous_members,
            new: &members,
            sources: &previous_sources,
        }),
        output_prefix,
    )?
    else {
        RelayoutRejection::IncompatibleStructure.trace("refresh", None);
        return Ok(None);
    };
    match &mut scope {
        BoxScope::Boundary(s) => s.members = members,
        BoxScope::Inline(s) => s.members = members,
        BoxScope::RemovedPositioned(_) => {}
    }
    Ok(Some((scope, count, pruned)))
}

/// Refresh the owned formatting tree between publications. Construction
/// rebuilds a current source index while looking up boxes in the previous one.
/// A subtree that moves to a different owner takes the normal construction path.
pub(crate) fn update_layout_world<S, R>(
    source: &S,
    styles: &mut R,
    world: &mut LayoutWorld<S::NodeId>,
    updates: Option<&LayoutSourceUpdates<'_, S::NodeId>>,
) -> Result<Option<(usize, usize, DocumentLayoutMode)>, LayoutError>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    let root = world.root;
    let root_source = source.root();
    let root_box = &world.boxes[root];
    if !layout_root_matches_source(source, world)
        || source.node_kind(root_source) != LayoutSourceKind::Element
        || !can_retain_root(world)
    {
        return Ok(None);
    }

    let mut builder = BoxBuilder::new(source, styles);
    builder.source_root = Some(root_source);
    builder.root_is_html = root_box
        .element_semantics()
        .is_some_and(|element| element.is_html_element("html"));
    let (semantics, styles) = builder.resolve_element_input(root_source, Some(root_box), None)?;
    let root_style = match styles {
        LayoutElementStyleUpdate::Unchanged => None,
        LayoutElementStyleUpdate::Resolved(Some(styles)) => {
            let (mut style, before, after) = styles.into_parts();
            style.apply_principal_box_semantics(&semantics);
            if !matches!(
                BoxParticipation::classify(&semantics, &style),
                BoxParticipation::Principal
            ) {
                return Ok(None);
            }
            let Some(restore_item_styles) = builder.restyle_existing_container(
                world,
                root,
                root_source,
                &semantics,
                &style,
                before.is_some() || after.is_some(),
            ) else {
                return Ok(None);
            };
            Some(RestyledChildren {
                before,
                after,
                restore_item_styles,
            })
        }
        LayoutElementStyleUpdate::Resolved(None) => return Ok(None),
    };
    builder.seen_sources.insert(root_source, root_source);

    let original_body = world.viewport_scroll_policy.defining_body();
    let mut had_floats = false;
    let mut split_inline_sources = HashSet::new();
    for layout_box in world.boxes.values() {
        world.changed_paint_order |= !layout_box.has_stable_inline_order();
        had_floats = had_floats || layout_box.style.is_floated();
        if layout_box.kind == LayoutBoxKind::InlineContinuation
            && let Some(owner) = layout_box.owner
        {
            split_inline_sources.insert(owner);
        }
    }
    // A removed float can still have influenced the cached line breaks
    // and clearance of surviving siblings. Capture the old context first.
    let mut invalidated = Vec::new();
    let reusable = !had_floats || collect_float_contexts(world, &mut invalidated);
    let hints = updates.and_then(|updates| {
        Some(TraversalHints {
            updates,
            forced_paths: forced_visit_paths(source, world, &split_inline_sources)?,
        })
    });
    let mut retained = RetainedBoxes::take(world, split_inline_sources, hints);
    let previous_contents = std::mem::take(&mut world.display_contents_mapping);
    if root_style.is_some() {
        retained.rebuilt_in_place.insert(root);
    }
    world.source_mapping.reserve(retained.sources.len());
    builder.retained = Some(retained);
    builder.enter_source(root_source)?;
    builder.refresh_container(
        world,
        root,
        root_source,
        root_style,
        true,
        &mut ChildBoxes::default(),
    )?;
    let retained = builder.retained.take().expect("retained update");
    let Some((retained_count, pruned_source_count, no_floats)) = retained.finish(
        world,
        std::mem::take(&mut builder.css_image_references),
        previous_contents,
        &builder.seen_sources,
        None,
        None,
    )?
    else {
        return Ok(None);
    };
    // The reused root still needs the policy derived from the current body.
    builder.finalize_viewport_scroll_policy(world);
    let current_body = world.viewport_scroll_policy.defining_body();
    if original_body != current_body {
        for body in original_body.into_iter().chain(current_body) {
            if world.boxes.get(body).is_some() {
                world.clear_layout_caches(body);
            }
        }
    }
    invalidated.retain(|&id| world.boxes.get(id).is_some());
    let mode = if reusable && (no_floats || collect_float_contexts(world, &mut invalidated)) {
        DocumentLayoutMode::Retained { invalidated }
    } else {
        DocumentLayoutMode::Fresh
    };
    Ok(Some((retained_count, pruned_source_count, mode)))
}

/// Taffy's cache key omits the shared block float context. Replay each
/// affected flow root in full, including earlier siblings and nested blocks.
/// The usual numeric invalidation walk covers its ancestor paths. Without
/// an explicit isolating root keep the conservative document-wide reset.
fn collect_float_contexts<N: Copy + std::fmt::Debug + Eq + std::hash::Hash>(
    world: &LayoutWorld<N>,
    invalidated: &mut Vec<LayoutBoxId>,
) -> bool {
    let mut roots = HashSet::new();
    for item in world.boxes.values().filter(|item| item.style.is_floated()) {
        let Some(root) = std::iter::successors(item.parent, |&id| world.boxes[id].parent)
            .find(|&id| world.boxes[id].style.numeric().display() == taffy::Display::FlowRoot)
        else {
            return false;
        };
        roots.insert(root);
    }
    for root in roots {
        invalidated.extend(world.boxes_in_subtree_order(&root).map(|(id, _, _)| id));
    }
    true
}

impl<S, R> BoxBuilder<'_, S, R>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    pub(super) fn retained_generated_run(
        &self,
        world: &LayoutWorld<S::NodeId>,
        owner: S::NodeId,
        pseudo: LayoutPseudo,
        style: &ResolvedLayoutStyle,
        text: &str,
    ) -> Option<(LayoutBoxId, Option<LayoutBoxId>)> {
        let retained = self.retained.as_ref()?;
        let parent = world.source_box(owner)?;
        if !retained.rebuilt_in_place.contains(&parent) {
            return None;
        }
        let siblings = &world.boxes[parent].children;
        let &id = match pseudo {
            LayoutPseudo::Before => siblings.first()?,
            LayoutPseudo::After => siblings.last()?,
            _ => return None,
        };
        let run = &world.boxes[id];
        if run.owner != Some(owner)
            || run.pseudo != Some(pseudo)
            || run.structural_parent != Some(parent)
            || run.style.display() != style.display()
            || run.style.generated_text() != Some(text)
            || !run.style.same_inline_preparation(style)
        {
            return None;
        }
        // Empty decorations may have no text leaf after whitespace
        // normalization. Do not retain arbitrary anonymous wrappers.
        match run.children.as_slice() {
            [] if text.is_empty()
                && (style.display() == LayoutDisplay::InlineBlock
                    || (style.display() == LayoutDisplay::Block
                        && style.is_absolute_positioned()
                        && run.style.is_absolute_positioned())) =>
            {
                Some((id, None))
            }
            &[child]
                if matches!(
                    style.display(),
                    LayoutDisplay::Inline | LayoutDisplay::InlineBlock
                ) && !text.trim().is_empty() =>
            {
                let leaf = &world.boxes[child];
                (leaf.owner == Some(owner)
                    && leaf.pseudo == Some(pseudo)
                    && leaf.structural_parent == Some(id)
                    && leaf.kind == LayoutBoxKind::Text
                    && leaf.text() == Some(text))
                .then_some((id, Some(child)))
            }
            _ => None,
        }
    }

    pub(super) fn refresh_container(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        id: LayoutBoxId,
        node: S::NodeId,
        refreshed: Option<RestyledChildren>,
        prune: bool,
        parent: &mut ChildBoxes,
    ) -> Result<(), LayoutError> {
        world.map_source(node, id);
        let restyled = refreshed.is_some();
        let retained = self.retained.as_ref().expect("retained container");
        let split_stream = retained.split_inline_sources.contains(&node);
        // Only a settled node update can keep clean children after restyling.
        // A forced visit without a target carries no such guarantee.
        let prune = prune
            && retained
                .hints
                .as_ref()
                .is_some_and(|hints| match (hints.updates)(node) {
                    Some(LayoutSourceUpdate::Subtree) => false,
                    Some(LayoutSourceUpdate::Node) => true,
                    _ => !restyled,
                });
        let layout_box = &mut world.boxes[id];
        layout_box.source_label = self.source.label(node);
        if !restyled && retained.css_image_sources.contains(&node) {
            self.collect_css_images(node, &layout_box.style);
        }
        let element = layout_box
            .element_semantics
            .as_ref()
            .expect("a refreshed element has source semantics");
        self.record_viewport_body_candidate(node, element, &layout_box.style);
        if layout_box.is_replaced()
            || element
                .category
                .child_box_policy(false, layout_box.style.display())
                != ChildBoxPolicy::All
        {
            parent.boxes.push(id);
            return Ok(());
        }
        let mut children = ChildBoxes {
            boxes: Vec::with_capacity(layout_box.children.len()),
            ..ChildBoxes::default()
        };
        let (before, after, restore_item_styles) = refreshed
            .map(|styles| (styles.before, styles.after, styles.restore_item_styles))
            .unwrap_or_default();
        let stream = ChildStream {
            prune,
            restore_item_styles,
            ..ChildStream::principal(id)
        };
        self.build_element_child_stream(world, node, stream, before, after, &mut children)?;
        let mut changed = children.changed;
        // A split inline's principal holds only its first run.
        if split_stream
            || restyled
            || children.reattach
            || children.boxes != world.boxes[id].children
        {
            let old_children = std::mem::take(&mut world.boxes[id].children);
            let style = world.boxes[id].style.clone();
            let was_ifc = world.boxes[id].inline_formatting_context;
            let roots =
                self.attach_children(world, id, node, &style, children.boxes, id != world.root)?;
            let structure_changed =
                roots.as_slice() != [id] || world.boxes[id].children != old_children;
            if structure_changed || world.boxes[id].inline_formatting_context != was_ifc {
                crate::taffy_tree::NumericTree::invalidate(&mut world.numeric_tree);
            }
            changed |= structure_changed;
            parent.boxes.extend(roots);
        } else {
            parent.boxes.push(id);
        }
        if changed {
            world.invalidate_retained_inline(id);
            world.clear_layout_caches(id);
        }
        parent.changed |= changed || restyled;
        Ok(())
    }

    /// Reproject a principal container and keep its child allocations when
    /// both displays can use the same construction boundary.
    pub(super) fn restyle_existing_container(
        &mut self,
        world: &mut LayoutWorld<S::NodeId>,
        id: LayoutBoxId,
        node: S::NodeId,
        semantics: &LayoutElementSemantics,
        style: &ResolvedLayoutStyle,
        has_eager_pseudos: bool,
    ) -> Option<bool> {
        let old = &world.boxes[id];
        let display = style.display();
        let previous_display = old.style.display();
        // List items rebuild their marker, and inline blocks own a separate
        // child stream. Recheck generated content in both cases without
        // replacing the structural parent of their ordinary children.
        let can_refresh_children = (display == previous_display
            && (!has_eager_pseudos
                || matches!(
                    display,
                    LayoutDisplay::BlockListItem | LayoutDisplay::InlineBlock
                )))
            || (has_independent_child_stream(previous_display)
                && has_independent_child_stream(display));
        if old.element_semantics() != Some(semantics)
            || !can_refresh_style(style)
            || old.style.is_out_of_flow() != style.is_out_of_flow()
            || !can_refresh_children
        {
            return None;
        }
        let restore_item_styles = (previous_display.is_flex_container()
            || previous_display.is_grid_container())
            && !(display.is_flex_container() || display.is_grid_container());
        let kind = principal_kind(semantics, style);
        let replacement = self.principal_box(
            node,
            self.source.label(node),
            semantics.clone(),
            kind,
            style.clone(),
            None,
        );
        world.replace_retained_box(id, replacement);
        Some(restore_item_styles)
    }
}
