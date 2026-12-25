//! A style update is committed only after every affected box, text run and
//! (when needed) the replacement projection have been validated.
use super::*;
use crate::{
    LayoutBoxKind, LayoutElementCategory, LayoutNamespace, LayoutPseudo, LayoutStyleResolver,
    ResolvedLayoutElementStyles, ResolvedLayoutStyle,
};
use anyhow::{Context as _, bail, ensure};
use style::{
    invalidation::element::restyle_hints::RestyleHint, matching::StyleDifference,
    properties::ComputedValues, servo::restyle_damage::ServoRestyleDamage as Damage,
    servo_arc::Arc,
};

type SvgStyleChanges<N> = Vec<crate::LayoutSourceChange<N>>;

// These changes have a consumer in the paired snapshot. Keep them staged
// until the complete batch (including any placement edits) has succeeded.
struct ScreenChanges<N> {
    svg: Vec<(LayoutBoxId, SvgStyleChanges<N>)>,
    pointer_events: Vec<(LayoutBoxId, bool)>,
    clip_paths: Vec<(LayoutBoxId, Option<BoxClipPath>)>,
}

/// One element update for the current synchronous refresh. Animation
/// sampling computes the primary damage while resolving inheritance.
pub struct ScreenStyleUpdate<N> {
    source: N,
    styles: ResolvedLayoutElementStyles,
    sampled_damage: Option<Damage>,
    svg_changes: SvgStyleChanges<N>,
}

impl<N: Copy> ScreenStyleUpdate<N> {
    pub fn new(source: N, styles: ResolvedLayoutElementStyles) -> Self {
        Self {
            source,
            styles,
            sampled_damage: None,
            svg_changes: Vec::new(),
        }
    }

    /// Mark a branch inside this viewport for a fresh style sample.
    pub fn add_svg_change(&mut self, node: N) {
        self.svg_changes
            .push(crate::LayoutSourceChange::ElementStyle(node));
    }

    pub fn source(&self) -> N {
        self.source
    }
}

fn primary_styles<N: Copy>(
    styles: Vec<(N, Arc<ComputedValues>)>,
) -> impl Iterator<Item = ScreenStyleUpdate<N>> {
    styles.into_iter().map(|(node, style)| {
        ScreenStyleUpdate::new(
            node,
            ResolvedLayoutElementStyles::from_primary(ResolvedLayoutStyle::from_stylo(style)),
        )
    })
}

impl<N: Copy + Debug + Eq + Hash> RetainedLayoutWorld<N> {
    /// The last sampled style, which can differ from the after-change cascade.
    pub fn published_style(&self, source: N) -> Option<&ComputedValues> {
        let id = *self.world.source_mapping.get(&source)?;
        self.world.boxes[id]
            .style
            .stylo_computed_values()
            .map(AsRef::as_ref)
    }

    /// An SVG without a CSS viewport can still supply paint to other SVGs.
    pub fn has_svg_consumers(&self, root: N) -> bool {
        self.world.inline_svg_layouts.borrow().has_consumers(root)
    }

    /// Use the same comparison to find inheriting children now and to
    /// validate the principal box when committing the batch.
    pub fn sample_primary(
        &self,
        update: &mut ScreenStyleUpdate<N>,
        compare: impl FnOnce(&ComputedValues, &ComputedValues) -> StyleDifference,
    ) -> anyhow::Result<RestyleHint> {
        if update.styles.primary().display() == crate::LayoutDisplay::None {
            return Ok(RestyleHint::empty());
        }
        let old = self
            .published_style(update.source)
            .context("unmapped_sample")?;
        let new = update
            .styles
            .primary()
            .stylo_computed_values()
            .context("missing_style")?;
        let diff = compare(old, new);
        update.sampled_damage = Some(diff.damage);
        Ok(diff.child_restyle_hint(old, new, false))
    }

    /// Apply canonical repaint damage to principal boxes.
    pub fn update_repaint_styles(&mut self, styles: Vec<(N, Arc<ComputedValues>)>) -> bool {
        self.update_published_styles(
            primary_styles(styles),
            None,
            None,
            |_, _| Damage::REPAINT,
            |_, _, _| Ok(()),
        )
        .is_ok()
    }

    pub fn update_repaint_styles_with_resolver(
        &mut self,
        styles: Vec<(N, Arc<ComputedValues>)>,
        resolver: &mut dyn LayoutStyleResolver<N>,
    ) -> bool {
        self.update_published_styles(
            primary_styles(styles),
            Some(resolver),
            None,
            |_, _| Damage::REPAINT,
            |_, _, _| Ok(()),
        )
        .is_ok()
    }

    /// Refresh a paired publication from principal styles with known placement damage.
    pub fn refresh_screen_styles(
        &mut self,
        tree: &mut FrozenLayoutTree<N>,
        styles: Vec<(N, Arc<ComputedValues>)>,
        offset: impl Fn(N) -> LayoutPoint,
    ) -> bool {
        self.refresh_styles(
            tree,
            primary_styles(styles),
            None,
            |_, _| Damage::RECALCULATE_OVERFLOW,
            offset,
        )
        .is_ok()
    }

    pub fn project_screen_styles(
        &mut self,
        old: &FrozenLayoutTree<N>,
        styles: Vec<(N, Arc<ComputedValues>)>,
        scroll_offset: impl Fn(N) -> LayoutPoint,
    ) -> Option<FrozenLayoutTree<N>> {
        self.update_published_styles(
            primary_styles(styles),
            None,
            None,
            |_, _| Damage::RECALCULATE_OVERFLOW,
            |work, _, _| work.rebuild_projection(old, scroll_offset),
        )
        .ok()
    }

    /// Partition a batch of style edits while the retained world is owned
    /// by layout. Commit paint and placement inputs to that world only. The
    /// next projection must cover both these edits and the numeric roots.
    pub fn stage_independent_styles(
        &mut self,
        changes: &mut Vec<crate::LayoutSourceChange<N>>,
        local_damage: &std::collections::HashMap<N, Damage>,
        resolver: &mut dyn LayoutStyleResolver<N>,
        compare: impl Fn(&ComputedValues, &ComputedValues) -> Damage,
    ) -> Result<(), crate::LayoutError> {
        if changes.len() < 2 || !self.can_reuse_layout() {
            return Ok(());
        }
        let mut numeric = Vec::new();
        let mut projected = Vec::new();
        for &change in changes.iter() {
            if let crate::LayoutSourceChange::ElementStyle(node) = change
                && let Some(&damage) = local_damage.get(&node)
                && Damage::RECALCULATE_OVERFLOW.contains(damage)
                && let Some(id) = self.world.source_box(node)
                && self.world.boxes[id].element_semantics().is_some_and(|e| {
                    e.namespace == LayoutNamespace::Html
                        && e.category == LayoutElementCategory::Generic
                        && e.replaced.is_none()
                })
                && let Some(styles) = resolver.element_styles(node)?
            {
                let mut update = ScreenStyleUpdate::new(node, styles);
                update.sampled_damage = Some(damage);
                projected.push(update);
            } else {
                numeric.push(change);
            }
        }
        if numeric.is_empty() || projected.is_empty() {
            return Ok(());
        }
        let staged = self.update_published_styles(
            projected,
            Some(resolver),
            None,
            compare,
            |work, owners, _| {
                if let Some(results) = &mut work.world.layout_results {
                    for &id in owners {
                        results.invalidate(id);
                    }
                }
                // Render-only updates keep the existing fragment index.
                // A geometry change outside the numeric root needs a new one.
                if !owners.is_empty()
                    && let Some(output) = &mut work.output
                {
                    output.paint_metadata.index = None;
                }
                Ok(())
            },
        );
        if staged.is_ok() {
            *changes = numeric;
        }
        Ok(())
    }

    /// Compare sampled values to the last publication. Return true when the
    /// update also changed coordinates, clips, hit testing or paint order.
    pub fn refresh_styles(
        &mut self,
        tree: &mut FrozenLayoutTree<N>,
        styles: impl IntoIterator<Item = ScreenStyleUpdate<N>>,
        resolver: Option<&mut dyn LayoutStyleResolver<N>>,
        compare: impl Fn(&ComputedValues, &ComputedValues) -> Damage,
        scroll_offset: impl Fn(N) -> LayoutPoint,
    ) -> anyhow::Result<bool> {
        // A paint-only change needs no geometry. Only stage edits to
        // published box slots when the corresponding snapshot is present.
        let paired = tree.boxes.len() == self.world.len();
        let mut screen = ScreenChanges {
            svg: Vec::new(),
            pointer_events: Vec::new(),
            clip_paths: Vec::new(),
        };
        let projected = self.update_published_styles(
            styles,
            resolver,
            paired.then_some(&mut screen),
            compare,
            |work, owners, same_order| {
                if owners.is_empty() {
                    return Ok(false);
                }
                if !same_order
                    || work
                        .try_update_placement(tree, owners, &scroll_offset)
                        .is_none()
                {
                    *tree = work.rebuild_projection(tree, scroll_offset)?;
                }
                Ok(true)
            },
        )?;
        let hit_changed = !screen.pointer_events.is_empty() || !screen.clip_paths.is_empty();
        for (id, enabled) in screen.pointer_events {
            tree.boxes[self.world.output_id(id).index()]
                .geometry
                .set_hit_test_state(self.world.boxes[id].style.is_visible(), enabled);
        }
        for (id, clip_path) in screen.clip_paths {
            tree.boxes[self.world.output_id(id).index()].clip_path = clip_path;
        }
        // A successful batch keeps the measured CSS viewports. Paint, DOM
        // geometry and hit testing must all observe the same new SVG scene.
        let invalidated =
            tree.invalidate_svg_layouts(screen.svg.iter().map(|(id, _)| self.world.output_id(*id)));
        for (id, changes) in screen.svg {
            self.world
                .inline_svg_layouts
                .get_mut()
                .invalidate_nodes(id, changes.into());
        }
        Ok(projected || hit_changed || invalidated)
    }

    fn rebuild_projection(
        &mut self,
        old: &FrozenLayoutTree<N>,
        scroll_offset: impl Fn(N) -> LayoutPoint,
    ) -> anyhow::Result<FrozenLayoutTree<N>> {
        let world = &self.world;
        let viewport = self.viewport;
        ensure!(
            old.viewport == viewport && old.boxes.len() == world.boxes.len(),
            "projection"
        );
        let overflow = LayoutResults::new(world, viewport);
        let mut projection = OutputProjection::new(world, viewport);
        projection.build_boxes(&overflow, scroll_offset, |_| {});
        let mut scroll = projection
            .build_coordinate_spaces(false, true)
            .context("projection")?;
        if self.output.is_some()
            && let Some(scroll) = &mut scroll
        {
            projection.index_screen_output(scroll);
        }
        projection.build_fragments();
        projection.assign_clip_and_paint_order();
        let size = projection.document_content_size();
        let output = self.output.is_some().then(|| {
            (
                std::mem::take(&mut projection.paint_metadata),
                projection.diagnostics.clone(),
            )
        });
        // The child Document owns its layout. Preserve its binding only
        // while the same box supplies the same viewport and placement.
        let frames = old.embedded_frames().copied().collect();
        let mut tree = projection.into_frozen_tree(old.source_root(), size, frames, scroll);
        for frame in tree.embedded_frames() {
            let id = frame.parent_box();
            let owner = world.source_box(frame.source).context("frame_owner")?;
            ensure!(
                world.output_id(owner) == id
                    && old.box_geometry(id).context("old_frame")?.content_box
                        == tree.box_geometry(id).context("new_frame")?.content_box
                    && old.frame_placement(id).context("old_placement")?
                        == tree.frame_placement(id).context("new_placement")?,
                "frame_placement"
            );
        }
        let mut svg = old.published_svg_layouts.clone();
        for layout in svg.iter_mut().flat_map(|svg| &mut svg.layouts) {
            let viewport = &mut layout.viewport;
            viewport.geometry_projected = false;
            viewport.clips_overflow = !world.boxes[viewport.owner.index()]
                .style
                .overflow_is_visible_along_both_axes();
        }
        tree.install_svg_layouts(svg);
        tree.validate_retention_budget().context("projection")?;
        if let Some(results) = &mut self.world.layout_results {
            **results = overflow;
        }
        if let (Some(paint), Some((metadata, diagnostics))) = (&mut self.output, output) {
            paint.diagnostics = diagnostics;
            paint.paint_metadata = metadata;
        }
        Ok(tree)
    }

    fn update_published_styles<T>(
        &mut self,
        styles: impl IntoIterator<Item = ScreenStyleUpdate<N>>,
        mut resolver: Option<&mut dyn LayoutStyleResolver<N>>,
        mut screen: Option<&mut ScreenChanges<N>>,
        compare: impl Fn(&ComputedValues, &ComputedValues) -> Damage,
        project: impl FnOnce(&mut Self, &[LayoutBoxId], bool) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let world = &mut self.world;
        let mut replacements = HashMap::new();
        let mut pseudos = HashMap::new();
        let mut reproject = false;
        let mut check_damage = |id: LayoutBoxId, next: &ResolvedLayoutStyle, sampled: Option<_>| {
            let damage = match sampled {
                Some(damage) => damage,
                None => compare(
                    world.boxes[id]
                        .style
                        .stylo_computed_values()
                        .context("missing_previous_style")?,
                    next.stylo_computed_values()
                        .context("missing_current_style")?,
                ),
            };
            ensure!(
                Damage::RECALCULATE_OVERFLOW.contains(damage),
                "layout_style"
            );
            reproject |= !Damage::REPAINT.contains(damage);
            Ok(())
        };
        for update in styles {
            let source = update.source;
            let Some(&id) = world.source_mapping.get(&source) else {
                // A hidden sibling can share a selector or an inherited
                // animation with a visible element. It had and still has no
                // boxes. A flattened display:contents subtree is different.
                if update.styles.primary().display() == crate::LayoutDisplay::None
                    && !world.display_contents_mapping.contains_key(&source)
                {
                    continue;
                }
                bail!("unmapped_source");
            };
            let old = &world.boxes[id];
            let element = old
                .element_semantics
                .as_ref()
                .context("missing_semantics")?;
            if old.source != Some(source) {
                bail!("non_principal_box");
            }
            if element.replaced == Some(crate::LayoutReplacedKind::Svg) {
                ensure!(
                    world.inline_svg_layouts.borrow().can_refresh(id, source),
                    "svg_dependencies"
                );
                let mut changes = update.svg_changes;
                if changes.is_empty() {
                    changes.push(crate::LayoutSourceChange::ElementStyle(source));
                }
                screen
                    .as_mut()
                    .context("missing_svg_publication")?
                    .svg
                    .push((id, changes));
            } else if element.namespace != LayoutNamespace::Html {
                bail!("non_principal_box");
            }
            let (mut next, before, after) = update.styles.into_parts();
            // The same used-display and intrinsic sizing adjustments are applied
            // when the principal box is built (including buttons and inputs).
            next.apply_principal_box_semantics(element);
            if matches!(element.category, LayoutElementCategory::Table(_)) {
                next.retain_table_geometry(&old.style);
            }
            check_damage(id, &next, update.sampled_damage)?;
            // The details content box gets its style lazily, outside the
            // primary / before / after bundle. Re-sample it in the same
            // batch so inherited values and the collapsed size are checked
            // against the actual box before publishing either change.
            if update.sampled_damage.is_some() && element.is_html_element("details") {
                ensure!(!next.display().is_list_item(), "lazy_marker");
                let content = resolver
                    .as_deref_mut()
                    .and_then(|resolver| resolver.details_slots(source))
                    .context("missing_details_content")?
                    .content
                    .into_style();
                pseudos.insert((source, LayoutPseudo::DetailsContent), content);
            }
            replacements.insert(id, next);
            for (pseudo, style) in [(LayoutPseudo::Before, before), (LayoutPseudo::After, after)] {
                if let Some(style) = style {
                    let style = style.into_style();
                    if style.display() != crate::LayoutDisplay::None
                        && style.has_explicit_generated_content()
                    {
                        pseudos.insert((source, pseudo), style);
                    }
                }
            }
        }

        if replacements.is_empty() {
            return project(self, &[], true);
        }

        let dependencies = self
            .repaint_dependencies
            .get_or_insert_with(|| RepaintDependencies::new(world));
        // Pair generated boxes through the same owner index used by text
        // and anonymous boxes, even when storage order changes after edits.
        if !pseudos.is_empty() {
            let mut generated = Vec::with_capacity(pseudos.len());
            for &id in replacements.keys() {
                for child in dependencies.dependents(id) {
                    let item = &world.boxes[child];
                    if item.kind != LayoutBoxKind::Text
                        && let (Some(owner), Some(pseudo)) = (item.owner, item.pseudo)
                        && let Some(next) = pseudos.remove(&(owner, pseudo))
                    {
                        check_damage(child, &next, None)?;
                        generated.push((child, next));
                    }
                }
            }
            ensure!(pseudos.is_empty(), "new_pseudo_box");
            replacements.extend(generated);
        }

        let mut anonymous = Vec::new();
        for (&id, next) in &replacements {
            let old = &world.boxes[id];
            for &child in &old.children {
                let item = &world.boxes[child];
                if matches!(
                    item.kind,
                    LayoutBoxKind::AnonymousFlexItem | LayoutBoxKind::AnonymousGridItem
                ) || matches!(
                    item.anonymous_reason,
                    Some(
                        LayoutAnonymousReason::MixedFlowInlineRun
                            | LayoutAnonymousReason::FormControlContent
                    )
                ) {
                    let owner = old.source.or(old.owner).context("anonymous_owner")?;
                    let style = resolver
                        .as_deref_mut()
                        .context("anonymous_resolver")?
                        .anonymous_style(
                            crate::LayoutAnonymousStyleContext::new(owner, next),
                            crate::LayoutDisplay::Block,
                        )
                        .context("anonymous_style")?;
                    check_damage(child, &style, None)?;
                    anonymous.push((child, style));
                }
            }
        }
        replacements.extend(anonymous);
        let role = |world: &LayoutWorld<N>, id: LayoutBoxId| {
            (
                crate::stacking::role(world, id),
                world.boxes[id].style.order(),
            )
        };
        let mut rebuild_inline_order = false;
        let mut stage_hit = |id: LayoutBoxId, style: &ResolvedLayoutStyle| -> anyhow::Result<()> {
            let old = &world.boxes[id];
            let visibility = style.is_visible() != old.style.is_visible();
            if visibility || style.accepts_pointer_events() != old.style.accepts_pointer_events() {
                screen
                    .as_mut()
                    .context("missing_hit_publication")?
                    .pointer_events
                    .push((id, style.accepts_pointer_events()));
            }
            if visibility {
                // InlineOrder can split a paragraph into individual paint
                // events for visible runs, even though shaping is unchanged.
                let has_objects = |owner: LayoutBoxId| {
                    world.boxes[owner]
                        .inline_layout
                        .as_ref()
                        .is_some_and(|context| !context.objects.is_empty())
                };
                rebuild_inline_order |=
                    has_objects(id) || old.inline_context_owner.is_some_and(has_objects);
            }

            let clip_path = BoxClipPath::for_box(old, style);
            if clip_path != BoxClipPath::for_box(old, &old.style) {
                screen
                    .as_mut()
                    .context("missing_hit_publication")?
                    .clip_paths
                    .push((id, clip_path));
            }
            Ok(())
        };
        for (&id, next) in &replacements {
            let old = &world.boxes[id];
            ensure!(old.style.can_project_style_with(next), "box_inputs");
            stage_hit(id, next)?;
            // The winning border colors live in the collapsed table grid.
            if old.collapsed_table_border_part
                && (old.style.border_colors() != next.border_colors()
                    || old.style.border_styles() != next.border_styles())
            {
                bail!("collapsed_border");
            }
            let containing_role = |style: &crate::ResolvedLayoutStyle| {
                let root = world.is_document_element(id);
                let css_box = old.is_css_box();
                let eligible = old.is_eligible_for_paint_or_layout_containment();
                (
                    style.establishes_positioned_containing_block(root, css_box, eligible),
                    style.establishes_fixed_containing_block(root, css_box, eligible),
                )
            };
            // A transform or filter can establish a containing block.
            // Only positioned descendants consume its new constraints.
            if containing_role(&old.style) != containing_role(next)
                && (!reproject
                    || world.is_document_element(id)
                    || world
                        .boxes_in_subtree_order(&id)
                        .skip(1)
                        .any(|(_, child, _)| child.style.is_out_of_flow()))
            {
                bail!("containing_block");
            }
        }
        let mut brush_updates = Vec::new();
        let mut text_styles = Vec::new();
        for id in dependencies.affected(replacements.keys().copied()) {
            let layout_box = &world.boxes[id];
            if layout_box.kind == LayoutBoxKind::Text
                && let Some(parent) = layout_box.structural_parent
                && let Some(style) = replacements.get(&parent)
            {
                let next = ResolvedLayoutStyle::text_leaf_from(style);
                stage_hit(id, &next)?;
                text_styles.push((id, next));
            }
            if layout_box.source.is_none()
                && layout_box.kind != LayoutBoxKind::Text
                && !replacements.contains_key(&id)
                && layout_box
                    .owner
                    .and_then(|node| world.source_mapping.get(&node))
                    .is_some_and(|owner| replacements.contains_key(owner))
            {
                bail!("derived_box");
            }
            if let Some(inline) = &layout_box.inline_layout
                && let Some(update) = inline.prepare_repaint(&replacements, &layout_box.style)?
            {
                brush_updates.push((id, update));
            }
        }
        // Preserve the local placement path for mixed paint and geometry
        // updates. Check all changed owners together, including pseudos.
        reproject |= rebuild_inline_order;
        let owners: Vec<_> = if reproject {
            replacements.keys().copied().collect()
        } else {
            Vec::new()
        };
        let before: Vec<_> = owners.iter().map(|&id| role(world, id)).collect();
        for (&id, replacement) in &mut replacements {
            std::mem::swap(&mut world.boxes[id].style, replacement);
        }
        // Split runs and selection highlights read their text source's
        // visibility while the new paint order is being built.
        for (id, replacement) in &mut text_styles {
            std::mem::swap(&mut world.boxes[*id].style, replacement);
        }
        let same_order = !rebuild_inline_order
            && owners
                .iter()
                .zip(before)
                .all(|(&id, old)| role(world, id) == old);
        let result = match project(self, &owners, same_order) {
            Ok(result) => result,
            Err(error) => {
                for (id, original) in replacements.into_iter().chain(text_styles) {
                    self.world.boxes[id].style = original;
                }
                return Err(error);
            }
        };
        let world = &mut self.world;
        for (id, _previous) in replacements {
            // These styles passed the numeric input checks above. Retain
            // the boundary constraints across paint and placement updates
            // so an animation tick cannot force the next edit up the tree.
            world.clear_measurement_caches(id);
            if !reproject && let Some(results) = &mut world.layout_results {
                results.invalidate(id);
            }
            if let Some(numeric) = &mut world.inline_numeric_reuse {
                numeric.discard_owner(id);
            }
        }
        for (id, update) in brush_updates {
            let item = &mut world.boxes[id];
            item.inline_layout
                .as_mut()
                .expect("validated inline context")
                .apply_repaint(update, &item.style);
        }
        Ok(result)
    }
}
