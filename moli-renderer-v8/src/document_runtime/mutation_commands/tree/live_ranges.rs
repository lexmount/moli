use std::collections::HashSet;

use smallvec::SmallVec;

use crate::{
    context_bootstrap,
    document_runtime::{DocumentRuntime, DomHandle},
    dom::native::{DomHost, DomMutationEffects, Node},
    native_bridge::PageScriptHost,
    parser::ParserDomMutation,
};

struct LiveRangeRemoval {
    parent: DomHandle,
    child: DomHandle,
    index: u32,
    previous_sibling: Option<DomHandle>,
}

impl LiveRangeRemoval {
    fn for_child(dom: &DomHost, child: DomHandle) -> Option<Self> {
        let node = dom.node(child)?;
        let parent = node.parent_node()?;
        Some(Self {
            parent,
            child,
            index: dom.child_index(parent, child)? as u32,
            previous_sibling: node.prev_sibling(),
        })
    }
}

pub(super) struct LiveRangePreInsertPlan {
    removals: Vec<LiveRangeRemoval>,
    pub(super) insertion_index: u32,
}

impl DocumentRuntime {
    fn prospective_child_index(
        &self,
        parent: DomHandle,
        excluded_children: &HashSet<DomHandle>,
        target: DomHandle,
    ) -> Option<usize> {
        let mut index = 0;
        for candidate in self.dom_host.child_handles(parent) {
            if excluded_children.contains(&candidate) {
                continue;
            }
            if candidate == target {
                return Some(index);
            }
            index += 1;
        }
        None
    }

    fn prospective_child_index_and_count(
        &self,
        parent: DomHandle,
        excluded_children: &HashSet<DomHandle>,
        target: Option<DomHandle>,
    ) -> (Option<usize>, usize) {
        let mut target_index = None;
        let mut count = 0;
        for candidate in self.dom_host.child_handles(parent) {
            if !excluded_children.contains(&candidate) {
                if Some(candidate) == target {
                    target_index = Some(count);
                }
                count += 1;
            }
        }
        (target_index, count)
    }

    pub(super) fn live_range_pre_insert_plan(
        &self,
        parent: DomHandle,
        insertion_roots: &[DomHandle],
        reference_child: Option<DomHandle>,
    ) -> LiveRangePreInsertPlan {
        let removals = insertion_roots
            .iter()
            .filter_map(|&child| LiveRangeRemoval::for_child(&self.dom_host, child))
            .collect::<Vec<_>>();
        let excluded_children = insertion_roots.iter().copied().collect::<HashSet<_>>();
        let (reference_index, prospective_child_count) =
            self.prospective_child_index_and_count(parent, &excluded_children, reference_child);
        let insertion_index = reference_index.unwrap_or(prospective_child_count) as u32;
        LiveRangePreInsertPlan {
            removals,
            insertion_index,
        }
    }

    pub(super) fn live_range_replace_plan(
        &self,
        parent: DomHandle,
        insertion_roots: &[DomHandle],
        old_child: DomHandle,
    ) -> Option<LiveRangePreInsertPlan> {
        let old_index = self.dom_host.child_index(parent, old_child)? as u32;
        let mut removals = vec![LiveRangeRemoval {
            parent,
            child: old_child,
            index: old_index,
            previous_sibling: self.dom_host.node(old_child).and_then(Node::prev_sibling),
        }];
        if insertion_roots != [old_child] {
            removals.extend(insertion_roots.iter().filter_map(|child| {
                let old_parent = self.dom_host.node(*child)?.parent_node()?;
                let old_index = self.dom_host.child_index(old_parent, *child)? as u32;
                Some(LiveRangeRemoval {
                    parent: old_parent,
                    child: *child,
                    index: old_index,
                    previous_sibling: self.dom_host.node(*child).and_then(Node::prev_sibling),
                })
            }));
        }
        let excluded_children = insertion_roots.iter().copied().collect::<HashSet<_>>();
        let insertion_index = self
            .prospective_child_index(parent, &excluded_children, old_child)
            .unwrap_or(old_index as usize) as u32;
        Some(LiveRangePreInsertPlan {
            removals,
            insertion_index,
        })
    }

    pub(super) fn apply_live_range_pre_insert_plan(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        plan: &LiveRangePreInsertPlan,
    ) {
        for removal in &plan.removals {
            context_bootstrap::live_ranges_child_removal(
                scope,
                host_ptr,
                &self.dom_host,
                removal.parent,
                removal.child,
                removal.index,
                removal.previous_sibling,
            );
        }
    }
}

impl PageScriptHost {
    pub(crate) fn apply_context_parser_dom_mutation(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        mutation: ParserDomMutation,
    ) -> DomMutationEffects {
        let (child, insertion) = match mutation {
            ParserDomMutation::AppendChild { child, .. }
            | ParserDomMutation::InsertBefore { child, .. } => (child, true),
            ParserDomMutation::RemoveChild { child, .. } => (child, false),
        };
        let mut removals = SmallVec::<[LiveRangeRemoval; 1]>::new();
        if insertion
            && self
                .dom_host()
                .node(child)
                .is_some_and(Node::is_document_fragment)
        {
            let children = self.dom_host().child_handles(child).collect::<Vec<_>>();
            if self.needs_live_tree_boundary_updates(children.iter().copied()) {
                // Inserting a fragment removes its children from the front.
                removals.extend(children.into_iter().map(|root| LiveRangeRemoval {
                    parent: child,
                    child: root,
                    index: 0,
                    previous_sibling: None,
                }));
            }
        } else if self
            .dom_host()
            .node(child)
            .and_then(Node::parent_node)
            .is_some()
            && self.needs_live_tree_boundary_updates(std::iter::once(child))
        {
            removals.extend(LiveRangeRemoval::for_child(self.dom_host(), child));
        }

        let effects = mutation.apply_to_dom_host(self.dom_host_mut());
        for removal in removals {
            if effects.style().child_list_mutations().iter().any(|change| {
                change.target() == removal.parent && change.removed_nodes().contains(&removal.child)
            }) {
                self.update_live_range_records_for_child_removal(
                    scope,
                    removal.parent,
                    removal.child,
                    removal.index,
                    removal.previous_sibling,
                );
            }
        }
        effects
    }
}

/// Applies the per-insertion live-range offset adjustment for each inserted
/// child, starting at `insertion_index`. A DocumentFragment hoists all of its
/// children at once but the underlying live-range bookkeeping is "shift any
/// offset > index by 1", so we have to fire it once per inserted child for
/// fragments to land on the same offsets that an equivalent sequence of
/// single-child inserts would have produced.
pub(super) fn apply_live_ranges_child_insertion(
    scope: &mut v8::PinScope<'_, '_>,
    parent: DomHandle,
    insertion_index: u32,
    insertion_roots: &[DomHandle],
) {
    for (offset, inserted_child) in insertion_roots.iter().copied().enumerate() {
        context_bootstrap::live_ranges_child_insertion(
            scope,
            parent,
            insertion_index + offset as u32,
            inserted_child,
        );
    }
}
