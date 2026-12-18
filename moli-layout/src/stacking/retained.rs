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
    pub(crate) root: LayoutBoxId,
    pub(crate) slot: usize,
    pub(crate) events: Vec<PaintOrderEvent>,
}

pub(crate) enum OrderChange {
    Keep,
    Insert(Insertion),
    Remove,
}

#[derive(Default)]
struct Slots {
    before: Vec<((i32, usize), usize)>,
    end: usize,
}

#[derive(Default)]
pub(crate) struct OrderIndex {
    sequence: Vec<usize>,
    contexts: HashMap<LayoutBoxId, Slots>,
    pub(crate) insertion: Option<Insertion>,
}

impl OrderIndex {
    pub(crate) fn build<N: Copy + Debug + Eq + Hash>(
        &mut self,
        world: &LayoutWorld<N>,
        events: &[PaintOrderEvent],
        sequence: Vec<usize>,
    ) {
        use PaintOrderEvent::*;
        self.sequence = sequence;
        // Static-position probes follow the formatting boxes in storage.
        // They are recreated by the numeric pass and have no paint rank.
        if let Some(tree) = &world.numeric_tree {
            self.sequence
                .truncate(world.len() - tree.static_placeholder_count());
        }
        let mut stack: Vec<(LayoutBoxId, Slots)> = Vec::new();
        for (i, &event) in events.iter().enumerate() {
            match event {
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
        index: &OrderIndex,
        prefix: usize,
    ) -> Option<OrderChange> {
        let (updated, inline) = Self::snapshot(world, self.root);
        if !self.closed || !updated.closed {
            return None;
        }
        let old = &self.nodes;
        let nodes = &updated.nodes;
        let start = old.iter().zip(nodes).take_while(|(a, b)| a == b).count();
        let delta = old.len().abs_diff(nodes.len());
        if delta == 0 {
            // The numeric tree may have been rebuilt just to change an
            // automatic inset. Its regenerated probes have no paint ranks.
            return (old == nodes
                && (prefix == world.len()
                    || prefix + world.numeric_tree.as_ref()?.static_placeholder_count()
                        == world.len()))
            .then_some(OrderChange::Keep);
        }
        if nodes.len() < old.len() {
            let removed = &old[start..start + delta];
            return (old[start + delta..] == nodes[start..]
                && removed[0].id == index.insertion.as_ref()?.root
                && prefix == index.sequence.len()
                && prefix + world.numeric_tree.as_ref()?.static_placeholder_count()
                    == world.len()
                && removed.iter().all(|n| world.boxes.get(n.id).is_none()))
            .then_some(OrderChange::Remove);
        }
        if old[start..] != nodes[start + delta..]
            || start == 0
            || index.insertion.is_some()
            || index.sequence.len() != prefix
            || nodes[start..start + delta]
                .iter()
                .any(|b| world.boxes.index_of(b.id) < prefix)
        {
            return None;
        }
        let node = &nodes[start];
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
        let predecessor = index.sequence[world.boxes.index_of(nodes[start - 1].id)];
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
        Some(OrderChange::Insert(Insertion {
            root: node.id,
            slot,
            events: added,
        }))
    }
}
