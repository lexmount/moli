use moli_owner_queue::{OwnerReadyTaskRoute, OwnerReadyTaskSource};

use crate::{
    frame_owner_model::{
        FrameDocumentModuleScriptTerminalBatchTask, FrameDocumentModuleScriptTerminalOutcome,
    },
    resource_ready::{ReadyPageTask, RendererPageTaskReadyMetadata},
    runtime::{PageOwnerTurnOutcome, RendererDocumentToken},
};

use super::{RendererOwnerWakeSender, RendererOwnerWakeSource, RendererPageTaskReadySignal};

pub(crate) use super::child_module_owner::RendererPageChildModuleOwner as RendererPageChildModuleScriptTerminalOwner;

/// One module-map terminal fanout captured at its producing child realm.
///
/// A batch remains one Page action because every item is a client notification
/// for the same module-map terminal. The runner may enqueue later task-source
/// work, but it never executes those follow-ups in this turn.
#[derive(Debug)]
pub(crate) struct RendererPageChildModuleScriptTerminalTask {
    owner: RendererPageChildModuleScriptTerminalOwner,
    terminal: FrameDocumentModuleScriptTerminalBatchTask,
}

impl RendererPageChildModuleScriptTerminalTask {
    fn new(
        root_document: RendererDocumentToken,
        terminal: FrameDocumentModuleScriptTerminalBatchTask,
    ) -> Self {
        let owner = RendererPageChildModuleScriptTerminalOwner::new(
            root_document,
            terminal.owner(),
            terminal.realm_id(),
        );
        Self { owner, terminal }
    }

    pub(crate) const fn owner(&self) -> RendererPageChildModuleScriptTerminalOwner {
        self.owner
    }

    pub(crate) fn into_terminal(self) -> FrameDocumentModuleScriptTerminalBatchTask {
        self.terminal
    }
}

#[derive(Debug)]
pub(crate) struct RendererPageChildModuleScriptTerminalRouteClosed(
    Box<FrameDocumentModuleScriptTerminalBatchTask>,
);

impl RendererPageChildModuleScriptTerminalRouteClosed {
    pub(crate) fn into_terminal(self) -> FrameDocumentModuleScriptTerminalBatchTask {
        *self.0
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RendererPageChildModuleScriptTerminalRoute {
    task_route: OwnerReadyTaskRoute<
        ReadyPageTask<RendererPageChildModuleScriptTerminalTask>,
        RendererPageTaskReadySignal,
    >,
}

impl RendererPageChildModuleScriptTerminalRoute {
    pub(crate) fn sender(
        &self,
        root_document: RendererDocumentToken,
    ) -> RendererPageChildModuleScriptTerminalSender {
        RendererPageChildModuleScriptTerminalSender {
            task_route: self.task_route.clone(),
            root_document,
        }
    }

    fn same_route_as(&self, source: &RendererPageChildModuleScriptTerminalSource) -> bool {
        self.task_route.same_source_as(&source.source)
    }
}

/// Document-stamped producer for child module terminal fanout actions.
///
/// Closing the stable Page route rejects the original terminal. There is no
/// fallback to the deleted child-frame pump.
#[derive(Clone, Debug)]
pub(crate) struct RendererPageChildModuleScriptTerminalSender {
    task_route: OwnerReadyTaskRoute<
        ReadyPageTask<RendererPageChildModuleScriptTerminalTask>,
        RendererPageTaskReadySignal,
    >,
    root_document: RendererDocumentToken,
}

impl RendererPageChildModuleScriptTerminalSender {
    pub(crate) fn send(
        &self,
        terminal: FrameDocumentModuleScriptTerminalBatchTask,
    ) -> Result<(), RendererPageChildModuleScriptTerminalRouteClosed> {
        self.task_route
            .send_and_signal_if_newly_ready(ReadyPageTask::new(
                RendererPageChildModuleScriptTerminalTask::new(self.root_document, terminal),
            ))
            .map_err(|error| {
                let (_, task) = error.0.into_parts();
                RendererPageChildModuleScriptTerminalRouteClosed(Box::new(task.into_terminal()))
            })
    }
}

/// Unique Page-lifetime consumer for child module terminal fanout actions.
#[derive(Debug)]
pub(crate) struct RendererPageChildModuleScriptTerminalSource {
    source: OwnerReadyTaskSource<
        ReadyPageTask<RendererPageChildModuleScriptTerminalTask>,
        RendererPageTaskReadySignal,
    >,
}

impl RendererPageChildModuleScriptTerminalSource {
    pub(crate) fn new(owner_wake: RendererOwnerWakeSender) -> Self {
        Self {
            source: OwnerReadyTaskSource::new(RendererPageTaskReadySignal::new(
                owner_wake,
                RendererOwnerWakeSource::ChildModuleScriptTerminal,
            )),
        }
    }

    pub(crate) fn route(&self) -> RendererPageChildModuleScriptTerminalRoute {
        RendererPageChildModuleScriptTerminalRoute {
            task_route: self.source.route(),
        }
    }

    pub(crate) fn next_ready_metadata(&mut self) -> Option<RendererPageTaskReadyMetadata> {
        self.source.front().map(ReadyPageTask::metadata)
    }

    pub(crate) fn next_ready_owner(
        &mut self,
    ) -> Option<RendererPageChildModuleScriptTerminalOwner> {
        self.source.front().map(|ready| ready.value().owner())
    }

    pub(crate) fn pop_front(
        &mut self,
    ) -> Option<(
        RendererPageTaskReadyMetadata,
        RendererPageChildModuleScriptTerminalTask,
    )> {
        self.source.pop_front().map(ReadyPageTask::into_parts)
    }

    pub(crate) fn has_ready_task(&mut self) -> bool {
        !self.source.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.source.clear_local();
    }

    pub(crate) fn route_matches(&self, route: &RendererPageChildModuleScriptTerminalRoute) -> bool {
        route.same_route_as(self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PageChildModuleScriptTerminalTargetEffect {
    AppliedToCurrentOwner {
        outcome: FrameDocumentModuleScriptTerminalOutcome,
    },
    DiscardedStaleOwner {
        current_owner: Option<RendererPageChildModuleScriptTerminalOwner>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PageChildModuleScriptTerminalTurnAction {
    pub(crate) owner: RendererPageChildModuleScriptTerminalOwner,
    pub(crate) target_effect: PageChildModuleScriptTerminalTargetEffect,
}

pub(crate) type PageChildModuleScriptTerminalTurnOutcome =
    PageOwnerTurnOutcome<PageChildModuleScriptTerminalTurnAction>;
