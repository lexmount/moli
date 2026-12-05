//! Event-dispatch bodies for browser-context ServiceWorker internal tasks.
//!
//! Event dispatch stays body-only. The returned callback fact lets the Page
//! layer distinguish a real callback task from an event pass that found no
//! callback, without storing completion policy in the queued task.

use anyhow::Result;

use super::{ScriptVm, ServiceWorkerInternalBodyEffect};
use crate::types::{ServiceWorkerControllerChangeCompletion, ServiceWorkerLifecycleNotification};

impl ScriptVm {
    pub(crate) fn apply_service_worker_lifecycle_body(
        &mut self,
        notification: ServiceWorkerLifecycleNotification,
    ) -> Result<ServiceWorkerInternalBodyEffect> {
        let Some(window) = notification.window.upgrade() else {
            return Ok(ServiceWorkerInternalBodyEffect::ExactTargetUnavailable);
        };
        let pending_controller_updated = window.update_pending_controller(
            &notification.storage_key,
            &notification.change.worker_states,
        );
        let Some(objects) = self
            ._context_host
            .borrow()
            .service_worker_objects_for_subscription(
                &window,
                notification.change.registration_id,
                &notification.storage_key,
            )
        else {
            return Ok(if pending_controller_updated {
                ServiceWorkerInternalBodyEffect::InternalActionApplied
            } else {
                ServiceWorkerInternalBodyEffect::ExactTargetUnavailable
            });
        };
        let callback_effect = self.with_default_context_scope(move |scope, host_ptr| {
            Ok(
                crate::context_bootstrap::dispatch_service_worker_lifecycle_notification(
                    scope,
                    host_ptr,
                    window.window,
                    objects,
                    notification.change,
                ),
            )
        })?;
        Ok(
            ServiceWorkerInternalBodyEffect::EventDispatchPassCompleted {
                callback_effect: callback_effect.into(),
            },
        )
    }

    pub(crate) fn apply_service_worker_controller_change_body(
        &mut self,
        completion: ServiceWorkerControllerChangeCompletion,
    ) -> Result<ServiceWorkerInternalBodyEffect> {
        let Some(owner) = self
            ._context_host
            .borrow()
            .apply_service_worker_window_controller_change(completion)
        else {
            return Ok(ServiceWorkerInternalBodyEffect::ExactTargetUnavailable);
        };

        let callback_effect = self.with_default_context_scope(move |scope, host_ptr| {
            Ok(
                crate::context_bootstrap::dispatch_service_worker_controller_change(
                    scope, host_ptr, owner,
                ),
            )
        })?;
        Ok(
            ServiceWorkerInternalBodyEffect::EventDispatchPassCompleted {
                callback_effect: callback_effect.into(),
            },
        )
    }
}
