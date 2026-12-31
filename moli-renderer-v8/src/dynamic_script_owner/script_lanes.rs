use super::{DynamicScriptEntry, DynamicScriptReadyState};
use crate::{
    document_script_scheduler::{DynamicScriptItem, DynamicScriptLanes},
    planning::PreparedScript,
    types::{ScriptKind, ScriptMode},
};

impl DynamicScriptItem for DynamicScriptEntry {
    fn position(&self) -> usize {
        self.script.position
    }

    fn mode(&self) -> ScriptMode {
        self.script.mode
    }

    fn kind(&self) -> ScriptKind {
        self.script.kind
    }
}

impl DynamicScriptLanes<DynamicScriptEntry> {
    pub(super) fn take_next_eligible(
        &mut self,
        ordered_task_pending: bool,
        predicate: &mut impl FnMut(&PreparedScript) -> bool,
    ) -> Option<DynamicScriptEntry> {
        self.take_ready(|entry| match entry.ready_state {
            _ if ordered_task_pending && entry.script.mode != ScriptMode::Async => None,
            DynamicScriptReadyState::Ready { order, .. }
            | DynamicScriptReadyState::Failed { order, .. } => {
                predicate(&entry.script).then_some(order)
            }
            DynamicScriptReadyState::ReadyModuleScriptGraph { order, .. }
            | DynamicScriptReadyState::ReadyModuleScriptEvaluation { order, .. } => Some(order),
            DynamicScriptReadyState::Loading
            | DynamicScriptReadyState::SuspendedModuleScriptGraph { .. }
            | DynamicScriptReadyState::SuspendedModuleScriptEvaluation { .. } => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use moli_parser::ScriptSource;
    use url::Url;

    use crate::{
        dom::NodeId,
        planning::{PreparedScript, ScriptFetchMetadata},
        types::{ScriptKind, ScriptMode, ScriptSourceKind},
    };

    use super::*;
    use crate::dynamic_script_owner::DynamicScriptOwnerId;

    fn ready_entry(
        id: u64,
        position: usize,
        mode: ScriptMode,
        handle: &str,
        ready_order: u64,
    ) -> DynamicScriptEntry {
        let url = Url::parse(&format!("https://example.test/script-{id}.js"))
            .expect("test URL should parse");
        DynamicScriptEntry {
            id: DynamicScriptOwnerId::from_u64(id),
            script: PreparedScript {
                source_fetch_timing: None,
                resource_timing_initiator_url: None,
                document_referrer_policy: None,
                position,
                node_id: NodeId::new(position + 1),
                kind: if mode == ScriptMode::ModuleInOrder {
                    ScriptKind::Module
                } else {
                    ScriptKind::Classic
                },
                mode,
                source_kind: ScriptSourceKind::Inline,
                fetch_metadata: ScriptFetchMetadata::default(),
                source: ScriptSource::Loaded(String::new()),
                url: url.clone(),
                base_url: url,
                initiator_url: Url::parse("https://example.test/")
                    .expect("initiator URL should parse"),
                host_script_handle: Some(handle.to_owned()),
            },
            ready_state: DynamicScriptReadyState::Ready {
                order: ready_order,
                source_network_result: None,
            },
        }
    }

    #[test]
    fn suspended_module_keeps_its_position_across_async_and_classic_completions() {
        let mut lanes = DynamicScriptLanes::default();
        lanes.insert(ready_entry(1, 1, ScriptMode::ModuleInOrder, "first", 0));
        lanes.insert(ready_entry(2, 2, ScriptMode::Async, "async", 3));
        lanes.insert(ready_entry(3, 3, ScriptMode::InOrder, "classic", 2));
        lanes.insert(ready_entry(4, 4, ScriptMode::ModuleInOrder, "last", 1));

        // Starting the graph discovers a dependency. Restore the selected
        // script while the other three completions are already available.
        let mut head = lanes.take_next_eligible(false, &mut |_| true).unwrap();
        assert_eq!(head.id, DynamicScriptOwnerId::from_u64(1));
        head.ready_state = DynamicScriptReadyState::Loading;
        lanes.insert(head);
        let next = |lanes: &mut DynamicScriptLanes<DynamicScriptEntry>| {
            lanes
                .take_next_eligible(false, &mut |_| true)
                .map(|entry| entry.id)
        };
        assert_eq!(next(&mut lanes), Some(DynamicScriptOwnerId::from_u64(2)));
        assert_eq!(next(&mut lanes), None);
        lanes.iter_mut().next().unwrap().ready_state = DynamicScriptReadyState::Ready {
            order: 4,
            source_network_result: None,
        };
        for id in [1, 3, 4] {
            assert_eq!(next(&mut lanes), Some(DynamicScriptOwnerId::from_u64(id)));
        }
        assert!(lanes.is_empty());
    }

    #[test]
    fn gated_ordered_head_does_not_hide_an_eligible_async_lane() {
        let mut lanes = DynamicScriptLanes::default();
        lanes.insert(ready_entry(1, 1, ScriptMode::ModuleInOrder, "gated", 1));
        lanes.insert(ready_entry(2, 2, ScriptMode::Async, "eligible-async", 2));

        let selected = lanes
            .take_next_eligible(false, &mut |script| {
                script.host_script_handle.as_deref() != Some("gated")
            })
            .expect("eligible async lane should remain selectable");

        assert_eq!(selected.id, DynamicScriptOwnerId::from_u64(2));
        assert_eq!(
            lanes.iter().next().map(|entry| entry.id),
            Some(DynamicScriptOwnerId::from_u64(1)),
            "the gated ordered head must remain in its original lane"
        );
    }

    #[test]
    fn gated_earliest_ordered_head_blocks_later_ordered_lanes() {
        let mut lanes = DynamicScriptLanes::default();
        lanes.insert(ready_entry(1, 1, ScriptMode::InOrder, "gated", 1));
        lanes.insert(ready_entry(
            2,
            2,
            ScriptMode::ModuleInOrder,
            "later-ordered",
            2,
        ));

        assert!(
            lanes
                .take_next_eligible(false, &mut |script| {
                    script.host_script_handle.as_deref() != Some("gated")
                })
                .is_none(),
            "a later ordered script must not jump over the shared earliest ordered head"
        );
        assert_eq!(lanes.iter().count(), 2);
    }

    #[test]
    fn gated_async_entry_does_not_hide_another_ready_async_entry() {
        let mut lanes = DynamicScriptLanes::default();
        lanes.insert(ready_entry(1, 1, ScriptMode::Async, "gated", 1));
        lanes.insert(ready_entry(2, 2, ScriptMode::Async, "eligible-async", 2));

        let selected = lanes
            .take_next_eligible(false, &mut |script| {
                script.host_script_handle.as_deref() != Some("gated")
            })
            .expect("second ready async entry should remain selectable");

        assert_eq!(selected.id, DynamicScriptOwnerId::from_u64(2));
        assert_eq!(lanes.iter().count(), 1);
        assert_eq!(
            lanes.iter().next().map(|entry| entry.id),
            Some(DynamicScriptOwnerId::from_u64(1))
        );
    }
}
