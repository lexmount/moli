use std::collections::HashMap;

use super::PageScriptHost;
use crate::{
    document_runtime::DomHandle,
    document_script_scheduler::{
        DocumentScriptReadyActionDispatchRoute, DocumentScriptReadyDispatchOwnerMismatch,
        DynamicScriptItem, DynamicScriptLanes, FrameDocumentClassicScriptSchedulerWork,
        FrameDocumentReadyActionRoute, FrameDocumentScriptReadyWork,
        FrameDocumentScriptSchedulerStore, FrameParserDeferredScriptKind,
        FrameParserDeferredScriptOrderStore,
    },
    frame_owner_model::{
        FrameDocumentClassicScriptScheduling, FrameDocumentOwner,
        FrameDocumentRealmBoundScriptWork, FrameDocumentScriptReadyTaskWork,
        FrameDocumentScriptWorkAdmission, FrameDocumentTaskOwner, FrameDocumentUnboundScriptWork,
    },
    page_task_queue::{
        RendererPageChildDocumentScriptReadyTarget, RendererPageChildDocumentScriptReadyTaskId,
    },
    types::{ScriptKind, ScriptMode},
};

#[derive(Debug)]
struct PendingChildDocumentScriptReadyTask {
    target: RendererPageChildDocumentScriptReadyTarget,
    work: FrameDocumentScriptReadyTaskWork,
}

#[derive(Debug)]
struct ChildDynamicScript {
    node: DomHandle,
    position: usize,
    mode: ScriptMode,
    kind: ScriptKind,
    ready: Option<PendingChildDocumentScriptReadyTask>,
}

impl DynamicScriptItem for ChildDynamicScript {
    fn position(&self) -> usize {
        self.position
    }

    fn mode(&self) -> ScriptMode {
        self.mode
    }

    fn kind(&self) -> ScriptKind {
        self.kind
    }
}

#[derive(Debug)]
struct ChildDynamicScripts {
    child: DomHandle,
    next_position: usize,
    lanes: DynamicScriptLanes<ChildDynamicScript>,
}

/// A script becomes eligible for the stable ChildFrameTask FIFO only after
/// its Document's dynamic runner selects it. Work still waiting on another
/// script must not count as a published task: that would block delivery of
/// the very module graph completion it is waiting for.
#[derive(Debug)]
pub(super) struct ChildDocumentScriptReadyTaskLedger {
    dynamic: HashMap<FrameDocumentTaskOwner, ChildDynamicScripts>,
    next_task_id: u64,
    pending:
        HashMap<RendererPageChildDocumentScriptReadyTaskId, PendingChildDocumentScriptReadyTask>,
}

impl Default for ChildDocumentScriptReadyTaskLedger {
    fn default() -> Self {
        Self {
            next_task_id: 1,
            dynamic: HashMap::new(),
            pending: HashMap::new(),
        }
    }
}

impl ChildDocumentScriptReadyTaskLedger {
    pub(super) fn next_dynamic_position(
        &mut self,
        child: DomHandle,
        owner: FrameDocumentTaskOwner,
    ) -> usize {
        let scripts = self
            .dynamic
            .entry(owner)
            .or_insert_with(|| ChildDynamicScripts {
                child,
                next_position: 0,
                lanes: DynamicScriptLanes::default(),
            });
        let position = scripts.next_position;
        scripts.next_position += 1;
        position
    }

    pub(super) fn register_dynamic_script(
        &mut self,
        owner: FrameDocumentTaskOwner,
        node: DomHandle,
        position: usize,
        mode: ScriptMode,
        kind: ScriptKind,
    ) {
        let scripts = self
            .dynamic
            .get_mut(&owner)
            .expect("the preparation Document is still current");
        scripts.lanes.insert(ChildDynamicScript {
            node,
            position,
            mode,
            kind,
            ready: None,
        });
    }

    fn dynamic_script_mut(
        &mut self,
        owner: FrameDocumentTaskOwner,
        node: DomHandle,
    ) -> Option<&mut ChildDynamicScript> {
        self.dynamic
            .get_mut(&owner)?
            .lanes
            .iter_mut()
            .find(|entry| entry.node == node)
    }

    fn take_ready_dynamic_script(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> Option<PendingChildDocumentScriptReadyTask> {
        self.dynamic
            .get_mut(&owner)?
            .lanes
            .take_ready(|entry| entry.ready.as_ref().map(|pending| pending.target.task_id()))?
            .ready
    }

    fn allocate_task_id(&mut self) -> RendererPageChildDocumentScriptReadyTaskId {
        let task_id = RendererPageChildDocumentScriptReadyTaskId::new(self.next_task_id);
        self.next_task_id = self
            .next_task_id
            .checked_add(1)
            .expect("child DocumentScriptReady task id overflow");
        task_id
    }

    fn insert(&mut self, pending: PendingChildDocumentScriptReadyTask) {
        let replaced = self.pending.insert(pending.target.task_id(), pending);
        debug_assert!(replaced.is_none(), "fresh child script id must be unique");
    }

    fn pending(
        &self,
        task_id: RendererPageChildDocumentScriptReadyTaskId,
    ) -> Option<&PendingChildDocumentScriptReadyTask> {
        self.pending.get(&task_id)
    }

    fn remove(
        &mut self,
        task_id: RendererPageChildDocumentScriptReadyTaskId,
    ) -> Option<PendingChildDocumentScriptReadyTask> {
        self.pending.remove(&task_id)
    }

    fn remove_exact(
        &mut self,
        target: RendererPageChildDocumentScriptReadyTarget,
    ) -> Option<FrameDocumentScriptReadyTaskWork> {
        if self.pending(target.task_id())?.target != target {
            return None;
        }
        self.remove(target.task_id()).map(|pending| pending.work)
    }

    fn remove_owner(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> Vec<FrameDocumentScriptReadyTaskWork> {
        self.retire(|candidate, _| candidate == owner)
    }

    fn remove_child_handle(
        &mut self,
        child_handle: DomHandle,
    ) -> Vec<FrameDocumentScriptReadyTaskWork> {
        self.retire(|_, child| child == Some(child_handle))
    }

    fn retire(
        &mut self,
        matches: impl Fn(FrameDocumentTaskOwner, Option<DomHandle>) -> bool,
    ) -> Vec<FrameDocumentScriptReadyTaskWork> {
        let mut retired = Vec::new();
        for (_, mut scripts) in self
            .dynamic
            .extract_if(|owner, scripts| matches(*owner, Some(scripts.child)))
        {
            retired.extend(
                scripts
                    .lanes
                    .iter_mut()
                    .filter_map(|entry| entry.ready.take().map(|task| task.work)),
            );
        }
        retired.extend(
            self.pending
                .extract_if(|_, pending| {
                    matches(
                        pending.target.document_owner(),
                        pending.target.child_handle(),
                    )
                })
                .map(|(_, task)| task.work),
        );
        retired
    }

    fn has_queued_task_for_owner(&self, owner: FrameDocumentTaskOwner) -> bool {
        self.pending
            .values()
            .any(|pending| pending.target.document_owner() == owner)
    }
}

impl PageScriptHost {
    #[cfg(test)]
    pub(crate) fn child_document_script_schedulers(&self) -> &FrameDocumentScriptSchedulerStore {
        &self.child_document_script_schedulers
    }

    pub(crate) fn child_document_script_schedulers_mut(
        &mut self,
    ) -> &mut FrameDocumentScriptSchedulerStore {
        &mut self.child_document_script_schedulers
    }

    fn child_document_script_ready_target_is_current(
        &self,
        target: RendererPageChildDocumentScriptReadyTarget,
    ) -> bool {
        if self
            .frame_owner_store
            .current_materialized_realm_id_for_document_task_owner(target.document_owner())
            != Some(target.realm_id())
        {
            return false;
        }
        target.child_handle().is_none_or(|child_handle| {
            self.frame_owner_store
                .child_document_task_owner_is_current(child_handle, target.document_owner())
        })
    }

    fn queue_child_document_script_ready_task_for_realm(
        &mut self,
        work: FrameDocumentScriptReadyTaskWork,
        realm_id: crate::frame_owner_model::FrameRealmId,
    ) -> bool {
        let route = work.route();
        let owner = route.task_owner();
        if self
            .frame_owner_store
            .current_reserved_realm_id_for_document_task_owner(owner)
            != Some(realm_id)
        {
            return false;
        }
        if route
            .optional_realm_id()
            .is_some_and(|expected| expected != realm_id)
            || route.child_handle().is_some_and(|child_handle| {
                !self
                    .frame_owner_store
                    .child_document_task_owner_is_current(child_handle, owner)
            })
        {
            return false;
        }

        let task_id = self.child_document_script_ready_tasks.allocate_task_id();
        let target = RendererPageChildDocumentScriptReadyTarget::new(
            route.child_handle(),
            owner,
            realm_id,
            task_id,
        );
        let task = PendingChildDocumentScriptReadyTask { target, work };
        if let Some(script) = self
            .child_document_script_ready_tasks
            .dynamic_script_mut(owner, route.script_handle())
        {
            script.ready = Some(task);
            return self.publish_ready_child_dynamic_scripts(owner);
        }
        self.publish_child_document_script_task(task)
    }

    fn publish_ready_child_dynamic_scripts(&mut self, owner: FrameDocumentTaskOwner) -> bool {
        let mut accepted = true;
        while let Some(task) = self
            .child_document_script_ready_tasks
            .take_ready_dynamic_script(owner)
        {
            accepted &= self.publish_child_document_script_task(task);
        }
        accepted
    }

    fn publish_child_document_script_task(
        &mut self,
        task: PendingChildDocumentScriptReadyTask,
    ) -> bool {
        let target = task.target;
        self.child_document_script_ready_tasks.insert(task);
        if self
            .page_child_frame_task_sender()
            .send_document_script_ready(target)
            .is_ok()
        {
            return true;
        }

        // A closed Page route cannot accept successors. Retire the whole
        // Document queue, including scripts waiting behind an earlier load.
        self.retire_child_document_script_ready_tasks_for_owner(target.document_owner());
        tracing::debug!(
            ?target,
            "retired child DocumentScriptReady payload after stable route closure"
        );
        false
    }

    fn queue_materialized_child_document_script_ready_task(
        &mut self,
        work: FrameDocumentScriptReadyTaskWork,
    ) -> bool {
        let owner = work.route().task_owner();
        let Some(realm_id) = self
            .frame_owner_store
            .current_materialized_realm_id_for_document_task_owner(owner)
        else {
            return false;
        };
        self.queue_child_document_script_ready_task_for_realm(work, realm_id)
    }

    /// Move every currently-runnable scheduler action into the single stable
    /// child-frame source. Current owners without a materialized realm retain
    /// their work in the scheduler store; stale owners are consumed rather
    /// than blocking later Documents.
    pub(crate) fn admit_runnable_child_document_script_tasks(&mut self) -> usize {
        let mut admitted = 0;
        loop {
            let frame_owner_store = &self.frame_owner_store;
            let deferred_order = &self.frame_parser_deferred_script_order;
            let documents = &self.child_browsing_context_document_handles;
            let runtime = unsafe { &*self.document_runtime };
            let dispatch = self
                .child_document_script_schedulers
                .take_next_ready_dispatch_matching::<FrameDocumentReadyActionRoute>(
                    |document_owner, work| {
                        let Some(owner) = frame_owner_store
                            .current_document_task_owner_for_document_owner(document_owner)
                        else {
                            return true;
                        };
                        frame_owner_store
                            .current_materialized_realm_id_for_document_task_owner(owner)
                            .is_some()
                            && !(script_waits_for_stylesheets(deferred_order, document_owner, work)
                                && frame_owner_store
                                    .current_child_document_task_target(document_owner)
                                    .and_then(|(child, _)| documents.get(&child))
                                    .is_some_and(|document| {
                                        !runtime.parser_blocking_stylesheets_ready_for_document(
                                            *document,
                                        )
                                    }))
                    },
                );
            let Some(dispatch) = dispatch else {
                break;
            };
            let dispatch = match dispatch {
                Ok(dispatch) => dispatch,
                Err(mismatch) => {
                    report_child_document_ready_owner_mismatch(mismatch);
                    continue;
                }
            };
            let route = *dispatch.route();
            if !self
                .frame_owner_store
                .frame_document_ready_route_task_is_current(&route)
            {
                tracing::debug!(
                    document_owner = ?route.document_owner(),
                    child_handle = ?route.child_handle(),
                    task_owner = ?route.task_owner(),
                    realm_id = ?route.optional_realm_id(),
                    "retired stale child DocumentScriptReady action during typed admission"
                );
                continue;
            }
            let (work, _) = dispatch.into_action_and_route();
            if !self.queue_materialized_child_document_script_ready_task(
                FrameDocumentScriptReadyTaskWork::Scheduler(work),
            ) {
                break;
            }
            admitted += 1;
        }
        admitted
    }

    pub(crate) fn current_pending_child_document_script_ready_target(
        &self,
        expected: RendererPageChildDocumentScriptReadyTarget,
    ) -> Option<RendererPageChildDocumentScriptReadyTarget> {
        let pending = self
            .child_document_script_ready_tasks
            .pending(expected.task_id())?;
        (pending.target == expected
            && self.child_document_script_ready_target_is_current(pending.target))
        .then_some(pending.target)
    }

    pub(crate) fn has_queued_child_document_script_ready_task_for_owner(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> bool {
        self.child_document_script_ready_tasks
            .has_queued_task_for_owner(owner)
    }

    pub(in crate::native_bridge::context_host) fn child_parser_blocking_classic_is_queued(
        &self,
        owner: FrameDocumentTaskOwner,
    ) -> bool {
        self.child_document_script_ready_tasks
            .pending
            .values()
            .any(|entry| {
                entry.target.document_owner() == owner
                    && match &entry.work {
                        FrameDocumentScriptReadyTaskWork::Scheduler(
                            FrameDocumentScriptReadyWork::ParserClassicReady(work),
                        ) => {
                            work.target().scheduling()
                                == FrameDocumentClassicScriptScheduling::ParserBlocking
                        }
                        FrameDocumentScriptReadyTaskWork::Scheduler(
                            FrameDocumentScriptReadyWork::ParserClassicSourceFailed(work),
                        ) => {
                            work.target().scheduling()
                                == FrameDocumentClassicScriptScheduling::ParserBlocking
                        }
                        _ => false,
                    }
            })
    }

    pub(crate) fn take_pending_child_document_script_ready_task(
        &mut self,
        target: RendererPageChildDocumentScriptReadyTarget,
    ) -> Option<FrameDocumentScriptReadyTaskWork> {
        self.child_document_script_ready_tasks.remove_exact(target)
    }

    pub(crate) fn defer_child_document_script_ready_for_stylesheets(
        &mut self,
        target: RendererPageChildDocumentScriptReadyTarget,
    ) -> bool {
        let document_owner = target.document_owner().document_owner();
        if !self.child_document_has_script_blocking_stylesheets(document_owner) {
            return false;
        }
        let Some(pending) = self
            .child_document_script_ready_tasks
            .pending(target.task_id())
        else {
            return false;
        };
        let FrameDocumentScriptReadyTaskWork::Scheduler(work) = &pending.work else {
            return false;
        };
        if pending.target != target
            || !script_waits_for_stylesheets(
                &self.frame_parser_deferred_script_order,
                document_owner,
                work,
            )
        {
            return false;
        }
        let Some(FrameDocumentScriptReadyTaskWork::Scheduler(work)) =
            self.child_document_script_ready_tasks.remove_exact(target)
        else {
            unreachable!("the selected scheduler payload was checked above");
        };
        // A stylesheet was admitted after publication. Give the action back
        // to its runner, where the normal admission gate will select it again.
        self.child_document_script_schedulers
            .return_ready_work(document_owner, work);
        true
    }

    pub(crate) fn discard_pending_child_document_script_ready_task(
        &mut self,
        task_id: RendererPageChildDocumentScriptReadyTaskId,
    ) -> bool {
        let Some(pending) = self.child_document_script_ready_tasks.remove(task_id) else {
            return false;
        };
        self.settle_child_document_script_ready_task_without_execution(pending.work);
        true
    }

    pub(crate) fn retire_child_document_script_ready_tasks_for_owner(
        &mut self,
        owner: FrameDocumentTaskOwner,
    ) -> usize {
        let retired = self.child_document_script_ready_tasks.remove_owner(owner);
        let retired_count = retired.len();
        for work in retired {
            self.settle_child_document_script_ready_task_without_execution(work);
        }
        if retired_count != 0 {
            self.page_child_frame_task_sender().signal_reconsideration();
        }
        retired_count
    }

    pub(crate) fn retire_child_document_script_ready_tasks_for_handle(
        &mut self,
        child_handle: crate::document_runtime::DomHandle,
    ) -> usize {
        let retired = self
            .child_document_script_ready_tasks
            .remove_child_handle(child_handle);
        let retired_count = retired.len();
        for work in retired {
            self.settle_child_document_script_ready_task_without_execution(work);
        }
        if retired_count != 0 {
            self.page_child_frame_task_sender().signal_reconsideration();
        }
        retired_count
    }

    /// Admit child parser-ready input produced inside a native callback into
    /// the durable scheduler store and, once its realm is executable, the
    /// stable `ChildFrameTask` source.
    pub(crate) fn push_child_document_script_ready_input(
        &mut self,
        work: FrameDocumentClassicScriptSchedulerWork,
    ) -> bool {
        let route = work.dispatch_route();
        let owner = route.task_owner();
        let Some(child_handle) = route.child_handle() else {
            return false;
        };
        if !self
            .frame_owner_store
            .child_document_task_owner_is_current(child_handle, owner)
        {
            return false;
        }
        self.child_document_script_schedulers
            .notify_parser_classic_next_owner_action(work);
        if self
            .frame_owner_store
            .current_materialized_realm_id_for_document_task_owner(owner)
            .is_none()
        {
            let _ = self.request_child_frame_realm_materialization_for_owner(child_handle, owner);
        }
        self.admit_runnable_child_document_script_tasks();
        true
    }

    // A rejected script never starts a fetch or acquires a load delay. Its
    // element event still belongs to the preparation Document's task queue.
    pub(crate) fn queue_child_script_preparation_error(
        &mut self,
        child_handle: crate::document_runtime::DomHandle,
        script_handle: crate::document_runtime::DomHandle,
    ) {
        let Some(owner) = self.current_child_document_task_owner(child_handle) else {
            return;
        };
        let Some(request) =
            self.request_child_frame_realm_materialization_for_owner(child_handle, owner)
        else {
            return;
        };
        let realm_id = request.realm_id();
        let work = FrameDocumentScriptReadyTaskWork::PreparationError {
            child_handle,
            owner,
            realm_id,
            script_handle,
        };
        self.queue_child_document_script_ready_task_for_realm(work, realm_id);
    }

    /// Append exact-Document script work behind its realm-materialization
    /// prerequisite in the single stable child-frame FIFO.
    pub(crate) fn queue_child_document_script_work_with_realm_prerequisite(
        &mut self,
        work: FrameDocumentUnboundScriptWork,
    ) -> Option<FrameDocumentScriptWorkAdmission> {
        let child_handle = work.child_handle();
        let owner = work.owner();
        if self.current_child_document_task_owner(child_handle) != Some(owner) {
            return None;
        }

        let reserved_realm_id = self.frame_owner_store.ensure_child_realm(child_handle)?;
        if self
            .frame_owner_store
            .current_reserved_realm_id_for_document_task_owner(owner)
            != Some(reserved_realm_id)
            || !work.can_materialize_in_realm(reserved_realm_id)
        {
            return None;
        }

        let request =
            self.request_child_frame_realm_materialization_for_owner(child_handle, owner)?;
        let realm_id = request.realm_id();
        debug_assert_eq!(realm_id, reserved_realm_id);
        let admission = match request {
            crate::frame_owner_model::FrameRealmMaterializationRequest::AlreadyMaterialized {
                ..
            } => FrameDocumentScriptWorkAdmission::Runnable,
            crate::frame_owner_model::FrameRealmMaterializationRequest::NewlyQueued { .. }
            | crate::frame_owner_model::FrameRealmMaterializationRequest::AlreadyQueued {
                ..
            } => FrameDocumentScriptWorkAdmission::QueuedBehindRealm,
        };
        let work = work.bind_to_realm(realm_id);
        self.queue_child_document_script_ready_task_for_realm(work.into(), realm_id)
            .then_some(admission)
    }

    /// Admit script work whose exact child realm has just become executable.
    /// Lifecycle work is already resident in the stable ChildFrameTask FIFO
    /// behind its realm-materialization prerequisite and needs no handoff.
    pub(crate) fn admit_child_realm_dependent_work_after_materialization(
        &mut self,
        child_handle: crate::document_runtime::DomHandle,
        owner: FrameDocumentTaskOwner,
    ) {
        if let Some(work) =
            self.take_child_classic_script_scheduler_work_for_current_document(child_handle)
        {
            self.child_document_script_schedulers
                .notify_parser_classic_next_owner_action(work);
        }
        let _ = self.admit_next_child_parser_deferred_script_if_ready(child_handle, owner);
        self.admit_runnable_child_document_script_tasks();
    }

    fn settle_child_document_script_ready_task_without_execution(
        &mut self,
        work: FrameDocumentScriptReadyTaskWork,
    ) {
        let FrameDocumentScriptReadyTaskWork::DocumentScriptExecution(work) = work else {
            // Scheduler-owned parser/module state is retired together with its
            // exact Document. It must not be reinserted into another queue.
            return;
        };
        match *work {
            FrameDocumentRealmBoundScriptWork::ExternalClassic(work) => {
                let _ = self.settle_child_async_classic_script_load_delay(
                    work.child_handle,
                    work.owner,
                    work.load_delay,
                );
            }
            FrameDocumentRealmBoundScriptWork::JavascriptUrl(work) => {
                let _ = self.drop_child_javascript_url_document_script(&work);
            }
        }
    }
}

fn script_waits_for_stylesheets(
    deferred_order: &FrameParserDeferredScriptOrderStore,
    owner: FrameDocumentOwner,
    work: &FrameDocumentScriptReadyWork,
) -> bool {
    match work {
        FrameDocumentScriptReadyWork::ParserClassicReady(_)
        | FrameDocumentScriptReadyWork::ParserClassicSourceFailed(_) => true,
        FrameDocumentScriptReadyWork::ModuleScriptGraphReady(_)
        | FrameDocumentScriptReadyWork::ModuleScriptGraphFailed(_) => {
            deferred_order.in_flight_head(owner).is_some_and(|head| {
                head.kind() == FrameParserDeferredScriptKind::Module
                    && head.key().script_node_id() == work.dispatch_route().script_handle()
            })
        }
        _ => false,
    }
}

fn report_child_document_ready_owner_mismatch(
    mismatch: DocumentScriptReadyDispatchOwnerMismatch<
        FrameDocumentOwner,
        FrameDocumentReadyActionRoute,
    >,
) {
    let route = mismatch.route();
    tracing::debug!(
        queued_owner = ?mismatch.queued_owner(),
        payload_owner = ?mismatch.payload_owner(),
        child_handle = ?route.child_handle(),
        task_owner = ?route.task_owner(),
        realm_id = ?route.optional_realm_id(),
        requires_realm = route.requires_realm(),
        script_handle = ?route.script_handle(),
        "dropping child document script ready work queued under mismatched owner"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame_owner_model::{
        DocumentId, FrameRealmId, FrameSchedulerLaneId, LocalWindowId,
        PendingChildExternalClassicDocumentScript,
    };

    fn owner(document: u64) -> FrameDocumentTaskOwner {
        FrameDocumentTaskOwner::new(
            FrameSchedulerLaneId(1),
            LocalWindowId(2),
            DocumentId(document),
        )
    }

    fn work(owner: FrameDocumentTaskOwner, node: DomHandle) -> FrameDocumentScriptReadyTaskWork {
        FrameDocumentRealmBoundScriptWork::ExternalClassic(
            PendingChildExternalClassicDocumentScript {
                child_handle: DomHandle::new(1),
                owner,
                realm_id: Some(FrameRealmId(2)),
                script_handle: node,
                load_delay: crate::frame_owner_model::DocumentLoadDelay::AlreadyUnblocked,
                source_result: Ok(String::new()),
                script_url: url::Url::parse("https://example.test/script.js").unwrap(),
                script_base_url: url::Url::parse("https://example.test/").unwrap(),
            },
        )
        .into()
    }

    fn task(
        ledger: &mut ChildDocumentScriptReadyTaskLedger,
        owner: FrameDocumentTaskOwner,
        node: DomHandle,
    ) -> PendingChildDocumentScriptReadyTask {
        let work = work(owner, node);
        let target = RendererPageChildDocumentScriptReadyTarget::new(
            work.route().child_handle(),
            owner,
            FrameRealmId(2),
            ledger.allocate_task_id(),
        );
        PendingChildDocumentScriptReadyTask { target, work }
    }

    #[test]
    fn retiring_a_child_script_owner_releases_waiting_work_and_keeps_other_owners_runnable() {
        let mut ledger = ChildDocumentScriptReadyTaskLedger::default();
        let (old, current) = (owner(10), owner(11));
        let (first, last) = (DomHandle::new(1), DomHandle::new(3));
        for node in [first, last] {
            let position = ledger.next_dynamic_position(DomHandle::new(1), old);
            ledger.register_dynamic_script(
                old,
                node,
                position,
                ScriptMode::InOrder,
                ScriptKind::Classic,
            );
        }
        let waiting = task(&mut ledger, old, last);
        ledger.dynamic_script_mut(old, last).unwrap().ready = Some(waiting);
        assert!(ledger.take_ready_dynamic_script(old).is_none());

        let rejected = task(&mut ledger, old, DomHandle::new(2));
        let target = rejected.target;
        ledger.insert(rejected);
        let other = task(&mut ledger, current, first);
        let other_target = other.target;
        ledger.insert(other);

        let retired = ledger.remove_owner(target.document_owner());
        assert_eq!(retired.len(), 2);
        assert!(
            retired
                .iter()
                .any(|work| work.route().script_handle() == last)
        );
        assert!(ledger.remove_exact(target).is_none());
        assert!(ledger.remove_exact(other_target).is_some());
        assert!(ledger.dynamic.is_empty());
    }
}
