use super::*;
use crate::taffy_tree::{
    NumericTree,
    relayout_scope::{
        BoundarySnapshot, RelayoutRejection, RelayoutScope, scope_members, validate_scope_member,
    },
};
use crate::{
    LayoutCssImageReference, LayoutNamespace, LayoutSourceChange, LayoutSourceUpdate,
    LayoutSourceUpdates,
};

#[cfg(test)]
mod tests;

fn can_refresh_style(style: &ResolvedLayoutStyle) -> bool {
    style.uses_horizontal_writing_mode()
        && (!style.is_out_of_flow() || style.is_absolute_positioned())
        && !style.is_floated()
        && style
            .stylo_computed_values()
            .is_none_or(|values| !values.clone_container_type().is_size_container_type())
}

/// Reusable boxes can be refreshed without reconstructing their own principal
/// box. Their child streams may still need to be normalized again.
pub(super) fn can_refresh_box<N>(layout_box: &crate::LayoutBox<N>) -> bool {
    if layout_box
        .element_semantics
        .as_ref()
        .is_some_and(|element| {
            element.replaced == Some(crate::LayoutReplacedKind::Svg)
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
        if previous.replaced == Some(crate::LayoutReplacedKind::Svg) {
            return source.element_semantics(node).as_ref() != Some(previous)
                || Some(crate::replaced::ReplacedContext::for_element(
                    crate::LayoutReplacedKind::Svg,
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
        let mut sources = std::mem::take(&mut world.source_mapping);
        let rebuilt_sources = sources.len();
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
            self.sources.extend(sources);
            sources = self.sources;
            previous_contents.extend(std::mem::take(&mut world.display_contents_mapping));
            world.display_contents_mapping = std::mem::take(&mut previous_contents);
            world
                .css_image_references
                .retain(|image| !replaced_sources.contains(&image.source));
            world.css_image_references.append(&mut images);
            let changed = edit.old != edit.new || world.boxes.len() != self.original_count;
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
                let pruned = sources.len() - rebuilt_sources;
                world.source_mapping = sources;
                return Ok(Some((count, pruned, false)));
            }
            if can_relink
                && world.boxes[edit.root].layout_parent.is_some()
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
                world.validate_scope(edit.root, edit.new)?;
                return Ok(Some((
                    count,
                    world.source_mapping.len() - rebuilt_sources,
                    false,
                )));
            }
            world.numeric_tree = None;
        } else {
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

#[cold]
#[inline(never)]
pub(crate) fn select_relayout_scope<S, R>(
    source: &S,
    styles: &mut R,
    world: &LayoutWorld<S::NodeId>,
    changes: &[LayoutSourceChange<S::NodeId>],
) -> Option<RelayoutScope<S::NodeId>>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    let layouts = world
        .relayout_boundaries
        .as_ref()
        .filter(|layouts| !layouts.is_empty())?;
    if !layout_root_matches_source(source, world) {
        return None;
    }
    let mut common = None::<Vec<LayoutBoxId>>;
    let mut damage = Vec::new();
    for &change in changes {
        let node = match change {
            LayoutSourceChange::Node(node)
            | LayoutSourceChange::ElementStyle(node)
            | LayoutSourceChange::Subtree(node) => node,
            LayoutSourceChange::Scroll(_) => continue,
        };
        let mut candidates = Vec::new();
        let mut ancestor = node;
        // A native child-list mutation is reported on its parent. Include
        // that node as a candidate, then verify its own inputs below.
        for depth in 0.. {
            crate::error::check_layout_depth(depth).ok()?;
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
        if common
            .as_ref()
            .and_then(|roots| roots.first())
            .is_some_and(|root| candidates.contains(root))
        {
            damage.push(node);
            continue;
        }
        // The resolver can report style damage from an intermediate
        // computation even when the current style matches the publication.
        if matches!(change, LayoutSourceChange::ElementStyle(_))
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
        damage.push(node);
        if candidates.is_empty() {
            return None;
        }
        if let Some(common) = &mut common {
            common.retain(|root| candidates.contains(root));
            if common.is_empty() {
                return None;
            }
        } else {
            common = Some(candidates);
        }
    }
    let common = common?;
    let tree = match RelayoutScope::validate_document(world) {
        Ok(tree) => tree,
        Err(reason) => {
            reason.trace("selection", None);
            return None;
        }
    };
    let mut rejection = None;
    for root in common {
        let snapshot = layouts
            .get(root)
            .expect("candidate has a boundary snapshot");
        match prepare_relayout_candidate(source, styles, world, tree, root, snapshot, &damage) {
            Ok(scope) => return Some(scope),
            Err(reason) => {
                rejection.get_or_insert(reason);
            }
        }
    }
    if let Some(reason) = rejection {
        reason.trace("selection", None);
    }
    None
}

fn prepare_relayout_candidate<S, R>(
    source: &S,
    styles: &mut R,
    world: &LayoutWorld<S::NodeId>,
    tree: &NumericTree,
    root: LayoutBoxId,
    snapshot: &BoundarySnapshot<S::NodeId>,
    damage: &[S::NodeId],
) -> Result<RelayoutScope<S::NodeId>, RelayoutRejection>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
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
    let members = scope_members(world, root);
    // Moves can leave an old contribution elsewhere in the formatting
    // tree even if all the current paths meet at this boundary.
    if members.iter().any(|&id| {
        let item = &world.boxes[id];
        item.owner == Some(node) && item.pseudo.is_some()
    }) || damage.iter().any(|node| {
        world
            .source_box(*node)
            .is_some_and(|id| !members.contains(&id))
            || world
                .display_contents_mapping
                .get(node)
                .is_some_and(|ids| ids.iter().any(|id| !members.contains(id)))
    }) {
        return Err(RelayoutRejection::ExternalInputsChanged);
    }
    RelayoutScope::prepare(world, tree, root, snapshot, members)
}

pub(crate) struct InlineScope {
    pub(crate) root: LayoutBoxId,
    pub(crate) members: HashSet<LayoutBoxId>,
}

/// A float in another flow root cannot affect the line widths in this
/// stream. Only accept a direct numeric owner so we never infer isolation
/// across a flattened inline or a shared block formatting context.
fn float_is_isolated<N: Copy + std::fmt::Debug + Eq + std::hash::Hash>(
    world: &LayoutWorld<N>,
    float: &crate::LayoutBox<N>,
    root: LayoutBoxId,
) -> bool {
    let Some(owner) = float.layout_parent else {
        return false;
    };
    world.boxes[owner].style.numeric().display() == taffy::Display::FlowRoot
        && !std::iter::successors(Some(root), |&id| world.boxes[id].parent).any(|id| id == owner)
}

/// An out-of-flow child can appear or disappear without giving us a
/// previous box to use as a relayout boundary. Refresh the formatting
/// context that owns its placeholder. The viewport still runs normal
/// sizing and positioning, including the child's containing block.
pub(crate) fn inline_update_scope<S, R>(
    source: &S,
    styles: &mut R,
    world: &LayoutWorld<S::NodeId>,
    changes: &[LayoutSourceChange<S::NodeId>],
) -> Option<InlineScope>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    let target = changes.iter().find_map(|change| match change {
        LayoutSourceChange::Node(node) | LayoutSourceChange::Subtree(node) => Some(*node),
        _ => None,
    })?;
    let owner = source.flat_parent(target)?;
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
            LayoutSourceChange::ElementStyle(node) => node,
            LayoutSourceChange::Node(node) | LayoutSourceChange::Subtree(node)
                if node == target =>
            {
                node
            }
            _ => return None,
        };
        if source.flat_parent(node) != Some(owner)
            || world
                .source_box(node)
                .is_some_and(|id| !members.contains(&id))
            || world.display_contents_mapping.contains_key(&node)
        {
            return None;
        }
    }
    // A hidden element has no previous box. Check the incoming position
    // in that case, and the published position when it disappears.
    let positioned = match world.source_box(target) {
        Some(id) => world.boxes[id].style.is_absolute_positioned(),
        None => {
            source.element_semantics(target)?;
            styles
                .element_styles(target)
                .ok()??
                .into_parts()
                .0
                .is_absolute_positioned()
        }
    };
    if !positioned
        || members.iter().any(|&id| {
            let b = &world.boxes[id];
            (b.owner == Some(owner) && b.pseudo.is_some())
                || (id != root
                    && (validate_scope_member(b).is_err()
                        || b.layout_parent
                            .is_some_and(|parent| !members.contains(&parent))))
        })
        || !world
            .numeric_tree
            .as_ref()?
            .allows_inline_edit(|id| float_is_isolated(world, &world.boxes[id], root))
    {
        return None;
    }
    Some(InlineScope { root, members })
}

pub(crate) enum BoxScope<'a, N> {
    Boundary(&'a mut RelayoutScope<N>),
    Inline(&'a mut InlineScope),
}

#[cold]
#[inline(never)]
pub(crate) fn refresh_box_scope<S, R>(
    source: &S,
    styles: &mut R,
    world: &mut LayoutWorld<S::NodeId>,
    mut scope: BoxScope<'_, S::NodeId>,
    output_prefix: Option<&mut usize>,
) -> Result<Option<(usize, usize)>, LayoutError>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    let (root, previous) = match &mut scope {
        BoxScope::Boundary(s) => (s.root, std::mem::take(&mut s.members)),
        BoxScope::Inline(s) => (s.root, std::mem::take(&mut s.members)),
    };
    let previous_members = &previous;
    let node = world.boxes[root]
        .source
        .expect("selected boundary has a source");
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
    let parent = world.boxes[root]
        .parent
        .expect("a relayout boundary has a formatting parent");
    if matches!(scope, BoxScope::Inline(_)) {
        builder.refresh_container(world, root, node, None, false, &mut children)?;
    } else {
        builder.build_element(
            world,
            node,
            ChildStream::principal(parent),
            Some(root),
            Some(root),
            &mut children,
        )?;
    }
    builder.active_sources.remove(&node);
    if children.boxes.as_slice() != [root] {
        RelayoutRejection::IncompatibleStructure.trace("refresh", None);
        return Ok(None);
    }
    let members = scope_members(world, root);
    for &id in &members {
        if world.boxes[id].owner == Some(node) && world.boxes[id].pseudo.is_some() {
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
    match scope {
        BoxScope::Boundary(s) => s.members = members,
        BoxScope::Inline(s) => s.members = members,
    }
    Ok(Some((count, pruned)))
}

/// Refresh the owned formatting tree between publications. Construction
/// rebuilds a current source index while looking up boxes in the previous one.
/// A subtree that moves to a different owner takes the normal construction path.
pub(crate) fn update_layout_world<S, R>(
    source: &S,
    styles: &mut R,
    world: &mut LayoutWorld<S::NodeId>,
    updates: Option<&LayoutSourceUpdates<'_, S::NodeId>>,
) -> Result<Option<(usize, usize, bool)>, LayoutError>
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
        had_floats = had_floats || layout_box.style.is_floated();
        if layout_box.kind == LayoutBoxKind::InlineContinuation
            && let Some(owner) = layout_box.owner
        {
            split_inline_sources.insert(owner);
        }
    }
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
    // Taffy's cache key does not include its shared block float context.
    let reuse_numeric_layout = !had_floats && no_floats;
    Ok(Some((
        retained_count,
        pruned_source_count,
        reuse_numeric_layout,
    )))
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
        // Empty positioned decorations have no text leaf after whitespace
        // normalization. Do not retain arbitrary anonymous wrappers.
        match run.children.as_slice() {
            [] if text.is_empty()
                && style.display() == LayoutDisplay::Block
                && style.is_absolute_positioned()
                && run.style.is_absolute_positioned() =>
            {
                Some((id, None))
            }
            &[child] if style.display() == LayoutDisplay::Inline && !text.trim().is_empty() => {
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
        let prune = prune
            && !restyled
            && retained
                .hints
                .as_ref()
                .is_some_and(|hints| (hints.updates)(node) != Some(LayoutSourceUpdate::Subtree));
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
        if old.element_semantics() != Some(semantics)
            || !can_refresh_style(style)
            || old.style.is_out_of_flow() != style.is_out_of_flow()
            || ((display != previous_display || has_eager_pseudos)
                && !(has_independent_child_stream(previous_display)
                    && has_independent_child_stream(display)))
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
