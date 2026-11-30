use super::*;
use crate::{LayoutNamespace, LayoutSourceUpdate, LayoutSourceUpdates};

#[cfg(test)]
mod tests;

fn can_refresh_style(style: &ResolvedLayoutStyle) -> bool {
    style.uses_horizontal_writing_mode()
        && !style.is_out_of_flow()
        && !style.is_floated()
        && style
            .stylo_computed_values()
            .is_none_or(|values| !values.clone_container_type().is_size_container_type())
}

/// Reusable boxes can be refreshed without reconstructing their own principal
/// box. Their child streams may still need to be normalized again.
pub(super) fn can_refresh_box<N>(layout_box: &crate::LayoutBox<N>) -> bool {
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
        element.namespace == LayoutNamespace::Html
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
        && !matches!(
            root.style.display(),
            LayoutDisplay::None | LayoutDisplay::Contents
        )
        && can_refresh_box(root)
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
    if root_box.source != Some(root_source)
        || source.flat_parent(root_source).is_some()
        || source.node_kind(root_source) != LayoutSourceKind::Element
        || source.root_is_document_element() != world.root_is_document_element
        || source.quirks_mode() != world.quirks_mode
        || source.disables_viewport_user_scrolling()
            != world.viewport_scroll_policy.disables_user_scrolling()
        || !can_retain_root(world)
    {
        return Ok(None);
    }

    let mut builder = BoxBuilder::new(source, styles);
    builder.source_root = Some(root_source);
    builder.root_is_html = root_box
        .element_semantics()
        .is_some_and(|element| element.is_html_element("html"));
    let (semantics, styles) = builder.resolve_element_input(root_source, Some(root_box))?;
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

    let original_count = world.boxes.len();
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
    let previous_contents = std::mem::take(&mut world.display_contents_mapping);
    let mut retained = RetainedBoxes {
        sources: std::mem::take(&mut world.source_mapping),
        css_image_sources: world
            .css_image_references
            .drain(..)
            .map(|reference| reference.source)
            .collect(),
        split_inline_sources,
        rebuilt_in_place: HashSet::new(),
        pruned_sources: false,
        unvisited_boxes: (hints.is_some() && !previous_contents.is_empty())
            .then(|| vec![false; original_count]),
        hints,
    };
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
    let mut retained = builder.retained.take().expect("retained update");
    let order = world.preorder()?;
    let pruned_source_count = if retained.pruned_sources {
        restore_pruned_sources(
            world,
            &order,
            retained.unvisited_boxes.take(),
            previous_contents,
            &builder.seen_sources,
        )
    } else {
        0
    };
    // The reused root still needs the policy derived from the current body.
    builder.finalize_viewport_scroll_policy(world);
    world.css_image_references = builder.css_image_references;
    let current_body = world.viewport_scroll_policy.defining_body();
    if original_body != current_body {
        for body in original_body.into_iter().chain(current_body) {
            world.clear_layout_caches(body);
        }
    }

    // Taffy's cache key does not include its shared block float context.
    // Preserve box construction work even when that context forces a cold
    // numeric pass.
    let retained_count = order
        .iter()
        .filter(|id| {
            world.boxes.index_of(*id) < original_count && !retained.rebuilt_in_place.contains(id)
        })
        .count();
    world.compact_for_reuse(order);
    let reuse_numeric_layout = !had_floats
        && !world
            .boxes
            .values()
            .any(|layout_box| layout_box.style.is_floated());
    Ok(Some((
        retained_count,
        pruned_source_count,
        reuse_numeric_layout,
    )))
}

fn restore_pruned_sources<N: Copy + std::fmt::Debug + Eq + std::hash::Hash>(
    world: &mut LayoutWorld<N>,
    order: &[LayoutBoxId],
    mut unvisited_boxes: Option<Vec<bool>>,
    mut previous_contents: HashMap<N, Vec<LayoutBoxId>>,
    seen_sources: &HashMap<N, N>,
) -> usize {
    let already_mapped = world.source_mapping.len();
    if let Some(unvisited) = &mut unvisited_boxes {
        unvisited.resize(world.boxes.len(), false);
    }
    // Recreate the live source index during the existing dense box pass.
    // Clean branches never return to the DOM or style resolver.
    for &id in order {
        let layout_box = &world.boxes[id];
        if let Some(unvisited) = &mut unvisited_boxes
            && let Some(parent) = layout_box.parent
            && unvisited[world.boxes.index_of(parent)]
        {
            unvisited[world.boxes.index_of(id)] = true;
        }
        if let Some(node) = layout_box.source {
            world.map_source(node, id);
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
    world.source_mapping.len() - already_mapped
}

impl<S, R> BoxBuilder<'_, S, R>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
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
        let prune = prune
            && !restyled
            && retained
                .hints
                .as_ref()
                .is_some_and(|hints| (hints.updates)(node) != Some(LayoutSourceUpdate::Subtree));
        let layout_box = &mut world.boxes[id];
        layout_box.source_label = self.source.label(node);
        layout_box.scroll_offset = self.sample_scroll_offset(node, &layout_box.style);
        if !restyled && retained.css_image_sources.contains(&node) {
            self.collect_css_images(node, &layout_box.style);
        }
        let element = layout_box
            .element_semantics
            .as_ref()
            .expect("a refreshed element has source semantics");
        self.record_viewport_body_candidate(node, element, &layout_box.style);
        if element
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
        if restyled || children.reattach || children.boxes != world.boxes[id].children {
            let old_children = std::mem::take(&mut world.boxes[id].children);
            let style = world.boxes[id].style.clone();
            let was_ifc = world.boxes[id].inline_formatting_context;
            let roots =
                self.attach_children(world, id, node, &style, children.boxes, id != world.root)?;
            let structure_changed =
                roots.as_slice() != [id] || world.boxes[id].children != old_children;
            if structure_changed || world.boxes[id].inline_formatting_context != was_ifc {
                world.numeric_tree = None;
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
