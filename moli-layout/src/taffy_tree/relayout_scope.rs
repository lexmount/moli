//! A subtree can replay its accepted input when its outside constraints are
//! still valid, its layout dependencies are closed, and its output to the
//! parent remains stable. Publication updates the shared derived data.

use std::collections::{HashMap, HashSet};
use std::{fmt::Debug, hash::Hash, time::Instant};

use taffy::{
    AlignItemsKeyword, CoreStyle, ExpandedDimension, Layout, LayoutInput, LayoutOutput,
    LayoutPartialTree, OofCandidate, OofItemStyle, OofPositioningArea, Point, SizingMode,
    SizingPurpose, round_layout_with_origin,
};

use crate::{
    DocumentLayoutServices, LayoutBox, LayoutBoxId, LayoutBoxKind, LayoutElementCategory,
    LayoutError, LayoutNamespace, LayoutReplacedKind, LayoutSize, LayoutSource, LayoutSourceChange,
    LayoutStyleResolver, LayoutViewport, LayoutWorld, RetainedLayoutWorld, build_layout_world,
    builder::BoxParticipation, overflow::OverflowProjection, style::LayoutOverflowMode,
    world::LayoutBoxes,
};

use super::{
    DocumentLayoutMode, NumericTree, PositionedStaticSource, StaticPositionInputs,
    apply_static_position, finish_inline_positioned_layout, original_parent_uses_block_layout,
    prepare_world_layout, rebuild_numeric_tree,
};
use crate::LAYOUT_SUBPIXELS_PER_CSS_PIXEL;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoundaryKind {
    IndependentPositioned,
    FixedSizeInFlow,
}

#[derive(Clone, Debug)]
pub(crate) struct BoundarySnapshot<N> {
    kind: BoundaryKind,
    // Filled when this layout is published. This is the flat-tree parent,
    // including transparent wrappers that do not have a box of their own.
    pub(crate) source_parent: Option<N>,
    inputs: LayoutInput,
    output: LayoutOutput,
}

#[derive(Debug)]
pub(crate) struct BoundarySnapshots<N> {
    measurements: HashMap<LayoutBoxId, BoundarySnapshot<N>>,
    positioning: HashMap<Option<LayoutBoxId>, PositioningInputs>,
}

#[derive(Debug)]
struct PositioningInputs {
    area: OofPositioningArea,
    candidates: HashMap<LayoutBoxId, PositionedReplay>,
}

#[derive(Clone, Copy, Debug)]
struct PositionedReplay {
    candidate: OofCandidate,
    block_static_position: Option<StaticPositionInputs>,
}

impl<N> Default for BoundarySnapshots<N> {
    fn default() -> Self {
        Self {
            measurements: HashMap::new(),
            positioning: HashMap::new(),
        }
    }
}

impl<N: Copy + Debug + Eq + Hash> BoundarySnapshots<N> {
    pub(crate) fn is_empty(&self) -> bool {
        self.measurements.is_empty()
    }

    pub(crate) fn get(&self, id: LayoutBoxId) -> Option<&BoundarySnapshot<N>> {
        self.measurements.get(&id)
    }

    pub(crate) fn remove(&mut self, id: LayoutBoxId) {
        self.measurements.remove(&id);
        self.positioning.remove(&Some(id));
    }

    pub(crate) fn clear(&mut self) {
        self.measurements.clear();
        self.positioning.clear();
    }

    pub(crate) fn retain(&mut self, live: impl Fn(LayoutBoxId) -> bool) {
        self.measurements.retain(|&id, _| live(id));
        self.positioning.retain(|owner, positioning| {
            positioning.candidates.retain(|&id, _| live(id));
            owner.is_none_or(&live) && !positioning.candidates.is_empty()
        });
    }

    pub(super) fn observe_positioning(
        &mut self,
        owner: Option<LayoutBoxId>,
        output: &LayoutOutput,
    ) {
        let inputs = output.oof_positioning_area.and_then(|area| {
            let candidates: HashMap<_, _> = output
                .oof_candidates
                .as_slice()
                .iter()
                .filter(|candidate| candidate.position == taffy::Position::Absolute)
                .map(|&candidate| {
                    (
                        LayoutBoxId::from_taffy(candidate.node),
                        PositionedReplay {
                            candidate,
                            block_static_position: None,
                        },
                    )
                })
                .collect();
            (!candidates.is_empty()).then_some(PositioningInputs { area, candidates })
        });
        if let Some(inputs) = inputs {
            self.positioning.insert(owner, inputs);
        } else {
            self.positioning.remove(&owner);
        }
    }

    pub(super) fn observe_block_static_position(
        &mut self,
        owner: Option<LayoutBoxId>,
        child: LayoutBoxId,
        position: StaticPositionInputs,
    ) {
        if let Some(replay) = self
            .positioning
            .get_mut(&owner)
            .and_then(|positioning| positioning.candidates.get_mut(&child))
        {
            replay.block_static_position = Some(position);
        }
    }

    pub(crate) fn accept(
        &mut self,
        source: &impl LayoutSource<NodeId = N>,
        boxes: &LayoutBoxes<N>,
    ) {
        self.measurements.retain(|&id, snapshot| {
            let Some(parent) = boxes[id].source.and_then(|node| source.flat_parent(node)) else {
                return false;
            };
            if snapshot
                .source_parent
                .is_some_and(|previous| previous != parent)
            {
                return false;
            }
            snapshot.source_parent = Some(parent);
            true
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RelayoutRejection {
    ExternalInputsChanged,
    OpenDependencies,
    UnsupportedMember,
    DocumentHasTable,
    DocumentHasFrame,
    IncompatibleStructure,
    OuterLayoutChanged,
}

impl RelayoutRejection {
    pub(crate) fn trace(self, phase: &'static str, retained_outside: Option<bool>) {
        if moli_trace::cpu_profile_enabled() {
            tracing::info!(target: "moli_cpu_profile", stage = "layout_subtree_rejected",
                phase, reason = ?self, retained_outside);
        }
    }
}

pub(crate) enum ScopeAttempt {
    Applied {
        overflow: OverflowProjection,
        graph_rebuilt: bool,
    },
    RetryDocument(DocumentLayoutMode),
}

impl ScopeAttempt {
    fn retry_document(reason: RelayoutRejection, mode: DocumentLayoutMode) -> Self {
        reason.trace(
            "numeric",
            Some(matches!(mode, DocumentLayoutMode::Retained { .. })),
        );
        Self::RetryDocument(mode)
    }

    fn retry_fresh(reason: RelayoutRejection) -> Self {
        Self::retry_document(reason, DocumentLayoutMode::Fresh)
    }
}

type PlaceholderLayouts = HashMap<(LayoutBoxId, LayoutBoxId), (Layout, Layout)>;

#[derive(Debug)]
pub(crate) struct RelayoutScope<N> {
    pub(crate) root: LayoutBoxId,
    pub(crate) members: HashSet<LayoutBoxId>,
    snapshot: BoundarySnapshot<N>,
    parent: Option<LayoutBoxId>,
    containing_block: Option<LayoutBoxId>,
    placeholders: PlaceholderLayouts,
}

#[inline]
fn boundary_candidate<N>(item: &LayoutBox<N>) -> Option<BoundaryKind> {
    match item.kind {
        LayoutBoxKind::PrincipalBlock
        | LayoutBoxKind::PrincipalFlowRoot
        | LayoutBoxKind::PrincipalFlex
            if item.style.is_absolute_positioned() =>
        {
            Some(BoundaryKind::IndependentPositioned)
        }
        LayoutBoxKind::PrincipalBlock
            if item
                .style
                .overflow_modes()
                .contains(&LayoutOverflowMode::Hidden) =>
        {
            Some(BoundaryKind::FixedSizeInFlow)
        }
        LayoutBoxKind::PrincipalFlowRoot
        | LayoutBoxKind::PrincipalFlex
        | LayoutBoxKind::PrincipalGrid => Some(BoundaryKind::FixedSizeInFlow),
        _ => None,
    }
}

fn boundary_kind<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    id: LayoutBoxId,
) -> Option<BoundaryKind> {
    let kind = boundary_candidate(&world.boxes[id])?;
    kind.accepts_box(world, id).then_some(kind)
}

impl BoundaryKind {
    fn accepts_box<N: Copy + Debug + Eq + Hash>(
        self,
        world: &LayoutWorld<N>,
        id: LayoutBoxId,
    ) -> bool {
        let item = &world.boxes[id];
        if id == world.root
            || item.source.is_none()
            || !item.style.uses_horizontal_writing_mode()
            || item.style.has_deferred_intrinsic_sizing()
            || !has_boundary_semantics(item)
        {
            return false;
        }
        match self {
            Self::IndependentPositioned => {
                !item.style.has_auto_inset_axis() && has_independent_size(&item.style.numeric())
            }
            Self::FixedSizeInFlow => {
                matches!(
                    item.style.numeric().position(),
                    taffy::Position::Static | taffy::Position::Relative
                ) && !item.style.is_floated()
                    && !world.is_viewport_defining_body(id)
                    // Auto and scroll roots use the retained document path, which
                    // can keep paragraph results when the child list changes.
                    && item
                        .style
                        .overflow_modes()
                        .into_iter()
                        .all(|mode| !mode.allows_user_scroll())
                    && item.inline_context_owner.is_none()
                    && item.parent == item.structural_parent
                    && item.parent == item.layout_parent
                    && item.layout_parent.is_some_and(|parent| {
                        world.boxes[parent].style.uses_horizontal_writing_mode()
                            && original_parent_uses_block_layout(world, parent)
                    })
                    && has_fixed_size(&item.style.numeric())
            }
        }
    }
}

fn has_boundary_semantics<N>(item: &LayoutBox<N>) -> bool {
    item.element_semantics().is_some_and(|element| {
        element.namespace == LayoutNamespace::Html
            && element.replaced.is_none()
            && element.category == LayoutElementCategory::Generic
            && matches!(
                BoxParticipation::classify(element, &item.style),
                BoxParticipation::Principal
            )
    })
}

fn has_fixed_size(style: &impl CoreStyle) -> bool {
    let size = style.size();
    let min_size = style.min_size();
    let max_size = style.max_size();
    [size.width, size.height].into_iter().all(
        |dimension| matches!(dimension.expand(), ExpandedDimension::Length(px) if px.is_finite()),
    ) && [
        min_size.width.into(),
        min_size.height.into(),
        max_size.width.into(),
        max_size.height.into(),
    ]
    .into_iter()
    .all(|dimension: taffy::Dimension| {
        matches!(dimension.expand(), ExpandedDimension::Auto)
            || matches!(dimension.expand(), ExpandedDimension::Length(px) if px.is_finite())
    })
}

fn has_independent_size(style: &impl OofItemStyle) -> bool {
    // Final layout inputs contain a width even when the parent's absolute
    // layout resolved it through a fit-content probe. Admit only sizes the
    // containing block could resolve before measuring this box's children.
    let size = style.size();
    let min_size = style.min_size();
    let max_size = style.max_size();
    if [
        size.width,
        size.height,
        min_size.width.into(),
        min_size.height.into(),
        max_size.width.into(),
        max_size.height.into(),
    ]
    .into_iter()
    .any(taffy::Dimension::is_sizing_keyword)
    {
        return false;
    }

    let stretch = [style.align_self(), style.justify_self()]
        .into_iter()
        .flatten()
        .all(|align| {
            matches!(
                align.keyword,
                AlignItemsKeyword::Normal | AlignItemsKeyword::Stretch
            )
        });

    let inset = style.inset();
    (!size.width.is_auto() || (stretch && !inset.left.is_auto() && !inset.right.is_auto()))
        && (!size.height.is_auto() || (stretch && !inset.top.is_auto() && !inset.bottom.is_auto()))
}

pub(crate) fn validate_scope_member<N>(layout_box: &LayoutBox<N>) -> Result<(), RelayoutRejection> {
    let style = &layout_box.style;
    if !style.uses_horizontal_writing_mode()
        || style.is_floated()
        || style.display().is_list_item()
        || style.is_fixed_positioned()
        || layout_box.kind.is_internal_table_box()
        || crate::table::is_table_root(layout_box.kind)
        || layout_box.kind == LayoutBoxKind::TableCaption
        || (style.display().is_grid_container() && style.has_deferred_grid_template_mode())
        || style
            .stylo_computed_values()
            .is_some_and(|values| values.clone_container_type().is_size_container_type())
        || layout_box.element_semantics().is_some_and(|element| {
            matches!(
                element.category,
                LayoutElementCategory::FormControl(_) | LayoutElementCategory::List(_)
            ) || element
                .replaced
                .is_some_and(|kind| kind != LayoutReplacedKind::Svg)
        })
    {
        return Err(RelayoutRejection::UnsupportedMember);
    }
    Ok(())
}

pub(crate) fn scope_members<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    root: LayoutBoxId,
) -> HashSet<LayoutBoxId> {
    let mut members = HashSet::new();
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        if members.insert(id) {
            pending.extend(world.boxes[id].children.iter().copied());
        }
    }
    members
}

pub(crate) fn source_contributions_are_within<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    source: N,
    members: &HashSet<LayoutBoxId>,
) -> bool {
    world
        .source_box(source)
        .is_none_or(|id| members.contains(&id))
        && world
            .display_contents_mapping
            .get(&source)
            .is_none_or(|ids| ids.iter().all(|id| members.contains(id)))
}

fn validate_numeric_dependencies<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    root: LayoutBoxId,
    members: &HashSet<LayoutBoxId>,
) -> Result<(), RelayoutRejection> {
    for &id in members {
        let item = &world.boxes[id];
        if item
            .layout_children
            .iter()
            .any(|child| !members.contains(child))
            || (id != root
                && (item
                    .layout_parent
                    .is_none_or(|parent| !members.contains(&parent))
                    || item
                        .structural_parent
                        .is_some_and(|parent| !members.contains(&parent))
                    || item
                        .inline_context_owner
                        .is_some_and(|owner| !members.contains(&owner))
                    || (item.style.is_out_of_flow()
                        && item
                            .positioned_containing_block
                            .is_none_or(|cb| !members.contains(&cb)))))
        {
            return Err(RelayoutRejection::OpenDependencies);
        }
        // The root's placement is supplied by the caller. A direct positioned
        // Grid child gets its anchor and track positions from the local Grid.
        if id != root
            && item.style.is_out_of_flow()
            && item.style.has_auto_inset_axis()
            && !item.parent.is_some_and(|parent| {
                item.positioned_containing_block == Some(parent)
                    && item.layout_parent == Some(parent)
                    && item.inline_context_owner.is_none()
                    && world.boxes[parent].style.display().is_grid_container()
            })
        {
            return Err(RelayoutRejection::UnsupportedMember);
        }
    }
    Ok(())
}

impl<N: Copy + Debug + Eq + Hash> RetainedLayoutWorld<N> {
    pub fn can_measure_subtree_offset_size(&self, source: N) -> bool {
        self.offset_size_candidate(source).is_some()
    }

    fn offset_size_candidate(
        &self,
        source: N,
    ) -> Option<(LayoutBoxId, OofPositioningArea, PositionedReplay)> {
        let accepted = &self.world;
        let id = accepted.source_box(source)?;
        let old = &accepted.boxes[id];
        let owner = old.positioned_containing_block;
        let positioning = accepted
            .relayout_boundaries
            .as_ref()?
            .positioning
            .get(&owner)?;
        let replay = *positioning.candidates.get(&id)?;
        (is_positioned_size_boundary(old)
            && id != accepted.root
            && !accepted.is_viewport_defining_body(id)
            && old.layout_parent == owner
            && owner.is_none_or(|owner| {
                let containing_box = &accepted.boxes[owner];
                owner != accepted.root
                    && !accepted.is_viewport_defining_body(owner)
                    && !containing_box.inline_flattened
                    && !containing_box.inline_formatting_context
                    && !containing_box.is_replaced()
                    && !containing_box.style.display().is_grid_container()
                    && containing_box
                        .style
                        .overflow_modes()
                        .into_iter()
                        .all(|mode| !mode.allows_user_scroll())
                    && validate_scope_member(containing_box).is_ok()
            })
            && old.inline_context_owner.is_none()
            && old.parent.is_some_and(|parent| {
                accepted.boxes[parent].style.uses_horizontal_writing_mode()
                    && original_parent_uses_block_layout(accepted, parent)
            }))
        .then_some((id, positioning.area, replay))
    }

    /// Replay the accepted containing block of a positioned subtree for a
    /// size-only read. The caller supplies all tracked damage against the
    /// accepted document. Its caches and published geometry stay available.
    pub fn measure_subtree_offset_size(
        &self,
        source: &impl LayoutSource<NodeId = N>,
        styles: &mut impl LayoutStyleResolver<N>,
        services: &mut DocumentLayoutServices,
        changes: &[LayoutSourceChange<N>],
    ) -> Result<Option<LayoutSize>, LayoutError> {
        let accepted = &self.world;
        let Some((id, positioning_area, replay)) = self.offset_size_candidate(source.root()) else {
            return Ok(None);
        };
        let old = &accepted.boxes[id];
        let members = scope_members(accepted, id);
        for change in changes {
            let node = change.node();
            if !source_contributions_are_within(accepted, node, &members)
                || !std::iter::successors(Some(node), |&node| source.flat_parent(node))
                    .enumerate()
                    .take_while(|(depth, _)| crate::error::check_layout_depth(*depth).is_ok())
                    .any(|(_, node)| node == source.root())
            {
                return Ok(None);
            }
        }

        let mut world = build_layout_world(source, styles)?;
        let root = world.root;
        let new = &world.boxes[root];
        if new.source != old.source
            || !is_positioned_size_boundary(new)
            || new.style.has_auto_inset_axis() != old.style.has_auto_inset_axis()
        {
            return Ok(None);
        }
        // Static-position probes live in the outside formatting parent. They
        // can be replayed if their size and placement inputs still match.
        let static_position = if new.style.has_auto_inset_axis() {
            if !old.style.same_static_position_inputs(&new.style)
                || (replay.block_static_position.is_none() && old.parent != old.layout_parent)
            {
                return Ok(None);
            }
            replay.block_static_position
        } else {
            None
        };

        // The scratch graph owns all writes from the scoped measurement.
        world.environment = accepted.environment;
        for item in world.boxes.values_mut() {
            if validate_scope_member(item).is_err()
                || item.is_replaced()
                || item.style.has_deferred_intrinsic_sizing()
            {
                return Ok(None);
            }
            item.prepare_element_overflow();
        }
        crate::inline::prepare_inline_contexts(&mut world, services);
        let prepared = prepare_world_layout(&mut world, self.viewport, false)?;
        if !prepared.tree.positioned_static_sources.is_empty()
            || world.viewport_layout.children.as_slice() != [root]
            || validate_numeric_dependencies(&world, root, &scope_members(&world, root)).is_err()
        {
            return Ok(None);
        }
        let viewport = world.viewport_taffy_node();
        let owner_style = old
            .layout_parent
            .map(|owner| accepted.boxes[owner].style.numeric())
            .unwrap_or_else(|| {
                crate::style::LayoutStyleView::explicit(&accepted.viewport_layout.style)
            });
        world.viewport_layout.style.overflow = owner_style.overflow();
        let candidate = OofCandidate {
            node: root.to_taffy(),
            ..replay.candidate
        };
        taffy::compute::compute_oof_layout_for_area(
            &mut world,
            viewport,
            &[candidate],
            positioning_area,
            owner_style.direction(),
            taffy::ContainingBlockClaims::ALL,
        );
        if let Some(inputs) = static_position {
            apply_static_position(&mut world, root, inputs);
        }
        finish_inline_positioned_layout(&mut world, self.viewport, Some(root));
        round_layout_with_origin(
            &mut world,
            root.to_taffy(),
            subtree_parent_origin(accepted, id),
            LAYOUT_SUBPIXELS_PER_CSS_PIXEL,
        );
        let size = world.boxes[root].final_layout.size;
        if !size.width.is_finite() || !size.height.is_finite() {
            return Ok(None);
        }
        if moli_trace::cpu_profile_enabled() {
            tracing::info!(target: "moli_cpu_profile", stage = "layout_offset_size_scope",
                root = ?id, member_count = world.boxes.len());
        }
        Ok(Some(LayoutSize::new(size.width, size.height)))
    }
}

fn is_positioned_size_boundary<N>(item: &LayoutBox<N>) -> bool {
    matches!(
        item.kind,
        LayoutBoxKind::PrincipalBlock
            | LayoutBoxKind::PrincipalFlowRoot
            | LayoutBoxKind::PrincipalFlex
            | LayoutBoxKind::PrincipalGrid
    ) && has_boundary_semantics(item)
        && item.style.is_absolute_positioned()
        && item.style.uses_horizontal_writing_mode()
        && item.style.effective_zoom() == 1.0
}

impl<N: Copy + Debug + Eq + Hash> RelayoutScope<N> {
    pub(crate) fn validate_document(
        world: &LayoutWorld<N>,
    ) -> Result<&NumericTree, RelayoutRejection> {
        let tree = world
            .numeric_tree
            .as_ref()
            .ok_or(RelayoutRejection::ExternalInputsChanged)?;
        if !tree.covers(world.boxes.len())
            || tree.overflow.is_none()
            || tree.separate_fixed_viewport
        {
            return Err(RelayoutRejection::ExternalInputsChanged);
        }
        if !tree.table_roots.is_empty() {
            return Err(RelayoutRejection::DocumentHasTable);
        }
        if world.boxes.values().any(|item| {
            item.element_semantics()
                .is_some_and(|element| element.replaced == Some(LayoutReplacedKind::Frame))
        }) {
            return Err(RelayoutRejection::DocumentHasFrame);
        }
        Ok(tree)
    }

    pub(crate) fn prepare(
        world: &LayoutWorld<N>,
        tree: &NumericTree,
        root: LayoutBoxId,
        snapshot: &BoundarySnapshot<N>,
        members: HashSet<LayoutBoxId>,
    ) -> Result<Self, RelayoutRejection> {
        if boundary_kind(world, root) != Some(snapshot.kind) {
            return Err(RelayoutRejection::ExternalInputsChanged);
        }
        for &id in &members {
            validate_scope_member(&world.boxes[id])?;
        }
        validate_numeric_dependencies(world, root, &members)?;
        // A structural refresh can retire the probes before numeric layout.
        // Their child and container keep stable handles across a rebuild.
        let mut placeholders = PlaceholderLayouts::new();
        for &source in &tree.positioned_static_sources {
            match source {
                PositionedStaticSource::BlockPlaceholder {
                    child,
                    placeholder,
                    container,
                } if !members.contains(&child) && !members.contains(&container) => {
                    let probe = &world.boxes[placeholder];
                    placeholders.insert(
                        (child, container),
                        (probe.unrounded_layout, probe.final_layout),
                    );
                }
                PositionedStaticSource::FlexContainer { child, container }
                    if !members.contains(&child) && !members.contains(&container) => {}
                _ => return Err(RelayoutRejection::OpenDependencies),
            }
        }
        Ok(Self {
            root,
            members,
            snapshot: snapshot.clone(),
            parent: world.boxes[root].layout_parent,
            containing_block: world.boxes[root].positioned_containing_block,
            placeholders,
        })
    }

    pub(crate) fn measure(
        self,
        world: &mut LayoutWorld<N>,
        viewport: LayoutViewport,
    ) -> Result<ScopeAttempt, LayoutError> {
        let members = &self.members;
        let profile = moli_trace::cpu_profile_enabled();
        let graph_started = profile.then(Instant::now);
        let graph_rebuilt = !world
            .numeric_tree
            .as_ref()
            .is_some_and(|tree| tree.covers(world.boxes.len()));
        if graph_rebuilt {
            let tree = rebuild_numeric_tree(world, false)?;
            let compatible = tree.table_roots.is_empty()
                && restore_outside_static_positions(
                    world,
                    &tree.positioned_static_sources,
                    members,
                    self.placeholders,
                );
            world.numeric_tree = Some(tree);
            if !compatible {
                return Ok(ScopeAttempt::retry_fresh(
                    RelayoutRejection::IncompatibleStructure,
                ));
            }
        }
        let root = &world.boxes[self.root];
        if root.layout_parent != self.parent
            || root.positioned_containing_block != self.containing_block
            || boundary_kind(world, self.root) != Some(self.snapshot.kind)
        {
            return Ok(ScopeAttempt::retry_fresh(
                RelayoutRejection::ExternalInputsChanged,
            ));
        }
        if let Err(reason) = validate_numeric_dependencies(world, self.root, members) {
            return Ok(ScopeAttempt::retry_fresh(reason));
        }
        let graph_us = graph_started.map(|started| started.elapsed().as_micros());
        world.begin_numeric_layout_tracking();
        for &id in members {
            let layout_box = &mut world.boxes[id];
            layout_box.prepare_element_overflow();
            if id != self.root {
                layout_box.inline_static_position = None;
            }
            world.clear_layout_caches(id);
        }
        let solve_started = profile.then(Instant::now);
        let output = world.compute_child_layout(self.root.to_taffy(), self.snapshot.inputs);
        if !self
            .snapshot
            .kind
            .same_outer_layout(&self.snapshot.output, &output, world, self.root)
        {
            let touched = world.finish_numeric_layout_tracking();
            if touched.iter().any(|id| !members.contains(id)) {
                return Ok(ScopeAttempt::retry_fresh(
                    RelayoutRejection::OpenDependencies,
                ));
            }
            // The accepted graph and overflow can survive a trial confined to
            // its members. Floats share block placement state outside the
            // numeric cache key. Vertical block positions have already been
            // converted to physical coordinates by the previous document pass.
            // A document retry recomputes block static-position probes.
            let can_reuse_outside = !graph_rebuilt
                && world.numeric_tree.as_ref().is_some_and(|tree| {
                    tree.overflow.is_some()
                        && tree.positioned_static_placeholders().next().is_none()
                })
                && !world.boxes.values().any(|item| {
                    item.style.is_floated() || !item.style.uses_horizontal_writing_mode()
                });
            let mode = if can_reuse_outside {
                DocumentLayoutMode::Retained {
                    invalidated: self.members.into_iter().collect(),
                }
            } else {
                DocumentLayoutMode::Fresh
            };
            return Ok(ScopeAttempt::retry_document(
                RelayoutRejection::OuterLayoutChanged,
                mode,
            ));
        }
        // The root keeps its accepted placement. Its descendants may acquire
        // inline positions during remeasurement, including nested adapters.
        finish_inline_positioned_layout(world, viewport, Some(self.root));
        let mut touched = world.finish_numeric_layout_tracking();
        let solve_us = solve_started.map(|started| started.elapsed().as_micros());
        world.boxes[self.root]
            .unrounded_layout
            .scrollable_overflow_rect = output.scrollable_overflow_rect;
        round_subtree(world, self.root);
        let overflow_started = profile.then(Instant::now);
        let tree = world
            .numeric_tree
            .as_mut()
            .expect("scope has numeric relationships");
        touched.extend(tree.overflow_dirty.drain());
        touched.extend(members.iter().copied());
        let overflow = tree.overflow.take().map_or_else(
            || OverflowProjection::new(world, viewport),
            |mut previous| {
                previous.refresh(world, viewport, &touched);
                *previous
            },
        );
        if let Some(started) = overflow_started {
            tracing::info!(target: "moli_cpu_profile", stage = "layout_subtree_numeric",
                root = ?self.root, kind = ?self.snapshot.kind, root_count = 1, member_count = members.len(),
                graph_build_count = usize::from(graph_rebuilt), graph_us, solve_us,
                overflow_us = started.elapsed().as_micros());
        }
        Ok(ScopeAttempt::Applied {
            overflow,
            graph_rebuilt,
        })
    }
}

fn restore_outside_static_positions<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    sources: &[PositionedStaticSource],
    members: &HashSet<LayoutBoxId>,
    mut placeholders: PlaceholderLayouts,
) -> bool {
    for &source in sources {
        match source {
            PositionedStaticSource::BlockPlaceholder {
                child,
                placeholder,
                container,
            } if !members.contains(&child) && !members.contains(&container) => {
                let Some((unrounded, rounded)) = placeholders.remove(&(child, container)) else {
                    return false;
                };
                let probe = &mut world.boxes[placeholder];
                probe.unrounded_layout = unrounded;
                probe.final_layout = rounded;
            }
            PositionedStaticSource::FlexContainer { child, container }
                if !members.contains(&child) && !members.contains(&container) => {}
            _ => return false,
        }
    }
    placeholders.is_empty()
}

fn round_subtree<N: Copy + Debug + Eq + Hash>(world: &mut LayoutWorld<N>, root: LayoutBoxId) {
    let origin = subtree_parent_origin(world, root);
    round_layout_with_origin(
        world,
        root.to_taffy(),
        origin,
        LAYOUT_SUBPIXELS_PER_CSS_PIXEL,
    );
}

fn subtree_parent_origin<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    root: LayoutBoxId,
) -> Point<f32> {
    let mut ancestors = Vec::new();
    let mut parent = world.boxes[root].layout_parent;
    while let Some(id) = parent {
        let item = &world.boxes[id];
        ancestors.push(item.unrounded_layout.location);
        parent = item.layout_parent;
    }
    ancestors.into_iter().rev().fold(
        world.viewport_layout.unrounded_layout.location,
        |origin, location| Point {
            x: origin.x + location.x,
            y: origin.y + location.y,
        },
    )
}

impl BoundaryKind {
    fn same_outer_layout<N: Copy + Debug + Eq + Hash>(
        self,
        previous: &LayoutOutput,
        current: &LayoutOutput,
        world: &LayoutWorld<N>,
        root: LayoutBoxId,
    ) -> bool {
        if previous == current {
            return true;
        }
        // A scroll container or two clipped axes isolate changes to overflow
        // in a normal-flow boundary. Visible overflow may reach the parent.
        let clips_overflow = self == Self::FixedSizeInFlow
            && (world.establishes_scroll_container(root)
                || world.boxes[root].style.overflow_modes() == [LayoutOverflowMode::Clip; 2]);
        if previous.scrollable_overflow_rect != current.scrollable_overflow_rect
            && !clips_overflow
            && (!inside_border_box(previous) || !inside_border_box(current))
        {
            return false;
        }
        let mut current = current.clone();
        if self == Self::IndependentPositioned {
            // An out-of-flow box does not supply a baseline to its
            // containing block or to the inline static-position probe.
            current.baselines = previous.baselines;
            current.horizontal_baselines = previous.horizontal_baselines;
        }
        // Only the table adapter consumes the internal flow content edge.
        current.block_content_end = previous.block_content_end;
        current.scrollable_overflow_rect = previous.scrollable_overflow_rect;
        *previous == current
    }

    fn can_replay(self, inputs: LayoutInput) -> bool {
        let definite = |dimension: Option<f32>, definite: bool| {
            dimension.is_none_or(|value| definite && value.is_finite())
        };
        let independent = match self {
            Self::IndependentPositioned => {
                inputs.known_dimensions.width.is_some() && inputs.known_dimensions.height.is_some()
            }
            // The authored lengths prove the size in normal block layout
            // even if the caller omits one or both known dimensions.
            Self::FixedSizeInFlow => {
                inputs.sizing_mode == SizingMode::InherentSize
                    && inputs.sizing_purpose == SizingPurpose::Layout
            }
        };
        independent
            && definite(
                inputs.known_dimensions.width,
                inputs.known_dimensions_are_definite.width,
            )
            && definite(
                inputs.known_dimensions.height,
                inputs.known_dimensions_are_definite.height,
            )
    }
}

fn inside_border_box(output: &LayoutOutput) -> bool {
    let rect = output.scrollable_overflow_rect;
    0.0 <= rect.left
        && rect.left <= rect.right
        && rect.right <= output.size.width
        && 0.0 <= rect.top
        && rect.top <= rect.bottom
        && rect.bottom <= output.size.height
}

#[inline]
pub(super) fn observe_boundary_layout<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    id: LayoutBoxId,
    inputs: &LayoutInput,
    output: &LayoutOutput,
) {
    if world.relayout_boundaries.is_some()
        && let Some(kind) = boundary_candidate(&world.boxes[id])
    {
        record_boundary_layout(world, id, kind, *inputs, output);
    }
}

#[inline(never)]
fn record_boundary_layout<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    id: LayoutBoxId,
    kind: BoundaryKind,
    inputs: LayoutInput,
    output: &LayoutOutput,
) {
    if !kind.accepts_box(world, id) {
        return;
    }
    let layouts = world
        .relayout_boundaries
        .as_mut()
        .expect("boundary tracking is enabled");
    if kind.can_replay(inputs)
        && output.oof_candidates.is_empty()
        && output.size.width.is_finite()
        && output.size.height.is_finite()
    {
        layouts.measurements.insert(
            id,
            BoundarySnapshot {
                kind,
                source_parent: None,
                inputs,
                output: output.clone(),
            },
        );
    } else {
        layouts.measurements.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BoundaryKind, RelayoutRejection, has_independent_size, round_subtree, validate_scope_member,
    };
    use crate::taffy_tree::round_layout_to_css_subpixels;
    use crate::{LayoutBoxKind, LayoutDisplay, LayoutWorld, PaintColor, ResolvedLayoutStyle};
    use taffy::{AlignSelf, Dimension, Layout, LengthPercentageAuto, Rect, Size, Style};

    #[test]
    fn positioned_sizes_require_fixed_or_stretched_axes() {
        let inset = LengthPercentageAuto::length(0.0);
        let stretch = Style::<style::Atom> {
            inset: Rect {
                left: inset,
                right: inset,
                top: inset,
                bottom: inset,
            },
            ..Style::default()
        };
        assert!(has_independent_size(&stretch));

        let mut style = stretch.clone();
        style.justify_self = Some(AlignSelf::CENTER);
        assert!(!has_independent_size(&style));

        style = stretch.clone();
        style.inset.right = LengthPercentageAuto::auto();
        assert!(!has_independent_size(&style));

        style.size = Size {
            width: Dimension::length(480.0),
            height: Dimension::length(80.0),
        };
        assert!(has_independent_size(&style));

        style.size.width = Dimension::max_content();
        assert!(!has_independent_size(&style));
    }

    #[test]
    fn fixed_size_in_flow_boundary_can_replay_without_parent_assigned_dimensions() {
        let inputs = taffy::LayoutInput {
            run_mode: taffy::RunMode::PerformLayout,
            sizing_mode: taffy::SizingMode::InherentSize,
            ..taffy::LayoutInput::HIDDEN
        };
        assert!(BoundaryKind::FixedSizeInFlow.can_replay(inputs));
        assert!(!BoundaryKind::IndependentPositioned.can_replay(inputs));
    }

    #[test]
    fn defers_subgrid_inside_a_subtree() {
        use style::{
            properties::{ComputedValues, style_structs::Font},
            servo_arc::Arc,
            values::generics::grid::GridTemplateComponent,
            values::specified::box_::Display,
        };

        let initial = ComputedValues::initial_values_with_font_override(Font::initial_values());
        let mut computed = initial.as_ref().clone();
        computed.mutate_box().set_display(Display::Grid);
        computed
            .mutate_position()
            .set_grid_template_columns(GridTemplateComponent::Subgrid(Box::default()));
        let item = LayoutWorld::new_box(
            Some(1u8),
            None,
            None,
            "subgrid".into(),
            None,
            None,
            None,
            LayoutBoxKind::PrincipalGrid,
            ResolvedLayoutStyle::from_stylo(Arc::new(computed)),
            None,
        );
        assert_eq!(
            validate_scope_member(&item),
            Err(RelayoutRejection::UnsupportedMember)
        );
    }

    #[test]
    fn scoped_rounding_keeps_the_ancestors_fractional_origin() {
        let make_box = |id: u8, x, y| {
            let mut item = LayoutWorld::new_box(
                Some(id),
                None,
                None,
                id.to_string(),
                None,
                None,
                None,
                LayoutBoxKind::PrincipalBlock,
                ResolvedLayoutStyle::synthetic(
                    LayoutDisplay::Block,
                    Style::default(),
                    PaintColor::TRANSPARENT,
                ),
                None,
            );
            item.unrounded_layout.location.x = x;
            item.unrounded_layout.location.y = y;
            item.unrounded_layout.size = Size {
                width: 20.007,
                height: 21.005,
            };
            item
        };
        let mut world = LayoutWorld::new(make_box(0, 0.009, -0.011), false);
        let root = world.root;
        let wrapper = world.allocate(make_box(1, 5.013, 3.004));
        let scope = world.allocate(make_box(2, -0.007, 0.013));
        let child = world.allocate(make_box(3, 1.007, 2.009));
        world.viewport_layout.children.push(root);
        world.viewport_layout.unrounded_layout.location.x = 0.001;
        for (parent, child) in [(root, wrapper), (wrapper, scope), (scope, child)] {
            world.boxes[child].layout_parent = Some(parent);
            world.boxes[parent].layout_children.push(child);
        }
        let viewport = world.viewport_taffy_node();
        round_layout_to_css_subpixels(&mut world, viewport);
        let expected_scope = world.boxes[scope].final_layout;
        let expected_child = world.boxes[child].final_layout;
        world.boxes[wrapper].final_layout.location.x = 3.0;
        world.boxes[scope].final_layout = Layout::with_order(0);
        world.boxes[child].final_layout = Layout::with_order(0);

        round_subtree(&mut world, scope);

        assert_eq!(world.boxes[wrapper].final_layout.location.x, 3.0);
        assert_eq!(world.boxes[scope].final_layout, expected_scope);
        assert_eq!(world.boxes[child].final_layout, expected_child);
        assert_eq!(world.viewport_layout.children, [root]);
        assert_eq!(world.viewport_layout.unrounded_layout.location.x, 0.001);
    }
}
