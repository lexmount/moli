use super::ScriptVm;
use crate::{
    page_task_queue::RendererPagePerformanceTimelineTask,
    v8_execution_watchdog::V8ExecutionWatchdog,
};

impl ScriptVm {
    pub(crate) fn deliver_performance_observer_task(
        &mut self,
        task: RendererPagePerformanceTimelineTask,
    ) -> anyhow::Result<bool> {
        let Some(context) = self
            ._context_host
            .borrow_mut()
            .take_performance_observer_task(task)
        else {
            return Ok(false);
        };
        let target = task.owner().target();
        self.with_default_context_scope(|scope, host_ptr| {
            let context = v8::Local::new(scope, &context);
            let scope = &mut v8::ContextScope::new(scope, context);
            if !unsafe { &*host_ptr }.window_execution_context_identity_is_current(target) {
                // A retired scope can share its V8 global with a live Window.
                crate::context_bootstrap::clear_performance_observer_task_queued(scope);
                return Ok(false);
            }
            let dispatch_scope = target.dispatch_scope();
            let previous = dispatch_scope.enter(scope);
            let result = V8ExecutionWatchdog::with_lifecycle_budget(
                scope,
                "PerformanceObserver callback",
                |scope| {
                    Ok(crate::context_bootstrap::deliver_performance_observer_task(
                        scope,
                    ))
                },
            );
            dispatch_scope.restore(scope, previous);
            result
        })
    }
}
