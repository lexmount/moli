//! Worker-owned WebCrypto and OPFS tasks and their promise completions.

use super::*;
use crate::storage_task::{PendingStorageTask, StorageTaskResult};

pub(crate) fn register_worker_blob_read_task(
    scope: &mut v8::PinScope<'_, '_>,
    task: crate::blob::read::BlobReadTask,
) -> Option<moli_file_api::BlobReadCompletion> {
    let state = get_worker_state(scope)?;
    let mut state = state.borrow_mut();
    let id = state.next_blob_read_id;
    state.next_blob_read_id = id.checked_add(1).expect("worker Blob read id exhausted");
    let wake = state.file_reading_wake.clone();
    let ready = state.ready_blob_reads.clone();
    let complete = crate::blob::read::completion_slot(&task.result, move || {
        ready.lock().push_back(id);
        wake.send(()).is_ok()
    });
    state.pending_blob_reads.insert(id, task);
    Some(complete)
}

pub(in crate::worker) fn drain_one_worker_blob_read(scope: &mut v8::PinScope<'_, '_>) -> bool {
    let Some(state) = get_worker_state(scope) else {
        return false;
    };
    let task = {
        let mut state = state.borrow_mut();
        if !state.callback_task_delivery_allowed() {
            state.pending_blob_reads.clear();
            state.ready_blob_reads.lock().clear();
            return false;
        }
        let id = state.ready_blob_reads.lock().pop_front();
        id.and_then(|id| state.pending_blob_reads.remove(&id))
    };
    let Some(task) = task else {
        return false;
    };
    task.settle(scope);
    true
}

/// A WebCrypto primitive dispatched off the worker event loop to the blocking
/// pool. The worker owns the resolver and matches the completion back by the
/// task id allocated for this worker lifetime.
pub(in crate::worker) struct PendingWorkerWebCryptoTask {
    pub(in crate::worker) passive: bool,
    pub(in crate::worker) resolver: v8::Global<v8::PromiseResolver>,
}

/// Completion of a worker WebCrypto blocking task, routed back onto the worker
/// event loop. The worker sink captures these ids at registration just as the
/// page-side typed producer captures its exact Page/Window owner.
pub(crate) struct WorkerWebCryptoCompletion {
    pub(crate) task_id: u64,
    pub(crate) result: crate::context_bootstrap::OwnerPromiseResult,
}

pub(in crate::worker) struct WorkerStorageTaskState {
    next_task_id: u64,
    pending_tasks: HashMap<u64, PendingStorageTask>,
    handles: crate::opfs_owner_tasks::OpfsHandleRegistry,
    directory_iterators: crate::opfs_owner_tasks::OpfsDirectoryIteratorRegistry,
}

impl Default for WorkerStorageTaskState {
    fn default() -> Self {
        Self {
            next_task_id: 1,
            pending_tasks: HashMap::new(),
            handles: crate::opfs_owner_tasks::OpfsHandleRegistry::default(),
            directory_iterators: crate::opfs_owner_tasks::OpfsDirectoryIteratorRegistry::default(),
        }
    }
}

impl WorkerStorageTaskState {
    pub(in crate::worker) fn has_pending_tasks(&self) -> bool {
        !self.pending_tasks.is_empty()
    }
}

pub(crate) struct WorkerStorageCompletion {
    pub(crate) task_id: u64,
    pub(crate) result: StorageTaskResult,
}

impl WorkerGlobalState {
    /// Register a pending worker WebCrypto task and return the routing tuple the
    /// blocking task needs to report completion. Runs synchronously inside the
    /// V8 callback before control returns to the worker event loop.
    pub(in crate::worker) fn register_pending_webcrypto_task(
        &mut self,
        passive: bool,
        resolver: v8::Global<v8::PromiseResolver>,
    ) -> (u64, mpsc::UnboundedSender<WorkerWebCryptoCompletion>) {
        let task_id = self.next_webcrypto_task_id;
        self.next_webcrypto_task_id = task_id
            .checked_add(1)
            .expect("worker WebCrypto task id exhausted");
        self.pending_webcrypto
            .insert(task_id, PendingWorkerWebCryptoTask { resolver, passive });
        (task_id, self.webcrypto_completion_tx.clone())
    }

    pub(in crate::worker) fn take_pending_webcrypto_task(
        &mut self,
        task_id: u64,
    ) -> Option<PendingWorkerWebCryptoTask> {
        self.pending_webcrypto.remove(&task_id)
    }

    pub(in crate::worker) fn register_pending_storage_task(
        &mut self,
        task: PendingStorageTask,
    ) -> (u64, mpsc::UnboundedSender<WorkerStorageCompletion>) {
        let state = self
            .storage_task_state
            .get_or_insert_with(WorkerStorageTaskState::default);
        let task_id = state.next_task_id;
        state.next_task_id = task_id
            .checked_add(1)
            .expect("worker storage task id exhausted");
        state.pending_tasks.insert(task_id, task);
        (task_id, self.storage_completion_tx.clone())
    }

    pub(in crate::worker) fn take_pending_storage_task(
        &mut self,
        task_id: u64,
    ) -> Option<PendingStorageTask> {
        self.storage_task_state
            .as_mut()?
            .pending_tasks
            .remove(&task_id)
    }
}

/// Register a pending worker WebCrypto task from a callback scope.
///
/// Returns the routing tuple the blocking task needs to report completion, or
/// `None` when the current scope is not a worker global (e.g. the page runtime
/// or a bare unit-test context). This is the worker-lane analog of the page
/// `register_webcrypto_task`.
pub(crate) fn register_worker_webcrypto_task(
    passive: bool,
    scope: &mut v8::PinScope<'_, '_>,
    resolver: v8::Local<'_, v8::PromiseResolver>,
) -> Option<(u64, mpsc::UnboundedSender<WorkerWebCryptoCompletion>)> {
    let state = get_worker_state(scope)?;
    let resolver = v8::Global::new(scope, resolver);
    let mut state = state.borrow_mut();
    Some(state.register_pending_webcrypto_task(passive, resolver))
}

pub(crate) fn register_worker_storage_task(
    scope: &mut v8::PinScope<'_, '_>,
    task: PendingStorageTask,
) -> Option<(u64, mpsc::UnboundedSender<WorkerStorageCompletion>)> {
    let state = get_worker_state(scope)?;
    let mut state = state.borrow_mut();
    Some(state.register_pending_storage_task(task))
}

pub(crate) fn worker_opfs_handle_registry(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<crate::opfs_owner_tasks::OpfsHandleRegistry> {
    Some(
        get_worker_state(scope)?
            .borrow()
            .storage_task_state
            .as_ref()?
            .handles
            .clone(),
    )
}

pub(crate) fn ensure_worker_opfs_handle_registry(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<crate::opfs_owner_tasks::OpfsHandleRegistry> {
    Some(
        get_worker_state(scope)?
            .borrow_mut()
            .storage_task_state
            .get_or_insert_with(WorkerStorageTaskState::default)
            .handles
            .clone(),
    )
}

pub(crate) fn worker_opfs_directory_iterator_registry(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<crate::opfs_owner_tasks::OpfsDirectoryIteratorRegistry> {
    Some(
        get_worker_state(scope)?
            .borrow()
            .storage_task_state
            .as_ref()?
            .directory_iterators
            .clone(),
    )
}

pub(crate) fn ensure_worker_opfs_directory_iterator_registry(
    scope: &mut v8::PinScope<'_, '_>,
) -> Option<crate::opfs_owner_tasks::OpfsDirectoryIteratorRegistry> {
    Some(
        get_worker_state(scope)?
            .borrow_mut()
            .storage_task_state
            .get_or_insert_with(WorkerStorageTaskState::default)
            .directory_iterators
            .clone(),
    )
}

pub(crate) fn cancel_worker_storage_task(scope: &mut v8::PinScope<'_, '_>, task_id: u64) {
    if let Some(state) = get_worker_state(scope) {
        state.borrow_mut().take_pending_storage_task(task_id);
    }
}

/// Settle a worker WebCrypto promise once its blocking task reports back on the
/// worker event loop. Terminating a worker drops this state and its completion
/// receiver together, so a separate reset generation is unnecessary.
pub(in crate::worker) fn drain_worker_webcrypto_completion(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    completion: WorkerWebCryptoCompletion,
) {
    let pending = {
        let mut state = state.borrow_mut();
        let Some(pending) = state.take_pending_webcrypto_task(completion.task_id) else {
            return;
        };
        pending
    };
    let resolver = v8::Local::new(scope, &pending.resolver);
    completion.result.settle(scope, resolver);
}

pub(in crate::worker) fn drain_worker_storage_completion(
    scope: &mut v8::PinScope<'_, '_>,
    state: &Rc<RefCell<WorkerGlobalState>>,
    completion: WorkerStorageCompletion,
) {
    let pending = state
        .borrow_mut()
        .take_pending_storage_task(completion.task_id);
    if let Some(pending) = pending {
        pending.settle(scope, completion.result);
    }
}
