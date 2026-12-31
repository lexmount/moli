//! Refresh a settled style batch without reconstructing source ownership.
//! The general builder still owns native changes, including child lists,
//! generated boxes, and any edit that can change a formatting stream.

use super::*;

// A clean formatting context can keep its existing child stream. Only
// ordinary block paths are eligible to receive edits below.
pub(crate) fn supports_block_refresh<N>(item: &crate::LayoutBox<N>) -> bool {
    matches!(
        (item.kind, item.style.display()),
        (LayoutBoxKind::PrincipalBlock, LayoutDisplay::Block)
            | (LayoutBoxKind::PrincipalFlowRoot, LayoutDisplay::FlowRoot)
            | (LayoutBoxKind::PrincipalFlex, LayoutDisplay::Flex)
            | (LayoutBoxKind::PrincipalGrid, LayoutDisplay::Grid)
    ) && !item.style.has_deferred_grid_template_mode()
        && item.source.is_some()
        && item.pseudo.is_none()
        && !item.inline_formatting_context
        && item.inline_context_owner.is_none()
        && item.inline_layout.is_none()
        && item.text_selection.is_none()
        && item.replaced_image.is_none()
        && !item.style.is_in_top_layer()
        && !item.style.is_out_of_flow()
        && item.element_semantics().is_some_and(|e| {
            e.namespace == LayoutNamespace::Html
                && e.replaced.is_none()
                && e.category == LayoutElementCategory::Generic
        })
        && can_refresh_box(item)
}

pub(crate) fn refresh_block_styles<S, R>(
    source: &S,
    styles: &mut R,
    world: &mut LayoutWorld<S::NodeId>,
    changes: Option<&[LayoutSourceChange<S::NodeId>]>,
    updates: Option<&LayoutSourceUpdates<'_, S::NodeId>>,
) -> Result<Option<(usize, usize, DocumentLayoutMode)>, LayoutError>
where
    S: LayoutSource,
    R: LayoutStyleResolver<S::NodeId>,
{
    let (Some(changes), Some(updates)) = (changes, updates) else {
        return Ok(None);
    };
    if !world.can_refresh_block_paths
        || changes.is_empty()
        || changes.len() >= world.len().div_ceil(2)
        || !world
            .numeric_tree
            .as_ref()
            .is_some_and(|tree| tree.covers(world.len()))
        || !layout_root_matches_source(source, world)
    {
        return Ok(None);
    }
    // Node means the cascade already included every affected descendant.
    // A synthetic style update without that guarantee is a Subtree.
    let mut targets = HashSet::new();
    for &change in changes {
        let LayoutSourceChange::ElementStyle(node) = change else {
            return Ok(None);
        };
        if updates(node) != Some(LayoutSourceUpdate::Node) {
            return Ok(None);
        }
        targets.insert(node);
    }
    let mut paths = HashSet::new();
    let mut replacements = Vec::new();
    let mut builder = BoxBuilder::new(source, styles);
    for &node in &targets {
        let Some(id) = world.source_box(node) else {
            return Ok(None);
        };
        let old = &world.boxes[id];
        // Both can change viewport propagation even with stable box roles.
        if id == world.root
            || old
                .element_semantics()
                .is_some_and(|e| e.is_html_element("body"))
        {
            return Ok(None);
        }
        let mut owner = id;
        while paths.insert(owner) {
            let item = &world.boxes[owner];
            // A change to a container or one of its items may need item
            // style normalization or reordering. Leave it to the builder.
            if item.kind != LayoutBoxKind::PrincipalBlock {
                return Ok(None);
            }
            let Some(source_id) = item.source else {
                return Ok(None);
            };
            if !targets.contains(&source_id)
                && !matches!(
                    updates(source_id),
                    None | Some(LayoutSourceUpdate::Descendants)
                )
            {
                return Ok(None);
            }
            if owner == world.root {
                break;
            }
            let Some(parent) = item.layout_parent else {
                return Ok(None);
            };
            if item.parent != Some(parent)
                || item.structural_parent != Some(parent)
                || source.flat_parent(source_id) != world.boxes[parent].source
            {
                return Ok(None);
            }
            owner = parent;
        }
        let (semantics, style) = builder.resolve_element_input(node, Some(old), None)?;
        let styles = match style {
            LayoutElementStyleUpdate::Unchanged => continue,
            LayoutElementStyleUpdate::Resolved(Some(styles)) => styles,
            LayoutElementStyleUpdate::Resolved(None) => return Ok(None),
        };
        let (mut style, before, after) = styles.into_parts();
        if before.is_some() || after.is_some() || old.element_semantics() != Some(&semantics) {
            return Ok(None);
        }
        style.apply_principal_box_semantics(&semantics);
        let replacement =
            builder.principal_box(node, source.label(node), semantics, old.kind, style, None);
        if !supports_block_refresh(&replacement)
            || !builder.css_image_references.is_empty()
            || !crate::taffy_tree::same_numeric_box_role(old, &replacement, false)
        {
            return Ok(None);
        }
        replacements.push((id, replacement));
    }

    // Validate the entire batch first. A rejected attempt must leave both
    // the old source index and the styles used by the normal builder intact.
    let retained = world.len() - replacements.len();
    let pruned = world.source_mapping.len() - paths.len();
    if moli_trace::cpu_profile_enabled() {
        tracing::info!(target: "moli_cpu_profile", stage = "layout_retained_scan",
            boxes_visited = paths.len(), restyled = replacements.len());
    }
    let mut invalidated = Vec::with_capacity(replacements.len());
    if !replacements.is_empty() {
        for (id, replacement) in replacements {
            paths.remove(&id);
            world.replace_retained_box(id, replacement);
            invalidated.push(id);
        }
        for ancestor in paths {
            world.clear_layout_caches(ancestor);
        }
    }
    Ok(Some((
        retained,
        pruned,
        DocumentLayoutMode::Retained { invalidated },
    )))
}
