use crate::{
    context_bootstrap,
    document_runtime::{DocumentRuntime, DomHandle},
    native_bridge::PageScriptHost,
};

struct RemovalPoint {
    parent: DomHandle,
    index: u32,
    previous_sibling: Option<DomHandle>,
}

/// Insertions repair their offsets lazily from the child-before anchor.
/// Only removals need information from the tree before the splice.
pub(super) struct LiveRangePreInsertPlan<'a> {
    replaced: Option<(DomHandle, RemovalPoint)>,
    moved: Option<(&'a [DomHandle], RemovalPoint)>,
}

impl DocumentRuntime {
    fn range_removal_point(&self, child: DomHandle) -> Option<RemovalPoint> {
        let node = self.dom_host.dom().node_ref(child)?;
        let parent = node.parent()?.id();
        let previous = node.previous_sibling();
        let index = std::iter::successors(previous, |sibling| sibling.previous_sibling()).count();
        Some(RemovalPoint {
            parent,
            index: index as u32,
            previous_sibling: previous.map(|sibling| sibling.id()),
        })
    }

    pub(super) fn live_range_pre_insert_plan<'a>(
        &self,
        insertion_roots: &'a [DomHandle],
        fragment: Option<DomHandle>,
        replaced: Option<DomHandle>,
    ) -> LiveRangePreInsertPlan<'a> {
        let moved = if let Some(parent) = fragment {
            // The complete fragment is emptied in tree order. Each child
            // is the first remaining child when removed. Its original
            // predecessor has already moved and cannot anchor a boundary
            // in the now-empty fragment. Reuse the splice's root slice.
            Some((
                insertion_roots,
                RemovalPoint {
                    parent,
                    index: 0,
                    previous_sibling: None,
                },
            ))
        } else {
            insertion_roots
                .first()
                .filter(|&&child| Some(child) != replaced)
                .and_then(|&child| self.range_removal_point(child))
                .map(|point| (insertion_roots, point))
        };
        let replaced =
            replaced.and_then(|child| self.range_removal_point(child).map(|point| (child, point)));
        LiveRangePreInsertPlan { replaced, moved }
    }

    pub(super) fn apply_live_range_pre_insert_plan(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        plan: &LiveRangePreInsertPlan<'_>,
    ) {
        let mut remove = |child, point: &RemovalPoint| {
            context_bootstrap::live_ranges_child_removal(
                scope,
                host_ptr,
                &self.dom_host,
                point.parent,
                child,
                point.index,
                point.previous_sibling,
            );
        };
        if let Some((child, point)) = &plan.replaced {
            remove(*child, point);
        }
        if let Some((children, point)) = &plan.moved {
            for &child in *children {
                remove(child, point);
            }
        }
    }
}
