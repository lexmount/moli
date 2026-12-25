mod retained;
pub(crate) use retained::{OrderEdit, OrderIndex, PaintGroup};
use std::{borrow::Cow, fmt::Debug, hash::Hash, ops::Range};

use parley::PositionedLayoutItem;

use crate::{
    LayoutBoxId, LayoutPosition, LayoutWorld,
    inline::{InlineFormattingContext, InlineObjectRole, InlineSelection, glyph_cluster_ranges},
};

/// One order shared by pixels and hit geometry. Inline events select individual
/// fragments/runs so an atomic child can be interleaved with its IFC's contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaintOrderEvent {
    BoxOutsetShadow(LayoutBoxId),
    PushStackingContext(LayoutBoxId),
    BoxBackground(LayoutBoxId),
    TableCollapsedBorders(LayoutBoxId),
    BoxContents(LayoutBoxId),
    InlineContents(LayoutBoxId),
    /// Bulk text for an IFC that paints as a unit. Mixed IFCs instead emit
    /// individual InlineText events at their place in each line.
    BoxText(LayoutBoxId),
    /// A mixed IFC's caret paints after its contents, including glyphless lines.
    BoxCaret(LayoutBoxId),
    /// Selected text not covered by a drawable glyph run, placed in source order.
    InlineSelection {
        owner: LayoutBoxId,
        line: usize,
        start: usize,
        end: usize,
    },
    InlineBox {
        owner: LayoutBoxId,
        fragment: usize,
    },
    InlineText {
        owner: LayoutBoxId,
        line: usize,
        item: usize,
    },
    BoxOutline(LayoutBoxId),
    /// The local group ends with its root's outline.
    EndBoxGroup(LayoutBoxId),
    Scrollbar(LayoutBoxId),
    PopStackingContext(LayoutBoxId),
}

#[derive(Clone, Copy, Debug)]
struct ChildContext {
    id: LayoutBoxId,
    z_index: i32,
    sequence: usize,
}

#[derive(Debug)]
enum PaintEntryKind {
    Event(PaintOrderEvent),
    Group {
        root: LayoutBoxId,
        flow: Box<FlowCollection>,
    },
    Context(LayoutBoxId),
}

#[derive(Debug)]
struct PaintEntry {
    // IFCs paint line by line, in logical tree order within each line. Other
    // entries use their own tree position; a pseudo-context stays one entry.
    order: (usize, usize, usize, usize),
    kind: PaintEntryKind,
}

impl PaintEntry {
    fn event(event: PaintOrderEvent, sequence: usize) -> Self {
        Self {
            order: (sequence, 0, sequence, 0),
            kind: PaintEntryKind::Event(event),
        }
    }
}

#[derive(Debug, Default)]
struct FlowCollection {
    // These stages follow the preorder traversal within this flow.
    block_backgrounds: Vec<LayoutBoxId>,
    table_collapsed_borders: Vec<LayoutBoxId>,
    outlines: Vec<LayoutBoxId>,
    floats: Vec<PaintEntry>,
    inline_contents: Vec<PaintEntry>,
}

#[derive(Default)]
struct StackingDescendants {
    negative: Vec<ChildContext>,
    positioned: Vec<PaintEntry>,
    positive: Vec<ChildContext>,
}

/// Keep single-pass text projection when the paragraph can paint as a unit.
/// Atomic objects, visibility changes and inline stacking contexts need
/// per-run ordering so glyphs paint inside their own effects.
struct InlineOrder {
    slots: Option<std::collections::HashMap<LayoutBoxId, usize>>,
    split: Vec<bool>,
    entries: Vec<Vec<PaintOrderEvent>>,
    atomic_lines: Vec<Option<(LayoutBoxId, usize)>>,
}

impl InlineOrder {
    fn new<N>(world: &LayoutWorld<N>) -> Self
    where
        N: Copy + Debug + Eq + Hash,
    {
        Self::collect(world, world.boxes.keys(), None)
    }

    fn slot<N: Copy + Debug + Eq + Hash>(&self, world: &LayoutWorld<N>, id: LayoutBoxId) -> usize {
        match &self.slots {
            Some(slots) => slots.get(&id).copied().unwrap_or(slots.len()),
            None => world.boxes.index_of(id),
        }
    }

    fn collect<N: Copy + Debug + Eq + Hash>(
        world: &LayoutWorld<N>,
        owners: impl Iterator<Item = LayoutBoxId>,
        slots: Option<std::collections::HashMap<LayoutBoxId, usize>>,
    ) -> Self {
        let n = slots.as_ref().map_or_else(|| world.len(), |s| s.len() + 1);
        let mut result = Self {
            slots,
            split: vec![false; n],
            entries: vec![Vec::new(); n],
            atomic_lines: vec![None; n],
        };
        for (owner_index, owner) in owners.enumerate() {
            let layout_box = &world.boxes[owner];
            let Some(context) = &layout_box.inline_layout else {
                continue;
            };
            let needs_split = context.objects.iter().any(|object| match object.role {
                InlineObjectRole::Atomic => true,
                InlineObjectRole::StartEdge => {
                    let inline = &world.boxes[object.box_id];
                    inline.style.is_visible() != layout_box.style.is_visible()
                        || inline.creates_stacking_context(false, false)
                }
                _ => false,
            });
            if !needs_split {
                continue;
            }
            result.split[owner_index] = true;
            for (fragment, inline) in context.fragments.boxes.iter().enumerate() {
                let slot = result.slot(world, inline.box_id);
                result.entries[slot].push(PaintOrderEvent::InlineBox { owner, fragment });
            }
            let Some(layout) = &context.laid_out else {
                continue;
            };
            for (line_index, line) in layout.lines().enumerate() {
                let selected = match &context.selection {
                    Some(InlineSelection::Range(range)) => {
                        let line_range = line.text_range();
                        let selected =
                            range.start.max(line_range.start)..range.end.min(line_range.end);
                        (!selected.is_empty()).then_some(selected)
                    }
                    _ => None,
                };
                let mut covered = Vec::new();
                let mut mapped_run = None;
                let mut cluster_ranges = Vec::new().into_iter();
                for (_, inline) in line.inline_box_indices() {
                    if let Some(object) = context.object(inline.id)
                        && object.role == InlineObjectRole::Atomic
                    {
                        let slot = result.slot(world, object.box_id);
                        result.atomic_lines[slot] = Some((owner, line_index));
                    }
                }
                for (item, positioned) in line.items().enumerate() {
                    let PositionedLayoutItem::GlyphRun(glyphs) = positioned else {
                        continue;
                    };
                    if selected.is_some() {
                        if mapped_run != Some(glyphs.run().index()) {
                            cluster_ranges = glyph_cluster_ranges(glyphs.run()).into_iter();
                            mapped_run = Some(glyphs.run().index());
                        }
                        if let Some(range) = cluster_ranges
                            .by_ref()
                            .take(glyphs.glyphs().count())
                            .reduce(|range, cluster| {
                                range.start.min(cluster.start)..range.end.max(cluster.end)
                            })
                        {
                            covered.push(range);
                        }
                    }
                    let range = glyphs.run().text_range();
                    let source_index = context
                        .source_map
                        .partition_point(|source| source.output_range.end <= range.start);
                    let target = context
                        .source_map
                        .get(source_index)
                        .filter(|source| source.output_range.start < range.end)
                        .map_or(owner, |source| source.box_id);
                    // Hidden text still contributes to shaping and line geometry.
                    // Visibility belongs to the source, which can override its parent.
                    if !world.boxes[target].style.is_visible() {
                        continue;
                    }
                    let slot = result.slot(world, target);
                    result.entries[slot].push(PaintOrderEvent::InlineText {
                        owner,
                        line: line_index,
                        item,
                    });
                }
                if let Some(selected) = selected {
                    covered.sort_unstable_by_key(|range| (range.start, range.end));
                    let mut offset = selected.start;
                    for range in covered {
                        let end = range.start.min(selected.end);
                        if offset < end {
                            result.add_selection_gap(
                                world,
                                context,
                                owner,
                                line_index,
                                offset..end,
                            );
                        }
                        offset = offset.max(range.end).min(selected.end);
                        if offset == selected.end {
                            break;
                        }
                    }
                    if offset < selected.end {
                        result.add_selection_gap(
                            world,
                            context,
                            owner,
                            line_index,
                            offset..selected.end,
                        );
                    }
                }
            }
        }
        result
    }

    fn add_selection_gap<N>(
        &mut self,
        world: &LayoutWorld<N>,
        context: &InlineFormattingContext,
        owner: LayoutBoxId,
        line: usize,
        range: Range<usize>,
    ) where
        N: Copy + Debug + Eq + Hash,
    {
        // Split at source boundaries so a later inline or atomic sibling can
        // cover the highlight, just as it covers the source text's glyphs.
        let first = context
            .source_map
            .partition_point(|source| source.output_range.end <= range.start);
        let mut offset = range.start;
        for source in context.source_map[first..]
            .iter()
            .take_while(|source| source.output_range.start < range.end)
        {
            let start = source.output_range.start.min(range.end);
            if offset < start {
                self.push_selection_range(world, owner, owner, line, offset..start);
                offset = start;
            }
            let end = source.output_range.end.min(range.end);
            if offset < end {
                self.push_selection_range(world, owner, source.box_id, line, offset..end);
                offset = end;
            }
        }
        if offset < range.end {
            self.push_selection_range(world, owner, owner, line, offset..range.end);
        }
    }

    fn push_selection_range<N>(
        &mut self,
        world: &LayoutWorld<N>,
        owner: LayoutBoxId,
        target: LayoutBoxId,
        line: usize,
        range: Range<usize>,
    ) where
        N: Copy + Debug + Eq + Hash,
    {
        if !world.boxes[target].style.is_visible() {
            return;
        }
        let slot = self.slot(world, target);
        let entries = &mut self.entries[slot];
        if let Some(PaintOrderEvent::InlineSelection {
            owner: previous_owner,
            line: previous_line,
            end,
            ..
        }) = entries.last_mut()
            && *previous_owner == owner
            && *previous_line == line
            && *end == range.start
        {
            *end = range.end;
            return;
        }
        entries.push(PaintOrderEvent::InlineSelection {
            owner,
            line,
            start: range.start,
            end: range.end,
        });
    }

    fn order<N>(
        &self,
        world: &LayoutWorld<N>,
        id: LayoutBoxId,
        sequence: &[usize],
    ) -> (usize, usize, usize, usize)
    where
        N: Copy + Debug + Eq + Hash,
    {
        let index = self.slot(world, id);
        let rank = sequence[index];
        self.atomic_lines[index].map_or((rank, 0, rank, 0), |(owner, line)| {
            (sequence[self.slot(world, owner)], line, rank, 0)
        })
    }
}

/// CSS atomic pseudo-contexts have their own block/float/inline stages, while
/// positioned descendants and real stacking contexts escape to the enclosing
/// real stacking context. They must not inherit one flattened paint level.
pub(crate) fn build_paint_order<N>(
    world: &LayoutWorld<N>,
) -> (Vec<PaintOrderEvent>, Vec<usize>, usize)
where
    N: Copy + Debug + Eq + Hash,
{
    let mut sequence = vec![0; world.boxes.len()];
    let mut next = 0;
    assign_tree_order(world, world.root, &mut sequence, &mut next);
    let inline = InlineOrder::new(world);
    let mut events = Vec::with_capacity(world.boxes.len() * 4);
    emit_context(world, world.root, &sequence, &inline, &mut events);
    let root_end = events.len();
    // Top-layer contexts are siblings of the root. Neither ancestor effects
    // nor author z-index can reorder them with the rest of the document.
    for &id in &world.top_layer {
        emit_context(world, id, &sequence, &inline, &mut events);
    }
    (events, sequence, root_end)
}

fn assign_tree_order<N>(
    world: &LayoutWorld<N>,
    id: LayoutBoxId,
    sequence: &mut [usize],
    next: &mut usize,
) where
    N: Copy + Debug + Eq + Hash,
{
    sequence[world.boxes.index_of(id)] = *next;
    *next += 1;
    for &child in ordered_children(world, id).iter() {
        assign_tree_order(world, child, sequence, next);
    }
}

fn emit_context<N>(
    world: &LayoutWorld<N>,
    root: LayoutBoxId,
    sequence: &[usize],
    inline: &InlineOrder,
    events: &mut Vec<PaintOrderEvent>,
) where
    N: Copy + Debug + Eq + Hash,
{
    events.push(PaintOrderEvent::PushStackingContext(root));
    push_background(root, events);
    let mut flow = FlowCollection::default();
    let mut stacking = StackingDescendants::default();
    collect_contents(world, root, sequence, inline, &mut flow);
    for &child in ordered_children(world, root).iter() {
        collect_subtree(world, child, sequence, inline, &mut flow, &mut stacking);
    }
    stacking
        .negative
        .sort_by_key(|context| (context.z_index, context.sequence));
    stacking
        .positive
        .sort_by_key(|context| (context.z_index, context.sequence));
    for context in stacking.negative {
        emit_context(world, context.id, sequence, inline, events);
    }
    let outlines = std::mem::take(&mut flow.outlines);
    emit_flow(world, flow, sequence, inline, events);
    emit_entries(world, stacking.positioned, sequence, inline, events);
    for context in stacking.positive {
        emit_context(world, context.id, sequence, inline, events);
    }
    events.extend(outlines.into_iter().map(PaintOrderEvent::BoxOutline));
    events.push(PaintOrderEvent::BoxOutline(root));
    events.push(PaintOrderEvent::PopStackingContext(root));
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    TopLayer,
    Context(i32),
    Positioned,
    Float,
    Atomic,
    Flow,
}

pub(crate) fn role<N: Copy + Debug + Eq + Hash>(world: &LayoutWorld<N>, id: LayoutBoxId) -> Role {
    let b = &world.boxes[id];
    let item = is_flex_or_grid_item(world, id);
    if b.style.is_in_top_layer() {
        Role::TopLayer
    } else if b.creates_stacking_context(false, item) {
        Role::Context(b.style.applied_z_index(item).unwrap_or(0))
    } else if b.style.position() != LayoutPosition::Static {
        Role::Positioned
    } else if b.style.is_floated() && !item {
        Role::Float
    } else if item || (b.inline_context_owner.is_some() && !b.inline_flattened) {
        Role::Atomic
    } else {
        Role::Flow
    }
}

fn collect_subtree<N>(
    world: &LayoutWorld<N>,
    id: LayoutBoxId,
    sequence: &[usize],
    inline: &InlineOrder,
    flow: &mut FlowCollection,
    stacking: &mut StackingDescendants,
) where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &world.boxes[id];
    let role = role(world, id);
    if role == Role::TopLayer {
        return;
    }
    if let Role::Context(z_index) = role {
        let context = ChildContext {
            id,
            z_index,
            sequence: sequence[inline.slot(world, id)],
        };
        match context.z_index.cmp(&0) {
            std::cmp::Ordering::Less => stacking.negative.push(context),
            std::cmp::Ordering::Equal => stacking.positioned.push(PaintEntry {
                order: (context.sequence, 0, context.sequence, 0),
                kind: PaintEntryKind::Context(id),
            }),
            std::cmp::Ordering::Greater => stacking.positive.push(context),
        }
        return;
    }
    if role != Role::Flow {
        let positioned = role == Role::Positioned;
        let floated = role == Role::Float;
        let mut local = FlowCollection::default();
        collect_contents(world, id, sequence, inline, &mut local);
        for &child in ordered_children(world, id).iter() {
            collect_subtree(world, child, sequence, inline, &mut local, stacking);
        }
        let entry = PaintEntry {
            order: if positioned || floated {
                (
                    sequence[inline.slot(world, id)],
                    0,
                    sequence[inline.slot(world, id)],
                    0,
                )
            } else {
                inline.order(world, id, sequence)
            },
            kind: PaintEntryKind::Group {
                root: id,
                flow: Box::new(local),
            },
        };
        if positioned {
            stacking.positioned.push(entry);
        } else if floated {
            flow.floats.push(entry);
        } else {
            flow.inline_contents.push(entry);
        }
        return;
    }
    if !layout_box.inline_flattened {
        flow.block_backgrounds.push(id);
    }
    collect_contents(world, id, sequence, inline, flow);
    flow.outlines.push(id);
    for &child in ordered_children(world, id).iter() {
        collect_subtree(world, child, sequence, inline, flow, stacking);
    }
}

fn collect_contents<N>(
    world: &LayoutWorld<N>,
    id: LayoutBoxId,
    sequence: &[usize],
    inline: &InlineOrder,
    flow: &mut FlowCollection,
) where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &world.boxes[id];
    let tree_order = sequence[inline.slot(world, id)];
    if !layout_box.inline_flattened {
        flow.inline_contents.push(PaintEntry::event(
            PaintOrderEvent::BoxContents(id),
            tree_order,
        ));
    }
    if layout_box.inline_layout.is_some() && !inline.split[inline.slot(world, id)] {
        let mut entry = PaintEntry::event(PaintOrderEvent::InlineContents(id), tree_order);
        entry.order.3 = 1;
        flow.inline_contents.push(entry);
        let mut text = PaintEntry::event(PaintOrderEvent::BoxText(id), tree_order);
        text.order.3 = 2;
        flow.inline_contents.push(text);
    }
    if inline.split[inline.slot(world, id)]
        && layout_box
            .inline_layout
            .as_ref()
            .is_some_and(|context| matches!(context.selection, Some(InlineSelection::Caret { .. })))
    {
        // Like Blink's bar caret foreground pass, paint once after the IFC's
        // in-flow contents. A caret does not require a drawable glyph run.
        flow.inline_contents.push(PaintEntry {
            order: (tree_order, usize::MAX, usize::MAX, 0),
            kind: PaintEntryKind::Event(PaintOrderEvent::BoxCaret(id)),
        });
    }
    for event in &inline.entries[inline.slot(world, id)] {
        let (owner, line, item) = match *event {
            PaintOrderEvent::InlineBox { owner, fragment } => (
                owner,
                world.boxes[owner]
                    .inline_layout
                    .as_ref()
                    .unwrap()
                    .fragments
                    .boxes[fragment]
                    .line_index,
                0,
            ),
            PaintOrderEvent::InlineText { owner, line, item } => (owner, line, item + 1),
            // Backgrounds precede the source's glyphs; sibling tree order is
            // still shared with inline fragments and atomic groups.
            PaintOrderEvent::InlineSelection { owner, line, .. } => (owner, line, 0),
            _ => unreachable!(),
        };
        flow.inline_contents.push(PaintEntry {
            order: (sequence[inline.slot(world, owner)], line, tree_order, item),
            kind: PaintEntryKind::Event(*event),
        });
    }
    if world.collapsed_table_borders.contains_key(&id) {
        flow.table_collapsed_borders.push(id);
    }
}

fn push_background(id: LayoutBoxId, events: &mut Vec<PaintOrderEvent>) {
    events.push(PaintOrderEvent::BoxOutsetShadow(id));
    events.push(PaintOrderEvent::BoxBackground(id));
}

fn emit_flow<N>(
    world: &LayoutWorld<N>,
    flow: FlowCollection,
    sequence: &[usize],
    inline: &InlineOrder,
    events: &mut Vec<PaintOrderEvent>,
) where
    N: Copy + Debug + Eq + Hash,
{
    for id in flow.block_backgrounds {
        push_background(id, events);
    }
    events.extend(
        flow.table_collapsed_borders
            .into_iter()
            .map(PaintOrderEvent::TableCollapsedBorders),
    );
    emit_entries(world, flow.floats, sequence, inline, events);
    emit_entries(world, flow.inline_contents, sequence, inline, events);
    events.extend(flow.outlines.into_iter().map(PaintOrderEvent::BoxOutline));
}

fn emit_entries<N>(
    world: &LayoutWorld<N>,
    mut entries: Vec<PaintEntry>,
    sequence: &[usize],
    inline: &InlineOrder,
    events: &mut Vec<PaintOrderEvent>,
) where
    N: Copy + Debug + Eq + Hash,
{
    entries.sort_by_key(|entry| entry.order);
    for entry in entries {
        match entry.kind {
            PaintEntryKind::Event(event) => events.push(event),
            PaintEntryKind::Group { root, flow } => {
                push_background(root, events);
                emit_flow(world, *flow, sequence, inline, events);
                events.push(PaintOrderEvent::EndBoxGroup(root));
            }
            PaintEntryKind::Context(id) => emit_context(world, id, sequence, inline, events),
        }
    }
}

pub(crate) fn is_flex_or_grid_item<N>(world: &LayoutWorld<N>, id: LayoutBoxId) -> bool
where
    N: Copy + Debug + Eq + Hash,
{
    world.boxes[id].parent.is_some_and(|parent| {
        let display = world.boxes[parent].style.display();
        display.is_flex_container() || display.is_grid_container()
    })
}

fn ordered_children<N>(world: &LayoutWorld<N>, id: LayoutBoxId) -> Cow<'_, [LayoutBoxId]>
where
    N: Copy + Debug + Eq + Hash,
{
    let layout_box = &world.boxes[id];
    let display = layout_box.style.display();
    if !display.is_flex_container() && !display.is_grid_container() {
        return Cow::Borrowed(&layout_box.children);
    }
    let mut children = layout_box.children.clone();
    children.sort_by_key(|child| {
        let child = &world.boxes[*child];
        if matches!(
            child.style.position(),
            LayoutPosition::Absolute | LayoutPosition::Fixed
        ) {
            0
        } else {
            child.style.order()
        }
    });
    Cow::Owned(children)
}
