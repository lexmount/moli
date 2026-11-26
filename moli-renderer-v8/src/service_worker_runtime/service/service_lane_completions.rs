use crate::service_worker_request_ids::{
    ServiceWorkerClientQueryRequestId, ServiceWorkerSkipWaitingRequestId,
};

use super::*;

impl ServiceWorkerRuntimeService {
    pub(in crate::service_worker_runtime) fn enqueue_worker_start_completed(
        &self,
        owner: ServiceWorkerRunOwner,
        final_script_url: String,
        script_resource: WorkerScriptResource,
        fetch_handler_type: ServiceWorkerFetchHandlerType,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            let (version_id, run) = owner.into_parts();
            service.finish_worker_start_completed_with_script_resource(
                version_id,
                run,
                final_script_url,
                Some(script_resource),
                fetch_handler_type,
            );
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_worker_start_failed(
        &self,
        owner: ServiceWorkerRunOwner,
        failure: ServiceWorkerVersionStartFailure,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            let (version_id, run) = owner.into_parts();
            service.finish_worker_start_failed(version_id, run, failure);
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_imported_script_loaded(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        owner: ServiceWorkerRunOwner,
        resource: WorkerScriptResource,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            let (version_id, run) = owner.into_parts();
            service.finish_imported_script_loaded(registration_id, version_id, run, resource);
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_main_script_update_check_completed(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        result: ServiceWorkerScriptUpdateCheckCompletion,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_main_script_update_check_completed(registration_id, result);
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_lifecycle_event_completed(
        &self,
        completion: ServiceWorkerLifecycleCompletion,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_lifecycle_event_completed(completion);
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_fetch_event_completed(
        &self,
        completion: ServiceWorkerFetchCompletion,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_fetch_event_completed(completion);
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_fetch_lifetime_updated(
        &self,
        update: ServiceWorkerFetchLifetimeUpdate,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_fetch_lifetime_updated(update);
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_fetch_stream_started(
        &self,
        started: ServiceWorkerFetchStreamStarted,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_fetch_stream_started(started);
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_message_event_completed(
        &self,
        completion: ServiceWorkerMessageCompletion,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_message_event_completed(completion);
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_notification_event_completed(
        &self,
        completion: ServiceWorkerNotificationCompletion,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_notification_event_completed(completion);
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_push_event_completed(
        &self,
        completion: ServiceWorkerPushCompletion,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_push_event_completed(completion);
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_sync_event_completed(
        &self,
        completion: ServiceWorkerSyncCompletion,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_sync_event_completed(completion);
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_periodic_sync_event_completed(
        &self,
        completion: ServiceWorkerPeriodicSyncCompletion,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_periodic_sync_event_completed(completion);
        });
    }

    fn enqueue_host_request<T: Send + 'static>(
        &self,
        request: T,
        source_host: SharedRendererServiceWorkerHost,
        finish: fn(&Self, T, RendererServiceWorkerRunIdentity, SharedRendererServiceWorkerHost),
    ) {
        self.enqueue_service_lane_completion(move |service| {
            finish(service, request, source_host.run_identity(), source_host);
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_show_notification_requested(
        &self,
        request: ServiceWorkerShowNotification,
        source_host: SharedRendererServiceWorkerHost,
    ) {
        self.enqueue_host_request(
            request,
            source_host,
            Self::finish_show_notification_requested,
        );
    }

    pub(in crate::service_worker_runtime) fn enqueue_get_notifications_requested(
        &self,
        request: ServiceWorkerGetNotifications,
        source_host: SharedRendererServiceWorkerHost,
    ) {
        self.enqueue_host_request(
            request,
            source_host,
            Self::finish_get_notifications_requested,
        );
    }

    pub(in crate::service_worker_runtime) fn enqueue_registration_update_requested(
        &self,
        request: ServiceWorkerRegistrationUpdate,
        source_host: SharedRendererServiceWorkerHost,
    ) {
        self.enqueue_host_request(
            request,
            source_host,
            Self::finish_registration_update_requested,
        );
    }

    pub(in crate::service_worker_runtime) fn enqueue_sync_registration_requested(
        &self,
        request: ServiceWorkerSyncRegistration,
        source_host: SharedRendererServiceWorkerHost,
    ) {
        self.enqueue_host_request(
            request,
            source_host,
            Self::finish_sync_registration_requested,
        );
    }

    pub(in crate::service_worker_runtime) fn enqueue_sync_get_tags_requested(
        &self,
        request: ServiceWorkerSyncGetTags,
        source_host: SharedRendererServiceWorkerHost,
    ) {
        self.enqueue_host_request(request, source_host, Self::finish_sync_get_tags_requested);
    }

    pub(in crate::service_worker_runtime) fn enqueue_periodic_sync_registration_requested(
        &self,
        request: ServiceWorkerPeriodicSyncRegistration,
        source_host: SharedRendererServiceWorkerHost,
    ) {
        self.enqueue_host_request(
            request,
            source_host,
            Self::finish_periodic_sync_registration_requested,
        );
    }

    pub(in crate::service_worker_runtime) fn enqueue_periodic_sync_get_tags_requested(
        &self,
        request: ServiceWorkerPeriodicSyncGetTags,
        source_host: SharedRendererServiceWorkerHost,
    ) {
        self.enqueue_host_request(
            request,
            source_host,
            Self::finish_periodic_sync_get_tags_requested,
        );
    }

    pub(in crate::service_worker_runtime) fn enqueue_periodic_sync_unregistration_requested(
        &self,
        request: ServiceWorkerPeriodicSyncUnregistration,
        source_host: SharedRendererServiceWorkerHost,
    ) {
        self.enqueue_host_request(
            request,
            source_host,
            Self::finish_periodic_sync_unregistration_requested,
        );
    }

    pub(in crate::service_worker_runtime) fn enqueue_push_subscribe_requested(
        &self,
        request: ServiceWorkerPushSubscribe,
        source_host: SharedRendererServiceWorkerHost,
    ) {
        self.enqueue_host_request(request, source_host, Self::finish_push_subscribe_requested);
    }

    pub(in crate::service_worker_runtime) fn enqueue_push_get_subscription_requested(
        &self,
        request: ServiceWorkerPushGetSubscription,
        source_host: SharedRendererServiceWorkerHost,
    ) {
        self.enqueue_host_request(
            request,
            source_host,
            Self::finish_push_get_subscription_requested,
        );
    }

    pub(in crate::service_worker_runtime) fn enqueue_push_unsubscribe_requested(
        &self,
        request: ServiceWorkerPushUnsubscribe,
        source_host: SharedRendererServiceWorkerHost,
    ) {
        self.enqueue_host_request(
            request,
            source_host,
            Self::finish_push_unsubscribe_requested,
        );
    }

    pub(in crate::service_worker_runtime) fn enqueue_close_notification_requested(
        &self,
        request: ServiceWorkerCloseNotification,
        owner: ServiceWorkerRunOwner,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            if owner.version_id() != request.version_id {
                return;
            }
            service.finish_close_notification_requested(request, owner.cloned_run_identity());
        });
    }

    pub(crate) fn enqueue_client_message(&self, message: ServiceWorkerClientMessage) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_client_message(message);
        });
    }

    pub(crate) fn enqueue_worker_message(&self, message: ServiceWorkerWorkerMessage) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_worker_message(message);
        });
    }

    pub(crate) fn enqueue_client_query(
        &self,
        query: ServiceWorkerClientQuery,
        owner: ServiceWorkerRunOwner,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            if owner.version_id() != query.version_id {
                return;
            }
            service.finish_client_query_requested(query, owner.cloned_run_identity());
        });
    }

    pub(in crate::service_worker_runtime) fn enqueue_client_query_completed(
        &self,
        owner: ServiceWorkerRunOwner,
        result: ServiceWorkerClientQueryResult,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_client_query(owner.version_id(), owner.cloned_run_identity(), result);
        });
    }

    pub(crate) fn enqueue_client_navigate(
        &self,
        navigate: ServiceWorkerClientNavigate,
        owner: ServiceWorkerRunOwner,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            if owner.version_id() != navigate.source_version_id {
                return;
            }
            service.finish_client_navigate_requested(navigate, owner.cloned_run_identity());
        });
    }

    pub(crate) fn enqueue_client_focus(
        &self,
        focus: ServiceWorkerClientFocus,
        owner: ServiceWorkerRunOwner,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            if owner.version_id() != focus.source_version_id {
                return;
            }
            service.finish_client_focus_requested(focus, owner.cloned_run_identity());
        });
    }

    pub(crate) fn enqueue_clients_open_window(
        &self,
        open_window: ServiceWorkerClientsOpenWindow,
        owner: ServiceWorkerRunOwner,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            if owner.version_id() != open_window.source_version_id {
                return;
            }
            service.finish_clients_open_window_requested(open_window, owner.cloned_run_identity());
        });
    }

    pub(crate) fn enqueue_client_navigate_completed(
        &self,
        completion: ServiceWorkerClientNavigateCompletion,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_client_navigate_completed(completion);
        });
    }

    pub(crate) fn enqueue_client_focus_completed(
        &self,
        completion: ServiceWorkerClientFocusCompletion,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_client_focus_completed(completion);
        });
    }

    pub(crate) fn enqueue_clients_open_window_completed(
        &self,
        completion: ServiceWorkerClientsOpenWindowCompletion,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_clients_open_window_completed(completion);
        });
    }

    pub(crate) fn enqueue_skip_waiting_requested(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        owner: ServiceWorkerRunOwner,
        request_id: ServiceWorkerSkipWaitingRequestId,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_worker_skip_waiting_requested(registration_id, owner, request_id);
        });
    }

    pub(crate) fn enqueue_clients_claim_requested(
        &self,
        registration_id: ServiceWorkerRegistrationId,
        owner: ServiceWorkerRunOwner,
        request_id: ServiceWorkerClientQueryRequestId,
    ) {
        self.enqueue_service_lane_completion(move |service| {
            service.finish_clients_claim_requested(registration_id, owner, request_id);
        });
    }
}

impl WeakServiceWorkerRuntimeService {
    pub(in crate::service_worker_runtime) fn upgrade(&self) -> Option<ServiceWorkerRuntimeService> {
        self.inner
            .upgrade()
            .map(|inner| ServiceWorkerRuntimeService { inner })
    }

    // Timers and database replies may arrive after the runtime has gone away.
    pub(super) fn enqueue_service_lane_completion(
        self,
        completion: impl FnOnce(&ServiceWorkerRuntimeService) + Send + 'static,
    ) {
        if let Some(service) = self.upgrade() {
            service.enqueue_service_lane_completion(completion);
        }
    }
}
