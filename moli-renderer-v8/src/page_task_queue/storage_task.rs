use moli_owner_queue::{OwnerReadyTaskRoute, OwnerReadyTaskSource};

use crate::{
    native_bridge::WindowExecutionContextIdentity,
    resource_ready::{ReadyPageTask, RendererPageTaskReadyMetadata},
    runtime::{PageOwnerTurnOutcome, RendererDocumentToken},
    storage_task::StorageTaskResult,
};

use super::{RendererOwnerWakeSender, RendererOwnerWakeSource, RendererPageTaskReadySignal};

/// PageVm-local identity of one pending OPFS settlement.
///
/// The id is never reused within a PageVm. The root Page and Window-realm
/// identities live in [`RendererPageStorageTaskOwner`], so `document.open()` can
/// preserve Window-owned work without projecting a Document identity into
/// the task identity.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct RendererPageStorageTaskId(u64);

impl RendererPageStorageTaskId {
    pub(crate) const fn first() -> Self {
        Self(1)
    }

    #[cfg(test)]
    pub(crate) const fn new(task_id: u64) -> Self {
        assert!(task_id != 0, "OPFS task id must be non-zero");
        Self(task_id)
    }

    pub(crate) const fn task_id(self) -> u64 {
        self.0
    }

    pub(crate) const fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(task_id) => Some(Self(task_id)),
            None => None,
        }
    }
}

/// Exact owner of one page-side OPFS storage completion.
///
/// OPFS promises are Window-owned: `document.open()` may replace the Document
/// while preserving the same Window realm. The root token still namespaces
/// PageVm-local ids across top-level replacement, the execution-context
/// identity binds the Promise relevant realm, and `task` identifies the exact
/// pending settlement within that PageVm.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RendererPageStorageTaskOwner {
    root_document: RendererDocumentToken,
    execution_context: WindowExecutionContextIdentity,
    task: RendererPageStorageTaskId,
}

impl RendererPageStorageTaskOwner {
    pub(crate) const fn new(
        root_document: RendererDocumentToken,
        execution_context: WindowExecutionContextIdentity,
        task: RendererPageStorageTaskId,
    ) -> Self {
        Self {
            root_document,
            execution_context,
            task,
        }
    }

    pub(crate) const fn root_document(self) -> RendererDocumentToken {
        self.root_document
    }

    pub(crate) const fn execution_context(self) -> WindowExecutionContextIdentity {
        self.execution_context
    }

    pub(crate) const fn task(self) -> RendererPageStorageTaskId {
        self.task
    }
}

#[derive(Debug)]
pub(crate) struct RendererPageStorageTask {
    owner: RendererPageStorageTaskOwner,
    result: StorageTaskResult,
}

impl RendererPageStorageTask {
    fn new(owner: RendererPageStorageTaskOwner, result: StorageTaskResult) -> Self {
        Self { owner, result }
    }

    pub(crate) const fn owner(&self) -> RendererPageStorageTaskOwner {
        self.owner
    }

    pub(crate) fn into_result(self) -> StorageTaskResult {
        self.result
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RendererPageStorageTaskRouteClosed;

#[derive(Clone, Debug)]
pub(crate) struct RendererPageStorageTaskRoute {
    task_route:
        OwnerReadyTaskRoute<ReadyPageTask<RendererPageStorageTask>, RendererPageTaskReadySignal>,
}

impl RendererPageStorageTaskRoute {
    pub(crate) fn sender(
        &self,
        root_document: RendererDocumentToken,
    ) -> RendererPageStorageTaskSender {
        RendererPageStorageTaskSender {
            task_route: self.task_route.clone(),
            root_document,
        }
    }

    fn same_route_as(&self, source: &RendererPageStorageTaskSource) -> bool {
        self.task_route.same_source_as(&source.source)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RendererPageStorageTaskSender {
    task_route:
        OwnerReadyTaskRoute<ReadyPageTask<RendererPageStorageTask>, RendererPageTaskReadySignal>,
    root_document: RendererDocumentToken,
}

impl RendererPageStorageTaskSender {
    pub(crate) fn bind_task(
        &self,
        execution_context: WindowExecutionContextIdentity,
        task: RendererPageStorageTaskId,
    ) -> RendererPageStorageTaskProducer {
        RendererPageStorageTaskProducer {
            task_route: self.task_route.clone(),
            owner: RendererPageStorageTaskOwner::new(self.root_document, execution_context, task),
        }
    }
}

#[derive(Debug)]
pub(crate) struct RendererPageStorageTaskProducer {
    task_route:
        OwnerReadyTaskRoute<ReadyPageTask<RendererPageStorageTask>, RendererPageTaskReadySignal>,
    owner: RendererPageStorageTaskOwner,
}

impl RendererPageStorageTaskProducer {
    pub(crate) const fn owner(&self) -> RendererPageStorageTaskOwner {
        self.owner
    }

    /// Consume this exact registration capability and publish its storage result.
    ///
    /// The caller cannot substitute a raw task id or reuse the capability for a
    /// second terminal. Worker transport identity is intentionally absent from
    /// this Page-owned route.
    pub(crate) fn send(
        self,
        result: impl Into<StorageTaskResult>,
    ) -> Result<(), RendererPageStorageTaskRouteClosed> {
        self.task_route
            .send_and_signal_if_newly_ready(ReadyPageTask::new(RendererPageStorageTask::new(
                self.owner,
                result.into(),
            )))
            .map_err(|_| RendererPageStorageTaskRouteClosed)
    }
}

#[derive(Debug)]
pub(crate) struct RendererPageStorageTaskSource {
    source:
        OwnerReadyTaskSource<ReadyPageTask<RendererPageStorageTask>, RendererPageTaskReadySignal>,
}

impl RendererPageStorageTaskSource {
    pub(crate) fn new(owner_wake: RendererOwnerWakeSender) -> Self {
        Self {
            source: OwnerReadyTaskSource::new(RendererPageTaskReadySignal::new(
                owner_wake,
                RendererOwnerWakeSource::StorageTask,
            )),
        }
    }

    pub(crate) fn route(&self) -> RendererPageStorageTaskRoute {
        RendererPageStorageTaskRoute {
            task_route: self.source.route(),
        }
    }

    pub(crate) fn next_ready_metadata(&mut self) -> Option<RendererPageTaskReadyMetadata> {
        self.source.front().map(ReadyPageTask::metadata)
    }

    pub(crate) fn next_ready_owner(&mut self) -> Option<RendererPageStorageTaskOwner> {
        self.source.front().map(|ready| ready.value().owner())
    }

    pub(crate) fn pop_front(
        &mut self,
    ) -> Option<(RendererPageTaskReadyMetadata, RendererPageStorageTask)> {
        self.source.pop_front().map(ReadyPageTask::into_parts)
    }

    pub(crate) fn has_ready_task(&mut self) -> bool {
        !self.source.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.source.clear_local();
    }

    pub(crate) fn route_matches(&self, route: &RendererPageStorageTaskRoute) -> bool {
        route.same_route_as(self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PageStorageTaskTargetEffect {
    SettledCurrentOwner,
    IgnoredStaleOwner {
        current_owner: Option<RendererPageStorageTaskOwner>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PageStorageTaskTurnAction {
    pub(crate) owner: RendererPageStorageTaskOwner,
    pub(crate) target_effect: PageStorageTaskTargetEffect,
}

impl PageStorageTaskTurnAction {
    #[cfg(test)]
    pub(crate) const fn settled_current_owner(self) -> bool {
        matches!(
            self.target_effect,
            PageStorageTaskTargetEffect::SettledCurrentOwner
        )
    }
}

pub(crate) type PageStorageTaskTurnOutcome = PageOwnerTurnOutcome<PageStorageTaskTurnAction>;
