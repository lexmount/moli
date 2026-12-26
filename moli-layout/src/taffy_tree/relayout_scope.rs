//! A subtree can replay its accepted input when its outside constraints are
//! still valid, its layout dependencies are closed, and its output to the
//! parent remains stable. Publication updates the shared derived data.

use std::collections::{HashMap, HashSet};
use std::{fmt::Debug, hash::Hash, time::Instant};

use taffy::{
    AlignItemsKeyword, BlockContainerStyle, BlockFormattingContext, BlockItemStyle, CoreStyle,
    ExpandedDimension, Layout, LayoutBlockContainer, LayoutInput, LayoutOutput, LayoutPartialTree,
    OofCandidate, OofPositioningArea, Point, RoundTree, SizingMode, SizingPurpose,
    round_layout_with_origin,
};

use crate::{
    LayoutBox, LayoutBoxId, LayoutBoxKind, LayoutDisplay, LayoutElementCategory, LayoutError,
    LayoutNamespace, LayoutSource, LayoutWorld, ResolvedLayoutStyle, style::LayoutOverflowMode,
    world::LayoutBoxes,
};

use super::{
    DocumentLayoutMode, NumericTree, PositionedStaticSource, original_parent_uses_block_layout,
    rebuild_numeric_tree,
};
use crate::LAYOUT_SUBPIXELS_PER_CSS_PIXEL;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoundaryKind {
    IndependentPositioned,
    InFlow,
}

#[derive(Clone, Debug)]
pub(crate) struct BoundarySnapshot<N> {
    // Filled when this layout is published. This is the flat-tree parent,
    // including transparent wrappers that do not have a box of their own.
    pub(crate) source_parent: Option<N>,
    inputs: BoundaryInputs,
}

#[derive(Clone, Debug)]
enum BoundaryInputs {
    InFlow {
        inputs: LayoutInput,
        output: LayoutOutput,
    },
    Positioned(PositioningConstraint),
}

#[derive(Clone, Copy, Debug)]
struct PositioningConstraint {
    owner: Option<LayoutBoxId>,
    area: OofPositioningArea,
    candidate: OofCandidate,
}

impl<N> BoundarySnapshot<N> {
    fn kind(&self) -> BoundaryKind {
        match self.inputs {
            BoundaryInputs::InFlow { .. } => BoundaryKind::InFlow,
            BoundaryInputs::Positioned(_) => BoundaryKind::IndependentPositioned,
        }
    }

    pub(crate) fn needs_block_constraints(&self, item: &LayoutBox<N>) -> bool {
        matches!(self.inputs, BoundaryInputs::InFlow { .. })
            && (boundary_candidate(item).is_none() || !has_fixed_size(&item.style.numeric()))
    }

    pub(crate) fn permits_root_style_change(&self) -> bool {
        matches!(self.inputs, BoundaryInputs::Positioned(_))
    }
}

#[derive(Debug)]
pub(crate) struct BoundarySnapshots<N> {
    measurements: HashMap<LayoutBoxId, BoundarySnapshot<N>>,
    pending: Vec<LayoutBoxId>,
}

impl<N> Default for BoundarySnapshots<N> {
    fn default() -> Self {
        Self {
            measurements: HashMap::new(),
            pending: Vec::new(),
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
    }

    pub(crate) fn clear(&mut self) {
        self.measurements.clear();
        self.pending.clear();
    }

    fn record(&mut self, id: LayoutBoxId, snapshot: BoundarySnapshot<N>) {
        self.measurements.insert(id, snapshot);
        self.pending.push(id);
    }

    pub(crate) fn retain(&mut self, live: impl Fn(LayoutBoxId) -> bool) {
        self.measurements.retain(|&id, snapshot| {
            live(id)
                && match snapshot.inputs {
                    BoundaryInputs::InFlow { .. } => true,
                    BoundaryInputs::Positioned(constraint) => constraint.owner.is_none_or(&live),
                }
        });
    }

    pub(crate) fn accept(
        &mut self,
        source: &impl LayoutSource<NodeId = N>,
        boxes: &LayoutBoxes<N>,
    ) {
        for id in self.pending.drain(..) {
            let Some(snapshot) = self.measurements.get_mut(&id) else {
                continue;
            };
            if let Some(parent) = boxes
                .get(id)
                .and_then(|item| item.source)
                .and_then(|node| source.flat_parent(node))
            {
                snapshot.source_parent = Some(parent);
            } else {
                self.measurements.remove(&id);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RelayoutRejection {
    ExternalInputsChanged,
    OpenDependencies,
    UnsupportedMember,
    TableDependency,
    ScopeTooLarge,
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
    Applied { graph_rebuilt: bool },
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
    flow_trial: bool,
    parent: Option<LayoutBoxId>,
    containing_block: Option<LayoutBoxId>,
    previous_static_sources: std::sync::Arc<HashMap<LayoutBoxId, PositionedStaticSource>>,
    placeholders: PlaceholderLayouts,
    probe_style: Option<Box<ResolvedLayoutStyle>>,
}

#[inline]
fn boundary_candidate<N>(item: &LayoutBox<N>) -> Option<BoundaryKind> {
    match item.kind {
        LayoutBoxKind::PrincipalBlock
        | LayoutBoxKind::PrincipalFlowRoot
        | LayoutBoxKind::PrincipalFlex
        | LayoutBoxKind::PrincipalGrid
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
            Some(BoundaryKind::InFlow)
        }
        LayoutBoxKind::PrincipalFlowRoot
        | LayoutBoxKind::PrincipalFlex
        | LayoutBoxKind::PrincipalGrid => Some(BoundaryKind::InFlow),
        _ => None,
    }
}

/// A normal block can propagate margins and overflow. Its previously
/// measured constraints allow a trial, not an unconditional stopping point.
pub(crate) fn is_flow_trial<N>(item: &LayoutBox<N>) -> bool {
    item.kind == LayoutBoxKind::PrincipalBlock
        && !item.children.is_empty()
        && !item.inline_formatting_context
        && !item.style.is_out_of_flow()
        && item
            .style
            .overflow_modes()
            .into_iter()
            .all(|mode| matches!(mode, LayoutOverflowMode::Visible | LayoutOverflowMode::Clip))
}

fn boundary_kind<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    id: LayoutBoxId,
) -> Option<BoundaryKind> {
    let item = &world.boxes[id];
    let kind = boundary_candidate(item).or_else(|| {
        ((item.kind == LayoutBoxKind::PrincipalBlock && item.inline_formatting_context)
            || is_flow_trial(item))
        .then_some(BoundaryKind::InFlow)
    })?;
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
            || matches!(
                item.style.display(),
                LayoutDisplay::None | LayoutDisplay::Contents
            )
            || !item.style.uses_horizontal_writing_mode()
            || item.style.has_deferred_intrinsic_sizing()
            || !item.element_semantics().is_some_and(|element| {
                element.namespace == LayoutNamespace::Html
                    && element.replaced.is_none()
                    && element.category == LayoutElementCategory::Generic
            })
        {
            return false;
        }
        match self {
            Self::IndependentPositioned => {
                !world.is_viewport_defining_body(id)
                    && item.inline_context_owner.is_none()
                    && item.layout_parent == item.positioned_containing_block
                    && item.parent.is_some_and(|parent| {
                        world.boxes[parent].style.uses_horizontal_writing_mode()
                            && (item.parent == item.layout_parent
                                && !item.style.has_auto_inset_axis()
                                || original_parent_uses_block_layout(world, parent))
                    })
                    && item.layout_parent.is_none_or(|parent| {
                        let owner = &world.boxes[parent];
                        parent != world.root
                            && !world.is_viewport_defining_body(parent)
                            && owner.style.uses_horizontal_writing_mode()
                            && !owner.style.display().is_grid_container()
                            && !owner.inline_formatting_context
                            && !owner.inline_flattened
                            && !owner.is_replaced()
                    })
            }
            Self::InFlow => {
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
                    && (has_fixed_size(&item.style.numeric())
                        || item.size_containment_axes().is_none())
            }
        }
    }
}

// Block layout supplies the used inline size. A shrink-to-fit ancestor
// could consume intrinsic contributions that the final output doesn't expose.
fn has_stable_block_chain<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    parent: Option<LayoutBoxId>,
) -> bool {
    std::iter::successors(parent, |&id| world.boxes[id].layout_parent).all(|id| {
        let item = &world.boxes[id];
        // A non-stretch alignment can turn an auto width into fit-content.
        // Justify-items supplies the default even when justify-self is absent.
        let style = item.style.numeric();
        let alignment = style.justify_self().or_else(|| {
            item.layout_parent
                .map(|owner| world.boxes[owner].style.numeric().justify_items())
        });
        is_block_owner(item)
            && !item.style.is_out_of_flow()
            && !item.style.is_floated()
            && item.style.uses_horizontal_writing_mode()
            && !item.style.has_deferred_intrinsic_sizing()
            && item.inline_context_owner.is_none()
            && has_simple_sizes(&style)
            && (matches!(style.size().width.expand(), ExpandedDimension::Length(_))
                || alignment.is_none_or(|a| {
                    matches!(
                        a.keyword,
                        AlignItemsKeyword::Normal | AlignItemsKeyword::Stretch
                    )
                }))
    })
}

fn has_simple_sizes(style: &impl CoreStyle) -> bool {
    let size = style.size();
    let min = style.min_size();
    let max = style.max_size();
    [
        size.width,
        size.height,
        min.width.into(),
        min.height.into(),
        max.width.into(),
        max.height.into(),
    ]
    .into_iter()
    .all(|d| match d.expand() {
        ExpandedDimension::Auto => true,
        ExpandedDimension::Length(x) | ExpandedDimension::Percent(x) => x.is_finite(),
        _ => false,
    })
}

pub(super) fn has_fixed_size(style: &impl CoreStyle) -> bool {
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
                .is_some_and(|kind| !kind.is_viewport_owner())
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
    collect_members(world, root, usize::MAX).expect("unbounded member collection")
}

pub(crate) fn collect_members<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    root: LayoutBoxId,
    limit: usize,
) -> Result<HashSet<LayoutBoxId>, RelayoutRejection> {
    let mut members = HashSet::new();
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        if members.insert(id) {
            let children = &world.boxes[id].children;
            // Check fanout before copying a potentially document-sized list.
            if members.len() + pending.len() + children.len() > limit {
                return Err(RelayoutRejection::ScopeTooLarge);
            }
            pending.extend(children.iter().copied());
        }
    }
    Ok(members)
}

fn validate_numeric_dependencies<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    root: LayoutBoxId,
    members: &HashSet<LayoutBoxId>,
) -> Result<(), RelayoutRejection> {
    let flow_trial = is_flow_trial(&world.boxes[root]);
    for &id in members {
        let item = &world.boxes[id];
        if flow_trial
            && (item.kind != LayoutBoxKind::PrincipalBlock
                || item.inline_formatting_context
                || item.style.is_out_of_flow()
                || item.is_replaced())
        {
            return Err(RelayoutRejection::OpenDependencies);
        }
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
        // A direct child of the positioned root gets its static position
        // from the very same block or line layout being replayed. A grid
        // likewise supplies its own track positions. Hoisted anchors can
        // need a separate static-position pass.
        if id != root
            && item.style.is_out_of_flow()
            && item.style.has_auto_inset_axis()
            && !item.parent.is_some_and(|parent| {
                item.positioned_containing_block == Some(parent)
                    && item.layout_parent == Some(parent)
                    && ((parent == root
                        && world.boxes[root].style.is_absolute_positioned()
                        && item.inline_context_owner.is_none_or(|owner| owner == root))
                        || (item.inline_context_owner.is_none()
                            && world.boxes[parent].style.display().is_grid_container()))
            })
        {
            return Err(RelayoutRejection::UnsupportedMember);
        }
    }
    Ok(())
}

pub(crate) fn is_block_owner<N>(item: &LayoutBox<N>) -> bool {
    matches!(
        item.kind,
        LayoutBoxKind::PrincipalBlock | LayoutBoxKind::PrincipalFlowRoot
    )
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
            || world.layout_results.is_none()
            || tree.separate_fixed_viewport
        {
            return Err(RelayoutRejection::ExternalInputsChanged);
        }
        // A scoped solve cannot reconstruct the winning edges from the
        // effective half-widths. An incomplete table needs a document pass.
        if tree.table_roots.iter().any(|id| {
            world.boxes[*id].collapsed_table_border_part
                && !world.collapsed_table_borders.contains_key(id)
        }) {
            return Err(RelayoutRejection::TableDependency);
        }
        Ok(tree)
    }

    /// Pure text keeps its accepted constraints in the inline cache.
    /// Require the corresponding final Taffy output before replay.
    pub(crate) fn for_inline(
        world: &mut LayoutWorld<N>,
        root: LayoutBoxId,
        members: &HashSet<LayoutBoxId>,
    ) -> Option<Self> {
        let inputs = world.inline_numeric_reuse.as_ref()?.final_input(root)?;
        let output = world.numeric_cache(root)?.get(&inputs)?;
        if !can_replay_in_flow(inputs) || !output.oof_candidates.is_empty() {
            return None;
        }
        let tree = Self::validate_document(world).ok()?;
        let snapshot = BoundarySnapshot {
            source_parent: None,
            inputs: BoundaryInputs::InFlow { inputs, output },
        };
        Self::prepare(world, tree, root, &snapshot, members.clone()).ok()
    }

    pub(crate) fn prepare(
        world: &LayoutWorld<N>,
        tree: &NumericTree,
        root: LayoutBoxId,
        snapshot: &BoundarySnapshot<N>,
        members: HashSet<LayoutBoxId>,
    ) -> Result<Self, RelayoutRejection> {
        if boundary_kind(world, root) != Some(snapshot.kind()) {
            return Err(RelayoutRejection::ExternalInputsChanged);
        }
        // A table above the boundary could consume intrinsic cell measurements.
        // A sibling table has no such dependency and keeps its accepted geometry.
        let item = &world.boxes[root];
        if !tree.table_roots.is_empty()
            && std::iter::successors(item.parent, |&id| world.boxes[id].parent)
                .any(|id| crate::table::is_table_root(world.boxes[id].kind))
        {
            return Err(RelayoutRejection::TableDependency);
        }
        let probe_style = match snapshot.inputs {
            BoundaryInputs::Positioned(constraint) => {
                if constraint.owner != item.layout_parent {
                    return Err(RelayoutRejection::ExternalInputsChanged);
                }
                if item.style.has_auto_inset_axis() {
                    Some(Box::new(item.style.clone()))
                } else {
                    None
                }
            }
            BoundaryInputs::InFlow { inputs, ref output } => {
                if snapshot.needs_block_constraints(item)
                    && (!matches!(inputs.available_space.width, taffy::AvailableSpace::Definite(x) if x.is_finite())
                        || output.size != item.unrounded_layout.size
                        || !has_simple_sizes(&item.style.numeric())
                        || !has_stable_block_chain(
                            world,
                            if is_flow_trial(item) {
                                Some(root)
                            } else {
                                item.layout_parent
                            },
                        ))
                {
                    return Err(RelayoutRejection::ExternalInputsChanged);
                }
                if boundary_candidate(item).is_none() && !tree.allows_inline_edit(world, root) {
                    return Err(RelayoutRejection::OpenDependencies);
                }
                None
            }
        };
        for &id in &members {
            validate_scope_member(&world.boxes[id])?;
            if tree.static_position_dependents.contains(&id) {
                return Err(RelayoutRejection::OpenDependencies);
            }
        }
        validate_numeric_dependencies(world, root, &members)?;
        Ok(Self {
            root,
            members,
            snapshot: snapshot.clone(),
            flow_trial: is_flow_trial(item),
            parent: world.boxes[root].layout_parent,
            containing_block: world.boxes[root].positioned_containing_block,
            previous_static_sources: tree.static_sources.clone(),
            placeholders: PlaceholderLayouts::new(),
            probe_style,
        })
    }

    /// Only explicit insets are independent of the formatting parent's
    /// static-position calculation. Keep the two trees in sync in this edit.
    pub(crate) fn detach_positioned(&self, world: &mut LayoutWorld<N>) -> Option<()> {
        let item = &world.boxes[self.root];
        let parent = item.parent?;
        let container = &world.boxes[parent];
        if item.structural_parent != Some(parent)
            || container.source != self.snapshot.source_parent
            || !is_block_owner(container)
            || container.inline_formatting_context
            || !self.snapshot.permits_root_style_change()
            || self.probe_style.is_some()
            || !world.numeric_tree.as_ref()?.editing_scope
            || self
                .parent
                .is_some_and(|owner| !is_block_owner(&world.boxes[owner]))
        {
            return None;
        }
        let siblings = match self.parent {
            Some(owner) => &mut world.boxes[owner].layout_children,
            None => &mut world.viewport_layout.children,
        };
        let index = siblings.iter().position(|&id| id == self.root)?;
        siblings.remove(index);
        world.boxes[parent].children.retain(|&id| id != self.root);
        Self::invalidate_ancestors(world, self.parent);
        Some(())
    }

    /// The new subtree has no previous boundary or static-position input.
    /// Its explicit insets resolve against the live block's padding box.
    pub(crate) fn attach_positioned(
        world: &mut LayoutWorld<N>,
        parent: LayoutBoxId,
        root: LayoutBoxId,
        index: usize,
        remove: Option<&Self>,
    ) -> Option<Self> {
        // The insertion index was computed against the intact child list.
        world.boxes[parent].children.insert(index, root);
        if let Some(old) = remove {
            old.detach_positioned(world)?;
        }
        let owner = super::positioned_containing_block(world, root, parent);
        let item = &mut world.boxes[root];
        item.parent = Some(parent);
        item.structural_parent = Some(parent);
        item.layout_parent = owner;
        item.positioned_containing_block = owner;

        let node = owner.map_or_else(|| world.viewport_taffy_node(), LayoutBoxId::to_taffy);
        let layout = world.get_unrounded_layout(node);
        let insets = layout.border + world.get_scrollbar_insets(node);
        let area = OofPositioningArea {
            size: layout.size - insets.sum_axes(),
            offset: Point {
                x: insets.left,
                y: insets.top,
            },
        };
        let siblings = match owner {
            Some(id) if is_block_owner(&world.boxes[id]) => &world.boxes[id].layout_children,
            Some(_) => return None,
            None => &world.viewport_layout.children,
        };
        let index = super::formatting_order_index(&world.boxes, siblings, root)?;
        let candidate = OofCandidate {
            node: root.to_taffy(),
            order: index as u32,
            position: taffy::Position::Absolute,
            static_position: None,
        };
        let snapshot = BoundarySnapshot {
            source_parent: world.boxes[parent].source,
            inputs: BoundaryInputs::Positioned(PositioningConstraint {
                owner,
                area,
                candidate,
            }),
        };
        // There are no old members. Refresh validates the newly built ones
        // before the numeric pass checks their reconnected dependencies.
        let tree = world.numeric_tree.as_ref()?;
        if !tree.editing_scope || world.boxes[root].style.has_auto_inset_axis() {
            return None;
        }
        let scope = Self::prepare(world, tree, root, &snapshot, HashSet::new()).ok()?;
        match owner {
            Some(id) => world.boxes[id].layout_children.insert(index, root),
            None => world.viewport_layout.children.insert(index, root),
        }
        Some(scope)
    }

    fn invalidate_ancestors(world: &mut LayoutWorld<N>, mut parent: Option<LayoutBoxId>) {
        while let Some(id) = parent {
            world.invalidate_layout_output(id);
            parent = world.boxes[id].layout_parent;
        }
        world.viewport_layout.cache.clear();
    }

    // The current used size can be stable even when a future min-content
    // query would produce a different result. Keep the accepted placement
    // and drop only caches that may contain such a measurement. Intermediate
    // blocks can pass a measurement through without caching it themselves.
    fn invalidate_intrinsic_ancestors(world: &mut LayoutWorld<N>, mut id: LayoutBoxId) {
        while !has_fixed_size(&world.boxes[id].style.numeric()) {
            let Some(parent) = world.boxes[id].layout_parent else {
                break;
            };
            if world.boxes[parent].has_intrinsic_measurement {
                world.clear_measurement_caches(parent);
            }
            id = parent;
        }
    }

    pub(crate) fn capture_static_placeholders_if_topology_changed(
        &mut self,
        world: &LayoutWorld<N>,
    ) {
        if world
            .numeric_tree
            .as_ref()
            .is_some_and(|tree| tree.covers(world.boxes.len()))
        {
            return;
        }
        // After rebuilding the numeric links, match probes by their child
        // and formatting container. Capture the old geometry before pruning.
        self.placeholders
            .extend(
                self.previous_static_sources
                    .iter()
                    .filter_map(|(&child, &source)| {
                        let PositionedStaticSource::BlockPlaceholder {
                            placeholder,
                            container,
                        } = source
                        else {
                            return None;
                        };
                        let probe = world.boxes.get(placeholder)?;
                        Some((
                            (child, container),
                            (probe.unrounded_layout, probe.final_layout),
                        ))
                    }),
            );
    }

    pub(crate) fn finish_removal(world: &mut LayoutWorld<N>) -> ScopeAttempt {
        // Removing an independent, explicitly positioned child leaves
        // every in-flow placement intact. Retirement unlinked its
        // overflow contribution and marked the surviving owner dirty.
        let count = world.len();
        let tree = world.numeric_tree.as_mut().expect("closed scope edit");
        tree.grid_roots.retain(|&id| world.boxes.get(id).is_some());
        tree.box_count = count;
        ScopeAttempt::Applied {
            graph_rebuilt: false,
        }
    }

    pub(crate) fn measure(self, world: &mut LayoutWorld<N>) -> Result<ScopeAttempt, LayoutError> {
        let members = &self.members;
        let profile = moli_trace::cpu_profile_enabled();
        let graph_started = profile.then(Instant::now);
        let topology_changed = !world
            .numeric_tree
            .as_ref()
            .is_some_and(|tree| tree.covers(world.len()));
        super::reconnect_scope(world, self.root, members)?;
        let graph_rebuilt = world.numeric_tree.is_none();
        if graph_rebuilt {
            let tree = rebuild_numeric_tree(world, false)?;
            let compatible = restore_outside_static_positions(
                world,
                &tree.static_sources,
                self.root,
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
            || self.flow_trial != is_flow_trial(root)
            || boundary_kind(world, self.root) != Some(self.snapshot.kind())
            || (self.snapshot.permits_root_style_change()
                && (self.probe_style.is_some() != root.style.has_auto_inset_axis()
                    || self
                        .probe_style
                        .as_ref()
                        .is_some_and(|style| !style.same_static_position_inputs(&root.style))))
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
            world.clear_layout_caches(id);
        }
        let solve_started = profile.then(Instant::now);
        let mut baseline_changed = false;
        let compatible = match &self.snapshot.inputs {
            BoundaryInputs::InFlow { inputs, output } => {
                let updated = if self.flow_trial {
                    // No floats can reach this block (checked at admission).
                    // Keep it a child of a BFC: replaying as a root would
                    // suppress collapse through an empty block.
                    let mut context = BlockFormattingContext::new();
                    let mut outer = context.root_block_context();
                    let mut child = outer.sub_context(0., [0.; 2]);
                    world.compute_block_child_layout(
                        self.root.to_taffy(),
                        *inputs,
                        Some(&mut child),
                    )
                } else {
                    world.compute_child_layout(self.root.to_taffy(), *inputs)
                };
                world.boxes[self.root]
                    .unrounded_layout
                    .scrollable_overflow_rect = updated.scrollable_overflow_rect;
                baseline_changed = output.baselines != updated.baselines;
                same_in_flow_layout(output, &updated, world, self.root)
            }
            BoundaryInputs::Positioned(constraint) => constraint.replay(world, self.root),
        };
        let touched = world.finish_numeric_layout_tracking();
        if touched.iter().any(|id| !members.contains(id)) {
            return Ok(ScopeAttempt::retry_fresh(
                RelayoutRejection::OpenDependencies,
            ));
        }
        if !compatible {
            // The accepted graph and overflow can survive a trial confined to
            // its members. Floats share block placement state outside the
            // numeric cache key. Vertical block positions have already been
            // converted to physical coordinates by the previous document pass.
            // A document retry recomputes block static-position probes.
            let can_reuse_outside = !topology_changed
                && world.numeric_tree.as_ref().is_some_and(|tree| {
                    world.layout_results.is_some()
                        && tree.table_roots.is_empty()
                        && tree.static_placeholder_count() == 0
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
        let solve_us = solve_started.map(|started| started.elapsed().as_micros());
        if baseline_changed || self.snapshot.permits_root_style_change() {
            // A future ancestor solve must see the new last baseline or
            // positioned overflow even if today's placements are unchanged.
            Self::invalidate_ancestors(world, self.parent);
        } else if self.flow_trial {
            Self::invalidate_intrinsic_ancestors(world, self.root);
        }
        round_subtree(world, self.root);
        if profile {
            tracing::info!(target: "moli_cpu_profile", stage = "layout_subtree_numeric",
                root = ?self.root, kind = ?self.snapshot.kind(), flow_trial = self.flow_trial,
                root_count = 1, member_count = members.len(),
                numeric_touch_count = touched.len(), graph_build_count = usize::from(graph_rebuilt), graph_us, solve_us);
        }
        if self.snapshot.permits_root_style_change()
            && let Some(boundaries) = &mut world.relayout_boundaries
        {
            boundaries.measurements.insert(self.root, self.snapshot);
        }
        Ok(ScopeAttempt::Applied { graph_rebuilt })
    }
}

impl PositioningConstraint {
    fn replay<N: Copy + Debug + Eq + Hash>(
        &self,
        world: &mut LayoutWorld<N>,
        root: LayoutBoxId,
    ) -> bool {
        let owner = self
            .owner
            .map_or_else(|| world.viewport_taffy_node(), LayoutBoxId::to_taffy);
        let direction = world.get_core_container_style(owner).direction();
        let result = taffy::compute::compute_oof_layout_for_area(
            world,
            owner,
            std::slice::from_ref(&self.candidate),
            self.area,
            direction,
            taffy::ContainingBlockClaims::ALL,
        );
        let size = world.boxes[root].unrounded_layout.size;
        result.hoisted == [root.to_taffy()]
            && result.unclaimed.is_empty()
            && size.width.is_finite()
            && size.height.is_finite()
    }
}

fn restore_outside_static_positions<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    sources: &HashMap<LayoutBoxId, PositionedStaticSource>,
    root: LayoutBoxId,
    members: &HashSet<LayoutBoxId>,
    mut placeholders: PlaceholderLayouts,
) -> bool {
    for (&child, &source) in sources {
        match source {
            PositionedStaticSource::BlockPlaceholder {
                placeholder,
                container,
            } if (child == root || !members.contains(&child)) && !members.contains(&container) => {
                let Some((unrounded, rounded)) = placeholders.remove(&(child, container)) else {
                    return false;
                };
                let probe = &mut world.boxes[placeholder];
                probe.unrounded_layout = unrounded;
                probe.final_layout = rounded;
            }
            _ if !members.contains(&child) && !members.contains(&source.container()) => {}
            _ => return false,
        }
    }
    placeholders.is_empty()
}

fn round_subtree<N: Copy + Debug + Eq + Hash>(world: &mut LayoutWorld<N>, root: LayoutBoxId) {
    let mut ancestors = Vec::new();
    let mut parent = world.boxes[root].layout_parent;
    while let Some(id) = parent {
        let item = &world.boxes[id];
        ancestors.push(item.unrounded_layout.location);
        parent = item.layout_parent;
    }
    let origin = ancestors.into_iter().rev().fold(
        world.viewport_layout.unrounded_layout.location,
        |origin, location| Point {
            x: origin.x + location.x,
            y: origin.y + location.y,
        },
    );
    round_layout_with_origin(
        world,
        root.to_taffy(),
        origin,
        LAYOUT_SUBPIXELS_PER_CSS_PIXEL,
    );
}

fn same_in_flow_layout<N: Copy + Debug + Eq + Hash>(
    previous: &LayoutOutput,
    current: &LayoutOutput,
    world: &LayoutWorld<N>,
    root: LayoutBoxId,
) -> bool {
    if previous == current {
        return true;
    }
    let clips_overflow = world.establishes_scroll_container(root)
        || world.boxes[root].style.overflow_modes() == [LayoutOverflowMode::Clip; 2];
    if previous.scrollable_overflow_rect != current.scrollable_overflow_rect
        && !clips_overflow
        && (!inside_border_box(previous) || !inside_border_box(current))
    {
        return false;
    }
    let mut current = current.clone();
    // Only the table adapter consumes the internal flow content edge.
    current.block_content_end = previous.block_content_end;
    current.scrollable_overflow_rect = previous.scrollable_overflow_rect;
    // A wrapping paragraph may move the last baseline without changing
    // any outside placement. Only horizontal, in-flow block ancestors can
    // pass this change all the way to the viewport without consuming it.
    if previous.baselines.last != current.baselines.last
        && previous.baselines.last.is_some()
        && current.baselines.last.is_some()
        && std::iter::successors(world.boxes[root].layout_parent, |&id| {
            world.boxes[id].layout_parent
        })
        .all(|id| {
            let b = &world.boxes[id];
            is_block_owner(b)
                && b.style.uses_horizontal_writing_mode()
                && !b.inline_formatting_context
                && b.inline_context_owner.is_none()
                && !b.style.is_out_of_flow()
                && !b.style.is_floated()
        })
    {
        current.baselines.last = previous.baselines.last;
    }
    *previous == current
}

fn can_replay_in_flow(inputs: LayoutInput) -> bool {
    let definite = |dimension: Option<f32>, definite: bool| {
        dimension.is_none_or(|value| definite && value.is_finite())
    };
    inputs.sizing_mode == SizingMode::InherentSize
        && inputs.sizing_purpose == SizingPurpose::Layout
        && definite(
            inputs.known_dimensions.width,
            inputs.known_dimensions_are_definite.width,
        )
        && definite(
            inputs.known_dimensions.height,
            inputs.known_dimensions_are_definite.height,
        )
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

pub(super) fn observe_positioning<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    owner: Option<LayoutBoxId>,
    output: &LayoutOutput,
) {
    let Some(area) = output.oof_positioning_area else {
        return;
    };
    if world.relayout_boundaries.is_none() {
        return;
    }
    for &candidate in output.oof_candidates.as_slice() {
        if candidate.position != taffy::Position::Absolute {
            continue;
        }
        let id = LayoutBoxId::from_taffy(candidate.node);
        if world.boxes[id].layout_parent == owner
            && boundary_kind(world, id) == Some(BoundaryKind::IndependentPositioned)
        {
            let constraint = PositioningConstraint {
                owner,
                area,
                candidate,
            };
            world
                .relayout_boundaries
                .as_mut()
                .expect("boundary tracking is enabled")
                .record(
                    id,
                    BoundarySnapshot {
                        source_parent: None,
                        inputs: BoundaryInputs::Positioned(constraint),
                    },
                );
        }
    }
}

#[inline]
pub(super) fn observe_boundary_layout<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    id: LayoutBoxId,
    inputs: &LayoutInput,
    output: &LayoutOutput,
) {
    if world.relayout_boundaries.is_none() {
        return;
    }
    let item = &world.boxes[id];
    // Pure text already saves the exact constraints in InlineNumericReuse.
    // Styled runs include inline edges and must rebuild their line geometry.
    let styled_paragraph = || {
        use crate::inline::InlineObjectRole;
        item.kind == LayoutBoxKind::PrincipalBlock
            && item.inline_formatting_context
            && item.inline_layout.as_ref().is_some_and(|context| {
                !context.objects.is_empty()
                    && context.objects.iter().all(|object| {
                        matches!(
                            object.role,
                            InlineObjectRole::StartEdge | InlineObjectRole::EndEdge
                        )
                    })
            })
    };
    if boundary_candidate(item) == Some(BoundaryKind::InFlow)
        || styled_paragraph()
        || is_flow_trial(item)
    {
        record_in_flow_layout(world, id, *inputs, output);
    }
}

#[inline(never)]
fn record_in_flow_layout<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    id: LayoutBoxId,
    inputs: LayoutInput,
    output: &LayoutOutput,
) {
    if !BoundaryKind::InFlow.accepts_box(world, id) {
        return;
    }
    let layouts = world
        .relayout_boundaries
        .as_mut()
        .expect("boundary tracking is enabled");
    if can_replay_in_flow(inputs)
        && (inputs.known_dimensions.width.is_some()
            || has_fixed_size(&world.boxes[id].style.numeric()))
        && output.oof_candidates.is_empty()
        && output.size.width.is_finite()
        && output.size.height.is_finite()
    {
        layouts.record(
            id,
            BoundarySnapshot {
                source_parent: None,
                inputs: BoundaryInputs::InFlow {
                    inputs,
                    output: output.clone(),
                },
            },
        );
    } else {
        layouts.measurements.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::{RelayoutRejection, can_replay_in_flow, round_subtree, validate_scope_member};
    use crate::taffy_tree::round_layout_to_css_subpixels;
    use crate::{LayoutBoxKind, LayoutDisplay, LayoutWorld, PaintColor, ResolvedLayoutStyle};
    use taffy::{Layout, Size, Style};

    #[test]
    fn fixed_size_in_flow_boundary_can_replay_without_parent_assigned_dimensions() {
        let inputs = taffy::LayoutInput {
            run_mode: taffy::RunMode::PerformLayout,
            sizing_mode: taffy::SizingMode::InherentSize,
            ..taffy::LayoutInput::HIDDEN
        };
        assert!(can_replay_in_flow(inputs));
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
