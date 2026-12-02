use crate::page_task_queue::{
    RendererPagePerformanceTimelineTask, RendererPagePerformanceTimelineTaskId,
    RendererPageWindowDocumentTaskOwner,
};

use super::{
    PageScriptHost, WindowExecutionContextIdentity, window_document_tasks::WindowTaskLedger,
};

pub(super) type PerformanceObserverTasks = WindowTaskLedger<
    RendererPagePerformanceTimelineTaskId,
    (),
    v8::Global<v8::Context>,
    RendererPageWindowDocumentTaskOwner<WindowExecutionContextIdentity>,
>;

impl PageScriptHost {
    pub(crate) fn queue_performance_observer_task(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> bool {
        let Some(target) = self.current_runtime_window_execution_context_identity(scope) else {
            return false;
        };
        let Some(senders) = self.page_task_capabilities.get() else {
            return false;
        };
        let sender = senders.performance_timeline();
        let context = v8::Global::new(scope, scope.get_current_context());
        let tasks = self
            .performance_observer_tasks
            .get_or_insert_with(Default::default);
        let id = tasks.insert(sender.owner(target), (), context);
        if sender.send(target, id, ()).is_ok() {
            return true;
        }
        tasks.remove(id);
        false
    }

    pub(crate) fn take_performance_observer_task(
        &mut self,
        task: RendererPagePerformanceTimelineTask,
    ) -> Option<v8::Global<v8::Context>> {
        // The Window and its ledger can survive the initial Document. Match
        // the issuing root too, since a replacement host can reuse a local id.
        self.performance_observer_tasks
            .as_mut()?
            .remove_exact(task.task_id(), task.owner(), ())
            .map(|pending| pending.into_payload())
    }
}
