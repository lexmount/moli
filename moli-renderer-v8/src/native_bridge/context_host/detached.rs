//! Read-only sampling at the outer test VM boundary. These are known owners,
//! not a complete set of roots from which to infer that a node is dead.
use super::user_interaction_tasks::PendingUserInteractionTaskPayload;
use super::*;

impl PageScriptHost {
    pub(in crate::native_bridge) fn detached_root_sets(
        &self,
    ) -> Vec<(&'static str, HashSet<DomHandle>)> {
        let mut roots = Vec::new();
        let mut record = |reason, visit: &dyn Fn(&mut HashSet<DomHandle>)| {
            let mut nodes = HashSet::new();
            visit(&mut nodes);
            if !nodes.is_empty() {
                roots.push((reason, nodes));
            }
        };
        record("range", &|ids| {
            self.range_record_registry.extend_detached_node_roots(ids)
        });
        record("selection", &|ids| {
            self.selection_record_registry
                .extend_detached_node_roots(ids)
        });
        record("traversal", &|ids| {
            self.bridge.traversal.extend_detached_node_roots(ids)
        });
        record("observer", &|ids| {
            self.observers.extend_detached_node_roots(ids)
        });
        record("backend", &|ids| {
            self.backend_node_registry
                .borrow()
                .extend_detached_node_roots(ids)
        });
        record("input", &|ids| {
            self.extend_pointer_capture_node_roots(ids);
            ids.extend(self.user_interaction_tasks.iter().filter_map(
                |task| match task.payload() {
                    PendingUserInteractionTaskPayload::EventTarget(node) => Some(*node),
                    _ => None,
                },
            ));
            ids.extend(
                self.popover_focus_restore_targets
                    .values()
                    .flatten()
                    .copied(),
            );
            #[cfg(feature = "devtools")]
            ids.extend(self.mouse_input.presses.values().copied());
        });
        record("custom element", &|ids| {
            ids.extend(self.custom_element_registry_associations.keys().copied())
        });
        roots
    }

    pub(in crate::native_bridge) fn detached_audit_busy(&self) -> bool {
        self.context_host_lifecycle.get() != crate::util::ContextHostLifecycle::Active
            || self.has_unfinished_root_document_parser_stream()
            || !self.element_toggle_events.is_empty()
            || self.has_rendering_events()
    }
}
