use std::{
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

use tokio::sync::mpsc;

use crate::v8_heap_limit::V8HeapLimit;
use crate::v8_platform::{V8ForegroundTaskWake, V8PlatformIsolateRegistration};
use crate::worker::{
    handle::WorkerToParentMessage, inspector_task_runner::WorkerInspectorTaskRunner,
};

use super::{
    super::module_runtime::{
        worker_dynamic_import_callback, worker_dynamic_import_with_phase_callback,
        worker_initialize_import_meta_object_callback,
    },
    runtime_inspector::WorkerRuntimeInspector,
};

pub(super) struct WorkerIsolateState {
    // Inspector teardown touches V8-owned state, and platform registration must
    // be gone before the isolate is destroyed. Keep both fields before
    // `isolate` so Rust drops them first on normal worker teardown.
    runtime_inspector: Rc<WorkerRuntimeInspector>,
    platform_registration: V8PlatformIsolateRegistration,
    isolate: v8::OwnedIsolate,
    // V8 can call back into the limit until the isolate is disposed.
    heap_limit: Rc<V8HeapLimit>,
}

impl WorkerIsolateState {
    pub(super) fn new(
        platform_wake: V8ForegroundTaskWake,
        inspector_task_runner: WorkerInspectorTaskRunner,
        parent_tx: mpsc::UnboundedSender<WorkerToParentMessage>,
        shared_worker: bool,
        debugger_enabled: bool,
        termination_requested: Arc<AtomicBool>,
    ) -> Self {
        let mut isolate = v8::Isolate::new(Default::default());
        let heap_limit = V8HeapLimit::install(&mut isolate, Some(termination_requested));
        crate::context_bootstrap::install_agent_microtask_checkpoint_tasks(&mut isolate);
        isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
        isolate.set_capture_stack_trace_for_uncaught_exceptions(true, 32);
        isolate.set_host_initialize_import_meta_object_callback(
            worker_initialize_import_meta_object_callback,
        );
        isolate.set_host_import_module_dynamically_callback(worker_dynamic_import_callback);
        isolate.set_host_import_module_with_phase_dynamically_callback(
            worker_dynamic_import_with_phase_callback,
        );
        isolate.set_modify_code_generation_from_strings_callback(
            crate::script_vm::string_code_generation_check_callback,
        );
        isolate.set_allow_wasm_code_generation_callback(
            crate::script_vm::wasm_code_generation_check_callback,
        );
        let runtime_inspector = WorkerRuntimeInspector::new(
            &mut isolate,
            inspector_task_runner.clone(),
            parent_tx,
            shared_worker,
            debugger_enabled,
        );
        let platform_registration = V8PlatformIsolateRegistration::register(
            &mut isolate,
            platform_wake.into_platform_wake(),
            inspector_task_runner.environment_notifier(),
        );

        Self {
            runtime_inspector,
            platform_registration,
            isolate,
            heap_limit,
        }
    }

    pub(super) fn worker_isolate_mut(&mut self) -> &mut v8::OwnedIsolate {
        &mut self.isolate
    }

    pub(super) fn is_heap_exhausted(&self) -> bool {
        self.heap_limit.is_exhausted()
    }

    pub(super) fn worker_runtime_inspector(&self) -> &WorkerRuntimeInspector {
        &self.runtime_inspector
    }

    pub(super) fn worker_isolate_and_runtime_inspector(
        &mut self,
    ) -> (&mut v8::OwnedIsolate, Rc<WorkerRuntimeInspector>) {
        (&mut self.isolate, Rc::clone(&self.runtime_inspector))
    }

    pub(super) fn unregister_worker_isolate_platform(&mut self) {
        self.platform_registration.unregister();
    }
}
