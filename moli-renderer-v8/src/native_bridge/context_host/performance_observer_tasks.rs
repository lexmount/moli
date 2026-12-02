use crate::page_task_queue::{
    RendererPagePerformanceTimelineSender, RendererPagePerformanceTimelineTask,
    RendererPagePerformanceTimelineTaskId,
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

    /// Move pending notifications for retained realms to the new document's
    /// task route. Its root identity makes the old envelopes stale.
    pub(crate) fn requeue_performance_observer_tasks(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        sender: &RendererPagePerformanceTimelineSender,
    ) {
        let Some(mut tasks) = self.performance_observer_tasks.take() else {
            return;
        };
        let retired = tasks
            .entries()
            .filter_map(|(id, pending)| {
                let target = pending.target();
                let queued = self.window_execution_context_identity_is_current(target)
                    && sender.send(target, id, ()).is_ok();
                (!queued).then_some(id)
            })
            .collect::<Vec<_>>();
        for id in retired {
            let pending = tasks.remove(id).expect("retired observer notification");
            let context = v8::Local::new(scope, pending.payload());
            let scope = &mut v8::ContextScope::new(scope, context);
            crate::context_bootstrap::clear_performance_observer_task_queued(scope);
        }
        self.performance_observer_tasks = Some(tasks);
    }

    pub(crate) fn take_performance_observer_task(
        &mut self,
        task: RendererPagePerformanceTimelineTask,
    ) -> Option<v8::Global<v8::Context>> {
        let target = task.owner().target();
        let pending =
            self.performance_observer_tasks
                .as_mut()?
                .remove_exact(task.task_id(), target, ())?;
        self.window_execution_context_identity_is_current(target)
            .then(|| pending.into_payload())
    }
}
