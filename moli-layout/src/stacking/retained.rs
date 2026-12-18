//! A positioned child belongs to a CSS stacking context, not its parent's
//! paint range. Index insertion points once and retain the original stream.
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
    root: LayoutBoxId,
    nodes: Vec<OrderNode>,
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

pub(crate) struct Insertion {
    root: LayoutBoxId,
    key: (i32, usize),
    count: usize,
    pub(crate) slot: usize,
    pub(crate) events: Vec<PaintOrderEvent>,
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
    // A block flow participates in three non-contiguous painting phases.
    // Only track anchors for actual numeric relayout boundaries.
    flows: HashMap<LayoutBoxId, [usize; 3]>,
    pub(crate) insertions: Vec<Insertion>,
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
                    if let Some((_, parent)) = stack.last_mut()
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
}

impl OrderEdit {
    pub(crate) fn new<N: Copy + Debug + Eq + Hash>(
        world: &LayoutWorld<N>,
        root: LayoutBoxId,
    ) -> Self {
        Self::snapshot(world, root).0
    }

    /// If capture starts with visible overlays, their paint events already
    /// belong to the initial stream. Give those groups the same lifetime as
    /// later insertions. Require a closed run in both storage and paint order.
    pub(crate) fn separate_contexts<N: Copy + Debug + Eq + Hash>(
        &self,
        world: &LayoutWorld<N>,
        index: &mut OrderIndex,
        events: &mut Vec<PaintOrderEvent>,
        last_clip: Option<usize>,
    ) -> Option<usize> {
        use PaintOrderEvent::*;
        if !self.closed || !index.insertions.is_empty() {
            return None;
        }
        let root = index.contexts.get_mut(&world.root)?;
        let mut end = root.end;
        let mut base = index.sequence.len();
        let mut limit = self.nodes.len();
        let mut groups = Vec::new();
        for &((z, _), start) in root.before.iter().rev() {
            let PushStackingContext(id) = events[start] else {
                break;
            };
            let first = world.boxes.index_of(id);
            if z <= 0
                || !world.boxes[id].style.is_absolute_positioned()
                || events[end - 1] != PopStackingContext(id)
                || first >= base
                || last_clip.is_some_and(|clip| clip >= first)
            {
                break;
            }
            let Some(pos) = self.nodes[..limit].iter().rposition(|b| b.id == id) else {
                break;
            };
            let count = base - first;
            if pos == 0 || pos + count > limit || (!groups.is_empty() && pos + count != limit) {
                break;
            }
            // In preorder a complete subtree consumes one pending child per
            // node. Neither a sibling nor a static probe can fill a hole.
            let mut pending = 1;
            let members = &self.nodes[pos..pos + count];
            if members.iter().any(|b| {
                if pending == 0 || b.mixed || !(first..base).contains(&world.boxes.index_of(b.id)) {
                    return true;
                }
                pending = pending - 1 + world.boxes[b.id].children.len();
                false
            }) || pending != 0
            {
                break;
            }
            groups.push((id, z, start..end, pos, count));
            (base, end, limit) = (first, start, pos);
        }
        if groups.is_empty() {
            return None;
        }
        let prev = world.boxes.index_of(self.nodes[limit - 1].id);
        let predecessor = *index.sequence.get(..base)?.get(prev)?;
        for (root, z, range, pos, count) in groups.into_iter().rev() {
            for node in &self.nodes[pos..pos + count] {
                index.flows.remove(&node.id);
            }
            index.insertions.push(Insertion {
                root,
                key: (z, predecessor),
                count,
                slot: end,
                events: events[range].to_vec(),
            });
        }
        // Only deferred outlines and root controls follow the positive
        // contexts. Earlier anchors and all surviving hit ranks stay valid.
        for [_, _, outline] in index.flows.values_mut() {
            if *outline > root.end {
                *outline -= root.end - end;
            }
        }
        events.drain(end..root.end);
        root.end = end;
        root.before
            .truncate(root.before.len() - index.insertions.len());
        index.contexts.retain(|_, slots| slots.end <= end);
        index.sequence.truncate(base);
        Some(end)
    }

    fn snapshot<N: Copy + Debug + Eq + Hash>(
        world: &LayoutWorld<N>,
        root: LayoutBoxId,
    ) -> (Self, InlineOrder) {
        let mut nodes = Vec::new();
        collect(world, root, &mut nodes);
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
                root,
                nodes,
                closed,
            },
            inline,
        )
    }

    pub(crate) fn change<N: Copy + Debug + Eq + Hash>(
        &self,
        world: &LayoutWorld<N>,
        index: &mut OrderIndex,
        events: &[PaintOrderEvent],
        prefix: usize,
    ) -> Option<usize> {
        let (updated, inline) = Self::snapshot(world, self.root);
        if !self.closed || !updated.closed {
            return None;
        }
        let old = &self.nodes;
        let nodes = &updated.nodes;
        let start = old.iter().zip(nodes).take_while(|(a, b)| a == b).count();
        let delta = old.len().abs_diff(nodes.len());
        let base = index.sequence.len();
        if prefix < base
            || index
                .interior_probes
                .iter()
                .any(|&id| world.boxes.get(id).is_none())
        {
            return None;
        }
        if delta == 0 {
            if old != nodes {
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
        // Only the inserted groups may have changed dense slots. Their
        // events refer to stable handles and survive removal of a sibling.
        if start == 0 {
            return None;
        }
        let count = base - index.interior_probes.len()
            + index.insertions.iter().map(|g| g.count).sum::<usize>();
        let current = world.len() - world.numeric_tree.as_ref()?.static_placeholder_count();
        if nodes.len() < old.len() {
            let removed = &old[start..start + delta];
            let retired = index
                .insertions
                .iter()
                .position(|g| g.root == removed[0].id && g.count == delta)?;
            if old[start + delta..] != nodes[start..]
                || current + delta != count
                || removed.iter().any(|n| world.boxes.get(n.id).is_some())
            {
                return None;
            }
            let root = index.insertions[retired].root;
            index.insertions.retain(|g| g.root != root);
            return Some(base);
        }
        if old[start..] != nodes[start + delta..]
            || current != count + delta
            || nodes[start..start + delta]
                .iter()
                .any(|b| world.boxes.index_of(b.id) < base)
        {
            return None;
        }
        let node = &nodes[start];
        if node.role == Role::Flow {
            // Derive each insertion point from the same three phases used by
            // emit_flow. Require an unbroken run of simple block siblings.
            use PaintOrderEvent::*;
            if delta != 1
                || !index.insertions.is_empty()
                || nodes.iter().any(|b| {
                    b.role != Role::Flow
                        || b.inline
                        || b.flattened
                        || b.borders
                        || (b.id != self.root && b.parent != Some(self.root))
                })
            {
                return None;
            }
            let mut slots = *index.flows.get(&self.root)?;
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
                index.insertions.push(Insertion {
                    root: node.id,
                    key: (0, 0),
                    count: usize::from(i == 0),
                    slot: slots[i],
                    events: added,
                });
            }
            return Some(base);
        }
        if !world.boxes[node.id].style.is_absolute_positioned()
            || nodes[start + 1..start + delta]
                .iter()
                .any(|b| b.parent.is_none_or(|p| inline.slot(world, p) < start))
        {
            return None;
        }
        let mut context = node.parent?;
        while context != world.root && !matches!(role(world, context), Role::Context(_)) {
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
        let slot = bucket
            .before
            .iter()
            .find(|(key, _)| *key > (z, predecessor))
            .map_or(bucket.end, |&(_, i)| i);
        let sequence = (0..nodes.len()).collect::<Vec<_>>();
        let mut added = Vec::new();
        if z > 0 {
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
        let key = (z, predecessor);
        // Equal-z siblings may share a gap in the original sequence. Resolve
        // that tie using the new tree order, including reinsertions.
        let mut at = index
            .insertions
            .partition_point(|g| (g.slot, g.key) < (slot, key));
        while let Some(group) = index.insertions.get(at)
            && (group.slot, group.key) == (slot, key)
        {
            if nodes.iter().position(|n| n.id == group.root)? > start {
                break;
            }
            at += 1;
        }
        index.insertions.insert(
            at,
            Insertion {
                root: node.id,
                key,
                count: delta,
                slot,
                events: added,
            },
        );
        Some(base)
    }
}
