//! Promise-settlement bodies for browser-context ServiceWorker internal tasks.
//!
//! These helpers authorize the exact pending request inside `ScriptVm`, settle
//! its resolver, and deliberately leave Promise reactions pending. The
//! selected Page-task dispatcher owns the task-end microtask checkpoint.

use anyhow::Result;

use super::{ScriptVm, ServiceWorkerInternalBodyEffect};
use crate::types::{
    ServiceWorkerReadyCompletion, ServiceWorkerRegistrationCompletion,
    ServiceWorkerRegistrationResult, ServiceWorkerUnregisterCompletion,
};

impl ScriptVm {
    pub(crate) fn apply_service_worker_registration_body(
        &mut self,
        completion: ServiceWorkerRegistrationCompletion,
    ) -> Result<ServiceWorkerInternalBodyEffect> {
        let Some(pending) = self
            ._context_host
            .borrow_mut()
            .take_pending_service_worker_registration(
                completion.request_id,
                completion.document_owner,
            )
        else {
            return Ok(ServiceWorkerInternalBodyEffect::ExactTargetUnavailable);
        };
        if matches!(
            &completion.result,
            ServiceWorkerRegistrationResult::Register(Ok(_))
        ) {
            self._context_host
                .borrow_mut()
                .watch_pending_service_worker_ready();
        }
        let context = pending.promise.context;
        let resolver = pending.promise.resolver;
        let container = pending.container;
        let context_ptr: *const v8::Global<v8::Context> = &context;
        self.with_context_scope_by_ptr(context_ptr, move |scope, _host_ptr| {
            let resolver = v8::Local::new(scope, &resolver);
            let container = v8::Local::new(scope, &container);
            crate::context_bootstrap::settle_service_worker_registration_completion(
                scope,
                resolver,
                container,
                completion.result,
            );
            Ok(())
        })?;
        Ok(ServiceWorkerInternalBodyEffect::PromiseSettled)
    }

    pub(crate) fn apply_service_worker_ready_body(
        &mut self,
        completion: ServiceWorkerReadyCompletion,
    ) -> Result<ServiceWorkerInternalBodyEffect> {
        let Some(pending) = self
            ._context_host
            .borrow_mut()
            .take_pending_service_worker_ready(completion.request_id, completion.document_owner)
        else {
            return Ok(ServiceWorkerInternalBodyEffect::ExactTargetUnavailable);
        };
        let context = pending.promise.context;
        let resolver = pending.promise.resolver;
        let container = pending.container;
        let registration = completion.registration;
        let context_ptr: *const v8::Global<v8::Context> = &context;
        self.with_context_scope_by_ptr(context_ptr, move |scope, _host_ptr| {
            let resolver = v8::Local::new(scope, &resolver);
            let container = v8::Local::new(scope, &container);
            crate::context_bootstrap::settle_service_worker_ready_completion(
                scope,
                resolver,
                container,
                registration,
            );
            Ok(())
        })?;
        Ok(ServiceWorkerInternalBodyEffect::PromiseSettled)
    }

    pub(crate) fn apply_service_worker_unregister_body(
        &mut self,
        completion: ServiceWorkerUnregisterCompletion,
    ) -> Result<ServiceWorkerInternalBodyEffect> {
        let Some(pending) = self
            ._context_host
            .borrow_mut()
            .take_pending_service_worker_unregister(
                completion.request_id,
                completion.document_owner,
            )
        else {
            return Ok(ServiceWorkerInternalBodyEffect::ExactTargetUnavailable);
        };
        let context = pending.context;
        let resolver = pending.resolver;
        let removed = completion.result;
        let context_ptr: *const v8::Global<v8::Context> = &context;
        self.with_context_scope_by_ptr(context_ptr, move |scope, _host_ptr| {
            let resolver = v8::Local::new(scope, &resolver);
            crate::context_bootstrap::settle_service_worker_unregister_completion(
                scope, resolver, removed,
            );
            Ok(())
        })?;
        Ok(ServiceWorkerInternalBodyEffect::PromiseSettled)
    }
}
