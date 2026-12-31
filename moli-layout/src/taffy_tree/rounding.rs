//! Rounding depends on each box's local inputs and the cumulative
//! unrounded position of its numeric parent, never its parent's size.
use super::*;
use taffy::round_layout_with_origin;

pub(super) fn round_document<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    markers: &[LayoutBoxId],
    stable_graph: bool,
) {
    #[cfg(test)]
    {
        world.rounded_boxes.clear();
    }
    let started = moli_trace::cpu_profile_enabled().then(std::time::Instant::now);
    let tree = world.numeric_tree.as_ref().expect("prepared numeric tree");
    // Table parts write geometry through their own adapter. Detached
    // markers and the second viewport have different rounding roots.
    let plan = if stable_graph
        && tree.table_roots.is_empty()
        && markers.is_empty()
        && world.fixed_viewport_layout.is_none()
    {
        changed_roots(world)
    } else {
        None
    };
    if let Some(roots) = &plan {
        for &(id, origin) in roots {
            let node = id.to_taffy();
            if world.numeric_origin_changed(id) {
                round_layout_with_origin(world, node, origin, LAYOUT_SUBPIXELS_PER_CSS_PIXEL);
            } else {
                let mut leaf = Leaf(world.boxes[id].unrounded_layout);
                round_layout_with_origin(&mut leaf, node, origin, LAYOUT_SUBPIXELS_PER_CSS_PIXEL);
                world.set_final_layout(node, &leaf.0);
            }
        }
    } else {
        let root = world.viewport_taffy_node();
        round_layout_to_css_subpixels(world, root);
        if world.fixed_viewport_layout.is_some() {
            let fixed_root = world.fixed_viewport_taffy_node();
            round_layout_to_css_subpixels(world, fixed_root);
        }
        // Outside markers use the list item for positioning but have no incoming numeric edge.
        for &marker in markers {
            round_layout_to_css_subpixels(world, marker.to_taffy());
        }
    }
    if let Some(started) = started {
        let viewport_roots = 1 + usize::from(world.fixed_viewport_layout.is_some());
        let roots = plan
            .as_ref()
            .map_or(viewport_roots + markers.len(), Vec::len);
        let moved = plan
            .iter()
            .flatten()
            .filter(|(id, _)| world.numeric_origin_changed(*id))
            .count();
        tracing::info!(target: "moli_cpu_profile", stage = "layout_rounding",
            rounding_us = started.elapsed().as_micros() as u64,
            sparse_rounds = usize::from(plan.is_some()),
            rounding_roots = roots, moved_subtrees = moved);
    }
}

fn changed_roots<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
) -> Option<Vec<(LayoutBoxId, Point<f32>)>> {
    let mut roots = Vec::new();
    let mut path = Vec::new();
    // Bound repeated walks of deep shared paths by the cost of a tree walk.
    let mut remaining = world.len();
    'candidate: for id in world.rounding_candidates()? {
        path.clear();
        for p in ancestors(world, id) {
            remaining = remaining.checked_sub(1)?;
            // The highest moving ancestor rounds its whole branch, including
            // cache hits. Even an integer shift can affect f32 edge rounding.
            if world.numeric_origin_changed(p) {
                continue 'candidate;
            }
            path.push(world.boxes[p].unrounded_layout.location);
        }
        roots.push((
            id,
            origin(world.viewport_layout.unrounded_layout.location, &path),
        ));
    }
    Some(roots)
}

fn ancestors<N: Copy + Debug + Eq + Hash>(
    world: &LayoutWorld<N>,
    root: LayoutBoxId,
) -> impl Iterator<Item = LayoutBoxId> + '_ {
    std::iter::successors(world.boxes[root].layout_parent, |&id| {
        world.boxes[id].layout_parent
    })
}

// Preserve Taffy's root-to-leaf floating point addition order.
fn origin(viewport: Point<f32>, path: &[Point<f32>]) -> Point<f32> {
    path.iter().rev().fold(viewport, |o, p| Point {
        x: o.x + p.x,
        y: o.y + p.y,
    })
}

pub(super) fn round_subtree<N: Copy + Debug + Eq + Hash>(
    world: &mut LayoutWorld<N>,
    root: LayoutBoxId,
) {
    let path: Vec<_> = ancestors(world, root)
        .map(|id| world.boxes[id].unrounded_layout.location)
        .collect();
    let origin = origin(world.viewport_layout.unrounded_layout.location, &path);
    round_layout_with_origin(
        world,
        root.to_taffy(),
        origin,
        LAYOUT_SUBPIXELS_PER_CSS_PIXEL,
    );
}

// Expose a single box to Taffy's rounding kernel without detaching its
// numeric children or duplicating subpixel and scrollable overflow math.
struct Leaf(Layout);

impl TraversePartialTree for Leaf {
    type ChildIter<'a> = std::iter::Empty<NodeId>;
    fn child_ids(&self, _: NodeId) -> Self::ChildIter<'_> {
        std::iter::empty()
    }
    fn child_count(&self, _: NodeId) -> usize {
        0
    }
    fn get_child_id(&self, _: NodeId, _: usize) -> NodeId {
        unreachable!()
    }
}

impl TraverseTree for Leaf {}

impl RoundTree for Leaf {
    fn is_out_of_flow(&self, _: NodeId) -> bool {
        false
    }
    fn hoisted_child_count(&self, _: NodeId) -> usize {
        0
    }
    fn get_hoisted_child_id(&self, _: NodeId, _: usize) -> NodeId {
        unreachable!()
    }
    fn get_unrounded_layout(&self, _: NodeId) -> Layout {
        self.0
    }
    fn set_final_layout(&mut self, _: NodeId, layout: &Layout) {
        self.0 = *layout;
    }
}
