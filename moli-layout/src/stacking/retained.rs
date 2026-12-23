//! A positioned child belongs to a CSS stacking context, not its parent's
//! paint range. Own closed stacking contexts separately from the fixed phases.
use super::*;
use std::collections::HashMap;

#[derive(PartialEq, Eq)]
struct OrderNode {
    id: LayoutBoxId,
    parent: Option<LayoutBoxId>,
    role: Role,
    flattened: bool,
    inline: bool,
    borders: bool,
    atomic: Option<(LayoutBoxId, usize)>,
    mixed: bool,
    caret: bool,
    runs: Vec<(PaintOrderEvent, usize)>,
}

pub(crate) struct OrderEdit {
    nodes: Vec<OrderNode>,
    top_layer: Vec<LayoutBoxId>,
    closed: bool,
}

fn collect<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    id: LayoutBoxId,
    nodes: &mut Vec<OrderNode>,
) {
    let b = &world.boxes[id];
    nodes.push(OrderNode {
        id,
        parent: b.parent,
        role: role(world, id),
        flattened: b.inline_flattened,
        inline: b.inline_layout.is_some(),
        borders: world.collapsed_table_borders.contains_key(&id),
        atomic: None,
        mixed: false,
        caret: false,
        runs: Vec::new(),
    });
    for &child in ordered_children(world, id).iter() {
        collect(world, child, nodes);
    }
}

pub(crate) struct PaintGroup {
    root: LayoutBoxId,
    key: (i32, usize),
    count: usize,
    pub(crate) slot: usize,
    pub(crate) events: Box<[PaintOrderEvent]>,
}

#[derive(Default)]
struct Slots {
    before: Vec<((i32, usize), usize)>,
    end: usize,
}

#[derive(Default)]
pub(crate) struct OrderIndex {
    sequence: Vec<usize>,
    interior_probes: Vec<LayoutBoxId>,
    contexts: HashMap<LayoutBoxId, Slots>,
    top_layer: Slots,
    // A block flow participates in three non-contiguous painting phases.
    // Only track anchors for actual numeric relayout boundaries.
    flows: HashMap<LayoutBoxId, [usize; 3]>,
    pub(crate) groups: Vec<PaintGroup>,
}

impl OrderIndex {
    pub(crate) fn base_len(&self) -> usize {
        self.sequence.len()
    }
    pub(crate) fn build<N: Copy + Debug + Eq + Hash>(
        &mut self,
        world: &LayoutWorld<N>,
        events: &[PaintOrderEvent],
        sequence: Vec<usize>,
    ) {
        use PaintOrderEvent::*;
        self.sequence = sequence;
        // A fresh numeric solve appends unpainted static-position probes.
        // A scoped solve may keep them in front of newer formatting boxes.
        // Trim only a trailing run, preserving every real box's dense slot.
        if let Some(tree) = &world.numeric_tree
            && tree.static_placeholder_count() != 0
        {
            while let Some(i) = self.sequence.len().checked_sub(1)
                && world.boxes[i].parent.is_none()
                && world.boxes.id_at(i) != world.root
            {
                self.sequence.pop();
            }
            self.interior_probes.extend(
                tree.positioned_static_placeholders()
                    .filter(|&id| world.boxes.index_of(id) < self.sequence.len()),
            );
        }
        let mut stack: Vec<(LayoutBoxId, Slots)> = Vec::new();
        self.top_layer.end = events.len();
        for (i, &event) in events.iter().enumerate() {
            match event {
                BoxBackground(id)
                    if world
                        .relayout_boundaries
                        .as_ref()
                        .is_some_and(|b| b.get(id).is_some())
                        && role(world, id) == Role::Flow =>
                {
                    self.flows.insert(id, [i + 1, 0, 0]);
                }
                BoxContents(id) | BoxOutline(id) if !self.flows.is_empty() => {
                    if let Some(anchors) = self.flows.get_mut(&id) {
                        anchors[if matches!(event, BoxContents(_)) {
                            1
                        } else {
                            2
                        }] = i + 1;
                    }
                }
                PushStackingContext(id) => {
                    if stack.is_empty() && id != world.root {
                        self.top_layer
                            .before
                            .push(((0, self.sequence[world.boxes.index_of(id)]), i));
                    } else if let Some((_, parent)) = stack.last_mut()
                        && let Role::Context(z) = role(world, id)
                        && z >= 0
                    {
                        parent
                            .before
                            .push(((z, self.sequence[world.boxes.index_of(id)]), i));
                    }
                    stack.push((id, Slots::default()));
                }
                PopStackingContext(id) => {
                    let (owner, mut slots) = stack.pop().unwrap();
                    debug_assert_eq!(owner, id);
                    let mut end = i;
                    while matches!(events[end - 1], BoxOutline(_) | Scrollbar(_)) {
                        end -= 1;
                    }
                    slots.end = end;
                    self.contexts.insert(id, slots);
                }
                BoxOutsetShadow(id) if role(world, id) == Role::Positioned => {
                    stack
                        .last_mut()
                        .unwrap()
                        .1
                        .before
                        .push(((0, self.sequence[world.boxes.index_of(id)]), i));
                }
                _ => {}
            }
        }
    }
    /// Top-layer and positive contexts that own a complete storage suffix
    /// can use the same sequence from first publication through removal.
    /// Base events retain the permanent phases, including trailing outlines.
    pub(crate) fn group_contexts<N: Copy + Debug + Eq + Hash>(
        &mut self,
        world: &LayoutWorld<N>,
        events: &mut Vec<PaintOrderEvent>,
        last_clip: Option<usize>,
    ) {
        use PaintOrderEvent::*;
        let Some(document) = self.contexts.get_mut(&world.root) else {
            return;
        };
        let top_layer = !self.top_layer.before.is_empty();
        let root = if top_layer {
            &mut self.top_layer
        } else {
            document
        };
        let mut end = root.end;
        let mut base = self.sequence.len();
        for &((z, sequence), start) in root.before.iter().rev() {
            let PushStackingContext(id) = events[start] else {
                break;
            };
            let first = world.boxes.index_of(id);
            if (!top_layer && (z <= 0 || !world.boxes[id].style.is_absolute_positioned()))
                || first >= base
                || last_clip.is_some_and(|clip| clip >= first)
                || events[end - 1] != PopStackingContext(id)
                || events[start..end]
                    .iter()
                    .any(|e| matches!(e, InlineBox { .. } | InlineText { .. }))
            {
                break;
            }
            // Verify both directions. A numeric probe, a sibling, or a child
            // stored outside this interval keeps the entire context fixed.
            let inside = |child| (first..base).contains(&world.boxes.index_of(child));
            if (first..base).any(|i| {
                let b = &world.boxes[i];
                (i != first && !b.parent.is_some_and(inside))
                    || b.children.iter().any(|&child| !inside(child))
            }) {
                break;
            }
            for i in first..base {
                self.flows.remove(&world.boxes.id_at(i));
            }
            self.groups.push(PaintGroup {
                root: id,
                key: (z, sequence),
                count: base - first,
                slot: 0,
                events: events[start..end].into(),
            });
            (base, end) = (first, start);
        }
        if self.groups.is_empty() {
            return;
        }
        self.groups.reverse();
        // A closed subtree is one contiguous interval in CSS pre-order.
        // Adjacent intervals share the same predecessor in the fixed stream,
        // even when z-index puts the two groups in a different paint order.
        let mut preorder: Vec<_> = self.groups.iter_mut().collect();
        preorder.sort_unstable_by_key(|group| group.key.1);
        let mut next = 0;
        let mut predecessor = 0;
        for group in preorder {
            if group.key.1 != next {
                predecessor = group.key.1 - 1;
            }
            next = group.key.1 + group.count;
            group.slot = end;
            group.key.1 = predecessor;
        }
        for [_, _, outline] in self.flows.values_mut() {
            if *outline > root.end {
                *outline -= root.end - end;
            }
        }
        events.drain(end..root.end);
        root.end = end;
        root.before.truncate(root.before.len() - self.groups.len());
        self.contexts.retain(|_, slots| slots.end <= end);
        self.sequence.truncate(base);
    }
}

impl OrderEdit {
    pub(crate) fn new<N: Copy + Debug + Eq + Hash>(
        world: &LayoutWorld<N>,
        roots: impl IntoIterator<Item = LayoutBoxId>,
    ) -> Self {
        Self::snapshot(world, roots).0
    }

    fn snapshot<N: Copy + Debug + Eq + Hash>(
        world: &LayoutWorld<N>,
        roots: impl IntoIterator<Item = LayoutBoxId>,
    ) -> (Self, InlineOrder) {
        let mut nodes = Vec::new();
        for root in roots {
            collect(world, root, &mut nodes);
        }
        let slots = nodes.iter().enumerate().map(|(i, b)| (b.id, i)).collect();
        let inline = InlineOrder::collect(world, nodes.iter().map(|b| b.id), Some(slots));
        // The extra slot collects references outside the formatting context.
        let closed =
            inline.atomic_lines[nodes.len()].is_none() && inline.entries[nodes.len()].is_empty();
        for (i, b) in nodes.iter_mut().enumerate() {
            b.atomic = inline.atomic_lines[i];
            b.mixed = inline.split[i];
            b.caret = b.mixed
                && world.boxes[b.id]
                    .inline_layout
                    .as_ref()
                    .is_some_and(|c| matches!(c.selection, Some(InlineSelection::Caret { .. })));
            for &event in &inline.entries[i] {
                let line = match event {
                    PaintOrderEvent::InlineBox { owner, fragment } => {
                        world.boxes[owner]
                            .inline_layout
                            .as_ref()
                            .unwrap()
                            .fragments
                            .boxes[fragment]
                            .line_index
                    }
                    _ => 0,
                };
                b.runs.push((event, line));
            }
        }
        (
            Self {
                nodes,
                top_layer: world.top_layer.clone(),
                closed,
            },
            inline,
        )
    }

    pub(crate) fn change<N: Copy + Debug + Eq + Hash>(
        &mut self,
        world: &LayoutWorld<N>,
        roots: &[LayoutBoxId],
        index: &mut OrderIndex,
        events: &[PaintOrderEvent],
        prefix: usize,
    ) -> Option<usize> {
        let (updated, inline) = Self::snapshot(world, roots.iter().copied());
        if !self.closed || !updated.closed {
            return None;
        }
        let old = &self.nodes;
        let nodes = &updated.nodes;
        let start = old.iter().zip(nodes).take_while(|(a, b)| a == b).count();
        let base = index.sequence.len();
        if prefix < base
            || index
                .interior_probes
                .iter()
                .any(|&id| world.boxes.get(id).is_none())
        {
            return None;
        }
        if start == old.len() && start == nodes.len() {
            if self.top_layer != updated.top_layer {
                return None;
            }
            // Rebuilding probes also reprojects any inserted groups that
            // moved in storage. Never reassign ranks without their records.
            return if prefix == world.len() {
                Some(prefix)
            } else if prefix + world.numeric_tree.as_ref()?.static_placeholder_count()
                == world.len()
            {
                Some(base)
            } else {
                None
            };
        }
        // A changed order needs a single contiguous insertion or removal.
        // Disjoint roots share the index only while all their orders match.
        if roots.len() > 1 {
            return None;
        }
        let root = roots.first().copied();
        // A root edit can replace an entire top-layer context, even with
        // another of exactly the same size. Its paint order is independent
        // of both formatting parents. Other edits need a stable ancestor.
        let (removed, inserted) = if start == 0 {
            if old
                .first()
                .into_iter()
                .chain(nodes.first())
                .any(|b| b.role != Role::TopLayer)
            {
                return None;
            }
            (old.len(), nodes.len())
        } else {
            (
                old.len().saturating_sub(nodes.len()),
                nodes.len().saturating_sub(old.len()),
            )
        };
        let count = base - index.interior_probes.len()
            + index.groups.iter().map(|g| g.count).sum::<usize>();
        let current = world.len() - world.numeric_tree.as_ref()?.static_placeholder_count();
        if old[start + removed..] != nodes[start + inserted..]
            || current + removed != count + inserted
        {
            return None;
        }
        if removed != 0 {
            let retired = &old[start..start + removed];
            let id = retired[0].id;
            if !index
                .groups
                .iter()
                .any(|g| g.root == id && g.count == removed)
                || retired.iter().any(|n| world.boxes.get(n.id).is_some())
            {
                return None;
            }
            index.groups.retain(|g| g.root != id);
            self.top_layer.retain(|&root| root != id);
        }
        if inserted == 0 {
            return (self.top_layer == updated.top_layer).then_some(base);
        }
        if nodes[start..start + inserted]
            .iter()
            .any(|b| world.boxes.index_of(b.id) < base)
        {
            return None;
        }
        let node = &nodes[start];
        let top_layer = node.role == Role::TopLayer;
        if top_layer {
            // A newly opened context follows the entire existing stack.
            // A previously hidden entry can instead appear in the middle.
            if updated.top_layer.split_last() != Some((&node.id, self.top_layer.as_slice())) {
                return None;
            }
        } else if self.top_layer != updated.top_layer {
            return None;
        }
        if node.role == Role::Flow {
            // Derive each insertion point from the same three phases used by
            // emit_flow. Require an unbroken run of simple block siblings.
            use PaintOrderEvent::*;
            let root = root?;
            if inserted != 1
                || !index.groups.is_empty()
                || nodes.iter().any(|b| {
                    b.role != Role::Flow
                        || b.inline
                        || b.flattened
                        || b.borders
                        || (b.id != root && b.parent != Some(root))
                })
            {
                return None;
            }
            let mut slots = *index.flows.get(&root)?;
            for child in &nodes[1..start] {
                let [background, content, outline] = slots;
                if events.get(background..background + 2)?
                    != [BoxOutsetShadow(child.id), BoxBackground(child.id)]
                    || *events.get(content)? != BoxContents(child.id)
                    || *events.get(outline)? != BoxOutline(child.id)
                {
                    return None;
                }
                slots = [background + 2, content + 1, outline + 1];
            }
            if !(0 < slots[0] && slots[0] <= slots[1] && slots[1] <= slots[2]) {
                return None;
            }
            for (i, added) in [
                vec![BoxOutsetShadow(node.id), BoxBackground(node.id)],
                vec![BoxContents(node.id)],
                vec![BoxOutline(node.id)],
            ]
            .into_iter()
            .enumerate()
            {
                index.groups.push(PaintGroup {
                    root: node.id,
                    key: (0, 0),
                    count: usize::from(i == 0),
                    slot: slots[i],
                    events: added.into_boxed_slice(),
                });
            }
            return Some(base);
        }
        if (!top_layer && !world.boxes[node.id].style.is_absolute_positioned())
            || nodes[start + 1..start + inserted]
                .iter()
                .any(|b| b.parent.is_none_or(|p| inline.slot(world, p) < start))
        {
            return None;
        }
        let sequence = (0..nodes.len()).collect::<Vec<_>>();
        let mut added = Vec::new();
        if matches!(node.role, Role::TopLayer | Role::Context(_)) {
            emit_context(world, node.id, &sequence, &inline, &mut added);
        } else {
            let mut stacking = StackingDescendants::default();
            collect_subtree(
                world,
                node.id,
                &sequence,
                &inline,
                &mut FlowCollection::default(),
                &mut stacking,
            );
            if !stacking.negative.is_empty() || !stacking.positive.is_empty() {
                return None;
            }
            emit_entries(world, stacking.positioned, &sequence, &inline, &mut added);
        }
        // Mixed inline events carry line-local references to the containing
        // stream. Only closed groups can own their events independently.
        if added.iter().any(|e| {
            matches!(
                e,
                PaintOrderEvent::InlineBox { .. } | PaintOrderEvent::InlineText { .. }
            )
        }) {
            return None;
        }
        if top_layer {
            index.groups.push(PaintGroup {
                root: node.id,
                key: (0, 0),
                count: inserted,
                slot: events.len(),
                events: added.into_boxed_slice(),
            });
            return Some(base);
        }
        let mut context = node.parent?;
        while context != world.root
            && !matches!(role(world, context), Role::Context(_) | Role::TopLayer)
        {
            context = world.boxes[context].parent?;
        }
        let z = match node.role {
            Role::Context(z) if z >= 0 => z,
            Role::Positioned => 0,
            _ => return None,
        };
        let bucket = index.contexts.get(&context)?;
        // The retained prefix has the same pre-order. The new group follows
        // its predecessor and precedes any existing entry of the next rank.
        let predecessor = nodes[..start]
            .iter()
            .rev()
            .find_map(|b| index.sequence.get(world.boxes.index_of(b.id)).copied())?;
        let key = (z, predecessor);
        let slot = bucket
            .before
            .iter()
            .find(|(other, _)| *other > key)
            .map_or(bucket.end, |&(_, i)| i);
        // Equal-z siblings may share a gap in the original sequence. Resolve
        // that tie using the new tree order, including reinsertions.
        let mut at = index
            .groups
            .partition_point(|g| (g.slot, g.key) < (slot, key));
        while let Some(group) = index.groups.get(at)
            && (group.slot, group.key) == (slot, key)
        {
            if nodes.iter().position(|n| n.id == group.root)? > start {
                break;
            }
            at += 1;
        }
        index.groups.insert(
            at,
            PaintGroup {
                root: node.id,
                key,
                count: inserted,
                slot,
                events: added.into_boxed_slice(),
            },
        );
        Some(base)
    }
}
