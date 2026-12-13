use moli_storage_service::{
    StorageBucketLocator, StorageOpfsWritableLease, StorageServiceDispatchError,
};

use super::{new_dom_exception_value, opfs, window_runtime};
use crate::{
    opfs_owner_tasks::OpfsHandleAccessContext,
    page_task_queue::{RendererPageStorageTaskId, RendererPageStorageTaskProducer},
    storage_task::{PendingStorageTask, StorageTaskResult, StorageTaskSettlement},
    util::context_host_ptr_from_global_bridge,
    worker::{self, WorkerStorageCompletion},
};

pub(super) enum StorageTaskCompletion {
    Page(RendererPageStorageTaskProducer),
    Worker {
        task_id: u64,
        sender: tokio::sync::mpsc::UnboundedSender<WorkerStorageCompletion>,
    },
}

impl StorageTaskCompletion {
    /// A failed submission removes exactly the entry admitted by this callback.
    pub(super) fn dispatch(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        submit: impl FnOnce(Self) -> Result<(), StorageServiceDispatchError>,
    ) -> Result<(), StorageServiceDispatchError> {
        let owner = match &self {
            Self::Page(producer) => PendingStorageTaskOwner::Page(producer.owner().task()),
            Self::Worker { task_id, .. } => PendingStorageTaskOwner::Worker(*task_id),
        };
        let result = submit(self);
        if result.is_err() {
            owner.cancel(scope);
        }
        result
    }

    pub(super) fn send(self, result: impl Into<StorageTaskResult>) {
        let result = result.into();
        match self {
            Self::Page(producer) => {
                let _ = producer.send(result);
            }
            Self::Worker { task_id, sender } => {
                let _ = sender.send(WorkerStorageCompletion { task_id, result });
            }
        }
    }
}

enum PendingStorageTaskOwner {
    Page(RendererPageStorageTaskId),
    Worker(u64),
}

impl PendingStorageTaskOwner {
    fn cancel(self, scope: &mut v8::PinScope<'_, '_>) {
        match self {
            Self::Page(task_id) => {
                if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
                    // SAFETY: this is rollback in the callback that registered
                    // the task, before returning control to V8.
                    let cancelled = unsafe { &mut *host_ptr }.cancel_pending_storage_task(task_id);
                    assert!(
                        cancelled,
                        "a failed dispatch must cancel its pending storage task"
                    );
                }
            }
            Self::Worker(task_id) => worker::cancel_worker_storage_task(scope, task_id),
        }
    }
}

pub(super) fn register_storage_task(
    scope: &mut v8::PinScope<'_, '_>,
    pending: PendingStorageTask,
) -> Option<StorageTaskCompletion> {
    if let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) {
        // SAFETY: registration runs synchronously on the current V8 owner.
        return unsafe { &mut *host_ptr }
            .register_pending_storage_task(scope, pending)
            .map(StorageTaskCompletion::Page);
    }
    let (task_id, sender) = worker::register_worker_storage_task(scope, pending)?;
    Some(StorageTaskCompletion::Worker { task_id, sender })
}

pub(super) fn register_storage_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    locator: StorageBucketLocator,
    handle_access: Option<OpfsHandleAccessContext>,
    writable_cleanup: Option<StorageOpfsWritableLease>,
) -> Option<StorageTaskCompletion> {
    let pending =
        PendingStorageTask::promise(scope, resolver, locator, handle_access, writable_cleanup);
    register_storage_task(scope, pending)
}

pub(super) fn dispatch_storage_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    locator: StorageBucketLocator,
    submit: impl FnOnce(StorageTaskCompletion) -> Result<(), StorageServiceDispatchError>,
    no_owner: &str,
    dispatch_failed: &str,
) {
    let error = match register_storage_promise(scope, resolver, locator, None, None) {
        Some(completion) => completion
            .dispatch(scope, submit)
            .err()
            .map(|_| dispatch_failed),
        None => Some(no_owner),
    };
    if let Some(message) = error {
        let exception = new_dom_exception_value(scope, message, "UnknownError");
        let _ = resolver.reject(scope, exception);
    }
}

pub(crate) fn start_navigation_preload_change<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    runtime: crate::service_worker_runtime::ServiceWorkerRuntimeService,
    registration: crate::runtime::ServiceWorkerRegistrationId,
    change: crate::service_worker_runtime::NavigationPreloadChange,
) {
    let Some(key) = runtime.preload_storage_key(registration) else {
        return settle_preload(
            scope,
            resolver,
            Err(crate::runtime::ServiceWorkerNavigationPreloadStateError::InvalidState),
        );
    };
    let Some(reply) = register_storage_promise(
        scope,
        resolver,
        StorageBucketLocator::default_bucket(&key),
        None,
        None,
    ) else {
        return settle_preload(
            scope,
            resolver,
            Err(crate::runtime::ServiceWorkerNavigationPreloadStateError::InvalidState),
        );
    };
    runtime.change_navigation_preload(registration, change, move |result| {
        reply.send(StorageTaskResult::Preload(result))
    });
}

fn settle_preload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    result: Result<(), crate::runtime::ServiceWorkerNavigationPreloadStateError>,
) {
    use crate::runtime::ServiceWorkerNavigationPreloadStateError::{InvalidState, StorageFailure};
    match result {
        Ok(()) => {
            let _ = resolver.resolve(scope, v8::undefined(scope).into());
        }
        Err(InvalidState) => {
            let exception = new_dom_exception_value(
                scope,
                "Registration failed - no active Service Worker",
                "InvalidStateError",
            );
            let _ = resolver.reject(scope, exception);
        }
        Err(StorageFailure) => {
            let message = crate::util::v8str(scope, "Failed to persist navigation preload state.");
            let error = v8::Exception::type_error(scope, message);
            let _ = resolver.reject(scope, error);
        }
    }
}

impl PendingStorageTask {
    /// The caller has removed the entry from its owner before entering V8.
    pub(crate) fn settle(self, scope: &mut v8::PinScope<'_, '_>, result: StorageTaskResult) {
        let Self {
            locator,
            handle_access,
            settlement,
        } = self;
        match (settlement, result) {
            (
                StorageTaskSettlement::Promise {
                    resolver,
                    writable_cleanup,
                },
                result,
            ) => {
                if let Some(mut cleanup) = writable_cleanup {
                    cleanup.disarm();
                }
                let resolver = v8::Local::new(scope, &resolver);
                match result {
                    StorageTaskResult::Preload(result) => settle_preload(scope, resolver, result),
                    StorageTaskResult::Opfs(result) => opfs::settle_opfs_task_result(
                        scope,
                        resolver,
                        &locator,
                        handle_access.as_ref(),
                        result,
                    ),
                    StorageTaskResult::CacheStorage(result) => {
                        window_runtime::settle_cache_storage_result(scope, resolver, result);
                    }
                    StorageTaskResult::StorageBucket(result) => {
                        window_runtime::settle_storage_bucket_operation(scope, resolver, result);
                    }
                }
            }
            (
                StorageTaskSettlement::Move {
                    resolver,
                    handle,
                    mutation,
                },
                StorageTaskResult::Opfs(result),
            ) => {
                let resolver = v8::Local::new(scope, &resolver);
                let handle = v8::Local::new(scope, &handle);
                opfs::settle_opfs_move_task_result(
                    scope,
                    resolver,
                    handle,
                    &locator,
                    handle_access.as_ref(),
                    result,
                );
                drop(mutation);
            }
            (
                StorageTaskSettlement::DirectoryIterator {
                    registry,
                    iterator_id,
                    keep_alive,
                },
                StorageTaskResult::Opfs(result),
            ) => {
                opfs::settle_opfs_directory_iterator_task_result(
                    scope,
                    &registry,
                    iterator_id,
                    &locator,
                    handle_access.as_ref(),
                    result,
                );
                drop(keep_alive);
            }
            _ => unreachable!("a file system settlement requires a file system result"),
        }
    }
}
