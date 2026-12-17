//! A positioned subtree has a different paint slot than its DOM range.
//! Reuse a sorted sequence only if the surviving stacking inputs match.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
struct OrderNode {
    id: LayoutBoxId,
    parent: Option<LayoutBoxId>,
    role: Role,
    flattened: bool,
    inline: bool,
    borders: bool,
}

// Scoped reconstruction can change the order of its in-flow children even
// when all of their handles survive. Compare the ordered formatting subtree,
// and account separately for atomic baselines and mixed-IFC paint entries.
pub(crate) struct OrderEdit {
    root: LayoutBoxId,
    nodes: Vec<OrderNode>,
}

#[derive(Default, PartialEq)]
pub(crate) struct MixedOrder {
    owners: Vec<(LayoutBoxId, bool)>,
    atoms: Vec<(LayoutBoxId, LayoutBoxId, usize)>,
    runs: Vec<(LayoutBoxId, PaintOrderEvent, usize)>,
}

impl MixedOrder {
    fn new<N: Copy + Debug + Eq + Hash>(world: &LayoutWorld<N>, inline: &InlineOrder) -> Self {
        let mut result = Self::default();
        for index in 0..world.len() {
            if inline.split[index] {
                let id = world.boxes.id_at(index);
                let caret = world.boxes[id]
                    .inline_layout
                    .as_ref()
                    .is_some_and(|c| matches!(c.selection, Some(InlineSelection::Caret { .. })));
                result.owners.push((id, caret));
            }
            if let Some((owner, line)) = inline.atomic_lines[index] {
                result.atoms.push((world.boxes.id_at(index), owner, line));
            }
            for &event in &inline.entries[index] {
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
                result.runs.push((world.boxes.id_at(index), event, line));
            }
        }
        result
    }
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
    });
    for &child in ordered_children(world, id).iter() {
        collect(world, child, nodes);
    }
}

impl OrderEdit {
    pub(crate) fn new<N: Copy + Debug + Eq + Hash>(
        world: &LayoutWorld<N>,
        root: LayoutBoxId,
    ) -> Self {
        let mut nodes = Vec::new();
        collect(world, root, &mut nodes);
        Self { root, nodes }
    }

    fn splice<N: Copy + Debug + Eq + Hash>(
        &self,
        world: &LayoutWorld<N>,
        sequence: &[usize],
        inline: &InlineOrder,
        nodes: &[OrderNode],
        events: &[PaintOrderEvent],
    ) -> Option<Vec<PaintOrderEvent>> {
        let old = &self.nodes;
        let start = old.iter().zip(nodes).take_while(|(a, b)| a == b).count();
        let delta = old.len().abs_diff(nodes.len());
        let mut events = events.to_vec();
        events.retain(|e| !matches!(e, PaintOrderEvent::Scrollbar(_)));
        if nodes.len() <= old.len() {
            if old[start + delta..] != nodes[start..] {
                return None;
            }
            // A stable traversal with a deleted subtree keeps all relative
            // ranks. Check generations before looking at retired handles.
            if delta != 0 {
                if old[start..start + delta]
                    .iter()
                    .any(|b| world.boxes.get(b.id).is_some())
                {
                    return None;
                }
                events.retain(|e| world.boxes.get(e.owner()).is_some());
            }
            return Some(events);
        }
        if old[start..] != nodes[start + delta..] {
            return None;
        }
        let node = nodes[start];
        let rank = |id| sequence[world.boxes.index_of(id)];
        // All inserted nodes must be in a single out-of-flow branch.
        if !world.boxes[node.id].style.is_absolute_positioned()
            || nodes[start + 1..start + delta]
                .iter()
                .any(|b| b.parent.is_none_or(|p| rank(p) < rank(node.id)))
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
        let mut stacking = StackingDescendants::default();
        collect_subtree(
            world,
            node.id,
            sequence,
            inline,
            &mut FlowCollection::default(),
            &mut stacking,
        );
        let mut added = Vec::new();
        if z > 0 {
            emit_context(world, node.id, sequence, inline, &mut added);
        } else {
            // Escaping descendants at another stack level would need an
            // additional insertion point.
            if !stacking.negative.is_empty() || !stacking.positive.is_empty() {
                return None;
            }
            emit_entries(world, stacking.positioned, sequence, inline, &mut added);
        }
        let slot = Self::insertion_slot(&events, context, rank, (z, rank(node.id)), |id| {
            role(world, id)
        })?;
        events.splice(slot..slot, added);
        Some(events)
    }

    fn insertion_slot(
        events: &[PaintOrderEvent],
        context: LayoutBoxId,
        rank: impl Fn(LayoutBoxId) -> usize,
        key: (i32, usize),
        role: impl Fn(LayoutBoxId) -> Role,
    ) -> Option<usize> {
        use PaintOrderEvent::*;
        let start = events
            .iter()
            .position(|&e| e == PushStackingContext(context))?;
        let mut depth = 0;
        for (i, &e) in events.iter().enumerate().skip(start + 1) {
            match e {
                PushStackingContext(id) => {
                    if depth == 0 {
                        let Role::Context(z) = role(id) else {
                            return None;
                        };
                        if (z, rank(id)) > key {
                            return Some(i);
                        }
                    }
                    depth += 1;
                }
                PopStackingContext(id) if id == context => {
                    // emit_context ends with outstanding flow outlines,
                    // the context outline, and then the pop.
                    let mut end = i;
                    while matches!(events[end - 1], BoxOutline(_)) {
                        end -= 1;
                    }
                    return Some(end);
                }
                PopStackingContext(_) => depth -= 1,
                BoxOutsetShadow(id)
                    if depth == 0 && (0, rank(id)) > key && role(id) == Role::Positioned =>
                {
                    return Some(i);
                }
                _ => {}
            }
        }
        None
    }
}

impl PaintOrderEvent {
    fn owner(self) -> LayoutBoxId {
        use PaintOrderEvent::*;
        match self {
            BoxOutsetShadow(id)
            | PushStackingContext(id)
            | BoxBackground(id)
            | TableCollapsedBorders(id)
            | BoxContents(id)
            | InlineContents(id)
            | BoxText(id)
            | BoxCaret(id)
            | BoxOutline(id)
            | EndBoxGroup(id)
            | Scrollbar(id)
            | PopStackingContext(id) => id,
            InlineSelection { owner, .. } | InlineBox { owner, .. } | InlineText { owner, .. } => {
                owner
            }
        }
    }
}

/// Reuse the normal paint buckets and CSS tree order. A changed mixed IFC
/// or an edit spanning more than one group takes the full emitter.
pub(crate) fn retained_order<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    previous: Option<(&OrderEdit, &MixedOrder, &[PaintOrderEvent])>,
) -> (MixedOrder, Vec<PaintOrderEvent>) {
    let mut sequence = vec![0; world.len()];
    assign_tree_order(world, world.root, &mut sequence, &mut 0);
    let inline = InlineOrder::new(world);
    let mixed = MixedOrder::new(world, &inline);
    if let Some((edit, prior, events)) = previous
        && *prior == mixed
    {
        let mut nodes = Vec::new();
        collect(world, edit.root, &mut nodes);
        if let Some(events) = edit.splice(world, &sequence, &inline, &nodes, events) {
            debug_assert_eq!(events, build_paint_order(world));
            return (mixed, events);
        }
    }
    let mut events = Vec::with_capacity(world.len() * 4);
    emit_context(world, world.root, &sequence, &inline, &mut events);
    (mixed, events)
}
