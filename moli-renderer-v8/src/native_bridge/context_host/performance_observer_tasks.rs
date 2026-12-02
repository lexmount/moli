use crate::page_task_queue::{
    RendererPagePerformanceTimelineTask, RendererPagePerformanceTimelineTaskId,
};

use super::{
    PageScriptHost, WindowExecutionContextIdentity, window_document_tasks::WindowTaskLedger,
};

pub(super) type PerformanceObserverTasks = WindowTaskLedger<
    RendererPagePerformanceTimelineTaskId,
    (),
    v8::Global<v8::Context>,
    WindowExecutionContextIdentity,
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
        let id = tasks.insert(target, (), context);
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
        let pending = self
            .performance_observer_tasks
            .as_mut()?
            .remove(task.task_id())?;
        let target = task.owner().target();
        (pending.target() == target && self.window_execution_context_identity_is_current(target))
            .then(|| pending.into_payload())
    }
}
